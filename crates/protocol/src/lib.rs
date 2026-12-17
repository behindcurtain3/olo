//! The private IPC between `app_server` and Olo's own apps (Deskbar,
//! Preferences, ...). Plain Wayland clients never need it.
//!
//! Transport: newline-delimited JSON over the Unix socket named by
//! `$OLO_SOCKET` (set by app_server for every child it starts). Each line a
//! client writes is a [`Request`]; app_server answers each with exactly one
//! [`Reply`] line. After [`Request::Subscribe`] the connection also receives
//! unsolicited [`Reply::Event`] lines.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

pub mod airplay;
pub mod airpods;
pub mod app_keys;
pub mod browser;
pub mod calendar;
pub mod color;
pub mod deskbar;
pub mod diskbackup;
pub mod doctor;
pub mod glance;
pub mod keyboards;
pub mod launch;
pub mod mice;
pub mod notifications;
pub mod panels;
pub mod passwords_link;
pub mod performance;
pub mod phone;
pub mod pool;
pub mod power_button;
pub mod power_mode;
pub mod recording;
pub mod rescue;
pub mod screen_fill;
pub mod services;
pub mod sharing;
pub mod shortcuts;
pub mod sound;
pub mod touchpad;
pub mod updates;
pub mod voice;
pub use notifications::{AppNotifications, CardSize, HistoryView, NoteApp, NoteLook, NoteStyle, NotificationSettings, NotificationState};
pub use sharing::SharingState;
pub use shortcuts::{
    AppPin, AppWorkspace, AutoTiling, Chord, CommandKey, Dir, KeyboardProfile, Keys, LAYOUT_PRESETS, LayoutChoice, MAX_MAINS, MainCountChoice, MainPlaceChoice, ModeChoice, NewWindowPlace, NewWindows,
    Pin, Platform, Shortcut, ShortcutSettings, TILING_VERSION, Tile, TilingLayout, TilingSettings, WindowingMode,
};

pub const SOCKET_ENV: &str = "OLO_SOCKET";

/// Opaque, stable for the lifetime of a window.
pub type WindowId = u64;

/// The frame menu needs counts and the names of excluded apps. Window IDs,
/// titles and the selection stay with the server on this connection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum TabMenu {
    Bundle {
        count: u64,
        outside: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        put: Option<TabPut>,
    },
    Panel {
        count: u64,
        selected: bool,
        row: bool,
        undo: bool,
        put: Option<TabPut>,
        hide_blocked: Option<TabBlock>,
        #[serde(default)]
        order: TabOrder,
        /// On a row this is the app's setting. An unidentified app has none.
        names_only: Option<bool>,
    },
    Show {
        count: u64,
        selected: bool,
    },
    Blocked(TabBlock),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TabBlock {
    TooFew,
    Prompt,
    Input,
    KeepVisible,
    Shared,
    Changed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TabPut {
    In,
    Back,
    Blocked(TabBlock),
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum TabOrder {
    #[default]
    Strip,
    Name,
    App,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TabChoice {
    Rename,
    Order(TabOrder),
    NamesOnly,
    Put,
    Undo,
    ShowRow,
    Separate,
    HideGroup,
    Bundle,
    ShowSelected,
    ShowAll,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // one message at a time over a socket
pub enum Request {
    Ping,
    /// Start receiving [`Event`]s on this connection: all of them.
    Subscribe,
    /// Start receiving only these kinds of [`Event`] on this connection
    /// (an app_server from before this answers an error: then
    /// [`Request::Subscribe`]; [`Client::into_events_of`] does both).
    SubscribeTo {
        events: Vec<EventKind>,
    },
    /// Take these keys for this connection, each `(id, keys)` with keys as
    /// a [`shortcuts::Chord`] is written ("Ctrl+Alt+K"): another program's
    /// global shortcuts (the GlobalShortcuts portal). They replace what
    /// the connection took before, come back as [`Event::KeyGrab`] on this
    /// connection alone (pressed and released; not to the focused window,
    /// nor while the screen is locked), and are let go when it closes.
    /// Keys app_server has (its own shortcuts) or another connection took
    /// are refused: [`Reply::KeysGrabbed`] says which.
    GrabKeys {
        keys: Vec<(String, String)>,
    },
    ListWindows,
    /// A resident app joins the roster for the life of this connection.
    /// Deskbar’s Background Applications widget can list it when it has
    /// no windows. `app_id` is its id (`olo.mail`). The connection takes
    /// [`Event::QuitRequested`] ([`Request::QuitApp`]). When it closes,
    /// the program leaves the list, however the program ended.
    Announce {
        app_id: String,
    },
    /// The programs announced and still connected ([`Reply::Apps`]).
    ListApps,
    /// Ask the announced program `pid` to quit, as Deskbar's Quit does:
    /// it is sent [`Event::QuitRequested`] and runs its own quit path,
    /// which may ask the person first. An error if no announced program
    /// has that process.
    QuitApp {
        pid: i32,
    },
    /// The windows and active display before the Command Palette takes focus.
    PaletteContext,
    /// Each layer surface's process and namespace ([`Reply::LayerClients`]):
    /// olo-session's check that Deskbar and the desktop came back after
    /// app_server did.
    LayerClients,
    Activate {
        id: WindowId,
    },
    /// Bring these windows forward together, as clicking an application
    /// in Deskbar does: minimized ones come back, and if they are on
    /// another workspace it goes there. Among themselves they keep the
    /// order they were used in, so the one used last ends in front, with
    /// the focus.
    ActivateAll {
        ids: Vec<WindowId>,
    },
    /// An xdg-activation token for a program about to be started (as
    /// `XDG_ACTIVATION_TOKEN`), so the window it opens, or the running
    /// instance it hands its work to (a link opening as a new tab in
    /// Chrome), comes forward, from whatever workspace. For launchers run
    /// without a click to take a token from (a link opened from a shell).
    ActivationToken,
    /// An explicit desktop launch. Its running instance may ask with
    /// its own token instead of the one the launcher passes to it.
    DesktopActivationToken {
        app: launch::DesktopApp,
    },
    /// The direct child of the desktop launch on this connection.
    DesktopChild {
        pid: u32,
    },
    /// The launcher still held the unreaped child when app_server
    /// acknowledged opening the child's pidfd.
    ConfirmDesktopChild,
    /// An activation token for a new toplevel of the running program.
    /// Its output and workspace are the launcher's when this is asked.
    LaunchActivationToken {
        pid: i32,
    },
    /// BeOS "minimize": hide the window; Deskbar shows it greyed out.
    Minimize {
        id: WindowId,
    },
    Close {
        id: WindowId,
    },
    /// Replace both parts of a window's label for this login. The name
    /// takes up to 200 Unicode scalar values on one line. An empty name
    /// follows the app's title. Omit the emoji to clear it.
    RenameWindow {
        id: WindowId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        emoji: Option<String>,
    },
    ToggleZoom {
        id: WindowId,
    },
    /// Push a window behind all the others (BeOS's right-click on the tab).
    SendToBack {
        id: WindowId,
    },
    /// Something unread in a window (`unread`), as Deskbar's red dot is
    /// for its app: a red dot on its tab; or no longer, the dot fading
    /// out over five seconds. `clear_on_focus`: it fades once the window
    /// is activated, by itself (an app with one place for what's unread:
    /// Telegram, Phone, Slack); without it the app says when (one with
    /// tabs: once the tab is looked at). The windows: the one of program
    /// `pid` whose surface is `surface` (as [`WindowInfo::surface`]),
    /// else all of `pid`'s, else all of `app_id`'s.
    SetWindowUnread {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surface: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app_id: Option<String>,
        unread: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clear_on_focus: bool,
    },
    /// Keep a window above the others on its workspace (`on`: or not;
    /// left out, the other way), as its menu's Always on Top.
    SetOnTop {
        id: WindowId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<bool>,
    },
    /// Private to the window menu. A choice spends the offer on this socket.
    TabMenu {
        id: WindowId,
        show: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket: Option<u64>,
    },
    ChooseTabs {
        choice: TabChoice,
    },
    /// The windows being shared now (olo-portal's window shares): each
    /// ringed on screen while it is, so the person knows (none: none).
    SharedWindows {
        ids: Vec<WindowId>,
    },
    /// Put a window in the group of window `with` (or a new group with
    /// it, if it is in none), whatever their apps, its tab at `index`
    /// among the group's (else last), as ⌘-dragging its tab onto that
    /// window's does: it takes the group's frame and comes to the front.
    /// Both must be showing.
    GroupWindow {
        id: WindowId,
        with: WindowId,
        #[serde(default)]
        index: Option<u32>,
    },
    /// Take a window out of its group, as ⌘-dragging its tab away does: on
    /// its own from then on (it no longer joins its app's group), stepped
    /// out so the group shows, in front.
    UngroupWindow {
        id: WindowId,
    },
    /// All of an app's windows grouped (each grouping by itself again,
    /// wherever it was: taken out, or put in another group by hand) or
    /// all taken out, each on its own, and the app's grouping
    /// (`TilingSettings::ungrouped_apps`) on or off to match: Deskbar's
    /// Group All Windows and Ungroup All Windows.
    GroupApp {
        app_id: String,
        grouped: bool,
    },
    /// Move a window's tab to `index` among its group's tabs.
    MoveTab {
        id: WindowId,
        index: u32,
    },
    /// Put a window's frame (tab and border included, as
    /// [`WindowInfo::frame`]) here, at this size (no smaller than its
    /// `least`); no longer zoomed. It may hang off a display's edge, but
    /// no further than a person could leave it: its top edge on the
    /// display, enough of it to take hold of.
    Place {
        id: WindowId,
        frame: Frame,
    },
    /// The workspaces: how many each display has, and which each shows.
    Workspaces,
    /// What Undo and Redo Window Arrangement would take back or put again,
    /// by name (Deskbar's menu): `Reply::ArrangementUndo`.
    ArrangementUndo,
    /// Act on one Deskbar map while its display and revision still match.
    PagerAction {
        widget: u32,
        output: String,
        revision: u64,
        index: u32,
        window: Option<WindowId>,
    },
    /// Show workspace `index` on a display (`output`, a connector; else
    /// the active one). Every display has its own workspaces, and
    /// switching one leaves the others as they are.
    SwitchWorkspace {
        index: u32,
        #[serde(default)]
        output: Option<String>,
    },
    /// Move a window to workspace `index` of the display it is on, or of
    /// display `output` (a connector): there, to the same place on it
    /// relatively, tiled or zoomed as it was.
    MoveToWorkspace {
        id: WindowId,
        index: u32,
        #[serde(default)]
        output: Option<String>,
    },
    /// Move every window on workspace `index` of display `output` to
    /// workspace `to_index` (else the same number) of display `to` (both
    /// connectors), each to the same place on it relatively, tiled or
    /// zoomed as it was; hidden ones stay hidden. As Deskbar's workspace
    /// headings offer.
    MoveWorkspace {
        output: String,
        index: u32,
        to: String,
        #[serde(default)]
        to_index: Option<u32>,
    },
    Outputs,
    /// Go to display `output` (a connector), as Deskbar's display menu
    /// does: the pointer to the middle of it, the keyboard to its front
    /// window (none: its desktop).
    FocusDisplay {
        output: String,
    },
    ConfigureOutput {
        name: String,
        config: OutputConfig,
    },
    /// The pointing devices plugged in: touchpads (with the kind of pad and
    /// the profile that suits it) and mice.
    InputDevices,
    /// The keyboards plugged in, by name (real ones: with letter keys).
    Keyboards,
    /// Every GPU and the displays wired to it ([`Reply::Gpus`]): each
    /// display is composed by its own GPU.
    Gpus,
    GetSettings,
    /// Active command names and keys for shortcut help. No arguments.
    CommandKeys,
    /// The person's command shortcuts ([`Reply::Commands`]). They are
    /// kept apart from [`Settings`] in a file of app_server's own
    /// (`commands.json`), so their programs and arguments never reach
    /// the apps that read settings.
    Commands,
    /// Replace the person's command shortcuts with `commands` (an empty
    /// list clears them) and save them. `SetSettings` never changes them.
    SetCommands {
        commands: Vec<shortcuts::CommandShortcut>,
    },
    /// Every theme, the icon sets, the colours of a theme that can be
    /// changed, and the palette in use: what Preferences ▸ Themes offers.
    /// Choose with `SetSettings` (`appearance.look`; what's changed of a
    /// theme, `appearance.custom`).
    Looks,
    /// One theme's palette, as the person has it (their changes to its
    /// colours with it): every colour, `#rrggbb`. Each part left out is
    /// the one in use.
    Palette {
        #[serde(default)]
        theme: Option<String>,
        #[serde(default)]
        mode: Option<olo_theme::ThemeMode>,
    },
    /// The keyboard hints showing now (Preferences ▸ Keyboard): each
    /// letter, where it is and what it picks.
    Hints,
    /// The accents showing now for a letter held in a text field
    /// (app_server's `accents`): the letter, its accents in order, the
    /// one chosen and where the panel is. Keys pick from it as a
    /// person's do (`Request::Synthetic`): 1 to 9 pick at once, ← and →
    /// choose and Return picks, Esc keeps the letter.
    Accents,
    /// The overview (⌃↑): with `show`, open it (true) or leave it
    /// (false, everything as it was); answers what it shows. With `app`
    /// (an `app_id`, as [`Request::ListWindows`] gives it) and `show:
    /// true`, the app Overview (⌃↓): only that app's windows, on every
    /// workspace. Neither opens while either is out, and the app
    /// Overview opens only for an app with a window that isn't minimized.
    Overview {
        #[serde(default)]
        show: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
    },
    /// The drag guide showing while a window is moved by its tab
    /// (app_server's `shell::snap`): the guide panel's rectangle, each
    /// key's letter, what place it is and where it sits on the guide;
    /// `window: None` while no window is moved.
    Snap,
    /// The group of shortcuts a first chord begins (app_server's
    /// `chord`): the one waiting for its second chord now, or, with
    /// `first` ("Ctrl+Alt+Cmd+Z"), what that chord begins whether or
    /// not it's waiting.
    Chord {
        #[serde(default)]
        first: Option<String>,
    },
    SetSettings {
        settings: Settings,
    },
    /// Save a PNG of one screen (`output`, or the one the pointer is on)
    /// or of one window, answering once the file is complete.
    Screenshot {
        path: String,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        window: Option<WindowId>,
        /// With `window`: include its tab and border.
        #[serde(default = "yes")]
        border: bool,
        /// Draw the pointer in.
        #[serde(default)]
        pointer: bool,
        /// PNG, or raw pixels for a live view (see [`ImageFormat`]).
        #[serde(default)]
        format: ImageFormat,
        /// Headless only: what the screen itself holds, as the display
        /// would be sent it (in its colours: P3's numbers, PQ in HDR),
        /// not the sRGB picture a screenshot is.
        #[serde(default)]
        as_shown: bool,
    },
    /// Headless only, for finding flicker: save what `output` (or the
    /// first screen) shows after each of app_server's next `frames` turns
    /// as PNGs in `path` (`NNNN-MS.png`, milliseconds from the start;
    /// one the same as the one before is skipped), on a thread.
    Record {
        path: String,
        frames: u32,
        #[serde(default)]
        output: Option<String>,
    },
    /// Lock the screen now.
    Lock,
    /// The modifier keys held now, on the seat's keyboard
    /// (`Reply::HeldModifiers`): for a surface that never has the keyboard
    /// (Deskbar), which Wayland doesn't tell, at the moment of a click.
    HeldModifiers,
    /// Olo Rescue (⌃⇧⌘Delete, or Super for ⌘) on or off: on puts every
    /// window away, runs the displays, keyboard and pointer on safe
    /// settings and starts olo-rescue; off brings back what was, with
    /// the person's own settings. Meanwhile `GetSettings`, `SetSettings`
    /// and `ConfigureOutput` are the person's own settings, saved, and
    /// applied as Rescue ends.
    Rescue {
        on: bool,
    },
    /// Start the screen saver now (Preferences' Test).
    StartScreenSaver,
    /// Idle state, caffeinated mode and the built-in display's brightness.
    PowerStatus,
    /// Select a power mode and take precedence over automatic Battery Saver.
    SetPowerMode {
        mode: power_mode::Mode,
    },
    /// Set only the recorder's options. Other preference edits can be in flight.
    SetRecordingOptions {
        options: ScreenRecordingSettings,
    },
    /// Set the default decoder and whether Automatic may use NVIDIA on battery.
    SetVideoOptions {
        options: VideoSettings,
    },
    /// Change only which Chrome the launcher starts.
    SetChromeChoice {
        use_installed: bool,
    },
    /// Keep the machine awake (no display sleep, system sleep, screen
    /// saver or lock) until turned off, or for `minutes`. With `lid`,
    /// closing the lid doesn't sleep either. Not persisted.
    SetCaffeinated {
        on: bool,
        #[serde(default)]
        minutes: Option<u32>,
        #[serde(default)]
        lid: bool,
    },
    /// Keep the screens awake (no dimming, display or system sleep, screen
    /// saver or lock) for as long as this connection stays open, for
    /// `why` (an app's call or video: the Inhibit portal, the
    /// ScreenSaver service). Counted among the app inhibitors.
    KeepAwake {
        why: String,
    },
    /// Clicks and keys shown on screen (app_server's `showing`: a ring
    /// where a button is pressed, a chord on a key cap), for a recording
    /// or a demo; and the pointer as captures draw it (screen recordings,
    /// screen sharing): `pointer_size` times its size (1, or 0 from an
    /// older client: as it is), `smooth_pointer` gliding after the real
    /// one (a hand's jitter and an agent's jumps smoothed). All off by
    /// default, not kept.
    SetShowing {
        clicks: bool,
        keys: bool,
        #[serde(default)]
        pointer_size: f64,
        #[serde(default)]
        smooth_pointer: bool,
        /// Captures of a display zoom in this much around each click,
        /// following the pointer, and out three seconds after the last
        /// click or key (app_server's `zoom`); 0 or 1: not.
        #[serde(default)]
        zoom: f64,
    },
    /// A caption in captures (recordings, screen sharing; never on the
    /// screen): `text` low in the middle, for `seconds` (None: till the
    /// next); None or empty: the one up goes.
    Caption {
        text: Option<String>,
        #[serde(default)]
        seconds: Option<f64>,
    },
    /// A display's captures (recordings, screen sharing) zoomed to `rect`
    /// (points of the display: x, y, w, h), gliding there and held; None:
    /// back out. The display the pointer is on unless named.
    ZoomTo {
        rect: Option<[f64; 4]>,
        #[serde(default)]
        display: Option<String>,
    },
    /// The display the pointer is on (its connector): what "the screen"
    /// means to a capture that names none, as [`Request::Screenshot`]
    /// and [`Request::Countdown`] take it. Answered [`Reply::Display`].
    PointerDisplay,
    /// A recording's countdown: `n` shown large in the middle of the
    /// screen under the pointer, till the next (0: taken down).
    Countdown {
        n: u32,
    },
    /// Approve sudo and Passwords requests for a time, or stop (None).
    /// Approval ends at its deadline, on screen lock or on sleep, even
    /// when the screen stays unlocked. A coordinated upgrade keeps the
    /// original deadline through private control sockets.
    SetAutoApprove {
        minutes: Option<u32>,
        #[serde(default)]
        password: Option<String>,
    },
    /// The password auto-approval was turned on with
    /// ([`Reply::Secret`]), for Terminal to answer sudo with; only
    /// Olo's Terminal (by its executable, beside app_server's) is
    /// answered, and only while it is on.
    AutoApproveSecret,
    /// For the session's polkit agent only. The helper authenticates the
    /// session user. The agent receives only success or refusal.
    ApproveOnePasswordUnlock {
        cookie: screen_fill::SecretText,
    },
    /// Built-in display brightness, 0.0–1.0 (perceptual).
    SetBrightness {
        level: f32,
    },
    /// A display's brightness (`name` its connector), kept for it.
    SetOutputBrightness {
        name: String,
        level: f32,
    },
    /// Keyboard backlight, 0.0–1.0 (perceptual).
    SetKeyboardBacklight {
        level: f32,
    },
    /// Show each display's name on it for a few seconds.
    IdentifyOutputs,
    /// Test sessions (headless) only: the screen on connector `name`
    /// unplugged (`plugged: false`) or plugged in again, as a monitor's
    /// cable would be (`tools/dev/layout-check --unplug`).
    PlugDisplay {
        name: String,
        plugged: bool,
    },
    /// Take the next key pressed (with its modifiers) as a shortcut rather
    /// than acting on it; it comes back as [`Event::ShortcutRecorded`].
    /// `on: false` stops waiting.
    RecordShortcut {
        on: bool,
    },
    /// Do one of the shortcuts (its id in [`shortcuts::SHORTCUTS`]), to
    /// `window` rather than the focused one if given (the command palette
    /// holds the keyboard while it is open).
    RunShortcut {
        id: String,
        #[serde(default)]
        window: Option<WindowId>,
        /// With no window, start Focus or Swap Main on this connector.
        /// If it has gone, leave focus and tiles alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },
    /// Tile window `id` beside window `with` (the window menu's Tile
    /// With): the one further left now on the left. Auto-tiled on the
    /// same display, `with` moves into a tile beside `id`'s (as a tile
    /// dropped on its edge, one step Undo takes back); else they take the
    /// display's left and right halves, as Tile Left and Tile Right.
    TileWith {
        id: WindowId,
        with: WindowId,
    },
    /// Tile the resizable windows of app `app_id` on this workspace in a
    /// grid on the active display, in front of the rest.
    TileApp {
        app_id: String,
    },
    /// The active display's tiling area and the windows on it (front
    /// first, with frames), for an arranger (an agent, a script).
    Arrangement,
    /// Where windows go on each display (`Reply::UsableAreas`): what a
    /// window sized to what it shows fits in there. Told as it changes
    /// (Deskbar folded away or back, a panel's zone, a display come or
    /// gone) by `Event::UsableAreasChanged` to those who subscribe to
    /// `EventKind::UsableAreas` by name, which are told it at once as they
    /// subscribe too; `OutputsChanged` doesn't say a fold.
    UsableAreas,
    /// Put windows of the active display in parts of its tiling area,
    /// tiled there (dragging an edge resizes the neighbours) and undoable
    /// with Undo Window Arrangement. Windows not listed stay as they are.
    Arrange {
        windows: Vec<Placement>,
    },
    /// Each display's windowing mode on a workspace (each display's
    /// showing unless given).
    WindowingMode {
        #[serde(default)]
        workspace: Option<u32>,
    },
    /// Choose a windowing mode (Deskbar's tray) for one display
    /// (`output`, a connector; else the active display), on one of its
    /// workspaces (the one showing unless given). Standard leaves windows where they
    /// are put. Auto-Tiling tiles every window (see `SetAutoTiling`).
    /// Focus shows only the active window, zoomed, with its app's other
    /// windows grouped behind it, its dialogs and alerts over it, and
    /// floating windows in front only while they are the ones used
    /// (nothing but an alert is kept over it); activating another window
    /// (Deskbar, ⌘Tab, a click on a tab)
    /// shows that one instead. Remembered (`TilingSettings::modes`); where
    /// none is chosen, `TilingSettings::default_mode`.
    SetWindowingMode {
        mode: WindowingMode,
        #[serde(default)]
        workspace: Option<u32>,
        #[serde(default)]
        output: Option<String>,
    },
    /// How auto-tiling lays windows out on one display (`output`, a
    /// connector; else the active display), on one of its workspaces
    /// (the one showing unless given): its tiles are laid out again in it
    /// (Main and Stack: in reading order, the first the main window).
    /// Remembered for that workspace (`TilingSettings::layouts`); the
    /// default for the others is `TilingSettings::layout` (Preferences).
    /// Saved; answered `Reply::Ok`.
    SetTilingLayout {
        layout: TilingLayout,
        #[serde(default)]
        workspace: Option<u32>,
        #[serde(default)]
        output: Option<String>,
    },
    /// Where Main and Stack's main window goes (any part a window can be
    /// tiled into, `Tile::CHOOSABLE`) on one display (`output`, a
    /// connector; else the active display), on one of its workspaces
    /// (the one showing unless given): its tiles are laid out again so.
    /// Remembered (`TilingSettings::main_places`); where none is
    /// chosen, `TilingSettings::main_place`. Answered `Reply::Ok`.
    SetMainPlace {
        place: Tile,
        #[serde(default)]
        workspace: Option<u32>,
        #[serde(default)]
        output: Option<String>,
    },
    /// How many main windows Main and Stack has on a display (`output`, a
    /// connector; else the active display), on one of its workspaces (the
    /// one showing unless given): 1 to `MAX_MAINS`, its tiles laid out
    /// again so. Remembered (`TilingSettings::main_counts`); where none is
    /// chosen, `TilingSettings::main_count`. Answered `Reply::Ok`.
    SetMainCount {
        count: u32,
        #[serde(default)]
        workspace: Option<u32>,
        #[serde(default)]
        output: Option<String>,
    },
    /// Main and Stack: window `id` (auto-tiled) is its display's main
    /// window, in the main window's place, and the one that was takes its
    /// place in the stack (the window menu's Make Main, ⌃⌥⌘M). Answered
    /// `Reply::Ok`, or an error where its tiles aren't Main and Stack's.
    MakeMain {
        id: WindowId,
    },
    /// Main and Stack: window `id` is its display's main window (as
    /// `MakeMain`) and pinned there: a window that opens takes a place
    /// in the stack and leaves it (the window menu's Pin as Main,
    /// ⌃⌥⇧⌘M). `on` false lets it go (it stays main until another
    /// takes its place); without `on`, the one or the other. Making
    /// another window main by hand (`MakeMain`, `SwapMain`, tiles
    /// swapped) lets it go too. Answered `Reply::Ok`, or an error where
    /// its tiles aren't Main and Stack's.
    PinMain {
        id: WindowId,
        #[serde(default)]
        on: Option<bool>,
    },
    /// Auto-tiling: lock window `id` into a specific screen slot (`tile: Some(...)`)
    /// so remaining unlocked windows auto-tile into the remaining space around it
    /// using the selected tiling layout, or unlock it (`tile: None`) so it rejoins
    /// the auto-tiling layout. Answered `Reply::Ok`, or an error if not auto-tiled.
    LockSlot {
        id: WindowId,
        #[serde(default)]
        tile: Option<Tile>,
    },
    /// Main and Stack: the main window before the one that is now is the
    /// main window again on one display (`output`; else the active
    /// display) on the workspace showing, as Swap with Previous Main
    /// (⌃⌥⌘⌫) does. Answered `Reply::Ok`, or an error if there was none.
    SwapMain {
        #[serde(default)]
        output: Option<String>,
    },
    /// Whether auto-tiling is on for each display on a workspace (each
    /// display's showing unless given).
    AutoTiling {
        #[serde(default)]
        workspace: Option<u32>,
    },
    /// Auto-tiling on (`on`), off (the Standard windowing mode), or
    /// (left out) the other way, as ⌃⌥⌘T does, for one display (`output`,
    /// a connector; else the active display) on one of its workspaces
    /// (the one showing unless given). While it is on, every window there is
    /// tiled: a new one takes its share, a closed one's room goes to its
    /// neighbours, and dialogs and fixed-size windows float (never
    /// tiled; in front when used, and only alerts kept there). Remembered
    /// (`TilingSettings::modes`); `SetWindowingMode`
    /// says the rest.
    SetAutoTiling {
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        workspace: Option<u32>,
        #[serde(default)]
        output: Option<String>,
    },
    /// Float a window over auto-tiled ones, or over the one Focus shows
    /// (`floating: true`), tile it (`false`: back into the tiles, or
    /// Focus's), or (left out) leave it to app_server, which floats
    /// dialogs, alerts, fixed-size windows and windows tagged `floating`
    /// ([`WindowInfo::floating`]). A window in a group floats or tiles
    /// with its group (a group is one tile), unless `alone`: then it is
    /// taken out of its group first, in the same turn (the window menu's
    /// Float Window; Float Window Group is without).
    SetFloating {
        id: WindowId,
        #[serde(default)]
        floating: Option<bool>,
        #[serde(default)]
        alone: bool,
    },
    /// Every window of app `app_id` floats from now on (`floating: true`,
    /// the window menu's Float Window ▸ Always), or no longer does
    /// (`false`, Unfloat ▸ Always): kept in
    /// `TilingSettings::floating_apps`. Its windows open now let go of
    /// what a hand chose for each (as `SetFloating` with `floating` left
    /// out), so they all go by it at once. Answered `Reply::Ok`.
    SetAppFloating {
        app_id: String,
        floating: bool,
    },
    /// App `app_id`'s new windows open on workspace `workspace` (counting
    /// from 0) of the display they open on, from now on; or (None) as any
    /// app's: kept in `TilingSettings::app_workspaces`. Answered
    /// `Reply::Ok`.
    SetAppWorkspace {
        app_id: String,
        #[serde(default)]
        workspace: Option<u32>,
    },
    /// App `app_id`'s new windows always go to one place from now on, on
    /// whichever display and workspace they open (the window menu's Pin
    /// ▸ Always Main, Always Top Left Quarter); or (None) as any app's:
    /// kept in `TilingSettings::app_pins`. With `window` (the one it was
    /// chosen on), `Pin::Main` pins that one now, as `PinMain`, and
    /// taking `Pin::Main` away lets it go. Answered `Reply::Ok`.
    SetAppPin {
        app_id: String,
        #[serde(default)]
        pin: Option<Pin>,
        #[serde(default)]
        window: Option<WindowId>,
    },
    /// Inject input as if from a device (for automated UI tests).
    Synthetic {
        events: Vec<SyntheticEvent>,
    },
    /// What this connection presses from here on ([`Request::Synthetic`]:
    /// a key, a keysym, a button; not a finger on a touch screen) is
    /// its own: when the connection ends, whatever of it is still down
    /// is let go. No more than 256 at once: one more is refused, not
    /// pressed. What was down already by a hand that owns nothing is
    /// not its own; what another owner had and it pressed is. For
    /// whoever holds input for as long as it lives (a viewer that has
    /// taken control of a screen, the helper that carries a person's keys
    /// to a host's screen): killed with a key down, it left the key down
    /// for good, with nobody to let it go. Not the rule for every
    /// connection: a tool that presses in one connection and lets go in
    /// the next (`tsession down … up`, a drag in steps) keeps what it
    /// holds. An app_server that doesn't know this answers with an
    /// error, and things are as they were.
    OwnInput,
    /// A program may control the computer (olo-portal only: its
    /// RemoteDesktop portal, once the person has said yes): the next
    /// libei connection olo-portal makes to app_server's EIS socket
    /// ([`eis_socket`]) is `session`'s, with only the devices given
    /// ([`remote::KEYBOARD`] | [`remote::POINTER`] | [`remote::TOUCHSCREEN`]).
    /// A grant not taken within 10 s lapses.
    RemoteControl {
        session: String,
        devices: u32,
    },
    /// `session` ended (the program closed it, or the person stopped it):
    /// its libei connections close, and its grant lapses.
    RemoteControlEnd {
        session: String,
    },
    /// Put `text` into the focused field as an input method would (the
    /// emoji picker; any text, not only what a keyboard types). It waits,
    /// a second at most, while the asking program has the keyboard; a
    /// window with no text-input-v3 field gets it as keys.
    InsertText {
        text: String,
    },
    /// Pin the actual keyboard focus to this window without sending any text.
    ScreenFillBegin {
        window: WindowId,
    },
    /// Verify the pinned surface and prepare its Wayland text input.
    ScreenFillReady {
        guard: String,
    },
    /// Dispatch one character to the pinned Wayland text input in this turn.
    ScreenFillChunk {
        guard: String,
        text: screen_fill::SecretText,
    },
    ScreenFillEnd {
        guard: String,
    },
    /// Press `keys` together and let them go (evdev codes, as a keyboard
    /// sends them: through the keyboard profile, so ⌘ is the person's
    /// command key), into whatever has the keyboard once the asking
    /// program hasn't (the command palette, on its way out, doing a text
    /// shortcut in the window it was opened over). It waits a second at
    /// most; the reply comes once they're pressed.
    PressKeys {
        keys: Vec<u32>,
    },
    /// Displays with nothing new rest (look again only when woken, or now
    /// and then) or look every frame: `on`, `off`, or (None) as app_server
    /// has it for its kind of display. Until app_server restarts.
    SetResting {
        #[serde(default)]
        on: Option<bool>,
    },
    /// How app_server has kept up since the last ask ([`Timings`]), and
    /// keep watching for another minute (for tools/dev/perf-fuzz). `quiet`:
    /// without the heartbeat (which wakes app_server every 4 ms), to
    /// measure what it costs.
    Timings {
        #[serde(default)]
        quiet: bool,
    },
    /// For tests only (a test app_server: `OLO_TEST_SEAT`): app_server's
    /// loop held `ms` (at most 2000), as a slow frame or a lock in the GPU
    /// driver holds it. The pointer should keep moving meanwhile (the
    /// input thread: `tools/dev/cursor-thread-check`).
    HoldLoop {
        ms: u32,
    },
    /// How each display keeps up ([`DisplayFrames`]: its frames a second,
    /// the ones presented late, what its frames cost), for Activity
    /// Monitor's Displays. Counted always, at no cost worth measuring.
    Frames,
    /// Log what went into every frame that misses its vblank (`on`), as
    /// a `frames` record in the log: Activity Monitor's "Capture debug
    /// information". Until app_server restarts.
    CaptureDrops {
        on: bool,
    },
    /// The last 120 frames of display `output` that drew the pointer
    /// ([`PointerFrame`]): to measure how evenly it moves.
    PointerTrace {
        output: String,
    },
    Quit,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyntheticEvent {
    /// Move the pointer to global logical coordinates.
    Move { x: f64, y: f64 },
    /// evdev button code (0x110 left, 0x111 right).
    Button { button: u32, pressed: bool },
    /// evdev key code (e.g. 30 = A, 29 = left Ctrl).
    Key { key: u32, pressed: bool },
    /// Scroll by logical pixels, as on a touchpad (0, 0: the fingers lift).
    /// `at_us`: when the fingers were there, on the monotonic clock (as a
    /// pad's kernel time); without it, when app_server reads it.
    Scroll {
        dx: f64,
        dy: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_us: Option<u64>,
    },
    /// What a presence sensor would say (someone there; looking at the
    /// screen, if it says): for tests and agents, as the sensor's own
    /// readings are taken. Not input: it wakes nothing by itself.
    Presence {
        present: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attentive: Option<bool>,
    },
    /// Turn a mouse wheel by whole notches (positive: down / right).
    Wheel {
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
    },
    /// What's on a touchpad, as a pad's report would say (a MacBook pad's
    /// axes, or `pad`'s), with its button down or not: sent on as
    /// [`Event::TouchContacts`] (headless sessions, testing the palm
    /// trainer).
    Contacts {
        contacts: Vec<touchpad::TouchContact>,
        #[serde(default)]
        pad: Option<touchpad::PadAxes>,
        #[serde(default)]
        button: bool,
    },
    /// A finger on a touch screen, at global logical coordinates: down,
    /// moved or lifted (`slot` tells fingers apart). As a real touch is:
    /// touch for an app that takes it, else the pointer with the left
    /// button held. With `window`, `x`, `y` are in that window's content
    /// (as a screen share of the window counts them).
    Touch {
        #[serde(default)]
        slot: u32,
        phase: TouchPhase,
        #[serde(default)]
        x: f64,
        #[serde(default)]
        y: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<WindowId>,
    },
    /// Move the pointer by logical pixels (as a mouse moves it, kept on
    /// the screens).
    MoveBy { dx: f64, dy: f64 },
    /// Move the pointer to a point in a window's content, logical (as a
    /// screen share of the window counts them); nothing if it isn't shown.
    MoveOn { window: WindowId, x: f64, y: f64 },
    /// Press or let go of `button` (as [`Self::Button`]) only where the
    /// pointer is over window `window`: its content, a menu of its, its
    /// tab or frame. Over anything else there (another window in front
    /// of it, Deskbar, a notification) nothing is pressed, and the
    /// request answers an error saying what is there. So a click on a
    /// window by name, at a point its own tree gave, can't go to the
    /// window in front of it (Astra's review, 2026-11-28: "the front
    /// button receives the click and the result names the rear match").
    /// An app_server from before it refuses the request whole.
    ButtonOn { window: WindowId, button: u32, pressed: bool },
    /// A touchpad's swipe of `fingers` fingers, `dx`, `dy` points in all,
    /// begun, moved and ended at once, as [`Self::SwipeBegin`],
    /// [`Self::SwipeMove`] and [`Self::SwipeEnd`] would make it. app_server
    /// keeps the swipes it uses: sideways with the fingers Preferences ▸
    /// Touchpad & Mouse gives workspaces (four unless set to three), the
    /// workspace going to the next one when `dx` is more than 200 points
    /// to the left (half of app_server's `swipe::WORKSPACE_TRAVEL`), to
    /// the one before when it is more than 200 to the right (the other
    /// way round with `TouchpadSettings::natural_swipe` off); three
    /// fingers up (`dy` negative) open the Overview, down close it. Every
    /// other swipe goes to the window under the pointer (pointer-gestures'
    /// swipe): a kit window takes one of three fingers or more to the
    /// right as Back, to the left as Forward. Slow: it lands where `dx`,
    /// `dy` leave it, never as a flick. An app_server from before it
    /// refuses the request whole.
    Swipe { fingers: u32, dx: f64, dy: f64 },
    /// Fingers put down on the touchpad to swipe: what the swipe is for
    /// is decided once they have moved a little ([`Self::SwipeMove`]).
    /// A swipe already going on ends first, cancelled. An app_server from
    /// before it refuses the request whole.
    SwipeBegin { fingers: u32 },
    /// The swipe's fingers moved by `dx`, `dy` points, `ms` milliseconds
    /// after the swipe's last event (100 unless given): a workspace being
    /// switched follows them, as the Overview being opened or closed does.
    /// A synthetic swipe keeps this time of its own, however fast the
    /// requests come, so its speed is exactly what they say. Nothing
    /// without a swipe begun.
    SwipeMove {
        dx: f64,
        dy: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ms: Option<u32>,
    },
    /// The swipe's fingers lifted, `ms` milliseconds after its last event
    /// (100 unless given, fingers that rested): a workspace being switched
    /// settles on the nearer of the two showing, the Overview opens or
    /// closes as it is more or less than half out. Fingers lifted less
    /// than 100 ms after a move (libinput sends none while they lift one
    /// by one) and moving fast (0.3 points a millisecond or more) carry on
    /// as momentum scrolling glides, and it lands where they would have
    /// come to rest: a flick. `cancelled`: the swipe called off, not
    /// lifted: a workspace being switched goes back to where it was, the
    /// Overview goes back out or away as it was when the swipe began, with
    /// no flick, and a window's is sent as called off. (A touchpad's own
    /// call-off, as its fingers lift one by one, is a lift.) A connection
    /// that owns its input (`Request::OwnInput`) and goes with a swipe
    /// begun calls it off so. Nothing without a swipe begun.
    SwipeEnd {
        #[serde(default)]
        cancelled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ms: Option<u32>,
    },
    /// Press or let go of the key that types `keysym` (an XKB keysym) on
    /// the keyboard's layout, with Shift (or AltGr) as that takes; one
    /// the layout has no key for is typed as it's pressed.
    Keysym { keysym: u32, pressed: bool },
}

/// Remote control ([`Request::RemoteControl`]): the devices, as the
/// RemoteDesktop portal counts them.
pub mod remote {
    pub const KEYBOARD: u32 = 1;
    pub const POINTER: u32 = 2;
    pub const TOUCHSCREEN: u32 = 4;
}

/// app_server's socket for libei connections (remote control, through
/// olo-portal only) on display `display`, in `runtime` (XDG_RUNTIME_DIR).
pub fn eis_socket(runtime: &std::path::Path, display: &str) -> std::path::PathBuf {
    runtime.join(format!("olo-{display}-eis"))
}

/// What a finger on a touch screen did ([`SyntheticEvent::Touch`]).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Down,
    Motion,
    Up,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Ok,
    TabMenu {
        menu: TabMenu,
    },
    ScreenFillStarted {
        guard: String,
    },
    ScreenFillReady {
        ready: bool,
    },
    ScreenFillDispatched,
    ScreenFillRefused {
        reason: screen_fill::Refusal,
    },
    /// [`Request::HeldModifiers`]: the keys as pressed (Super is `logo`).
    HeldModifiers {
        ctrl: bool,
        alt: bool,
        shift: bool,
        logo: bool,
    },
    Pong {
        version: String,
    },
    Error {
        message: String,
    },
    ActivationToken {
        token: String,
    },
    LaunchActivationToken {
        token: String,
        display: String,
    },
    Windows {
        windows: Vec<WindowInfo>,
    },
    /// The programs announced ([`Request::ListApps`]), in the order they
    /// announced.
    Apps {
        apps: Vec<AppInfo>,
    },
    PaletteContext {
        windows: Vec<WindowInfo>,
        output: Option<String>,
    },
    /// Each layer surface (Deskbar's, the desktop's, a banner…): the
    /// process it's of (behind olo-wlproxy too) and its namespace.
    LayerClients {
        clients: Vec<(i32, String)>,
    },
    /// How many workspaces each display has, the one showing on the
    /// active display (`current`), and each display's (`displays`).
    Workspaces {
        current: u32,
        count: u32,
        #[serde(default)]
        displays: Vec<DisplayWorkspace>,
    },
    /// The last window arrangement (Cascade, Tile All, Move to Workspace
    /// 2…): its name for Undo, or for Redo once undone (None: nothing).
    ArrangementUndo {
        undo: Option<String>,
        redo: Option<String>,
    },
    Outputs {
        outputs: Vec<OutputInfo>,
    },
    /// [`Request::PointerDisplay`]: the display's connector (None: no
    /// display yet).
    Display {
        name: Option<String>,
    },
    InputDevices {
        devices: Vec<touchpad::InputDeviceInfo>,
    },
    Keyboards {
        names: Vec<String>,
        /// Those with Apple's top row (a Magic Keyboard's, a MacBook's
        /// own on Apple silicon): media keys first, F1–F12 with Fn, and a
        /// Globe key (`KeyboardSettings::fkeys_first`, `globe_emoji`).
        #[serde(default)]
        fn_row: Vec<String>,
        /// app_server recognizes an ASUS laptop keyboard by name and USB vendor.
        #[serde(default)]
        asus_display_key: bool,
    },
    Gpus {
        gpus: Vec<GpuInfo>,
    },
    Settings {
        settings: Settings,
    },
    /// One row per active key, with its command's name.
    CommandKeys {
        keys: Vec<(String, String)>,
    },
    /// [`Request::Commands`]' answer.
    Commands {
        commands: Vec<shortcuts::CommandShortcut>,
    },
    /// [`Request::Looks`]' answer: the themes in Preferences' order, the
    /// icon sets a theme can be given, the colours of one that can be
    /// changed (`appearance.custom`'s keys), and the palette in use.
    Looks {
        themes: Vec<LookInfo>,
        #[serde(default)]
        icon_sets: Vec<IconSetInfo>,
        #[serde(default)]
        roles: Vec<RoleInfo>,
        palette: olo_theme::Palette,
    },
    Palette {
        palette: olo_theme::Palette,
    },
    /// The keyboard hints showing now (none when they're off).
    Hints {
        hints: Vec<HintInfo>,
    },
    /// [`Request::Accents`]'s answer: none while no letter's accents
    /// show.
    Accents {
        accents: Option<AccentsInfo>,
    },
    /// [`Request::Overview`]'s answer.
    Overview {
        overview: OverviewInfo,
    },
    /// [`Request::Snap`]'s answer.
    Snap {
        snap: SnapInfo,
    },
    /// [`Request::Chord`]'s answer.
    Chord {
        chord: ChordInfo,
    },
    /// [`Request::Arrangement`]'s answer: the display's connector, the
    /// area tiling uses (global logical pixels: the display less Deskbar
    /// and the margins), and its windows on this workspace, front first.
    Arrangement {
        output: String,
        area: Frame,
        windows: Vec<WindowInfo>,
    },
    /// [`Request::UsableAreas`]'s answer: each display's room for windows.
    UsableAreas {
        areas: Vec<UsableArea>,
    },
    /// [`Request::AutoTiling`]'s answer: each display, on the workspace
    /// asked about (`workspace`: the active display's showing if none was).
    AutoTiling {
        workspace: u32,
        displays: Vec<AutoTilingInfo>,
    },
    /// [`Request::WindowingMode`]'s answer: each display, as AutoTiling's.
    WindowingMode {
        workspace: u32,
        displays: Vec<WindowingModeInfo>,
    },
    Power {
        status: PowerStatus,
    },
    /// After [`Request::GrabKeys`]: the ids whose keys weren't taken.
    KeysGrabbed {
        refused: Vec<String>,
    },
    /// [`Request::AutoApproveSecret`]'s answer.
    Secret {
        password: String,
    },
    Timings {
        timings: Timings,
    },
    /// [`Request::Frames`]: each display, the pointer's reports, and
    /// whether drops are captured.
    Frames {
        displays: Vec<DisplayFrames>,
        capture: bool,
        #[serde(default)]
        pointer: PointerHealth,
        #[serde(default)]
        touch: TouchHealth,
        #[serde(default)]
        inputs: InputActivity,
        /// The last wheel notch, as it came and as it was sent on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wheel: Option<WheelNotch>,
    },
    PointerTrace {
        frames: Vec<PointerFrame>,
    },
    Event {
        event: Event,
    },
}

/// [`Request::Timings`]'s answer: how app_server kept up since the last
/// ask. Durations in microseconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Timings {
    /// Each display's frames.
    pub outputs: Vec<FrameTimings>,
    /// Beats of a heartbeat that runs while anyone is watching, and the
    /// latest one came past when it was due: whatever blocks app_server's
    /// event loop (a slow request, input handler or commit) shows here.
    pub beats: u32,
    pub latest_beat_us: u64,
    /// The slowest thing app_server did between beats (what it was, how
    /// long it took): a request ("request run_shortcut"), an input event,
    /// clients' requests (their commits among them), or the "tick" after
    /// each turn of the loop; to tell what made a beat late.
    pub slowest: Option<(String, u64)>,
    /// What the loop spent its time on, by part ("pre_repaint", "tick",
    /// "commit", …): how often, in all and the slowest, to find where the
    /// CPU goes.
    #[serde(default)]
    pub phases: Vec<PhaseTimings>,
    /// The last keys and clicks followed to the display, oldest first
    /// (kept always, not only while someone watches): what the person
    /// felt, and where each one's time went.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub felt: Vec<FeltTaken>,
}

/// A key or a click from the device to the screen ([`Timings::felt`];
/// app_server's `felt`). Microseconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FeltTaken {
    /// "key" or "click".
    pub what: String,
    /// The program's app id.
    pub app: String,
    /// From the device's stamp to app_server handing it to the program
    /// (None: the event carried no stamp of the device's).
    #[serde(default)]
    pub to_here_us: Option<u64>,
    /// Until the program next handed in a drawing.
    pub to_draw_us: u64,
    /// Until the frame with that drawing was on the display.
    pub to_show_us: u64,
}

/// One part of app_server's loop ([`Timings::phases`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PhaseTimings {
    pub name: String,
    pub count: u32,
    pub total_us: u64,
    pub slowest_us: u64,
}

/// How one display keeps up ([`Request::Frames`]): what app_server
/// counts at every vblank and frame, always. Times in microseconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DisplayFrames {
    pub output: String,
    /// The mode's refresh rate, in millihertz (59 940 for 59.94 Hz).
    pub refresh_mhz: u32,
    /// Frames presented in the last second. A display with nothing new
    /// presents none (it rests), so 0 on an idle display is right.
    pub fps: f64,
    /// Frames presented since app_server started, and of them the ones
    /// presented a vblank or more after the one they were drawn for
    /// (dropped: whoever watched saw the one before held a frame longer).
    pub frames: u64,
    pub late: u64,
    /// Late ones in the last minute.
    pub late_minute: u32,
    /// What its last frames cost app_server to draw (CPU, from gathering
    /// what shows to handing the frame to the GPU), over the last 120.
    pub render_min_us: u64,
    pub render_p50_us: u64,
    pub render_p95_us: u64,
    pub render_max_us: u64,
    /// How much of a frame's time is kept for drawing (`budget`), and so
    /// how long after a vblank the next frame starts (`delay`): the
    /// pacing's current choice (app_server frames.rs).
    pub budget_us: u64,
    pub delay_us: u64,
    /// The pointer is on a plane of the display's own, so moving it
    /// draws nothing.
    pub cursor_plane: bool,
    /// What the last frame's elements came to: how many went straight
    /// to a plane of their own (nothing drawn for them) and how many had
    /// to be drawn, with why ("1 on a plane; 6 drawn (1 overlaps, …)").
    #[serde(default)]
    pub scanout: String,
    /// Resting: nothing new, looking only now and then.
    pub resting: bool,
}

/// What the person did with each kind of input in the last minute
/// ([`Reply::Frames`]): clicks, scrolls, gestures begun and keys pressed
/// (how many, never which).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InputActivity {
    pub clicks_minute: u32,
    pub scrolls_minute: u32,
    pub gestures_minute: u32,
    pub keys_minute: u32,
}

/// The last wheel notch (or tilt) as app_server got it and sent it on
/// ([`Reply::Frames`]): the vertical (else horizontal) value and 120ths
/// libinput reported, the speed applied (`Settings::wheel_speed`), and
/// what the program under the pointer was sent, by what draws it
/// ("chromium", "olo", "gtk3", "gtk4", "as given"); how long ago.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WheelNotch {
    pub value: f64,
    pub v120: i32,
    pub speed: f64,
    pub sent_value: f64,
    pub sent_v120: i32,
    pub toolkit: String,
    pub ago_ms: u64,
}

/// The pointer's reports as app_server gets them ([`Reply::Frames`]):
/// how many a second, gaps between reports within a run of motion (over
/// 5 ms; a receiver asleep or dropping packets), the longest in the
/// last minute, and the device's usual interval (1 ms for a 1 kHz mouse).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PointerHealth {
    pub reports_second: u32,
    pub gaps_minute: u32,
    pub longest_gap_us: u64,
    pub interval_us: u64,
}

/// The touchpad's reports as app_server gets them ([`Reply::Frames`]),
/// through libinput and Olo's touch filter with its palm model: how many
/// a second, and how long one took from the pad to app_server (the
/// kernel's time to its handling: libinput's and the filter's work, and
/// any wait for the main thread, which draws frames too), over the last
/// minute: typically, at the 99th percentile and the longest. And what
/// judges palms, and the main thread's scheduling: it reads the pad.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TouchHealth {
    pub reports_second: u32,
    /// The reports the latencies are of (the last minute's).
    pub reports_minute: u32,
    pub latency_p50_us: u64,
    pub latency_p99_us: u64,
    pub latency_max_us: u64,
    /// Olo's touch filter is in libinput, and with it the person's
    /// trained palm model.
    pub filter: bool,
    pub model: bool,
    /// The model's training (`touchpad::PalmModel`): when (seconds since
    /// the epoch), from how many contacts, and on those kept back the
    /// share of palms it caught and of fingers it took for palms.
    pub trained: u64,
    pub contacts: u32,
    pub palms_caught: f32,
    pub fingers_lost: f32,
    /// app_server's main thread: its nice, whether it's realtime, and its
    /// minimum utilisation (of 1024: a fast core at a high clock).
    pub nice: i32,
    pub realtime: bool,
    pub util_min: u32,
}

/// One frame that drew the pointer ([`Request::PointerTrace`]): the
/// vblank it was for, where the pointer really was and where it was
/// drawn (`cursor::Track`), and the last report's age at that vblank and
/// interval from the one before. Times in microseconds of the input
/// clock, positions logical.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PointerFrame {
    pub vblank_us: u64,
    pub real: (f64, f64),
    pub drawn: (f64, f64),
    pub report_age_us: i64,
    pub report_interval_us: u64,
}

/// How long one display's frames took to draw: from gathering what is on
/// it to handing the frame over.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FrameTimings {
    pub output: String,
    pub frames: u32,
    pub slowest_us: u64,
    pub total_us: u64,
}

/// The kinds of [`Event`] a connection can ask for
/// ([`Request::SubscribeTo`]), so a program wakes only for what it uses.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// [`Event::WindowsChanged`]: every window, whenever anything about
    /// any of them changes (a title too).
    Windows,
    /// Window positions on all workspaces, including parked windows.
    WorkspaceMap,
    /// [`Event::WindowsChanged`] with only the connection's own process's
    /// windows, and only when where they are changes (workspace, display,
    /// hidden, behind another in its group): not their titles or sizes.
    OwnWindows,
    /// [`Event::WindowsChanged`] with only the focused window (none when
    /// nothing is), when another window gets the focus.
    Focus,
    Workspace,
    Settings,
    Outputs,
    Power,
    /// [`Event::ArrangementUndoChanged`].
    ArrangementUndo,
    ShortcutRecorded,
    /// [`Event::InputDevicesChanged`].
    InputDevices,
    /// [`Event::Painted`]: only when asked for by name (not with
    /// [`Request::Subscribe`]), as it comes as often as frames do.
    Painted,
    /// [`Event::TouchContacts`]: only by name, as it comes with each of
    /// the pad's reports (Preferences' palm trainer).
    TouchContacts,
    /// [`Event::PowerButton`]: only by name (Deskbar's), so a program
    /// from before it, subscribed to all, never meets it.
    PowerButton,
    /// [`Event::Chord`]: only by name (the palette's, which shows what
    /// a group begun can be finished with).
    Chord,
    /// [`Event::UsableAreasChanged`]: only by name (the kit's, for the
    /// windows that fit what they show), so a program from before it,
    /// subscribed to all, never meets it.
    UsableAreas,
    /// [`Event::AppsChanged`]: only by name (Deskbar's), so a program
    /// from before it, subscribed to all, never meets it.
    Apps,
    /// [`Event::Accents`]: only by name, so a program from before it,
    /// subscribed to all, never meets it.
    Accents,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Event {
    WindowsChanged {
        windows: Vec<WindowInfo>,
    },
    WorkspaceMapChanged {
        output: String,
        /// Zero retires the map, including any drag started on it.
        revision: u64,
        windows: Vec<WorkspaceMapWindow>,
    },
    /// A display switched workspace, another display became the active
    /// one, or the count changed: as [`Reply::Workspaces`].
    WorkspaceChanged {
        current: u32,
        count: u32,
        #[serde(default)]
        displays: Vec<DisplayWorkspace>,
    },
    SettingsChanged {
        settings: Settings,
    },
    OutputsChanged {
        outputs: Vec<OutputInfo>,
    },
    /// Caffeinated, display asleep, brightness or app inhibitors changed.
    PowerChanged {
        status: PowerStatus,
    },
    /// What Undo and Redo Window Arrangement name changed: as
    /// [`Reply::ArrangementUndo`].
    ArrangementUndoChanged {
        undo: Option<String>,
        redo: Option<String>,
    },
    /// The key pressed after [`Request::RecordShortcut`], as a [`Chord`]
    /// ("Shift+Cmd+Left"); "" for Backspace or Delete alone (no keys);
    /// None if it was cancelled (Escape alone, or nothing for a while).
    ShortcutRecorded {
        keys: Option<String>,
    },
    /// A pointing device came or went: every one now, as
    /// [`Reply::InputDevices`].
    InputDevicesChanged {
        devices: Vec<touchpad::InputDeviceInfo>,
    },
    /// The first chord of a group of shortcuts went down and waits for
    /// its second (`first`, as profiles write it: "Ctrl+Alt+Cmd+Z"), or
    /// the group waits no more (None: picked from, or let go of).
    Chord {
        first: Option<String>,
    },
    /// A held letter's accents came up, the one chosen among them
    /// changed, or they went (None: one was picked, or the panel was
    /// closed).
    Accents {
        accents: Option<AccentsInfo>,
    },
    /// Where windows go on the displays changed (Deskbar folded away or
    /// came back, a display came, went or was set another way): each
    /// display's room now, as [`Reply::UsableAreas`]. Only to those who
    /// ask for it by name ([`EventKind::UsableAreas`]).
    UsableAreasChanged {
        areas: Vec<UsableArea>,
    },
    /// A program announced itself ([`Request::Announce`]) or its
    /// connection closed: every announced program now, as
    /// [`Reply::Apps`]. Only to those who ask for it by name
    /// ([`EventKind::Apps`]).
    AppsChanged {
        apps: Vec<AppInfo>,
    },
    /// [`Request::QuitApp`] asked this program to quit (sent only to the
    /// connection that announced it).
    QuitRequested,
    /// A key taken with [`Request::GrabKeys`] went down or up (sent only
    /// to the connection that took it).
    KeyGrab {
        id: String,
        pressed: bool,
    },
    /// A display drew a frame with something new on it: what a
    /// screenshot shows has changed (headless screens: Agent Screens'
    /// watchers take a picture then, not on a timer).
    Painted {
        output: String,
    },
    /// What's on a touchpad now, as the pad reports it (each contact's
    /// place, size and pressure), after each of its reports while
    /// anyone asks: the palm trainer's live view and its samples.
    TouchContacts {
        pad: touchpad::PadAxes,
        time_us: u64,
        contacts: Vec<touchpad::TouchContact>,
        /// Microseconds since a key was last pressed (palms rest while
        /// typing); u64::MAX if none was.
        #[serde(default = "no_key")]
        since_key_us: u64,
        /// The pad's button is down (a ThinkPad's click: its pressure is
        /// the click's force, not a press of its own).
        #[serde(default)]
        button: bool,
    },
    /// The built-in power button did `action` (pressed, or held for its
    /// seconds): Deskbar asks first for the "Asking First" ones; the rest
    /// app_server has done. `done`: false where app_server only says it
    /// (a headless session never restarts the computer).
    PowerButton {
        action: power_button::PowerAction,
        #[serde(default)]
        done: bool,
    },
}

fn no_key() -> u64 {
    u64::MAX
}

impl Event {
    /// Its kind, for subscriptions (a key grab goes only to the connection
    /// that took the keys).
    pub fn kind(&self) -> Option<EventKind> {
        Some(match self {
            Event::WindowsChanged { .. } => EventKind::Windows,
            Event::WorkspaceMapChanged { .. } => EventKind::WorkspaceMap,
            Event::WorkspaceChanged { .. } => EventKind::Workspace,
            Event::SettingsChanged { .. } => EventKind::Settings,
            Event::OutputsChanged { .. } => EventKind::Outputs,
            Event::PowerChanged { .. } => EventKind::Power,
            Event::ArrangementUndoChanged { .. } => EventKind::ArrangementUndo,
            Event::ShortcutRecorded { .. } => EventKind::ShortcutRecorded,
            Event::Painted { .. } => EventKind::Painted,
            Event::TouchContacts { .. } => EventKind::TouchContacts,
            Event::InputDevicesChanged { .. } => EventKind::InputDevices,
            Event::PowerButton { .. } => EventKind::PowerButton,
            Event::Chord { .. } => EventKind::Chord,
            Event::Accents { .. } => EventKind::Accents,
            Event::UsableAreasChanged { .. } => EventKind::UsableAreas,
            Event::AppsChanged { .. } => EventKind::Apps,
            Event::KeyGrab { .. } | Event::QuitRequested => return None,
        })
    }
}

/// What app_server's power management is doing now.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PowerStatus {
    pub policy: power_mode::State,
    pub caffeinated: bool,
    /// Seconds since the last input (or since something kept us awake).
    pub idle_seconds: u64,
    /// The displays are off for idleness.
    pub display_asleep: bool,
    /// Apps asking to stay awake (video players, presentations).
    pub app_inhibitors: u32,
    /// The built-in display's backlight, 0.0–1.0, if there is one.
    pub brightness: Option<f32>,
    /// The built-in display is switched off: its brightness is at the
    /// bottom (the next step up brings it back).
    #[serde(default)]
    pub panel_off: bool,
    /// The screen saver is running.
    #[serde(default)]
    pub screen_saver: bool,
    /// Caffeinated for a set time: when it ends (seconds since the epoch).
    pub caffeinated_until: Option<u64>,
    /// Caffeinated with the lid closed too.
    pub caffeinated_lid: bool,
    /// The keyboard's backlight, 0.0–1.0, if it has one.
    pub keyboard_backlight: Option<f32>,
    /// The screen is locked.
    #[serde(default)]
    pub locked: bool,
    /// Olo Rescue is on ([`Request::Rescue`]).
    #[serde(default)]
    pub rescue: bool,
    /// Requests are approved without asking until then (seconds since
    /// the epoch; [`Request::SetAutoApprove`]).
    #[serde(default)]
    pub auto_approve_until: Option<u64>,
    /// Only on the PowerChanged event that tells Deskbar why approval
    /// ended. A later status query must not repeat the notification.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_approve_rejected: bool,
    /// The built-in display is dimmed: the person looked away
    /// (`PowerSettings::dim_when_looking_away`).
    #[serde(default)]
    pub dimmed: bool,
}

/// The way a window is zoomed alone (`WindowInfo::zoomed_along`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ZoomAxis {
    Vertical,
    Horizontal,
}

/// A program that announced itself ([`Request::Announce`]): one of
/// Olo's apps that can run with no windows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppInfo {
    /// Its app id, as its windows have it (`olo.mail`).
    pub app_id: String,
    /// Its process, where app_server could tell (`SO_PEERCRED`).
    pub pid: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub app_id: String,
    /// The app's latest title, even when the window has a custom name.
    pub title: String,
    /// The name chosen with [`Request::RenameWindow`]. Absent when the title follows the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The original emoji sequence, independent of the name and installed fonts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    pub pid: Option<i32>,
    pub workspace: u32,
    pub minimized: bool,
    pub focused: bool,
    /// Twitcher (⌘Tab, ⌥Tab, ⌘\`) is on it, while its keys are held:
    /// Deskbar highlights its application.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chosen: bool,
    /// Rolled up to just its tab.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rolled: bool,
    /// Kept above the others ([`Request::SetOnTop`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_top: bool,
    /// On every workspace of its display, as BeOS's `B_ALL_WORKSPACES`
    /// and i3's sticky windows (the `all-workspaces` shortcut): it floats,
    /// and `workspace` is the one showing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_workspaces: bool,
    /// In the scratchpad, as i3's and sway's (`to-scratchpad`): it
    /// floats, hidden (`minimized`) until `scratchpad` shows it over the
    /// active workspace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scratch: bool,
    /// Full screen, as its app asked: its display's whole area, over the
    /// rest (`frame` is that area; a tile or zoomed window keeps its tile
    /// for when it isn't).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fullscreen: bool,
    /// Behind the window Focus mode shows on its display
    /// ([`WindowingMode::Focus`]): not drawn until it is activated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub covered: bool,
    /// Zoomed (its zoom box's state): filling the tiling area until it is
    /// zoomed again or restored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zoomed: bool,
    /// Zoomed one way only (Zoom Vertically, Zoom Horizontally): its
    /// height, or width, held to the tiling area's, the other its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoomed_along: Option<ZoomAxis>,
    /// Its program keeps it through a window server restart (an upgrade):
    /// Olo's own apps, and Wayland programs that came through
    /// olo-wlproxy.
    #[serde(default)]
    pub kept: bool,
    /// The group it is in on screen, sharing a frame with the others with
    /// this number, each its own tab along the top. An app's windows are
    /// grouped by themselves; any window can be put in a group or taken
    /// out by hand (⌘-dragging its tab, [`Request::GroupWindow`],
    /// [`Request::UngroupWindow`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u64>,
    /// It can be put in a group: a document window, not a dialog, a
    /// fixed-size panel or fullscreen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub groupable: bool,
    /// In a tile: auto-tiled, or tiled by a command or Tile All (dragging
    /// its edges drags its neighbours').
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tiled: bool,
    /// Its tile's part of its display's tiling area, as fractions (x, y,
    /// width, height) of it, while tiled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<[f32; 4]>,
    /// It floats over auto-tiled windows rather than being tiled: a
    /// dialog, an alert, a fixed-size window, one tagged `floating`
    /// (xdg-toplevel-tag), one of an app that floats always
    /// (`TilingSettings::floating_apps`), or one floated by hand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub floating: bool,
    /// Floated (true) or tiled (false) by hand
    /// ([`Request::SetFloating`]), over what app_server would judge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub float: Option<bool>,
    /// It floats whatever is asked: a dialog that names its window, an
    /// app's alert (over all its windows), picture in picture. It belongs
    /// over those, so it's never a tile ([`Request::SetFloating`] leaves
    /// it as it is).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub floats_always: bool,
    /// The main window of its display's tiles, auto-tiled in Main and
    /// Stack ([`TilingLayout::MainAndStack`], `Request::MakeMain`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main: bool,
    /// The main window, pinned: windows that open leave it its place
    /// (`Request::PinMain`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main_pinned: bool,
    /// In auto-tiling mode, the screen slot this window is locked into
    /// (`Request::LockSlot`, or chosen via a drag-guide key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_slot: Option<Tile>,
    /// The display it is on (its connector), or was on while hidden or
    /// on another workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Its tab's place in its group, from the left ([`Request::MoveTab`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<u32>,
    /// A tab behind another in its group: not on screen (it draws
    /// nothing) till it comes to the front.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub behind: bool,
    /// Where it is on screen, tab and border included (global logical
    /// pixels), while it is on screen. [`Reply::Windows`] and
    /// [`Reply::PaletteContext`] include it. [`Event::WindowsChanged`]
    /// omits it so dragging a window doesn't send an event every frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    /// Where what the app draws is (inside the tab and border), likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Frame>,
    /// The smallest its frame can be (its app's least size, with the tab
    /// and border): a group is no smaller than its biggest member's.
    /// Likewise only while it is on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub least: Option<[i32; 2]>,
    /// Its tab (to click, or ⌘-drag along its group or to another),
    /// likewise; none for a window without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_frame: Option<Frame>,
    /// Its open popups (menus, dropdowns, tooltips), submenus after the
    /// menus they open from, likewise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub popups: Vec<Frame>,
    /// The window's first buffer or requested size is still due, it is
    /// gliding, or a tiling round still has to move it. Only set while
    /// the window is on screen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub settling: bool,
    /// Its place in the stack of the windows on screen, every display's,
    /// 0 the front one (so a window is in front on its display when none
    /// there has a smaller one). Likewise only while it is on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<u32>,
    /// Glowing as a new window (Preferences ▸ Appearance).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub glowing: bool,
    /// Something unread in it, its tab's red dot showing
    /// ([`Request::SetWindowUnread`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
    /// Its surface as its program knows it (the `wl_surface`'s object id
    /// on the program's own connection), for a program to tell which of
    /// its windows this is: Olo's kit knows so which of an app's windows
    /// are on the workspace showing. (A program behind olo-wlproxy knows
    /// its surface by another id.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<u32>,
}

/// A rectangle in global logical pixels.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Frame {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A window's place for a workspace map, in global logical pixels.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceMapWindow {
    pub id: WindowId,
    pub workspace: u32,
    pub frame: Frame,
    pub all_workspaces: bool,
}

/// What hides a window from a person: the `hidden` enum of Olo's
/// Wayland protocol `olo_surface_sight_v1`
/// (crates/interface/protocols/olo-surface-sight-v1.xml), in its order.
/// app_server works it out; the kit hands it to apps.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Hidden {
    /// app_server shows no window with this surface now.
    NoWindow,
    /// The window hasn't drawn its first frame yet, or the frame didn't
    /// draw it.
    NotDrawn,
    Minimized,
    /// Rolled up to its tab.
    Rolled,
    /// On a workspace no display shows, or in the scratchpad.
    Away,
    /// Another tab of its group is in front.
    BehindTab,
    /// Another window, a panel, a menu (another window's, a panel's or
    /// the desktop's) or Focus mode's window is over it.
    Covered,
    /// The overview, Twitcher, keyboard hints or the upgrade's veil is
    /// drawn over the windows.
    Overlay,
    /// Some of its content is off its display.
    OffScreen,
    /// Its display is off or asleep.
    ScreenOff,
    ScreenSaver,
    Locked,
    /// The display it was seen on was disconnected.
    Disconnected,
    /// It moved to another display after it was shown.
    Moved,
}

/// Where windows go on a display (`Reply::UsableAreas`), in the
/// desktop's points: all of it but Deskbar (beside it and its gap;
/// folded away, it takes none) and the panels' zones.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsableArea {
    /// The display's connector.
    pub output: String,
    pub area: Frame,
    /// Space between panels in desktop coordinates, including the
    /// column below or above a corner Deskbar. Older servers omit it.
    #[serde(default)]
    pub free: Option<Frame>,
}

/// Whether auto-tiling is on for a display (its connector).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutoTilingInfo {
    pub output: String,
    pub on: bool,
    /// The workspace it is about (the display's showing, unless asked).
    #[serde(default)]
    pub workspace: u32,
}

/// A display's (its connector) windowing mode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowingModeInfo {
    pub output: String,
    pub mode: WindowingMode,
    /// The workspace it is about (the display's showing, unless asked).
    #[serde(default)]
    pub workspace: u32,
    /// How auto-tiling lays its windows out on that workspace there
    /// (`TilingSettings::layout_of`, `Request::SetTilingLayout`), and, in
    /// Main and Stack, where the main window goes there
    /// (`TilingSettings::main_place_of`, `Request::SetMainPlace`) and
    /// which window is it.
    #[serde(default)]
    pub layout: TilingLayout,
    #[serde(default = "default_main_place")]
    pub main_place: Tile,
    /// How many main windows Main and Stack has there
    /// (`TilingSettings::main_count_of`, `Request::SetMainCount`).
    #[serde(default = "one")]
    pub main_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<WindowId>,
    /// The main window before it, still a tile there: the one Swap with
    /// Previous Main (`Request::SwapMain`) makes main again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_main: Option<WindowId>,
    /// The main window is pinned (`Request::PinMain`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main_pinned: bool,
}

fn one() -> u32 {
    1
}

fn default_main_place() -> Tile {
    TilingSettings::default().main_place
}

/// The workspace a display (its connector) shows. Each display has its
/// own workspaces, as many as `Settings::workspace_count`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DisplayWorkspace {
    pub output: String,
    pub current: u32,
    /// The active display (the focused window's, else the one last
    /// used): its workspace showing is "this workspace", where a window
    /// opened or launched goes. `WorkspaceChanged` is sent when it
    /// changes too.
    #[serde(default)]
    pub active: bool,
}

/// Where [`Request::Arrange`] puts a window: fractions (0–1) of the
/// tiling area, from its top left.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Placement {
    pub id: WindowId,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// How [`Request::Screenshot`] writes its picture.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    #[default]
    Png,
    /// Width and height (little-endian u32 each), then the rows of
    /// straight (not premultiplied) RGBA, top first: no encoding, for a
    /// live view.
    Rgba,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    /// millihertz
    pub refresh: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutputInfo {
    /// The connector ("eDP-1", "DP-2").
    pub name: String,
    /// Where its settings are kept (see [`display_key`]).
    #[serde(default)]
    pub key: String,
    pub make: String,
    pub model: String,
    pub physical_size_mm: (i32, i32),
    pub modes: Vec<Mode>,
    pub current_mode: Option<Mode>,
    pub scale: f64,
    pub position: (i32, i32),
    /// Clockwise rotation in degrees: 0, 90, 180 or 270.
    #[serde(default)]
    pub rotation: u16,
    /// The main display: the desktop lives here.
    #[serde(default)]
    pub main: bool,
    /// The display this one mirrors (its connector), if it does.
    #[serde(default)]
    pub mirror_of: Option<String>,
    /// Switched off and out of the desktop (`OutputConfig::enabled`).
    #[serde(default)]
    pub off: bool,
    /// Dark whatever it's set to: the built-in panel turned down to the
    /// bottom of its brightness. In the desktop still, but nothing on it
    /// can be seen (the lock screen's password box goes elsewhere:
    /// [`password_displays`]).
    #[serde(default)]
    pub dark: bool,
    /// Its brightness, 0–1, when it can be set from here.
    #[serde(default)]
    pub brightness: Option<f32>,
    /// The number it goes by, from the main display: 0 the main one, −1
    /// the one left of it, 1 the one right of it ([`display_number`]).
    /// None with one display, or for a mirror.
    #[serde(default)]
    pub number: Option<i32>,
    /// What kind of panel it is and how Olo draws for it
    /// ([`panels`]).
    #[serde(default)]
    pub panel: Option<panels::Panel>,
    /// Its variable refresh rate: None if it has none, else whether it's
    /// on (`OutputConfig::vrr`).
    #[serde(default)]
    pub vrr: Option<bool>,
    /// What it can show (its EDID). None: it doesn't say.
    #[serde(default)]
    pub color: Option<color::DisplayColor>,
    /// How sRGB's colours are shown on it; None when it's no wider than
    /// sRGB (nothing to choose).
    #[serde(default)]
    pub color_mode: Option<color::ColorMode>,
    /// HDR: None when it can't, else whether it's on.
    #[serde(default)]
    pub hdr: Option<bool>,
    /// SDR's white in HDR, cd/m².
    #[serde(default)]
    pub sdr_nits: f32,
    /// Its HDR waits on a setting at the computer's start (a built-in
    /// panel whose HDR Intel's driver doesn't drive: Olo Doctor offers it).
    #[serde(default)]
    pub hdr_needs_boot: bool,
    /// A touch screen is on it: whether its touches are taken
    /// (`OutputConfig::touch`). None: no touch screen.
    #[serde(default)]
    pub touch: Option<bool>,
    /// Its picture turned as the computer is, in tablet mode
    /// (`OutputConfig::auto_rotate`). None: it can't be (not the built-in
    /// display, two built-in displays, or no accelerometer of its own and
    /// tablet switch).
    #[serde(default)]
    pub auto_rotate: Option<bool>,
    /// Its brightness follows the room's light
    /// (`OutputConfig::auto_brightness`). None: it can't (not the
    /// built-in display, two built-in displays, or no light sensor).
    #[serde(default)]
    pub auto_brightness: Option<bool>,
}

/// The number display `output` (a connector) goes by, from the main
/// display: the main one is D0, the displays left of it (then above)
/// D−1, D−2, …, those right of it D1, D2, …, in their order left to
/// right, then top to bottom. So a number says where a display is, and
/// changes only when the displays are moved about or another is made
/// the main one. None with only one display, which needs no number, and
/// for a mirror (it shows another's picture).
pub fn display_number(outputs: &[OutputInfo], output: &str) -> Option<i32> {
    let mut shown: Vec<&OutputInfo> = outputs.iter().filter(|o| o.in_desktop()).collect();
    if shown.len() < 2 {
        return None;
    }
    shown.sort_by_key(|o| o.position);
    let this = shown.iter().position(|o| o.name == output)?;
    let main = shown.iter().position(|o| o.main).unwrap_or(0);
    Some(this as i32 - main as i32)
}

/// The displays a lock or login screen asks for the password on, best
/// first: the main display, then the rest in `outputs`' order, every
/// display that can be seen before any that is `dark`. Displays out of
/// the desktop (switched off or mirroring another) aren't listed. The
/// screen puts its password box on the first of these it has a window
/// on. For the lock screen, app_server gives that window the keyboard
/// by the same order.
pub fn password_displays(outputs: &[OutputInfo]) -> Vec<String> {
    let mut shown: Vec<&OutputInfo> = outputs.iter().filter(|o| o.in_desktop()).collect();
    shown.sort_by_key(|o| (o.dark, !o.main));
    shown.into_iter().map(|o| o.name.clone()).collect()
}

/// A display's number as shown, "0", "−1" (a minus sign, not a hyphen).
pub fn display_number_text(n: i32) -> String {
    if n < 0 { format!("−{}", -n) } else { n.to_string() }
}

/// A display's label from its number: "D0", "D−1".
pub fn display_label(n: i32) -> String {
    format!("D{}", display_number_text(n))
}

/// Workspace `index`'s name (from 0): "Workspace 2", or on display
/// `display` of several (`display_number`), "D1 Workspace 2" (or "D−1
/// Workspace 2"), as Deskbar, Twitcher and the overview call it.
pub fn workspace_name(display: Option<i32>, index: u32) -> String {
    match display {
        Some(d) => format!("{} Workspace {}", display_label(d), index + 1),
        None => format!("Workspace {}", index + 1),
    }
}

impl OutputInfo {
    /// Part of the desktop, with windows and a Deskbar of its own: not
    /// mirroring another, nor switched off.
    pub fn in_desktop(&self) -> bool {
        self.mirror_of.is_none() && !self.off
    }

    /// What people call this display: "Built-in Display", the monitor's
    /// model, or its connector.
    pub fn display_name(&self) -> String {
        let model = self.model.trim();
        if self.name.starts_with("eDP") || self.name.starts_with("LVDS") {
            "Built-in Display".into()
        } else if !model.is_empty() && model != "Unknown" {
            model.to_owned()
        } else {
            self.name.clone()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OutputConfig {
    pub mode: Option<Mode>,
    pub scale: Option<f64>,
    pub position: Option<(i32, i32)>,
    /// Clockwise degrees: 0, 90, 180 or 270.
    #[serde(default)]
    pub rotation: Option<u16>,
    /// Show another display's picture (its key) instead of extending the
    /// desktop. In `ConfigureOutput`, `Some("")` goes back to extending.
    #[serde(default)]
    pub mirror: Option<String>,
    /// Brightness, 0–1, for a display whose brightness can be set (the
    /// built-in one, a USB-controlled monitor). None: full brightness.
    #[serde(default)]
    pub brightness: Option<f32>,
    /// Corrections to what Olo works out about the panel ([`panels`]):
    /// its colour stripes' order, its technology, how its text is drawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpixel: Option<panels::Subpixel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub technology: Option<panels::Technology>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<panels::TextMode>,
    /// Variable refresh rate (VRR, Adaptive-Sync), for a display that has
    /// it: frames shown as they come within its range (a ThinkPad P1
    /// Gen 9's panel, 40–120 Hz). None: off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vrr: Option<bool>,
    /// How a wide-gamut display shows sRGB's colours. None: accurately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_mode: Option<color::ColorMode>,
    /// High dynamic range, for a display that has it. None: off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<bool>,
    /// SDR's white in HDR, cd/m² (`color::SDR_NITS` unless set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdr_nits: Option<f32>,
    /// Its touch screen's touches taken (a display with one). None: on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touch: Option<bool>,
    /// The built-in display's picture turned as the computer is, in
    /// tablet mode (one with an accelerometer and a tablet switch).
    /// None: on. Set only through `Request::ConfigureOutput`: app_server
    /// keeps its own over a client's copy in `SetSettings`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_rotate: Option<bool>,
    /// Automatic brightness defaults to off. Use
    /// `Request::ConfigureOutput` to change it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_brightness: Option<bool>,
    /// How far above or below the light's own level the person keeps the
    /// brightness (`olo_system::light::bias_for`): set by app_server as
    /// they change it while it follows the light.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light_bias: Option<f32>,
    /// Used at all: `Some(false)` switches the display off and takes it
    /// out of the desktop (its windows go to the others), as a laptop's
    /// screen beside a monitor. Never every display: with none other on,
    /// it is used whatever this says. None: on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl OutputConfig {
    /// These settings, with what they leave unset taken from `other`.
    pub fn or(self, other: &OutputConfig) -> OutputConfig {
        OutputConfig {
            mode: self.mode.or_else(|| other.mode.clone()),
            scale: self.scale.or(other.scale),
            position: self.position.or(other.position),
            rotation: self.rotation.or(other.rotation),
            mirror: self.mirror.or_else(|| other.mirror.clone()),
            brightness: self.brightness.or(other.brightness),
            subpixel: self.subpixel.or(other.subpixel),
            technology: self.technology.or(other.technology),
            text: self.text.or(other.text),
            vrr: self.vrr.or(other.vrr),
            color_mode: self.color_mode.or(other.color_mode),
            hdr: self.hdr.or(other.hdr),
            sdr_nits: self.sdr_nits.or(other.sdr_nits),
            touch: self.touch.or(other.touch),
            auto_rotate: self.auto_rotate.or(other.auto_rotate),
            auto_brightness: self.auto_brightness.or(other.auto_brightness),
            light_bias: self.light_bias.or(other.light_bias),
            enabled: self.enabled.or(other.enabled),
        }
    }
}

/// The rotations a display can have, clockwise degrees.
pub const ROTATIONS: [u16; 4] = [0, 90, 180, 270];

/// A tip's wait where nothing says otherwise (`Settings::tip_delay_ms`),
/// and the longest it may be set to.
pub const TIP_DELAY_MS: u32 = 1000;
pub const TIP_DELAY_MOST_MS: u32 = 3000;

/// Everything Preferences can change live in app_server. Persisted by
/// app_server in `$XDG_CONFIG_HOME/olo/app_server.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub workspace_count: u32,
    /// Per-workspace desktop colour, BeOS-style (Backgrounds/Workspaces prefs).
    pub workspace_colors: Vec<[u8; 3]>,
    /// The wallpaper: `pack:NAME` (the wallpaper pack, which follows dark
    /// mode and each screen's shape) or a picture file; None for just the
    /// workspace colour.
    pub wallpaper: Option<String>,
    pub focus_follows_mouse: bool,
    pub touchpad: TouchpadSettings,
    pub keyboard: KeyboardSettings,
    pub mouse_speed: f64,
    /// How far a mouse wheel's notch scrolls, 1.0 as Olo's apps scroll a
    /// notch (three lines, 48 points): every program alike, Chrome
    /// included, as app_server scales the wheel before it's sent on.
    pub wheel_speed: f64,
    /// How long the pointer rests on something before its tip shows, in
    /// milliseconds, in every program of Olo's (`olo_kit::tip`). One
    /// second, as macOS waits (its `NSInitialToolTipDelay`, by Macworld
    /// and Apple's own forum; nothing of Apple's says so in writing):
    /// Ben, 2026-11-26, "research what the default delay is in macos
    /// and use that as olo's default". It was half a second, fixed.
    pub tip_delay_ms: u32,
    /// Mice with settings of their own, or following their model's
    /// profile, by `mice::key` ("046d:40b1"); the rest follow
    /// `mouse_speed` and `touchpad.mouse_accel_profile`.
    pub mice: std::collections::BTreeMap<String, mice::MouseTuning>,
    /// Font size (logical pixels) used for window tab titles.
    pub tab_font_size: f32,
    /// A tab shows at most this many characters of its window's title,
    /// then an ellipsis.
    pub tab_title_chars: u32,
    /// The red dot of a window's tab, or of a tab in an app (something
    /// unread there), fades out once what it marks has been looked at;
    /// off, it is gone at once (Ben, 2026-12-01: "customize whether we
    /// want the red dots for unread windows/tabs to fade out or not and
    /// also let the fade out seconds be customized"). In Notifications
    /// Preferences; followed by app_server and by every Olo app
    /// ([`Settings::unread_dot_fade`]).
    pub unread_dot_fades: bool,
    /// Over how many seconds it fades.
    pub unread_dot_fade_seconds: u32,
    /// These settings have been read since the dots came to fade over one
    /// second ([`UNREAD_DOT_FADE_SECONDS`]): the five they came with for
    /// their first day, in settings saved then, was nobody's choice, and
    /// is taken for the one once ([`Settings::migrate`]); five chosen
    /// after that stays.
    pub unread_dot_fade_read: bool,
    pub appearance: Appearance,
    /// The language Olo's own words are in ("de", "pt-BR": one of
    /// `olo_kit_base::words::LANGUAGES`; empty: English). Every running
    /// app takes it as it changes.
    pub language: String,
    pub display: DisplaySettings,
    pub power: PowerSettings,
    pub screen_saver: ScreenSaverSettings,
    /// What each corner of the screen does when the pointer comes into it
    /// with Shift held (Preferences ▸ Hot Corners). An older client omits
    /// them when it saves an unrelated setting, and app_server keeps the
    /// ones it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hot_corners: Option<HotCorners>,
    pub clock: ClockSettings,
    /// Before keyboard profiles: app_server's shortcuts changed from
    /// their defaults (read once, into `keyboard.profile`: [`Settings::migrate`]).
    #[serde(skip_serializing)]
    pub shortcuts: Option<ShortcutSettings>,
    pub tiling: TilingSettings,
    pub tracker: TrackerSettings,
    /// Olo's Google Chrome (Preferences ▸ Google Chrome).
    #[serde(default = "ChromeSettings::deserialized_omitted")]
    pub chrome: ChromeSettings,
    /// Browser's own choices. Default Apps decides where links open.
    #[serde(default = "browser::BrowserSettings::omitted")]
    pub browser: browser::BrowserSettings,
    /// OS Updates checks in the background unless turned off. An older
    /// client omits the choice when it saves an unrelated setting.
    #[serde(default)]
    pub check_for_system_updates: Option<bool>,
    /// Camera's settings (Preferences ▸ Camera). An older client omits
    /// them when it saves an unrelated setting.
    #[serde(default)]
    pub camera: CameraSettings,
    #[serde(default = "RexSettings::deserialized_omitted")]
    pub rex: RexSettings,
    /// Screen recordings (Screenshot ▸ Record).
    pub screen_recording: ScreenRecordingSettings,
    /// Video played (Viewer ▸ View ▸ Decode With).
    pub video: VideoSettings,
    /// Olo's start-up sound as a session starts (Preferences ▸ Sound).
    pub startup_sound: bool,
    /// Which start-up sound.
    pub startup_chime: StartupChime,
    /// libinput read, and the pointer moved while app_server's loop is
    /// held, on a thread of its own (Preferences ▸ Performance ▸
    /// Scheduler; `OLO_INPUT_THREAD` 1 or 0 overrides it). Off while it's
    /// tried.
    pub input_thread: bool,
    /// A processor core kept for app_server's loop and input thread,
    /// none of the person's other programs (nor, with Olo Doctor's part,
    /// the system's services) running there (`olo_system::cores`;
    /// Preferences ▸ Performance ▸ Scheduler). On by default.
    pub keep_core: bool,
    #[serde(default = "TerminalSettings::deserialized_omitted")]
    pub terminal: TerminalSettings,
    #[serde(default = "SecuritySettings::deserialized_omitted")]
    pub security: SecuritySettings,
    pub ai: AiSettings,
    /// Deskbar's live widgets (Preferences ▸ Deskbar).
    #[serde(default = "deskbar::DeskbarSettings::deserialized_omitted")]
    pub deskbar: deskbar::DeskbarSettings,
}

/// Preferences ▸ AI: how Olo reaches models, and its AI features.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AiSettings {
    /// Claude models through the Token Pool (its accounts, spent in its
    /// order); off: straight to Anthropic with the saved API key. None is
    /// offered now: OpenAI's always go through the pool.
    pub use_pool: bool,
    /// The emoji picker's ⌘↩: five emoji for a description.
    pub emoji: AiFeature,
    /// The command palette's /ask: an answer, and code to copy.
    pub ask: AiFeature,
    /// Weather's assistant: questions about the forecast, answered from
    /// all of it: Astra 6 through the Token Pool, thinking at Medium by
    /// default (Ben, 2026-11-14: "change the default thinking level for
    /// astra to medium").
    pub weather: AiFeature,
    /// Calendar's assistant: questions about what's on, answered from
    /// the events of the calendars shown; it can point to events and
    /// propose new ones, which the person confirms.
    pub calendar: AiFeature,
    /// Mail's assistant: questions about the mail kept, answered from
    /// its conversations; it can point to conversations and propose
    /// replies and changes, each done only once the person approves it.
    pub mail: AiFeature,
    /// Agent Screens: how much of each screen's history (its actions and
    /// the frames it drew) is kept, in megabytes, and for how many days
    /// (0: for ever).
    pub screen_history_mb: u32,
    pub screen_history_days: u32,
    /// Claude Code, when Olo starts it for a task in a Terminal window
    /// (DiskBackup's Agent Setup): its model and effort.
    pub claude_code: ClaudeCode,
}

/// The model and effort Olo starts Claude Code with (`claude --model
/// MODEL --effort EFFORT`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ClaudeCode {
    /// A model id ([`CLAUDE_MODELS`]).
    pub model: String,
    /// An effort id ([`AI_EFFORTS`]: Claude Code's own levels).
    pub effort: String,
}

impl Default for ClaudeCode {
    /// Ben, 2026-11-08: "default to opus 5.5 on medium".
    fn default() -> Self {
        ClaudeCode { model: CLAUDE_MODELS[0].0.into(), effort: "medium".into() }
    }
}

/// Claude's models Claude Code can be started with: id, name.
pub const CLAUDE_MODELS: &[(&str, &str)] = &[("claude-opus-5-5", "Opus 5.5"), ("claude-sonnet-5-5", "Sonnet 5.5"), ("claude-haiku-5-5", "Haiku 5.5"), ("claude-fable-5-1", "Fable 5.1")];

impl Default for AiSettings {
    fn default() -> Self {
        AiSettings {
            use_pool: true,
            // Asked while the person waits: quick.
            emoji: AiFeature { enabled: true, model: AI_MODELS[0].0.into(), effort: "low".into() },
            // Asked while the person waits too (Ben, 2026-11-07: "defaulting
            // to astra on low").
            ask: AiFeature { enabled: true, model: AI_MODELS[0].0.into(), effort: "low".into() },
            weather: AiFeature { enabled: true, model: AI_MODELS[0].0.into(), effort: "medium".into() },
            calendar: AiFeature { enabled: true, model: AI_MODELS[0].0.into(), effort: "medium".into() },
            mail: AiFeature { enabled: true, model: AI_MODELS[0].0.into(), effort: "medium".into() },
            screen_history_mb: 512,
            screen_history_days: 30,
            claude_code: ClaudeCode::default(),
        }
    }
}

/// One AI feature: whether it is on, and the model and effort it uses.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AiFeature {
    pub enabled: bool,
    /// A model id ([`AI_MODELS`]).
    pub model: String,
    /// How hard it thinks ([`AI_EFFORTS`]).
    pub effort: String,
}

impl Default for AiFeature {
    fn default() -> Self {
        AiFeature { enabled: true, model: AI_MODELS[0].0.into(), effort: "medium".into() }
    }
}

impl AiFeature {
    /// The model it uses: the one chosen, or the default if that isn't
    /// offered any more (a Claude model, chosen before they were dropped).
    pub fn model_id(&self) -> &str {
        AI_MODELS.iter().find(|(id, _)| *id == self.model).map_or(AI_MODELS[0].0, |(id, _)| id)
    }

    /// Its model's name.
    pub fn model_name(&self) -> &str {
        AI_MODELS.iter().find(|(id, _)| *id == self.model_id()).map_or(AI_MODELS[0].1, |(_, name)| name)
    }
}

/// The models AI features can use, the default first: id, name. OpenAI's
/// current ones for Codex, reached through the Token Pool's Codex
/// accounts.
pub const AI_MODELS: &[(&str, &str)] = &[("gpt-6-astra", "Astra 6"), ("gpt-6.3-astra", "Astra 6.3"), ("gpt-6.1-sol", "Sol 6.1"), ("gpt-6.1-terra", "Terra 6.1"), ("gpt-6-luna", "Luna 6")];

/// Effort levels, least first: id, name.
pub const AI_EFFORTS: &[(&str, &str)] = &[("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Extra High"), ("max", "Max")];

/// Preferences ▸ Security.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SecuritySettings {
    #[serde(default = "PasswordsSecurity::deserialized_omitted")]
    pub passwords: PasswordsSecurity,
    pub keys: SecurityKeySettings,
    /// Some(true) pauses automatic locking. Only an older peer omits
    /// the field. An explicit false restores the saved lock settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub never_lock_by_itself: Option<bool>,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self { passwords: PasswordsSecurity::default(), keys: SecurityKeySettings::default(), never_lock_by_itself: Some(false) }
    }
}

impl SecuritySettings {
    fn deserialized_omitted() -> Self {
        Self { passwords: PasswordsSecurity::deserialized_omitted(), never_lock_by_itself: None, ..Self::default() }
    }

    pub fn automatic_locking(&self) -> bool {
        self.never_lock_by_itself != Some(true)
    }
}

/// Security keys (a YubiKey): set up in Preferences ▸ Security, a touch
/// of one standing for the account password (`olo_fido`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SecurityKeySettings {
    /// A key's touches type its one-time code only when three come in a
    /// row: one alone, with nothing waiting for the key, types nothing.
    pub three_touches_type: bool,
}

impl Default for SecurityKeySettings {
    fn default() -> Self {
        SecurityKeySettings { three_touches_type: true }
    }
}

/// The password manager chosen in Preferences, Security.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum PasswordManager {
    #[default]
    #[serde(rename = "olo")]
    Olo,
    #[serde(rename = "1password")]
    OnePassword,
}

/// Password Manager and Olo Passwords settings.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PasswordsSecurity {
    pub manager: PasswordManager,
    /// Let Olo Passwords unlock when the screen unlocks.
    pub unlock_with_screen: bool,
    #[doc(hidden)]
    #[serde(skip)]
    pub manager_omitted: OmittedFlag,
    #[doc(hidden)]
    #[serde(skip)]
    pub unlock_with_screen_omitted: OmittedFlag,
    /// Keep in step with 1Password on its own (on unlocking, every few
    /// minutes and soon after a change); off: only with File ▸ Sync Now.
    pub auto_sync: bool,
    /// Lock after this many minutes without use (0: only when asked).
    pub lock_minutes: u32,
    /// Kept for older readers. Olo now ignores this value and always locks Passwords with the screen.
    pub lock_with_screen: bool,
    /// Take copied secrets off the clipboard after this many seconds.
    pub clear_seconds: u32,
    /// Provide Olo's `op` command when Olo Passwords is selected.
    pub op_cli: bool,
    /// Use the selected manager for SSH and Git at sign-in when
    /// the login has not already set `SSH_AUTH_SOCK`. On by default.
    pub ssh_agent: bool,
    // (Programs' secrets: always Olo's now, olo-secrets, nothing of
    // GNOME's; the switch that once handed them back to GNOME Keyring,
    // `secret_service`, is gone, and settings files that have it load.)
}

impl Default for PasswordsSecurity {
    fn default() -> Self {
        Self {
            manager: PasswordManager::Olo,
            unlock_with_screen: true,
            manager_omitted: OmittedFlag(false),
            unlock_with_screen_omitted: OmittedFlag(false),
            auto_sync: true,
            lock_minutes: 10,
            lock_with_screen: true,
            clear_seconds: 90,
            op_cli: true,
            ssh_agent: true,
        }
    }
}

impl PasswordsSecurity {
    /// Keep the user's choice while another manager handles passwords.
    pub fn provides_op(&self) -> bool {
        self.manager == PasswordManager::Olo && self.op_cli
    }

    fn deserialized_omitted() -> Self {
        Self { manager_omitted: OmittedFlag(true), unlock_with_screen_omitted: OmittedFlag(true), ..Self::default() }
    }
}

impl<'de> Deserialize<'de> for PasswordsSecurity {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(default)]
        struct Wire {
            manager: Option<PasswordManager>,
            unlock_with_screen: Option<bool>,
            auto_sync: bool,
            lock_minutes: u32,
            lock_with_screen: bool,
            clear_seconds: u32,
            op_cli: bool,
            ssh_agent: bool,
        }
        impl Default for Wire {
            fn default() -> Self {
                let p = PasswordsSecurity::default();
                Self {
                    manager: None,
                    unlock_with_screen: None,
                    auto_sync: p.auto_sync,
                    lock_minutes: p.lock_minutes,
                    lock_with_screen: p.lock_with_screen,
                    clear_seconds: p.clear_seconds,
                    op_cli: p.op_cli,
                    ssh_agent: p.ssh_agent,
                }
            }
        }
        let w = Wire::deserialize(d)?;
        let default = Self::default();
        Ok(Self {
            manager: w.manager.unwrap_or(default.manager),
            unlock_with_screen: w.unlock_with_screen.unwrap_or(default.unlock_with_screen),
            manager_omitted: OmittedFlag(w.manager.is_none()),
            unlock_with_screen_omitted: OmittedFlag(w.unlock_with_screen.is_none()),
            auto_sync: w.auto_sync,
            lock_minutes: w.lock_minutes,
            lock_with_screen: w.lock_with_screen,
            clear_seconds: w.clear_seconds,
            op_cli: w.op_cli,
            ssh_agent: w.ssh_agent,
        })
    }
}

/// Internal deserialization marker: `true` only when a newly added field was
/// omitted from incoming JSON, so `app_server::set_settings` can preserve the
/// server's current value when an older client sends `SetSettings` without
/// knowing about the field. Transparent to `PartialEq`, `Eq`, and `Default`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OmittedFlag(pub bool);

impl PartialEq for OmittedFlag {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for OmittedFlag {}

/// Rex's settings (Preferences ▸ Rex): what Rex tells the person
/// about, the hosts it knows besides this computer, and what the
/// sessions of each may do on this computer. Rex follows them live.
///
/// How a Rex window looks (its text size, its colours, where its tabs
/// are) is not here: those are the window's own quick choices, in Rex's
/// Settings menu and Rex's own file, as Terminal's are. What Rex does is
/// (Preferences ▸ Rex, as Terminal's is in Preferences ▸ Terminal):
/// typing over a slow link, and what Keep It Going says. Nor is the
/// state of this computer's Rex server (reachable over Tailscale or
/// not): that is the server's, shown and changed in Rex.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(from = "RexSettingsWire")]
pub struct RexSettings {
    /// Tell the person (an Olo notification) when an agent in a pane
    /// that isn't in front is waiting for them.
    pub notify_blocked: bool,
    /// … when one has finished.
    pub notify_done: bool,
    /// … when one has failed.
    pub notify_failed: bool,
    /// … including subagents watched by a minder (off by default so only
    /// lead and unminded agents notify).
    #[serde(default)]
    pub notify_minded_subagents: bool,
    /// Set to `true` only when incoming JSON omitted `notify_minded_subagents`.
    #[doc(hidden)]
    #[serde(skip)]
    pub notify_minded_subagents_omitted: OmittedFlag,
    /// What the sessions of this computer's own Rex server may do here.
    pub local: RexGrants,
    /// The hosts Rex knows besides this computer, in the order shown.
    pub hosts: Vec<RexHost>,
    /// The person's repositories, cloned in their account on the hosts
    /// they set up (Rex's Account window), in the order shown.
    pub repos: Vec<RexRepo>,
    /// Hosts' folders kept in step here, in the order they were kept.
    pub kept: Vec<RexKept>,
    /// Hosts' port forwards kept across Rex restarts and host reconnects.
    pub kept_forwards: Vec<RexKeptForward>,
    /// Remembered per-item conflict choices when carrying agent settings to a host.
    pub carry_choices: Vec<RexCarryRemembered>,
    /// How many days back the agents' sessions copied to a host go, by
    /// when each was last used (Rex's Account window; 0: all of them).
    pub sessions_days: u32,
    /// Over a slow link, what is typed drawn at once, before the host's
    /// echo of it comes back.
    pub show_typing_at_once: bool,
    /// What is typed sent by Olo's own helper on a host (put there by
    /// Rex), in order and at once.
    pub typing_helper: bool,
    /// What Keep It Going types to a coding agent that has stopped.
    pub keep_going_says: String,
    /// After how many minutes of the agent's silence, its turn over, it
    /// is typed.
    pub keep_going_after_minutes: u32,
    /// How many times in a row at most: typed again to an agent that
    /// went quiet again within that many minutes of the last time (it
    /// did no real work for it).
    pub keep_going_in_a_row: u32,
    /// How many times at most to one agent's session.
    pub keep_going_a_session: u32,
    /// On for every agent Olo Rex Client sees, those other agents start
    /// too, without being turned on for each.
    pub keep_going_every_agent: bool,
    /// How its windows look: the terminals' text and colours, where a
    /// window's tabs are (Preferences ▸ Olo Rex Client ▸ Appearance).
    pub look: TermLook,
}

/// A terminal's colours: light or dark with the desktop's look, or
/// always one of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermScheme {
    #[default]
    Auto,
    Light,
    Dark,
}

/// How a terminal's window looks, in Terminal and in Olo Rex Client:
/// its text's size, its colours, and where its tabs are. Each app's own,
/// set in its pane of Preferences (Appearance) and followed live; each
/// kept them in a file of its own and changed them from a Settings menu
/// until every app's settings came to one place (Ben, 2026-12-01). The
/// View menu's Bigger and Smaller change the size here too.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TermLook {
    /// The text's size, in points; 0: the size the app comes with
    /// ([`TermLook::size`]).
    pub text_size: f32,
    pub scheme: TermScheme,
    /// The colours for light and for dark, by their id among Olo's
    /// (`olo_theme::looks::terminal`); none: the look's own, followed.
    pub light_colors: Option<String>,
    pub dark_colors: Option<String>,
    /// Its tabs down the side, not along the top.
    pub side_tabs: bool,
}

/// (A size in points is never not a number: the settings holding it
/// stay comparable whole, as they were before it had one.)
impl Eq for TermLook {}

impl TermLook {
    /// The text's size: the one set, or `comes` (the app's own) where
    /// none is.
    pub fn size(&self, comes: f32) -> f32 {
        if self.text_size > 0.0 { self.text_size } else { comes }
    }
}

/// The size Olo Rex Client's terminals' text comes at, in points.
pub const REX_TEXT_SIZE: f32 = 10.5;
/// The sizes its pane offers (Bigger and Smaller go by a point between
/// the least and the most of them).
pub const REX_TEXT_SIZES: [f32; 14] = [8.0, 9.0, 10.0, 10.5, 11.0, 12.0, 13.0, 14.0, 16.0, 18.0, 20.0, 24.0, 28.0, 32.0];
/// The size Terminal's text comes at.
pub const TERMINAL_TEXT_SIZE: f32 = 12.0;
/// The sizes Terminal's pane offers, and its Bigger and Smaller step
/// through.
pub const TERMINAL_TEXT_SIZES: [f32; 9] = [9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 16.0, 18.0, 22.0];

#[derive(Deserialize)]
#[serde(default)]
struct RexSettingsWire {
    notify_blocked: bool,
    notify_done: bool,
    notify_failed: bool,
    notify_minded_subagents: Option<bool>,
    local: RexGrants,
    hosts: Vec<RexHost>,
    repos: Vec<RexRepo>,
    kept: Vec<RexKept>,
    kept_forwards: Vec<RexKeptForward>,
    carry_choices: Vec<RexCarryRemembered>,
    sessions_days: u32,
    show_typing_at_once: bool,
    typing_helper: bool,
    keep_going_says: String,
    keep_going_after_minutes: u32,
    keep_going_in_a_row: u32,
    keep_going_a_session: u32,
    keep_going_every_agent: bool,
    look: TermLook,
}

impl Default for RexSettingsWire {
    fn default() -> Self {
        let d = RexSettings::default();
        Self {
            notify_blocked: d.notify_blocked,
            notify_done: d.notify_done,
            notify_failed: d.notify_failed,
            notify_minded_subagents: None,
            local: d.local,
            hosts: d.hosts,
            repos: d.repos,
            kept: d.kept,
            kept_forwards: d.kept_forwards,
            carry_choices: d.carry_choices,
            sessions_days: d.sessions_days,
            show_typing_at_once: d.show_typing_at_once,
            typing_helper: d.typing_helper,
            keep_going_says: d.keep_going_says,
            keep_going_after_minutes: d.keep_going_after_minutes,
            keep_going_in_a_row: d.keep_going_in_a_row,
            keep_going_a_session: d.keep_going_a_session,
            keep_going_every_agent: d.keep_going_every_agent,
            look: d.look,
        }
    }
}

impl From<RexSettingsWire> for RexSettings {
    fn from(w: RexSettingsWire) -> Self {
        Self {
            notify_blocked: w.notify_blocked,
            notify_done: w.notify_done,
            notify_failed: w.notify_failed,
            notify_minded_subagents: w.notify_minded_subagents.unwrap_or(false),
            notify_minded_subagents_omitted: OmittedFlag(w.notify_minded_subagents.is_none()),
            local: w.local,
            hosts: w.hosts,
            repos: w.repos,
            kept: w.kept,
            kept_forwards: w.kept_forwards,
            carry_choices: w.carry_choices,
            sessions_days: w.sessions_days,
            show_typing_at_once: w.show_typing_at_once,
            typing_helper: w.typing_helper,
            // (What it came with before, never changed by the person, is
            // what it comes with now.)
            keep_going_says: if w.keep_going_says.trim() == REX_KEEP_GOING_SAID_BEFORE { REX_KEEP_GOING_SAYS.to_owned() } else { w.keep_going_says },
            keep_going_after_minutes: w.keep_going_after_minutes.clamp(1, REX_KEEP_GOING_MOST_MINUTES),
            keep_going_in_a_row: w.keep_going_in_a_row.max(1),
            keep_going_a_session: w.keep_going_a_session.max(1),
            keep_going_every_agent: w.keep_going_every_agent,
            look: w.look,
        }
    }
}

/// How long a red dot takes to fade once read, as it comes (Ben,
/// 2026-12-02: "change the default fade out time for the red dots to
/// 1s"; five seconds at first, 2026-11-17: "a nice fade out animation
/// over about 5s").
pub const UNREAD_DOT_FADE_SECONDS: u32 = 1;

/// What it was, in the settings saved for the one day the fade could be
/// set and came as five seconds ([`Settings::unread_dot_fade_read`]).
const UNREAD_DOT_FADE_SECONDS_AT_FIRST: u32 = 5;

impl Settings {
    /// How long a red dot takes to fade out once what it marks has been
    /// looked at: nothing where it doesn't fade.
    pub fn unread_dot_fade(&self) -> std::time::Duration {
        if self.unread_dot_fades { std::time::Duration::from_secs(u64::from(self.unread_dot_fade_seconds.clamp(1, 120))) } else { std::time::Duration::ZERO }
    }

    /// The hot corners' actions (none set in settings from before them).
    pub fn hot_corners(&self) -> HotCorners {
        self.hot_corners.clone().unwrap_or_default()
    }

    /// Older clients know only the screen saver's two corners. When
    /// they claim a corner, discard any action it would otherwise hide.
    pub fn reconcile_saver_corners(&mut self) {
        let saver = &self.screen_saver;
        if let Some(hot) = &mut self.hot_corners {
            for corner in [saver.fade_now, saver.never_fade].into_iter().flatten() {
                hot.set(corner, None);
            }
        }
    }

    /// What `corner` is used for, if anything.
    pub fn corner_use(&self, corner: Corner) -> Option<CornerUse> {
        let saver = &self.screen_saver;
        if saver.fade_now == Some(corner) {
            Some(CornerUse::StartScreenSaver)
        } else if saver.never_fade == Some(corner) {
            Some(CornerUse::NoScreenSaver)
        } else {
            self.hot_corners.as_ref()?.get(corner).map(CornerUse::Action)
        }
    }

    /// `corner` used for `to` alone: what it held before is let go. The
    /// screen saver has one corner of each kind, so one it starts in
    /// moves here from where it was.
    pub fn set_corner_use(&mut self, corner: Corner, to: Option<CornerUse>) {
        let mut hot = self.hot_corners();
        hot.set(corner, None);
        let saver = &mut self.screen_saver;
        if saver.fade_now == Some(corner) {
            saver.fade_now = None;
        }
        if saver.never_fade == Some(corner) {
            saver.never_fade = None;
        }
        match to {
            Some(CornerUse::Action(action)) => hot.set(corner, Some(action)),
            Some(CornerUse::StartScreenSaver) => saver.fade_now = Some(corner),
            Some(CornerUse::NoScreenSaver) => saver.never_fade = Some(corner),
            None => {}
        }
        self.hot_corners = Some(hot);
    }
}

/// What Rex's Keep It Going says unless the person says otherwise: to go
/// on if anything is left, and to stand by if not (Ben, 2026-12-01), so
/// an agent with nothing left isn't sent looking for work, and its
/// provider's cache of the conversation is kept warm either way.
pub const REX_KEEP_GOING_SAYS: &str = "If you have any remaining work please continue, otherwise stand by for further instructions.";
/// What it said until 2026-12-01: settings that still hold it say the
/// new words.
pub const REX_KEEP_GOING_SAID_BEFORE: &str = "Please keep going until everything is complete and verified.";
/// The minutes of an agent's silence before Keep It Going speaks, as it
/// comes: under the five that a provider keeps a conversation cached.
pub const REX_KEEP_GOING_AFTER_MINUTES: u32 = 4;
/// The most minutes that can be chosen.
pub const REX_KEEP_GOING_MOST_MINUTES: u32 = 240;
/// How many times in a row it speaks at most, as it comes.
pub const REX_KEEP_GOING_IN_A_ROW: u32 = 3;
/// How many times it speaks to one agent's session at most, as it comes.
pub const REX_KEEP_GOING_A_SESSION: u32 = 25;

/// A repository of the person's: where it is cloned from, where it
/// goes under the home on a host (empty: `src/NAME`), and a command
/// that sets it up once it is cloned (empty: none).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RexRepo {
    pub url: String,
    pub folder: String,
    pub setup: String,
}

/// Which way a host's folder is kept in step (`RexKept`).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RexSyncDirection {
    /// From the host to this computer (default: `olo sync PATH`).
    #[default]
    FromHost,
    /// From this computer to the host (`olo sync PATH --to-host`).
    ToHost,
    /// Both ways, with conflict copies where both sides changed (`olo sync PATH --two-way`).
    Both,
}

/// A host's folder kept in step here (Rex, "Folders kept in step"): what
/// changes on the watched side(s) is synced between the host and
/// Downloads ▸ Rex ▸ the host's name ▸ the folder's name (where it goes
/// here is this computer's to say, never the host's).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RexKept {
    /// The host's id (`RexHost::id`).
    pub host: String,
    /// The folder there, by its whole path.
    pub there: String,
    /// What the sender no longer has taken away on the other side too
    /// (a mirror; in two-way sync deletions propagate from the 3-way
    /// baseline either way).
    pub mirror: bool,
    /// Which way changes flow: from the host, to the host, or both ways.
    pub direction: RexSyncDirection,
    /// Top-level files alone, without descending into subfolders.
    pub shallow: bool,
    /// Glob patterns passed over (e.g. `target`, `*.tmp`, `/.cache`).
    pub exclude: Vec<String>,
}

/// Who asked for a kept port forward (`RexKeptForward`).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RexForwardMaker {
    #[default]
    Person,
    Agent,
}

/// A host's port forward kept across Rex restarts and host reconnects
/// (`olo forward TARGET --keep`, or Forward Port… with Keep checked).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RexKeptForward {
    /// The host's id (`RexHost::id`).
    pub host: String,
    /// Target host as reached from the remote host (`localhost` or `127.0.0.1` unless another).
    pub remote_host: String,
    /// Target port on the remote host.
    pub remote_port: u16,
    /// Port on this computer's `127.0.0.1` (`0` = pick any free port).
    pub local_port: u16,
    /// Who asked for this forward to be kept.
    pub made: RexForwardMaker,
}

/// How a conflicting carried agent setting item is resolved for a host.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum RexCarryChoice {
    /// Put this computer's value on the host.
    #[default]
    TakeDesktop,
    /// Leave the host's existing value as it is.
    KeepHost,
    /// Combine both where the format allows (settings objects/lists, Markdown sections).
    Merge,
}

/// A remembered conflict choice for one carried agent setting item on a host.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RexCarryRemembered {
    /// The host's id (`RexHost::id`).
    pub host: String,
    /// Stable item identifier within `carry` (e.g. `.claude/settings.json::model`,
    /// `.codex/config.toml::mcp_servers.docs`, `.claude/CLAUDE.md::## Style`).
    pub item: String,
    /// The remembered resolution strategy.
    pub choice: RexCarryChoice,
}

impl Default for RexSettings {
    fn default() -> Self {
        RexSettings {
            notify_blocked: true,
            notify_done: true,
            notify_failed: true,
            notify_minded_subagents: false,
            notify_minded_subagents_omitted: OmittedFlag(false),
            local: RexGrants::all(),
            hosts: Vec::new(),
            sessions_days: 7,
            repos: Vec::new(),
            kept: Vec::new(),
            kept_forwards: Vec::new(),
            carry_choices: Vec::new(),
            show_typing_at_once: true,
            typing_helper: true,
            keep_going_says: REX_KEEP_GOING_SAYS.to_owned(),
            keep_going_after_minutes: REX_KEEP_GOING_AFTER_MINUTES,
            keep_going_in_a_row: REX_KEEP_GOING_IN_A_ROW,
            keep_going_a_session: REX_KEEP_GOING_A_SESSION,
            keep_going_every_agent: false,
            look: TermLook::default(),
        }
    }
}

impl RexSettings {
    fn deserialized_omitted() -> Self {
        Self { notify_minded_subagents_omitted: OmittedFlag(true), ..Self::default() }
    }
    /// What the sessions of host `id` may do here ("" or "local": this
    /// computer's own server). A host Rex doesn't know may do nothing.
    pub fn grants(&self, id: &str) -> RexGrants {
        if id.is_empty() || id == "local" {
            return self.local;
        }
        self.hosts.iter().find(|h| h.id == id).map(|h| h.grants).unwrap_or_default()
    }
}

/// A host Rex connects to (Preferences ▸ Rex).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RexHost {
    /// Its own, for good: what its grants and its place are kept by
    /// (a label and an address can both change).
    pub id: String,
    /// The name the person gave it.
    pub label: String,
    /// Where it is: `ssh://user@host`, `https://host`, a Tailscale name.
    pub endpoint: String,
    /// Connected as Rex starts (else when the person asks).
    pub connect_at_start: bool,
    pub grants: RexGrants,
    /// The host (its id) its account was moved to (Rex's Move to Another
    /// Host): this one is stopped, its files left where they are.
    pub moved_to: Option<String>,
}

/// What the sessions of a host may do on this computer: each is asked
/// by a program on that host (through Olo's bridge there), and done
/// here only if granted. Nothing is granted to a host until the person
/// grants it; this computer's own sessions have all of it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RexGrants {
    /// Open links here (in the person's browser).
    pub open_links: bool,
    /// Reach servers listening on that host's own loopback from here (a
    /// local port forwarded to it when a link to it is opened).
    pub forward_ports: bool,
    /// Start and drive Agent Screens here.
    pub agent_screens: bool,
    /// Ask Passwords for an item (`op`), each time with the person's
    /// leave as Passwords asks it.
    pub passwords: bool,
    /// Read and set this computer's clipboard.
    pub clipboard: bool,
    /// Sign in from that host with the SSH keys in Passwords (its agent,
    /// forwarded to the host's terminals), each host with the person's
    /// leave as Passwords asks it. Not this computer's own sessions':
    /// they have Passwords' agent as every program here has.
    pub ssh_keys: bool,
    /// Save files a program there sends (`olo send`) on this computer,
    /// in Downloads ▸ Rex ▸ HOST, and nowhere else.
    pub send_files: bool,
    /// Run commands on this computer (`olo run`), each asked first on the
    /// desktop unless Approve Without Asking is on in the tray.
    pub run_commands: bool,
}

impl RexGrants {
    /// Everything: what this computer's own sessions have.
    pub const fn all() -> Self {
        // (Not `ssh_keys`: it is a host's alone, and counted here it made
        // this computer's own permissions differ from their defaults.)
        RexGrants { open_links: true, forward_ports: true, agent_screens: true, passwords: true, clipboard: true, ssh_keys: false, send_files: true, run_commands: true }
    }

    /// Whether anything is granted.
    pub fn any(&self) -> bool {
        self.open_links || self.forward_ports || self.agent_screens || self.passwords || self.clipboard || self.ssh_keys || self.send_files || self.run_commands
    }
}

/// Olo's Google Chrome (`olo-chrome`; Preferences ▸ Google Chrome): which
/// Chrome it starts.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ChromeSettings {
    /// The Chrome installed on the computer (Google's package, in
    /// /opt/google/chrome) rather than Olo's own copy: the system keeps
    /// it up to date, and Olo Passwords doesn't work in it. `olo-chrome`
    /// asks the first time it starts with no copy of Olo's own and that
    /// one there. Without it installed, Olo's own copy is started.
    pub use_installed: bool,
    #[doc(hidden)]
    #[serde(skip)]
    pub omitted: OmittedFlag,
}

impl ChromeSettings {
    fn deserialized_omitted() -> Self {
        Self { use_installed: false, omitted: OmittedFlag(true) }
    }
}

/// Camera's settings (Preferences ▸ Camera). Each is None where a client
/// that doesn't know it saved the settings, and app_server keeps the
/// choice made before; None reads as off.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CameraSettings {
    /// A photo or video another program asks for (`olo-camera --photo`,
    /// an agent's menu command) waits for the person's OK on screen
    /// before its countdown starts.
    pub confirm_on_screen: Option<bool>,
    /// Photos and videos are saved as the preview shows them (mirrored
    /// while Camera ▸ Mirror Preview is on), not as the camera sees.
    pub save_as_previewed: Option<bool>,
}

impl CameraSettings {
    pub fn confirms(&self) -> bool {
        self.confirm_on_screen.unwrap_or(false)
    }

    pub fn saves_as_previewed(&self) -> bool {
        self.save_as_previewed.unwrap_or(false)
    }
}

/// Tracker's settings (Preferences ▸ Tracker).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TrackerSettings {
    /// How a folder window shows its folder when it opens.
    pub default_view: FolderView,
    /// How wide a column is in the columns view, in points: one width
    /// for every column of every window (the line between two columns
    /// is dragged; a double click on it gives
    /// [`TrackerSettings::COLUMN_WIDTH`] back). As saved; what Tracker
    /// uses is [`TrackerSettings::column`], within its least and most.
    pub column_width: u16,
    /// Whether folder windows show the Navigator bar (Back, Forward, Up
    /// and the path well) under the menu bar (View ▸ Show Navigator).
    pub show_navigator: bool,
}

impl TrackerSettings {
    /// The column width Tracker comes with, and the least and the most a
    /// column may be (a name and its icon still read at the least; two
    /// columns still fit a window on the smallest screen at the most).
    pub const COLUMN_WIDTH: u16 = 220;
    pub const COLUMN_WIDTH_LEAST: u16 = 140;
    pub const COLUMN_WIDTH_MOST: u16 = 520;

    /// The columns' width as Tracker uses it: what is saved, within the
    /// least and the most (a settings file may say anything).
    pub fn column(&self) -> u16 {
        self.column_width.clamp(Self::COLUMN_WIDTH_LEAST, Self::COLUMN_WIDTH_MOST)
    }
}

impl Default for TrackerSettings {
    fn default() -> Self {
        TrackerSettings { default_view: FolderView::default(), column_width: Self::COLUMN_WIDTH, show_navigator: true }
    }
}

/// How video is played (the Viewer's and Quick Look's player).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct VideoSettings {
    /// What decodes it, unless the Viewer is told otherwise (View ▸
    /// Decode With): "auto" (the built-in GPU where it decodes the video,
    /// else NVIDIA's, else the processor), "nvidia" (NVDEC), "intel" (the
    /// built-in GPU, VA-API) or "cpu".
    pub decoder: String,
    /// "auto" wakes NVIDIA's GPU on battery too (it's then on its
    /// battery preset, Preferences ▸ Power): its decoder costs less than
    /// the processor's cores. Off, the processor decodes on battery.
    pub nvidia_on_battery: bool,
}

impl Default for VideoSettings {
    fn default() -> Self {
        VideoSettings { decoder: "auto".into(), nvidia_on_battery: true }
    }
}

/// Olo's start-up sound was played as the computer started this boot
/// (`olo-chime --boot`, apps/chime, writes it; in /run, gone at the next
/// start): a session starting doesn't play it again.
pub const CHIME_PLAYED: &str = "/run/olo/chime-played";

/// Olo's start-up sound (`olo_chime`, crates/chime).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum StartupChime {
    /// A start-up chime's chord saying "olo" (Ben, 2026-11-06).
    #[default]
    Olo,
    /// A warm swell rising into a ninth chord.
    Swell,
}

impl StartupChime {
    pub const ALL: [StartupChime; 2] = [StartupChime::Olo, StartupChime::Swell];

    pub fn id(self) -> &'static str {
        match self {
            StartupChime::Olo => "olo",
            StartupChime::Swell => "swell",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            StartupChime::Olo => "Olo saying its name",
            StartupChime::Swell => "A rising swell",
        }
    }

    pub fn parse(s: &str) -> Option<StartupChime> {
        StartupChime::ALL.into_iter().find(|c| c.id() == s)
    }
}

/// What screen recordings are encoded on (olo-screenshot's recorder).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScreenRecordingSettings {
    /// "auto" (the most powerful there is: an NVIDIA GPU's encoder
    /// where it opens, else an Intel or AMD GPU's through VA-API, for AV1
    /// and, where its driver makes it, H.264, else the processor; on
    /// battery the built-in GPU first), "nvidia", "vaapi" (AV1, and H.264
    /// where the driver makes it) or "cpu".
    pub encoder: String,
    /// What recordings are coded as: "h264" (plays everywhere), "hevc"
    /// (smaller, on NVIDIA's encoder) or "av1" (on NVIDIA's encoder or
    /// an Intel or AMD GPU's); the processor makes H.264 whatever this
    /// says.
    pub codec: String,
    /// The sound recorded with the screen: "computer" (what it plays),
    /// "microphone", "both" or "none".
    pub sound: String,
    /// Recordings saved as GIFs (no sound) rather than MP4s.
    pub gif: bool,
    /// Clicks shown while recording (a ring where a button is pressed).
    pub show_clicks: bool,
    /// Shortcuts shown while recording (a chord on a key cap).
    pub show_keys: bool,
    /// Seconds counted down on screen before a recording a person starts
    /// (⌘⇧6, Screenshot's Record…) begins; 0: none.
    pub countdown: u32,
    /// A window's recording shown on the wallpaper, blurred, its corners
    /// rounded and a shadow under it (Screenshot's `backdrop.rs`).
    pub background: bool,
    /// The pointer in recordings this many times its size (1: as it is;
    /// drawn at that size, not enlarged).
    pub pointer_size: f64,
    /// The pointer in recordings glides after the real one (smoothed).
    pub smooth_pointer: bool,
    /// A screen's recording zooms in around each click, following the
    /// pointer, and out when nothing has been done for three seconds.
    pub zoom_follow: bool,
    /// Recording camera. Leave empty to omit it, use "auto" to prefer
    /// an external camera, or supply a key, node or unique name.
    pub camera: String,
}

impl Default for ScreenRecordingSettings {
    fn default() -> Self {
        ScreenRecordingSettings {
            encoder: "auto".into(),
            codec: "h264".into(),
            sound: "computer".into(),
            gif: false,
            show_clicks: false,
            show_keys: false,
            countdown: 3,
            background: false,
            pointer_size: 1.0,
            smooth_pointer: false,
            zoom_follow: false,
            camera: String::new(),
        }
    }
}

/// Older Terminal settings chose a weight instead of a named style.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
#[repr(u16)]
pub enum TermFontWeight {
    Thin = 100,
    ExtraLight = 200,
    Light = 300,
    #[default]
    Normal = 400,
    Medium = 500,
    Semibold = 600,
    Bold = 700,
    ExtraBold = 800,
    Black = 900,
}

/// Terminal's settings (Preferences ▸ Terminal).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TerminalSettings {
    /// Where New Worktree… makes a repository's worktrees:
    /// `<this>/<repository>/<worktree>` (`~` for the home folder).
    pub worktrees: String,
    /// Claude Code and Codex in a tab of a group are told the group's
    /// name and the repositories its tabs are in (Terminal's
    /// agent_context.rs; off by default).
    pub agent_context: bool,
    /// Claude Code and Codex in a tab get a tool to set its title and
    /// are told to keep it saying what they're working on (Terminal's
    /// agent_title.rs; off by default).
    pub agent_titles: bool,
    /// Claude Code and Codex are told to use Olo's Agent Screens for
    /// anything graphical, and how, Olo's Chrome included (Terminal's
    /// agent_context.rs, apps/screen/agent-context.md; off by default).
    pub agent_screens: bool,
    /// What Keep It Going (a tab's menu) types to a coding agent that has
    /// stopped (Ben, 2026-11-08: "make the keep going message
    /// configurable, by default it should be "Please continue""): empty,
    /// the default.
    pub keep_going_says: String,
    /// How its windows look: the text and its colours, where a window's
    /// tabs are (Preferences ▸ Terminal ▸ Appearance).
    pub look: TermLook,
    /// An empty family selects Olo's default monospaced font.
    pub font_family: String,
    pub font_weight: TermFontWeight,
    /// The upright style's name in the font file. An empty name uses
    /// `font_weight`, which defaults to regular weight.
    pub font_style: String,
    /// sudo typed at a shell asks for its password in a window too (a
    /// command with no terminal, as an agent's, always does).
    pub sudo_window: bool,
    /// The chosen tab of a group is filled with a dimmed shade of the
    /// group's colour, not the terminal's ground (Preferences ▸ Terminal
    /// ▸ Appearance; on by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint_chosen_tab: Option<bool>,
}

impl TerminalSettings {
    fn deserialized_omitted() -> Self {
        Self { tint_chosen_tab: None, ..Self::default() }
    }

    pub fn tint_chosen_tab(&self) -> bool {
        self.tint_chosen_tab.unwrap_or(true)
    }

    /// Keep It Going's message, unless the person changed it.
    pub const KEEP_GOING_SAYS: &str = "Please continue";

    /// What Keep It Going says: the person's, else the default (never
    /// nothing).
    pub fn keep_going_says(&self) -> &str {
        let says = self.keep_going_says.trim();
        if says.is_empty() { Self::KEEP_GOING_SAYS } else { says }
    }
}

impl Default for TerminalSettings {
    fn default() -> Self {
        TerminalSettings {
            worktrees: "~/worktrees".into(),
            agent_context: false,
            agent_titles: false,
            agent_screens: false,
            keep_going_says: Self::KEEP_GOING_SAYS.into(),
            look: TermLook::default(),
            font_family: String::new(),
            font_weight: TermFontWeight::Normal,
            font_style: String::new(),
            sudo_window: true,
            tint_chosen_tab: Some(true),
        }
    }
}

#[cfg(test)]
mod keep_going_tests {
    use super::TerminalSettings;

    /// "Please continue" unless changed; the person's own, trimmed; never
    /// nothing (left empty, or settings from before it, the default).
    #[test]
    fn keep_going_says() {
        assert_eq!(TerminalSettings::default().keep_going_says(), "Please continue");
        let own = TerminalSettings { keep_going_says: "  Keep at it, thanks \n".into(), ..Default::default() };
        assert_eq!(own.keep_going_says(), "Keep at it, thanks");
        let empty = TerminalSettings { keep_going_says: "   ".into(), ..Default::default() };
        assert_eq!(empty.keep_going_says(), "Please continue");
        let before: TerminalSettings = serde_json::from_str(r#"{"worktrees":"~/w"}"#).unwrap();
        assert_eq!(before.keep_going_says(), "Please continue");
    }
}

/// How a Tracker window shows its folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FolderView {
    Icons,
    MiniIcons,
    List,
    /// macOS-style columns: each selected folder opens in the next column.
    #[default]
    Columns,
}

/// How Deskbar shows the time (Preferences ▸ Date & Time).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ClockSettings {
    /// 13:05 rather than 1:05 PM.
    pub twenty_four_hour: bool,
    pub show_seconds: bool,
    /// "Mon 1:05 PM".
    pub show_day: bool,
}

impl ClockSettings {
    /// The time as Deskbar shows it; `weekday` counts from Sunday = 0.
    pub fn format(&self, hour: u32, minute: u32, second: u32, weekday: u32) -> String {
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let seconds = if self.show_seconds { format!(":{:02}", second.min(59)) } else { String::new() };
        let time = if self.twenty_four_hour {
            format!("{hour:02}:{minute:02}{seconds}")
        } else {
            let h = hour % 12;
            format!("{}:{minute:02}{seconds} {}", if h == 0 { 12 } else { h }, if hour < 12 { "AM" } else { "PM" })
        };
        if self.show_day { format!("{} {time}", DAYS[weekday as usize % 7]) } else { time }
    }

    /// Deskbar's date line ("Mon Oct 26"): the day of the week (Sunday 0),
    /// the month (January 0) and the day of the month. It names the day,
    /// so the time beside it never does.
    pub fn date(weekday: u32, month: u32, day: u32) -> String {
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        format!("{} {} {day}", DAYS[weekday as usize % 7], MONTHS[month as usize % 12])
    }
}

/// A corner of the screen (BeOS's "Fade now" / "Don't fade" monitors).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// The screen saver (Preferences ▸ Screen Saver, after R5's Fade and
/// Modules tabs). Turning the screen off is `PowerSettings`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScreenSaverSettings {
    pub enabled: bool,
    /// A module from olo-screensavers ("SuperString", …).
    pub module: String,
    /// Minutes of idleness before it starts.
    pub run_minutes: u32,
    /// Lock the screen once idle this long (while the saver runs).
    pub lock: bool,
    pub lock_minutes: u32,
    /// Pointer in this corner: start now.
    pub fade_now: Option<Corner>,
    /// Pointer in this corner: never start.
    pub never_fade: Option<Corner>,
    /// Show the date and time on top, whichever module is selected.
    pub show_time: bool,
    /// Each module's own settings.
    pub options: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

impl ScreenSaverSettings {
    /// Preferences and the full-screen program start with the same
    /// options. The clock follows the person from one module to the next.
    pub fn module_options(&self) -> std::collections::BTreeMap<String, String> {
        let mut options = self.options.get(&self.module).cloned().unwrap_or_default();
        options.insert("clock".into(), self.show_time.to_string());
        options
    }
}

impl Default for ScreenSaverSettings {
    fn default() -> Self {
        ScreenSaverSettings { enabled: true, module: "Night Shift".into(), run_minutes: 5, lock: false, lock_minutes: 5, fade_now: None, never_fade: None, show_time: false, options: Default::default() }
    }
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];
}

/// A desktop action a hot corner runs (Preferences ▸ Hot Corners), the
/// same one its keys run. Only actions that don't need a window: the
/// pointer in a corner isn't over the window they would act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerAction {
    /// Every display's workspaces and windows (`Shortcut::Overview`).
    Overview,
    /// The focused app's windows on every workspace
    /// (`Shortcut::AppOverview`).
    AppOverview,
    /// Every window on the workspace hidden, or back (`Shortcut::ShowDesktop`).
    ShowDesktop,
}

impl CornerAction {
    /// The shortcut app_server runs for it.
    pub fn shortcut(self) -> shortcuts::Shortcut {
        match self {
            CornerAction::Overview => shortcuts::Shortcut::Overview,
            CornerAction::AppOverview => shortcuts::Shortcut::AppOverview,
            CornerAction::ShowDesktop => shortcuts::Shortcut::ShowDesktop,
        }
    }

    /// Its name in a corner's menu.
    pub fn title(self) -> &'static str {
        match self {
            CornerAction::Overview => "Overview",
            CornerAction::AppOverview => "App Overview",
            CornerAction::ShowDesktop => "Show Desktop",
        }
    }
}

/// Reads a corner's action, or none for one this build doesn't know: an
/// older Olo reading settings a newer one wrote must keep every other
/// setting (`load_settings` drops a file it can't read).
fn corner_action<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<CornerAction>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(d)?;
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
}

/// Hot corners: the action each corner of the screen runs when the
/// pointer comes into it with Shift held (app_server's hot_corners.rs).
/// Only the desktop's outer corners count, where the pointer stops, and
/// none where two displays meet. A corner holds one thing: the screen saver's
/// corners (`ScreenSaverSettings::fade_now`, `never_fade`) are another
/// use of it ([`Settings::set_corner_use`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotCorners {
    #[serde(deserialize_with = "corner_action", skip_serializing_if = "Option::is_none")]
    pub top_left: Option<CornerAction>,
    #[serde(deserialize_with = "corner_action", skip_serializing_if = "Option::is_none")]
    pub top_right: Option<CornerAction>,
    #[serde(deserialize_with = "corner_action", skip_serializing_if = "Option::is_none")]
    pub bottom_left: Option<CornerAction>,
    #[serde(deserialize_with = "corner_action", skip_serializing_if = "Option::is_none")]
    pub bottom_right: Option<CornerAction>,
}

impl HotCorners {
    pub fn get(&self, corner: Corner) -> Option<CornerAction> {
        match corner {
            Corner::TopLeft => self.top_left,
            Corner::TopRight => self.top_right,
            Corner::BottomLeft => self.bottom_left,
            Corner::BottomRight => self.bottom_right,
        }
    }

    pub fn set(&mut self, corner: Corner, action: Option<CornerAction>) {
        let slot = match corner {
            Corner::TopLeft => &mut self.top_left,
            Corner::TopRight => &mut self.top_right,
            Corner::BottomLeft => &mut self.bottom_left,
            Corner::BottomRight => &mut self.bottom_right,
        };
        *slot = action;
    }

    /// Whether any corner runs an action.
    pub fn any(&self) -> bool {
        Corner::ALL.into_iter().any(|c| self.get(c).is_some())
    }
}

/// What a corner of the screen is used for: one of the hot corners'
/// actions, or one of the screen saver's two corners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CornerUse {
    Action(CornerAction),
    /// Start the screen saver (`ScreenSaverSettings::fade_now`).
    StartScreenSaver,
    /// Hold the screen saver off (`ScreenSaverSettings::never_fade`).
    NoScreenSaver,
}

impl CornerUse {
    /// Every use, in the order a corner's menu lists them.
    pub const ALL: [CornerUse; 5] =
        [CornerUse::Action(CornerAction::Overview), CornerUse::Action(CornerAction::AppOverview), CornerUse::Action(CornerAction::ShowDesktop), CornerUse::StartScreenSaver, CornerUse::NoScreenSaver];

    pub fn title(self) -> &'static str {
        match self {
            CornerUse::Action(a) => a.title(),
            CornerUse::StartScreenSaver => "Start Screen Saver",
            CornerUse::NoScreenSaver => "Don’t Start Screen Saver",
        }
    }
}

/// When an idle machine turns off its displays and goes to sleep.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PowerSettings {
    /// Unset in older settings, which shared both timers between supplies.
    #[serde(default)]
    pub battery_display_off_minutes: Option<u32>,
    #[serde(default)]
    pub battery_sleep_minutes: Option<u32>,
    /// Enter Battery Saver on discharge at this percentage (0 disables it).
    pub saver_percent: u32,
    /// Minutes of idleness before the displays turn off; 0 is never.
    pub display_off_minutes: u32,
    /// Minutes of idleness before the machine sleeps; 0 is never.
    pub sleep_minutes: u32,
    /// Only sleep for idleness on battery, not when plugged in.
    pub sleep_on_battery_only: bool,
    /// Lock when the displays turn off for idleness if Security allows automatic locks.
    pub lock_on_display_off: bool,
    /// With a presence sensor: lock the screen this many seconds after
    /// the person walks away (0: never).
    pub lock_when_away_seconds: u32,
    /// With a presence sensor: wake the displays (asleep for idleness)
    /// when the person comes back.
    pub wake_on_return: bool,
    /// With a presence sensor that sees attention: dim the built-in
    /// display while the person in front of it looks away, back as they
    /// look again (or touch anything).
    pub dim_when_looking_away: bool,
    /// What a power mode does in the session itself, where the person
    /// changed it (Preferences ▸ Power), by the mode's id. A mode that
    /// isn't here, or a choice left None, is as the mode comes.
    pub modes: BTreeMap<String, ModeChoices>,
}

/// A power mode's doings in the session that can be chosen: each None
/// as the mode comes ([`PowerSettings::limits_refresh`] and the rest).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModeChoices {
    /// The built-in display kept to 60 Hz.
    pub limit_refresh: Option<bool>,
    /// The built-in display dimmed after half a minute at rest.
    pub dim_at_rest: Option<bool>,
    /// The app in front favoured for a moment after each key and click.
    pub boost_after_input: Option<bool>,
}

impl ModeChoices {
    /// As the mode comes, all of it.
    pub fn is_default(&self) -> bool {
        *self == ModeChoices::default()
    }
}

impl PowerSettings {
    fn choices(&self, mode: power_mode::Mode) -> ModeChoices {
        self.modes.get(mode.id()).copied().unwrap_or_default()
    }

    /// Whether `mode` keeps the built-in display to 60 Hz (as it comes:
    /// Battery Saver does).
    pub fn limits_refresh(&self, mode: power_mode::Mode) -> bool {
        self.choices(mode).limit_refresh.unwrap_or(mode == power_mode::Mode::PowerSaver)
    }

    /// Whether `mode` dims the built-in display at rest (as it comes:
    /// Battery Saver does).
    pub fn dims_at_rest(&self, mode: power_mode::Mode) -> bool {
        self.choices(mode).dim_at_rest.unwrap_or(mode == power_mode::Mode::PowerSaver)
    }

    /// Whether `mode` favours the app in front after each key and click
    /// (as it comes: Low Latency does).
    pub fn boosts_after_input(&self, mode: power_mode::Mode) -> bool {
        self.choices(mode).boost_after_input.unwrap_or(mode == power_mode::Mode::Performance)
    }

    /// `mode`'s choices changed by `change`; one set to what the mode
    /// does anyway is no choice (so "as it comes" stays as it comes when
    /// the mode's own changes), and a mode with none isn't kept.
    pub fn choose(&mut self, mode: power_mode::Mode, change: impl FnOnce(&mut ModeChoices)) {
        let mut c = self.choices(mode);
        change(&mut c);
        use power_mode::Mode;
        if c.limit_refresh == Some(mode == Mode::PowerSaver) {
            c.limit_refresh = None;
        }
        if c.dim_at_rest == Some(mode == Mode::PowerSaver) {
            c.dim_at_rest = None;
        }
        if c.boost_after_input == Some(mode == Mode::Performance) {
            c.boost_after_input = None;
        }
        if c.is_default() {
            self.modes.remove(mode.id());
        } else {
            self.modes.insert(mode.id().to_owned(), c);
        }
    }

    /// (Turn displays off, suspend), in minutes of inactivity.
    pub fn idle_minutes(&self, battery: bool) -> (u32, u32) {
        if battery {
            (self.battery_display_off_minutes.unwrap_or(self.display_off_minutes), self.battery_sleep_minutes.unwrap_or(self.sleep_minutes))
        } else {
            (self.display_off_minutes, if self.sleep_on_battery_only { 0 } else { self.sleep_minutes })
        }
    }

    pub fn set_idle_minutes(&mut self, battery: bool, sleep: bool, minutes: u32) {
        // Materialize both old columns before changing either one.
        let (off, suspend) = self.idle_minutes(true);
        self.battery_display_off_minutes = Some(off);
        self.battery_sleep_minutes = Some(suspend);
        self.sleep_minutes = self.idle_minutes(false).1;
        self.sleep_on_battery_only = false;
        match (battery, sleep) {
            (true, true) => self.battery_sleep_minutes = Some(minutes),
            (true, false) => self.battery_display_off_minutes = Some(minutes),
            (false, true) => self.sleep_minutes = minutes,
            (false, false) => self.display_off_minutes = minutes,
        }
    }
}

impl Default for PowerSettings {
    fn default() -> Self {
        PowerSettings {
            battery_display_off_minutes: Some(5),
            battery_sleep_minutes: Some(15),
            saver_percent: 15,
            display_off_minutes: 15,
            sleep_minutes: 0,
            sleep_on_battery_only: false,
            lock_on_display_off: true,
            lock_when_away_seconds: 0,
            wake_on_return: false,
            dim_when_looking_away: false,
            modes: BTreeMap::new(),
        }
    }
}

/// Screen scaling. Olo is HiDPI-first: everything is laid out in logical
/// pixels and rendered at the output's scale (2x "Retina" by default).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DisplaySettings {
    /// Scale for outputs without their own entry in `outputs`.
    pub scale: f64,
    /// The main display's key (the desktop lives there); None, or one
    /// that isn't connected, means the first. Every display has a
    /// Deskbar, showing the applications with windows on it, and
    /// workspaces of its own.
    pub main: Option<String>,
    /// Per-display overrides, keyed by [`display_key`]: the monitor itself
    /// when its EDID names it, else the connector ("eDP-1"). Entries saved
    /// under a connector by older versions still apply, and move to the
    /// monitor's key when next changed.
    pub outputs: std::collections::BTreeMap<String, OutputConfig>,
    /// A restart of the window server (an upgrade) keeps the displays'
    /// modes as they are, rather than switching every display off and on
    /// again (a second or two dark on each). To try (off unless set):
    /// `OLO_KEEP_MODES=1` in app_server's environment does the same.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_modes: bool,
    /// A display app_server sets up for the first time starts at the scale
    /// its size calls for ([`DisplaySettings::scale_when_new`]). Settings
    /// saved before Olo did that read false here: app_server's first run
    /// on them keeps the displays it sets up at the scale they have, and
    /// saves true.
    #[serde(default)]
    pub fits_new: bool,
}

/// A GPU, as `Request::Gpus` tells of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuInfo {
    /// Its PCI address ("0000:01:00.0").
    pub pci: String,
    /// "Intel Graphics", "NVIDIA RTX PRO 2000 Blackwell Generation Laptop GPU".
    pub name: String,
    pub driver: String,
    /// The kernel identifies this as the boot GPU.
    pub boot: bool,
    /// app_server's primary GPU (windows' buffers, the GPU for displays
    /// without one of their own).
    pub rendering: bool,
    /// The display connectors wired to it.
    pub connectors: Vec<String>,
    /// A display controller with no GPU of its own (an Apple silicon
    /// Mac's): it shows what another card draws. False from an older
    /// app_server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scanout_only: bool,
    /// The highest priority its driver gives this compositor's work on it
    /// (Intel's xe: 0 low, 1 normal, 2 high), the driver's own answer to
    /// app_server as it took the GPU up
    /// (`olo_system::gpus::xe_highest_priority`); None where the driver
    /// has no such answer, or an older app_server tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_priority: Option<u8>,
}

/// Where a display's settings are kept: "make model serial" from its EDID
/// when all three are known, so they follow the monitor between ports;
/// else its connector.
pub fn display_key(connector: &str, make: &str, model: &str, serial: &str) -> String {
    let known = |s: &str| !s.trim().is_empty() && s != "Unknown";
    if known(make) && known(model) && known(serial) { format!("{} {} {}", make.trim(), model.trim(), serial.trim()) } else { connector.to_owned() }
}

/// A [`display_key`] that names a connector ("eDP-1"), not a monitor
/// (those are made, model and serial, spaced): what's on that port of
/// that computer, which means nothing on another (a backup brought there
/// leaves them out).
pub fn is_connector_key(key: &str) -> bool {
    !key.trim().contains(' ')
}

impl Default for DisplaySettings {
    fn default() -> Self {
        DisplaySettings { scale: 2.0, main: None, outputs: Default::default(), keep_modes: false, fits_new: true }
    }
}

impl DisplaySettings {
    /// A display's saved settings, by its key or (as older versions saved
    /// them) its connector, field by field: a key entry holding only a
    /// brightness mustn't hide the position saved under the connector.
    pub fn config(&self, key: &str, connector: &str) -> Option<OutputConfig> {
        let by_key = self.outputs.get(key);
        let by_connector = (key != connector).then(|| self.outputs.get(connector)).flatten();
        match (by_key, by_connector) {
            (Some(k), Some(c)) => Some(k.clone().or(c)),
            (k, c) => k.or(c).cloned(),
        }
    }

    /// A display's settings to change, moved from its connector to its key
    /// (merged into what the key has).
    pub fn config_mut(&mut self, key: &str, connector: &str) -> &mut OutputConfig {
        if key != connector
            && let Some(old) = self.outputs.remove(connector)
        {
            let merged = match self.outputs.remove(key) {
                Some(k) => k.or(&old),
                None => old,
            };
            self.outputs.insert(key.to_owned(), merged);
        }
        self.outputs.entry(key.to_owned()).or_default()
    }

    pub fn scale_for(&self, key: &str, connector: &str) -> f64 {
        self.config(key, connector).and_then(|c| c.scale).unwrap_or(self.scale).clamp(0.5, 4.0)
    }

    /// The scale for a display that app_server hasn't set up before:
    /// `fitted`, the scale its size calls for ([`fitted_scale`]), when it
    /// differs from `scale`. app_server writes it into the display's entry,
    /// so the display keeps it, and everything that reads [`Self::scale_for`]
    /// gets it: Preferences, the boot splash and agents. None, and the
    /// display gets `scale` as before, when any of these holds:
    /// - the display has an entry, so Olo has used it before;
    /// - `scale` was set by hand;
    /// - the settings are from before Olo fitted new displays (`fits_new`).
    pub fn scale_when_new(&self, key: &str, connector: &str, fitted: Option<f64>) -> Option<f64> {
        let new = self.fits_new && self.config(key, connector).is_none() && self.scale == DisplaySettings::default().scale;
        fitted.filter(|f| new && (f - self.scale).abs() > 0.01)
    }
}

/// The scale a display's size calls for, from its native mode in pixels
/// and its picture's size in millimetres (its EDID's).
///
/// It is the larger of 1× and about 110 points an inch, to the nearest
/// quarter, and no more than 2×. It also leaves room for at least
/// 1280 × 800 points, the smallest screen Olo lays windows out for.
/// A ThinkPad T460s's 14" 1920 × 1080 panel (309 × 174 mm) gets 1.25×,
/// 1536 × 864 points. At Olo's default of 2× it had 960 × 540.
/// None where the size isn't known (0 mm) or doesn't match the mode's
/// shape (a projector's or a TV's made-up size).
pub fn fitted_scale(pixels: (i32, i32), millimetres: (i32, i32)) -> Option<f64> {
    let (w, h) = (f64::from(pixels.0), f64::from(pixels.1));
    let (mm_w, mm_h) = (f64::from(millimetres.0), f64::from(millimetres.1));
    if w <= 0.0 || h <= 0.0 || mm_w <= 0.0 || mm_h <= 0.0 || ((w / h) / (mm_w / mm_h) - 1.0).abs() > 0.1 {
        return None;
    }
    let ppi = w / (mm_w / 25.4);
    let by_size = ((ppi / 110.0) * 4.0).round() / 4.0;
    let (long, short) = (w.max(h), w.min(h));
    let by_room = [2.0, 1.75, 1.5, 1.25].into_iter().find(|s| long / s >= 1280.0 && short / s >= 800.0).unwrap_or(1.0);
    Some(by_size.clamp(1.0, 2.0).min(by_room))
}

impl DisplaySettings {
    /// The brightness kept for a display (full when none was).
    pub fn brightness_for(&self, key: &str, connector: &str) -> f32 {
        self.config(key, connector).and_then(|c| c.brightness).unwrap_or(1.0).clamp(0.0, 1.0)
    }

    /// Whether a display's touch screen's touches are taken (on unless
    /// turned off).
    pub fn touch_for(&self, key: &str, connector: &str) -> bool {
        self.config(key, connector).and_then(|c| c.touch).unwrap_or(true)
    }

    /// Whether the built-in display turns with the computer in tablet
    /// mode (on unless turned off).
    pub fn auto_rotate_for(&self, key: &str, connector: &str) -> bool {
        self.config(key, connector).and_then(|c| c.auto_rotate).unwrap_or(true)
    }

    /// Whether the built-in display's brightness follows the light (off
    /// until turned on), and the person's bias from the light's level.
    pub fn auto_brightness_for(&self, key: &str, connector: &str) -> (bool, f32) {
        let c = self.config(key, connector);
        (c.as_ref().and_then(|c| c.auto_brightness).unwrap_or(false), c.and_then(|c| c.light_bias).unwrap_or(0.0))
    }

    pub fn rotation_for(&self, key: &str, connector: &str) -> u16 {
        self.config(key, connector).and_then(|c| c.rotation).filter(|r| ROTATIONS.contains(r)).unwrap_or(0)
    }

    pub fn is_main(&self, key: &str, connector: &str) -> bool {
        self.main.as_deref().is_some_and(|m| m == key || m == connector)
    }
}

/// The look (theme, colour set, light or dark) and night mode. app_server
/// resolves `Auto` against the schedule and broadcasts the effective
/// theme in [`Appearance::effective_theme`]; [`Appearance::palette`] is
/// what everything draws with then.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Appearance {
    pub theme: ThemePreference,
    pub night_light: NightLight,
    /// Filled in by app_server: the theme currently in effect.
    pub effective_theme: olo_theme::ThemeMode,
    /// Filled in by app_server: whether night mode is warming the screen now.
    pub night_light_active: bool,
    /// Deskbar's menu shows each item's icon: applications, preferences,
    /// commands.
    pub menu_icons: bool,
    /// The theme everything is drawn in: its colours, its icons, its
    /// wallpaper (an id from `olo_theme::looks::THEMES`; unknown ids draw
    /// the default). [`Request::Looks`] lists them. (`icon_theme`, in
    /// settings from before the themes were one list.)
    #[serde(alias = "icon_theme")]
    pub look: String,
    /// What the person changed of each theme, by its id (Preferences ▸
    /// Themes ▸ Customize…): colours, its icons, its wallpaper.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub custom: BTreeMap<String, olo_theme::looks::Custom>,
    /// From before the themes were one list: the theme's colour set
    /// (`theme`, `beos`, a scheme's id). Read from old settings and
    /// folded into `look` by app_server (`olo_theme::looks::migrate`);
    /// never written.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub colors: String,
    /// A new window glows for a moment, to draw the eye to it.
    pub glow_new_windows: bool,
    /// For how long (seconds).
    pub glow_seconds: u32,
    /// The pointer: empty for Olo's own (Haiku's cursors, drawn at every
    /// scale), else an installed cursor theme by its folder's name
    /// ("Adwaita", GNOME's; `olo_xdg::cursors::themes` lists them). A
    /// theme that isn't there draws Olo's own. `None` from a client built
    /// before it (app_server keeps its own), read as Olo's own:
    /// [`Self::pointer`].
    #[serde(default = "omitted_pointer", skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
}

fn omitted_pointer() -> Option<String> {
    None
}

impl Appearance {
    /// The cursor theme chosen ([`Self::pointer`]): empty for Olo's own.
    pub fn pointer(&self) -> &str {
        self.pointer.as_deref().unwrap_or_default()
    }

    /// The palette everything draws with now.
    pub fn palette(&self) -> olo_theme::Palette {
        self.palette_of(&self.look, self.effective_theme)
    }

    /// Theme `theme`'s palette in `mode`, as the person has it (their
    /// changes to its colours with it).
    pub fn palette_of(&self, theme: &str, mode: olo_theme::ThemeMode) -> olo_theme::Palette {
        use olo_theme::looks;
        match self.custom_of(theme) {
            Some(custom) => looks::customized(theme, custom, mode),
            None => looks::palette(theme, mode),
        }
    }

    /// What the person changed of theme `theme`, if anything.
    pub fn custom_of(&self, theme: &str) -> Option<&olo_theme::looks::Custom> {
        self.custom.get(olo_theme::looks::resolve(theme).id).filter(|c| !c.is_empty())
    }

    /// What tells the look in use's colours from its theme's own
    /// (`Palette::custom`): empty when none is changed.
    pub fn custom_key(&self) -> String {
        self.custom_of(&self.look).map(|c| c.key()).unwrap_or_default()
    }

    /// The icon set in use (an `olo_theme::looks::IconSet`'s id): the
    /// theme's, or the one the person gave it.
    pub fn icons(&self) -> &'static str {
        self.icons_of(&self.look)
    }

    /// Theme `theme`'s icon set, as the person has it.
    pub fn icons_of(&self, theme: &str) -> &'static str {
        use olo_theme::looks;
        match self.custom_of(theme).and_then(|c| c.icons.as_deref()) {
            Some(set) => looks::icon_set(set).id,
            None => looks::resolve(theme).icons,
        }
    }

    /// Theme `theme`'s wallpaper, as the wallpaper setting holds one: the
    /// one the person gave it, else the pack's picture the theme names.
    pub fn wallpaper_of(&self, theme: &str) -> String {
        match self.custom_of(theme).and_then(|c| c.wallpaper.clone()) {
            Some(own) => own,
            None => format!("pack:{}", olo_theme::looks::resolve(theme).wallpaper),
        }
    }

    /// Settings from before the themes were one list, made a theme (and
    /// an unknown theme, the default): `look` and `colors` as
    /// `olo_theme::looks::migrate` reads them. True if that changed
    /// anything.
    pub fn keep_current(&mut self) -> bool {
        use olo_theme::looks;
        let (theme, icons) = looks::migrate(&self.look, &self.colors);
        let changed = self.look != theme || !self.colors.is_empty();
        if let Some(icons) = icons {
            self.custom.entry(theme.to_owned()).or_default().icons.get_or_insert_with(|| icons.to_owned());
        }
        self.look = theme.to_owned();
        self.colors.clear();
        // (Nothing kept of a theme there no longer is, or with nothing changed.)
        let before = self.custom.len();
        self.custom.retain(|id, c| looks::get(id).is_some() && !c.is_empty());
        changed || self.custom.len() != before
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    Light,
    Dark,
    /// Dark between the night-light schedule's start and end times.
    Auto,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NightLightMode {
    #[default]
    Off,
    On,
    Scheduled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NightLight {
    pub mode: NightLightMode,
    /// Local time "HH:MM".
    pub start: String,
    pub end: String,
    /// Kelvin; 6500 is neutral.
    pub temperature: u32,
    /// Scheduled, it warms gradually from `start`, reaching `temperature`
    /// `gradual_minutes` later (1 to 180); at `end` it's back to neutral
    /// as ever, there or not (no shift out).
    pub gradual: bool,
    pub gradual_minutes: u32,
}

impl Default for Appearance {
    fn default() -> Self {
        Appearance {
            theme: ThemePreference::Light,
            night_light: NightLight::default(),
            effective_theme: olo_theme::ThemeMode::Light,
            night_light_active: false,
            menu_icons: true,
            look: olo_theme::looks::DEFAULT.into(),
            custom: BTreeMap::new(),
            colors: String::new(),
            glow_new_windows: false,
            glow_seconds: 5,
            pointer: Some(String::new()),
        }
    }
}

/// A theme, as [`Reply::Looks`] lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LookInfo {
    /// What `Appearance::look` holds.
    pub id: String,
    pub name: String,
    pub about: String,
    /// Its icon set (an [`IconSetInfo`]'s id), and its wallpaper as the
    /// wallpaper setting holds one: each as the person has it.
    pub icons: String,
    pub wallpaper: String,
    /// Its terminal colours' ids, light and dark (Terminal's settings).
    pub terminal_light: String,
    pub terminal_dark: String,
    /// The person has changed something of it (`Appearance::custom`).
    pub customized: bool,
}

/// A set of icons a theme can be given.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IconSetInfo {
    pub id: String,
    pub name: String,
    pub about: String,
}

/// A colour of a theme that can be changed: `appearance.custom[THEME]
/// .light[ID]` (or `.dark`) holds it, `#rrggbb`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoleInfo {
    pub id: String,
    pub name: String,
    pub about: String,
}

impl LookInfo {
    /// Every theme, as `a` has them.
    pub fn all(a: &Appearance) -> Vec<LookInfo> {
        use olo_theme::{ThemeMode, looks};
        looks::THEMES
            .iter()
            .map(|t| LookInfo {
                id: t.id.into(),
                name: t.name.into(),
                about: t.about.into(),
                icons: a.icons_of(t.id).into(),
                wallpaper: a.wallpaper_of(t.id),
                terminal_light: looks::palette(t.id, ThemeMode::Light).terminal.id,
                terminal_dark: looks::palette(t.id, ThemeMode::Dark).terminal.id,
                customized: a.custom_of(t.id).is_some(),
            })
            .collect()
    }
}

impl IconSetInfo {
    pub fn all() -> Vec<IconSetInfo> {
        olo_theme::looks::ICON_SETS.iter().map(|s| IconSetInfo { id: s.id.into(), name: s.name.into(), about: s.about.into() }).collect()
    }
}

impl RoleInfo {
    pub fn all() -> Vec<RoleInfo> {
        olo_theme::looks::ROLES.iter().map(|r| RoleInfo { id: r.id.into(), name: r.name.into(), about: r.about.into() }).collect()
    }
}

impl Default for NightLight {
    fn default() -> Self {
        NightLight { mode: NightLightMode::Off, start: "20:00".into(), end: "07:00".into(), temperature: 3600, gradual: false, gradual_minutes: 30 }
    }
}

impl NightLight {
    /// Is `minutes` (since local midnight) inside the start..end window,
    /// which may wrap past midnight?
    pub fn in_window(&self, minutes: u32) -> bool {
        let (Some(start), Some(end)) = (parse_hhmm(&self.start), parse_hhmm(&self.end)) else {
            return false;
        };
        if start <= end { minutes >= start && minutes < end } else { minutes >= start || minutes < end }
    }

    /// How far into its gradual shift a scheduled night is, `seconds`
    /// (since local midnight, with their fraction: a minute's shift steps
    /// ten times a second) in: seconds since `start`, while that is under
    /// `gradual_minutes` (and it shifts gradually at all).
    pub fn shifting(&self, seconds: f64) -> Option<f64> {
        if self.mode != NightLightMode::Scheduled || !self.gradual {
            return None;
        }
        let start = (parse_hhmm(&self.start)? * 60) as f64;
        let into = (seconds - start).rem_euclid(86_400.0);
        (into < (self.gradual_minutes.clamp(1, 180) * 60) as f64 && self.in_window((seconds / 60.0) as u32)).then_some(into)
    }
}

pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TouchpadSettings {
    pub tap_to_click: bool,
    pub tap_and_drag: bool,
    pub natural_scroll: bool,
    pub disable_while_typing: bool,
    pub clickfinger: bool,
    /// libinput accel speed, -1.0 ..= 1.0
    pub speed: f64,
    /// The tuning profile (`touchpad::PROFILES`); "custom" once changed by
    /// hand.
    pub profile: String,
    /// Olo's touch filter for pads that report pressure.
    pub filter: touchpad::TouchFilter,
    /// "adaptive" or "flat" (no acceleration).
    pub accel_profile: String,
    /// Touchpad scrolling distance, 1.0 as measured against Olo's apps.
    pub scroll_speed: f64,
    /// A flick keeps scrolling after the fingers lift (`momentum.rs`).
    pub momentum: bool,
    /// How far a flick glides, 1.0 as macOS's normal deceleration.
    pub glide: f64,
    /// After tap-and-drag lifts: "off", "timeout" or "sticky".
    pub drag_lock: String,
    /// Three-finger drag: 0 off, 3 or 4 fingers.
    pub three_finger_drag: u8,
    /// How many fingers switch workspaces when they swipe sideways: 4
    /// (the default), leaving three to go Back and Forward in the window
    /// under the pointer, or 3, which gives Back and Forward to four.
    /// app_server keeps the workspace swipe to itself, and three fingers
    /// up or down for the Overview (`swipe.rs`). `None` from a client
    /// built before it: app_server keeps the choice it has
    /// ([`Self::workspace_fingers`] reads it).
    pub workspace_swipe: Option<u8>,
    /// Whether sideways swipes go with the fingers (the default, "Natural
    /// swiping" in Preferences ▸ Touchpad & Mouse ▸ Gestures ▸ Swiping):
    /// the workspace showing slides the way they go, so fingers to the
    /// left bring in the next one, and fingers to the right go Back in a
    /// window, as a page turns. Off, both go the other way, for someone
    /// used to it on a Mac. Three fingers up open the Overview either way.
    /// Like `workspace_swipe`, a personal choice no profile sets, and
    /// `None` from a client built before it ([`Self::natural_swiping`]
    /// reads it); the kit follows it for Back and Forward
    /// (`olo_interface::set_natural_swiping`).
    pub natural_swipe: Option<bool>,
    /// Two fingers pinching reach the window under them (zooming in a
    /// browser, a picture). Off by default: a pinch made by accident
    /// while scrolling zoomed Chrome's pages.
    pub pinch_zoom: bool,
    /// Tapping (and clicking with) two fingers: "lrm" (two right-click,
    /// three middle-click) or "lmr".
    pub tap_button_map: String,
    pub clickfinger_button_map: String,
    /// Pressing both buttons at once is a middle click.
    pub middle_emulation: bool,
    /// Ignore the touchpad while the pointing stick is used.
    pub dwtp: bool,
    /// How long after typing the touchpad stays ignored, 0 for libinput's
    /// own.
    pub dwt_timeout_ms: u32,
    /// "two-finger" or "edge".
    pub scroll_method: String,
    pub left_handed: bool,
    /// Turn the touchpad off while a mouse is plugged in.
    pub off_with_mouse: bool,
    /// A pointing stick (a TrackPoint) scrolls while its middle button
    /// is held, as a ThinkPad's does.
    pub pointing_stick_scroll: bool,
    /// Mice: "adaptive" or "flat".
    pub mouse_accel_profile: String,
    /// Mice and pointing sticks scroll naturally, apart from the
    /// touchpad; `None` (and a client that predates it) follows
    /// `natural_scroll`, as every device did before.
    pub mouse_natural_scroll: Option<bool>,
}

impl TouchpadSettings {
    /// Whether mice scroll naturally: their own setting, or the touchpad's.
    pub fn mouse_natural(&self) -> bool {
        self.mouse_natural_scroll.unwrap_or(self.natural_scroll)
    }

    /// How many fingers swipe workspaces: 3, or 4 (the default).
    pub fn workspace_fingers(&self) -> u8 {
        if self.workspace_swipe == Some(3) { 3 } else { 4 }
    }

    /// Whether sideways swipes go with the fingers (the default).
    pub fn natural_swiping(&self) -> bool {
        self.natural_swipe.unwrap_or(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct KeyboardSettings {
    pub layout: String,
    pub variant: String,
    pub options: String,
    pub repeat_delay_ms: i32,
    pub repeat_rate_hz: i32,
    /// The keyboard profile in use (Mac, Windows, BeOS, or one changed or
    /// saved from them): the command key, how keys behave, and every
    /// shortcut.
    pub profile: KeyboardProfile,
    /// Profiles saved under their own names, and a platform's once changed
    /// ("Mac (Customized)"), to pick again.
    pub profiles: Vec<KeyboardProfile>,
    /// The keyboards (by name, as `Request::Keyboards` lists them) whose
    /// Alt and Super (Windows) keys change places, left and right: on a
    /// PC keyboard Alt is where a Mac's ⌘ is, so with the Mac profile the
    /// key beside the space bar is ⌘ again (Ben's ThinkPad), while an
    /// Apple keyboard on the same computer is left as it is.
    pub swap_alt_super: Vec<String>,
    /// Apple keyboards (by name, as `swap_alt_super`) whose top row types
    /// F1–F12, its printed features (brightness, volume, …) with Fn held,
    /// as macOS's "Use F1, F2, etc. keys as standard function keys".
    pub fkeys_first: Vec<String>,
    /// An ASUS laptop's display key (Fn+F7) opens Preferences ▸ Display.
    /// Off to begin with: the firmware sends Super, then P a millisecond
    /// later, which a quick Super+P also does. An older client omits
    /// this field, so app_server keeps the current value. Defaults sends
    /// `Some(false)`. Revert sends the value from when the panel opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asus_display_key: Option<bool>,
    /// An Apple keyboard's Globe (Fn) key pressed and let go alone shows
    /// the emoji picker, as on a Mac.
    pub globe_emoji: bool,
    /// Num Lock is on when Olo starts (and is set so when this
    /// changes); the Num Lock key still toggles it.
    pub num_lock: bool,
    /// A letter held in a text field shows its accents to pick from
    /// (app_server's `accents`), as macOS does. `None` follows the
    /// profile: on for the Mac profile, off for Windows and BeOS.
    /// Picking a profile of another platform sets it to that platform's
    /// (`pick_profile`). An older client omits this field, so app_server
    /// keeps the current value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accents: Option<bool>,
    /// Before keyboard profiles (read once, into `profile`): ⌘ was the
    /// command key, Caps Lock a Ctrl, a tap of ⌘ the palette.
    #[serde(skip_serializing)]
    pub command_key: Option<bool>,
    #[serde(skip_serializing)]
    pub caps_lock_control: Option<bool>,
    #[serde(skip_serializing)]
    pub find_on_command_tap: Option<bool>,
    /// Apps that keep physical Ctrl for themselves (terminals): ⌘ reaches
    /// them as Ctrl+Shift, so Ctrl+C still interrupts. Matched on app_id.
    pub terminal_apps: Vec<String>,
    /// Web browsers: ⌘⇧[ / ⌘⇧] and ⌘⌥← / ⌘⌥→ reach them as the tab
    /// before / after (Ctrl+PgUp / Ctrl+PgDn), as in Olo's own apps.
    /// (⌘[ / ⌘] are Back / Forward, Alt+← / Alt+→, in every program that
    /// isn't Olo's.) Matched on app_id.
    pub browser_apps: Vec<String>,
    /// Keyboard hints: pressing Control twice quickly puts a letter on
    /// everything that can be picked (windows, controls, menu items);
    /// typing one picks it, or letters what's inside it.
    pub hints: bool,
    /// Moving and resizing a window from anywhere in it with a key held
    /// (Preferences ▸ Keyboard), as KDE, Xfce and X11's window managers
    /// do: the key and the left button move it, the key and the right
    /// button resize it from the nearest edge or corner. `None` from a
    /// client built before it (app_server keeps its own), read as off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drag_windows: Option<DragKey>,
    /// How quickly a double press (Control twice, for hints) must come,
    /// in milliseconds: the second press within this of the first.
    pub double_press_ms: u32,
    /// What the built-in power button does, pressed and held.
    pub power_button: power_button::PowerButton,
}

/// [`Request::Chord`]'s answer: a first chord and what it begins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChordInfo {
    /// The first chord, as profiles write it ("Ctrl+Alt+Cmd+Z"); None:
    /// none waits (and none was asked about).
    pub first: Option<String>,
    /// As the profile's platform writes it ("⌃⌥⌘Z").
    pub label: String,
    /// What the group is (Zoom, Float, Move: the window menu's submenu
    /// its shortcuts are in), if all it begins is one's.
    pub name: Option<String>,
    /// It is waiting for its second chord now.
    pub waiting: bool,
    pub options: Vec<ChordOption>,
}

/// One thing a group's second chord can pick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChordOption {
    /// The second chord, as profiles write it ("V") and as the
    /// profile's platform does.
    pub keys: String,
    pub label: String,
    /// The shortcut's id (`shortcuts::SHORTCUTS`, or an app's:
    /// `app_keys::APP_KEYS`) and what it's called.
    pub id: String,
    pub title: String,
    /// It's so already (the workspace the focused window is on): shown
    /// stepped back, as its menu's item is checked and dimmed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
    /// A setting that's on (Always Float Its App while its app floats):
    /// shown checked as its menu's item is, and still to be chosen (it
    /// turns it off), not stepped back as `current` is (Neon's review,
    /// 2026-11-28).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checked: bool,
}

/// [`Request::Snap`]'s answer: the window being dragged and the guide
/// shown in the bottom right of its display.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnapInfo {
    /// The window dragged (None: none is, and no guide is shown).
    pub window: Option<u64>,
    /// The display the guide is on.
    pub output: Option<String>,
    /// Where the guide panel sits on the display, global logical pixels
    /// (None while no move is active).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<Frame>,
    /// Every key listed on the guide: the nine screen places and any
    /// lines below the picture (Unlock and swap windows).
    pub pads: Vec<SnapPad>,
    /// Total guide pictures rasterized since app_server started (0 until a
    /// move shows the guide; stays unchanged during pointer motion on one
    /// display and while idle).
    #[serde(default)]
    pub pictures_made: u64,
    /// Total guide render elements placed into frames since app_server
    /// started (stays unchanged while no window is being moved).
    #[serde(default)]
    pub elements_placed: u64,
}

/// One key entry listed on the drag guide.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapPad {
    /// The key that puts the window there.
    pub letter: String,
    /// What it is: a part of the display (`TopLeft`, `Left`, `Top`…),
    /// `Whole`, `Unlock`, or `Window N` (that window's place: the two swap).
    pub place: String,
    /// Where this entry sits on the guide panel, global logical pixels
    /// (the key cap's rectangle on the screen picture, or the line's
    /// rectangle below it; inside [`SnapInfo::guide`]).
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Always `false`: pointer motion never selects a place (kept for wire
    /// compatibility with older tools).
    pub inside: bool,
    /// True in auto-tiling mode when pressing this key locks the window
    /// into that slot while remaining windows auto-tile around it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock: bool,
}

/// [`Request::Overview`]'s answer: what the overview shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OverviewInfo {
    /// It is out (not leaving).
    pub shown: bool,
    /// The app Overview's app: only its windows are shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Each display's workspaces, global logical pixels.
    pub panes: Vec<OverviewPane>,
    /// Each window, where it shows in its pane and the letter that picks
    /// it (a click there does the same).
    pub windows: Vec<OverviewWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverviewPane {
    pub output: String,
    pub workspace: u32,
    /// The workspace showing.
    pub current: bool,
    /// The New Workspace pane (`workspace`: the empty one it stands for):
    /// a window dragged onto it goes there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
    pub frame: Frame,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverviewWindow {
    pub id: WindowId,
    pub title: String,
    pub app_id: String,
    pub output: String,
    pub workspace: u32,
    pub frame: Frame,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter: Option<String>,
    /// Ringed: under the pointer, or the arrows' choice.
    pub chosen: bool,
}

/// A held letter's accents, as app_server shows them over its text
/// field: the letter typed, what can take its place (in the panel's
/// order: the key 1 picks the first), the one chosen with ← and → (None
/// before either is pressed), and the panel (global logical pixels).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccentsInfo {
    pub letter: String,
    pub choices: Vec<String>,
    #[serde(default)]
    pub chosen: Option<usize>,
    pub frame: Frame,
}

/// One keyboard hint: the letters that pick it, where it is (global
/// logical pixels), and what it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HintInfo {
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Its name ("Save", a window's title), if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// AccessKit's role ("Button", "MenuItem", …), "Window", or "Group" for
    /// a part of a window whose own hints come next.
    pub role: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            workspace_count: 4,
            // BeOS R5's default desktop blue, then a few Haiku-ish alternates.
            workspace_colors: vec![[51, 102, 152], [0, 128, 128], [102, 51, 153], [96, 96, 96]],
            // A new install starts with the default theme's own wallpaper
            // (`olo_xdg::themes::wallpaper`: Classic's, the dunes).
            wallpaper: Some("pack:olo-dunes".into()),
            focus_follows_mouse: false,
            touchpad: TouchpadSettings::default(),
            keyboard: KeyboardSettings::default(),
            mouse_speed: 0.0,
            wheel_speed: 1.0,
            tip_delay_ms: TIP_DELAY_MS,
            mice: Default::default(),
            tab_font_size: 12.0,
            tab_title_chars: 100,
            unread_dot_fades: true,
            unread_dot_fade_seconds: UNREAD_DOT_FADE_SECONDS,
            unread_dot_fade_read: false,
            appearance: Appearance::default(),
            language: String::new(),
            display: DisplaySettings::default(),
            power: PowerSettings::default(),
            screen_saver: ScreenSaverSettings::default(),
            hot_corners: Some(HotCorners::default()),
            clock: ClockSettings::default(),
            shortcuts: None,
            tiling: TilingSettings::default(),
            tracker: TrackerSettings::default(),
            chrome: ChromeSettings::default(),
            browser: browser::BrowserSettings::default(),
            check_for_system_updates: Some(true),
            camera: CameraSettings::default(),
            rex: RexSettings::default(),
            screen_recording: ScreenRecordingSettings::default(),
            video: VideoSettings::default(),
            startup_sound: true,
            startup_chime: StartupChime::default(),
            input_thread: false,
            keep_core: true,
            terminal: TerminalSettings::default(),
            security: SecuritySettings::default(),
            ai: AiSettings::default(),
            deskbar: deskbar::DeskbarSettings::default(),
        }
    }
}

impl Default for TouchpadSettings {
    fn default() -> Self {
        TouchpadSettings {
            tap_to_click: true,
            tap_and_drag: false,
            natural_scroll: false,
            disable_while_typing: true,
            clickfinger: true,
            speed: 0.0,
            profile: "macbook".into(),
            filter: touchpad::TouchFilter::default(),
            accel_profile: "adaptive".into(),
            scroll_speed: 1.0,
            momentum: true,
            glide: 1.0,
            drag_lock: "off".into(),
            three_finger_drag: 0,
            workspace_swipe: None,
            natural_swipe: None,
            pinch_zoom: false,
            tap_button_map: "lrm".into(),
            clickfinger_button_map: "lrm".into(),
            middle_emulation: false,
            dwtp: true,
            dwt_timeout_ms: 0,
            scroll_method: "two-finger".into(),
            left_handed: false,
            off_with_mouse: false,
            pointing_stick_scroll: true,
            mouse_accel_profile: "adaptive".into(),
            mouse_natural_scroll: None,
        }
    }
}

/// The key held to move or resize a window from anywhere in it
/// (`KeyboardSettings::drag_windows`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DragKey {
    #[default]
    Off,
    /// Left Alt. Right Alt can act as AltGr.
    Alt,
    /// The Super key (⌘ on a Mac's keyboard, the Windows key).
    Super,
}

impl DragKey {
    pub const ALL: [DragKey; 3] = [DragKey::Off, DragKey::Alt, DragKey::Super];

    /// Its name where it's chosen.
    pub fn name(self) -> &'static str {
        match self {
            DragKey::Off => "Off",
            DragKey::Alt => "Left Alt",
            DragKey::Super => "Super (⌘, the Windows key)",
        }
    }
}

impl KeyboardSettings {
    /// The key that moves and resizes windows from anywhere in them, if any.
    pub fn drag_key(&self) -> DragKey {
        self.drag_windows.unwrap_or_default()
    }

    /// Whether an ASUS laptop's display key (Fn+F7) is Olo's: off until
    /// the person turns it on.
    pub fn asus_display_key(&self) -> bool {
        self.asus_display_key.unwrap_or(false)
    }

    /// Whether holding a letter shows its accents: the person's choice,
    /// else the profile's platform's (on for the Mac's).
    pub fn accents(&self) -> bool {
        self.accents.unwrap_or_else(|| Self::accents_for(self.profile.platform))
    }

    /// Whether holding a letter shows its accents to begin with, under a
    /// profile of `platform`'s.
    pub fn accents_for(platform: Platform) -> bool {
        platform == Platform::Mac
    }
}

impl Default for KeyboardSettings {
    fn default() -> Self {
        KeyboardSettings {
            layout: "us".into(),
            variant: String::new(),
            options: String::new(),
            repeat_delay_ms: 300,
            repeat_rate_hz: 35,
            profile: KeyboardProfile::default(),
            profiles: Vec::new(),
            swap_alt_super: Vec::new(),
            fkeys_first: Vec::new(),
            asus_display_key: None,
            globe_emoji: true,
            num_lock: true,
            accents: None,
            command_key: None,
            caps_lock_control: None,
            find_on_command_tap: None,
            hints: false,
            drag_windows: None,
            double_press_ms: 400,
            power_button: power_button::PowerButton::default(),
            terminal_apps: ["olo.terminal", "org.gnome.Ptyxis", "org.gnome.Console", "org.gnome.Terminal", "com.mitchellh.ghostty", "foot", "kitty", "Alacritty", "org.wezfurlong.wezterm"]
                .map(String::from)
                .to_vec(),
            browser_apps: ["google-chrome", "google-chrome-beta", "google-chrome-unstable", "chromium", "chromium-browser", "brave-browser", "microsoft-edge", "firefox", "org.mozilla.firefox"]
                .map(String::from)
                .to_vec(),
        }
    }
}

impl Settings {
    pub fn workspace_color(&self, index: u32) -> [u8; 3] {
        self.workspace_colors.get(index as usize).or_else(|| self.workspace_colors.first()).copied().unwrap_or([51, 102, 152])
    }

    /// Settings saved before keyboard profiles: their command key, Caps
    /// Lock, tap and shortcuts become the profile's, a Mac's (named
    /// "Mac (Customized)" if they aren't as a Mac's come). Done on load
    /// and on every change given (a backup restored from then). And
    /// settings from the dots' first day: their five seconds become the
    /// one the dots come with now, once.
    pub fn migrate(&mut self) {
        if !std::mem::replace(&mut self.unread_dot_fade_read, true) && self.unread_dot_fade_seconds == UNREAD_DOT_FADE_SECONDS_AT_FIRST {
            self.unread_dot_fade_seconds = UNREAD_DOT_FADE_SECONDS;
        }
        let k = &mut self.keyboard;
        let old = self.shortcuts.take();
        if k.command_key.is_none() && k.caps_lock_control.is_none() && k.find_on_command_tap.is_none() && old.is_none() {
            return;
        }
        let p = &mut k.profile;
        if let Some(on) = k.command_key.take() {
            p.command_key = if on { CommandKey::Command } else { CommandKey::Control };
        }
        if let Some(on) = k.caps_lock_control.take() {
            p.caps_lock_control = on;
        }
        if let Some(on) = k.find_on_command_tap.take() {
            p.palette_on_tap = on;
        }
        p.shortcuts.extend(old.unwrap_or_default());
        k.profile_changed();
    }
}

impl KeyboardSettings {
    /// The profiles to pick from: Mac, Windows and BeOS as they come, then
    /// those saved.
    pub fn choices(&self) -> Vec<KeyboardProfile> {
        let mut all: Vec<KeyboardProfile> = Platform::ALL.into_iter().map(KeyboardProfile::builtin).collect();
        all.extend(self.profiles.iter().filter(|p| !Platform::ALL.iter().any(|b| b.name() == p.name)).cloned());
        all
    }

    /// The profile in use was changed by hand: renamed if it was a
    /// platform's ("Mac (Customized)"), and kept among the saved ones so
    /// picking another doesn't lose it.
    pub fn profile_changed(&mut self) {
        self.profile.changed();
        if !Platform::ALL.iter().any(|b| b.name() == self.profile.name) {
            self.save_profile();
        }
    }

    /// Keep the profile in use among the saved ones, under its name.
    pub fn save_profile(&mut self) {
        match self.profiles.iter_mut().find(|p| p.name == self.profile.name) {
            Some(p) => *p = self.profile.clone(),
            None => self.profiles.push(self.profile.clone()),
        }
    }

    /// Use the profile named `name` (from [`Self::choices`]).
    pub fn pick_profile(&mut self, name: &str) -> bool {
        match self.choices().into_iter().find(|p| p.name == name) {
            Some(p) => {
                // (Another platform's keys: its own default for accents.)
                if p.platform != self.profile.platform {
                    self.accents = Some(Self::accents_for(p.platform));
                }
                self.profile = p;
                true
            }
            None => false,
        }
    }
}

pub fn socket_path() -> Option<PathBuf> {
    std::env::var_os(SOCKET_ENV).map(PathBuf::from)
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("{SOCKET_ENV} is not set; not running under Olo's app_server")]
    NoSocket,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("app_server: {0}")]
    Server(String),
    #[error("app_server closed the connection")]
    Closed,
}

/// A blocking connection to app_server.
pub struct Client {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
}

/// An xdg-activation token from app_server ([`Request::ActivationToken`])
/// for a program about to be started, unless the environment already
/// carries one (a launch from a click); None after `timeout` or outside
/// Olo. Set it as `XDG_ACTIVATION_TOKEN`, so the window the program opens,
/// or the running instance it hands its work to, comes forward.
pub fn launch_activation_token(timeout: std::time::Duration) -> Option<String> {
    if std::env::var_os("XDG_ACTIVATION_TOKEN").is_some() {
        return None;
    }
    issue_activation_token(timeout)
}

/// A token from app_server that brings forward whatever window uses it
/// ([`Request::ActivationToken`]), whatever is in our environment (a
/// token there may be our opener's own, long spent): None if app_server
/// doesn't answer within `timeout`.
pub fn issue_activation_token(timeout: std::time::Duration) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let token = Client::connect().and_then(|mut c| c.request(&Request::ActivationToken));
        if let Ok(Reply::ActivationToken { token }) = token {
            let _ = tx.send(token);
        }
    });
    rx.recv_timeout(timeout).ok()
}

impl Client {
    pub fn connect() -> Result<Self, ClientError> {
        Self::connect_to(&socket_path().ok_or(ClientError::NoSocket)?)
    }

    /// Connect to the app_server listening at `path` (another session's).
    pub fn connect_to(path: &std::path::Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(path)?;
        Ok(Client { reader: BufReader::new(stream.try_clone()?), writer: stream })
    }

    /// Its answers waited for `limit` at most (one app_server asked among
    /// several, an agent screen's that may be stuck: the asking goes on).
    pub fn answers_within(self, limit: std::time::Duration) -> Self {
        let _ = self.writer.set_read_timeout(Some(limit));
        let _ = self.writer.set_write_timeout(Some(limit));
        self
    }

    pub fn request(&mut self, req: &Request) -> Result<Reply, ClientError> {
        self.send(req)?;
        loop {
            match self.read()? {
                // Events can interleave with replies on a subscribed connection.
                Reply::Event { .. } => continue,
                Reply::Error { message } => return Err(ClientError::Server(message)),
                reply => return Ok(reply),
            }
        }
    }

    pub fn send(&mut self, req: &Request) -> Result<(), ClientError> {
        let mut line = serde_json::to_vec(req)?;
        line.push(b'\n');
        self.writer.write_all(&line)?;
        Ok(())
    }

    /// Read the next line (a reply or, when subscribed, an event).
    pub fn read(&mut self) -> Result<Reply, ClientError> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(ClientError::Closed);
        }
        Ok(serde_json::from_str(&line)?)
    }

    /// A handle on the connection that can shut it (from another thread,
    /// to end a [`Client::read`] waiting on it, and with it what the
    /// connection holds: grabbed keys, a `KeepAwake`).
    pub fn closer(&self) -> std::io::Result<UnixStream> {
        self.writer.try_clone()
    }

    /// Consume this client as an event stream: every event (after
    /// sending Subscribe).
    pub fn into_events(mut self) -> Result<impl Iterator<Item = Result<Event, ClientError>>, ClientError> {
        match self.request(&Request::Subscribe)? {
            Reply::Ok => {}
            other => return Err(ClientError::Server(format!("unexpected reply {other:?}"))),
        }
        Ok(self.events())
    }

    /// Consume this client as a stream of only these kinds of event
    /// ([`EventKind`]). An app_server from before kinds sends them all
    /// (so match on the events wanted, and filter `OwnWindows`' by pid).
    pub fn into_events_of(mut self, kinds: &[EventKind]) -> Result<impl Iterator<Item = Result<Event, ClientError>>, ClientError> {
        match self.subscribe_to(kinds) {
            Ok(()) => {}
            Err(ClientError::Server(_)) => self.subscribe()?,
            Err(e) => return Err(e),
        }
        Ok(self.events())
    }

    /// Ask for only these kinds of event on this connection, keeping the
    /// connection for more requests ([`Client::into_subscribed_events`],
    /// [`Request::Announce`]). An app_server that doesn't know one of the
    /// kinds answers an error, leaving the connection open for another
    /// subscription; the error says so.
    pub fn subscribe_to(&mut self, kinds: &[EventKind]) -> Result<(), ClientError> {
        match self.request(&Request::SubscribeTo { events: kinds.to_vec() })? {
            Reply::Ok => Ok(()),
            other => Err(ClientError::Server(format!("unexpected reply {other:?}"))),
        }
    }

    /// Ask for every event (an older app_server's only subscription).
    pub fn subscribe(&mut self) -> Result<(), ClientError> {
        match self.request(&Request::Subscribe)? {
            Reply::Ok => Ok(()),
            other => Err(ClientError::Server(format!("unexpected reply {other:?}"))),
        }
    }

    /// Consume a connection already subscribed (`subscribe_to` or
    /// `subscribe`) as its events.
    pub fn into_subscribed_events(self) -> impl Iterator<Item = Result<Event, ClientError>> {
        self.events()
    }

    /// Announce this program on the roster ([`Request::Announce`]), and
    /// read the announcement's reply while keeping any directed events
    /// that arrived first ([`Event::QuitRequested`]). The subscription is
    /// set up before the announcement, and events that arrive while the
    /// reply is read are returned here rather than dropped, so a `QuitApp`
    /// sent the moment the program is listed is never lost. The
    /// connection stays open for [`Client::into_subscribed_events`] (or a
    /// server from before the roster may be waited on for its end).
    pub fn announce(&mut self, app_id: &str) -> Result<Vec<Event>, ClientError> {
        match self.subscribe_to(&[]) {
            Ok(()) => {}
            Err(ClientError::Server(_)) => self.subscribe()?,
            Err(e) => return Err(e),
        }
        self.send(&Request::Announce { app_id: app_id.to_owned() })?;
        let mut pending = Vec::new();
        loop {
            match self.read()? {
                Reply::Event { event } => pending.push(event),
                Reply::Error { message } => return Err(ClientError::Server(message)),
                Reply::Ok => return Ok(pending),
                other => return Err(ClientError::Server(format!("unexpected reply {other:?}"))),
            }
        }
    }

    fn events(mut self) -> impl Iterator<Item = Result<Event, ClientError>> {
        std::iter::from_fn(move || match self.read() {
            Ok(Reply::Event { event }) => Some(Ok(event)),
            Ok(_) => None,
            Err(ClientError::Closed) => None,
            Err(e) => Some(Err(e)),
        })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn an_old_keyboard_list_cannot_offer_the_display_key() {
        let reply: Reply = serde_json::from_str(r#"{"type":"keyboards","names":["ASUSTeK Computer Inc. N-KEY Device"]}"#).unwrap();
        assert!(matches!(reply, Reply::Keyboards { asus_display_key: false, .. }));
    }

    #[test]
    fn the_op_link_follows_the_manager_without_losing_the_users_choice() {
        let mut passwords = PasswordsSecurity { op_cli: true, ..Default::default() };
        assert!(passwords.provides_op());
        passwords.manager = PasswordManager::OnePassword;
        assert!(!passwords.provides_op());
        passwords.manager = PasswordManager::Olo;
        assert!(passwords.provides_op());
        passwords.op_cli = false;
        assert!(!passwords.provides_op());
    }

    #[test]
    fn preferences_can_tell_an_older_server_from_explicit_password_defaults() {
        for settings in [r#"{}"#, r#"{"security":{}}"#, r#"{"security":{"passwords":{"ssh_agent":false}}}"#] {
            let old: Settings = serde_json::from_str(settings).unwrap();
            let p = &old.security.passwords;
            assert!(p.manager_omitted.0 && p.unlock_with_screen_omitted.0);
            assert_eq!(p.manager, PasswordManager::Olo);
            assert!(p.unlock_with_screen);
            let wire = serde_json::to_value(&old).unwrap();
            let passwords = &wire["security"]["passwords"];
            assert!(passwords.get("manager_omitted").is_none() && passwords.get("unlock_with_screen_omitted").is_none());
            let back: Settings = serde_json::from_value(wire).unwrap();
            assert_eq!(old, back);
            let p = back.security.passwords;
            assert!(!p.manager_omitted.0 && !p.unlock_with_screen_omitted.0);
        }
    }

    /// Tracker's columns: a settings file from before the width was
    /// saved has the width Tracker comes with; one that says anything
    /// is held to the least and the most where it is used, and kept as
    /// it was written.
    #[test]
    fn trackers_column_width_is_saved_and_held_within_its_range() {
        let before: Settings = serde_json::from_str(r#"{"tracker":{"default_view":"List"}}"#).unwrap();
        assert_eq!(before.tracker.default_view, FolderView::List);
        assert_eq!((before.tracker.column_width, before.tracker.column()), (TrackerSettings::COLUMN_WIDTH, 220));
        let none: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(none.tracker, TrackerSettings::default());
        let mut s = Settings::default();
        s.tracker.column_width = 312;
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.tracker.column(), 312);
        for (saved, used) in [(0, 140), (139, 140), (140, 140), (520, 520), (521, 520), (u16::MAX, 520)] {
            s.tracker.column_width = saved;
            assert_eq!(s.tracker.column(), used, "{saved}");
        }
    }

    /// Rex's part: a settings file from before it has the defaults (the
    /// three notices on, this computer's own sessions granted
    /// everything, no host known); a host not known, or known and
    /// granted nothing, may do nothing; and it is kept as written.
    #[test]
    fn rex_grants_nothing_until_the_person_does() {
        let none: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(none.rex, RexSettings::default());
        assert!(none.rex.notify_blocked && none.rex.notify_done && none.rex.notify_failed);
        assert!(!none.rex.notify_minded_subagents);
        assert_eq!(none.rex.grants("local"), RexGrants::all());
        assert_eq!(none.rex.grants(""), RexGrants::all());
        assert!(!none.rex.grants("somewhere").any());
        let mut s = Settings::default();
        s.rex.hosts.push(RexHost {
            id: "h1".into(),
            label: "Build box".into(),
            endpoint: "ssh://build".into(),
            connect_at_start: true,
            grants: RexGrants { open_links: true, ..Default::default() },
            moved_to: None,
        });
        s.rex.hosts.push(RexHost { id: "h2".into(), label: "Elsewhere".into(), endpoint: "https://elsewhere.example".into(), ..Default::default() });
        s.rex.notify_done = false;
        s.rex.notify_minded_subagents = true;
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.rex, s.rex);
        assert!(back.rex.notify_minded_subagents);
        assert!(back.rex.grants("h1").open_links && !back.rex.grants("h1").clipboard);
        assert!(!back.rex.grants("h2").any());
        // A file that names only some of it keeps the rest at its defaults.
        let part: Settings = serde_json::from_str(r#"{"rex":{"notify_failed":false,"hosts":[{"id":"x","endpoint":"ssh://x"}]}}"#).unwrap();
        assert!(part.rex.notify_blocked && !part.rex.notify_failed && !part.rex.notify_minded_subagents);
        assert!(part.rex.notify_minded_subagents_omitted.0);
        let explicit_false: Settings = serde_json::from_str(r#"{"rex":{"notify_minded_subagents":false}}"#).unwrap();
        assert!(!explicit_false.rex.notify_minded_subagents && !explicit_false.rex.notify_minded_subagents_omitted.0);
        assert!(none.rex.notify_minded_subagents_omitted.0 && !back.rex.notify_minded_subagents_omitted.0);
        assert_eq!(part.rex.hosts[0].label, "");
        assert!(!part.rex.hosts[0].grants.any() && !part.rex.hosts[0].connect_at_start);
    }

    /// The red dots fade over a second as they come. Settings saved the
    /// day they came held five, which nobody had chosen: one, once they
    /// are read. A time chosen (another then, or five since) stays.
    #[test]
    fn the_dots_first_day_five_seconds_become_one() {
        assert_eq!(Settings::default().unread_dot_fade(), std::time::Duration::from_secs(1));
        let mut first_day: Settings = serde_json::from_str(r#"{"unread_dot_fades":true,"unread_dot_fade_seconds":5}"#).unwrap();
        first_day.migrate();
        assert_eq!(first_day.unread_dot_fade(), std::time::Duration::from_secs(1));
        // Five, chosen in Preferences after that: saved, read again, still five.
        first_day.unread_dot_fade_seconds = 5;
        let mut chosen: Settings = serde_json::from_str(&serde_json::to_string(&first_day).unwrap()).unwrap();
        chosen.migrate();
        assert_eq!(chosen.unread_dot_fade_seconds, 5);
        let mut ten: Settings = serde_json::from_str(r#"{"unread_dot_fade_seconds":10}"#).unwrap();
        ten.migrate();
        assert_eq!(ten.unread_dot_fade_seconds, 10);
    }

    #[test]
    fn settings_before_profiles_become_one() {
        // As saved before: nothing changed but Caps Lock.
        let old = r#"{"keyboard":{"command_key":true,"caps_lock_control":false,"find_on_command_tap":false,"hints":true},"shortcuts":{}}"#;
        let mut s: Settings = serde_json::from_str(old).unwrap();
        s.migrate();
        let k = &s.keyboard;
        assert_eq!((k.profile.name.as_str(), k.profile.caps_lock_control, k.hints), ("Mac (Customized)", false, true));
        assert_eq!(k.profiles.len(), 1);
        let saved = serde_json::to_value(&s).unwrap();
        assert!(saved.get("shortcuts").is_none() && saved["keyboard"].get("command_key").is_none(), "{saved}");
        // As a Mac's come, with a shortcut of its own.
        let old = r#"{"keyboard":{"command_key":true,"caps_lock_control":true},"shortcuts":{"lock":["Ctrl+Cmd+L"]}}"#;
        let mut s: Settings = serde_json::from_str(old).unwrap();
        s.migrate();
        assert_eq!(s.keyboard.profile.shortcuts["lock"], ["Ctrl+Cmd+L"]);
        assert_eq!(s.keyboard.profile.name, "Mac (Customized)");
        // Nothing changed: a Mac's.
        let mut s: Settings = serde_json::from_str(r#"{"keyboard":{"command_key":true},"shortcuts":{}}"#).unwrap();
        s.migrate();
        assert_eq!(s.keyboard.profile, KeyboardProfile::default());
        assert!(s.keyboard.profiles.is_empty());
        // Picking another keeps the changed one to come back to.
        let mut k = KeyboardSettings::default();
        k.profile.palette_on_tap = true;
        k.profile_changed();
        assert!(k.pick_profile("BeOS"));
        assert_eq!(k.profile.command_key, CommandKey::Alt);
        assert!(k.pick_profile("Mac (Customized)") && k.profile.palette_on_tap);
        assert_eq!(k.choices().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Mac", "Windows", "BeOS", "Mac (Customized)"]);
    }

    #[test]
    fn displays_numbered_left_to_right() {
        let out = |name: &str, x: i32, mirror: Option<&str>| OutputInfo {
            name: name.into(),
            key: name.into(),
            make: String::new(),
            model: String::new(),
            physical_size_mm: (0, 0),
            modes: Vec::new(),
            current_mode: None,
            scale: 1.0,
            position: (x, 0),
            rotation: 0,
            main: false,
            mirror_of: mirror.map(Into::into),
            off: false,
            dark: false,
            brightness: None,
            number: None,
            panel: None,
            vrr: None,
            color: None,
            color_mode: None,
            hdr: None,
            sdr_nits: color::SDR_NITS,
            hdr_needs_boot: false,
            touch: None,
            auto_rotate: None,
            auto_brightness: None,
        };
        let one = [out("eDP-1", 0, None), out("HDMI-A-1", 0, Some("eDP-1"))];
        assert_eq!(display_number(&one, "eDP-1"), None);
        assert_eq!(workspace_name(display_number(&one, "eDP-1"), 0), "Workspace 1");
        // No main display: the leftmost is 0.
        let three = [out("eDP-1", 4480, None), out("DP-1", 1920, None), out("DP-2", 0, None), out("HDMI-A-1", 0, Some("DP-2"))];
        let numbers: Vec<Option<i32>> = ["DP-2", "DP-1", "eDP-1", "HDMI-A-1"].iter().map(|o| display_number(&three, o)).collect();
        assert_eq!(numbers, [Some(0), Some(1), Some(2), None]);
        assert_eq!(workspace_name(Some(2), 3), "D2 Workspace 4");
        // From the main display: the one left of it is −1.
        let main = [out("eDP-1", 4480, None), OutputInfo { main: true, ..out("DP-1", 1920, None) }, out("DP-2", 0, None)];
        let numbers: Vec<Option<i32>> = ["DP-2", "DP-1", "eDP-1"].iter().map(|o| display_number(&main, o)).collect();
        assert_eq!(numbers, [Some(-1), Some(0), Some(1)]);
        assert_eq!(workspace_name(Some(-1), 1), "D−1 Workspace 2");
        assert_eq!(display_label(0), "D0");
    }
    use super::*;

    /// Deskbar's clock as the person reads it, and as Preferences shows it
    /// beside the clock's settings: the date names the day, so the time
    /// never does (a box that added it to the time was offered, and
    /// Deskbar never followed it: QA 006).
    #[test]
    fn deskbars_date_names_the_day_and_its_time_does_not() {
        assert_eq!(ClockSettings::date(2, 11, 1), "Tue Dec 1");
        assert_eq!(ClockSettings::date(0, 0, 31), "Sun Jan 31");
        let clock = ClockSettings { twenty_four_hour: false, show_seconds: true, show_day: false };
        assert_eq!(clock.format(12, 37, 5, 2), "12:37:05 PM");
    }

    /// What asking a mode's choice costs: the compositor asks at each key
    /// and click (`cargo test --release -p olo-protocol
    /// what_a_modes_choice_costs -- --ignored --nocapture`).
    #[test]
    #[ignore = "a timing, to read"]
    fn what_a_modes_choice_costs() {
        use power_mode::Mode;
        let mut p = PowerSettings::default();
        for (label, customized) in [("no mode changed", false), ("every mode changed", true)] {
            if customized {
                for mode in Mode::ALL {
                    p.choose(mode, |c| {
                        *c = ModeChoices { limit_refresh: Some(mode != Mode::PowerSaver), dim_at_rest: Some(mode != Mode::PowerSaver), boost_after_input: Some(mode != Mode::Performance) }
                    });
                }
            }
            let n = 2_000_000u32;
            let t = std::time::Instant::now();
            let mut on = 0u32;
            for i in 0..n {
                on += u32::from(std::hint::black_box(&p).boosts_after_input(Mode::ALL[(i % 3) as usize]));
            }
            println!("{label}: {:.1} ns ({on})", t.elapsed().as_secs_f64() * 1e9 / f64::from(n));
        }
    }

    /// A mode does in the session what it comes doing until the person
    /// chooses otherwise for that mode; a choice of what it does anyway
    /// is no choice, and a mode with none isn't kept.
    #[test]
    fn a_power_modes_own_choices() {
        use power_mode::Mode;
        let mut p = PowerSettings::default();
        for mode in Mode::ALL {
            assert_eq!((p.limits_refresh(mode), p.dims_at_rest(mode), p.boosts_after_input(mode)), (mode == Mode::PowerSaver, mode == Mode::PowerSaver, mode == Mode::Performance));
        }
        p.choose(Mode::Balanced, |c| c.dim_at_rest = Some(true));
        p.choose(Mode::PowerSaver, |c| c.limit_refresh = Some(false));
        assert!(p.dims_at_rest(Mode::Balanced) && !p.limits_refresh(Mode::PowerSaver) && p.dims_at_rest(Mode::PowerSaver) && !p.dims_at_rest(Mode::Performance));
        assert_eq!(p.modes.len(), 2);
        // Back to what the mode does anyway: nothing kept.
        p.choose(Mode::Balanced, |c| c.dim_at_rest = Some(false));
        p.choose(Mode::Performance, |c| c.boost_after_input = Some(true));
        assert_eq!(p.modes.keys().collect::<Vec<_>>(), ["power-saver"]);
        // Settings from before have none, and read as the modes come.
        let old: PowerSettings = serde_json::from_str(r#"{"saver_percent":10}"#).unwrap();
        assert!(old.modes.is_empty() && old.limits_refresh(Mode::PowerSaver));
    }

    /// A touch screen's touches are taken unless its display says
    /// otherwise; off is kept, merged like the rest.
    #[test]
    fn touch_is_on_unless_turned_off() {
        let mut d = DisplaySettings::default();
        assert!(d.touch_for("eDP-1", "eDP-1"));
        d.outputs.insert("eDP-1".into(), OutputConfig { touch: Some(false), ..Default::default() });
        assert!(!d.touch_for("eDP-1", "eDP-1"));
        let merged = OutputConfig { brightness: Some(0.5), ..Default::default() }.or(&OutputConfig { touch: Some(false), ..Default::default() });
        assert_eq!(merged.touch, Some(false));
        // (On isn't written: it's the default.)
        let on = serde_json::to_string(&OutputConfig::default()).unwrap();
        assert!(!on.contains("touch"), "{on}");
    }

    #[test]
    fn display_settings_merge_key_and_connector() {
        let mut d = DisplaySettings::default();
        // Position saved by connector (older versions), brightness by key.
        d.outputs.insert("DP-1".into(), OutputConfig { position: Some((1920, 1016)), ..Default::default() });
        d.outputs.insert("Apple Studio 1".into(), OutputConfig { brightness: Some(0.5), ..Default::default() });
        let c = d.config("Apple Studio 1", "DP-1").unwrap();
        assert_eq!((c.position, c.brightness), (Some((1920, 1016)), Some(0.5)));
        // Changing it moves everything to the key.
        d.config_mut("Apple Studio 1", "DP-1").scale = Some(1.5);
        assert!(!d.outputs.contains_key("DP-1"));
        let c = &d.outputs["Apple Studio 1"];
        assert_eq!((c.position, c.brightness, c.scale), (Some((1920, 1016)), Some(0.5), Some(1.5)));
    }

    #[test]
    fn request_wire_format_is_tagged() {
        let s = serde_json::to_string(&Request::Activate { id: 7 }).unwrap();
        assert_eq!(s, r#"{"type":"activate","id":7}"#);
        let back: Request = serde_json::from_str(&s).unwrap();
        assert_eq!(back, Request::Activate { id: 7 });
        let s = serde_json::to_string(&Request::ActivateAll { ids: vec![7, 9] }).unwrap();
        assert_eq!(s, r#"{"type":"activate_all","ids":[7,9]}"#);
    }

    #[test]
    fn display_keys_follow_the_monitor() {
        assert_eq!(display_key("DP-1", "Dell", "U2720Q", "ABC123"), "Dell U2720Q ABC123");
        assert_eq!(display_key("DP-1", "Dell", "U2720Q", "Unknown"), "DP-1");
        let mut d = DisplaySettings::default();
        d.outputs.insert("DP-1".into(), OutputConfig { scale: Some(1.5), ..Default::default() });
        assert_eq!(d.scale_for("Dell U2720Q ABC123", "DP-1"), 1.5);
        d.config_mut("Dell U2720Q ABC123", "DP-1").rotation = Some(90);
        assert!(!d.outputs.contains_key("DP-1"));
        assert_eq!(d.rotation_for("Dell U2720Q ABC123", "DP-2"), 90);
        assert_eq!(d.scale_for("Dell U2720Q ABC123", "DP-2"), 1.5);
    }

    #[test]
    fn night_window_wraps_midnight() {
        let n = NightLight::default(); // 20:00 - 07:00
        assert!(n.in_window(22 * 60));
        assert!(n.in_window(3 * 60));
        assert!(!n.in_window(12 * 60));
        assert!(!n.in_window(7 * 60));
    }

    /// Ben, 2026-11-08: "gradually ... starting at the from time so that it
    /// will get to the target warmth at from + n minutes (if from + n
    /// minutes is > to time then it still just goes back to normal at the
    /// to time no gradual shift out just in)".
    #[test]
    fn a_gradual_night_shifts_in_only() {
        let h = |h: u32, m: u32, s: u32| (h * 3600 + m * 60 + s) as f64;
        let mut n = NightLight { mode: NightLightMode::Scheduled, gradual: true, gradual_minutes: 45, ..NightLight::default() };
        assert_eq!(n.shifting(h(19, 59, 59)), None, "before its start");
        assert_eq!(n.shifting(h(20, 0, 0)), Some(0.0));
        assert_eq!(n.shifting(h(20, 30, 15) + 0.25), Some((30 * 60 + 15) as f64 + 0.25));
        assert_eq!(n.shifting(h(20, 45, 0)), None, "there: its warmth");
        assert_eq!(n.shifting(h(3, 0, 0)), None);
        // Across midnight.
        n.start = "23:50".into();
        assert_eq!(n.shifting(h(0, 10, 0)), Some((20 * 60) as f64));
        // A night shorter than the shift: neutral at its end, mid-shift.
        n.end = "00:20".into();
        assert_eq!(n.shifting(h(0, 19, 59)), Some((29 * 60 + 59) as f64));
        assert_eq!(n.shifting(h(0, 20, 0)), None);
        // Not gradual, or not scheduled: never.
        n.gradual = false;
        assert_eq!(n.shifting(h(23, 55, 0)), None);
        n.gradual = true;
        n.mode = NightLightMode::On;
        assert_eq!(n.shifting(h(23, 55, 0)), None);
        // Settings from before it: off, 30 minutes.
        let old: NightLight = serde_json::from_str(r#"{"mode":"scheduled","start":"20:00","end":"07:00","temperature":3600}"#).unwrap();
        assert_eq!((old.gradual, old.gradual_minutes), (false, 30));
    }

    #[test]
    fn settings_tolerate_missing_fields() {
        let s: Settings = serde_json::from_str(r#"{"workspace_count": 8}"#).unwrap();
        assert_eq!(s.workspace_count, 8);
        assert!(s.touchpad.tap_to_click);
        assert_eq!(s.display.scale_for("eDP-1", "eDP-1"), 2.0);
    }

    /// A display Olo hasn't used starts at the scale its size calls for,
    /// from its native mode and its EDID's size. Before, every display got
    /// 2×, and a 1080p panel had 960 × 540 points. The sizes are real
    /// displays' EDIDs (crates/system/tests/edid, and a T460s's own).
    /// Displays used before keep their scale, and so do settings from
    /// before Olo fitted displays.
    #[test]
    fn a_new_display_starts_at_the_scale_its_size_calls_for() {
        // A ThinkPad T460s's 14" panel (LP140WF6-SPB4): 1536 × 864 points.
        assert_eq!(fitted_scale((1920, 1080), (309, 174)), Some(1.25));
        // Dell S2425HS, a 24" 1080p monitor: 1×.
        assert_eq!(fitted_scale((1920, 1080), (527, 296)), Some(1.0));
        // A ThinkPad P1 Gen 9's 16" OLED and Apple's Studio Display stay
        // at 2×.
        assert_eq!(fitted_scale((3840, 2400), (340, 220)), Some(2.0));
        assert_eq!(fitted_scale((5120, 2880), (595, 335)), Some(2.0));
        // No size, or one that isn't the picture's shape: no say.
        assert_eq!(fitted_scale((1920, 1080), (0, 0)), None);
        assert_eq!(fitted_scale((1920, 1080), (160, 160)), None);

        // Settings made since Olo fits displays (none saved yet, or saved
        // since): a display Olo hasn't used is fitted.
        let fresh: Settings = serde_json::from_str(&serde_json::to_string(&Settings::default()).unwrap()).unwrap();
        let mut d = fresh.display;
        assert_eq!(d.scale_when_new("LGD", "eDP-1", Some(1.25)), Some(1.25), "a new display is fitted");
        assert_eq!(d.scale_when_new("LGD", "eDP-1", Some(2.0)), None, "nothing to keep where the fit is the default");
        assert_eq!(d.scale_when_new("LGD", "eDP-1", None), None, "the default where the size isn't known");
        // (app_server keeps it in the display's entry.)
        d.config_mut("LGD", "eDP-1").scale = Some(1.25);
        assert_eq!(d.scale_for("LGD", "eDP-1"), 1.25);
        // An entry of any kind means Olo has used the display: its scale
        // stays the default.
        d.config_mut("DEL", "DP-1").brightness = Some(0.5);
        assert_eq!(d.scale_when_new("DEL", "DP-1", Some(1.0)), None, "a display used before keeps its scale");
        let by_hand = DisplaySettings { scale: 1.5, ..Default::default() };
        assert_eq!(by_hand.scale_when_new("LGD", "eDP-1", Some(1.25)), None, "a scale set by hand for all wins");
        // Settings saved before Olo fitted displays: no display is new to
        // them until app_server has run on them once.
        let old: Settings = serde_json::from_str(r#"{"display":{"scale":2.0,"main":null,"outputs":{}}}"#).unwrap();
        assert!(!old.display.fits_new);
        assert_eq!(old.display.scale_when_new("LGD", "eDP-1", Some(1.25)), None, "a display from before keeps its scale");
    }

    #[test]
    fn the_clock_follows_the_saver_and_its_own_settings_stay_put() {
        let old = r#"{"module":"SuperString","options":{"SuperString":{"fade":"true"}}}"#;
        let mut saver: ScreenSaverSettings = serde_json::from_str(old).unwrap();
        assert_eq!(saver.module, "SuperString");
        assert_eq!(saver.module_options()["clock"], "false");
        saver.show_time = true;
        saver.module = "Blackness".into();
        let mut back: ScreenSaverSettings = serde_json::from_str(&serde_json::to_string(&saver).unwrap()).unwrap();
        assert_eq!(back.module_options(), [("clock".into(), "true".into())].into());
        back.module = "SuperString".into();
        assert_eq!(back.module_options()["fade"], "true");
        assert_eq!(back.module_options()["clock"], "true");
        assert_eq!(back.options["SuperString"].len(), 1);
    }

    /// Settings a newer Olo wrote, with a corner action this one doesn't
    /// know, are read whole: that corner does nothing, the rest stays.
    #[test]
    fn a_corner_action_from_a_newer_olo_leaves_the_settings_readable() {
        let s: Settings = serde_json::from_str(r#"{"workspace_count":6,"hot_corners":{"top_left":"lock","top_right":"overview"}}"#).unwrap();
        assert_eq!(s.workspace_count, 6);
        assert_eq!(s.corner_use(Corner::TopLeft), None);
        assert_eq!(s.corner_use(Corner::TopRight), Some(CornerUse::Action(CornerAction::Overview)));
    }

    /// A corner holds one thing, whichever pane sets it: an action takes
    /// over a screen saver corner, and the screen saver's corner moves to
    /// where it's chosen.
    #[test]
    fn a_corner_holds_one_thing() {
        let mut s = Settings::default();
        s.set_corner_use(Corner::TopLeft, Some(CornerUse::StartScreenSaver));
        s.set_corner_use(Corner::BottomLeft, Some(CornerUse::Action(CornerAction::ShowDesktop)));
        s.set_corner_use(Corner::BottomLeft, Some(CornerUse::StartScreenSaver));
        assert_eq!((s.corner_use(Corner::TopLeft), s.screen_saver.fade_now), (None, Some(Corner::BottomLeft)));
        assert_eq!(s.hot_corners().bottom_left, None);
        s.set_corner_use(Corner::BottomLeft, Some(CornerUse::Action(CornerAction::Overview)));
        assert_eq!(s.screen_saver.fade_now, None);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(Corner::ALL.map(|c| back.corner_use(c)), [None, None, Some(CornerUse::Action(CornerAction::Overview)), None]);
    }

    #[test]
    fn terminal_font_survives_settings_round_trip() {
        let old: Settings = serde_json::from_str(r#"{"terminal":{"look":{"text_size":14}}}"#).unwrap();
        assert!(old.terminal.font_family.is_empty());
        assert_eq!(old.terminal.font_weight, TermFontWeight::Normal);
        assert!(old.terminal.font_style.is_empty());
        let mut chosen = old;
        chosen.terminal.font_family = "Nouveau IBM".into();
        chosen.terminal.font_weight = TermFontWeight::Medium;
        chosen.terminal.font_style = "Medium".into();
        let restored: Settings = serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
        assert_eq!(restored.terminal.font_family, "Nouveau IBM");
        assert_eq!(restored.terminal.font_weight, TermFontWeight::Medium);
        assert_eq!(restored.terminal.font_style, "Medium");
        assert_eq!(restored.terminal.look.text_size, 14.0);
    }
}
