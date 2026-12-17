//! Agent ▸ Advanced…, Settings ▸ Advanced… and the agent row’s menu open the
//! same window. Choose a section on the left, or from a menu over the pane
//! when the window is narrow.
//!
//! - **Reminders**: words the daemon gives the agent again each time it compacts its
//!   context (`oa reminder`), each saying who set it and when it was last given.
//! - **Keep It Going**: whether it is nudged when it stops with work left (the same
//!   setting as in Settings and Agent), with what words, after how long and
//!   at most how many times in a row while it does nothing for them (then it rests, said
//!   here and in its head).
//! - **Auto Approve**: whether its boxes are answered (also in Settings), after how long a
//!   countdown, and, for Claude Code, what is answered to a command Claude Code keeps for a
//!   person after Auto Approve allowed it.
//! - **At Next Start**: its model and the Token Pool, which take effect when it starts
//!   again: it is never restarted for them, and says so until it is.
//! - **Conversation**: which of its conversations its next start resumes, a person's to
//!   choose ([`conversation_pane`]).
//!
//! One an agent: asked again, the one open comes to the front. It keeps nothing of its own
//! but what is being written: the agent comes from the main window's pushes
//! ([`AdvancedMsg::Agent`]), its reminders are read again when the daemon says they
//! changed ([`AdvancedMsg::RemindersChanged`]), and words being written that changed
//! elsewhere meanwhile say so. It closes when its agent is gone or the main window goes to
//! another host. Agents read every part of it (each reminder a row named by its words and
//! who set it) and do all of it with `oa reminder` and `oa assist`. An older daemon's agent
//! has no wait, limit or countdown to choose: their menus are off, and say what it does.

use std::sync::Arc;

use olo_armada_proto::{AgentView, CliKind, InboxItem, PoolStatus, ProviderConfigInfo, Request, ResponseData, RpcReply};
use olo_kit::{
    Child, Cx, Element, FocusHandle, FontWeight, InteractiveElement as _, IntoElement as _, KeyDownEvent, Painter, ParentElement as _, Pixels, Point, ScrollHandle, SharedString, Styled as _, View,
    WindowHandle, WindowOptions, div, metrics as m, px, style, theme,
    widgets::{Button, Cell, CheckBox, Column, ColumnListView, ListModel, MenuField, ScrollView, Sidebar, StringView, TextControl, TextField, TextFieldEvent, divider_for, inline_error, sidebar::Row},
};

use crate::host_dialog::group_title;
use crate::launch_lead_dialog::model_presets;
use crate::transport::ArmadaConn;

mod conversation_pane;
pub use conversation_pane::ConversationMsg;

/// Where a reminder written here was said from, as the agent is told.
const PLACE: &str = "Olo Agent Armada's Advanced window";

/// Keep the left edge stable as each page fits its contents.
const WIDTH: f32 = 676.0;
const WELL_H: f32 = 8.0 * m::LIST_ROW;
/// The section list's least width, and the least width that keeps it beside the pane at
/// that width (both grow with the section's longest name: [`sections_w`]).
const SECTIONS_W: f32 = 144.0;
const SIDE_BY_SIDE: f32 = 520.0;

/// The sections as the list beside the pane shows them.
fn section_rows() -> Vec<Row> {
    SECTIONS.iter().map(|s| Row::new("", s.name())).collect()
}

/// The section list's width: each name whole in the language shown ("Продолжать работу").
fn sections_w() -> f32 {
    SECTIONS_W.max(olo_kit::widgets::sidebar::width(&section_rows()))
}
/// The least width it is drawn narrower to: the sections folded into a menu, as Passwords'
/// dialogs are held (it had none, and a drag of its edge crushed it to 62 points).
const LEAST_W: f32 = 400.0;
/// Room between the section list and the pane (two columns: 20 points at least).
const GUTTER: f32 = 20.0;

/// The Reminders footer's buttons, in their order (the same words as `reminders_pane`'s).
const REMINDER_BUTTONS: [&str; 4] = ["Add Reminder…", "Edit Reminder…", "Remove Reminder", "Give Now"];

/// The room the first `n` of the Reminders footer's buttons take, in the language shown,
/// with a gap after each (Give Now's is the gap before it).
fn reminder_buttons_w(n: usize) -> f32 {
    REMINDER_BUTTONS[..n].iter().map(|label| olo_kit::widgets::button_width(label, false)).sum::<f32>() + m::TIGHT * n as f32
}
/// The Keep It Going field's well: three lines.
const NUDGE_LINES: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    Reminders,
    KeepGoing,
    AutoApprove,
    NextStart,
    Conversation,
}

const SECTIONS: [Section; 5] = [Section::Reminders, Section::KeepGoing, Section::AutoApprove, Section::NextStart, Section::Conversation];

/// What Keep It Going's menus offer, as Rex's in Preferences: the minutes of an agent's
/// silence before it is nudged, and its times in a row.
const GOING_MINUTES: [u32; 12] = [1, 2, 3, 4, 5, 10, 15, 20, 30, 45, 60, 120];
const GOING_ROW: [u32; 8] = [1, 2, 3, 4, 5, 6, 8, 10];
/// Auto Approve's countdowns, in seconds (Ben, 2026-12-08: 10 as it comes).
const APPROVE_AFTER: [u32; 10] = [0, 5, 10, 15, 20, 30, 45, 60, 90, 120];
/// What Auto Approve may answer a command Claude Code keeps for a person, in the menu's order.
const KEPT: [olo_armada_proto::KeptPrompt; 3] = [olo_armada_proto::KeptPrompt::No, olo_armada_proto::KeptPrompt::Yes, olo_armada_proto::KeptPrompt::Leave];

/// The numbers a menu offers, the one in force among them where it is none of the usual
/// (set by `oa assist`).
fn offered(usual: &[u32], now: u32) -> Vec<u32> {
    let mut all = usual.to_vec();
    if !all.contains(&now) {
        all.push(now);
        all.sort_unstable();
    }
    all
}

/// "2 minutes", "1 hour".
fn minutes_said(minutes: u32) -> String {
    if minutes.is_multiple_of(60) { olo_kit::words::count(u64::from(minutes / 60), "1 hour", "{n} hours") } else { olo_kit::words::count(u64::from(minutes), "1 minute", "{n} minutes") }
}

/// "3 times".
fn times_said(n: u32) -> String {
    olo_kit::words::count(u64::from(n), "1 time", "{n} times")
}

/// "10 seconds", "At once".
fn seconds_said(secs: u32) -> String {
    if secs == 0 { olo_kit::tr!("At once").to_owned() } else { olo_kit::words::count(u64::from(secs), "1 second", "{n} seconds") }
}

/// A kept command's answer, as its menu says it.
fn kept_said(kept: olo_armada_proto::KeptPrompt) -> String {
    match kept {
        olo_armada_proto::KeptPrompt::No => olo_kit::tr!("Answer No").to_owned(),
        olo_armada_proto::KeptPrompt::Yes => olo_kit::tr!("Answer Yes").to_owned(),
        olo_armada_proto::KeptPrompt::Leave => olo_kit::tr!("Ask Me First").to_owned(),
    }
}

/// Keep It Going's rest, as its head and pane say it. (Once is no row: "said once in a
/// row" with a most of 1.)
pub fn rested_said(handle: &str, said: u32) -> String {
    if said == 1 {
        return olo_kit::tr!("Keep It Going: said once, waiting for {} to work", handle).to_owned();
    }
    olo_kit::tr!("Keep It Going: said {} in a row, waiting for {} to work", olo_kit::words::count(u64::from(said), "once", "{n} times"), handle).to_owned()
}

impl Section {
    fn name(self) -> String {
        match self {
            Section::Reminders => olo_kit::tr!("Reminders").to_owned(),
            Section::KeepGoing => olo_kit::tr!("Keep It Going").to_owned(),
            Section::AutoApprove => olo_kit::tr!("Auto Approve").to_owned(),
            Section::NextStart => olo_kit::tr!("At Next Start").to_owned(),
            Section::Conversation => olo_kit::tr!("Conversation").to_owned(),
        }
    }


}

/// What a request was for, as its answer comes back.
#[derive(Clone, Debug)]
pub enum Asked {
    /// The reminders, read.
    Reminders,
    /// Whether the daemon has the request this window changes settings by (an older one
    /// answers that it can't read it).
    Probe,
    Add,
    Edit,
    Remove,
    Give,
    KeepGoing,
    Nudge,
    Model,
    Pool,
    /// Keep It Going's wait or limit, Auto Approve, its countdown or a kept command's
    /// answer.
    Setting,
}

/// What a request of this window's sets: each `None` as it is.
#[derive(Default)]
struct Set {
    keep_going_message: Option<String>,
    model: Option<String>,
    allow_token_pool: Option<bool>,
    keep_going_after_minutes: Option<u32>,
    keep_going_in_a_row: Option<u32>,
    auto_approve_after_secs: Option<u32>,
    kept_prompt: Option<olo_armada_proto::KeptPrompt>,
}

/// Why a request didn't do what was asked.
#[derive(Clone, Debug)]
pub enum Failure {
    /// The daemon is older than the request.
    Older,
    Said(String),
    /// No answer came (the transport's words): said in a person's words, these in its tip.
    Unanswered(String),
}

#[derive(Clone)]
pub enum AdvancedMsg {
    /// The host's Token Pool and programs, as the main window was told them again.
    PoolChanged(Box<(PoolStatus, Vec<ProviderConfigInfo>)>),
    /// The agent as the main window was last told it.
    Agent(Box<AgentView>),
    /// The daemon said the agent's reminders changed: they are read again.
    RemindersChanged,
    Choose(usize),
    Answered(Asked, Result<Box<ResponseData>, Failure>),
    // Reminders
    Add,
    Edit,
    AskRemove,
    CancelRemove,
    Remove,
    GiveNow,
    SaveReminder,
    /// The reminder being written changed: Save Reminder follows its words.
    EditorTyped,
    CancelEdit,
    RowMenu(usize, Point<Pixels>),
    RowCommand(String),
    // Keep It Going
    KeepGoing(bool),
    NudgeTyped,
    SaveNudge,
    RevertNudge,
    /// Its wait and its most in a row, as their menus' rows.
    GoingAfter(usize),
    GoingRow(usize),
    // Auto Approve
    AutoApprove(bool),
    ApproveAfter(usize),
    Kept(usize),
    /// Yes asked of the person, and what they chose (Answer Yes, or Cancel).
    KeptYes(bool),
    // At Next Start
    Model(usize),
    SetOtherModel,
    OtherTyped,
    Pool(bool),
    PoolChosen(bool),
    // Conversation
    Conversation(ConversationMsg),
    Close,
}

pub struct AdvancedWindow {
    conn: Arc<ArmadaConn>,
    host_label: crate::HostName,
    agent: AgentView,
    /// The host's Token Pool and its programs, as the main window was last told them: what
    /// the agent's next start does with Use Token Pool ([`pool_standing`]).
    pool: PoolStatus,
    providers: Vec<ProviderConfigInfo>,
    section: Section,
    focus: FocusHandle,
    /// None until read.
    reminders: Option<Vec<InboxItem>>,
    list: ListModel,
    pub(crate) editor: Child<TextField>,
    editor_scroll: ScrollHandle,
    /// The reminder being written: `Some(None)` a new one, `Some(Some(id))` that one; and
    /// the words it had when its editor opened.
    editing: Option<Option<String>>,
    editing_from: String,
    /// The reminder whose removal is being asked.
    removing: Option<String>,
    nudge: Child<TextField>,
    nudge_scroll: ScrollHandle,
    /// The words the nudge's field was given (what Revert goes back to); whether they
    /// changed elsewhere as the person wrote.
    nudge_from: String,
    nudge_elsewhere: bool,
    model_idx: usize,
    model_other: Child<TextField>,
    /// A request is out: what would send another waits.
    busy: bool,
    /// The daemon has none of this window's requests: "Update Olo on HOST".
    older: bool,
    /// What became of the last thing done, and whether that is a failure.
    said: Option<(String, bool)>,
    /// What [`Self::said`] says of an unanswered call, and the transport's own words for it
    /// (its tip): said until the host answers again.
    said_tip: Option<(String, String)>,
    conversation: conversation_pane::ConversationPane,
    #[cfg(test)]
    pub(super) opening: (std::sync::mpsc::Sender<Asked>, Option<std::sync::mpsc::Receiver<Asked>>),
}

impl AdvancedWindow {
    /// The window for `agent`, on the host `host_label` names.
    pub fn open(conn: Arc<ArmadaConn>, host_label: crate::HostName, agent: AgentView, pool: PoolStatus, providers: Vec<ProviderConfigInfo>) -> WindowHandle<AdvancedWindow> {
        let title = olo_kit::tr!("{} — Advanced", agent.handle).to_owned();
        // (As wide as the Reminders footer's buttons need, in the language they show.)
        let sections = sections_w();
        let wide = (WIDTH + sections - SECTIONS_W).max((2.0 * m::WINDOW_INSET + sections + GUTTER + reminder_buttons_w(REMINDER_BUTTONS.len()) + m::SPACING).ceil());
        // (Never narrower than Add Reminder… needs, in the language shown, either.)
        let least = LEAST_W.max((2.0 * m::WINDOW_INSET + reminder_buttons_w(1)).ceil());
        let opts = WindowOptions::new(title, wide, WELL_H).min_size(least, WELL_H).dialog().child();
        olo_kit::open_window(opts, move |cx| Self::new(conn, host_label, agent, pool, providers, cx))
    }

    fn new(conn: Arc<ArmadaConn>, host_label: crate::HostName, agent: AgentView, pool: PoolStatus, providers: Vec<ProviderConfigInfo>, cx: &mut Cx<Self>) -> Self {
        let editor_scroll = ScrollHandle::new();
        let editor = cx.new_view(|_| TextField::new().name("Reminder").multiline(false).scrolled_by(&editor_scroll));
        let nudge_scroll = ScrollHandle::new();
        let nudge_from = agent.keep_going_message.clone().unwrap_or_default();
        let nudge =
            cx.new_view(|_| TextField::new().name("Keep It Going’s words").multiline(false).with_text(nudge_from.clone()).scrolled_by(&nudge_scroll));
        let model_other = cx.new_view(|_| TextField::new().name("Model ID").hint("As its harness names it"));
        // (Save Reminder is enabled by what is typed: drawn only when something else drew
        // the pane, it stayed greyed for up to six seconds after the words were in, and a
        // press then saved nothing: the lead's live run, 2026-12-08.)
        cx.subscribe(&editor, |this, ev: &TextFieldEvent, cx| {
            if matches!(ev, TextFieldEvent::Changed | TextFieldEvent::Typed(_)) {
                this.message(AdvancedMsg::EditorTyped, cx);
            }
        });
        cx.subscribe(&nudge, |this, ev: &TextFieldEvent, cx| {
            if matches!(ev, TextFieldEvent::Changed | TextFieldEvent::Typed(_)) {
                this.message(AdvancedMsg::NudgeTyped, cx);
            }
        });
        cx.subscribe(&model_other, |this, ev: &TextFieldEvent, cx| match ev {
            TextFieldEvent::Entered => this.message(AdvancedMsg::SetOtherModel, cx),
            _ => this.message(AdvancedMsg::OtherTyped, cx),
        });
        let mut me = Self {
            conn,
            host_label,
            pool,
            providers,
            section: Section::Reminders,
            focus: FocusHandle::new(),
            reminders: None,
            list: ListModel::new(false),
            editor,
            editor_scroll,
            editing: None,
            editing_from: String::new(),
            removing: None,
            nudge,
            nudge_scroll,
            nudge_from,
            nudge_elsewhere: false,
            model_idx: 0,
            model_other,
            busy: false,
            older: false,
            said: None,
            said_tip: None,
            conversation: Default::default(),
            #[cfg(test)]
            opening: {
                let (tx, rx) = std::sync::mpsc::channel();
                (tx, Some(rx))
            },
            agent,
        };
        me.model_from_agent(cx);
        me.read_reminders(cx);
        // (A request that changes nothing: whether this daemon has it.)
        let probe = me.request(Set::default());
        me.ask(Asked::Probe, probe, cx);
        me.list.focus(cx);
        me
    }

    /// Sends `request` off the window's thread; its answer comes back as `Answered(asked, …)`.
    fn ask(&mut self, asked: Asked, request: Request, cx: &mut Cx<Self>) {
        if !matches!(asked, Asked::Reminders | Asked::Probe) {
            self.busy = true;
            self.said = None;
        }
        let conn = self.conn.clone();
        let messenger = cx.messenger();
        olo_kit::app_kit::pool::run(move || {
            let got = match conn.call_reply(request) {
                Ok(reply) if reply.ok => Ok(Box::new(reply.data.unwrap_or(ResponseData::Ok))),
                Ok(reply) if is_older(&reply) => Err(Failure::Older),
                Ok(reply) => Err(Failure::Said(reply.error.unwrap_or_else(|| olo_kit::words::tr("The daemon refused.").into()))),
                Err(e) => Err(Failure::Unanswered(e)),
            };
            messenger.send(AdvancedMsg::Answered(asked, got));
        })
        .detach();
        cx.invalidate();
    }

    /// The host answered, or told news: what was said of its silence goes (and only that), and
    /// what it left unanswered of the agent's conversations is asked again.
    fn host_heard(&mut self, cx: &mut Cx<Self>) {
        let Some((unanswered, _)) = self.said_tip.take() else { return };
        if self.said.as_ref().is_some_and(|(said, _)| *said == unanswered) {
            self.said = None;
        }
        // (Its conversations, where listing them went unanswered, asked again now.)
        self.conversation.ask_again();
        self.conversation_shown(cx);
    }

    fn read_reminders(&mut self, cx: &mut Cx<Self>) {
        let request = Request::InboxList { tree_id: self.agent.tree_id.clone(), handle: self.agent.handle.clone(), pinned_only: true };
        self.ask(Asked::Reminders, request, cx);
    }

    fn request(&self, set: Set) -> Request {
        Request::AgentSetAdvanced {
            tree_id: self.agent.tree_id.clone(),
            handle: self.agent.handle.clone(),
            keep_going_message: set.keep_going_message,
            model: set.model,
            effort: None,
            allow_token_pool: set.allow_token_pool,
            keep_going_after_minutes: set.keep_going_after_minutes,
            keep_going_in_a_row: set.keep_going_in_a_row,
            auto_approve_after_secs: set.auto_approve_after_secs,
            kept_prompt: set.kept_prompt,
        }
    }

    fn set_advanced(&mut self, asked: Asked, set: Set, cx: &mut Cx<Self>) {
        let request = self.request(set);
        self.ask(asked, request, cx);
    }

    /// Auto Approve or Keep It Going turned on or off, as in Settings.
    fn assist(&mut self, asked: Asked, auto_approve: Option<bool>, keep_going: Option<bool>, cx: &mut Cx<Self>) {
        let request = Request::AgentSetAssist {
            tree_id: self.agent.tree_id.clone(),
            handle: self.agent.handle.clone(),
            auto_approve,
            keep_going,
            full_permissions: None,
            keep_going_message: None,
            account_mcp: None,
        };
        self.ask(asked, request, cx);
    }

    fn selected(&self) -> Option<&InboxItem> {
        let row = self.list.state().single()?;
        self.reminders.as_ref()?.get(row)
    }

    /// The reminders, kept as they came: the one selected stays selected.
    fn take_reminders(&mut self, mut items: Vec<InboxItem>) {
        let selected = self.selected().map(|r| r.id.clone());
        items.retain(|r| r.pinned);
        items.sort_by_key(|r| r.created_at);
        let at = selected.and_then(|id| items.iter().position(|r| r.id == id)).or((!items.is_empty()).then_some(0));
        // (Words being written whose reminder changed or went meanwhile: said, not lost.)
        if let Some(Some(id)) = &self.editing
            && items.iter().find(|r| &r.id == id).is_none_or(|r| r.body != self.editing_from)
        {
            self.said = Some((olo_kit::tr!("Changed elsewhere: Cancel to see it.").to_owned(), false));
        }
        if self.removing.as_ref().is_some_and(|id| !items.iter().any(|r| &r.id == id)) {
            self.removing = None;
        }
        self.reminders = Some(items);
        let mut state = self.list.state_mut();
        match at {
            Some(row) => state.select(row),
            None => state.selected.clear(),
        }
    }

    /// The model menu and the field for another, as the agent has them.
    fn model_from_agent(&mut self, cx: &mut Cx<Self>) {
        let presets = model_presets(self.agent.cli);
        let other = presets.iter().position(|(_, v)| *v == Some(""));
        let shown = self.agent.model.as_deref();
        let (idx, typed) = match presets.iter().position(|(_, v)| v.is_some_and(|v| !v.is_empty()) && *v == shown) {
            Some(i) => (i, None),
            None => match (shown, other) {
                (Some(m), Some(o)) => (o, Some(m.to_owned())),
                _ => (0, None),
            },
        };
        self.model_idx = idx;
        if let Some(typed) = typed {
            self.model_other.update(cx, |f, cx| f.set_text(typed, cx));
        }
    }

    fn other_chosen(&self) -> bool {
        model_presets(self.agent.cli).get(self.model_idx).is_some_and(|(_, v)| *v == Some(""))
    }

    fn nudge_typed(&self, cx: &Cx<Self>) -> bool {
        self.nudge.read(cx).text().trim() != self.nudge_from.trim()
    }

    /// The agent as the main window was told it last: what isn't being written follows it.
    fn take_agent(&mut self, agent: AgentView, cx: &mut Cx<Self>) {
        if agent.older_than(&self.agent) {
            return;
        }
        let words = agent.keep_going_message.clone().unwrap_or_default();
        if words != self.nudge_from {
            if self.nudge_typed(cx) {
                self.nudge_elsewhere = true;
            } else {
                self.nudge.update(cx, |f, cx| f.set_text(words.clone(), cx));
                self.nudge_from = words;
            }
        }
        let model_was = self.agent.model.clone();
        self.agent = agent;
        if self.agent.model != model_was {
            self.model_from_agent(cx);
        }
        cx.invalidate();
    }

    fn begin_edit(&mut self, item: Option<(String, String)>, cx: &mut Cx<Self>) {
        if self.older {
            return;
        }
        let (id, words) = match item {
            Some((id, words)) => (Some(id), words),
            None => (None, String::new()),
        };
        self.editing = Some(id);
        self.editing_from = words.clone();
        self.removing = None;
        self.said = None;
        self.editor.update(cx, |f, cx| {
            f.set_text(words, cx);
            f.caret_to_end(cx);
        });
        self.editor.focus(cx);
        cx.invalidate();
    }

    /// "Set by ben today at 13:05 · given again today at 14:10".
    fn said_under(item: &InboxItem, now: i64, h24: bool) -> String {
        let who = olo_armada_proto::said_by(&item.envelope);
        let at = |ms: i64| olo_kit::when::day_at(ms / 1000, now, h24);
        let set = match item.edited_at {
            Some(edited) => olo_kit::tr!("Changed by {} {}", who, at(edited)).to_owned(),
            None => olo_kit::tr!("Set by {} {}", who, at(item.created_at)).to_owned(),
        };
        let given = match item.last_given_at {
            Some(given) => olo_kit::tr!("given again {}", at(given)).to_owned(),
            None => olo_kit::tr!("not given again yet").to_owned(),
        };
        format!("{set} · {given}")
    }

    fn reminders_pane(&mut self, width: f32, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let handle = self.agent.handle.clone();
        let mut pane = div().w_full().flex().flex_col().gap(px(m::SPACING)).child(StringView::new(olo_kit::tr!("{} gets these reminders each time it shortens its context.", handle)).wrap(true));
        let can = !self.older && !self.busy;

        if let Some(id) = &self.editing {
            let focused = self.editor.read(cx).is_focused();
            let title = if id.is_some() { olo_kit::tr!("Edit Reminder").to_owned() } else { olo_kit::tr!("New Reminder").to_owned() };
            let well = div().w_full().h(px(WELL_H)).child(ScrollView::new(&self.editor_scroll).auto_hide(true).focused(focused).background(p.document_background).child(
                // (All of the well takes a click, its caret going to the end below the
                // words, as a text view's does.)
                div().min_h(px(WELL_H - 4.0)).flex().flex_col().px(px(m::TIGHT)).py(px(m::TIGHT / 2.0)).child(&self.editor).child(div().flex_1().on_mouse_down(
                    olo_kit::MouseButton::Left,
                    cx.listener(|v: &mut Self, _: &olo_kit::MouseDownEvent, cx| {
                        v.editor.focus(cx);
                        v.editor.update(cx, |f, cx| f.caret_to_end(cx));
                    }),
                )),
            ));
            let empty = self.editor.read(cx).text().trim().is_empty();
            let buttons = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(m::TIGHT))
                .w_full()
                .child(Button::new(olo_kit::tr!("Cancel")).on_click(cx.msg(AdvancedMsg::CancelEdit)))
                .child(Button::new(olo_kit::tr!("Save Reminder")).default(true).enabled(can && !empty).on_click(cx.msg(AdvancedMsg::SaveReminder)));
            return pane.child(StringView::new(title).bold(true)).child(well).child(buttons).into_element();
        }

        let count = self.reminders.as_ref().map_or(0, Vec::len);
        let chosen = self.selected().is_some();
        let body = match &self.reminders {
            None => crate::armada_blank_well(),
            Some(items) if items.is_empty() => crate::armada_empty_well(
                "notifications",
                olo_kit::tr!("No Reminders"),
                olo_kit::tr!("Add a reminder to keep an instruction across summaries."),
                false,
            ),
            Some(_) => {
                let col_w = width - 4.0 - olo_kit::widgets::SCROLL_BAR;
                let now = now_secs();
                let h24 = olo_kit::when::twenty_four_hour();
                let list = ColumnListView::new(cx, "armada-reminders", &self.list, vec![Column::new("Reminder", col_w)], count, move |this: &Self, cell: &mut Cell, g: &mut Painter| {
                    let Some(item) = this.reminders.as_ref().and_then(|r| r.get(cell.row)) else { return };
                    let p = theme::palette();
                    let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
                    let left = cell.bounds.left() + px(m::CELL_INSET);
                    let line = cell.bounds.size.height / 2.0;
                    let room = cell.bounds.size.width - px(2.0 * m::CELL_INSET);
                    // (Its words on one line, cut where they don't fit: the whole is the
                    // editor's, and what agents read.)
                    let words = item.body.split_whitespace().collect::<Vec<_>>().join(" ");
                    let font = style::ui_font(FontWeight::NORMAL);
                    style::label_fit(g, left, cell.bounds.top() + line / 2.0 + px(2.0), style::Align::Left, words, style::PLAIN_SIZE, font.clone(), cell.text_color, room);
                    let under = Self::said_under(item, now, h24);
                    style::label_fit(g, left, cell.bounds.top() + line * 1.5 - px(2.0), style::Align::Left, under.clone(), style::SMALL_SIZE, font, quiet, room);
                    cell.say(format!("{} ({under})", item.body));
                })
                .no_header()
                .row_height(2.0 * m::LIST_ROW - 4.0)
                .on_select(cx.msg_with(|_: &()| AdvancedMsg::CancelRemove))
                .on_context(cx.msg_with(|(row, at): &(usize, Point<Pixels>)| AdvancedMsg::RowMenu(*row, *at)));
                // (Not while Remove asks: Return is its question's, Cancel's. With the list's
                // keyboard it opened the reminder to edit instead, found-3.)
                let list = if self.removing.is_none() { list.on_open(cx.msg_with(|_: &usize| AdvancedMsg::Edit)) } else { list };
                list.into_element()
            }
        };
        pane = pane.child(div().w_full().h(px(WELL_H)).child(body));

        // (Asked inline, Remove Reminder off meanwhile.)
        if let Some(words) = self.removing.as_ref().and_then(|id| self.reminders.as_ref()?.iter().find(|r| &r.id == id)).map(|r| r.body.clone()) {
            // (Cancel the default, Return's and Escape's, on the right, as every confirmation's
            // is here: it stood left of Remove Reminder, found-3.)
            let actions = crate::keep_or_go(cx, Button::new(olo_kit::tr!("Remove Reminder")).enabled(can).on_click(cx.msg(AdvancedMsg::Remove)), "Cancel", AdvancedMsg::CancelRemove);
            let body = vec![
                StringView::new(words.split_whitespace().collect::<Vec<_>>().join(" ")).cut(true).into_element(),
                StringView::new(olo_kit::tr!("{} isn’t given it again after this.", handle)).dim(true).wrap(true).into_element(),
            ];
            pane = pane.child(crate::beos_alert_card("remove-reminder", "warning", crate::WARNING_AMBER, olo_kit::tr!("Remove this reminder?"), body, actions));
        }

        let empty = count == 0 && self.reminders.is_some();
        // (As many as fit, the last the first to go: each is in a row's context menu too,
        // and Return edits, Delete removes.)
        let shown = (1..=REMINDER_BUTTONS.len()).rev().find(|n| reminder_buttons_w(*n) <= width).unwrap_or(1);
        let mut buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .w_full()
            .child(Button::new(olo_kit::tr!("Add Reminder…")).default(empty && !self.older).enabled(can).on_click(cx.msg(AdvancedMsg::Add)));
        if shown > 1 {
            buttons = buttons.child(Button::new(olo_kit::tr!("Edit Reminder…")).enabled(can && chosen).on_click(cx.msg(AdvancedMsg::Edit)));
        }
        if shown > 2 {
            buttons = buttons.child(Button::new(olo_kit::tr!("Remove Reminder")).enabled(can && chosen && self.removing.is_none()).on_click(cx.msg(AdvancedMsg::AskRemove)));
        }
        if shown > 3 {
            buttons = buttons.child(div().flex_1()).child(Button::new(olo_kit::tr!("Give Now")).enabled(can && chosen).on_click(cx.msg(AdvancedMsg::GiveNow)));
        }
        pane.child(buttons).into_element()
    }

    fn keep_going_pane(&mut self, width: f32, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let handle = self.agent.handle.clone();
        let focused = self.nudge.read(cx).is_focused();
        let line_h = f32::from(TextField::line_height_for(cx.scale_factor(), style::PLAIN_SIZE));
        let well_h = NUDGE_LINES * line_h + m::TIGHT + 4.0;
        let well = div().w_full().h(px(well_h)).child(ScrollView::new(&self.nudge_scroll).auto_hide(true).focused(focused).background(p.document_background).child(
            div().min_h(px(well_h - 4.0)).flex().flex_col().px(px(m::TIGHT)).py(px(m::TIGHT / 2.0)).child(&self.nudge).child(div().flex_1().on_mouse_down(
                olo_kit::MouseButton::Left,
                cx.listener(|v: &mut Self, _: &olo_kit::MouseDownEvent, cx| {
                    v.nudge.focus(cx);
                    v.nudge.update(cx, |f, cx| f.caret_to_end(cx));
                }),
            )),
        ));
        let whose = match (&self.agent.keep_going_message, &self.agent.keep_going_by) {
            (None, _) => olo_kit::tr!("An empty field uses the default message.").to_owned(),
            (Some(_), Some(by)) => olo_kit::tr!("Set by {}, and given under a line saying whose words they are.", by.said()).to_owned(),
            (Some(_), None) => olo_kit::tr!("Set before Olo kept who set them.").to_owned(),
        };
        let can = !self.older && !self.busy;
        // (Its wait and its most in a row, as Rex's in Preferences; an older daemon's agent
        // has neither to choose: the menus say what it does, off, and the words why.)
        let div_x = divider_for(&[olo_kit::tr!("Send after:"), olo_kit::tr!("In a row, at most:")]);
        let menus = match (self.agent.keep_going_after_minutes, self.agent.keep_going_in_a_row) {
            (Some(after), Some(row)) => {
                let afters = offered(&GOING_MINUTES, after);
                let rows = offered(&GOING_ROW, row);
                let after_at = afters.iter().position(|v| *v == after).unwrap_or(0);
                let row_at = rows.iter().position(|v| *v == row).unwrap_or(0);
                (
                    MenuField::new("advanced-going-after", afters.iter().map(|v| SharedString::from(minutes_said(*v))).collect(), after_at)
                        .label(olo_kit::tr!("Send after:"))
                        .divider(div_x)
                        .width(width)
                        .enabled(can)
                        .on_change(cx.msg_with(|i: &usize| AdvancedMsg::GoingAfter(*i))),
                    MenuField::new("advanced-going-row", rows.iter().map(|v| SharedString::from(times_said(*v))).collect(), row_at)
                        .label(olo_kit::tr!("In a row, at most:"))
                        .divider(div_x)
                        .width(width)
                        .enabled(can)
                        .on_change(cx.msg_with(|i: &usize| AdvancedMsg::GoingRow(*i))),
                    String::new(),
                )
            }
            _ => (
                MenuField::new("advanced-going-after", vec![SharedString::from(olo_kit::words::count(20, "1 second", "{n} seconds"))], 0)
                    .label(olo_kit::tr!("Send after:"))
                    .divider(div_x)
                    .width(width)
                    .enabled(false),
                MenuField::new("advanced-going-row", vec![SharedString::from(olo_kit::tr!("No limit"))], 0).label(olo_kit::tr!("In a row, at most:")).divider(div_x).width(width).enabled(false),
                match self.host_label.in_sentence() {
                    Some(host) => olo_kit::tr!("Olo Agent Armada on {} waits 20 seconds and has no limit: update it to choose these.", host),
                    None => olo_kit::tr!("Olo Agent Armada on this computer waits 20 seconds and has no limit: update it to choose these.").to_owned(),
                },
            ),
        };
        let mut pane = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            // (The setting the box above its terminal and Agent ▸ Keep It Going turn on and
            // off, by the same request, and as freely: each follows the others.)
            .child(
                CheckBox::new(olo_kit::tr!("Keep {} going when it stops with work left", handle), self.agent.keep_going)
                    .height(m::CONTROL_HEIGHT)
                    .wrap()
                    .enabled(!self.busy)
                    .on_toggle(cx.msg_with(|on: &bool| AdvancedMsg::KeepGoing(*on))),
            )
            .child(menus.0)
            .child(menus.1);
        if !menus.2.is_empty() {
            pane = pane.child(StringView::new(menus.2).small(true).dim(true).wrap(true));
        }
        // (Resting: said while it lasts, as its head says it.)
        if let Some(said) = self.agent.keep_going_rested.filter(|_| self.agent.keep_going) {
            pane = pane.child(StringView::new(rested_said(&handle, said)).wrap(true));
        }
        pane = pane.child(div().pt(px(m::TIGHT)).child(group_title("Message")))
            .child(StringView::new(whose).small(true).dim(true).wrap(true))
            .child(well);
        if self.nudge_elsewhere {
            pane = pane.child(StringView::new(olo_kit::tr!("Changed elsewhere: Revert to see it.")).wrap(true));
        }
        pane.into_element()
    }

    fn auto_approve_pane(&mut self, width: f32, cx: &mut Cx<Self>) -> Element {
        // (Nothing of Pi's is Auto Approve's: the daemon refuses it, and the line below says
        // why. `CliKind::auto_approve_answers`.)
        let answers = self.agent.cli.auto_approve_answers();
        let can = !self.older && !self.busy && answers;
        let claude = self.agent.cli == CliKind::Claude;
        let div_x = divider_for(&["Answer after:", "If a person must decide:"]);
        let mut pane = div().w_full().flex().flex_col().gap(px(m::STACK)).child(group_title("Automatic answers")).child(
            CheckBox::new(olo_kit::tr!("Automatically answer eligible prompts with Yes"), self.agent.auto_approve)
                .height(m::CONTROL_HEIGHT)
                .wrap()
                .enabled(!self.busy && answers)
                .on_toggle(cx.msg_with(|on: &bool| AdvancedMsg::AutoApprove(*on))),
        );
        match self.agent.auto_approve_after_secs {
            Some(secs) => {
                let all = offered(&APPROVE_AFTER, secs);
                let at = all.iter().position(|v| *v == secs).unwrap_or(0);
                pane = pane.child(
                    MenuField::new("advanced-approve-after", all.iter().map(|v| SharedString::from(seconds_said(*v))).collect(), at)
                        .label(olo_kit::tr!("Answer after:"))
                        .divider(div_x)
                        .width(width)
                        .enabled(can)
                        .on_change(cx.msg_with(|i: &usize| AdvancedMsg::ApproveAfter(*i))),
                );
                if answers {
                    let said = if secs == 0 {
                        olo_kit::tr!("Armada answers without a countdown.")
                    } else {
                        olo_kit::tr!("Press Stop or type in the terminal to answer a prompt yourself.")
                    };
                    pane = pane.child(StringView::new(said).small(true).dim(true).wrap(true));
                }
            }
            None => {
                pane = pane
                    .child(
                        MenuField::new("advanced-approve-after", vec![SharedString::from(olo_kit::tr!("2.5 seconds"))], 0)
                            .label(olo_kit::tr!("Answer after:"))
                            .divider(div_x)
                            .width(width)
                            .enabled(false),
                    )
                    .child(
                        StringView::new(match self.host_label.in_sentence() {
                            Some(host) => olo_kit::tr!("Olo Agent Armada on {} answers 2.5 seconds after it sees a box, with no countdown: update it to choose one.", host),
                            None => olo_kit::tr!("Olo Agent Armada on this computer answers 2.5 seconds after it sees a box, with no countdown: update it to choose one.").to_owned(),
                        })
                        .wrap(true),
                    );
            }
        }
        // (What its harness asks, with Full Permissions and without: Claude Code's hook holding
        // its answer for the countdown only where its daemon counts one down; an older one
        // answers on sight, as the line above says.)
        // (Codex under its own reviewer, its auto mode: as its run was started where it runs,
        // else as its next start will be. Decision 2 of ARMADA-HOST-21.)
        let reviewer = self.agent.cli == CliKind::Codex
            && match self.agent.lineage.started_with.as_ref().filter(|_| self.agent.pid.is_some()) {
                Some(with) => with.reviewer,
                None => self.agent.auto_mode == Some(true),
            };
        let asks = match (self.agent.cli, self.agent.full_permissions) {
            (CliKind::Pi, _) => Some(olo_kit::tr!("Auto Approve answers only a box its harness’s own hook reports, and Pi has no such hook.").to_owned()),
            (CliKind::Codex, false) if reviewer => Some(olo_kit::tr!("Codex’s own review decides its commands; Auto Approve answers only a box Codex itself shows.").to_owned()),
            (CliKind::Claude, false) if self.agent.auto_approve_after_secs.is_some() => {
                Some(olo_kit::tr!("Only the prompt identified by the hook can receive an answer.").to_owned())
            }
            (CliKind::Claude, true) => Some(olo_kit::tr!("With Full Permissions, Claude Code asks only about the commands it keeps for a person.").to_owned()),
            (CliKind::Codex, true) => Some(olo_kit::tr!("With Full Permissions, Codex asks nothing: there is nothing to answer.").to_owned()),
            _ => None,
        };
        if claude {
            pane = pane.child(div().pt(px(m::TIGHT)).child(group_title("Claude Code")));
        }
        if let Some(asks) = asks {
            pane = pane.child(StringView::new(asks).size(style::SMALL_SIZE).dim(true).wrap(true));
        }
        if claude && let Some(kept) = self.agent.kept_prompt {
            let at = KEPT.iter().position(|k| *k == kept).unwrap_or(0);
            let consequence = match kept {
                olo_armada_proto::KeptPrompt::No => olo_kit::tr!("The command won’t run. Only a person can choose Yes."),
                olo_armada_proto::KeptPrompt::Yes => olo_kit::tr!("The command runs without asking. Only a person can choose Yes."),
                olo_armada_proto::KeptPrompt::Leave => olo_kit::tr!("Claude Code waits for you to answer. Only a person can choose Yes."),
            };
            pane = pane.child(MenuField::new("advanced-kept", KEPT.iter().map(|k| SharedString::from(kept_said(*k))).collect(), at)
                .label("If a person must decide:").divider(div_x).width(width).enabled(can)
                .on_change(cx.msg_with(|i: &usize| AdvancedMsg::Kept(*i))))
                .child(StringView::new(consequence).small(true).dim(true).wrap(true));
        }
        pane.into_element()
    }

    fn next_start_pane(&mut self, width: f32, cx: &mut Cx<Self>) -> Element {
        let handle = self.agent.handle.clone();
        let presets = model_presets(self.agent.cli);
        // (The harness's own names, as the launch dialog lists them.)
        let options: Vec<SharedString> = presets.iter().map(|(label, _)| SharedString::from(*label)).collect();
        let div_x = divider_for(&[olo_kit::tr!("Model:"), olo_kit::tr!("Model ID:")]);
        let can = !self.older && !self.busy;
        let mut pane = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .child(group_title("Next start"))
            .child(
                MenuField::new("advanced-model", options, self.model_idx)
                    .label(olo_kit::tr!("Model:"))
                    .divider(div_x)
                    .width(width)
                    .enabled(can)
                    .on_change(cx.msg_with(|i: &usize| AdvancedMsg::Model(*i))),
            );
        if self.other_chosen() {
            let typed = self.model_other.read(cx).text().trim().to_owned();
            let new = !typed.is_empty() && Some(typed.as_str()) != self.agent.model.as_deref();
            pane = pane.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::TIGHT))
                    .w_full()
                    .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.model_other).label(olo_kit::tr!("Model ID:")).divider(div_x)))
                    .child(Button::new(olo_kit::tr!("Set Model")).height(m::CONTROL_HEIGHT).enabled(can && new).on_click(cx.msg(AdvancedMsg::SetOtherModel))),
            );
        }
        // (The box is the agent's own leave, kept with it, changeable whether or not the
        // host's pool serves its harness now: the daemon starts it through the pool only
        // when both say so. Greyed, a person couldn't take the leave back before lending
        // that harness's accounts; the words say what its next start does, and why. They
        // said the pool was used on a host where none ran: the lead's live run, 2026-12-08.)
        let pool_said = if self.agent.allow_token_pool { self.pool_message(false) } else { olo_kit::tr!("{} starts with its own sign-in.", handle) };
        pane = pane.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .w_full()
                .child(CheckBox::new(olo_kit::tr!("Use Token Pool"), self.agent.allow_token_pool).height(m::CONTROL_HEIGHT).enabled(can).on_toggle(cx.msg_with(|on: &bool| AdvancedMsg::Pool(*on))))
                .child(div().pl(px(m::MARK_SIZE + m::MARK_GAP)).child(StringView::new(pool_said).size(style::SMALL_SIZE).dim(true).wrap(true))),
        );
        let note = if self.agent.restart_pending {
            olo_kit::tr!("{} is running: these take effect at its next start.", handle)
        } else {
            olo_kit::tr!("Changing these settings won’t restart {}.", handle)
        };
        pane = pane.child(StringView::new(note).small(true).dim(true).wrap(true));
        pane.into_element()
    }

    /// The pane and the confirmation describe the same next start. The
    /// confirmation names the agent because it opens in a separate window.
    fn pool_message(&self, confirming: bool) -> String {
        let host = self.host_label.in_sentence();
        let handle = &self.agent.handle;
        match pool_standing(self.agent.cli, &self.pool, &self.providers) {
            PoolStanding::Serves if confirming => match host {
                Some(host) => olo_kit::tr!("From its next start, {}’s requests go through {}’s Token Pool and its accounts.", handle, host),
                None => olo_kit::tr!("From its next start, {}’s requests go through this computer’s Token Pool and its accounts.", handle),
            },
            PoolStanding::Serves => match host {
                Some(host) => olo_kit::tr!("Its requests go through {}’s Token Pool and its accounts.", host),
                None => olo_kit::tr!("Its requests go through this computer’s Token Pool and its accounts.").to_owned(),
            },
            PoolStanding::NoAccount { kind } if confirming => match host {
                Some(host) => olo_kit::tr!("From its next start, {}’s requests go to {}’s Token Pool, which has no {} account turned on: they fail until it has one.", handle, host, kind),
                None => olo_kit::tr!("From its next start, {}’s requests go to this computer’s Token Pool, which has no {} account turned on: they fail until it has one.", handle, kind),
            },
            PoolStanding::NoAccount { kind } => match host {
                Some(host) => olo_kit::tr!("Its requests go to {}’s Token Pool, which has no {} account turned on: they fail until it has one.", host, kind),
                None => olo_kit::tr!("Its requests go to this computer’s Token Pool, which has no {} account turned on: they fail until it has one.", kind),
            },
            PoolStanding::NotRunning => match host {
                Some(host) => olo_kit::tr!("The Token Pool on {} isn’t running: {} starts with its own sign-in.", host, handle),
                None => olo_kit::tr!("The Token Pool on this computer isn’t running: {} starts with its own sign-in.", handle),
            },
            PoolStanding::Off { program } => match host {
                Some(host) => olo_kit::tr!("The Token Pool on {} is off for {} (Providers): {} starts with its own sign-in.", host, program, handle),
                None => olo_kit::tr!("The Token Pool on this computer is off for {} (Providers): {} starts with its own sign-in.", program, handle),
            },
            PoolStanding::NotItsHarness { program } => olo_kit::tr!("The Token Pool doesn’t serve {}: {} starts with its own sign-in.", program, handle),
        }
    }
}

/// What a host's Token Pool does for a harness's agent at its next start, where the agent
/// may use it: as the daemon decides it (the pool answers and isn't off, and the harness's
/// own switch in Providers is on), and whether an account there serves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PoolStanding {
    /// Its requests go through the pool, which has an account turned on for them.
    Serves,
    /// They go to the pool, which has no account of `kind` ("Claude") turned on.
    NoAccount { kind: &'static str },
    /// No pool runs on the host: it signs in on its own.
    NotRunning,
    /// The pool runs, and Providers has `program` sign in on its own.
    Off { program: String },
    /// The pool serves no such harness (Antigravity, Pi).
    NotItsHarness { program: String },
}

/// What `pool` and `providers` (the host's, as last told) do for an agent of `cli`.
pub fn pool_standing(cli: CliKind, pool: &PoolStatus, providers: &[ProviderConfigInfo]) -> PoolStanding {
    let program = providers.iter().find(|p| p.cli == cli);
    let name = || program.map_or_else(|| cli.display_name().to_owned(), |p| p.display_name.clone());
    let Some((provider, kind)) = crate::badges::pool_provider(cli) else { return PoolStanding::NotItsHarness { program: name() } };
    if !pool.running {
        PoolStanding::NotRunning
    } else if !program.is_some_and(|p| p.use_token_pool) {
        PoolStanding::Off { program: name() }
    } else if !pool.accounts.iter().any(|a| a.enabled && a.provider == provider) {
        PoolStanding::NoAccount { kind }
    } else {
        PoolStanding::Serves
    }
}

/// Whether a daemon's refusal is that it can't read the request: one older than it.
pub(crate) fn is_older(reply: &RpcReply) -> bool {
    reply.error_code.as_deref() == Some("invalid_json") && reply.error.as_deref().is_some_and(|e| e.contains("unknown variant"))
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl View for AdvancedWindow {
    type Message = AdvancedMsg;

    fn message(&mut self, msg: AdvancedMsg, cx: &mut Cx<Self>) {
        match msg {
            // (Each is news from the host: what was said of its silence goes, as the main
            // window's line goes. It stayed red after the host had taken the request and
            // told the agent's new setting: the lead's live run, 2026-12-08.)
            AdvancedMsg::Agent(view) => {
                // (The agent taken first: what was left unanswered is asked for it as it is.)
                self.take_agent(*view, cx);
                self.host_heard(cx);
                self.conversation_shown(cx);
                cx.invalidate();
            }
            AdvancedMsg::RemindersChanged => {
                self.host_heard(cx);
                self.read_reminders(cx);
            }
            AdvancedMsg::PoolChanged(told) => {
                self.host_heard(cx);
                (self.pool, self.providers) = *told;
                cx.invalidate();
            }
            AdvancedMsg::Choose(i) => {
                if let Some(s) = SECTIONS.get(i) {
                    self.section = *s;
                    self.said = None;
                    // (A question left is put away: what is being written is kept.)
                    self.removing = None;
                    // (Shown again: a listing that failed is asked again.)
                    if self.section == Section::Conversation {
                        self.conversation.ask_again();
                    }
                    self.conversation_shown(cx);
                    cx.invalidate();
                }
            }
            AdvancedMsg::Answered(asked, got) => {
                if !matches!(asked, Asked::Reminders | Asked::Probe) {
                    self.busy = false;
                }
                if got.is_ok() {
                    self.host_heard(cx);
                }
                #[cfg(test)]
                if got.is_ok() && matches!(asked, Asked::Probe | Asked::Reminders) {
                    let (tx, reply) = (self.opening.0.clone(), asked.clone());
                    cx.after_flush(move |_| {
                        let _ = tx.send(reply);
                    });
                }
                match (asked, got) {
                    (_, Err(Failure::Older)) => {
                        self.older = true;
                        // (What it nudges with where none are set: its own default, older
                        // than Olo's one.)
                        self.nudge.update(cx, |f, cx| f.set_hint(olo_armada_proto::KEEP_GOING_SAID_BEFORE, cx));
                    }
                    (Asked::Probe, Err(Failure::Said(_))) => {}
                    (_, Err(Failure::Said(e))) => self.said = Some((e, true)),
                    // (Said raw it was "Resource temporarily unavailable (os error 11)".)
                    (Asked::Probe, Err(Failure::Unanswered(_))) => {}
                    (_, Err(Failure::Unanswered(e))) => {
                        let said = self.host_label.trouble(&e);
                        self.said = Some((said.clone(), true));
                        self.said_tip = Some((said, olo_kit::words::of_said(&e)));
                    }
                    (Asked::Reminders, Ok(data)) => {
                        if let ResponseData::Inbox(items) = *data {
                            self.take_reminders(items);
                        }
                    }
                    (Asked::Add | Asked::Edit, Ok(_)) => {
                        self.editing = None;
                        self.said = Some((olo_kit::tr!("Saved: given to {} again at its next compaction.", self.agent.handle).to_owned(), false));
                        self.list.focus(cx);
                        self.read_reminders(cx);
                    }
                    (Asked::Remove, Ok(_)) => {
                        self.removing = None;
                        self.said = Some((olo_kit::tr!("Removed.").to_owned(), false));
                        self.read_reminders(cx);
                    }
                    (Asked::Give, Ok(data)) => {
                        if let ResponseData::Reminder { given: Some(receipt), .. } = *data {
                            self.said = Some(crate::message_row::receipt_said(&receipt, self.agent.cli, self.agent.state.is_live()));
                        }
                        self.read_reminders(cx);
                    }
                    (asked @ (Asked::Probe | Asked::KeepGoing | Asked::Nudge | Asked::Model | Asked::Pool | Asked::Setting), Ok(data)) => {
                        if let ResponseData::Agent(view) = *data {
                            if matches!(asked, Asked::Nudge) {
                                // (What was saved is what the field shows now, whatever came
                                // meanwhile.)
                                let words = view.keep_going_message.clone().unwrap_or_default();
                                self.said = Some((
                                    if words.is_empty() {
                                        olo_kit::tr!("Saved: {} is nudged with the default words.", view.handle)
                                    } else {
                                        olo_kit::tr!("Saved: {} is nudged with these words.", view.handle)
                                    },
                                    false,
                                ));
                                self.nudge.update(cx, |f, cx| f.set_text(words.clone(), cx));
                                self.nudge_from = words;
                                self.nudge_elsewhere = false;
                            }
                            self.take_agent(view, cx);
                        }
                    }
                }
                cx.invalidate();
            }
            AdvancedMsg::Add => self.begin_edit(None, cx),
            AdvancedMsg::Edit => {
                let item = self.selected().map(|r| (r.id.clone(), r.body.clone()));
                if item.is_some() {
                    self.begin_edit(item, cx);
                }
            }
            AdvancedMsg::AskRemove => {
                if !self.older {
                    self.removing = self.selected().map(|r| r.id.clone());
                    cx.invalidate();
                }
            }
            AdvancedMsg::CancelRemove => {
                if self.removing.take().is_some() {
                    cx.invalidate();
                }
            }
            AdvancedMsg::Remove => {
                if let Some(id) = self.removing.clone() {
                    let request = Request::ReminderRemove { tree_id: self.agent.tree_id.clone(), handle: self.agent.handle.clone(), item_id: id };
                    self.ask(Asked::Remove, request, cx);
                }
            }
            AdvancedMsg::GiveNow => {
                if let Some(id) = self.selected().map(|r| r.id.clone()) {
                    let request = Request::ReminderGive { tree_id: self.agent.tree_id.clone(), handle: self.agent.handle.clone(), item_id: id };
                    self.ask(Asked::Give, request, cx);
                }
            }
            AdvancedMsg::SaveReminder => {
                let text = self.editor.read(cx).text().trim().to_owned();
                if text.is_empty() || self.busy {
                    return;
                }
                let (tree_id, handle) = (self.agent.tree_id.clone(), self.agent.handle.clone());
                match self.editing.clone() {
                    Some(Some(item_id)) => self.ask(Asked::Edit, Request::ReminderEdit { tree_id, handle, item_id, text }, cx),
                    Some(None) => self.ask(Asked::Add, Request::ReminderAdd { tree_id, handle, text, give_now: false, place: Some(PLACE.into()) }, cx),
                    None => {}
                }
            }
            AdvancedMsg::CancelEdit => {
                self.editing = None;
                self.said = None;
                self.list.focus(cx);
                cx.invalidate();
            }
            AdvancedMsg::RowMenu(row, at) => {
                self.list.state_mut().select(row);
                let can = !self.older && !self.busy;
                let menu = olo_kit::Menu::new("Reminder")
                    .item(olo_kit::tr!("Edit Reminder…"), "edit")
                    .enabled(can)
                    .item(olo_kit::tr!("Give Now"), "give")
                    .enabled(can)
                    .separator()
                    .item(olo_kit::tr!("Remove Reminder"), "remove")
                    .enabled(can);
                let view = cx.view_ref();
                olo_kit::menu::context_menu(cx, menu, at, move |command, wcx| view.send(wcx, AdvancedMsg::RowCommand(command.to_owned())));
                cx.invalidate();
            }
            AdvancedMsg::RowCommand(command) => match command.as_str() {
                "edit" => self.message(AdvancedMsg::Edit, cx),
                "give" => self.message(AdvancedMsg::GiveNow, cx),
                "remove" => self.message(AdvancedMsg::AskRemove, cx),
                _ => {}
            },
            AdvancedMsg::KeepGoing(on) => self.assist(Asked::KeepGoing, None, Some(on), cx),
            AdvancedMsg::AutoApprove(on) => self.assist(Asked::Setting, Some(on), None, cx),
            AdvancedMsg::GoingAfter(i) => {
                if let Some(now) = self.agent.keep_going_after_minutes
                    && let Some(v) = offered(&GOING_MINUTES, now).get(i).copied().filter(|v| *v != now)
                {
                    self.set_advanced(Asked::Setting, Set { keep_going_after_minutes: Some(v), ..Set::default() }, cx);
                }
            }
            AdvancedMsg::GoingRow(i) => {
                if let Some(now) = self.agent.keep_going_in_a_row
                    && let Some(v) = offered(&GOING_ROW, now).get(i).copied().filter(|v| *v != now)
                {
                    self.set_advanced(Asked::Setting, Set { keep_going_in_a_row: Some(v), ..Set::default() }, cx);
                }
            }
            AdvancedMsg::ApproveAfter(i) => {
                if let Some(now) = self.agent.auto_approve_after_secs
                    && let Some(v) = offered(&APPROVE_AFTER, now).get(i).copied().filter(|v| *v != now)
                {
                    self.set_advanced(Asked::Setting, Set { auto_approve_after_secs: Some(v), ..Set::default() }, cx);
                }
            }
            AdvancedMsg::Kept(i) => {
                // (None on a daemon from before, whose agent has no such answer: nothing sent.)
                let Some(now) = self.agent.kept_prompt else { return };
                let Some(v) = KEPT.get(i).copied().filter(|v| *v != now) else { return };
                if v != olo_armada_proto::KeptPrompt::Yes {
                    self.set_advanced(Asked::Setting, Set { kept_prompt: Some(v), ..Set::default() }, cx);
                    return;
                }
                // (Asked first, Cancel the default, as Use Token Pool is: one slip of a menu,
                // and every command Claude Code keeps for a person ran for it, nobody asked.
                // Meanwhile the menu shows what stands.)
                let handle = self.agent.handle.clone();
                let message = format!(
                    "{}\n\n{}",
                    olo_kit::tr!("Answer Yes for {} to the commands Claude Code keeps for a person?", handle),
                    olo_kit::tr!(
                        "Claude Code keeps some commands for a person to check even after Auto Approve allowed them, among them one that deletes from the root folder (/). With Yes, Auto Approve answers those Yes for {} after its countdown, and they run with nobody asked.",
                        handle
                    )
                );
                let view = cx.view_ref();
                let _ = olo_kit::widgets::open_alert(cx, olo_kit::tr!("Olo Agent Armada"), "warning", &message, &[olo_kit::tr!("Answer Yes"), olo_kit::tr!("Cancel")], move |choice, wcx| {
                    view.send(wcx, AdvancedMsg::KeptYes(*choice == Some(0)));
                });
                cx.invalidate();
            }
            AdvancedMsg::KeptYes(yes) => {
                if yes && self.agent.kept_prompt.is_some_and(|now| now != olo_armada_proto::KeptPrompt::Yes) {
                    self.set_advanced(Asked::Setting, Set { kept_prompt: Some(olo_armada_proto::KeptPrompt::Yes), ..Set::default() }, cx);
                }
                cx.invalidate();
            }
            AdvancedMsg::NudgeTyped | AdvancedMsg::EditorTyped => cx.invalidate(),
            AdvancedMsg::SaveNudge => {
                let words = self.nudge.read(cx).text().trim().to_owned();
                self.set_advanced(Asked::Nudge, Set { keep_going_message: Some(words), ..Set::default() }, cx);
            }
            AdvancedMsg::RevertNudge => {
                let words = self.agent.keep_going_message.clone().unwrap_or_default();
                self.nudge.update(cx, |f, cx| f.set_text(words.clone(), cx));
                self.nudge_from = words;
                self.nudge_elsewhere = false;
                cx.invalidate();
            }
            AdvancedMsg::Model(i) => {
                self.model_idx = i;
                match model_presets(self.agent.cli).get(i).map(|(_, v)| *v) {
                    Some(Some("")) => self.model_other.focus(cx),
                    Some(model) => {
                        let model = model.unwrap_or_default().to_owned();
                        if Some(model.as_str()) != self.agent.model.as_deref().or(Some("")) {
                            self.set_advanced(Asked::Model, Set { model: Some(model), ..Set::default() }, cx);
                        }
                    }
                    None => {}
                }
                cx.invalidate();
            }
            AdvancedMsg::SetOtherModel => {
                let model = self.model_other.read(cx).text().trim().to_owned();
                if !model.is_empty() && !self.busy {
                    self.set_advanced(Asked::Model, Set { model: Some(model), ..Set::default() }, cx);
                }
            }
            AdvancedMsg::OtherTyped => cx.invalidate(),
            AdvancedMsg::Pool(on) => {
                if !on {
                    self.set_advanced(Asked::Pool, Set { allow_token_pool: Some(false), ..Set::default() }, cx);
                    return;
                }
                // (Asked first, Cancel the default: the host's accounts are a person's to lend.)
                let handle = self.agent.handle.clone();
                let then = self.pool_message(true);
                let message = format!("{}\n\n{then}", olo_kit::tr!("Let {} use the Token Pool?", handle));
                let view = cx.view_ref();
                let _ = olo_kit::widgets::open_alert(cx, olo_kit::tr!("Olo Agent Armada"), "warning", &message, &[olo_kit::tr!("Use Token Pool"), olo_kit::tr!("Cancel")], move |choice, wcx| {
                    view.send(wcx, AdvancedMsg::PoolChosen(*choice == Some(0)));
                });
            }
            AdvancedMsg::PoolChosen(on) => {
                if on {
                    self.set_advanced(Asked::Pool, Set { allow_token_pool: Some(true), ..Set::default() }, cx);
                }
                cx.invalidate();
            }
            AdvancedMsg::Conversation(msg) => self.conversation_message(msg, cx),
            AdvancedMsg::Close => cx.close_window(),
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let wide = f32::from(cx.viewport_size().width);
        let sections = sections_w();
        let side_by_side = wide >= SIDE_BY_SIDE + sections - SECTIONS_W;
        let inner = wide - if side_by_side { m::WINDOW_INSET } else { 2.0 * m::WINDOW_INSET };
        let pane_w = if side_by_side { inner - sections - GUTTER } else { inner };
        let pane = match self.section {
            Section::Reminders => self.reminders_pane(pane_w, cx),
            Section::KeepGoing => self.keep_going_pane(pane_w, cx),
            Section::AutoApprove => self.auto_approve_pane(pane_w, cx),
            Section::NextStart => self.next_start_pane(pane_w, cx),
            Section::Conversation => self.conversation_pane(pane_w, cx),
        };
        let chosen = SECTIONS.iter().position(|s| *s == self.section).unwrap_or(0);
        let main = if side_by_side {
            let list = Sidebar::new("advanced-sections", section_rows(), chosen).sections().on_choose(cx.msg_with(|i: &usize| AdvancedMsg::Choose(*i))).build(cx);
            div().w_full().flex().flex_row().gap(px(GUTTER)).pr(px(m::WINDOW_INSET))
                .child(div().w(px(sections)).min_h(px(olo_kit::widgets::sidebar::height(&section_rows()) + m::WINDOW_INSET)).flex_shrink_0().child(list))
                .child(div().flex_1().min_w_0().py(px(m::WINDOW_INSET)).child(pane))
        } else {
            // (Narrow: the sections in a menu over the pane, as the main window's tabs fold.)
            let names: Vec<SharedString> = SECTIONS.iter().map(|s| SharedString::from(s.name())).collect();
            let menu = MenuField::new("advanced-sections", names, chosen).width(pane_w).on_change(cx.msg_with(|i: &usize| AdvancedMsg::Choose(*i)));
            div().w_full().p(px(m::WINDOW_INSET)).flex().flex_col().gap(px(m::SPACING)).child(menu).child(pane)
        };

        // The footer: what became of the last thing done, and Close.
        let mut said = div().flex_1().min_w_0();
        if self.older {
            said = said.child(
                StringView::new(match self.host_label.in_sentence() {
                    Some(host) => olo_kit::tr!("Update Olo on {} to change these here.", host),
                    None => olo_kit::tr!("Update Olo on this computer to change these here.").to_owned(),
                })
                .wrap(true),
            );
        } else if let Some((text, failed)) = &self.said {
            let shown = if *failed { inline_error(text.clone()) } else { StringView::new(text.clone()).dim(true).wrap(true).into_element() };
            said = said.child(match &self.said_tip {
                Some((unanswered, tip)) if unanswered == text => olo_kit::tip::on(shown, "advanced-said-trouble", tip.clone()),
                _ => shown,
            });
        }
        // (Not while Add Reminder… is the empty list's default: one default a window. Add
        // can never be pressed on an older daemon, so it isn't the default there: it was drawn
        // as the default, disabled, beside Close.)
        let add_is_default = self.section == Section::Reminders && self.reminders.as_ref().is_some_and(Vec::is_empty) && !self.older;
        let mut close_default = self.editing.is_none() && self.removing.is_none() && !add_is_default;
        let mut footer = div().w_full().px(px(m::WINDOW_INSET)).py(px(m::SPACING)).flex().flex_row().items_center().gap(px(m::SPACING)).child(said);
        if self.section == Section::KeepGoing {
            let typed = self.nudge_typed(cx);
            let save = !self.older && !self.busy && typed;
            close_default = !save;
            footer = footer
                .child(Button::new("Revert").enabled(typed || self.nudge_elsewhere).on_click(cx.msg(AdvancedMsg::RevertNudge)))
                .child(Button::new("Save").default(save).enabled(save).on_click(cx.msg(AdvancedMsg::SaveNudge)));
        }
        footer = footer.child(Button::new("Close").default(close_default).on_click(cx.msg(AdvancedMsg::Close)));

        let body = div()
            .w_full()
            .min_h_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v: &mut Self, e: &KeyDownEvent, cx| {
                let command_n = olo_kit::keys::pressed(&olo_kit_base::keys::Shortcut::command(olo_kit::keys::evdev("n")), &e.keystroke);
                match e.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        if v.editing.is_some() {
                            v.message(AdvancedMsg::CancelEdit, cx);
                        } else if v.removing.is_some() {
                            v.message(AdvancedMsg::CancelRemove, cx);
                        } else {
                            cx.close_window();
                        }
                    }
                    "delete" | "backspace" if v.section == Section::Reminders && v.editing.is_none() && v.list.is_focused(cx) => {
                        cx.stop_propagation();
                        v.message(AdvancedMsg::AskRemove, cx);
                    }
                    _ if command_n && v.section == Section::Reminders && v.editing.is_none() => {
                        cx.stop_propagation();
                        v.message(AdvancedMsg::Add, cx);
                    }
                    _ => {}
                }
            }))
            .child(main.flex_grow())
            .child(crate::shell::rule())
            .child(footer);
        crate::dialog_csd_wrap(&olo_kit::tr!("{} — Advanced", self.agent.handle), "advanced-border", body.into_element(), cx)
    }
}
