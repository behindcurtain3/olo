//! A tree's Activity: what happened that concerns its people, as one list (the app's
//! Activity tab, `oa activity`). A view over the daemon's own events (`EventKind`), the
//! kinds a person is to see, and nothing kept of its own but each person's marks (seen,
//! archived): a fact is written once, and `oa watch`, a lead's cursor and the list read the
//! one row. What an item is now (an approval answered, a file taken off the host, a pin
//! removed) is read from what is there when it is listed.

use serde::{Deserialize, Serialize};

use crate::files::Delivery;

/// Project history names the program and affected agent. Account IDs,
/// labels and the list of other projects stay in the operator view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum AccountStep {
    ChangeRequested,
    WaitingForHandoffs,
    ModeChanged { mode: crate::provider_accounts::Mode },
    ModeBlocked,
    Added,
    NotAdded,
    LoginBlocked,
    PauseRequested,
    Stopping { missing: usize },
    Saved,
    MissingHandoff,
    RepairTranscript,
    SaveBlocked,
    PauseBlocked,
    StopBlocked,
    SwitchBlocked,
    WaitingForQuota { wake: Option<i64>, expected: Option<i64> },
    Changed,
    Resumed,
    RestartBlocked,
    Finished,
}

/// How far back a tree's list reaches: its newest this many events of the kinds it shows.
/// Older ones are still kept, by the tree's retention alone; they just aren't listed.
pub const ACTIVITY_REACH: usize = 5_000;

/// The most items one [`crate::Request::ActivityList`] answers with.
pub const ACTIVITY_PAGE_MAX: u32 = 500;

/// What an item is about, which is also what the list filters by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// A file an agent sent the people of its tree.
    File,
    /// A pin added, changed or removed.
    Pin,
    /// An agent asks something of the person: an approval, a question, a decision.
    WantsYou,
    /// An agent stopped on a failure, ran out of quota or was cut off from the daemon, or
    /// a top-level agent waits for the person.
    Agent,
    /// A job that failed.
    Job,
    /// What a person did (sent an agent words, started, stopped or paused it, changed its
    /// settings or reminders, answered it, pressed a pin, changed the Status Board): listed
    /// for every person of the tree, their own come to them seen, and none is counted as
    /// new (the tab's count is what concerns the person). Sent to a reader of wire level 3
    /// and up ([`crate::WIRE_LEVEL`]).
    People,
    /// A kind this build doesn't know, from a newer daemon.
    #[serde(other)]
    Unknown,
}

/// Where pressing an item goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", rename_all = "snake_case")]
pub enum ActivityTarget {
    /// The file (Save, Open, Show in Folder).
    File { item_id: String },
    /// The Agent Pins tab, this pin shown.
    Pin { name: String },
    /// The agent's box, to answer.
    Approval { handle: String, approval_id: String },
    Question { handle: String, question_id: String },
    /// The Status Board, this entry shown.
    Decision { entry_id: String },
    /// The agent's terminal.
    Agent { handle: String },
    /// Status ▸ Jobs, this job shown.
    Job { job_id: String },
    /// The agent's Advanced… window, its Conversation section: the conversation it resumes
    /// to choose (ARMADA-HOST-20).
    Conversation { handle: String },
    /// Host update flow / Agent Screens tab (held, failed, needs helper, or completed catch-up).
    HostUpdate,
    #[serde(other)]
    Unknown,
}

/// What an item is now, as what it is about stands when it is listed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    #[default]
    Open,
    /// What it asked of the person is answered (or no longer asked).
    Answered,
    /// What it is about is gone: its file taken off the host, its pin removed.
    Removed,
    /// Its agent runs again now (an agent's stop, its quota run out).
    RunningAgain,
    /// Said as its event put it when it was written (an older build's, whose payload today's
    /// types can't read): how it stands now isn't known, and it offers nothing that would
    /// need what couldn't be read (its agent, where it names one).
    AsItStood,
    #[serde(other)]
    Unknown,
}

/// The sender named in an unknown-screen notice. Only the displayed
/// names belong here. The envelope can also hold account details.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivitySender {
    Person { name: Option<String> },
    Peer { name: String },
    Relayed { name: String, via: String },
    #[serde(other)]
    Unknown,
}

/// Parts of the line for a reader who speaks another language. The actor is
/// already on the item. Keep the subject here even if its agent is gone and
/// the row no longer has a target. New kinds fall back to the English line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivityWording {
    ShareExpired { item: String },
    ShareRefused { item: String, caller: String },
    Signed { repo: String, tag: String, role: String, item: String },
    HostUpdated { target: String, skills: bool, screens: bool, from: Option<String> },
    HostNeedsHelper { target: String },
    HostHeld { target: String, screens: Vec<String> },
    HostFailed { target: String, reason: String },
    CodexMenu { outcome: String },
    Settings {
        whose: crate::Whose,
        clauses: Vec<crate::BringsClause>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unread: Vec<crate::Unread>,
    },
    Waiting { excerpt: Option<String> },
    // The latest pending change can have a different writer than the indexed event.
    PinChanged { title: String, last: String, multiple: bool },
    FileSent { name: String, size: u64, note: Option<String> },
    PinAdded { title: String },
    PinRemoved { title: String },
    PinTransferred { title: String, from: String, to: String },
    PinSourceOff { title: String },
    PinSourceSet { title: String, command: String, seconds: u64, cwd: String },
    Question { prompt: String, dialog: Option<String> },
    ApprovalNeeded { summary: String, call: Option<String>, silent: bool },
    UnreadApproval { tool: Option<String>, call: String },
    PinAsked { title: String, waits: Option<crate::PinWaitsOn>, why: String },
    DecisionAsked { text: String },
    Quota { provider: String, menu: bool },
    CutOff { why: Option<String> },
    ExitAtStart { code: i64, first: String },
    Exited { code: i64 },
    Lost,
    ChooseConversation,
    UnknownScreen { kept: u64, tries: u64, sender: Option<ActivitySender>, excerpt: Option<String>, inspect: Option<String> },
    JobResult { name: String, status: crate::JobStatus, code: Option<i32> },
    JobAsking { name: String },
    Generic,
    AccountHold { hold: crate::AccountHold },
    Account { program: crate::CliKind, step: AccountStep },
    PortForwarded { port: u16, person: String },
    PortChanged { port: u16, person: String },
    PortStopped { port: u16, person: String },
    Pressed { action: String, title: String },
    Command { handle: String, text: String },
    Message { handle: String, text: String },
    Started { handle: String },
    Paused { handle: String },
    WindDown { handle: String },
    Approval { handle: String, label: String },
    Board { section: crate::BoardSection, text: String, removed: bool },
    Conversation { handle: String, fresh: bool },
    MadeProject { name: String, folder: String },
    RenamedProject { from: String, to: String },
    MovedProject { name: String, folder: String },
    AppliedManifest { name: String },
    MadeLead { handle: String, fork: bool },
    Resumed { handle: String },
    Stopped { handle: String },
    Removed { handle: String },
    Answered { handle: String },
    FoldPin { title: String, fold: Option<bool> },
    FoldPins { count: u64, fold: Option<bool> },
    FoldSection { title: String, section: String, fold: Option<bool> },
    FoldSections { title: String, count: u64, fold: Option<bool> },
    Acknowledged { title: String },
    Switched { handle: String, setting: String, on: bool },
    KeepGoingMessage { handle: String },
    ChangedSettings { handle: String, settings: Vec<String> },
    HeldCountdown { handle: String },
    AddedReminder { handle: String, text: String },
    EditedReminder { handle: String, text: String },
    RemovedReminder { handle: String, text: String },
    GaveReminder { handle: String, text: String },
    ChangedHarness { handle: String, from: String, from_model: Option<String>, entry: bool, to: String, to_model: Option<String> },
    Elevated { handle: String, minutes: u64, until: i64 },
    ResetElevation { handle: String, until: i64 },
    EndedElevation { handle: String },
    #[serde(other)]
    Unknown,
}

/// One item of a tree's Activity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityItem {
    /// The newest event it stands for (the list's order, and where its page goes on from).
    pub seq: u64,
    /// Every event it stands for: a pin changed again and again while unseen is one item.
    /// Marks are put on all of them.
    pub seqs: Vec<u64>,
    /// When its newest event was, and its oldest ("changed 37 times since 14:02").
    pub at_ms: i64,
    pub since_ms: i64,
    pub kind: ActivityKind,
    /// The agent whose doing it is, where an agent's.
    #[serde(default)]
    pub by: Option<String>,
    /// The person whose doing it is, where a person's (a pin set, a decision put on the
    /// board, from the app or `oa`): the "Who" of a row no agent made.
    #[serde(default)]
    pub person: Option<String>,
    /// How the host knew that person as they did it; none where the record doesn't say (one
    /// an older host wrote). Never told to an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_by: Option<crate::KnownBy>,
    /// Who answered what a Wants You item asked, where a person did (an approval, a question
    /// or a decision; none where Auto Approve answered, or the record doesn't say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<PersonNamed>,
    /// What happened, in a line.
    pub line: String,
    /// Absent on older hosts and where the event lacks the parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wording: Option<Box<ActivityWording>>,
    pub target: ActivityTarget,
    #[serde(default)]
    pub state: ActivityState,
    /// How many changes it stands for (a pin's; 1 for the rest).
    #[serde(default = "one")]
    pub count: u32,
    /// The person's marks (an agent is told neither).
    #[serde(default)]
    pub seen: bool,
    #[serde(default)]
    pub archived: bool,
    /// A file's item, while its file is on the host: what Save needs.
    #[serde(default)]
    pub file: Option<Delivery>,
}

fn one() -> u32 {
    1
}

/// A person a record names, and how the host knew them as they did what it says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonNamed {
    pub name: String,
    /// Never told to an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_by: Option<crate::KnownBy>,
}

/// A page of a tree's Activity, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityPage {
    pub items: Vec<ActivityItem>,
    /// Items the asking person hasn't seen, of every kind the list reaches (archived ones
    /// apart): the tab's count. 0 for an agent.
    pub unseen: u32,
    /// Of those asked for (their kinds, archived or not as asked): not seen, and all.
    pub unseen_here: u32,
    pub total: u32,
    /// There are older ones: asked for with `before_seq` the last item's `seq`.
    pub more: bool,
    /// The list is a person's: its items' marks and the counts of what isn't seen say
    /// something (an agent's has none).
    #[serde(default)]
    pub marked: bool,
    /// Asked for with `news_after`: the items not seen and not archived newer than that
    /// event, of every kind, newest first, at most [`NEWS_MAX`].
    #[serde(default)]
    pub news: Vec<ActivityItem>,
    /// The newest event the list reaches, of every kind: what `news_after` is asked from.
    #[serde(default)]
    pub newest: u64,
    /// The host is still reading its older history for Activity, once after an update: no
    /// item is listed until it has read it all (a list of part of it would leave out what
    /// is still asked of the person, and count pins' changes wrong).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<ActivityReading>,
    /// The tree's pins the asking person hasn't seen as they are: pinned, or changed, since
    /// they last looked (their items not seen and not archived; pins still there). The Pins
    /// tab's badge counts those `added`, marks each by its title, and showing them marks
    /// their `seqs` seen. The newest [`PINS_NEW_MOST`]. None for an agent, nor from an
    /// older daemon.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins_new: Vec<PinNew>,
}

/// The tool an approval asks about, as typed data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DetailTool {
    /// The harness's trust prompt for a folder (`FOLDER_TRUST_TOOL`).
    FolderTrust,
    /// A named harness tool (e.g. "Bash", "Edit").
    Named { name: String },
    #[serde(other)]
    Unknown,
}

/// Who answered a Wants You item, as typed data so the app words it in the person's language.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DetailAnsweredBy {
    /// A person (name and how the host knew them; `known_by` is stripped for agent callers).
    Person {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known_by: Option<crate::KnownBy>,
    },
    /// An agent, by its handle.
    Agent { handle: String },
    /// The daemon's Auto Approve policy.
    AutoApprove,
    /// A matching allow rule.
    AllowRule,
    #[serde(other)]
    Unknown,
}

/// What answered a Wants You item, as typed data so the app words it in the person's language.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DetailAnswer {
    /// Verbatim answer text or choice label from the person or harness.
    Text { text: String },
    /// Approval answered yes without a button label.
    Yes,
    /// Approval answered no without a button label.
    No,
    /// Approval answered by 1-based choice number when no label was kept.
    Choice { index: usize },
    /// Status Board decision dismissed (removed).
    Dismissed,
    /// Status Board decision moved to `section`.
    MovedTo { section: crate::BoardSection },
    /// Pin ask answered by pressing `action`.
    PinPressed { action: String },
    /// Pin ask acknowledged with Got It.
    GotIt,
    /// Agent's conversation prompt resolved by resuming `conversation`.
    ResumedConversation { conversation: String },
    /// Agent's conversation prompt resolved by starting a new conversation.
    NewConversation,
    #[serde(other)]
    Unknown,
}

/// One file attached to a sent message, as data (basename and size in bytes).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailAttachedFile {
    pub name: String,
    pub size: u64,
}

/// A person's press on a pin (`EventKind::PeerMessage` with `"pin"`): title, action, and
/// field values read from the owner's inbox message by `msg_id` (never duplicated in the
/// event payload). The app builds the heading in the person's language.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailPinPress {
    pub title: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<(String, String)>,
}

/// One secondary fact on an [`ActivityDetail`], as typed data so the app words it through the
/// catalogs in all 13 languages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DetailNote {
    Agent { handle: String },
    ToAgent { handle: String },
    ExitCode { code: i64 },
    LostOnRestart,
    Provider { provider: String },
    Folder { path: String },
    RunsEvery { secs: u64 },
    FilesAttached { count: u64 },
    AttachedFiles { files: Vec<DetailAttachedFile> },
    SentAsCommand,
    RemovedFromSection { section: crate::BoardSection },
    BoardSection { section: crate::BoardSection },
    Owner { owner: String },
    BoxTaller,
    ReadFromScreen,
    #[serde(other)]
    Unknown,
}

/// Structured detail for an unled agent holding kept messages behind an unknown screen
/// (`EventKind::DaemonNotice` with `unknown_screen_hold` and `no_lead`). `screen_tail` and
/// `first_words` are narrowed to the tree's lead and agents above `handle` for agent callers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailUnknownScreen {
    /// Stalled agent's handle (used for access narrowing).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub handle: String,
    /// Number of kept messages held behind the unknown screen.
    pub kept: u64,
    /// Last lines of the agent's screen when the stall was reported.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub screen_tail: String,
    /// True when the stalled agent's screen had no visible text (so the app words it through
    /// its language catalogs instead of sending a host-made English placeholder).
    #[serde(default, skip_serializing_if = "is_false")]
    pub screen_blank: bool,
    /// First words of the oldest held message.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub first_words: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Full preview detail for one Activity item ([`crate::Request::ActivityDetail`]): what the
/// list row leaves out (the whole words of an approval, question, decision, person's action
/// or agent event; what was answered; choices or options offered). Asked on demand when an
/// item is selected so listing and sorting stay light. Every daemon-originated fact is typed
/// data so the desktop app words it in the person's language through its catalogs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityDetail {
    /// The item's full verbatim words (prompt, message body, decision text, agent's last
    /// message), never cut to a single line or 240 characters, and never a host-made sentence.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    /// Structured pin press (title, action, and fields read from the owner's inbox message).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_press: Option<DetailPinPress>,
    /// Structured unknown-screen stall detail (kept count, screen tail, oldest message's first
    /// words), worded by the app through all 13 catalogs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_screen: Option<DetailUnknownScreen>,
    /// Tool an approval asks about, where present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<DetailTool>,
    /// Full command or tool input (for an approval or a pin's self-updating source).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Choices offered by an approval or options offered by a question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// What answered a Wants You item, as typed data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<DetailAnswer>,
    /// Who answered a Wants You item, as typed data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<DetailAnsweredBy>,
    /// When it was answered, ms since epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at_ms: Option<i64>,
    /// Secondary facts as typed data (rendered by the app in the person's language).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<DetailNote>,
}

/// An order a person chose for a tree's Activity ([`crate::Request::ActivityList`]'s
/// `sort`; none: newest first, the host's own). `up`: oldest first, A to Z. Items alike in
/// it go newest first either way; an item with no one under Who goes after those with
/// someone, either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivitySort {
    pub by: ActivitySortBy,
    pub up: bool,
}

/// What a tree's Activity is sorted by: the app's columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivitySortBy {
    /// When it happened: its newest event's place in the host's record.
    When,
    /// Who did it: the agent's handle, or the person's name as the host knows them.
    Who,
    /// What it is: its kind, in the order of the app's Show menu (files, pins, what wants
    /// the person, agents, jobs, what people did), then its line.
    What,
}

impl ActivitySort {
    /// Where item `a` goes against `b` in this order.
    pub fn cmp(self, a: &ActivityItem, b: &ActivityItem) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let turned = |o: Ordering| if self.up { o } else { o.reverse() };
        let newest = b.seq.cmp(&a.seq);
        match self.by {
            ActivitySortBy::When => turned(a.seq.cmp(&b.seq)),
            ActivitySortBy::Who => {
                fn who(i: &ActivityItem) -> Option<&str> {
                    i.by.as_deref().or(i.person.as_deref()).filter(|w| !w.is_empty())
                }
                match (who(a), who(b)) {
                    (Some(x), Some(y)) => turned(natural_cmp(x, y)),
                    (x, y) => x.is_none().cmp(&y.is_none()),
                }
                .then(newest)
            }
            ActivitySortBy::What => turned(kind_place(a.kind).cmp(&kind_place(b.kind)).then_with(|| natural_cmp(&a.line, &b.line))).then(newest),
        }
    }
}

/// A kind's place when sorted by what: the Show menu's order.
fn kind_place(kind: ActivityKind) -> u8 {
    match kind {
        ActivityKind::File => 0,
        ActivityKind::Pin => 1,
        ActivityKind::WantsYou => 2,
        ActivityKind::Agent => 3,
        ActivityKind::Job => 4,
        ActivityKind::People => 5,
        ActivityKind::Unknown => 6,
    }
}

/// Words in the order people expect: ignoring case, and runs of digits by their value
/// ("b-web2" before "b-web10"); alike otherwise, in plain order. (The kit's
/// `files::natural_cmp`, which the daemon, built with none of the kit, can't reach.)
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let run = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(&c) = it.peek().filter(|c| c.is_ascii_digit()) {
                        digits.push(c);
                        it.next();
                    }
                    digits.trim_start_matches('0').to_owned()
                };
                let (m, n) = (run(&mut x), run(&mut y));
                let o = m.len().cmp(&n.len()).then_with(|| m.cmp(&n));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// The most pins a page says are new to the person ([`ActivityPage::pins_new`]): the
/// newest. Each carries two events at most (its pinning and its run of changes, which
/// marked seen marks the run's older changes too), so all of them are marked at once
/// (`ActivityMark` takes [`ACTIVITY_REACH`]); those past them come on a page after.
pub const PINS_NEW_MOST: usize = 500;

/// A pin a person hasn't seen as it is ([`ActivityPage::pins_new`]): its name, whether
/// they haven't seen it pinned (else changed), and the events that, marked seen, say they
/// have.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinNew {
    pub name: String,
    #[serde(default)]
    pub added: bool,
    pub seqs: Vec<u64>,
}

/// How far a host has come reading its older history for Activity: events read, of how many.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityReading {
    pub read: u64,
    pub of: u64,
}

impl ActivityReading {
    /// How far, in whole percent: never 100 until it is all read.
    pub fn percent(&self) -> u64 {
        if self.read >= self.of { 100 } else { (self.read * 100 / self.of.max(1)).min(99) }
    }
}

/// The most items a page's `news` carries.
pub const NEWS_MAX: usize = 20;

/// What an event is to a tree's Activity, each with what it is about: kept by the daemon
/// with the event as it is written, and read by an app to know which events may change its
/// list ([`activity_of`]).
pub mod act {
    /// A file an agent sent: its item's id.
    pub const FILE: &str = "file";
    /// A pin made or removed, or its source set or taken off: its name.
    pub const PIN: &str = "pin";
    /// A pin's changes (counted a minute at a time): its name. A run of them is one item.
    pub const PIN_CHANGED: &str = "pin_changed";
    /// An approval, a question (their ids) or a decision (its entry's) asked of a person;
    /// an agent's conversation to choose (`conversation:` and its handle).
    pub const WANTS: &str = "wants";
    /// An agent stopped on a failure, lost as the daemon restarted, out of quota, or cut off
    /// from the daemon (its sockets gone for good): its handle.
    pub const AGENT: &str = "agent";
    /// A job that failed, or one a person asked for or ran again, ended; or one may be
    /// waiting at its terminal for an answer: its id.
    pub const JOB: &str = "job";
    /// An agent's turn's end: its handle (a top-level agent's is its "waiting for you").
    pub const IDLE: &str = "idle";
    /// What a person did: what it is about (the agent's handle; the approval's or the
    /// question's id, the board entry's, where it answered one).
    pub const PEOPLE: &str = "people";
}

/// What event `kind` of `handle` with `payload` is to a tree's Activity, and what it is
/// about; none where it is nothing to it (a clean exit, a job that succeeded).
pub fn activity_of(kind: crate::EventKind, handle: Option<&str>, payload: &serde_json::Value) -> Option<(&'static str, String)> {
    use crate::EventKind as K;
    let text = |key: &str| payload.get(key).and_then(|v| v.as_str()).filter(|v| !v.is_empty()).map(str::to_owned);
    match kind {
        K::FileSent => Some((act::FILE, text("item_id")?)),
        K::PinAdded | K::PinRemoved | K::PinSourceSet | K::PinSourceOff => Some((act::PIN, text("name")?)),
        K::PinChanged => Some((act::PIN_CHANGED, text("name")?)),
        K::DecisionAsked => Some((act::WANTS, text("entry_id")?)),
        K::PinAsked => Some((act::WANTS, format!("pin-ask:{}", text("ask_id")?))),
        K::ApprovalNeeded | K::QuestionNeeded => match text("kind")?.as_str() {
            "waiting_approval" => Some((act::WANTS, text("approval_id")?)),
            "waiting_question" | "queued_question" => Some((act::WANTS, text("question_id")?)),
            _ => None,
        },
        K::AgentExited => {
            let handle = handle?.to_owned();
            // (Lost as the daemon restarted: an agent stopped not of its own will. A clean end,
            // or one a person or a stop made (130 Ctrl-C, 143 SIGTERM), is no failure; nor a
            // terminal's end, a person's own shell.)
            if payload.get("terminal").and_then(|v| v.as_bool()) == Some(true) {
                return None;
            }
            if payload.get("reconciled_on_startup").and_then(|v| v.as_bool()) == Some(true) {
                return Some((act::AGENT, handle));
            }
            let code = payload.get("code").and_then(|v| v.as_i64())?;
            (!matches!(code, 0 | 130 | 143)).then_some((act::AGENT, handle))
        }
        // (Out of quota once: its harness's menu at the limit gone, or come again, while it
        // stays out of quota (`still`) is no second item.)
        K::StateChanged | K::DrainRequested if payload["account_step"].is_object() => {
            let key = handle.map_or_else(|| "account_step".into(), |h| format!("account_step:{h}"));
            Some((act::AGENT, key))
        }
        K::StateChanged => (text("kind").as_deref() == Some("quota_exhausted") && payload.get("still").and_then(|v| v.as_bool()) != Some(true))
            .then(|| handle.map(|h| (act::AGENT, h.to_owned())))
            .flatten(),
        // (A job's end is the person's news where it failed, or a person asked for it or ran
        // it again: one an agent asked for that passed is told to that agent alone. Quiet
        // (`--quiet`), only a failure is anyone's.)
        K::JobFinished => {
            let quiet = payload.get("quiet").and_then(|v| v.as_bool()) == Some(true);
            let persons = !quiet && (text("requested_by").is_some_and(|by| by.starts_with('@')) || text("rerun_by").is_some());
            (text("status").as_deref() == Some("failed") || persons).then(|| text("job_id").map(|id| (act::JOB, id))).flatten()
        }
        // (A job that may be waiting at its terminal for an answer: anyone's news, as a
        // failure is, once a spell. Writing again is none.)
        K::JobAsking => (payload.get("asking").and_then(|v| v.as_bool()) == Some(true)).then(|| text("job_id").map(|id| (act::JOB, id))).flatten(),
        K::AgentIdle => Some((act::IDLE, handle?.to_owned())),
        // (Its sockets gone for good: it runs on, and nothing of the daemon's reaches it till
        // a person starts it again. Its sockets made again, it is mended, and goes on: nothing.
        // A tree's notice of those cut off at once is theirs: each is its own item already.)
        K::CutOff => Some((act::AGENT, handle?.to_owned())),
        K::SocketsRemade | K::AgentsCutOff => None,
        // (What an agent's folder's settings, or the account's own Codex settings, bring,
        // told as it started (ARMADA-HOST-21): an item of its agent's, never one that wants
        // the person, keyed apart from its other items. Under `agent`, which lists already
        // reach: a list of its own would have every daemon make its index again.)
        K::FolderBringsChanged => Some((act::AGENT, format!("brings:{}", if text("whose").as_deref() == Some("account") { "account" } else { handle? }))),
        // (An agent's conversation to choose, a person's: the notice that marked it unsure,
        // not the one a tree's start passing over it said.)
        K::DaemonNotice if payload.get("conversation_to_choose").and_then(|v| v.as_bool()) == Some(true) && payload.get("passed_over").is_none() => {
            Some((act::WANTS, format!("conversation:{}", handle?)))
        }
        // (An agent with no lead holding kept messages behind an unknown screen: an item for
        // the person directing it. Agents with a lead keep this out of Activity.)
        K::DaemonNotice
            if payload.get("unknown_screen_hold").and_then(|v| v.as_bool()) == Some(true)
                && payload.get("no_lead").and_then(|v| v.as_bool()) == Some(true) =>
        {
            Some((act::AGENT, format!("unknown_screen:{}", handle?)))
        }
        // (A person's doing, where the daemon wrote it as one: `by_person` is only ever
        // written of a person's own request, never of an agent's or the daemon's.)
        K::PersonActed => Some((act::PEOPLE, text("about").or_else(|| handle.map(str::to_owned))?)),
        K::ApprovalResolved if text("by_person").is_some() => Some((act::PEOPLE, text("approval_id")?)),
        K::BoardUpdated if text("by_person").is_some() && payload.get("asks_decision").is_none() => Some((act::PEOPLE, text("entry_id")?)),
        K::AgentStarted if payload.get("terminal").and_then(|v| v.as_bool()) == Some(true) => None,
        // (A press on a pin that asked for the person answers its ask: `about` it.)
        K::PeerMessage if text("by_person").is_some() && text("about").is_some() => Some((act::PEOPLE, text("about")?)),
        K::PeerMessage | K::AgentStarted | K::DrainRequested if text("by_person").is_some() => Some((act::PEOPLE, handle?.to_owned())),
        // (A person's choice of an agent's conversation: by the key of what asked them to.)
        K::DaemonNotice if text("by_person").is_some() && payload.get("conversation_changed").and_then(|v| v.as_bool()) == Some(true) => {
            Some((act::PEOPLE, format!("conversation:{}", handle?)))
        }
        // (Host piece sync: held, failed, or missing helper asks the person; a completed
        // upgrade is one quiet item naming every piece that moved.)
        K::DaemonNotice if payload["account_operation"].is_string() => Some((act::AGENT, "account_operation".into())),
        K::DaemonNotice if payload.get("account_hold").is_some() => Some((act::AGENT, "account_hold".into())),
        K::DaemonNotice if matches!(text("host_update").as_deref(), Some("held" | "failed" | "needs_helper")) => {
            let kind = text("host_update")?;
            let target = text("target").unwrap_or_default();
            Some((act::WANTS, format!("host_update:{kind}:{target}")))
        }
        K::DaemonNotice if text("host_update").as_deref() == Some("updated") => {
            let target = text("target").unwrap_or_default();
            Some((act::AGENT, format!("host_update:updated:{target}")))
        }
        K::DaemonNotice if text("codex_rate_limit_menu").is_some() => Some((act::AGENT, format!("codex_rate_limit_menu:{}", handle?))),
        K::DaemonNotice if text("codex_filter_handover").as_deref() == Some("handover") => {
            Some((act::AGENT, format!("codex_filter_handover:{}", handle?)))
        }
        K::DaemonNotice if matches!(text("codex_filter_handover").as_deref(), Some("stopped" | "failed")) => {
            Some((act::WANTS, format!("codex_filter_handover:{}", handle?)))
        }
        K::DaemonNotice if text("port_change").is_some() => Some((act::AGENT, text("port_change")?)),
        K::DaemonNotice if text("vault_signature").is_some() => Some((act::AGENT, text("vault_signature")?)),
        K::DaemonNotice if text("vault_share_expired").is_some() || text("vault_share_refused").is_some() => {
            Some((act::AGENT, text("vault_share_expired").or_else(|| text("vault_share_refused"))?))
        }
        _ => None,
    }
}
