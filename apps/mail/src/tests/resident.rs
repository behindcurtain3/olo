//! Mail asks the session to bring its service back after a Quit. Its old
//! service may still be on its way out, so the request is Restart, not
//! Start: a Start while the old process is still there does nothing, and
//! the session then marks the service not wanted when that process ends.
//! The quit marker is a private regular file put in place atomically, and
//! a failed restart keeps it for the next open.

use std::{
    io::{BufRead, BufReader, Read as _, Write as _},
    os::unix::{
        fs::{PermissionsExt as _, symlink},
        net::UnixListener,
    },
    process::{Command, Output, Stdio},
    time::Duration,
};

const HANG_GUARD: Duration = Duration::from_secs(75);

/// A child test process, waited for at most `HANG_GUARD`, its output read
/// on threads so a chatty child cannot block on a full pipe, and killed
/// and reaped if it overruns.
fn run_bounded(mut cmd: Command) -> Output {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let pid = child.id() as i32;
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        out.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        err.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let (wait_tx, wait_rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let _ = wait_tx.send(child.wait());
    });
    let status = match wait_rx.recv_timeout(HANG_GUARD) {
        Ok(result) => result.unwrap(),
        Err(_) => {
            // SAFETY: the child is ours and has not been reaped.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            let _ = wait_rx.recv_timeout(HANG_GUARD);
            panic!("the child test process did not end within {HANG_GUARD:?}");
        }
    };
    waiter.join().unwrap();
    Output { status, stdout: out_reader.join().unwrap(), stderr: err_reader.join().unwrap() }
}

/// Wait for a connection to `listener` at most `HANG_GUARD`, then take it.
fn accept_within(listener: &UnixListener) -> std::os::unix::net::UnixStream {
    use std::os::fd::AsRawFd;
    let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let ms = HANG_GUARD.as_millis().min(i32::MAX as u128) as i32;
    let ready = unsafe { libc::poll(&raw mut p, 1, ms) };
    assert_eq!(ready, 1, "the window never asked the session for its service within {HANG_GUARD:?}");
    listener.accept().unwrap().0
}

#[test]
fn opening_mail_after_quit_restarts_the_service() {
    const CASE: &str = "OLO_MAIL_RESIDENT_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-resident-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::opening_mail_after_quit_restarts_the_service", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(cmd);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "opening Mail after Quit asked the session the wrong thing: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let listener = UnixListener::bind(olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name())).unwrap();
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the quit marker could not be written");
    crate::resident::mail_on(&store);

    let mut stream = accept_within(&listener);
    stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let ask: olo_protocol::services::Ask = serde_json::from_str(line.trim()).unwrap();
    stream.write_all(b"{\"type\":\"services\",\"services\":[]}\n").unwrap();
    assert_eq!(ask, olo_protocol::services::Ask::Restart { program: "olo-mail".into() });
}

/// The marker is a private regular file (0600), put in place atomically:
/// a link left at its name is replaced, never written through, and a
/// marker that is there but isn't a regular file, or can't be told, is
/// an error rather than taken for absent.
#[test]
fn the_quit_marker_is_private_regular_and_atomic() {
    let dir = crate::test_dir::new("mail-marker-");
    let store = dir.path();
    let victim = store.join("victim");
    std::fs::write(&victim, b"keep").unwrap();
    symlink("victim", store.join("quit")).unwrap();
    crate::resident::mail_off(store).expect("the marker could not be published");
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep", "the marker followed the link at its name");
    let meta = std::fs::symlink_metadata(crate::resident::quit_path(store)).unwrap();
    assert!(meta.file_type().is_file() && !meta.file_type().is_symlink(), "the marker isn't a regular file");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600, "the marker isn't private");
    assert!(crate::resident::was_quit(store).unwrap(), "the published marker doesn't say Mail quit");

    let other = crate::test_dir::new("mail-marker-bad-");
    symlink("missing", other.path().join("quit")).unwrap();
    assert!(crate::resident::was_quit(other.path()).is_err(), "a dangling link was taken for no quit marker");
    let third = crate::test_dir::new("mail-marker-dir-");
    std::fs::create_dir(third.path().join("quit")).unwrap();
    assert!(crate::resident::was_quit(third.path()).is_err(), "a directory at the marker was taken for no quit marker");
    assert!(crate::resident::mail_off(third.path()).is_err(), "the marker replaced a directory");
    assert!(!std::fs::read_dir(third.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".quit.")), "a failed marker left a temporary file");
}

/// When the session cannot be asked to restart the service on reopen, the
/// quit marker is put back so the next open tries again (and then, with
/// the session there, succeeds).
#[test]
fn a_failed_restart_keeps_the_marker_for_the_next_open() {
    const CASE: &str = "OLO_MAIL_RESTART_RETRY_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-retry-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_failed_restart_keeps_the_marker_for_the_next_open", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "a failed restart lost the quit marker: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the quit marker could not be written");
    // No session socket here: the restart fails and the marker returns.
    crate::resident::reopen(&store);
    assert!(crate::resident::was_quit(&store).unwrap(), "a failed restart lost the quit marker");

    let path = olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name());
    let listener = UnixListener::bind(&path).unwrap();
    let asked = std::thread::spawn(move || {
        let mut stream = accept_within(&listener);
        stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
        let ask: olo_protocol::services::Ask = serde_json::from_str(line.trim()).unwrap();
        stream.write_all(b"{\"type\":\"services\",\"services\":[]}\n").unwrap();
        ask
    });
    crate::resident::reopen(&store);
    assert_eq!(asked.join().unwrap(), olo_protocol::services::Ask::Restart { program: "olo-mail".into() });
    assert!(!crate::resident::was_quit(&store).unwrap(), "a successful restart kept the quit marker");
}
