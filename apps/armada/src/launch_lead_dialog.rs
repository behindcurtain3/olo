//! Native BeOS dialog for launching a project's Lead Agent on a host with any of the
//! 4 first-class harnesses (`claude`, `codex`, `agy`, `pi`), full-permissions
//! skip-all-prompts mode, Rex-style Auto Approve, Keep It Going, and optional sudo.

use olo_armada_proto::programs::{Action, Settings, Target};
use std::sync::Arc;

use olo_armada_proto::{AgentManifest, AgentView, CliKind, Effort, Request, ResponseData, TreeSummary};
use olo_kit::{
    Child, Cx, Element, IntoElement as _, ParentElement as _, SharedString, Styled as _, View, WindowHandle, WindowOptions, div, metrics as m, open_window, px, style, theme,
    widgets::{BBox, Button, CheckBox, MenuField, StringView, TextControl, TextField, TextFieldEvent, button_row, divider_for, inline_error},
};

use crate::remote_folder_dialog::RemoteFolderDialog;
use crate::transport::ArmadaConn;
use olo_kit::widgets::WARNING_AMBER;

pub type OnLeadLaunched = Arc<dyn Fn(AgentView) + Send + Sync>;

const HARNESSES: [(CliKind, &str); 4] = [(CliKind::Claude, "Claude Code (claude)"), (CliKind::Codex, "Codex (codex)"), (CliKind::Antigravity, "Antigravity (agy)"), (CliKind::Pi, "Pi (pi)")];

pub(crate) fn effort_label(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "Low",
        Effort::Medium => "Medium",
        Effort::High => "High",
        Effort::XHigh => "XHigh",
        Effort::Persistent => "Persistent",
        Effort::Max => "Max",
        Effort::Ultra => "Ultra",
    }
}

/// A harness's models to choose from: its own default (whatever the CLI on the host is set
/// to: the app doesn't claim to know which), the ids it is known to take, and a field for
/// any other.
pub(crate) fn model_presets(cli: CliKind) -> &'static [(&'static str, Option<&'static str>)] {
    match cli {
        CliKind::Claude => &[
            ("The CLI’s default", None),
            ("claude-fable-5-2", Some("claude-fable-5-2")),
            ("claude-opus-5-5", Some("claude-opus-5-5")),
            ("claude-sonnet-5-5", Some("claude-sonnet-5-5")),
            ("claude-haiku-5-5", Some("claude-haiku-5-5")),
            ("Other…", Some("")),
        ],
        CliKind::Codex => {
            &[("The CLI’s default", None), ("gpt-6.3-astra", Some("gpt-6.3-astra")), ("gpt-6.2-sol", Some("gpt-6.2-sol")), ("gpt-6.2-astra", Some("gpt-6.2-astra")), ("Other…", Some(""))]
        }
        CliKind::Antigravity | CliKind::Pi => &[("The CLI’s default", None), ("Other…", Some(""))],
        CliKind::Command => &[("The CLI’s default", None)],
    }
}

pub struct LaunchLeadDialog {
    conn: Arc<ArmadaConn>,
    host_label: crate::HostName,
    /// The project it is launched in (its id, its name): the one the window shows. (Every
    /// agent is in a project, made first: ARMADA-HOST-12.)
    tree_id: String,
    project: String,
    handle: Child<TextField>,
    cwd: Child<TextField>,
    home: String,
    wire: u32,
    model: Child<TextField>,
    cli_idx: usize,
    effort: Effort,
    model_idx: usize,
    full_permissions: bool,
    auto_approve: bool,
    keep_going: bool,
    busy: bool,
    error: Option<String>,
    on_launched: OnLeadLaunched,
    targets: Vec<Target>,
    defaults: Option<Settings>,
    loading: bool,
    defaults_turn: u64,
    args: Child<TextField>,
}

#[derive(Clone)]
pub enum LaunchLeadMsg {
    SelectCli(usize),
    Defaults(u64, Result<Box<Settings>, String>),
    SelectEffort(usize),
    SelectModelPreset(usize),
    ToggleFullPermissions(bool),
    ToggleAutoApprove(bool),
    ToggleKeepGoing(bool),
    ChooseCwd,
    CwdChosen(String),
    Launch,
    Launched(Result<Box<AgentView>, String>),
    Changed,
    Cancel,
}

impl LaunchLeadDialog {
    /// Open the dialog in the chosen project, with `cli` selected if given.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        targets: Vec<Target>,
        conn: Arc<ArmadaConn>,
        host_label: crate::HostName,
        project: TreeSummary,
        home: String,
        wire: u32,
        cli: Option<CliKind>,
        on_launched: OnLeadLaunched,
    ) -> WindowHandle<Self> {
        // (Fixed: it follows what it shows down as well as up, a model of the person's own
        // being one more row.)
        let opts = WindowOptions { fixed: true, ..WindowOptions::new("Launch Lead Agent", 560.0, 320.0).dialog().child() };
        open_window(opts, move |cx| {
            let mut dialog = Self::new(conn, host_label, project, home, wire, cli, on_launched, cx);
            dialog.targets = targets;
            dialog.load_defaults(cx);
            dialog
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn new(conn: Arc<ArmadaConn>, host_label: crate::HostName, project: TreeSummary, home: String, wire: u32, cli: Option<CliKind>, on_launched: OnLeadLaunched, cx: &mut Cx<Self>) -> Self {
        let handle = cx.new_view(|_| TextField::new().name("Lead Handle").hint("lead").with_text("lead"));
        let folder = if project.root_cwd.is_empty() { &home } else { &project.root_cwd };
        let cwd = cx.new_view(|_| TextField::new().name("Working Directory").hint("A folder on the host").with_text(crate::projects::shown_path(folder, &home).into_owned()).may_shorten());
        let model = cx.new_view(|_| TextField::new().name("Custom Model").hint("As its harness names it"));

        for f in [&handle, &cwd, &model] {
            cx.subscribe(f, |this, ev: &TextFieldEvent, cx| match ev {
                TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(LaunchLeadMsg::Changed, cx),
                TextFieldEvent::Entered => this.message(LaunchLeadMsg::Launch, cx),
            });
        }
        handle.focus(cx);

        Self {
            conn,
            host_label,
            project: crate::projects::name(&project).to_owned(),
            tree_id: project.tree_id,
            handle,
            cwd,
            home,
            wire,
            model,
            cli_idx: cli.and_then(|c| HARNESSES.iter().position(|(h, _)| *h == c)).unwrap_or(0),
            effort: Effort::Max,
            model_idx: 0,
            full_permissions: false,
            auto_approve: false,
            keep_going: false,
            busy: false,
            error: None,
            on_launched,
            targets: Vec::new(),
            defaults: None,
            loading: false,
            defaults_turn: 0,
            args: cx.new_view(|_| TextField::new().name("Extra arguments")),
        }
    }

    fn load_defaults(&mut self, cx: &mut Cx<Self>) {
        self.defaults = None;
        self.defaults_turn += 1;
        let turn = self.defaults_turn;
        self.loading = false;
        self.error = None;
        let cli = self.selected_cli();
        let Some(target) = self.targets.iter().find(|t| t.cli == cli).cloned() else { return };
        self.loading = true;
        let conn = self.conn.clone();
        cx.work(move || crate::program_dialog::send(&conn, target, Action::Defaults).map(|e| Box::new(e.settings)), move |r| LaunchLeadMsg::Defaults(turn, r));
    }

    fn selected_cli(&self) -> CliKind {
        HARNESSES.get(self.cli_idx).map(|(c, _)| *c).unwrap_or(CliKind::Claude)
    }

    fn is_custom_model(&self) -> bool {
        let presets = model_presets(self.selected_cli());
        presets.get(self.model_idx).is_some_and(|(_, v)| *v == Some(""))
    }

    fn resolved_model(&self, cx: &Cx<Self>) -> Option<String> {
        let presets = model_presets(self.selected_cli());
        match presets.get(self.model_idx).and_then(|(_, v)| *v) {
            Some("") => {
                let raw = self.model.read(cx).text().trim().to_owned();
                (!raw.is_empty()).then_some(raw)
            }
            Some(m) => Some(m.to_owned()),
            None => None,
        }
    }

    /// What the agent is started with: Full Permissions' flag (`full`), else its harness's auto
    /// mode (`olo_armada_core`'s `harness::auto_mode`), and what that mode does with what it
    /// flags, as each was seen to do (HACKING, "Every agent starts in its harness's auto mode").
    fn full_perm_flag_desc(cli: CliKind, full: bool) -> &'static str {
        match (cli, full) {
            (CliKind::Claude, true) => "Launches with --dangerously-skip-permissions.",
            (CliKind::Codex, true) => "Launches with --dangerously-bypass-approvals-and-sandbox.",
            (CliKind::Antigravity, true) => "Launches with --dangerously-skip-permissions.",
            (CliKind::Pi, true) => "Launches with --approve (trusts project tools without prompts).",
            (CliKind::Claude, false) => "Otherwise it starts in auto mode (--permission-mode auto): what Claude Code\u{2019}s check blocks is refused. The agent stops and asks, and your message naming the action is its permission.",
            (CliKind::Codex, false) => "Otherwise it starts in Codex\u{2019}s auto mode, with no sandbox: its commands and edits run unasked, as the host\u{2019}s account. Codex\u{2019}s reviewer, a second model at the same provider, is asked only about what Codex sends it, such as a forced rm. What it refuses isn\u{2019}t run and isn\u{2019}t put to you: the agent stops and asks, and your message saying to run it is its permission.",
            (CliKind::Antigravity, false) => "Otherwise it starts in auto mode (--mode auto): Antigravity runs edits and the commands it judges safe in a sandbox of its own. A command it doesn\u{2019}t clear, such as one outside that sandbox, waits for you as an approval.",
            (CliKind::Pi, false) => "Otherwise Pi asks as it always does: it has no auto mode.",
            (CliKind::Command, _) => "Runs command directly.",
        }
    }

    fn submit(&mut self, cx: &mut Cx<Self>) {
        if self.loading || self.busy || self.defaults.is_none() && self.targets.iter().any(|t| t.cli == self.selected_cli()) {
            return;
        }
        let tree_id = self.tree_id.clone();
        let handle = self.handle.read(cx).text().trim().to_owned();
        let cwd = self.cwd.read(cx).text().trim().to_owned();
        let model = self.resolved_model(cx);
        if handle.is_empty() || cwd.is_empty() {
            self.error = Some(olo_kit::words::tr("Lead Handle and Working Directory are required.").to_owned());
            cx.invalidate();
            return;
        }

        let cli = self.selected_cli();
        let effort = Effort::choices_at(cli, model.as_deref(), self.wire).contains(&self.effort).then_some(self.effort);
        let cwd = match cwd.as_str() {
            "~" if !self.home.is_empty() => self.home.clone(),
            path if path.starts_with("~/") && !self.home.is_empty() => format!("{}/{}", self.home.trim_end_matches('/'), &path[2..]),
            _ => cwd,
        };
        let mut manifest = AgentManifest::minimal(&tree_id, &handle, cli, &cwd);
        manifest.role = Some("lead".into());
        manifest.model = model;
        manifest.effort = effort;
        manifest.policy.full_permissions = self.full_permissions;
        if let Some(defaults) = &self.defaults {
            // The menus already show the host defaults. Choosing the program’s own
            // model must also clear an inherited one.
            let mut choices = defaults.clone();
            choices.model = None;
            choices.effort = None;
            choices.seed(&mut manifest);
            manifest.policy.program_choices = true;
            if !defaults.extra.is_empty() {
                match olo_armada_proto::programs::arguments(self.args.read(cx).text()) {
                    Ok(args) if olo_armada_proto::programs::extra_allowed(cli, &args) => manifest.flags = args,
                    Ok(_) => {
                        self.error = Some(olo_kit::words::tr("Remove unsupported arguments. Armada supplies the model, permissions and session.").into());
                        cx.invalidate();
                        return;
                    }
                    Err(e) => {
                        self.error = Some(e.into());
                        cx.invalidate();
                        return;
                    }
                }
            }
        }
        // (Both kept as set: with Full Permissions, Claude Code still asks of what it keeps.)
        // (Never for a harness Auto Approve answers nothing of, chosen after it was ticked: the
        // daemon would refuse the launch.)
        manifest.policy.auto_approve = self.auto_approve && manifest.cli.auto_approve_answers();
        manifest.policy.keep_going = self.keep_going;

        self.busy = true;
        self.error = None;
        cx.invalidate();

        let conn = self.conn.clone();
        {
            let messenger = cx.messenger();
            olo_kit::app_kit::pool::run(move || {
                let res = match conn.call(Request::AgentUpsert { manifest, start_now: true }) {
                    Ok(ResponseData::Agent(view)) => Ok(Box::new(view)),
                    Ok(_) => Err(olo_kit::words::tr("Unexpected reply launching lead agent.").into()),
                    Err(e) => Err(e),
                };
                messenger.send(LaunchLeadMsg::Launched(res));
            })
            .detach();
        }
    }
}

impl View for LaunchLeadDialog {
    type Message = LaunchLeadMsg;

    fn message(&mut self, msg: LaunchLeadMsg, cx: &mut Cx<Self>) {
        match msg {
            LaunchLeadMsg::Defaults(turn, result) if turn == self.defaults_turn => {
                let cli = self.selected_cli();
                self.loading = false;
                match result {
                    Ok(settings) => {
                        let presets = model_presets(cli);
                        self.model_idx = presets.iter().position(|(_, v)| *v == settings.model.as_deref()).unwrap_or(presets.len() - 1);
                        self.model.update(cx, |f, cx| f.set_text(settings.model.clone().unwrap_or_default(), cx));
                        self.args.update(cx, |f, cx| f.set_text(olo_armada_proto::programs::quoted(&settings.extra), cx));
                        self.effort = settings.effort.unwrap_or(Effort::Max);
                        self.defaults = Some(*settings);
                    }
                    Err(e) => self.error = Some(e),
                }
                cx.invalidate();
            }
            LaunchLeadMsg::Defaults(..) => {}
            LaunchLeadMsg::SelectCli(i) => {
                self.cli_idx = i;
                self.model_idx = 0;
                self.load_defaults(cx);
                cx.invalidate();
            }
            LaunchLeadMsg::SelectEffort(i) => {
                if let Some(effort) = Effort::choices_at(self.selected_cli(), self.resolved_model(cx).as_deref(), self.wire).get(i) {
                    self.effort = *effort;
                }
                cx.invalidate();
            }
            LaunchLeadMsg::SelectModelPreset(i) => {
                self.model_idx = i;
                cx.invalidate();
            }
            LaunchLeadMsg::ChooseCwd => {
                let start = self.cwd.read(cx).text().trim().to_owned();
                let messenger = cx.messenger();
                RemoteFolderDialog::open(
                    self.conn.clone(),
                    self.host_label.clone(),
                    start,
                    Arc::new(move |folder| {
                        messenger.send(LaunchLeadMsg::CwdChosen(folder));
                    }),
                );
            }
            LaunchLeadMsg::CwdChosen(folder) => {
                let folder = crate::projects::shown_path(&folder, &self.home).into_owned();
                self.cwd.update(cx, |f, cx| f.set_text(folder, cx));
                self.error = None;
                cx.invalidate();
            }
            LaunchLeadMsg::ToggleFullPermissions(v) => {
                self.full_permissions = v;
                cx.invalidate();
            }
            LaunchLeadMsg::ToggleAutoApprove(v) => {
                self.auto_approve = v;
                cx.invalidate();
            }
            LaunchLeadMsg::ToggleKeepGoing(v) => {
                self.keep_going = v;
                cx.invalidate();
            }
            LaunchLeadMsg::Launch => self.submit(cx),
            LaunchLeadMsg::Launched(Ok(view)) => {
                self.busy = false;
                (self.on_launched)(*view);
                cx.close_window();
            }
            LaunchLeadMsg::Launched(Err(e)) => {
                self.busy = false;
                self.error = Some(e);
                cx.invalidate();
            }
            LaunchLeadMsg::Changed => {
                if self.error.is_some() {
                    self.error = None;
                }
                cx.invalidate();
            }
            LaunchLeadMsg::Cancel => cx.close_window(),
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let div_x = divider_for(&["Project:", "Lead Handle:", "Working Dir:", "Harness:", "Model:"]);
        let cli = self.selected_cli();
        let cli_opts: Vec<SharedString> = HARNESSES.iter().map(|(_, lbl)| SharedString::from(*lbl)).collect();
        let efforts = Effort::choices_at(cli, self.resolved_model(cx).as_deref(), self.wire);
        if !efforts.contains(&self.effort) {
            self.effort = Effort::Max;
        }
        let effort_idx = efforts.iter().position(|e| *e == self.effort).unwrap_or_default();
        let eff_opts: Vec<SharedString> = efforts.iter().map(|e| SharedString::from(effort_label(*e))).collect();
        let model_opts: Vec<SharedString> = model_presets(cli).iter().map(|(lbl, _)| SharedString::from(*lbl)).collect();

        // Box interior width at 560px dialog = 560 - 2*WINDOW_INSET(12) - 2*BBox_pad(12) = 512px.
        let inner_w = (f32::from(cx.viewport_size().width) - 2.0 * m::WINDOW_INSET - 24.0).max(400.0);
        let harness_w = (div_x + 216.0).min(inner_w - 150.0);
        let effort_w = (inner_w - harness_w - m::SPACING).max(120.0);

        let cwd_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .w_full()
            .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.cwd).label("Working Dir:").divider(div_x)))
            .child(Button::new("Choose…").height(m::CONTROL_HEIGHT).on_click(cx.msg(LaunchLeadMsg::ChooseCwd)));

        // (The project as a fact, where its id was a field: the lead goes in the project
        // shown, which is made first. Its words in line with the fields' below.)
        let project_row = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(m::CONTROL_HEIGHT))
            .w_full()
            .child(div().w(px(div_x)).flex_shrink_0().child(StringView::new("Project:").height(m::LABEL_ROW)))
            .child(div().flex_1().min_w_0().pl(px(m::TEXT_INSET)).child(StringView::new(self.project.clone()).bold(true).cut(true).height(m::LABEL_ROW)));
        let mut agent_box = BBox::new("Lead Agent Configuration")
            .child(project_row)
            .child(TextControl::new(cx, &self.handle).label("Lead Handle:").divider(div_x))
            .child(cwd_row)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SPACING))
                    .w_full()
                    .child(MenuField::new("lead-cli", cli_opts, self.cli_idx).label("Harness:").divider(div_x).width(harness_w).on_change(cx.msg_with(|i: &usize| LaunchLeadMsg::SelectCli(*i))))
                    .child(MenuField::new("lead-effort", eff_opts, effort_idx).enabled(!self.loading).label("Effort:").width(effort_w).on_change(cx.msg_with(|i: &usize| LaunchLeadMsg::SelectEffort(*i)))),
            )
            .child(MenuField::new("lead-model", model_opts, self.model_idx).enabled(!self.loading).label("Model:").divider(div_x).width(inner_w).on_change(cx.msg_with(|i: &usize| LaunchLeadMsg::SelectModelPreset(*i))));
        if self.is_custom_model() {
            agent_box = agent_box.child(TextControl::new(cx, &self.model).label("").divider(div_x));
        }

        let mut details = Vec::new();
        if let Some(s) = &self.defaults {
            if let Some(cmd) = &s.executable {
                let mut command = vec![cmd.display().to_string()];
                command.extend(s.prefix.iter().cloned());
                details.push(olo_kit::tr!("Start command: {}", olo_armada_proto::programs::quoted(&command)));
            }
            if let Some(dir) = &s.pi_folder {
                details.push(olo_kit::tr!("Agent folder: {}", dir.display()));
            }
            if !s.environment.is_empty() {
                details.push(s.environment.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", "));
            }
            if !s.extra.is_empty() {
                agent_box = agent_box.child(TextControl::new(cx, &self.args).label("Extra arguments:").divider(div_x));
            }
            if s.account_mcp {
                details.push(olo_kit::words::tr("Allow account MCP servers and connectors").into());
            }
            if !self.full_permissions {
                if s.program_mode {
                    details.push(olo_kit::words::tr("Program default").into());
                }
                if s.trust_project {
                    details.push(olo_kit::words::tr("Trust local project files").into());
                }
                if s.sandbox.is_some() || s.ask_person {
                    details.push(s.sandbox.clone().unwrap_or_else(|| olo_kit::words::tr("No sandbox").into()));
                    details.push(olo_kit::words::tr(if s.ask_person { "Ask for approval" } else { "Use the automatic reviewer" }).into());
                }
            }
        }
        let flag_note = if self.loading {
            StringView::new("Checking…").small(true)
        } else if self.full_permissions {
            details.push(olo_kit::words::tr(Self::full_perm_flag_desc(cli, true)).into());
            StringView::new(details.join(" · ")).size(style::SMALL_SIZE).color(style::c(olo_theme::readable(WARNING_AMBER, p.panel_background, 4.5))).wrap(true)
        } else if !details.is_empty() {
            StringView::new(details.join(" · ")).small(true).wrap(true)
        } else {
            StringView::new(Self::full_perm_flag_desc(cli, false)).size(style::SMALL_SIZE).dim(true).wrap(true)
        };

        let perms_box = BBox::new("Permissions & Autonomous Assist")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .w_full()
                    .child(
                        CheckBox::new("Full Permissions — skip all approval prompts", self.full_permissions)
                            .height(m::CONTROL_HEIGHT)
                            .on_toggle(cx.msg_with(|v: &bool| LaunchLeadMsg::ToggleFullPermissions(*v))),
                    )
                    .child(div().pl(px(m::MARK_SIZE + m::MARK_GAP)).child(flag_note)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SECTION))
                    .w_full()
                    .pt(px(2.0))
                    .child(
                        CheckBox::new("Auto Approve", self.auto_approve && cli.auto_approve_answers())
                            .height(m::CONTROL_HEIGHT)
                            .enabled(cli.auto_approve_answers())
                            .tip(auto_approve_tip(cli, self.full_permissions))
                            .on_toggle(cx.msg_with(|v: &bool| LaunchLeadMsg::ToggleAutoApprove(*v))),
                    )
                    .child(CheckBox::new("Keep It Going", self.keep_going).height(m::CONTROL_HEIGHT).on_toggle(cx.msg_with(|v: &bool| LaunchLeadMsg::ToggleKeepGoing(*v)))),
            );

        let mut col = div().w_full().flex().flex_col().gap(px(m::SECTION)).p(px(m::WINDOW_INSET)).child(agent_box).child(perms_box);

        if let Some(err) = &self.error {
            col = col.child(inline_error(err.clone()));
        }

        let buttons = button_row().child(Button::new("Cancel").on_click(cx.msg(LaunchLeadMsg::Cancel))).child(
            Button::new(if self.busy { "Launching…" } else { "Launch Lead Agent" })
                .default(true)
                .enabled(!self.busy && !self.loading && (self.defaults.is_some() || !self.targets.iter().any(|t| t.cli == cli)))
                .on_click(cx.msg(LaunchLeadMsg::Launch)),
        );

        crate::dialog_csd_wrap(olo_kit::words::tr("Launch Lead Agent"), "launch-lead-border", col.child(buttons).into_element(), cx)
    }
}

/// The Auto Approve tip in Launch Lead explains what `cli` asks,
/// with Full Permissions and without. (Both are kept as set: with Full Permissions too a
/// harness may ask, Claude Code of the commands it keeps for a person. Whether Claude Code
/// asks its hook of those with Full Permissions is unseen until decision F1's live run:
/// the words are true either way, and become the promise once it has passed.)
pub fn auto_approve_tip(cli: CliKind, full_permissions: bool) -> String {
    match (cli, full_permissions) {
        // (Greyed for it: the daemon refuses it, `CliKind::auto_approve_answers`.)
        (CliKind::Pi, _) => olo_kit::tr!("Auto Approve answers only a box its harness’s own hook reports, and Pi has no such hook.").to_owned(),
        (CliKind::Claude, false) => {
            olo_kit::tr!("Answers each box Claude Code shows that Auto Approve may answer, after a countdown, through Claude Code’s own hook. Advanced… sets the countdown.").to_owned()
        }
        (CliKind::Claude, true) => olo_kit::tr!(
            "With Full Permissions, Claude Code asks only about the commands it keeps for a person. Auto Approve answers such a box only where Claude Code’s own hook reported it; Advanced… says how."
        )
        .to_owned(),
        (CliKind::Codex, true) => olo_kit::tr!("With Full Permissions, Codex asks nothing: there is nothing to answer.").to_owned(),
        _ => olo_kit::tr!("Answers each box its harness shows that Auto Approve may answer, after a countdown. Advanced… sets the countdown.").to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_host::{project, serve, status};
    use olo_armada_proto::{AgentState, AuthLevel, UserIdentity};
    use std::time::{Duration, Instant};

    #[test]
    fn launch_lead_sends_the_absolute_working_folder_shown_from_home() {
        const LAUNCH_HANG_GUARD: Duration = Duration::from_secs(75);

        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("launch-lead");
        let sock = dir.join("d.sock");
        let asked = serve(&sock, |request| match request {
            Request::AgentUpsert { manifest, .. } => Ok(ResponseData::Agent(
                serde_json::from_value(serde_json::json!({
                    "agent_id": manifest.handle, "handle": manifest.handle, "tree_id": manifest.tree_id,
                    "cli": manifest.cli, "cwd": manifest.cwd, "state": AgentState::Starting, "updated_at": 0,
                }))
                .unwrap(),
            )),
            _ => Ok(ResponseData::Ok),
        });
        let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });

        for (path, shown) in [
            ("/home/zoe/src/website", "~/src/website"),
            ("/home/zoe", "~"),
            ("/home/zoe2/src/website", "/home/zoe2/src/website"),
        ] {
            let project = TreeSummary { root_cwd: path.into(), ..project("website", "Website", 0) };
            let window = LaunchLeadDialog::open(vec![], conn.clone(), crate::HostName::Named("build-box".into()), project, status(true).home, olo_armada_proto::WIRE_LEVEL, None, Arc::new(|_| {}));
            let until = Instant::now() + LAUNCH_HANG_GUARD;
            let at = loop {
                let nodes = olo_kit::lint::nodes(&window);
                let folder = nodes.iter().find(|n| n.role == "TextInput" && n.name.as_deref() == Some("Working Directory"));
                let launch = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr("Launch Lead Agent")) && n.enabled);
                if let (Some(folder), Some(launch)) = (folder, launch) {
                    assert_eq!(folder.value.as_deref(), Some(shown));
                    break olo_kit::point(px(launch.x + launch.width / 2.0), px(launch.y + launch.height / 2.0));
                }
                assert!(Instant::now() < until, "Launch Lead did not draw its working directory and launch button");
                std::thread::sleep(Duration::from_millis(10));
            };
            window.with(move |cx| cx.headless_click(at));
            let Request::AgentUpsert { manifest, start_now: true } = asked.recv_timeout(LAUNCH_HANG_GUARD).expect("the host receives the launch request") else {
                panic!("the host did not receive a request to start the lead");
            };
            assert_eq!(manifest.cwd, path);
            window.close();
        }
    }
}
