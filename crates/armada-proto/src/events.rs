//! Durable event log, message envelopes, delivery receipts, jobs, slots,
//! status board, and multi-user identity/profile types.

use serde::{Deserialize, Serialize};

/// Distinction between cryptographic per-user key proof and self-declared handle
/// over a shared team SSH key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthLevel {
    /// Authenticated with a dedicated per-user SSH key registered on the host.
    VerifiedKey { fingerprint: String },
    /// Authenticated with a shared team SSH key; handle/email are self-declared.
    ClaimedHandle { handle: String, email: String },
    /// Local Unix socket connection from a local OS user/agent.
    LocalPeer { uid: u32 },
}

/// How the host knew a person a record names, as the request they made said it ([`AuthLevel`]),
/// with nothing of what it knew them by (a key's fingerprint, an address, a uid): kept with
/// what they did, and shown with their name wherever it is named.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownBy {
    /// Their own SSH key, registered on the host.
    OwnKey,
    /// An SSH key several share: the name is their own word.
    SharedKey,
    /// The host's own computer, its account's: the name is their own word (their app's).
    ThisComputer,
    /// A way this build doesn't know, from a newer daemon.
    #[serde(other)]
    Unknown,
}

impl From<&AuthLevel> for KnownBy {
    fn from(level: &AuthLevel) -> Self {
        match level {
            AuthLevel::VerifiedKey { .. } => Self::OwnKey,
            AuthLevel::ClaimedHandle { .. } => Self::SharedKey,
            AuthLevel::LocalPeer { .. } => Self::ThisComputer,
        }
    }
}

impl AuthLevel {
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::VerifiedKey { .. } | Self::LocalPeer { .. })
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::VerifiedKey { .. } => "verified key",
            Self::ClaimedHandle { .. } => "claimed (shared key)",
            Self::LocalPeer { .. } => "local",
        }
    }
}

/// Connected human operator identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserIdentity {
    pub handle: String,
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    pub auth_level: AuthLevel,
}

impl UserIdentity {
    /// The person as a record or an agent has them: who (handle, display name) and how the
    /// host knows them (the level's kind: their own key, a shared key, this computer), never
    /// how to reach them or prove them (their email, their key's fingerprint): the host's
    /// audit log keeps those, and a person's own profile their email.
    pub fn as_told(&self) -> UserIdentity {
        let auth_level = match &self.auth_level {
            AuthLevel::VerifiedKey { .. } => AuthLevel::VerifiedKey { fingerprint: String::new() },
            AuthLevel::ClaimedHandle { handle, .. } => AuthLevel::ClaimedHandle { handle: handle.clone(), email: String::new() },
            AuthLevel::LocalPeer { uid } => AuthLevel::LocalPeer { uid: *uid },
        };
        UserIdentity { handle: self.handle.clone(), email: String::new(), display_name: self.display_name.clone(), auth_level }
    }
}

impl MessageEnvelope {
    /// The envelope with its person [`UserIdentity::as_told`]; an agent's as it is.
    pub fn as_told(&self) -> MessageEnvelope {
        match self {
            MessageEnvelope::Human { user, place } => MessageEnvelope::Human { user: user.as_told(), place: place.clone() },
            other => other.clone(),
        }
    }
}

/// Each person in `value` (an event's payload: an envelope, or an identity of its own)
/// [`UserIdentity::as_told`]: an object with a `handle` and an `auth_level` loses its
/// `email`, and its level its `fingerprint` and `email`. A record an older daemon wrote
/// kept them whole.
pub fn people_as_told(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("handle").is_some_and(serde_json::Value::is_string) && map.get("auth_level").is_some_and(serde_json::Value::is_object) {
                if let Some(email) = map.get_mut("email") {
                    *email = serde_json::Value::String(String::new());
                }
                if let Some(serde_json::Value::Object(level)) = map.get_mut("auth_level") {
                    for key in ["fingerprint", "email"] {
                        if let Some(said) = level.get_mut(key) {
                            *said = serde_json::Value::String(String::new());
                        }
                    }
                }
            }
            map.values_mut().for_each(people_as_told);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(people_as_told),
        _ => {}
    }
}

/// Three strictly separated, daemon-verified message envelopes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "envelope", rename_all = "snake_case")]
pub enum MessageEnvelope {
    /// Direct input from a human operator: who (the connection's own identity, whatever
    /// a client claims) and, where the daemon was told, where they sent it from ("Olo
    /// Agent Armada's Agent tab"). The agent is told both ([`MessageEnvelope::Human`]'s
    /// line: "[Message from ben, sent from …]").
    Human {
        user: UserIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
    },
    /// Verified peer-to-peer message addressed by durable agent identity.
    Peer {
        sender_agent: String,
        sender_tree: String,
        sender_session_id: String,
        msg_id: String,
        #[serde(default)]
        reply_to: Option<String>,
    },
    /// Human words relayed via another agent (e.g. from a fork): visually distinct
    /// and NEVER accepted as direct human approval for destructive actions.
    Relayed { original_person: String, via_agent: String, via_session_id: String },
}

/// The daemon's line before a person's message: "[Message from ben, sent from …]".
pub const OPENS_PERSON: &str = "[Message from ";
/// Before an agent's: "[Peer message from TREE/HANDLE id=…]".
pub const OPENS_PEER: &str = "[Peer message from ";
/// Before a person's words an agent passes on: "[Relayed from person … via agent …]".
pub const OPENS_RELAYED: &str = "[Relayed from person ";
/// Before what an older daemon gave again after a compaction (still quoted in a body: an
/// agent may have read it from one).
pub const OPENS_COMPACTION: &str = "[Pinned ruling ";
/// Before a reminder given again: "[Reminder from ben, given again after compaction]".
pub const OPENS_REMINDER: &str = "[Reminder from ";
/// The words Keep It Going nudges with where none are set: Olo's one default, Rex's own
/// (`olo_protocol::REX_KEEP_GOING_SAYS`, which this crate doesn't link: it would bring
/// app_server's protocol and its theme into the static daemon; a test holds them equal).
pub const KEEP_GOING_DEFAULT: &str = "If you have any remaining work please continue, otherwise stand by for further instructions.";
/// What a daemon from before 2026-12-08 nudges with where none are set: shown as the
/// words field's hint where the host's is one of those.
pub const KEEP_GOING_SAID_BEFORE: &str = "Please keep going — continue working through the remaining tasks.";
/// Before Keep It Going's nudge: "[Keep It Going, in ben's words]", "[Keep It Going]".
pub const OPENS_KEEP_GOING: &str = "[Keep It Going";
/// Keep It Going's wait as it comes: minutes of an agent's quiet, its turn over with work
/// left, before it is nudged (Ben, 2026-12-08: "the default should be 2 minutes up to 3
/// times"). A daemon from before waited 20 seconds.
pub const KEEP_GOING_AFTER_MINUTES: u32 = 2;
/// The longest Keep It Going's wait may be: Rex's (`olo_protocol::REX_KEEP_GOING_MOST_MINUTES`).
pub const KEEP_GOING_MOST_MINUTES: u32 = 240;
/// How many times in a row Keep It Going nudges an agent that does no work for it, as it
/// comes. A daemon from before had no limit.
pub const KEEP_GOING_IN_A_ROW: u32 = 3;
/// The most times in a row a setting may ask for.
pub const KEEP_GOING_MOST_IN_A_ROW: u32 = 100;
/// How long Auto Approve counts down over a box before it answers it, as it comes (Ben,
/// 2026-12-08: "a delay with a countdown thing like in rex terminal … default to 10s"). A
/// daemon from before answered 2.5 seconds after it saw a box, with no countdown.
pub const AUTO_APPROVE_AFTER_SECS: u32 = 10;
/// The longest Auto Approve's countdown may be. Claude Code's own limit for the hook that
/// holds its answer meanwhile is longer (`hooks.rs`).
pub const AUTO_APPROVE_MOST_SECS: u32 = 120;
/// Before an agent's rules, where its harness had no way to be given them as it started:
/// "[Rules from Olo Agent Armada, …]".
pub const OPENS_RULES: &str = "[Rules from Olo Agent Armada";

/// Before the daemon's own words to a model: its session's words ("[Olo Agent Armada] You
/// are the agent …"), the fixed line, a long message's file ("[Olo Agent Armada: this
/// message is …").
pub const OPENS_ARMADA: &str = "[Olo Agent Armada";
/// Before what a person typed in an agent's terminal, as its prompt hook tells it: "[Typed
/// in your terminal by ben, through Olo Agent Armada]".
pub const OPENS_TYPED: &str = "[Typed in your terminal";
/// Before what a wake gives a model at its prompt: "[Messages for you, through Olo Agent
/// Armada]" (Claude Code's `rewakeMessage`).
pub const OPENS_WAKE: &str = "[Messages for you";

/// How every line the daemon writes before what it gives an agent begins. A line that
/// begins with one of them (after white space) is the daemon's, wherever it stands, and
/// nothing else begins a line that way: each line of a body that does is quoted
/// ([`quote_daemon_lines`]). Each place that writes such a line takes its opening from
/// here.
pub const DAEMON_LINE_OPENINGS: &[&str] = &[OPENS_PERSON, OPENS_PEER, OPENS_RELAYED, OPENS_COMPACTION, OPENS_REMINDER, OPENS_KEEP_GOING, OPENS_ARMADA, OPENS_TYPED, OPENS_WAKE, OPENS_RULES];

/// What can end a line in what an agent is given, as a terminal or a reader takes it.
fn ends_line(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Whether `line` begins (after white space and what can't be seen) with one of the
/// daemon's openings, in any case.
fn opens_like_the_daemon(line: &str) -> bool {
    let line = line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2064}' | '\u{feff}'));
    DAEMON_LINE_OPENINGS.iter().any(|open| line.get(..open.len()).is_some_and(|start| start.eq_ignore_ascii_case(open)))
}

/// A body as an agent is given it: each of its lines that begins as one of the daemon's
/// own does ([`DAEMON_LINE_OPENINGS`]) quoted ("> [Message from …"), so that the daemon's
/// line, before it, is the only one that does. (An agent's `oa tell` to another could
/// carry "[Message from ben, sent from …]" as a line of its text, and the agent read a
/// person's order in the middle of a peer's message; a person's text pasted from a pin, a
/// file or a page, the same.)
pub fn quote_daemon_lines(body: &str) -> std::borrow::Cow<'_, str> {
    if !body.split(ends_line).any(opens_like_the_daemon) {
        return std::borrow::Cow::Borrowed(body);
    }
    let mut quoted = String::with_capacity(body.len() + 8);
    for line in body.split_inclusive(ends_line) {
        if opens_like_the_daemon(line) {
            quoted.push_str("> ");
        }
        quoted.push_str(line);
    }
    std::borrow::Cow::Owned(quoted)
}

/// Whether a person's message is a harness's own command, given as typed with no line
/// before it: one line that begins with "/" ("/compact", "/model sonnet"). A harness
/// takes "/" as a command only as the first thing in its input; two lines, or one that
/// begins otherwise, is a message as ever. (For a person's message to a harness alone:
/// an agent's "/…" comes under its own line, and a plain program is given words alone.)
pub fn is_own_command(text: &str) -> bool {
    let text = text.trim_end_matches(ends_line);
    text.starts_with('/') && text.len() > 1 && !text.contains(ends_line)
}

/// Who a message or a reminder is from, as the daemon's lines and the app say it: a
/// person's handle; an agent's "TREE/HANDLE"; "PERSON via AGENT" for a person's words an
/// agent passed on. Each value one line, without brackets ([`said_in_line`]).
pub fn said_by(envelope: &MessageEnvelope) -> String {
    let said = |value: &str| said_in_line(value, 80).unwrap_or_else(|| "?".to_owned());
    match envelope {
        MessageEnvelope::Human { user, .. } => said(&user.handle),
        MessageEnvelope::Peer { sender_agent, sender_tree, .. } => format!("{}/{}", said(sender_tree), said(sender_agent)),
        MessageEnvelope::Relayed { original_person, via_agent, .. } => format!("{} via {}", said(original_person), said(via_agent)),
    }
}

/// A value as it is said in a daemon's line (who, through whom, from where): one line, no
/// bracket to end the line early or open another, at most `most` characters, white space
/// made one space; none if nothing is left. (An agent's `--relayed-from` with a line end
/// in it began a line the daemon seemed to have written.)
pub fn said_in_line(value: &str, most: usize) -> Option<String> {
    let said: String = value
        .chars()
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            c if c.is_control() || ends_line(c) => ' ',
            c => c,
        })
        .take(most)
        .collect();
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    (!said.is_empty()).then_some(said)
}

/// Item stored in an agent's durable inbox; `pinned` items auto-re-inject after compaction.
/// The inbox is one queue: every road a message can take to its agent takes from its head,
/// all that is kept, in the order sent (ARMADA-HOST-1 D).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: String,
    pub tree_id: String,
    pub agent_handle: String,
    pub pinned: bool,
    pub body: String,
    pub envelope: MessageEnvelope,
    pub created_at: i64,
    #[serde(default)]
    pub delivered_at: Option<i64>,
    #[serde(default)]
    pub consumed_at: Option<i64>,
    /// A reminder's: when it was last given again (at a compaction, or Give Now); none
    /// from an older daemon, or never given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_given_at: Option<i64>,
    /// A reminder's: when its words were last changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<i64>,
    /// What it is: a message, a reminder, Keep It Going's nudge.
    #[serde(default)]
    pub kind: InboxKind,
    /// The road it was given by, once given ([`DeliveryRoad`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<DeliveryRoad>,
    /// Why a hook passed over this entry while queued, retained after delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_because: Option<KeptBecause>,
    /// A reminder given again (`InboxKind::Reminder`): the reminder it is (a kept,
    /// pinned item's id), whose `last_given_at` is set when it is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reminder_of: Option<String>,
    /// A reminder given again: after a compaction (else now, by Give Now).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_compaction: bool,
    /// Keep It Going's nudge (`InboxKind::KeepGoing`): whose words it is in, as recorded
    /// (`AgentPolicy::keep_going_by`); none for the default's words, or words whose
    /// sender wasn't recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words_by: Option<crate::SetBy>,
    /// A person's files sent with the words, in the agent's own folder: named under them
    /// by a line of the daemon's own, on every road.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<EntryFile>,
    /// A person's message: what was selected where they sent it from, as the daemon said it
    /// when it was sent ([`crate::SentAbout`]), a line of its own under who sent it, on
    /// every road. None where nothing was, or from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

/// A file sent with a message: where it is, and how big; with a press of a pin of more than
/// one `attach` block, the id of the block it was attached to (the daemon's line names it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryFile {
    pub path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
}

/// What an inbox entry is. Each kind is handed over with its own line first, saying whose
/// it is and what it is, so a reminder is never its harness's own command (`/clear`): only
/// a person's message of one line beginning `/` is given as one, typed as it is (the lead's
/// ruling C on ARMADA-HOST-4 B). Every kind takes its place in the one queue, in the order
/// put in, and goes by the same roads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxKind {
    /// A message sent by a person or an agent (`oa send`, `oa tell`, the bar).
    #[default]
    Message,
    /// The handover from the person or project lead who changed the harness.
    HarnessHandover,
    /// A reminder: a standing instruction set by those who direct the agent.
    Reminder,
    /// Keep It Going's nudge to go on.
    KeepGoing,
    /// A job the agent asked for has ended (`oa job run`, unless `--quiet`): the daemon's own
    /// words, how it ended, its last lines and its log.
    JobEnded,
    /// A pin's source of the agent's has begun to fail (`oa pin source`): the daemon's own
    /// words, why, its command and how to take it off. Once a streak of failures. (A build
    /// before it keeps one as a kind it doesn't know: never handed over, and its agent's
    /// later entries wait behind it until a build that knows it.)
    PinSourceFailed,
    /// Items of the agent's on the Status Board (those naming it their owner) taken off it by
    /// someone else, a person's Dismiss or another agent's `oa board rm`: the daemon's own
    /// words, each item's section and words and who removed it, the first five named and the
    /// rest counted, several at once in one entry. (A build before it reads it as
    /// [`Self::Unknown`] and keeps it: never handed over, and its agent's later entries wait
    /// behind it until a build that knows it.)
    BoardDismissed,
    /// A job the agent asked for, on a terminal, may be waiting there for an answer
    /// (`JobRecord::asking`): the daemon's own words, how to answer it or cancel it. Once a
    /// quiet spell. (A build before it keeps one as a kind it doesn't know, as above.)
    JobAsking,
    /// Presses on the agent's pins it was given and has neither answered nor acted on by
    /// its turn's end (`PinPress::reminded`): the daemon's own words, each pin and button,
    /// and how to answer. Once a press. (A build before it keeps one as a kind it doesn't
    /// know, as above.)
    PressUnanswered,
    /// A child agent's kept messages have waited past the daemon's delivery-try threshold on
    /// a screen the reader doesn't know: the daemon's own words to its lead, with who, what
    /// is kept, the redacted last lines of its screen, and how to inspect or dismiss it.
    /// (A build before it keeps one as a kind it doesn't know, as above.)
    AgentScreenStalled,
    /// A Codex agent asked a question while working. Its lead gets
    /// the question and the ID to use with oa answer.
    AgentQuestion,
    /// The daemon reports a grant, a change of its deadline or its end.
    Elevation,
    /// A kind this build doesn't know, from a newer daemon.
    #[serde(other)]
    Unknown,
}

/// The road a message took to its agent (ARMADA-HOST-1 D): each a harness's own, but
/// `typed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryRoad {
    /// At a tool's end in a turn under way: Claude Code's `PostToolUse` hook's context.
    ToolEnd,
    /// At its turn's end, which then goes on with it: Claude Code's `Stop` hook's context.
    TurnEnd,
    /// Idle at its prompt, woken with it: Claude Code's waiting hook (`asyncRewake`).
    IdleWake,
    /// Typed into its terminal's empty field (Claude Code: a fixed line whose prompt hook
    /// gives the message as its context; any other harness: the message itself).
    Typed,
    /// As its next turn began after a compaction: Codex's `SessionStart` hook's context,
    /// its reminders given again (ARMADA-HOST-21).
    TurnStart,
    /// A road this build doesn't know, from a newer daemon.
    #[serde(other)]
    Unknown,
}

impl DeliveryRoad {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryRoad::ToolEnd => "tool_end",
            DeliveryRoad::TurnEnd => "turn_end",
            DeliveryRoad::IdleWake => "idle_wake",
            DeliveryRoad::Typed => "typed",
            DeliveryRoad::TurnStart => "turn_start",
            DeliveryRoad::Unknown => "unknown",
        }
    }

    /// The road in a person's words, after "given,": "at a tool's end", "waking it at its
    /// prompt" (the receipt `oa send` prints, the `message_given` event's summary).
    pub fn said(self) -> &'static str {
        match self {
            DeliveryRoad::ToolEnd => "at a tool's end",
            DeliveryRoad::TurnEnd => "at its turn's end",
            DeliveryRoad::IdleWake => "waking it at its prompt",
            DeliveryRoad::Typed => "typed at its prompt",
            DeliveryRoad::TurnStart => "as its next turn began",
            DeliveryRoad::Unknown => "by a road this build doesn't know",
        }
    }
}

/// Why a message is kept rather than given now (`stored_in_inbox`; beside `held_waiting_approval`
/// where what stands is a person's own screen, `persons_dialog`): what it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeptBecause {
    /// Its harness's own prompt isn't on its screen yet (starting, a menu, a frame half
    /// drawn).
    NoPrompt,
    /// Codex is showing its faster-model picker or rate-limit menu.
    CodexWaitMenu,
    /// A dialog that is a person's to answer stands on its terminal.
    PersonsDialog,
    /// A person's words are in its input field: nothing is typed over them.
    PersonsDraft,
    /// A person typed in its terminal in the last two seconds.
    PersonTyping,
    /// A message typed into its field wasn't taken: its field was cleared, as found.
    NotTaken,
    /// Its harness's prompt hook said nothing of the fixed line typed for it: no second
    /// is typed till a hook of its answers again.
    HookSilent,
    /// A tool finished in a Claude Code subagent. The message waits for its own agent.
    SubagentHook,
    /// Messages sent before it are still kept: it waits behind them.
    BehindKept,
    /// It isn't running: given when it next starts.
    NotRunning,
    /// This entry waits for the agent to work again or its quota to reset.
    OutOfQuota,
    /// The first entry kept for it is too long for its harness's hooks to carry, and its
    /// whole text couldn't be put in its own folder for it to read: it, and what was sent
    /// after it, wait until it can (a `daemon_notice` says why, once a run).
    TextNotKept,
    /// The first entry kept for it is of a kind this build doesn't know (put there by a
    /// newer daemon): it, and what was sent after it, wait for a daemon that knows it.
    UnknownKind,
    /// A reason this build doesn't know, from a newer daemon.
    #[serde(other)]
    Unknown,
}

impl KeptBecause {
    /// In words, for a sender and a person: "a person's words are in its input field".
    pub fn said(self) -> &'static str {
        match self {
            KeptBecause::NoPrompt => "its harness's prompt isn't on its screen yet",
            KeptBecause::CodexWaitMenu => "Codex’s model menu is open",
            KeptBecause::PersonsDialog => "a dialog that is a person's to answer stands on its terminal",
            KeptBecause::PersonsDraft => "a person's words are in its input field; nothing is typed over them",
            KeptBecause::PersonTyping => "a person is typing in its terminal",
            KeptBecause::NotTaken => "what was typed into its field wasn't taken; its field was left as found",
            KeptBecause::HookSilent => "its harness's prompt hook didn't answer",
            KeptBecause::SubagentHook => "a subagent's tool ended outside the agent's conversation",
            KeptBecause::BehindKept => "messages sent before it are still kept",
            KeptBecause::NotRunning => "it isn't running",
            KeptBecause::OutOfQuota => {
                "it is out of quota: this waits until it works again or its limit resets. A person, the project lead or an agent above it can still send a message at an empty prompt."
            }
            KeptBecause::TextNotKept => "the first message kept for it couldn't have its whole text put in its folder; it and those after it wait until it can",
            KeptBecause::UnknownKind => "the first entry kept for it is of a kind this build doesn't know; it and those after it wait",
            KeptBecause::Unknown => "kept",
        }
    }
}

/// Per-agent delivery status returned by `oa send` / `oa tell`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DeliveryStatus {
    Delivered,
    QueuedForStep,
    QueuedForTurn,
    HeldWaitingApproval,
    NotSubmitted { reason: String },
    StoredInInbox,
    TargetMoved { new_location: String },
    Failed { reason: String },
}

/// Structured receipt for one recipient of a single or tagged group send. What it says
/// is true when said: `delivered` is given now, by the road `via` names; `queued_for_step`
/// is kept for the next tool's end or turn's end of a turn under way, by its harness's own
/// hooks; `stored_in_inbox` is kept, `kept_because` saying why, and given in the order
/// sent once that has passed (never to be sent again: it will arrive). `not_submitted`
/// is never said by a daemon of D or later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendReceipt {
    pub handle: String,
    pub status: DeliveryStatus,
    pub msg_id: String,
    /// Given as typed, as the harness's own command, with no line before it: a person's
    /// one line beginning with "/" ([`is_own_command`]). An older daemon says nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_command: bool,
    /// The road it was given by, where `delivered`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<DeliveryRoad>,
    /// Why it is kept, where `stored_in_inbox`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_because: Option<KeptBecause>,
}

impl SendReceipt {
    /// A receipt of `status`, not a command, with no road and no reason.
    pub fn new(handle: impl Into<String>, status: DeliveryStatus, msg_id: impl Into<String>) -> Self {
        SendReceipt { handle: handle.into(), status, msg_id: msg_id.into(), as_command: false, via: None, kept_because: None }
    }
}

/// Discriminator for entries in the durable ordered event log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    AgentStarted,
    StateChanged,
    ApprovalNeeded,
    ApprovalReraised,
    ApprovalResolved,
    QuestionNeeded,
    Compacted,
    AgentIdle,
    AgentDone,
    AgentExited,
    DrainRequested,
    DrainAcked,
    ForkDetected,
    PeerMessage,
    RelayedMessage,
    MessageConsumed,
    JobStarted,
    JobFinished,
    /// A running job may be waiting at its terminal for an answer (`JobRecord::asking`;
    /// `payload`: the job), or writes again (`asking` false). Its asker is told once a spell.
    JobAsking,
    /// Someone typed at a job's terminal (`payload`: `job_id`, `by`, how many `bytes` and
    /// `keys`): never what.
    JobInput,
    /// Ended jobs archived, or put back ([`crate::Request::JobArchive`]): one event a project
    /// a request (`payload`: `job_ids`, `archived`, `by`). The project's lists of jobs are
    /// read again on it. Nobody's news.
    JobArchived,
    SlotAcquired,
    SlotReleased,
    /// A slot's size set by anyone (`oa slot set`): told in every tree, a slot being the
    /// host's. (`payload`: `slot`, `from` (none for a slot made by it), `to`, `held`, `by`:
    /// `agent`, `terminal` or `person`, and `handle` in the setter's own tree alone, never
    /// a person's.) A tree's own slot (`oa slot set … --tree`) is told in that tree alone,
    /// `tree: true` in its payload, `to` 0 where it was taken away.
    SlotSet,
    BoardUpdated,
    ResumeMismatch,
    Escalation,
    HeldMessageStale,
    DaemonNotice,
    /// An agent sent the people of its tree a file (`oa file send`).
    FileSent,
    /// A pin made (`oa pin set` of a new name).
    PinAdded,
    /// A pin changed: its view, title, data or pictures. At most one a pin a minute, the
    /// first at once, each saying in its payload how many changes it stands for (`count`).
    PinChanged,
    /// A pin removed.
    PinRemoved,
    /// A pin's source set by its owner (`oa pin source … -- COMMAND`): the command, its
    /// folder and how often, in its payload, so that what runs as the account is always
    /// read where people look.
    PinSourceSet,
    /// A pin's source taken off (`oa pin source … --off`), or the pin given to another owner,
    /// whose command it isn't (`from`, `to` in its payload).
    PinSourceOff,
    /// A pin asks for the person (`oa pin set … --attention "why"`): asked of them, an item
    /// of Activity's Wants You until they press one of its buttons, say Got It, or its
    /// owner takes the ask back. (`payload`: `name`, `title`, `why`, `ask_id`.)
    PinAsked,
    /// An entry put under the Status Board's Decisions for Owner: asked of the person.
    DecisionAsked,
    /// A kept message given to its agent: by which road, and its first words (one quiet
    /// line where a person looking at that agent sees its notices; nothing in its terminal).
    MessageGiven,
    /// Keep It Going nudged an agent as many times in a row as it may, and the agent did no
    /// work for them: it says nothing more until the agent works or is told something.
    /// Once a rest. (`payload`: `said`, `after_minutes`.)
    KeepGoingRested,
    /// Auto mode's check refused an agent a call (Claude Code's `PermissionDenied`): the
    /// first of its turn; the rest join its record ([`crate::AutoModeRefused`]).
    AutoModeRefused,
    /// An agent's sockets were removed (or something else put at their paths) and the daemon
    /// made them again where they were: its `oa` answers it again. (`payload`: `replaced`,
    /// `seen`: whether its processes were seen to see them, null where it couldn't check.)
    SocketsRemade,
    /// An agent is cut off from the daemon: its sockets were removed and can't be made again
    /// where it looks for them. It must be started again. (`payload`: `why`.)
    CutOff,
    /// The people of a tree told once of every agent of theirs cut off at once (`payload`:
    /// `agents`, their handles).
    AgentsCutOff,
    /// A person did something to an agent that makes no event of its own: stopped or
    /// removed it, changed one of its settings (Auto Approve, Keep It Going, Full
    /// Permissions, its advanced ones, a countdown held), resumed it, answered its question,
    /// or added, changed, removed or gave one of its reminders. Only a person's request
    /// makes one, never an agent's or the daemon's own. (`payload`: `did` (what, as a word:
    /// `stopped`, `removed`, `set`, `resumed`, `answered`, `reminder_added`, …), `about`
    /// (the agent's handle, or the question's id), `setting` and `on` where a setting was
    /// changed, `by_person`, `by_known`.) An item of Activity's People.
    PersonActed,
    /// What an agent's own folder's settings bring that runs as the account (its hooks, its
    /// MCP servers, the programs its settings run), as its start read them, first and again
    /// whenever any of it changed (ARMADA-HOST-21); or what the account's own Codex settings
    /// bring, told to each project's people once for each Codex home and again on a change. (`payload`: `whose`: `folder` or `account`,
    /// `brings`: [`crate::FolderBrings`], `line`.)
    FolderBringsChanged,
    /// A kind this build doesn't know, from a newer daemon: read as this, never raised
    /// (2026-12-07: without it, one new kind made an older app's whole watch fail).
    #[serde(other)]
    Unknown,
}

impl EventKind {
    /// Whether every build reads this kind: those it had before readers said the level of
    /// the wire they read ([`crate::WIRE_LEVEL`]), and none since (a reader that says no
    /// level is sent no other: one it doesn't know fails its whole reply). Written once:
    /// a reader that says a level reads every kind, an unknown one as [`EventKind::Unknown`].
    pub fn read_by_every_build(self) -> bool {
        matches!(
            self,
            Self::AgentStarted
                | Self::StateChanged
                | Self::ApprovalNeeded
                | Self::ApprovalReraised
                | Self::ApprovalResolved
                | Self::QuestionNeeded
                | Self::Compacted
                | Self::AgentIdle
                | Self::AgentDone
                | Self::AgentExited
                | Self::DrainRequested
                | Self::DrainAcked
                | Self::ForkDetected
                | Self::PeerMessage
                | Self::RelayedMessage
                | Self::MessageConsumed
                | Self::JobStarted
                | Self::JobFinished
                | Self::SlotAcquired
                | Self::SlotReleased
                | Self::BoardUpdated
                | Self::ResumeMismatch
                | Self::Escalation
                | Self::HeldMessageStale
                | Self::DaemonNotice
        )
    }
}

/// One immutable record in the SQLite monotonic event log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArmadaEvent {
    pub seq: u64,
    pub ts: i64,
    pub tree_id: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub handle: Option<String>,
    pub kind: EventKind,
    pub summary: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub last_message: Option<String>,
}

/// Section of a tree's built-in Status Board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardSection {
    Doing,
    Next,
    BlockedOn,
    DecisionsForOwner,
}

impl BoardSection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Doing => "doing",
            Self::Next => "next",
            Self::BlockedOn => "blocked_on",
            Self::DecisionsForOwner => "decisions_for_owner",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Doing => "Doing",
            Self::Next => "Next",
            Self::BlockedOn => "Blocked On",
            Self::DecisionsForOwner => "Decisions for Owner",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "doing" => Some(Self::Doing),
            "next" => Some(Self::Next),
            "blocked" | "blocked_on" | "blocked-on" => Some(Self::BlockedOn),
            "decisions" | "decisions_for_owner" | "decisions-for-owner" => Some(Self::DecisionsForOwner),
            _ => None,
        }
    }
}

/// One item on a project tree's live Status Board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardEntry {
    pub id: String,
    pub tree_id: String,
    pub section: BoardSection,
    pub text: String,
    #[serde(default)]
    pub owner: Option<String>,
    pub updated_by: String,
    pub updated_at: i64,
    /// Whether `updated_by` is a person (else an agent, or "system"): none where the host
    /// that wrote it didn't say (an older one's, or an entry not changed since).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by_person: Option<bool>,
    /// How the host knew that person, where it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by_known: Option<KnownBy>,
}

/// An agent is preparing new content for this pin. Only the running daemon keeps this report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinUpdate {
    pub by: String,
    pub percent: Option<u8>,
    pub note: Option<String>,
}

/// An Agent Pin: a small window of an agent's own making, pinned in the app's Agent Pins
/// tab (Ben, 2026-12-04: "agents themselves are able to generate custom widgets to pin
/// e.g. a 'Standup' widget or a 'Burn Down' widget … build them up from primitives/
/// building blocks with the view layer and the data json layer … buttons that when
/// clicked get sent back to the agent that owns that widget").
///
/// Two layers, both JSON, set apart so an agent can change what a pin says without saying
/// again how it looks: `view`, a tree of blocks (`pin_blocks`, in the skill: column, row,
/// heading, text, stat, progress, list, table, chart, divider, field, checkbox, select,
/// button), and `data`, which the view's strings read with `{{path.to.value}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PinInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updating: Option<PinUpdate>,
    pub tree_id: String,
    /// Its name within its tree, of its owner's choosing ("standup"): how it is set again.
    pub name: String,
    pub title: String,
    /// The agent it belongs to: what is pressed on it is said to that agent.
    pub owner: String,
    #[serde(default)]
    pub view: serde_json::Value,
    #[serde(default)]
    pub data: serde_json::Value,
    pub created_at: i64,
    /// When its view or its title was last set.
    pub updated_at: i64,
    /// When its data was last set.
    pub data_updated_at: i64,
    /// Across the whole tab, above the columns, as its agent set it (`oa pin set --wide`).
    /// (An older app flows every pin into the columns.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wide: bool,
    /// A person's choice of where it sits (the pin's menu, Full Width), which wins over its
    /// agent's and is kept until they choose again: none, the agent's stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wide_by_person: Option<bool>,
    /// Its pictures, by the keys its view names them with: what each is, never its bytes
    /// (an app fetches those as it shows them, by their item, and keeps them by their
    /// SHA-256).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<PinPicture>,
    /// What of it is folded away, by its id ("": the whole pin; else a `section` block's
    /// `id`), as the person, its agent or its tree's lead last left it (the latch on its
    /// title or the section's heading, `oa pin collapse`): the last to choose wins, and is
    /// kept. What none chose is as its view suggests (`"collapsed": true` at its top, or on
    /// the section). (An older app shows every pin open, and a section as a block it
    /// doesn't know.)
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub folds: std::collections::BTreeMap<String, bool>,
    /// Its source, where its owner set one: the command the daemon runs for its data
    /// (`crate::pin_source`). An older app shows the pin and not its source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::pin_source::PinSource>,
    /// How its source has gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_state: Option<crate::pin_source::PinSourceState>,
    /// Files its agent put on it for the person to save (`oa pin file`), in the order put:
    /// what each is, never its bytes (the person's Save fetches those, `FileAsk::Get`, as
    /// Activity's does). Shown where its view's `file` blocks place them, the rest at its
    /// foot. (An older app shows none.)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PinFile>,
    /// What its owner asks of the person now (`--attention`), until they deal with it: its
    /// box marked, the tab's badge counts it. (An older app shows nothing of it.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<PinAttention>,
    /// When it last asked for the person ([`PinAttention`]), kept after the ask ends: an
    /// agent may raise one a pin each [`PIN_ASK_EVERY_MS`]; one within it changes the why
    /// quietly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_at: Option<i64>,
    /// The latest presses of its buttons and what became of each, the newest last (at most
    /// [`PIN_PRESSES_KEPT`]): every app of every person shows the same, after a restart too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presses: Vec<PinPress>,
    /// Its kind and the kind's version its view was made with ([`crate::pin_kinds`]): its
    /// view is that kind's of its data, made again as its data is set. None where its view
    /// was set by hand (a `--view` clears it). (An older app reads neither, and draws the
    /// view as any.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_version: Option<u32>,
    /// What it waits on the person for, as its kind's data says (a decision's questions
    /// with no answer, a plan not approved: [`crate::pin_kinds::waiting`]), worked out by
    /// the daemon as its data is set: the tab's badge counts it as it counts an ask, until
    /// its agent sets the answer. None where it waits on nothing. (An older app counts
    /// only asks.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<PinWaits>,
}

/// What a pin of a kind waits on the person for ([`PinInfo::waits`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinWaits {
    pub on: PinWaitsOn,
    /// How many: a decision's questions with no answer; a plan, 1.
    pub open: u32,
    /// Each of them the person was told of, by its key ([`crate::pin_kinds::Waiting`]),
    /// with the ask that told them (its Activity item's, `pin-ask:ID`; "" where none did:
    /// a person set it, or it waited before this daemon counted it). What isn't here they
    /// haven't been told of yet: the ask limits hold it, and the daemon tells it by itself
    /// at [`Self::tell_at`].
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub told: std::collections::BTreeMap<String, String>,
    /// When the daemon tells the person what isn't in [`Self::told`], by its clock (ms
    /// since the epoch): once the pin and its agent may ask again. None where nothing is
    /// held (or a daemon from before said nothing of it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tell_at: Option<i64>,
    /// The ask its newest tell made, while it stands: an `--attention` its agent sends
    /// right after takes it over, and the person is told once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
}

/// What a pin waits on the person for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinWaitsOn {
    /// A decision's questions.
    Answer,
    /// A plan.
    Approval,
    /// Something a newer daemon counts, which this build doesn't know.
    #[serde(other)]
    Other,
}

/// A pin's ask for the person's attention: why, in its owner's words (one line, at most
/// [`PIN_WORDS_MOST`] characters, its control characters taken out), by whom, since when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinAttention {
    pub why: String,
    /// The agent that asked: the pin's owner, or the project's lead.
    pub by: String,
    pub since: i64,
    /// What names this ask in Activity (its Wants You item's, `pin-ask:ID`).
    pub ask_id: String,
}

/// One press of a pin's button, and what became of it: kept by the host, so every app of
/// every person shows the same at the control pressed, after a restart too. Its states, in
/// order: on its way (no receipt yet), sent and waiting for its agent to take it (its
/// receipt), taken (given its agent, [`Self::taken`]), worked on ([`Self::working`]), and
/// answered ([`Self::answer`]) or acted on (the pin set again after it); or not sent
/// ([`Self::failed`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinPress {
    pub id: String,
    /// The button's action, as its view names it.
    pub action: String,
    /// The key of the grid's row it is in, where it is in one: that row stays pressed in
    /// every app until the pin is set again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    /// That grid's place among the pin's grids (0 the first), where the app said it: two
    /// grids of one pin with the same row keys are told apart. None from an older app, and
    /// then the row of that key in every grid of the pin is the pressed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<u32>,
    /// A `tick` block's press: the value the person gave it, which every app shows on the
    /// tick from the press till its agent acts on it. None from an older app, and for a
    /// button.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticked: Option<bool>,
    /// The person who pressed it, as the daemon knows them.
    pub by: String,
    pub at: i64,
    /// What became of the message it sent the pin's owner, as the message field's receipt
    /// says it (each app puts it in its person's words); none where it failed, and while it
    /// is on its way (a press is kept as it is given its agent, which may answer it at once).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<SendReceipt>,
    /// Why it wasn't sent, where it wasn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// Its owner's answer on the pin (`oa pin answer`), where it gave one: the press's end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<PinAnswered>,
    /// When its agent was given it (ms since the epoch), by whichever road (a tool's end,
    /// a turn's end, typed at its prompt): the daemon's own fact (`message_given`), which
    /// needs nothing of the agent. None while it is kept, and from a daemon older.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<i64>,
    /// What its owner said it is doing for it, and how far (`oa pin answer --working`),
    /// until its answer: the newest said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working: Option<PinWorking>,
    /// When its agent was reminded of it, once: its first turn's end after it was given it,
    /// with no answer, no word of work and the pin not set since. Its person's app then
    /// says it hasn't been answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reminded: Option<i64>,
    /// When its item was first seen acted on, a press on an item's (a grid's row, a tick:
    /// [`Self::of_an_item`]): at the first set of the pin (by any road), or at the press
    /// itself, after which the tick is at the value given, or the row is without the button
    /// pressed, or either is gone ([`crate::pin_view::item_acted`]). Kept, so the press stays
    /// ended as its item changes again (a checklist reset for the next release, a question
    /// asked again). None from a daemon older, and for a press on the pin's own controls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acted: Option<i64>,
    /// How many files a person attached to the pin's `attach` blocks went with it (a count,
    /// never their names: those are its owner's, in its message). 0 from a daemon older.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub files: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// What a person attached to a pin's `attach` blocks, sent with a press of it
/// (`Request::PinAction`): put in its owner's own folder first, as a message's files are, and
/// named here bare, as their uploads answered, by the id of the block each was attached to.
/// `owner` is whom they were put for: the daemon sends none of the press where the pin is
/// another's now, a block isn't in its view or takes fewer, or a name isn't a file of that
/// folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinAttached {
    pub owner: String,
    pub files: std::collections::BTreeMap<String, Vec<String>>,
}

/// An agent's answer to a press, shown on the pin under its buttons.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinAnswered {
    pub text: String,
    pub by: String,
    pub at: i64,
}

/// What an agent says it is doing for a press, before its answer (`oa pin answer
/// --working`): its words (one line, [`pin_words`]), and how far where it says (`done` of
/// `of`, 1 ≤ `of`, `done` ≤ `of`), shown at the control pressed with a bar; without, a
/// turning ring.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinWorking {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<u32>,
    pub by: String,
    pub at: i64,
}

/// The most steps a press's progress counts ([`PinWorking::of`]).
pub const PIN_WORKING_MOST: u32 = 1_000_000;

impl PinPress {
    /// Whether it wasn't given its agent: refused as it was kept, or its receipt failed.
    pub fn not_sent(&self) -> bool {
        self.failed.is_some() || matches!(self.receipt.as_ref().map(|r| &r.status), Some(DeliveryStatus::Failed { .. }))
    }

    /// Whether it is a press on one item among many: a grid's row, a tick. Its pin set
    /// again needn't be about it (the agent answered another row), so only its answer, or
    /// its own item acted on ([`Self::acted`]), ends it.
    pub fn of_an_item(&self) -> bool {
        self.row.is_some() || self.ticked.is_some()
    }

    /// Whether it has ended, with nothing more owed by its agent: answered, not sent, its
    /// item acted on, or, a press on the pin's own controls, its pin set again after it
    /// (`changed`: the later of the pin's `updated_at` and `data_updated_at`), unless its
    /// agent said after that set that it is working on it.
    pub fn ended(&self, changed: i64) -> bool {
        self.answer.is_some() || self.not_sent() || self.acted.is_some() || (!self.of_an_item() && changed > self.at && self.working.as_ref().is_none_or(|w| w.at < changed))
    }
}

/// The error code of a press the daemon kept on its pin, failed: not given its agent
/// (`PinPress::failed` says why).
pub const PIN_PRESS_NOT_SENT: &str = "pin_press_not_sent";
/// How many of a pin's presses are kept ([`PinInfo::presses`]).
pub const PIN_PRESSES_KEPT: usize = 8;
/// The most characters of an ask's why or a press's answer: a line on a pin.
pub const PIN_WORDS_MOST: usize = 300;
/// How often a pin may ask for the person anew: one ask (and one notification) in this.
pub const PIN_ASK_EVERY_MS: i64 = 10 * 60 * 1000;
/// How many of an agent's pins may ask for the person at once.
pub const PIN_ASKS_MOST: usize = 3;

/// Words an agent puts on a pin for a person to read (an ask's why, a press's answer): one
/// line, control characters out, at most [`PIN_WORDS_MOST`] characters, trimmed.
pub fn pin_words(text: &str) -> String {
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(PIN_WORDS_MOST) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line,
    }
}

impl PinInfo {
    /// Whether it wants the person now: its agent asks (`--attention`), or it waits on
    /// them by its kind ([`Self::waits`]). The tab's badge counts it, once.
    pub fn wants_person(&self) -> bool {
        self.attention.is_some() || self.waits.is_some()
    }

    /// Whether it sits across the whole tab: the person's choice where they made one,
    /// else its agent's.
    pub fn is_wide(&self) -> bool {
        self.wide_by_person.unwrap_or(self.wide)
    }

    /// Whether it is folded to its title: as last chosen, else as its view suggests.
    pub fn is_folded(&self) -> bool {
        self.folds.get("").copied().unwrap_or_else(|| self.view.get("collapsed").and_then(serde_json::Value::as_bool).unwrap_or(false))
    }

    /// Whether its `section` block `section` (its block, with an `id`) is folded to its
    /// heading: as last chosen (by its id in [`Self::folds`]), else as the block says
    /// (`"collapsed": true`), else open.
    pub fn is_section_folded(&self, section: &serde_json::Value) -> bool {
        let said = section.get("collapsed").and_then(serde_json::Value::as_bool).unwrap_or(false);
        match section.get("id").and_then(serde_json::Value::as_str) {
            Some(id) if !id.is_empty() => self.folds.get(id).copied().unwrap_or(said),
            _ => said,
        }
    }
}

/// A picture of a pin's (`picture` and `pictures` blocks name it by `key`), kept on the
/// host as an item of the pin's ([`crate::files::DeliveryOwner::Pin`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinPicture {
    /// What the pin's view calls it ("before", "shot-1"): [`pin_picture_key_ok`].
    pub key: String,
    /// The item that holds its bytes (`FileAsk::Get`).
    pub item_id: String,
    /// Its file's name, as its agent gave it.
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// Its pixels, as its file's header says (the daemon reads that much and no more).
    pub width: u32,
    pub height: u32,
}

/// A file on a pin, for the person to save ([`PinInfo::files`]): kept on the host as an
/// item of the pin's ([`crate::files::DeliveryOwner::Pin`] with its key), as long as the pin
/// has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinFile {
    /// What the pin's view (a `file` block's `file`) and `oa pin file --rm`/`--get` call it:
    /// its name made a key ([`pin_file_key`]).
    pub key: String,
    /// The item that holds its bytes (`FileAsk::Get`).
    pub item_id: String,
    /// Its name, bare ([`crate::files::bare_name`]): shown as text, saved as it.
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// What its agent said of it (`--note`), as kept ([`crate::files::shown_note`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// When it was put there.
    pub at_ms: i64,
    /// The handle of the agent that put it there (its owner, or the project's lead).
    pub by: String,
}

/// The most files one pin holds.
pub const PIN_FILES_MOST: usize = 20;

/// A file's key on its pin, made from its name: letters, digits, '-', '_' and '.' kept,
/// every other character '-' (a run of them one), none at either end, 64 at most (its
/// ending kept where it fits); "file" where nothing is left. What
/// [`pin_picture_key_ok`] takes.
pub fn pin_file_key(name: &str) -> String {
    let mut key = String::new();
    for c in name.chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '_' | '.') { c } else { '-' };
        if c == '-' && (key.is_empty() || key.ends_with('-')) {
            continue;
        }
        key.push(c);
    }
    let key = key.trim_matches(|c| c == '-' || c == '.').to_owned();
    let key = if key.len() <= 64 {
        key
    } else {
        match key.rfind('.').filter(|at| key.len() - at <= 16) {
            Some(at) => format!("{}{}", key[..64 - (key.len() - at)].trim_end_matches(['-', '.']), &key[at..]),
            None => key[..64].trim_end_matches(['-', '.']).to_owned(),
        }
    };
    if key.is_empty() { "file".into() } else { key }
}

/// The most a pin's view and its data may each be, as JSON: a pin is a small window, and
/// every client of the tree is sent every pin.
pub const PIN_MAX_BYTES: usize = 256 * 1024;

/// What a pin's pictures may be: PNG or JPEG of at most this many bytes, pixels a side and
/// pixels in all; so many a pin, and so many bytes for all the pins of a project. Refused
/// in words when they are set (by `oa`, which decodes each whole, and by the daemon, which
/// reads each header and decodes none), never at draw time.
pub const PIN_PICTURE_MAX_BYTES: u64 = 8 << 20;
pub const PIN_PICTURE_MAX_SIDE: u32 = 8192;
pub const PIN_PICTURE_MAX_PIXELS: u64 = 40_000_000;
pub const PIN_PICTURES_MOST: usize = 12;
pub const PIN_PICTURES_TREE_MAX: u64 = 256 << 20;

/// Whether `key` may name a pin's picture: letters, digits, '-', '_' and '.', 1 to 64 of
/// them, as a pin's own name.
pub fn pin_picture_key_ok(key: &str) -> bool {
    !key.is_empty() && key.len() <= 64 && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// What a pin's picture file is, read from its first bytes alone, without decoding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureKind {
    Png,
    Jpeg,
}

/// A picture file's kind and its size in pixels as its header says (PNG: its signature
/// and its `IHDR` chunk, whose checksum is checked; JPEG: its start, then its markers
/// walked by their lengths to its first frame header), from `head`, its first bytes (64
/// KiB is plenty for every JPEG seen: what comes before its frame is its tables and its
/// metadata); and its name's ending agreeing with it. Or why not, in words. Nothing is
/// decoded: the daemon, which holds the Vault's key, never decodes what an agent gives it.
pub fn picture_header(name: &str, head: &[u8]) -> Result<(PictureKind, u32, u32), String> {
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let (kind, width, height) = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        // (Its first chunk is its header: 13 bytes, named IHDR, then its CRC-32.)
        let chunk = head.get(8..33).ok_or("a PNG cut short before its header ends")?;
        if chunk[0..4] != [0, 0, 0, 13] || &chunk[4..8] != b"IHDR" {
            return Err("a PNG whose first chunk isn’t its header".into());
        }
        let crc = u32::from_be_bytes([chunk[21], chunk[22], chunk[23], chunk[24]]);
        if crc32(&chunk[4..21]) != crc {
            return Err("a PNG whose header is damaged (its checksum doesn’t agree)".into());
        }
        let w = u32::from_be_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
        let h = u32::from_be_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
        (PictureKind::Png, w, h)
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let mut at = 2usize;
        loop {
            // (Fill bytes before a marker are 0xFF too.)
            while head.get(at) == Some(&0xFF) && head.get(at + 1) == Some(&0xFF) {
                at += 1;
            }
            let (Some(&0xFF), Some(&marker)) = (head.get(at), head.get(at + 1)) else {
                return Err("a JPEG whose frame header wasn’t found where its markers lead".into());
            };
            at += 2;
            match marker {
                // (Markers with no length of their own.)
                0x01 | 0xD0..=0xD7 => continue,
                0xD9 | 0xDA => return Err("a JPEG with no frame header before its picture".into()),
                _ => {}
            }
            let len = usize::from(u16::from_be_bytes([*head.get(at).ok_or("a JPEG cut short")?, *head.get(at + 1).ok_or("a JPEG cut short")?]));
            if len < 2 {
                return Err("a JPEG whose markers are damaged".into());
            }
            // (A frame header: every SOF but DHT, JPG and DAC, which share its numbers.)
            if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                let frame = head.get(at + 2..at + 7).ok_or("a JPEG cut short in its frame header")?;
                let h = u32::from(u16::from_be_bytes([frame[1], frame[2]]));
                let w = u32::from(u16::from_be_bytes([frame[3], frame[4]]));
                break (PictureKind::Jpeg, w, h);
            }
            at += len;
        }
    } else {
        return Err("not a PNG or a JPEG (its first bytes are neither’s)".into());
    };
    let agrees = match kind {
        PictureKind::Png => ending == "png",
        PictureKind::Jpeg => matches!(ending.as_str(), "jpg" | "jpeg"),
    };
    if !agrees {
        let is = if kind == PictureKind::Png { "a PNG" } else { "a JPEG" };
        return Err(format!("“{name}” is {is}, which its name doesn’t say: name it .{}", if kind == PictureKind::Png { "png" } else { "jpg" }));
    }
    if width == 0 || height == 0 {
        return Err("a picture of no pixels".into());
    }
    if width > PIN_PICTURE_MAX_SIDE || height > PIN_PICTURE_MAX_SIDE {
        return Err(format!("{width} × {height} pixels: a pin’s picture is {PIN_PICTURE_MAX_SIDE} at most on a side"));
    }
    if u64::from(width) * u64::from(height) > PIN_PICTURE_MAX_PIXELS {
        return Err(format!("{width} × {height} pixels: a pin’s picture is {} megapixels at most", PIN_PICTURE_MAX_PIXELS / 1_000_000));
    }
    Ok((kind, width, height))
}

/// The CRC-32 of `bytes` (PNG's: ISO 3309, reflected, 0xEDB88320), bit by bit: it is
/// asked of a chunk of 17 bytes.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for b in bytes {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Status of a daemon-owned background job (survives `/fork`, compaction, and agent restarts).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

/// Record of one daemon-owned job (command or one-shot review).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRecord {
    pub job_id: String,
    pub tree_id: String,
    #[serde(default)]
    pub requested_by: Option<String>,
    pub name: String,
    pub command: Vec<String>,
    pub cwd: String,
    #[serde(default)]
    pub lock_name: Option<String>,
    #[serde(default)]
    pub slot_name: Option<String>,
    pub status: JobStatus,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub retry_on_capacity: bool,
    #[serde(default)]
    pub retries: u32,
    pub created_at: i64,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub finished_at: Option<i64>,
    /// The signal that ended it, where one did (its `exit_code` is then 128 and it, as a
    /// shell says it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Why it couldn't start, where it couldn't (its folder, its program): it is `Failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_error: Option<String>,
    /// Who cancelled it, where it was (an agent's handle, or `@NAME`, a person).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_by: Option<String>,
    /// Its end told to nobody (`oa job run --quiet`): only its event says it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// Its process as the daemon started it, and when that process started (`/proc/PID/stat`'s
    /// 22nd field): a daemon updated while it ran waits for it by both, never for another
    /// process given the same number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid_started: Option<u64>,
    /// How it ended, where not of itself but with the daemon's going ("as the daemon was
    /// updated: …", an agent's job; "while the daemon was away …", one whose process wasn't
    /// the daemon's to wait for after): it is `Failed`, with no exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_unknown: Option<String>,
    /// The person who ran it again (`@NAME`), where it is a job run again ([`Request::JobRerun`]
    /// (crate::Request::JobRerun)): an agent's job run again stays the agent's, its end told
    /// to the person's Activity, not to the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_by: Option<String>,
    /// The job it runs again, by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_of: Option<String>,
    /// A cancel asked of it while it waited or ran, saved as it was asked (with its asker,
    /// `cancelled_by`, where one was said): one whose process ends under the daemon's next
    /// build is `Cancelled` there too, and one still to start isn't started. False from a
    /// build that didn't say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancel_asked: bool,
    /// Run on a terminal the daemon keeps (ARMADA-HOST-8 B-2): its output what a terminal
    /// showed (colour, a redrawn line), its terminal a person may watch and type at
    /// (`job:ID`), its asker may type at by `oa job input`. False: run as before B-2
    /// (`oa job run --no-tty`, or by a daemon before), its output a file's, no input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tty: bool,
    /// It may be waiting at its terminal for an answer: it has written nothing for a while
    /// and a process of it is reading its terminal (`olo_armada_pty::job`). Cleared as it
    /// writes again, and as it ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asking: bool,
    /// When it was archived (ms since 1970), where it is ([`Request::JobArchive`]
    /// (crate::Request::JobArchive)): an ended job, out of the Jobs view's list and `oa job
    /// list` unless they ask for the archived; its record, log and events as they were, and
    /// removed with the project's other ended jobs as any is. Kept for every person and app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    /// Who archived it: an agent's handle, or `@NAME`, a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_by: Option<String>,
}

/// How many jobs of a kind (archived, or not) a listing gives at most: the newest. Every job
/// not ended is listed besides.
pub const JOBS_LISTED: usize = 200;

/// Which of a project's jobs a listing gives ([`Request::JobList`](crate::Request::JobList)):
/// those not archived (what every build before archiving was given), the archived alone, or
/// both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobsListed {
    #[default]
    NotArchived,
    Archived,
    Both,
}

impl JobsListed {
    pub(crate) fn is_default(&self) -> bool {
        *self == JobsListed::NotArchived
    }
}

/// Who holds a slot's places or a lock, or waits for them, as the daemon tells it
/// ([`SlotInfo::holders`], [`LockInfo::holders`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    /// As `held_by` and `queued` name it: a job's id, or `WHO:PID` (`TREE/HANDLE:PID` an
    /// agent's command under `oa slot exec` or `oa lock exec`, `@NAME:PID` a person's).
    pub holder: String,
    /// The job it is, where it is one: its id and name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_name: Option<String>,
    /// Whose it is: an agent's, `TREE/HANDLE`, or a person's, `@NAME` (a job's: who asked
    /// for it, as its record says, with its tree's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// How many places it holds, or asks for (a lock's: one).
    #[serde(default = "one_place")]
    pub places: u32,
    /// Since when (ms since 1970): it has held them, or it has waited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// What it runs, where the one asking may read it (a job's command's rule: a person; its
    /// agent, one above that agent, the project's lead): empty where it may not, or where its
    /// `oa` didn't say (one from before it did).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// Its folder, with its command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

fn one_place() -> u32 {
    1
}

/// Live state of a counted resource slot (`build`, say): how many places it has
/// (`capacity`), each for one heavy thing at once (a build, a test run, a machine). A
/// tree's own slot is named `TREE/NAME`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotInfo {
    pub name: String,
    pub capacity: u32,
    /// Who holds a place, once for each place held (`oa slot exec --places N`).
    pub held_by: Vec<String>,
    /// Who waits, in turn, once for each place asked for.
    pub queued: Vec<String>,
    /// Each holder of `held_by` once, in its order, with what it is and since when; then
    /// `waiting`, each of `queued` once, in turn. Empty from a daemon before them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holders: Vec<Holder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<Holder>,
}

/// Live state of a named lock (one holder at a time: a landing, a live test run).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInfo {
    pub name: String,
    #[serde(default)]
    pub held_by: Option<String>,
    #[serde(default)]
    pub queued: Vec<String>,
    /// Its holder, with what it is and since when, and those waiting, in turn: as
    /// [`SlotInfo::holders`]. Empty from a daemon before them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holders: Vec<Holder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<Holder>,
}

/// The most places a slot may have (`oa slot set`). A place is one heavy thing at once, so
/// past a thousand a slot limits nothing on any machine; and "999 of 1000" is the widest
/// the Status Board's slots table shows. (The wire's `u32` would take four thousand million.)
pub const MOST_SLOT_PLACES: u32 = 1000;

/// A slot's name as one may be set (`oa slot set`), checked by the daemon and by `oa`: 1 to
/// 64 letters, digits, `-`, `_` and `.`, or the words that say so. Its change is told in every
/// tree, so no name puts text of its setter's choosing (a new line, a thousand characters,
/// words dressed as a message) into another tree's events.
pub fn slot_name_refused(name: &str) -> Option<String> {
    let ok = (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (!ok).then(|| {
        let shown: String = name.chars().take(40).collect();
        format!("a slot's name is 1 to 64 letters, digits, `-`, `_` or `.`, and {shown:?}{} isn't", if name.chars().count() > 40 { "…" } else { "" })
    })
}

/// Per-user personalized UI view settings persisted on the host (`user_profiles/<handle>`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserProfile {
    pub handle: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub collapsed_nodes: Vec<String>,
    #[serde(default)]
    pub active_tree: Option<String>,
    #[serde(default)]
    pub filter_tags: Vec<String>,
    #[serde(default)]
    pub pinned_handles: Vec<String>,
    #[serde(default)]
    pub open_panes: Vec<String>,
    #[serde(default)]
    pub layout_mode: String,
    #[serde(default)]
    pub theme: Option<String>,
    #[serde(default)]
    pub font_size: Option<f32>,
    #[serde(default)]
    pub muted_tags: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
}

/// A person connected now, once however many apps of theirs are (`presence`): who (as
/// told: no address or key, [`UserIdentity::as_told`]), since when, and each app's place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceEntry {
    pub handle: String,
    pub display_name: String,
    /// The agent the app that changed last has in front of it (an older app reads this).
    #[serde(default)]
    pub focused_agent: Option<String>,
    pub auth_level: AuthLevel,
    /// Since when the first of their apps here now has been.
    pub connected_at: i64,
    /// Each app of theirs, the first first (none from a daemon from before).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<crate::presence::PresencePlace>,
}

/// Offline desktop notification queued per user until reconnect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedNotification {
    pub id: u64,
    pub ts: i64,
    pub tree_id: String,
    #[serde(default)]
    pub handle: Option<String>,
    pub title: String,
    pub body: String,
    pub urgent: bool,
}

/// One provider account inside the remote host's Token Pool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoolAccountInfo {
    pub id: String,
    pub provider: String,
    pub label: String,
    #[serde(default)]
    pub email: Option<String>,
    pub enabled: bool,
    pub priority: i32,
    pub status: String,
    #[serde(default)]
    pub quota_remaining_pct: Option<f32>,
    #[serde(default)]
    pub reset_at: Option<i64>,
    #[serde(default)]
    pub requests_hour: u64,
    #[serde(default)]
    pub tokens_today: u64,
    #[serde(default)]
    pub errors_hour: u64,
    #[serde(default)]
    pub last_error: Option<String>,
}

/// Snapshot of the remote host's Token Pool state for management UI and `oa pool`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PoolStatus {
    pub running: bool,
    pub listen_addr: String,
    pub total_requests_hour: u64,
    pub total_tokens_today: u64,
    pub accounts: Vec<PoolAccountInfo>,
}

/// One of the host's Agent Screens (a real, headless Olo session there), as the daemon
/// tells of it: `screen_id` is the screen's name on the host (what `olo-screen` takes),
/// `name` its title where it has one, and `assigned_agent` whose it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteScreenInfo {
    pub screen_id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub scale_pct: u32,
    pub running: bool,
    #[serde(default)]
    pub assigned_agent: Option<String>,
    #[serde(default)]
    pub active_app: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    pub created_at: i64,
    /// An agent's screen runs in its agent's run, kept in its runtime folder (this), and
    /// keeps its pictures, profile and history in its screens' folder (`OLO_SCREENS_STATE`,
    /// `screens_state`): where a program on the host finds it. None: one of the account's
    /// own. (A daemon of 2026-12-07 said `state_home`, the folder over `olo/screens`, which
    /// nothing read.)
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub screens_state: Option<String>,
    /// The tree of the agent it is for (its `assigned_agent` is a handle of that tree's):
    /// None for one of the account's own, or from a daemon from before it was said.
    #[serde(default)]
    pub tree_id: Option<String>,
}

/// Host Antigravity (`agy`) direct sign-in status (outside Token Pool; never exposes raw OAuth tokens).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyAuthStatus {
    pub cli_available: bool,
    pub signed_in: bool,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub auth_method: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Lifecycle state of an interactive Antigravity (`agy`) OAuth sign-in / account-switch session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgyLoginState {
    /// Spawning `agy` and selecting Google OAuth.
    Starting,
    /// OAuth URL ready; waiting for the user to sign in and submit the authorization code.
    AwaitingCode,
    /// Authorization code submitted; waiting for `agy` to exchange it and write the token.
    Exchanging,
    /// New Antigravity account signed in and installed on the host.
    Completed,
    /// Sign-in failed (existing host account untouched).
    Failed,
    /// Cancelled by the operator (existing host account untouched).
    Cancelled,
}

/// Snapshot of an interactive provider OAuth / device-code sign-in session (`agy`, `claude`, `codex`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyLoginSession {
    pub login_id: String,
    #[serde(default)]
    pub cli: Option<crate::CliKind>,
    pub state: AgyLoginState,
    #[serde(default)]
    pub auth_url: Option<String>,
    /// One-time user verification code shown for device-code flows (e.g. `codex login --device-auth`).
    #[serde(default)]
    pub device_code: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Only a reason and numeric version may leave the quota worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum QuotaIssue {
    Off,
    Version,
    Older { version: [u32; 3] },
    Output { version: [u32; 3] },
    Timeout,
    #[serde(other)]
    Unavailable,
}

/// Per-harness provider configuration on the host (Token Pool toggle + direct host sign-in state).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderConfigInfo {
    pub cli: crate::CliKind,
    pub display_name: String,
    pub supports_pool: bool,
    pub use_token_pool: bool,
    pub cli_available: bool,
    pub direct_signed_in: bool,
    #[serde(default)]
    pub direct_email: Option<String>,
    #[serde(default)]
    pub direct_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_issue: Option<QuotaIssue>,
    /// How Olo's skills stand where this program reads skills in the account's home
    /// (ARMADA-HOST-1). None: a daemon older than skills says nothing of them.
    #[serde(default)]
    pub skills: Option<SkillsStand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<crate::programs::Status>,
}

/// How Olo's skills (Armada's, and Agent Screens' where they are set up) stand in a
/// harness's skills folder: Claude Code's, or the one Codex, Antigravity and Pi share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillsStand {
    /// None of them there.
    NotInstalled,
    /// One of ours older than this daemon's, or one missing beside the others.
    Older,
    /// Ours, all as this daemon carries them.
    Current,
    /// Nothing to write, and one is the person's own (its marker line deleted, or a link
    /// of theirs): left alone.
    Own,
    /// What a newer daemon says that this build doesn't know.
    #[serde(other)]
    Unknown,
}

/// One field of an item in a project's Vault.
/// Only sent as it is added, or as it is read by someone the Vault lets (never in a list).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultFieldPayload {
    pub key: String,
    pub label: String,
    pub value: String,
    #[serde(default = "default_secret_true")]
    pub secret: bool,
}

fn default_secret_true() -> bool {
    true
}

/// (A field's value is wiped from memory as it is let go of: unsealed, read or filled, a
/// secret is in no freed memory after.)
impl Drop for VaultFieldPayload {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.value);
    }
}

/// (Its value never printed: a request's or a reply's debug print, a log of one, held
/// the password typed into the Vault's Add sheet. How long it is, and whether it is
/// one, is all it says.)
impl std::fmt::Debug for VaultFieldPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultFieldPayload").field("key", &self.key).field("label", &self.label).field("value", &format_args!("<{} characters>", self.value.chars().count())).field("secret", &self.secret).finish()
    }
}

/// The only use a person permits for this key. Reserving it grants nobody permission to sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VaultReleaseRole {
    Crx,
    Ed25519,
    #[serde(rename = "ml-dsa-87")]
    MlDsa87,
}

impl VaultReleaseRole {
    pub fn name(self) -> &'static str {
        match self {
            Self::Crx => "crx",
            Self::Ed25519 => "ed25519",
            Self::MlDsa87 => "ml-dsa-87",
        }
    }
}

/// Whether an agent in the project may use an item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultShare {
    #[default]
    On,
    Off,
    Until(i64),
}

impl VaultShare {
    pub fn allows(self, at: i64) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Until(end) => at < end,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultStorage {
    #[default]
    Unknown,
    Legacy,
    Moving,
    Service,
    Unavailable,
}

/// An item of a project's Vault, as it is listed (never a field's value).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultItemSummary {
    pub item_id: String,
    pub tree_id: String,
    pub title: String,
    pub category: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub source_op_ref: Option<String>,
    #[serde(default)]
    pub field_keys: Vec<String>,
    /// Who added it: a person's name, or an agent's handle.
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// An agent added it (`created_by` is its handle), where a person may have the same
    /// name. False from an older daemon, and for an item from before agents added (only a
    /// project's lead could then, and which wasn't kept).
    #[serde(default)]
    pub added_by_agent: bool,
    #[serde(default)]
    pub share: VaultShare,
}

/// A project's Vault: what every agent of the project can read and use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSnapshot {
    pub tree_id: String,
    /// The project's lead, "" with none. (Said for an app older than the shared Vault,
    /// which needs it to read the snapshot at all: nothing here depends on it.)
    pub owner_handle: String,
    #[serde(default)]
    pub items: Vec<VaultItemSummary>,
    /// The Vault is the whole project's: said by every daemon since it became so, and by
    /// none before (an app then says the host is older, and how its Vault differs).
    #[serde(default)]
    pub shared_with_project: bool,
    /// What the update that made it so changed for this project, where it had items then.
    #[serde(default)]
    pub became_shared: Option<BecameShared>,
    #[serde(default)]
    pub storage: VaultStorage,
    /// The Vault service runs a different build from the host daemon.
    #[serde(default)]
    pub service_update: bool,
}

/// What the update that made a project's Vault every agent's changed for it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BecameShared {
    /// Its items that only its lead could use then (shared with no agent, or whose shares
    /// had ended).
    pub items: u32,
    /// How many of those are SSH keys: a key signs where a password is only read.
    pub keys: u32,
    /// When (ms since the epoch).
    pub at: i64,
    /// It had been said to a person's `oa vault list` before this answer (it is said
    /// there once).
    #[serde(default)]
    pub shell_told: bool,
}

impl BecameShared {
    /// What it changed, in a sentence: "3 items only its lead could use before, 1 of them
    /// an SSH key every agent can now sign in with." None where nothing was only the lead's.
    pub fn what_changed(&self) -> Option<String> {
        let items = match self.items {
            0 => return None,
            1 => "1 item only its lead could use before".to_owned(),
            n => format!("{n} items only its lead could use before"),
        };
        Some(match (self.items, self.keys) {
            (_, 0) => format!("{items}."),
            (1, _) => format!("{items}: an SSH key every agent can now sign in with."),
            (_, 1) => format!("{items}, 1 of them an SSH key every agent can now sign in with."),
            (_, k) => format!("{items}, {k} of them SSH keys every agent can now sign in with."),
        })
    }

    /// The whole of what is said of it, without a date: "Since this host was updated,
    /// every agent of this project can use what is in its Vault: …".
    pub fn said(&self) -> String {
        match self.what_changed() {
            Some(what) => format!("Since this host was updated, every agent of this project can use what is in its Vault: {what}"),
            None => "Since this host was updated, every agent of this project can use what is in its Vault.".to_owned(),
        }
    }
}

/// One field of an item, read by someone the Vault lets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSecretValue {
    pub item_id: String,
    pub title: String,
    pub field: String,
    pub value: String,
}

/// (As a field's: its value never printed.)
impl std::fmt::Debug for VaultSecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultSecretValue").field("item_id", &self.item_id).field("title", &self.title).field("field", &self.field).field("value", &format_args!("<{} characters>", self.value.chars().count())).finish()
    }
}

/// An item whole, as someone the Vault lets reads it (a private SSH key never: its public
/// key in its place).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultItemDetail {
    pub item: VaultItemSummary,
    pub fields: Vec<VaultFieldPayload>,
}

/// Lightweight overview of an item discovered via local `op` CLI (Olo Passwords or 1Password).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpItemOverview {
    pub id: String,
    pub title: String,
    pub vault_name: String,
    pub category: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[cfg(test)]
mod tests {
    /// Olo has one Keep It Going default (Ben, 2026-12-08): what Armada's daemon nudges an
    /// agent with where no words are set is Rex's, word for word.
    #[test]
    fn keep_going_says_what_rex_says() {
        assert_eq!(super::KEEP_GOING_DEFAULT, olo_protocol::REX_KEEP_GOING_SAYS);
    }

    /// The Providers tab reads a daemon of any age: an older one's programs, which say nothing
    /// of skills, as their skills not known; a newer one's word for them that this build
    /// doesn't know, the same, and never the whole list unread for it.
    #[test]
    fn a_programs_skills_are_read_from_a_daemon_of_any_age() {
        use super::{ProviderConfigInfo, SkillsStand};
        let older = serde_json::json!({ "cli": "claude", "display_name": "Claude Code", "supports_pool": true, "use_token_pool": false, "cli_available": true, "direct_signed_in": false });
        assert_eq!(serde_json::from_value::<ProviderConfigInfo>(older.clone()).unwrap().skills, None);
        let mut newer = older;
        newer["skills"] = serde_json::json!("pinned_by_its_team");
        assert_eq!(serde_json::from_value::<ProviderConfigInfo>(newer).unwrap().skills, Some(SkillsStand::Unknown));
    }
}
