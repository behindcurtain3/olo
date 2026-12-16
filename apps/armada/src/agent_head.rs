//! The selected agent above its terminal. Agent Details keeps the facts a narrow tab leaves out.

use super::*;
use olo_kit::widgets::{LOCK_BUTTON_WIDTH, MENU_MARK_ROOM, PaneSwitch, button_width, lock_button};

fn label_width(s: &str, size: f32, weight: FontWeight) -> f32 {
    f32::from(style::text_width(s.to_owned(), size, style::ui_font(weight))).ceil() + 1.0
}

fn activity(agent: &AgentView) -> String {
    if let Some(hold) = &agent.account_hold {
        return account_hold_action(hold).to_owned();
    }
    match &agent.state {
        AgentState::WaitingApproval(b) if agent.cut_off.is_none() && b.tool.as_deref() != Some(olo_armada_proto::FOLDER_TRUST_TOOL) => return olo_kit::tr!("Needs approval").into(),
        AgentState::SlowResponseMenu { .. } => return olo_kit::tr!("Slow response").into(),
        AgentState::ContentFiltered { .. } => return olo_kit::tr!("Content filtered").into(),
        _ => {}
    }
    if let Some(said) = agent_attention(agent) {
        return said;
    }
    let mut letters = agent_state_word(agent).chars();
    letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect()
}

fn warnings(agent: &AgentView, unlocked: bool) -> Vec<&'static str> {
    let mut words = Vec::new();
    if unlocked {
        words.push(olo_kit::words::tr("Terminal Unlocked"));
    }
    if agent.cli != CliKind::Command {
        if agent.full_permissions && !agent.lineage.read_only_fork {
            words.push(olo_kit::words::tr("Full Permissions"));
        } else if agent.restart_pending {
            words.push(olo_kit::words::tr("Changes at next start"));
        }
        if agent.lineage.started_with.as_ref().is_some_and(|with| with.codex_unhooked.is_some()) {
            words.push(olo_kit::words::tr("Without Hooks"));
        }
    }
    words
}

fn startup(agent: &AgentView) -> Vec<String> {
    let mut lines = agent.lineage.started_with.as_ref().filter(|_| agent.cli != CliKind::Command).map(brings_said::head).unwrap_or_default();
    for line in &mut lines {
        if !line.ends_with(['.', '!', '?', '。', '！', '？', '।']) {
            line.push('.');
        }
    }
    lines
}

fn reported_model(agent: &AgentView) -> Option<&str> {
    agent
        .live_codex_footer()
        .map(|(m, _)| m.as_str())
        .or_else(|| agent.lineage.started_with.as_ref().and_then(|start| start.reported_model.as_deref()).filter(|s| !s.is_empty() && agent.has_pty && agent.state.is_live()))
}

impl ArmadaApp {
    pub(super) fn facts(&self, agent: &AgentView) -> Vec<String> {
        let mut facts = Vec::new();
        if agent.cli == CliKind::Command {
            facts.push(projects::shown_path(&agent.cwd, self.host_home_ref()).to_string());
        } else {
            facts.push(reported_model(agent).map(str::to_owned).unwrap_or_else(|| olo_kit::tr!("entry model {}", agent.model.as_deref().unwrap_or(olo_kit::words::tr("default")))));
            facts.push(match agent.shown_effort() {
                Some(e) => olo_kit::tr!("{} effort", e.as_str()),
                None => olo_kit::words::tr("default effort").to_owned(),
            });
            facts.push(match agent.lineage.conversation_id.as_deref() {
                Some(id) => olo_kit::tr!("session {}", id.get(..8).unwrap_or(id)),
                None => olo_kit::words::tr("new session").to_owned(),
            });
            facts.push(olo_kit::tr!("{}% ctx", format!("{:.0}", agent.usage.context_pct)));
        }
        if agent.start_waits.is_none() && agent.has_pty && agent.state.is_live() {
            facts.push(olo_kit::tr!("{}% CPU", format!("{:.0}", agent.resources.cpu_pct)));
        }
        facts.extend(agent.owner_label.iter().cloned());
        facts
    }

    fn terminal_button(&self, agent: &AgentView, cx: &Cx<Self>) -> Option<Element> {
        if !settings(agent) {
            return None;
        }
        let lock = self.term_lock.borrow();
        let (locked, action, state) = match &*lock {
            Lock::Locked(say) => (true, olo_kit::tr!("Unlock Terminal…"), say.notice.as_str()),
            Lock::Unlocked(_) => (false, olo_kit::tr!("Lock Terminal"), olo_kit::tr!("Terminal Unlocked")),
            _ => return None,
        };
        // Always let the person revoke an unlock this window remembers.
        let reason = if !locked {
            None
        } else if agent.start_waits.is_some() || matches!(agent.state, AgentState::Starting) {
            Some(olo_kit::tr!("Starting the agent…").to_owned())
        } else if !agent.state.is_live() {
            Some(olo_kit::tr!("{} isn't running. Start it to see its terminal.", agent.handle))
        } else if self.conn.is_none() || !agent.has_pty || agent.pty_id.as_deref().is_none_or(|id| !self.term_sync.attached_to(id)) {
            Some(olo_kit::tr!("Not connected").to_owned())
        } else {
            None
        };
        let button = lock_button(format!("terminal-lock-{}", agent.agent_id), locked);
        Some(match reason {
            Some(why) => {
                // Disabled controls get no hover events. Let the space
                // around the button explain why it cannot be pressed.
                let disabled = button.enabled(false).agent_value("Button", action, why.clone());
                olo_kit::tip::on(div().flex_shrink_0().child(disabled).into_element(), format!("terminal-unavailable-{}", agent.agent_id), why)
            }
            None => button.agent_value("Button", action, state.to_owned()).tip(action).on_click(cx.msg(Msg::ToggleTerminalLock)).into_element(),
        })
    }

    fn heading(&self, agent: &AgentView, room: f32, compact: bool, cx: &mut Cx<Self>) -> Element {
        let mut row = div().flex().flex_row().items_center().gap(px(m::TIGHT)).flex_1().min_w_0();
        if self.back_in_page() {
            row = row.child(ArrowButton::back("Show Agents").on_click(cx.msg(Msg::ShowSidebar)));
        }
        let program = program_badge(agent);
        let state = activity(agent);
        let p = theme::palette();
        let mut word = StringView::new(state.clone()).cut_words(true).height(HEAD_ROW);
        use crate::sidebar_filter::{AttentionSeverity, agent_attention_severity};
        let severity = if agent.account_hold.is_some() { AttentionSeverity::Error } else { agent_attention_severity(agent) };
        word = match severity {
            AttentionSeverity::Error => word.color(style::c(olo_theme::readable(p.failure, p.panel_background, 4.5))),
            AttentionSeverity::Warning => word.color(warning_ink_on(p.panel_background, &p)),
            AttentionSeverity::None => word,
        };
        let reopen = self.quick_reopen(cx);
        let lock = self.terminal_button(agent, cx);
        let mut left = room - button_width("Agent", true) - MENU_MARK_ROOM - m::SPACING;
        if reopen.is_some() {
            left -= button_width("Answer…", true) + m::TIGHT;
        }
        if lock.is_some() {
            left -= LOCK_BUTTON_WIDTH + m::TIGHT;
        }
        let mut below = Vec::new();
        let mut beside = Vec::new();
        let state_w = label_width(&state, style::PLAIN_SIZE, FontWeight::NORMAL);
        for warning in warnings(agent, matches!(self.terminal.read(cx).lock(), Lock::Unlocked(_))) {
            let w = caution_width(warning) + m::TIGHT;
            if left >= w + 48.0 + state_w + m::TIGHT {
                beside.push(warning);
                left -= w;
            } else {
                below.push(warning);
            }
        }
        let name_w = label_width(&agent.handle, style::PLAIN_SIZE, FontWeight::BOLD);
        let show_settings = settings(agent);
        // Leave room for the approval state and lock before fitting the provider
        // and a long name. The lock button also shows the state on narrow tiles.
        let mut labels = Vec::new();
        if show_settings {
            let summary = settings_summary(agent);
            let locked = lock.is_some() && matches!(*self.term_lock.borrow(), Lock::Locked(_));
            for text in [(!summary.is_empty()).then_some(summary), locked.then(|| olo_kit::tr!("Terminal locked").to_owned())].into_iter().flatten() {
                let used = label_width(&text, style::SMALL_SIZE, FontWeight::NORMAL) + m::TIGHT;
                if used + state_w + m::TIGHT + name_w.min(48.) <= left {
                    left -= used;
                    labels.push(text);
                }
            }
        }
        let prog_w = label_width(program, style::SMALL_SIZE, FontWeight::NORMAL) + m::TIGHT;
        let show_program = name_w + prog_w + state_w + m::TIGHT <= left;
        if show_program {
            left -= prog_w;
        }
        let name_w = name_w.min((left - state_w - m::TIGHT).max(48.0));
        row = row
            .child(status_mark_el(agent_state_mark(agent), theme::palette().panel_background))
            .child(div().w(px(name_w)).flex_shrink_0().child(StringView::new(agent.handle.clone()).bold(true).cut(true).height(HEAD_ROW)));
        if show_program {
            row = row.child(StringView::new(program).small(true).beside(style::PLAIN_SIZE).dim(true).height(HEAD_ROW));
        }
        let available = (left - name_w - m::TIGHT).max(0.0);
        // Keep the whole deadline when the sidebar gives way to the selected agent.
        if state_w > available && matches!(agent.state, AgentState::QuotaExhausted { reset_at: Some(_), .. }) {
            word = word.wrap(true);
        }
        row = row.child(div().w(px(state_w.min(available))).child(word)).children(beside.into_iter().map(caution_state));
        let typing = compact.then(|| people::typing_here(self.people.typing(&agent.tree_id, &agent.handle))).flatten();
        let here = self.people.on_agent(&agent.tree_id, &agent.handle);
        let mut spare = left - name_w - state_w - m::TIGHT;
        if let Some(said) = typing {
            let w = label_width(&said, style::SMALL_SIZE, FontWeight::NORMAL) + m::TIGHT;
            if w <= spare {
                row = row.child(StringView::new(said).small(true).beside(style::PLAIN_SIZE).dim(true).height(HEAD_ROW));
                spare -= w;
            }
        }
        let head = olo_kit::person::MARK_HEAD;
        if !here.is_empty() && spare >= head + m::TIGHT {
            row = row.child(people_marks(here.to_vec(), head, style::Align::Right, None));
            spare -= head + m::TIGHT;
        }
        let mut menus = div().flex().flex_row().items_center().gap(px(m::TIGHT)).flex_shrink_0();
        if show_settings {
            if agent.start_waits.is_none() && agent.has_pty && agent.state.is_live() && agent.resources.cpu_pct > 0. {
                let cpu = olo_kit::tr!("{}% CPU", format!("{:.0}", agent.resources.cpu_pct));
                if label_width(&cpu, style::SMALL_SIZE, FontWeight::NORMAL) + m::SECTION <= spare {
                    menus = menus.child(div().pr(px(m::SECTION - m::TIGHT)).child(StringView::new(cpu).small(true).dim(true).beside(style::PLAIN_SIZE).height(HEAD_ROW)));
                }
            }
            for text in labels {
                menus = menus.child(StringView::new(text).small(true).dim(true).beside(style::PLAIN_SIZE).height(HEAD_ROW));
            }
        }
        menus = menus.children(reopen).children(lock).child(menu_button("Agent", "agent-actions", self.agent_menu(), cx));
        // Show Agents is taller than the small buttons. Let it set the row height when present.
        let title = div().flex().flex_row().items_center().gap(px(m::SPACING)).w_full().child(row).child(menus);
        div().flex().flex_col().gap(px(m::TIGHT)).w_full().child(title).children(below.into_iter().map(caution_state)).into_element()
    }

    pub(super) fn agent_head(&self, agent: &AgentView, width: f32, compact: bool, cx: &mut Cx<Self>) -> Element {
        let under_name = 8.0 + m::TIGHT + if self.back_in_page() { m::CONTROL_HEIGHT + m::TIGHT } else { 0.0 };
        // When the tab panel folds away, only the workspace padding remains.
        let inset = m::WINDOW_INSET - m::SPACING;
        let room = width - under_name - inset;
        let head = div().flex().flex_col().gap(px(m::TIGHT)).w_full().pr(px(inset)).child(self.heading(agent, room, compact, cx));
        if compact {
            return head.into_element();
        }
        let mut under = div().flex().flex_col().w_full().gap(px(m::TIGHT)).pl(px(under_name));

        let sources = startup(agent);
        if !sources.is_empty() {
            let key = self.agent_key(&agent.tree_id, &agent.handle);
            let open = self.startup_shown.as_ref() == Some(&key);
            under = under.child(PaneSwitch::new("Startup settings", open).on_toggle(cx.msg_with(move |on: &bool| Msg::StartupShown(on.then(|| key.clone())))));
            if open {
                under = under.child(StringView::new(sources.join(" ")).small(true).dim(true).lines(3));
            }
        }
        if let Some(said) = agent.keep_going_rested.filter(|_| agent.keep_going && agent.cli != CliKind::Command) {
            under = under.child(StringView::new(advanced::rested_said(&agent.handle, said)).small(true).cut_words(true).height(m::LABEL_ROW));
        }
        if sources.is_empty() && agent.keep_going_rested.is_none() {
            return head.into_element();
        }
        head.child(under).into_element()
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Details {
    name: String,
    refusal: Option<Refusal>,
    facts: Vec<(&'static str, String)>,
    warnings: Vec<&'static str>,
    startup: Vec<String>,
}

impl ArmadaApp {
    fn details(&self, agent: &AgentView) -> Details {
        let mut facts = Vec::new();
        if agent.cli != CliKind::Command {
            facts.push(match reported_model(agent) {
                Some(model) => (olo_kit::words::tr("Model"), model.to_owned()),
                None => (olo_kit::words::tr("Entry model"), agent.model.clone().unwrap_or_else(|| olo_kit::words::tr("Default").to_owned())),
            });
            facts.push((olo_kit::words::tr("Effort"), agent.shown_effort().map_or_else(|| olo_kit::words::tr("Default").to_owned(), |e| e.as_str().to_owned())));
            facts.push((olo_kit::words::tr("Session"), agent.lineage.conversation_id.clone().unwrap_or_else(|| olo_kit::words::tr("New Session").to_owned())));
            facts.push((olo_kit::words::tr("Context"), format!("{:.0}%", agent.usage.context_pct)));
        }
        if let Some(wait) = &agent.start_waits {
            facts.push((olo_kit::words::tr("Waiting"), wait.why.clone()));
        } else if agent.has_pty && agent.state.is_live() {
            facts.push((olo_kit::words::tr("CPU"), format!("{:.0}%", agent.resources.cpu_pct)));
        }
        if let Some(owner) = &agent.owner_label {
            facts.push((olo_kit::words::tr("Owner"), owner.clone()));
        }
        facts.push((olo_kit::words::tr("Folder"), agent.cwd.clone()));
        let viewers = self.people.on_agent(&agent.tree_id, &agent.handle);
        if !viewers.is_empty() {
            facts.push((olo_kit::words::tr("Viewing"), viewers.iter().map(|p| p.name.as_ref()).collect::<Vec<&str>>().join(", ")));
        }
        if let Some(typing) = people::typing_here(self.people.typing(&agent.tree_id, &agent.handle)) {
            facts.push((olo_kit::words::tr("Typing"), typing));
        }
        if let Some(hold) = &agent.account_hold {
            facts.push((olo_kit::words::tr("Problem"), account_hold_line(hold)));
        }
        Details {
            name: format!("{} · {} · {}", agent.handle, program_badge(agent), activity(agent)),
            refusal: self.refusal(agent),
            facts,
            warnings: warnings(agent, matches!(*self.term_lock.borrow(), Lock::Unlocked(_))),
            startup: startup(agent),
        }
    }

    pub(super) fn open_details(&mut self) {
        let Some(agent) = self.current_agent() else { return };
        if olo_kit::raise(self.details_window.as_ref().map(|(window, _)| window)) {
            return;
        }
        let data = self.details(&agent);
        let first = data.clone();
        let options = WindowOptions::new(olo_kit::tr!("Agent Details"), 520.0, 1.0).dialog().child();
        self.details_window = Some((open_window(options, move |_| first), data));
    }

    pub(super) fn refresh_details(&mut self) {
        let Some((window, last)) = self.details_window.take() else { return };
        if !window.is_open() {
            return;
        }
        let Some(agent) = self.current_agent().filter(|_| !self.is_disconnected()) else {
            window.close();
            return;
        };
        let data = self.details(&agent);
        if data != last {
            let _ = window.messenger().send(Some(data.clone()));
        }
        self.details_window = Some((window, data));
    }
}

impl View for Details {
    type Message = Option<Self>;

    fn message(&mut self, newer: Option<Self>, cx: &mut Cx<Self>) {
        if let Some(details) = newer {
            *self = details;
            cx.invalidate();
        } else {
            cx.close_window();
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let close = cx.msg::<olo_kit::KeyDownEvent>(None);
        let width = self.facts.iter().map(|(label, _)| label_width(label, style::PLAIN_SIZE, FontWeight::NORMAL)).fold(0.0, f32::max);
        let rows = self.facts.iter().map(|(label, value)| {
            div()
                .flex()
                .flex_row()
                .w_full()
                .gap(px(m::SPACING))
                .child(div().flex().flex_row().justify_end().w(px(width)).flex_shrink_0().child(StringView::new(SharedString::from(*label)).dim(true).line(style::PLAIN_SIZE * style::LINE_HEIGHT)))
                .child(div().flex_1().min_w_0().child(StringView::new(value.clone()).wrap(true)))
                .into_element()
        });
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .on_window_key_down(move |event: &olo_kit::KeyDownEvent, wcx: &mut olo_kit::WindowCx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    wcx.stop_propagation();
                    close(event, wcx);
                }
            })
            .child(StringView::new(self.name.clone()).bold(true).wrap(true))
            .children(self.warnings.iter().copied().map(caution_state))
            .child(div().flex().flex_col().gap(px(m::TIGHT)).w_full().children(rows));
        if let Some(refusal) = &self.refusal {
            body = body.child(refusal.clone().card());
        }
        if !self.startup.is_empty() {
            body = body.child(StringView::new("Startup settings").bold(true).height(m::LABEL_ROW)).children(self.startup.iter().map(|s| StringView::new(s.clone()).wrap(true).into_element()));
        }
        body.child(button_row().child(Button::new("Close").default(true).on_click(cx.msg(None)))).into_element()
    }
}

/// A question belongs to one agent in one run on one connection.
/// A host may reconnect or reuse a handle while the question is open.
#[derive(Clone)]
pub(super) struct Run {
    conn: std::sync::Weak<ArmadaConn>,
    pub(super) tree: String,
    id: String,
    pub(super) handle: String,
    pty: Option<String>,
}

impl Run {
    pub(super) fn new(app: &ArmadaApp, a: &AgentView) -> Option<Self> {
        Some(Self {
            conn: Arc::downgrade(app.conn.as_ref()?),
            tree: a.tree_id.clone(),
            id: a.agent_id.clone(),
            handle: a.handle.clone(),
            pty: a.pty_id.clone(),
        })
    }

    pub(super) fn matches(&self, app: &ArmadaApp, a: &AgentView) -> bool {
        app.conn.as_ref().is_some_and(|conn| self.conn.ptr_eq(&Arc::downgrade(conn)))
            && app.active_tree.as_ref() == Some(&self.tree)
            && a.agent_id == self.id
            && a.tree_id == self.tree
            && a.handle == self.handle
            && a.pty_id == self.pty
    }
}

#[derive(PartialEq)]
pub(super) enum Change {
    Permissions(bool),
    Unlock { tab: MainTab, attachment: u64, live: bool },
    Lead(Option<String>),
}

pub(super) struct Question {
    run: Run,
    change: Change,
}

pub(super) struct Asking {
    pub(super) question: Arc<Question>,
    pub(super) alert: Option<olo_kit::LocalWindow<olo_kit::widgets::Alert>>,
}

impl ArmadaApp {
    fn proposed(&self, a: &AgentView) -> Option<Change> {
        if a.cli == CliKind::Command {
            None
        } else if a.lineage.read_only_fork {
            Some(Change::Lead(self.project_lead().map(|lead| lead.handle.clone())))
        } else {
            Some(Change::Permissions(!a.full_permissions))
        }
    }

    fn drop_question(&mut self, cx: &mut Cx<Self>) {
        if let Some(alert) = self.asking.take().and_then(|asking| asking.alert)
            && alert.is_open(cx)
        {
            alert.close(cx);
        }
    }

    fn unlock_change(&self, agent: &AgentView) -> Change {
        Change::Unlock { tab: self.tab, attachment: self.term_sync.attachment(), live: agent.has_pty && agent.state.is_live() }
    }

    fn still_asking(&self, question: &Question, agent: &AgentView) -> bool {
        question.run.matches(self, agent)
            && match question.change {
                Change::Unlock { .. } => settings(agent) && matches!(*self.term_lock.borrow(), Lock::Locked(_)) && question.change == self.unlock_change(agent),
                _ => self.proposed(agent).as_ref() == Some(&question.change),
            }
    }

    pub(super) fn ask_unlock(&mut self, cx: &mut Cx<Self>) {
        let Some(agent) = self.current_agent_ref().filter(|a| settings(a)) else { return };
        let Some(run) = Run::new(self, agent) else { return };
        if self.asking.is_some() {
            return;
        }
        let lock = self.term_lock.borrow();
        let Lock::Locked(say) = &*lock else { return };
        let question = Arc::new(Question { run, change: self.unlock_change(agent) });
        let which = question.clone();
        let answer = cx.msg_with(move |choice: &Option<usize>| Msg::ChangeAnswered(which.clone(), *choice == Some(0)));
        if let Some(alert) = say.confirm(cx, answer) {
            self.asking = Some(Asking { question, alert: Some(alert) });
        }
    }

    pub(super) fn check_question(&mut self, cx: &mut Cx<Self>) {
        if let Some(open) = &self.asking
            && ((matches!(open.question.change, Change::Lead(_)) && self.tab != MainTab::Agent) || !self.current_agent().is_some_and(|a| self.still_asking(&open.question, &a)))
        {
            self.drop_question(cx);
        }
    }

    pub(super) fn ask_change(&mut self, fork: bool, cx: &mut Cx<Self>) {
        let Some(a) = self.current_agent() else { return };
        let (Some(run), Some(change)) = (Run::new(self, &a), self.proposed(&a)) else { return };
        if fork != matches!(change, Change::Lead(_)) {
            return;
        }
        // The Project and Agent menus work from every tab. The fork
        // question needs the Agent tab because it appears in the page.
        if fork && self.tab != MainTab::Agent {
            self.message(Msg::SelectTab(0), cx);
        }
        self.drop_question(cx);
        let question = Arc::new(Question { run, change });
        let alert = if let Change::Permissions(enable) = question.change {
            let (ask, yes) = if enable {
                (olo_kit::tr!("Turn on Full Permissions for {}?", a.handle), "Turn On")
            } else {
                (olo_kit::tr!("Turn off Full Permissions for {}?", a.handle), "Turn Off")
            };
            let effect = olo_kit::words::tr("Full Permissions lets the program skip its own approval prompts. It does not grant sudo or change Auto Approve.");
            let when = if a.has_pty && a.state.is_live() {
                olo_kit::words::tr("The agent restarts when idle to apply this change.")
            } else {
                olo_kit::words::tr("This change applies the next time the agent starts.")
            };
            let to = cx.messenger();
            let which = question.clone();
            olo_kit::widgets::open_alert(cx, "Full Permissions", "warning", &format!("{ask}\n\n{effect}\n\n{when}"), &[yes, "Cancel"], move |choice, _| {
                to.send(Msg::ChangeAnswered(which.clone(), *choice == Some(0)));
            })
        } else {
            None
        };
        if fork || alert.is_some() {
            self.asking = Some(Asking { question, alert });
        }
        cx.invalidate();
    }

    pub(super) fn answer_change(&mut self, which: Arc<Question>, yes: bool, cx: &mut Cx<Self>) {
        if !self.asking.as_ref().is_some_and(|q| Arc::ptr_eq(&q.question, &which)) {
            return;
        }
        self.drop_question(cx);
        cx.invalidate();
        let Some(a) = self.current_agent().filter(|a| yes && self.still_asking(&which, a)) else { return };
        match which.change {
            Change::Unlock { .. } => self.terminal.update(cx, |t, cx| t.unlock(cx)),
            Change::Lead(_) => self.run_daemon_action(Request::TreeAdopt { tree_id: a.tree_id, new_owner_handle: a.handle, from_fork: true }, olo_kit::words::tr("This fork is the project’s lead now."), cx),
            Change::Permissions(enable) => self.run_daemon_action(Request::AgentSetAssist {
                tree_id: a.tree_id,
                handle: a.handle,
                auto_approve: None,
                keep_going: None,
                full_permissions: Some(enable),
                keep_going_message: None,
                account_mcp: None,
            }, olo_kit::words::tr("Full Permissions updated."), cx),
        }
    }

    pub(super) fn fork_question(&self) -> Option<&Arc<Question>> {
        self.asking.as_ref().map(|a| &a.question).filter(|q| matches!(q.change, Change::Lead(_)))
    }
}

pub(super) fn settings(a: &AgentView) -> bool {
    a.cli != CliKind::Command && !a.lineage.read_only_fork
}

fn settings_summary(a: &AgentView) -> String {
    let mut on = Vec::new();
    if a.cli.auto_approve_answers() {
        on.push(if a.auto_approve { olo_kit::tr!("Auto Approve on") } else { olo_kit::tr!("Auto Approve off") });
    }
    if a.keep_going {
        on.push(if a.keep_going_rested.is_some() { olo_kit::words::tr("Keep It Going paused") } else { olo_kit::words::tr("Keep It Going") });
    }
    on.join(" · ")
}

pub(super) fn settings_menu(mut menu: Menu, agent: Option<&AgentView>) -> Menu {
    let available = agent.is_some_and(settings);
    let supported = agent.is_some_and(|a| a.cli.auto_approve_answers());
    menu = menu.item("Auto Approve", "agent.auto_approve").checked(agent.is_some_and(|a| a.auto_approve)).enabled(available && supported);
    if available && !supported {
        menu = menu.note(olo_kit::words::tr("Auto Approve answers only a box its harness’s own hook reports, and Pi has no such hook."));
    }
    menu.item("Keep It Going", "agent.keep_going")
        .checked(agent.is_some_and(|a| a.keep_going))
        .enabled(available)
        .separator()
        .item("Full Permissions…", "agent.full_permissions")
        .checked(agent.is_some_and(|a| a.full_permissions))
        .enabled(available)
        .separator()
        .item("Advanced…", "agent.advanced")
        .enabled(available)
}

impl ArmadaApp {
    pub(super) fn actions_menu(&self, menu: Menu, agent: Option<&AgentView>, compact: bool) -> Menu {
        // Menus can open from inside the terminal, while the terminal is borrowed.
        let menu = match &*self.term_lock.borrow() {
            lock @ (Lock::Locked(_) | Lock::Unlocked(_)) => lock.menu_item(menu, "agent.toggle_lock"),
            _ => menu.item("Unlock Terminal…", "agent.toggle_lock").enabled(false),
        };
        let mut menu = self.elevation_menu(menu, agent).separator();
        // Stop can also withdraw a start that is waiting for Codex.
        let running = agent.is_some_and(|a| (a.has_pty || a.start_waits.is_some()) && a.state.is_live());
        if compact && !running {
            menu = menu.item("Start", "agent.start");
        }
        menu.item("Stop", "agent.stop").enabled(running)
    }
}

fn menu_button(label: &'static str, id: &'static str, menu: Menu, cx: &mut Cx<ArmadaApp>) -> Element {
    let view = cx.view_ref();
    Button::new(label).id(id).menu().small().beside(style::PLAIN_SIZE).on_click(move |_: &olo_kit::ClickEvent, wcx| {
        let bounds = wcx.listener_bounds();
        olo_kit::menu::popup(wcx, menu.clone(), bounds, olo_kit::Corner::BottomLeft, move |command, wcx| view.send(wcx, Msg::RunCommand(command.to_owned())));
    }).into_element()
}

impl ArmadaApp {
    pub(super) fn fork_banner(&self, a: &AgentView, room: f32, cx: &mut Cx<Self>) -> Element {
        let room = room - 2.0 * m::CARD_INSET - 2.0;
        let lead = self.project_lead().map(|owner| owner.handle.as_str());
        let mark = olo_kit::words::tr("Read-only fork");
        let mut text = div().flex().flex_col().gap(px(m::TIGHT)).flex_1().min_w_0();
        let mut line = div().flex().flex_row().items_center().gap(px(m::TIGHT));
        let mut required = button_width("Make It the Lead", true) + m::SPACING;
        let action = if let Some(q) = self.fork_question() {
            let prompt = match lead {
                Some(was) => olo_kit::tr!("Make {} the lead instead of {}?", a.handle, was),
                None => olo_kit::tr!("Make {} the lead?", a.handle),
            };
            text = text.child(StringView::new(prompt).wrap(true));
            required += button_width("Cancel", true) + m::SPACING + 2.0 * olo_kit::widgets::DEFAULT_RING;
            let yes = Button::new("Make It the Lead").small().on_click(cx.msg(Msg::ChangeAnswered(q.clone(), true)));
            let cancel = Button::new("Cancel").small().beside(style::PLAIN_SIZE);
            confirmation(cx, yes.beside(style::PLAIN_SIZE), cancel, Msg::ChangeAnswered(q.clone(), false))
                .gap(px(m::SPACING))
        } else {
            let mut left = room - required - 2.0 * m::SPACING - caution_width(mark);
            line = line.child(caution_state(mark));
            if let Some(to) = lead {
                let sentence = olo_kit::tr!("Changes and replies go to {}", to);
                let w = label_width(&sentence, style::SMALL_SIZE, FontWeight::NORMAL) + m::TIGHT;
                let destination = if w <= left {
                    left -= w;
                    sentence
                } else {
                    left = 0.0;
                    format!("→ {to}")
                };
                line = line.child(StringView::new(destination).dim(true).small(true).beside(style::PLAIN_SIZE).height(HEAD_ROW));
            }
            if let Some(id) = a.lineage.fork_of_session_id.as_deref() {
                let session = olo_kit::tr!("session {}", id);
                if label_width(&session, style::SMALL_SIZE, FontWeight::NORMAL) + m::TIGHT <= left {
                    line = line.child(StringView::new(session).dim(true).small(true).beside(style::PLAIN_SIZE).height(HEAD_ROW));
                }
            }
            text = text.child(line);
            Button::new("Make It the Lead").small().beside(style::PLAIN_SIZE).on_click(cx.msg(Msg::AdoptFork)).into_element()
        };
        let mut banner = div().flex().gap(px(m::SPACING)).w_full().flex_shrink_0();
        let narrow = room < required + caution_width(mark) + m::SPACING + 64.0;
        let action = if narrow {
            banner = banner.flex_col();
            div().flex().flex_row().w_full().justify_end().child(action).into_element()
        } else {
            banner = banner.flex_row().items_center().justify_between();
            action
        };
        olo_card_compact("fork-alert-card", Some(WARNING_AMBER), None, banner.child(text).child(action))
    }

    pub(super) fn access_banner(&self, until: i64, now: i64, room: f32, cx: &mut Cx<Self>) -> Element {
        let room = room - 2.0 * m::CARD_INSET - 2.0;
        let mark = olo_kit::words::tr("Passwordless sudo");
        let mut line = div().flex().flex_row().items_center().gap(px(m::TIGHT)).child(caution_state(mark));
        let left = elevation::banner(until, now);
        let time = olo_kit::tr!("ends {}", olo_kit::when::time(until, olo_kit::when::twenty_four_hour()));
        let required = access_line_width(mark, &left);
        let said = if required + label_width(&time, style::SMALL_SIZE, FontWeight::NORMAL) + m::SPACING * 2.0 <= room { format!("{left} · {time}") } else { left };
        line = line.child(StringView::new(said).small(true).dim(true).beside(style::PLAIN_SIZE).height(HEAD_ROW));
        let end = Button::new("End Elevation").id("end-elevation-now").small().beside(style::PLAIN_SIZE).on_click(cx.msg(Msg::ElevationEnd));
        let banner = div().flex().gap(px(m::TIGHT)).w_full().flex_shrink_0();
        let banner = if required <= room {
            banner.flex_row().items_center().justify_between().child(line).child(end)
        } else {
            banner.flex_col().child(line).child(div().flex().flex_row().w_full().justify_end().child(end))
        };
        olo_card_compact("agent-elevation", Some(WARNING_AMBER), None, banner)
    }
}

fn access_line_width(mark: &str, left: &str) -> f32 {
    caution_width(mark) + label_width(left, style::SMALL_SIZE, FontWeight::NORMAL) + 2.0 * m::TIGHT + button_width("End Elevation", true)
}

fn refusal_label(refused: &olo_armada_proto::AutoModeRefused) -> String {
    olo_kit::tr!("Refusals ({})…", refused.count)
}

pub(super) fn refusals(refused: &olo_armada_proto::AutoModeRefused, cx: &Cx<ArmadaApp>) -> Element {
    Button::new(refusal_label(refused)).id("agent-refusals").small().beside(style::PLAIN_SIZE).on_click(cx.msg(Msg::ShowRefusal)).into_element()
}

impl ArmadaApp {
    pub(super) fn short_head(&self, agent: &AgentView, page: f32, now: i64, cx: &mut Cx<Self>) -> Element {
        let mut row = div().flex().flex_row().w_full().items_center().gap(px(m::TIGHT));
        let reopen = self.quick_reopen(cx);
        let lock = self.terminal_button(agent, cx);
        let mut room = page - button_width("Agent", true) - MENU_MARK_ROOM - m::SPACING;
        if reopen.is_some() {
            room -= button_width("Answer…", true) + m::TIGHT;
        }
        if lock.is_some() {
            room -= LOCK_BUTTON_WIDTH + m::TIGHT;
        }
        if self.back_in_page() {
            row = row.child(ArrowButton::back("Show Agents").on_click(cx.msg(Msg::ShowSidebar)));
            room -= m::CONTROL_HEIGHT + m::TIGHT;
        }
        let name = label_width(&agent.handle, style::PLAIN_SIZE, FontWeight::BOLD).min((room * 0.15).max(48.0));
        room -= name + m::TIGHT;
        row = row.child(div().w(px(name)).flex_shrink_0().child(StringView::new(agent.handle.clone()).bold(true).cut(true).height(HEAD_ROW)));
        if let Some(history) = &agent.refused {
            room -= olo_kit::widgets::button_width_of(refusal_label(history), true) + m::TIGHT;
            row = row.child(refusals(history, cx));
        }
        let active = elevation::active(agent, now);
        let keep = active.map_or(0.0, |a| 2.0 * m::CARD_INSET + 2.0 + access_line_width(olo_kit::tr!("Passwordless sudo"), &elevation::banner(a.until_epoch_secs, now)));
        let mut below = Vec::new();
        for label in warnings(agent, matches!(*self.term_lock.borrow(), Lock::Unlocked(_))) {
            let cost = caution_width(label) + m::TIGHT;
            if room >= cost + keep {
                room -= cost;
                row = row.child(caution_state(label));
            } else {
                below.push(caution_state(label));
            }
        }
        let mut space = div().flex_1().min_w_0();
        if let Some(active) = active {
            space = space.child(self.access_banner(active.until_epoch_secs, now, room, cx));
        } else if agent.lineage.read_only_fork {
            space = space.child(self.fork_banner(agent, room, cx));
        }
        let row = row.child(space).children(reopen).children(lock).child(menu_button("Agent", "agent-actions", self.agent_menu(), cx));
        if below.is_empty() {
            return row.into_element();
        }
        let warnings = div().flex().flex_row().flex_wrap().gap(px(m::TIGHT)).children(below);
        div().flex().flex_col().w_full().gap(px(m::TIGHT)).child(row).child(warnings).into_element()
    }
}
