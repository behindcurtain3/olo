//! Resume a saved change only from its recorded sign-in and generation.
use super::*;
use crate::{db::quota::{Clock, Sample}, pool::managed::Version};
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "account_change_tests.rs"]
mod tests;

#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Try(String),
    Wait(Option<i64>),
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Progress {
    pub wake: Option<i64>,
    pub deadline: Option<i64>,
    pub children: Vec<Child>,
    pub stopped: BTreeMap<String,(String,String)>,
    waits: BTreeMap<String, Limit>,
    attempts: Vec<Attempt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<(Version, String)>,
    pub switch: Option<Switch>,
    publish_retries: u8,
    installed: bool,
    returns: BTreeMap<String, Return>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Limit {
    sign_in: u64,
    due: i64,
    observed: i64,
    backoff: u8,
    expected: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Switch {
    pub operation: String,
    pub from: Version,
    pub to: Version,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(crate) enum Reason {
    Rejected,
    Outage,
    Limited,
    Checking,
    Selected,
}

#[derive(Clone, Serialize, Deserialize)]
struct Attempt {
    version: Version,
    at: i64,
    reason: Reason,
    samples: Vec<Sample>,
}

impl Member {
    pub(super) fn saved(&self) -> bool {
        self.stop.as_ref().is_some_and(|s| s.exited && s.saved)
    }
}

impl Change {
    pub(crate) fn settled(&self) -> bool {
        self.starting.is_empty() && self.members.iter().all(|m| m.manual || m.saved())
    }

    pub(crate) fn owner(&self) -> Account<'_> {
        Account { program: self.program, generation: self.generation, sign_in: self.sign_in, id: &self.account }
    }

    pub(crate) fn progress(&self) -> Option<&Progress> {
        self.progress.as_ref()
    }

    pub(crate) fn interrupted(&self) -> impl Iterator<Item = (&Run, Option<&str>)> {
        self.members.iter().filter(|m| !m.manual).map(|m| (&m.run, m.stop.as_ref().and_then(|s| s.copy.as_deref())))
    }

    #[cfg(test)]
    pub(crate) fn deadline(&mut self, db: &Db, now: i64) -> Result<i64> {
        if let Some(at) = self.progress().and_then(|p| p.deadline) {
            return Ok(at);
        }
        let mut next = self.clone();
        let at = now.saturating_add(600_000);
        next.progress.get_or_insert_default().deadline = Some(at);
        self.save(db, next)?;
        Ok(at)
    }

    pub(crate) fn manual(owner: Account<'_>, runs: Vec<Run>, now: i64, target: Version, operation: String) -> Result<Self> {
        let mut change = Self::prepare(owner, runs, vec![], now, Action::Pause)?;
        change.id.clone_from(&operation);
        change.progress.get_or_insert_default().requested = Some((target, operation));
        Ok(change)
    }

    pub(crate) fn request_target(&mut self, db: &Db, target: Version, operation: String) -> Result<()> {
        if !self.settled() || self.installed() || self.progress().is_some_and(|p| p.switch.is_some())
            || self.rejected(&target) || target.id == self.account { return Err(stale()) }
        let mut next = self.clone();
        let progress = next.progress.get_or_insert_default();
        progress.requested = Some((target, operation));
        progress.wake = None;
        self.save(db, next)
    }

    pub(crate) fn choose(&mut self, db: &Db, accounts: &[Version], buckets: &[String], clock: Clock) -> Result<Step> {
        let target = self.progress().and_then(|p| p.requested.as_ref()).map(|(v, _)| v);
        if target.is_some_and(|v| !accounts.contains(v) || self.rejected(v) || v.id == self.account) {
            return Err(stale());
        }
        if !self.settled() || (buckets.is_empty() && target.is_none()) || self.progress().is_some_and(|p| p.switch.is_some()) {
            return Err(stale());
        }
        let mut next = self.clone();
        let progress = next.progress.get_or_insert_default();
        progress.waits.retain(|id, w| accounts.iter().any(|v| &v.id == id && v.sign_in == w.sign_in));
        let mut best: Option<(f64, &str)> = None;
        let mut wake = None;
        for version in accounts {
            let id = &version.id;
            if target.is_some_and(|v| v != version) || self.rejected(version) {
                continue;
            }
            let account = Account { id, sign_in: version.sign_in, ..self.owner() };
            let readings = account.candidate(db, clock, buckets)?;
            let low: Vec<_> = readings.iter().filter(|s| s.remaining <= 5.).collect();
            let old = progress.waits.get(id);
            // Exclude the outgoing sign-in from the replacement list.
            // Once its own limit comes due it can recover in place.
            let current = id == &self.account;
            let expired = old.is_some_and(|w| w.due <= clock.now);
            if current && old.is_none() && low.is_empty() {
                // A slow final save can outlast the last quota sample.
                if readings.is_empty() && accounts.len() == 1 {
                    let later = Limit::later(version, clock.now, self.requested, 0);
                    wake = Some(later.due);
                    progress.waits.insert(id.clone(), later);
                }
                continue
            }
            let observed = readings.iter().filter(|s| low.is_empty() || s.remaining <= 5.).map(|s| s.observed).max();
            if !low.is_empty() && old.is_none_or(|w| observed > Some(w.observed)) {
                let observed = observed.ok_or_else(stale)?;
                let reset = low.iter().map(|s| s.reset).collect::<Option<Vec<_>>>().and_then(|v| v.into_iter().max());
                let known = low.iter().filter_map(|s| s.reset).max();
                let grace = old.is_some_and(|w| w.expected && clock.now >= w.due && observed >= w.due)
                    && low.iter().any(|s| s.remaining == 0.);
                let backoff = old.map_or(0, |w| w.backoff);
                let wait = if grace {
                    Limit { sign_in: version.sign_in, due: clock.now.saturating_add(60_000), observed, backoff: 0, expected: false }
                } else if let Some(due) = reset.filter(|&at| at > clock.now) {
                    Limit { sign_in: version.sign_in, due, observed, backoff: 0, expected: true }
                } else {
                    let mut later = Limit::later(version, clock.now, observed, backoff);
                    if let Some(at) = known { later.due = later.due.max(at); }
                    later
                };
                progress.waits.insert(id.clone(), wait);
                progress.attempts.push(Attempt { version: version.clone(), reason: Reason::Limited, at: clock.now, samples: readings.clone() });
            } else if low.is_empty() && old.is_some_and(|w| observed > Some(w.observed)) {
                progress.waits.remove(id);
            }
            if let Some(w) = progress.waits.get(id).filter(|w| w.due > clock.now) {
                wake = Some(wake.map_or(w.due, |at: i64| at.min(w.due)));
                continue;
            }
            if current && !expired && !low.is_empty() { continue }
            // A missing bucket cannot compete with a measured account.
            // Leave equal choices in the order saved by the host.
            let floor = if low.is_empty() && buckets.iter().all(|b| readings.iter().any(|s| &s.bucket == b)) {
                readings.iter().map(|s| s.remaining).reduce(f64::min)
            } else { None };
            let score = if current { -2. } else { floor.unwrap_or(-1.) };
            if best.is_none_or(|(value, _)| score > value) {
                best = Some((score, id));
            }
        }
        progress.wake = if best.is_some() { None } else { wake };
        self.save(db, next)?;
        Ok(best.map_or(Step::Wait(wake), |(_, id)| Step::Try(id.to_owned())))
    }
}

impl Limit {
    fn later(version: &Version, now: i64, observed: i64, backoff: u8) -> Self {
        let minutes = [5, 15, 30, 60][usize::from(backoff.min(3))];
        Self { sign_in: version.sign_in, due: now.saturating_add(minutes * 60_000), observed,
            backoff: backoff.saturating_add(1).min(3), expected: false }
    }
}

impl Change {
    pub(crate) fn resume_saved(db: &Db, cli: CliKind) -> Result<Option<Self>> {
        let saved = Self::snapshot(db, cli)?;
        if saved.as_ref().is_some_and(|change| !change.settled()) { return Err(stale()) }
        Ok(saved)
    }

    pub(crate) fn due_for(&self, account: &Version) -> Option<i64> {
        let wait = self.progress()?.waits.get(&account.id)?;
        (wait.sign_in == account.sign_in).then_some(wait.due)
    }

    pub(crate) fn snapshot(db: &Db, cli: CliKind) -> Result<Option<Self>> {
        use rusqlite::OptionalExtension;
        let c = db.conn.lock().unwrap();
        if unknown(&c)? { return Err(stale()) }
        if !exists(&c, "account_handoff_v1")? { return Ok(None) }
        let row: Option<String> = c.query_row("SELECT record FROM account_handoff_v1 WHERE program=?1",
            [cli.as_str()], |r| r.get(0)).optional()?;
        let Some(row) = row else { return Ok(None) };
        let change: Self = serde_json::from_str(&row)?;
        if change.program != cli || !change.matches(&c, &row)? { return Err(stale()) }
        Ok(Some(change))
    }

    pub(crate) fn rejected(&self, version: &Version) -> bool {
        self.progress().is_some_and(|p| p.attempts.iter().any(|a| a.version.id == version.id
            && a.version.sign_in == version.sign_in && a.reason == Reason::Rejected))
    }

    pub(crate) fn mark(&mut self, db: &Db, version: &Version, reason: Reason, buckets: &[String], clock: Clock) -> Result<()> {
        let samples = Account { id: &version.id, sign_in: version.sign_in, ..self.owner() }.candidate(db, clock, buckets)?;
        let mut next = self.clone();
        let progress = next.progress.get_or_insert_default();
        if reason == Reason::Outage {
            let backoff = progress.waits.get(&version.id).map_or(0, |w| w.backoff);
            progress.waits.insert(version.id.clone(), Limit::later(version, clock.now, clock.now, backoff));
        }
        progress.attempts.push(Attempt { version: version.clone(), at: clock.now, samples, reason });
        self.save(db, next)
    }

    pub(crate) fn retry_publication(&mut self, db:&Db, now:i64) -> Result<i64> {
        let mut next = self.clone();
        let p = next.progress.as_mut().filter(|p|!p.installed && p.switch.is_some()).ok_or_else(stale)?;
        let due = now.saturating_add([5,15,30,60][usize::from(p.publish_retries.min(3))]*60_000);
        p.publish_retries = p.publish_retries.saturating_add(1);
        p.wake = Some(due);
        self.save(db,next)?;
        Ok(due)
    }

    #[cfg(test)]
    pub(crate) fn stage(&mut self, db: &Db, from: Version, to: Version) -> Result<()> {
        self.stage_with(db,from,to,BTreeMap::new())
    }

    pub(crate) fn stage_with(&mut self, db:&Db, from:Version, to:Version, stopped:BTreeMap<String,(String,String)>) -> Result<()> {
        if !self.settled() || from.id != self.account || from.sign_in != self.sign_in || to.id == from.id
            || self.progress().is_some_and(|p| p.switch.is_some()) {
            return Err(stale());
        }
        let mut next = self.clone();
        let operation = match self.progress().and_then(|p| p.requested.as_ref()) {
            Some((target, operation)) if target == &to => operation.clone(),
            Some(_) => return Err(stale()),
            None => new_id().replace('-', "")[16..].to_owned(),
        };
        let progress = next.progress.get_or_insert_default();
        progress.wake = None;
        progress.stopped = stopped;
        progress.switch = Some(Switch { operation, from, to });
        self.save(db, next)
    }
}

// The original run identifies the handoff. Starting the terminal and
// proving that its first prompt reached a new conversation are separate.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Return {
    pub prompt: Option<String>,
    pub attempts: u8,
    pub spawn: Option<u64>,
    pub ended: bool,
    pub done: bool,
}

impl Change {
    pub(crate) fn current(&self, db: &Db) -> Result<bool> {
        let c = db.conn.lock().unwrap();
        Ok(!unknown(&c)? && self.matches(&c, &serde_json::to_string(self)?)?)
    }

    pub(super) fn carry(&mut self, db: &Db) -> Result<()> {
        let Some(old) = pending(&db.conn.lock().unwrap(), self.program)? else { return Ok(()) };
        if !old.installed() || old.generation != self.generation || old.sign_in != self.sign_in || old.account != self.account {
            return Err(stale());
        }
        self.prior = Some(serde_json::to_string(&old)?);
        let prior = old.progress().ok_or_else(stale)?;
        let progress = self.progress.get_or_insert_default();
        progress.deadline = prior.deadline;
        progress.children.clone_from(&prior.children);
        progress.attempts.extend(prior.attempts.iter().filter(|a| a.reason == Reason::Rejected).cloned());
        for member in &old.members {
            let id = &member.run.agent;
            if old.returning(id).is_some_and(|r| !r.done)
                && !self.members.iter().any(|m| m.run.agent == *id)
                && !self.starting.iter().any(|s| s.agent == *id)
            {
                self.members.push(member.clone());
            }
        }
        Ok(())
    }

    pub(crate) fn installed(&self) -> bool {
        self.progress().is_some_and(|p| p.installed)
    }

    pub(crate) fn recovered(&mut self, db: &Db) -> Result<()> {
        if !self.settled() || self.installed() || self.progress().is_none_or(|p| p.switch.is_some()) { return Err(stale()) }
        let mut next = self.clone();
        let progress = next.progress.as_mut().ok_or_else(stale)?;
        progress.installed = true;
        progress.wake = None;
        for member in &next.members {
            if !member.manual { progress.returns.entry(member.run.agent.clone()).or_default(); }
        }
        self.save(db, next)
    }

    pub(crate) fn accept_switch(&mut self, db: &Db, account: Account<'_>) -> Result<()> {
        let switch = self.progress().and_then(|p| p.switch.as_ref()).ok_or_else(stale)?;
        if self.installed() || self.program != account.program || self.generation.checked_add(1) != Some(account.generation)
            || self.account != switch.from.id || self.sign_in != switch.from.sign_in
            || account.id != switch.to.id || account.sign_in != switch.to.sign_in || !self.settled() {
            return Err(stale());
        }
        let mut next = self.clone();
        next.generation = account.generation;
        next.account = account.id.to_owned();
        next.sign_in = account.sign_in;
        let progress = next.progress.as_mut().ok_or_else(stale)?;
        progress.installed = true;
        progress.wake = None;
        for member in &next.members {
            if !member.manual {
                progress.returns.entry(member.run.agent.clone()).or_default();
            }
        }
        self.save(db, next)
    }

    pub(crate) fn returning(&self, agent: &str) -> Option<&Return> {
        self.progress().filter(|p| p.installed)?.returns.get(agent)
    }

    pub(crate) fn ended(&mut self, db:&Db, spawn:u64) -> Result<()> {
        let Some(agent) = self.progress().filter(|p|p.installed).and_then(|p|p.returns.iter()
            .find(|(_,r)| !r.done && !r.ended && r.spawn == Some(spawn)).map(|(id,_)|id.clone())) else {return Ok(())};
        self.update_return(db,&agent,|r| r.ended=true)
    }

    pub(crate) fn permits(&self, agent: &str) -> bool {
        self.returning(agent).is_some_and(|r| !r.done && r.prompt.is_some() && r.attempts > 0)
    }

    pub(crate) fn update_return(&mut self, db: &Db, agent: &str, apply: impl FnOnce(&mut Return)) -> Result<()> {
        let mut next = self.clone();
        let row = next.progress.as_mut().and_then(|p| p.returns.get_mut(agent)).ok_or_else(stale)?;
        apply(row);
        self.save(db, next)
    }

    pub(crate) fn all_back(&self) -> bool {
        self.progress().is_some_and(|p| p.installed && p.returns.values().all(|r| r.done) && p.children.iter().all(|c| c.released))
    }

    pub(crate) fn delivered(&self, db: &Db, tree: &str, handle: &str, prompt: &str) -> Result<bool> {
        let c = db.conn.lock().unwrap();
        Ok(c.prepare("SELECT 1 FROM inbox WHERE id=?1 AND tree_id=?2 AND agent_handle=?3
            AND kind='harness_handover' AND delivered_at IS NOT NULL AND handing=0 AND via IS NOT NULL")?
            .exists(params![prompt, tree, handle])?)
    }

    pub(crate) fn queued(&self, db: &Db, tree: &str, handle: &str, prompt: &str) -> Result<bool> {
        let c = db.conn.lock().unwrap();
        Ok(c.prepare("SELECT 1 FROM inbox WHERE id=?1 AND tree_id=?2 AND agent_handle=?3
            AND kind='harness_handover' AND delivered_at IS NULL AND consumed_at IS NULL AND handing=0")?
            .exists(params![prompt, tree, handle])?)
    }

    pub(crate) fn other_hold(&self, db: &Db, run: &Run) -> Result<bool> {
        caller::held(&db.conn.lock().unwrap(), &run.tree, &run.agent)
    }

    // Only an independent project hold can outlive the program hold.
    // Include descendants whose parent cannot yet be restarted.
    fn awaiting_repair(&self, c: &Connection) -> Result<Option<std::collections::BTreeSet<&str>>> {
        if !self.installed() { return Ok(None) }
        let mut repairs = std::collections::BTreeSet::new();
        for (run, _) in self.interrupted() {
            if !self.returning(&run.agent).is_some_and(|r| r.done) {
                repairs.insert(run.tree.as_str());
            }
        }
        for child in self.children().iter().filter(|child| !child.released) {
            repairs.insert(child.tree.as_str());
        }
        for tree in &repairs {
            if !caller::held(c, tree, "")? { return Ok(None) }
        }
        Ok(Some(repairs))
    }

    pub(crate) fn ready_to_release(&self, db: &Db) -> Result<bool> {
        Ok(self.awaiting_repair(&db.conn.lock().unwrap())?.is_some())
    }

    pub(crate) fn finish_rollout(&self, db: &Db) -> Result<()> {
        let c = db.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        let record = serde_json::to_string(self)?;
        let repairs = self.awaiting_repair(&tx)?.ok_or_else(stale)?;
        if !repairs.is_empty() {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS account_repair_v1(
                tree TEXT NOT NULL, change_id TEXT NOT NULL, record TEXT NOT NULL,
                PRIMARY KEY(tree,change_id)) WITHOUT ROWID")?;
            for tree in repairs {
                tx.execute("INSERT INTO account_repair_v1 VALUES(?1,?2,?3)", params![tree, self.id, record])?;
            }
        }
        if unknown(&tx)? || tx.execute("DELETE FROM account_handoff_v1 WHERE program=?1 AND record=?2",
            params![self.program.as_str(), record])? != 1 { return Err(stale()) }
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn pending(c: &Connection, program: CliKind) -> Result<Option<Change>> {
    use rusqlite::OptionalExtension;
    if unknown(c)? { return Err(stale()) }
    if !exists(c, "account_handoff_v1")? { return Ok(None) }
    let row: Option<String> = c.query_row("SELECT record FROM account_handoff_v1 WHERE program=?1",
        [program.as_str()], |r| r.get(0)).optional()?;
    let Some(row) = row else { return Ok(None) };
    let change: Change = serde_json::from_str(&row)?;
    if change.program != program || !change.matches(c, &row)? { return Err(stale()) }
    Ok(Some(change))
}

// L1 closes only the start path. Existing jobs can drain until a
// replacement search has actually run out of eligible sign-ins.
pub(super) fn parent_blocked(c: &Connection, agent: &super::super::StoredAgent, starting: bool) -> Result<bool> {
    let Some(mut parent) = agent.manifest.parent_handle.clone() else { return Ok(false) };
    if !exists(c, "account_handoff_v1")? { return Ok(false) }
    let mut seen = std::collections::HashSet::new();
    let mut stmt = c.prepare("SELECT record FROM account_handoff_v1")?;
    let changes: Vec<Change> = stmt.query_map([], |row| row.get::<_, String>(0))?
        .map(|r| Ok(serde_json::from_str(&r?)?)).collect::<Result<_>>()?;
    if changes.is_empty() { return Ok(false) }
    let tree = &agent.manifest.tree_id;
    loop {
        if !seen.insert(parent.clone()) { return Err(stale()) }
        let owner = match super::super::read_agent(c, tree, &parent) {
            Ok(a) => a,
            Err(DbError::NotFound(_)) => return Ok(false),
            Err(e) => return Err(e),
        };
        for change in &changes {
            let waiting = change.interrupted().any(|(run, _)| &run.tree == tree && run.agent == owner.agent_id)
                && !change.returning(&owner.agent_id).is_some_and(|r| r.done);
            if waiting && (starting || change.progress().is_some_and(|p| p.deadline.is_some())) {
                return Ok(true);
            }
        }
        let Some(next) = owner.manifest.parent_handle else { return Ok(false) };
        parent = next;
    }
}

impl Db {
    pub(crate) fn start_blocked(&self, agent: &super::super::StoredAgent) -> bool {
        if self.account_holds.get().is_none() { return false }
        let c = self.conn.lock().unwrap();
        blocked(&c, agent).unwrap_or(true) || parent_blocked(&c, agent, true).unwrap_or(true)
    }
}

// A descendant stays on its own program. Pin both identities since a
// handle can be reused while the lead is waiting.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Child {
    pub tree: String,
    pub parent: String,
    pub agent: String,
    pub handle: String,
    pub cli: CliKind,
    pub run: Option<(u64, String)>,
    pub stopped: Option<i64>,
    pub released: bool,
}

pub(crate) const WRAP: &str = "Please wrap up your work and jobs now, write a handoff in this conversation, run `oa ack-drain`, and pause work.";

impl Change {
    pub(crate) fn children(&self) -> &[Child] {
        self.progress().map_or(&[], |p| &p.children)
    }

    pub(crate) fn drain_children(&mut self, db: &Db, now: i64,
        terminal: impl Fn(&str, &str) -> Option<(u64, String)>,
    ) -> Result<Vec<olo_armada_proto::InboxItem>> {
        if self.progress().is_some_and(|p| p.deadline.is_some()) { return Ok(vec![]) }
        let mut next = self.clone();
        let progress = next.progress.get_or_insert_default();
        progress.deadline = Some(now.saturating_add(600_000));
        let mut queue = std::collections::VecDeque::new();
        let mut seen = std::collections::HashSet::new();
        let mut trees = BTreeMap::new();
        for (run, _) in self.interrupted() {
            let lead = db.get_agent_by_id(&run.agent)?;
            if lead.manifest.tree_id != run.tree { return Err(stale()) }
            if !trees.contains_key(&run.tree) {
                trees.insert(run.tree.clone(), db.list_stored_agents(Some(&run.tree))?);
            }
            seen.insert(run.agent.clone());
            queue.push_back(lead);
        }
        while let Some(parent) = queue.pop_front() {
            let tree = &parent.manifest.tree_id;
            for child in &trees[tree] {
                let m = &child.manifest;
                if m.parent_handle.as_ref() != Some(&parent.manifest.handle) || !seen.insert(child.agent_id.clone())
                    || m.role.as_deref() == Some(olo_armada_proto::TERMINAL_ROLE) { continue }
                queue.push_back(child.clone());
                let run = terminal(tree, &m.handle);
                if run.is_none() && child.state.is_live() { return Err(stale()) }
                progress.children.push(Child { tree: tree.clone(), parent: parent.agent_id.clone(), agent: child.agent_id.clone(),
                    handle: m.handle.clone(), cli: m.cli, run, stopped: None, released: false });
            }
        }
        let mut messages = Vec::new();
        next.revision = self.revision.checked_add(1).ok_or_else(stale)?;
        self.write_with(db, &next, false, |c| {
            for child in next.children().iter().filter(|ch| ch.run.is_some() && ch.cli != self.program) {
                let agent = super::super::read_agent(c, &child.tree, &child.handle)?;
                if agent.agent_id != child.agent || agent.manifest.cli != child.cli { return Err(stale()) }
                if matches!(child.cli, CliKind::Command) { continue }
                let of = super::super::EntryOf { drain_notice:true, account_notice:Some(format!("account-{}",new_id())), ..Default::default() };
                messages.push(Db::add_entry_in(c, &child.tree, &child.handle, WRAP, &super::super::unknown_sender(), false,
                    olo_armada_proto::InboxKind::Message,None,&of)?);
            }
            Ok(())
        })?;
        *self = next;
        Ok(messages)
    }

    pub(crate) fn expected_reset(&self) -> Option<i64> {
        let progress = self.progress()?;
        let at = progress.wake?;
        progress.waits.values().any(|w| w.due == at && w.expected).then_some(at)
    }

    pub(crate) fn stop_due(&self) -> Option<i64> {
        self.progress().and_then(|p| p.deadline.filter(|_| p.children.iter().any(|child| !child.released && child.stopped.is_none())))
    }

    pub(crate) fn save_children(&mut self, db:&Db, children: Vec<Child>) -> Result<()> {
        let mut next = self.clone();
        next.progress.as_mut().ok_or_else(stale)?.children = children;
        self.save(db,next)
    }
}

impl Db {
    // The run lock serializes a person's Stop and a returning launch.
    // Retire this one invitation without editing the worker's pending write.
    pub(crate) fn decline_return(&self, tree:&str, handle:&str) -> Result<()> {
        if self.account_holds.get().is_none() { return Ok(()) }
        let (source,agent) = {
            let c = self.conn.lock().unwrap();
            let agent = super::super::read_agent(&c,tree,handle)?;
            let Some(change) = pending(&c, agent.manifest.cli)? else { return Ok(()) };
            let Some((run,_)) = change.interrupted().find(|(r,_)| r.agent == agent.agent_id) else { return Ok(()) };
            (change.invitation(run),agent.agent_id)
        };
        caller::release(self, tree, caller::Cause::Parent(&agent), &source)
    }
}

impl Change {
    fn invitation(&self, run: &Run) -> String {
        format!("return-{}-{}",self.id,run.agent)
    }

    pub(crate) fn declined(&self, db:&Db, run:&Run) -> Result<bool> {
        let c = db.conn.lock().unwrap();
        Ok(exists(&c,"account_hold_v1")? && c.prepare("SELECT 1 FROM account_hold_v1 WHERE tree=?1 AND agent=?2 AND source=?3 AND released=1")?
            .exists(params![run.tree,run.agent,self.invitation(run)])?)
    }
}

impl Change {
    pub(crate) fn select_again(&mut self,db:&Db) -> Result<()> {
        let mut next = self.clone();
        let p = next.progress.as_mut().filter(|p| p.installed).ok_or_else(stale)?;
        if !p.attempts.iter().any(|a| a.reason==Reason::Rejected && a.version.id==self.account && a.version.sign_in==self.sign_in) {
            return Err(stale())
        }
        p.requested=None;
        p.installed=false;
        p.switch=None;
        p.publish_retries=0;
        for r in p.returns.values_mut().filter(|r|!r.done) {
            r.spawn=None;
            r.ended=false;
            r.attempts=0;
        }
        self.save(db,next)
    }
}
