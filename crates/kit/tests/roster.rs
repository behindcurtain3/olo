//! Deskbar's Quit reaches an app that runs on with no windows (issue
//! #89): the kit announces the app to app_server as it stays resident,
//! and when app_server passes on a request to quit, the app's
//! `on_quit_requested` runs on its looper and the program ends. An app
//! with no handler of its own has its windows asked to close, and one
//! that says no keeps the app running as it was: resident, so closing
//! that window later leaves it running. Here a stand-in app_server takes
//! the announcement and asks the app to quit.
//!
//! Every case runs in a child process of its own, given private home,
//! runtime and temporary folders before it starts (so no env is changed
//! in a test process's threads), waited for with a hang guard and reaped.

use std::{
    io::{self, BufRead, BufReader, Write as _},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    process::{Command, Output, Stdio},
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use olo_kit::{Cx, Element, View, WindowOptions, div};
use olo_protocol::{Event, Reply, Request};
use olo_sync::Mutex;

#[allow(dead_code)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

const HANG_GUARD: Duration = Duration::from_secs(75);

/// How a child test is run: the case it is, and the folders it was given.
fn isolated(case: &str, test: &str) -> Option<Paths> {
    const CASE: &str = "OLO_ROSTER_CASE";
    if std::env::var(CASE).as_deref() == Ok(case) {
        return Some(Paths::from_env());
    }
    let dir = test_dir::with_limit("kit-roster-", 70);
    let paths = Paths::make(dir.path());
    let mut cmd = child_command(case, test, &paths);
    let out = run_bounded(&mut cmd);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{case}: {}", String::from_utf8_lossy(&out.stderr));
    None
}

struct Paths {
    home: std::path::PathBuf,
    runtime: std::path::PathBuf,
    tmp: std::path::PathBuf,
    socket: std::path::PathBuf,
}

impl Paths {
    fn make(root: &Path) -> Self {
        let paths = Paths { home: root.join("home"), runtime: root.join("run"), tmp: root.join("tmp"), socket: root.join("app_server") };
        for d in [&paths.home, &paths.runtime, &paths.tmp] {
            std::fs::create_dir_all(d).unwrap();
        }
        paths
    }

    fn from_env() -> Self {
        Self {
            home: std::env::var_os("HOME").unwrap().into(),
            runtime: std::env::var_os("XDG_RUNTIME_DIR").unwrap().into(),
            tmp: std::env::var_os("TMPDIR").unwrap().into(),
            socket: std::env::var_os(olo_protocol::SOCKET_ENV).unwrap().into(),
        }
    }
}

/// A child process with every folder and socket of its own set before it
/// starts: no environment is changed in a running test process.
fn child_command(case: &str, test: &str, paths: &Paths) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", test, "--nocapture"])
        .env_clear()
        .env("HOME", &paths.home)
        .env("XDG_RUNTIME_DIR", &paths.runtime)
        .env("XDG_CONFIG_HOME", paths.home.join(".config"))
        .env("XDG_STATE_HOME", paths.home.join(".local/state"))
        .env("XDG_CACHE_HOME", paths.home.join(".cache"))
        .env("XDG_DATA_HOME", paths.home.join(".local/share"))
        .env("TMPDIR", &paths.tmp)
        .env("TMP", &paths.tmp)
        .env("TEMP", &paths.tmp)
        .env("OLO_HEADLESS", "1")
        .env(olo_protocol::SOCKET_ENV, &paths.socket)
        .env("OLO_ROSTER_CASE", case)
        .env("PATH", "/usr/bin:/bin");
    cmd
}

/// Waits for the child at most the hang guard: one owner keeps the
/// child (pidfd watched; wait, kill and reap all here), drains its pipes
/// without blocking with a byte cap and the deadline, cleans the child up
/// if pidfd or F_SETFL fails, and panics after killing and reaping if it
/// overruns.
fn run_bounded(cmd: &mut Command) -> Output {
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

/// A connection to the stand-in app_server: reads its requests with a
/// hang guard and writes replies.
struct Peer {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Peer {
    fn new(stream: UnixStream) -> Self {
        stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
        stream.set_write_timeout(Some(HANG_GUARD)).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        Peer { stream, reader }
    }

    fn line(&mut self) -> Result<String, io::Error> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the app closed its connection")),
            Ok(_) => Ok(line),
            Err(e) => Err(e),
        }
    }

    fn reply(&mut self, reply: &Reply) {
        self.write(&format!("{}\n", serde_json::to_string(reply).unwrap()));
    }

    fn write(&mut self, text: &str) {
        self.stream.write_all(text.as_bytes()).unwrap();
    }

    fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// A stand-in app_server taking every connection kit makes (its startup
/// reads settings and theme too): ordinary requests are refused, and a
/// connection that announces a program is handed to the test to answer
/// and to send it Quit.
struct Server {
    stop: Arc<Mutex<bool>>,
    connections: Arc<Mutex<Vec<UnixStream>>>,
    peers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    accept: Option<JoinHandle<()>>,
    announced: mpsc::Receiver<(Peer, String)>,
}

impl Server {
    fn new(path: &Path) -> Self {
        let listener = UnixListener::bind(path).unwrap();
        let stop = Arc::new(Mutex::new(false));
        let connections: Arc<Mutex<Vec<UnixStream>>> = Arc::new(Mutex::new(Vec::new()));
        let peers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let (tx, announced) = mpsc::channel();
        let accept_stop = stop.clone();
        let accept_connections = connections.clone();
        let accept_peers = peers.clone();
        let accept = std::thread::spawn(move || {
            use std::os::fd::AsRawFd;
            listener.set_nonblocking(true).unwrap();
            loop {
                if *accept_stop.lock().unwrap_or_else(|e| e.into_inner()) {
                    break;
                }
                let mut p = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                let ready = unsafe { libc::poll(&raw mut p, 1, 50) };
                if ready <= 0 {
                    continue;
                }
                let Ok((stream, _)) = listener.accept() else { continue };
                stream.set_nonblocking(false).unwrap();
                accept_connections.lock().unwrap_or_else(|e| e.into_inner()).push(stream.try_clone().unwrap());
                let tx = tx.clone();
                let handle = std::thread::spawn(move || {
                    let mut peer = Peer::new(stream);
                    loop {
                        let Ok(line) = peer.line() else { return };
                        let Ok(request) = serde_json::from_str::<Request>(&line) else {
                            peer.reply(&Reply::Error { message: "bad request".into() });
                            continue;
                        };
                        match request {
                            Request::SubscribeTo { .. } | Request::Subscribe => peer.reply(&Reply::Ok),
                            Request::Announce { app_id } => {
                                let _ = tx.send((peer, app_id));
                                return;
                            }
                            _ => peer.reply(&Reply::Error { message: "not in this test".into() }),
                        }
                    }
                });
                accept_peers.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
            }
            drop(listener);
        });
        Server { stop, connections, peers, accept: Some(accept), announced }
    }

    /// The next connection that announced itself, with its app id.
    fn roster(&self) -> (Peer, String) {
        self.announced.recv_timeout(HANG_GUARD).unwrap_or_else(|_| panic!("the app never announced itself within {HANG_GUARD:?}"))
    }

    /// Ends the stand-in: its listener goes and its connections close.
    fn stop(&mut self) {
        *self.stop.lock().unwrap_or_else(|e| e.into_inner()) = true;
        // Join the accept loop first: no new connection is taken while
        // the existing ones are being closed.
        if let Some(accept) = self.accept.take() {
            accept.join().unwrap();
        }
        for stream in self.connections.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        for peer in self.peers.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            let _ = peer.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn wait_channel<T>(rx: &mpsc::Receiver<T>, what: &str) -> T {
    rx.recv_timeout(HANG_GUARD).unwrap_or_else(|_| panic!("{what} (within {HANG_GUARD:?})"))
}

#[test]
fn quit_from_deskbar_reaches_an_app_with_no_windows() {
    let Some(paths) = isolated("quit", "quit_from_deskbar_reaches_an_app_with_no_windows") else { return };
    let server = Server::new(&paths.socket);
    let (asked_tx, asked) = mpsc::channel();
    let (ended_tx, ended) = mpsc::channel();
    let app: JoinHandle<()> = std::thread::spawn(move || {
        olo_kit::run("olo.roster-test", move |app| {
            olo_kit::stay_resident();
            olo_kit::on_quit_requested(app, move |_| {
                let _ = asked_tx.send(());
                olo_kit::quit();
            });
        });
        let _ = ended_tx.send(());
    });
    let (mut peer, app_id) = server.roster();
    assert_eq!(app_id, "olo.roster-test");
    // Before the Announce reply: a Quit the moment the app is listed. The
    // subscription was set up first and the event is kept while the reply
    // is read, not dropped.
    peer.reply(&Reply::Event { event: Event::QuitRequested });
    peer.reply(&Reply::Ok);
    wait_channel(&asked, "the request to quit never reached the app's handler");
    wait_channel(&ended, "the app's handler ran, and the program didn't end");
    app.join().unwrap();
}

/// A window that says no to closing the first time it's asked, as one
/// holding unsaved work does when the person cancels; it says when it's
/// first shown (counted among the app's windows by then).
struct Keeper {
    shown: Option<mpsc::Sender<()>>,
    refused: Option<mpsc::Sender<()>>,
}

impl View for Keeper {
    type Message = ();

    fn body(&mut self, _cx: &mut Cx<Self>) -> Element {
        if let Some(shown) = self.shown.take() {
            let _ = shown.send(());
        }
        div()
    }

    fn close_requested(&mut self, _cx: &mut Cx<Self>) -> bool {
        let Some(refused) = self.refused.take() else { return true };
        let _ = refused.send(());
        false
    }
}

#[test]
fn a_window_kept_open_keeps_its_app_resident() {
    let Some(paths) = isolated("keeper", "a_window_kept_open_keeps_its_app_resident") else { return };
    let server = Server::new(&paths.socket);
    let (started_tx, started) = mpsc::channel();
    let (ended_tx, ended) = mpsc::channel();
    let app: JoinHandle<()> = std::thread::spawn(move || {
        olo_kit::run("olo.roster-keeper", move |_app| {
            olo_kit::stay_resident();
            let _ = started_tx.send(());
        });
        let _ = ended_tx.send(());
    });
    wait_channel(&started, "the app never started");
    let (shown_tx, shown) = mpsc::channel();
    let (refused_tx, refused) = mpsc::channel();
    let _window = olo_kit::open_window(WindowOptions::new("Keeper", 200.0, 100.0), move |_| Keeper { shown: Some(shown_tx), refused: Some(refused_tx) });
    wait_channel(&shown, "the window never opened");
    let (mut peer, app_id) = server.roster();
    assert_eq!(app_id, "olo.roster-keeper");
    peer.reply(&Reply::Ok);
    // Deskbar's Quit, with no handler: the window is asked, and says no.
    peer.reply(&Reply::Event { event: Event::QuitRequested });
    wait_channel(&refused, "Quit never asked the window to close");
    // The refusal keeps the app resident and listed. Closing the kept
    // window then leaves it running with no windows, and a Quit over the
    // same announcement connection (still open) ends it at last.
    let (done_tx, done) = mpsc::channel::<()>();
    _window.with(move |cx| {
        cx.close_window();
        cx.looper().defer(move |_| drop(done_tx));
    });
    assert_ne!(done.recv_timeout(HANG_GUARD), Err(mpsc::RecvTimeoutError::Timeout), "the window never closed");
    assert_eq!(olo_kit::window_count(), 0, "the window is still open");
    assert!(!olo_kit::is_quitting(), "the app ended when the window it kept open closed");
    assert!(olo_kit::roster_running_for_tests(), "the close veto withdrew the app's announcement");
    peer.reply(&Reply::Event { event: Event::QuitRequested });
    wait_channel(&ended, "the Quit over the kept-open announcement connection never reached the app");
    app.join().unwrap();
}

#[test]
fn an_app_lingering_for_the_clipboard_leaves_the_roster_and_stays_gone() {
    let Some(paths) = isolated("linger", "an_app_lingering_for_the_clipboard_leaves_the_roster_and_stays_gone") else { return };
    olo_interface::linger_for_tests();
    let mut server = Server::new(&paths.socket);
    let (ended_tx, ended) = mpsc::channel();
    let app: JoinHandle<()> = std::thread::spawn(move || {
        olo_kit::run("olo.roster-linger", |app| {
            olo_kit::stay_resident();
            olo_kit::on_quit_requested(app, |_| olo_kit::quit());
        });
        let _ = ended_tx.send(());
    });
    let (mut peer, app_id) = server.roster();
    assert_eq!(app_id, "olo.roster-linger");
    peer.reply(&Reply::Ok);
    peer.reply(&Reply::Event { event: Event::QuitRequested });
    // Its looper has ended and it lingers for the clipboard, so the
    // announcement is withdrawn: the server sees its end.
    assert_eq!(peer.line().unwrap_err().kind(), io::ErrorKind::UnexpectedEof, "the app stayed listed while lingering for the clipboard");
    let deadline = Instant::now() + HANG_GUARD;
    while !olo_interface::lingering_for_tests() {
        assert!(Instant::now() < deadline, "the app never entered the clipboard linger");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!olo_kit::roster_running_for_tests(), "the roster thread kept running while lingering");
    drop(peer);
    // A restarted app_server during the linger gets no new announcement.
    server.stop();
    let _ = std::fs::remove_file(&paths.socket);
    let restarted = UnixListener::bind(&paths.socket).unwrap();
    restarted.set_nonblocking(true).unwrap();
    olo_interface::end_linger_for_tests();
    wait_channel(&ended, "the lingering app never ended");
    app.join().unwrap();
    let err = restarted.accept().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock, "the lingering app announced itself to a restarted app_server");
}

#[test]
fn an_announcement_refused_by_an_old_server_is_tried_again_after_it_is_replaced() {
    let Some(paths) = isolated("old", "an_announcement_refused_by_an_old_server_is_tried_again_after_it_is_replaced") else { return };
    let server = Server::new(&paths.socket);
    let (ended_tx, ended) = mpsc::channel();
    let app: JoinHandle<()> = std::thread::spawn(move || {
        olo_kit::run("olo.roster-old", |app| {
            olo_kit::stay_resident();
            olo_kit::on_quit_requested(app, |_| olo_kit::quit());
        });
        let _ = ended_tx.send(());
    });
    // An app_server from before the roster refuses Announce and keeps
    // its connection open; it is replaced in place (its connection ends).
    let (mut old, app_id) = server.roster();
    assert_eq!(app_id, "olo.roster-old");
    old.reply(&Reply::Error { message: "bad request: unknown variant `announce`".into() });
    old.close();
    drop(old);
    // The new server takes the app's next announcement and quits it.
    let (mut peer, app_id) = server.roster();
    assert_eq!(app_id, "olo.roster-old");
    peer.reply(&Reply::Ok);
    peer.reply(&Reply::Event { event: Event::QuitRequested });
    wait_channel(&ended, "the app didn't announce itself again to the replaced app_server");
    app.join().unwrap();
}

/// A launch is not acknowledged while the app's launch gate says no: the
/// listener answers "no" (the launcher starts its own copy) and the app
/// does not receive it; once the gate allows, the next launch is taken and
/// delivered.
#[test]
fn a_launch_is_not_taken_while_the_launch_gate_refuses() {
    let Some(paths) = isolated("launchgate", "a_launch_is_not_taken_while_the_launch_gate_refuses") else { return };
    use std::sync::atomic::{AtomicBool, Ordering};
    static ALLOW: AtomicBool = AtomicBool::new(false);
    let server = Server::new(&paths.socket);
    let (accepted_tx, accepted) = mpsc::channel::<Vec<String>>();
    let (ended_tx, ended) = mpsc::channel();
    let app: JoinHandle<()> = std::thread::spawn(move || {
        olo_kit::take_launches_while(|| ALLOW.load(Ordering::Acquire));
        olo_kit::run("olo.roster-gate", move |app| {
            olo_kit::stay_resident();
            olo_kit::message_handler(app, move |message, _| {
                if let Ok(launch) = message.downcast::<olo_kit::instance::Launch>() {
                    let _ = accepted_tx.send(launch.args);
                }
            });
            olo_kit::instance::listen("olo.roster-gate", olo_kit::proxy());
        });
        let _ = ended_tx.send(());
    });
    let (mut roster, _) = server.roster();
    roster.reply(&Reply::Ok);
    let display = olo_xdg::display_name();
    let display = if display.is_empty() { "wayland-0".to_owned() } else { display };
    let sock = paths.runtime.join(format!("olo.roster-gate-{display}.sock"));
    let deadline = Instant::now() + HANG_GUARD;
    while !sock.exists() {
        assert!(Instant::now() < deadline, "the app never listened for launches");
        std::thread::sleep(Duration::from_millis(5));
    }
    let send = |args: &[&str]| -> String {
        let stream = UnixStream::connect(&sock).unwrap();
        stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let mut writer = stream.try_clone().unwrap();
        let launch = olo_kit::instance::Launch::new(args.iter().map(|a| a.to_string()).collect(), None);
        writer.write_all(serde_json::to_string(&launch).unwrap().as_bytes()).unwrap();
        writer.write_all(b"\n").unwrap();
        let mut reader = BufReader::new(stream);
        let mut hello = String::new();
        reader.read_line(&mut hello).unwrap();
        assert_eq!(hello.trim(), "olo-instance 2");
        let mut answer = String::new();
        reader.read_line(&mut answer).unwrap();
        answer.trim().to_owned()
    };
    assert_eq!(send(&["--show", "one"]), "no", "a launch was acknowledged while the gate refused it");
    assert!(accepted.try_recv().is_err(), "a refused launch reached the app");
    ALLOW.store(true, Ordering::Release);
    assert_eq!(send(&["--show", "two"]), "ok", "a launch wasn't taken once the gate allowed");
    assert_eq!(wait_channel(&accepted, "the allowed launch never reached the app"), vec!["--show".to_owned(), "two".to_owned()]);
    olo_kit::quit();
    wait_channel(&ended, "the gated app never ended");
    app.join().unwrap();
}

/// A child that writes its final stdout and stderr lines and exits at once
/// has its output captured by run_bounded (a drain after the wait uses a
/// fresh deadline, not the expired one of the wait).
#[test]
fn run_bounded_captures_output_written_right_before_exit() {
    const CASE: &str = "OLO_ROSTER_OUTPUT_CASE";
    if std::env::var_os(CASE).is_none() {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "run_bounded_captures_output_written_right_before_exit", "--nocapture"]).env(CASE, "1");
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
