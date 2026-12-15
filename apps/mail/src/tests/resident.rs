//! Mail asks the session to bring its service back after a Quit. Its old
//! service may still be on its way out, so the request is Restart, not
//! Start: a Start while the old process is still there does nothing, and
//! the session then marks the service not wanted when that process ends.
//! The quit marker is a private regular file put in place atomically, and
//! a failed restart keeps it for the next open.

use std::{
    io::{BufRead, BufReader, Write as _},
    os::unix::{
        fs::{PermissionsExt as _, symlink},
        net::UnixListener,
    },
    process::{Command, Output, Stdio},
    time::Duration,
};

const HANG_GUARD: Duration = Duration::from_secs(75);

/// A child test process, waited for at most `HANG_GUARD`: one owner keeps
/// the child (pidfd watched, wait, kill and reap all here, never a raw pid
/// after another thread reaped it), drains its pipes without blocking, and
/// panics after killing and reaping if it overruns.
pub(crate) fn run_bounded(cmd: &mut Command) -> Output {
    use std::os::fd::AsRawFd;
    fn drain(file: &mut impl std::io::Read, bytes: &mut Vec<u8>) -> bool {
        let mut buf = [0u8; 4096];
        loop {
            match file.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let pid = child.id() as i32;
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    assert!(pidfd >= 0, "pidfd_open for the test child: {}", std::io::Error::last_os_error());
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    for fd in [out.as_raw_fd(), err.as_raw_fd()] {
        // SAFETY: our own pipe descriptors.
        unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    }
    let (mut out_bytes, mut err_bytes) = (Vec::new(), Vec::new());
    let (mut out_open, mut err_open) = (true, true);
    let deadline = std::time::Instant::now() + HANG_GUARD;
    let mut exited = false;
    let mut timed_out = false;
    while !exited {
        if out_open {
            out_open = drain(&mut out, &mut out_bytes);
        }
        if err_open {
            err_open = drain(&mut err, &mut err_bytes);
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        let wait_ms = (deadline - now).as_millis().min(i32::MAX as u128) as i32;
        let mut fds = [
            libc::pollfd { fd: pidfd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: if out_open { out.as_raw_fd() } else { -1 }, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: if err_open { err.as_raw_fd() } else { -1 }, events: libc::POLLIN, revents: 0 },
        ];
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait_ms) };
        if ready > 0 && fds[0].revents != 0 {
            exited = true;
        }
    }
    if timed_out {
        let _ = child.kill();
    }
    let status = child.wait().expect("reaping the test child");
    if out_open {
        let _ = drain(&mut out, &mut out_bytes);
    }
    if err_open {
        let _ = drain(&mut err, &mut err_bytes);
    }
    drop(out);
    drop(err);
    // SAFETY: closing our own pidfd.
    unsafe { libc::close(pidfd) };
    assert!(!timed_out, "the child test process did not end within {HANG_GUARD:?}");
    Output { status, stdout: out_bytes, stderr: err_bytes }
}

/// A session services listener that counts and accepts every Restart
/// ask, answering Services: sends on the channel for each.
fn counting_session(
    runtime: &std::path::Path,
) -> (std::sync::mpsc::Receiver<()>, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
    use std::{
        os::fd::AsRawFd as _,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };
    let listener = UnixListener::bind(olo_protocol::services::socket_path(runtime, &olo_xdg::display_name())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let asks = Arc::new(AtomicUsize::new(0));
    let (ask_tx, ask_rx) = std::sync::mpsc::channel();
    let (stop_server, asks_server) = (stop.clone(), asks.clone());
    let server = std::thread::spawn(move || {
        while !stop_server.load(Ordering::Acquire) {
            let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let ready = unsafe { libc::poll(&raw mut p, 1, 10) };
            if ready <= 0 {
                continue;
            }
            let Ok((mut stream, _)) = listener.accept() else { continue };
            stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
            let mut line = String::new();
            let _ = BufReader::new(stream.try_clone().unwrap()).read_line(&mut line);
            if matches!(serde_json::from_str(line.trim()), Ok(olo_protocol::services::Ask::Restart { .. })) {
                asks_server.fetch_add(1, Ordering::AcqRel);
                let _ = ask_tx.send(());
            }
            let _ = stream.write_all(b"{\"type\":\"services\",\"services\":[]}\n");
        }
    });
    (ask_rx, asks, stop, server)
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
        let out = run_bounded(&mut cmd);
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

    let missing = crate::test_dir::new("mail-missing-store-");
    let root = missing.path().join("not-made/yet");
    assert!(!root.exists());
    crate::resident::mail_off(&root).expect("the marker couldn't be written into a store folder not made yet");
    assert!(crate::resident::was_quit(&root).unwrap(), "the marker in the new store folder doesn't say Mail quit");
    assert_eq!(std::fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700, "the made store folder isn't private");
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
        let out = run_bounded(&mut cmd);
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
    // A newer Quit after that failure still writes its marker and is
    // taken; the next open reconciles it.
    let (quit_tx, quit_rx) = std::sync::mpsc::channel();
    assert!(
        crate::resident::start_quit(&store, move |r| {
            let _ = quit_tx.send(r);
        })
        .unwrap()
    );
    assert_eq!(quit_rx.recv_timeout(HANG_GUARD).expect("the newer Quit never finished"), Ok(()));
    assert!(crate::resident::was_quit(&store).unwrap(), "a newer Quit after a failed restart left no marker");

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

/// A startup worker held while a newer Quit is decided must not delete
/// that newer marker or ask Session to restart the service.
#[test]
fn a_held_startup_worker_cannot_undo_a_newer_quit() {
    const CASE: &str = "OLO_MAIL_STARTUP_HOLD_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-startup-hold-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_held_startup_worker_cannot_undo_a_newer_quit", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "a held startup worker undid a newer Quit: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    use std::{
        os::fd::AsRawFd as _,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the prior quit marker could not be written");

    // A session that would answer Restart (so an obsolete worker that
    // asked would succeed and remove the marker).
    let listener = UnixListener::bind(olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let asks = Arc::new(AtomicUsize::new(0));
    let (stop_server, asks_server) = (stop.clone(), asks.clone());
    let server = std::thread::spawn(move || {
        while !stop_server.load(Ordering::Acquire) {
            let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let ready = unsafe { libc::poll(&raw mut p, 1, 10) };
            if ready <= 0 {
                continue;
            }
            let Ok((mut stream, _)) = listener.accept() else { continue };
            stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
            let mut line = String::new();
            let _ = BufReader::new(stream.try_clone().unwrap()).read_line(&mut line);
            if matches!(serde_json::from_str(line.trim()), Ok(olo_protocol::services::Ask::Restart { .. })) {
                asks_server.fetch_add(1, Ordering::AcqRel);
            }
            let _ = stream.write_all(b"{\"type\":\"services\",\"services\":[]}\n");
        }
    });

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    crate::resident::set_open_worker_hook(move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv_timeout(HANG_GUARD);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::mail_on(&store);
    entered_rx.recv_timeout(HANG_GUARD).expect("the startup worker never started");

    // A newer Quit decides while the startup worker is held.
    let (quit_tx, quit_rx) = std::sync::mpsc::channel();
    assert!(
        crate::resident::start_quit(&store, move |r| {
            let _ = quit_tx.send(r);
        })
        .unwrap()
    );
    assert_eq!(quit_rx.recv_timeout(HANG_GUARD).expect("the newer Quit never finished"), Ok(()));
    assert!(crate::resident::was_quit(&store).unwrap(), "the newer Quit wrote no marker");

    release_tx.send(()).unwrap();
    done_rx.recv_timeout(HANG_GUARD).expect("the startup worker never finished");
    assert!(crate::resident::was_quit(&store).unwrap(), "the obsolete startup worker removed the newer Quit marker");
    assert_eq!(asks.load(Ordering::Acquire), 0, "the obsolete startup worker asked Session to restart after the newer Quit");
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

/// While one Quit is pending a second request starts no second worker:
/// two writers of one marker must not race.
#[test]
fn a_second_quit_while_one_is_pending_starts_no_second_worker() {
    const CASE: &str = "OLO_MAIL_SECOND_QUIT_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-second-quit-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_second_quit_while_one_is_pending_starts_no_second_worker", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "a second Quit started a second writer: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    let store = std::path::PathBuf::from(runtime).join("store");
    std::fs::create_dir_all(&store).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let workers = std::sync::Arc::new(AtomicUsize::new(0));
    let workers_hook = workers.clone();
    crate::resident::set_quit_worker_hook(move || {
        workers_hook.fetch_add(1, Ordering::AcqRel);
        let _ = entered_tx.send(());
        let _ = release_rx.recv_timeout(HANG_GUARD);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    assert!(
        crate::resident::start_quit(&store, {
            let done_tx = done_tx.clone();
            move |r| {
                let _ = done_tx.send(r);
            }
        })
        .unwrap()
    );
    entered_rx.recv_timeout(HANG_GUARD).expect("the first quit worker never started");
    assert!(!crate::resident::start_quit(&store, move |_| {}).unwrap(), "a second Quit started another writer while one was pending");
    assert_eq!(workers.load(Ordering::Acquire), 1, "two quit workers started for one pending Quit");
    release_tx.send(()).unwrap();
    assert_eq!(done_rx.recv_timeout(HANG_GUARD).expect("the first quit worker never finished"), Ok(()));
    assert!(crate::resident::was_quit(&store).unwrap(), "the pending Quit wrote no marker");
}

/// While the quit marker write is held (the worker inside mail_off), the
/// looper's lock-free pending check and launch gating return at once:
/// they never wait for the marker's filesystem work.
#[test]
fn a_held_marker_write_never_blocks_the_looper_checks() {
    const CASE: &str = "OLO_MAIL_MARKER_HOLD_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-marker-hold-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_held_marker_write_never_blocks_the_looper_checks", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "a held marker write blocked quit_pending or launch gating: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    };
    let store = std::path::PathBuf::from(runtime).join("store");
    std::fs::create_dir_all(&store).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    crate::resident::set_marker_write_hook(move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv_timeout(HANG_GUARD);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    assert!(
        crate::resident::start_quit(&store, move |r| {
            let _ = done_tx.send(r);
        })
        .unwrap()
    );
    entered_rx.recv_timeout(HANG_GUARD).expect("the marker write never started");

    let (check_tx, check_rx) = std::sync::mpsc::channel();
    let checker = std::thread::spawn(move || {
        let pending = crate::resident::quit_pending();
        let launched = std::rc::Rc::new(std::cell::RefCell::new(None::<olo_kit::WindowHandle<crate::Mail>>));
        let taken = crate::handle_launch(&launched, &[]);
        let _ = check_tx.send((pending, taken, launched.borrow().is_none()));
    });
    let seen = check_rx.recv_timeout(HANG_GUARD).expect("quit_pending or launch gating waited for the held marker write");
    assert_eq!(seen, (true, false, true), "the looper checks didn't see the pending Quit and gate the launch");
    checker.join().unwrap();
    release_tx.send(()).unwrap();
    assert_eq!(done_rx.recv_timeout(HANG_GUARD).expect("the quit worker never finished"), Ok(()));
    assert!(crate::resident::was_quit(&store).unwrap(), "the held marker write didn't finish");
}

/// An Open worker held after removing the old marker, before asking
/// Session, yields to a newer Quit: the newer marker stays and Session is
/// not asked after the Quit was decided.
#[test]
fn an_open_worker_held_before_asking_session_yields_to_a_newer_quit() {
    const CASE: &str = "OLO_MAIL_OPEN_BEFORE_ASK_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-open-before-ask-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::an_open_worker_held_before_asking_session_yields_to_a_newer_quit", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "an obsolete Open worker asked Session after a newer Quit: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the prior quit marker could not be written");

    let listener = UnixListener::bind(olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let asks = Arc::new(AtomicUsize::new(0));
    let (stop_server, asks_server) = (stop.clone(), asks.clone());
    let server = std::thread::spawn(move || {
        use std::os::fd::AsRawFd as _;
        while !stop_server.load(Ordering::Acquire) {
            let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let ready = unsafe { libc::poll(&raw mut p, 1, 10) };
            if ready <= 0 {
                continue;
            }
            let Ok((mut stream, _)) = listener.accept() else { continue };
            stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
            let mut line = String::new();
            let _ = BufReader::new(stream.try_clone().unwrap()).read_line(&mut line);
            if matches!(serde_json::from_str(line.trim()), Ok(olo_protocol::services::Ask::Restart { .. })) {
                asks_server.fetch_add(1, Ordering::AcqRel);
            }
            let _ = stream.write_all(b"{\"type\":\"services\",\"services\":[]}\n");
        }
    });

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    crate::resident::set_open_before_ask_hook(move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv_timeout(HANG_GUARD);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::mail_on(&store);
    entered_rx.recv_timeout(HANG_GUARD).expect("the open worker never reached its point after removing the marker");
    assert!(!crate::resident::was_quit(&store).unwrap(), "the held open worker didn't remove the old marker");

    // The newer Quit decides and writes its marker while the open worker
    // is held before ask_session.
    crate::resident::request_quit();
    let (quit_tx, quit_rx) = std::sync::mpsc::channel();
    assert!(
        crate::resident::start_quit(&store, move |r| {
            let _ = quit_tx.send(r);
        })
        .unwrap()
    );
    assert_eq!(quit_rx.recv_timeout(HANG_GUARD).expect("the newer Quit never finished"), Ok(()));
    assert!(crate::resident::was_quit(&store).unwrap(), "the newer Quit wrote no marker");

    release_tx.send(()).unwrap();
    done_rx.recv_timeout(HANG_GUARD).expect("the open worker never finished");
    assert!(crate::resident::was_quit(&store).unwrap(), "the held open worker removed the newer Quit marker");
    assert_eq!(asks.load(Ordering::Acquire), 0, "the obsolete open worker asked Session after the newer Quit");
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

/// An Open worker held before its work, then a Quit requested and
/// cancelled: the cancellation starts an Open worker for the new
/// generation that clears the marker and asks Session to Restart once,
/// even when the old worker is released afterwards.
#[test]
fn a_cancelled_quit_reconciles_an_open_held_before_its_worker() {
    const CASE: &str = "OLO_MAIL_CANCEL_OPEN_HELD_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-cancel-open-held-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_cancelled_quit_reconciles_an_open_held_before_its_worker", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "a cancelled Quit left the Open unreconciled: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the prior quit marker could not be written");
    let (asks_rx, asks, stop, server) = counting_session(&runtime);

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    crate::resident::set_open_worker_hook(move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv_timeout(HANG_GUARD);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_each_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::mail_on(&store);
    entered_rx.recv_timeout(HANG_GUARD).expect("the first open worker never started");

    crate::resident::request_quit();
    assert!(crate::resident::cancel_quit(&store), "cancelling the requested Quit didn't reconcile");
    asks_rx.recv_timeout(HANG_GUARD).expect("the cancelled Quit's Open didn't ask Session to restart");
    // (The replacement open worker is the only one not held: it finishes
    // first; then release the old worker and wait for it too.)
    done_rx.recv_timeout(HANG_GUARD).expect("the replacement open worker never finished");
    release_tx.send(()).unwrap();
    done_rx.recv_timeout(HANG_GUARD).expect("the held old open worker never finished");
    assert!(!crate::resident::was_quit(&store).unwrap(), "the cancelled Quit's marker stayed");
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1, "Session was not asked to Restart exactly once for the current Open");
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// An Open worker held after it removed the old marker, then a Quit
/// requested and cancelled: the cancellation still asks Session to
/// Restart once (the marker is gone but a Restart is owed), and the old
/// worker's release changes nothing.
#[test]
fn a_cancelled_quit_after_the_marker_was_removed_still_asks_session() {
    const CASE: &str = "OLO_MAIL_CANCEL_AFTER_REMOVE_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-cancel-after-remove-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_cancelled_quit_after_the_marker_was_removed_still_asks_session", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "a cancelled Quit after marker removal never asked Session: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the prior quit marker could not be written");
    let (asks_rx, asks, stop, server) = counting_session(&runtime);

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    crate::resident::set_open_before_ask_hook(move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv_timeout(HANG_GUARD);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_each_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::mail_on(&store);
    entered_rx.recv_timeout(HANG_GUARD).expect("the open worker never reached its point after removing the marker");
    assert!(!crate::resident::was_quit(&store).unwrap(), "the held open worker didn't remove the old marker");

    crate::resident::request_quit();
    assert!(crate::resident::cancel_quit(&store), "cancelling the requested Quit didn't reconcile");
    asks_rx.recv_timeout(HANG_GUARD).expect("the cancelled Quit's Open didn't ask Session to restart");
    done_rx.recv_timeout(HANG_GUARD).expect("the replacement open worker never finished");
    release_tx.send(()).unwrap();
    done_rx.recv_timeout(HANG_GUARD).expect("the held old open worker never finished");
    assert!(!crate::resident::was_quit(&store).unwrap(), "a marker came back after the cancelled Quit");
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1, "Session was not asked to Restart exactly once for the current Open");
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// A cancelled Quit whose reconciliation Restart fails restores the
/// marker for the current Open, and a later Open with the session there
/// asks Restart and clears it.
#[test]
fn a_failed_cancel_reconciliation_restores_the_marker_for_a_later_open() {
    const CASE: &str = "OLO_MAIL_CANCEL_FAIL_RESTORE_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::new("mail-cancel-fail-");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_failed_cancel_reconciliation_restores_the_marker_for_a_later_open", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "a failed cancellation reconciliation didn't restore the marker: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the prior quit marker could not be written");
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_each_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::request_quit();
    assert!(crate::resident::cancel_quit(&store));
    done_rx.recv_timeout(HANG_GUARD).expect("the reconciliation open worker never finished");
    assert!(crate::resident::was_quit(&store).unwrap(), "a failed cancellation Restart didn't restore the marker");

    let (asks_rx, asks, stop, server) = counting_session(&runtime);
    let opener = std::thread::spawn({
        let store = store.clone();
        move || crate::resident::reopen(&store)
    });
    asks_rx.recv_timeout(HANG_GUARD).expect("the later open didn't ask Session to restart");
    opener.join().unwrap();
    assert!(!crate::resident::was_quit(&store).unwrap(), "the later open kept the marker");
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1, "the later open asked Session more than once");
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}
