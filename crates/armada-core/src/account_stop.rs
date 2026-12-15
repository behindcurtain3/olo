//! A quota pause closes admission, but the same worker keeps reading
//! its terminal until the run exits and the last save is confirmed.
use super::*;
use crate::db::{StoredAgent, handoff::{Offer, caller::{hold, Cause}}, quota::Action};
use olo_armada_proto::{AgentState, EventKind, Principal, activity::AccountStep};

pub(super) enum RosterState<'a> {
    Active(Box<Launches<'a>>),
    Held(Box<Paused<'a>>),
}

impl<'a> RosterState<'a> {
    pub(super) fn launches(&mut self) -> &mut Launches<'a> {
        match self {
            Self::Active(starts) => starts,
            Self::Held(pause) => &mut pause.launches,
        }
    }

    pub(super) fn collect(&mut self, spawn: u64) -> bool {
        match self {
            Self::Active(starts) => starts.collect(spawn),
            Self::Held(pause) => pause.collect(spawn).unwrap_or(false),
        }
    }
}

pub(super) enum Event {
    Ack(Principal),
    Offer(Sender<Option<Offer>>),
    Confirm(Offer, Sender<bool>),
    Saved(u64, bool),
    Done(u64, Outcome),
    Ready(Run, String, Sender<Option<Instruction>>),
}

pub(super) enum Outcome {
    Stale,
    Notice,
    Work(bool),
}

pub(super) struct Instruction {
    notice: Option<olo_armada_proto::InboxItem>,
    stop: bool,
    change: Change,
}

#[derive(Default)]
pub(super) struct Drain {
    pub(super) limit: Option<Action>,
    pub(super) busy: bool,
    retried_pause: bool,
    failed_save: bool,
    pub(super) terminal: Option<(Run, String)>,
    ended: Option<Run>,
    saved: bool,
    jobs_done: bool,
}

impl ArmadaEngine {
    pub(in crate::engine) fn account_ack(&self, tree: &str, handle: &str, caller: &Principal) {
        if self.ownership.programs.get().is_none() && !self.takes_account_runs() { return }
        let Some(ep) = self.endpoints.get(tree, handle) else { return };
        if !ep.is_closed() && ep.principal() == *caller && let Ok(agent) = self.db.get_agent(tree, handle)
            && agent.agent_id == ep.agent_id
        {
            if self.takes_account_runs() { self.mode_ack(&agent, ep.spawn); }
            if let Some(worker) = self.meter_for(agent.manifest.cli) {
                let _ = worker.tx.send(Request::Drain(Event::Ack(ep.principal())));
            }
        }
    }

    pub(crate) fn account_stop_offer(&self, cli: CliKind) -> Option<Offer> {
        self.meter_for(cli)?.ask(|reply| Request::Drain(Event::Offer(reply))).ok()?
    }

    pub(crate) fn confirm_account_stop(&self, cli: CliKind, offer: Offer) -> bool {
        self.meter_for(cli).is_some_and(|worker| worker.ask(|reply| Request::Drain(Event::Confirm(offer, reply))).unwrap_or(false))
    }
}

impl Drain {
    pub(super) fn advance<'a>(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, state: RosterState<'a>, action: Action, spawn: u64, terminal: &str) -> RosterState<'a> {
        let action = self.limit.unwrap_or(Action::None).max(action);
        if action == Action::Stop { engine.stop_private_login(source.program); }
        self.limit = Some(action);
        let mut pause = match state {
            RosterState::Active(starts) => match starts.close(engine.clock_ms(), action) {
                Ok(pause) => Box::new(pause),
                Err((_, starts)) => {
                    // Keep the same intent. Retry once without depending
                    // on a later reading. A persistent failure stays shut.
                    if !self.retried_pause {
                        self.retried_pause = true;
                        if let Some(worker) = engine.meter_for(source.program) {
                            let _ = worker.tx.send(Request::Read(spawn, Input::Refresh));
                        }
                    } else if let Some(run) = starts.live.values().find(|r| r.spawn == spawn) {
                        self.terminal = Some((run.clone(), terminal.into()));
                        self.fault(engine, AccountStep::PauseBlocked, "Armada could not save the account pause. Check the database and retry.");
                    }
                    return RosterState::Active(starts);
                }
            },
            RosterState::Held(pause) => pause,
        };
        if pause.retry().is_err() || pause.change.limit(&engine.db, action).is_err() {
            return RosterState::Held(pause);
        }
        let mut member = pause.launches.live.values().find(|r| r.spawn == spawn).cloned();
        if member.is_none() && let Some(slot) = pause.launches.deferred.issued.get(&spawn)
            && let Some((_, registration)) = slot.registered() && registration.pty_id == terminal
        {
            let start = &registration.endpoint;
            let run = Run { tree: start.tree.clone(), agent: start.agent.clone(), spawn, cwd: registration.cwd.clone(), session: String::new() };
            if pause.change.registered(&engine.db, &run).is_ok() { member = Some(run); }
        }
        if let Some(run) = member {
            if self.terminal.is_none() && let Ok(agent) = engine.db.get_agent_by_id(&run.agent) {
                engine.hold_account_sources(&run.tree, &agent.manifest.handle);
            }
            self.terminal = Some((run.clone(), terminal.into()));
            if let Ok(agent) = engine.db.get_agent_by_id(&run.agent)
                && let Some(path) = source.record(engine, &agent, spawn, &run.session)
                && pause.change.observe(&engine.db, &run, &path).unwrap_or(false)
                && let Some(worker) = engine.meter_for(source.program)
            {
                let _ = worker.tx.send(Request::Read(spawn, Input::Files));
            }
            self.drive(engine, source, &pause);
        }
        RosterState::Held(pause)
    }

    pub(super) fn refresh(&mut self, roster: &RosterState<'_>) {
        if let RosterState::Held(pause) = roster && let Some((run, _)) = &mut self.terminal
            && run.session.is_empty() && let Some(current) = pause.launches.live.get(&run.agent)
            && run.resolves_to(current)
        {
            run.session.clone_from(&current.session);
        }
    }

    pub(super) fn ended(&mut self, roster: &mut RosterState<'_>, spawn: u64, engine: &Weak<ArmadaEngine>) {
        self.refresh(roster);
        match roster {
            RosterState::Active(starts) => starts.live.retain(|_, run| run.spawn != spawn),
            RosterState::Held(pause) => {
                let Some((run, _)) = self.terminal.clone().filter(|(r, _)| r.spawn == spawn) else { return };
                if pause.change.stopping(&run) {
                    if let Some(engine) = engine.upgrade() && pause.change.exited(&engine.db, &run).is_ok() {
                        self.ended = Some(run);
                    }
                } else if pause.manual(&run) {
                    let _ = pause.retry();
                }
            }
        }
    }

    pub(super) fn event(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, state: &mut RosterState<'_>, event: Event) {
        self.refresh(state);
        let RosterState::Held(pause) = state else { return };
        if pause.launches.worker.lock().unwrap().generation != source.generation { return }
        let db = &engine.db;
        match event {
            Event::Offer(reply) => {
                let _ = reply.send(pause.change.offer(db, engine.clock_ms()).ok().flatten());
                return;
            }
            Event::Confirm(offer, reply) => {
                let confirmed = pause.change.confirm(db, engine.clock_ms(), &offer).unwrap_or(false);
                let _ = reply.send(confirmed);
                if !confirmed { return }
                engine.stop_private_login(source.program);
            }
            Event::Ack(caller) => {
                if !pause.change.receipt(db, &caller).unwrap_or(false) { return }
            }
            Event::Ready(run, id, reply) => {
                let result = self.terminal.as_ref()
                    .filter(|(current, terminal)| run.resolves_to(current) && *terminal == id)
                    .and_then(|(current, _)| self.prepare(engine, source, pause, current, &id));
                let _ = reply.send(result);
                return;
            }
            Event::Done(spawn, result) => {
                let Some((run, _)) = self.terminal.clone().filter(|(r, _)| r.spawn == spawn) else { return };
                self.busy = false;
                match result {
                    Outcome::Stale => return,
                    Outcome::Notice => {}
                    Outcome::Work(true) => self.jobs_done = true,
                    Outcome::Work(false) => {
                        // The terminal can already be gone. Retry the
                        // remaining owned work independently of the PTY.
                        self.retry_work(engine, source, pause, &run);
                        return;
                    }
                }
            }
            Event::Saved(spawn, ok) => {
                if self.ended.as_ref().is_none_or(|r| r.spawn != spawn) { return }
                self.saved = ok;
                self.failed_save = !ok;
                if !ok {
                    self.fault(engine, AccountStep::SaveBlocked, "Armada could not confirm the final account save. Check the managed folder before retrying.");
                }
            }
        }
        if self.ended.is_some() {
            if self.saved && self.jobs_done && let Some(run) = self.ended.take() {
                self.finish(engine, source, &mut pause.change, &run);
            }
        } else {
            self.drive(engine, source, pause);
        }
    }

    pub(super) fn fault(&self, engine: &ArmadaEngine, step: AccountStep, words: &str) {
        if let Some((run, _)) = &self.terminal && let Ok(agent) = engine.db.get_agent_by_id(&run.agent) {
            let handle = &agent.manifest.handle;
            let _ = engine.emit(&run.tree, Some(&run.agent), Some(handle), EventKind::StateChanged,
                format!("{handle}: {words}"), serde_json::json!({"account_stop_blocked":true,"program":agent.manifest.cli,"account_step":step}), None);
        }
    }

    pub(super) fn unsaved(&self) -> Option<u64> {
        self.ended.as_ref().filter(|_| self.failed_save).map(|run|run.spawn)
    }

    pub(super) fn retrying_save(&mut self) {
        self.failed_save = false;
    }

    pub(super) fn resume(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, pause: &mut Paused<'_>) -> bool {
        if pause.retry().is_err() { return false }
        if let Some(run) = self.ended.clone() {
            if !self.jobs_done {
                self.retry_work(engine, source, pause, &run);
                return self.busy;
            }
            if !self.saved { return false }
            self.finish(engine, source, &mut pause.change, &run);
            return pause.change.settled();
        }
        self.drive(engine, source, pause);
        self.busy
    }

    fn retry_work(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, pause: &mut Paused<'_>, run: &Run) {
        let Some(worker) = engine.meter_for(source.program) else { return };
        if !Arc::ptr_eq(&worker.gate, &pause.launches.worker) { return }
        if !pause.change.retry_work(&engine.db, run).unwrap_or(false) {
            self.fault(engine, AccountStep::StopBlocked, "Armada could not verify that all work ended. Check this agent's jobs, pins and locks before changing accounts.");
            return;
        }
        let (run, change, engine) = (run.clone(), pause.change.clone(), engine.clone());
        self.busy = std::thread::Builder::new().name("account-stop-retry".into()).spawn(move || {
            let done = worker.stop_work(&engine, &run, &change);
            let _ = worker.tx.send(Request::Drain(Event::Done(run.spawn, Outcome::Work(done))));
        }).is_ok();
    }

    fn prepare(&self, engine: &ArmadaEngine, source: &Source, pause: &mut Paused<'_>, run: &Run, id: &str) -> Option<Instruction> {
        let db = &engine.db;
        let agent = db.get_agent_by_id(&run.agent).ok()?;
        let handle = &agent.manifest.handle;
        check_run(engine, source, run, handle, id)?;
        let path = source.record(engine, &agent, run.spawn, &run.session);
        let key = (run.tree.clone(), handle.clone());
        let record = engine.runs.lock().unwrap().get(&key).and_then(|r| r.turn_record.as_ref().map(|(_, r)| r.clone()));
        let turn = record.and_then(|r| {
            let r = r.lock().unwrap();
            r.under_way.clone().filter(|_| path.as_ref() == Some(&r.path))
        });
        let notice = pause.change.enqueue(db, run, handle, path.as_deref(), turn.as_deref()).ok()?;
        if notice.is_some() { engine.lead_news(&pause.change, News::Asked, Some(&run.agent)); }
        let stopping = pause.change.stopping(run);
        let stop = pause.change.claim_stop(db, run, engine.clock_ms()).ok()?;
        if stop && !stopping {
            let missing = pause.change.missing_agents().filter(|(tree, _)| *tree == run.tree).count();
            let _ = engine.emit(&run.tree, Some(&run.agent), Some(handle), EventKind::StateChanged,
                format!("Armada is stopping {handle} and its jobs."), serde_json::json!({
                    "account_change":pause.change.id(), "program":source.program, "account_step":AccountStep::Stopping { missing }
                }), None);
        }
        Some(Instruction { notice, stop, change: pause.change.clone() })
    }

    fn drive(&mut self, engine: &Arc<ArmadaEngine>, source: &Source, pause: &Paused<'_>) {
        let Some((run, id)) = &self.terminal else { return };
        if self.busy || !pause.change.needs_action(&engine.db, run, engine.clock_ms()) { return }
        let Some(worker) = engine.meter_for(source.program) else { return };
        if !Arc::ptr_eq(&worker.gate, &pause.launches.worker) { return }
        let (run, id, engine) = (run.clone(), id.clone(), engine.clone());
        self.busy = std::thread::Builder::new().name("account-drain".into()).spawn(move || {
            let done = worker.perform(&engine, &run, &id).unwrap_or(Outcome::Stale);
            let _ = worker.tx.send(Request::Drain(Event::Done(run.spawn, done)));
        }).is_ok();
    }

    fn finish(&self, engine: &ArmadaEngine, source: &Source, change: &mut Change, run: &Run) {
        let Ok(agent) = engine.db.get_agent_by_id(&run.agent) else { return };
        let handle = &agent.manifest.handle;
        let copy = source.keep(engine, &agent, run, change.id());
        if copy.is_none() && hold(&engine.db, &run.tree, Cause::Project, change.id()).is_err() { return }
        let Ok(missing) = change.synced(&engine.db, run, copy.clone()) else { return };
        engine.lead_news(change, if copy.is_some() { News::Empty } else { News::Repair }, Some(&run.agent));
        if change.settled() && let Some(worker) = engine.meter_for(source.program) {
            let _ = worker.tx.send(Request::Select(SelectionEvent::Resume));
        }
        let (step, message) = if copy.is_none() {
            (AccountStep::RepairTranscript, format!("Restore the transcript for {handle} in its original workspace, then retry the account change."))
        } else if missing {
            (AccountStep::MissingHandoff, format!("{handle} stopped without a handoff. Its next session will start with the saved transcript."))
        } else {
            (AccountStep::Saved, format!("{handle} finished its handoff. Armada saved the sign-in and transcript."))
        };
        let _ = engine.emit(&run.tree, Some(&run.agent), Some(handle), EventKind::StateChanged, message,
            serde_json::json!({"account_change":change.id(),"transcript":copy,"missing_handoff":missing,"program":source.program,"account_step":step}), None);
    }
}

fn check_run(engine: &ArmadaEngine, source: &Source, run: &Run, handle: &str, id: &str) -> Option<()> {
    if !run.session.is_empty() {
        return engine.match_run(source, run, handle, id, false).ok();
    }
    let agent = engine.db.get_agent(&run.tree, handle).ok()?;
    let pty = engine.ptys.get(&run.tree, handle)?;
    (agent.agent_id == run.agent && agent.manifest.cli == source.program && agent.manifest.cwd == run.cwd
        && !pty.personal && pty.run == run.spawn && pty.pty_id == id && pty.is_alive()).then_some(())
}

impl Worker {
    fn current(&self, engine: &ArmadaEngine, run: &Run, handle: &str, id: &str) -> Option<()> {
        let source = &self.source;
        check_run(engine, source, run, handle, id)?;
        let endpoint = engine.endpoints.get(&run.tree, handle)?;
        if endpoint.is_closed() || endpoint.spawn != run.spawn || endpoint.agent_id != run.agent
            || Source::read(engine, source.program).ok()? != *source
            || self.gate.lock().unwrap().generation != source.generation
        {
            return None;
        }
        Some(())
    }

    // Never wait for a run on the admission worker. The current holder
    // can still be waiting for this worker to answer its reservation.
    fn perform(&self, engine: &ArmadaEngine, run: &Run, id: &str) -> Option<Outcome> {
        let agent = engine.db.get_agent_by_id(&run.agent).ok()?;
        let tree = &run.tree;
        let handle = &agent.manifest.handle;
        let held = engine.hold_run_queued(tree, handle, crate::engine::RunWork::Drain);
        self.current(engine, run, handle, id)?;
        let work = self.ask(|reply| Request::Drain(Event::Ready(run.clone(), id.into(), reply))).ok()??;
        let mut delivery = None;
        if let Some(item) = work.notice {
            let _ = engine.emit(tree, Some(&run.agent), Some(handle), EventKind::DrainRequested,
                format!("Account Pool asked {handle} to write a handoff and pause."), serde_json::json!({"change":work.change.id(),"program":self.source.program,"account_step":AccountStep::PauseRequested}), None);
            delivery = engine.give_entry_now(&agent, &item, false).ok();
        }
        if work.stop {
            self.current(engine, run, handle, id)?;
            if !work.change.owns_stop(&engine.db, run).ok()? { return None }
            engine.stop_run_held(tree, handle, self.source.program, &agent.state);
            let _ = engine.db.retire_drain_notice(tree, handle);
            let _ = engine.db.update_agent_if(tree, handle, |current| {
                if current.agent_id != run.agent { return false }
                current.state = AgentState::Stopped;
                true
            });
        }
        drop(held);
        if !work.stop {
            if let Some(begun) = delivery {
                engine.deliver_finish(vec![begun]);
            }
            return Some(Outcome::Notice);
        }
        Some(Outcome::Work(self.stop_work(engine, run, &work.change)))
    }

    fn stop_work(&self, engine: &ArmadaEngine, run: &Run, change: &Change) -> bool {
        let Ok(agent) = engine.db.get_agent_by_id(&run.agent) else { return false };
        let handle = &agent.manifest.handle;
        let tree = &run.tree;
        if agent.manifest.tree_id != *tree || agent.manifest.cli != self.source.program
            || self.gate.lock().unwrap().generation != self.source.generation
            || Source::read(engine, self.source.program).ok().as_ref() != Some(&self.source)
            || !change.owns_stop(&engine.db, run).unwrap_or(false)
            || engine.ptys.get(tree, handle).is_some()
        {
            return false;
        }
        let jobs = engine.jobs.stop_account_work(tree, handle, &run.agent);
        let pins = engine.stop_account_sources(tree, handle);
        jobs && pins
    }
}

impl Source {
    pub(super) fn keep(&self, engine: &ArmadaEngine, agent: &StoredAgent, run: &Run, change: &str) -> Option<String> {
        use crate::conversations::{Store, managed_record};
        let m = &agent.manifest;
        if m.tree_id != run.tree || m.cwd != run.cwd || m.cli != self.program || agent.lineage.fresh_unconfirmed
            || agent.lineage.conversation_id.as_ref() != Some(&run.session) || Source::read(engine, m.cli).ok()? != *self
        {
            return None;
        }
        let root = self.selection(&format!("{:016x}", run.spawn)).root(&engine.pool, &engine.home_dir).ok()?;
        let mut store = Store::of(&engine.home_dir, &m.cwd, &m.env, &engine.reads_dir());
        store.managed(m.cli, &root);
        if !managed_record(m.cli, &store, &run.cwd, &run.session) { return None }
        let path = if m.cli == CliKind::Antigravity {
            store.agy_log(&run.session)
        } else {
            self.record(engine, agent, run.spawn, &run.session)?
        };
        crate::engine::files::account_copies(engine, &run.agent, m.cli, change, &path).ok()?.to_str().map(str::to_owned)
    }
}

#[test]
fn a_registered_start_can_settle_while_its_handoff_is_pending() {
    let (engine, _dir) = crate::engine::tests::test_engine();
    let db = &engine.db;
    let owner = Account { program: CliKind::Codex, id: "000000000000000a", generation: 4, sign_in: 2 };
    let mut starts = Launches::new(db, owner, &engine.endpoints);
    let producer = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let start = producer.start().clone();
    let slot = starts.deferred.issued[&start.spawn].clone();
    let terminal = producer.submit(|r| Ok(manager::register(r, "valid", |_, _| {}))).unwrap().ok().unwrap();
    let mut pause = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let pending = Run { tree: start.tree, agent: start.agent, spawn: start.spawn, cwd: terminal.cwd.clone(), session: String::new() };
    pause.change.registered(db, &pending).unwrap();
    let mut drain = Drain { terminal: Some((pending.clone(), terminal.pty_id.clone())), ..Default::default() };
    let mut roster = RosterState::Held(Box::new(pause));
    assert!(slot.inspect(|| (terminal, vec![("story".into(), "/studio".into())])));
    assert!(roster.collect(start.spawn));
    let settled = Run { session: "story".into(), ..pending };
    let RosterState::Held(pause) = &mut roster else { unreachable!() };
    pause.change.limit(db, Action::Stop).unwrap();
    assert!(pause.change.claim_stop(db, &settled, 11).unwrap());
    drain.ended(&mut roster, start.spawn, &Arc::downgrade(&engine));
    let RosterState::Held(pause) = &mut roster else { unreachable!() };
    assert!(pause.change.synced(db, &settled, Some("story.txt".into())).unwrap());
}

#[derive(Clone,Copy)]
pub(super) enum News {
    Asked,
    Empty,
    Waiting { wake: Option<i64>, expected: Option<i64> },
    Repair,
    Back,
}

impl News {
    fn text(self, names: &[String]) -> String {
        let list = names.join(", ");
        let verb = if names.len() == 1 { "is" } else { "are" };
        match self {
            Self::Asked => format!("Armada asked {list} to write a handoff and pause work."),
            Self::Empty => {
                let who = if names.len() == 1 { "it" } else { "them" };
                format!("{list} {verb} out of quota. Armada will automatically restart {who} when quota returns.")
            }
            Self::Waiting { expected: at, .. } => {
                let mut message = format!("{list} {verb} still waiting for quota.");
                if let Some(at) = at {
                    let minutes = at.div_euclid(60_000).rem_euclid(1440);
                    message.push_str(&format!(" Quota is expected back at {:02}:{:02} UTC.", minutes / 60, minutes % 60));
                }
                message
            }
            Self::Repair => format!("{list} cannot restart until the transcript is repaired."),
            Self::Back => format!("{list} {verb} working again."),
        }
    }
}

impl ArmadaEngine {
    pub(super) fn lead_news(&self, change:&Change, news: News, only: Option<&str>) {
        let mut groups = std::collections::BTreeMap::<_, Vec<String>>::new();
        for (run, _) in change.interrupted() {
            if only.is_some_and(|id| id != run.agent) { continue }
            let Ok(agent) = self.db.get_agent_by_id(&run.agent) else { continue };
            let m = agent.manifest;
            if m.tree_id != run.tree { continue }
            // Activity targets each agent, including one without a lead.
            // Only the private notice groups siblings together.
            if let News::Waiting { wake, expected } = news {
                if m.cli != change.owner().program || m.cwd != run.cwd { continue }
                let step = AccountStep::WaitingForQuota { wake, expected };
                let _ = self.emit(&run.tree, Some(&run.agent), Some(&m.handle), EventKind::StateChanged,
                    format!("{} is waiting for quota.", m.handle), serde_json::json!({
                        "account_change":change.id(), "wake":wake, "expected":expected, "program":m.cli, "account_step":step
                    }), None);
            }
            let Some(parent) = m.parent_handle else { continue };
            groups.entry((run.tree.clone(),parent)).or_default().push(m.handle);
        }
        for ((tree,parent), names) in groups {
            self.private_notice(&tree,&parent,news.text(&names));
        }
    }

    fn private_notice(&self, tree:&str, handle:&str, message:String) {
        let Ok(agent) = self.db.get_agent(tree, handle) else { return };
        if agent.manifest.cli == CliKind::Command || agent.manifest.role.as_deref() == Some(olo_armada_proto::TERMINAL_ROLE)
            || self.db.account_blocked(&agent) || !self.ptys.get(tree,handle).is_some_and(|p| !p.personal && p.is_alive())
        { return }
        let weak = self.self_weak.lock().unwrap().clone();
        let _ = std::thread::Builder::new().name("account-lead".into()).spawn(move || {
            let Some(engine) = weak.upgrade() else { return };
            let m = &agent.manifest;
            let held = engine.hold_run_queued(&m.tree_id, &m.handle, crate::engine::RunWork::Drain);
            let Ok(current) = engine.db.get_agent(&m.tree_id,&m.handle) else { return };
            if current.agent_id != agent.agent_id || current.manifest.cli != m.cli || engine.db.account_blocked(&current)
                || !engine.ptys.get(&m.tree_id,&m.handle).is_some_and(|p| !p.personal && p.is_alive()) { return }
            let begun = engine.deliver_begin(&current, &message, &crate::db::unknown_sender(), false, &Default::default());
            drop(held);
            if let Ok(delivery) = begun { engine.deliver_finish(vec![delivery]); }
        });
    }

    pub(super) fn waiting_children(&self, change:&Change, lead:&crate::db::StoredAgent) {
        let mut reasons = std::collections::BTreeMap::<_,Vec<String>>::new();
        for child in change.children().iter().filter(|c| c.parent == lead.agent_id && !c.released && c.run.is_some()) {
            let reason = if self.db.get_agent_by_id(&child.agent).is_ok_and(|a| self.db.account_blocked(&a)) {
                "waiting for quota or a project repair"
            } else if child.stopped.is_some() {
                "waiting to restart"
            } else { continue };
            reasons.entry(reason).or_default().push(child.handle.clone());
        }
        if !reasons.is_empty() {
            let message = reasons.into_iter().map(|(why,names)| format!("{} {} {why}.",names.join(", "),if names.len()==1 {"is"} else {"are"})).collect::<Vec<_>>().join(" ");
            self.private_notice(&lead.manifest.tree_id,&lead.manifest.handle,message);
        }
    }
}

#[test]
fn a_verified_stop_interrupts_a_full_sign_in_queue() {
    use std::io::Read;
    let (engine, _dir) = crate::engine::tests::test_engine();
    let cli = CliKind::Codex;
    let owner = Account { program: cli, id: "000000000000000a", generation: 4, sign_in: 2 };
    let starts = Launches::new(&engine.db, owner, &engine.endpoints);
    let user = crate::engine::tests::person("ana").user.unwrap();
    engine.with_busy_login(cli, user, |mut peer| {
        let mut drain = Drain::default();
        let state = RosterState::Active(Box::new(starts));
        peer.set_nonblocking(true).unwrap();
        let state = drain.advance(&engine, &owner.into(), state, Action::Pause, 1, "terminal");
        assert_eq!(peer.read(&mut [0]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        drain.advance(&engine, &owner.into(), state, Action::Stop, 1, "terminal");
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    });
}
