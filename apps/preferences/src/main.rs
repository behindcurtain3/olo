//! Preferences: one small window per panel, as BeOS had a preference app
//! per area, all in one process. `olo-preferences <panel>` opens a panel
//! (Deskbar's Preferences menu does this); with no argument a launcher
//! window lists them all.
//!
//! Settings that live in app_server (appearance, keyboard, touchpad,
//! workspaces, displays) are read and written over its IPC: a watcher
//! thread keeps our copy current and a writer thread sends changes,
//! newest first, so dragging a slider never blocks the UI.
//!
//! Each window is a view on a looper of its own (olo-kit). What they
//! share (the settings, the displays, the undo history, which windows
//! are open) is [`Prefs`], behind a lock ([`prefs`]): a window's view
//! takes it to say what it shows and to change a setting, never while
//! it's held, and lets go before it calls the kit.

mod about;
mod ai;
mod airplay;
mod airpods;
mod appearance;
mod backup;

#[cfg(test)]
#[path = "../../../tools/dev/test_language.rs"]
mod test_language;

mod bluetooth;
mod caldav;
mod camera;
mod chrome;
mod complete;
mod datetime;
mod default_apps;
mod deskbar;
mod display;
mod face_unlock;
mod fastmail;
mod form;
mod google;
mod hot_corners;
mod imap;
mod imap_dialog;
mod integrations;
mod keyboard;
mod language;
#[cfg(test)]
mod lint;
mod network;
mod notifications;
mod palm_trainer;
mod panel;
mod performance;
mod phone;
mod power;
mod rex;
mod rex_hosts;
mod rex_live;
mod rex_server;
mod rex_windows;
mod screensaver;
mod security;
mod security_keys;
mod server;
mod services;
mod shortcuts;
mod sound;
mod telegram;
mod term_look;
mod terminal;
mod themes;
mod touchid;
mod touchpad;
mod tracker;
mod typing_tutor;
mod undo;
mod voice_try;
mod windows;
mod workspaces;

use std::{
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use olo_kit::{
    Bounds, Cx, Element, FontWeight, InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _, Styled as _, View, WindowHandle, WindowOptions, canvas, div, fill, icons,
    instance::{self, Launch},
    metrics as m, point, px, size, style, theme,
};
use olo_protocol::{OutputInfo, PowerStatus, Settings};

use form::Fields;
use panel::Panel;

const APP_ID: &str = "olo.preferences";

pub enum Msg {
    Refused(server::Refusal),
    Settings(Box<Settings>),
    Outputs(Vec<OutputInfo>),
    Power(PowerStatus),
    /// Something a panel shows changed (it reads it from the server).
    Redraw,
}

/// The settings, app_server's displays and power state, and the windows.
pub struct Prefs {
    pub settings: Option<Settings>,
    pub fonts: Option<Result<Arc<[olo_kit::SharedString]>, String>>,
    pub fonts_loading: bool,
    pub font_styles: std::collections::HashMap<String, Result<Arc<olo_kit::FontFamilyStyles>, String>>,
    pub font_styles_loading: std::collections::HashSet<String>,
    pub outputs: Vec<OutputInfo>,
    /// app_server told its displays (perhaps none).
    pub outputs_in: bool,
    /// Windows not shown until the settings and displays are in, briefly
    /// (`olo_kit::hold_first_show`).
    pub holds: Vec<olo_kit::FirstShowHold>,
    /// app_server's power state (caffeinated, brightness), once known.
    pub power: Option<PowerStatus>,
    pub server: server::Server,
    windows: Vec<Shown>,
    /// Edit ▸ Undo and Redo for the changes made here (`undo.rs`), for
    /// every panel: ⌘Z in any of them, the palette's and agents' Edit menu.
    pub history: olo_kit::undo::History<Vec<undo::Diff>>,
}

static PREFS: OnceLock<Mutex<Prefs>> = OnceLock::new();

struct FontFamilies(Result<Arc<[olo_kit::SharedString]>, String>);
struct FontStyles(String, Result<Arc<olo_kit::FontFamilyStyles>, String>);

/// What every window shares. Held briefly: to read what a window shows,
/// to change a setting. Never taken while it's held, nor held across a
/// call into the kit that waits on a window.
/// Have the Olo Doctor beside us do something that's the computer's
/// (`olo-doctor --fans cool`, `--scheduler lavd`: it asks for an
/// administrator's password through polkit, in the person's own
/// session) and wait for it: what it said at the end, or why it didn't.
/// Off the looper: it waits for the person.
pub fn ask_doctor(args: &[&str]) -> Result<String, String> {
    ask_program("olo-doctor", args)
}

/// Have Olo's program `name` beside us do something (`olo-doctor`,
/// `olo-diskbackup --set-up-drive-account ADDRESS`) and wait for it:
/// what it said at the end, or why it didn't. Off the looper.
pub fn ask_program(name: &str, args: &[&str]) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = std::path::PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
    let program = exe.with_file_name(name);
    let out = std::process::Command::new(&program).args(args).stdin(std::process::Stdio::null()).output().map_err(|e| format!("{}: {e}", program.display()))?;
    let last = |bytes: &[u8]| String::from_utf8_lossy(bytes).lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_owned();
    if out.status.success() {
        return Ok(last(&out.stdout));
    }
    let why = last(&out.stderr);
    let why = why.strip_prefix(&format!("{name}: ")).unwrap_or(&why);
    // (As a sentence of its own.)
    let mut c = why.chars();
    Err(match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => olo_kit::words::tr("Olo Doctor couldn't set it.").to_owned(),
    })
}

pub fn prefs() -> MutexGuard<'static, Prefs> {
    PREFS.get().expect("Preferences is running").lock().unwrap_or_else(|e| e.into_inner())
}

/// The lint's shared state (its tests' windows are made on loopers of
/// their own, as the app's are).
#[cfg(test)]
pub(crate) fn set_for_tests(p: Prefs) {
    if let Err(p) = PREFS.set(Mutex::new(p)) {
        *prefs() = p.into_inner().unwrap_or_else(|e| e.into_inner());
    }
}

/// A window open: a panel's, or the launcher.
enum Shown {
    Panel(Panel, WindowHandle<PanelView>),
    Launcher(WindowHandle<Launcher>),
}

impl Shown {
    fn panel(&self) -> Option<Panel> {
        match self {
            Shown::Panel(p, _) => Some(*p),
            Shown::Launcher(_) => None,
        }
    }

    fn is_open(&self) -> bool {
        match self {
            Shown::Panel(_, w) => w.is_open(),
            Shown::Launcher(w) => w.is_open(),
        }
    }

    fn raise(&self) {
        match self {
            Shown::Panel(_, w) => olo_kit::raise(Some(w)),
            Shown::Launcher(w) => olo_kit::raise(Some(w)),
        };
    }

    /// It says what it shows again.
    fn redraw(&self) {
        match self {
            Shown::Panel(_, w) => w.messenger().send(PanelMsg::Redraw),
            Shown::Launcher(w) => w.messenger().send(()),
        };
    }
}

// Box Reset and Undo rebuild settings from JSON. Only the server's
// reply tells us which Security controls it supports.
fn keep_server_support(new: &mut Settings, before: &Settings) {
    if before.deskbar.pagers_omitted.0 {
        new.deskbar.put_pagers(None);
    }
    if before.security.never_lock_by_itself.is_none() {
        new.security.never_lock_by_itself = None;
    }
    let p = &mut new.security.passwords;
    p.manager_omitted = before.security.passwords.manager_omitted;
    p.unlock_with_screen_omitted = before.security.passwords.unlock_with_screen_omitted;
}

impl Prefs {
    /// Changes the settings: app_server is sent them, and every window
    /// showing them is drawn again. (Not connected yet: nothing to change.)
    pub fn edit(&mut self, f: impl FnOnce(&mut Settings)) {
        self.edit_as("", "Change", f);
    }

    /// `edit`, kept for Undo as `name` (Edit ▸ Undo “Volume”); with a
    /// `run` key, part of a run of it (a slider dragged, a field typed in:
    /// one step).
    pub fn edit_as(&mut self, run: &str, name: &str, f: impl FnOnce(&mut Settings)) {
        let Some(s) = self.settings.as_mut() else { return };
        let before = s.clone();
        f(s);
        keep_server_support(s, &before);
        if *s != before {
            // The panel and each box probe copies to decide whether to
            // show Reset. Only a real edit reaches this point.
            if s.language != before.language {
                language::tell_others(&s.language);
            }
            let change = undo::diff(&before, s);
            if !change.is_empty() {
                if run.is_empty() {
                    self.history.done(name, change);
                } else {
                    self.history.done_merging(run, name, change, undo::merge);
                }
            }
            self.server.set_settings(s.clone());
            self.redraw();
        }
    }

    /// Edit ▸ Undo (or Redo): the last step's settings back as they were
    /// (or as they became), the rest as they are.
    pub fn undo_redo(&mut self, redo: bool) {
        let step = if redo { self.history.take_redo() } else { self.history.take_undo() };
        let Some(step) = step else { return };
        if let Some(s) = self.settings.as_mut()
            && let Some(mut new) = undo::apply(s, &step.change, redo)
        {
            keep_server_support(&mut new, s);
            if s.language != new.language {
                language::tell_others(&new.language);
            }
            *s = new;
            self.server.set_settings(s.clone());
        }
        let purpose = if redo { olo_kit::undo::Purpose::Redo } else { olo_kit::undo::Purpose::Undo };
        self.history.record(purpose, step.name, step.change);
        self.redraw();
    }

    /// Every window says what it shows again.
    pub fn redraw(&mut self) {
        self.windows.retain(Shown::is_open);
        for w in &self.windows {
            w.redraw();
        }
    }

    /// `panel`'s window, if it's open.
    fn window_of(&self, panel: Panel) -> Option<WindowHandle<PanelView>> {
        self.windows.iter().find_map(|w| match w {
            Shown::Panel(p, w) if *p == panel && w.is_open() => Some(w.clone()),
            _ => None,
        })
    }

    pub fn open(&mut self, name: &str) {
        let Some(panel) = Panel::from_arg(name) else {
            tracing::warn!("no preference panel called {name}");
            return;
        };
        if panel.page(0).panel() == Panel::Appearance {
            appearance::refresh_pointer_themes();
        }
        self.windows.retain(Shown::is_open);
        // One window per panel: bring an open one forward.
        if let Some(w) = self.windows.iter().find(|w| w.panel() == Some(panel)) {
            w.raise();
            if panel == Panel::About
                && let Shown::Panel(_, w) = w
            {
                w.messenger().send(PanelMsg::RefreshAbout);
            }
            return;
        }
        // As tall as what it shows needs (its size at least), and no
        // taller than the screen, where it scrolls (`fits_content`). A
        // pane: its sidebar and room for the largest of its sections'
        // pages, one size whichever shows (`Panel::design`).
        let (width, h) = PanelView::design(panel);
        let opened = self.settings.clone().unwrap_or_default();
        let mut options = WindowOptions { fixed: true, ..WindowOptions::new(panel.window_title(), width, h).fits_content() };
        // (One whose boxes stack: laid out as wide as the room has, down to
        // its narrowest, not scrolled across.)
        if let Some(least) = panel.narrowest() {
            options = options.min_size(least, 200.0);
        }
        let window = olo_kit::open_window(options, move |cx| PanelView::new(panel, opened, cx));
        self.windows.push(Shown::Panel(panel, window));
    }

    fn open_launcher(&mut self) {
        self.windows.retain(Shown::is_open);
        if let Some(w) = self.windows.iter().find(|w| w.panel().is_none()) {
            w.raise();
            return;
        }
        // As many columns as there's room for beside Deskbar (five where
        // there is: opened at five on a screen of 720 points, its fifth
        // was under Deskbar; reviews, 2026-11-28).
        let (w, h) = launcher_size((olo_kit::screen_room_across(), olo_kit::screen_room().floor()));
        let options = WindowOptions { fixed: true, ..WindowOptions::new("Preferences", w, h).min_size(w, h).floating() };
        let window = olo_kit::open_window(options, |_| Launcher { hovered: None, scroll: olo_kit::ScrollHandle::new() });
        self.windows.push(Shown::Launcher(window));
    }

    pub(crate) fn handle_args(&mut self, args: &[String]) {
        // A setting to show (the command palette's, `olo_xdg::settings`):
        // its panel opens with it lit, on its tab, in its box.
        let (mut show, mut tab, mut group, mut rest) = (None, None, None, Vec::new());
        // (Mail's Add an Account…: the IMAP tab, and its dialog over it.)
        let mut add_imap = false;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--show" => show = it.next().cloned(),
                "--tab" => tab = it.next().cloned(),
                "--group" => group = it.next().cloned(),
                "--add-imap-account" => add_imap = true,
                _ => rest.push(a.clone()),
            }
        }
        let (files, panels): (Vec<&String>, Vec<&String>) =
            rest.iter().filter(|a| !a.starts_with('-')).partition(|a| [backup::EXTENSION, backup::OLD_EXTENSION].iter().any(|x| a.ends_with(&format!(".{x}"))));
        if panels.is_empty() && files.is_empty() {
            self.open_launcher();
        }
        for p in &panels {
            self.open(p);
        }
        // A tab alone: the panel opens on it (Deskbar's Ethernet menu:
        // `network --tab Ethernet`; the GPUs panel's old names, Power's
        // Graphics tab).
        let last = panels.last().map(|p| p.as_str());
        let tab = tab
            .or_else(|| matches!(last, Some("gpus" | "gpu" | "graphics" | "nvidia")).then(|| "Graphics".to_owned()))
            .or_else(|| matches!(last, Some("privacy")).then(|| "Password Manager".to_owned()))
            // (Performance's Kernel and Disks tabs by name.)
            .or_else(|| matches!(last, Some("kernel" | "kernel-tuning")).then(|| "Kernel".to_owned()))
            .or_else(|| matches!(last, Some("writeback" | "dirty-writeback" | "nvme" | "nvme-scheduler")).then(|| "Disks".to_owned()));
        // (Told once its view is made: its window's looper takes what
        // it's sent in turn.)
        if let Some(window) = last.and_then(Panel::from_arg).and_then(|panel| self.window_of(panel))
            && (tab.is_some() || show.is_some())
        {
            window.messenger().send(PanelMsg::Show { tab, group, name: show });
        }
        if add_imap {
            imap_dialog::open(None);
        }
        // A backup opened from Tracker: what it holds, ready to import
        // (waiting for the panel made for it, or taken by the one there).
        if let Some(file) = files.last() {
            backup::open_later(std::path::PathBuf::from(file.as_str()));
            self.open("backup");
            if let Some(window) = self.window_of(Panel::Backup) {
                window.messenger().send(PanelMsg::TakeOpened);
            }
        }
    }

    fn message(&mut self, msg: Msg) {
        match msg {
            Msg::Refused(refusal) => {
                olo_kit::widgets::open_app_alert("Preferences", "warning", &refusal.text(), &["OK"], |_| {});
                return;
            }
            Msg::Settings(mut s) => {
                // Undo must send Off when the previous settings omitted the
                // field, or the server keeps the key the user just chose.
                s.keyboard.drag_windows.get_or_insert(olo_protocol::DragKey::Off);
                s.keyboard.asus_display_key.get_or_insert(false);
                // And accents, as they were in effect (the profile's).
                s.keyboard.accents = Some(s.keyboard.accents());
                // And mice's natural scrolling, as it was in effect (the
                // touchpad's, when the settings didn't have it), and the
                // swipes' fingers and way.
                s.touchpad.mouse_natural_scroll = Some(s.touchpad.mouse_natural());
                s.touchpad.workspace_swipe = Some(s.touchpad.workspace_fingers());
                s.touchpad.natural_swipe = Some(s.touchpad.natural_swiping());
                // The first copy is also what Revert goes back to.
                if self.settings.is_none() {
                    for w in &self.windows {
                        if let Shown::Panel(_, w) = w {
                            w.messenger().send(PanelMsg::Opened(s.clone()));
                        }
                    }
                }
                self.settings = Some(*s);
            }
            Msg::Outputs(o) => {
                self.outputs = o;
                self.outputs_in = true;
            }
            Msg::Power(p) => self.power = Some(p),
            Msg::Redraw => {}
        }
        if self.settings.is_some() && self.outputs_in {
            self.holds.clear();
        }
        self.redraw();
    }

    fn save_state(&mut self, views: &[String]) -> Option<String> {
        self.windows.retain(Shown::is_open);
        let open: Vec<&str> = self.windows.iter().map(|w| w.panel().map_or("", Panel::arg)).collect();
        let kept: Vec<Kept> = views.iter().filter_map(|v| serde_json::from_str::<Kept>(v).ok()).collect();
        let power = kept.iter().find_map(|k| k.kept_power);
        let rex = kept.iter().find_map(|k| k.kept_rex.clone());
        // (Each pane's section, by the pane's and the section's names: a
        // build with other sections finds the one it has, or its first.)
        let sections: Vec<(&str, &str)> = kept.iter().filter(|k| !k.kept_section.is_empty()).map(|k| (k.kept_pane.as_str(), k.kept_section.as_str())).collect();
        serde_json::to_string(&(open, power, rex, sections)).ok()
    }
}

/// A panel's window: the panel, the settings as they were when it opened
/// (for Revert), and what it keeps of its own.
pub struct PanelView {
    pub panel: Panel,
    /// The section of its pane shown (`Panel::sections`; a panel of one
    /// page: 0).
    pub section: usize,
    pub opened: Settings,
    /// What the page in sight keeps (its panel's: `Page::panel`).
    pub state: panel::State,
    /// What the pane's other sections keep while they are out of sight
    /// (a tab chosen, a row, what a worker read), each by its page's
    /// panel: a section come back to is as it was left.
    kept: Vec<(Panel, panel::State)>,
    pub fields: Fields,
}

/// What a panel's window keeps across an upgrade in place
/// (`View::save_state`): its pane's section by name, and what Power and
/// Olo Rex Client keep of their own. Its fields' names are its own.
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Kept {
    kept_pane: String,
    kept_section: String,
    kept_power: Option<power::Saved>,
    kept_rex: Option<rex::Saved>,
}

/// What a panel's window is told.
pub enum PanelMsg {
    Commands(Result<Vec<olo_protocol::shortcuts::CommandShortcut>, String>),
    Refused(server::Warning),
    /// What it shows changed (the settings, what a worker found).
    Redraw,
    RestorePower(power::Saved),
    RestoreRex(rex::Saved),
    /// The code to scan for what Olo Rex Client's Remote Access says,
    /// made (off the window's thread): what it says, and the code.
    RexCode(String, Option<std::sync::Arc<qrcode::QrCode>>),
    /// The busy bar's step on a host's page of Olo Rex Client's pane,
    /// while the host is waited for.
    RexTick,
    /// The settings as app_server first said them: what Revert goes
    /// back to.
    Opened(Box<Settings>),
    /// On tab `tab`, with the setting called `name` lit, in its box.
    Show {
        tab: Option<String>,
        group: Option<String>,
        name: Option<String>,
    },
    /// The setting is looked for once its tab has drawn (and again,
    /// while its panel waits for what it shows).
    Light {
        tab: Option<String>,
        group: Option<String>,
        name: String,
        tries: u8,
    },
    /// The tab called `tab` is chosen once the panel has drawn it (a tab
    /// alone asked for, of a panel that keeps no tab of its own to set).
    Tab {
        tab: String,
        tries: u8,
    },
    /// A backup opened from Tracker is waiting (`backup::open_later`).
    TakeOpened,
    /// About Olo was raised again (e.g. from Deskbar's upgrade tray icon):
    /// re-read session state and closing-on-reload apps off the UI thread.
    RefreshAbout,
}

impl PanelView {
    pub(crate) fn new(panel: Panel, opened: Settings, cx: &mut Cx<Self>) -> Self {
        Self::at(panel, 0, opened, cx)
    }

    /// `panel`'s window showing its section `section` (the layout lint
    /// draws each).
    pub(crate) fn at(panel: Panel, section: usize, opened: Settings, cx: &mut Cx<Self>) -> Self {
        let section = section.min(panel.sections().len().saturating_sub(1));
        let state = panel::State::new(panel.page(section).panel(), cx);
        PanelView { panel, section, opened, state, kept: Vec::new(), fields: Fields::default() }
    }

    /// What it shows: its panel's page, or its pane's section's.
    pub fn page(&self) -> panel::Page {
        if let panel::State::Security(st) = &self.state {
            return panel::Page::Security(st.tab);
        }
        self.panel.page(self.section)
    }

    /// `panel`'s window's size: its design, but for one that can be laid
    /// out narrower (Olo Rex Client's: its hosts' list over the chosen
    /// one's settings) no wider than the room beside Deskbar. (The
    /// display's width less the window's edges was wider, and scrolled
    /// across, under Deskbar: reviews, 2026-11-28.)
    pub(crate) fn design(panel: Panel) -> (f32, f32) {
        let (w, h) = panel.design();
        (if panel.narrowest().is_some() { w.min(olo_kit::screen_room_across().floor()) } else { w }, h)
    }

    /// `panel` shown from a page's button: this pane's own section, where
    /// it has the panel as one (Olo Doctor's Performance and Power: the
    /// button led out of the pane to a second window of the same
    /// settings), else the panel's window.
    pub fn show_panel(&mut self, panel: Panel, cx: &mut Cx<Self>) {
        match self.panel.section_of(panel) {
            Some(at) => self.show_section(at, cx),
            None => prefs().open(panel.arg()),
        }
    }

    /// Section `at` of its pane shown: its page in the other's place (the
    /// window stays the size it is: a pane's is one size, `Panel::design`),
    /// and what the page left keeps put by for when it's come back to.
    pub fn show_section(&mut self, at: usize, cx: &mut Cx<Self>) {
        if at == self.section || at >= self.panel.sections().len() {
            return;
        }
        let (from, to) = (self.page().panel(), self.panel.page(at).panel());
        self.section = at;
        // (Pages of one panel share what it keeps: Olo Rex Client's.)
        if from != to {
            if to == Panel::Appearance {
                appearance::refresh_pointer_themes();
            }
            let next = match self.kept.iter().position(|(panel, _)| *panel == to) {
                Some(i) => self.kept.swap_remove(i).1,
                None => panel::State::new(to, cx),
            };
            self.kept.push((from, std::mem::replace(&mut self.state, next)));
        }
        cx.notify();
    }
}

/// What the lists of a host's page in Olo Rex Client's pane draw from
/// (`olo_rex_panels`: the code that draws the page asks its window).
impl olo_rex_panels::Holds for PanelView {
    fn host_screen_lines(&self) -> &[olo_rex_panels::host_panel::ScreenLine] {
        match &self.state {
            panel::State::Rex(st) => &st.live.host_lines,
            _ => &[],
        }
    }

    fn server_rows(&self) -> &[olo_rex_panels::server_panel::PersonRow] {
        &[]
    }
}

impl View for PanelView {
    type Message = PanelMsg;

    fn save_state(&mut self, _: &mut Cx<Self>) -> Option<String> {
        let section = match &self.state {
            panel::State::Security(st) => st.tab.name(),
            _ => self.panel.sections().get(self.section).map(|s| s.name).unwrap_or_default(),
        };
        let (mut power, mut rex) = (None, None);
        for state in std::iter::once(&self.state).chain(self.kept.iter().map(|(_, state)| state)) {
            match state {
                // (The Power panel's own window's: `kept_power` is put
                // back there.)
                panel::State::Power(st) if self.panel == Panel::Power => power = Some(st.saved()),
                // (`rex_tab`: whether Hosts was showing, for a build from
                // before the pane's sections.)
                panel::State::Rex(st) => rex = Some(rex::Saved { rex_tab: usize::from(self.page() == panel::Page::Rex(rex::Page::Hosts)), rex_selected: st.selected.clone() }),
                _ => {}
            }
        }
        if section.is_empty() && power.is_none() && rex.is_none() {
            return None;
        }
        serde_json::to_string(&Kept { kept_pane: self.panel.arg().to_owned(), kept_section: section.to_owned(), kept_power: power, kept_rex: rex }).ok()
    }

    fn window_closing(&mut self, _: &mut Cx<Self>) {
        // (Olo Rex Client's pane, closed: the app is told that none of
        // its pages is shown, and works none out for it from then on.)
        if self.panel == Panel::Rex {
            rex_live::showing(&[]);
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        // Edit ▸ Undo and Redo for the command palette and agents (the
        // windows have no menu bar).
        let edit = prefs().history.edit_items(olo_kit::Menu::new("Edit"));
        olo_kit::menu::offer_asked(cx, vec![edit], |_| Some(vec![PREFS.get()?.try_lock().ok()?.history.edit_items(olo_kit::Menu::new("Edit"))]));
        panel::render(self, cx)
    }

    fn message(&mut self, message: PanelMsg, cx: &mut Cx<Self>) {
        match message {
            PanelMsg::Redraw => {}
            PanelMsg::Commands(answer) => {
                if let Some(k) = keyboard::state_of(self) {
                    k.shortcuts.received(answer, cx);
                }
            }
            PanelMsg::Refused(mut warning) => {
                if let Some(refusal) = &warning.refusal {
                    if let Some(preview) = &refusal.preview {
                        display::refused(self, cx, preview);
                    }
                    if olo_kit::widgets::open_alert(cx, &self.panel.window_title(), "warning", &refusal.text(), &["OK"], |_, _| {}).is_some() {
                        warning.refusal = None;
                    }
                }
            }
            PanelMsg::RestorePower(saved) => {
                if let panel::State::Power(st) = &mut self.state {
                    st.restore(saved);
                }
            }
            PanelMsg::RestoreRex(saved) => {
                if let panel::State::Rex(st) = &mut self.state {
                    st.selected = saved.rex_selected;
                }
                // (Kept by a build from before the pane's sections, with
                // Hosts showing: there. A build since keeps the section
                // by name, and is told it after this.)
                if saved.rex_tab == 1
                    && let Some(at) = self.panel.section_called("Hosts")
                {
                    self.show_section(at, cx);
                }
            }
            PanelMsg::RexCode(said, code) => {
                if let panel::State::Rex(st) = &mut self.state {
                    st.live.code_made(said, code);
                }
            }
            PanelMsg::RexTick => {
                if let panel::State::Rex(st) = &mut self.state {
                    st.live.ticked();
                }
            }
            PanelMsg::Opened(s) => self.opened = *s,
            PanelMsg::Show { tab, group, name } => {
                // A section of its pane, by its name (`rex --tab Agents`;
                // a setting's own, from the palette); or, of Olo Rex
                // Client's, a host's permissions (`rex --tab host:ID`).
                let section = tab.as_deref().and_then(|tab| {
                    self.panel.section_called(tab).or_else(|| match &mut self.state {
                        panel::State::Rex(st) => rex::show(st, tab).and_then(|page| self.panel.sections().iter().position(|s| s.page == panel::Page::Rex(page))),
                        _ => None,
                    })
                });
                if let Some(at) = section {
                    self.show_section(at, cx);
                }
                // (Its section found: what is left to find is in its page.)
                let tab = tab.filter(|_| section.is_none());
                // A tab alone: the panel opens on it, by its state (its
                // old names too: Power's Graphics, Security's Passwords).
                if let (Some(tab), None) = (&tab, &name) {
                    match &mut self.state {
                        panel::State::Network(st) => network::show_tab(st, tab),
                        panel::State::Power(st) => power::show_tab(st, tab),
                        panel::State::Performance(st) => performance::show_tab(st, tab),
                        panel::State::Security(st) => security::show_tab(st, tab),
                        // (Any other panel's, as a click on it would:
                        // `keyboard --tab Shortcuts` opened on Keyboard.)
                        _ => cx.after(LIGHT_AFTER, PanelMsg::Tab { tab: tab.clone(), tries: 20 }),
                    }
                }
                if let Some(name) = name {
                    cx.after(LIGHT_AFTER, PanelMsg::Light { tab, group, name, tries: 20 });
                }
            }
            // (What's lit is found in what the window drew: its tab
            // chosen first, as a click would, if it isn't the one
            // showing; then the control, once that has drawn.)
            PanelMsg::Light { tab, group, name, tries } => {
                let on_tab = tab.as_deref().is_none_or(|t| t.is_empty() || !olo_kit::spotlight::show_tab(cx, t) || olo_kit::spotlight::tab_selected(cx, t));
                if !(on_tab && olo_kit::spotlight::show(cx, group.as_deref(), &name)) && tries > 0 {
                    cx.after(LIGHT_AFTER, PanelMsg::Light { tab, group, name, tries: tries - 1 });
                }
                return;
            }
            PanelMsg::Tab { tab, tries } => {
                if !olo_kit::spotlight::show_tab(cx, &tab) && tries > 0 {
                    cx.after(LIGHT_AFTER, PanelMsg::Tab { tab, tries: tries - 1 });
                }
                return;
            }
            PanelMsg::TakeOpened => {
                if let panel::State::Backup(b) = &mut self.state {
                    b.take_opened();
                }
            }
            PanelMsg::RefreshAbout => {
                if let panel::State::About(a) = &mut self.state {
                    a.refresh();
                }
            }
        }
        cx.invalidate();
    }

    /// ⌘Z and ⇧⌘Z (a text field's own first), and the Edit menu's: the
    /// app's Undo and Redo.
    fn command(&mut self, command: &str, _: &mut Cx<Self>) -> bool {
        undo_command(command)
    }
}

/// What Preferences kept across an upgrade in place (`Prefs::save_state`),
/// as this build wrote it or any before it did: the windows open (a
/// panel's argument each; none, the launcher), what Power's and Olo Rex
/// Client's keep, and each pane's section by (pane, section).
type Restored = (Vec<String>, Option<power::Saved>, Option<rex::Saved>, Vec<(String, String)>);

fn restored(s: &str) -> Option<Restored> {
    serde_json::from_str::<Restored>(s)
        .ok()
        // (Before the panes had sections.)
        .or_else(|| serde_json::from_str::<(Vec<String>, Option<power::Saved>, Option<rex::Saved>)>(s).ok().map(|(open, saved, rex)| (open, saved, rex, Vec::new())))
        // (Before Olo Rex Client's pane had tabs, its host alone: on Hosts.)
        .or_else(|| {
            serde_json::from_str::<(Vec<String>, Option<power::Saved>, Option<rex::Selection>)>(s)
                .ok()
                .map(|(open, saved, rex)| (open, saved, rex.map(|rex_selected| rex::Saved { rex_tab: 1, rex_selected }), Vec::new()))
        })
        .or_else(|| serde_json::from_str::<(Vec<String>, Option<power::Saved>)>(s).ok().map(|(open, saved)| (open, saved, None, Vec::new())))
        .or_else(|| serde_json::from_str::<Vec<String>>(s).ok().map(|open| (open, None, None, Vec::new())))
}

/// How long after a panel is told to show a setting it looks for it (it
/// has drawn by then, on its tab), and how long between tries while it
/// isn't there yet (a panel waiting for app_server's settings).
const LIGHT_AFTER: Duration = Duration::from_millis(150);

fn undo_command(command: &str) -> bool {
    match command {
        "undo" | "redo" => {
            prefs().undo_redo(command == "redo");
            true
        }
        _ => false,
    }
}

/// The launcher's columns as it is made (fewer where its window is
/// narrower: `launcher_grid`).
const LAUNCHER_COLUMNS: usize = 5;
/// (Wide enough for the longest names, "Touchpad & Mouse" and "About Olo
/// Desktop": at 104 they ran past their cells, into the next; and for
/// "Language & Region" to have room either side in its tile's highlight,
/// 4 points at 120: Gemini's look, 2026-11-28. At most 124, for four
/// columns in the room beside Deskbar on 1440 × 900 at 2×, 534.)
const LAUNCHER_CELL: (f32, f32) = (124.0, 64.0);
/// The launcher's grid's room at its sides (`SPACING`, as a list's): four
/// columns and the scroll bar fit the room beside Deskbar on a 720-point
/// screen, 534 (4 × 124 + 2 × 12 + 14), as the window's inset of 16 did
/// not.
const LAUNCHER_INSET: f32 = m::SPACING;

/// The launcher's grid in a window `width` points across: as many
/// columns as fit inside its insets (`LAUNCHER_COLUMNS` at most, one at
/// least), and how tall its rows are, insets and all. A window squeezed
/// onto a small screen (1440 × 900 at 2×: 534 across) shows four, its
/// rows scrolled, where the fifth ran past its edge (QA, 2026-11-28).
/// The launcher's width as it opens with `room` across: as many whole
/// columns as fit (`launcher_grid`), five at most.
/// The launcher's size as it opens with `room` across and down (the
/// screen's room): as wide as its whole columns, as tall as its rows; or,
/// its rows more than the room down, as tall as the room, its scroll bar's
/// width kept beside the columns, so it scrolls with as many. It opened
/// 544 tall on a screen with room for 386, its last rows out of reach, and
/// once squeezed, its bar took a column (review, 2026-11-28).
fn launcher_size(room: (f32, f32)) -> (f32, f32) {
    let (cols, height) = launcher_grid(room.0);
    if height <= room.1 {
        return (2.0 * LAUNCHER_INSET + cols as f32 * LAUNCHER_CELL.0, height);
    }
    let bar = olo_kit::widgets::SCROLL_BAR;
    let (cols, height) = launcher_grid(room.0 - bar);
    (2.0 * LAUNCHER_INSET + cols as f32 * LAUNCHER_CELL.0 + bar, height.min(room.1).floor())
}

/// The launcher's grid in a window `view` across and down: its columns,
/// its height, and whether it scrolls (in the room beside its bar).
fn launcher_layout(view: (f32, f32)) -> (usize, f32, bool) {
    let (cols, height) = launcher_grid(view.0);
    if height <= view.1 + 0.5 {
        return (cols, height, false);
    }
    let (cols, height) = launcher_grid(view.0 - olo_kit::widgets::SCROLL_BAR);
    (cols, height, true)
}

fn launcher_grid(width: f32) -> (usize, f32) {
    let cols = (((width - 2.0 * LAUNCHER_INSET) / LAUNCHER_CELL.0).floor().max(0.0) as usize).clamp(1, LAUNCHER_COLUMNS);
    let (panels, panes) = launcher_rows(cols);
    (cols, 2.0 * m::WINDOW_INSET + (panels + panes) as f32 * LAUNCHER_CELL.1 + LAUNCHER_HEADING)
}

/// The launcher's rows with `cols` columns: the desktop's panels', and
/// the apps' panes' under their heading.
fn launcher_rows(cols: usize) -> (usize, usize) {
    (Panel::ALL.len().div_ceil(cols), Panel::APPS.len().div_ceil(cols))
}

/// The band between the desktop's panels and the apps' panes, with the
/// panes' heading in it: nearer the tiles it names than those above it.
const LAUNCHER_HEADING: f32 = 36.0;

/// The launcher: every panel's icon and name, then every app's pane's
/// under "Applications"; a click opens it.
struct Launcher {
    /// The cell the pointer is over.
    hovered: Option<usize>,
    /// Its rows, scrolled where they're taller than its window.
    scroll: olo_kit::ScrollHandle,
}

impl View for Launcher {
    type Message = ();

    fn message(&mut self, _: (), cx: &mut Cx<Self>) {
        cx.invalidate();
    }

    fn command(&mut self, command: &str, _: &mut Cx<Self>) -> bool {
        undo_command(command)
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let edit = prefs().history.edit_items(olo_kit::Menu::new("Edit"));
        olo_kit::menu::offer_asked(cx, vec![edit], |_| Some(vec![PREFS.get()?.try_lock().ok()?.history.edit_items(olo_kit::Menu::new("Edit"))]));
        // As many columns as its window has room for, centred in it (at
        // its own size, five, at its inset), the rows scrolled past its
        // foot. (Its size asked for here: said again as it changes.)
        let view = olo_kit::viewport_size();
        // (Scrolled: in the room beside the scroll bar.)
        let (cols, height, scrolls) = launcher_layout((f32::from(view.width), f32::from(view.height)));
        let room = f32::from(view.width) - if scrolls { olo_kit::widgets::SCROLL_BAR } else { 0.0 };
        let left = ((room - cols as f32 * LAUNCHER_CELL.0) / 2.0).max(LAUNCHER_INSET).floor();
        let mut grid = div().relative().w_full().h(px(height)).flex_shrink_0();
        // The apps' panes under the desktop's panels, by their heading: a
        // name and a groove to the grid's edge, inside the tiles' own.
        let panes_top = m::WINDOW_INSET + launcher_rows(cols).0 as f32 * LAUNCHER_CELL.1;
        grid = grid.child(
            div()
                .absolute()
                .left(px(left + m::TIGHT))
                .top(px(panes_top))
                .w(px(cols as f32 * LAUNCHER_CELL.0 - 2.0 * m::TIGHT))
                .h(px(LAUNCHER_HEADING))
                .pt(px(m::TIGHT))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::TIGHT))
                .child(olo_kit::widgets::heading("Applications"))
                .child(div().flex_1().child(olo_kit::widgets::separator())),
        );
        for (i, panel) in Panel::every().enumerate() {
            let (at, top) = match i.checked_sub(Panel::ALL.len()) {
                Some(at) => (at, panes_top + LAUNCHER_HEADING),
                None => (i, m::WINDOW_INSET),
            };
            let (col, row) = (at % cols, at / cols);
            let (x, y) = (left + col as f32 * LAUNCHER_CELL.0, top + row as f32 * LAUNCHER_CELL.1);
            let hovered = self.hovered == Some(i);
            let cell = div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(LAUNCHER_CELL.0))
                .h(px(LAUNCHER_CELL.1))
                .child(
                    canvas(move |g, b| {
                        let p = theme::palette();
                        // The tile the pointer is over in the selection's
                        // colours, as a list's chosen row and the emoji
                        // grid's are (the panel a shade darker was about
                        // 1.2:1, near gone in the dark: Opus's look,
                        // 2026-11-28).
                        let ink = if hovered {
                            g.paint_quad(fill(style::snap(g, b), style::c(p.list_selected_background)).corner_radii(px(3.0)));
                            style::c(p.list_selected_item_text)
                        } else {
                            style::c(p.panel_text)
                        };
                        let icon = Bounds { origin: point(b.center().x - px(16.0), b.top() + px(4.0)), size: size(px(32.0), px(32.0)) };
                        icons::paint(g, icon, panel.icon());
                        style::label(g, b.center().x, icon.bottom() + px(12.0), style::Align::Center, panel.title(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), ink);
                        olo_kit::agent::record(g, olo_kit::agent::Node::button(panel.title(), b));
                        // (Each name centred under its icon: not lined up
                        // on the left with the one under it.)
                        olo_kit::review::own_grid(g, b);
                    })
                    .size_full(),
                )
                .on_hover(cx.listener(move |v: &mut Launcher, over: &bool, cx| {
                    let now = if *over {
                        Some(i)
                    } else if v.hovered == Some(i) {
                        None
                    } else {
                        v.hovered
                    };
                    if v.hovered != now {
                        v.hovered = now;
                        cx.invalidate();
                    }
                }))
                .on_mouse_down(MouseButton::Left, move |_, _| prefs().open(panel.arg()));
            grid = grid.child(cell);
        }
        if scrolls { olo_kit::widgets::ScrollView::new(&self.scroll).border(false).child(grid).into_element() } else { grid.into_element() }
    }
}

/// A backup's options after its file: `--sealed`, and `--only "A,B"`
/// (parts by name, as `--inspect` lists them); None if anything else.
fn backup_options(rest: &[String]) -> Option<(bool, Option<Vec<String>>)> {
    let (mut sealed, mut only) = (false, None);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--sealed" => sealed = true,
            "--only" => only = Some(it.next()?.split(',').map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).collect()),
            _ => return None,
        }
    }
    Some((sealed, only))
}

/// `--export FILE [--sealed]`, `--inspect FILE` or `--import FILE`: a
/// backup without a window, for agents and scripts; the exit code, or
/// None for other flags. A sealed export (passwords and sign-ins with
/// it), and an import of one, read the backup's password from stdin.
/// `--only "Token Pool,Passwords"`: of an export or import, those parts
/// alone (the rest left out, or left as they are here).
fn backup_cli(flag: &str, file: &std::path::Path, sealed: bool, only: Option<Vec<String>>) -> Option<i32> {
    use std::sync::atomic::AtomicBool;
    let no = AtomicBool::new(false);
    let show = |m: &backup::Manifest| {
        println!("made {}, {} {}, {}", m.created, m.files.len(), if m.files.len() == 1 { "file" } else { "files" }, backup::size_text(m.bytes()));
        for (part, files, bytes) in m.parts() {
            match files {
                0 => println!("  {part}: sealed"),
                _ => println!("  {part}: {files} {}, {}", if files == 1 { "file" } else { "files" }, backup::size_text(bytes)),
            }
        }
        if m.sealed.is_some() {
            println!("sealed, with {}", if m.secrets.is_empty() { "no passwords or sign-ins".to_string() } else { m.secrets.join(", ") });
        }
    };
    let choose = |parts: Vec<(String, usize, u64)>| -> Result<backup::Choice, String> {
        match &only {
            Some(wanted) => backup::Choice::only(wanted, &parts.into_iter().map(|p| p.0).collect::<Vec<_>>()),
            None => Ok(backup::Choice::all()),
        }
    };
    let passphrase = || -> Result<zeroize::Zeroizing<String>, String> {
        let mut line = zeroize::Zeroizing::new(String::new());
        std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
        let words = zeroize::Zeroizing::new(line.trim_end_matches(['\n', '\r']).to_string());
        if words.is_empty() {
            return Err("the backup's password is read from stdin, and there was none".into());
        }
        Ok(words)
    };
    let r = match flag {
        "--export" => (|| {
            let choice = choose(backup::parts_here(&backup::roots(), &backup::Root))?;
            let how = if sealed { backup::Seal::Passphrase(passphrase()?) } else { backup::Seal::Open };
            backup::export_only(&backup::roots(), file, &how, &backup::Here::this(), &choice, &|_, _| {}, &no).map(|m| show(&m))
        })(),
        "--inspect" if !sealed && only.is_none() => backup::inspect(file).map(|m| show(&m)),
        "--import" if !sealed => (|| {
            let manifest = backup::inspect(file)?;
            let choice = choose(manifest.parts())?;
            let words = if manifest.needs_passphrase() { Some(passphrase()?) } else { None };
            backup::import_only(&backup::roots(), file, words.as_deref().map(|w| w.as_str()), &backup::Here::this(), &choice, &|_, _| {}, &no).map(|i| {
                show(&i.manifest);
                println!("imported {} {}, {} {}", i.files, if i.files == 1 { "file" } else { "files" }, i.secrets, if i.secrets == 1 { "password or sign-in" } else { "passwords and sign-ins" });
                for note in &i.notes {
                    println!("note: {note}");
                }
                if let Some(p) = &i.before {
                    println!("the settings as they were: {}", p.display());
                }
                // app_server keeps its own copy: hand it the backup's.
                if let Some(settings) = i.settings
                    && let Ok(mut c) = olo_protocol::Client::connect()
                {
                    let _ = c.request(&olo_protocol::Request::SetSettings { settings });
                }
            })
        })(),
        _ => return None,
    };
    Some(match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("olo-preferences: {e}");
            1
        }
    })
}

fn main() {
    olo_crash::install();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The Google account set-up's agent, done (no window).
    if args.first().is_some_and(|a| a == "--google-setup-done") {
        std::process::exit(google::setup_done(&args[1..]));
    }
    if let [flag, file, rest @ ..] = &args[..]
        && let Some((sealed, only)) = backup_options(rest)
        && let Some(code) = backup_cli(flag, std::path::Path::new(file), sealed, only)
    {
        std::process::exit(code);
    }
    if instance::forward(APP_ID, &args) {
        return;
    }
    olo_kit::run(APP_ID, move |cx| {
        let proxy = olo_kit::proxy();
        instance::listen(APP_ID, proxy.clone());
        let server = server::Server::start(proxy.clone());
        let _ = PREFS.set(Mutex::new(Prefs {
            settings: None,
            fonts: None,
            fonts_loading: false,
            font_styles: Default::default(),
            font_styles_loading: Default::default(),
            outputs: Vec::new(),
            outputs_in: false,
            holds: Vec::new(),
            power: None,
            server,
            windows: Vec::new(),
            history: Default::default(),
        }));
        let restored = olo_kit::restored_state().and_then(|s| restored(&s)).filter(|(open, ..)| !open.is_empty());
        {
            let mut p = prefs();
            match restored {
                Some((open, saved, rex, sections)) => {
                    for name in open {
                        if name.is_empty() {
                            p.open_launcher();
                        } else {
                            p.open(&name);
                            if name == "power"
                                && let (Some(w), Some(saved)) = (p.window_of(Panel::Power), saved)
                            {
                                w.messenger().send(PanelMsg::RestorePower(saved));
                            }
                            if name == "rex"
                                && let (Some(w), Some(selected)) = (p.window_of(Panel::Rex), rex.clone())
                            {
                                w.messenger().send(PanelMsg::RestoreRex(selected));
                            }
                            // Its pane's section, as it was left.
                            if let Some((_, section)) = sections.iter().find(|(pane, _)| *pane == name)
                                && let Some(w) = Panel::from_arg(&name).and_then(|panel| p.window_of(panel))
                            {
                                w.messenger().send(PanelMsg::Show { tab: Some(section.clone()), group: None, name: None });
                            }
                        }
                    }
                }
                None => p.handle_args(&args),
            }
        }
        olo_kit::message_handler(cx, move |message, _| {
            let message = match message.downcast::<FontStyles>() {
                Ok(styles) => {
                    let mut p = prefs();
                    p.font_styles_loading.remove(&styles.0);
                    p.font_styles.insert(styles.0, styles.1);
                    if let Some(w) = p.windows.iter().find(|w| w.panel() == Some(Panel::Terminal)) {
                        w.redraw();
                    }
                    return;
                }
                Err(m) => m,
            };
            let message = match message.downcast::<FontFamilies>() {
                Ok(fonts) => {
                    let mut p = prefs();
                    p.fonts = Some(fonts.0);
                    p.fonts_loading = false;
                    if let Some(w) = p.windows.iter().find(|w| w.panel() == Some(Panel::Terminal)) {
                        w.redraw();
                    }
                    return;
                }
                Err(m) => m,
            };
            let message = match message.downcast::<Launch>() {
                Ok(launch) => return prefs().handle_args(&launch.args),
                Err(m) => m,
            };
            if let Ok(msg) = message.downcast::<Msg>() {
                prefs().message(*msg);
            }
        });
        olo_kit::on_upgrade(|views| prefs().save_state(&views));
    });
}

#[cfg(test)]
mod kept_tests {
    use super::*;

    /// What Preferences kept across an upgrade in place is read as this
    /// build writes it and as each build before it did (the one running
    /// when an upgrade comes is the older): its windows come back, a
    /// pane on the section it showed, Olo Rex Client's with its host
    /// chosen (and, from a build before its sections, on Hosts where
    /// that was showing).
    #[test]
    fn what_was_kept_is_read_as_any_build_wrote_it() {
        let far = rex::Selection::Host("far".into());
        let (open, power, rex, sections) = restored(r#"[["rex","terminal",""],null,{"rex_tab":0,"rex_selected":{"Host":"far"}},[["rex","Hosts"],["terminal","Appearance"]]]"#).unwrap();
        assert_eq!(open, ["rex", "terminal", ""]);
        assert!(power.is_none());
        assert_eq!(rex, Some(rex::Saved { rex_tab: 0, rex_selected: far.clone() }));
        assert_eq!(sections, [("rex".to_owned(), "Hosts".to_owned()), ("terminal".to_owned(), "Appearance".to_owned())]);
        // Before the panes had sections: Olo Rex Client's tab, with its host.
        let (open, power, rex, sections) = restored(r#"[["rex","power"],{"tab":1,"hardware":true,"idle_options":false},{"rex_tab":1,"rex_selected":"Local"}]"#).unwrap();
        assert_eq!((open.len(), power.is_some(), rex.map(|r| r.rex_tab), sections.len()), (2, true, Some(1), 0));
        // Before its tabs: its host alone, on what is Hosts now.
        let (_, _, rex, _) = restored(r#"[["rex"],null,{"Host":"far"}]"#).unwrap();
        assert_eq!(rex, Some(rex::Saved { rex_tab: 1, rex_selected: far }));
        // Before either kept anything; and before that, the windows alone.
        assert_eq!(restored(r#"[["sound","display"],null]"#).unwrap().0, ["sound", "display"]);
        assert_eq!(restored(r#"["sound"]"#).unwrap().0, ["sound"]);
        assert!(restored("{}").is_none());
    }
}

#[cfg(test)]
mod launcher_tests {
    use super::*;

    /// The launcher's grid: five columns at the size it's made, fewer in a
    /// narrower window (squeezed onto a small screen), one at least, every
    /// column inside the window's insets, every panel and every app's
    /// pane in a row, the panes' heading between them.
    #[test]
    fn the_launcher_reflows_to_its_window() {
        let made = 2.0 * LAUNCHER_INSET + LAUNCHER_COLUMNS as f32 * LAUNCHER_CELL.0;
        assert_eq!(launcher_grid(made).0, LAUNCHER_COLUMNS);
        // 1440 × 900 at 2×, beside Deskbar: four, and four beside the bar.
        assert_eq!(launcher_grid(534.0).0, 4);
        assert_eq!(launcher_grid(534.0 - olo_kit::widgets::SCROLL_BAR).0, 4);
        for width in [made + 300.0, made, 534.0, 400.0, 260.0, 2.0 * LAUNCHER_INSET + LAUNCHER_CELL.0, 60.0, 0.0] {
            let (cols, height) = launcher_grid(width);
            let rows = Panel::ALL.len().div_ceil(cols) + Panel::APPS.len().div_ceil(cols);
            assert!((1..=LAUNCHER_COLUMNS).contains(&cols), "{width} wide: {cols} columns");
            assert_eq!(height, 2.0 * m::WINDOW_INSET + rows as f32 * LAUNCHER_CELL.1 + LAUNCHER_HEADING, "{width} wide");
            if width >= 2.0 * LAUNCHER_INSET + LAUNCHER_CELL.0 {
                assert!(cols as f32 * LAUNCHER_CELL.0 + 2.0 * LAUNCHER_INSET <= width + 0.01, "{width} wide: {cols} columns run past its insets");
            }
        }
    }

    /// Every tile's name has room either side of it in its highlight (the
    /// cell's whole width), 6 points at least: "Language & Region" had 4.
    #[test]
    fn the_tiles_names_have_room() {
        for panel in Panel::every() {
            let w = f32::from(style::text_width(panel.title().to_owned(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL)));
            assert!((LAUNCHER_CELL.0 - w) / 2.0 >= 6.0, "“{}”: {w:.1} across, {:.1} either side", panel.title(), (LAUNCHER_CELL.0 - w) / 2.0);
        }
    }

    /// Opened fresh, the launcher is as wide as its columns where there's
    /// room beside Deskbar: five on the smallest screen (1,094 across),
    /// four on 1440 × 900 at 2× (534), never wider than the room; it
    /// opened at five there, its fifth under Deskbar.
    #[test]
    fn the_launcher_opens_within_the_room() {
        let five = 2.0 * LAUNCHER_INSET + LAUNCHER_COLUMNS as f32 * LAUNCHER_CELL.0;
        assert_eq!(launcher_size((1094.0, 736.0)).0, five);
        for room in [1094.0, 656.0, 534.0, 400.0, 320.0] {
            let (w, h) = launcher_size((room, 736.0));
            assert!(w <= room, "{room} across: opened {w} wide");
            assert_eq!(launcher_layout((w, h)).0, launcher_layout((room, 736.0)).0, "{room} across: its columns at the width it opened");
        }
    }

    /// Opened fresh on 1440 × 900 at 2× (534 across, 386 or 417 down for
    /// it), the launcher is no taller than the room and keeps four
    /// columns with its scroll bar beside them, scrolled to its last row;
    /// on the smallest screen it is as tall as its rows, five across.
    #[test]
    fn the_launcher_opens_in_the_room_down_too() {
        for down in [386.0, 417.0] {
            let (w, h) = launcher_size((534.0, down));
            assert!(w <= 534.0 && h <= down, "{w} × {h} in 534 × {down}");
            let (cols, height, scrolls) = launcher_layout((w, h));
            assert!(scrolls && cols == 4, "{w} × {h}: {cols} columns, scrolls {scrolls}");
            assert!(LAUNCHER_INSET * 2.0 + cols as f32 * LAUNCHER_CELL.0 + olo_kit::widgets::SCROLL_BAR <= w + 0.01);
            // Its last row (the apps' panes') in the content it scrolls through.
            let (panels, panes) = launcher_rows(cols);
            assert!(height >= m::WINDOW_INSET + (panels + panes) as f32 * LAUNCHER_CELL.1 + LAUNCHER_HEADING, "{height}: its rows cut");
        }
        let (w, h) = launcher_size((1094.0, 736.0));
        assert_eq!(launcher_layout((w, h)), (LAUNCHER_COLUMNS, h, false));
    }
}
