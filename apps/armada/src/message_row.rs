//! A bar that sends a message to an agent through the daemon: under an agent's terminal,
//! and a second tab's to use ([`MessageRow`], its words, its receipt).
//!
//! The Agent tab shows it under every agent's terminal, always (Ben, 2026-12-08: "let's
//! just always show the send message bar"); what is typed in the terminal itself is said
//! to be the person's by a prompt hook (ARMADA-HOST-1). It has two jobs (Ben, 2026-12-07). **It says
//! who sent it and from where:** a message is marked as the person's
//! (`MessageEnvelope::Human`: the daemon marks a person's message so, whatever is
//! claimed, and the menu that let one claim to be an agent is gone), and the agent is
//! told who and from where, in a line the daemon writes from the connection's own
//! identity and the bar's place ("[Message from ben, sent from Olo Agent Armada's Agent
//! tab]"). **It is the place to write that nothing arriving can disturb:** the terminal's
//! input box is the harness's, and a message arriving there lands in the middle of a
//! half-written line ("when you get messages coming in they mess with what i have
//! partially typed in the tui message area"). The bar's text is the app's own: nothing
//! the daemon or an agent does changes or sends it; each agent has its draft, kept while
//! another agent or tab is shown, across a reconnect and through an in-place reload; it
//! takes several lines (Return sends, Shift+Return starts a new line), growing to
//! [`MOST_LINES`] (or two-fifths of the tab) and then scrolling. A message is given at once where the agent waits,
//! between its steps where it is working, or kept in its inbox where it isn't running;
//! what became of it is said once, from the daemon's receipt, and goes when the person
//! types again. Nothing loses what a person wrote: what is sent leaves the field at once,
//! and comes back if the daemon didn't take it (the connection gone, a refusal, a receipt
//! that says it failed), with what was attached: into the field if that agent's draft is
//! there, else into its draft, before whatever was written since ([`ArmadaApp::give_back`]).
//!
//! **Status has one too** (Ben, 2026-12-08: "if i select an item … and then type something
//! in the bottom message bar it should provide the context of what i had selected to the
//! agent"): to the owner of what is selected there, else the project's lead; a draft a
//! project, whoever it goes to as the selection changes. It sends what is selected (the
//! view and the ids, `SentAbout`) and the daemon tells the agent what that is from its own
//! records, under who sent it; an owner that isn't an agent of the project is said, and
//! the message goes to the lead. With no lead either, Send is off and the hint says why.
//!
//! **And the Agent Pins tab** (Ben, 2026-12-08: "in case i want to send something about the
//! pins that isn't specific to one pin but when i send a message from there it should give
//! you context that i sent from the pins tab"): at the tab's foot, to the project's lead,
//! about the pins as a whole (no pin is chosen for it: `SentAbout::Pins`, and the daemon
//! names the pins the tab shows, from its own records, in its own words for the place); a
//! draft a project. With no lead, or one that is a command, Send is off and the hint says
//! so, in Status's words. Where the tab is short it gives way before a pin's box does
//! ([`PINS_BAR_LEAST`]); the picture drawn for a pin's agent is the pin's box alone, and
//! has none of it.
//!
//! **A harness's own command goes as typed.** One line beginning with "/" ("/compact",
//! "/model sonnet") is given to a harness as its own command, with no line before it (it
//! is one only as the first thing in its input): the daemon decides it, for a person's
//! message alone (`olo_armada_proto::is_own_command`). The status line says so as the line
//! is written, and the receipt after ("Given to builder as its own command.").

use std::collections::HashMap;

use olo_armada_proto::{DeliveryStatus, KeptBecause, SendReceipt};
use olo_kit::ScrollHandle;
use olo_kit::widgets::ScrollView;

use super::*;
use crate::attachments::{AttachFor, Attached, Attachments};

/// The most lines the bar grows to before it scrolls.
const MOST_LINES: usize = 5;
/// The pair of history arrow buttons (Earlier message, Later message), side by side.
const HISTORY_PAIR_W: f32 = 2.0 * m::CONTROL_HEIGHT;
/// The narrowest well width the bar keeps beside Attach…, Send and the history pair: under
/// this (the window's least width, or narrow layouts in long translations), the two history
/// buttons give way while the keyboard shortcuts and Edit menu items stay available.
const HISTORY_FIELD_MIN_W: f32 = 110.0;
/// How far outside its controls the bar's outline is drawn while files are dragged over it
/// (`olo_kit::dnd::taking`): its line two points wide, two points clear of them, inside the
/// room round the bar.
const DROP_OUT: f32 = 4.0;

/// The least the pins keep over the Agent Pins tab's bar: a pin's title, two lines of it and
/// its foot, in their well.
const PINS_KEEP: f32 = 120.0;

/// The least height of the Agent Pins tab with its bar: under it, the bar gives way and the
/// pins have the tab (its head, [`PINS_KEEP`], the bar a line and the gaps: 180 points; a
/// horizontal third of the smallest screen has less).
pub(crate) const PINS_BAR_LEAST: f32 = m::LABEL_ROW + m::STACK + PINS_KEEP + m::STACK + m::CONTROL_HEIGHT;

/// Which bar: each place that has one keeps its own field and drafts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageFrom {
    /// Under the agent's terminal, to the agent shown.
    Agent,
    /// At Status's foot, to the owner of what is selected there, else the lead.
    Status,
    /// At the Agent Pins tab's foot, to the project's lead, about the pins as a whole.
    Pins,
}

impl MessageFrom {
    /// Where the person sent it from, as the agent is told ("sent from …") by a daemon
    /// that doesn't read `about` (one that does says the place itself, with the view).
    fn place(self) -> &'static str {
        self.bar_place().place()
    }

    fn bar_place(self) -> olo_armada_proto::MessageBarPlace {
        match self {
            MessageFrom::Agent => olo_armada_proto::MessageBarPlace::Agent,
            MessageFrom::Status => olo_armada_proto::MessageBarPlace::Status,
            MessageFrom::Pins => olo_armada_proto::MessageBarPlace::Pins,
        }
    }
}

#[derive(Clone)]
pub enum MessageMsg {
    Typed(MessageFrom),
    Send(MessageFrom),
    /// What became of a message, in words, and whether that is a failure; what it sent (to
    /// record in history) when the daemon took it, or what it held, given back, when not.
    Said(MessageFrom, (String, bool), Result<SentRecord, Sending>),
    /// Step through this bar's sent message history: `-1` earlier, `+1` later.
    StepHistory(MessageFrom, i8),
    /// Past messages for this bar key loaded from the daemon on a worker thread.
    HistoryLoaded(MessageFrom, u64, u64, String, Option<Vec<olo_armada_proto::SentMessage>>),
}

/// What a send accepted by the daemon sent, recorded into this bar's history at once.
#[derive(Clone)]
pub struct SentRecord {
    key: String,
    text: String,
    files: u32,
}

/// Active cursor while stepping back and forth through a bar's sent message history.
#[derive(Clone)]
struct HistoryBrowse {
    /// Current entry index into `history[holds]` (`0` oldest .. `len - 1` newest).
    index: usize,
    /// What the person had typed in the field before stepping began, restored past the newest
    /// sent message.
    saved_draft: String,
}

/// A message on its way: whose draft it was, its words and what was attached.
#[derive(Clone)]
pub struct Sending {
    key: String,
    text: String,
    attached: Attachments,
}

/// What became of a send, as the worker found it.
enum Outcome {
    /// The daemon took it: what it did with it.
    Receipts(Vec<SendReceipt>),
    /// The daemon answered, and refused it.
    Refused(String),
    /// No answer came (the connection, the bridge, the daemon gone): it may have been
    /// taken or not.
    NoAnswer(String),
}

/// A bar's own: its field, each agent's draft, whose draft the field holds now, and what
/// the status line says of its last message (to take away when the person types again).
/// Files go with it ([`crate::attachments`]): what is attached is part of the draft, put by
/// and back with its text as another agent is shown, and taken as it is sent.
pub struct MessageRow {
    pub field: Child<TextField>,
    scroll: ScrollHandle,
    /// Each agent's draft but the one in the field, by [`MessageTo::key`].
    drafts: HashMap<String, String>,
    holds: Option<String>,
    said: Option<String>,
    attached: Attachments,
    /// Each agent's attached files but those of the draft in the field.
    parked: HashMap<String, Attachments>,
    /// A message's files being put on the host as it goes: how far.
    uploading: Option<crate::transfers::Progress>,
    /// Whom the bar named (its hint) when it was last drawn: whom Send writes to, whoever
    /// is shown, or selected, by the time it is handled.
    named: Option<MessageTo>,
    /// Why nobody is, where it names nobody: its hint's first words.
    nobody: Option<String>,
    /// What is dragged over it now: files it would attach (it outlines itself), or why it
    /// won't take what it is (said in its line).
    dragged: Option<Result<(), String>>,
    /// Why what was last dropped on it wasn't attached, said in its line until the person
    /// types, sends, attaches or drags something else over it.
    refused: Option<String>,
    /// Past messages sent by this person from this bar, oldest first, keyed by
    /// [`MessageTo::key`]. Source of truth is the daemon's `inbox` (`Request::MessageHistory`),
    /// with accepted sends appended here at once for zero-latency stepping.
    history: HashMap<String, Vec<olo_armada_proto::SentMessage>>,
    /// Connection generation for which each bar key's history was last asked of the daemon.
    history_asked: HashMap<String, u64>,
    /// Incremented on each locally recorded send for a bar key so a stale in-flight fetch
    /// does not overwrite a newer send.
    history_seq: HashMap<String, u64>,
    /// Active history browsing cursor for the bar key currently held in `holds`.
    browsing: Option<HistoryBrowse>,
    /// Edits made to recalled history entries (by index in `history[holds]`), kept while
    /// stepping within this bar until the bar is left or a message is sent.
    recalled_edits: HashMap<usize, String>,
    /// Fresh daemon history reply that arrived while the person was browsing this bar; kept
    /// aside and applied once browsing ends without asking the daemon again.
    pending_history: HashMap<String, Vec<olo_armada_proto::SentMessage>>,
}

impl MessageRow {
    /// With the drafts kept across an in-place reload (`save_state`).
    pub fn new(from: MessageFrom, drafts: HashMap<String, String>, cx: &mut Cx<ArmadaApp>) -> MessageRow {
        let scroll = ScrollHandle::new();
        let field = cx.new_view(|_| TextField::new().name("Message").multiline(true).pass_empty_up_down().scrolled_by(&scroll).hint("Message…"));
        cx.subscribe(&field, move |this: &mut ArmadaApp, ev: &TextFieldEvent, cx| match ev {
            TextFieldEvent::Entered => this.message(Msg::Message(MessageMsg::Send(from)), cx),
            TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(Msg::Message(MessageMsg::Typed(from)), cx),
        });
        MessageRow {
            field,
            scroll,
            drafts,
            holds: None,
            said: None,
            attached: Attachments::default(),
            parked: HashMap::new(),
            uploading: None,
            named: None,
            nobody: None,
            dragged: None,
            refused: None,
            history: HashMap::new(),
            history_asked: HashMap::new(),
            history_seq: HashMap::new(),
            browsing: None,
            recalled_edits: HashMap::new(),
            pending_history: HashMap::new(),
        }
    }

    /// Every agent's draft, the one in the field too: what an in-place reload keeps.
    pub fn drafts(&self, cx: &Cx<ArmadaApp>) -> HashMap<String, String> {
        let mut drafts = self.drafts.clone();
        let text = self.field.read(cx).text();
        if let Some(holds) = &self.holds
            && !text.is_empty()
        {
            drafts.insert(holds.clone(), text.to_owned());
        }
        drafts
    }
}

/// Who a message goes to: the agent's tree, its handle, and its program (whose turns
/// and steps differ); and on which host, which its draft is kept by. With what it is said
/// to be about (Status's selection).
#[derive(Clone)]
pub struct MessageTo {
    pub host: String,
    pub tree_id: String,
    pub handle: String,
    pub cli: CliKind,
    pub about: Option<olo_armada_proto::SentAbout>,
}

impl MessageTo {
    /// Its draft's key: the same agent on another host is another agent.
    fn key(&self) -> String {
        format!("{}\u{1f}{}\u{1f}{}", self.host, self.tree_id, self.handle)
    }
}

impl ArmadaApp {
    fn message_row(&self, from: MessageFrom) -> &MessageRow {
        match from {
            MessageFrom::Agent => &self.agent_message,
            MessageFrom::Status => &self.status_message,
            MessageFrom::Pins => &self.pins_message,
        }
    }

    fn message_row_mut(&mut self, from: MessageFrom) -> &mut MessageRow {
        match from {
            MessageFrom::Agent => &mut self.agent_message,
            MessageFrom::Status => &mut self.status_message,
            MessageFrom::Pins => &mut self.pins_message,
        }
    }

    /// The draft the bar holds now, by its key: the agent shown's; Status's and the Pins
    /// tab's, the project's.
    fn draft_key(&self, from: MessageFrom) -> Option<String> {
        let host = self.connected_host_id.clone().unwrap_or_default();
        match from {
            MessageFrom::Agent => self.current_agent().map(|agent| MessageTo { host, tree_id: agent.tree_id, handle: agent.handle, cli: agent.cli, about: None }.key()),
            MessageFrom::Status | MessageFrom::Pins => self.active_tree.as_ref().map(|tree| format!("{host}\u{1f}{tree}\u{1f}")),
        }
    }

    /// What the bar says of its field while the field is so: a harness's own command
    /// ("/compact") is given as typed, with nothing before it. Worked out as the status
    /// line is drawn, from the field and whom it writes to, so it is there exactly while it
    /// is true: set as the toast, it stood over the line after the words had changed and
    /// went with any other words said.
    pub(crate) fn command_hint(&self, from: MessageFrom, cx: &Cx<Self>) -> Option<String> {
        let text = self.message_row(from).field.read(cx).text().trim().to_owned();
        let to = self.message_row(from).named.as_ref().filter(|to| to.cli != CliKind::Command && olo_armada_proto::is_own_command(&text))?;
        let command = text.split_whitespace().next().unwrap_or_default();
        Some(olo_kit::tr!("“{}” goes to {} as its own command, as typed.", command, to.handle).to_owned())
    }

    /// The agent whose draft the field holds: the one the bar named (its hint) when it was
    /// last drawn, whoever is shown by the time a Send is handled.
    /// Whose draft the bar holds (its key) and what that agent runs.
    pub(crate) fn draft_owner_of(&self, from: MessageFrom) -> Option<(String, CliKind)> {
        let row = self.message_row(from);
        Some((row.holds.clone()?, row.named.as_ref()?.cli))
    }

    /// What is attached to the draft in the bar.
    pub(crate) fn message_attached(&self, from: MessageFrom) -> &Attachments {
        &self.message_row(from).attached
    }

    /// `files` attached to the draft of `key`: the bar's, where it holds that one; else
    /// kept with it.
    pub(crate) fn message_attach(&mut self, from: MessageFrom, key: &str, files: Vec<Attached>) {
        let row = self.message_row_mut(from);
        if row.holds.as_deref() == Some(key) {
            row.attached.add(files, usize::MAX);
        } else {
            row.parked.entry(key.to_owned()).or_default().add(files, usize::MAX);
        }
    }

    /// The `i`th file attached to the draft in the bar, taken off.
    pub(crate) fn message_detach(&mut self, from: MessageFrom, i: usize) {
        self.message_row_mut(from).attached.remove(i);
    }

    pub(crate) fn message_uploading(&self, from: MessageFrom) -> bool {
        self.message_row(from).uploading.is_some()
    }

    pub(crate) fn message_upload_progress(&self, from: MessageFrom) -> Option<crate::transfers::Progress> {
        self.message_row(from).uploading.clone()
    }

    pub(crate) fn message_upload_told(&mut self, from: MessageFrom, progress: crate::transfers::Progress) {
        let row = self.message_row_mut(from);
        // (Told only while it goes: a late word after its end isn't a new one.)
        if row.uploading.is_some() {
            row.uploading = Some(progress);
        }
    }

    /// The field holds the draft of `key` (the agent the bar writes to; Status's project):
    /// what was written to another is put by, and this one's put back (Telegram's way with a
    /// chat's). Leaving a bar clears its active history browsing cursor and recalled-message
    /// edits while keeping whatever text is in the field as that bar's draft.
    fn message_draft_for(&mut self, from: MessageFrom, key: String, cx: &mut Cx<Self>) {
        if self.message_row(from).holds.as_deref() == Some(key.as_str()) {
            return;
        }
        let text = self.message_row(from).field.read(cx).text().to_owned();
        let row = self.message_row_mut(from);
        row.browsing = None;
        row.recalled_edits.clear();
        if let Some(was) = row.holds.as_deref().map(str::to_owned) {
            Self::apply_pending_history(row, &was);
        }
        let draft = match row.holds.replace(key.clone()) {
            Some(was) => {
                if !text.is_empty() {
                    row.drafts.insert(was.clone(), text);
                }
                let files = row.attached.take();
                if !files.is_empty() {
                    row.parked.insert(was, files);
                }
                Some(row.drafts.remove(&key).unwrap_or_default())
            }
            // (The first agent shown: what is in the field stays, unless it has a draft
            // kept for it, through a reload.)
            None => row.drafts.remove(&key),
        };
        row.attached = row.parked.remove(&key).unwrap_or_default();
        if let Some(draft) = draft {
            self.message_row(from).field.update(cx, move |f, cx| {
                f.set_text(draft, cx);
                f.caret_to_end(cx);
            });
        }
    }

    /// Apply a daemon history reply that arrived while browsing `key`, once browsing ends.
    fn apply_pending_history(row: &mut MessageRow, key: &str) {
        if let Some(items) = row.pending_history.remove(key) {
            row.history.insert(key.to_owned(), items);
            if row.holds.as_deref() == Some(key) {
                row.recalled_edits.clear();
            }
        }
    }

    /// Clear cached history-asked marks on every bar (on Refresh) so the next draw asks the
    /// daemon for fresh history.
    pub(crate) fn clear_message_history_asked(&mut self) {
        for from in [MessageFrom::Agent, MessageFrom::Status, MessageFrom::Pins] {
            self.message_row_mut(from).history_asked.clear();
        }
    }

    /// Fetch this bar key's sent message history from the daemon once per connection, off the
    /// UI thread.
    fn ensure_message_history(&mut self, from: MessageFrom, key: &str, cx: &mut Cx<Self>) {
        let Some(conn) = self.conn.clone() else { return };
        if !self.status.as_ref().is_some_and(|s| s.message_history) {
            return;
        }
        let generation = self.connect_generation;
        if self.message_row(from).history_asked.get(key).copied() == Some(generation) {
            return;
        }
        let Some(tree_id) = self.active_tree.clone() else { return };
        let handle = match from {
            MessageFrom::Agent => {
                let Some(agent) = self.current_agent() else { return };
                if agent.tree_id != tree_id {
                    return;
                }
                Some(agent.handle)
            }
            MessageFrom::Status | MessageFrom::Pins => None,
        };
        let row = self.message_row_mut(from);
        row.history_asked.insert(key.to_owned(), generation);
        let seq = row.history_seq.get(key).copied().unwrap_or(0);
        let key_owned = key.to_owned();
        let req = Request::MessageHistory { tree_id, place: from.bar_place(), handle, limit: Some(olo_armada_proto::MESSAGE_HISTORY_MAX as u32) };
        cx.work(
            move || match conn.call_reply(req) {
                Ok(reply) if reply.ok => match reply.data {
                    Some(ResponseData::MessageHistory(items)) => Some(items),
                    _ => None,
                },
                _ => None,
            },
            move |items| Msg::Message(MessageMsg::HistoryLoaded(from, generation, seq, key_owned, items)),
        );
    }

    /// Whether bar `from` can step earlier (`dir < 0`) or later (`dir > 0`) in its history.
    pub(crate) fn can_step_history(&self, from: MessageFrom, dir: i8) -> bool {
        let Some(key) = self.draft_key(from) else { return false };
        let row = self.message_row(from);
        let entries = row.history.get(&key).map_or(&[][..], Vec::as_slice);
        if entries.is_empty() {
            return false;
        }
        let browsing = row.browsing.as_ref().filter(|_| row.holds.as_deref() == Some(key.as_str()));
        if dir < 0 {
            match browsing {
                None => true,
                Some(b) => b.index > 0,
            }
        } else if dir > 0 {
            browsing.is_some()
        } else {
            false
        }
    }

    /// Step earlier (`dir < 0`) or later (`dir > 0`) through the bar's sent message history.
    /// Only fills and focuses the field; sends nothing and changes nothing on the host.
    pub(crate) fn step_history(&mut self, from: MessageFrom, dir: i8, cx: &mut Cx<Self>) {
        let Some(key) = self.draft_key(from) else { return };
        self.message_draft_for(from, key.clone(), cx);
        let current_text = self.message_row(from).field.read(cx).text().to_owned();
        let row = self.message_row_mut(from);
        let Some(entries) = row.history.get(&key) else { return };
        if entries.is_empty() {
            return;
        }
        let len = entries.len();
        let next_text = if dir < 0 {
            match &mut row.browsing {
                None => {
                    let idx = len - 1;
                    row.browsing = Some(HistoryBrowse { index: idx, saved_draft: current_text });
                    row.recalled_edits.get(&idx).cloned().unwrap_or_else(|| entries[idx].text.clone())
                }
                Some(b) => {
                    if b.index == 0 {
                        return;
                    }
                    if current_text != entries[b.index].text {
                        row.recalled_edits.insert(b.index, current_text);
                    } else {
                        row.recalled_edits.remove(&b.index);
                    }
                    b.index -= 1;
                    row.recalled_edits.get(&b.index).cloned().unwrap_or_else(|| entries[b.index].text.clone())
                }
            }
        } else if dir > 0 {
            let Some(mut b) = row.browsing.take() else { return };
            if b.index < len && current_text != entries[b.index].text {
                row.recalled_edits.insert(b.index, current_text);
            } else {
                row.recalled_edits.remove(&b.index);
            }
            if b.index + 1 < len {
                b.index += 1;
                let text = row.recalled_edits.get(&b.index).cloned().unwrap_or_else(|| entries[b.index].text.clone());
                row.browsing = Some(b);
                text
            } else {
                Self::apply_pending_history(row, &key);
                b.saved_draft
            }
        } else {
            return;
        };
        row.refused = None;
        self.message_row(from).field.update(cx, move |f, cx| {
            f.set_text(next_text, cx);
            f.caret_to_end(cx);
        });
        self.message_row(from).field.focus(cx);
        cx.invalidate();
    }

    /// Record a message accepted by the daemon into this bar's cached history, collapsing
    /// consecutive identical texts and bounding to [`olo_armada_proto::MESSAGE_HISTORY_MAX`].
    fn record_sent_history(&mut self, from: MessageFrom, sent: SentRecord) {
        if sent.text.trim().is_empty() {
            return;
        }
        let row = self.message_row_mut(from);
        row.pending_history.remove(&sent.key);
        *row.history_seq.entry(sent.key.clone()).or_insert(0) += 1;
        let same_bar = row.holds.as_deref() == Some(sent.key.as_str());
        let list = row.history.entry(sent.key).or_default();
        if let Some(last) = list.last_mut().filter(|last| last.text == sent.text) {
            last.files = sent.files;
        } else {
            list.push(olo_armada_proto::SentMessage { text: sent.text, files: sent.files });
            if list.len() > olo_armada_proto::MESSAGE_HISTORY_MAX {
                let over = list.len() - olo_armada_proto::MESSAGE_HISTORY_MAX;
                list.drain(..over);
                if same_bar {
                    if let Some(b) = &mut row.browsing {
                        b.index = b.index.saturating_sub(over);
                    }
                    row.recalled_edits = row.recalled_edits.drain().filter_map(|(i, t)| i.checked_sub(over).map(|j| (j, t))).collect();
                }
            }
        }
    }

    /// The bar: the field (its hint naming the agent and who writes), Send; `avail_w`
    /// wide, the page's own width ([`ArmadaApp::page_insets`] off the width the page is
    /// told), no taller than `most_h` (a line at least); `short`, in a tab whose cards fold to
    /// a line, with no line over it. With how tall it is. (Given the told width, 16 points
    /// more than the page's own where the tabs' panel is round it, it counted its lines that
    /// much wider than its field is drawn beside the well's bar: a line short, and the well
    /// scrolled it out of sight, found-6.)
    pub(crate) fn build_message_row(&mut self, cx: &mut Cx<Self>, from: MessageFrom, avail_w: f32, most_h: f32, short: bool) -> (Element, f32) {
        let Some(key) = self.draft_key(from) else { return (div().into_element(), 0.0) };
        self.message_draft_for(from, key.clone(), cx);
        self.ensure_message_history(from, &key, cx);
        let (to, not_here, command, selected) = match from {
            MessageFrom::Agent => (
                self.current_agent().map(|agent| MessageTo { host: self.connected_host_id.clone().unwrap_or_default(), tree_id: agent.tree_id, handle: agent.handle, cli: agent.cli, about: None }),
                None,
                false,
                0,
            ),
            MessageFrom::Status => {
                let crate::board::StatusTo { to, not_here, command, selected } = self.status_addressed();
                (to, not_here, command, selected)
            }
            // (The lead: it is about the pins as a whole, which the daemon names.)
            MessageFrom::Pins => {
                let host = self.connected_host_id.clone().unwrap_or_default();
                let lead = self.project_lead().map(|a| MessageTo { host, tree_id: a.tree_id.clone(), handle: a.handle.clone(), cli: a.cli, about: Some(olo_armada_proto::SentAbout::Pins) });
                (lead, None, false, 0)
            }
        };
        // (With nobody to write to, why: the hint's words, longest first; Attach… says the
        // first too, and so does a drop of files.)
        let nobody = to.is_none().then(|| match self.project_command_lead() {
            Some(lead) => vec![
                olo_kit::tr!("{}, the project’s lead, is a command, not an agent: it takes no messages.", lead.handle).to_owned(),
                olo_kit::tr!("{} is a command: it takes no messages", lead.handle).to_owned(),
            ],
            None => {
                let launch = olo_kit::words::menu_path(&["Project", "Launch Lead Agent…"]);
                vec![olo_kit::tr!("No lead to message in this project: {} starts one.", launch).to_owned(), olo_kit::tr!("No lead to message in this project").to_owned()]
            }
        });
        let row = self.message_row_mut(from);
        row.named = to.clone();
        row.nobody = nobody.as_ref().map(|hints| hints[0].clone());
        let handle = to.as_ref().map_or("", |to| to.handle.as_str());
        let me = self.config.user.handle.clone();
        let refused = to.as_ref().is_some_and(|to| self.agents.iter().any(|a| a.tree_id == to.tree_id && a.handle == to.handle && a.refused.is_some()));
        // (The text's room: the field less Send, the Attach button where there is one, the
        // gaps, its margins and the well's sides (two device lines each, as the kit's scroll
        // view draws them). Not the well's bar: the well scrolls, and shows its bar, only
        // where the lines are more than it has room for, and is as tall as it can be then.
        // Counted with the bar, a message whose last line ended in its 14 points had a line
        // more than its words, empty; counted without it while the bar could come, the
        // field, as tall as its lines at the width it had the frame before, ran a line past
        // the well every other frame, and the bar came and went with it.)
        let scale = cx.scale_factor();
        let side = 2.0 * style::line_pixels(scale) / scale;
        let attach = self.attach_button(AttachFor::Bar(from), cx);
        let send_only_w = olo_kit::widgets::button_width("Send", false);
        let attach_w_with_gap = attach.as_ref().map_or(0.0, |(_, w)| w + m::TIGHT);
        let with_history_well_w = avail_w - send_only_w - m::TIGHT - attach_w_with_gap - HISTORY_PAIR_W - m::TIGHT;
        let show_history = with_history_well_w >= HISTORY_FIELD_MIN_W;
        let history_w_with_gap = if show_history { HISTORY_PAIR_W + m::TIGHT } else { 0.0 };
        let well_w = avail_w - send_only_w - m::TIGHT - attach_w_with_gap - history_w_with_gap;
        let text_w = (well_w - 2.0 * m::TIGHT - 2.0 * side).max(80.0);
        let can_back = self.can_step_history(from, -1);
        let can_forward = self.can_step_history(from, 1);
        // Its hint, the longest that fits whole: to whom, and that it goes with the
        // sender's name (Ben: every road "supply the context of who sent it"). (Shown in a
        // field with nothing in it: a line, never scrolled.)
        let fits = |text: &String| f32::from(style::text_width(SharedString::from(text.clone()), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) <= text_w;
        // (Status's names what is selected only where the daemon tells the agent what it
        // is; with nobody to write to, why.)
        let about_said = selected > 0 && self.status.as_ref().is_some_and(|s| s.sent_about);
        let pins_said = from == MessageFrom::Pins && self.status.as_ref().is_some_and(|s| s.sent_about);
        // (A lead that is a command is there, and takes no messages: no lead to start.)
        let hints = if let Some(nobody) = nobody {
            nobody
        } else if pins_said {
            vec![olo_kit::tr!("Message {} about the pins: it’s told which this tab shows…", handle), olo_kit::tr!("Message {} about the pins…", handle), olo_kit::tr!("Message {}…", handle)]
        } else if about_said {
            vec![olo_kit::tr!("Message {} about what’s selected: it’s told what that is…", handle), olo_kit::tr!("Message {} about what’s selected…", handle), olo_kit::tr!("Message {}…", handle)]
        } else if me.is_empty() {
            vec![olo_kit::tr!("Message {}…", handle)]
        } else {
            vec![olo_kit::tr!("Message {} as {}: it’s told who wrote and from where…", handle, me), olo_kit::tr!("Message {} as {}…", handle, me), olo_kit::tr!("Message {}…", handle)]
        };
        let hint = hints.iter().find(|hint| fits(hint)).or(hints.last()).cloned().unwrap_or_default();
        let row = self.message_row(from);
        row.field.update(cx, |f, cx| f.set_hint(hint, cx));
        // (Where the keyboard is now: the field's own `is_focused` is where its body last found
        // it, and the window's body is built before the field's, so the ring stayed round a bar
        // a press on the terminal had taken the keyboard from.)
        let focused = row.field.is_focused(cx);
        let field = row.field.read(cx);
        let has_text = !field.text().trim().is_empty();
        // (As tall as its lines, to a few, then scrolled. One line is a control's height,
        // Send's, its top and bottom on Send's at every scale; each line more adds a line. Its
        // first line stands on Send's baseline: a button centres its capitals, on the device
        // pixel nearest; a field of lines sets each as a paragraph, its ascent and descent
        // (as shaped) centred in the line, on the pixel at or above
        // (`style::paragraph_baseline`). So the room above it, inside the well's sides, is
        // what puts the one on the other, in whole device pixels. A fixed half gap above and
        // below made one line half a point taller than Send at 2×, its words a pixel above
        // Send's; sides taken as two points put them a pixel below at 1.5×, where they are
        // two device pixels.)
        let size = style::PLAIN_SIZE;
        let line_h = f32::from(TextField::line_height_for(scale, size));
        let room_for = (((most_h - m::CONTROL_HEIGHT) / line_h).floor().max(0.0) as usize + 1).min(MOST_LINES);
        let rows = field.rows_at(px(text_w)).max(1);
        let scrolls = rows > room_for;
        let lines = rows.min(room_for);
        let label_baseline = ((m::CONTROL_HEIGHT / 2.0 + size * style::CAP_HEIGHT / 2.0) * scale).round();
        // (The line as the field shapes it: its ascent and descent as drawn, not the
        // font's nominal ones.)
        let shaped = {
            let run = olo_kit::TextRun {
                len: 1,
                font: style::ui_font(olo_kit::FontWeight::NORMAL),
                color: olo_kit::Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
                size: None,
            };
            olo_kit::thread_text_system().shape_line(SharedString::from("H"), px(size), &[run], None)
        };
        let middle = (line_h + f32::from(shaped.ascent) - f32::from(shaped.descent)) / 2.0;
        let line_baseline = ((middle * scale * 64.0).round() / 64.0).floor();
        let room = (m::CONTROL_HEIGHT - 2.0 * side - line_h).max(0.0);
        let above = ((label_baseline - line_baseline) / scale - side).clamp(0.0, room);
        let field_h = (lines - 1) as f32 * line_h + m::CONTROL_HEIGHT;
        let p = theme::palette();
        // (The room above and below the lines is the well's, outside what scrolls: inside
        // it, a line scrolled up left its feet showing above the first line shown.)
        // (And the window's body built again when the keyboard comes into the field or leaves
        // it, so the ring follows it. Plain Up in an empty field steps back into history;
        // once the field has text, TextField takes plain Up/Down for caret movement while
        // Option+Up/Down (the Edit menu's shortcuts) step history from any line.)
        let field_box = div()
            .px(px(m::TIGHT))
            .on_focus_changed(cx.listener(|_: &mut ArmadaApp, _: &bool, cx| cx.invalidate()))
            .on_key_down(cx.listener(move |app: &mut ArmadaApp, e: &olo_kit::KeyDownEvent, cx| {
                let k = &e.keystroke;
                if k.key == "up" && !k.modifiers.modified() && app.message_row(from).field.read(cx).text().is_empty() && app.can_step_history(from, -1) {
                    app.message(Msg::Message(MessageMsg::StepHistory(from, -1)), cx);
                    cx.stop_propagation();
                }
            }))
            .child(&row.field);
        let well = ScrollView::new(&row.scroll).vertical(scrolls).auto_hide(true).focused(focused).background(p.document_background).margin(above, room - above).child(field_box);
        let me = if me.is_empty() { olo_kit::tr!("you").to_owned() } else { me };
        // (With nobody to write to, why: the hint's own words, whole.)
        let tip = if to.is_none() {
            hints[0].clone()
        } else if to.as_ref().is_some_and(|to| to.cli == CliKind::Codex) {
            olo_kit::tr!(
                "{} is told it’s from {}, sent from this tab: typed in now if it’s waiting, after its turn if it’s working, kept in its inbox if it isn’t running. What you write here is yours alone: nothing arriving in the terminal changes it. Shift+Return starts a new line.",
                handle,
                me
            )
        } else {
            olo_kit::tr!(
                "{} is told it’s from {}, sent from this tab: typed in now if it’s waiting, after its step if it’s working, kept in its inbox if it isn’t running. What you write here is yours alone: nothing arriving in the terminal changes it. Shift+Return starts a new line.",
                handle,
                me
            )
        };
        // (Files alone are a message too: the agent is told whose they are and where.)
        let has_files = !row.attached.files().is_empty() && row.uploading.is_none();
        let send = Button::new("Send").enabled(to.is_some() && (has_text || has_files)).tip(tip).on_click(cx.msg(Msg::Message(MessageMsg::Send(from))));
        // (Where auto mode refused the agent it is to, and the person turns to it, the
        // keyboard in it or words or files in it: a line over it, that a message won't let
        // it go on and the go-ahead typed in its terminal will (Ben, 2026-12-08, "Type in Its
        // Terminal"). Gone as the refusal is put away, its next turn begun. In a short tab,
        // never: the refused card's line says it there, where it has room; this one ran Send
        // past the tab's foot in a horizontal third.)
        // (Status's, where the owner of what is selected isn't an agent of the project, or
        // is a command: that the message goes to the lead instead, while the person writes
        // it. With nobody to write to, why Send is off, the hint gone as they write.)
        let typing = !short && (focused || has_text || has_files);
        let over = match (&not_here, &to) {
            _ if refused && typing => Some(olo_kit::tr!("{} is stopped by auto mode: a message won’t let it go on. Type the go-ahead in its terminal.", handle)),
            (Some(owner), Some(lead)) if typing && command => Some(olo_kit::tr!("{} is a command and takes no messages: this goes to its lead, {}.", owner, lead.handle)),
            (Some(owner), Some(lead)) if typing => Some(olo_kit::tr!("{} isn’t an agent of this project: this goes to its lead, {}.", owner, lead.handle)),
            (_, None) if typing && (has_text || has_files) => hints.first().cloned(),
            _ => None,
        };
        // (What is dragged over it that it won't take, or what was dropped on it and wasn't
        // attached: why, over the rest, while it is so.)
        let over = match (&row.dragged, &row.refused) {
            (Some(Err(why)), _) | (_, Some(why)) => Some(why.clone()),
            _ => over,
        };
        let taking = matches!(row.dragged, Some(Ok(())));
        let over_h = over.as_ref().map_or(0.0, |words| {
            let width = f32::from(style::text_width(SharedString::from(words.clone()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
            let room = (avail_w - m::LABEL_ROW - m::TIGHT).max(1.0);
            (width / room).ceil().max(1.0) * m::LABEL_ROW + m::TIGHT
        });
        let stopped = over.map(|words| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(m::TIGHT))
                .w_full()
                .child(div().flex().items_center().h(px(m::LABEL_ROW)).child(status_mark_el(StatusMark::Warning, p.panel_background)))
                .child(div().flex_1().min_w_0().child(StringView::new(words).small(true).wrap(true)))
        });
        let recalled_files = if !short {
            row.browsing.as_ref().and_then(|b| row.history.get(&key)?.get(b.index)).map_or(0, |entry| entry.files)
        } else {
            0
        };
        let files_note = (recalled_files > 0).then(|| {
            olo_kit::words::count(
                u64::from(recalled_files),
                "This message had 1 file attached; only its words are filled in.",
                "This message had {n} files attached; only its words are filled in.",
            )
        });
        let files_note_h = files_note.as_ref().map_or(0.0, |words| {
            let width = f32::from(style::text_width(SharedString::from(words.clone()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
            (width / avail_w.max(1.0)).ceil().max(1.0) * m::LABEL_ROW + m::TIGHT
        });
        let files_line = files_note.map(|words| div().w_full().child(StringView::new(words).small(true).dim(true).wrap(true)));
        let attachments = self.attachments_row(AttachFor::Bar(from), avail_w, cx);
        let attached_h = if attachments.is_some() { m::LABEL_ROW + m::TIGHT } else { 0.0 };
        let history_buttons = show_history.then(|| {
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .child(ArrowButton::back("Earlier message").enabled(can_back).on_click(cx.msg(Msg::Message(MessageMsg::StepHistory(from, -1)))))
                .child(ArrowButton::on("Later message").enabled(can_forward).on_click(cx.msg(Msg::Message(MessageMsg::StepHistory(from, 1)))))
        });
        let line = div()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(m::TIGHT))
            .w_full()
            .children(attach.map(|(button, _)| button))
            .children(history_buttons)
            .child(div().flex_1().min_w_0().h(px(field_h)).child(well))
            .child(send);
        // (Files dropped anywhere on it are attached: on its field, on Attach… or Send, on what
        // is attached, in the gaps between. While what it takes is dragged over it, it outlines
        // itself, as the kit's drop targets do, a little outside its controls; what it won't
        // take, it says why in its line, at once and, dropped, until the person goes on.)
        let bar = div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(m::TIGHT))
            .w_full()
            .flex_shrink_0()
            .children(stopped)
            .children(files_line)
            .children(attachments)
            .child(line)
            .children(taking.then(|| olo_kit::dnd::taking(DROP_OUT)))
            .on_drop(cx.msg_with(move |paths: &olo_kit::ExternalPaths| Msg::Attach(crate::attachments::AttachMsg::Dropped(AttachFor::Bar(from), paths.paths().to_vec()))))
            .on_hover(cx.listener(move |app: &mut ArmadaApp, over: &bool, cx| {
                let offer = over.then(|| cx.drop_offer().cloned()).flatten();
                app.bar_dragged_over(from, offer, cx);
            }));
        (bar.into_element(), field_h + over_h + files_note_h + attached_h)
    }

    /// Why the bar takes no files now, in its words (None: it takes them): Attach… is off
    /// for it and its tip says it, and so does the bar's line for files dropped on it.
    pub(crate) fn bar_refuses_files(&self, from: MessageFrom) -> Option<String> {
        let row = self.message_row(from);
        let Some(to) = &row.named else { return Some(row.nobody.clone().unwrap_or_default()) };
        if self.conn.is_none() {
            return Some(olo_kit::tr!("Not connected to olo-armadad.").to_owned());
        }
        if !self.status.as_ref().is_some_and(|s| s.message_files) {
            return Some(olo_kit::tr!("This host’s Olo Agent Armada is older: to send files with a message, update it with {}.", olo_kit::words::menu_path(&["Armada", "Set Up This Host Again…"])));
        }
        if to.cli == CliKind::Command {
            return Some(olo_kit::tr!("A program is given your words alone: files go with a message to an agent.").to_owned());
        }
        if self.message_uploading(from) {
            return Some(olo_kit::tr!("The last message’s files are still being put in the agent’s folder. Attach more once they are.").to_owned());
        }
        None
    }

    /// What is dragged over the bar as its pointer comes over it (`offer`: what is dragged,
    /// none for the pointer alone) or leaves (none): files it would attach outline it, and
    /// anything else is said, with why, in its line. (A drag of this program's own isn't
    /// handed to it: none is shown.)
    pub(crate) fn bar_dragged_over(&mut self, from: MessageFrom, offer: Option<olo_kit::DropOffer>, cx: &mut Cx<Self>) {
        let dragged = offer.filter(|offer| !offer.from_us).map(|offer| {
            if offer.paths.is_empty() && olo_kit::dropped::contents_type(&offer.types).is_none() {
                return Err(olo_kit::tr!("Only files and pictures can be attached, not text or links.").to_owned());
            }
            self.bar_refuses_files(from).map_or(Ok(()), Err)
        });
        let row = self.message_row_mut(from);
        if dragged.is_some() {
            row.refused = None;
        }
        if row.dragged != dragged {
            row.dragged = dragged;
            cx.invalidate();
        }
    }

    /// What was dropped on the bar and wasn't attached, why (`why`), said in its line; none:
    /// it all was. What is dragged over it is over by then.
    pub(crate) fn bar_dropped(&mut self, from: MessageFrom, why: Option<String>) {
        let row = self.message_row_mut(from);
        row.dragged = None;
        row.refused = why;
    }

    /// The Agent Pins tab: its pins over the bar at its foot, to the project's lead (a
    /// fifth of the tab at most, the pins keeping [`PINS_KEEP`]); where the tab is shorter
    /// than [`PINS_BAR_LEAST`], the pins alone.
    pub(crate) fn build_pins_page(&mut self, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        self.pins_bar_drawn = avail_h >= PINS_BAR_LEAST;
        if !self.pins_bar_drawn {
            return self.build_pins_tab(cx, avail_w, avail_h);
        }
        let most_h = (avail_h * 0.2).min(avail_h - PINS_BAR_LEAST + m::CONTROL_HEIGHT).max(m::CONTROL_HEIGHT);
        let (bar, bar_h) = self.build_message_row(cx, MessageFrom::Pins, avail_w - self.page_insets(), most_h, avail_h < 280.0);
        let pins = self.build_pins_tab(cx, avail_w, (avail_h - bar_h - m::STACK).max(0.0));
        div().size_full().flex().flex_col().gap(px(m::STACK)).child(div().flex_1().min_h_0().w_full().child(pins)).child(bar).into_element()
    }

    pub(crate) fn message_msg(&mut self, msg: MessageMsg, cx: &mut Cx<Self>) {
        match msg {
            MessageMsg::Typed(from) => {
                if from == MessageFrom::Agent {
                    self.typed(olo_armada_proto::presence::TypingInto::Bar, cx);
                }
                // (What became of the last message goes as the person types again, and why a
                // drop wasn't attached.)
                self.message_row_mut(from).refused = None;
                if let Some(said) = self.message_row_mut(from).said.take()
                    && self.toast.as_ref().is_some_and(|(text, _)| *text == said)
                {
                    self.toast = None;
                }
                // (The status line's hint of a harness's own command follows the field:
                // [`Self::command_hint`].)
                cx.invalidate();
            }
            MessageMsg::Send(from) => {
                self.message_row_mut(from).refused = None;
                if from == MessageFrom::Agent && self.typing_now.as_ref().is_some_and(|(into, ..)| *into == olo_armada_proto::presence::TypingInto::Bar) {
                    self.stopped_typing(cx);
                }
                self.send_message(from, cx);
            }
            MessageMsg::Said(from, said, outcome) => {
                self.message_row_mut(from).uploading = None;
                match outcome {
                    Ok(sent) => self.record_sent_history(from, sent),
                    Err(back) => self.give_back(from, back, cx),
                }
                self.message_row_mut(from).said = Some(said.0.clone());
                self.toast = Some(said);
                cx.invalidate();
            }
            MessageMsg::StepHistory(from, dir) => {
                self.step_history(from, dir, cx);
            }
            MessageMsg::HistoryLoaded(from, generation, seq, key, items) => {
                if generation != self.connect_generation {
                    return;
                }
                let Some(items) = items else { return };
                let row = self.message_row_mut(from);
                if row.history_seq.get(&key).copied().unwrap_or(0) != seq {
                    row.history_asked.remove(&key);
                    cx.invalidate();
                    return;
                }
                let same_bar = row.holds.as_deref() == Some(key.as_str());
                if same_bar && row.browsing.is_some() {
                    // (Keep the fresh list aside without dropping `history_asked`, so
                    // draws while browsing never ask again; applied when browsing ends.)
                    row.pending_history.insert(key, items);
                    return;
                }
                row.pending_history.remove(&key);
                row.history.insert(key, items);
                if same_bar {
                    row.recalled_edits.clear();
                }
                cx.invalidate();
            }
        }
    }

    /// The bar's words to its agent, as the person's from this place; what became of them
    /// comes back from the daemon's receipt.
    fn send_message(&mut self, from: MessageFrom, cx: &mut Cx<Self>) {
        let text = self.message_row(from).field.read(cx).text().trim().to_owned();
        if text.is_empty() && self.message_row(from).attached.files().is_empty() {
            return;
        }
        // (To the agent the bar named, whose draft it is: a row pressed and Send pressed
        // before the bar was drawn again sent one agent's words to the other.)
        let (Some(to), Some(key)) = (self.message_row(from).named.clone(), self.message_row(from).holds.clone()) else { return };
        let Some(conn) = self.conn.clone().filter(|_| self.connected_host_id.clone().unwrap_or_default() == to.host) else {
            self.toast = Some((olo_kit::tr!("Not connected to olo-armadad.").to_owned(), true));
            cx.invalidate();
            return;
        };
        {
            let row = self.message_row_mut(from);
            row.browsing = None;
            row.recalled_edits.clear();
            Self::apply_pending_history(row, &key);
        }
        self.message_row(from).field.update(cx, |f, cx| f.set_text("", cx));
        // (What was attached goes with it, put in the agent's folder first, and is kept with
        // the words until the daemon has taken them.)
        let attached = self.message_row_mut(from).attached.take();
        let files: Vec<Attached> = attached.files().to_vec();
        let files_count = u32::try_from(files.len()).unwrap_or(u32::MAX);
        if !files.is_empty() {
            let name = files[0].name.clone();
            self.message_row_mut(from).uploading = Some(crate::transfers::Progress { name, index: 1, count: files.len(), done: 0, total: 0 });
        }
        let sending = Sending { key, text: text.clone(), attached };
        let (put_tree, put_handle) = (to.tree_id.clone(), to.handle.clone());
        let handle = to.handle.clone();
        let running = self.agents.iter().find(|a| a.tree_id == to.tree_id && a.handle == to.handle).is_some_and(|a| a.state.is_live());
        let user = UserIdentity {
            handle: self.config.user.handle.clone(),
            email: self.config.user.email.clone(),
            display_name: self.config.user.display_name.clone(),
            auth_level: AuthLevel::ClaimedHandle { handle: self.config.user.handle.clone(), email: self.config.user.email.clone() },
        };
        let request = Request::Send {
            selector: TargetSelector { tree_id: to.tree_id, handles: vec![to.handle], ..Default::default() },
            text,
            envelope: MessageEnvelope::Human { user, place: None },
            pin: false,
            place: Some(from.place().to_owned()),
            about: to.about,
            files: Vec::new(),
        };
        let (cli, tree) = (to.cli, self.active_tree.clone());
        let asked = Some(self.pushed.count());
        let messenger = cx.messenger();
        let of = Arc::downgrade(&conn);
        let told = cx.messenger();
        cx.work(
            move || {
                let mut request = request;
                // (Its files put in the agent's folder first, and named: one that can't be
                // put sends nothing.)
                let mut put: Vec<String> = Vec::new();
                if !files.is_empty() {
                    let stop = std::sync::atomic::AtomicBool::new(false);
                    let up = crate::transfers::put_for_message(&conn, &put_tree, &put_handle, files, &stop, &|p| {
                        told.send(Msg::Attach(crate::attachments::AttachMsg::Progress(crate::attachments::AttachFor::Bar(from), p)));
                    });
                    if let Some(why) = up.failed {
                        return Outcome::Refused(why.trim_end_matches('.').to_owned());
                    }
                    put = up.paths.iter().filter_map(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned())).collect();
                    if let Request::Send { files, .. } = &mut request {
                        files.clone_from(&put);
                    }
                }
                let reply = match conn.call_reply(request) {
                    Ok(reply) => reply,
                    Err(why) => return Outcome::NoAnswer(why),
                };
                if !reply.ok {
                    // (Refused: its files, put for it alone, taken away again.)
                    let _ = crate::transfers::take_away(&conn, &put_tree, &put_handle, put, crate::transfers::TAKE_AWAY_WITHIN);
                    return Outcome::Refused(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into()));
                }
                if let Ok(snap) = fetch_snapshot(&conn, tree, asked) {
                    messenger.send(Msg::Refreshed(of, Ok(Box::new(snap))));
                }
                Outcome::Receipts(match reply.data {
                    Some(ResponseData::Receipts(receipts)) => receipts,
                    _ => Vec::new(),
                })
            },
            move |outcome: Outcome| {
                let (said, taken) = match outcome {
                    Outcome::Receipts(receipts) => match receipts.first() {
                        Some(receipt) => (receipt_said(receipt, cli, running), !matches!(receipt.status, DeliveryStatus::Failed { .. })),
                        None => ((olo_kit::tr!("Sent.").to_owned(), false), true),
                    },
                    Outcome::Refused(why) => ((olo_kit::tr!("The message to {} wasn’t sent ({}): what you wrote is back in its draft.", handle, why).to_owned(), true), false),
                    Outcome::NoAnswer(why) => {
                        ((olo_kit::tr!("No answer came for the message to {} ({}): it may not have been sent, and what you wrote is back in its draft.", handle, why).to_owned(), true), false)
                    }
                };
                let outcome = if taken {
                    Ok(SentRecord { key: sending.key, text: sending.text, files: files_count })
                } else {
                    Err(sending)
                };
                Msg::Message(MessageMsg::Said(from, said, outcome))
            },
        );
    }

    /// A message the daemon didn't take, given back to its draft: into the field if the
    /// field holds that agent's draft, else into the draft kept for it; before what was
    /// written since, never over it (the caret kept in that), and what was attached with
    /// it, before what was attached since.
    fn give_back(&mut self, from: MessageFrom, back: Sending, cx: &mut Cx<Self>) {
        let joined = |since: &str| if since.is_empty() { back.text.clone() } else { format!("{}\n{since}", back.text) };
        if self.message_row(from).holds.as_deref() == Some(back.key.as_str()) {
            let (since, picked) = {
                let field = self.message_row(from).field.read(cx);
                (field.text().to_owned(), field.selection())
            };
            let text = joined(&since);
            let by = text.len() - since.len();
            let typed_since = !since.is_empty();
            self.message_row(from).field.update(cx, move |f, cx| {
                f.set_text(text, cx);
                if typed_since {
                    f.set_selection(picked.start + by..picked.end + by, cx);
                }
            });
            self.message_row_mut(from).attached.give_back(back.attached);
        } else {
            let row = self.message_row_mut(from);
            let text = joined(&row.drafts.remove(&back.key).unwrap_or_default());
            row.drafts.insert(back.key.clone(), text);
            row.parked.entry(back.key).or_default().give_back(back.attached);
        }
    }
}

/// A receipt in words: what became of the message, and whether that is a failure.
/// `running`: its terminal runs (a message kept for it is typed at its prompt, not at its
/// next start).
pub(crate) fn receipt_said(receipt: &SendReceipt, cli: CliKind, running: bool) -> (String, bool) {
    let handle = receipt.handle.as_str();
    match &receipt.status {
        DeliveryStatus::Delivered if receipt.as_command => (olo_kit::tr!("Given to {} as its own command.", handle), false),
        DeliveryStatus::Delivered => (olo_kit::tr!("Given to {}.", handle), false),
        DeliveryStatus::QueuedForTurn => (olo_kit::tr!("{} is working: it gets this after its current turn.", handle), false),
        // Older daemons also use this status for work kept by a hook.
        // Only a typed receipt identifies a steer in Codex's preview.
        DeliveryStatus::QueuedForStep if cli == CliKind::Codex && receipt.via != Some(olo_armada_proto::DeliveryRoad::Typed) => {
            (olo_kit::tr!("{} is working: it gets this after its current turn.", handle), false)
        }
        DeliveryStatus::QueuedForStep => (olo_kit::tr!("{} is working: it gets this after its current step.", handle), false),
        // (Behind a screen of its harness's that is a person's (its folder's trust, Codex's
        // Command Center, its lock), there is no approval to give: it waits on the person.)
        DeliveryStatus::HeldWaitingApproval if receipt.kept_because == Some(KeptBecause::PersonsDialog) => {
            (olo_kit::tr!("{} waits on you at its terminal: it gets this once you’ve gone on from there.", handle), false)
        }
        DeliveryStatus::HeldWaitingApproval => (olo_kit::tr!("{} waits on an approval: it gets this once that’s answered.", handle), false),
        // (Running, not at its prompt yet (starting, a dialog on its screen): kept and typed
        // there once it is, which "isn't running" denied.)
        DeliveryStatus::StoredInInbox if running => (olo_kit::tr!("{} isn’t at its prompt yet: this is given to it there.", handle), false),
        DeliveryStatus::StoredInInbox => (olo_kit::tr!("{} isn’t running: this waits in its inbox for its next start.", handle), false),
        // (What is known and no more: the daemon typed it in and couldn't see it go, which
        // it says of messages that went too. Not a failure, and no key to press for it.)
        // (Where it didn't go, Return sends it without unlocking the terminal.)
        DeliveryStatus::NotSubmitted { .. } => {
            (olo_kit::tr!("Typed into {}’s prompt; the daemon couldn’t see it go from there: its terminal shows whether it did, and Agent ▸ Send Key ▸ Return sends it if it didn’t.", handle), false)
        }
        DeliveryStatus::TargetMoved { new_location } => (olo_kit::tr!("Given to {}.", new_location), false),
        DeliveryStatus::Failed { reason } => (olo_kit::tr!("The message wasn’t given to {} ({}): what you wrote is back in its draft.", handle, reason), true),
    }
}

/// [`receipt_said`] of an agent the app doesn't list (removed, or not listed yet): its
/// harness and whether its terminal runs aren't known here, so words that say neither.
pub(crate) fn receipt_said_unlisted(receipt: &SendReceipt) -> (String, bool) {
    let handle = receipt.handle.as_str();
    match &receipt.status {
        DeliveryStatus::QueuedForTurn | DeliveryStatus::QueuedForStep => (olo_kit::tr!("{} is busy: it gets this once it’s free.", handle), false),
        DeliveryStatus::StoredInInbox => (olo_kit::tr!("{} has this in its inbox: it’s given to it at its prompt.", handle), false),
        // (The rest name neither its harness nor its terminal's state.)
        _ => receipt_said(receipt, CliKind::Command, false),
    }
}

#[cfg(test)]
mod tests {
    use olo_armada_proto::{AgentState, AuthLevel, SentAbout, UserIdentity};
    use olo_kit::{WindowHandle, WindowOptions};

    use super::*;
    use crate::config::ClientConfig;
    use crate::projects::test_host::{WAIT, ask, project, serve, status};
    use crate::test_dir::TestDir;
    use crate::transport::ArmadaConn;

    fn agent(handle: &str) -> AgentView {
        serde_json::from_value(serde_json::json!({ "agent_id": format!("id-{handle}"), "handle": handle, "tree_id": "site", "cli": CliKind::Claude, "cwd": "/home/sam/src/site", "state": AgentState::Idle, "updated_at": 0 })).unwrap()
    }

    /// The Agent Pins tab's bar writes to the project's lead about the pins as a whole: to
    /// whom, the place for the daemon to say (`SentAbout::Pins`, and the place's words for an
    /// older one), no pin chosen; with no lead, or a lead that is a command, Send is off and
    /// the hint's words say why as the person writes; its draft comes back with the window; in
    /// a tab too short for both it gives way and the pins have the tab; and the picture drawn
    /// for a pin's agent is the pin alone. (Faults: a message from the Pins tab the agent
    /// can't tell from one typed in its terminal; Send on to nobody; a draft a reload
    /// loses; the bar over the pins in a horizontal third.)
    #[test]
    fn the_pins_tabs_bar_writes_to_the_lead_about_the_pins() {
        let mut lint = olo_kit::lint::Lint::new();
        let dir = TestDir::new("pins-bar-test");
        let sock = dir.join("d.sock");
        let asked = serve(&sock, |req| match req {
            Request::Send { selector, .. } => Ok(ResponseData::Receipts(vec![SendReceipt::new(&selector.handles[0], DeliveryStatus::Delivered, "m-1")])),
            _ => Err(("not_here".into(), "not in this test".into())),
        });
        let user = UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let pinned: olo_armada_proto::PinInfo = serde_json::from_value(serde_json::json!({ "tree_id": "site", "name": "standup", "title": "Standup", "owner": "a", "view": { "type": "text", "text": "Billing endpoints: 14 of 22 done" }, "created_at": 1, "updated_at": 1, "data_updated_at": 1 })).unwrap();
        let open = move |saved: Option<SavedWindowState>, conn: Arc<ArmadaConn>, height: f32, pins: Vec<olo_armada_proto::PinInfo>| {
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, height), move |cx| ArmadaApp::with_config(saved, config, cx));
            ask(&window, move |app, cx| {
                app.conn = Some(conn);
                app.active_tree = Some("site".into());
                let mut project = project("site", "Site", 2);
                project.owner_role_handle = Some("lead".into());
                app.trees = vec![project];
                app.agents = vec![agent("a"), agent("lead")];
                app.status = Some(olo_armada_proto::DaemonStatus { sent_about: true, ..status(true) });
                app.pins_came(pins, cx);
                app.tab = MainTab::Pins;
                cx.invalidate();
            });
            window
        };
        let window = open(None, conn.clone(), 680.0, vec![pinned.clone()]);
        let nodes = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window)
        };
        let shows = |window: &WindowHandle<ArmadaApp>, words: &str| nodes(window).iter().any(|n| n.name.as_deref() == Some(words) || n.value.as_deref() == Some(words));
        let write = |window: &WindowHandle<ArmadaApp>, words: &'static str| {
            ask(window, move |app, cx| {
                app.pins_message.field.update(cx, |f, cx| f.set_text(words, cx));
                app.pins_message.field.focus(cx);
                app.message(Msg::Message(MessageMsg::Typed(MessageFrom::Pins)), cx);
            });
        };
        let send = |window: &WindowHandle<ArmadaApp>| ask(window, |app, cx| app.message(Msg::Message(MessageMsg::Send(MessageFrom::Pins)), cx));
        let send_off = |window: &WindowHandle<ArmadaApp>| nodes(window).iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Send") && !n.enabled);

        // To the lead, about the pins: the daemon says the place and the pins it shows.
        assert!(shows(&window, "Standup"), "the pin isn't shown over the bar");
        write(&window, "Can the billing pin say what blocks it?");
        send(&window);
        let sent = loop {
            if let Request::Send { selector, text, about, place, .. } = asked.recv_timeout(WAIT).expect("a Send asked of the host") {
                break (selector.handles, text, about, place);
            }
        };
        assert_eq!(sent, (vec!["lead".to_owned()], "Can the billing pin say what blocks it?".to_owned(), Some(SentAbout::Pins), Some("Olo Agent Armada's Agent Pins tab".to_owned())));

        // No lead: Send is off, and why is said as the person writes; a lead that is a
        // command, in the Status bar's words.
        ask(&window, |app, cx| {
            app.agents = vec![agent("a")];
            app.trees[0].owner_role_handle = None;
            cx.invalidate();
        });
        write(&window, "Anyone?");
        assert!(send_off(&window), "Send is on with nobody to write to");
        let launch = olo_kit::words::menu_path(&["Project", "Launch Lead Agent…"]);
        assert!(shows(&window, &format!("No lead to message in this project: {launch} starts one.")), "why Send is off isn't said");
        ask(&window, |app, cx| {
            app.agents = vec![agent("a"), AgentView { cli: CliKind::Command, ..agent("lead") }];
            app.trees[0].owner_role_handle = Some("lead".into());
            cx.invalidate();
        });
        write(&window, "Anyone now?");
        assert!(send_off(&window), "Send is on to a command");
        assert!(shows(&window, "lead, the project’s lead, is a command, not an agent: it takes no messages."), "a command lead isn't said to take no messages");

        // Its draft comes back with the window.
        ask(&window, |app, cx| {
            app.agents = vec![agent("a"), agent("lead")];
            cx.invalidate();
        });
        write(&window, "Kept for later");
        let saved = ask(&window, |app, cx| app.save_state(cx)).expect("the window's state");
        window.close();
        let saved: SavedWindowState = serde_json::from_str(&saved).unwrap();
        let window = open(Some(saved), conn.clone(), 680.0, vec![pinned.clone()]);
        assert_eq!(ask(&window, |app, cx| app.pins_message.field.read(cx).text().to_owned()), "Kept for later");
        window.close();

        // With the sidebar hidden the section picker takes a row. The pin stays.
        let window = open(None, conn, crate::MIN_HEIGHT, vec![pinned.clone()]);
        ask(&window, |app, cx| {
            app.side_pane.set_collapsed(true);
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        assert!(shows(&window, "Standup") && !ask(&window, |app, _| app.pins_bar_drawn), "the bar stood in a tab too short for it and the pins");
        assert!(!nodes(&window).iter().any(|n| n.name.as_deref() == Some("Message")), "the bar's field is in a tab too short for it");
        window.close();

        // The pin as its agent is shown it: its box alone.
        let trees = lint.trees(&WindowOptions::new("Drawn", 320.0, 200.0), move |_| crate::pin_draw::PinDrawing::fresh(pinned.clone(), 290.0, Vec::new(), None, Default::default()));
        assert!(trees.iter().flat_map(|(_, nodes)| nodes).all(|n| n.name.as_deref() != Some("Message") && n.name.as_deref() != Some("Send")), "the bar is in the picture drawn for the pin's agent");
    }

    /// Files dropped anywhere on the bar are attached to its draft, on each tab that has one:
    /// on its field, on Attach…, on Send, on what is attached already, in the gap between
    /// Attach… and the field. Text dragged over it, its line says it takes files alone, until
    /// the drag leaves; a folder dropped on it isn't attached, and its line names it until the
    /// person writes; files with nobody to write to aren't attached, and its line says why.
    /// (The fault: nothing on the bar took a drop, so a picture dragged onto it from Tracker
    /// did nothing, Ben, 2026-12-10.)
    #[test]
    fn files_dropped_anywhere_on_the_bar_are_attached_and_what_it_wont_take_is_said() {
        use olo_kit::{DropOffer, FileDropEvent};
        use olo_kit_base::commands::UiNode;
        let _lint = olo_kit::lint::Lint::new();
        let dir = TestDir::new("bar-drop-test");
        std::fs::create_dir_all(dir.join("Trip")).unwrap();
        for name in ["sun.png", "harbour.png", "notes.txt", "plan.pdf", "kim.png", "zoe.png"] {
            std::fs::write(dir.join(name), name.as_bytes()).unwrap();
        }
        let user = UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            app.conn = Some(conn);
            app.active_tree = Some("site".into());
            let mut project = project("site", "Site", 3);
            project.owner_role_handle = Some("lead".into());
            app.trees = vec![project];
            app.agents = vec![agent("a"), agent("lead")];
            app.selected_agent = Some("a".into());
            app.status = Some(olo_armada_proto::DaemonStatus { message_files: true, sent_about: true, ..status(true) });
            cx.invalidate();
        });
        let nodes = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window)
        };
        let node = |window: &WindowHandle<ArmadaApp>, role: &str, name: &str| -> UiNode {
            nodes(window).into_iter().find(|n| n.role == role && n.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no {role} “{name}” on the bar"))
        };
        let shows = |window: &WindowHandle<ArmadaApp>, words: &str| nodes(window).iter().any(|n| n.name.as_deref() == Some(words) || n.value.as_deref() == Some(words));
        // (What the platform tells a window as something is dragged into it from another
        // program, the pointer having left it to pick that up, moved and let go at `x`, `y`:
        // files, or text.)
        let drag = |window: &WindowHandle<ArmadaApp>, x: f32, y: f32, files: &[&str], dropped: bool| {
            let at = olo_kit::point(px(x), px(y));
            let paths: Vec<std::path::PathBuf> = files.iter().map(|name| dir.join(name)).collect();
            let types = if paths.is_empty() { vec!["text/plain;charset=utf-8".to_owned()] } else { vec!["text/uri-list".to_owned(), "text/plain;charset=utf-8".to_owned()] };
            let mut events = vec![
                FileDropEvent::Exited,
                FileDropEvent::Offered { offer: DropOffer { types, copy: true, paths: paths.clone(), ..Default::default() }, position: at },
            ];
            if !paths.is_empty() {
                events.push(FileDropEvent::Entered { position: at, paths: paths.into_iter().collect() });
            }
            events.push(FileDropEvent::Pending { position: at });
            if dropped {
                events.push(FileDropEvent::Submit { position: at });
            }
            for event in events {
                let told = ask(window, move |_, cx| cx.headless_drop(event));
                told.recv_timeout(WAIT).expect("the window is told it");
            }
            ask(window, |_, _| ());
        };
        let leave = |window: &WindowHandle<ArmadaApp>| {
            let told = ask(window, |_, cx| cx.headless_drop(FileDropEvent::Exited));
            told.recv_timeout(WAIT).expect("the window is told it");
            ask(window, |_, _| ());
        };
        let middle = |n: &UiNode| (n.x + n.width / 2.0, n.y + n.height / 2.0);
        let attached = |window: &WindowHandle<ArmadaApp>, name: &str| shows(window, &format!("Remove {name}"));

        // The Agent tab's: on the field, Attach…, Send, what is attached, the gap.
        let (x, y) = middle(&node(&window, "TextInput", "Message"));
        drag(&window, x, y, &["sun.png"], true);
        assert!(attached(&window, "sun.png"), "a picture dropped on the field wasn't attached");
        let (x, y) = middle(&node(&window, "Button", "Attach…"));
        drag(&window, x, y, &["harbour.png"], true);
        let (x, y) = middle(&node(&window, "Button", "Send"));
        drag(&window, x, y, &["notes.txt"], true);
        let gap = node(&window, "Button", "Attach…");
        drag(&window, gap.x + gap.width + m::TIGHT / 2.0, gap.y + gap.height / 2.0, &["plan.pdf"], true);
        let (x, y) = middle(&node(&window, "Button", "Remove sun.png"));
        drag(&window, x, y, &["kim.png"], true);
        for name in ["harbour.png", "notes.txt", "plan.pdf", "kim.png"] {
            assert!(attached(&window, name), "{name}, dropped on the bar, wasn't attached");
        }

        // Text dragged over it: why it won't take it, while it is over it.
        let only_files = "Only files and pictures can be attached, not text or links.";
        let (x, y) = middle(&node(&window, "TextInput", "Message"));
        drag(&window, x, y, &[], false);
        assert!(shows(&window, only_files), "text dragged over the bar wasn't said to be refused");
        leave(&window);
        assert!(!shows(&window, only_files), "why text is refused stayed after the drag left");

        // A folder: not attached, named until the person writes.
        drag(&window, x, y, &["Trip"], true);
        let folder = "“Trip” is a folder: attach the files in it.";
        assert!(!attached(&window, "Trip") && shows(&window, folder), "a folder dropped on the bar was attached, or nothing said why not");
        ask(&window, |app, cx| {
            app.agent_message.field.update(cx, |f, cx| f.set_text("The trip's pictures", cx));
            app.message(Msg::Message(MessageMsg::Typed(MessageFrom::Agent)), cx);
        });
        assert!(!shows(&window, folder), "why the folder wasn't attached stayed as the person wrote");

        // Status's and the Agent Pins tab's, to the lead.
        for tab in [MainTab::Board, MainTab::Pins] {
            ask(&window, move |app, cx| {
                app.tab = tab;
                cx.invalidate();
            });
            let (x, y) = middle(&node(&window, "TextInput", "Message"));
            drag(&window, x, y, &["zoe.png"], true);
            assert!(attached(&window, "zoe.png"), "a picture dropped on {tab:?}'s bar wasn't attached");
        }

        // With nobody to write to (the lead a command): not attached, and why.
        ask(&window, |app, cx| {
            app.agents = vec![agent("a"), AgentView { cli: CliKind::Command, ..agent("lead") }];
            app.message_detach(MessageFrom::Pins, 0);
            cx.invalidate();
        });
        let (x, y) = middle(&node(&window, "TextInput", "Message"));
        drag(&window, x, y, &["zoe.png"], true);
        assert!(
            !attached(&window, "zoe.png") && shows(&window, "lead, the project’s lead, is a command, not an agent: it takes no messages."),
            "files for nobody were attached, or nothing said why not"
        );
        window.close();
    }

    /// What the bar says of a receipt: a message the daemon typed in and couldn't see go
    /// (which it says of messages that went: the lead's live run, twice with Claude Code)
    /// is no failure and asks for no key; a failure is one.
    #[test]
    fn a_receipt_says_what_is_known() {
        let receipt = |status| SendReceipt::new("c1", status, "m");
        let steer = SendReceipt { via: Some(olo_armada_proto::DeliveryRoad::Typed), ..receipt(DeliveryStatus::QueuedForStep) };
        assert_eq!(receipt_said(&steer, CliKind::Codex, true), ("c1 is working: it gets this after its current step.".into(), false));
        let (said, failed) = receipt_said(&receipt(DeliveryStatus::NotSubmitted { reason: "text still visible".into() }), CliKind::Claude, true);
        assert!(!failed && !said.contains("press") && said.contains("its terminal"), "{said}");
        let (said, failed) = receipt_said(&receipt(DeliveryStatus::Failed { reason: "gone".into() }), CliKind::Claude, true);
        assert!(failed && said.contains("back in its draft"), "{said}");
        // (Behind a person's own screen, Codex's Command Center among them: no approval.)
        let behind = SendReceipt { kept_because: Some(KeptBecause::PersonsDialog), ..receipt(DeliveryStatus::HeldWaitingApproval) };
        let (said, failed) = receipt_said(&behind, CliKind::Codex, true);
        assert!(!failed && !said.contains("approval") && said.contains("its terminal"), "{said}");
    }

    /// The bar is as tall as its words' lines at the width they are drawn: in the Agent tab,
    /// Status and Agent Pins, at every width of window, at 1× and 1.5×, a message of a few
    /// lines is shown whole, its well never scrolled and no line empty under it; and one
    /// longer than the well has room for is scrolled, its bar beside it. (Faults:
    /// given the width the page is told, which with the tabs' panel round the page is the
    /// panel's 16 points more than its own, it counted the lines that much wider than drawn:
    /// where the last word wrapped within those 16 points it was a line short, and the well
    /// scrolled it out of sight; and counted with the well's bar, which shows only while it
    /// scrolls, a last line ending in the bar's 14 points was a line more, empty: found-6.)
    #[test]
    fn the_bar_is_as_tall_as_its_lines_where_they_are_drawn() {
        use crate::projects::test_host::drawn_at;
        let _lint = olo_kit::lint::Lint::new();
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let words = "Please read the release notes for the new build before Friday, and say what you would change in them, including the pictures.";
        ask(&window, move |app, cx| {
            app.connecting = true;
            app.active_tree = Some("site".into());
            let mut project = project("site", "Site", 2);
            project.owner_role_handle = Some("lead".into());
            app.trees = vec![project];
            app.agents = vec![agent("a"), agent("lead")];
            app.selected_agent = Some("a".into());
            for from in [MessageFrom::Agent, MessageFrom::Status, MessageFrom::Pins] {
                app.message_row(from).field.update(cx, |f, cx| f.set_text(words, cx));
            }
            cx.invalidate();
        });
        let field = |nodes: &[olo_kit_base::commands::UiNode]| nodes.iter().find(|n| n.role == "TextInput" && n.name.as_deref() == Some("Message")).cloned();
        // (A well scrolled has its bar beside the field, before Send.)
        let scrolled = |nodes: &[olo_kit_base::commands::UiNode], field: &olo_kit_base::commands::UiNode| {
            nodes.iter().any(|n| n.role == "ScrollBar" && n.x >= field.x + field.width - 1.0 && n.y < field.y + field.height && n.y + n.height > field.y - 4.0)
        };
        for scale in [1.0_f32, 1.5] {
            ask(&window, move |_, cx| cx.set_headless_scale(scale));
            let until = std::time::Instant::now() + crate::projects::test_host::WAIT;
            while !ask(&window, move |_, cx| cx.scale_factor() == scale) {
                assert!(std::time::Instant::now() < until, "the window never came to {scale}×");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let line_h = f32::from(TextField::line_height_for(scale, style::PLAIN_SIZE));
            for (tab, from) in [(MainTab::Agent, "the Agent tab"), (MainTab::Board, "Status"), (MainTab::Pins, "Agent Pins")] {
                ask(&window, move |app, cx| {
                    app.tab = tab;
                    cx.invalidate();
                });
                // (Every fifth point of the window's width at 1×, a third of the panel's 16,
                // every fourth at 1.5× (six device pixels), where the tabs are unfolded: alone,
                // and with the agents' list beside the page, where it folds them till the page
                // is wide again. Folded the bar was given its width.)
                let (mut unfolded, mut heights) = (0, std::collections::BTreeSet::new());
                for width in (640..=1060).step_by(if scale == 1.0 { 5 } else { 4 }).map(|width| width as f32) {
                    let (nodes, folded) = drawn_at(&window, width, |nodes| field(nodes).is_some());
                    if folded {
                        continue;
                    }
                    let field = field(&nodes).unwrap();
                    let lines = (field.height / line_h).round();
                    assert!(!scrolled(&nodes, &field), "in {from} at {width} at {scale}×, the bar's {lines} lines high and scrolls its words");
                    // (Send stands at the well's foot: under the last line, the well's own
                    // room, less than a line.)
                    let send = nodes
                        .iter()
                        .filter(|n| n.role == "Button" && n.name.as_deref() == Some("Send") && n.x >= field.x + field.width)
                        .min_by(|a, b| a.x.total_cmp(&b.x))
                        .expect("Send beside the bar");
                    let under = send.y + send.height - (field.y + field.height);
                    assert!(under < line_h, "in {from} at {width} at {scale}×, the bar has a line more than its {lines} lines of words, empty ({under} points under them)");
                    unfolded += 1;
                    heights.insert(field.height.round() as i32);
                }
                // (Its words wrapped to another count of lines somewhere in the sweep, where it
                // was a line short or a line long.)
                assert!(unfolded >= 40 && heights.len() > 1, "in {from} at {scale}×, {unfolded} widths unfolded, the bar {heights:?} high: the sweep crossed no wrap");
            }
        }
        // (A message longer than the well has room for: scrolled, its bar beside it, a
        // frame after the well is as tall as it may be.)
        ask(&window, move |app, cx| {
            app.tab = MainTab::Agent;
            let long = words.repeat(6);
            app.message_row(MessageFrom::Agent).field.update(cx, |f, cx| f.set_text(long.as_str(), cx));
            cx.invalidate();
        });
        let barred = (0..10).any(|_| {
            let (nodes, _) = drawn_at(&window, 1060.0, |nodes| field(nodes).is_some());
            scrolled(&nodes, &field(&nodes).unwrap())
        });
        assert!(barred, "a message longer than the bar has room for isn't scrolled: no bar beside it");
        window.close();
    }

    /// Stepping through three entries and typing into one asks the daemon for
    /// `MessageHistory` exactly once; a reply that arrives while browsing is kept aside
    /// (without re-asking on every draw) and applied when browsing ends.
    #[test]
    fn message_history_asks_once_while_browsing_and_applies_late_reply_when_browsing_ends() {
        use olo_armada_proto::SentMessage;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let _lint = olo_kit::lint::Lint::new();
        let dir = TestDir::new("msg-history-count");
        let sock = dir.join("d.sock");
        let history_calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = history_calls.clone();
        let _asked = serve(&sock, move |req| match req {
            Request::MessageHistory { .. } => {
                let n = calls_srv.fetch_add(1, Ordering::SeqCst) + 1;
                let mut items = vec![
                    SentMessage { text: "first".into(), files: 0 },
                    SentMessage { text: "second".into(), files: 0 },
                    SentMessage { text: "third".into(), files: 0 },
                ];
                if n >= 2 {
                    items.push(SentMessage { text: "fourth from refresh".into(), files: 0 });
                }
                Ok(ResponseData::MessageHistory(items))
            }
            _ => Err(("not_here".into(), "not in this test".into())),
        });
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: "Dana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            app.conn = Some(conn);
            app.connected_host_id = Some("local".into());
            app.active_tree = Some("site".into());
            let mut project = project("site", "Site", 2);
            project.owner_role_handle = Some("lead".into());
            app.trees = vec![project];
            app.agents = vec![agent("a"), agent("lead")];
            app.selected_agent = Some("a".into());
            app.status = Some(olo_armada_proto::DaemonStatus { message_history: true, ..status(true) });
            app.tab = MainTab::Agent;
            cx.invalidate();
        });
        let deadline = std::time::Instant::now() + WAIT;
        while !ask(&window, |app, _| app.can_step_history(MessageFrom::Agent, -1)) {
            assert!(std::time::Instant::now() < deadline, "initial history never loaded");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(history_calls.load(Ordering::SeqCst), 1, "expected 1 initial MessageHistory request");

        // Step through all three entries, type into one, and redraw repeatedly: still 1 request.
        for expected in ["third", "second", "first"] {
            ask(&window, |app, cx| app.message(Msg::Message(MessageMsg::StepHistory(MessageFrom::Agent, -1)), cx));
            assert_eq!(ask(&window, |app, cx| app.agent_message.field.read(cx).text().to_owned()), expected);
        }
        for typed in ["first edit", "first edited", "first edited more"] {
            ask(&window, move |app, cx| {
                app.agent_message.field.update(cx, |f, cx| f.set_text(typed, cx));
                app.message(Msg::Message(MessageMsg::Typed(MessageFrom::Agent)), cx);
            });
            ask(&window, |_, _| ());
        }
        assert_eq!(history_calls.load(Ordering::SeqCst), 1, "stepping and typing while browsing asked for history again");

        // Trigger a Refresh while browsing: exactly 1 more request runs, its reply is kept aside
        // without re-asking on subsequent draws/typing, and applies once browsing ends.
        ask(&window, |app, cx| {
            app.clear_message_history_asked();
            cx.invalidate();
        });
        let deadline = std::time::Instant::now() + WAIT;
        while history_calls.load(Ordering::SeqCst) < 2 {
            assert!(std::time::Instant::now() < deadline, "refresh history request never reached daemon");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // Let the UI thread process the refresh reply, then type/redraw repeatedly while browsing.
        for typed in ["first edited more!", "first edited more!!"] {
            ask(&window, move |app, cx| {
                app.agent_message.field.update(cx, |f, cx| f.set_text(typed, cx));
                app.message(Msg::Message(MessageMsg::Typed(MessageFrom::Agent)), cx);
            });
            ask(&window, |_, _| ());
        }
        assert_eq!(history_calls.load(Ordering::SeqCst), 2, "draws after a mid-browse reply asked for MessageHistory again");
        assert_eq!(ask(&window, |app, cx| app.agent_message.field.read(cx).text().to_owned()), "first edited more!!");
        // Wait until the refresh reply is stashed (handles any scheduling lag before stepping past newest).
        let deadline = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| {
            let key = app.draft_key(MessageFrom::Agent).unwrap();
            !app.agent_message.pending_history.contains_key(&key)
        }) {
            assert!(std::time::Instant::now() < deadline, "refresh history reply never stashed in pending_history");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // Step forward past newest to end browsing: the stashed 4-entry reply now takes effect.
        for _ in 0..3 {
            ask(&window, |app, cx| app.message(Msg::Message(MessageMsg::StepHistory(MessageFrom::Agent, 1)), cx));
        }
        assert_eq!(ask(&window, |app, cx| app.agent_message.field.read(cx).text().to_owned()), "");
        ask(&window, |app, cx| app.message(Msg::Message(MessageMsg::StepHistory(MessageFrom::Agent, -1)), cx));
        assert_eq!(ask(&window, |app, cx| app.agent_message.field.read(cx).text().to_owned()), "fourth from refresh");
        assert_eq!(history_calls.load(Ordering::SeqCst), 2, "ending browse asked for MessageHistory again");
        window.close();
    }

    /// An agent asked for at launch (`--agent b-copy`, set before any project has loaded)
    /// stays selected when the first host snapshot arrives, while switching between two
    /// loaded projects never carries the first project's agent into the second.
    #[test]
    fn launch_agent_stays_selected_across_initial_snapshot() {
        let _lint = olo_kit::lint::Lint::new();
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, |app, cx| {
            app.connecting = true;
            app.connected_host_id = Some("local".into());
            // Mirrors `--agent b-copy` in `with_config`: active_tree is still None.
            assert!(app.active_tree.is_none());
            app.choose_agent("b-copy".into());
            let mut lead = agent("lead");
            lead.cli = CliKind::Command;
            let mut bcopy = agent("b-copy");
            bcopy.parent_handle = Some("lead".into());
            let snap = crate::FullSnapshot {
                trees: vec![project("website", "Website", 2), project("other", "Other", 1)],
                agents: vec![lead, bcopy],
                active_tree: Some("website".into()),
                status: Some(status(true)),
                ..Default::default()
            };
            app.apply_snapshot(snap, true, cx);
            assert_eq!(app.ordered_agents().first().map(|(a, _)| a.handle.as_str()), Some("lead"), "lead must come first so wiping selected_agent picks lead");
        });
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()), Some("b-copy".to_owned()), "--agent b-copy was lost on initial snapshot");
        let nodes = {
            ask(&window, |_, _| ());
            olo_kit::lint::nodes(&window)
        };
        assert!(nodes.iter().any(|n| n.role == "TextInput" && n.name.as_deref() == Some("Message")), "b-copy's message bar was not shown");
        assert!(nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Earlier message")), "b-copy's history button was not shown");

        // Switching from a loaded project ("website") to another ("other") clears selected_agent.
        ask(&window, |app, cx| {
            app.set_active_tree(Some("other".into()), cx);
        });
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()), None, "switching loaded projects leaked previous project's agent");
        window.close();
    }

    /// Back, forward, ends disabled, draft restored past the newest entry, edits to recalled
    /// messages kept while stepping within the bar and cleared on leaving the bar or sending,
    /// slash commands kept in history, and attached-file notice shown only on recalled entries
    /// that had files (coming back as words alone).
    #[test]
    fn history_navigation_restores_draft_keeps_edits_shows_files_notice_and_disables_ends() {
        use olo_kit::MouseButton;
        use olo_kit_base::commands::UiNode;
        let _lint = olo_kit::lint::Lint::new();
        let dir = TestDir::new("msg-history-nav");
        let sock = dir.join("d.sock");
        let asked = serve(&sock, |req| match req {
            Request::Send { selector, .. } => Ok(ResponseData::Receipts(vec![SendReceipt::new(&selector.handles[0], DeliveryStatus::Delivered, "m-1")])),
            _ => Err(("not_here".into(), "not in this test".into())),
        });
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: "Dana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            app.conn = Some(conn);
            app.connected_host_id = Some("local".into());
            app.active_tree = Some("site".into());
            let mut project = project("site", "Site", 2);
            project.owner_role_handle = Some("lead".into());
            app.trees = vec![project];
            app.agents = vec![agent("a"), agent("b"), agent("lead")];
            app.selected_agent = Some("a".into());
            app.status = Some(status(true));
            app.tab = MainTab::Agent;
            cx.invalidate();
        });
        let nodes = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window)
        };
        let btn = |window: &WindowHandle<ArmadaApp>, name: &str| -> UiNode {
            nodes(window).into_iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no Button “{name}”"))
        };
        let shows = |window: &WindowHandle<ArmadaApp>, words: &str| nodes(window).iter().any(|n| n.name.as_deref() == Some(words) || n.value.as_deref() == Some(words));
        let click = |window: &WindowHandle<ArmadaApp>, name: &str| {
            let n = btn(window, name);
            assert!(n.enabled, "Button “{name}” should be enabled");
            let at = olo_kit::point(px(n.x + n.width / 2.0), px(n.y + n.height / 2.0));
            ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("move");
            ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("down");
            ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("up");
            ask(window, |_, _| ());
        };
        let field_text = |window: &WindowHandle<ArmadaApp>| ask(window, |app, cx| app.agent_message.field.read(cx).text().to_owned());
        let send_one = |window: &WindowHandle<ArmadaApp>, words: &'static str| {
            ask(window, move |app, cx| {
                app.agent_message.field.update(cx, |f, cx| f.set_text(words, cx));
                app.message(Msg::Message(MessageMsg::Send(MessageFrom::Agent)), cx);
            });
            loop {
                if let Request::Send { text, .. } = asked.recv_timeout(WAIT).expect("Send reached host") {
                    assert_eq!(text, words);
                    break;
                }
            }
            let deadline = std::time::Instant::now() + WAIT;
            while ask(window, |app, _| app.agent_message.said.is_none()) {
                assert!(std::time::Instant::now() < deadline, "receipt never processed");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            ask(window, |app, _| app.agent_message.said = None);
        };

        // At rest with no history: both buttons off.
        assert!(!btn(&window, "Earlier message").enabled, "Earlier message enabled with no history");
        assert!(!btn(&window, "Later message").enabled, "Later message enabled with no history");

        // Send message 1 (plain), record message 2 (with 2 files attached, as daemon records), send message 3 (/compact).
        send_one(&window, "First task");
        ask(&window, |app, cx| {
            let key = app.draft_key(MessageFrom::Agent).unwrap();
            app.record_sent_history(MessageFrom::Agent, SentRecord { key, text: "Inspect these screenshots".into(), files: 2 });
            cx.invalidate();
        });
        send_one(&window, "/compact");

        // At newest end: Earlier on, Later off.
        assert!(btn(&window, "Earlier message").enabled);
        assert!(!btn(&window, "Later message").enabled);

        // Type an unsent draft before stepping.
        ask(&window, |app, cx| {
            app.agent_message.field.update(cx, |f, cx| f.set_text("half-written draft", cx));
            app.message(Msg::Message(MessageMsg::Typed(MessageFrom::Agent)), cx);
        });

        // Step back: /compact -> Inspect these screenshots (shows 2 files notice, no attachments added) -> First task (oldest end: Back off).
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "/compact");
        assert!(btn(&window, "Earlier message").enabled && btn(&window, "Later message").enabled);

        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "Inspect these screenshots");
        let files_line = "This message had 2 files attached; only its words are filled in.";
        assert!(shows(&window, files_line), "recalled message with files didn't show its notice line");
        assert!(ask(&window, |app, _| app.agent_message.attached.is_empty()), "recalled message re-attached files");

        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "First task");
        assert!(!shows(&window, files_line), "files notice stayed after stepping to message without files");
        assert!(!btn(&window, "Earlier message").enabled, "Earlier message stayed enabled at oldest end");
        assert!(btn(&window, "Later message").enabled);

        // Edit the recalled entry, step forward, step back: edit is preserved.
        ask(&window, |app, cx| {
            app.agent_message.field.update(cx, |f, cx| f.set_text("First task edited", cx));
            app.message(Msg::Message(MessageMsg::Typed(MessageFrom::Agent)), cx);
        });
        click(&window, "Later message");
        assert_eq!(field_text(&window), "Inspect these screenshots");
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "First task edited");

        // Step forward past newest: original draft restored, Later disabled.
        click(&window, "Later message");
        click(&window, "Later message");
        click(&window, "Later message");
        assert_eq!(field_text(&window), "half-written draft");
        assert!(!btn(&window, "Later message").enabled, "Later message stayed enabled past newest");
        assert!(btn(&window, "Earlier message").enabled);

        // Stepping back again before leaving the bar still remembers the edit on entry 0.
        click(&window, "Earlier message");
        click(&window, "Earlier message");
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "First task edited");

        // Leaving the bar (switching to agent b): b sees none of a's history; returning to a
        // resets recalled_edits so entry 0 is original again.
        ask(&window, |app, cx| {
            app.selected_agent = Some("b".into());
            cx.invalidate();
        });
        assert!(!btn(&window, "Earlier message").enabled, "agent a's history leaked into agent b");
        assert!(!btn(&window, "Later message").enabled);

        ask(&window, |app, cx| {
            app.selected_agent = Some("a".into());
            cx.invalidate();
        });
        // Returning to a restores what was visible in the field when we left, and stepping back
        // gives the clean original history entries.
        assert_eq!(field_text(&window), "First task edited");
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "/compact");
        click(&window, "Earlier message");
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "First task");

        // Nothing was sent while stepping.
        let mutating: Vec<_> = asked.try_iter().filter(|r| matches!(r, Request::Send { .. } | Request::Tell { .. } | Request::SendKey { .. })).collect();
        assert!(mutating.is_empty(), "stepping sent a message request to the daemon: {mutating:?}");

        // Sending an edited recalled message records the new text and leaves entry 0 original.
        ask(&window, |app, cx| {
            app.agent_message.field.update(cx, |f, cx| f.set_text("First task resent", cx));
            app.message(Msg::Message(MessageMsg::Typed(MessageFrom::Agent)), cx);
        });
        send_one(&window, "First task resent");
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "First task resent");
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "/compact");
        click(&window, "Earlier message");
        click(&window, "Earlier message");
        assert_eq!(field_text(&window), "First task");
        window.close();
    }

    /// Each of the three bars (Agent, Status, Agent Pins) keeps its own history, enforces the
    /// `MESSAGE_HISTORY_MAX` bound, and recovers its sent messages from the daemon across a
    /// full app restart (a new window with no saved state).
    #[test]
    fn each_of_the_three_bars_keeps_its_own_history_and_recovers_after_restart() {
        use olo_armada_proto::{MESSAGE_HISTORY_MAX, MessageBarPlace, SentMessage};
        use olo_sync::Mutex;
        let _lint = olo_kit::lint::Lint::new();
        let dir = TestDir::new("msg-history-three-bars");
        let sock = dir.join("d.sock");
        // Stand-in host storing sent messages per (place, handle) just as the daemon's inbox does.
        type HistoryStore = HashMap<(MessageBarPlace, Option<String>), Vec<SentMessage>>;
        let store: Arc<Mutex<HistoryStore>> = Arc::default();
        let store_srv = store.clone();
        let asked = serve(&sock, move |req| match req {
            Request::Send { selector, text, place, about, .. } => {
                let bar = match (about.as_ref(), place.as_deref().and_then(MessageBarPlace::from_place)) {
                    (Some(olo_armada_proto::SentAbout::Pins), _) => MessageBarPlace::Pins,
                    (Some(olo_armada_proto::SentAbout::Board { .. }), _) => MessageBarPlace::Status,
                    (_, Some(bar)) => bar,
                    _ => MessageBarPlace::Agent,
                };
                let handle = (bar == MessageBarPlace::Agent).then(|| selector.handles[0].clone());
                let mut map = store_srv.lock().unwrap();
                let list = map.entry((bar, handle)).or_default();
                if list.last().is_none_or(|l| l.text != *text) {
                    list.push(SentMessage { text: text.clone(), files: 0 });
                    if list.len() > MESSAGE_HISTORY_MAX {
                        let over = list.len() - MESSAGE_HISTORY_MAX;
                        list.drain(..over);
                    }
                }
                Ok(ResponseData::Receipts(vec![SendReceipt::new(&selector.handles[0], DeliveryStatus::Delivered, "m-1")]))
            }
            Request::MessageHistory { place, handle, limit, .. } => {
                let key = (*place, (*place == MessageBarPlace::Agent).then(|| handle.clone()).flatten());
                let map = store_srv.lock().unwrap();
                let mut items = map.get(&key).cloned().unwrap_or_default();
                let max = limit.map_or(MESSAGE_HISTORY_MAX, |n| (n as usize).min(MESSAGE_HISTORY_MAX));
                if items.len() > max {
                    items.drain(..items.len() - max);
                }
                Ok(ResponseData::MessageHistory(items))
            }
            _ => Err(("not_here".into(), "not in this test".into())),
        });
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: "Dana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let open = |conn: Arc<ArmadaConn>| {
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
            ask(&window, move |app, cx| {
                app.conn = Some(conn);
                app.connected_host_id = Some("local".into());
                app.active_tree = Some("site".into());
                let mut project = project("site", "Site", 2);
                project.owner_role_handle = Some("lead".into());
                app.trees = vec![project];
                app.agents = vec![agent("a"), agent("lead")];
                app.selected_agent = Some("a".into());
                app.status = Some(olo_armada_proto::DaemonStatus { sent_about: true, message_history: true, ..status(true) });
                app.tab = MainTab::Agent;
                cx.invalidate();
            });
            window
        };
        let send_in = |window: &WindowHandle<ArmadaApp>, tab: MainTab, from: MessageFrom, words: &'static str| {
            ask(window, move |app, cx| {
                app.tab = tab;
                cx.invalidate();
            });
            ask(window, |_, _| ());
            ask(window, move |app, cx| {
                app.message_row(from).field.update(cx, |f, cx| f.set_text(words, cx));
                app.message(Msg::Message(MessageMsg::Send(from)), cx);
            });
            loop {
                if let Request::Send { text, .. } = asked.recv_timeout(WAIT).expect("Send reached host") {
                    assert_eq!(text, words);
                    break;
                }
            }
            let deadline = std::time::Instant::now() + WAIT;
            while ask(window, move |app, _| app.message_row(from).said.is_none()) {
                assert!(std::time::Instant::now() < deadline, "receipt never processed");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            ask(window, move |app, _| app.message_row_mut(from).said = None);
        };

        let window = open(conn.clone());
        send_in(&window, MainTab::Agent, MessageFrom::Agent, "from agent bar");
        send_in(&window, MainTab::Board, MessageFrom::Status, "from status bar");
        send_in(&window, MainTab::Pins, MessageFrom::Pins, "from pins bar");

        // Pre-populate bound check in the host store for agent "lead" (105 entries -> clamped to 100).
        {
            let mut map = store.lock().unwrap();
            let list = map.entry((MessageBarPlace::Agent, Some("lead".into()))).or_default();
            for i in 1..=(MESSAGE_HISTORY_MAX + 5) {
                list.push(SentMessage { text: format!("entry {i}"), files: 0 });
            }
        }

        // Close window completely and open a brand-new one (no SavedWindowState): history comes
        // back from the daemon for every bar.
        window.close();
        let window = open(conn);

        let wait_can_back = |window: &WindowHandle<ArmadaApp>, tab: MainTab, from: MessageFrom| {
            ask(window, move |app, cx| {
                app.tab = tab;
                cx.invalidate();
            });
            let deadline = std::time::Instant::now() + WAIT;
            while !ask(window, move |app, _| app.can_step_history(from, -1)) {
                assert!(std::time::Instant::now() < deadline, "history never loaded for {from:?}");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };

        for (tab, from, expected) in [(MainTab::Agent, MessageFrom::Agent, "from agent bar"), (MainTab::Board, MessageFrom::Status, "from status bar"), (MainTab::Pins, MessageFrom::Pins, "from pins bar")] {
            wait_can_back(&window, tab, from);
            ask(&window, move |app, cx| app.message(Msg::Message(MessageMsg::StepHistory(from, -1)), cx));
            assert_eq!(ask(&window, move |app, cx| app.message_row(from).field.read(cx).text().to_owned()), expected);
            assert!(!ask(&window, move |app, _| app.can_step_history(from, -1)), "{from:?} had another bar's entries");
        }

        // Bound check on "lead": stepping back stops after MESSAGE_HISTORY_MAX entries.
        ask(&window, |app, cx| {
            app.tab = MainTab::Agent;
            app.selected_agent = Some("lead".into());
            cx.invalidate();
        });
        wait_can_back(&window, MainTab::Agent, MessageFrom::Agent);
        let mut steps = 0;
        while ask(&window, |app, _| app.can_step_history(MessageFrom::Agent, -1)) {
            ask(&window, |app, cx| app.message(Msg::Message(MessageMsg::StepHistory(MessageFrom::Agent, -1)), cx));
            steps += 1;
            assert!(steps <= MESSAGE_HISTORY_MAX, "stepped past bound {MESSAGE_HISTORY_MAX}");
        }
        assert_eq!(steps, MESSAGE_HISTORY_MAX);
        assert_eq!(ask(&window, |app, cx| app.agent_message.field.read(cx).text().to_owned()), "entry 6");
        window.close();
    }

    /// Keyboard navigation in a multi-line message field and the Edit menu: plain Up in an
    /// empty field steps back; plain Up/Down in a multi-line field move the caret without
    /// stepping history; Option+Up and Option+Down step history from any line; and Edit ▸
    /// Earlier Message / Later Message mirror the buttons. Nothing is sent by any step.
    #[test]
    fn history_keys_and_edit_menu_work_without_breaking_multiline_editing() {
        use crate::projects::test_host::press_key;
        let _lint = olo_kit::lint::Lint::new();
        let dir = TestDir::new("msg-history-keys");
        let sock = dir.join("d.sock");
        let asked = serve(&sock, |req| match req {
            Request::Send { selector, .. } => Ok(ResponseData::Receipts(vec![SendReceipt::new(&selector.handles[0], DeliveryStatus::Delivered, "m-1")])),
            _ => Err(("not_here".into(), "not in this test".into())),
        });
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: "Dana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            app.conn = Some(conn);
            app.connected_host_id = Some("local".into());
            app.active_tree = Some("site".into());
            let mut project = project("site", "Site", 1);
            project.owner_role_handle = Some("lead".into());
            app.trees = vec![project];
            app.agents = vec![agent("lead")];
            app.selected_agent = Some("lead".into());
            app.status = Some(status(true));
            app.tab = MainTab::Agent;
            cx.invalidate();
        });
        ask(&window, |app, cx| {
            let key = app.draft_key(MessageFrom::Agent).unwrap();
            app.record_sent_history(MessageFrom::Agent, SentRecord { key: key.clone(), text: "line 1\nline 2".into(), files: 0 });
            app.record_sent_history(MessageFrom::Agent, SentRecord { key, text: "top line\nbottom line".into(), files: 0 });
            app.agent_message.field.focus(cx);
            cx.invalidate();
        });
        let text = |window: &WindowHandle<ArmadaApp>| ask(window, |app, cx| app.agent_message.field.read(cx).text().to_owned());
        let caret = |window: &WindowHandle<ArmadaApp>| ask(window, |app, cx| app.agent_message.field.read(cx).selection().end);

        // Plain Up in an empty field recalls the latest sent message.
        assert_eq!(text(&window), "");
        press_key(&window, "up");
        assert_eq!(text(&window), "top line\nbottom line");
        let end_pos = caret(&window);
        assert_eq!(end_pos, "top line\nbottom line".len());

        // Plain Up now moves the caret to the first line, leaving text untouched (never steps history!).
        press_key(&window, "up");
        assert_eq!(text(&window), "top line\nbottom line", "plain Up stepped history while editing multi-line text");
        let top_pos = caret(&window);
        assert!(top_pos <= "top line".len(), "plain Up didn't move caret to top line (caret at {top_pos})");

        // Plain Down moves the caret back down to the second line.
        press_key(&window, "down");
        assert_eq!(text(&window), "top line\nbottom line", "plain Down stepped history while editing multi-line text");
        assert!(caret(&window) > "top line".len(), "plain Down didn't move caret back to bottom line");

        // Option+Up (alt-up) steps back from inside the multi-line field.
        press_key(&window, "alt-up");
        assert_eq!(text(&window), "line 1\nline 2");

        // Option+Down (alt-down) steps forward.
        press_key(&window, "alt-down");
        assert_eq!(text(&window), "top line\nbottom line");

        // Edit menu items mirror availability and run the same commands.
        let edit_state = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |app, cx| {
                let menus = app.menus(cx);
                let edit = menus.iter().find(|m| m.title == olo_kit::words::tr("Edit")).expect("Edit menu");
                let earlier = edit.find_action("message.earlier").expect("Earlier Message in Edit").enabled;
                let later = edit.find_action("message.later").expect("Later Message in Edit").enabled;
                (earlier, later)
            })
        };
        assert_eq!(edit_state(&window), (true, true));
        ask(&window, |app, cx| assert!(app.command("message.earlier", cx)));
        assert_eq!(text(&window), "line 1\nline 2");
        assert_eq!(edit_state(&window), (false, true));
        ask(&window, |app, cx| assert!(app.command("message.later", cx)));
        ask(&window, |app, cx| assert!(app.command("message.later", cx)));
        assert_eq!(text(&window), "");
        assert_eq!(edit_state(&window), (true, false));

        let mutating: Vec<_> = asked.try_iter().filter(|r| matches!(r, Request::Send { .. } | Request::Tell { .. } | Request::SendKey { .. })).collect();
        assert!(mutating.is_empty(), "keys or menu stepping sent a message request: {mutating:?}");
        window.close();
    }

    /// At the window's least width (346 pt), the history pair gives way in en, de and ru so
    /// the message field stays usable, while Edit ▸ Earlier Message still works; in a vertical
    /// third (407 pt content) the pair shows with no overlap or crowding.
    #[test]
    fn history_buttons_give_way_at_least_width_in_en_de_and_ru() {
        use crate::projects::test_host::{alone_in, drawn_at};
        let check = |lang: &str| {
            let _lint = olo_kit::lint::Lint::new();
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 600.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
            ask(&window, |app, cx| {
                app.connecting = true;
                app.connected_host_id = Some("local".into());
                app.active_tree = Some("site".into());
                let mut project = project("site", "Site", 1);
                project.owner_role_handle = Some("lead".into());
                app.trees = vec![project];
                app.agents = vec![agent("lead")];
                app.selected_agent = Some("lead".into());
                app.status = Some(olo_armada_proto::DaemonStatus { message_files: true, ..status(true) });
                app.tab = MainTab::Agent;
                let key = app.draft_key(MessageFrom::Agent).unwrap();
                app.record_sent_history(MessageFrom::Agent, SentRecord { key, text: "earlier line".into(), files: 0 });
                cx.invalidate();
            });
            let earlier = olo_kit::words::tr("Earlier message").to_owned();
            let later = olo_kit::words::tr("Later message").to_owned();
            let msg_name = olo_kit::words::tr("Message").to_owned();
            if lang != "en" {
                assert_ne!(earlier, "Earlier message", "{lang}: catalog for {lang} did not load");
                assert_ne!(later, "Later message", "{lang}: catalog for {lang} did not load");
            }
            let has_pair = |nodes: &[olo_kit_base::commands::UiNode]| {
                nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some(earlier.as_str()))
                    && nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some(later.as_str()))
            };
            let field_node = |nodes: &[olo_kit_base::commands::UiNode]| {
                nodes.iter().find(|n| n.role == "TextInput" && n.name.as_deref() == Some(msg_name.as_str())).cloned()
            };
            let field_w = |nodes: &[olo_kit_base::commands::UiNode]| field_node(nodes).map_or(0.0, |n| n.width);

            // Least width: pair gives way, field keeps room, and Edit menu command still recalls.
            let (least, _) = drawn_at(&window, crate::MIN_WIDTH, |nodes| field_w(nodes) > 0.0);
            assert!(!has_pair(&least), "{lang}: history buttons did not give way at least width");
            assert!(field_w(&least) >= 80.0, "{lang}: field too narrow at least width ({})", field_w(&least));
            ask(&window, |app, cx| assert!(app.command("message.earlier", cx)));
            assert_eq!(ask(&window, |app, cx| app.agent_message.field.read(cx).text().to_owned()), "earlier line");

            // Vertical third (417 pt window, 407 pt content): pair shows in en, de and ru with no overlap.
            let (third, _) = drawn_at(&window, 407.0, |nodes| field_w(nodes) > 0.0);
            assert!(has_pair(&third), "{lang}: history buttons missing at vertical third width (407 pt)");
            let f = field_node(&third).expect("Message field at 407 pt");
            let b_earlier = third.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(earlier.as_str())).expect("Earlier button");
            let b_later = third.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(later.as_str())).expect("Later button");
            assert!(b_earlier.x + b_earlier.width <= b_later.x + 0.5, "{lang}: Earlier overlaps Later");
            assert!(b_later.x + b_later.width <= f.x + 0.5, "{lang}: Later overlaps field");
            assert!(f.width >= 80.0, "{lang}: field too narrow at vertical third ({})", f.width);
            window.close();
        };
        if std::env::var("OLO_ARMADA_TEST_ALONE").is_ok() {
            let lang = std::env::var("OLO_LANGUAGE").unwrap_or_else(|_| "en".into());
            check(&lang);
            return;
        }
        check("en");
        for lang in ["de", "ru"] {
            assert!(!alone_in(lang, "message_row::tests::history_buttons_give_way_at_least_width_in_en_de_and_ru"));
        }
    }
}
