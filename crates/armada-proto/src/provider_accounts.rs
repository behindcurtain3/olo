//! The operator asks for this view separately. Agent notices and older
//! Providers clients never receive a host's account directory.
use crate::{AccountReason, CliKind};
use serde::{Deserialize, Serialize};

pub const REVISION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    List { revision: u32 },
    Mode { revision: u32, cli: CliKind, target: Mode },
    Change { revision: u32, cli: CliKind, account: String },
    StopNow { revision: u32, cli: CliKind },
    ClearPin { revision: u32, cli: CliKind, operation: String, tree: String, handle: String },
    Confirm { revision: u32, cli: CliKind, operation: String, consent: bool },
    Retry { revision: u32, cli: CliKind, operation: String },
}

impl Command {
    pub fn revision(&self) -> u32 {
        match self {
            Self::List { revision }
            | Self::Mode { revision, .. }
            | Self::Change { revision, .. }
            | Self::StopNow { revision, .. }
            | Self::ClearPin { revision, .. }
            | Self::Confirm { revision, .. }
            | Self::Retry { revision, .. } => *revision,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preview {
    pub revision: u32,
    pub cli: CliKind,
    pub operation: String,
    pub action: Action,
    pub generation: u64,
    pub target: Option<Mode>,
    pub next_account: Option<String>,
    pub affected: Vec<Affected>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<Waiting>,
    pub missing: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Affected {
    pub tree: String,
    pub handle: String,
    pub running: bool,
    pub jobs: Vec<String>,
    pub conflicts: Vec<Conflict>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Conflict {
    Pin,
    OptOut,
    Override,
    Unconfirmed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub revision: u32,
    pub programs: Vec<Program>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Program {
    pub cli: CliKind,
    pub mode: Option<Mode>,
    pub phase: Phase,
    pub generation: Option<u64>,
    pub change_id: Option<String>,
    pub counts: Counts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<Waiting>,
    /// Delay from the host read to the next time-dependent change.
    /// A client asks again once, even if its clock differs from the host's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_after_ms: Option<u64>,
    pub next_account: Option<String>,
    pub wake: Option<i64>,
    pub expected_reset: Option<i64>,
    pub reason: Option<Reason>,
    pub fault: bool,
    pub actions: Vec<Action>,
    /// The host returns accounts in saved order, including disabled entries.
    pub accounts: Vec<Account>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Waiting {
    pub tree: String,
    pub handle: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Counts {
    pub projects: usize,
    pub runs: usize,
    pub jobs: usize,
    pub pending: usize,
    pub paused: usize,
    pub missing: usize,
    pub stopped: usize,
    pub saved: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Direct,
    TokenPool,
    AccountPool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Ready,
    SigningIn,
    Pausing,
    Stopping,
    Syncing,
    Switching,
    Starting,
    Blocked,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Ownership(AccountReason),
    NoAccount,
    WaitingForQuota,
    ModeChange,
    SaveFailed,
    Unverified,
    Repair,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Mode,
    Add,
    Change,
    StopNow,
    Retry,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub label: Option<String>,
    pub active: bool,
    pub disabled: bool,
    pub sign_in: u64,
    pub revision: u64,
    pub eligibility: Eligibility,
    pub reading: Reading,
    pub windows: Vec<Window>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Eligibility {
    Active,
    Disabled,
    Rejected,
    Limited,
    Check,
    Ready,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    Unavailable,
    LastSession,
    Current,
    Conflict,
}

/// Times are Unix milliseconds. Remaining is an unrounded percentage.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Window {
    pub bucket: String,
    pub period: Period,
    pub remaining: f64,
    pub source: Source,
    pub observed: i64,
    pub reset: Option<i64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Rollout,
    Footer,
    Status,
    Transcript,
    StopFailure,
    Screen,
    Native,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    FiveHours,
    Week,
    Model,
    Account,
}
