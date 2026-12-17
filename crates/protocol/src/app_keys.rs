//! Olo apps' own keyboard shortcuts, their menus' (Copy, Close, Move to
//! Trash, New Tab, …): which command each presses, and its keys on each
//! platform a keyboard profile follows, as [`crate::shortcuts::SHORTCUTS`]
//! has app_server's. Changes are kept in the profile's `shortcuts` beside
//! app_server's, by id. The kit gives a menu item the keys its command has
//! here (`olo_kit::menu::resolve`), so an app's menus, Preferences, the
//! shortcuts sheet and agents all agree.
//!
//! Keys are written as app_server's are, physically: on a Mac "Cmd+C" (⌘,
//! the Super key), on Windows "Ctrl+C", on BeOS "Alt+C" (its command
//! key). Every app sees its command key as Ctrl, so most only change the
//! key's name; some are the platform's own (Windows' Redo is Ctrl+Y, Find
//! Again F3, Move to Trash Delete, Get Info Alt+Enter, Open Parent
//! Alt+↑). A terminal's command key arrives with Shift, so on Windows
//! Terminal's keys are Ctrl+Shift ones.

/// One app command's keys.
pub struct AppKey {
    /// Its name in a profile's `shortcuts`: "app.copy" for every app's,
    /// "tracker.trash" for one app's.
    pub id: &'static str,
    /// The app it is for (its app id); None for every app with the command.
    pub app: Option<&'static str>,
    /// The menu command it presses.
    pub command: &'static str,
    pub title: &'static str,
    /// Mac, Windows, BeOS.
    pub keys: [&'static [&'static str]; 3],
}

const fn k(
    id: &'static str,
    app: Option<&'static str>,
    command: &'static str,
    title: &'static str,
    mac: &'static [&'static str],
    windows: &'static [&'static str],
    beos: &'static [&'static str],
) -> AppKey {
    AppKey { id, app, command, title, keys: [mac, windows, beos] }
}

const TRACKER: Option<&str> = Some("olo.tracker");
const TERMINAL: Option<&str> = Some("olo.terminal");
const REX: Option<&str> = Some("olo.rex");

/// Olo's own apps whose windows are terminals to the keyboard, whatever
/// the settings' list of other terminals says (`keyboard.terminal_apps`:
/// the programs a person adds): the command key's chords reach them with
/// Shift, as they reach any terminal, their menu bars take them so
/// (the kit's `MenuBar::raw`), and ⌘⌫, ⌘↑ and ⌘↓ are a shell's. Their
/// keys are built on it: Rex was left out of the list, every command
/// key's chord reached its pane as a Control one, and ⌘D was the end of
/// the shell, not a split (2026-11-21). Olo Agent Armada, whose agents'
/// terminals are its window's heart, is one (Ben, 2026-12-05: its ⌘C and
/// ⌘V reached the terminal as the program's Ctrl+C and Ctrl+V).
///
/// **A terminal's window can't tell ⌘X from ⇧⌘X**: the Shift the command
/// key brings and the person's own are one to it, and of two items with
/// those keys the first that is on answers to both. Terminal has such
/// pairs (Undo and Redo, Find Again and Find Previous: ⇧⌘Z undoes while
/// only Undo is on); Rex's keys have none (the test below). Telling
/// them apart is the keyboard path's to do, for both: docs/TODO.md,
/// "The command key's Shift in a terminal".
pub const OLO_TERMINALS: &[&str] = &["olo.terminal", "olo.rex", "olo.armada"];
const STYLED_EDIT: Option<&str> = Some("olo.styled-edit");
const VIEWER: Option<&str> = Some("olo.viewer");
const PASSWORDS: Option<&str> = Some("olo.passwords");
const LOGS: Option<&str> = Some("olo.logs");
const ACTIVITY: Option<&str> = Some("olo.activity");
const DISK_USAGE: Option<&str> = Some("olo.disk-usage");
const NOTIFICATIONS: Option<&str> = Some("olo.notifications");
const PALETTE: Option<&str> = Some("olo.palette");
const TELEGRAM: Option<&str> = Some("olo.telegram");
const DOCTOR: Option<&str> = Some("olo.doctor");
const SPEEDTEST: Option<&str> = Some("olo.speedtest");
const TODO: Option<&str> = Some("olo.todo");
const PHONE: Option<&str> = Some("olo.phone");
const CALENDAR: Option<&str> = Some("olo.calendar");
const WEATHER: Option<&str> = Some("olo.weather");
const DISKBACKUP: Option<&str> = Some("olo.diskbackup");
const UPDATES: Option<&str> = Some("olo.updates");
const CAMERA: Option<&str> = Some("olo.camera");
const BROWSER: Option<&str> = Some("olo.browser");
/// Chrome's keys (its own, not Olo's: what Chrome takes on Linux is
/// [`CHROME_NATIVE`]), kept in a profile under its app id, and used for
/// every Chromium browser ([`CHROMIUM_APPS`]).
const CHROME: Option<&str> = Some("google-chrome");

/// The apps with keys of their own, as Preferences names them.
pub const APPS: &[(&str, &str)] = &[
    ("olo.tracker", "Tracker"),
    ("olo.terminal", "Terminal"),
    ("olo.rex", "Olo Rex Client"),
    ("olo.styled-edit", "StyledEdit"),
    ("olo.viewer", "Viewer"),
    ("olo.passwords", "Passwords"),
    ("olo.logs", "Logs"),
    ("olo.activity", "Activity Monitor"),
    ("olo.disk-usage", "Disk Usage"),
    ("olo.drive-setup", "Drive Setup"),
    ("olo.pool", "Token Pool"),
    ("olo.armada", "Olo Agent Armada"),
    ("olo.screen", "Agent Screens"),
    ("olo.notifications", "Notifications"),
    ("olo.palette", "Command Palette"),
    ("olo.telegram", "Telegram"),
    ("olo.doctor", "Olo Doctor"),
    ("olo.speedtest", "Speed Test"),
    ("olo.todo", "To-Do"),
    ("olo.phone", "Phone"),
    ("olo.calendar", "Calendar"),
    ("olo.camera", "Camera"),
    ("olo.browser", "Browser"),
    ("olo.weather", "Weather"),
    ("olo.diskbackup", "DiskBackup"),
    ("olo.updates", "OS Updates"),
    // (Slack is Chrome too, olo-slack: these are its keys as well.)
    ("google-chrome", "Chrome and Slack"),
];

/// The browsers that are Chrome underneath (their app ids): Chrome's keys
/// ([`CHROME_NATIVE`]) are theirs.
pub const CHROMIUM_APPS: &[&str] = &["google-chrome", "google-chrome-beta", "google-chrome-unstable", "chromium", "chromium-browser", "brave-browser", "microsoft-edge"];

/// What Chrome itself takes on Linux for each of its commands here: the
/// keys a profile gives one are sent as these (app_server's keymap), so a
/// Mac's ⌘Y opens History (Ctrl+H) and ⌥⌘I the developer tools. Written
/// as clients see them: Ctrl, Alt, Shift.
pub const CHROME_NATIVE: &[(&str, &str)] = &[
    ("chrome.new-tab", "Ctrl+T"),
    ("chrome.new-window", "Ctrl+N"),
    ("chrome.incognito", "Ctrl+Shift+N"),
    ("chrome.reopen-tab", "Ctrl+Shift+T"),
    ("chrome.close-tab", "Ctrl+W"),
    ("chrome.close-window", "Ctrl+Shift+W"),
    ("chrome.quit", "Ctrl+Shift+Q"),
    ("chrome.location", "Ctrl+L"),
    ("chrome.reload", "Ctrl+R"),
    ("chrome.hard-reload", "Ctrl+Shift+R"),
    ("chrome.back", "Alt+Left"),
    ("chrome.forward", "Alt+Right"),
    ("chrome.home", "Alt+Home"),
    ("chrome.find-next", "Ctrl+G"),
    ("chrome.find-previous", "Ctrl+Shift+G"),
    ("chrome.zoom-in", "Ctrl+Equal"),
    ("chrome.zoom-out", "Ctrl+Minus"),
    ("chrome.actual-size", "Ctrl+0"),
    ("chrome.bookmark", "Ctrl+D"),
    ("chrome.bookmarks-bar", "Ctrl+Shift+B"),
    ("chrome.bookmark-manager", "Ctrl+Shift+O"),
    ("chrome.history", "Ctrl+H"),
    ("chrome.downloads", "Ctrl+J"),
    ("chrome.clear-data", "Ctrl+Shift+Delete"),
    ("chrome.devtools", "Ctrl+Shift+I"),
    ("chrome.console", "Ctrl+Shift+J"),
    ("chrome.view-source", "Ctrl+U"),
    ("chrome.full-screen", "F11"),
];

/// The name of the group of every app's commands.
pub const EVERY_APP: &str = "Every Application";

/// Every app command with keys, every app's first.
pub const APP_KEYS: &[AppKey] = &[
    k("app.new", None, "new", "New", &["Cmd+N"], &["Ctrl+N"], &["Alt+N"]),
    k("app.open", None, "open", "Open", &["Cmd+O"], &["Ctrl+O"], &["Alt+O"]),
    k("app.save", None, "save", "Save", &["Cmd+S"], &["Ctrl+S"], &["Alt+S"]),
    k("app.save-as", None, "save-as", "Save As", &["Shift+Cmd+S"], &["Ctrl+Shift+S"], &["Alt+Shift+S"]),
    k("app.close", None, "close", "Close the window", &["Cmd+W"], &["Ctrl+W"], &["Alt+W"]),
    k("app.quit", None, "quit", "Quit", &["Cmd+Q"], &["Ctrl+Q"], &["Alt+Q"]),
    k("app.undo", None, "undo", "Undo", &["Cmd+Z"], &["Ctrl+Z"], &["Alt+Z"]),
    k("app.redo", None, "redo", "Redo", &["Shift+Cmd+Z"], &["Ctrl+Y"], &["Alt+Shift+Z"]),
    k("app.cut", None, "cut", "Cut", &["Cmd+X"], &["Ctrl+X"], &["Alt+X"]),
    k("app.copy", None, "copy", "Copy", &["Cmd+C"], &["Ctrl+C"], &["Alt+C"]),
    k("app.paste", None, "paste", "Paste", &["Cmd+V"], &["Ctrl+V"], &["Alt+V"]),
    k("app.select-all", None, "select-all", "Select All", &["Cmd+A"], &["Ctrl+A"], &["Alt+A"]),
    k("app.find", None, "find", "Find", &["Cmd+F"], &["Ctrl+F"], &["Alt+F"]),
    k("app.find-again", None, "find-again", "Find Again", &["Cmd+G"], &["F3"], &["Alt+G"]),
    k("app.find-previous", None, "find-previous", "Find Previous", &["Shift+Cmd+G"], &["Shift+F3"], &["Alt+Shift+G"]),
    k("app.find-selection", None, "find-selection", "Find the selection", &["Cmd+E"], &["Ctrl+F3"], &["Alt+H"]),
    k("app.new-tab", None, "new-tab", "New Tab", &["Cmd+T"], &["Ctrl+T"], &["Alt+T"]),
    k("app.bigger", None, "bigger", "Bigger text", &["Cmd+Equal"], &["Ctrl+Equal"], &["Alt+Equal"]),
    k("app.smaller", None, "smaller", "Smaller text", &["Cmd+Minus"], &["Ctrl+Minus"], &["Alt+Minus"]),
    k("app.default-size", None, "default-size", "Text at its own size", &["Cmd+0"], &["Ctrl+0"], &["Alt+0"]),
    // A side pane put away or brought back (`olo_kit::widgets::SidePane`):
    // View ▸ Hide Sidebar, ⌥⌘S as Finder's was (⌃⌘S is ⌘S to a kit app:
    // its keys have no Control of their own).
    k("app.sidebar", None, "sidebar", "Hide or show the sidebar", &["Alt+Cmd+S"], &["Ctrl+Alt+S"], &["Alt+Cmd+S"]),
    // What several apps do under one name (kache, Calendar, Weather;
    // Token Pool's is its own, "Read Quota Now"; StyledEdit's Print).
    k("app.refresh", None, "refresh", "Refresh", &["Cmd+R"], &["F5"], &["Alt+R"]),
    k("app.print", None, "print", "Print", &["Cmd+P"], &["Ctrl+P"], &["Alt+P"]),
    // The app's settings in Preferences: its first menu's first settings
    // item (the kit's `Menu::app_items`), ⌘, as on a Mac ("It's the key
    // people try first": Opus 5.5's look at the first menu, 2026-11-27).
    k("app.settings", None, "app-settings", "The app's settings", &["Cmd+Comma"], &["Ctrl+Comma"], &["Alt+Comma"]),
    // Go ▸ Back and Forward, wherever an app shows one place after another
    // (`olo_kit::history`): the platform's (a browser's and Finder's ⌘[ and
    // ⌘], Explorer's Alt+← and Alt+→), as Tracker's and Logs' have been.
    k("app.back", None, "back", "Back", &["Cmd+BracketLeft"], &["Alt+Left"], &["Alt+BracketLeft"]),
    k("app.forward", None, "forward", "Forward", &["Cmd+BracketRight"], &["Alt+Right"], &["Alt+BracketRight"]),
    // Tracker: Finder's on a Mac, Explorer's on Windows, Tracker's on BeOS.
    // (A new window: ⌘N as Finder's, Ctrl+N as Explorer's; BeOS's Tracker
    // had none, Alt+N its New Folder.)
    k("tracker.new", TRACKER, "new", "New Window", &["Cmd+N"], &["Ctrl+N"], &[]),
    k("tracker.new-folder", TRACKER, "new-folder", "New Folder", &["Shift+Cmd+N"], &["Ctrl+Shift+N"], &["Alt+N"]),
    k("tracker.parent", TRACKER, "parent", "Open Parent", &["Cmd+Up"], &["Alt+Up"], &["Alt+Up"]),
    // In the window, as Logs' Back (and Finder's and Explorer's).
    k("tracker.back", TRACKER, "back", "Back", &["Cmd+BracketLeft"], &["Alt+Left"], &["Alt+BracketLeft"]),
    k("tracker.forward", TRACKER, "forward", "Forward", &["Cmd+BracketRight"], &["Alt+Right"], &["Alt+BracketRight"]),
    k("tracker.go-to", TRACKER, "go-to", "Go to File or Folder", &["Shift+Cmd+G"], &["Ctrl+Shift+G"], &["Alt+Shift+G"]),
    k("tracker.info", TRACKER, "info", "Get Info", &["Cmd+I"], &["Alt+Return"], &["Alt+I"]),
    k("tracker.quick-look", TRACKER, "quick-look", "Quick Look", &["Cmd+Y"], &["Ctrl+Space"], &["Alt+Y"]),
    k("tracker.rename", TRACKER, "rename", "Edit Name", &["Cmd+E"], &["F2"], &["Alt+E"]),
    k("tracker.duplicate", TRACKER, "duplicate", "Duplicate", &["Cmd+D"], &[], &["Alt+D"]),
    k("tracker.trash", TRACKER, "trash", "Move to Trash", &["Cmd+Backspace"], &["Delete"], &["Alt+T"]),
    k("tracker.invert", TRACKER, "invert", "Invert Selection", &["Shift+Cmd+I"], &[], &["Alt+Shift+S"]),
    k("tracker.view-icons", TRACKER, "view-icons", "Icon View", &["Cmd+1"], &["Ctrl+Shift+1"], &["Alt+1"]),
    k("tracker.view-mini", TRACKER, "view-mini", "Mini Icon View", &["Cmd+2"], &["Ctrl+Shift+2"], &["Alt+2"]),
    k("tracker.view-list", TRACKER, "view-list", "List View", &["Cmd+3"], &["Ctrl+Shift+3"], &["Alt+3"]),
    k("tracker.view-columns", TRACKER, "view-columns", "Column View", &["Cmd+4"], &["Ctrl+Shift+4"], &["Alt+4"]),
    k("tracker.reload", TRACKER, "reload", "Refresh", &["Cmd+R"], &["F5"], &["Alt+R"]),
    // Terminal: the command key reaches it with Shift (the shell keeps
    // Ctrl), so on Windows its keys are Ctrl+Shift ones, as in Windows
    // Terminal.
    k("terminal.new", TERMINAL, "new", "New Terminal", &["Cmd+N"], &["Ctrl+Shift+N"], &["Alt+N"]),
    k("terminal.new-tab", TERMINAL, "new-tab", "New Tab", &["Cmd+T"], &["Ctrl+Shift+T"], &["Alt+T"]),
    k("terminal.close", TERMINAL, "close", "Close Tab", &["Cmd+W"], &["Ctrl+Shift+W"], &["Alt+W"]),
    k("terminal.quit", TERMINAL, "quit", "Quit", &["Cmd+Q"], &["Ctrl+Shift+Q"], &["Alt+Q"]),
    k("terminal.undo", TERMINAL, "undo", "Undo", &["Cmd+Z"], &["Ctrl+Shift+Z"], &["Alt+Z"]),
    k("terminal.redo", TERMINAL, "redo", "Redo", &["Shift+Cmd+Z"], &["Ctrl+Shift+Y"], &["Alt+Shift+Z"]),
    k("terminal.copy", TERMINAL, "copy", "Copy", &["Cmd+C"], &["Ctrl+Shift+C"], &["Alt+C"]),
    k("terminal.paste", TERMINAL, "paste", "Paste", &["Cmd+V"], &["Ctrl+Shift+V"], &["Alt+V"]),
    k("terminal.select-all", TERMINAL, "select-all", "Select All", &["Cmd+A"], &["Ctrl+Shift+A"], &["Alt+A"]),
    k("terminal.find", TERMINAL, "find", "Find", &["Cmd+F"], &["Ctrl+Shift+F"], &["Alt+F"]),
    k("terminal.find-again", TERMINAL, "find-again", "Find Again", &["Cmd+G"], &["Ctrl+Shift+G"], &["Alt+G"]),
    k("terminal.find-previous", TERMINAL, "find-previous", "Find Previous", &["Shift+Cmd+G"], &["Shift+F3"], &["Alt+Shift+G"]),
    k("terminal.find-selection", TERMINAL, "find-selection", "Find the selection", &["Cmd+E"], &["Ctrl+Shift+E"], &["Alt+E"]),
    k("terminal.clear", TERMINAL, "clear", "Clear Scrollback", &["Cmd+K"], &["Ctrl+Shift+K"], &["Alt+K"]),
    k("terminal.tile-tabs", TERMINAL, "tile-tabs", "Show All Tabs", &["Cmd+D"], &["Ctrl+Shift+D"], &["Alt+D"]),
    k("terminal.bigger", TERMINAL, "bigger", "Bigger text", &["Cmd+Equal"], &["Ctrl+Shift+Equal"], &["Alt+Equal"]),
    k("terminal.smaller", TERMINAL, "smaller", "Smaller text", &["Cmd+Minus"], &["Ctrl+Shift+Minus"], &["Alt+Minus"]),
    k("terminal.default-size", TERMINAL, "default-size", "Text at its own size", &["Cmd+0"], &["Ctrl+Shift+0"], &["Alt+0"]),
    k("terminal.prev-tab", TERMINAL, "prev-tab", "Previous Tab", &["Shift+Cmd+BracketLeft"], &["Ctrl+Shift+BracketLeft"], &["Alt+BracketLeft"]),
    k("terminal.next-tab", TERMINAL, "next-tab", "Next Tab", &["Shift+Cmd+BracketRight"], &["Ctrl+Shift+BracketRight"], &["Alt+BracketRight"]),
    k("terminal.tab-1", TERMINAL, "tab:0", "Tab 1", &["Cmd+1"], &["Ctrl+Shift+1"], &["Alt+1"]),
    k("terminal.tab-2", TERMINAL, "tab:1", "Tab 2", &["Cmd+2"], &["Ctrl+Shift+2"], &["Alt+2"]),
    k("terminal.tab-3", TERMINAL, "tab:2", "Tab 3", &["Cmd+3"], &["Ctrl+Shift+3"], &["Alt+3"]),
    k("terminal.tab-4", TERMINAL, "tab:3", "Tab 4", &["Cmd+4"], &["Ctrl+Shift+4"], &["Alt+4"]),
    k("terminal.tab-5", TERMINAL, "tab:4", "Tab 5", &["Cmd+5"], &["Ctrl+Shift+5"], &["Alt+5"]),
    k("terminal.tab-6", TERMINAL, "tab:5", "Tab 6", &["Cmd+6"], &["Ctrl+Shift+6"], &["Alt+6"]),
    k("terminal.tab-7", TERMINAL, "tab:6", "Tab 7", &["Cmd+7"], &["Ctrl+Shift+7"], &["Alt+7"]),
    k("terminal.tab-8", TERMINAL, "tab:7", "Tab 8", &["Cmd+8"], &["Ctrl+Shift+8"], &["Alt+8"]),
    k("terminal.tab-9", TERMINAL, "tab:8", "Tab 9", &["Cmd+9"], &["Ctrl+Shift+9"], &["Alt+9"]),
    // Rex: Terminal's keys for what Terminal has too (a tab, the
    // clipboard, Find, the text's size, the tabs by number), a terminal
    // of panes' for the rest (⌘W closes the pane the keyboard is in, the
    // tab with its last; ⌘D splits). Its windows are terminal-style
    // ([`OLO_TERMINALS`]): on Windows these are Ctrl+Shift ones; and
    // with a Mac's or BeOS's keys no two of them differ by Shift alone,
    // which a terminal's window can't tell: Split Down, Copy Mode and
    // Find Previous are the Option key's (⌥⌘D, ⌥⌘C, ⌥⌘G), not ⇧⌘'s.
    k("rex.new-window", REX, "app.new_window", "New Window", &["Cmd+N"], &["Ctrl+Shift+N"], &["Alt+N"]),
    k("rex.new-tab", REX, "window.new", "New Tab", &["Cmd+T"], &["Ctrl+Shift+T"], &["Alt+T"]),
    k("rex.close-pane", REX, "pane.close", "Close Pane", &["Cmd+W"], &["Ctrl+Shift+W"], &["Alt+W"]),
    k("rex.quit", REX, "quit", "Quit Rex", &["Cmd+Q"], &["Ctrl+Shift+Q"], &["Alt+Q"]),
    k("rex.copy", REX, "terminal.copy", "Copy", &["Cmd+C"], &["Ctrl+Shift+C"], &["Alt+C"]),
    k("rex.paste", REX, "terminal.paste", "Paste", &["Cmd+V"], &["Ctrl+Shift+V"], &["Alt+V"]),
    k("rex.select-all", REX, "terminal.select_all", "Select All", &["Cmd+A"], &["Ctrl+Shift+A"], &["Alt+A"]),
    k("rex.find", REX, "terminal.find", "Find", &["Cmd+F"], &["Ctrl+Shift+F"], &["Alt+F"]),
    k("rex.find-again", REX, "terminal.find_next", "Find Again", &["Cmd+G"], &["Ctrl+Shift+G"], &["Alt+G"]),
    k("rex.find-previous", REX, "terminal.find_previous", "Find Previous", &["Alt+Cmd+G"], &["Shift+F3"], &["Alt+Cmd+G"]),
    k("rex.clear", REX, "terminal.clear_scrollback", "Clear Scrollback", &["Cmd+K"], &["Ctrl+Shift+K"], &["Alt+K"]),
    k("rex.bigger", REX, "terminal.font_increase", "Bigger text", &["Cmd+Equal"], &["Ctrl+Shift+Equal"], &["Alt+Equal"]),
    k("rex.smaller", REX, "terminal.font_decrease", "Smaller text", &["Cmd+Minus"], &["Ctrl+Shift+Minus"], &["Alt+Minus"]),
    k("rex.default-size", REX, "terminal.font_reset", "Text at its own size", &["Cmd+0"], &["Ctrl+Shift+0"], &["Alt+0"]),
    // Back and Forward, through the tabs, child tabs and screens the
    // window has shown (Ben, 2026-12-02: ⌘[ after choosing a few
    // subagents "only takes me back to the parent": it was Previous Tab,
    // whose ⇧⌘[ a terminal's window can't tell from ⌘[). Every app's keys
    // on a Mac and BeOS; none on Windows, where Alt+← is the shell's word
    // back. So the tabs' are the Option key's here (⌥⌘[ and ⌥⌘]), as
    // Split Down's is; ⌃Tab and ⌃⇧Tab step through them too.
    k("rex.back", REX, "back", "Back", &["Cmd+BracketLeft"], &[], &["Alt+BracketLeft"]),
    k("rex.forward", REX, "forward", "Forward", &["Cmd+BracketRight"], &[], &["Alt+BracketRight"]),
    k("rex.prev-tab", REX, "window.previous", "Previous Tab", &["Alt+Cmd+BracketLeft"], &["Ctrl+Shift+BracketLeft"], &["Alt+Cmd+BracketLeft"]),
    k("rex.next-tab", REX, "window.next", "Next Tab", &["Alt+Cmd+BracketRight"], &["Ctrl+Shift+BracketRight"], &["Alt+Cmd+BracketRight"]),
    k("rex.tab-1", REX, "window.select_1", "Tab 1", &["Cmd+1"], &["Ctrl+Shift+1"], &["Alt+1"]),
    k("rex.tab-2", REX, "window.select_2", "Tab 2", &["Cmd+2"], &["Ctrl+Shift+2"], &["Alt+2"]),
    k("rex.tab-3", REX, "window.select_3", "Tab 3", &["Cmd+3"], &["Ctrl+Shift+3"], &["Alt+3"]),
    k("rex.tab-4", REX, "window.select_4", "Tab 4", &["Cmd+4"], &["Ctrl+Shift+4"], &["Alt+4"]),
    k("rex.tab-5", REX, "window.select_5", "Tab 5", &["Cmd+5"], &["Ctrl+Shift+5"], &["Alt+5"]),
    k("rex.tab-6", REX, "window.select_6", "Tab 6", &["Cmd+6"], &["Ctrl+Shift+6"], &["Alt+6"]),
    k("rex.tab-7", REX, "window.select_7", "Tab 7", &["Cmd+7"], &["Ctrl+Shift+7"], &["Alt+7"]),
    k("rex.tab-8", REX, "window.select_8", "Tab 8", &["Cmd+8"], &["Ctrl+Shift+8"], &["Alt+8"]),
    k("rex.tab-9", REX, "window.select_9", "Tab 9", &["Cmd+9"], &["Ctrl+Shift+9"], &["Alt+9"]),
    k("rex.split-right", REX, "pane.split_right", "Split Right", &["Cmd+D"], &["Ctrl+Shift+D"], &["Alt+D"]),
    k("rex.split-down", REX, "pane.split_down", "Split Down", &["Alt+Cmd+D"], &["Ctrl+Shift+E"], &["Alt+E"]),
    k("rex.zoom-pane", REX, "pane.zoom_toggle", "Zoom Pane", &["Shift+Cmd+Return"], &["Ctrl+Shift+Return"], &["Alt+Shift+Return"]),
    k("rex.sidebar", REX, "app.toggle_sidebar", "Show Sidebar", &["Alt+Cmd+S"], &["Ctrl+Shift+B"], &["Alt+S"]),
    k("rex.copy-mode", REX, "terminal.copy_mode", "Copy Mode", &["Alt+Cmd+C"], &["Ctrl+Shift+M"], &["Alt+M"]),
    k("rex.next-waiting", REX, "agent.jump_next_blocked", "Next Waiting Agent", &["Cmd+J"], &["Ctrl+Shift+J"], &["Alt+J"]),
    // With no key until the person gives them one (Preferences ▸
    // Keyboard): the rest of what its menus hold.
    k("rex.new-session", REX, "session.new", "New Session", &[], &[], &[]),
    k("rex.add-host", REX, "app.add_host", "Add Host…", &[], &[], &[]),
    k("rex.rename-session", REX, "session.rename", "Rename Session…", &[], &[], &[]),
    k("rex.rename-tab", REX, "window.rename", "Rename Tab…", &[], &[], &[]),
    k("rex.move-tab-left", REX, "window.move_left", "Move Tab Left", &[], &[], &[]),
    k("rex.move-tab-right", REX, "window.move_right", "Move Tab Right", &[], &[], &[]),
    k("rex.close-tab", REX, "window.close", "Close Tab", &["Alt+Cmd+W"], &[], &[]),
    k("rex.split-to-fit", REX, "pane.split_best_fit", "Split to Fit", &[], &[], &[]),
    k("rex.focus-left", REX, "pane.focus_left", "Focus the Pane to the Left", &[], &[], &[]),
    k("rex.focus-right", REX, "pane.focus_right", "Focus the Pane to the Right", &[], &[], &[]),
    k("rex.focus-up", REX, "pane.focus_up", "Focus the Pane Above", &[], &[], &[]),
    k("rex.focus-down", REX, "pane.focus_down", "Focus the Pane Below", &[], &[], &[]),
    k("rex.type-in-all", REX, "pane.broadcast_toggle", "Type in All Panes", &[], &[], &[]),
    k("rex.select-output", REX, "terminal.select_output", "Select Last Output", &[], &[], &[]),
    k("rex.reset", REX, "terminal.reset", "Reset Terminal", &[], &[], &[]),
    k("rex.quick-look", REX, "files.quick_look", "Quick Look", &[], &[], &[]),
    k("rex.go-to-folder", REX, "files.go_to_dir", "Go to Folder", &[], &[], &[]),
    k("rex.keep-going", REX, "agent.keep_going_toggle", "Keep It Going", &[], &[], &[]),
    k("rex.mark-read", REX, "agent.mark_all_read", "Mark All as Read", &[], &[], &[]),
    // StyledEdit: TextEdit's on a Mac, WordPad's on Windows, StyledEdit's
    // on BeOS.
    k("styled-edit.replace", STYLED_EDIT, "replace", "Replace", &["Alt+Cmd+F"], &["Ctrl+H"], &["Alt+R"]),
    k("styled-edit.replace-same", STYLED_EDIT, "replace-same", "Replace and find again", &["Alt+Cmd+G"], &["Ctrl+Shift+H"], &["Alt+T"]),
    k("styled-edit.bold", STYLED_EDIT, "bold", "Bold", &["Cmd+B"], &["Ctrl+B"], &["Alt+B"]),
    k("styled-edit.italic", STYLED_EDIT, "italic", "Italic", &["Cmd+I"], &["Ctrl+I"], &["Alt+I"]),
    k("styled-edit.underline", STYLED_EDIT, "underline", "Underline", &["Cmd+U"], &["Ctrl+U"], &["Alt+U"]),
    // Viewer: Preview's on a Mac.
    k("viewer.zoom-in", VIEWER, "zoom-in", "Zoom In", &["Cmd+Equal"], &["Ctrl+Equal"], &["Alt+Equal"]),
    k("viewer.zoom-out", VIEWER, "zoom-out", "Zoom Out", &["Cmd+Minus"], &["Ctrl+Minus"], &["Alt+Minus"]),
    k("viewer.zoom-100", VIEWER, "zoom-100", "Actual Size", &["Cmd+0"], &["Ctrl+0"], &["Alt+0"]),
    k("viewer.zoom-fit", VIEWER, "zoom-fit", "Zoom to Fit", &["Cmd+9"], &["Ctrl+9"], &["Alt+9"]),
    k("viewer.rotate-left", VIEWER, "rotate-left", "Rotate Left", &["Cmd+L"], &["Ctrl+L"], &["Alt+L"]),
    k("viewer.rotate-right", VIEWER, "rotate-right", "Rotate Right", &["Cmd+R"], &["Ctrl+R"], &["Alt+R"]),
    k("viewer.crop", VIEWER, "crop", "Crop", &["Cmd+K"], &["Ctrl+K"], &["Alt+K"]),
    k("viewer.prev-file", VIEWER, "prev-file", "Previous File", &["Cmd+BracketLeft"], &["Ctrl+BracketLeft"], &["Alt+BracketLeft"]),
    k("viewer.next-file", VIEWER, "next-file", "Next File", &["Cmd+BracketRight"], &["Ctrl+BracketRight"], &["Alt+BracketRight"]),
    k("viewer.tool-select", VIEWER, "tool-select", "Select tool", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("viewer.tool-text", VIEWER, "tool-text", "Text tool", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("viewer.tool-draw", VIEWER, "tool-draw", "Draw tool", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    // A PDF's pages (the arrows, Space and Return turn them too while
    // it's shown a page at a time), and the ways of showing.
    k("viewer.next-page", VIEWER, "next-page", "Next Page", &["PageDown"], &["PageDown"], &["PageDown"]),
    k("viewer.prev-page", VIEWER, "prev-page", "Previous Page", &["PageUp"], &["PageUp"], &["PageUp"]),
    k("viewer.first-page", VIEWER, "first-page", "First Page", &["Home"], &["Home"], &["Home"]),
    k("viewer.last-page", VIEWER, "last-page", "Last Page", &["End"], &["End"], &["End"]),
    k("viewer.fit-width", VIEWER, "fit-width", "Fit Width", &["Cmd+8"], &["Ctrl+8"], &["Alt+8"]),
    k("viewer.full-screen", VIEWER, "fullscreen", "Full Screen", &["Ctrl+Cmd+F"], &["F11"], &["Alt+Shift+F"]),
    k("viewer.presentation", VIEWER, "presentation", "Presentation", &["Cmd+Shift+P"], &["F5"], &["Alt+Shift+P"]),
    k("viewer.export", VIEWER, "export", "Export Flattened PDF", &["Cmd+Shift+E"], &["Ctrl+Shift+E"], &["Alt+Shift+E"]),
    k("viewer.flip-h", VIEWER, "flip-h", "Flip Horizontal", &["Cmd+Shift+H"], &["Ctrl+Shift+H"], &["Alt+Shift+H"]),
    k("viewer.flip-v", VIEWER, "flip-v", "Flip Vertical", &["Cmd+Shift+V"], &["Ctrl+Shift+V"], &["Alt+Shift+V"]),
    k("viewer.resize", VIEWER, "resize", "Adjust Size", &["Cmd+Shift+I"], &["Ctrl+Shift+I"], &["Alt+Shift+I"]),
    k("viewer.prev-chapter", VIEWER, "prev-chapter", "Previous Chapter", &["Cmd+Shift+BracketLeft"], &["Ctrl+Shift+BracketLeft"], &["Alt+Shift+BracketLeft"]),
    k("viewer.next-chapter", VIEWER, "next-chapter", "Next Chapter", &["Cmd+Shift+BracketRight"], &["Ctrl+Shift+BracketRight"], &["Alt+Shift+BracketRight"]),
    k("passwords.new-login", PASSWORDS, "new:Login", "New Login", &["Cmd+N"], &["Ctrl+N"], &["Alt+N"]),
    k("passwords.generator", PASSWORDS, "generator", "Password Generator", &["Cmd+G"], &["Ctrl+G"], &["Alt+G"]),
    k("passwords.lock", PASSWORDS, "lock", "Lock", &["Cmd+L"], &["Ctrl+L"], &["Alt+L"]),
    k("passwords.copy-username", PASSWORDS, "copy:username", "Copy Username", &["Cmd+C"], &["Ctrl+C"], &["Alt+C"]),
    k("passwords.copy-password", PASSWORDS, "copy:password", "Copy Password", &["Shift+Cmd+C"], &["Ctrl+Shift+C"], &["Alt+Shift+C"]),
    k("passwords.copy-otp", PASSWORDS, "copy:otp", "Copy One-Time Password", &["Shift+Cmd+O"], &["Ctrl+Shift+O"], &["Alt+Shift+O"]),
    k("passwords.edit", PASSWORDS, "edit", "Edit", &["Cmd+E"], &["Ctrl+E"], &["Alt+E"]),
    k("passwords.all", PASSWORDS, "source:all", "All Items", &["Cmd+0"], &["Ctrl+0"], &["Alt+0"]),
    k("passwords.vault-1", PASSWORDS, "vault:0", "Vault 1", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("passwords.vault-2", PASSWORDS, "vault:1", "Vault 2", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("passwords.vault-3", PASSWORDS, "vault:2", "Vault 3", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("passwords.vault-4", PASSWORDS, "vault:3", "Vault 4", &["Cmd+4"], &["Ctrl+4"], &["Alt+4"]),
    k("passwords.vault-5", PASSWORDS, "vault:4", "Vault 5", &["Cmd+5"], &["Ctrl+5"], &["Alt+5"]),
    k("passwords.vault-6", PASSWORDS, "vault:5", "Vault 6", &["Cmd+6"], &["Ctrl+6"], &["Alt+6"]),
    k("passwords.vault-7", PASSWORDS, "vault:6", "Vault 7", &["Cmd+7"], &["Ctrl+7"], &["Alt+7"]),
    k("passwords.vault-8", PASSWORDS, "vault:7", "Vault 8", &["Cmd+8"], &["Ctrl+8"], &["Alt+8"]),
    k("passwords.vault-9", PASSWORDS, "vault:8", "Vault 9", &["Cmd+9"], &["Ctrl+9"], &["Alt+9"]),
    k("logs.open-file", LOGS, "open-file", "Open Log File…", &["Cmd+O"], &["Ctrl+O"], &["Alt+O"]),
    k("logs.live", LOGS, "live", "Live", &["Cmd+L"], &["Ctrl+L"], &["Alt+L"]),
    k("logs.end", LOGS, "end", "Go to End", &["Cmd+Down"], &["Ctrl+End"], &["Alt+End"]),
    k("logs.context", LOGS, "context", "Show in Context", &["Cmd+K"], &["Ctrl+K"], &["Alt+K"]),
    k("logs.back", LOGS, "back", "Back", &["Cmd+BracketLeft"], &["Alt+Left"], &["Alt+BracketLeft"]),
    k("activity.overview", ACTIVITY, "section:overview", "Overview", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("activity.processes", ACTIVITY, "section:processes", "Processes", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("activity.cpu", ACTIVITY, "section:cpu", "CPU", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("activity.memory", ACTIVITY, "section:memory", "Memory", &["Cmd+4"], &["Ctrl+4"], &["Alt+4"]),
    k("activity.disks", ACTIVITY, "section:disks", "Disks", &["Cmd+5"], &["Ctrl+5"], &["Alt+5"]),
    k("activity.network", ACTIVITY, "section:network", "Network", &["Cmd+6"], &["Ctrl+6"], &["Alt+6"]),
    k("activity.gpu", ACTIVITY, "section:gpu", "GPU", &["Cmd+7"], &["Ctrl+7"], &["Alt+7"]),
    k("activity.sensors", ACTIVITY, "section:sensors", "Sensors", &["Cmd+8"], &["Ctrl+8"], &["Alt+8"]),
    k("activity.system", ACTIVITY, "section:system", "System", &["Cmd+9"], &["Ctrl+9"], &["Alt+9"]),
    k("activity.inspect", ACTIVITY, "inspect-process", "Inspect Process", &["Cmd+I"], &["Ctrl+I"], &["Alt+I"]),
    k("disk-usage.scan-home", DISK_USAGE, "scan-home", "Scan Home", &["Shift+Cmd+H"], &["Alt+Home"], &["Alt+H"]),
    k("disk-usage.scan-folder", DISK_USAGE, "scan-folder", "Scan a Folder", &["Cmd+O"], &["Ctrl+O"], &["Alt+O"]),
    k("disk-usage.rescan", DISK_USAGE, "rescan", "Rescan", &["Cmd+R"], &["F5"], &["Alt+R"]),
    k("disk-usage.stop", DISK_USAGE, "stop", "Stop Scanning", &["Cmd+Period"], &["Ctrl+Period"], &["Alt+Period"]),
    k("disk-usage.collect", DISK_USAGE, "collect", "Add to Collector", &["Cmd+D"], &["Ctrl+D"], &["Alt+D"]),
    k("disk-usage.trash", DISK_USAGE, "trash", "Move to Trash", &["Cmd+Backspace"], &["Delete"], &["Alt+T"]),
    k("disk-usage.up", DISK_USAGE, "up", "Up a level", &["Cmd+Up"], &["Alt+Up"], &["Alt+Up"]),
    k("drive-setup.eject", Some("olo.drive-setup"), "eject", "Eject", &["Cmd+E"], &["Ctrl+E"], &["Alt+E"]),
    k("doctor.check", DOCTOR, "check", "Check Again", &["Cmd+R"], &["F5"], &["Alt+R"]),
    k("doctor.fix-all", DOCTOR, "fix-all", "Fix and apply what's checked", &["Shift+Cmd+F"], &["Ctrl+Shift+F"], &["Shift+Alt+F"]),
    k("doctor.choose-all", DOCTOR, "choose-all", "Check everything", &["Cmd+A"], &["Ctrl+A"], &["Alt+A"]),
    k("speedtest.start", SPEEDTEST, "start", "Start Test", &["Cmd+R"], &["F5"], &["Alt+R"]),
    k("speedtest.stop", SPEEDTEST, "stop", "Stop", &["Cmd+Period"], &["Ctrl+Period"], &["Alt+Period"]),
    // To-Do: a new to-do is every app's New. ⌘K checks off, as Things'
    // does; ⌘T is due today (Things' Today); its places by number, as
    // Calendar's views and Activity Monitor's sections are.
    k("todo.new-list", TODO, "new-list", "New List", &["Shift+Cmd+N"], &["Ctrl+Shift+N"], &["Alt+Shift+N"]),
    k("todo.check", TODO, "check", "Mark as done, or not done", &["Cmd+K"], &["Ctrl+K"], &["Alt+K"]),
    k("todo.due-today", TODO, "due:today", "Due Today", &["Cmd+T"], &["Ctrl+T"], &["Alt+T"]),
    k("todo.delete", TODO, "delete", "Delete", &["Cmd+Backspace"], &["Delete"], &["Alt+Backspace"]),
    k("todo.today", TODO, "place:today", "Today", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("todo.upcoming", TODO, "place:upcoming", "Upcoming", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("todo.all", TODO, "place:all", "All", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("todo.done", TODO, "place:done", "Done", &["Cmd+4"], &["Ctrl+4"], &["Alt+4"]),
    k("todo.board", TODO, "layout:board", "As a board", &["Cmd+B"], &["Ctrl+B"], &["Alt+B"]),
    k("todo.list", TODO, "layout:list", "As a list", &["Cmd+L"], &["Ctrl+L"], &["Alt+L"]),
    k("todo.details", TODO, "details", "Hide or show the details", &["Cmd+I"], &["Ctrl+I"], &["Alt+I"]),
    k("todo.paste-attachment", TODO, "paste-attachment", "Attach what's on the clipboard", &["Shift+Cmd+V"], &["Ctrl+Shift+V"], &["Alt+Shift+V"]),
    // Phone (its menus' keys were its own alone: not in Preferences, nor
    // on the shortcuts sheet, and the kit said so in the log at each
    // start).
    k("phone.new-message", PHONE, "new-message", "New message", &["Cmd+N"], &["Ctrl+N"], &["Alt+N"]),
    k("phone.messages", PHONE, "tab:messages", "Messages", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("phone.contacts", PHONE, "tab:contacts", "Contacts", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("phone.music", PHONE, "music:toggle", "Play or pause the phone's music", &["Cmd+P"], &["Ctrl+P"], &["Alt+P"]),
    // The others whose menus had keys of their own alone (found by the
    // window review, which now reports any: `app_menu::review`).
    k("calendar.new-event", CALENDAR, "new-event", "New event", &["Cmd+N"], &["Ctrl+N"], &["Alt+N"]),
    k("calendar.edit-event", CALENDAR, "edit-event", "Edit the event", &["Cmd+E"], &["Ctrl+E"], &["Alt+E"]),
    k("calendar.delete-event", CALENDAR, "delete-event", "Delete the event", &["Cmd+Backspace"], &["Ctrl+Backspace"], &["Alt+Backspace"]),
    k("calendar.day", CALENDAR, "mode:day", "Day", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("calendar.week", CALENDAR, "mode:week", "Week", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("calendar.month", CALENDAR, "mode:month", "Month", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("calendar.agenda", CALENDAR, "mode:agenda", "Agenda", &["Cmd+4"], &["Ctrl+4"], &["Alt+4"]),
    k("calendar.today", CALENDAR, "today", "Today", &["Cmd+T"], &["Ctrl+T"], &["Alt+T"]),
    k("calendar.previous", CALENDAR, "previous", "Previous day, week or month", &["Cmd+BracketLeft"], &["Ctrl+BracketLeft"], &["Alt+BracketLeft"]),
    k("calendar.next", CALENDAR, "next", "Next day, week or month", &["Cmd+BracketRight"], &["Ctrl+BracketRight"], &["Alt+BracketRight"]),
    k("weather.add-place", WEATHER, "add-place", "Add a place", &["Cmd+N"], &["Ctrl+N"], &["Alt+N"]),
    k("weather.today", WEATHER, "tab:0", "Rest of Today", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("weather.three-days", WEATHER, "tab:1", "Next 3 Days", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("weather.seven-days", WEATHER, "tab:2", "Next 7 Days", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("weather.assistant", WEATHER, "assistant", "Show or hide the assistant", &["Cmd+J"], &["Ctrl+J"], &["Alt+J"]),
    k("weather.ask", WEATHER, "ask", "Ask the assistant", &["Cmd+L"], &["Ctrl+L"], &["Alt+L"]),
    k("diskbackup.back-up-now", DISKBACKUP, "back-up-now", "Back Up Now", &["Cmd+B"], &["Ctrl+B"], &["Alt+B"]),
    k("diskbackup.restore", DISKBACKUP, "restore", "Restore", &["Cmd+R"], &["Ctrl+R"], &["Alt+R"]),
    k("updates.check", UPDATES, "check", "Check for Updates", &["Cmd+R"], &["F5"], &["Alt+R"]),
    k("updates.choose-all", UPDATES, "choose-all", "Choose every update", &["Cmd+A"], &["Ctrl+A"], &["Alt+A"]),
    // (As Photo Booth takes a photo with ⌘T.)
    k("camera.take-photo", CAMERA, "take-photo", "Take Photo", &["Cmd+T"], &["Ctrl+T"], &["Alt+T"]),
    k("camera.record", CAMERA, "record", "Start or Stop Recording", &["Shift+Cmd+R"], &["Ctrl+Shift+R"], &["Alt+Shift+R"]),
    k("camera.next-camera", CAMERA, "next-camera", "Next Camera", &["Shift+Cmd+BracketRight"], &["Ctrl+Shift+BracketRight"], &["Alt+BracketRight"]),
    k("styled-edit.code", STYLED_EDIT, "md:code", "Code", &["Cmd+E"], &["Ctrl+E"], &["Alt+E"]),
    k("styled-edit.link", STYLED_EDIT, "md:link", "Link", &["Cmd+K"], &["Ctrl+K"], &["Alt+K"]),
    k("styled-edit.source", STYLED_EDIT, "source", "Show or hide the source", &["Cmd+Slash"], &["Ctrl+Slash"], &["Alt+Slash"]),
    k("passwords.open-website", PASSWORDS, "open-website", "Open the website", &["Cmd+O"], &["Ctrl+O"], &["Alt+O"]),
    k("pool.refresh", Some("olo.pool"), "refresh", "Refresh Quota", &["Cmd+R"], &["F5"], &["Alt+R"]),
    k("pool.tab-accounts", Some("olo.pool"), "tab-accounts", "Accounts", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("pool.tab-activity", Some("olo.pool"), "tab-activity", "Activity", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("pool.tab-service", Some("olo.pool"), "tab-service", "Service", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    // Olo Agent Armada: its windows are a terminal's to the keyboard
    // ([`OLO_TERMINALS`]), its keys Rex's and Terminal's for what they have
    // too: Ctrl+Shift under the Windows keys, where Ctrl alone is the
    // program's in the terminal (Ctrl+W a word gone, Ctrl+R its history).
    k("armada.new-terminal", Some("olo.armada"), "terminal.new", "New Terminal", &["Cmd+T"], &["Ctrl+Shift+T"], &["Alt+T"]),
    // (Project ▸ New Project…, ARMADA-HOST-12: ⌥⌘N, ⌘N being New File Manager's; on Windows'
    // and BeOS' keys Ctrl+Alt+N and Alt+Cmd+N, as the sidebar's are, Ctrl+Shift+N and Alt+N
    // being New File Manager's there.)
    k("armada.new-project", Some("olo.armada"), "project.new", "New Project", &["Alt+Cmd+N"], &["Ctrl+Alt+N"], &["Alt+Cmd+N"]),
    // (A file manager's: New File Manager, and its Files menu while one is shown, Tracker's
    // keys, with Ctrl+Shift where Windows' Ctrl alone is the terminal's.)
    k("armada.new-file-manager", Some("olo.armada"), "files.new", "New File Manager", &["Cmd+N"], &["Ctrl+Shift+N"], &["Alt+N"]),
    k("armada.files-open", Some("olo.armada"), "files:open", "Open", &["Cmd+O"], &["Ctrl+Shift+O"], &["Alt+O"]),
    k("armada.files-parent", Some("olo.armada"), "files:parent", "Open Parent", &["Cmd+Up"], &["Alt+Up"], &["Alt+Up"]),
    k("armada.files-back", Some("olo.armada"), "files:back", "Back", &["Cmd+BracketLeft"], &["Alt+Left"], &["Alt+BracketLeft"]),
    k("armada.files-forward", Some("olo.armada"), "files:forward", "Forward", &["Cmd+BracketRight"], &["Alt+Right"], &["Alt+BracketRight"]),
    k("armada.files-edit-location", Some("olo.armada"), "files:edit-location", "Edit Location", &["Shift+Cmd+G"], &["Ctrl+Shift+G"], &["Alt+Shift+G"]),
    k("armada.files-view-icons", Some("olo.armada"), "files:view-icons", "Icon View", &["Cmd+1"], &["Ctrl+Shift+1"], &["Alt+1"]),
    k("armada.files-view-mini", Some("olo.armada"), "files:view-mini", "Mini Icon View", &["Cmd+2"], &["Ctrl+Shift+2"], &["Alt+2"]),
    k("armada.files-view-list", Some("olo.armada"), "files:view-list", "List View", &["Cmd+3"], &["Ctrl+Shift+3"], &["Alt+3"]),
    k("armada.files-view-columns", Some("olo.armada"), "files:view-columns", "Column View", &["Cmd+4"], &["Ctrl+Shift+4"], &["Alt+4"]),
    k("armada.close", Some("olo.armada"), "close", "Close", &["Cmd+W"], &["Ctrl+Shift+W"], &["Alt+W"]),
    k("armada.quit", Some("olo.armada"), "quit", "Quit", &["Cmd+Q"], &["Ctrl+Shift+Q"], &["Alt+Q"]),
    k("armada.refresh", Some("olo.armada"), "refresh", "Refresh", &["Cmd+R"], &["Ctrl+Shift+R"], &["Alt+R"]),
    k("armada.sidebar", Some("olo.armada"), "sidebar", "Show Sidebar", &["Alt+Cmd+S"], &["Ctrl+Shift+B"], &["Alt+S"]),
    k("armada.copy", Some("olo.armada"), "terminal.copy", "Copy", &["Cmd+C"], &["Ctrl+Shift+C"], &["Alt+C"]),
    k("armada.paste", Some("olo.armada"), "terminal.paste", "Paste", &["Cmd+V"], &["Ctrl+Shift+V"], &["Alt+V"]),
    k("armada.select-all", Some("olo.armada"), "terminal.select_all", "Select All", &["Cmd+A"], &["Ctrl+Shift+A"], &["Alt+A"]),
    k("armada.find", Some("olo.armada"), "edit.find", "Find", &["Cmd+F"], &["Ctrl+Shift+F"], &["Alt+F"]),
    // (The message bar's history: Option+Up/Down on Mac, Ctrl+Alt+Up/Down on Windows where
    // Alt+Up is Open Parent and bare Ctrl is the terminal's, Cmd+Up/Down on BeOS where Alt
    // is the command key.)
    k("armada.message-earlier", Some("olo.armada"), "message.earlier", "Earlier message", &["Alt+Up"], &["Ctrl+Alt+Up"], &["Cmd+Up"]),
    k("armada.message-later", Some("olo.armada"), "message.later", "Later message", &["Alt+Down"], &["Ctrl+Alt+Down"], &["Cmd+Down"]),
    // (Agent ▸ Interrupt: a turn stopped with the terminal locked.)
    k("armada.interrupt", Some("olo.armada"), "agent.interrupt", "Interrupt", &["Cmd+Period"], &["Ctrl+Shift+Period"], &["Alt+Period"]),
    // (Its terminals' text, as Terminal's and Rex's: Ctrl with Shift under the Windows
    // keys, where Ctrl alone is the program's in the terminal.)
    k("armada.bigger", Some("olo.armada"), "term.bigger", "Bigger text", &["Cmd+Equal"], &["Ctrl+Shift+Equal"], &["Alt+Equal"]),
    k("armada.smaller", Some("olo.armada"), "term.smaller", "Smaller text", &["Cmd+Minus"], &["Ctrl+Shift+Minus"], &["Alt+Minus"]),
    k("armada.default-size", Some("olo.armada"), "term.default-size", "Text at its own size", &["Cmd+0"], &["Ctrl+Shift+0"], &["Alt+0"]),
    k("screen.control", Some("olo.screen"), "control", "Take or give back control", &["Cmd+K"], &["Ctrl+K"], &["Alt+K"]),
    k("screen.export", Some("olo.screen"), "export", "Export Video", &["Cmd+E"], &["Ctrl+E"], &["Alt+E"]),
    k("screen.screenshot", Some("olo.screen"), "screenshot", "Take Screenshot", &["Cmd+Shift+E"], &["Ctrl+Shift+E"], &["Alt+Shift+E"]),
    k("screen.tab-live", Some("olo.screen"), "tab-live", "Live", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("screen.tab-history", Some("olo.screen"), "tab-history", "History", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("screen.tab-stats", Some("olo.screen"), "tab-stats", "Stats", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("notifications.toggle-read", NOTIFICATIONS, "toggle-read", "Mark as Read or Unread", &["Cmd+U"], &["Ctrl+U"], &["Alt+U"]),
    k("notifications.view-list", NOTIFICATIONS, "view-list", "List", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("notifications.view-apps", NOTIFICATIONS, "view-apps", "By App", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("notifications.view-cards", NOTIFICATIONS, "view-cards", "Cards", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("notifications.view-conversations", NOTIFICATIONS, "view-conversations", "Conversations", &["Cmd+4"], &["Ctrl+4"], &["Alt+4"]),
    k("notifications.archived", NOTIFICATIONS, "archived", "Cleared", &["Cmd+5"], &["Ctrl+5"], &["Alt+5"]),
    k("palette.alternate", PALETTE, "alternate", "Do the result's other action", &["Cmd+Return"], &["Ctrl+Return"], &["Alt+Return"]),
    // Telegram: Telegram Desktop's where it has them.
    k("telegram.contacts", TELEGRAM, "contacts", "Contacts", &["Cmd+K"], &["Ctrl+K"], &["Alt+K"]),
    k("telegram.attach", TELEGRAM, "attach", "Attach Files", &["Cmd+O"], &["Ctrl+O"], &["Alt+O"]),
    k("telegram.info", TELEGRAM, "info", "Chat Info", &["Cmd+I"], &["Ctrl+I"], &["Alt+I"]),
    k("telegram.all-chats", TELEGRAM, "folder:all", "All Chats", &["Cmd+0"], &["Ctrl+0"], &["Alt+0"]),
    k("telegram.folder-1", TELEGRAM, "folder:1", "First folder", &["Cmd+1"], &["Ctrl+1"], &["Alt+1"]),
    k("telegram.folder-2", TELEGRAM, "folder:2", "Second folder", &["Cmd+2"], &["Ctrl+2"], &["Alt+2"]),
    k("telegram.folder-3", TELEGRAM, "folder:3", "Third folder", &["Cmd+3"], &["Ctrl+3"], &["Alt+3"]),
    k("telegram.folder-4", TELEGRAM, "folder:4", "Fourth folder", &["Cmd+4"], &["Ctrl+4"], &["Alt+4"]),
    k("telegram.folder-5", TELEGRAM, "folder:5", "Fifth folder", &["Cmd+5"], &["Ctrl+5"], &["Alt+5"]),
    k("telegram.folder-6", TELEGRAM, "folder:6", "Sixth folder", &["Cmd+6"], &["Ctrl+6"], &["Alt+6"]),
    k("telegram.folder-7", TELEGRAM, "folder:7", "Seventh folder", &["Cmd+7"], &["Ctrl+7"], &["Alt+7"]),
    k("telegram.folder-8", TELEGRAM, "folder:8", "Eighth folder", &["Cmd+8"], &["Ctrl+8"], &["Alt+8"]),
    k("telegram.archive", TELEGRAM, "archive", "Archived Chats", &["Cmd+9"], &["Ctrl+9"], &["Alt+9"]),
    k("telegram.prev", TELEGRAM, "prev", "Previous Chat", &["Cmd+Up"], &["Alt+Up"], &["Alt+Up"]),
    k("telegram.next", TELEGRAM, "next", "Next Chat", &["Cmd+Down"], &["Alt+Down"], &["Alt+Down"]),
    k("browser.window", BROWSER, "window", "New Window", &["Cmd+N"], &["Ctrl+N"], &["Alt+N"]),
    k("browser.private", BROWSER, "private", "New Private Window", &["Shift+Cmd+N"], &["Ctrl+Shift+N"], &["Alt+Shift+N"]),
    k("browser.close", BROWSER, "close", "Close Tab", &["Cmd+W"], &["Ctrl+W"], &["Alt+W"]),
    k("browser.close-window", BROWSER, "close-window", "Close Window", &["Shift+Cmd+W"], &["Ctrl+Shift+W"], &["Alt+Shift+W"]),
    k("browser.reopen", BROWSER, "reopen", "Reopen Closed Tab", &["Shift+Cmd+T"], &["Ctrl+Shift+T"], &["Alt+Shift+T"]),
    k("browser.address", BROWSER, "address", "Address", &["Cmd+L"], &["Ctrl+L"], &["Alt+L"]),
    k("browser.reload", BROWSER, "reload", "Reload", &["Cmd+R"], &["Ctrl+R", "F5"], &["Alt+R"]),
    k("browser.hard-reload", BROWSER, "hard-reload", "Reload Without Cache", &["Shift+Cmd+R"], &["Ctrl+Shift+R"], &["Alt+Shift+R"]),
    k("browser.zoom-in", BROWSER, "zoom-in", "Zoom In", &["Cmd+Equal"], &["Ctrl+Equal"], &["Alt+Equal"]),
    k("browser.zoom-out", BROWSER, "zoom-out", "Zoom Out", &["Cmd+Minus"], &["Ctrl+Minus"], &["Alt+Minus"]),
    k("browser.reset-zoom", BROWSER, "reset-zoom", "Actual Size", &["Cmd+0"], &["Ctrl+0"], &["Alt+0"]),
    k("browser.bookmark", BROWSER, "bookmark", "Bookmark This Tab", &["Cmd+D"], &["Ctrl+D"], &["Alt+D"]),
    k("browser.find-again", BROWSER, "find-again", "Find Again", &["Cmd+G"], &["Ctrl+G", "F3"], &["Alt+G"]),
    k("browser.find-previous", BROWSER, "find-previous", "Find Previous", &["Shift+Cmd+G"], &["Ctrl+Shift+G", "Shift+F3"], &["Alt+Shift+G"]),
    // Chrome's own, each platform's as Chrome has them there (BeOS's as a
    // Mac's, Alt its command key); sent as Linux Chrome's (CHROME_NATIVE).
    k("chrome.new-tab", CHROME, "new-tab", "New Tab", &["Cmd+T"], &["Ctrl+T"], &["Alt+T"]),
    k("chrome.new-window", CHROME, "new-window", "New Window", &["Cmd+N"], &["Ctrl+N"], &["Alt+N"]),
    k("chrome.incognito", CHROME, "incognito", "New Incognito Window", &["Shift+Cmd+N"], &["Ctrl+Shift+N"], &["Alt+Shift+N"]),
    k("chrome.reopen-tab", CHROME, "reopen-tab", "Reopen Closed Tab", &["Shift+Cmd+T"], &["Ctrl+Shift+T"], &["Alt+Shift+T"]),
    k("chrome.close-tab", CHROME, "close-tab", "Close Tab", &["Cmd+W"], &["Ctrl+W"], &["Alt+W"]),
    k("chrome.close-window", CHROME, "close-window", "Close Window", &["Shift+Cmd+W"], &["Ctrl+Shift+W"], &["Alt+Shift+W"]),
    k("chrome.quit", CHROME, "quit", "Quit Chrome", &["Cmd+Q"], &["Ctrl+Shift+Q"], &["Alt+Q"]),
    k("chrome.location", CHROME, "location", "Open Location", &["Cmd+L"], &["Ctrl+L"], &["Alt+L"]),
    k("chrome.reload", CHROME, "reload", "Reload", &["Cmd+R"], &["Ctrl+R", "F5"], &["Alt+R"]),
    k("chrome.hard-reload", CHROME, "hard-reload", "Reload Without the Cache", &["Shift+Cmd+R"], &["Ctrl+Shift+R"], &["Alt+Shift+R"]),
    k("chrome.back", CHROME, "back", "Back", &["Cmd+BracketLeft"], &["Alt+Left"], &["Alt+BracketLeft"]),
    k("chrome.forward", CHROME, "forward", "Forward", &["Cmd+BracketRight"], &["Alt+Right"], &["Alt+BracketRight"]),
    k("chrome.home", CHROME, "home", "Home Page", &["Shift+Cmd+H"], &["Alt+Home"], &["Alt+Shift+H"]),
    k("chrome.find-next", CHROME, "find-next", "Find Next", &["Cmd+G"], &["Ctrl+G"], &["Alt+G"]),
    k("chrome.find-previous", CHROME, "find-previous", "Find Previous", &["Shift+Cmd+G"], &["Ctrl+Shift+G"], &["Alt+Shift+G"]),
    k("chrome.zoom-in", CHROME, "zoom-in", "Zoom In", &["Cmd+Equal"], &["Ctrl+Equal"], &["Alt+Equal"]),
    k("chrome.zoom-out", CHROME, "zoom-out", "Zoom Out", &["Cmd+Minus"], &["Ctrl+Minus"], &["Alt+Minus"]),
    k("chrome.actual-size", CHROME, "actual-size", "Actual Size", &["Cmd+0"], &["Ctrl+0"], &["Alt+0"]),
    k("chrome.bookmark", CHROME, "bookmark", "Bookmark This Tab", &["Cmd+D"], &["Ctrl+D"], &["Alt+D"]),
    k("chrome.bookmarks-bar", CHROME, "bookmarks-bar", "Show Bookmarks Bar", &["Shift+Cmd+B"], &["Ctrl+Shift+B"], &["Alt+Shift+B"]),
    k("chrome.bookmark-manager", CHROME, "bookmark-manager", "Bookmark Manager", &["Alt+Cmd+B"], &["Ctrl+Shift+O"], &["Alt+Shift+O"]),
    k("chrome.history", CHROME, "history", "History", &["Cmd+Y"], &["Ctrl+H"], &["Alt+Y"]),
    k("chrome.downloads", CHROME, "downloads", "Downloads", &["Alt+Cmd+L"], &["Ctrl+J"], &["Alt+Shift+L"]),
    k("chrome.clear-data", CHROME, "clear-data", "Clear Browsing Data", &["Shift+Cmd+Backspace"], &["Ctrl+Shift+Delete"], &["Alt+Shift+Backspace"]),
    k("chrome.devtools", CHROME, "devtools", "Developer Tools", &["Alt+Cmd+I"], &["Ctrl+Shift+I", "F12"], &["Alt+Shift+I"]),
    k("chrome.console", CHROME, "console", "JavaScript Console", &["Alt+Cmd+J"], &["Ctrl+Shift+J"], &["Alt+Shift+J"]),
    k("chrome.view-source", CHROME, "view-source", "View Source", &["Alt+Cmd+U"], &["Ctrl+U"], &["Alt+U"]),
    k("chrome.full-screen", CHROME, "full-screen", "Enter Full Screen", &["Ctrl+Cmd+F"], &["F11"], &["Alt+Shift+F"]),
];

/// For a profile: each of Chrome's keys it has (its own, changed or not)
/// and what Chrome takes for that command on Linux ([`CHROME_NATIVE`]).
pub fn chrome_keys(profile: &crate::shortcuts::KeyboardProfile) -> Vec<(crate::Keys, crate::Chord)> {
    let mut out = Vec::new();
    for (id, native) in CHROME_NATIVE {
        let (Some(e), Ok(to)) = (crate::shortcuts::entry(id), native.parse::<crate::Chord>()) else { continue };
        for from in e.keys(profile) {
            out.push((from, to));
        }
    }
    out
}

/// The entry for `command` in app `app`: the app's own, else every app's.
pub fn app_key(app: &str, command: &str) -> Option<&'static AppKey> {
    APP_KEYS.iter().find(|e| e.app == Some(app) && e.command == command).or_else(|| APP_KEYS.iter().find(|e| e.app.is_none() && e.command == command))
}

/// The entry with this id.
pub fn by_id(id: &str) -> Option<&'static AppKey> {
    APP_KEYS.iter().find(|e| e.id == id)
}

/// The app's name, as Preferences shows it ([`EVERY_APP`] for every app's).
pub fn app_title(app: Option<&str>) -> &'static str {
    match app {
        None => EVERY_APP,
        Some(id) => APPS.iter().find(|(a, _)| *a == id).map_or("Other", |(_, t)| t),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A terminal's window gets the command key's chords with Shift
    /// whether Shift was pressed or not: no two of Rex's (or Olo Agent
    /// Armada's) keys on a profile may differ by that alone. (Terminal's
    /// own pairs, Undo and Redo, Find Again and Find Previous, are known
    /// and listed here until the keyboard path tells them apart.)
    #[test]
    fn a_terminals_keys_are_not_told_apart_by_shift_alone() {
        fn folded(chord: &str, command: &str) -> String {
            let mut parts: Vec<&str> = chord.split('+').collect();
            if parts.contains(&command) && !parts.contains(&"Ctrl") {
                parts.retain(|p| *p != "Shift");
            }
            parts.sort_unstable();
            parts.join("+")
        }
        let mut found = Vec::new();
        for app in OLO_TERMINALS {
            for (platform, command) in [(0, "Cmd"), (2, "Alt")] {
                let keys: Vec<(&str, String)> = APP_KEYS.iter().filter(|k| k.app == Some(*app)).flat_map(|k| k.keys[platform].iter().map(move |c| (k.id, folded(c, command)))).collect();
                for (i, (a, x)) in keys.iter().enumerate() {
                    for (b, y) in &keys[i + 1..] {
                        if x == y {
                            found.push(format!("{a} and {b}"));
                        }
                    }
                }
            }
        }
        found.sort();
        found.dedup();
        assert_eq!(found, ["terminal.find-again and terminal.find-previous", "terminal.undo and terminal.redo"]);
    }

    /// One key, one command, on each of the three key sets: no two of an
    /// app's own commands (nor two of every app's) answer one key, and
    /// none is a key the desktop takes before an app sees it. (Olo Agent
    /// Armada's New Project and New File Manager were both Ctrl+Shift+N
    /// and Alt+N when ARMADA-HOST-12 and HOST-10 met.)
    #[test]
    fn one_key_presses_one_command_on_each_key_set() {
        use crate::shortcuts::{Keys, SHORTCUTS};
        let parsed = |id: &str, chord: &str| chord.parse::<Keys>().unwrap_or_else(|_| panic!("{id}: {chord} isn't a key"));
        let mut found = Vec::new();
        for (set, name) in ["Mac", "Windows", "BeOS"].into_iter().enumerate() {
            let desktop: Vec<(Keys, &str)> = SHORTCUTS.iter().flat_map(|d| d.keys[set].iter().map(move |c| (parsed(d.id, c), d.id))).collect();
            let mut seen: Vec<(Option<&str>, Keys, &str)> = Vec::new();
            for e in APP_KEYS {
                for chord in e.keys[set] {
                    let keys = parsed(e.id, chord);
                    if let Some((_, _, other)) = seen.iter().find(|(app, k, id)| *app == e.app && *k == keys && *id != e.id) {
                        found.push(format!("{name}: {chord} is {other}'s and {}'s", e.id));
                    }
                    if let Some((_, desk)) = desktop.iter().find(|(k, _)| *k == keys) {
                        found.push(format!("{name}: {chord} is the desktop's {desk}, before {}", e.id));
                    }
                    seen.push((e.app, keys, e.id));
                }
            }
        }
        assert!(found.is_empty(), "{found:#?}");
    }
}
