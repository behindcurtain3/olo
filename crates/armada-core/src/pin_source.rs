//! A pin fed by a script (Ben's request 46; ARMADA-HOST-3 point 14): its owner's command,
//! run every so many seconds while someone has the pin's project's pins in front of them, the
//! pin's data becoming what it prints (`olo_armada_proto::pin_source`).
//!
//! A run is its owner's job in every respect but a job's record: started by the job road's
//! [`crate::jobs::job_command`] (its agent's init, environment, folder and identity: an `oa`
//! it runs is its owner's, [`crate::endpoints::Whose::Source`]), at nice 10, with no input,
//! what it prints read into memory and capped, and ended at its deadline with all it
//! started. No log, no record, no event of a run; it takes no slot and starts no job (asked
//! from a run, each is refused in words: [`ArmadaEngine::asked_by_a_source`]). What a run
//! may change is its pin's data alone, as its owner's `oa pin data` may; a run that fails
//! changes no data, and the pin says so (its `source_state`), its owner told once.
//!
//! Idle costs nothing: the thread that starts runs is there only while a source can run
//! (someone has its project's Pins tab in front of them, or it runs `always`), and waits on
//! a condition, woken by what changes that (a place, a source set or let go, a run's end).
//! A source whose output hasn't changed for [`SOURCE_RESTS_AFTER_SECS`], while nobody's
//! place in its project has, rests: it runs every [`SOURCE_RESTING_EVERY_SECS`] until one
//! of them changes.
//!
//! (One order of locks: the engine's `pin_writes`, then [`Sources`]' own. Nothing that holds
//! the sources' lock asks for `pin_writes`, the database's writes of a pin, a push or a
//! delivery.)

use std::collections::{HashMap, HashSet};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::process::Stdio;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

use olo_armada_proto::pin_source::{
    PinSource, PinSourceState, SOURCE_ALWAYS_EVERY_LEAST_SECS, SOURCE_COMMAND_MOST_BYTES, SOURCE_DEADLINE_LEAST_SECS, SOURCE_DEADLINE_MOST_SECS, SOURCE_EVERY_LEAST_SECS,
    SOURCE_EVERY_MOST_SECS, SOURCE_GRACE_SECS, SOURCE_LINE_MOST, SOURCE_RESTING_EVERY_SECS, SOURCE_RESTS_AFTER_SECS, SOURCE_WORDS_MOST, SOURCES_A_PROJECT, SOURCES_ALWAYS_A_PROJECT,
    SourceAsk, source_run_held_secs,
};
use olo_armada_proto::presence::{Place, PlaceTab};
use olo_armada_proto::{CallerContext, EventKind, PIN_MAX_BYTES, PinInfo, ResponseData, now_ms};

use super::ArmadaEngine;
use super::activity::Actor;

/// A pin, by its project and its name.
type Key = (String, String);

/// How long a run ended at its deadline (or let go) is given to end on `SIGTERM` before all
/// of it is killed, and how long that is waited for after: the protocol's, which its
/// clients wait on too.
const GRACE: Duration = Duration::from_secs(SOURCE_GRACE_SECS);

/// The pins' sources the daemon knows, who has what in front of them, and the runs under way.
#[derive(Default)]
pub(crate) struct Sources {
    st: Mutex<State>,
    /// Woken as what the runs' thread waits for changes, and at each run's end.
    woken: Condvar,
}

#[derive(Default)]
struct State {
    /// Each pin's source, set by its owner, as the daemon has it.
    known: HashMap<Key, Known>,
    /// The projects someone has their Pins tab in front of now.
    in_front: HashSet<String>,
    /// Each project's places, as last told, and when one of them last changed (the engine's
    /// clock): a source rests only while none has.
    places: HashMap<String, Vec<(u64, Place)>>,
    moved_ms: HashMap<String, i64>,
    /// Agents (project, handle) whose sources start no run: being pruned.
    held: HashSet<Key>,
    // A refused prune must not release an independent quota hold.
    account_held: HashSet<Key>,
    pruning: HashSet<Key>,
    // A pin can be replaced between spawn and wait. Keep its owner's
    // outstanding count until the original child has been reaped.
    awaiting_exit: HashMap<Key, usize>,
    /// The runs under way, by their process (their group's leader): whose.
    runs: HashMap<libc::pid_t, Key>,
    /// Whether the thread that starts runs is there.
    timer: bool,
    /// The last turn the scheduler checked while a source was running.
    #[cfg(test)]
    checked_ms: Option<i64>,
    /// Counted at each change it is woken for: one made between its look and its wait is
    /// seen as it comes to wait, not lost till its next due.
    woke: u64,
    /// A number for each setting of a source: a run of one set again or taken off since is
    /// let go, and what it printed thrown away.
    sets: u64,
}

struct Known {
    /// Whose command it is, and whose job each run is: the agent that set it.
    owner: String,
    source: PinSource,
    /// Its setting's number ([`State::sets`]).
    set: u64,
    /// When its last run started (the engine's clock); none: due now.
    started_ms: Option<i64>,
    /// When its last run ended.
    ended_ms: i64,
    /// When what it printed last changed the pin's data, or it was set: it rests after
    /// [`SOURCE_RESTS_AFTER_SECS`] of neither.
    changed_ms: i64,
    /// Its run under way, from when it is started until its end is done: its process, once
    /// there.
    running: Option<Option<libc::pid_t>>,
    /// How many of its runs have ended: a run asked for waits for the next.
    ended: u64,
    /// How it has gone.
    state: PinSourceState,
    /// How often it ran as last seen with its project's pins in front of someone: a change
    /// of it (it rests, or stops) is pushed to them ([`runs_when_due`]). None: not in front.
    shown_every: Option<u32>,
}

/// How a run went.
enum Outcome {
    /// It ended well, having printed this.
    Printed(Vec<u8>),
    /// It failed: why, in words, its last line among them.
    Failed(String),
}

impl Sources {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Those waiting on the sources woken: the runs' thread, and a run asked for.
    fn poke(&self, st: &mut State) {
        st.woke += 1;
        self.woken.notify_all();
    }
}

/// How often `k` runs now, in seconds, and why where that isn't as it was set; None where
/// it doesn't run of itself now (paused, its owner being removed, or nobody has its
/// project's pins in front of them and it doesn't run always).
fn every_now(k: &Known, key: &Key, st_in_front: &HashSet<String>, moved_ms: &HashMap<String, i64>, held: &HashSet<Key>, now: i64) -> Option<(u32, Option<String>)> {
    if k.source.paused_by.is_some() || held.contains(&(key.0.clone(), k.owner.clone())) {
        return None;
    }
    if !st_in_front.contains(&key.0) {
        return k.source.always.then_some((k.source.every_secs, None));
    }
    let rests_ms = i64::from(SOURCE_RESTS_AFTER_SECS) * 1000;
    let moved = moved_ms.get(&key.0).copied().unwrap_or(0);
    if now - k.changed_ms >= rests_ms && now - moved >= rests_ms && k.source.every_secs < SOURCE_RESTING_EVERY_SECS {
        let why = format!("its output hasn't changed for {} minutes, nor has anyone's place in the project: every minute until one does", SOURCE_RESTS_AFTER_SECS / 60);
        return Some((SOURCE_RESTING_EVERY_SECS, Some(why)));
    }
    Some((k.source.every_secs, None))
}

/// When `k`, running every `every_ms`, is due: now where it hasn't run since it could; else
/// a whole number of periods after its last start, past its last run's end (a run that
/// took longer than its period skips the turns it covered).
fn due_at(k: &Known, every_ms: i64, now: i64) -> i64 {
    let Some(started) = k.started_ms else { return now };
    let periods = ((k.ended_ms - started).max(0) / every_ms.max(1)) + 1;
    started + every_ms * periods
}

/// The seconds a run of a source of `every_secs` may take.
fn deadline_secs(every_secs: u32) -> u32 {
    every_secs.clamp(SOURCE_DEADLINE_LEAST_SECS, SOURCE_DEADLINE_MOST_SECS)
}

/// `text`'s last line that says anything, its control characters out, at most
/// [`SOURCE_LINE_MOST`] characters.
fn last_line(text: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(text);
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    let clean: String = line.chars().filter(|c| !c.is_control()).collect();
    let mut kept: String = clean.chars().take(SOURCE_LINE_MOST).collect();
    if clean.chars().count() > SOURCE_LINE_MOST {
        kept.push('…');
    }
    Some(kept)
}

/// The run of process group `pgid` (its leader `pidfd`, not yet reaped), ended by the thread
/// that waits for it: `SIGTERM` to the group, and all of it killed (what left the group too)
/// where its leader hasn't ended within [`GRACE`].
fn end_run(pgid: libc::pid_t, pidfd: &OwnedFd) {
    // SAFETY: kill takes numbers; its leader isn't reaped, so the group's number is its own.
    unsafe {
        libc::kill(-pgid, libc::SIGTERM);
    }
    let mut polled = libc::pollfd { fd: pidfd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: poll on our own descriptor.
    unsafe { libc::poll(&mut polled, 1, GRACE.as_millis() as i32) };
    olo_armada_pty::tree::kill_descendants(pgid);
    // SAFETY: as above.
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

/// Run `pgid` sent `sig` by another thread than its own, where it is still under way: one
/// that thread has let go of may have been reaped, its number another's.
fn signal_run(st: &State, pgid: libc::pid_t, sig: libc::c_int) {
    if pgid > 0 && st.runs.contains_key(&pgid) {
        if sig == libc::SIGKILL {
            olo_armada_pty::tree::kill_descendants(pgid);
        }
        // SAFETY: kill takes numbers; the run isn't reaped while it is registered.
        unsafe {
            libc::kill(-pgid, sig);
        }
    }
}

impl ArmadaEngine {
    /// The sources' state, held.
    fn sources_lock(&self) -> MutexGuard<'_, State> {
        self.sources.lock()
    }

    /// The processes of the pins' sources' runs under way, which the daemon's update in place
    /// names to its next build to wait for ([`crate::jobs::UpdateHold::hand_over_children`]):
    /// the exec ends them (their init's parent-death signal), and the next build runs each
    /// source again at once.
    pub fn source_runs(&self) -> Vec<libc::pid_t> {
        self.sources_lock().runs.keys().copied().collect()
    }

    /// The pins' sources there are, known as the daemon starts (or takes over from the one
    /// before it, whose runs ended with it): each runs when its time comes, as anything
    /// else does. (`run_daemon`, once the socket is bound.)
    pub fn take_up_sources(&self) {
        let pins = self.db.pins_with_sources().unwrap_or_default();
        let now = self.clock_ms();
        {
            let mut st = self.sources_lock();
            for pin in pins {
                let Some(source) = pin.source.clone() else { continue };
                st.sets += 1;
                let set = st.sets;
                st.known.insert(
                    (pin.tree_id.clone(), pin.name.clone()),
                    Known {
                        owner: source.set_by.clone(),
                        source,
                        set,
                        started_ms: None,
                        ended_ms: 0,
                        changed_ms: now,
                        running: None,
                        ended: 0,
                        state: pin.source_state.clone().unwrap_or_default(),
                        shown_every: None,
                    },
                );
            }
        }
        self.sources_wake();
    }

    /// The people's places changed: which projects someone has their pins in front of now,
    /// and in which anyone's place changed (a source there stops resting). A project come
    /// in front runs its sources at once: what they show may be old.
    pub(super) fn sources_places_changed(&self) {
        let by_project = self.people.places_by_project();
        let now = self.clock_ms();
        {
            let mut st = self.sources_lock();
            let in_front: HashSet<String> = by_project.iter().filter(|(_, places)| places.iter().any(|(_, p)| p.tab == Some(PlaceTab::Pins))).map(|(t, _)| t.clone()).collect();
            let projects: HashSet<String> = st.places.keys().chain(by_project.keys()).cloned().collect();
            for project in projects {
                if st.places.get(&project) != by_project.get(&project) {
                    st.moved_ms.insert(project, now);
                }
            }
            let came: Vec<String> = in_front.difference(&st.in_front).cloned().collect();
            for (key, k) in st.known.iter_mut() {
                if came.contains(&key.0) {
                    k.started_ms = None;
                }
            }
            st.in_front = in_front;
            st.places = by_project.into_iter().collect();
        }
        self.sources_wake();
    }

    /// The thread that starts runs as they come due woken, and started where it isn't there
    /// and a source can run now.
    fn sources_wake(&self) {
        let mut st = self.sources_lock();
        self.sources.poke(&mut st);
        let now = self.clock_ms();
        let State { known, in_front, moved_ms, held, timer, .. } = &mut *st;
        if *timer || !known.iter().any(|(key, k)| every_now(k, key, in_front, moved_ms, held, now).is_some()) {
            return;
        }
        let weak = self.self_weak.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let sources = Arc::clone(&self.sources);
        *timer = std::thread::Builder::new().name("armada-pin-sources".into()).spawn(move || runs_when_due(&weak, &sources)).is_ok();
    }

    /// A run of pin `key`'s source (setting `set`, of `owner`), started on a thread of its
    /// own, which waits for it (its init's parent-death signal is that thread's), and whose
    /// end is told ([`Self::source_ended`]). Marked as running already.
    fn start_run(self: &Arc<Self>, key: Key, set: u64, owner: String, source: PinSource) {
        let eng = Arc::clone(self);
        let (k2, o2) = (key.clone(), owner.clone());
        let started = std::thread::Builder::new().name("armada-pin-run".into()).spawn(move || {
            let outcome = eng.run_source(&k2, set, &o2, &source);
            eng.source_ended(&k2, set, outcome);
        });
        if started.is_err() {
            self.source_ended(&key, set, Outcome::Failed("the daemon couldn't start a thread for it".into()));
        }
    }

    /// One run of `source`, its owner's, as its owner's job runs (its init, environment,
    /// folder and identity), at nice 10 and with no input: what it printed, or how it failed.
    fn run_source(&self, key: &Key, set: u64, owner: &str, source: &PinSource) -> Outcome {
        let Ok(agent) = self.db.get_agent(&key.0, owner) else {
            return Outcome::Failed(format!("its owner, {owner}, is no longer in the project"));
        };
        let init = self.agent_init.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let agents = crate::jobs::AgentsJob { init, env: self.job_env(&agent) };
        let mut cmd = crate::jobs::job_command(&source.command, &source.cwd, Some(&agents));
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: setpriority alone, between fork and exec.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                Ok(())
            });
        }
        let identity = self.ownership.programs.get().map(|_| (key.0.clone(), owner.to_owned()));
        if let Some(identity) = &identity {
            let blocked = self.db.account_blocked(&agent);
            let mut st = self.sources_lock();
            if blocked || st.held.contains(identity) {
                return Outcome::Failed("Account Pool has paused this source.".into());
            }
            *st.awaiting_exit.entry(identity.clone()).or_default() += 1;
        }
        let finished = || {
            if let Some(identity) = &identity {
                let mut st = self.sources_lock();
                if let Some(count) = st.awaiting_exit.get_mut(identity) {
                    *count -= 1;
                    if *count == 0 { st.awaiting_exit.remove(identity); }
                }
                self.sources.poke(&mut st);
            }
        };
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                finished();
                return Outcome::Failed(format!("it couldn't start: {e}"));
            }
        };
        let pid = child.id() as libc::pid_t;
        let ours = {
            let mut st = self.sources_lock();
            st.runs.insert(pid, key.clone());
            match st.known.get_mut(key).filter(|k| k.set == set) {
                Some(k) => {
                    k.running = Some(Some(pid));
                    true
                }
                None => false,
            }
        };
        let read = match pidfd_of(pid) {
            Err(why) => Err(why),
            Ok(pidfd) => {
                let read = if ours { self.read_run(&mut child, &pidfd, deadline_secs(source.every_secs)) } else { Err("it was let go as it started".into()) };
                // (Whatever of it is still there ended, before it is reaped: at its deadline,
                // let go, or what it left. Its leader not yet reaped, its group's number is
                // its own.)
                match &read {
                    // SAFETY: kill takes numbers.
                    Ok(_) => unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    },
                    Err(_) => end_run(pid, &pidfd),
                }
                read
            }
        };
        // (Let go of before it is reaped: another thread signals it only while it is here.)
        self.sources_lock().runs.remove(&pid);
        let status = child.wait();
        if status.is_ok() { finished(); }
        let (printed, said_err) = match read {
            Ok(read) => read,
            Err(why) => return Outcome::Failed(why),
        };
        let line = || last_line(&said_err).or_else(|| last_line(&printed)).map(|l| format!(": “{l}”")).unwrap_or_default();
        match status {
            Ok(st) if st.success() => Outcome::Printed(printed),
            Ok(st) => match (st.code(), std::os::unix::process::ExitStatusExt::signal(&st)) {
                (Some(code), _) => Outcome::Failed(format!("it exited {code}{}", line())),
                (None, Some(sig)) => Outcome::Failed(format!("it was ended by signal {sig}{}", line())),
                (None, None) => Outcome::Failed(format!("it ended oddly{}", line())),
            },
            Err(e) => Outcome::Failed(format!("its end wasn't known: {e}")),
        }
    }

    /// What `child` prints, out and error, until it has ended (`pidfd`, its process's), at
    /// most [`PIN_MAX_BYTES`] of what it prints (more fails it), within `deadline` seconds of
    /// the engine's clock. Never reaped here.
    fn read_run(&self, child: &mut std::process::Child, pidfd: &OwnedFd, deadline: u32) -> Result<(Vec<u8>, Vec<u8>), String> {
        let (mut stdout, mut stderr) = (child.stdout.take(), child.stderr.take());
        for fd in [stdout.as_ref().map(|p| p.as_raw_fd()), stderr.as_ref().map(|p| p.as_raw_fd())].into_iter().flatten() {
            // SAFETY: fcntl on our own pipe's descriptor.
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let until = self.clock_at() + Duration::from_secs(u64::from(deadline));
        #[cfg(test)]
        self.clock_wait_set("pin_source_deadline");
        let mut ended = false;
        loop {
            drain(&mut stdout, &mut out);
            if out.len() > PIN_MAX_BYTES {
                return Err(format!("it printed more than {} KiB", PIN_MAX_BYTES / 1024));
            }
            drain(&mut stderr, &mut err);
            // (Its error's last 4 KiB: its last line is what is said.)
            if err.len() > 8192 {
                err.drain(..err.len() - 4096);
            }
            // (Its process ended: what it printed is read once more, all of it now, and done.
            // What it left holding its output is ended with its group.)
            if ended {
                return Ok((out, err));
            }
            let left = until.saturating_duration_since(self.clock_at());
            if left.is_zero() {
                return Err(format!("it didn't end within {deadline} s, and was ended"));
            }
            let mut polled: Vec<libc::pollfd> = [stdout.as_ref().map(|p| p.as_raw_fd()), stderr.as_ref().map(|p| p.as_raw_fd()), Some(pidfd.as_raw_fd())]
                .into_iter()
                .flatten()
                .map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 })
                .collect();
            let wait = left.min(super::keep_going::CLOCK_STEP).as_millis().min(i32::MAX as u128) as i32;
            // SAFETY: poll on descriptors of ours, the count given.
            unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, wait) };
            ended = polled.last().is_some_and(|p| p.revents != 0);
        }
    }

    /// A run of pin `key`'s source (setting `set`) ended as `outcome` says: its pin's data
    /// and state as it says, where it is still that setting's (a pin removed, or its source
    /// set again or taken off, meanwhile, keeps nothing of it), and those waiting told.
    fn source_ended(&self, key: &Key, set: u64, outcome: Outcome) {
        let now = self.clock_ms();
        let mut pushed = false;
        let mut failed_first: Option<(String, String, PinSource)> = None;
        let told;
        // (What the pin waits on, newly, told as its owner's ask: said once it is saved.)
        let mut asked: Option<(Actor, String, super::activity::PinAsk)> = None;
        {
            let _writing = self.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
            let pin = self.db.get_pin(&key.0, &key.1).ok().flatten();
            let mut st = self.sources_lock();
            let Some(k) = st.known.get_mut(key).filter(|k| k.set == set) else {
                self.sources.poke(&mut st);
                return;
            };
            k.ended_ms = now;
            k.state.last_run_at = Some(now_ms());
            let Some(mut pin) = pin else {
                k.running = None;
                k.ended += 1;
                self.sources.poke(&mut st);
                return;
            };
            // (What the pin's data would be: what it printed, or with `--merge` its keys set
            // in the data, as `oa pin data --merge` sets them: onto data that is no object
            // (a pin made with none is `null`), what it printed is the data. The pin's own
            // data is never taken out of it here: a failure leaves it as it was.)
            let data = match outcome {
                Outcome::Printed(printed) => match serde_json::from_slice::<serde_json::Value>(&printed) {
                    Err(e) => Err(format!("what it printed isn't JSON ({e}){}", last_line(&printed).map(|l| format!(": “{l}”")).unwrap_or_default())),
                    Ok(value) => match (k.source.merge, &pin.data, value) {
                        (true, serde_json::Value::Object(old), serde_json::Value::Object(new)) => {
                            let mut merged = old.clone();
                            merged.extend(new);
                            Ok(serde_json::Value::Object(merged))
                        }
                        (true, _, new @ serde_json::Value::Object(_)) => Ok(new),
                        (true, _, other) => Err(format!("its output is merged into the pin's data (--merge), key by key, and it printed {}, which has no keys: print a JSON object", kind_of(&other))),
                        (false, _, value) => Ok(value),
                    },
                },
                Outcome::Failed(why) => Err(why),
            };
            let data = data.and_then(|data| match serde_json::to_vec(&data).map_or(usize::MAX, |v| v.len()) {
                bytes if bytes > PIN_MAX_BYTES => Err(format!("what it printed makes the pin's data {} KiB, more than the {} KiB a pin's data may be", bytes / 1024, PIN_MAX_BYTES / 1024)),
                _ => Ok(data),
            });
            // (A kind's pin: its view made again of what it printed, with today's kind, as
            // `oa pin data` makes it; data that hasn't the kind's shape is the run's failure,
            // naming the key (and both versions where the pin's was made with another), the
            // pin as it was. Its data the same, made again only where its view was made with
            // another version of its kind.)
            let data = data.and_then(|data| {
                let today = pin.kind.as_deref().and_then(olo_armada_proto::pin_kinds::kind).map(|k| k.version());
                if pin.kind.is_none() || (data == pin.data && pin.kind_version == today) {
                    return Ok((data, None));
                }
                let mut made = pin.clone();
                made.data = data.clone();
                super::pin_kind::made(&mut made).map(|()| (data, Some(made)))
            });
            match data {
                Ok((data, made)) => {
                    // (Output that didn't change saves and pushes nothing, and lets it rest.)
                    let changed = data != pin.data || made.as_ref().is_some_and(|m| (&m.view, m.kind_version) != (&pin.view, pin.kind_version));
                    let was_failing = k.state.failing_since.take().is_some();
                    k.state.failed = None;
                    if changed {
                        if let Some(made) = made {
                            (pin.view, pin.folds, pin.kind_version, pin.waits) = (made.view, made.folds, made.kind_version, made.waits);
                        }
                        pin.data = data;
                        pin.data_updated_at = now_ms();
                        let set_at = pin.data_updated_at;
                        super::pin_press::items_acted(&mut pin, set_at);
                        k.changed_ms = now;
                    }
                    pushed = changed || was_failing;
                }
                Err(why) => {
                    if k.state.failing_since.is_none() {
                        failed_first = Some((pin.title.clone(), why.clone(), k.source.clone()));
                        pushed = true;
                    }
                    k.state.failing_since.get_or_insert(now_ms());
                    k.state.failed = Some(why);
                }
            }
            let saved = PinSourceState { last_run_at: k.state.last_run_at, failing_since: k.state.failing_since, failed: k.state.failed.clone(), ..Default::default() };
            let owner = Actor { handle: Some(k.source.set_by.clone()), ..Actor::default() };
            drop(st);
            // (Its owner's word that it failed kept before the pin says so: whoever reads the
            // pin failing finds its owner told, and a daemon that ends between the two tells
            // it again at its next run. Kept after, a daemon ending between never told it (its
            // next run found it failing already), and a test reading the owner's inbox as the
            // pin said so found it empty, 22 suites in 36.)
            told = failed_first.as_ref().and_then(|(title, why, source)| {
                let (tree, name) = key;
                let words = format!(
                    "Your pin “{title}” ({name}): its source failed: {why}. The pin keeps its data, and says to people that its source failed until a run goes well. Its command: {} (in {}). Mend it, or take it off: oa pin source {tree} {name} --off",
                    source.command_said(),
                    source.cwd
                );
                self.keep_own_words(tree, &source.set_by, &words, olo_armada_proto::InboxKind::PinSourceFailed)
            });
            if pushed {
                pin.source_state = Some(saved);
                let waits_told = self.pin_waits_told(&key.0, &mut pin, &owner);
                if self.db.save_pin(&pin).is_ok() {
                    asked = waits_told.map(|ask| (owner, pin.title.clone(), ask));
                    let pins = self.db.list_pins(&key.0).unwrap_or_default();
                    self.pins_pushed(&key.0, &pins);
                }
            }
            // (Its end counted, and whoever waits for it let go (a Run asked), once its pin is
            // saved: let go before, a Run was answered with the pin as it was before its run.)
            let mut st = self.sources_lock();
            if let Some(k) = st.known.get_mut(key).filter(|k| k.set == set) {
                k.running = None;
                k.ended += 1;
            }
            self.sources.poke(&mut st);
        }
        if let Some((by, title, ask)) = asked {
            self.pin_asked(&key.0, &by, &key.1, &title, &ask);
        }
        if let Some((title, _, source)) = failed_first {
            let (tree, name) = key;
            let owner = Actor { handle: Some(source.set_by.clone()), ..Actor::default() };
            self.pin_changed(tree, name, &title, owner);
            if let Some(kept) = told {
                self.give_own_words(kept);
            }
        }
        self.sources_wake();
    }

    /// Request `PinSource`: a pin's source set (by its owner alone), paused, resumed, run
    /// now or taken off (by its owner, the project's lead or a person). Refused, in words,
    /// where the project is none, as a job is.
    pub(super) fn pin_source_request(&self, caller: &CallerContext, tree_id: String, name: String, ask: SourceAsk) -> Result<ResponseData, (String, String)> {
        let dbe = |e: crate::db::DbError| e.refusal();
        if matches!(self.db.get_tree(&tree_id), Err(crate::db::DbError::NotFound(_))) {
            return Err(super::projects::no_project_for(&tree_id, "a pin's source runs in a project, as every job does"));
        }
        let asking = self.resolve_caller_agent(caller)?;
        let key = (tree_id.clone(), name.clone());
        let no_pin = || ("no_such_pin".to_owned(), format!("project `{tree_id}` has no pin `{name}`"));
        match ask {
            SourceAsk::Set { command, cwd, every_secs, merge, always } => {
                let actor = self.actor_of(caller, asking.as_ref());
                let (title, source) = {
                    let _writing = self.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
                    let mut pin = self.db.get_pin(&tree_id, &name).map_err(dbe)?.ok_or_else(no_pin)?;
                    let Some(agent) = asking.as_ref() else {
                        return Err(("pin_forbidden".into(), format!(
                            "a pin's source is its owner's command, run as that agent: {} sets it, from its own session. A person pauses, resumes, runs or stops one: the pin's menu, or oa pin source {tree_id} {name} --pause|--resume|--run|--off",
                            pin.owner
                        )));
                    };
                    if self.is_persons_terminal(&tree_id, &pin.owner) {
                        return Err(("pin_forbidden".into(), format!("pin `{name}` is a person's terminal's: a person's pin has no source")));
                    }
                    if agent.manifest.handle != pin.owner {
                        return Err(("pin_forbidden".into(), format!("pin `{name}` is {}'s: its source is its owner's command, set by it alone", pin.owner)));
                    }
                    let bytes: usize = command.iter().map(|w| w.len() + 1).sum();
                    if command.is_empty() || command.len() > SOURCE_WORDS_MOST || bytes > SOURCE_COMMAND_MOST_BYTES || command.iter().any(|w| w.contains('\0')) {
                        return Err((
                            "invalid_request".into(),
                            format!("a source's command is a program and its arguments, at most {SOURCE_WORDS_MOST} words and {SOURCE_COMMAND_MOST_BYTES} bytes, after `--`"),
                        ));
                    }
                    let least = if always { SOURCE_ALWAYS_EVERY_LEAST_SECS } else { SOURCE_EVERY_LEAST_SECS };
                    if every_secs < least || every_secs > SOURCE_EVERY_MOST_SECS {
                        let what = if always { "a source that runs always" } else { "a source" };
                        return Err(("invalid_request".into(), format!("{what} runs every {least} to {SOURCE_EVERY_MOST_SECS} seconds (`--every`), not {every_secs}")));
                    }
                    let cwd = cwd.unwrap_or_else(|| agent.manifest.cwd.clone());
                    if !std::path::Path::new(&cwd).is_absolute() {
                        return Err(("invalid_request".into(), format!("a source's folder is a whole path (`--cwd`), not `{cwd}`")));
                    }
                    let path = self.job_env(agent).get("PATH").cloned();
                    crate::jobs::start_check(&cwd, &command, path.as_deref(), "its agent's").map_err(|e| ("source_cannot_start".to_owned(), format!("the source of pin `{name}` can’t start: {e}")))?;
                    let others: Vec<PinInfo> = self.db.list_pins(&tree_id).map_err(dbe)?.into_iter().filter(|p| p.name != name && p.source.is_some()).collect();
                    if others.len() >= SOURCES_A_PROJECT {
                        return Err(("too_many_sources".into(), format!("the pins of project `{tree_id}` have {SOURCES_A_PROJECT} sources, the most there may be: take one off first (oa pin source {tree_id} NAME --off)")));
                    }
                    if always && others.iter().filter(|p| p.source.as_ref().is_some_and(|s| s.always)).count() >= SOURCES_ALWAYS_A_PROJECT {
                        return Err((
                            "too_many_sources".into(),
                            format!("the pins of project `{tree_id}` have {SOURCES_ALWAYS_A_PROJECT} sources that run always, the most there may be: this one can run while someone has its pins in front of them (no --always)"),
                        ));
                    }
                    // (A pause stands through a new command: it is lifted only by whoever made
                    // it or one above, `--resume`; the answer says it is paused.)
                    let paused_by = pin.source.as_ref().and_then(|s| s.paused_by.clone());
                    let source = PinSource { command, cwd, every_secs, merge, always, paused_by, set_at: now_ms(), set_by: agent.manifest.handle.clone() };
                    pin.source = Some(source.clone());
                    pin.source_state = None;
                    self.db.save_pin(&pin).map_err(dbe)?;
                    let now = self.clock_ms();
                    let mut st = self.sources_lock();
                    st.sets += 1;
                    let set = st.sets;
                    let was = st.known.insert(
                        key.clone(),
                        Known {
                            owner: source.set_by.clone(),
                            source: source.clone(),
                            set,
                            started_ms: None,
                            ended_ms: 0,
                            changed_ms: now,
                            running: None,
                            ended: 0,
                            state: PinSourceState::default(),
                            shown_every: None,
                        },
                    );
                    // (One set again while it ran: that run let go, what it prints thrown away.)
                    if let Some(Some(Some(pgid))) = was.map(|k| k.running) {
                        let_go(&st, pgid);
                    }
                    (pin.title, source)
                };
                let summary = format!("{} set the source of the pin “{title}”: {} in {}, every {} s{}", agent_said(&actor), source.command_said(), source.cwd, source.every_secs, if source.always { ", always" } else { "" });
                let payload = serde_json::json!({ "name": name, "title": title, "command": source.command, "cwd": source.cwd, "every_secs": source.every_secs, "merge": source.merge, "always": source.always });
                let _ = self.emit(&tree_id, actor.agent_id.as_deref(), actor.handle.as_deref(), EventKind::PinSourceSet, summary, payload, None);
                let pins = self.db.list_pins(&tree_id).map_err(dbe)?;
                self.pins_pushed(&tree_id, &pins);
                self.sources_wake();
                Ok(ResponseData::Pins(self.sources_as_they_are(pins)))
            }
            SourceAsk::Pause | SourceAsk::Resume | SourceAsk::Off => {
                let actor = self.actor_of(caller, asking.as_ref());
                let title = {
                    let _writing = self.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
                    let mut pin = self.db.get_pin(&tree_id, &name).map_err(dbe)?.ok_or_else(no_pin)?;
                    self.may_work_source(&pin, asking.as_ref())?;
                    let Some(source) = pin.source.as_mut() else {
                        return Err(no_source(&tree_id, &name));
                    };
                    let mine = self.asking_rank(&tree_id, asking.as_ref());
                    let standing = source.paused_by.clone().map(|by| {
                        let rank = self.pause_rank(&tree_id, &by);
                        (by, rank)
                    });
                    match (&ask, standing) {
                        // (A pause by one above stands as theirs: one below asking it again
                        // changes nothing, and nothing is saved or said.)
                        (SourceAsk::Pause, Some((_, rank))) if rank > mine => {
                            return Ok(ResponseData::Pins(self.sources_as_they_are(self.db.list_pins(&tree_id).map_err(dbe)?)));
                        }
                        (SourceAsk::Pause, _) => source.paused_by = Some(agent_said(&actor)),
                        (ask, Some((by, rank))) if rank > mine => {
                            let what = if matches!(ask, SourceAsk::Resume) { "resume it" } else { "take it off" };
                            return Err(paused_above(&name, &by, rank, what));
                        }
                        (SourceAsk::Resume, _) => source.paused_by = None,
                        _ => {
                            pin.source = None;
                            pin.source_state = None;
                        }
                    }
                    self.db.save_pin(&pin).map_err(dbe)?;
                    let mut st = self.sources_lock();
                    match &pin.source {
                        Some(source) => {
                            if let Some(k) = st.known.get_mut(&key) {
                                let resumed = k.source.paused_by.is_some() && source.paused_by.is_none();
                                k.source = source.clone();
                                if resumed {
                                    k.started_ms = None;
                                }
                            }
                        }
                        None => {
                            if let Some(Some(Some(pgid))) = st.known.remove(&key).map(|k| k.running) {
                                let_go(&st, pgid);
                            }
                        }
                    }
                    pin.title
                };
                // (Taken off: an item of Activity's own. Paused or resumed: a change.)
                if matches!(ask, SourceAsk::Off) {
                    self.source_taken_off(&tree_id, &name, &title, &actor, None);
                } else {
                    self.pin_changed(&tree_id, &name, &title, actor);
                }
                let pins = self.db.list_pins(&tree_id).map_err(dbe)?;
                self.pins_pushed(&tree_id, &pins);
                self.sources_wake();
                Ok(ResponseData::Pins(self.sources_as_they_are(pins)))
            }
            SourceAsk::Run => {
                let pin = self.db.get_pin(&tree_id, &name).map_err(dbe)?.ok_or_else(no_pin)?;
                self.may_work_source(&pin, asking.as_ref())?;
                let Some(source) = &pin.source else {
                    return Err(no_source(&tree_id, &name));
                };
                // (Paused by one above: theirs to run while it stands, as to lift.)
                if let Some(by) = &source.paused_by {
                    let rank = self.pause_rank(&tree_id, by);
                    if rank > self.asking_rank(&tree_id, asking.as_ref()) {
                        return Err(paused_above(&name, by, rank, "run it"));
                    }
                }
                self.run_now_and_wait(&key)?;
                Ok(ResponseData::Pins(self.sources_as_they_are(self.db.list_pins(&tree_id).map_err(dbe)?)))
            }
            SourceAsk::Unknown => Err(("invalid_request".into(), "a pin's source is set, paused, resumed, run or taken off: this daemon knows no other ask of it (update it)".into())),
        }
    }

    /// Whether the one asking (`agent`, none a person) may pause, resume, run or stop `pin`'s
    /// source: its owner, the project's lead or a person.
    fn may_work_source(&self, pin: &PinInfo, agent: Option<&crate::db::StoredAgent>) -> Result<(), (String, String)> {
        match agent {
            Some(agent) if agent.manifest.handle != pin.owner && !self.is_tree_lead_or_operator(&pin.tree_id, Some(agent)) => Err((
                "pin_forbidden".into(),
                format!("the source of pin `{}` is {}’s: it, the project’s lead or a person pauses, resumes, runs or stops it", pin.name, pin.owner),
            )),
            _ => Ok(()),
        }
    }

    /// How the one asking ranks over a pause (`agent`, none a person): a person above the
    /// project's lead above the source's owner. A pause is lifted, and a source paused run
    /// or taken off, by whoever paused it or one above (the lead's ruling, from ruling 14:
    /// "a person pauses or stops them at the pin").
    fn asking_rank(&self, tree: &str, agent: Option<&crate::db::StoredAgent>) -> u8 {
        match agent {
            None => 3,
            Some(agent) if self.is_tree_lead_or_operator(tree, Some(agent)) => 2,
            Some(_) => 1,
        }
    }

    /// How a pause by `paused_by` ranks ([`Self::asking_rank`]): a person's ("@NAME"), the
    /// project's lead's, or its owner's.
    fn pause_rank(&self, tree: &str, paused_by: &str) -> u8 {
        if paused_by.starts_with('@') {
            3
        } else if self.is_handle_tree_lead(tree, paused_by) {
            2
        } else {
            1
        }
    }

    /// Pin `name`'s source taken off, by `by` (`given`: the pin given by a person from its
    /// owner to another, whose command it isn't): an item in Activity, saying so.
    pub(super) fn source_taken_off(&self, tree: &str, name: &str, title: &str, by: &Actor, given: Option<(&str, &str)>) {
        let who = by.handle.clone().or_else(|| by.person.clone()).unwrap_or_else(|| "someone".into());
        let summary = match given {
            Some((from, to)) => format!("{who} gave the pin “{title}” to {to}: its source, {from}'s command, was taken off"),
            None => format!("{who} took off the source of the pin “{title}”"),
        };
        let payload = by.said_in(serde_json::json!({ "name": name, "title": title, "from": given.map(|g| g.0), "to": given.map(|g| g.1) }));
        let _ = self.emit(tree, by.agent_id.as_deref(), by.handle.as_deref(), EventKind::PinSourceOff, summary, payload, None);
    }

    /// Pin `key`'s source run now (a run under way waited for instead), and its end waited
    /// for, at most its deadline and its grace.
    fn run_now_and_wait(&self, key: &Key) -> Result<(), (String, String)> {
        let me = self.self_weak.lock().unwrap_or_else(|e| e.into_inner()).upgrade().ok_or_else(|| ("source_error".to_owned(), "the daemon is ending".to_owned()))?;
        let now = self.clock_ms();
        let mut st = self.sources_lock();
        let Some(owner) = st.known.get(key).map(|k| k.owner.clone()) else {
            return Err(no_source(&key.0, &key.1));
        };
        if st.held.contains(&(key.0.clone(), owner.clone())) {
            return Err(("source_error".into(), format!("the owner of pin `{}`, {owner}, is being removed: its source runs no more", key.1)));
        }
        let Some(k) = st.known.get_mut(key) else {
            return Err(no_source(&key.0, &key.1));
        };
        let (set, target, every) = (k.set, k.ended + 1, k.source.every_secs);
        if k.running.is_none() {
            k.running = Some(None);
            k.started_ms = Some(now);
            let (owner, source) = (k.owner.clone(), k.source.clone());
            drop(st);
            me.start_run(key.clone(), set, owner, source);
            st = self.sources_lock();
        }
        // (The protocol's bound, which every client waits past: `Request::held_before_answer`.)
        let by = std::time::Instant::now() + Duration::from_secs(source_run_held_secs(deadline_secs(every)));
        loop {
            match st.known.get(key) {
                Some(k) if k.set == set && k.ended < target => {}
                _ => return Ok(()),
            }
            let left = by.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(("source_error".into(), format!("a run of pin `{}` hasn’t ended: its end is waited for still", key.1)));
            }
            st = self.sources.woken.wait_timeout(st, left.min(Duration::from_millis(250))).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// `pins` as they are now: each source's state with its last run and how often it runs
    /// now, and why, as only the daemon knows them.
    pub(super) fn sources_as_they_are(&self, mut pins: Vec<PinInfo>) -> Vec<PinInfo> {
        let now = self.clock_ms();
        let st = self.sources_lock();
        for pin in pins.iter_mut().filter(|p| p.source.is_some()) {
            let key = (pin.tree_id.clone(), pin.name.clone());
            let Some(k) = st.known.get(&key) else { continue };
            let mut state = k.state.clone();
            match every_now(k, &key, &st.in_front, &st.moved_ms, &st.held, now) {
                Some((every, why)) => {
                    state.every_now_secs = (every != k.source.every_secs).then_some(every);
                    state.why_now = why;
                }
                None if k.source.paused_by.is_some() => {}
                None => {
                    state.every_now_secs = Some(0);
                    state.why_now = Some("it runs while someone has the project's pins in front of them, and nobody has now".into());
                }
            }
            pin.source_state = Some(state);
        }
        pins
    }

    /// Pin `name` of `tree` removed: its source goes with it, a run under way let go.
    pub(super) fn source_pin_gone(&self, tree: &str, name: &str) {
        let mut st = self.sources_lock();
        if let Some(Some(Some(pgid))) = st.known.remove(&(tree.to_owned(), name.to_owned())).map(|k| k.running) {
            let_go(&st, pgid);
        }
        self.sources.poke(&mut st);
    }

    /// Agent `handle` of `tree` being removed: none of its sources starts a run until what
    /// is given back is dropped (a prune refused changes nothing), or its sources are ended
    /// ([`Self::sources_end_owner`]).
    pub(super) fn sources_hold_owner(&self, tree: &str, handle: &str) -> SourcesHeld<'_> {
        let key = (tree.to_owned(), handle.to_owned());
        let mut st = self.sources_lock();
        st.pruning.insert(key.clone());
        st.held.insert(key.clone());
        SourcesHeld { eng: self, key }
    }

    pub(super) fn release_account_sources(&self, tree: &str, handle: &str) {
        let key = (tree.to_owned(), handle.to_owned());
        let mut st = self.sources_lock();
        if st.account_held.remove(&key) && !st.pruning.contains(&key) {
            st.held.remove(&key);
            drop(st);
            self.sources_wake();
        }
    }

    pub(super) fn hold_account_sources(&self, tree: &str, handle: &str) {
        let mut st = self.sources_lock();
        st.account_held.insert((tree.into(), handle.into()));
        st.held.insert((tree.into(), handle.into()));
        self.sources.poke(&mut st);
    }

    // Keep the pin and its settings. Recheck the recorded owner under
    // the sources lock before signalling the group we still own.
    pub(super) fn stop_account_sources(&self, tree: &str, handle: &str) -> bool {
        let mut st = self.sources_lock();
        let owner = (tree.to_owned(), handle.to_owned());
        let pending = |state: &State| state.awaiting_exit.contains_key(&owner)
            || state.known.iter().any(|(key, k)| key.0 == tree && k.owner == handle && k.running.is_some());
        for sig in [libc::SIGTERM, libc::SIGKILL] {
            for (key, k) in &st.known {
                if key.0 == tree && k.owner == handle && let Some(Some(pid)) = k.running && st.runs.get(&pid) == Some(key) {
                    signal_run(&st, pid, sig);
                }
            }
            let (next, _) = self.sources.woken.wait_timeout_while(st, GRACE, |s| pending(s)).unwrap_or_else(|e| e.into_inner());
            st = next;
            if !pending(&st) { return true }
        }
        false
    }

    /// Agent `handle` of `tree` removed: its sources' runs under way ended and waited for
    /// (each given [`GRACE`], then killed, and waited for again), and its sources taken off
    /// its pins, which stay as they are (an agent given its handle later never runs them).
    /// How many pins it took them off.
    pub(super) fn sources_end_owner(&self, tree: &str, handle: &str) -> usize {
        let _writing = self.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
        let running: Vec<libc::pid_t> = {
            let mut st = self.sources_lock();
            let keys: Vec<Key> = st.known.iter().filter(|(key, k)| key.0 == tree && k.owner == handle).map(|(key, _)| key.clone()).collect();
            keys.iter().filter_map(|key| st.known.remove(key)).filter_map(|k| k.running.flatten()).collect()
        };
        // (All asked to end at once, waited for once, what is left killed, waited for once:
        // each run's thread lets it go before it takes `pin_writes`, held here, so this never
        // waits on that; and `pin_writes` is every project's pin writes, held at most twice
        // the grace, however many runs.)
        let left = || -> Vec<libc::pid_t> {
            let st = self.sources_lock();
            running.iter().copied().filter(|pgid| st.runs.contains_key(pgid)).collect()
        };
        let gone_within = || {
            let by = std::time::Instant::now() + GRACE;
            while !left().is_empty() && std::time::Instant::now() < by {
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        for sig in [libc::SIGTERM, libc::SIGKILL] {
            {
                let st = self.sources_lock();
                for &pgid in &running {
                    signal_run(&st, pgid, sig);
                }
            }
            gone_within();
        }
        let mut taken = 0;
        for mut pin in self.db.list_pins(tree).unwrap_or_default().into_iter().filter(|p| p.source.as_ref().is_some_and(|s| s.set_by == handle)) {
            pin.source = None;
            pin.source_state = None;
            if self.db.save_pin(&pin).is_ok() {
                taken += 1;
            }
        }
        if taken > 0 {
            let pins = self.db.list_pins(tree).unwrap_or_default();
            self.pins_pushed(tree, &pins);
        }
        taken
    }

    /// What a prune of `handle` of `tree` says of its pins' sources: a line where it has any.
    pub(super) fn sources_in_prune(&self, tree: &str, handle: &str) -> Option<olo_armada_proto::PrunePart> {
        let n = self.db.list_pins(tree).unwrap_or_default().iter().filter(|p| p.source.as_ref().is_some_and(|s| s.set_by == handle)).count();
        (n > 0).then(|| olo_armada_proto::PrunePart {
            what: if n == 1 { "1 of its pins stops updating itself: its source goes (the pin stays, as it is)".into() } else { format!("{n} of its pins stop updating themselves: their sources go (the pins stay, as they are)") },
            ..Default::default()
        })
    }

    /// The pin whose source's run process `pid` is below, where it is one: what it may not
    /// ask for (a slot, a job) is refused it by that.
    pub(crate) fn pin_source_of(&self, pid: u32) -> Option<String> {
        match self.whose(pid as i32) {
            crate::endpoints::Whose::Source { pin, .. } => Some(pin),
            _ => None,
        }
    }

    /// Whose run process (its group's leader) `top` is: (project, its owner, its pin).
    pub(crate) fn source_run_of(&self, top: i32) -> Option<(String, String, String)> {
        let st = self.sources_lock();
        let key = st.runs.get(&top)?;
        let owner = st.known.get(key).map(|k| k.owner.clone())?;
        Some((key.0.clone(), owner, key.1.clone()))
    }

    /// Where `caller` is a pin's source's run: the refusal of what it asked (a slot, a job),
    /// in words that say what to do instead.
    pub(crate) fn asked_by_a_source(&self, caller: &CallerContext) -> Result<(), (String, String)> {
        match caller.peer_pid.filter(|_| caller.verified_from_socket).and_then(|pid| self.pin_source_of(pid)) {
            Some(pin) => Err(("source_takes_no_slot".into(), source_refusal(&pin))),
            None => Ok(()),
        }
    }
}

/// What a source's run is told of a slot or a job it asked for.
pub(crate) fn source_refusal(pin: &str) -> String {
    format!(
        "this is the source of pin `{pin}`, whose runs take no slot and start no job: a run is ended within {SOURCE_DEADLINE_MOST_SECS} s, and a place of a slot held for it keeps a build waiting. Make the heavy part a job of the agent’s (oa job run), and let the source read what it leaves"
    )
}

/// A run under way let go: its group asked to end, where it is still there (its thread,
/// which waits for it, ends the rest at its deadline).
fn let_go(st: &State, pgid: libc::pid_t) {
    signal_run(st, pgid, libc::SIGTERM);
}

/// The refusal of what only whoever paused pin `name`'s source (`by`, of `rank`), or one
/// above them, may do while the pause stands (`what`).
fn paused_above(name: &str, by: &str, rank: u8, what: &str) -> (String, String) {
    let (who, lifts) = match rank {
        3 => (format!("a person ({by})"), "a person resumes it: the pin's menu, or oa pin source … --resume from the host"),
        _ => (format!("the project's lead ({by})"), "the lead or a person resumes it"),
    };
    ("source_paused".into(), format!("the source of pin `{name}` was paused by {who}: it isn’t yours to {what} while that pause stands, and {lifts}"))
}

fn no_source(tree: &str, name: &str) -> (String, String) {
    ("no_source".into(), format!("pin `{name}` has no source (its owner sets one: oa pin source {tree} {name} --every SECONDS -- COMMAND…)"))
}

/// Who did it, as a source's `paused_by` and its event say: an agent's handle, or a person's
/// name after "@".
fn agent_said(actor: &Actor) -> String {
    actor.handle.clone().unwrap_or_else(|| format!("@{}", actor.person.as_deref().unwrap_or("person")))
}

fn kind_of(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "true or false",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "a list",
        serde_json::Value::Object(_) => "an object",
    }
}

/// What `pipe` has for us now, added to `buf` (more than [`PIN_MAX_BYTES`] and it stops); a
/// pipe at its end, or broken, let go.
fn drain<P: std::io::Read>(pipe: &mut Option<P>, buf: &mut Vec<u8>) {
    let mut chunk = [0u8; 16 * 1024];
    while let Some(p) = pipe.as_mut() {
        match p.read(&mut chunk) {
            Ok(0) => *pipe = None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > PIN_MAX_BYTES {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => *pipe = None,
        }
    }
}

/// Process `pid`'s pidfd: our child's, not yet reaped.
fn pidfd_of(pid: libc::pid_t) -> Result<OwnedFd, String> {
    // SAFETY: pidfd_open takes a number and no flags, and gives a descriptor of ours or -1.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if raw < 0 {
        return Err(format!("its process couldn't be watched: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: the descriptor pidfd_open just gave, ours alone.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Given back by [`ArmadaEngine::sources_hold_owner`]: dropped, the agent's sources run
/// again where it is still there.
pub(super) struct SourcesHeld<'a> {
    eng: &'a ArmadaEngine,
    key: Key,
}

impl Drop for SourcesHeld<'_> {
    fn drop(&mut self) {
        let mut st = self.eng.sources_lock();
        st.pruning.remove(&self.key);
        if !st.account_held.contains(&self.key) {
            st.held.remove(&self.key);
        }
        drop(st);
        self.eng.sources_wake();
    }
}

/// The runs' thread: starts each source's run as it comes due, and waits on the sources'
/// condition till the next is due or something changes; ends when no source can run, and
/// with the engine.
fn runs_when_due(weak: &Weak<ArmadaEngine>, sources: &Arc<Sources>) {
    loop {
        let Some(eng) = weak.upgrade() else {
            sources.lock().timer = false;
            return;
        };
        let now = eng.clock_ms();
        let mut st = sources.lock();
        let looked = st.woke;
        let mut due = Vec::new();
        let mut next: Option<i64> = None;
        // (The projects in front of someone whose pins run at another period now: pushed to
        // them, after the lock is let go. Never a push a run.)
        let mut pushes = std::collections::BTreeSet::new();
        {
            let State { known, in_front, moved_ms, held, .. } = &mut *st;
            for (key, k) in known.iter_mut() {
                let every = every_now(k, key, in_front, moved_ms, held, now).map(|(every, _)| every);
                let shown = every.filter(|_| in_front.contains(&key.0));
                if shown.is_some() && k.shown_every.is_some_and(|was| Some(was) != shown) {
                    pushes.insert(key.0.clone());
                }
                k.shown_every = shown;
                let Some(every) = every else { continue };
                if k.running.is_some() {
                    continue;
                }
                let every_ms = i64::from(every) * 1000;
                let at = due_at(k, every_ms, now);
                if at <= now {
                    k.running = Some(None);
                    k.started_ms = Some(now);
                    due.push((key.clone(), k.set, k.owner.clone(), k.source.clone()));
                    next = Some(next.map_or(now + every_ms, |n| n.min(now + every_ms)));
                } else {
                    next = Some(next.map_or(at, |n| n.min(at)));
                }
            }
        }
        let running = st.known.values().any(|k| k.running.is_some());
        #[cfg(test)]
        if running && due.is_empty() {
            st.checked_ms = Some(now);
        }
        let ends = next.is_none() && !running;
        if ends {
            st.timer = false;
        }
        drop(st);
        for (key, set, owner, source) in due {
            eng.start_run(key, set, owner, source);
        }
        for tree in pushes {
            if let Ok(pins) = eng.db.list_pins(&tree) {
                eng.pins_pushed(&tree, &pins);
            }
        }
        if ends {
            return;
        }
        let left = next.map_or(Duration::from_secs(60), |at| Duration::from_millis(u64::try_from(at - eng.clock_ms()).unwrap_or(0)));
        drop(eng);
        let st = sources.lock();
        // (Woken as anything changes, a change since its look seen at once; else at the next
        // due, by the engine's clock.)
        if st.woke == looked {
            let _ = sources.woken.wait_timeout(st, left.min(super::keep_going::CLOCK_STEP).max(Duration::from_millis(1)));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use olo_armada_proto::pin_source::SourceAsk;
    use olo_armada_proto::presence::PlaceTab;
    use olo_armada_proto::{AgentManifest, AuthLevel, CallerContext, CliKind, PinInfo, Request, ResponseData, RpcEnvelope, RpcReply, UserIdentity};

    use super::super::ArmadaEngine;
    use super::super::tests::{Present, agent_caller, ask, at, project, test_engine};

    /// Project `site`: its lead, b-1 and b-2 under it (harnesses' agents, not started: a
    /// command is told nothing of its sources), and a person's terminal, each working in
    /// `work`.
    fn site(eng: &Arc<ArmadaEngine>, work: &Path) {
        std::fs::create_dir_all(work).unwrap();
        project(eng, "site");
        let cwd = work.to_string_lossy().into_owned();
        for (handle, cli, role) in [("lead", CliKind::Claude, Some("lead")), ("b-1", CliKind::Claude, None), ("b-2", CliKind::Claude, None), ("term", CliKind::Command, Some(olo_armada_proto::TERMINAL_ROLE))] {
            let mut m = AgentManifest::minimal("site", handle, cli, &cwd);
            m.parent_handle = (handle.starts_with("b-")).then(|| "lead".into());
            m.role = role.map(Into::into);
            let made = eng.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request: Request::AgentUpsert { manifest: m, start_now: false } });
            assert!(made.ok, "{handle}: {:?}", made.error);
        }
    }

    fn user(handle: &str) -> UserIdentity {
        UserIdentity { handle: handle.into(), email: String::new(), display_name: handle.into(), auth_level: AuthLevel::LocalPeer { uid: 0 } }
    }

    /// A person, as the people's socket takes one.
    fn person(handle: &str) -> CallerContext {
        CallerContext { user: Some(user(handle)), ..CallerContext::operator() }
    }

    /// Pin `name` of `site` made by `caller` (its owner), its data `data`.
    fn pin_made(eng: &Arc<ArmadaEngine>, caller: &CallerContext, name: &str, data: serde_json::Value) {
        let view = serde_json::json!({ "type": "column", "children": [{ "type": "stat", "label": "N", "value": "{{n}}" }] });
        let made = ask(eng, caller, Request::PinSet { tree_id: "site".into(), name: name.into(), title: Some(format!("Pin {name}")), view: Some(view), data: Some(data), owner: None, wide: None, pictures: None, look: false, kind: None });
        assert!(made.ok, "{name}: {:?}", made.error);
    }

    fn source(eng: &Arc<ArmadaEngine>, caller: &CallerContext, name: &str, ask_: SourceAsk) -> RpcReply {
        ask(eng, caller, Request::PinSource { tree_id: "site".into(), name: name.into(), ask: ask_ })
    }

    fn set(every_secs: u32, command: &[&str]) -> SourceAsk {
        SourceAsk::Set { command: command.iter().map(|w| (*w).to_owned()).collect(), cwd: None, every_secs, merge: false, always: false }
    }

    /// Pin `name` as the daemon keeps it.
    fn kept(eng: &Arc<ArmadaEngine>, name: &str) -> PinInfo {
        eng.db.get_pin("site", name).unwrap().unwrap()
    }

    /// Pin `name` as `oa pin list` says it: its source's state as the daemon has it now.
    fn listed(eng: &Arc<ArmadaEngine>, name: &str) -> PinInfo {
        let Some(ResponseData::Pins(pins)) = ask(eng, &person("ana"), Request::PinList { tree_id: "site".into() }).data else { panic!("no pins") };
        pins.into_iter().find(|p| p.name == name).unwrap()
    }

    /// `what` waited for, 10 s at most: what `got` gave once it gave something.
    fn until<T>(what: &str, got: impl Fn() -> Option<T>) -> T {
        let by = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(it) = got() {
                return it;
            }
            assert!(Instant::now() < by, "{what}: not within 10 s");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether process `pid` has ended (gone, or a zombie nobody has reaped yet).
    fn ended(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('Z')))
    }

    fn pid_in(path: &Path) -> Option<i32> {
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    /// A source runs its owner's command as its owner (its agent's environment, its
    /// folder) only while someone has the project's pins in front of them, and what it
    /// prints is the pin's data, pushed. Nobody looking, nothing runs: no thread, no
    /// process. Output that didn't change saves nothing; output that did is the data at its
    /// next turn. The person gone, the thread goes.
    #[test]
    fn a_pins_source_runs_as_its_owner_while_someone_has_its_pins_in_front_of_them() {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        site(&eng, &work);
        eng.hold_clock();
        let b1 = agent_caller(&eng, "site", "b-1");
        pin_made(&eng, &b1, "ci", serde_json::json!({ "n": 0 }));
        std::fs::write(work.join("count"), "1").unwrap();
        let prints = r#"printf '{"n":%s,"who":"%s","in":"%s"}' "$(cat count)" "$OLO_ARMADA_AGENT" "$PWD""#;
        let said = source(&eng, &b1, "ci", set(2, &["sh", "-c", prints]));
        assert!(said.ok, "{:?}", said.error);
        eng.turn_clock(10_000);
        assert!(!eng.sources.lock().timer, "a thread waits for a source nobody looks at");
        assert_eq!((kept(&eng, "ci").data, listed(&eng, "ci").source_state.and_then(|s| s.last_run_at)), (serde_json::json!({ "n": 0 }), None), "it ran with nobody looking");

        let mut sams = Present::open(&eng, &user("sam"), None, None);
        sams.says(at("site", PlaceTab::Pins, None));
        let pin = until("its first run's data", || Some(kept(&eng, "ci")).filter(|p| p.data["n"] == 1));
        assert_eq!(pin.data, serde_json::json!({ "n": 1, "who": "b-1", "in": work.to_string_lossy() }));
        let ran = listed(&eng, "ci").source_state.and_then(|s| s.last_run_at).unwrap();
        eng.turn_clock(2_000);
        until("its second run", || listed(&eng, "ci").source_state.and_then(|s| s.last_run_at).filter(|&at| at > ran));
        assert_eq!(kept(&eng, "ci").data_updated_at, pin.data_updated_at, "output that didn't change was saved");

        std::fs::write(work.join("count"), "2").unwrap();
        eng.turn_clock(2_000);
        until("its changed output", || Some(kept(&eng, "ci")).filter(|p| p.data["n"] == 2));
        sams.close();
        until("its thread gone with the person", || (!eng.sources.lock().timer).then_some(()));
    }

    /// A run that fails changes no data: the pin says its source is failing, and why (the
    /// error's last line), and its owner is told once, with the command and how to take it
    /// off, however often it fails after (and however); a run that goes well again clears
    /// it.
    #[test]
    fn a_failing_source_keeps_the_data_says_so_and_tells_its_owner_once() {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        site(&eng, &work);
        eng.hold_clock();
        let b1 = agent_caller(&eng, "site", "b-1");
        pin_made(&eng, &b1, "ci", serde_json::json!({ "n": "before" }));
        let script = r#"if [ -f good ]; then echo '{"n":"after"}'; elif [ -f half ]; then echo 'building…'; else echo 'no such table: builds' >&2; exit 3; fi"#;
        assert!(source(&eng, &b1, "ci", set(2, &["sh", "-c", script])).ok);
        let mut sams = Present::open(&eng, &user("sam"), None, None);
        sams.says(at("site", PlaceTab::Pins, None));
        let failing = until("its failure said", || kept(&eng, "ci").source_state.filter(|s| s.failing_since.is_some()));
        let why = failing.failed.unwrap_or_default();
        assert!(why.contains("exited 3") && why.contains("no such table: builds"), "{why}");
        assert_eq!(kept(&eng, "ci").data, serde_json::json!({ "n": "before" }));
        let told = || eng.db.list_undelivered_inbox("site", "b-1").unwrap().into_iter().filter(|i| i.kind == olo_armada_proto::InboxKind::PinSourceFailed).collect::<Vec<_>>();
        let first = told();
        assert_eq!(first.len(), 1, "{first:?}");
        // (As the agent is given it: under the daemon's own head, which says what it is.)
        let given = super::super::deliver::entry_text(&first[0]);
        assert!(given.starts_with("[Olo Agent Armada: a pin of yours has stopped updating itself; id "), "{given}");
        assert!(given.contains("its source failed") && given.contains("oa pin source site ci --off") && given.contains("sh -c"), "{given}");

        std::fs::write(work.join("half"), "").unwrap();
        eng.turn_clock(2_000);
        let why = until("its second failure", || listed(&eng, "ci").source_state.and_then(|s| s.failed).filter(|f| f.contains("isn't JSON")));
        assert!(why.contains("building…"), "{why}");
        assert_eq!((told().len(), kept(&eng, "ci").data["n"].clone()), (1, serde_json::json!("before")), "told again, or the data changed");

        std::fs::write(work.join("good"), "").unwrap();
        eng.turn_clock(2_000);
        let pin = until("a good run", || Some(kept(&eng, "ci")).filter(|p| p.data["n"] == "after"));
        assert!(pin.source_state.as_ref().is_none_or(|s| s.failing_since.is_none() && s.failed.is_none()), "{:?}", pin.source_state);
        sams.close();
    }

    /// A run is ended at its deadline (10 s for a source of every 2 s) with everything it
    /// started, and failed; while it runs, its turns are skipped, never a second run beside
    /// it; after it, it runs again.
    #[test]
    fn a_run_past_its_deadline_is_ended_with_all_it_started_and_never_overlaps() {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        site(&eng, &work);
        eng.hold_clock();
        let b1 = agent_caller(&eng, "site", "b-1");
        pin_made(&eng, &b1, "slow", serde_json::json!({}));
        let script = r#"echo started >> starts
            case $(wc -l < starts) in
                1) sleep 600 & echo $! > child; wait ;;
                2) echo '{"run":2}' ;;
                *) exit 1 ;;
            esac"#;
        assert!(source(&eng, &b1, "slow", set(2, &["sh", "-c", script])).ok);
        let mut sams = Present::open(&eng, &user("sam"), None, None);
        let starts = || std::fs::read_to_string(work.join("starts")).unwrap_or_default().lines().count();
        let check = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sams.says(at("site", PlaceTab::Pins, None));
            let child = until("its child started", || pid_in(&work.join("child")));
            until("its deadline set", || (eng.clock_waits("pin_source_deadline") > 0).then_some(()));
            for _ in 0..4 {
                eng.turn_clock(2_000);
                let now = eng.clock_ms();
                eng.sources_wake();
                until("the scheduler checked this turn", || (eng.sources_lock().checked_ms == Some(now)).then_some(()));
            }
            assert_eq!(starts(), 1, "a second run beside the first");
            assert!(!ended(child), "ended before its deadline");
            eng.turn_clock(2_500);
            until("its child ended with it", || ended(child).then_some(()));
            let why = until("its end said", || kept(&eng, "slow").source_state.and_then(|s| s.failed));
            assert!(why.contains("didn't end within 10 s"), "{why}");
            eng.turn_clock(2_000);
            eng.sources_wake();
            // The worker publishes the pin only after waiting for the command to exit.
            let pin = until("the next run updated the pin", || Some(kept(&eng, "slow")).filter(|p| p.data["run"] == 2));
            assert!(pin.source_state.is_some_and(|s| s.failed.is_none() && s.failing_since.is_none()));
        }));
        // An assertion can fail even before the shell writes its child's pid.
        // Stop any run the engine owns and let its worker finish before unwinding.
        sams.close();
        until("the source and its timer stopped", || {
            let st = eng.sources_lock();
            if check.is_err() {
                for &pid in st.runs.keys() {
                    super::signal_run(&st, pid, libc::SIGKILL);
                }
            }
            (!st.timer && st.runs.is_empty()).then_some(())
        });
        if let Err(panic) = check {
            std::panic::resume_unwind(panic);
        }
        assert_eq!(starts(), 2);
    }

    /// Who may do what: its owner alone sets a source; its lead and a person pause,
    /// resume, run and take it off and can't set it; another agent, a read-only fork, can't
    /// touch it; a person's terminal's pin has none; a project that isn't there is said.
    #[test]
    fn its_owner_sets_a_source_its_lead_and_a_person_work_it_and_nobody_else_touches_it() {
        let (eng, dir) = test_engine();
        site(&eng, &dir.join("work"));
        let [b1, b2, lead, term] = ["b-1", "b-2", "lead", "term"].map(|h| agent_caller(&eng, "site", h));
        let ana = person("ana");
        pin_made(&eng, &b1, "ci", serde_json::json!({}));
        pin_made(&eng, &term, "shell", serde_json::json!({}));
        let code = |reply: RpcReply| if reply.ok { "ok".to_owned() } else { reply.error_code.unwrap_or_default() };
        let prints = ["echo", "{}"];
        let nowhere = ask(&eng, &ana, Request::PinSource { tree_id: "nowhere".into(), name: "ci".into(), ask: SourceAsk::Run });
        assert_eq!(code(nowhere), "no_project");
        for (who, caller) in [("b-2", &b2), ("the lead", &lead), ("a person", &ana)] {
            assert_eq!(code(source(&eng, caller, "ci", set(5, &prints))), "pin_forbidden", "{who} set b-1's source");
        }
        assert_eq!(code(source(&eng, &term, "shell", set(5, &prints))), "pin_forbidden", "a person's terminal's pin given a source");
        assert_eq!(code(source(&eng, &b1, "ci", set(5, &prints))), "ok");
        for ask_ in [SourceAsk::Pause, SourceAsk::Run, SourceAsk::Off] {
            assert_eq!(code(source(&eng, &b2, "ci", ask_.clone())), "pin_forbidden", "b-2: {ask_:?}");
        }
        let forked = ask(&eng, &ana, Request::AgentFork { tree_id: "site".into(), handle: "lead".into(), new_handle: Some("lead-fork".into()) });
        assert!(forked.ok, "{:?}", forked.error);
        let fork = agent_caller(&eng, "site", "lead-fork");
        assert_eq!(code(source(&eng, &fork, "ci", SourceAsk::Pause)), "fork_read_only");

        // (A pause is lifted, and a paused source run or taken off, by whoever made it or one
        // above: a person, then the lead, then the owner. A new command keeps it.)
        let paused_by = || kept(&eng, "ci").source.and_then(|s| s.paused_by);
        assert_eq!(code(source(&eng, &ana, "ci", SourceAsk::Pause)), "ok");
        assert_eq!(paused_by().as_deref(), Some("@ana"));
        assert_eq!(code(source(&eng, &b1, "ci", SourceAsk::Pause)), "ok");
        assert_eq!(paused_by().as_deref(), Some("@ana"), "the owner's pause put the person's away");
        for (who, caller) in [("b-1", &b1), ("the lead", &lead)] {
            for ask_ in [SourceAsk::Resume, SourceAsk::Run, SourceAsk::Off] {
                assert_eq!(code(source(&eng, caller, "ci", ask_.clone())), "source_paused", "{who}: {ask_:?} under a person's pause");
            }
        }
        let again = source(&eng, &b1, "ci", set(7, &prints));
        let Some(ResponseData::Pins(pins)) = again.data else { panic!("{:?}", again.error) };
        let source_now = pins.iter().find(|p| p.name == "ci").and_then(|p| p.source.clone()).unwrap();
        assert_eq!((source_now.every_secs, source_now.paused_by.as_deref()), (7, Some("@ana")), "a new command lifted a person's pause");
        assert_eq!(code(source(&eng, &ana, "ci", SourceAsk::Resume)), "ok");
        assert_eq!(code(source(&eng, &lead, "ci", SourceAsk::Pause)), "ok");
        assert_eq!(code(source(&eng, &b1, "ci", SourceAsk::Resume)), "source_paused", "the owner lifted its lead's pause");
        assert_eq!(code(source(&eng, &lead, "ci", SourceAsk::Resume)), "ok");
        assert_eq!(code(source(&eng, &b1, "ci", SourceAsk::Pause)), "ok");
        assert_eq!(paused_by().as_deref(), Some("b-1"));
        assert_eq!(code(source(&eng, &lead, "ci", SourceAsk::Pause)), "ok");
        assert_eq!(paused_by().as_deref(), Some("lead"), "the lead's pause didn't stand over the owner's");
        assert_eq!(code(source(&eng, &ana, "ci", SourceAsk::Resume)), "ok");
        assert_eq!(code(source(&eng, &ana, "ci", SourceAsk::Run)), "ok");
        assert!(kept(&eng, "ci").source.is_some_and(|s| s.paused_by.is_none()));
        assert!(listed(&eng, "ci").source_state.is_some_and(|s| s.last_run_at.is_some()), "a run asked for wasn't waited for");
        assert_eq!(code(source(&eng, &lead, "ci", SourceAsk::Run)), "ok");
        assert_eq!(code(source(&eng, &lead, "ci", SourceAsk::Off)), "ok");
        assert!(kept(&eng, "ci").source.is_none());
    }

    /// What ends a source: its pin removed ends its run under way at once; its pin given by
    /// a person to another owner takes it off (a source is its pin's owner's command), its
    /// run ended, the answer and Activity saying so; its owner pruned (the prune's list says
    /// so first) ends its runs before the prune answers and takes the sources off its pins,
    /// which stay.
    #[test]
    fn a_pin_removed_given_away_or_its_owner_pruned_ends_its_sources_runs() {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        site(&eng, &work);
        let b1 = agent_caller(&eng, "site", "b-1");
        for name in ["a", "b", "c"] {
            pin_made(&eng, &b1, name, serde_json::json!({}));
            assert!(source(&eng, &b1, name, set(30, &["sh", "-c", &format!("echo $$ > {name}.pid; exec sleep 600")])).ok);
        }
        let mut sams = Present::open(&eng, &user("sam"), None, None);
        sams.says(at("site", PlaceTab::Pins, None));
        let [a, b, c] = ["a", "b", "c"].map(|name| until("its run started", || pid_in(&work.join(format!("{name}.pid")))));
        assert!(ask(&eng, &b1, Request::PinRemove { tree_id: "site".into(), name: "a".into() }).ok);
        until("a's run ended with its pin", || ended(a).then_some(()));
        assert!(!ended(b));

        let ana = person("ana");
        // (As `oa pin set` asks it: with its look, which a person's own set doesn't draw; the
        // pins it answers say it, on the pin given.)
        let given = ask(&eng, &ana, Request::PinSet { tree_id: "site".into(), name: "c".into(), title: None, view: None, data: None, owner: Some("b-2".into()), wide: None, pictures: None, look: true, kind: None });
        let Some(ResponseData::Pins(pins)) = given.data else { panic!("{:?}", given.error) };
        let said = pins.iter().find(|p| p.name == "c").and_then(|p| p.source_state.as_ref()).and_then(|s| s.taken_off.clone()).unwrap_or_default();
        assert!(said.contains("b-1's command") && said.contains("b-2 sets one"), "{said:?}");
        until("c's run ended as it was given away", || ended(c).then_some(()));
        let pin = kept(&eng, "c");
        assert_eq!((pin.owner.as_str(), pin.source.is_none(), pin.source_state.is_none()), ("b-2", true, true), "{:?}", pin.source);
        let off = eng.db.list_events_since("site", 0, &[olo_armada_proto::EventKind::PinSourceOff], 10).unwrap();
        assert!(off.iter().any(|e| e.summary == "ana gave the pin “Pin c” to b-2: its source, b-1's command, was taken off"), "{:?}", off.iter().map(|e| &e.summary).collect::<Vec<_>>());
        assert!(!ended(b));

        let Some(ResponseData::PruneWhat(what)) = ask(&eng, &ana, Request::AgentPruneWhat { tree_id: "site".into(), handle: "b-1".into() }).data else { panic!("no list") };
        assert!(what.goes.iter().any(|g| g.what.starts_with("1 of its pins stops updating itself")), "{:?}", what.goes);
        let pruned = ask(&eng, &ana, Request::AgentPrune { tree_id: "site".into(), handle: "b-1".into(), agent_id: None });
        assert!(pruned.ok, "{:?}", pruned.error);
        assert!(ended(b), "b's run outlived its owner's prune");
        let pin = kept(&eng, "b");
        assert!(pin.source.is_none() && pin.source_state.is_none(), "{:?}", pin.source);
        sams.close();
    }

    #[test]
    fn an_account_stop_waits_for_its_own_source_and_keeps_the_pin() {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        site(&eng, &work);
        eng.ownership.programs.get_or_init(Default::default);
        for owner in ["b-1", "b-2"] {
            let caller = agent_caller(&eng, "site", owner);
            pin_made(&eng, &caller, owner, serde_json::json!({}));
            let command = format!("echo $$ > {owner}.pid; exec sleep 60");
            assert!(source(&eng, &caller, owner, set(30, &["sh", "-c", &command])).ok);
        }
        let mut view = Present::open(&eng, &user("sam"), None, None);
        view.says(at("site", PlaceTab::Pins, None));
        let [a, b] = ["b-1", "b-2"].map(|name| until("the source started", || pid_in(&work.join(format!("{name}.pid")))));
        eng.hold_account_sources("site", "b-1");
        drop(eng.sources_hold_owner("site", "b-1"));
        let stopped = eng.stop_account_sources("site", "b-1");
        let result = (ended(a), ended(b));
        view.close();
        eng.sources_end_owner("site", "b-2");
        assert!(stopped);
        assert_eq!(result, (true, false));
        assert!(kept(&eng, "b-1").source.is_some());
        assert!(!source(&eng, &person("ana"), "b-1", SourceAsk::Run).ok);
    }

    /// A source's run takes no slot and starts no job: asked on its owner's socket (as its
    /// owner's, its process known by the kernel's word), `oa job run`, a slot's place and
    /// `oa slot exec`'s hold are each refused, in words that say to make it a job.
    #[test]
    fn a_sources_run_is_refused_a_job_a_slot_and_a_hold() {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        site(&eng, &work);
        let b1 = agent_caller(&eng, "site", "b-1");
        let sock = eng.endpoints.get("site", "b-1").unwrap().daemon_socket();
        pin_made(&eng, &b1, "asks", serde_json::json!({}));
        let line = |request| serde_json::to_string(&RpcEnvelope { id: 1, caller: CallerContext::default(), request }).unwrap();
        let job = line(Request::JobRun { tree_id: "site".into(), name: "build".into(), command: vec!["true".into()], cwd: work.to_string_lossy().into(), lock_name: None, slot_name: None, output_path: None, retry_on_capacity: false, quiet: true, no_tty: false });
        let slot = line(Request::SlotAcquire { name: "build".into(), holder: "me".into(), timeout_secs: 1 });
        let script = r#"import json, socket, sys
def ask(line):
    s = socket.socket(socket.AF_UNIX)
    s.connect(sys.argv[1])
    s.sendall((line + "\n").encode())
    got = s.makefile().readline()
    s.close()
    return json.loads(got)
print(json.dumps({"job": ask(sys.argv[2]), "slot": ask(sys.argv[3]), "hold": ask("OLO-HOLD " + sys.argv[4])}))"#;
        let sock = sock.to_string_lossy();
        assert!(source(&eng, &b1, "asks", set(10, &["python3", "-c", script, &sock, &job, &slot, r#"{"kind":"slot","name":"build"}"#])).ok);
        assert!(source(&eng, &person("ana"), "asks", SourceAsk::Run).ok);
        let got = kept(&eng, "asks");
        assert!(got.source_state.as_ref().is_none_or(|s| s.failed.is_none()), "{:?}", got.source_state);
        for what in ["job", "slot"] {
            assert_eq!(got.data[what]["error_code"], "source_takes_no_slot", "{what}: {}", got.data[what]);
            assert!(got.data[what]["error"].as_str().unwrap_or_default().contains("oa job run"), "{what}: {}", got.data[what]);
        }
        assert!(got.data["hold"].to_string().contains("take no slot and start no job"), "{}", got.data["hold"]);
        assert!(eng.db.jobs_of("site", "b-1").unwrap().is_empty(), "a job was started");
    }

    /// A `--merge` source sets the keys it prints in the pin's data as `oa pin data --merge`
    /// does: onto data that is no object (a pin made with none), what it printed is the
    /// data; the same again saves nothing (and it rests as any does). Output under the
    /// limit whose merge makes the data pass 256 KiB, or output with no keys, fails it and
    /// leaves the data as it was.
    #[test]
    fn a_merge_source_sets_its_keys_and_a_failure_leaves_the_data() {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        site(&eng, &work);
        eng.hold_clock();
        let b1 = agent_caller(&eng, "site", "b-1");
        pin_made(&eng, &b1, "m", serde_json::Value::Null);
        let script = r#"if [ -f big ]; then printf '{"big":"%s"}' "$(head -c 150000 /dev/zero | tr '\0' x)"; elif [ -f list ]; then echo '[1]'; else echo '{"n":1}'; fi"#;
        let merging = SourceAsk::Set { command: vec!["sh".into(), "-c".into(), script.into()], cwd: None, every_secs: 2, merge: true, always: false };
        assert!(source(&eng, &b1, "m", merging).ok);
        let mut sams = Present::open(&eng, &user("sam"), None, None);
        sams.says(at("site", PlaceTab::Pins, None));
        let first = until("its keys onto data that was null", || Some(kept(&eng, "m")).filter(|p| p.data == serde_json::json!({ "n": 1 })));
        let ran = listed(&eng, "m").source_state.and_then(|s| s.last_run_at).unwrap();
        eng.turn_clock(2_000);
        let ran = until("its second run", || listed(&eng, "m").source_state.and_then(|s| s.last_run_at).filter(|&at| at > ran));
        assert_eq!(kept(&eng, "m").data_updated_at, first.data_updated_at, "the same keys again were saved as a change");
        // (At rest, and the run the turn made has ended: the clock turned again under it
        // passes its own 10 s, and it is ended as too slow (3 suites in 36). Its rest is
        // said as the turn is made, before that run.)
        eng.turn_clock(600_000);
        until("its rest", || listed(&eng, "m").source_state.filter(|s| s.every_now_secs == Some(60) && s.last_run_at.is_some_and(|at| at > ran)));

        // (150 kB of the pin's own, then 150 kB printed: each under the limit, the two over.)
        let padded = serde_json::json!({ "n": 1, "pad": "y".repeat(150_000) });
        assert!(ask(&eng, &b1, Request::PinData { tree_id: "site".into(), name: "m".into(), data: padded.clone(), merge: false, look: false }).ok);
        std::fs::write(work.join("big"), "").unwrap();
        eng.turn_clock(60_000);
        let why = until("its merge past 256 KiB refused", || kept(&eng, "m").source_state.and_then(|s| s.failed));
        assert!(why.contains("makes the pin's data") && why.contains("more than the 256 KiB"), "{why}");
        assert_eq!(kept(&eng, "m").data, padded, "a merge too big took the data");
        std::fs::remove_file(work.join("big")).unwrap();
        std::fs::write(work.join("list"), "").unwrap();
        eng.turn_clock(60_000);
        // (A streak's later failures are the daemon's to say, as it is asked: only its first,
        // and its end, are saved and pushed.)
        let why = until("output with no keys refused", || listed(&eng, "m").source_state.and_then(|s| s.failed).filter(|f| f.contains("has no keys")));
        assert!(why.contains("printed a list"), "{why}");
        assert_eq!(kept(&eng, "m").data, padded);
        sams.close();
    }

    /// A source whose output hasn't changed for ten minutes, while nobody's place in the
    /// project has, rests: it runs once a minute, `oa pin source` saying so and why, until
    /// someone moves (here: comes). Each change of its period is pushed to whoever has the
    /// pins in front of them, with its state as it is now; a run at rest that changes
    /// nothing pushes nothing.
    #[test]
    fn a_source_unchanged_and_unwatched_for_ten_minutes_rests_and_its_period_is_pushed() {
        let (eng, dir) = test_engine();
        site(&eng, &dir.join("work"));
        eng.hold_clock();
        let b1 = agent_caller(&eng, "site", "b-1");
        pin_made(&eng, &b1, "ci", serde_json::json!({}));
        assert!(source(&eng, &b1, "ci", set(2, &["echo", r#"{"same":1}"#])).ok);
        let mut sams = Present::open(&eng, &user("sam"), None, None);
        sams.says(at("site", PlaceTab::Pins, None));
        const HANG_GUARD: Duration = Duration::from_secs(75);
        let key = ("site".to_owned(), "ci".to_owned());
        let run_ended = |number| {
            let by = Instant::now() + HANG_GUARD;
            let mut st = eng.sources_lock();
            while st.known[&key].ended < number {
                let left = by.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "ci run {number} never ended");
                st = eng.sources.woken.wait_timeout(st, left).unwrap().0;
            }
            assert_eq!(st.known[&key].state.failed, None, "ci run {number} failed");
        };
        let requests = || eng.pin_changes.push_requests.load(std::sync::atomic::Ordering::Relaxed);
        run_ended(1);
        // The writer reads the period when it sends the data. Advancing the
        // clock before Sam gets that push can put the new period on it too.
        sams.pins_until("Sam received the first data", |pins| pins.iter().any(|p| p.name == "ci" && p.data["same"] == 1));
        let after_data = requests();
        assert_eq!(listed(&eng, "ci").source_state.and_then(|s| s.every_now_secs), None);
        let every_now = |pins: &[PinInfo]| pins.iter().find(|p| p.name == "ci").and_then(|p| p.source_state.clone()).map(|s| s.every_now_secs);
        eng.turn_clock(600_000);
        run_ended(2);
        sams.pins_until("its rest pushed to sam", |pins| every_now(pins) == Some(Some(60)));
        let state = listed(&eng, "ci").source_state.unwrap();
        assert_eq!(state.every_now_secs, Some(60));
        assert!(state.why_now.as_deref().is_some_and(|w| w.contains("hasn't changed for 10 minutes")), "{:?}", state.why_now);

        eng.turn_clock(60_000);
        run_ended(3);
        assert_eq!(requests(), after_data + 1, "only the change to the resting period should request a push");

        let mut jos = Present::open(&eng, &user("jo"), None, None);
        jos.says(at("site", PlaceTab::Pins, None));
        sams.pins_until("its rest's end pushed to sam", |pins| every_now(pins) == Some(None));
        assert_eq!(listed(&eng, "ci").source_state.unwrap().every_now_secs, None);
        jos.close();
        sams.close();
    }

    /// The daemon after a hand-over knows the sources the one before it had (they are on
    /// disk; their runs ended with it), and runs each once its project is in front again.
    #[test]
    fn the_next_daemon_runs_the_sources_the_one_before_it_had() {
        let (eng, dir) = test_engine();
        site(&eng, &dir.join("work"));
        let b1 = agent_caller(&eng, "site", "b-1");
        pin_made(&eng, &b1, "ci", serde_json::json!({}));
        assert!(source(&eng, &b1, "ci", set(5, &["echo", r#"{"by":"next"}"#])).ok);
        let run = dir.join("run-next");
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&run).unwrap();
        let next = ArmadaEngine::open_in(dir.join("state"), dir.join("armadad-next.sock"), dir.join("home"), "olo-agent-armada".into(), run).unwrap();
        next.take_up_sources();
        let mut sams = Present::open(&next, &user("sam"), None, None);
        sams.says(at("site", PlaceTab::Pins, None));
        until("its run by the next daemon", || Some(kept(&next, "ci")).filter(|p| p.data["by"] == "next"));
        sams.close();
        // (Two engines on one database: each ended whole before the other, as two closes of
        // one file at once stop the whole test program for good.)
        super::super::tests::ended(next);
        super::super::tests::ended(eng);
    }
}
