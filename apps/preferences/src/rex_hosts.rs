//! Olo Rex Client's pane: the pages of what stands now, which the app
//! itself says (`rex_live`, over the app's manage socket) and these
//! draw. How a host's connection stands and what is done to it (on
//! Hosts, under the host's own settings); the ports forwarded here and
//! those programs in the panes listen on; remote access to this
//! computer's server; and what the app and its server are.
//!
//! They were windows of the app's own, opened from its Hosts menu (Hosts
//! and Ports, Forward Port, Remote Access, Diagnostics) until Ben,
//! 2026-12-02: "all the host management etc for olo rex client should
//! have moved under preferences too everything should be in there". What
//! each drew, and its words, came with it.
//!
//! Where no Olo Rex Client runs there is nothing to say of a connection:
//! each page says so, with a button that opens the app, and fills in
//! when it is up.

use std::{rc::Rc, sync::Arc};

use olo_kit::{
    Bounds, Child, Element, IntoElement as _, ParentElement as _, SharedString, Styled as _, canvas, div, metrics as m, point, px, size, style, theme,
    widgets::{BBox, Button, CheckBox, Column, ColumnListView, EmptyState, LIGHT, ListModel, MenuField, StringView, TextControl, TextField, TextFieldEvent, light},
    words,
};
use olo_rex_manage::{Do, Page as Live, PortKind, PortRow, Step, Tailscale};
use olo_rex_panels::host_panel::{self, BackupPanelState, HostDo, Lead, ScreenLine};

use crate::{
    PanelView,
    form::Ui,
    panel,
    rex::{Selection, State},
    rex_live::{self, Of, Said},
};

/// What the pages keep while the pane is open: the port chosen in the
/// list (by what it is, so it stays chosen as others come and go), the
/// port being typed to forward, and the code to scan as last made.
pub struct Kept {
    pub footer: Option<Element>,
    choices: host_panel::Choices,
    pub ports_list: ListModel,
    pub port: Option<PortKind>,
    forward_port: Option<Child<TextField>>,
    forward_from: Option<String>,
    forward_keep: bool,
    /// The code made for what is to be scanned: what it says, and the
    /// code once it is made (off the window's thread).
    code: Option<(String, Option<Arc<qrcode::QrCode>>)>,
    /// The tab of the host's page asked for by name (`host:ID:TAB`),
    /// until the app has been asked for it.
    pub tab_wanted: Option<String>,
    /// The host's screens for its list to draw from, and the one chosen,
    /// kept by its name (a screen that stops goes down the list, and
    /// stays the one chosen).
    pub host_lines: Rc<Vec<ScreenLine>>,
    host_screens: ListModel,
    host_screen: Option<String>,
    /// Where a busy bar's block is, and its timer while the host is
    /// waited for.
    phase: f32,
    tick: Option<olo_kit::TimerId>,
    /// Local UI state for the host's Backups tab (reusing `olo-diskbackup-ui`).
    pub backup_sub_tab: usize,
    pub backup_drive_account: usize,
    backup_list: ListModel,
    backup_patterns: Option<Child<TextField>>,
    backup_add_path: Option<Child<TextField>>,
    backup_patterns_synced: (String, Vec<String>),
}

impl Default for Kept {
    fn default() -> Self {
        Kept {
            footer: None,
            choices: Default::default(),
            ports_list: ListModel::new(false),
            port: None,
            forward_port: None,
            forward_from: None,
            forward_keep: false,
            code: None,
            tab_wanted: None,
            host_lines: Rc::new(Vec::new()),
            host_screens: ListModel::new(false),
            host_screen: None,
            phase: 0.0,
            tick: None,
            backup_sub_tab: 0,
            backup_drive_account: 0,
            backup_list: ListModel::new(true),
            backup_patterns: None,
            backup_add_path: None,
            backup_patterns_synced: (String::new(), Vec::new()),
        }
    }
}

impl Kept {
    pub fn reset_host(&mut self) {
        self.choices = Default::default();
        self.host_screen = None;
        self.backup_list = ListModel::new(true);
        self.backup_sub_tab = 0;
        self.backup_drive_account = 0;
        self.backup_add_path = None;
        self.backup_patterns = None;
        self.backup_patterns_synced = Default::default();
    }

    /// The busy bar's step (`PanelMsg::RexTick`): a turn there and back
    /// in two seconds.
    pub fn ticked(&mut self) {
        self.phase += 0.05;
    }

    /// Nothing of a host is waited for in sight: its bar's timer ends.
    pub fn rest(&mut self, cx: &mut olo_kit::Cx<PanelView>) {
        if let Some(timer) = self.tick.take() {
            cx.cancel(timer);
        }
    }

    /// The code for `said`, made (`PanelMsg::RexCode`).
    pub fn code_made(&mut self, said: String, code: Option<Arc<qrcode::QrCode>>) {
        if self.code.as_ref().is_some_and(|(of, _)| *of == said) {
            self.code = Some((said, code));
        }
    }
}

pub(super) fn lit(light: olo_rex_manage::Light) -> olo_kit::widgets::Light {
    use olo_kit::widgets::Light;
    match light {
        olo_rex_manage::Light::On => Light::On,
        olo_rex_manage::Light::Waiting => Light::Waiting,
        olo_rex_manage::Light::Down => Light::Down,
        olo_rex_manage::Light::Off => Light::Off,
    }
}

/// A page with no Olo Rex Client to say it: so, and the way to one.
fn away(ui: &mut Ui, of: &'static str) {
    let state = EmptyState::new("Olo Rex Client isn’t running").icon("rex").detail(of).action("Open Olo Rex Client", |_, _| rex_live::open_the_app());
    // (From one place on every page, whatever the length of what it says:
    // its middle about a third of the way down the page. Centred in the
    // page, a detail of one line stood half a line under one of two, and
    // it moved as another section was chosen.)
    ui.add(div().w_full().flex_1().min_h(px(260.0)).pt(px(92.0)).child(div().w_full().child(state)));
}

/// What was last said of something asked from `page`, as a line: a
/// problem after a red light, in the page's own ink, with what went
/// wrong after it; a word of how it went, dimmer. None: nothing was.
fn said_line(page: Live) -> Option<Element> {
    let row = style::line_row(style::PLAIN_SIZE);
    match rex_live::said(page)? {
        Said::Problem(title, why) => {
            let whole = match why {
                Some(why) => format!("{} {why}", sentence(&title)),
                None => title,
            };
            Some(
                div()
                    .w_full()
                    .h(px(row))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::TIGHT))
                    .child(light(olo_kit::widgets::Light::Down))
                    .child(div().flex_1().min_w_0().child(StringView::new(whole).cut_words(true).height(row)))
                    .into_any_element(),
            )
        }
        Said::Word(text) => Some(div().w_full().child(StringView::new(text).dim(true).cut_words(true).height(row)).into_any_element()),
    }
}

/// A title as a sentence: ended with a stop, where it has none.
fn sentence(title: &str) -> String {
    let title = title.trim();
    if title.ends_with(['.', '!', '?', '…']) { title.to_owned() } else { format!("{title}.") }
}

/// The key the app knows the chosen host by.
fn key_of(selected: &Selection) -> &str {
    match selected {
        Selection::Local => "local",
        Selection::Host(id) => id,
    }
}

/// How the chosen host's connection stands, with Connect or Disconnect:
/// a line under its name and address, and what that means under it. No
/// box (the page is the hosts' alone: `rex::hosts`).
pub fn connection(ui: &mut Ui, st: &State) {
    let key = key_of(&st.selected).to_owned();
    let row = rex_live::hosts().and_then(|hosts| hosts.rows.into_iter().find(|h| h.key == key));
    let there = rex_live::there();
    // How it stands: its light and its word; Connect (or Disconnect) at
    // the line's end.
    let (lamp, state, meaning): (olo_kit::widgets::Light, SharedString, SharedString) = match (&row, there) {
        (Some(h), _) => (lit(h.light), h.state.clone().into(), h.trouble.clone().unwrap_or_else(|| h.line.clone()).into()),
        // (A host just added, with no address yet: the app has nothing
        // to say of it.)
        (None, true) => (olo_kit::widgets::Light::Off, words::of_text("Not connected"), words::of_text("Olo Rex Client connects to a host once it has an address.")),
        (None, false) => (olo_kit::widgets::Light::Off, words::of_text("Olo Rex Client isn’t running"), words::of_text("It holds the connections to your hosts. Open it to connect to them.")),
    };
    let disconnects = row.as_ref().is_some_and(|h| h.disconnects);
    let can = row.as_ref().is_some_and(|h| if h.disconnects { !h.local } else { h.connects });
    // (After a failure it is Try Again, as the button at the page's head
    // is: one thing to do, named one way on the page.)
    let failed = row.as_ref().is_some_and(|h| !h.disconnects && h.trouble.is_some());
    let wide = ["Connect", "Disconnect", "Try Again"].iter().map(|label| olo_kit::widgets::button_width(label, false)).fold(0.0_f32, f32::max);
    let button = if there {
        let host = key.clone();
        let label = if disconnects {
            "Disconnect"
        } else if failed {
            "Try Again"
        } else {
            "Connect"
        };
        Button::new(label).id("rex-host-connect").min_width(wide).enabled(ui.enabled() && can).on_click(move |_, _| {
            rex_live::ask(Live::Hosts, if disconnects { Do::Disconnect { host: host.clone() } } else { Do::Connect { host: host.clone() } });
        })
    } else {
        Button::new("Open Olo Rex Client").id("rex-open-app").on_click(|_, _| rex_live::open_the_app())
    };
    let line_row = style::line_row(style::PLAIN_SIZE);
    let stands = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(m::SPACING))
        .child(
            div().flex_1().min_w_0().flex().flex_row().items_center().gap(px(m::MARK_GAP)).child(light(lamp)).child(div().flex_1().min_w_0().child(StringView::new(state).cut(true).height(line_row))),
        )
        .child(button);
    // Under it, what that means, or how what was just asked went. (Two
    // lines' room always: a reason that takes both moves nothing under
    // it.)
    let under = match said_line(Live::Hosts) {
        Some(asked) => asked,
        None => StringView::new(meaning).size(style::DETAIL_SIZE).dim(true).wrap(true).into_any_element(),
    };
    let under = div().w_full().min_h(px(2.0 * style::line_row(style::DETAIL_SIZE))).child(under);
    ui.add(div().w_full().flex().flex_col().gap(px(m::TIGHT)).child(stands).child(under));
}

/// Preferences supplies the editable settings. Rex supplies the live sections.
pub fn host_page(ui: &mut Ui, st: &mut State, far: bool, settings: Vec<Element>) -> Element {
    let key = key_of(&st.selected).to_owned();
    let row = rex_live::hosts().and_then(|hosts| hosts.rows.into_iter().find(|h| h.key == key));
    if !far {
        rex_live::show_host(None, None);
    }
    let own = div().w_full().flex().flex_col().gap(px(m::STACK)).children(settings).into_any_element();
    let lead = Lead { page: own, section: st.detail.unwrap_or_default(), width: ui.width() - 2. * m::WINDOW_INSET };
    let said = if far { rex_live::host(&key) } else { Of::Nothing };
    let Of::Said(page) = said else {
        st.live.rest(ui.cx);
        // The head from what the pane itself knows of the host: its name
        // and address as they are set, and how its connection stands as
        // the app's list of hosts says it.
        let (name, address) = match st.selected.clone() {
            Selection::Local => (words::tr("This computer").to_owned(), String::new()),
            Selection::Host(id) => ui.s.rex.hosts.iter().find(|h| h.id == id).map_or_else(Default::default, |h| {
                let address = h.endpoint.strip_prefix("ssh://").unwrap_or(&h.endpoint).to_owned();
                if h.label.is_empty() { (address, String::new()) } else { (h.label.clone(), address) }
            }),
        };
        let other = matches!(said, Of::Other) || (far && rex_live::from_before_host_pages());
        let (lamp, state): (olo_kit::widgets::Light, String) = match (&row, rex_live::there(), other) {
            (_, true, true) => (olo_kit::widgets::Light::Down, words::tr("Olo Rex Client and Preferences are of different releases: open both again").into()),
            (Some(h), ..) => (lit(h.light), h.state.clone()),
            (None, true, _) => (olo_kit::widgets::Light::Off, words::tr("Not connected").into()),
            (None, false, _) => (olo_kit::widgets::Light::Off, words::tr("Olo Rex Client isn’t running").into()),
        };
        // Under the head, why there is no more to the page than its
        // settings (nothing where the two programs can't speak: the
        // head has said that).
        let why: Option<String> = match &st.selected {
            _ if other => None,
            Selection::Local => Some(words::tr("Olo runs on this computer: there is nothing to install on it.").into()),
            Selection::Host(_) if name.is_empty() => None,
            Selection::Host(_) => Some(olo_kit::tr!("What’s installed on {} isn’t known until it’s connected.", name)),
        };
        return host_panel::render_plain_host(name, lamp, state, &address, why, lead);
    };

    // The host's screens for the Screens tab's list to draw from; the one
    // chosen kept by its name.
    st.live.host_lines = Rc::new(host_panel::screen_lines(&page.stands, &page.shown));
    let chosen = st.live.host_screen.as_ref().and_then(|name| st.live.host_lines.iter().position(|l| &l.row.name == name));
    if chosen.is_none() {
        st.live.host_screen = None;
    }
    if st.live.host_screens.state().single() != chosen {
        match chosen {
            Some(i) => st.live.host_screens.state_mut().select(i),
            None => st.live.host_screens.state_mut().selected.clear(),
        }
    }
    // (The busy bar's timer, as the app's window had it: begun with a
    // wait for root's look at the host or a change of its settings, and
    // ended with it.)
    use olo_rex_panels::records::Stage;
    let waited_for = st.detail == Some(6) && matches!(page.tweaks.as_ref().map(|t| &t.stage), Some(Stage::Looking | Stage::Working { .. }));
    match (waited_for, st.live.tick) {
        (true, None) => {
            st.live.phase = 0.0;
            st.live.tick = Some(ui.cx.every(std::time::Duration::from_millis(100), || crate::PanelMsg::RexTick));
        }
        (false, Some(_)) => st.live.rest(ui.cx),
        _ => {}
    }
    let asked: Rc<dyn Fn(&HostDo, &mut olo_kit::WindowCx)> = Rc::new(ui.on_view(|v: &mut PanelView, what: &HostDo, cx| host_do(v, what, cx)));
    let chose = ui.on_view(|v: &mut PanelView, _: &(), cx| {
        if let panel::State::Rex(st) = &mut v.state {
            let row = st.live.host_screens.state().single();
            st.live.host_screen = row.and_then(|i| st.live.host_lines.get(i)).map(|l| l.row.name.clone());
            cx.notify();
        }
    });
    let (lines, list, for_list) = (st.live.host_lines.clone(), st.live.host_screens.clone(), asked.clone());
    let screens = if lead.section == 5 { host_panel::screens_section(ui.cx, &list, &lines, &page.stands, &page.shown, page.live, move |what, cx| for_list(what, cx), chose) } else { None };
    let backups = if lead.section == 7 {
        // Lazily initialize Backups tab text inputs and keep custom exclude patterns
        // in sync when switching hosts or receiving an updated settings snapshot.
        if st.live.backup_patterns.is_none() {
            let f = olo_kit::widgets::text_field(ui.cx, |f| f.name("Also leave out").hint("*.tmp, ~/scratch, **/cache"));
            ui.cx.subscribe(&f, |v: &mut PanelView, e: &TextFieldEvent, cx| {
                if matches!(e, TextFieldEvent::Changed)
                    && let panel::State::Rex(st) = &mut v.state
                    && let Some(field) = &st.live.backup_patterns
                {
                    let patterns: Vec<String> = field.read(cx).text().split(',').map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect();
                    let key = key_of(&st.selected).to_owned();
                    if st.live.backup_patterns_synced != (key.clone(), patterns.clone()) {
                        st.live.backup_patterns_synced = (key, patterns.clone());
                        rex_live::host_do(&HostDo::Backup(olo_diskbackup_ui::BackupAct::SetExcludes { patterns }));
                    }
                }
            });
            st.live.backup_patterns = Some(f);
        }
        if st.live.backup_add_path.is_none() {
            let f = olo_kit::widgets::text_field(ui.cx, |f| f.name("Folder path").hint("~/projects or /etc"));
            ui.cx.subscribe(&f, |v: &mut PanelView, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Changed => cx.notify(),
                TextFieldEvent::Entered => {
                    if let panel::State::Rex(st) = &mut v.state
                        && let Some(field) = &st.live.backup_add_path
                    {
                        let path = field.read(cx).text().trim().to_owned();
                        if !path.is_empty() {
                            field.update(cx, |f, cx| f.set_text(String::new(), cx));
                            rex_live::host_do(&HostDo::Backup(olo_diskbackup_ui::BackupAct::AddPath { path }));
                            cx.notify();
                        }
                    }
                }
                TextFieldEvent::Typed(_) => {}
            });
            st.live.backup_add_path = Some(f);
        }
        if let Some(view) = page.backup_page.as_ref().and_then(|bp| bp.view.as_ref()) {
            let desired = (key.clone(), view.settings.excludes.clone());
            if st.live.backup_patterns_synced != desired {
                st.live.backup_patterns_synced = desired;
                if let Some(field) = &st.live.backup_patterns {
                    let text = view.settings.excludes.join(", ");
                    field.update(ui.cx, |f, cx| f.set_text(text, cx));
                }
            }
        }
        let on_backup_sub: host_panel::OnIndex = Rc::new(ui.on_view(|v: &mut PanelView, i: &usize, cx| {
            if let panel::State::Rex(st) = &mut v.state {
                st.live.backup_sub_tab = *i;
                cx.notify();
            }
        }));
        let on_backup_acct: host_panel::OnIndex = Rc::new(ui.on_view(|v: &mut PanelView, i: &usize, cx| {
            if let panel::State::Rex(st) = &mut v.state {
                st.live.backup_drive_account = *i;
                cx.notify();
            }
        }));
        let on_backup_sel: host_panel::OnUnit = Rc::new(ui.on_view(|_: &mut PanelView, _: &(), cx| cx.notify()));
        let for_backups = asked.clone();
        if let (Some(patterns), Some(add_path)) = (&st.live.backup_patterns, &st.live.backup_add_path) {
            let backup_ui = BackupPanelState {
                sub_tab: st.live.backup_sub_tab,
                drive_account: st.live.backup_drive_account,
                backups_list: &st.live.backup_list,
                patterns,
                add_path,
                on_sub_tab: on_backup_sub,
                on_drive_account: on_backup_acct,
                on_select_backup: on_backup_sel,
            };
            Some(host_panel::backups_section(ui.cx, &page.stands, lead.width, page.backup_page.as_ref(), &backup_ui, move |what, cx| for_backups(what, cx)))
        } else {
            None
        }
    } else {
        None
    };
    let (body, footer) =
        host_panel::render_host_panel(ui.cx, &mut st.live.choices, &page.stands, &page.shown, page.managed, screens, page.tweaks.as_ref(), backups, st.live.phase, lead, move |what, cx| {
            asked(what, cx)
        });
    st.live.footer = Some(footer);
    body
}

/// What a button of a host's page asks: what is this window's own to do
/// done here (which tab shows, what is copied, a question put first, the
/// host's Rex server in its window), the rest asked of the app.
fn host_do(v: &mut PanelView, what: &HostDo, cx: &mut olo_kit::Cx<PanelView>) {
    let panel::State::Rex(st) = &mut v.state else { return };
    let key = key_of(&st.selected).to_owned();
    match what {
        HostDo::Tab(i) => st.open(*i + 2),
        HostDo::Permissions => st.open(1),
        HostDo::Copy(text) => olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(text.clone())),
        HostDo::Server => crate::rex_server::open(&key, false),
        HostDo::UpdateServer => crate::rex_server::open(&key, true),
        // (Its account and its move to another host: windows of this
        // pane's own.)
        HostDo::Account => crate::rex_windows::open_account(&key),
        HostDo::Move => crate::rex_windows::open_move(Some(&key)),
        // (Olo Passwords has the keys: opened from here, where the
        // person is.)
        HostDo::Tweak(olo_rex_panels::server_panel::ServerDo::OpenPasswords) => {
            let _ = olo_xdg::spawn_detached("olo-passwords");
        }
        HostDo::StopKept(there, true) => {
            let name = match rex_live::host(&key) {
                Of::Said(page) => page.shown.name.clone(),
                _ => String::new(),
            };
            let leaf = there.trim_end_matches('/').rsplit('/').next().unwrap_or(there).to_owned();
            let message = olo_kit::tr!("{} will stop keeping “{}” in step. Both copies stay where they are.", name, leaf).to_string();
            let there = there.clone();
            let _ = olo_kit::widgets::open_alert(cx, "Olo Rex Client", "network", &message, &["Cancel", "Forget"], move |choice, _| {
                if *choice == Some(1) {
                    rex_live::host_do(&HostDo::StopKept(there.clone(), false));
                }
            });
        }
        HostDo::Backup(act) => {
            use olo_diskbackup_ui::{BackupAct, words as db_words};
            match act {
                BackupAct::OpenIntegrations => {
                    crate::prefs().handle_args(&["integrations".to_owned()]);
                }
                BackupAct::OpenRestore => crate::rex_windows::open_backup_restore(&key),
                BackupAct::ShowTarget => {
                    if let Of::Said(page) = rex_live::host(&key)
                        && let Some(olo_protocol::diskbackup::Target::GoogleDrive { folder, .. }) = page.backup_page.as_ref().and_then(|bp| bp.view.as_ref()).map(|v| &v.settings.target)
                    {
                        let _ = olo_xdg::open::open(&olo_xdg::open::Target::Url(format!("https://drive.google.com/drive/folders/{folder}")));
                    } else {
                        rex_live::host_do(what);
                    }
                }
                BackupAct::AddPath { .. } => {
                    if let Some(field) = &st.live.backup_add_path {
                        field.update(cx, |f, cx| f.set_text(String::new(), cx));
                    }
                    rex_live::host_do(what);
                }
                BackupAct::AskDelete { snapshots, unfinished } => {
                    let sent = match rex_live::host(&key) {
                        Of::Said(page) => page.backup_page.as_ref().and_then(|bp| bp.view.as_ref()).and_then(|v| v.state.unfinished.as_ref()).map_or(0, |u| u.sent),
                        _ => 0,
                    };
                    let msg = db_words::delete_confirm_message(snapshots.len(), *unfinished, sent);
                    let (snaps, unfin) = (snapshots.clone(), *unfinished);
                    let _ = olo_kit::widgets::open_alert(cx, "Delete Backups", "diskbackup", &msg, &["Cancel", "Delete"], move |choice, _| {
                        if *choice == Some(1) {
                            rex_live::host_do(&HostDo::Backup(BackupAct::Delete { snapshots: snaps.clone(), unfinished: unfin }));
                        }
                    });
                }
                BackupAct::AskValidateFull { snapshots } => {
                    let (size_bytes, target) = match rex_live::host(&key) {
                        Of::Said(page) => {
                            page.backup_page.as_ref().and_then(|bp| bp.view.as_ref()).map(|v| (v.state.size, v.settings.target.clone())).unwrap_or((None, olo_protocol::diskbackup::Target::None))
                        }
                        _ => (None, olo_protocol::diskbackup::Target::None),
                    };
                    let msg = db_words::validate_full_confirm_message(snapshots.len(), size_bytes, &target);
                    let snaps = snapshots.clone();
                    let _ = olo_kit::widgets::open_alert(cx, "Validate Fully", "diskbackup", &msg, &["Cancel", "Validate Fully"], move |choice, _| {
                        if *choice == Some(1) {
                            rex_live::host_do(&HostDo::Backup(BackupAct::Validate { snapshots: snaps.clone(), full: true }));
                        }
                    });
                }
                BackupAct::AskEraseAll => {
                    let (target, automatic) = match rex_live::host(&key) {
                        Of::Said(page) => page
                            .backup_page
                            .as_ref()
                            .and_then(|bp| bp.view.as_ref())
                            .map(|v| (v.settings.target.clone(), v.settings.automatic))
                            .unwrap_or((olo_protocol::diskbackup::Target::None, true)),
                        _ => (olo_protocol::diskbackup::Target::None, true),
                    };
                    let msg = db_words::erase_all_confirm_message(&target, automatic);
                    let _ = olo_kit::widgets::open_alert(cx, "Erase All Backups", "diskbackup", &msg, &["Cancel", "Erase All"], move |choice, _| {
                        if *choice == Some(1) {
                            rex_live::host_do(&HostDo::Backup(BackupAct::EraseAll));
                        }
                    });
                }
                BackupAct::AskDisconnectDrive => {
                    let (account, host_name) = match rex_live::host(&key) {
                        Of::Said(page) => (
                            match page.backup_page.as_ref().and_then(|bp| bp.view.as_ref()).map(|v| &v.settings.target) {
                                Some(olo_protocol::diskbackup::Target::GoogleDrive { account, .. }) => account.clone(),
                                _ => String::new(),
                            },
                            Some(page.shown.name.clone()),
                        ),
                        _ => (String::new(), None),
                    };
                    let msg = db_words::disconnect_confirm_message(&account, host_name.as_deref());
                    let _ = olo_kit::widgets::open_alert(cx, "Disconnect Google Drive", "diskbackup", &msg, &["Cancel", "Disconnect"], move |choice, _| {
                        if *choice == Some(1) {
                            rex_live::host_do(&HostDo::Backup(BackupAct::DisconnectDrive));
                        }
                    });
                }
                BackupAct::AskRemoveService => {
                    let name = match rex_live::host(&key) {
                        Of::Said(page) => page.shown.name.clone(),
                        _ => key.clone(),
                    };
                    let msg = olo_kit::tr!("Remove the backup service and its credentials from {}? Backups already in Google Drive will not be deleted.", name);
                    let _ = olo_kit::widgets::open_alert(cx, "Remove Backup Service", "diskbackup", &msg, &["Cancel", "Remove"], move |choice, _| {
                        if *choice == Some(1) {
                            rex_live::host_do(&HostDo::Backup(BackupAct::RemoveService));
                        }
                    });
                }
                _ => rex_live::host_do(what),
            }
        }
        what => rex_live::host_do(what),
    }
    cx.notify();
}

/// The widths of the ports' columns but the host's, which has the rest.
const PORT: f32 = 46.0;
const HERE: f32 = 50.0;
const PROGRAM: f32 = 70.0;
const MADE_BY: f32 = 64.0;
const KEPT: f32 = 40.0;
const STATUS: f32 = 146.0;

/// A tick, centred in a cell: the forward is kept.
fn kept_cell(g: &mut olo_kit::Painter, cell: &mut olo_kit::widgets::Cell) {
    let c = cell.bounds.center();
    let s = g.scale_factor();
    let sw = px((style::line_pixels(s) * 1.5) / s);
    let mut pb = olo_kit::PathBuilder::stroke(sw);
    pb.move_to(point(c.x - px(4.0), c.y + px(0.2)));
    pb.line_to(point(c.x - px(1.2), c.y + px(3.0)));
    pb.line_to(point(c.x + px(4.2), c.y - px(3.2)));
    if let Ok(path) = pb.build() {
        g.paint_path(path, cell.text_color);
    }
    cell.say(words::tr("Kept").to_owned());
}

/// A light and the words beside it, in a list's cell. (The kit's light,
/// with its shapes: a ring for one that waits, a square for one that is
/// down, so neither is told from the one on by its hue alone.)
pub fn lit_cell(g: &mut olo_kit::Painter, cell: &mut olo_kit::widgets::Cell, lamp: olo_kit::widgets::Light, said: &str) {
    let b = cell.bounds;
    olo_kit::widgets::paint_light(g, point(b.left() + px(m::CELL_INSET + LIGHT / 2.0), b.center().y), LIGHT, lamp);
    let x = b.left() + px(m::CELL_INSET + LIGHT + m::TIGHT);
    style::label_fit(g, x, b.center().y, style::Align::Left, said.to_owned(), style::PLAIN_SIZE, style::ui_font(olo_kit::FontWeight::NORMAL), cell.text_color, b.right() - px(m::CELL_INSET) - x);
    cell.say(said.to_owned());
}

/// The ports: those forwarded here and those programs in the panes
/// listen on, as a list, with Stop, Keep and Open for the one chosen;
/// and a port of another host forwarded here, under it.
pub fn ports(ui: &mut Ui, st: &mut State) {
    rex_live::showing(&[Live::Ports]);
    if !rex_live::there() {
        return away(ui, "It holds the connections to your hosts. Open it to see the ports forwarded here, and to forward one.");
    }
    let said = rex_live::ports().unwrap_or_default();
    let rows: Rc<Vec<PortRow>> = Rc::new(said.rows);
    // The one chosen kept by what it is.
    let chosen = st.live.port.as_ref().and_then(|kind| rows.iter().position(|p| &p.kind == kind));
    if chosen.is_none() {
        st.live.port = None;
    }
    if st.live.ports_list.state().single() != chosen {
        match chosen {
            Some(i) => st.live.ports_list.state_mut().select(i),
            None => st.live.ports_list.state_mut().selected.clear(),
        }
    }
    // (The host's column has what the others leave, inside the list's
    // rim and beside its scroll bar: a point more and the list scrolled
    // sideways.)
    // (And the others are no narrower than their titles in the person's
    // language: "Programm", "Erstellt von" and "Behalten" were cut.)
    let inside = ui.width() - 2.0 * m::WINDOW_INSET;
    let mut columns = vec![
        Column::new("Port", PORT).right().fits_title(),
        Column::new("Here", HERE).right().fits_title(),
        Column::new("Program", PROGRAM).fits_title(),
        Column::new("Made by", MADE_BY).fits_title(),
        Column::new("Kept", KEPT).center().fits_title(),
        Column::new("Status", STATUS).fits_title(),
    ];
    let mut visible = vec![0, 1, 2, 4, 5, 6];
    let available = inside - olo_kit::widgets::SCROLL_BAR - 2.0 * list_rim(ui) - 2.;
    for redundant in [4, 5, 2] {
        if columns.iter().map(|c| c.width).sum::<f32>() + 100. <= available {
            break;
        }
        if let Some(i) = visible.iter().position(|c| *c == redundant) {
            visible.remove(i);
            columns.remove(i);
        }
    }
    let others: f32 = columns.iter().map(|c| c.width).sum();
    let host = (inside - others - olo_kit::widgets::SCROLL_BAR - 2.0 * list_rim(ui) - 2.0).floor().max(60.0);
    let at = visible.partition_point(|c| *c < 3);
    visible.insert(at, 3);
    columns.insert(at, Column::new("Host", host));
    let (cells, keys, picked) = (rows.clone(), rows.clone(), rows.clone());
    let list = ColumnListView::new(ui.cx, "rex-ports", &st.live.ports_list, columns, rows.len(), move |_: &PanelView, cell, g| {
        let Some(p) = cells.get(cell.row) else { return };
        let dash = |cell: &mut olo_kit::widgets::Cell, g: &mut olo_kit::Painter| {
            let ink = if cell.selected { cell.text_color } else { style::secondary_text(&theme::palette()) };
            cell.text_with(g, "–", style::ui_font(olo_kit::FontWeight::NORMAL), ink)
        };
        match visible[cell.column] {
            0 => cell.text(g, p.port.clone()),
            1 if p.here.is_empty() => dash(cell, g),
            1 => cell.text(g, p.here.clone()),
            2 if p.program.is_empty() => dash(cell, g),
            2 => cell.text(g, p.program.clone()),
            3 => cell.text(g, p.host.clone()),
            // (Empty for a port only listened on: nobody made it.)
            4 if p.made.is_empty() => {}
            4 => cell.text(g, p.made.clone()),
            5 if p.kept => kept_cell(g, cell),
            5 => {}
            _ => lit_cell(g, cell, lit(p.light), &p.state),
        }
    })
    .row_key(move |_: &PanelView, row| keys.get(row).map_or(0, |p| style::key((&p.port, &p.here, &p.program, &p.host, &p.made, p.kept, p.light, &p.state))))
    .empty_text("No programs in the panes are listening on ports, and none is forwarded here.")
    .on_select(ui.on_view(move |v, _: &(), cx| {
        if let panel::State::Rex(st) = &mut v.state {
            st.live.port = st.live.ports_list.state().single().and_then(|i| picked.get(i)).map(|p| p.kind.clone());
            rex_live::forget(Live::Ports);
            cx.notify();
        }
    }));
    // (As tall as the page lets it, five rows at least: what is under
    // it keeps to the page's foot.)
    let least = px(olo_kit::widgets::list_height(5, m::LIST_ROW, true));
    ui.add(div().w_full().flex_1().min_h(least).flex().flex_col().child(div().flex_1().min_h_0().child(list)));

    // What is done to the one chosen.
    let port = chosen.and_then(|i| rows.get(i));
    let stop = port.and_then(|p| match &p.kind {
        PortKind::Forwarded { id, failed, .. } => Some((id.clone(), *failed)),
        PortKind::Listening { .. } => None,
    });
    // (A forward that couldn't come back isn't running: removed, not stopped.)
    let stop_words = if stop.as_ref().is_some_and(|(_, failed)| *failed) { "Remove" } else { "Stop" };
    let stop_id = stop.map(|(id, _)| id);
    let stops = stop_id.is_some();
    let keep_id = stop_id.clone();
    let kept = port.is_some_and(|p| p.kept);
    // (Open: a port here is opened; another host's is forwarded here
    // first, and one already forwarded is opened where it is here.)
    let opens = port.is_some_and(|p| match p.kind {
        PortKind::Forwarded { local_port, failed, .. } => !failed && local_port > 0,
        PortKind::Listening { .. } => true,
    });
    let open_kind = port.map(|p| p.kind.clone());
    let wide = ["Stop", "Remove", "Open"].iter().map(|label| olo_kit::widgets::button_width(label, false)).fold(0.0_f32, f32::max);
    let enabled = ui.enabled();
    ui.add(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::SPACING))
            .child(CheckBox::new("Keep when Olo Rex Client restarts", kept).enabled(enabled && stops).on_toggle(move |keep, _| {
                if let Some(id) = &keep_id {
                    rex_live::ask(Live::Ports, Do::KeepForward { id: id.clone(), keep: *keep });
                }
            }))
            .child(div().flex_1())
            .child(Button::new(stop_words).id("rex-port-stop").min_width(wide).enabled(enabled && stops).on_click(move |_, _| {
                if let Some(id) = &stop_id {
                    rex_live::ask(Live::Ports, Do::StopForward { id: id.clone() });
                }
            }))
            .child(Button::new("Open").id("rex-port-open").min_width(wide).enabled(enabled && opens).on_click(move |_, _| {
                if let Some(kind) = &open_kind {
                    rex_live::ask(Live::Ports, Do::OpenPort(kind.clone()));
                }
            })),
    );
    // Keep room for the selected port or the last error.
    let row = style::line_row(style::PLAIN_SIZE);
    let line = match (said_line(Live::Ports), port.and_then(|p| p.trouble.clone()), port) {
        (Some(asked), ..) => asked,
        (None, Some(why), _) => div()
            .w_full()
            .min_h(px(row))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .child(light(olo_kit::widgets::Light::Down))
            .child(div().flex_1().min_w_0().child(StringView::new(why).wrap(true)))
            .into_any_element(),
        (None, None, Some(p)) => StringView::new(p.line.clone()).dim(true).wrap(true).into_any_element(),
        (None, None, None) => StringView::new("Choose a port to open it, or a forward to stop or keep it.").dim(true).wrap(true).into_any_element(),
    };
    ui.add(div().w_full().min_h(px(row)).child(line));

    forward(ui, st, &said.from);
}

/// A port of another host forwarded here: which port, of which host,
/// whether it is kept.
fn forward(ui: &mut Ui, st: &mut State, from: &[(String, String)]) {
    if st.live.forward_port.is_none() {
        st.live.forward_port = Some(crate::form::text_field(ui.cx, |f| f.name("Port").hint(8080.to_string())));
    }
    let Some(field) = st.live.forward_port.as_ref() else { return };
    let chosen = st.live.forward_from.as_ref().and_then(|key| from.iter().position(|(k, _)| k == key)).unwrap_or(0);
    let typed = field.read(ui.cx).text().trim().parse::<u16>().ok().filter(|port| *port > 0);
    let keep = st.live.forward_keep;
    let can = !from.is_empty();
    let divider = crate::form::divider_for(&["Port:", "From:"]);
    let keys: Vec<String> = from.iter().map(|(key, _)| key.clone()).collect();
    let names: Vec<SharedString> = if can { from.iter().map(|(_, name)| name.clone().into()).collect() } else { vec![words::of_text("No host with a session")] };
    let on_from = ui.on_view(move |v, i: &usize, cx| {
        if let panel::State::Rex(st) = &mut v.state {
            st.live.forward_from = keys.get(*i).cloned();
            cx.notify();
        }
    });
    let on_keep = ui.on_view(|v, keep: &bool, cx| {
        if let panel::State::Rex(st) = &mut v.state {
            st.live.forward_keep = *keep;
            cx.notify();
        }
    });
    let host = from.get(chosen).map(|(key, _)| key.clone());
    let on_forward = ui.on_click_view(move |v, cx| {
        if let (Some(host), Some(port), panel::State::Rex(st)) = (&host, typed, &v.state) {
            rex_live::ask(Live::Ports, Do::Forward { host: host.clone(), port, keep });
            if let Some(field) = &st.live.forward_port {
                field.update(cx, |f, cx| f.set_text(String::new(), cx));
            }
        }
    });
    let enabled = ui.enabled();
    ui.bbox("Forward a Port", |ui| {
        ui.enabled_if(can, |ui| {
            let port = TextControl::new(ui.cx, field).label("Port:").divider(divider).width(divider + 96.0);
            let menu = MenuField::new("rex-forward-from", names, chosen).label("From:").divider(divider).enabled(enabled && can).on_change(on_from);
            ui.add(menu);
            ui.add(port);
            ui.add(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SPACING))
                    .child(div().pl(px(divider)).flex_1().min_w_0().child(CheckBox::new("Keep when Olo Rex Client restarts", keep).enabled(enabled && can).on_toggle(on_keep)))
                    .child(Button::new("Forward Port").id("rex-forward").enabled(enabled && can && typed.is_some()).on_click(on_forward)),
            );
        });
        ui.note(if can {
            "Olo Rex Client picks a free port on this computer. A forward that is kept is set up again whenever its host reconnects."
        } else {
            "A port is forwarded from a host other than this computer, through a session there: connect to one and open a session first."
        });
    });
}

/// The inset from a list's outside edge to its first row.
fn list_rim(ui: &Ui) -> f32 {
    let scale = ui.cx.scale_factor();
    2.0 * style::line_pixels(scale) / scale
}

/// The side of the code to scan, in points.
const CODE: f32 = 144.0;

fn code_drawn(said: &str, code: Arc<qrcode::QrCode>, side: f32) -> Element {
    canvas(move |g, b| {
        let p = theme::palette();
        style::fill_rect(g, b, style::c([255, 255, 255, 255]));
        style::sunken(g, b, &p, false);
        let w = code.width();
        let avail = f32::from(b.size.width).min(f32::from(b.size.height)) - 4.0;
        let scale = g.scale_factor();
        let cell = ((avail / (w + 8) as f32) * scale).floor().max(1.0) / scale;
        let total = cell * w as f32;
        let ox = f32::from(b.left()) + ((f32::from(b.size.width) - total) / 2.0 * scale).round() / scale;
        let oy = f32::from(b.top()) + ((f32::from(b.size.height) - total) / 2.0 * scale).round() / scale;
        let dark = style::c([0, 0, 0, 255]);
        for y in 0..w {
            for x in 0..w {
                if code[(x, y)] == qrcode::Color::Dark {
                    g.paint_quad(olo_kit::fill(Bounds::new(point(px(ox + x as f32 * cell), px(oy + y as f32 * cell)), size(px(cell), px(cell))), dark));
                }
            }
        }
    })
    .paint_key(style::key(said))
    .w(px(side))
    .h(px(side))
}

/// Where a code will be: its three corner marks, faintly, so that it
/// reads as a place for one and not as something that failed to draw.
fn code_place(side: f32) -> Element {
    canvas(move |g, b| {
        let p = theme::palette();
        style::fill_rect(g, b, style::shade(&p, p.panel_background, 1.04));
        style::sunken(g, b, &p, false);
        let scale = g.scale_factor();
        // 25 cells a side with 4 of quiet around, each a whole number of device pixels.
        let cell = ((side - 4.0) / 33.0 * scale).floor().max(1.0) / scale;
        let (ox, oy) = (f32::from(b.left()) + ((side - cell * 25.0) / 2.0 * scale).round() / scale, f32::from(b.top()) + ((side - cell * 25.0) / 2.0 * scale).round() / scale);
        let ink = style::c(p.panel_text).opacity(0.16);
        let ground = style::shade(&p, p.panel_background, 1.04);
        let square = |g: &mut olo_kit::Painter, x: f32, y: f32, cells: f32, color| {
            g.paint_quad(olo_kit::fill(Bounds::new(point(px(ox + x * cell), px(oy + y * cell)), size(px(cells * cell), px(cells * cell))), color))
        };
        for (x, y) in [(0.0, 0.0), (18.0, 0.0), (0.0, 18.0)] {
            square(g, x, y, 7.0, ink);
            square(g, x + 1.0, y + 1.0, 5.0, ground);
            square(g, x + 2.0, y + 2.0, 3.0, ink);
        }
    })
    .paint_key(style::key("no-code"))
    .w(px(side))
    .h(px(side))
}

/// Remote access: this computer's Rex server reached over Tailscale, and
/// what that takes at each step, in one group that keeps its place and
/// size whatever the state: a sign-in (the page opened here, or its code
/// scanned), then a device paired (the server's address as a code for
/// the phone, or copied for another computer).
pub fn access(ui: &mut Ui, st: &mut State) {
    rex_live::showing(&[Live::Access]);
    if !rex_live::there() {
        return away(ui, "It runs this computer’s Rex server. Open it to let your other devices reach these sessions.");
    }
    let said = rex_live::access().unwrap_or_default();
    // The code for what is to be scanned, made once, off this thread.
    let wanted = said.step.code().map(str::to_owned);
    if st.live.code.as_ref().map(|(of, _)| of) != wanted.as_ref() {
        st.live.code = wanted.clone().map(|of| (of, None));
        if let Some(of) = wanted {
            ui.cx.work(
                move || {
                    let code = qrcode::QrCode::new(of.as_bytes()).ok().map(Arc::new);
                    (of, code)
                },
                |(of, code)| crate::PanelMsg::RexCode(of, code),
            );
        }
    }
    let enabled = ui.enabled();
    let check = CheckBox::new("Let your other devices reach this computer’s sessions over Tailscale", said.on)
        .enabled(enabled && said.known)
        .on_toggle(|on, _| rex_live::ask(Live::Access, Do::Tailscale(if *on { Tailscale::Enable } else { Tailscale::Disable })));
    // Under the check, in line with its words: how it stands, or what
    // just went wrong with it. One line's room always.
    let line = match said_line(Live::Access) {
        Some(asked) => asked,
        None => div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::MARK_GAP))
            .child(light(lit(said.light)))
            .child(div().flex_1().min_w_0().child(StringView::new(said.stands.clone()).dim(true).wrap(true)))
            .into_any_element(),
    };
    let stands = div().w_full().pl(px(m::MARK_SIZE + m::MARK_GAP)).min_h(px(olo_kit::widgets::TextView::line_height())).child(line);
    ui.add(div().w_full().flex().flex_col().gap(px(m::TIGHT)).child(check).child(stands));

    let (title, says, address, button): (&'static str, &'static str, Option<String>, Option<Element>) = match &said.step {
        Step::Off => {
            ui.note("Turn on remote access, then scan the code with Rex on your phone.");
            return;
        }
        Step::SignIn(link) => {
            let button = match link {
                Some(page) => {
                    let page = page.clone();
                    Button::new("Open Sign-In Page").id("rex-access-signin").enabled(enabled).on_click(move |_, _| rex_live::ask(Live::Access, Do::Tailscale(Tailscale::OpenLink(page.clone()))))
                }
                None => Button::new("Sign In to Tailscale…").id("rex-access-signin").enabled(enabled).on_click(|_, _| rex_live::ask(Live::Access, Do::Tailscale(Tailscale::Login))),
            };
            (
                "Sign In to Tailscale",
                "Open the sign-in page on this computer, or scan the code with your phone. After you sign in, this page shows the pairing code.",
                None,
                Some(button.into_any_element()),
            )
        }
        Step::Pair(url) => {
            let copy = url.clone();
            (
                "Pair a Device",
                "Scan the code with Rex on your phone, or use this address in Rex on another computer:",
                Some(url.clone()),
                Some(Button::new("Copy Address").id("rex-access-copy").on_click(move |_, _| olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(copy.clone()))).into_any_element()),
            )
        }
    };
    let well = match &st.live.code {
        Some((of, Some(code))) => code_drawn(of, code.clone(), CODE),
        _ => code_place(CODE),
    };
    // Beside the code, from its top: what to do, the address, the button.
    let beside = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(m::SPACING))
        .child(StringView::new(says).wrap(true))
        // (The address is a value, not more of the sentence: bold, on a
        // line the height of the text's own.)
        .children(address.map(|a| div().w_full().child(StringView::new(a).bold(true).cut(true).height(m::LABEL_ROW))))
        .children(button);
    let group = div().w_full().flex().flex_row().items_start().gap(px(m::SECTION)).child(div().flex_shrink_0().child(well)).child(beside);
    ui.add(BBox::new(title).child(group));
}

/// What the app and this computer's own server are, a row each, and the
/// two texts that are copied whole.
pub fn diagnostics(ui: &mut Ui) {
    rex_live::showing(&[Live::Diagnostics]);
    if !rex_live::there() {
        return away(ui, "Open it to see what it and this computer’s Rex server are.");
    }
    let said = rex_live::diagnostics().unwrap_or_default();
    let label = said
        .rows
        .iter()
        .map(|(label, _)| f32::from(style::text_width(SharedString::from(label.clone()), style::PLAIN_SIZE, style::ui_font(olo_kit::FontWeight::NORMAL))))
        .fold(64.0_f32, f32::max)
        .ceil();
    let mut grid = div().flex().flex_col().gap(px(4.0)).w_full();
    for (name, value) in said.rows {
        grid = grid.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::SPACING))
                .child(div().w(px(label)).flex_shrink_0().flex().flex_row().justify_end().child(StringView::new(name).dim(true)))
                .child(div().flex_1().min_w_0().child(StringView::new(value).cut(true))),
        );
    }
    ui.bbox("Olo Rex Client and Its Server", |ui| ui.add(grid));
    let (version, debug) = (said.version_info, said.debug_info);
    ui.add(
        div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(m::SPACING))
            .child(Button::new("Copy Version Info").id("rex-copy-version").on_click(move |_, _| olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(version.clone()))))
            .child(Button::new("Copy Debug Info").id("rex-copy-debug").on_click(move |_, _| olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(debug.clone())))),
    );
}
