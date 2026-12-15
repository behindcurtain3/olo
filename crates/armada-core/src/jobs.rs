//! Daemon-owned background Job Runner with named exclusive locks and counted
//! resource slots (`at most N heavy builds at once`).
//!
//! Because jobs are direct children of `olo-armadad` rather than an agent PTY,
//! they survive `/fork`, compaction, and agent restarts cleanly and emit
//! `JobStarted` / `JobFinished` events directly into the tree's durable inbox.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::time::{Duration, Instant};

use olo_armada_proto::{EventKind, JobRecord, JobStatus, LockInfo, ServerPush, SlotInfo, new_id, now_ms};
use olo_armada_pty::{JobHandoff, JobTerm, PtyEvent, PtyManager, PtySession};
use olo_armada_proto::holds::{HOLD_WAIT_DEFAULT_SECS, HOLD_WAIT_MAX_SECS, HoldKind, RECLAIM_SECS};

use crate::db::Db;

/// Inits the daemon's main thread started for agents' jobs without
/// terminals. The handover plan names each job, its PID and start time.
pub type AgentChildren = HashMap<String, (libc::pid_t, u64)>;

#[derive(Default)]
struct CoordState {
    /// Named exclusive locks (at most 1 holder at a time, e.g. `landing-gate`).
    locks: HashMap<String, (Option<String>, VecDeque<String>)>,
    /// Counted resource slots (`name -> (capacity, holders, queue)`).
    slots: HashMap<String, (u32, Vec<String>, VecDeque<String>)>,
    /// The process that asked for each slot an `oa slot exec` waits for or holds (slot,
    /// holder), as its connection said it (`SO_PEERPIDFD`): one that ended is taken off the
    /// queue, and what it held given back, as nothing else would (a client that gave up
    /// waiting, one killed while it held).
    askers: HashMap<(String, String), Arc<OwnedFd>>,
    // A SlotAcquire holder is chosen by the caller. Its display name
    // alone cannot identify a project or distinguish a reused handle.
    slot_agents: HashMap<(String, String), (String, String, String)>,
    /// Cancelled job IDs.
    cancelled: HashSet<String>,
    /// Live process group IDs for running jobs so `cancel()` kills them immediately.
    running_pgids: HashMap<String, libc::pid_t>,
    /// Of those, the agents' jobs: their process (their init), and whose (tree, handle).
    agents_jobs: HashMap<libc::pid_t, (String, String)>,
    agent_children: AgentChildren,
    /// Jobs this runner is running, from submission until all their end is done (their
    /// lock and slot given back, `JobFinished` told): a waiter on one waits for that, not
    /// for its record, saved first.
    active: HashSet<String>,
    /// Register unfinished jobs before the first socket answers. Only these jobs
    /// need taking up. A job submitted through an inherited socket is already ours.
    left: Vec<JobRecord>,
    /// A cancel needs to know which processes we can end and their groups.
    taking_up: bool,
    /// What a daemon started again keeps for those who held it as the one before it went
    /// (kind, name, holder), until when: a hold's to take back as its client asks again
    /// ([`JobRunner::hold`]'s `reclaim`), a running job's as it is waited for again; given
    /// back after ([`RECLAIM_SECS`]). Its places are held all the while.
    reserved: HashMap<(HoldKind, String, String), Instant>,
    /// Who cancelled each job cancelled, where said.
    cancelled_by: HashMap<String, String>,
    /// For each job someone follows the log of, the writing ends of pipes whose readers are
    /// told it has ended (each dropped as it ends: [`JobRunner::on_end`]).
    followers: HashMap<String, Vec<std::os::fd::OwnedFd>>,
    /// Running jobs of a daemon before this one that was stopped or crashed, still running
    /// (a person's: nothing ends it with the daemon), waited for by their pidfd: not this
    /// daemon's children, never ended by it ([`JobRunner::take_up`]).
    watched: HashSet<String>,
    /// Told of each job's end, once, after its record is saved: the engine's, which tells the
    /// agent that asked for it ([`JobRunner::on_job_end`]).
    told: Option<JobEnd>,
    /// Where a change to the slots or the locks is said ([`ServerPush::SlotsChanged`]).
    push: Option<crate::engine::PushSubs>,
    /// Jobs' steps under way, by job, one at a time each ([`Step`]): a start, from its
    /// record said running till its process's number is saved (or, where it made none, its
    /// end saved); an end, from its process seen to have ended till how is saved and told
    /// and its process waited for. The daemon's update in place waits for them, and begins
    /// none meanwhile ([`JobRunner::hold_for_update`]): its exec came between a start's two
    /// saves, and the next build found a job running with no process it could wait for, said
    /// it "ended while the daemon was away", and its process ran on as nobody's.
    steps: HashMap<String, StepKind>,
    /// The daemon's update holds the jobs' steps: none begins till it lets go, which it never
    /// does where its exec comes (and with it goes each thread that waits to begin one).
    held_for_update: bool,
    /// Called as the last step under way ends while the update holds them.
    steps_done: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Jobs whose end the update saved itself ([`UpdateHold::last_look`]), their process
    /// having ended while it held the steps: their thread, let go where the exec failed,
    /// leaves them as they are.
    swept: HashSet<String>,
    /// Jobs whose start the update went on without ([`UpdateHold::went_on_without`]), their
    /// process not let through its gate: never let through by this build, so the record the
    /// next build reads (still to start) is true. Started again here where the update was
    /// let go without its exec.
    abandoned: HashSet<String>,
    /// Makes an agent's job's init and environment, for a job a build before this one asked
    /// and didn't start: the engine's ([`JobRunner::on_agents_job`]).
    agents_job: Option<AgentsJobMaker>,
    /// Where a test holds a job's thread, and whether one came there and was let go.
    #[cfg(test)]
    holds: HashMap<(String, Point), (bool, bool)>,
    #[cfg(test)]
    cancel_arrived: Option<std::sync::mpsc::Sender<()>>,
    /// Running jobs on a terminal that may be waiting there for an answer ([`Asking`]).
    asking: HashSet<String>,
    /// Keeps the notice of a job on a terminal that may be asking, once a spell: the
    /// engine's, which tells its asker ([`JobRunner::on_job_asking`]).
    told_asking: Option<JobAsking>,
    /// What each `oa slot exec` and `oa lock exec` said it runs, and since when it has waited
    /// and held, by its holder (`WHO:PID`): told with who holds ([`JobRunner::holds_said`]),
    /// its own till its hold ends.
    hold_said: HashMap<String, HoldSaidOf>,
}

/// What a hold's client said it runs, and since when it waited and held ([`CoordState::hold_said`]).
#[derive(Clone, Debug, Default)]
pub struct HoldSaidOf {
    pub command: Vec<String>,
    pub cwd: Option<String>,
    pub asked_at: i64,
    pub held_at: Option<i64>,
}

/// What is told of a job's end ([`JobRunner::on_job_end`]): kept for whoever is told, as its
/// end is saved; what it returns is given after (an agent's typed road can take a while,
/// which the job's step, and an update waiting for it, wait for none of).
pub type JobEnd = Arc<dyn Fn(&JobRecord) -> Option<Give> + Send + Sync>;

/// Words kept, given as this is called.
pub type Give = Box<dyn FnOnce() + Send>;

/// What is told when a job on a terminal may be asking ([`JobRunner::on_job_asking`]), with
/// its last lines as its spell had them: kept as it is said to ask, before its waiters are
/// woken; what it returns is given after, outside [`Asking::order`].
pub type JobAsking = Arc<dyn Fn(&JobRecord, &[String]) -> Option<Give> + Send + Sync>;

/// An agent's job's init and environment, made from its record: none where its agent is
/// gone ([`JobRunner::on_agents_job`]).
pub type AgentsJobMaker = Arc<dyn Fn(&JobRecord) -> Option<AgentsJob> + Send + Sync>;

/// The meta key the processes an update leaves for the next build to wait for are kept
/// under, by number and start ([`JobRunner::hand_over_children`]).
const CHILDREN_LEFT: &str = "children_left";

/// How long the next build waits for those, at most: a pin's source's run, ended by its
/// init's parent-death signal as the exec came, ends within its init's grace.
const CHILDREN_LEFT_WITHIN: Duration = Duration::from_secs(30);

/// How a job on a terminal (ARMADA-HOST-8 B-2) is run: under the daemon's own program as its
/// init (none: tests', run as it is). An agent's job's init is its [`AgentsJob`]'s.
#[derive(Clone)]
pub struct OnTerminal {
    pub init: Option<PathBuf>,
}

/// How long a job on a terminal writes nothing before it is looked at once, whether it is
/// waiting there for an answer ([`olo_armada_pty::job`]).
pub const QUIET_BEFORE_LOOK: Duration = Duration::from_secs(30);

/// The jobs on a terminal, watched for a quiet spell (one thread, asleep while none is due
/// a look: [`JobRunner::watch_asking`]), and the limits of what each keeps.
struct Asking {
    jobs: StdMutex<HashMap<String, Watched>>,
    woken: Condvar,
    /// How long a job is quiet before the look, and how much of its output is kept as it
    /// comes and held past that ([`olo_armada_pty::job::KEPT_MOST`]): a test's are smaller.
    quiet: StdMutex<(Duration, u64, usize)>,
    started: std::sync::Once,
    /// Its runner gone ([`JobRunner`]'s drop, under `jobs`' lock): the watch ends, and lets
    /// go of the database it holds.
    closed: std::sync::atomic::AtomicBool,
    /// The order of the changes to a job's asking: a spell found asking (its record, its
    /// event and its notice kept, then its waiters woken), an answer, and a job writing
    /// again. Held across those writes, so an answer's "no longer" is never written before
    /// a late "asks" of the spell it answered, and an answer made at `oa job wait`'s word
    /// comes after the notice. Under it the table (`jobs`) and the runner's lock are each
    /// taken for a moment, never across a write, and it is never taken under either: nothing
    /// that starts, ends, cancels or waits for a job waits on it. Who waits on it: an
    /// answer's request (`oa job input`, a person's Enter at a job's terminal), its keys
    /// already written, behind one notice's writes (its record, its event, its asker's
    /// entry: each at most the database's 5 s busy wait); and the watch, behind an answer's
    /// two (its record, its event).
    order: StdMutex<()>,
}

struct Watched {
    sess: Arc<PtySession>,
    /// Its log, whose last lines its asker is told as a spell is found asking.
    log: PathBuf,
    /// The spell last looked at (when its program last wrote, as it was then).
    spell: Option<u64>,
    /// Said to be asking, in that spell.
    asking: bool,
    /// The spell an answer was typed in (Enter pressed at its terminal): asking no longer
    /// in it, whatever a look at it finds.
    answered: Option<u64>,
}

impl Drop for JobRunner {
    /// Its jobs' asking watch ended with it: it holds the database, which closes with the
    /// engine (a daemon has one runner for its life; a test's engine is let go of whole).
    fn drop(&mut self) {
        let jobs = self.asking.jobs.lock().unwrap_or_else(|e| e.into_inner());
        self.asking.closed.store(true, std::sync::atomic::Ordering::Release);
        drop(jobs);
        self.asking.woken.notify_all();
    }
}

/// How an agent's job is run: under the daemon's own program as its init (None: tests', run
/// as it is), with its agent's environment ([`crate::engine::ArmadaEngine::job_env`]).
pub struct AgentsJob {
    pub init: Option<PathBuf>,
    pub env: std::collections::BTreeMap<String, String>,
}

/// The meta key the locks held are kept under (`{name: holder}`), for a daemon started
/// again to keep them for their holders as slots' places are ([`CoordState::reserved`]).
const LOCKS_HELD: &str = "locks_held";

/// Daemon-owned job coordinator + executor.
///
/// (One order of locks everywhere: the runner's (`coord`), then the database's. Each change
/// to the slots or the locks is saved under the runner's lock, so what the database says of
/// them is in the order they were made: two ends at once saved outside it could save out of
/// order, and a start believes what was saved of holders for [`RECLAIM_SECS`].)
pub struct JobRunner {
    db: Arc<Db>,
    state_dir: PathBuf,
    coord: Arc<(StdMutex<CoordState>, Condvar)>,
    push_tx: crate::engine::PushSubs,
    /// The daemon's terminals, whose table of jobs' terminals is this runner's alone.
    ptys: Arc<PtyManager>,
    /// Where a job's terminal's output and end go (the engine's, which sends them to the
    /// channels attached to it alone: [`JobRunner::terminal_events`]).
    events: StdMutex<Option<std::sync::mpsc::Sender<PtyEvent>>>,
    asking: Arc<Asking>,
    /// The daemon's own program, a person's job's init on a terminal ([`OnTerminal`]), for a
    /// job on one a build before this one asked and didn't start ([`Self::take_up`]): set by
    /// the daemon before it takes its jobs up ([`Self::set_terminal_init`]); none in tests.
    terminal_init: StdMutex<Option<PathBuf>>,
    /// Where a test holds an answer typed at a job's terminal, between its write and
    /// [`Self::answered`] (keyed by the job's id).
    #[cfg(test)]
    pub(crate) answer_hold: crate::engine::deliver::AgentHold,
}

impl JobRunner {
    pub(crate) fn new(db: Arc<Db>, state_dir: PathBuf, push_tx: crate::engine::PushSubs, ptys: Arc<PtyManager>) -> Self {
        let left = db.list_unfinished_jobs().unwrap_or_else(|e| {
            tracing::error!("cannot read unfinished jobs: {e}");
            Vec::new()
        });
        let mut state = CoordState {
            active: left.iter().map(|j| j.job_id.clone()).collect(),
            taking_up: !left.is_empty(),
            left,
            push: Some(push_tx.clone()),
            ..CoordState::default()
        };
        // (`build`, sized by the computer till anyone sets it: `oa slot set build N`.)
        state.slots.insert("build".into(), (build_places_here(), Vec::new(), VecDeque::new()));
        // (What was held as the daemon before this one went is kept for its holders a while:
        // a command run under `oa slot exec` goes on across an update, and its `oa` asks for
        // its places again. A running job's are its own again as it is taken up. How long is
        // counted from [`Self::take_up`], once the daemon answers: counted from here, a slow
        // start gave every place back before any holder could ask.)
        let until = Instant::now() + Duration::from_secs(RECLAIM_SECS);
        if let Ok(saved) = db.list_slots() {
            for s in saved {
                for holder in &s.held_by {
                    state.reserved.insert((HoldKind::Slot, s.name.clone(), holder.clone()), until);
                }
                state.slots.insert(s.name, (s.capacity.max(1), s.held_by, VecDeque::new()));
            }
        }
        let locks: HashMap<String, String> = db.get_meta(LOCKS_HELD).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        for (name, holder) in locks {
            state.reserved.insert((HoldKind::Lock, name.clone(), holder.clone()), until);
            state.locks.insert(name, (Some(holder), VecDeque::new()));
        }
        let asking = Arc::new(Asking {
            jobs: StdMutex::new(HashMap::new()),
            woken: Condvar::new(),
            quiet: StdMutex::new((QUIET_BEFORE_LOOK, olo_armada_pty::job::KEPT_MOST, olo_armada_pty::job::HELD_MOST)),
            started: std::sync::Once::new(),
            closed: std::sync::atomic::AtomicBool::new(false),
            order: StdMutex::new(()),
        });
        Self {
            db,
            state_dir,
            coord: Arc::new((StdMutex::new(state), Condvar::new())),
            push_tx,
            ptys,
            events: StdMutex::new(None),
            asking,
            terminal_init: StdMutex::new(None),
            #[cfg(test)]
            answer_hold: Default::default(),
        }
    }

    /// The init of a person's job on a terminal started at [`Self::take_up`] (`init`).
    pub fn set_terminal_init(&self, init: PathBuf) {
        *self.terminal_init.lock().unwrap_or_else(|e| e.into_inner()) = Some(init);
    }

    /// Where each job's terminal's output and end go, from now on.
    pub fn terminal_events(&self, tx: std::sync::mpsc::Sender<PtyEvent>) {
        *self.events.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    /// `told` keeps the notice of a job on a terminal that may be asking, once a quiet
    /// spell, before its waiters are woken; what it returns is given after.
    pub fn on_job_asking(&self, told: JobAsking) {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).told_asking = Some(told);
    }

    /// A test's limits: the quiet before a look, how much is kept as it comes and held past
    /// that.
    pub fn limits_for_tests(&self, quiet: Duration, most: u64, hold: usize) {
        *self.asking.quiet.lock().unwrap_or_else(|e| e.into_inner()) = (quiet, most, hold);
    }

    /// An answer typed at job `job_id`'s terminal (Enter pressed there: its asker's `oa job
    /// input`, a person's keys): it asks no longer, now, not once it next writes. `spell` is
    /// the quiet spell its terminal was in before the answer was written
    /// ([`Self::spell_of`]): that one is not called asking again, and its next output starts
    /// the next. (Its program, with echo off or slow to write, was still said to be asking:
    /// `oa job wait` answered at once that it asked, and an agent's loop of waiting and
    /// answering answered twice. And the spell read once the answer was written was the
    /// answer's echo's, or its program's next question's, written at once: that question
    /// was never called asking, and `oa job wait` waited out its time on it.) Its asking
    /// ends only where the spell asking is the one it answered: marked after its program's
    /// next question was found asking, it ended that question's asking, and a spell is
    /// looked at once, so that question was never said to ask again. In
    /// [`Asking::order`], after any notice under way.
    pub fn answered(&self, job_id: &str, spell: Option<u64>) {
        #[cfg(test)]
        self.answer_hold.here(&(job_id.to_owned(), String::new()));
        let order = self.asking.order.lock().unwrap_or_else(|e| e.into_inner());
        let mut jobs = self.asking.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = jobs.get_mut(job_id) else { return };
        w.answered = spell;
        let was = w.asking && w.spell == spell;
        if was {
            w.asking = false;
        }
        drop(jobs);
        if was {
            no_longer_asking(&self.db, &self.coord, &self.push_tx, job_id, true);
        }
        drop(order);
    }

    /// The quiet spell job `job_id`'s terminal is in (when its program last wrote), while
    /// it is watched: taken before an answer is written, for [`Self::answered`].
    pub fn spell_of(&self, job_id: &str) -> Option<u64> {
        let jobs = self.asking.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.get(job_id)?.sess.job.as_ref().map(|term| term.quiet_since().0)
    }

    /// Job `job_id`'s terminal, while it runs.
    pub fn terminal(&self, job_id: &str) -> Option<Arc<PtySession>> {
        self.ptys.job_get(job_id).filter(|s| s.is_alive())
    }

    /// The update holds starts and ends while it writes the plan.
    pub fn agent_children(&self) -> AgentChildren {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).agent_children.clone()
    }

    /// Restore whose processes these are before any inherited socket
    /// answers. The plan and the saved job must agree about our child.
    /// Keep a mismatched entry until take_up can report the update end.
    pub fn adopt_agent_children(&self, mut handed: AgentChildren) {
        let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
        let CoordState { left, agents_jobs, agent_children, .. } = &mut *st;
        for job in left {
            let Some(by) = job.requested_by.as_ref().filter(|by| !by.starts_with('@')) else { continue };
            if job.tty || job.status != JobStatus::Running {
                continue;
            }
            let Some((pid, at)) = handed.remove(&job.job_id) else { continue };
            if job.pid.zip(job.pid_started) == Some((pid, at)) && own_child(pid, at) {
                agents_jobs.insert(pid, (job.tree_id.clone(), by.clone()));
            }
            agent_children.insert(job.job_id.clone(), (pid, at));
        }
    }

    /// What the daemon before this one left, taken up once this one answers (`run_daemon`,
    /// after its socket is bound): the jobs it ran or queued ([`Self::take_up_jobs`]), and
    /// what was held as it went, kept for its holders [`RECLAIM_SECS`] from now, then given
    /// back (at once where its holder's process has gone, or its holder is a job that had
    /// ended). The engine's [`Self::on_job_end`] is set first, so a job found ended is told.
    pub fn take_up(&self) {
        let until = Instant::now() + Duration::from_secs(RECLAIM_SECS);
        let left = {
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            for at in st.reserved.values_mut() {
                *at = until;
            }
            std::mem::take(&mut st.left)
        };
        let taken = self.take_up_jobs(left);
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).taking_up = false;
        self.coord.1.notify_all();
        self.take_up_children(&taken);
        self.give_back_unclaimed(until);
    }

    /// `make` makes an agent's job's init and environment from its record, for one a build
    /// before this one asked and didn't start ([`Self::take_up`]).
    pub fn on_agents_job(&self, make: AgentsJobMaker) {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).agents_job = Some(make);
    }

    /// The jobs held for the daemon's update in place, from before its people's socket stops
    /// till its exec ([`UpdateHold`]): no job's step begins meanwhile, so each job's record
    /// says where its process is when the exec comes. A job asked meanwhile is answered and
    /// saved, still to start, and the next build starts it; one whose process ends meanwhile
    /// is left as it is, not waited for (the next build waits for it, or the update saves
    /// its end: [`UpdateHold::last_look`]). The steps under way are the caller's to wait for
    /// ([`UpdateHold::under_way`]); `wake` is called as the last ends.
    pub fn hold_for_update(&self, wake: Arc<dyn Fn() + Send + Sync>) -> UpdateHold {
        {
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            st.held_for_update = true;
            st.steps_done = Some(wake);
        }
        UpdateHold { coord: self.coord.clone(), db: self.db.clone(), push_tx: self.push_tx.clone(), named: Default::default() }
    }

    /// The processes the build before this one named for this one to wait for
    /// ([`UpdateHold::hand_over_children`]) that nothing here waits for already (a job taken up
    /// does): each still this process's child, by its number and its start, waited for on a
    /// thread, [`CHILDREN_LEFT_WITHIN`] at most, so none is left a zombie. Only these: never a
    /// wait for any child, which would take one from under what waits for it.
    fn take_up_children(&self, taken: &HashSet<libc::pid_t>) {
        let Ok(Some(saved)) = self.db.get_meta(CHILDREN_LEFT) else { return };
        let _ = self.db.set_meta(CHILDREN_LEFT, None);
        let left: Vec<(libc::pid_t, u64)> = serde_json::from_str(&saved).unwrap_or_default();
        let ours: Vec<(libc::pid_t, OwnedFd)> = left.into_iter().filter(|(pid, at)| !taken.contains(pid) && own_child(*pid, *at)).filter_map(|(pid, at)| pidfd_of(pid, at).map(|fd| (pid, fd))).collect();
        if ours.is_empty() {
            return;
        }
        let waiting = std::thread::Builder::new().name("armadad-left".into()).spawn(move || {
            let by = Instant::now() + CHILDREN_LEFT_WITHIN;
            for (pid, pidfd) in ours {
                if wait_pidfd_within(&pidfd, by.saturating_duration_since(Instant::now())) {
                    let _ = wait_pid(pid);
                } else {
                    tracing::warn!(pid, "a process the daemon before this one left hadn't ended within {} s: not waited for", CHILDREN_LEFT_WITHIN.as_secs());
                }
            }
        });
        if waiting.is_err() {
            tracing::warn!("the processes the daemon before this one left have no thread to wait for them");
        }
    }

    /// A test's hold of job `name`'s thread at `point` ([`hold_here`]).
    #[cfg(test)]
    pub(crate) fn hold_at(&self, name: &str, point: Point) {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).holds.insert((name.to_owned(), point), (false, false));
    }

    /// Whether job `name`'s thread came to `point` within `secs`.
    #[cfg(test)]
    pub(crate) fn reached(&self, name: &str, point: Point, secs: u64) -> bool {
        let (mu, cv) = &*self.coord;
        let end = Instant::now() + Duration::from_secs(secs);
        let key = (name.to_owned(), point);
        let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
        while !st.holds.get(&key).is_some_and(|(reached, _)| *reached) {
            let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { return false };
            st = cv.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }

    /// Job `name`'s thread, held at `point`, let go.
    #[cfg(test)]
    pub(crate) fn let_go(&self, name: &str, point: Point) {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).holds.insert((name.to_owned(), point), (true, true));
        self.coord.1.notify_all();
    }

    /// Every thread a test holds at a point let go, and any that comes to one of those
    /// points after passes: what a failing test leaves held.
    #[cfg(test)]
    pub(crate) fn let_go_all(&self) {
        for held in self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).holds.values_mut() {
            *held = (true, true);
        }
        self.coord.1.notify_all();
    }

    /// `told` is told of each job's end, once, after its record is saved (on the job's thread).
    pub fn on_job_end(&self, told: JobEnd) {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).told = Some(told);
    }

    /// Slot `name` given `capacity` places (at least 1), made where there was none, and saved
    /// under the runner's lock. Made smaller than what is held, its holders keep their places
    /// and nobody new enters till fewer hold; one waiting for more places than it now has is
    /// woken, refused in words and taken off the queue. What it had before (none, where it was
    /// made), read under the same lock, and what it is now.
    pub fn configure_slot(&self, name: &str, capacity: u32) -> (Option<u32>, SlotInfo) {
        let cap = capacity.max(1);
        let (lock, cv) = &*self.coord;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        let from = st.slots.get(name).map(|(cap, _, _)| *cap);
        let entry = st.slots.entry(name.to_owned()).or_insert_with(|| (cap, Vec::new(), VecDeque::new()));
        entry.0 = cap;
        let info = slot_info(name, entry);
        // (Saved even where it is what it was: `build`'s first size is the computer's, kept
        // in memory alone till someone sets it, and set, it stays.)
        let _ = self.db.save_slot(&info);
        if from != Some(cap) {
            slots_changed(&st);
            cv.notify_all();
        }
        (from, info)
    }

    pub fn list_slots(&self) -> Vec<SlotInfo> {
        let (lock, cv) = &*self.coord;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if free_askers_gone(&mut st, &self.db) {
            cv.notify_all();
        }
        let mut out: Vec<SlotInfo> =
            st.slots.iter().map(|(name, (cap, held, q))| SlotInfo { name: name.clone(), capacity: *cap, held_by: held.clone(), queued: q.iter().cloned().collect(), holders: Vec::new(), waiting: Vec::new() }).collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// What each hold's client said it runs, and since when, by its holder (`WHO:PID`).
    pub fn holds_said(&self) -> HashMap<String, HoldSaidOf> {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).hold_said.clone()
    }

    /// Acquire a counted slot for an external caller (`oa slot exec NAME -- CMD`),
    /// blocking up to `timeout_secs` (0 = wait up to 3600s). `asker`: the process that asked
    /// (its pidfd), where known: once it has ended it is taken off the queue, or what it held
    /// is given back.
    pub fn acquire_external_slot(&self, slot_name: &str, holder: &str, timeout_secs: u64, asker: Option<Arc<OwnedFd>>) -> Result<(), String> {
        self.acquire_slot_for(slot_name, holder, timeout_secs, asker, None)
    }

    pub(crate) fn acquire_slot_for(&self, slot_name: &str, holder: &str, timeout_secs: u64, asker: Option<Arc<OwnedFd>>, owner: Option<&crate::db::StoredAgent>) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(if timeout_secs == 0 { 3600 } else { timeout_secs.min(86400) });
        let (mu, cv) = &*self.coord;
        let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
        let key = (slot_name.to_owned(), holder.to_owned());
        if st.slot_agents.contains_key(&key) || owner.is_some() && st.slots.get(slot_name)
            .is_some_and(|(_, held, q)| held.iter().chain(q).any(|id| id == holder))
        {
            return Err("Another request already uses this holder name.".into());
        }
        if let Some(agent) = owner {
            if self.db.account_blocked(agent) { return Err("Account Pool has paused this agent.".into()) }
            let m = &agent.manifest;
            st.slot_agents.insert(key.clone(), (m.tree_id.clone(), m.handle.clone(), agent.agent_id.clone()));
        }
        st.slots.entry(slot_name.to_owned()).or_insert_with(|| (4, Vec::new(), VecDeque::new())).2.push_back(holder.to_owned());
        if let Some(asker) = asker {
            st.askers.insert((slot_name.to_owned(), holder.to_owned()), asker);
        }
        loop {
            if free_askers_gone(&mut st, &self.db) {
                cv.notify_all();
            }
            if !st.slots.get(slot_name).is_some_and(|(_, _, q)| q.iter().any(|h| h == holder)) {
                return Err(format!("the process that asked for slot `{slot_name}` has ended"));
            }
            let can_take = st.slots.get(slot_name).is_some_and(|(cap, held, q)| (held.len() as u32) < *cap && q.front().map(String::as_str) == Some(holder));
            if can_take {
                let entry = st.slots.get_mut(slot_name).unwrap();
                entry.2.pop_front();
                entry.1.push(holder.to_owned());
                let _ = self.db.save_slot(&slot_info(slot_name, entry));
                slots_changed(&st);
                return Ok(());
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                if let Some((_, _, q)) = st.slots.get_mut(slot_name) {
                    q.retain(|id| id != holder);
                }
                st.askers.remove(&key);
                st.slot_agents.remove(&key);
                cv.notify_all();
                return Err(format!("timed out waiting for slot `{slot_name}`"));
            };
            let (guard, _) = cv.wait_timeout(st, rem.min(Duration::from_millis(250))).unwrap_or_else(|e| e.into_inner());
            st = guard;
        }
    }

    /// Release a slot acquired via [`Self::acquire_external_slot`].
    pub fn release_external_slot(&self, slot_name: &str, holder: &str) {
        release_slot(&self.coord, &self.db, slot_name, holder);
    }

    /// The agent (tree, handle) whose job's process, the one the daemon started, is `pid`.
    pub fn agents_job(&self, pid: libc::pid_t) -> Option<(String, String)> {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).agents_jobs.get(&pid).cloned()
    }

    pub(crate) fn release_agent_slot(&self, slot: &str, holder: &str, agent: &crate::db::StoredAgent) -> bool {
        release_slot_for(&self.coord, &self.db, slot, holder, Some(&agent.agent_id))
    }

    // An ended record can still own a place or a named lock. Wait for
    // the runner to release both, then verify the same owner's jobs.
    pub(crate) fn stop_account_work(&self, tree: &str, handle: &str, agent_id: &str) -> bool {
        let owned = || self.db.get_agent(tree, handle).is_ok_and(|a| a.agent_id == agent_id && self.db.account_blocked(&a));
        if !owned() { return false }
        let Ok(jobs) = self.db.account_jobs(tree, handle) else { return false };
        let mut ending = Vec::new();
        let mut verified = true;
        for job in &jobs {
            let active = self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).active.contains(&job.job_id);
            if !active && !matches!(job.status, JobStatus::Running | JobStatus::Queued) { continue }
            if !owned() || job.tree_id != tree || job.requested_by.as_deref() != Some(handle) { return false }
            if self.cancel_by(&job.job_id, None).is_err() {
                verified = false;
            } else {
                ending.push(&job.job_id);
            }
        }
        for id in ending {
            verified &= self.wait_job(id, 10).is_ok_and(|ended| ended.end_unknown.is_none()
                && ended.requested_by.as_deref() == Some(handle) && ended.tree_id == tree);
        }
        if !verified || !owned() { return false }
        let Ok(jobs) = self.db.account_jobs(tree, handle) else { return false };
        // A command using oa slot or oa lock is held by its verified
        // socket owner. Its connection can close after the PTY exits.
        let prefix = format!("{tree}/{handle}:");
        let claimed = |id: &String| id.starts_with(&prefix);
        let occupied = |st: &CoordState| {
            st.slot_agents.values().any(|(project, owner, _)| project == tree && owner == handle)
                || st.slots.values().any(|(_, held, q)| held.iter().chain(q).any(claimed))
                || st.locks.values().any(|(held, q)| held.iter().chain(q).any(claimed))
                || st.hold_said.keys().any(claimed)
        };
        let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
        if free_askers_gone(&mut st, &self.db) { self.coord.1.notify_all(); }
        // Without a pidfd only an explicit release can settle the claim.
        if st.slot_agents.iter().any(|(key, (project, owner, id))|
            project == tree && owner == handle && (id != agent_id || !st.askers.contains_key(key))) {
            return false;
        }
        let (mut st, _) = self.coord.1.wait_timeout_while(st, Duration::from_secs(10), |s| occupied(s)).unwrap_or_else(|e| e.into_inner());
        if free_askers_gone(&mut st, &self.db) { self.coord.1.notify_all(); }
        !occupied(&st) && jobs.iter().all(|job| {
            let id = &job.job_id;
            job.tree_id == tree && job.end_unknown.is_none() && !matches!(job.status, JobStatus::Running | JobStatus::Queued)
                && !st.active.contains(id) && !st.running_pgids.contains_key(id) && !st.watched.contains(id)
                && !st.slots.values().any(|(_, held, queue)| held.contains(id) || queue.contains(id))
                && !st.locks.values().any(|(owner, queue)| owner.as_ref() == Some(id) || queue.contains(id))
        })
    }

    /// Cancel a queued OR actively running job, terminating its process group. One that isn't
    /// this runner's to end (ended, or not its own: [`CoordState::watched`]) is left as it is,
    /// nothing kept of the ask.
    pub fn cancel(&self, job_id: &str) {
        let _ = self.cancel_by(job_id, None);
    }

    /// A cancel by `by` (an agent's handle, or `@NAME`), where named: said in the job's
    /// record. Refused in words for a job of a daemon before this one that runs on, not this
    /// one's to end.
    pub fn cancel_by(&self, job_id: &str, by: Option<&str>) -> Result<(), String> {
        let (lock, cv) = &*self.coord;
        let pgid = {
            let st = lock.lock().unwrap_or_else(|e| e.into_inner());
            // Signal under the lock so take_up cannot overtake this request.
            #[cfg(test)]
            if let Some(arrived) = &st.cancel_arrived {
                let _ = arrived.send(());
            }
            let mut st = cv.wait_while(st, |s| s.taking_up && s.active.contains(job_id)).unwrap_or_else(|e| e.into_inner());
            if st.watched.contains(job_id) {
                return Err(format!(
                    "job `{job_id}` was started by the daemon before this one, which was stopped or crashed, and runs on: it isn't this daemon's to end (its process is no child of it). Its places and lock are its own till it ends, and its end is told"
                ));
            }
            if !st.active.contains(job_id) {
                return Ok(());
            }
            if let Some(by) = by {
                st.cancelled_by.insert(job_id.to_owned(), by.to_owned());
            }
            st.cancelled.insert(job_id.to_owned());
            #[cfg(test)]
            let st = hold_held(&self.coord, st, job_id, Point::Cancelling);
            // (Saved as it is asked: one whose process ends under the daemon's next build is
            // cancelled there too, and one still to start isn't started. Kept in its record
            // only while that says it waits or runs, in one statement of the database's
            // (`Db::ask_cancel`): a job's end is saved with no lock of the runner's held, and
            // one saved as this is asked stands. Under the runner's lock, as its own saves as
            // it runs are (`save_with`), which keep the cancel too.)
            let _ = self.db.ask_cancel(job_id, st.cancelled_by.get(job_id).map(String::as_str));
            st.running_pgids.get(job_id).copied()
        };
        if let Some(pgid) = pgid {
            end_group(&self.coord, job_id, pgid);
        }
        cv.notify_all();
        Ok(())
    }

    /// Block until `job_id` reaches a terminal state (`Succeeded`/`Failed`/`Cancelled`) or `timeout_secs` elapses.
    pub fn wait_job(&self, job_id: &str, timeout_secs: u64) -> Result<JobRecord, String> {
        let deadline = Instant::now() + Duration::from_secs(if timeout_secs == 0 { 1800 } else { timeout_secs.min(86400) });
        let (mu, cv) = &*self.coord;
        loop {
            // (Ended when its record says so, unless it is one of this runner's still
            // ending: its lock, its slot and its `JobFinished` come after the record.)
            let ending = mu.lock().unwrap_or_else(|e| e.into_inner()).active.contains(job_id);
            if !ending {
                // (Not this runner's: ended, unknown, or one it never ran, whose end no one
                // here will see (the daemon was started again while it ran). Looked at
                // again and again, it held a core till the wait's end.)
                let rec = self.db.get_job(job_id).map_err(|e| e.to_string())?.ok_or_else(|| no_job(job_id))?;
                if matches!(rec.status, JobStatus::Succeeded | JobStatus::Failed | JobStatus::Cancelled) {
                    return Ok(rec);
                }
                let log = match rec.output_path.as_deref() {
                    Some(_) if rec.tty => format!(" (its log: oa job log {job_id})"),
                    Some(p) => format!(" (its log: {p})"),
                    None => String::new(),
                };
                return Err(format!("job `{job_id}` ran under the daemon before this one, which was started again meanwhile: how it ended isn't known{log}"));
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return self.db.get_job(job_id).map_err(|e| e.to_string())?.ok_or_else(|| no_job(job_id));
            };
            let st = mu.lock().unwrap_or_else(|e| e.into_inner());
            if !st.active.contains(job_id) {
                continue;
            }
            // (One that may be waiting at its terminal for an answer is said to be, at once:
            // waited through, an agent's wait for it ended only with its time.)
            // (Said as the runner's word says, which its record is saved before:
            // `said_asking`.)
            if st.asking.contains(job_id) {
                drop(st);
                let mut rec = self.db.get_job(job_id).map_err(|e| e.to_string())?.ok_or_else(|| no_job(job_id))?;
                rec.asking = rec.status == JobStatus::Running;
                return Ok(rec);
            }
            // (Woken as any job of this runner's ends, or may be asking.)
            let _ = cv.wait_timeout(st, rem);
        }
    }

    /// Resolve a safe job log path strictly inside `$STATE_DIR/jobs/` (never arbitrary host files!).
    fn safe_log_path(&self, job_id: &str, requested_output_path: Option<&str>, log_dir: Option<&Path>) -> Result<PathBuf, String> {
        let jobs_dir = log_dir.map_or_else(|| self.state_dir.join("jobs"), Path::to_path_buf);
        std::fs::create_dir_all(&jobs_dir).map_err(|e| format!("create jobs dir: {e}"))?;
        if let Some(req) = requested_output_path.filter(|s| !s.trim().is_empty()) {
            let p = Path::new(req);
            // Only allow a bare filename inside `$STATE_DIR/jobs/` or a path explicitly inside `$STATE_DIR/jobs/`.
            if p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                return Err("job output_path cannot contain `..` traversal".into());
            }
            if p.is_absolute() {
                if !p.starts_with(&jobs_dir) {
                    return Err(format!("job output_path must stay inside `{}`", jobs_dir.display()));
                }
                return Ok(p.to_path_buf());
            }
            return Ok(jobs_dir.join(p));
        }
        Ok(jobs_dir.join(format!("{job_id}.log")))
    }

    /// Enqueue and run a command asynchronously under `olo-armadad`, respecting
    /// optional `lock_name` (exclusive), `slot_name` (counted concurrency),
    /// and live log streaming to disk.
    /// An agent's job (`agents`) runs as its run does, under the daemon's init and with its
    /// agent's environment, its log in the agent's own folder (`log_dir`).
    #[allow(clippy::too_many_arguments)]
    pub fn submit(
        &self,
        tree_id: String,
        requested_by: Option<String>,
        name: String,
        command: Vec<String>,
        cwd: String,
        lock_name: Option<String>,
        slot_name: Option<String>,
        output_path: Option<String>,
        retry_on_capacity: bool,
        agents: Option<AgentsJob>,
        log_dir: Option<PathBuf>,
        quiet: bool,
        on_terminal: Option<OnTerminal>,
    ) -> Result<JobRecord, String> {
        self.submit_job(tree_id, requested_by, name, command, cwd, lock_name, slot_name, output_path, retry_on_capacity, agents, log_dir, quiet, None, on_terminal)
    }

    /// [`Self::submit`], of a job run again: `rerun`, who ran it again (`@NAME`) and the
    /// job it runs again, on its record (`rerun_by`, `rerun_of`).
    #[allow(clippy::too_many_arguments)]
    pub fn submit_job(
        &self,
        tree_id: String,
        requested_by: Option<String>,
        name: String,
        command: Vec<String>,
        cwd: String,
        lock_name: Option<String>,
        slot_name: Option<String>,
        output_path: Option<String>,
        retry_on_capacity: bool,
        agents: Option<AgentsJob>,
        log_dir: Option<PathBuf>,
        quiet: bool,
        rerun: Option<(String, String)>,
        on_terminal: Option<OnTerminal>,
    ) -> Result<JobRecord, String> {
        if command.is_empty() {
            return Err("job command cannot be empty".into());
        }
        let job_id = new_id();
        let log_path = self.safe_log_path(&job_id, output_path.as_deref(), log_dir.as_deref())?;
        let rec = JobRecord {
            job_id: job_id.clone(),
            tree_id: tree_id.clone(),
            requested_by,
            name,
            command,
            cwd,
            lock_name,
            slot_name,
            status: JobStatus::Queued,
            exit_code: None,
            output_path: Some(log_path.to_string_lossy().to_string()),
            summary: None,
            retry_on_capacity,
            retries: 0,
            created_at: now_ms(),
            started_at: None,
            finished_at: None,
            signal: None,
            start_error: None,
            cancelled_by: None,
            quiet,
            pid: None,
            pid_started: None,
            end_unknown: None,
            rerun_by: rerun.as_ref().map(|(by, _)| by.clone()),
            rerun_of: rerun.map(|(_, of)| of),
            cancel_asked: false,
            tty: on_terminal.is_some(),
            asking: false,
            archived_at: None,
            archived_by: None,
        };
        // (An agent's job saved only while the agent is: one asked as its agent was pruned
        // either is there when the prune reads its jobs, which refuses it, or finds the agent
        // gone and isn't run, in its sandbox, logging into a folder made again.)
        match (&agents, rec.requested_by.as_deref()) {
            (Some(_), Some(handle)) => {
                // A stop that sees the saved job must also see it in
                // the runner before trying to cancel it.
                let mut state = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
                if !self.db.insert_agents_job(&rec, handle).map_err(|e| format!("job `{}` wasn’t saved: {e}", rec.name))? {
                    return Err(format!("`{handle}` is gone: its record was removed as it asked for job `{}`", rec.name));
                }
                state.active.insert(job_id.clone());
            }
            _ => {
                let _ = self.db.save_job(&rec);
                self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).active.insert(job_id.clone());
            }
        }

        self.run(rec.clone(), agents, on_terminal).map_err(|e| {
            self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).active.remove(&job_id);
            self.coord.1.notify_all();
            e.to_string()
        })?;

        Ok(rec)
    }

    /// Job `job`, saved and on the runner's list, run on a thread of its own: its lock and its
    /// slot waited for in turn; then its start, each try's end and its own end each a step
    /// ([`Step`]), and its process held at a gate till its number is saved ([`Gate`]; on a
    /// terminal, [`on_a_terminal`]'s). Whenever the daemon's update executes its next build,
    /// or the daemon ends, the record says where the job's process is: still to start (none
    /// of it run), running as the daemon's child (waited for by the next build, its own code
    /// told), or ended and saved. `on_terminal`: on a terminal the daemon keeps
    /// (ARMADA-HOST-8 B-2); none, writing its log itself, as before.
    fn run(&self, job: JobRecord, agents: Option<AgentsJob>, on_terminal: Option<OnTerminal>) -> std::io::Result<()> {
        let (db, coord, push_tx) = (self.db.clone(), self.coord.clone(), self.push_tx.clone());
        let mut job = job;
        let terminals = on_terminal.map(|term| (term, self.ptys.clone(), self.events.lock().unwrap_or_else(|e| e.into_inner()).clone(), self.asking.clone()));
        let forker = (terminals.is_none() && agents.as_ref().is_some_and(|a| a.init.is_some())).then(|| self.ptys.clone());
        if terminals.is_some() {
            self.watch_asking();
        }
        std::thread::Builder::new().name(format!("job-{}", &job.job_id[..8.min(job.job_id.len())])).spawn(move || {
            let log_path = PathBuf::from(job.output_path.clone().unwrap_or_default());
            // Acquire optional exclusive lock & counted resource slot in deterministic order.
            if let Some(ref lk) = job.lock_name
                && !acquire_lock(&coord, &db, lk, &job.job_id)
            {
                mark_cancelled(&coord, &db, &push_tx, &mut job);
                return;
            }
            if let Some(ref sl) = job.slot_name {
                if !acquire_slot(&coord, &db, &job.tree_id, sl, &job.job_id) {
                    if let Some(ref lk) = job.lock_name {
                        release_lock(&coord, &db, lk, &job.job_id);
                    }
                    mark_cancelled(&coord, &db, &push_tx, &mut job);
                    return;
                }
                emit_event(
                    &db,
                    &push_tx,
                    &job.tree_id,
                    job.requested_by.as_deref(),
                    EventKind::SlotAcquired,
                    format!("slot `{sl}` acquired by job `{}`", job.name),
                    serde_json::json!({"slot": sl, "job_id": job.job_id}),
                );
            }

            // (Its start a step, from its record said running till its process's number is
            // saved: an update's exec between them left a job running with no process the
            // next build could wait for, and its process nobody's.)
            let mut step = Step::begin(&coord, &job.job_id, StepKind::Start);
            job.status = JobStatus::Running;
            job.started_at = Some(now_ms());
            save_running(&coord, &db, &mut job);
            emit_event(&db, &push_tx, &job.tree_id, job.requested_by.as_deref(), EventKind::JobStarted, format!("job `{}` started (log: {})", job.name, log_path.display()), serde_json::to_value(&job).unwrap_or_default());

            // (Counted from its tries before, where a build before this one started it.)
            let mut attempts = job.retries;
            // (The signal that ended it, where one did.)
            let mut signal = None;
            let (code, cancelled_flag) = loop {
                if coord.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled.contains(&job.job_id) {
                    break (-1, true);
                }
                attempts += 1;
                let log_file = match open_log(&log_path, attempts == 1) {
                    Ok(f) => f,
                    Err(e) => {
                        write_log(&log_path, &format!("cannot open job log: {e}\n"));
                        break (-1, false);
                    }
                };
                // (Its process, by number and start, saved before it runs anything of its own:
                // a daemon updated while it runs waits for it again, as `take_up_jobs` does.
                // Saved, and its gate opened, under the runner's lock, and not where the update
                // went on without its start: its record is still to start then, and the next
                // build starts it.)
                let save = saver(&coord, &db, &job, forker.is_some());
                // (On a terminal the daemon keeps, its output kept by the terminal's reader;
                // else written to its log by itself, as before B-2.)
                let (spawned, made) = match &terminals {
                    Some((term, ptys, events, asking)) => on_a_terminal(ptys, asking, &job, log_file, agents.as_ref(), term, events.clone(), save),
                    None => {
                        let err_file = match log_file.try_clone() {
                            Ok(f) => f,
                            Err(e) => {
                                write_log(&log_path, &format!("clone log fd failed: {e}\n"));
                                break (-1, false);
                            }
                        };
                        let mut cmd = job_command(&job.command, &job.cwd, agents.as_ref());
                        cmd.stdout(Stdio::from(log_file)).stderr(Stdio::from(err_file));
                        let (spawned, made) = Gate::start(cmd, forker.as_deref(), save);
                        // (Waited for by its number, below: the `Child` waits for nothing.)
                        (spawned.map(|child| Started::Child(child.id() as libc::pid_t)), made)
                    }
                };
                match spawned {
                    Ok(started) => {
                        let pid = started.pid();
                        job.pid = Some(pid);
                        job.pid_started = made.and_then(|(_, at)| at).flatten();
                        // (Cancelled between the look above and now, while its process
                        // was being started: `cancel` found no process to end, so it is
                        // ended here. Left to run, a job cancelled as it started ran to
                        // its own end and was only then called cancelled.)
                        // (Whose, where it is an agent's: a person's is "@NAME".)
                        let agents_handle = agents.as_ref().and(job.requested_by.clone().filter(|by| !by.starts_with('@')));
                        let cancelled_meanwhile = {
                            let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
                            st.running_pgids.insert(job.job_id.clone(), pid);
                            if let Some(handle) = agents_handle {
                                st.agents_jobs.insert(pid, (job.tree_id.clone(), handle));
                            }
                            st.cancelled.contains(&job.job_id)
                        };
                        // (Started: the step ends with its process running as the daemon's.)
                        drop(step);
                        if cancelled_meanwhile {
                            end_group(&coord, &job.job_id, pid);
                        }
                        // (Its end, read without waiting for it: an update that comes now
                        // leaves it for the next build to wait for, with its own code.)
                        let (exit_code, sig) = match started {
                            Started::Child(pid) => olo_armada_pty::ended_unwaited(pid, true).unwrap_or((-1, None)),
                            // (As a child's: its terminal's reader leaves its process to this
                            // thread. Then its terminal read to its end, what its ceiling held
                            // written: its log is whole as its end is told.)
                            Started::Terminal(sess) => {
                                let end = olo_armada_pty::ended_unwaited(pid, true).unwrap_or((-1, None));
                                sess.wait_end();
                                if let Some((_, ptys, _, asking)) = &terminals {
                                    no_longer_watched(asking, &coord, &job.job_id);
                                    ptys.job_remove(&job.job_id, &sess.pty_id);
                                }
                                end
                            }
                        };
                        #[cfg(test)]
                        hold_here(&coord, &job.name, Point::Ended);
                        step = Step::begin(&coord, &job.job_id, StepKind::End(pid));
                        // (Its end saved by the update while it held the steps, and the update
                        // not made: nothing of it is left to do.)
                        if coord.0.lock().unwrap_or_else(|e| e.into_inner()).swept.remove(&job.job_id) {
                            return;
                        }
                        signal = sig;
                        {
                            let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
                            st.running_pgids.remove(&job.job_id);
                            st.agents_jobs.remove(&pid);
                            st.agent_children.remove(&job.job_id);
                        }
                        let was_cancelled = coord.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled.contains(&job.job_id);
                        if was_cancelled {
                            break (exit_code, true);
                        }
                        if exit_code != 0 && job.retry_on_capacity && attempts < 3 {
                            let tail_text = read_file_tail(&log_path, 4096);
                            let lower = tail_text.to_ascii_lowercase();
                            let is_capacity = lower.contains("503 service unavailable")
                                || lower.contains("overloaded_error")
                                || lower.contains("no capacity available for model")
                                || lower.contains("capacity_exhausted");
                            let is_content_filter = lower.contains("content_filter") || lower.contains("blocked by safety");
                            if is_capacity && !is_content_filter {
                                job.retries = attempts;
                                // (No process of it till its next try: where the daemon goes
                                // meanwhile, its record is still to start, and the next build
                                // starts it, its tries counted on. Its 2 s wait is in no step:
                                // an update waits for none of it.)
                                job.pid = None;
                                job.pid_started = None;
                                save_running(&coord, &db, &mut job);
                                let _ = wait_pid(pid);
                                drop(step);
                                #[cfg(test)]
                                hold_here(&coord, &job.name, Point::Retrying);
                                std::thread::sleep(Duration::from_secs(2));
                                step = Step::begin(&coord, &job.job_id, StepKind::Start);
                                continue;
                            }
                        }
                        break (exit_code, false);
                    }
                    Err(e) => {
                        // (Its start one the update went on without: its process ended at its
                        // gate, and its record, still to start, is left for the next build.
                        // Started again here where the update was let go instead. Known by
                        // what its opener found, which left the gate shut: looked at again
                        // here, an update let go between the two had cleared the mark, and the
                        // job failed "spawn error: Operation canceled".)
                        if made.as_ref().is_some_and(|(_, saved)| saved.is_none()) {
                            #[cfg(test)]
                            hold_here(&coord, &job.name, Point::LeftAtGate);
                            let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
                            while st.held_for_update {
                                st = coord.1.wait(st).unwrap_or_else(|e| e.into_inner());
                            }
                            st.steps.insert(job.job_id.clone(), StepKind::Start);
                            attempts -= 1;
                            continue;
                        }
                        // (Made, its number saved, and its program not run: no process of it.)
                        if made.is_some_and(|(_, saved)| saved.is_some()) {
                            job.pid = None;
                            job.pid_started = None;
                        }
                        write_log(&log_path, &format!("spawn error: {e}\n"));
                        job.start_error = Some(start_failed(&job, &e));
                        break (-1, false);
                    }
                }
            };

            // (No exit code where it never ran.)
            let code = (job.start_error.is_none() || code != -1).then_some(code);
            let given = finish(&coord, &db, &push_tx, &mut job, &log_path, code, signal, cancelled_flag);
            // (Its process waited for once how it ended is saved: an update's exec before then
            // leaves it to the next build, which waits for it.)
            if let StepKind::End(pid) = step.kind() {
                let _ = wait_pid(pid);
            }
            drop(step);
            if let Some(give) = given {
                give();
            }
        })?;
        Ok(())
    }

    /// The thread that watches the jobs on a terminal for a quiet spell, started with the
    /// first: asleep while none is due a look, woken by the next one due, by a job's output
    /// after a look, and by a job started. Each spell is looked at once
    /// ([`PtySession::waits_at_its_terminal`]), its last lines read as it is looked at; a
    /// job found asking is said to be (its record, an event and its asker's notice, then its
    /// waiters woken: [`said_asking`]), and no longer as it writes again, each in
    /// [`Asking::order`].
    fn watch_asking(&self) {
        let asking = self.asking.clone();
        let (db, coord, push_tx) = (self.db.clone(), self.coord.clone(), self.push_tx.clone());
        self.asking.started.call_once(move || {
            let _ = std::thread::Builder::new().name("jobs-asking".into()).spawn(move || {
                let mut jobs = asking.jobs.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if asking.closed.load(std::sync::atomic::Ordering::Acquire) {
                        return;
                    }
                    let quiet = asking.quiet.lock().unwrap_or_else(|e| e.into_inner()).0.as_nanos() as u64;
                    let now = olo_armada_pty::pty::monotonic_ns();
                    let (mut due, mut look, mut wrote) = (None::<u64>, Vec::new(), Vec::new());
                    for (id, w) in jobs.iter_mut() {
                        let Some(term) = &w.sess.job else { continue };
                        let (since, looked) = term.quiet_since();
                        if w.asking && w.spell != Some(since) {
                            w.asking = false;
                            wrote.push(id.clone());
                        }
                        if looked && w.spell == Some(since) {
                            continue;
                        }
                        let at = since.saturating_add(quiet);
                        if now >= at {
                            look.push((id.clone(), w.sess.clone(), w.log.clone(), since));
                        } else {
                            due = Some(due.map_or(at, |d| d.min(at)));
                        }
                    }
                    if !look.is_empty() || !wrote.is_empty() {
                        drop(jobs);
                        if !wrote.is_empty() {
                            let order = asking.order.lock().unwrap_or_else(|e| e.into_inner());
                            for id in wrote {
                                no_longer_asking(&db, &coord, &push_tx, &id, false);
                            }
                            drop(order);
                        }
                        let mut found = Vec::new();
                        for (id, sess, log, since) in look {
                            let Some(term) = &sess.job else { continue };
                            if !term.looked_at(since) {
                                continue;
                            }
                            // (Its last lines read now, outside every lock, as its spell has
                            // them: its asker is told those, never what it wrote after, and
                            // written meanwhile it asks no longer.)
                            let last = sess.waits_at_its_terminal().then(|| last_lines(&log)).filter(|_| term.quiet_since().0 == since);
                            found.push((id, since, last));
                        }
                        let mut asked = Vec::new();
                        jobs = asking.jobs.lock().unwrap_or_else(|e| e.into_inner());
                        for (id, since, last) in found {
                            if let Some(w) = jobs.get_mut(&id) {
                                w.spell = Some(since);
                                if let Some(last) = last {
                                    asked.push((id, since, last));
                                }
                            }
                        }
                        drop(jobs);
                        for (id, since, last) in asked {
                            #[cfg(test)]
                            hold_here(&coord, &id, Point::Asking);
                            let order = asking.order.lock().unwrap_or_else(|e| e.into_inner());
                            // (Still its spell, and not answered: an answer is marked in the
                            // order, never between this and its waiters woken.)
                            let asks = asking.jobs.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&id).is_some_and(|w| {
                                let asks = !w.asking && w.answered != Some(since) && w.sess.job.as_ref().is_some_and(|t| t.quiet_since().0 == since);
                                if asks {
                                    w.asking = true;
                                }
                                asks
                            });
                            let given = if asks { said_asking(&db, &coord, &push_tx, &id, &last) } else { None };
                            drop(order);
                            if let Some(give) = given {
                                give();
                            }
                            #[cfg(test)]
                            hold_here(&coord, &id, Point::Asked);
                        }
                        jobs = asking.jobs.lock().unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    jobs = match due {
                        Some(at) => asking.woken.wait_timeout(jobs, Duration::from_nanos(at.saturating_sub(now))).unwrap_or_else(|e| e.into_inner()).0,
                        None => asking.woken.wait(jobs).unwrap_or_else(|e| e.into_inner()),
                    };
                }
            });
        });
    }

    /// The jobs' terminals the build before handed over (an update in place), taken up into
    /// the table of jobs' terminals, each with its log kept on from its end; [`Self::take_up`]
    /// waits for each as for one started here. One whose job isn't running on a terminal here
    /// with that very process (a record that says otherwise) is hung up: its master closed.
    /// So is one whose process the build before didn't save: a start the update went on
    /// without ([`UpdateHold::went_on_without`]), held at its gate, which it leaves as the
    /// gate shuts, having run nothing; its record, still to start, has it started here.
    ///
    /// # Safety
    /// Each entry's `master_fd` must be a valid PTY master descriptor inherited from that build.
    pub unsafe fn adopt_terminals(&self, entries: Vec<JobHandoff>) -> usize {
        let events = self.events.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (_, most, hold) = *self.asking.quiet.lock().unwrap_or_else(|e| e.into_inner());
        let mut taken = 0;
        for entry in entries {
            let pid = entry.entry.pid as i32;
            let job = self.db.get_job(&entry.job_id).ok().flatten().filter(|j| j.status == JobStatus::Running && j.tty && j.pid == Some(pid));
            let log = job.as_ref().and_then(|j| open_log(Path::new(j.output_path.as_deref().unwrap_or_default()), false).ok());
            let (Some(job), Some(log)) = (job, log) else {
                // SAFETY: inherited from the build before, no one's here.
                unsafe { libc::close(entry.entry.master_fd) };
                continue;
            };
            let woken = Arc::downgrade(&self.asking);
            let wake = Box::new(move || {
                if let Some(asking) = woken.upgrade() {
                    asking.woken.notify_all();
                }
            });
            let term = Arc::new(JobTerm::new(&entry.job_id, log, most, hold, wake));
            // SAFETY: as this function's caller vouches.
            match unsafe { self.ptys.adopt_job(&entry, term, events.clone()) } {
                Ok(sess) => {
                    let log = PathBuf::from(job.output_path.unwrap_or_default());
                    self.asking.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(entry.job_id.clone(), Watched { sess, log, spell: None, asking: false, answered: None });
                    taken += 1;
                }
                Err(e) => tracing::warn!(job = %entry.job_id, "a job's terminal handed over couldn't be taken up: {e}"),
            }
        }
        if taken > 0 {
            self.watch_asking();
        }
        taken
    }

    /// What each tree keeps for its own retention (`retention_days`; 0 keeps everything),
    /// removed: its jobs that ended before it, their logs with them (never one running or
    /// waiting), its events and its delivered notifications. Now, and once a day after, on a
    /// thread asleep between; each tree's removal said in one event, with its counts.
    pub fn keep_by_retention(self: &Arc<Self>) {
        let runner = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("armada-retention".into()).spawn(move || {
            while let Some(runner) = runner.upgrade() {
                runner.purge_past_retention();
                drop(runner);
                std::thread::sleep(Duration::from_secs(86_400));
            }
        });
    }

    fn purge_past_retention(&self) {
        let Ok(trees) = self.db.list_trees() else { return };
        for tree in trees {
            let Ok(manifest) = self.db.get_tree(&tree.tree_id) else { continue };
            let days = manifest.retention_days;
            if days == 0 {
                continue;
            }
            let cutoff = now_ms().saturating_sub(i64::from(days) * 86_400_000);
            let jobs = self.db.purge_jobs(&tree.tree_id, cutoff).unwrap_or_default();
            let mut logs = 0;
            for job in &jobs {
                // (Its log alone, where it is still a file: never what a link there names.)
                if let Some(path) = job.output_path.as_deref().map(Path::new)
                    && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
                    && std::fs::remove_file(path).is_ok()
                {
                    logs += 1;
                }
            }
            let (events, notices, messages) = self.db.purge_retention(&tree.tree_id, cutoff).unwrap_or_default();
            if jobs.is_empty() && events == 0 && notices == 0 && messages == 0 {
                continue;
            }
            let n = |count: usize, one: &str| format!("{count} {one}{}", if count == 1 { "" } else { "s" });
            let summary = format!(
                "kept for {days} days, as this tree's retention says: removed {} ({}), {}, {} and {} given from before then",
                n(jobs.len(), "job"),
                n(logs, "log"),
                n(events, "event"),
                n(notices, "notification"),
                n(messages, "message"),
            );
            emit_event(
                &self.db,
                &self.push_tx,
                &tree.tree_id,
                None,
                EventKind::DaemonNotice,
                summary,
                serde_json::json!({ "retention_days": days, "jobs": jobs.len(), "logs": logs, "events": events, "notifications": notices, "messages": messages }),
            );
        }
    }

    /// Whether slot `name` is one a holder of `tree` (none: a person's, of no tree) may ask
    /// for: the host's, or its tree's own (`TREE/NAME`); refused in words where neither.
    pub fn slot_known(&self, tree: Option<&str>, name: &str) -> Result<(), String> {
        let st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
        if !levels(&st, tree, name).is_empty() {
            return Ok(());
        }
        let mut here: Vec<&str> = st.slots.keys().map(String::as_str).filter(|k| !k.contains('/') || tree.is_some_and(|t| k.strip_prefix(t).is_some_and(|r| r.starts_with('/')))).collect();
        here.sort_unstable();
        Err(format!(
            "there is no slot `{name}` here (its slots: {}). A person makes one with `oa slot set NAME N`; a tree's lead one for its own tree's agents with `oa slot set NAME N --tree TREE`",
            here.join(", ")
        ))
    }

    /// Tree `tree`'s own slot `name`, of `capacity` places: at most that many of its agents (and
    /// its people's jobs) at once, and within the host's slot of that name where there is one.
    /// 0 takes it away, while nobody holds or waits for it. Saved under the runner's lock, and
    /// told (pushed, waiters woken) only where it changed: what it had before (none, where it
    /// was made), read under the same lock, and how many hold it now.
    pub fn configure_tree_slot(&self, tree: &str, name: &str, capacity: u32) -> Result<(Option<u32>, usize), String> {
        if name.is_empty() || name.contains('/') || tree.contains('/') {
            return Err("a slot's name and its tree's have no `/`".into());
        }
        let full = format!("{tree}/{name}");
        let (mu, cv) = &*self.coord;
        let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
        let from = st.slots.get(&full).map(|(cap, _, _)| *cap);
        let held = if capacity == 0 {
            let Some((_, held, q)) = st.slots.get(&full) else { return Err(format!("tree `{tree}` has no slot `{name}` of its own")) };
            if !held.is_empty() || !q.is_empty() {
                return Err(format!("slot `{full}` is held or waited for ({}): it can be taken away once nobody holds or waits for it", distinct(held.iter().chain(q.iter())).join(", ")));
            }
            st.slots.remove(&full);
            self.db.remove_slot(&full).map_err(|e| e.to_string())?;
            0
        } else {
            let entry = st.slots.entry(full.clone()).or_insert_with(|| (capacity, Vec::new(), VecDeque::new()));
            entry.0 = capacity;
            let info = slot_info(&full, entry);
            let _ = self.db.save_slot(&info);
            info.held_by.len()
        };
        if from != (capacity > 0).then_some(capacity) {
            slots_changed(&st);
            cv.notify_all();
        }
        Ok((from, held))
    }

    /// Who holds each lock, and who waits.
    pub fn list_locks(&self) -> Vec<LockInfo> {
        let st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<LockInfo> = st
            .locks
            .iter()
            .filter(|(_, (held, q))| held.is_some() || !q.is_empty())
            .map(|(name, (held, q))| LockInfo { name: name.clone(), held_by: held.clone(), queued: q.iter().cloned().collect(), holders: Vec::new(), waiting: Vec::new() })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// A pipe's reading end that reads as ended once job `job_id` has ended: none where it
    /// isn't running or waiting under this runner.
    pub fn on_end(&self, job_id: &str) -> Option<std::os::fd::OwnedFd> {
        use std::os::fd::FromRawFd as _;
        let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
        if !st.active.contains(job_id) {
            return None;
        }
        let mut ends = [0; 2];
        // SAFETY: a new pipe into an array of ours.
        if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return None;
        }
        // SAFETY: both just made, ours alone.
        let (read, write) = unsafe { (std::os::fd::OwnedFd::from_raw_fd(ends[0]), std::os::fd::OwnedFd::from_raw_fd(ends[1])) };
        st.followers.entry(job_id.to_owned()).or_default().push(write);
        Some(read)
    }

    /// Holds `ask`'s places of a slot (its tree's own first, where `tree` has one, then the
    /// host's) or its lock for `holder`, for as long as `conn` is open: its close, however its
    /// client ended (SIGKILL too), gives them back at once, or takes it off the queue while it
    /// waits. `say` is told how it stands (queued, held, or why not) and answers whether it
    /// could say it. Returns once it is over, everything given back. Nothing wakes while it
    /// waits or holds but a change to what it waits for, or its connection's close.
    pub fn hold(&self, ask: &olo_armada_proto::holds::HoldAsk, tree: Option<&str>, holder: &str, conn: &std::os::unix::net::UnixStream, say: &mut dyn FnMut(olo_armada_proto::holds::HoldSaid) -> bool) {
        use olo_armada_proto::holds::HoldSaid;
        use std::sync::atomic::{AtomicBool, Ordering};
        let refused = |say: &mut dyn FnMut(HoldSaid) -> bool, why: String| {
            say(HoldSaid::Refused { why });
        };
        if ask.places == 0 {
            return refused(say, "no places asked for (--places is 1 or more)".into());
        }
        let names = match ask.kind {
            HoldKind::Slot => {
                let st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
                let names = levels(&st, tree, &ask.name);
                let small = names.iter().filter_map(|n| st.slots.get(n).map(|e| (n.clone(), e.0))).find(|(_, cap)| ask.places > *cap);
                drop(st);
                if names.is_empty() {
                    return refused(say, self.slot_known(tree, &ask.name).err().unwrap_or_default());
                }
                if let Some((name, cap)) = small {
                    return refused(say, too_many(&name, cap, ask.places));
                }
                names
            }
            HoldKind::Lock => {
                if ask.places != 1 {
                    return refused(say, "a lock is held by one at a time (--places is a slot's)".into());
                }
                if !lock_name_ok(&ask.name) {
                    return refused(say, "a lock's name is 1 to 100 letters, digits and `-_.:`".into());
                }
                vec![ask.name.clone()]
            }
        };
        let wait = match ask.timeout_secs {
            0 => HOLD_WAIT_DEFAULT_SECS,
            s => s.min(HOLD_WAIT_MAX_SECS),
        };
        let deadline = Instant::now() + Duration::from_secs(wait);

        // (Its connection watched by a thread of its own, blocked until it closes: that is
        // the hold's end, or its wait's.)
        let gone = Arc::new(AtomicBool::new(false));
        let watcher = conn.try_clone().ok().and_then(|peer| {
            let (gone, coord) = (gone.clone(), self.coord.clone());
            std::thread::Builder::new()
                .name("armadad-hold".into())
                .spawn(move || {
                    wait_closed(&peer);
                    gone.store(true, Ordering::SeqCst);
                    // (Under the lock: a waiter between its look and its wait still hears it.)
                    let _held = coord.0.lock().unwrap_or_else(|e| e.into_inner());
                    coord.1.notify_all();
                })
                .ok()
        });
        let Some(watcher) = watcher else {
            return refused(say, "the daemon couldn't watch the connection (no thread)".into());
        };
        let stop = |_: &CoordState| gone.load(Ordering::SeqCst);
        // (What it runs and since when, for those who see who holds: its own till it ends.
        // Its folder, as its command, no longer than a hold's command is told.)
        {
            let cwd = ask.cwd.as_deref().map(|c| olo_armada_proto::holds::command_told(&[c.to_owned()]).concat());
            let said = HoldSaidOf { command: olo_armada_proto::holds::command_told(&ask.command), cwd, asked_at: olo_armada_proto::now_ms(), held_at: None };
            // A command admitted before the pause must already be visible
            // when the stop checks its owner's remaining holds.
            let mut state = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            if tree.is_some_and(|tree| self.db.command_blocked(tree, holder)) {
                drop(state);
                refused(say, "Account Pool has paused new commands for this agent.".into());
                let _ = conn.shutdown(std::net::Shutdown::Both);
                let _ = watcher.join();
                return;
            }
            state.hold_said.insert(holder.to_owned(), said);
        }

        // (Asked again after the daemon went while it held: what it held, kept for it.)
        let key = |n: &String| (ask.kind, n.clone(), holder.to_owned());
        let mut taken: Vec<String> = Vec::new();
        let kept = ask.reclaim && {
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            let all = names.iter().all(|n| st.reserved.contains_key(&key(n)));
            if all {
                for n in &names {
                    st.reserved.remove(&key(n));
                }
            }
            all
        };
        let mut outcome = Waited::Taken;
        // (The slot it waits for: its tree's own, or the host's.)
        let mut at = names.first().cloned().unwrap_or_default();
        if kept {
            taken = names.clone();
        } else {
            // (Some kept and not all: those given back first, or it would wait behind its own.)
            if ask.reclaim {
                give_back(&self.coord, &self.db, names.iter().map(key).collect());
            }
            for name in &names {
                at = name.clone();
                if let Some((ahead, held_by)) = self.would_wait(ask.kind, name, ask.places)
                    && !say(HoldSaid::Waiting { ahead, held_by })
                {
                    outcome = Waited::Stopped;
                    break;
                }
                outcome = match ask.kind {
                    HoldKind::Slot => take_slot(&self.coord, &self.db, name, holder, ask.places, Some(deadline), &stop),
                    HoldKind::Lock => take_lock(&self.coord, &self.db, name, holder, Some(deadline), &stop),
                };
                if !matches!(outcome, Waited::Taken) {
                    break;
                }
                taken.push(name.clone());
            }
        }
        if matches!(outcome, Waited::Taken) {
            // (Held from now: told before its holder hears it, so a list asked as it starts
            // says since when.)
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(said) = st.hold_said.get_mut(holder) {
                said.held_at = Some(olo_armada_proto::now_ms());
            }
        }
        let held = match outcome {
            Waited::Taken => say(HoldSaid::Held { holder: holder.to_owned(), kept }),
            Waited::TimedOut => {
                say(HoldSaid::TimedOut { why: format!("{} `{at}` wasn't had in {wait} s", ask.kind.word()) });
                false
            }
            Waited::TooMany(cap) => {
                say(HoldSaid::Refused { why: format!("{} (made smaller while it waited)", too_many(&at, cap, ask.places)) });
                false
            }
            Waited::Stopped => false,
        };
        if !held {
            let _ = conn.shutdown(std::net::Shutdown::Both);
        }
        let _ = watcher.join();
        // (Forgotten before what it held is given back: the list the change is told by says
        // nothing of it.)
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).hold_said.remove(holder);
        self.coord.1.notify_all();
        for name in taken.iter().rev() {
            match ask.kind {
                HoldKind::Slot => release_slot(&self.coord, &self.db, name, holder),
                HoldKind::Lock => release_lock(&self.coord, &self.db, name, holder),
            }
        }
    }

    /// Whether asking for `places` of slot (or lock) `name` now would wait: those asking
    /// before it, and who holds.
    fn would_wait(&self, kind: HoldKind, name: &str, places: u32) -> Option<(usize, Vec<String>)> {
        let st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
        match kind {
            HoldKind::Slot => {
                let (cap, held, q) = st.slots.get(name)?;
                (!q.is_empty() || held.len() as u64 + u64::from(places) > u64::from(*cap)).then(|| (distinct(q.iter()).len(), distinct(held.iter())))
            }
            HoldKind::Lock => {
                let (held, q) = st.locks.get(name)?;
                held.as_ref().map(|h| (distinct(q.iter()).len(), vec![h.clone()]))
            }
        }
    }

    /// The jobs the daemon before this one left running or waiting, taken up as it starts.
    ///
    /// - Still this daemon's child (it was updated in place: the same process, the next
    ///   build): a person's is waited for again, its places and lock its own still, its end
    ///   its own (or `Cancelled`, where a cancel was asked of it: [`JobRecord::cancel_asked`]).
    ///   The same holds for an agent's job handed over with its terminal or named
    ///   in the plan. An older build started jobs without terminals on threads
    ///   that ended at exec. Report that the update ended those jobs.
    /// - Still running, but no child of this daemon (the daemon was stopped or crashed, and
    ///   started again: the unit's `KillMode=process` ends the daemon alone, and a person's job
    ///   has no parent-death signal): its places and lock stay its own till it ends, waited
    ///   for by its pidfd, opened and then checked against its start; nothing says it ended
    ///   before, and this daemon never ends it (its number may be another's by then). How it
    ///   ended isn't known.
    /// - Not running any more: ended "while the daemon was away", how isn't known.
    /// - Still to start (waiting its turn, asked while an update held the steps, or its start
    ///   cut: no process of it saved, and none of it ran, held at its gate till its number
    ///   was saved): started here, once, under its own record, its places and lock asked for
    ///   again in turn. Not where a cancel was asked of it: `Cancelled`. An agent's, not where
    ///   its agent is gone.
    ///
    /// The processes it took up to wait for, by number.
    fn take_up_jobs(&self, left: Vec<JobRecord>) -> HashSet<libc::pid_t> {
        let mut taken = HashSet::new();
        for mut job in left {
            let running = job.status == JobStatus::Running;
            let started = job.pid.zip(job.pid_started).filter(|_| running);
            let child = started.is_some_and(|(pid, at)| own_child(pid, at));
            let agents = job.requested_by.as_deref().is_some_and(|by| !by.starts_with('@'));
            // (Not ours, still running: its pidfd, its start checked after it was opened, so
            // the descriptor is that process's and no later one's of its number.)
            let outlived = started.filter(|_| !child).and_then(|(pid, at)| pidfd_of(pid, at));
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            let theirs: Vec<(HoldKind, String, String)> = st.reserved.keys().filter(|(_, _, h)| *h == job.job_id).cloned().collect();
            for k in &theirs {
                st.reserved.remove(k);
            }
            let log_path = PathBuf::from(job.output_path.clone().unwrap_or_default());
            // (On a terminal handed over by the build before ([`Self::adopt_terminals`]), an
            // agent's as a person's: waited for by its terminal as one started here, its
            // output kept on, and typed at as before; its end read, then saved as a step, then
            // its process waited for, as a job's own thread does. Nothing else waits for it.)
            if let Some(sess) = self.ptys.job_get(&job.job_id).filter(|s| job.pid == Some(s.pid as i32)) {
                let pid = sess.pid as libc::pid_t;
                st.running_pgids.insert(job.job_id.clone(), pid);
                if agents && let Some(by) = job.requested_by.clone() {
                    st.agents_jobs.insert(pid, (job.tree_id.clone(), by));
                }
                drop(st);
                taken.insert(pid);
                let (db, coord, push_tx, ptys, asking) = (self.db.clone(), self.coord.clone(), self.push_tx.clone(), self.ptys.clone(), self.asking.clone());
                let started = std::thread::Builder::new().name(format!("job-{}", &job.job_id[..8.min(job.job_id.len())])).spawn(move || {
                    let (code, signal) = olo_armada_pty::ended_unwaited(pid, true).map_or((None, None), |(code, signal)| (Some(code), signal));
                    sess.wait_end();
                    no_longer_watched(&asking, &coord, &job.job_id);
                    ptys.job_remove(&job.job_id, &sess.pty_id);
                    let step = Step::begin(&coord, &job.job_id, StepKind::End(pid));
                    if coord.0.lock().unwrap_or_else(|e| e.into_inner()).swept.remove(&job.job_id) {
                        return;
                    }
                    let cancelled = {
                        let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
                        st.running_pgids.remove(&job.job_id);
                        st.agents_jobs.remove(&pid);
                        st.cancelled.contains(&job.job_id) || job.cancel_asked
                    };
                    let given = finish(&coord, &db, &push_tx, &mut job, &log_path, code, signal, cancelled);
                    let _ = wait_pid(pid);
                    drop(step);
                    if let Some(give) = given {
                        give();
                    }
                });
                if started.is_err() {
                    tracing::warn!("a job's terminal taken up has no thread to wait for it");
                }
                continue;
            }
            let handed = st.agent_children.get(&job.job_id).copied();
            if child && (!agents || handed == started) && let Some(pid) = job.pid {
                st.running_pgids.insert(job.job_id.clone(), pid);
                drop(st);
                // An exec can cut a cancel between saving the request and
                // signalling the group, or before its final kill.
                if agents && job.cancel_asked {
                    end_group(&self.coord, &job.job_id, pid);
                }
                taken.insert(pid);
                let (db, coord, push_tx) = (self.db.clone(), self.coord.clone(), self.push_tx.clone());
                let started = std::thread::Builder::new().name(format!("job-{}", &job.job_id[..8.min(job.job_id.len())])).spawn(move || {
                    // (As a job's own thread waits for its end: read, then saved as a step,
                    // then waited for.)
                    let (code, signal) = olo_armada_pty::ended_unwaited(pid, true).map_or((None, None), |(code, signal)| (Some(code), signal));
                    let step = Step::begin(&coord, &job.job_id, StepKind::End(pid));
                    if coord.0.lock().unwrap_or_else(|e| e.into_inner()).swept.remove(&job.job_id) {
                        return;
                    }
                    let cancelled = {
                        let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
                        st.running_pgids.remove(&job.job_id);
                        st.agents_jobs.remove(&pid);
                        st.cancelled.contains(&job.job_id) || job.cancel_asked
                    };
                    let given = finish(&coord, &db, &push_tx, &mut job, &log_path, code, signal, cancelled);
                    let _ = wait_pid(pid);
                    drop(step);
                    if let Some(give) = given {
                        give();
                    }
                });
                if started.is_err() {
                    tracing::warn!("a job taken up has no thread to wait for it");
                }
                continue;
            }
            if let Some(pidfd) = outlived.filter(|_| handed.is_none()) {
                st.watched.insert(job.job_id.clone());
                drop(st);
                let (db, coord, push_tx) = (self.db.clone(), self.coord.clone(), self.push_tx.clone());
                let started = std::thread::Builder::new().name(format!("job-{}", &job.job_id[..8.min(job.job_id.len())])).spawn(move || {
                    wait_pidfd(&pidfd);
                    let step = Step::begin(&coord, &job.job_id, StepKind::Watched);
                    coord.0.lock().unwrap_or_else(|e| e.into_inner()).watched.remove(&job.job_id);
                    job.end_unknown = Some("after the daemon that started it was stopped or started again: how isn't known (its process was no child of this daemon)".into());
                    let given = finish(&coord, &db, &push_tx, &mut job, &log_path, None, None, false);
                    drop(step);
                    if let Some(give) = given {
                        give();
                    }
                });
                if started.is_err() {
                    tracing::warn!("a job taken up has no thread to wait for it");
                }
                continue;
            }
            // (Still to start: no process of it was saved, and none of it ran.)
            let to_start = !running || job.pid.is_none();
            if to_start && !job.cancel_asked && handed.is_none() {
                drop(st);
                // (Its places and lock, kept for it, given back: asked for again in turn.)
                for (kind, name, holder) in theirs {
                    match kind {
                        HoldKind::Slot => release_slot(&self.coord, &self.db, &name, &holder),
                        HoldKind::Lock => release_lock(&self.coord, &self.db, &name, &holder),
                    }
                }
                let maker = self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).agents_job.clone();
                let agents_job = if agents { maker.and_then(|make| make(&job)) } else { None };
                job.status = JobStatus::Queued;
                if agents && agents_job.is_none() {
                    job.start_error = Some(format!("its agent, {}, is gone", job.requested_by.as_deref().unwrap_or_default()));
                } else {
                    tracing::info!(job = %job.job_id, "a job the daemon before this one hadn't started is started");
                    let job_id = job.job_id.clone();
                    // (On a terminal where it was asked on one, as it would have been.)
                    let on_terminal = job.tty.then(|| OnTerminal { init: self.terminal_init.lock().unwrap_or_else(|e| e.into_inner()).clone() });
                    if let Err(e) = self.run(job.clone(), agents_job, on_terminal) {
                        tracing::warn!(job = %job_id, "a job taken up to start has no thread: {e}");
                        job.start_error = Some(format!("the daemon couldn't start a thread for it: {e}"));
                    } else {
                        continue;
                    }
                }
                given(finish(&self.coord, &self.db, &self.push_tx, &mut job, &log_path, None, None, false));
                continue;
            }
            drop(st);
            for (kind, name, holder) in theirs {
                match kind {
                    HoldKind::Slot => release_slot(&self.coord, &self.db, &name, &holder),
                    HoldKind::Lock => release_lock(&self.coord, &self.db, &name, &holder),
                }
            }
            if child && let Some(pid) = job.pid {
                // (An agent's job, still our child: all of it ended, and its init waited for,
                // so nothing of a run is left behind. Its group is its init's: `setpgid(0, 0)`.)
                olo_armada_pty::tree::kill_descendants(pid);
                // SAFETY: our own child (its group, else itself), by its number and its start,
                // not yet waited for.
                unsafe {
                    if libc::kill(-pid, libc::SIGKILL) != 0 {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
                let _ = wait_pid(pid);
            }
            if (child || handed.is_some()) && !job.cancel_asked {
                job.end_unknown = Some("as the daemon was updated. You can run it again".into());
            } else if running && !job.cancel_asked {
                job.end_unknown = Some("while the daemon was away (stopped, or started again): how isn't known".into());
            }
            let cancelled = job.cancel_asked;
            given(finish(&self.coord, &self.db, &self.push_tx, &mut job, &log_path, None, None, cancelled));
        }
        taken
    }

    /// What was kept for the holders before this start, given back: at once where its
    /// process has ended, the rest at `until` where it isn't taken back by then.
    fn give_back_unclaimed(&self, until: Instant) {
        let kept: Vec<(HoldKind, String, String)> = self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).reserved.keys().cloned().collect();
        let ended: Vec<(HoldKind, String, String)> = kept
            .into_iter()
            .filter(|(_, _, holder)| {
                holder_pid(holder).is_some_and(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists())
                    // (A job that had ended as the daemon before went, its place not given back
                    // yet: saved ended, then given back, and the exec came between. Kept for it,
                    // nobody took it back, and those in turn waited 30 s.)
                    || self.db.get_job(holder).ok().flatten().is_some_and(|job| !matches!(job.status, JobStatus::Queued | JobStatus::Running))
            })
            .collect();
        give_back(&self.coord, &self.db, ended);
        if self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).reserved.is_empty() {
            return;
        }
        let (coord, db) = (self.coord.clone(), self.db.clone());
        let _ = std::thread::Builder::new().name("armadad-reclaim".into()).spawn(move || {
            std::thread::sleep(until.saturating_duration_since(Instant::now()));
            let lapsed: Vec<_> = coord.0.lock().unwrap_or_else(|e| e.into_inner()).reserved.iter().filter(|(_, at)| **at <= Instant::now()).map(|(k, _)| k.clone()).collect();
            if !lapsed.is_empty() {
                tracing::info!("{} place(s) held as the daemon before this one went weren't taken back: given back", lapsed.len());
            }
            give_back(&coord, &db, lapsed);
        });
    }
}

/// A job's process, as it was started: a child writing its own log (by its number: waited
/// for by it), or on a terminal.
enum Started {
    Child(libc::pid_t),
    Terminal(Arc<PtySession>),
}

impl Started {
    fn pid(&self) -> libc::pid_t {
        match self {
            Started::Child(pid) => *pid,
            Started::Terminal(sess) => sess.pid as libc::pid_t,
        }
    }
}

/// What saves job `job`'s process as it is held at its gate, and opens the gate ([`Gate::start`],
/// [`on_a_terminal`]): its number and its start, saved under the runner's lock, its step said
/// made and then opened; nothing saved or opened where the update went on without its start
/// (none returned then).
fn saver(coord: &Arc<(StdMutex<CoordState>, Condvar)>, db: &Arc<Db>, job: &JobRecord, agent_child: bool) -> impl FnOnce(libc::pid_t, &dyn Fn()) -> Option<Option<u64>> + Send + 'static {
    let (db, coord, mut saving) = (db.clone(), coord.clone(), job.clone());
    move |pid, open| {
        coord.0.lock().unwrap_or_else(|e| e.into_inner()).steps.insert(saving.job_id.clone(), StepKind::Made(pid));
        #[cfg(test)]
        hold_here(&coord, &saving.name, Point::Made);
        saving.pid = Some(pid);
        saving.pid_started = proc_start(pid).map(|(at, _)| at);
        let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
        if st.abandoned.contains(&saving.job_id) {
            return None;
        }
        save_with(&st, &db, &mut saving);
        if agent_child && let Some(at) = saving.pid_started {
            st.agent_children.insert(saving.job_id.clone(), (pid, at));
        }
        open();
        st.steps.insert(saving.job_id.clone(), StepKind::Opened(pid));
        Some(saving.pid_started)
    }
}

/// Job `job` started on a terminal of its own (`olo_armada_pty::job`), in the runner's table
/// of jobs' terminals, its output kept in `log` as its terminal reads it, under the init
/// (`term`'s, or its agent's): a session of its own, whose group Cancel ends as a job's.
/// What it is given: as before B-2, an agent's job its agent's environment alone, a person's
/// the daemon's; a terminal (`TERM` as an agent's, 120 × 40 until someone looks); and no
/// pager (`PAGER`, `GIT_PAGER`, `SYSTEMD_PAGER` `cat`), which would stop it till a key.
/// Its process is held at a gate before it runs anything of its own, as a child's is
/// ([`Gate`]), `save` given its number and what opens it; what is returned is what
/// [`Gate::start`] returns: its terminal, where `save` opened the gate (a program that can't
/// be run then ends with 127, as before); `ECANCELED` where it left it shut (its process
/// ended at the gate, waited for, and its terminal taken out of the table); and its number
/// with what `save` returned, where one was made.
#[allow(clippy::too_many_arguments)]
fn on_a_terminal<T>(
    ptys: &PtyManager,
    asking: &Arc<Asking>,
    job: &JobRecord,
    log: std::fs::File,
    agents: Option<&AgentsJob>,
    term: &OnTerminal,
    events: Option<std::sync::mpsc::Sender<PtyEvent>>,
    save: impl FnOnce(libc::pid_t, &dyn Fn()) -> T,
) -> (std::io::Result<Started>, Option<(libc::pid_t, T)>) {
    let (word_r, word_w) = match pipe() {
        Ok(ends) => ends,
        Err(e) => return (Err(e), None),
    };
    let (_, most, hold) = *asking.quiet.lock().unwrap_or_else(|e| e.into_inner());
    let woken = Arc::downgrade(asking);
    let wake = Box::new(move || {
        if let Some(asking) = woken.upgrade() {
            asking.woken.notify_all();
        }
    });
    let kept = Arc::new(JobTerm::new(&job.job_id, log, most, hold, wake));
    let mut env = agents.map(|a| a.env.clone()).unwrap_or_default();
    for pager in ["PAGER", "GIT_PAGER", "SYSTEMD_PAGER"] {
        env.insert(pager.into(), "cat".into());
    }
    let cfg = olo_armada_pty::PtySpawnConfig {
        argv: job.command.clone(),
        cwd: PathBuf::from(&job.cwd),
        cols: 120,
        rows: 40,
        env,
        env_strip: Vec::new(),
        allow_token_pool: true,
        init: agents.map_or_else(|| term.init.clone(), |a| a.init.clone()),
        supervise: None,
        run: 0,
        personal: false,
        inherit: if agents.is_some() { olo_armada_pty::Inherit::Nothing } else { olo_armada_pty::Inherit::Whole },
        job: Some(kept),
        gate: Some(Arc::new(word_r)),
    };
    let sess = match ptys.job_spawn(&job.job_id, job.tree_id.clone(), &cfg, events) {
        Ok(sess) => sess,
        Err(olo_armada_pty::PtyError::Io(e)) => return (Err(e), None),
        Err(other) => return (Err(std::io::Error::other(other.to_string())), None),
    };
    drop(cfg);
    let pid = sess.pid as libc::pid_t;
    let opened = std::cell::Cell::new(false);
    // (One byte to an empty pipe: never waits.)
    let open = || {
        // SAFETY: a write of one byte of ours to a pipe of ours.
        unsafe { libc::write(word_w.as_raw_fd(), b"g".as_ptr().cast(), 1) };
        opened.set(true);
    };
    let saved = save(pid, &open);
    // (The gate's word closed here: where it wasn't given, its process ends at the gate.)
    drop(word_w);
    if !opened.get() {
        // (Its end seen by its reader, then waited for here: nothing else waits for a job's.)
        sess.wait_end();
        ptys.job_remove(&job.job_id, &sess.pty_id);
        let _ = wait_pid(pid);
        return (Err(std::io::Error::from_raw_os_error(libc::ECANCELED)), Some((pid, saved)));
    }
    let log = PathBuf::from(job.output_path.as_deref().unwrap_or_default());
    asking.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(job.job_id.clone(), Watched { sess: sess.clone(), log, spell: None, asking: false, answered: None });
    asking.woken.notify_all();
    (Ok(Started::Terminal(sess)), Some((pid, saved)))
}

/// Job `job_id` ended: no longer watched for a quiet spell, nor asking.
fn no_longer_watched(asking: &Asking, coord: &(StdMutex<CoordState>, Condvar), job_id: &str) {
    asking.jobs.lock().unwrap_or_else(|e| e.into_inner()).remove(job_id);
    coord.0.lock().unwrap_or_else(|e| e.into_inner()).asking.remove(job_id);
}

/// What waiting for a slot's places or a lock came to.
enum Waited {
    Taken,
    /// Its job cancelled, or its connection closed.
    Stopped,
    TimedOut,
    /// More places than the slot has now, of which it has this many (made smaller while it
    /// waited): never to be had at once.
    TooMany(u32),
}

/// Why `places` of slot `name`, of `cap` places, are refused.
fn too_many(name: &str, cap: u32, places: u32) -> String {
    format!("slot `{name}` has {cap} place{}: {places} can never be had at once", if cap == 1 { "" } else { "s" })
}

/// The slots a holder of `tree` asking for `name` takes, in order: its tree's own
/// (`TREE/NAME`), then the host's; those there are.
fn levels(st: &CoordState, tree: Option<&str>, name: &str) -> Vec<String> {
    if name.is_empty() || name.contains('/') {
        return Vec::new();
    }
    let own = tree.map(|t| format!("{t}/{name}")).filter(|n| st.slots.contains_key(n));
    own.into_iter().chain(st.slots.contains_key(name).then(|| name.to_owned())).collect()
}

/// `names`, each once, in the order first met.
fn distinct<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        if !out.contains(n) {
            out.push(n.clone());
        }
    }
    out
}

fn slot_info(name: &str, (cap, held, q): &(u32, Vec<String>, VecDeque<String>)) -> SlotInfo {
    SlotInfo { name: name.to_owned(), capacity: *cap, held_by: held.clone(), queued: q.iter().cloned().collect(), holders: Vec::new(), waiting: Vec::new() }
}

fn lock_name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

/// A connection's holder's process (`WHO:PID`), where it is one.
fn holder_pid(holder: &str) -> Option<i32> {
    holder.rsplit_once(':').and_then(|(_, pid)| pid.parse().ok()).filter(|pid| *pid > 0)
}

/// What was kept for these holders, given back.
fn give_back(coord: &Arc<(StdMutex<CoordState>, Condvar)>, db: &Db, keys: Vec<(HoldKind, String, String)>) {
    for key in keys {
        if coord.0.lock().unwrap_or_else(|e| e.into_inner()).reserved.remove(&key).is_none() {
            continue;
        }
        let (kind, name, holder) = key;
        match kind {
            HoldKind::Slot => release_slot(coord, db, &name, &holder),
            HoldKind::Lock => release_lock(coord, db, &name, &holder),
        }
    }
}

/// Blocks until the other end of `conn` has closed (or shut down its side): no wake before.
fn wait_closed(conn: &std::os::unix::net::UnixStream) {
    use std::os::fd::AsRawFd as _;
    loop {
        let mut fd = libc::pollfd { fd: conn.as_raw_fd(), events: libc::POLLRDHUP, revents: 0 };
        // SAFETY: one pollfd of ours, waited on with no time limit.
        let n = unsafe { libc::poll(&mut fd, 1, -1) };
        if n > 0 || (n < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted) {
            return;
        }
    }
}

/// When process `pid` started (`/proc/PID/stat`'s 22nd field, clock ticks since boot), and
/// its parent.
fn proc_start(pid: i32) -> Option<(u64, i32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some((fields.get(19)?.parse().ok()?, fields.get(1)?.parse().ok()?))
}

/// Whether `pid` is this process's child, the one that started at `started`.
fn own_child(pid: i32, started: u64) -> bool {
    // SAFETY: getpid has no preconditions.
    proc_start(pid).is_some_and(|(at, parent)| at == started && parent == unsafe { libc::getpid() })
}

/// Process `pid`'s pidfd, where it is still the process that started at `started`.
fn pidfd_of(pid: i32, started: u64) -> Option<OwnedFd> {
    use std::os::fd::FromRawFd as _;
    // SAFETY: pidfd_open takes a number and no flags, and gives a descriptor of ours or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return None;
    }
    // SAFETY: the descriptor pidfd_open just gave, ours alone.
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    proc_start(pid).is_some_and(|(at, _)| at == started).then_some(fd)
}

/// Blocks until the process of `pidfd` has ended.
fn wait_pidfd(pidfd: &OwnedFd) {
    use std::os::fd::AsRawFd as _;
    loop {
        let mut fd = libc::pollfd { fd: pidfd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd of ours, waited on with no time limit.
        let n = unsafe { libc::poll(&mut fd, 1, -1) };
        if n > 0 || (n < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted) {
            return;
        }
    }
}

/// Whether the process of `pidfd` ended within `within`.
fn wait_pidfd_within(pidfd: &OwnedFd, within: Duration) -> bool {
    let by = Instant::now() + within;
    loop {
        let left = by.saturating_duration_since(Instant::now());
        let mut fd = libc::pollfd { fd: pidfd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd of ours, waited on for at most what is left.
        let n = unsafe { libc::poll(&mut fd, 1, left.as_millis().min(i32::MAX as u128) as i32) };
        if n > 0 {
            return true;
        }
        if n == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

/// Waits for child `pid` to end: its exit code (128 and the signal, where one ended it), and
/// the signal; none where it can't be waited for.
fn wait_pid(pid: i32) -> (Option<i32>, Option<i32>) {
    let mut status = 0;
    loop {
        // SAFETY: a wait for a child of ours, into a status of ours.
        let r = unsafe { libc::waitpid(pid, &mut status, 0) };
        if r == pid {
            break;
        }
        if r < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return (None, None);
    }
    if libc::WIFSIGNALED(status) {
        let sig = libc::WTERMSIG(status);
        (Some(128 + sig), Some(sig))
    } else {
        (Some(libc::WEXITSTATUS(status)), None)
    }
}

/// A child's exit code (128 and the signal, where one ended it), and the signal.
/// What a job's step under way is ([`CoordState::steps`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StepKind {
    /// Its start (or a try's again): its record says it runs, and no process of it is saved.
    Start,
    /// Its process (this one) made and held at its gate, its number not saved: it has run
    /// nothing.
    Made(libc::pid_t),
    /// Its process's number saved and its gate opened: it runs, as the record says.
    Opened(libc::pid_t),
    /// Its end: its process (this one) has ended, and how isn't saved, or it isn't waited
    /// for yet.
    End(libc::pid_t),
    /// The end of a process that was no child of this daemon, being saved.
    Watched,
}

/// A job's step under way ([`CoordState::steps`]), ended as it is dropped.
struct Step {
    coord: Arc<(StdMutex<CoordState>, Condvar)>,
    job_id: String,
}

impl Step {
    /// Begun once the daemon's update doesn't hold the steps; till then it waits (for good,
    /// where the update's exec comes: this thread goes with the process, and the job is left
    /// as its record says, for the next build).
    fn begin(coord: &Arc<(StdMutex<CoordState>, Condvar)>, job_id: &str, kind: StepKind) -> Step {
        let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
        while st.held_for_update {
            st = coord.1.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.steps.insert(job_id.to_owned(), kind);
        Step { coord: coord.clone(), job_id: job_id.to_owned() }
    }

    fn kind(&self) -> StepKind {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).steps.get(&self.job_id).copied().unwrap_or(StepKind::Start)
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let done = {
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            st.steps.remove(&self.job_id);
            st.steps.is_empty().then(|| st.steps_done.clone()).flatten()
        };
        self.coord.1.notify_all();
        if let Some(done) = done {
            done();
        }
    }
}

/// A job's process held at its start, before it runs anything of its own, till its number
/// is saved and the runner gives the word ([`Gate::start`]). One whose daemon executes its
/// next build, or ends, before the word runs nothing: the word's end of the pipe was the
/// daemon's alone (close-on-exec), so its gate closes with it, and the job's record is still
/// to start, for the next build to start once.
struct Gate;

impl Gate {
    /// `cmd` started, its process held at the gate till `save` (on a thread of its own, given
    /// the process's number as it is made, and what opens the gate) opens it: what `spawn`
    /// gave (which returns once its program runs, so past the gate; or the process's end at
    /// it, where `save` didn't open it), and the number and what `save` returned, where one
    /// was made.
    fn start<T: Send + 'static>(mut cmd: Command, forker: Option<&PtyManager>, save: impl FnOnce(libc::pid_t, &dyn Fn()) -> T + Send + 'static) -> (std::io::Result<std::process::Child>, Option<(libc::pid_t, T)>) {
        let (number, word) = match (pipe(), pipe()) {
            (Ok(number), Ok(word)) => (number, word),
            (Err(e), _) | (_, Err(e)) => return (Err(e), None),
        };
        let ((number_r, number_w), (word_r, word_w)) = (number, word);
        let (theirs_number, theirs_word) = (number_w.as_raw_fd(), word_r.as_raw_fd());
        let (ours_number, ours_word) = (number_r.as_raw_fd(), word_w.as_raw_fd());
        // SAFETY: between fork and exec, system calls alone on integers, nothing allocated:
        // the descriptors are this process's till `spawn` returns, so the child's copies.
        unsafe {
            cmd.pre_exec(move || {
                // (Ended where the thread that made it ends while it waits: the daemon's exec
                // ends every thread but one, and the daemon's death all. A gate's other end,
                // copied into a child another start made meanwhile, can outlive the daemon's
                // own; this can't. What it was set to before, set again past the gate: none
                // for a person's job, the init's for an agent's.)
                let mut was: libc::c_int = 0;
                libc::prctl(libc::PR_GET_PDEATHSIG, &raw mut was);
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong, 0 as libc::c_ulong, 0 as libc::c_ulong, 0 as libc::c_ulong);
                // (The daemon's ends closed in it: the gate closes once the daemon's does.)
                libc::close(ours_number);
                libc::close(ours_word);
                let me = libc::getpid().to_ne_bytes();
                if libc::write(theirs_number, me.as_ptr().cast(), me.len()) != me.len() as isize {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(theirs_number);
                let mut given = 0u8;
                loop {
                    match libc::read(theirs_word, (&raw mut given).cast(), 1) {
                        1 => break,
                        // (The daemon went first: nothing of it runs.)
                        0 => return Err(std::io::Error::from_raw_os_error(libc::ECANCELED)),
                        _ if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) => continue,
                        _ => return Err(std::io::Error::last_os_error()),
                    }
                }
                libc::close(theirs_word);
                libc::prctl(libc::PR_SET_PDEATHSIG, was as libc::c_ulong, 0 as libc::c_ulong, 0 as libc::c_ulong, 0 as libc::c_ulong);
                Ok(())
            });
        }
        let opener = std::thread::Builder::new().name("job-gate".into()).spawn(move || {
            let mut said = [0u8; 4];
            let mut got = 0;
            while got < said.len() {
                // SAFETY: a read of a pipe of ours into a buffer of ours.
                let n = unsafe { libc::read(number_r.as_raw_fd(), said[got..].as_mut_ptr().cast(), said.len() - got) };
                if n > 0 {
                    got += n as usize;
                } else if n == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                    // (None made: `spawn` failed before, and closed its end.)
                    return None;
                }
            }
            let pid = libc::pid_t::from_ne_bytes(said);
            // (One byte to an empty pipe: never waits.)
            // SAFETY: a write of one byte of ours to a pipe of ours.
            let open = || unsafe {
                libc::write(word_w.as_raw_fd(), b"g".as_ptr().cast(), 1);
            };
            let saved = save(pid, &open);
            Some((pid, saved))
        });
        let opener = match opener {
            Ok(opener) => opener,
            Err(e) => return (Err(e), None),
        };
        let spawned = match forker {
            Some(ptys) => ptys.spawn_job_command(cmd),
            None => cmd.spawn(),
        };
        // (Its ends, the child's own copies made: closed here, so the opener reads the end
        // where no process was made.)
        drop((number_w, word_r));
        let made = opener.join().ok().flatten();
        (spawned, made)
    }
}

/// A pipe: its reading end and its writing end, each close-on-exec.
fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    use std::os::fd::FromRawFd as _;
    let mut fds = [0; 2];
    // SAFETY: pipe2 fills two descriptors of ours, or fails and fills none.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the two descriptors pipe2 just made, each owned once.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// The jobs held for the daemon's update in place ([`JobRunner::hold_for_update`]), from
/// before its people's socket stops till its exec: no job's step begins meanwhile. Let go
/// as it is dropped, where the exec didn't happen.
pub struct UpdateHold {
    coord: Arc<(StdMutex<CoordState>, Condvar)>,
    db: Arc<Db>,
    push_tx: crate::engine::PushSubs,
    /// Whether it named children to the next build ([`Self::hand_over_children`]).
    named: std::sync::atomic::AtomicBool,
}

impl UpdateHold {
    /// How many jobs' steps are under way, each to be waited for (the hold's `wake` is
    /// called as the last ends).
    pub fn under_way(&self) -> usize {
        self.coord.0.lock().unwrap_or_else(|e| e.into_inner()).steps.len()
    }

    /// The update goes on without the steps still under way: each said, in its job's
    /// project's events and in the log. Nothing of them is lost: a start's process is held
    /// at its gate and runs nothing, its record still to start, which the next build starts;
    /// an end's process is left for the next build to wait for, or named to it
    /// ([`Self::children`]).
    pub fn went_on_without(&self, waited: Duration) {
        let left: Vec<(String, StepKind)> = {
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            let left: Vec<(String, StepKind)> = st.steps.iter().map(|(id, kind)| (id.clone(), *kind)).collect();
            // (A start whose process isn't through its gate is never let through by this
            // build: its record, still to start, is the next build's to start.)
            for (id, kind) in &left {
                if matches!(kind, StepKind::Start | StepKind::Made(_)) {
                    st.abandoned.insert(id.clone());
                }
            }
            left
        };
        for (job_id, kind) in left {
            let Ok(Some(job)) = self.db.get_job(&job_id) else { continue };
            let secs = waited.as_secs();
            let words = match kind {
                StepKind::Start | StepKind::Made(_) => format!(
                    "job `{}` was starting as the daemon was updated, and the update went on after waiting {secs} s for it: nothing of this start of it ran, and the daemon's next build starts it",
                    job.name
                ),
                StepKind::Opened(_) => format!(
                    "job `{}` was starting as the daemon was updated, and the update went on after waiting {secs} s for it: it runs, and the daemon's next build takes it up as it does any job running",
                    job.name
                ),
                StepKind::End(_) => format!(
                    "job `{}` had ended as the daemon was updated, and the update went on after waiting {secs} s for its end to be saved: the daemon's next build waits for its process and says how it ended",
                    job.name
                ),
                StepKind::Watched => format!(
                    "job `{}`, started by a daemon before, had ended as the daemon was updated, and the update went on after waiting {secs} s for its end to be saved: the daemon's next build says it ended while the daemon was away",
                    job.name
                ),
            };
            tracing::warn!("{words}");
            emit_event(&self.db, &self.push_tx, &job.tree_id, job.requested_by.as_deref(), EventKind::DaemonNotice, words, serde_json::json!({ "job_id": job_id, "update_waited_secs": secs }));
        }
    }

    /// Save and reap jobs that ended while the update held their steps.
    /// Even a downgrade to a build that can't take up a running job
    /// then gives its agent the job's own exit code.
    pub fn last_look(&self) {
        let ended: Vec<(String, libc::pid_t, (i32, Option<i32>))> = {
            let st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            st.running_pgids.iter().filter(|(id, _)| !st.steps.contains_key(*id)).filter_map(|(id, &pid)| olo_armada_pty::ended_unwaited(pid, false).map(|end| (id.clone(), pid, end))).collect()
        };
        for (job_id, pid, (code, signal)) in ended {
            let cancelled = {
                let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
                st.swept.insert(job_id.clone());
                st.running_pgids.remove(&job_id);
                st.agents_jobs.remove(&pid);
                st.cancelled.contains(&job_id)
            };
            let Ok(Some(mut job)) = self.db.get_job(&job_id) else { continue };
            let log_path = PathBuf::from(job.output_path.clone().unwrap_or_default());
            let cancelled = cancelled || job.cancel_asked;
            drop(finish(&self.coord, &self.db, &self.push_tx, &mut job, &log_path, Some(code), signal, cancelled));
            let _ = wait_pid(pid);
        }
    }

    /// Just before the exec, what the next build is to wait for, saved by number and start
    /// ([`JobRunner::take_up_children`]): each process of a job's this build started and
    /// hasn't waited for (running, held at its gate, or ended with its end saved or not), and
    /// `more` (the pins' sources' runs, which the exec ends). Those it takes up as jobs it
    /// waits for as jobs; the rest, left by every update before, were zombies of the daemon
    /// till it ended.
    pub fn hand_over_children(&self, more: impl IntoIterator<Item = libc::pid_t>) {
        let left: Vec<(libc::pid_t, u64)> = {
            let st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            let stepping = st.steps.values().filter_map(|kind| match kind {
                StepKind::Made(pid) | StepKind::Opened(pid) | StepKind::End(pid) => Some(*pid),
                StepKind::Start | StepKind::Watched => None,
            });
            st.running_pgids.values().copied().chain(stepping).chain(more).collect::<HashSet<_>>().into_iter().filter_map(|pid| proc_start(pid).map(|(at, _)| (pid, at))).collect()
        };
        if !left.is_empty() {
            self.named.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = self.db.set_meta(CHILDREN_LEFT, Some(&serde_json::to_string(&left).unwrap_or_default()));
        }
    }
}

impl Drop for UpdateHold {
    fn drop(&mut self) {
        // (No exec: what it named is this build's still.)
        if self.named.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = self.db.set_meta(CHILDREN_LEFT, None);
        }
        {
            let mut st = self.coord.0.lock().unwrap_or_else(|e| e.into_inner());
            st.held_for_update = false;
            st.steps_done = None;
            st.abandoned.clear();
        }
        self.coord.1.notify_all();
    }
}

/// Job `job`'s record saved as it runs, with a cancel asked of it meanwhile
/// ([`JobRecord::cancel_asked`]), under the runner's lock that a cancel saves under: no save
/// of the job's own undoes one.
fn save_running(coord: &(StdMutex<CoordState>, Condvar), db: &Db, job: &mut JobRecord) {
    save_with(&coord.0.lock().unwrap_or_else(|e| e.into_inner()), db, job);
}

/// [`save_running`], the runner's lock held.
fn save_with(st: &CoordState, db: &Db, job: &mut JobRecord) {
    if st.cancelled.contains(&job.job_id) {
        job.cancel_asked = true;
        if let Some(by) = st.cancelled_by.get(&job.job_id) {
            job.cancelled_by = Some(by.clone());
        }
    }
    let _ = db.save_job(job);
}

/// Where a test holds a job's thread ([`hold_here`]).
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Point {
    /// Its process made, held at its gate, its number not yet saved.
    Made,
    /// Its process ended, how not yet saved, and not waited for.
    Ended,
    /// A try of it ended, to be tried again (`--retry-on-capacity`): no process of it, and
    /// no step under way, before its 2 s wait.
    Retrying,
    /// Its start one the update went on without: its process ended at its gate, having run
    /// nothing.
    LeftAtGate,
    /// How it ended known, its record not yet saved so.
    Finishing,
    /// A cancel asked of it, by its id, not yet kept in its record: the runner's lock let go
    /// while it is held.
    Cancelling,
    /// On a terminal, a spell found asking, its last lines read, its telling not begun:
    /// outside [`Asking::order`]. (Keyed by the job's id: the watch knows no names.)
    Asking,
    /// That spell's telling over, said to ask or not, the order let go (by its id too).
    Asked,
}

/// A test's hold of job `name` at `point` ([`JobRunner::hold_at`]): the first to come there
/// waits till the test lets it go.
#[cfg(test)]
fn hold_here(coord: &(StdMutex<CoordState>, Condvar), name: &str, point: Point) {
    drop(hold_held(coord, coord.0.lock().unwrap_or_else(|e| e.into_inner()), name, point));
}

/// [`hold_here`] by one that holds the runner's lock (`st`), which it lets go while held.
#[cfg(test)]
fn hold_held<'a>(coord: &'a (StdMutex<CoordState>, Condvar), mut st: std::sync::MutexGuard<'a, CoordState>, name: &str, point: Point) -> std::sync::MutexGuard<'a, CoordState> {
    let key = (name.to_owned(), point);
    if !st.holds.get(&key).is_some_and(|(reached, _)| !reached) {
        return st;
    }
    st.holds.insert(key.clone(), (true, false));
    coord.1.notify_all();
    while !st.holds.get(&key).is_some_and(|(_, let_go)| *let_go) {
        st = coord.1.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    st
}

/// Takes `places` of slot `name` for `holder` once it is its turn and there is room for all
/// of them: queued until then, once for each place, served strictly in the order asked.
/// Stops as `stop` says or at `deadline`, taken off the queue.
fn take_slot(coord: &(StdMutex<CoordState>, Condvar), db: &Db, name: &str, holder: &str, places: u32, deadline: Option<Instant>, stop: &dyn Fn(&CoordState) -> bool) -> Waited {
    let (mu, cv) = coord;
    let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.slots.get_mut(name) else { return Waited::Taken };
    entry.2.extend(std::iter::repeat_n(holder.to_owned(), places as usize));
    slots_changed(&st);
    loop {
        let out = |st: &mut CoordState| {
            if let Some((_, _, q)) = st.slots.get_mut(name) {
                q.retain(|h| h != holder);
            }
            slots_changed(st);
        };
        if stop(&st) {
            out(&mut st);
            cv.notify_all();
            return Waited::Stopped;
        }
        // (Made smaller while it waited, to fewer places than it asks: never to be had, and
        // at the head of the queue it held everyone behind it for its whole wait.)
        if let Some(cap) = st.slots.get(name).map(|(cap, _, _)| *cap).filter(|cap| places > *cap) {
            out(&mut st);
            cv.notify_all();
            return Waited::TooMany(cap);
        }
        let room = st.slots.get(name).is_some_and(|(cap, held, q)| q.front().map(String::as_str) == Some(holder) && held.len() as u64 + u64::from(places) <= u64::from(*cap));
        if room {
            let entry = st.slots.get_mut(name).unwrap();
            for _ in 0..places {
                entry.2.pop_front();
                entry.1.push(holder.to_owned());
            }
            let _ = db.save_slot(&slot_info(name, entry));
            slots_changed(&st);
            // (The next in turn may have room too.)
            cv.notify_all();
            return Waited::Taken;
        }
        st = match deadline {
            None => cv.wait(st).unwrap_or_else(|e| e.into_inner()),
            Some(at) => match at.checked_duration_since(Instant::now()) {
                Some(left) => cv.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0,
                None => {
                    out(&mut st);
                    cv.notify_all();
                    return Waited::TimedOut;
                }
            },
        };
    }
}

/// Takes lock `name` for `holder` once it is its turn and the lock is free, as [`take_slot`].
fn take_lock(coord: &(StdMutex<CoordState>, Condvar), db: &Db, name: &str, holder: &str, deadline: Option<Instant>, stop: &dyn Fn(&CoordState) -> bool) -> Waited {
    let (mu, cv) = coord;
    let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
    st.locks.entry(name.to_owned()).or_default().1.push_back(holder.to_owned());
    slots_changed(&st);
    loop {
        let out = |st: &mut CoordState| {
            if let Some((_, q)) = st.locks.get_mut(name) {
                q.retain(|h| h != holder);
            }
            slots_changed(st);
        };
        if stop(&st) {
            out(&mut st);
            cv.notify_all();
            return Waited::Stopped;
        }
        let free = st.locks.get(name).is_some_and(|(held, q)| held.is_none() && q.front().map(String::as_str) == Some(holder));
        if free {
            let entry = st.locks.get_mut(name).unwrap();
            entry.1.pop_front();
            entry.0 = Some(holder.to_owned());
            save_locks(db, &st);
            slots_changed(&st);
            return Waited::Taken;
        }
        st = match deadline {
            None => cv.wait(st).unwrap_or_else(|e| e.into_inner()),
            Some(at) => match at.checked_duration_since(Instant::now()) {
                Some(left) => cv.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0,
                None => {
                    out(&mut st);
                    cv.notify_all();
                    return Waited::TimedOut;
                }
            },
        };
    }
}

/// The locks held, kept for a daemon started again ([`LOCKS_HELD`]).
fn save_locks(db: &Db, st: &CoordState) {
    let held: HashMap<&String, &String> = st.locks.iter().filter_map(|(name, (holder, _))| holder.as_ref().map(|h| (name, h))).collect();
    let _ = db.set_meta(LOCKS_HELD, serde_json::to_string(&held).ok().as_deref());
}

/// A job's end, whichever way it came, done once: its record (how it ended, its last lines),
/// its slot's places and its lock given back, `JobFinished` told, and its waiters woken.
/// `code`: its exit code, none where it never ran or how it ended isn't known.
#[allow(clippy::too_many_arguments)]
fn finish(
    coord: &Arc<(StdMutex<CoordState>, Condvar)>,
    db: &Db,
    push_tx: &crate::engine::PushSubs,
    job: &mut JobRecord,
    log_path: &Path,
    code: Option<i32>,
    signal: Option<i32>,
    cancelled: bool,
) -> Option<Give> {
    job.exit_code = code;
    job.signal = signal;
    job.cancelled_by = coord.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled_by.remove(&job.job_id).or(job.cancelled_by.take());
    job.status = if cancelled {
        JobStatus::Cancelled
    } else if code == Some(0) && job.start_error.is_none() {
        JobStatus::Succeeded
    } else {
        JobStatus::Failed
    };
    job.finished_at = Some(now_ms());
    // (As its terminal showed them, for one on a terminal: no colour, a redrawn line as it
    // last stood.)
    let tail_raw = olo_armada_proto::job_log::plain_text(&read_file_tail_bytes(log_path, 2048));
    let tail: Vec<&str> = tail_raw.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    job.summary = Some(tail.join(" | "));
    #[cfg(test)]
    hold_here(coord, &job.name, Point::Finishing);
    let _ = db.save_job(job);

    if let Some(ref sl) = job.slot_name {
        for name in [format!("{}/{sl}", job.tree_id), sl.clone()] {
            release_slot(coord, db, &name, &job.job_id);
        }
        emit_event(
            db,
            push_tx,
            &job.tree_id,
            job.requested_by.as_deref(),
            EventKind::SlotReleased,
            format!("slot `{sl}` released by job `{}`", job.name),
            serde_json::json!({"slot": sl, "job_id": job.job_id}),
        );
    }
    if let Some(ref lk) = job.lock_name {
        release_lock(coord, db, lk, &job.job_id);
    }
    emit_event(db, push_tx, &job.tree_id, job.requested_by.as_deref(), EventKind::JobFinished, format!("job `{}` {}", job.name, how_it_ended(job)), serde_json::to_value(&*job).unwrap_or_default());
    ended(coord, job)
}

/// Job `job_id`, on a terminal, found asking in a spell its table now says asks, in
/// [`Asking::order`]: its record, an event ([`EventKind::JobAsking`]: Activity's, and the
/// app's list asked again) and its asker's notice kept ([`JobRunner::on_job_asking`]), with
/// its last lines as that spell had them (`last`); only then the runner's word, its waiters
/// woken, so an answer made at `oa job wait`'s word follows its notice. (Its waiters were
/// woken first, the notice's words read from its log after: an answer made at once and its
/// program's next question came before them, under load, and the notice of the question
/// answered named the next, which was then told again.) What is kept is returned, to be
/// given outside the order. Nothing where it has ended meanwhile.
fn said_asking(db: &Db, coord: &(StdMutex<CoordState>, Condvar), push_tx: &crate::engine::PushSubs, job_id: &str, last: &[String]) -> Option<Give> {
    let told = {
        let st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
        if !st.active.contains(job_id) {
            return None;
        }
        st.told_asking.clone()
    };
    let Ok(Some(job)) = db.set_job_asking(job_id, true) else { return None };
    let summary = format!("job `{}` may be waiting at its terminal for an answer", job.name);
    emit_event(db, push_tx, &job.tree_id, job.requested_by.as_deref(), EventKind::JobAsking, summary, serde_json::to_value(&job).unwrap_or_default());
    let kept = told.and_then(|told| told(&job, last));
    let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
    if st.active.contains(job_id) {
        st.asking.insert(job_id.to_owned());
        drop(st);
        coord.1.notify_all();
    }
    kept
}

/// Job `job_id`, on a terminal, asks no longer, in [`Asking::order`]: `answered` (Enter
/// pressed at it), or writing again. The runner's word first, so `oa job wait` stops saying
/// it asks at once; then its record and an event. Nothing where it has ended meanwhile.
fn no_longer_asking(db: &Db, coord: &(StdMutex<CoordState>, Condvar), push_tx: &crate::engine::PushSubs, job_id: &str, answered: bool) {
    {
        let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
        if !st.active.contains(job_id) {
            return;
        }
        st.asking.remove(job_id);
    }
    coord.1.notify_all();
    let Ok(Some(job)) = db.set_job_asking(job_id, false) else { return };
    let summary = if answered { format!("job `{}` was answered at its terminal", job.name) } else { format!("job `{}` is writing again", job.name) };
    emit_event(db, push_tx, &job.tree_id, job.requested_by.as_deref(), EventKind::JobAsking, summary, serde_json::to_value(&job).unwrap_or_default());
}

/// The last lines of a job's log as its terminal shows them, four at most and none blank:
/// read as a spell is found asking, what its asker is told of it ([`asking_words`]).
fn last_lines(log: &Path) -> Vec<String> {
    let tail = olo_armada_proto::job_log::plain_text(&read_file_tail_bytes(log, 4096));
    let last: Vec<&str> = tail.lines().filter(|l| !l.trim().is_empty()).collect();
    last[last.len().saturating_sub(4)..].iter().map(|l| (*l).to_owned()).collect()
}

/// What the agent that asked for `job` is told when it may be waiting at its terminal for an
/// answer ([`JobRunner::on_job_asking`]): its last lines (`last`, as the spell found asking
/// had them: [`last_lines`]), and how to answer it, interrupt it or cancel it.
pub fn asking_words(job: &JobRecord, last: &[String]) -> String {
    let mut out = format!(
        "Job `{0}` ({1}) may be waiting at its terminal for an answer: it has written nothing for a while and is reading its terminal. Answer it with `oa job input {1} TEXT` (Enter is pressed after it; `--file F` for an answer that shouldn't be on a command line), interrupt it with `oa job input {1} --key ctrl-c`, or cancel it: `oa job cancel {1}`. What it has written: `oa job log {1}`.",
        job.name, job.job_id
    );
    if !last.is_empty() {
        out.push_str("\nIts last lines:");
        for line in last {
            out.push_str("\n  ");
            out.push_str(&line.chars().take(300).collect::<String>());
        }
    }
    out
}

/// Job `job` ended, its record saved: off the runner's list, its waiters woken, its followers
/// told, and the engine told ([`JobRunner::on_job_end`]): what it kept, to give.
fn ended(coord: &(StdMutex<CoordState>, Condvar), job: &JobRecord) -> Option<Give> {
    let told = {
        let mut st = coord.0.lock().unwrap_or_else(|e| e.into_inner());
        st.active.remove(&job.job_id);
        st.agent_children.remove(&job.job_id);
        st.followers.remove(&job.job_id);
        st.cancelled.remove(&job.job_id);
        st.told.clone()
    };
    coord.1.notify_all();
    told.and_then(|told| told(job))
}

/// What was kept for whoever is told of a job's end, given.
fn given(kept: Option<Give>) {
    if let Some(give) = kept {
        give();
    }
}

/// `job` as one who may (`may_read`) or may not read its command, its folder and its log
/// sees it: for one who may not, those left out, and its last lines.
pub fn job_as_seen(mut job: JobRecord, may_read: bool) -> JobRecord {
    if !may_read {
        job.command = Vec::new();
        job.cwd = String::new();
        job.output_path = None;
        job.summary = None;
        // (Why it couldn't start names its folder or its program.)
        if job.start_error.is_some() {
            job.start_error = Some("its asker may read why".into());
        }
    }
    job
}

/// What the agent that asked for `job` is told of its end ([`JobRunner::on_job_end`]): how
/// it ended, its last lines (a terminal's escapes and control bytes taken out: they are
/// given to a model, and may be typed into its terminal), and its log.
pub fn end_words(job: &JobRecord) -> String {
    let took = match (job.started_at, job.finished_at) {
        (Some(a), Some(b)) => format!(", after {} s", (b - a).max(0) / 1000),
        _ => String::new(),
    };
    let mut out = format!("Job `{}` ({}) {}{took}.", job.name, job.job_id, how_it_ended(job));
    let log = job.output_path.as_deref().unwrap_or_default();
    let tail = olo_armada_proto::job_log::plain_text(&read_file_tail_bytes(Path::new(log), 4096));
    let last: Vec<&str> = tail.lines().filter(|l| !l.trim().is_empty()).collect();
    let last = &last[last.len().saturating_sub(8)..];
    if !last.is_empty() {
        out.push_str("\nIts last lines:");
        for line in last {
            out.push_str("\n  ");
            out.push_str(&line.chars().take(300).collect::<String>());
        }
    }
    // (Its file, on a terminal, holds what a person's pane shows: its terminal's bytes, each
    // line ending CR LF, colours and lines drawn again in it. `oa job log` gives its words.)
    if !log.is_empty() && job.tty {
        out.push_str(&format!("\nIts whole log: `oa job log {0}` (its file, {log}, holds its terminal's bytes as a person's pane shows them; `oa job show {0}` for the rest).", job.job_id));
    } else if !log.is_empty() {
        out.push_str(&format!("\nIts whole log: {log} (`oa job log {0}`; `oa job show {0}` for the rest).", job.job_id));
    }
    out
}

/// `text` as words alone: a terminal's escapes (CSI, OSC, strings, the rest) and control
/// bytes but tab and line ends taken out, a carriage return a line end. (A job's end as
/// told, and every string of `oa prune`'s list: words not the daemon's own, put in front of
/// a person.)
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for n in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' || (n == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                Some(' '..='/') => {
                    while chars.next_if(|n| (' '..='/').contains(n)).is_some() {}
                    chars.next();
                }
                _ => {}
            },
            '\r' if chars.peek() != Some(&'\n') => out.push('\n'),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Whether a job could start: its folder there, and its program (found on `path` where its
/// name has no `/`, else from its folder). Said in words where it couldn't; `whose_path`
/// says whose `path` is ("its agent's", "the daemon's").
pub fn start_check(cwd: &str, command: &[String], path: Option<&str>, whose_path: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let folder = Path::new(cwd);
    if !folder.is_dir() {
        return Err(format!("its folder `{cwd}` isn't there"));
    }
    let program = command.first().map(String::as_str).unwrap_or_default();
    let runnable = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if program.contains('/') {
        if !runnable(&folder.join(program)) {
            return Err(format!("its program `{program}` isn't there, or can't be run (from its folder `{cwd}`)"));
        }
    } else if !path.unwrap_or_default().split(':').filter(|d| d.starts_with('/')).any(|d| runnable(&Path::new(d).join(program))) {
        return Err(format!("its program `{program}` isn't on {whose_path} PATH"));
    }
    Ok(())
}

/// `command` made ready to start as a job is: in `cwd`, with no input, in a process group of
/// its own, and with nothing of the daemon's open but what its caller gives it for its
/// output (`fds::command`: a job started while the daemon handed itself over took every
/// terminal and socket it had). An agent's (`agents`) is started under the daemon's init
/// with its agent's environment alone, and ends, all of it, if the thread that starts it
/// does (its init's parent-death signal). The daemon's main thread starts jobs
/// so they survive exec. A pin's source stays tied to its worker.
pub(crate) fn job_command(command: &[String], cwd: &str, agents: Option<&AgentsJob>) -> Command {
    let init = agents.and_then(|a| a.init.as_ref());
    let mut cmd = match init {
        Some(init) => {
            let mut cmd = olo_armada_proto::fds::command(init);
            cmd.arg("agent-init").arg("--").args(command);
            cmd
        }
        None => {
            let mut cmd = olo_armada_proto::fds::command(&command[0]);
            cmd.args(&command[1..]);
            cmd
        }
    };
    cmd.current_dir(cwd);
    if let Some(agents) = agents {
        cmd.env_clear().envs(&agents.env);
    }
    cmd.stdin(Stdio::null());
    let under_init = init.is_some();
    // SAFETY: getpid has no preconditions.
    let parent = unsafe { libc::getpid() };
    // SAFETY: between fork and exec only async-signal-safe calls: setpgid, prctl and getppid.
    unsafe {
        cmd.pre_exec(move || {
            libc::setpgid(0, 0);
            if under_init {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0);
                if libc::getppid() != parent {
                    return Err(std::io::Error::other("the daemon ended"));
                }
            }
            Ok(())
        });
    }
    cmd
}

/// Why a job's process couldn't be started, in words: its folder or its program not there,
/// or not to be run.
fn start_failed(job: &JobRecord, e: &std::io::Error) -> String {
    let program = job.command.first().map(String::as_str).unwrap_or_default();
    match e.kind() {
        std::io::ErrorKind::NotFound if !Path::new(&job.cwd).is_dir() => format!("its folder `{}` isn't there", job.cwd),
        std::io::ErrorKind::NotFound => format!("its program `{program}` isn't there (not found on its PATH)"),
        std::io::ErrorKind::PermissionDenied => format!("its program `{program}`, or its folder `{}`, may not be run or entered", job.cwd),
        _ => format!("`{program}` couldn't be started: {e}"),
    }
}

pub(crate) fn no_job(job_id: &str) -> String {
    format!("No job `{job_id}` on this host. Check the host and look up the id with `oa job list TREE --all`.")
}

/// How a job that has ended ended, in words: "succeeded", "failed (exit 3)", "was
/// cancelled by builder-1", "couldn't start: …".
pub fn how_it_ended(job: &JobRecord) -> String {
    if let Some(why) = &job.start_error {
        return format!("couldn't start: {why}");
    }
    if let Some(why) = &job.end_unknown {
        return format!("ended {why}");
    }
    let code = job.exit_code.map_or_else(|| "-".to_owned(), |c| c.to_string());
    match job.status {
        JobStatus::Succeeded => "succeeded (exit 0)".into(),
        JobStatus::Cancelled => match &job.cancelled_by {
            Some(by) => format!("was cancelled by {by}"),
            None => "was cancelled".into(),
        },
        _ => match job.signal {
            Some(sig) => format!("failed: ended by signal {sig} ({}, exit {code})", signal_name(sig)),
            None => format!("failed (exit {code})"),
        },
    }
}

fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGABRT => "SIGABRT",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGTERM => "SIGTERM",
        _ => "a signal",
    }
}

/// A job's log, opened to write as the daemon may: a regular file, never one a link names
/// nor a pipe. (An agent's logs are in a folder it may write: a link there named
/// as its log had the daemon truncate and write any file of the account's, and a pipe kept
/// the job's thread waiting for a reader.) `fresh`: emptied, for a job's first attempt.
fn open_log(path: &Path, fresh: bool) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let f = OpenOptions::new().create(true).append(true).mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(path)?;
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("the job's log isn't a file"));
    }
    if fresh {
        f.set_len(0)?;
    }
    Ok(f)
}

/// What went wrong, as a job's log says it (where it may: [`open_log`]).
fn write_log(path: &Path, text: &str) {
    if let Ok(mut f) = open_log(path, true) {
        let _ = std::io::Write::write_all(&mut f, text.as_bytes());
    }
}

fn read_file_tail(path: &Path, max_bytes: u64) -> String {
    String::from_utf8_lossy(&read_file_tail_bytes(path, max_bytes)).into_owned()
}

fn read_file_tail_bytes(path: &Path, max_bytes: u64) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt as _;
    // (A regular file, not one a link names: what is read is told in the job's events.)
    let Ok(mut f) = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(path) else {
        return Vec::new();
    };
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len > max_bytes {
        let _ = f.seek(SeekFrom::Start(len - max_bytes));
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    buf
}

/// A job's lock, taken once it is its turn: false where it was cancelled first.
fn acquire_lock(coord: &(StdMutex<CoordState>, Condvar), db: &Db, lock_name: &str, job_id: &str) -> bool {
    matches!(take_lock(coord, db, lock_name, job_id, None, &|st| st.cancelled.contains(job_id)), Waited::Taken)
}

/// Lock `lock_name` given back by `holder`, where it holds it.
fn release_lock(coord: &(StdMutex<CoordState>, Condvar), db: &Db, lock_name: &str, holder: &str) {
    let (mu, cv) = coord;
    let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((held, _)) = st.locks.get_mut(lock_name)
        && held.as_deref() == Some(holder)
    {
        *held = None;
        save_locks(db, &st);
        slots_changed(&st);
    }
    cv.notify_all();
}

/// A job's place in slot `slot_name`, its tree's own first where it has one: taken once it is
/// its turn, false where it was cancelled first (nothing then held).
fn acquire_slot(coord: &(StdMutex<CoordState>, Condvar), db: &Db, tree: &str, slot_name: &str, job_id: &str) -> bool {
    let names = levels(&coord.0.lock().unwrap_or_else(|e| e.into_inner()), Some(tree), slot_name);
    let mut taken: Vec<&String> = Vec::new();
    for name in &names {
        // (A job asks one place, and a slot has at least one: never too many.)
        if !matches!(take_slot(coord, db, name, job_id, 1, None, &|st| st.cancelled.contains(job_id)), Waited::Taken) {
            for name in taken {
                release_slot(coord, db, name, job_id);
            }
            return false;
        }
        taken.push(name);
    }
    true
}

/// Slot `slot_name`'s places `holder` holds given back, saved under the runner's lock (as
/// every change to the slots is: [`JobRunner`]).
fn release_slot(coord: &(StdMutex<CoordState>, Condvar), db: &Db, slot_name: &str, holder: &str) {
    release_slot_for(coord, db, slot_name, holder, None);
}

fn release_slot_for(coord: &(StdMutex<CoordState>, Condvar), db: &Db, slot_name: &str, holder: &str, agent: Option<&str>) -> bool {
    let (mu, cv) = coord;
    let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
    let key = (slot_name.to_owned(), holder.to_owned());
    if let Some(id) = agent && st.slot_agents.get(&key).is_some_and(|(_, _, owner)| owner != id) {
        return false;
    }
    st.slot_agents.remove(&key);
    st.askers.remove(&key);
    let changed = match st.slots.get_mut(slot_name) {
        Some(entry) if entry.1.iter().any(|h| h == holder) => {
            entry.1.retain(|h| h != holder);
            let _ = db.save_slot(&slot_info(slot_name, entry));
            true
        }
        _ => false,
    };
    if changed {
        slots_changed(&st);
    }
    cv.notify_all();
    true
}

/// The slots or the locks changed (a place taken or given back, a queue's, a size): said to
/// who shows them ([`ServerPush::SlotsChanged`]), under the runner's lock.
fn slots_changed(st: &CoordState) {
    if let Some(push) = &st.push {
        let _ = crate::engine::send_push_subs(push, &ServerPush::SlotsChanged, |_| true);
    }
}

/// Each slot's askers whose process has ended taken off its queue, and what they held given
/// back (saved): whether any was. (A pidfd reads as ready once its process has ended.)
fn free_askers_gone(st: &mut CoordState, db: &Db) -> bool {
    let gone: Vec<(String, String)> = st
        .askers
        .iter()
        .filter(|(_, fd)| {
            let mut ready = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one pollfd of ours, not waited on.
            let ended = unsafe { libc::poll(&mut ready, 1, 0) };
            ended > 0
        })
        .map(|(key, _)| key.clone())
        .collect();
    for (slot_name, holder) in &gone {
        st.askers.remove(&(slot_name.clone(), holder.clone()));
        st.slot_agents.remove(&(slot_name.clone(), holder.clone()));
        if let Some((cap, held, q)) = st.slots.get_mut(slot_name) {
            held.retain(|h| h != holder);
            q.retain(|h| h != holder);
            let _ = db.save_slot(&SlotInfo { name: slot_name.clone(), capacity: *cap, held_by: held.clone(), queued: q.iter().cloned().collect(), holders: Vec::new(), waiting: Vec::new() });
        }
        tracing::info!("slot `{slot_name}`: {holder}'s process has ended; its place given back");
    }
    if !gone.is_empty() {
        slots_changed(st);
    }
    !gone.is_empty()
}

fn mark_cancelled(coord: &(StdMutex<CoordState>, Condvar), db: &Db, push_tx: &crate::engine::PushSubs, job: &mut JobRecord) {
    job.cancelled_by = coord.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled_by.remove(&job.job_id);
    job.status = JobStatus::Cancelled;
    job.finished_at = Some(now_ms());
    let _ = db.save_job(job);
    emit_event(db, push_tx, &job.tree_id, job.requested_by.as_deref(), EventKind::JobFinished, format!("job `{}` {}", job.name, how_it_ended(job)), serde_json::to_value(&*job).unwrap_or_default());
    given(ended(coord, job));
}

fn emit_event(db: &Db, push_tx: &crate::engine::PushSubs, tree_id: &str, handle: Option<&str>, kind: EventKind, summary: String, payload: serde_json::Value) {
    if let Ok(ev) = db.append_event(tree_id, None, handle, kind, summary, payload, None) {
        let _ = crate::engine::send_push_subs(push_tx, &ServerPush::Event(ev), |_| true);
    }
}

/// A job's process group asked to end, and killed if it hasn't two seconds on.
fn end_group(coord: &Arc<(StdMutex<CoordState>, Condvar)>, job_id: &str, pgid: libc::pid_t) {
    unsafe {
        if libc::kill(-pgid, libc::SIGTERM) != 0 {
            let _ = libc::kill(pgid, libc::SIGTERM);
        }
    }
    let coord = coord.clone();
    let jid = job_id.to_owned();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        let still_running = coord.0.lock().unwrap_or_else(|e| e.into_inner()).running_pgids.get(&jid).copied() == Some(pgid);
        if still_running {
            // (Everything below it first, an agent's job's init last: while that lives, what
            // is orphaned as the rest are killed comes back to it, and is found.)
            olo_armada_pty::tree::kill_descendants(pgid);
            unsafe {
                if libc::kill(-pgid, libc::SIGKILL) != 0 {
                    let _ = libc::kill(pgid, libc::SIGKILL);
                }
            }
        }
    });
}

/// The places `build` starts with on a computer of `processors` and `memory` bytes: one
/// for two processors, but no more than one for 4 GiB, and one at least (a slot of none
/// lets nobody in: every build on a small host would wait for ever).
pub(crate) fn first_build_places(processors: usize, memory: u64) -> u32 {
    let by_processors = (processors / 2) as u64;
    let by_memory = memory / (4 << 30);
    by_processors.min(by_memory).clamp(1, olo_armada_proto::MOST_SLOT_PLACES.into()) as u32
}

/// [`first_build_places`] of this computer, as its processors are this process's to use.
fn build_places_here() -> u32 {
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    // SAFETY: sysconf reads two of the system's numbers; nothing is passed to it.
    let (pages, page) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
    first_build_places(processors, (pages.max(0) as u64).saturating_mul(page.max(0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A job cancelled the moment it is started is cancelled, however the cancel falls
    /// against its process starting: before it (never started), after it (ended), or
    /// in between (it was left to run to its own end, 30 s here, and a wait for it gave
    /// up with it still "Running").
    #[test]
    fn a_job_cancelled_as_it_starts_is_cancelled() {
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let runner = JobRunner::new(db, dir.clone(), Arc::new(olo_sync::Mutex::new(Vec::new())), Arc::new(PtyManager::new()));
        for round in 0..16u64 {
            let job = runner
                .submit(
                    "t1".into(),
                    Some("lead".into()),
                    format!("sleep-{round}"),
                    vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
                    "/var/tmp".into(),
                    None,
                    None,
                    None,
                    false,
                    None,
                    None,
                    false,
                    None,
                )
                .unwrap();
            // (A little later each round: the cancel lands on every side of the start.)
            std::thread::sleep(Duration::from_micros(round * 400));
            runner.cancel(&job.job_id);
            let ended = runner.wait_job(&job.job_id, 8).unwrap();
            assert_eq!(ended.status, JobStatus::Cancelled, "round {round}");
        }
    }

    /// A job takes none of the daemon's descriptors: while the daemon hands itself to its
    /// next build, every terminal's and socket's is open across exec, and a job started then
    /// took them all.
    #[test]
    fn a_job_takes_none_of_the_daemons_descriptors() {
        use std::os::fd::AsRawFd as _;
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let runner = JobRunner::new(db, dir.clone(), Arc::new(olo_sync::Mutex::new(Vec::new())), Arc::new(PtyManager::new()));
        // (One of the daemon's, open across exec, at a number nothing else of the tests' has.)
        let held = std::fs::File::open("/dev/null").unwrap();
        // SAFETY: a copy of a descriptor of ours at the first free number from 300.
        let fd = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_DUPFD, 300) };
        assert!(fd >= 300);
        let listed = dir.join("fds");
        let script = format!("for f in /proc/self/fd/*; do echo ${{f##*/}}; done > {}", listed.display());
        let job = runner.submit("t1".into(), Some("lead".into()), "fds".into(), vec!["/bin/sh".into(), "-c".into(), script], "/var/tmp".into(), None, None, None, false, None, None, false, None).unwrap();
        let ended = runner.wait_job(&job.job_id, 10).unwrap();
        // SAFETY: the copy made above, ours to close.
        unsafe { libc::close(fd) };
        assert_eq!(ended.status, JobStatus::Succeeded);
        let fds = std::fs::read_to_string(&listed).unwrap();
        assert!(!fds.lines().any(|l| l.trim() == fd.to_string()), "the job had the daemon's descriptor {fd}: {fds}");
    }

    /// A job's record as the daemon keeps it: `id`, asked for by `by`, as `status` says.
    fn a_job(id: &str, by: &str, status: JobStatus) -> JobRecord {
        JobRecord {
            job_id: id.into(),
            tree_id: "t1".into(),
            requested_by: Some(by.into()),
            name: id.into(),
            command: vec!["true".into()],
            cwd: "/var/tmp".into(),
            lock_name: None,
            slot_name: None,
            status,
            exit_code: None,
            output_path: None,
            summary: None,
            retry_on_capacity: false,
            retries: 0,
            created_at: now_ms(),
            started_at: None,
            finished_at: None,
            signal: None,
            start_error: None,
            cancelled_by: None,
            quiet: false,
            pid: None,
            pid_started: None,
            end_unknown: None, rerun_by: None, rerun_of: None, cancel_asked: false, tty: false, asking: false, archived_at: None, archived_by: None,
        }
    }

    /// A tree keeps its ended jobs, and their logs, for its retention and no longer, and
    /// never purges one still running however old; what it took is said in one event. (Before:
    /// nothing ended them, and logs gathered in agents' folders for good.)
    #[test]
    fn a_tree_keeps_its_jobs_for_its_retention_alone() {
        let dir = crate::engine::tests::TestDir::make("olo-jobs-", "", usize::MAX, None);
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let runner = JobRunner::new(db.clone(), dir.clone(), Arc::new(olo_sync::Mutex::new(Vec::new())), Arc::new(PtyManager::new()));
        db.upsert_tree(&olo_armada_proto::TreeManifest { tree_id: "t1".into(), name: "T".into(), root_cwd: "/var/tmp".into(), retention_days: 1, ..Default::default() }).unwrap();
        let (now, day) = (now_ms(), 86_400_000);
        for (id, status, ended) in [("old", JobStatus::Succeeded, Some(now - 2 * day)), ("recent", JobStatus::Failed, Some(now - day / 24)), ("running", JobStatus::Running, None)] {
            let log = dir.join(format!("{id}.log"));
            std::fs::write(&log, "output\n").unwrap();
            let record = JobRecord { created_at: now - 3 * day, finished_at: ended, output_path: Some(log.display().to_string()), ..a_job(id, "lead", status) };
            db.save_job(&record).unwrap();
        }
        runner.purge_past_retention();
        assert!(db.get_job("old").unwrap().is_none(), "an ended job past its tree's retention was kept");
        assert!(!dir.join("old.log").exists(), "its log was kept");
        for kept in ["recent", "running"] {
            assert!(db.get_job(kept).unwrap().is_some(), "{kept} was purged");
            assert!(dir.join(format!("{kept}.log")).exists(), "{kept}'s log was removed");
        }
        let said = db.list_events_since("t1", 0, &[EventKind::DaemonNotice], 10).unwrap();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].summary.contains("removed 1 job (1 log)"), "{}", said[0].summary);
    }

    /// A daemon started in place of one that went (an update: the same process) waits again
    /// for a person's job still running, and gives its own end; an agent's from a build
    /// that didn't hand it over is ended, nothing of it left running, and said to have ended
    /// as the daemon was updated; one still waiting its turn is started, once. (Before: each
    /// forgotten, `Running` for good, and its places with it.)
    #[test]
    fn jobs_running_as_the_daemon_went_are_taken_up_or_said_to_have_ended() {
        const HANG_GUARD_SECS: u64 = 75;
        let dir = crate::engine::tests::TestDir::make("olo-jobs-", "", usize::MAX, None);
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let saved = |id: &str, by: &str, pid: i32| {
            let record = JobRecord { pid: Some(pid), pid_started: proc_start(pid).map(|(at, _)| at), started_at: Some(now_ms()), ..a_job(id, by, JobStatus::Running) };
            db.save_job(&record).unwrap();
        };
        // All three commands wait for EOF. The gate stays open through
        // take_up, even if the test loses its turn just before the call.
        let (input, gate) = pipe().unwrap();
        let running = |id: &str, by: &str, script: &str| {
            // (Its `Child` dropped unwaited: the runner waits for it, as a daemon's next image
            // does. In a group of its own, as a job is.)
            let pid = Command::new("sh").args(["-c", script]).stdin(input.try_clone().unwrap()).process_group(0).spawn().unwrap().id() as i32;
            saved(id, by, pid);
            pid
        };
        running("persons", "@olo-test", "read line; exit 7");
        let agents = running("agents", "builder-1", "read line");
        let waited = dir.join("waited");
        db.save_job(&JobRecord { command: vec!["/bin/sh".into(), "-c".into(), format!("echo >> {}", waited.display())], output_path: Some(dir.join("waiting.log").to_string_lossy().into_owned()), ..a_job("waiting", "@olo-test", JobStatus::Queued) }).unwrap();
        // (A person's job a daemon stopped left running: no child of this process, its
        // shell gone and it handed on; holding a place of the build slot.)
        // Save stdin before the shell redirects its background job to /dev/null.
        let out = Command::new("sh").args(["-c", "exec 3<&0; cat <&3 >/dev/null 2>&1 & echo $!"]).stdin(input).output().unwrap();
        let outlived: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        db.save_job(&JobRecord { pid: Some(outlived), pid_started: proc_start(outlived).map(|(at, _)| at), started_at: Some(now_ms()), slot_name: Some("build".into()), ..a_job("outlived", "@olo-test", JobStatus::Running) }).unwrap();
        db.save_slot(&SlotInfo { name: "build".into(), capacity: 4, held_by: vec!["outlived".into()], queued: Vec::new(), holders: Vec::new(), waiting: Vec::new() }).unwrap();
        // (One that had ended as the daemon went, its place not given back yet: saved ended,
        // then given back, and the exec came between.)
        db.save_job(&JobRecord { slot_name: Some("done".into()), ..a_job("ended", "@olo-test", JobStatus::Succeeded) }).unwrap();
        db.save_slot(&SlotInfo { name: "done".into(), capacity: 1, held_by: vec!["ended".into()], queued: Vec::new(), holders: Vec::new(), waiting: Vec::new() }).unwrap();
        // (And one whose process ended while no daemon was there to see it.)
        let gone = Command::new("true").spawn().unwrap();
        let gone_pid = gone.id() as i32;
        let _ = gone.wait_with_output();
        db.save_job(&JobRecord { pid: Some(gone_pid), pid_started: Some(1), started_at: Some(now_ms()), ..a_job("gone", "@olo-test", JobStatus::Running) }).unwrap();

        let runner = JobRunner::new(db.clone(), dir.clone(), Arc::new(olo_sync::Mutex::new(Vec::new())), Arc::new(PtyManager::new()));
        runner.take_up();
        // (Its place given back at once, not kept 30 s for a job that won't take it back.)
        assert_eq!(runner.list_slots().iter().find(|s| s.name == "done").map(|s| s.held_by.clone()), Some(Vec::new()), "a place kept for a job that had ended");
        // (Still running: nothing says it ended, its place is its own, and it isn't this
        // daemon's to end.)
        assert_eq!(db.get_job("outlived").unwrap().unwrap().status, JobStatus::Running);
        assert_eq!(runner.list_slots().iter().find(|s| s.name == "build").map(|s| s.held_by.clone()), Some(vec!["outlived".to_owned()]));
        assert!(runner.cancel_by("outlived", Some("@olo-test")).is_err());
        drop(gate);
        let after = runner.wait_job("outlived", HANG_GUARD_SECS).unwrap();
        assert!(how_it_ended(&after).starts_with("ended after the daemon that started it was stopped or started again"), "{}", how_it_ended(&after));
        assert!(runner.list_slots().iter().find(|s| s.name == "build").is_some_and(|s| s.held_by.is_empty()));
        assert!(how_it_ended(&db.get_job("gone").unwrap().unwrap()).starts_with("ended while the daemon was away"));
        let persons = runner.wait_job("persons", HANG_GUARD_SECS).unwrap();
        assert_eq!((persons.status, persons.exit_code), (JobStatus::Failed, Some(7)), "{persons:?}");
        let ended = db.get_job("agents").unwrap().unwrap();
        assert_eq!(ended.status, JobStatus::Failed);
        assert!(how_it_ended(&ended).starts_with("ended as the daemon was updated"), "{}", how_it_ended(&ended));
        assert!(!std::path::Path::new(&format!("/proc/{agents}")).exists(), "the agent's job was left running");
        let waiting = runner.wait_job("waiting", HANG_GUARD_SECS).unwrap();
        assert_eq!(waiting.status, JobStatus::Succeeded, "{}", how_it_ended(&waiting));
        assert_eq!(lines(&waited), 1);
    }

    /// A stale handover must not pass off another process's exit as
    /// the job's, or give it the agent's socket rights.
    #[test]
    fn an_agents_job_must_match_the_child_that_was_handed_over() {
        const HANG_GUARD_SECS: u64 = 75;
        let path = std::env::temp_dir().join(new_id());
        std::fs::create_dir(&path).unwrap();
        let dir = crate::engine::tests::TestDir(path);
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let mut handed = AgentChildren::new();
        for name in ["pid", "start", "gone"] {
            // A direct child whose real exit would be success. Only the
            // runner reaps it, except for one that has already gone.
            let mut child = Command::new("true").process_group(0).spawn().unwrap();
            let pid = child.id() as i32;
            let at = proc_start(pid).unwrap().0;
            let entry = match name {
                "pid" => (std::process::id() as i32, at),
                "start" => (pid, at + 1),
                _ => {
                    child.wait().unwrap();
                    (pid, at)
                }
            };
            handed.insert(name.into(), entry);
            db.save_job(&JobRecord { pid: Some(pid), pid_started: Some(at), ..a_job(name, "sam", JobStatus::Running) }).unwrap();
        }
        let runner = runner_on(&db, &dir);
        runner.adopt_agent_children(handed);
        for id in ["pid", "start", "gone"] {
            let pid = db.get_job(id).unwrap().unwrap().pid.unwrap();
            assert!(runner.agents_job(pid).is_none(), "{id} got sam's socket rights");
        }
        runner.take_up();
        for id in ["pid", "start", "gone"] {
            let job = runner.wait_job(id, HANG_GUARD_SECS).unwrap();
            assert_eq!((job.status, job.exit_code), (JobStatus::Failed, None), "{job:?}");
            assert!(how_it_ended(&job).starts_with("ended as the daemon was updated"), "{job:?}");
        }
    }

    /// The daemon saved the cancel, then executed its next build before
    /// it could signal the group. Without that signal the command reads
    /// EOF and succeeds, even though its record says Cancelled.
    #[test]
    fn a_cancel_saved_before_exec_reaches_the_inherited_agent_job() {
        const HANG_GUARD_SECS: u64 = 75;
        let path = std::env::temp_dir().join(new_id());
        std::fs::create_dir(&path).unwrap();
        let dir = crate::engine::tests::TestDir(path);
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        // The runner reaps the child by PID, as it does after exec.
        let (input, gate) = pipe().unwrap();
        let pid = Command::new("cat").stdin(input).process_group(0).spawn().unwrap().id() as i32;
        let at = proc_start(pid).unwrap().0;
        db.save_job(&JobRecord { pid: Some(pid), pid_started: Some(at), ..a_job("copy", "sam", JobStatus::Running) }).unwrap();
        db.ask_cancel("copy", Some("@dana")).unwrap();
        let runner = runner_on(&db, &dir);
        runner.adopt_agent_children(AgentChildren::from([("copy".into(), (pid, at))]));
        runner.take_up();
        drop(gate);
        let job = runner.wait_job("copy", HANG_GUARD_SECS).unwrap();
        assert_eq!(job.status, JobStatus::Cancelled, "{job:?}");
        assert_eq!(job.cancelled_by.as_deref(), Some("@dana"));
        assert_eq!(job.signal, Some(libc::SIGTERM), "{job:?}");
    }

    /// A cancel on the inherited socket needs the job's process group,
    /// which the new daemon learns only when it takes up the job.
    #[test]
    fn a_cancel_before_take_up_ends_the_job_for_its_asker() {
        use std::sync::mpsc;
        const HANG_GUARD: Duration = Duration::from_secs(75);
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let fifo = dir.join("gate");
        assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let gate = OpenOptions::new().read(true).write(true).open(&fifo).unwrap();
        let input = std::fs::File::open(&fifo).unwrap();
        let pid = Command::new("sh").args(["-c", "read line || exit 0"]).stdin(input).process_group(0).spawn().unwrap().id() as i32;
        db.save_job(&JobRecord {
            pid: Some(pid),
            pid_started: proc_start(pid).map(|(at, _)| at),
            started_at: Some(now_ms()),
            ..a_job("left", "@sam", JobStatus::Running)
        }).unwrap();
        let runner = Arc::new(runner_on(&db, &dir));
        let (arrived, before) = mpsc::channel();
        runner.coord.0.lock().unwrap().cancel_arrived = Some(arrived);
        let (done, returned) = mpsc::channel();
        let other = runner.clone();
        let cancelling = std::thread::spawn(move || done.send(other.cancel_by("left", Some("@sam"))).unwrap());
        before.recv_timeout(HANG_GUARD).unwrap();
        runner.take_up();
        returned.recv_timeout(HANG_GUARD).unwrap().unwrap();
        cancelling.join().unwrap();
        // A missed cancel lets the shell read EOF and succeed.
        drop(gate);
        let end = runner.wait_job("left", HANG_GUARD.as_secs()).unwrap();
        assert_eq!(end.status, JobStatus::Cancelled, "{end:?}");
        assert_eq!(end.cancelled_by.as_deref(), Some("@sam"));
        assert!(end.signal.is_some(), "{end:?}");
    }

    /// A log follower can arrive on an inherited socket before the daemon
    /// takes up the job. It must see the same end as an ordinary waiter.
    #[test]
    fn an_early_follower_gets_the_end_of_a_job_left_by_the_previous_build() {
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let job = JobRecord {
            cwd: dir.to_string_lossy().into_owned(),
            output_path: Some(dir.join("test.log").to_string_lossy().into_owned()),
            command: vec!["/bin/sh".into(), "-c".into(), "exit 17".into()],
            ..a_job("test", "@sam", JobStatus::Queued)
        };
        db.save_job(&job).unwrap();
        let runner = runner_on(&db, &dir);
        let end = runner.on_end("test").expect("the job is still queued");
        runner.take_up();
        const HANG_GUARD_SECS: u64 = 75;
        assert_eq!(runner.wait_job("test", HANG_GUARD_SECS).unwrap().exit_code, Some(17));
        // A sibling test can fork with the writer open until its exec.
        let mut fd = libc::pollfd { fd: end.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd holding our pipe's read end.
        assert_eq!(unsafe { libc::poll(&mut fd, 1, (HANG_GUARD_SECS * 1000) as i32) }, 1);
        assert_ne!(fd.revents & libc::POLLHUP, 0);
    }

    /// A runner of the daemon's jobs on `db`, as a build of it has.
    fn runner_on(db: &Arc<Db>, dir: &Path) -> JobRunner {
        JobRunner::new(db.clone(), dir.to_path_buf(), Arc::new(olo_sync::Mutex::new(Vec::new())), Arc::new(PtyManager::new()))
    }

    /// The daemon's exec, as its next build sees it: its jobs held for good, and what the
    /// first build's threads do from where they are never done.
    fn exec(hold: UpdateHold) {
        std::mem::forget(hold);
    }

    /// Job `name` asked of `runner` by `by` (an agent's where `agents` says so): `script`, by
    /// the shell.
    fn ask(runner: &JobRunner, name: &str, by: &str, script: &str, retry: bool, agents: Option<AgentsJob>) -> JobRecord {
        runner.submit("t1".into(), Some(by.into()), name.into(), vec!["/bin/sh".into(), "-c".into(), script.into()], "/var/tmp".into(), None, None, None, retry, agents, None, false, None).unwrap()
    }

    /// Job `name` asked of `runner` by a person, on a terminal of its own (B-2): `script`, by
    /// the shell.
    fn ask_tty(runner: &JobRunner, name: &str, script: &str) -> JobRecord {
        runner.submit("t1".into(), Some("@olo-test".into()), name.into(), vec!["/bin/sh".into(), "-c".into(), script.into()], "/var/tmp".into(), None, None, None, false, None, None, false, Some(OnTerminal { init: None })).unwrap()
    }

    /// The agents a test's jobs are asked by, each its record in `db`: the runner saves an
    /// agent's job only while its agent is there.
    fn agents_in(db: &Db, handles: &[&str]) {
        for &handle in handles {
            db.insert_agent(&olo_armada_proto::AgentManifest::minimal("t1", handle, olo_armada_proto::CliKind::Command, "/var/tmp")).unwrap();
        }
    }

    /// An agent's job's init and environment, as a test has them (no init).
    fn agents_job() -> AgentsJob {
        AgentsJob { init: None, env: [("PATH".to_owned(), "/usr/bin:/bin".to_owned())].into() }
    }

    /// How many lines file `path` has: how many times a job ran, where each run writes one.
    fn lines(path: &Path) -> usize {
        std::fs::read_to_string(path).map_or(0, |s| s.lines().count())
    }

    /// Waits till `pid` has ended and isn't waited for (a zombie), `secs` at most.
    fn ended_unwaited_within(pid: libc::pid_t, secs: u64) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if olo_armada_pty::ended_unwaited(pid, false).is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Job `id`'s record once `what` says of it, `secs` at most.
    fn record_when(db: &Db, id: &str, secs: u64, what: impl Fn(&JobRecord) -> bool) -> JobRecord {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            let job = db.get_job(id).unwrap().unwrap();
            if what(&job) || Instant::now() > end {
                return job;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A job asked as the daemon is updated (its jobs held), and one whose start was under
    /// way as the update went on without it (its process made and held at its gate, its
    /// number not saved; one on a terminal too, held at its terminal's gate, its terminal not
    /// kept to be handed over), are each started by the next build, once, under their own
    /// record, on a terminal where it was asked on one;
    /// nothing of the cut start ran, and the update said what it went on without, in the
    /// job's project. An agent's is started with its agent's init and environment, made
    /// again; one whose agent is gone is said so; one cancelled while it waited isn't
    /// started. (Before: one asked then "couldn't start: the daemon went while it waited its
    /// turn", and one cut in its start "ended while the daemon was away" while its process
    /// ran on, nobody's.)
    #[test]
    fn jobs_asked_or_starting_as_the_daemon_is_updated_are_started_once_by_its_next_build() {
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let ran = |name: &str| dir.join(format!("ran-{name}"));
        let once = |name: &str| format!("echo >> {}", ran(name).display());
        agents_in(&db, &["builder-1", "builder-2"]);
        let old = runner_on(&db, &dir);
        // (One on a terminal too, its process held at its terminal's gate: B-2's.)
        for name in ["starting", "starting-tty"] {
            old.hold_at(name, Point::Made);
            old.hold_at(name, Point::LeftAtGate);
        }
        let starting = ask(&old, "starting", "@olo-test", &once("starting"), false, None);
        let on_terminal = ask_tty(&old, "starting-tty", &format!("test -t 0 && {}", once("starting-tty")));
        for name in ["starting", "starting-tty"] {
            assert!(old.reached(name, Point::Made, 10), "{name}: its process wasn't made");
        }
        let hold = old.hold_for_update(Arc::new(|| {}));
        assert_eq!(hold.under_way(), 2, "the starts under way weren't counted");
        // (Asked while held: answered, and saved still to start.)
        let asked = ask(&old, "asked", "@olo-test", &once("asked"), false, None);
        let agents = ask(&old, "agents", "builder-1", &once("agents"), false, Some(agents_job()));
        let gone = ask(&old, "gone", "builder-2", &once("gone"), false, Some(agents_job()));
        let cancelled = ask(&old, "cancelled", "@olo-test", &once("cancelled"), false, None);
        old.cancel(&cancelled.job_id);
        hold.went_on_without(Duration::from_secs(10));
        // (Let go now, its process ends at its gate: the update went on without its start.)
        for name in ["starting", "starting-tty"] {
            old.let_go(name, Point::Made);
            assert!(old.reached(name, Point::LeftAtGate, 10), "{name}: a start the update went on without was let through its gate");
        }
        assert!(old.ptys.job_get(&on_terminal.job_id).is_none(), "the terminal of a start left at its gate was kept, to be handed over");
        exec(hold);

        let next = runner_on(&db, &dir);
        next.on_agents_job(Arc::new(|job: &JobRecord| (job.requested_by.as_deref() == Some("builder-1")).then(agents_job)));
        next.take_up();
        for job in [&starting, &on_terminal, &asked, &agents] {
            let ended = next.wait_job(&job.job_id, 10).unwrap();
            assert_eq!(ended.status, JobStatus::Succeeded, "{}: {}", job.name, how_it_ended(&ended));
            assert_eq!(lines(&ran(&job.name)), 1, "{} ran other than once", job.name);
        }
        let gone = db.get_job(&gone.job_id).unwrap().unwrap();
        assert_eq!(how_it_ended(&gone), "couldn't start: its agent, builder-2, is gone");
        let cancelled = db.get_job(&cancelled.job_id).unwrap().unwrap();
        assert_eq!(cancelled.status, JobStatus::Cancelled);
        assert_eq!((lines(&ran("gone")), lines(&ran("cancelled"))), (0, 0), "a job that wasn't to start ran");
        assert_eq!(db.list_jobs("t1", Default::default()).unwrap().len(), 6, "a job was saved again");
        let said = db.list_events_since("t1", 0, &[EventKind::DaemonNotice], 10).unwrap();
        assert!(said.iter().any(|e| e.summary.starts_with("job `starting` was starting as the daemon was updated") && e.summary.contains("nothing of this start of it ran")), "{said:?}");
    }

    /// A start the update went on without is started again by this build, once, where the
    /// update is let go (its exec failed) as its process ends at its gate. (Told by a second
    /// look at the update's mark, which letting it go clears, it failed "spawn error:
    /// Operation canceled".)
    #[test]
    fn a_start_left_at_its_gate_is_started_again_where_the_update_is_let_go() {
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let ran = dir.join("ran");
        let runner = runner_on(&db, &dir);
        runner.hold_at("starting", Point::Made);
        runner.hold_at("starting", Point::LeftAtGate);
        let starting = ask(&runner, "starting", "@olo-test", &format!("echo >> {}", ran.display()), false, None);
        assert!(runner.reached("starting", Point::Made, 10), "its process wasn't made");
        let hold = runner.hold_for_update(Arc::new(|| {}));
        hold.went_on_without(Duration::from_secs(10));
        runner.let_go("starting", Point::Made);
        assert!(runner.reached("starting", Point::LeftAtGate, 10), "a start the update went on without was let through its gate");
        drop(hold);
        runner.let_go("starting", Point::LeftAtGate);
        let ended = runner.wait_job(&starting.job_id, 10).unwrap();
        assert_eq!(ended.status, JobStatus::Succeeded, "{}", how_it_ended(&ended));
        assert_eq!(lines(&ran), 1, "it ran other than once");
    }

    /// A cancel asked as a job ends never undoes its end: the end saved while the cancel is
    /// held before its write, the record stays ended, with its own code, and its waiter is
    /// answered. (Read and written back whole, the cancel put back "running" for good: no
    /// code, `oa job wait` waiting out its time, and the next build calling a job that had
    /// succeeded cancelled.)
    #[test]
    fn a_cancel_asked_as_a_job_ends_keeps_its_end() {
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let runner = runner_on(&db, &dir);
        runner.hold_at("ending", Point::Finishing);
        let job = ask(&runner, "ending", "@olo-test", "exit 0", false, None);
        assert!(runner.reached("ending", Point::Finishing, 10), "its end never came");
        runner.hold_at(&job.job_id, Point::Cancelling);
        // (A failure in the scope lets every hold go as it unwinds, before the scope waits
        // for its threads. The cancel held at its write was otherwise waited for for good:
        // with descriptors scarce the test failed in it and ran on till it was ended by hand.)
        struct LetGoFailing<'a>(&'a JobRunner);
        impl Drop for LetGoFailing<'_> {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    self.0.let_go_all();
                }
            }
        }
        std::thread::scope(|s| {
            let _failing = LetGoFailing(&runner);
            let cancelling = s.spawn(|| runner.cancel(&job.job_id));
            assert!(runner.reached(&job.job_id, Point::Cancelling, 10), "the cancel never came to its write");
            runner.let_go("ending", Point::Finishing);
            assert_eq!(record_when(&db, &job.job_id, 10, |j| j.status != JobStatus::Running).status, JobStatus::Succeeded, "its end wasn't saved");
            runner.let_go(&job.job_id, Point::Cancelling);
            cancelling.join().unwrap();
        });
        let kept = db.get_job(&job.job_id).unwrap().unwrap();
        assert_eq!((kept.status, kept.exit_code, kept.finished_at.is_some()), (JobStatus::Succeeded, Some(0), true), "{kept:?}");
        assert_eq!(runner.wait_job(&job.job_id, 10).map(|j| j.status), Ok(JobStatus::Succeeded));
    }

    /// A job whose process ends as the daemon is updated keeps its own end. One that ended
    /// while the update held the jobs has it saved by the update just before its exec: an
    /// agent's among them, which the exec's parent-death signal would end, so the next build
    /// can't tell its end from the exec's; and one on a terminal, whose process its
    /// terminal's reader leaves for its job's thread to wait for (waited for by the reader,
    /// the update found no end to read, and the next build said it ended while the daemon was
    /// away). A person's that ends after that, its process not
    /// waited for till its end is saved, is waited for by the next build, which says its own
    /// code. A cancel asked just before the exec is kept across, and a try still to come of
    /// one retried on capacity is made by the next build. (Before: a person's whose process
    /// was waited for as the exec came "ended while the daemon was away", how unknown; an
    /// agent's "as the daemon was updated"; the cancelled one Failed; the one between its
    /// tries "ended while the daemon was away", its tries cut.)
    #[test]
    fn jobs_ending_as_the_daemon_is_updated_keep_their_own_end() {
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        agents_in(&db, &["builder-1"]);
        let old = runner_on(&db, &dir);
        for name in ["ended", "ended-tty", "agents", "late", "cancelled"] {
            old.hold_at(name, Point::Ended);
        }
        old.hold_at("retried", Point::Retrying);
        let go = dir.join("go");
        // (`late` let go however the test ends, a failed assert included: its job waits for
        // `go`. Its loop also ends once the test's folder is gone, which can be before it
        // looks again, and after 6,000 looks, two minutes or more, where the test program
        // was killed. Left behind, it started 50 processes a second for good.)
        struct LetGo<'a>(&'a Path);
        impl Drop for LetGo<'_> {
            fn drop(&mut self) {
                let _ = std::fs::write(self.0, "");
            }
        }
        let _let_go = LetGo(&go);
        let ended = ask(&old, "ended", "@olo-test", "exit 3", false, None);
        // (One on a terminal: its process left by its terminal's reader for its job's thread
        // to wait for, so the update can still read its end.)
        let ended_tty = ask_tty(&old, "ended-tty", "test -t 0 && exit 6");
        let agents = ask(&old, "agents", "builder-1", "exit 4", false, Some(agents_job()));
        let waits = format!("n=0; while [ ! -e {go} ] && [ -d {dir} ] && [ $n -lt 6000 ]; do sleep 0.02; n=$((n + 1)); done; [ -e {go} ] && exit 5; exit 9", go = go.display(), dir = dir.display());
        let late = ask(&old, "late", "@olo-test", &waits, false, None);
        let cancelled = ask(&old, "cancelled", "@olo-test", "sleep 30", false, None);
        let tries = dir.join("tries");
        let script = format!("echo >> {t}; if [ $(wc -l < {t}) -lt 2 ]; then echo '503 Service Unavailable'; exit 1; fi", t = tries.display());
        let retried = ask(&old, "retried", "@olo-test", &script, true, None);
        for name in ["ended", "ended-tty", "agents"] {
            assert!(old.reached(name, Point::Ended, 10), "{name} didn't end");
        }
        assert!(old.reached("retried", Point::Retrying, 10), "its first try didn't end");
        let running = |id: &str| record_when(&db, id, 10, |job| job.pid.is_some()).pid.unwrap();
        let (late_pid, cancelled_pid) = (running(&late.job_id), running(&cancelled.job_id));

        // (The steps under way waited for as the daemon's update waits for them, its hold
        // taken first and woken as the last ends (`steps_ended`, 10 s): a start's number is
        // saved within its step, which its job's thread ends after, so a record that shows a
        // pid may come before its step's end.)
        let (woke, steps_ended) = std::sync::mpsc::channel();
        let hold = old.hold_for_update(Arc::new(move || {
            let _ = woke.send(());
        }));
        if hold.under_way() > 0 {
            let _ = steps_ended.recv_timeout(Duration::from_secs(10));
        }
        assert_eq!(hold.under_way(), 0);
        hold.last_look();
        // (After the update's last look, before its exec: one ends, one is cancelled.)
        std::fs::write(&go, "").unwrap();
        old.cancel(&cancelled.job_id);
        assert!(ended_unwaited_within(late_pid, 10) && ended_unwaited_within(cancelled_pid, 10), "the two didn't end");
        exec(hold);

        let next = runner_on(&db, &dir);
        next.take_up();
        let mine = |id: &str| next.wait_job(id, 10).unwrap();
        for (job, code) in [(db.get_job(&ended.job_id).unwrap().unwrap(), 3), (db.get_job(&ended_tty.job_id).unwrap().unwrap(), 6), (db.get_job(&agents.job_id).unwrap().unwrap(), 4), (mine(&late.job_id), 5)] {
            assert_eq!((job.status, job.exit_code, job.end_unknown.as_deref()), (JobStatus::Failed, Some(code), None), "{}: {}", job.name, how_it_ended(&job));
        }
        assert_eq!(mine(&cancelled.job_id).status, JobStatus::Cancelled);
        let retried = mine(&retried.job_id);
        assert_eq!((retried.status, retried.retries), (JobStatus::Succeeded, 1), "{}", how_it_ended(&retried));
        assert_eq!(lines(&tries), 2, "its tries weren't two");
        for pid in [late_pid, cancelled_pid] {
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "{pid} was left a zombie");
        }
    }

    #[test]
    fn named_lock_serializes_concurrent_jobs_and_emits_events() {
        let dir = crate::engine::tests::short_test_dir("jobs-test");
        let db = Arc::new(Db::open(dir.join("armada.db")).unwrap());
        let pushes = Arc::new(olo_sync::Mutex::new(Vec::new()));
        let runner = JobRunner::new(db.clone(), dir.clone(), pushes, Arc::new(PtyManager::new()));
        runner.configure_slot("build", 1);

        let log_file = dir.join("order.log");
        let cmd1 = vec!["/bin/sh".into(), "-c".into(), format!("echo A-start >> {}; sleep 0.12; echo A-end >> {}", log_file.display(), log_file.display())];
        let cmd2 = vec!["/bin/sh".into(), "-c".into(), format!("echo B-start >> {}; echo B-end >> {}", log_file.display(), log_file.display())];

        let j1 = runner.submit("t1".into(), Some("lead".into()), "j1".into(), cmd1, "/var/tmp".into(), Some("merge-gate".into()), Some("build".into()), None, false, None, None, false, None).unwrap();
        // (The second asked for once the first holds the lock: its first line is written
        // holding it. A 20 ms sleep in its place was not always long enough for the first's
        // thread to take it, and the second ran first, 1 run of the core's suite in 64.)
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !std::fs::read_to_string(&log_file).is_ok_and(|log| log.starts_with("A-start")) {
            assert!(std::time::Instant::now() < end, "the first job never started");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let j2 = runner.submit("t1".into(), Some("lead".into()), "j2".into(), cmd2, "/var/tmp".into(), Some("merge-gate".into()), Some("build".into()), None, false, None, None, false, None).unwrap();

        let done1 = runner.wait_job(&j1.job_id, 5).unwrap();
        let done2 = runner.wait_job(&j2.job_id, 5).unwrap();
        assert_eq!(done1.status, JobStatus::Succeeded);
        assert_eq!(done2.status, JobStatus::Succeeded);

        let lines: Vec<String> = std::fs::read_to_string(&log_file).unwrap().lines().map(str::to_owned).collect();
        assert_eq!(lines, vec!["A-start", "A-end", "B-start", "B-end"]);

        // Verify cancel actually terminates a long-running job process.
        let sleeper = runner
            .submit("t1".into(), Some("lead".into()), "sleep".into(), vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()], "/var/tmp".into(), None, None, None, false, None, None, false, None)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        runner.cancel(&sleeper.job_id);
        let cancelled = runner.wait_job(&sleeper.job_id, 5).unwrap();
        assert_eq!(cancelled.status, JobStatus::Cancelled);

        let events = db.list_events_since("t1", 0, &[EventKind::JobFinished], 10).unwrap();
        assert_eq!(events.len(), 3);

    }
}
