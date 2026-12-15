//! One admission queue per managed program. A caller owns the right to
//! submit one start. The worker owns its result, even if the caller leaves.
use super::*;
use crate::{ArmadaEngine, pool::managed::{Parked, Roster, Selection, Session, WriterFile}};
use olo_armada_proto::{CliKind, activity::AccountStep};
use crate::{db::quota::{self, Sample, reader}, engine::{check, status}};
use std::{path::{Path, PathBuf}, time::Duration};
use olo_armada_pty::{PtyEvent, PtySession, PtySpawnConfig, session::TerminalEnd};
use std::sync::{Weak, mpsc::{self, Sender, Receiver}};

type Result<T> = std::result::Result<T, String>;
fn closed() -> String {
    "Account Pool cannot verify this program's current runs.".into()
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::engine) struct Source {
    program: CliKind,
    generation: u64,
    id: String,
    sign_in: u64,
}

impl From<Account<'_>> for Source {
    fn from(owner: Account<'_>) -> Self {
        Self { program: owner.program, generation: owner.generation, id: owner.id.into(), sign_in: owner.sign_in }
    }
}

impl Source {
    fn from_roster(program: CliKind, roster: &Roster) -> Result<Self> {
        let account = roster.active().map_err(|_| closed())?;
        Ok(Self { program, generation: roster.generation, id: account.id.clone(), sign_in: account.sign_in })
    }

    fn account(&self) -> Account<'_> {
        Account { program: self.program, generation: self.generation, id: &self.id, sign_in: self.sign_in }
    }

    fn selection<'a>(&'a self, operation: &'a str) -> Selection<'a> {
        Selection { cli: self.program, generation: self.generation, id: &self.id, operation }
    }
}

impl Numbers for Weak<ArmadaEngine> {
    fn next_spawn(&self) -> u64 {
        self.upgrade().map_or(0, |engine| engine.endpoints.next_spawn())
    }
}

enum Exit {
    Reader(u64),
    Session(u64, String),
    Forwarded(String, i32),
}

#[path = "account_stop.rs"]
mod stop;
use stop::{RosterState, Drain};

use crate::engine::provider_accounts::Manual;

enum Request {
    Change(Box<Manual>, Sender<bool>),
    Retry(String, Sender<bool>),
    Drain(stop::Event),
    Select(SelectionEvent),
    LoginFinished(Option<(Source, u64)>),
    Rollout,
    Rechoose(Box<Change>),
    Rolled(Result<()>),
    Reserve { tree: String, agent: String, cwd: String, reply: Sender<Result<Producer>> },
    Writer(u64, Session, Sender<()>),
    Collect(u64),
    Read(u64, Input),
    Ending(u64, String),
    End(Exit),
    BeforeRestart(Option<(String, String, u64, String)>, Sender<bool>),
    Saving(Sender<Option<Arc<std::os::fd::OwnedFd>>>),
    Freeze(Sender<Result<Vec<ParkedRun>>>),
    Thaw,
}

// The screen monitor can report the same model and transcript many
// times. Only a new selection needs to move the file watch.
#[derive(Default)]
struct Seen {
    spawn: u64,
    session: Option<String>,
    unconfirmed: bool,
    path: Option<String>,
    model: Option<String>,
    rejected_pty: Option<String>,
    screen_spawn: u64,
    screen: Vec<Sample>,
}

pub(in crate::engine) struct Worker {
    seen: Mutex<Seen>,
    failed_save: AtomicBool,
    source: Source,
    gate: Arc<Mutex<Gate>>,
    returning: AtomicBool,
    tx: Arc<Sender<Request>>,
}

impl Worker {
    pub(super) fn start(engine: &Arc<ArmadaEngine>, source: Source) -> Result<Arc<Self>> {
        Self::resume(engine, source, None)
    }

    pub(super) fn resume(engine: &Arc<ArmadaEngine>, source: Source, carried: Option<(Run, String, Session, Option<Change>)>) -> Result<Arc<Self>> {
        let db = engine.db.clone();
        let weak = Arc::downgrade(engine);
        let (tx, rx) = mpsc::channel();
        let (ready, wait) = mpsc::channel();
        let owner = source.clone();
        let tx = Arc::new(tx);
        let notify = Arc::downgrade(&tx);
        std::thread::Builder::new().name("account-admission".into()).spawn(move || {
            let mut starts = Launches::new(&db, owner.account(), &weak);
            let mut change = None;
            let carried = if let Some((run, terminal, writer, saved)) = carried {
                if let Some(saved) = saved {
                    let Ok((admission, held)) = Admission::recover(&db, owner.account(), saved, vec![], std::slice::from_ref(&run)) else { return };
                    starts.admission = admission;
                    starts.worker.lock().unwrap().open = false;
                    change = Some(held);
                }
                Some((run, terminal, writer))
            } else { None };
            if change.is_none() {
                match Change::resume_saved(&db, owner.program) {
                    Ok(Some(saved)) if Source::from(saved.owner()) == owner => {
                        if !saved.installed() {
                            let Ok((admission, taken)) = Admission::recover(&db, owner.account(), saved, vec![], &[]) else { return };
                            starts.admission = admission;
                            starts.worker.lock().unwrap().open = false;
                            change = Some(taken);
                        }
                    }
                    Ok(None) => {
                        let Ok(admission) = Admission::recover_idle(&db, owner.account()) else { return };
                        starts.admission = admission;
                    }
                    _ => return,
                }
            }
            if ready.send(starts.worker.clone()).is_ok() {
                serve(starts, &owner, &weak, rx, notify, carried, change);
            }
        }).map_err(|e| e.to_string())?;
        let gate = wait.recv().map_err(|_| closed())?;
        Ok(Arc::new(Self { source, gate, tx, failed_save: AtomicBool::new(false), returning: AtomicBool::new(false), seen: Mutex::new(Seen::default()) }))
    }

    fn ask<T>(&self, request: impl FnOnce(Sender<T>) -> Request) -> Result<T> {
        let (send, recv) = mpsc::channel();
        self.tx.send(request(send)).map_err(|_| closed())?;
        recv.recv().map_err(|_| closed())
    }

    pub(super) fn reserve(self: &Arc<Self>, tree: &str, agent: &str, cwd: &str) -> Result<Reservation> {
        let producer = self.ask(|reply| Request::Reserve {
            tree: tree.into(), agent: agent.into(), cwd: cwd.into(), reply,
        })??;
        Ok(Reservation { worker: self.clone(), start: producer.start().clone(), producer: Some(producer) })
    }

    // The reader reports -1 when it has no exit status. A lost
    // reader cannot attest that the last writer is gone.
    pub(super) fn reported_exit(&self, spawn: u64, terminal: &str, code: i32) {
        if code >= 0 && spawn != 0 && !terminal.is_empty() {
            let _ = self.tx.send(Request::End(Exit::Session(spawn, terminal.into())));
        }
    }

    pub(super) fn ending(&self, spawn: u64, id: &str) {
        let _ = self.tx.send(Request::Ending(spawn, id.into()));
    }

    pub(super) fn forwarded(&self, id: &str, code: i32) {
        let _ = self.tx.send(Request::End(Exit::Forwarded(id.into(), code)));
    }

    pub(super) fn saving(&self) -> Result<Option<Arc<std::os::fd::OwnedFd>>> {
        self.ask(Request::Saving)
    }

    pub(super) fn freeze(&self) -> Result<Vec<ParkedRun>> {
        self.ask(Request::Freeze)?
    }

    pub(super) fn thaw(&self) {
        let _ = self.tx.send(Request::Thaw);
    }

    pub(in crate::engine) fn retire(&self) {
        let mut gate = self.gate.lock().unwrap();
        gate.open = false;
        // Zero is never a valid generation. Invalidate reads already in flight.
        gate.generation = 0;
    }
}

pub(in crate::engine) struct Reservation {
    worker: Arc<Worker>,
    start: Start,
    pub(super) producer: Option<Producer>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // Dropping an unused producer publishes cancellation. An unwinding
        // launcher can leave an unknown result instead.
        drop(self.producer.take());
        let _ = self.worker.tx.send(Request::Collect(self.start.spawn));
    }
}

impl Reservation {
    pub(in crate::engine) fn number(&self) -> u64 {
        self.start.spawn
    }

    fn attach(&self, session: Session) -> Result<()> {
        self.worker.ask(|ack| Request::Writer(self.number(), session, ack))
    }

    pub(in crate::engine) fn launch(mut self, engine: &ArmadaEngine, handle: &str, cfg: &PtySpawnConfig, events: Sender<PtyEvent>) -> Result<Arc<PtySession>> {
        let start = &self.start;
        let Some(endpoint) = engine.endpoints.get(&start.tree, handle) else { return Err(closed()) };
        if endpoint.is_closed() || endpoint.agent_id != start.agent || endpoint.spawn != start.spawn {
            return Err(closed());
        }
        let spawn = start.spawn;
        let tx = self.worker.tx.clone();
        manager::launch(self.producer.take().unwrap(), &engine.ptys, handle, cfg, events, move |end| {
            if end == TerminalEnd::Exited {
                // The manager installed this observer on the exact terminal.
                let _ = tx.send(Request::End(Exit::Reader(spawn)));
            }
        }).map_err(|e| match e {
            WaitFailure::Launcher(LaunchFailure::NoFork(error) | LaunchFailure::Unknown(error)) => error.to_string(),
            WaitFailure::Uncertain => closed(),
        })
    }
}

// A personal process can keep the directory busy. Let the program
// worker keep answering requests while the writer waits for its exit.
struct Saving {
    complete: Receiver<bool>,
    wait: Option<Arc<std::os::fd::OwnedFd>>,
}

struct Completion {
    wait: Arc<std::os::fd::OwnedFd>,
    wake: std::os::unix::net::UnixStream,
}

impl Completion {
    fn new() -> Option<Self> {
        let (wait, wake) = std::os::unix::net::UnixStream::pair().ok()?;
        Some(Self { wait: Arc::new(wait.into()), wake })
    }
}

fn save(spawn: u64, finish: impl FnOnce() -> bool + Send + 'static, ending: Option<Completion>, notify: Weak<Sender<Request>>) -> Saving {
    let (wait, wake) = ending.or_else(Completion::new).map(|c| (c.wait, c.wake)).unzip();
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("account-final-save".into()).spawn(move || {
        let ok = finish();
        let _ = tx.send(ok);
        if let Some(tx) = notify.upgrade() {
            let _ = tx.send(Request::Drain(stop::Event::Saved(spawn, ok)));
        }
        drop(wake);
    });
    Saving { complete: rx, wait }
}

fn serve(mut starts: Launches<'_>, source: &Source, engine: &Weak<ArmadaEngine>, rx: Receiver<Request>, notify: Weak<Sender<Request>>, carried: Option<(Run, String, Session)>, change: Option<Change>) {
    let mut frozen = false;
    let mut ending: Option<Completion> = None;
    let mut saving: Option<Saving> = None;
    let mut writers = BTreeMap::new();
    let mut terminals = BTreeMap::new();
    let mut reader_exit = None;
    let mut meter = Meter::new(notify.clone());
    let mut drain = Drain::default();
    if let Some((run, terminal, writer)) = carried {
        if change.is_some() {
            drain.terminal = Some((run.clone(), terminal.clone()));
        }
        writers.insert(run.spawn, writer);
        terminals.insert(run.spawn, terminal);
        meter.agent.clone_from(&run.agent);
        starts.live.insert(run.agent.clone(), run);
    }
    let mut roster = if let Some(change) = change {
        drain.limit = Some(quota::Action::Pause);
        RosterState::Held(Box::new(Paused::new(starts, change)))
    } else {
        RosterState::Active(Box::new(starts))
    };
    let mut selecting = Selecting::default();
    let mut rolling = false;
    let mut again = false;
    while let Some(request) = meter.next(&rx, engine, frozen, selecting.due) {
        // A lost or negative reply stays closed. Only a positive final
        // save allows this worker to start or transfer again.
        if saving.as_ref().is_some_and(|reply| reply.complete.try_recv() == Ok(true)) {
            saving = None;
        }
        let starts = roster.launches();
        match request {
            Request::Change(plan, reply) => {
                if frozen || rolling || selecting.busy() || saving.is_some() || ending.is_some()
                    || starts.intent.is_some() || !starts.deferred.issued.is_empty() || !starts.admission.reservations().is_empty()
                    || terminals.len() > 1 { continue }
                let Some(engine) = engine.upgrade() else { continue };
                let Some(_permit) = engine.choose_account(source.program) else { continue };
                if plan.generation != source.generation || plan.from.id != source.id || plan.from.sign_in != source.sign_in
                    || !engine.meter_for(source.program).is_some_and(|w| Arc::ptr_eq(&w.gate, &starts.worker))
                    || starts.worker.lock().unwrap().generation != source.generation
                    || !plan.current(&engine) { continue }
                // A settled pause retains its old runs for the handover.
                // None of those terminals may still own the writer.
                if plan.prior.is_some() {
                    if !terminals.is_empty() || !writers.is_empty() || plan.running() { continue }
                } else if !plan.matches_runs(&starts.live, &terminals) { continue }
                let (spawn, terminal) = terminals.iter().next().map(|(&n,id)| (n,id.as_str())).unwrap_or_default();
                match &mut roster {
                    RosterState::Active(starts) if plan.prior.is_none() => {
                        let Ok(intent) = Change::manual(source.account(), starts.live.values().cloned().collect(),
                            engine.clock_ms(), plan.to.clone(), plan.operation.clone()) else { continue };
                        starts.intent = Some(intent);
                        roster = drain.advance(&engine, source, roster, quota::Action::Pause, spawn, terminal);
                    }
                    RosterState::Held(pause) if plan.prior.as_deref() == Some(pause.change.id()) => {
                        if pause.change.request_target(&engine.db, plan.to.clone(), plan.operation.clone()).is_err() { continue }
                    }
                    _ => continue,
                }
                if let RosterState::Held(pause) = &roster {
                    plan.announce(&engine);
                    if pause.change.settled() && let Some(tx) = notify.upgrade() {
                        let _ = tx.send(Request::Select(SelectionEvent::Resume));
                    }
                    let _ = reply.send(true);
                }
            }
            Request::Retry(id, reply) => {
                if frozen || rolling || selecting.busy() || (drain.busy && drain.unsaved().is_none()) { continue }
                let (Some(engine), Some(tx)) = (engine.upgrade(), notify.upgrade()) else { continue };
                if engine.changing_mode(source.program) || starts.worker.lock().unwrap().generation != source.generation { continue }
                let Ok(Some(change)) = Change::snapshot(&engine.db, source.program) else { continue };
                if change.id() != id || Source::from(change.owner()) != *source { continue }
                let ok = match &mut roster {
                    RosterState::Active(_) if change.installed() => tx.send(Request::Rollout).is_ok(),
                    RosterState::Held(pause) if pause.change.current(&engine.db).unwrap_or(false) => {
                        if change.settled() { tx.send(Request::Select(SelectionEvent::Resume)).is_ok() }
                        else if let Some(spawn) = drain.unsaved() {
                            if !writers.is_empty() || !terminals.is_empty() || saving.is_none() { continue }
                            let Some(permit) = engine.choose_account(source.program) else { continue };
                            let owner = source.clone();
                            let engine = engine.clone();
                            let tx = tx.clone();
                            drain.retrying_save();
                            saving = Some(save(spawn, move || {
                                let _permit = permit;
                                if !change.current(&engine.db).unwrap_or(false)
                                    || !engine.meter_for(owner.program).is_some_and(|w| Arc::ptr_eq(&w.tx, &tx))
                                    || Source::read(&engine, owner.program).as_ref() != Ok(&owner) { return false }
                                owner.selection(&format!("{spawn:016x}")).finish_pending(&engine.pool, &engine.home_dir).is_ok()
                            }, None, notify.clone()));
                            true
                        }
                        else { drain.resume(&engine, source, pause) }
                    }
                    _ => false,
                };
                let _ = reply.send(ok);
            }
            Request::Rechoose(mut change) => {
                if frozen || saving.is_some() || !writers.is_empty() || !terminals.is_empty()
                    || !starts.live.is_empty() || !starts.deferred.issued.is_empty() { continue }
                let Some(engine) = engine.upgrade() else { continue };
                if engine.changing_mode(source.program) || Source::from(change.owner()) != *source
                    || !change.current(&engine.db).unwrap_or(false) { continue }
                let Some(worker) = engine.meter_for(source.program).filter(|w|Arc::ptr_eq(&w.gate,&starts.worker)) else { continue };
                {
                    let mut gate=worker.gate.lock().unwrap();
                    if !gate.open || gate.generation!=source.generation { continue }
                    gate.open = false;
                }
                if change.select_again(&engine.db).is_err() {
                    // Retirement can race the write. Never reopen a retired worker.
                    let mut gate = worker.gate.lock().unwrap();
                    if gate.generation == source.generation && gate.sign_in == source.sign_in {
                        gate.open = true;
                    }
                    continue;
                }
                let RosterState::Active(starts) = roster else { return };
                roster = RosterState::Held(Box::new(Paused::new(*starts, *change)));
                worker.returning.store(false,SeqCst);
                let _=worker.tx.send(Request::Select(SelectionEvent::Resume));
            }
            Request::LoginFinished(owner) => {
                if frozen { continue }
                let valid = {
                    let mut gate = starts.worker.lock().unwrap();
                    let valid = owner.is_some_and(|(active, generation)| {
                        &active == source && gate.generation == generation && gate.sign_in == active.sign_in
                    });
                    if !valid {
                        gate.open = false;
                        gate.generation = 0;
                    }
                    valid
                };
                if !valid {
                    frozen = true;
                    selecting.due = None;
                    meter.leave();
                    if let Some(engine) = engine.upgrade() {
                        let words = "Armada could not verify the active account after sign-in. Check the pool before restarting.";
                        engine.account_news(source.program, &olo_armada_proto::new_id(), AccountStep::LoginBlocked, words);
                        engine.account_view_changed();
                    }
                } else if matches!(&roster, RosterState::Held(p) if p.change.settled())
                    && let Some(tx) = notify.upgrade()
                {
                    let _ = tx.send(Request::Select(SelectionEvent::Resume));
                }
            }
            Request::Select(event) => {
                if frozen { continue }
                if let Some(engine) = engine.upgrade() && let RosterState::Held(pause) = &mut roster
                    && let Err(reason) = selecting.advance(&engine, source, pause, event)
                {
                    selecting.due = None;
                    drain.fault(&engine, AccountStep::SwitchBlocked, &reason);
                }
            }
            Request::Rollout | Request::Rolled(_) => {
                if frozen { continue }
                if let Request::Rolled(result) = request {
                    if let Err(reason) = result && let Some(engine) = engine.upgrade() {
                        // The replacement has no outgoing terminal. Attribute
                        // an unsuccessful return to its saved assignment.
                        if let Ok(Some(change)) = Change::resume_saved(&engine.db, source.program)
                            && Source::from(change.owner()) == *source && change.installed()
                            && let Some((run, _)) = change.interrupted().find(|(r, _)| change.returning(&r.agent).is_some_and(|row| !row.done))
                            && let Ok(agent) = engine.db.get_agent_by_id(&run.agent)
                        {
                            let handle = &agent.manifest.handle;
                            let _ = engine.emit(&run.tree, Some(&run.agent), Some(handle), olo_armada_proto::EventKind::StateChanged,
                                format!("{handle} could not resume. {reason}"), serde_json::json!({"account_return_blocked":true,"program":source.program,"account_step":AccountStep::RestartBlocked}), None);
                        }
                    }
                    rolling = false;
                    if !std::mem::take(&mut again) { continue }
                }
                if rolling { again = true; continue }
                let (Some(engine), Some(tx)) = (engine.upgrade(), notify.upgrade()) else { continue };
                if engine.changing_mode(source.program) { continue }
                let owner = source.clone();
                rolling = std::thread::Builder::new().name("account-return".into()).spawn(move || {
                    let result = engine.return_one(&owner);
                    let _ = tx.send(Request::Rolled(result));
                }).is_ok();
            }
            Request::Drain(event) => {
                if !frozen && let Some(engine) = engine.upgrade() {
                    if let stop::Event::Saved(spawn,ok) = &event {
                        if let Some(worker) = engine.meter_for(source.program).filter(|w|Arc::ptr_eq(&w.gate,&starts.worker)) {
                            worker.failed_save.store(!ok,SeqCst);
                        }
                        if *ok { engine.return_ended(source,*spawn); }
                    }
                    drain.event(&engine, source, &mut roster, event);
                }
            }
            Request::Read(spawn, input) => {
                // A reply retires its request even during an update or
                // after exit. Thaw reads the saved result again.
                if let Input::Checked(n) = &input {
                    if *n != meter.serial { continue }
                    meter.demand = None;
                }
                if starts.worker.lock().unwrap().generation != source.generation {
                    meter.leave();
                    continue;
                }
                if frozen { continue }
                if let Some(engine) = engine.upgrade() && let Some(id) = terminals.get(&spawn) {
                    meter.read(&engine, source, spawn, id, input);
                    let action = meter.decision.as_ref().map_or(quota::Action::None, |d| d.action);
                    if action != quota::Action::None || drain.limit.is_some() {
                        roster = drain.advance(&engine, source, roster, action, spawn, id);
                    }
                }
            }
            Request::Ending(spawn, id) => {
                if terminals.get(&spawn) == Some(&id) && ending.is_none() {
                    ending = Completion::new();
                }
            }
            Request::BeforeRestart(expected, reply) => {
                let fits = match expected {
                    Some((agent, tree, spawn, id)) => terminals.get(&spawn) == Some(&id)
                        && starts.live.get(&agent).is_some_and(|run| run.tree == tree && run.spawn == spawn),
                    None => starts.live.is_empty() && writers.is_empty(),
                };
                let _ = reply.send(fits && !frozen && saving.is_none() && starts.deferred.issued.is_empty()
                    && starts.worker.lock().unwrap().open);
            }
            Request::Saving(reply) => {
                let _ = reply.send(ending.as_ref().map(|e| e.wait.clone()).or_else(|| saving.as_ref().and_then(|save| save.wait.clone())));
            }
            Request::Reserve { tree, agent, cwd, reply } => {
                let result = if frozen || engine.upgrade().is_none_or(|e| e.sign_ins.active(source.program))
                    || saving.is_some() || cwd.is_empty() || !starts.deferred.issued.is_empty() || !starts.live.is_empty() || !writers.is_empty() {
                    Err(closed())
                } else {
                    starts.issue(&tree, &agent, &cwd).map_err(|e| e.to_string()).and_then(|p| p.ok_or_else(closed))
                };
                if let Err(mpsc::SendError(Ok(producer))) = reply.send(result) {
                    let spawn = producer.start().spawn;
                    drop(producer);
                    starts.collect(spawn);
                }
            }
            Request::Writer(spawn, session, ack) => {
                if !frozen && starts.deferred.issued.contains_key(&spawn)
                    && let std::collections::btree_map::Entry::Vacant(entry) = writers.entry(spawn)
                {
                    entry.insert(session);
                    let _ = ack.send(());
                }
            }
            Request::Collect(spawn) => {
                let Some(slot) = starts.deferred.issued.get(&spawn).cloned() else { continue };
                // Stop detaches the terminal before the reader reports its
                // exit. Keep its identity even if the first prompt has not
                // produced a transcript yet. An exit can finish the writer
                // without settling the pending start.
                if let Some((_, terminal)) = slot.registered() && writers.contains_key(&spawn) {
                    meter.agent.clone_from(&terminal.endpoint.agent);
                    terminals.entry(spawn).or_insert_with(|| terminal.pty_id.clone());
                    if reader_exit == Some(spawn) {
                        reader_exit = None;
                        if let Some(tx) = notify.upgrade() {
                            let _ = tx.send(Request::End(Exit::Reader(spawn)));
                        }
                    }
                }
                if let Some(engine) = engine.upgrade() {
                    source.inspect(&engine, &slot);
                }
                let collected = roster.collect(spawn);
                drain.refresh(&roster);
                if collected && let Some(engine) = engine.upgrade() {
                    engine.account_returned(source.program);
                }
                if collected && slot.registered().is_none() {
                    if let Some(writer) = writers.remove(&spawn) {
                        saving = Some(save(spawn, move || writer.finish().is_ok(), ending.take(), notify.clone()));
                    } else if let Some(engine) = engine.upgrade() {
                        engine.return_ended(source,spawn);
                    }
                } else if terminals.contains_key(&spawn) {
                    meter.send(spawn, Input::Refresh);
                }
            }
            Request::End(exit) => {
                let spawn = match exit {
                    // A fast child can exit inside the launcher. Keep the
                    // exact reader's exit until the producer posts its receipt.
                    Exit::Reader(spawn) if !terminals.contains_key(&spawn) => {
                        if writers.contains_key(&spawn) && starts.deferred.issued.contains_key(&spawn) {
                            reader_exit = Some(spawn);
                        }
                        continue
                    }
                    Exit::Reader(spawn) => spawn,
                    Exit::Session(spawn, id) if terminals.get(&spawn) == Some(&id) => spawn,
                    Exit::Session(..) => continue,
                    Exit::Forwarded(id, code) => {
                        let Some(&spawn) = terminals.iter().find_map(|(spawn, terminal)| (terminal == &id).then_some(spawn)) else { continue };
                        if code < 0 {
                            ending = None;
                            continue;
                        }
                        spawn
                    }
                };
                if let Some(terminal) = terminals.remove(&spawn) {
                    // A registered child may have exited before its first
                    // transcript. Only the exact reader can retire it.
                    let open = starts.worker.lock().unwrap().open;
                    if let Some(slot) = starts.deferred.issued.get(&spawn).cloned()
                        && let Some((_,registration))=slot.registered()
                        && registration.pty_id == terminal
                        && open
                        && engine.upgrade().and_then(|e|e.meter_for(source.program)).is_some_and(|w|
                            Arc::ptr_eq(&w.gate,&starts.worker) && w.returning.load(SeqCst))
                        && starts.admission.finish(&registration.endpoint)
                    {
                        starts.worker.lock().unwrap().bindings.remove(&spawn);
                        starts.finished(spawn);
                    }
                    // A native check waiting on this writer still belongs
                    // to this sign-in. Let release wake it. The next
                    // selection cancels it if the owner or model changes.
                    meter.feed = None;
                    meter.decision = None;
                } else {
                    continue;
                }
                drain.ended(&mut roster, spawn, engine);
                if let Some(writer) = writers.remove(&spawn) {
                    saving = Some(save(spawn, move || writer.finish().is_ok(), ending.take(), notify.clone()));
                }
            }
            Request::Freeze(reply) => {
                if selecting.busy() || rolling {
                    let _ = reply.send(Err(closed()));
                    continue;
                }
                // Take only a stable pause at a known revision. A change
                // after freeze makes adoption fail its conditional write.
                let generation = starts.worker.lock().unwrap().generation;
                let change = match &roster {
                    RosterState::Active(starts) if starts.worker.lock().unwrap().open => None,
                    RosterState::Held(pause) if !drain.busy && pause.change.settled() && writers.is_empty()
                        && generation == source.generation && pause.launches.admission.check_source(&pause.change).is_ok() => None,
                    RosterState::Held(pause) if !drain.busy && pause.launches.live.len() == 1
                        && generation == source.generation
                        && pause.transfer().is_some() && pause.launches.admission.check_source(&pause.change).is_ok()
                        && !pause.launches.live.values().any(|run| pause.change.stopping(run)) => Some(pause.change.clone()),
                    _ => {
                        let _ = reply.send(Err(closed()));
                        continue;
                    }
                };
                let starts = roster.launches();
                if frozen || ending.is_some() || saving.is_some() || !starts.deferred.issued.is_empty()
                    || starts.intent.is_some() || writers.len() != starts.live.len()
                {
                    let _ = reply.send(Err(closed()));
                } else {
                    let settled = starts.live.values().map(|run| {
                        let id = terminals.get(&run.spawn).ok_or_else(closed)?;
                        let writer = writers.get(&run.spawn).ok_or_else(closed)?.park().map_err(|_| closed())?;
                        Ok(ParkedRun { change: change.clone(), run: run.clone(), pty_id: id.clone(), writer })
                    }).collect::<Result<Vec<_>>>();
                    frozen = settled.is_ok();
                    if reply.send(settled).is_err() {
                        frozen = false;
                    }
                }
            }
            Request::Thaw => {
                if starts.worker.lock().unwrap().generation != source.generation { continue }
                frozen = false;
                for &spawn in terminals.keys() {
                    meter.send(spawn, Input::Refresh);
                }
            }
        }
    }
}

// The selector stays closed until all three programs pass the rollout checks.
const ENABLED: bool = false;

#[derive(Default)]
pub(in crate::engine) struct Programs {
    updating: AtomicBool,
    by_program: Mutex<std::collections::HashMap<CliKind, Arc<Worker>>>,
}

impl Programs {
    pub(in crate::engine) fn retire(&self, cli: CliKind) {
        if let Some(worker) = self.by_program.lock().unwrap().get(&cli) {
            worker.retire();
        }
    }

    fn lookup(&self, source: &Source) -> Result<Option<Arc<Worker>>> {
        let found = self.by_program.lock().unwrap().get(&source.program).cloned();
        if let Some(worker) = &found && (worker.source != *source || !worker.gate.lock().unwrap().open) {
            return Err(closed());
        }
        Ok(found)
    }
}

impl Source {
    fn read(engine: &ArmadaEngine, cli: CliKind) -> Result<Self> {
        let Some(hold) = engine.account_hold(cli) else { return Err(closed()) };
        if hold.reason != olo_armada_proto::AccountReason::Managed {
            return Err(hold.line());
        }
        Self::from_roster(cli, &engine.pool.roster(cli).map_err(|_| closed())?)
    }
}

impl ArmadaEngine {
    pub(in crate::engine) fn takes_account_runs(&self) -> bool {
        #[cfg(test)]
        let enabled = ENABLED || (self.ownership.fixture.get().is_some() && matches!(self.pool, crate::pool::PoolAt::Named(_)));
        #[cfg(not(test))]
        let enabled = ENABLED;
        enabled
    }

    pub(in crate::engine) fn managed_launch(&self, cli: CliKind) -> bool {
        self.takes_account_runs() && self.account_hold(cli).is_some_and(|h| h.reason == olo_armada_proto::AccountReason::Managed)
    }

    // Check before stopping the old terminal. A new launch must still
    // reserve its own run and verify the generation after the last save.
    pub(in crate::engine) fn before_restart(&self, agent: &crate::db::StoredAgent) -> Result<()> {
        let target = agent.manifest.cli;
        let _lock = self.account_lock().map_err(|_| closed())?;
        self.account_holds();
        if self.changing_mode(target) { return Err(closed()) }
        let source = Source::read(self, target)?;
        let m = &agent.manifest;
        let expected = self.ptys.get(&m.tree_id, &m.handle)
            .filter(|pty| pty.is_alive())
            .map(|pty| (agent.agent_id.clone(), m.tree_id.clone(), pty.run, pty.pty_id.clone()));
        let programs = self.ownership.programs.get_or_init(Programs::default);
        if programs.updating.load(SeqCst) {
            return Err(closed());
        }
        let ready = match programs.lookup(&source)? {
            Some(worker) => worker.ask(|reply| Request::BeforeRestart(expected, reply))?,
            None => expected.is_none(),
        };
        ready.then_some(()).ok_or_else(closed)
    }

    pub(in crate::engine) fn scope_store(&self, store: &mut crate::conversations::Store, cli: CliKind) {
        if !self.takes_account_runs() { return }
        if let Some(programs) = self.ownership.programs.get()
            && let Some(worker) = programs.by_program.lock().unwrap().get(&cli)
        {
            let root = worker.source.selection("0000000000000000").root(&self.pool, &self.home_dir);
            store.managed(cli, &root.unwrap_or_else(|_| "/dev/null".into()));
        } else if self.managed_launch(cli) {
            // Until a worker has verified the generation, no personal
            // conversation can establish the managed agent's identity.
            store.managed(cli, std::path::Path::new("/dev/null"));
        }
    }

    // Reserve outside RunHeld. An ordinary start still uses admit_program
    // at dispatch, including when ownership changes during a wait.
    fn worker_for(self: &Arc<Self>, source: Source) -> Result<Arc<Worker>> {
        let programs = self.ownership.programs.get_or_init(Programs::default);
        let worker = match programs.lookup(&source)? {
            Some(worker) => worker,
            None => {
                // Validation and recovery may touch SQLite. Do both outside
                // the ownership lock and publish only to the original owner.
                let worker = Worker::start(self, source.clone())?;
                let _stable = self.stable_ownership();
                if !self.account_hold(source.program).is_some_and(|h| h.reason == olo_armada_proto::AccountReason::Managed) {
                    return Err(closed());
                }
                let mut map = programs.by_program.lock().unwrap();
                if programs.updating.load(SeqCst) {
                    return Err(closed());
                }
                map.entry(source.program).or_insert(worker).clone()
            }
        };
        if worker.source != source {
            return Err(closed());
        }
        Ok(worker)
    }

    fn operator_worker(self: &Arc<Self>, cli: CliKind) -> Result<Arc<Worker>> {
        let _lock = self.account_lock().map_err(|_|closed())?;
        self.account_holds();
        if self.changing_mode(cli) { return Err(closed()) }
        if let Some(worker) = self.meter_for(cli) {
            return Ok(worker)
        }
        self.worker_for(Source::read(self, cli)?)
    }

    pub(in crate::engine) fn change_account(self: &Arc<Self>, plan: Manual) -> bool {
        self.operator_worker(plan.cli).and_then(|worker| worker.ask(|reply| Request::Change(Box::new(plan), reply))).unwrap_or(false)
    }

    pub(in crate::engine) fn retry_account(self: &Arc<Self>, cli: CliKind, operation: String) -> bool {
        self.operator_worker(cli).and_then(|worker| worker.ask(|reply| Request::Retry(operation, reply))).unwrap_or(false)
    }

    pub(in crate::engine) fn reserve_account(self: &Arc<Self>, agent: &crate::db::StoredAgent, stop: &crate::pool::managed::Cancel) -> Result<Reservation> {
        let m = &agent.manifest;
        if !self.managed_launch(m.cli) || self.changing_mode(m.cli) { return Err(closed()) }
        let _lock = self.account_lock().map_err(|_| closed())?;
        self.account_holds();
        let source = Source::read(self, m.cli)?;
        let worker = self.worker_for(source)?;
        drop(_lock);
        // A restart may arrive while its previous writer is still saving.
        // Wait on that save or Stop, outside the worker and ownership lock.
        if let Some(done) = worker.saving()? {
            stop.wait(Some(&done)).map_err(|_| closed())?;
        }
        stop.wait(None).map_err(|_| closed())?;
        let reservation = worker.reserve(&m.tree_id, &agent.agent_id, &m.cwd)?;
        reservation.recheck(self, agent)?;
        // Record the reserved spawn before the launcher can create it.
        // Recovery never has to infer a launch from a reused handle.
        if worker.returning.load(SeqCst) {
            let mut change = Change::resume_saved(&self.db,m.cli).map_err(|_|closed())?.ok_or_else(closed)?;
            if Source::from(change.owner())!=worker.source || !change.permits(&agent.agent_id)
                || change.returning(&agent.agent_id).is_none_or(|r|r.spawn.is_some()) { return Err(closed()) }
            change.update_return(&self.db,&agent.agent_id,|r|r.spawn=Some(reservation.number())).map_err(|_|closed())?;
        }
        Ok(reservation)
    }
}

impl Reservation {
    pub(in crate::engine) fn recheck(&self, engine: &ArmadaEngine, agent: &crate::db::StoredAgent) -> Result<Option<std::fs::File>> {
        let cli = agent.manifest.cli;
        let lock = engine.account_lock().map_err(|_| closed())?;
        engine.account_holds();
        if engine.changing_mode(cli) || self.start.tree != agent.manifest.tree_id || self.start.agent != agent.agent_id
            || self.worker.source != Source::read(engine, cli)? || !self.worker.gate.lock().unwrap().open
        {
            return Err(closed());
        }
        Ok(lock)
    }
}

impl Source {
    fn inspect(&self, engine: &ArmadaEngine, slot: &Issued) {
        let Some((_, registered)) = slot.registered() else { return };
        slot.inspect(|| {
            let observations = self.conversation(engine, registered).into_iter().collect();
            (registered.clone(), observations)
        });
    }

    // A hook or a completed conversation lookup is only a nudge. Read
    // again on the worker, with both ends of the lookup pinned to the run.
    fn conversation(&self, engine: &ArmadaEngine, original: &Registration) -> Option<(String, String)> {
        use crate::conversations::{Store, held_now};
        let start = &original.endpoint;
        let stored = engine.db.get_agent_by_id(&start.agent).ok()?;
        let m = &stored.manifest;
        if m.tree_id != start.tree || m.cli != self.program || m.cwd != original.cwd {
            return None;
        }
        let endpoint = engine.endpoints.get(&start.tree, &m.handle)?;
        let pty = engine.ptys.get(&start.tree, &m.handle)?;
        if endpoint.agent_id != start.agent || endpoint.spawn != start.spawn || endpoint.is_closed()
            || pty.pty_id != original.pty_id || pty.run != start.spawn || pty.personal || !pty.is_alive()
        {
            return None;
        }
        let session = stored.lineage.conversation_id.as_deref()?;
        if stored.lineage.fresh_unconfirmed || session.is_empty() {
            return None;
        }
        let mut store = Store::of(&engine.home_dir, &m.cwd, &m.env, &engine.reads_dir());
        let root = self.selection(&format!("{:016x}", start.spawn)).root(&engine.pool, &engine.home_dir).ok()?;
        store.managed(m.cli, &root);
        match m.cli {
            CliKind::Claude => {
                if !store.claude_recorded(&m.cwd, session, stored.lineage.transcript_path.as_deref()?) {
                    return None;
                }
            }
            CliKind::Codex | CliKind::Antigravity => {
                let mut pids = vec![pty.pid];
                pids.extend(olo_armada_pty::tree::descendants(pty.pid as i32).into_iter().map(|(pid, _)| pid as u32));
                if held_now(m.cli, &store, &m.cwd, &pids).as_slice() != [session]
                    || (m.cli == CliKind::Antigravity && !crate::conversations::managed_record(m.cli, &store, &m.cwd, session))
                {
                    return None;
                }
            }
            _ => return None,
        }
        let current = engine.db.get_agent(&start.tree, &m.handle).ok()?;
        if current.agent_id != start.agent || current.manifest.cli != m.cli || current.manifest.cwd != m.cwd
            || current.lineage.conversation_id.as_deref() != Some(session) || current.lineage.fresh_unconfirmed
            || !Arc::ptr_eq(&endpoint, &engine.endpoints.get(&start.tree, &m.handle)?) || endpoint.is_closed()
            || !Arc::ptr_eq(&pty, &engine.ptys.get(&start.tree, &m.handle)?) || !pty.is_alive()
            || Source::read(engine, m.cli).ok()? != *self
        {
            return None;
        }
        Some((session.into(), m.cwd.clone()))
    }
}

impl ArmadaEngine {
    // After SIGKILL the reader may still owe us the exit status. Put
    // the next start behind that event and the save it triggers. Read
    // the code again after queuing Ending to cover an intervening exit.
    pub(in crate::engine) fn account_taken_out(&self, pty: &PtySession) {
        let Some(programs) = self.ownership.programs.get() else { return };
        if !pty.personal && pty.exit_code().is_none() && pty.is_alive() {
            for worker in programs.by_program.lock().unwrap().values() {
                worker.ending(pty.run, &pty.pty_id);
            }
        }
        if let Some(code) = pty.exit_code() {
            self.account_terminal_ended(&pty.pty_id, code);
        }
    }

    pub(in crate::engine) fn account_terminal_ended(&self, id: &str, code: i32) {
        let Some(programs) = self.ownership.programs.get() else { return };
        for worker in programs.by_program.lock().unwrap().values() {
            worker.forwarded(id, code);
        }
    }

    pub(in crate::engine) fn account_exit(&self, pty: &PtySession) {
        let Some(programs) = self.ownership.programs.get() else { return };
        let Some(code) = pty.exit_code() else { return };
        if pty.personal {
            return;
        }
        for worker in programs.by_program.lock().unwrap().values() {
            worker.reported_exit(pty.run, &pty.pty_id, code);
        }
    }

    pub(in crate::engine) fn account_conversation(&self, agent: &crate::db::StoredAgent) {
        let Some(programs) = self.ownership.programs.get() else { return };
        let m = &agent.manifest;
        let Some(worker) = programs.by_program.lock().unwrap().get(&m.cli).cloned() else { return };
        let Some(ep) = self.endpoints.get(&m.tree_id, &m.handle) else { return };
        if ep.agent_id == agent.agent_id {
            let request = if worker.gate.lock().unwrap().pending.contains_key(&ep.spawn) {
                Request::Collect(ep.spawn)
            } else {
                let mut seen = worker.seen.lock().unwrap();
                if seen.spawn == ep.spawn && seen.session == agent.lineage.conversation_id
                    && seen.unconfirmed == agent.lineage.fresh_unconfirmed
                    && seen.path == agent.lineage.transcript_path && seen.model.as_deref() == bucket(agent)
                {
                    return;
                }
                seen.spawn = ep.spawn;
                seen.unconfirmed = agent.lineage.fresh_unconfirmed;
                seen.session.clone_from(&agent.lineage.conversation_id);
                seen.path.clone_from(&agent.lineage.transcript_path);
                seen.model = bucket(agent).map(String::from);
                Request::Read(ep.spawn, Input::Refresh)
            };
            let _ = worker.tx.send(request);
            if !agent.lineage.fresh_unconfirmed && worker.returning.load(SeqCst) {
                let _ = worker.tx.send(Request::Rollout);
            }
        }
    }
}

pub(super) struct ParkedRun {
    change: Option<Change>,
    run: Run,
    pty_id: String,
    writer: Parked,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Carry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    change: Option<Change>,
    run: Run,
    pty_id: String,
    writer: WriterFile,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    version: u32,
    last: u64,
    programs: Vec<(Source, Option<Carry>)>,
}

pub struct Update<'a> {
    programs: &'a Programs,
    frozen: Vec<Arc<Worker>>,
    parked: Vec<ParkedRun>,
    value: serde_json::Value,
}

impl Update<'_> {
    // This consumes the guard. If exec returns, drop every duplicate,
    // including any already marked for inheritance before an error.
    pub fn exec(self, next: impl FnOnce() -> std::io::Error) -> std::io::Error {
        for run in &self.parked {
            if let Err(e) = run.writer.inherit() {
                return e;
            }
        }
        next()
    }

    pub fn plan(&self) -> serde_json::Value {
        self.value.clone()
    }
}

impl Drop for Update<'_> {
    fn drop(&mut self) {
        self.parked.clear();
        for worker in &self.frozen {
            worker.thaw();
        }
        self.programs.updating.store(false, SeqCst);
    }
}

impl ArmadaEngine {
    // Only announce the handoff format once this build can take a
    // running program. A downgrade to an earlier preview must wait.
    pub const TAKES_ACCOUNT_RUNS: bool = ENABLED;

    pub fn hold_account_runs(&self, required: bool, terminals: &[olo_armada_pty::HandoffEntry]) -> Result<Option<Update<'_>>> {
        if !required || !self.takes_account_runs() {
            return Ok(None);
        }
        let programs = self.ownership.programs.get_or_init(Programs::default);
        if programs.updating.swap(true, SeqCst) {
            return Err(closed());
        }
        let mut update = Update { programs, frozen: Vec::new(), parked: Vec::new(), value: serde_json::Value::Null };
        let workers: Vec<_> = programs.by_program.lock().unwrap().values().cloned().collect();
        let mut entries = Vec::new();
        for worker in workers {
            let mut runs = worker.freeze()?;
            update.frozen.push(worker.clone());
            if runs.len() > 1 || worker.source != Source::read(self, worker.source.program)? {
                return Err(closed());
            }
            let carried = if let Some(run) = runs.pop() {
                let ep = self.endpoints.of_principal(&run.run.agent, run.run.spawn).ok_or_else(closed)?;
                self.match_run(&worker.source, &run.run, &ep.handle, &run.pty_id, false)?;
                let mut matching = terminals.iter().filter(|e| e.pty_id == run.pty_id || (!e.personal && e.run == run.run.spawn));
                let entry = matching.next().ok_or_else(closed)?;
                if matching.next().is_some() || entry.personal || entry.ended.is_some() || entry.tree_id != run.run.tree
                    || entry.handle != ep.handle || entry.pty_id != run.pty_id || entry.run != run.run.spawn
                {
                    return Err(closed());
                }
                let carry = Carry { change: run.change.clone(), run: run.run.clone(), pty_id: run.pty_id.clone(), writer: run.writer.lend().map_err(|_| closed())? };
                update.parked.push(run);
                Some(carry)
            } else {
                None
            };
            entries.push((worker.source.clone(), carried));
        }
        let transfer = Transfer { version: 1, last: self.endpoints.last_spawn(), programs: entries };
        self.check_roster(&transfer)?;
        update.value = serde_json::to_value(transfer).map_err(|_| closed())?;
        Ok(Some(update))
    }

    fn match_run(&self, source: &Source, run: &Run, handle: &str, id: &str, adopting: bool) -> Result<()> {
        let agent = self.db.get_agent(&run.tree, handle).map_err(|_| closed())?;
        let pty = self.ptys.get(&run.tree, handle).ok_or_else(closed)?;
        if run.spawn == 0 || pty.run != run.spawn || pty.pty_id != id || id.is_empty() || pty.personal
            || !(pty.is_alive() || adopting && pty.exit_code().is_some_and(|c| c >= 0))
            || agent.agent_id != run.agent || agent.manifest.cli != source.program || agent.manifest.cwd != run.cwd
            || agent.lineage.conversation_id.as_ref() != Some(&run.session) || agent.lineage.fresh_unconfirmed
        {
            return Err(closed());
        }
        Ok(())
    }

    fn check_roster(&self, transfer: &Transfer) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for (source, entry) in &transfer.programs {
            if !seen.insert(source.program) || Source::read(self, source.program)? != *source {
                return Err(closed());
            }
            if let Some(entry) = entry && entry.run.spawn > transfer.last {
                return Err(closed());
            }
        }
        for pty in self.ptys.all().into_iter().filter(|p| !p.personal && p.is_alive()) {
            let stored = self.db.get_agent(&pty.tree_id, &pty.handle).map_err(|_| closed())?;
            if let Some(hold) = self.account_hold(stored.manifest.cli)
                && (hold.reason != olo_armada_proto::AccountReason::Managed || !transfer.programs.iter().any(|(owner, entry)| {
                    owner.program == stored.manifest.cli && entry.as_ref().is_some_and(|item| {
                        item.run.agent == stored.agent_id && item.run.tree == pty.tree_id && item.run.spawn == pty.run && item.pty_id == pty.pty_id
                    })
                }))
            {
                return Err(closed());
            }
        }
        Ok(())
    }

    /// Restore writers before the first inherited endpoint starts serving.
    ///
    /// # Safety
    /// Only this process's authenticated update may supply the plan and
    /// descriptors. The writer descriptors are taken once, on this thread.
    pub unsafe fn take_account_runs(self: &Arc<Self>, value: Option<serde_json::Value>, endpoints: &[crate::endpoints::EndpointHandoff]) -> Result<()> {
        if !self.takes_account_runs() {
            return if value.is_none() { Ok(()) } else { Err(closed()) };
        }
        if value.is_none() && self.pool.required(&self.home_dir) == Ok(false) {
            return Ok(());
        }
        let _lock = self.account_lock().map_err(|_| closed())?;
        self.account_holds();
        let transfer = match value {
            Some(value) => serde_json::from_value::<Transfer>(value).map_err(|_| closed())?,
            None => Transfer { version: 1, last: 0, programs: Vec::new() },
        };
        if transfer.version != 1 || transfer.last > i64::MAX as u64 {
            return Err(closed());
        }
        self.check_roster(&transfer)?;
        self.endpoints.include_spawn(transfer.last);
        let programs = Programs::default();
        for (source, item) in transfer.programs {
            let cli = source.program;
            let restored = if let Some(item) = item {
                let run = item.run;
                let mut matching = endpoints.iter().filter(|ep| ep.spawn == run.spawn || ep.agent_id == run.agent);
                let ep = matching.next().ok_or_else(closed)?;
                if matching.next().is_some() || ep.tree_id != run.tree || ep.agent_id != run.agent || ep.spawn != run.spawn {
                    return Err(closed());
                }
                self.match_run(&source, &run, &ep.handle, &item.pty_id, true)?;
                let operation = format!("{:016x}", run.spawn);
                // SAFETY: this is the sole consumer of each inherited writer.
                let writer = unsafe { Session::adopt(self, &self.pool, &self.home_dir, source.selection(&operation), item.writer) }.map_err(|_| closed())?;
                let root = source.selection(&operation).root(&self.pool, &self.home_dir).map_err(|_| closed())?;
                let program = self.agent_init.lock().unwrap().clone().ok_or_else(closed)?;
                self.install_status(cli, &root, &program).map_err(|_| closed())?;
                let agent = self.db.get_agent_by_id(&run.agent).map_err(|_| closed())?;
                source.bind_status(self, &agent, run.spawn, &root);
                if item.change.is_some() {
                    self.hold_account_sources(&run.tree, &ep.handle);
                }
                Some((run, item.pty_id, writer, item.change))
            } else {
                None
            };
            let worker = Worker::resume(self, source, restored)?;
            programs.by_program.lock().unwrap().insert(cli, worker);
        }
        // A stopped worker has no inherited terminal. Its saved intent
        // still needs a successor on a cold start and after exec.
        for cli in crate::pool::PROGRAMS {
            if programs.by_program.lock().unwrap().contains_key(&cli) { continue }
            let Some(change) = Change::resume_saved(&self.db, cli).map_err(|_| closed())? else { continue };
            let source = Source::from(change.owner());
            let active = Source::read(self, cli)?;
            if active != source && !change.progress().and_then(|p| p.switch.as_ref()).is_some_and(|s|
                active.id == s.to.id && active.sign_in == s.to.sign_in && source.generation.checked_add(1) == Some(active.generation)
            ) { return Err(closed()) }
            let worker = Worker::start(self, source)?;
            programs.by_program.lock().unwrap().insert(cli, worker);
        }
        self.ownership.programs.set(programs).map_err(|_| closed())?;
        for cli in crate::pool::PROGRAMS {
            if let Some(worker) = self.meter_for(cli) && let Ok(Some(saved)) = Change::resume_saved(&self.db, cli) {
                if saved.installed() {
                    worker.returning.store(true, SeqCst);
                    let _ = worker.tx.send(Request::Rollout);
                } else {
                    let _ = worker.tx.send(Request::Select(SelectionEvent::Resume));
                }
            }
        }
        // Adoption starts the reader before the workers exist. Catch
        // exits already reported by it before opening the first socket.
        for pty in self.ptys.all() {
            self.account_exit(&pty);
            if !pty.personal && pty.is_alive()
                && let Ok(agent) = self.db.get_agent(&pty.tree_id, &pty.handle)
                && let Some(worker) = self.meter_for(agent.manifest.cli)
            {
                let _ = worker.tx.send(Request::Read(pty.run, Input::Refresh));
            }
        }
        Ok(())
    }
}

impl Reservation {
    fn root(&self, engine: &ArmadaEngine) -> Result<std::path::PathBuf> {
        self.worker.source.selection(&format!("{:016x}", self.number())).root(&engine.pool, &engine.home_dir).map_err(|_| closed())
    }

    // Take the writer before reading settings or deciding whether the
    // agent can resume. Only the daemon can add a verified resume later.
    pub(in crate::engine) fn prepare(
        &self, engine: &Arc<ArmadaEngine>, agent: &crate::db::StoredAgent, stop: crate::pool::managed::Cancel,
    ) -> Result<crate::conversations::Store> {
        use crate::pool::managed::Launch;
        let m = &agent.manifest;
        let source = &self.worker.source;
        if m.cli != source.program || agent.agent_id != self.start.agent || m.tree_id != self.start.tree {
            return Err(closed());
        }
        let operation = format!("{:016x}", self.number());
        let launch = Launch {
            selection: source.selection(&operation),
            pool: &engine.pool,
            home: &engine.home_dir,
            carried: &crate::skills::carried_for(&engine.home_dir),
            workspace: None,
            bucket: m.model.as_deref(),
        };
        if m.env.contains_key("HOME") {
            return Err("Remove the HOME override before starting this managed program.".into());
        }
        let mut env = m.env.clone();
        env.insert("HOME".into(), engine.home_dir.to_string_lossy().into_owned());
        let cfg = PtySpawnConfig {
            argv: crate::harness::build_spawn_argv(m, None),
            cwd: m.cwd.clone().into(), cols: 120, rows: 40, env,
            env_strip: m.env_strip.clone(), allow_token_pool: false,
            init: engine.agent_init.lock().unwrap().clone(),
            supervise: None, run: self.number(), personal: false,
            inherit: Default::default(), job: None, gate: None,
        };
        let store = crate::conversations::Store::of(&engine.home_dir, &m.cwd, &m.env, &engine.reads_dir());
        let prepared = launch.prepare(engine.clone(), cfg, store, vec![], stop.clone(), |_| {}).map_err(|e| e.to_string())?;
        let (_, store, writer) = prepared.join().map_err(|_| closed())?.map_err(|_| {
            engine.account_hold(m.cli).filter(|h| h.reason != olo_armada_proto::AccountReason::Managed)
                .map_or_else(closed, |h| h.line())
        })?;
        self.attach(writer)?;
        if m.cli == CliKind::Antigravity && self.worker.returning.load(SeqCst) {
            managed::empty_conversations(&self.root(engine)?).map_err(|_| "Antigravity must start with an empty conversation store.".to_owned())?;
        }
        stop.wait(None).map_err(|_| closed())?;
        let current = engine.db.get_agent(&m.tree_id, &m.handle).map_err(|_| closed())?;
        if current.manifest != *m || current.agent_id != agent.agent_id {
            return Err(closed());
        }
        self.recheck(engine, &current)?;
        Ok(store)
    }

    pub(in crate::engine) fn configure(
        &self, engine: &ArmadaEngine, agent: &crate::db::StoredAgent, cfg: &mut PtySpawnConfig,
        resume: Option<&str>, workspace: &std::path::Path,
    ) -> Result<()> {
        use crate::pool::managed;
        let m = &agent.manifest;
        let root = self.root(engine)?;
        if let Some(id) = resume {
            let mut store = crate::conversations::Store::of(&engine.home_dir, &m.cwd, &m.env, &engine.reads_dir());
            store.managed(m.cli, &root);
            if !crate::conversations::managed_record(m.cli, &store, &m.cwd, id) {
                return Err("Armada could not verify this conversation in the managed folder.".into());
            }
        }
        managed::check_settings(m.cli, &cfg.argv, Some(workspace)).map_err(|_| closed())?;
        managed::bind(m.cli, &root, cfg, &engine.home_dir, m.model.as_deref(), resume).map_err(|_| closed())?;
        let program = cfg.init.as_deref().ok_or_else(closed)?;
        managed::settings::verify(m.cli, &root, program).map_err(|_| closed())?;
        self.worker.source.bind_status(engine, agent, self.number(), &root);
        Ok(())
    }
}

// Only an exact enabled ID can select an Antigravity bucket. A display
// name, an amount or the first entry in a group cannot identify it.
pub(in crate::engine) fn bucket(agent: &crate::db::StoredAgent) -> Option<&str> {
    match agent.manifest.cli {
        CliKind::Codex => Some("codex"),
        CliKind::Claude => Some("account"),
        CliKind::Antigravity => agent.lineage.started_with.as_ref().map_or(agent.manifest.model.as_deref(), |m| m.reported_model.as_deref().or(m.model.as_deref()))
            .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)),
        _ => None,
    }
}

impl Source {
    fn bind_status(&self, engine: &ArmadaEngine, agent: &crate::db::StoredAgent, spawn: u64, root: &Path) {
        if !matches!(self.program, CliKind::Claude | CliKind::Antigravity) { return }
        let Some(bucket) = bucket(agent) else { return };
        let Some(path) = engine.agy_auth.find_cli_binary(self.program) else { return };
        let Some(init) = engine.agent_init.lock().unwrap().clone() else { return };
        let (Ok(executable), Ok(helper)) = (std::fs::File::open(path), std::fs::File::open(init)) else { return };
        let binding = status::Binding {
            agent: agent.agent_id.clone(), spawn, program: self.program, process: OnceLock::new(),
            executable, helper, account: self.id.clone(), generation: self.generation, sign_in: self.sign_in,
            bucket: bucket.into(), trusted: status::Trusted::load(&engine.db, self.program, root, self.sign_in),
            #[cfg(test)]
            decisions: None,
        };
        let key = (agent.manifest.tree_id.clone(), agent.manifest.handle.clone());
        let mut runs = engine.runs.lock().unwrap();
        runs.entry(key).or_insert_with(|| crate::engine::RunMarks::taken_up(agent)).status = Some(Arc::new(binding));
    }
}

impl ArmadaEngine {
    // The monitor can replace AuthExpired with another screen or the exit
    // before the rollout gets the run lock. Keep the exact terminal ID.
    pub(in crate::engine) fn account_canary(&self, cli: CliKind, pty: &PtySession, rejected: bool) {
        let Some(worker) = self.meter_for(cli).filter(|w| w.returning.load(SeqCst)) else { return };
        if rejected {
            worker.seen.lock().unwrap().rejected_pty = Some(pty.pty_id.clone());
        }
        let _ = worker.tx.send(Request::Rollout);
    }

    pub(in crate::engine) fn account_returned(&self, _cli: CliKind) {
        let Some(programs) = self.ownership.programs.get() else { return };
        for worker in programs.by_program.lock().unwrap().values() {
            if worker.returning.load(SeqCst) {
                let _ = worker.tx.send(Request::Rollout);
            }
        }
    }

    pub(in crate::engine) fn account_roster_changed(&self) {
        let Some(programs) = self.ownership.programs.get() else { return };
        for worker in programs.by_program.lock().unwrap().values() {
            if !worker.gate.lock().unwrap().open {
                let _ = worker.tx.send(Request::Select(SelectionEvent::Resume));
            }
        }
    }

    pub(in crate::engine) fn account_save_failed(&self, cli: CliKind) -> bool {
        self.meter_for(cli).is_some_and(|w|w.failed_save.load(SeqCst))
    }

    pub(in crate::engine) fn account_worker_matches(&self, cli: CliKind, owner: Option<Account<'_>>, held: bool) -> bool {
        self.meter_for(cli).is_none_or(|worker| {
            let Some(owner) = owner else { return false };
            if worker.source != Source::from(owner) { return false }
            let gate = worker.gate.lock().unwrap();
            (gate.open || held) && gate.generation == owner.generation && gate.sign_in == owner.sign_in
        })
    }

    pub(in crate::engine) fn login_owner(&self, cli: CliKind) -> bool {
        let Ok(_held) = self.account_lock() else { return false };
        let Ok(roster) = self.pool.roster(cli) else { return false };
        self.meter_for(cli).is_none_or(|worker| {
            Source::from_roster(cli, &roster).is_ok_and(|source| source == worker.source)
                && worker.gate.lock().unwrap().generation == roster.generation
        })
    }

    pub(in crate::engine) fn login_finished(&self, cli: CliKind, roster: Option<Roster>) {
        if let Some(worker) = self.meter_for(cli) {
            let owner = roster.and_then(|r| Some((Source::from_roster(cli, &r).ok()?, r.generation)));
            let _ = worker.tx.send(Request::LoginFinished(owner));
        }
    }

    fn meter_for(&self, cli: CliKind) -> Option<Arc<Worker>> {
        self.ownership.programs.get()?.by_program.lock().unwrap().get(&cli).cloned()
    }

    pub(in crate::engine) fn account_samples(&self, binding: &status::Binding, samples: Vec<Sample>) -> Option<()> {
        let worker = self.meter_for(binding.program)?;
        let source = &worker.source;
        if binding.account != source.id || binding.generation != source.generation || binding.sign_in != source.sign_in
            || worker.gate.lock().unwrap().generation != source.generation
        {
            return None;
        }
        worker.tx.send(Request::Read(binding.spawn, Input::Report(samples))).ok()
    }

    pub(in crate::engine) fn account_failure(&self, caller: &olo_armada_proto::CallerContext, me: &crate::db::StoredAgent, report: &serde_json::Value) {
        let m = &me.manifest;
        let key = (m.tree_id.clone(), m.handle.clone());
        let Some(binding) = self.runs.lock().unwrap().get(&key).and_then(|r| r.status.clone()) else { return };
        let Some(pty) = self.ptys.get(&m.tree_id, &m.handle) else { return };
        if !pty.is_alive() || pty.run != binding.spawn || binding.program != CliKind::Claude
            || binding.accepts(caller, pty.pid as i32, true).is_none() || me.lineage.fresh_unconfirmed
        {
            return;
        }
        let Some(session) = me.lineage.conversation_id.as_deref() else { return };
        let now = self.clock_ms();
        let run = reader::Run { program: m.cli, bucket: &binding.bucket, session, cwd: Path::new(&m.cwd), started: now };
        if let Some(sample) = run.stop_failure(report, now) && let Some(worker) = self.meter_for(m.cli) {
            let _ = worker.tx.send(Request::Read(pty.run, Input::Failure(session.into(), sample)));
        }
    }

    pub(in crate::engine) fn account_screen(&self, me: &crate::db::StoredAgent, pty: &PtySession, text: &str) {
        let cli = me.manifest.cli;
        if !matches!(cli, CliKind::Codex | CliKind::Antigravity) || pty.personal { return }
        let Some(worker) = self.meter_for(cli) else { return };
        let Some(bucket) = bucket(me) else { return };
        let now = self.clock_ms();
        let run = reader::Run { program: cli, bucket, session: "", cwd: Path::new(&me.manifest.cwd), started: now };
        let samples = run.screen(text, now);
        if samples.is_empty() { return }
        let mut seen = worker.seen.lock().unwrap();
        if seen.screen_spawn == pty.run && seen.screen.len() == samples.len()
            && samples.iter().zip(&seen.screen).all(|(new, old)| new.source == old.source && new.period == old.period
                && new.bucket == old.bucket && new.repeats(old))
        {
            return;
        }
        seen.screen_spawn = pty.run;
        seen.screen.clone_from(&samples);
        drop(seen);
        let _ = worker.tx.send(Request::Read(pty.run, Input::Report(samples)));
    }

    pub(in crate::engine) fn account_turn(&self, me: &crate::db::StoredAgent, spawn: u64) {
        if let Some(worker) = self.meter_for(me.manifest.cli) {
            let _ = worker.tx.send(Request::Read(spawn, Input::Turn));
        }
    }
}

enum Input {
    Refresh,
    Files,
    Report(Vec<Sample>),
    Failure(String, Sample),
    Turn,
    Deadline,
    Checked(u64),
}

pub(in crate::engine) const FRESH: i64 = 60_000;

struct Feed {
    path: PathBuf,
    session: String,
    cursor: reader::Transcript,
    dirty: Arc<AtomicBool>,
    _watch: olo_watch::Watch,
}

impl Feed {
    fn open(path: PathBuf, session: &str, spawn: u64, target: Weak<Sender<Request>>) -> Option<Self> {
        let dirty = Arc::new(AtomicBool::new(false));
        let pending = dirty.clone();
        // Subscribe before the first read. Clear the bit before each
        // batch so an append during that batch earns another turn.
        let watch = olo_watch::watch([path.clone()], move |_| {
            if !pending.swap(true, SeqCst) && let Some(tx) = target.upgrade() {
                let _ = tx.send(Request::Read(spawn, Input::Files));
            }
        })?;
        Some(Self { path, session: session.into(), cursor: reader::Transcript::default(), dirty, _watch: watch })
    }
}

struct Meter {
    target: Weak<Sender<Request>>,
    agent: String,
    feed: Option<Feed>,
    spawn: u64,
    bucket: String,
    decision: Option<quota::Decision>,
    missing: bool,
    serial: u64,
    demand: Option<Arc<check::Demand>>,
}

impl Meter {
    fn new(target: Weak<Sender<Request>>) -> Self {
        Self { target, agent: String::new(), feed: None, spawn: 0, bucket: String::new(), decision: None, missing: false, serial: 0, demand: None }
    }

    fn send(&self, spawn: u64, input: Input) {
        if let Some(tx) = self.target.upgrade() {
            let _ = tx.send(Request::Read(spawn, input));
        }
    }

    fn leave(&mut self) {
        self.feed = None;
        self.decision = None;
        self.missing = false;
        if let Some(demand) = self.demand.take() {
            demand.stop.cancel();
            *demand.current.lock().unwrap() = None;
        }
    }

    fn next(&self, rx: &Receiver<Request>, engine: &Weak<ArmadaEngine>, frozen: bool, selection: Option<i64>) -> Option<Request> {
        let deadline = self.decision.as_ref().and_then(|d| d.expires.into_iter().chain(d.resets).min());
        let Some(at) = selection.or(deadline).filter(|_| !frozen) else { return rx.recv().ok() };
        let left = at.saturating_sub(engine.upgrade()?.clock_ms());
        if left <= 0 {
            match rx.try_recv() {
                Ok(request) => return Some(request),
                Err(mpsc::TryRecvError::Disconnected) => return None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(left as u64)) {
                Ok(request) => return Some(request),
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        if selection.is_some() { return Some(Request::Select(SelectionEvent::Resume)) }
        Some(Request::Read(self.spawn, Input::Deadline))
    }

    fn read(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, spawn: u64, id: &str, input: Input) {
        // Disarm first. A failed verification must not leave a past
        // deadline at the head of an otherwise idle worker.
        let prior = self.decision.take();
        let Ok(agent) = engine.db.get_agent_by_id(&self.agent) else { return };
        let m = &agent.manifest;
        let Some(pty) = engine.ptys.get(&m.tree_id, &m.handle) else { return };
        let Some(endpoint) = engine.endpoints.get(&m.tree_id, &m.handle) else { return };
        if pty.run != spawn || pty.pty_id != id || pty.personal || !pty.is_alive() || m.cli != source.program
            || endpoint.agent_id != self.agent || endpoint.spawn != spawn || endpoint.is_closed()
        {
            return;
        }
        let Some(bucket) = bucket(&agent) else { self.leave(); return };
        let changed = self.spawn != spawn || self.bucket != bucket;
        if changed {
            self.leave();
            self.spawn = spawn;
            self.bucket = bucket.into();
        }
        let session = agent.lineage.conversation_id.as_deref().filter(|_| !agent.lineage.fresh_unconfirmed);
        let now = engine.clock_ms();
        let mut missing = matches!(input, Input::Turn);
        let mut samples = Vec::new();
        match input {
            Input::Report(values) => {
                missing = values.is_empty();
                samples = values;
            }
            Input::Failure(key, value) if session == Some(&key) => samples.push(value),
            Input::Files | Input::Refresh | Input::Turn => {
                let path = session.and_then(|session| source.record(engine, &agent, spawn, session));
                if self.feed.as_ref().is_some_and(|f| Some(&f.path) != path.as_ref() || Some(f.session.as_str()) != session) {
                    self.feed = None;
                }
                if self.feed.is_none() && let (Some(path), Some(key)) = (path, session) {
                    self.feed = Feed::open(path, key, spawn, self.target.clone());
                }
                if let Some(feed) = &mut self.feed {
                    feed.dirty.store(false, SeqCst);
                    let start = engine.run_began(&agent, pty.pid).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                    if let Some(start) = start {
                        let run = reader::Run { program: m.cli, bucket, cwd: Path::new(&m.cwd), session: &feed.session, started: start.as_millis() as i64 };
                        if let Ok((batch, more)) = feed.cursor.appended(&run, &feed.path) {
                            samples = batch;
                            if more && !feed.dirty.swap(true, SeqCst) {
                                self.send(spawn, Input::Files);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        for sample in &mut samples { sample.spawn = spawn; }
        let owner = engine.stable_ownership();
        let Some(worker) = engine.meter_for(m.cli) else { return };
        let paused = !worker.gate.lock().unwrap().open;
        if endpoint.is_closed() || !pty.is_alive() || !engine.ptys.get(&pty.tree_id, &pty.handle).is_some_and(|p| Arc::ptr_eq(&p, &pty))
            || worker.source != *source || worker.gate.lock().unwrap().generation != source.generation
        {
            return;
        }
        let clock = quota::Clock { now, since: now.saturating_sub(FRESH) };
        let Ok(decision) = source.account().measure(&engine.db, clock, &[bucket], samples, paused, Some(&[spawn])) else { return };
        drop(owner);
        if decision.changed {
            engine.account_view_changed();
        }
        let why = if decision.recheck {
            Some(check::Trigger::Disagreement)
        } else if !changed && prior.as_ref().is_some_and(|d| d.resets.is_some_and(|t| t <= now)) {
            Some(check::Trigger::Reset)
        } else if !changed && prior.as_ref().is_some_and(|d| d.near && d.expires.is_some_and(|t| t <= now)) {
            Some(check::Trigger::StaleBoundary)
        } else if missing && decision.lowest.is_none() && !self.missing {
            self.missing = true;
            Some(check::Trigger::Missing)
        } else {
            None
        };
        if decision.lowest.is_some() { self.missing = false; }
        self.decision = Some(decision);
        if self.demand.is_none() && let Some(why) = why {
            self.request(engine, source, why);
        }
    }

    fn request(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, why: check::Trigger) {
        let Ok(stop) = crate::pool::managed::Cancel::new() else { return };
        self.serial += 1;
        let n = self.serial;
        let spawn = self.spawn;
        let target = self.target.clone();
        let selection = check::Target {
            program: source.program, account: source.id.clone(), paused: engine.meter_for(source.program).is_some_and(|w| !w.gate.lock().unwrap().open),
            generation: source.generation, sign_in: source.sign_in, buckets: vec![self.bucket.clone()],
        };
        let demand = Arc::new(check::Demand {
            current: std::sync::Mutex::new(Some(selection)), stop, freshness: Duration::from_millis(FRESH as u64),
            decisions: Box::new(move |answer| {
                if !matches!(answer, Err(check::Failure::Writer(crate::pool::managed::State::Busy)))
                    && let Some(tx) = target.upgrade()
                {
                    let _ = tx.send(Request::Read(spawn, Input::Checked(n)));
                }
            }),
        });
        self.demand = Some(demand.clone());
        engine.request_quota(demand, why);
    }
}

impl Source {
    fn record(&self, engine: &ArmadaEngine, agent: &crate::db::StoredAgent, spawn: u64, session: &str) -> Option<PathBuf> {
        let m = &agent.manifest;
        let path = Path::new(agent.lineage.transcript_path.as_deref()?);
        let root = self.selection(&format!("{spawn:016x}")).root(&engine.pool, &engine.home_dir).ok()?;
        let base = match self.program {
            CliKind::Claude => root.join("projects").join(crate::harness::claude_project_key(&m.cwd)),
            CliKind::Codex => root.join("sessions"),
            _ => return None,
        };
        // A symlink above the managed root can give it two names.
        // Below that root, reject links and parent components.
        let pool = engine.pool.folder(&engine.home_dir)?;
        let canonical = pool.canonicalize().ok()?.join(base.strip_prefix(&pool).ok()?);
        let suffix = path.strip_prefix(&base).or_else(|_| path.strip_prefix(&canonical)).ok()?;
        if !suffix.components().all(|c| matches!(c, std::path::Component::Normal(_))) { return None }
        let path = canonical.join(suffix);
        if path.canonicalize().ok()? != path { return None }
        let file = path.file_name()?.to_str()?;
        let matches = if self.program == CliKind::Claude {
            file == format!("{session}.jsonl") && path.parent() == Some(canonical.as_path())
        } else {
            file.starts_with("rollout-") && file.ends_with(&format!("-{session}.jsonl"))
        };
        matches.then(|| path.to_owned())
    }
}

// The program worker owns the change. Replies carry its change ID and
// sign-in. No run hold or SQLite transaction crosses a native check.
use crate::db::handoff::change::{Child, Reason, Step, Switch};
use crate::pool::managed::{self, State, Version};

enum SelectionEvent {
    Resume,
    Checked(String, Version, std::result::Result<quota::Decision, check::Failure>),
    Published(String, std::result::Result<(), State>),
    Family(String, Result<Vec<Child>>),
}

#[derive(Default)]
struct Selecting {
    demand: Option<Arc<check::Demand>>,
    publishing: Option<crate::engine::account_login::Choice>,
    family: bool,
    due: Option<i64>,
}

impl Selecting {
    fn busy(&self) -> bool {
        self.family || self.publishing.is_some() || self.demand.is_some()
    }

    fn advance(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, pause: &mut Paused<'_>, event: SelectionEvent) -> Result<()> {
        if engine.changing_mode(source.program) {
            self.due = None;
            return Ok(());
        }
        let change = &mut pause.change;
        let worker = engine.meter_for(source.program).ok_or_else(closed)?;
        if worker.source != *source || !Arc::ptr_eq(&worker.gate, &pause.launches.worker)
            || worker.gate.lock().unwrap().generation != source.generation || !change.settled() {
            return Err(closed());
        }
        let db = &engine.db;
        let mut buckets = Vec::new();
        for (run, _) in change.interrupted() {
            let agent = db.get_agent_by_id(&run.agent).map_err(|_| closed())?;
            if agent.manifest.cli != source.program || agent.manifest.cwd != run.cwd || agent.manifest.tree_id != run.tree { return Err(closed()) }
            let name = bucket(&agent).ok_or_else(closed)?.to_owned();
            if !buckets.contains(&name) { buckets.push(name); }
        }
        if buckets.is_empty() && change.progress().is_some_and(|p| p.requested.is_some()) {
            match source.program {
                CliKind::Codex => buckets.push("codex".into()),
                CliKind::Claude => buckets.push("account".into()),
                _ => {}
            }
        }
        let now = engine.clock_ms();
        let clock = quota::Clock { now, since: now.saturating_sub(FRESH) };
        let mut checked = None;
        match event {
            SelectionEvent::Resume if self.busy() => return Ok(()),
            SelectionEvent::Resume => {}
            SelectionEvent::Family(id, result) => {
                if !self.family || id != change.id() { return Err(closed()) }
                self.family = false;
                change.save_children(db, result?).map_err(|_| closed())?;
            }
            SelectionEvent::Published(id, outcome) => {
                if id != change.id() { return Err(closed()) }
                let _permit = self.publishing.take().ok_or_else(closed)?;
                if matches!(outcome, Err(State::Retry | State::Busy)) {
                    self.due = Some(change.retry_publication(db, now).map_err(|_|closed())?);
                    return Ok(());
                }
                outcome.map_err(|_| closed())?;
                return engine.resume_change(&worker, change);
            }
            SelectionEvent::Checked(id, version, answer) => {
                if id != change.id() || self.demand.take().is_none() { return Err(closed()) }
                match answer {
                    Ok(_) => checked = Some(version),
                    Err(check::Failure::Off | check::Failure::Unknown | check::Failure::Older(_) |
                        check::Failure::Version | check::Failure::Output(_)) => checked = Some(version),
                    Err(check::Failure::Timeout | check::Failure::Writer(State::Retry)) => {
                        change.mark(db, &version, Reason::Outage, &buckets, clock).map_err(|_| closed())?;
                    }
                    Err(_) => return Err(closed()),
                }
            }
        }
        self.due = None;
        if change.stop_due().is_some_and(|at| at <= now) {
            let prior = change.clone();
            let engine = engine.clone();
            std::thread::Builder::new().name("account-subtree".into()).spawn(move || {
                let result = engine.stop_descendants(&prior);
                let _ = worker.tx.send(Request::Select(SelectionEvent::Family(prior.id().into(),result)));
            }).map_err(|_| closed())?;
            self.family = true;
            return Ok(())
        }
        // A sign-in defers the choice, never the subtree deadline. Its
        // final outcome wakes this worker separately from the quota queue.
        let Some(permit) = engine.choose_account(source.program) else {
            self.due = change.stop_due();
            return Ok(());
        };
        if let Some(switch) = change.progress().and_then(|p| p.switch.clone()) {
            if let Some(at) = change.progress().and_then(|p|p.wake).filter(|t|*t > now) {
                self.due = Some(at);
                return Ok(())
            }
            return self.publish(engine, worker, change, permit, switch);
        }
        let roster = engine.pool.directory(source.program).map_err(|_| closed())?.eligible();
        if Source::from_roster(source.program, &roster)? != *source { return Err(closed()) }
        let previous = change.progress().and_then(|p| p.deadline.map(|_|p.wake));
        let choice = change.choose(db, &roster.accounts, &buckets, clock).map_err(|_| closed())?;
        match choice {
            Step::Wait(at) => {
                let messages = change.drain_children(db, now, |tree, handle| {
                    engine.ptys.get(tree,handle).filter(|p| p.is_alive() && !p.personal).map(|p| (p.run,p.pty_id.clone()))
                }).map_err(|_| closed())?;
                self.due = at.into_iter().chain(change.stop_due()).min();
                if previous != Some(at) {
                    engine.lead_news(change, stop::News::Waiting { wake: at, expected: change.expected_reset() }, None);
                    engine.account_view_changed();
                }
                if !messages.is_empty() {
                    let engine = engine.clone();
                    let children = change.children().to_vec();
                    std::thread::Builder::new().name("account-notices".into()).spawn(move || {
                        for item in messages {
                            let Some(child) = children.iter().find(|c| c.tree == item.tree_id && c.handle == item.agent_handle) else { continue };
                            let held = engine.hold_run_queued(&child.tree, &child.handle, crate::engine::RunWork::Drain);
                            let Ok(agent) = engine.db.get_agent_by_id(&child.agent) else { continue };
                            if !engine.db.account_blocked(&agent) || !engine.child_matches(child) { continue }
                            let delivery = engine.give_entry_now(&agent, &item, false);
                            drop(held);
                            if let Ok(begun) = delivery { engine.deliver_finish(vec![begun]); }
                        }
                    }).map_err(|_| closed())?;
                }
                Ok(())
            }
            Step::Try(id) => {
                let version = roster.accounts.iter().find(|a| a.id == id).ok_or_else(closed)?;
                let confirmed = checked.as_ref().is_some_and(|v| v.id == id && v.sign_in == version.sign_in);
                if !confirmed && !buckets.is_empty() && source.program == CliKind::Antigravity {
                    change.mark(db, version, Reason::Checking, &buckets, clock).map_err(|_| closed())?;
                    let selection = check::Target { program: source.program, account: id, paused: false,
                        generation: source.generation, sign_in: version.sign_in, buckets };
                    let tx = Arc::downgrade(&worker.tx);
                    let key = change.id().to_owned();
                    let version = version.clone();
                    let demand = Arc::new(check::Demand {
                        current: std::sync::Mutex::new(Some(selection)),
                        stop: managed::Cancel::new().map_err(|_| closed())?, freshness: Duration::from_millis(FRESH as u64),
                        decisions: Box::new(move |answer| {
                            if !matches!(answer, Err(check::Failure::Writer(State::Busy))) && let Some(tx) = tx.upgrade() {
                                let _ = tx.send(Request::Select(SelectionEvent::Checked(key.clone(), version.clone(), answer)));
                            }
                        }),
                    });
                    self.demand = Some(demand.clone());
                    engine.request_quota(demand, check::Trigger::UnknownCandidate);
                    return Ok(());
                }
                change.mark(db, version, Reason::Selected, &buckets, clock).map_err(|_| closed())?;
                if id == source.id {
                    change.recovered(db).map_err(|_| closed())?;
                    return engine.resume_change(&worker, change);
                }
                let stopped = engine.stopped_copies(source,change)?;
                change.stage_with(db, roster.active().map_err(|_| closed())?.clone(), version.clone(), stopped).map_err(|_| closed())?;
                engine.account_view_changed();
                self.publish(engine, worker, change, permit, change.progress().and_then(|p| p.switch.clone()).ok_or_else(closed)?)
            }
        }
    }

    fn publish(&mut self, engine: &Arc<ArmadaEngine>, worker: Arc<Worker>, change: &Change, permit: crate::engine::account_login::Choice, switch: Switch) -> Result<()> {
        let key = change.id().to_owned();
        let prior = change.clone();
        let engine = engine.clone();
        std::thread::Builder::new().name("account-switch".into()).spawn(move || {
            let source = &worker.source;
            let cli = source.program;
            let result = engine.pool.switch_native(cli, source.generation, &switch, &engine.home_dir, |root| {
                for (run, _) in prior.interrupted() {
                    let agent = engine.db.get_agent_by_id(&run.agent).map_err(|_| State::Conflict)?;
                    let m = &agent.manifest;
                    if m.cli != cli || m.cwd != run.cwd || m.tree_id != run.tree || m.env.contains_key("HOME") { return Err(State::Override) }
                    managed::check_settings(cli, &crate::harness::build_spawn_argv(m, None), None)?;
                }
                let init = engine.agent_init.lock().unwrap().clone().ok_or(State::Override)?;
                engine.install_status(cli, root, &init)?;
                managed::settings::verify(cli, root, &init)?;
                if cli == CliKind::Antigravity { managed::empty_conversations(root)?; }
                Ok(())
            }, |socket| {
                use std::io::Write;
                let pinned = {
                    let gate = worker.gate.lock().unwrap();
                    !gate.open && gate.generation == source.generation
                };
                if !pinned || !engine.meter_for(cli).is_some_and(|w| Arc::ptr_eq(&w, &worker))
                    || !prior.current(&engine.db).unwrap_or(false) { return Err(State::Conflict) }
                socket.write_all(b"P").map_err(|_| State::Retry)
            });
            let _ = worker.tx.send(Request::Select(SelectionEvent::Published(key, result)));
        }).map_err(|_| closed())?;
        self.publishing = Some(permit);
        Ok(())
    }
}

impl ArmadaEngine {
    // Save the other conversations before retiring the old directory.
    // Their first messages can wait in the inbox until a person starts them.
    fn stopped_copies(&self,source:&Source,change:&Change) -> Result<BTreeMap<String,(String,String)>> {
        let mut copies=BTreeMap::new();
        for agent in self.db.list_stored_agents(None).map_err(|_|closed())? {
            let m=&agent.manifest;
            if m.cli!=source.program || !matches!(agent.state,olo_armada_proto::AgentState::Stopped)
                || change.interrupted().any(|(r,_)| r.agent==agent.agent_id) { continue }
            let Some(id)=agent.lineage.conversation_id.as_deref().filter(|id| !id.is_empty()) else { continue };
            let Some(path)=agent.lineage.transcript_path.as_deref() else { continue };
            let root=source.selection("0000000000000000").root(&self.pool,&self.home_dir).map_err(|_|closed())?;
            if !Path::new(path).starts_with(&root) { continue }
            let run=Run{tree:m.tree_id.clone(),agent:agent.agent_id.clone(),spawn:0,session:id.into(),cwd:m.cwd.clone()};
            if let Some(copy)=source.keep(self,&agent,&run,change.id()) {
                copies.insert(agent.agent_id.clone(),(id.into(),copy));
            } else {
                use crate::db::handoff::caller::{hold,Cause};
                hold(&self.db,&m.tree_id,Cause::Project,change.id()).map_err(|_|closed())?;
            }
        }
        Ok(copies)
    }

    fn resume_change(self: &Arc<Self>, old: &Arc<Worker>, change: &mut Change) -> Result<()> {
        let cli = old.source.program;
        let current = Source::read(self, cli)?;
        let programs = self.ownership.programs.get().ok_or_else(closed)?;
        if programs.updating.load(SeqCst) || !self.meter_for(cli).is_some_and(|w| Arc::ptr_eq(&w, old)) {
            return Err(closed());
        }
        let changed = !change.installed();
        if !changed {
            if Source::from(change.owner()) != current { return Err(closed()) }
        } else {
            change.accept_switch(&self.db, current.account()).map_err(|_| closed())?;
        }
        let new = Worker::start(self, current)?;
        {
            let mut map = programs.by_program.lock().unwrap();
            if programs.updating.load(SeqCst) || !map.get(&cli).is_some_and(|w| Arc::ptr_eq(w, old)) {
                return Err(closed());
            }
            old.retire();
            map.insert(cli, new.clone());
        }
        new.returning.store(true, SeqCst);
        if changed {
            self.account_news(cli, change.id(), AccountStep::Changed, "Armada changed the active account.");
        }
        self.account_view_changed();
        new.tx.send(Request::Rollout).map_err(|_| closed())
    }

    fn return_ended(&self, source:&Source, spawn:u64) {
        if self.meter_for(source.program).is_some_and(|w|w.source==*source && w.returning.load(SeqCst))
            && let Ok(Some(mut change))=Change::resume_saved(&self.db,source.program)
            && Source::from(change.owner())==*source && change.ended(&self.db,spawn).is_ok()
        {
            self.account_returned(source.program);
        }
    }

    pub(in crate::engine) fn return_one(self: &Arc<Self>, source: &Source) -> Result<()> {
        if self.changing_mode(source.program) { return Ok(()) }
        let db = &self.db;
        let Some(mut change) = Change::resume_saved(db, source.program).map_err(|_| closed())? else { return Ok(()) };
        if !change.installed() || *source != Source::from(change.owner()) || Source::read(self, source.program)? != *source {
            return Err(closed());
        }
        for (id,(session,copy)) in &change.progress().ok_or_else(closed)?.stopped {
            let lookup = || match db.get_agent_by_id(id) {
                Ok(agent) if agent.manifest.cli == source.program => Ok(Some(agent)),
                Ok(_) | Err(crate::db::DbError::NotFound(_)) => Ok(None),
                Err(_) => Err(closed()),
            };
            let Some(old) = lookup()? else { continue };
            let m = &old.manifest;
            let _held = self.hold_run_queued(&m.tree_id, &m.handle, crate::engine::RunWork::Start);
            let Some(agent) = lookup()? else { continue };
            if agent.manifest.tree_id != m.tree_id || agent.manifest.handle != m.handle
                || self.ptys.get(&m.tree_id, &m.handle).is_some() || !change.current(db).unwrap_or(false)
            {
                return Err(closed());
            }
            self.account_handover(&agent, session, copy).map_err(|_| closed())?;
        }
        let runs: Vec<_> = change.interrupted().map(|(r, path)| (r.clone(), path.map(str::to_owned))).collect();
        for (run, path) in runs {
            let row = change.returning(&run.agent).ok_or_else(closed)?.clone();
            if row.done { continue }
            let agent = db.get_agent_by_id(&run.agent).map_err(|_| closed())?;
            let m = &agent.manifest;
            if m.tree_id != run.tree || m.cwd != run.cwd || m.cli != source.program { return Err(closed()) }
            let handle = &m.handle;
            let held = self.hold_run_queued(&run.tree, handle, crate::engine::RunWork::Start);
            let agent = db.get_agent(&run.tree, handle).map_err(|_| closed())?;
            if agent.agent_id != run.agent || agent.manifest.cwd != run.cwd || agent.manifest.cli != source.program
                || !change.current(db).unwrap_or(false) { return Err(closed()) }
            if change.declined(db,&run).map_err(|_| "Armada could not check for a manual stop.".to_owned())? {
                if row.prompt.is_none() && let Some(copy) = path.as_deref() {
                    self.account_handover(&agent,&run.session,copy).map_err(|_|closed())?;
                }
                change.update_return(db,&run.agent,|r| r.done = true).map_err(|_|closed())?;
                continue;
            }
            let live = if let Some(pty) = self.ptys.get(&run.tree, handle) {
                if pty.personal || pty.run == run.spawn || row.spawn != Some(pty.run) {
                    return Err("The running terminal does not match the reserved start.".into());
                }
                let alive = pty.is_alive();
                if !alive && (!row.ended || pty.exit_code().is_none_or(|code| code < 0)) { return Ok(()) }
                if matches!(agent.state, olo_armada_proto::AgentState::AuthExpired { .. })
                    || self.meter_for(source.program).is_some_and(|w| w.source == *source
                        && w.seen.lock().unwrap().rejected_pty.as_ref() == Some(&pty.pty_id))
                {
                    let roster = self.pool.roster(source.program).map_err(|_| closed())?;
                    if Source::from_roster(source.program, &roster)? != *source { return Err(closed()) }
                    let version = roster.active().map_err(|_| closed())?;
                    let now = self.clock_ms();
                    let buckets = [bucket(&agent).ok_or_else(closed)?.to_owned()];
                    if !change.rejected(version) {
                        change.mark(db,version,Reason::Rejected,&buckets,quota::Clock {now,since:now.saturating_sub(FRESH)}).map_err(|_| closed())?;
                        let _ = self.emit(&run.tree,Some(&run.agent),Some(handle),olo_armada_proto::EventKind::StateChanged,
                            format!("{handle} could not start. Sign in again."),serde_json::json!({"account_sign_in_required":true}),None);
                    }
                    if !row.prompt.as_deref().is_some_and(|id| change.queued(db, &run.tree, handle, id).unwrap_or(false)) {
                        return Err("Check the first message before changing accounts again.".into());
                    }
                    self.stop_run_held(&run.tree,handle,m.cli,&agent.state);
                    db.update_agent_if(&run.tree,handle,|a|{
                        if a.agent_id!=run.agent {return false}
                        a.state=olo_armada_proto::AgentState::Stopped;
                        true
                    }).map_err(|_|closed())?;
                    if pty.wait_exit()<0 { return Err(closed()) }
                    self.account_returned(source.program);
                    return Ok(())
                }
                // Natural exits stay in the table. Only use the retry path
                // after the monitor saved the exit and the writer finished.
                if !alive && !matches!(agent.state, olo_armada_proto::AgentState::Exited { .. } | olo_armada_proto::AgentState::Done) {
                    return Ok(());
                }
                alive.then_some(pty)
            } else { None };
            if let Some(pty) = live {
                let Some(id) = agent.lineage.conversation_id.as_deref().filter(|s| !s.is_empty()) else { return Ok(()) };
                if id == run.session { return Err("The new terminal reopened the previous conversation.".into()) }
                if agent.lineage.fresh_unconfirmed { return Ok(()) }
                let worker=self.meter_for(source.program).filter(|w| w.source==*source).ok_or_else(closed)?;
                let expected=Some((run.agent.clone(),run.tree.clone(),pty.run,pty.pty_id.clone()));
                if !worker.ask(|reply|Request::BeforeRestart(expected,reply))? { return Ok(()) }
                if self.match_run(source, &Run { spawn: pty.run, session: id.into(), ..run.clone() }, handle, &pty.pty_id, false).is_err() {
                    return Err(closed());
                }
                let prompt = row.prompt.as_deref().ok_or_else(closed)?;
                if !change.delivered(db, &run.tree, handle, prompt).map_err(|_| closed())? { return Ok(()) }
                change.update_return(db, &run.agent, |r| r.done = true).map_err(|_| closed())?;
                self.release_account_sources(&run.tree, handle);
                let _ = self.emit(&run.tree, Some(&run.agent), Some(handle), olo_armada_proto::EventKind::StateChanged,
                    format!("{handle} resumed in a fresh session with the saved transcript."),
                    serde_json::json!({"account_change":change.id(),"program":source.program,"account_step":AccountStep::Resumed}), None);
                self.lead_news(&change, stop::News::Back, Some(&run.agent));
                self.waiting_children(&change, &agent);
                continue;
            }
            if self.endpoints.get(&run.tree,handle).is_some() || change.other_hold(db,&run).map_err(|_|closed())? { continue }
            if row.spawn.is_some() {
                if !row.ended { return Ok(()) }
                let worker=self.meter_for(source.program).filter(|w|w.source==*source).ok_or_else(closed)?;
                if !worker.ask(|reply|Request::BeforeRestart(None,reply))? { return Ok(()) }
                let prompt=row.prompt.as_deref().ok_or_else(closed)?;
                if !change.queued(db, &run.tree, handle, prompt).map_err(|_| closed())? {
                    return Err("Check the first message before retrying this start.".into());
                }
                let roster=self.pool.roster(source.program).map_err(|_|closed())?;
                if Source::from_roster(source.program,&roster)?!=*source {return Err(closed())}
                if change.rejected(roster.active().map_err(|_|closed())?) {
                    return worker.tx.send(Request::Rechoose(Box::new(change))).map_err(|_|closed());
                }
            }
            if row.attempts>=2 { return Err(format!("Retry the start of {handle} after checking the failed launch.")) }
            let Some(copy) = path else { continue };
            let prompt = if let Some(prompt) = row.prompt {
                // After a failed first launch the generated ID may still
                // be provisional. Only reuse the original, unsent handover.
                let previous = agent.lineage.left.last().is_some_and(|left| {
                    left.id == run.session && left.plain_copy.as_deref() == Some(copy.as_str())
                });
                if !previous || !change.queued(db, &run.tree, handle, &prompt).map_err(|_| closed())?
                    || agent.lineage.conversation_id.is_some() && !agent.lineage.fresh_unconfirmed
                    || agent.lineage.transcript_path.is_some() || agent.manifest.conversation_id.is_some()
                {
                    return Err("Check the interrupted conversation before retrying its first message.".into());
                }
                if agent.lineage.fresh_unconfirmed {
                    let (_, changed) = db.update_agent_if(&run.tree, handle, |a| {
                        if a.agent_id != run.agent || a.lineage != agent.lineage { return false }
                        a.lineage.conversation_id = None;
                        a.lineage.cli_session_id = None;
                        a.lineage.fresh_unconfirmed = false;
                        true
                    }).map_err(|_| closed())?;
                    if !changed { return Err(closed()) }
                }
                prompt
            } else {
                self.account_handover(&agent, &run.session, &copy).map_err(|_| closed())?
            };
            change.update_return(db, &run.agent, |r| {
                r.prompt = Some(prompt);
                r.spawn=None;
                r.ended=false;
                r.attempts += 1;
            }).map_err(|_| closed())?;
            let start = self.start_held(&run.tree, handle, &olo_armada_proto::CallerContext::operator(), &held,
                &crate::engine::activity::Actor::default());
            if start.is_err() && self.ptys.get(&run.tree,handle).is_none() && row.attempts == 0 && self.endpoints.get(&run.tree, handle).is_none()
                && let Some(worker) = self.meter_for(source.program)
                && worker.ask(|reply| Request::BeforeRestart(None, reply))?
            {
                let _ = worker.tx.send(Request::Rollout);
            }
            return Ok(());
        }
        self.release_descendants(&mut change)?;
        if change.ready_to_release(db).map_err(|_|closed())? {
            change.finish_rollout(db).map_err(|_| closed())?;
            self.account_news(source.program, change.id(), AccountStep::Finished, "Armada finished the account handoff.");
            self.account_view_changed();
            if let Some(worker) = self.meter_for(source.program).filter(|w| w.source == *source) {
                worker.returning.store(false, SeqCst);
            }
        }
        Ok(())
    }
}

impl ArmadaEngine {
    fn child_matches(&self, child: &Child) -> bool {
        child.run.as_ref().is_some_and(|(spawn, id)| {
            self.endpoints.of_principal(&child.agent, *spawn).is_some_and(|ep| ep.tree_id == child.tree && ep.handle == child.handle)
                && self.ptys.get(&child.tree, &child.handle).is_some_and(|p| !p.personal && p.run == *spawn && p.pty_id == *id)
        })
    }

    fn stop_descendants(&self, prior: &Change) -> Result<Vec<Child>> {
        let mut children = prior.children().to_vec();
        for child in &mut children {
            if child.released || child.stopped.is_some() { continue }
            let (tree,handle) = (&child.tree,&child.handle);
            let held = self.hold_run_queued(tree, handle, crate::engine::RunWork::Drain);
            let agent = self.db.get_agent(tree,handle).map_err(|_| closed())?;
            if agent.agent_id != child.agent || agent.manifest.cli != child.cli || !self.db.account_blocked(&agent)
                || !prior.current(&self.db).unwrap_or(false) { return Err(closed()) }
            self.hold_account_sources(tree,handle);
            if let Some(pty) = self.ptys.get(tree,handle) {
                if !self.child_matches(child) { return Err(closed()) }
                self.stop_run_held(tree, handle, child.cli, &agent.state);
                if pty.wait_exit() < 0 { return Err(closed()) }
                let (stopped, saved) = self.db.update_agent_if(tree,handle,|agent| {
                    if agent.agent_id != child.agent { return false }
                    agent.state = olo_armada_proto::AgentState::Stopped;
                    true
                }).map_err(|_| closed())?;
                if !saved { return Err(closed()) }
                child.stopped = Some(stopped.updated_at);
                self.told(&stopped);
            } else if agent.state.is_live() || self.endpoints.get(tree,handle).is_some() {
                return Err(closed());
            } else {
                // A manual stop, or a child already down at the snapshot.
                child.run = None;
                child.stopped = Some(agent.updated_at);
            }
            self.db.retire_drain_notice(tree,handle).map_err(|_| closed())?;
            drop(held);
            let verified = || prior.current(&self.db).unwrap_or(false)
                && self.jobs.stop_account_work(tree,handle,&child.agent) && self.stop_account_sources(tree,handle);
            if !verified() && !verified() { return Err(closed()) }
        }
        Ok(children)
    }
}

impl ArmadaEngine {
    // One group at a time. A child can only join a later group than
    // its parent, even if that parent's terminal appeared immediately.
    fn release_descendants(&self, change: &mut Change) -> Result<()> {
        let mut children = change.children().to_vec();
        let mut released = 0;
        for child in &mut children {
            if released == 3 { break }
            if child.released || change.returning(&child.parent).is_some_and(|row| !row.done)
                || change.children().iter().any(|c| c.agent == child.parent && !c.released) { continue }
            let tree = &child.tree;
            let handle = &child.handle;
            let held = self.hold_run_queued(tree, handle, crate::engine::RunWork::Start);
            if !change.current(&self.db).unwrap_or(false) { return Err(closed()) }
            let agent = self.db.get_agent(tree,handle).map_err(|_| closed())?;
            if agent.agent_id != child.agent || agent.manifest.cli != child.cli { return Err(closed()) }
            if self.db.start_blocked(&agent) { continue }
            if child.run.is_some() && child.stopped == Some(agent.updated_at) {
                let parent = self.db.get_agent_by_id(&child.parent).map_err(|_| closed())?;
                if parent.manifest.tree_id != *tree || agent.manifest.parent_handle.as_ref() != Some(&parent.manifest.handle)
                    || !self.ptys.get(tree,&parent.manifest.handle).is_some_and(|p| !p.personal && p.is_alive())
                    || self.ptys.get(tree,handle).is_some() || self.endpoints.get(tree,handle).is_some()
                    || !matches!(agent.state,olo_armada_proto::AgentState::Stopped) { continue }
                self.start_held(tree,handle,&olo_armada_proto::CallerContext::operator(),&held,
                    &crate::engine::activity::Actor::default()).map_err(|(_,reason)| reason)?;
                if !self.ptys.get(tree,handle).is_some_and(|p| p.is_alive() && !p.personal) { return Err(closed()) }
            }
            self.release_account_sources(tree,handle);
            child.released = true;
            released += 1;
        }
        if released > 0 {
            change.save_children(&self.db, children).map_err(|_| closed())?;
            if !change.all_back() { self.account_returned(change.owner().program); }
        }
        Ok(())
    }
}

impl ArmadaEngine {
    pub(in crate::engine) fn wait_mode_writer(&self, cli: CliKind, stop: &crate::pool::managed::Cancel)
        -> std::result::Result<(), crate::pool::managed::State>
    {
        use crate::pool::managed::State;
        let Some(worker) = self.meter_for(cli) else { return Ok(()) };
        if let Some(done) = worker.saving().map_err(|_| State::Uncertain)? {
            stop.wait(Some(&done))?;
        }
        worker.ask(|reply| Request::BeforeRestart(None, reply)).map_err(|_| State::Uncertain)?
            .then_some(()).ok_or(State::Busy)
    }

    pub(in crate::engine) fn clear_mode_worker(&self, cli: CliKind) {
        if let Some(programs) = self.ownership.programs.get()
            && let Some(worker) = programs.by_program.lock().unwrap().remove(&cli)
        {
            worker.retire();
        }
    }
}
