//! One caller per managed program. The owner serializes these short
//! admission steps. No run waits for the transcript while inside one.
use super::{Account, Action, Change, Db, Result, Run, Settlement, Start, exists, program_held, unknown, stale, write_tx};
use rusqlite::{Connection, Transaction, params};
use std::collections::BTreeMap;

const ACTIVE: &str = "CREATE INDEX account_hold_active_v1 ON account_hold_v1(tree,agent) WHERE released IS NOT 1";

// Released causes must survive updates, but a launch should read only
// active causes. Reject a different index installed under the same name.
fn check_index(c: &Connection) -> Result<()> {
    if !c.prepare("SELECT 1 FROM sqlite_schema WHERE type='index' AND name='account_hold_active_v1' AND sql=?1")?.exists([ACTIVE])? {
        return Err(stale());
    }
    Ok(())
}

pub(super) fn index_holds(tx: &Transaction<'_>) -> Result<()> {
    if exists(tx, "account_hold_v1")? {
        if !exists(tx, "account_hold_active_v1")? {
            tx.execute_batch(ACTIVE)?;
        }
        check_index(tx)?;
    }
    Ok(())
}

pub(super) fn held(c: &Connection, tree: &str, agent: &str) -> Result<bool> {
    if !exists(c, "account_hold_v1")? {
        return Ok(false);
    }
    check_index(c)?;
    // Without statistics SQLite can prefer the primary key, which
    // includes every cause the project has ever released.
    Ok(c.prepare("SELECT 1 FROM account_hold_v1 INDEXED BY account_hold_active_v1
        WHERE released IS NOT 1 AND tree=?1 AND (agent='' OR agent=?2)")?.exists(params![tree, agent])?)
}

#[derive(Clone, Copy)]
pub(crate) enum Cause<'a> {
    Project,
    Parent(&'a str),
}

/// A project repair affects every program. A parent hold names the
/// descendant and the lead change that raised it. Neither lives in the
/// outgoing program's snapshot.
pub(crate) fn hold(db: &Db, tree: &str, cause: Cause<'_>, source: &str) -> Result<()> {
    set_hold(db, tree, cause, source, true)
}

/// Release this cause throughout its project. For a parent, the named
/// descendant need not have registered yet. A later change gets a new source.
pub(crate) fn release(db: &Db, tree: &str, cause: Cause<'_>, source: &str) -> Result<()> {
    set_hold(db, tree, cause, source, false)
}

fn set_hold(db: &Db, tree: &str, cause: Cause<'_>, source: &str, raised: bool) -> Result<()> {
    if tree.is_empty() || source.is_empty() {
        return Err(stale());
    }
    let agent = match cause {
        Cause::Project => "",
        Cause::Parent(agent) if !agent.is_empty() => agent,
        _ => return Err(stale()),
    };
    let c = db.conn.lock().unwrap();
    let tx = write_tx(&c)?;
    if unknown(&tx)? {
        return Err(stale());
    }
    tx.execute_batch("CREATE TABLE IF NOT EXISTS account_hold_v1 (
        tree TEXT NOT NULL, agent TEXT NOT NULL, source TEXT NOT NULL, released INTEGER NOT NULL CHECK(released IN (0,1)),
        PRIMARY KEY(tree,agent,source)
    ) WITHOUT ROWID")?;
    index_holds(&tx)?;
    if raised {
        // A project repair has one row. For a parent, any released
        // descendant closes the same source to late registrations.
        tx.execute("INSERT INTO account_hold_v1
            SELECT ?1,?2,?3,0 WHERE ?2='' OR NOT EXISTS (
                SELECT 1 FROM account_hold_v1 WHERE tree=?1 AND source=?3 AND agent<>'' AND released=1
            ) ON CONFLICT DO NOTHING", params![tree, agent, source])?;
    } else {
        // Record a release even if it arrives before the first hold.
        tx.execute("INSERT INTO account_hold_v1 VALUES(?1,?2,?3,1)
            ON CONFLICT DO UPDATE SET released=1", params![tree, agent, source])?;
        if !agent.is_empty() {
            tx.execute("UPDATE account_hold_v1 SET released=1
                WHERE tree=?1 AND source=?2 AND agent<>'' AND released=0", params![tree, source])?;
        }
    }
    tx.commit()?;
    let _ = db.account_holds.set(());
    Ok(())
}

pub(crate) struct Admission<'a> {
    db: &'a Db,
    owner: Account<'a>,
    starting: BTreeMap<String, Start>,
    pending: Option<Box<Settlement>>,
}

impl<'a> Admission<'a> {
    pub fn new(db: &'a Db, owner: Account<'a>) -> Self {
        Self { db, owner, starting: BTreeMap::new(), pending: None }
    }

    /// The managed worker has accounted for all starts and has no
    /// handoff to adopt. An older project hold can still need an index.
    pub fn recover_idle(db: &'a Db, owner: Account<'a>) -> Result<Self> {
        let c = db.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        if program_held(&tx, owner.program)? {
            return Err(stale());
        }
        index_holds(&tx)?;
        if exists(&tx, "account_hold_v1")? {
            let _ = db.account_holds.set(());
        }
        tx.commit()?;
        Ok(Self::new(db, owner))
    }

    pub fn recover(db: &'a Db, owner: Account<'a>, source: Change, starting: Vec<Start>, live: &[Run]) -> Result<(Self, Change)> {
        let mut caller = Self::new(db, owner);
        for start in starting {
            if caller.starting.insert(start.agent.clone(), start).is_some() {
                return Err(stale());
            }
        }
        let change = source.take_over(db, owner, live, &caller.reservations())?;
        Ok((caller, change))
    }

    /// None means the spawn definitely failed. Leave an uncertain
    /// start reserved until the caller can account for it.
    pub fn settle(&mut self, change: &mut Change, start: &Start, launched: Option<Run>) -> Result<bool> {
        if !self.contains(start) {
            return Ok(false);
        }
        if change.program != self.owner.program || change.account != self.owner.id
            || change.generation != self.owner.generation || change.sign_in != self.owner.sign_in {
            return Err(stale());
        }
        if let Some(write) = &self.pending {
            if write.start != *start || write.launched != launched {
                return Err(stale());
            }
        } else {
            let Some(write) = change.settlement(start, launched)? else { return Ok(false) };
            self.pending = Some(Box::new(write));
        }
        self.pending.as_ref().unwrap().persist(self.db)?;
        *change = self.pending.take().unwrap().after;
        self.starting.remove(&start.agent);
        Ok(true)
    }

    pub fn check_source(&self, change: &Change) -> Result<()> {
        let c = self.db.conn.lock().unwrap();
        if unknown(&c)? || !change.matches(&c, &serde_json::to_string(change)?)? {
            return Err(stale());
        }
        Ok(())
    }

    pub fn manual(&self, change: &mut Change, run: &Run) -> Result<()> {
        if self.pending.is_some() {
            return Err(stale());
        }
        change.manual_stop(self.db, run)
    }

    pub fn contains(&self, start: &Start) -> bool {
        self.starting.get(&start.agent) == Some(start)
    }

    pub fn transfer(&self) -> Option<Vec<Start>> {
        self.pending.is_none().then(|| self.reservations())
    }

    pub fn finish(&mut self, start: &Start) -> bool {
        if !self.contains(start) {
            return false;
        }
        self.starting.remove(&start.agent);
        true
    }

    pub fn save_limit(&self, intent: &mut Option<Change>, live: &BTreeMap<String, Run>, now: i64, action: Action) -> Result<Change> {
        if intent.is_none() {
            *intent = Some(Change::prepare(self.owner, live.values().cloned().collect(), self.reservations(), now, action)?);
            intent.as_mut().unwrap().carry(self.db)?;
        }
        intent.as_ref().unwrap().persist(self.db)?;
        Ok(intent.take().unwrap())
    }

    pub fn reserve(&mut self, tree: &str, start: Start) -> Result<bool> {
        // Keep the same connection guard through registration. A
        // hold racing this request must land before or after admission.
        let c = self.db.conn.lock().unwrap();
        if tree != start.tree || tree.is_empty() || start.spawn == 0 || start.agent.is_empty() || (program_held(&c, self.owner.program)?
            && !super::change::pending(&c, self.owner.program)?.is_some_and(|p| p.generation == self.owner.generation
                && p.account == self.owner.id && p.sign_in == self.owner.sign_in && p.permits(&start.agent)))
            || self.starting.contains_key(&start.agent)
            || held(&c, tree, &start.agent)?
        {
            return Ok(false);
        }
        self.starting.insert(start.agent.clone(), start);
        Ok(true)
    }

    // Copy the roster only at a pause or update. A launch looks up
    // one stable agent ID regardless of how many others are starting.
    pub fn reservations(&self) -> Vec<Start> {
        self.starting.values().cloned().collect()
    }

    pub fn adopt(&self, live: &[Run]) -> Result<Change> {
        Change::adopt(self.db, self.owner, live, &self.reservations())
    }

    pub fn pause(&self, live: Vec<Run>, now: i64, why: Action) -> Result<Change> {
        Change::begin(self.db, self.owner, live, self.reservations(), now, why)
    }
}
