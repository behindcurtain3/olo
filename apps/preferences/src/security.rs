//! Security shares the screen lock settings with Power and Screen Saver.
//! The Passwords app has a separate page for sync, clipboard and op.

use std::sync::{Arc, OnceLock};

use olo_kit::SharedString;
use olo_protocol::{PasswordManager, Settings};
use olo_sync::Mutex;
use serde::Deserialize;

use olo_kit::{
    Cx, ParentElement as _, Styled as _, div, metrics as m, px,
    widgets::{StringView, TabView},
};

/// How wide Sign In's opening note is at most: about eighty letters a
/// line.
const INTRO_WIDTH: f32 = 520.0;

use crate::{
    PanelView,
    form::{Ui, divider_for},
    panel,
    power::minutes_menu,
    security_keys, touchid,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    SignIn,
    ScreenLock,
    Manager,
    Codes,
}

const TABS: [(Tab, &str); 4] = [(Tab::SignIn, "Sign In"), (Tab::ScreenLock, "Screen Lock"), (Tab::Manager, "Password Manager"), (Tab::Codes, "Codes & Secrets")];

impl Tab {
    pub fn name(self) -> &'static str {
        TABS[self as usize].1
    }

    pub fn reset(self, s: &mut Settings, from: &Settings) {
        match self {
            Self::SignIn => s.security.keys = from.security.keys.clone(),
            Self::ScreenLock => {
                if s.security.never_lock_by_itself.is_some() {
                    s.security.never_lock_by_itself = Some(!from.security.automatic_locking());
                }
                s.screen_saver.lock = from.screen_saver.lock;
                s.screen_saver.lock_minutes = from.screen_saver.lock_minutes;
                s.power.lock_on_display_off = from.power.lock_on_display_off;
                s.power.lock_when_away_seconds = from.power.lock_when_away_seconds;
            }
            Self::Manager => {
                let p = &mut s.security.passwords;
                let saved = &from.security.passwords;
                p.lock_minutes = saved.lock_minutes;
                if !p.manager_omitted.0 && !p.unlock_with_screen_omitted.0 {
                    p.ssh_agent = saved.ssh_agent;
                    p.manager = saved.manager;
                    p.unlock_with_screen = saved.unlock_with_screen;
                }
            }
            // Phone saves its code settings separately in phone.json.
            Self::Codes => {}
        }
    }
}

pub struct State {
    pub tab: Tab,
    pub keys: security_keys::State,
    pub touchid: touchid::State,
    sensor: Arc<OnceLock<Option<bool>>>,
    agent: Arc<Mutex<Option<Agent>>>,
    launch: Arc<Mutex<Launch>>,
}

impl State {
    pub fn new(cx: &mut Cx<PanelView>) -> State {
        let sensor = Arc::new(OnceLock::new());
        if crate::power::demo() {
            let _ = sensor.set(Some(true));
        } else {
            let (sensor, proxy) = (sensor.clone(), olo_kit::proxy());
            std::thread::spawn(move || {
                let _ = sensor.set(crate::power::presence_sensor());
                proxy.send(crate::Msg::Redraw);
            });
        }
        let agent = Arc::new(Mutex::new(None));
        if cfg!(test) {
            *agent.lock().unwrap() = Some(Agent::read());
        } else {
            let (agent, proxy) = (agent.clone(), olo_kit::proxy());
            std::thread::spawn(move || {
                let status = Agent::read();
                *agent.lock().unwrap() = Some(status);
                proxy.send(crate::Msg::Redraw);
            });
        }
        State { agent, launch: Arc::default(), tab: Tab::SignIn, keys: security_keys::State::new(cx), touchid: touchid::State::new(cx), sensor }
    }
}

pub fn show_tab(st: &mut State, tab: &str) {
    if tab.eq_ignore_ascii_case("Passwords") {
        st.tab = Tab::Manager;
    } else if let Some(&(choice, _)) = TABS.iter().find(|(_, name)| name.eq_ignore_ascii_case(tab)) {
        st.tab = choice;
    }
}

pub fn open_lock_settings(ui: &mut Ui) {
    ui.button("Screen Lock…", |_, _| crate::prefs().handle_args(&["security".into(), "--tab".into(), "Screen Lock".into()]));
}

/// `battery` is true when this computer has a battery (app_server's
/// power status reports its charge).
pub fn ui(ui: &mut Ui, st: &mut State, battery: bool) {
    let items = ui.collect(|ui| match st.tab {
        Tab::SignIn => sign_in(ui, st),
        Tab::ScreenLock => screen_lock(ui, st.sensor.get().copied(), battery),
        Tab::Manager => password_manager(ui, st),
        Tab::Codes => ui.columns(crate::phone::codes, |ui| ui.bbox("Programs’ Secrets", secrets_note)),
    });
    let pick = ui.on_view(|v, i: &usize, cx| {
        if let panel::State::Security(st) = &mut v.state {
            st.tab = TABS[*i].0;
        }
        cx.notify();
    });
    let at = st.tab as usize;
    let tabs: Vec<SharedString> = TABS.into_iter().map(|(_, name)| SharedString::from(name)).collect();
    ui.add(div().flex_1().flex().flex_col().child(TabView::new("security-tabs", tabs, at).grows().on_select(pick).child(div().flex_1().flex().flex_col().gap(px(m::SPACING)).children(items))));
}

pub const PASSWORDS: (u32, u32) = (848, 164);

pub fn passwords_ui(ui: &mut Ui) {
    let p = ui.s.security.passwords.clone();
    ui.columns(
        |ui| {
            ui.bbox("Passwords: Syncing with 1Password", |ui| {
                ui.radio("Automatically", p.auto_sync, |s| s.security.passwords.auto_sync = true);
                ui.radio("Only when I choose Sync Now", !p.auto_sync, |s| s.security.passwords.auto_sync = false);
            });
            ui.bbox("Passwords: Command line", |ui| {
                ui.enabled_if(p.manager == PasswordManager::Olo, |ui| {
                    ui.check_wrapped("Answer 1Password’s op command", p.op_cli, |s, v| s.security.passwords.op_cli = v);
                });
            });
        },
        |ui| clipboard(ui, &p),
    );
}

/// Every way in besides the password, side by side.
fn sign_in(ui: &mut Ui, st: &mut State) {
    // (About eighty letters a line, not the pane's whole width: Opus's look,
    // which had it 1190 pixels long at 1.5×; and in two sentences, its
    // first had lost a verb.)
    ui.add(div().max_w(px(INTRO_WIDTH)).child(StringView::new("Once set up, each of these can stand for your password wherever it’s asked: in Passwords, sudo in Terminal and administrator requests, and with a face or a finger, at the lock and login screens too. Whichever you use first counts.").dim(true).wrap(true)));
    let left = ui.collect(|ui| {
        touchid::ui(ui, &mut st.touchid);
        crate::face_unlock::ui(ui, &mut st.keys.face);
    });
    let right = ui.collect(|ui| security_keys::ui(ui, &mut st.keys));
    ui.add_columns(left, right);
}

fn screen_lock(ui: &mut Ui, sensor: Option<Option<bool>>, battery: bool) {
    let supported = ui.s.security.never_lock_by_itself.is_some();
    let automatic = ui.s.security.automatic_locking();
    ui.enabled_if(supported, |ui| {
        ui.bbox("Automatic Locking", |ui| {
            ui.radio("Lock on sleep and follow the settings below", automatic, |s| s.security.never_lock_by_itself = Some(false));
            ui.radio("Never lock by itself", !automatic, |s| s.security.never_lock_by_itself = Some(true));
            let warning = "Anyone who picks up this computer can use it while it’s on.";
            if automatic {
                ui.note(warning);
            } else {
                ui.problem_note(warning);
                ui.note("Olo keeps the settings below but pauses automatic locks.");
            }
            if !supported {
                ui.note("Update Olo to turn off automatic locking.");
            }
        });
    });
    let saver = ui.s.screen_saver.clone();
    let power = ui.s.power.clone();
    ui.columns(
        |ui| {
            ui.bbox_with_reset("Screen Saver", automatic, |ui| {
                let runs = saver.enabled && saver.run_minutes > 0;
                ui.enabled_if(automatic && runs, |ui| {
                    ui.check("Password lock", saver.lock, |s, on| s.screen_saver.lock = on);
                    ui.enabled_if(saver.lock, |ui| crate::screensaver::minutes_slider_from(ui, "lock-minutes", "Lock after", saver.run_minutes.max(1), saver.lock_minutes, |s, v| s.screen_saver.lock_minutes = v));
                });
                if automatic && runs {
                    ui.note(olo_kit::tr!(
                        "The screen saver starts after {} of inactivity. It can only lock the screen while it’s running. Both timers start together.",
                        crate::power::minutes_text(saver.run_minutes)
                    ));
                } else if automatic {
                    ui.note("Turn on the screen saver to use its password lock.");
                }
                ui.button("Screen Saver…", |_, _| crate::prefs().open("screensaver"));
            });
            ui.note("Choose Lock Screen in Deskbar to lock the screen now.");
        },
        |ui| {
            ui.bbox_with_reset("Displays", automatic, |ui| {
                ui.enabled_if(automatic, |ui| {
                    ui.check_wrapped("Lock when the displays turn off", power.lock_on_display_off, |s, on| s.power.lock_on_display_off = on);
                });
                let off = |on_battery| crate::power::minutes_text(power.idle_minutes(on_battery).0);
                if battery {
                    ui.note(olo_kit::tr!("Display timeout on battery: {}. Plugged in: {}.", off(true), off(false)));
                } else {
                    ui.note(olo_kit::tr!("Display timeout: {}.", off(false)));
                }
                ui.button("Power…", |_, _| crate::prefs().handle_args(&["power".into(), "--tab".into(), "Battery & Idle".into()]));
            });
            ui.bbox_with_reset("Presence", automatic, |ui| match sensor {
                None => ui.note("Checking for a presence sensor…"),
                Some(None) => ui.note("Olo found no presence sensor."),
                Some(Some(readable)) => {
                    ui.enabled_if(automatic, crate::power::away_menu);
                    ui.note(if readable { "Change wake and dim settings in Power." } else { "Olo can't read the sensor yet: Olo Doctor installs what it needs." });
                }
            });
        },
    );
}

fn password_manager(ui: &mut Ui, st: &mut State) {
    let p = ui.s.security.passwords.clone();
    let supported = !p.manager_omitted.0 && !p.unlock_with_screen_omitted.0;
    let olo = p.manager == PasswordManager::Olo;
    if !supported {
        ui.note("Update Olo to choose a password manager and unlock with the screen.");
    }
    ui.columns(
        |ui| {
            ui.enabled_if(supported, |ui| {
                ui.bbox("Default Manager", |ui| {
                    ui.radio("Olo Passwords", olo, |s| s.security.passwords.manager = PasswordManager::Olo);
                    ui.radio("1Password", !olo, |s| s.security.passwords.manager = PasswordManager::OnePassword);
                    ui.check_wrapped("Use this manager for SSH and Git", p.ssh_agent, |s, v| s.security.passwords.ssh_agent = v);
                    if supported {
                        ssh_note(ui, st, p.manager, p.ssh_agent);
                    }
                })
            });
            ui.bbox("Olo Passwords", |ui| {
                ui.note(if olo {
                    "Change how Olo Passwords syncs with 1Password, clears the clipboard and answers the op command."
                } else {
                    "Olo Passwords stays locked when you unlock the screen. It keeps your settings for when you switch back."
                });
                ui.button("Olo Passwords Settings…", |_, _| crate::prefs().open("passwords"));
            });
        },
        |ui| {
            if olo {
                ui.bbox("Locking and Unlocking", |ui| {
                    if supported {
                        ui.add(StringView::new("Locking your screen always locks Olo Passwords.").wrap(true));
                    }
                    idle_lock(ui);
                    ui.enabled_if(supported, |ui| ui.check_wrapped("Unlock with the screen", p.unlock_with_screen, |s, on| s.security.passwords.unlock_with_screen = on));
                    if supported && p.unlock_with_screen {
                        ui.note("Enter your password once to unlock both. If you chose Lock in the File menu, Passwords stays locked.");
                    }
                });
                if supported && p.unlock_with_screen {
                    ui.bbox("Face and Fingerprint", |ui| {
                        ui.add(StringView::new("After you use your password once this session, your face or fingerprint can unlock both if Passwords allows it.").wrap(true));
                    });
                }
            } else {
                ui.bbox("Locking and Unlocking", |ui| {
                    ui.add(StringView::new("1Password decides when to lock. Unlocking your screen won’t unlock 1Password.").wrap(true));
                    ui.note("In 1Password, open Settings, then Security to choose when it locks and how to unlock it.");
                    let status = st.launch.clone();
                    let now = *status.lock().unwrap();
                    ui.enabled_if(now != Launch::Opening, |ui| {
                        ui.button("Open 1Password", move |_, _| {
                            let mut launch = status.lock().unwrap();
                            if *launch == Launch::Opening {
                                return;
                            }
                            *launch = Launch::Opening;
                            drop(launch);
                            olo_kit::proxy().send(crate::Msg::Redraw);
                            let (status, proxy) = (status.clone(), olo_kit::proxy());
                            std::thread::spawn(move || {
                                *status.lock().unwrap() = if open_onepassword() { Launch::Ready } else { Launch::Unavailable };
                                proxy.send(crate::Msg::Redraw);
                            });
                        })
                    });
                    if now == Launch::Unavailable {
                        ui.problem_note("Olo couldn’t open 1Password. Check that it’s installed.");
                    }
                });
                ui.bbox("Approve Without Asking", |ui| {
                    ui.add(
                        StringView::new(
                            "During approval, Olo can say yes when 1Password asks to unlock for you. You’ll see a notice each time. Other requests still ask. Locking your screen ends approval.",
                        )
                        .wrap(true),
                    );
                });
            }
        },
    );
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Launch {
    #[default]
    Ready,
    Opening,
    Unavailable,
}

fn open_onepassword() -> bool {
    if cfg!(test) {
        return false;
    }
    olo_xdg::desktop_entry::find("1password").or_else(|| olo_xdg::desktop_entry::find("com.onepassword.OnePassword")).is_some_and(|app| app.launch().is_ok())
}

fn idle_lock(ui: &mut Ui) {
    let label = "Lock after idle for:";
    minutes_menu(ui, "pw-lock", label, divider_for(&[label]), &[1, 5, 10, 30, 60, 0], ui.s.security.passwords.lock_minutes, |s, m| s.security.passwords.lock_minutes = m);
}

fn clipboard(ui: &mut Ui, p: &olo_protocol::PasswordsSecurity) {
    ui.bbox("Passwords: Clipboard", |ui| {
        const CHOICES: [u32; 5] = [30, 60, 90, 180, 300];
        let mut names: Vec<SharedString> = CHOICES.iter().map(|&s| seconds_text(s).into()).collect();
        let i = match CHOICES.iter().position(|&c| c == p.clear_seconds) {
            Some(i) => i,
            None => {
                names.push(seconds_text(p.clear_seconds).into());
                names.len() - 1
            }
        };
        ui.menu(
            "pw-clear",
            names,
            i,
            |f| f.label("Clear copied secrets after:").divider(divider_for(&["Clear copied secrets after:"])),
            |s, i| {
                if let Some(&c) = CHOICES.get(i) {
                    s.security.passwords.clear_seconds = c;
                }
            },
        );
    });
}

#[derive(Clone)]
struct Agent {
    current: Option<PasswordManager>,
    override_path: Option<String>,
    write_error: Option<String>,
}

impl Agent {
    #[cfg(not(test))]
    fn read() -> Self {
        let current = std::env::var_os("SSH_AUTH_SOCK").map(std::path::PathBuf::from).and_then(|path| {
            if path == olo_xdg::ssh_agent_socket() {
                Some(PasswordManager::Olo)
            } else if Some(path) == olo_xdg::onepassword_agent_socket() {
                Some(PasswordManager::OnePassword)
            } else {
                None
            }
        });
        let override_path = std::fs::read_to_string(olo_keychain::ssh_config::path()).ok().and_then(|t| olo_keychain::ssh_config::other_agent(&t));
        Self { current, override_path, write_error: None }
    }

    #[cfg(test)]
    fn read() -> Self {
        Self { current: Some(PasswordManager::Olo), override_path: Some("~/.1password/agent.sock".into()), write_error: None }
    }
}

fn use_passwords_for_ssh(path: &std::path::Path) -> std::io::Result<()> {
    use std::io::Write as _;

    let text = std::fs::read_to_string(path)?;
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(olo_keychain::ssh_config::use_session_agent(&text).as_bytes())?;
    file.persist(path)?;
    Ok(())
}

fn ssh_note(ui: &mut Ui, st: &State, manager: PasswordManager, checked: bool) {
    let Some(agent) = st.agent.lock().unwrap().clone() else { return };
    if !checked {
        ui.note("At your next sign-in, Olo will leave your SSH agent alone.");
    } else if let Some(other) = agent.override_path.filter(|path| {
        manager != PasswordManager::OnePassword || (path != "~/.1password/agent.sock" && Some(std::path::PathBuf::from(path)) != olo_xdg::onepassword_agent_socket())
    }) {
        ui.note(olo_kit::tr!("Your SSH configuration names another agent, {}. Check IdentityAgent in ~/.ssh/config.", other));
        if manager == PasswordManager::Olo && agent.current == Some(manager) {
            let state = st.agent.clone();
            ui.button("Use Passwords for ssh", move |_, _| {
                let (state, proxy) = (state.clone(), olo_kit::proxy());
                std::thread::spawn(move || {
                    if !cfg!(test) {
                        match use_passwords_for_ssh(&olo_keychain::ssh_config::path()) {
                            Ok(()) => {
                                let agent = Agent::read();
                                *state.lock().unwrap() = Some(agent);
                            }
                            Err(error) => {
                                if let Some(agent) = state.lock().unwrap().as_mut() {
                                    agent.write_error = Some(error.to_string());
                                }
                            }
                        }
                        proxy.send(crate::Msg::Redraw);
                    }
                });
            });
            if let Some(error) = agent.write_error {
                ui.problem_note(olo_kit::tr!("Couldn’t save “{}”: {}", "~/.ssh/config", error));
            }
        }
    } else if agent.current != Some(manager) {
        ui.note("Sign in again to use this manager for SSH. If your login provides an agent, Olo keeps it.");
    } else if manager == PasswordManager::Olo {
        ui.note("SSH uses Olo Passwords in this session.");
    } else {
        ui.note("SSH uses 1Password in this session.");
    }
}

/// What olo-secrets says it's doing (`$XDG_RUNTIME_DIR/olo-secrets.json`).
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
struct SecretsStatus {
    /// Its file is there: olo-secrets runs.
    #[serde(skip)]
    running: bool,
    serving: bool,
    collections: Vec<SecretsCollection>,
    programs: Vec<String>,
    skipped: Vec<String>,
    error: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
struct SecretsCollection {
    items: usize,
}

/// olo-secrets' state, followed from its file (one watch for the app).
fn secrets_status(proxy: olo_kit::Proxy) -> SecretsStatus {
    static SHARED: OnceLock<Arc<Mutex<SecretsStatus>>> = OnceLock::new();
    let shared = SHARED.get_or_init(|| {
        let shared: Arc<Mutex<SecretsStatus>> = Arc::default();
        // Tests (the layout lint): Olo keeping a long list's worth.
        if cfg!(test) {
            *shared.lock().unwrap() = SecretsStatus {
                running: true,
                serving: true,
                collections: vec![SecretsCollection { items: 137 }],
                programs: ["chrome", "Slack", "org.gnome.NetworkManager", "olo", "evolution-data-server", "discord"].map(String::from).to_vec(),
                skipped: vec!["Work Keyring".into()],
                error: None,
            };
            return shared;
        }
        let path = olo_xdg::runtime_dir().join("olo-secrets.json");
        let read = {
            let (shared, path) = (shared.clone(), path.clone());
            move |_: &[std::path::PathBuf]| {
                let now: SecretsStatus = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).map(|s| SecretsStatus { running: true, ..s }).unwrap_or_default();
                let mut s = shared.lock().unwrap();
                if *s != now {
                    *s = now;
                    drop(s);
                    proxy.send(crate::Msg::Redraw);
                }
            }
        };
        read(&[]);
        if let Some(w) = olo_kit::watch::watch([path], read) {
            // The app's, for as long as it runs.
            std::mem::forget(w);
        }
        shared
    });
    shared.lock().unwrap().clone()
}

/// How Olo's keyring is going: what it keeps, or that it's locked, with
/// Unlock (olo-secrets asks for the login password).
fn secrets_note(ui: &mut Ui) {
    let st = secrets_status(olo_kit::proxy());
    if !st.running {
        ui.note("Olo’s keyring isn’t running here; it starts with your session.");
        return;
    }
    if let Some(e) = &st.error {
        ui.note(olo_kit::tr!("Programs’ secrets are locked: {}.", e));
        // (Asked on a thread: it waits for the person's password.)
        ui.button("Unlock…", |_, _| {
            std::thread::spawn(|| {
                if let Err(e) = olo_system::secrets::unlock() {
                    tracing::warn!("couldn't ask for the keyring to be unlocked: {e}");
                }
            });
        });
        return;
    }
    if !st.serving {
        ui.note("Opening programs’ secrets…");
        return;
    }
    let n: usize = st.collections.iter().map(|c| c.items).sum();
    let secrets = olo_kit::words::count(n as u64, "1 secret", "{n} secrets");
    let programs = match st.programs.len() {
        0 => String::new(),
        k if k <= 3 => format!(", {}", olo_kit::tr!("of {}", st.programs.join(", "))),
        k => format!(", {}", olo_kit::tr!("of {} and {} more", st.programs[..3].join(", "), k - 3)),
    };
    ui.note(olo_kit::tr!("Olo keeps {}{}: their sign-ins, keys and Wi-Fi passwords, opened by your login password.", secrets, programs));
    if !st.skipped.is_empty() {
        ui.note(olo_kit::tr!("Not brought over from GNOME Keyring (another password): {}.", st.skipped.join(", ")));
    }
}

fn seconds_text(s: u32) -> String {
    // (In the language chosen, its forms for the number.)
    if s % 60 == 0 { olo_kit::words::count(u64::from(s / 60), "1 minute", "{n} minutes") } else { olo_kit::words::count(u64::from(s), "1 second", "{n} seconds") }
}

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

#[test]
fn a_leftover_file_does_not_block_the_switch_to_passwords_for_ssh() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = test_dir::new("ssh-");
    let path = dir.path().join("config");
    std::fs::write(&path, "Host *\n  IdentityAgent ~/.1password/agent.sock\n  User ana\n").unwrap();
    std::fs::write(dir.path().join("config.olo-new"), "unfinished").unwrap();
    use_passwords_for_ssh(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("  IdentityAgent SSH_AUTH_SOCK\n  User ana\n"), "{text}");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}
