//! Mail with its window closed (issue #89). Closing the window closes
//! only the window: Mail runs on with none, listed in Deskbar
//! (`olo_kit::stay_resident`), while the session's service
//! (`olo-mail --service`) keeps the mail in step and tells of new mail.
//! Quit (Mail ▸ Quit, Deskbar's Quit) ends Mail and stops receiving mail
//! too: the service ends, and isn't started again at login until Mail is
//! opened again. (After logging out and in, the service runs and Mail
//! doesn't, unless Mail was quit.)

use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use olo_protocol::services::Ask;

/// The file in the store's folder that says Mail was quit: while it is
/// there, the service ends at once, saying it isn't wanted.
const QUIT_FILE: &str = "quit";

/// What the next main window opens with: the last one's place and
/// selection as it closed (or what an upgrade carried), as `Carried`.
static STATE: Mutex<Option<String>> = Mutex::new(None);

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

/// Whether Mail was quit, so its service isn't wanted.
pub fn was_quit(store: &Path) -> bool {
    quit_path(store).exists()
}

/// Mail quit: mail stops coming. The service watches the store's folder,
/// sees the file and ends, saying it isn't wanted, so the session doesn't
/// start it again, at this login or the next.
pub fn mail_off(store: &Path) {
    if let Err(e) = std::fs::write(quit_path(store), b"") {
        tracing::warn!("mail: the service couldn't be told Mail quit ({e})");
    }
}

/// Mail opened: mail comes again. Only after a Quit, which it undoes:
/// Mail opened after a Quit restarts the service, even one the person
/// had stopped in Preferences ▸ Services before quitting, as the Quit is
/// the later choice. (Restart, not Start: the old service may still be
/// on its way out after seeing `quit`.) Without a Quit, a service stopped
/// there stays stopped until the person starts it there or logs in again.
pub fn mail_on(store: &Path) {
    if std::fs::remove_file(quit_path(store)).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("mail-service-on".into()).spawn(|| {
        if let Err(e) = ask_session(Ask::Restart { program: "olo-mail".into() }) {
            tracing::info!("mail: the session couldn't start the service ({e}); the window keeps the mail in step itself");
        }
    });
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
