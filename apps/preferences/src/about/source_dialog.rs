//! Only a successful check in the still-open chooser may change the source.
use super::*;
use olo_kit::{
    Child, ClickEvent, Element, InteractiveElement as _, KeyDownEvent, View, WindowHandle, WindowOptions,
    file_panel::{self, FilePanel, PanelResult},
    widgets::{RadioButton, TextControl, TextField, TextFieldEvent, text_field},
};

static OPEN: Mutex<Option<WindowHandle<Chooser>>> = Mutex::new(None);

pub(super) fn open(st: &State) {
    let mut slot = OPEN.lock().unwrap();
    if let Some(w) = slot.as_ref().filter(|w| w.is_open()) {
        olo_kit::raise(Some(w));
        return;
    }
    let (update, demo) = (st.update.clone(), st.demo);
    let options = WindowOptions { fixed: true, ..WindowOptions::new(tr("Release Source"), 468., 120.).dialog() };
    *slot = Some(olo_kit::open_window(options, move |cx| Chooser::new(update, demo, cx)));
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Official,
    Fork,
    Folder,
}

enum Reply {
    Folder(PathBuf),
    Checked(Result<Source, String>),
}

struct Chooser {
    update: Shared,
    source: SourceState,
    demo: bool,
    kind: Kind,
    fork: Child<TextField>,
    folder: Child<TextField>,
    checking: bool,
    error: Option<String>,
}

impl Chooser {
    fn new(update: Shared, demo: bool, cx: &mut Cx<Self>) -> Self {
        let source = update.lock().unwrap().source.clone();
        let mut name = String::new();
        let mut path = String::new();
        let kind = match &source.selected {
            Some(Source::Repository(repo)) if !is_official_repo(repo) => {
                name = repo.clone();
                Kind::Fork
            }
            Some(Source::Folder(dir)) => {
                path = display_path(dir);
                Kind::Folder
            }
            _ if !source.repositories => Kind::Folder,
            _ => Kind::Official,
        };
        let fork = text_field(cx, |f| f.with_text(name).name("Repository").hint("owner/name").may_shorten());
        let folder = text_field(cx, |f| f.with_text(path).name("Local folder").may_shorten());
        for field in [&fork, &folder] {
            cx.subscribe(field, |v: &mut Self, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Entered => v.apply(cx),
                TextFieldEvent::Changed => {
                    v.error = None;
                    cx.invalidate();
                }
                _ => {}
            });
        }
        match kind {
            Kind::Fork => fork.focus(cx),
            Kind::Folder => folder.focus(cx),
            Kind::Official => {}
        }
        Self { update, source, demo, kind, fork, folder, checking: false, error: None }
    }

    fn can_use(&self, cx: &Cx<Self>) -> bool {
        !self.checking
            && match self.kind {
                Kind::Official => self.source.repositories,
                Kind::Fork => self.source.repositories && !self.fork.read(cx).text().trim().is_empty(),
                Kind::Folder => self.source.folders && !self.folder.read(cx).text().is_empty(),
            }
    }

    fn apply(&mut self, cx: &mut Cx<Self>) {
        if !self.can_use(cx) {
            return;
        }
        let next = match self.kind {
            Kind::Official => Source::official(),
            Kind::Fork => match updates::parse_repo(self.fork.read(cx).text()) {
                Ok(repo) if is_official_repo(&repo) => Source::official(),
                Ok(repo) => Source::Repository(repo),
                Err(e) => {
                    self.error = Some(repo_error_text(e).into());
                    cx.invalidate();
                    return;
                }
            },
            Kind::Folder => {
                let value = self.folder.read(cx).text();
                let path = match value.strip_prefix("~/") {
                    Some(rest) => home().join(rest),
                    None => PathBuf::from(value),
                };
                Source::Folder(path)
            }
        };
        self.checking = true;
        for field in [&self.fork, &self.folder] {
            field.update(cx, |f, cx| f.set_enabled(false, cx));
        }
        let (demo, reply) = (self.demo, cx.messenger());
        std::thread::spawn(move || {
            let result = match &next {
                Source::Folder(path) if !demo => {
                    if prefix().is_some_and(|p| updates::check_folder(path, &p.join("bin")).is_ok()) {
                        Ok(())
                    } else {
                        Err(tr("Choose a complete Olo build for this computer.").to_owned())
                    }
                }
                Source::Repository(repo) if !is_official_repo(repo) => {
                    let found = if demo { if repo.ends_with("/preview") { Err(olo_release::ProbeError::NoReleases) } else { Ok(()) } } else { olo_release::probe_repo(repo).map(|_| ()) };
                    found.map_err(|e| match e {
                        olo_release::ProbeError::NoReleases | olo_release::ProbeError::NoneForArch(_) => tr("No releases for this computer.").to_owned(),
                        _ => tr("Olo couldn’t check this repository.").to_owned(),
                    })
                }
                _ => Ok(()),
            };
            reply.send(Reply::Checked(result.map(|_| next)));
        });
        cx.invalidate();
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").unwrap_or_default().into()
}

impl View for Chooser {
    type Message = Reply;

    fn window_closing(&mut self, _: &mut Cx<Self>) {
        self.checking = false;
    }

    fn message(&mut self, reply: Reply, cx: &mut Cx<Self>) {
        match reply {
            Reply::Folder(path) if !self.checking => {
                self.folder.update(cx, |f, cx| f.set_text(display_path(&path), cx));
                self.error = None;
            }
            Reply::Checked(Ok(next)) if self.checking => {
                send(self.update.clone(), self.source.generation.clone(), Some(Action::Use(next)), self.demo);
                cx.close_window();
            }
            Reply::Checked(Err(e)) if self.checking => {
                self.checking = false;
                self.error = Some(e);
                for field in [&self.fork, &self.folder] {
                    field.update(cx, |f, cx| f.set_enabled(true, cx));
                }
            }
            _ => return,
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .on_window_key_down(cx.listener(|v: &mut Self, e: &KeyDownEvent, cx| {
                if e.keystroke.key == "escape" {
                    v.checking = false;
                    cx.stop_propagation();
                    cx.close_window();
                }
            }))
            .child(heading("Where should Olo look for updates?"));
        for (choice, label, note) in [
            (Kind::Official, "Official releases", "Olo releases from benmyles/olo on GitHub."),
            (Kind::Fork, "Fork releases", "Follow another GitHub repository."),
            (Kind::Folder, "Local folder", "Use the programs in an Olo build folder."),
        ] {
            let allowed = if choice == Kind::Folder { self.source.folders } else { self.source.repositories };
            let radio = RadioButton::new(label, self.kind == choice).enabled(allowed && !self.checking).on_select(cx.listener(move |v: &mut Self, _: &(), cx| {
                v.kind = choice;
                match choice {
                    Kind::Fork => v.fork.focus(cx),
                    Kind::Folder => v.folder.focus(cx),
                    Kind::Official => {}
                }
                v.error = None;
                cx.invalidate();
            }));
            let mut detail = div().flex().flex_col().gap(px(m::TIGHT)).pl(px(m::MARK_SIZE + m::MARK_GAP)).child(StringView::new(note).dim(true).wrap(true));
            if self.kind == choice {
                match choice {
                    Kind::Official => {}
                    Kind::Fork => {
                        detail = detail
                            .child(TextControl::new(cx, &self.fork).label("Repository:"))
                            .child(StringView::new("Only choose a repository you trust. Its owners will supply your updates.").wrap(true));
                    }
                    Kind::Folder => {
                        let choose = cx.listener(|_: &mut Self, _: &ClickEvent, cx| {
                            let reply = cx.messenger();
                            file_panel::show("Local folder", FilePanel::folder(home()), move |a| {
                                if let PanelResult::Chosen(path) = a.result {
                                    reply.send(Reply::Folder(path));
                                }
                            });
                        });
                        detail = detail
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(m::SPACING))
                                    .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.folder)))
                                    .child(Button::new("Choose…").enabled(!self.checking).on_click(choose)),
                            )
                            .child(StringView::new("Olo will stop checking GitHub.").wrap(true));
                    }
                }
                if let Some(e) = &self.error {
                    detail = detail.child(inline_error(e.clone()));
                }
            }
            column = column.child(div().flex().flex_col().child(radio).child(detail));
        }
        let note = if self.checking { "Checking…" } else { "Olo will check the new source and ask before installing." };
        column
            .child(separator())
            .child(StringView::new(note).dim(true).wrap(true))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(m::SPACING))
                    .child(Button::new("Cancel").on_click(cx.listener(|v: &mut Self, _: &ClickEvent, cx| {
                        v.checking = false;
                        cx.close_window();
                    })))
                    .child(Button::new("Use Source").default(true).enabled(self.can_use(cx)).on_click(cx.listener(|v: &mut Self, _: &ClickEvent, cx| v.apply(cx)))),
            )
            .into_element()
    }
}

/// Keep the exact offer that was on screen. The session checks it again
/// before replacing any programs.
struct Review {
    out: Shared,
    demo: bool,
    generation: String,
    action: Option<Action>,
    title: String,
    source: String,
    old: String,
    installed: String,
    detail: &'static str,
    older: bool,
    checking: bool,
    failed: bool,
}

pub(super) fn review(st: &State, u: &Update, action: Action, title: String, older: bool) {
    let Some(source) = &u.source.selected else { return };
    let detail = if older {
        "Go back to this release? Your settings will stay in place."
    } else if matches!(source, Source::Repository(name) if !is_official_repo(name)) {
        "This fork will supply your desktop and future updates. Only install it if you trust its owners."
    } else {
        "Olo will reload in this session. Your settings will stay in place."
    };
    let dialog = Review {
        out: st.update.clone(),
        demo: st.demo,
        generation: u.source.generation.clone(),
        action: Some(action),
        title,
        source: source_detail(source),
        old: version_line(u),
        installed: u.source.installed.as_ref().map_or_else(|| tr("Unknown").to_owned(), source_detail),
        detail,
        older,
        checking: false,
        failed: false,
    };
    let options = WindowOptions { fixed: true, ..WindowOptions::new(tr("Install Olo"), 504., 120.).dialog() };
    olo_kit::open_window(options, move |cx| {
        let mut dialog = dialog;
        // The list supplies an archive version. Pin its tag and checksum
        // before enabling Install, as for the session's latest offer.
        if !dialog.demo
            && let Some(Action::Release { tag, version, checksum: None }) = dialog.action.clone()
        {
            dialog.checking = true;
            let repo = dialog.source.clone();
            let reply = cx.messenger();
            std::thread::spawn(move || {
                let checksum = olo_release::by_tag_repo(Some(&repo), &tag).ok().filter(|r| r.tag == tag && r.version == version).map(|r| r.checksum());
                reply.send(checksum);
            });
        }
        dialog
    });
}

impl View for Review {
    type Message = Option<String>;

    fn message(&mut self, result: Self::Message, cx: &mut Cx<Self>) {
        self.checking = false;
        self.failed = result.is_none();
        if let Some(Action::Release { checksum, .. }) = &mut self.action {
            *checksum = result;
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let question = olo_kit::tr!("Install {}?", olo_kit::tr!("{} from {}", self.title, self.source));
        let well = canvas(|g, b| {
            let p = theme::palette();
            style::fill_rect(g, b, style::c(p.document_background));
            style::sunken(g, b, &p, false);
        })
        .absolute()
        .inset_0();
        let ink = style::c(theme::palette().document_text);
        let row = |label: &'static str, name: &str, source: &str| {
            div()
                .flex()
                .flex_row()
                .gap(px(m::SPACING))
                .child(div().w(px(94.)).child(StringView::new(label).color(ink).wrap(true)))
                .child(div().flex_1().min_w_0().child(StringView::new(name.to_owned()).bold(true).color(ink).wrap(true)))
                .child(div().flex_1().min_w_0().child(StringView::new(source.to_owned()).right(true).color(ink).wrap(true)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .on_window_key_down(cx.listener(|_: &mut Self, e: &KeyDownEvent, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.close_window();
                }
            }))
            .child(heading(question).wrap(true))
            .child(div().relative().child(well).flex().flex_col().p(px(m::BOX_INSET)).gap(px(m::SPACING)).child(row("Installed", &self.old, &self.installed)).child(row(
                "New",
                &self.title,
                &self.source,
            )))
            .child(if self.failed {
                inline_error(tr("The update changed. Check again before installing.")).into_element()
            } else {
                StringView::new(if self.checking { "Checking…" } else { self.detail }).wrap(true).into_element()
            })
            .child(olo_kit::widgets::button_row().child(Button::new("Cancel").default(true).on_click(cx.listener(|_: &mut Self, _: &ClickEvent, cx| cx.close_window()))).child(
                Button::new(if self.older { "Go Back" } else { "Install & Reload" }).enabled(!self.checking && !self.failed).on_click(cx.listener(|v: &mut Self, _: &ClickEvent, cx| {
                    if let Some(action) = v.action.take() {
                        send(v.out.clone(), v.generation.clone(), Some(action), v.demo);
                    }
                    cx.close_window();
                })),
            ))
            .into_element()
    }
}
