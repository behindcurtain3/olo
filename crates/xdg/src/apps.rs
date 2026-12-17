//! Olo's own applications, which need no .desktop entry to be named
//! and drawn (Deskbar, Twitcher).

/// Olo's own applications: binary, name, icon.
pub const OUR_APPS: &[(&str, &str, &str)] = &[
    ("olo-tracker", "Tracker", "tracker"),
    ("olo-terminal", "Terminal", "terminal"),
    ("olo-armada", "Olo Agent Armada", "agent-armada"),
    ("olo-rex", "Olo Rex Client", "rex"),
    ("olo-chrome", "Google Chrome", "google-chrome"),
    ("olo-browser", "Browser", "browser"),
    ("olo-styled-edit", "StyledEdit", "styled-edit"),
    ("olo-passwords", "Passwords", "passwords"),
    ("olo-deskcalc", "DeskCalc", "calculator"),
    ("olo-viewer", "Viewer", "show-image"),
    ("olo-activity", "Activity Monitor", "activity"),
    ("olo-drive-setup", "DriveSetup", "drive-setup"),
    ("olo-disk-usage", "DiskUsage", "disk-usage"),
    // (Preferences ▸ Backup's icon until it has one of its own.)
    ("olo-diskbackup", "DiskBackup", "diskbackup"),
    ("olo-screen", "Agent Screens", "agent-screens"),
    ("olo-logs", "Log Viewer", "logs"),
    ("olo-screenshot", "Screenshot", "screenshot"),
    ("olo-pool", "Token Pool", "token-pool"),
    ("olo-telegram", "Telegram", "telegram"),
    ("olo-phone", "Phone", "phone"),
    ("olo-slack", "Slack", "slack"),
    ("olo-doctor", "Olo Doctor", "doctor"),
    ("olo-updates", "OS Updates", "software-update"),
    ("olo-weather", "Weather", "weather"),
    ("olo-speedtest", "Speed Test", "speed-test"),
    ("olo-kache", "Kache", "kache"),
    ("olo-calendar", "Calendar", "calendar"),
    ("olo-camera", "Camera", "camera"),
    ("olo-todo", "To-Do", "todo"),
    ("olo-mail", "Mail", "mail"),
];

/// Our apps made for the systems whose packages they keep: OS Updates
/// knows Fedora's (the DNF5 service), Arch's (pacman's own files) and
/// Debian's (PackageKit's apt). Other systems do not offer these apps
/// ([`offered`]).
pub const KNOWN_SYSTEMS_ONLY: &[&str] = &["olo-updates"];

/// Whether our app `bin` is installed ([`crate::find_program`]) and
/// this system offers it (one of [`KNOWN_SYSTEMS_ONLY`] only on Fedora,
/// Arch or Debian): what Deskbar's menu and the palette show.
pub fn offered(bin: &str) -> bool {
    static KNOWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::find_program(bin).is_some()
        && (!KNOWN_SYSTEMS_ONLY.contains(&bin)
            || *KNOWN.get_or_init(|| {
                let root = std::path::Path::new("/");
                is_fedora(root) || is_arch(root) || is_debian(root)
            }))
}

/// The system under `root` and those it's made from (os-release's ID
/// and ID_LIKE).
fn os_ids(root: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(root.join("etc/os-release")).or_else(|_| std::fs::read_to_string(root.join("usr/lib/os-release"))).unwrap_or_default();
    text.lines().filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE="))).flat_map(|v| v.trim_matches('"').split_whitespace().map(str::to_owned).collect::<Vec<_>>()).collect()
}

/// Whether the system under `root` is Fedora or made from it (a remix).
pub fn is_fedora(root: &std::path::Path) -> bool {
    os_ids(root).iter().any(|id| id == "fedora")
}

/// Whether the system under `root` is Arch Linux or made from it
/// (CachyOS, EndeavourOS, Manjaro).
pub fn is_arch(root: &std::path::Path) -> bool {
    os_ids(root).iter().any(|id| id == "arch")
}

/// Whether the system under `root` is Debian or made from it (Ubuntu,
/// Linux Mint, Pop!_OS: their ID_LIKE names it).
pub fn is_debian(root: &std::path::Path) -> bool {
    os_ids(root).iter().any(|id| id == "debian")
}

/// Our apps that are a web app in Olo's Chrome (olo-slack): the Wayland
/// app id Chrome gives the app's window (`--app=URL`: `chrome-`, the
/// URL's host and path, `-`, the profile folder's name), and ours.
pub const WEB_APPS: &[(&str, &str)] = &[("chrome-app.slack.com__client-Default", "olo.slack")];

/// Whether `id` (ours) is one of our web apps in Chrome ([`WEB_APPS`]):
/// its window is Chrome's, and takes Chrome's keys.
pub fn is_web_app(id: &str) -> bool {
    WEB_APPS.iter().any(|(_, ours)| *ours == id)
}

/// The app id a window goes by: the one it gave, or ours for one of our
/// web apps' windows ([`WEB_APPS`]).
pub fn window_app_id(given: String) -> String {
    match WEB_APPS.iter().find(|(chrome, _)| *chrome == given) {
        Some((_, ours)) => (*ours).to_owned(),
        None => given,
    }
}

/// Our applications that open another window when asked while running
/// (`--new-window`, handed to the running copy): Tracker's New Window.
pub const NEW_WINDOW: &[&str] = &["olo-tracker", "olo-terminal", "olo-rex", "olo-styled-edit"];

/// The app id our program `bin` runs as ("olo-styled-edit" is
/// "olo.styled-edit"), for `instance`.
pub fn app_id_of(bin: &str) -> Option<String> {
    bin.strip_prefix("olo-").map(|rest| format!("olo.{rest}"))
}

/// The desktop's panels `olo-preferences <arg>` opens: argument, name,
/// icon. Deskbar's Preferences menu lists exactly these, then the apps'
/// panes ([`APP_PANES`]) in a menu of their own.
pub const PREFERENCE_PANELS: &[(&str, &str, &str)] = &[
    ("ai", "AI", "ai"),
    ("airplay", "AirPlay", "airplay"),
    ("appearance", "Appearance", "appearance"),
    ("backgrounds", "Backgrounds", "backgrounds"),
    ("backup", "Backup", "backup"),
    ("bluetooth", "Bluetooth", "bluetooth"),
    ("datetime", "Date & Time", "datetime"),
    ("default-apps", "Default Apps", "default-apps"),
    ("deskbar", "Deskbar", "deskbar"),
    ("display", "Display", "display"),
    ("hot-corners", "Hot Corners", "hot-corners"),
    ("integrations", "Integrations", "integrations"),
    ("keyboard", "Keyboard", "keyboard"),
    ("language", "Language & Region", "language"),
    ("network", "Network", "network-prefs"),
    ("notifications", "Notifications", "notifications"),
    ("performance", "Performance", "performance"),
    ("phone", "Phone", "phone"),
    ("power", "Power", "power"),
    ("screensaver", "Screen Saver", "screensaver"),
    ("security", "Security", "security"),
    ("services", "Services", "process"),
    ("sound", "Sound", "sound"),
    ("themes", "Themes", "themes"),
    ("touchpad", "Touchpad & Mouse", "touchpad"),
    ("windows", "Windows", "windows"),
    ("workspaces", "Workspaces", "workspaces"),
];

/// The apps' panes `olo-preferences <arg>` opens: argument, the app's
/// name, its icon. What each app's own Preferences… opens (its first
/// menu's, Command-comma: `olo_kit::Menu::app_items`), with everything of
/// that app's in it; listed after the desktop's panels wherever they are
/// (Deskbar's Preferences ▸ Applications, Preferences' own window, the
/// command palette). An app whose settings are one of the desktop's
/// panels has no pane: its Preferences… opens that panel.
pub const APP_PANES: &[(&str, &str, &str)] = &[
    ("screens", "Agent Screens", "agent-screens"),
    ("browser", "Browser", "browser"),
    ("calendar", "Calendar", "calendar"),
    ("camera", "Camera", "camera"),
    ("chrome", "Google Chrome", "google-chrome"),
    ("mail", "Mail", "mail"),
    ("doctor", "Olo Doctor", "doctor"),
    ("rex", "Olo Rex Client", "rex"),
    ("updates", "OS Updates", "software-update"),
    ("passwords", "Passwords", "passwords"),
    ("styled-edit", "StyledEdit", "styled-edit"),
    ("telegram", "Telegram", "telegram"),
    ("terminal", "Terminal", "terminal"),
    ("pool", "Token Pool", "token-pool"),
    ("tracker", "Tracker", "tracker"),
    ("viewer", "Viewer", "show-image"),
    ("weather", "Weather", "weather"),
];

/// Every panel and pane `olo-preferences <arg>` opens: the desktop's,
/// then the apps'.
pub fn preference_panes() -> impl Iterator<Item = &'static (&'static str, &'static str, &'static str)> + Clone {
    PREFERENCE_PANELS.iter().chain(APP_PANES)
}

/// What to call the app `app_id` (or a program's name) and its icon:
/// ours, else its desktop entry's (`entry`, as `desktop_entry::find`
/// finds it), else the id's last part capitalised.
pub fn app_name(app_id: &str, entry: Option<&crate::desktop_entry::DesktopEntry>) -> (String, Option<String>) {
    if let Some((n, i)) = our_app(app_id) {
        (n.to_owned(), Some(i.to_owned()))
    } else if let Some(e) = entry {
        (e.name.clone(), e.icon.clone())
    } else if !app_id.is_empty() {
        let last = app_id.rsplit('.').next().unwrap_or(app_id);
        let mut name: String = last.to_owned();
        if let Some(f) = name.get_mut(0..1) {
            f.make_ascii_uppercase();
        }
        (name, Some(app_id.to_owned()))
    } else {
        (String::new(), None)
    }
}

/// App ids of our own apps map straight to names and icons.
pub fn our_app(app_id: &str) -> Option<(&'static str, &'static str)> {
    let short = app_id.strip_prefix("olo.").unwrap_or(app_id);
    OUR_APPS.iter().find(|(bin, _, _)| bin.strip_prefix("olo-") == Some(short)).map(|(_, name, icon)| (*name, *icon)).or(match short {
        "preferences" => Some(("Preferences", "preferences")),
        "notifications" => Some(("Notifications", "notifications")),
        // Its windows are the password alerts polkit and the keyring ask for.
        "polkit-agent" => Some(("Authentication", "authentication")),
        // Its windows are the alerts about stuck processes and memory.
        "supervisor" => Some(("Performance", "performance")),
        "kit-demo" => Some(("Kit Demo", "application")),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app's pane is listed by its app's name: Deskbar's Preferences ▸
    /// Applications shows the panes of the apps installed, found by that
    /// name, so a pane under any other name is in no menu.
    #[test]
    fn every_pane_is_an_apps_by_its_name() {
        for (arg, name, _) in APP_PANES {
            assert!(OUR_APPS.iter().any(|(_, app, _)| app == name), "{arg}: no app is called “{name}”");
        }
    }
}
