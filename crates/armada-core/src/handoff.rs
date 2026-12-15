//! Account Pool's request to pause. The caller holds admission for the
//! program while it snapshots live runs and outstanding starts. A Stop
//! decision records intent only. No process control belongs here.
use super::{Db, DbError, quota::{Account, Action}, write_tx};
use olo_armada_proto::{CliKind, Principal, new_id};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[path = "handoff/proof.rs"]
mod proof;
#[path = "handoff/caller.rs"]
pub(crate) mod caller;
pub(crate) use proof::Proof;

#[cfg(test)]
#[path = "handoff/tests.rs"]
mod tests;
#[path = "account_change.rs"]
pub(crate) mod change;

pub(crate) const NOTICE: &str = "Please write a handoff in this conversation, run `oa ack-drain`, and pause work.";
type Result<T> = std::result::Result<T, DbError>;

pub(crate) fn confirmed_notice(db: &Db, id: &str) -> Result<bool> {
    Ok(db.conn.lock().unwrap().prepare(
        "SELECT 1 FROM inbox WHERE id=?1 AND drain_notice=1 AND delivered_at IS NOT NULL AND via IS NOT NULL AND handing=0"
    )?.exists([id])?)
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Run {
    pub tree: String,
    pub agent: String,
    pub spawn: u64,
    pub session: String,
    pub cwd: String,
}

/// Reserved by the launch path before leaving program admission.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Start {
    pub tree: String,
    pub agent: String,
    pub spawn: u64,
}

pub(crate) struct Request {
    pub id: String,
    pub text: String,
    attempt: u32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    run: Run,
    manual: bool,
    notice: String,
    attempts: u32,
    proof: Option<Proof>,
    acknowledged: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    asked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stop: Option<Stop>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    attempts: u8,
    exited: bool,
    saved: bool,
    copy: Option<String>,
    repair: bool,
}

impl Member {
    fn asked(&self) -> bool {
        self.asked || self.proof.is_some()
    }

    fn text(&self) -> String {
        format!("[Olo Agent Armada; id {}]\n{NOTICE}", self.notice)
    }

    fn waiting(&self) -> bool {
        !self.manual && (!self.acknowledged || !self.proof.as_ref().is_some_and(Proof::complete))
    }

    fn new(run: Run) -> Self {
        Self { run, manual: false, notice: new_id(), attempts: 0, proof: None, acknowledged: false, asked: false, stop: None }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    program: CliKind,
    account: String,
    generation: u64,
    sign_in: u64,
    id: String,
    revision: i64,
    worker: String,
    requested: i64,
    hard_limit: bool,
    starting: Vec<Start>,
    members: Vec<Member>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<change::Progress>,
    // Only the worker that saw this exact rollout may supersede it.
    #[serde(skip)]
    prior: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Wait,
    Offer(usize),
    Stop,
}

// A newer journal can coexist with the old tables after an update.
// Only a host with neither table nor a newer version is unconfigured.
fn unknown(c: &Connection) -> Result<bool> {
    Ok(c.prepare("SELECT 1 FROM sqlite_schema WHERE
        (name GLOB 'account_handoff_v*' OR name GLOB 'account_hold_v*' OR name GLOB 'account_repair_v*')
        AND name NOT IN ('account_handoff_v1', 'account_hold_v1', 'account_repair_v1')")?.exists([])?)
}

fn exists(c: &Connection, table: &str) -> Result<bool> {
    Ok(c.prepare("SELECT 1 FROM sqlite_schema WHERE name=?1")?.exists([table])?)
}

fn program_held(c: &Connection, program: CliKind) -> Result<bool> {
    Ok(unknown(c)? || (exists(c, "account_handoff_v1")?
        && c.prepare("SELECT 1 FROM account_handoff_v1 WHERE program=?1")?.exists([program.as_str()])?))
}

fn stale() -> DbError {
    DbError::NotFound("current handoff".into())
}

#[derive(Clone)]
struct Settlement {
    start: Start,
    launched: Option<Run>,
    before: Change,
    after: Change,
}

impl Settlement {
    fn persist(&self, db: &Db) -> Result<()> {
        self.before.write(db, &self.after, true)
    }
}

impl Change {
    pub fn begin(db: &Db, owner: Account<'_>, runs: Vec<Run>, starting: Vec<Start>, now: i64, action: Action) -> Result<Self> {
        let change = Self::prepare(owner, runs, starting, now, action)?;
        change.persist(db)?;
        Ok(change)
    }

    fn prepare(owner: Account<'_>, runs: Vec<Run>, starting: Vec<Start>, now: i64, action: Action) -> Result<Self> {
        if action == Action::None || owner.generation == 0 || owner.sign_in == 0 || !matches!(owner.program, CliKind::Codex | CliKind::Claude | CliKind::Antigravity)
            || owner.id.len() != 16 || !owner.id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(stale());
        }
        let mut agents = std::collections::HashSet::new();
        if runs.iter().any(|run| run.agent.is_empty() || run.tree.is_empty() || run.session.is_empty() || run.spawn == 0 || !agents.insert(&run.agent))
            || starting.iter().any(|start| start.agent.is_empty() || start.tree.is_empty() || start.spawn == 0 || !agents.insert(&start.agent))
        {
            return Err(stale());
        }
        Ok(Self {
            program: owner.program, account: owner.id.into(), generation: owner.generation, sign_in: owner.sign_in,
            id: new_id(), worker: new_id(), revision: 0, requested: now, hard_limit: action == Action::Stop, progress: None, prior: None,
            starting, members: runs.into_iter().map(Member::new).collect(),
        })
    }

    fn persist(&self, db: &Db) -> Result<()> {
        let c = db.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        if unknown(&tx)? || self.revision != 0 {
            return Err(stale());
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS account_handoff_v1 (
            program TEXT PRIMARY KEY, change_id TEXT NOT NULL, revision INTEGER NOT NULL, record TEXT NOT NULL
        ) WITHOUT ROWID")?;
        let record = serde_json::to_string(self)?;
        let written = if let Some(previous) = &self.prior {
            tx.execute("UPDATE account_handoff_v1 SET change_id=?2, revision=0, record=?3 WHERE program=?1 AND record=?4",
                params![self.program.as_str(), self.id, record, previous])?
        } else {
            tx.execute("INSERT INTO account_handoff_v1 VALUES(?1,?2,0,?3) ON CONFLICT(program) DO NOTHING",
                params![self.program.as_str(), self.id, record])?
        };
        if written == 0 && !self.matches(&tx, &record)? {
            return Err(stale());
        }
        tx.commit()?;
        let _ = db.account_holds.set(());
        Ok(())
    }

    fn save(&mut self, db: &Db, mut next: Self) -> Result<()> {
        if next.worker == self.worker {
            next.revision = self.revision.checked_add(1).ok_or_else(stale)?;
        }
        self.write(db, &next, false)?;
        *self = next;
        Ok(())
    }

    fn matches(&self, c: &Connection, record: &str) -> Result<bool> {
        Ok(c.prepare("SELECT 1 FROM account_handoff_v1 WHERE program=?1 AND change_id=?2 AND revision=?3 AND record=?4")?
            .exists(params![self.program.as_str(), self.id, self.revision, record])?)
    }

    fn write(&self, db: &Db, next: &Self, confirm_result: bool) -> Result<()> {
        self.write_with(db, next, confirm_result, |_| Ok(()))
    }

    fn write_with(&self, db: &Db, next: &Self, confirm_result: bool, apply: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
        // Compare the entire source. A replacement can have the same
        // revision and change ID as the worker that read the old row.
        let expected = serde_json::to_string(self)?;
        let record = serde_json::to_string(next)?;
        let c = db.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        if unknown(&tx)? {
            return Err(stale());
        }
        let written = tx.execute("UPDATE account_handoff_v1 SET revision=?1,record=?2 WHERE program=?3 AND change_id=?4 AND revision=?5 AND record=?6",
            params![next.revision, record, self.program.as_str(), self.id, self.revision, expected])?;
        // A queued launch or exit can have lost its commit reply.
        // Replaying a notice must never authorize another delivery.
        if written != 1 && !(confirm_result && next.matches(&tx, &record)?) {
            return Err(stale());
        }
        apply(&tx)?;
        if next.worker != self.worker {
            // A failed upgrade of the hold lookup leaves the old worker in charge.
            caller::index_holds(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn adopt(db: &Db, owner: Account<'_>, live: &[Run], starting: &[Start]) -> Result<Self> {
        let record: String = db.conn.lock().unwrap().query_row("SELECT record FROM account_handoff_v1 WHERE program=?1",
            [owner.program.as_str()], |r| r.get(0))?;
        let change: Self = serde_json::from_str(&record)?;
        change.take_over(db, owner, live, starting)
    }

    fn take_over(self, db: &Db, owner: Account<'_>, live: &[Run], starting: &[Start]) -> Result<Self> {
        let mut change = self;
        if change.program != owner.program || change.account != owner.id || change.generation != owner.generation || change.sign_in != owner.sign_in
            || change.starting.len() != starting.len() || change.starting.iter().any(|agent| !starting.contains(agent))
            || change.members.iter().filter(|m| !m.manual && !m.saved()).count() != live.len()
            || !change.members.iter().filter(|m| !m.manual && !m.saved()).all(|m| live.contains(&m.run)) {
            return Err(stale());
        }
        // Adoption changes the worker even when the roster and its
        // revision stay the same. Only one successor can claim the row.
        let mut next = change.clone();
        next.worker = new_id();
        change.save(db, next)?;
        let _ = db.account_holds.set(());
        Ok(change)
    }

    fn settle(&mut self, db: &Db, start: &Start, launched: Option<Run>) -> Result<bool> {
        let Some(update) = self.settlement(start, launched)? else { return Ok(false) };
        update.persist(db)?;
        *self = update.after;
        Ok(true)
    }

    fn settlement(&self, start: &Start, launched: Option<Run>) -> Result<Option<Settlement>> {
        let Some(i) = self.starting.iter().position(|s| s == start) else { return Ok(None) };
        let mut next = self.clone();
        if let Some(run) = &launched {
            if run.session.is_empty() || start.tree != run.tree || start.agent != run.agent || start.spawn != run.spawn {
                return Ok(None);
            }
            if let Some(member) = next.members.iter_mut().find(|m| m.run.agent == start.agent) {
                if member.run.spawn != start.spawn || member.run.cwd != run.cwd || !member.run.session.is_empty() {
                    return Err(stale());
                }
                member.run = run.clone();
            } else {
                next.members.push(Member::new(run.clone()));
            }
        }
        next.starting.remove(i);
        next.revision = self.revision.checked_add(1).ok_or_else(stale)?;
        Ok(Some(Settlement { start: start.clone(), launched, before: self.clone(), after: next }))
    }

    fn member(&mut self, run: &Run) -> Result<&mut Member> {
        self.members.iter_mut().find(|m| m.run == *run && !m.manual).ok_or_else(stale)
    }

    /// Record an independently verified manual exit. The program hold
    /// stays in place, and the run cannot become eligible to restart.
    pub fn manual_stop(&mut self, db: &Db, run: &Run) -> Result<()> {
        let mut next = self.clone();
        next.member(run)?.manual = true;
        next.revision = self.revision.checked_add(1).ok_or_else(stale)?;
        self.write(db, &next, true)?;
        *self = next;
        Ok(())
    }

    pub fn manually_stopped(&self, run: &Run) -> bool {
        self.members.iter().any(|m| m.run == *run && m.manual)
    }

    pub fn request(&mut self, db: &Db, run: &Run, path: &Path, turn: Option<&str>) -> Result<Option<Request>> {
        let mut next = self.clone();
        let m = next.member(run)?;
        if m.asked() {
            return Ok(None);
        }
        m.attempts = m.attempts.checked_add(1).ok_or_else(stale)?;
        m.asked = true;
        if self.program == CliKind::Codex {
            m.proof = Some(Proof::before(run, path, turn)?);
        }
        let request = Request { id: m.notice.clone(), text: m.text(), attempt: m.attempts };
        self.save(db, next)?;
        Ok(Some(request))
    }

    /// Only a definitive failure before writing can free the claim.
    /// An uncertain write waits for its receipt across daemon updates.
    pub fn unwritten(&mut self, db: &Db, run: &Run, request: &Request) -> Result<bool> {
        let mut next = self.clone();
        let m = next.member(run)?;
        if m.acknowledged || !m.asked() || m.proof.as_ref().is_some_and(Proof::accepted) || m.notice != request.id || m.attempts != request.attempt {
            return Ok(false);
        }
        m.proof = None;
        m.asked = false;
        self.save(db, next)?;
        Ok(true)
    }

    /// The daemon supplies both the socket principal and pending notice.
    /// This can arrive before the transcript shows delivery.
    pub fn ack(&mut self, db: &Db, caller: &Principal, notice: &str) -> Result<bool> {
        let Principal::Agent { agent_id, spawn } = caller else { return Ok(false) };
        let mut next = self.clone();
        let Some(m) = next.members.iter_mut().find(|m| m.run.agent == *agent_id && m.run.spawn == *spawn) else { return Ok(false) };
        if !m.asked() || m.notice != notice || m.manual || m.acknowledged {
            return Ok(false);
        }
        m.acknowledged = true;
        self.save(db, next)?;
        Ok(true)
    }

    /// Another batch is ready when this returns true. Otherwise wait
    /// for the next file event, even after a screen reports an idle turn.
    pub fn observe(&mut self, db: &Db, run: &Run, path: &Path) -> Result<bool> {
        let mut next = self.clone();
        let member = next.member(run)?;
        let request = member.text();
        let Some(proof) = member.proof.as_mut() else { return Ok(false) };
        let more = proof.advance(run, path, &request)?;
        if self.member(run)?.proof.as_ref() != Some(proof) {
            self.save(db, next)?;
        }
        Ok(more)
    }

    pub fn limit(&mut self, db: &Db, action: Action) -> Result<()> {
        if action == Action::Stop && !self.hard_limit {
            let mut next = self.clone();
            next.hard_limit = true;
            self.save(db, next)?;
        }
        Ok(())
    }

    pub(crate) fn missing_agents(&self) -> impl Iterator<Item = (&str, &str)> {
        self.starting.iter().map(|s| (s.tree.as_str(), s.agent.as_str())).chain(
            self.members.iter().filter(|m| !m.run.session.is_empty() && !m.saved() && m.waiting())
                .map(|m| (m.run.tree.as_str(), m.run.agent.as_str())))
    }

    fn missing(&self) -> usize {
        self.missing_agents().count()
    }

    pub(crate) fn offer_at(&self) -> i64 {
        self.requested.saturating_add(120_000)
    }

    pub(crate) fn counts(&self, counts: &mut olo_armada_proto::provider_accounts::Counts) -> bool {
        counts.pending = self.starting.len();
        counts.missing = self.missing();
        counts.paused = self.members.iter().filter(|m| !m.manual && !m.waiting()).count();
        counts.stopped = self.members.iter().filter(|m| m.stop.as_ref().is_some_and(|s| s.exited)).count();
        counts.saved = self.members.iter().filter(|m| m.saved()).count();
        counts.runs = self.members.len() + counts.pending;
        counts.projects = self.members.iter().map(|m| &m.run.tree).chain(self.starting.iter().map(|s| &s.tree))
            .collect::<std::collections::HashSet<_>>().len();
        self.members.iter().any(|m| m.stop.as_ref().is_some_and(|s| s.repair))
    }

    pub fn decision(&self, db: &Db, now: i64) -> Result<Decision> {
        let expected = serde_json::to_string(self)?;
        let c = db.conn.lock().unwrap();
        if unknown(&c)? || !self.matches(&c, &expected)? {
            return Err(stale());
        }
        let missing = self.missing();
        Ok(if self.hard_limit || missing == 0 {
            Decision::Stop
        } else if now >= self.offer_at() {
            Decision::Offer(missing)
        } else {
            Decision::Wait
        })
    }
}

pub(super) fn blocked(c: &Connection, agent: &super::StoredAgent) -> Result<bool> {
    Ok(caller::held(c, &agent.manifest.tree_id, &agent.agent_id)? || change::parent_blocked(c, agent, false)?
        || (program_held(c, agent.manifest.cli)?
            && !change::pending(c, agent.manifest.cli)?.is_some_and(|p| p.permits(&agent.agent_id) || p.returning(&agent.agent_id).is_some_and(|r| r.done))))
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Offer {
    pub change: String,
    pub missing: usize,
    revision: i64,
    worker: String,
}

impl Run {
    // Only a pending registration may gain a session. Never follow a
    // different endpoint, workspace or previously known conversation.
    pub fn resolves_to(&self, current: &Run) -> bool {
        self.spawn == current.spawn && self.agent == current.agent && self.tree == current.tree
            && self.cwd == current.cwd && (self.session.is_empty() || self.session == current.session)
    }
}

impl Change {
    // Registration can precede the first transcript. Keep the start
    // pending and give its verified terminal a notice even on a jump to zero.
    pub fn registered(&mut self, db: &Db, run: &Run) -> Result<()> {
        if !run.session.is_empty() || !self.starting.iter().any(|s| s.spawn == run.spawn && s.tree == run.tree && s.agent == run.agent) {
            return Err(stale());
        }
        if self.members.iter().any(|m| m.run == *run) { return Ok(()) }
        let mut next = self.clone();
        next.members.push(Member::new(run.clone()));
        self.save(db, next)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn offer(&self, db: &Db, now: i64) -> Result<Option<Offer>> {
        Ok(match self.decision(db, now)? {
            Decision::Offer(missing) => Some(Offer { change: self.id.clone(), missing, revision: self.revision, worker: self.worker.clone() }),
            _ => None,
        })
    }

    pub fn confirm(&mut self, db: &Db, now: i64, offer: &Offer) -> Result<bool> {
        if self.offer(db, now)?.as_ref() != Some(offer) {
            return Ok(false);
        }
        self.limit(db, Action::Stop)?;
        Ok(true)
    }

    // The inbox and journal share a transaction. If the reply goes
    // missing, the ordinary delivery queue still owns the only copy.
    pub fn enqueue(&mut self, db: &Db, run: &Run, handle: &str, path: Option<&Path>, turn: Option<&str>) -> Result<Option<olo_armada_proto::InboxItem>> {
        let mut next = self.clone();
        let member = next.member(run)?;
        if member.asked() {
            return Ok(None);
        }
        member.asked = true;
        member.attempts = 1;
        member.notice = format!("account-{}", member.notice);
        // A lost transcript must not prevent the request or a hard stop.
        if self.program == CliKind::Codex {
            member.proof = path.and_then(|p| Proof::before(run, p, turn).ok());
        }
        let of = super::EntryOf { drain_notice: true, account_notice: Some(member.notice.clone()), ..Default::default() };
        next.revision = self.revision.checked_add(1).ok_or_else(stale)?;
        let mut item = None;
        self.write_with(db, &next, false, |c| {
            let mut agent = super::read_agent(c, &run.tree, handle)?;
            if agent.agent_id != run.agent || agent.manifest.cli != self.program || agent.manifest.cwd != run.cwd {
                return Err(stale());
            }
            agent.state = olo_armada_proto::AgentState::Paused { acked: false };
            super::write_agent(c, &agent, db.save_time())?;
            item = Some(Db::add_entry_in(c, &run.tree, handle, NOTICE, &super::unknown_sender(), false,
                olo_armada_proto::InboxKind::Message, None, &of)?);
            Ok(())
        })?;
        *self = next;
        Ok(item)
    }

    pub fn receipt(&mut self, db: &Db, principal: &Principal) -> Result<bool> {
        let Principal::Agent { agent_id, spawn } = principal else { return Ok(false) };
        let Some(member) = self.members.iter().find(|m| &m.run.agent == agent_id && m.run.spawn == *spawn) else { return Ok(false) };
        let id = member.notice.clone();
        if !confirmed_notice(db, &id)? {
            return Ok(false);
        }
        self.ack(db, principal, &id)
    }

    pub fn stopping(&self, run: &Run) -> bool {
        self.members.iter().any(|m| &m.run == run && m.stop.is_some())
    }

    pub fn claim_stop(&mut self, db: &Db, run: &Run, now: i64) -> Result<bool> {
        if self.decision(db, now)? != Decision::Stop {
            return Ok(false);
        }
        let mut next = self.clone();
        let stop = next.member(run)?.stop.get_or_insert_with(Stop::default);
        if stop.attempts >= 2 || stop.exited {
            return Ok(false);
        }
        stop.attempts += 1;
        self.save(db, next)?;
        Ok(true)
    }

    // A verified exit or an acknowledgement can advance the same
    // journal while a stop is in flight. Never follow a different worker.
    pub fn owns_stop(&self, db: &Db, run: &Run) -> Result<bool> {
        let c = db.conn.lock().unwrap();
        let record: String = c.query_row("SELECT record FROM account_handoff_v1 WHERE program=?1 AND change_id=?2",
            params![self.program.as_str(), self.id], |row| row.get(0))?;
        let current: Self = serde_json::from_str(&record)?;
        Ok(!unknown(&c)? && current.matches(&c, &record)? && current.worker == self.worker
            && current.generation == self.generation && current.account == self.account && current.sign_in == self.sign_in
            && current.members.iter().any(|m| !m.manual && m.stop.is_some() && run.resolves_to(&m.run)))
    }

    pub fn retry_work(&mut self, db: &Db, run: &Run) -> Result<bool> {
        let mut next = self.clone();
        let stop = next.member(run)?.stop.as_mut().ok_or_else(stale)?;
        if stop.attempts != 1 || stop.saved { return Ok(false) }
        stop.attempts += 1;
        self.save(db, next)?;
        Ok(true)
    }

    pub fn exited(&mut self, db: &Db, run: &Run) -> Result<()> {
        let mut next = self.clone();
        let stop = next.member(run)?.stop.as_mut().ok_or_else(stale)?;
        stop.exited = true;
        self.save(db, next)
    }

    pub fn synced(&mut self, db: &Db, run: &Run, copy: Option<String>) -> Result<bool> {
        let mut next = self.clone();
        let member = next.member(run)?;
        let missing = member.waiting();
        let stop = member.stop.as_mut().filter(|s| s.exited).ok_or_else(stale)?;
        stop.saved = true;
        stop.repair = copy.is_none();
        stop.copy = copy;
        self.save(db, next)?;
        Ok(missing)
    }
}

impl Change {
    pub fn needs_action(&self, db: &Db, run: &Run, now: i64) -> bool {
        let Ok(decision) = self.decision(db, now) else { return false };
        self.members.iter().any(|m| m.run == *run && !m.manual && (!m.asked()
            || decision == Decision::Stop && m.stop.as_ref().is_none_or(|s| !s.exited && s.attempts < 2)))
    }
}
