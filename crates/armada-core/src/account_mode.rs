//! One program changes hands at a time. Only the pool reads either
//! sign-in store. Armada keeps the approved work list across a restart.
use super::{ArmadaEngine, RunWork};
use crate::{
    db::{StoredAgent, handoff::{Change, NOTICE, Proof, Run, caller::{self, Cause}, confirmed_notice}},
    pool::{PoolAt, managed::{self, Cancel, State}},
};
use olo_armada_proto::{AgentState, CliKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

type Result<T> = std::result::Result<T, State>;
const REVISION: u32 = 1;

pub(crate) use olo_armada_proto::provider_accounts::Mode;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    managed: String,
    revision: u32,
    provider: String,
    generation: u64,
    mode: Mode,
    pending: Option<String>,
    target: Option<Mode>,
    proxy_ready: bool,
    busy: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Problem {
    Pin,
    OptOut,
    Override,
    Unconfirmed,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Affected {
    pub tree: String,
    pub handle: String,
    pub agent: String,
    pub terminal: Option<(u64, String)>,
    pub jobs: Vec<String>,
    pub pin: Option<String>,
    pub problems: Vec<Problem>,
    pub(super) session: Option<String>,
    manifest: [u8; 32],
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub(super) cli: CliKind,
    pub(super) target: Mode,
    original: Mode,
    pub(super) generation: u64,
    pub(super) operation: String,
    pub affected: Vec<Affected>,
}

impl Plan {
    fn ask(&self, pool: &PoolAt, step: &str) -> Result<View> {
        let request = serde_json::json!({
            "do":"ownership", "revision":REVISION, "provider":self.cli.as_str(),
            "generation":self.generation, "target":self.target, "operation":self.operation, "step":step
        });
        let answer = PoolAt::Named(pool.host().ok_or(State::Retry)?).ask(&request).map_err(|_| State::Retry)?;
        if answer["managed"] == "busy" { return Err(State::Busy) }
        let view: View = serde_json::from_value(answer).map_err(|_| State::Conflict)?;
        if view.managed != "ok" || view.provider != self.cli.as_str() || view.revision != REVISION {
            return Err(State::Conflict);
        }
        Ok(view)
    }

    fn initial(&self, view: &View) -> bool {
        view.generation == self.generation && view.mode == self.original
            && view.pending.is_none() && view.target.is_none()
    }

    fn pending(&self, view: &View) -> bool {
        Some(view.generation) == self.generation.checked_add(1) && view.mode == self.original
            && view.pending.as_ref() == Some(&self.operation) && view.target == Some(self.target)
    }

    fn complete(&self, view: &View) -> bool {
        Some(view.generation) == self.generation.checked_add(1) && view.mode == self.target
            && view.pending.is_none() && view.target.is_none()
    }
}

fn key(cli: CliKind) -> String {
    format!("account-mode-{}", cli.as_str())
}

// Older manifests can be the only record of the session.
fn session(agent: &StoredAgent) -> Result<Option<&str>> {
    let current = agent.lineage.conversation_id.as_deref();
    let saved = agent.manifest.conversation_id.as_deref();
    if current.zip(saved).is_some_and(|(a,b)| a != b) { return Err(State::Conflict) }
    Ok(current.or(saved))
}

impl ArmadaEngine {
    pub(super) fn pending_mode(&self, cli: CliKind) -> Result<Plan> {
        let text = self.db.get_meta(&key(cli)).map_err(|_| State::Uncertain)?.ok_or(State::Conflict)?;
        let intent: Intent = serde_json::from_str(&text).map_err(|_| State::Conflict)?;
        if intent.plan.cli != cli { return Err(State::Conflict) }
        Ok(intent.plan)
    }

    pub(super) fn changing_mode(&self, cli: CliKind) -> bool {
        self.takes_account_runs() && !matches!(self.db.get_meta(&key(cli)), Ok(None))
    }

    pub(super) fn affected(&self, cli: CliKind) -> Result<Vec<Affected>> {
        let jobs = self.db.list_unfinished_jobs().map_err(|_| State::Uncertain)?;
        let mut rows = Vec::new();
        for a in self.db.list_stored_agents(None).map_err(|_| State::Uncertain)? {
            let m = &a.manifest;
            if m.cli != cli { continue }
            let mut problems = Vec::new();
            if m.provider_account.is_some() { problems.push(Problem::Pin) }
            if cli != CliKind::Antigravity && !m.policy.allow_token_pool { problems.push(Problem::OptOut) }
            if !managed::can_move(m) { problems.push(Problem::Override) }
            let terminal = self.ptys.get(&m.tree_id, &m.handle).map(|p| (p.run, p.pty_id.clone()));
            let session = session(&a)?.map(str::to_owned);
            if a.lineage.fresh_unconfirmed || terminal.is_some() && session.is_none() {
                problems.push(Problem::Unconfirmed);
            }
            let mut owned: Vec<_> = jobs.iter().filter(|j| j.tree_id == m.tree_id
                && j.requested_by.as_ref() == Some(&m.handle)).map(|j| j.job_id.clone()).collect();
            owned.sort();
            rows.push(Affected {
                tree: m.tree_id.clone(), handle: m.handle.clone(), agent: a.agent_id,
                terminal, jobs: owned, problems, pin: m.provider_account.clone(),
                session,
                manifest: Sha256::digest(serde_json::to_vec(m).map_err(|_| State::Conflict)?).into(),
            });
        }
        rows.sort_by(|a,b| a.agent.cmp(&b.agent));
        Ok(rows)
    }

    pub(crate) fn mode_plan(&self, cli: CliKind, target: Mode, revision: u32) -> Result<Plan> {
        let ordinary = if cli == CliKind::Antigravity { Mode::Direct } else { Mode::TokenPool };
        if revision != REVISION || !self.takes_account_runs() || !crate::pool::PROGRAMS.contains(&cli)
            || (target != Mode::AccountPool && target != ordinary) { return Err(State::Conflict) }
        if let Some(text) = self.db.get_meta(&key(cli)).map_err(|_| State::Uncertain)? {
            let saved: Intent = serde_json::from_str(&text).map_err(|_| State::Conflict)?;
            if saved.plan.cli != cli || saved.plan.target != target { return Err(State::Conflict) }
            return Ok(saved.plan);
        }
        let mut plan = Plan {
            cli, target, original: if target == ordinary { Mode::AccountPool } else { ordinary },
            generation: 0, affected: self.affected(cli)?,
            operation: format!("{:016x}", getrandom::u64().map_err(|_| State::Retry)?),
        };
        let view = plan.ask(&self.pool, "inspect")?;
        plan.generation = view.generation;
        if !plan.initial(&view) || plan.generation == u64::MAX { return Err(State::Conflict) }
        Ok(plan)
    }

    pub(crate) fn clear_mode_pin(self: &Arc<Self>, plan: &Plan, tree: &str, handle: &str) -> Result<()> {
        let _permit = self.choose_account(plan.cli).ok_or(State::Busy)?;
        let row = plan.affected.iter().find(|r| r.tree == tree && r.handle == handle).ok_or(State::Conflict)?;
        if row.pin.is_none() || self.changing_mode(plan.cli) || !plan.initial(&plan.ask(&self.pool, "inspect")?) {
            return Err(State::Conflict);
        }
        let (agent, changed) = self.db.update_agent_if(tree, handle, |a| {
            if a.agent_id != row.agent || a.manifest.cli != plan.cli || a.manifest.provider_account != row.pin {
                return false;
            }
            a.manifest.provider_account = None;
            true
        }).map_err(|_| State::Uncertain)?;
        if !changed { return Err(State::Conflict) }
        self.told(&agent);
        Ok(())
    }

    // The operator worker supplies the verified personal client list.
    // Always take a new snapshot after waiting for one of those processes.
    pub(crate) fn apply_mode(
        self: &Arc<Self>, plan: &Plan, consent: bool, stop: &Cancel,
        clients: &impl Fn() -> Result<Vec<i32>>,
    ) -> Result<()> {
        let cli = plan.cli;
        if !self.takes_account_runs() || !consent || plan.affected.iter().any(|r| !r.problems.is_empty()) {
            return Err(State::Conflict);
        }
        let _permit = self.mode_permit(cli).ok_or(State::Busy)?;
        let mut saved = self.db.get_meta(&key(cli)).map_err(|_| State::Uncertain)?
            .map(|text| serde_json::from_str::<Intent>(&text).map_err(|_| State::Conflict)).transpose()?;
        if saved.as_ref().is_some_and(|s| s.plan != *plan) { return Err(State::Conflict) }
        let wait_for_clients = || -> Result<()> {
            loop {
                stop.wait(None)?;
                let Some(pid) = clients()?.first().copied() else { return Ok(()) };
                let fd = managed::process(pid).map_err(|_| State::Uncertain)?;
                stop.wait(Some(&fd))?;
            }
        };
        wait_for_clients()?;
        self.check_program(cli, stop)?;
        let mut view = plan.ask(&self.pool, "inspect")?;
        if plan.target == Mode::TokenPool && !view.proxy_ready && !plan.complete(&view) {
            return Err(State::Incomplete);
        }
        if saved.is_none() {
            if !plan.initial(&view) { return Err(State::Conflict) }
            let dir = self.account_folder().ok_or(State::Incomplete)?;
            let lock = std::fs::File::open(dir).map_err(|_| State::Retry)?;
            lock.try_lock().map_err(|_| State::Busy)?;
            if self.affected(cli)? != plan.affected || self.changing_mode(cli)
                || Change::resume_saved(&self.db, cli).map_err(|_| State::Conflict)?.is_some() {
                return Err(State::Conflict);
            }
            let intent = Intent { plan: plan.clone(), stopped: 0, stopping: false, begun: false, confirmed: false, notices: Default::default() };
            intent.save(self)?;
            saved = Some(intent);
        }
        let mut intent = saved.ok_or(State::Uncertain)?;
        if plan.initial(&view) {
            if intent.begun { return Err(State::Conflict) }
            for row in &plan.affected {
                caller::hold(&self.db, &row.tree, Cause::Parent(&row.agent), &plan.operation)
                    .map_err(|_| State::Uncertain)?;
                self.hold_account_sources(&row.tree, &row.handle);
            }
            intent.handoffs(self)?;
            while let Some(row) = plan.affected.get(intent.stopped) {
                stop.wait(None)?;
                self.stop_for_mode(plan, row)?;
                intent.stopped += 1;
                intent.save(self)?;
            }
            self.wait_mode_writer(cli, stop)?;
            wait_for_clients()?;
            self.check_program(cli, stop)?;
            self.check_stopped(plan)?;
            view = plan.ask(&self.pool, "begin")?;
        }
        if intent.stopped != plan.affected.len() { return Err(State::Conflict) }
        if plan.pending(&view) {
            intent.begun = true;
            intent.save(self)?;
            stop.wait(None)?;
            let drained = plan.ask(&self.pool, "drain")?;
            if !plan.pending(&drained) || drained.busy { return Err(State::Busy) }
            wait_for_clients()?;
            self.check_program(cli, stop)?;
            self.check_stopped(plan)?;
            // A disconnected peer may have committed the final rename.
            // Only the reopened owner can authorize releasing the holds.
            let _ = plan.ask(&self.pool, "finish");
            view = plan.ask(&self.pool, "inspect")?;
        }
        if !intent.begun || !plan.complete(&view) { return Err(State::Uncertain) }
        let hold = self.account_holds().into_iter().find(|h| h.programs.contains(&cli));
        if match plan.target {
            Mode::AccountPool => hold.is_none_or(|h| h.reason != olo_armada_proto::AccountReason::Managed),
            _ => hold.is_some(),
        } { return Err(State::Conflict) }
        self.clear_mode_worker(cli);
        for row in &plan.affected {
            caller::release(&self.db, &row.tree, Cause::Parent(&row.agent), &plan.operation)
                .map_err(|_| State::Uncertain)?;
            self.release_account_sources(&row.tree, &row.handle);
        }
        for notice in intent.notices.values() {
            self.db.set_meta(&notice.id, None).map_err(|_| State::Uncertain)?;
        }
        self.db.set_meta(&key(cli), None).map_err(|_| State::Uncertain)
    }

    fn check_stopped(&self, plan: &Plan) -> Result<()> {
        let now = self.affected(plan.cli)?;
        if now.len() != plan.affected.len() || now.iter().zip(&plan.affected).any(|(a,b)|
            a.agent != b.agent || a.handle != b.handle || a.tree != b.tree || !a.problems.is_empty()
            || a.session.is_some() || a.terminal.is_some() || !a.jobs.is_empty()) {
            return Err(State::Conflict);
        }
        Ok(())
    }

    fn stop_for_mode(&self, plan: &Plan, row: &Affected) -> Result<()> {
        let (tree, handle) = (&row.tree, &row.handle);
        let mut held = self.hold_run_queued(tree, handle, RunWork::Drain);
        let old = self.db.get_agent(tree, handle).map_err(|_| State::Conflict)?;
        if old.agent_id != row.agent || old.manifest.cli != plan.cli || !self.db.account_blocked(&old) {
            return Err(State::Conflict);
        }
        let pty = self.ptys.get(tree, handle);
        if let Some(pty) = &pty && row.terminal.as_ref().is_none_or(|(n,id)| *n != pty.run || *id != pty.pty_id) {
            return Err(State::Conflict);
        }
        let current = session(&old)?;
        let copied = row.session.is_some() && current.is_none()
            && old.lineage.left.last().is_some_and(|l| Some(&l.id) == row.session.as_ref()
                && l.plain_copy.as_deref().is_some_and(|path| path.ends_with(&format!("/account-{}.txt", plan.operation))));
        if !copied && current != row.session.as_deref() { return Err(State::Conflict) }
        if copied {
            if pty.is_some() || !matches!(old.state, AgentState::Stopped) { return Err(State::Conflict) }
            let left = old.lineage.left.last().ok_or(State::Incomplete)?;
            self.account_handover(&old, &left.id, left.plain_copy.as_deref().ok_or(State::Incomplete)?)
                .map_err(|_| State::Incomplete)?;
        } else {
            if row.terminal.is_some() && pty.is_none() { return Err(State::Uncertain) }
            self.withdraw_start(&mut held);
            self.stop_run_held(tree, handle, plan.cli, &old.state);
        }
        if row.terminal.is_some() {
            self.db.retire_drain_notice(tree, handle).map_err(|_| State::Uncertain)?;
        }
        drop(held);
        if pty.is_some_and(|p| p.wait_exit() < 0) { return Err(State::Uncertain) }
        if !copied && (row.session.is_some() || row.terminal.is_some()) {
            let (agent, ok) = self.db.update_agent_if(tree, handle, |a| {
                if a.agent_id != row.agent || a.manifest.cli != plan.cli || session(a) != Ok(row.session.as_deref()) {
                    return false;
                }
                if a.lineage.conversation_id.is_none() {
                    a.lineage.conversation_id.clone_from(&a.manifest.conversation_id);
                }
                a.state = AgentState::Stopped;
                true
            }).map_err(|_| State::Uncertain)?;
            if !ok { return Err(State::Conflict) }
            self.told(&agent);
            if let Some(session) = &row.session {
                let (id, path) = self.handover_source(&agent).map_err(|_| State::Incomplete)?.ok_or(State::Incomplete)?;
                if id != *session { return Err(State::Conflict) }
                let copy = super::files::account_copies(self, &row.agent, plan.cli, &plan.operation, &path)
                    .map_err(|_| State::Incomplete)?;
                self.account_handover(&agent, &id, copy.to_str().ok_or(State::Incomplete)?).map_err(|_| State::Uncertain)?;
            }
        }
        if !self.jobs.stop_account_work(tree, handle, &row.agent) || !self.stop_account_sources(tree, handle) {
            return Err(State::Uncertain);
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    plan: Plan,
    confirmed: bool,
    notices: std::collections::BTreeMap<String, Notice>,
    // Save the decision before the first stop. Its terminal may already
    // be gone when a retry reads a zero count.
    #[serde(default)]
    stopping: bool,
    stopped: usize,
    begun: bool,
}

impl Intent {
    fn save(&self, engine: &ArmadaEngine) -> Result<()> {
        let text = serde_json::to_string(self).map_err(|_| State::Conflict)?;
        engine.db.set_meta(&key(self.plan.cli), Some(&text)).map_err(|_| State::Uncertain)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    run: Run,
    id: String,
    proof: Option<Proof>,
    requested: i64,
}

impl Notice {
    fn receipt(&self, engine: &ArmadaEngine, handle: &str) -> Result<Option<olo_armada_proto::InboxItem>> {
        let item = engine.db.list_inbox_ids(std::slice::from_ref(&self.id))
            .map_err(|_| State::Uncertain)?.pop();
        if item.as_ref().is_some_and(|i| i.tree_id != self.run.tree || i.agent_handle != handle || i.body != NOTICE) {
            return Err(State::Conflict);
        }
        Ok(item)
    }

    fn complete(&self, engine: &ArmadaEngine, cli: CliKind) -> bool {
        engine.db.get_meta(&self.id).is_ok_and(|v| v.as_deref() == Some("ack"))
            && (cli != CliKind::Codex || self.proof.as_ref().is_some_and(Proof::complete))
    }
}

impl ArmadaEngine {
    // The endpoint supplies the principal. An old run, a person's ack
    // or an undelivered notice cannot answer this request.
    pub(super) fn mode_ack(&self, agent: &crate::db::StoredAgent, spawn: u64) {
        let m = &agent.manifest;
        let Ok(Some(text)) = self.db.get_meta(&key(m.cli)) else { return };
        let Ok(intent) = serde_json::from_str::<Intent>(&text) else { return };
        let Some(notice) = intent.notices.get(&agent.agent_id) else { return };
        if notice.run.spawn == spawn && notice.run.tree == m.tree_id
            && notice.receipt(self, &m.handle).is_ok_and(|i| i.is_some())
            && confirmed_notice(&self.db, &notice.id).unwrap_or(false)
        {
            if self.db.set_meta(&notice.id, Some("ack")).is_ok() {
                self.ownership.controls.wake(m.cli);
            }
        }
    }

    pub(super) fn mode_wait(&self, plan: &Plan) -> Result<Option<(ModeStop, i64)>> {
        let Some(text) = self.db.get_meta(&key(plan.cli)).map_err(|_| State::Uncertain)? else { return Ok(None) };
        let intent: Intent = serde_json::from_str(&text).map_err(|_| State::Conflict)?;
        if intent.plan != *plan { return Err(State::Conflict) }
        if intent.confirmed || intent.stopping || intent.stopped != 0 { return Ok(None) }
        // Never offer a partial list while notices are still going out.
        if intent.notices.len() != plan.affected.iter().filter(|r| r.terminal.is_some()).count() { return Ok(None) }
        let mut missing = Vec::new();
        let mut offer_at = i64::MIN;
        for (agent, notice) in &intent.notices {
            if notice.complete(self, plan.cli) { continue }
            offer_at = offer_at.max(notice.requested.saturating_add(120_000));
            missing.push(agent.clone());
        }
        Ok((!missing.is_empty()).then(|| (ModeStop { operation: plan.operation.clone(), missing }, offer_at)))
    }

    pub(crate) fn mode_stop_offer(&self, plan: &Plan) -> Result<Option<ModeStop>> {
        Ok(self.mode_wait(plan)?.filter(|(_, at)| self.clock_ms() >= *at).map(|(offer, _)| offer))
    }

    pub(crate) fn confirm_mode_stop(self: &Arc<Self>, plan: &Plan, offer: &ModeStop) -> Result<()> {
        let _permit = self.mode_permit(plan.cli).ok_or(State::Busy)?;
        if self.mode_stop_offer(plan)?.as_ref() != Some(offer) { return Err(State::Conflict) }
        let text = self.db.get_meta(&key(plan.cli)).map_err(|_| State::Uncertain)?.ok_or(State::Conflict)?;
        let mut saved: Intent = serde_json::from_str(&text).map_err(|_| State::Conflict)?;
        saved.confirmed = true;
        saved.save(self)
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct ModeStop {
    operation: String,
    pub missing: Vec<String>,
}

impl Intent {
    // Save the notice and the initial transcript position before the
    // inbox can publish it. Retrying uses the same inbox ID.
    fn handoffs(&mut self, engine: &ArmadaEngine) -> Result<()> {
        if self.stopping || self.stopped != 0 { return Ok(()) }
        let mut waiting = false;
        for row in &self.plan.affected {
            let Some((spawn, id)) = &row.terminal else { continue };
            let (tree, handle) = (&row.tree, &row.handle);
            let held = engine.hold_run_queued(tree, handle, RunWork::Drain);
            let agent = engine.db.get_agent(tree, handle).map_err(|_| State::Conflict)?;
            if agent.agent_id != row.agent || agent.manifest.cli != self.plan.cli
                || session(&agent)? != row.session.as_deref() || agent.lineage.fresh_unconfirmed
                || engine.ptys.get(tree,handle).is_none_or(|p| p.pty_id != *id || p.run != *spawn)
                || engine.endpoints.get(tree,handle).is_none_or(|e| e.agent_id != row.agent || e.spawn != *spawn || e.is_closed())
            {
                return Err(State::Conflict);
            }
            let run = Run {
                agent: row.agent.clone(), tree: tree.clone(), spawn: *spawn,
                session: row.session.clone().ok_or(State::Incomplete)?, cwd: agent.manifest.cwd.clone(),
            };
            let path = engine.handover_source(&agent).ok().flatten().filter(|(id,_)| id == &run.session).map(|(_,path)| path);
            if !self.notices.contains_key(&row.agent) {
                let record = engine.runs.lock().unwrap().get(&(tree.clone(), handle.clone()))
                    .and_then(|r| r.turn_record.as_ref().map(|(_, r)| r.clone()));
                let turn = record.and_then(|r| {
                    let r = r.lock().unwrap();
                    r.under_way.clone().filter(|_| path.as_ref() == Some(&r.path))
                });
                let proof = if self.plan.cli == CliKind::Codex {
                    path.as_ref().and_then(|p| Proof::before(&run, p, turn.as_deref()).ok())
                } else { None };
                let notice = Notice { run, proof, id: format!("account-mode-{}-{}", self.plan.operation, row.agent), requested: engine.clock_ms() };
                self.notices.insert(row.agent.clone(), notice);
                self.save(engine)?;
            }
            let notice = self.notices.get_mut(&row.agent).ok_or(State::Conflict)?;
            let item = if let Some(item) = notice.receipt(engine, handle)? {
                item
            } else {
                let (paused, _) = engine.db.update_agent_if(tree, handle, |a| {
                    if a.agent_id != row.agent || a.manifest.cli != self.plan.cli { return false }
                    a.state = AgentState::Paused { acked: false };
                    true
                }).map_err(|_| State::Uncertain)?;
                if paused.agent_id != row.agent || paused.manifest.cli != self.plan.cli { return Err(State::Conflict) }
                engine.told(&paused);
                let entry = crate::db::EntryOf { drain_notice: true, account_notice: Some(notice.id.clone()), ..Default::default() };
                engine.db.add_entry_of(tree, handle, NOTICE, &crate::db::unknown_sender(), false,
                    olo_armada_proto::InboxKind::Message, None, &entry).map_err(|_| State::Uncertain)?
            };
            let delivery = item.delivered_at.is_none().then(|| engine.give_entry_now(&agent,&item,false).ok()).flatten();
            drop(held);
            if let Some(begun) = delivery { engine.deliver_finish(vec![begun]); }
            if let (Some(path), Some(proof)) = (path, &mut notice.proof) {
                let text = format!("[Olo Agent Armada; id {}]\n{NOTICE}", notice.id);
                while proof.advance(&notice.run, &path, &text).unwrap_or(false) {}
            }
            waiting |= !notice.complete(engine, self.plan.cli);
        }
        self.stopping = !waiting || self.confirmed;
        self.save(engine)?;
        if self.stopping {
            engine.account_view_changed();
            Ok(())
        } else {
            Err(State::Waiting)
        }
    }
}

impl ArmadaEngine {
    #[cfg(test)]
    pub(super) fn mode_clients(&self, _: &Plan) -> Result<Vec<i32>> {
        self.ownership.no_other_clients.get().map(|_| Vec::new()).ok_or(State::Uncertain)
    }

    #[cfg(not(test))]
    pub(super) fn mode_clients(&self, plan: &Plan) -> Result<Vec<i32>> {
        if plan.original != Mode::TokenPool { return Ok(Vec::new()) }
        let mut owned = std::collections::HashSet::new();
        for pty in self.ptys.all().into_iter().filter(|p| !p.personal && p.is_alive()) {
            let pid = pty.pid as i32;
            owned.insert(pid);
            owned.extend(olo_armada_pty::tree::descendants(pid).into_iter().map(|(child,_)|child));
        }
        let bin = self.agy_auth.find_cli_binary(plan.cli).ok_or(State::Incomplete)?;
        managed::other_clients(&bin,plan.cli, &owned)
    }
}
