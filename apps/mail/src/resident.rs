//! Mail with its window closed (issue #89). Closing the window closes
//! only the window: Mail runs on with none, listed in Deskbar
//! (`olo_kit::stay_resident`), while the session's service
//! (`olo-mail --service`) keeps the mail in step and tells of new mail.
//! Quit (Mail ▸ Quit, Deskbar's Quit) ends Mail and stops receiving mail
//! too: the service ends, and isn't started again at login until Mail is
//! opened again. (After logging out and in, the service runs and Mail
//! doesn't, unless Mail was quit.)

use std::{
    io::{self, Read as _, Write as _},
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use olo_protocol::services::{Ask, Said};
use olo_sync::Mutex;

#[cfg(test)]
use std::sync::Arc;

/// The file in the store's folder that says Mail was quit: while it is
/// there, the service ends at once, saying it isn't wanted.
const QUIT_FILE: &str = "quit";

/// The file in the store's folder that carries a Restart owed to Mail
/// across process replacement: written before the quit marker is removed
/// and cleared once Session has answered (or the marker is restored on a
/// failure).
const RESTART_FILE: &str = "restart";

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
pub(crate) fn finish_quit_failure(store: &Path) -> bool {
    let cleared_open = {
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
            Some(d.generation)
        } else {
            None
        }
    };
    if let Some(generation) = cleared_open {
        spawn_open_worker(store.to_path_buf(), generation);
    }
    true
}

#[cfg(test)]
static OPEN_WORKER_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static OPEN_BEFORE_ASK_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static OPEN_BEFORE_CLEAR_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static OPEN_WORKER_DONE: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static OPEN_WORKER_DONE_EACH: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);
#[cfg(test)]
static QUIT_WORKER_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(test)]
static QUIT_FAIL_FOR_TESTS: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static QUIT_SPAWN_FAIL_FOR_TESTS: AtomicBool = AtomicBool::new(false);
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
pub(crate) fn set_open_before_clear_hook(hook: impl FnOnce() + Send + 'static) {
    *OPEN_BEFORE_CLEAR_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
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
pub(crate) fn fail_next_quit_for_tests(spawn: bool) {
    if spawn {
        QUIT_SPAWN_FAIL_FOR_TESTS.store(true, Ordering::Release);
    } else {
        QUIT_FAIL_FOR_TESTS.store(true, Ordering::Release);
    }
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

/// The file that carries an owed Restart across process replacement.
pub(crate) fn restart_path(store: &Path) -> PathBuf {
    store.join(RESTART_FILE)
}

/// Whether a marker file is there as a regular file; only NotFound means
/// absent, everything else (including a non-regular name) an error.
fn marked_at(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "the marker is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether Mail was quit, so its service isn't wanted. Only a missing
/// marker means not quit: a marker that is there but isn't a regular
/// file, or one that can't be looked at, is an error rather than taken
/// for absent (the service must not keep syncing because it couldn't
/// tell).
pub fn was_quit(store: &Path) -> io::Result<bool> {
    marked_at(&quit_path(store))
}

/// Whether a Restart is owed (carried across process replacement).
pub(crate) fn restart_marked(store: &Path) -> io::Result<bool> {
    marked_at(&restart_path(store))
}

/// Publishes a private regular marker (0600), created without following a
/// link, synced, then put in place atomically by rename.
fn publish_file(store: &Path, name: &str) -> io::Result<()> {
    // (A store not made yet, as before accounts or service: this mail is
    // the only thing using it; its folder is this person's alone.)
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(store)?;
    let temp = loop {
        let n = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = store.join(format!(".{name}.{}.{n}.tmp", std::process::id()));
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
    if let Err(e) = std::fs::rename(&temp, store.join(name)) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    if let Ok(dir) = std::fs::File::open(store) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Publishes the quit marker: a private regular file (0600), created
/// without following a link at its name, written and synced, then put in
/// place atomically as `quit`. A link planted at `quit` is replaced, never
/// written through.
pub fn mail_off(store: &Path) -> io::Result<()> {
    #[cfg(test)]
    run_hook(&MARKER_WRITE_HOOK);
    publish_file(store, QUIT_FILE)
}

fn mark_restart(store: &Path) -> io::Result<()> {
    publish_file(store, RESTART_FILE)
}

fn clear_restart(store: &Path) -> io::Result<()> {
    match std::fs::remove_file(restart_path(store)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Mail opened: mail comes again. After a Quit it asks Session for a
/// conditional restart: a service that ended NotWanted (Mail quit) or is
/// still on its way out is restarted, while one Stopped as the person
/// asked in Preferences ▸ Services is left alone. An older Session that
/// rejects the conditional ask gets no automatic unconditional Restart
/// (the open Mail window keeps syncing; a compatible Session or an
/// explicit Start recovers the background service). If the restart
/// worker cannot be started or cannot reach the session,
/// the marker is kept (or put back) so the next time Mail opens tries
/// again. The decision is taken here, before the worker starts, and a
/// delayed reply is rechecked against the Open generation: a worker from
/// an older decision never deletes a newer marker, clears a newer
/// generation's intent, or asks Session after a newer Quit.
pub fn mail_on(store: &Path) {
    let generation = begin(Want::Open);
    spawn_open_worker(store.to_path_buf(), generation);
}

/// Runs an Open worker for `generation`: it reconciles the marker and
/// Session for this Open (removing a marker or finishing a Restart owed
/// by an interrupted Open). If the thread can't start, the decision stays
/// Open (a later open can try).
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
/// neither lock is DECISIONS. The restart intent is written before the
/// marker is removed so a replacement process finishes the Restart.
fn reopen_ticket(store: &Path, generation: u64) {
    let supported = {
        let _marker = MARKER_IO.lock().unwrap_or_else(|e| e.into_inner());
        let allowed = {
            let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
            current(&d, generation, Want::Open)
        };
        if !allowed {
            return;
        }
        let was_marker = match was_quit(store) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("mail: whether Mail was quit couldn't be told ({e}); the service stays off");
                return;
            }
        };
        if was_marker {
            if let Err(e) = mark_restart(store) {
                tracing::warn!("mail: the restart intent couldn't be kept ({e}); the service stays off until the next open");
                return;
            }
            match std::fs::remove_file(quit_path(store)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    tracing::warn!("mail: the quit marker couldn't be cleared ({e}); the service stays off until Mail can be opened cleanly");
                    let _ = clear_restart(store);
                    return;
                }
            }
            true
        } else {
            match restart_marked(store) {
                Ok(marked) => {
                    let mem = {
                        let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                        d.restart_owed
                    };
                    marked || mem
                }
                Err(e) => {
                    tracing::warn!("mail: the restart intent couldn't be read ({e}); the service stays off");
                    return;
                }
            }
        }
    };
    if supported {
        let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
        d.restart_owed = true;
    } else {
        return;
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
    let outcome: io::Result<bool> = (|| {
        match ask_session(Ask::RestartIfWanted { program: "olo-mail".into() }) {
            Ok(Said::Services { .. }) => Ok(true),
            Ok(_) => Err(io::Error::other("the session didn't answer the conditional restart")),
            Err(e) if older_session(&e) => {
                // (An older session doesn't know the conditional restart
                // and can't check Stopped atomically with Restart: never
                // send an unconditional automatic Restart. Treat the
                // reconciliation as settled so the marker and intent are
                // cleared; the open Mail window keeps syncing and a
                // compatible Session or an explicit Start recovers the
                // service.)
                Ok(false)
            }
            Err(e) => Err(e),
        }
    })();
    // (A delayed reply only changes state while this Open is still the
    // current decision; a newer Quit or Open keeps its own intent/debt.)
    let still_open = {
        let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
        current(&d, generation, Want::Open)
    };
    if !still_open {
        return;
    }
    match outcome {
        Ok(_) => {
            #[cfg(test)]
            run_hook(&OPEN_BEFORE_CLEAR_HOOK);
            let _marker = MARKER_IO.lock().unwrap_or_else(|e| e.into_inner());
            let still_open = {
                let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                current(&d, generation, Want::Open)
            };
            if !still_open {
                return;
            }
            if let Err(e) = clear_restart(store) {
                tracing::warn!("mail: the restart intent couldn't be cleared ({e})");
            }
            let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
            if current(&d, generation, Want::Open) {
                d.restart_owed = false;
            }
        }
        Err(e) => {
            tracing::info!("mail: the session couldn't start the service ({e}); the window keeps the mail in step itself");
            // Restore the marker only while this Open is still current; a
            // newer Quit's marker must not be overwritten, a newer Open
            // keeps the debt, and a newer Open's removal isn't undone.
            let _marker = MARKER_IO.lock().unwrap_or_else(|e| e.into_inner());
            let restore = {
                let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                current(&d, generation, Want::Open)
            };
            if restore {
                match mail_off(store) {
                    Ok(()) => {
                        if let Err(e) = clear_restart(store) {
                            tracing::warn!("mail: the restart intent couldn't be cleared ({e})");
                        }
                        let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                        if current(&d, generation, Want::Open) {
                            d.restart_owed = false;
                        }
                    }
                    Err(put) => tracing::warn!("mail: the quit marker couldn't be kept for the next open ({put})"),
                }
            }
        }
    }
}

/// Mail stays after a successful Quit because a launch arrived while it
/// was pending: begins a new Open decision (clears the pending state and
/// starts the Open worker that removes the quit marker and asks Session
/// for Restart).
pub(crate) fn reopen_after_quit(store: &Path) {
    let generation = begin(Want::Open);
    spawn_open_worker(store.to_path_buf(), generation);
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
    let worker_store = store.clone();
    #[cfg(test)]
    let fail_spawn = QUIT_SPAWN_FAIL_FOR_TESTS.swap(false, Ordering::AcqRel);
    #[cfg(not(test))]
    let fail_spawn = false;
    let started = if fail_spawn {
        Err(io::Error::other("forced test spawn failure"))
    } else {
        std::thread::Builder::new().name("mail-quit".into()).spawn(move || {
            #[cfg(test)]
            run_hook(&QUIT_WORKER_HOOK);
            #[cfg(test)]
            let forced_fail = QUIT_FAIL_FOR_TESTS.swap(false, Ordering::AcqRel);
            #[cfg(not(test))]
            let forced_fail = false;
            let result = if forced_fail {
                Err("forced test failure".to_owned())
            } else {
                // (Marker filesystem work is serialized with Open's marker
                // work here, not by the decision lock the looper reads; the
                // looper's lock-free pending flag never waits for it.)
                let _marker = MARKER_IO.lock().unwrap_or_else(|e| e.into_inner());
                let current_quit = {
                    let d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                    current(&d, generation, Want::Quit)
                };
                if current_quit {
                    mail_off(&worker_store).map_err(|e| e.to_string())
                } else {
                    // A newer action cancelled this Quit (Mail opened again):
                    // its Open worker reconciles the marker and service.
                    Err(olo_kit::words::tr("another action replaced the quit").to_owned())
                }
            };
            let reconcile = {
                let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                if d.generation == generation && result.is_err() {
                    d.quit_worker = false;
                    d.want = Some(Want::Open);
                    QUIT_PENDING.store(false, Ordering::Release);
                    Some(d.generation)
                } else {
                    None
                }
            };
            if let Some(generation) = reconcile {
                spawn_open_worker(worker_store.clone(), generation);
            }
            #[cfg(test)]
            run_hook(&QUIT_BEFORE_RESULT_HOOK);
            after(result)
        })
    };
    match started {
        Ok(_) => Ok(true),
        Err(e) => {
            let reconcile = {
                let mut d = DECISIONS.lock().unwrap_or_else(|e| e.into_inner());
                if d.generation == generation {
                    d.quit_worker = false;
                    d.want = Some(Want::Open);
                    QUIT_PENDING.store(false, Ordering::Release);
                    Some(d.generation)
                } else {
                    None
                }
            };
            if let Some(generation) = reconcile {
                spawn_open_worker(store.clone(), generation);
            }
            Err(e)
        }
    }
}

/// One request to the session's services socket, with connect, write and
/// read sharing one monotonic SESSION_TIMEOUT deadline and a bounded reply
/// length, so a stalled or chatty socket can't hold ASK_IO across
/// reconciliation or upgrade waits.
fn ask_session(ask: Ask) -> io::Result<Said> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let deadline = Instant::now() + SESSION_TIMEOUT;
    let mut stream = connect_session(&olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name()), deadline)?;
    let mut line = serde_json::to_vec(&ask).map_err(io::Error::other)?;
    line.push(b'\n');
    let mut at = 0;
    while at < line.len() {
        let left = remaining(deadline)?;
        stream.set_write_timeout(Some(left))?;
        match stream.write(&line[at..]) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "the session's socket took no request")),
            Ok(n) => at += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    const MOST_REPLY: usize = 256 * 1024;
    let mut reply = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let left = remaining(deadline)?;
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the session closed before answering"));
            }
            Ok(n) => {
                reply.extend_from_slice(&chunk[..n]);
                if let Some(pos) = reply.iter().position(|&b| b == b'\n') {
                    if pos + 1 > MOST_REPLY {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "the session's reply is too long"));
                    }
                    reply.truncate(pos);
                    break;
                }
                if reply.len() > MOST_REPLY {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "the session's reply is too long"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let reply = String::from_utf8(reply).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    match serde_json::from_str(&reply).map_err(io::Error::other)? {
        Said::Error { message } => Err(io::Error::other(message)),
        said => Ok(said),
    }
}

#[cfg(test)]
pub(crate) fn ask_session_for_test(ask: Ask) -> io::Result<Said> {
    ask_session(ask)
}

/// How long one whole transaction with the session's services socket may
/// take (connect, request write and reply read together).
const SESSION_TIMEOUT: Duration = Duration::from_secs(10);

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "the session's socket transaction timed out"))
}

/// Whether an error from the session says it doesn't know the conditional
/// restart request (a session from before it).
fn older_session(e: &io::Error) -> bool {
    let message = e.to_string();
    message.contains("not a request") || message.contains("unknown variant")
}

/// Connects to a unix socket within `deadline` (connect itself can stall).
fn connect_session(path: &Path, deadline: Instant) -> io::Result<std::os::unix::net::UnixStream> {
    use std::os::{
        fd::{AsRawFd as _, FromRawFd as _},
        unix::{ffi::OsStrExt as _, net::UnixStream},
    };
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() >= 108 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the session's socket path is too long"));
    }
    // SAFETY: socket syscall; a valid descriptor is owned by `stream` below.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd came from socket above and is closed on drop.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as _;
    for (dst, src) in addr.sun_path.iter_mut().zip(bytes) {
        *dst = *src as libc::c_char;
    }
    let len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1) as libc::socklen_t;
    // SAFETY: addr is initialized and terminated in sun_path.
    let r = unsafe { libc::connect(fd, (&raw const addr).cast(), len) };
    if r == 0 {
        stream.set_nonblocking(false)?;
        return Ok(stream);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() != Some(libc::EINPROGRESS) && e.raw_os_error() != Some(libc::EAGAIN) {
        return Err(e);
    }
    loop {
        let wait = remaining(deadline)?.as_millis().min(i32::MAX as u128) as i32;
        let mut p = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
        // SAFETY: polling our own descriptor with a nonzero timeout.
        let ready = unsafe { libc::poll(&raw mut p, 1, wait) };
        if ready < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if ready == 0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the session's socket didn't connect in time"));
        }
        let mut error = 0;
        let mut len = std::mem::size_of::<i32>() as libc::socklen_t;
        // SAFETY: getsockopt writes one int into `error`.
        let got = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ERROR, (&raw mut error).cast(), &mut len) };
        if got != 0 {
            return Err(io::Error::last_os_error());
        }
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        stream.set_nonblocking(false)?;
        return Ok(stream);
    }
}
