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

/// Reaps a child and stops/joins its mock session server on drop, so an
/// early assertion failure can't leave either running.
struct ProcessGuard {
    child: Option<std::process::Child>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

/// Runs `f` on a Mail window and waits for its answer (bounded).
fn window_check(window: &olo_kit::WindowHandle<crate::Mail>, f: impl FnOnce(&mut crate::Mail) -> bool + Send + 'static) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = window.clone();
    handle.update(move |v, cx| {
        let result = f(v);
        cx.after_flush(move |_| {
            let _ = tx.send(result);
        });
    });
    rx.recv_timeout(HANG_GUARD).expect("Mail's window stopped answering")
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

/// Waits for the child at most the hang guard: one owner keeps the
/// child (pidfd watched; wait, kill and reap all here), drains its pipes
/// without blocking with a byte cap and the deadline, cleans the child up
/// if pidfd or F_SETFL fails, and panics after killing and reaping if it
/// overruns.
pub(crate) fn run_bounded(cmd: &mut Command) -> Output {
    use std::os::fd::AsRawFd;
    const MOST_BYTES: usize = 1024 * 1024;
    fn drain(file: &mut impl std::io::Read, bytes: &mut Vec<u8>, deadline: std::time::Instant) -> bool {
        let mut buf = [0u8; 4096];
        for _ in 0..256 {
            if std::time::Instant::now() >= deadline {
                return true;
            }
            match file.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) => {
                    if bytes.len() < MOST_BYTES {
                        let room = MOST_BYTES - bytes.len();
                        bytes.extend_from_slice(&buf[..n.min(room)]);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        true
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let pid = child.id() as i32;
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if pidfd < 0 {
        let e = std::io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        panic!("pidfd_open for the test child: {e}");
    }
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let mut fcntl_failed = None;
    for fd in [out.as_raw_fd(), err.as_raw_fd()] {
        // SAFETY: our own pipe descriptors.
        let r = unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
        if r < 0 {
            fcntl_failed = Some(std::io::Error::last_os_error());
            break;
        }
    }
    if let Some(e) = fcntl_failed {
        let _ = child.kill();
        let _ = child.wait();
        // SAFETY: closing our own pidfd.
        unsafe { libc::close(pidfd) };
        panic!("making the test child's pipes non-blocking: {e}");
    }
    let (mut out_bytes, mut err_bytes) = (Vec::new(), Vec::new());
    let (mut out_open, mut err_open) = (true, true);
    let deadline = std::time::Instant::now() + HANG_GUARD;
    let mut exited = false;
    let mut timed_out = false;
    while !exited {
        if out_open {
            out_open = drain(&mut out, &mut out_bytes, deadline);
        }
        if err_open {
            err_open = drain(&mut err, &mut err_bytes, deadline);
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
    // (A fresh bounded deadline for what the child wrote just before it
    // exited: the wait's deadline may already have passed.)
    let end = std::time::Instant::now() + Duration::from_millis(500);
    if out_open {
        let _ = drain(&mut out, &mut out_bytes, end);
    }
    if err_open {
        let _ = drain(&mut err, &mut err_bytes, end);
    }
    drop(out);
    drop(err);
    // SAFETY: closing our own pidfd.
    unsafe { libc::close(pidfd) };
    assert!(!timed_out, "the child test did not end within {HANG_GUARD:?}");
    Output { status, stdout: out_bytes, stderr: err_bytes }
}

/// A session services listener answering the service list with `state`
/// for olo-mail and counting Restart asks; sends on the channel for each.
fn session_server(
    runtime: &std::path::Path,
    state: &'static str,
) -> (std::sync::mpsc::Receiver<()>, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
    session_server_for(runtime, state, true)
}

fn session_server_for(
    runtime: &std::path::Path,
    state: &'static str,
    conditional: bool,
) -> (std::sync::mpsc::Receiver<()>, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
    session_server_at(runtime, &olo_xdg::display_name(), state, conditional)
}

fn session_server_at(
    runtime: &std::path::Path,
    display: &str,
    state: &'static str,
    conditional: bool,
) -> (std::sync::mpsc::Receiver<()>, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
    use std::{
        os::fd::AsRawFd as _,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };
    let listener = UnixListener::bind(olo_protocol::services::socket_path(runtime, display)).unwrap();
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
            let request: Option<olo_protocol::services::Ask> = serde_json::from_str(line.trim()).ok();
            let pid = if state == "running" { 1234 } else { 0 };
            let services = format!("{{\"type\":\"services\",\"services\":[{{\"program\":\"olo-mail\",\"pid\":{pid},\"state\":\"{state}\"}}]}}\n");
            let reply = match request {
                Some(olo_protocol::services::Ask::Restart { .. }) => {
                    asks_server.fetch_add(1, Ordering::AcqRel);
                    let _ = ask_tx.send(());
                    services
                }
                Some(olo_protocol::services::Ask::RestartIfWanted { .. }) if conditional && state == "stopped" => services,
                Some(olo_protocol::services::Ask::RestartIfWanted { .. }) if conditional => {
                    asks_server.fetch_add(1, Ordering::AcqRel);
                    let _ = ask_tx.send(());
                    services
                }
                Some(olo_protocol::services::Ask::RestartIfWanted { .. }) => "{\"type\":\"error\",\"message\":\"not a request: unknown variant `restart_if_wanted`\"}\n".to_owned(),
                _ => services,
            };
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (ask_rx, asks, stop, server)
}

fn counting_session(
    runtime: &std::path::Path,
) -> (std::sync::mpsc::Receiver<()>, std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
    session_server(runtime, "running")
}

#[test]
fn opening_mail_after_quit_restarts_the_service() {
    const CASE: &str = "OLO_MAIL_RESIDENT_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-resident-", 70);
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
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the quit marker could not be written");
    let (asks_rx, asks, stop, server) = counting_session(&runtime);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::mail_on(&store);
    asks_rx.recv_timeout(HANG_GUARD).expect("opening Mail after Quit never asked Session to restart the service");
    done_rx.recv_timeout(HANG_GUARD).expect("the open worker never finished");
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1);
    assert!(!crate::resident::was_quit(&store).unwrap(), "the restart intent or marker stayed after the session answered");
    assert!(!crate::resident::restart_marked(&store).unwrap(), "the restart intent stayed after the session answered");
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// The marker is a private regular file (0600), put in place atomically:
/// a link left at its name is replaced, never written through, and a
/// marker that is there but isn't a regular file, or can't be told, is
/// an error rather than taken for absent.
#[test]
fn the_quit_marker_is_private_regular_and_atomic() {
    let dir = crate::test_dir::with_limit("mail-marker-", 70);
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

    let other = crate::test_dir::with_limit("mail-marker-bad-", 70);
    symlink("missing", other.path().join("quit")).unwrap();
    assert!(crate::resident::was_quit(other.path()).is_err(), "a dangling link was taken for no quit marker");
    let third = crate::test_dir::with_limit("mail-marker-dir-", 70);
    std::fs::create_dir(third.path().join("quit")).unwrap();
    assert!(crate::resident::was_quit(third.path()).is_err(), "a directory at the marker was taken for no quit marker");
    assert!(crate::resident::mail_off(third.path()).is_err(), "the marker replaced a directory");
    assert!(!std::fs::read_dir(third.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".quit.")), "a failed marker left a temporary file");

    let missing = crate::test_dir::with_limit("mail-missing-store-", 70);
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
        let dir = crate::test_dir::with_limit("mail-retry-", 70);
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
        crate::resident::start_quit(crate::resident::request_quit(), &store, move |r| {
            let _ = quit_tx.send(r);
        })
        .unwrap()
    );
    assert_eq!(quit_rx.recv_timeout(HANG_GUARD).expect("the newer Quit never finished"), Ok(()));
    assert!(crate::resident::was_quit(&store).unwrap(), "a newer Quit after a failed restart left no marker");

    let (asks_rx, asks, stop, server) = counting_session(&runtime);
    crate::resident::reopen(&store);
    asks_rx.recv_timeout(HANG_GUARD).expect("the next open never asked Session to restart the service");
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1);
    assert!(!crate::resident::was_quit(&store).unwrap(), "a successful restart kept the quit marker");
    assert!(!crate::resident::restart_marked(&store).unwrap(), "a successful restart kept the restart intent");
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// A startup worker held while a newer Quit is decided must not delete
/// that newer marker or ask Session to restart the service.
#[test]
fn a_held_startup_worker_cannot_undo_a_newer_quit() {
    const CASE: &str = "OLO_MAIL_STARTUP_HOLD_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-startup-hold-", 70);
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
            if matches!(serde_json::from_str(line.trim()), Ok(olo_protocol::services::Ask::Restart { .. } | olo_protocol::services::Ask::RestartIfWanted { .. })) {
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
        crate::resident::start_quit(crate::resident::request_quit(), &store, move |r| {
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
        let dir = crate::test_dir::with_limit("mail-second-quit-", 70);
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
        crate::resident::start_quit(crate::resident::request_quit(), &store, {
            let done_tx = done_tx.clone();
            move |r| {
                let _ = done_tx.send(r);
            }
        })
        .unwrap()
    );
    entered_rx.recv_timeout(HANG_GUARD).expect("the first quit worker never started");
    assert!(!crate::resident::start_quit(crate::resident::request_quit(), &store, move |_| {}).unwrap(), "a second Quit started another writer while one was pending");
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
        let dir = crate::test_dir::with_limit("mail-marker-hold-", 70);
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
        crate::resident::start_quit(crate::resident::request_quit(), &store, move |r| {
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
    assert_eq!(seen, (true, true, true), "the looper checks didn't see the pending Quit and defer the launch");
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
        let dir = crate::test_dir::with_limit("mail-open-before-ask-", 70);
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
            if matches!(serde_json::from_str(line.trim()), Ok(olo_protocol::services::Ask::Restart { .. } | olo_protocol::services::Ask::RestartIfWanted { .. })) {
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
        crate::resident::start_quit(crate::resident::request_quit(), &store, move |r| {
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
        let dir = crate::test_dir::with_limit("mail-cancel-open-held-", 70);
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

    let quit = crate::resident::request_quit();
    assert!(quit.cancel(&store), "cancelling the requested Quit didn't reconcile");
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
        let dir = crate::test_dir::with_limit("mail-cancel-after-remove-", 70);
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

    let quit = crate::resident::request_quit();
    assert!(quit.cancel(&store), "cancelling the requested Quit didn't reconcile");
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
        let dir = crate::test_dir::with_limit("mail-cancel-fail-", 70);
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
    let quit = crate::resident::request_quit();
    assert!(quit.cancel(&store));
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

/// Mail opened after Quit does not start a service stopped as the person
/// asked in Preferences: the list shows it Stopped, so no Restart is sent
/// and the intent and marker are cleared.
#[test]
fn opening_mail_does_not_restart_a_service_stopped_in_preferences() {
    const CASE: &str = "OLO_MAIL_DISABLED_SERVICE_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-disabled-service-", 70);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::opening_mail_does_not_restart_a_service_stopped_in_preferences", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "opening Mail restarted a service stopped in Preferences: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the prior quit marker could not be written");
    let (_asks_rx, asks, stop, server) = session_server(&runtime, "stopped");
    crate::resident::reopen(&store);
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 0, "opening Mail sent Restart for a service stopped in Preferences");
    assert!(!crate::resident::was_quit(&store).unwrap(), "the quit marker stayed after Mail opened with the service stopped");
    assert!(!crate::resident::restart_marked(&store).unwrap(), "the restart intent stayed when the service is stopped in Preferences");
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// An older session doesn't know RestartIfWanted: Mail sends no automatic
/// unconditional Restart (neither for a Stopped nor a NotWanted service);
/// it clears the marker and intent and leaves the open window syncing for
/// a compatible session or an explicit Start.
#[test]
fn an_older_session_is_not_asked_to_restart_the_service_automatically() {
    const CASE: &str = "OLO_MAIL_OLD_SESSION_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-old-session-", 70);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::an_older_session_is_not_asked_to_restart_the_service_automatically", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "an older session was sent an automatic unconditional Restart: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    for state in ["stopped", "not_wanted"] {
        let _ = std::fs::remove_file(olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name()));
        crate::resident::mail_off(&store).unwrap();
        let (_asks_rx, asks, stop, server) = session_server_for(&runtime, state, false);
        crate::resident::reopen(&store);
        assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 0, "an older session got an automatic Restart for a {state} service");
        assert!(!crate::resident::was_quit(&store).unwrap(), "the quit marker stayed after an older session rejected RestartIfWanted ({state})");
        assert!(!crate::resident::restart_marked(&store).unwrap(), "the restart intent stayed after an older session rejected RestartIfWanted ({state})");
        stop.store(true, std::sync::atomic::Ordering::Release);
        server.join().unwrap();
    }
}

/// A reply whose newline lands one byte past the 256 KiB cap is refused
/// even though its final chunk reads only the newline; a chunk that would
/// otherwise overflow the cap is rejected after the read.
#[test]
fn a_reply_whose_newline_would_exceed_the_cap_is_refused() {
    const CASE: &str = "OLO_MAIL_REPLY_CAP_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-reply-cap-", 70);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_reply_whose_newline_would_exceed_the_cap_is_refused", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("WAYLAND_DISPLAY", "w")
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "an over-cap reply through its newline was accepted: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let listener = UnixListener::bind(olo_protocol::services::socket_path(&runtime, "w")).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
        assert!(serde_json::from_str::<olo_protocol::services::Ask>(line.trim()).is_ok(), "{line}");
        const CAP: usize = 256 * 1024;
        let mut payload = b"{\"type\":\"services\",\"services\":[]".to_vec();
        payload.resize(CAP - 1, b' ');
        payload.push(b'}');
        assert_eq!(payload.len(), CAP);
        stream.write_all(&payload).unwrap();
        stream.write_all(b"\n").unwrap();
    });
    let err = crate::resident::ask_session_for_test(olo_protocol::services::Ask::List).expect_err("a reply 1 byte past the cap was accepted");
    assert!(err.to_string().contains("too long"), "wrong reply-cap error: {err}");
    server.join().unwrap();
}

/// A successful Open clears the restart intent only while its generation
/// is still current after taking MARKER_IO: a Quit decided while the
/// worker held the reply and waited for the marker lock keeps its intent.
#[test]
fn a_newer_quit_during_a_successful_open_keeps_its_restart_intent() {
    const CASE: &str = "OLO_MAIL_MARKER_RECHECK_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-marker-recheck-", 70);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_newer_quit_during_a_successful_open_keeps_its_restart_intent", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("WAYLAND_DISPLAY", "w")
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "a delayed successful Open cleared a newer Quit's restart intent: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).unwrap();
    let (_asks_rx, _asks, stop, server) = session_server_at(&runtime, "w", "running", true);
    let (clear_tx, clear_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    crate::resident::set_open_before_clear_hook(move || {
        let _ = clear_tx.send(());
        let _ = release_rx.recv_timeout(HANG_GUARD);
    });
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_each_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::mail_on(&store);
    clear_rx.recv_timeout(HANG_GUARD).expect("the Open worker never reached the marker-lock wait");
    // A newer Quit decides and writes its marker while the successful Open waits.
    crate::resident::request_quit();
    let (quit_tx, quit_rx) = std::sync::mpsc::channel();
    assert!(
        crate::resident::start_quit(crate::resident::request_quit(), &store, move |r| {
            let _ = quit_tx.send(r);
        })
        .unwrap()
    );
    assert_eq!(quit_rx.recv_timeout(HANG_GUARD).expect("the newer Quit never finished"), Ok(()));
    assert!(crate::resident::was_quit(&store).unwrap());
    assert!(crate::resident::restart_marked(&store).unwrap());
    release_tx.send(()).unwrap();
    done_rx.recv_timeout(HANG_GUARD).expect("the Open worker never finished");
    assert!(crate::resident::was_quit(&store).unwrap(), "the delayed Open cleared the newer Quit marker");
    assert!(crate::resident::restart_marked(&store).unwrap(), "the delayed Open cleared the newer Quit's restart intent after MARKER_IO");
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// A Quit failure result reconciles the active Open: an old marker is
/// removed and Session asked to Restart once, just as for a cancelled
/// Quit.
#[test]
fn a_failed_quit_result_reconciles_the_open_and_clears_an_old_marker() {
    const CASE: &str = "OLO_MAIL_FAILED_QUIT_RECONCILE_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-failed-quit-reconcile-", 70);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_failed_quit_result_reconciles_the_open_and_clears_an_old_marker", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "a failed Quit result left the open unreconciled: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the old quit marker could not be written");
    let (asks_rx, asks, stop, server) = counting_session(&runtime);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_each_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::fail_next_quit_for_tests(false);
    let (tx, rx) = std::sync::mpsc::channel();
    assert!(
        crate::resident::start_quit(crate::resident::request_quit(), &store, move |r| {
            let _ = tx.send(r);
        })
        .unwrap()
    );
    assert_eq!(rx.recv_timeout(HANG_GUARD).expect("the failed Quit never returned"), Err("forced test failure".to_string()));
    asks_rx.recv_timeout(HANG_GUARD).expect("a failed Quit didn't reconcile the active Open (Session wasn't asked)");
    done_rx.recv_timeout(HANG_GUARD).expect("the reconciliation Open worker never finished");
    assert!(!crate::resident::was_quit(&store).unwrap(), "the old quit marker stayed after a failed Quit on an open Mail");
    assert!(!crate::resident::restart_marked(&store).unwrap(), "the restart intent stayed after the reconciliation asked Session");
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1);
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// The same reconciliation on a Quit worker spawn failure.
#[test]
fn a_failed_quit_spawn_reconciles_the_open_and_clears_an_old_marker() {
    const CASE: &str = "OLO_MAIL_FAILED_SPAWN_RECONCILE_TEST";
    let Ok(runtime) = std::env::var(CASE) else {
        let dir = crate::test_dir::with_limit("mail-failed-spawn-reconcile-", 70);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::a_failed_quit_spawn_reconciles_the_open_and_clears_an_old_marker", "--nocapture"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(CASE, dir.path());
        let out = run_bounded(&mut cmd);
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "a failed Quit spawn left the open unreconciled: {}", String::from_utf8_lossy(&out.stderr));
        return;
    };
    let runtime = std::path::PathBuf::from(runtime);
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).expect("the old quit marker could not be written");
    let (asks_rx, asks, stop, server) = counting_session(&runtime);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::resident::set_open_worker_done_each_hook(move || {
        let _ = done_tx.send(());
    });
    crate::resident::fail_next_quit_for_tests(true);
    assert!(crate::resident::start_quit(crate::resident::request_quit(), &store, |_| {}).is_err(), "the forced Quit spawn failure wasn't reported");
    asks_rx.recv_timeout(HANG_GUARD).expect("a failed Quit spawn didn't reconcile the active Open (Session wasn't asked)");
    done_rx.recv_timeout(HANG_GUARD).expect("the reconciliation Open worker never finished");
    assert!(!crate::resident::was_quit(&store).unwrap(), "the old quit marker stayed after a failed Quit spawn on an open Mail");
    assert!(!crate::resident::restart_marked(&store).unwrap(), "the restart intent stayed after the reconciliation asked Session");
    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1);
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();
}

/// A Restart owed after removing the marker is carried by the store's
/// restart intent file across process replacement: a process killed while
/// its open worker is held after removing the marker (both a normal and a
/// windowless launch) is replaced by a new process that finds the intent,
/// asks Session once and clears it.
#[test]
fn a_restart_owed_across_process_replacement_is_recovered_by_the_new_process() {
    const CASE: &str = "OLO_MAIL_REPLACE_TEST";
    if let Ok(case) = std::env::var(CASE) {
        let store = std::path::PathBuf::from(std::env::var("OLO_REPLACE_STORE").unwrap());
        match case.as_str() {
            "hold" => {
                let held = std::path::PathBuf::from(std::env::var("OLO_REPLACE_HELD").unwrap());
                crate::resident::set_open_before_ask_hook(move || {
                    let _ = std::fs::write(&held, b"held");
                    loop {
                        std::thread::sleep(Duration::from_secs(60));
                    }
                });
                crate::resident::mail_on(&store);
                loop {
                    std::thread::sleep(Duration::from_secs(60));
                }
            }
            "resume" => {
                let mode = std::env::var("OLO_REPLACE_MODE").expect("the replacement mode was given");
                // (The real startup decision from carried state: the
                // windowless case is restored Carried{windowless:true},
                // and opens no window; the normal case opens one.)
                let restored = if mode == "windowless" { r#"{"windowless":true}"# } else { r#"{"windowless":false}"# };
                let windowless = crate::startup_windowless(Some(restored));
                let _lint = olo_kit::lint::Lint::new();
                let window = crate::open_startup_window(windowless);
                if mode == "windowless" {
                    assert!(windowless, "restored Carried windowless wasn't read as windowless");
                    assert!(window.is_none(), "a windowless replacement opened a main window");
                } else {
                    assert!(!windowless, "the normal replacement was taken as windowless");
                    assert!(window.is_some(), "the normal replacement opened no main window");
                }
                let (done_tx, done_rx) = std::sync::mpsc::channel();
                crate::resident::set_open_worker_done_hook(move || {
                    let _ = done_tx.send(());
                });
                crate::resident::mail_on(&store);
                done_rx.recv_timeout(HANG_GUARD).expect("the replacement process's open worker never finished");
                assert!(!crate::resident::was_quit(&store).unwrap(), "a marker remained after the replacement reconciled");
                assert!(!crate::resident::restart_marked(&store).unwrap(), "the restart intent remained after the replacement asked Session");
                if let Some(window) = window {
                    window.close();
                }
            }
            other => panic!("unknown replacement case {other}"),
        }
        return;
    }
    use std::sync::atomic::Ordering;
    let exe = std::env::current_exe().unwrap();
    for mode in ["normal", "windowless"] {
        let dir = crate::test_dir::with_limit("mail-replace-", 70);
        let runtime = dir.path().to_path_buf();
        let store = runtime.join("store");
        std::fs::create_dir_all(&store).unwrap();
        crate::resident::mail_off(&store).expect("the prior quit marker could not be written");
        let display = "w";
        let (asks_rx, asks, stop, server) = session_server_at(&runtime, display, "running", true);
        let mut guard = ProcessGuard { child: None, stop, server: Some(server) };
        let held = runtime.join("held");
        let spawn = |case: &str| {
            let mut cmd = Command::new(&exe);
            cmd.args(["--exact", "tests::resident::a_restart_owed_across_process_replacement_is_recovered_by_the_new_process", "--nocapture"])
                .env_clear()
                .env("HOME", dir.path())
                .env("TMPDIR", dir.path())
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("WAYLAND_DISPLAY", display)
                .env("OLO_REPLACE_STORE", &store)
                .env("OLO_REPLACE_HELD", &held)
                .env("OLO_REPLACE_MODE", mode)
                .env(CASE, case);
            cmd
        };
        guard.child = Some(spawn("hold").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let deadline = std::time::Instant::now() + HANG_GUARD;
        while !held.exists() {
            assert!(std::time::Instant::now() < deadline, "{mode}: the held open worker never reached before-ask");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!crate::resident::was_quit(&store).unwrap(), "{mode}: the held worker didn't remove the old marker");
        assert!(crate::resident::restart_marked(&store).unwrap(), "{mode}: the restart intent wasn't written before the marker was removed");
        let mut child = guard.child.take().unwrap();
        child.kill().unwrap();
        let _ = child.wait().unwrap();
        let mut resume = spawn("resume");
        let out = run_bounded(&mut resume);
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{mode}: the replacement process didn't recover the restart intent: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        asks_rx.recv_timeout(HANG_GUARD).expect("the replacement process never asked Session to restart");
        assert_eq!(asks.load(Ordering::Acquire), 1, "{mode}: Session was not asked Restart exactly once");
        drop(guard);
    }
}

/// Both run_bounded copies capture the last lines a child writes before it
/// exits at once (the post-wait drain gets its own fresh deadline).
#[test]
fn run_bounded_captures_output_written_right_before_exit() {
    const CASE: &str = "OLO_MAIL_OUTPUT_CASE";
    if std::env::var_os(CASE).is_none() {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::resident::run_bounded_captures_output_written_right_before_exit", "--nocapture"]).env(CASE, "1");
        let out = run_bounded(&mut cmd);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains("final stdout line"), "stdout lost: {:?}", String::from_utf8_lossy(&out.stdout));
        assert!(String::from_utf8_lossy(&out.stderr).contains("final stderr line"), "stderr lost: {:?}", String::from_utf8_lossy(&out.stderr));
        return;
    }
    use std::io::Write as _;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "final stdout line");
    let _ = out.flush();
    let mut err = std::io::stderr();
    let _ = writeln!(err, "final stderr line");
    let _ = err.flush();
    std::process::exit(0);
}

/// A delayed RestartIfWanted reply is rechecked against Mail's Open
/// generation: a newer Quit decided while the reply was on its way keeps
/// its marker and the restart intent for its own reconciliation, not the
/// stale Open clearing them.
#[test]
fn a_delayed_restart_reply_does_not_clear_a_newer_quits_intent() {
    const CASE: &str = "OLO_MAIL_DELAYED_REPLY_TEST";
    if let Ok(case) = std::env::var(CASE) {
        assert_eq!(case, "child");
        let runtime = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap());
        let store = runtime.join("store");
        let listener = UnixListener::bind(olo_protocol::services::socket_path(&runtime, "wayland-0")).unwrap();
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
            assert!(matches!(serde_json::from_str::<olo_protocol::services::Ask>(line.trim()), Ok(olo_protocol::services::Ask::RestartIfWanted { .. })), "{line}");
            let _ = seen_tx.send(());
            let _ = release_rx.recv_timeout(HANG_GUARD);
            let _ = stream.write_all(b"{\"type\":\"services\",\"services\":[{\"program\":\"olo-mail\",\"pid\":1234,\"state\":\"running\"}]}\n");
        });
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        crate::resident::set_open_worker_done_each_hook(move || {
            let _ = done_tx.send(());
        });
        crate::resident::mail_on(&store);
        seen_rx.recv_timeout(HANG_GUARD).expect("the open worker never asked the session");
        // A newer Quit decides and writes its marker while the reply waits.
        crate::resident::request_quit();
        let (quit_tx, quit_rx) = std::sync::mpsc::channel();
        assert!(
            crate::resident::start_quit(crate::resident::request_quit(), &store, move |r| {
                let _ = quit_tx.send(r);
            })
            .unwrap()
        );
        assert_eq!(quit_rx.recv_timeout(HANG_GUARD).expect("the newer Quit never finished"), Ok(()));
        assert!(crate::resident::was_quit(&store).unwrap());
        assert!(crate::resident::restart_marked(&store).unwrap());
        release_tx.send(()).unwrap();
        done_rx.recv_timeout(HANG_GUARD).expect("the delayed open worker never finished");
        assert!(crate::resident::was_quit(&store).unwrap(), "the stale open cleared the newer Quit marker");
        assert!(crate::resident::restart_marked(&store).unwrap(), "the delayed open reply cleared the newer generation's restart intent");
        server.join().unwrap();
        return;
    }
    let dir = crate::test_dir::with_limit("mail-delayed-reply-", 70);
    let runtime = dir.path().join("r");
    std::fs::create_dir_all(&runtime).unwrap();
    let store = runtime.join("store");
    std::fs::create_dir_all(&store).unwrap();
    crate::resident::mail_off(&store).unwrap();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "tests::resident::a_delayed_restart_reply_does_not_clear_a_newer_quits_intent", "--nocapture"])
        .env_clear()
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("WAYLAND_DISPLAY", "wayland-0")
        .env(CASE, "child");
    let out = run_bounded(&mut cmd);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "a delayed restart reply was applied to a newer Quit: {}", String::from_utf8_lossy(&out.stderr));
}

/// A second launch while Mail's Quit is held before publishing must not
/// start a second Mail process: the owning process accepts and defers it,
/// then either stays after Quit succeeds (reconciling the service so
/// background delivery is not left stopped) or cancels/flushes it; either
/// way it still owns the instance listener for a third launch. Uses
/// separate launcher processes for the second and third launches.
#[test]
fn a_second_launch_while_quit_is_held_is_taken_by_the_surviving_process() {
    const CASE: &str = "OLO_MAIL_HANDOFF_TEST";
    match std::env::var(CASE).as_deref() {
        Ok("owner") => {
            use std::sync::mpsc;
            let outcome = std::env::var("OLO_HANDOFF_OUTCOME").unwrap();
            let store = std::path::PathBuf::from(std::env::var("OLO_HANDOFF_STORE").unwrap());
            let markers = std::path::PathBuf::from(std::env::var("OLO_HANDOFF_MARKERS").unwrap());
            std::fs::create_dir_all(&store).unwrap();
            let _lint = olo_kit::lint::Lint::new();
            enum Ev {
                Message(Box<dyn std::any::Any + Send>),
                Command(String),
                QuitResult(Result<(), String>),
            }
            let (tx, rx) = mpsc::channel::<Ev>();
            let proxy = olo_kit::Proxy::new({
                let tx = tx.clone();
                move |message| {
                    let _ = tx.send(Ev::Message(message));
                }
            });
            let listener = olo_kit::instance::Listener::new(crate::APP_ID).expect("the owner owns the instance listener");
            listener.listen(proxy);
            let tx_in = tx.clone();
            std::thread::spawn(move || {
                use std::io::BufRead as _;
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(line) = line else { break };
                    let _ = tx_in.send(Ev::Command(line));
                }
                let _ = tx_in.send(Ev::Command("eof".into()));
            });
            let window: std::rc::Rc<std::cell::RefCell<Option<olo_kit::WindowHandle<crate::Mail>>>> = std::rc::Rc::new(std::cell::RefCell::new(None));
            let quit = crate::resident::request_quit();
            let mut release = if outcome == "quit" {
                let (release_tx, release_rx) = mpsc::channel::<()>();
                let _ = &release_rx;
                let held = std::sync::Arc::new(olo_sync::Mutex::new(Some(release_rx)));
                let held_hook = held.clone();
                crate::resident::set_quit_worker_hook(move || {
                    if let Some(rx) = held_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = rx.recv_timeout(HANG_GUARD);
                    }
                });
                let tx_cb = tx.clone();
                assert!(
                    crate::resident::start_quit(quit, &store, move |r| {
                        let _ = tx_cb.send(Ev::QuitResult(r));
                    })
                    .unwrap()
                );
                Some(release_tx)
            } else {
                None
            };
            std::fs::write(markers.join("ready"), b"ready").unwrap();
            let mut handled = 0usize;
            loop {
                match rx.recv_timeout(HANG_GUARD).expect("the owner event loop stalled") {
                    Ev::Message(message) => {
                        crate::handle_app_message(message, &window);
                        handled += 1;
                        if crate::has_deferred_launches() {
                            let _ = std::fs::write(markers.join("deferred"), b"1");
                        }
                        let opened = if window.borrow().is_some() { "window" } else { "none" };
                        let _ = std::fs::write(markers.join(format!("handled-{handled}")), opened.as_bytes());
                    }
                    Ev::Command(cmd) if cmd == "outcome" => match outcome.as_str() {
                        "quit" => {
                            if let Some(tx) = release.take() {
                                let _ = tx.send(());
                            }
                        }
                        "cancel" => {
                            assert!(quit.cancel(&store));
                            crate::flush_deferred_launches(&window);
                            assert!(!crate::has_deferred_launches());
                            let _ = std::fs::write(markers.join("delivered"), b"1");
                        }
                        _ => unreachable!(),
                    },
                    Ev::QuitResult(result) if outcome == "quit" => {
                        crate::on_windowless_quit_result(quit, result, &window);
                        assert!(!crate::has_deferred_launches(), "a successful Quit with a deferred launch left it undelivered");
                        let _ = std::fs::write(markers.join("delivered"), b"1");
                    }
                    Ev::Command(cmd) if cmd == "exit" => break,
                    _ => {}
                }
            }
            if let Some(window) = window.borrow().as_ref() {
                window.close();
            }
        }
        Ok("launcher") => {
            let result = std::path::PathBuf::from(std::env::var("OLO_LAUNCHER_RESULT").unwrap());
            let show = std::env::var("OLO_LAUNCHER_SHOW").unwrap_or_else(|_| "second".into());
            let took = olo_kit::instance::forward(crate::APP_ID, &["--show".into(), show]);
            std::fs::write(result, if took { "true" } else { "false" }).unwrap();
        }
        _ => {
            let exe = std::env::current_exe().unwrap();
            let launch = |dir: &std::path::Path, runtime: &std::path::Path, store: &std::path::Path, markers: &std::path::Path, result: &std::path::Path| {
                let mut cmd = Command::new(&exe);
                cmd.args(["--exact", "tests::resident::a_second_launch_while_quit_is_held_is_taken_by_the_surviving_process", "--nocapture"])
                    .env_clear()
                    .env("HOME", dir.join("home"))
                    .env("TMPDIR", dir)
                    .env("XDG_RUNTIME_DIR", runtime)
                    .env("WAYLAND_DISPLAY", "w")
                    .env("OLO_MAIL_HANDOFF_TEST", "launcher")
                    .env("OLO_HANDOFF_STORE", store)
                    .env("OLO_HANDOFF_MARKERS", markers)
                    .env("OLO_LAUNCHER_RESULT", result);
                cmd
            };
            let wait_file = |path: &std::path::Path, what: &str| {
                let deadline = std::time::Instant::now() + HANG_GUARD;
                while !path.exists() {
                    assert!(std::time::Instant::now() < deadline, "waiting for {what}");
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::fs::read_to_string(path).unwrap_or_else(|_| "1".into())
            };
            for outcome in ["quit", "cancel"] {
                let dir = crate::test_dir::with_limit("mail-handoff-", 60);
                let root = dir.path();
                let runtime = root.join("run");
                let store = root.join("store");
                let markers = root.join("markers");
                std::fs::create_dir_all(&runtime).unwrap();
                std::fs::create_dir_all(dir.path().join("home")).unwrap();
                std::fs::create_dir_all(&store).unwrap();
                std::fs::create_dir_all(&markers).unwrap();
                let (asks_rx, asks, stop, server) = session_server_at(&runtime, "w", "running", true);
                let mut guard = ProcessGuard { child: None, stop, server: Some(server) };
                let owner_child = Command::new(&exe)
                    .args(["--exact", "tests::resident::a_second_launch_while_quit_is_held_is_taken_by_the_surviving_process", "--nocapture"])
                    .env_clear()
                    .env("HOME", dir.path().join("home"))
                    .env("TMPDIR", dir.path())
                    .env("XDG_RUNTIME_DIR", &runtime)
                    .env("WAYLAND_DISPLAY", "w")
                    .env("OLO_MAIL_HANDOFF_TEST", "owner")
                    .env("OLO_HANDOFF_OUTCOME", outcome)
                    .env("OLO_HANDOFF_STORE", &store)
                    .env("OLO_MAIL_STORE", &store)
                    .env("OLO_HANDOFF_MARKERS", &markers)
                    .stdin(std::process::Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                guard.child = Some(owner_child);
                wait_file(&markers.join("ready"), "the owning Mail to be ready");
                let second = root.join("second");
                let out = run_bounded(&mut launch(root, &runtime, &store, &markers, &second));
                assert!(out.status.success(), "{outcome}: launcher failed: {}", String::from_utf8_lossy(&out.stderr));
                assert_eq!(std::fs::read_to_string(&second).unwrap(), "true", "{outcome}: the second launch started a second Mail instead of being taken by the owner");
                wait_file(&markers.join("deferred"), "the second launch to be deferred");
                {
                    use std::io::Write as _;
                    guard.child.as_mut().unwrap().stdin.as_mut().unwrap().write_all(b"outcome\n").unwrap();
                    guard.child.as_mut().unwrap().stdin.as_mut().unwrap().flush().unwrap();
                }
                wait_file(&markers.join("delivered"), "the deferred launch to be delivered when the Quit settled");
                if outcome == "quit" {
                    asks_rx.recv_timeout(HANG_GUARD).expect("the surviving process didn't reconcile the service after a Quit superseded by a launch");
                    let deadline = std::time::Instant::now() + HANG_GUARD;
                    while crate::resident::was_quit(&store).unwrap() || crate::resident::restart_marked(&store).unwrap() {
                        assert!(std::time::Instant::now() < deadline, "the surviving process left the quit marker or restart intent");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1, "the surviving process didn't ask Restart exactly once");
                } else {
                    assert!(!crate::resident::was_quit(&store).unwrap(), "a cancelled Quit wrote a marker");
                    assert!(!crate::resident::restart_marked(&store).unwrap(), "a cancelled Quit left a restart intent");
                    assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 0, "a cancelled Quit restarted the service");
                }
                let third = root.join("third");
                let out = run_bounded(&mut launch(root, &runtime, &store, &markers, &third));
                assert!(out.status.success(), "{outcome}: third launcher failed: {}", String::from_utf8_lossy(&out.stderr));
                assert_eq!(std::fs::read_to_string(&third).unwrap(), "true", "{outcome}: the third launch was not taken by the surviving owner");
                wait_file(&markers.join("handled-2"), "the surviving owner to handle the third launch");
                let _ = std::fs::write(markers.join("exit"), b"1");
                {
                    use std::io::Write as _;
                    guard.child.as_mut().unwrap().stdin.as_mut().unwrap().write_all(b"exit\n").unwrap();
                    guard.child.as_mut().unwrap().stdin.as_mut().unwrap().flush().unwrap();
                }
                let deadline = std::time::Instant::now() + HANG_GUARD;
                let status = loop {
                    if let Some(status) = guard.child.as_mut().unwrap().try_wait().unwrap() {
                        break status;
                    }
                    if std::time::Instant::now() >= deadline {
                        panic!("{outcome}: the surviving owner didn't exit when asked");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                };
                guard.child = None;
                assert!(status.success(), "{outcome}: the surviving owner failed");
                drop(guard);
            }
        }
    }
}

/// Deskbar's Quit on the app looper publishes the pending Quit before
/// posting Msg::DeskbarQuit to a held window: a launch forwarded while the window
/// hasn't yet handled Quit is accepted and deferred, not treated as Stay
/// and lost. When the window runs Quit, the successful worker is
/// superseded by the deferred launch: it opens the requested message,
/// reconciles the service, and a third launch still reaches the
/// surviving listener.
#[test]
fn deskbar_quit_held_before_the_window_sees_it_keeps_an_accepted_launch() {
    held_quit(false);
}

#[test]
fn a_failed_quit_cannot_take_a_launch_accepted_during_the_next_quit() {
    held_quit(true);
}

fn held_quit(fail_first: bool) {
    const CASE: &str = "OLO_MAIL_DESKBAR_HELD_TEST";
    match std::env::var(CASE).as_deref() {
        Ok("owner") => {
            use std::{cell::RefCell, rc::Rc, sync::mpsc};
            let store = std::path::PathBuf::from(std::env::var("OLO_HANDOFF_STORE").unwrap());
            let markers = std::path::PathBuf::from(std::env::var("OLO_HANDOFF_MARKERS").unwrap());
            let account = olo_mail::Account { provider: olo_mail::Provider::Gmail, address: "kim@example.invalid".into() };
            let folder = olo_mail::Folder { name: "INBOX".into(), validity: 1, role: olo_mail::Role::Inbox, ..Default::default() };
            let message_key = olo_mail::store::key_of(&account.id(), "requested@example.invalid", "INBOX", 1, 1);
            let summary = olo_mail::Summary { uid: 1, id: "requested@example.invalid".into(), subject: "Requested".into(), ..Default::default() };
            let kept = olo_mail::store::Kept { account: account.clone(), folders: vec![(folder, vec![summary])], reach: None };
            let book = std::sync::Arc::new(olo_mail::book::Book::new(vec![kept], &[], crate::now()));
            let _lint = olo_kit::lint::Lint::new();
            let window_handle = olo_kit::open_window(olo_kit::WindowOptions::new("Mail", 1180., 740.), move |cx| {
                let mut v = crate::Mail::with_store(cx, olo_mail::store::Store::at(&store), crate::Settings::default(), false);
                v.loading = false;
                v.book = book;
                v.accounts = vec![account.clone()];
                v.reaches.insert(account.id(), None);
                v
            });
            enum Ev {
                Message(Box<dyn std::any::Any + Send>),
                Command(String),
            }
            let (tx, rx) = mpsc::channel::<Ev>();
            let proxy = olo_kit::Proxy::new({
                let tx = tx.clone();
                move |message| {
                    let _ = tx.send(Ev::Message(message));
                }
            });
            let listener = olo_kit::instance::Listener::new(crate::APP_ID).expect("the owner owns the instance listener");
            listener.listen(proxy);
            let (app_tx, app_rx) = mpsc::channel::<Box<dyn std::any::Any + Send>>();
            crate::set_test_app_looper(app_tx);
            let tx_app = tx.clone();
            std::thread::spawn(move || {
                while let Ok(message) = app_rx.recv() {
                    if tx_app.send(Ev::Message(message)).is_err() {
                        break;
                    }
                }
            });
            let tx_in = tx.clone();
            std::thread::spawn(move || {
                use std::io::BufRead as _;
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(line) = line else { break };
                    let _ = tx_in.send(Ev::Command(line));
                }
                let _ = tx_in.send(Ev::Command("eof".into()));
            });
            let window: Rc<RefCell<Option<olo_kit::WindowHandle<crate::Mail>>>> = Rc::new(RefCell::new(Some(window_handle.clone())));
            // Wait for the loaded fixture (or our injected book) to show the message.
            let deadline = std::time::Instant::now() + HANG_GUARD;
            loop {
                let key = message_key.clone();
                if window_check(&window_handle, move |v| v.book.letter(&key).is_some()) {
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "the requested message never loaded");
                std::thread::sleep(Duration::from_millis(5));
            }
            // Hold the window looper before it can handle Msg::DeskbarQuit.
            let (held_tx, held_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            window_handle.update(move |mail, cx| {
                if fail_first {
                    // Keep Quit A's error at the front of this window's queue.
                    // The app can now accept Quit B and a real forwarded reveal.
                    let (sent, posted) = mpsc::channel();
                    *crate::QUIT_RESULT_POSTED.lock().unwrap() = Some(sent);
                    crate::resident::fail_next_quit_for_tests(false);
                    mail.quit(cx);
                    posted.recv_timeout(HANG_GUARD).expect("Quit A never posted its result");
                    assert!(!crate::resident::quit_pending());
                }
                let _ = held_tx.send(mail.quitting);
                let _ = release_rx.recv_timeout(HANG_GUARD);
            });
            let failed_quit = held_rx.recv_timeout(HANG_GUARD).expect("the window never reached its held point");
            std::fs::write(markers.join("ready"), b"ready").unwrap();
            let mut release = Some(release_tx);
            let mut launches = 0usize;
            loop {
                match rx.recv_timeout(HANG_GUARD).expect("the owner event loop stalled") {
                    Ev::Message(message) => {
                        let launch_message = message.is::<olo_kit::instance::Launch>();
                        let was_deferred = crate::has_deferred_launches();
                        crate::handle_app_message(message, &window);
                        if crate::quit_requested_for_tests() {
                            std::fs::write(markers.join("lost-launch"), b"1").unwrap();
                        }
                        if launch_message {
                            launches += 1;
                            let opened = if window.borrow().is_some() { "window" } else { "none" };
                            let _ = std::fs::write(markers.join(format!("handled-{launches}")), opened.as_bytes());
                        }
                        if !was_deferred && crate::has_deferred_launches() {
                            let _ = std::fs::write(markers.join("deferred"), b"1");
                        }
                        if was_deferred && !crate::has_deferred_launches() {
                            let _ = std::fs::write(markers.join("delivered"), b"1");
                        }
                    }
                    Ev::Command(cmd) => match cmd.as_str() {
                        "deskbar-quit" => {
                            crate::deskbar_quit(&window);
                            assert!(crate::resident::quit_pending(), "Deskbar Quit wasn't published before posting Msg::DeskbarQuit");
                            let _ = std::fs::write(markers.join("quit-posted"), b"1");
                        }
                        "release-window" => {
                            if let Some(quit) = failed_quit {
                                // Old messages already in flight on the app looper
                                // must leave the new request and its launch alone.
                                crate::handle_app_message(Box::new(crate::FlushLaunches(quit)), &window);
                                crate::on_windowless_quit_result(quit, Err("late failure".into()), &window);
                                assert!(!quit.cancel(&olo_mail::store::root()));
                                assert!(crate::resident::quit_pending() && crate::has_deferred_launches());
                            }
                            if let Some(tx) = release.take() {
                                let _ = tx.send(());
                            }
                        }
                        "check-message" => {
                            let key = message_key.clone();
                            let opened = window_check(&window_handle, move |v| v.reveal.is_none() && v.book.letter(&key).is_some() && v.reading.expanded.contains(&key) && v.selected.is_some());
                            assert!(opened, "the deferred launch did not open the requested message");
                            let _ = std::fs::write(markers.join("message-opened"), b"1");
                        }
                        "exit" => break,
                        _ => {}
                    },
                }
            }
            if let Some(w) = window.borrow().as_ref() {
                w.close();
            }
        }
        Ok("launcher") => {
            let result = std::path::PathBuf::from(std::env::var("OLO_LAUNCHER_RESULT").unwrap());
            let show = std::env::var("OLO_LAUNCHER_SHOW").unwrap();
            let took = olo_kit::instance::forward(crate::APP_ID, &["--show".into(), show]);
            std::fs::write(result, if took { "true" } else { "false" }).unwrap();
        }
        _ => {
            let exe = std::env::current_exe().unwrap();
            let test = if fail_first {
                "tests::resident::a_failed_quit_cannot_take_a_launch_accepted_during_the_next_quit"
            } else {
                "tests::resident::deskbar_quit_held_before_the_window_sees_it_keeps_an_accepted_launch"
            };
            let dir = crate::test_dir::with_limit("mail-deskbar-held-", 60);
            let root = dir.path();
            let runtime = root.join("run");
            let store = root.join("store");
            let markers = root.join("markers");
            let home = root.join("home");
            std::fs::create_dir_all(&runtime).unwrap();
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&store).unwrap();
            std::fs::create_dir_all(&markers).unwrap();
            let accounts = root.join("accounts.json");
            std::fs::write(&accounts, br#"[{"provider":"gmail","address":"kim@example.invalid"}]"#).unwrap();
            let secrets = root.join("secrets");
            std::fs::create_dir_all(&secrets).unwrap();
            let (asks_rx, asks, stop, server) = session_server_at(&runtime, "w", "running", true);
            let mut guard = ProcessGuard { child: None, stop, server: Some(server) };
            let owner_child = Command::new(&exe)
                .args(["--exact", test, "--nocapture"])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &home)
                .env("TMPDIR", root)
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("WAYLAND_DISPLAY", "w")
                .env(CASE, "owner")
                .env("OLO_HANDOFF_STORE", &store)
                .env("OLO_HANDOFF_MARKERS", &markers)
                .env("OLO_MAIL_STORE", &store)
                .env("OLO_MAIL_ACCOUNTS", &accounts)
                .env("OLO_MAIL_SECRETS", &secrets)
                .stdin(std::process::Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            guard.child = Some(owner_child);
            let wait_file = |path: &std::path::Path, what: &str| {
                let deadline = std::time::Instant::now() + HANG_GUARD;
                while !path.exists() {
                    assert!(!markers.join("lost-launch").exists(), "Mail quit despite accepting a reveal during Quit B");
                    assert!(std::time::Instant::now() < deadline, "waiting for {what}");
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::fs::read_to_string(path).unwrap_or_else(|_| "1".into())
            };
            let mut send = |cmd: &str| {
                use std::io::Write as _;
                let child = guard.child.as_mut().unwrap();
                child.stdin.as_mut().unwrap().write_all(cmd.as_bytes()).unwrap();
                child.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
                child.stdin.as_mut().unwrap().flush().unwrap();
            };
            let launch = |result: &std::path::Path, show: &str| {
                let mut cmd = Command::new(&exe);
                cmd.args(["--exact", test, "--nocapture"])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &home)
                    .env("TMPDIR", root)
                    .env("XDG_RUNTIME_DIR", &runtime)
                    .env("WAYLAND_DISPLAY", "w")
                    .env(CASE, "launcher")
                    .env("OLO_HANDOFF_STORE", &store)
                    .env("OLO_HANDOFF_MARKERS", &markers)
                    .env("OLO_LAUNCHER_RESULT", result)
                    .env("OLO_LAUNCHER_SHOW", show);
                cmd
            };
            wait_file(&markers.join("ready"), "the owning Mail window to be held");
            send("deskbar-quit");
            wait_file(&markers.join("quit-posted"), "Deskbar Quit to be posted with pending published");
            let key = olo_mail::store::key_of("gmail:kim@example.invalid", "requested@example.invalid", "INBOX", 1, 1);
            let second = root.join("second");
            let out = run_bounded(&mut launch(&second, &key));
            assert!(out.status.success(), "launcher failed: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(std::fs::read_to_string(&second).unwrap(), "true", "a launch during the held window was not taken by the owner");
            wait_file(&markers.join("deferred"), "the launch to be deferred while the window was held before Quit");
            send("release-window");
            wait_file(&markers.join("delivered"), "the deferred launch to be delivered when the Quit settled");
            let service_deadline = std::time::Instant::now() + HANG_GUARD;
            while asks_rx.try_recv().is_err() {
                assert!(!markers.join("lost-launch").exists(), "Mail quit despite accepting a reveal during Quit B");
                assert!(std::time::Instant::now() < service_deadline, "the surviving process didn't reconcile the service");
                std::thread::sleep(Duration::from_millis(5));
            }
            let deadline = std::time::Instant::now() + HANG_GUARD;
            while crate::resident::was_quit(&store).unwrap() || crate::resident::restart_marked(&store).unwrap() {
                assert!(std::time::Instant::now() < deadline, "the surviving process left the quit marker or restart intent");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1, "the surviving process didn't ask Restart exactly once");
            send("check-message");
            wait_file(&markers.join("message-opened"), "the requested message to open");
            let third = root.join("third");
            let out = run_bounded(&mut launch(&third, &key));
            assert!(out.status.success(), "third launcher failed: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(std::fs::read_to_string(&third).unwrap(), "true", "the third launch was not taken by the surviving owner");
            wait_file(&markers.join("handled-2"), "the surviving owner to handle the third launch");
            send("exit");
            let deadline = std::time::Instant::now() + HANG_GUARD;
            let status = loop {
                if let Some(status) = guard.child.as_mut().unwrap().try_wait().unwrap() {
                    break status;
                }
                assert!(std::time::Instant::now() < deadline, "the surviving owner didn't exit when asked");
                std::thread::sleep(Duration::from_millis(5));
            };
            guard.child = None;
            assert!(status.success(), "the surviving owner failed");
            drop(guard);
        }
    }
}

/// Deskbar Quit for a window that is removed while its looper still runs
/// (held inside an update that closed it) never leaves QUIT_PENDING stuck
/// without a worker: the window-looper follow-up reports the message
/// unhandled, the app looper drops the dead window handle and settles the
/// pending Quit through the windowless worker. A launch accepted while the
/// Quit was pending is deferred and, when the windowless Quit succeeds,
/// cancels the exit, runs service recovery, and opens a fresh window for
/// the launch; a third launch still reaches the surviving listener.
#[test]
fn deskbar_quit_for_a_removed_window_settles_windowlessly_and_keeps_its_launch() {
    const CASE: &str = "OLO_MAIL_DESKBAR_GONE_TEST";
    match std::env::var(CASE).as_deref() {
        Ok("owner") => {
            use std::{cell::RefCell, rc::Rc, sync::mpsc};
            let markers = std::path::PathBuf::from(std::env::var("OLO_HANDOFF_MARKERS").unwrap());
            let _lint = olo_kit::lint::Lint::new();
            let window_handle = crate::open_startup_window(false).expect("Mail opened no window");
            assert!(window_check(&window_handle, |_| true), "the initial Mail window didn't answer");
            enum Ev {
                Message(Box<dyn std::any::Any + Send>),
                Command(String),
            }
            let (tx, rx) = mpsc::channel::<Ev>();
            let proxy = olo_kit::Proxy::new({
                let tx = tx.clone();
                move |message| {
                    let _ = tx.send(Ev::Message(message));
                }
            });
            let listener = olo_kit::instance::Listener::new(crate::APP_ID).expect("the owner owns the instance listener");
            listener.listen(proxy);
            let (app_tx, app_rx) = mpsc::channel::<Box<dyn std::any::Any + Send>>();
            crate::set_test_app_looper(app_tx);
            let tx_app = tx.clone();
            std::thread::spawn(move || {
                while let Ok(message) = app_rx.recv() {
                    if tx_app.send(Ev::Message(message)).is_err() {
                        break;
                    }
                }
            });
            let tx_in = tx.clone();
            std::thread::spawn(move || {
                use std::io::BufRead as _;
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(line) = line else { break };
                    let _ = tx_in.send(Ev::Command(line));
                }
                let _ = tx_in.send(Ev::Command("eof".into()));
            });
            let window: Rc<RefCell<Option<olo_kit::WindowHandle<crate::Mail>>>> = Rc::new(RefCell::new(Some(window_handle.clone())));
            // Hold an update that closes the window: with_window has removed
            // it from the map, its looper stays alive until released, and a
            // Deskbar Quit posted now finds no window.
            let (held_tx, held_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            window_handle.update(move |_, cx| {
                cx.close_window();
                let _ = held_tx.send(());
                let _ = release_rx.recv_timeout(HANG_GUARD);
            });
            held_rx.recv_timeout(HANG_GUARD).expect("the window update never held");
            std::fs::write(markers.join("ready"), b"ready").unwrap();
            let mut release = Some(release_tx);
            let mut launches = 0usize;
            loop {
                match rx.recv_timeout(HANG_GUARD).expect("the owner event loop stalled") {
                    Ev::Message(message) => {
                        let launch_message = message.is::<olo_kit::instance::Launch>();
                        let was_deferred = crate::has_deferred_launches();
                        crate::handle_app_message(message, &window);
                        if launch_message {
                            launches += 1;
                            let opened = if window.borrow().as_ref().is_some_and(|w| w.is_open()) { "window" } else { "none" };
                            let _ = std::fs::write(markers.join(format!("handled-{launches}")), opened.as_bytes());
                        }
                        if !was_deferred && crate::has_deferred_launches() {
                            let _ = std::fs::write(markers.join("deferred"), b"1");
                        }
                        if was_deferred && !crate::has_deferred_launches() {
                            let _ = std::fs::write(markers.join("delivered"), b"1");
                        }
                    }
                    Ev::Command(cmd) => match cmd.as_str() {
                        "deskbar-quit" => {
                            crate::deskbar_quit(&window);
                            assert!(crate::resident::quit_pending(), "Deskbar Quit wasn't published before posting its message");
                            let _ = std::fs::write(markers.join("quit-posted"), b"1");
                        }
                        "release-window" => {
                            if let Some(tx) = release.take() {
                                let _ = tx.send(());
                            }
                        }
                        "check-window" => {
                            let handle = window.borrow().as_ref().cloned();
                            assert!(handle.is_some(), "the surviving Mail lost its window after the deferred launch");
                            let handle = handle.unwrap();
                            assert!(handle.is_open(), "the surviving Mail left a dead window handle");
                            assert!(window_check(&handle, |_| true), "the fresh Mail window didn't answer");
                            assert!(!crate::resident::quit_pending(), "the Quit stayed pending after the deferred launch settled it");
                            let _ = std::fs::write(markers.join("window-ok"), b"1");
                        }
                        "exit" => break,
                        _ => {}
                    },
                }
            }
            if let Some(w) = window.borrow().as_ref() {
                w.close();
            }
        }
        Ok("launcher") => {
            let result = std::path::PathBuf::from(std::env::var("OLO_LAUNCHER_RESULT").unwrap());
            let took = olo_kit::instance::forward(crate::APP_ID, &["--show".into(), "gone".into()]);
            std::fs::write(result, if took { "true" } else { "false" }).unwrap();
        }
        _ => {
            let exe = std::env::current_exe().unwrap();
            let dir = crate::test_dir::with_limit("mail-deskbar-gone-", 60);
            let root = dir.path();
            let runtime = root.join("run");
            let store = root.join("store");
            let markers = root.join("markers");
            let home = root.join("home");
            std::fs::create_dir_all(&runtime).unwrap();
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&store).unwrap();
            std::fs::create_dir_all(&markers).unwrap();
            let accounts = root.join("accounts.json");
            std::fs::write(&accounts, b"[]").unwrap();
            let secrets = root.join("secrets");
            std::fs::create_dir_all(&secrets).unwrap();
            let (asks_rx, asks, stop, server) = session_server_at(&runtime, "w", "running", true);
            let mut guard = ProcessGuard { child: None, stop, server: Some(server) };
            let owner_child = Command::new(&exe)
                .args(["--exact", "tests::resident::deskbar_quit_for_a_removed_window_settles_windowlessly_and_keeps_its_launch", "--nocapture"])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &home)
                .env("TMPDIR", root)
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("WAYLAND_DISPLAY", "w")
                .env(CASE, "owner")
                .env("OLO_HANDOFF_STORE", &store)
                .env("OLO_HANDOFF_MARKERS", &markers)
                .env("OLO_MAIL_STORE", &store)
                .env("OLO_MAIL_ACCOUNTS", &accounts)
                .env("OLO_MAIL_SECRETS", &secrets)
                .stdin(std::process::Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            guard.child = Some(owner_child);
            let wait_file = |path: &std::path::Path, what: &str| {
                let deadline = std::time::Instant::now() + HANG_GUARD;
                while !path.exists() {
                    assert!(std::time::Instant::now() < deadline, "waiting for {what}");
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::fs::read_to_string(path).unwrap_or_else(|_| "1".into())
            };
            let mut send = |cmd: &str| {
                use std::io::Write as _;
                let child = guard.child.as_mut().unwrap();
                child.stdin.as_mut().unwrap().write_all(cmd.as_bytes()).unwrap();
                child.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
                child.stdin.as_mut().unwrap().flush().unwrap();
            };
            let launch = |result: &std::path::Path| {
                let mut cmd = Command::new(&exe);
                cmd.args(["--exact", "tests::resident::deskbar_quit_for_a_removed_window_settles_windowlessly_and_keeps_its_launch", "--nocapture"])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &home)
                    .env("TMPDIR", root)
                    .env("XDG_RUNTIME_DIR", &runtime)
                    .env("WAYLAND_DISPLAY", "w")
                    .env(CASE, "launcher")
                    .env("OLO_HANDOFF_STORE", &store)
                    .env("OLO_HANDOFF_MARKERS", &markers)
                    .env("OLO_LAUNCHER_RESULT", result);
                cmd
            };
            wait_file(&markers.join("ready"), "the owning Mail window looper to be held after its window closed");
            send("deskbar-quit");
            wait_file(&markers.join("quit-posted"), "Deskbar Quit to be posted to the removed window");
            let second = root.join("second");
            let out = run_bounded(&mut launch(&second));
            assert!(out.status.success(), "launcher failed: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(std::fs::read_to_string(&second).unwrap(), "true", "the launch wasn't taken by the owner");
            wait_file(&markers.join("deferred"), "the launch to be deferred while Quit was pending");
            send("release-window");
            wait_file(&markers.join("delivered"), "the windowless Quit to settle the deferred launch");
            asks_rx.recv_timeout(HANG_GUARD).expect("the surviving process didn't reconcile the service after the windowless Quit was superseded");
            let deadline = std::time::Instant::now() + HANG_GUARD;
            while crate::resident::was_quit(&store).unwrap() || crate::resident::restart_marked(&store).unwrap() {
                assert!(std::time::Instant::now() < deadline, "the surviving process left the quit marker or restart intent");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(asks.load(std::sync::atomic::Ordering::Acquire), 1, "the surviving process didn't ask Restart exactly once");
            send("check-window");
            wait_file(&markers.join("window-ok"), "a fresh Mail window to open for the deferred launch");
            let third = root.join("third");
            let out = run_bounded(&mut launch(&third));
            assert!(out.status.success(), "third launcher failed: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(std::fs::read_to_string(&third).unwrap(), "true", "the third launch wasn't taken by the surviving owner");
            wait_file(&markers.join("handled-2"), "the surviving owner to handle the third launch");
            send("exit");
            let deadline = std::time::Instant::now() + HANG_GUARD;
            let status = loop {
                if let Some(status) = guard.child.as_mut().unwrap().try_wait().unwrap() {
                    break status;
                }
                assert!(std::time::Instant::now() < deadline, "the surviving owner didn't exit when asked");
                std::thread::sleep(Duration::from_millis(5));
            };
            guard.child = None;
            assert!(status.success(), "the surviving owner failed");
            drop(guard);
        }
    }
}
