//! Durable tree, agent manifest, template, lane, policy, and lineage types.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Supported coding-agent CLIs plus plain supervised commands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliKind {
    #[default]
    Claude,
    Codex,
    Antigravity,
    Pi,
    Command,
}

impl CliKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Pi => "pi",
            Self::Command => "command",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Pi => "Pi",
            Self::Command => "Command",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" | "antigravity" => Some(Self::Antigravity),
            "pi" => Some(Self::Pi),
            "cmd" | "command" | "shell" => Some(Self::Command),
            _ => None,
        }
    }

    /// Provider family name used for per-provider start staggering and quota rules.
    pub fn provider_name(self) -> &'static str {
        match self {
            Self::Claude => "anthropic",
            Self::Codex => "openai",
            Self::Antigravity => "google",
            Self::Pi => "pi",
            Self::Command => "local",
        }
    }

    /// Whether this harness's own hook reports each box it shows, in the box's words: the
    /// boxes Auto Approve answers (the lead's rule, 2026-12-09: "Auto Approve answers only a
    /// box whose words its harness's own hook reported"). Claude Code's `PermissionRequest`,
    /// on every run the daemon starts; Codex's, on a run that took its hooks (H1:
    /// `StartedWith::codex_hooks`; on one that didn't, each of its boxes is a person's).
    /// Antigravity's hooks aren't given it yet; Pi has none; a command shows no box of a
    /// harness's.
    pub fn hook_reports_boxes(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }

    /// The one exception to [`Self::hook_reports_boxes`]: Antigravity's boxes, which Auto
    /// Approve answers from its screen as before (Ben, 2026-11-23: "make sure that keep it
    /// going and auto approve … work with antigravity tui (agy)"), till its hook is given
    /// (ARMADA-HOST-21; the lead, 2026-12-09). Deleted the day it is.
    pub fn boxes_answered_from_screen(self) -> bool {
        self == Self::Antigravity
    }

    /// Whether Auto Approve answers anything of this harness's: switched on for one that
    /// it doesn't, it is refused in words (`no_box_to_answer`), and one kept on from before
    /// does nothing, read as off.
    pub fn auto_approve_answers(self) -> bool {
        self.hook_reports_boxes() || self.boxes_answered_from_screen()
    }
}

/// Reasoning effort level across harnesses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Persistent,
    Max,
    Ultra,
}

impl Effort {
    /// Show only levels the host can read.
    pub fn choices_at(cli: CliKind, model: Option<&str>, wire: u32) -> &'static [Self] {
        Self::choices(cli, model.filter(|_| wire >= crate::ASTRA_EFFORTS_WIRE))
    }

    /// Codex steps through the list in this order. Ultra needs its model picker.
    pub fn choices(cli: CliKind, model: Option<&str>) -> &'static [Self] {
        use Effort::*;
        if cli == CliKind::Codex && model.is_some_and(|name| name.eq_ignore_ascii_case("gpt-6.3-astra")) {
            &[Low, Medium, High, XHigh, Persistent, Max, Ultra]
        } else {
            &[Low, Medium, High, XHigh, Max]
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Persistent => "persistent",
            Self::Max => "max",
            Self::Ultra => "ultra",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "med" | "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "extra_high" => Some(Self::XHigh),
            "persistent" => Some(Self::Persistent),
            "max" => Some(Self::Max),
            "ultra" => Some(Self::Ultra),
            _ => None,
        }
    }
}

/// Policy when Codex displays its slow-response model-switch menu.
/// Default is `KeepWaiting`: never silently downgrade to a faster/weaker model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlowResponsePolicy {
    #[default]
    KeepWaiting,
    AskLead,
    SwitchFaster,
}

/// Deterministic allow rule evaluated by `olo-armadad` in-process so known
/// safe read-only boxes (e.g. a reviewer's status check) never stall. It answers only a box
/// its harness's own hook reported, tied to that request and read again just before the
/// keys, as Auto Approve does ([`CliKind::hook_reports_boxes`]; Antigravity's, read from its
/// screen, the one exception): a box no hook reported is a person's. Refused for Pi and for a
/// command ([`CliKind::auto_approve_answers`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowRule {
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub command_prefix: Option<String>,
    #[serde(default)]
    pub path_prefix: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// The folders an agent was kept from or to (`policy.path_acl`), which builds before
/// ARMADA-HOST-15 (2026-12-08) laid out in its sandbox. No build since keeps them: there is no
/// sandbox, and an agent can read and write whatever the host's account can. Read from a
/// manifest stored then, to be named (`oa status`) till it is saved without them; a manifest
/// that names them now is refused, in words.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathAcl {
    /// Paths completely hidden/blocked from this agent (except explicit allow entries).
    #[serde(default)]
    pub closed: Vec<String>,
    /// Paths restricted to read-only access.
    #[serde(default)]
    pub read_only: Vec<String>,
    /// Specific files/dirs explicitly readable inside a closed subtree (e.g. two QA files).
    #[serde(default)]
    pub allow_read: Vec<String>,
    /// Specific files/dirs explicitly writable.
    #[serde(default)]
    pub allow_write: Vec<String>,
    // (`exact`, before ARMADA-HOST-15: read and dropped.)
}

impl PathAcl {
    /// Whether it names any folder.
    pub fn names_any(&self) -> bool {
        !(self.closed.is_empty() && self.read_only.is_empty() && self.allow_read.is_empty() && self.allow_write.is_empty())
    }
}

/// Who set something of an agent's, as the daemon recorded it from the connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum SetBy {
    Person { handle: String },
    Agent { tree_id: String, handle: String },
}

impl SetBy {
    /// As a line says it: "ben", "agent olo/lead".
    pub fn said(&self) -> String {
        let said = |v: &str| crate::said_in_line(v, 80).unwrap_or_else(|| "?".to_owned());
        match self {
            SetBy::Person { handle } => said(handle),
            SetBy::Agent { tree_id, handle } => format!("agent {}/{}", said(tree_id), said(handle)),
        }
    }
}

/// What an agent started with, of what is changed for its next start (its model, the Token
/// Pool): what a view's `restart_pending` compares with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedWith {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// Its entry's environment, denied tools or flags changed since this run started
    /// ([`crate::Request::AgentSetEntry`], or the entry saved again): its next start takes
    /// them, and its view says `restart_pending` meanwhile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub entry_changed: bool,
    #[serde(default)]
    pub model: Option<String>,
    /// The last model named in a turn written by this run’s harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_model: Option<String>,
    #[serde(default)]
    pub allow_token_pool: bool,
    /// Codex: this run had a background server of its own (`--no-daemon`), never the
    /// account's shared one, which holds a conversation for up to a minute after its
    /// screen ends (false for a run of an older daemon's, which may have had it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_server: bool,
    /// This start asked Codex to skip its update check. Managed settings
    /// can override the request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codex_update_check_disabled: bool,
    /// Armada could verify the picker keys when this run started. A
    /// later daemon cannot infer that from the files it sees after exec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_default_keys: Option<bool>,
    /// Claude Code's limit for its `PermissionRequest` hook, in seconds: 0 where it was
    /// given none, or by a daemon from before (which gave 5). Auto Approve holds the hook's
    /// answer only where this outlasts the hold.
    #[serde(default)]
    pub hook_secs: u64,
    /// What its own folder's settings (and Codex's, the account's own hooks and plugins)
    /// bring that runs as the account, as this start read them: its start's line
    /// (ARMADA-HOST-21). None from a daemon from before, or a terminal. (Boxed: every
    /// agent's record carries it, and the daemon's request handler holds several.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brings: Option<Box<crate::FolderBrings>>,
    /// Codex: this run was given Olo Agent Armada's hooks, with Codex's check of hooks off
    /// (`--dangerously-bypass-hook-trust`): only then is a hook of its run's heard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codex_hooks: bool,
    /// Codex: why this run was started without them, said where the agent is shown as its
    /// start's line says it. None where it had them, isn't Codex's, or a daemon from before
    /// started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_unhooked: Option<CodexUnhooked>,
    /// Codex: this run was started with Codex's own reviewer deciding its commands
    /// (`approvals_reviewer`, its auto mode), by the daemon's own start: its hook's
    /// `PermissionRequest` is answered at once with nothing, and only a box Codex itself
    /// shows is a person's or Auto Approve's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reviewer: bool,
}

/// Why a Codex run was started without Olo Agent Armada's hooks
/// ([`StartedWith::codex_unhooked`]): its messages are typed, its boxes read from its screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexUnhooked {
    /// Its program didn't say it takes `--dangerously-bypass-hook-trust`.
    NotSaid,
    /// Its program said it takes the flag, and a start of it then refused it (a program
    /// replaced in place).
    Refused,
    /// Its program couldn't be run to ask (not there, or what runs it missing from its
    /// `PATH`).
    Unrun,
    /// A later daemon's word this one doesn't know.
    #[serde(other)]
    Other,
}

impl CodexUnhooked {
    /// Why, in the daemon's words (`oa agent show`).
    pub fn said(self) -> &'static str {
        match self {
            CodexUnhooked::NotSaid => "its Codex didn’t say it takes --dangerously-bypass-hook-trust",
            CodexUnhooked::Refused => "its Codex refused --dangerously-bypass-hook-trust as it started, though it had said it takes it",
            CodexUnhooked::Unrun => "its Codex couldn’t be run to ask whether it takes --dangerously-bypass-hook-trust",
            CodexUnhooked::Other => "a later daemon’s reason",
        }
    }
}

/// What auto mode's check refused an agent (Claude Code's `PermissionDenied` hook) since its
/// turn began: kept with its record until its next turn begins or its run ends, over a
/// daemon's update too. The first raised `auto_mode_refused`; the rest of the turn's joined
/// it, raising nothing (an agent refused may try again in other words in the same turn: an
/// event each would wake its lead, and ring for each person, each time).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoModeRefused {
    /// How many this turn.
    pub count: u32,
    /// The latest of them, oldest first, at most [`AutoModeRefused::KEPT`].
    #[serde(default)]
    pub calls: Vec<RefusedCall>,
}

/// One call auto mode's check refused.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedCall {
    /// When, ms since the epoch.
    pub at_ms: i64,
    /// Its tool ("Bash", "Write").
    pub tool: String,
    /// What it would have done: a shell's command whole, its lines kept (a heredoc, a
    /// command of several), each one line as an approval's box shows it; a file's path.
    pub call: String,
    /// The check's own reason, as Claude Code gave it ("[Destructive or Unwanted Actions]").
    #[serde(default)]
    pub reason: String,
}

impl RefusedCall {
    /// Its call on one line, where one line is said (a row, an event, a notification): its
    /// first, " …" after it where more follow.
    pub fn first_line(&self) -> String {
        let mut lines = self.call.lines().filter(|l| !l.trim().is_empty());
        let first = lines.next().unwrap_or_default();
        if lines.next().is_some() { format!("{first} …") } else { first.to_owned() }
    }
}

impl AutoModeRefused {
    /// How many calls are kept to say.
    pub const KEPT: usize = 8;

    /// The latest refused.
    pub fn last(&self) -> Option<&RefusedCall> {
        self.calls.last()
    }

    /// Whether every call kept was a shell's: what was refused is said as commands then,
    /// else as actions.
    pub fn of_shell(&self) -> bool {
        self.calls.iter().all(|c| c.tool == "Bash")
    }

    /// What was refused, in a word: commands where every call kept was a shell's.
    pub fn noun(&self) -> &'static str {
        match (self.of_shell(), self.count) {
            (true, 1) => "command",
            (true, _) => "commands",
            (false, 1) => "action",
            (false, _) => "actions",
        }
    }

    /// One line for `oa`: "Auto mode refused: rm x", or "Auto mode refused 3 commands: rm x"
    /// with the latest (the rest in `oa agent show`). (The app says it in the person's
    /// language, from the count, `of_shell` and the latest call.)
    pub fn line(&self) -> String {
        let last = self.last().map(RefusedCall::first_line).unwrap_or_default();
        if self.count <= 1 { format!("Auto mode refused: {last}") } else { format!("Auto mode refused {} {}: {last}", self.count, self.noun()) }
    }

    /// What a wait tells of it, refused agent `handle`'s ([`crate::Happening`]'s summary),
    /// in English as the daemon's words are: how many, the latest, and what its asker can
    /// do about it. An agent, its lead (Ben, 2026-12-08, "Show It, Lead Acts"): it can't
    /// approve it, and does it itself where it judges that right or asks the person; never
    /// that it can approve it. A person: no message lets it go on, the go-ahead typed in its
    /// terminal does ("Type in Its Terminal"). (The call between backticks: a stop after
    /// `du -sk .` read as `du -sk ..`.)
    pub fn told(&self, handle: &str, to_agent: bool) -> String {
        let last = self.last().map(RefusedCall::first_line).unwrap_or_default();
        let (what, it) = if self.count <= 1 {
            (format!("Auto mode refused {handle} a {}: `{last}`.", self.noun()), "it")
        } else {
            (format!("Auto mode refused {handle} {} {} this turn, the latest: `{last}`.", self.count, self.noun()), "them")
        };
        if to_agent {
            format!("{what} You can't approve {it} for {handle}: do it yourself where you judge that right, or ask the person.")
        } else {
            format!("{what} A message won't let it go on: type the go-ahead in its terminal.")
        }
    }
}

/// Daemon-enforced per-agent capability & security policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPolicy {
    // (`allow_sudo`, before ARMADA-HOST-15 (2026-12-08): read from a manifest of then and
    // dropped, as every name this doesn't know. An agent may use `sudo` as its account may.)
    /// Whether Token Pool env/socket access is exposed to this agent.
    /// Defaults to false for Antigravity, true for others unless overridden.
    #[serde(default = "default_true")]
    pub allow_token_pool: bool,
    /// Maximum simultaneous Agent Screens this agent may hold (0 = none).
    #[serde(default = "default_one")]
    pub max_screens: u32,
    /// Harness tool deny list enforced via CLI flags/settings.
    #[serde(default)]
    pub deny_tools: Vec<String>,
    /// Shell command prefixes blocked from execution/auto-approval.
    #[serde(default)]
    pub deny_commands: Vec<String>,
    /// Path ACLs (closed / read-only / allowlisted subpaths).
    #[serde(default)]
    pub path_acl: PathAcl,
    /// Deterministic allow rules answered by `olo-armadad` without waking the lead.
    #[serde(default)]
    pub auto_allow: Vec<AllowRule>,
    /// Policy for Codex's slow-response menu.
    #[serde(default)]
    pub slow_response: SlowResponsePolicy,
    /// The harness's own sandbox preset, given to it as its flag (Codex's `--sandbox`:
    /// `"read-only"`, `"workspace-write"`, `"none"`). The harness's, kept as it is: Olo Agent
    /// Armada has none of its own.
    #[serde(default)]
    pub sandbox: Option<String>,
    /// The account's own MCP connectors and servers (claude.ai's Slack, Calendar and the
    /// like; the account's configured servers) given to this agent at its start. Off by
    /// default: none (Ben, 2026-12-08, item 36). A person's switch alone to turn on; anyone
    /// above the agent may turn it off. Its own servers (`--mcp-config` in its flags) are
    /// its own either way. Takes effect at its next start.
    #[serde(default)]
    pub account_mcp: bool,
    #[serde(default)]
    pub program_mode: bool,
    #[serde(default)]
    pub trust_project: bool,
    #[serde(default)]
    pub ask_person: bool,
    #[serde(default)]
    pub keep_reviewer: bool,
    /// Set when the creator already chose the defaults, including an empty argument list.
    #[serde(default)]
    pub program_choices: bool,
    #[serde(default)]
    pub explicit_flags: bool,
    /// Rex-style Auto Approve: automatically approves safe-once approval boxes after a brief grace window.
    #[serde(default)]
    pub auto_approve: bool,
    /// Rex-style Keep It Going: nudges the agent to continue working when its turn ends and screen stays quiet.
    #[serde(default)]
    pub keep_going: bool,
    /// Optional custom Keep It Going prompt (falls back to default continue nudge).
    #[serde(default)]
    pub keep_going_message: Option<String>,
    /// Who set `keep_going_message`, as the daemon recorded it from the connection that set
    /// it (whatever a manifest claims): said in the line before the nudge. None for the
    /// default words, and for words set before it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_going_by: Option<SetBy>,
    /// Keep It Going's wait: minutes of the agent's quiet, its turn over with work left,
    /// before it is nudged, 1 to [`crate::KEEP_GOING_MOST_MINUTES`]. An agent from before
    /// reads as [`crate::KEEP_GOING_AFTER_MINUTES`].
    #[serde(default = "default_keep_going_after")]
    pub keep_going_after_minutes: u32,
    /// How many times in a row at most Keep It Going nudges an agent that does no work for
    /// it, 1 to [`crate::KEEP_GOING_MOST_IN_A_ROW`]. An agent from before reads as
    /// [`crate::KEEP_GOING_IN_A_ROW`].
    #[serde(default = "default_keep_going_in_a_row")]
    pub keep_going_in_a_row: u32,
    /// Seconds Auto Approve counts down over a box before it answers it, 0 (at once) to
    /// [`crate::AUTO_APPROVE_MOST_SECS`]. An agent from before reads as
    /// [`crate::AUTO_APPROVE_AFTER_SECS`].
    #[serde(default = "default_auto_approve_after")]
    pub auto_approve_after_secs: u32,
    /// What Auto Approve answers a box its harness keeps standing after its own hook was
    /// answered allow ([`KeptPrompt`]). An agent from before reads as No.
    #[serde(default)]
    pub kept_prompt: KeptPrompt,
    /// Launch with full unrestricted harness permissions (no approval prompts):
    /// `claude`: `--dangerously-skip-permissions`, `codex`: `--dangerously-bypass-approvals-and-sandbox`,
    /// `agy`: `--dangerously-skip-permissions`, `pi`: `--approve`.
    #[serde(default)]
    pub full_permissions: bool,
}

fn default_true() -> bool {
    true
}

fn default_one() -> u32 {
    1
}

fn default_keep_going_after() -> u32 {
    crate::KEEP_GOING_AFTER_MINUTES
}

fn default_keep_going_in_a_row() -> u32 {
    crate::KEEP_GOING_IN_A_ROW
}

fn default_auto_approve_after() -> u32 {
    crate::AUTO_APPROVE_AFTER_SECS
}

/// What Auto Approve answers a box its harness keeps standing after its own hook was asked
/// and answered allow: Claude Code's own check of a command, which it keeps for a person
/// (Ben, 2026-12-08: "default to answer no, but make it an option in advanced to change to
/// answer yes or leave it to claude"). Told by what happened, never by a list of commands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeptPrompt {
    /// No, with a line saying whose answer it was: the agent is told why and goes on (a
    /// bare No ends its turn).
    #[default]
    No,
    /// Yes: the command runs. A person's alone to choose.
    Yes,
    /// Nothing: it stands for a person, as Claude Code keeps it.
    Leave,
}

impl KeptPrompt {
    /// As `oa` takes and says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Yes => "yes",
            Self::Leave => "leave",
        }
    }

    /// What a Claude Code fork answers with it, as `oa fork` says it (and the daemon's
    /// words where it answers a fork in words).
    pub fn fork_said(self) -> String {
        let does = match self {
            Self::No => "answers No",
            Self::Yes => "answers Yes",
            Self::Leave => "leaves it for a person",
        };
        format!("what Claude Code keeps for a person: Auto Approve {does} (a fork an agent makes starts with No; a person's keeps its source's)")
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "no" => Some(Self::No),
            "yes" => Some(Self::Yes),
            "leave" => Some(Self::Leave),
            _ => None,
        }
    }
}

impl Default for AgentPolicy {
    fn default() -> Self {
        Self {
            allow_token_pool: true,
            max_screens: 1,
            deny_tools: Vec::new(),
            deny_commands: Vec::new(),
            path_acl: PathAcl::default(),
            auto_allow: Vec::new(),
            slow_response: SlowResponsePolicy::KeepWaiting,
            sandbox: None,
            account_mcp: false,
            program_mode: false,
            trust_project: false,
            ask_person: false,
            keep_reviewer: false,
            program_choices: false,
            explicit_flags: false,
            auto_approve: false,
            keep_going: false,
            keep_going_message: None,
            keep_going_by: None,
            keep_going_after_minutes: crate::KEEP_GOING_AFTER_MINUTES,
            keep_going_in_a_row: crate::KEEP_GOING_IN_A_ROW,
            auto_approve_after_secs: crate::AUTO_APPROVE_AFTER_SECS,
            kept_prompt: KeptPrompt::No,
            full_permissions: false,
        }
    }
}

impl AgentPolicy {
    /// Policy defaults tuned for a specific CLI (e.g., Antigravity gets no Token Pool).
    pub fn for_cli(cli: CliKind) -> Self {
        let mut p = Self::default();
        if cli == CliKind::Antigravity {
            p.allow_token_pool = false;
        }
        p
    }
}

/// First-class lane metadata (worktree, branch, dev instance, folder).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneSpec {
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub dev_instance: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
}

/// Lifecycle hooks declared on an agent manifest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HooksSpec {
    #[serde(default)]
    pub on_idle: Option<String>,
    #[serde(default)]
    pub on_approval: Option<String>,
    #[serde(default)]
    pub on_error: Option<String>,
    #[serde(default)]
    pub on_exit: Option<String>,
}

/// Reusable kind template (CLI, model, effort, flags, sandbox, commit trailer, brief template).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindTemplate {
    pub name: String,
    #[serde(default)]
    pub cli: Option<CliKind>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<Effort>,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub commit_trailer: Option<String>,
    #[serde(default)]
    pub brief_template: Option<String>,
    #[serde(default)]
    pub policy: Option<AgentPolicy>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Full declarative specification for one agent node in a persistent tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentManifest {
    /// Stable address within the tree (e.g. `b-opus-22`). Never changes across resumes.
    pub handle: String,
    pub tree_id: String,
    #[serde(default)]
    pub parent_handle: Option<String>,
    /// Optional reference to a [`KindTemplate`] name in the tree manifest.
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub cli: CliKind,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<Effort>,
    pub cwd: String,
    /// Extra CLI flags (or full argv for `CliKind::Command`).
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Env variable names explicitly stripped before spawn.
    #[serde(default)]
    pub env_strip: Vec<String>,
    #[serde(default)]
    pub provider_account: Option<String>,
    #[serde(default)]
    pub lane: LaneSpec,
    #[serde(default)]
    pub policy: AgentPolicy,
    #[serde(default)]
    pub hooks: HooksSpec,
    #[serde(default)]
    pub brief_path: Option<String>,
    #[serde(default)]
    pub brief_text: Option<String>,
    /// Variables interpolated into `brief_template` (e.g. `{{branch}}`, `{{lane}}`).
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    /// For one-shot reviewers: save final transcript and auto-close after answer grace window.
    #[serde(default)]
    pub auto_close_on_done: bool,
    #[serde(default = "default_auto_close_grace")]
    pub auto_close_grace_secs: u64,
    #[serde(default)]
    pub screen_id: Option<String>,
    /// Relative cgroup v2 CPU weight (1..=10000, default 100).
    #[serde(default = "default_cpu_weight")]
    pub cpu_weight: u32,
    /// Optional cgroup v2 MemoryHigh ceiling in MiB.
    #[serde(default)]
    pub memory_high_mb: Option<u64>,
    #[serde(default)]
    pub owner_label: Option<String>,
    /// Recorded harness conversation ID (persisted across stops/resumes).
    #[serde(default)]
    pub conversation_id: Option<String>,
}

fn default_auto_close_grace() -> u64 {
    600
}

fn default_cpu_weight() -> u32 {
    100
}

impl AgentManifest {
    pub fn minimal(tree_id: impl Into<String>, handle: impl Into<String>, cli: CliKind, cwd: impl Into<String>) -> Self {
        Self {
            handle: handle.into(),
            tree_id: tree_id.into(),
            parent_handle: None,
            kind: None,
            role: None,
            tags: Vec::new(),
            cli,
            model: None,
            effort: None,
            cwd: cwd.into(),
            flags: Vec::new(),
            env: BTreeMap::new(),
            env_strip: Vec::new(),
            provider_account: None,
            lane: LaneSpec::default(),
            policy: AgentPolicy::for_cli(cli),
            hooks: HooksSpec::default(),
            brief_path: None,
            brief_text: None,
            vars: BTreeMap::new(),
            auto_close_on_done: false,
            auto_close_grace_secs: default_auto_close_grace(),
            screen_id: None,
            cpu_weight: default_cpu_weight(),
            memory_high_mb: None,
            owner_label: None,
            conversation_id: None,
        }
    }

    /// Apply a [`KindTemplate`] without overwriting fields explicitly set on this manifest.
    pub fn apply_template(&mut self, tpl: &KindTemplate) {
        if let Some(cli) = tpl.cli {
            self.cli = cli;
        }
        if self.model.is_none() {
            self.model = tpl.model.clone();
        }
        if self.effort.is_none() {
            self.effort = tpl.effort;
        }
        if self.flags.is_empty() && !tpl.flags.is_empty() {
            self.flags = tpl.flags.clone();
        }
        for (k, v) in &tpl.env {
            self.env.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for tag in &tpl.tags {
            if !self.tags.contains(tag) {
                self.tags.push(tag.clone());
            }
        }
        if let Some(ref p) = tpl.policy
            && self.policy == AgentPolicy::default()
        {
            self.policy = p.clone();
        }
        if self.brief_text.is_none()
            && self.brief_path.is_none()
            && let Some(ref raw) = tpl.brief_template
        {
            let mut rendered = raw.clone();
            rendered = rendered.replace("{{handle}}", &self.handle);
            rendered = rendered.replace("{{tree_id}}", &self.tree_id);
            rendered = rendered.replace("{{cwd}}", &self.cwd);
            if let Some(ref b) = self.lane.branch {
                rendered = rendered.replace("{{branch}}", b);
            }
            if let Some(ref wt) = self.lane.worktree {
                rendered = rendered.replace("{{worktree}}", wt);
            }
            if let Some(ref trailer) = tpl.commit_trailer {
                rendered = rendered.replace("{{commit_trailer}}", trailer);
            }
            for (k, v) in &self.vars {
                rendered = rendered.replace(&format!("{{{{{k}}}}}"), v);
            }
            self.brief_text = Some(rendered);
        }
    }
}

/// Declarative project-owned tree manifest (exportable/importable as TOML or JSON).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeManifest {
    pub tree_id: String,
    pub name: String,
    pub root_cwd: String,
    #[serde(default)]
    pub owner_role_handle: Option<String>,
    #[serde(default = "default_stagger")]
    pub default_stagger_ms: u64,
    /// Per-provider start stagger overrides in ms (e.g. `"google" => 1500`).
    #[serde(default)]
    pub provider_stagger_ms: BTreeMap<String, u64>,
    /// Retention days for archived transcripts and event payloads (0 = unlimited).
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
    /// Whether `oa read` and event payloads redact PII/secrets by default.
    #[serde(default = "default_true")]
    pub redaction_enabled: bool,
    #[serde(default)]
    pub templates: Vec<KindTemplate>,
    #[serde(default)]
    pub agents: Vec<AgentManifest>,
}

fn default_stagger() -> u64 {
    500
}

fn default_retention_days() -> u32 {
    30
}

/// Durable harness conversation lineage & fork status for an agent node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLineage {
    /// Model and effort last seen in this run's Codex footer. A menu can hide it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_footer: Option<Box<(String, String)>>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// The harness that owns the active resume ID. An older record was for its entry's CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_cli: Option<CliKind>,
    #[serde(default)]
    pub cli_session_id: Option<String>,
    #[serde(default)]
    pub transcript_path: Option<String>,
    /// The turns the daemon has seen end in `conversation_id` since it was recorded (by
    /// the watch, at each turn's end): its record is never read to count them.
    #[serde(default)]
    pub step_count: u64,
    /// The harness's own word names the conversation its start asked for (ARMADA-HOST-20):
    /// Claude Code's `SessionStart` from its own process; the conversation Codex's or
    /// Antigravity's run holds open at its first turn's end; for a harness that says
    /// nothing of it (Pi, Claude Code without the daemon's hooks), its record written by
    /// its first turn. False at every start until then.
    #[serde(default)]
    pub resume_verified: bool,
    /// If this session forked from another, the original session ID.
    #[serde(default)]
    pub fork_of_session_id: Option<String>,
    /// True when the active pane or process is a forked conversation.
    #[serde(default)]
    pub is_fork: bool,
    /// True when mutating tree writes are refused by `olo-armadad` until explicitly adopted.
    #[serde(default)]
    pub read_only_fork: bool,
    /// True when the original session moved headless (no attached PTY, e.g. Claude `/fork`).
    #[serde(default)]
    pub headless: bool,
    /// Previous session IDs held by this same logical agent across session-ID transitions.
    #[serde(default)]
    pub prior_session_ids: Vec<String>,
    #[serde(default)]
    pub last_verified_at: Option<i64>,
    /// A terminal a person opened (set by the daemon when a person, never an agent, makes
    /// it): its programs may be given the SSH keys of whoever types in it.
    #[serde(default)]
    pub opened_by_person: bool,
    /// `conversation_id` is one the daemon gave the harness as it started (Claude Code's
    /// `--session-id`) and nothing has shown yet that it began: no transcript of it, no
    /// word from its hooks. A start that ended at its first question (a folder to trust,
    /// a sign-in) leaves it so, and the next start begins afresh instead of resuming a
    /// conversation that never was (2026-12-07: it was resumed, and failed as a mismatch).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fresh_unconfirmed: bool,
    /// What its present run started with (none from an older daemon, or never started).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_with: Option<StartedWith>,
    /// Codex: its conversation was begun by the daemon with its rules as a setting (`-c
    /// developer_instructions=…`, which also runs Codex without its shared background
    /// server, "embedded"), and this is the SHA-256 of that setting as passed. A resume then
    /// carries the setting again, which keeps it embedded (Codex reads its first context
    /// from its record, and gives a resumed conversation no new instructions). None: begun
    /// otherwise (before ARMADA-HOST-15 C, on the shared server; or by a person): a resume
    /// carries no such setting, and its rules go with its first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub begun_with_rules: Option<String>,
    /// The conversations it was in before `conversation_id`, oldest first, at most
    /// [`LeftConversation::KEPT`]: each, when it left it and how (a `/clear`, a `/resume` of
    /// another, a person's choice). Its next start resumes `conversation_id`; a person may
    /// choose one of these instead (`oa session use`). ARMADA-HOST-20.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<LeftConversation>,
    /// Its harness said it is in another conversation, and that couldn't be proven its own:
    /// the record is kept as it was, and a start is refused until a person chooses
    /// (`oa session use`), never resumed by a guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsure: Option<ConversationUnsure>,
    /// When the record took `conversation_id` (a follow, a person's choice, an import): what
    /// its harness's record says was begun from it before then was seen, or chosen over.
    /// None: recorded by an older build, or by a start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_since_ms: Option<i64>,
}

impl SessionLineage {
    /// `to` is its conversation now (its transcript `transcript`), the one before kept in
    /// [`Self::left`] (and in `prior_session_ids`, where replies to it are still found), as
    /// left by `via` at `at_ms`. Nothing where `to` is the one it is in. What is counted of
    /// the conversation (its turns) begins again, and whether its resume was proven is
    /// for the new one to be proven again.
    pub fn moved_to(&mut self, to: &str, transcript: Option<String>, via: ConversationChange, at_ms: i64, cli: CliKind) -> bool {
        if self.conversation_id.as_deref() == Some(to) && self.conversation_cli.is_none_or(|owner| owner == cli) {
            self.conversation_cli = Some(cli);
            return false;
        }
        self.begin_afresh(via, at_ms, cli);
        self.left.retain(|l| l.id != to || l.cli.is_some_and(|owner| owner != cli));
        self.prior_session_ids.retain(|p| p != to);
        self.conversation_id = Some(to.to_owned());
        self.conversation_cli = Some(cli);
        self.cli_session_id = Some(to.to_owned());
        self.transcript_path = transcript;
        true
    }

    /// No conversation now: its next start begins afresh, the one it was in kept as
    /// [`Self::moved_to`] keeps it.
    pub fn begin_afresh(&mut self, via: ConversationChange, at_ms: i64, cli: CliKind) {
        let owner = self.conversation_cli.take().unwrap_or(cli);
        if let Some(from) = self.conversation_id.take() {
            self.left.retain(|l| l.id != from || l.cli.is_some_and(|other| other != owner));
            self.left.push(LeftConversation { id: from.clone(), via, at_ms, cli: Some(owner), transcript_path: self.transcript_path.take(), plain_copy: None });
            if self.left.len() > LeftConversation::KEPT {
                self.left.remove(0);
            }
            self.prior_session_ids.retain(|p| *p != from);
            self.prior_session_ids.push(from);
            if self.prior_session_ids.len() > LeftConversation::KEPT {
                self.prior_session_ids.remove(0);
            }
        }
        self.cli_session_id = None;
        self.transcript_path = None;
        self.step_count = 0;
        self.resume_verified = false;
        self.fresh_unconfirmed = false;
    }
}

/// A conversation an agent was in and left ([`SessionLineage::left`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftConversation {
    pub id: String,
    /// How it was left: what began the one after it.
    pub via: ConversationChange,
    pub at_ms: i64,
    /// None in records made before an agent could change harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<CliKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_copy: Option<String>,
}

impl LeftConversation {
    /// How many are kept.
    pub const KEPT: usize = 16;
}

/// What moved an agent's record from one conversation to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationChange {
    /// Its harness began anew within the run: Claude Code's `/clear`.
    Clear,
    /// Its harness resumed another of its folder's conversations within the run (Claude
    /// Code's `/resume`), or came back in another than the one its start asked for.
    Resume,
    /// Its harness went on in a copy of the conversation under a new id (a fork or branch
    /// of its own).
    Fork,
    /// Its harness began anew, by its own word for it (Codex's `/new`, Antigravity's).
    New,
    /// A person chose it (`oa session use`).
    Person,
    /// A person imported it (`oa session import`).
    Import,
    /// A person changed the agent's harness and started a fresh conversation.
    Harness,
    /// A later daemon's word this one doesn't know.
    #[serde(other)]
    Other,
}

impl ConversationChange {
    /// In words, as "left by …" says it.
    pub fn said(self) -> &'static str {
        match self {
            ConversationChange::Clear => "/clear",
            ConversationChange::Resume => "a resume of another",
            ConversationChange::Fork => "a fork",
            ConversationChange::New => "a new conversation of its harness's",
            ConversationChange::Person => "a person's choice",
            ConversationChange::Import => "an import",
            ConversationChange::Harness => "a change of harness",
            ConversationChange::Other => "a change",
        }
    }
}

/// That an agent's harness said it is in another conversation than its record, unproven
/// ([`SessionLineage::unsure`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationUnsure {
    /// The conversation it named, where it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<String>,
    pub at_ms: i64,
    /// Why it couldn't be taken, in words.
    pub why: String,
    /// A tree's start has passed over it, and said so: said once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub passed_over: bool,
}

/// One of an agent's conversations, as `oa session list` and the app's Advanced… show it:
/// the one it resumes, those it left, and those begun from either.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<CliKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_copy: Option<String>,
    /// The one its next start resumes.
    #[serde(default)]
    pub current: bool,
    /// How it was left, where it was (one of [`SessionLineage::left`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_by: Option<ConversationChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_at_ms: Option<i64>,
    /// The conversation it was begun from, and how, by its harness's own record (Claude
    /// Code's `derived-from`: `clear`, `subprocess`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_via: Option<String>,
    /// The first words a person typed in it, one line, cut short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_words: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_written_ms: Option<i64>,
    #[serde(default)]
    pub bytes: u64,
    /// Its harness's record of it is there.
    #[serde(default)]
    pub there: bool,
    /// The one its harness said it is in, where that couldn't be proven its own (a `/branch`
    /// of Claude Code's, whose report is a fork's, which may leave the agent where it was),
    /// for a person to choose.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reported: bool,
}
