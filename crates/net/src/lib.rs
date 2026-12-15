//! The network's changes, as a program that talks over it needs them (Ben,
//! 2026-11-09: "make sure that if the active network changes mid backup
//! that diskbackup will seamlessly start using the new network and not
//! hang or error. same for the token pool app and any other olo apps that
//! use network").
//!
//! A connection lives on the network it was made on: its address is that
//! network's. When the way out changes (a cable pulled, Wi-Fi joined or
//! left, a VPN up), a connection whose address has gone is dead, and
//! nothing says so: whoever reads or writes it waits for TCP to give up,
//! a quarter of an hour. One whose address is still there may or may not
//! still work (its packets go out another way now).
//!
//! [`watch`] (which everything here starts, once a process) has the kernel
//! tell it of each change (rtnetlink: a thread asleep until there's news,
//! never polling), and then, in this order:
//! - the [`generation`] moves on, and [`online`] says whether there's a
//!   way out now, so what's kept for the network ([`PerNetwork`]: an HTTP
//!   client and its idle connections) is made again and the next request
//!   goes out the new way, and a request that failed meanwhile knows why
//!   ([`across_changes`]);
//! - this process's connections whose address went are cut (`shutdown`:
//!   whoever waits on one is told at once, and makes another, on the
//!   network there is now);
//! - those whose way out changed are watched closely: the kernel ends one
//!   by itself if its peer stops answering for 15 s, and leaves it be
//!   while it answers (keepalive, `TCP_USER_TIMEOUT`);
//! - whoever waits for a network ([`wait_online`]) looks again, and the
//!   hooks ([`on_change`]) run.
//!
//! Loopback connections, listeners and other processes' sockets are never
//! touched. With the `ureq` feature, `http::Download` is a download that
//! goes on where it broke off.

mod netlink;
mod sockets;
pub mod tcp_info;

#[cfg(feature = "ureq")]
pub mod http;

use olo_sync::{Condvar, Mutex};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{
        Arc, LazyLock, Once,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use netlink::{Link, Netlink, Way};

struct Net {
    generation: AtomicU64,
    online: AtomicBool,
    /// A wired Ethernet port connected ([`wired`]).
    wired: AtomicBool,
    waiting: AtomicUsize,
    /// Moved on by every change and [`nudge`]: what waiters wait on.
    wake: Mutex<u64>,
    cond: Condvar,
    hooks: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
}

static NET: LazyLock<Net> = LazyLock::new(|| Net {
    generation: AtomicU64::new(0),
    // (Until known, or if it can't be: there is one, so nothing waits.)
    online: AtomicBool::new(true),
    wired: AtomicBool::new(true),
    waiting: AtomicUsize::new(0),
    wake: Mutex::new(0),
    cond: Condvar::new(),
    hooks: Mutex::new(Vec::new()),
});

static START: Once = Once::new();

/// Stand-ins for the internet: the kernel is asked which way a packet to
/// each would go (nothing is ever sent to them).
const INTERNET: [IpAddr; 2] = [IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111))];

/// How long a change's burst is let come before what came is taken, and
/// again while more came meanwhile (an address comes with its routes, a
/// link going down takes its addresses with it): what is there is read
/// between one and two of these after the burst's last news. Slept,
/// not watched: watching the socket meanwhile woke this thread for each
/// message (`run`).
const SETTLE_MS: u64 = 75;

/// The longest a burst is let go on before what is there is read all the
/// same (news that never stops, a link coming and going).
const SETTLE_MOST: Duration = Duration::from_secs(1);

/// The network as the kernel has it.
#[derive(Debug, Clone, PartialEq, Default)]
struct Snapshot {
    links: BTreeMap<u32, Link>,
    /// Every address but loopback's, and its link.
    addrs: BTreeSet<(u32, IpAddr)>,
    /// Which way IPv4's and IPv6's packets to the internet go.
    ways: [Option<Way>; 2],
}

impl Snapshot {
    fn read(nl: &Netlink) -> Snapshot {
        Snapshot { links: nl.links().unwrap_or_default(), addrs: nl.addresses().unwrap_or_default().into_iter().filter(|(_, a)| !a.is_loopback()).collect(), ways: INTERNET.map(|to| nl.way_to(to)) }
    }

    fn online(&self) -> bool {
        self.ways.iter().flatten().any(|w| self.links.get(&w.link).is_some_and(|l| l.running))
    }

    /// A wired Ethernet port connected: running, with an address beyond
    /// its own link (one a network gave it), whichever way the internet
    /// is (a VPN's over the wire is the wire's).
    fn wired(&self) -> bool {
        let net = std::path::Path::new(SYS_NET);
        self.links.iter().any(|(i, l)| l.running && !l.loopback && self.addrs.iter().any(|(at, a)| at == i && beyond_link(a)) && wired_port(net, &l.name))
    }

    /// What a change is told by: the addresses on links that are up, and
    /// the ways out.
    fn key(&self) -> (BTreeSet<(u32, IpAddr)>, [Option<Way>; 2]) {
        (self.addrs.iter().filter(|(i, _)| self.links.get(i).is_some_and(|l| l.running)).copied().collect(), self.ways)
    }

    /// The ways out, by their links' names (for the log: no addresses).
    fn describe(&self) -> String {
        let mut names: Vec<&str> = self.ways.iter().flatten().filter_map(|w| self.links.get(&w.link)).filter(|l| l.running).map(|l| l.name.as_str()).collect();
        names.dedup();
        if names.is_empty() { "no way out".into() } else { format!("out through {}", names.join(" and ")) }
    }
}

/// Follow the network's changes, from now on (once a process; everything
/// here starts it). Nothing if the kernel's news can't be had (then the
/// network is taken to be there, and never to change).
pub fn watch() {
    START.call_once(|| {
        let (events, ask) = match (Netlink::open(netlink::GROUPS), Netlink::open(0)) {
            (Ok(e), Ok(a)) => (e, a),
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!("network: changes can't be followed ({e})");
                return;
            }
        };
        let was = Snapshot::read(&ask);
        NET.online.store(was.online(), SeqCst);
        NET.wired.store(was.wired(), SeqCst);
        tracing::debug!("network: {}", was.describe());
        if let Err(e) = std::thread::Builder::new().name("olo-net".into()).spawn(move || run(events, ask, was)) {
            tracing::warn!("network: changes can't be followed ({e})");
        }
    });
}

fn run(events: Netlink, ask: Netlink, mut was: Snapshot) {
    loop {
        // The news (waited for), then the rest of its burst, taken whole:
        // let it come for `SETTLE_MS`, then all of it at once, again while
        // more came meanwhile, for `SETTLE_MOST` at most. (Waiting on the
        // socket for 150 ms after each message, the thread woke for nearly
        // every message of a burst: a container Docker starts and stops is
        // some thirty, and a desktop at rest beside a build in containers
        // woke for each. The rest check, 2026-11-24.)
        let mut gone: BTreeSet<IpAddr> = BTreeSet::new();
        let mut take = |news: Vec<(u16, u32, Vec<u8>)>| {
            for (kind, _, m) in news {
                if kind == netlink::RTM_DELADDR
                    && let Some((_, a)) = netlink::address(&m)
                {
                    gone.insert(a);
                }
            }
        };
        let mut wait = true;
        let mut began: Option<Instant> = None;
        loop {
            let mut came = false;
            loop {
                match events.recv(wait) {
                    // (Nothing more without waiting: the burst so far is taken.)
                    Ok(news) if news.is_empty() && !wait => break,
                    Ok(news) => {
                        came = true;
                        take(news);
                    }
                    // Some news lost: what's there now tells.
                    Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => came = true,
                    Err(e) => {
                        tracing::warn!("network: the kernel's news can't be read ({e}): changes aren't followed from now");
                        return;
                    }
                }
                wait = false;
            }
            if !came || began.get_or_insert_with(Instant::now).elapsed() >= SETTLE_MOST {
                break;
            }
            std::thread::sleep(Duration::from_millis(SETTLE_MS));
        }
        let started = Instant::now();
        let now = Snapshot::read(&ask);
        // (An address that went with its news lost.)
        gone.extend(was.addrs.iter().filter(|x| !now.addrs.contains(x)).map(|(_, a)| *a));
        gone.retain(|a| !a.is_loopback());
        let moved = now.key() != was.key();
        if !moved && gone.is_empty() {
            was = now;
            continue;
        }
        // First what's known now, so whoever's request fails next knows
        // the network changed under it.
        let generation = NET.generation.fetch_add(1, SeqCst) + 1;
        NET.online.store(now.online(), SeqCst);
        NET.wired.store(now.wired(), SeqCst);
        let (mut cut, mut watched) = (0, 0);
        for t in sockets::all(false) {
            if gone.contains(&t.local.ip()) {
                cut += usize::from(sockets::cut(&t));
            } else if moved && ask.way_to(t.peer.ip()).and_then(|w| w.from) != Some(t.local.ip()) {
                watched += usize::from(sockets::watch_closely(&t));
            }
        }
        let us = started.elapsed().as_micros() as u64;
        tracing::info!(generation, cut, watched, us, "network: changed, {}", now.describe());
        was = now;
        told();
    }
}

/// Waiters woken, and the hooks run: the network changed.
fn told() {
    {
        let mut w = NET.wake.lock().unwrap();
        *w += 1;
        NET.cond.notify_all();
    }
    let hooks = NET.hooks.lock().unwrap().clone();
    for h in hooks {
        h();
    }
}

/// For tests of what uses this: as if the network had changed, as the
/// watcher would have it (the generation on, a way out or not as `online`
/// says, waiters woken, hooks run), this process's connections to `port`
/// (loopback's too) cut as one on an address that went would be. Returns
/// how many were.
#[doc(hidden)]
pub fn pretend_change(online: bool, port: Option<u16>) -> usize {
    watch();
    NET.generation.fetch_add(1, SeqCst);
    NET.online.store(online, SeqCst);
    let mut cut = 0;
    if let Some(port) = port {
        for t in sockets::all(true).iter().filter(|t| t.peer.port() == port) {
            cut += usize::from(sockets::cut(t));
        }
    }
    told();
    cut
}

/// A number that moves on each time the network changes (its addresses,
/// or the way out).
pub fn generation() -> u64 {
    watch();
    NET.generation.load(SeqCst)
}

/// Whether there's a way out to the internet now (a route, through a link
/// that's up).
pub fn online() -> bool {
    watch();
    NET.online.load(SeqCst)
}

/// Whether a wired Ethernet port is connected now: up, with a carrier and
/// an address a network gave it ([`wired_port`] says which ports are).
/// Known as [`online`] is, from the kernel's news (each change runs the
/// hooks, [`on_change`]): DiskBackup's "Only when connected to Ethernet"
/// (Ben, 2026-11-19: "add an option to diskbackup next to "[ ] Also when
/// running on battery" to be "[ ] Only when connected to ethernet"").
pub fn wired() -> bool {
    watch();
    NET.wired.load(SeqCst)
}

/// Where the kernel lists the network's links (`/sys/class/net`).
const SYS_NET: &str = "/sys/class/net";

/// Whether link `name` (in `net`, `/sys/class/net` or a stand-in's) is a
/// wired Ethernet port: an Ethernet link (`type` 1) of a device (not a
/// bridge's, a container's or a VPN's, which have none), not Wi-Fi's nor a
/// mobile modem's (`DEVTYPE`, `wireless`), and not a phone sharing its
/// mobile data over USB (RNDIS's and Apple's drivers, which only phones
/// use). A dock's or an adapter's is one (r8152, ax88179, cdc_ncm's).
#[doc(hidden)]
pub fn wired_port(net: &std::path::Path, name: &str) -> bool {
    let dir = net.join(name);
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    if read("type").trim() != "1" || !dir.join("device").exists() || dir.join("wireless").exists() || dir.join("phy80211").exists() {
        return false;
    }
    if read("uevent").lines().any(|l| l.strip_prefix("DEVTYPE=").is_some_and(|t| !t.trim().is_empty())) {
        return false;
    }
    let driver = std::fs::read_link(dir.join("device/driver")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    !matches!(driver.as_str(), "rndis_host" | "ipheth")
}

/// An address a network gave (not one a link gives itself: IPv4's
/// 169.254 and IPv6's fe80::).
fn beyond_link(a: &IpAddr) -> bool {
    match a {
        IpAddr::V4(v4) => !v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80,
    }
}

/// For tests of what uses this: as if a wired port had been connected
/// (`true`) or its cable pulled, as the watcher would have it (the hooks
/// run, waiters woken), until the next real change.
#[doc(hidden)]
pub fn pretend_wired(on: bool) {
    watch();
    NET.generation.fetch_add(1, SeqCst);
    NET.wired.store(on, SeqCst);
    told();
}

/// How many are waiting for a network now ([`wait_online`]): for saying
/// so ("Waiting for the network").
pub fn waiting() -> usize {
    NET.waiting.load(SeqCst)
}

/// `f`, on the watcher's thread, after each change (quick: nothing that
/// waits).
pub fn on_change(f: impl Fn() + Send + Sync + 'static) {
    watch();
    NET.hooks.lock().unwrap().push(Arc::new(f));
}

/// Wake whoever waits here ([`wait_online`], [`rest`]) to look at their
/// `stop` again: call it after asking them to stop.
pub fn nudge() {
    let mut w = NET.wake.lock().unwrap();
    *w += 1;
    NET.cond.notify_all();
}

/// Until there's a way out (true), `stop` says so or `until` passes
/// (false). Woken by each change and [`nudge`], never polling.
pub fn wait_online(until: Option<Instant>, stop: &dyn Fn() -> bool) -> bool {
    watch();
    if NET.online.load(SeqCst) {
        return true;
    }
    let mut w = NET.wake.lock().unwrap();
    #[cfg(all(test, feature = "ureq"))]
    if tests::record_wait("route") {
        return false;
    }
    NET.waiting.fetch_add(1, SeqCst);
    if let Some(waiting) = testing::WAITING.get() {
        waiting.notify_all();
    }
    let r = loop {
        if NET.online.load(SeqCst) {
            break true;
        }
        if stop() {
            break false;
        }
        let left = match until {
            Some(u) => match u.checked_duration_since(Instant::now()) {
                Some(l) if !l.is_zero() => l,
                _ => break false,
            },
            None => Duration::from_secs(3600),
        };
        w = NET.cond.wait_timeout(w, left).unwrap().0;
    };
    NET.waiting.fetch_sub(1, SeqCst);
    drop(w);
    r
}

/// A pause of `d`, cut short by a change or [`nudge`]: true if the network
/// changed meanwhile.
pub fn rest(d: Duration) -> bool {
    let seen = generation();
    let until = Instant::now() + d;
    let mut w = NET.wake.lock().unwrap();
    #[cfg(all(test, feature = "ureq"))]
    if tests::record_wait("backoff") {
        return false;
    }
    #[cfg(test)]
    if let Some(ready) = tests::RESTING.take() {
        ready.send(()).unwrap();
    }
    let woken = *w;
    while generation() == seen && *w == woken {
        let Some(left) = until.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) else { break };
        w = NET.cond.wait_timeout(w, left).unwrap().0;
    }
    generation() != seen
}

/// Tries [`across_changes`] makes.
pub const TRIES: u32 = 4;

/// `attempt`, again while it fails because of the network: at once when
/// the network changed while it went (on the new one), and when there was
/// none, once one comes (waiting up to `patience`). What else fails it is
/// its own; at most [`TRIES`] tries.
pub fn across_changes<T, E: std::fmt::Display>(patience: Duration, attempt: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    retry(patience, &|| false, |_| true, attempt)
}

/// Like [`across_changes`], stopping early without retrying or waiting
/// offline once `stop` returns true.
pub fn across_changes_until<T, E: std::fmt::Display>(patience: Duration, stop: &dyn Fn() -> bool, attempt: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    retry(patience, stop, |_| true, attempt)
}

fn retry<T, E: std::fmt::Display>(patience: Duration, stop: &dyn Fn() -> bool, retryable: impl Fn(&E) -> bool, mut attempt: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    watch();
    let mut tries = 0;
    loop {
        let seen = generation();
        let e = match attempt() {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        tries += 1;
        if tries >= TRIES || !retryable(&e) || stop() {
            return Err(e);
        }
        if generation() != seen {
            tracing::info!("network: changed under a request ({e}): again, the new way");
            continue;
        }
        if !online() && wait_online(Some(Instant::now() + patience), stop) && !stop() {
            tracing::info!("network: back after a request failed ({e}): again");
            continue;
        }
        return Err(e);
    }
}

/// Something kept for the network it was made on (an HTTP client, whose
/// idle connections are that network's): made again, by `make`, the first
/// time it's wanted after the network changes. What's under way with the
/// old one goes on with it.
pub struct PerNetwork<T> {
    make: Box<dyn Fn() -> T + Send + Sync>,
    made: Mutex<Option<(u64, T)>>,
}

impl<T: Clone> PerNetwork<T> {
    pub fn new(make: impl Fn() -> T + Send + Sync + 'static) -> PerNetwork<T> {
        watch();
        PerNetwork { make: Box::new(make), made: Mutex::new(None) }
    }

    /// The one for the network there is now.
    pub fn get(&self) -> T {
        let g = generation();
        let mut m = self.made.lock().unwrap();
        if let Some((at, v)) = m.as_ref()
            && *at == g
        {
            return v.clone();
        }
        let v = (self.make)();
        *m = Some((g, v.clone()));
        v
    }
}

/// For tests only. Seed the process before any client calls [`super::watch`].
/// After that, only [`super::pretend_change`] changes its route.
pub mod testing {
    use super::*;

    /// Start a test with a route, without asking the kernel.
    pub fn seed_online() {
        seed(true);
    }

    /// Start a test without a route, without asking the kernel.
    pub fn seed_offline() {
        seed(false);
    }

    fn seed(online: bool) {
        let mut seeded = false;
        START.call_once(|| {
            NET.online.store(online, SeqCst);
            seeded = true;
        });
        assert!(seeded, "seed the test network before starting the watcher");
    }

    pub(super) static WAITING: std::sync::OnceLock<Condvar> = std::sync::OnceLock::new();

    /// Wait for a worker to enter [`super::wait_online`] before reconnecting
    /// or cancelling it. The worker must stay offline until the test acts.
    pub fn wait_for_waiter() {
        const HANG_GUARD: Duration = Duration::from_secs(75);
        let until = Instant::now() + HANG_GUARD;
        let mut w = NET.wake.lock().unwrap();
        let waiting = WAITING.get_or_init(Condvar::new);
        while super::waiting() == 0 {
            let left = until.checked_duration_since(Instant::now()).expect("no worker waited for a network");
            w = waiting.wait_timeout(w, left).unwrap().0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Held by each test that moves the network's generation on or counts
    /// on it staying: they share it (one process), and run at once, so one
    /// moving it on while another rested made that one see a change
    /// (2026-11-19: `a_nudge_wakes_a_waiter`, now and then).
    static SHARED: Mutex<()> = Mutex::new(());

    #[cfg(feature = "ureq")]
    thread_local! {
        static WAITS: std::cell::RefCell<Option<Vec<&'static str>>> = const { std::cell::RefCell::new(None) };
    }

    #[cfg(feature = "ureq")]
    pub(super) fn without_waits(f: impl FnOnce()) {
        WAITS.set(Some(Vec::new()));
        f();
        let asked = WAITS.take().unwrap();
        assert!(asked.is_empty(), "unexpected waits: {asked:?}");
    }

    #[cfg(feature = "ureq")]
    pub(super) fn record_wait(what: &'static str) -> bool {
        WAITS.with_borrow_mut(|waits| {
            let Some(asked) = waits else { return false };
            asked.push(what);
            true
        })
    }

    pub(super) fn network(online: bool) -> olo_sync::MutexGuard<'static, ()> {
        let guard = SHARED.lock().unwrap();
        static SEED: Once = Once::new();
        SEED.call_once(|| if online { testing::seed_online() } else { testing::seed_offline() });
        pretend_change(online, None);
        guard
    }

    #[test]
    fn made_once_a_network() {
        let _shared = network(true);
        let n = Arc::new(AtomicUsize::new(0));
        let counted = n.clone();
        let p = PerNetwork::new(move || counted.fetch_add(1, SeqCst));
        assert_eq!(p.get(), 0);
        assert_eq!(p.get(), 0);
        // (A change: as the watcher does.)
        NET.generation.fetch_add(1, SeqCst);
        assert_eq!(p.get(), 1);
        assert_eq!(n.load(SeqCst), 2);
    }

    #[test]
    fn a_failure_that_isnt_the_networks_is_its_own() {
        let _shared = network(true);
        let mut tries = 0;
        let r = across_changes(Duration::ZERO, || {
            tries += 1;
            Err::<(), _>("404")
        });
        assert_eq!((r, tries), (Err("404"), 1));
    }

    thread_local! {
        pub(super) static RESTING: std::cell::Cell<Option<std::sync::mpsc::Sender<()>>> = const { std::cell::Cell::new(None) };
    }

    #[test]
    fn a_nudge_ends_backoff_without_a_network_change() {
        let _shared = network(true);
        const HANG_GUARD: Duration = Duration::from_secs(75);
        let (ready, resting) = std::sync::mpsc::channel();
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            RESTING.set(Some(ready));
            done.send(rest(Duration::from_secs(120))).unwrap();
        });
        resting.recv_timeout(HANG_GUARD).expect("worker never entered backoff");
        nudge();
        assert!(!result.recv_timeout(HANG_GUARD).expect("nudge did not end backoff"));
        worker.join().unwrap();
    }

    #[test]
    fn a_nudge_cancels_an_offline_wait() {
        let _shared = network(false);
        let (done, result) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        const HANG_GUARD: Duration = Duration::from_secs(75);
        let waiter = std::thread::spawn(move || {
            done.send(wait_online(None, &|| cancel.load(SeqCst))).unwrap();
        });
        testing::wait_for_waiter();
        stop.store(true, SeqCst);
        nudge();
        assert!(!result.recv_timeout(HANG_GUARD).expect("Stop did not wake the offline worker"));
        waiter.join().unwrap();
    }

    #[test]
    fn across_changes_until_stops_without_retrying() {
        const HANG_GUARD: Duration = Duration::from_secs(75);
        {
            let _shared = network(true);
            let stop = AtomicBool::new(false);
            let mut tries = 0;
            let r = across_changes_until(Duration::from_secs(60), &|| stop.load(SeqCst), || {
                tries += 1;
                NET.generation.fetch_add(1, SeqCst);
                stop.store(true, SeqCst);
                Err::<(), _>("stopped during network change")
            });
            assert_eq!((r, tries), (Err("stopped during network change"), 1));
        }
        {
            let _shared = network(false);
            let stop = Arc::new(AtomicBool::new(false));
            let cancel = stop.clone();
            let (done, result) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let mut tries = 0;
                let r = across_changes_until(Duration::from_secs(60), &|| cancel.load(SeqCst), || {
                    tries += 1;
                    Err::<(), _>("offline")
                });
                done.send((r, tries)).unwrap();
            });
            testing::wait_for_waiter();
            stop.store(true, SeqCst);
            nudge();
            assert_eq!(result.recv_timeout(HANG_GUARD).expect("stop did not end offline retry"), (Err("offline"), 1));
            worker.join().unwrap();
        }
    }
}
