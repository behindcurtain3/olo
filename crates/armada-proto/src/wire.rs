//! Wire RPC protocol between `olo-armada` desktop client, `oa` CLI, and `olo-armadad`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    events::{
        AgyAuthStatus, AgyLoginSession, ArmadaEvent, BoardEntry, BoardSection, EventKind, InboxItem, JobRecord, MessageEnvelope, PinInfo, PoolAccountInfo, PoolStatus, PresenceEntry,
        ProviderConfigInfo, QueuedNotification, RemoteScreenInfo, SendReceipt, SlotInfo, LockInfo, UserIdentity, UserProfile, VaultFieldPayload, VaultItemDetail, VaultItemSummary,
        VaultSecretValue, VaultShare, VaultSnapshot,
    },
    state::{AgentView, UsageStats, WaitState},
    types::{AgentManifest, CliKind, Effort, TreeManifest},
};

/// A session command. Only the daemon spells the command that reaches the PTY.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalAction {
    Show,
    Set { text: String },
    Update { text: String },
    Clear,
}

impl GoalAction {
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Set { text } | Self::Update { text } => Some(text),
            _ => None,
        }
    }

    pub fn supports(cli: CliKind) -> bool {
        matches!(cli, CliKind::Claude | CliKind::Codex | CliKind::Antigravity)
    }

    pub fn can_clear(cli: CliKind) -> bool {
        matches!(cli, CliKind::Claude | CliKind::Codex)
    }

    /// Keep a goal on one input line. Some CLIs read these exact words as controls.
    pub fn valid_text(text: &str) -> bool {
        !text.trim().is_empty()
            && text.len() <= 512
            && !text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            && !matches!(text.trim().to_ascii_lowercase().as_str(), "edit" | "pause" | "resume" | "clear" | "stop" | "off" | "reset" | "none" | "cancel")
    }
}

/// The last request in this run. Sent only means the PTY received the command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Unknown,
    Queued,
    Sent,
    Confirmed,
    NeedsConfirmation,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalReceipt {
    pub cli: CliKind,
    pub request: Option<GoalAction>,
    pub status: GoalStatus,
    /// The CLI currently displays its active goal indicator.
    pub active: bool,
}

/// Result of a unified cross-CLI verb (`compact`, `set-effort`, `context`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VerbResult {
    pub supported: bool,
    pub applied: bool,
    pub message: String,
    #[serde(default)]
    pub effective_effort: Option<Effort>,
    #[serde(default)]
    pub context_before: Option<UsageStats>,
    #[serde(default)]
    pub context_after: Option<UsageStats>,
}

/// Target selector for `oa send`, `oa tree up`, `oa tree drain`, etc.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetSelector {
    pub tree_id: String,
    #[serde(default)]
    pub handles: Vec<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub provider_account: Option<String>,
    #[serde(default)]
    pub parent_handle: Option<String>,
}

/// A project on the host (a tree, as the wire and `oa` call it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeSummary {
    pub tree_id: String,
    pub name: String,
    pub root_cwd: String,
    #[serde(default)]
    pub owner_role_handle: Option<String>,
    /// Its lead now, as the daemon decides it: the agent it names, else its one parentless
    /// harness agent (none from a daemon from before). What a lead writes to from another
    /// project ([`Request::Tell`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    pub total_agents: usize,
    pub live_agents: usize,
    pub attention_count: usize,
    /// How many of its pins want the person: their agents ask, or they wait on them
    /// ([`crate::PinInfo::wants_person`]). (0 from an older daemon.)
    #[serde(default)]
    pub pins_wanting: usize,
}

/// What a folder on the host holds ([`Request::FsList`]): for choosing an agent's or a
/// terminal's working folder from the desktop.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirListing {
    /// The folder listed, absolute and with its links followed.
    pub path: String,
    /// The folder above it, none at `/`.
    #[serde(default)]
    pub parent: Option<String>,
    /// The daemon's account's home.
    pub home: String,
    /// Its folders (and files, when asked for), by name; hidden ones only when asked for.
    pub entries: Vec<DirEntryInfo>,
    /// True when it holds more than [`DirListing::MAX`] and the rest was left out.
    #[serde(default)]
    pub truncated: bool,
}

impl DirListing {
    /// The most entries one listing carries.
    pub const MAX: usize = 4000;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntryInfo {
    pub name: String,
    pub is_dir: bool,
}

/// The pool socket and Armada advertise this capability separately.
/// A peer that omits it can serve an ordinary Token Pool.
pub const ACCOUNT_POOL_REVISION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountReason {
    Missing,
    Unreadable,
    Unfinished,
    Managed,
    CodexStatus,
    ClaudeStatus,
    AgyStatus,
    CheckRepair,
    Unreachable,
    Incompatible,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckFile {
    Auth,
    Profile,
    Revision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRepair {
    pub account: u64,
    pub file: CheckFile,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountHold {
    pub programs: Vec<crate::CliKind>,
    pub reason: AccountReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<CheckRepair>,
}

impl AccountHold {
    pub fn names(&self) -> String {
        self.programs.iter().map(|cli| cli.display_name()).collect::<Vec<_>>().join(", ")
    }

    pub fn template(&self) -> &'static str {
        match self.reason {
            AccountReason::CheckRepair if self.repair.is_some() => "{} cannot start. The file {file} for account {account} changed during a quota check. Restore {file} from {file}.before-check in the same folder and try again.",
            AccountReason::Missing => "{} cannot start because pool.accounts is missing. Restore the file from backup.",
            AccountReason::Unreadable => "{} cannot start because the pool cannot read the ownership record. Restore the record and its key from backup.",
            AccountReason::CheckRepair | AccountReason::Unknown => "{} cannot start because this pool does not recognize the ownership record. Install the matching Olo version.",
            AccountReason::Unfinished => "{} cannot start because an account change is unfinished. Resume the change in Providers.",
            AccountReason::Managed => "{} cannot start because this daemon cannot launch Account Pool agents. Update Olo Agent Armada on the host.",
            AccountReason::CodexStatus => "{} cannot start. Armada’s settings in config.toml changed. Restore the previous tui.status_line list with five-hour-limit and weekly-limit first.",
            AccountReason::ClaudeStatus => "{} cannot start. Armada’s settings in settings.json changed. Restore statusLine.type and statusLine.command to the values Armada set.",
            AccountReason::AgyStatus => "{} cannot start. Armada’s settings in .gemini/antigravity-cli/settings.json changed. Restore statusLine.command and usageIndicators to the values Armada set.",
            AccountReason::Unreachable => "{} cannot start because the pool host cannot confirm ownership. Restart the pool host.",
            AccountReason::Incompatible => "{} cannot start because the pool host cannot report ownership. Update the pool host.",
        }
    }

    pub fn line(&self) -> String {
        self.describe(self.template())
    }

    pub fn describe(&self, template: &str) -> String {
        let text = template.replace("{}", &self.names());
        let Some(repair) = self.repair else { return text };
        let file = match repair.file {
            CheckFile::Revision => ".revision",
            CheckFile::Profile => ".claude.json",
            CheckFile::Auth => match self.programs.first() {
                Some(crate::CliKind::Codex) => "auth.json",
                Some(crate::CliKind::Claude) => ".credentials.json",
                _ => "antigravity-oauth-token",
            },
        };
        text.replace("{account}", &format!("{:016x}", repair.account)).replace("{file}", file)
    }
}

/// The pool that answered this daemon and its client switches. Agents
/// may read these settings. Only people can request the account list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TokenPool {
    Isolated,
    Unavailable,
    Connected { hosted: bool, proxy_port: u16, on: bool, claude: bool, codex: bool },
}

/// Daemon status & hold info.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_pool_revision: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_holds: Vec<AccountHold>,
    /// The highest wire level this host understands. Older hosts omit it.
    #[serde(default)]
    pub wire: u32,
    pub version: String,
    pub protocol_version: u32,
    pub pid: u32,
    pub user: String,
    pub home: String,
    pub uptime_secs: u64,
    /// SHA-256 of the daemon's own executable (none from a daemon older than this field):
    /// how a client that carries a daemon tells the host's is another build than its own.
    #[serde(default)]
    pub build_sha256: Option<String>,
    /// The machine it runs on (`x86_64`, `aarch64`), for a client that carries a daemon to
    /// know whether its own is one this host can run.
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub system_elevation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation_holder: Option<crate::ElevationHolder>,
    #[serde(default)]
    pub upgrade_hold_until: Option<i64>,
    #[serde(default)]
    pub upgrade_hold_reason: Option<String>,
    pub trees: usize,
    pub live_agents: usize,
    pub connected_users: usize,
    #[serde(default)]
    pub monitor_heartbeat_ms: i64,
    /// What watches the agents is asleep, with none alive to watch: its last heartbeat is
    /// as old as that, and nothing is wrong.
    #[serde(default)]
    pub monitor_at_rest: bool,
    /// Every agent view it tells, listed, pushed or answered, carries the time its agent was
    /// saved at, each save later than every one before: of two views of one agent, the
    /// later is the newer. (None from a daemon older than this field, whose pushes carried
    /// the time the agent was read at: a client keeps what it was told last.)
    #[serde(default)]
    pub ordered_views: bool,
    /// Version of the read-only summary stream on the operator socket.
    #[serde(default)]
    pub helm: u8,
    /// Read-only terminal cells on a separate operator stream.
    #[serde(default)]
    pub helm_preview: u8,
    /// The host can preview and apply a harness or model change.
    #[serde(default)]
    pub change_harness: bool,
    /// It takes files both ways ([`crate::files`]): a person's put in an agent's folder,
    /// and an agent's to the people of its tree. (None from a daemon older:
    /// the app asks it for neither.)
    #[serde(default)]
    pub files: bool,
    /// Agents whose manifest still names folders to keep them from or to (`policy.path_acl`),
    /// which no build since ARMADA-HOST-15 (2026-12-08) keeps, as `TREE/HANDLE`; and kinds of a
    /// tree's that name them, as `TREE kind NAME`. Each till it is saved without them, or
    /// they are taken out of all at once ([`Request::PathLimitsRemove`]). (Told a person,
    /// never an agent.)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_limits_unkept: Vec<String>,
    /// The `~/.ssh` of its own a build before ARMADA-HOST-15 gave each agent, left where it is,
    /// unused, till its agent is pruned. (Told a person, never an agent.)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old_ssh_folders: Vec<OldSshFolder>,
    /// What of the account's every agent can use as the account does, there being no
    /// sandbox: those of `~/.1password`, `~/.gnupg`, `~/.config/op` and
    /// `~/.bitwarden-ssh-agent.sock` its home holds, and each private key in `~/.ssh`, by
    /// its file's name (never what is in it), each as `~/PATH`. (Told a person, never an
    /// agent.)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_secrets: Vec<String>,
    /// Agents whose run a build before ARMADA-HOST-15 (2026-12-08) started in a sandbox,
    /// taken up as it was and in it till the agent is started again, as `TREE/HANDLE`.
    /// (Told a person, never an agent.)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old_sandboxes: Vec<String>,
    /// It keeps projects as a person makes them: it makes them from a name and a folder
    /// ([`Request::ProjectCreate`]), changes them ([`Request::ProjectEdit`]), says when one is
    /// made or changed ([`ServerPush::TreesUpdated`]), and starts no agent or terminal outside
    /// one (ARMADA-HOST-12). (None from a daemon older: the app makes a project with
    /// [`Request::TreeCreate`] there, in a folder that is there, and changes none.)
    #[serde(default)]
    pub projects: bool,
    /// The account's temporary folder, the `TMPDIR` of everything the daemon starts (an
    /// agent's a folder of its own in it): `~/tmp` (said so); else, a test's or a scratch
    /// daemon's, or where `~/tmp` couldn't be used, the folder used. (A daemon from before
    /// says none.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_dir: Option<String>,
    /// Why `~/tmp` isn't used, in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_refused: Option<String>,
    /// Why agents' own temporary folders can't be made (each agent has the temporary folder
    /// itself), in words: as the last try found, gone once one is made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_agents_refused: Option<String>,
    /// The days after which what is unused in the rest of the temporary folder (not the
    /// agents' own folders, cleaned after 30 whatever this says) is removed, as a person chose
    /// (`oa temp clean --days N`, Set Up); none: kept, as nobody has said; 0: kept, as a
    /// person said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_clean_days: Option<u32>,
    /// It keeps a tree's Activity ([`crate::activity`]: `ActivityList`, `ActivityMark`).
    /// (None from a daemon older: the app lists what was sent alone, `DeliveryList`.)
    #[serde(default)]
    pub activity: bool,
    /// Its `ActivityList` reads `sort` and `skip`: the list in the order a person chose.
    /// (None from a daemon older, which lists newest first whatever is asked: the app's
    /// Activity sorts nothing on one.)
    #[serde(default)]
    pub activity_sort: bool,
    /// It answers [`Request::ActivityDetail`]: full words and recorded answers for a selected
    /// Activity item. (False from an older daemon, which the app never asks for it.)
    #[serde(default)]
    pub activity_detail: bool,
    /// It shows a person the home of its account ([`crate::folders`]: the folders stream,
    /// and [`crate::files::FileAsk::HomeGet`]). (None from a daemon older: the app's file
    /// manager says the host is to be updated.)
    #[serde(default)]
    pub home_files: bool,
    #[serde(default)]
    pub ports: u8,
    /// Supports the File Manager's operator-only batch upload over FILES.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub home_upload: bool,
    /// Its `Send` takes a person's files with the words (`files`, put in the agent's own
    /// folder first). An older daemon reads no such field and would give the words alone:
    /// the app attaches nothing to a message for one.
    #[serde(default)]
    pub message_files: bool,
    /// Its `Send` reads `about` ([`crate::SentAbout`]): what was selected as a person sent
    /// a message is said to the agent. (None from a daemon older, which would give the words
    /// alone: the app's hint names no selection for one.)
    #[serde(default)]
    pub sent_about: bool,
    /// Its `MessageHistory` returns what the calling person sent from a message bar.
    /// (False from a daemon older: the app asks no `MessageHistory` and keeps what this
    /// session sends in memory.)
    #[serde(default)]
    pub message_history: bool,
    /// Accepts native goal requests for a running agent.
    #[serde(default)]
    pub native_goals: bool,
    /// How many waits it holds now (`oa wait`); none from a daemon before them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_held: Option<u32>,
    /// Agents whose sockets are in a login's runtime folder (made there by a build from
    /// before 2026-12-08; no run since is put in one): where the account doesn't linger,
    /// they go with its last login, and those agents with them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sockets_in_logins: usize,
    /// Whether the account lingers (logind keeps its runtime folder and services with
    /// nobody signed in); none where the host has no logind, or the daemon is from before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lingers: Option<bool>,
    /// Agents cut off from the daemon: their sockets were removed and can't be made again
    /// where they look for them ([`crate::AgentView::cut_off`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cut_off: usize,
    /// Whether a person's app may hold a presence channel (`presence::PRESENT_HEADER`); a
    /// daemon from before has none, and its app's push stream is `SUBSCRIBE_PUSH`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub presence_channel: bool,
    /// What its pins can be ([`PINS_LEVEL`]): 1, wide (`PinPlace`), pictures, `grid` and
    /// `command`. 0 from a daemon older: the app offers no Full Width, and `oa` asks for
    /// neither.
    #[serde(default)]
    pub pins: u32,
    /// Whether its pins can have a source (`Request::PinSource`): 0 from a daemon older, to
    /// which `oa pin source` sends nothing.
    #[serde(default)]
    pub pin_sources: u32,
    /// Whether its agents can run containers ([`Containers`]); none from a daemon before
    /// ARMADA-HOST-9 R.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containers: Option<Containers>,
    /// Whether its pins can hold files for the person (`oa pin file`: `FileAsk::Send` with
    /// `file`, `Request::PinFileRemove`, an agent's `FileAsk::Get` of one): 0 from a daemon
    /// older, to which `oa pin file` sends nothing.
    #[serde(default)]
    pub pin_files: u32,
    /// Whether it makes pins of kinds (`PinSet`'s `kind`, `Request::PinKinds`,
    /// [`crate::pin_kinds`]): 0 from a daemon older, to which `oa` sends no `--kind` and says
    /// why in words.
    #[serde(default)]
    pub pin_kinds: u32,
    /// Whether a person's press of a pin takes the files of its `attach` blocks
    /// (`pin_view::AttachBlock`, `Request::PinAction`'s `attached`): 0 from a daemon older,
    /// which would read no such field and send the press alone. The app's attach block is
    /// off for one, saying so, and `oa pin press --attach` refuses before anything is put.
    #[serde(default)]
    pub pin_attach: u32,
    /// Whether it archives jobs ([`Request::JobArchive`], [`Request::JobArchiveEnded`],
    /// `JobList`'s `listed`): false from a daemon older, which would read `listed` as nothing
    /// and list every job as not archived. The app offers no Archive for one, saying why, and
    /// `oa job archive` and `oa job list --archived` refuse in words.
    #[serde(default)]
    pub job_archive: bool,
    /// Whether this daemon was built as a tagged Olo release (`false` for dev builds,
    /// which follow no host pieces and mark nothing pending for release mismatch).
    #[serde(default)]
    pub is_release: bool,
    /// Human-readable Olo release tag this daemon was built for (`v2026.12.10.3`),
    /// or `None` for a dev build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_tag: Option<String>,
    /// Release archive version (`2026.12.10-12345678`), or `None` for a dev build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_version: Option<String>,
    /// GitHub repository (`owner/name`) that publishes this daemon's release, where its
    /// build was stamped with one. The app installs Agent Screens by this daemon's tag from
    /// this repository. `None` for a dev build, an older daemon, and a release built
    /// without the stamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_repo: Option<String>,
    /// Status of every piece Armada puts on this host (Agent Screens, Token Pool, Helper,
    /// Skills) and any pending, held, or failed updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_pieces: Option<HostPiecesStatus>,
    /// Requested by `oa status`. The host installer tracks olo-pool-host
    /// separately in `host_pieces.pool`, even on a desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_pool: Option<TokenPool>,
}

/// State of a host piece's automatic catch-up to the daemon's release.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PieceSyncState {
    #[default]
    Current,
    /// Not installed on this host (nothing to keep in step).
    NotInstalled,
    /// Automatic catch-up is running in the background.
    Updating,
    /// Waiting for running Agent Screens to stop before updating (never reloads live screens).
    Held {
        screens: Vec<String>,
    },
    /// No `olo-rex-link` helper matching the daemon's release is on this host yet.
    NeedsHelper,
    /// Piece is behind the daemon's release and needs an operator update.
    Pending {
        reason: String,
    },
    /// Last automatic update failed; stays failed until release changes or Update is pressed.
    Failed {
        reason: String,
    },
    #[serde(other)]
    Unknown,
}

/// One piece Armada installs on a host, as the daemon inspects it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPieceInfo {
    /// Human-readable piece name (`Agent Screens`, `Token Pool`, `Helper`, `Skills`).
    pub name: String,
    /// Whether this piece is installed on the host.
    pub installed: bool,
    /// Human-readable installed release name (`v2026.12.07`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// Exact archive or binary identifier when known (`2026.12.07-9951366e` or link target).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Target release name (`v2026.12.10.3`) when the daemon is a release build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_release: Option<String>,
    /// Sync state for this piece.
    #[serde(default)]
    pub sync: PieceSyncState,
}

/// One pending, held, or failed host-piece update for `oa status --json` and the Update bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPieceUpdate {
    /// Piece key (`screens`, `pool`, `helper`, `skills`).
    pub piece: String,
    /// Human-readable piece name (`Agent Screens`, `Token Pool`, `Helper`, `Skills`).
    pub name: String,
    /// Human-readable installed release (`v2026.12.07`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Human-readable target release (`v2026.12.10.3`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Plain-language reason why the update is pending, held, or failed.
    pub reason: String,
    /// Running screens holding this update, if any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_by: Vec<String>,
    /// True when the last automatic update failed and waits for a person to press Update.
    #[serde(default)]
    pub failed: bool,
    /// True when the update requires the desktop app to connect/run Set Up Again (helper or pool).
    #[serde(default)]
    pub needs_app: bool,
}

/// Snapshot of every piece Armada installs on a host, reported in [`DaemonStatus::host_pieces`]
/// and pushed via [`ServerPush::HostPiecesUpdated`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPiecesStatus {
    /// Human-readable daemon release (`v2026.12.10.3`), or `None` for a dev build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_release: Option<String>,
    /// Exact daemon release archive version (`2026.12.10-12345678`), or `None` for a dev build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_release_version: Option<String>,
    /// Whether the daemon is a tagged release build (`false` for dev builds).
    #[serde(default)]
    pub is_release: bool,
    /// Agent Screens' Olo under `~/.local/share/olo/desktop`.
    pub screens: HostPieceInfo,
    /// Whether the installed `olo-screen` isolates each agent's screens (`OLO_SCREENS_STATE`).
    #[serde(default)]
    pub screens_isolate: bool,
    /// Token Pool under `~/.local/share/olo/pool`.
    pub pool: HostPieceInfo,
    /// Host helper (`olo-rex-link`) under `~/.local/share/olo/rex-link`.
    pub helper: HostPieceInfo,
    /// Olo's skills under `~/.claude/skills` and `~/.agents/skills`.
    pub skills: HostPieceInfo,
    /// Every piece currently behind, held, missing its helper, or failed.
    #[serde(default)]
    pub pending_updates: Vec<PendingPieceUpdate>,
}

/// A kind of pin as a daemon makes it ([`Request::PinKinds`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PinKindInfo {
    pub name: String,
    pub version: u32,
    /// What it is for, in a line.
    pub about: String,
    /// The shape its data must have ([`crate::pin_kinds`]' language).
    pub shape: serde_json::Value,
    /// Data that sets as it stands.
    pub example: serde_json::Value,
    /// What its presses are and how to answer each, in a few lines: none for a kind that
    /// isn't pressed, and from a daemon older.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressed: Option<String>,
}

/// The variable an agent's run, its jobs and terminals are given the account's own podman
/// service in ([`Containers`]).
pub const CONTAINER_HOST_ENV: &str = "CONTAINER_HOST";

/// The account's own podman service, as the daemon gives it to what agents run (ARMADA-HOST-9
/// R): each run, an agent's job and its terminals are given [`CONTAINER_HOST_ENV`] as `host`
/// where its socket is there as it starts, and its podman is that service's client; never
/// to an agent a person's sandbox walls (the service runs outside it), and never
/// `DOCKER_HOST`. Set Up's "Let agents here run containers" turns the service on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Containers {
    /// `CONTAINER_HOST` as a run is given it: `unix://` and the socket, in the daemon's own
    /// runtime folder.
    pub host: String,
    /// Whether the socket is there now: runs started now are given it.
    pub on: bool,
}

/// The line that turns lingering on for the account that runs it, from a login or from a
/// shell with none (`loginctl enable-linger` with no name takes the account from the
/// caller's login session, and an agent's shell has none), naming nobody.
pub const LINGER_LINE: &str = "loginctl enable-linger \"$(id -un)\"";

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn none_skipped(n: &u32) -> bool {
    *n == 0
}

impl DaemonStatus {
    /// What a person is to be told of the agents' sockets, in words, each a line: where they
    /// will be lost when the account's last login ends (and the line to run), and agents cut
    /// off. (Names no account: `$(id -un)` is the one asking.)
    pub fn sockets_said(&self) -> Vec<String> {
        let mut said = Vec::new();
        if self.sockets_in_logins > 0 && self.lingers == Some(false) {
            let line = LINGER_LINE;
            said.push(if self.sockets_in_logins == 1 {
                format!("1 agent's sockets are in a login's runtime folder, and this account doesn't linger: they will be lost when its last login ends, and that agent cut off. On the host, as this account: {line} (or start it again: a new run's sockets are in the daemon's own folder).")
            } else {
                format!("{} agents' sockets are in a login's runtime folder, and this account doesn't linger: they will be lost when its last login ends, and those agents cut off. On the host, as this account: {line} (or start them again: a new run's sockets are in the daemon's own folder).", self.sockets_in_logins)
            });
        }
        if self.cut_off > 0 {
            said.push(if self.cut_off == 1 {
                "1 agent is cut off from the daemon: its sockets were removed and couldn't be made again. Start it again.".to_owned()
            } else {
                format!("{} agents are cut off from the daemon: their sockets were removed and couldn't be made again. Start them again.", self.cut_off)
            });
        }
        said
    }
}

/// What a prune of an agent removes, for good, and what it leaves
/// ([`Request::AgentPruneWhat`]): its words the daemon's, so an older `oa` says what a newer
/// daemon removes.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PruneList {
    /// Each part that goes, in the order said.
    pub goes: Vec<PrunePart>,
    /// What it leaves, each in words.
    pub stays: Vec<String>,
    /// Why a prune now is refused (it runs; a job of its runs or waits), where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// The agent listed: what a prune of what was read names ([`Request::AgentPrune`]'s
    /// `agent_id`). None from a daemon from before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// One part of what a prune removes.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrunePart {
    /// What it is, in words.
    pub what: String,
    /// Its folder or file, where it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// What it holds on disk, in bytes, where it is a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// Its walk was cut short: at least as much.
    #[serde(default)]
    pub at_least: bool,
    /// Part of the folder said before it, said under it.
    #[serde(default)]
    pub within: bool,
}

/// The account's temporary folder: how much it holds, and what its cleaning does
/// ([`Request::TempUsage`], [`Request::TempClean`]).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TempInfo {
    /// The folder, `~/` for the home.
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// As [`DaemonStatus::temp_agents_refused`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_refused: Option<String>,
    pub bytes: u64,
    pub files: u64,
    /// The walk was cut short: at least as much.
    #[serde(default)]
    pub at_least: bool,
    /// As [`DaemonStatus::temp_clean_days`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean_days: Option<u32>,
    /// What the clean just asked for removed (a [`Request::TempClean`]'s), or the last one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<TempRemoved>,
}

/// What a clean of the temporary folder removed.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TempRemoved {
    /// When it ran, ms since the epoch.
    pub at_ms: i64,
    pub files: u64,
    pub bytes: u64,
    pub folders: u64,
    /// It stopped at its deadline, the rest left for the next.
    #[serde(default)]
    pub cut_short: bool,
}

/// An agent's own `~/.ssh` from a build before ARMADA-HOST-15 (2026-12-08), kept where it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OldSshFolder {
    /// Its agent, `TREE/HANDLE`; none where the agent is no longer known (pruned before).
    #[serde(default)]
    pub agent: Option<String>,
    /// The folder.
    pub folder: String,
    /// The names of the private keys in it, a folder's below it as `FOLDER/NAME` (never what
    /// is in them): an agent may have made one there that a person wants to keep.
    #[serde(default)]
    pub private_keys: Vec<String>,
}

/// [`DaemonStatus::pins`] of this build: [`PINS_UPDATING`]. A level says a host has what
/// every level under it brings too; each is checked by its own name, never by this.
pub const PINS_LEVEL: u32 = PINS_UPDATING;

/// The host reports work in progress and refuses presses until the pin is ready.
pub const PINS_UPDATING: u32 = 6;

/// The pins' level that keeps when a press was given its agent (`PinPress::taken`), what
/// its agent says it is doing for it (`PinAnswer`'s `working`, `PinPress::working`), its
/// one reminder (`PinPress::reminded`), a grid's place (`PinAction`'s `grid`), a tick's
/// value (`PinAction`'s `ticked`) and when a row's or a tick's item was acted on
/// (`PinPress::acted`). An older host would take a word of work for the press's
/// answer: `oa pin answer --working` asks first and refuses in words.
pub const PINS_FEEDBACK: u32 = 5;

/// The pins' level that brings folds (`PinFold` of whole pins), a pin's picture for its
/// agent (`PinLook`, `look` on `PinSet` and `PinData`) and what its caps cut, said.
pub const PINS_FOLD: u32 = 2;

/// The pins' level that keeps a `section` block's fold (`PinFold`'s `ids`, in
/// [`crate::PinInfo::folds`] by the section's id). An older host would read a `PinFold`
/// with `ids` as one of the whole pin: the app and `oa` send `ids` only to a host of this
/// level.
pub const PINS_SECTION_FOLDS: u32 = 3;

/// The pins' level that keeps a pin's presses and their answers (`PinAnswer`) and lets a
/// pin ask for the person (`PinAttention`).
pub const PINS_ASK: u32 = 4;

/// What a [`Request::PinLook`] (or a `PinSet` or `PinData` asked to `look`) gives: the
/// pin as the person's app draws it, a picture at each width it was drawn at, and in words
/// what of it was cut, by the daemon's caps (said whether or not an app drew it) and by
/// its layout (said where it was drawn).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PinLooked {
    pub tree_id: String,
    pub name: String,
    /// What of the pin the app's caps leave out, every app's alike
    /// (`crate::pin_view::cut_by_caps`): a list's items past its most, a text past its
    /// most, what doesn't show as itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caps: Vec<String>,
    /// Advice to the pin's author, even when no app can draw the pin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Its pictures: the narrowest the Pins tab gives a pin first, then the width it has in
    /// front of the person, where another.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<PinLookPicture>,
    /// Why there is no picture: no app that draws pins is connected, the one connected is
    /// older, or it is still being drawn (ask again: `oa pin look`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_picture: Option<String>,
    /// Of a `PinSet` that gave the pin to another owner: its source, the former owner's
    /// command, taken off, in words (as `PinSourceState::taken_off` says it in the pins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_taken_off: Option<String>,
}

/// One picture of a pin, as [`PinLooked`] gives it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PinLookPicture {
    /// The PNG, a plain file in the asking agent's own folder (`pin-NAME.png`): none for a
    /// person's `oa`, which is given its bytes (`png`) where it asked for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Its bytes, base64, where they were asked for (`PinLook`'s `bytes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png: Option<String>,
    /// The pin's box, in points as the app lays it out (its whole box: the width it was
    /// given, as tall as it is), and the scale it was drawn at.
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    /// Drawn in a dark look.
    #[serde(default)]
    pub dark: bool,
    /// What it shows is this tall, more than one picture holds: its top is drawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taller: Option<f32>,
    /// What its blocks did with too much, each in words ("list “Done”, item 3: its detail
    /// put under its text").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decided: Vec<String>,
    /// What the app's layout review found in it that its maker can mend: text cut, what
    /// runs out of its box, what lies over what.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<String>,
}

/// A pin drawn by the person's app for its agent ([`Request::PinDrawn`]): one picture of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PinDrawnPicture {
    /// The PNG, base64 (at most [`PIN_DRAWN_MAX_BYTES`] decoded).
    pub png: String,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    #[serde(default)]
    pub dark: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taller: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decided: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<String>,
}

/// The largest a pin's picture drawn for its agent may be ([`PinDrawnPicture::png`]): a
/// pin's box at 2× as tall as it is drawn is a few hundred KiB.
pub const PIN_DRAWN_MAX_BYTES: usize = 1 << 20;

/// The most pictures one drawing of a pin gives.
pub const PIN_DRAWN_MOST: usize = 2;

/// The most words of each kind a picture's answer carries (the rest are like them).
pub const PIN_DRAWN_WORDS_MOST: usize = 40;

/// A pin's picture as `PinSet` gives it: the key its view names it by, and the item sent
/// for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinPictureSet {
    pub key: String,
    pub item_id: String,
}

/// Caller context sent by `oa` or `olo-armada` on every request so the daemon
/// can enforce fork read-only guards and attribute actions accurately.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerContext {
    /// Include the live Token Pool switches in DaemonStatus. Connection
    /// checks and version probes can skip the extra socket request.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_token_pool: bool,
    #[serde(default)]
    pub user: Option<UserIdentity>,
    /// Live harness session ID inspected by `oa` from the calling process/harness.
    #[serde(default)]
    pub harness_session_id: Option<String>,
    /// Hint from `OLO_ARMADA_AGENT` (always cross-checked against live lineage).
    #[serde(default)]
    pub agent_hint: Option<String>,
    #[serde(default)]
    pub tree_hint: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    /// The asking process's pid, as the kernel said it when it connected (`SO_PEERCRED`),
    /// set by the daemon's Unix listener: never read from a request (no client can say it),
    /// and none until a listener sets it.
    #[serde(skip)]
    pub peer_pid: Option<u32>,
    /// The asking process's user, by the same word.
    #[serde(skip)]
    pub peer_uid: Option<u32>,
    /// Whether `peer_pid` and `peer_uid` are the listener's.
    #[serde(skip)]
    pub verified_from_socket: bool,
    /// Optional per-screen vault token supplied by `<screen_dir>/bin/op`. Never believed:
    /// a screen's program asks through its agent's own socket.
    #[serde(default)]
    pub screen_token: Option<String>,
    /// Who is asking, as the daemon's listener knows it by the socket the request came in
    /// on: never read from a request (no client can say it), and nobody until a listener
    /// sets it.
    #[serde(skip)]
    pub principal: Principal,
    /// The level of the wire its sender reads ([`WIRE_LEVEL`]), as the envelope said it
    /// (0: said none): set by the daemon's listener, never read from a request's fields.
    /// None for a request that came in by no socket (the daemon's own).
    #[serde(skip)]
    pub wire: Option<u32>,
    /// The process that sent the request, as its connection said it (`SO_PEERPIDFD`): set
    /// by the daemon's listener where a request needs it (a slot asked for, given back when
    /// that process has ended), never read from a request.
    #[serde(skip)]
    pub asker: Option<Asker>,
}

/// A process's pidfd ([`CallerContext::asker`]), shared: one is equal only to itself.
#[derive(Clone, Debug)]
pub struct Asker(pub std::sync::Arc<std::os::fd::OwnedFd>);

impl PartialEq for Asker {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Asker {}

/// Who a request is from ([`CallerContext::principal`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Principal {
    /// Not known: refused everything.
    #[default]
    Nobody,
    /// A person: the daemon's own socket, from the daemon's own user namespace (an SSH
    /// session's bridge, `oa` in a person's shell, the app on this computer).
    Operator,
    /// An agent, by its own socket: `agent_id` is its durable id, `spawn` the run of it
    /// that socket was made for.
    Agent { agent_id: String, spawn: u64 },
}

impl CallerContext {
    /// A request of a person's, as the daemon's own socket takes it.
    pub fn operator() -> Self {
        Self { principal: Principal::Operator, ..Self::default() }
    }

    /// A request of agent `agent_id`'s, as its own socket takes it.
    pub fn agent(agent_id: &str) -> Self {
        Self { principal: Principal::Agent { agent_id: agent_id.to_owned(), spawn: 0 }, ..Self::default() }
    }
}

/// What a job's terminal is called in the daemon's terminals and on the wire: `job:ID`. No
/// agent's handle has a `:`, so none is taken for a job's.
pub fn job_handle(job_id: &str) -> String {
    format!("job:{job_id}")
}

/// The job a terminal's handle names (`job:ID`), where it names one.
pub fn job_of(handle: &str) -> Option<&str> {
    handle.strip_prefix("job:").filter(|id| !id.is_empty())
}

fn typed_by_default() -> bool {
    true
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A key pressed in a terminal, beside the bytes the client made for it in a
/// [`Request::PtyInput`] (its `keys`): the daemon, whose terminal is the program's and knows
/// what the program asked of its keys as they stand, puts the key as the program asked to be
/// told it (the kitty keyboard protocol's `CSI 13;5u` for Ctrl+Enter, to Claude Code) in
/// place of those bytes, which are xterm's legacy encoding the client made. Where the
/// program asked for nothing (its flags 0), and where the daemon can't (an older one, a key
/// it doesn't know, a span that doesn't fit the bytes: [`PtyKey::fits`]), the bytes are
/// written as they came. About 40 bytes of JSON a key, and only for a key the protocol says
/// more of than xterm (one with a modifier, Escape, and Return, Tab, Backspace and the
/// arrows, keys of their own for a program that asked for every key): a letter typed sends
/// its text alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyKey {
    /// Where its bytes begin in the write's `bytes`, and how many there are.
    pub at: u32,
    pub len: u32,
    /// The key, as Olo's terminals name keys (`olo_kit::term_keys`): "enter", "tab",
    /// "backspace", "escape", "space", "up", "pageup", "f5", "a", "7", "-" (a symbol by its
    /// unshifted key).
    pub key: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shift: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ctrl: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub alt: bool,
    /// Held down: a repeat of the key, not a press.
    #[serde(default, skip_serializing_if = "is_false")]
    pub repeat: bool,
    /// What it types, if anything (none for Ctrl+Enter): at most [`PTY_KEY_TEXT_MOST`] bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// The most a [`PtyKey`]'s `text` holds: a keystroke's text is a character or a few (a
/// dead key's).
pub const PTY_KEY_TEXT_MOST: usize = 16;

impl PtyKey {
    /// Whether `keys` say where keys lie in `bytes` sensibly: each within them and none of
    /// them empty, in order, none over another, and none with more text than a key types.
    /// Spans that don't are no client's honest word: the bytes are then written as they
    /// came, whole, and no key of them is put in their place.
    pub fn fits(keys: &[PtyKey], bytes: &[u8]) -> bool {
        let mut from = 0usize;
        keys.iter().all(|k| {
            let (at, len) = (k.at as usize, k.len as usize);
            let Some(end) = at.checked_add(len) else { return false };
            let fits = len > 0 && at >= from && end <= bytes.len() && k.text.len() <= PTY_KEY_TEXT_MOST;
            from = end;
            fits
        })
    }
}

/// The most a program's copy in a terminal of an Agent Armada host may be (OSC 52): 8 MiB,
/// as Olo Rex Client's. More is the clipboard as it was, and its person is told.
pub const PTY_COPY_MOST: usize = 8 << 20;

/// How long a program's copy is kept for a person's app to take: a minute.
pub const PTY_COPY_KEPT: std::time::Duration = std::time::Duration::from_secs(60);

/// An unshared import has its own request method so an older daemon refuses it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultPrivateImport {
    pub tree_id: String,
    pub title: String,
    pub category: String,
    pub url: Option<String>,
    pub username: Option<String>,
    pub source_op_ref: Option<String>,
    pub fields: Vec<VaultFieldPayload>,
}

impl VaultPrivateImport {
    pub fn request(self, shared: bool) -> Request {
        if !shared {
            return Request::VaultImportPrivate(self);
        }
        self.with_share(VaultShare::On)
    }

    pub fn with_share(self, share: VaultShare) -> Request {
        let Self { tree_id, title, category, url, username, source_op_ref, fields } = self;
        Request::VaultImport { tree_id, title, category, url, username, source_op_ref, fields, share }
    }
}

/// The daemon supplies the caller's identity separately. The public key
/// fingerprint pins the expected SubjectPublicKeyInfo at the point of use.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseSigning {
    pub role: crate::VaultReleaseRole,
    pub repo: String,
    pub tag: String,
    pub fingerprint: String,
    /// Base64 of the CRX SHA-256 digest or the exact manifest. None checks permission only.
    pub input: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SigningGrant {
    pub handle: String,
    pub repo: String,
    pub tag: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GrantedKey {
    pub item_id: String,
    pub role: crate::VaultReleaseRole,
    pub fingerprint: String,
}

/// RPC request frame (`olo-armada` / `oa` → `olo-armadad`).
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Request {
    Manage {
        tree_id: String,
        scope: crate::integrations::Scope,
        selection: crate::integrations::Selection,
        change: crate::integrations::Change,
    },
    Mcp { tree_id: String, scope: crate::integrations::Scope, change: crate::integrations::Mcp },
    Skill { tree_id: String, scope: crate::integrations::Scope, change: crate::integrations::Skill },
    AnswerCurrent(crate::quick::Answer),
    Port {
        tree_id: String,
        change: crate::ports::Change,
    },
    AppPort {
        ticket: String,
        change: crate::ports::FromApp,
    },
    /// Handshake identifying client/user and returning initial state & queued notifications.
    Hello {
        protocol_version: u32,
        client_name: String,
        user: UserIdentity,
    },
    DaemonStatus,
    DaemonHold {
        until_epoch_ms: Option<i64>,
        reason: Option<String>,
    },
    /// Re-inspect all host pieces and retry any failed or pending automatic catch-up
    /// (operator-only; answered [`ResponseData::HostPieces`]).
    HostSyncRetry,
    /// `policy.path_acl` taken out of every stored manifest and tree kind that still names
    /// it ([`DaemonStatus::path_limits_unkept`]), which no build since ARMADA-HOST-15
    /// (2026-12-08) keeps: a person's to ask. Nothing running is started again. Answered
    /// [`ResponseData::PathLimitsRemoved`]. (A daemon from before refuses it.)
    PathLimitsRemove,
    /// The account's temporary folder: how much it holds and what its cleaning does.
    /// Answered [`ResponseData::Temp`]. (A daemon from before refuses it.)
    ElevationPrepare {
        tree_id: String,
        handle: String,
        minutes: u32,
    },
    ElevationFinish {
        generation: u64,
        completed: bool,
    },
    ElevationEnd {
        tree_id: String,
        handle: String,
        generation: u64,
    },
    TempUsage,
    /// From now on, what is unused for `days` in the rest of the temporary folder is removed
    /// (0: kept), and it is cleaned now: a person's to ask. Answered [`ResponseData::Temp`],
    /// with what went. (A daemon from before refuses it.)
    TempClean {
        days: u32,
    },
    /// Resolve which logical agent owns a live harness session ID (replaces stale env vars).
    WhoAmI {
        harness_session_id: Option<String>,
        pid: Option<u32>,
        agent_hint: Option<String>,
    },

    /// What folder `path` on the host holds (the account's home when none): the operator's,
    /// never an agent's (which lists folders itself, as the agent).
    FsList {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        show_hidden: bool,
        #[serde(default)]
        with_files: bool,
    },

    // --- Projects (trees, as a person calls them) ---
    /// A project made, named `name` (a person's words, in any script: [`crate::project::checked_name`]),
    /// in folder `root_cwd` on the host (from `/`, or `~` for the account's home), which is
    /// made first, with the folders above it, where `make_folder` (else a folder that isn't
    /// there is refused, `folder_missing`, and nothing is made). Its id is the daemon's, from
    /// its name ([`crate::project::project_id`]); a name another project has is refused
    /// (`name_taken`). A person's alone. Answered [`ResponseData::Project`]. (A daemon from
    /// before refuses it: [`DaemonStatus::projects`].)
    ProjectCreate {
        name: String,
        root_cwd: String,
        #[serde(default)]
        make_folder: bool,
    },
    /// Project `tree_id` renamed (`name`) or given another folder (`root_cwd`, made as
    /// [`Request::ProjectCreate`] makes one): what runs in it stays where it is. A person's
    /// alone. Answered [`ResponseData::Project`]. (A daemon from before refuses it.)
    ProjectEdit {
        tree_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        root_cwd: Option<String>,
        #[serde(default)]
        make_folder: bool,
    },

    // --- Trees & Manifests ---
    TreeList,
    TreeCreate {
        manifest: TreeManifest,
    },
    TreeGet {
        tree_id: String,
    },
    TreeExport {
        tree_id: String,
    },
    TreeUp {
        tree_id: String,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        stagger_ms: Option<u64>,
    },
    TreeAdopt {
        tree_id: String,
        new_owner_handle: String,
        #[serde(default)]
        from_fork: bool,
    },
    TreeDrain {
        selector: TargetSelector,
        #[serde(default)]
        pause_only: bool,
        #[serde(default)]
        timeout_secs: u64,
        #[serde(default)]
        message: Option<String>,
    },
    TreeRestore {
        selector: TargetSelector,
        #[serde(default)]
        swap_account: BTreeMap<String, String>,
        #[serde(default)]
        stagger_ms: Option<u64>,
        #[serde(default)]
        message: Option<String>,
    },

    // --- Agents ---
    AgentList {
        #[serde(default)]
        tree_id: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        /// Include the screens assigned to each listed agent or terminal.
        #[serde(default, skip_serializing_if = "is_false")]
        include_screens: bool,
    },
    AgentUpsert {
        manifest: AgentManifest,
        #[serde(default)]
        start_now: bool,
    },
    AgentStart {
        tree_id: String,
        handle: String,
    },
    AgentStop {
        tree_id: String,
        handle: String,
        #[serde(default)]
        tree_subtree: bool,
    },
    /// A stopped agent's record and all the host keeps of it, gone: what
    /// [`Self::AgentPruneWhat`] lists. Refused while it runs or a job of its runs or waits
    /// (the error `still_running` or `jobs_not_ended`, saying which). Where something mounted
    /// in its folders is left (never walked into nor unmounted), the error `pruned_leaving`,
    /// "its record is gone; left: …", names each with why. With `agent_id` (the one its
    /// list named, [`PruneList::agent_id`]), refused, changing nothing, where the agent of
    /// that name is another now (`another_agent`): made again since it was listed. (A daemon
    /// from before it doesn't read the field, and prunes by the name; asked with none, a
    /// daemon does so too.)
    AgentPrune {
        tree_id: String,
        handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    /// What a prune of the agent ([`Self::AgentPrune`]) would remove, each part with its
    /// folder and size, and what it leaves; and why a prune now would be refused, where it
    /// would. Asked by `oa prune` before it prunes; who may ask is who may prune the agent.
    /// Answered [`ResponseData::PruneWhat`]. (A daemon from before refuses it.)
    AgentPruneWhat {
        tree_id: String,
        handle: String,
    },
    AgentFork {
        tree_id: String,
        handle: String,
        new_handle: Option<String>,
    },
    AgentRead {
        tree_id: String,
        handle: String,
        #[serde(default)]
        lines: usize,
        #[serde(default)]
        raw: bool,
    },
    AgentAckDrain {
        tree_id: String,
        handle: String,
    },
    AgentSetWaitState {
        tree_id: String,
        handle: String,
        wait_state: WaitState,
    },
    AgentSetStatusNote {
        tree_id: String,
        handle: String,
        note: Option<String>,
    },
    /// What a harness's own hook said, sent by `oa hook HARNESS` from an agent's run
    /// (Claude Code's `SessionStart`, `PermissionRequest`, `PreToolUse` of a
    /// question, `Stop`): the asking agent's word of itself, and of no other. Answered by
    /// [`ResponseData::HookAnswer`].
    AgentHook {
        harness: CliKind,
        report: serde_json::Value,
    },
    /// Claude Code's waiting hook, `oa hook claude-wait` (async, `asyncRewake`, on `Stop`
    /// and `SessionStart`), from inside an agent's sandbox: held by the daemon, on its own
    /// connection, until messages are kept for that agent at rest, then answered with them
    /// ([`ResponseData::HookAnswer`]'s `stdout`, written to stderr with exit 2, which wakes
    /// the model with them), or with nothing (exit 0) when it is no longer wanted: a turn
    /// begun, a newer waiter, its run's end. One waits for an agent at a time.
    AgentHookWait {
        harness: CliKind,
    },
    /// Toggle Rex-style Auto Approve, Keep It Going, or Full Permissions on any agent.
    AgentSetAssist {
        tree_id: String,
        handle: String,
        #[serde(default)]
        auto_approve: Option<bool>,
        #[serde(default)]
        keep_going: Option<bool>,
        #[serde(default)]
        full_permissions: Option<bool>,
        // (`allow_sudo`, from an app before ARMADA-HOST-15 (2026-12-08): read and dropped.)
        #[serde(default)]
        keep_going_message: Option<String>,
        /// The account's MCP connectors at its next start ([`crate::types::AgentPolicy::account_mcp`]).
        /// Left out where unchanged: the request as it was before them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_mcp: Option<bool>,
    },
    /// The settings and consequences to review before confirming the change.
    AgentHarnessPreview {
        tree_id: String,
        handle: String,
        choice: crate::harness_change::HarnessChoice,
    },
    /// Apply the preview if it still describes the change. Cross-harness changes start a
    /// fresh conversation, with the handover as its first message.
    AgentHarnessChange {
        tree_id: String,
        handle: String,
        choice: crate::harness_change::HarnessChoice,
        confirmed: crate::harness_change::HarnessPreview,
        #[serde(default)]
        restart_now: bool,
    },
    /// Import an existing harness session into an agent manifest and prepare verified resume.
    SessionImport {
        tree_id: String,
        handle: String,
        cli: CliKind,
        source_home: String,
        conversation_id: String,
        source_cwd: String,
        target_cwd: Option<String>,
    },
    /// A person's word that `handle`'s conversation is `conversation_id`, the one its next
    /// start resumes (None: it starts afresh). Refused to an agent, while it runs, and for
    /// a conversation that isn't of its harness's in its folder, or is another agent's now.
    /// The one before is kept in its record's history. ARMADA-HOST-20.
    SessionUse {
        tree_id: String,
        handle: String,
        #[serde(default)]
        conversation_id: Option<String>,
        /// The selected history row's harness. Older clients send just the ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_cli: Option<CliKind>,
    },
    /// `handle`'s conversations ([`crate::ConversationInfo`]): the one it resumes, those it
    /// left, and those its harness's record says were begun from either. A person's to ask.
    SessionList {
        tree_id: String,
        handle: String,
    },

    // --- Messaging, Inbox & Approvals ---
    Send {
        selector: TargetSelector,
        text: String,
        envelope: MessageEnvelope,
        #[serde(default)]
        pin: bool,
        /// Where a person sent it from ("Olo Agent Armada's Agent tab", "the oa command"),
        /// said to the agent with who sent it. An agent's message is its own, and says
        /// nothing of this; an older client sends none ("Olo Agent Armada").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
        /// Where a person sent it from and what was selected there, by ids
        /// ([`crate::SentAbout`]): said by the daemon from its own records, which then uses
        /// nothing of `place`. An agent's is ignored. (An older daemon ignores it.)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<crate::SentAbout>,
        /// A person's files sent with the words: each the bare name its upload into the
        /// agent's own folder answered ([`crate::files`]), never a path. Named to the agent
        /// under the words; an agent's `Send` with any is refused.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
    },
    Tell {
        target_tree: String,
        target_handle: String,
        #[serde(default)]
        target_session_id: Option<String>,
        text: String,
        envelope: MessageEnvelope,
        /// As [`Request::Send`]'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
    },
    InboxList {
        tree_id: String,
        handle: String,
        #[serde(default)]
        pinned_only: bool,
    },
    /// One entry of `handle`'s, by its id, however old, while it is kept: who sent it, its
    /// words whole, when it was kept, and when and by which road it was given
    /// ([`ResponseData::InboxEntry`]). An agent asks only of its own; a person of any. One
    /// that isn't there, or isn't the asking agent's: "no such message for you".
    InboxGet {
        tree_id: String,
        handle: String,
        item_id: String,
    },
    /// Its reminder `item_id` no longer kept (as [`Request::ReminderRemove`], for an older
    /// `oa`).
    InboxUnpin {
        tree_id: String,
        handle: String,
        item_id: String,
    },
    /// Past messages sent by the calling person from one message bar (`place`), oldest
    /// first, up to `limit` (clamped to [`crate::MESSAGE_HISTORY_MAX`]). For
    /// [`crate::MessageBarPlace::Agent`], `handle` names the agent; for `Status` and `Pins`,
    /// it covers messages sent by this person from that bar in `tree_id`. A person's request
    /// alone: an agent's is refused, and another person's messages are never returned.
    MessageHistory {
        tree_id: String,
        place: crate::MessageBarPlace,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// An agent's own settings that take effect without a restart: Keep It Going's words
    /// (`Some("")`: the default), and for its next start its model (`Some("")`: the
    /// harness's default) and the Token Pool. Never restarts a running agent: its view
    /// says `restart_pending` until it starts again. A person's; an agent's on an agent it
    /// may act on, never itself, and never turning the Token Pool on.
    ///
    /// Keep It Going's wait and its most in a row, Auto Approve's countdown and its answer
    /// to a box the harness keeps (`AgentPolicy`) are set here too, each within its bounds,
    /// refused in words outside them. `kept_prompt: Yes` is a person's alone: an agent may
    /// set No or Leave. A daemon from before ignores these four: its view says none of them.
    AgentSetAdvanced {
        tree_id: String,
        handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep_going_message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// An effort name for the next start, or "default" to remove the override.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_token_pool: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep_going_after_minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep_going_in_a_row: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_approve_after_secs: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept_prompt: Option<crate::KeptPrompt>,
    },
    /// Change what agent `handle`'s entry holds for its next start (`oa agent set`):
    /// environment variables set (`env`) or taken away (`env_unset`), tools denied or no
    /// longer (`deny_tools`, `allow_tools`), tags added or taken away (`tags`, `untag`), and
    /// its harness's flags replaced (`flags`, where given; empty takes them all away). Never
    /// restarts it: its view says `restart_pending` while a run started with others goes on
    /// (tags change no run). A variable that is the daemon's to give each run is refused by name
    /// (olo-armada-core's `harness::env_name_refused`). A person's; an agent's on an agent
    /// below it, never itself, held to what it has (no tool it is denied given back, no
    /// permission mode named in flags without Full Permissions). A value is never told back:
    /// the view names the variables alone. Answered [`ResponseData::Agent`]; a daemon from
    /// before refuses it as a request it doesn't know.
    AgentSetEntry {
        tree_id: String,
        handle: String,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        env: std::collections::BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env_unset: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        deny_tools: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow_tools: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        untag: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flags: Option<Vec<String>>,
    },
    /// Stop in Auto Approve's countdown over `approval_id` (or, where it counts over a hook's
    /// request that no box is read as, over `request`: `AutoAnswer`'s): that box is the
    /// person's, and Auto Approve doesn't answer it; the next box counts down again. A
    /// person's alone: an agent, a lead too, is refused it, as it is an approval's answer
    /// for itself.
    AgentAutoAnswerHold {
        tree_id: String,
        handle: String,
        #[serde(default)]
        approval_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<u64>,
    },
    /// A reminder for an agent: words kept and given to it again, under the daemon's line
    /// of who set them, each time it compacts its context. `give_now`: given at once too,
    /// as a message (what `Send { pin: true }` does). Who set it is the connection's, as a
    /// message's. Answered [`ResponseData::Reminder`].
    ReminderAdd {
        tree_id: String,
        handle: String,
        text: String,
        #[serde(default)]
        give_now: bool,
        /// As [`Request::Send`]'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
    },
    /// A reminder's words changed; given as they are now at the next compaction.
    ReminderEdit {
        tree_id: String,
        handle: String,
        item_id: String,
        text: String,
    },
    /// A reminder no longer kept.
    ReminderRemove {
        tree_id: String,
        handle: String,
        item_id: String,
    },
    /// A reminder given again now, under the daemon's line (held while the agent stands
    /// on a box, and given once that is answered).
    ReminderGive {
        tree_id: String,
        handle: String,
        item_id: String,
    },
    Approve {
        tree_id: String,
        handle: String,
        approval_id: String,
        choice_index: usize,
        /// Must be true to select `--session` or any permission-mode-changing option.
        #[serde(default)]
        allow_mode_change: bool,
        #[serde(default)]
        reason: Option<String>,
    },
    AnswerQuestion {
        tree_id: String,
        handle: String,
        question_id: String,
        answer: String,
    },
    SlowMenuAction {
        tree_id: String,
        handle: String,
        keep_waiting: bool,
    },
    /// Send a single named key (`enter`, `esc`, `shift-left`, `y`, `2`, `ctrl-c`, ...) to a live agent.
    /// Authorized for tree lead and human operator only.
    SendKey {
        tree_id: String,
        handle: String,
        key: String,
    },

    // --- Unified Verbs ---
    VerbGoal {
        tree_id: String,
        handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_pty: Option<String>,
        action: GoalAction,
    },
    VerbCompact {
        tree_id: String,
        handle: String,
    },
    VerbSetEffort {
        tree_id: String,
        handle: String,
        effort: Effort,
    },
    VerbContext {
        tree_id: String,
        handle: String,
    },

    // --- Durable Event Watch ---
    Watch {
        tree_id: String,
        #[serde(default)]
        since: Option<u64>,
        #[serde(default)]
        role_cursor: Option<String>,
        #[serde(default)]
        kinds: Vec<EventKind>,
        #[serde(default)]
        timeout_secs: u64,
        #[serde(default)]
        limit: usize,
        /// Explicit cursor acknowledgement sequence (`oa watch --ack SEQ`).
        #[serde(default)]
        ack_seq: Option<u64>,
        /// Optional legacy auto-advance mode when caller explicitly opts in.
        #[serde(default)]
        auto_ack: bool,
        /// Only these agents' events (`oa watch --handle H`), and only their standing boxes:
        /// none, every agent's. (A daemon from before gives all: `oa` sorts them itself.)
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        handles: Vec<String>,
        /// A turn's last words whole, where the event keeps only their first 4096
        /// characters (`oa watch --full`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        full: bool,
    },

    /// `oa wait`: held by the daemon till one of `handles` (none: every agent below the
    /// asker; a person's, every agent of the tree but people's terminals) has news of the
    /// kinds `waits_for` (none: all), or `timeout_secs` pass (0: `WAIT_DEFAULT_SECS`).
    /// Each happening is given to its asker once, its cursor kept by the daemon. `peek`:
    /// answered at once, nothing taken. ([`crate::wait`].)
    Wait {
        tree_id: String,
        #[serde(default)]
        handles: Vec<String>,
        #[serde(default, rename = "for")]
        waits_for: Vec<crate::wait::WaitFor>,
        #[serde(default)]
        timeout_secs: u64,
        #[serde(default)]
        peek: bool,
    },
    /// `oa last`: an agent's latest turn's end, its last words whole, and its state now.
    /// Nothing is taken.
    Last {
        tree_id: String,
        handle: String,
    },

    // --- Daemon Job Runner & Counted Resource Slots ---
    JobRun {
        tree_id: String,
        name: String,
        command: Vec<String>,
        cwd: String,
        #[serde(default)]
        lock_name: Option<String>,
        #[serde(default)]
        slot_name: Option<String>,
        #[serde(default)]
        output_path: Option<String>,
        /// Run again, up to three times, when it failed and its log's last 4 KB say a model
        /// provider had no room (`oa job run --retry-if-provider-busy`).
        #[serde(default)]
        retry_on_capacity: bool,
        /// Its end told to nobody: only its event says it (`--quiet`).
        #[serde(default)]
        quiet: bool,
        /// Run as before ARMADA-HOST-8 B-2, with no terminal (`--no-tty`): no input, its output
        /// a file's, no ceiling to what it keeps, and it outlives a daemon that ends without
        /// handing over. False (an older `oa`'s too): on a terminal the daemon keeps
        /// ([`crate::JobRecord::tty`]).
        #[serde(default, skip_serializing_if = "is_false")]
        no_tty: bool,
    },
    /// Typed at a running job's terminal (`oa job input`): by a person, the agent that asked
    /// for it or one above that agent. `bytes` as they are, then `keys` pressed, named as
    /// `oa key` names them ("enter", "ctrl-c", "up", "y"), each put as the program asked to
    /// be told it. Recorded as who typed and how much, never what.
    JobInput {
        job_id: String,
        #[serde(default)]
        bytes: Vec<u8>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<String>,
    },
    /// One page of public job metadata, including archived jobs. Pass back
    /// the preceding page's cursor unchanged to read earlier runs.
    JobHistory {
        tree_id: String,
        before: Option<(i64, i64)>,
    },
    /// A project's jobs (`oa job list`): every one not ended, and the newest 200 ended
    /// besides, of those `listed` asks for (none said: those not archived, which is all an
    /// app or `oa` from before archiving is given). [`JobsListed::Both`]: the newest 200 of
    /// each, so the archived don't take the place of the rest.
    JobList {
        tree_id: String,
        #[serde(default, skip_serializing_if = "crate::JobsListed::is_default")]
        listed: crate::JobsListed,
    },
    /// Ended jobs archived (`archived`), or put back (`oa job archive`, `oa job unarchive`,
    /// the Jobs view's Archive and Unarchive): out of the list but where asked for, their
    /// records, logs and events as they were, and removed with the project's other ended
    /// jobs as any is. By cancel's rule: an agent its own jobs and those of the agents
    /// below it, the project's lead any of its project's, a person any. All or none: one
    /// that runs, waits or asks, or isn't the asker's, refuses the lot, in words. Answered
    /// with each as it is now ([`crate::ResponseData::Jobs`]).
    JobArchive {
        job_ids: Vec<String>,
        archived: bool,
    },
    /// Every ended job of project `tree_id` the asker may archive, archived (`oa job archive
    /// --ended TREE`, the Jobs view's Archive All Ended): answered with those it archived.
    JobArchiveEnded {
        tree_id: String,
    },
    JobCancel {
        job_id: String,
    },
    JobWait {
        job_id: String,
        #[serde(default)]
        timeout_secs: u64,
    },
    /// One job's record (`oa job show`): its command and folder for those who may read its
    /// log alone.
    JobShow {
        job_id: String,
    },
    /// A job run again as it was asked, by a person (Run Again in the app, `oa job rerun`):
    /// an agent's in that agent's sandbox and environment as they are now, still its; a
    /// person's as the presser's own. A new job, its log a new file.
    JobRerun {
        job_id: String,
    },
    SlotConfigure {
        name: String,
        capacity: u32,
    },
    /// A tree's own slot `NAME` (`oa slot set NAME N --tree TREE`, its lead's or a person's):
    /// at most `capacity` of the tree's agents at once, and, where the host has a slot of that
    /// name too, within it. 0 takes it away, while nobody holds or waits for it.
    SlotConfigureTree {
        tree_id: String,
        name: String,
        capacity: u32,
    },
    SlotList,
    /// Who holds each lock, and who waits (`oa lock list`).
    LockList,
    SlotAcquire {
        name: String,
        holder: String,
        #[serde(default)]
        timeout_secs: u64,
    },
    SlotRelease {
        name: String,
        holder: String,
    },

    // --- Agent Pins ---
    PinList {
        tree_id: String,
    },
    /// A pin made, or set again (by its name in its tree): its title, its view and its data,
    /// each left as it is where not given. `owner`: the agent it belongs to, where the
    /// one asking isn't an agent (the agent asking owns what it makes).
    PinSet {
        tree_id: String,
        name: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        view: Option<serde_json::Value>,
        #[serde(default)]
        data: Option<serde_json::Value>,
        #[serde(default)]
        owner: Option<String>,
        /// Across the whole tab, as its agent asks (a person's choice wins: `PinPlace`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wide: Option<bool>,
        /// Its pictures, become these: each a key and the item sent for it, of this pin
        /// (`FileAsk::Send` with its `pin`). Not given: those its new view still names stay,
        /// with no view given every one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pictures: Option<Vec<PinPictureSet>>,
        /// Answer what the pin looks like ([`ResponseData::PinLooked`]): its picture as
        /// the person's app draws it, waited for a moment, and what was cut. An agent's
        /// alone: a person's set is drawn for nobody, and answers the pins. (Not asked,
        /// the pins, as an older `oa` reads them.)
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        look: bool,
        /// Its kind ([`crate::pin_kinds`]): its view made of its `data` by that kind,
        /// checked first and refused whole, naming the key, where the data hasn't the kind's
        /// shape. Not with `view`. Sent only to a daemon whose `pin_kinds` says it makes them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
    },
    /// The kinds of pin this daemon makes, each with its version, what it is for, its
    /// shape and an example ([`ResponseData::PinKinds`]).
    PinKinds,
    /// Folds a tree's pins to their titles or opens them (`names`; none: every pin of the
    /// tree): `fold` true, false, or none (as each view suggests). By a person, a pin's
    /// own agent, or the tree's lead; the last to choose wins, and is kept.
    PinFold {
        tree_id: String,
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        fold: Option<bool>,
        /// The `section` blocks of the one pin `names` names to fold, by their ids, not the
        /// pin ([`PINS_SECTION_FOLDS`]): each must be a section of its view, and a pin keeps
        /// at most [`crate::pin_view::MOST_SECTION_FOLDS`]. (An older host reads the request
        /// as a fold of the whole pin: sent only to a host of that level.)
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ids: Vec<String>,
    },
    /// What a pin looks like ([`ResponseData::PinLooked`]): drawn by the person's app,
    /// waited for a few seconds at most. Its PNG's `bytes` are given too where asked (a
    /// person's `oa pin look --out`); an agent's is a file in its own folder.
    PinLook {
        tree_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bytes: bool,
    },
    /// A person's app's answer to [`ServerPush::PinDraw`]: the pin drawn, or why not.
    PinDrawn {
        ask: u64,
        #[serde(default)]
        drawn: Vec<PinDrawnPicture>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Where a pin sits, a person's choice, kept and winning over its agent's: across the
    /// whole tab (`wide`), in the columns, or (none) as its agent says. A person's alone.
    PinPlace {
        tree_id: String,
        name: String,
        #[serde(default)]
        wide: Option<bool>,
    },
    /// Report work on the next version of a pin. Each report lasts up to five minutes.
    PinUpdating {
        tree_id: String,
        name: String,
        percent: Option<u8>,
        note: Option<String>,
        #[serde(default)]
        clear: bool,
    },
    /// A pin's data set: whole, or (`merge`) its top-level keys laid over what is there.
    PinData {
        tree_id: String,
        name: String,
        data: serde_json::Value,
        #[serde(default)]
        merge: bool,
        /// As `PinSet`'s.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        look: bool,
    },
    PinRemove {
        tree_id: String,
        name: String,
    },
    /// A pin's source set, paused, resumed, run now or taken off
    /// (`crate::pin_source::SourceAsk`): set by its owner alone; the rest by its owner, the
    /// project's lead or a person.
    PinSource {
        tree_id: String,
        name: String,
        ask: crate::pin_source::SourceAsk,
    },
    /// Files taken off pin `name` (by their keys, [`crate::PinFile::key`]): every one there,
    /// or none goes. By its owner, the project's lead or a person.
    PinFileRemove {
        tree_id: String,
        name: String,
        keys: Vec<String>,
    },

    // --- What agents sent the people of their tree (the bytes: `files`) ---
    /// The tree's items, newest first: every one for a person or the lead, what it sent
    /// for another agent.
    DeliveryList {
        tree_id: String,
    },
    /// Items taken off the host: a person's, the lead's, or each one's sender's.
    DeliveryRemove {
        tree_id: String,
        item_ids: Vec<String>,
    },
    /// What people pasted into agent `handle`'s own folder (`oa file pasted`): a person's
    /// alone to ask.
    PastedList {
        tree_id: String,
        handle: String,
    },
    /// Files of agent `handle`'s own folder removed (`oa file pasted --rm`): those `names`,
    /// or every one where `all`. A person's alone: what they pasted is theirs.
    PastedRemove {
        tree_id: String,
        handle: String,
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        all: bool,
    },
    // --- A tree's Activity (`crate::activity`) ---
    /// A page of the tree's Activity, newest first: of `kinds` (none: all), archived ones
    /// alone where `archived` (a person's; an agent has no marks), older than `before_seq`
    /// where given, at most `limit` ([`crate::activity::ACTIVITY_PAGE_MAX`]). Where
    /// `news_after` is given, the page's `news` too: what is new since that event, of every
    /// kind, whatever `kinds` asks (what the app's notes say). Where `sort` is given, the
    /// list in that order instead, the page past the first `skip` of it (`before_seq` is
    /// the newest-first list's alone); a daemon that reads them says so,
    /// [`DaemonStatus::activity_sort`].
    ActivityList {
        tree_id: String,
        #[serde(default)]
        kinds: Vec<crate::activity::ActivityKind>,
        #[serde(default)]
        archived: bool,
        #[serde(default)]
        before_seq: Option<u64>,
        #[serde(default)]
        limit: u32,
        #[serde(default)]
        news_after: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sort: Option<crate::activity::ActivitySort>,
        #[serde(default, skip_serializing_if = "none_skipped")]
        skip: u32,
    },
    /// The asking person's marks on items (by their events' `seqs`): seen or not, archived
    /// or not, where given. A person's alone.
    ActivityMark {
        tree_id: String,
        seqs: Vec<u64>,
        #[serde(default)]
        seen: Option<bool>,
        #[serde(default)]
        archived: Option<bool>,
    },
    /// Full preview detail for one Activity item (its newest event's `seq`): whole words of
    /// an approval, question, decision, person's action or agent event, and what was answered.
    ActivityDetail {
        tree_id: String,
        seq: u64,
    },
    /// Something pressed on a pin by a person: said to the agent that owns it, with what
    /// the pin's fields held (`values`, by each field's id), and the files attached to its
    /// `attach` blocks (`attached`: sent only to a daemon whose `DaemonStatus.pin_attach` is
    /// 1 or more, as one older reads no such field and would send the press alone).
    PinAction {
        tree_id: String,
        name: String,
        action: String,
        #[serde(default)]
        values: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attached: Option<crate::PinAttached>,
        /// The place among the pin's grids of the grid whose row was pressed (its `row` in
        /// `values`), kept on the press ([`crate::PinPress::grid`]); an older host reads no
        /// such field, and keeps the row alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grid: Option<u32>,
        /// A `tick` block's press: the value the person gave it, kept on the press
        /// ([`crate::PinPress::ticked`]); an older host reads no such field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticked: Option<bool>,
    },
    /// A pin's owner (or its tree's lead) answers a press on it, shown under its buttons in
    /// every app (`oa pin answer`): the press `press` names, else the latest. Its words are
    /// made one line and capped ([`crate::pin_words`]), under the agent's own name. An
    /// agent's alone: a person's word to an agent is a message. (A daemon from before
    /// refuses it as a request it doesn't know.) With `working`, the words say what it is
    /// doing for the press and how far (`done` of `of`), shown at the control pressed till
    /// its answer ([`crate::PinPress::working`]): sent only to a host of
    /// [`PINS_FEEDBACK`], as one older would take them for the answer.
    PinAnswer {
        tree_id: String,
        name: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        press: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        working: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        done: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
    },
    /// A pin's ask for the person (`--attention`). From its owner or its tree's lead: `why`
    /// asks (at most one new ask a pin each [`crate::PIN_ASK_EVERY_MS`], and
    /// [`crate::PIN_ASKS_MOST`] asking pins an agent), none takes it back. From a person,
    /// with none: they have dealt with it (Got It). (A daemon from before refuses it.)
    PinAttention {
        tree_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },

    // --- Tree Status Board ---
    BoardGet {
        tree_id: String,
    },
    BoardAdd {
        tree_id: String,
        section: BoardSection,
        text: String,
        owner: Option<String>,
    },
    BoardRemove {
        tree_id: String,
        entry_id: String,
    },
    /// An entry put in another section (a card moved to another column), and, where
    /// `owner` is given, handed to another owner (`Some(None)`: to nobody).
    BoardMove {
        tree_id: String,
        entry_id: String,
        section: BoardSection,
        #[serde(default)]
        owner: Option<Option<String>>,
    },

    // --- Multi-User Profiles, Presence & Notifications ---
    ProfileGet {
        handle: String,
    },
    ProfileSave {
        profile: UserProfile,
    },
    PresenceUpdate {
        focused_agent: Option<String>,
    },
    PresenceList,
    /// Who is connected now, and what each has in front of them in `tree_id` (`oa who`): a
    /// person is given all of it; an agent of the tree, who and what in its own tree, and
    /// no more ([`crate::presence::PersonHere`]). An agent isn't told as people come and go:
    /// it asks.
    PeopleHere {
        tree_id: String,
    },
    NotificationsDrain {
        user_handle: String,
    },

    // --- PTY Control & Screen Secrets ---
    PtyAttach {
        tree_id: String,
        handle: String,
        cols: u16,
        rows: u16,
        /// The asking app's presence channel (the number its `ServerPush::Present` told it):
        /// a job's terminal (`job:ID`) sends its output to the channels attached to it alone,
        /// and a `scoped_pty` presence channel receives agent PTY pushes only for the agent
        /// it is attached to, till [`Request::PtyDetach`] or the channel's end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        present: Option<u64>,
        /// Monotonic view counter on `present`, incremented by the app on each agent
        /// `PtyAttach` and `PtyDetach`. The daemon ignores any agent attach/detach older
        /// than the highest `view_seq` already applied on `present`, so out-of-order RPCs
        /// across separate connections never drop the currently shown terminal. `None` from
        /// older apps or job terminals.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view_seq: Option<u64>,
    },
    /// A terminal no longer shown on presence channel `present` (a job's `job:ID` or a
    /// `scoped_pty` channel's agent): its output is no longer sent there.
    PtyDetach {
        tree_id: String,
        handle: String,
        present: u64,
        /// Monotonic view counter matching [`Request::PtyAttach::view_seq`]. Ignored when
        /// older than the highest `view_seq` already applied on `present`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view_seq: Option<u64>,
    },
    PtyInput {
        tree_id: String,
        handle: String,
        bytes: Vec<u8>,
        /// Who types (a name of the client's own making, one for as long as it runs) and
        /// which of its writes this is, counted from 1: a write sent again because its
        /// answer never came (the connection went, the daemon was being updated) is written
        /// once. None: written as it comes.
        #[serde(default)]
        writer: Option<String>,
        #[serde(default)]
        seq: u64,
        /// Typed by the person (keys pressed, text pasted), so the terminal's SSH keys are
        /// asked of their desktop from now on; false for what the app's terminal answers
        /// of itself (a cursor report). An older app says nothing: typed.
        #[serde(default = "typed_by_default")]
        typed: bool,
        /// The terminal it was typed at (its `pty_id`): refused where that terminal has
        /// gone and another has the agent's name since. None: an older app's.
        #[serde(default)]
        pty_id: Option<String>,
        /// The keys pressed among `bytes`, for the daemon to put as the program asked to be
        /// told them ([`PtyKey`]). None: written as they came (an older app's, or text).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<PtyKey>,
    },
    /// What a program last copied in a terminal (OSC 52), offered by
    /// [`ServerPush::PtyCopied`] `id`: its text ([`ResponseData::PtyCopy`]), for a person's
    /// app that shows that terminal to put on its person's clipboard. A person's alone: an
    /// agent is refused. Refused (`copy_gone`) once another copy has taken its place, a
    /// minute after it was made ([`PTY_COPY_KEPT`]), or once the terminal has ended.
    PtyCopyTake {
        tree_id: String,
        handle: String,
        pty_id: String,
        id: u64,
    },
    PtyResize {
        tree_id: String,
        handle: String,
        cols: u16,
        rows: u16,
        cell_w: u16,
        cell_h: u16,
    },
    /// The colours the person sees a terminal in, for a program in it that asks what
    /// they are (each `[r, g, b]`; `palette` the sixteen ANSI colours).
    PtyColors {
        tree_id: String,
        handle: String,
        foreground: [u8; 3],
        background: [u8; 3],
        #[serde(default)]
        cursor: Option<[u8; 3]>,
        #[serde(default)]
        palette: Vec<[u8; 3]>,
    },
    /// Inject a secret into an Agent Screen without ever returning plaintext to the agent.
    ScreenPasteSecret {
        tree_id: String,
        handle: String,
        screen_id: String,
        op_ref: String,
        /// Secret bytes provided by the connected user's local `op` bridge (never logged or returned to agent).
        #[serde(default)]
        secret_value: Option<String>,
    },

    // --- Remote Host Token Pool Management (all client platforms) ---
    PoolStatus,
    PoolAccountUpsert {
        account: PoolAccountInfo,
        /// Optional secret credential or `op://` reference stored owner-only on host.
        #[serde(default)]
        credential: Option<String>,
    },
    PoolAccountSetEnabled {
        account_id: String,
        enabled: bool,
    },
    PoolAccountRemove {
        account_id: String,
    },

    // --- Remote Host Agent Screens Viewing & Management (all client platforms) ---
    ScreenList,
    ScreenCreate {
        name: String,
        width: u32,
        height: u32,
        #[serde(default)]
        assign_agent: Option<String>,
        #[serde(default)]
        initial_command: Option<Vec<String>>,
    },
    ScreenStop {
        screen_id: String,
    },
    ScreenAssign {
        screen_id: String,
        agent_handle: Option<String>,
    },

    // --- Per-Harness Provider Pool Mode & Direct Sign-In (`claude`, `codex`, `agy`, `pi`) ---
    ProviderList,
    AgentProgram(Box<crate::programs::Request>),
    ProviderAccounts(crate::provider_accounts::Command),
    ProviderSetPoolEnabled {
        cli: CliKind,
        enabled: bool,
    },
    ProviderLoginStart {
        cli: CliKind,
    },
    /// Olo's skills put (or brought up to date) where `cli` reads skills in the account's
    /// home: a person's alone, of the account's own daemon (ARMADA-HOST-1).
    ProviderSkillsInstall {
        cli: CliKind,
    },
    AgyAuthStatus,
    AgyLoginStart,
    AgyLoginPoll {
        login_id: String,
    },
    AgyLoginSubmitCode {
        login_id: String,
        code: String,
    },
    AgyLoginCancel {
        login_id: String,
    },

    // --- A project's Vault and the items its agents can use ---
    VaultList {
        tree_id: String,
        /// Kept for older clients. The daemon identifies the agent by its socket.
        #[serde(default)]
        agent_handle: Option<String>,
        /// Asked by `oa vault list` in a person's shell: what the update that shared the
        /// Vault changed is said there once ([`BecameShared::shell_told`]).
        #[serde(default)]
        from_shell: bool,
    },
    /// An item added: by hand (`oa vault add`, the app's Add Item…), or imported from a
    /// person's password store (`source_op_ref` says where from, a person's alone to say).
    VaultImport {
        tree_id: String,
        title: String,
        category: String,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        source_op_ref: Option<String>,
        fields: Vec<VaultFieldPayload>,
        #[serde(default)]
        share: VaultShare,
    },
    VaultImportPrivate(VaultPrivateImport),
    VaultRemove {
        tree_id: String,
        item_id: String,
    },
    VaultRemoveMany {
        tree_id: String,
        item_ids: Vec<String>,
    },
    VaultShare {
        tree_id: String,
        item_ids: Vec<String>,
        share: VaultShare,
    },
    VaultReserve {
        tree_id: String,
        item_id: String,
        role: crate::VaultReleaseRole,
    },
    VaultAllowSsh {
        fingerprint: String,
    },
    VaultSigningGrant {
        tree_id: String,
        item_id: Option<String>,
        grant: Option<SigningGrant>,
    },
    VaultPublicKey {
        tree_id: String,
        item_id: String,
    },
    VaultSign {
        tree_id: String,
        item_id: String,
        signing: ReleaseSigning,
    },
    VaultActivate,
    /// (An older sender's, from when an item was shared with one agent at a time: answered
    /// in words, `vault_shares_gone`, every new daemon's Vault being every agent's. Its
    /// fields stay, so that it is read, and answered, rather than refused unread.)
    VaultGrant {
        tree_id: String,
        item_id: String,
        grantee_handle: String,
        #[serde(default)]
        ttl_secs: Option<u64>,
        #[serde(default)]
        allowed_fields: Vec<String>,
        #[serde(default)]
        note: Option<String>,
        /// The agent the person chose, by its id: refused where the name is another's now
        /// (one pruned and made again while the sheet was open). None: whoever has the name.
        #[serde(default)]
        grantee_agent_id: Option<String>,
    },
    /// (An older sender's, answered as [`Request::VaultGrant`] is.)
    VaultRevoke {
        tree_id: String,
        grant_id: String,
    },
    VaultRead {
        tree_id: String,
        item_id: String,
        #[serde(default)]
        field: Option<String>,
        #[serde(default)]
        screen_id: Option<String>,
        #[serde(default)]
        screen_token: Option<String>,
    },
    ScreenVaultList {
        screen_id: String,
    },
    ScreenVaultFill {
        screen_id: String,
        item_id: String,
        field: String,
    },
    /// A person's sheet previews the focused field before it asks to type.
    ScreenFillTarget {
        screen_id: String,
    },
    ScreenGuardedVaultFill {
        screen_id: String,
        item_id: String,
        field: String,
        destination: ScreenFillDestination,
    },
    /// A person's password reference. No secret value goes in the request.
    ScreenGuardedPasteSecret {
        tree_id: String,
        handle: String,
        screen_id: String,
        op_ref: String,
        find: olo_screen_fill_wire::Find,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenFillDestination {
    Find(olo_screen_fill_wire::Find),
    Confirmed(String),
}

#[cfg(test)]
#[test]
fn agent_list_screen_opt_in_can_be_read_by_a_daemon_without_it() {
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(tag = "method", content = "params", rename_all = "snake_case")]
    enum PreviousRequest {
        AgentList { tree_id: Option<String>, tag: Option<String> },
    }
    let ask = Request::AgentList { tree_id: Some("website".into()), tag: Some("builder".into()), include_screens: true };
    let old: PreviousRequest = serde_json::from_value(serde_json::to_value(ask).unwrap()).unwrap();
    assert_eq!(old, PreviousRequest::AgentList { tree_id: Some("website".into()), tag: Some("builder".into()) });
    let ask: Request = serde_json::from_value(serde_json::json!({"method":"agent_list", "params":{"tree_id":"website", "tag":"builder"}})).unwrap();
    assert!(matches!(ask, Request::AgentList { include_screens: false, .. }));
}

impl Request {
    /// How long its answer may take to come, as a client waits for it: a wait's time and a
    /// margin (a bridge's waited 130 s, and a remote `oa wait` was cut there), else 130 s
    /// and what the daemon may hold it ([`Request::held_before_answer`]).
    pub fn answered_within(&self) -> std::time::Duration {
        match self {
            Request::Wait { timeout_secs, peek: false, .. } => {
                let held = if *timeout_secs == 0 { crate::wait::WAIT_DEFAULT_SECS } else { (*timeout_secs).min(crate::wait::WAIT_MAX_SECS) };
                std::time::Duration::from_secs(held + 30)
            }
            _ => std::time::Duration::from_secs(130) + self.held_before_answer(),
        }
    }

    /// How long the daemon may hold its answer, at most, while what was asked happens
    /// first: a pin's source's run asked for now, which its answer says the end of
    /// ([`crate::pin_source::SOURCE_RUN_HELD_MOST_SECS`]); nothing for the rest. Every
    /// client waits this much more than it waits for any answer, on every road.
    pub fn held_before_answer(&self) -> std::time::Duration {
        match self {
            Request::PinSource { ask: crate::pin_source::SourceAsk::Run, .. } => std::time::Duration::from_secs(crate::pin_source::SOURCE_RUN_HELD_MOST_SECS),
            Request::AgentHarnessChange { confirmed, .. } if confirmed.changes_harness() => std::time::Duration::from_secs(180),
            _ => std::time::Duration::ZERO,
        }
    }
}

/// Envelope wrapping every RPC call with caller metadata.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcEnvelope {
    pub id: u64,
    #[serde(default)]
    pub caller: CallerContext,
    pub request: Request,
}

/// The level of the wire this build reads, said beside an envelope's fields (`"wire": 2`):
/// a reader that says none (every build before levels) is sent nothing it would fail on
/// ([`RpcReply::for_wire`]). 1: event kinds it doesn't know are read as
/// [`EventKind::Unknown`]. 2: it knows a project's Vault is every agent's (an app below
/// it calls it the lead's, so the daemon won't take an item into it from one:
/// `vault_client_too_old`). 3: it knows Activity's People items
/// ([`crate::activity::ActivityKind::People`]): one below it is sent none (it would list
/// each as an item it can't say, and count them).
/// Level 4 can read Persistent and Ultra in an agent list, manifest or push.
pub const WIRE_LEVEL: u32 = 4;

pub const ASTRA_EFFORTS_WIRE: u32 = 4;

// The old enum rejects the whole reply on an unknown effort. Change only
// the outgoing copy. The stored entry and the running agent keep their level.
fn legacy_effort(level: &mut Option<Effort>) {
    if matches!(level, Some(Effort::Persistent | Effort::Ultra)) {
        *level = Some(Effort::Max);
    }
}

/// The least level of the wire Activity's People items are sent to.
pub const PEOPLE_ITEMS_WIRE: u32 = 3;

/// The least level of the wire a sender adds to or imports into a Vault at: one below it
/// says the Vault is its lead's, and a person who adds there believes one agent will read
/// what every agent of the project can.
pub const VAULT_SHARED_WIRE: u32 = 2;

impl RpcEnvelope {
    /// This envelope as this build sends it: its fields, and the level of the wire it reads.
    pub fn line(&self) -> Result<String, serde_json::Error> {
        self.line_at(WIRE_LEVEL)
    }

    /// This envelope as sent for a reader of wire `level` (a bridge passes on its client's).
    pub fn line_at(&self, level: u32) -> Result<String, serde_json::Error> {
        let mut said = serde_json::to_value(self)?;
        if let Some(fields) = said.as_object_mut() {
            fields.insert("wire".into(), level.into());
        }
        serde_json::to_string(&said)
    }
}

/// The level of the wire the sender of envelope `line` reads: 0 where it says none.
pub fn wire_of(line: &str) -> u32 {
    #[derive(Deserialize)]
    struct Said {
        #[serde(default)]
        wire: u32,
    }
    serde_json::from_str::<Said>(line).map_or(0, |said| said.wire)
}

/// RPC response payload (`olo-armadad` → `olo-armada` / `oa`).
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ResponseData {
    McpServers(crate::integrations::Servers),
    McpSignIn(crate::integrations::SignIn),
    ManagedSkills(crate::integrations::Skills),
    CurrentAnswer(crate::quick::Status),
    Ports(Vec<crate::ports::Listed>),
    Ok,
    HarnessPreview(crate::harness_change::HarnessPreview),
    /// An agent's conversations (`SessionList`).
    Conversations(Vec<crate::ConversationInfo>),
    /// What the hook that reported is to print for its harness (Auto Approve's allowance
    /// of the one call asked about), or nothing: the harness then does as it would
    /// without hooks.
    HookAnswer {
        #[serde(default)]
        stdout: Option<String>,
    },
    Hello {
        status: DaemonStatus,
        profile: UserProfile,
        trees: Vec<TreeSummary>,
        presence: Vec<PresenceEntry>,
        queued_notifications: Vec<QueuedNotification>,
    },
    DaemonStatus(DaemonStatus),
    ElevationRun(crate::ElevationRun),
    /// What [`Request::PathLimitsRemove`] took them out of, as `oa status` named each.
    PathLimitsRemoved {
        named: Vec<String>,
    },
    /// The account's temporary folder ([`Request::TempUsage`], [`Request::TempClean`]).
    Temp(TempInfo),
    /// What a prune of an agent would remove and leave ([`Request::AgentPruneWhat`]).
    PruneWhat(PruneList),
    WhoAmI {
        agent: Option<AgentView>,
        is_fork: bool,
        read_only: bool,
    },
    Trees(Vec<TreeSummary>),
    /// A project made or changed ([`Request::ProjectCreate`], [`Request::ProjectEdit`]): its
    /// id, and every project as they now are.
    Project {
        tree_id: String,
        trees: Vec<TreeSummary>,
    },
    TreeManifest(TreeManifest),
    Agents(Vec<AgentView>),
    Agent(AgentView),
    ReadOutput {
        handle: String,
        text: String,
        redacted: bool,
    },
    Receipts(Vec<SendReceipt>),
    Inbox(Vec<InboxItem>),
    /// One entry, as [`Request::InboxGet`] asked.
    InboxEntry(InboxItem),
    /// Past messages sent by the calling person from a message bar ([`Request::MessageHistory`]).
    MessageHistory(Vec<crate::SentMessage>),
    /// A reminder as kept now, and the receipt of its giving where it was given.
    Reminder {
        item: InboxItem,
        given: Option<SendReceipt>,
    },
    Goal(GoalReceipt),
    Verb(VerbResult),
    Events {
        cursor: u64,
        standing_boxes: Vec<AgentView>,
        #[serde(default)]
        waiting_for_lead: Vec<AgentView>,
        events: Vec<ArmadaEvent>,
    },
    Job(JobRecord),
    Jobs(Vec<JobRecord>),
    JobHistory(crate::helm::HistoryPage),
    Slots(Vec<SlotInfo>),
    Locks(Vec<LockInfo>),
    SlotHeld {
        name: String,
        holder: String,
    },
    Board(Vec<BoardEntry>),
    Profile(UserProfile),
    Presence(Vec<PresenceEntry>),
    /// [`Request::PeopleHere`]'s.
    PeopleHere(Vec<crate::presence::PersonHere>),
    Notifications(Vec<QueuedNotification>),
    PtyAttached {
        pty_id: String,
        /// Initial lossless GHOSTSNP or ANSI screen replay bytes.
        snapshot: Vec<u8>,
        cols: u16,
        rows: u16,
        /// The number of the last change of the screen the snapshot holds: what is pushed
        /// of the terminal after it has a higher one ([`ServerPush::PtyOutput`]'s `seq`,
        /// [`ServerPush::PtyResized`]'s). None from a daemon that doesn't number them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },
    /// A program's copy ([`Request::PtyCopyTake`]): its text, in base64 (any bytes the
    /// program gave, a third more on the wire, however many of them a JSON string would
    /// escape).
    PtyCopy {
        text: String,
    },
    /// A write with keys in it ([`Request::PtyInput`]'s `keys`) taken: the kitty keyboard
    /// flags its keys were put by, as the program had pushed them then (0: as they came).
    KeysWritten {
        kitty_flags: u8,
    },
    ScreenSecretPasted {
        screen_id: String,
        pasted_into: String,
    },
    ScreenFillTarget(olo_screen_fill_wire::Target),
    ScreenFillReport(olo_screen_fill_wire::Report),
    PoolStatus(PoolStatus),
    Screens(Vec<RemoteScreenInfo>),
    Screen(RemoteScreenInfo),
    AgyAuthStatus(AgyAuthStatus),
    AgyLoginSession(AgyLoginSession),
    Providers(Vec<ProviderConfigInfo>),
    AgentProgram(Box<crate::programs::Editor>),
    ProviderAccounts(crate::provider_accounts::Snapshot),
    ProviderPreview(crate::provider_accounts::Preview),
    VaultPublicKey {
        role: crate::VaultReleaseRole,
        fingerprint: String,
        spki: String,
    },
    VaultSigningGrants(Vec<GrantedKey>),
    VaultSignature {
        signature: String,
        digest: String,
    },
    VaultReserved {
        ssh_fingerprint: Option<String>,
    },
    VaultSnapshot(VaultSnapshot),
    VaultItem(VaultItemSummary),
    Pins(Vec<PinInfo>),
    PinKinds(Vec<PinKindInfo>),
    /// What a pin looks like (`PinLook`, or `look` on `PinSet` and `PinData`).
    PinLooked(PinLooked),
    Activity(crate::activity::ActivityPage),
    /// Full preview detail for one Activity item ([`Request::ActivityDetail`]).
    ActivityDetail(crate::activity::ActivityDetail),
    Deliveries(Vec<crate::files::Delivery>),
    /// What people pasted into an agent's own folder, newest first, and how many days the
    /// tree keeps them (0: till removed).
    Pasted {
        files: Vec<crate::files::PastedFile>,
        retention_days: u32,
    },
    VaultSecret(VaultSecretValue),
    VaultItemDetail(VaultItemDetail),
    DirListing(DirListing),
    /// What a wait answers ([`Request::Wait`]).
    Waited(crate::wait::Waited),
    /// An agent's latest turn's end ([`Request::Last`]).
    Last(crate::wait::Happening),
    /// Snapshot of host pieces after [`Request::HostSyncRetry`].
    HostPieces(HostPiecesStatus),
}

/// Top-level RPC reply frame.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcReply {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub data: Option<ResponseData>,
}

impl RpcReply {
    /// This reply as a reader of wire `level` reads it: to one that said no level, the
    /// events of kinds it doesn't know left out ([`EventKind::read_by_every_build`]),
    /// its cursor past them all the same.
    pub fn for_wire(mut self, level: u32) -> Self {
        if level == 0
            && let Some(ResponseData::Events { events, .. }) = &mut self.data
        {
            events.retain(|e| e.kind.read_by_every_build());
        }
        if level < ASTRA_EFFORTS_WIRE {
            match self.data.as_mut() {
                Some(ResponseData::WhoAmI { agent: Some(a), .. } | ResponseData::Agent(a)) => legacy_effort(&mut a.effort),
                Some(ResponseData::Agents(agents)) => {
                    for a in agents {
                        legacy_effort(&mut a.effort);
                    }
                }
                Some(ResponseData::Events { standing_boxes, waiting_for_lead, .. }) => {
                    for a in standing_boxes.iter_mut().chain(waiting_for_lead) {
                        legacy_effort(&mut a.effort);
                    }
                }
                Some(ResponseData::TreeManifest(tree)) => {
                    for a in &mut tree.agents {
                        legacy_effort(&mut a.effort);
                    }
                    for template in &mut tree.templates {
                        legacy_effort(&mut template.effort);
                    }
                }
                Some(ResponseData::Verb(result)) => legacy_effort(&mut result.effective_effort),
                _ => {}
            }
        }
        self
    }

    pub fn ok(id: u64, data: ResponseData) -> Self {
        Self { id, ok: true, error: None, error_code: None, data: Some(data) }
    }

    pub fn err(id: u64, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { id, ok: false, error: Some(message.into()), error_code: Some(code.into()), data: None }
    }
}

/// Real-time server push frame sent over subscribed QUIC / Unix streams.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "push", content = "data", rename_all = "snake_case")]
pub enum ServerPush {
    Quick(crate::quick::Notice),
    Ports {
        ticket: String,
        forwards: Vec<crate::ports::Forward>,
    },
    Event(ArmadaEvent),
    AgentUpdated(AgentView),
    PresenceUpdated(Vec<PresenceEntry>),
    BoardUpdated {
        tree_id: String,
        entries: Vec<BoardEntry>,
    },
    PtyOutput {
        tree_id: String,
        handle: String,
        #[serde(deserialize_with = "deserialize_pty_bytes")]
        bytes: Vec<u8>,
        /// The terminal (one that ended and was started again is another), and the number
        /// of this change of its screen: a copy of the screen applies each in order, from
        /// the one after its snapshot's ([`ResponseData::PtyAttached`]'s `seq`). None from
        /// a daemon that doesn't number them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pty_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },
    /// A terminal's screen made `cols` × `rows` (by any client: every attach and resize
    /// sets its size), change number `seq` of its screen: a copy of it is made that size
    /// there, in its order with what was written (`PtyOutput`). An app from before it
    /// knew this push passes it over.
    PtyResized {
        tree_id: String,
        handle: String,
        pty_id: String,
        seq: u64,
        cols: u16,
        rows: u16,
    },
    PtySnapshot {
        tree_id: String,
        handle: String,
        snapshot: Vec<u8>,
    },
    PtyExited {
        tree_id: String,
        handle: String,
        code: i32,
    },
    /// A program copied something in terminal `pty_id` (OSC 52): offered, never sent, to
    /// the app of a person whose terminal it may be ([`Request::PtyCopyTake`] `id`). Its
    /// size; whether it was too long to be kept ([`PTY_COPY_MOST`]: nothing to take, and its
    /// person is told); and who last typed there (`typist`: the writer id of a person's app
    /// run, `PtyInput`'s `writer`; none since anything else wrote there). At most one a
    /// second a terminal, the newest.
    PtyCopied {
        tree_id: String,
        handle: String,
        pty_id: String,
        id: u64,
        bytes: u64,
        #[serde(default, skip_serializing_if = "is_false")]
        too_long: bool,
        #[serde(default)]
        typist: Option<String>,
    },
    PoolUpdated(PoolStatus),
    /// The host's projects, as they are now that one was made, renamed, given another
    /// folder or taken away (never for a count that changed: those are asked for). An app
    /// from before skips it.
    TreesUpdated(Vec<TreeSummary>),
    ProvidersUpdated(Vec<ProviderConfigInfo>),
    ScreensUpdated(Vec<RemoteScreenInfo>),
    VaultUpdated(VaultSnapshot),
    PinsUpdated {
        tree_id: String,
        pins: Vec<PinInfo>,
    },
    /// What a tree's agents sent its people, as it is now ([`Request::DeliveryList`]'s
    /// for a person).
    DeliveriesUpdated {
        tree_id: String,
        items: Vec<crate::files::Delivery>,
    },
    /// Pin `name`'s changes, counted and not yet written as one event, are news to
    /// someone its Activity row was seen by: an app showing that row seen asks its list
    /// again. Sent once as they become news, not for each change. (An app older than it
    /// skips it, and hears of them as they are written, a minute at most after.)
    PinNews {
        tree_id: String,
        name: String,
    },
    /// To one app that draws pins (`Presenting::draws`): draw `pin` as the Pins tab would
    /// and answer with `Request::PinDrawn { ask }` (its agent asked to see it). Sent to
    /// that app's channel alone.
    PinDraw {
        ask: u64,
        pin: Box<PinInfo>,
    },
    /// How far the host has come reading its older history for Activity, once after an
    /// update ([`crate::activity::ActivityReading`]): sent at most once a second while it
    /// reads, and once as it ends (`read == of`), when an app asks its list again. (An app
    /// older than it skips it.)
    ActivityRead {
        read: u64,
        of: u64,
    },
    /// A slot's places or a lock were taken or given back, or a slot's size changed: who
    /// shows them asks again ([`Request::SlotList`], [`Request::LockList`]). Sent for a hold
    /// on a connection (`oa slot exec`, `oa lock exec`), which writes no event, as for a
    /// job's. (An app older than it skips it.)
    SlotsChanged,
    Notification(QueuedNotification),
    /// The first push on a presence channel: the daemon's number for it, which its app says
    /// as `replaces` when it connects again (`presence::Presenting`). An older app skips it.
    Present {
        conn: u64,
    },
    /// An agent's reminders changed (added, edited, removed, given): who shows them asks
    /// again (`InboxList { pinned_only: true }`), as its access lets it.
    RemindersChanged {
        tree_id: String,
        handle: String,
    },
    /// Agent `agent_id` (`handle` of `tree_id`) is gone from the host, pruned
    /// ([`Request::AgentPrune`]): an app showing it takes it off its list, and a listing it
    /// read before this keeps it off. Told where its `AgentUpdated` is. (An app older than it
    /// skips it, and drops the agent at its next listing.)
    AgentRemoved {
        tree_id: String,
        agent_id: String,
        handle: String,
    },
    /// Host pieces status changed (automatic catch-up finished, held, failed, or retried).
    HostPiecesUpdated(HostPiecesStatus),
}

impl ServerPush {
    /// A presence connection names its reader. Raw subscriptions predate wire levels.
    pub fn for_wire(mut self, level: u32) -> Self {
        if level < ASTRA_EFFORTS_WIRE
            && let Self::AgentUpdated(agent) = &mut self
        {
            legacy_effort(&mut agent.effort);
        }
        self
    }

    /// Serializes this push as one JSON line. When `compact_pty` is true, `PtyOutput`
    /// sends its bytes as a standard base64 string (about 4N/3 bytes plus fixed fields)
    /// instead of a JSON array of numbers. Legacy apps and raw `SUBSCRIBE_PUSH` streams
    /// pass `false` and keep the JSON array.
    pub fn to_json_line(&self, compact_pty: bool) -> Result<String, serde_json::Error> {
        if compact_pty && let Self::PtyOutput { tree_id, handle, bytes, pty_id, seq } = self {
            use base64::Engine as _;

            #[derive(Serialize)]
            struct Compact<'a> {
                push: &'static str,
                data: CompactData<'a>,
            }
            #[derive(Serialize)]
            struct CompactData<'a> {
                tree_id: &'a str,
                handle: &'a str,
                bytes: String,
                #[serde(skip_serializing_if = "Option::is_none")]
                pty_id: Option<&'a str>,
                #[serde(skip_serializing_if = "Option::is_none")]
                seq: Option<u64>,
            }

            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            return serde_json::to_string(&Compact {
                push: "pty_output",
                data: CompactData { tree_id, handle, bytes: encoded, pty_id: pty_id.as_deref(), seq: *seq },
            });
        }
        serde_json::to_string(self)
    }
}

/// Reads `ServerPush::PtyOutput::bytes` as either a base64 string (compact wire form) or
/// a JSON array of byte integers (legacy form).
fn deserialize_pty_bytes<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Visitor;

    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = Vec<u8>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a base64 string or a JSON array of bytes")
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Vec<u8>, E> {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.decode(v).map_err(E::custom)
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<u8>, A::Error> {
            let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(b) = seq.next_element::<u8>()? {
                out.push(b);
            }
            Ok(out)
        }
    }

    deserializer.deserialize_any(Visitor)
}

#[cfg(test)]
mod pty_output_wire_tests {
    use super::*;

    /// Every field of `ServerPush::PtyOutput` survives `to_json_line(true)` (compact base64)
    /// and `to_json_line(false)` (legacy JSON array). Exhaustive construction and destructuring
    /// ensure any new field added to `PtyOutput` must be added here and in `CompactData`.
    #[test]
    fn compact_pty_output_round_trips_every_field() {
        let raw_bytes: Vec<u8> = (0u8..=255).collect();
        let original = ServerPush::PtyOutput {
            tree_id: "site".into(),
            handle: "term-1".into(),
            bytes: raw_bytes,
            pty_id: Some("pty-42".into()),
            seq: Some(987_654),
        };

        let compact_line = original.to_json_line(true).expect("compact serialize");
        let compact_val: serde_json::Value = serde_json::from_str(&compact_line).expect("compact json");
        assert_eq!(compact_val["push"], "pty_output");
        assert!(compact_val["data"]["bytes"].is_string(), "compact PtyOutput must encode bytes as base64 string: {compact_line}");

        let decoded_compact: ServerPush = serde_json::from_str(&compact_line).expect("compact deserialize");
        match (&original, &decoded_compact) {
            (
                ServerPush::PtyOutput { tree_id: t1, handle: h1, bytes: b1, pty_id: p1, seq: s1 },
                ServerPush::PtyOutput { tree_id: t2, handle: h2, bytes: b2, pty_id: p2, seq: s2 },
            ) => {
                assert_eq!(t1, t2, "tree_id mismatch");
                assert_eq!(h1, h2, "handle mismatch");
                assert_eq!(b1, b2, "bytes mismatch");
                assert_eq!(p1, p2, "pty_id mismatch");
                assert_eq!(s1, s2, "seq mismatch");
            }
            other => panic!("unexpected decoded compact variant: {other:?}"),
        }

        let legacy_line = original.to_json_line(false).expect("legacy serialize");
        let legacy_val: serde_json::Value = serde_json::from_str(&legacy_line).expect("legacy json");
        assert!(legacy_val["data"]["bytes"].is_array(), "legacy PtyOutput must encode bytes as JSON array: {legacy_line}");

        let decoded_legacy: ServerPush = serde_json::from_str(&legacy_line).expect("legacy deserialize");
        match (&original, &decoded_legacy) {
            (
                ServerPush::PtyOutput { tree_id: t1, handle: h1, bytes: b1, pty_id: p1, seq: s1 },
                ServerPush::PtyOutput { tree_id: t2, handle: h2, bytes: b2, pty_id: p2, seq: s2 },
            ) => {
                assert_eq!(t1, t2);
                assert_eq!(h1, h2);
                assert_eq!(b1, b2);
                assert_eq!(p1, p2);
                assert_eq!(s1, s2);
            }
            other => panic!("unexpected decoded legacy variant: {other:?}"),
        }
    }
}
