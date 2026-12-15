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
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

use olo_protocol::services::Ask;
use olo_sync::Mutex;

/// The file in the store's folder that says Mail was quit: while it is
/// there, the service ends at once, saying it isn't wanted.
const QUIT_FILE: &str = "quit";

/// What the next main window opens with: the last one's place and
/// selection as it closed (or what an upgrade carried), as `Carried`.
static STATE: Mutex<Option<String>> = Mutex::new(None);

/// Names the temporary files of a marker being published.
static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
/// so the next time Mail opens tries again.
pub fn mail_on(store: &Path) {
    let store = store.to_path_buf();
    let started = std::thread::Builder::new().name("mail-service-on".into()).spawn(move || reopen(&store));
    if let Err(e) = started {
        tracing::warn!("mail: the service's restart worker couldn't start ({e}); the next open will try again");
    }
}

/// Another thread: clears the quit marker and asks the session to restart
/// the service, keeping the marker if the session couldn't be asked.
pub(crate) fn reopen(store: &Path) {
    match std::fs::remove_file(quit_path(store)) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!("mail: the quit marker couldn't be cleared ({e}); the service stays off until Mail can be opened cleanly");
            return;
        }
    }
    if let Err(e) = ask_session(Ask::Restart { program: "olo-mail".into() }) {
        tracing::info!("mail: the session couldn't start the service ({e}); the window keeps the mail in step itself");
        if let Err(put) = mail_off(store) {
            tracing::warn!("mail: the quit marker couldn't be kept for the next open ({put})");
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
