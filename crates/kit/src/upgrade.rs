//! Becoming the new version after an upgrade. olo-session signals every
//! Olo program whose file it replaced (SIGURG, ignored by default); a
//! kit app whose binary changed asks its windows for their state (each
//! window's own view: `View::save_state`), has the app make one state
//! of them ([`on_upgrade`]) and re-executes as the new binary, which
//! finds it in [`restored_state`]. app_server restarting in place is
//! the same to it: it re-executes with its state saved and connects to
//! the app_server now there.
//!
//! All of it happens on a thread of its own (`upgrade-watch`), which
//! may wait for the windows' loopers: no looper waits for another.

use std::{
    fs::File,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicI32, Ordering},
    },
    time::{Duration, SystemTime},
};

use olo_sync::Mutex;

/// Where SIGURG lands.
static PIPE: AtomicI32 = AtomicI32::new(-1);
/// What comes down the pipe: the binary may have been replaced, or the
/// compositor is gone.
const UPGRADE: u8 = 1;
const LOST: u8 = 2;

extern "C" fn on_signal(_: libc::c_int) {
    let fd = PIPE.load(Ordering::Relaxed);
    if fd >= 0 {
        // SAFETY: write(2) is async-signal-safe.
        unsafe { libc::write(fd, [UPGRADE].as_ptr().cast(), 1) };
    }
}

type Save = Arc<dyn Fn(Vec<String>) -> Option<String> + Send + Sync>;
type Due = Arc<dyn Fn() + Send + Sync>;
type Busy = Arc<dyn Fn() -> bool + Send + Sync>;
type MoveWindow = Arc<dyn Fn(u32) -> Result<WindowMove, String> + Send + Sync>;
type Refusing = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// What the app said it does about becoming another version.
#[derive(Default)]
struct Hooks {
    save: Option<Save>,
    private: Option<Arc<Private>>,
    check: Option<Arc<Check>>,
    due: Option<Due>,
    busy: Option<Busy>,
    move_window: Option<MoveWindow>,
    refusing: Option<Refusing>,
}

/// Check the candidate before the app saves its state. The kit executes
/// that open file, including on moves and GPU resets. The app may return
/// a file lock to keep through exec. A failed exec calls `failed` so the
/// app can resume any work it stopped while saving.
pub fn on_upgrade_check(check: impl Fn(&File) -> std::io::Result<Option<File>> + Send + Sync + 'static, failed: impl Fn() + Send + Sync + 'static) {
    hooks().lock().unwrap_or_else(|e| e.into_inner()).check = Some(Arc::new(Check { check: Box::new(check), failed: Box::new(failed) }));
}

type CheckFile = dyn Fn(&File) -> std::io::Result<Option<File>> + Send + Sync;

struct Check {
    check: Box<CheckFile>,
    failed: Box<dyn Fn() + Send + Sync>,
}

/// Which event caused this exec. A compositor loss alone says nothing
/// about whether the session arranged a reload.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UpgradeReason {
    Binary,
    Compositor,
}

/// Supply one private reader after the windows and stores have saved
/// their state. The replacement must claim OLO_UPGRADE_FD and restore
/// close-on-exec at startup. If exec fails, the reader closes and the
/// caller can cancel the transfer. Moves and GPU resets never use it.
pub fn on_upgrade_reader(prepare: impl Fn(UpgradeReason, &std::path::Path) -> Option<OwnedFd> + Send + Sync + 'static, failed: impl Fn() + Send + Sync + 'static) {
    hooks().lock().unwrap_or_else(|e| e.into_inner()).private = Some(Arc::new(Private { prepare: Box::new(prepare), failed: Box::new(failed) }));
}

type Prepare = dyn Fn(UpgradeReason, &std::path::Path) -> Option<OwnedFd> + Send + Sync;

struct Private {
    prepare: Box<Prepare>,
    failed: Box<dyn Fn() + Send + Sync>,
}

fn hooks() -> &'static Mutex<Hooks> {
    static HOOKS: OnceLock<Mutex<Hooks>> = OnceLock::new();
    HOOKS.get_or_init(Default::default)
}

/// What the app carries into the new version (its open documents, its
/// windows' places): `save` is handed what each of its windows keeps
/// (its own view's `View::save_state`, those that keep something) and
/// makes the one state the new version finds in [`restored_state`].
/// Called just before it becomes it, on a thread of its own. Without
/// it, an app with one window carries that window's state as it is.
pub fn on_upgrade(save: impl Fn(Vec<String>) -> Option<String> + Send + Sync + 'static) {
    hooks().lock().unwrap_or_else(|e| e.into_inner()).save = Some(Arc::new(save));
}

/// A new version of the app's binary is installed and the app will
/// become it once it isn't busy ([`upgrade_waits_while`]): finish what is
/// under way and take on nothing new (a server stops accepting).
pub fn on_upgrade_due(f: impl Fn() + Send + Sync + 'static) {
    hooks().lock().unwrap_or_else(|e| e.into_inner()).due = Some(Arc::new(f));
}

/// While `busy` says so (sharing a screen, requests under way) an upgrade
/// of the app's binary waits; the app becomes the new version once it
/// says no (asked four times a second while one is due).
pub fn upgrade_waits_while(busy: impl Fn() -> bool + Send + Sync + 'static) {
    hooks().lock().unwrap_or_else(|e| e.into_inner()).busy = Some(Arc::new(busy));
}

/// What a copy of the app on another display needs to open one of its
/// windows as it is here ([`on_move_window`]).
pub struct WindowMove {
    /// The copy's arguments.
    pub args: Vec<String>,
    /// The state it finds in [`restored_state`].
    pub state: Option<String>,
    /// Lets the window go here once the copy has started, the app's own
    /// way (without what closing it would end: a Terminal's shell).
    pub gone: Box<dyn FnOnce() + Send>,
}

/// How the app moves one of its windows to another display (an agent
/// screen's) while it keeps the others: what a copy of it there needs to
/// open the window whose surface is given ([`WindowMove`]), or why that
/// one can't go. Asked on the agents' thread (it may wait for a window's
/// answer, never from a looper). Without it, only an app with one
/// window can move (all of it).
pub fn on_move_window(f: impl Fn(u32) -> Result<WindowMove, String> + Send + Sync + 'static) {
    hooks().lock().unwrap_or_else(|e| e.into_inner()).move_window = Some(Arc::new(f));
}

/// While `why` says something, the app stays on its display, whole or a
/// window of it (Terminal started on an agent screen: its shells end
/// with the screen).
pub fn refuse_moves_while(why: impl Fn() -> Option<String> + Send + Sync + 'static) {
    hooks().lock().unwrap_or_else(|e| e.into_inner()).refusing = Some(Arc::new(why));
}

/// Go to another display (`commands`' `move`): one window, by a copy of
/// the app there, or the whole app, re-executed there with its state.
/// (On the agents' thread: the windows are asked, and waited for.)
pub(crate) fn move_to(to: olo_kit_base::moving::MoveTo, reply: std::sync::mpsc::Sender<olo_kit_base::moving::Moved>) {
    use olo_kit_base::moving::{self, Moved};
    let env = moving::env_for(&to, |k| std::env::var(k).ok());
    let (move_window, refusing) = {
        let hooks = hooks().lock().unwrap_or_else(|e| e.into_inner());
        (hooks.move_window.clone(), hooks.refusing.clone())
    };
    if let Some(why) = refusing.and_then(|r| r()) {
        let _ = reply.send(Moved::failed(why));
        return;
    }
    // Its windows now: each one's surface, and whether it is the
    // desktop's own (menus and tips aren't windows to count).
    let windows =
        olo_interface::ask_windows(Duration::from_secs(1), |cx| (!cx.window_state::<crate::review::NotReviewed>().0 || cx.is_shell_surface()).then(|| (cx.surface_id(), cx.is_shell_surface())));
    let window = to.surface.filter(|s| windows.iter().any(|(id, _)| *id == Some(*s)));
    if to.surface.is_some() && window.is_none() {
        let _ = reply.send(Moved::failed("it has no such window"));
        return;
    }
    let shell = windows.iter().any(|(_, shell)| *shell);
    let others = windows.iter().filter(|(id, _)| *id != window).count();
    // A service the desktop runs stays whole, and so does an app that runs
    // on with no windows and moves a window by a copy of itself (Tracker,
    // with the desktop or as D-Bus's file manager: FileManager1 stays
    // here). One with no such copy that Deskbar lists (Mail) moves whole,
    // as any other app: kept whole, it couldn't move at all.
    let stays = shell || (olo_interface::is_resident() && (crate::roster::is_background() || move_window.is_some()));
    if let Some(surface) = window
        && (others > 0 || stays)
    {
        // One of several: a copy there opens it.
        let made = match &move_window {
            Some(f) => f(surface),
            None => Err("it can't move one of its windows by itself yet".into()),
        };
        let made = match made {
            Ok(m) => m,
            Err(why) => {
                let _ = reply.send(Moved::failed(why));
                return;
            }
        };
        match moving::start_copy(&made.args, made.state.as_deref(), &env) {
            Ok(pid) => {
                (made.gone)();
                let _ = reply.send(Moved { ok: true, error: None, pid: Some(pid) });
            }
            Err(e) => {
                let _ = reply.send(Moved::failed(format!("a copy of it couldn't be started there: {e}")));
            }
        }
        return;
    }
    if stays {
        let _ = reply.send(Moved::failed("it is part of the desktop here, so it stays whole: move its windows one by one"));
        return;
    }
    // The whole app: said first (it is under way), then re-executed there
    // with its state, once the answer has gone.
    let binary = match Binary::current().for_exec() {
        Ok(binary) => binary,
        Err(e) => {
            let _ = reply.send(Moved::failed(e.to_string()));
            return;
        }
    };
    let _ = reply.send(Moved { ok: true, error: None, pid: Some(std::process::id()) });
    tracing::info!("moving to another display");
    std::thread::sleep(Duration::from_millis(150));
    let state = saved_state();
    binary.exec_with(state, false, None, Some(&env), None);
}

/// The state the previous version left (once; None if it left none).
pub fn restored_state() -> Option<String> {
    olo_kit_base::restore::take()
}

/// How long the windows have to say what they keep.
const STATE_WAIT: Duration = Duration::from_secs(2);

/// What the app carries over, asked now: of its windows, then of it.
/// (Not from a looper: it waits for them.)
fn saved_state() -> Option<String> {
    let states = olo_interface::ask_windows(STATE_WAIT, |cx| cx.save_state());
    let save = hooks().lock().unwrap_or_else(|e| e.into_inner()).save.clone();
    match save {
        Some(save) => save(states),
        None => (states.len() == 1).then(|| states.into_iter().next()).flatten(),
    }
}

/// The app is told its new version is due, and waited for while it's
/// busy.
fn wait_until_free() {
    let (due, busy) = {
        let hooks = hooks().lock().unwrap_or_else(|e| e.into_inner());
        (hooks.due.clone(), hooks.busy.clone())
    };
    if let Some(due) = due {
        due();
    }
    let Some(busy) = busy else { return };
    let mut marked = false;
    while busy() {
        // (Said, so olo-session doesn't stop it for being old.)
        if !marked {
            olo_kit_base::restore::mark_waiting(true);
            marked = true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if marked {
        olo_kit_base::restore::mark_waiting(false);
    }
}

/// The compositor's connection is gone (app_server restarted in place,
/// or a protocol error): the app re-executes as it does for an upgrade,
/// with its state saved, and reconnects to the app_server now there; at
/// once, unless it hands its work over (`on_upgrade_due`), which it does
/// first, waiting while `upgrade_waits_while` says it's busy.
///
/// The GPU device lost (a driver reset, `olo_interface::gpu_device_lost`)
/// is the same: what it made (pictures, pages, glyphs) went with it, and
/// only a fresh start makes them again. Lost again within [`GPU_AGAIN`]
/// of that start, the GPU is broken rather than reset, and the app ends
/// rather than go round for ever.
fn lost_compositor(binary: &Binary) {
    if handed_connection() {
        tracing::warn!("the connection the compositor handed this program is gone: ending");
        olo_interface::quit();
        return;
    }
    let gpu = olo_interface::gpu_device_lost();
    if gpu && gpu_lost_before().is_some_and(|at| at.elapsed().unwrap_or_default() < GPU_AGAIN) {
        tracing::error!("the GPU device is lost again within {} s of the last time: ending", GPU_AGAIN.as_secs());
        olo_interface::quit();
        return;
    }
    // A protocol error is this program's own (a request the compositor
    // refused), and starting again repeats it: a 1 × 1 point layer
    // surface at 1.25× restarted a kit app over and over. Started again
    // for each, up to `PROTOCOL_TRIES` in a row each within
    // `PROTOCOL_AGAIN` of the start before it; then it ends, saying why.
    let protocol = (!gpu).then(olo_interface::protocol_error).flatten();
    let errors = protocol.as_ref().map(|e| {
        let (n, at) = protocol_errors_before();
        (e.clone(), in_a_row(n, at, SystemTime::now()))
    });
    if let Some((e, n)) = &errors
        && *n >= PROTOCOL_TRIES
    {
        tracing::error!("a protocol error ({e}) {n} times in a row, each soon after starting: ending rather than start again");
        olo_interface::quit();
        return;
    }
    if gpu {
        tracing::warn!("the GPU device is lost: re-executing to start anew, with the state saved");
    } else {
        if errors.is_none() && olo_protocol::services::reload::in_progress() {
            tracing::info!("the session is reloading app_server. Saving state and reconnecting");
        } else {
            tracing::warn!("the compositor is gone: re-executing to reconnect, with the state saved");
        }
        // An app that hands its work over (`on_upgrade_due`: Token Pool's
        // gateway, whose connections aren't the compositor's) does so now
        // as for an upgrade, and what is under way finishes first.
        wait_until_free();
    }
    let Ok(binary) = binary.for_exec() else { return };
    let state = saved_state();
    // The person's app on an agent screen that has gone goes back to
    // their display.
    let env = (!gpu).then(going_home).flatten();
    // An app started on an agent screen that has ended (stopped) ends
    // with it: its compositor isn't coming back. (It re-executed to
    // reconnect, waited 15 s for it and panicked: every stopped screen's
    // Passwords reported to the person as crashed, 2026-11-18.)
    if !gpu && env.is_none() && olo_kit_base::moving::home().is_none() && screen_ended() {
        tracing::info!("the agent screen this app was on has ended: ending with it");
        std::process::exit(0);
    }
    let reason = (!gpu && errors.is_none() && env.is_none()).then_some(UpgradeReason::Compositor);
    binary.exec_with(state, gpu, errors.map(|(_, n)| n), env.as_ref(), reason);
    // A resident pool still has work even without a compositor. Its
    // failure hook resumed that work and it can take a later update.
    if binary.checked.is_none() {
        olo_interface::quit();
    }
}

/// The way back to the person's display, if this is their app on an
/// agent screen that has ended (its compositor lost: stopped, or its
/// app_server restarting, which keeps the screen's session and sockets;
/// a session ending takes a moment to remove them, so a little wait).
fn going_home() -> Option<olo_kit_base::moving::MoveTo> {
    use olo_kit_base::moving;
    let home = moving::home()?;
    let until = std::time::Instant::now() + HOME_WAIT;
    while !moving::screen_gone() {
        if std::time::Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    tracing::warn!("the agent screen this app was moved to has gone: back to the person's display");
    Some(moving::env_for(&home, |k| std::env::var(k).ok()))
}

/// Whether this app was on an agent screen (`OLO_SCREEN`) that has
/// ended, as seen within [`HOME_WAIT`] (an app_server restarting in place
/// keeps the screen's session and socket).
fn screen_ended() -> bool {
    if std::env::var_os("OLO_SCREEN").is_none_or(|s| s.is_empty()) {
        return false;
    }
    let until = std::time::Instant::now() + HOME_WAIT;
    while !olo_kit_base::moving::screen_gone() {
        if std::time::Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// How long a lost compositor's screen has to be seen to end.
const HOME_WAIT: Duration = Duration::from_secs(2);

/// How soon the GPU lost again means it's broken, not reset.
const GPU_AGAIN: Duration = Duration::from_secs(10);

/// Protocol errors in a row, each this soon after the start before it,
/// before the app gives up.
const PROTOCOL_TRIES: u32 = 3;
const PROTOCOL_AGAIN: Duration = Duration::from_secs(30);

/// Names how many protocol errors in a row the previous selves ended
/// with, and when the last was ("2:1794812345").
const PROTOCOL_ENV: &str = "OLO_PROTOCOL_ERRORS";

/// How many protocol errors in a row this one makes: the previous
/// selves' `n` and one more, if the last (`at`) was within
/// [`PROTOCOL_AGAIN`] of `now`; else it's the first.
fn in_a_row(n: u32, at: Option<SystemTime>, now: SystemTime) -> u32 {
    if at.is_some_and(|at| now.duration_since(at).unwrap_or_default() < PROTOCOL_AGAIN) { n + 1 } else { 1 }
}

/// The previous selves' protocol errors in a row, and when the last one
/// was; claimed at start-up as [`gpu_lost_before`] is.
fn protocol_errors_before() -> (u32, Option<SystemTime>) {
    static BEFORE: OnceLock<(u32, Option<SystemTime>)> = OnceLock::new();
    *BEFORE.get_or_init(|| {
        let Ok(v) = std::env::var(PROTOCOL_ENV) else { return (0, None) };
        // SAFETY: claimed at start-up (`run`, first thing), before the app
        // starts threads that read the environment.
        unsafe { std::env::remove_var(PROTOCOL_ENV) };
        let (n, at) = v.split_once(':').unwrap_or(("0", ""));
        (n.parse().unwrap_or(0), at.parse().ok().map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s)))
    })
}

/// Names when the GPU device was last lost, for the program re-executed
/// because of it (seconds since the epoch).
const GPU_LOST_ENV: &str = "OLO_GPU_LOST_AT";

/// When the previous self lost the GPU device, if that's why this one
/// started. Claimed (read and taken out of the environment) as the app
/// starts ([`claim`]), so the programs it starts don't inherit it.
fn gpu_lost_before() -> Option<SystemTime> {
    static AT: OnceLock<Option<SystemTime>> = OnceLock::new();
    *AT.get_or_init(|| {
        let at = std::env::var(GPU_LOST_ENV).ok()?;
        // SAFETY: claimed at start-up (`run`, first thing), before the
        // app starts threads that read the environment.
        unsafe { std::env::remove_var(GPU_LOST_ENV) };
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(at.parse().ok()?))
    })
}

/// Takes what the previous self left in the environment, at start-up.
pub(crate) fn claim() {
    gpu_lost_before();
    protocol_errors_before();
    handed_connection();
}

/// Whether the compositor handed this program its connection
/// (`WAYLAND_SOCKET`: app_server starts the lock screen and the screen
/// saver so, to know which client each is). Read at start-up, before
/// the connection is made (which takes it out of the environment). Such
/// a connection can't be made again, by this program or a new one: where
/// another program re-executes (its binary upgraded, the compositor gone)
/// this one ends, and whoever started it starts it again if it is still
/// wanted (app_server, the lock screen while locked).
fn handed_connection() -> bool {
    static HANDED: OnceLock<bool> = OnceLock::new();
    *HANDED.get_or_init(|| std::env::var_os("WAYLAND_SOCKET").is_some_and(|s| !s.is_empty()))
}

/// Our own executable, to notice an upgrade replacing it.
struct Binary {
    path: PathBuf,
    id: Option<(u64, u64, SystemTime)>,
}

impl Binary {
    fn current() -> Binary {
        let path = std::env::current_exe().unwrap_or_default();
        let id = Self::identity(&path);
        Binary { path, id }
    }

    fn identity(path: &std::path::Path) -> Option<(u64, u64, SystemTime)> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        Some((m.dev(), m.ino(), m.modified().ok()?))
    }

    fn changed(&self) -> bool {
        let now = Self::identity(&self.path);
        now.is_some() && now != self.id
    }

    fn for_exec(&self) -> std::io::Result<Next> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let check = hooks().lock().unwrap_or_else(|e| e.into_inner()).check.clone();
        let Some(check) = check else { return Ok(Next { path: self.path.clone(), checked: None }) };
        let opened = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(&self.path);
        let (file, lock) = opened.and_then(|file| (check.check)(&file).map(|lock| (file, lock))).inspect_err(|e| {
            tracing::warn!("keeping the running version: {e}");
            (check.failed)();
        })?;
        // Both exec_self and exec_private resolve this path before
        // close-on-exec closes the file. Neither trusts a second lookup.
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        Ok(Next { path, checked: Some((file, lock, check)) })
    }
}

struct Next {
    path: PathBuf,
    checked: Option<(File, Option<File>, Arc<Check>)>,
}

impl Next {
    /// Replaces this process with the binary now on disk, handing it
    /// `state` (and, when the GPU device was lost, when that was), with
    /// the environment `env` changes (another display's: a move).
    fn exec_with(&self, state: Option<String>, gpu_lost: bool, protocol_errors: Option<u32>, env: Option<&olo_kit_base::moving::MoveTo>, reason: Option<UpgradeReason>) {
        let mut cmd = std::process::Command::new(&self.path);
        cmd.args(std::env::args_os().skip(1));
        olo_xdg::upgrade_env(&mut cmd);
        if let Some(env) = env {
            olo_kit_base::moving::apply(env, &mut cmd);
        }
        olo_kit_base::restore::hand_over(&mut cmd, state.as_deref());
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        if gpu_lost {
            cmd.env(GPU_LOST_ENV, now.as_secs().to_string());
        }
        if let Some(n) = protocol_errors {
            cmd.env(PROTOCOL_ENV, format!("{n}:{}", now.as_secs()));
        }
        tracing::info!(path = %self.path.display(), "re-executing");
        // What the app saved, and how its windows were left, is on disk
        // before it's replaced.
        crate::kept::write();
        olo_kit_base::store::flush();
        cmd.env_remove("OLO_UPGRADE_FD");
        let private = reason.and_then(|why| {
            let hook = hooks().lock().unwrap_or_else(|e| e.into_inner()).private.clone()?;
            (hook.prepare)(why, &self.path).map(|reader| (hook, reader))
        });
        let e = if let Some((hook, reader)) = private {
            let error = olo_xdg::exec_private(&mut cmd, reader.as_fd());
            drop(reader);
            (hook.failed)();
            error
        } else {
            olo_xdg::exec_self(&cmd)
        };
        if let Some((_, _, check)) = &self.checked {
            (check.failed)();
        }
        tracing::warn!(?e, "could not start the upgraded binary; carrying on");
    }
}

/// Listens for olo-session's signal and for the compositor going, in a
/// session.
pub(crate) fn init() {
    if std::env::var_os("OLO_SESSION").is_none() {
        return;
    }
    let mut fds = [0; 2];
    // SAFETY: a pipe, and a process-wide handler that only writes to it.
    let read = unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return;
        }
        PIPE.store(fds[1], Ordering::Relaxed);
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_signal as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGURG, &action, std::ptr::null_mut());
        std::fs::File::from_raw_fd(fds[0])
    };
    // The compositor gone: told down the same pipe, so what's done about
    // it is done on the watching thread, which may wait for the windows.
    olo_interface::on_compositor_lost(|| {
        let fd = PIPE.load(Ordering::Relaxed);
        if fd >= 0 {
            // SAFETY: a byte down our own pipe.
            unsafe { libc::write(fd, [LOST].as_ptr().cast(), 1) };
        }
    });
    let binary = Binary::current();
    // (A thread that sleeps in read(2) until a signal comes.)
    std::thread::Builder::new()
        .name("upgrade-watch".into())
        .spawn(move || {
            use std::io::Read as _;
            let mut read = read;
            let mut buf = [0u8; 16];
            loop {
                let n = match read.read(&mut buf) {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                if buf[..n].contains(&LOST) {
                    lost_compositor(&binary);
                    if hooks().lock().unwrap_or_else(|e| e.into_inner()).check.is_some() {
                        continue;
                    }
                    return;
                }
                if !binary.changed() {
                    continue;
                }
                if handed_connection() {
                    tracing::info!("upgraded: ending, to be started again by the compositor that handed this program its connection");
                    olo_interface::quit();
                    return;
                }
                wait_until_free();
                let Ok(next) = binary.for_exec() else { continue };
                next.exec_with(saved_state(), false, None, None, Some(UpgradeReason::Binary));
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Protocol errors counted in a row while each comes soon after the
    /// start before it; the third ends the app; one long after starts the
    /// count again.
    #[test]
    fn protocol_errors_in_a_row() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert_eq!(in_a_row(0, None, t), 1, "the first");
        assert_eq!(in_a_row(1, Some(t), t + Duration::from_secs(5)), 2);
        let third = in_a_row(2, Some(t), t + Duration::from_secs(5));
        assert!(third >= PROTOCOL_TRIES, "the third gives up");
        assert_eq!(in_a_row(2, Some(t), t + PROTOCOL_AGAIN + Duration::from_secs(1)), 1, "long after: counted afresh");
    }

    #[test]
    fn only_the_next_image_inherits_the_private_reader() {
        use std::{
            os::fd::{AsRawFd, OwnedFd},
            os::unix::net::UnixDatagram,
            process::Command,
        };
        const STAGE: &str = "OLO_TEST_RELOAD";
        const CASE: &str = "upgrade::tests::only_the_next_image_inherits_the_private_reader";
        let next = || {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", CASE, "--nocapture"]);
            cmd
        };
        match std::env::var(STAGE).as_deref() {
            Ok("old") => {
                let (sender, socket) = UnixDatagram::pair().unwrap();
                sender.send(b"sample").unwrap();
                socket.set_nonblocking(true).unwrap();
                let reader = OwnedFd::from(socket);
                let fd = reader.as_raw_fd();
                let mut missing = Command::new(std::env::temp_dir().join("missing"));
                missing.env(STAGE, "new");
                let error = olo_xdg::exec_private(&mut missing, reader.as_fd());
                assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
                // SAFETY: the reader stays alive through both attempts.
                assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, libc::FD_CLOEXEC);
                let mut cmd = next();
                cmd.env(STAGE, "new");
                panic!("could not replace the test process: {}", olo_xdg::exec_private(&mut cmd, reader.as_fd()));
            }
            Ok("new") => {
                let fd: i32 = std::env::var("OLO_UPGRADE_FD").expect("exec lost the private reader").parse().unwrap();
                let mut bytes = [0u8; 6];
                // SAFETY: recv writes at most the size of this buffer.
                let n = unsafe { libc::recv(fd, bytes.as_mut_ptr().cast(), bytes.len(), libc::MSG_DONTWAIT) };
                assert!(n == 6 && &bytes == b"sample", "exec lost the private reader");
                std::process::exit(42);
            }
            _ => {
                let dir = tempfile::tempdir().unwrap();
                let status = next()
                    .env_clear()
                    .env(STAGE, "old")
                    .env("HOME", dir.path())
                    .env("TMPDIR", dir.path())
                    .env("XDG_RUNTIME_DIR", dir.path())
                    .env("WAYLAND_DISPLAY", "sample")
                    .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/bus", dir.path().display()))
                    .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/none", dir.path().display()))
                    .status()
                    .unwrap();
                assert_eq!(status.code(), Some(42));
            }
        }
    }

    /// A package update can replace the file while the app saves.
    /// The image that passed the check still has to receive the state.
    #[test]
    fn a_checked_upgrade_uses_the_same_file_with_and_without_a_private_reader() {
        use std::os::unix::fs::symlink;
        const CASE: &str = "upgrade::tests::a_checked_upgrade_uses_the_same_file_with_and_without_a_private_reader";
        const CHILD: &str = "OLO_TEST_CHECKED_UPGRADE";
        let Ok(route) = std::env::var(CHILD) else {
            for route in ["ordinary", "private", "move", "gpu"] {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                let status = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", CASE, "--nocapture"])
                    .env_clear()
                    .env("HOME", root)
                    .env("TMPDIR", root)
                    .env("XDG_RUNTIME_DIR", root)
                    .env("XDG_CONFIG_HOME", root)
                    .env("XDG_STATE_HOME", root)
                    .env("CODEX_HOME", root.join("codex"))
                    .env("CLAUDE_CONFIG_DIR", root.join("claude"))
                    .env(CHILD, route)
                    .status()
                    .unwrap();
                assert_eq!(status.code(), Some(42), "{route} executed the replacement");
            }
            return;
        };
        let path = std::env::temp_dir().join("next");
        if path.exists() {
            assert_eq!(std::env::var_os("OLO_UPGRADE_FD").is_some(), route == "private");
            assert_eq!(std::env::var_os("OLO_TEST_MOVED").is_some(), route == "move");
            assert_eq!(std::env::var_os(GPU_LOST_ENV).is_some(), route == "gpu");
            std::process::exit(42);
        }
        symlink(std::env::current_exe().unwrap(), &path).unwrap();
        let binary = Binary { path: path.clone(), id: None };
        if route == "private" {
            on_upgrade_reader(|_, _| Some(std::fs::File::open("/dev/null").unwrap().into()), || {});
        }
        on_upgrade_check(|_| Err(std::io::Error::other("incompatible")), || {});
        assert!(binary.for_exec().is_err());
        on_upgrade_check(|_| Ok(None), || {});
        let binary = binary.for_exec().unwrap();
        let reason = matches!(route.as_str(), "ordinary" | "private").then_some(UpgradeReason::Binary);
        std::fs::remove_file(&path).unwrap();
        symlink("/bin/false", path).unwrap();
        let moved = (route == "move").then(|| olo_kit_base::moving::MoveTo { set: vec![("OLO_TEST_MOVED".into(), "yes".into())], ..Default::default() });
        binary.exec_with(None, route == "gpu", None, moved.as_ref(), reason);
        panic!("exec failed");
    }
}
