//! Owner-only SQLite (WAL) durable store for Olo Agent Armada.
//!
//! Stores project-owned trees, agent manifests & live states, monotonic event
//! log, role-bound watch cursors, per-agent durable inboxes (with pinned items),
//! status boards, daemon jobs, resource slots, per-user view profiles, offline
//! notification queues, audit records, Token Pool accounts, and remote screens.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use olo_armada_proto::activity::{act, activity_of};
use olo_armada_proto::{
    AgentManifest, AgentState, AgentView, ArmadaEvent, BoardEntry, BoardSection, DeliveryRoad, EventKind, InboxItem, InboxKind, JobRecord, KeptBecause, MessageEnvelope, QueuedNotification,
    RemoteScreenInfo, ResourceStats, SessionLineage, SlotInfo, TreeManifest, TreeSummary, UsageStats, UserIdentity, UserProfile, VaultItemSummary, WaitState, new_id, now_ms,
};
use olo_sync::Mutex;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use zeroize::Zeroizing;

#[path = "quota.rs"]
#[cfg_attr(not(test), expect(dead_code, reason = "Only fixtures select a managed run until Account Pool is available."))]
pub(crate) mod quota;

#[path = "handoff.rs"]
#[cfg_attr(not(test), expect(dead_code, reason = "Only private fixtures request an Account Pool handoff."))]
pub(crate) mod handoff;

use crate::vault::{KEY_FILE, VaultCrypto};
use crate::vault_store::{MoveReceipt, VaultError, snapshot_of};

/// How long a write waits for another connection's write to end (SQLite's busy timeout)
/// before it is refused, [`DbError::Busy`]: a bound the daemon keeps.
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sql(#[source] rusqlite::Error),
    /// Another connection held the database's write lock longer than [`BUSY_WAIT`]
    /// (SQLite's `SQLITE_BUSY`): nothing was changed, and asking again will do. Refused as
    /// `busy` ([`DbError::refusal`]).
    #[error("Olo Agent Armada’s state on this host was held by another program for over {} s, and nothing was changed: try again", BUSY_WAIT.as_secs())]
    Busy,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("already there: {0}")]
    Exists(String),
    #[error("The project changed. Export the manifest again before editing it.")]
    ProjectChanged,
    #[error("Change the harness of {tree}/{handle} with `oa agent harness {tree} {handle} --cli {cli}` or Change Harness or Model… in the app")]
    HarnessChange { tree: String, handle: String, cli: &'static str },
}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy) => DbError::Busy,
            _ => DbError::Sql(e),
        }
    }
}

impl DbError {
    /// This error as a request's refusal, its code and its words: `busy` where another
    /// connection held the write lock too long ([`DbError::Busy`]: asking again will do),
    /// else `db_error`. (No app nor `oa`, of this build or before, reads `db_error` apart
    /// from any other code: each says the words, `oa` ending 1. An older one says `busy`
    /// as it says `db_error`.)
    pub fn refusal(&self) -> (String, String) {
        let code = match self {
            Self::Busy => "busy",
            Self::HarnessChange { .. } => "use_harness_change",
            _ => "db_error",
        };
        (code.to_owned(), self.to_string())
    }
}

pub(super) fn check_harness_change(previous: &AgentManifest, new: &AgentManifest) -> Result<(), DbError> {
    if previous.cli == new.cli {
        return Ok(());
    }
    Err(DbError::HarnessChange { tree: new.tree_id.clone(), handle: new.handle.clone(), cli: new.cli.as_str() })
}

/// A job archived, and one not, as the jobs' indexes and their queries say it (the same
/// words, or SQLite uses neither index).
const JOB_ARCHIVED: &str = "json_extract(record_json, '$.archived_at') IS NOT NULL";
const JOB_NOT_ARCHIVED: &str = "json_extract(record_json, '$.archived_at') IS NULL";

/// The one way a transaction of the crate begins (`every_transaction_begins_through_write_tx`
/// reads the source for it): IMMEDIATE, the write lock taken as it begins, waited for up to
/// [`BUSY_WAIT`] where another connection holds it. Begun DEFERRED, as rusqlite's
/// `transaction()` begins one, a transaction that read and then wrote was refused at its
/// first write whenever another connection was writing, or had committed since its read
/// (`SQLITE_BUSY`, `SQLITE_BUSY_SNAPSHOT`): SQLite never waits to make a read a write, and
/// the busy timeout doesn't apply. (The old tree of terminals stayed "terminals" so.)
/// Nothing but the database's own work is done inside one: no file, no process, no event
/// told.
pub(crate) fn write_tx(c: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(c, TransactionBehavior::Immediate)
}

/// Look, lock, look again: what `look` reads with no lock decides only whether the write
/// lock is taken ([`write_tx`]); where it is, `look` reads again under it, and what that
/// finds is what is done, whatever another connection wrote between. None where either
/// finds nothing to do: a read never waits on the write lock, nor holds it. (The
/// transaction, where one was begun, is rolled back as it is dropped.)
fn look_lock_look<T>(c: &Connection, look: impl Fn(&Connection) -> Result<Option<T>, DbError>) -> Result<Option<(Transaction<'_>, T)>, DbError> {
    if look(c)?.is_none() {
        return Ok(None);
    }
    let tx = write_tx(c)?;
    Ok(look(&tx)?.map(|found| (tx, found)))
}

/// What [`Db::settle_old_terminals`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OldTerminals {
    /// There was none as the app made it, or it is a project of its own already.
    None,
    /// It held terminals (or what a person keeps), and is named "Terminals" now.
    Named,
    /// It held nothing and is gone: its record and `cursors` cursors; the events and queued
    /// notices it had are left where they are, for retention to take.
    Gone { cursors: usize, events_left: i64, notices_left: i64 },
}

/// How archiving jobs went ([`Db::archive_jobs`]): each job as it is after and whether it
/// changed, or the first that can't be (its id, and its record where there is one).
pub type Archiving = Result<Vec<(JobRecord, bool)>, (String, Option<JobRecord>)>;

pub struct Db {
    path: PathBuf,
    conn: Mutex<Connection>,
    /// The time the last agent was saved at: each save's is later than the last (two in one
    /// millisecond had one time, and which was newer couldn't be told).
    last_saved: std::sync::atomic::AtomicI64,
    account_holds: std::sync::OnceLock<()>,
    /// Where an older database's one reading for Activity stands ([`Db::fill_activity_step`]):
    /// the first event it read, the next to read, and the last there was as its columns were
    /// made. All 0 where there is none to read (a new database, or one read whole).
    fill_first: std::sync::atomic::AtomicI64,
    fill_next: std::sync::atomic::AtomicI64,
    fill_end: std::sync::atomic::AtomicI64,
    /// Told of every event appended (its tree and agent) once it is written and the
    /// database's lock let go: the waits and watches it may be news to are woken by it,
    /// whatever road made it (an agent's look, a job, a pin's change). ARMADA-HOST-5: a job's
    /// end and a pin's change, appended where `emit` wasn't, woke no `oa watch`.
    appended: std::sync::OnceLock<Appended>,
    /// In a test, this database counted open till its connection has closed (the last field:
    /// dropped after `conn`). [`open_dbs`].
    #[cfg(test)]
    open: open_dbs::Open,
}

/// The databases open in a test's process, each till its connection has closed: what a test
/// that opens a state again after an engine on it ends waits for (`engine::tests::ended`).
/// An engine's last hold is often let go on a thread of its own, which then closes its
/// database: a test that opened the next engine on the same file as that close ran stopped
/// the whole process, every database in it waiting for good. SQLite 3.51.1 takes its two
/// locks of a file in two orders: its last connection's close holds the file's lock and asks
/// the process's (`unixLock`, by `unixIsSharingShmNode`), and an open of the same file holds
/// the process's and asks the file's (`findReusableFd`). 1 run of the core's suite in 18
/// beside another, 2026-12-09. The daemon opens its database once, so only tests meet it.
#[cfg(test)]
pub(crate) mod open_dbs {
    use std::collections::HashSet;
    use std::sync::Mutex;

    static OPEN: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

    /// One database's place in [`OPEN`], let go as it drops.
    pub(crate) struct Open(pub(crate) u64);

    impl Open {
        pub(super) fn new() -> Open {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            OPEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(id);
            Open(id)
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            if let Some(open) = OPEN.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                open.remove(&self.0);
            }
        }
    }

    /// Whether database `id` ([`super::Db::open_id`]) has yet to close its connection.
    pub(crate) fn is_open(id: u64) -> bool {
        OPEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|open| open.contains(&id))
    }
}

/// What is told of every event appended ([`Db::on_appended`]): its tree and its agent.
type Appended = Box<dyn Fn(&str, Option<&str>) + Send + Sync>;
/// `daemon_meta`'s key, before a handle, that says the account's Activity marks were
/// carried over to that person of this computer ([`Db::carry_marks`]).
const MARKS_CARRIED: &str = "activity_marks_carried:";

/// Where agent `handle` of `tree_id` keeps its asks for the person with a pin
/// (`daemon_meta`): the times of its latest, on the engine's clock, apart from its pins, so
/// that a pin removed and set again doesn't begin its count again (`pin_asks_often`). They
/// go with the agent ([`forget_agent`]).
pub(crate) fn pin_asks_key(tree_id: &str, handle: &str) -> String {
    format!("pin-asks/{tree_id}/{handle}")
}

/// `daemon_meta`'s keys for an older database's reading for Activity ([`Db::fill_activity_step`]):
/// a database whose `FILL_NEXT` is there is not yet read whole, never listed as if it were.
const FILL_FIRST: &str = "activity_fill_first";
const FILL_NEXT: &str = "activity_fill_next";
const FILL_END: &str = "activity_fill_end";

/// Events read for Activity in one of the reading's steps ([`Db::fill_activity_step`]): one
/// transaction, the database's lock held for it alone.
pub const FILL_BATCH: u64 = 2_000;

/// A pin's run as its newest event leaves it: whether that is a change (else the pin made or
/// removed, which a change after begins a run again), the run's count so far, where it
/// began, and who made its changes alone from where (none where that event's were more
/// than one's).
#[derive(Clone, Debug)]
struct RunStands {
    change: bool,
    n: i64,
    from: i64,
    by: Option<String>,
    by_from: i64,
}

/// What [`RunStands`] is read from, by [`run_stands`].
const RUN_STANDS: &str = "act, COALESCE(act_n, 0), COALESCE(act_from, seq), act_by, COALESCE(act_by_from, seq)";

fn run_stands(r: &rusqlite::Row<'_>) -> rusqlite::Result<RunStands> {
    Ok(RunStands { change: r.get::<_, String>(0)? == act::PIN_CHANGED, n: r.get(1)?, from: r.get(2)?, by: r.get(3)?, by_from: r.get(4)? })
}

/// A pin change of `handle` (or the person its `payload` names) with `payload`, after the run
/// it follows stands as `before`: the run as it leaves it (`from` and `by_from` none where
/// they begin with it).
struct RunAfter {
    n: i64,
    from: Option<i64>,
    by: Option<String>,
    by_from: Option<i64>,
}

fn run_after(before: Option<&RunStands>, handle: Option<&str>, payload: &serde_json::Value) -> RunAfter {
    let count = payload.get("count").and_then(|v| v.as_i64()).unwrap_or(1).max(1);
    let me = handle.or_else(|| payload.get("by_person").and_then(|v| v.as_str())).filter(|w| !w.is_empty());
    let alone = payload.get("by_others_too").and_then(|v| v.as_bool()) != Some(true);
    let by = me.filter(|_| alone).map(str::to_owned);
    match before.filter(|b| b.change) {
        Some(b) => {
            let by_from = (by.is_some() && b.by == by).then_some(b.by_from);
            RunAfter { n: b.n + count, from: Some(b.from), by, by_from }
        }
        None => RunAfter { n: count, from: None, by, by_from: None },
    }
}

/// What a reading for Activity carries from one step to the next: each pin's run as it stands
/// ([`RunStands`]; read from the database where a step finds a pin it hasn't, as in a reading
/// a later start goes on with), and the terminals, whose ends are no one's failure.
#[derive(Default)]
pub struct FillState {
    runs: HashMap<(String, String), RunStands>,
    terminals: Option<HashSet<(String, String)>>,
}

/// Persisted encrypted Passwords Vault item row (metadata + XChaCha20-Poly1305 ciphertext).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct StoredVaultItem {
    pub summary: VaultItemSummary,
    pub sealed_fields: Vec<u8>,
    /// The agent that added it, by its id (none: a person, or a daemon from before this
    /// was kept): it may remove it, as a person may.
    pub created_by_agent: Option<String>,
}

/// Persisted full agent row (manifest + live state + lineage + telemetry).
#[derive(Clone, Debug)]
pub struct StoredAgent {
    pub agent_id: String,
    pub manifest: AgentManifest,
    pub state: AgentState,
    pub wait_state: WaitState,
    pub status_note: Option<String>,
    pub lineage: SessionLineage,
    pub usage: UsageStats,
    pub resources: ResourceStats,
    pub last_message: Option<String>,
    pub updated_at: i64,
    /// What auto mode's check refused it this turn, kept over a daemon's update (its own
    /// column: a build before reads the columns it names, and doesn't know this one).
    /// Written by [`Db::change_refused`] alone: a whole record saved back from a read
    /// made before a refusal came (a look's) would lose it, or bring one cleared back.
    pub refused: Option<olo_armada_proto::AutoModeRefused>,
    pub codex_wait_menu_dismissals: u64,
    pub codex_rate_limit_keeps: u64,
}

impl Db {
    /// Open or create the SQLite WAL database with strict owner-only permissions (`0700`/`0600`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
        let conn = Connection::open(&path)?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(BUSY_WAIT)?;
        init_schema(&conn)?;
        // (Where another connection held the write lock past BUSY_WAIT: said in the log, and
        // the start goes on. The next start forgets them, and a name marked so is forgotten
        // as it is used again, `put_agent`: nothing of the old one's is taken up meanwhile.)
        if let Err(e) = forget_marked_pruned(&conn) {
            tracing::warn!(error = %e, "agents a build from before marked pruned weren't forgotten now: the next start forgets them");
        }
        // (From the latest time already saved: a clock set back before the daemon started
        // again gave its first saves times older than what an app was showing.)
        let last_saved: i64 = conn.query_row("SELECT COALESCE(MAX(updated_at), 0) FROM agents", [], |r| r.get(0))?;
        let meta = |key: &str| -> rusqlite::Result<i64> {
            Ok(conn.query_row("SELECT value FROM daemon_meta WHERE key = ?1", params![key], |r| r.get::<_, String>(0)).optional()?.and_then(|v| v.parse().ok()).unwrap_or(0))
        };
        let (fill_first, fill_next, fill_end) = (meta(FILL_FIRST)?, meta(FILL_NEXT)?, meta(FILL_END)?);
        // A project can include programs with no account worker. See
        // existing and newer journals before the first inbox or job.
        let account_holds = std::sync::OnceLock::new();
        if conn.prepare("SELECT 1 FROM sqlite_schema WHERE name GLOB 'account_handoff_v*' OR name GLOB 'account_hold_v*' OR name GLOB 'account_repair_v*'")?.exists([])? {
            let _ = account_holds.set(());
        }
        let at = std::sync::atomic::AtomicI64::new;
        Ok(Self {
            path,
            conn: Mutex::new(conn),
            last_saved: at(last_saved),
            account_holds,
            fill_first: at(fill_first),
            fill_next: at(fill_next),
            fill_end: at(fill_end),
            appended: std::sync::OnceLock::new(),
            #[cfg(test)]
            open: open_dbs::Open::new(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its place among the databases open in a test's process ([`open_dbs`]).
    #[cfg(test)]
    pub(crate) fn open_id(&self) -> u64 {
        self.open.0
    }

    // ---- Daemon metadata ----

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, DbError> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT value FROM daemon_meta WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
    }

    /// The account's Activity marks (`account`'s) carried over to `handle`, a person of
    /// this computer, the first time their app is used: once, kept in `daemon_meta`, and
    /// only where `handle` has none of its own (a person who came through SSH by that name
    /// has; theirs are kept as they are). Whether any were.
    pub fn carry_marks(&self, account: &str, handle: &str) -> Result<bool, DbError> {
        let key = format!("{MARKS_CARRIED}{handle}");
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        // (Not carried yet: whether `handle` has marks of their own.)
        let look = |c: &Connection| -> Result<Option<bool>, DbError> {
            if c.query_row("SELECT 1 FROM daemon_meta WHERE key = ?1", params![key], |_| Ok(())).optional()?.is_some() {
                return Ok(None);
            }
            Ok(Some(c.query_row("SELECT 1 FROM activity_marks WHERE person = ?1 LIMIT 1", params![handle], |_| Ok(())).optional()?.is_some()))
        };
        let Some((tx, own)) = look_lock_look(&c, look)? else { return Ok(false) };
        let carried = if own {
            0
        } else {
            tx.execute(
                "INSERT OR IGNORE INTO activity_marks(seq, person, tree_id, seen_at, archived) SELECT seq, ?2, tree_id, seen_at, archived FROM activity_marks WHERE person = ?1",
                params![account, handle],
            )?
        };
        tx.execute("INSERT INTO daemon_meta(key, value) VALUES(?1, ?2)", params![key, if own { "own" } else { "carried" }])?;
        tx.commit()?;
        Ok(carried > 0)
    }

    pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        match value {
            Some(v) => {
                c.execute("INSERT INTO daemon_meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, v])?;
            }
            None => {
                c.execute("DELETE FROM daemon_meta WHERE key = ?1", params![key])?;
            }
        }
        Ok(())
    }

    // ---- Trees ----

    pub fn upsert_tree(&self, manifest: &TreeManifest) -> Result<(), DbError> {
        let now = now_ms();
        let json = serde_json::to_string(manifest)?;
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO trees(tree_id, name, root_cwd, manifest_json, updated_at) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(tree_id) DO UPDATE SET name=excluded.name, root_cwd=excluded.root_cwd, manifest_json=excluded.manifest_json, updated_at=excluded.updated_at",
            params![manifest.tree_id, manifest.name, manifest.root_cwd, json, now],
        )?;
        Ok(())
    }

    /// A project made, named `name` (as [`olo_armada_proto::project::checked_name`] kept
    /// it) in `root_cwd`, its id made from its name ([`olo_armada_proto::project::project_id`])
    /// among the ids there: looked at and written under one lock, so two made at once can't
    /// take one name or one id. Its id; [`DbError::Exists`] where another has its name.
    pub fn create_project(&self, name: &str, root_cwd: &str) -> Result<String, DbError> {
        let now = now_ms();
        let c = self.conn.lock().unwrap();
        let there: Vec<(String, String)> = c.prepare("SELECT tree_id, name FROM trees")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let key = olo_armada_proto::project::name_key(name);
        if let Some((_, other)) = there.iter().find(|(_, n)| olo_armada_proto::project::name_key(n) == key) {
            return Err(DbError::Exists(other.clone()));
        }
        // (Nor an id anything still names: a project made with the id of one gone (the old
        // terminals, whose events are kept) would have its history shown as its own.)
        // (Read once, every id named anywhere: an error is said, never taken as every id
        // used, which would look for a free one for good.)
        let mut named = ["trees", "agents", "events", "notifications", "inbox", "pins", "deliveries", "board", "jobs", "vault_items", "vault_grants", "vault_became_shared", "cursors", "activity_marks"].map(|table| format!("SELECT tree_id FROM {table}")).join(" UNION ");
        named.push_str(" UNION SELECT value FROM daemon_meta WHERE key GLOB 'vault_project:*'");
        let used: std::collections::HashSet<String> = c.prepare(&named)?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let tree_id = olo_armada_proto::project::project_id(name, |id| used.contains(id));
        let manifest: TreeManifest = serde_json::from_value(serde_json::json!({ "tree_id": tree_id, "name": name, "root_cwd": root_cwd }))?;
        c.execute(
            "INSERT INTO trees(tree_id, name, root_cwd, manifest_json, updated_at) VALUES(?1, ?2, ?3, ?4, ?5)",
            params![tree_id, name, root_cwd, serde_json::to_string(&manifest)?, now],
        )?;
        Ok(tree_id)
    }

    pub(crate) fn forwards(&self) -> Result<Vec<olo_armada_proto::ports::Forward>, DbError> {
        let c = self.conn.lock().unwrap();
        Ok(c.prepare("SELECT id, tree_id, person, creator, port, revision FROM port_forwards ORDER BY id")?
            .query_map([], |r| {
                Ok(olo_armada_proto::ports::Forward { id: r.get(0)?, tree_id: r.get(1)?, person: r.get(2)?, creator: r.get(3)?, port: r.get(4)?, revision: r.get::<_, i64>(5)? as u64 })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub(crate) fn forward_port(&self, id: &str, person: &str, revision: u64) -> Result<Option<u16>, DbError> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT port FROM port_forwards WHERE id=?1 AND person=?2 AND revision=?3", params![id, person, revision as i64], |r| r.get(0)).optional()?)
    }

    pub(crate) fn save_forward(&self, f: &olo_armada_proto::ports::Forward, remove: bool) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        if remove {
            c.execute("DELETE FROM port_forwards WHERE id=?1", [&f.id])?;
        } else {
            c.execute(
                "INSERT INTO port_forwards VALUES (?1,?2,?3,?4,?5,?6)
                       ON CONFLICT(id) DO UPDATE SET port=excluded.port, revision=excluded.revision",
                params![f.id, f.tree_id, f.person, f.creator, f.port, f.revision as i64],
            )?;
        }
        Ok(())
    }

    /// Tree `tree_id`'s record changed by `change` (its name, folder, owner), read and written
    /// under one lock: never a manifest read before and saved over what was changed meanwhile.
    /// A name it is given that another tree has is refused ([`DbError::Exists`]), as
    /// [`Self::create_project`] refuses it. What it is now.
    pub fn update_tree(&self, tree_id: &str, change: impl FnOnce(&mut TreeManifest)) -> Result<TreeManifest, DbError> {
        let now = now_ms();
        let c = self.conn.lock().unwrap();
        let json: Option<String> = c.query_row("SELECT manifest_json FROM trees WHERE tree_id = ?1", params![tree_id], |r| r.get(0)).optional()?;
        let mut tree: TreeManifest = serde_json::from_str(&json.ok_or_else(|| DbError::NotFound(format!("tree `{tree_id}`")))?)?;
        let name_before = tree.name.clone();
        change(&mut tree);
        tree.tree_id = tree_id.to_owned();
        if tree.name != name_before {
            let key = olo_armada_proto::project::name_key(&tree.name);
            let others: Vec<String> = c.prepare("SELECT name FROM trees WHERE tree_id != ?1")?.query_map(params![tree_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
            if let Some(other) = others.into_iter().find(|n| olo_armada_proto::project::name_key(n) == key) {
                return Err(DbError::Exists(other));
            }
        }
        // (Its agents are the agents table's: a manifest read with them, as `get_tree` reads
        // it, is never what is written back.)
        tree.agents.clear();
        c.execute(
            "UPDATE trees SET name = ?2, root_cwd = ?3, manifest_json = ?4, updated_at = ?5 WHERE tree_id = ?1",
            params![tree_id, tree.name, tree.root_cwd, serde_json::to_string(&tree)?, now],
        )?;
        Ok(tree)
    }

    /// Whether another tree than `tree_id` is named `name` ([`olo_armada_proto::project::name_key`]).
    pub fn tree_name_taken(&self, name: &str, tree_id: &str) -> Result<Option<String>, DbError> {
        let key = olo_armada_proto::project::name_key(name);
        let c = self.conn.lock().unwrap();
        let others: Vec<String> = c.prepare("SELECT name FROM trees WHERE tree_id != ?1")?.query_map(params![tree_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(others.into_iter().find(|n| olo_armada_proto::project::name_key(n) == key))
    }

    /// The tree the app made for terminals opened with no project
    /// ([`olo_armada_proto::project::OLD_TERMINALS`]), where it is still as the app made it
    /// (its name unchanged): taken away where it holds nothing (no agent, Vault item, pin,
    /// board line, job or delivery), and then only its own record and its cursors (its events
    /// and queued notices stay in their tables, for retention to take); named "Terminals"
    /// where it holds terminals. Any other tree, or one that holds something, is left as it
    /// is, whoever asks. Under one lock, looked at and changed together.
    pub fn settle_old_terminals(&self, has_service_vault: bool) -> Result<OldTerminals, DbError> {
        use olo_armada_proto::project::{OLD_TERMINALS, OLD_TERMINALS_NAME};
        enum Settle {
            Name,
            Sweep,
        }
        let count = |c: &Connection, table: &str| -> Result<i64, DbError> { Ok(c.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE tree_id = ?1"), params![OLD_TERMINALS], |r| r.get(0))?) };
        // (Named "Terminals" where it holds anything, else swept; nothing where it is already,
        // and holds something, or isn't there: at every start, and as each terminal of it
        // closes, mostly nothing.)
        let look = |c: &Connection| -> Result<Option<Settle>, DbError> {
            let name: Option<String> = c.query_row("SELECT name FROM trees WHERE tree_id = ?1", params![OLD_TERMINALS], |r| r.get(0)).optional()?;
            let Some(name) = name.filter(|n| n == OLD_TERMINALS || n == OLD_TERMINALS_NAME) else { return Ok(None) };
            let held = count(c, "agents")? + count(c, "vault_items")? + count(c, "pins")? + count(c, "board")? + count(c, "jobs")? + count(c, "deliveries")?;
            Ok(match (held > 0 || has_service_vault, name == OLD_TERMINALS_NAME) {
                (true, true) => None,
                (true, false) => Some(Settle::Name),
                (false, _) => Some(Settle::Sweep),
            })
        };
        let c = self.conn.lock().unwrap();
        let Some((tx, settle)) = look_lock_look(&c, look)? else { return Ok(OldTerminals::None) };
        if let Settle::Name = settle {
            let json: String = tx.query_row("SELECT manifest_json FROM trees WHERE tree_id = ?1", params![OLD_TERMINALS], |r| r.get(0))?;
            let mut tree: TreeManifest = serde_json::from_str(&json)?;
            tree.name = OLD_TERMINALS_NAME.to_owned();
            tx.execute("UPDATE trees SET name = ?2, manifest_json = ?3, updated_at = ?4 WHERE tree_id = ?1", params![OLD_TERMINALS, tree.name, serde_json::to_string(&tree)?, now_ms()])?;
            tx.commit()?;
            return Ok(OldTerminals::Named);
        }
        let events_left = count(&tx, "events")?;
        let notices_left = count(&tx, "notifications")?;
        tx.execute("DELETE FROM trees WHERE tree_id = ?1", params![OLD_TERMINALS])?;
        let cursors = tx.execute("DELETE FROM cursors WHERE tree_id = ?1", params![OLD_TERMINALS])?;
        tx.commit()?;
        Ok(OldTerminals::Gone { cursors, events_left, notices_left })
    }

    pub(crate) fn all_skills(&self) -> Result<Vec<olo_armada_proto::integrations::Installed>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut q = c.prepare("SELECT details FROM integration_entries WHERE id IN (SELECT id FROM integration_members WHERE kind='skill')")?;
        q.query_map([], |row| row.get::<_, String>(0))?.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    pub(crate) fn integrations<T: serde::de::DeserializeOwned>(&self, project: &str, kind: &str) -> Result<Vec<T>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut q = c.prepare(
            "SELECT details FROM integration_members JOIN integration_entries USING(id)
            WHERE project=?1 AND kind=?2 ORDER BY name",
        )?;
        q.query_map(params![project, kind], |row| row.get::<_, String>(0))?.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    pub(crate) fn save_integration<T: serde::Serialize>(&self, id: &str, projects: &[String], kind: &str, name: &str, value: Option<&T>) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        tx.execute("DELETE FROM integration_entries WHERE id=?1", [id])?;
        if let Some(value) = value {
            tx.execute("INSERT INTO integration_entries VALUES(?1,?2)", params![id, serde_json::to_string(value)?])?;
            for project in projects.iter().map(String::as_str).chain(projects.is_empty().then_some("")) {
                if let Err(e) = tx.execute("INSERT INTO integration_members VALUES(?1,?2,?3,?4)", params![id, project, kind, name]) {
                    return Err(if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) { DbError::Exists("That name is already in use in this scope.".into()) } else { e.into() });
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_tree(&self, tree_id: &str) -> Result<TreeManifest, DbError> {
        let c = self.conn.lock().unwrap();
        Self::tree_on(&c, tree_id)
    }

    fn tree_on(c: &Connection, tree_id: &str) -> Result<TreeManifest, DbError> {
        let json: Option<String> = c.query_row("SELECT manifest_json FROM trees WHERE tree_id = ?1", params![tree_id], |r| r.get(0)).optional()?;
        let mut tree: TreeManifest = serde_json::from_str(&json.ok_or_else(|| DbError::NotFound(format!("tree `{tree_id}`")))?)?;
        tree.agents = Self::agents_on(c, Some(tree_id))?.into_iter().map(|agent| agent.manifest).collect();
        Ok(tree)
    }

    /// Commit exactly the project the lead checked. A concurrent edit or handover
    /// requires a new export. A running agent keeps its current state and lineage.
    pub(crate) fn apply_lead_manifest(&self, before: &TreeManifest, next: &TreeManifest, lead_id: &str) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        let tree = &next.tree_id;
        let lead = read_agent(&tx, tree, before.owner_role_handle.as_deref().unwrap_or_default())?;
        if lead.agent_id != lead_id || lead.lineage.is_fork || lead.lineage.read_only_fork || Self::tree_on(&tx, tree)? != *before {
            return Err(DbError::ProjectChanged);
        }
        if next.name != before.name {
            let key = olo_armada_proto::project::name_key(&next.name);
            let mut names = tx.prepare("SELECT name FROM trees WHERE tree_id != ?1")?;
            for name in names.query_map([tree], |row| row.get::<_, String>(0))? {
                let name = name?;
                if olo_armada_proto::project::name_key(&name) == key {
                    return Err(DbError::Exists(name));
                }
            }
        }
        for agent in &next.agents {
            if let Some(old) = before.agents.iter().find(|old| old.handle == agent.handle) {
                if old == agent {
                    continue;
                }
                let mut stored = read_agent(&tx, tree, &agent.handle)?;
                if stored.lineage.opened_by_person {
                    return Err(DbError::ProjectChanged);
                }
                if let Some(started) = &mut stored.lineage.started_with
                    && (old.env != agent.env || old.policy.deny_tools != agent.policy.deny_tools || old.flags != agent.flags)
                {
                    started.entry_changed = true;
                }
                stored.manifest = agent.clone();
                write_agent(&tx, &stored, self.save_time())?;
            } else {
                self.put_agent_on(&tx, agent, SessionLineage::default(), true)?;
            }
        }
        let mut header = next.clone();
        header.agents.clear();
        tx.execute("UPDATE trees SET name=?2, root_cwd=?3, manifest_json=?4, updated_at=?5 WHERE tree_id=?1",
            params![tree, next.name, next.root_cwd, serde_json::to_string(&header)?, now_ms()])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn has_tree(&self, tree: &str) -> Result<bool, DbError> {
        let db = self.conn.lock().unwrap();
        Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM trees WHERE tree_id = ?1)", [tree], |row| row.get(0))?)
    }

    pub fn list_trees(&self) -> Result<Vec<TreeSummary>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT tree_id, name, root_cwd, manifest_json FROM trees ORDER BY name")?;
        let rows: Vec<(String, String, String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
        drop(stmt);
        drop(c);

        let wanting = self.pins_wanting_by_tree()?;
        let mut out = Vec::with_capacity(rows.len());
        for (tree_id, name, root_cwd, mjson) in rows {
            let manifest = serde_json::from_str::<TreeManifest>(&mjson).ok();
            let owner_role_handle = manifest.as_ref().and_then(|t| t.owner_role_handle.clone());
            let agents = self.list_stored_agents(Some(&tree_id))?;
            let total_agents = agents.len();
            let live_agents = agents.iter().filter(|a| a.state.is_live()).count();
            let attention_count = agents.iter().filter(|a| a.state.needs_attention()).count();
            let lead = manifest.as_ref().and_then(|t| crate::engine::access::lead_of(t, &agents)).map(|a| a.manifest.handle.clone());
            let pins_wanting = wanting.get(&tree_id).copied().unwrap_or(0);
            out.push(TreeSummary { tree_id, name, root_cwd, owner_role_handle, lead, total_agents, live_agents, attention_count, pins_wanting });
        }
        Ok(out)
    }

    // ---- Agents ----

    pub fn upsert_agent(&self, manifest: &AgentManifest) -> Result<StoredAgent, DbError> {
        self.put_agent(manifest, SessionLineage::default(), false)
    }

    /// [`Self::upsert_agent`], marking it a person's terminal if `persons_terminal` and it is
    /// made now (one already there keeps the mark it was made with), under the one lock.
    pub fn upsert_agent_made(&self, manifest: &AgentManifest, persons_terminal: bool) -> Result<StoredAgent, DbError> {
        self.put_agent(manifest, SessionLineage { opened_by_person: persons_terminal, ..Default::default() }, false)
    }

    /// A new agent only: [`DbError::Exists`] where one of its name is there, looked at under
    /// the lock it is written under (a fork checked, then wrote, over one made between).
    pub fn insert_agent(&self, manifest: &AgentManifest) -> Result<StoredAgent, DbError> {
        self.put_agent(manifest, SessionLineage::default(), true)
    }

    /// [`Self::insert_agent`], made with lineage `lineage` in the same step (a fork, read-only
    /// from the first: made, then marked, it could be started in between as a writer).
    pub fn insert_agent_as(&self, manifest: &AgentManifest, lineage: SessionLineage) -> Result<StoredAgent, DbError> {
        self.put_agent(manifest, lineage, true)
    }

    /// `manifest` written (only where none is there: `only_new`); one made is given lineage
    /// `made`.
    fn put_agent(&self, manifest: &AgentManifest, made: SessionLineage, only_new: bool) -> Result<StoredAgent, DbError> {
        let c = self.conn.lock().unwrap();
        // (A row of its name a build from before marked pruned, left where a start couldn't
        // forget it (`forget_marked_pruned`), is forgotten first: never taken up, nor its id
        // and what was given it with it.)
        let marked = |c: &Connection| -> Result<Option<()>, DbError> {
            Ok(c.query_row("SELECT 1 FROM agents WHERE tree_id = ?1 AND handle = ?2 AND pruned != 0", params![manifest.tree_id, manifest.handle], |_| Ok(())).optional()?)
        };
        if let Some((tx, ())) = look_lock_look(&c, marked)? {
            forget_agent(&tx, &manifest.tree_id, &manifest.handle)?;
            tx.commit()?;
        }
        self.put_agent_on(&c, manifest, made, only_new)
    }

    fn put_agent_on(&self, c: &Connection, manifest: &AgentManifest, made: SessionLineage, only_new: bool) -> Result<StoredAgent, DbError> {
        let now = self.save_time();
        type ExistingAgentRow = (String, String, String, Option<String>, String, String, String, Option<String>, Option<String>, String, u64, u64);
        let existing: Option<ExistingAgentRow> = c
            .query_row(
                "SELECT agent_id, state_json, wait_state_json, status_note, lineage_json, usage_json, resources_json, last_message, refused_json, manifest_json, codex_wait_menu_dismissals, codex_rate_limit_keeps
                 FROM agents WHERE tree_id = ?1 AND handle = ?2",
                params![manifest.tree_id, manifest.handle],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get::<_, i64>(10)?.max(0) as u64, r.get::<_, i64>(11)?.max(0) as u64)),
            )
            .optional()?;
        if only_new && existing.is_some() {
            return Err(DbError::Exists(format!("agent `{}/{}`", manifest.tree_id, manifest.handle)));
        }
        if let Some(row) = &existing {
            check_harness_change(&serde_json::from_str(&row.9)?, manifest)?;
        }

        let (agent_id, state, wait_state, status_note, mut lineage, usage, resources, last_message, refused, codex_wait_menu_dismissals, codex_rate_limit_keeps) = match existing {
            Some((id, st, ws, note, lin, usg, res, lm, refused, _, count, keeps)) => (
                id,
                serde_json::from_str(&st).unwrap_or_default(),
                serde_json::from_str(&ws).unwrap_or_default(),
                note,
                serde_json::from_str(&lin).unwrap_or_default(),
                serde_json::from_str(&usg).unwrap_or_default(),
                serde_json::from_str(&res).unwrap_or_default(),
                lm,
                refused.and_then(|r| serde_json::from_str(&r).ok()),
                count,
                keeps,
            ),
            None => (
                new_id(),
                AgentState::Stopped,
                WaitState::Working,
                None,
                SessionLineage { conversation_id: made.conversation_id.clone().or_else(|| manifest.conversation_id.clone()), ..made },
                UsageStats::default(),
                ResourceStats::default(),
                None,
                None,
                0,
                0,
            ),
        };
        if lineage.conversation_id.is_none() && manifest.conversation_id.is_some() {
            lineage.conversation_id = manifest.conversation_id.clone();
            // (Begun elsewhere: none of this agent's starts gave it its rules.)
            lineage.begun_with_rules = None;
        }
        c.execute(
            "INSERT INTO agents(tree_id, handle, agent_id, manifest_json, state_json, wait_state_json, status_note, lineage_json, usage_json, resources_json, last_message, updated_at, pruned)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0)
             ON CONFLICT(tree_id, handle) DO UPDATE SET manifest_json=excluded.manifest_json, lineage_json=excluded.lineage_json, updated_at=excluded.updated_at, pruned=0",
            params![
                manifest.tree_id,
                manifest.handle,
                agent_id,
                serde_json::to_string(manifest)?,
                serde_json::to_string(&state)?,
                serde_json::to_string(&wait_state)?,
                status_note,
                serde_json::to_string(&lineage)?,
                serde_json::to_string(&usage)?,
                serde_json::to_string(&resources)?,
                last_message,
                now,
            ],
        )?;
        Ok(StoredAgent {
            agent_id,
            manifest: manifest.clone(),
            state,
            wait_state,
            status_note,
            lineage,
            usage,
            resources,
            last_message,
            updated_at: now,
            refused,
            codex_wait_menu_dismissals,
            codex_rate_limit_keeps,
        })
    }

    /// `agent` saved, its `updated_at` the time it was saved at. (Left with the time it was
    /// read at, what was told of it from there looked no newer than a list read before the
    /// change, and an app kept the list.)
    pub fn save_agent(&self, agent: &mut StoredAgent) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        agent.updated_at = write_agent(&c, agent, self.save_time())?;
        Ok(())
    }

    /// A time for an agent's save, later than every one before, in this run and the ones
    /// before it. (Asked with the connection held: one save at a time. The daemon alone
    /// writes the database: `oa` asks it.)
    fn save_time(&self) -> i64 {
        use std::sync::atomic::Ordering;
        let at = now_ms().max(self.last_saved.load(Ordering::Relaxed) + 1);
        self.last_saved.store(at, Ordering::Relaxed);
        at
    }

    /// Changes what auto mode refused agent `handle` of `tree_id` this turn, under the
    /// database's lock: its record's column alone ([`StoredAgent::refused`]). Answers what
    /// `change` answers.
    pub fn change_refused<T>(&self, tree_id: &str, handle: &str, change: impl FnOnce(&mut Option<olo_armada_proto::AutoModeRefused>) -> T) -> Result<T, DbError> {
        let c = self.conn.lock().unwrap();
        let held: Option<String> = c.query_row("SELECT refused_json FROM agents WHERE tree_id = ?1 AND handle = ?2", params![tree_id, handle], |r| r.get(0))?;
        let mut refused = held.as_deref().and_then(|s| serde_json::from_str(s).ok());
        let was = refused.clone();
        let out = change(&mut refused);
        if refused != was {
            let json = refused.as_ref().map(serde_json::to_string).transpose()?;
            c.execute("UPDATE agents SET refused_json = ?1, updated_at = ?2 WHERE tree_id = ?3 AND handle = ?4", params![json, now_ms(), tree_id, handle])?;
        }
        Ok(out)
    }

    /// Record one confirmed dismissal, independently of saves of the agent's state.
    pub(super) fn record_codex_wait_dismissal(&self, agent_id: &str) -> Result<(u64, i64), DbError> {
        let c = self.conn.lock().unwrap();
        let updated_at = self.save_time();
        Ok(c.query_row(
            "UPDATE agents SET codex_wait_menu_dismissals = codex_wait_menu_dismissals + 1, updated_at = ?2
             WHERE agent_id = ?1 AND pruned = 0 RETURNING codex_wait_menu_dismissals",
            params![agent_id, updated_at],
            |row| Ok((row.get::<_, i64>(0)?.max(0) as u64, updated_at)),
        )?)
    }

    /// Keep the answer in the agent record and in Activity together.
    pub(super) fn record_codex_rate_limit_keep(&self, agent: &StoredAgent) -> Result<(u64, i64, ArmadaEvent), DbError> {
        let (count, updated_at, event) = {
            let c = self.conn.lock().unwrap();
            let tx = write_tx(&c)?;
            let updated_at = self.save_time();
            let count = tx.query_row(
                "UPDATE agents SET codex_rate_limit_keeps = codex_rate_limit_keeps + 1, updated_at = ?2
                 WHERE agent_id = ?1 AND pruned = 0 RETURNING codex_rate_limit_keeps",
                params![agent.agent_id, updated_at],
                |r| Ok(r.get::<_, i64>(0)?.max(0) as u64),
            )?;
            let event = Self::write_event(
                &tx,
                &agent.manifest.tree_id,
                Some(&agent.agent_id),
                Some(&agent.manifest.handle),
                EventKind::DaemonNotice,
                "Armada kept the model at Codex’s rate-limit menu.".into(),
                serde_json::json!({ "codex_rate_limit_menu": "kept_model" }),
                None,
                None,
            )?;
            tx.commit()?;
            (count, updated_at, event)
        };
        self.event_appended(&event);
        Ok((count, updated_at, event))
    }

    /// Reads an agent, has `change` change it and saves it, as one step: nothing else of
    /// this daemon reads or writes the database in between. (A `get_agent`, work, then a
    /// `save_agent` puts back whatever another thread saved of the agent meanwhile.)
    pub fn update_agent(&self, tree_id: &str, handle: &str, change: impl FnOnce(&mut StoredAgent)) -> Result<StoredAgent, DbError> {
        self.update_agent_if(tree_id, handle, |agent| {
            change(agent);
            true
        }).map(|(agent, _)| agent)
    }

    /// A late reply can leave the agent alone, including its last save time.
    pub(super) fn update_agent_if(&self, tree_id: &str, handle: &str, change: impl FnOnce(&mut StoredAgent) -> bool) -> Result<(StoredAgent, bool), DbError> {
        let c = self.conn.lock().unwrap();
        let mut agent = read_agent(&c, tree_id, handle)?;
        let changed = change(&mut agent);
        if changed {
            agent.updated_at = write_agent(&c, &agent, self.save_time())?;
        }
        Ok((agent, changed))
    }

    pub fn get_agent(&self, tree_id: &str, handle: &str) -> Result<StoredAgent, DbError> {
        read_agent(&self.conn.lock().unwrap(), tree_id, handle)
    }

    /// Find an agent across all trees by live harness conversation/session ID (or prior lineage ID).
    pub fn find_agent_by_session(&self, session_id: &str) -> Result<Option<StoredAgent>, DbError> {
        let all = self.list_stored_agents(None)?;
        Ok(all.into_iter().find(|a| {
            a.lineage.conversation_id.as_deref() == Some(session_id) || a.lineage.cli_session_id.as_deref() == Some(session_id) || a.lineage.prior_session_ids.iter().any(|p| p == session_id)
        }))
    }

    pub fn list_stored_agents(&self, tree_id: Option<&str>) -> Result<Vec<StoredAgent>, DbError> {
        let c = self.conn.lock().unwrap();
        Self::agents_on(&c, tree_id)
    }

    fn agents_on(c: &Connection, tree_id: Option<&str>) -> Result<Vec<StoredAgent>, DbError> {
        let sql = match tree_id {
            Some(_) => {
                "SELECT agent_id, manifest_json, state_json, wait_state_json, status_note, lineage_json, usage_json, resources_json, last_message, updated_at, refused_json, codex_wait_menu_dismissals, codex_rate_limit_keeps
                 FROM agents WHERE tree_id = ?1 AND pruned = 0 ORDER BY handle"
            }
            None => {
                "SELECT agent_id, manifest_json, state_json, wait_state_json, status_note, lineage_json, usage_json, resources_json, last_message, updated_at, refused_json, codex_wait_menu_dismissals, codex_rate_limit_keeps
                 FROM agents WHERE pruned = 0 ORDER BY tree_id, handle"
            }
        };
        let mut stmt = c.prepare(sql)?;
        let rows = match tree_id {
            Some(tid) => stmt.query_map(params![tid], row_to_stored_agent)?.collect::<Result<Vec<_>, _>>()?,
            None => stmt.query_map([], row_to_stored_agent)?.collect::<Result<Vec<_>, _>>()?,
        };
        Ok(rows)
    }

    /// The agent `agent_id`, if it is still kept.
    pub fn get_agent_by_id(&self, agent_id: &str) -> Result<StoredAgent, DbError> {
        let c = self.conn.lock().unwrap();
        c.query_row(
            "SELECT agent_id, manifest_json, state_json, wait_state_json, status_note, lineage_json, usage_json, resources_json, last_message, updated_at, refused_json, codex_wait_menu_dismissals, codex_rate_limit_keeps
             FROM agents WHERE agent_id = ?1 AND pruned = 0",
            params![agent_id],
            row_to_stored_agent,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound(format!("agent `{agent_id}`")))
    }

    /// Explicit prune only (`stop` NEVER prunes automatically). The agent is gone for good,
    /// and with it all it was given: what was shared with it is taken back, and a tree it
    /// owned has no owner (an agent made later with the same name is a new one, given
    /// nothing of the old one's).
    pub fn prune_agent(&self, tree_id: &str, handle: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        let n = forget_agent(&tx, tree_id, handle)?;
        tx.commit()?;
        Ok(n > 0)
    }

    pub fn to_agent_view(&self, a: &StoredAgent, pty_id: Option<String>, pid: Option<u32>) -> AgentView {
        let pinned_inbox_count = self.count_pinned_inbox(&a.manifest.tree_id, &a.manifest.handle).unwrap_or(0);
        AgentView {
            agent_id: a.agent_id.clone(),
            handle: a.manifest.handle.clone(),
            tree_id: a.manifest.tree_id.clone(),
            parent_handle: a.manifest.parent_handle.clone(),
            role: a.manifest.role.clone(),
            screens: None,
            tags: a.manifest.tags.clone(),
            // (The names alone: a value may be a provider's key.)
            env_names: a.manifest.env.keys().cloned().collect(),
            deny_tools: a.manifest.policy.deny_tools.clone(),
            flags: a.manifest.flags.clone(),
            cli: a.manifest.cli,
            model: a.manifest.model.clone(),
            effort: a.manifest.effort,
            cwd: a.manifest.cwd.clone(),
            account_hold: None,
            provider_account: a.manifest.provider_account.clone(),
            state: a.state.clone(),
            wait_state: a.wait_state.clone(),
            status_note: a.status_note.clone(),
            lineage: a.lineage.clone(),
            usage: a.usage.clone(),
            resources: a.resources.clone(),
            lane: a.manifest.lane.clone(),
            owner_label: a.manifest.owner_label.clone(),
            has_pty: pty_id.is_some(),
            codex_wait_menu_dismissals: a.codex_wait_menu_dismissals,
            codex_rate_limit_keeps: a.codex_rate_limit_keeps,
            pty_id,
            pid,
            screen_id: a.manifest.screen_id.clone(),
            last_message: a.last_message.clone(),
            pinned_inbox_count,
            auto_approve: a.manifest.policy.auto_approve && a.manifest.cli.auto_approve_answers(),
            kept_off: kept_off(a),
            keep_going: a.manifest.policy.keep_going,
            elevation: None,
            full_permissions: a.manifest.policy.full_permissions,
            sandbox: crate::harness::codex_sandbox_of(&a.manifest),
            auto_mode: Some(crate::harness::auto_mode(&a.manifest).is_some()),
            keep_going_message: a.manifest.policy.keep_going_message.clone(),
            keep_going_by: a.manifest.policy.keep_going_by.clone(),
            keep_going_after_minutes: Some(a.manifest.policy.keep_going_after_minutes),
            keep_going_in_a_row: Some(a.manifest.policy.keep_going_in_a_row),
            // (The engine's to say: `view_of`.)
            keep_going_rested: None,
            auto_approve_after_secs: Some(a.manifest.policy.auto_approve_after_secs),
            kept_prompt: Some(a.manifest.policy.kept_prompt),
            auto_answer: None,
            allow_token_pool: a.manifest.policy.allow_token_pool,
            // (Running with other settings for its next start than it started with.)
            restart_pending: pid.is_some() && a.lineage.started_with.as_ref().is_some_and(|s| s.model != a.manifest.model || s.allow_token_pool != a.manifest.policy.allow_token_pool || s.entry_changed),
            // (The engine's word: it knows how its agents are started.)
            delivers_natively: false,
            account_mcp: a.manifest.policy.account_mcp,
            account_mcp_always: !crate::harness::account_mcp_switch(a.manifest.cli),
            // (The engine's word: it holds the starts that wait.)
            start_waits: None,
            // (Said while the run they were refused in runs: its end, however it ends, ends
            // them too; a start clears them in the record.)
            refused: a.refused.clone().filter(|r| pid.is_some() && r.count > 0),
            // (The engine's word: it holds the waits.)
            waiting_on: Vec::new(),
            cut_off: None,
            updated_at: a.updated_at,
            // (The engine's to stamp: `ArmadaEngine::view_of`.)
            view_order: 0,
        }
    }

    // ---- Durable Event Inbox & Role Cursors ----

    /// `tell` told of every event appended from now on ([`Db::append_event`]), outside the
    /// database's lock. One is kept: a second is not.
    pub fn on_appended(&self, tell: impl Fn(&str, Option<&str>) + Send + Sync + 'static) {
        let _ = self.appended.set(Box::new(tell));
    }

    /// The reset agent `handle`'s running out of quota was last told with, where its harness
    /// said it in words `detail` (its limit's line): what the first look after a restart reads
    /// that line by, its own reckoning lost. None where it was told no reset, or other words.
    pub fn quota_told_reset(&self, tree_id: &str, handle: &str, detail: &str) -> Result<Option<i64>, DbError> {
        let kind = serde_json::to_string(&EventKind::StateChanged)?;
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare_cached("SELECT payload_json FROM events WHERE tree_id = ?1 AND act_key = ?2 AND act = 'agent' AND kind = ?3 ORDER BY seq DESC")?;
        // (Its last state told: a note of the daemon's among them that is no state, a rolling
        // restart's, passed over.)
        let mut rows = stmt.query(params![tree_id, handle, kind])?;
        let mut last = None;
        while let Some(row) = rows.next()? {
            if let Ok(state) = serde_json::from_str::<AgentState>(&row.get::<_, String>(0)?) {
                last = Some(state);
                break;
            }
        }
        let Some(AgentState::QuotaExhausted { reset_at, detail: said, .. }) = last else { return Ok(None) };
        Ok(reset_at.filter(|_| said == detail))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_event(
        &self,
        tree_id: &str,
        agent_id: Option<&str>,
        handle: Option<&str>,
        kind: EventKind,
        summary: impl Into<String>,
        payload: serde_json::Value,
        last_message: Option<String>,
    ) -> Result<ArmadaEvent, DbError> {
        self.append_event_words(tree_id, agent_id, handle, kind, summary.into(), payload, last_message, None)
    }

    /// [`Db::append_event`], a turn's whole `words` kept with it where its `last_message`
    /// keeps them cut: written with the event, before anything is told of it (a wait woken by
    /// it never reads it without them).
    #[allow(clippy::too_many_arguments)]
    pub fn append_event_words(
        &self,
        tree_id: &str,
        agent_id: Option<&str>,
        handle: Option<&str>,
        kind: EventKind,
        summary: String,
        payload: serde_json::Value,
        last_message: Option<String>,
        words: Option<&str>,
    ) -> Result<ArmadaEvent, DbError> {
        let ev = {
            let c = self.conn.lock().unwrap();
            Self::write_event(&c, tree_id, agent_id, handle, kind, summary, payload, last_message, words)?
        };
        self.event_appended(&ev);
        Ok(ev)
    }

    fn event_appended(&self, ev: &ArmadaEvent) {
        if let Some(tell) = self.appended.get() {
            tell(&ev.tree_id, ev.agent_id.as_deref());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write_event(
        c: &Connection,
        tree_id: &str,
        agent_id: Option<&str>,
        handle: Option<&str>,
        kind: EventKind,
        summary: String,
        payload: serde_json::Value,
        last_message: Option<String>,
        words: Option<&str>,
    ) -> Result<ArmadaEvent, DbError> {
        let ts = now_ms();
        let kind_str = serde_json::to_string(&kind)?;
        let payload_json = serde_json::to_string(&payload)?;
        let of = activity_of(kind, handle, &payload);
        // (A pin's changes in a row, nothing else of that pin between them, are one run: each
        // its count so far, and where the run began. None where it begins: its own seq.)
        // (And who made its changes from where, alone: a row is said to be theirs only where
        // every change it counts is.)
        let (act_n, act_from, act_by, act_by_from) = match &of {
            Some((act::PIN_CHANGED, name)) => {
                let before = c
                    .prepare_cached(&format!("SELECT {RUN_STANDS} FROM events WHERE tree_id = ?1 AND act_key = ?2 AND act IN ('pin', 'pin_changed') ORDER BY seq DESC LIMIT 1"))?
                    .query_row(params![tree_id, name], run_stands)
                    .optional()?;
                let run = run_after(before.as_ref(), handle, &payload);
                (Some(run.n), run.from, run.by, run.by_from)
            }
            _ => (None, None, None, None),
        };
        let (act, act_key) = of.map_or((None, None), |(a, k)| (Some(a), Some(k)));
        c.execute(
            "INSERT INTO events(ts, tree_id, agent_id, handle, kind, summary, payload_json, last_message, act, act_key, act_n, act_from, act_by, act_by_from)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![ts, tree_id, agent_id, handle, kind_str, summary, payload_json, last_message, act, act_key, act_n, act_from, act_by, act_by_from],
        )?;
        let seq = c.last_insert_rowid() as u64;
        // (What a person did themselves comes to them seen: a mark written with it. A pin's
        // changes written as one are theirs only where none of them was another's.)
        let others = payload.get("by_others_too").and_then(|v| v.as_bool()) == Some(true);
        if act.is_some()
            && !others
            && let Some(person) = payload.get("by_person").and_then(|v| v.as_str()).filter(|p| !p.is_empty())
        {
            c.execute("INSERT OR IGNORE INTO activity_marks(seq, person, tree_id, seen_at, archived) VALUES(?1, ?2, ?3, ?4, 0)", params![seq as i64, person, tree_id, ts])?;
        }
        // (A turn's end told again with its words, written by its record after its screen
        // showed it at rest (`corrects`: the one told before), is that turn's end to a person:
        // each person's marks on the one before are theirs on it, seen and archived.)
        if act == Some(act::IDLE)
            && let (Some(key), Some(before)) = (&act_key, payload.get("corrects").and_then(|v| v.as_u64()))
        {
            c.execute(
                "INSERT OR IGNORE INTO activity_marks(seq, person, tree_id, seen_at, archived)
                 SELECT ?1, m.person, m.tree_id, m.seen_at, m.archived FROM activity_marks m JOIN events e ON e.seq = m.seq
                 WHERE m.seq = ?2 AND e.tree_id = ?3 AND e.act = 'idle' AND e.act_key = ?4",
                params![seq as i64, before as i64, tree_id, key],
            )?;
        }
        if let Some(words) = words {
            c.execute("INSERT OR REPLACE INTO turn_words(seq, words) VALUES(?1, ?2)", params![seq as i64, words])?;
        }
        Ok(ArmadaEvent { seq, ts, tree_id: tree_id.to_owned(), agent_id: agent_id.map(str::to_owned), handle: handle.map(str::to_owned), kind, summary, payload, last_message })
    }

    /// The newest `limit` events of `tree_id` a list reaches back through ([`LISTED`]: a pin's
    /// changes and a turn's end apart), newest first, each with `person`'s marks: read by
    /// their own index, never past them, whatever else the tree has done.
    pub fn activity_reach(&self, tree_id: &str, person: &str, limit: usize) -> Result<Vec<ActRow>, DbError> {
        let sql = format!(
            "SELECT e.seq, e.ts, e.handle, e.act, e.act_key, m.seen_at IS NOT NULL, COALESCE(m.archived, 0) FROM events e
             LEFT JOIN activity_marks m ON m.seq = e.seq AND m.person = ?2
             WHERE e.tree_id = ?1 AND e.act IN {LISTED} ORDER BY e.seq DESC LIMIT ?3"
        );
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![tree_id, person, limit as i64], act_row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The newest event of `act` about each of `keys` in `tree_id` (what is still asked of a
    /// person, or still on the host, however far back), with `person`'s marks.
    pub fn activity_by_keys(&self, tree_id: &str, person: &str, act: &str, keys: &[&str]) -> Result<Vec<ActRow>, DbError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached(
            "SELECT e.seq, e.ts, e.handle, e.act, e.act_key, m.seen_at IS NOT NULL, COALESCE(m.archived, 0) FROM events e
             LEFT JOIN activity_marks m ON m.seq = e.seq AND m.person = ?2
             WHERE e.tree_id = ?1 AND e.act_key = ?3 AND e.act = ?4 ORDER BY e.seq DESC LIMIT 1",
        )?;
        let mut out = Vec::new();
        for key in keys {
            if let Some(row) = stmt.query_row(params![tree_id, person, key, act], act_row).optional()? {
                out.push(row);
            }
        }
        Ok(out)
    }

    /// Pin `name`'s changes in a row, where its newest event is one of them: the newest, how
    /// many changes the run has, and of them those after the newest `person` has seen (and
    /// where those begin).
    pub fn pin_run(&self, tree_id: &str, person: &str, name: &str) -> Result<Option<PinRun>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let head = c
            .prepare_cached(
                "SELECT e.seq, e.ts, e.handle, e.act, e.act_key, m.seen_at IS NOT NULL, COALESCE(m.archived, 0), COALESCE(e.act_n, 1), COALESCE(e.act_from, e.seq), e.act_by, COALESCE(e.act_by_from, e.seq) FROM events e
                 LEFT JOIN activity_marks m ON m.seq = e.seq AND m.person = ?2
                 WHERE e.tree_id = ?1 AND e.act_key = ?3 AND e.act IN ('pin', 'pin_changed') ORDER BY e.seq DESC LIMIT 1",
            )?
            .query_row(params![tree_id, person, name], |r| Ok((act_row(r)?, r.get::<_, i64>(7)?, r.get::<_, i64>(8)?, r.get::<_, Option<String>>(9)?, r.get::<_, i64>(10)?)))
            .optional()?;
        let Some((head, total, from, by, by_from)) = head.filter(|(h, ..)| h.act == act::PIN_CHANGED) else { return Ok(None) };
        // (Seen up to its newest seen: what came after is news, however many.)
        let seen: Option<(i64, i64)> = c
            .prepare_cached(
                "SELECT e.seq, COALESCE(e.act_n, 1) FROM events e JOIN activity_marks m ON m.seq = e.seq AND m.person = ?2 AND m.seen_at IS NOT NULL
                 WHERE e.tree_id = ?1 AND e.act_key = ?3 AND e.act = 'pin_changed' AND e.seq >= ?4 ORDER BY e.seq DESC LIMIT 1",
            )?
            .query_row(params![tree_id, person, name, from], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let (seen_seq, seen_n) = seen.unwrap_or((from - 1, 0));
        let unseen_from: Option<i64> = if seen_seq >= head.seq as i64 {
            None
        } else {
            c.prepare_cached("SELECT seq FROM events WHERE tree_id = ?1 AND act_key = ?2 AND act = 'pin_changed' AND seq > ?3 ORDER BY seq LIMIT 1")?.query_row(params![tree_id, name, seen_seq], |r| r.get(0)).optional()?
        };
        Ok(Some(PinRun { head, total: total.max(1) as u64, from: from as u64, by, by_from: by_from as u64, unseen: (total - seen_n).max(0) as u64, unseen_from: unseen_from.map(|s| s as u64) }))
    }

    /// How far an older database's reading for Activity has come, where one is under way:
    /// events read, of how many. `None` where its events are all read (or it had none to).
    pub fn activity_filling(&self) -> Option<(u64, u64)> {
        use std::sync::atomic::Ordering::Acquire;
        let end = self.fill_end.load(Acquire);
        if end == 0 {
            return None;
        }
        let (first, next) = (self.fill_first.load(Acquire), self.fill_next.load(Acquire));
        Some(((next - first).max(0) as u64, (end - first + 1).max(1) as u64))
    }

    /// One step of an older database's reading for Activity: the next `batch` events made
    /// what they are to it, and where the reading stands kept with them, in one transaction
    /// (so a daemon ended between two goes on from the last, never from nothing and never
    /// past what it read). After the last, the pin changes written meanwhile are counted into
    /// their runs again and the reading is said done. Whether more is left.
    pub fn fill_activity_step(&self, state: &mut FillState, batch: u64) -> Result<bool, DbError> {
        use std::sync::atomic::Ordering::{Acquire, Release};
        let (next, end) = (self.fill_next.load(Acquire), self.fill_end.load(Acquire));
        if end == 0 {
            return Ok(false);
        }
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let hi = (next + batch.max(1) as i64 - 1).min(end);
        let tx = write_tx(&c)?;
        fill_batch(&tx, state, next, hi)?;
        let done = hi >= end;
        if done {
            fill_runs_after(&tx, end)?;
            tx.execute("DELETE FROM daemon_meta WHERE key IN (?1, ?2, ?3)", params![FILL_FIRST, FILL_NEXT, FILL_END])?;
        } else {
            tx.execute("UPDATE daemon_meta SET value = ?2 WHERE key = ?1", params![FILL_NEXT, (hi + 1).to_string()])?;
        }
        tx.commit()?;
        if done {
            self.fill_end.store(0, Release);
            self.fill_next.store(0, Release);
            self.fill_first.store(0, Release);
        } else {
            self.fill_next.store(hi + 1, Release);
        }
        Ok(!done)
    }

    /// Events `seqs` of `tree_id`, whole (what a page shows of them). Read under the lock,
    /// made into events after it.
    pub fn events_by_seqs(&self, tree_id: &str, seqs: &[u64]) -> Result<Vec<ArmadaEvent>, DbError> {
        type Raw = (i64, i64, String, Option<String>, Option<String>, String, String, String, Option<String>);
        let raw: Vec<Raw> = {
            let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = c.prepare_cached("SELECT seq, ts, tree_id, agent_id, handle, kind, summary, payload_json, last_message FROM events WHERE seq = ?1 AND tree_id = ?2")?;
            let mut out = Vec::with_capacity(seqs.len());
            for seq in seqs {
                if let Some(row) = stmt.query_row(params![*seq as i64, tree_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))).optional()? {
                    out.push(row);
                }
            }
            out
        };
        Ok(raw
            .into_iter()
            .map(|(seq, ts, tree_id, agent_id, handle, kind, summary, payload, last_message)| ArmadaEvent {
                seq: seq as u64,
                ts,
                tree_id,
                agent_id,
                handle,
                kind: serde_json::from_str(&kind).unwrap_or(EventKind::Unknown),
                summary,
                payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
                last_message,
            })
            .collect())
    }

    /// The `approval_resolved` event for `approval_id` after `after_seq` (Auto Approve,
    /// allow rule, or an agent's answer, which has no `act_key` of a person's). Uses
    /// `idx_events_agent_seq` where `agent_id` is present, else `idx_events_tree_seq`,
    /// bounded to the next 50 events so it never scans a large history.
    pub fn approval_resolution(&self, tree_id: &str, agent_id: Option<&str>, after_seq: u64, approval_id: &str) -> Result<Option<ArmadaEvent>, DbError> {
        let kind = serde_json::to_string(&EventKind::ApprovalResolved).unwrap_or_else(|_| "\"approval_resolved\"".into());
        let rows: Vec<ArmadaEvent> = {
            let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(aid) = agent_id {
                let mut stmt = c.prepare_cached(
                    "SELECT seq, ts, tree_id, agent_id, handle, kind, summary, payload_json, last_message FROM events
                     WHERE agent_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT 50",
                )?;
                stmt.query_map(params![aid, after_seq as i64], event_of)?.collect::<Result<Vec<_>, _>>()?
            } else {
                let mut stmt = c.prepare_cached(
                    "SELECT seq, ts, tree_id, agent_id, handle, kind, summary, payload_json, last_message FROM events
                     WHERE tree_id = ?1 AND seq > ?2 AND kind = ?3 ORDER BY seq ASC LIMIT 50",
                )?;
                stmt.query_map(params![tree_id, after_seq as i64, kind], event_of)?.collect::<Result<Vec<_>, _>>()?
            }
        };
        Ok(rows.into_iter().find(|ev| ev.tree_id == tree_id && ev.kind == EventKind::ApprovalResolved && ev.payload.get("approval_id").and_then(|v| v.as_str()) == Some(approval_id)))
    }

    /// The tree's agents as a list of what happened needs them: each one's handle, its lead,
    /// its role, its state, what it waits for, its last words; never its whole record.
    pub fn agents_now(&self, tree_id: &str) -> Result<Vec<AgentNow>, DbError> {
        type Raw = (String, String, Option<String>, Option<String>, String, String, Option<String>, Option<i64>);
        let raw: Vec<Raw> = {
            let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = c.prepare_cached(
                "SELECT agent_id, handle, json_extract(manifest_json, '$.parent_handle'), json_extract(manifest_json, '$.role'), state_json, wait_state_json, last_message,
                        json_extract(lineage_json, '$.unsure.at_ms')
                 FROM agents WHERE tree_id = ?1 AND pruned = 0",
            )?;
            stmt.query_map(params![tree_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?.collect::<Result<Vec<_>, _>>()?
        };
        Ok(raw
            .into_iter()
            .map(|(agent_id, handle, parent, role, state, wait, last_message, unsure_at_ms)| AgentNow {
                agent_id,
                handle,
                parent,
                role,
                state: serde_json::from_str(&state).unwrap_or_default(),
                wait_state: serde_json::from_str(&wait).unwrap_or_default(),
                last_message,
                unsure_at_ms,
            })
            .collect())
    }

    /// The ids of `tree_id`'s entries under the Status Board's Decisions for Owner.
    pub fn decision_ids(&self, tree_id: &str) -> Result<std::collections::HashSet<String>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached("SELECT id FROM board WHERE tree_id = ?1 AND section = ?2")?;
        let ids = stmt.query_map(params![tree_id, BoardSection::DecisionsForOwner.as_str()], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// The ids of the files of `tree_id` still on the host.
    pub fn delivery_ids_of(&self, tree_id: &str) -> Result<std::collections::HashSet<String>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached("SELECT item_id FROM deliveries WHERE tree_id = ?1")?;
        let ids = stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// The names of `tree_id`'s pins.
    pub fn pin_names(&self, tree_id: &str) -> Result<std::collections::HashSet<String>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached("SELECT name FROM pins WHERE tree_id = ?1")?;
        let names = stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?;
        Ok(names)
    }

    /// The asks of `tree_id`'s pins that stand now, each `ask_id` with its why as it is now
    /// (asked again, the words changed): read from inside each pin, never the pin whole.
    pub fn pin_asks(&self, tree_id: &str) -> Result<HashMap<String, String>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached(
            "SELECT json_extract(pin_json, '$.attention.ask_id'), json_extract(pin_json, '$.attention.why') FROM pins WHERE tree_id = ?1 AND json_extract(pin_json, '$.attention.ask_id') IS NOT NULL",
        )?;
        let asking: Vec<(String, String)> = stmt.query_map(params![tree_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?.collect::<Result<_, _>>()?;
        // (And each that told the person what a pin waits on, while one of those still
        // waits: its words the event's. An ask its agent's `--attention` took over is said
        // in the ask's words, which come after.)
        let mut told = c.prepare_cached("SELECT DISTINCT t.value FROM pins, json_each(pins.pin_json, '$.waits.told') AS t WHERE pins.tree_id = ?1 AND t.value != ''")?;
        let mut asks: HashMap<String, String> = told.query_map(params![tree_id], |r| r.get::<_, String>(0))?.map(|id| id.map(|id| (id, String::new()))).collect::<Result<_, _>>()?;
        asks.extend(asking);
        Ok(asks)
    }

    /// Pins of `kinds` that say nothing of what they wait on ([`olo_armada_proto::PinInfo::waits`]):
    /// kept by a daemon from before it was counted, or waiting on nothing.
    pub fn pins_of_kinds_uncounted(&self, kinds: &[&str]) -> Result<Vec<olo_armada_proto::PinInfo>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT pin_json FROM pins WHERE json_extract(pin_json, '$.waits') IS NULL AND json_extract(pin_json, '$.kind') IN (SELECT value FROM json_each(?1))")?;
        let rows = stmt.query_map(params![serde_json::to_string(kinds)?], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter_map(|json| serde_json::from_str(json).ok()).collect())
    }

    /// Pins with a press on one of their items (a grid's row, a tick) that says nothing of
    /// whether its item was acted on (`PinPress::acted`), every project's: read as the
    /// daemon starts.
    pub fn pins_with_items_unacted(&self) -> Result<Vec<olo_armada_proto::PinInfo>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare(
            "SELECT pin_json FROM pins WHERE EXISTS (SELECT 1 FROM json_each(pin_json, '$.presses') AS p \
             WHERE (json_extract(p.value, '$.row') IS NOT NULL OR json_extract(p.value, '$.ticked') IS NOT NULL) AND json_extract(p.value, '$.acted') IS NULL)",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter_map(|json| serde_json::from_str(json).ok()).collect())
    }

    /// Pins that wait on the person ([`olo_armada_proto::PinInfo::waits`]), every project's.
    pub fn pins_waiting(&self) -> Result<Vec<olo_armada_proto::PinInfo>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT pin_json FROM pins WHERE json_extract(pin_json, '$.waits') IS NOT NULL")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter_map(|json| serde_json::from_str(json).ok()).collect())
    }

    /// How many pins of each project want the person ([`olo_armada_proto::PinInfo::wants_person`]):
    /// its agent asks, or it waits on them.
    pub fn pins_wanting_by_tree(&self) -> Result<HashMap<String, usize>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached(
            "SELECT tree_id, COUNT(*) FROM pins WHERE json_extract(pin_json, '$.attention') IS NOT NULL OR json_extract(pin_json, '$.waits') IS NOT NULL GROUP BY tree_id",
        )?;
        let counts = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.map(|r| r.map(|(t, n)| (t, usize::try_from(n).unwrap_or(0)))).collect::<Result<_, _>>()?;
        Ok(counts)
    }

    /// `person`'s marks put on events `seqs` of `tree_id` (any of another tree's left alone):
    /// seen or not, archived or not, where given. How many were marked.
    pub fn mark_activity(&self, tree_id: &str, person: &str, seqs: &[u64], seen: Option<bool>, archived: Option<bool>) -> Result<usize, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = write_tx(&c)?;
        let now = now_ms();
        let mut marked = 0;
        // (A pin's changes in a row are one item, marked on its newest: made new again, the
        // whole run is.)
        let mut seqs = seqs.to_vec();
        if seen == Some(false) {
            let mut run = tx.prepare_cached(
                "SELECT r.seq FROM events h JOIN events r ON r.tree_id = h.tree_id AND r.act_key = h.act_key AND r.act = 'pin_changed' AND r.seq >= COALESCE(h.act_from, h.seq) AND r.seq < h.seq
                 WHERE h.seq = ?1 AND h.tree_id = ?2 AND h.act = 'pin_changed'",
            )?;
            let mut more = Vec::new();
            for seq in &seqs {
                more.extend(run.query_map(params![*seq as i64, tree_id], |r| r.get::<_, i64>(0))?.filter_map(Result::ok).map(|s| s as u64));
            }
            drop(run);
            seqs.extend(more);
        }
        // (A turn's end told again (`corrects`) is that turn's end: a mark put on the one
        // before, by an app that listed it before the second came, is put on the second too,
        // and on one that corrects that. The second is its agent's next turn's end, so each
        // marked is looked past once, by its key's index, in one statement.)
        {
            let mut again = tx.prepare_cached(
                "SELECT c.seq FROM json_each(?1) j JOIN events h ON h.seq = j.value AND h.tree_id = ?2 AND h.act = 'idle'
                 JOIN events c ON c.seq = (SELECT MIN(n.seq) FROM events n WHERE n.tree_id = h.tree_id AND n.act_key = h.act_key AND n.seq > h.seq AND n.act = 'idle')
                 WHERE json_extract(c.payload_json, '$.corrects') = h.seq",
            )?;
            let mut asked = seqs.clone();
            while !asked.is_empty() {
                let found: Vec<u64> = again.query_map(params![serde_json::to_string(&asked)?, tree_id], |r| r.get::<_, i64>(0))?.filter_map(Result::ok).map(|s| s as u64).collect();
                asked = found.into_iter().filter(|s| !seqs.contains(s)).collect();
                seqs.extend(&asked);
            }
        }
        for seq in &seqs {
            marked += tx.execute(
                "INSERT INTO activity_marks(seq, person, tree_id, seen_at, archived)
                 SELECT seq, ?2, tree_id, NULL, 0 FROM events WHERE seq = ?1 AND tree_id = ?3
                 ON CONFLICT(seq, person) DO NOTHING",
                params![*seq as i64, person, tree_id],
            )?;
            if let Some(seen) = seen {
                tx.execute("UPDATE activity_marks SET seen_at = ?3 WHERE seq = ?1 AND person = ?2 AND tree_id = ?4", params![*seq as i64, person, seen.then_some(now), tree_id])?;
            }
            if let Some(archived) = archived {
                tx.execute("UPDATE activity_marks SET archived = ?3 WHERE seq = ?1 AND person = ?2 AND tree_id = ?4", params![*seq as i64, person, archived as i64, tree_id])?;
            }
        }
        tx.commit()?;
        Ok(marked)
    }

    pub fn list_events_since(&self, tree_id: &str, since_seq: u64, kinds: &[EventKind], limit: usize) -> Result<Vec<ArmadaEvent>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let limit = if limit == 0 { 200 } else { limit.min(1000) } as i64;
        if kinds.is_empty() {
            let mut stmt = c.prepare(
                "SELECT seq, ts, tree_id, agent_id, handle, kind, summary, payload_json, last_message
                 FROM events WHERE tree_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3",
            )?;
            let rows = stmt
                .query_map(params![tree_id, since_seq as i64, limit], |r| {
                    let kind_s: String = r.get(5)?;
                    let payload_s: String = r.get(7)?;
                    Ok(ArmadaEvent {
                        seq: r.get::<_, i64>(0)? as u64,
                        ts: r.get(1)?,
                        tree_id: r.get(2)?,
                        agent_id: r.get(3)?,
                        handle: r.get(4)?,
                        kind: serde_json::from_str(&kind_s).unwrap_or(EventKind::DaemonNotice),
                        summary: r.get(6)?,
                        payload: serde_json::from_str(&payload_s).unwrap_or(serde_json::Value::Null),
                        last_message: r.get(8)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(rows);
        }

        // Filter `kinds` directly inside SQL BEFORE LIMIT so cursor progression can never stall.
        let mut kind_strs: Vec<String> = Vec::with_capacity(kinds.len());
        for k in kinds {
            kind_strs.push(serde_json::to_string(k)?);
        }
        let placeholders: Vec<String> = (0..kind_strs.len()).map(|i| format!("?{}", i + 3)).collect();
        let limit_idx = kind_strs.len() + 3;
        let sql = format!(
            "SELECT seq, ts, tree_id, agent_id, handle, kind, summary, payload_json, last_message
             FROM events WHERE tree_id = ?1 AND seq > ?2 AND kind IN ({}) ORDER BY seq ASC LIMIT ?{limit_idx}",
            placeholders.join(",")
        );
        let mut param_vals: Vec<rusqlite::types::Value> = Vec::with_capacity(kind_strs.len() + 3);
        param_vals.push(rusqlite::types::Value::Text(tree_id.to_owned()));
        param_vals.push(rusqlite::types::Value::Integer(since_seq as i64));
        for ks in kind_strs {
            param_vals.push(rusqlite::types::Value::Text(ks));
        }
        param_vals.push(rusqlite::types::Value::Integer(limit));
        let mut stmt = c.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(param_vals), |r| {
                let kind_s: String = r.get(5)?;
                let payload_s: String = r.get(7)?;
                Ok(ArmadaEvent {
                    seq: r.get::<_, i64>(0)? as u64,
                    ts: r.get(1)?,
                    tree_id: r.get(2)?,
                    agent_id: r.get(3)?,
                    handle: r.get(4)?,
                    kind: serde_json::from_str(&kind_s).unwrap_or(EventKind::DaemonNotice),
                    summary: r.get(6)?,
                    payload: serde_json::from_str(&payload_s).unwrap_or(serde_json::Value::Null),
                    last_message: r.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn latest_seq(&self, tree_id: &str) -> Result<u64, DbError> {
        let c = self.conn.lock().unwrap();
        let seq: Option<i64> = c.query_row("SELECT MAX(seq) FROM events WHERE tree_id = ?1", params![tree_id], |r| r.get(0)).optional()?.flatten();
        Ok(seq.unwrap_or(0) as u64)
    }

    pub fn get_role_cursor(&self, tree_id: &str, role: &str) -> Result<u64, DbError> {
        let c = self.conn.lock().unwrap();
        let seq: Option<i64> = c.query_row("SELECT last_seq FROM cursors WHERE tree_id = ?1 AND role = ?2", params![tree_id, role], |r| r.get(0)).optional()?;
        Ok(seq.unwrap_or(0) as u64)
    }

    pub fn set_role_cursor(&self, tree_id: &str, role: &str, seq: u64) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO cursors(tree_id, role, last_seq, updated_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(tree_id, role) DO UPDATE SET last_seq=excluded.last_seq, updated_at=excluded.updated_at",
            params![tree_id, role, seq as i64, now_ms()],
        )?;
        Ok(())
    }

    // ---- Per-Agent Durable Inbox (with Pinned Items) ----

    /// An inbox entry of `kind` for an agent, kept; or, `given`, given now by that road
    /// (whoever adds it is giving it now).
    #[allow(clippy::too_many_arguments)]
    pub fn add_inbox_entry(&self, tree_id: &str, handle: &str, body: &str, envelope: &MessageEnvelope, pinned: bool, kind: InboxKind, given: Option<DeliveryRoad>) -> Result<InboxItem, DbError> {
        self.add_entry_of(tree_id, handle, body, envelope, pinned, kind, given, &EntryOf::default())
    }

    /// [`Db::add_inbox_entry`], with what an entry that isn't a plain message is ([`EntryOf`]).
    #[allow(clippy::too_many_arguments)]
    pub fn add_entry_of(&self, tree_id: &str, handle: &str, body: &str, envelope: &MessageEnvelope, pinned: bool, kind: InboxKind, given: Option<DeliveryRoad>, of: &EntryOf) -> Result<InboxItem, DbError> {
        Self::add_entry_in(&self.conn.lock().unwrap(), tree_id, handle, body, envelope, pinned, kind, given, of)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_entry_in(c: &Connection, tree_id: &str, handle: &str, body: &str, envelope: &MessageEnvelope, pinned: bool, kind: InboxKind, given: Option<DeliveryRoad>, of: &EntryOf) -> Result<InboxItem, DbError> {
        let created_at = now_ms();
        let item = InboxItem {
            id: of.account_notice.clone().unwrap_or_else(new_id),
            tree_id: tree_id.to_owned(),
            agent_handle: handle.to_owned(),
            pinned,
            body: body.to_owned(),
            envelope: envelope.clone(),
            created_at,
            delivered_at: (given.is_some() || of.kept_only).then_some(created_at),
            consumed_at: None,
            last_given_at: None,
            edited_at: None,
            kind,
            via: given,
            kept_because: None,
            reminder_of: of.reminder_of.clone(),
            after_compaction: of.after_compaction,
            words_by: of.words_by.clone(),
            files: of.files.clone(),
            about: of.about.clone(),
        };
        // (Its place in the queue is its row's: entries made in one millisecond keep the
        // order they were made in, `ORDER BY created_at, rowid`.)
        c.execute(
            "INSERT INTO inbox(id, tree_id, agent_handle, pinned, body, envelope_json, created_at, delivered_at, consumed_at, kind, via, reminder_of, after_compaction, words_by, files, about, from_bar, drain_notice)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                item.id,
                item.tree_id,
                item.agent_handle,
                if pinned { 1 } else { 0 },
                item.body,
                serde_json::to_string(&item.envelope)?,
                item.created_at,
                item.delivered_at,
                inbox_kind_str(kind),
                given.map(DeliveryRoad::as_str),
                item.reminder_of,
                if item.after_compaction { 1 } else { 0 },
                item.words_by.as_ref().map(serde_json::to_string).transpose()?,
                (!item.files.is_empty()).then(|| serde_json::to_string(&item.files)).transpose()?,
                item.about,
                of.from_bar,
                of.drain_notice
            ],
        )?;
        Ok(item)
    }

    /// Keep the daemon's request in history with no delivery road, as for
    /// a reminder kept without Give Now. A typed line still awaiting
    /// confirmation must not put the request back after the run ends.
    pub(super) fn retire_drain_notice(&self, tree: &str, handle: &str) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE inbox SET delivered_at = ?3, via = NULL, handing = 0
             WHERE tree_id = ?1 AND agent_handle = ?2 AND drain_notice = 1 AND (delivered_at IS NULL OR handing = 1)",
            params![tree, handle, now_ms()],
        )?;
        Ok(())
    }

    /// Save the replacement and its first message together. Standing reminders the
    /// message includes stay pinned. Their old queue entries are kept for reference
    /// and stop waiting to be given separately.
    pub(super) fn commit_handover(
        &self, agent: &StoredAgent, envelope: &MessageEnvelope, body: impl FnOnce(&[&InboxItem]) -> String,
        replace: impl FnOnce(&mut StoredAgent),
    ) -> Result<(StoredAgent, InboxItem), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = write_tx(&c)?;
        let (tree, handle) = (agent.manifest.tree_id.as_str(), agent.manifest.handle.as_str());
        let mut now = read_agent(&tx, tree, handle)?;
        if now.agent_id != agent.agent_id || now.manifest != agent.manifest || now.lineage.conversation_id != agent.lineage.conversation_id || now.lineage.unsure != agent.lineage.unsure {
            return Err(DbError::Exists("the agent’s entry or conversation changed while it stopped. Review it and try again".into()));
        }
        let reminders = read_inbox(&tx, tree, handle, true)?;
        let reminders: Vec<_> = reminders.iter().filter(|item| item.kind == InboxKind::Reminder).collect();
        let body = body(&reminders);
        let item = Self::add_entry_in(&tx, tree, handle, &body, envelope, false, InboxKind::HarnessHandover, None, &EntryOf::default())?;
        for reminder in reminders {
            tx.execute(
                "UPDATE inbox SET delivered_at = ?1 WHERE tree_id = ?2 AND agent_handle = ?3 AND kind = 'reminder' AND delivered_at IS NULL AND (id = ?4 OR reminder_of = ?4)",
                params![item.created_at, tree, handle, reminder.id],
            )?;
        }
        // Older project imports duplicated the agents table in the manifest.
        // Drop that stale copy in the same transaction as the replacement.
        tx.execute(
            "UPDATE trees SET manifest_json = json_remove(manifest_json, '$.agents')
             WHERE tree_id = ?1 AND json_array_length(manifest_json, '$.agents') > 0",
            [tree],
        )?;
        replace(&mut now);
        now.updated_at = write_agent(&tx, &now, self.save_time())?;
        tx.commit()?;
        Ok((now, item))
    }

    pub(super) fn handover_pending(&self, tree: &str, handle: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(c.prepare_cached("SELECT 1 FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2 AND kind = 'harness_handover' AND (delivered_at IS NULL OR handing = 1)")?.exists(params![tree, handle])?)
    }

    /// Record a road that passed over the queue without marking any message as given.
    pub(super) fn note_inbox_deferral(&self, tree_id: &str, handle: &str, reason: KeptBecause) -> Result<(), DbError> {
        let reason = serde_json::to_string(&reason)?;
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        c.execute("UPDATE inbox SET kept_because = ?3 WHERE tree_id = ?1 AND agent_handle = ?2 AND delivered_at IS NULL AND kept_because IS NOT ?3", params![tree_id, handle, reason])?;
        Ok(())
    }

    /// What a road takes from the head of `handle`'s queue, marked as given by it in the
    /// same transaction: every entry kept, in the order sent, as far as `may(entry)` allows
    /// (an entry the road can't give stops it there: nothing behind it goes first). Two
    /// roads asking at once take each entry once.
    pub fn take_kept(&self, tree_id: &str, handle: &str, road: DeliveryRoad, may: impl Fn(&InboxItem) -> bool) -> Result<Vec<InboxItem>, DbError> {
        self.take_kept_of(tree_id, handle, road, |_| true, may)
    }

    /// [`Self::take_kept`] of the entries `of` picks: the others are passed over, kept where
    /// they are, in their order (a person's own messages given at an agent's out-of-quota
    /// line, what else waits left waiting).
    pub fn take_kept_of(&self, tree_id: &str, handle: &str, road: DeliveryRoad, of: impl Fn(&InboxItem) -> bool, may: impl Fn(&InboxItem) -> bool) -> Result<Vec<InboxItem>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        // (What is kept for it, where `of` picks any: at every turn's end and every hook's
        // wait mostly nothing is. `may` is asked under the lock alone: it counts what it
        // allows.)
        let look = |c: &Connection| -> Result<Option<Vec<InboxItem>>, DbError> {
            let mut kept = self.deliverable(c, tree_id, handle)?;
            if let Some(first) = kept.first().filter(|first| first.kind == InboxKind::HarnessHandover) {
                // Its own turn. Another road must wait until the first has
                // handed it over, or has put it back for another try.
                if first.delivered_at.is_some() {
                    return Ok(None);
                }
                kept.truncate(1);
            }
            Ok(kept.iter().any(&of).then_some(kept))
        };
        let Some((tx, kept)) = look_lock_look(&c, look)? else { return Ok(Vec::new()) };
        let now = now_ms();
        let mut taken = Vec::new();
        for mut item in kept {
            if !of(&item) {
                continue;
            }
            if !may(&item) {
                break;
            }
            tx.execute("UPDATE inbox SET delivered_at = ?1, via = ?2, handing = 1 WHERE id = ?3", params![now, road.as_str(), item.id])?;
            item.delivered_at = Some(now);
            item.via = Some(road);
            taken.push(item);
        }
        tx.commit()?;
        Ok(taken)
    }

    /// Entries given by a road put back in the queue, where they were (what was handed
    /// over wasn't taken: a typed line its hook never answered, a waiter ended first).
    pub fn put_back(&self, ids: &[String]) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            c.execute("UPDATE inbox SET delivered_at = NULL, via = NULL, handing = 0 WHERE id = ?1 AND (drain_notice = 0 OR handing = 1)", params![id])?;
        }
        Ok(())
    }

    /// Entries a road took known given ([`Self::take_kept`]): no longer put back by a daemon
    /// that starts after this one ends.
    pub fn confirm_given(&self, ids: &[String]) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            c.execute("UPDATE inbox SET handing = 0 WHERE id = ?1", params![id])?;
        }
        Ok(())
    }

    /// What a road had taken and an earlier daemon never knew given (it ended between: a
    /// hook's answer not yet written, a line typed and not yet seen taken), put back in the
    /// queue where it was: the agents it was for, each once.
    pub fn put_back_unconfirmed(&self) -> Result<Vec<(String, String)>, DbError> {
        self.put_back_unconfirmed_except(&[])
    }

    /// A paste still in an adopted composer keeps its place until Return.
    pub(crate) fn put_back_unconfirmed_except(&self, drafts: &[String]) -> Result<Vec<(String, String)>, DbError> {
        let drafts = serde_json::to_string(drafts)?;
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let agents = {
            let mut stmt = c.prepare("SELECT DISTINCT tree_id, agent_handle FROM inbox WHERE handing = 1 AND id NOT IN (SELECT value FROM json_each(?1))")?;
            stmt.query_map([&drafts], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?
        };
        c.execute("UPDATE inbox SET delivered_at = NULL, via = NULL, handing = 0 WHERE handing = 1 AND id NOT IN (SELECT value FROM json_each(?1))", [&drafts])?;
        Ok(agents)
    }

    /// Check every id in an adopted Return before confirming any of
    /// them. An entry still waiting for its first paste cannot belong.
    pub(crate) fn adopted_return(&self, tree: &str, handle: &str, ids: &[String]) -> Result<Option<Vec<InboxItem>>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare(&format!("SELECT {INBOX_COLUMNS}, handing FROM inbox WHERE id = ?1 AND tree_id = ?2 AND agent_handle = ?3 AND delivered_at IS NOT NULL AND via = 'typed'"))?;
        let mut pending = Vec::new();
        for id in ids {
            let Some((item, handing)) = stmt.query_row(params![id, tree, handle], |r| Ok((inbox_row(r, unknown_sender)?, r.get::<_, bool>("handing")?))).optional()? else {
                return Ok(None);
            };
            if handing {
                pending.push(item);
            }
        }
        Ok(Some(pending))
    }

    /// The entries of these ids, as they are now, in the queue's order.
    pub fn list_inbox_ids(&self, ids: &[String]) -> Result<Vec<InboxItem>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare(&format!("SELECT {INBOX_COLUMNS} FROM inbox WHERE id = ?1"))?;
        let mut found = Vec::new();
        for id in ids {
            if let Some(item) = stmt.query_row(params![id], |r| inbox_row(r, unknown_sender)).optional()? {
                found.push(item);
            }
        }
        found.sort_by_key(|i| i.created_at);
        Ok(found)
    }

    /// Of `ids`, those still in `inbox` and not yet delivered or consumed.
    pub fn undelivered_inbox_ids(&self, ids: &[String]) -> Result<std::collections::HashSet<String>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached("SELECT 1 FROM inbox WHERE id = ?1 AND delivered_at IS NULL AND consumed_at IS NULL")?;
        let mut kept = std::collections::HashSet::new();
        for id in ids {
            if stmt.query_row(params![id], |_| Ok(())).optional()?.is_some() {
                kept.insert(id.clone());
            }
        }
        Ok(kept)
    }

    /// Latest event sequence number for each `agent_id` among events showing the agent moved
    /// past a stall (delivery, state change, turn end, box, exit, restart, or a newer
    /// unknown-screen stall). Scans `idx_events_agent_seq` in descending order.
    pub fn latest_agent_move_seqs(&self, agent_ids: &[String]) -> Result<HashMap<String, u64>, DbError> {
        const KINDS: &[EventKind] = &[
            EventKind::MessageGiven,
            EventKind::MessageConsumed,
            EventKind::AgentStarted,
            EventKind::AgentExited,
            EventKind::StateChanged,
            EventKind::AgentIdle,
            EventKind::AgentDone,
            EventKind::ApprovalNeeded,
            EventKind::QuestionNeeded,
            EventKind::ResumeMismatch,
            EventKind::CutOff,
        ];
        let kind_json: Vec<String> = KINDS.iter().map(serde_json::to_string).collect::<Result<_, _>>()?;
        let daemon_notice = serde_json::to_string(&EventKind::DaemonNotice)?;
        let marks: Vec<String> = (0..kind_json.len()).map(|i| format!("?{}", i + 2)).collect();
        let dn_idx = kind_json.len() + 2;
        let sql = format!(
            "SELECT seq FROM events WHERE agent_id = ?1 \
             AND (kind IN ({}) OR (kind = ?{dn_idx} AND json_extract(payload_json, '$.unknown_screen_hold') = 1)) \
             ORDER BY seq DESC LIMIT 1",
            marks.join(",")
        );
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached(&sql)?;
        let mut out = HashMap::new();
        for agent_id in agent_ids {
            let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(kind_json.len() + 2);
            values.push(agent_id.clone().into());
            values.extend(kind_json.iter().cloned().map(rusqlite::types::Value::from));
            values.push(daemon_notice.clone().into());
            if let Some(seq) = stmt.query_row(rusqlite::params_from_iter(values), |r| r.get::<_, i64>(0)).optional()? {
                out.insert(agent_id.clone(), seq as u64);
            }
        }
        Ok(out)
    }

    fn deliverable(&self, c: &Connection, tree: &str, handle: &str) -> Result<Vec<InboxItem>, DbError> {
        let mut rows = queued_inbox(c, tree, handle)?;
        if !rows.is_empty() && self.account_holds.get().is_some() {
            let agent = read_agent(c, tree, handle)?;
            if handoff::blocked(c, &agent)? {
                rows.retain(|item| item.id.starts_with("account-"));
            }
        }
        Ok(rows)
    }

    pub(crate) fn command_blocked(&self, tree: &str, holder: &str) -> bool {
        if self.account_holds.get().is_none() { return false }
        let Some((handle, _)) = holder.strip_prefix(tree).and_then(|s| s.strip_prefix('/')).and_then(|s| s.rsplit_once(':')) else { return true };
        let c = self.conn.lock().unwrap();
        read_agent(&c, tree, handle).and_then(|agent| handoff::blocked(&c, &agent)).unwrap_or(true)
    }

    pub(crate) fn account_blocked(&self, agent: &StoredAgent) -> bool {
        self.account_holds.get().is_some() && handoff::blocked(&self.conn.lock().unwrap(), agent).unwrap_or(true)
    }

    pub fn list_undelivered_inbox(&self, tree_id: &str, handle: &str) -> Result<Vec<InboxItem>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        // Keep the other rows visible for the inbox and the receipt. A road
        // taking items still waits at a handover that is being given.
        let mut rows = self.deliverable(&c, tree_id, handle)?;
        if rows.first().is_some_and(|item| item.delivered_at.is_some()) {
            rows.remove(0);
        }
        Ok(rows)
    }

    pub fn get_job(&self, job_id: &str) -> Result<Option<JobRecord>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let raw: Option<String> = c.query_row("SELECT record_json FROM jobs WHERE job_id = ?1", params![job_id], |r| r.get(0)).optional()?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn list_inbox(&self, tree_id: &str, handle: &str, pinned_only: bool) -> Result<Vec<InboxItem>, DbError> {
        read_inbox(&self.conn.lock().unwrap(), tree_id, handle, pinned_only)
    }

    /// Past messages sent by `sender` from `place` in `tree_id` (for
    /// [`olo_armada_proto::MessageBarPlace::Agent`], to `handle`), oldest first, up to `limit`
    /// (clamped to [`olo_armada_proto::MESSAGE_HISTORY_MAX`]). Pin button presses
    /// (`from_bar = 'pin_press'`, or legacy untagged rows carrying the daemon's press wording)
    /// and empty file-only bodies are excluded, and consecutive identical texts collapse to
    /// the newest entry.
    pub fn list_message_history(
        &self,
        tree_id: &str,
        place: olo_armada_proto::MessageBarPlace,
        handle: Option<&str>,
        sender: &str,
        limit: usize,
    ) -> Result<Vec<olo_armada_proto::SentMessage>, DbError> {
        let limit = limit.clamp(1, olo_armada_proto::MESSAGE_HISTORY_MAX);
        if sender.trim().is_empty() {
            return Ok(Vec::new());
        }
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<olo_armada_proto::SentMessage> = Vec::new();
        let mut push_row = |body: String, files: Option<String>| -> bool {
            if body.trim().is_empty() {
                return false;
            }
            if out.last().is_some_and(|prev| prev.text == body) {
                return false;
            }
            let files_count = files.and_then(|s| serde_json::from_str::<Vec<olo_armada_proto::EntryFile>>(&s).ok()).map_or(0, |v| u32::try_from(v.len()).unwrap_or(u32::MAX));
            out.push(olo_armada_proto::SentMessage { text: body, files: files_count });
            out.len() >= limit
        };
        match place {
            olo_armada_proto::MessageBarPlace::Agent => {
                let Some(handle) = handle.filter(|h| !h.is_empty()) else { return Ok(Vec::new()) };
                let mut stmt = c.prepare(
                    "SELECT body, files FROM inbox \
                     WHERE tree_id = ?1 AND agent_handle = ?2 AND kind = 'message' \
                       AND json_extract(envelope_json, '$.envelope') = 'human' \
                       AND json_extract(envelope_json, '$.user.handle') = ?3 \
                       AND (from_bar = ?4 OR (from_bar IS NULL AND json_extract(envelope_json, '$.place') = ?5)) \
                     ORDER BY created_at DESC, rowid DESC",
                )?;
                let mut rows = stmt.query(params![tree_id, handle, sender, place.as_str(), olo_armada_proto::PLACE_AGENT_TAB])?;
                while let Some(row) = rows.next()? {
                    if push_row(row.get(0)?, row.get(1)?) {
                        break;
                    }
                }
            }
            olo_armada_proto::MessageBarPlace::Status => {
                let status_like = format!("{}%", olo_armada_proto::PLACE_STATUS_TAB_PREFIX);
                let mut stmt = c.prepare(
                    "SELECT body, files FROM inbox \
                     WHERE tree_id = ?1 AND kind = 'message' \
                       AND json_extract(envelope_json, '$.envelope') = 'human' \
                       AND json_extract(envelope_json, '$.user.handle') = ?2 \
                       AND (from_bar = ?3 OR (from_bar IS NULL AND ( \
                           json_extract(envelope_json, '$.place') = ?4 \
                           OR json_extract(envelope_json, '$.place') LIKE ?5 \
                       ))) \
                     ORDER BY created_at DESC, rowid DESC",
                )?;
                let mut rows = stmt.query(params![tree_id, sender, place.as_str(), olo_armada_proto::PLACE_STATUS_TAB, status_like])?;
                while let Some(row) = rows.next()? {
                    if push_row(row.get(0)?, row.get(1)?) {
                        break;
                    }
                }
            }
            olo_armada_proto::MessageBarPlace::Pins => {
                let press_start = format!("{PIN_PRESS_PREFIX}%");
                let press_waiting = format!("%{PIN_PRESS_WAITING}%");
                let press_legacy_hint = format!("%{PIN_PRESS_LEGACY_HINT}%)");
                let mut stmt = c.prepare(
                    "SELECT body, files FROM inbox \
                     WHERE tree_id = ?1 AND kind = 'message' \
                       AND json_extract(envelope_json, '$.envelope') = 'human' \
                       AND json_extract(envelope_json, '$.user.handle') = ?2 \
                       AND (from_bar = ?3 OR (from_bar IS NULL \
                           AND json_extract(envelope_json, '$.place') = ?4 \
                           AND NOT (body LIKE ?5 AND (body LIKE ?6 OR body LIKE ?7)) \
                       )) \
                     ORDER BY created_at DESC, rowid DESC",
                )?;
                let mut rows = stmt.query(params![tree_id, sender, place.as_str(), olo_armada_proto::PLACE_PINS_TAB, press_start, press_waiting, press_legacy_hint])?;
                while let Some(row) = rows.next()? {
                    if push_row(row.get(0)?, row.get(1)?) {
                        break;
                    }
                }
            }
        }
        out.reverse();
        Ok(out)
    }

    /// A reminder no longer one; and a copy of it waiting in the queue, given again and not
    /// yet taken by any road, taken back with it (a person's Remove after a compaction gave
    /// its words still).
    pub fn unpin_inbox(&self, tree_id: &str, handle: &str, item_id: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap();
        let n = c.execute("UPDATE inbox SET pinned = 0 WHERE tree_id = ?1 AND agent_handle = ?2 AND id = ?3", params![tree_id, handle, item_id])?;
        if n > 0 {
            c.execute(
                "DELETE FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2 AND reminder_of = ?3 AND delivered_at IS NULL AND handing = 0",
                params![tree_id, handle, item_id],
            )?;
        }
        Ok(n > 0)
    }

    /// Agent `handle`'s reminder `item_id` (a kept inbox item), if it has one by that id.
    pub fn get_reminder(&self, tree_id: &str, handle: &str, item_id: &str) -> Result<Option<InboxItem>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(c.query_row(
            &format!("SELECT {INBOX_COLUMNS} FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2 AND id = ?3 AND pinned = 1"),
            params![tree_id, handle, item_id],
            |r| inbox_row(r, unknown_sender),
        )
        .optional()?)
    }

    /// A reminder's words changed, by `envelope`'s sender, whose they are now (whether
    /// there was one by that id).
    pub fn edit_reminder(&self, tree_id: &str, handle: &str, item_id: &str, body: &str, envelope: &MessageEnvelope) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let env = serde_json::to_string(envelope)?;
        let n = c.execute(
            "UPDATE inbox SET body = ?4, envelope_json = ?5, edited_at = ?6 WHERE tree_id = ?1 AND agent_handle = ?2 AND id = ?3 AND pinned = 1",
            params![tree_id, handle, item_id, body, env, now_ms()],
        )?;
        Ok(n > 0)
    }

    /// Entry `item_id`'s words made `body`, where no road has taken it yet: whether none had
    /// (under the lock a road takes it under, so never words half handed over).
    pub fn amend_kept(&self, item_id: &str, body: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(c.execute("UPDATE inbox SET body = ?2 WHERE id = ?1 AND delivered_at IS NULL", params![item_id, body])? > 0)
    }

    /// Reminders `ids` were given again now.
    pub fn mark_reminders_given(&self, ids: &[String]) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        for id in ids {
            c.execute("UPDATE inbox SET last_given_at = ?2 WHERE id = ?1", params![id, now])?;
        }
        Ok(())
    }

    fn count_pinned_inbox(&self, tree_id: &str, handle: &str) -> Result<usize, DbError> {
        let c = self.conn.lock().unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2 AND pinned = 1", params![tree_id, handle], |r| r.get(0))?;
        Ok(n as usize)
    }

    // ---- Tree Status Board ----

    pub fn list_board(&self, tree_id: &str) -> Result<Vec<BoardEntry>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare(&format!("SELECT {BOARD_COLUMNS} FROM board WHERE tree_id = ?1 ORDER BY updated_at DESC"))?;
        let rows = stmt.query_map(params![tree_id], board_row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn add_board_entry(&self, tree_id: &str, section: BoardSection, text: &str, owner: Option<&str>, by: &BoardBy<'_>) -> Result<BoardEntry, DbError> {
        let entry = BoardEntry {
            id: new_id(),
            tree_id: tree_id.to_owned(),
            section,
            text: text.to_owned(),
            owner: owner.map(str::to_owned),
            updated_by: by.name.to_owned(),
            updated_at: now_ms(),
            updated_by_person: Some(by.person.is_some()),
            updated_by_known: by.person,
        };
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO board(id, tree_id, section, text, owner, updated_by, updated_at, updated_by_person, updated_by_known) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![entry.id, entry.tree_id, entry.section.as_str(), entry.text, entry.owner, entry.updated_by, entry.updated_at, by.person.is_some(), by.known_said()],
        )?;
        Ok(entry)
    }

    /// The entry removed, where there was one (of its tree only: an entry's id is no leave to
    /// remove another tree's). Removed twice at once, one of the two removed it.
    pub fn remove_board_entry(&self, tree_id: &str, entry_id: &str) -> Result<Option<BoardEntry>, DbError> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(&format!("DELETE FROM board WHERE id = ?1 AND tree_id = ?2 RETURNING {BOARD_COLUMNS}"), params![entry_id, tree_id], board_row).optional()?)
    }

    /// An entry of `tree_id` put in `section`, and given `owner` where one is said.
    pub fn move_board_entry(&self, tree_id: &str, entry_id: &str, section: BoardSection, owner: Option<Option<&str>>, by: &BoardBy<'_>) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap();
        let n = match owner {
            Some(owner) => c.execute(
                "UPDATE board SET section = ?1, owner = ?2, updated_by = ?3, updated_at = ?4, updated_by_person = ?5, updated_by_known = ?6 WHERE id = ?7 AND tree_id = ?8",
                params![section.as_str(), owner, by.name, now_ms(), by.person.is_some(), by.known_said(), entry_id, tree_id],
            )?,
            None => c.execute(
                "UPDATE board SET section = ?1, updated_by = ?2, updated_at = ?3, updated_by_person = ?4, updated_by_known = ?5 WHERE id = ?6 AND tree_id = ?7",
                params![section.as_str(), by.name, now_ms(), by.person.is_some(), by.known_said(), entry_id, tree_id],
            )?,
        };
        Ok(n > 0)
    }

    // ---- Agent Pins ----

    /// A tree's pins, in the order they were made.
    pub fn list_pins(&self, tree_id: &str) -> Result<Vec<olo_armada_proto::PinInfo>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT pin_json FROM pins WHERE tree_id = ?1 ORDER BY created_at, name")?;
        let rows = stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter_map(|json| serde_json::from_str(json).ok()).collect())
    }

    /// Every project's pins that have a source (`pin_source`), read as the daemon starts.
    pub fn pins_with_sources(&self) -> Result<Vec<olo_armada_proto::PinInfo>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT pin_json FROM pins WHERE pin_json LIKE '%\"source\":{%' ORDER BY tree_id, created_at, name")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter_map(|json| serde_json::from_str::<olo_armada_proto::PinInfo>(json).ok()).filter(|p| p.source.is_some()).collect())
    }

    pub fn get_pin(&self, tree_id: &str, name: &str) -> Result<Option<olo_armada_proto::PinInfo>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT pin_json FROM pins WHERE tree_id = ?1 AND name = ?2")?;
        let mut rows = stmt.query_map(params![tree_id, name], |r| r.get::<_, String>(0))?;
        Ok(match rows.next() {
            Some(json) => serde_json::from_str(&json?).ok(),
            None => None,
        })
    }

    pub fn save_pin(&self, pin: &olo_armada_proto::PinInfo) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        c.execute(
            "INSERT INTO pins(tree_id, name, pin_json, created_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(tree_id, name) DO UPDATE SET pin_json = excluded.pin_json",
            params![pin.tree_id, pin.name, serde_json::to_string(pin)?, pin.created_at],
        )?;
        Ok(())
    }

    pub fn remove_pin(&self, tree_id: &str, name: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(c.execute("DELETE FROM pins WHERE tree_id = ?1 AND name = ?2", params![tree_id, name])? > 0)
    }

    // ---- What agents sent the people of their tree (`crate::files`) ----

    pub fn save_delivery(&self, d: &olo_armada_proto::files::Delivery) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        c.execute(
            "INSERT INTO deliveries(item_id, tree_id, at_ms, size, delivery_json) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(item_id) DO UPDATE SET delivery_json = excluded.delivery_json",
            params![d.item_id, d.tree_id, d.at_ms, d.size as i64, serde_json::to_string(d)?],
        )?;
        Ok(())
    }

    /// A tree's items, newest first; every tree's where `tree_id` is none.
    pub fn list_deliveries(&self, tree_id: Option<&str>) -> Result<Vec<olo_armada_proto::files::Delivery>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rows = match tree_id {
            Some(tree_id) => {
                let mut stmt = c.prepare("SELECT delivery_json FROM deliveries WHERE tree_id = ?1 ORDER BY at_ms DESC, item_id DESC")?;
                stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?
            }
            None => {
                let mut stmt = c.prepare("SELECT delivery_json FROM deliveries ORDER BY at_ms DESC, item_id DESC")?;
                stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?
            }
        };
        Ok(rows.iter().filter_map(|json| serde_json::from_str(json).ok()).collect())
    }

    /// Whether item `item_id` has a row, whether this build reads it or not (one of a newer
    /// build's is still an item: its bytes are kept).
    pub fn delivery_kept(&self, item_id: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(c.query_row("SELECT 1 FROM deliveries WHERE item_id = ?1", params![item_id], |_| Ok(())).optional()?.is_some())
    }

    /// Every item's id and tree, whether this build reads its row or not.
    pub fn delivery_ids(&self) -> Result<Vec<(String, String)>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT item_id, tree_id FROM deliveries")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// How many items a tree has, and their bytes, every row counted (a newer build's too).
    pub fn delivery_room(&self, tree_id: &str) -> Result<(usize, u64), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let (n, bytes): (i64, i64) = c.query_row("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM deliveries WHERE tree_id = ?1", params![tree_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((usize::try_from(n).unwrap_or(0), u64::try_from(bytes).unwrap_or(0)))
    }

    /// The tree of agent `agent_id` where it is kept (not pruned); none where it isn't.
    pub fn agent_tree(&self, agent_id: &str) -> Result<Option<String>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(c.query_row("SELECT tree_id FROM agents WHERE agent_id = ?1 AND pruned = 0", params![agent_id], |r| r.get(0)).optional()?)
    }

    pub fn get_delivery(&self, tree_id: &str, item_id: &str) -> Result<Option<olo_armada_proto::files::Delivery>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare("SELECT delivery_json FROM deliveries WHERE tree_id = ?1 AND item_id = ?2")?;
        let mut rows = stmt.query_map(params![tree_id, item_id], |r| r.get::<_, String>(0))?;
        Ok(match rows.next() {
            Some(json) => serde_json::from_str(&json?).ok(),
            None => None,
        })
    }

    pub fn remove_delivery(&self, item_id: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(c.execute("DELETE FROM deliveries WHERE item_id = ?1", params![item_id])? > 0)
    }

    // ---- Jobs & Resource Slots ----

    pub fn save_job(&self, job: &JobRecord) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO jobs(job_id, tree_id, record_json, updated_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(job_id) DO UPDATE SET record_json=excluded.record_json, updated_at=excluded.updated_at",
            params![job.job_id, job.tree_id, serde_json::to_string(job)?, now_ms()],
        )?;
        Ok(())
    }

    /// A cancel asked of job `job_id` kept in its record (`cancel_asked`, and who asked, `by`,
    /// where said), only while the record says it waits or runs: one statement, so a job's
    /// end saved as the cancel is asked stands, whichever of the two comes first. (Read and
    /// written back whole, a cancel saved its copy over the end saved between: "running"
    /// for good, no code, its waiters waiting out their time.) Whether it was kept.
    pub fn ask_cancel(&self, job_id: &str, by: Option<&str>) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap();
        let kept = c.execute(
            "UPDATE jobs SET record_json = CASE WHEN ?2 IS NULL THEN json_set(record_json, '$.cancel_asked', json('true'))
                                               ELSE json_set(record_json, '$.cancel_asked', json('true'), '$.cancelled_by', ?2) END,
                             updated_at = ?3
              WHERE job_id = ?1 AND json_extract(record_json, '$.status') IN ('queued', 'running')",
            params![job_id, by, now_ms()],
        )?;
        Ok(kept > 0)
    }

    /// Running job `job_id` said to be asking (`JobRecord::asking`), or no longer: its record
    /// as it is now. None where it isn't running (it ended meanwhile, its end saved whole by
    /// its own thread: never written over by this).
    pub fn set_job_asking(&self, job_id: &str, asking: bool) -> Result<Option<JobRecord>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let raw: Option<String> = c
            .query_row(
                "UPDATE jobs SET record_json = CASE WHEN ?2 THEN json_set(record_json, '$.asking', json('true')) ELSE json_remove(record_json, '$.asking') END
                  WHERE job_id = ?1 AND json_extract(record_json, '$.status') = 'running'
                  RETURNING record_json",
                params![job_id, asking],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    // The index on (tree_id, updated_at) breaks ties by rowid. Unlike a
    // page offset, this boundary stays put when a new run arrives or a
    // job changes archive state. A job update also invalidates the listing.
    pub(crate) fn job_history(&self, tree_id: &str, before: Option<(i64, i64)>) -> Result<olo_armada_proto::helm::HistoryPage, DbError> {
        use olo_armada_proto::helm::{HISTORY_PAGE, HistoryPage, Run};
        let (at, id) = before.unwrap_or((i64::MAX, i64::MAX));
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare_cached(
            "SELECT record_json, updated_at, rowid FROM jobs WHERE tree_id = ?1 AND (updated_at, rowid) < (?2, ?3)
             ORDER BY updated_at DESC, rowid DESC LIMIT ?4",
        )?;
        let mut rows = stmt.query(params![tree_id, at, id, HISTORY_PAGE as i64 + 1])?;
        let mut runs = Vec::with_capacity(HISTORY_PAGE);
        let mut last = None;
        while let Some(row) = rows.next()? {
            if runs.len() == HISTORY_PAGE {
                return Ok(HistoryPage { runs, before: last });
            }
            let job: JobRecord = serde_json::from_str(&row.get::<_, String>(0)?)?;
            runs.push(Run::from(job));
            last = Some((row.get(1)?, row.get(2)?));
        }
        Ok(HistoryPage { runs, before: None })
    }

    /// Tree `tree_id`'s jobs, newest first: every one not ended, and the newest 200 besides
    /// of those `listed` asks for (the newest 200 of each, where both). (Its newest 200 alone
    /// left out a long build under 200 quick ones: running, it was in neither the app's Jobs
    /// view nor `oa job list --running`.) Each part by an index of its own (`init_schema`),
    /// each part's words its index's: asked at every job's change, it read every job's record.
    /// A job not ended is never archived ([`Self::archive_jobs`]).
    pub fn list_jobs(&self, tree_id: &str, listed: olo_armada_proto::JobsListed) -> Result<Vec<JobRecord>, DbError> {
        use olo_armada_proto::JobsListed;
        const NOT_ENDED: &str = "SELECT record_json, updated_at, rowid AS r FROM jobs WHERE tree_id = ?1 AND json_extract(record_json, '$.status') IN ('queued', 'running')";
        let newest = |archived: bool| {
            let mark = if archived { JOB_ARCHIVED } else { JOB_NOT_ARCHIVED };
            format!("SELECT * FROM (SELECT record_json, updated_at, rowid AS r FROM jobs WHERE tree_id = ?1 AND {mark} ORDER BY updated_at DESC, rowid DESC LIMIT {})", olo_armada_proto::JOBS_LISTED)
        };
        let parts = match listed {
            JobsListed::NotArchived => vec![NOT_ENDED.to_owned(), newest(false)],
            JobsListed::Archived => vec![newest(true)],
            JobsListed::Both => vec![NOT_ENDED.to_owned(), newest(false), newest(true)],
        };
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare_cached(&format!("SELECT record_json FROM ({}) ORDER BY updated_at DESC, r DESC", parts.join(" UNION ")))?;
        let rows = stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?.filter_map(|r| r.ok().and_then(|s| serde_json::from_str::<JobRecord>(&s).ok())).collect();
        Ok(rows)
    }

    /// Jobs `ids` archived at `at` by `by` (`archived`: `Some((at, by))`), or put back
    /// (`None`), in one transaction: all or none. Each as it is after, and whether this
    /// changed it (one already as asked is left as it was: its first archiving's who and
    /// when kept). `Err`, nothing changed,
    /// with the first that can't be: one not there (`None`, its id), or one that hasn't ended
    /// (its record). Nothing else of a record changes, its `updated_at` neither: where it
    /// stands among the newest is where it stood.
    pub fn archive_jobs(&self, ids: &[String], archived: Option<(i64, &str)>) -> Result<Archiving, DbError> {
        let c = self.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        let mut now = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(raw) = tx.query_row("SELECT record_json FROM jobs WHERE job_id = ?1", params![id], |r| r.get::<_, String>(0)).optional()? else {
                return Ok(Err((id.clone(), None)));
            };
            let Ok(job) = serde_json::from_str::<JobRecord>(&raw) else { return Ok(Err((id.clone(), None))) };
            if matches!(job.status, olo_armada_proto::JobStatus::Queued | olo_armada_proto::JobStatus::Running) {
                return Ok(Err((id.clone(), Some(job))));
            }
            let changed = job.archived_at.is_some() != archived.is_some();
            let raw = match archived {
                _ if !changed => raw,
                Some((at, by)) => tx.query_row(
                    "UPDATE jobs SET record_json = json_set(record_json, '$.archived_at', ?2, '$.archived_by', ?3) WHERE job_id = ?1 RETURNING record_json",
                    params![id, at, by],
                    |r| r.get::<_, String>(0),
                )?,
                None => tx.query_row("UPDATE jobs SET record_json = json_remove(record_json, '$.archived_at', '$.archived_by') WHERE job_id = ?1 RETURNING record_json", params![id], |r| r.get::<_, String>(0))?,
            };
            if let Ok(job) = serde_json::from_str::<JobRecord>(&raw) {
                now.push((job, changed));
            }
        }
        tx.commit()?;
        Ok(Ok(now))
    }

    /// Tree `tree_id`'s ended jobs not archived, however old.
    pub fn ended_jobs_not_archived(&self, tree_id: &str) -> Result<Vec<JobRecord>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare(&format!("SELECT record_json FROM jobs WHERE tree_id = ?1 AND {JOB_NOT_ARCHIVED} AND json_extract(record_json, '$.status') NOT IN ('queued', 'running')"))?;
        let rows = stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?.filter_map(|r| r.ok().and_then(|s| serde_json::from_str::<JobRecord>(&s).ok())).collect();
        Ok(rows)
    }

    /// The ids of tree `tree_id`'s archived jobs, by their index.
    pub fn archived_job_ids(&self, tree_id: &str) -> Result<HashSet<String>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare_cached(&format!("SELECT job_id FROM jobs WHERE tree_id = ?1 AND {JOB_ARCHIVED}"))?;
        let ids = stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?.collect::<Result<HashSet<_>, _>>()?;
        Ok(ids)
    }

    /// The jobs not ended: queued or running, as a daemon before this one left them.
    pub fn list_unfinished_jobs(&self) -> Result<Vec<JobRecord>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT record_json FROM jobs")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok().and_then(|s| serde_json::from_str::<JobRecord>(&s).ok()))
            .filter(|j| matches!(j.status, olo_armada_proto::JobStatus::Queued | olo_armada_proto::JobStatus::Running))
            .collect();
        Ok(rows)
    }

    /// Tree `tree_id`'s jobs that ended before `cutoff` (ms), removed: their records, returned
    /// (their logs are the caller's to remove). One not ended is never.
    pub fn purge_jobs(&self, tree_id: &str, cutoff: i64) -> Result<Vec<JobRecord>, DbError> {
        let c = self.conn.lock().unwrap();
        let ended: Vec<JobRecord> = {
            let mut stmt = c.prepare("SELECT record_json FROM jobs WHERE tree_id = ?1")?;
            stmt.query_map(params![tree_id], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok().and_then(|s| serde_json::from_str::<JobRecord>(&s).ok()))
                .filter(|j| j.finished_at.is_some_and(|at| at < cutoff) && !matches!(j.status, olo_armada_proto::JobStatus::Queued | olo_armada_proto::JobStatus::Running))
                .collect()
        };
        for job in &ended {
            c.execute("DELETE FROM jobs WHERE job_id = ?1", params![job.job_id])?;
        }
        Ok(ended)
    }

    pub fn remove_slot(&self, name: &str) -> Result<(), DbError> {
        self.conn.lock().unwrap().execute("DELETE FROM slots WHERE name = ?1", params![name])?;
        Ok(())
    }

    /// Every job agent `handle` of tree `tree_id` asked for, however old (`list_jobs` gives
    /// the newest 200 of the tree's).
    pub fn jobs_of(&self, tree_id: &str, handle: &str) -> Result<Vec<JobRecord>, DbError> {
        let c = self.conn.lock().unwrap();
        jobs_asked_by(&c, tree_id, handle)
    }

    // A missing or corrupt row must not pass verification by being
    // omitted from the list. Check the table key before using its ID.
    pub(crate) fn account_jobs(&self, tree: &str, handle: &str) -> Result<Vec<JobRecord>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT job_id, record_json FROM jobs WHERE tree_id = ?1")?;
        let mut jobs = Vec::new();
        let mut rows = stmt.query([tree])?;
        while let Some(row) = rows.next()? {
            let job: JobRecord = serde_json::from_str(&row.get::<_, String>(1)?)?;
            if job.tree_id != tree || job.job_id != row.get::<_, String>(0)? {
                return Err(DbError::NotFound("verified job owner".into()));
            }
            if job.requested_by.as_deref() == Some(handle) {
                jobs.push(job);
            }
        }
        Ok(jobs)
    }

    /// Agent `handle` of tree `tree_id` pruned (`oa prune`), as [`Self::prune_agent`] does,
    /// with the jobs it asked for that have ended, in one transaction: their records returned
    /// (their logs are the caller's to remove). Where a job of its is queued or running as
    /// they are read here, under the write lock, nothing is removed, and those are returned
    /// as `Err`: a job saved for it after the caller looked is one of them, and one asked for
    /// it after this finds no agent ([`Self::insert_agents_job`]). (Two transactions, the
    /// second's failure left the record gone and nothing to prune its folders by.)
    pub fn prune_agent_and_ended_jobs(&self, tree_id: &str, handle: &str) -> Result<Result<Vec<JobRecord>, Vec<JobRecord>>, DbError> {
        let c = self.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        let (open, ended): (Vec<JobRecord>, Vec<JobRecord>) =
            jobs_asked_by(&tx, tree_id, handle)?.into_iter().partition(|j| matches!(j.status, olo_armada_proto::JobStatus::Queued | olo_armada_proto::JobStatus::Running));
        if !open.is_empty() {
            return Ok(Err(open));
        }
        for job in &ended {
            tx.execute("DELETE FROM jobs WHERE job_id = ?1", params![job.job_id])?;
        }
        forget_agent(&tx, tree_id, handle)?;
        tx.commit()?;
        Ok(Ok(ended))
    }

    /// Job `job`, new, of agent `handle`'s, saved only while the agent's record is there, in
    /// one statement: false, and nothing saved, where it is gone (pruned since it asked:
    /// [`Self::prune_agent_and_ended_jobs`]).
    pub fn insert_agents_job(&self, job: &JobRecord, handle: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap();
        if self.account_holds.get().is_some() && handoff::blocked(&c, &read_agent(&c, &job.tree_id, handle)?)? {
            return Ok(false);
        }
        let n = c.execute(
            "INSERT INTO jobs(job_id, tree_id, record_json, updated_at)
             SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM agents WHERE tree_id = ?2 AND handle = ?5)",
            params![job.job_id, job.tree_id, serde_json::to_string(job)?, now_ms(), handle],
        )?;
        Ok(n > 0)
    }

    pub fn save_slot(&self, slot: &SlotInfo) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO slots(name, capacity, held_json, queued_json) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(name) DO UPDATE SET capacity=excluded.capacity, held_json=excluded.held_json, queued_json=excluded.queued_json",
            params![slot.name, slot.capacity as i64, serde_json::to_string(&slot.held_by)?, serde_json::to_string(&slot.queued)?],
        )?;
        Ok(())
    }

    pub fn list_slots(&self) -> Result<Vec<SlotInfo>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT name, capacity, held_json, queued_json FROM slots ORDER BY name")?;
        let rows = stmt
            .query_map([], |r| {
                let held_s: String = r.get(2)?;
                let q_s: String = r.get(3)?;
                Ok(SlotInfo {
                    name: r.get(0)?,
                    capacity: r.get::<_, i64>(1)? as u32,
                    held_by: serde_json::from_str(&held_s).unwrap_or_default(),
                    queued: serde_json::from_str(&q_s).unwrap_or_default(),
                    holders: Vec::new(),
                    waiting: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ---- Multi-User Profiles & Offline Notifications ----

    pub fn get_or_create_profile(&self, user: &UserIdentity) -> Result<UserProfile, DbError> {
        let c = self.conn.lock().unwrap();
        if let Some(json) = c.query_row("SELECT profile_json FROM user_profiles WHERE handle = ?1", params![user.handle], |r| r.get::<_, String>(0)).optional()?
            && let Ok(p) = serde_json::from_str::<UserProfile>(&json)
        {
            return Ok(p);
        }
        drop(c);
        let profile = UserProfile {
            handle: user.handle.clone(),
            email: user.email.clone(),
            display_name: if user.display_name.is_empty() { user.handle.clone() } else { user.display_name.clone() },
            layout_mode: "split".into(),
            updated_at: now_ms(),
            ..Default::default()
        };
        self.save_profile(&profile)?;
        Ok(profile)
    }

    pub fn get_profile(&self, handle: &str) -> Result<Option<UserProfile>, DbError> {
        let c = self.conn.lock().unwrap();
        let json: Option<String> = c.query_row("SELECT profile_json FROM user_profiles WHERE handle = ?1", params![handle], |r| r.get(0)).optional()?;
        Ok(json.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn save_profile(&self, profile: &UserProfile) -> Result<(), DbError> {
        let mut p = profile.clone();
        p.updated_at = now_ms();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO user_profiles(handle, profile_json, updated_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(handle) DO UPDATE SET profile_json=excluded.profile_json, updated_at=excluded.updated_at",
            params![p.handle, serde_json::to_string(&p)?, p.updated_at],
        )?;
        Ok(())
    }

    pub fn list_known_user_handles(&self) -> Result<Vec<String>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT handle FROM user_profiles ORDER BY handle")?;
        let rows = stmt.query_map([], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
        Ok(rows)
    }

    pub fn queue_notification(&self, user_handle: &str, tree_id: &str, handle: Option<&str>, title: &str, body: &str, urgent: bool) -> Result<QueuedNotification, DbError> {
        let ts = now_ms();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO notifications(user_handle, ts, tree_id, handle, title, body, urgent, delivered) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
            params![user_handle, ts, tree_id, handle, title, body, if urgent { 1 } else { 0 }],
        )?;
        let id = c.last_insert_rowid() as u64;
        Ok(QueuedNotification { id, ts, tree_id: tree_id.to_owned(), handle: handle.map(str::to_owned), title: title.to_owned(), body: body.to_owned(), urgent })
    }

    pub fn drain_notifications(&self, user_handle: &str) -> Result<Vec<QueuedNotification>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT id, ts, tree_id, handle, title, body, urgent FROM notifications WHERE user_handle = ?1 AND delivered = 0 ORDER BY id ASC LIMIT 200")?;
        let items = stmt
            .query_map(params![user_handle], |r| {
                Ok(QueuedNotification { id: r.get::<_, i64>(0)? as u64, ts: r.get(1)?, tree_id: r.get(2)?, handle: r.get(3)?, title: r.get(4)?, body: r.get(5)?, urgent: r.get::<_, i64>(6)? != 0 })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        c.execute("UPDATE notifications SET delivered = 1 WHERE user_handle = ?1 AND delivered = 0", params![user_handle])?;
        Ok(items)
    }

    // ---- Audit Log ----

    /// The connection, for a test that writes what no part of the daemon writes so fast
    /// (a million events of a tree).
    #[cfg(test)]
    pub fn with_conn<R>(&self, f: impl FnOnce(&mut Connection) -> R) -> R {
        f(&mut self.conn.lock().unwrap())
    }

    /// What the audit kept of each `action`, oldest first (as a person reading it has it).
    #[cfg(test)]
    pub fn audit_details(&self, action: &str) -> Vec<serde_json::Value> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT detail_json FROM audit_log WHERE action = ?1 ORDER BY rowid").unwrap();
        st.query_map(params![action], |r| r.get::<_, String>(0)).unwrap().filter_map(|r| serde_json::from_str(&r.ok()?).ok()).collect()
    }

    pub fn record_audit(&self, actor: Option<&UserIdentity>, action: &str, target: &str, detail: serde_json::Value) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        let actor_json = serde_json::to_string(&actor)?;
        c.execute("INSERT INTO audit_log(ts, actor_json, action, target, detail_json) VALUES(?1, ?2, ?3, ?4, ?5)", params![now_ms(), actor_json, action, target, serde_json::to_string(&detail)?])?;
        Ok(())
    }

    // ---- Remote Screens ----

    pub fn upsert_screen(&self, info: &RemoteScreenInfo) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO screens(screen_id, info_json, updated_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(screen_id) DO UPDATE SET info_json=excluded.info_json, updated_at=excluded.updated_at",
            params![info.screen_id, serde_json::to_string(info)?, now_ms()],
        )?;
        Ok(())
    }

    pub fn list_screens(&self) -> Result<Vec<RemoteScreenInfo>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT info_json FROM screens ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.filter_map(|r| r.ok().and_then(|s| serde_json::from_str(&s).ok())).collect();
        Ok(rows)
    }

    pub fn remove_screen(&self, screen_id: &str) -> Result<bool, DbError> {
        let c = self.conn.lock().unwrap();
        Ok(c.execute("DELETE FROM screens WHERE screen_id = ?1", params![screen_id])? > 0)
    }

    // ---- A project's Vault: what every agent of the project can read and use ----

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_vault_item(
        &self,
        item_id: &str,
        tree_id: &str,
        title: &str,
        category: &str,
        url: Option<&str>,
        username: Option<&str>,
        source_op_ref: Option<&str>,
        field_keys: &[String],
        sealed_fields: &[u8],
        (created_by, created_by_agent): (&str, Option<&str>),
    ) -> Result<VaultItemSummary, DbError> {
        let now = now_ms();
        let keys_json = serde_json::to_string(field_keys)?;
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO vault_items(item_id, tree_id, title, category, url, username, source_op_ref, field_keys_json, enc_fields, created_by, created_at, updated_at, created_by_agent)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12)
             ON CONFLICT(item_id) DO UPDATE SET
               title=excluded.title, category=excluded.category, url=excluded.url,
               username=excluded.username, source_op_ref=excluded.source_op_ref,
               field_keys_json=excluded.field_keys_json, enc_fields=excluded.enc_fields,
               updated_at=excluded.updated_at",
            params![item_id, tree_id, title, category, url, username, source_op_ref, keys_json, sealed_fields, created_by, now, created_by_agent],
        )?;
        drop(c);
        self.get_vault_item(tree_id, item_id).map(|s| s.summary)
    }

    pub fn get_vault_item(&self, tree_id: &str, item_id: &str) -> Result<StoredVaultItem, DbError> {
        let c = self.conn.lock().unwrap();
        let row: Option<StoredVaultItem> = c
            .query_row(
                "SELECT item_id, tree_id, title, category, url, username, source_op_ref, field_keys_json, created_by, created_at, updated_at, enc_fields, created_by_agent
                 FROM vault_items WHERE tree_id = ?1 AND item_id = ?2",
                params![tree_id, item_id],
                |r| Ok(StoredVaultItem { summary: vault_item_of(r)?, sealed_fields: r.get(11)?, created_by_agent: r.get(12)? }),
            )
            .optional()?;
        row.ok_or_else(|| DbError::NotFound(format!("vault item `{tree_id}/{item_id}`")))
    }

    pub fn list_vault_items(&self, tree_id: &str) -> Result<Vec<VaultItemSummary>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare(
            "SELECT item_id, tree_id, title, category, url, username, source_op_ref, field_keys_json, created_by, created_at, updated_at, created_by_agent
             FROM vault_items WHERE tree_id = ?1 ORDER BY updated_at DESC, title ASC",
        )?;
        let rows = stmt.query_map(params![tree_id], vault_item_of)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Move the old store over the service connection supplied by the caller. The daemon must
    /// stop serving the old Vault before calling this and must keep it stopped during cleanup.
    /// The legacy key and rows stay in place until the service verifies and commits the move.
    pub fn move_legacy_vault(&self, submit: impl FnOnce(Zeroizing<[u8; 32]>, &[StoredVaultItem]) -> Result<MoveReceipt, VaultError>) -> Result<(), VaultError> {
        const CLEANUP: &str = "vault_service_cutover";
        let dir = self.path.parent().ok_or(VaultError::Invalid("The old Vault has no state directory."))?;
        let (rows, cleanup_pending) = {
            let db = self.conn.lock().unwrap();
            let pending: bool = db.query_row("SELECT EXISTS (SELECT 1 FROM daemon_meta WHERE key = ?1)", [CLEANUP], |row| row.get(0))?;
            (legacy_vault_rows(&db)?, pending)
        };
        let key = match VaultCrypto::load_key(dir) {
            Ok(key) => Some(key),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && rows.is_empty() => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(key) = key {
            if !cleanup_pending || !rows.is_empty() {
                let expected = snapshot_of(&key, &rows)?;
                let receipt = submit(key, &rows)?;
                if receipt != expected {
                    return Err(VaultError::Invalid("The Vault service did not confirm the old items. The old Vault is intact."));
                }
                // Keep the move's durability settings local to this connection.
                let db = Connection::open(&self.path)?;
                db.busy_timeout(BUSY_WAIT)?;
                db.pragma_update(None, "secure_delete", "ON")?;
                db.pragma_update(None, "synchronous", "FULL")?;
                let tx = write_tx(&db)?;
                let current_key = VaultCrypto::load_key(dir)?;
                let current = snapshot_of(&current_key, &legacy_vault_rows(&tx)?)?;
                if current != receipt {
                    return Err(VaultError::Invalid("The old Vault changed during the move. The old Vault is intact."));
                }
                // Keep those project IDs reserved even after their Vault rows are removed.
                tx.execute("INSERT OR IGNORE INTO daemon_meta (key, value) SELECT 'vault_project:' || tree_id, tree_id FROM vault_items", [])?;
                tx.execute("DELETE FROM vault_grants", [])?;
                tx.execute("DELETE FROM vault_items", [])?;
                tx.execute("INSERT OR REPLACE INTO daemon_meta (key, value) VALUES (?1, '1')", [CLEANUP])?;
                tx.commit()?;
            }
            let db = Connection::open(&self.path)?;
            db.busy_timeout(BUSY_WAIT)?;
            db.pragma_update(None, "secure_delete", "ON")?;
            db.pragma_update(None, "synchronous", "FULL")?;
            if !legacy_vault_rows(&db)?.is_empty() {
                return Err(VaultError::Invalid("The old Vault changed during cleanup. The old key was kept."));
            }
            // secure_delete overwrote the deleted records. Truncate the WAL without
            // holding up other writers to repack the entire event history.
            checkpoint_vault_move(&db)?;
            if let Err(e) = std::fs::remove_file(dir.join(KEY_FILE))
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
        } else if !cleanup_pending {
            self.set_meta(CLEANUP, Some("1"))?;
        }
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn vault_was_moved(&self) -> Result<bool, DbError> {
        Ok(self.get_meta("vault_service_cutover")?.is_some())
    }

    pub(crate) fn remove_vault_items(&self, tree: &str, items: &[String], creator: Option<(&str, &str)>) -> Result<(), (String, String)> {
        let db = self.conn.lock().unwrap();
        let dbe = |e: rusqlite::Error| DbError::from(e).refusal();
        let tx = write_tx(&db).map_err(dbe)?;
        for item in items {
            let (title, by, by_agent): (String, String, Option<String>) = tx
                .query_row("SELECT title, created_by, created_by_agent FROM vault_items WHERE tree_id = ?1 AND item_id = ?2", [tree, item], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional().map_err(dbe)?.ok_or_else(|| ("not_found".into(), format!("This project’s Vault has no item `{item}`.")))?;
            if let Some((id, handle)) = creator && by_agent.as_deref() != Some(id) {
                return Err(("vault_forbidden".into(), format!("`{handle}` may remove only what it added. {by} added “{title}”.")));
            }
            tx.execute("DELETE FROM vault_grants WHERE tree_id = ?1 AND item_id = ?2", [tree, item]).map_err(dbe)?;
            tx.execute("DELETE FROM vault_items WHERE tree_id = ?1 AND item_id = ?2", [tree, item]).map_err(dbe)?;
        }
        tx.commit().map_err(dbe)
    }

    /// Whether the update that made every project's Vault its agents' has been made here
    /// ([`Self::record_vault_shared`]): once, at the first start of a build since.
    pub fn vault_sharing_recorded(&self) -> Result<bool, DbError> {
        Ok(self.get_meta(VAULT_SHARED_AT)?.is_some())
    }

    /// Every item kept, as (project, item), and whether only its project's lead could use it
    /// before the Vault was the whole project's: no agent had a share of it then that was
    /// still in force. (The shares themselves are kept as they were, and never read again
    /// but for this: a daemon of before, put back, finds them.)
    pub fn vault_items_before_sharing(&self) -> Result<Vec<(String, String, bool)>, DbError> {
        let now = now_ms();
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare(
            "SELECT i.tree_id, i.item_id, NOT EXISTS (SELECT 1 FROM vault_grants g WHERE g.tree_id = i.tree_id AND g.item_id = i.item_id AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at > ?1))
             FROM vault_items i ORDER BY i.tree_id",
        )?;
        let rows = stmt.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The update made, at `at`: for each project that had items then, how many only its
    /// lead could use and how many of those were SSH keys. All at once, with the mark that
    /// it was made, so it is made once.
    pub fn record_vault_shared(&self, at: i64, projects: &[(String, u32, u32)]) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        let tx = write_tx(&c)?;
        for (tree_id, items, keys) in projects {
            tx.execute("INSERT OR IGNORE INTO vault_became_shared(tree_id, items, keys, at) VALUES(?1, ?2, ?3, ?4)", params![tree_id, items, keys, at])?;
        }
        tx.execute("INSERT INTO daemon_meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO NOTHING", params![VAULT_SHARED_AT, at.to_string()])?;
        tx.commit()?;
        Ok(())
    }

    /// What the update changed for `tree_id`, where it had items then.
    pub fn vault_became_shared(&self, tree_id: &str) -> Result<Option<olo_armada_proto::BecameShared>, DbError> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT items, keys, at, shell_told FROM vault_became_shared WHERE tree_id = ?1", params![tree_id], became_shared_of).optional()?)
    }

    /// [`Self::vault_became_shared`] for a person's `oa vault list`, which says it once: as
    /// it was (`shell_told`: said before), and from now on said.
    pub fn vault_became_shared_for_shell(&self, tree_id: &str) -> Result<Option<olo_armada_proto::BecameShared>, DbError> {
        let c = self.conn.lock().unwrap();
        let was = c.query_row("SELECT items, keys, at, shell_told FROM vault_became_shared WHERE tree_id = ?1", params![tree_id], became_shared_of).optional()?;
        if was.as_ref().is_some_and(|b| !b.shell_told) {
            c.execute("UPDATE vault_became_shared SET shell_told = 1 WHERE tree_id = ?1", params![tree_id])?;
        }
        Ok(was)
    }

    /// The projects whose event for the update hasn't been raised yet.
    pub fn vault_became_shared_unannounced(&self) -> Result<Vec<(String, olo_armada_proto::BecameShared)>, DbError> {
        let c = self.conn.lock().unwrap();
        let mut stmt = c.prepare("SELECT items, keys, at, shell_told, tree_id FROM vault_became_shared WHERE announced = 0 ORDER BY tree_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(4)?, became_shared_of(r)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The update's event raised for `tree_id`.
    pub fn vault_became_shared_announced(&self, tree_id: &str) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap();
        c.execute("UPDATE vault_became_shared SET announced = 1 WHERE tree_id = ?1", params![tree_id])?;
        Ok(())
    }

    /// Tree `tree_id`'s events, and its delivered notifications, from before `cutoff` (ms)
    /// removed: how many of each.
    /// What `tree_id` keeps from before `cutoff` taken away, as its retention says: its events
    /// (their Activity marks with them), the notifications given, and the messages given
    /// (their sender's words, kept since ARMADA-HOST-1 D as a queue: given ones were never
    /// taken away). Never a message not yet given, nor a reminder (a pinned entry: a standing
    /// instruction, given again after each compaction). How many of each: events,
    /// notifications, messages.
    pub fn purge_retention(&self, tree_id: &str, cutoff: i64) -> Result<(usize, usize, usize), DbError> {
        let c = self.conn.lock().unwrap();
        let events = c.execute("DELETE FROM events WHERE tree_id = ?1 AND ts < ?2", params![tree_id, cutoff])?;
        let notices = c.execute("DELETE FROM notifications WHERE tree_id = ?1 AND delivered = 1 AND ts < ?2", params![tree_id, cutoff])?;
        let messages = c.execute("DELETE FROM inbox WHERE tree_id = ?1 AND pinned = 0 AND delivered_at IS NOT NULL AND delivered_at < ?2", params![tree_id, cutoff])?;
        Ok((events, notices, messages))
    }
}

/// The meta key that says the update making every project's Vault its agents' was made.
const VAULT_SHARED_AT: &str = "vault_shared_with_project_at";

/// An item as listed, from a row whose first eleven columns are
/// `item_id, tree_id, title, category, url, username, source_op_ref, field_keys_json,
/// created_by, created_at, updated_at`, and which has `created_by_agent`.
fn legacy_vault_rows(db: &Connection) -> Result<Vec<StoredVaultItem>, rusqlite::Error> {
    let mut query = db.prepare(
        "SELECT item_id, tree_id, title, category, url, username, source_op_ref, field_keys_json, created_by, created_at, updated_at, enc_fields, created_by_agent FROM vault_items ORDER BY tree_id, item_id",
    )?;
    query.query_map([], |row| Ok(StoredVaultItem { summary: vault_item_of(row)?, sealed_fields: row.get(11)?, created_by_agent: row.get(12)? }))?.collect()
}

fn checkpoint_vault_move(db: &Connection) -> Result<(), VaultError> {
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy == 0 { Ok(()) } else { Err(VaultError::Invalid("Another program held the old Vault database open. Cleanup will resume when the daemon starts again.")) }
}

fn vault_item_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<VaultItemSummary> {
    let keys_s: String = r.get(7)?;
    Ok(VaultItemSummary {
        item_id: r.get(0)?,
        tree_id: r.get(1)?,
        title: r.get(2)?,
        category: r.get(3)?,
        url: r.get(4)?,
        username: r.get(5)?,
        source_op_ref: r.get(6)?,
        field_keys: serde_json::from_str(&keys_s).unwrap_or_default(),
        created_by: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
        added_by_agent: r.get::<_, Option<String>>("created_by_agent")?.is_some(),
        share: Default::default(),
    })
}

/// What the update changed for a project, from `items, keys, at, shell_told`.
fn became_shared_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<olo_armada_proto::BecameShared> {
    Ok(olo_armada_proto::BecameShared { items: r.get(0)?, keys: r.get(1)?, at: r.get(2)?, shell_told: r.get(3)? })
}

fn read_agent(c: &Connection, tree_id: &str, handle: &str) -> Result<StoredAgent, DbError> {
    c.query_row(
        "SELECT agent_id, manifest_json, state_json, wait_state_json, status_note, lineage_json, usage_json, resources_json, last_message, updated_at, refused_json, codex_wait_menu_dismissals, codex_rate_limit_keeps
         FROM agents WHERE tree_id = ?1 AND handle = ?2 AND pruned = 0",
        params![tree_id, handle],
        row_to_stored_agent,
    )
    .optional()?
    .ok_or_else(|| DbError::NotFound(format!("agent `{tree_id}/{handle}`")))
}

/// `agent` saved, at time `now`, which it returns.
fn write_agent(c: &Connection, agent: &StoredAgent, now: i64) -> Result<i64, DbError> {
    c.execute(
        "UPDATE agents SET manifest_json=?1, state_json=?2, wait_state_json=?3, status_note=?4, lineage_json=?5, usage_json=?6, resources_json=?7, last_message=?8, updated_at=?9
         WHERE tree_id=?10 AND handle=?11",
        params![
            serde_json::to_string(&agent.manifest)?,
            serde_json::to_string(&agent.state)?,
            serde_json::to_string(&agent.wait_state)?,
            agent.status_note,
            serde_json::to_string(&agent.lineage)?,
            serde_json::to_string(&agent.usage)?,
            serde_json::to_string(&agent.resources)?,
            agent.last_message,
            now,
            agent.manifest.tree_id,
            agent.manifest.handle,
        ],
    )?;
    Ok(now)
}

fn row_to_stored_agent(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredAgent> {
    let manifest_s: String = r.get(1)?;
    let state_s: String = r.get(2)?;
    let ws_s: String = r.get(3)?;
    let lin_s: String = r.get(5)?;
    let usg_s: String = r.get(6)?;
    let res_s: String = r.get(7)?;
    Ok(StoredAgent {
        agent_id: r.get(0)?,
        manifest: serde_json::from_str(&manifest_s).map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e)))?,
        state: serde_json::from_str(&state_s).unwrap_or_default(),
        wait_state: serde_json::from_str(&ws_s).unwrap_or_default(),
        status_note: r.get(4)?,
        lineage: serde_json::from_str(&lin_s).unwrap_or_default(),
        usage: serde_json::from_str(&usg_s).unwrap_or_default(),
        resources: serde_json::from_str(&res_s).unwrap_or_default(),
        last_message: r.get(8)?,
        updated_at: r.get(9)?,
        refused: r.get::<_, Option<String>>(10)?.and_then(|s| serde_json::from_str(&s).ok()),
        codex_wait_menu_dismissals: r.get::<_, i64>(11)?.max(0) as u64,
        codex_rate_limit_keeps: r.get::<_, i64>(12)?.max(0) as u64,
    })
}

/// Agent `handle` of `tree_id` gone for good, with all it was given ([`Db::prune_agent`]):
/// how many rows of it went. (What it added to the Vault stays: that is the project's, and
/// a person removes it.)
fn forget_agent(tx: &rusqlite::Transaction<'_>, tree_id: &str, handle: &str) -> Result<usize, DbError> {
    let now = now_ms();
    let n = tx.execute("DELETE FROM agents WHERE tree_id = ?1 AND handle = ?2", params![tree_id, handle])?;
    // (Its mail goes with it: kept by the name, a message queued while it was stopped was
    // the next one's of that name, a person's terminal's too, and typed into its shell.)
    tx.execute("DELETE FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2", params![tree_id, handle])?;
    // (Its asks for the person with a pin go with it: kept by the name, a new agent of
    // that name was refused its first asks for the old one's.)
    tx.execute("DELETE FROM daemon_meta WHERE key = ?1", params![pin_asks_key(tree_id, handle)])?;
    let manifest: Option<String> = tx.query_row("SELECT manifest_json FROM trees WHERE tree_id = ?1", params![tree_id], |r| r.get(0)).optional()?;
    if let Some(json) = manifest
        && let Ok(mut tree) = serde_json::from_str::<TreeManifest>(&json)
        && tree.owner_role_handle.as_deref() == Some(handle)
    {
        tree.owner_role_handle = None;
        tx.execute("UPDATE trees SET manifest_json = ?2, updated_at = ?3 WHERE tree_id = ?1", params![tree_id, serde_json::to_string(&tree)?, now])?;
    }
    Ok(n)
}

/// The jobs of tree `tree_id` that `handle` asked for ([`JobRecord::requested_by`]).
fn jobs_asked_by(c: &Connection, tree_id: &str, handle: &str) -> Result<Vec<JobRecord>, DbError> {
    let mut stmt = c.prepare("SELECT record_json FROM jobs WHERE tree_id = ?1")?;
    let jobs = stmt
        .query_map(params![tree_id], |r| r.get::<_, String>(0))?
        .filter_map(|r| r.ok().and_then(|s| serde_json::from_str::<JobRecord>(&s).ok()))
        .filter(|j| j.requested_by.as_deref() == Some(handle))
        .collect();
    Ok(jobs)
}

/// Agents a build from before pruned by marking them only: gone for good as a prune is now,
/// before any request is taken. (Kept, an agent made with the name took up the old one's
/// id, and what was shared with it: `put_agent` forgets one of a name used again, where a
/// start couldn't.)
fn forget_marked_pruned(c: &Connection) -> Result<(), DbError> {
    // (At every open, mostly none.)
    let look = |c: &Connection| -> Result<Option<Vec<(String, String)>>, DbError> {
        let mut stmt = c.prepare("SELECT tree_id, handle FROM agents WHERE pruned != 0")?;
        let marked: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        Ok((!marked.is_empty()).then_some(marked))
    };
    let Some((tx, marked)) = look_lock_look(c, look)? else { return Ok(()) };
    for (tree, handle) in &marked {
        forget_agent(&tx, tree, handle)?;
    }
    tx.commit()?;
    Ok(())
}

/// `inbox.from_bar` tag for pin button presses so they never appear in Agent Pins bar history.
pub(crate) const PIN_PRESS_FROM_BAR: &str = "pin_press";
/// Leading text of a daemon-generated pin press message (`Request::PinAction`).
pub(crate) const PIN_PRESS_PREFIX: &str = "Your pin “";
/// Current instruction sentence of a daemon-generated pin press message (`Request::PinAction`).
pub(crate) const PIN_PRESS_WAITING: &str = " The person sees it waiting at the button.";
/// Pre-pin-feedback trailing hint prefix of legacy untagged pin press messages.
pub(crate) const PIN_PRESS_LEGACY_HINT: &str = " (Set what it shows with: oa pin data ";

/// What an entry that isn't a plain message is, as its line says it
/// (`deliver::sender_line`): the reminder it gives again and why, whose words Keep It
/// Going's nudge is in; or a reminder set and kept, never handed over of itself.
#[derive(Clone, Debug, Default)]
pub struct EntryOf {
    /// A reminder given again: the reminder (a kept, pinned item's id).
    pub reminder_of: Option<String>,
    /// Given again after a compaction (else now, by Give Now).
    pub after_compaction: bool,
    /// Keep It Going's: whose words, as recorded.
    pub words_by: Option<olo_armada_proto::SetBy>,
    /// Kept and never handed over of itself: a reminder set without Give Now.
    pub kept_only: bool,
    /// The daemon asked for a safe point. A caller's own --message stays an ordinary message.
    pub drain_notice: bool,
    pub account_notice: Option<String>,
    /// A person's files sent with it.
    pub files: Vec<olo_armada_proto::EntryFile>,
    /// A person's message: the daemon's line of what was selected where they sent it from
    /// (`InboxItem::about`).
    pub about: Option<String>,
    /// Which message bar sent this entry (`"agent"`, `"status"`, `"pins"`, `"pin_press"`, or
    /// none for CLI/agent messages), for [`Db::list_message_history`].
    pub from_bar: Option<String>,
}

/// The board's columns as [`board_row`] reads them.
const BOARD_COLUMNS: &str = "id, tree_id, section, text, owner, updated_by, updated_at, updated_by_person, updated_by_known";

fn board_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BoardEntry> {
    let sec_s: String = r.get(2)?;
    let known: Option<String> = r.get(8)?;
    Ok(BoardEntry {
        id: r.get(0)?,
        tree_id: r.get(1)?,
        section: BoardSection::parse(&sec_s).unwrap_or(BoardSection::Doing),
        text: r.get(3)?,
        owner: r.get(4)?,
        updated_by: r.get(5)?,
        updated_at: r.get(6)?,
        updated_by_person: r.get::<_, Option<i64>>(7)?.map(|p| p != 0),
        updated_by_known: known.and_then(|k| serde_json::from_value(serde_json::Value::String(k)).ok()),
    })
}

/// The inbox's columns as [`inbox_row`] reads them.
const INBOX_COLUMNS: &str = "id, tree_id, agent_handle, pinned, body, envelope_json, created_at, delivered_at, consumed_at, last_given_at, edited_at, kind, via, reminder_of, after_compaction, words_by, files, about, kept_because";

fn read_inbox(c: &Connection, tree: &str, handle: &str, pinned_only: bool) -> Result<Vec<InboxItem>, DbError> {
    let sql = if pinned_only {
        format!("SELECT {INBOX_COLUMNS} FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2 AND pinned = 1 ORDER BY created_at ASC, rowid ASC")
    } else {
        format!("SELECT {INBOX_COLUMNS} FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2 ORDER BY pinned DESC, created_at DESC, rowid DESC LIMIT 200")
    };
    let mut stmt = c.prepare(&sql)?;
    Ok(stmt.query_map(params![tree, handle], |r| inbox_row(r, unknown_sender))?.collect::<Result<Vec<_>, _>>()?)
}

fn queued_inbox(c: &Connection, tree: &str, handle: &str) -> Result<Vec<InboxItem>, DbError> {
    let sql = format!(
        "SELECT {INBOX_COLUMNS} FROM inbox WHERE tree_id = ?1 AND agent_handle = ?2
           AND (delivered_at IS NULL OR (kind = 'harness_handover' AND handing = 1))
           ORDER BY created_at ASC, rowid ASC"
    );
    let mut stmt = c.prepare_cached(&sql)?;
    let mut items = stmt.query_map(params![tree, handle], |r| inbox_row(r, unknown_sender))?.collect::<Result<Vec<_>, _>>()?;
    if let Some(at) = items.iter().position(|item| item.kind == InboxKind::HarnessHandover) {
        items[..=at].rotate_right(1);
    }
    Ok(items)
}

fn inbox_kind_str(kind: InboxKind) -> &'static str {
    match kind {
        InboxKind::Message | InboxKind::Unknown => "message",
        InboxKind::HarnessHandover => "harness_handover",
        InboxKind::Reminder => "reminder",
        InboxKind::KeepGoing => "keep_going",
        InboxKind::JobEnded => "job_ended",
        InboxKind::PinSourceFailed => "pin_source_failed",
        InboxKind::BoardDismissed => "board_dismissed",
        InboxKind::JobAsking => "job_asking",
        InboxKind::PressUnanswered => "press_unanswered",
        InboxKind::AgentScreenStalled => "agent_screen_stalled",
        InboxKind::AgentQuestion => "agent_question",
        InboxKind::Elevation => "elevation",
    }
}

fn init_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    init_tables(c)?;
    // An empty project key has always meant every project. Keep the original
    // IDs, revisions and copy records until the skill files are safe.
    if c.prepare("SELECT 1 FROM integrations LIMIT 1")?.exists([])? {
        let tx = write_tx(c)?;
        tx.execute_batch(
            "INSERT INTO integration_entries
            SELECT json_extract(details,'$.id'), CASE project WHEN '' THEN details
            ELSE json_set(details,'$.projects',json_array(project)) END FROM integrations;
            INSERT INTO integration_members SELECT json_extract(details,'$.id'), project, kind, name FROM integrations;
            DELETE FROM integrations;",
        )?;
        tx.commit()?;
    }
    // (Added by ARMADA-HOST-1 D to an inbox an earlier build made: what an entry is, and
    // the road it was given by.)
    let has = |column: &str| -> rusqlite::Result<bool> {
        let mut stmt = c.prepare("SELECT 1 FROM pragma_table_info('inbox') WHERE name = ?1")?;
        stmt.exists(params![column])
    };
    if !has("kind")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN kind TEXT NOT NULL DEFAULT 'message'")?;
    }
    if !has("via")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN via TEXT")?;
    }
    // (Taken by a road and not yet known given: put back by the next daemon where this one
    // ended first. See `Db::put_back_unconfirmed`.)
    if !has("handing")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN handing INTEGER NOT NULL DEFAULT 0")?;
    }
    // (What an entry that isn't a plain message is: the reminder it gives again and why,
    // whose words a nudge is in. See `EntryOf`.)
    if !has("reminder_of")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN reminder_of TEXT")?;
    }
    if !has("after_compaction")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN after_compaction INTEGER NOT NULL DEFAULT 0")?;
    }
    if !has("words_by")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN words_by TEXT")?;
    }
    // (A person's files sent with a message, as JSON: ARMADA-HOST-2 B.)
    if !has("files")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN files TEXT")?;
    }
    // (What was selected where a person sent a message from, as the daemon said it then:
    // ARMADA-HOST-3 B2. A daemon from before reads none and writes none.)
    if !has("about")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN about TEXT")?;
    }
    // (Which message bar sent an entry: `"agent"`, `"status"`, `"pins"`, `"pin_press"`, or
    // NULL for CLI/older rows; request 115.)
    if !has("from_bar")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN from_bar TEXT")?;
    }
    if !has("drain_notice")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN drain_notice INTEGER NOT NULL DEFAULT 0")?;
    }
    c.execute_batch("CREATE INDEX IF NOT EXISTS idx_drain_notice ON inbox(tree_id, agent_handle) WHERE drain_notice = 1 AND (delivered_at IS NULL OR handing = 1)")?;
    if !has("kept_because")? {
        c.execute_batch("ALTER TABLE inbox ADD COLUMN kept_because TEXT")?;
    }
    c.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_inbox_agent_created ON inbox(tree_id, agent_handle, created_at DESC) WHERE kind = 'message';
         CREATE INDEX IF NOT EXISTS idx_inbox_tree_created ON inbox(tree_id, created_at DESC) WHERE kind = 'message';",
    )?;
    // (What each event is to a tree's Activity, written with it: ARMADA-HOST-2 B. An older
    // database's events are read for it once, after the daemon has started answering, a step
    // at a time (`Db::fill_activity_step`): here only the columns are made and where that
    // reading is to begin and end is kept, in the one transaction.)
    let events_has = c.prepare("SELECT 1 FROM pragma_table_info('events') WHERE name = 'act'")?.exists([])?;
    if !events_has {
        let tx = write_tx(c)?;
        tx.execute_batch("ALTER TABLE events ADD COLUMN act TEXT; ALTER TABLE events ADD COLUMN act_key TEXT; ALTER TABLE events ADD COLUMN act_n INTEGER; ALTER TABLE events ADD COLUMN act_from INTEGER; ALTER TABLE events ADD COLUMN act_by TEXT; ALTER TABLE events ADD COLUMN act_by_from INTEGER;")?;
        // (Each its own: as one query, `MIN(seq), MAX(seq)`, SQLite read a whole index of the
        // events, 2 s on 1.35M; alone, each is a lookup.)
        let (first, end): (Option<i64>, Option<i64>) = tx.query_row("SELECT (SELECT MIN(seq) FROM events), (SELECT MAX(seq) FROM events)", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if let (Some(first), Some(end)) = (first, end) {
            for (key, value) in [(FILL_FIRST, first), (FILL_NEXT, first), (FILL_END, end)] {
                tx.execute("INSERT INTO daemon_meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value.to_string()])?;
            }
        }
        tx.commit()?;
    } else if !c.prepare("SELECT 1 FROM pragma_table_info('events') WHERE name = 'act_by'")?.exists([])? {
        // (A database a build of this before `act_by` made: its runs said by no one alone.)
        c.execute_batch("ALTER TABLE events ADD COLUMN act_by TEXT; ALTER TABLE events ADD COLUMN act_by_from INTEGER;")?;
    }
    // (Who changed a Status Board entry, a person or not, and how the host knew them:
    // ARMADA-HOST-7 part 2. An entry not changed since is said by no one's word.)
    if !c.prepare("SELECT 1 FROM pragma_table_info('board') WHERE name = 'updated_by_person'")?.exists([])? {
        c.execute_batch("ALTER TABLE board ADD COLUMN updated_by_person INTEGER; ALTER TABLE board ADD COLUMN updated_by_known TEXT;")?;
    }
    // (Made here, before the daemon listens, though each reads every event, the columns
    // all empty or not: about 1.4 s on this host's 1.35M, 1.9 s cold, refused meanwhile as
    // at every start. Made by the reading after it listened, a request that took the lock
    // between them waited for both, 2.9 s, past a hook's 1.5 s.)
    // (Under a name of its own for each list it covers, ARMADA-HOST-7 part 2's with what
    // people did: SQLite takes a partial index only for a query whose list is the index's
    // own, so the list of before, `idx_events_act`, is dropped once, the new one made in its
    // place. An older build on this database again makes its own again, and this one drops
    // it again as it starts.)
    c.execute_batch(&format!(
        "DROP INDEX IF EXISTS idx_events_act;
         CREATE INDEX IF NOT EXISTS idx_events_listed ON events(tree_id, seq, act, act_key, handle, ts) WHERE act IN {LISTED};
         CREATE INDEX IF NOT EXISTS idx_events_act_key ON events(tree_id, act_key, seq) WHERE act_key IS NOT NULL;"
    ))?;
    // (A tree's jobs as `list_jobs` asks for them, at each job's change: those not ended,
    // their list the query's own, and the newest by when each changed. With neither, a
    // listing read every job's record: 210 ms a listing with 100,000 ended and 3 running,
    // 1.2 ms with them (median of 21, dev build, 2026-12-09).)
    c.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_jobs_tree_updated ON jobs(tree_id, updated_at);
         CREATE INDEX IF NOT EXISTS idx_jobs_not_ended ON jobs(tree_id) WHERE json_extract(record_json, '$.status') IN ('queued', 'running');",
    )?;
    // (The archived and the rest, each the newest first by an index of its own, its words
    // `list_jobs`'s: archived first, the rest's newest 200 were read past every one.)
    c.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS idx_jobs_archived ON jobs(tree_id, updated_at) WHERE {JOB_ARCHIVED};
         CREATE INDEX IF NOT EXISTS idx_jobs_not_archived ON jobs(tree_id, updated_at) WHERE {JOB_NOT_ARCHIVED};"
    ))?;
    // (What waits keep, after Activity's step (ARMADA-HOST-5 after 2 B). Its index of each
    // agent's events is made once, at the first start after an update: 1.2 s on 1.35M
    // events, measured on a database of this host's size; 0.05 ms at a start after.)
    init_waits(c)?;
    Ok(())
}

/// What `a`'s record keeps switched on that does nothing for it, and why
/// ([`AgentView::kept_off`]): a command's or Pi's Auto Approve or allow rules from before,
/// which the watch never acts on (`ArmadaEngine::refuse_box_answers`).
fn kept_off(a: &StoredAgent) -> Option<String> {
    let policy = &a.manifest.policy;
    let cli = a.manifest.cli;
    if cli.auto_approve_answers() || (!policy.auto_approve && policy.auto_allow.is_empty()) {
        return None;
    }
    let what = match (policy.auto_approve, policy.auto_allow.is_empty()) {
        (true, true) => "Auto Approve",
        (true, false) => "Auto Approve and its allow rules",
        (false, _) => "its allow rules",
    };
    let why = if cli == olo_armada_proto::CliKind::Command {
        format!("{} shows no box of a harness’s to answer", if a.lineage.opened_by_person { "a terminal" } else { "a command" })
    } else {
        format!("no hook of {}’s own reports a box for {} to answer", cli.display_name(), if policy.auto_allow.is_empty() { "it" } else { "them" })
    };
    Some(format!("{what}, kept on from before: off, as {why}"))
}

/// The events an older database's reading for Activity reads, from `?1` to `?2`: those
/// [`activity_of`] may make something of (a state's change only where it says a quota, a
/// job's end only where it says it failed), oldest first.
fn fill_candidates() -> String {
    let k = |kind: EventKind| serde_json::to_string(&kind).unwrap_or_default();
    let plain: Vec<String> = [
        EventKind::FileSent,
        EventKind::PinAdded,
        EventKind::PinRemoved,
        EventKind::PinChanged,
        EventKind::DecisionAsked,
        EventKind::ApprovalNeeded,
        EventKind::QuestionNeeded,
        EventKind::AgentExited,
        EventKind::AgentIdle,
    ]
    .into_iter()
    .map(|kind| format!("'{}'", k(kind)))
    .collect();
    // (And what a person did, where its event says so.)
    let people: Vec<String> = [EventKind::PersonActed, EventKind::PeerMessage, EventKind::AgentStarted, EventKind::DrainRequested, EventKind::ApprovalResolved, EventKind::BoardUpdated]
        .into_iter()
        .map(|kind| format!("'{}'", k(kind)))
        .collect();
    format!(
        "SELECT seq, tree_id, handle, kind, payload_json, ts FROM events WHERE seq BETWEEN ?1 AND ?2 AND (kind IN ({}) OR (kind = '{}' AND payload_json LIKE '%quota_exhausted%') OR (kind = '{}' AND payload_json LIKE '%failed%') OR (kind IN ({}) AND payload_json LIKE '%\"by_person\"%')) ORDER BY seq",
        plain.join(", "),
        k(EventKind::StateChanged),
        k(EventKind::JobFinished),
        people.join(", ")
    )
}

/// Pin `name`'s run of `tree` as its newest event before `seq` leaves it.
fn run_before(c: &Connection, tree: &str, name: &str, seq: i64) -> rusqlite::Result<Option<RunStands>> {
    c.prepare_cached(&format!("SELECT {RUN_STANDS} FROM events WHERE tree_id = ?1 AND act_key = ?2 AND act IN ('pin', 'pin_changed') AND seq < ?3 ORDER BY seq DESC LIMIT 1"))?
        .query_row(params![tree, name, seq], run_stands)
        .optional()
}

/// Events `lo` to `hi` of an older database made what they are to Activity, by
/// [`activity_of`] as a new one's are; a pin's changes counted into their runs, and what a
/// person did themselves marked seen. A terminal's end is no failure: an older database says
/// no terminal on the event, its agent's record does.
fn fill_batch(c: &Connection, state: &mut FillState, lo: i64, hi: i64) -> rusqlite::Result<()> {
    if state.terminals.is_none() {
        let terminals = c
            .prepare("SELECT tree_id, handle FROM agents WHERE json_valid(manifest_json) AND json_extract(manifest_json, '$.role') = ?1")?
            .query_map(params![olo_armada_proto::TERMINAL_ROLE], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        state.terminals = Some(terminals);
    }
    type Raw = (i64, String, Option<String>, String, String, i64);
    let rows: Vec<Raw> = c.prepare_cached(&fill_candidates())?.query_map(params![lo, hi], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<Result<_, _>>()?;
    let mut write = c.prepare_cached("UPDATE events SET act = ?2, act_key = ?3, act_n = ?4, act_from = ?5, act_by = ?6, act_by_from = ?7 WHERE seq = ?1")?;
    let mut seen = c.prepare_cached("INSERT OR IGNORE INTO activity_marks(seq, person, tree_id, seen_at, archived) VALUES(?1, ?2, ?3, ?4, 0)")?;
    for (seq, tree, handle, kind, payload, ts) in rows {
        let Ok(kind) = serde_json::from_str::<EventKind>(&kind) else { continue };
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null);
        if kind == EventKind::AgentExited && handle.as_ref().is_some_and(|h| state.terminals.as_ref().is_some_and(|t| t.contains(&(tree.clone(), h.clone())))) {
            continue;
        }
        let Some((act, key)) = activity_of(kind, handle.as_deref(), &payload) else { continue };
        let after = if act == act::PIN_CHANGED || act == act::PIN {
            let run = (tree.clone(), key.clone());
            let before = match state.runs.get(&run) {
                Some(stands) => Some(stands.clone()),
                None => run_before(c, &tree, &key, seq)?,
            };
            if act == act::PIN_CHANGED {
                let after = run_after(before.as_ref(), handle.as_deref(), &payload);
                state.runs.insert(run, RunStands { change: true, n: after.n, from: after.from.unwrap_or(seq), by: after.by.clone(), by_from: after.by_from.unwrap_or(seq) });
                Some(after)
            } else {
                state.runs.insert(run, RunStands { change: false, n: 0, from: seq, by: None, by_from: seq });
                None
            }
        } else {
            None
        };
        let (n, from, by, by_from) = after.map_or((None, None, None, None), |a| (Some(a.n), a.from, a.by, a.by_from));
        write.execute(params![seq, act, key, n, from, by, by_from])?;
        if let Some(person) = payload.get("by_person").and_then(|v| v.as_str()).filter(|p| !p.is_empty())
            && payload.get("by_others_too").and_then(|v| v.as_bool()) != Some(true)
        {
            seen.execute(params![seq, person, tree, ts])?;
        }
    }
    Ok(())
}

/// Pin changes written after an older database's events while they were being read (`end`
/// the last of those): each counted into its run again, now that what came before it is read.
fn fill_runs_after(c: &Connection, end: i64) -> rusqlite::Result<()> {
    let later: Vec<(i64, String, String, Option<String>, String)> = c
        .prepare("SELECT seq, tree_id, act_key, handle, payload_json FROM events WHERE seq > ?1 AND act = 'pin_changed' ORDER BY seq")?
        .query_map(params![end], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<_, _>>()?;
    for (seq, tree, name, handle, payload) in later {
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null);
        let after = run_after(run_before(c, &tree, &name, seq)?.as_ref(), handle.as_deref(), &payload);
        c.execute("UPDATE events SET act_n = ?2, act_from = ?3, act_by = ?4, act_by_from = ?5 WHERE seq = ?1", params![seq, after.n, after.from, after.by, after.by_from])?;
    }
    Ok(())
}

/// Who changed a Status Board entry: an agent's handle (or "system"), or a person's name,
/// with how the host knew them.
pub struct BoardBy<'a> {
    pub name: &'a str,
    pub person: Option<olo_armada_proto::KnownBy>,
}

impl BoardBy<'_> {
    fn known_said(&self) -> Option<String> {
        self.person.and_then(|k| serde_json::to_value(k).ok()).and_then(|v| v.as_str().map(str::to_owned))
    }
}

/// What a list reaches back through, newest first, as SQL (a pin's changes and a turn's end
/// apart: a pin's run is read by pin, a turn's end by agent; a person's doings, ARMADA-HOST-7).
pub const LISTED: &str = "('file', 'pin', 'wants', 'agent', 'job', 'people')";

/// An event as a tree's Activity first reads it, before its words: where and whose it is,
/// what it is to Activity and about, and the asking person's marks on it.
#[derive(Clone, Debug)]
pub struct ActRow {
    pub seq: u64,
    pub ts: i64,
    pub handle: Option<String>,
    pub act: String,
    pub key: String,
    pub seen: bool,
    pub archived: bool,
}

fn act_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActRow> {
    Ok(ActRow {
        seq: r.get::<_, i64>(0)? as u64,
        ts: r.get(1)?,
        handle: r.get(2)?,
        act: r.get(3)?,
        key: r.get(4)?,
        seen: r.get::<_, i64>(5)? != 0,
        archived: r.get::<_, i64>(6)? != 0,
    })
}

/// A pin's changes in a row ([`Db::pin_run`]).
#[derive(Clone, Debug)]
pub struct PinRun {
    /// The newest, with the person's marks.
    pub head: ActRow,
    /// Changes in the run, and where it began.
    pub total: u64,
    pub from: u64,
    /// Who made the newest of them alone, and from which on (each of those theirs alone).
    pub by: Option<String>,
    pub by_from: u64,
    /// Of them, those after the newest the person has seen, and the first of those.
    pub unseen: u64,
    pub unseen_from: Option<u64>,
}

/// An agent as a list of what happened needs it ([`Db::agents_now`]).
#[derive(Clone, Debug)]
pub struct AgentNow {
    pub agent_id: String,
    pub handle: String,
    pub parent: Option<String>,
    pub role: Option<String>,
    pub state: AgentState,
    pub wait_state: WaitState,
    pub last_message: Option<String>,
    /// When its conversation was marked unsure, while it is (ARMADA-HOST-20).
    pub unsure_at_ms: Option<i64>,
}

fn init_tables(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS daemon_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS trees (
            tree_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            root_cwd TEXT NOT NULL,
            manifest_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS integrations (
            project TEXT NOT NULL,
            kind TEXT NOT NULL,
            name TEXT NOT NULL,
            details TEXT NOT NULL,
            PRIMARY KEY(project,kind,name)
        );
        CREATE TABLE IF NOT EXISTS integration_entries (
            id TEXT PRIMARY KEY,
            details TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS integration_members (
            id TEXT NOT NULL REFERENCES integration_entries(id) ON DELETE CASCADE,
            project TEXT NOT NULL,
            kind TEXT NOT NULL,
            name TEXT NOT NULL,
            PRIMARY KEY(project, kind, name)
        );
        CREATE INDEX IF NOT EXISTS integration_by_id ON integration_members(id);
        CREATE TABLE IF NOT EXISTS port_forwards (
            id TEXT PRIMARY KEY,
            tree_id TEXT NOT NULL REFERENCES trees(tree_id) ON DELETE CASCADE,
            person TEXT NOT NULL,
            creator TEXT NOT NULL,
            port INTEGER NOT NULL,
            revision INTEGER NOT NULL,
            UNIQUE(tree_id, person, port)
        );
        CREATE TABLE IF NOT EXISTS agents (
            tree_id TEXT NOT NULL,
            handle TEXT NOT NULL,
            agent_id TEXT NOT NULL UNIQUE,
            manifest_json TEXT NOT NULL,
            state_json TEXT NOT NULL,
            wait_state_json TEXT NOT NULL,
            status_note TEXT,
            lineage_json TEXT NOT NULL,
            usage_json TEXT NOT NULL,
            resources_json TEXT NOT NULL,
            last_message TEXT,
            updated_at INTEGER NOT NULL,
            pruned INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (tree_id, handle)
        );
        CREATE TABLE IF NOT EXISTS events (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            ts INTEGER NOT NULL,
            tree_id TEXT NOT NULL,
            agent_id TEXT,
            handle TEXT,
            kind TEXT NOT NULL,
            summary TEXT NOT NULL,
            payload_json TEXT NOT NULL,
            last_message TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_events_tree_seq ON events(tree_id, seq);
        -- (A person's marks on a tree's Activity, by its events: gone with their event,
        -- whatever removes it.)
        CREATE TABLE IF NOT EXISTS activity_marks (
            seq INTEGER NOT NULL,
            person TEXT NOT NULL,
            tree_id TEXT NOT NULL,
            seen_at INTEGER,
            archived INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (seq, person)
        );
        CREATE INDEX IF NOT EXISTS idx_activity_marks_tree ON activity_marks(tree_id, person);
        CREATE TRIGGER IF NOT EXISTS activity_marks_go AFTER DELETE ON events
            BEGIN DELETE FROM activity_marks WHERE seq = OLD.seq; END;
        CREATE TABLE IF NOT EXISTS cursors (
            tree_id TEXT NOT NULL,
            role TEXT NOT NULL,
            last_seq INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (tree_id, role)
        );
        CREATE TABLE IF NOT EXISTS inbox (
            id TEXT PRIMARY KEY,
            tree_id TEXT NOT NULL,
            agent_handle TEXT NOT NULL,
            pinned INTEGER NOT NULL DEFAULT 0,
            body TEXT NOT NULL,
            envelope_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            delivered_at INTEGER,
            consumed_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_inbox_agent ON inbox(tree_id, agent_handle, pinned);
        CREATE TABLE IF NOT EXISTS pins (
            tree_id TEXT NOT NULL,
            name TEXT NOT NULL,
            pin_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (tree_id, name)
        );
        CREATE TABLE IF NOT EXISTS deliveries (
            item_id TEXT PRIMARY KEY,
            tree_id TEXT NOT NULL,
            at_ms INTEGER NOT NULL,
            size INTEGER NOT NULL,
            delivery_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_deliveries_tree ON deliveries(tree_id, at_ms);
        CREATE TABLE IF NOT EXISTS board (
            id TEXT PRIMARY KEY,
            tree_id TEXT NOT NULL,
            section TEXT NOT NULL,
            text TEXT NOT NULL,
            owner TEXT,
            updated_by TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS jobs (
            job_id TEXT PRIMARY KEY,
            tree_id TEXT NOT NULL,
            record_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS slots (
            name TEXT PRIMARY KEY,
            capacity INTEGER NOT NULL,
            held_json TEXT NOT NULL,
            queued_json TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS user_profiles (
            handle TEXT PRIMARY KEY,
            profile_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS notifications (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_handle TEXT NOT NULL,
            ts INTEGER NOT NULL,
            tree_id TEXT NOT NULL,
            handle TEXT,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            urgent INTEGER NOT NULL DEFAULT 0,
            delivered INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS audit_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ts INTEGER NOT NULL,
            actor_json TEXT NOT NULL,
            action TEXT NOT NULL,
            target TEXT NOT NULL,
            detail_json TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS screens (
            screen_id TEXT PRIMARY KEY,
            info_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS vault_items (
            item_id TEXT PRIMARY KEY,
            tree_id TEXT NOT NULL,
            title TEXT NOT NULL,
            category TEXT NOT NULL,
            url TEXT,
            username TEXT,
            source_op_ref TEXT,
            field_keys_json TEXT NOT NULL,
            enc_fields BLOB NOT NULL,
            created_by TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_vault_items_tree ON vault_items(tree_id);
        CREATE TABLE IF NOT EXISTS vault_grants (
            grant_id TEXT PRIMARY KEY,
            tree_id TEXT NOT NULL,
            item_id TEXT NOT NULL,
            grantee_handle TEXT NOT NULL,
            granted_by TEXT NOT NULL,
            allowed_fields_json TEXT NOT NULL,
            granted_at INTEGER NOT NULL,
            expires_at INTEGER,
            note TEXT,
            revoked_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_vault_grants_lookup ON vault_grants(tree_id, grantee_handle, item_id);
        CREATE TABLE IF NOT EXISTS vault_became_shared (
            tree_id TEXT PRIMARY KEY,
            items INTEGER NOT NULL,
            keys INTEGER NOT NULL,
            at INTEGER NOT NULL,
            announced INTEGER NOT NULL DEFAULT 0,
            shell_told INTEGER NOT NULL DEFAULT 0
        );
        ",
    )?;
    // (Columns a table has gained since it was made: added to an older database, its rows
    // read as none. A Vault item's `created_by_agent`, the agent that added it by its id: a
    // daemon of before reads past it. An agent's `refused_json`, what auto mode refused it
    // this turn: the same.)
    for (table, column, kind) in [
        ("inbox", "last_given_at", "INTEGER"),
        ("inbox", "edited_at", "INTEGER"),
        ("vault_items", "created_by_agent", "TEXT"),
        ("agents", "refused_json", "TEXT"),
        ("agents", "codex_wait_menu_dismissals", "INTEGER NOT NULL DEFAULT 0"),
        ("agents", "codex_rate_limit_keeps", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let has: bool = c.prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"))?.exists(params![column])?;
        if !has {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    Ok(())
}

/// An inbox row as read by every query of it (their columns in [`inbox_row`]'s order);
/// `unreadable`, its sender where the row's can't be read.
fn inbox_row(r: &rusqlite::Row<'_>, unreadable: impl FnOnce() -> MessageEnvelope) -> rusqlite::Result<InboxItem> {
    let env_s: String = r.get(5)?;
    let kind: String = r.get(11)?;
    let via: Option<String> = r.get(12)?;
    let words_by: Option<String> = r.get(15)?;
    let files: Option<String> = r.get(16)?;
    let kept_because: Option<String> = r.get(18)?;
    Ok(InboxItem {
        id: r.get(0)?,
        tree_id: r.get(1)?,
        agent_handle: r.get(2)?,
        pinned: r.get::<_, i64>(3)? != 0,
        body: r.get(4)?,
        envelope: serde_json::from_str(&env_s).unwrap_or_else(|_| unreadable()),
        created_at: r.get(6)?,
        delivered_at: r.get(7)?,
        consumed_at: r.get(8)?,
        last_given_at: r.get(9)?,
        edited_at: r.get(10)?,
        kind: serde_json::from_value(serde_json::Value::String(kind)).unwrap_or(InboxKind::Unknown),
        via: via.and_then(|v| serde_json::from_value(serde_json::Value::String(v)).ok()),
        kept_because: kept_because.and_then(|why| serde_json::from_str(&why).ok()),
        reminder_of: r.get(13)?,
        after_compaction: r.get::<_, i64>(14)? != 0,
        words_by: words_by.and_then(|w| serde_json::from_str(&w).ok()),
        files: files.and_then(|f| serde_json::from_str(&f).ok()).unwrap_or_default(),
        about: r.get(17)?,
    })
}

pub(crate) fn unknown_sender() -> MessageEnvelope {
    MessageEnvelope::Relayed { original_person: "unknown".into(), via_agent: "unknown".into(), via_session_id: String::new() }
}

// ---- Waits (`oa wait`, ARMADA-HOST-5) ----

/// What waits keep, made where a database hasn't it yet. A daemon of before opens it as it
/// is, these unknown to it: its retention's purge of events and its prune of an agent still
/// take their rows, by the triggers, which are the database's own whatever build runs.
/// - `turn_words`: a turn's last words whole, by its event, only where its event keeps
///   only their first 4096 characters.
/// - `wait_cursors`: by whom (an agent's id, or `@` and a person's handle) and of which
///   agent, the last of its events given to them.
/// - An index of each agent's events, which a wait reads.
fn init_waits(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS turn_words (
            seq INTEGER PRIMARY KEY,
            words TEXT NOT NULL
        );
        CREATE TRIGGER IF NOT EXISTS turn_words_go AFTER DELETE ON events BEGIN
            DELETE FROM turn_words WHERE seq = OLD.seq;
        END;
        CREATE TABLE IF NOT EXISTS wait_cursors (
            caller TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            tree_id TEXT NOT NULL,
            last_seq INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (caller, agent_id)
        );
        CREATE TRIGGER IF NOT EXISTS wait_cursors_go AFTER DELETE ON agents BEGIN
            DELETE FROM wait_cursors WHERE agent_id = OLD.agent_id OR caller = OLD.agent_id;
        END;
        CREATE INDEX IF NOT EXISTS idx_events_agent_seq ON events(agent_id, seq) WHERE agent_id IS NOT NULL;
        ",
    )
}

/// An event from a row of `seq, ts, tree_id, agent_id, handle, kind, summary, payload_json,
/// last_message`.
fn event_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArmadaEvent> {
    let kind_s: String = r.get(5)?;
    let payload_s: String = r.get(7)?;
    Ok(ArmadaEvent {
        seq: r.get::<_, i64>(0)? as u64,
        ts: r.get(1)?,
        tree_id: r.get(2)?,
        agent_id: r.get(3)?,
        handle: r.get(4)?,
        kind: serde_json::from_str(&kind_s).unwrap_or(EventKind::Unknown),
        summary: r.get(6)?,
        payload: serde_json::from_str(&payload_s).unwrap_or(serde_json::Value::Null),
        last_message: r.get(8)?,
    })
}

const EVENT_COLUMNS: &str = "seq, ts, tree_id, agent_id, handle, kind, summary, payload_json, last_message";

impl Db {
    /// The whole words kept of these events', by event.
    pub fn turn_words_of(&self, seqs: &[u64]) -> Result<std::collections::HashMap<u64, String>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached("SELECT words FROM turn_words WHERE seq = ?1")?;
        let mut out = std::collections::HashMap::new();
        for seq in seqs {
            if let Some(words) = stmt.query_row(params![*seq as i64], |r| r.get::<_, String>(0)).optional()? {
                out.insert(*seq, words);
            }
        }
        Ok(out)
    }

    /// Agent `agent_id`'s events after `since` of `kinds`, oldest first, `limit` at most.
    pub fn agent_events_since(&self, agent_id: &str, since: u64, kinds: &[EventKind], limit: usize) -> Result<Vec<ArmadaEvent>, DbError> {
        self.agent_events(agent_id, since, kinds, limit, false)
    }

    /// Agent `agent_id`'s latest events of `kinds`, newest first, `limit` at most.
    pub fn agent_events_latest(&self, agent_id: &str, kinds: &[EventKind], limit: usize) -> Result<Vec<ArmadaEvent>, DbError> {
        self.agent_events(agent_id, 0, kinds, limit, true)
    }

    fn agent_events(&self, agent_id: &str, since: u64, kinds: &[EventKind], limit: usize, newest_first: bool) -> Result<Vec<ArmadaEvent>, DbError> {
        let mut values: Vec<rusqlite::types::Value> = vec![agent_id.to_owned().into(), (since as i64).into()];
        for kind in kinds {
            values.push(serde_json::to_string(kind)?.into());
        }
        values.push((limit.max(1) as i64).into());
        let marks: Vec<String> = (0..kinds.len()).map(|i| format!("?{}", i + 3)).collect();
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM events WHERE agent_id = ?1 AND seq > ?2 AND kind IN ({}) ORDER BY seq {} LIMIT ?{}",
            marks.join(","),
            if newest_first { "DESC" } else { "ASC" },
            kinds.len() + 3
        );
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), event_of)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The tree's events after `since` of `kinds` (none: all) of agents `handles` (none:
    /// all, and the tree's own), oldest first, `limit` at most (0: 200; 1000 at most).
    pub fn list_events_of(&self, tree_id: &str, since: u64, kinds: &[EventKind], handles: &[String], limit: usize) -> Result<Vec<ArmadaEvent>, DbError> {
        if handles.is_empty() {
            return self.list_events_since(tree_id, since, kinds, limit);
        }
        let mut values: Vec<rusqlite::types::Value> = vec![tree_id.to_owned().into(), (since as i64).into()];
        let mut sql = format!("SELECT {EVENT_COLUMNS} FROM events WHERE tree_id = ?1 AND seq > ?2");
        let marks = |values: &mut Vec<rusqlite::types::Value>, said: Vec<String>| {
            let from = values.len() + 1;
            let n = said.len();
            values.extend(said.into_iter().map(rusqlite::types::Value::from));
            (from..from + n).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",")
        };
        let kinds_said = kinds.iter().map(serde_json::to_string).collect::<Result<Vec<_>, _>>()?;
        if !kinds_said.is_empty() {
            sql += &format!(" AND kind IN ({})", marks(&mut values, kinds_said));
        }
        sql += &format!(" AND handle IN ({})", marks(&mut values, handles.to_vec()));
        values.push((if limit == 0 { 200 } else { limit.min(1000) } as i64).into());
        sql += &format!(" ORDER BY seq ASC LIMIT ?{}", values.len());
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), event_of)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The last of agent `agent_id`'s events given to `caller` by its waits, if any.
    pub fn wait_cursor(&self, caller: &str, agent_id: &str) -> Result<Option<u64>, DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let seq: Option<i64> = c.query_row("SELECT last_seq FROM wait_cursors WHERE caller = ?1 AND agent_id = ?2", params![caller, agent_id], |r| r.get(0)).optional()?;
        Ok(seq.map(|s| s as u64))
    }

    /// `caller` given agent `agent_id`'s events up to `seq`: its cursor moved there, never
    /// back. `first`: only where it has none yet.
    pub fn set_wait_cursor(&self, caller: &str, agent_id: &str, tree_id: &str, seq: u64, first: bool) -> Result<(), DbError> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let sql = if first {
            "INSERT INTO wait_cursors(caller, agent_id, tree_id, last_seq, updated_at) VALUES(?1, ?2, ?3, ?4, ?5) ON CONFLICT(caller, agent_id) DO NOTHING"
        } else {
            "INSERT INTO wait_cursors(caller, agent_id, tree_id, last_seq, updated_at) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(caller, agent_id) DO UPDATE SET last_seq = MAX(last_seq, excluded.last_seq), updated_at = excluded.updated_at"
        };
        c.execute(sql, params![caller, agent_id, tree_id, seq as i64, now_ms()])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every transaction of the crate begins through [`write_tx`], IMMEDIATE: one begun any
    /// other way (DEFERRED, as rusqlite's `transaction()` begins one) is refused at its first
    /// write, at once, while another connection writes, as the settle of the old tree of
    /// terminals was. Read in the crate's source, each file's tests apart, so a change that
    /// begins one otherwise is told here and not by a refusal under load.
    #[test]
    fn every_transaction_begins_through_write_tx() {
        let begins = ["transaction(", "transaction_with_behavior(", "Transaction::new", "savepoint(", "execute_batch(\"BEGIN", "execute(\"BEGIN"];
        let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut found = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                // (To the file's tests, `mod tests` or `pub(crate) mod tests`: theirs are apart.)
                for line in text.lines().map(str::trim).take_while(|l| !l.ends_with("mod tests {")).filter(|l| !l.starts_with("//")) {
                    if begins.iter().any(|b| line.contains(b)) {
                        found.push(format!("{}: {line}", path.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap().display()));
                    }
                }
            }
        }
        assert_eq!(found, ["src/db.rs: Transaction::new_unchecked(c, TransactionBehavior::Immediate)"], "a transaction begun other than by `write_tx`");
    }

    /// Another connection's write, begun now and holding the write lock, `sql` done in it
    /// and committed after 300 ms: what it changed is seen only then. (The connection is the
    /// thread's: closed as it ends, however the test does. Its commit waits on no disk,
    /// `synchronous = OFF`: at SQLite's own `FULL` it waited on one, and on a computer
    /// writing hard it held the lock past the writer's 5 s, which said `Busy`, as it should.)
    fn written_meanwhile(path: &Path, sql: &str) -> std::thread::JoinHandle<()> {
        let other = Connection::open(path).unwrap();
        other.execute_batch(&format!("PRAGMA synchronous = OFF; BEGIN IMMEDIATE; {sql}")).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            other.execute_batch("COMMIT").unwrap();
        })
    }

    /// Each that looks before it takes the write lock waits for another connection's write,
    /// and does what it reads under the lock, never what it saw first: the settle of the old
    /// tree of terminals (it held a terminal, then held nothing: swept, not named), the
    /// forgetting of agents marked pruned (a second marked meanwhile: both go), what is kept
    /// for an agent (one given meanwhile: the other alone taken) and a person's marks
    /// carried (carried meanwhile: not again); and a mark, which looks at nothing before the
    /// lock (an event moved into the project meanwhile: marked). Begun DEFERRED, each was
    /// refused.
    #[test]
    fn each_writer_does_what_it_reads_under_the_lock() {
        let dir = crate::engine::tests::short_test_dir("db-test");
        let path = dir.join("armada.db");
        let db = Db::open(&path).unwrap();
        let old = olo_armada_proto::project::OLD_TERMINALS;
        db.upsert_tree(&serde_json::from_value(serde_json::json!({ "tree_id": old, "name": old, "root_cwd": "/var/tmp" })).unwrap()).unwrap();
        db.upsert_agent(&AgentManifest::minimal(old, "term-1", olo_armada_proto::CliKind::Command, "/var/tmp")).unwrap();
        let meanwhile = written_meanwhile(&path, &format!("DELETE FROM agents WHERE tree_id = '{old}'"));
        let settled = db.settle_old_terminals(false);
        meanwhile.join().unwrap();
        assert!(matches!(settled, Ok(OldTerminals::Gone { .. })), "{settled:?}");

        for handle in ["a", "b"] {
            db.upsert_agent(&AgentManifest::minimal("site", handle, olo_armada_proto::CliKind::Command, "/var/tmp")).unwrap();
        }
        db.conn.lock().unwrap().execute("UPDATE agents SET pruned = 1 WHERE handle = 'a'", []).unwrap();
        let meanwhile = written_meanwhile(&path, "UPDATE agents SET pruned = 1 WHERE handle = 'b'");
        let forgot = forget_marked_pruned(&db.conn.lock().unwrap());
        meanwhile.join().unwrap();
        forgot.unwrap();
        let left: i64 = db.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM agents WHERE tree_id = 'site'", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "an agent marked pruned meanwhile was kept");

        let person = MessageEnvelope::Human { user: olo_armada_proto::UserIdentity { handle: "sam".into(), email: String::new(), display_name: "Sam".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } }, place: None };
        let kept = |body: &str| db.add_inbox_entry("site", "c", body, &person, false, InboxKind::Message, None).unwrap().id;
        let (given, waiting) = (kept("given meanwhile"), kept("still kept"));
        let meanwhile = written_meanwhile(&path, &format!("UPDATE inbox SET delivered_at = 1, via = 'typed' WHERE id = '{given}'"));
        let taken = db.take_kept("site", "c", DeliveryRoad::Typed, |_| true);
        meanwhile.join().unwrap();
        assert_eq!(taken.unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>(), [waiting], "an entry given meanwhile was taken again");

        let seq = db.append_event("elsewhere", None, None, EventKind::DaemonNotice, "noticed", serde_json::Value::Null, None).unwrap().seq;
        let meanwhile = written_meanwhile(&path, &format!("UPDATE events SET tree_id = 'site' WHERE seq = {seq}"));
        let marked = db.mark_activity("site", "acct", &[seq], Some(true), None);
        meanwhile.join().unwrap();
        assert_eq!(marked.unwrap(), 1, "an event moved into the project meanwhile wasn't marked");
        let meanwhile = written_meanwhile(&path, &format!("INSERT INTO daemon_meta(key, value) VALUES('{MARKS_CARRIED}sam', 'carried')"));
        let carried = db.carry_marks("acct", "sam");
        meanwhile.join().unwrap();
        assert!(!carried.unwrap(), "marks carried meanwhile were carried again");
        let sams: i64 = db.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM activity_marks WHERE person = 'sam'", [], |r| r.get(0)).unwrap();
        assert_eq!(sams, 0);
    }

    /// An agent of a name a build from before marked pruned, left where a start couldn't
    /// forget it (another connection held the write lock), is a new one: never the old
    /// one's id, nor what was kept for it.
    #[test]
    fn a_name_marked_pruned_is_never_taken_up() {
        let dir = crate::engine::tests::short_test_dir("db-test");
        let db = Db::open(dir.join("armada.db")).unwrap();
        let manifest = AgentManifest::minimal("site", "qa", olo_armada_proto::CliKind::Command, "/var/tmp");
        let before = db.upsert_agent(&manifest).unwrap();
        let person = MessageEnvelope::Human { user: olo_armada_proto::UserIdentity { handle: "sam".into(), email: String::new(), display_name: "Sam".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } }, place: None };
        db.add_inbox_entry("site", "qa", "for the one before", &person, false, InboxKind::Message, None).unwrap();
        db.conn.lock().unwrap().execute("UPDATE agents SET pruned = 1 WHERE handle = 'qa'", []).unwrap();
        let after = db.upsert_agent(&manifest).unwrap();
        assert_ne!(after.agent_id, before.agent_id, "the old one's id was taken up");
        assert!(db.list_inbox("site", "qa", false).unwrap().is_empty(), "what was kept for the old one was the new one's");
    }

    /// An agent's saves are told with times each later than every one before, in this run
    /// and the ones before it, and each record handed back carries the time it was saved at:
    /// what an app keeps of an agent is the newest it was told. (A save's record kept the
    /// time it was read at, so what was told from it looked no newer than a list read before
    /// the change; and a clock set back before the daemon started again gave its first saves
    /// times older than what apps were showing.)
    #[test]
    fn each_save_of_an_agent_is_later_than_every_one_before_it_across_runs() {
        let dir = crate::engine::tests::short_test_dir("db-test");
        let path = dir.join("armada.db");
        let db = Db::open(&path).unwrap();
        db.upsert_agent(&AgentManifest::minimal("website", "term", olo_armada_proto::CliKind::Command, "/")).unwrap();
        // (Saved a day ahead of this clock, as by a clock since set back a day.)
        let ahead = now_ms() + 86_400_000;
        db.conn.lock().unwrap().execute("UPDATE agents SET updated_at = ?1", params![ahead]).unwrap();
        drop(db);
        let db = Db::open(&path).unwrap();
        let mut agent = db.get_agent("website", "term").unwrap();
        let mut told = vec![agent.updated_at];
        for note in ["one", "two"] {
            agent.status_note = Some(note.into());
            db.save_agent(&mut agent).unwrap();
            told.push(agent.updated_at);
            assert_eq!(db.get_agent("website", "term").unwrap().updated_at, agent.updated_at, "a save's record was handed back with another time than it was saved at");
        }
        let changed = db.update_agent("website", "term", |a| a.status_note = Some("three".into())).unwrap();
        told.push(changed.updated_at);
        assert!(told.windows(2).all(|w| w[1] > w[0]), "an agent's saves weren't each later than the one before: {told:?}");
    }
    /// A tree's retention takes away the messages it gave before then, as it does its events:
    /// never one not yet given, however old (it is still to be given), nor a reminder, nor
    /// one given since. (Since ARMADA-HOST-1 D every message is kept as a queue's entry, and
    /// given ones were never taken away: they piled up for good.)
    #[test]
    fn retention_takes_the_messages_given_before_it_and_keeps_the_rest() {
        let dir = crate::engine::tests::TestDir::make("olo-db-", "", usize::MAX, None);
        let db = Db::open(dir.join("armada.db")).unwrap();
        let person = MessageEnvelope::Human { user: olo_armada_proto::UserIdentity { handle: "sam".into(), email: String::new(), display_name: "Sam".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 1 } }, place: None };
        let entry = |body: &str, pinned: bool, given: bool| {
            db.add_inbox_entry("site", "b-1", body, &person, pinned, if pinned { InboxKind::Reminder } else { InboxKind::Message }, given.then_some(DeliveryRoad::Typed)).unwrap().id
        };
        let (old_given, old_waiting, old_reminder, new_given) = (entry("given long ago", false, true), entry("still to give", false, false), entry("a standing rule", true, true), entry("given now", false, true));
        let (now, day) = (now_ms(), 86_400_000);
        for id in [&old_given, &old_waiting, &old_reminder] {
            db.conn.lock().unwrap().execute("UPDATE inbox SET created_at = ?1, delivered_at = CASE WHEN delivered_at IS NULL THEN NULL ELSE ?1 END WHERE id = ?2", params![now - 3 * day, id]).unwrap();
        }
        let (_, _, messages) = db.purge_retention("site", now - day).unwrap();
        let left: Vec<String> = db.list_inbox("site", "b-1", false).unwrap().into_iter().map(|i| i.id).collect();
        assert_eq!(messages, 1);
        assert!(!left.contains(&old_given), "a message given before the retention was kept");
        for (kept, what) in [(&old_waiting, "a message not yet given"), (&old_reminder, "a reminder"), (&new_given, "a message given since")] {
            assert!(left.contains(kept), "{what} was taken away");
        }
    }
}
