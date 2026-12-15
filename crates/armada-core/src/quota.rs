//! Account Pool reads what the program reports. One worker supplies the
//! current sign-in, the buckets in use across projects and its clock.
//! This module makes no requests and never acts on a conversation.
use super::{Db, DbError, write_tx};
use olo_armada_proto::CliKind;
use rusqlite::{OptionalExtension as _, params};
use serde::{Deserialize, Serialize};

#[path = "quota/reader.rs"]
pub(crate) mod reader;
#[cfg(test)]
#[path = "quota/tests.rs"]
mod tests;

#[derive(Clone, Copy)]
pub(crate) struct Account<'a> {
    pub program: CliKind,
    pub id: &'a str,
    pub generation: u64,
    // Advances on a new sign-in, stays put across credential renewals.
    pub sign_in: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Clock {
    pub now: i64,
    // The caller sets the freshness boundary for this decision, in Unix ms.
    pub since: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Source {
    Rollout,
    Footer,
    Status,
    Transcript,
    StopFailure,
    Screen,
    Native,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Period {
    FiveHours,
    Week,
    Model,
    Account,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Sample {
    // A native check covers the account. Older records have no run number.
    #[serde(default)]
    pub spawn: u64,
    pub bucket: String,
    pub period: Period,
    pub source: Source,
    pub remaining: f64,
    pub observed: i64,
    pub reset: Option<i64>,
}

impl Sample {
    fn fresh(&self, clock: Clock) -> bool {
        (clock.since..=clock.now).contains(&self.observed) && self.reset.is_none_or(|at| at > clock.now) && (0.0..=100.0).contains(&self.remaining)
    }

    fn agrees(&self, other: &Self) -> bool {
        // A whole number in a footer cannot contradict a more precise
        // reading inside the interval that could have produced it.
        let rounded = self.source == Source::Footer || other.source == Source::Footer;
        (self.remaining - other.remaining).abs() <= if rounded { 0.5 } else { 1e-12 } && !matches!((self.reset, other.reset), (Some(a), Some(b)) if a != b)
    }

    pub(crate) fn repeats(&self, old: &Self) -> bool {
        if self.source == Source::Native || self.remaining != old.remaining {
            return false;
        }
        // A redraw of agy's countdown gives the same time left. Adding
        // it to each redraw's timestamp would keep moving the reset.
        self.reset == old.reset || (self.period == Period::Model && matches!((self.reset, old.reset), (Some(a), Some(b)) if a.checked_sub(self.observed) == b.checked_sub(old.observed)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Action {
    None,
    Pause,
    Stop,
}

#[derive(Clone, Debug)]
pub(crate) struct Decision {
    /// A committed change in any window, including a non-limiting one.
    pub changed: bool,
    pub action: Action,
    /// None means quota unavailable. The display rounds only after this choice.
    pub lowest: Option<Sample>,
    pub conflicts: Vec<Sample>,
    pub recheck: bool,
    pub expires: Option<i64>,
    pub resets: Option<i64>,
    pub near: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    // At most one sample per run and source. Keep the last one after expiry to
    // reject a replay and to show when this account was last measured.
    samples: Vec<Sample>,
    asked: bool,
}

impl Window {
    fn record(&mut self, next: Sample) {
        if let Some(old) = self.samples.iter_mut().find(|s| s.source == next.source && s.spawn == next.spawn) {
            if old.observed > next.observed || (old.observed == next.observed && old.remaining <= next.remaining) || next.repeats(old) {
                return;
            }
            *old = next;
        } else {
            self.samples.push(next);
        }
    }

    fn assess(&mut self, mut clock: Clock, result: &mut Decision) {
        let age = clock.now.saturating_sub(clock.since);
        // An elapsed reset also retires readings of this window that
        // carried no reset, such as a footer drawn just before it.
        for s in &self.samples {
            if s.source != Source::Status
                && let Some(at) = s.reset.filter(|&at| at <= clock.now)
            {
                clock.since = clock.since.max(at);
            }
        }
        let mut fresh: Vec<_> = self.samples.iter().filter(|s| s.fresh(clock)).collect();
        // A completed native check settles the observations that led to
        // it. They stay superseded even after that check's reset.
        if let Some(at) = self.samples.iter().find(|s| s.source == Source::Native).map(|s| s.observed) {
            fresh.retain(|s| s.source == Source::Native || s.observed > at);
        }
        // A tool in the run can pose as the status command. Its report
        // can prompt a check but cannot start or prevent a pause.
        for sample in &fresh {
            let at = sample.observed.saturating_add(age).saturating_add(1);
            result.expires = Some(result.expires.map_or(at, |old| old.min(at)));
            result.near |= sample.source != Source::Status && sample.remaining <= 5.5;
        }
        let status = fresh.iter().copied().filter(|s| s.source == Source::Status).min_by(|a,b| a.remaining.total_cmp(&b.remaining));
        fresh.retain(|s| s.source != Source::Status);
        // Prefer the precise measurement over its rounded display.
        let measured = fresh.iter().copied().min_by(|a, b| {
            (a.source == Source::Footer).cmp(&(b.source == Source::Footer))
                .then_with(|| a.remaining.total_cmp(&b.remaining))
                .then_with(|| b.observed.cmp(&a.observed))
        });
        let Some(best) = measured.or(status) else {
            self.asked = false;
            return;
        };
        if result.lowest.as_ref().is_none_or(|s| s.remaining > best.remaining) {
            result.lowest = Some(best.clone());
        }
        let conflict = fresh.iter().any(|s| !s.agrees(best));
        if conflict {
            result.conflicts.extend(fresh.iter().copied().cloned());
        }
        let mut check = conflict || status.is_some_and(|s| measured.map_or(s.remaining <= 5.0, |known| !s.agrees(known)));
        for sample in &fresh {
            let left = sample.remaining;
            let upper = if sample.source == Source::Footer { left + 0.5 } else { left };
            if upper <= 1.0 {
                result.action = Action::Stop;
            } else if upper <= 5.0 && !conflict {
                result.action = result.action.max(Action::Pause);
            }
            check |= sample.source == Source::Footer && (left == 1.0 || left == 5.0) && best.source == Source::Footer;
        }
        result.recheck |= check && !self.asked;
        self.asked = check;
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    generation: u64,
    sign_in: u64,
    windows: Vec<Window>,
}

impl Account<'_> {
    /// Call on managed input, a model change or a wake. Reading and
    /// claiming a recheck share one transaction across all projects.
    pub fn observe(&self, db: &Db, clock: Clock, required: &[&str], incoming: Vec<Sample>, paused: bool) -> Result<Decision, DbError> {
        self.measure(db, clock, required, incoming, paused, None)
    }

    pub fn measure(&self, db: &Db, clock: Clock, required: &[&str], incoming: Vec<Sample>, paused: bool, active: Option<&[u64]>) -> Result<Decision, DbError> {
        let mut result = Decision::new(paused);
        if !matches!(self.program, CliKind::Codex | CliKind::Claude | CliKind::Antigravity)
            || self.id.len() != 16
            || !self.id.bytes().all(|b| b.is_ascii_hexdigit())
            || self.generation == 0
            || self.sign_in == 0
        {
            return Err(DbError::NotFound("managed account".into()));
        }
        let c = db.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        // The general schema never creates this table on an ordinary host.
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS account_quota_v1 (
            program TEXT NOT NULL, account TEXT NOT NULL, record TEXT NOT NULL,
            PRIMARY KEY(program,account)
        ) WITHOUT ROWID",
        )?;
        let key = (self.program.as_str(), self.id);
        let old: Option<String> = tx.query_row("SELECT record FROM account_quota_v1 WHERE program=?1 AND account=?2", key, |row| row.get(0)).optional()?;
        let mut saved = Saved { generation: self.generation, sign_in: self.sign_in, windows: Vec::new() };
        if let Some(json) = &old {
            let prior: Saved = serde_json::from_str(json)?;
            match (prior.generation, prior.sign_in).cmp(&(self.generation, self.sign_in)) {
                std::cmp::Ordering::Greater => return Err(DbError::NotFound("managed account".into())),
                std::cmp::Ordering::Equal => saved = prior,
                std::cmp::Ordering::Less => {}
            }
        }
        let windows = &mut saved.windows;
        // A run that ended cannot outvote its successor. Retain its
        // numbers for Last session until this account runs again.
        let relevant = |s: &Sample| s.spawn == 0 || active.is_none_or(|ids| ids.contains(&s.spawn));
        if active.is_some() {
            for window in windows.iter_mut() {
                window.samples.retain(relevant);
            }
            windows.retain(|w| !w.samples.is_empty());
        }
        for mut sample in incoming {
            // The native program can still report a limit at its expected
            // reset. Keep that fresh measurement, never the elapsed wake.
            if sample.source == Source::Native && sample.remaining <= 5.0
                && sample.reset.is_some_and(|at| at <= sample.observed) {
                sample.reset = None;
            }
            if !relevant(&sample) || !sample.fresh(clock) || !required.contains(&sample.bucket.as_str()) {
                continue;
            }
            let window = windows.iter_mut().find(|w| w.samples.first().is_some_and(|s| s.bucket == sample.bucket && s.period == sample.period));
            if let Some(window) = window {
                window.record(sample);
            } else {
                windows.push(Window { samples: vec![sample], asked: false });
            }
        }
        for window in windows {
            if window.samples.first().is_some_and(|s| required.contains(&s.bucket.as_str())) {
                // Expiry hides the number but the reset still merits
                // one wake, even if it is several days away.
                for at in window.samples.iter().filter_map(|s| s.reset).filter(|&at| at > clock.now) {
                    result.resets = Some(result.resets.map_or(at, |previous| previous.min(at)));
                }
                window.assess(clock, &mut result);
            }
        }
        let json = serde_json::to_string(&saved)?;
        let changed = old.as_ref() != Some(&json);
        if changed {
            tx.execute("INSERT OR REPLACE INTO account_quota_v1(program,account,record) VALUES(?1,?2,?3)", params![key.0, key.1, json])?;
        }
        tx.commit()?;
        result.changed = changed;
        Ok(result)
    }
}

impl Decision {
    fn new(paused: bool) -> Self {
        Self { changed: false, expires: None, resets: None, near: false, action: if paused { Action::Pause } else { Action::None }, lowest: None, conflicts: Vec::new(), recheck: false }
    }
}

// The Providers row is a read. Opening it must neither create a quota
// table nor consume the one check allowed for a disagreement.
#[derive(Debug, PartialEq)]
pub(crate) enum Display {
    Unavailable,
    LastSession(Sample),
    Current(Sample),
    Conflict(Vec<Sample>),
}

pub(crate) struct Readings {
    pub display: Display,
    pub windows: Vec<Sample>,
    pub candidates: Vec<Sample>,
}

impl Account<'_> {
    #[cfg(test)]
    pub fn display(&self, db: &Db, clock: Clock, active: Option<&[&str]>) -> Result<Display, DbError> {
        Ok(self.readings(db, clock, active, &[])?.display)
    }

    pub fn readings(&self, db: &Db, clock: Clock, active: Option<&[&str]>, required: &[&str]) -> Result<Readings, DbError> {
        let mut view = Readings { display: Display::Unavailable, windows: vec![], candidates: vec![] };
        let Some(mut saved) = self.saved_readings(db)? else { return Ok(view) };
        let mut samples = Vec::new();
        let Some(ids) = active else {
            view.candidates = saved.candidates(clock, |bucket| required.contains(&bucket));
            for window in saved.windows {
                let last = window.samples.into_iter()
                    .filter(|s| s.observed <= clock.now && s.reset.is_none_or(|t| t > clock.now))
                    .max_by(latest);
                samples.extend(last);
            }
            let last = samples.iter().cloned().max_by(latest);
            view.display = last.map_or(Display::Unavailable, Display::LastSession);
            view.windows = samples;
            return Ok(view);
        };
        if saved.generation != self.generation { return Ok(view) }
        let mut conflicts = Vec::new();
        for mut window in saved.windows {
            if window.samples.first().is_some_and(|s| ids.contains(&s.bucket.as_str())) {
                let mut result = Decision::new(false);
                window.assess(clock, &mut result);
                if result.conflicts.is_empty() {
                    samples.extend(result.lowest);
                } else {
                    samples.extend(result.conflicts.iter().cloned());
                    conflicts.extend(result.conflicts);
                }
            }
        }
        let reading = if conflicts.is_empty() {
            samples.iter().min_by(|a,b| a.remaining.total_cmp(&b.remaining)).cloned()
                .map_or(Display::Unavailable, Display::Current)
        } else {
            Display::Conflict(conflicts)
        };
        Ok(Readings { display: reading, windows: samples, ..view })
    }

    fn saved_readings(&self, db: &Db) -> Result<Option<Saved>, DbError> {
        let c = db.conn.lock().unwrap();
        if !c.table_exists(None, "account_quota_v1")? { return Ok(None) }
        let json: Option<String> = c.query_row("SELECT record FROM account_quota_v1 WHERE program=?1 AND account=?2",
            (self.program.as_str(), self.id), |row| row.get(0)).optional()?;
        drop(c);
        let Some(json) = json else { return Ok(None) };
        let saved: Saved = serde_json::from_str(&json)?;
        Ok((saved.sign_in == self.sign_in && saved.generation <= self.generation).then_some(saved))
    }
}

fn latest(a: &Sample, b: &Sample) -> std::cmp::Ordering {
    a.observed.cmp(&b.observed).then_with(|| b.remaining.total_cmp(&a.remaining))
}

impl Account<'_> {
    // Older generations of the same sign-in may supply a recent reading.
    // A new sign-in must never inherit the previous one's limits.
    pub(crate) fn candidate(&self, db: &Db, clock: Clock, buckets: &[String]) -> Result<Vec<Sample>, DbError> {
        let Some(mut saved) = self.saved_readings(db)? else { return Ok(vec![]) };
        Ok(saved.candidates(clock, |bucket| buckets.iter().any(|b| b == bucket)))
    }
}

impl Saved {
    fn candidates(&mut self, clock: Clock, required: impl Fn(&str) -> bool) -> Vec<Sample> {
        let mut samples = Vec::new();
        for window in &mut self.windows {
            if !window.samples.first().is_some_and(|s| required(&s.bucket)) { continue }
            let mut decision = Decision::new(false);
            window.assess(clock, &mut decision);
            if let Some(best) = decision.lowest.filter(|s| s.source != Source::Status) {
                if decision.conflicts.is_empty() {
                    samples.push(best);
                } else {
                    samples.extend(decision.conflicts.into_iter().filter(|s| s.remaining <= 5.));
                }
            }
        }
        samples
    }
}
