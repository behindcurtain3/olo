//! Mail with its window closed (issue #89). Closing the window closes
//! only the window: Mail runs on with none, listed in Deskbar
//! (`olo_kit::stay_resident`), while the session's service
//! (`olo-mail --service`) keeps the mail in step and tells of new mail.
//! Quit (Mail ▸ Quit, Deskbar's Quit) ends Mail and stops receiving mail
//! too: the service ends, and isn't started again at login until Mail is
//! opened again. (After logging out and in, the service runs and Mail
//! doesn't, unless Mail was quit.)

use std::{
    io::{self, BufRead, BufReader, Write as _},
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use olo_protocol::services::Ask;
use olo_sync::Mutex;

#[cfg(test)]
use std::sync::Arc;

/// The file in the store's folder that says Mail was quit: while it is
/// there, the service ends at once, saying it isn't wanted.
const QUIT_FILE: &str = "quit";

/// What the next main window opens with: the last one's place and
/// selection as it closed (or what an upgrade carried), as `Carried`.
static STATE: Mutex<Option<String>> = Mutex::new(None);

/// Names the temporary files of a marker being published.
static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What Mail last asked of its service: a serial number for every
/// decision, so a worker from an older decision never undoes a newer one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    Open,
    Quit,
}

struct Decisions {
    generation: u64,
    want: Option<Want>,
    /// A Quit worker has been started for the current Quit intent.
    quit_worker: bool,
    /// A service Restart is owed to the current Open: a marker was
    /// removed (or an Open was interrupted before asking Session), so
    /// the Open decision must ask Session or restore the marker on failure.
    restart_owed: bool,
}

static DECISIONS: Mutex<Decisions> = Mutex::new(Decisions { generation: 0, want: None, quit_worker: false, restart_owed: false });

/// Read without any lock by the app's looper (launch gating, Compose,
/// sends, upgrade waits); written under the short DECISIONS lock.
static QUIT_PENDING: AtomicBool = AtomicBool::new(false);

/// Serializes the filesystem marker writes (never held by the looper,
/// and never the decision lock: the lock-free pending flag stays free).
static MARKER_IO: Mutex<()> = Mutex::new(());

/// Serializes Session Restart asks between Open workers (never held by
/// the looper, never the decision lock).
static ASK_IO: Mutex<()> = Mutex::new(());

fn begin(want: Want) -> u64 {
    let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
    if want == Want::Open {
        // (A newer Open replaces a pending Quit: the exit is cancelled
        // and this worker reconciles the service state.)
        QUIT_PENDING.store(false, Ordering::Release);
        d.quit_worker = false;
    }
    d.generation += 1;
    d.want = Some(want);
    d.generation
}

fn current(d: &Decisions, generation: u64, want: Want) -> bool {
    d.generation == generation && d.want == Some(want)
}

/// Whether a Quit of the app is pending, from the moment Quit is
/// requested until it succeeds, is cancelled or fails: launches,
/// Compose, sends and upgrades wait for its result. Lock-free, so the
/// looper never waits for the marker's filesystem work.
pub(crate) fn quit_pending() -> bool {
    QUIT_PENDING.load(Ordering::Acquire)
}

/// Marks the app's Quit intent as pending now (before composers or a
/// send finish and a worker starts), and takes a decision generation.
pub(crate) fn request_quit() {
    let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
    if d.want == Some(Want::Quit) && QUIT_PENDING.load(Ordering::Acquire) {
        return;
    }
    d.generation += 1;
    d.want = Some(Want::Quit);
    QUIT_PENDING.store(true, Ordering::Release);
}

/// Clears a Quit that was only requested (its worker not started yet),
/// as a composer's save prompt or a failed send cancels it, and starts an
/// Open worker for the new Open generation so a marker still left or a
/// Restart owed by an interrupted Open is reconciled. Returns whether the
/// pending intent was cleared.
pub(crate) fn cancel_quit(store: &Path) -> bool {
    let generation = {
        let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
        if d.quit_worker {
            return false;
        }
        if !QUIT_PENDING.swap(false, Ordering::AcqRel) {
            return false;
        }
        d.generation += 1;
        d.want = Some(Want::Open);
        d.generation
    };
    spawn_open_worker(store.to_path_buf(), generation);
    true
}

/// Clears a pending Quit that has no worker after a failed Quit worker
/// delivered its error, if a late Quit command slipped in after the
/// worker cleared its own state but before its result reached the
/// looper. A genuinely newer Quit worker is left alone. Returns whether a
/// stale pending flag was cleared.
pub(crate) fn finish_quit_failure() -> bool {
    let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
    if d.quit_worker {
        return false;
    }
    if !QUIT_PENDING.swap(false, Ordering::AcqRel) {
        return false;
    }
    if d.want == Some(Want::Quit) {
        d.generation += 1;
        d.want = Some(Want::Open);
    }
    true
}

#[cfg(test)]
static OPEN_WORKER_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static OPEN_BEFORE_ASK_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static OPEN_WORKER_DONE: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static OPEN_WORKER_DONE_EACH: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);
#[cfg(test)]
static QUIT_WORKER_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static QUIT_BEFORE_RESULT_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static MARKER_WRITE_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_open_worker_hook(hook: impl FnOnce() + Send + 'static) {
    *OPEN_WORKER_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
}

#[cfg(test)]
pub(crate) fn set_open_worker_done_each_hook(hook: impl Fn() + Send + Sync + 'static) {
    *OPEN_WORKER_DONE_EACH.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
}

#[cfg(test)]
fn run_done_each() {
    let hook = OPEN_WORKER_DONE_EACH.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
pub(crate) fn set_open_before_ask_hook(hook: impl FnOnce() + Send + 'static) {
    *OPEN_BEFORE_ASK_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
}

#[cfg(test)]
pub(crate) fn set_open_worker_done_hook(hook: impl FnOnce() + Send + 'static) {
    *OPEN_WORKER_DONE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
}

#[cfg(test)]
pub(crate) fn set_quit_worker_hook(hook: impl FnOnce() + Send + 'static) {
    *QUIT_WORKER_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
}

#[cfg(test)]
pub(crate) fn set_quit_before_result_hook(hook: impl FnOnce() + Send + 'static) {
    *QUIT_BEFORE_RESULT_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
}

#[cfg(test)]
pub(crate) fn set_marker_write_hook(hook: impl FnOnce() + Send + 'static) {
    *MARKER_WRITE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
}

#[cfg(test)]
fn run_hook(hook: &Mutex<Option<Box<dyn FnOnce() + Send>>>) {
    let f = hook.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(f) = f {
        f();
    }
}

/// Keep `state` for the next main window.
pub fn keep(state: String) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
}

/// What the next main window opens with, taken.
pub fn take() -> Option<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// What the next main window would open with (an upgrade with no window
/// open carries it).
pub fn peek() -> Option<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The file the service watches for a quit.
pub fn quit_path(store: &Path) -> PathBuf {
    store.join(QUIT_FILE)
}

/// Whether Mail was quit, so its service isn't wanted. Only a missing
/// marker means not quit: a marker that is there but isn't a regular
/// file, or one that can't be looked at, is an error rather than taken
/// for absent (the service must not keep syncing because it couldn't
/// tell).
pub fn was_quit(store: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(quit_path(store)) {
        Ok(meta) if meta.file_type().is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "the quit marker is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Publishes the quit marker: a private regular file (0600), created
/// without following a link at its name, written and synced, then put in
/// place atomically as `quit`. A link planted at `quit` is replaced, never
/// written through.
pub fn mail_off(store: &Path) -> io::Result<()> {
    #[cfg(test)]
    run_hook(&MARKER_WRITE_HOOK);
    // (A store not made yet, as before accounts or service: this mail is
    // the only thing using it; its folder is this person's alone.)
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(store)?;
    let temp = loop {
        let n = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = store.join(format!(".{QUIT_FILE}.{}.{n}.tmp", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(b"").and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(e);
                }
                break path;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    if let Err(e) = std::fs::rename(&temp, quit_path(store)) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    if let Ok(dir) = std::fs::File::open(store) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Mail opened: mail comes again. Only after a Quit, which it undoes:
/// Mail opened after a Quit restarts the service, even one the person
/// had stopped in Preferences ▸ Services before quitting, as the Quit is
/// the later choice. (Restart, not Start: the old service may still be
/// on its way out after seeing `quit`.) If the restart worker cannot be
/// started or cannot reach the session, the marker is kept (or put back)
/// so the next time Mail opens tries again. The decision is taken here,
/// before the worker starts, so a Quit decided while the worker waits
/// makes it obsolete: it never deletes the newer marker or asks Session
/// to restart.
pub fn mail_on(store: &Path) {
    let generation = begin(Want::Open);
    spawn_open_worker(store.to_path_buf(), generation);
}

/// Runs an Open worker for `generation`: it reconciles the marker and
/// Session for this Open (removing a marker or finishing a Restart owed
/// by an interrupted Open). On an older progress log entry that can't
/// spawn, the decision stays Open (a later open can try).
fn spawn_open_worker(store: PathBuf, generation: u64) {
    let started = std::thread::Builder::new().name("mail-service-on".into()).spawn(move || {
        #[cfg(test)]
        run_hook(&OPEN_WORKER_HOOK);
        reopen_ticket(&store, generation);
        #[cfg(test)]
        run_hook(&OPEN_WORKER_DONE);
        #[cfg(test)]
        run_done_each();
    });
    if let Err(e) = started {
        tracing::warn!("mail: the service's restart worker couldn't start ({e}); the next open will try again");
    }
}

/// Once, in a test's thread: opens the service as Mail opening would.
#[cfg(test)]
pub(crate) fn reopen(store: &Path) {
    let generation = begin(Want::Open);
    reopen_ticket(store, generation);
}

/// Clears the quit marker and asks the session to restart the service for
/// the Open decision `generation`, keeping the marker if the session
/// couldn't be asked (and a newer decision hasn't replaced this one). The
/// decision lock is only taken for short checks; the marker filesystem
/// work is under MARKER_IO, Session asks are serialized under ASK_IO, and
/// neither lock is DECISIONS.
fn reopen_ticket(store: &Path, generation: u64) {
    {
        let _marker = MARKER_IO.lock().unwrap_or_else(|e| e.into_inner());
        let allowed = {
            let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
            current(&d, generation, Want::Open)
        };
        if !allowed {
            return;
        }
        match std::fs::remove_file(quit_path(store)) {
            Ok(()) => {
                // (The marker said the service was off: the Open owes a
                // Restart now, even if a newer Quit replaces this Open.)
                let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                d.restart_owed = true;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!("mail: the quit marker couldn't be cleared ({e}); the service stays off until Mail can be opened cleanly");
                return;
            }
        }
    }
    #[cfg(test)]
    run_hook(&OPEN_BEFORE_ASK_HOOK);
    // (Serializes Restart asks: only one Open worker asks at a time, and
    // a newer Open checks the debt again after getting the turn.)
    let _ask = ASK_IO.lock().unwrap_or_else(|e| e.into_inner());
    let ask = {
        let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
        current(&d, generation, Want::Open) && d.restart_owed
    };
    if !ask {
        return;
    }
    if let Err(e) = ask_session(Ask::Restart { program: "olo-mail".into() }) {
        tracing::info!("mail: the session couldn't start the service ({e}); the window keeps the mail in step itself");
        // Restore the marker only while this Open is still current; a
        // newer Quit's marker must not be overwritten, a newer Open keeps
        // the debt, and a newer Open's removal isn't undone.
        let _marker = MARKER_IO.lock().unwrap_or_else(|e| e.into_inner());
        let restore = {
            let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
            current(&d, generation, Want::Open)
        };
        if restore {
            match mail_off(store) {
                Ok(()) => {
                    let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                    if current(&d, generation, Want::Open) {
                        d.restart_owed = false;
                    }
                }
                Err(put) => tracing::warn!("mail: the quit marker couldn't be kept for the next open ({put})"),
            }
        }
    } else {
        let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
        // (The service has been told to come back; no Restart is owed.)
        d.restart_owed = false;
    }
}

/// Starts Mail's one pending Quit, if none is pending. Blocks the marker
/// write on a worker and calls `after` with Ok (Mail should end) or Err
/// (stays open, with why). Returns Ok(true) when started, Ok(false) when
/// a Quit worker is already pending (no second worker), or the spawn
/// error.
pub(crate) fn start_quit(store: &Path, after: impl FnOnce(Result<(), String>) + Send + 'static) -> io::Result<bool> {
    let store = store.to_path_buf();
    let generation = {
        let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
        if d.quit_worker && d.want == Some(Want::Quit) {
            return Ok(false);
        }
        if !(d.want == Some(Want::Quit) && QUIT_PENDING.load(Ordering::Acquire)) {
            d.generation += 1;
            d.want = Some(Want::Quit);
            QUIT_PENDING.store(true, Ordering::Release);
        }
        d.quit_worker = true;
        d.generation
    };
    let started = std::thread::Builder::new().name("mail-quit".into()).spawn(move || {
        #[cfg(test)]
        run_hook(&QUIT_WORKER_HOOK);
        let result = {
            // (Marker filesystem work is serialized with Open's marker
            // work here, not by the decision lock the looper reads; the
            // looper's lock-free pending flag never waits for it.)
            let _marker = MARKER_IO.lock().unwrap_or_else(|e| e.into_inner());
            let current_quit = {
                let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                current(&d, generation, Want::Quit)
            };
            if current_quit {
                mail_off(&store).map_err(|e| e.to_string())
            } else {
                // A newer action cancelled this Quit (Mail opened again):
                // its Open worker reconciles the marker and service.
                Err(olo_kit::words::tr("another action replaced the quit").to_owned())
            }
        };
        let owed = {
            let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
            if d.generation == generation && result.is_err() {
                d.quit_worker = false;
                d.want = Some(Want::Open);
                QUIT_PENDING.store(false, Ordering::Release);
                d.restart_owed.then_some(d.generation)
            } else {
                None
            }
        };
        if let Some(generation) = owed {
            spawn_open_worker(store.clone(), generation);
        }
        #[cfg(test)]
        run_hook(&QUIT_BEFORE_RESULT_HOOK);
        after(result)
    });
    match started {
        Ok(_) => Ok(true),
        Err(e) => {
            let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
            if d.generation == generation {
                d.quit_worker = false;
                d.want = Some(Want::Open);
                QUIT_PENDING.store(false, Ordering::Release);
            }
            Err(e)
        }
    }
}

/// One request to the session's services socket.
fn ask_session(ask: Ask) -> std::io::Result<()> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let mut stream = std::os::unix::net::UnixStream::connect(olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name()))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut line = serde_json::to_vec(&ask).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    match serde_json::from_str(&reply).map_err(std::io::Error::other)? {
        olo_protocol::services::Said::Error { message } => Err(std::io::Error::other(message)),
        olo_protocol::services::Said::Services { .. } => Ok(()),
    }
}
