//! The person's read-only host watch. A frame replaces whole project rows.
//! Keys and cursors belong to this stream. Reconnect with a fresh listing.
use serde::{Deserialize, Serialize};

pub const HEADER: &str = "HELM";
pub const VERSION: u8 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub epoch: String,
    /// Zero for the initial listing, then consecutive. No resume across gaps.
    pub cursor: u64,
    pub host: Option<Host>,
    pub projects: Vec<Project>,
    pub removed: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub build: Option<(usize, u32)>,
    pub release: Option<String>,
    pub pending: Vec<String>,
    pub blocked: Vec<String>,
    pub hold_until: Option<i64>,
    pub hold_reason: Option<String>,
    pub reading: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub tree: String,
    pub name: String,
    pub lead: Option<Lead>,
    pub handles: Vec<String>,
    pub working: usize,
    pub idle: usize,
    pub blocked: usize,
    pub stopped: usize,
    pub jobs: usize,
    /// Present when this host accepts JobHistory. Scoped to this listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<u64>,
    pub highlight: String,
    pub latest: Option<Milestone>,
    pub requests: Vec<Need>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lead {
    pub id: String,
    pub handle: String,
    /// The PTY ID. A preview also needs the endpoint generation.
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn: Option<u64>,
    pub state: State,
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    Working,
    Draining,
    Paused,
    Idle,
    Blocked,
    Stopped,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Milestone {
    pub seq: u64,
    pub at: i64,
    pub what: What,
    pub by: String,
    pub text: String,
}

/// Only the label and short public object of an event belong on a row.
/// A file note, terminal line or activity payload never crosses this link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Pinned,
    Unpinned,
    Decision,
    Board,
    Lead,
    Started,
    Stopped,
    Resumed,
    Passed,
    Failed,
    Cancelled,
    Sent,
    Updated,
    Renamed,
    Exited,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub at: i64,
    pub by: Option<String>,
    pub text: String,
    pub target: Target,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", rename_all = "snake_case")]
pub enum Target {
    Agent { id: String, run: Option<String>, reason: Reason },
    Job { id: String, failed: bool },
    Decision { id: String },
    Pin { name: String, created: i64 },
    Activity { seq: u64 },
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Approval(String),
    Question(String),
    Choice,
    SignIn,
    Quota(Option<i64>),
    Filter,
    Exit(i32),
    CutOff,
    Conversation,
}

/// Only the Jobs list's public fields belong in history. Open a specific
/// job to request its private details with the current reader's permissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub name: String,
    pub by: Option<String>,
    pub status: crate::JobStatus,
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub start_failed: bool,
    pub unknown: bool,
    pub archived: bool,
    pub asking: bool,
    pub at: i64,
}

impl From<crate::JobRecord> for Run {
    fn from(job: crate::JobRecord) -> Self {
        Self {
            id: job.job_id,
            name: job.name.chars().take(512).collect(),
            by: job.requested_by.map(|s| s.chars().take(128).collect()),
            status: job.status,
            code: job.exit_code,
            signal: job.signal,
            start_failed: job.start_error.is_some(),
            unknown: job.end_unknown.is_some(),
            archived: job.archived_at.is_some(),
            asking: job.asking,
            at: job.finished_at.or(job.started_at).unwrap_or(job.created_at),
        }
    }
}

pub const HISTORY_PAGE: usize = 128;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryPage {
    pub runs: Vec<Run>,
    pub before: Option<(i64, i64)>,
}
