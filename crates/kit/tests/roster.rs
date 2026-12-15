//! Deskbar's Quit reaches an app that runs on with no windows (issue
//! #89): the kit announces the app to app_server as it stays resident,
//! and when app_server passes on a request to quit, the app's
//! `on_quit_requested` runs on its looper and the program ends. An app
//! with no handler of its own has its windows asked to close, and one
//! that says no keeps the app running as it was: resident, so closing
//! that window later leaves it running. Here a stand-in app_server takes
//! the announcement and asks the app to quit.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    process::Command,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use olo_kit::{Cx, Element, View, WindowOptions, div};
use olo_protocol::{Event, Reply};

const HANG_GUARD: Duration = Duration::from_secs(75);

/// When the stand-in asks the app to quit: once the test says so.
type Go = Arc<Mutex<mpsc::Receiver<()>>>;

/// One connection of the stand-in app_server: an announcement is taken,
/// and its subscription answered with a request to quit once `go` says
/// so; anything else is refused, as an app_server without it would.
fn serve(stream: UnixStream, announced: mpsc::Sender<String>, go: Go) {
    let mut out = stream.try_clone().unwrap();
    let mut answer = |reply: &Reply| writeln!(out, "{}", serde_json::to_string(reply).unwrap()).is_ok();
    let mut announcer = false;
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        match request["type"].as_str() {
            Some("announce") => {
                announcer = true;
                let _ = announced.send(request["app_id"].as_str().unwrap_or_default().to_owned());
                answer(&Reply::Ok);
            }
            Some("subscribe_to") if announcer => {
                answer(&Reply::Ok);
                go.lock().unwrap().recv_timeout(HANG_GUARD).expect("the test never asked the app to quit");
                answer(&Reply::Event { event: Event::QuitRequested });
            }
            _ => {
                if !answer(&Reply::Error { message: "not in this test".into() }) {
                    return;
                }
            }
        }
    }
}

/// The stand-in app_server, listening at `path`: what the app announces
/// itself as, and the word that has it asked to quit.
fn stand_in(path: &Path) -> (mpsc::Receiver<String>, mpsc::Sender<()>) {
    let listener = UnixListener::bind(path).unwrap();
    let (announced_tx, announced) = mpsc::channel();
    let (go_tx, go) = mpsc::channel();
    let go: Go = Arc::new(Mutex::new(go));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (announced, go) = (announced_tx.clone(), go.clone());
            std::thread::spawn(move || serve(stream, announced, go));
        }
    });
    // SAFETY: said before the program (and its display thread, which
    // reads them) starts; this is the only program this test starts.
    unsafe {
        std::env::set_var("OLO_HEADLESS", "1");
        std::env::set_var(olo_protocol::SOCKET_ENV, path);
    }
    (announced, go_tx)
}

#[test]
fn quit_from_deskbar_reaches_an_app_with_no_windows() {
    let dir = tempfile::tempdir().unwrap();
    let (announced, go) = stand_in(&dir.path().join("app_server"));
    go.send(()).unwrap();
    let (asked_tx, asked) = mpsc::channel();
    let (ended_tx, ended) = mpsc::channel();
    std::thread::spawn(move || {
        olo_kit::run("olo.roster-test", move |app| {
            olo_kit::stay_resident();
            olo_kit::on_quit_requested(app, move |_| {
                let _ = asked_tx.send(());
                olo_kit::quit();
            });
        });
        let _ = ended_tx.send(());
    });
    assert_eq!(announced.recv_timeout(HANG_GUARD).expect("the app never announced itself"), "olo.roster-test");
    asked.recv_timeout(HANG_GUARD).expect("the request to quit never reached the app's handler");
    ended.recv_timeout(HANG_GUARD).expect("the app's handler ran, and the program didn't end");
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

/// Asked of the app on its looper: whether it is ending.
struct Ping(mpsc::Sender<bool>);

#[test]
fn a_window_kept_open_keeps_its_app_resident() {
    const CASE: &str = "OLO_ROSTER_KEEPER";
    if std::env::var_os(CASE).is_none() {
        // (A program of its own: the other test runs one in this one.)
        let out = Command::new(std::env::current_exe().unwrap()).args(["--exact", "a_window_kept_open_keeps_its_app_resident", "--nocapture"]).env(CASE, "1").output().unwrap();
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{}", String::from_utf8_lossy(&out.stderr));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (announced, go) = stand_in(&dir.path().join("app_server"));
    let (started_tx, started) = mpsc::channel();
    std::thread::spawn(move || {
        olo_kit::run("olo.roster-keeper", move |app| {
            olo_kit::stay_resident();
            olo_kit::message_handler(app, |message, _| {
                if let Ok(ping) = message.downcast::<Ping>() {
                    let _ = ping.0.send(olo_kit::is_quitting());
                }
            });
            let _ = started_tx.send(());
        });
    });
    started.recv_timeout(HANG_GUARD).expect("the app never started");
    let (shown_tx, shown) = mpsc::channel();
    let (refused_tx, refused) = mpsc::channel();
    let window = olo_kit::open_window(WindowOptions::new("Keeper", 200.0, 100.0), move |_| Keeper { shown: Some(shown_tx), refused: Some(refused_tx) });
    shown.recv_timeout(HANG_GUARD).expect("the window never opened");
    assert_eq!(announced.recv_timeout(HANG_GUARD).expect("the app never announced itself"), "olo.roster-keeper");
    // Deskbar's Quit, with no handler: the window is asked, and says no.
    go.send(()).unwrap();
    refused.recv_timeout(HANG_GUARD).expect("Quit never asked the window to close");
    // Closed later. The window ends as the task that closes it does, and
    // the program would quit there if it were to; `done` goes once that
    // task is over (run after it, or dropped with its looper).
    let (done_tx, done) = mpsc::channel::<()>();
    window.with(move |cx| {
        cx.close_window();
        cx.looper().defer(move |_| drop(done_tx));
    });
    assert_ne!(done.recv_timeout(HANG_GUARD), Err(mpsc::RecvTimeoutError::Timeout), "the window never closed");
    assert_eq!(olo_kit::window_count(), 0, "the window is still open");
    assert!(!olo_kit::is_quitting(), "the app ended when the window it kept open closed");
    // And it runs on with no windows, answering, as it did before.
    let (answer_tx, answer) = mpsc::channel();
    olo_kit::proxy().send(Ping(answer_tx));
    assert_eq!(answer.recv_timeout(HANG_GUARD), Ok(false), "the app no longer answers with no windows");
}
