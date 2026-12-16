//! What the palette can find, and what choosing each does. Everything
//! that touches another process (app_server, an app's menus, Passwords)
//! or the disk runs on a worker thread.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};

use olo_kit::{Proxy, commands};
use olo_protocol::{Client, Reply, Request, WindowInfo, shortcuts};
use olo_xdg::{
    apps::{OUR_APPS, our_app, preference_panes},
    desktop_entry,
};

/// What a result is (shown at its right, and how it ranks among equals).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Calculator,
    Command,
    Window,
    Application,
    Preference,
    Shortcut,
    Setting,
    Password,
    /// A calendar's event.
    Event,
    /// One of To-Do's to-dos.
    ToDo,
    File,
    Web,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Calculator => "Calculator",
            Kind::Command => "Command",
            Kind::Window => "Window",
            Kind::Application => "Application",
            Kind::Preference => "Preferences",
            Kind::Shortcut => "Shortcut",
            Kind::Setting => "Setting",
            Kind::Password => "Password",
            Kind::Event => "Event",
            Kind::ToDo => "To-Do",
            Kind::File => "File",
            Kind::Web => "Web",
        }
    }

    /// Added to a match's score: apps before files at the same match.
    pub fn weight(self) -> i32 {
        match self {
            Kind::Calculator => 1000,
            Kind::Application => 30,
            Kind::Command => 25,
            Kind::Shortcut | Kind::Setting => 35,
            Kind::Preference => 15,
            Kind::Window => 10,
            Kind::Password | Kind::Event | Kind::ToDo => 0,
            // Files come after anything else that matches as well.
            Kind::File => -60,
            Kind::Web => -1000,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    /// Keep the command for the recents key. Ranking uses it on every keystroke.
    Launch(String, Arc<desktop_entry::DesktopEntry>),
    /// One of our programs, with arguments.
    Spawn(Vec<String>),
    /// The shortcut id and, for Focus and Swap Main without a front
    /// window, the display where the Palette opened.
    Shortcut(String, Option<String>),
    Activate(u64),
    /// Keys pressed together in the window the palette was opened over
    /// (evdev codes, through the profile: `Request::PressKeys`), as text
    /// editing's are.
    Keys(Vec<u32>),
    /// A command from the menus of the app with this process id.
    Menu {
        pid: u32,
        command: String,
    },
    Open(PathBuf),
    /// A folder, or a file in its folder, shown in Tracker.
    Reveal(PathBuf),
    Password {
        vault: String,
        id: String,
    },
    Copy(String),
    /// The desktop's light or dark appearance.
    Theme(bool),
    /// Search the web in the web browser.
    Search(String),
    /// Put this in the query (a slash command chosen: "/ws ").
    Fill(String),
    /// Ask the AI (/ask): the answer shows in the palette.
    Ask(String),
}

impl Action {
    /// Names it among the recently chosen (stable across runs).
    pub fn key(&self) -> Option<String> {
        Some(match self {
            Action::Launch(c, _) => format!("launch:{c}"),
            Action::Spawn(a) => format!("spawn:{}", a.join(" ")),
            Action::Shortcut(id, _) => format!("shortcut:{id}"),
            Action::Open(p) => format!("open:{}", p.display()),
            Action::Password { vault, id } => format!("password:{vault}/{id}"),
            Action::Theme(dark) => format!("theme:{dark}"),
            Action::Keys(keys) => format!("keys:{}", keys.iter().map(u32::to_string).collect::<Vec<_>>().join("+")),
            // Windows and menus come and go; sums, searches and paths gone
            // to are one-offs.
            Action::Activate(_) | Action::Menu { .. } | Action::Copy(_) | Action::Search(_) | Action::Reveal(_) | Action::Fill(_) | Action::Ask(_) => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub kind: Kind,
    pub title: String,
    pub subtitle: String,
    /// Launchers and windows share this ID even when the language changes.
    pub app_id: Option<String>,
    /// Keys as a Mac shows them ("⌃⌘←").
    pub keys: Option<String>,
    pub icon: Option<String>,
    /// More words it answers to, lowercased, space separated.
    pub keywords: String,
    pub action: Action,
    pub enabled: bool,
}

impl Item {
    pub fn new(kind: Kind, title: impl Into<String>, action: Action) -> Item {
        let app_id = match (&kind, &action) {
            (Kind::Application, Action::Spawn(args)) => args.first().and_then(|bin| olo_xdg::apps::app_id_of(bin)),
            (Kind::Application, Action::Launch(_, e)) => Some(format!("desktop:{}", e.id)),
            _ => None,
        };
        Item { kind, app_id, title: title.into(), subtitle: String::new(), keys: None, icon: None, keywords: String::new(), action, enabled: true }
    }
    pub fn subtitle(mut self, s: impl Into<String>) -> Item {
        self.subtitle = s.into();
        self
    }
    pub fn icon(mut self, s: impl Into<String>) -> Item {
        self.icon = Some(s.into());
        self
    }
    pub fn keywords(mut self, s: impl AsRef<str>) -> Item {
        self.keywords = s.as_ref().to_lowercase();
        self
    }
}

/// What a worker found, for the UI thread.
pub enum Found {
    /// Applications, preference panels and settings (on start), and the
    /// language Olo's names among them are in.
    Fixed(Vec<Item>, &'static str),
    /// The windows and the window in front (before opening).
    Context {
        front: Option<Arc<WindowInfo>>,
        items: Vec<Item>,
    },
    /// The front app's menu commands.
    Menus(Vec<Item>),
    /// Files for query number `.0`.
    Files(u64, Vec<Item>),
    /// Passwords for query number `.0`.
    Passwords(u64, u64, Vec<Item>),
    PasswordManagerChanged,
    /// Calendar's events for query number `.0`.
    Events(u64, Vec<Item>),
}

/// The MIME types text is copied as (what's on the clipboard read as
/// text, for a path in it).
pub const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// "Go to" the path written whole in `text` (`files::written_path`: one
/// copied, or typed), if there's something there: shown in Tracker, a
/// folder in its window, a file selected in its folder's. Reads the
/// disk: off the UI thread.
pub fn go_to(text: &str, copied: bool) -> Option<Item> {
    let (shown, path) = olo_kit_base::files::written_path(text)?;
    let dir = std::fs::metadata(&path).ok()?.is_dir();
    let what = if copied { "The path in the clipboard, in Tracker" } else { "In Tracker" };
    Some(
        Item::new(Kind::Command, format!("Go to {shown}"), Action::Reveal(path))
            .subtitle(what)
            .icon(if dir { "folder" } else { "document" })
            .keywords("go to folder file path clipboard tracker reveal"),
    )
}

/// What settings are also called, in other systems and in everyday
/// words, for those who search by them: (panel, the setting's name or its
/// box's, words). A test keeps each naming one that's there.
const KNOWN_AS: &[(&str, &str, &str)] = &[
    ("appearance", "Theme", "dark mode light mode appearance"),
    ("appearance", "Night Mode", "night shift night light blue light warm colour temperature"),
    ("appearance", "Glow new windows for", "highlight new window"),
    ("appearance", "Pointer", "cursor mouse pointer theme arrow adwaita gnome"),
    ("backgrounds", "Wallpaper", "desktop background picture image"),
    ("datetime", "24-hour clock", "military time 24h"),
    ("default-apps", "Documents", "default app open with file types associations"),
    ("default-apps", "Pictures, Movies and Music", "default app open with file types associations"),
    ("default-apps", "Everything Else", "default app open with file types associations"),
    ("default-apps", "Web pages and links", "default browser"),
    ("default-apps", "Email links", "default mail email client"),
    ("default-apps", "Add a Kind", "custom file type extension own kind associate"),
    ("default-apps", "Open With Offers", "open with menu apps offered order"),
    ("datetime", "Set date and time automatically", "ntp network time sync clock"),
    ("datetime", "Set Time Zone", "timezone"),
    ("display", "Scale", "zoom size hidpi retina resolution bigger smaller"),
    ("display", "Refresh rate", "hz 120hz 60hz frequency"),
    ("display", "Brightness", "dim screen"),
    ("display", "Use as", "main primary mirror extend arrangement"),
    ("hot-corners", "Top left corner", "hot corners active screen corners mission control expose app overview show desktop"),
    ("hot-corners", "Top right corner", "hot corners active screen corners mission control expose app overview show desktop"),
    ("hot-corners", "Bottom left corner", "hot corners active screen corners mission control expose app overview show desktop"),
    ("hot-corners", "Bottom right corner", "hot corners active screen corners mission control expose app overview show desktop"),
    ("keyboard", "Key Repeat", "key repeat typematic"),
    ("keyboard", "Layout", "keymap language input source qwerty dvorak"),
    ("keyboard", "Caps Lock is another Control key", "remap caps ctrl"),
    ("keyboard", "Press Control twice for keyboard hints", "ctrl ctrl hints"),
    ("keyboard", "Profile", "mac windows beos shortcuts keys"),
    ("network", "Wi-Fi", "wifi wireless wlan internet"),
    ("notifications", "Silence banners and sounds", "do not disturb dnd focus quiet silence mute notifications"),
    // (One setting a power source since Power had three modes, df96bdbde.)
    ("power", "Turn off displays on battery", "screen sleep blank monitor off display after idle"),
    ("power", "Turn off displays plugged in", "screen sleep blank monitor off display after idle ac"),
    ("power", "Sleep on battery", "suspend standby put the computer to sleep after idle"),
    ("power", "Sleep plugged in", "suspend standby put the computer to sleep after idle ac"),
    ("screensaver", "Enable Screen Saver", "screensaver"),
    ("security", "Password lock", "lock screen"),
    ("sound", "Volume", "loudness speaker output level"),
    ("sound", "Input level", "microphone mic gain"),
    ("touchpad", "Tracking speed", "pointer cursor speed sensitivity"),
    ("touchpad", "Mouse speed", "pointer cursor speed sensitivity dpi"),
    ("touchpad", "Tap to click", "tapping"),
    ("touchpad", "Natural scrolling (content follows your fingers)", "reverse invert scroll direction"),
    ("touchpad", "Click with two fingers for a secondary click", "right click"),
    ("touchpad", "Left-handed (swap the buttons)", "swap mouse buttons"),
    ("touchpad", "Focus follows the pointer", "focus follows mouse sloppy focus"),
    ("touchpad", "Keep scrolling after a flick", "momentum inertia kinetic scrolling"),
    ("touchpad", "Pinch to zoom", "pinch zoom gesture"),
    ("touchpad", "Swiping", "swipe gesture three four fingers workspaces spaces back forward overview mission control"),
    ("touchpad", "Natural swiping", "reverse invert swipe direction"),
    ("touchpad", "Palms and Hovering Fingers", "palm rejection"),
    ("touchpad", "Ignore the touchpad while typing", "palm rejection disable while typing dwt"),
    ("windows", "Default mode", "tiling floating stacking"),
    ("windows", "Cascaded from the top left", "new windows in standard mode window placement position center centre middle cascade"),
    ("windows", "In the middle of the screen", "new windows in standard mode window placement position center centre middle cascade"),
];

/// Whether `item` is another program's app (a desktop entry's, not
/// one of Olo's), which the palette finds after a second tap of Ctrl.
pub fn other_app(item: &Item) -> bool {
    item.kind == Kind::Application && matches!(item.action, Action::Launch(..))
}

/// Installed applications, our own first, the preference panels and the
/// settings in them, and the desktop's appearance, as `Found::Fixed`.
pub fn found_fixed() -> Found {
    let language = olo_kit::words::current().code;
    Found::Fixed(fixed(), language)
}

/// Installed applications, our own first, the preference panels and the
/// settings in them, and the desktop's appearance.
fn fixed() -> Vec<Item> {
    let ours: Vec<&str> = OUR_APPS.iter().map(|(bin, _, _)| *bin).filter(|bin| olo_xdg::apps::offered(bin)).collect();
    let mut items = applications(desktop_entry::all(), &ours);
    // The desktop's panels, then the apps' panes (an app's by its name,
    // as the app itself is listed: told apart by what it is, Preferences).
    for (arg, name, icon) in preference_panes() {
        items.push(
            Item::new(Kind::Preference, *name, Action::Spawn(vec!["olo-preferences".into(), arg.to_string()])).icon(*icon).subtitle("Preferences").keywords(format!("settings preferences {arg}")),
        );
    }
    // Every setting in the panels (`olo_xdg::settings`, made from them as
    // they're drawn), named with its panel: Preferences opens on it, lit.
    for s in olo_xdg::settings::PREFERENCE_SETTINGS {
        let Some((_, panel, icon)) = preference_panes().find(|(arg, _, _)| *arg == s.panel) else { continue };
        // (A choice, or a short name, says what it's of: "Theme: Dark",
        // "Night Mode: Warmth"; by its box's own part, "Syncing with
        // 1Password: Automatically" of "Passwords: Syncing with 1Password".)
        let of = s.group.rsplit(": ").next().unwrap_or(s.group);
        let title = if !of.is_empty() && (s.role == "RadioButton" || s.name.chars().count() < 12) { format!("{of}: {}", s.name) } else { s.name.to_owned() };
        let place = [*panel, s.tab, s.group].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ▸ ");
        let args = vec!["olo-preferences".into(), s.panel.into(), "--tab".into(), s.tab.into(), "--group".into(), s.group.into(), "--show".into(), s.name.into()];
        let known_as = KNOWN_AS.iter().filter(|(p, n, _)| *p == s.panel && (*n == s.name || *n == s.group)).map(|k| k.2).collect::<Vec<_>>().join(" ");
        items.push(
            Item::new(Kind::Preference, title, Action::Spawn(args))
                .icon(*icon)
                .subtitle(format!("Preferences ▸ {place}"))
                .keywords(format!("settings preferences {} {} {} {} {known_as}", s.panel, panel, s.tab, s.group)),
        );
    }
    items.push(Item::new(Kind::Setting, "Dark appearance", Action::Theme(true)).icon("appearance").keywords("dark mode theme night"));
    items.push(Item::new(Kind::Setting, "Light appearance", Action::Theme(false)).icon("appearance").keywords("light mode theme day"));
    items
}

/// The applications: Olo's apps that are installed (`ours`) in the
/// language chosen, found by their English names too; Preferences; then
/// the other apps installed (`entries`). An app with the same name as one
/// of Olo's is told apart by where it comes from ("Terminal (GNOME)":
/// `app_names::others_named`).
fn applications(entries: Vec<desktop_entry::DesktopEntry>, ours: &[&str]) -> Vec<Item> {
    let tr = olo_kit::words::tr;
    let mut items = Vec::new();
    for (bin, name, icon) in OUR_APPS.iter().filter(|(bin, _, _)| ours.contains(bin)) {
        items.push(Item::new(Kind::Application, tr(name), Action::Spawn(vec![bin.to_string()])).icon(*icon).keywords(format!("{name} {}", bin.trim_start_matches("olo-"))));
    }
    items.push(Item::new(Kind::Application, tr("Preferences"), Action::Spawn(vec!["olo-preferences".into()])).icon("preferences").keywords("preferences settings"));
    // Our own apps' entries are listed already.
    let others: Vec<_> = entries
        .into_iter()
        .filter(|e| {
            !e.no_display && e.exec_words().first().and_then(|exe| Path::new(exe).file_name()).is_some_and(|file| !ours.iter().any(|bin| file == *bin))
        })
        .collect();
    let names = {
        let shown: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
        olo_kit::app_names::others_named(&others.iter().collect::<Vec<_>>(), &shown)
    };
    for (e, name) in others.into_iter().zip(names) {
        let Some(cmd) = e.command() else { continue };
        let keywords = format!("{} {}", e.generic_name.clone().unwrap_or_default(), e.id.replace(['.', '-'], " "));
        let cmd = if e.terminal { format!("olo-terminal -e {cmd}") } else { cmd };
        let comment = e.comment.clone().unwrap_or_default();
        let icon = e.icon.clone();
        let mut item = Item::new(Kind::Application, name, Action::Launch(cmd, e.into())).keywords(keywords).subtitle(comment);
        item.icon = icon;
        items.push(item);
    }
    items
}

/// Title, subtitle, and enabled state for Command Palette's `ToggleDeskbar`
/// entry: enabled only at the top right, where folding covers no window.
fn deskbar_fold_item(spot: olo_protocol::deskbar::Spot, folded: bool, group: &str) -> (&'static str, String, bool) {
    if spot.can_fold() {
        (if folded { "Show Deskbar" } else { "Hide Deskbar" }, group.to_owned(), true)
    } else {
        ("Hide Deskbar", olo_kit::words::tr("Deskbar folds only at the top right, where it covers no window.").to_owned(), false)
    }
}

fn window_item(w: &WindowInfo, entries: &[desktop_entry::DesktopEntry]) -> Item {
    let (app, icon, english, id) = match our_app(&w.app_id) {
        Some((name, icon)) => {
            let short = w.app_id.strip_prefix("olo.").unwrap_or(&w.app_id);
            (olo_kit::words::tr(name).to_owned(), Some(icon.to_owned()), name, Some(format!("olo.{short}")))
        }
        None => match desktop_entry::find_among(entries, &w.app_id) {
            Some(e) => (e.name.clone(), e.icon.clone(), "", Some(format!("desktop:{}", e.id))),
            None => (w.app_id.clone(), None, "", (!w.app_id.is_empty()).then(|| format!("wayland:{}", w.app_id))),
        },
    };
    let keywords = if w.name.is_some() { format!("window switch {app} {english} {}", w.title) } else { format!("window switch {app} {english}") };
    let mut item = Item::new(Kind::Window, w.name.as_ref().unwrap_or(&w.title).clone(), Action::Activate(w.id)).subtitle(app).keywords(keywords);
    item.app_id = id;
    item.icon = icon.or(Some("application".into()));
    item
}

/// Either the window list or the launchers can arrive first. Use the
/// launcher's qualified name without changing the window's title or action.
pub fn label_windows(context: &mut [Item], fixed: &[Item]) {
    let names: HashMap<_, _> = fixed.iter().filter_map(|i| i.app_id.as_deref().map(|id| (id, &i.title))).collect();
    for w in context.iter_mut().filter(|i| i.kind == Kind::Window) {
        if let Some(title) = w.app_id.as_deref().and_then(|id| names.get(id)) {
            w.subtitle.clone_from(title);
        }
    }
}

pub fn open_apps<'a>(items: impl Iterator<Item = &'a Item>) -> impl Fn(&Item) -> bool + 'a {
    let open: HashSet<&str> = items.filter(|i| i.kind == Kind::Window).filter_map(|i| i.app_id.as_deref()).collect();
    move |item| item.kind == Kind::Window || (item.kind == Kind::Application && item.app_id.as_deref().is_some_and(|id| open.contains(id)))
}

/// The windows, and app_server's shortcuts with their keys now.
pub fn context() -> (Option<WindowInfo>, Vec<Item>) {
    let mut items = Vec::new();
    let Ok(mut client) = Client::connect() else { return (None, items) };
    let (windows, output) = match client.request(&Request::PaletteContext) {
        Ok(Reply::PaletteContext { windows, output }) => (windows, output),
        // Older servers reject the new request but keep the connection open.
        Err(olo_protocol::ClientError::Server(_)) => match client.request(&Request::ListWindows) {
            Ok(Reply::Windows { windows }) => (windows, None),
            _ => (Vec::new(), None),
        },
        _ => (Vec::new(), None),
    };
    let (profile, deskbar_spot, folded) = match client.request(&Request::GetSettings) {
        Ok(Reply::Settings { settings }) => (settings.keyboard.profile, settings.deskbar.spot(), settings.deskbar.is_folded()),
        _ => Default::default(),
    };
    let front = windows.iter().find(|w| w.focused).cloned();
    for info in shortcuts::SHORTCUTS.iter().filter(|i| i.action != olo_protocol::Shortcut::Palette) {
        let keys = shortcuts::keys_for(info, &profile);
        // (Deskbar's fold said as it stands: Hide Deskbar, Show Deskbar; off
        // everywhere but the top right, saying why.)
        let (title, subtitle, fold_enabled) = match info.action {
            olo_protocol::Shortcut::ToggleDeskbar => deskbar_fold_item(deskbar_spot, folded, info.group),
            _ => (info.title, info.group.to_owned(), true),
        };
        let display = output.as_ref().filter(|_| front.is_none() && info.uses_opening_output()).cloned();
        let mut item = Item::new(Kind::Shortcut, title, Action::Shortcut(info.id.into(), display)).subtitle(subtitle).icon(shortcut_icon(info.group)).keywords(format!(
            "{} {}{}",
            info.id.replace('-', " "),
            info.group,
            match info.action {
                olo_protocol::Shortcut::Hide => " minimize minimise",
                olo_protocol::Shortcut::MakeMain | olo_protocol::Shortcut::SwapMain | olo_protocol::Shortcut::PinMain => " main and stack master tiling",
                olo_protocol::Shortcut::Focus(_) => " tiling direction move focus window vim",
                olo_protocol::Shortcut::Swap(_) => " tiling direction move tile exchange",
                olo_protocol::Shortcut::Resize(_) => " tiling direction grow shrink size edge split",
                olo_protocol::Shortcut::NextLayout | olo_protocol::Shortcut::PreviousLayout => " tiling layout cycle columns rows grid spiral halves main stack",
                olo_protocol::Shortcut::RotateTiles(_) | olo_protocol::Shortcut::FlipTiles(_) => " tiling turn mirror rotate flip arrangement",
                olo_protocol::Shortcut::EvenOutTiles => " tiling balance equalize equal even sizes",
                olo_protocol::Shortcut::ToggleSplit => " tiling split direction vertical horizontal",
                olo_protocol::Shortcut::MoreGap | olo_protocol::Shortcut::LessGap => " tiling gaps space margin",
                olo_protocol::Shortcut::MoreMains | olo_protocol::Shortcut::FewerMains => " tiling main and stack master nmaster count increase decrease",
                olo_protocol::Shortcut::BiggerMain | olo_protocol::Shortcut::SmallerMain => " tiling main and stack master expand shrink grow size mfact",
                olo_protocol::Shortcut::AllWorkspaces => " sticky every workspace pin visible everywhere",
                olo_protocol::Shortcut::FocusInOrder(_) | olo_protocol::Shortcut::SwapInOrder(_) => " tiling next previous stack order cycle",
                olo_protocol::Shortcut::Preselect(_) => " tiling preselect split next window where direction",
                olo_protocol::Shortcut::ColumnWidth => " tiling scrolling niri column width wider narrower preset",
                olo_protocol::Shortcut::RotateWindows(_) => " tiling rotate cycle windows round order",
                olo_protocol::Shortcut::ToScratchpad | olo_protocol::Shortcut::Scratchpad => " scratchpad hidden toggle quake drop down special workspace",
                olo_protocol::Shortcut::ToggleDeskbar => " deskbar fold unfold collapse expand hide show taskbar dock panel bar",
                // (Power's Caffeinated box is this now.)
                olo_protocol::Shortcut::Caffeinate => " caffeinated caffeine amphetamine keep awake no sleep",
                _ => "",
            }
        ));
        item.keys = keys.first().map(|c| c.label(profile.platform));
        // On an older server keep focus commands available as before.
        // Swap Main needs a known target or it could change another display.
        let needs_window = info.acts_on_window() || (info.action == olo_protocol::Shortcut::SwapMain && output.is_none());
        item.enabled = fold_enabled && (front.is_some() || !needs_window);
        items.push(item);
    }
    items.extend(text_items(profile.platform, front.is_some()));
    let entries = desktop_entry::all_cached();
    // The one in front last: switching to it does nothing.
    for w in windows.iter().filter(|w| !w.focused).chain(windows.iter().filter(|w| w.focused)) {
        items.push(window_item(w, &entries));
    }
    items.extend(rex_session_items());
    (front, items)
}

/// Rex's sessions, here and on other hosts, and the panes of those it
/// shows, as `olo-rex` keeps them written in its state folder: chosen,
/// a session is shown in Rex and a pane is gone to.
fn rex_session_items() -> Vec<Item> {
    let path = olo_xdg::state_dir().join("rex/palette-index.json");
    std::fs::read(&path).map(|bytes| rex_items(&bytes)).unwrap_or_default()
}

/// [`rex_session_items`], of the index's bytes.
fn rex_items(bytes: &[u8]) -> Vec<Item> {
    #[derive(serde::Deserialize)]
    struct Entry {
        host_key: String,
        host_label: String,
        session_id: String,
        label: String,
        #[serde(default)]
        cwd: String,
        /// A pane of the session (none: the session itself), with the
        /// session's and its tab's names.
        #[serde(default)]
        block_id: Option<String>,
        #[serde(default)]
        session: String,
        #[serde(default)]
        tab: String,
    }
    let Ok(entries) = serde_json::from_slice::<Vec<Entry>>(bytes) else { return Vec::new() };
    entries
        .into_iter()
        .map(|e| {
            let mut places = vec!["Olo Rex Client".to_owned(), e.host_label.clone()];
            let action = match &e.block_id {
                Some(block) => {
                    places.extend([e.session.clone(), e.tab.clone()].into_iter().filter(|s| !s.is_empty() && *s != e.label));
                    Action::Spawn(vec!["olo-rex".into(), "--focus-block".into(), e.host_key.clone(), e.session_id.clone(), block.clone()])
                }
                None => Action::Spawn(vec!["olo-rex".into(), "--session".into(), e.host_key.clone(), e.session_id.clone()]),
            };
            if !e.cwd.is_empty() {
                places.push(e.cwd.clone());
            }
            let kind = if e.block_id.is_some() { "pane" } else { "session workspace" };
            Item::new(Kind::Command, e.label.clone(), action)
                .subtitle(places.join(" · "))
                .icon("rex")
                .keywords(format!("rex {kind} terminal {} {} {} {} {}", e.host_label, e.host_key, e.session, e.tab, e.cwd))
        })
        .collect()
}

fn shortcut_icon(group: &str) -> &'static str {
    match group {
        shortcuts::WORKSPACES | shortcuts::TO_WORKSPACES => "workspaces",
        shortcuts::SCREENSHOTS => "screenshot",
        shortcuts::DESKTOP => "olo",
        _ => "desktop",
    }
}

/// The commands in the menus of the app in front (as its menu bar has
/// them now).
pub fn menus(front: &WindowInfo) -> Vec<Item> {
    let Some(pid) = front.pid.and_then(|p| u32::try_from(p).ok()) else { return Vec::new() };
    let Some(m) = commands::menus(pid) else { return Vec::new() };
    let app = our_app(&m.app_id).map(|(n, _)| n.to_owned()).unwrap_or_else(|| m.app_id.clone());
    let icon = our_app(&m.app_id).map(|(_, i)| i.to_owned());
    m.entries
        .into_iter()
        .map(|e| {
            let path = e.path.join(" ▸ ");
            let mut item = Item::new(Kind::Command, e.label.trim_end_matches('…').to_owned(), Action::Menu { pid, command: e.command }).subtitle(format!("{app} ▸ {path}")).keywords(format!(
                "{} {}",
                e.path.join(" "),
                app
            ));
            item.keys = e.keys;
            item.icon = icon.clone();
            item.enabled = e.enabled;
            item
        })
        .collect()
}

/// The best files for `words`, by file name.
pub fn find_files<'a>(paths: impl IntoIterator<Item = &'a PathBuf>, words: &[String], home: &Path) -> Vec<Item> {
    if words.iter().map(|w| w.chars().count()).sum::<usize>() < 2 {
        return Vec::new();
    }
    let mut hits: Vec<(i32, &PathBuf)> = paths
        .into_iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?;
            let lower = name.to_lowercase();
            if !words.iter().all(|w| lower.contains(w.as_str())) {
                return None;
            }
            crate::rank::score(words, name, "").map(|s| (s - p.components().count() as i32, p))
        })
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    hits.truncate(30);
    hits.into_iter()
        .map(|(_, p)| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let parent = p.parent().map(|d| match d.strip_prefix(home) {
                Ok(rel) if rel.as_os_str().is_empty() => "~".to_owned(),
                Ok(rel) => format!("~/{}", rel.display()),
                Err(_) => d.display().to_string(),
            });
            let icon = if p.is_dir() { "folder" } else { "document" };
            Item::new(Kind::File, name, Action::Open(p.clone())).subtitle(parent.unwrap_or_default()).icon(icon)
        })
        .collect()
}

/// Passwords' items for `query` (none while it's locked or not running).
pub fn find_passwords(query: &str) -> Vec<Item> {
    if query.trim().chars().count() < 2 {
        return Vec::new();
    }
    match olo_keychain::call(&olo_keychain::Request::Search { query: query.to_owned() }) {
        Ok(olo_keychain::Response::Items { ref items }) => {
            items.iter().map(|f| Item::new(Kind::Password, f.title.clone(), Action::Password { vault: f.vault.clone(), id: f.id.clone() }).subtitle(f.subtitle.clone()).icon("passwords")).collect()
        }
        // Say why there are none, and offer the way in.
        Ok(olo_keychain::Response::Locked) => vec![
            Item::new(Kind::Password, "Unlock Passwords to search its items", Action::Spawn(vec!["olo-passwords".into()]))
                .subtitle("Passwords is locked")
                .icon("passwords")
                .keywords(query.to_lowercase()),
        ],
        _ => Vec::new(),
    }
}

/// Calendar's events as they're kept on this computer, read once and
/// again only when their files change (`stamp`: each file's time and
/// size).
#[derive(Default)]
pub struct Events {
    stamp: Vec<(PathBuf, Option<std::time::SystemTime>, u64)>,
    cals: Vec<olo_calendar::find::Read>,
}

impl Events {
    fn dir() -> PathBuf {
        olo_xdg::cache_dir().join("calendar")
    }

    /// The calendars' files as they are now.
    fn stamp_of(dir: &Path) -> Vec<(PathBuf, Option<std::time::SystemTime>, u64)> {
        let mut out = Vec::new();
        for account in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(account.path()).into_iter().flatten().flatten() {
                if let Ok(m) = file.metadata() {
                    out.push((file.path(), m.modified().ok(), m.len()));
                }
            }
        }
        out.sort();
        out
    }

    /// The calendars, read again if their files changed.
    fn read(&mut self, dir: &Path) -> &[olo_calendar::find::Read] {
        let stamp = Self::stamp_of(dir);
        if stamp != self.stamp {
            self.cals = olo_calendar::store::Kept::load_all(dir).iter().map(olo_calendar::find::Read::of).collect();
            self.stamp = stamp;
        }
        &self.cals
    }

    /// The events for `query` (two letters at least): each once, at its
    /// next occurrence or its last; Return opens Calendar on it.
    pub fn find(&mut self, query: &str) -> Vec<Item> {
        if query.trim().chars().count() < 2 {
            return Vec::new();
        }
        let dir = Self::dir();
        if self.read(&dir).is_empty() {
            return Vec::new();
        }
        // (The calendars the person hides in Calendar aren't looked in.)
        let hidden: Vec<String> = std::fs::read(olo_kit::config_dir().join("calendar.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.pointer("/choices/hidden").and_then(|h| h.as_array().cloned()))
            .map(|list| list.iter().filter_map(|h| h.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let h24 = olo_kit::when::twenty_four_hour();
        let now = jiff::Zoned::now();
        event_items(&self.cals, &|href| hidden.iter().any(|h| h == href), query, &now, h24)
    }
}

/// How many events a query lists.
const EVENTS: usize = 6;

fn calendar_day(d: jiff::civil::Date, today: jiff::civil::Date) -> String {
    match (d - today).get_days() {
        0 => olo_kit::tr!("Today").into(),
        1 => olo_kit::tr!("Tomorrow").into(),
        -1 => olo_kit::tr!("Yesterday").into(),
        _ => olo_kit::widgets::month::Day::new(d.year().into(), d.month() as u8, d.day() as u8).brief(d.year() != today.year()),
    }
}

fn calendar_time(t: jiff::civil::Time, h24: bool) -> String {
    olo_kit::when::compact_time(t.hour() as u32, t.minute() as u32, h24)
}

/// `query`'s events among `cals` as results: its title; when, where and
/// in which calendar under it.
pub fn event_items(cals: &[olo_calendar::find::Read], hidden: &dyn Fn(&str) -> bool, query: &str, now: &jiff::Zoned, h24: bool) -> Vec<Item> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let today = now.date();
    olo_calendar::find::find(cals, hidden, &words, now, EVENTS)
        .into_iter()
        .map(|f| {
            let date = calendar_day(f.start.date(), today);
            let when = if f.all_day {
                date
            } else {
                let time = format!("{} – {}", calendar_time(f.start.time(), h24), calendar_time(f.end.time(), h24));
                olo_kit::when::with_time(&date, &time)
            };
            let said: Vec<&str> = [when.as_str(), f.location.as_str(), f.calendar.as_str()].into_iter().filter(|w| !w.is_empty()).collect();
            // (Found by its notes too: it answers to what was typed.)
            Item::new(Kind::Event, f.title.clone(), Action::Spawn(vec!["olo-calendar".into(), "--show".into(), f.href.clone(), f.start.to_string()]))
                .subtitle(said.join(" · "))
                .icon("calendar")
                .keywords(format!("{} {} {query}", f.location, f.calendar))
        })
        .collect()
}

/// To-Do's to-dos as they're kept on this computer, read once and again
/// only when their files change (`stamp`: each file's time and size).
#[derive(Default)]
pub struct ToDos {
    stamp: Vec<(PathBuf, Option<std::time::SystemTime>, u64)>,
    book: olo_todo::Book,
}

impl ToDos {
    fn stamp_of(root: &Path) -> Vec<(PathBuf, Option<std::time::SystemTime>, u64)> {
        let mut out = Vec::new();
        for list in std::fs::read_dir(root).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(list.path()).into_iter().flatten().flatten() {
                if let Ok(m) = file.metadata()
                    && m.is_file()
                {
                    out.push((file.path(), m.modified().ok(), m.len()));
                }
            }
        }
        out.sort();
        out
    }

    /// The to-dos for `query` (two letters at least), and, for one that
    /// starts "todo ", the to-do it would add.
    pub fn find(&mut self, query: &str) -> Vec<Item> {
        if query.trim().chars().count() < 2 {
            return Vec::new();
        }
        let now = jiff::Zoned::now();
        let h24 = olo_kit::when::twenty_four_hour();
        let mut out: Vec<Item> = new_todo_item(query, &now, h24).into_iter().collect();
        let root = olo_todo::store::root();
        let stamp = Self::stamp_of(&root);
        if stamp != self.stamp {
            self.book = olo_todo::Book::load(&root);
            self.stamp = stamp;
        }
        out.extend(todo_items(&self.book, query, &now, h24));
        out
    }
}

/// How many to-dos a query lists.
const TODOS: usize = 6;

/// When a to-do is due, said short: "Today", "Tomorrow, 3 PM", "Fri, Nov 27".
fn due_said(due: &olo_calendar::event::When, now: &jiff::Zoned, h24: bool) -> String {
    let today = now.date();
    match due {
        olo_calendar::event::When::Date(d) => calendar_day(*d, today),
        other => {
            let at = other.moment(now.time_zone());
            olo_kit::when::with_time(&calendar_day(at.date(), today), &calendar_time(at.time(), h24))
        }
    }
}

/// "todo Call Ann tomorrow at 3pm" (or "to-do …"): a to-do to add, as
/// typed, from anywhere (Things' quick entry; `olo-todo --add`, no
/// window). Its title, and under it its due as its words read.
pub fn new_todo_item(query: &str, now: &jiff::Zoned, h24: bool) -> Option<Item> {
    let typed = query.trim_start();
    let lower = typed.to_lowercase();
    let rest = ["todo ", "to-do ", "to do "].iter().find_map(|p| lower.starts_with(p).then(|| typed[p.len()..].trim()))?;
    if rest.is_empty() {
        return None;
    }
    let locale = ["LC_ALL", "LC_TIME", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty())).unwrap_or_default();
    let region = locale.split(['.', '@']).next().unwrap_or_default().rsplit('_').next().unwrap_or_default().to_ascii_uppercase();
    let read = olo_todo::quick::read(rest, now, matches!(region.as_str(), "US" | "PH" | "FM" | "PW" | "MH"));
    let due = read.due.as_ref().map(|d| olo_kit::tr!("Due {}", due_said(d, now, h24))).unwrap_or_else(|| olo_kit::words::tr("No due date").to_owned());
    Some(
        Item::new(Kind::Command, olo_kit::tr!("Add To-Do: {}", read.title), Action::Spawn(vec!["olo-todo".into(), "--add".into(), rest.to_owned()]))
            .subtitle(due)
            .icon("todo")
            .keywords(query.to_lowercase()),
    )
}

/// `query`'s to-dos in `book` as results: those still to do first (the
/// soonest due first), then the done; its list and its due under each.
pub fn todo_items(book: &olo_todo::Book, query: &str, now: &jiff::Zoned, h24: bool) -> Vec<Item> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let list_name = |id: &str| book.list(id).map(|l| l.name.clone()).unwrap_or_default();
    let mut found: Vec<&olo_todo::Item> = book
        .items
        .iter()
        .filter(|i| {
            let hay = format!("{} {} {}", i.todo.title, i.todo.notes, list_name(&i.list)).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect();
    let due_key = |i: &olo_todo::Item| i.todo.due.as_ref().map_or(i64::MAX, |d| d.moment(now.time_zone()).timestamp().as_second());
    found.sort_by(|a, b| (!a.todo.open()).cmp(&!b.todo.open()).then(due_key(a).cmp(&due_key(b))).then_with(|| a.todo.title.cmp(&b.todo.title)));
    found
        .into_iter()
        .take(TODOS)
        .map(|i| {
            let list = list_name(&i.list);
            let when = match (&i.todo.due, i.todo.open()) {
                (_, false) => olo_kit::words::tr("Done").to_owned(),
                (Some(d), true) => olo_kit::tr!("Due {}", due_said(d, now, h24)),
                (None, true) => String::new(),
            };
            let said: Vec<&str> = [when.as_str(), list.as_str()].into_iter().filter(|w| !w.is_empty()).collect();
            // (Found by its notes too: it answers to what was typed.)
            Item::new(Kind::ToDo, i.todo.title.clone(), Action::Spawn(vec!["olo-todo".into(), "--show".into(), i.todo.uid.clone()]))
                .subtitle(said.join(" · "))
                .icon("todo")
                .keywords(format!("{list} {query}"))
        })
        .collect()
}

/// Text editing's keys (`sheet::text_keys`), each a shortcut done in the
/// window the palette was opened over, and with Shift what selects as it
/// moves: so every key is there to find, and learn (Ben, 2026-11-03:
/// "have every keyboard shortcut available in the command pallette, even
/// stuff like move to next word or move to end of line").
pub fn text_items(platform: olo_protocol::Platform, front: bool) -> Vec<Item> {
    let mut items = Vec::new();
    let mut add = |title: String, chord: shortcuts::Chord| {
        let mut item = Item::new(Kind::Shortcut, title, Action::Keys(chord.physical())).subtitle("Text").icon("text").keywords("text editing cursor caret");
        item.keys = Some(chord.label(platform));
        item.enabled = front;
        items.push(item);
    };
    for (_, keys) in crate::sheet::text_keys(platform) {
        for &(title, keys) in keys.iter() {
            let Ok(chord) = keys.parse::<shortcuts::Chord>() else { continue };
            add(title.to_owned(), chord);
            if let Some(rest) = title.strip_prefix("Move ") {
                add(format!("Select {rest}"), shortcuts::Chord { shift: true, ..chord });
            }
        }
    }
    items
}

/// The items matching `words`, best first (at most 60), with their scores:
/// how well each matches, what kind it is, how lately it was chosen
/// (`boost` of its recents key) and whether it can be done now.
///
/// (The palette's ranking before its model, `model`: kept as what the
/// tests check the matching and the ordering rules by, and the model's
/// hand-written start against.)
#[cfg(test)]
pub fn ranked<'a>(words: &[String], items: impl Iterator<Item = &'a Item>, boost: impl Fn(&str) -> i32) -> Vec<(i32, Item)> {
    let found = ranked_with(words, items, |found| {
        found
            .iter()
            .map(|(item, s)| {
                let boost = item.action.key().map_or(0, |k| boost(&k));
                let disabled = if item.enabled { 0 } else { -20 };
                s + item.kind.weight() + boost + disabled
            })
            .collect()
    });
    found.into_iter().map(|(s, i, _)| (s, i)).collect()
}

/// [`ranked`], each found item's score `rank`'s (given every item found
/// and how well it matched, at once: the palette's model scores them in
/// one pass, `model::Ranker`); each with its place among those `rank`
/// was given.
pub fn ranked_with<'a>(words: &[String], items: impl Iterator<Item = &'a Item>, rank: impl FnOnce(&[(&Item, i32)]) -> Vec<i32>) -> Vec<(i32, Item, usize)> {
    // (Items are cloned only once they're among those shown.)
    let mut found: Vec<(&Item, i32)> = Vec::new();
    for item in items {
        let subtitle = if item.subtitle.chars().any(char::is_uppercase) { item.subtitle.to_lowercase().into() } else { std::borrow::Cow::Borrowed(item.subtitle.as_str()) };
        let own = crate::rank::score_in(words, &item.title, &[&item.keywords, &subtitle]);
        // A window is also found by its app's name, as the app is.
        let own = if item.kind == Kind::Window { own.max(crate::rank::score(words, &item.subtitle, "")) } else { own };
        let Some(s) = own else { continue };
        found.push((item, s));
    }
    let scores = rank(&found);
    let mut scored: Vec<(i32, &Item, usize)> = found.iter().zip(scores).enumerate().map(|(n, ((item, _), s))| (s, *item, n)).collect();
    // An app's open windows come just before the app: switching to one
    // is likelier wanted than another window.
    let apps: HashMap<_, _> = scored.iter().filter(|(_, i, _)| i.kind == Kind::Application).filter_map(|(s, i, _)| i.app_id.as_deref().map(|id| (id, *s))).collect();
    for (s, item, _) in scored.iter_mut().filter(|(_, i, _)| i.kind == Kind::Window) {
        if let Some(a) = item.app_id.as_deref().and_then(|id| apps.get(id)) {
            *s = (*s).max(a + 1);
        }
    }
    best_first(&mut scored);
    scored.truncate(60);
    scored.into_iter().map(|(s, i, n)| (s, i.clone(), n)).collect()
}

/// Best score first; of those that tie, windows first in the order they
/// came (the one in front last), then the rest by title. A key, so a
/// total order: comparing windows as equal to each other but by title to
/// the rest wasn't one, and the sort panicked on it (Ben, 2026-11-03:
/// "if i start by typing "n" it closes the pallette": an "n" ties many
/// commands and windows).
fn best_first(scored: &mut [(i32, &Item, usize)]) {
    scored.sort_by_key(|&(s, i, _)| (std::cmp::Reverse(s), i.kind != Kind::Window, if i.kind == Kind::Window { "" } else { i.title.as_str() }));
}

/// Do `action` (on a worker thread: it may wait on other processes).
/// `front` is the window that was in front when the palette opened.
pub fn perform(action: Action, front: Option<u64>) {
    let _ = std::thread::Builder::new().name("palette-action".into()).spawn(move || {
        let ipc = |req: Request| {
            if let Ok(mut c) = Client::connect() {
                let _ = c.request(&req);
            }
        };
        let result = match action {
            Action::Launch(_, e) => olo_protocol::launch::desktop(&e, olo_protocol::launch::Mode::Normal).map_err(|e| e.to_string()),
            Action::Spawn(argv) => match olo_xdg::find_program(&argv[0]) {
                Some(path) => std::process::Command::new(path)
                    .args(&argv[1..])
                    .spawn()
                    .map(|mut c| {
                        std::thread::spawn(move || c.wait());
                    })
                    .map_err(|e| e.to_string()),
                None => Err(format!("{} isn’t installed", argv[0])),
            },
            Action::Shortcut(id, output) => {
                ipc(Request::RunShortcut { id, window: front, output });
                Ok(())
            }
            Action::Activate(id) => {
                ipc(Request::Activate { id });
                Ok(())
            }
            Action::Keys(keys) => {
                // (Pressed once the palette has let the keyboard go.)
                ipc(Request::PressKeys { keys });
                Ok(())
            }
            Action::Menu { pid, command } => {
                // Its window comes forward as well, as after choosing from
                // its menu.
                if let Some(id) = front {
                    ipc(Request::Activate { id });
                }
                if commands::invoke(pid, &command) { Ok(()) } else { Err(format!("the app didn’t do “{command}”")) }
            }
            Action::Open(path) => olo_protocol::launch::open(&olo_xdg::open::Target::Path(path)).map_err(|e| e.to_string()),
            Action::Reveal(path) => olo_kit::tracker::open(&path).map_err(|e| e.to_string()),
            Action::Password { vault, id } => {
                // Passwords may be quit: start it, then ask.
                if olo_keychain::call(&olo_keychain::Request::Show { vault: vault.clone(), id: id.clone() }).is_err()
                    && let Some(p) = olo_xdg::find_program("olo-passwords")
                {
                    let _ = std::process::Command::new(p).spawn().map(olo_xdg::reap_child);
                    for _ in 0..40 {
                        std::thread::sleep(Duration::from_millis(250));
                        if olo_keychain::call(&olo_keychain::Request::Show { vault: vault.clone(), id: id.clone() }).is_ok() {
                            break;
                        }
                    }
                }
                Ok(())
            }
            // (The palette's own: never sent here.)
            Action::Copy(_) | Action::Fill(_) | Action::Ask(_) => Ok(()),
            Action::Theme(dark) => {
                if let Ok(mut c) = Client::connect()
                    && let Ok(Reply::Settings { mut settings }) = c.request(&Request::GetSettings)
                {
                    settings.appearance.theme = if dark { olo_protocol::ThemePreference::Dark } else { olo_protocol::ThemePreference::Light };
                    let _ = c.request(&Request::SetSettings { settings });
                }
                Ok(())
            }
            Action::Search(text) => olo_protocol::launch::open(&olo_xdg::open::Target::Url(search_url(&text))).map_err(|e| e.to_string()),
        };
        if let Err(e) = result {
            tracing::warn!("palette: {e}");
        }
    });
}

/// A web search for `text` (Google, as Chrome would), percent-encoded.
fn search_url(text: &str) -> String {
    let mut q = String::new();
    for b in text.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => q.push(b as char),
            b' ' => q.push('+'),
            _ => q.push_str(&format!("%{b:02X}")),
        }
    }
    format!("https://www.google.com/search?q={q}")
}

/// A search belongs to one uninterrupted choice of Olo Passwords.
/// Even a switch away and back invalidates results in flight.
#[derive(Clone, Default)]
pub struct PasswordSearch(Arc<std::sync::atomic::AtomicU64>);

impl PasswordSearch {
    // Even means off (including before the first settings reply).
    pub fn current(&self) -> Option<u64> {
        let version = self.0.load(std::sync::atomic::Ordering::Acquire);
        (version % 2 == 1).then_some(version)
    }

    fn select(&self, manager: olo_protocol::PasswordManager) -> bool {
        // Only the settings watcher writes this counter.
        if self.current().is_some() == (manager == olo_protocol::PasswordManager::Olo) {
            return false;
        }
        self.0.fetch_add(1, std::sync::atomic::Ordering::Release);
        true
    }

    fn search(&self, version: u64, query: &str, find: impl FnOnce(&str) -> Vec<Item>) -> Option<Vec<Item>> {
        if self.current() != Some(version) {
            return None;
        }
        let items = find(query);
        (self.current() == Some(version)).then_some(items)
    }
}

/// Work done off the UI thread: one channel per kind, so a slow
/// Passwords never holds up files.
#[derive(Clone)]
pub struct Workers {
    pub files: mpsc::Sender<(u64, Vec<String>)>,
    pub passwords: mpsc::Sender<(u64, u64, String)>,
    pub search: PasswordSearch,
    pub events: mpsc::Sender<(u64, String)>,
}

pub fn workers(proxy: Proxy) -> Workers {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
    let (files, file_rx) = mpsc::channel::<(u64, Vec<String>)>();
    // What wakes the search: a query, or the index changed under the last.
    enum Wake {
        Query(u64, Vec<String>),
        Index,
    }
    let (wake_tx, wake_rx) = mpsc::channel::<Wake>();
    let queries = wake_tx.clone();
    let _ = std::thread::Builder::new().name("palette-queries".into()).spawn(move || {
        while let Ok((n, words)) = file_rx.recv() {
            if queries.send(Wake::Query(n, words)).is_err() {
                return;
            }
        }
    });
    // The index: walked once, then kept as folders change.
    let kept = olo_file_index::keep("palette-index", home.clone(), move || {
        let _ = wake_tx.send(Wake::Index);
    });
    let (to_ui, search_index) = (proxy.clone(), kept.index.clone());
    let _ = std::thread::Builder::new().name("palette-files".into()).spawn(move || {
        let mut last: Option<(u64, Vec<String>)> = None;
        while let Ok(wake) = wake_rx.recv() {
            match wake {
                Wake::Query(n, words) => {
                    // Typing: only the newest matters.
                    let mut q = (n, words);
                    while let Ok(next) = wake_rx.try_recv() {
                        if let Wake::Query(n, w) = next {
                            q = (n, w);
                        }
                    }
                    last = Some(q);
                    // Not followed (too many folders): a fresh walk now and
                    // then, when asked.
                    kept.asked();
                }
                Wake::Index => {}
            }
            if let Some((n, words)) = &last {
                let ix = search_index.read().unwrap_or_else(|e| e.into_inner());
                let found = find_files(&ix.files, words, &home);
                drop(ix);
                to_ui.send(Found::Files(*n, found));
            }
        }
    });
    // Calendar's events: from what's kept on disk, read once.
    let (events, events_rx) = mpsc::channel::<(u64, String)>();
    let events_to_ui = proxy.clone();
    let _ = std::thread::Builder::new().name("palette-events".into()).spawn(move || {
        let mut kept = Events::default();
        // (To-Do's to-dos with them: the person's own days, both.)
        let mut todos = ToDos::default();
        while let Ok(mut q) = events_rx.recv() {
            // Typing fast: wait for a pause, take the newest.
            std::thread::sleep(Duration::from_millis(120));
            while let Ok(newer) = events_rx.try_recv() {
                q = newer;
            }
            let mut found = kept.find(&q.1);
            found.extend(todos.find(&q.1));
            events_to_ui.send(Found::Events(q.0, found));
        }
    });
    let search = PasswordSearch::default();
    let manager = search.clone();
    let changes = proxy.clone();
    olo_kit::settings::watch(move |s| {
        if manager.select(s.security.passwords.manager) {
            changes.send(Found::PasswordManagerChanged);
        }
    });
    let worker = search.clone();
    let (passwords, pass_rx) = mpsc::channel::<(u64, u64, String)>();
    let _ = std::thread::Builder::new().name("palette-passwords".into()).spawn(move || {
        while let Ok(mut q) = pass_rx.recv() {
            // Typing fast: wait for a pause, take the newest.
            std::thread::sleep(Duration::from_millis(120));
            while let Ok(newer) = pass_rx.try_recv() {
                q = newer;
            }
            if let Some(items) = worker.search(q.1, &q.2, find_passwords) {
                proxy.send(Found::Passwords(q.0, q.1, items));
            }
        }
    });
    Workers { files, passwords, events, search }
}

#[cfg(test)]
#[path = "../../../tools/dev/test_language.rs"]
mod test_language;

#[test]
fn localized_palette_shows_the_due_time_before_adding_a_task() {
    test_language::in_language("ja", || {
        let now = jiff::civil::date(2026, 12, 12).at(10, 0, 0, 0).to_zoned(jiff::tz::TimeZone::UTC).unwrap();
        let add = |h24| new_todo_item("todo Call Sam tomorrow at 3pm", &now, h24).unwrap().subtitle;
        assert_eq!(add(false), "期限：明日 午後3時");
        assert_eq!(add(true), "期限：明日 15:00");
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn switching_managers_cancels_queued_and_in_flight_password_searches() {
        use olo_protocol::PasswordManager::{Olo, OnePassword};

        let search = PasswordSearch::default();
        assert_eq!(search.current(), None);
        search.select(Olo);
        let version = search.current().unwrap();
        let reply = search.search(version, "sam", |_| {
            search.select(OnePassword);
            vec![Item::new(Kind::Password, "Sam", Action::Copy("Amber".to_owned()))]
        });
        assert!(reply.is_none());
        assert!(search.search(version, "ana", |_| panic!("queried Olo after switching to 1Password")).is_none());
        search.select(Olo);
        assert!(search.search(version, "ana", |_| panic!("replayed an old query")).is_none());
        let new = search.current().unwrap();
        search.select(Olo);
        let reply = search.search(new, "kim", |q| vec![Item::new(Kind::Password, q, Action::Copy("Blue".to_owned()))]);
        assert_eq!(reply.unwrap()[0].title, "kim");
    }

    /// Rex's index: a session is shown, a pane of it gone to, and each
    /// says where it is (the host, and for a pane its session and tab);
    /// an index written before panes were in it still reads.
    #[test]
    fn rexs_sessions_and_panes() {
        let items = super::rex_items(
            br#"[{"host_key":"local","host_label":"This computer","session_id":"s1","label":"main","cwd":"/work"},
                 {"host_key":"local","host_label":"This computer","session_id":"s1","label":"cargo test","cwd":"/work/olo","block_id":"b7","session":"main","tab":"build"},
                 {"host_key":"h2","host_label":"Build box","session_id":"s9","label":"deploy"}]"#,
        );
        assert_eq!(items.len(), 3);
        assert_eq!((items[0].title.as_str(), items[0].subtitle.as_str()), ("main", "Olo Rex Client · This computer · /work"));
        assert!(matches!(&items[0].action, super::Action::Spawn(a) if a == &["olo-rex", "--session", "local", "s1"]));
        assert_eq!((items[1].title.as_str(), items[1].subtitle.as_str()), ("cargo test", "Olo Rex Client · This computer · main · build · /work/olo"));
        assert!(matches!(&items[1].action, super::Action::Spawn(a) if a == &["olo-rex", "--focus-block", "local", "s1", "b7"]));
        assert!(items[1].keywords.contains("pane") && items[1].keywords.contains("build"));
        assert_eq!(items[2].subtitle, "Olo Rex Client · Build box");
        assert!(super::rex_items(b"not json").is_empty());
    }

    use super::*;

    /// Calendar's events as results: the title; when (today, tomorrow, a
    /// date; the year when it's another), where and which calendar under
    /// it; Return opens Calendar on that occurrence; found by its notes
    /// too, it still answers to what was typed.
    #[test]
    fn events_as_results() {
        let mut kept = olo_calendar::store::Kept { account: "a".into(), href: "https://x/work/".into(), name: "Work".into(), ..Default::default() };
        let events = [
            "DTSTART;TZID=Europe/Amsterdam:20261118T140000\nDTEND;TZID=Europe/Amsterdam:20261118T153000\nSUMMARY:Design review\nLOCATION:Room 2\nDESCRIPTION:The month view",
            "DTSTART;VALUE=DATE:20270301\nDTEND;VALUE=DATE:20270304\nSUMMARY:Review conference",
            "DTSTART;TZID=Europe/Amsterdam:20261119T093000\nDTEND;TZID=Europe/Amsterdam:20261119T100000\nSUMMARY:Standup",
        ];
        for (i, body) in events.iter().enumerate() {
            let ics = format!("BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:w{i}\n{body}\nEND:VEVENT\nEND:VCALENDAR\n");
            kept.items.insert(format!("https://x/work/{i}.ics"), olo_calendar::store::Item { etag: "e".into(), ics });
        }
        let cals = [olo_calendar::find::Read::of(&kept)];
        let now = jiff::civil::date(2026, 11, 18).at(10, 30, 0, 0).to_zoned(jiff::tz::TimeZone::get("Europe/Amsterdam").unwrap()).unwrap();
        let none = |_: &str| false;
        let said = |query: &str, h24: bool| -> Vec<(String, String)> { event_items(&cals, &none, query, &now, h24).into_iter().map(|i| (i.title, i.subtitle)).collect() };
        assert_eq!(said("review", false), [("Design review".to_owned(), "Today, 2 PM – 3:30 PM · Room 2 · Work".to_owned()), ("Review conference".to_owned(), "Mon, Mar 1, 2027 · Work".to_owned())]);
        assert_eq!(said("standup", true), [("Standup".to_owned(), "Tomorrow, 09:30 – 10:00 · Work".to_owned())]);
        let found = event_items(&cals, &none, "month view", &now, false);
        assert_eq!(found[0].action, Action::Spawn(vec!["olo-calendar".into(), "--show".into(), "https://x/work/0.ics".into(), "2026-11-18T14:00:00".into()]));
        assert_eq!((found[0].kind, found[0].icon.as_deref()), (Kind::Event, Some("calendar")));
        // (Ranked by the palette's own matching: what was typed is among its words.)
        assert_eq!(ranked(&crate::rank::words("month view"), found.iter(), |_| 0).len(), 1);
        assert!(event_items(&cals, &|_: &str| true, "review", &now, false).is_empty());
    }

    #[test]
    fn launcher_names_match_the_program_and_keep_the_desktop_action() {
        let entry = |id: &str, name: &str, exec: &str| desktop_entry::DesktopEntry { id: id.into(), name: name.into(), exec: Some(exec.into()), ..Default::default() };
        let items = applications(
            vec![
                entry("demo", "Terminal", "/opt/demo-olo-terminal"),
                entry("system", "Terminal", "\"/opt/Our Apps/olo-terminal\" --new-window"),
                entry("google-chrome", "Google Chrome", "/usr/bin/google-chrome-stable %U"),
            ],
            &["olo-terminal", "olo-chrome"],
        );
        let launches: Vec<_> = items.iter().filter_map(|i| match &i.action {
            Action::Launch(_, entry) => Some((i.title.as_str(), entry.id.as_str())),
            _ => None,
        }).collect();
        assert_eq!(launches, [("Terminal (demo-olo-terminal)", "demo"), ("Google Chrome (google-chrome-stable)", "google-chrome")]);
    }

    #[test]
    fn launcher_names_keep_the_two_open_agendas_apart() {
        use crate::{Scope, model, rank};
        super::test_language::in_language("nl", || {
            let desktop = desktop_entry::DesktopEntry {
                id: "org.gnome.Calendar".into(),
                name: "Agenda".into(),
                exec: Some("gnome-calendar".into()),
                ..Default::default()
            };
            let apps = applications(vec![desktop.clone()], &["olo-calendar"]);
            let window = |id: u64, app: &str| {
                let w = serde_json::from_value(serde_json::json!({
                    "id": id, "app_id": app, "name": "Garden", "title": "Workshop",
                    "workspace": 1, "minimized": false, "focused": false
                })).unwrap();
                let mut item = window_item(&w, std::slice::from_ref(&desktop));
                let fixed = applications(vec![desktop.clone()], &["olo-calendar"]);
                label_windows(std::slice::from_mut(&mut item), &fixed);
                item
            };
            let theirs = window(5, "org.gnome.Calendar");
            let ours = window(7, "olo.calendar");
            let ranker = model::Ranker::load_from(model::baseline());
            let words = rank::words("agenda");
            let now = model::Now::new(0, "agenda", "");
            let first = |scope: Scope, windows: &[Item]| {
                let open = open_apps(windows.iter());
                let found = ranked_with(&words, apps.iter().chain(windows).filter(|i| scope.has(i)), |found| {
                    let rows: Vec<_> = found.iter().map(|(i, s)| ranker.features(i, *s, words.len(), open(i), &now)).collect();
                    ranker.scores(&rows).iter().map(|s| (s * 100.0).round() as i32).collect()
                });
                found[0].1.action.clone()
            };
            let only = std::slice::from_ref(&theirs);
            let pair = [theirs.clone(), ours.clone()];
            assert_eq!(first(Scope::Olo, only), Action::Spawn(vec!["olo-calendar".into()]));
            assert!(matches!(first(Scope::Apps, only), Action::Launch(_, e) if e.id == desktop.id));
            assert_eq!(first(Scope::Olo, std::slice::from_ref(&ours)), Action::Activate(7));
            assert_eq!(first(Scope::Olo, &pair), Action::Activate(7));
            assert!(matches!(first(Scope::Apps, &pair), Action::Launch(_, e) if e.id == desktop.id));
            let open = open_apps(only.iter());
            assert!(!open(&apps[0]));
            assert!(open(apps.iter().find(|i| other_app(i)).unwrap()));
            assert_eq!(theirs.title, "Garden");
            assert_eq!(theirs.subtitle, "Agenda (GNOME)");
            assert_eq!(ranked(&rank::words("workshop"), only.iter(), |_| 0)[0].1.action, Action::Activate(5));
            let key = model::key_of(&ours, "").unwrap();
            assert_ne!(Some(&key), model::key_of(&theirs, "").as_ref());
            olo_kit::words::set("en");
            let english = window(8, "olo.calendar");
            assert_eq!(english.subtitle, "Calendar");
            assert_eq!(model::key_of(&english, ""), Some(key));
            let external = window(9, "org.gnome.Calendar");
            assert_eq!(external.subtitle, "Agenda");
            assert_eq!(model::key_of(&external, ""), model::key_of(&theirs, ""));
        });
    }

    /// In German, Olo's apps are listed by their German names and still
    /// found by their English ones. GNOME's Calendar, also "Kalender" in
    /// German, says where it comes from, and both start their own
    /// programs (issue #74). GNOME's Terminal keeps its name, because
    /// Olo's Terminal isn't installed.
    #[test]
    fn olos_apps_in_olos_language_beside_others_of_the_same_name() {
        super::test_language::in_language("de", || {
            let entry = |id: &str, name: &str, exec: &str| desktop_entry::DesktopEntry { id: id.into(), name: name.into(), exec: Some(exec.into()), ..Default::default() };
            let items = applications(vec![entry("org.gnome.Calendar", "Kalender", "gnome-calendar"), entry("org.gnome.Ptyxis", "Terminal", "ptyxis --new-window")], &["olo-calendar"]);
            let listed: Vec<(&str, &Action)> = items.iter().map(|i| (i.title.as_str(), &i.action)).collect();
            assert_eq!(listed[0], ("Kalender", &Action::Spawn(vec!["olo-calendar".into()])));
            assert_eq!(listed[1], ("Einstellungen", &Action::Spawn(vec!["olo-preferences".into()])));
            assert!(matches!(listed[2], ("Kalender (GNOME)", Action::Launch(cmd, _)) if cmd == "gnome-calendar"), "{listed:?}");
            assert!(matches!(listed[3], ("Terminal", Action::Launch(cmd, _)) if cmd == "ptyxis --new-window"), "{listed:?}");
            let found = ranked(&crate::rank::words("calendar"), items.iter(), |_| 0);
            assert_eq!(found[0].1.title, "Kalender", "{:?}", found.iter().map(|f| &f.1.title).collect::<Vec<_>>());
        });
    }

    /// Ties of windows and other things, every way round: a total order
    /// (the sort panicked on the old one), windows first in their order,
    /// then the rest by title.
    #[test]
    fn ties_sort_without_a_panic_windows_first_in_their_order() {
        let w = |id, title: &str| Item::new(Kind::Window, title, Action::Activate(id));
        let c = |title: &str| Item::new(Kind::Command, title, Action::Shortcut(title.into(), None));
        let mut items = Vec::new();
        for k in 0..12u64 {
            let t = ["b", "z", "m", "a", "q", "n"][k as usize % 6];
            items.push(w(k, t));
            items.push(c(&format!("{t}{k}")));
        }
        for turn in 0..items.len() {
            let mut scored: Vec<(i32, &Item, usize)> = items.iter().cycle().skip(turn).take(items.len()).enumerate().map(|(n, i)| (10, i, n)).collect();
            let windows: Vec<u64> = scored.iter().filter_map(|(_, i, _)| if let Action::Activate(id) = i.action { Some(id) } else { None }).collect();
            best_first(&mut scored);
            let (front, rest) = scored.split_at(windows.len());
            assert!(front.iter().all(|(_, i, _)| i.kind == Kind::Window));
            assert_eq!(front.iter().map(|(_, i, _)| if let Action::Activate(id) = i.action { id } else { 99 }).collect::<Vec<_>>(), windows);
            assert!(rest.windows(2).all(|p| p[0].1.title <= p[1].1.title));
        }
        // A better score still comes first.
        let (a, b) = (c("z"), w(1, "a"));
        let mut scored = vec![(1, &b, 0), (5, &a, 1)];
        best_first(&mut scored);
        assert_eq!(scored[0].1.title, "z");
    }

    /// Text editing's keys are in it, each pressed as the person would,
    /// with Shift the selecting ones.
    #[test]
    fn text_keys_are_shortcuts_pressed_as_keys() {
        let items = text_items(olo_protocol::Platform::Mac, true);
        let find = |t: &str| items.iter().find(|i| i.title == t).unwrap_or_else(|| panic!("{t}: {:?}", items.iter().map(|i| &i.title).collect::<Vec<_>>()));
        let end = find("Move to the end of the line");
        assert_eq!((end.keys.as_deref(), &end.action), (Some("⌘→"), &Action::Keys(vec![125, 106])));
        let select = find("Select to the end of the line");
        assert_eq!(select.action, Action::Keys(vec![125, 42, 106]));
        assert_eq!(find("Move a word on").action, Action::Keys(vec![56, 106]));
        assert_eq!(find("Delete the word before").action, Action::Keys(vec![56, 14]));
        // Found by what they do.
        let words = crate::rank::words("end of line");
        assert_eq!(ranked(&words, items.iter(), |_| 0).first().map(|(_, i)| i.title.as_str()), Some("Move to the end of the line"));
        // With no window to do them in, there but not to choose.
        assert!(text_items(olo_protocol::Platform::Windows, false).iter().all(|i| !i.enabled));
    }

    /// What ranking costs a keystroke, with and without text editing's
    /// keys among 600 things (release: `cargo test --release -p
    /// olo-palette ranking_cost -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn ranking_cost_with_the_model() {
        let others: Vec<Item> = (0..600).map(|i| Item::new(Kind::Command, format!("Command number {i} of the menus"), Action::Shortcut(i.to_string(), None)).subtitle("App ▸ Menu")).collect();
        let text = text_items(olo_protocol::Platform::Mac, true);
        let items: Vec<&Item> = others.iter().chain(&text).collect();
        let r = crate::model::Ranker::load_from(crate::model::baseline());
        for q in ["e", "end", "command 5"] {
            let words = crate::rank::words(q);
            let now = crate::model::Now::new(1_800_000_000, q, "olo.styled-edit");
            let n = 2000;
            let t = std::time::Instant::now();
            for _ in 0..n {
                std::hint::black_box(ranked_with(&words, items.iter().copied(), |found| {
                    let rows: Vec<[f32; crate::model::F]> = found.iter().map(|(item, s)| r.features(item, *s, words.len(), false, &now)).collect();
                    r.scores(&rows).iter().map(|v| (v * 100.0).round() as i32).collect()
                }));
            }
            let model = t.elapsed() / n;
            let t = std::time::Instant::now();
            for _ in 0..n {
                std::hint::black_box(ranked(&words, items.iter().copied(), |_| 0));
            }
            let before = t.elapsed() / n;
            let found = ranked(&words, items.iter().copied(), |_| 0).len();
            eprintln!("ranking {q:?} over {} things ({found} found): {model:?} with the model, {before:?} by hand", items.len());
        }
    }

    /// The model, as written by hand (nothing chosen yet), ranks the cases
    /// these tests check as the palette did before it: the same first.
    #[test]
    fn the_model_untrained_ranks_as_before() {
        let r = crate::model::Ranker::load_from(crate::model::baseline());
        let text = text_items(olo_protocol::Platform::Mac, true);
        let apps = [
            Item::new(Kind::Application, "StyledEdit", Action::Launch("olo-styled-edit".into(), Default::default())).subtitle("Application"),
            Item::new(Kind::Preference, "Keyboard", Action::Shortcut("prefs-keyboard".into(), None)).subtitle("Preferences"),
            Item::new(Kind::Window, "notes.txt", Action::Activate(3)).subtitle("StyledEdit"),
            Item::new(Kind::Command, "Save As…", Action::Menu { pid: 9, command: "Save As…".into() }).subtitle("File"),
        ];
        let items: Vec<&Item> = text.iter().chain(apps.iter()).collect();
        for q in ["end", "styled", "StyledEdit", "save", "key", "word", "line", "sel"] {
            let words = crate::rank::words(q);
            let typed = q.to_lowercase();
            let now = crate::model::Now::new(1_800_000_000, &typed, "olo.styled-edit");
            let by_model = ranked_with(&words, items.iter().copied(), |found| {
                let rows: Vec<[f32; crate::model::F]> = found.iter().map(|(item, s)| r.features(item, *s, words.len(), item.kind == Kind::Window, &now)).collect();
                r.scores(&rows).iter().map(|v| (v * 100.0).round() as i32).collect()
            });
            let by_hand = ranked(&words, items.iter().copied(), |_| 0);
            let first = |v: &[(i32, Item)]| v.first().map(|(_, i)| i.title.clone());
            let model_first = by_model.first().map(|(_, i, _)| i.title.clone());
            assert_eq!(model_first, first(&by_hand), "{q:?}");
        }
    }

    #[test]
    #[ignore]
    fn ranking_cost() {
        let others: Vec<Item> = (0..600).map(|i| Item::new(Kind::Command, format!("Command number {i} of the menus"), Action::Shortcut(i.to_string(), None)).subtitle("App ▸ Menu")).collect();
        let text = text_items(olo_protocol::Platform::Mac, true);
        let words = crate::rank::words("end");
        let time = |items: &[&Item]| {
            let n = 2000;
            let t = std::time::Instant::now();
            for _ in 0..n {
                std::hint::black_box(ranked(&words, items.iter().copied(), |_| 0));
            }
            t.elapsed() / n
        };
        let without: Vec<&Item> = others.iter().collect();
        let with: Vec<&Item> = others.iter().chain(&text).collect();
        eprintln!("ranking \"end\": {:?} for 600 things, {:?} with {} text keys too", time(&without), time(&with), text.len());
    }

    #[test]
    fn open_windows_before_their_app() {
        let app = Item::new(Kind::Application, "StyledEdit", Action::Spawn(vec!["olo-styled-edit".into()])).keywords("styled-edit");
        let app_id = app.app_id.clone();
        let w = |id, title: &str| {
            let mut w = Item::new(Kind::Window, title, Action::Activate(id)).subtitle("StyledEdit").keywords("window switch styledit");
            w.app_id = app_id.clone();
            w
        };
        let other = Item::new(Kind::Window, "styledit notes", Action::Activate(9)).subtitle("Terminal");
        let items = [app, w(2, "zeta.txt"), w(1, "alpha.txt"), other];
        let titles: Vec<String> = ranked(&crate::rank::words("styled"), items.iter(), |_| 0).into_iter().map(|(_, i)| i.title).collect();
        assert_eq!(titles[..3], ["zeta.txt", "alpha.txt", "StyledEdit"]);
        let titles: Vec<String> = ranked(&crate::rank::words("StyledEdit"), items.iter(), |_| 0).into_iter().map(|(_, i)| i.title).collect();
        assert_eq!(titles[..3], ["zeta.txt", "alpha.txt", "StyledEdit"]);
    }

    #[test]
    fn settings_by_their_names_and_other_names() {
        for (panel, name, _) in KNOWN_AS {
            assert!(olo_xdg::settings::PREFERENCE_SETTINGS.iter().any(|s| s.panel == *panel && (s.name == *name || s.group == *name)), "no setting or box called {name:?} in {panel}");
        }
        let items: Vec<Item> = fixed().into_iter().filter(|i| i.kind == Kind::Preference).collect();
        let first = |q: &str| ranked(&crate::rank::words(q), items.iter(), |_| 0).first().map(|(_, i)| (i.title.clone(), i.subtitle.clone()));
        for corner in ["Top left corner", "Top right corner", "Bottom left corner", "Bottom right corner"] {
            assert_eq!(first(&format!("{corner} app overview")), Some((corner.into(), "Preferences ▸ Hot Corners".into())));
        }
        for query in ["dnd", "do not disturb"] {
            assert_eq!(first(query), Some(("Silence banners and sounds".into(), "Preferences ▸ Notifications ▸ Alerts".into())));
        }
        for (query, name) in [("window placement cascade", "Cascaded from the top left"), ("window placement middle", "In the middle of the screen")] {
            assert_eq!(first(query), Some((name.into(), "Preferences ▸ Windows ▸ Placement & Dragging".into())));
        }
        assert_eq!(first("pinch"), Some(("Pinch to zoom".into(), "Preferences ▸ Touchpad & Mouse ▸ Gestures ▸ Scrolling".into())));
        assert_eq!(first("night shift").map(|t| t.1), Some("Preferences ▸ Appearance ▸ Night Mode".into()));
        assert_eq!(first("palm rejection").map(|t| t.1.starts_with("Preferences ▸ Touchpad & Mouse ▸ Touch")), Some(true));
        assert!(items.iter().any(|i| i.title == "Syncing with 1Password: Automatically"));
    }

    #[test]
    fn go_to_a_path_written_whole_that_is_there() {
        let tmp = std::env::temp_dir();
        let shown = tmp.to_string_lossy().into_owned();
        let item = go_to(&format!("'{shown}'\n"), true).expect("a folder that's there");
        assert_eq!((item.title.as_str(), item.icon.as_deref(), &item.action), (format!("Go to {shown}").as_str(), Some("folder"), &Action::Reveal(tmp.clone())));
        assert_eq!(go_to(&format!("file://{shown}"), false).map(|i| i.action), Some(Action::Reveal(tmp.clone())));
        assert!(go_to("/no/such/place/here", true).is_none());
        assert!(go_to("hello", true).is_none() && go_to("/etc\n/usr", true).is_none());
        assert_eq!(Action::Reveal(tmp).key(), None);
    }

    #[test]
    fn search_urls() {
        assert_eq!(search_url(" rust & café "), "https://www.google.com/search?q=rust+%26+caf%C3%A9");
    }

    #[test]
    fn files_by_name() {
        let home = Path::new("/home/x");
        let paths: Vec<PathBuf> = ["/home/x/notes.txt", "/home/x/src/tabula/apps/palette", "/home/x/Pictures/beos-desktop.png"].iter().map(PathBuf::from).collect();
        let found = find_files(&paths, &crate::rank::words("beos"), home);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].subtitle, "~/Pictures");
        assert!(find_files(&paths, &crate::rank::words("p"), home).is_empty());
        assert_eq!(find_files(&paths, &crate::rank::words("palette"), home)[0].title, "palette");
    }

    fn titles(found: &[(i32, Item)]) -> Vec<&str> {
        found.iter().map(|(_, i)| i.title.as_str()).collect()
    }

    fn shortcut(id: &str, title: &str, group: &str, enabled: bool) -> Item {
        let mut i = Item::new(Kind::Shortcut, title, Action::Shortcut(id.into(), None)).subtitle(group).keywords(format!("{} {group}", id.replace('-', " ")));
        i.enabled = enabled;
        i
    }

    fn file(path: &str) -> Item {
        let p = PathBuf::from(path);
        Item::new(Kind::File, p.file_name().unwrap().to_string_lossy(), Action::Open(p.clone())).subtitle("~/src")
    }

    #[test]
    fn shortcuts_before_files() {
        // Typing "tile" lists every tiling shortcut ahead of files named
        // tile…, even with no window in front to tile (disabled).
        let items = [
            file("/home/x/src/tile.h"),
            file("/home/x/src/tile_cache"),
            shortcut("tile-left", "Left half", "Windows", false),
            shortcut("tile-right", "Right half", "Windows", false),
            shortcut("tile-all", "Tile all windows on the display", "Arranging", true),
            shortcut("lock", "Lock the screen", "Desktop", true),
        ];
        let found = ranked(&crate::rank::words("tile"), items.iter(), |_| 0);
        assert_eq!(titles(&found), ["Tile all windows on the display", "Left half", "Right half", "tile.h", "tile_cache"]);
    }

    #[test]
    fn apps_before_commands_before_files() {
        let items = [
            file("/home/x/terminal.txt"),
            Item::new(Kind::Command, "Terminal Preferences…", Action::Copy(String::new())),
            Item::new(Kind::Application, "Terminal", Action::Spawn(vec!["olo-terminal".into()])),
        ];
        let found = ranked(&crate::rank::words("term"), items.iter(), |_| 0);
        assert_eq!(titles(&found), ["Terminal", "Terminal Preferences…", "terminal.txt"]);
    }

    #[test]
    fn recently_chosen_comes_first() {
        let items = [shortcut("tile-left", "Left half", "Windows", true), shortcut("tile-right", "Right half", "Windows", true)];
        let found = ranked(&crate::rank::words("half"), items.iter(), |k| if k == "shortcut:tile-right" { 40 } else { 0 });
        assert_eq!(titles(&found), ["Right half", "Left half"]);
    }

    #[test]
    fn nothing_unmatched() {
        let items = [shortcut("lock", "Lock the screen", "Desktop", true), file("/home/x/src/notes.txt")];
        assert!(ranked(&crate::rank::words("zzzz"), items.iter(), |_| 0).is_empty());
    }

    #[test]
    fn recents_keys() {
        assert_eq!(Action::Shortcut("tile-left".into(), None).key().as_deref(), Some("shortcut:tile-left"));
        assert!(Action::Activate(3).key().is_none());
    }

    #[test]
    fn deskbar_fold_entry_enabled_only_at_top_right() {
        use olo_protocol::deskbar::Spot;
        assert_eq!(deskbar_fold_item(Spot::TopRight, false, "Desktop"), ("Hide Deskbar", "Desktop".to_owned(), true));
        assert_eq!(deskbar_fold_item(Spot::TopRight, true, "Desktop"), ("Show Deskbar", "Desktop".to_owned(), true));
        for spot in [Spot::TopLeft, Spot::BottomRight, Spot::BottomLeft, Spot::Top, Spot::Bottom] {
            let (title, sub, enabled) = deskbar_fold_item(spot, false, "Desktop");
            assert_eq!(title, "Hide Deskbar");
            assert_eq!(sub, "Deskbar folds only at the top right, where it covers no window.");
            assert!(!enabled, "palette fold must be disabled for {spot:?}");
        }
    }
}
