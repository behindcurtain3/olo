//! Browser shares one budget across profiles. An engine allocation, a tab
//! transition or a kernel pressure event can request a new measurement. No
//! timer runs when the last requested check and its reclamation have ended.

use crate::{
    AppEvent, Tab, app,
    memory::{Group, MIB, RECOVERY, Usage},
    tabs::Life,
};
use olo_browser_engine::{Identity, Member, Viewport};
use olo_kit::words::tr;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: Identity,
    pub document: u64,
    pub view: u64,
    pub name: String,
    pub hidden: Option<Instant>,
    pub blocked: Option<&'static str>,
    pub life: Life,
    pub pids: BTreeSet<u32>,
    pub waiting: bool,
    pub resident: bool,
}

impl Entry {
    fn same_allocation(&self, other: &Self) -> bool {
        self.id == other.id && self.document == other.document && self.view == other.view && self.resident == other.resident && self.pids == other.pids && self.waiting == other.waiting
    }

    fn of(tab: &Tab) -> Self {
        let mut pids = BTreeSet::new();
        if tab.state.renderer > 0 {
            pids.insert(tab.state.renderer as u32);
        }
        Self {
            id: tab.id,
            document: tab.generation,
            view: tab.view,
            name: if tab.state.sensitive { tr("Protected page").to_owned() } else { tab.label() },
            hidden: tab.hidden,
            blocked: tab.protect(),
            life: tab.life,
            pids,
            waiting: tab.transition.is_some(),
            resident: tab.requested && tab.error.is_none(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pressure {
    Trim,
    Discard(Identity),
    Measured(Identity),
    Exhausted,
}

struct Selection {
    id: Identity,
    bytes: u64,
    since: Instant,
}

// A renderer that never answers a lifecycle request must not hold a
// selection forever. Earlier replies wake the worker through publish().
const MAX_WAIT: Duration = Duration::from_secs(4);

#[derive(Default)]
struct Book {
    windows: BTreeMap<u64, Vec<Entry>>,
    owners: HashMap<(u64, u64), BTreeSet<u32>>,
    grants: HashMap<Identity, u64>,
    waiting: HashMap<u64, Selection>,
    video: u64,
    used: u64,
    limit: u64,
    trimmed: bool,
    reclaiming: bool,
    retiring: Option<Identity>,
    exhausted: bool,
}

impl Book {
    // The recovery reserve must stay available to rebuild the active tab.
    // Reserve video before issuing a grant, including surfaces waiting
    // for their compositor fences. Never rely on a later PSS sample.
    fn available(&self) -> u64 {
        if self.exhausted {
            return 0;
        }
        self.limit.saturating_sub(RECOVERY).saturating_sub(self.used).saturating_sub(self.grants.values().sum())
    }

    fn reserve(&mut self, id: Identity, bytes: u64) -> bool {
        if bytes > self.available().saturating_sub(self.video) {
            return false;
        }
        self.grants.insert(id, bytes);
        true
    }

    // A sample taken before the latest selection cannot settle it.
    // While a safe discard is in progress, give its renderer a chance
    // to exit. The window checks the selection and reserves the actual
    // viewport again before it opens a page.
    fn measured(&mut self, started: Instant, now: Instant) -> (Vec<Identity>, Option<Instant>) {
        let room = self.available().saturating_sub(self.video);
        let reclaiming = self.retiring.is_some() || (self.reclaiming && !self.exhausted);
        let mut ready = Vec::new();
        let mut deadline = None;
        self.waiting.retain(|_, request| {
            let end = request.since + MAX_WAIT;
            if request.since <= started && (request.bytes <= room || !reclaiming || now >= end) {
                ready.push(request.id);
                return false;
            }
            deadline = Some(deadline.map_or(end, |prior: Instant| prior.min(end)));
            true
        });
        (ready, deadline)
    }

    fn entries(&self) -> impl Iterator<Item = Entry> + '_ {
        self.windows.values().flatten().cloned().map(|mut tab| {
            if let Some(pids) = self.owners.get(&(tab.id.profile, tab.view)) {
                tab.pids.extend(pids);
            }
            tab
        })
    }

    fn next(&mut self, usage: &Usage, pressure: bool) -> Option<Pressure> {
        self.limit = usage.limit;
        self.used = usage.cost();
        let total = self.used.saturating_add(self.grants.values().sum());
        let threshold = |percent| usage.limit * percent / 100;
        if total < threshold(65) {
            self.trimmed = false;
            self.reclaiming = false;
            self.exhausted = false;
            self.retiring = None;
            return None;
        }
        self.reclaiming |= pressure || total >= threshold(85);
        if !self.trimmed && (total >= threshold(70) || self.reclaiming) {
            self.trimmed = true;
            return Some(Pressure::Trim);
        }
        if !self.reclaiming || self.retiring.is_some() {
            return None;
        }
        let mut uses = HashMap::new();
        let mut pending = false;
        for tab in self.entries() {
            pending |= tab.waiting;
            for pid in tab.pids {
                *uses.entry(pid).or_insert(0_usize) += 1;
            }
        }
        let candidate = self.entries().filter(|e| e.resident && e.hidden.is_some() && e.blocked.is_none() && !e.waiting).min_by_key(|e| {
            // Dropping a view that shares every process can release very
            // little. Prefer a tab with a measured, exclusive renderer.
            let exclusive = e.pids.iter().any(|pid| uses.get(pid) == Some(&1) && usage.processes.get(pid).is_some_and(|p| p.pss.unwrap_or(p.rss) > 0));
            (!exclusive, e.hidden)
        });
        if let Some(candidate) = candidate {
            self.retiring = Some(candidate.id);
            return Some(Pressure::Discard(candidate.id));
        }
        if !pending && !self.exhausted {
            self.exhausted = true;
            return Some(Pressure::Exhausted);
        }
        None
    }
}

// Revisiting a resident page can change its backing store. Batch those
// checks while there is room. A new allocation can bring the check forward.
const REVISIT: u8 = 1;
const ALLOCATION: u8 = 2;

pub struct Watch {
    pending: AtomicU8,
    book: Mutex<Book>,
    sender: OnceLock<UnixStream>,
    group: Arc<OnceLock<Group>>,
    startup: Mutex<()>,
}

impl Default for Watch {
    fn default() -> Self {
        Self { pending: AtomicU8::new(0), book: Mutex::new(Book { limit: 1024 * MIB, ..Book::default() }), sender: OnceLock::new(), group: Arc::default(), startup: Mutex::new(()) }
    }
}

impl Watch {
    // Called off the window looper, while the worker still awaits its
    // profile and cannot have created any children.
    pub fn attach(self: &Arc<Self>, pid: u32) -> io::Result<u64> {
        let _startup = self.startup.lock().unwrap();
        let group = self.group.get_or_init(Group::new);
        group.attach(pid)?;
        if self.sender.get().is_none() {
            let (tx, rx) = UnixStream::pair()?;
            tx.set_nonblocking(true)?;
            let owner = Arc::downgrade(self);
            let group = self.group.clone();
            std::thread::Builder::new().name("Browser memory".into()).spawn(move || run(owner, group.get().unwrap(), rx))?;
            let _ = self.sender.set(tx);
        }
        self.book.lock().unwrap().limit = group.limit;
        self.activity();
        Ok(group.limit)
    }

    pub fn activity(&self) {
        self.notify(ALLOCATION);
    }

    fn notify(&self, reason: u8) {
        if let Some(mut tx) = self.sender.get()
            && self.pending.fetch_max(reason, Ordering::AcqRel) < reason
        {
            // Wake once per batch, and again if its priority increases.
            let _ = tx.write_all(&[1]);
        }
    }

    pub fn admit_video<T>(&self, schedule: impl FnOnce(u64) -> (T, u64)) -> T {
        let mut book = self.book.lock().unwrap();
        let (result, bytes) = schedule(book.available());
        let changed = book.video != bytes;
        book.video = bytes;
        drop(book);
        if changed {
            self.activity();
        }
        result
    }

    // Only the most recent selection in each window needs an answer.
    pub fn reserve(&self, id: Identity, viewport: Viewport, recheck: bool) -> io::Result<bool> {
        let pixels = u64::from(viewport.width) * u64::from(viewport.height);
        let bytes = pixels.saturating_mul(12).saturating_add(16 * MIB);
        let mut book = self.book.lock().unwrap();
        if book.reserve(id, bytes) {
            if recheck {
                book.waiting.remove(&id.window);
            }
            return Ok(true);
        }
        if recheck && self.sender.get().is_some() {
            if let Some(request) = book.waiting.get_mut(&id.window)
                && request.id == id
            {
                request.bytes = bytes;
                return Ok(false);
            }
            book.waiting.insert(id.window, Selection { id, bytes, since: Instant::now() });
            drop(book);
            self.activity();
            return Ok(false);
        }
        Err(io::Error::other(tr("Close another tab to free memory, then reload this page.")))
    }

    pub fn publish(&self, window: u64, tabs: &[Tab]) {
        let entries: Vec<_> = tabs.iter().map(Entry::of).collect();
        let mut book = self.book.lock().unwrap();
        let previous = book.grants.len();
        book.grants.retain(|id, _| id.window != window || tabs.iter().any(|t| t.id == *id && t.requested && t.error.is_none() && t.state.loading));
        if let Some(retiring) = book.retiring
            && retiring.window == window
            && !tabs.iter().any(|t| t.id == retiring && t.transition.is_some())
        {
            book.retiring = None;
        } else if book.windows.get(&window) == Some(&entries) && previous == book.grants.len() {
            return;
        }
        let revisit = previous == book.grants.len()
            && book.retiring.is_none()
            && book.waiting.is_empty()
            && book.windows.get(&window).is_some_and(|old| old.len() == entries.len() && old.iter().zip(&entries).all(|(a, b)| a.same_allocation(b)));
        if entries.is_empty() {
            book.windows.remove(&window);
            book.waiting.remove(&window);
        } else {
            if let Some(request) = book.waiting.get(&window)
                && !tabs.iter().any(|t| t.id == request.id && t.hidden.is_none() && !t.requested)
            {
                book.waiting.remove(&window);
            }
            book.windows.insert(window, entries);
        }
        drop(book);
        self.notify(if revisit { REVISIT } else { ALLOCATION });
    }

    pub fn has_windows(&self, number: u64) -> bool {
        self.book.lock().unwrap().windows.values().any(|tabs| tabs.first().is_some_and(|t| t.id.profile == number))
    }

    pub fn processes(&self, profile: u64, members: Vec<Member>) {
        let mut book = self.book.lock().unwrap();
        book.owners.retain(|&(owner, _), _| owner != profile);
        for member in members {
            book.owners.entry((profile, member.view)).or_default().insert(member.pid);
        }
    }

    pub fn inspect(&self, profile: u64) -> (Usage, Vec<Entry>) {
        let usage = self.group.get_or_init(Group::new).sample(true);
        let entries = self.book.lock().unwrap().entries().filter(|e| e.id.profile == profile).collect();
        (usage, entries)
    }
}

fn run(owner: Weak<Watch>, group: &Group, mut rx: UnixStream) {
    let mut known = group.counters();
    let mut events = group.events();
    let mut psi = group.pressure.as_ref();
    // The parent may include every app on the desktop. Until a memory
    // credit or a content event brings us into reclaim range, a stall in
    // another app cannot change our decision. Keep memory.events armed.
    let mut listen_for_stalls = false;
    let mut due: Option<Instant> = None;
    let mut last: Option<Instant> = None;
    let mut pressure = false;
    loop {
        let mut fds = vec![PollFd::new(&rx, PollFlags::IN)];
        let mut index = |file| {
            let i = fds.len();
            fds.push(PollFd::new(file, PollFlags::PRI));
            i
        };
        let cgroup = events.map(&mut index);
        let trigger = psi.filter(|_| listen_for_stalls).map(&mut index);
        let timeout = due.map(|d| {
            let duration = d.saturating_duration_since(Instant::now());
            Timespec { tv_sec: duration.as_secs() as _, tv_nsec: duration.subsec_nanos() as _ }
        });
        match poll(&mut fds, timeout.as_ref()) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return,
            Ok(_) => {}
        }
        let signal = fds[0].revents();
        if signal.intersects(PollFlags::HUP | PollFlags::ERR) {
            return;
        }
        let wake = signal.contains(PollFlags::IN);
        let kernel = cgroup.map(|i| fds[i].revents()).unwrap_or_else(PollFlags::empty);
        let stall = trigger.map(|i| fds[i].revents()).unwrap_or_else(PollFlags::empty);
        drop(fds);
        if wake && !matches!(rx.read(&mut [0; 4096]), Ok(n) if n > 0) {
            return;
        }
        if !kernel.is_empty() {
            if let Some(now) = group.counters() {
                pressure |= known.is_some_and(|prior| prior != now);
                known = Some(now);
            } else {
                events = None;
            }
        }
        if stall.contains(PollFlags::PRI) {
            pressure = true;
        } else if !stall.is_empty() {
            psi = None;
        }
        let Some(watch) = owner.upgrade() else { return };
        let now = Instant::now();
        if !pressure && due.is_none_or(|when| when > now) {
            let reason = watch.pending.load(Ordering::Acquire);
            // A wake can reach the socket after its check has started.
            if reason == 0 {
                continue;
            }
            if let Some(last) = last {
                let interval = if reason == REVISIT && !listen_for_stalls { Duration::from_secs(1) } else { Duration::from_millis(200) };
                let ready = last + interval;
                if ready > now {
                    due = Some(due.map_or(ready, |d| d.min(ready)));
                    continue;
                }
            }
        }
        // A change during the page walk needs a new sample.
        watch.pending.swap(0, Ordering::AcqRel);
        let started = Instant::now();
        let usage = group.sample(false);
        let (action, (waiting, deadline)) = {
            let mut book = watch.book.lock().unwrap();
            let action = book.next(&usage, pressure);
            listen_for_stalls = book.used.saturating_add(book.grants.values().sum()) >= usage.limit * 65 / 100;
            (action, book.measured(started, Instant::now()))
        };
        last = Some(Instant::now());
        due = deadline;
        pressure = false;
        if let Some(action) = action {
            if action == Pressure::Trim {
                let check = Instant::now() + Duration::from_millis(300);
                due = Some(due.map_or(check, |earlier| earlier.min(check)));
            }
            app(AppEvent::Pressure(action));
        }
        for id in waiting {
            app(AppEvent::Pressure(Pressure::Measured(id)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Process;

    #[test]
    fn pressure_reclaims_one_exclusive_renderer_then_rechecks_real_usage() {
        let hidden = Instant::now();
        let mut book = Book::default();
        let mut usage = Usage { limit: 1024 * MIB, ..Usage::default() };
        let row = |tab: u64, pid: u32, blocked| {
            let id = Identity { profile: 1, window: 2, tab, generation: 3 };
            Entry {
                id,
                name: String::new(),
                document: 1,
                view: tab,
                resident: true,
                blocked,
                waiting: false,
                hidden: Some(hidden + Duration::from_secs(tab)),
                pids: [pid].into(),
                life: Life::Throttled,
            }
        };
        let exclusive = row(4, 13, None);
        let last = row(5, 14, None);
        book.windows.insert(2, vec![row(1, 11, None), row(2, 11, None), row(3, 12, Some("Draft")), exclusive.clone(), last.clone()]);
        for pid in 11..=14 {
            usage.processes.insert(pid, Process { pid, parent: 9, born: 0, name: String::new(), pss: Some(40 * MIB), rss: 100 * MIB, handles: None, ticks: 0 });
        }
        usage.charged = Some(640 * MIB);
        assert_eq!(book.next(&usage, false), Some(Pressure::Trim));
        assert_eq!(book.next(&usage, false), None);
        usage.charged = Some(850 * MIB);
        assert_eq!(book.next(&usage, false), Some(Pressure::Discard(exclusive.id)));
        let selected = row(6, 0, None).id;
        assert!(!book.reserve(selected, 24 * MIB));
        book.waiting.insert(selected.window, Selection { id: selected, bytes: 24 * MIB, since: hidden });
        assert_eq!(book.next(&usage, false), None);
        assert_eq!(book.measured(hidden, hidden), (vec![], Some(hidden + MAX_WAIT)));
        book.windows.get_mut(&2).unwrap().retain(|e| e.id != exclusive.id);
        book.retiring = None;
        usage.charged = Some(701 * MIB);
        assert_eq!(book.next(&usage, false), Some(Pressure::Discard(last.id)));
        assert_eq!(book.measured(hidden, hidden), (vec![selected], None));
        assert!(book.reserve(selected, 24 * MIB));
        book.grants.remove(&selected);
        book.waiting.insert(selected.window, Selection { id: selected, bytes: 200 * MIB, since: hidden });
        assert_eq!(book.measured(hidden, hidden + MAX_WAIT), (vec![selected], None));
        assert!(!book.reserve(selected, 200 * MIB));
        book.retiring = None;
        book.windows.get_mut(&2).unwrap().retain(|e| e.blocked.is_some());
        assert_eq!(book.next(&usage, false), Some(Pressure::Exhausted));
        assert!(!book.reserve(exclusive.id, 24 * MIB));
        usage.charged = Some(530 * MIB);
        assert_eq!(book.next(&usage, false), None);
        assert!(book.reserve(exclusive.id, 230 * MIB));
        assert!(!book.reserve(last.id, 110 * MIB));
    }
}
