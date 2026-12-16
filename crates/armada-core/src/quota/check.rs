//! A quota check has its own terminal and one program lease. It has no
//! agent, transcript, subscription, history or input channel.
use super::ArmadaEngine;
#[path = "installed.rs"]
mod installed;
use installed::Installed;
use crate::{
    Db, DbError,
    db::quota::{Account, Clock, Decision, Sample, reader},
    pool::{PoolAt, managed::{self, Cancel, CheckLease, Selection, State}},
};
use olo_armada_proto::{AccountReason, CliKind, ProviderConfigInfo, QuotaIssue, ServerPush};
use olo_armada_pty::SpawnedPty;
use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read},
    os::fd::AsRawFd,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const WITHIN: Duration = Duration::from_secs(30);
const LIMIT: usize = 1 << 20;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub program: CliKind,
    pub account: String,
    pub paused: bool,
    pub generation: u64,
    pub sign_in: u64,
    pub buckets: Vec<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Trigger {
    Missing,
    Disagreement,
    StaleBoundary,
    UnknownCandidate,
    Reset,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Failure {
    Version,
    Unavailable,
    Changed,
    Off,
    Output([u32; 3]),
    Older([u32; 3]),
    Unknown,
    Timeout,
    Writer(State),
}

impl From<State> for Failure {
    fn from(state: State) -> Self {
        Self::Writer(state)
    }
}

type Result<T> = std::result::Result<T, Failure>;

pub(crate) struct Reading {
    target: Target,
    samples: Vec<Sample>,
    installed: Arc<Installed>,
}

impl Reading {
    /// The scheduler supplies the current selection again under its
    /// lock. A model or sign-in can change while the program runs.
    pub fn record(&self, current: &Target, db: &Db, clock: Clock) -> std::result::Result<Option<Decision>, DbError> {
        let current = current.clone().normalized();
        if self.target != current || !self.installed.current() {
            return Ok(None);
        }
        let account = Account { program: current.program, id: &current.account, generation: current.generation, sign_in: current.sign_in };
        let ids = current.buckets.iter().map(String::as_str).collect::<Vec<_>>();
        account.observe(db, clock, &ids, self.samples.clone(), current.paused).map(Some)
    }
}

/// A caller owns its selection and can retire it while other callers
/// still need the same reading.
pub(crate) struct Demand {
    pub current: Mutex<Option<Target>>,
    pub stop: Cancel,
    pub freshness: Duration,
    pub decisions: Box<dyn Fn(Result<Decision>) + Send + Sync>,
}

#[derive(Default)]
pub(super) struct Queues {
    by_program: Mutex<HashMap<CliKind, Arc<Checks>>>,
    // Reuse the open Providers tab's snapshot. A quota worker must
    // never read personal sign-ins to refresh one line on the tab.
    providers: Mutex<Vec<ProviderConfigInfo>>,
}

#[derive(Default)]
pub(crate) struct Checks(Mutex<Queue>);

#[derive(Default)]
struct Queue {
    pending: VecDeque<Request>,
    running: bool,
    wake: bool,
    issue: Option<QuotaIssue>,
    program: Option<Arc<Installed>>,
    incompatible: Option<[u32; 3]>,
}

struct Request {
    target: Target,
    callers: VecDeque<Arc<Demand>>,
}

impl Checks {
    pub fn request(&self, target: Target, demand: Arc<Demand>, _why: Trigger) -> bool {
        let target = target.normalized();
        let mut queue = self.0.lock().unwrap();
        if let Some(request) = queue.pending.iter_mut().find(|r| r.target == target) {
            if !request.callers.iter().any(|w| Arc::ptr_eq(w, &demand)) {
                request.callers.push_back(demand);
            }
            return false;
        }
        queue.pending.push_back(Request { target, callers: [demand].into() });
        if queue.pending.len() != 1 { return false }
        queue.wake = true;
        !queue.running
    }

    pub(crate) fn take(&self) -> Option<(Target, Arc<Demand>)> {
        let mut queue = self.0.lock().unwrap();
        if !queue.wake || queue.running { return None }
        let request = queue.pending.front()?;
        let work = (request.target.clone(), request.callers.front()?.clone());
        queue.running = true;
        queue.wake = false;
        Some(work)
    }

    pub(crate) fn released(&self) -> bool {
        let mut queue = self.0.lock().unwrap();
        if queue.pending.is_empty() || queue.wake { return false }
        queue.wake = true;
        !queue.running
    }

    pub(crate) fn done(&self, failure: Option<Failure>, mut reply: impl FnMut(&Demand)) -> bool {
        let busy = failure == Some(Failure::Writer(State::Busy));
        let mut queue = self.0.lock().unwrap();
        let callers = if busy {
            // A release may beat the busy reply. Retry immediately in
            // that case. Otherwise leave the request for the next release.
            if queue.wake {
                VecDeque::new()
            } else {
                queue.pending.front().and_then(|r| r.callers.front().cloned()).into_iter().collect()
            }
        } else if failure == Some(Failure::Writer(State::Cancelled))
            && let Some(request) = queue.pending.front_mut()
            && request.callers.len() > 1
        {
            // Only the first caller lent its cancellation handle to the
            // worker. If it retired, let the next caller take its turn.
            request.callers.drain(..1).collect()
        } else {
            queue.pending.pop_front().map(|r| r.callers).unwrap_or_default()
        };
        // Keep this worker in charge while deciding, without holding the
        // queue across a database write or a notification.
        drop(queue);
        for caller in callers { reply(&caller) }
        let mut queue = self.0.lock().unwrap();
        queue.running = false;
        queue.wake = !queue.pending.is_empty() && (!busy || queue.wake);
        queue.wake
    }

    fn installed(&self, path: &Path, stop: &Cancel) -> Result<Arc<Installed>> {
        let prior = self.0.lock().unwrap().program.clone();
        if let Some(p) = prior && p.matches(path) { return Ok(p) }
        let program = Arc::new(Installed::read(path, stop)?);
        self.0.lock().unwrap().program = Some(program.clone());
        Ok(program)
    }

    fn current(self: &Arc<Self>, engine: &ArmadaEngine, cli: CliKind) -> bool {
        engine.quota_checks.by_program.lock().unwrap().get(&cli).is_some_and(|q| Arc::ptr_eq(self, q))
    }

    fn run(self: &Arc<Self>, engine: &ArmadaEngine, target: &Target, work: &Demand) -> Result<Reading> {
        let cli = target.program;
        if !engine.account_holds().iter().any(|h| h.reason == AccountReason::Managed && h.programs.contains(&cli)) {
            return Err(Failure::Writer(State::Cancelled));
        }
        if cli != CliKind::Antigravity || engine.program_settings(cli).map_or(true, |s| s.disable_quota) {
            return Err(Failure::Off);
        }
        with_retry(|| {
            work.stop.wait(None)?;
            // The selection wait or a previous attempt may have outlived
            // the queue. Check it before looking up the program each time.
            let selected = work.current.lock().unwrap().clone().map(Target::normalized);
            if selected.as_ref() != Some(target) || !self.current(engine, cli) {
                return Err(Failure::Writer(State::Cancelled));
            }
            let path = engine.agy_auth.find_cli_binary(cli).ok_or(Failure::Version)?;
            let program = self.installed(&path, &work.stop)?;
            if let Some(version) = program.version
                && self.0.lock().unwrap().incompatible == Some(version)
            {
                return Err(Failure::Output(version));
            }
            let reading = target.attempt(&engine.pool, &engine.home_dir, program, &work.stop,
                &|| {
                    #[cfg(not(test))]
                    { managed::processes(&[]) }
                    #[cfg(test)]
                    { Ok(Vec::new()) }
                }, &|start, _| start.elapsed())?;
            if engine.agy_auth.find_cli_binary(cli).as_deref() != Some(&path) || !reading.installed.current() {
                return Err(Failure::Changed);
            }
            Ok(reading)
        })
    }

    fn report(&self, engine: &ArmadaEngine, cli: CliKind, answer: &Result<Decision>) {
        let issue = match *answer {
            Ok(_) => None,
            Err(Failure::Writer(State::Busy | State::Cancelled)) => return,
            Err(Failure::Off) => Some(QuotaIssue::Off),
            Err(Failure::Older(version)) => Some(QuotaIssue::Older { version }),
            Err(Failure::Version) => Some(QuotaIssue::Version),
            Err(Failure::Output(version)) => Some(QuotaIssue::Output { version }),
            Err(Failure::Timeout) => Some(QuotaIssue::Timeout),
            Err(_) => Some(QuotaIssue::Unavailable),
        };
        let mut queue = self.0.lock().unwrap();
        if let Err(Failure::Output(version)) = *answer {
            queue.incompatible = Some(version);
        }
        if queue.issue != issue {
            queue.issue = issue;
            drop(queue);
            engine.tell_quota_issue(cli);
        } else if answer.as_ref().is_ok_and(|d| d.changed) {
            drop(queue);
            engine.account_view_changed();
        }
    }

    fn answer(self: &Arc<Self>, engine: &ArmadaEngine, target: &Target, caller: &Demand, result: &Result<Reading>) {
        // The request has left the queue. Ownership may have changed
        // while we waited for this caller, even back to the same account.
        let selection = caller.current.lock().unwrap();
        let _owner = engine.stable_ownership();
        let answer = if !self.current(engine, target.program)
            || selection.clone().map(Target::normalized).as_ref() != Some(target)
            || caller.stop.wait(None).is_err()
        {
            // Busy is an interim reply. Retirement or the next release
            // supplies the one final cancellation for a queued caller.
            if matches!(result, Err(Failure::Writer(State::Busy))) { return }
            Err(Failure::Writer(State::Cancelled))
        } else {
            result.as_ref().map_err(|e| *e).and_then(|reading| {
                let now = engine.clock_ms();
                let age = i64::try_from(caller.freshness.as_millis()).unwrap_or(i64::MAX);
                let clock = Clock { now, since: now.saturating_sub(age) };
                reading.record(target, &engine.db, clock).map_err(|_| Failure::Unknown)?.ok_or(Failure::Changed)
            })
        };
        self.report(engine, target.program, &answer);
        (caller.decisions)(answer);
    }

    fn wake(self: &Arc<Self>, engine: &Arc<ArmadaEngine>, cli: CliKind) {
        let checks = self.clone();
        let weak = Arc::downgrade(engine);
        engine.after_private_login(cli, move || {
            let Some(daemon) = weak.upgrade() else { return };
            std::thread::spawn(move || {
                while let Some((target, work)) = checks.take() {
                    let result = checks.run(&daemon, &target, &work);
                    let again = checks.done(result.as_ref().err().copied(), |caller| {
                        checks.answer(&daemon, &target, caller, &result);
                    });
                    if let Err(Failure::Writer(why @ State::Repair(_))) = result {
                        daemon.writer_repair(cli, why, || checks.current(&daemon, cli));
                    }
                    if !again { break }
                }
            });
        });
    }
}

impl ArmadaEngine {
    pub(crate) fn request_quota(self: &Arc<Self>, work: Arc<Demand>, why: Trigger) {
        let Some(target) = work.current.lock().unwrap().clone() else { return };
        let cli = target.program;
        if cli == CliKind::Antigravity && self.program_settings(cli).map_or(true, |s| s.disable_quota) {
            return;
        }
        // Retirement removes the queue under this same lock. It either
        // sees the new caller or finishes before we choose a queue.
        let mut queues = self.quota_checks.by_program.lock().unwrap();
        if self.account_hold(cli).is_none_or(|h| h.reason != AccountReason::Managed) { return }
        let checks = queues.entry(cli).or_default().clone();
        let wake = checks.request(target, work, why);
        drop(queues);
        if wake { checks.wake(self, cli); }
    }

    pub(super) fn quota_ownership_lost(&self, cli: CliKind) {
        let checks = self.quota_checks.by_program.lock().unwrap().remove(&cli);
        if let Some(checks) = checks {
            let pending = std::mem::take(&mut checks.0.lock().unwrap().pending);
            self.tell_quota_issue(cli);
            for caller in pending.into_iter().flat_map(|r| r.callers) {
                (caller.decisions)(Err(Failure::Writer(State::Cancelled)));
            }
        }
    }

    pub(crate) fn quota_writer_released(self: &Arc<Self>, cli: CliKind) {
        let checks = self.quota_checks.by_program.lock().unwrap().get(&cli).cloned();
        if let Some(checks) = checks && checks.released() { checks.wake(self, cli); }
    }

    pub(super) fn with_quota_issues(&self, mut rows: Vec<ProviderConfigInfo>) -> Vec<ProviderConfigInfo> {
        let mut previous = self.quota_checks.providers.lock().unwrap();
        let mut managed = false;
        for row in &mut rows {
            if self.account_hold(row.cli).is_some_and(|h| h.reason == AccountReason::Managed) {
                managed = true;
                row.quota_issue = self.quota_issue(row.cli);
            }
        }
        // A switch into Account Pool also needs a wake before the first
        // managed program exists. Older hosts still keep no extra copy.
        if managed || self.takes_account_runs() { previous.clone_from(&rows); } else { previous.clear(); }
        rows
    }

    fn quota_issue(&self, cli: CliKind) -> Option<QuotaIssue> {
        if matches!(cli, CliKind::Codex | CliKind::Claude) { return Some(QuotaIssue::Off) }
        self.quota_checks.by_program.lock().unwrap().get(&cli)?.0.lock().unwrap().issue
    }

    // A legacy Providers snapshot carries no account details. Use it to
    // wake open views without reading personal sign-ins on this worker.
    pub(crate) fn account_view_changed(&self) {
        let rows = self.quota_checks.providers.lock().unwrap().clone();
        if !rows.is_empty() {
            self.broadcast(ServerPush::ProvidersUpdated(rows));
        }
    }

    fn tell_quota_issue(&self, cli: CliKind) {
        let mut previous = self.quota_checks.providers.lock().unwrap();
        let Some(row) = previous.iter_mut().find(|p| p.cli == cli) else { return };
        let issue = self.account_hold(cli).filter(|h| h.reason == AccountReason::Managed).and_then(|_| self.quota_issue(cli));
        if row.quota_issue == issue { return }
        row.quota_issue = issue;
        let rows = previous.clone();
        drop(previous);
        self.broadcast(ServerPush::ProvidersUpdated(rows));
    }
}

// A timeout and a replacement share one retry.
fn with_retry<T>(mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
    match attempt() {
        Err(Failure::Changed | Failure::Timeout) => attempt(),
        other => other,
    }
}

impl Target {
    fn normalized(mut self) -> Self {
        self.buckets.sort_unstable();
        self.buckets.dedup();
        self
    }

    #[cfg(test)]
    pub(crate) fn run(
        &self, pool: &PoolAt, home: &Path, bin: &Path, stop: &Cancel,
        candidates: &impl Fn() -> std::result::Result<Vec<i32>, State>,
        elapsed: &impl Fn(Instant, usize) -> Duration,
    ) -> Result<Reading> {
        with_retry(|| {
            let file = Arc::new(Installed::read(bin, stop)?);
            self.attempt(pool, home, file, stop, candidates, elapsed)
        })
    }

    fn attempt(
        &self, pool: &PoolAt, home: &Path, installed: Arc<Installed>, stop: &Cancel,
        candidates: &impl Fn() -> std::result::Result<Vec<i32>, State>,
        elapsed: &impl Fn(Instant, usize) -> Duration,
    ) -> Result<Reading> {
        if self.program != CliKind::Antigravity || self.sign_in == 0
            || self.buckets.is_empty() || self.buckets.windows(2).any(|pair| pair[0] >= pair[1])
            || pool.required(home) != Ok(true)
        {
            return Err(Failure::Unavailable);
        }
        let version = installed.version.ok_or(Failure::Version)?;
        if version < [1, 5, 30] { return Err(Failure::Older(version)) }
        let operation = format!("{:016x}", getrandom::u64().map_err(|_| Failure::Unknown)?);
        let selection = Selection { cli: self.program, generation: self.generation, id: &self.account, operation: &operation };
        let mut lease = CheckLease::open(&selection, pool, home, stop, candidates)?;
        let path = crate::account_path::path(home, Some(&installed.path), None);
        let mut cfg = crate::agy_auth::private_config(self.program, installed.executable(), lease.root.clone(), path);
        cfg.argv.extend(["usage".into(), "--json".into()]);
        let result = (|| {
            stop.wait(None)?;
            if !installed.current() { return Err(Failure::Changed) }
            let start = Instant::now();
            let child = Child(SpawnedPty::spawn(&cfg).map_err(|_| Failure::Unknown)?);
            let output = child.read(stop, start, elapsed);
            let observed = olo_armada_proto::now_ms();
            let saved = lease.save();
            drop(child);
            saved?;
            if !installed.current() { return Err(Failure::Changed) }
            let samples = reader::usage(&output?, &self.buckets, observed).map_err(|why| match why {
                reader::UsageError::Shape => Failure::Output(version),
                reader::UsageError::Missing => Failure::Unknown,
            })?;
            Ok(Reading { target: self.clone(), samples, installed: installed.clone() })
        })();
        lease.finish()?;
        stop.wait(None)?;
        result
    }
}

struct Child(SpawnedPty);

impl Drop for Child {
    fn drop(&mut self) {
        // The group ID belongs to this unreaped child, even after the
        // command exits with a helper still holding the terminal open.
        self.0.signal(libc::SIGKILL);
        olo_armada_pty::ended_unwaited(self.0.pid, true);
        self.0.try_wait();
    }
}

impl Child {
    fn read(&self, stop: &Cancel, start: Instant, elapsed: &impl Fn(Instant, usize) -> Duration) -> Result<Zeroizing<Vec<u8>>> {
        let mut file = std::fs::File::from(self.0.master.try_clone().map_err(|_| Failure::Unknown)?);
        let exit = managed::process(self.0.pid).map_err(|_| Failure::Unknown)?;
        let mut closed = false;
        let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
        let mut chunk = Zeroizing::new([0u8; 8192]);
        loop {
            let remaining = WITHIN.checked_sub(elapsed(start, bytes.len())).filter(|t| !t.is_zero()).ok_or(Failure::Timeout)?;
            let event = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let fd = if closed { exit.as_raw_fd() } else { file.as_raw_fd() };
            let mut events = [event(stop.event().as_raw_fd()), event(fd)];
            // SAFETY: both descriptors and the two output slots live through poll.
            let n = unsafe { libc::poll(events.as_mut_ptr(), 2, remaining.as_millis().max(1) as i32) };
            if n < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue }
                return Err(Failure::Unknown);
            }
            if n == 0 { return Err(Failure::Timeout) }
            if events[0].revents != 0 { return Err(State::Cancelled.into()) }
            if closed {
                return if self.0.ended() == Some(0) { Ok(bytes) } else { Err(Failure::Unknown) };
            }
            let length = chunk.len().min(LIMIT + 1 - bytes.len());
            match file.read(&mut chunk[..length]) {
                Ok(0) => closed = true,
                Ok(n) => {
                    bytes.extend_from_slice(&chunk[..n]);
                    if bytes.len() > LIMIT { return Err(Failure::Unknown) }
                }
                Err(e) if e.raw_os_error() == Some(libc::EIO) => closed = true,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(Failure::Unknown),
            }
        }
    }
}

impl ArmadaEngine {
    pub(super) fn check_program(&self, cli: CliKind, stop: &Cancel) -> std::result::Result<(), State> {
        stop.wait(None)?;
        let path = self.agy_auth.find_cli_binary(cli).ok_or(State::Incomplete)?;
        if cli == CliKind::Antigravity {
            let program = Installed::read(&path, stop).map_err(|_| State::Incomplete)?;
            if program.version.is_none_or(|v| v < [1, 5, 30]) || !program.current() {
                return Err(State::Incomplete);
            }
        }
        Ok(())
    }
}
