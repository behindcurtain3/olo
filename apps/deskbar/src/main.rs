//! Deskbar: the Olo menu, a status tray and the running applications,
//! docked in the top-right corner of the screen as on BeOS. Every display
//! has its own, showing the applications with windows there (and only
//! those windows).
//!
//! Each display has its own workspaces. The applications are grouped by
//! workspace, in order, each under its workspace's heading (as a
//! BOutlineListView groups them): every workspace of this display with
//! windows, and the one showing, whose heading is in the focused tab's
//! colour. With more than one display, a heading says whose ("D1
//! Workspace 2"). Clicking a heading goes to that workspace; its right end
//! is the workspace's windowing mode, to choose another; its menu (the
//! right button) shows, hides, closes or moves all its windows, to any
//! workspace of any display.
//!
//! Clicking an application brings it forward, every window of it there;
//! the right button opens the menu of its windows, to choose one.
//!
//! On olo-kit: one model (`Deskbar`) behind a lock, which the app's
//! looper (`Hub`) keeps as app_server, the status watchers and the tray
//! say, and every display's bar (`BarView`, a layer surface on a looper
//! of its own) draws, each keeping only what the pointer is doing over
//! it. A bar is drawn again when the hub says the model changed or the
//! pointer moves onto something else in it, and the clock ticks on the
//! minute (or second): nothing runs while nothing changes. The live
//! widgets are a view of their own over the bar (`widgets::Layer`): a
//! reading draws only them.

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

#[cfg(test)]
#[path = "../../../tools/dev/test_language.rs"]
mod test_language;

mod approve;
mod coming;
mod glances;
mod home;
mod pager;
#[cfg(test)]
mod return_test;
mod sni;
mod status;
mod widgets;

/// AppImages (`~/AppImages` in the Olo menu; running ones as themselves).
use olo_appimage as appimages;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, mpsc},
    time::{Duration, Instant},
};

use olo_kit::{
    Bounds, Child, ClickEvent, Corner, Cx, Element, ExternalPaths, FontWeight, InteractiveElement as _, LayerKeyboard, LayerShellLayer, LocalWindow, Menu, MenuItem, MouseButton, MouseDownEvent,
    MouseMoveEvent, Painter, ParentElement as _, Pixels, Point, RenderImage, ScrollWheelEvent, SharedString, Styled as _, View, ViewRef, WindowCx, WindowHandle, WindowOptions, agent, canvas, div,
    dnd, icons, menu,
    palette::{Palette, Rgba},
    point, px, size,
    style::{self, Align, c, shade},
    theme, tip,
    widgets::{Alert, month::Day},
};
use olo_protocol::deskbar::Spot;
use olo_protocol::{Client, DisplayWorkspace, Event, KeyboardProfile, NoteApp, OutputInfo, Reply, Request, WindowInfo, WindowingMode, shortcuts};
use olo_xdg::{
    apps::{APP_PANES, OUR_APPS, PREFERENCE_PANELS, our_app, preference_panes},
    desktop_entry::{self, DesktopEntry},
    open::Handler,
};

/// Logical width of the vertical Deskbar.
const WIDTH: f32 = olo_kit::metrics::DESKBAR_WIDTH;
const TILE_H: f32 = 30.0;
/// The little button at the top right that folds Deskbar away to the
/// right, and, folded, all there is of it: unfolds it.
const FOLD_W: f32 = 18.0;
/// Folded: as wide as its button with its frame, and no taller than a
/// window's tab, so it sits in the row of tabs, over no window's content.
const FOLDED_W: f32 = 22.0;
const FOLDED_H: f32 = 20.0;
/// The Olo mark's side in the tile (a size the set has at 1× and 2×).
const TILE_MARK: f32 = 24.0;
/// How long a gone application keeps its place in the order.
const GONE_KEEP: Duration = Duration::from_secs(20);
const ROW_H: f32 = 24.0;
/// A workspace's heading.
const HEADING_H: f32 = 20.0;
const ICON: f32 = 16.0;
/// Between a workspace heading's fold arrow and its mode.
const FOLD_GAP: f32 = 4.0;
/// An application with notifications unread: a dot this wide at its
/// row's right end, as far in as its name's text, and the gap it keeps
/// from the name.
const NOTE_DOT: f32 = 7.0;
const NOTE_DOT_INSET: f32 = 6.0;
const NOTE_DOT_GAP: f32 = 5.0;
/// The dot drains from its right as the app's notifications fade
/// (`style::draining_dot`, as a card's in Notifications' widget does).
/// Something unread or waiting in the application itself (what it says:
/// a launcher entry's count, or its wish for attention) makes the dot
/// red, and whole: there, or not. One dot an app, red or blue (Ben,
/// 2026-11-17: "we also need to unify the red/activity type
/// notifications and the info/blue type ones"): red, its app is waiting
/// for the person; blue, news from it.
/// One arriving shakes the dot side to side: this long, this far, this
/// many times, settling as it goes.
const SHAKE: Duration = Duration::from_millis(600);
const SHAKE_PX: f32 = 2.0;
const SHAKE_TIMES: f32 = 3.0;
/// Where an application row's icon starts, and its workspace's name
/// above it: in line with the tray's date and time (`TRAY_TEXT`).
const ICON_INSET: f32 = TRAY_TEXT;
/// The tray: the date and time on a row of their own, then a recessed
/// well of status icons, each a 16 px glyph on a 22 px grid (so 6 px
/// between neighbours, and 3 px from the well's edges), centred in as
/// many rows as it takes, shared out evenly among them. (Ben liked them
/// this close, 2026-11-03: a grid of its own to the layout review.)
const CLOCK_H: f32 = 32.0;
/// The date and time's own row in it: `TIGHT` from the tile above and
/// from the well below.
const CLOCK_ROW: f32 = 20.0;
/// Inset of the tray's well from the Deskbar's edges.
const TRAY_INSET: f32 = 4.0;
/// Inset of the tray's date and time.
const TRAY_TEXT: f32 = TRAY_INSET + 5.0;
const TRAY_PITCH: f32 = 22.0;
/// How far an icon's plate (lit under the pointer, and where it takes
/// clicks) reaches beyond its glyph.
const PLATE: f32 = 3.0;
/// Below the well, before the applications (on the 2-point grid, so
/// the rows below land on pixels at 1.5×).
const TRAY_FOOT: f32 = 4.0;
/// How far a press on an application moves before it's a drag (a link
/// to the program, dragged out).
const DRAG_START: f32 = 6.0;
/// Between the tray's well and its first and last rows of icons, over
/// what each icon's place gives it: a count's pill, which stands a
/// little proud of its glyph's corner, came to a device pixel of the
/// well's bevel, and a lit icon's plate touched it (both reviewers,
/// 2026-11-20).
const WELL_PAD: f32 = 1.0;
/// As a row along the top or bottom of a display (`Spot::Top`,
/// `Spot::Bottom`): its height, the tile's width, the least
/// and most an application's button takes, and the room between the parts.
const BAR_ROW: f32 = olo_kit::metrics::DESKBAR_ROW_HEIGHT;
const ROW_TILE_W: f32 = 48.0;
const ROW_BUTTON_GAP: f32 = olo_kit::metrics::TIGHT;
const ROW_BUTTON_MIN: f32 = ICON + 2.0 * ICON_INSET + ROW_BUTTON_GAP;
const ROW_BUTTON_MAX: f32 = 200.0;
const ROW_GAP: f32 = 6.0;
const BACKGROUND_WIDTH: f32 = 116.0;
const BACKGROUND_ICON_WIDTH: f32 = 48.0;
/// Row-mode tray well height (16 pt icon + 1 pt pad + 1 pt bevel each side),
/// leaving 4 pt clear of the bar's outer edge line at both top and bottom.
const ROW_WELL_H: f32 = ICON + 2.0 * WELL_PAD + 2.0;
const ROW_PLATE: f32 = 2.0;

/// The tray's well with `rows` rows of icons: how tall.
fn well_height(rows: usize) -> f32 {
    rows as f32 * TRAY_PITCH + 2.0 * WELL_PAD
}
/// The tray's height with `rows` rows of icons.
fn tray_height(rows: usize) -> f32 {
    CLOCK_H + well_height(rows) + TRAY_FOOT
}

#[derive(Debug, Clone, Copy)]
enum Power {
    Restart,
    ShutDown,
}

impl Power {
    fn label(self) -> &'static str {
        match self {
            Power::Restart => "Restart",
            Power::ShutDown => "Shut Down",
        }
    }

    fn question(self) -> &'static str {
        match self {
            Power::Restart => "Do you really want to restart the system?",
            Power::ShutDown => "Do you really want to shut down the system?",
        }
    }
}

enum Msg {
    Windows(Vec<WindowInfo>),
    WorkspaceMap(String, u64, Vec<olo_protocol::WorkspaceMapWindow>),
    MapsCleared,
    /// The applications that run on with no windows, as app_server lists
    /// them (`Request::Announce`).
    Apps(Vec<olo_protocol::AppInfo>),
    /// The active display's workspace showing, how many each display
    /// has, and each display's showing.
    Workspace(u32, u32, Vec<DisplayWorkspace>),
    Status(status::Status),
    Power(olo_protocol::PowerStatus),
    /// The power button held for an "Asking First" (app_server's
    /// power_button.rs): its alert, as the menu's Restart and Shut Down.
    PowerButton(Power),
    /// Undo and Redo Window Arrangement's names (None: nothing to).
    Arrangement(Option<String>, Option<String>),
    Settings(Settings),
    Outputs(Vec<OutputInfo>),
    Installed(Installed),
    /// What's in `~/AppImages` (None: no such folder).
    AppImages(Option<Vec<appimages::AppImage>>),
    Home(home::Home),
    /// Other programs' tray icons and launcher badges (`sni`).
    Tray(sni::Tray),
    /// The live widgets' readings, by widget (`widgets`).
    Meters(Vec<(u32, f64, olo_system::meters::Reading)>),
    /// The processes using most of what a widget measures (its tip's).
    Top(u32, Option<Vec<(String, f64)>>),
    /// What there is to measure (the widgets' GPUs, disks and sensors by
    /// name).
    Sources(olo_system::meters::Sources),
    /// An app widget's timeline written (`glances`): read again.
    Glances,
    /// An app's widget provider ended (`glances`).
    GlanceEnded(&'static str),
    /// An inbox's local state changed (hits, height and widget layer all redraw).
    InboxWidgets,
    /// The serialized inbox bus worker finished `ClearMany`.
    InboxCleared {
        widget: u32,
        generation: u64,
        result: Result<(Vec<u32>, String, String), ()>,
    },
    /// The serialized inbox bus worker finished `UndoClear`.
    InboxUndone {
        widget: u32,
        generation: u64,
        result: Result<Vec<u32>, ()>,
    },
    /// Deskbar's single cancellable inbox timer fired.
    InboxTimer,

    // A bar's (or the model's own), to the app.
    /// The model changed under a bar's hand: every bar draws again.
    Changed,
    /// The clock's next minute (or second) came.
    Tick,
    /// A display came, went or is known to this connection now.
    Displays,
    /// This bar is closing even if its display is already back.
    BarClosing(olo_kit::WindowId),
    /// Something to ask the person, in a window of the main bar's.
    Effect(Effect),
    /// Approve Without Asking, for so many minutes: its window.
    Approve(u32),
}

impl Msg {
    /// Which it is, for the log.
    fn name(&self) -> &'static str {
        match self {
            Msg::Windows(_) => "windows",
            Msg::WorkspaceMap(..) | Msg::MapsCleared => "workspace map",
            Msg::Apps(_) => "apps",
            Msg::Workspace(..) => "workspace",
            Msg::Status(_) => "status",
            Msg::Power(_) => "power",
            Msg::PowerButton(_) => "power button",
            Msg::Arrangement(..) => "arrangement",
            Msg::Settings(_) => "settings",
            Msg::Outputs(_) => "outputs",
            Msg::Installed(_) => "installed",
            Msg::AppImages(_) => "appimages",
            Msg::Home(_) => "home",
            Msg::Tray(_) => "tray",
            Msg::Meters(_) => "meters",
            Msg::Top(..) => "top",
            Msg::Sources(_) => "sources",
            Msg::Glances => "glances",
            Msg::GlanceEnded(_) => "glance ended",
            Msg::InboxWidgets => "inbox widgets",
            Msg::InboxCleared { .. } => "inbox cleared",
            Msg::InboxUndone { .. } => "inbox undone",
            Msg::InboxTimer => "inbox timer",
            Msg::Changed => "changed",
            Msg::Tick => "tick",
            Msg::Displays => "displays",
            Msg::BarClosing(_) => "bar closing",
            Msg::Effect(_) => "effect",
            Msg::Approve(_) => "approve",
        }
    }
}

/// What a command wants asked of the person first (the main display's
/// bar opens it, so there's only ever one of each).
#[derive(Clone)]
enum Effect {
    /// Restart or Shut Down: its alert.
    ConfirmPower(Power),
    /// An application chosen from the menu whose program is on an agent
    /// screen (`on_a_screen`): its windows there, `ids`.
    OnScreen { what: Box<Chosen>, app: String, screen: String, label: String, ids: Vec<u64> },
}

/// An application chosen from Deskbar's menu: an installed one, or one of
/// Olo's own (its program's command).
#[derive(Clone)]
enum Chosen {
    Entry(desktop_entry::DesktopEntry),
    Ours { bin: String, name: String },
}

impl Chosen {
    fn name(&self) -> String {
        match self {
            Chosen::Entry(e) => e.name.clone(),
            Chosen::Ours { name, .. } => name.clone(),
        }
    }

    /// Its icon among Olo's, for an alert about it (one of Olo's own:
    /// its own; another: the system's).
    fn icon(&self) -> &'static str {
        match self {
            Chosen::Ours { bin, .. } => OUR_APPS.iter().find(|(b, _, _)| bin.split_whitespace().next() == Some(*b)).map_or("system", |(_, _, icon)| *icon),
            Chosen::Entry(_) => "system",
        }
    }

    /// Whether a window of app id `app` is its.
    fn is(&self, app: &str) -> bool {
        match self {
            Chosen::Entry(e) => desktop_entry::find_among(std::slice::from_ref(e), app).is_some(),
            Chosen::Ours { bin, .. } => bin.split_whitespace().next().and_then(|b| b.strip_prefix("olo-")).is_some_and(|b| app == format!("olo.{b}")),
        }
    }

    /// Started as the menu starts it.
    fn launch(&self) {
        match self {
            Chosen::Entry(e) => launch_entry(e.clone(), olo_protocol::launch::Mode::Normal),
            Chosen::Ours { bin, .. } => spawn(bin),
        }
    }

    /// Another window of it, its program running (`app`: its windows').
    fn another(&self, app: &str) {
        match self {
            Chosen::Entry(e) => another_window(e.clone(), app),
            Chosen::Ours { bin, .. } => {
                if new_window_app(app) {
                    let app = app.to_owned();
                    std::thread::spawn(move || olo_kit::instance::forward(&app, &["--new-window".to_owned()]));
                } else {
                    spawn(bin);
                }
            }
        }
    }
}

/// Before an application chosen from the menu with no window on the
/// person's displays starts: whether its program is on an agent screen,
/// taken there whole, where every window it opens opens, whoever asks.
/// Then the person is asked (`Effect::OnScreen`), else it starts. (A
/// program only some of whose windows were taken, each by a connection
/// of its own, is still the person's display's: `on_a_screen`.) Off the
/// UI thread: each screen's app_server is asked.
fn launch_unless_on_a_screen(what: Chosen) {
    // Olo's Chrome launcher gives a newly opened window this display's
    // activation token, even if the running browser is on a screen.
    let routed = match &what {
        Chosen::Ours { bin, .. } => *bin == "olo-chrome",
        Chosen::Entry(entry) => {
            entry.command().and_then(|command| command.split_whitespace().next().and_then(|path| std::path::Path::new(path).file_name()).map(|name| name == "olo-chrome")) == Some(true)
        }
    };
    if routed {
        what.another("google-chrome");
        return;
    }
    let _ = std::thread::Builder::new().name("on-a-screen".into()).spawn(move || match on_a_screen(&what) {
        Some((screen, app, ids)) => tell(Msg::Effect(Effect::OnScreen { what: Box::new(what), app, screen: screen.name, label: screen.label, ids })),
        None => what.launch(),
    });
}

/// Tells the app (its looper, from any thread).
fn tell(msg: Msg) {
    olo_kit::proxy().send(msg);
}

/// The model every bar draws, kept by the app's looper.
type Model = Arc<Mutex<Deskbar>>;

trait ModelExt {
    /// The model, to read (or to draw from: its caches fill).
    fn read(&self) -> MutexGuard<'_, Deskbar>;
    /// Changes the model, and has every bar drawn again.
    fn update<R>(&self, f: impl FnOnce(&mut Deskbar) -> R) -> R;
}

impl ModelExt for Model {
    fn read(&self) -> MutexGuard<'_, Deskbar> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update<R>(&self, f: impl FnOnce(&mut Deskbar) -> R) -> R {
        let r = f(&mut self.read());
        tell(Msg::Changed);
        r
    }
}

/// Runs a command from a bar (a menu's choice, a click).
fn run(model: &Model, cmd: &str, _: &mut WindowCx) {
    model.update(|d| d.run_command(cmd));
}

/// Folder and app names are already written as they should appear.
/// Even a folder named “Open” or “Notes...” must keep its spelling.
fn named_item(menu: &mut Menu, name: &str, command: String, icon: Option<&str>) {
    let label = SharedString::from(name.to_owned());
    menu.items.push(MenuItem::Action(menu::Action { english: label.clone(), label, command: command.into(), enabled: true, icon: icon.map(|s| s.to_owned().into()), ..Default::default() }));
}

/// What is installed, found on a worker (`scan_installed`): reading every
/// application's .desktop file and searching PATH for each of Olo's apps
/// took 16 ms, and a frame has 8.3.
#[derive(Default)]
struct Installed {
    entries: Vec<DesktopEntry>,
    /// Returns the apps in `OUR_APPS` that are installed and that this
    /// system offers (`olo_xdg::apps::offered`).
    ours: Vec<&'static str>,
    preferences: bool,
}

/// Look for what is installed on a worker, and tell the app.
fn scan_installed(proxy: olo_kit::Proxy) {
    std::thread::spawn(move || {
        let ours = OUR_APPS.iter().map(|(bin, _, _)| *bin).filter(|bin| olo_xdg::apps::offered(bin)).collect();
        let preferences = olo_xdg::find_program("olo-preferences").is_some();
        proxy.send(Msg::Installed(Installed { entries: desktop_entry::all(), ours, preferences }));
    });
}

/// The Olo menu's Applications: Olo's own apps that are installed (the
/// suite is still growing), by name.
fn our_applications(installed: &Installed) -> Menu {
    let mut apps = Menu::new("Applications");
    for (bin, name, icon) in OUR_APPS.iter().filter(|(bin, _, _)| installed.ours.contains(bin)) {
        apps = apps.item(*name, format!("run:{bin}")).icon(*icon);
    }
    for e in listed_with_ours(installed) {
        apps = apps.item(&e.name, format!("desktop:{}", e.id)).icon(entry_icon(e));
    }
    apps.sorted()
}

/// Other programs listed in Applications beside Olo's own, and left out
/// of Other Applications: Firefox, the web browser on Debian
/// (data/debian/olo-mimeapps.list).
const LISTED_WITH_OURS: &[&str] = &["firefox-esr", "firefox", "org.mozilla.firefox"];

fn listed_with_ours(installed: &Installed) -> impl Iterator<Item = &DesktopEntry> {
    installed.entries.iter().filter(|e| !e.no_display && LISTED_WITH_OURS.contains(&e.id.as_str()))
}

fn entry_icon(e: &DesktopEntry) -> String {
    e.icon.clone().filter(|i| !i.is_empty()).unwrap_or_else(|| "application".into())
}

/// The Olo menu's Other Applications: every other installed app, by
/// freedesktop category. An app with the same name as one in
/// Applications is told apart by where it comes from ("Terminal
/// (GNOME)": `app_names::others_named`).
fn other_applications(installed: &Installed) -> Menu {
    let groups: &[(&str, &str, &[&str])] = &[
        ("Accessories", "accessories", &["Utility", "Accessories"]),
        ("Development", "development", &["Development"]),
        ("Graphics", "image", &["Graphics"]),
        ("Internet", "internet", &["Network", "WebBrowser", "Email"]),
        ("Multimedia", "multimedia", &["AudioVideo", "Audio", "Video"]),
        ("Office", "office", &["Office"]),
        ("Games", "games", &["Game"]),
        ("System", "system", &["System", "Settings"]),
    ];
    let mut other = Menu::new("Other Applications");
    let all: Vec<&DesktopEntry> = installed.entries.iter().filter(|e| !e.no_display && !LISTED_WITH_OURS.contains(&e.id.as_str())).collect();
    // (Olo's names as Applications shows them: in the language chosen.)
    let ours: Vec<&str> = OUR_APPS.iter().filter(|(bin, _, _)| installed.ours.contains(bin)).map(|(_, name, _)| olo_kit::words::tr(name)).collect();
    let names = olo_kit::app_names::others_named(&all, &ours);
    let mut used = vec![false; all.len()];
    for (title, icon, cats) in groups {
        let mut m = Menu::new(*title);
        for (i, e) in all.iter().enumerate() {
            if !used[i] && e.categories.iter().any(|c| cats.contains(&c.as_str())) {
                m = m.item(&names[i], format!("desktop:{}", e.id)).icon(entry_icon(e));
                used[i] = true;
            }
        }
        if !m.items.is_empty() {
            other = other.submenu(m).icon(*icon);
        }
    }
    // Each kind, and what's in it, in alphabetical order; Other last.
    other = other.sorted();
    let rest: Vec<_> = (0..all.len()).filter(|i| !used[*i]).collect();
    if !rest.is_empty() {
        let mut m = Menu::new("Other");
        for i in rest {
            m = m.item(&names[i], format!("desktop:{}", all[i].id)).icon(entry_icon(all[i]));
        }
        other = other.submenu(m.sorted()).icon("folder");
    }
    other
}

/// Look in `~/AppImages` on a worker (an AppImage new or changed is read
/// for its name and icon), and tell the app. One look at a time; a change
/// meanwhile (an AppImage still being downloaded) has one more after it.
fn scan_appimages(proxy: olo_kit::Proxy) {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    static AGAIN: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, SeqCst) {
        AGAIN.store(true, SeqCst);
        return;
    }
    std::thread::spawn(move || {
        loop {
            AGAIN.store(false, SeqCst);
            proxy.send(Msg::AppImages(appimages::scan()));
            if !AGAIN.load(SeqCst) {
                RUNNING.store(false, SeqCst);
                // (One that came as this one ended.)
                if !AGAIN.swap(false, SeqCst) || RUNNING.swap(true, SeqCst) {
                    return;
                }
            }
        }
    });
}

/// What Deskbar follows of app_server's settings.
struct Settings {
    workspaces: u32,
    clock: olo_protocol::ClockSettings,
    /// Whether the Olo menu shows icons.
    menu_icons: bool,
    /// Grouping, and each workspace's windowing mode.
    tiling: olo_protocol::TilingSettings,
    /// The person's shortcut keys.
    keys: KeyboardProfile,
    /// The live widgets (Preferences ▸ Deskbar).
    widgets: Vec<olo_protocol::deskbar::Widget>,
    /// A red dot beside an app with something unread in it.
    unread_dots: bool,
    /// Folded away to the right.
    folded: bool,
    /// Every workspace but the one its own display shows begins
    /// collapsed, in each display's Deskbar.
    others_collapsed: bool,
    /// Show Background below the workspaces or beside the tray.
    running_group: bool,
    /// Where it is on each display.
    spot: Spot,
}

/// `display`'s workspace `ws` in `Model::others_shown`, in the Deskbar
/// on display `bar`: opened by its arrow there, where every workspace but
/// the one `bar` shows begins collapsed. Each display's Deskbar its own
/// (Ben, 2026-11-19: "each display needs its own state for this").
fn fold_key(bar: Option<&str>, display: Option<&str>, ws: u32) -> String {
    format!("{}>{}:{ws}", bar.unwrap_or(""), display.unwrap_or(""))
}

/// `Model::fold`: with `collapse` (`others_collapsed`), in the Deskbar on
/// display `bar`, every workspace but the one `bar` shows (`current`, of
/// `display`'s, when `display` is `bar`) folds, where it has
/// applications to put away, other displays' showing ones too: open if
/// its arrow opened it there (`shown`). (Each display's showing
/// workspace stayed open in every Deskbar: on D0's, D1's too, Ben,
/// 2026-11-19.)
fn fold_of(collapse: bool, shown: &std::collections::HashSet<String>, bar: Option<&str>, display: Option<&str>, ws: u32, current: u32, apps: usize) -> Option<(bool, usize)> {
    let home = display == bar && ws == current;
    (collapse && !home && apps > 0).then(|| (shown.contains(&fold_key(bar, display, ws)), apps))
}

/// A team: the windows of one application.
#[derive(Clone)]
struct Team {
    key: String,
    name: String,
    icon: Option<String>,
    /// Its windows; none for an application that runs on with no window
    /// open (`Model::windowless_teams`).
    windows: Vec<WindowInfo>,
}

impl Team {
    /// Its app id: its windows', or, with none, its key (an announced
    /// app's id).
    fn app_id(&self) -> &str {
        self.windows.first().map_or(self.key.as_str(), |w| w.app_id.as_str())
    }
}

struct Deskbar {
    /// The display of the bar being drawn (`draw_bar`): only its
    /// workspace showing is lit.
    drawing_for: Option<String>,
    outputs: Vec<OutputInfo>,
    windows: Vec<WindowInfo>,
    maps: HashMap<String, pager::Map>,
    /// Team keys in order of first appearance. One whose windows have
    /// gone keeps its place for a while (`GONE_KEEP`): an app that starts
    /// itself anew (it lost its GPU, or was upgraded) comes back to it.
    /// One that runs on with no windows (`apps`) keeps it while it runs,
    /// so closing Mail's window leaves its row where it was.
    order: Vec<String>,
    gone: HashMap<String, Instant>,
    /// The active display's workspace showing, and how many each display
    /// has.
    workspace: (u32, u32),
    /// Each display's workspace showing.
    showing: Vec<DisplayWorkspace>,
    status: status::Status,
    power_policy: olo_protocol::power_mode::State,
    caffeinated: bool,
    /// A timed caffeinated stretch's end (seconds since the epoch).
    caffeinated_until: Option<u64>,
    caffeinated_lid: bool,
    clock: olo_protocol::ClockSettings,
    /// Appearance ▸ Show icons in the Deskbar menu.
    menu_icons: bool,
    installed: Installed,
    /// The AppImages in `~/AppImages` (None: no such folder).
    appimages: Option<Vec<appimages::AppImage>>,
    home: home::Home,
    /// A look for what is installed under way (`scan_installed`), and
    /// when the last one started.
    scanning: bool,
    scanned_at: Option<Instant>,
    /// What is installed has been looked for once.
    installed_known: bool,
    entries: HashMap<String, Option<DesktopEntry>>,
    /// App ids of windows looked at for an entry, and with none, at their
    /// process (`appimages::of_process`: an AppImage's, its entry not
    /// saying it).
    asked_process: std::collections::HashSet<String>,
    /// The window that last had the focus: still "this window" for the
    /// Olo menu's commands while the menu holds the keyboard.
    last_focused: Option<u64>,
    /// Apps whose windows aren't grouped (`TilingSettings::ungrouped_apps`),
    /// and each workspace's windowing mode.
    tiling: olo_protocol::TilingSettings,
    /// The display of the Deskbar whose Olo menu (or windowing mode menu)
    /// is open: its windowing mode is that display's, and its workspaces
    /// are switched.
    menu_output: Option<String>,
    /// The workspace of that display whose windowing mode menu is open
    /// (a heading's); None for the one showing.
    menu_workspace: Option<u32>,
    /// The person's changes to app_server's shortcuts, for the keys the
    /// Olo menu shows.
    keys: KeyboardProfile,
    /// A red dot beside an app with something unread in it (Preferences ▸
    /// Deskbar).
    unread_dots: bool,
    /// Folded away to the screen's edge it's at (`DeskbarSettings::folded`):
    /// only its button shows.
    folded: bool,
    /// Where it is on each display (`DeskbarSettings::place`).
    spot: Spot,
    /// At the bottom, how tall what's over its tray and the tray were
    /// when each display's bar was last drawn (its key the display's
    /// name): where the tray and the tile go is worked out from them
    /// before the rest is drawn, and the bar drawn again in the same
    /// frame if either grew or shrank (`draw_bar`'s third answer).
    over_tray: HashMap<Option<String>, (f32, f32)>,
    /// Every workspace but the one its own display shows begins collapsed
    /// in each display's Deskbar (`DeskbarSettings::others_collapsed`),
    /// and those whose arrow has opened them since (`fold_key`: in that
    /// display's Deskbar alone, until Deskbar starts again).
    others_collapsed: bool,
    others_shown: std::collections::HashSet<String>,
    /// Announced apps, including those that stay open without a window.
    apps: Vec<olo_protocol::AppInfo>,
    running_group: bool,
    approval: approve::Status,
    approval_notes: Option<olo_kit::notify::Notifier>,
    /// What Undo and Redo Window Arrangement would do, by name (app_server's).
    arrangement: (Option<String>, Option<String>),
    /// The newest unread notification seen (None until the first word
    /// from the service: what is unread then was there before Deskbar).
    notes_seen: Option<(u64, u32)>,
    /// The apps whose dot is shaking (a notification just arrived), by
    /// `note_key`: since when.
    shaking: HashMap<String, Instant>,
    /// Other programs' tray icons, and who to tell what's done to them.
    tray_apps: Vec<sni::Item>,
    tray_host: sni::Host,
    /// Programs' unread counts, progress and wishes for attention, by
    /// desktop entry.
    badges: Vec<sni::Badge>,
    /// Their pictures, by item, picture and size in device pixels.
    tray_pictures: HashMap<(String, u64, u32), Option<Arc<RenderImage>>>,
    /// The live widgets, what they've read, and their worker.
    live: widgets::Live,
    /// What apps give it to show (`glances`).
    glances: glances::Glances,
    /// Token Pool widgets' notifications (made as the first is shown),
    /// one a widget's measure, each updated in place.
    pool_notes: Option<(olo_kit::notify::Notifier, HashMap<String, olo_kit::notify::NoteId>)>,
    /// A captive portal said in a notification: the notifier, the portal
    /// its click opens, and the network told of and its notification.
    portal_notes: Option<(olo_kit::notify::Notifier, Arc<Mutex<Option<olo_system::network::Portal>>>)>,
    portal_told: Option<(String, olo_kit::notify::NoteId)>,
    /// What there is to measure, for the widgets' tips (read once, off
    /// the UI thread).
    sources: olo_system::meters::Sources,
}

/// An application's dots. Its notifications' (blue: `Palette::notice`),
/// if it has any: how fresh they are together (1: none has begun to
/// fade; the dot drains from its right as they do) and how many there
/// are (said to agents; no number is drawn: Ben, 2026-11-17, "the count
/// itself makes it look more like an unread badge count for an app").
/// And whether something is unread or waiting in the app itself (red:
/// `Palette::unread`). Each with how far its shake has gone, if
/// something just came (0–1).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Dot {
    notes: Option<(f32, u32)>,
    notes_shake: Option<f32>,
    unread: bool,
    unread_shake: Option<f32>,
}

/// Which app a notification's dot belongs to.
fn note_key(n: &NoteApp) -> String {
    format!("{}\u{1}{}", n.desktop_entry.as_deref().unwrap_or(""), n.name)
}

/// Whether notifications from `n` are the application of windows
/// `app_id` (its desktop entry `entry`, named `name`): by the desktop
/// entry they name (an Olo app's `olo-terminal` is window `olo.terminal`'s;
/// another's, its entry's file or window class), else by name.
fn same_app(n: &NoteApp, app_id: &str, entry: Option<&DesktopEntry>, name: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches(".desktop").to_ascii_lowercase();
    let id = norm(app_id);
    if let Some(de) = n.desktop_entry.as_deref().map(norm).filter(|d| !d.is_empty())
        && (de == id
            || id.strip_prefix("olo.").is_some_and(|rest| de == format!("olo-{rest}"))
            || entry.is_some_and(|e| norm(&e.id) == de || e.startup_wm_class.as_deref().is_some_and(|c| norm(c) == de)))
    {
        return true;
    }
    !n.name.is_empty() && n.name.eq_ignore_ascii_case(name)
}

/// What a click on an application's row does.
#[derive(Debug, PartialEq, Eq)]
enum RowClick {
    /// Its windows brought forward together.
    Show(Vec<u64>),
    /// Its windows hidden: it was the active one.
    Hide(Vec<u64>),
}

/// What a click on the row of the application whose windows are `team`
/// does, for workspace `at` (`showing`: the one on screen). Active (one
/// of its windows there has the keyboard, and the workspace is showing):
/// those of its windows there that show are hidden. Otherwise its
/// windows there are shown, or, with none there, its newest.
fn row_click(team: &[&WindowInfo], at: u32, showing: bool) -> RowClick {
    let here = || team.iter().filter(|w| w.workspace == at);
    if showing && here().any(|w| w.focused && !w.minimized) {
        return RowClick::Hide(here().filter(|w| !w.minimized).map(|w| w.id).collect());
    }
    let mut ids: Vec<u64> = here().map(|w| w.id).collect();
    if ids.is_empty() {
        ids.extend(team.last().map(|w| w.id));
    }
    RowClick::Show(ids)
}

/// Where a launcher badge's dot shake is kept (beside notifications').
fn badge_key(app: &str) -> String {
    format!("badge:{app}")
}

fn team_key(w: &WindowInfo) -> String {
    if !w.app_id.is_empty() {
        w.app_id.clone()
    } else if let Some(pid) = w.pid {
        format!("pid:{pid}")
    } else {
        format!("win:{}", w.id)
    }
}

/// Send `req` to app_server off the UI thread.
fn request(req: Request) {
    requests(vec![req]);
}

/// Fold Deskbar away to the right, or unfold it: kept in the settings
/// (`deskbar.folded`), so every display's does, it stays so, and an
/// agent can do it too.
fn set_folded(on: bool) {
    std::thread::spawn(move || {
        if let Ok(mut c) = Client::connect()
            && let Ok(Reply::Settings { mut settings }) = c.request(&Request::GetSettings)
            && (!on || settings.deskbar.spot().can_fold())
            && settings.deskbar.folded != on
        {
            settings.deskbar.folded = on;
            let _ = c.request(&Request::SetSettings { settings });
        }
    });
}

/// The `>>` fold button on the Olo tile: offered only at the top right,
/// where the folded button sits in the tab row's empty end and covers no window.
fn fold_button_rect(spot: Spot, tile_y: f32) -> Option<Bounds<Pixels>> {
    spot.can_fold().then(|| rect(WIDTH - FOLD_W - TRAY_INSET - 1.0, tile_y + 2.0, FOLD_W, TILE_H - 4.0))
}

/// The fold button's mark in `r`: two chevrons, pointing right (fold
/// away) or left (unfold).
fn paint_fold(g: &mut Painter, r: Bounds<Pixels>, left: bool, color: olo_kit::Hsla) {
    let (cx, cy) = (f32::from(r.center().x), f32::from(r.center().y));
    let dir = if left { -1.0 } else { 1.0 };
    for dx in [-2.5_f32, 1.5] {
        let x = cx + dx * dir;
        let tip = point(px(x + 2.0 * dir), px(cy));
        g.paint_segment(point(px(x - 1.0 * dir), px(cy - 3.0)), tip, px(1.4), true, color);
        g.paint_segment(tip, point(px(x - 1.0 * dir), px(cy + 3.0)), px(1.4), true, color);
    }
}

/// Ask app_server for each of `reqs`, in turn.
fn requests(reqs: Vec<Request>) {
    std::thread::spawn(move || {
        if let Ok(mut c) = Client::connect() {
            for req in &reqs {
                let _ = c.request(req);
            }
        }
    });
}

fn spawn(command: &str) {
    if let Err(e) = olo_xdg::spawn_detached(command) {
        tracing::warn!("launch {command}: {e}");
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Deskbar {
    /// The installed application `app_id` is, from what was found
    /// installed; one not found starts a new look (an app just installed).
    fn entry(&mut self, app_id: &str) -> Option<DesktopEntry> {
        let found = self.entries.entry(app_id.to_owned()).or_insert_with(|| desktop_entry::find_among(&self.installed.entries, app_id).cloned()).clone();
        if found.is_none() && !app_id.is_empty() && self.scanned_at.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            self.rescan();
        }
        found
    }

    /// Whether `command` is one of the menu's applications or Preferences
    /// panels (`BarView::command`).
    fn offers(&self, command: &str) -> bool {
        match command.split_once(':') {
            Some(("run", bin)) => self.installed.ours.iter().any(|b| *b == bin),
            Some(("desktop", id)) => self.installed.entries.iter().any(|e| e.id == id),
            Some(("pref", arg)) => self.installed.preferences && preference_panes().any(|(a, _, _)| *a == arg),
            _ => false,
        }
    }

    /// Look for what is installed again, on a worker.
    fn rescan(&mut self) {
        if !std::mem::replace(&mut self.scanning, true) {
            self.scanned_at = Some(Instant::now());
            scan_installed(olo_kit::proxy());
        }
    }

    /// Who opens files dropped on the team `key`: the app itself.
    fn handler(&mut self, key: &str) -> Option<Handler> {
        let app_id = self.windows.iter().find(|w| team_key(w) == key)?.app_id.clone();
        let short = app_id.strip_prefix("olo.").unwrap_or(&app_id);
        if let Some((bin, _, _)) = OUR_APPS.iter().find(|(bin, _, _)| bin.strip_prefix("olo-") == Some(short)) {
            return Some(Handler::Ours(bin));
        }
        if short == "preferences" {
            return Some(Handler::Ours("olo-preferences"));
        }
        self.entry(&app_id).filter(|e| e.exec.is_some()).map(|e| Handler::Entry(Box::new(e)))
    }

    /// The program of the team `key`, to drag out as a link: ours, or an
    /// installed application whose command is a program alone.
    fn program(&mut self, key: &str) -> Option<PathBuf> {
        match self.handler(key)? {
            Handler::Ours(bin) => olo_xdg::find_program(bin),
            Handler::Entry(e) => {
                let command = e.command()?;
                let mut words = command.split_whitespace();
                let (program, None) = (words.next()?, words.next()) else { return None };
                let path = std::path::Path::new(program);
                if path.is_absolute() { path.is_file().then(|| path.to_owned()) } else { olo_xdg::find_program(program) }
            }
        }
    }

    /// The display whose applications a bar on `output` shows.
    fn shown_on(&self, output: Option<&str>) -> Option<String> {
        output.map(str::to_owned).or_else(|| self.main_output())
    }

    /// The workspace display `display` shows (the active one's, if it
    /// isn't known).
    fn showing(&self, display: Option<&str>) -> u32 {
        self.showing.iter().find(|d| Some(d.output.as_str()) == display).map_or(self.workspace.0, |d| d.current)
    }

    /// What `display`'s workspace `ws` is called: "Workspace 2", or with
    /// several displays, "D1 Workspace 2".
    fn workspace_name(&self, display: Option<&str>, ws: u32) -> String {
        olo_protocol::workspace_name(display.and_then(|d| olo_protocol::display_number(&self.outputs, d)), ws)
    }

    /// The windowing mode of `display`'s workspace `ws`.
    fn mode(&self, display: Option<&str>, ws: u32) -> WindowingMode {
        let key = self.outputs.iter().find(|o| Some(o.name.as_str()) == display).map(|o| o.key.clone()).unwrap_or_default();
        self.tiling.mode(ws, &key)
    }

    /// Choose the windowing mode of `output`'s display (the active one
    /// for None), on its workspace `ws` (the one showing for None); at
    /// once here too, so its heading shows it before app_server's answer.
    fn set_mode(&mut self, output: Option<String>, ws: Option<u32>, mode: WindowingMode) {
        let key = self.outputs.iter().find(|o| Some(&o.name) == output.as_ref()).map(|o| o.key.clone()).unwrap_or_default();
        let at = ws.unwrap_or_else(|| self.showing(output.as_deref()));
        self.tiling.set_mode(at, &key, mode);
        request(Request::SetWindowingMode { mode, workspace: ws, output });
    }

    /// The display icon's menu, on display `own`'s Deskbar: every display
    /// (its number and name, left to right), its own checked; choosing
    /// one goes there.
    fn display_menu(&self, own: &str) -> Menu {
        let mut displays: Vec<&OutputInfo> = self.outputs.iter().filter(|o| o.in_desktop()).collect();
        displays.sort_by_key(|o| o.position);
        let mut m = Menu::new("Displays");
        for o in displays {
            let n = olo_protocol::display_number(&self.outputs, &o.name).map(|n| format!("{}  ", olo_protocol::display_label(n))).unwrap_or_default();
            let here = o.name == own;
            m = m.item(format!("{n}{}", o.display_name()), format!("display:{}", o.name)).checked(here).enabled(!here);
        }
        m.separator().settings_item("display", "pref:display")
    }

    /// The displays whose workspaces a Deskbar on `own` lists: its own
    /// first, then the others left to right (not those mirroring
    /// another); just `own` while the displays aren't known.
    fn displays_from(&self, own: Option<&str>) -> Vec<Option<String>> {
        let mut out = vec![own.map(str::to_owned)];
        if own.is_some() {
            let mut others: Vec<&OutputInfo> = self.outputs.iter().filter(|o| o.in_desktop() && Some(o.name.as_str()) != own).collect();
            others.sort_by_key(|o| o.position);
            out.extend(others.into_iter().map(|o| Some(o.name.clone())));
        }
        out
    }

    fn main_output(&self) -> Option<String> {
        self.outputs.iter().find(|o| o.main).map(|o| o.name.clone())
    }

    /// The windows on display `on` (a window whose display isn't known is
    /// the main one's); all of them for None.
    fn windows_on(&self, on: Option<&str>) -> impl Iterator<Item = &WindowInfo> {
        let main = self.main_output();
        self.windows.iter().filter(move |w| on.is_none_or(|on| w.output.as_deref().or(main.as_deref()) == Some(on)))
    }

    /// A Deskbar on each display (but those mirroring another), each
    /// asking for its display by name: one that didn't (opened before the
    /// displays were known) would follow the main display about, and its
    /// own would be left without.
    /// The applications with windows on display `on` (all for None), and
    /// on workspace `ws` (any for None), each with those windows.
    fn teams(&mut self, on: Option<&str>, ws: Option<u32>) -> Vec<Team> {
        let mut teams: Vec<Team> = Vec::new();
        for key in self.order.clone() {
            let windows: Vec<WindowInfo> = self.windows_on(on).filter(|w| team_key(w) == key && ws.is_none_or(|ws| w.workspace == ws)).cloned().collect();
            if windows.is_empty() {
                continue;
            }
            let app_id = windows[0].app_id.clone();
            let (name, icon) = self.app_name(&app_id);
            let name = if name.is_empty() { windows[0].title.clone() } else { name };
            teams.push(Team { key, name, icon, windows });
        }
        teams
    }

    /// Background Applications only. A window on any workspace or
    /// display counts, including a minimized one.
    fn windowless_teams(&mut self) -> Vec<Team> {
        let mut ids: Vec<String> = Vec::new();
        for app in &self.apps {
            if !ids.contains(&app.app_id) && !self.windows.iter().any(|w| team_key(w) == app.app_id) {
                ids.push(app.app_id.clone());
            }
        }
        ids.sort_by_key(|id| self.place(id));
        ids.into_iter()
            .map(|key| {
                let (name, icon) = self.app_name(&key);
                let name = if name.is_empty() { key.clone() } else { name };
                Team { key, name, icon, windows: Vec::new() }
            })
            .collect()
    }

    /// Keep each app in launch order as its windows open and close.
    fn place(&self, key: &str) -> usize {
        self.order.iter().position(|k| k == key).unwrap_or(usize::MAX)
    }

    /// The applications that run on with no windows, each given its place
    /// in the list when it first appears, and kept there while it runs.
    fn set_apps(&mut self, apps: Vec<olo_protocol::AppInfo>) {
        for app in &apps {
            if !self.order.contains(&app.app_id) {
                self.order.push(app.app_id.clone());
            }
            self.gone.remove(&app.app_id);
        }
        let now = Instant::now();
        for old in &self.apps {
            if !apps.iter().any(|a| a.app_id == old.app_id) && !self.windows.iter().any(|w| team_key(w) == old.app_id) {
                self.gone.entry(old.app_id.clone()).or_insert(now);
            }
        }
        self.apps = apps;
    }

    /// The app id of the team `team_key_`: its windows', or an announced
    /// app's with no windows.
    fn app_of(&self, team_key_: &str) -> Option<String> {
        self.windows.iter().find(|w| team_key_ == team_key(w)).map(|w| w.app_id.clone()).or_else(|| self.apps.iter().find(|a| a.app_id == team_key_).map(|a| a.app_id.clone()))
    }

    /// What to call the app `app_id` (or a program's name), and its icon:
    /// ours, its desktop entry's, else the id's last part capitalised.
    fn app_name(&mut self, app_id: &str) -> (String, Option<String>) {
        // (Ours need no entry: none looked for.)
        let entry = if our_app(app_id).is_some() { None } else { self.entry(app_id) };
        olo_xdg::apps::app_name(app_id, entry.as_ref())
    }

    fn set_windows(&mut self, windows: Vec<WindowInfo>) {
        for w in &windows {
            let k = team_key(w);
            if !self.order.contains(&k) {
                self.order.push(k);
            }
        }
        let now = Instant::now();
        for k in &self.order {
            if windows.iter().any(|w| &team_key(w) == k) || self.apps.iter().any(|a| &a.app_id == k) {
                self.gone.remove(k);
            } else {
                self.gone.entry(k.clone()).or_insert(now);
            }
        }
        let gone = &self.gone;
        self.order.retain(|k| gone.get(k).is_none_or(|t| now.duration_since(*t) < GONE_KEEP));
        let order = &self.order;
        self.gone.retain(|k, _| order.contains(k));
        let focused = windows.iter().find(|w| w.focused).map(|w| w.id);
        self.last_focused = focused.or(self.last_focused.filter(|id| windows.iter().any(|w| w.id == *id && !w.minimized)));
        self.windows = windows;
        self.ask_processes();
    }

    /// Windows of an app no entry gives (once what is installed is
    /// known): an AppImage's whose own entry doesn't say its app id is
    /// found by its process, on a worker, and the id kept for it; its
    /// entry then says it, and the folder's change brings it here (and
    /// to every other app) with its name and icon. Each id looked at once.
    fn ask_processes(&mut self) {
        if !self.installed_known {
            return;
        }
        let mut ask = Vec::new();
        for w in &self.windows {
            let Some(pid) = w.pid else { continue };
            // (Each id once: a window event costs a lookup for each g.)
            if w.app_id.is_empty() || self.asked_process.contains(&w.app_id) {
                continue;
            }
            self.asked_process.insert(w.app_id.clone());
            if our_app(&w.app_id).is_none() && desktop_entry::find_among(&self.installed.entries, &w.app_id).is_none() {
                ask.push((w.app_id.clone(), pid));
            }
        }
        if !ask.is_empty() {
            std::thread::spawn(move || {
                for (app_id, pid) in ask {
                    if let Some(path) = appimages::of_process(pid) {
                        appimages::learn(&path, &app_id);
                    }
                }
            });
        }
    }

    fn olo_menu(&self, mode: WindowingMode) -> Menu {
        let mut menu = self.olo_menu_with_icons(mode);
        add_keys(&mut menu, &self.keys);
        if self.menu_icons { menu } else { without_icons(menu) }
    }

    fn olo_menu_with_icons(&self, mode: WindowingMode) -> Menu {
        let apps = our_applications(&self.installed);
        let have_prefs = self.installed.preferences;
        let mut prefs = Menu::new("Preferences");
        for (arg, name, icon) in PREFERENCE_PANELS {
            prefs = prefs.item(*name, format!("pref:{arg}")).enabled(have_prefs).icon(*icon);
        }
        // Then the apps' panes, in a menu of their own: what each app's
        // own Preferences… opens, for the apps that are installed.
        let mut panes = Menu::new("Applications");
        let installed = |app: &str| OUR_APPS.iter().any(|(bin, name, _)| *name == app && self.installed.ours.contains(bin));
        for (arg, name, icon) in APP_PANES.iter().filter(|(_, name, _)| installed(name)) {
            panes = panes.item(*name, format!("pref:{arg}")).enabled(have_prefs).icon(*icon);
        }
        let mut prefs = prefs.sorted();
        if !panes.items.is_empty() {
            prefs = prefs.separator().submenu(panes.sorted()).icon("application");
        }
        let other = other_applications(&self.installed);

        let mut menu = Menu::new("Olo")
            .item("About Olo Desktop", "about")
            .icon("olo")
            .item("Find…", "find")
            .icon("query")
            .submenu(self.home.menu())
            .icon("home")
            .separator()
            .submenu(self.arrange_menu(mode))
            .icon("display")
            .submenu(self.workspaces_menu(self.menu_output.as_deref()))
            .icon("workspaces")
            .item("Show or Hide All Windows", "arrange:show-desktop")
            .icon("desktop")
            .separator()
            .submenu(self.caffeine_menu())
            .icon("stay-awake")
            .submenu(approve::menu(self.approval.until, &self.clock))
            .icon("key")
            .item("Lock Screen", "lock")
            .icon("lock-screen")
            .item("Log Out", "logout")
            .icon("log-out")
            .item("Restart", "restart")
            .icon("restart")
            .item("Shut Down", "shutdown")
            .icon("shut-down")
            .separator()
            .submenu(apps)
            .icon("application");
        // Under Applications: what's in ~/AppImages, if there's the folder.
        if let Some(m) = self.appimages_menu() {
            menu = menu.submenu(m).icon("archive");
        }
        menu.submenu(other).icon("other-applications").submenu(prefs).icon("preferences")
    }

    /// `~/AppImages`' apps, by name, each with its own icon (taken out of
    /// it) or the generic one; None without the folder.
    fn appimages_menu(&self) -> Option<Menu> {
        let found = self.appimages.as_ref()?;
        let mut m = Menu::new("AppImages");
        if found.is_empty() {
            return Some(m.item("Put AppImages in ~/AppImages", "none").enabled(false));
        }
        for a in found {
            let icon = a.icon.as_ref().map_or_else(|| "application".to_owned(), |p| p.display().to_string());
            m = m.item(&a.name, format!("appimage:{}", a.path.display())).icon(icon);
        }
        Some(m)
    }

    /// The focused window (what "Others" leaves alone and a window is
    /// moved from), if any: the last one, as opening this menu takes the
    /// focus.
    fn focused_window(&self) -> Option<u64> {
        self.last_focused.filter(|id| self.windows.iter().any(|w| w.id == *id && w.workspace == self.showing(w.output.as_deref())))
    }

    /// The windowing modes (`mode:` and its id), `mode` checked, and the
    /// arranging commands app_server's shortcuts do (`arrange:` and a
    /// shortcut id), for the active display.
    fn arrange_menu(&self, mode: WindowingMode) -> Menu {
        let focused = self.focused_window().is_some();
        let mut menu = self.modes_menu(mode);
        menu.title = olo_kit::words::tr("Window Arrangement").into();
        // Main and Stack's: the focused window the main one, or the one
        // before back.
        let (_, ws, key) = self.menu_place();
        if mode == WindowingMode::AutoTiling && self.tiling.layout_of(ws, &key) == olo_protocol::TilingLayout::MainAndStack {
            menu =
                menu.separator().item("Make Main", "arrange:make-main").enabled(focused).item("Pin as Main", "arrange:pin-main").enabled(focused).item("Swap with Previous Main", "arrange:swap-main");
        }
        menu.separator()
            .item("Tile All", "arrange:tile-all")
            .item("Zoom All", "arrange:zoom-all")
            .item("Cascade All", "arrange:cascade-all")
            .item("Fan Out", "arrange:fan-out")
            .separator()
            .item("Cascade Others", "arrange:cascade-others")
            .enabled(focused)
            .item("Fan Out Others", "arrange:fan-out-others")
            .enabled(focused)
            .separator()
            // (Named as an app's Edit ▸ Undo is: Undo Cascade, Redo Move
            // to Workspace 2.)
            .item(self.arrangement.0.as_ref().map_or(olo_kit::words::tr("Undo Window Arrangement").into(), |n| format!("Undo {n}")), "arrange:undo-arrangement")
            .enabled(self.arrangement.0.is_some())
            .item(self.arrangement.1.as_ref().map_or(olo_kit::words::tr("Redo Window Arrangement").into(), |n| format!("Redo {n}")), "arrange:redo-arrangement")
            .enabled(self.arrangement.1.is_some())
            .separator()
            .settings_item("windows", "pref:windows")
    }

    /// The windowing modes (`mode:` and its id), `mode` checked, and
    /// auto-tiling's layouts (`layout:` and its id; every display's).
    fn modes_menu(&self, mode: WindowingMode) -> Menu {
        let mut menu = Menu::new("Windowing Mode");
        for m in WindowingMode::ALL {
            menu = menu.item(m.title(), format!("mode:{}", m.id())).checked(m == mode);
        }
        // The layouts by name, for this display's workspace (each
        // workspace keeps its own; Preferences sets the one a workspace
        // starts with): the presets, and Main and Stack with its main
        // window anywhere else (the Main Window menu).
        let (_, ws, key) = self.menu_place();
        let layout = self.tiling.layout_of(ws, &key);
        let preset = self.tiling.preset_of(ws, &key);
        // (Main and Stack's first, with its main window anywhere else
        // after them; then the others.)
        let mut layouts = Menu::new("Auto-Tiling Layout");
        let main_and_stack = |l: &olo_protocol::TilingLayout| *l == olo_protocol::TilingLayout::MainAndStack;
        for (i, (title, ..)) in olo_protocol::LAYOUT_PRESETS.iter().enumerate().filter(|(_, (_, l, _))| main_and_stack(l)) {
            layouts = layouts.item(*title, format!("layout-preset:{i}")).checked(preset == Some(i));
        }
        let elsewhere = layout == olo_protocol::TilingLayout::MainAndStack && preset.is_none();
        layouts = layouts.item("Main and Stack, Main Elsewhere", "layout:main_and_stack").checked(elsewhere).separator();
        for (i, (title, ..)) in olo_protocol::LAYOUT_PRESETS.iter().enumerate().filter(|(_, (_, l, _))| !main_and_stack(l)) {
            layouts = layouts.item(*title, format!("layout-preset:{i}")).checked(preset == Some(i));
        }
        menu = menu.submenu(layouts);
        // Where Main and Stack's main window goes on this workspace (Ben,
        // 2026-11-14: "an option to set the main window layout for a
        // workspace in main and stack mode where i can choose any of
        // these"): any part a window tiles into.
        if layout == olo_protocol::TilingLayout::MainAndStack {
            let now = self.tiling.main_place_of(ws, &key);
            let mut places = Menu::new("Main Window");
            let mut family = None;
            for (i, t) in olo_protocol::Tile::CHOOSABLE.iter().enumerate() {
                if family.is_some_and(|f| f != t.family()) {
                    places = places.separator();
                }
                family = Some(t.family());
                places = places.item(t.title(), format!("main-place:{i}")).checked(*t == now);
            }
            menu = menu.submenu(places);
            // How many main windows share the place (dwm's nmaster; ⌃⌥⌘I
            // and ⌃⌥⌘D).
            let count = self.tiling.main_count_of(ws, &key);
            let mut counts = Menu::new("Number of Main Windows");
            for n in 1..=olo_protocol::MAX_MAINS {
                counts = counts.item(n.to_string(), format!("main-count:{n}")).checked(n == count);
            }
            menu = menu.submenu(counts);
        }
        menu
    }

    /// The display a menu is for (the one it was opened on, else the
    /// active one), the workspace (the menu's, else the one showing there)
    /// and the display's key.
    fn menu_place(&self) -> (Option<String>, u32, String) {
        let display = self.menu_output.clone().or_else(|| self.showing.iter().find(|d| d.active).map(|d| d.output.clone()));
        let ws = self.menu_workspace.unwrap_or_else(|| self.showing(display.as_deref()));
        let key = self.outputs.iter().find(|o| Some(&o.name) == display.as_ref()).map(|o| o.key.clone()).unwrap_or_default();
        (display, ws, key)
    }

    /// Go to one of `display`'s workspaces, or move the focused window to
    /// one of its display's.
    fn workspaces_menu(&self, display: Option<&str>) -> Menu {
        let (current, count) = (self.showing(display), self.workspace.1.clamp(1, 10));
        let mut m = Menu::new("Workspaces");
        for i in 0..count {
            m = m.item(self.workspace_name(display, i), format!("workspace:{i}")).checked(i == current);
            if let Some(keys) = shortcuts::by_id(&format!("workspace-{}", i + 1)).and_then(|info| shortcuts::keys_for(info, &self.keys).first().map(|c| c.label(self.keys.platform))) {
                m = m.keys(keys);
            }
        }
        if let Some(w) = self.focused_window().and_then(|id| self.windows.iter().find(|w| w.id == id))
            && count > 1
        {
            let mut to = Menu::new("Move Window");
            for i in 0..count {
                let name = self.workspace_name(w.output.as_deref(), i);
                let shortcut = format!("window-to-workspace-{}", i + 1);
                let action = if shortcuts::by_id(&shortcut).is_some() { format!("arrange:{shortcut}") } else { format!("move-focused:{i}") };
                to = to.item(name, action).enabled(i != w.workspace);
            }
            m = m.separator().submenu(to);
        }
        m.separator().settings_item("workspaces", "pref:workspaces")
    }

    /// A workspace heading's menu, for `display`'s workspace `ws`: all its
    /// windows shown, hidden, closed, or moved to the same workspace of
    /// another display, or to any workspace of any display.
    fn heading_menu(&self, display: Option<&str>, ws: u32) -> Menu {
        let any = self.windows_on(display).any(|w| w.workspace == ws);
        // (As an application's menu: Show and Hide, Move All ▸, Close last.)
        let mut m = Menu::new(self.workspace_name(display, ws)).item("Show All", format!("ws-show:{ws}")).enabled(any).item("Hide All", format!("ws-hide:{ws}")).enabled(any).separator();
        let mut displays: Vec<&OutputInfo> = self.outputs.iter().filter(|o| o.in_desktop()).collect();
        displays.sort_by_key(|o| o.position);
        let mut to = Menu::new("Move All");
        for (k, d) in displays.iter().enumerate() {
            if k > 0 {
                to = to.separator();
            }
            for i in 0..self.workspace.1.clamp(1, 9) {
                let here = Some(d.name.as_str()) == display && i == ws;
                to = to.item(self.workspace_name(Some(&d.name), i), format!("ws-move:{ws}:{i}:{}", d.name)).enabled(any && !here);
            }
        }
        // Or onto an agent screen, programs running on.
        if olo_kit::moving::menus_offer() && self.windows_on(display).any(|w| w.workspace == ws && w.kept) {
            to = to.separator().submenu(Menu::agent_screens("Agent Screen", &self.status.agent_screens, &format!("ws-screen:{ws}:")));
        }
        m = m.submenu(to);
        // Live on a television, though the display shows another (Ben,
        // 2026-11-12: "a specific workspace … by right clicking the …
        // workspace").
        m = m.submenu(Menu::airplay("Show on AirPlay", &self.status.airplay_paired, &format!("ws-airplay:{ws}:")));
        m = m.separator().item("Close All", format!("ws-close:{ws}")).enabled(any);
        m.separator().settings_item("workspaces", "pref:workspaces")
    }

    /// A command from `display`'s workspace heading's menu
    /// (`heading_menu`); false if it isn't one.
    fn heading_command(&mut self, display: Option<&str>, cmd: &str) -> bool {
        if let Some((ws, chosen)) = cmd.strip_prefix("ws-airplay:").and_then(|r| r.split_once(':')) {
            if let Ok(index) = ws.parse::<u32>() {
                let what = olo_protocol::airplay::Shown::Workspace { display: display.map(str::to_owned), index, title: self.workspace_name(display, index) };
                olo_kit::airplay::show_from_menu(chosen, &what);
            }
            return true;
        }
        let Some((what, rest)) = cmd.split_once(':') else { return false };
        let mut parts = rest.splitn(3, ':');
        let Some(ws) = parts.next().and_then(|n| n.parse::<u32>().ok()) else { return false };
        let ids: Vec<u64> = self.windows_on(display).filter(|w| w.workspace == ws).map(|w| w.id).collect();
        match what {
            "ws-show" if !ids.is_empty() => request(Request::ActivateAll { ids }),
            "ws-hide" => ids.into_iter().for_each(|id| request(Request::Minimize { id })),
            "ws-close" => ids.into_iter().for_each(|id| request(Request::Close { id })),
            "ws-screen" => {
                let rest = parts.next().unwrap_or_default();
                let ids: Vec<u64> = self.windows_on(display).filter(|w| w.workspace == ws && w.kept).map(|w| w.id).collect();
                if let Some(screen) = olo_kit::moving::screen_command(rest)
                    && !ids.is_empty()
                {
                    olo_kit::moving::take_to_screen(screen, ids);
                }
            }
            "ws-move" => {
                let (Some(to_index), Some(to), Some(output)) = (parts.next().and_then(|n| n.parse().ok()), parts.next(), display) else { return true };
                request(Request::MoveWorkspace { output: output.to_owned(), index: ws, to: to.to_owned(), to_index: Some(to_index) });
            }
            _ => return what == "ws-show",
        }
        true
    }

    fn team_menu(&self, team: &Team) -> Menu {
        let mut m = Menu::new(&team.name);
        for w in &team.windows {
            let title = w.name.as_ref().unwrap_or(&w.title);
            let title = if title.is_empty() { team.name.clone() } else { title.clone() };
            let label = if w.workspace != self.showing(w.output.as_deref()) { format!("{title}  ({})", w.workspace + 1) } else { title };
            m = m.item(label, format!("win:{}", w.id)).checked(w.focused).minimized(w.minimized);
            if let Some(emoji) = &w.emoji {
                m = m.window_emoji(emoji.clone());
            }
        }
        let app = team.app_id().to_owned();
        let windowless = team.windows.is_empty();
        // An app of ours with several windows opens another, as BeOS's
        // Deskbar offered.
        if new_window_app(&app) {
            if !windowless {
                m = m.separator();
            }
            m = m.item("New Window", "new-window");
        }
        // An application running with no windows: what opens one (the row
        // itself, clicked, or New Window), and Quit, as BeOS's Deskbar had
        // Quit Application for it. No copy of its own beside it: one that
        // runs on with none (Mail, Tracker) runs once.
        if windowless {
            if !desktop_shell(&app) {
                if !m.items.is_empty() {
                    m = m.separator();
                }
                m = m.item("Quit", "quit-app");
            }
            return m;
        }
        // And one of Olo's own, a copy of its own beside it (what choosing
        // it from the menu with ⌘ held does, which nothing said was there),
        // where it can run beside one: not Mail's, not Tracker's, not
        // Chrome's.
        if app.starts_with("olo.") && !runs_once(&app) {
            if !new_window_app(&app) {
                m = m.separator();
            }
            m = m.item("New Instance", "new-instance");
        }
        // In the order every menu of Olo's has (HACKING, "Menus in
        // groups"): what's done to them where they are, where they go
        // (Move ▸), how they're kept together, and Close last.
        // (Said of one window as of one: Show, Hide, Move, Close.)
        let several = team.windows.len() > 1;
        m = m.separator().item(if several { "Show All" } else { "Show" }, "show-all").item(if several { "Hide All" } else { "Hide" }, "hide-all").separator();
        // Its windows to any workspace of any display, another display,
        // or an agent's screen, as their tabs' menus move one (Move ▸,
        // its items named for where: the verb is the menu's).
        let mut displays: Vec<&OutputInfo> = self.outputs.iter().filter(|o| o.in_desktop()).collect();
        displays.sort_by_key(|o| o.position);
        let mut to = Menu::new(if several { "Move All" } else { "Move" });
        for (k, d) in displays.iter().enumerate() {
            if k > 0 {
                to = to.separator();
            }
            for i in 0..self.workspace.1.clamp(1, 9) {
                let there = team.windows.iter().all(|w| w.output.as_deref() == Some(d.name.as_str()) && w.workspace == i);
                to = to.item(self.workspace_name(Some(&d.name), i), format!("move:{i}:{}", d.name)).checked(there).enabled(!there);
            }
        }
        if displays.len() > 1 {
            to = to.separator().item("Next Display", "shortcut:next-display").item("Previous Display", "shortcut:previous-display");
        }
        // (The program running on.)
        if olo_kit::moving::menus_offer() && team.windows.iter().any(|w| w.kept) {
            to = to.separator().submenu(Menu::agent_screens("Agent Screen", &self.status.agent_screens, ""));
        }
        m = m.submenu(to);
        // Live on a television (Ben, 2026-11-12: "integrated airplay … by
        // right clicking the … deskbar row"): its window, or one of them.
        let paired = &self.status.airplay_paired;
        m = match &team.windows[..] {
            [_] => m.submenu(Menu::airplay("Show on AirPlay", paired, "")),
            windows => {
                let mut each = Menu::new("Show on AirPlay");
                for w in windows {
                    let title = if w.title.is_empty() { team.name.clone() } else { w.title.chars().take(60).collect() };
                    each = each.submenu(Menu::airplay(&title, paired, &format!("airplay-win:{}:", w.id)));
                }
                m.submenu(each)
            }
        };
        // Said as it is (Ben, 2026-11-08: "no checks/ticks just the option
        // changes based on the state"): grouped, Ungroup All; else Group All.
        // (With where they go, not a slab of its own: five groups for
        // seven items read as a stack; Opus's look, 2026-11-20. Not for
        // one window, which has nothing to be grouped with: the reviews'
        // leftovers.)
        if several {
            let grouped = self.all_grouped(&team.windows, !self.tiling.ungrouped_apps.contains(&app));
            let (label, cmd) = if grouped { ("Ungroup All Windows", "ungroup-all") } else { ("Group All Windows", "group-all") };
            m = m.item(label, cmd).enabled(!app.is_empty());
        }
        // Close puts its windows away; Quit ends the application (BeOS's
        // Quit Application), which an app that runs on with no windows
        // needs, as closing them leaves it running. The desktop has Close
        // only.
        m = m.separator().item(if several { "Close All" } else { "Close" }, "close-all");
        if desktop_shell(&app) { m } else { m.item("Quit", "quit-app") }
    }

    /// Quit the application `team_key_` (its row's Quit), each of its
    /// processes the way it can be asked: one of Olo's with a window runs
    /// its own Quit there, as the window menu's Quit has it do (it may
    /// ask first: a message being written); one with no window, or none
    /// that took the command, is asked through app_server
    /// (`Request::QuitApp`, the app's `on_quit_requested`); another
    /// program has each of its windows closed as its close box would.
    fn quit_app(&self, team_key_: &str) {
        let windows: Vec<WindowInfo> = self.windows.iter().filter(|w| team_key_ == team_key(w)).cloned().collect();
        let listed: Vec<i32> = self.apps.iter().filter(|a| a.app_id == team_key_).filter_map(|a| a.pid).collect();
        let _ = std::thread::Builder::new().name("deskbar-quit".into()).spawn(move || {
            let mut pids: Vec<Option<i32>> = windows.iter().map(|w| w.pid).chain(listed.iter().copied().map(Some)).collect();
            let mut seen = std::collections::HashSet::new();
            pids.retain(|p| seen.insert(*p));
            let Ok(mut c) = Client::connect() else { return };
            for pid in pids {
                let own = windows.iter().find(|w| w.pid == pid && w.app_id.starts_with("olo.")).and_then(|w| Some((u32::try_from(w.pid?).ok()?, w.surface?)));
                if own.is_some_and(|(p, surface)| olo_kit::commands::invoke_in(p, surface, "quit")) {
                    continue;
                }
                if let Some(pid) = pid.filter(|p| listed.contains(p)) {
                    let _ = c.request(&Request::QuitApp { pid });
                    continue;
                }
                for w in windows.iter().filter(|w| w.pid == pid) {
                    let _ = c.request(&Request::Close { id: w.id });
                }
            }
        });
    }

    /// Whether all of a team's windows are grouped, as they show now:
    /// wherever two or more show together (a display's workspace, not
    /// minimized, ones that can be grouped), all in one group. With fewer
    /// showing, as the app's grouping is set (`grouping`), so a window
    /// opening later joins or doesn't.
    fn all_grouped(&self, windows: &[WindowInfo], grouping: bool) -> bool {
        let shown: Vec<&WindowInfo> = windows.iter().filter(|w| w.groupable && !w.minimized && w.workspace == self.showing(w.output.as_deref())).collect();
        let mut together = false;
        for w in &shown {
            let here: Vec<&&WindowInfo> = shown.iter().filter(|o| o.output == w.output && o.workspace == w.workspace).collect();
            if here.len() < 2 {
                continue;
            }
            together = true;
            if w.group.is_none() || here.iter().any(|o| o.group != w.group) {
                return false;
            }
        }
        together || grouping
    }

    /// The battery's menu (right click): the power mode, and Power's
    /// preferences.
    fn battery_menu(&self) -> Menu {
        use olo_system::power_profile::Mode;
        let mut m = Menu::new("Power");
        if let Some(modes) = &self.power_policy.modes {
            for mode in Mode::ALL.into_iter().filter(|x| modes.available.contains(x)) {
                m = m.item(mode.label(), format!("power-mode:{}", mode.id())).checked(modes.active == mode);
            }
            m = m.separator();
        }
        m.settings_item("power", "pref:power")
    }

    /// Caffeinated mode: indefinitely or for a while, with the lid too.
    fn caffeine_menu(&self) -> Menu {
        let on = self.caffeinated;
        let mut m = Menu::new("Stay Awake").item("Until Turned Off", "caff:on").checked(on && self.caffeinated_until.is_none());
        for (label, minutes) in [("For 1 Hour", 60), ("For 2 Hours", 120), ("For 4 Hours", 240), ("For 8 Hours", 480)] {
            m = m.item(label, format!("caff:{minutes}"));
        }
        let label = match self.caffeinated_until {
            Some(t) if on => olo_kit::tr!("Allow Sleep (awake until {})", status::time_of_day(t, &self.clock)),
            _ => olo_kit::words::tr("Allow Sleep").into(),
        };
        m.separator().item("Even With the Lid Closed", "caff:lid").checked(self.caffeinated_lid).separator().item(label, "caff:off").enabled(on).separator().settings_item("power", "pref:power")
    }

    /// A caffeinated-menu command (after `caff:`).
    fn caffeine_command(&mut self, arg: &str) {
        let now = now_secs();
        // What's left of a timed stretch, to keep it when only the lid changes.
        let left = self.caffeinated_until.filter(|_| self.caffeinated).map(|t| t.saturating_sub(now).div_ceil(60).max(1) as u32);
        let (on, minutes, lid) = match arg {
            "on" => (true, None, self.caffeinated_lid),
            "off" => (false, None, false),
            "lid" => (true, left, !self.caffeinated_lid),
            m => match m.parse::<u32>() {
                Ok(m) => (true, Some(m), self.caffeinated_lid),
                Err(_) => return,
            },
        };
        self.caffeinated = on;
        self.caffeinated_lid = lid;
        self.caffeinated_until = minutes.map(|m| now + m as u64 * 60);
        request(Request::SetCaffeinated { on, minutes, lid });
    }

    /// An approve-without-asking command (after `approve:`): `off`, or
    /// minutes. Turning it on takes the password (the window); on
    /// already, only the length changes.
    fn approve_command(&mut self, arg: &str) {
        if arg == "off" {
            self.approval.until = None;
            request(Request::SetAutoApprove { minutes: None, password: None });
            return;
        }
        let Ok(minutes) = arg.parse::<u32>() else { return };
        if self.approval.until.is_some() {
            request(Request::SetAutoApprove { minutes: Some(minutes), password: None });
        } else {
            // (Its window, asking for the password: the app's.)
            tell(Msg::Approve(minutes));
        }
    }

    /// A Do Not Disturb command (after `notif:`): `on`, `off`, `tomorrow`
    /// or minutes. Written to the notification settings, which the service
    /// follows.
    fn do_not_disturb(&mut self, arg: &str) {
        let now = now_secs();
        let (on, until) = match arg {
            "on" => (true, None),
            "off" => (false, None),
            "tomorrow" => (true, Some(now + status::seconds_until(8 * 60) as u64)),
            m => match m.parse::<u64>() {
                Ok(m) => (true, Some(now + m * 60)),
                Err(_) => return,
            },
        };
        if let Some(n) = &mut self.status.notifications {
            n.quiet = on;
        }
        std::thread::spawn(move || {
            let mut s = olo_protocol::NotificationSettings::load();
            s.dnd = on;
            s.dnd_until = until;
            if let Err(e) = s.save() {
                tracing::warn!("notification settings: {e}");
            }
        });
    }

    fn run_command(&mut self, cmd: &str) {
        match cmd.split_once(':') {
            // An inbox's card put under, the next (or the one before) on top.
            Some((direction @ ("inbox-prev" | "inbox-next"), id)) => {
                // (Drawn on the layer over the bar, as readings are.)
                if id.parse().is_ok_and(|id| self.glances.turn_card(id, direction == "inbox-prev")) {
                    tell(Msg::Meters(Vec::new()));
                }
            }
            // An inbox's card dismissed or snoozed ("WIDGET:ITEM[:MINUTES]"):
            // gone here at once, and asked of the notification service,
            // which owns what is read and snoozed.
            Some((action @ ("inbox-dismiss" | "inbox-snooze"), rest)) => {
                let mut parts = rest.split(':').map(|p| p.parse::<u32>().ok());
                if let (Some(Some(widget)), Some(Some(item))) = (parts.next(), parts.next()) {
                    let attention = self
                        .glances
                        .inbox(widget)
                        .and_then(|(cards, at, ..)| cards.get(at).filter(|c| c.id == item).or_else(|| cards.iter().find(|c| c.id == item)).map(|c| c.attention))
                        .unwrap_or(false);
                    self.glances.dealt_with(widget, attention, item);
                    tell(Msg::InboxWidgets);
                    match parts.next().flatten() {
                        Some(minutes) if action == "inbox-snooze" => self.run_command(&format!("run:olo-notifications --snooze {item} {minutes}")),
                        _ => self.run_command(&format!("run:olo-notifications --dismiss {item}")),
                    }
                }
            }
            // Every captured unpinned notification of an inbox cleared
            // ("WIDGET:ID1@INST1,ID2@INST2,…"): receipt shown at once for 8 s,
            // and one `ClearMany` call queued on the serialized bus worker.
            Some(("inbox-clear", rest)) => {
                if let Some((widget, captured)) = parse_inbox_clear(rest)
                    && let Some((generation, targets)) = self.glances.begin_clear_all(widget, &captured)
                {
                    tell(Msg::InboxWidgets);
                    enqueue_inbox_op(InboxOp::ClearMany { widget, generation, targets });
                }
            }
            // Undo on an inbox's 8-second post-clear receipt ("WIDGET:GEN").
            Some(("inbox-undo", rest)) => {
                let mut parts = rest.split(':');
                if let (Some(Ok(widget)), Some(Ok(generation))) = (parts.next().map(str::parse::<u32>), parts.next().map(str::parse::<u64>))
                    && let Some(maybe_req) = self.glances.begin_undo(widget, generation)
                {
                    tell(Msg::InboxWidgets);
                    if let Some(req) = maybe_req {
                        enqueue_inbox_op(InboxOp::UndoClear(req));
                    }
                }
            }
            // Dismiss a failure/no-op notice receipt ("WIDGET:GEN").
            Some(("inbox-dismiss-notice", rest)) => {
                let mut parts = rest.split(':');
                if let (Some(Ok(widget)), Some(Ok(generation))) = (parts.next().map(str::parse::<u32>), parts.next().map(str::parse::<u64>))
                    && self.glances.dismiss_notice_receipt(widget, generation)
                {
                    tell(Msg::InboxWidgets);
                }
            }
            // One of Olo's apps (with ⌘ held, a copy of its own beside one
            // running, where it can run beside one).
            Some(("run", bin)) if CHOSEN_WITH_COMMAND.with(|c| c.get()) && !runs_once_bin(bin) => {
                let app = bin.split_whitespace().next().and_then(|b| b.strip_prefix("olo-")).map(|b| format!("olo.{b}")).unwrap_or_default();
                if let Err(e) = olo_xdg::spawn_detached_app_with(bin, &app, &[(olo_xdg::NEW_INSTANCE, "1")]) {
                    tracing::warn!("launch {bin} again: {e}");
                }
            }
            // (Not on the person's displays: on an agent screen, maybe.)
            Some(("run", bin)) => {
                let app = bin.split_whitespace().next().and_then(|b| b.strip_prefix("olo-")).map(|b| format!("olo.{b}")).unwrap_or_default();
                if app.is_empty() || self.windows.iter().any(|w| w.app_id == app) {
                    spawn(bin);
                } else {
                    let name = OUR_APPS.iter().find(|(b, _, _)| bin.split_whitespace().next() == Some(*b)).map_or_else(|| app.clone(), |(_, n, _)| (*n).to_owned());
                    launch_unless_on_a_screen(Chosen::Ours { bin: bin.to_owned(), name });
                }
            }
            Some(("pref", target)) => olo_kit::app_menu::open_settings(target),
            Some(("portal", _)) => {
                if let Some(p) = &self.status.portal {
                    olo_system::network::open_portal(p);
                }
            }
            // An agent screen shown on an AirPlay receiver (its tray item's
            // menu).
            Some(("screen-airplay", rest)) => {
                if let Some((name, chosen)) = rest.split_once(':') {
                    olo_kit::airplay::show_from_menu(chosen, &olo_protocol::airplay::Shown::Screen { name: name.to_owned() });
                }
            }
            Some(("appimage", path)) => {
                if let Err(e) = appimages::launch(std::path::Path::new(path)) {
                    tracing::warn!("appimages: {path}: {e}");
                }
            }
            Some(("caff", arg)) => self.caffeine_command(arg),
            // A power mode: set by the daemon (off the UI thread); its
            // signal says so back.
            Some(("power-mode", id)) => {
                if let Some(mode) = olo_system::power_profile::Mode::from_id(id) {
                    request(Request::SetPowerMode { mode });
                }
            }
            // Stop Sharing: olo-portal ends the session (and tells the app).
            // Stop Recording: the recorder finishes the file and says so.
            Some(("record", "stop")) => spawn("olo-screenshot --stop"),
            Some(("record", "pause")) => spawn("olo-screenshot --pause"),
            Some(("record", "resume")) => spawn("olo-screenshot --resume"),
            Some(("record", "mark")) => spawn("olo-screenshot --mark"),
            Some(("record", "restart")) => spawn("olo-screenshot --restart"),
            Some(("record", "discard")) => spawn("olo-screenshot --discard"),
            Some(("share", "all")) => {
                for s in &self.status.sharing {
                    spawn(&format!("olo-portal --stop {}", s.session));
                }
            }
            Some(("share", session)) => spawn(&format!("olo-portal --stop {session}")),
            // A film on an AirPlay receiver: its play is told (a process
            // of olo-airplay's, by its number), or every one.
            Some(("airplay", told)) => match told.split_once(':') {
                Some((verb @ ("stop" | "pause" | "resume"), "all")) => spawn(&format!("olo-airplay {verb}")),
                Some((verb @ ("stop" | "pause" | "resume"), pid)) if pid.parse::<u32>().is_ok() => spawn(&format!("olo-airplay {verb} --pid {pid}")),
                _ => {}
            },
            Some(("sound", "mute")) => {
                status::toggle_mute();
                if let Some(v) = &mut self.status.volume {
                    v.muted = !v.muted;
                }
            }
            Some(("sound", what)) => {
                use olo_system::audio::Kind;
                match what.split_once(':') {
                    Some(("out", name)) => status::set_default_device(Kind::Output, name.to_owned()),
                    Some(("in", name)) => status::set_default_device(Kind::Input, name.to_owned()),
                    _ => {}
                }
            }
            // AirPods: the service does it (`olo-airpods --mode anc`, …).
            // Voice processing: the service's own command line, as for an
            // agent (`olo-voice --set noise=strong`).
            Some(("voice", what)) => spawn(&format!("olo-voice --set {what}")),
            // DiskBackup: likewise (`olo-diskbackup --now`, `--set enabled=off`).
            Some(("backup", "now")) => spawn("olo-diskbackup --now"),
            Some(("backup", "stop")) => spawn("olo-diskbackup --stop"),
            Some(("backup", what)) if what.starts_with("enabled=") => spawn(&format!("olo-diskbackup --set {what}")),
            Some(("airpods", what)) => {
                let address = self.status.airpods.as_ref().map(|a| a.address.clone()).unwrap_or_default();
                spawn(&format!("olo-airpods --address {address} --{what}"));
            }
            // The phone: its own command line (`olo-phone --copy-code`,
            // `--reconnect`).
            // (And Phone, the app: `olo-phone` with nothing asked.)
            Some(("phone", "open")) => spawn("olo-phone"),
            Some(("phone", what)) => spawn(&format!("olo-phone --{what}")),
            // The supervisor on or off: its settings, which it follows
            // (shown at once; written off the UI thread).
            Some(("perf", "toggle")) => {
                if let Some(sup) = &mut self.status.supervisor {
                    sup.on = !sup.on;
                    let on = sup.on;
                    std::thread::spawn(move || {
                        let mut s = olo_protocol::performance::PerformanceSettings::load();
                        s.enabled = on;
                        if let Err(e) = s.save() {
                            tracing::warn!("supervisor settings: {e}");
                        }
                    });
                }
            }
            Some(("approve", arg)) => self.approve_command(arg),
            Some(("display", output)) => request(Request::FocusDisplay { output: output.to_owned() }),
            // For the display of the Deskbar it was chosen on, and the
            // workspace whose heading it was chosen from.
            Some(("mode", id)) => {
                if let Some(mode) = WindowingMode::from_id(id) {
                    self.set_mode(self.menu_output.clone(), self.menu_workspace, mode);
                }
            }
            // For the display and workspace it was chosen for; at once here
            // too.
            Some(("main-place", i)) => {
                if let Some(place) = i.parse::<usize>().ok().and_then(|i| olo_protocol::Tile::CHOOSABLE.get(i).copied()) {
                    let output = self.menu_output.clone().or_else(|| self.showing.iter().find(|d| d.active).map(|d| d.output.clone()));
                    let key = self.outputs.iter().find(|o| Some(&o.name) == output.as_ref()).map(|o| o.key.clone()).unwrap_or_default();
                    let at = self.menu_workspace.unwrap_or_else(|| self.showing(output.as_deref()));
                    self.tiling.set_main_place(at, &key, place);
                    request(Request::SetMainPlace { place, workspace: self.menu_workspace, output });
                }
            }
            Some(("main-count", n)) => {
                if let Ok(count) = n.parse::<u32>() {
                    let (output, ws, key) = self.menu_place();
                    self.tiling.set_main_count(ws, &key, count);
                    request(Request::SetMainCount { count, workspace: self.menu_workspace, output });
                }
            }
            // (At once here too, so the menu shows it before the settings
            // come back.)
            Some(("layout", id)) => {
                if let Some(layout) = olo_protocol::TilingLayout::from_id(id) {
                    let (output, ws, key) = self.menu_place();
                    self.tiling.set_layout(ws, &key, layout);
                    request(Request::SetTilingLayout { layout, workspace: self.menu_workspace, output });
                }
            }
            // A layout by name: the layout, and Main and Stack's place, for
            // this display's workspace.
            Some(("layout-preset", i)) => {
                if let Some((_, layout, place)) = i.parse::<usize>().ok().and_then(|i| olo_protocol::LAYOUT_PRESETS.get(i).copied()) {
                    let (output, ws, key) = self.menu_place();
                    if let Some(place) = place {
                        self.tiling.set_main_place(ws, &key, place);
                        request(Request::SetMainPlace { place, workspace: self.menu_workspace, output: output.clone() });
                    }
                    self.tiling.set_layout(ws, &key, layout);
                    request(Request::SetTilingLayout { layout, workspace: self.menu_workspace, output });
                }
            }
            Some(("workspace", n)) => {
                if let Ok(index) = n.parse() {
                    request(Request::SwitchWorkspace { index, output: self.menu_output.clone() });
                }
            }
            Some(("move-focused", n)) => {
                if let Some(id) = self.focused_window()
                    && let Ok(index) = n.parse::<u32>()
                    && index < self.workspace.1
                {
                    request(Request::MoveToWorkspace { id, index, output: None });
                }
            }
            Some(("arrange", id)) => request(Request::RunShortcut { id: id.into(), window: self.focused_window(), output: None }),
            Some(("notif", "history")) => spawn("olo-notifications --history"),
            Some(("notif", arg)) => self.do_not_disturb(arg),
            // An application chosen from the menu that is running already
            // opens another window, where the person is (Ben, 2026-11-20:
            // "if i go through the menu as if i want to launch an app
            // again then it should open a new window *on the current
            // display/workspace*"; its row in the list of what's running
            // is what goes to it). With ⌘ held, a copy of its own beside
            // the one running.
            Some(("desktop", id)) => {
                if let Some(e) = self.installed.entries.iter().find(|e| e.id == id).cloned() {
                    let apps: Vec<String> = self.windows.iter().map(|w| w.app_id.clone()).collect();
                    let running = apps.into_iter().find(|app| self.entry(app).is_some_and(|x| x.id == e.id));
                    if CHOSEN_WITH_COMMAND.with(|c| c.get()) && !entry_runs_once(&e) {
                        launch_entry(e, olo_protocol::launch::Mode::NewInstance);
                    } else if let Some(app) = running {
                        another_window(e, &app);
                    } else {
                        launch_unless_on_a_screen(Chosen::Entry(e));
                    }
                }
            }
            _ => match cmd {
                "about" => spawn("olo-preferences about"),
                "find" => spawn("olo-tracker --find"),
                "lock" => request(Request::Lock),
                "logout" => request(Request::Quit),
                "restart" => tell(Msg::Effect(Effect::ConfirmPower(Power::Restart))),
                "shutdown" => tell(Msg::Effect(Effect::ConfirmPower(Power::ShutDown))),
                _ => {}
            },
        }
    }

    /// New word from the notification service: the apps a notification
    /// arrived for since the last shake their dots (not while Do Not
    /// Disturb keeps things quiet).
    fn note_arrivals(&mut self, s: &status::Status) {
        let now = Instant::now();
        self.shaking.retain(|_, at| now.duration_since(*at) < SHAKE);
        let Some(n) = &s.notifications else { return };
        if let Some(seen) = self.notes_seen
            && !n.quiet
        {
            for a in n.apps.iter().filter(|a| a.newest > seen) {
                self.shaking.insert(note_key(a), now);
            }
        }
        let newest = n.apps.iter().map(|a| a.newest).max().unwrap_or_default();
        self.notes_seen = Some(self.notes_seen.map_or(newest, |s| s.max(newest)));
    }

    /// `team`'s application's dots: for its notifications unread, and
    /// (where Preferences ▸ Deskbar has it on) for what it says is unread
    /// or waiting in it (a launcher entry's count above none, or its
    /// wish for attention). None with neither.
    fn notes_of(&mut self, team: &Team) -> Option<Dot> {
        let app_id = team.app_id().to_owned();
        let entry = self.entry(&app_id);
        let badge = self.badge_of(team).filter(|b| b.count.is_some_and(|c| c > 0) || b.urgent).filter(|_| self.unread_dots);
        let (apps, fade) = self.status.notifications.as_ref().map_or((&[][..], None), |n| (n.apps.as_slice(), n.fade_minutes));
        let mine: Vec<&NoteApp> = apps.iter().filter(|a| same_app(a, &app_id, entry.as_ref(), &team.name)).collect();
        if mine.is_empty() && badge.is_none() {
            return None;
        }
        let now = Instant::now();
        let shake_of = |keys: &[String]| keys.iter().filter_map(|k| self.shaking.get(k)).map(|at| now.duration_since(*at).as_secs_f32() / SHAKE.as_secs_f32()).filter(|t| *t < 1.0).reduce(f32::min);
        // Each notification its share, however many apps' they are (a
        // browser's sites).
        let secs = now_secs();
        let weight = |a: &NoteApp| a.count.max(1) as f32;
        let total: f32 = mine.iter().map(|a| weight(a)).sum();
        let notes = (total > 0.0).then(|| (mine.iter().map(|a| a.freshness(fade, secs) * weight(a)).sum::<f32>() / total, mine.iter().map(|a| a.count).sum::<u32>()));
        let note_keys: Vec<String> = mine.iter().map(|a| note_key(a)).collect();
        Some(Dot { notes, notes_shake: shake_of(&note_keys), unread: badge.is_some(), unread_shake: badge.as_ref().and_then(|b| shake_of(&[badge_key(&b.app)])) })
    }

    /// `team`'s application's launcher badge, if it sent one: matched by
    /// its desktop entry, as notifications are.
    fn badge_of(&mut self, team: &Team) -> Option<sni::Badge> {
        let app_id = team.app_id().to_owned();
        let entry = self.entry(&app_id);
        self.badges.iter().find(|b| same_app(&NoteApp { desktop_entry: Some(b.app.clone()), ..Default::default() }, &app_id, entry.as_ref(), &team.name)).cloned()
    }

    /// Whether the applications under `display`'s workspace `ws`'s
    /// heading are the workspace showing on the display of the bar being
    /// drawn, which is lit (another display's, listed after its own, is
    /// not: one place lit, where you are).
    fn lit(&self, display: Option<&str>, ws: Option<u32>) -> bool {
        display == self.drawing_for.as_deref() && ws == Some(self.showing(display))
    }

    /// The ground of the rows under workspace `ws`'s heading: the panel,
    /// or the workspace showing's lit ground (`style::lit_ground`).
    fn ground(&self, pal: &Palette, display: Option<&str>, ws: Option<u32>) -> Rgba {
        if self.lit(display, ws) { style::lit_ground(pal, pal.panel_background) } else { pal.panel_background }
    }

    /// A click on an application's row (Ben, 2026-11-17: "clicking an app
    /// in the deskbar that is already selected and active should hide
    /// that app's windows and then clicking again shows them again"; as
    /// BeOS's Deskbar and every taskbar since): the active application's
    /// windows on this workspace are hidden (minimized); any other's are
    /// shown together (minimized ones too), the one it used last in
    /// front; with none here, go to its newest.
    fn bring_forward(&self, team_key_: &str, on: Option<&str>, ws: Option<u32>) {
        // An application with no window open: a launch handed to it, as
        // starting it again would hand it one, so it opens its window.
        if !self.windows.iter().any(|w| team_key_ == team_key(w))
            && let Some(app) = self.app_of(team_key_)
        {
            std::thread::spawn(move || {
                if !olo_kit::instance::forward(&app, &[]) {
                    tracing::warn!("{app} didn't take a launch to open a window");
                }
            });
            return;
        }
        let team: Vec<&WindowInfo> = self.windows_on(on).filter(|w| team_key_ == team_key(w) && ws.is_none_or(|ws| w.workspace == ws)).collect();
        // Under another workspace's heading: its windows there (and so
        // to that workspace).
        let at = ws.unwrap_or_else(|| self.showing(on));
        match row_click(&team, at, at == self.showing(on)) {
            RowClick::Hide(ids) => ids.into_iter().for_each(|id| request(Request::Minimize { id })),
            RowClick::Show(ids) if !ids.is_empty() => request(Request::ActivateAll { ids }),
            RowClick::Show(_) => {}
        }
    }

    /// The application `team_key_` started again as a copy of its own
    /// (⌘-click): from its installed entry.
    fn launch_again(&mut self, team_key_: &str) {
        let Some(app) = self.app_of(team_key_) else { return };
        let entry = self.entry(&app);
        let runs_once = runs_once(&app) || entry.as_ref().is_some_and(entry_runs_once);
        let started = match entry {
            Some(e) => return launch_entry(e, if runs_once { olo_protocol::launch::Mode::Normal } else { olo_protocol::launch::Mode::NewInstance }),
            // One of Olo's own with no entry installed (a test's home):
            // its program, as Olo names them (olo.terminal, olo-terminal).
            None if olo_xdg::apps::our_app(&app).is_some() => {
                let program = format!("olo-{}", app.strip_prefix("olo.").unwrap_or(&app));
                let envs: &[(&str, &str)] = if runs_once { &[] } else { &[(olo_xdg::NEW_INSTANCE, "1")] };
                olo_xdg::spawn_detached_app_with(&program, &app, envs)
            }
            None => Err(std::io::Error::other("no entry to start it from")),
        };
        if let Err(err) = started {
            tracing::warn!("starting {app} again: {err}");
        }
    }

    fn team_command(&mut self, team_key_: &str, cmd: &str, on: Option<&str>, ws: Option<u32>) {
        let ids: Vec<u64> = self.windows_on(on).filter(|w| team_key_ == team_key(w) && ws.is_none_or(|ws| w.workspace == ws)).map(|w| w.id).collect();
        if let Some(id) = cmd.strip_prefix("win:").and_then(|s| s.parse().ok()) {
            request(Request::Activate { id });
            return;
        }
        if cmd == "group-all" || cmd == "ungroup-all" {
            if let Some(app_id) = self.windows.iter().find(|w| team_key_ == team_key(w)).map(|w| w.app_id.clone()) {
                request(Request::GroupApp { app_id, grouped: cmd == "group-all" });
            }
            return;
        }
        if cmd == "new-window" {
            if let Some(app) = self.app_of(team_key_) {
                std::thread::spawn(move || olo_kit::instance::forward(&app, &["--new-window".to_owned()]));
            }
            return;
        }
        if cmd == "new-instance" {
            if let Some(app) = self.app_of(team_key_)
                && !runs_once(&app)
                && let Some(bin) = app.strip_prefix("olo.").map(|b| format!("olo-{b}"))
                && let Err(e) = olo_xdg::spawn_detached_app_with(&bin, &app, &[(olo_xdg::NEW_INSTANCE, "1")])
            {
                tracing::warn!("launch {bin} again: {e}");
            }
            return;
        }
        if cmd == "quit-app" {
            self.quit_app(team_key_);
            return;
        }
        if cmd == "show-all" {
            if !ids.is_empty() {
                request(Request::ActivateAll { ids });
            }
            return;
        }
        if let Some(screen) = olo_kit::moving::screen_command(cmd) {
            if !ids.is_empty() {
                olo_kit::moving::take_to_screen(screen, ids);
            }
            return;
        }
        // Show on AirPlay: the team's one window, or the one chosen.
        let (window, airplay) = match cmd.strip_prefix("airplay-win:").and_then(|r| r.split_once(':')) {
            Some((id, rest)) => (id.parse::<u64>().ok(), olo_protocol::airplay::menu_command(rest)),
            None => (ids.first().copied().filter(|_| ids.len() == 1), olo_protocol::airplay::menu_command(cmd)),
        };
        match airplay {
            Some(Some(receiver)) => {
                if let Some(w) = window.and_then(|id| self.windows.iter().find(|w| w.id == id)) {
                    let what = olo_protocol::airplay::Shown::Window { id: w.id, title: w.title.clone() };
                    if let Err(e) = olo_protocol::airplay::show_on(receiver, &what) {
                        tracing::warn!("couldn't show the window on AirPlay: {e}");
                    }
                }
                return;
            }
            Some(None) => {
                let _ = olo_protocol::airplay::open_settings();
                return;
            }
            None => {}
        }
        if let Some((index, output)) = cmd.strip_prefix("move:").and_then(|r| r.split_once(':')) {
            let Ok(index) = index.parse::<u32>() else { return };
            requests(ids.into_iter().map(|id| Request::MoveToWorkspace { id, index, output: Some(output.to_owned()) }).collect());
            return;
        }
        if let Some(shortcut) = cmd.strip_prefix("shortcut:") {
            requests(ids.into_iter().map(|id| Request::RunShortcut { id: shortcut.to_owned(), window: Some(id), output: None }).collect());
            return;
        }
        for id in ids {
            match cmd {
                "hide-all" => request(Request::Minimize { id }),
                "close-all" => request(Request::Close { id }),
                _ => {}
            }
        }
    }

    /// Files dropped on the team `key` open with its application.
    fn dropped(&mut self, key: &str, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let Some(handler) = self.handler(key) else { return };
        tracing::debug!(key, ?paths, "dropped");
        std::thread::spawn(move || {
            if let Err(e) = olo_protocol::launch::open_with(&handler, &paths) {
                tracing::warn!("couldn't open the dropped files with {}: {e}", handler.name());
            }
        });
    }

    /// Ticks the clock: every bar drawn again on the next minute (or
    /// second, when it shows them), and nothing between.
    /// Takes word from app_server, the watchers and the tray: what the
    /// app is to do about it (every bar drawn again, unless it says
    /// less).
    fn take(&mut self, m: Msg) -> Taken {
        let proxy = olo_kit::proxy();
        match m {
            Msg::Windows(w) => self.set_windows(w),
            Msg::MapsCleared => self.maps.clear(),
            Msg::WorkspaceMap(output, revision, windows) => {
                if revision == 0 {
                    self.maps.remove(&output);
                } else {
                    self.maps.insert(output.clone(), pager::Map { revision, windows, cache: Default::default() });
                }
                return Taken::Map(output);
            }
            Msg::Apps(apps) => self.set_apps(apps),
            Msg::Workspace(cur, count, showing) => {
                self.workspace = (cur, count);
                self.showing = showing;
            }
            Msg::Status(s) => {
                self.note_arrivals(&s);
                if s.portal != self.status.portal {
                    self.tell_portal(s.portal.as_ref());
                }
                self.status = s;
            }
            Msg::Arrangement(undo, redo) => self.arrangement = (undo, redo),
            Msg::Power(p) => {
                // (Nothing read for widgets nobody can see.)
                self.live.pause(p.display_asleep || p.locked, &proxy);
                self.power_policy = p.policy;
                self.caffeinated = p.caffeinated;
                self.caffeinated_until = p.caffeinated_until;
                self.caffeinated_lid = p.caffeinated_lid;
                if let Some(note) = self.approval.update(p.auto_approve_until, p.auto_approve_rejected) {
                    let notes = self.approval_notes.get_or_insert_with(|| olo_kit::notify::Notifier::with_events("Olo", "olo-deskbar", |_| {}));
                    notes.show(None, note);
                }
            }
            Msg::Settings(s) => {
                let seconds = s.clock.show_seconds != self.clock.show_seconds;
                // Changing the count alone need not switch workspaces.
                self.workspace.1 = s.workspaces;
                self.clock = s.clock;
                self.menu_icons = s.menu_icons;
                self.tiling = s.tiling;
                self.keys = s.keys;
                self.unread_dots = s.unread_dots;
                self.folded = s.folded && s.spot.can_fold();
                self.others_collapsed = s.others_collapsed;
                self.running_group = s.running_group;
                self.spot = s.spot;
                for map in self.maps.values_mut() {
                    map.cache.get_mut().retain(|id, _| s.widgets.iter().any(|w| w.id == *id && w.is_pager()));
                }
                self.glances.set(&s.widgets, &proxy);
                self.live.set(s.widgets, &proxy);
                if seconds {
                    return Taken::Seconds(self.clock.show_seconds);
                }
            }
            // Each bar draws its display's number and name: drawn again
            // now (a display told who it is, the main one changed).
            Msg::Outputs(outputs) => {
                for map in self.maps.values_mut() {
                    map.cache.get_mut().clear();
                }
                self.outputs = outputs;
                return Taken::Displays;
            }
            Msg::AppImages(found) => self.appimages = found,
            Msg::Home(home) => {
                self.home = home;
                return Taken::Nothing;
            }
            Msg::Installed(installed) => {
                self.installed = installed;
                self.scanning = false;
                self.installed_known = true;
                self.entries.clear();
                self.ask_processes();
            }
            // Only the widgets drawn again (and the tip of one the
            // pointer is on): not the bar.
            Msg::Meters(batch) => {
                for news in self.live.add(batch) {
                    self.tell_pool(&news);
                }
                return Taken::Meters(self.retip());
            }
            Msg::Top(id, top) => {
                self.live.set_top(id, top);
                return Taken::Retip(self.retip());
            }
            Msg::Sources(sources) => self.sources = sources,
            // (Drawn again only if one changed: a timeline's shape may have,
            // so the bars lay out again.)
            Msg::Glances => {
                if !self.glances.reread() {
                    return Taken::Nothing;
                }
                return Taken::Widgets;
            }
            Msg::GlanceEnded(app) => {
                self.glances.ended(app, &proxy);
                return Taken::Nothing;
            }
            Msg::InboxWidgets => return Taken::Widgets,
            Msg::InboxCleared { widget, generation, result } => {
                let out = self.glances.finish_clear_all(widget, generation, result);
                if let Some(req) = out.undo_now {
                    enqueue_inbox_op(InboxOp::UndoClear(req));
                }
                return if out.redraw { Taken::Widgets } else { Taken::Nothing };
            }
            Msg::InboxUndone { widget, generation, result } => {
                return if self.glances.finish_undo(widget, generation, result) { Taken::Widgets } else { Taken::Nothing };
            }
            Msg::InboxTimer => {
                return if self.glances.tick_timers(Instant::now()) { Taken::Widgets } else { Taken::Nothing };
            }
            Msg::Tray(tray) => {
                // Pictures no item has any more go.
                self.tray_pictures.retain(|(key, serial, _), _| tray.items.iter().any(|i| i.key == *key && i.serial == *serial));
                self.tray_apps = tray.items;
                // More unread (or a wish for attention) shakes the dot.
                let now = Instant::now();
                for b in &tray.badges {
                    let before = self.badges.iter().find(|o| o.app == b.app);
                    if b.count.unwrap_or(0) > before.and_then(|o| o.count).unwrap_or(0) || (b.urgent && !before.is_some_and(|o| o.urgent)) {
                        self.shaking.insert(badge_key(&b.app), now);
                    }
                }
                self.badges = tray.badges;
            }
            // (The app's own: not the model's.)
            Msg::PowerButton(_) | Msg::Changed | Msg::Tick | Msg::Displays | Msg::BarClosing(_) | Msg::Effect(_) | Msg::Approve(_) => {}
        }
        Taken::Changed
    }

    /// The widget the pointer is on, whose tip (its reading and the
    /// processes using most) is made again.
    fn retip(&self) -> Option<u32> {
        let id = self.live.hovered()?;
        self.live.widgets.iter().any(|w| w.id == id).then_some(id)
    }

    /// Widget `id`'s tip, a card (`widgets::Live::card`).
    fn card(&self, id: u32) -> Option<std::rc::Rc<olo_kit::card::Card>> {
        let w = self.live.widgets.iter().find(|w| w.id == id)?;
        // (A divider says nothing: no card.)
        if w.measure.is_divider() {
            return None;
        }
        if matches!(w.measure, olo_protocol::deskbar::Measure::App { .. }) {
            return Some(std::rc::Rc::new(self.glances.card(w)));
        }
        Some(std::rc::Rc::new(self.live.card(w, &self.sources)))
    }

    /// Widget `w`'s tip in words: an app's from what it gives.
    fn widget_tip(&self, w: &olo_protocol::deskbar::Widget) -> String {
        if w.measure.is_divider() {
            return String::new();
        }
        if matches!(w.measure, olo_protocol::deskbar::Measure::App { .. }) { self.glances.tip(w) } else { self.live.tip(w, &self.sources) }
    }

    /// A network behind a captive portal: said in a notification as it's
    /// first seen ("Sign in to “Airport Wi-Fi”", Open Sign-In Page; a
    /// click opens the page too), taken away once it's signed in to, and
    /// not said again for that network until it wants a sign-in again
    /// (Ben, 2026-11-13: "a tray icon + notification should appear about
    /// it and clicking the tray icon or link in notification should open
    /// the portal page").
    fn tell_portal(&mut self, now: Option<&olo_system::network::Portal>) {
        use olo_kit::notify::{Note, NoteEvent, NoteKind, Notifier};
        let (notes, current) = self.portal_notes.get_or_insert_with(|| {
            let current: Arc<Mutex<Option<olo_system::network::Portal>>> = Default::default();
            let opens = current.clone();
            let notes = Notifier::with_events("Network", "olo-preferences", move |e| {
                if let NoteEvent::Action { key, .. } = e
                    && (key == "default" || key == "open")
                    && let Some(p) = opens.lock().unwrap().clone()
                {
                    olo_system::network::open_portal(&p);
                }
            });
            (notes, current)
        });
        *current.lock().unwrap() = now.cloned();
        match (now, self.portal_told.take()) {
            // Still the network told of: nothing more to say.
            (Some(p), Some((told, id))) if told == p.network => self.portal_told = Some((told, id)),
            (Some(p), was) => {
                let note = Note::new(olo_kit::tr!("Sign in to “{}”", p.network))
                    .body("This network wants you to sign in on its page before it lets anything through.")
                    .icon("browser")
                    .kind(NoteKind::Important)
                    .action("open", "Open Sign-In Page");
                let id = notes.show(was.map(|(_, id)| id), note);
                self.portal_told = Some((p.network.clone(), id));
            }
            // Signed in (or left): its notification goes.
            (None, Some((_, id))) => notes.close(id),
            (None, None) => {}
        }
    }

    /// A Token Pool widget's quota ran out on every account, or came
    /// back: said in a notification (as Token Pool's, opening it when
    /// clicked), the one before for that quota replaced.
    fn tell_pool(&mut self, news: &widgets::PoolNews) {
        use olo_kit::notify::{Note, NoteEvent, NoteKind, Notifier};
        let (notes, ids) = self.pool_notes.get_or_insert_with(|| {
            let notes = Notifier::with_events("Token Pool", "olo-pool", |e| {
                if let NoteEvent::Action { key, .. } = e
                    && (key == "default" || key == "open")
                {
                    let _ = olo_xdg::spawn_detached("olo-pool");
                }
            });
            (notes, HashMap::new())
        });
        let (summary, body) = news.said();
        let note = Note::new(summary).body(body).icon("token-pool").kind(if news.out { NoteKind::Important } else { NoteKind::Information }).action("open", "Open Token Pool");
        let key = serde_json::to_string(&news.measure).unwrap_or_default();
        let id = notes.show(ids.get(&key).copied(), note);
        ids.insert(key, id);
    }
}

/// What the app does about word the model took.
enum Taken {
    Map(String),
    /// Every bar drawn again.
    Changed,
    /// The clock shows seconds now, or doesn't: its tick follows.
    Seconds(bool),
    /// The displays changed: a bar on each, each drawn again.
    Displays,
    /// A reading came: the bars' widgets drawn again, and the tip of the
    /// one the pointer is on (its id).
    Meters(Option<u32>),
    /// That tip alone.
    Retip(Option<u32>),
    /// What a widget shows changed, and maybe its height: the bars laid
    /// out and their widgets drawn again (the layer over a bar is drawn
    /// apart from it: an inbox went on showing a card dismissed
    /// elsewhere until the pointer moved).
    Widgets,
    /// Nothing to draw.
    Nothing,
}

/// Whether `app_id` is one of ours that opens a new window when asked.
/// Another window of `entry`'s application, running as `app`: asked of
/// the copy running where it's one of Olo's that opens several
/// (`--new-window`, as the row's "New Window" asks), of a Chromium
/// browser by its own flag (run again without it, it's a window too,
/// but in the profile it used last, wherever that was), and of any
/// other program by running it again, which is how most open a window.
/// One of Olo's with a single window comes forward: it has no second.
/// The window opens on the display and workspace the person is on, as
/// every new window does.
fn another_window(entry: DesktopEntry, app: &str) {
    if new_window_app(app) {
        let app = app.to_owned();
        std::thread::spawn(move || olo_kit::instance::forward(&app, &["--new-window".to_owned()]));
        return;
    }
    use olo_protocol::launch::Mode;
    launch_entry(entry, if olo_protocol::app_keys::CHROMIUM_APPS.contains(&app) { Mode::NewWindow } else { Mode::Normal });
}

fn launch_entry(entry: desktop_entry::DesktopEntry, mode: olo_protocol::launch::Mode) {
    std::thread::spawn(move || {
        if let Err(err) = olo_protocol::launch::desktop(&entry, mode) {
            tracing::warn!("launch {}: {err}", entry.id);
        }
    });
}

/// The agent screen where application `entry` has windows (its program
/// taken there), the app id they have, and their ids: each screen's
/// app_server asked, a second at most each.
fn on_a_screen(what: &Chosen) -> Option<(olo_kit::moving::RunningScreen, String, Vec<u64>)> {
    for s in olo_kit::moving::screens() {
        let Ok(c) = olo_protocol::Client::connect_to(&s.olo_socket) else { continue };
        let mut c = c.answers_within(std::time::Duration::from_secs(1));
        let Ok(olo_protocol::Reply::Windows { windows }) = c.request(&olo_protocol::Request::ListWindows) else { continue };
        // (Not one whose own connection is here still, its windows on the
        // screen lent one by one: what it opens now opens here.)
        let theirs: Vec<&olo_protocol::WindowInfo> = windows.iter().filter(|w| what.is(&w.app_id)).filter(|w| w.pid.and_then(|p| olo_kit::moving::opens_here(p as u32)) != Some(true)).collect();
        if let Some(first) = theirs.first() {
            let app = first.app_id.clone();
            let ids = theirs.iter().map(|w| w.id).collect();
            return Some((s, app, ids));
        }
    }
    None
}

/// Tracker, which draws the desktop: part of the desktop shell, as
/// Deskbar is, so its row offers no Quit (Tracker refuses one anyway:
/// the session would only start it again).
fn desktop_shell(app_id: &str) -> bool {
    app_id == "olo.tracker"
}

/// Apps of Olo's that run once, so nothing starts a second copy of them
/// beside themselves: Mail, whose Quit marker is shared and whose service
/// one copy's Quit would stop under another; Tracker, whose desktop role
/// is one process's; Chrome, one program to a profile. A launch of one
/// goes to the copy running (opens its window) as any click does.
fn runs_once(app_id: &str) -> bool {
    matches!(app_id, "olo.mail" | "olo.tracker" | "olo.chrome")
}

/// `runs_once` for a program word (`olo-mail`, or its path): its Olo app
/// id.
fn runs_once_program(program: &str) -> bool {
    let name = std::path::Path::new(program).file_name().and_then(|n| n.to_str()).unwrap_or(program);
    name.strip_prefix("olo-").is_some_and(|b| runs_once(&format!("olo.{b}")))
}

/// `runs_once` for a launcher command line (`olo-mail …`): its program's
/// Olo app id.
fn runs_once_bin(bin: &str) -> bool {
    bin.split_whitespace().next().is_some_and(runs_once_program)
}

/// Whether a desktop entry launches an app that runs once, from its
/// parsed Exec words (quotes and escapes as the desktop entry parser
/// reads them).
fn entry_runs_once(entry: &DesktopEntry) -> bool {
    entry.exec_words().first().is_some_and(|program| runs_once_program(program))
}

fn new_window_app(app_id: &str) -> bool {
    app_id.strip_prefix("olo.").is_some_and(|rest| olo_xdg::apps::NEW_WINDOW.contains(&format!("olo-{rest}").as_str()))
}

/// Show beside each of the Olo menu's commands that app_server also has
/// as a shortcut (`find`, `lock`, `arrange:` and a shortcut id) the keys
/// the person has for it.
fn add_keys(menu: &mut Menu, profile: &KeyboardProfile) {
    for item in &mut menu.items {
        match item {
            MenuItem::Action(a) => {
                // A mode's item shows the keys that turn it on or off.
                let id = match a.command.as_str() {
                    "mode:auto_tiling" => "auto-tiling",
                    "mode:focus" => "focus-mode",
                    c => c.strip_prefix("arrange:").unwrap_or(c),
                };
                if let Some(info) = shortcuts::by_id(id) {
                    a.keys = shortcuts::keys_for(info, profile).first().map(|c| c.label(profile.platform).into());
                }
            }
            MenuItem::Submenu(m) => add_keys(m, profile),
            MenuItem::Separator => {}
        }
    }
}

/// Whether this is the Deskbar of an agent's screen (`OLO_SCREEN`): a
/// desktop nobody sits at. (`OLO_DESKBAR_DEMO_PERSON=1`: a screen that
/// stands for a person's desktop, for the README's pictures, which are
/// taken on one, tools/dev/readme-shots: its Deskbar is as a person's.)
fn on_an_agents_screen() -> bool {
    static AGENTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AGENTS.get_or_init(|| std::env::var_os("OLO_SCREEN").is_some_and(|s| !s.is_empty()) && std::env::var_os("OLO_DESKBAR_DEMO_PERSON").is_none_or(|v| v != "1"))
}

/// The live widgets this Deskbar shows of those the person set: none on
/// an agent's screen, and its clock without seconds. Widgets measure
/// every second and move as they do, and a clock with seconds is a new
/// picture every second: on a screen nobody sits at, that was all that
/// ever changed on it, and it kept the whole screen at work without
/// end. Measured on ten agents' screens sitting still (2026-11-20):
/// each Deskbar woke 38 times a second, each screen's app_server 47
/// times to draw what it drew, and each screen's recorder read a whole
/// picture a second to keep what changed, together a fifth of a
/// processor and gigabytes of recordings of meters a day. The
/// person's own Deskbar has theirs; an agent reads what it needs
/// through its tools.
fn widgets_here(widgets: Vec<olo_protocol::deskbar::Widget>) -> Vec<olo_protocol::deskbar::Widget> {
    if on_an_agents_screen() { Vec::new() } else { widgets }
}

fn settings_msg(settings: olo_protocol::Settings) -> Msg {
    let mut settings = settings;
    if on_an_agents_screen() {
        settings.clock.show_seconds = false;
    }
    Msg::Settings(Settings {
        workspaces: settings.workspace_count,
        clock: settings.clock,
        menu_icons: settings.appearance.menu_icons,
        tiling: settings.tiling,
        keys: settings.keyboard.profile,
        unread_dots: settings.deskbar.unread_dots,
        folded: settings.deskbar.is_folded(),
        others_collapsed: settings.deskbar.others_collapsed,
        running_group: settings.deskbar.running_group,
        spot: settings.deskbar.spot(),
        widgets: widgets_here(settings.deskbar.widgets),
    })
}

/// `menu` and its submenus with no icons (Appearance ▸ Show icons in the
/// Deskbar menu, off).
fn without_icons(mut menu: Menu) -> Menu {
    menu.icon = None;
    menu.items = menu
        .items
        .into_iter()
        .map(|item| match item {
            MenuItem::Action(mut a) => {
                a.icon = None;
                MenuItem::Action(a)
            }
            MenuItem::Submenu(m) => MenuItem::Submenu(without_icons(m)),
            sep => sep,
        })
        .collect();
    menu
}

/// Each share, said, with Stop Sharing under it.
/// DiskBackup's menu, as it is now (its state read as it opens: what it's
/// doing and did, then Back Up Now or Stop, Pause or Resume, Restore
/// Files…, the app).
fn backup_menu(clock: &olo_protocol::ClockSettings) -> Menu {
    use olo_protocol::diskbackup::{Doing, Settings, State};
    let (s, st) = (Settings::load(), State::load());
    let now = now_secs() as i64;
    // "at 14:05", "yesterday at 14:05", "tomorrow at 9:00", "3 days ago".
    let when = |t: i64| {
        let at = status::time_of_day(t.max(0) as u64, clock);
        match status::local_day(now) - status::local_day(t) {
            0 => format!("at {at}"),
            1 => olo_kit::tr!("yesterday at {}", at),
            -1 => olo_kit::tr!("tomorrow at {}", at),
            d if d > 0 => olo_kit::words::count(d as u64, "1 day ago", "{n} days ago"),
            d => olo_kit::words::count((-d) as u64, "in 1 day", "in {n} days"),
        }
    };
    let count = |n: u64| {
        let digits = n.to_string();
        let mut grouped = String::new();
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        if n == 1 { "1 file".to_owned() } else { format!("{grouped} files") }
    };
    let mut said: Vec<String> = Vec::new();
    match &st.doing {
        // What, how far through how much, how long, files, what's new
        // and sent: DiskBackup's own words (its window says the same).
        Doing::BackingUp => said.extend(st.progress.clone().unwrap_or_default().lines(&s, now)),
        Doing::Pruning => said.push(olo_kit::words::tr("Tidying: letting go of old snapshots").into()),
        Doing::Restoring => said.push("Restoring".into()),
        Doing::Erasing => said.push(olo_kit::words::tr("Erasing every backup, to start fresh").into()),
        Doing::Validating => said.push(olo_kit::words::tr("Validating backups: reading them back").into()),
        Doing::Deleting { what } => {
            let p = st.progress.clone().unwrap_or_default();
            let what = olo_kit::words::of_said(what);
            said.push(if p.total_files > 0 { olo_kit::tr!("Deleting {}: {} of {}", what, count(p.files), count(p.total_files)) } else { olo_kit::tr!("Deleting {}", what) });
        }
        Doing::Waiting { why } => said.push(olo_kit::tr!("Waiting: {}", olo_kit::words::of_said(why))),
        Doing::Idle if st.pid == 0 => said.push(olo_kit::words::tr("The DiskBackup service isn’t running").into()),
        Doing::Idle => {}
    }
    match (&st.last, st.last_ok) {
        // Stopped by the person: calmly, and what it got through.
        (Some(l), ok) if l.stopped() && st.doing == Doing::Idle => {
            said.push(olo_kit::tr!("You stopped the backup {}", when(l.time)));
            if let Some(u) = &st.unfinished {
                said.push(if u.files > 0 {
                    format!("{} ({}) done so far: Back Up Now goes on", olo_protocol::diskbackup::words::plural(u.files, "file"), olo_protocol::diskbackup::words::size(u.bytes))
                } else {
                    olo_kit::words::tr("Back Up Now goes on from where it got to").into()
                });
            }
            if let Some(t) = ok {
                said.push(olo_kit::tr!("Last backed up whole {}", when(t)));
            }
        }
        (Some(l), ok) if l.error.is_some() && st.doing == Doing::Idle => {
            let mut why = olo_kit::words::of_said(l.error.as_deref().unwrap_or_default());
            if why.chars().count() > 60 {
                why = format!("{}…", why.chars().take(59).collect::<String>());
            }
            said.push(olo_kit::tr!("The backup {} didn’t finish: {}", when(l.time), why));
            if let Some(t) = ok {
                said.push(olo_kit::tr!("Last backed up whole {}", when(t)));
            }
        }
        (_, Some(t)) if st.doing == Doing::BackingUp => said.push(olo_kit::tr!("Last backed up {}", when(t))),
        (_, Some(t)) => said.push(olo_kit::tr!("Backed up {}", when(t))),
        _ => said.push(olo_kit::words::tr("Not backed up yet").into()),
    }
    if let Some(n) = st.next.filter(|_| st.doing == Doing::Idle) {
        said.push(format!("Next {}", when(n)));
    }
    let mut m = Menu::new("DiskBackup");
    for line in said {
        m = m.item(line, "").enabled(false);
    }
    let busy = matches!(st.doing, Doing::BackingUp | Doing::Pruning | Doing::Validating | Doing::Deleting { .. });
    m = m.separator();
    let stop = match st.doing {
        Doing::Pruning => "Stop Tidying",
        Doing::Validating => "Stop Validating",
        Doing::Deleting { .. } => "Stop Deleting",
        _ => "Stop Backing Up",
    };
    m = if busy { m.item(stop, "backup:stop") } else { m.item("Back Up Now", "backup:now").enabled(st.pid != 0 && s.enabled) };
    m = if s.enabled { m.item("Pause Backups", "backup:enabled=off") } else { m.item("Resume Backups", "backup:enabled=on") };
    m.separator().item("Restore Files…", "run:olo-diskbackup --restore-window").item("DiskBackup…", "run:olo-diskbackup")
}

/// What a play is, in a line: "A film.mp4 on Front Room".
fn play_said(p: &olo_protocol::airplay::Playing) -> String {
    let doing = match p.state.as_str() {
        "paused" => " (paused)",
        "loading" => " (loading)",
        _ => "",
    };
    format!("{} on {}{doing}", p.title, p.receiver)
}

/// Whether a play is going on (a film playing, a screen showing), and
/// can be paused.
fn play_going(p: &olo_protocol::airplay::Playing) -> bool {
    p.state == "playing" || p.state == "showing"
}

/// The films playing on AirPlay receivers: each with Pause (or Resume)
/// and Stop.
fn airplay_menu(plays: &[olo_protocol::airplay::Playing]) -> Menu {
    let mut m = Menu::new("AirPlay");
    for (i, p) in plays.iter().enumerate() {
        if i > 0 {
            m = m.separator();
        }
        m = m.item(play_said(p), "").enabled(false);
        m = if p.paused() { m.item("Resume", format!("airplay:resume:{}", p.pid)) } else { m.item("Pause", format!("airplay:pause:{}", p.pid)).enabled(play_going(p)) };
        m = m.item("Stop", format!("airplay:stop:{}", p.pid));
    }
    if plays.len() > 1 {
        m = m.separator().item("Stop All", "airplay:stop:all");
    }
    m.separator().settings_item("airplay", "pref:airplay")
}

/// The agent screens' menu (right click): watch them, or show one on an
/// AirPlay receiver.
fn screens_menu(screens: &[olo_kit::moving::RunningScreen], paired: &[olo_protocol::airplay::Paired]) -> Menu {
    let m = Menu::new("Agent Screens").item(if screens.len() == 1 { "Watch Agent Screen" } else { "Watch Agent Screens" }, "run:olo-screen watch").separator();
    match screens {
        [one] => m.submenu(Menu::airplay("Show on AirPlay", paired, &format!("screen-airplay:{}:", one.name))),
        many => {
            let mut each = Menu::new("Show on AirPlay");
            for s in many {
                each = each.submenu(Menu::airplay(&s.label, paired, &format!("screen-airplay:{}:", s.name)));
            }
            m.submenu(each)
        }
    }
}

fn sharing_menu(shares: &[olo_protocol::sharing::Share]) -> Menu {
    let mut m = Menu::new("Sharing");
    for (i, s) in shares.iter().enumerate() {
        if i > 0 {
            m = m.separator();
        }
        // (A program controlling the computer: the RemoteDesktop portal.)
        let stop = if s.control.is_empty() { "Stop Sharing" } else { "Stop Remote Control" };
        m = m.item(olo_protocol::SharingState::said(s), "").enabled(false).item(stop, format!("share:{}", s.session));
    }
    if shares.len() > 1 {
        m = m.separator().item("Stop All", "share:all");
    }
    m
}

/// The speaker's menu (right click): where sound goes and comes from,
/// mute, and while AirPods play, their levels, noise control, listening
/// features and quality, and the way to the settings.
fn sound_menu(devices: Option<&olo_system::audio::Devices>, pods: Option<&olo_protocol::airpods::AirPods>, muted: bool, voice: &olo_protocol::voice::Settings) -> Menu {
    let mut m = Menu::new("Sound");
    if let Some(d) = devices {
        m = m.item("Output", "").enabled(false);
        // None: sound goes nowhere (never forced onto the only device).
        m = m.item("None", format!("sound:out:{}", olo_system::audio::NO_OUTPUT)).checked(d.no_output);
        for o in &d.outputs {
            m = m.item(o.description.clone(), format!("sound:out:{}", o.name)).checked(o.is_default && !d.no_output);
        }
        m = m.separator().item("Input", "").enabled(false);
        for i in &d.inputs {
            m = m.item(i.description.clone(), format!("sound:in:{}", i.name)).checked(i.is_default);
        }
        m = m.separator();
    }
    m = m.item("Mute", "sound:mute").checked(muted);
    m = voice_items(m.separator(), voice);
    let playing = |p: &&olo_protocol::airpods::AirPods| devices.and_then(|d| d.default_device(olo_system::audio::Kind::Output)).is_some_and(|o| o.name == p.sound.output);
    if let Some(p) = pods.filter(playing) {
        m = airpods_items(m.separator(), p);
        if p.abilities.adaptive
            && p.linked
            && let Some(on) = p.settings.personalized_volume
        {
            m = m.item("Personalized Volume", format!("airpods:set personalized-volume {}", if on { "off" } else { "on" })).checked(on);
        }
        if !p.sound.card.is_empty() {
            m = m.item("Music Quality (AAC)", "airpods:quality music").checked(p.sound.high_quality).item("Call Quality, with Microphone", "airpods:quality calls").checked(!p.sound.high_quality);
        }
        m = m.separator().item("AirPods Preferences…", "pref:airpods");
    } else {
        m = m.separator();
    }
    m.item("Sound Preferences…", "pref:sound")
}

/// Voice processing (olo-voice): on or off, and in a submenu what for,
/// how much noise, echo and level.
fn voice_items(m: Menu, v: &olo_protocol::voice::Settings) -> Menu {
    use olo_protocol::voice::{Mode, Model, Noise};
    let flip = |key: &str, on: bool| format!("voice:{key}={}", if on { "off" } else { "on" });
    let m = m.item("Clean Up Microphone Sound", flip("enabled", v.enabled)).checked(v.enabled);
    if !v.enabled {
        return m;
    }
    let mut sub = Menu::new("Voice Processing");
    for mode in Mode::ALL {
        sub = sub.item(format!("For {}", mode.label()), format!("voice:mode={}", mode.label().to_lowercase())).checked(v.mode == mode);
    }
    sub = sub.separator().item("Background Noise", "").enabled(false);
    for n in Noise::ALL {
        let word = match n {
            Noise::Full => "full".to_owned(),
            _ => n.label().to_lowercase(),
        };
        sub = sub.item(n.label(), format!("voice:noise={word}")).checked(v.noise == n);
    }
    sub = sub.separator().item("Noise Model", "").enabled(false);
    for model in Model::ALL {
        sub = sub.item(model.label(), format!("voice:model={}", model.word())).checked(v.model == model).enabled(v.noise != Noise::Off);
    }
    sub = sub
        .separator()
        .item("Cancel Echo from the Speakers", flip("echo", v.echo_cancellation))
        .checked(v.echo_cancellation)
        .item("Even Out the Voice's Level", flip("normalize", v.normalize))
        .checked(v.normalize);
    m.submenu(sub)
}

/// The phone's tray menu: how it stands, a one-time code that has just
/// come (copied), trying it again while it's out of reach, and the way
/// to its settings.
fn phone_menu(phone: &olo_protocol::phone::PhoneState) -> Menu {
    // (Its own picture by its name: `olo_protocol::phone::picture`.)
    let mut m = Menu::new("Phone").item(format!("{}: {}", phone.name, phone.words()), "").icon(phone.picture()).enabled(false).separator().item("Open Phone", "phone:open");
    if phone.code_at.is_some() {
        m = m.item("Copy the Code That Just Came", "phone:copy-code");
    }
    if !phone.link.connected() {
        m = m.item("Try the Phone Again", "phone:reconnect");
    }
    // A call ringing or on, taken here (`olo-phone --answer`,
    // `--hang-up`).
    if let Some(call) = phone.call {
        m = m.separator().item(call.words(), "").enabled(false);
        if call == olo_protocol::phone::CallState::Ringing {
            m = m.item("Answer", "phone:answer").item("Decline", "phone:hang-up");
        } else {
            m = m.item("Hang Up", "phone:hang-up");
        }
    }
    // What it's playing, and its remote control (`olo-phone --music`).
    if let Some(music) = &phone.music {
        let mut line = music.line();
        if line.chars().count() > PHONE_TRACK {
            line = line.chars().take(PHONE_TRACK - 1).chain(['\u{2026}']).collect();
        }
        m = m
            .separator()
            .item(line, "")
            .enabled(false)
            .item(if music.playing { "Pause" } else { "Play" }, "phone:music toggle")
            .item("Next", "phone:music next")
            .item("Previous", "phone:music previous");
    }
    m.separator().item("Phone Preferences…", "pref:phone")
}

/// How much of what the phone plays its menu shows.
const PHONE_TRACK: usize = 48;

/// AirPods' tray menu: their levels, noise control, Conversation
/// Awareness, and the way to their settings and the sound's.
fn airpods_menu(pods: &olo_protocol::airpods::AirPods) -> Menu {
    airpods_items(Menu::new("AirPods"), pods).separator().item("Disconnect", "airpods:disconnect").item("AirPods Preferences…", "pref:airpods").item("Sound Preferences…", "pref:sound")
}

/// AirPods' name and levels, noise control and Conversation Awareness,
/// added to `m` (their own menu, and the speaker's).
fn airpods_items(mut m: Menu, pods: &olo_protocol::airpods::AirPods) -> Menu {
    use olo_protocol::airpods::ListeningMode;
    m = m.item(pods.name.clone(), "").enabled(false);
    let levels = pods.levels();
    if !levels.is_empty() {
        m = m.item(levels, "").enabled(false);
    }
    if pods.abilities.noise_control && pods.linked {
        m = m.separator();
        for mode in ListeningMode::ALL.into_iter().filter(|x| *x != ListeningMode::Adaptive || pods.abilities.adaptive) {
            m = m.item(mode.label(), format!("airpods:mode {}", mode.word())).checked(pods.settings.listening_mode == Some(mode));
        }
    }
    if let Some(on) = pods.settings.conversation_awareness.filter(|_| pods.linked) {
        m = m.separator().item("Conversation Awareness", format!("airpods:set conversation-awareness {}", if on { "off" } else { "on" })).checked(on);
    }
    m
}

/// The supervisor's tray menu: on or off, what it found (each to its
/// process in Activity Monitor), and the way to all of it.
fn supervisor_menu(on: bool, st: &olo_protocol::performance::SupervisorState) -> Menu {
    const SHOWN: usize = 6;
    let mut m = Menu::new("Supervisor").item("Keep the Desktop Responsive", "perf:toggle").checked(on).separator();
    if !on {
        m = m.item("Off", "").enabled(false);
    } else if st.findings.is_empty() {
        m = m.item("Nothing Found", "").enabled(false);
    }
    if on {
        for f in st.findings.iter().take(SHOWN) {
            m = m.item(format!("{}: {} ({}){}", f.kind.title(), f.name, f.pid, if f.urgent { ", Urgent" } else { "" }), format!("run:olo-activity --inspect {}", f.pid));
        }
        if st.findings.len() > SHOWN {
            m = m.item(olo_kit::words::count((st.findings.len() - SHOWN) as u64, "And 1 More", "And {n} More"), "run:olo-activity --section supervisor");
        }
        if !st.lowered.is_empty() {
            let n = st.lowered.len();
            m = m.item(olo_kit::words::count(n as u64, "1 Background Process Lowered", "{n} Background Processes Lowered"), "run:olo-activity --section supervisor");
        }
    }
    m.separator().item("Show in Activity Monitor", "run:olo-activity --section supervisor").item("Performance Preferences…", "pref:performance")
}

/// A link's tray icon: a click (either button) opens the link's menu,
/// read as it opens, which ends with Network's preferences on its tab.
fn link_hit(h: Element, r: Bounds<Pixels>, kind: olo_system::network::Kind, model: &Model, view: &ViewRef<BarView>) -> Element {
    let (m, v) = (model.clone(), view.clone());
    h.on_any_button(move |e, cx| match button(e) {
        MouseButton::Left | MouseButton::Right => {
            let mm = m.clone();
            let key = if kind == olo_system::network::Kind::Wifi { "tray:wifi" } else { "tray:ethernet" };
            open_menu(cx, &v, key, r, link_menu(kind, &status::links()), move |cmd, cx| run(&mm, cmd, cx));
        }
        _ => {}
    })
}

/// A link's menu: what it's joined to, whether it carries the traffic
/// (the default route) or stands by, its addresses, router, DNS servers,
/// rate and what has gone through it (the interface's counters, read as
/// it opens), as a Mac's Option-click on Wi-Fi shows; and Network's
/// preferences.
fn link_menu(kind: olo_system::network::Kind, l: &olo_system::network::Links) -> Menu {
    use olo_system::network::{self as net, Kind};
    let row = |m: Menu, text: String| m.item(text, "").enabled(false);
    let (name, other, dev) = match kind {
        Kind::Wifi => ("Wi-Fi", "Ethernet", l.wifi_device.as_ref()),
        _ => ("Ethernet", "Wi-Fi", l.wired.as_ref()),
    };
    let mut m = Menu::new(name);
    let joined = match kind {
        Kind::Wifi => l.wifi.as_ref().and_then(|w| w.ssid.clone()),
        _ => dev.and_then(|d| d.connection.clone()),
    };
    m = row(
        m,
        match &joined {
            Some(j) => format!("{name}: {j}"),
            None => olo_kit::tr!("{}: Not Connected", name),
        },
    );
    if let Some(d) = dev.filter(|d| d.connected()) {
        match l.primary {
            Some(p) if p == kind => m = row(m, olo_kit::words::tr("In Use for Internet Traffic").into()),
            Some(_) => m = row(m, olo_kit::tr!("Standing By: {} Is in Use", other)),
            None => {}
        }
        // Behind a captive portal: its sign-in page, first.
        if l.portal.as_ref().is_some_and(|p| p.device == d.path) {
            m = row(m, olo_kit::words::tr("Sign-In Needed").into()).item("Open Sign-In Page", "portal:open");
        }
        m = m.separator();
        if kind == Kind::Wifi
            && let Some(w) = &l.wifi
        {
            m = row(m, format!("Signal: {}%", w.strength));
        }
        if let Some(s) = d.speed {
            m = row(m, format!("{}: {}", if kind == Kind::Wifi { "Rate" } else { "Speed" }, net::speed_text(s)));
        }
        let bare: Vec<&str> = d.addresses.iter().map(|a| a.split('/').next().unwrap_or(a)).collect();
        if !bare.is_empty() {
            m = row(m, olo_kit::tr!("IP Address: {}", bare.join(", ")));
        }
        if let Some(g) = &d.gateway {
            m = row(m, format!("Router: {g}"));
        }
        if !d.dns.is_empty() {
            m = row(m, format!("DNS: {}", d.dns.join(", ")));
        }
        m = row(m, format!("Interface: {}", d.interface));
        if !d.hw_address.is_empty() {
            m = row(m, olo_kit::tr!("Hardware Address: {}", d.hw_address));
        }
        if let Some((received, sent)) = net::traffic(&d.interface) {
            use olo_kit::files::format_size;
            m = row(m, format!("Received: {}, Sent: {}", format_size(received), format_size(sent)));
        }
    }
    // (On the link's own tab.)
    m.separator().settings_item("network", if kind == Kind::Wifi { "pref:network/Wi-Fi" } else { "pref:network/Ethernet" })
}

/// The bell's menu.
fn notifications_menu(quiet: bool) -> Menu {
    Menu::new("Notifications")
        .item("Show Notifications", "notif:history")
        .separator()
        .item("Do Not Disturb", if quiet { "notif:off" } else { "notif:on" })
        .checked(quiet)
        .item("Quiet for 1 Hour", "notif:60")
        .item("Quiet Until Morning", "notif:tomorrow")
        .separator()
        .item("Notification Preferences…", "pref:notifications")
}

/// What clicking Deskbar's upgrade tray icon opens: About Olo (with
/// Software Update in view), never installing directly from the tray.
const UPGRADE_OPEN_CMD: &str = "olo-preferences about";

/// Opens About Olo with Software Update in view and starts no install.
fn open_upgrade(launch: impl FnOnce(&str)) {
    launch(UPGRADE_OPEN_CMD);
}

/// The upgrade tray icon's tooltip: says what is ready (or how far an
/// install is) and that clicking opens Software Update.
fn upgrade_tip(st: &status::Status) -> String {
    let n = st.upgrade.len();
    let offer = &st.upgrade_offer;
    let release = offer.release.as_ref().map(|r| match &r.repo {
        Some(repo) => olo_kit::tr!("{} from {}", r.title, repo),
        None => r.title.clone(),
    });
    match (&offer.installing, st.upgrade_waiting, n, &release) {
        (Some((v, doing, f)), ..) => {
            let title = offer.release.as_ref().filter(|r| &r.version == v).map_or_else(|| format!("Olo {v}"), |r| r.title.clone());
            let title = offer.source.as_ref().map_or_else(|| title.clone(), |s| olo_kit::tr!("{} from {}", title, s.name()));
            let doing = match doing.as_str() {
                "unpacking" => olo_kit::words::tr("unpacking"),
                "installing" => olo_kit::words::tr("putting it in place"),
                _ => olo_kit::words::tr("downloading"),
            };
            olo_kit::tr!("Installing {} ({}, {}%). Click to open Software Update.", title, doing, (f * 100.0).round() as u32)
        }
        (None, true, ..) => olo_kit::words::tr("A build of Olo is running. Olo upgrades once it finishes. Click to open Software Update.").to_owned(),
        (None, false, 0, Some(r)) => olo_kit::tr!("{} is ready. Click to open Software Update.", r),
        (None, false, n, Some(r)) => {
            olo_kit::tr!("A new build of Olo ({}) and {} are ready. Click to open Software Update.", olo_kit::words::count(n as u64, "1 program", "{n} programs"), r)
        }
        (None, false, _, None) if offer.source.is_some() => {
            olo_kit::tr!("{} is ready. Click to open Software Update.", olo_kit::tr!("{} from {}", olo_kit::words::tr("Local build"), offer.source.as_ref().unwrap().name()))
        }
        (None, false, n, None) => olo_kit::tr!("A new build of Olo is ready ({}). Click to open Software Update.", olo_kit::words::count(n as u64, "1 program", "{n} programs")),
    }
}

// ---- the bars -----------------------------------------------------------------

/// Opens a Deskbar on `output` (None: where app_server puts it, until the
/// displays are known).
/// Initial window height when opening a Deskbar surface for `spot`.
fn initial_bar_height(spot: Spot) -> f32 {
    if spot.is_row() { BAR_ROW } else { TILE_H + tray_height(1) }
}

/// Opens a Deskbar on display `output`.
fn open_bar(model: Model, output: Option<String>) -> WindowHandle<BarView> {
    let on = output.clone();
    let spot = model.read().spot;
    let height = initial_bar_height(spot);
    let options = WindowOptions::new("Deskbar", WIDTH, height).layer("deskbar", LayerShellLayer::Top, spot.anchor()).layer_options(move |l| {
        l.exclusive_zone = row_zone(spot);
        l.keyboard = LayerKeyboard::None;
        l.output = on;
    });
    olo_kit::open_window(options, move |cx| {
        let shelf = widgets::Shelf::default();
        let layer = cx.new_view(|_| widgets::Layer::new(shelf.clone(), model.clone()));
        BarView {
            model,
            output,
            hot: None,
            open: None,
            press: None,
            pager_press: None,
            pager_focus: olo_kit::FocusHandle::new(),
            inbox_press: None,
            picture_press: None,
            picture_found: None,
            height,
            width: WIDTH,
            row_clock: None,
            spot,
            scroll: 0.0,
            shake: None,
            fading: false,
            shelf,
            layer,
            confirm: None,
        }
    })
}

/// The edge a bar keeps from the windows: a row's height, none in a corner.
fn row_zone(spot: Spot) -> i32 {
    if spot.is_row() { BAR_ROW as i32 } else { 0 }
}

/// A press on an application that may become a drag out of it.
#[derive(Clone)]
struct Press {
    at: Point<Pixels>,
    team: String,
    icon: String,
    name: String,
}

/// An inbox button press captured at mouse-down so a redraw while the button
/// is held never substitutes a newer click listener's targets on release
/// (Astra 1).
#[derive(Debug, Clone, PartialEq, Eq)]
struct InboxPress {
    widget: u32,
    part: olo_kit::glance::InboxPart,
    command: String,
}

/// A press on the picture of an inbox's top card (a screenshot's), which
/// drags out as its file once it has moved: where, the card's note, and
/// what its picture is.
#[derive(Debug, Clone)]
struct PicturePress {
    at: Point<Pixels>,
    note: u32,
    picture: olo_protocol::notifications::CardPicture,
}

/// A Deskbar on a display: what the pointer is doing over it.
struct BarView {
    model: Model,
    /// The display it is on (a connector); None for one opened before the
    /// displays were known (app_server keeps it on the main display).
    output: Option<String>,
    /// What the pointer is over, by its key.
    hot: Option<SharedString>,
    /// What a menu is open from.
    open: Option<SharedString>,
    press: Option<Press>,
    pager_press: Option<pager::Press>,
    pager_focus: olo_kit::FocusHandle,
    /// Inbox footer/receipt button captured at mouse-down.
    inbox_press: Option<InboxPress>,
    /// An inbox card's picture held, to be dragged out as its file.
    picture_press: Option<PicturePress>,
    /// A card's picture file as last looked at, on a worker (from the
    /// press): the file, and whether it is still the one its notification
    /// came with.
    picture_found: Option<(String, olo_protocol::notifications::FileId, bool)>,
    /// Its height, as last asked of the compositor.
    height: f32,
    /// Each display keeps its own measurement at its scale.
    row_clock: Option<RowClock>,
    /// Its width: Deskbar's, or its button's when folded away.
    width: f32,
    /// The corner its surface is anchored to (`Deskbar::spot`, as it was
    /// when last drawn).
    spot: Spot,
    /// Wheel movement over the volume, towards the next 5% step.
    scroll: f32,
    /// All the dots on this bar share the next animation step.
    shake: Option<olo_kit::TimerId>,
    /// Drawn again once a dot has had time to drain a device pixel (one
    /// wait at a time).
    fading: bool,
    /// Where its widgets are, for the layer over it.
    shelf: widgets::Shelf,
    /// Its live widgets, drawn over it: a view of their own, so a
    /// reading (or their moving) draws only them.
    layer: Child<widgets::Layer>,
    /// The Restart / Shut Down confirmation, while it is open (the main
    /// display's bar opens them).
    confirm: Option<LocalWindow<Alert>>,
}

/// What a bar is told.
enum BarMsg {
    /// The model changed.
    Changed,
    /// A reading came: the widgets drawn again, and this widget's tip
    /// made again if the pointer is on it.
    Meters(Option<u32>),
    Retip(Option<u32>),
    /// Something to ask the person.
    Effect(Effect),
    /// A dot has had time to drain.
    Faded,
    /// Check whether a post-clear receipt whose 8 s elapsed should now close
    /// after the pointer left the widget.
    InboxCheckDue,
    /// A card's picture file was looked at (`begin_picture_press`): the file,
    /// and whether it is still the one its notification came with.
    PictureFound(String, olo_protocol::notifications::FileId, bool),
    /// The picture of note `.0`'s card, dragged out, was dropped as this
    /// (None: nowhere).
    PictureDropped(u32, Option<olo_kit::DragAction>),
}

impl BarView {
    fn end_pager(&mut self, cx: &mut Cx<Self>) -> Option<pager::Press> {
        let press = self.pager_press.take()?;
        if press.captured {
            cx.set_layer_keyboard(LayerKeyboard::None);
        }
        cx.invalidate();
        Some(press)
    }

    fn check_pager(&mut self, cx: &mut Cx<Self>) {
        if let Some(p) = &self.pager_press {
            let d = self.model.read();
            let current = d.pager_is_current(self.output.as_deref(), p);
            drop(d);
            if !current {
                self.end_pager(cx);
            }
        }
    }

    fn set_hot(&mut self, key: &SharedString, on: bool, cx: &mut Cx<Self>) {
        let hot = if on {
            Some(key.clone())
        } else if self.hot.as_ref() == Some(key) {
            None
        } else {
            return;
        };
        if hot != self.hot {
            // The widget the pointer is on, whose tip lists processes;
            // left for its card (which lingers), still looked at while
            // the card shows (`retip` lets it go after).
            let (was, now) = (self.hot.as_ref().and_then(|k| widget_of(k)), hot.as_ref().and_then(|k| widget_of(k)));
            // (An inbox's card and its buttons light under the pointer.)
            let inbox = hot.as_ref().and_then(|k| inbox_of(k)).or_else(|| now.map(|id| (id, None)));
            let (inbox_changed, due) = {
                let mut m = self.model.read();
                (m.glances.inbox_hot(inbox), m.glances.has_due_receipt())
            };
            if inbox_changed {
                self.layer.update(cx, |_, cx| cx.invalidate());
                if due {
                    // Let an inner button's hover-out settle with the card's
                    // hover-in before collapsing a receipt whose 8 s elapsed.
                    cx.after(Duration::from_millis(20), BarMsg::InboxCheckDue);
                }
            }
            if was != now {
                let card_up = now.is_none() && was.is_some() && tip::shown(cx).is_some_and(|k| widget_of(&k) == was);
                let mut m = self.model.read();
                m.live.pointer_on = now.is_some();
                if !card_up {
                    m.live.hover(now);
                }
            }
            self.hot = hot;
            cx.invalidate();
        }
    }

    fn begin_inbox_press(&mut self, press: InboxPress, cx: &mut Cx<Self>) {
        let visual = Some((press.widget, press.part));
        self.inbox_press = Some(press);
        if self.model.read().glances.inbox_pressed(visual) {
            self.layer.update(cx, |_, cx| cx.invalidate());
        }
    }

    fn release_inbox_visual(&mut self, cx: &mut Cx<Self>) {
        if self.model.read().glances.inbox_pressed(None) {
            self.layer.update(cx, |_, cx| cx.invalidate());
        }
    }

    fn cancel_inbox_press(&mut self, cx: &mut Cx<Self>) {
        self.inbox_press = None;
        self.release_inbox_visual(cx);
    }

    /// A card's picture pressed: held, and its file looked at on a worker
    /// (never on this thread, which takes the pointer: a file on a slow
    /// disk would hold the bar), so that the drag finds it known.
    fn begin_picture_press(&mut self, press: PicturePress, cx: &mut Cx<Self>) {
        let (file, id) = (press.picture.file.clone(), press.picture.file_id);
        self.picture_press = Some(press);
        let found = cx.messenger();
        olo_kit::app_kit::pool::run(move || {
            let still = id.still_at(std::path::Path::new(&file));
            found.send(BarMsg::PictureFound(file, id, still));
        })
        .detach();
    }

    /// The pointer moved with a card's picture held: far enough, and its
    /// file is dragged out of the card (`dnd::files`), the picture itself
    /// under the pointer, as out of its notification's banner. Only the
    /// file its notification came with: gone or another's since, nothing
    /// is dragged.
    fn picture_moved(&mut self, at: Point<Pixels>, cx: &mut Cx<Self>) {
        let Some(press) = &self.picture_press else { return };
        let moved = at - press.at;
        if f32::from(moved.x).hypot(f32::from(moved.y)) < DRAG_START {
            return;
        }
        let pic = &press.picture;
        // (Not looked at yet: the next move finds it.)
        let Some((_, _, still)) = self.picture_found.as_ref().filter(|(file, id, _)| *file == pic.file && *id == pic.file_id) else { return };
        let (still, note, pic) = (*still, press.note, pic.clone());
        self.picture_press = None;
        if !still {
            return;
        }
        let path = PathBuf::from(&pic.file);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut drag = dnd::files(std::slice::from_ref(&path), true, false);
        drag.icon =
            olo_kit::pictures::carried(std::path::Path::new(&pic.image), pic.image_id, cx.scale_factor()).or_else(|| dnd::picture(cx, "image-x-generic", 48.0, Some(&name), point(px(24.0), px(24.0))));
        tip::hide(cx);
        dnd::start(cx, drag, move |action| BarMsg::PictureDropped(note, action));
    }

    fn take_inbox_press(&mut self, widget: u32, part: olo_kit::glance::InboxPart) -> Option<String> {
        let matched = self.inbox_press.as_ref().is_some_and(|p| p.widget == widget && p.part == part);
        if matched { self.inbox_press.take().map(|p| p.command) } else { None }
    }

    /// The tip of the widget the pointer is on, if it's this one, shows
    /// what it does now (drawn again too, so its next tip starts from
    /// it).
    fn retip(&mut self, tip_now: Option<u32>, cx: &mut Cx<Self>) {
        let Some(id) = tip_now else { return };
        let here = |k: &SharedString| widget_of(k) == Some(id);
        let shown = tip::shown(cx).filter(here);
        let Some(key) = self.hot.clone().filter(here).or(shown) else {
            // Neither the pointer nor its card is on it (on any bar):
            // it's no longer looked at.
            let gone = !tip::shown_anywhere(cx).is_some_and(|k| here(&k));
            let mut m = self.model.read();
            if gone && !m.live.pointer_on {
                m.live.hover(None);
            }
            return;
        };
        cx.invalidate();
        if let Some(card) = self.model.read().card(id) {
            tip::recard(cx, key, card);
        }
    }

    /// Asks the person before something is done.
    fn ask(&mut self, effect: Effect, cx: &mut Cx<Self>) {
        match effect {
            // Ask before restarting or shutting down, as BeOS did.
            Effect::OnScreen { what, app, screen, label, ids } => {
                if let Some(w) = self.confirm.take() {
                    w.close(cx);
                }
                // (What each choice does, the agent's windows going too:
                // Opus's look, 2026-11-24. Deskbar's alert, not the app's.)
                let name = what.name();
                let message = olo_kit::tr!(
                    "“{}” is on the agent screen “{}”.\n\nA window it opens now opens there. Bring Here moves all of its windows to your screen, the ones the agent is using too.",
                    name,
                    label
                );
                self.confirm = olo_kit::widgets::open_alert(cx, "Deskbar", what.icon(), &message, &["Cancel", "Open There", "Bring Here"], move |choice, _| {
                    let (what, app, screen, ids) = (what.clone(), app.clone(), screen.clone(), ids.clone());
                    match choice {
                        Some(1) => what.launch(),
                        // Its windows given back to the person's display
                        // (`olo-screen give`), then another window here.
                        Some(2) => {
                            let _ = std::thread::Builder::new().name("bring-here".into()).spawn(move || {
                                let mut args = vec!["give".to_owned(), screen.clone()];
                                args.extend(ids.iter().map(u64::to_string));
                                match std::process::Command::new("olo-screen").args(&args).stdout(std::process::Stdio::null()).status() {
                                    Ok(s) if s.success() => what.another(&app),
                                    other => tracing::warn!("couldn't bring {app} from screen {screen}: {other:?}"),
                                }
                            });
                        }
                        _ => {}
                    }
                });
            }
            Effect::ConfirmPower(action) => {
                if let Some(w) = self.confirm.take() {
                    w.close(cx);
                }
                self.confirm = olo_kit::widgets::open_alert(cx, action.label(), "system", action.question(), &["Cancel", action.label()], move |choice, _| {
                    if *choice == Some(1) {
                        // logind may take a moment (and polkit may ask): not on the UI thread.
                        std::thread::spawn(move || {
                            let r = match action {
                                Power::Restart => olo_system::power::reboot(),
                                Power::ShutDown => olo_system::power::power_off(),
                            };
                            if let Err(e) = r {
                                tracing::warn!("{}: {e}", action.label());
                            }
                        });
                    }
                });
            }
        }
    }
}

/// The live widget a bar's element is ("widget:3", "tray:widget:3").
/// The inbox (its widget) and the button on it that hit `key` is.
fn inbox_of(key: &str) -> Option<(u32, Option<olo_kit::glance::InboxPart>)> {
    let (id, part) = key.strip_prefix("inbox:")?.split_once(':')?;
    Some((id.parse().ok()?, olo_kit::glance::InboxPart::named(part)))
}

fn widget_of(key: &str) -> Option<u32> {
    key.strip_prefix("tray:").unwrap_or(key).strip_prefix("widget:")?.parse().ok()
}

/// What a bar's drawing needs to know of the pointer.
#[derive(Clone)]
struct Pointer {
    hot: Option<SharedString>,
    open: Option<SharedString>,
}

impl Pointer {
    fn hot(&self, key: &str) -> bool {
        self.hot.as_ref().is_some_and(|h| h.as_ref() == key)
    }

    fn open(&self, key: &str) -> bool {
        self.open.as_ref().is_some_and(|o| o.as_ref() == key)
    }
}

/// Drawing a bar: what to paint, in order, and where the pointer can do
/// things.
struct Drawing {
    paint: Vec<Box<dyn Fn(&mut Painter)>>,
    hits: Vec<Element>,
    /// A dot is shaking: drawn again next frame.
    animating: bool,
    /// A dot has begun to drain.
    fading: bool,
    /// The live widgets, drawn over the bar (`widgets::Layer`).
    placed: Vec<widgets::Placed>,
    /// Live tooltips whose text changed while hovered (refreshed via `tip::retext`).
    retext: Vec<(SharedString, SharedString)>,
}

impl Drawing {
    fn paint(&mut self, f: impl Fn(&mut Painter) + 'static) {
        self.paint.push(Box::new(f));
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
}

fn expand(r: Bounds<Pixels>, by: f32) -> Bounds<Pixels> {
    Bounds { origin: point(r.left() - px(by), r.top() - px(by)), size: size(r.size.width + px(2.0 * by), r.size.height + px(2.0 * by)) }
}

/// The mouse button used on an area of the bar.
fn button(e: &MouseButton) -> MouseButton {
    *e
}

/// The buttons on an area of the bar: a left click (pressed and let go
/// on it), and the right and middle buttons as they're pressed (menus
/// open on the press, as BeOS's do).
trait Buttons {
    fn on_any_button(self, f: impl Fn(&MouseButton, &mut WindowCx) + 'static) -> Self;
}

impl Buttons for Element {
    fn on_any_button(self, f: impl Fn(&MouseButton, &mut WindowCx) + 'static) -> Self {
        let f = std::rc::Rc::new(f);
        let (left, right, middle) = (f.clone(), f.clone(), f);
        self.on_click(move |e: &ClickEvent, cx| {
            if e.standard_click() {
                left(&MouseButton::Left, cx)
            }
        })
        .on_mouse_down(MouseButton::Right, move |_, cx| right(&MouseButton::Right, cx))
        .on_mouse_down(MouseButton::Middle, move |_, cx| middle(&MouseButton::Middle, cx))
    }
}

/// An area of the bar the pointer can use, `key` its name: hovering it
/// lights it (and shows `tip` a moment later, in a popup of its own:
/// the bar is narrower than what it says), a press puts the tip away.
fn hit(view: &ViewRef<BarView>, key: &str, r: Bounds<Pixels>, tip_text: Option<String>) -> Element {
    hit_tipped(view, key, r, tip_text, r)
}

/// Where a widget's hover card opens relative to `r` for each Deskbar `spot`:
/// beside the bar toward the desktop in a corner, or below/above the tray icon
/// in a top or bottom row.
fn widget_card_place(spot: Spot, r: Bounds<Pixels>) -> (Bounds<Pixels>, tip::TipPlace) {
    match spot {
        Spot::TopRight | Spot::BottomRight => (Bounds { origin: point(px(0.0), r.top()), size: size(px(WIDTH), r.size.height) }, tip::TipPlace::Left),
        Spot::TopLeft | Spot::BottomLeft => (Bounds { origin: point(px(0.0), r.top()), size: size(px(WIDTH), r.size.height) }, tip::TipPlace::Right),
        Spot::Top => (r, tip::TipPlace::Below),
        Spot::Bottom => (r, tip::TipPlace::AboveEnd),
    }
}

/// A time change must leave the tray icons in place. Measure the date
/// with a two-digit hour in both halves of the day and the widest digit.
struct RowClock {
    date: SharedString,
    clock: olo_protocol::ClockSettings,
    language: &'static str,
    scale: f32,
    width: f32,
    time_width: f32,
}

impl RowClock {
    fn widths(saved: &mut Option<Self>, date: &SharedString, clock: &olo_protocol::ClockSettings, scale: f32) -> (f32, f32) {
        let language = olo_kit::words::current().code;
        if let Some(last) = saved
            && last.date == *date
            && last.clock == *clock
            && last.language == language
            && last.scale == scale
        {
            return (last.width, last.time_width);
        }
        let font = style::ui_font(FontWeight::NORMAL);
        let width = |s: String| f32::from(style::text_width(s, style::PLAIN_SIZE, font.clone()));
        let digit = ('0'..='9').map(|c| (c, width(c.to_string()))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap().0;
        let (mut widest, mut time_only) = (0.0_f32, 0.0_f32);
        for hour in [10, 22] {
            let time = olo_kit::when::civil_time(hour, 0, clock.show_seconds.then_some(0), clock.twenty_four_hour);
            let time: String = time.chars().map(|c| if c.is_ascii_digit() { digit } else { c }).collect();
            widest = widest.max(width(format!("{date} {time}")));
            time_only = time_only.max(width(time));
        }
        let padded = |w: f32| ((w + 2.0 * TRAY_TEXT) / 2.0).ceil() * 2.0;
        let (width, time_width) = (padded(widest), padded(time_only));
        *saved = Some(Self { date: date.clone(), clock: clock.clone(), language, scale, width, time_width });
        (width, time_width)
    }
}

struct ClockText {
    day: Day,
    date: SharedString,
    time: SharedString,
    line: SharedString,
}

impl ClockText {
    fn new(day: Day, time: String) -> Self {
        let date = day.named(true, false);
        let line = format!("{date} {time}").into();
        Self { day, date: date.into(), time: time.into(), line }
    }

    /// A row has one label. A column puts the time against its right edge.
    fn labels(&self, row: bool, width: Pixels) -> (SharedString, Option<SharedString>, f32) {
        if row {
            return (self.line.clone(), None, style::PLAIN_SIZE);
        }
        let Self { day, date, time, .. } = self;
        let font = style::ui_font(FontWeight::NORMAL);
        // With seconds and a morning or afternoon marker even a short
        // date can meet the time. Keep the weekday in the menu and tip.
        let room = width - px(2.0 * TRAY_TEXT + olo_kit::metrics::TIGHT);
        let fits = |size| style::text_width(date.clone(), size, font.clone()) + style::text_width(time.clone(), size, font.clone()) <= room;
        let (date, size) = if fits(style::PLAIN_SIZE) {
            (date.clone(), style::PLAIN_SIZE)
        } else if fits(style::SMALL_SIZE) {
            (date.clone(), style::SMALL_SIZE)
        } else {
            (day.written(true, false).into(), style::SMALL_SIZE)
        };
        (date, Some(time.clone()), size)
    }
}

/// Row-mode geometry for the right-hand tray, clock, and icon well, clamped so
/// a narrow pre-configure frame never produces negative coordinates or overlaps
/// the Olo tile.
fn row_tray_layout(bar_w: f32, items: usize, clock_w: f32) -> (Bounds<Pixels>, Bounds<Pixels>, Bounds<Pixels>) {
    let avail = (bar_w - ROW_TILE_W).max(0.0);
    let clock_w = clock_w.min(avail);
    let clock_x = (bar_w - clock_w).max(ROW_TILE_W);
    let max_well_w = (clock_x - TRAY_INSET - ROW_TILE_W).max(0.0);
    let well_w = (items as f32 * TRAY_PITCH + 2.0 * WELL_PAD).min(max_well_w);
    let well_x = (clock_x - TRAY_INSET - well_w).max(ROW_TILE_W);
    let tray_x = (well_x - TRAY_INSET).max(ROW_TILE_W);
    let tray = rect(tray_x, 0.0, (bar_w - tray_x).max(0.0), BAR_ROW);
    let clock = rect(clock_x, (BAR_ROW - CLOCK_ROW) / 2.0, clock_w, CLOCK_ROW);
    let well = rect(well_x, ((BAR_ROW - ROW_WELL_H) / 2.0).floor(), well_w, ROW_WELL_H);
    (tray, clock, well)
}

/// Minimum space between the O tile and the next control for these apps,
/// including a gap at each end. The same spacing sets the capacity below.
fn row_apps_width(count: usize) -> f32 {
    2.0 * ROW_GAP + (count as f32 * ROW_BUTTON_MIN - ROW_BUTTON_GAP).max(0.0)
}

fn row_capacity(end: f32) -> usize {
    ((end - ROW_TILE_W - 2.0 * ROW_GAP + ROW_BUTTON_GAP) / ROW_BUTTON_MIN).floor() as usize
}

/// Row-mode rectangles for up to `count` application buttons between the tile
/// and `tray_left`, never negative and separated by `ROW_BUTTON_GAP`.
fn row_team_rects(tray_left: f32, count: usize) -> Vec<Bounds<Pixels>> {
    if count == 0 {
        return Vec::new();
    }
    let start = ROW_TILE_W + ROW_GAP;
    let room = (tray_left - ROW_GAP - start).max(0.0);
    let max_shown = row_capacity(tray_left);
    if max_shown == 0 {
        return Vec::new();
    }
    let shown = count.min(max_shown);
    let each = ((room + ROW_BUTTON_GAP) / shown as f32).min(ROW_BUTTON_MAX).floor();
    let w = (each - ROW_BUTTON_GAP).max(0.0);
    let top = ((BAR_ROW - ROW_H) / 2.0).floor();
    (0..shown).map(|i| rect(start + i as f32 * each, top, w, ROW_H)).collect()
}

/// [`hit`], its text tip opening under `anchor` rather than under `r` (the
/// Inbox's foot: `olo_kit::glance::inbox_tip_anchor`).
fn hit_tipped(view: &ViewRef<BarView>, key: &str, r: Bounds<Pixels>, tip_text: Option<String>, anchor: Bounds<Pixels>) -> Element {
    let key = SharedString::from(key.to_owned());
    let (v, k, t) = (*view, key.clone(), tip_text);
    let (pk, rk) = (key.clone(), key.clone());
    div()
        .id(key)
        .absolute()
        .left(r.left())
        .top(r.top())
        .w(r.size.width)
        .h(r.size.height)
        .on_hover(move |on: &bool, cx| {
            let (key, on) = (k.clone(), *on);
            // A live widget's tip is a card, made as the pointer comes
            // (and again as readings come, `BarView::retip`).
            // It opens beside the bar, level with the widget, so it
            // covers none of the others (the pointer may move onto it).
            if let Some(id) = widget_of(&key) {
                v.update(cx, move |v, cx| {
                    v.set_hot(&key, on, cx);
                    let card = if on { v.model.read().card(id) } else { None };
                    let (beside, side) = widget_card_place(v.spot, r);
                    match card {
                        Some(card) => tip::hover_card_beside(cx, key, card, r, beside, side, on),
                        None => tip::hover(cx, key, "", r, false),
                    }
                });
                return;
            }
            v.update(cx, move |v, cx| v.set_hot(&key, on, cx));
            if let Some(t) = &t {
                tip::hover(cx, k.clone(), t.clone(), anchor, on);
            }
        })
        .on_mouse_down(MouseButton::Left, move |_, cx| tip::pressed(cx, pk.clone()))
        .on_mouse_down(MouseButton::Right, move |_, cx| tip::pressed(cx, rk.clone()))
}

/// Whether Super (⌘ on a Mac's keys) or Control was held as a menu's item
/// was chosen or a row clicked: an app started then is a copy of its own
/// (`olo_protocol::launch::Mode::NewInstance`). Deskbar has no keyboard focus
/// on an app click, so it asks app_server for the keys (`HeldModifiers`), at
/// the click only.
fn command_held() -> bool {
    let asked = olo_protocol::Client::connect().ok().and_then(|mut c| c.request(&Request::HeldModifiers).ok());
    matches!(asked, Some(olo_protocol::Reply::HeldModifiers { ctrl, logo, .. }) if ctrl || logo)
}

thread_local! {
    /// The command key was held as the menu item being run was chosen.
    static CHOSEN_WITH_COMMAND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether menu command `cmd` inspects `CHOSEN_WITH_COMMAND`: only launching
/// an app (`run:` / `desktop:`) opens a second instance with ⌘ held. Skipping
/// the synchronous `HeldModifiers` compositor IPC for inbox commands keeps
/// Deskbar's UI thread non-blocking (Astra 14).
fn menu_command_needs_modifier(cmd: &str) -> bool {
    cmd.starts_with("run:") || cmd.starts_with("desktop:")
}

/// Opens `menu` under `r`, from the bar's element `key` (shown open
/// until it goes); commands go to `then`.
fn open_menu(cx: &mut WindowCx, view: &ViewRef<BarView>, key: &str, r: Bounds<Pixels>, menu: Menu, then: impl Fn(&str, &mut WindowCx) + 'static) {
    let key = SharedString::from(key.to_owned());
    let (v, k) = (*view, key.clone());
    let handle = menu::popup_then(
        cx,
        menu,
        r,
        Corner::BottomLeft,
        move |cmd, cx| {
            CHOSEN_WITH_COMMAND.with(|c| c.set(menu_command_needs_modifier(cmd) && command_held()));
            then(cmd, cx);
            CHOSEN_WITH_COMMAND.with(|c| c.set(false));
        },
        move |cx| {
            let k = k.clone();
            v.update(cx, move |v, cx| {
                if v.open.as_ref() == Some(&k) {
                    v.open = None;
                    cx.invalidate();
                }
            })
        },
    );
    if handle.is_some() {
        view.update(cx, move |v, cx| {
            v.open = Some(key);
            cx.invalidate();
        });
    }
}

/// An unread count can change many times before the next frame.
/// Keep the first wake so a stream of changes can't postpone it.
fn dot_frame<V: View>(pending: &mut Option<olo_kit::TimerId>, moving: bool, delay: Duration, cx: &mut Cx<V>, draw: impl FnOnce(&mut V, &mut Cx<V>) + 'static) {
    if moving {
        pending.get_or_insert_with(|| cx.after_do(delay, draw));
    } else if let Some(timer) = pending.take() {
        cx.cancel(timer);
    }
}

impl View for BarView {
    type Message = BarMsg;

    /// A command given through the app's socket (an agent's `invoke`, the
    /// command palette): one of its menu's applications or Preferences
    /// panels, run as choosing it from the menu runs it (an application
    /// running opens another window; one whose program is on an agent
    /// screen asks first). Only what its menu offers (Agent-first: what
    /// the person can choose from Deskbar, an agent can ask it for).
    fn command(&mut self, command: &str, _: &mut Cx<Self>) -> bool {
        if !self.model.read().offers(command) {
            return false;
        }
        self.model.update(|d| d.run_command(command));
        true
    }

    fn message(&mut self, msg: BarMsg, cx: &mut Cx<Self>) {
        match msg {
            BarMsg::Changed => {
                self.check_pager(cx);
                cx.invalidate();
            }
            BarMsg::PictureFound(file, id, still) => self.picture_found = Some((file, id, still)),
            // Dropped somewhere as its file: it has been used, so it is
            // read, as when dragged out of its banner (its card leaves the
            // Inbox; the notification stays in the history).
            BarMsg::PictureDropped(note, action) => {
                if action.is_some() {
                    self.model.update(|d| d.run_command(&format!("run:olo-notifications --read {note}")));
                }
                cx.invalidate();
            }
            BarMsg::Meters(tip_now) => {
                self.layer.update(cx, |_, cx| cx.invalidate());
                self.retip(tip_now, cx);
            }
            BarMsg::Retip(tip_now) => self.retip(tip_now, cx),
            BarMsg::Effect(effect) => self.ask(effect, cx),
            BarMsg::Faded => {
                self.fading = false;
                cx.invalidate();
                // (An inbox's card's dot drains on the layer over the bar.)
                self.layer.update(cx, |_, cx| cx.invalidate());
            }
            BarMsg::InboxCheckDue => {
                if self.model.read().glances.dismiss_due_receipts() {
                    tell(Msg::InboxWidgets);
                }
            }
        }
    }

    /// Closed under it (the compositor took its display's surface): the
    /// app opens another as soon as its display is listed again.
    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.end_pager(cx);
        tell(Msg::BarClosing(cx.window_id()));
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let view = cx.view_ref();
        let pointer = Pointer { hot: self.hot.clone(), open: self.open.clone() };
        let model = self.model.clone();
        // (At the bottom, drawn again at once if what's over the tray
        // changed height: the tray and the tile go under it.)
        // (A row is as wide as its display, which the compositor says.)
        let bar_w = if model.read().spot.is_row() { f32::from(cx.viewport_size().width) } else { WIDTH };
        let (drawing, height, again) = model.read().draw_bar(self, bar_w, &pointer, &view, &model, cx);
        let (mut drawing, height) = if again {
            let (d, h, _) = model.read().draw_bar(self, bar_w, &pointer, &view, &model, cx);
            (d, h)
        } else {
            (drawing, height)
        };
        for (key, text) in std::mem::take(&mut drawing.retext) {
            tip::retext(cx, key, text);
        }
        self.shelf.set(std::mem::take(&mut drawing.placed));
        // Its corner or edge (Preferences ▸ Deskbar): the same surface,
        // anchored there; a row keeps its edge from the windows.
        let spot = model.read().spot;
        if spot != self.spot {
            self.spot = spot;
            cx.set_layer_place(spot.anchor(), row_zone(spot));
        }
        // Its size follows what it shows (the compositor sizes a layer
        // surface): its height by its rows, its width by whether it's
        // folded away (anchored at its corner: it folds to that side).
        let width = if spot.is_row() {
            bar_w
        } else if model.read().folded && spot.can_fold() {
            FOLDED_W
        } else {
            WIDTH
        };
        let need_resize = (height - self.height).abs() > 0.5 || (!spot.is_row() && (width - self.width).abs() > 0.5);
        if need_resize {
            (self.height, self.width) = (height, width);
            cx.resize_window(size(px(width), px(height)));
        } else {
            self.width = width;
        }
        dot_frame(&mut self.shake, drawing.animating, Duration::from_millis(16), cx, |bar, cx| {
            bar.shake = None;
            cx.invalidate_at_frame();
        });
        if drawing.fading && !self.fading {
            self.fading = true;
            cx.after(Duration::from_secs(20), BarMsg::Faded);
        }
        let paint = drawing.paint;
        div()
            .track_focus(&self.pager_focus)
            .on_key_down(cx.listener(|bar: &mut Self, e: &olo_kit::KeyDownEvent, cx| {
                if e.keystroke.key == "escape" && bar.end_pager(cx).is_some() {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .w(px(width))
            .h(px(height))
            .child(
                canvas(move |g, _| {
                    for f in &paint {
                        f(g);
                    }
                })
                .absolute()
                .inset_0(),
            )
            .children(drawing.hits)
            .child(div().absolute().inset_0().child(&self.layer))
    }
}

impl Deskbar {
    /// Draws `bar` on its display: the Olo tile, the tray, and the
    /// applications by display and workspace. Its height, and whether
    /// it must be drawn again at once (at the bottom, what's over the
    /// tray changed height, so the tray and tile are in the wrong place).
    fn draw_bar(&mut self, bar: &mut BarView, bar_w: f32, pointer: &Pointer, view: &ViewRef<BarView>, model: &Model, cx: &Cx<BarView>) -> (Drawing, f32, bool) {
        let model = model.clone();
        let p = theme::palette();
        let output = bar.output.as_deref();
        let pager_press = bar.pager_press.as_ref();
        let display = self.shown_on(output);
        self.drawing_for = display.clone();
        let mut d = Drawing { paint: Vec::new(), hits: Vec::new(), animating: false, fading: false, placed: Vec::new(), retext: Vec::new() };

        // ---- folded away: only the button that unfolds it
        // Where it is: at the bottom it stacks upward, its tile in the
        // corner and its tray over it, the applications over the tray
        // (as BeOS's Deskbar in a bottom corner); on the left it folds
        // to the left.
        let spot = self.spot;
        let (left, bottom, row) = (spot.is_left(), spot.is_bottom(), spot.is_row());
        // (Only the top-right corner folds away: there the button sits in
        // the tab row's empty end and covers no window.)
        if self.folded && spot.can_fold() {
            let tile = rect(0.0, 0.0, FOLDED_W, FOLDED_H);
            let hot = pointer.hot("fold");
            d.paint(move |g| {
                let p = theme::palette();
                style::vgradient(g, tile, style::tint(p.panel_background, if hot { 0.75 } else { 0.85 }), shade(&p, p.panel_background, 1.04));
                section_bevel(g, tile, &p);
                paint_fold(g, tile, true, c(p.panel_text));
                agent::record(g, agent::Node { role: "Button", name: Some(olo_kit::words::tr("Show Deskbar").into()), bounds: tile, enabled: true, clickable: true, ..Default::default() });
            });
            d.hits.push(hit(view, "fold", tile, Some(olo_kit::words::tr("Show Deskbar").into())).on_any_button(|e, _| {
                if button(e) == MouseButton::Left {
                    set_folded(false);
                }
            }));
            return (d, FOLDED_H, false);
        }
        let key = output.map(str::to_owned);
        let (over_guess, tray_guess) = if bottom { self.over_tray.get(&key).copied().unwrap_or((0.0, tray_height(1))) } else { (0.0, 0.0) };
        let (tile_y, tray_y) = if bottom { (over_guess + tray_guess, over_guess) } else { (0.0, TILE_H) };

        // ---- the Olo tile
        let tile = if row { rect(0.0, 0.0, ROW_TILE_W, BAR_ROW) } else { rect(0.0, tile_y, WIDTH, TILE_H) };
        let mode = self.mode(display.as_deref(), self.showing(display.as_deref()));
        let hot = pointer.hot("tile") || pointer.open("tile");
        d.paint(move |g| {
            let p = theme::palette();
            style::vgradient(g, tile, style::tint(p.panel_background, if hot { 0.75 } else { 0.85 }), shade(&p, p.panel_background, 1.04));
            section_bevel(g, tile, &p);
            // The Olo mark alone, centred (Ben, 2026-11-16: "just have the
            // O logo not the word Olo it looks silly having O Olo like
            // with two Os"; with the old lettering it read as "o olo").
            let scale = g.scale_factor();
            let left = ((f32::from(tile.center().x) - TILE_MARK / 2.0) * scale).round() / scale;
            let top = ((f32::from(tile.center().y) - TILE_MARK / 2.0) * scale).round() / scale;
            if !icons::paint(g, rect(left, top, TILE_MARK, TILE_MARK), "olo") {
                style::label(g, tile.center().x, tile.center().y, Align::Center, "Olo", 14.0, style::brand_font(FontWeight::EXTRA_BOLD), c(p.panel_text));
            }
            agent::record(g, agent::Node { role: "Button", name: Some("Olo".into()), bounds: tile, enabled: true, clickable: true, ..Default::default() });
        });
        {
            let (m, v, dsp) = (model.clone(), view.clone(), display.clone());
            d.hits.push(hit(view, "tile", tile, None).on_any_button(move |e, cx| {
                if button(e) != MouseButton::Left {
                    return;
                }
                let (menu, home) = m.update(|d| {
                    d.menu_output = dsp.clone();
                    d.menu_workspace = None;
                    (d.olo_menu(mode), d.home.clone())
                });
                let m2 = m.clone();
                open_menu(cx, &v, "tile", tile, menu, move |cmd, cx| {
                    if let Some(selection) = cmd.strip_prefix("home:") {
                        home.open(selection);
                    } else {
                        run(&m2, cmd, cx);
                    }
                });
            }));
        }

        // At the tile's right end, the little button that folds Deskbar
        // away to the right edge (the windows take its room): quiet until
        // the pointer is on it. Offered only at the top right.
        if let Some(fold) = fold_button_rect(spot, tile_y) {
            let hot = pointer.hot("fold");
            d.paint(move |g| {
                let p = theme::palette();
                if hot {
                    style::fill_rect(g, style::snap(g, fold), c(p.panel_text).opacity(0.10));
                }
                paint_fold(g, fold, false, if hot { c(p.panel_text) } else { style::disabled_text(&p) });
                agent::record(g, agent::Node { role: "Button", name: Some(olo_kit::words::tr("Hide Deskbar").into()), bounds: fold, enabled: true, clickable: true, ..Default::default() });
            });
            d.hits.push(hit(view, "fold", fold, Some(olo_kit::words::tr("Hide Deskbar").into())).on_any_button(|e, cx| {
                if button(e) == MouseButton::Left {
                    set_folded(true);
                    cx.stop_propagation();
                }
            }));
        }

        // ---- tray: the date and time, then the status icons
        let st = self.status.clone();
        let clock = self.clock.clone();
        let mut apps: Vec<sni::Item> = self.tray_apps.iter().filter(|i| i.status != sni::Status::Passive).cloned().collect();
        // Untitled (Electron's): named by their program, as its row is.
        for it in apps.iter_mut().filter(|i| i.title.is_empty() && !i.program.is_empty()) {
            it.title = self.app_name(&it.program.clone()).0;
        }
        let px_size = (ICON * cx.scale_factor()).round() as u32;
        let pictures: Vec<Option<Arc<RenderImage>>> =
            apps.iter().map(|it| self.tray_pictures.entry((it.key.clone(), it.serial, px_size)).or_insert_with(|| sni::picture(it, px_size)).clone()).collect();
        // This Deskbar's display, with several: its number, to go to another.
        let display_number = display.as_deref().and_then(|dn| olo_protocol::display_number(&self.outputs, dn));
        let tray_widgets: Vec<olo_protocol::deskbar::Widget> = self.live.widgets.iter().filter(|w| w.place == olo_protocol::deskbar::Place::Tray).cloned().collect();
        let items = apps.len()
            + tray_widgets.len()
            + [
                display_number.is_some(),
                status::upgrade_shown(&st),
                st.recording.is_some(),
                st.backup.is_some(),
                !st.sharing.is_empty(),
                !st.airplay.is_empty(),
                st.airpods.is_some(),
                st.phone.is_some(),
                !st.agent_screens.is_empty(),
                st.supervisor.is_some(),
                // (Olo Doctor's bag, while it has found something.)
                !st.doctor.issues.is_empty(),
                st.battery.is_some(),
                // (A network wanting its sign-in page: a captive portal.)
                st.portal.is_some(),
                st.wired.is_some(),
                st.wifi.is_some(),
                st.volume.is_some(),
                st.notifications.is_some(),
                true,
                true,
            ]
            .iter()
            .filter(|on| **on)
            .count();
        let well_w = WIDTH - 2.0 * TRAY_INSET;
        // As many rows as it takes, the icons shared out evenly among them
        // (eight are two rows of four, not seven and one left over).
        let fit = ((well_w / TRAY_PITCH).floor() as usize).max(1);
        // (On a row, all in one, at its end before the clock.)
        let rows = if row { 1 } else { items.div_ceil(fit) };
        let per_row = if row { items.max(1) } else { items.div_ceil(rows.max(1)).max(1) };
        let row_teams = row.then(|| {
            let on = display.as_deref();
            let ws = self.showing(on);
            (on, ws, self.teams(on, Some(ws)))
        });
        let background = (row && self.running_group).then(|| f32::from(style::text_width(olo_kit::words::tr("Background"), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil());
        let (day, time) = status::clock_text(&self.clock);
        let mut text = ClockText::new(day, time);
        let said = text.line.clone();
        let (tray, clock_row, well) = if let Some((_, _, teams)) = &row_teams {
            let (full, time) = RowClock::widths(&mut bar.row_clock, &text.date, &self.clock, cx.scale_factor());
            let layout = row_tray_layout(bar_w, items, full);
            // On a narrow row the date can cost the last application its
            // button. Keep the time here and the full date in the clock menu.
            let want = ROW_TILE_W + row_apps_width(teams.len()) + background.map_or(0.0, |w| ROW_GAP + (w + 36.0).max(BACKGROUND_WIDTH));
            if f32::from(layout.0.left()) < want {
                text.line = text.time.clone();
                row_tray_layout(bar_w, items, time)
            } else {
                layout
            }
        } else {
            (rect(0.0, tray_y, WIDTH, tray_height(rows)), rect(0.0, tray_y + (CLOCK_H - CLOCK_ROW) / 2.0, WIDTH, CLOCK_ROW), rect(TRAY_INSET, tray_y + CLOCK_H, well_w, well_height(rows)))
        };
        // (The icons on a grid of their own, their plates near touching.)
        d.paint(move |g| olo_kit::review::own_grid(g, well));
        {
            d.paint(move |g| {
                let p = theme::palette();
                style::fill_rect(g, tray, shade(&p, p.panel_background, 1.03));
                let font = style::ui_font(FontWeight::NORMAL);
                let cy = clock_row.center().y;
                let (left, right, size) = text.labels(row, clock_row.size.width);
                style::label(g, clock_row.left() + px(TRAY_TEXT), cy, Align::Left, left, size, font.clone(), c(p.panel_text));
                if let Some(time) = right {
                    style::label(g, clock_row.right() - px(TRAY_TEXT), cy, Align::Right, time, size, font, c(p.panel_text));
                }
                style::bevel(g, well, shade(&p, p.panel_background, 1.25), c(p.shine));
            });
        }
        {
            let m = model.clone();
            d.paint(move |g| {
                agent::record(g, agent::Node { role: "MenuButton", name: Some("Clock".into()), value: Some(said.clone()), bounds: clock_row, enabled: true, clickable: true, ..Default::default() })
            });
            // The clock's menu, at either button: the day in full, what
            // Calendar says is still to come, Calendar, the settings
            // (`coming`). Read as it's opened (a small file).
            let v = view.clone();
            d.hits.push(hit(view, "clock", clock_row, Some(status::long_date(now_secs() as i64, true))).on_any_button(move |e, cx| {
                if !matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    return;
                }
                let clock = m.update(|d| d.clock.clone());
                let p = theme::palette();
                let menu = coming::menu(
                    olo_protocol::calendar::Coming::read().as_ref(),
                    &coming::Clock { now: now_secs() as i64, day: &status::local_day, time: &|t| status::time_of_day(t.max(0) as u64, &clock), date: &status::long_date, hue: &|hue| c(p.hue(hue)) },
                );
                let m2 = m.clone();
                open_menu(cx, &v, "clock", clock_row, menu, move |cmd, cx| run(&m2, cmd, cx));
            }));
        }
        // Each icon's place: rows filled in turn, each row centred, all on
        // whole pixels.
        let slots: Vec<Bounds<Pixels>> = (0..items)
            .map(|i| {
                let (r, col) = (i / per_row, i % per_row);
                let in_row = (items - r * per_row).min(per_row);
                let inset = (TRAY_PITCH - ICON) / 2.0;
                if row {
                    return rect(f32::from(well.left()) + WELL_PAD + i as f32 * TRAY_PITCH + inset, f32::from(well.center().y) - ICON / 2.0, ICON, ICON);
                }
                let left = TRAY_INSET + ((well_w - in_row as f32 * TRAY_PITCH) / 2.0).floor();
                rect(left + col as f32 * TRAY_PITCH + inset, tray_y + CLOCK_H + WELL_PAD + r as f32 * TRAY_PITCH + inset, ICON, ICON)
            })
            .collect();
        let mut slot = slots.into_iter();
        let plate = if row { ROW_PLATE } else { PLATE };
        // A tray item: its glyph drawn (lit while hot or its menu is
        // open), its tip, and what the pointer does on it.
        let mut tray_item = |d: &mut Drawing, id: &str, tip_text: String, draw: Box<dyn Fn(&mut Painter, Bounds<Pixels>)>| -> (Bounds<Pixels>, Element) {
            // (Each item is counted above: one not counted is a bug,
            // said, and drawn nowhere; never the shell going down.)
            let r = slot.next().unwrap_or_else(|| {
                debug_assert!(false, "tray item {id} has no slot");
                tracing::error!(id, "tray item not counted: drawn nowhere");
                Bounds::default()
            });
            let key = format!("tray:{id}");
            let lit = pointer.open(&key);
            let said = tip_text.clone();
            d.paint(move |g| {
                if lit {
                    let p = theme::palette();
                    style::fill_rect(g, expand(r, plate), c(p.menu_selected_background));
                }
                draw(g, r);
                agent::record(g, agent::Node { role: "Button", name: Some(said.clone().into()), bounds: expand(r, plate), enabled: true, clickable: true, ..Default::default() });
            });
            (r, hit(view, &key, expand(r, plate), Some(tip_text)))
        };
        // The live widgets first, as BeOS's ProcessController sat at the
        // tray's left.
        for w in tray_widgets {
            let key = format!("widget:{}", w.id);
            let tip_text = self.widget_tip(&w);
            let is_inbox = glances::is_inbox_widget(&w);
            let inbox_info = is_inbox.then(|| self.inbox_menu_info(w.id)).flatten();
            // (Drawn on the layer over the bar.)
            let (r, h) = tray_item(&mut d, &key, tip_text, Box::new(|_g, _| {}));
            d.placed.push(widgets::Placed { widget: w, spot: widgets::Spot::Tray(r) });
            d.hits.push(self.widget_hit(h, &format!("tray:{key}"), r, false, None, inbox_info, view, &model));
        }
        for (it, picture) in apps.iter().zip(pictures) {
            let tip_text = match (it.title.as_str(), it.tooltip.as_str()) {
                (t, "") => t.to_owned(),
                ("", tip) => tip.to_owned(),
                (t, tip) if tip.starts_with(t) => tip.to_owned(),
                (t, tip) => format!("{t}: {tip}"),
            };
            let icon = it.icon.clone();
            let (r, h) = tray_item(
                &mut d,
                &it.key,
                tip_text,
                Box::new(move |g, r| {
                    // Its theme icon if it names one we have, else its picture.
                    if !icon.is_empty() && icons::paint(g, r, &icon) {
                        return;
                    }
                    match picture.clone() {
                        Some(img) => {
                            let s = img.size(0);
                            let scale = g.scale_factor();
                            let (w, h) = (s.width.0 as f32 / scale, s.height.0 as f32 / scale);
                            let at = style::snap_centred(g, r.center(), w, h);
                            let _ = g.paint_image(at, Default::default(), img, 0, false);
                        }
                        None => {
                            icons::paint(g, r, "application");
                        }
                    }
                }),
            );
            let key = format!("tray:{}", it.key);
            let (item_key, title, entries) = (it.key.clone(), it.title.clone(), it.menu.clone().filter(|m| !m.is_empty()));
            let (m, v, m2) = (model.clone(), view.clone(), model.clone());
            let wheel_key = it.key.clone();
            d.hits.push(
                h.on_any_button(move |e, cx| {
                    let b = button(e);
                    // Either button: its menu, if it has one (ending with
                    // what a click did, opening the program), else what a
                    // click does.
                    let show = matches!(b, MouseButton::Left | MouseButton::Right) && entries.is_some();
                    if show && let Some(entries) = &entries {
                        let ik = item_key.clone();
                        let mm = m.clone();
                        let open = if title.is_empty() { "Open".to_owned() } else { format!("Open {title}") };
                        let menu = sni::menu(&title, entries).separator().item(open, "sni-open");
                        open_menu(cx, &v, &key, r, menu, move |cmd, _cx| {
                            if cmd == "sni-open" {
                                mm.read().tray_host.send(&ik, sni::Do::Activate);
                            } else if let Some(id) = cmd.strip_prefix("sni:").and_then(|n| n.parse::<i32>().ok()) {
                                mm.read().tray_host.send(&ik, sni::Do::Chosen(id));
                            }
                        });
                        m.read().tray_host.send(&item_key, sni::Do::MenuShown);
                        return;
                    }
                    let what = match b {
                        MouseButton::Left => sni::Do::Activate,
                        MouseButton::Right => sni::Do::ContextMenu,
                        MouseButton::Middle => sni::Do::SecondaryActivate,
                        _ => return,
                    };
                    m.read().tray_host.send(&item_key, what);
                })
                .on_scroll_wheel(move |e: &ScrollWheelEvent, _cx| {
                    let dy = f32::from(e.delta.pixel_delta(px(24.0)).y);
                    if dy.abs() >= 1.0 {
                        m2.read().tray_host.send(&wheel_key, sni::Do::Scroll(-dy.round() as i32));
                    }
                }),
            );
        }
        if let (Some(n), Some(own)) = (display_number, display.clone()) {
            let name = self.outputs.iter().find(|o| o.name == own).map(|o| o.display_name()).unwrap_or_default();
            let (r, h) = tray_item(
                &mut d,
                "display",
                olo_kit::tr!("Display {}: {}. Click to go to another display.", olo_protocol::display_number_text(n), name),
                Box::new(move |g, r| status::draw_display(g, r, &theme::palette(), n)),
            );
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    let menu = m.read().display_menu(&own);
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:display", r, menu, move |cmd, cx| run(&mm, cmd, cx));
                }
            }));
        }
        if status::upgrade_shown(&st) {
            let tip_text = upgrade_tip(&st);
            let done = st.upgrade_offer.installing.as_ref().map(|(_, _, f)| *f);
            let (_, h) = tray_item(&mut d, "upgrade", tip_text, Box::new(move |g, r| status::draw_upgrade(g, r, &theme::palette(), done)));
            d.hits.push(h.on_any_button(move |e, _cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    open_upgrade(spawn);
                }
            }));
        }
        // A recording of this display going: since when, Pause (or
        // Resume) and Stop.
        if let Some(rec) = st.recording.clone() {
            let since = status::time_of_day(rec.started, &clock);
            let what = match rec.what.as_str() {
                "display" => olo_kit::words::tr("the screen").to_owned(),
                "region" => olo_kit::words::tr("part of the screen").to_owned(),
                w => olo_kit::tr!("a window ({})", w.trim_start_matches("window ")),
            };
            let paused = rec.paused;
            let (tip_text, said) = if paused {
                (olo_kit::tr!("Recording {} since {}, paused. Click to resume or stop.", what, since), olo_kit::tr!("Recording {} since {} (paused)", what, since))
            } else {
                (olo_kit::tr!("Recording {} since {}. Click to pause or stop.", what, since), olo_kit::tr!("Recording {} since {}", what, since))
            };
            let (r, h) = tray_item(&mut d, "recording", tip_text, Box::new(move |g, r| status::draw_recording(g, r, &theme::palette(), paused)));
            let (m, v) = (model.clone(), view.clone());
            let menu = Menu::new("").item(said, "").enabled(false);
            let menu = if paused { menu.item("Resume Recording", "record:resume") } else { menu.item("Pause Recording", "record:pause") };
            // (What the controls on the screen have.)
            let menu = menu.item("Mark This Moment", "record:mark").item("Restart Recording", "record:restart").item("Discard Recording", "record:discard");
            let menu = menu.item("Stop Recording", "record:stop").separator().item("Recordings…", "run:olo-screenshot --library").item("Open Screenshot", "run:olo-screenshot");
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:recording", r, menu.clone(), move |cmd, cx| run(&mm, cmd, cx));
                }
            }));
        }
        // DiskBackup, once set up: what it's doing (and anything to see),
        // a click its menu.
        if let Some(b) = st.backup.clone() {
            let tip_text = match (&b.busy, &b.off, &b.trouble) {
                (Some(busy), _, _) => olo_kit::tr!("DiskBackup: {}. Click to see how far it is.", busy),
                (_, Some(why), _) => olo_kit::tr!("DiskBackup: not backing up ({}).", why),
                (_, _, Some(what)) => olo_kit::tr!("DiskBackup: {}. Click to see more.", what),
                _ => match b.last_ok {
                    Some(t) => olo_kit::tr!("DiskBackup: backed up at {}.", status::time_of_day(t.max(0) as u64, &clock)),
                    None => olo_kit::words::tr("DiskBackup: not backed up yet.").to_owned(),
                },
            };
            let (busy, off) = (b.busy.is_some(), b.off.is_some());
            let failed = b.trouble.as_deref().is_some_and(|t| t.contains("didn’t finish"));
            let trouble = b.trouble.is_some();
            let (r, h) = tray_item(
                &mut d,
                "backup",
                tip_text,
                Box::new(move |g, r| {
                    let p = theme::palette();
                    let dot = trouble.then(|| style::c(if failed { p.failure } else { p.warning }));
                    status::draw_backup(g, r, &p, busy, off, dot)
                }),
            );
            let (m, v, clock) = (model.clone(), view.clone(), clock.clone());
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:backup", r, backup_menu(&clock), move |cmd, cx| run(&mm, cmd, cx));
                }
            }));
        }
        // A screen being shared: what, with whom, and Stop.
        if !st.sharing.is_empty() {
            let tip_text = match st.sharing.as_slice() {
                [one] => olo_kit::tr!("{}. Click to stop.", olo_protocol::SharingState::said(one)),
                many if many.iter().any(|s| !s.control.is_empty()) => {
                    olo_kit::words::count(many.len() as u64, "1 share, with control. Click to stop it.", "{n} shares, control among them. Click to stop them.")
                }
                many => olo_kit::words::count(many.len() as u64, "1 screen share. Click to stop it.", "{n} screen shares. Click to stop them."),
            };
            let (r, h) = tray_item(&mut d, "sharing", tip_text, Box::new(|g, r| status::draw_sharing(g, r, &theme::palette())));
            let (m, v, shares) = (model.clone(), view.clone(), st.sharing.clone());
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:sharing", r, sharing_menu(&shares), move |cmd, cx| run(&mm, cmd, cx));
                }
            }));
        }
        // A film playing on an AirPlay receiver, or a screen shown on
        // one: what, where, and Pause and Stop.
        if !st.airplay.is_empty() {
            let tip_text = match st.airplay.as_slice() {
                [one] if one.paused() => olo_kit::tr!("{}. Click to resume or stop.", play_said(one)),
                [one] => olo_kit::tr!("{}. Click to pause or stop.", play_said(one)),
                many if many.iter().all(|p| p.live) => olo_kit::words::count(
                    many.len() as u64,
                    "1 screen shown on an AirPlay receiver. Click to pause or stop it.",
                    "{n} screens shown on AirPlay receivers. Click to pause or stop them.",
                ),
                many if many.iter().any(|p| p.live) => olo_kit::words::count(
                    many.len() as u64,
                    "1 playing or shown on an AirPlay receiver. Click to pause or stop it.",
                    "{n} playing and shown on AirPlay receivers. Click to pause or stop them.",
                ),
                many => olo_kit::words::count(
                    many.len() as u64,
                    "1 film playing on an AirPlay receiver. Click to pause or stop it.",
                    "{n} films playing on AirPlay receivers. Click to pause or stop them.",
                ),
            };
            let (paused, count) = (st.airplay.iter().all(|p| p.paused()), st.airplay.len());
            let (r, h) = tray_item(&mut d, "airplay", tip_text, Box::new(move |g, r| status::draw_airplay(g, r, &theme::palette(), paused, count)));
            let (m, v, plays) = (model.clone(), view.clone(), st.airplay.clone());
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:airplay", r, airplay_menu(&plays), move |cmd, cx| run(&mm, cmd, cx));
                }
            }));
        }
        // AirPods connected: their levels, noise control and settings.
        if let Some(pods) = st.airpods.clone() {
            let levels = pods.levels();
            let mut tip_text = if levels.is_empty() { pods.name.clone() } else { format!("{}: {levels}", pods.name) };
            if let Some(m) = pods.settings.listening_mode {
                tip_text.push_str(&format!(". {}", m.label()));
            }
            let lowest = pods.lowest();
            let (r, h) = tray_item(&mut d, "airpods", tip_text, Box::new(move |g, r| status::draw_airpods(g, r, &theme::palette(), lowest)));
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:airpods", r, airpods_menu(&pods), move |cmd, cx| run(&mm, cmd, cx));
                }
            }));
        }
        // The phone, connected (or with messages unread, or a code just
        // come): how it stands, Phone, and its settings.
        if let Some(phone) = st.phone.clone() {
            let drawn = phone.clone();
            let (r, h) = tray_item(&mut d, "phone", format!("{}: {}", phone.name, phone.words()), Box::new(move |g, r| status::draw_phone(g, r, &theme::palette(), &drawn)));
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:phone", r, phone_menu(&phone), move |cmd, cx| run(&mm, cmd, cx));
                }
            }));
        }
        // Agents at work on screens of their own: click to watch them;
        // the right button, a menu with each shown on AirPlay too.
        if !st.agent_screens.is_empty() {
            let n = st.agent_screens.len();
            let tip_text = olo_kit::words::count(n as u64, "An agent screen is running. Click to watch it.", "{n} agent screens are running. Click to watch them.");
            let (r, h) = tray_item(&mut d, "agent-screens", tip_text, Box::new(move |g, r| status::draw_screens(g, r, &theme::palette(), n)));
            let (m, v, menu) = (model.clone(), view.clone(), screens_menu(&st.agent_screens, &st.airplay_paired));
            d.hits.push(h.on_any_button(move |e, cx| match button(e) {
                MouseButton::Left => run(&m, "run:olo-screen watch", cx),
                MouseButton::Right => {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:agent-screens", r, menu.clone(), move |cmd, cx| run(&mm, cmd, cx));
                }
                _ => {}
            }));
        }
        // The supervisor: a click opens its menu (on or off, what it
        // found, Activity Monitor).
        if let Some(sup) = st.supervisor.clone() {
            let (n, urgent) = (sup.findings, sup.urgent);
            let tip_text = match (sup.on, n, urgent) {
                (false, ..) => olo_kit::words::tr("Performance supervisor: off").to_owned(),
                (true, 0, _) => olo_kit::words::tr("Performance supervisor: on, nothing found").to_owned(),
                (true, n, 0) => olo_kit::words::count(n as u64, "Performance supervisor: 1 finding", "Performance supervisor: {n} findings"),
                (true, _, u) => olo_kit::words::count(u as u64, "Performance supervisor: 1 urgent finding", "Performance supervisor: {n} urgent findings"),
            };
            let on = sup.on;
            let (r, h) = tray_item(&mut d, "supervisor", tip_text, Box::new(move |g, r| status::draw_gauge(g, r, &theme::palette(), on, n, urgent > 0)));
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| match button(e) {
                MouseButton::Left | MouseButton::Right => {
                    let mm = m.clone();
                    // (What it found and lowered, read as it opens: a
                    // small file.)
                    let menu = supervisor_menu(on, &olo_protocol::performance::SupervisorState::load());
                    open_menu(cx, &v, "tray:supervisor", r, menu, move |cmd, cx| run(&mm, cmd, cx));
                }
                _ => {}
            }));
        }
        // Olo Doctor's bag, while it has found something to fix (it looks
        // at login and every 15 minutes): a click opens it.
        if !st.doctor.issues.is_empty() {
            let n = st.doctor.issues.len();
            let first = &st.doctor.issues[0];
            let tip_text = if n == 1 { olo_kit::tr!("Olo Doctor: {}. Click to see it.", first) } else { olo_kit::tr!("Olo Doctor found {} things to fix: {}, and more. Click to see them.", n, first) };
            let (_, h) = tray_item(&mut d, "doctor", tip_text, Box::new(move |g, r| _ = icons::paint(g, r, "doctor")));
            let m = model.clone();
            d.hits.push(h.on_any_button(move |e, cx| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    run(&m, "run:olo-doctor", cx);
                }
            }));
        }
        // The battery: a click opens its menu (the power mode, Power's
        // preferences).
        if let Some(b) = st.battery {
            let mode = self.power_policy.modes.as_ref().map(|m| format!(", {}", m.active.label())).unwrap_or_default();
            let power = match (b.plugged, b.charging) {
                (true, true) => " — charging",
                (true, false) => " — plugged in",
                _ => "",
            };
            let tip_text = format!("{}%{power}{mode}", b.percent);
            let (r, h) = tray_item(&mut d, "battery", tip_text, Box::new(move |g, r| status::draw_battery(g, r, &theme::palette(), b.percent, b.plugged)));
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| match button(e) {
                MouseButton::Left | MouseButton::Right => {
                    let menu = m.read().battery_menu();
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:battery", r, menu, move |cmd, cx| run(&mm, cmd, cx));
                }
                _ => {}
            }));
        }
        // The links: Ethernet while a cable's connected, Wi-Fi while
        // there's an adapter. With both, the one not carrying the traffic
        // (the default route) is drawn faint. A click opens the link's
        // menu (its addresses and rates, Network's preferences).
        // A network that wants its sign-in page first (a captive portal):
        // a click opens the page.
        if let Some(p) = st.portal.clone() {
            let tip_text = olo_kit::tr!("“{}” wants you to sign in before it lets anything through. Click to open its sign-in page.", p.network);
            let (_, h) = tray_item(&mut d, "portal", tip_text, Box::new(move |g, r| _ = icons::paint(g, r, "browser")));
            d.hits.push(h.on_any_button(move |e, _| {
                if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    olo_system::network::open_portal(&p);
                }
            }));
        }
        use olo_system::network::Kind;
        let standing_by = |kind: Kind| st.wired.is_some() && st.wifi.as_ref().is_some_and(|w| w.ssid.is_some()) && st.primary.is_some_and(|p| p != kind);
        let faint = |on: bool| if on { Some(0.45) } else { None };
        if let Some(w) = st.wired.clone() {
            let by = standing_by(Kind::Ethernet);
            let speed = w.speed.map(|s| format!(", {}", olo_system::network::speed_text(s))).unwrap_or_default();
            let tip_text = format!("Ethernet{speed}{}", if by { ", standing by: Wi-Fi is in use" } else { "" });
            let (r, h) = tray_item(&mut d, "ethernet", tip_text, Box::new(move |g, r| g.with_element_opacity(faint(by), |g| status::draw_ethernet(g, r, &theme::palette()))));
            d.hits.push(link_hit(h, r, Kind::Ethernet, &model, view));
        }
        if let Some(w) = st.wifi.clone() {
            let by = standing_by(Kind::Wifi);
            // (How strong, to the point, is in its menu, read as it
            // opens: here it would draw the bar again at every waver.)
            let tip_text = match &w.ssid {
                Some(s) => format!("{s}{}", if by { ", standing by: Ethernet is in use" } else { "" }),
                None => olo_kit::words::tr("Not connected").into(),
            };
            let bars = w.ssid.as_ref().map(|_| w.bars);
            let (r, h) = tray_item(&mut d, "wifi", tip_text, Box::new(move |g, r| g.with_element_opacity(faint(by), |g| status::draw_wifi(g, r, &theme::palette(), bars))));
            d.hits.push(link_hit(h, r, Kind::Wifi, &model, view));
        }
        if let Some(vol) = st.volume {
            let tip_text = if vol.muted { "Muted".into() } else { format!("Volume {}%", (vol.level * 100.0).round()) };
            let (r, h) = tray_item(&mut d, "volume", tip_text, Box::new(move |g, r| status::draw_volume(g, r, &theme::palette(), vol.level, vol.muted)));
            let (m2, v) = (model.clone(), view.clone());
            let (m3, v3, menu_of) = (model.clone(), view.clone(), (st.sound.clone(), st.airpods.clone(), vol.muted, st.voice));
            d.hits.push(
                h.on_any_button(move |e, cx| {
                    // Either button: every output and input, Mute, and
                    // AirPods' controls; the wheel sets the volume.
                    if matches!(button(e), MouseButton::Left | MouseButton::Right) {
                        let mm = m3.clone();
                        let menu = sound_menu(menu_of.0.as_ref(), menu_of.1.as_ref(), menu_of.2, &menu_of.3);
                        open_menu(cx, &v3, "tray:volume", r, menu, move |cmd, cx| run(&mm, cmd, cx));
                    }
                })
                // One notch (or a trackpad swipe's worth) per 5% step.
                .on_scroll_wheel(move |e: &ScrollWheelEvent, cx| {
                    let dy = f32::from(e.delta.pixel_delta(px(24.0)).y);
                    let m2 = m2.clone();
                    v.update(cx, move |v, _| {
                        v.scroll += dy;
                        if v.scroll.abs() < 24.0 {
                            return;
                        }
                        let step = v.scroll.signum();
                        v.scroll = 0.0;
                        m2.update(|d| {
                            if let Some(v) = &mut d.status.volume {
                                v.level = (v.level + step * 0.05).clamp(0.0, 1.0);
                                status::set_volume(v.level);
                            }
                        });
                    });
                }),
            );
        }
        // Notifications: a bell with the unread count. A click opens its
        // menu (the history, Do Not Disturb, the settings).
        if let Some(n) = st.notifications.clone() {
            let tip_text = match (n.quiet, n.unread) {
                (true, 0) => olo_kit::words::tr("Do Not Disturb is on").to_string(),
                (true, u) => olo_kit::tr!("Do Not Disturb is on — {} unread", u),
                (false, 0) => olo_kit::words::tr("No new notifications").to_string(),
                (false, u) => olo_kit::words::count(u as u64, "1 new notification", "{n} new notifications"),
            };
            let (unread, quiet, hue) = (n.unread, n.quiet, n.badge);
            let (r, h) = tray_item(&mut d, "notifications", tip_text, Box::new(move |g, r| status::draw_bell(g, r, &theme::palette(), unread, quiet, hue)));
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| match button(e) {
                MouseButton::Left | MouseButton::Right => {
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:notifications", r, notifications_menu(quiet), move |cmd, cx| run(&mm, cmd, cx));
                }
                _ => {}
            }));
        }
        // Caffeinated: a cup, steaming while the machine is kept awake. A
        // click opens its menu (until turned off, for a while, with the lid
        // closed, Allow Sleep, Power's preferences).
        {
            let on = self.caffeinated;
            let tip_text = match (on, self.caffeinated_until) {
                (true, Some(t)) => olo_kit::tr!("Caffeinated until {}", status::time_of_day(t, &self.clock)),
                (true, None) => olo_kit::words::tr("Caffeinated: staying awake").into(),
                _ => olo_kit::words::tr("Stay awake (caffeinated)").into(),
            };
            let (r, h) = tray_item(&mut d, "caffeine", tip_text, Box::new(move |g, r| status::draw_cup(g, r, &theme::palette(), on)));
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| match button(e) {
                MouseButton::Left | MouseButton::Right => {
                    let menu = m.read().caffeine_menu();
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:caffeine", r, menu, move |cmd, cx| run(&mm, cmd, cx));
                }
                _ => {}
            }));
        }
        // Approving without asking: a key, gold while requests go ahead
        // without asking. A click opens its menu (for how long, which
        // takes the password; Ask Again; Security's preferences).
        {
            let tip_text = self.approval.tip(&self.clock);
            let on = self.approval.until.is_some();
            let (r, h) = tray_item(&mut d, "approve", tip_text, Box::new(move |g, r| status::draw_key(g, r, &theme::palette(), on)));
            let (m, v) = (model.clone(), view.clone());
            d.hits.push(h.on_any_button(move |e, cx| match button(e) {
                MouseButton::Left | MouseButton::Right => {
                    let menu = {
                        let d = m.read();
                        approve::menu(d.approval.until, &d.clock)
                    };
                    let mm = m.clone();
                    open_menu(cx, &v, "tray:approve", r, menu, move |cmd, cx| run(&mm, cmd, cx));
                }
                _ => {}
            }));
        }

        // ---- the applications: by display (its own first, then the
        // others left to right), by workspace, in order, each under its
        // heading (each display's workspaces with windows, and the one it
        // shows)
        // ---- on a row: the applications of the workspace this display
        // shows, as buttons between the tile and the tray, sharing the
        // room; then the line where it meets the desktop.
        if let Some((on, ws, teams)) = row_teams {
            let strip = rect(ROW_TILE_W, 0.0, (f32::from(tray.left()) - ROW_TILE_W).max(0.0), BAR_ROW);
            d.paint(move |g| {
                let p = theme::palette();
                style::fill_rect(g, strip, c(p.panel_background));
                let sep = shade(&p, p.panel_background, 1.25);
                style::vline_left_of(g, px(ROW_TILE_W), px(0.0), px(BAR_ROW), sep);
                style::vline(g, tray.left(), px(0.0), px(BAR_ROW), sep);
            });
            let mut end = f32::from(tray.left());
            if let Some(width) = background
                && let Some(r) = background_rect(end, width, teams.len())
            {
                background_button(&mut d, r, pointer, view, &model);
                end = f32::from(r.left());
            }
            for (team, button_r) in teams.iter().zip(row_team_rects(end, teams.len())) {
                self.team_row(&mut d, &p, button_r, team, on, Some(ws), pointer, view, &model, cx);
            }
            d.paint(move |g| {
                let p = theme::palette();
                let edge = shade(&p, p.panel_background, 1.6);
                if bottom {
                    style::hline(g, px(0.0), px(bar_w), px(0.0), edge);
                } else {
                    style::hline_above(g, px(0.0), px(bar_w), px(BAR_ROW), edge);
                }
            });
            return (d, BAR_ROW, false);
        }

        // (At the bottom, from the top of the bar: the widgets that are
        // at its foot elsewhere, then the applications, then those under
        // the tray elsewhere, just over it.)
        let mut y = if bottom {
            self.widget_rows(&mut d, olo_protocol::deskbar::Place::Foot, 0.0, pointer, pager_press, view, &model)
        } else {
            self.widget_rows(&mut d, olo_protocol::deskbar::Place::Top, TILE_H + tray_height(rows), pointer, pager_press, view, &model)
        };
        for on in self.displays_from(display.as_deref()) {
            let on = on.as_deref();
            let current = self.showing(on);
            let mut workspaces: Vec<u32> = self.windows_on(on).map(|w| w.workspace).chain([current]).collect();
            workspaces.sort();
            workspaces.dedup();
            for ws in workspaces {
                let teams = self.teams(on, Some(ws));
                // Where every workspace but the one its display shows
                // begins collapsed (Preferences ▸ Deskbar), the others are
                // their heading, its arrow showing what's under it.
                let fold = self.fold(on, ws, current, teams.len());
                let teams = if fold.is_some_and(|(open, _)| !open) { Vec::new() } else { teams };
                // The workspace showing is lit, its heading and
                // applications together, as one selection: on its own
                // ground, edged above and below.
                let group = rect(0.0, y, WIDTH, HEADING_H + teams.len() as f32 * ROW_H);
                let lit = self.lit(on, Some(ws));
                if lit {
                    let ground = self.ground(&p, on, Some(ws));
                    d.paint(move |g| style::fill_rect(g, group, c(ground)));
                }
                self.workspace_heading(&mut d, &p, rect(0.0, y, WIDTH, HEADING_H), on, ws, fold, pointer, view, &model);
                y += HEADING_H;
                for team in teams {
                    self.team_row(&mut d, &p, rect(0.0, y, WIDTH, ROW_H), &team, on, Some(ws), pointer, view, &model, cx);
                    y += ROW_H;
                }
                if lit {
                    d.paint(move |g| style::lit_edges(g, group, &theme::palette()));
                }
            }
        }

        if self.running_group {
            let windowless = self.windowless_teams();
            let group = rect(0.0, y, WIDTH, HEADING_H + windowless.len().max(1) as f32 * ROW_H);
            let ground = self.ground(&p, display.as_deref(), None);
            d.paint(move |g| style::fill_rect(g, group, c(ground)));
            background_caption(&mut d, rect(0.0, y, WIDTH, HEADING_H), "Background", true);
            y += HEADING_H;
            if windowless.is_empty() {
                background_caption(&mut d, rect(0.0, y, WIDTH, ROW_H), "No background apps", false);
                y += ROW_H;
            }
            for team in &windowless {
                self.team_row(&mut d, &p, rect(0.0, y, WIDTH, ROW_H), team, display.as_deref(), None, pointer, view, &model, cx);
                y += ROW_H;
            }
        }

        // The widgets at its foot, under the applications (over them
        // at the bottom, and those of the tray's under it here).
        y = self.widget_rows(&mut d, if bottom { olo_protocol::deskbar::Place::Top } else { olo_protocol::deskbar::Place::Foot }, y, pointer, pager_press, view, &model);
        // At the bottom, the tray and the tile under all that: drawn
        // where the last frame said, so drawn again if that moved.
        let mut again = false;
        let end = if bottom {
            let now = (y, tray_height(rows));
            if (now.0 - over_guess).abs() > 0.01 || (now.1 - tray_guess).abs() > 0.01 {
                self.over_tray.insert(key, now);
                again = true;
            }
            now.0 + now.1 + TILE_H
        } else {
            y
        };

        // Outer frame: a dark line on the sides where the Deskbar meets
        // the desktop (its left and bottom in the top right corner).
        d.paint(move |g| {
            let p = theme::palette();
            let edge = shade(&p, p.panel_background, 1.6);
            if left {
                style::vline_left_of(g, px(WIDTH), px(0.0), px(end), edge);
            } else {
                style::vline(g, px(0.0), px(0.0), px(end), edge);
            }
            if bottom {
                style::hline(g, px(0.0), px(WIDTH), px(0.0), edge);
            } else {
                style::hline_above(g, px(0.0), px(WIDTH), px(end), edge);
            }
        });
        (d, end.ceil(), again)
    }

    /// Whether `display`'s workspace `ws` folds in the bar being drawn
    /// (`drawing_for`), and if it does, whether it's open and how many
    /// applications it has: where every workspace but the one the bar's
    /// display shows (`current`, `display`'s) begins collapsed
    /// (`others_collapsed`), each other one does, open once its arrow has
    /// opened it in this bar (`others_shown`).
    fn fold(&self, display: Option<&str>, ws: u32, current: u32, apps: usize) -> Option<(bool, usize)> {
        fold_of(self.others_collapsed, &self.others_shown, self.drawing_for.as_deref(), display, ws, current, apps)
    }

    /// Workspace `ws`'s heading at `r`, on `display`'s Deskbar, its
    /// applications under it: its name as a quiet caption over their
    /// icons, the one showing's in the selection's text on its lit ground
    /// (`draw_bar` lights the whole workspace, `style::lit_ground`), and
    /// at its right end the workspace's windowing mode (click: the modes,
    /// and on the one showing, the arranging commands). A click goes
    /// there; on the workspace showing, the Workspaces menu; the right
    /// button, the heading's menu (`heading_menu`). One that folds
    /// (`fold`: open, and how many applications) has a latch before the
    /// mode, BOutlineListView's (`style::latch`): pointing right while
    /// its applications are away, down while they show under it (it
    /// pointed down to show and up to put away, an accordion's way; Ben,
    /// 2026-11-19: "I'd use ▸ when collapsed and ▾ when expanded … the
    /// familiar desktop outline convention, including in BeOS"); and
    /// while they're away how many there are before it: the modes stay
    /// in one column, the latches in another.
    #[allow(clippy::too_many_arguments)]
    fn workspace_heading(
        &self,
        d: &mut Drawing,
        p: &Palette,
        r: Bounds<Pixels>,
        display: Option<&str>,
        ws: u32,
        fold: Option<(bool, usize)>,
        pointer: &Pointer,
        view: &ViewRef<BarView>,
        model: &Model,
    ) {
        let name = self.workspace_name(display, ws);
        let here = self.lit(display, Some(ws));
        let mode = self.mode(display, ws);
        // The windowing mode, square at the right end, as far in as the
        // caption is from the left.
        let mode_r = rect(f32::from(r.right()) - ICON_INSET - ICON, f32::from(r.center().y) - ICON / 2.0, ICON, ICON);
        let key = format!("ws:{}:{ws}", display.unwrap_or(""));
        let mode_key = format!("mode:{}:{ws}", display.unwrap_or(""));
        let (open, mode_open) = (pointer.open(&key), pointer.open(&mode_key));
        let (hovered, mode_hovered) = (pointer.hot(&key), pointer.hot(&mode_key));
        let tip_text = match mode {
            WindowingMode::Standard => olo_kit::tr!("{}: windows stay where you put them. Click to choose a windowing mode.", name),
            WindowingMode::AutoTiling => olo_kit::tr!("{}: Auto-Tiling, every window takes a tile. Click to choose a windowing mode.", name),
            WindowingMode::Focus => olo_kit::tr!("{}: Focus, only the active window shows, zoomed. Click to choose a windowing mode.", name),
        };
        let ground = self.ground(p, display, Some(ws));
        // Folding (`fold`): its arrow just before the mode, as far from it
        // as the caption is from the arrow's count, and while the
        // applications are away how many there are, before the arrow.
        let fold_r = rect(f32::from(mode_r.left()) - FOLD_GAP - ICON, f32::from(r.center().y) - ICON / 2.0, ICON, ICON);
        let fold_key_s = format!("fold:{}:{ws}", display.unwrap_or(""));
        let fold_hovered = pointer.hot(&fold_key_s);
        let count = fold.filter(|&(shown, _)| !shown).map(|(_, apps)| apps.to_string());
        let fold_said = fold.map(|(shown, apps)| match (shown, apps) {
            (true, _) => olo_kit::tr!("{}. Click to put its applications away.", name),
            (false, 1) => olo_kit::tr!("{}: 1 application. Click to show it.", name),
            (false, n) => olo_kit::tr!("{}: {} applications. Click to show them.", name, n),
        });
        // (Its count is part of what a click on the arrow takes.)
        let count_w = count.as_ref().map_or(0.0, |n| f32::from(style::text_width(n.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL))).ceil() + 4.0);
        let fold_hit = Bounds::from_corners(point(fold_r.left() - px(2.0 + count_w), fold_r.top() - px(2.0)), point(fold_r.right() + px(2.0), fold_r.bottom() + px(2.0)));
        {
            let (name, tip_text, fold_said, count) = (name.clone(), tip_text.clone(), fold_said.clone(), count.clone());
            d.paint(move |g| {
                let p = theme::palette();
                if open || mode_open {
                    style::fill_rect(g, r, c(p.menu_selected_background));
                } else if hovered {
                    style::fill_rect(g, r, style::tint(ground, 0.8));
                }
                let ink = if open || mode_open {
                    c(p.menu_selected_item_text)
                } else if here {
                    c(p.list_selected_item_text)
                } else if hovered {
                    c(p.panel_text)
                } else {
                    c(olo_kit::palette::mix(p.panel_text, p.panel_background, 0.45))
                };
                let mut room = f32::from(mode_r.left()) - 4.0 - ICON_INSET;
                if let Some((shown, _)) = fold {
                    if fold_hovered {
                        let at = expand(fold_r, 2.0);
                        g.paint_quad(olo_kit::quad(style::snap(g, at), px(2.0), style::tint(ground, 0.7), px(0.0), olo_kit::transparent_black(), olo_kit::BorderStyle::Solid));
                    }
                    style::latch(g, fold_r, shown, ink);
                    // (Its applications away, the heading ends its group
                    // with the rule its last row would: two headings ran
                    // together.)
                    if !shown {
                        style::hline_above(g, r.left(), r.right(), r.bottom(), shade(&p, ground, 1.14));
                    }
                    room = f32::from(fold_r.left()) - 4.0 - ICON_INSET;
                    if let Some(count) = &count {
                        let drawn = style::label(g, fold_r.left() - px(4.0), r.center().y, Align::Right, count.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), ink);
                        room -= f32::from(drawn.size.width) + 6.0;
                    }
                    agent::record(
                        g,
                        agent::Node {
                            role: "Button",
                            name: fold_said.clone().map(Into::into),
                            value: Some(if shown { "expanded" } else { "collapsed" }.into()),
                            bounds: fold_hit,
                            enabled: true,
                            clickable: true,
                            ..Default::default()
                        },
                    );
                }
                style::label_fit(g, px(ICON_INSET), r.center().y, Align::Left, name.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::BOLD), ink, px(room));
                if mode_hovered && !mode_open {
                    let at = expand(mode_r, 2.0);
                    g.paint_quad(olo_kit::quad(style::snap(g, at), px(2.0), style::tint(ground, 0.7), px(0.0), olo_kit::transparent_black(), olo_kit::BorderStyle::Solid));
                }
                status::draw_mode(g, mode_r, &p, mode, (open || mode_open).then_some(ink));
                agent::record(g, agent::Node { role: "Button", name: Some(name.clone().into()), bounds: r, enabled: true, clickable: true, selected: Some(here), ..Default::default() });
                agent::record(g, agent::Node { role: "Button", name: Some(tip_text.clone().into()), bounds: expand(mode_r, 2.0), enabled: true, clickable: true, ..Default::default() });
            });
        }
        let dsp = display.map(str::to_owned);
        {
            let (m, v, dsp, k) = (model.clone(), view.clone(), dsp.clone(), key.clone());
            d.hits.push(hit(view, &key, r, None).on_any_button(move |e, cx| match button(e) {
                MouseButton::Right => {
                    let menu = m.read().heading_menu(dsp.as_deref(), ws);
                    let (mm, dd) = (m.clone(), dsp.clone());
                    open_menu(cx, &v, &k, r, menu, move |cmd, _cx| {
                        mm.update(|d| {
                            if !d.heading_command(dd.as_deref(), cmd) {
                                d.run_command(cmd);
                            }
                        })
                    });
                }
                MouseButton::Left if here => {
                    let menu = m.update(|d| {
                        d.menu_output = dsp.clone();
                        d.workspaces_menu(dsp.as_deref())
                    });
                    let mm = m.clone();
                    open_menu(cx, &v, &k, r, menu, move |cmd, cx| run(&mm, cmd, cx));
                }
                MouseButton::Left => request(Request::SwitchWorkspace { index: ws, output: dsp.clone() }),
                _ => {}
            }));
        }
        // (Over the row's, as the mode's is: a click on the arrow folds,
        // anywhere else on the row goes to the workspace.)
        if fold.is_some() {
            let (m, k) = (model.clone(), fold_key(self.drawing_for.as_deref(), display, ws));
            d.hits.push(hit(view, &fold_key_s, fold_hit, fold_said).occlude().on_any_button(move |e, _cx| {
                if button(e) == MouseButton::Left {
                    m.update(|d| {
                        if !d.others_shown.remove(&k) {
                            d.others_shown.insert(k.clone());
                        }
                    });
                }
            }));
        }
        {
            let (m, v, k) = (model.clone(), view.clone(), mode_key.clone());
            d.hits.push(hit(view, &mode_key, expand(mode_r, 2.0), Some(tip_text)).occlude().on_any_button(move |e, cx| {
                if !matches!(button(e), MouseButton::Left | MouseButton::Right) {
                    return;
                }
                let menu = m.update(|d| {
                    d.menu_output = dsp.clone();
                    d.menu_workspace = Some(ws);
                    let mut menu = if here { d.arrange_menu(mode) } else { d.modes_menu(mode) };
                    add_keys(&mut menu, &d.keys);
                    menu
                });
                let mm = m.clone();
                open_menu(cx, &v, &k, r, menu, move |cmd, cx| run(&mm, cmd, cx));
            }));
        }
    }

    /// An application's row at `r`: its icon and name, recessed while
    /// it has the focus, highlighted while Twitcher is on it. A click
    /// brings it forward, all its windows; the right button opens the
    /// menu of them; files dropped on it open with it; dragged out, it is
    /// a link to the program. Under workspace `ws`'s heading, it is its
    /// windows there.
    #[allow(clippy::too_many_arguments)]
    fn team_row(
        &mut self,
        d: &mut Drawing,
        p: &Palette,
        r: Bounds<Pixels>,
        team: &Team,
        display: Option<&str>,
        ws: Option<u32>,
        pointer: &Pointer,
        view: &ViewRef<BarView>,
        model: &Model,
        cx: &Cx<BarView>,
    ) {
        let notes = self.notes_of(team);
        let badge = self.badge_of(team);
        let takes_drops = self.handler(&team.key).is_some();
        let key = format!("team:{}:{}:{}", display.unwrap_or(""), ws.map_or(String::new(), |w| w.to_string()), team.key);
        let open = pointer.open(&key);
        let hovered = pointer.hot(&key);
        let focused = team.windows.iter().any(|w| w.focused);
        // (One with no windows isn't hidden: it is running, its name in
        // the panel's ink, as BeOS's Deskbar showed it.)
        let hidden = !team.windows.is_empty() && team.windows.iter().all(|w| w.minimized);
        // Twitcher's choice, while ⌘Tab (or ⌥Tab, ⌘`) is held.
        let chosen = team.windows.iter().any(|w| w.chosen);
        // What agents read of it: its unread count, notifications, progress.
        let said: Vec<String> = [
            badge.as_ref().and_then(|b| b.count).map(|n| format!("{n} unread")),
            notes.and_then(|d| d.notes).map(|(fresh, count)| match (count, fresh < 1.0) {
                (0, _) => olo_kit::words::tr("has notifications").to_owned(),
                (n, false) => olo_kit::tr!("has notifications ({})", n),
                (n, true) => olo_kit::tr!("has notifications ({}, the dot {}% full)", n, (fresh * 100.0).round()),
            }),
            badge.as_ref().and_then(|b| b.progress).map(|p| format!("{}% done", (p * 100.0).round())),
            team.windows.is_empty().then(|| olo_kit::words::tr("no windows open").to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        // In the workspace showing, the row is on its lit ground.
        let lit = self.lit(display, ws);
        let ground = self.ground(p, display, ws);
        if notes.is_some_and(|n| n.notes_shake.is_some() || n.unread_shake.is_some()) {
            d.animating = true;
        }
        // (Its blue dot drains with the age of what's unread, down to its
        // floor, where it stays: drawn again only while it's on its way.)
        if notes.is_some_and(|n| n.notes.is_some_and(|(fresh, _)| fresh < 1.0 && fresh > olo_protocol::notifications::UNREAD_FLOOR + 0.001)) {
            d.fading = true;
        }
        let (name, icon) = (team.name.clone(), team.icon.clone());
        let progress = badge.as_ref().and_then(|b| b.progress);
        // Files dragged onto an application open with it: lit while
        // they're over it.
        let drop_here = takes_drops && cx.files_dragged_over() && pointer.hot(&key);
        let in_row = self.spot.is_row();
        let dots = notes.unwrap_or_default();
        let dot_room = if dots.notes.is_some() || dots.unread { NOTE_DOT + NOTE_DOT_GAP } else { 0.0 };
        let text_x = f32::from(r.left()) + ICON_INSET + ICON + 8.0;
        let max_w = f32::from(r.right()) - text_x - 6.0 - dot_room;
        let font = style::ui_font(if focused { FontWeight::BOLD } else { FontWeight::NORMAL });
        // In a narrow button a clipped name can be just an ellipsis.
        // Keep a name that fits. Otherwise centre the icon and offer a tip.
        let show_name = max_w >= 2.0 * style::PLAIN_SIZE || (max_w > 0.0 && style::text_width(name.clone(), style::PLAIN_SIZE, font.clone()) <= px(max_w));
        d.paint(move |g| {
            let p = theme::palette();
            let selected = open || drop_here || (chosen && lit);
            if selected {
                // (Twitcher's choice in the workspace showing takes the
                // menu's selection, as the list's would be lost on its lit
                // ground.)
                style::fill_rect(g, r, c(p.menu_selected_background));
            } else if chosen {
                // As Twitcher marks it, in the selection's colours.
                style::selection_wash(g, style::snap(g, r), &p);
            } else if focused {
                // The active application sits slightly recessed.
                style::fill_rect(g, r, shade(&p, ground, 1.1));
                if !in_row {
                    style::hline(g, r.left(), r.right(), r.top(), shade(&p, ground, 1.25));
                }
            } else if hovered {
                style::fill_rect(g, r, style::tint(ground, 0.8));
            } else if in_row {
                style::fill_rect(g, r, shade(&p, ground, 1.03));
            }
            // (The wash's own edge is the chosen row's; horizontal row buttons
            // sit inside the bar without a column separator under them.)
            if !chosen && !in_row {
                style::hline_above(g, r.left(), r.right(), r.bottom(), shade(&p, ground, 1.14));
            }
            let icon_x = if show_name { f32::from(r.left()) + ICON_INSET } else { (f32::from(r.left()) + ((f32::from(r.size.width) - dot_room - ICON) / 2.0).floor()).max(f32::from(r.left())) };
            let icon_r = rect(icon_x, f32::from(r.center().y) - ICON / 2.0, ICON, ICON);
            let opacity = if hidden { 120.0 / 255.0 } else { 1.0 };
            let drawn = icon.as_deref().is_some_and(|i| icons::paint_faded(g, icon_r, i, opacity));
            if !drawn {
                icons::paint_faded(g, icon_r, "application", opacity);
            }
            let text_color = if selected {
                c(p.menu_selected_item_text)
            } else if chosen {
                c(p.list_selected_item_text)
            } else if hidden {
                style::disabled_text(&p)
            } else {
                c(p.panel_text)
            };
            if show_name {
                style::label_fit(g, px(text_x), r.center().y, Align::Left, name.clone(), style::PLAIN_SIZE, font.clone(), text_color, px(max_w));
            }
            let scale = g.scale_factor();
            let tau = std::f32::consts::TAU;
            // (Whole device pixels: the shake too, so the edge stays sharp.)
            let shaken = |t: Option<f32>| t.map_or(0.0, |t| (SHAKE_PX * (t * SHAKE_TIMES * tau).sin() * (1.0 - t).powi(2) * scale).round() / scale);
            let lit = open || drop_here || chosen;
            // Notifications unread: a dot at the right end, in the look's
            // colour for them (on a selected row, in its text's colour);
            // one just in shakes it a moment. As they fade it drains from
            // its right, to a floor (the rest a faint well of its colour).
            // No number beside it: how many is the history's to say.
            // One dot an app: red where it says something is waiting
            // in it (its notifications are that, or news beside it), else
            // this one, blue, for news alone.
            if let Some((fresh, _)) = dots.notes.filter(|_| !dots.unread) {
                let at = style::snap_centred(g, point(r.right() - px(NOTE_DOT_INSET + NOTE_DOT / 2.0), r.center().y), NOTE_DOT, NOTE_DOT);
                let color = if lit { text_color } else { c(p.notice) };
                let centre = point(at.center().x + px(shaken(dots.notes_shake)), at.center().y);
                style::draining_dot(g, centre, f32::from(at.size.width) / 2.0, fresh, color);
            }
            // Something unread or waiting in the app itself: a red dot,
            // whole while there is anything: at the right end, where the
            // blue one goes, and left of the blue one when there are both
            // (alone it sat a dot's width in from the others' line: Ben,
            // 2026-11-17, "if there is no blue dot then the red dot should
            // still be right aligned"). (On a selected row its red would
            // be lost on the highlight: ringed in the row's text colour
            // there.)
            if dots.unread {
                let x = r.right() - px(NOTE_DOT_INSET + NOTE_DOT / 2.0);
                let at = style::snap_centred(g, point(x, r.center().y), NOTE_DOT, NOTE_DOT);
                let centre = point(at.center().x + px(shaken(dots.unread_shake)), at.center().y);
                let radius = f32::from(at.size.width) / 2.0;
                if lit {
                    g.paint_sector(centre, px(0.0), px(radius + 1.0), 0.0, tau, text_color);
                }
                g.paint_sector(centre, px(0.0), px(radius), 0.0, tau, c(p.unread));
            }
            // Something under way (a download): a thin bar along the row's
            // foot, under the name, in the selection's colour on a faint
            // track.
            if let Some(done) = progress {
                let scale = g.scale_factor();
                let snap = |v: f32| (v * scale).round() / scale;
                let (left, right) = (snap(f32::from(icon_r.right()) + 8.0), snap(f32::from(r.right()) - NOTE_DOT_INSET));
                if right > left {
                    // (Clear of the names' descenders, a device pixel above the
                    // row's line.)
                    let bottom = snap(f32::from(r.bottom())) - 2.0 / scale;
                    let track = Bounds::from_corners(point(px(left), px(bottom - 2.0)), point(px(right), px(bottom)));
                    style::fill_rect(g, track, shade(&p, p.panel_background, 1.2));
                    let fill_to = snap(left + (right - left) * done as f32);
                    style::fill_rect(g, Bounds::from_corners(track.origin, point(px(fill_to), px(bottom))), c(p.keyboard_navigation));
                }
            }
            agent::record(
                g,
                agent::Node {
                    role: "Button",
                    name: Some(name.clone().into()),
                    value: (!said.is_empty()).then(|| said.join(", ").into()),
                    bounds: r,
                    enabled: true,
                    clickable: true,
                    selected: Some(chosen),
                    ..Default::default()
                },
            );
        });

        let team_key_ = team.key.clone();
        let dsp = display.map(str::to_owned);
        let (m, v, k) = (model.clone(), view.clone(), key.clone());
        let menu_team = team.clone();
        let (m_down, v_down, m_move, v_move, v_up) = (model.clone(), view.clone(), model.clone(), view.clone(), view.clone());
        let press = Press { at: point(px(0.0), px(0.0)), team: team.key.clone(), icon: team.icon.clone().unwrap_or_else(|| "application".into()), name: team.name.clone() };
        let mut row = hit(view, &key, r, (!show_name).then(|| team.name.clone()))
            .on_any_button(move |e, cx| match button(e) {
                // A click brings the application forward, every window of
                // it (with ⌘ held, starts a copy of it of its own, where
                // the app can run beside one); the right button opens the
                // menu of them, to choose one.
                MouseButton::Left if command_held() && !runs_once(&team_key_) => m.update(|d| d.launch_again(&team_key_)),
                MouseButton::Left => m.read().bring_forward(&team_key_, dsp.as_deref(), ws),
                MouseButton::Right => {
                    let menu = m.read().team_menu(&menu_team);
                    let (mm, tk, dd) = (m.clone(), team_key_.clone(), dsp.clone());
                    open_menu(cx, &v, &k, r, menu, move |cmd, _cx| mm.update(|d| d.team_command(&tk, cmd, dd.as_deref(), ws)));
                }
                _ => {}
            })
            // Dragged out: a link to its program, wherever it's dropped
            // (BeOS's Deskbar made links the same way).
            .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, cx| {
                let side = (32.0 * cx.scale_factor().ceil()).round() as u32;
                let _ = icons::bitmap(&press.icon, side);
                let _ = &m_down;
                let press = Press { at: e.position, ..press.clone() };
                v_down.update(cx, move |v, _| v.press = Some(press));
            })
            .moves_matter_while_pressed()
            .on_mouse_move(move |e: &MouseMoveEvent, cx| {
                if e.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let (at, m) = (e.position, m_move.clone());
                v_move.update(cx, move |v, cx| {
                    let Some(p) = v.press.clone() else { return };
                    let moved = at - p.at;
                    if f32::from(moved.x).hypot(f32::from(moved.y)) < DRAG_START {
                        return;
                    }
                    v.press = None;
                    let Some(program) = m.read().program(&p.team) else { return };
                    let mut drag = dnd::as_link(dnd::files(&[program], true, false));
                    drag.icon = dnd::picture(cx, &p.icon, 32.0, Some(&p.name), point(px(16.0), px(16.0)));
                    tip::hide(cx);
                    dnd::start(cx, drag, |_| BarMsg::Changed);
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, cx| v_up.update(cx, move |v, _| v.press = None));
        if takes_drops {
            let (m, tk) = (model.clone(), team.key.clone());
            row = row.on_drop(move |paths: &ExternalPaths, _cx| {
                let paths = paths.paths().to_vec();
                m.update(|d| d.dropped(&tk, paths));
            });
        }
        d.hits.push(row);
    }
}

impl Deskbar {
    fn pager_is_current(&self, on: Option<&str>, p: &pager::Press) -> bool {
        !self.folded
            && !self.spot.is_row()
            && self.shown_on(on).as_ref() == Some(&p.output)
            && self.live.widgets.iter().any(|w| w.id == p.widget && w.is_pager())
            && p.count == self.workspace.1
            && p.workspace < self.workspace.1
            && self.maps.get(&p.output).is_some_and(|map| map.revision == p.revision)
    }

    fn pager(&self, drawing: &mut Drawing, id: u32, bounds: Bounds<Pixels>, press: Option<&pager::Press>, view: &ViewRef<BarView>) {
        let Some(output) = self.drawing_for.clone() else { return };
        let Some(info) = self.outputs.iter().find(|o| o.name == output && o.in_desktop()) else { return };
        let Some(map) = self.maps.get(&output) else { return };
        let revision = map.revision;
        let current = self.showing(Some(&output));
        let cells = map.projected(id, bounds, current, self.workspace.1, info);
        let (paint_cells, paint_press) = (cells.clone(), press.filter(|p| p.widget == id).cloned());
        let name = output.clone();
        let display = olo_protocol::display_number(&self.outputs, &output);
        drawing.paint(move |g| pager::paint(g, &paint_cells, current, id, &name, display, paint_press.as_ref()));
        let (down_view, move_view, up_view, out_view) = (*view, *view, *view, *view);
        let count = self.workspace.1;
        let down_cells = cells.clone();
        let up_cells = cells;
        drawing.hits.push(
            hit(view, &format!("workspace-pager:{id}"), bounds, Some(olo_kit::words::tr("Click a workspace to switch to it. Drag a window to another workspace to move it.").into()))
                .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, cx| {
                    if let Some(cell) = pager::cell_at(&down_cells, event.position) {
                        let press = pager::Press {
                            widget: id,
                            output: output.clone(),
                            revision,
                            count,
                            captured: false,
                            at: event.position,
                            position: event.position,
                            workspace: cell.workspace,
                            window: pager::window_at(cell, event.position),
                        };
                        down_view.update(cx, move |view, cx| {
                            view.end_pager(cx);
                            view.pager_press = Some(press);
                            cx.invalidate();
                        });
                    }
                })
                .moves_matter_while_pressed()
                .on_mouse_move(move |event: &MouseMoveEvent, cx| {
                    let position = event.position;
                    move_view.update(cx, move |view, cx| {
                        if let Some(press) = &mut view.pager_press
                            && press.widget == id
                        {
                            press.position = position;
                            if !press.captured && press.window.is_some() && pager::moved(press) {
                                press.captured = true;
                                view.pager_focus.focus_if_none(cx);
                                cx.set_layer_keyboard(LayerKeyboard::Exclusive);
                            }
                            cx.invalidate();
                        }
                    });
                })
                .on_mouse_up(MouseButton::Left, move |event, cx| {
                    let position = event.position;
                    let cells = up_cells.clone();
                    up_view.update(cx, move |view, cx| {
                        let Some(mut press) = view.end_pager(cx) else { return };
                        if press.widget != id || revision != press.revision || !view.model.read().pager_is_current(view.output.as_deref(), &press) {
                            return;
                        }
                        press.position = position;
                        let Some(target) = pager::cell_at(&cells, position) else { return };
                        let window = if press.captured || pager::moved(&press) {
                            let Some(window) = press.window.filter(|_| target.workspace != press.workspace) else { return };
                            Some(window)
                        } else if target.workspace == press.workspace {
                            None
                        } else {
                            return;
                        };
                        pager::request(Request::PagerAction { widget: id, output: press.output, revision, index: target.workspace, window });
                    });
                })
                .on_mouse_up_out(MouseButton::Left, move |_, cx| {
                    out_view.update(cx, move |view, cx| {
                        if view.pager_press.as_ref().is_some_and(|press| press.widget == id) {
                            view.end_pager(cx);
                        }
                    });
                }),
        );
    }

    /// The live widgets placed at `place`, in rows from `y` down (each on
    /// its own, or beside the one before; the tray's ground under the
    /// tray, the panel's at the foot, an etched line above them): where
    /// the next thing starts. Drawn on the layer over the bar; the
    /// ground, tips and clicks here.
    #[allow(clippy::too_many_arguments)]
    fn widget_rows(&self, d: &mut Drawing, place: olo_protocol::deskbar::Place, y: f32, pointer: &Pointer, pager_press: Option<&pager::Press>, view: &ViewRef<BarView>, model: &Model) -> f32 {
        let placed: Vec<olo_protocol::deskbar::Widget> = self.live.widgets.iter().filter(|w| w.place == place).cloned().collect();
        let rows = widgets::rows(&placed);
        if rows.is_empty() {
            return y;
        }
        let top = y;
        let app_height = |w: &olo_protocol::deskbar::Widget| self.glances.height(w);
        // Measure each row once (zero-copy for Inbox, Astra 24).
        let row_heights: Vec<f32> = rows.iter().map(|row| widgets::row_height(row, self.workspace.1, &app_height)).collect();
        let height: f32 = row_heights.iter().sum();
        if self.glances.fading() {
            d.fading = true;
        }
        let under_tray = place == olo_protocol::deskbar::Place::Top;
        let section = rect(0.0, top, WIDTH, height + TRAY_FOOT);
        d.paint(move |g| {
            let p = theme::palette();
            let ground = if under_tray { shade(&p, p.panel_background, 1.03) } else { c(p.panel_background) };
            style::fill_rect(g, section, ground);
            // (An etched line between it and what's above.)
            style::hline(g, px(0.0), px(WIDTH), section.top(), shade(&p, p.panel_background, 1.25));
            style::hline(g, px(0.0), px(WIDTH), section.top() + style::hairline(g), c(p.shine));
        });
        let mut y = top + TRAY_FOOT / 2.0;
        for (row, h) in rows.into_iter().zip(row_heights) {
            let r = rect(0.0, y, WIDTH, h);
            y += h;
            let spots: Vec<widgets::Spot> = if row.len() == 1 { vec![widgets::Spot::Row(r)] } else { widgets::cells(r, row.len(), TRAY_TEXT).into_iter().map(widgets::Spot::Cell).collect() };
            for (w, spot) in row.into_iter().zip(spots) {
                if matches!(w.measure, olo_protocol::deskbar::Measure::WorkspacePager) {
                    self.pager(d, w.id, r, pager_press, view);
                    continue;
                }
                let key = format!("widget:{}", w.id);
                let tip_text = self.widget_tip(&w);
                let at = match spot {
                    widgets::Spot::Row(r) | widgets::Spot::Tray(r) => r,
                    // (A cell's hit takes in half the gap at each side;
                    // not above or below, where the rows beside it are.)
                    widgets::Spot::Cell(c) => Bounds { origin: point(c.left() - px(olo_kit::metrics::TIGHT / 2.0), c.top()), size: size(c.size.width + px(olo_kit::metrics::TIGHT), c.size.height) },
                };
                let is_row = matches!(spot, widgets::Spot::Row(_));
                let is_inbox = glances::is_inbox_widget(&w);
                // Build the Inbox snapshot ONCE per widget and share its clear
                // plan between footer buttons and context menu (Astra 24).
                let inbox_info = is_inbox.then(|| self.inbox_menu_info(w.id)).flatten();
                let receipt = is_inbox.then(|| self.glances.inbox_receipt(w.id)).flatten();
                let vacant_dismiss = if is_row && receipt.is_none() {
                    inbox_info.as_ref().and_then(|info| olo_kit::glance::inbox_vacant_dismiss(at, info.count, info.preview, w.size, TRAY_TEXT, info.top_waits))
                } else {
                    None
                };
                let h = hit(view, &key, at, Some(tip_text));
                d.hits.push(self.widget_hit(h, &key, at, is_row, vacant_dismiss, inbox_info.clone(), view, model));
                // An inbox's buttons, over its card (or Undo on its receipt).
                if is_row && let Some(info) = inbox_info {
                    let attach_press = |el: Element, view: &ViewRef<BarView>, widget: u32, part: olo_kit::glance::InboxPart, cmd: String| {
                        let (v_down, v_up, v_out) = (view.clone(), view.clone(), view.clone());
                        el.on_mouse_down(MouseButton::Left, move |_, cx| {
                            let cmd = cmd.clone();
                            v_down.update(cx, move |v, cx| v.begin_inbox_press(InboxPress { widget, part, command: cmd }, cx));
                        })
                        .on_mouse_up(MouseButton::Left, move |_, cx| {
                            v_up.update(cx, |v, cx| v.release_inbox_visual(cx));
                        })
                        .on_mouse_up_out(MouseButton::Left, move |_, cx| {
                            v_out.update(cx, |v, cx| v.cancel_inbox_press(cx));
                        })
                    };
                    if let Some(rcpt) = receipt {
                        if rcpt.can_undo {
                            let (_, undo_bounds) = olo_kit::glance::inbox_receipt_laid(at, info.preview, w.size, TRAY_TEXT);
                            let cmd = format!("inbox-undo:{}:{}", w.id, rcpt.generation);
                            let (m, v_click) = (model.clone(), view.clone());
                            let btn_key = format!("inbox:{}:{}", w.id, olo_kit::glance::InboxPart::Undo.name());
                            let action = attach_press(hit(view, &btn_key, undo_bounds, None).occlude(), view, w.id, olo_kit::glance::InboxPart::Undo, cmd.clone());
                            d.hits.push(action.on_click(move |e: &ClickEvent, cx| {
                                if e.standard_click() {
                                    let (m, fallback) = (m.clone(), cmd.clone());
                                    v_click.update(cx, move |v, cx| {
                                        let chosen = v.take_inbox_press(w.id, olo_kit::glance::InboxPart::Undo).unwrap_or(fallback);
                                        run(&m, &chosen, cx);
                                    });
                                }
                            }));
                        }
                    } else if let Some(top_id) = info.top_id {
                        if let Some((_, buttons)) = olo_kit::glance::inbox_laid(at, info.count, info.preview, w.size, TRAY_TEXT, info.top_waits, info.clear_plan.is_some()) {
                            for (part, bounds) in buttons {
                                let cmd = if part == olo_kit::glance::InboxPart::ClearAll {
                                    inbox_clear_command(w.id, &info.clear_plan.as_ref().unwrap().0)
                                } else {
                                    inbox_command(part.name(), w.id, top_id, info.snooze_minutes)
                                };
                                let (m, v_click) = (model.clone(), view.clone());
                                let tip = match part {
                                    // (What waits in an app: put off, not for a time;
                                    // one clock, one name, as its menu says it.)
                                    olo_kit::glance::InboxPart::Snooze if info.top_waits => olo_kit::words::tr("Snooze until more is waiting").to_owned(),
                                    olo_kit::glance::InboxPart::Snooze => olo_kit::tr!("Snooze for {}", snooze_words(info.snooze_minutes)),
                                    olo_kit::glance::InboxPart::Dismiss => "Clear".to_owned(),
                                    // (What goes, and under it what stays.)
                                    // (As a sentence, as the other tips are: `inbox_clear_all_tip`.)
                                    olo_kit::glance::InboxPart::ClearAll => {
                                        let clears = info.clear_plan.as_ref().unwrap().0.len();
                                        let label = olo_kit::glance::inbox_clear_all_tip(clears, clears < info.count);
                                        info.stays.as_ref().map_or_else(|| label.clone(), |stays| format!("{label}\n{stays}"))
                                    }
                                    part => part.name().to_owned(),
                                };
                                let btn_key = format!("inbox:{}:{}", w.id, part.name());
                                if part == olo_kit::glance::InboxPart::ClearAll && pointer.hot(&btn_key) {
                                    d.retext.push((btn_key.clone().into(), tip.clone().into()));
                                }
                                // (Its own: the card under it isn't clicked too;
                                // mouse-down captures the exact targets so a redraw
                                // while held never adds a newcomer on release, Astra 1.)
                                // (Its tip centred on it, under the stack: `inbox_tip_anchor`.)
                                let anchor = olo_kit::glance::inbox_tip_anchor(at, bounds, olo_kit::tip::text_size(&tip).0, info.preview, w.size);
                                let action = attach_press(hit_tipped(view, &btn_key, bounds, Some(tip), anchor).occlude(), view, w.id, part, cmd.clone());
                                d.hits.push(action.on_click(move |e: &ClickEvent, cx| {
                                    if e.standard_click() {
                                        let (m, fallback) = (m.clone(), cmd.clone());
                                        v_click.update(cx, move |v, cx| {
                                            let chosen = v.take_inbox_press(w.id, part).unwrap_or(fallback);
                                            run(&m, &chosen, cx);
                                        });
                                    }
                                }));
                            }
                        }
                        // Its picture (a screenshot's): pressed and moved, its
                        // file is dragged out of the card, as out of its
                        // notification's banner (Ben, 2026-12-02: "i should be
                        // able to drag and drop from that widget to use the
                        // screenshot somewhere just like i can in the original
                        // notification"); a click on it opens the item, as one
                        // on the card does. Its tip: the file's name, which the
                        // card's title may be too narrow for beside it.
                        if let Some(pic) = &info.top_picture
                            && let Some(place) = olo_kit::glance::inbox_picture_laid(at, info.count, info.preview, w.size, TRAY_TEXT, info.top_waits, info.clear_plan.is_some(), pic)
                        {
                            let name = std::path::Path::new(&pic.file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let (v_down, v_move, v_up, v_out, m_click) = (*view, *view, *view, *view, model.clone());
                            let held = PicturePress { at: point(px(0.0), px(0.0)), note: top_id, picture: pic.clone() };
                            let opens = format!("run:olo-notifications --invoke {top_id}");
                            d.hits.push(
                                hit(view, &format!("inbox:{}:picture", w.id), place, Some(name))
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, cx| {
                                        let press = PicturePress { at: e.position, ..held.clone() };
                                        v_down.update(cx, move |v, cx| v.begin_picture_press(press, cx));
                                    })
                                    // (Heard wherever the pointer goes while it's
                                    // held, as the banner's: a brisk drag toward the
                                    // windows is off so small a picture by its first
                                    // move, and never began.)
                                    .on_drag_move(move |e: &MouseMoveEvent, cx| {
                                        let (at, held) = (e.position, e.pressed_button == Some(MouseButton::Left));
                                        v_move.update(cx, move |v, cx| if held { v.picture_moved(at, cx) } else { v.picture_press = None });
                                    })
                                    .on_mouse_up(MouseButton::Left, move |_, cx| v_up.update(cx, |v, _| v.picture_press = None))
                                    .on_mouse_up_out(MouseButton::Left, move |_, cx| v_out.update(cx, |v, _| v.picture_press = None))
                                    .on_click(move |e: &ClickEvent, cx| {
                                        if e.standard_click() {
                                            run(&m_click, &opens, cx);
                                        }
                                    }),
                            );
                        }
                        // A waiting card's Dismiss, drawn off in its place:
                        // its tip says where what waits is dealt with; a
                        // click on it does nothing (`widget_left_click_command`).
                        if info.top_waits
                            && let Some(off) = olo_kit::glance::inbox_vacant_dismiss(at, info.count, info.preview, w.size, TRAY_TEXT, true)
                        {
                            // (Short enough to stand in the bar: "Open Terminal to
                            // dismiss it" had run over its edge, Opus's look, 2026-11-29.)
                            let tip = if info.top_app.is_empty() { olo_kit::words::tr("Dealt with in its app").to_owned() } else { olo_kit::tr!("Dismiss it in {}", info.top_app) };
                            let anchor = olo_kit::glance::inbox_tip_anchor(at, off, olo_kit::tip::text_size(&tip).0, info.preview, w.size);
                            d.hits.push(hit_tipped(view, &format!("inbox:{}:dismiss-off", w.id), off, Some(tip), anchor).occlude());
                        }
                    }
                }
                d.placed.push(widgets::Placed { widget: w, spot });
            }
        }
        top + height + TRAY_FOOT
    }

    fn inbox_menu_info(&self, widget: u32) -> Option<InboxMenuInfo> {
        let snap = self.glances.inbox_snapshot(widget)?;
        Some(InboxMenuInfo {
            widget,
            top_id: snap.top.map(|c| c.id),
            top_waits: snap.top.is_some_and(|c| c.attention),
            top_app: snap.top.map(|c| c.app.trim().to_owned()).unwrap_or_default(),
            count: snap.count,
            snooze_minutes: snap.snooze_minutes,
            preview: snap.preview,
            clear_plan: snap.clear_plan,
            stays: snap.stays,
            top_picture: snap.top.and_then(|c| c.picture.clone()),
        })
    }

    /// What a widget does under the pointer: a click opens Activity
    /// Monitor (a Token Pool widget's, Token Pool); the other button, a
    /// menu with it and Deskbar's preferences.
    #[allow(clippy::too_many_arguments)]
    fn widget_hit(
        &self,
        h: Element,
        key: &str,
        r: Bounds<Pixels>,
        is_row: bool,
        vacant_dismiss: Option<Bounds<Pixels>>,
        inbox: Option<InboxMenuInfo>,
        view: &ViewRef<BarView>,
        model: &Model,
    ) -> Element {
        let (m, v, key) = (model.clone(), view.clone(), key.to_owned());
        let widget = key.strip_prefix("widget:").or_else(|| key.strip_prefix("tray:widget:")).and_then(|id| id.parse::<u32>().ok()).and_then(|id| self.live.widgets.iter().find(|w| w.id == id));
        let pool = widget.is_some_and(|w| matches!(w.measure, olo_protocol::deskbar::Measure::Pool { .. }));
        // Gate receipt lookup strictly on an active Notifications Inbox widget (Astra 21).
        let receipt = widget.filter(|w| glances::is_inbox_widget(w)).and_then(|w| self.glances.inbox_receipt(w.id).map(|info| (w.id, info)));
        let (opens, name) = match (&inbox, widget.and_then(|w| self.glances.opens(w))) {
            (Some(InboxMenuInfo { top_id: Some(id), .. }), _) => (format!("run:olo-notifications --invoke {id}"), "Open Item"),
            (Some(_), _) => ("run:olo-notifications --history".to_owned(), "Open Notifications"),
            (_, Some((opens, name))) => (opens, name),
            (_, None) if pool => ("run:olo-pool".to_owned(), "Token Pool"),
            (_, None) => ("run:olo-activity".to_owned(), "Activity Monitor"),
        };
        // (An inbox's cards turn with the wheel: a notch, a card.)
        let h = match (&inbox, receipt) {
            (Some(info), None) if info.count > 1 => {
                let id = info.widget;
                let m = model.clone();
                h.on_scroll_wheel(move |e: &ScrollWheelEvent, cx| {
                    let dy = f32::from(e.delta.pixel_delta(px(20.0)).y);
                    if dy.abs() >= 10.0 && !matches!(e.touch_phase, olo_kit::TouchPhase::Ended) {
                        run(&m, &format!("inbox-{}:{id}", if dy > 0.0 { "prev" } else { "next" }), cx);
                    }
                })
            }
            _ => h,
        };
        // (A divider opens nothing: its menu has Deskbar's settings alone.)
        let divider = widget.is_some_and(|w| w.measure.is_divider());
        let m_left = m.clone();
        let opens_left = opens.clone();
        h.on_click(move |e: &ClickEvent, cx| {
            if !e.standard_click() {
                return;
            }
            let pos = match e {
                ClickEvent::Mouse(m) => Some(m.up.position),
                ClickEvent::Keyboard(_) => None,
            };
            if let Some(cmd) = widget_left_click_command(divider, is_row, receipt, vacant_dismiss, pos, &opens_left) {
                run(&m_left, &cmd, cx);
            }
        })
        .on_mouse_down(MouseButton::Right, move |_, cx| {
            if divider {
                let menu = Menu::new("Widget").settings_item("deskbar", "pref:deskbar");
                let mm = m.clone();
                open_menu(cx, &v, &key, r, menu, move |cmd, cx| run(&mm, cmd, cx));
            } else {
                let menu = build_widget_menu(name, &opens, receipt, inbox.as_ref());
                let mm = m.clone();
                open_menu(cx, &v, &key, r, menu, move |cmd, cx| run(&mm, cmd, cx));
            }
        })
    }
}

/// Shared Inbox summary handed from `widgets_section` into `widget_hit` so
/// each Inbox widget is inspected once per build (Astra 24).
#[derive(Debug, Clone)]
struct InboxMenuInfo {
    widget: u32,
    top_id: Option<u32>,
    top_waits: bool,
    /// The top card's app (a waiting card's Dismiss says where it's dealt
    /// with).
    top_app: String,
    count: usize,
    snooze_minutes: u32,
    preview: bool,
    clear_plan: Option<(Vec<(u32, u64)>, String)>,
    stays: Option<String>,
    /// The top card's picture (a screenshot's), which drags out as its
    /// file.
    top_picture: Option<olo_protocol::notifications::CardPicture>,
}

/// Decide what a left-click at `pos` on a widget does:
/// - Dividers do nothing.
/// - On a standalone row (`is_row == true`) showing a receipt: interactive
///   receipts ignore card-body clicks (Undo is its own button), while failure /
///   no-op notice receipts dismiss immediately on click.
/// - On shared cells or tray placements (`is_row == false`), where no receipt
///   is painted, the widget keeps its normal primary click (Astra 20).
/// - Clicking inside a waiting card's vacant Dismiss slot does nothing instead
///   of opening the waiting item underneath (Astra 19).
fn widget_left_click_command(
    divider: bool,
    is_row: bool,
    receipt: Option<(u32, glances::ReceiptInfo)>,
    vacant_dismiss: Option<Bounds<Pixels>>,
    pos: Option<Point<Pixels>>,
    opens: &str,
) -> Option<String> {
    if divider {
        return None;
    }
    if is_row && let Some((widget, rcpt)) = receipt {
        return rcpt.dismissible_notice.then(|| format!("inbox-dismiss-notice:{widget}:{}", rcpt.generation));
    }
    if let (Some(b), Some(p)) = (vacant_dismiss, pos)
        && b.contains(&p)
    {
        return None;
    }
    Some(opens.to_owned())
}

/// Build a widget's right-click menu. For Inbox: a separator stands between
/// Dismiss/Later and the bulk clear command, and `Open Notifications` sits in
/// the same group as `Deskbar Preferences…` (Round 4 item 18).
fn build_widget_menu(name: &'static str, opens: &str, receipt: Option<(u32, glances::ReceiptInfo)>, inbox: Option<&InboxMenuInfo>) -> Menu {
    if let Some((widget, rcpt)) = receipt {
        let mut menu = Menu::new("Widget");
        if rcpt.can_undo {
            menu = menu.item("Undo", format!("inbox-undo:{widget}:{}", rcpt.generation)).separator();
        }
        return menu.item("Open Notifications", "run:olo-notifications --history").settings_item("deskbar", "pref:deskbar");
    }
    let mut menu = Menu::new("Widget").item(name, opens.to_owned());
    if let Some(info) = inbox {
        if let Some(id) = info.top_id {
            menu = menu
                .separator()
                .item("Previous", inbox_command("Previous", info.widget, id, info.snooze_minutes))
                .enabled(info.count > 1)
                .item("Next", inbox_command("Next", info.widget, id, info.snooze_minutes))
                .enabled(info.count > 1)
                .separator()
                // (One name for the clock, the foot's and the menu's: a
                // waiting card's snoozes until more is waiting.)
                .item("Snooze", inbox_command("Snooze", info.widget, id, info.snooze_minutes))
                // (What waits in an app goes as it's seen there, not here:
                // its Dismiss shown, and off, so the menu keeps its shape.)
                .item("Dismiss", inbox_command("Dismiss", info.widget, id, info.snooze_minutes))
                .enabled(!info.top_waits);
            if let Some((clearable, label)) = &info.clear_plan {
                menu = menu.separator().item(label.clone(), inbox_clear_command(info.widget, clearable));
            }
            return menu.separator().item("Open Notifications", "run:olo-notifications --history").settings_item("deskbar", "pref:deskbar");
        }
        // Empty Inbox: `name` is already "Open Notifications"; keep it in one group with Deskbar Preferences….
        return menu.settings_item("deskbar", "pref:deskbar");
    }
    menu.separator().settings_item("deskbar", "pref:deskbar")
}

/// Format an `inbox-clear` command carrying the exact captured `(id, instance)`
/// targets so activation never clears newcomers or reposted IDs.
fn inbox_clear_command(widget: u32, targets: &[(u32, u64)]) -> String {
    let list = targets.iter().map(|(id, inst)| format!("{id}@{inst}")).collect::<Vec<_>>().join(",");
    format!("inbox-clear:{widget}:{list}")
}

/// Parse the payload of `inbox-clear:{widget}:{id1}@{inst1},{id2}@{inst2},…`
/// (accepting plain `{id}` as `(id, 0)` too). Returns `None` on an empty or
/// malformed target list so nothing is sent.
fn parse_inbox_clear(rest: &str) -> Option<(u32, Vec<(u32, u64)>)> {
    let (widget, list) = rest.split_once(':')?;
    let widget = widget.parse::<u32>().ok()?;
    if list.is_empty() {
        return None;
    }
    let targets: Vec<(u32, u64)> = list
        .split(',')
        .map(|s| match s.split_once('@') {
            Some((id, inst)) => Some((id.parse::<u32>().ok()?, inst.parse::<u64>().ok()?)),
            None => Some((s.parse::<u32>().ok()?, 0)),
        })
        .collect::<Option<_>>()?;
    (!targets.is_empty()).then_some((widget, targets))
}

/// Bounded timeout on every Inbox D-Bus call so a stalled service never leaves
/// cards hidden or a worker blocked indefinitely (Astra 9).
const INBOX_DBUS_TIMEOUT: Duration = Duration::from_secs(5);

enum InboxOp {
    ClearMany { widget: u32, generation: u64, targets: Vec<(u32, u64)> },
    UndoClear(glances::UndoRequest),
}

/// Queue an Inbox `ClearMany` or `UndoClear` operation onto Deskbar's single
/// serialized D-Bus worker so mutations execute strictly in click order on one
/// connection (Astra 5), with bounded timeouts and guaranteed completion on
/// worker-start failure (Astra 9).
fn enqueue_inbox_op(op: InboxOp) {
    static WORKER: std::sync::OnceLock<Result<mpsc::Sender<InboxOp>, ()>> = std::sync::OnceLock::new();
    let tx = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<InboxOp>();
        match std::thread::Builder::new().name("deskbar-inbox-bus".into()).spawn(move || inbox_bus_worker(rx)) {
            Ok(_) => Ok(tx),
            Err(e) => {
                tracing::warn!("inbox worker spawn failed: {e}");
                Err(())
            }
        }
    });
    match tx {
        Ok(tx) => {
            if let Err(mpsc::SendError(op)) = tx.send(op) {
                fail_inbox_op(op);
            }
        }
        Err(()) => fail_inbox_op(op),
    }
}

fn fail_inbox_op(op: InboxOp) {
    match op {
        InboxOp::ClearMany { widget, generation, .. } => tell(Msg::InboxCleared { widget, generation, result: Err(()) }),
        InboxOp::UndoClear(req) => tell(Msg::InboxUndone { widget: req.widget, generation: req.generation, result: Err(()) }),
    }
}

fn inbox_bus_worker(rx: mpsc::Receiver<InboxOp>) {
    let mut conn: Option<zbus::blocking::Connection> = None;
    for op in rx {
        let Some(c) = inbox_session_conn(&mut conn) else {
            fail_inbox_op(op);
            continue;
        };
        match op {
            InboxOp::ClearMany { widget, generation, targets } => {
                let res = notifications_clear_many_on(c, Some("org.freedesktop.Notifications"), targets);
                if res.is_err() {
                    // Drop potentially broken transport so the next call reconnects cleanly.
                    conn = None;
                }
                tell(Msg::InboxCleared { widget, generation, result: res });
            }
            InboxOp::UndoClear(req) => {
                // Address Undo strictly to the unique D-Bus owner that answered ClearMany (Astra 2).
                let res = notifications_undo_clear_on(c, Some(req.owner.as_str()), &req.batch);
                if res.is_err() {
                    conn = None;
                }
                tell(Msg::InboxUndone { widget: req.widget, generation: req.generation, result: res });
            }
        }
    }
}

fn inbox_session_conn(slot: &mut Option<zbus::blocking::Connection>) -> Option<&zbus::blocking::Connection> {
    if slot.is_none() {
        match zbus::blocking::connection::Builder::session().and_then(|b| b.method_timeout(INBOX_DBUS_TIMEOUT).build()) {
            Ok(c) => *slot = Some(c),
            Err(e) => {
                tracing::warn!("inbox clear: session bus: {e}");
                return None;
            }
        }
    }
    slot.as_ref()
}

fn notifications_clear_many_on(conn: &zbus::blocking::Connection, destination: Option<&str>, targets: Vec<(u32, u64)>) -> Result<(Vec<u32>, String, String), ()> {
    let reply = conn.call_method(destination, olo_protocol::notifications::CONTROL_PATH, Some(olo_protocol::notifications::CONTROL), "ClearMany", &(targets, true)).map_err(|e| {
        tracing::warn!("inbox clear: ClearMany failed: {e}");
    })?;
    let owner = reply.header().sender().map(|s| s.to_string()).unwrap_or_else(|| "p2p".to_owned());
    let (cleared, batch): (Vec<u32>, String) = reply.body().deserialize().map_err(|e| {
        tracing::warn!("inbox clear: bad ClearMany reply: {e}");
    })?;
    Ok((cleared, owner, batch))
}

fn notifications_undo_clear_on(conn: &zbus::blocking::Connection, destination: Option<&str>, batch: &str) -> Result<Vec<u32>, ()> {
    let reply = conn.call_method(destination, olo_protocol::notifications::CONTROL_PATH, Some(olo_protocol::notifications::CONTROL), "UndoClear", &(batch,)).map_err(|e| {
        tracing::warn!("inbox undo: UndoClear failed: {e}");
    })?;
    reply.body().deserialize::<Vec<u32>>().map_err(|e| {
        tracing::warn!("inbox undo: bad UndoClear reply: {e}");
    })
}

/// How long a snooze is, in words ("15 minutes", "1 hour").
fn snooze_words(minutes: u32) -> String {
    match minutes {
        60 => "1 hour".to_owned(),
        m if m % 60 == 0 => format!("{} hours", m / 60),
        1 => "1 minute".to_owned(),
        m => format!("{m} minutes"),
    }
}

/// What an inbox's action does: a card turned here, the rest asked of
/// the notification service (which owns what is read and snoozed).
fn inbox_command(action: &str, widget: u32, note: u32, minutes: u32) -> String {
    match action {
        "Previous" => format!("inbox-prev:{widget}"),
        "Next" => format!("inbox-next:{widget}"),
        "Snooze" => format!("inbox-snooze:{widget}:{note}:{minutes}"),
        _ => format!("inbox-dismiss:{widget}:{note}"),
    }
}

/// A section's bevel: light along the top and left, dark along the
/// bottom.
fn section_bevel(g: &mut Painter, r: Bounds<Pixels>, p: &Palette) {
    style::hline(g, r.left(), r.right(), r.top(), c(p.shine));
    style::vline(g, r.left(), r.top(), r.bottom(), c(p.shine));
    style::hline_above(g, r.left(), r.right(), r.bottom(), shade(p, p.panel_background, 1.3));
}

/// Give each open app its button before spending space on the label.
fn background_rect(tray_left: f32, label_width: f32, count: usize) -> Option<Bounds<Pixels>> {
    let right = tray_left - ROW_GAP;
    let shown = count.min(row_capacity(right - ROW_H));
    if count > 0 && shown == 0 {
        return None;
    }
    // A shortened “Back…” would suggest a history button. Use an
    // application icon and the menu arrow when the name cannot fit.
    let width = right - ROW_TILE_W - row_apps_width(shown);
    let width = if width < label_width + 32.0 { width.min(BACKGROUND_ICON_WIDTH) } else { width.min((label_width + 36.0).max(BACKGROUND_WIDTH)) };
    (width >= ROW_H).then(|| rect(right - width, ((BAR_ROW - ROW_H) / 2.0).floor(), width, ROW_H))
}

fn background_button(d: &mut Drawing, r: Bounds<Pixels>, pointer: &Pointer, view: &ViewRef<BarView>, model: &Model) {
    const KEY: &str = "background-apps";
    let (open, hot) = (pointer.open(KEY), pointer.hot(KEY));
    d.paint(move |g| {
        let p = theme::palette();
        let (bg, ink) = if open {
            (c(p.menu_selected_background), c(p.menu_selected_item_text))
        } else {
            (if hot { style::tint(p.panel_background, 0.8) } else { shade(&p, p.panel_background, 1.06) }, c(p.panel_text))
        };
        style::fill_rect(g, r, bg);
        let name = olo_kit::words::tr("Background");
        let width = f32::from(r.size.width);
        let arrow_width = if width >= ICON + ROW_H {
            ROW_H
        } else if width >= ICON + 16.0 {
            14.0
        } else {
            width
        };
        if width > BACKGROUND_ICON_WIDTH {
            style::label(g, r.left() + px(ICON_INSET), r.center().y, Align::Left, name, style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), ink);
        } else if width > arrow_width {
            let x = f32::from(r.left()) + ((width - ICON - arrow_width) / 2.0).floor();
            icons::paint(g, rect(x, f32::from(r.center().y) - ICON / 2.0, ICON, ICON), "application");
        }
        let arrow = Bounds::from_corners(point(r.right() - px(arrow_width), r.top()), r.bottom_right());
        style::latch(g, arrow, true, ink);
        agent::record(g, agent::Node { role: "Button", name: Some(name.into()), bounds: r, enabled: true, clickable: true, ..Default::default() });
    });
    let (m, v) = (model.clone(), *view);
    d.hits.push(hit(view, KEY, r, Some(olo_kit::words::tr("Background Applications").to_owned())).on_any_button(move |e, cx| {
        if button(e) != MouseButton::Left {
            return;
        }
        let menu = m.update(|d| {
            let mut menu = Menu::new("Background");
            for team in d.windowless_teams() {
                named_item(&mut menu, &team.name, team.key, d.menu_icons.then_some(team.icon.as_deref()).flatten());
            }
            if menu.items.is_empty() { menu.item("No background apps", "none").enabled(false) } else { menu }
        });
        let m = m.clone();
        open_menu(cx, &v, KEY, r, menu, move |app, _| {
            let d = m.read();
            // A window may have opened since the menu appeared. Don't
            // toggle or hide it when the old entry is chosen.
            if d.apps.iter().any(|a| a.app_id == app) && !d.windows.iter().any(|w| team_key(w) == app) {
                d.bring_forward(app, None, None);
            }
        });
    }));
}

fn background_caption(d: &mut Drawing, r: Bounds<Pixels>, label: &'static str, heading: bool) {
    d.paint(move |g| {
        let p = theme::palette();
        let ink = c(olo_kit::palette::mix(p.panel_text, p.panel_background, if heading { 0.45 } else { 0.25 }));
        let name = olo_kit::words::tr(label);
        let (role, weight) = if heading { ("Heading", FontWeight::BOLD) } else { ("Label", FontWeight::NORMAL) };
        let font = style::ui_font(weight);
        let room = r.size.width - px(2.0 * ICON_INSET);
        let small = heading || style::text_width(name, style::PLAIN_SIZE, font.clone()) > room;
        let size = if small { style::SMALL_SIZE } else { style::PLAIN_SIZE };
        style::label_fit(g, px(ICON_INSET), r.center().y, Align::Left, name, size, font, ink, room);
        agent::record(g, agent::Node { role, name: Some(name.into()), bounds: r, ..Default::default() });
    });
}

fn watch_server(proxy: olo_kit::Proxy) {
    std::thread::Builder::new()
        .name("deskbar-events".into())
        .spawn(move || {
            loop {
                if let Some(path) = olo_protocol::socket_path() {
                    watch_connection(&path, |msg| proxy.send(msg));
                    proxy.send(Msg::MapsCleared);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("thread");
}

fn watch_connection(path: &std::path::Path, mut send: impl FnMut(Msg)) {
    use olo_protocol::EventKind as K;
    // During reload, the new server can restore approval or bring up
    // a display while Deskbar connects. Subscribe before asking for
    // the current state so no change can fall between the two.
    let Ok(mut watch) = Client::connect_to(path) else { return };
    let explicit = [K::Windows, K::Workspace, K::Power, K::Settings, K::Outputs, K::ArrangementUndo, K::PowerButton];
    // A server from before the roster refuses `Apps`; ask again with the
    // explicit kinds it does know (never the generic Subscribe, which
    // leaves out the opt-in PowerButton events). One from before
    // `SubscribeTo` itself gets the generic Subscribe, as it always did.
    let has_map = if !on_an_agents_screen()
        && (watch.subscribe_to(&[explicit.as_slice(), &[K::Apps, K::WorkspaceMap]].concat()).is_ok() || watch.subscribe_to(&[explicit.as_slice(), &[K::WorkspaceMap]].concat()).is_ok())
    {
        true
    } else if watch.subscribe_to(&[explicit.as_slice(), &[K::Apps]].concat()).is_ok() || watch.subscribe_to(&explicit).is_ok() || watch.subscribe().is_ok() {
        false
    } else {
        return;
    };
    if !has_map {
        send(Msg::MapsCleared);
    }
    let events = watch.into_subscribed_events();
    let Ok(mut c) = Client::connect_to(path) else { return };
    if let Ok(Reply::Windows { windows }) = c.request(&Request::ListWindows) {
        send(Msg::Windows(windows));
    }
    if let Ok(Reply::Workspaces { current, count, displays }) = c.request(&Request::Workspaces) {
        send(Msg::Workspace(current, count, displays));
    }
    if let Ok(Reply::Power { status }) = c.request(&Request::PowerStatus) {
        send(Msg::Power(status));
    }
    if let Ok(Reply::ArrangementUndo { undo, redo }) = c.request(&Request::ArrangementUndo) {
        send(Msg::Arrangement(undo, redo));
    }
    if let Ok(Reply::Settings { settings }) = c.request(&Request::GetSettings) {
        send(settings_msg(settings));
    }
    if let Ok(Reply::Outputs { outputs }) = c.request(&Request::Outputs) {
        send(Msg::Outputs(outputs));
    }
    // (An app_server from before the roster answers an error: no
    // application is listed without windows, and a cached list must go.)
    match c.request(&Request::ListApps) {
        Ok(Reply::Apps { apps }) => send(Msg::Apps(apps)),
        Ok(_) | Err(olo_protocol::ClientError::Server(_)) => send(Msg::Apps(Vec::new())),
        Err(_) => {}
    }
    drop(c);
    for e in events.flatten() {
        match e {
            Event::WindowsChanged { windows } => send(Msg::Windows(windows)),
            Event::WorkspaceMapChanged { output, revision, windows } => send(Msg::WorkspaceMap(output, revision, windows)),
            Event::AppsChanged { apps } => send(Msg::Apps(apps)),
            Event::WorkspaceChanged { current, count, displays } => send(Msg::Workspace(current, count, displays)),
            Event::PowerChanged { status } => send(Msg::Power(status)),
            Event::ArrangementUndoChanged { undo, redo } => send(Msg::Arrangement(undo, redo)),
            Event::SettingsChanged { settings } => send(settings_msg(settings)),
            Event::OutputsChanged { outputs } => send(Msg::Outputs(outputs)),
            Event::PowerButton { action: olo_protocol::power_button::PowerAction::RestartAsk, done: true } => send(Msg::PowerButton(Power::Restart)),
            Event::PowerButton { action: olo_protocol::power_button::PowerAction::ShutDownAsk, done: true } => send(Msg::PowerButton(Power::ShutDown)),
            _ => {}
        }
    }
}

/// The app's looper: the model kept as word comes, a bar on each
/// display, each told when to draw again; and the windows that aren't
/// a bar's.
struct Hub {
    model: Model,
    /// One on each display: its display (None: opened before the
    /// displays were known) and its window.
    bars: Vec<(Option<String>, WindowHandle<BarView>)>,
    /// Approve Without Asking's window, while it is open.
    approve: Option<WindowHandle<approve::Ask>>,
    /// Whether the clock shows seconds, to whoever ticks.
    seconds: mpsc::Sender<bool>,
    /// Single cancellable looper timer for the soonest live inbox deadline
    /// (receipt auto-collapse or single-card hide expiry): cancelled at once
    /// when a receipt closes on Undo, newcomer, or widget removal (Astra 12).
    inbox_timer: Option<(Instant, olo_kit::app_kit::TimerId)>,
}

impl Hub {
    fn tell_bars(&self, msg: impl Fn() -> BarMsg) {
        for (_, bar) in &self.bars {
            bar.messenger().send(msg());
        }
    }

    /// Keep a bar on each display that isn't a mirror. Even an empty
    /// list counts. Closed can arrive first and open a replacement
    /// for a display that has already gone.
    fn sync_bars(&mut self) {
        let wanted: Vec<Option<String>> = self.model.read().outputs.iter().filter(|o| o.in_desktop()).map(|o| Some(o.name.clone())).collect();
        tracing::debug!(?wanted, have = ?self.bars.iter().map(|(o, _)| o.clone()).collect::<Vec<_>>(), "displays");
        // A bar whose window the compositor closed (its display went,
        // or came back as another) is no bar: its display gets a new
        // one below. (Kept, it hid the Dell's missing Deskbar, 2026-11-01.)
        self.bars.retain(|(_, bar)| bar.is_open());
        // The server can list a display before Wayland offers it to
        // this connection. Try again when the display arrives.
        let known = olo_kit::display_names();
        for output in &wanted {
            if !self.bars.iter().any(|(o, _)| o == output) && known.contains(output) {
                self.bars.push((output.clone(), open_bar(self.model.clone(), output.clone())));
            }
        }
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.bars).into_iter().partition(|(o, _)| wanted.contains(o));
        self.bars = keep;
        for (_, bar) in gone {
            bar.close();
        }
    }

    /// The main display's bar (or any): what asks the person is its.
    fn main_bar(&self) -> Option<&WindowHandle<BarView>> {
        let main = self.model.read().main_output();
        self.bars.iter().find(|(o, _)| main.is_some() && *o == main).or(self.bars.first()).map(|(_, bar)| bar)
    }

    fn ask(&self, effect: Effect) {
        if let Some(bar) = self.main_bar() {
            bar.messenger().send(BarMsg::Effect(effect));
        }
    }

    /// Keep Deskbar's single looper inbox timer aligned with the soonest live
    /// deadline (cancelling it completely when no deadline remains, Astra 12).
    fn sync_inbox_timer(&mut self, app: &mut olo_kit::AppCx) {
        let next = self.model.read().glances.next_deadline();
        if self.inbox_timer.map(|(t, _)| t) == next {
            return;
        }
        if let Some((_, id)) = self.inbox_timer.take() {
            app.looper().cancel(id);
        }
        if let Some(at) = next {
            let delay = at.saturating_duration_since(Instant::now());
            let id = app.looper().after(delay, |_| tell(Msg::InboxTimer));
            self.inbox_timer = Some((at, id));
        }
    }

    fn message(&mut self, message: Box<dyn std::any::Any + Send>, app: &mut olo_kit::AppCx) {
        #[cfg(test)]
        return_test::observe(self, &*message);
        let Ok(m) = message.downcast::<Msg>() else { return };
        tracing::debug!(what = m.name(), "told");
        match *m {
            Msg::Changed => self.tell_bars(|| BarMsg::Changed),
            // The clock's minute: the bars, and an app widget's next entry
            // if one's time came.
            Msg::Tick => {
                self.tell_bars(|| BarMsg::Changed);
                if self.model.read().glances.turned() {
                    self.tell_bars(|| BarMsg::Meters(None));
                }
            }
            Msg::Displays | Msg::BarClosing(_) => {
                // The display can return before the closing window's looper
                // ends. Retire that window now, even if is_open still holds.
                if let Msg::BarClosing(id) = *m {
                    self.bars.retain(|(_, bar)| bar.id() != id);
                }
                self.sync_bars();
                self.tell_bars(|| BarMsg::Changed);
            }
            // The power button held for an "Asking First": its alert, as
            // the menu's Restart and Shut Down.
            Msg::PowerButton(action) => self.ask(Effect::ConfirmPower(action)),
            Msg::Effect(effect) => self.ask(effect),
            Msg::Approve(minutes) => match self.approve.as_ref().filter(|a| a.is_open()) {
                Some(open) => {
                    open.messenger().send(approve::Msg::Choose(minutes));
                }
                None => self.approve = Some(approve::Ask::open(minutes)),
            },
            m => {
                let taken = self.model.read().take(m);
                match taken {
                    Taken::Map(display) => {
                        for (name, bar) in &self.bars {
                            if name.as_ref().is_none_or(|n| *n == display) {
                                bar.messenger().send(BarMsg::Changed);
                            }
                        }
                    }
                    Taken::Changed => self.tell_bars(|| BarMsg::Changed),
                    Taken::Seconds(on) => {
                        let _ = self.seconds.send(on);
                        self.tell_bars(|| BarMsg::Changed);
                    }
                    Taken::Displays => {
                        self.sync_bars();
                        self.tell_bars(|| BarMsg::Changed);
                    }
                    Taken::Meters(tip_now) => self.tell_bars(|| BarMsg::Meters(tip_now.clone())),
                    Taken::Retip(tip_now) => self.tell_bars(|| BarMsg::Retip(tip_now.clone())),
                    Taken::Widgets => {
                        self.tell_bars(|| BarMsg::Changed);
                        self.tell_bars(|| BarMsg::Meters(None));
                    }
                    Taken::Nothing => {}
                }
            }
        }
        self.sync_inbox_timer(app);
    }
}

/// Tells the app as the clock's next minute comes (or second, while it
/// shows them: `seconds` says when that changes), so the bars draw the
/// time again. Asleep between.
fn tick(seconds: mpsc::Receiver<bool>) {
    std::thread::Builder::new()
        .name("deskbar-clock".into())
        .spawn(move || {
            let mut show_seconds = false;
            loop {
                match seconds.recv_timeout(status::until_next_tick(show_seconds)) {
                    Ok(on) => show_seconds = on,
                    Err(mpsc::RecvTimeoutError::Timeout) => tell(Msg::Tick),
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        })
        .expect("thread");
}

/// State carried across an in-place Deskbar reload: backwards-compatible with
/// the older order-only `Vec<String>` payload while also preserving any active
/// acknowledged Inbox receipt and its remaining Undo time (Astra 13).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum SavedDeskbar {
    V2 {
        order: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        receipts: Vec<glances::SavedReceipt>,
    },
    OrderOnly(Vec<String>),
}

impl SavedDeskbar {
    fn decode(text: &str) -> (Vec<String>, Vec<glances::SavedReceipt>) {
        match serde_json::from_str::<SavedDeskbar>(text) {
            Ok(SavedDeskbar::V2 { order, receipts }) => (order, receipts),
            Ok(SavedDeskbar::OrderOnly(order)) => (order, Vec::new()),
            Err(_) => (Vec::new(), Vec::new()),
        }
    }

    fn encode(order: &[String], receipts: Vec<glances::SavedReceipt>) -> Option<String> {
        if receipts.is_empty() { serde_json::to_string(order).ok() } else { serde_json::to_string(&SavedDeskbar::V2 { order: order.to_vec(), receipts }).ok() }
    }
}

fn main() {
    olo_crash::install();
    // A session or install from before the rename (Tabula) carries on.
    olo_xdg::legacy::adopt();
    // The shell: above apps and background work (olo_protocol::performance::tier).
    if let Err(e) = olo_system::priority::raise_self(olo_protocol::performance::SHELL_NICE) {
        tracing::debug!("Deskbar stays at its nice: {e}");
    }
    // (The shell is realtime for as long as it runs, app_server's doing:
    // its memory in RAM for good, as the rest of the desktop's core.)
    olo_system::realtime::keep_in_memory("Deskbar");
    olo_kit::run("olo.deskbar", |app| {
        let proxy = olo_kit::proxy();
        watch_server(proxy.clone());
        scan_installed(proxy.clone());
        std::thread::spawn(|| tell(Msg::Sources(olo_system::meters::sources())));
        // Applications installed or removed: listed again at once.
        let rescan = proxy.clone();
        if let Some(w) = olo_kit::watch::watch(desktop_entry::app_dirs(), move |_| scan_installed(rescan.clone())) {
            std::mem::forget(w);
        }
        // AppImages put in ~/AppImages or taken out (the folder there or
        // not, made later): listed again at once.
        scan_appimages(proxy.clone());
        let rescan = proxy.clone();
        if let Some(w) = olo_kit::watch::watch([appimages::dir()], move |_| scan_appimages(rescan.clone())) {
            std::mem::forget(w);
        }
        status::spawn(|s| tell(Msg::Status(s)));
        let tray_host = sni::start(None, |items| tell(Msg::Tray(items)));
        let (order, restored_receipts) = olo_kit::restored_state().map(|s| SavedDeskbar::decode(&s)).unwrap_or_default();
        let mut glances = glances::Glances::new();
        glances.restore_receipts(restored_receipts);
        let model: Model = Arc::new(Mutex::new(Deskbar {
            drawing_for: None,
            outputs: Vec::new(),
            windows: Vec::new(),
            maps: HashMap::new(),
            order,
            gone: HashMap::new(),
            workspace: (0, 1),
            showing: Vec::new(),
            status: status::Status::default(),
            power_policy: Default::default(),
            caffeinated: false,
            caffeinated_until: None,
            caffeinated_lid: false,
            clock: Default::default(),
            menu_icons: true,
            installed: Installed::default(),
            scanning: true,
            appimages: None,
            home: home::Home::follow(proxy.clone()),
            scanned_at: Some(Instant::now()),
            entries: HashMap::new(),
            installed_known: false,
            asked_process: Default::default(),
            last_focused: None,
            tiling: Default::default(),
            menu_output: None,
            menu_workspace: None,
            keys: KeyboardProfile::default(),
            unread_dots: true,
            folded: false,
            spot: olo_kit::settings::current().map(|s| s.deskbar.spot()).unwrap_or_default(),
            over_tray: HashMap::new(),
            others_collapsed: false,
            apps: Vec::new(),
            running_group: false,
            others_shown: Default::default(),
            approval: approve::Status::default(),
            approval_notes: None,
            arrangement: (None, None),
            notes_seen: None,
            shaking: HashMap::new(),
            tray_apps: Vec::new(),
            tray_host,
            badges: Vec::new(),
            tray_pictures: HashMap::new(),
            live: widgets::Live::new(),
            glances,
            pool_notes: None,
            portal_notes: None,
            portal_told: None,
            sources: Default::default(),
        }));
        let (seconds, ticking) = mpsc::channel();
        tick(ticking);
        // One on each display, by name (mirrors are known later, and put
        // away then). With none known yet (reconnecting to an app_server
        // still finding its displays), none: they come as app_server
        // lists them and this connection learns them (`sync_bars`).
        let bars = olo_kit::display_names().into_iter().flatten().map(|name| (Some(name.clone()), open_bar(model.clone(), Some(name)))).collect();
        let mut hub = Hub { model: model.clone(), bars, approve: None, seconds, inbox_timer: None };
        hub.sync_inbox_timer(app);
        // A display app_server listed before this app's connection knew it
        // (after a restart they come one by one, the external ones last):
        // its bar is opened once it is known here, not on the main display
        // in its stead (the Dell's bar hid under the Studio Display's,
        // 2026-11-01).
        olo_kit::on_displays_changed(|| tell(Msg::Displays));
        olo_kit::message_handler(app, move |message, app| hub.message(message, app));
        // Deskbar stays with no bar open (between a display going and
        // another coming).
        olo_kit::background_app();
        // Its applications' order and any active acknowledged Inbox receipts,
        // for the Deskbar it re-executes as (an upgrade, a lost GPU).
        olo_kit::on_upgrade(move |_| {
            let d = model.read();
            SavedDeskbar::encode(&d.order, d.glances.save_receipts())
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_of_unread_counts_wakes_the_bar_once_and_clearing_it_cancels_the_wake() {
        struct Row;
        impl View for Row {
            type Message = ();
            fn body(&mut self, _: &mut Cx<Self>) -> Element {
                div()
            }
        }
        const HANG_GUARD: Duration = Duration::from_secs(75);
        let _lint = olo_kit::lint::Lint::new();
        let window = olo_kit::open_window(WindowOptions::new("Unread", WIDTH, ROW_H), |_| Row);
        for clear in [false, true] {
            let (tx, rx) = mpsc::channel();
            window.update(move |_, cx| {
                // All counts arrive in one turn. The last timer marks
                // the end of the wakes due when that turn finishes.
                let mut pending = None;
                for count in 1..=53 {
                    let tx = tx.clone();
                    dot_frame(&mut pending, true, Duration::ZERO, cx, move |_, _| tx.send(count).unwrap());
                }
                if clear {
                    dot_frame(&mut pending, false, Duration::ZERO, cx, |_, _| panic!("cleared"));
                }
                cx.looper().after(Duration::ZERO, move |_| tx.send(0).unwrap());
            });
            if !clear {
                assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), 1);
            }
            assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), 0);
        }
        window.close();
    }

    /// A connection to the test server within `guard` (never an unbounded
    /// accept: a Deskbar that never connects fails the test, not hangs it).
    fn accept_within(listener: &std::os::unix::net::UnixListener, guard: Duration) -> std::os::unix::net::UnixStream {
        use std::os::fd::AsRawFd;
        let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ms = guard.as_millis().min(i32::MAX as u128) as i32;
        let ready = unsafe { libc::poll(&raw mut p, 1, ms) };
        assert_eq!(ready, 1, "the test server was not connected within {guard:?}");
        listener.accept().unwrap().0
    }

    #[test]
    fn approval_restored_while_deskbar_subscribes_reaches_the_tray() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        const HANG_GUARD: Duration = Duration::from_secs(75);

        let dir = test_dir::new("tray");
        let path = dir.path().join("server");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut until = None;
            watch_connection(&path, |msg| {
                if let Msg::Power(status) = msg {
                    until = status.auto_approve_until;
                }
            });
            tx.send(until).unwrap();
        });
        // The new server commits the handover just before registering
        // Deskbar. Only a current status query can see the approval.
        let mut status = olo_protocol::PowerStatus::default();
        for _ in 0..2 {
            let mut peer = accept_within(&listener, HANG_GUARD);
            peer.set_read_timeout(Some(HANG_GUARD)).unwrap();
            for line in BufReader::new(peer.try_clone().unwrap()).lines() {
                let request: Request = serde_json::from_str(&line.unwrap()).unwrap();
                let reply = match request {
                    Request::PowerStatus => Reply::Power { status: status.clone() },
                    Request::SubscribeTo { .. } => {
                        status.auto_approve_until = Some(42);
                        Reply::Ok
                    }
                    _ => Reply::Ok,
                };
                writeln!(peer, "{}", serde_json::to_string(&reply).unwrap()).unwrap();
                if matches!(request, Request::SubscribeTo { .. }) {
                    break;
                }
            }
        }
        assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), Some(42), "Deskbar missed the restored approval");
    }

    /// Deskbar fetches the roster when it connects and follows changes.
    /// With the widget enabled, Mail stays in Background after its last
    /// window closes and leaves when it quits.
    #[test]
    fn deskbar_follows_the_running_applications() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        const HANG_GUARD: Duration = Duration::from_secs(75);
        fn answer(peer: &mut UnixStream, reply: &Reply) {
            writeln!(peer, "{}", serde_json::to_string(reply).unwrap()).unwrap();
        }

        let dir = test_dir::new("roster");
        let path = dir.path().join("server");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        let watched = std::thread::spawn(move || {
            watch_connection(&path, |msg| {
                if let Msg::Apps(apps) = msg {
                    tx.send(apps).unwrap();
                }
            });
        });
        let mail = olo_protocol::AppInfo { app_id: "olo.mail".into(), pid: Some(7) };
        // The events' connection: its subscription names the roster.
        let mut events = accept_within(&listener, HANG_GUARD);
        events.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let mut line = String::new();
        BufReader::new(events.try_clone().unwrap()).read_line(&mut line).unwrap();
        assert!(matches!(serde_json::from_str(&line).unwrap(), Request::SubscribeTo { events } if events.contains(&olo_protocol::EventKind::Apps)), "{line}");
        answer(&mut events, &Reply::Ok);
        // The questions' connection: the roster as it is now.
        let mut asked = accept_within(&listener, HANG_GUARD);
        asked.set_read_timeout(Some(HANG_GUARD)).unwrap();
        for line in BufReader::new(asked.try_clone().unwrap()).lines() {
            let reply = match serde_json::from_str(&line.unwrap()).unwrap() {
                Request::ListApps => Reply::Apps { apps: vec![mail.clone()] },
                _ => Reply::Error { message: "not in this test".into() },
            };
            answer(&mut asked, &reply);
        }
        assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), [mail], "the roster asked for as Deskbar connects");
        answer(&mut events, &Reply::Event { event: Event::AppsChanged { apps: Vec::new() } });
        assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), [], "Mail gone, and Deskbar not told");
        drop(events);
        drop(asked);
        watched.join().unwrap();
    }

    /// A mixed-version deskbar: a server from before the roster rejects
    /// `Apps`, and Deskbar asks again for the explicit kinds it does know
    /// (PowerButton among them, which the old generic Subscribe omits),
    /// and clears its cached roster when `ListApps` is refused.
    #[test]
    fn pager_subscriptions_keep_power_button_on_intermediate_servers() {
        for (apps, maps) in [(true, true), (false, true), (true, false), (false, false)] {
            check_subscriptions(apps, maps);
        }
    }

    fn check_subscriptions(roster: bool, maps: bool) {
        use olo_protocol::EventKind as K;
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        const HANG_GUARD: Duration = Duration::from_secs(75);
        fn answer(peer: &mut std::os::unix::net::UnixStream, reply: &Reply) {
            writeln!(peer, "{}", serde_json::to_string(reply).unwrap()).unwrap();
        }

        let dir = test_dir::new("old-roster");
        let path = dir.path().join("server");
        let listener = UnixListener::bind(&path).unwrap();
        let (apps_tx, apps) = mpsc::channel();
        let watched = std::thread::spawn(move || {
            watch_connection(&path, |msg| {
                if let Msg::Apps(list) = msg {
                    let _ = apps_tx.send(list);
                }
            });
        });
        let mut events = accept_within(&listener, HANG_GUARD);
        events.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let mut reader = BufReader::new(events.try_clone().unwrap());
        let mut line = String::new();
        for (apps, map) in [(true, true), (false, true), (true, false), (false, false)] {
            line.clear();
            reader.read_line(&mut line).unwrap();
            let Request::SubscribeTo { events: kinds } = serde_json::from_str(&line).unwrap() else { panic!("expected SubscribeTo") };
            assert!(kinds.contains(&K::PowerButton), "{kinds:?}");
            assert_eq!((kinds.contains(&K::Apps), kinds.contains(&K::WorkspaceMap)), (apps, map));
            if (!apps || roster) && (!map || maps) {
                answer(&mut events, &Reply::Ok);
                break;
            }
            answer(&mut events, &Reply::Error { message: "unknown event".into() });
        }
        let mut asked = accept_within(&listener, HANG_GUARD);
        asked.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let questions = BufReader::new(asked.try_clone().unwrap());
        for line in questions.lines() {
            let request: Request = serde_json::from_str(&line.unwrap()).unwrap();
            let reply = match request {
                Request::ListApps => Reply::Error { message: "bad request: unknown variant `list_apps`".into() },
                _ => Reply::Error { message: "not in this test".into() },
            };
            answer(&mut asked, &reply);
        }
        assert_eq!(apps.recv_timeout(HANG_GUARD).unwrap(), [], "the roster a server without one has isn't empty");
        drop(asked);
        drop(reader);
        drop(events);
        watched.join().unwrap();
    }

    /// A server from before `SubscribeTo` at all refuses the explicit
    /// subscriptions: Deskbar falls back to the generic Subscribe and still
    /// receives windows, workspace and power events, and clears the roster.
    #[test]
    fn a_server_before_subscribe_to_gets_generic_subscribe_and_still_hears_events() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        const HANG_GUARD: Duration = Duration::from_secs(75);
        fn answer(peer: &mut std::os::unix::net::UnixStream, reply: &Reply) {
            writeln!(peer, "{}", serde_json::to_string(reply).unwrap()).unwrap();
        }
        #[derive(Debug)]
        enum Seen {
            Apps(usize),
            Windows(usize),
            Workspace(u32, u32, usize),
            WorkspaceMap(usize),
            Power(Option<u64>),
        }

        let dir = test_dir::new("pre-subscribe-to");
        let path = dir.path().join("server");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        let watched = std::thread::spawn(move || {
            watch_connection(&path, |msg| match msg {
                Msg::Apps(apps) => {
                    let _ = tx.send(Seen::Apps(apps.len()));
                }
                Msg::Windows(windows) => {
                    let _ = tx.send(Seen::Windows(windows.len()));
                }
                Msg::Workspace(current, count, displays) => {
                    let _ = tx.send(Seen::Workspace(current, count, displays.len()));
                }
                Msg::MapsCleared => {
                    let _ = tx.send(Seen::WorkspaceMap(0));
                }
                Msg::Power(status) => {
                    let _ = tx.send(Seen::Power(status.auto_approve_until));
                }
                _ => {}
            });
        });
        let mut events = accept_within(&listener, HANG_GUARD);
        events.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let mut reader = BufReader::new(events.try_clone().unwrap());
        let mut line = String::new();
        for _ in 0..4 {
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert!(matches!(serde_json::from_str::<Request>(&line).unwrap(), Request::SubscribeTo { .. }), "expected SubscribeTo first: {line}");
            answer(&mut events, &Reply::Error { message: "bad request: unknown variant `subscribe_to`".into() });
        }
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert!(matches!(serde_json::from_str::<Request>(&line).unwrap(), Request::Subscribe), "expected the generic Subscribe fallback: {line}");
        answer(&mut events, &Reply::Ok);
        let mut asked = accept_within(&listener, HANG_GUARD);
        asked.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let questions = BufReader::new(asked.try_clone().unwrap());
        for line in questions.lines() {
            let request: Request = serde_json::from_str(&line.unwrap()).unwrap();
            let reply = match request {
                Request::ListApps => Reply::Error { message: "bad request: unknown variant `list_apps`".into() },
                _ => Reply::Error { message: "not in this test".into() },
            };
            answer(&mut asked, &reply);
        }
        let mut seen = vec![
            rx.recv_timeout(HANG_GUARD).expect("Deskbar didn't clear the workspace map with an old server"),
            rx.recv_timeout(HANG_GUARD).expect("Deskbar didn't clear the roster with an old server"),
        ];
        assert!(seen.iter().any(|m| matches!(m, Seen::Apps(0))), "the roster wasn't cleared: {seen:?}");
        assert!(seen.iter().any(|m| matches!(m, Seen::WorkspaceMap(0))), "the workspace map wasn't cleared: {seen:?}");
        answer(&mut events, &Reply::Event { event: Event::WindowsChanged { windows: Vec::new() } });
        answer(&mut events, &Reply::Event { event: Event::WorkspaceChanged { current: 2, count: 4, displays: Vec::new() } });
        let mut status = olo_protocol::PowerStatus::default();
        status.auto_approve_until = Some(9);
        answer(&mut events, &Reply::Event { event: Event::PowerChanged { status } });
        let deadline = std::time::Instant::now() + HANG_GUARD;
        while seen.len() < 5 {
            let msg = rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).expect("Deskbar missed an event from the old server");
            seen.push(msg);
        }
        assert!(seen.iter().any(|m| matches!(m, Seen::Windows(0))), "no Windows event: {seen:?}");
        assert!(seen.iter().any(|m| matches!(m, Seen::Workspace(2, 4, 0))), "no Workspace event: {seen:?}");
        assert!(seen.iter().any(|m| matches!(m, Seen::Power(Some(9)))), "no Power event: {seen:?}");
        drop(asked);
        drop(reader);
        drop(events);
        watched.join().unwrap();
    }

    /// An installed entry whose Exec names a program that runs once is
    /// not started as a second copy, whether by its plain name or a path.
    #[test]
    fn a_runs_once_entry_is_never_started_as_a_second_copy() {
        let with_exec = |exec: &str| DesktopEntry { exec: Some(exec.into()), ..Default::default() };
        for exec in [
            "olo-mail",
            "olo-mail %U",
            "/usr/lib/olo/olo-mail --new-window",
            "/usr/bin/olo-tracker %U",
            "/opt/olo/olo-chrome",
            r#""/usr/bin/olo-mail" %U"#,
            r#""/opt/Olo Apps/olo-mail" %U"#,
            r#"/opt/Olo\ Apps/olo-tracker %U"#,
        ] {
            assert!(entry_runs_once(&with_exec(exec)), "{exec} should run once");
        }
        for exec in ["olo-terminal", "/usr/bin/olo-terminal %U", "/usr/bin/olo-rex", "/usr/bin/firefox %u", r#""/opt/Olo Apps/olo-terminal" %U"#] {
            assert!(!entry_runs_once(&with_exec(exec)), "{exec} can have a second copy");
        }
        assert!(!entry_runs_once(&DesktopEntry::default()), "an entry with no Exec can't start a second copy");
    }

    fn note(desktop_entry: Option<&str>, name: &str) -> NoteApp {
        NoteApp { desktop_entry: desktop_entry.map(str::to_owned), name: name.into(), newest: (1, 1), ..Default::default() }
    }

    #[test]
    fn notes_find_their_application() {
        // An Olo app's desktop entry is its window's app id with a dash.
        assert!(same_app(&note(Some("olo-terminal"), "Terminal"), "olo.terminal", None, "Terminal"));
        assert!(!same_app(&note(Some("olo-terminal"), "Terminal"), "olo.tracker", None, "Tracker"));
        // Another's: its window's app id, its entry's file or window class.
        let slack = DesktopEntry { id: "com.slack.Slack".into(), name: "Slack".into(), startup_wm_class: Some("Slack".into()), ..Default::default() };
        assert!(same_app(&note(Some("com.slack.Slack.desktop"), "Slack"), "Slack", Some(&slack), "Slack"));
        assert!(same_app(&note(Some("slack"), "Slack Desktop"), "Slack", None, "Slack"));
        // Else by name, a website's by its browser's.
        assert!(same_app(&note(None, "Google Chrome"), "google-chrome", None, "Google Chrome"));
        assert!(!same_app(&note(Some("org.gnome.Calendar"), "Calendar"), "olo.deskcalc", None, "DeskCalc"));
    }

    /// Every command in `menu` and its submenus, with its words.
    fn commands(menu: &Menu) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for item in &menu.items {
            match item {
                olo_kit::MenuItem::Action(a) => out.push((a.label.to_string(), a.command.to_string())),
                olo_kit::MenuItem::Submenu(m) => out.extend(commands(m)),
                olo_kit::MenuItem::Separator => {}
            }
        }
        out
    }

    fn entry(id: &str, name: &str, exec: &str) -> DesktopEntry {
        DesktopEntry { id: id.into(), name: name.into(), exec: Some(exec.into()), categories: vec!["System".into()], ..Default::default() }
    }

    fn installed(entries: Vec<DesktopEntry>) -> Installed {
        Installed { entries, ours: vec!["olo-terminal", "olo-calendar", "olo-slack", "olo-telegram"], preferences: true }
    }

    #[test]
    fn launcher_names_stay_distinct_for_profiles_and_existing_labels() {
        let entries = vec![
            entry("terminal", "Terminal", "gnome-terminal --profile=work"),
            entry("gnome-terminal", "Terminal", "gnome-terminal --profile=home"),
            entry("org.gnome.Console", "Terminal", "kgx"),
            entry("unchanged", "Terminal (GNOME)", "console"),
            entry("other", "Terminal (terminal)", "other"),
            entry("flat", "Terminal", "flatpak run --command= org.example.One"),
            entry("blank", "Terminal", "flatpak run \"--command=   \" org.example.Blank"),
            entry("second", "Terminal", "flatpak run --command=term org.example.Two"),
        ];
        let menu = |entries| {
            let mut rows = commands(&other_applications(&installed(entries)));
            rows.sort();
            rows
        };
        let labels = menu(entries.clone());
        assert_eq!(labels, menu(entries.into_iter().rev().collect()));
        for (id, expected) in [
            ("unchanged", "Terminal (GNOME)"),
            ("other", "Terminal (terminal)"),
            ("terminal", "Terminal (terminal.desktop)"),
            ("gnome-terminal", "Terminal (gnome-terminal)"),
            ("org.gnome.Console", "Terminal (kgx)"),
            ("flat", "Terminal (flat)"),
            ("blank", "Terminal (blank)"),
            ("second", "Terminal (term)"),
        ] {
            assert!(labels.contains(&(expected.into(), format!("desktop:{id}"))), "{labels:?}");
        }
    }

    /// Fedora's GNOME Terminal and a Slack web app are listed beside
    /// Olo's Terminal and Slack (issue #74). Olo's keep their names, and
    /// each other app says where it comes from. Every app stays in the
    /// menu and starts its own program. GNOME's Weather keeps its name,
    /// because Olo's Weather isn't installed. A program named as its app
    /// is ("slack") says nothing, so Slack's own app is named by its
    /// command. Two GNOME terminals are told apart by their programs.
    #[test]
    fn other_apps_named_as_olos_say_where_they_come_from() {
        let other = commands(&other_applications(&installed(vec![
            entry("org.gnome.Ptyxis", "Terminal", "ptyxis --new-window"),
            entry("xfce4-terminal", "terminal", "env GDK_BACKEND=wayland /usr/bin/xfce4-terminal"),
            entry("chrome-dibod-Default", "Slack", "/opt/google/chrome/google-chrome --profile-directory=Default --app-id=dibod"),
            entry("slack", "Slack", "/usr/bin/slack --enable-crashpad %U"),
            entry("org.telegram.desktop", "Telegram", "/usr/bin/flatpak run --branch=stable --command=Telegram org.telegram.desktop -- @@u %u @@"),
            entry("org.gnome.Weather", "Weather", "gnome-weather"),
            entry("org.gnome.TextEditor", "Text Editor", "gnome-text-editor %U"),
        ])));
        let said = |label: &str, command: &str| (label.to_owned(), command.to_owned());
        for item in [
            said("Terminal (GNOME)", "desktop:org.gnome.Ptyxis"),
            said("terminal (xfce4-terminal)", "desktop:xfce4-terminal"),
            said("Slack (web app)", "desktop:chrome-dibod-Default"),
            said("Slack (/usr/bin/slack)", "desktop:slack"),
            said("Telegram (Flatpak)", "desktop:org.telegram.desktop"),
            said("Weather", "desktop:org.gnome.Weather"),
            said("Text Editor", "desktop:org.gnome.TextEditor"),
        ] {
            assert!(other.contains(&item), "{item:?} not in {other:?}");
        }
        let ours = commands(&our_applications(&installed(Vec::new())));
        assert!(ours.contains(&said("Terminal", "run:olo-terminal")) && ours.contains(&said("Slack", "run:olo-slack")), "{ours:?}");

        let other = commands(&other_applications(&installed(vec![entry("org.gnome.Terminal", "Terminal", "gnome-terminal"), entry("org.gnome.Ptyxis", "Terminal", "ptyxis --new-window")])));
        assert_eq!(other, [said("Terminal (gnome-terminal)", "desktop:org.gnome.Terminal"), said("Terminal (ptyxis)", "desktop:org.gnome.Ptyxis")]);
    }

    /// Firefox is listed in Applications with Olo's own apps, and only
    /// there: a second entry under Other Applications ▸ Internet would
    /// list it twice.
    #[test]
    fn firefox_is_listed_with_olos_apps() {
        let firefox = DesktopEntry { categories: vec!["Network".into(), "WebBrowser".into()], ..entry("firefox-esr", "Firefox ESR", "/usr/lib/firefox-esr/firefox-esr %u") };
        let with = installed(vec![firefox, entry("org.gnome.Weather", "Weather", "gnome-weather")]);
        let said = |label: &str, command: &str| (label.to_owned(), command.to_owned());
        assert!(commands(&our_applications(&with)).contains(&said("Firefox ESR", "desktop:firefox-esr")));
        assert_eq!(commands(&other_applications(&with)), [said("Weather", "desktop:org.gnome.Weather")]);
    }

    /// In German, Olo's Calendar is "Kalender", and so is GNOME's
    /// Calendar where the system's language is German too: GNOME's says
    /// where it comes from in German. A GNOME Calendar named in English
    /// is told apart already, and keeps its name.
    #[test]
    fn other_apps_named_as_olos_in_olos_language() {
        test_language::in_language("de", || {
            let ours = commands(&our_applications(&installed(Vec::new())));
            assert!(ours.contains(&("Kalender".to_owned(), "run:olo-calendar".to_owned())), "{ours:?}");
            let other = commands(&other_applications(&installed(vec![
                entry("org.gnome.Calendar", "Kalender", "gnome-calendar"),
                entry("chrome-dibod-Default", "Slack", "/opt/google/chrome/google-chrome --app-id=dibod"),
            ])));
            assert_eq!(other, [("Kalender (GNOME)".to_owned(), "desktop:org.gnome.Calendar".to_owned()), ("Slack (Web-App)".to_owned(), "desktop:chrome-dibod-Default".to_owned())]);
            let other = commands(&other_applications(&installed(vec![entry("org.gnome.Calendar", "Calendar", "gnome-calendar")])));
            assert_eq!(other, [("Calendar".to_owned(), "desktop:org.gnome.Calendar".to_owned())]);
        });
    }

    /// A click on the active application's row hides its windows; the
    /// next shows them; any other application's are shown.
    #[test]
    fn a_click_on_the_active_application_hides_it() {
        let win = |id: u64, workspace: u32, focused: bool, minimized: bool| -> WindowInfo {
            serde_json::from_value(serde_json::json!({"id": id, "app_id": "olo.terminal", "title": "t", "pid": 1, "workspace": workspace, "minimized": minimized, "focused": focused})).unwrap()
        };
        let (a, b, elsewhere) = (win(1, 0, false, false), win(2, 0, true, false), win(3, 1, false, false));
        // Active here: its windows here go, not the one on another workspace.
        assert_eq!(row_click(&[&a, &b, &elsewhere], 0, true), RowClick::Hide(vec![1, 2]));
        // Hidden: the next click shows them (the compositor brings them back together).
        let (a, b) = (win(1, 0, false, true), win(2, 0, false, true));
        assert_eq!(row_click(&[&a, &b, &elsewhere], 0, true), RowClick::Show(vec![1, 2]));
        // Not the active one: shown.
        let (a, b) = (win(1, 0, false, false), win(2, 0, false, true));
        assert_eq!(row_click(&[&a, &b], 0, true), RowClick::Show(vec![1, 2]));
        // One of its windows hidden already and another active: the rest go.
        let (a, b) = (win(1, 0, true, false), win(2, 0, false, true));
        assert_eq!(row_click(&[&a, &b], 0, true), RowClick::Hide(vec![1]));
        // Under another workspace's heading: gone to, never hidden.
        let there = win(3, 1, true, false);
        assert_eq!(row_click(&[&there], 1, false), RowClick::Show(vec![3]));
        // None on the workspace: its newest.
        assert_eq!(row_click(&[&elsewhere], 0, true), RowClick::Show(vec![3]));
        assert_eq!(row_click(&[], 0, true), RowClick::Show(vec![]));
    }

    #[test]
    fn only_the_workspace_its_own_display_shows_starts_open() {
        use super::{fold_key, fold_of};
        let (one, two) = (Some("HEADLESS-1"), Some("HEADLESS-2"));
        let mut shown = std::collections::HashSet::new();
        // Off: nothing folds.
        assert_eq!(fold_of(false, &shown, one, one, 1, 0, 2), None);
        // On, in display one's Deskbar: the workspace one shows is open,
        // each other one folded and closed until its arrow opens it, the
        // one display two shows too.
        assert_eq!(fold_of(true, &shown, one, one, 0, 0, 2), None);
        assert_eq!(fold_of(true, &shown, one, one, 1, 0, 2), Some((false, 2)));
        assert_eq!(fold_of(true, &shown, one, two, 1, 1, 3), Some((false, 3)));
        assert_eq!(fold_of(true, &shown, one, two, 0, 1, 3), Some((false, 3)));
        // In display two's, the other way round.
        assert_eq!(fold_of(true, &shown, two, two, 1, 1, 3), None);
        assert_eq!(fold_of(true, &shown, two, one, 0, 0, 2), Some((false, 2)));
        // Opened by its arrow in one's Deskbar: open there, not in two's.
        shown.insert(fold_key(one, two, 1));
        assert_eq!(fold_of(true, &shown, one, two, 1, 1, 3), Some((true, 3)));
        assert_eq!(fold_of(true, &shown, two, two, 1, 1, 3), None);
        shown.insert(fold_key(one, one, 1));
        assert_eq!(fold_of(true, &shown, one, one, 1, 0, 2), Some((true, 2)));
        assert_eq!(fold_of(true, &shown, two, one, 1, 0, 2), Some((false, 2)));
        // (Another display's workspace of that number is its own.)
        assert_eq!(fold_of(true, &shown, one, two, 0, 1, 3), Some((false, 3)));
        // Nothing in it: nothing to put away.
        assert_eq!(fold_of(true, &shown, one, one, 2, 0, 0), None);
    }

    #[test]
    fn upgrade_tray_click_opens_about_olo_without_installing() {
        let mut launched = Vec::new();
        open_upgrade(|cmd| launched.push(cmd.to_owned()));
        assert_eq!(launched, ["olo-preferences about"]);

        // Tip accurately describes each state and says clicking opens Software Update.
        let mut st = status::Status::default();
        st.upgrade_offer.release = Some(status::ReleaseOffer {
            version: "2026.12.10-12345678".into(),
            title: "Olo 2026.12.10".into(),
            made: 1_796_900_000,
            download_bytes: 590_000_000,
            summary: Some("Release summary.".into()),
            repo: None,
        });
        assert_eq!(upgrade_tip(&st), "Olo 2026.12.10 is ready. Click to open Software Update.");

        st.upgrade_offer.release.as_mut().unwrap().repo = Some("dana/olo".into());
        assert_eq!(upgrade_tip(&st), "Olo 2026.12.10 from dana/olo is ready. Click to open Software Update.");

        st.upgrade = vec!["olo-deskbar".into(), "olo-terminal".into()];
        assert_eq!(upgrade_tip(&st), "A new build of Olo (2 programs) and Olo 2026.12.10 from dana/olo are ready. Click to open Software Update.");

        st.upgrade_offer.release = None;
        assert_eq!(upgrade_tip(&st), "A new build of Olo is ready (2 programs). Click to open Software Update.");

        st.upgrade_waiting = true;
        assert_eq!(upgrade_tip(&st), "A build of Olo is running. Olo upgrades once it finishes. Click to open Software Update.");

        st.upgrade_waiting = false;
        st.upgrade_offer.installing = Some(("v2026.12.10".into(), "downloading".into(), 0.42));
        assert_eq!(upgrade_tip(&st), "Installing Olo v2026.12.10 (downloading, 42%). Click to open Software Update.");
        st.upgrade_offer.installing = None;
        st.upgrade_offer.source = Some(olo_protocol::updates::Source::Folder("/projects/My Build".into()));
        assert_eq!(upgrade_tip(&st), "Local build from /projects/My Build is ready. Click to open Software Update.");
    }

    #[test]
    fn inbox_clear_command_carries_captured_targets_and_rejects_empty() {
        let cmd = inbox_clear_command(12, &[(17, 170), (18, 180), (25, 250)]);
        assert_eq!(cmd, "inbox-clear:12:17@170,18@180,25@250");
        assert_eq!(parse_inbox_clear(cmd.strip_prefix("inbox-clear:").unwrap()), Some((12, vec![(17, 170), (18, 180), (25, 250)])));
        assert_eq!(parse_inbox_clear("12:17,18"), Some((12, vec![(17, 0), (18, 0)])));
        assert_eq!(parse_inbox_clear("12:"), None);
        assert_eq!(parse_inbox_clear("12"), None);
        assert_eq!(parse_inbox_clear("12:17@abc"), None);
        assert_eq!(parse_inbox_clear("12:17,4294967296"), None);
        assert_eq!(parse_inbox_clear("bad:17@1,18@2"), None);
    }

    /// Astra 1, 13, 14, 19, 20: mouse-down capture survives redraw; reload
    /// state stays compatible with old order-only payloads; inbox menu commands
    /// skip `HeldModifiers` IPC; vacant Dismiss click on waiting cards is a
    /// no-op; shared-cell and tray placements keep their normal left-click even
    /// while a receipt exists.
    #[test]
    fn deskbar_inbox_click_guards_modifiers_and_reload_state() {
        // Astra 14: inbox menu commands never ask app_server for HeldModifiers.
        assert!(!menu_command_needs_modifier("inbox-clear:12:17@1,18@2"));
        assert!(!menu_command_needs_modifier("inbox-undo:12:1"));
        assert!(!menu_command_needs_modifier("inbox-dismiss:12:17"));
        assert!(!menu_command_needs_modifier("pref:deskbar"));
        assert!(menu_command_needs_modifier("run:olo-notifications --history"));
        assert!(menu_command_needs_modifier("desktop:olo-terminal"));

        // Astra 19: clicking inside the vacant Dismiss slot on a waiting card does nothing.
        let row = Bounds::new(point(px(0.0), px(0.0)), size(px(172.0), px(120.0)));
        let vacant = olo_kit::glance::inbox_vacant_dismiss(row, 2, true, olo_protocol::deskbar::Size::Medium, TRAY_TEXT, true).unwrap();
        assert_eq!(widget_left_click_command(false, true, None, Some(vacant), Some(vacant.center()), "run:olo-notifications --invoke 5"), None);
        assert_eq!(
            widget_left_click_command(false, true, None, Some(vacant), Some(point(px(20.0), px(20.0))), "run:olo-notifications --invoke 5"),
            Some("run:olo-notifications --invoke 5".to_owned())
        );

        // Astra 20: receipt suppresses left-click ONLY on standalone Row, never Cell or Tray.
        let rcpt = Some((12, glances::ReceiptInfo { generation: 1, can_undo: true, dismissible_notice: false }));
        assert_eq!(widget_left_click_command(false, true, rcpt, None, Some(point(px(20.0), px(20.0))), "run:olo-notifications --history"), None);
        assert_eq!(widget_left_click_command(false, false, rcpt, None, Some(point(px(20.0), px(20.0))), "run:olo-notifications --history"), Some("run:olo-notifications --history".to_owned()));
        // Dismissible failure/no-op notice closes immediately on left-click on Row.
        let notice = Some((12, glances::ReceiptInfo { generation: 2, can_undo: false, dismissible_notice: true }));
        assert_eq!(widget_left_click_command(false, true, notice, None, Some(point(px(20.0), px(20.0))), "run:olo-notifications --history"), Some("inbox-dismiss-notice:12:2".to_owned()));

        // Astra 13: SavedDeskbar decodes both legacy order-only JSON and V2 with receipts.
        let (order_old, rcpts_old) = SavedDeskbar::decode(r#"["olo.terminal","olo.tracker"]"#);
        assert_eq!(order_old, vec!["olo.terminal", "olo.tracker"]);
        assert!(rcpts_old.is_empty());
        let saved = vec![glances::SavedReceipt { widget: 12, count: 3, owner: ":1.9".into(), batch: "b-1".into(), remaining_ms: 5200 }];
        let encoded = SavedDeskbar::encode(&order_old, saved.clone()).unwrap();
        let (order_v2, rcpts_v2) = SavedDeskbar::decode(&encoded);
        assert_eq!((order_v2, rcpts_v2), (order_old, saved));

        // Astra 1: InboxPress captures the exact mouse-down command and ignores a newer listener's command on release.
        let mut press = Some(InboxPress { widget: 12, part: olo_kit::glance::InboxPart::ClearAll, command: "inbox-clear:12:17@1,18@2".into() });
        let taken = press.take().filter(|p| p.widget == 12 && p.part == olo_kit::glance::InboxPart::ClearAll).map(|p| p.command);
        assert_eq!(taken.as_deref(), Some("inbox-clear:12:17@1,18@2"));
    }

    /// Astra 23 (Deskbar client side): verifies `notifications_clear_many_on`
    /// and `notifications_undo_clear_on` send exactly ONE `ClearMany` call with
    /// `(targets, unread_only = true)` (never multiple `Dismiss`) and one
    /// `UndoClear(batch)` call over real D-Bus wire framing.
    #[test]
    fn deskbar_dbus_dispatch_sends_one_clear_many_and_one_undo_clear() {
        struct RecordingDoor {
            log: Arc<Mutex<Vec<String>>>,
        }
        #[zbus::interface(name = "com.olodesktop.Notifications1")]
        impl RecordingDoor {
            fn dismiss(&self, id: u32) {
                self.log.lock().unwrap().push(format!("Dismiss:{id}"));
            }
            fn clear_many(&self, targets: Vec<(u32, u64)>, unread_only: bool) -> (Vec<u32>, String) {
                self.log.lock().unwrap().push(format!("ClearMany:{unread_only}:{targets:?}"));
                let ids = targets.into_iter().map(|(id, _)| id).collect();
                (ids, "batch-xyz".into())
            }
            fn undo_clear(&self, batch: String) -> Vec<u32> {
                self.log.lock().unwrap().push(format!("UndoClear:{batch}"));
                vec![17, 18]
            }
        }

        let (server_sock, client_sock) = std::os::unix::net::UnixStream::pair().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let door = RecordingDoor { log: log.clone() };
        let guid = zbus::Guid::generate();
        let srv = std::thread::spawn(move || {
            zbus::blocking::connection::Builder::async_io_unix_stream(server_sock).server(guid).unwrap().p2p().serve_at(olo_protocol::notifications::CONTROL_PATH, door).unwrap().build().unwrap()
        });
        let client = zbus::blocking::connection::Builder::async_io_unix_stream(client_sock).p2p().method_timeout(INBOX_DBUS_TIMEOUT).build().unwrap();
        let _server_conn = srv.join().unwrap();

        let (cleared, _owner, batch) = notifications_clear_many_on(&client, None, vec![(17, 100), (18, 200)]).unwrap();
        assert_eq!((cleared, batch.as_str()), (vec![17, 18], "batch-xyz"));
        let restored = notifications_undo_clear_on(&client, None, &batch).unwrap();
        assert_eq!(restored, vec![17, 18]);
        assert_eq!(*log.lock().unwrap(), vec!["ClearMany:true:[(17, 100), (18, 200)]", "UndoClear:batch-xyz"]);
    }

    #[test]
    fn row_deskbar_opens_at_row_height_and_clamps_narrow_frames() {
        // Row spots open at BAR_ROW, corner spots at column initial height.
        for row in [Spot::Top, Spot::Bottom] {
            assert_eq!(initial_bar_height(row), BAR_ROW);
        }
        for corner in [Spot::TopRight, Spot::TopLeft, Spot::BottomRight, Spot::BottomLeft] {
            assert_eq!(initial_bar_height(corner), TILE_H + tray_height(1));
        }
        let clock_w = 186.0;

        // Pre-configure transition frame (column WIDTH = 172 before compositor widens row):
        // no negative coordinates, no tile overlap, no negative button widths.
        let (tray, clock, well) = row_tray_layout(WIDTH, 8, clock_w);
        assert!(f32::from(tray.left()) >= ROW_TILE_W);
        assert!(f32::from(well.left()) >= ROW_TILE_W);
        assert!(f32::from(clock.left()) >= ROW_TILE_W);
        assert!(f32::from(tray.size.width) >= 0.0 && f32::from(well.size.width) >= 0.0 && f32::from(clock.size.width) >= 0.0);
        assert!(row_team_rects(f32::from(tray.left()), 5).is_empty());

        // Wide row (1280 pt) with 0, 4, and 40 apps: non-overlapping, within bounds, >= ROW_BUTTON_MIN - ROW_BUTTON_GAP.
        let (tray, clock, well) = row_tray_layout(1280.0, 6, clock_w);
        assert_eq!(f32::from(clock.size.width), clock_w);
        assert!(f32::from(well.right()) <= f32::from(clock.left()));
        // Well sits at least 4 pt clear of both outer bar edges (y = 1 and y = BAR_ROW - 1).
        assert!(f32::from(well.top()) - 1.0 >= 4.0);
        assert!((BAR_ROW - 1.0) - f32::from(well.bottom()) >= 4.0);
        assert!(row_team_rects(f32::from(tray.left()), 0).is_empty());
        let four = row_team_rects(f32::from(tray.left()), 4);
        assert_eq!(four.len(), 4);
        assert_eq!(f32::from(four[0].size.width), ROW_BUTTON_MAX - ROW_BUTTON_GAP);
        assert_eq!(f32::from(four[1].left() - four[0].right()), ROW_BUTTON_GAP);
        let many = row_team_rects(f32::from(tray.left()), 40);
        assert!(!many.is_empty() && many.len() < 40);
        for b in &many {
            assert!(f32::from(b.left()) >= ROW_TILE_W + ROW_GAP);
            assert!(f32::from(b.right()) <= f32::from(tray.left()) - ROW_GAP + 0.01);
            assert!(f32::from(b.size.width) >= ROW_BUTTON_MIN - ROW_BUTTON_GAP);
        }
    }

    #[test]
    fn a_row_clock_keeps_one_space_and_a_steady_tray_through_the_day() {
        let mut saved = None;
        let font = style::ui_font(FontWeight::NORMAL);
        for day in [Day::new(2028, 5, 1), Day::new(2028, 9, 27)] {
            for (twenty_four_hour, show_seconds) in [(false, false), (false, true), (true, false), (true, true)] {
                let clock = olo_protocol::ClockSettings { twenty_four_hour, show_seconds, show_day: true };
                let mut first = None;
                let mut widest = 0.0_f32;
                for minute in 0..1440 {
                    let time = olo_kit::when::civil_time(minute / 60, minute % 60, show_seconds.then_some(minute % 60), twenty_four_hour);
                    let expected = format!("{} {time}", day.named(true, false));
                    let text = ClockText::new(day, time);
                    let (width, _) = RowClock::widths(&mut saved, &text.date, &clock, 1.0);
                    let (_, bounds, well) = row_tray_layout(1280.0, 6, width);
                    let (line, right, size) = text.labels(true, bounds.size.width);
                    assert!(right.is_none() && line.as_str() == expected.as_str(), "{expected}");
                    let need = f32::from(style::text_width(line, size, font.clone())) + 2.0 * TRAY_TEXT;
                    widest = widest.max(need);
                    assert!(need <= f32::from(bounds.size.width), "{expected} needs {need}");
                    assert_eq!(*first.get_or_insert((well, bounds)), (well, bounds));
                }
                assert_eq!(first.unwrap().1.size.width, px((widest / 2.0).ceil() * 2.0));
            }
        }
    }

    #[test]
    fn widget_hover_cards_open_toward_the_desktop() {
        let r = rect(950.0, 7.0, 16.0, 16.0);
        for right in [Spot::TopRight, Spot::BottomRight] {
            let (beside, side) = widget_card_place(right, r);
            assert_eq!(side, tip::TipPlace::Left);
            assert_eq!(f32::from(beside.size.width), WIDTH);
        }
        for left in [Spot::TopLeft, Spot::BottomLeft] {
            let (beside, side) = widget_card_place(left, r);
            assert_eq!(side, tip::TipPlace::Right);
            assert_eq!(f32::from(beside.size.width), WIDTH);
        }
        assert_eq!(widget_card_place(Spot::Top, r), (r, tip::TipPlace::Below));
        assert_eq!(widget_card_place(Spot::Bottom, r), (r, tip::TipPlace::AboveEnd));
    }

    #[test]
    fn fold_button_and_folded_startup_only_at_top_right() {
        for spot in Spot::ALL {
            let offered = fold_button_rect(spot, 0.0).is_some();
            assert_eq!(offered, spot == Spot::TopRight, "fold button presence for {spot:?}");
        }
        for (wire, spot) in
            [("top-right", Spot::TopRight), ("top-left", Spot::TopLeft), ("bottom-right", Spot::BottomRight), ("bottom-left", Spot::BottomLeft), ("top", Spot::Top), ("bottom", Spot::Bottom)]
        {
            let s: olo_protocol::Settings = serde_json::from_str(&format!(r#"{{"deskbar":{{"place":"{wire}","folded":true}}}}"#)).unwrap();
            let Msg::Settings(msg) = settings_msg(s) else {
                panic!("expected Msg::Settings");
            };
            assert_eq!(msg.spot, spot);
            assert_eq!(msg.folded, spot == Spot::TopRight, "startup folded for {spot:?}");
        }
    }
}
