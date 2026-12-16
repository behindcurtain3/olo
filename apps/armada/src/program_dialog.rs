//! Review a publisher installer or edit one host account's launch settings.
use crate::launch_lead_dialog::{effort_label, model_presets};
use crate::transport::ArmadaConn;
use olo_armada_proto::{
    CliKind, Effort, Request, ResponseData,
    programs::{self, Action, Editor, Settings, Target},
};
use olo_kit::{
    Child, Cx, Element, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, Styled as _, View, WindowHandle, WindowOptions, div, metrics as m, open_window, px,
    widgets::{BBox, Button, CheckBox, MenuField, StringView, TextControl, TextField, TextFieldEvent, button_row, divider_for, inline_error},
};
use std::{sync::Arc, time::Duration};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Page {
    Install,
    Reinstall,
    Customize,
}

pub(super) fn send(conn: &ArmadaConn, target: Target, action: Action) -> Result<Box<Editor>, String> {
    let req = programs::Request { target: target.clone(), action };
    match conn.call(Request::AgentProgram(Box::new(req)))? {
        ResponseData::AgentProgram(reply) if reply.status.target.host == target.host && reply.status.target.user == target.user && reply.status.target.cli == target.cli => Ok(reply),
        _ => Err(olo_kit::words::tr("Refresh the program list.").into()),
    }
}

pub(super) struct ProgramDialog {
    conn: Arc<ArmadaConn>,
    host: String,
    page: Page,
    target: Target,
    status: programs::Status,
    draft: Settings,
    command: Child<TextField>,
    model: Child<TextField>,
    model_index: usize,
    folder: Child<TextField>,
    extra: Child<TextField>,
    vars: Vec<(Child<TextField>, Child<TextField>)>,
    editing: bool,
    scroll: olo_kit::ScrollHandle,
    bad_row: Option<usize>,
    turn: u64,
    checking: bool,
    saving: bool,
    error: Option<String>,
}

#[derive(Clone)]
pub(super) enum Event {
    Edit,
    Add,
    Remove(usize),
    Change,
    Check(u64),
    Result(u64, Result<Box<Editor>, String>),
    Save,
    Cancel,
    Reset(bool),
    Model(usize),
    Effort(usize),
    Sandbox(usize),
    Mode(bool),
    CheckBox(bool),
}

fn field(cx: &mut Cx<ProgramDialog>, name: &'static str, text: String) -> Child<TextField> {
    let f = cx.new_view(|_| TextField::new().name(name).with_text(text));
    cx.subscribe(&f, |this, ev: &TextFieldEvent, cx| {
        if matches!(ev, TextFieldEvent::Changed | TextFieldEvent::Typed(_)) {
            this.message(Event::Change, cx)
        }
    });
    f
}

impl ProgramDialog {
    pub(super) fn open(conn: Arc<ArmadaConn>, host: String, page: Page, editor: Box<Editor>) -> WindowHandle<Self> {
        let title = match page {
            Page::Customize => "Customize Agent Program",
            Page::Install => "Install Agent Program",
            Page::Reinstall => "Reinstall Agent Program",
        };
        let opts = WindowOptions { fixed: true, ..WindowOptions::new(title, 620., 320.).dialog().child() };
        open_window(opts, move |cx| {
            let Editor { status, settings: draft } = *editor;
            let target = status.target.clone();
            let command = draft
                .executable
                .as_ref()
                .map(|p| {
                    let mut argv = vec![p.display().to_string()];
                    argv.extend(draft.prefix.clone());
                    programs::quoted(&argv)
                })
                .unwrap_or_default();
            let presets = model_presets(target.cli);
            let model_index = presets.iter().position(|(_, v)| *v == draft.model.as_deref()).unwrap_or(presets.len() - 1);
            let vars = draft.environment.iter().map(|(k, v)| (field(cx, "Name", k.clone()), field(cx, "Value", v.clone()))).collect();
            let mut this = Self {
                conn,
                host,
                page,
                target,
                status,
                command: field(cx, "Start command", command),
                model: field(cx, "Model", draft.model.clone().unwrap_or_default()),
                model_index,
                folder: field(cx, "Agent folder", draft.pi_folder.as_ref().map(|p| p.display().to_string()).unwrap_or_default()),
                extra: field(cx, "Extra arguments", programs::quoted(&draft.extra)),
                draft,
                vars,
                scroll: olo_kit::ScrollHandle::new(),
                bad_row: None,
                editing: false,
                turn: 0,
                checking: false,
                saving: false,
                error: None,
            };
            if page == Page::Customize {
                this.message(Event::Change, cx)
            }
            this
        })
    }

    fn model_id(&self, cx: &Cx<Self>) -> Option<String> {
        match model_presets(self.target.cli)[self.model_index].1 {
            Some("") => Some(self.model.read(cx).text().trim().into()),
            other => other.map(str::to_owned),
        }
    }

    fn values(&self, cx: &Cx<Self>) -> Result<Settings, String> {
        let mut draft = self.draft.clone();
        let cmd = programs::arguments(self.command.read(cx).text())?;
        draft.executable = cmd.first().map(Into::into);
        draft.prefix = cmd.into_iter().skip(1).collect();
        draft.model = self.model_id(cx);
        draft.extra = programs::arguments(self.extra.read(cx).text())?;
        draft.environment = self.vars.iter().map(|(k, v)| (k.read(cx).text().into(), v.read(cx).text().into())).collect();
        let folder = self.folder.read(cx);
        draft.pi_folder = (!folder.text().is_empty()).then(|| folder.text().into());
        Ok(draft)
    }

    fn submit(&mut self, save: bool, cx: &mut Cx<Self>) {
        let action = match self.page {
            Page::Install => Action::Install,
            Page::Reinstall => Action::Reinstall,
            Page::Customize => match self.values(cx) {
                Ok(s) if save => Action::Save(s),
                Ok(s) => Action::Validate(s),
                Err(e) => {
                    self.error = Some(e);
                    self.checking = false;
                    return;
                }
            },
        };
        self.saving = save;
        let (conn, target, turn) = (self.conn.clone(), self.target.clone(), self.turn);
        cx.work(move || send(&conn, target, action), move |r| Event::Result(turn, r));
    }
}

impl View for ProgramDialog {
    type Message = Event;
    fn message(&mut self, msg: Event, cx: &mut Cx<Self>) {
        use Event::*;
        if self.saving && !matches!(msg, Result(..)) {
            return;
        }
        let cli = self.target.cli;
        match msg {
            Cancel if self.editing => self.editing = false,
            Cancel => return cx.close_window(),
            Edit => self.editing = !self.editing,
            Check(turn) if turn == self.turn => self.submit(false, cx),
            Check(_) => return,
            Save if !self.checking && self.error.is_none() => self.submit(true, cx),
            Save => return,
            Result(turn, result) => {
                if turn != self.turn {
                    return;
                }
                self.checking = false;
                match result {
                    Ok(_) if self.saving => return cx.close_window(),
                    Ok(_) => self.error = None,
                    Err(e) => {
                        self.saving = false;
                        let reason = if let Some((row, why)) = e.strip_prefix("environment[").and_then(|r| r.split_once("] ")) {
                            self.bad_row = row.parse().ok();
                            why
                        } else {
                            &e
                        };
                        self.error = Some(olo_kit::words::of_said(reason))
                    }
                }
            }
            edit => {
                match edit {
                    Reset(all) => {
                        self.command.update(cx, |f, cx| f.set_text("", cx));
                        if all {
                            self.draft = Settings { revision: self.target.revision, ..Default::default() };
                            for field in [&self.folder, &self.extra, &self.model] {
                                field.update(cx, |f, cx| f.set_text("", cx));
                            }
                            self.model_index = 0;
                            self.vars.clear();
                        }
                    }
                    Add => {
                        self.vars.push((field(cx, "Name", String::new()), field(cx, "Value", String::new())));
                        self.vars.last().unwrap().0.focus(cx);
                    }
                    Remove(i) if i < self.vars.len() => {
                        self.vars.remove(i);
                    }
                    Model(i) => self.model_index = i,
                    Effort(i) => self.draft.effort = i.checked_sub(1).and_then(|idx| olo_armada_proto::Effort::choices(cli, self.model_id(cx).as_deref()).get(idx).copied()),
                    Sandbox(i) => {
                        self.draft.sandbox = match i {
                            1 => Some("read-only".into()),
                            2 => Some("workspace-write".into()),
                            _ => None,
                        }
                    }
                    Mode(on) => self.draft.program_mode = on,
                    CheckBox(on) => match cli {
                        CliKind::Claude => self.draft.account_mcp = on,
                        CliKind::Pi => self.draft.trust_project = on,
                        CliKind::Antigravity => self.draft.disable_quota = !on,
                        _ => self.draft.ask_person = !on,
                    },
                    _ => {}
                }
                if self.draft.effort.is_some_and(|e| !olo_armada_proto::Effort::choices(cli, self.model_id(cx).as_deref()).contains(&e)) {
                    self.draft.effort = None
                }
                self.bad_row = None;
                self.turn += 1;
                self.checking = true;
                self.error = None;
                cx.after(Duration::from_millis(300), Check(self.turn));
            }
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let cli = self.target.cli;
        let name = cli.display_name();
        let label = match self.page {
            Page::Customize => olo_kit::tr!("Customize {}", name),
            Page::Install => olo_kit::tr!("Install {}", name),
            Page::Reinstall => olo_kit::tr!("Reinstall {}", name),
        };
        let escape = cx.msg::<olo_kit::KeyDownEvent>(Event::Cancel);
        let mut col = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(m::SECTION))
            .p(px(m::WINDOW_INSET))
            .on_window_key_down(move |e: &olo_kit::KeyDownEvent, wcx: &mut olo_kit::WindowCx| {
                if e.keystroke.key == "escape" {
                    wcx.stop_propagation();
                    escape(e, wcx)
                }
            })
            .child(StringView::new(olo_kit::tr!("{} on {} for {}", label, self.host, self.target.user)).bold(true).wrap(true));
        let mut buttons = button_row();
        if self.editing {
            let mut vars = BBox::new("Environment").child(StringView::new("Use the Vault for secrets. Armada checks each name before saving.").wrap(true));
            let mut entries = div().w_full().flex().flex_col().gap(px(m::SPACING));
            for (i, (key, value)) in self.vars.iter().enumerate() {
                let mut row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SPACING))
                    .child(div().flex_1().min_w_0().child(TextControl::new(cx, key).error(self.bad_row == Some(i))))
                    .child(div().flex_1().min_w_0().child(TextControl::new(cx, value)));
                row = row.child(Button::new("Remove").on_click(cx.msg(Event::Remove(i))));
                entries = entries.child(row.flex_shrink_0());
            }
            vars = vars.child(if self.vars.len() > 6 {
                div().w_full().h(px(6. * (m::CONTROL_HEIGHT + m::SPACING))).child(olo_kit::widgets::ScrollView::new(&self.scroll).child(entries))
            } else {
                entries
            });
            col = col.child(vars);
            buttons = buttons.child(Button::new("Add").enabled(self.vars.len() < 64).on_click(cx.msg(Event::Add))).child(Button::new("Done").on_click(cx.msg(Event::Edit)));
        } else {
            let edit = self.page == Page::Customize;
            if edit {
                col = col.child(self.settings(cx));
                buttons = buttons.child(Button::new("Reset to Defaults").on_click(cx.msg(Event::Reset(true)))).child(div().flex_1());
            } else {
                let recipe = programs::recipe(cli).unwrap();
                let mut scope = BBox::new("Installer command");
                for line in recipe.preview().lines() {
                    scope = scope.child(StringView::new(line.to_owned()).small(true).wrap(true));
                }
                col = col.child(scope);
                if let Some(version) = &self.status.version {
                    col = col.child(StringView::new(olo_kit::tr!("The publisher’s current release replaces version {} for this account.", version)).wrap(true));
                }
                let changes = match cli {
                    CliKind::Claude => "Claude Code installs in ~/.local/bin and checks your shell settings.",
                    CliKind::Antigravity => "Antigravity installs in ~/.local/bin and updates itself.",
                    CliKind::Pi => "Pi installs in ~/.pi/agent. It needs Node.js 22.19 or later and npm.",
                    _ => "Codex installs in ~/.local/bin and may add that folder to your shell profile.",
                };
                col = col
                    .child(StringView::new(changes).wrap(true))
                    .child(StringView::new("Armada checks the version and keeps olo-agent-armada and, where available, olo-screens up to date. This does not sign you in.").wrap(true));
            }
            buttons = buttons.child(Button::new("Cancel").default(!edit).on_click(cx.msg(Event::Cancel))).child(
                Button::new(if edit { olo_kit::words::tr("Save").to_string() } else { label.clone() })
                    .default(edit)
                    .enabled(!self.checking && !self.saving && self.error.is_none())
                    .on_click(cx.msg(Event::Save)),
            );
        }
        if self.checking || self.saving {
            col = col.child(StringView::new(if self.saving { "Saving…" } else { "Checking…" }).dim(true))
        } else if let Some(e) = &self.error {
            col = col.child(inline_error(e.clone()))
        }
        crate::dialog_csd_wrap(&label, "program-border", col.child(buttons).into_element(), cx)
    }
}

impl ProgramDialog {
    fn settings(&self, cx: &mut Cx<Self>) -> Element {
        let cli = self.target.cli;
        let x = divider_for(&["Start command:", "Extra arguments:", "Model:", "Agent folder:", "Sandbox:", "Effort:", "Thinking:"]);
        let path = self.status.detected.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| olo_kit::words::tr("Not found").into());
        let start = BBox::new("Start command")
            .child(StringView::new(olo_kit::tr!("Detected on this host: {}", path)).small(true).dim(true).wrap(true))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(m::SPACING))
                    .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.command)))
                    .child(Button::new("Reset to Default").on_click(cx.msg(Event::Reset(false)))),
            )
            .child(StringView::new("Leave blank for automatic detection. Changes apply the next time an agent starts or resumes.").small(true).wrap(true));
        let presets = model_presets(cli);
        let models = presets.iter().map(|(name, _)| SharedString::from(*name)).collect::<Vec<_>>();
        let mut defaults =
            BBox::new("Defaults for New Agents").child(MenuField::new("program-model", models, self.model_index).label("Model:").divider(x).on_change(cx.msg_with(|i: &usize| Event::Model(*i))));
        if presets[self.model_index].1 == Some("") {
            defaults = defaults.child(TextControl::new(cx, &self.model).label("").divider(x))
        }
        let model = self.model_id(cx);
        let efforts = Effort::choices(cli, model.as_deref());
        let idx = efforts.iter().position(|e| Some(*e) == self.draft.effort).map_or(0, |i| i + 1);
        let mut options = vec![SharedString::from("Program default")];
        options.extend(efforts.iter().map(|e| SharedString::from(effort_label(*e))));
        defaults = defaults
            .child(MenuField::new("program-effort", options, idx).label(if cli == CliKind::Pi { "Thinking:" } else { "Effort:" }).divider(x).on_change(cx.msg_with(|i: &usize| Event::Effort(*i))));
        if matches!(cli, CliKind::Claude | CliKind::Antigravity) {
            defaults = defaults.child(CheckBox::new("Start in Auto mode", !self.draft.program_mode).on_toggle(cx.msg_with(|on: &bool| Event::Mode(!on))));
        }
        if cli == CliKind::Codex {
            let index = match self.draft.sandbox.as_deref() {
                Some("read-only") => 1,
                Some("workspace-write") => 2,
                _ => 0,
            };
            defaults = defaults.child(
                MenuField::new("program-sandbox", vec!["No sandbox".into(), "Read only".into(), "Workspace write".into()], index)
                    .label("Sandbox:")
                    .divider(x)
                    .on_change(cx.msg_with(|i: &usize| Event::Sandbox(*i))),
            );
        }
        if cli == CliKind::Pi {
            defaults = defaults.child(TextControl::new(cx, &self.folder).label("Agent folder:").divider(x));
        }
        let (toggle, on, why) = match cli {
            CliKind::Claude => ("Allow account MCP servers and connectors", self.draft.account_mcp, "Only enable this for agents that need your connected services."),
            CliKind::Codex => ("Use the automatic reviewer", !self.draft.ask_person, "Codex sends only some requests for review. Other commands can run directly."),
            CliKind::Antigravity => ("Check quota for managed accounts", !self.draft.disable_quota, "This affects existing accounts on this host now. Earlier readings may be out of date."),
            _ => ("Trust local project files", self.draft.trust_project, "Pi can load project tools without asking. Full Permissions stays separate."),
        };
        defaults = defaults
            .child(CheckBox::new(toggle, on).on_toggle(cx.msg_with(|on: &bool| Event::CheckBox(*on))))
            .child(StringView::new(why).wrap(true).small(true).dim(true))
            .child(TextControl::new(cx, &self.extra).label("Extra arguments:").divider(x))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SPACING))
                    .child(StringView::new(olo_kit::tr!("Environment ({})", self.vars.len())))
                    .child(Button::new("Edit…").on_click(cx.msg(Event::Edit))),
            );
        div().flex().flex_col().gap(px(m::SECTION)).w_full().child(start).child(defaults).into_element()
    }
}
