//! olo-session: starts an Olo session and keeps it running.
//!
//! ```text
//! olo-session [--tty-udev | --winit | --headless WxH] [--no-shell | --greeter]
//! olo-session reload     restart app_server in place (picks up upgrades)
//! olo-session upgrade    install newer programs from the build tree, then reload
//! olo-session quit       end the session
//! olo-session services [--json]
//!                        its services, how each stands (Preferences ▸ Services)
//! olo-session restart|stop|start PROGRAM
//! ```
//!
//! The session owns the Wayland and IPC listening sockets and hands them to
//! app_server, so they outlive it. `reload` stops app_server (it saves the
//! window layout), starts the new binary on the same sockets, and every
//! client keeps its windows through olo-wlproxy — or, if its own binary
//! was upgraded, re-executes the new version with its saved state (see
//! `olo_kit::on_upgrade`). Nobody has to log out. If olo-session itself
//! was upgraded it re-executes first, keeping its children and sockets.
//!
//! An installed session also watches the tree it was built in and offers
//! newer builds through Deskbar (upgrade.rs).
//!
//! It also restarts app_server and the shell (Deskbar, the Tracker desktop,
//! and in a real session the polkit agent)
//! if they crash, ends and restarts an app_server that stops answering
//! (watchdog.rs), and exports the session environment to systemd/D-Bus.
//! A real session has keyd (if it runs) leave the modifier keys to
//! app_server (keyd.rs), and gives coding agents Olo's skills
//! (skills.rs).

mod autostart;
mod graphical;
mod keyd;
mod os_updates;
mod own_bus;
mod passwords;
mod services;
mod skills;
mod upgrade;
mod watchdog;

use std::{
    collections::VecDeque,
    ffi::OsString,
    os::{
        fd::{AsFd, AsRawFd, FromRawFd, RawFd},
        unix::{net::UnixListener, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};

const USAGE: &str = "usage: olo-session [--tty-udev | --winit | --headless WxH] [--no-shell | --greeter]
       olo-session reload     restart app_server in place (picks up upgrades)
       olo-session upgrade [build|release|release:TAG|check]
                              install newer programs (from the build tree, or Olo's
                              newest release, or the release tagged TAG), then
                              reload. `check` checks the selected source.
       olo-session upgrade source    show installed and selected sources as JSON
       olo-session upgrade use official|OWNER/NAME|/absolute/build/folder
                              check and select a source without installing
       olo-session quit       end the session
       olo-session services [--json]
                              the session's services and how each stands
       olo-session restart|stop|start PROGRAM
                              one of them restarted, stopped (until started
                              again, or the next login) or started (`olo-pool`)";

const SHELL: &[&[&str]] = &[&["olo-deskbar"], &["olo-tracker", "--desktop"]];
/// Services only the real (logged-in) session runs: the polkit agent
/// answers for the login session and the notification centre and the
/// portal backend (screen sharing) serve the session bus, which a nested
/// or headless one must never take over; Token Pool's gateway listens on
/// the computer's one loopback port; the supervisor (Preferences ▸
/// Performance) looks after the person's own processes; Olo Doctor tells
/// of problems at login and of the Wi-Fi healer's resets; the AirPods
/// service talks to the computer's own Bluetooth; the phone service
/// speaks to the person's phone over it, and gives their one-time codes
/// to the browsers; olo-secrets answers
/// for the login keyring (nothing of GNOME's); Terminal's tab
/// title service for coding agents listens on another loopback port;
/// DiskBackup backs up this computer's disk (only the logged-in session's);
/// Calendar's service reminds of the person's events, To-Do's of their
/// to-dos.
const REAL_SHELL: &[&[&str]] = &[
    &["olo-polkit-agent"],
    &["olo-notifications"],
    &["olo-portal", "--service"],
    &["olo-pool", "--service"],
    &["olo-supervisor"],
    &["olo-doctor", "--watch"],
    &["olo-airpods", "--service"],
    // The phone service (Olo speaks to the phone itself, over
    // Bluetooth): asleep until BlueZ or the phone says something.
    &["olo-phoned"],
    &["olo-voice", "--service"],
    // DiskBackup's service: asleep until a backup is due (nothing at all
    // until it's set up).
    &["olo-diskbackup", "--service"],
    // Calendar's reminders: asleep until one is due or its servers are
    // to be asked again (with no account, until one is added).
    &["olo-calendar", "--service"],
    // To-Do's reminders: asleep until one is due or a to-do changes.
    &["olo-todo", "--service"],
    // Mail kept in step with its servers while the window's shut, new
    // mail told of: asleep on its accounts' IDLE until something comes
    // (with no account, until one is added).
    &["olo-mail", "--service"],
    // Passwords waits for a launch when the SSH agent is off.
    &["olo-passwords", "--agent"],
    &["olo-secrets"],
    // The coding agents' tab title tool, over loopback HTTP (they
    // reconnect to it by themselves; Terminal's agent_title.rs).
    &["olo-terminal", "--mcp-service"],
];
/// Whether this version starts `program` (a name or a path) as one of a
/// session's shell services: `SHELL`, `REAL_SHELL`, an agent screen's
/// bus and its services, the login screen's greeter.
fn runs(program: &str) -> bool {
    let name = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let program = name(program);
    SHELL.iter().chain(REAL_SHELL).any(|a| a[0] == program) || own_bus::services("").iter().any(|a| name(&a[0]) == program) || ["olo-bus", "olo-greeter"].contains(&program.as_str())
}

/// Give up restarting something that crashes this often.
const CRASH_LIMIT: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(60);
/// After app_server restarts for an upgrade, how long its apps have to
/// come back as their new versions before those still on an old one are
/// asked to re-execute.
const NUDGE_AFTER_RELOAD: Duration = Duration::from_secs(6);

/// How long a screen waits, once the installed programs it runs have been
/// replaced, for the install to finish before following it.
const FOLLOW_SETTLE: Duration = Duration::from_secs(4);

/// app_server crashing this often in a minute starts again in Olo Rescue
/// (safe display, keyboard and pointer settings: a setting may be what
/// it can't start with), where the person can see, and fix it.
const RESCUE_AFTER: usize = 2;

fn log(msg: impl AsRef<str>) {
    eprintln!("olo-session: {}", msg.as_ref());
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// `name` in the runtime directory, or what a session that started on the
/// old build (Tabula) called it there.
fn run_file(name: String) -> PathBuf {
    olo_xdg::legacy::runtime_file(&runtime_dir(), &name)
}

/// Whether Olo's login handed this session the capability its
/// compositor draws at the GPU's high priority with (`olo_system::caps`:
/// only where the computer's owner chose so).
static FOR_THE_COMPOSITOR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn run() {
    // Claim the private reader before a thread or child can start.
    let links = std::env::var_os("OLO_UPGRADE_FD")
        .map(|number| {
            // SAFETY: the old session left its one reader to this process.
            unsafe {
                std::env::remove_var("OLO_UPGRADE_FD");
                olo_protocol::passwords_link::Link::resume(number).ok_or(())
            }
        })
        .transpose();
    // What the login handed on is for the person's compositor alone:
    // noted, and from here nothing this starts has it but that
    // (`spawn`), and this program itself when it starts again
    // (`exec_self`).
    let cap = olo_system::caps::held(olo_system::caps::SYS_NICE).then_some(olo_system::caps::SYS_NICE);
    if let Err(e) = olo_system::caps::rest(cap) {
        eprintln!("olo-session: cannot verify startup credentials: {e}");
        std::process::exit(1);
    }
    FOR_THE_COMPOSITOR.store(cap.is_some(), std::sync::atomic::Ordering::Relaxed);
    // A session or install from before the rename (Tabula) carries on.
    olo_xdg::legacy::adopt();
    exe();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("reload") => signal_session(libc::SIGHUP),
        Some("upgrade") => {
            let display = olo_xdg::display_name();
            match upgrade::submit(&display, &args[1..]) {
                Ok(false) => return,
                Ok(true) => {}
                Err(e) => {
                    eprintln!("olo-session: {e}");
                    std::process::exit(1);
                }
            }
            signal_session(libc::SIGUSR2)
        }
        Some("quit") => signal_session(libc::SIGTERM),
        // Its services (Preferences ▸ Services, for people and agents
        // alike): the list, and one restarted, stopped or started.
        Some("services" | "restart" | "stop" | "start") => std::process::exit(services::command(&args)),
        Some("-h" | "--help") => println!("{USAGE}"),
        _ => {
            // The priority lookup can start D-Bus threads. They must
            // inherit the mask or a services request can deliver SIGIO
            // to one of them and end the session during a reload.
            block_signals();
            take_tmpdir();
            // The session runs the shell: above apps and background work
            // (olo_protocol::performance::tier; -5, the shell's).
            let _ = olo_system::priority::raise_self(-5);
            Session::start(args, links).run()
        }
    }
}

/// Choose the socket once at sign-in. Older files use Olo Passwords
/// unless the user turned off its SSH agent.
fn selected_ssh_agent() -> Option<PathBuf> {
    let path = std::env::var_os("OLO_APP_SERVER_SETTINGS").map(PathBuf::from).unwrap_or_else(|| {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
        config.join("olo/app_server.json")
    });
    let settings = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let passwords = settings.as_ref().and_then(|s| s.pointer("/security/passwords"));
    if passwords.and_then(|p| p.get("ssh_agent")?.as_bool()) == Some(false) {
        return None;
    }
    match passwords.and_then(|p| p.get("manager")?.as_str()) {
        Some("1password") => olo_xdg::onepassword_agent_socket(),
        _ => Some(olo_xdg::ssh_agent_socket()),
    }
}

/// Where programs keep temporary files, from Olo Doctor's file for it
/// (`olo_system::env::TMPDIR_FILE`, systemd's `environment.d` format: what
/// the user manager reads too), for everything the session starts (apps
/// from Deskbar, Terminal's shells), unless the login already set them.
/// Read before any thread is started: the environment can be set safely
/// only then.
fn take_tmpdir() {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    let Ok(text) = std::fs::read_to_string(config.join(olo_system::env::TMPDIR_FILE)) else { return };
    for (key, value) in tmpdir_vars(&text) {
        if std::env::var_os(&key).is_none() && std::path::Path::new(&value).is_dir() {
            // SAFETY: at the start, before any thread (see above).
            unsafe { std::env::set_var(&key, &value) };
        }
    }
}

/// The temporary-file variables an `environment.d` file sets.
fn tmpdir_vars(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| olo_system::env::TMP_VARS.contains(&k.trim()))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches('"').to_owned()))
        .collect()
}

// ---- the control commands ---------------------------------------------------

fn signal_session(sig: i32) {
    let pid = std::env::var("OLO_SESSION_PID")
        .ok()
        .and_then(|p| p.parse::<i32>().ok())
        .or_else(|| std::fs::read_to_string(run_file(format!("olo-session-{}.pid", olo_xdg::display_name()))).ok()?.trim().parse().ok());
    let Some(pid) = pid else {
        eprintln!("olo-session: no running session found (is $OLO_SESSION_PID set?)");
        std::process::exit(1);
    };
    // SAFETY: sending a signal.
    if unsafe { libc::kill(pid, sig) } != 0 {
        eprintln!("olo-session: could not signal session {pid}: {}", std::io::Error::last_os_error());
        std::process::exit(1);
    }
}

// ---- the session ------------------------------------------------------------

/// A supervised child.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Child {
    argv: Vec<String>,
    pid: i32,
    #[serde(skip)]
    crashes: VecDeque<Option<Instant>>,
    /// When it was started last (seconds since the epoch; 0: never).
    #[serde(default)]
    since: u64,
    /// How often it ended and was started again this login, not counting
    /// a restart asked for (Preferences ▸ Services).
    #[serde(default)]
    restarts: u32,
    /// Why it isn't running, when it isn't and isn't to be started again.
    #[serde(default)]
    held: Option<Held>,
    /// It was asked to restart: started again as soon as it ends.
    #[serde(default)]
    restart_asked: bool,
}

/// Why a service is left stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Held {
    /// As the person asked (Preferences ▸ Services, `olo-session stop`).
    Stopped,
    /// It ended saying it isn't wanted (`olo_xdg::SERVICE_NOT_WANTED`).
    NotWanted,
    /// It ended too often (`CRASH_LIMIT`).
    GaveUp,
}

impl Child {
    /// `argv` started as `pid` (0: it couldn't be), now.
    fn started(argv: Vec<String>, pid: i32) -> Child {
        Child { argv, pid, crashes: VecDeque::new(), since: if pid > 0 { now_secs() } else { 0 }, restarts: 0, held: None, restart_asked: false }
    }

    fn passwords_agent(&self) -> bool {
        self.argv == ["olo-passwords", "--agent"]
    }

    fn deskbar(&self) -> bool {
        self.argv.first().is_some_and(|p| Path::new(p).file_name().is_some_and(|n| n == "olo-deskbar"))
    }

    /// The service as others are told of it.
    fn service(&self, window_server: bool, retry_pending: bool) -> olo_protocol::services::Service {
        use olo_protocol::services::State;
        let program = self.argv.first().map(|p| Path::new(p).file_name().map_or_else(|| p.clone(), |n| n.to_string_lossy().into_owned())).unwrap_or_default();
        let state = match (self.pid > 0, self.held) {
            (true, _) => State::Running,
            (false, Some(Held::Stopped)) => State::Stopped,
            (false, Some(Held::NotWanted)) => State::NotWanted,
            (false, _) => State::GaveUp,
        };
        olo_protocol::services::Service { program, args: self.argv.iter().skip(1).cloned().collect(), pid: self.pid, since: self.since, restarts: self.restarts, state, retry_pending, window_server }
    }
}

/// Everything needed to carry on after re-executing ourselves.
#[derive(Debug, Serialize, Deserialize)]
struct Resume {
    display: String,
    wayland_fd: RawFd,
    ipc_fd: RawFd,
    lock_fd: RawFd,
    #[serde(default)]
    services_fd: Option<RawFd>,
    #[serde(default)]
    services_clients: Option<services::Inherited>,
    backend: Vec<String>,
    server: Child,
    shell: Vec<Child>,
    /// Re-executed in the middle of a reload, which the new self finishes.
    #[serde(default)]
    reloading: bool,
    /// Only a session that predates recovery can offer it, even if
    /// nobody collected the control on the first attempt.
    #[serde(default)]
    private_launch: bool,
    #[serde(default)]
    proxy: Option<Proxy>,
    /// Then nudge the programs whose files were replaced (see `bridge`).
    #[serde(default)]
    nudge: bool,
    /// An upgrade's programs still to be checked for being the old
    /// version (`check_stale`): when it was (seconds since the epoch),
    /// and how far the checking got.
    #[serde(default)]
    stale: Option<(u64, u8)>,
    /// The upgraded programs still to be nudged once app_server has
    /// restarted (`nudge_at`): in how many milliseconds. (Lost, a reload
    /// that re-executed us for its own upgrade nudged no one: each became
    /// its new version only when `check_stale` asked again, 20 s on.)
    #[serde(default)]
    nudge_in_ms: Option<u64>,
    /// The login screen's session (`--greeter`).
    #[serde(default)]
    greeter: bool,
}

/// olo-wlproxy and app_server's two other sockets: one for Olo's own
/// apps (which reconnect by themselves), one the proxy connects to for
/// everything else (which it keeps alive across app_server restarts).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Proxy {
    direct_fd: RawFd,
    proxied_fd: RawFd,
    child: Child,
    /// What it was started from (None: by a session from before this was
    /// noted, so another version).
    #[serde(default)]
    binary: Option<(u64, i64, i64)>,
    /// Older proxies still serving the programs they had (`renew_proxy`).
    #[serde(default)]
    retired: Vec<i32>,
}

/// Whether a conditional restart may start this service again: not one
/// Stopped as the person asked (even while its process is still being
/// reaped); NotWanted (Mail quit), GaveUp and Running may.
fn restart_if_wanted_allowed(c: &Child) -> bool {
    c.held != Some(Held::Stopped)
}

#[derive(Debug, PartialEq, Eq)]
enum ServerExit {
    LogOut,
    Restart,
    GiveUp,
}

struct Session {
    links: passwords::Links,
    display: String,
    wayland: UnixListener,
    ipc: UnixListener,
    ipc_path: PathBuf,
    /// Held for the session's lifetime: the wayland-N name is ours.
    lock: std::fs::File,
    backend: Vec<String>,
    server: Child,
    /// The next app_server starts in Olo Rescue (`RESCUE_AFTER`).
    rescue_next: bool,
    shell: Vec<Child>,
    /// A failed exec leaves no child to wake us with SIGCHLD.
    deskbar_retry: Option<Instant>,
    /// Programs an upgrade may have left on the old version: looked at
    /// 20 s after (asked again) and 90 s after (stopped).
    stale_check: Option<(Instant, u8)>,
    /// Programs of ours left from sessions that have gone, asked to end
    /// at the first look after an upgrade and killed at the second if they
    /// hadn't (`sweep_leftovers`): pid and start time.
    leftovers: Vec<(i32, u64)>,
    /// When to ask the programs still on an old version to re-execute,
    /// after app_server restarted for an upgrade (`NUDGE_AFTER_RELOAD`).
    nudge_at: Option<Instant>,
    /// Our own binary when we started, to notice upgrades.
    binary: Option<(u64, SystemTime)>,
    /// A screen's: since when the install directory has had newer
    /// programs than it runs (`follow_install`).
    replaced_since: Option<Instant>,
    stopping: bool,
    /// On the machine's own screens (not nested or headless).
    real: bool,
    upgrades: Option<upgrade::Watcher>,
    /// OS Updates' look in the background (the person's own session).
    os_checks: os_updates::Checks,
    /// When keyd was last asked to leave our keys alone.
    keyd_at: Instant,
    /// Our socket and lock files as made (device, inode): removed at the
    /// end only while still ours, and made again if they vanish.
    files: Vec<(PathBuf, Option<(u64, u64)>)>,
    watchdog: watchdog::Watchdog,
    /// When to check that Deskbar is on the app_server started last
    /// (`check_shell`).
    shell_check_at: Option<Instant>,
    /// The direct and proxied listeners and the proxy, once started.
    proxy: Option<(UnixListener, UnixListener, Child)>,
    /// The program the proxy was started from: when it's another, the
    /// proxy is renewed (`renew_proxy`).
    proxy_binary: Option<(u64, i64, i64)>,
    /// Proxies that gave the socket to a newer one and serve the programs
    /// they had until those close (those this version started then exit).
    retired: Vec<i32>,
    /// The proxy kept crashing: app_server takes the socket itself.
    no_proxy: bool,
    /// The session is starting: its first app_server shows Olo's
    /// start-up screen (`OLO_STARTING`; app_server's `veil.rs`).
    starting: bool,
    /// The login screen's session (`--greeter`).
    greeter: bool,
    /// Where it is asked about its services (`services::Control`).
    control: Option<services::Control>,
}

const RESUME_ENV: &str = "OLO_SESSION_RESUME";

impl Session {
    fn start(args: Vec<String>, links: passwords::Reader) -> Session {
        if let Some(state) = std::env::var_os(RESUME_ENV) {
            // SAFETY: single-threaded.
            unsafe { std::env::remove_var(RESUME_ENV) };
            if let Ok(r) = serde_json::from_str::<Resume>(&state.to_string_lossy()) {
                log(format!("upgraded in place; resuming session on {}", r.display));
                return Session::resume(r, links);
            }
        }
        let no_shell = args.iter().any(|a| a == "--no-shell");
        // The login screen's (olo-login's greeter session): the greeter
        // alone, as its own user, none of a person's services.
        let greeter = args.iter().any(|a| a == "--greeter");
        // An agent screen's: a session bus of its own (`own_bus`).
        let own_bus = args.iter().position(|a| a == "--own-bus").and_then(|i| args.get(i + 1)).cloned();
        let mut args = args;
        if let Some(i) = args.iter().position(|a| a == "--own-bus") {
            args.drain(i..(i + 2).min(args.len()));
        }
        let mut backend: Vec<String> = args.into_iter().filter(|a| a != "--no-shell" && a != "--greeter").collect();
        if backend.is_empty() {
            backend.push("--tty-udev".into());
        }
        let real_start = backend.iter().any(|b| b == "--tty-udev");
        let (display, wayland, lock) = bind_wayland().unwrap_or_else(|e| {
            log(format!("could not create a Wayland socket: {e}"));
            std::process::exit(1);
        });
        let ipc_path = runtime_dir().join(format!("olo-{display}.sock"));
        let _ = std::fs::remove_file(&ipc_path);
        // Window places carry over a reload, never into a new session.
        clear_layout(&layout_path(&display));
        let ipc = UnixListener::bind(&ipc_path).unwrap_or_else(|e| {
            log(format!("could not create the IPC socket: {e}"));
            std::process::exit(1);
        });
        set_session_env(&display, &ipc_path);
        // Before anything that might use it.
        let bus = own_bus.as_deref().and_then(|address| own_bus::start(address, &exe().with_file_name("olo-bus")));
        let _ = std::fs::write(runtime_dir().join(format!("olo-session-{display}.pid")), std::process::id().to_string());
        // Machine-readable, for tools/dev/tsession.
        println!("session: WAYLAND_DISPLAY={display} OLO_SOCKET={}", ipc_path.display());
        log(format!("session on {display}, pid {}", std::process::id()));

        let mut s = Session {
            links: passwords::Links::default(),
            watchdog: watchdog::Watchdog::start(ipc_path.clone()),
            shell_check_at: None,
            display,
            wayland,
            ipc,
            ipc_path,
            lock,
            backend,
            server: Child::started(Vec::new(), 0),
            rescue_next: false,
            shell: Vec::new(),
            deskbar_retry: None,
            stale_check: None,
            leftovers: Vec::new(),
            nudge_at: None,
            binary: own_binary(),
            replaced_since: None,
            stopping: false,
            real: false,
            upgrades: None,
            keyd_at: Instant::now(),
            os_checks: os_updates::Checks::new(),
            files: Vec::new(),
            proxy: None,
            proxy_binary: None,
            retired: Vec::new(),
            no_proxy: std::env::var_os("OLO_NO_WAYLAND_PROXY").is_some(),
            // (A real session's start; a test's when asked.)
            starting: (real_start && !greeter) || std::env::var_os("OLO_STARTUP_VEIL").is_some(),
            greeter,
            control: None,
        };
        s.own_files();
        s.control = services::Control::bind(&olo_protocol::services::socket_path(&runtime_dir(), &s.display));
        // Olo's dconf named for the bus before app_server can write the
        // toolkits' look (it did, and the bus started GNOME's, which
        // started gvfs: a fresh Fedora 45, 2026-11-07).
        if real_start && !greeter {
            graphical::name_dconf();
            // Olo's keyring, likewise, before the services that look up
            // their keys as they start (graphical.rs's name_keyring).
            graphical::name_keyring();
        }
        // Only a real session owns the user's environment: a headless or
        // nested one (tests, development) must not point the user's portals
        // and services at itself. Said before anything is started, so
        // every child has it: app_server was started first once, and what
        // it started (the palette, and every program opened from the
        // palette) was told for the whole session that it wasn't at the
        // computer, and wouldn't ask for the administrator.
        let real = s.backend.iter().any(|b| b == "--tty-udev") && !greeter;
        // SAFETY: single-threaded start-up.
        unsafe {
            if real {
                std::env::set_var("OLO_REAL_SESSION", "1");
            } else {
                // Not inherited from a real session we were started in.
                std::env::remove_var("OLO_REAL_SESSION");
            }
        }
        s.real = real;
        s.say_real();
        s.start_server();
        if real {
            // (Nothing of GNOME Keyring's is finished starting here, if
            // another login screen's PAM started it: olo-secrets answers,
            // asks it to quit and reads its files natively.)
            export_environment();
            keyd::pass_through();
            skills::start();
        }
        if !greeter {
            s.upgrades = exe().parent().and_then(|d| upgrade::Watcher::new(d, &s.display, s.real));
        }
        // The screen's bus, looked after with the shell (started again if
        // it ends, ended with the session).
        if let Some((argv, pid)) = bus.as_ref().map(|b| (b.argv.clone(), b.pid)) {
            s.shell.push(Child::started(argv, pid));
        }
        if greeter {
            let argv = vec!["olo-greeter".to_string()];
            let pid = spawn(&argv, &[]).unwrap_or(0);
            s.shell.push(Child::started(argv, pid));
        } else if !no_shell {
            let extra: &[&[&str]] = if real { REAL_SHELL } else { &[] };
            let mut argvs: Vec<Vec<String>> = SHELL.iter().chain(extra).map(|argv| argv.iter().map(|a| a.to_string()).collect()).collect();
            // On a bus of its own, the services the person's session has
            // on theirs, for the screen's programs: notifications shown on
            // the screen, and the portal (open and save panels there).
            if let Some(b) = &bus {
                argvs.extend(own_bus::services(&b.address));
            }
            for argv in argvs {
                let pid = spawn_child(&argv, &[], false, real.then_some(&mut s.links)).unwrap_or(0);
                s.shell.push(Child::started(argv, pid));
                if pid == 0 {
                    s.launch_failed(s.shell.len() - 1, Instant::now());
                }
            }
        }
        s
    }

    /// Stop the shell's children this version doesn't start (`SHELL`,
    /// `REAL_SHELL`, an agent screen's bus and its services, the login
    /// screen's greeter), by program: a session resumed after an upgrade
    /// kept what the version before started and started it again each
    /// time it ended. (Agent screens from before their portals were
    /// Olo's alone kept GTK's portal backend running, so Olo Doctor's
    /// Quit Them never held: Ben, 2026-11-07.)
    fn retire_dropped(&mut self) {
        let (keep, dropped): (Vec<Child>, Vec<Child>) = std::mem::take(&mut self.shell).into_iter().partition(|c| c.argv.first().is_none_or(|p| runs(p)));
        self.shell = keep;
        for c in dropped {
            log(format!("{} (pid {}) isn't one of this version's services; stopping it", c.argv[0], c.pid));
            if c.pid > 0 {
                // SAFETY: a signal to our own child; nothing else.
                unsafe { libc::kill(c.pid, libc::SIGTERM) };
            }
        }
    }

    fn resume(mut r: Resume, links: passwords::Reader) -> Session {
        // Children a Tabula session started go by their new names.
        for c in std::iter::once(&mut r.server).chain(r.shell.iter_mut()).chain(r.proxy.iter_mut().map(|p| &mut p.child)) {
            if let Some(name) = c.argv.first_mut() {
                *name = olo_xdg::legacy::new_program(name);
            }
        }
        // SAFETY: these fds were ours before exec (CLOEXEC cleared for it).
        let (wayland, ipc, lock) = unsafe { (UnixListener::from_raw_fd(r.wayland_fd), UnixListener::from_raw_fd(r.ipc_fd), std::fs::File::from_raw_fd(r.lock_fd)) };
        for fd in [r.wayland_fd, r.ipc_fd, r.lock_fd] {
            set_cloexec(fd, true);
        }
        let path = olo_protocol::services::socket_path(&runtime_dir(), &r.display);
        let control = match r.services_fd {
            Some(fd) => {
                set_cloexec(fd, true);
                // SAFETY: our own listener, handed over with the display sockets.
                let mut control = services::Control::new(path, unsafe { UnixListener::from_raw_fd(fd) });
                if let Some(clients) = r.services_clients {
                    control.restore(clients);
                }
                Some(control)
            }
            None => services::Control::bind(&path),
        };
        let (proxy_binary, retired) = r.proxy.as_ref().map_or((None, Vec::new()), |p| (p.binary, p.retired.clone()));
        // SAFETY: as above.
        let proxy = r.proxy.map(|p| unsafe {
            set_cloexec(p.direct_fd, true);
            set_cloexec(p.proxied_fd, true);
            (UnixListener::from_raw_fd(p.direct_fd), UnixListener::from_raw_fd(p.proxied_fd), p.child)
        });
        let ipc_path = run_file(format!("olo-{}.sock", r.display));
        let real = r.backend.iter().any(|b| b == "--tty-udev") && !r.greeter;
        let greeter = r.greeter;
        let mut agents = r.shell.iter().filter(|c| c.argv.first().is_some_and(|name| name == "olo-passwords"));
        let agent = agents.next();
        let legacy = r.reloading && !r.private_launch && agents.next().is_none() && agent.is_some_and(|c| c.argv == ["olo-passwords", "--agent"] && c.held.is_none() && !c.restart_asked);
        let (links, retained) = if real { passwords::Links::resume(links, r.server.pid, agent.map_or(0, |c| c.pid), legacy) } else { (passwords::Links::default(), None) };
        let mut s = Session {
            links,
            watchdog: watchdog::Watchdog::start(ipc_path.clone()),
            shell_check_at: None,
            display: r.display,
            wayland,
            ipc,
            ipc_path,
            lock,
            backend: r.backend,
            server: r.server,
            rescue_next: false,
            shell: r.shell,
            deskbar_retry: None,
            stale_check: r.stale.map(|(at, stage)| (Instant::now() - Duration::from_secs(now_secs().saturating_sub(at)), stage)),
            leftovers: Vec::new(),
            nudge_at: r.nudge_in_ms.map(|ms| Instant::now() + Duration::from_millis(ms)),
            binary: own_binary(),
            replaced_since: None,
            stopping: false,
            real,
            upgrades: None,
            keyd_at: Instant::now(),
            os_checks: os_updates::Checks::new(),
            files: Vec::new(),
            proxy,
            proxy_binary,
            retired,
            no_proxy: std::env::var_os("OLO_NO_WAYLAND_PROXY").is_some(),
            starting: false,
            greeter,
            control,
        };
        s.own_files();
        // (A session from before the mark says so from this upgrade on:
        // programs it started without the variable are at the computer
        // from now.)
        s.say_real();
        if !greeter {
            s.upgrades = exe().parent().and_then(|d| upgrade::Watcher::new(d, &s.display, s.real));
        }
        // Just installed (an upgrade re-executed us into this version):
        // what comes with the programs copied again, by this version,
        // which may know to copy more than the one that installed it did
        // (Ben, 2026-11-15: Backgrounds' choices didn't stay, the pack's
        // JPEG pictures and tiles left out by the version before). Not
        // on a reload long after: nothing is installed unasked.
        // (Only what came from that tree: a release's install brings its
        // own, which an older tree's would undo.)
        if let Some((from, to)) = s.upgrades.as_ref().and_then(|w| w.paths())
            && just_installed()
        {
            std::thread::spawn(move || upgrade::sync_data_after_install(&from, &to, exe()));
        }
        // A new proxy (this upgrade's) takes new programs from now on.
        s.renew_proxy_if_upgraded();
        // A service this version no longer runs, stopped rather than
        // started again whenever it ends.
        s.retire_dropped();
        // A service left stopped after crashing again and again may be
        // fixed by this upgrade: started again.
        s.restart_stopped();
        #[cfg(not(test))]
        if real {
            // This version's skills, for agents run from now on.
            skills::start();
            // What the session says it is may have changed with the
            // upgrade (olo_xdg::upgrade_env): for services started on
            // demand from now on too.
            std::thread::spawn(|| {
                let desktop = [("XDG_CURRENT_DESKTOP", olo_xdg::CURRENT_DESKTOP)];
                if let Err(e) = olo_system::env::update_activation_environment(&desktop) {
                    log(format!("could not export the environment: {e}"));
                }
                // This version's portal setup (graphical.rs: written only
                // where it changed, the portal service restarted only
                // then; an upgrade waits while olo-portal shares), now
                // rather than at the next login.
                graphical::start();
            });
        }
        // A service this version adds starts now, not at the next login (a
        // session with a shell has Deskbar in it; one without stays so).
        let has_shell = s.shell.iter().any(|c| c.argv == ["olo-deskbar"]);
        if real && has_shell {
            for argv in REAL_SHELL {
                let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
                if !s.shell.iter().any(|c| c.argv == argv) {
                    log(format!("starting {} (new in this version)", argv[0]));
                    let pid = spawn_child(&argv, &[], false, real.then_some(&mut s.links)).unwrap_or(0);
                    s.shell.push(Child::started(argv, pid));
                }
            }
        }
        if exe().file_name().is_some_and(|n| n == "tabula-session") {
            s.bridge();
        }
        // The outgoing session may have nudged the apps before this
        // exec, without changing app_server. Reconcile the controls even
        // when that session already used its legacy offer.
        if r.reloading {
            s.reload_retaining(retained);
        } else {
            s.links.resume_server(Instant::now());
            s.passwords_requests();
        }
        if r.nudge
            && let Some(w) = &s.upgrades
        {
            w.nudge(&[std::process::id() as i32, s.server.pid]);
        }
        // Answer the restart that brought us here and finish its batch
        // before taking new requests. Refresh the watches here too.
        s.answer_services();
        // A request could already be waiting, with no new signal to come.
        s.serve_services();
        s
    }

    /// We were a Tabula session, upgraded to this program under its old
    /// name (the only one such a session offers): install the rest of Olo
    /// from the build tree, leave the old names as links to the new
    /// programs (the login screen's entry runs `tabula-session`, and
    /// programs still running re-execute themselves by the names they were
    /// started by), and become `olo-session`, reloading into the new
    /// app_server. Our apps become their new versions as that restarts,
    /// and the rest are nudged once it has: so it is the new app_server,
    /// which knows their old app ids, that puts their windows back. Returns
    /// only if that fails.
    fn bridge(&mut self) {
        log("upgraded from Tabula; installing Olo");
        let Some(w) = &mut self.upgrades else {
            log("nothing to install Olo from (not an installed session)");
            return;
        };
        let done = w.install(Some(upgrade::Choice::Build));
        log(format!("installed {} programs", done.len()));
        if let Some(dir) = exe().parent() {
            upgrade::link_old_names(dir);
        }
        self.exec_self(true, true);
    }

    fn start_server(&mut self) {
        let mut argv = vec!["olo-app-server".to_owned()];
        argv.extend(self.backend.iter().cloned());
        self.start_proxy();
        let mut fds = vec![self.wayland.as_raw_fd(), self.ipc.as_raw_fd()];
        if let Some((direct, proxied, _)) = &self.proxy {
            fds[0] = direct.as_raw_fd();
            fds.push(proxied.as_raw_fd());
        }
        let mut env = vec![("OLO_WAYLAND_FD", fds[0].to_string()), ("OLO_IPC_FD", fds[1].to_string())];
        if self.greeter {
            // (The login screen: app_server reads and starts no command shortcuts.)
            env.push(("OLO_GREETER", "1".into()));
        }
        if std::mem::take(&mut self.rescue_next) {
            // (olo_protocol::rescue::START_ENV.)
            env.push(("OLO_RESCUE", "1".into()));
        }
        if let Some(fd) = fds.get(2) {
            env.push(("OLO_WAYLAND_PROXY_FD", fd.to_string()));
        }
        // The first app_server of a session starting shows Olo's start-up
        // screen; one restarted, the upgrade's veil.
        if std::mem::take(&mut self.starting) {
            env.push(("OLO_STARTING", "1".into()));
        }
        // The listening sockets must survive into app_server.
        for &fd in &fds {
            set_cloexec(fd, false);
        }
        self.server.argv = argv.clone();
        self.server.pid = spawn_child(&argv, &env, self.real && FOR_THE_COMPOSITOR.load(std::sync::atomic::Ordering::Relaxed), self.real.then_some(&mut self.links)).unwrap_or(0);
        self.server.since = now_secs();
        for &fd in &fds {
            set_cloexec(fd, true);
        }
        log(format!("app_server started (pid {})", self.server.pid));
        self.shell_check_at = Some(Instant::now() + watchdog::SHELL_GRACE);
    }

    /// The shell's programs that show something (Deskbar, the desktop's
    /// Tracker: `SHELL`, each a layer surface) on the app_server started
    /// last: one running `SHELL_GRACE` without a surface on it is stuck,
    /// and is ended (and so started again, as any crash). Once for each
    /// app_server; one younger than that is looked at again when it
    /// isn't.
    fn check_shell(&mut self) {
        let Some(at) = self.shell_check_at else { return };
        if Instant::now() < at {
            return;
        }
        let shown: Vec<(i32, &str)> =
            self.shell.iter().filter(|c| c.pid > 0 && SHELL.iter().any(|s| c.argv.iter().map(String::as_str).eq(s.iter().copied()))).map(|c| (c.pid, c.argv[0].as_str())).collect();
        let young = shown.iter().filter_map(|&(pid, _)| watchdog::age(pid)).filter(|a| *a < watchdog::SHELL_GRACE).max();
        if let Some(age) = young {
            self.shell_check_at = Some(Instant::now() + (watchdog::SHELL_GRACE - age));
            return;
        }
        // (Not answering: the watchdog's to see to.)
        let Some(clients) = watchdog::layer_clients(&self.ipc_path) else { return };
        self.shell_check_at = None;
        for (pid, name) in shown {
            if !clients.iter().any(|(p, _)| *p == pid) {
                log(format!("{name} {pid} has no surface {} s after app_server started: it's stuck; ending it (it will be restarted)", watchdog::SHELL_GRACE.as_secs()));
                // SAFETY: signalling our own child.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }

    /// Where Olo's own apps connect, and where the proxy does.
    fn direct_path(&self) -> PathBuf {
        run_file(format!("olo-{}-direct", self.display))
    }

    fn proxied_path(&self) -> PathBuf {
        run_file(format!("olo-{}-proxied", self.display))
    }

    /// Put olo-wlproxy on the session's socket, if it isn't there.
    fn start_proxy(&mut self) {
        if self.no_proxy {
            if let Some((_, _, child)) = self.proxy.take()
                && child.pid > 0
            {
                // SAFETY: signalling our own child.
                unsafe { libc::kill(child.pid, libc::SIGTERM) };
            }
            return;
        }
        if self.proxy.is_none() {
            let bind = |p: &Path| {
                let _ = std::fs::remove_file(p);
                UnixListener::bind(p)
            };
            match (bind(&self.direct_path()), bind(&self.proxied_path())) {
                (Ok(direct), Ok(proxied)) => {
                    self.proxy = Some((direct, proxied, Child::started(vec!["olo-wlproxy".into()], 0)));
                    self.own_files();
                }
                (Err(e), _) | (_, Err(e)) => {
                    log(format!("could not make the proxy's sockets ({e}); programs connect to app_server directly"));
                    self.no_proxy = true;
                    return;
                }
            }
        }
        let upstream = self.proxied_path();
        let fd = self.wayland.as_raw_fd();
        let Some((_, _, child)) = &mut self.proxy else { return };
        if child.pid > 0 {
            return;
        }
        set_cloexec(fd, false);
        child.pid = spawn(&child.argv, &[("OLO_WAYLAND_FD", fd.to_string()), ("OLO_WAYLAND_UPSTREAM", upstream.display().to_string())]).unwrap_or(0);
        set_cloexec(fd, true);
        self.proxy_binary = proxy_binary();
        log(format!("olo-wlproxy started (pid {})", child.pid));
    }

    /// Renew the proxy if its program was upgraded since it started.
    fn renew_proxy_if_upgraded(&mut self) {
        let running = self.proxy.as_ref().is_some_and(|p| p.2.pid > 0);
        if running && proxy_binary().is_some() && proxy_binary() != self.proxy_binary {
            self.renew_proxy("olo-wlproxy was upgraded");
        }
    }

    /// Give new programs a new proxy, without taking any from the old
    /// one: a new listening socket goes in the old one's place (renamed
    /// over it, so a program connecting meanwhile finds one or the other),
    /// the new proxy takes it, and the old one serves the programs it has
    /// until they close (one this version started then exits: SIGWINCH;
    /// an older one never notices, and stays until the session ends).
    fn renew_proxy(&mut self, why: &str) {
        let path = self.wayland_path();
        let fresh = path.with_extension("new");
        let _ = std::fs::remove_file(&fresh);
        let listener = match UnixListener::bind(&fresh).and_then(|l| std::fs::rename(&fresh, &path).map(|()| l)) {
            Ok(l) => l,
            Err(e) => {
                log(format!("{why}, but its new socket couldn't be made ({e}); keeping the old proxy"));
                let _ = std::fs::remove_file(&fresh);
                return;
            }
        };
        self.wayland = listener;
        self.hand_over_proxy(why);
        self.own_files();
    }

    /// Start a new proxy on the session's socket (`self.wayland`, made
    /// again), retiring the running one.
    fn hand_over_proxy(&mut self, why: &str) {
        let Some((_, _, child)) = &mut self.proxy else { return };
        let old = std::mem::replace(&mut child.pid, 0);
        if old > 0 {
            // SAFETY: signalling our own child (ignored by one too old to know it).
            unsafe { libc::kill(old, libc::SIGWINCH) };
            self.retired.push(old);
        }
        log(format!("{why}: a new olo-wlproxy takes new programs; the old one (pid {old}) keeps those it has"));
        self.start_proxy();
    }

    fn run(mut self) -> ! {
        loop {
            let maintenance = Duration::from_secs(2);
            let timeout = self.deskbar_retry.map_or(maintenance, |at| maintenance.min(at.saturating_duration_since(Instant::now())));
            match wait_signal(timeout) {
                Some(libc::SIGHUP | libc::SIGUSR1) => self.reload(),
                Some(libc::SIGUSR2) => {
                    if let Some(choice) = upgrade::chosen(&self.display) {
                        self.upgrade(choice);
                    }
                }
                Some(libc::SIGIO) => self.passwords_requests(),
                Some(libc::SIGTERM | libc::SIGINT) => self.shutdown(0),
                _ => {}
            }
            self.reap();
            if self.take_server_reload(Instant::now()) {
                self.reload();
            }
            self.links.collect(Instant::now);
            if !self.stopping {
                self.watchdog.check(self.server.pid);
                self.check_shell();
                self.follow_install();
                self.check_stale();
                if self.nudge_at.is_some_and(|t| Instant::now() >= t) {
                    self.nudge_at = None;
                    if let Some(w) = &self.upgrades {
                        w.nudge(&[std::process::id() as i32, self.server.pid]);
                    }
                }
            }
            // An upgrade asked for while a build ran, now it has finished.
            if self.upgrades.as_mut().is_some_and(|w| w.check()) {
                self.upgrade(upgrade::Choice::Build);
            }
            // A release's install, done: switched to as a build's is.
            if let Some(done) = self.upgrades.as_mut().and_then(|w| w.release_installed()) {
                self.upgraded(done);
            }
            if self.real
                && !self.greeter
                && !self.stopping
                && let Some(dir) = exe().parent()
            {
                self.os_checks.when_due(dir);
            }
            // `keyd reload` forgets what we asked.
            if self.real && self.keyd_at.elapsed() > Duration::from_secs(60) {
                self.keyd_at = Instant::now();
                keyd::pass_through();
            }
            if !self.stopping {
                self.serve_services();
            }
        }
    }

    /// The services as others are told of them: the window server, then
    /// the shell's, in the order they were started.
    fn services(&self) -> Vec<olo_protocol::services::Service> {
        std::iter::once(self.server.service(true, false)).chain(self.shell.iter().map(|c| c.service(false, self.deskbar_retry.is_some() && c.deskbar()))).collect()
    }

    /// What's been asked about the services, answered; and the list, to
    /// those watching it, if it changed.
    fn serve_services(&mut self) {
        if let Some(control) = &mut self.control {
            control.receive();
        }
        self.answer_services();
    }

    fn answer_services(&mut self) {
        use olo_protocol::services::{Ask, Said};
        while let Some(control) = &mut self.control {
            let Some((i, asked)) = control.pending.pop_front() else { break };
            let done = match &asked {
                Err(message) => Err(message.clone()),
                Ok(Ask::List | Ask::Watch) => Ok(()),
                Ok(Ask::Restart { program }) | Ok(Ask::RestartIfWanted { program }) if program == "olo-app-server" => {
                    // Reload may exec. Either we or our replacement
                    // owe the caller the new list, never another restart.
                    control.pending.push_front((i, Ok(Ask::List)));
                    log("restarting app_server, as asked (a reload)");
                    self.reload();
                    continue;
                }
                Ok(Ask::Restart { program }) => self.restart_service(program),
                Ok(Ask::RestartIfWanted { program }) => self.restart_if_wanted(program),
                Ok(Ask::Stop { program }) => self.stop_service(program),
                Ok(Ask::StartPasswordsIfWanted) => self.start_passwords_if_wanted(),
                Ok(Ask::Start { program }) => self.start_service(program),
            };
            let said = match done {
                Ok(()) => Said::Services { services: self.services() },
                Err(message) => Said::Error { message },
            };
            if let Some(control) = &mut self.control {
                control.answer(i, &said, matches!(asked, Ok(Ask::Watch)));
            }
        }
        // Process a queued Stop before a retry, and tell watchers its result.
        if self.deskbar_retry.is_some() {
            self.retry_deskbar(Instant::now());
        }
        let now = self.control.as_ref().is_some_and(services::Control::watched).then(|| self.services());
        if let Some(control) = &mut self.control {
            control.done_with_askers();
            control.changed(now.as_deref());
        }
    }

    /// The shell service run by `program`.
    fn service_index(&self, program: &str) -> Result<usize, String> {
        let name = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.shell.iter().position(|c| c.argv.first().is_some_and(|p| name(p) == program)).ok_or_else(|| format!("the session runs no service {program}"))
    }

    /// Restart one unless the person Stopped it in Preferences ▸ Services
    /// (`Held::Stopped`, even while its process is still being reaped):
    /// checked here under this single owner, atomically with Stop/Start.
    /// A service that ended NotWanted (Mail quit) or is running is
    /// restarted; one Stopped is left alone.
    fn restart_if_wanted(&mut self, program: &str) -> Result<(), String> {
        let i = self.service_index(program)?;
        if !restart_if_wanted_allowed(&self.shell[i]) {
            return Ok(());
        }
        self.restart_service(program)
    }

    /// End it and start it again as soon as it has ended (one not
    /// running is started).
    fn restart_service(&mut self, program: &str) -> Result<(), String> {
        let i = self.service_index(program)?;
        let c = &mut self.shell[i];
        if c.pid <= 0 {
            return self.start_service(program);
        }
        log(format!("restarting {} (pid {}), as asked", c.argv[0], c.pid));
        c.restart_asked = true;
        c.held = None;
        // SAFETY: signalling our own child.
        unsafe { libc::kill(c.pid, libc::SIGTERM) };
        Ok(())
    }

    /// End it, and don't start it again until asked (or the next login).
    fn stop_service(&mut self, program: &str) -> Result<(), String> {
        if program == "olo-app-server" {
            return Err("the window server can't be stopped: it draws everything (Restart reloads it)".into());
        }
        let i = self.service_index(program)?;
        let c = &mut self.shell[i];
        if c.deskbar() {
            self.deskbar_retry = None;
        }
        c.held = Some(Held::Stopped);
        c.restart_asked = false;
        if c.pid > 0 {
            log(format!("stopping {} (pid {}), as asked", c.argv[0], c.pid));
            // SAFETY: signalling our own child.
            unsafe { libc::kill(c.pid, libc::SIGTERM) };
        }
        Ok(())
    }

    fn start_passwords_if_wanted(&mut self) -> Result<(), String> {
        let i = self.service_index("olo-passwords")?;
        let c = &self.shell[i];
        if !self.real || self.stopping || !c.passwords_agent() || c.restart_asked {
            return Err("no Passwords agent for this session".into());
        }
        // An open can be waiting when we resume, before the signal loop
        // has collected the previous launch. Never return its dead PID.
        if c.pid > 1 && c.held.is_none() {
            self.reap_matching(c.pid);
        }
        let c = &self.shell[i];
        match (c.pid, c.held) {
            (0, Some(Held::NotWanted)) => self.start_service("olo-passwords"),
            (2.., None) => {
                // The upgrade launch can be about to decline because
                // the old standalone was still listening when it began.
                if matches!(self.links.upgrade_launch, Some(passwords::UpgradeLaunch::OnOpen(pid)) if pid == c.pid) {
                    self.links.upgrade_launch = Some(passwords::UpgradeLaunch::OnDecline(c.pid));
                }
                Ok(())
            }
            _ => Err("the Passwords agent is unavailable".into()),
        }
    }

    /// Start one that isn't running (stopped, not wanted or given up on),
    /// its count of crashes begun again.
    fn start_service(&mut self, program: &str) -> Result<(), String> {
        let i = self.service_index(program)?;
        let c = &mut self.shell[i];
        if c.pid > 0 {
            c.held = None;
            return Ok(());
        }
        log(format!("starting {}, as asked", c.argv[0]));
        c.crashes.clear();
        c.held = None;
        self.launch(i, false, Instant::now());
        if self.shell[i].pid <= 0 {
            if !self.shell[i].deskbar() {
                self.shell[i].held = Some(Held::GaveUp);
            }
            return Err(format!("{program} couldn't be started"));
        }
        Ok(())
    }

    /// Install what's newer in the build tree and switch to it. Only a new
    /// app_server needs a reload (which closes apps that can't reconnect);
    /// otherwise each upgraded Olo program re-executes in place and
    /// everything else carries on.
    fn upgrade(&mut self, choice: upgrade::Choice) {
        let Some(w) = &mut self.upgrades else {
            log("nothing to upgrade from (not an installed session)");
            return;
        };
        // (Which one, where Deskbar asked the person: a build or a
        // release. A release's install goes on in the background and
        // comes back through `release_installed`.)
        let done = w.install(Some(choice));
        self.upgraded(done);
    }

    /// `done`, the programs an upgrade installed, switched to: app_server
    /// reloaded in place if it's one, the others nudged to re-execute.
    fn upgraded(&mut self, done: Vec<String>) {
        if done.is_empty() {
            return;
        }
        let Some(w) = &self.upgrades else { return };
        let restarts = done.iter().any(|p| p == "olo-app-server");
        if done.iter().any(|p| p == "olo-passwords") {
            // An outstanding repair pins the previous installed binary.
            self.links.retire_offer();
        }
        if restarts {
            // Our apps re-execute as it restarts (the kit does, as it
            // reconnects), into their new versions: what is still on an
            // old one is asked after. Asked at once, an app re-executed
            // twice over (for the nudge, and as the compositor went),
            // saved its windows half gone, and they came back in another
            // order and other tiles (Ben, 2026-11-04: "grouped windows and
            // tiled tabs/windows should remember their order").
            self.nudge_at = Some(Instant::now() + NUDGE_AFTER_RELOAD);
        } else {
            w.nudge(&[std::process::id() as i32, self.server.pid]);
        }
        self.stale_check = Some((Instant::now(), 0));
        // A service left stopped (it kept crashing) may be fixed by this
        // build: started again (Deskbar, 2026-11-04, after a crash on
        // start that the next build fixed, stayed gone).
        self.restart_stopped();
        if restarts {
            self.reload();
        } else if own_binary().is_some() && own_binary() != self.binary {
            self.exec_self(false, false);
        }
        // (A new session does this as it resumes.)
        self.renew_proxy_if_upgraded();
        self.repair_passwords();
    }

    /// A screen (a headless session of the installed programs) installs
    /// nothing: the person's session upgrades, into the same directory,
    /// and the screen follows. Once app_server or we have been replaced
    /// there, or the proxy (and the directory has been quiet a moment, the
    /// install done), it goes as our own upgrade would: app_server reloaded in place (its
    /// apps re-execute as they reconnect), us and the proxy renewed, what's
    /// left on the old version asked after. Before, a screen ran the old
    /// version until it was stopped (Ben, 2026-11-06: an agent screen's
    /// Live view still blacked Passwords out after the upgrade that
    /// stopped that). A real session upgrades itself, and one run from
    /// the build tree (tests, development) never follows a build.
    fn follow_install(&mut self) {
        let Some(w) = self.upgrades.as_ref().filter(|_| !self.real) else { return };
        let server = self.server.pid > 0 && std::fs::read_link(format!("/proc/{}/exe", self.server.pid)).is_ok_and(|exe| w.replaced_here(&exe));
        let me = own_binary().is_some() && own_binary() != self.binary;
        let proxy = self.proxy.as_ref().is_some_and(|p| p.2.pid > 0) && proxy_binary().is_some() && proxy_binary() != self.proxy_binary;
        if !server && !me && !proxy {
            self.replaced_since = None;
            return;
        }
        let since = *self.replaced_since.get_or_insert_with(Instant::now);
        if since.elapsed() < FOLLOW_SETTLE {
            return;
        }
        self.replaced_since = None;
        log("the installed programs were upgraded (by the person's session); following");
        self.stale_check = Some((Instant::now(), 0));
        self.restart_stopped();
        if server {
            self.nudge_at = Some(Instant::now() + NUDGE_AFTER_RELOAD);
            self.reload();
        } else if me {
            if let Some(w) = &self.upgrades {
                w.nudge(&[std::process::id() as i32, self.server.pid]);
            }
            self.exec_self(false, false);
        }
        self.renew_proxy_if_upgraded();
    }

    /// Programs of ours left from sessions that have gone (their display
    /// no longer exists: `upgrade::leftovers`), looked for after each
    /// upgrade: asked to end (SIGTERM) at the first look, killed at the
    /// second if they're still there.
    fn sweep_leftovers(&mut self, stage: u8, skip: &[i32]) {
        if stage == 0 {
            self.leftovers.clear();
            for (pid, started, why) in upgrade::leftovers(&runtime_dir(), skip) {
                log(format!("left from a session that has gone: {why}; asking it to end"));
                // SAFETY: SIGTERM to our own program.
                unsafe { libc::kill(pid, libc::SIGTERM) };
                self.leftovers.push((pid, started));
            }
        } else {
            for (pid, started) in std::mem::take(&mut self.leftovers) {
                if upgrade::start_time(pid) == Some(started) {
                    log(format!("pid {pid}, left from a session that has gone, didn't end; killing it"));
                    // SAFETY: SIGKILL to our own program, the same process.
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                }
            }
        }
    }

    /// What an upgrade left on the old version (Ben, 2026-11-01): 20 s
    /// after the programs were asked to re-execute, those of this session
    /// still running a replaced binary are named and asked again; 90 s
    /// after, what is still old is stopped (a service of ours is
    /// restarted by `reap`, an app starts as the new version when next
    /// opened). Never the proxies (a retired one serves the outside
    /// programs it had until they close), nor olo-portal, which may be
    /// waiting out a screen share (`upgrade_waits_while`).
    fn check_stale(&mut self) {
        let Some((since, stage)) = self.stale_check else { return };
        if self.upgrades.is_none() {
            self.stale_check = None;
            return;
        }
        let elapsed = since.elapsed();
        if (stage == 0 && elapsed < Duration::from_secs(20)) || (stage == 1 && elapsed < Duration::from_secs(90)) {
            return;
        }
        let mut skip: Vec<i32> = vec![std::process::id() as i32, self.server.pid];
        skip.extend(self.proxy.as_ref().map(|p| p.2.pid));
        skip.extend(self.retired.iter().copied());
        // (The person's session sweeps them; a screen following its
        // upgrade would only do it again.)
        if self.real {
            self.sweep_leftovers(stage, &skip);
        }
        // Screens follow an upgrade by themselves; one whose session is
        // from before they did is reloaded (SIGHUP: it re-executes as the
        // new version and restarts its app_server in place).
        if self.real
            && stage == 0
            && let Some(w) = &self.upgrades
        {
            for pid in w.old_screens() {
                log(format!("a screen's session (pid {pid}) is still the old version 20 s after the upgrade; reloading it"));
                // SAFETY: SIGHUP to our own program (a screen's olo-session).
                unsafe { libc::kill(pid, libc::SIGHUP) };
            }
        }
        let Some(w) = &self.upgrades else { return };
        let mut stale = w.stale(&skip, &self.display);
        // An agent screen's own bus stays as it is until the screen
        // restarts: it can't become the new version in place, and a new one
        // cuts off every program on the screen (Chrome and every GTK
        // program quit when their session bus goes). Restarted 90 s after
        // the upgrade of 2026-11-14, it took a screen's Chrome with it, and
        // Olo's portal and notifications there were left on the old bus.
        stale.retain(|(pid, name)| {
            let bus = name == "olo-bus";
            if bus && stage == 0 {
                log(format!("{name} (pid {pid}) stays the old version until the screen restarts: a new bus would cut off every program on it"));
            }
            !bus
        });
        // A program finishing what it has under way before it becomes the
        // new version (olo_kit_base::restore::mark_waiting: Token Pool
        // streaming an answer) is left to it.
        stale.retain(|(pid, name)| {
            let waits = runtime_dir().join("olo-upgrade-waits").join(pid.to_string()).exists();
            if waits && stage == 1 {
                log(format!("{name} (pid {pid}) is still the old version; left to finish what it has under way"));
            }
            !waits
        });
        if stale.is_empty() {
            if stage == 0 {
                log("every program is the new version");
            }
            self.stale_check = None;
            return;
        }
        for (pid, name) in stale {
            if stage == 0 {
                log(format!("{name} (pid {pid}) is still the old version 20 s after the upgrade; asking it again"));
                // SAFETY: SIGURG (ignored unless handled) to our own program.
                unsafe { libc::kill(pid, libc::SIGURG) };
            } else if name == "olo-portal" {
                log(format!("{name} (pid {pid}) is still the old version; left alone (it may be sharing a screen)"));
            } else if name == "olo-pool" {
                // (One from before the waiting marker drains, then becomes
                // the new version by itself: its 10-minute limit is its own.)
                log(format!("{name} (pid {pid}) is still the old version; left alone (it finishes the requests under way first)"));
            } else if let Some(by) = upgrade::started_by_another(pid) {
                log(format!("{name} (pid {pid}) is still the old version; left alone (started by {by}, which wouldn't start it again)"));
            } else if let Some(child) = self.shell.iter_mut().find(|c| c.pid == pid) {
                log(format!("{name} (pid {pid}) is still the old version 90 s after the upgrade; restarting it"));
                if child.deskbar() && child.held.is_none() {
                    child.restart_asked = true;
                }
                // SAFETY: SIGTERM to our own child.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            } else {
                log(format!("{name} (pid {pid}) is still the old version 90 s after the upgrade; stopping it (it starts as the new version when next opened)"));
                // SAFETY: SIGTERM to our own program.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
        }
        self.stale_check = if stage == 0 { Some((since, 1)) } else { None };
    }

    fn wayland_path(&self) -> PathBuf {
        runtime_dir().join(&self.display)
    }

    /// A real session says which display is the person's, for every
    /// program to go by (`olo_xdg::session`).
    fn say_real(&self) {
        if self.real
            && let Err(e) = olo_xdg::session::mark_real(&self.display)
        {
            log(format!("could not say this is the person's session ({}): {e}", olo_xdg::session::real_session_file().display()));
        }
    }

    fn own_files(&mut self) {
        let lock = runtime_dir().join(format!("{}.lock", self.display));
        let mut paths = vec![self.wayland_path(), lock, self.ipc_path.clone()];
        if self.proxy.is_some() {
            paths.extend([self.direct_path(), self.proxied_path()]);
        }
        self.files = paths
            .into_iter()
            .map(|p| {
                let id = identity(&p);
                (p, id)
            })
            .collect();
    }

    /// Make our socket files again if they've gone (something removed
    /// them: the runtime directory emptied, or a careless program), so new
    /// programs can reach us; app_server gets the new sockets when it next
    /// starts.
    fn mend_sockets(&mut self) {
        let wayland = self.wayland_path();
        let lock_path = runtime_dir().join(format!("{}.lock", self.display));
        let mut mended = false;
        if !lock_path.exists()
            && let Ok(lock) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)
        {
            // SAFETY: flock on an fd we own.
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                self.lock = lock;
                mended = true;
            }
        }
        if !wayland.exists() {
            match UnixListener::bind(&wayland) {
                Ok(l) => {
                    self.wayland = l;
                    mended = true;
                    // The proxy listens on the socket that went.
                    self.hand_over_proxy("the Wayland socket was made again");
                }
                Err(e) => log(format!("could not make {} again: {e}", wayland.display())),
            }
        }
        if !self.ipc_path.exists() {
            match UnixListener::bind(&self.ipc_path) {
                Ok(l) => {
                    self.ipc = l;
                    mended = true;
                }
                Err(e) => log(format!("could not make {} again: {e}", self.ipc_path.display())),
            }
        }
        if mended {
            log("our sockets had been removed; made them again");
            self.own_files();
        }
    }

    fn passwords_agent(&self) -> Option<i32> {
        if !self.real || self.stopping {
            return None;
        }
        let mut agents = self.shell.iter().filter(|c| c.argv.first().is_some_and(|name| name == "olo-passwords"));
        let child = agents.next()?;
        (agents.next().is_none() && child.passwords_agent() && child.pid > 1 && child.held.is_none() && !child.restart_asked).then_some(child.pid)
    }

    fn passwords_requests(&mut self) {
        if self.links.requests()
            && let Some(transfer) = self.links.prepare(olo_protocol::passwords_link::Role::Passwords, self.server.pid)
        {
            self.links.finish(transfer);
        }
        self.repair_passwords();
    }

    fn repair_passwords(&mut self) {
        if let Some(child) = self.passwords_agent() {
            self.links.repair(child);
        }
    }

    /// Restart app_server in place (clients reconnect on their own).
    fn reload(&mut self) {
        self.reload_retaining(None);
    }

    fn reload_retaining(&mut self, retained: Option<i32>) {
        self.links.retire_offer();
        log("reloading");
        self.mend_sockets();
        if own_binary().is_some() && own_binary() != self.binary {
            self.exec_self(true, false);
        }
        // The reload signal can arrive with SIGIO. Include any child
        // that has already announced itself on the current pair.
        self.links.requests();
        let old = self.server.pid;
        let mut prepared = (old > 0 && self.real).then(|| self.links.prepare(olo_protocol::passwords_link::Role::Server, old)).flatten();
        // Arm immediately before the disconnect that can make Passwords
        // exec. The old server has five seconds to exit. A later nudge
        // (NUDGE_AFTER_RELOAD) also fits within the offer.
        let mut offer = retained.and_then(passwords::offer);
        if old > 0 {
            let reload = olo_protocol::services::reload::mark(&runtime_dir(), &self.display);
            // SAFETY: signalling our own child.
            unsafe { libc::kill(old, libc::SIGTERM) };
            let status = wait_status(old, Duration::from_secs(5));
            drop(reload);
            if status.is_none() {
                log("app_server did not stop; killing it");
                // SAFETY: as above.
                unsafe { libc::kill(old, libc::SIGKILL) };
                wait_status(old, Duration::from_secs(2));
            }
            if status != Some(0) {
                offer = None;
            }
            if prepared.is_some()
                && (status != Some(0) || !self.links.server_finished())
                && let Some(transfer) = prepared.take()
            {
                self.links.abort(&transfer);
            }
        }
        self.start_server();
        if let Some(transfer) = prepared {
            self.links.finish(transfer);
        } else if let Some(offer) = offer {
            self.links.after_reload(offer);
        }
        self.repair_passwords();
    }

    /// Become the upgraded olo-session, keeping children and sockets
    /// (and then reload, if `reloading`, and nudge upgraded programs, if
    /// `nudge`).
    /// The arguments this session was started with, as `start` reads
    /// them: its backend's (`--headless 1440x900`, `--tty-udev`),
    /// `--greeter`, and an agent screen's `--own-bus ADDRESS` (its bus
    /// child's address).
    fn start_args(&self) -> Vec<String> {
        let mut args = self.backend.clone();
        if self.greeter {
            args.push("--greeter".into());
        }
        let bus = self.shell.iter().find(|c| c.argv.first().is_some_and(|p| Path::new(p).file_name().is_some_and(|n| n == "olo-bus")));
        if let Some(address) = bus.and_then(|c| c.argv.get(1)) {
            args.extend(["--own-bus".to_owned(), address.clone()]);
        }
        args
    }

    fn exec_self(&mut self, reloading: bool, nudge: bool) {
        self.links.retire_offer();
        let mut fds = vec![self.wayland.as_raw_fd(), self.ipc.as_raw_fd(), self.lock.as_raw_fd()];
        let proxy = self.proxy.as_ref().map(|(direct, proxied, child)| Proxy {
            direct_fd: direct.as_raw_fd(),
            proxied_fd: proxied.as_raw_fd(),
            child: child.clone(),
            binary: self.proxy_binary,
            retired: self.retired.clone(),
        });
        if let Some(p) = &proxy {
            fds.extend([p.direct_fd, p.proxied_fd]);
        }
        let services_fd = self.control.as_ref().filter(|_| services::supports(exe(), services::LISTENER)).map(services::Control::fd);
        fds.extend(services_fd);
        let saved = services_fd.and_then(|_| self.control.as_ref()?.save(exe()));
        // The record file must stay open until exec, including on error.
        let (services_clients, _record) = saved.unzip();
        if let Some(clients) = &services_clients {
            fds.extend(clients.descriptors());
        }
        let reader = (self.real && services::supports(exe(), passwords::READER)).then(|| self.links.save().ok()).flatten();
        let resume = Resume {
            display: self.display.clone(),
            wayland_fd: fds[0],
            ipc_fd: fds[1],
            lock_fd: fds[2],
            services_fd,
            services_clients,
            backend: self.backend.clone(),
            server: self.server.clone(),
            shell: self.shell.clone(),
            stale: self.stale_check.map(|(at, stage)| (now_secs().saturating_sub(at.elapsed().as_secs()), stage)),
            nudge_in_ms: self.nudge_at.map(|t| t.saturating_duration_since(Instant::now()).as_millis() as u64),
            reloading,
            private_launch: true,
            proxy,
            nudge,
            greeter: self.greeter,
        };
        let Ok(state) = serde_json::to_string(&resume) else { return };
        for &fd in &fds {
            set_cloexec(fd, false);
        }
        log("olo-session was upgraded; re-executing");
        // The signal mask is inherited across exec, which is what we want.
        let mut cmd = Command::new(exe());
        // With the arguments it was started with, which the new self
        // doesn't read (it resumes) but what reads its command line does:
        // olo-screen knows a screen's session by its `--headless`, and
        // re-executed bare after an upgrade every screen looked ended, so
        // starting one again by name started another, the old one left
        // running unknown (nine of them on 2026-11-07, each with its own
        // display server). Made again from what it keeps (its backend, the
        // greeter, a screen's bus), so a session upgraded before this has
        // them back too.
        cmd.args(self.start_args());
        olo_xdg::upgrade_env(&mut cmd);
        // (The compositor's capability goes with it into its new self,
        // which takes it out of what it starts again.)
        let cap = FOR_THE_COMPOSITOR.load(std::sync::atomic::Ordering::Relaxed).then_some(olo_system::caps::SYS_NICE);
        cmd.env(RESUME_ENV, state);
        let e = match cap.map(olo_system::caps::for_exec).transpose() {
            Ok(_) => match reader {
                Some(reader) => olo_xdg::exec_private(&mut cmd, reader.as_fd()),
                None => olo_xdg::exec_self(&cmd),
            },
            Err(e) => e,
        };
        if cap.is_some()
            && let Err(e) = olo_system::caps::rest(cap)
        {
            log(format!("cannot restore credentials after failed upgrade: {e}"));
            std::process::exit(1);
        }
        log(format!("re-exec failed ({e}); carrying on"));
        for &fd in &fds {
            set_cloexec(fd, true);
        }
    }

    /// Collect exited children; restart what should be running.
    fn reap(&mut self) {
        self.reap_matching(-1);
    }

    fn server_exit(&mut self, status: i32, now: Instant) -> ServerExit {
        if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
            return ServerExit::LogOut;
        }
        if !note_crash(&mut self.server, now) {
            return ServerExit::GiveUp;
        }
        self.rescue_next |= self.server.crashes.len() >= RESCUE_AFTER;
        self.server.restarts += 1;
        ServerExit::Restart
    }

    fn reap_matching(&mut self, child: i32) {
        loop {
            let mut status = 0;
            // SAFETY: plain waitpid.
            let pid = unsafe { libc::waitpid(child, &mut status, libc::WNOHANG) };
            if pid <= 0 {
                return;
            }
            if pid == self.server.pid {
                self.server.pid = 0;
                if self.stopping {
                    continue;
                }
                match self.server_exit(status, Instant::now()) {
                    ServerExit::LogOut => {
                        log("app_server exited; ending the session");
                        self.shutdown(0);
                    }
                    ServerExit::GiveUp => {
                        log(format!("app_server died ({}); too many crashes, giving up", describe(status)));
                        self.shutdown(1);
                    }
                    ServerExit::Restart => log(format!("app_server died ({}); restarting it", describe(status))),
                }
                if self.rescue_next {
                    log("app_server keeps crashing; starting it in Olo Rescue");
                }
                self.start_server();
                self.repair_passwords();
            } else if let Some(i) = self.retired.iter().position(|&p| p == pid) {
                self.retired.remove(i);
                log(format!("the old olo-wlproxy (pid {pid}) is done: its programs have all closed"));
            } else if let Some((_, _, c)) = self.proxy.as_mut().filter(|p| p.2.pid == pid) {
                c.pid = 0;
                if self.stopping {
                    continue;
                }
                log(format!("olo-wlproxy exited ({}); other programs lost their windows", describe(status)));
                if note_crash(c, Instant::now()) {
                    self.start_proxy();
                } else {
                    log("olo-wlproxy keeps exiting; app_server takes the socket itself from now on");
                    self.no_proxy = true;
                    self.reload();
                }
            } else if let Some(i) = self.shell.iter().position(|c| c.pid == pid) {
                if self.stopping {
                    continue;
                }
                // The greeter done (someone logging in): the login
                // screen's session ends, for theirs to start.
                if self.greeter && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
                    log("the greeter is done; ending the login screen's session");
                    self.shutdown(0);
                }
                let c = &mut self.shell[i];
                let retry = if c.passwords_agent() {
                    self.links.retire_offer();
                    matches!(self.links.upgrade_launch.take(), Some(passwords::UpgradeLaunch::OnDecline(p)) if p == pid)
                } else {
                    false
                };
                let bus = Path::new(&c.argv[0]).file_name().is_some_and(|n| n == "olo-bus");
                if c.held == Some(Held::Stopped) {
                    log(format!("{} stopped, as asked", c.argv[0]));
                    c.pid = 0;
                    continue;
                }
                if std::mem::take(&mut c.restart_asked) {
                    log(format!("{} ended; starting it again, as asked", c.argv[0]));
                    self.launch(i, false, Instant::now());
                } else if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == olo_xdg::SERVICE_NOT_WANTED {
                    if retry {
                        self.launch(i, false, Instant::now());
                        continue;
                    }
                    log(format!("{} isn't wanted (turned off); not started again", c.argv[0]));
                    c.pid = 0;
                    c.held = Some(Held::NotWanted);
                    continue;
                } else {
                    log(format!("{} exited ({}); restarting it", c.argv[0], describe(status)));
                    if restart_service(c, self.real, status, Instant::now()) {
                        self.launch(i, true, Instant::now());
                    } else {
                        self.give_up(i);
                    }
                }
                // A new bus: the services on the old one (its portal and
                // notification centre, which outlive their bus) start again
                // on it, as `reap` restarts what ends.
                if bus {
                    self.restart_bus_services();
                }
            }
        }
    }

    /// An agent screen's bus started again (it ended): the services the
    /// session runs on it (`own_bus::services`) are asked to end, and
    /// `reap` starts them again, on the new bus.
    fn restart_bus_services(&mut self) {
        let name = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let services: Vec<String> = own_bus::services("").iter().map(|a| name(&a[0])).collect();
        for c in self.shell.iter().filter(|c| c.pid > 0 && services.contains(&name(&c.argv[0]))) {
            log(format!("{} is on the bus that ended; starting it again on the new one", c.argv[0]));
            // SAFETY: SIGTERM to our own child.
            unsafe { libc::kill(c.pid, libc::SIGTERM) };
        }
    }

    /// A Deskbar that cannot start gets the same five retries as one
    /// that exits. Space out failed execs even if other children exit.
    fn launch(&mut self, i: usize, automatic: bool, now: Instant) {
        let c = &mut self.shell[i];
        if c.deskbar() {
            self.deskbar_retry = None;
        }
        c.pid = spawn_child(&c.argv, &[], false, self.real.then_some(&mut self.links)).unwrap_or(0);
        if c.pid > 0 || !c.deskbar() {
            c.since = now_secs();
            c.restarts += u32::from(automatic);
        } else {
            self.launch_failed(i, now);
        }
    }

    fn launch_failed(&mut self, i: usize, now: Instant) {
        let c = &mut self.shell[i];
        if c.deskbar() {
            if note_crash(c, now) {
                self.deskbar_retry = Some(now + Duration::from_secs(2));
            } else {
                self.give_up(i);
            }
        }
    }

    fn retry_deskbar(&mut self, now: Instant) {
        if self.deskbar_retry.is_some_and(|at| now >= at) {
            self.deskbar_retry = None;
            if let Ok(i) = self.service_index("olo-deskbar")
                && self.shell[i].pid == 0
                && self.shell[i].held.is_none()
            {
                self.launch(i, true, now);
            }
        }
    }

    fn give_up(&mut self, i: usize) {
        let c = &mut self.shell[i];
        log(format!("{} failed too often; leaving it stopped", c.argv[0]));
        c.pid = 0;
        c.held = Some(Held::GaveUp);
    }

    /// A new build may fix a crash. Keep Deskbar off if asked.
    fn restart_stopped(&mut self) {
        for i in 0..self.shell.len() {
            let c = &mut self.shell[i];
            if self.real && c.passwords_agent() {
                // An older supervisor retried before exec, leaving the old
                // reason attached to the new PID. If that launch declines,
                // try once from this image with the private connection.
                match c.held {
                    Some(Held::Stopped | Held::GaveUp) => continue,
                    Some(Held::NotWanted) => {
                        c.held = None;
                        if c.pid == 0 {
                            c.crashes.clear();
                            self.launch(i, false, Instant::now());
                            let pid = self.shell[i].pid;
                            self.links.upgrade_launch = (pid > 1).then_some(passwords::UpgradeLaunch::OnOpen(pid));
                            continue;
                        }
                        if c.pid > 1 && !c.restart_asked {
                            self.links.upgrade_launch = Some(passwords::UpgradeLaunch::OnDecline(c.pid));
                        }
                    }
                    None => (),
                }
            }
            if c.pid != 0 || (c.deskbar() && matches!(c.held, Some(Held::Stopped | Held::NotWanted))) {
                continue;
            }
            log(format!("starting {} again", c.argv[0]));
            c.crashes.clear();
            if c.deskbar() {
                c.held = None;
                self.launch(i, false, Instant::now());
            } else {
                c.pid = spawn_child(&c.argv, &[], false, self.real.then_some(&mut self.links)).unwrap_or(0);
            }
        }
    }

    fn shutdown(&mut self, code: i32) -> ! {
        self.stopping = true;
        log("ending the session");
        if let Some(control) = self.control.take() {
            control.remove();
        }
        let proxy = self.proxy.as_ref().map_or(0, |p| p.2.pid);
        let pids: Vec<i32> = self.shell.iter().map(|c| c.pid).chain([self.server.pid, proxy]).chain(self.retired.iter().copied()).filter(|&p| p > 0).collect();
        for &p in &pids {
            // SAFETY: signalling our own children.
            unsafe { libc::kill(p, libc::SIGTERM) };
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        for &p in &pids {
            wait_status(p, deadline.saturating_duration_since(Instant::now()));
        }
        if let Some(w) = &self.upgrades {
            w.forget();
        }
        if self.real {
            keyd::restore();
            graphical::stop();
            olo_xdg::session::unmark_real();
        }
        for (path, id) in &self.files {
            if id.is_some() && identity(path) == *id {
                let _ = std::fs::remove_file(path);
            }
        }
        clear_layout(&layout_path(&self.display));
        let pid_file = run_file(format!("olo-session-{}.pid", self.display));
        if std::fs::read_to_string(&pid_file).is_ok_and(|p| p.trim() == std::process::id().to_string()) {
            let _ = std::fs::remove_file(pid_file);
        }
        std::process::exit(code);
    }
}

fn restart_service(c: &mut Child, real: bool, status: i32, now: Instant) -> bool {
    // A normal return from the kit can mean the display went away.
    // Only an explicit close returns the supervised copy to dormancy.
    let closed = real && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == olo_xdg::PASSWORDS_DORMANT && Path::new(&c.argv[0]).file_name().is_some_and(|n| n == "olo-passwords");
    closed || note_crash(c, now)
}

#[test]
fn closing_passwords_repeatedly_keeps_the_private_receiver_available() {
    let mut service = Child::started(vec!["/bin/olo-passwords".into(), "--agent".into()], 0);
    let now = Instant::now();
    // waitpid reports the exit code in the high byte.
    let closed = olo_xdg::PASSWORDS_DORMANT << 8;
    for _ in 0..=CRASH_LIMIT {
        assert!(restart_service(&mut service, true, closed, now), "closing Passwords stopped its receiver");
    }
    for _ in 0..CRASH_LIMIT {
        assert!(restart_service(&mut service, true, 0, now), "ordinary closes spent the crash budget");
    }
    assert!(!restart_service(&mut service, true, 0, now), "repeated exits with status zero kept restarting Passwords");
}

/// Record a crash; false once it has crashed too often recently.
fn note_crash(c: &mut Child, now: Instant) -> bool {
    c.crashes.push_back(Some(now));
    c.crashes.retain(|t| t.is_some_and(|t| now.duration_since(t) < CRASH_WINDOW));
    c.crashes.len() <= CRASH_LIMIT
}

fn describe(status: i32) -> String {
    if libc::WIFEXITED(status) {
        format!("status {}", libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        format!("signal {}", libc::WTERMSIG(status))
    } else {
        "unknown".into()
    }
}

// ---- processes --------------------------------------------------------------

/// Start `argv[0]` (preferring the binary next to ours, so a development
/// build runs its own components).
fn spawn(argv: &[String], env: &[(&str, String)]) -> Option<i32> {
    spawn_child(argv, env, false, None)
}

fn spawn_child(argv: &[String], env: &[(&str, String)], compositor: bool, links: Option<&mut passwords::Links>) -> Option<i32> {
    // xdg-desktop-portal on an agent screen's bus (own_bus::services).
    let portal_env = argv[0].ends_with("/xdg-desktop-portal").then(|| (own_bus::PORTAL_FRONTEND_ENV.0, own_bus::PORTAL_FRONTEND_ENV.1.to_owned()));
    let env: Vec<(&str, String)> = env.iter().cloned().chain(portal_env).collect();
    let env = env.as_slice();
    let sibling = exe().parent().map(|d| d.join(&argv[0]));
    let program: OsString = match sibling {
        Some(p) if p.exists() => p.into_os_string(),
        _ => argv[0].clone().into(),
    };
    let mut cmd = Command::new(program);
    cmd.args(&argv[1..]);
    for (k, v) in env {
        cmd.env(k, v);
    }
    // The person's compositor alone starts with the capability the login
    // handed on (a plain system call, in the child).
    // SAFETY: async-signal-safe calls only, between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if compositor {
                if olo_system::caps::for_exec(olo_system::caps::SYS_NICE).is_err() {
                    // The compositor can draw at normal priority if the grant fails.
                    olo_system::caps::rest(None)?;
                }
            } else if FOR_THE_COMPOSITOR.load(std::sync::atomic::Ordering::Relaxed) {
                olo_system::caps::rest(None)?;
            }
            // Children start with no signals blocked (we block ours).
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    let child = match links {
        Some(links) => links.start(&argv[0], cmd),
        None => cmd.spawn(),
    };
    match child {
        Ok(child) => {
            let pid = child.id() as i32;
            // Reaped by waitpid in `reap`, not through `Child`.
            std::mem::forget(child);
            Some(pid)
        }
        Err(e) => {
            log(format!("could not start {}: {e}", argv[0]));
            None
        }
    }
}

/// Wait up to `timeout` for `pid` to exit (reaping it).
fn wait_status(pid: i32, timeout: Duration) -> Option<i32> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut status = 0;
        // SAFETY: plain waitpid.
        let r = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if r == pid || r < 0 {
            return Some(if r == pid { status } else { -1 });
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The path we were started from. Asked once, at start-up: when the binary
/// is replaced, /proc/self/exe points at the deleted old file.
fn exe() -> &'static Path {
    static EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().unwrap_or_else(|_| "olo-session".into()))
}

/// The proxy's program as installed beside us: (inode, mtime).
fn proxy_binary() -> Option<(u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(exe().parent()?.join("olo-wlproxy")).ok()?;
    Some((m.ino(), m.mtime(), m.mtime_nsec()))
}

/// Whether our program was put in place by an upgrade moments ago.
fn just_installed() -> bool {
    std::fs::metadata(exe()).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e < Duration::from_secs(300)))
}

fn own_binary() -> Option<(u64, SystemTime)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(exe()).ok()?;
    Some((m.ino(), m.modified().ok()?))
}

// ---- signals ----------------------------------------------------------------

// (SIGIO: a request for the services, `services::Control`.)
const SIGNALS: [i32; 7] = [libc::SIGCHLD, libc::SIGHUP, libc::SIGUSR1, libc::SIGUSR2, libc::SIGTERM, libc::SIGINT, libc::SIGIO];

fn signal_set() -> libc::sigset_t {
    // SAFETY: building a sigset.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in SIGNALS {
            libc::sigaddset(&mut set, s);
        }
        set
    }
}

/// Block our signals; `wait_signal` takes them synchronously.
fn block_signals() {
    let set = signal_set();
    // SAFETY: single-threaded process.
    unsafe { libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) };
}

fn wait_signal(timeout: Duration) -> Option<i32> {
    let set = signal_set();
    let ts = libc::timespec { tv_sec: timeout.as_secs() as _, tv_nsec: timeout.subsec_nanos() as _ };
    // SAFETY: valid set and timespec.
    let sig = unsafe { libc::sigtimedwait(&set, std::ptr::null_mut(), &ts) };
    (sig > 0).then_some(sig)
}

// ---- sockets and environment -------------------------------------------------

fn set_cloexec(fd: RawFd, on: bool) {
    // SAFETY: fcntl on an fd we own.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 {
            let flags = if on { flags | libc::FD_CLOEXEC } else { flags & !libc::FD_CLOEXEC };
            libc::fcntl(fd, libc::F_SETFD, flags);
        }
    }
}

/// Claim the first free `wayland-N` (with its lock file, as libwayland does).
/// A file by identity (device, inode).
fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// Where app_server leaves window places for its successor (see
/// app_server's layout.rs).
fn layout_path(display: &str) -> PathBuf {
    run_file(format!("olo-layout-{display}.json"))
}

fn clear_layout(layout: &Path) {
    let _ = std::fs::remove_file(layout);
    let _ = std::fs::remove_file(layout.with_extension("bundles.json"));
}

/// How many `wayland-N` names are tried (libwayland's own clients stop at
/// 32): a fuzzer's sweep runs 50 sessions in one runtime directory, and
/// the 33rd found none.
const DISPLAY_NAMES: u32 = 256;

fn bind_wayland() -> std::io::Result<(String, UnixListener, std::fs::File)> {
    let dir = runtime_dir();
    for n in 1..=DISPLAY_NAMES {
        let name = format!("wayland-{n}");
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("{name}.lock")))?;
        // SAFETY: flock on an fd we own.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            continue;
        }
        let path = dir.join(&name);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        return Ok((name, listener, lock));
    }
    Err(std::io::Error::other("no free wayland-N socket name"))
}

fn set_session_env(display: &str, ipc: &Path) {
    // The system's language and formats, where the login gave none
    // (Olo's own login doesn't: `locale`).
    olo_xdg::locale::set();
    let vars = [
        ("WAYLAND_DISPLAY", display.to_owned()),
        ("OLO_SOCKET", ipc.display().to_string()),
        ("OLO_SESSION", "1".into()),
        ("OLO_SESSION_PID", std::process::id().to_string()),
        ("XDG_CURRENT_DESKTOP", olo_xdg::CURRENT_DESKTOP.into()),
        ("XDG_SESSION_DESKTOP", "olo".into()),
        ("XDG_SESSION_TYPE", "wayland".into()),
        ("MOZ_ENABLE_WAYLAND", "1".into()),
        ("QT_QPA_PLATFORM", "wayland;xcb".into()),
        ("SDL_VIDEODRIVER", "wayland".into()),
        ("_JAVA_AWT_WM_NONREPARENTING", "1".into()),
        // Olo's pointer, for programs that draw their own (app_server's
        // xcursor.rs writes the theme).
        // Qt programs on the accessibility bus too (GTK's always are), so
        // agents can read and drive them (olo-screen's atspi.rs).
        ("QT_ACCESSIBILITY", "1".into()),
        ("XCURSOR_THEME", olo_xdg::CURSOR_THEME.into()),
        ("XCURSOR_SIZE", olo_xdg::CURSOR_SIZE.to_string()),
    ];
    // GIO without gvfs, for what the session starts (olo_xdg::GIO_LOCAL).
    for (k, v) in vars.into_iter().chain(olo_xdg::GIO_LOCAL.map(|(k, v)| (k, v.to_owned()))) {
        // SAFETY: single-threaded start-up.
        unsafe { std::env::set_var(k, v) };
    }
    // Keep any value inherited from the login, including an empty one.
    if std::env::var_os("SSH_AUTH_SOCK").is_none()
        && let Some(socket) = selected_ssh_agent()
    {
        // SAFETY: single-threaded start-up.
        unsafe { std::env::set_var("SSH_AUTH_SOCK", socket) };
    }
    // The login screen's PATH needn't include where we're installed
    // (~/.local/bin): put our directory first, for everything we start.
    if let Some(dir) = exe().parent() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d != dir).collect();
        dirs.insert(0, dir.to_owned());
        if let Ok(path) = std::env::join_paths(dirs) {
            // SAFETY: single-threaded start-up.
            unsafe { std::env::set_var("PATH", path) };
        }
    }
}

/// Tell systemd and D-Bus activation about the session, so portals and
/// services started on demand find our display.
fn export_environment() {
    let vars: Vec<(&str, String)> = ["WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "OLO_SOCKET", "XCURSOR_THEME", "XCURSOR_SIZE", "SSH_AUTH_SOCK"]
        .into_iter()
        .chain(olo_xdg::locale::EXPORTED)
        .filter_map(|k| Some((k, std::env::var(k).ok()?)))
        .collect();
    // D-Bus calls can stall if a bus is slow to answer; don't hold up start-up.
    std::thread::spawn(move || {
        let pairs: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
        if let Err(e) = olo_system::env::update_activation_environment(&pairs) {
            log(format!("could not export the environment: {e}"));
        }
        graphical::start();
        // The portals and the environment are there: the person's login
        // items now (once: a session resumed after an upgrade doesn't
        // come this way).
        autostart::start();
    });
}

/// Seconds since the epoch.
fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

#[cfg(test)]
/// Starts `c`, a program just copied: another test forking while the
/// copy was open for writing keeps it busy (ETXTBSY) for a moment.
fn spawn_just_copied(c: &mut std::process::Command) -> std::process::Child {
    for _ in 0..50 {
        match c.spawn() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => std::thread::sleep(std::time::Duration::from_millis(20)),
            r => return r.unwrap(),
        }
    }
    panic!("{c:?} stayed busy");
}

#[cfg(test)]
mod tmpdir_tests {
    #[test]
    fn the_selected_ssh_agent_applies_at_sign_in_unless_the_login_supplied_one() {
        const CHILD: &str = "OLO_CHECK_SSH_AGENT";
        if let Some(expected) = std::env::var_os(CHILD) {
            super::set_session_env("wayland-sam", std::path::Path::new("test.sock"));
            let actual = std::env::var_os("SSH_AUTH_SOCK");
            let expected = match expected.to_str().unwrap() {
                "olo" => Some(olo_xdg::ssh_agent_socket().into_os_string()),
                "1password" => Some(std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".1password/agent.sock").into_os_string()),
                "off" => None,
                _ => Some(expected),
            };
            assert_eq!(actual, expected);
            return;
        }
        let root = super::test_dir::new("olo-sign-in-");
        let file = root.path().join("settings.json");
        for (manager, on, inherited, expected) in [
            ("olo", true, None, "olo"),
            ("olo", false, None, "off"),
            ("1password", true, Some("ana.sock"), "ana.sock"),
            ("1password", true, Some(""), ""),
            ("1password", false, None, "off"),
            ("1password", true, None, "1password"),
        ] {
            let settings = serde_json::json!({"security": {"passwords": {"manager": manager, "ssh_agent": on}}});
            std::fs::write(&file, settings.to_string()).unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", "tmpdir_tests::the_selected_ssh_agent_applies_at_sign_in_unless_the_login_supplied_one"])
                .env(CHILD, expected)
                .env("HOME", root.path())
                .env("XDG_RUNTIME_DIR", root.path())
                .env("OLO_APP_SERVER_SETTINGS", &file)
                .env_remove("SSH_AUTH_SOCK");
            if let Some(value) = inherited {
                child.env("SSH_AUTH_SOCK", value);
            }
            let out = child.output().unwrap();
            assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
        }
    }

    #[test]
    fn logout_removes_only_this_displays_layout_and_bundle_names() {
        let dir = super::test_dir::new("olo-session-layout-");
        let layout = dir.path().join("olo-layout-wayland-1.json");
        let names = dir.path().join("olo-layout-wayland-1.bundles.json");
        let other = dir.path().join("olo-layout-wayland-2.bundles.json");
        for path in [&layout, &names, &other] {
            std::fs::write(path, "Amber").unwrap();
        }
        super::clear_layout(&layout);
        assert_eq!([layout.exists(), names.exists(), other.exists()], [false, false, true]);
    }

    #[test]
    fn reads_doctors_file() {
        let text = "# Olo Doctor: ...\n# Remove this file to undo.\nTMPDIR=/var/tmp\nTMP = /var/tmp\nTEMP=\"/var/tmp\"\nPATH=/nope\n";
        assert_eq!(super::tmpdir_vars(text), [("TMPDIR", "/var/tmp"), ("TMP", "/var/tmp"), ("TEMP", "/var/tmp")].map(|(k, v)| (k.to_owned(), v.to_owned())));
    }
}

#[cfg(test)]
mod retire_tests {
    /// What a session resumed after an upgrade keeps running: this
    /// version's services, by name or path, and not GTK's portal backend,
    /// which agent screens ran before their portals were Olo's alone.
    #[test]
    fn this_versions_services() {
        for p in ["olo-deskbar", "olo-tracker", "olo-doctor", "/home/me/.local/bin/olo-portal", "olo-notifications", "olo-bus", "olo-greeter"] {
            assert!(super::runs(p), "{p}");
        }
        // (The portal's frontend is run where it is installed, as the
        // session finds it: not on every computer the tests run on, a dev
        // server among them.)
        if ["/usr/libexec", "/usr/lib"].iter().any(|d| std::path::Path::new(d).join("xdg-desktop-portal").exists()) {
            assert!(super::runs("/usr/libexec/xdg-desktop-portal"));
        }
        for p in ["/usr/libexec/xdg-desktop-portal-gtk", "xdg-desktop-portal-gnome", "tabula-deskbar"] {
            assert!(!super::runs(p), "{p}");
        }
    }
}

#[cfg(test)]
mod service_restart_tests {
    use super::*;

    pub(super) fn with_service(dir: &Path, service: Child) -> Session {
        let path = |name: &str| dir.join(name);
        let socket = |name: &str| UnixListener::bind(path(name)).unwrap();
        Session {
            links: passwords::Links::default(),
            display: String::new(),
            wayland: socket("wayland"),
            ipc: socket("ipc"),
            ipc_path: path("ipc"),
            lock: std::fs::File::create(path("lock")).unwrap(),
            backend: Vec::new(),
            server: Child::started(Vec::new(), 0),
            rescue_next: false,
            shell: vec![service],
            deskbar_retry: None,
            stale_check: None,
            leftovers: Vec::new(),
            nudge_at: None,
            binary: None,
            replaced_since: None,
            stopping: false,
            real: false,
            upgrades: None,
            os_checks: os_updates::Checks::new(),
            keyd_at: Instant::now(),
            files: Vec::new(),
            watchdog: watchdog::Watchdog::idle(),
            shell_check_at: None,
            proxy: None,
            proxy_binary: None,
            retired: Vec::new(),
            no_proxy: true,
            starting: false,
            greeter: false,
            control: Some(services::Control::new(path("services"), socket("services"))),
        }
    }

    fn missing_bar(dir: &Path) -> Session {
        let bar = dir.join("olo-deskbar");
        with_service(dir, Child::started(vec![bar.to_string_lossy().into_owned(), "--list".into(), "--exact".into(), "unused".into()], 0))
    }

    #[test]
    fn an_upgrade_respects_a_deskbar_stop() {
        let dir = test_dir::with_limit("services-", 85);
        let mut session = missing_bar(dir.path());
        assert!(session.start_service("olo-deskbar").is_err());
        session.stop_service("olo-deskbar").unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), dir.path().join("olo-deskbar")).unwrap();
        session.retry_deskbar(Instant::now() + CRASH_WINDOW);
        session.restart_stopped();
        let service = &session.services()[1];
        if service.pid > 0 {
            wait_status(service.pid, Duration::from_secs(30));
        }
        assert_eq!(service.state, olo_protocol::services::State::Stopped);
        assert!(!service.retry_pending);
    }

    #[test]
    fn deskbar_can_start_on_the_fifth_retry_but_gets_no_sixth() {
        for misses in [4, 5] {
            let dir = test_dir::with_limit("services-", 85);
            let mut session = missing_bar(dir.path());
            let mut now = Instant::now();
            session.launch(0, false, now);
            assert!(session.services()[1].retry_pending);
            for _ in 0..misses {
                now += Duration::from_secs(3);
                session.retry_deskbar(now);
                // A signal at the same instant must not spend another try.
                session.retry_deskbar(now);
            }
            std::os::unix::fs::symlink(std::env::current_exe().unwrap(), dir.path().join("olo-deskbar")).unwrap();
            session.retry_deskbar(now + Duration::from_secs(3));
            let service = &session.services()[1];
            if service.pid > 0 {
                assert_eq!(wait_status(service.pid, Duration::from_secs(30)), Some(0));
            }
            assert_eq!(service.pid > 0, misses == 4);
            assert!(!service.retry_pending);
            if misses == 5 {
                session.start_service("olo-deskbar").unwrap();
                assert_eq!(wait_status(session.services()[1].pid, Duration::from_secs(30)), Some(0));
            }
        }
    }

    // Only this disposable supervisor may reap all its children. Its
    // stand-in declines every launch, as when a standalone already owns
    // the window. An upgrade or an explicit open gets one attempt.
    #[test]
    fn passwords_can_start_once_after_the_old_session_gave_up_its_agent() {
        use std::os::unix::fs::PermissionsExt;
        const CASE: &str = "OLO_TEST_PASSWORDS_RETRY";
        if std::env::var_os(CASE).is_none() {
            let dir = test_dir::with_limit("pw-", 80);
            let session = dir.path().join("olo-session");
            let app = dir.path().join("olo-passwords");
            std::fs::copy(std::env::current_exe().unwrap(), &session).unwrap();
            std::fs::write(&app, format!("#!/bin/sh\necho \"$1\" >> launches\nif [ -p hold ]; then read -r line < hold; fi\nexit {}\n", olo_xdg::SERVICE_NOT_WANTED)).unwrap();
            std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o700)).unwrap();
            let output = crate::spawn_just_copied(
                Command::new(session)
                    .env_clear()
                    .env(CASE, "1")
                    .env("HOME", dir.path())
                    .env("TMPDIR", dir.path())
                    .env("XDG_RUNTIME_DIR", dir.path())
                    .current_dir(dir.path())
                    .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped()),
            )
            .wait_with_output()
            .unwrap();
            assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"), "{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        // SAFETY: the fixture drives reap itself, outside the signal loop.
        unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
        let argv = vec!["olo-passwords".into(), "--agent".into()];
        let mut session = with_service(Path::new("."), Child::started(argv.clone(), 0));
        session.real = true;
        let opens = || std::fs::read_to_string("launches").unwrap_or_default().lines().count();
        let reap = |session: &mut Session| {
            let deadline = Instant::now() + Duration::from_secs(75);
            while session.shell[0].pid > 0 {
                assert!(Instant::now() < deadline, "Passwords kept restarting");
                session.reap();
                std::thread::yield_now();
            }
        };
        for (early, expected) in [(true, 1), (false, 3)] {
            let pid = if early { 0 } else { spawn(&argv, &[]).unwrap() };
            session.shell[0].pid = pid;
            session.shell[0].held = Some(Held::NotWanted);
            session.restart_stopped();
            reap(&mut session);
            assert_eq!(opens(), expected, "old launch reaped before upgrade: {early}");
        }
        let request = |session: &mut Session| {
            session.control.as_mut().unwrap().pending.push_back((0, Ok(serde_json::from_str(r#"{"do":"start_passwords_if_wanted"}"#).unwrap())));
            session.answer_services();
        };
        for held in [Held::Stopped, Held::GaveUp] {
            session.shell[0].held = Some(held);
            session.restart_stopped();
            request(&mut session);
            assert_eq!(session.shell[0].pid, 0);
            assert_eq!(session.shell[0].held, Some(held));
        }
        // Hold the first child through the open, then let it decline.
        // Two opens while an on-demand launch is alive share one child.
        // An open during an upgrade launch gets one replacement.
        for (upgrade, expected) in [(false, 4), (true, 6)] {
            // SAFETY: private directory, terminated name.
            assert_eq!(unsafe { libc::mkfifo(c"hold".as_ptr(), 0o600) }, 0);
            let mut gate = std::fs::OpenOptions::new().read(true).write(true).open("hold").unwrap();
            session.shell[0].held = Some(Held::NotWanted);
            if upgrade {
                session.restart_stopped();
            } else {
                request(&mut session);
            }
            request(&mut session);
            std::io::Write::write_all(&mut gate, b"go\ngo\n").unwrap();
            reap(&mut session);
            std::fs::remove_file("hold").unwrap();
            assert_eq!(opens(), expected, "overlap with upgrade: {upgrade}");
        }

        // On resume, Services can answer a waiting open before the
        // supervisor enters its signal loop and reaps the old launch.
        let old = spawn(&argv, &[]).unwrap();
        session.shell[0].pid = old;
        session.shell[0].held = Some(Held::NotWanted);
        session.restart_stopped();
        // SAFETY: observe this test's own child and leave it for Session.
        unsafe {
            let mut info = std::mem::zeroed();
            assert_eq!(libc::waitid(libc::P_PID, old as _, &mut info, libc::WEXITED | libc::WNOWAIT), 0);
        }
        assert!(services::signalled(session.control.as_ref().unwrap().fd()));
        let mut open = std::os::unix::net::UnixStream::connect("services").unwrap();
        open.set_read_timeout(Some(Duration::from_secs(75))).unwrap();
        std::io::Write::write_all(&mut open, b"{\"do\":\"start_passwords_if_wanted\"}\n").unwrap();
        session.serve_services();
        let said: olo_protocol::services::Said = serde_json::from_reader(open).unwrap();
        reap(&mut session);
        let olo_protocol::services::Said::Services { services } = said else { panic!("open refused") };
        assert!(services[1].pid > 1);
        assert_ne!(services[1].pid, old, "sent the opener to an exited agent");
        assert_eq!(opens(), 8);

        // Stop takes precedence even while an inherited child is on its
        // way out. An open arriving before reap cannot undo that Stop.
        session.shell[0].pid = spawn(&argv, &[]).unwrap();
        session.restart_stopped();
        session.stop_service("olo-passwords").unwrap();
        request(&mut session);
        reap(&mut session);
        assert_eq!(session.shell[0].held, Some(Held::Stopped));
        request(&mut session);
        assert_eq!(session.shell[0].pid, 0);
    }

    /// A service stopped in Preferences stays stopped when Mail opens.
    /// An explicit Restart still starts the same program.
    #[test]
    fn restart_requests_dispatch_conditionally_and_unconditionally() {
        use olo_protocol::services::State;
        let dir = test_dir::with_limit("services-", 85);
        let path = |name: &str| dir.path().join(name);
        // Use the test executable in list mode so the stand-in exits on its own.
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), path("olo-mail")).unwrap();
        let mut mail = Child::started(vec![path("olo-mail").to_string_lossy().into_owned(), "--list".into(), "--exact".into(), "unused".into()], 0);
        mail.held = Some(Held::Stopped);
        let mut session = with_service(dir.path(), mail);
        for (request, expected) in [
            (r#"{"do":"restart_if_wanted","program":"olo-mail"}"#, State::Stopped),
            (r#"{"do":"restart","program":"olo-mail"}"#, State::Running),
        ] {
            session.control.as_mut().unwrap().pending.push_back((0, Ok(serde_json::from_str(request).unwrap())));
            session.answer_services();
            let mail = &session.services()[1];
            if mail.pid > 0 {
                assert_eq!(wait_status(mail.pid, Duration::from_secs(30)), Some(0));
            }
            assert_eq!(mail.state, expected, "{request}");
        }
    }

    #[test]
    fn conditional_restart_respects_a_stop_as_the_person_asked() {
        let mut child = Child::started(vec!["olo-mail".into()], 123);
        child.held = Some(Held::Stopped);
        assert!(!restart_if_wanted_allowed(&child), "a stopped service still being reaped was restarted");
        // Stop between requests: a List could have said NotWanted, then
        // Stop arrives before the conditional restart is checked.
        child.pid = 0;
        child.held = Some(Held::NotWanted);
        assert!(restart_if_wanted_allowed(&child), "a NotWanted service was not recovered");
        child.held = Some(Held::Stopped);
        assert!(!restart_if_wanted_allowed(&child), "Stop between List and Restart was lost");
        // Running (a service still on its way out after Quit) may restart.
        child.pid = 123;
        child.held = None;
        assert!(restart_if_wanted_allowed(&child), "a running service was not restarted");
        // GaveUp may be started again by Mail after Quit.
        child.pid = 0;
        child.held = Some(Held::GaveUp);
        assert!(restart_if_wanted_allowed(&child));
    }
}
