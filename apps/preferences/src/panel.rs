//! The panels: names, icons, sizes, and the frame they share (content above,
//! Defaults and Revert along the bottom, as on BeOS).
//!
//! An app's pane (Olo Rex Client's, Mail's: [`Panel::APPS`]) is what its
//! first menu's Preferences… opens (⌘,), the one place its settings are
//! (Ben, 2026-12-01: "everything should be in there organized with a
//! left sidebar and horizontal tabs … a consistent design pattern and
//! look/feel across all the olo apps"). A pane lists its [`Section`]s
//! in the kit's `Sidebar` or, for short lists like Token Pool's, in tabs.
//! Each [`Page`] is one of the app's own, or a page the desktop's panel
//! already has (Notifications, Default Apps, an account's tab of
//! Integrations, an assistant's box of AI), the same settings shown
//! where the app's others are, so nothing is set in two ways. A page of
//! several parts has tabs across its top, as a panel's always had.

use olo_kit::{
    Cx, Element, ParentElement as _, Styled as _, div, metrics as m, px, style, theme,
    widgets::{Button, Sidebar, StringView, sidebar::Row},
};
use olo_protocol::Settings;

use crate::{
    PanelView, about, ai, airplay, airpods, appearance, backup, bluetooth, datetime, default_apps, deskbar, display, form::Ui, integrations, keyboard, network, notifications, performance, phone,
    power, prefs, rex, screensaver, security, services, sound, terminal, themes, touchpad, tracker, windows, workspaces,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Ai,
    /// The receivers: pairing, checking, forgetting, showing the display.
    AirPlay,
    /// Opened from Bluetooth, Sound and Deskbar (not in the launcher's
    /// grid: it's about one device).
    AirPods,
    Appearance,
    Backgrounds,
    Backup,
    Bluetooth,
    DateTime,
    DefaultApps,
    /// Deskbar's live widgets.
    Deskbar,
    Display,
    /// What each corner of the screen does (hot_corners.rs).
    HotCorners,
    /// Each GPU's tuning.
    Integrations,
    Keyboard,
    /// Olo's language (and, later, the formats).
    Language,
    Network,
    Notifications,
    Performance,
    Phone,
    Power,
    Rex,
    ScreenSaver,
    Security,
    /// The session's services: how each stands, restarted, stopped.
    Services,
    Sound,
    Terminal,
    Themes,
    Touchpad,
    Tracker,
    Windows,
    Workspaces,
    About,
    // The apps' panes ([`Panel::APPS`]), with Rex and Terminal above:
    // each made of sections.
    Browser,
    Calendar,
    Camera,
    Chrome,
    Doctor,
    Mail,
    Updates,
    Passwords,
    Pool,
    Screens,
    StyledEdit,
    Telegram,
    Viewer,
    Weather,
}

/// A section of a pane: its name and icon in the pane's sidebar, and
/// what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section {
    pub name: &'static str,
    pub icon: &'static str,
    pub page: Page,
}

const fn section(name: &'static str, icon: &'static str, page: Page) -> Section {
    Section { name, icon, page }
}

/// What a window of Preferences shows: a panel's one page, or the page
/// of a pane's section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// A panel's own page, whole (its tabs too).
    Whole(Panel),
    /// One of Olo Rex Client's.
    Rex(rex::Page),
    /// One of Terminal's.
    Terminal(terminal::Page),
    /// Tracker's own settings.
    Tracker,
    Browser(crate::browser::Page),
    /// Google Chrome's: which Chrome Olo starts.
    Chrome,
    /// Whether OS Updates checks in the background.
    Updates,
    /// Camera's: other programs' requests, and mirroring what it saves.
    Camera,
    /// Integrations' tabs named, and no other (one alone: its page with
    /// no tab over it).
    Accounts(&'static [&'static str]),
    /// AI's boxes named, and no other.
    Ai(&'static [ai::Part]),
    /// Each Security tab owns its own Defaults and Revert.
    Security(security::Tab),
    /// The widget editor in Deskbar and Token Pool.
    DeskbarWidgets,
    /// The Passwords app's settings.
    Passwords,
}

/// Keep the usual column when every translated section name fits.
const SIDEBAR_MIN: f32 = 176.0;

impl Page {
    /// The panel whose state it keeps (`State::new`), and whose settings
    /// it shows.
    pub fn panel(self) -> Panel {
        match self {
            Page::Whole(panel) => panel,
            Page::Rex(_) => Panel::Rex,
            Page::Terminal(_) => Panel::Terminal,
            Page::Tracker => Panel::Tracker,
            Page::DeskbarWidgets => Panel::Deskbar,
            Page::Browser(_) => Panel::Browser,
            Page::Chrome => Panel::Chrome,
            Page::Updates => Panel::Updates,
            Page::Camera => Panel::Camera,
            Page::Accounts(_) => Panel::Integrations,
            Page::Ai(_) => Panel::Ai,
            Page::Security(_) => Panel::Security,
            Page::Passwords => Panel::Passwords,
        }
    }

    /// Its content's size (logical), as [`Panel::size`]: what it needs
    /// by itself. A pane's window has room for the largest of its
    /// sections' ([`Panel::design`]).
    pub fn size(self) -> (u32, u32) {
        match self {
            Page::Whole(panel) => panel.size(),
            Page::Rex(page) => page.size(),
            Page::Terminal(_) => terminal::SIZE,
            // (As wide as Default Apps beside it in its pane, so the
            // window is one width.)
            Page::Tracker => (Panel::DefaultApps.size().0, 222),
            Page::Browser(crate::browser::Page::Permissions) => (490, 338),
            Page::Browser(_) => (490, 290),
            Page::Chrome => (Panel::DefaultApps.size().0, 222),
            Page::Updates => (360, 80),
            Page::DeskbarWidgets => Panel::Deskbar.size(),
            Page::Camera => (440, 228),
            Page::Accounts(tabs) => integrations::page_size(tabs),
            Page::Ai(parts) => ai::page_size(parts),
            Page::Security(_) => Panel::Security.size(),
            Page::Passwords => security::PASSWORDS,
        }
    }

    /// The narrowest it can be laid out, where that is narrower than its
    /// size ([`Panel::least_width`]).
    pub fn least_width(self) -> Option<f32> {
        match self {
            Page::Whole(panel) => panel.least_width(),
            // (Its hosts' list over the chosen one's settings.)
            Page::Rex(_) => Some(rex::LEAST_WIDTH),
            _ => None,
        }
    }

    pub fn needs_server(self) -> bool {
        match self {
            Page::Whole(panel) => panel.needs_server(),
            Page::Accounts(_) => false,
            _ => true,
        }
    }

    /// Whether it has Defaults and Revert.
    pub fn resettable(self) -> bool {
        match self {
            Page::Whole(panel) => panel.resettable(),
            Page::Security(tab) => tab != security::Tab::Codes,
            Page::Accounts(_) => false,
            // (Its pages of what stands now set nothing.)
            Page::Rex(page) => page.is_settings(),
            _ => true,
        }
    }

    /// Whether it has Defaults (Olo Rex Client's hosts have none to go
    /// back to: Revert alone).
    pub fn has_defaults(self) -> bool {
        self != Page::Rex(rex::Page::Hosts)
    }

    /// Whether the page places its Revert itself (Olo Rex Client's
    /// hosts, under their list: the chosen host's page beside it reaches
    /// the window's foot, where the others have a row for the two).
    pub fn places_revert(self) -> bool {
        self == Page::Rex(rex::Page::Hosts)
    }

    /// Defaults or Revert puts this page's settings back to `from`.
    pub fn reset_pressed(self, what: &'static str, from: &Settings) {
        let to_defaults = what == "Defaults";
        prefs().edit_as("", what, |s| self.reset(s, from, to_defaults));
    }

    /// Put this page's part of `settings` back to `from` (the defaults,
    /// `to_defaults`, or as they were when its window opened), and
    /// nothing else: only what the page shows, never a setting of
    /// another section's that isn't in sight. It's also how the page
    /// asks whether that would change anything (at every drawing).
    pub fn reset(self, settings: &mut Settings, from: &Settings, to_defaults: bool) {
        match self {
            Page::Whole(panel) => panel.reset(settings, from),
            Page::Rex(page) => rex::reset(page, settings, from, to_defaults),
            Page::Terminal(page) => terminal::reset(page, settings, from),
            Page::DeskbarWidgets => {
                settings.deskbar.widgets.clone_from(&from.deskbar.widgets);
                settings.deskbar.running_group = from.deskbar.running_group;
            }
            Page::Tracker => settings.tracker = from.tracker.clone(),
            Page::Browser(page) => page.reset(settings, from),
            Page::Chrome => settings.chrome = from.chrome.clone(),
            Page::Updates => settings.check_for_system_updates = from.check_for_system_updates,
            // (Sent as values: one left out is kept as it is, for
            // clients older than these settings; and only where it
            // changes, so the page at its defaults offers no Defaults.)
            Page::Camera => {
                if settings.camera.confirms() != from.camera.confirms() {
                    settings.camera.confirm_on_screen = Some(from.camera.confirms());
                }
                if settings.camera.saves_as_previewed() != from.camera.saves_as_previewed() {
                    settings.camera.save_as_previewed = Some(from.camera.saves_as_previewed());
                }
            }
            Page::Accounts(_) => {}
            Page::Ai(parts) => ai::reset(parts, settings, from),
            Page::Security(tab) => tab.reset(settings, from),
            Page::Passwords => {
                let p = &mut settings.security.passwords;
                let saved = &from.security.passwords;
                p.auto_sync = saved.auto_sync;
                p.op_cli = saved.op_cli;
                p.clear_seconds = saved.clear_seconds;
            }
        }
    }
}

impl Panel {
    /// The desktop's panels, as the launcher and Deskbar's Preferences
    /// menu list them first.
    pub const ALL: &[Panel] = &[
        Panel::Ai,
        Panel::AirPlay,
        Panel::Appearance,
        Panel::Backgrounds,
        Panel::Backup,
        Panel::Bluetooth,
        Panel::DateTime,
        Panel::DefaultApps,
        Panel::Deskbar,
        Panel::Display,
        Panel::HotCorners,
        Panel::Integrations,
        Panel::Keyboard,
        Panel::Language,
        Panel::Network,
        Panel::Notifications,
        Panel::Performance,
        Panel::Phone,
        Panel::Power,
        Panel::ScreenSaver,
        Panel::Security,
        Panel::Services,
        Panel::Sound,
        Panel::Themes,
        Panel::Touchpad,
        Panel::Windows,
        Panel::Workspaces,
        Panel::About,
    ];

    /// The apps' panes, by their names: what each app's Preferences…
    /// opens, listed after the desktop's panels (the launcher's
    /// Applications, Deskbar's Preferences ▸ Applications).
    pub const APPS: &[Panel] = &[
        Panel::Screens,
        Panel::Browser,
        Panel::Calendar,
        Panel::Camera,
        Panel::Chrome,
        Panel::Mail,
        Panel::Doctor,
        Panel::Rex,
        Panel::Updates,
        Panel::Passwords,
        Panel::StyledEdit,
        Panel::Telegram,
        Panel::Terminal,
        Panel::Pool,
        Panel::Tracker,
        Panel::Viewer,
        Panel::Weather,
    ];

    /// Every panel and pane with a window of its own from the launcher.
    pub fn every() -> impl Iterator<Item = Panel> + Clone {
        Panel::ALL.iter().chain(Panel::APPS).copied()
    }

    /// Sections in display order. The app's settings come first,
    /// followed by the desktop panels it shares.
    pub fn sections(self) -> &'static [Section] {
        use Page::{Accounts, Ai, Whole};
        const REX: &[Section] = &[
            section("General", "rex", Page::Rex(rex::Page::General)),
            section("Appearance", "appearance", Page::Rex(rex::Page::Appearance)),
            section("Agents", "agent-screens", Page::Rex(rex::Page::Agents)),
            section("Hosts", "network-prefs", Page::Rex(rex::Page::Hosts)),
            section("Ports", "network", Page::Rex(rex::Page::Ports)),
            section("Remote Access", "internet", Page::Rex(rex::Page::Access)),
            section("Diagnostics", "info", Page::Rex(rex::Page::Diagnostics)),
        ];
        const TERMINAL: &[Section] = &[
            section("General", "terminal", Page::Terminal(terminal::Page::General)),
            section("Appearance", "appearance", Page::Terminal(terminal::Page::Appearance)),
            section("Coding Agents", "agent-screens", Page::Terminal(terminal::Page::Agents)),
            section("GitHub", "integrations", Accounts(&["GitHub"])),
        ];
        const TRACKER: &[Section] = &[section("Windows", "tracker", Page::Tracker), section("Default Apps", "default-apps", Whole(Panel::DefaultApps))];
        use crate::browser::Page as BrowserPage;
        const BROWSER: &[Section] = &[
            section("General", "browser", Page::Browser(BrowserPage::General)),
            section("Tabs and Memory", "memory", Page::Browser(BrowserPage::Tabs)),
            section("Privacy", "security", Page::Browser(BrowserPage::Privacy)),
            section("Site Permissions", "internet", Page::Browser(BrowserPage::Permissions)),
            section("Downloads", "folder", Page::Browser(BrowserPage::Downloads)),
        ];
        const CHROME: &[Section] = &[section("General", "google-chrome", Page::Chrome), section("Default Apps", "default-apps", Whole(Panel::DefaultApps))];
        const PROVIDERS: &[Section] = &[
            section("Google", "people", Accounts(&["Google"])),
            section("Fastmail", "mail", Accounts(&["Fastmail"])),
            section("CalDAV", "calendar", Accounts(&["CalDAV"])),
            section("IMAP", "mail", Accounts(&["IMAP"])),
            section("GitHub", "terminal", Accounts(&["GitHub"])),
            section("Telegram", "telegram", Accounts(&["Telegram"])),
        ];
        const MAIL: &[Section] = &[section("Accounts", "integrations", Accounts(&["Google", "Fastmail", "IMAP"])), section("Assistant", "ai", Ai(&[ai::Part::Mail]))];
        const CALENDAR: &[Section] = &[section("Accounts", "integrations", Accounts(&["Google", "Fastmail", "CalDAV"])), section("Assistant", "ai", Ai(&[ai::Part::Calendar]))];
        const CAMERA: &[Section] = &[section("General", "camera", Page::Camera)];
        const TELEGRAM: &[Section] = &[section("Account", "integrations", Accounts(&["Telegram"])), section("Notifications", "notifications", Whole(Panel::Notifications))];
        const WEATHER: &[Section] = &[section("Assistant", "ai", Ai(&[ai::Part::Weather]))];
        const VIEWER: &[Section] = &[section("Default Apps", "default-apps", Whole(Panel::DefaultApps)), section("AirPlay", "airplay", Whole(Panel::AirPlay))];
        const STYLED_EDIT: &[Section] = &[section("Default Apps", "default-apps", Whole(Panel::DefaultApps)), section("Appearance", "appearance", Whole(Panel::Appearance))];
        const DOCTOR: &[Section] = &[section("Performance", "performance", Whole(Panel::Performance)), section("Power", "power", Whole(Panel::Power))];
        const UPDATES: &[Section] = &[section("General", "software-update", Page::Updates)];
        const PASSWORDS: &[Section] = &[section("Passwords", "passwords", Page::Passwords)];
        const POOL: &[Section] = &[section("AI", "ai", Ai(ai::SPENT)), section("Deskbar", "deskbar", Page::DeskbarWidgets)];
        const SCREENS: &[Section] = &[
            section("History", "agent-screens", Ai(&[ai::Part::Screens])),
            section("Coding Agents", "terminal", Page::Terminal(terminal::Page::Agents)),
            section("AirPlay", "airplay", Whole(Panel::AirPlay)),
        ];
        match self {
            Panel::Rex => REX,
            Panel::Terminal => TERMINAL,
            Panel::Tracker => TRACKER,
            Panel::Browser => BROWSER,
            Panel::Chrome => CHROME,
            Panel::Integrations => PROVIDERS,
            Panel::Mail => MAIL,
            Panel::Calendar => CALENDAR,
            Panel::Camera => CAMERA,
            Panel::Telegram => TELEGRAM,
            Panel::Weather => WEATHER,
            Panel::Viewer => VIEWER,
            Panel::StyledEdit => STYLED_EDIT,
            Panel::Doctor => DOCTOR,
            Panel::Updates => UPDATES,
            Panel::Passwords => PASSWORDS,
            Panel::Pool => POOL,
            Panel::Screens => SCREENS,
            _ => &[],
        }
    }

    /// What it shows as section `at` (a panel of one page: itself,
    /// whatever `at`; a pane: that section's, its first's past its last).
    pub fn page(self, at: usize) -> Page {
        let sections = self.sections();
        sections.get(at).or(sections.first()).map_or(Page::Whole(self), |s| s.page)
    }

    /// Short, fixed sections fit across the top of the window.
    pub fn has_tabs(self) -> bool {
        matches!(self, Panel::Pool | Panel::Mail | Panel::Calendar | Panel::Telegram)
    }

    pub fn has_sidebar(self) -> bool {
        self.sections().len() > 1 && !self.has_tabs()
    }

    /// Measure the same rows the sidebar draws, whichever page is open.
    fn sidebar(self) -> (Vec<Row>, f32) {
        if !self.has_sidebar() {
            return (Vec::new(), 0.0);
        }
        let rows: Vec<_> = self.sections().iter().map(|s| Row::new(s.icon, s.name)).collect();
        let width = SIDEBAR_MIN.max(olo_kit::widgets::sidebar::width(&rows));
        (rows, width)
    }

    /// Match a section by name, ignoring case and accepting hyphens
    /// for spaces as in `rex --tab remote-access`.
    pub fn section_called(self, name: &str) -> Option<usize> {
        let same = |said: &str| said.len() == name.len() && said.chars().zip(name.chars()).all(|(said, asked)| said.eq_ignore_ascii_case(&asked) || (said == ' ' && asked == '-'));
        self.sections().iter().position(|s| same(s.name))
    }

    /// Its section that is the whole of `panel`, if it has one (Olo
    /// Doctor's Power).
    pub fn section_of(self, panel: Panel) -> Option<usize> {
        self.sections().iter().position(|s| s.page == Page::Whole(panel))
    }

    /// Its window's content: a panel's page; a pane's sidebar and, beside
    /// it, room for the widest and for the tallest of its sections'
    /// pages, whichever shows. A pane is one size, so nothing moves when
    /// another section is chosen, least of all the sidebar under the
    /// pointer that chose it (each page at its own size, Mail's window
    /// went from 1076 points across to 696 and back: the pictures,
    /// 2026-12-02). A page that comes to need more height is given it, as
    /// in any window that follows what it shows.
    pub fn design(self) -> (f32, f32) {
        let pages = || (0..self.sections().len().max(1)).map(|at| self.page(at).size());
        if self == Panel::Integrations {
            return (540.0 + self.sidebar().1, 344.0);
        }
        if self == Panel::Telegram {
            return (528.0 + self.sidebar().1, 352.0);
        }
        let (w, h) = (pages().map(|(w, _)| w).max().unwrap_or(0), pages().map(|(_, h)| h).max().unwrap_or(0));
        (w as f32 + self.sidebar().1, h as f32)
    }

    /// The narrowest its window can be laid out, if narrower than its
    /// design: where every page of it can be (Olo Rex Client's), the
    /// widest of their least.
    pub fn narrowest(self) -> Option<f32> {
        let least: Option<Vec<f32>> = (0..self.sections().len().max(1)).map(|at| self.page(at).least_width()).collect();
        least?.into_iter().reduce(f32::max).map(|w| w + self.sidebar().1)
    }

    pub fn from_arg(s: &str) -> Option<Panel> {
        Panel::every().find(|p| p.arg() == s).or(match s {
            "mouse" | "trackpad" => Some(Panel::Touchpad),
            "screen" | "displays" => Some(Panel::Display),
            // (GPUs were a panel of their own: Power's Graphics now.)
            "gpus" | "gpu" | "graphics" | "nvidia" => Some(Panel::Power),
            "screen-saver" | "screensavers" => Some(Panel::ScreenSaver),
            "corners" | "hotcorners" | "hot-corner" | "active-corners" | "screen-corners" => Some(Panel::HotCorners),
            "background" => Some(Panel::Backgrounds),
            "export" | "import" | "backups" => Some(Panel::Backup),
            // (Touch ID was a panel of its own: Security's Sign In now,
            // with the face and security keys.)
            "touchid" | "fingerprint" | "touch-id" | "fingerprints" | "face" | "face-unlock" | "security-keys" | "yubikey" | "sign-in" => Some(Panel::Security),
            "bt" => Some(Panel::Bluetooth),
            "airpods" | "airpod" | "headphones" => Some(Panel::AirPods),
            "iphone" | "messages" | "sms" | "codes" | "one-time-codes" | "blueferry" => Some(Panel::Phone),
            "air-play" | "mirroring" | "screen-mirroring" | "apple-tv" | "tv" => Some(Panel::AirPlay),
            "wifi" | "wi-fi" | "networks" => Some(Panel::Network),
            "notification" | "dnd" | "do-not-disturb" => Some(Panel::Notifications),
            "supervisor" | "responsiveness" | "watchdog" | "pointer-thread" | "input-thread" | "kernel" | "kernel-tuning" | "writeback" | "dirty-writeback" | "nvme" | "nvme-scheduler" => {
                Some(Panel::Performance)
            }
            "time" | "date" | "clock" | "date-time" => Some(Panel::DateTime),
            "languages" | "locale" | "region" | "translation" | "translations" | "language-region" => Some(Panel::Language),
            "open-with" | "file-types" | "filetypes" | "default-applications" => Some(Panel::DefaultApps),
            "privacy" => Some(Panel::Security),
            "smart-tiling" | "models" => Some(Panel::Ai),
            "github" | "fastmail" | "caldav" | "accounts" | "integration" => Some(Panel::Integrations),
            // An app whose settings are one of the desktop's panels: its
            // Preferences… opens that (Activity Monitor's are the
            // supervisor's, To-Do's its reminders' notifications,
            // DiskBackup's are Backup).
            "activity" | "activity-monitor" => Some(Panel::Performance),
            "todo" | "to-do" => Some(Panel::Notifications),
            "diskbackup" => Some(Panel::Backup),
            // (The apps' panes by other names.)
            "rex-client" | "olo-rex" => Some(Panel::Rex),
            "styledit" | "styledediting" | "styled_edit" => Some(Panel::StyledEdit),
            "token-pool" | "tokens" => Some(Panel::Pool),
            "agent-screens" | "screen-viewer" => Some(Panel::Screens),
            "olo-doctor" => Some(Panel::Doctor),
            "olo-updates" | "os-updates" => Some(Panel::Updates),
            "olo-camera" => Some(Panel::Camera),
            "olo-browser" => Some(Panel::Browser),
            "google-chrome" | "olo-chrome" => Some(Panel::Chrome),
            "service" | "daemons" | "processes" => Some(Panel::Services),
            "theme" | "icons" | "icon-theme" => Some(Panel::Themes),
            "window" | "tiling" | "margins" | "gaps" | "windowing" | "windowing-mode" | "focus-mode" => Some(Panel::Windows),
            _ => None,
        })
    }

    pub fn arg(self) -> &'static str {
        match self {
            Panel::Ai => "ai",
            Panel::AirPlay => "airplay",
            Panel::AirPods => "airpods",
            Panel::Appearance => "appearance",
            Panel::Backgrounds => "backgrounds",
            Panel::Backup => "backup",
            Panel::Bluetooth => "bluetooth",
            Panel::DateTime => "datetime",
            Panel::DefaultApps => "default-apps",
            Panel::Deskbar => "deskbar",
            Panel::Display => "display",
            Panel::HotCorners => "hot-corners",
            Panel::Integrations => "integrations",
            Panel::Keyboard => "keyboard",
            Panel::Language => "language",
            Panel::Network => "network",
            Panel::Notifications => "notifications",
            Panel::Performance => "performance",
            Panel::Phone => "phone",
            Panel::Power => "power",
            Panel::Rex => "rex",
            Panel::ScreenSaver => "screensaver",
            Panel::Security => "security",
            Panel::Services => "services",
            Panel::Sound => "sound",
            Panel::Terminal => "terminal",
            Panel::Themes => "themes",
            Panel::Touchpad => "touchpad",
            Panel::Tracker => "tracker",
            Panel::Windows => "windows",
            Panel::Workspaces => "workspaces",
            Panel::About => "about",
            Panel::Calendar => "calendar",
            Panel::Camera => "camera",
            Panel::Browser => "browser",
            Panel::Chrome => "chrome",
            Panel::Doctor => "doctor",
            Panel::Mail => "mail",
            Panel::Updates => "updates",
            Panel::Passwords => "passwords",
            Panel::Pool => "pool",
            Panel::Screens => "screens",
            Panel::StyledEdit => "styled-edit",
            Panel::Telegram => "telegram",
            Panel::Viewer => "viewer",
            Panel::Weather => "weather",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Panel::Ai => "AI",
            Panel::AirPlay => "AirPlay",
            Panel::AirPods => "AirPods",
            Panel::Appearance => "Appearance",
            Panel::Backgrounds => "Backgrounds",
            Panel::Backup => "Backup",
            Panel::Bluetooth => "Bluetooth",
            Panel::DateTime => "Date & Time",
            Panel::DefaultApps => "Default Apps",
            Panel::Deskbar => "Deskbar",
            Panel::Display => "Display",
            Panel::HotCorners => "Hot Corners",
            Panel::Integrations => "Integrations",
            Panel::Keyboard => "Keyboard",
            Panel::Language => "Language & Region",
            Panel::Network => "Network",
            Panel::Notifications => "Notifications",
            Panel::Performance => "Performance",
            Panel::Phone => "Phone",
            Panel::Power => "Power",
            Panel::Rex => "Olo Rex Client",
            Panel::ScreenSaver => "Screen Saver",
            Panel::Security => "Security",
            Panel::Services => "Services",
            Panel::Sound => "Sound",
            Panel::Terminal => "Terminal",
            Panel::Themes => "Themes",
            Panel::Touchpad => "Touchpad & Mouse",
            Panel::Tracker => "Tracker",
            Panel::Windows => "Windows",
            Panel::Workspaces => "Workspaces",
            Panel::About => "About Olo Desktop",
            // (An app's pane by the app's name, as its menus and Deskbar
            // say it: `olo_xdg::apps::OUR_APPS`.)
            Panel::Calendar => "Calendar",
            Panel::Camera => "Camera",
            Panel::Browser => "Browser",
            Panel::Chrome => "Google Chrome",
            Panel::Doctor => "Olo Doctor",
            Panel::Mail => "Mail",
            Panel::Updates => "OS Updates",
            Panel::Passwords => "Passwords",
            Panel::Pool => "Token Pool",
            Panel::Screens => "Agent Screens",
            Panel::StyledEdit => "StyledEdit",
            Panel::Telegram => "Telegram",
            Panel::Viewer => "Viewer",
            Panel::Weather => "Weather",
        }
    }

    /// Its window's title: its name, but where an app has that name
    /// ("Rex Preferences" beside Rex's own window, as BeOS titled Tracker's
    /// "Tracker Preferences"). Two yellow tabs that said "Rex" couldn't be
    /// told apart (Opus's look at Rex's settings, 2026-11-24).
    pub fn window_title(self) -> String {
        match self {
            Panel::Deskbar | Panel::Notifications | Panel::Phone => olo_kit::tr!("{} Preferences", olo_kit::words::tr(self.title())).to_string(),
            // (Every app's pane: what its Preferences… opens.)
            pane if Panel::APPS.contains(&pane) => olo_kit::tr!("{} Preferences", olo_kit::words::tr(self.title())).to_string(),
            _ => olo_kit::words::tr(self.title()).to_owned(),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Panel::Ai => "ai",
            Panel::AirPlay => "airplay",
            Panel::AirPods => "airpods",
            Panel::Appearance => "appearance",
            Panel::Backgrounds => "backgrounds",
            Panel::Backup => "backup",
            Panel::Bluetooth => "bluetooth",
            Panel::DateTime => "datetime",
            Panel::DefaultApps => "default-apps",
            // (Its own icon to come: generated against the reference set,
            // which needs the image model's key.)
            Panel::Deskbar => "deskbar",
            Panel::Display => "display",
            Panel::HotCorners => "hot-corners",
            Panel::Integrations => "integrations",
            Panel::Keyboard => "keyboard",
            Panel::Language => "language",
            Panel::Network => "network-prefs",
            Panel::Notifications => "notifications",
            Panel::Performance => "performance",
            Panel::Phone => "phone",
            Panel::Power => "power",
            Panel::Rex => "rex",
            Panel::ScreenSaver => "screensaver",
            Panel::Security => "security",
            Panel::Services => "process",
            Panel::Sound => "sound",
            Panel::Terminal => "terminal",
            Panel::Themes => "themes",
            Panel::Touchpad => "touchpad",
            Panel::Tracker => "tracker",
            Panel::Windows => "windows",
            Panel::Workspaces => "workspaces",
            Panel::About => "about",
            // (An app's pane has the app's icon.)
            Panel::Calendar => "calendar",
            Panel::Camera => "camera",
            Panel::Browser => "browser",
            Panel::Chrome => "google-chrome",
            Panel::Doctor => "doctor",
            Panel::Mail => "mail",
            Panel::Updates => "software-update",
            Panel::Passwords => "passwords",
            Panel::Pool => "token-pool",
            Panel::Screens => "agent-screens",
            Panel::StyledEdit => "styled-edit",
            Panel::Telegram => "telegram",
            Panel::Viewer => "show-image",
            Panel::Weather => "weather",
        }
    }

    /// Content size (logical), on the 2-point grid (whole device pixels
    /// at 1×, 1.5× and 2×).
    /// The narrowest its window can be laid out (its boxes one over the
    /// other), where it can be narrower than its size: on a screen with
    /// less room, as wide as there is, scrolled only down.
    pub fn least_width(self) -> Option<f32> {
        match self {
            Panel::Display | Panel::Backup => Some(480.0),
            Panel::Power => Some(532.0),
            Panel::Performance => Some(900.0),
            // (Its list over the chosen theme, on a screen under the
            // smallest: a fixed 824 points, it scrolled across.)
            Panel::Themes => Some(crate::themes::LEAST_WIDTH),
            _ => None,
        }
    }

    pub fn size(self) -> (u32, u32) {
        match self {
            Panel::Ai => ai::page_size(ai::SPENT),
            // The receivers (their names, kinds and how each is), pairing's
            // code beneath while a receiver shows one.
            Panel::AirPlay => (500, 360),
            Panel::AirPods => (960, 622),
            Panel::Appearance => (420, 482),
            Panel::Backgrounds => (760, 720),
            Panel::Backup => (548, 462),
            Panel::Bluetooth => (560, 340),
            // (The calendar, the clock beside it and the zones' list are
            // 372 points across: the tab's page, within the window's inset
            // and the tab view's, 16 each side.)
            Panel::DateTime => (436, 370),
            // (Its pop-ups as wide as their boxes' inside, 404 points in
            // this, within the window's inset and the tab view's.)
            // (As tall as its tallest tab, Open With, at every scale: it
            // said 662, and an app's pane grew four points for it.)
            Panel::DefaultApps => (496, 666),
            Panel::Deskbar => (696, 256),
            // With its panel beside it: what it is, how Olo draws for it
            // and why. Leave room for both columns after their translated
            // labels, and let the height follow the display's rows.
            Panel::Display => (1000, 300),
            Panel::Integrations => (540, 344),
            Panel::Keyboard => (580, 680),
            Panel::Language => (460, 240),
            // Eight tabs, each name whole in the language shown (the
            // window wider for them, `network::least_width`); Hosts' four
            // columns; Shaping's two ways side by side.
            Panel::Network => (crate::network::least_width().max(640), 420),
            Panel::Notifications => (550, 260),
            // Its Watchdog tab's thresholds two by two, each a pair of
            // sliders; as tall as its tallest tab, Disks.
            Panel::Performance => (900, 680),
            // How the phone stands, then what's told of beside where
            // codes go.
            Panel::Phone => (820, 464),
            Panel::Power => (532, 200),
            Panel::ScreenSaver => (500, 400),
            Panel::Security => (612, 300),
            // The list, as tall as a session's services want, and the
            // chosen one's words and buttons under it.
            Panel::Services => (760, 520),
            // As tall as its devices need, which is a machine's own (no
            // list in it shrinks): the height is only its least. The
            // lint's test devices, the most a machine shows, need 466; a
            // machine with fewer kept that, empty below (Ben's).
            Panel::Sound => (800, 160),
            // The themes, the chosen one's colour sets beside them.
            Panel::Themes => (824, 600),
            // Tall enough for Touch with both of its notes (a pad with no
            // pressure and the Apple driver's click thresholds); as wide as
            // its longest pop-up's choice needs (`window_width`).
            Panel::Touchpad => (crate::touchpad::window_width(), 600),
            // (Its windowing mode's menus begin on one edge, after "Number
            // of main windows:": at 760 the longest choice, "First, as the
            // main window", was cut short there.)
            Panel::Windows => (crate::windows::window_width(), 420),
            Panel::Workspaces => (360, 230),
            // The monitor with a menu either side of it, as wide as their
            // longest choice needs.
            Panel::HotCorners => (crate::hot_corners::window_width(), 220),
            // (As tall as what it shows: its facts on a 24-point pitch, a
            // floor of 392 left a source build's window 52 points taller
            // than its content: both looks, 2026-11-29.)
            Panel::About => (crate::about::window_width(), 200),
            // (A pane: its first section's page, without its sidebar.
            // Its window's own size is `design`.)
            pane => pane.page(0).size(),
        }
    }

    /// (Of a panel of one page: a pane's sections say their own,
    /// [`Page::needs_server`].)
    pub fn needs_server(self) -> bool {
        !matches!(
            self,
            Panel::About
                | Panel::AirPlay
                | Panel::AirPods
                | Panel::Sound
                | Panel::Network
                | Panel::Bluetooth
                | Panel::Notifications
                | Panel::Performance
                | Panel::Phone
                | Panel::Backup
                | Panel::Integrations
                | Panel::DefaultApps
        )
    }

    /// Whether the panel has Defaults / Revert.
    pub fn resettable(self) -> bool {
        !matches!(
            self,
            Panel::About
                | Panel::Services
                | Panel::AirPlay
                | Panel::AirPods
                | Panel::Display
                | Panel::Sound
                | Panel::Network
                | Panel::Bluetooth
                | Panel::Notifications
                | Panel::Performance
                | Panel::Phone
                | Panel::Backup
                | Panel::Integrations
                | Panel::DefaultApps
        )
    }

    /// Put this panel's part of `settings` back to `from` (the defaults,
    /// or as they were when it opened), and nothing else: it's also how
    /// the panel asks whether that would change anything (at every
    /// drawing).
    pub fn reset(self, settings: &mut Settings, from: &Settings) {
        match self {
            Panel::Appearance => {
                settings.appearance.theme = from.appearance.theme;
                settings.appearance.night_light = from.appearance.night_light.clone();
                settings.tab_font_size = from.tab_font_size;
                settings.tab_title_chars = from.tab_title_chars;
                settings.appearance.menu_icons = from.appearance.menu_icons;
            }
            Panel::Backgrounds => {
                settings.workspace_colors = from.workspace_colors.clone();
                settings.wallpaper = from.wallpaper.clone();
            }
            Panel::Keyboard => {
                // Profiles saved by name stay (Defaults doesn't lose them).
                let mut saved = std::mem::take(&mut settings.keyboard.profiles);
                saved.retain(|p| !from.keyboard.profiles.iter().any(|f| f.name == p.name));
                let drag_windows = settings.keyboard.drag_windows;
                settings.keyboard = from.keyboard.clone();
                settings.keyboard.asus_display_key = Some(from.keyboard.asus_display_key());
                settings.keyboard.accents = Some(from.keyboard.accents());
                settings.keyboard.profiles.extend(saved);
                settings.keyboard.drag_windows = drag_windows;
            }
            Panel::Windows => {
                if settings.keyboard.drag_key() != from.keyboard.drag_key() {
                    settings.keyboard.drag_windows = Some(from.keyboard.drag_key());
                }
                settings.tiling.new_windows = from.tiling.new_windows;
                settings.tiling.main_place = from.tiling.main_place;
                settings.tiling.main_count = from.tiling.main_count;
                settings.tiling.smart_gaps = from.tiling.smart_gaps;
                settings.tiling.snap = from.tiling.snap;
                settings.tiling.app_workspaces.clone_from(&from.tiling.app_workspaces);
                settings.tiling.gap = from.tiling.gap;
                settings.tiling.margin = from.tiling.margin;
                settings.tiling.default_mode = from.tiling.default_mode;
                settings.tiling.layout = from.tiling.layout;
                settings.tiling.floating_apps = from.tiling.floating_apps.clone();
                settings.tiling.new_window_place = Some(from.tiling.new_window_place());
            }
            Panel::Touchpad => {
                settings.touchpad = from.touchpad.clone();
                // Send the effective direction. An omitted choice tells
                // app_server to keep the current one for an older client.
                settings.touchpad.mouse_natural_scroll = Some(from.touchpad.mouse_natural());
                settings.touchpad.workspace_swipe = Some(from.touchpad.workspace_fingers());
                settings.touchpad.natural_swipe = Some(from.touchpad.natural_swiping());
                settings.mouse_speed = from.mouse_speed;
                settings.wheel_speed = from.wheel_speed;
                settings.focus_follows_mouse = from.focus_follows_mouse;
                settings.tip_delay_ms = from.tip_delay_ms;
            }
            Panel::Workspaces => settings.workspace_count = from.workspace_count,
            // Its corners, the screen saver's two among them.
            Panel::HotCorners => {
                settings.hot_corners = Some(from.hot_corners());
                settings.screen_saver.fade_now = from.screen_saver.fade_now;
                settings.screen_saver.never_fade = from.screen_saver.never_fade;
            }
            Panel::DateTime => settings.clock = from.clock.clone(),
            Panel::Language => settings.language = from.language.clone(),
            Panel::Deskbar => {
                if settings.deskbar.spot() != from.deskbar.spot() {
                    settings.deskbar.place = Some(from.deskbar.spot());
                }
                settings.deskbar.unread_dots = from.deskbar.unread_dots;
                settings.deskbar.others_collapsed = from.deskbar.others_collapsed;
            }
            Panel::Power => {
                let p = &mut settings.power;
                *p = olo_protocol::PowerSettings { lock_on_display_off: p.lock_on_display_off, lock_when_away_seconds: p.lock_when_away_seconds, ..from.power.clone() };
            }
            Panel::ScreenSaver => {
                let saver = &mut settings.screen_saver;
                *saver = olo_protocol::ScreenSaverSettings { lock: saver.lock, lock_minutes: saver.lock_minutes, ..from.screen_saver.clone() };
                settings.reconcile_saver_corners();
                // Revert supplies only the actions this pane displaced.
                // Leave any newer use from Hot Corners alone.
                for corner in olo_protocol::Corner::ALL {
                    if settings.corner_use(corner).is_none()
                        && let Some(action) = from.hot_corners.as_ref().and_then(|hot| hot.get(corner))
                    {
                        settings.set_corner_use(corner, Some(olo_protocol::CornerUse::Action(action)));
                    }
                }
            }
            Panel::Security => {} // Each tab resets its own controls.
            Panel::Services => {}
            Panel::Ai => settings.ai = from.ai.clone(),
            Panel::Themes => {
                settings.appearance.look = from.appearance.look.clone();
                settings.appearance.custom = from.appearance.custom.clone();
                settings.wallpaper = from.wallpaper.clone();
            }
            Panel::Display
            | Panel::Backup
            | Panel::About
            | Panel::AirPlay
            | Panel::AirPods
            | Panel::Sound
            | Panel::Network
            | Panel::Bluetooth
            | Panel::Notifications
            | Panel::Performance
            | Panel::Phone
            | Panel::Integrations
            | Panel::DefaultApps => {}
            // (A pane's sections put back their own: `Page::reset`.)
            Panel::Rex
            | Panel::Terminal
            | Panel::Tracker
            | Panel::Calendar
            | Panel::Camera
            | Panel::Browser
            | Panel::Chrome
            | Panel::Doctor
            | Panel::Updates
            | Panel::Mail
            | Panel::Passwords
            | Panel::Pool
            | Panel::Screens
            | Panel::StyledEdit
            | Panel::Telegram
            | Panel::Viewer
            | Panel::Weather => {}
        }
    }
}

/// Per-window state some panels keep (selections, text being typed).
pub enum State {
    None,
    Keyboard(keyboard::State),
    Backgrounds(workspaces::BackgroundsState),
    Display(display::State),
    Sound(sound::State),
    DateTime(Box<datetime::State>),
    DefaultApps(Box<default_apps::State>),
    Deskbar(Box<deskbar::State>),
    Network(Box<network::State>),
    Notifications(Box<notifications::State>),
    Performance(Box<performance::State>),
    Phone(phone::State),
    Backup(Box<backup::State>),
    Bluetooth(Box<bluetooth::State>),
    AirPods(Box<airpods::State>),
    AirPlay(Box<airplay::State>),
    Touchpad(touchpad::State),
    Power(power::State),
    Rex(rex::State),
    ScreenSaver(screensaver::State),
    About(about::State),
    Integrations(Box<integrations::State>),
    Security(Box<security::State>),
    Services(Box<services::State>),
    Themes(Box<themes::State>),
}

impl State {
    pub fn new(panel: Panel, cx: &mut Cx<PanelView>) -> State {
        match panel {
            Panel::Keyboard => State::Keyboard(keyboard::State::new(cx)),
            Panel::Backgrounds => State::Backgrounds(Default::default()),
            Panel::Display => State::Display(Default::default()),
            Panel::Sound => State::Sound(sound::State::new(cx)),
            Panel::DateTime => State::DateTime(Box::new(datetime::State::new(cx))),
            Panel::DefaultApps => State::DefaultApps(Box::new(default_apps::State::new(cx))),
            Panel::Deskbar => State::Deskbar(Box::new(deskbar::State::new(cx))),
            Panel::Themes => State::Themes(Box::new(themes::State::new())),
            Panel::Network => State::Network(Box::new(network::State::new(cx))),
            Panel::Notifications => State::Notifications(Box::new(notifications::State::new(cx))),
            Panel::Performance => State::Performance(Box::new(performance::State::new(cx))),
            Panel::Phone => State::Phone(phone::State::new()),
            Panel::Backup => State::Backup(Box::new(backup::State::new(cx))),
            Panel::Bluetooth => State::Bluetooth(Box::new(bluetooth::State::new(cx))),
            Panel::AirPods => State::AirPods(Box::new(airpods::State::new(cx))),
            Panel::AirPlay => State::AirPlay(Box::new(airplay::State::new(cx))),
            Panel::Touchpad => State::Touchpad(touchpad::State::new(cx)),
            Panel::Rex => State::Rex(rex::State::default()),
            Panel::Power => State::Power(power::State::new(cx)),
            Panel::ScreenSaver => State::ScreenSaver(screensaver::State::new(cx)),
            Panel::About => State::About(about::State::new(cx)),
            Panel::Integrations => State::Integrations(Box::new(integrations::State::new(cx))),
            Panel::Security => State::Security(Box::new(security::State::new(cx))),
            Panel::Services => State::Services(Box::new(services::State::new())),
            _ => State::None,
        }
    }
}

/// A panel's window: the panel's controls, and Defaults and Revert along
/// the bottom for those that change settings (each enabled only when it
/// would change something). A pane's: its sections down the left, the
/// chosen one's page beside them, Defaults and Revert for that page.
pub fn render(v: &mut PanelView, cx: &mut Cx<PanelView>) -> Element {
    // (Its window follows what it shows: `WindowOptions::fits_content`.)
    let panel = v.panel;
    let page = v.page();
    let (settings, outputs, outputs_in, power, server) = {
        let p = prefs();
        (p.settings.clone(), p.outputs.clone(), p.outputs_in, p.power.clone(), p.server.for_pane(cx.messenger()))
    };
    // (Not shown until what it shows from app_server is in, briefly: else
    // it opens waiting, or without its displays, and grows.)
    if ((settings.is_none() && page.needs_server()) || (page == Page::Whole(Panel::Display) && !outputs_in))
        && let Some(hold) = olo_kit::hold_first_show(cx)
    {
        let mut p = prefs();
        // (In since it was looked at: nothing to wait for.)
        if !(p.settings.is_some() && p.outputs_in) {
            p.holds.push(hold);
        }
    }
    // A pane's sections, down its left: the chosen one's page is what
    // the rest of the window shows.
    let inspector = match (&mut v.state, &settings) {
        (State::Rex(st), Some(s)) if page == Page::Rex(rex::Page::Hosts) => st.inspector(&s.rex.hosts),
        _ => None,
    };
    if panel == Panel::Rex {
        cx.set_window_title(inspector.as_ref().map_or_else(|| panel.window_title(), |(_, name, _)| format!("{} · {}", name, olo_kit::words::tr(panel.title()))));
    }
    let inspecting = inspector.is_some();
    let (rows, sidebar_width, selected) = if let Some((at, _, count)) = inspector {
        let rows: Vec<_> = rex::SECTIONS[..count].iter().map(|&name| Row::new("", name)).collect();
        let width = SIDEBAR_MIN.max(olo_kit::widgets::sidebar::width(&rows));
        (rows, width, at)
    } else {
        let (rows, width) = panel.sidebar();
        (rows, width, v.section)
    };
    let side = panel.has_sidebar().then(|| {
        let choose = cx.listener(move |v: &mut PanelView, at: &usize, cx| {
            if inspecting && let State::Rex(st) = &mut v.state {
                st.open(*at);
                cx.notify();
            } else {
                v.show_section(*at, cx);
            }
        });
        let id = if inspecting { "rex-host-sections" } else { "pane-sections" };
        let sidebar = Sidebar::new(id, rows, selected).sections().on_choose(choose).build(cx);
        let side = div().w(px(sidebar_width)).h_full().flex_shrink_0();
        if !inspecting {
            return side.child(sidebar);
        }
        let back = Button::new("All Hosts").on_click(cx.listener(|v: &mut PanelView, _, cx| {
            if let State::Rex(st) = &mut v.state {
                st.back();
                cx.notify();
            }
        }));
        side.flex().flex_col().child(div().flex_1().min_h_0().child(sidebar)).child(div().flex().p(px(m::WINDOW_INSET)).child(back))
    });
    let framed = |content: Element| match side {
        Some(side) => div().size_full().flex().flex_row().child(side).child(content.flex_1().min_w_0()),
        None => content.size_full(),
    };
    let root = div().flex().flex_col();
    // Not connected (yet): panels that need app_server wait.
    if settings.is_none() && page.needs_server() {
        let p = theme::palette();
        return framed(root.items_center().justify_center().child(StringView::new("Waiting for app_server…").color(style::disabled_text(&p))));
    }
    let mut s = settings.unwrap_or_default();
    if page == Page::Whole(Panel::Keyboard) {
        // Compare the same explicit values the footer sends, even when
        // the settings file predates the display key.
        s.keyboard.asus_display_key = Some(s.keyboard.asus_display_key());
        s.keyboard.accents = Some(s.keyboard.accents());
    }
    // Power edits are immediate. Per-setting undo is available from Edit.
    let resettable = page.resettable() && !matches!(&v.state, State::Power(_));
    if page.places_revert()
        && let State::Rex(st) = &mut v.state
    {
        let mut probe = s.clone();
        page.reset(&mut probe, &v.opened, false);
        st.reverts = probe != s;
    }
    let items = {
        let mut ui = Ui::new(cx, &s, &mut v.fields);
        ui.beside(sidebar_width);
        ui.resets(resettable);
        let power = power.as_ref();
        match (page, &mut v.state) {
            (Page::Rex(page), State::Rex(st)) => rex::ui(&mut ui, page, st),
            (Page::Terminal(page), _) => terminal::ui(&mut ui, page),
            (Page::DeskbarWidgets, State::Deskbar(st)) => deskbar::ui(&mut ui, st, v.panel == Panel::Pool),
            (Page::Tracker, _) => tracker::ui(&mut ui),
            (Page::Browser(page), _) => page.ui(&mut ui),
            (Page::Chrome, _) => crate::chrome::ui(&mut ui),
            (Page::Camera, _) => crate::camera::ui(&mut ui),
            (Page::Updates, _) => ui.check_wrapped("Check for system updates automatically", s.check_for_system_updates.unwrap_or(true), |s, on| s.check_for_system_updates = Some(on)),
            (Page::Accounts(tabs), State::Integrations(st)) => integrations::ui_of(&mut ui, st, tabs),
            (Page::Ai(parts), _) => ai::ui_of(&mut ui, parts),
            (Page::Passwords, _) => security::passwords_ui(&mut ui),
            (Page::Security(_), State::Security(st)) => security::ui(&mut ui, st, power.is_some_and(|p| p.policy.percent.is_some())),
            (Page::Whole(panel), state) => match (panel, state) {
                (Panel::Appearance, _) => appearance::ui(&mut ui),
                (Panel::Backgrounds, State::Backgrounds(st)) => workspaces::backgrounds_ui(&mut ui, st),
                (Panel::Display, State::Display(st)) => display::ui(&mut ui, &outputs, power, &server, st),
                (Panel::Keyboard, State::Keyboard(st)) => keyboard::ui(&mut ui, power, &server, st),
                (Panel::Power, State::Power(st)) => power::ui(&mut ui, power, &server, st),
                (Panel::ScreenSaver, State::ScreenSaver(st)) => screensaver::ui(&mut ui, &server, st, power.is_some_and(|p| p.policy.on_battery)),
                (Panel::Sound, State::Sound(st)) => sound::ui(&mut ui, st),
                (Panel::Ai, _) => ai::ui(&mut ui),
                (Panel::Language, _) => crate::language::ui(&mut ui),
                (Panel::Themes, State::Themes(st)) => themes::ui(&mut ui, st),
                (Panel::DateTime, State::DateTime(st)) => datetime::ui(&mut ui, st),
                (Panel::DefaultApps, State::DefaultApps(st)) => default_apps::ui(&mut ui, st),
                (Panel::Deskbar, State::Deskbar(st)) => deskbar::ui(&mut ui, st, false),
                (Panel::Network, State::Network(st)) => network::ui(&mut ui, st),
                (Panel::Notifications, State::Notifications(st)) => {
                    st.telegram = v.panel == Panel::Telegram;
                    notifications::ui(&mut ui, st);
                }
                (Panel::Performance, State::Performance(st)) => performance::ui(&mut ui, st),
                (Panel::Phone, State::Phone(st)) => phone::ui(&mut ui, st),
                (Panel::Backup, State::Backup(st)) => backup::ui(&mut ui, st),
                (Panel::Bluetooth, State::Bluetooth(st)) => bluetooth::ui(&mut ui, st),
                (Panel::AirPods, State::AirPods(st)) => airpods::ui(&mut ui, st),
                (Panel::AirPlay, State::AirPlay(st)) => airplay::ui(&mut ui, st),
                (Panel::Touchpad, State::Touchpad(st)) => touchpad::ui(&mut ui, st),
                (Panel::Services, State::Services(st)) => services::ui(&mut ui, st),
                (Panel::Windows, _) => windows::ui(&mut ui, &outputs),
                (Panel::Workspaces, _) => workspaces::ui(&mut ui),
                (Panel::HotCorners, _) => crate::hot_corners::ui(&mut ui),
                (Panel::About, State::About(st)) => about::ui(&mut ui, st),
                (Panel::Integrations, State::Integrations(st)) => integrations::ui(&mut ui, st),
                _ => {}
            },
            _ => {}
        }
        ui.take()
    };
    // (Never shorter than what's in it: the window grows to it, and
    // too much for the screen pushes Defaults and Revert down, where the
    // window scrolls and the layout lint sees it. A list in it shrinks and
    // scrolls.)
    let root = if panel.has_tabs() {
        let names = panel.sections().iter().map(|s| olo_kit::SharedString::from(s.name)).collect::<Vec<_>>();
        let choose = cx.listener(|v: &mut PanelView, at: &usize, cx| v.show_section(*at, cx));
        let tabs = olo_kit::widgets::TabView::new("app-sections", names, v.section).grows().on_select(choose);
        let content = div().flex_1().flex().flex_col().gap(px(m::SPACING)).children(items);
        root.child(div().flex_1().flex().flex_col().p(px(m::WINDOW_INSET)).child(tabs.child(content)))
    } else {
        root.child(div().flex_1().flex().flex_col().gap(px(m::SPACING)).p(px(m::WINDOW_INSET)).children(items))
    };
    let close = || Button::new("Close").on_click(|_, cx| cx.request_close());
    if !resettable || page.places_revert() {
        if panel == Panel::Rex {
            let mut footer = div().flex().flex_row().px(px(m::WINDOW_INSET)).pb(px(m::WINDOW_INSET));
            if inspecting
                && let State::Rex(st) = &mut v.state
                && let Some(actions) = st.live.footer.take()
            {
                footer = footer.gap(px(m::SPACING)).items_center().child(div().flex_1().min_w_0().child(actions));
            } else {
                footer = footer.child(div().flex_1());
            }
            return framed(root.child(footer.child(close())));
        }
        return framed(root);
    }

    let defaults = Settings::default();
    let differs = |from: &Settings, to_defaults: bool| {
        let mut probe = s.clone();
        page.reset(&mut probe, from, to_defaults);
        probe != s
    };
    // (While a shortcut's keys are typed, only Esc is the way out: they'd
    // throw the change away under the hand typing it.)
    let typing = matches!(&v.state, State::Keyboard(k) if k.shortcuts.recording());
    let mut opened = v.opened.clone();
    if let State::ScreenSaver(st) = &mut v.state {
        for corner in olo_protocol::Corner::ALL {
            if s.hot_corners.as_ref().is_some_and(|hot| hot.get(corner).is_some()) {
                st.displaced.set(corner, None);
            }
        }
        opened.hot_corners = Some(st.displaced.clone());
    }
    let (to_defaults, to_opened) = (differs(&defaults, true) && !typing && page.has_defaults(), differs(&opened, false) && !typing);
    let footer = div()
        .flex()
        .flex_row()
        .gap(px(m::SPACING))
        .px(px(m::WINDOW_INSET))
        .pb(px(m::WINDOW_INSET))
        .child(Button::new("Defaults").min_width(m::BUTTON_MIN_WIDTH).enabled(to_defaults).on_click(move |_, _| page.reset_pressed("Defaults", &Settings::default())))
        .child(Button::new("Revert").min_width(m::BUTTON_MIN_WIDTH).enabled(to_opened).on_click(move |_, _| page.reset_pressed("Revert", &opened)));
    let footer = if panel == Panel::Rex { footer.child(div().flex_1()).child(close()) } else { footer };
    framed(root.child(footer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resetting_pool_widgets_keeps_deskbar_position_and_layout_keeps_widgets() {
        use olo_protocol::deskbar::{Measure, Spot, Widget};
        let mut edited = Settings::default();
        edited.deskbar.widgets.push(Widget::new(7, Measure::WorkspacePager));
        edited.deskbar.running_group = true;
        edited.deskbar.place = Some(Spot::BottomLeft);
        edited.deskbar.unread_dots = false;
        let mut now = edited.clone();
        let defaults = Settings::default();
        let widgets = Panel::Pool.page(Panel::Pool.section_called("Deskbar").unwrap());
        widgets.reset(&mut now, &defaults, true);
        assert!(now.deskbar.widgets.is_empty() && !now.deskbar.running_group);
        assert_eq!(now.deskbar.spot(), Spot::BottomLeft);
        assert!(!now.deskbar.unread_dots);
        widgets.reset(&mut now, &edited, false);
        assert_eq!(now.deskbar, edited.deskbar);
        Page::Whole(Panel::Deskbar).reset(&mut now, &defaults, true);
        assert_eq!(now.deskbar.spot(), defaults.deskbar.spot());
        assert!(now.deskbar.unread_dots);
        assert_eq!(now.deskbar.widgets, edited.deskbar.widgets);
        assert!(now.deskbar.running_group);
    }

    #[test]
    fn windows_defaults_and_revert_include_tiling_and_app_destinations() {
        let mut opened = Settings::default();
        let t = &mut opened.tiling;
        t.new_windows = olo_protocol::NewWindows::Last;
        t.main_place = olo_protocol::Tile::Right;
        t.main_count = 3;
        t.smart_gaps = !t.smart_gaps;
        t.snap = !t.snap;
        t.app_workspaces.push(olo_protocol::AppWorkspace { app_id: "olo.mail".into(), workspace: 2 });
        let mut now = opened.clone();
        let defaults = Settings::default();
        Page::Whole(Panel::Windows).reset(&mut now, &defaults, true);
        assert_eq!(now.tiling, defaults.tiling);
        Page::Whole(Panel::Windows).reset(&mut now, &opened, false);
        assert_eq!(now.tiling, opened.tiling);
    }

    #[test]
    fn screen_saver_revert_restores_only_the_corner_it_took() {
        use olo_protocol::{Corner::*, CornerAction::*, CornerUse::*};
        let page = Page::Whole(Panel::ScreenSaver);
        let mut opened = Settings::default();
        opened.set_corner_use(TopLeft, Some(Action(Overview)));
        opened.set_corner_use(BottomRight, Some(NoScreenSaver));
        let mut s = opened.clone();
        s.set_corner_use(TopLeft, Some(StartScreenSaver));
        s.set_corner_use(TopRight, Some(Action(ShowDesktop)));
        s.set_corner_use(BottomRight, Some(Action(AppOverview)));
        page.reset(&mut s, &Settings::default(), true);
        assert_eq!(s.corner_use(TopLeft), None);
        assert_eq!(s.corner_use(BottomRight), Some(Action(AppOverview)));
        page.reset(&mut s, &opened, false);
        assert_eq!(s.corner_use(TopLeft), Some(Action(Overview)));
        assert_eq!(s.corner_use(TopRight), Some(Action(ShowDesktop)));
        assert_eq!(s.corner_use(BottomRight), Some(NoScreenSaver));
        s.screen_saver.never_fade = None;
        assert_eq!(s.corner_use(BottomRight), None);
    }

    #[test]
    fn mouse_defaults_and_revert_send_the_wheel_direction() {
        let old: Settings = serde_json::from_str(r#"{"touchpad":{"natural_scroll":true}}"#).unwrap();
        assert!(old.touchpad.mouse_natural());
        let mut settings = old.clone();
        let page = Page::Whole(Panel::Touchpad);
        page.reset(&mut settings, &Settings::default(), true);
        assert_eq!(settings.touchpad.mouse_natural_scroll, Some(false));

        let off = settings.clone();
        page.reset(&mut settings, &Settings::default(), true);
        assert_eq!(settings, off);

        page.reset(&mut settings, &old, false);
        assert_eq!(settings.touchpad.mouse_natural_scroll, Some(true));
        assert!(settings.touchpad.natural_scroll);
    }

    #[test]
    fn mouse_defaults_and_revert_restore_wheel_speed() {
        let defaults = Settings::default();
        let mut opened = defaults.clone();
        opened.wheel_speed = 1.75;
        let mut settings = opened.clone();
        let page = Page::Whole(Panel::Touchpad);
        page.reset(&mut settings, &defaults, true);
        assert_eq!(settings.wheel_speed, defaults.wheel_speed);
        page.reset(&mut settings, &opened, false);
        assert_eq!(settings.wheel_speed, 1.75);
    }

    #[test]
    fn defaults_and_revert_leave_the_screen_lock_and_manager_choices_in_security() {
        let mut settings = Settings::default();
        settings.screen_saver.lock = true;
        settings.screen_saver.lock_minutes = 30;
        settings.power.lock_on_display_off = false;
        settings.power.lock_when_away_seconds = 60;
        settings.security.never_lock_by_itself = Some(true);
        settings.security.passwords.ssh_agent = false;
        settings.security.passwords.manager = olo_protocol::PasswordManager::OnePassword;
        settings.security.passwords.unlock_with_screen = false;
        settings.security.passwords.lock_minutes = 5;
        let security = settings.clone();
        for defaults in [true, false] {
            settings.security.passwords.clear_seconds = 300;
            settings.screen_saver.run_minutes = 30;
            settings.power.wake_on_return = !security.power.wake_on_return;
            for page in [Page::Whole(Panel::ScreenSaver), Page::Whole(Panel::Power), Page::Passwords] {
                page.reset(&mut settings, &Settings::default(), defaults);
            }
            assert!(settings == security, "Reset changed settings on another page");
        }
        let lock = Page::Security(security::Tab::ScreenLock);
        lock.reset(&mut settings, &Settings::default(), true);
        assert!(settings.security.automatic_locking());
        assert_eq!(settings.power.lock_when_away_seconds, 0);
        lock.reset(&mut settings, &security, false);
        assert!(settings == security, "Revert did not restore the lock policy and delays");
        let manager = Page::Security(security::Tab::Manager);
        manager.reset(&mut settings, &Settings::default(), true);
        assert_eq!(settings.security.passwords.manager, olo_protocol::PasswordManager::Olo);
        assert!(settings.security.passwords.unlock_with_screen);
        manager.reset(&mut settings, &security, false);
        assert!(settings == security, "Revert did not restore the manager's settings");
    }

    #[test]
    fn keyboard_defaults_and_revert_send_the_display_key_and_accents() {
        let page = Page::Whole(Panel::Keyboard);
        let mut opened = Settings::default();
        opened.keyboard.asus_display_key = Some(true);
        // (Accents turned off on the Mac profile, whose default has them.)
        opened.keyboard.accents = Some(false);
        let mut settings = opened.clone();
        let wire = |s: &Settings| {
            let k = serde_json::to_value(s).unwrap()["keyboard"].clone();
            (k["asus_display_key"].clone(), k["accents"].clone())
        };
        page.reset(&mut settings, &Settings::default(), true);
        assert_eq!(wire(&settings), (false.into(), true.into()), "omitting a field leaves F7 on, or accents off");
        let off = settings.clone();
        page.reset(&mut settings, &Settings::default(), true);
        assert_eq!(settings, off);
        page.reset(&mut settings, &opened, false);
        assert_eq!(wire(&settings), (true.into(), false.into()));
        page.reset(&mut settings, &Settings::default(), false);
        assert_eq!(wire(&settings), (false.into(), true.into()));
    }

    #[test]
    fn windows_defaults_and_revert_send_the_drag_key() {
        use olo_protocol::DragKey;

        let before_upgrade = Settings::default();
        let mut settings = before_upgrade.clone();
        settings.keyboard.drag_windows = Some(DragKey::Alt);
        let page = Page::Whole(Panel::Windows);
        page.reset(&mut settings, &before_upgrade, true);
        assert_eq!(settings.keyboard.drag_windows, Some(DragKey::Off));

        let mut opened = before_upgrade.clone();
        opened.keyboard.drag_windows = Some(DragKey::Super);
        page.reset(&mut settings, &opened, false);
        assert_eq!(settings.keyboard.drag_windows, Some(DragKey::Super));
        page.reset(&mut settings, &before_upgrade, false);
        assert_eq!(settings.keyboard.drag_windows, Some(DragKey::Off));

        settings.keyboard.drag_windows = Some(DragKey::Alt);
        Page::Whole(Panel::Keyboard).reset(&mut settings, &before_upgrade, true);
        assert_eq!(settings.keyboard.drag_windows, Some(DragKey::Alt));
    }

    /// Camera's Defaults and Revert send its settings as values, as app_server
    /// keeps a setting an older client leaves out: put back to None,
    /// Confirm on Screen would stay on. At its defaults the page offers
    /// no Defaults.
    #[test]
    fn camera_defaults_and_revert_send_their_values() {
        let defaults = Settings::default();
        let page = Page::Camera;
        let mut settings = defaults.clone();
        page.reset(&mut settings, &defaults, true);
        assert_eq!(settings, defaults, "nothing to put back");

        settings.camera.confirm_on_screen = Some(true);
        let opened = settings.clone();
        page.reset(&mut settings, &defaults, true);
        assert_eq!(settings.camera.confirm_on_screen, Some(false));
        page.reset(&mut settings, &opened, false);
        assert_eq!(settings.camera.confirm_on_screen, Some(true));
    }

    /// Deskbar's menu and the command palette (`olo_xdg::apps`) list what
    /// Preferences has, by the same arguments, names and icons: the
    /// desktop's panels, and the apps' panes after them.
    #[test]
    fn deskbar_lists_every_panel_and_pane() {
        let ours = |of: &[Panel]| -> Vec<(&str, &str, &str)> { of.iter().filter(|p| **p != Panel::About).map(|p| (p.arg(), p.title(), p.icon())).collect() };
        assert_eq!(ours(Panel::ALL), olo_xdg::apps::PREFERENCE_PANELS);
        assert_eq!(ours(Panel::APPS), olo_xdg::apps::APP_PANES);
        for (arg, _, _) in olo_xdg::apps::PREFERENCE_PANELS.iter().chain(olo_xdg::apps::APP_PANES) {
            assert!(Panel::from_arg(arg).is_some());
        }
        // The apps' panes by their names, as a list of apps reads.
        let names: Vec<&str> = Panel::APPS.iter().map(|p| p.title()).collect();
        let mut sorted = names.clone();
        sorted.sort_by_key(|n| n.to_lowercase());
        assert_eq!(names, sorted);
    }

    /// What an app's Preferences… asks for (`Menu::app_items`, by the
    /// app's own name) is a pane or a panel here: an app whose menu names
    /// one Preferences doesn't know opens nothing, and says nothing.
    #[test]
    fn every_apps_preferences_opens_something() {
        for (arg, shows) in [
            ("rex", Panel::Rex),
            ("terminal", Panel::Terminal),
            ("tracker", Panel::Tracker),
            ("mail", Panel::Mail),
            ("calendar", Panel::Calendar),
            ("camera", Panel::Camera),
            ("telegram", Panel::Telegram),
            ("weather", Panel::Weather),
            ("viewer", Panel::Viewer),
            ("styled-edit", Panel::StyledEdit),
            ("doctor", Panel::Doctor),
            ("updates", Panel::Updates),
            ("passwords", Panel::Passwords),
            ("pool", Panel::Pool),
            ("screens", Panel::Screens),
            // (Apps whose settings are one of the desktop's panels.)
            ("activity", Panel::Performance),
            ("todo", Panel::Notifications),
            ("backup", Panel::Backup),
            ("notifications", Panel::Notifications),
            ("phone", Panel::Phone),
        ] {
            assert_eq!(Panel::from_arg(arg), Some(shows), "{arg}");
        }
    }

    /// A pane's sections: each named once; a pane of one has no sidebar
    /// and is its page's size, one of several is its sidebar wider; a
    /// section asked for by name, whatever its case; past its last, its
    /// first. And no section is a pane itself (a sidebar in a sidebar).
    #[test]
    fn a_panes_sections() {
        for pane in Panel::every() {
            let sections = pane.sections();
            let mut names: Vec<&str> = sections.iter().map(|s| s.name).collect();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), sections.len(), "{pane:?}: a section named twice");
            for s in sections {
                assert!(s.page.panel().sections().is_empty() || !matches!(s.page, Page::Whole(_)), "{pane:?} ▸ {}: a pane inside a pane", s.name);
            }
        }
        assert!(Panel::Sound.sections().is_empty() && !Panel::Sound.has_sidebar());
        assert_eq!(Panel::Sound.page(3), Page::Whole(Panel::Sound));
        assert!(!Panel::Weather.has_sidebar());
        assert_eq!(Panel::Weather.design().0, Panel::Weather.page(0).size().0 as f32);
        assert!(Panel::Rex.has_sidebar());
        assert_eq!(Panel::Rex.design(), (rex::SIZE.0 as f32 + SIDEBAR_MIN, rex::SIZE.1 as f32));
        // A pane is one size, with room for the largest of its sections:
        // Mail's accounts are wider and taller than its assistant's box,
        // and its two sections use tabs instead of a sidebar.
        let (accounts, assistant) = (Panel::Mail.page(0).size(), Panel::Mail.page(1).size());
        assert!(accounts.0 > assistant.0 && accounts.1 > assistant.1);
        assert!(Panel::Mail.has_tabs() && !Panel::Mail.has_sidebar());
        assert_eq!(Panel::Mail.design(), (accounts.0 as f32, accounts.1 as f32));
        // No panel or pane is wider than the smallest screen has room for
        // beside Deskbar, but one that can be laid out narrower: it would
        // scroll across there. (AI's three columns were 1100 points, six
        // too many; with a sidebar beside them, in Token Pool's pane, 1276.)
        for pane in Panel::every().chain([Panel::AirPods]) {
            assert!(pane.design().0 <= olo_kit::screen_room_across() || pane.narrowest().is_some(), "{pane:?}: {} across", pane.design().0);
        }
        assert_eq!(Panel::Rex.section_called("hosts"), Some(3));
        // The live lint opens every section of every pane by its name
        // (tools/dev/ui-lint's PANES: a sidebar's rows aren't tabs it
        // clicks): a pane or a section it doesn't name is never looked at
        // live, as none of the apps' panes was until they were listed.
        let lint = include_str!("../../../tools/dev/ui-lint");
        let listed = lint.split("PANES = {").nth(1).and_then(|rest| rest.split("\n}").next()).expect("tools/dev/ui-lint has no PANES");
        for pane in Panel::APPS {
            let names: Vec<String> = pane.sections().iter().map(|s| format!("\"{}\"", s.name)).collect();
            let line = format!("\"{}\": [{}],", pane.arg(), names.join(", "));
            assert!(listed.contains(&line), "tools/dev/ui-lint's PANES hasn't {line}");
        }
        assert_eq!(listed.matches("\": [").count(), Panel::APPS.len(), "tools/dev/ui-lint's PANES names a pane Preferences hasn't");
        // A page's button to another panel stays in a pane that holds
        // both: Performance's Open Power, in Olo Doctor's.
        assert_eq!(Panel::Doctor.section_of(Panel::Power), Some(1));
        assert_eq!(Panel::Performance.section_of(Panel::Power), None);
        assert_eq!(Panel::Rex.section_called("Settings"), None);
        assert_eq!(Panel::Rex.page(9), Page::Rex(rex::Page::General));
    }
}
