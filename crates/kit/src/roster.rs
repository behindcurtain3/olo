//! Deskbar’s Background Applications widget lists resident apps
//! ([`stay_resident`](crate::stay_resident)) with no open windows.
//! Services stay off that list ([`background_app`](crate::background_app), BeOS’s
//! `B_BACKGROUND_APP`). A listed app announces itself to app_server
//! (`Request::Announce`) on a connection of its own and keeps that
//! connection open. When it closes, the app leaves the list, however the
//! app ended. Deskbar's Quit comes over the same connection
//! (`Event::QuitRequested`) and runs on the app's looper as
//! [`on_quit_requested`] says. The thread sleeps in a read, so an idle
//! app costs nothing.
//!
//! When the app's looper ends (even if the process runs on to hold the
//! clipboard) the announcement is withdrawn and the thread stops; an
//! app whose window refused to close has not quit, so it stays listed.

use std::{
    net::Shutdown,
    sync::{
        Arc, Once,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

use olo_protocol::{Client, ClientError, Event};
use olo_sync::{Condvar, Mutex};

use crate::AppCx;

static BACKGROUND: AtomicBool = AtomicBool::new(false);
static ANNOUNCED: Once = Once::new();

/// Sent to the app's looper when app_server passes on a request to quit.
pub(crate) struct QuitAsked;

/// What the app does when asked to quit from outside, on its looper.
struct QuitHandler(Box<dyn FnMut(&mut AppCx)>);

/// The roster thread, and the way another thread ends it.
struct Control {
    stop: AtomicBool,
    wake: (Mutex<()>, Condvar),
    /// The connected client's socket, shut down to end a blocked read.
    closer: Mutex<Option<std::os::unix::net::UnixStream>>,
    /// The thread, joined when the app withdraws its announcement (and
    /// the wait for it is bounded).
    thread: Mutex<Option<JoinHandle<()>>>,
    /// Sent when the thread has ended, to bound the join.
    done: Mutex<Option<mpsc::Receiver<()>>>,
}

/// How long withdrawing waits for the roster thread to end; a stalled
/// connect must not hold the app's teardown.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(500);

static CONTROL: Mutex<Option<Arc<Control>>> = Mutex::new(None);

pub(crate) fn set_background() {
    BACKGROUND.store(true, Ordering::Release);
}

/// Whether the app runs off Deskbar's list (`background_app`).
pub(crate) fn is_background() -> bool {
    BACKGROUND.load(Ordering::Acquire)
}

/// Announces the app once, unless it is a background one or runs
/// outside Olo.
pub(crate) fn listed() {
    if BACKGROUND.load(Ordering::Acquire) || olo_protocol::socket_path().is_none() {
        return;
    }
    let app_id = olo_interface::app_id();
    if app_id.is_empty() {
        return;
    }
    ANNOUNCED.call_once(|| {
        let (done_tx, done_rx) = mpsc::channel();
        let control = Arc::new(Control { stop: AtomicBool::new(false), wake: (Mutex::new(()), Condvar::new()), closer: Mutex::new(None), thread: Mutex::new(None), done: Mutex::new(Some(done_rx)) });
        let app_id = app_id.to_owned();
        let for_thread = control.clone();
        match std::thread::Builder::new().name("roster".into()).spawn(move || {
            announce(&app_id, &for_thread);
            let _ = done_tx.send(());
        }) {
            Ok(thread) => *control.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread),
            Err(e) => tracing::warn!("the roster announcement thread couldn't start: {e}"),
        }
        *CONTROL.lock().unwrap_or_else(|e| e.into_inner()) = Some(control);
    });
}

/// Whether the roster thread is still announcing, for a test that has to
/// tell a stopped announcement from one that would reconnect.
#[doc(hidden)]
pub fn running_for_tests() -> bool {
    CONTROL.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|c| !c.stop.load(Ordering::Acquire))
}

/// Withdraws the app from Deskbar's list and stops announcing it: its
/// looper has ended, so nothing could answer a Quit, even if the process
/// lingers for the clipboard. Called from the Interface Kit when the
/// looper exits, before that wait.
pub(crate) fn withdraw() {
    let control = CONTROL.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(control) = control else { return };
    control.stop.store(true, Ordering::Release);
    control.wake.1.notify_all();
    shutdown(&control);
    let done = control.done.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(thread) = control.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
        // (Joining only once the thread says it has ended: a connect
        // that stalls, or a socket that couldn't be shut down, cannot
        // hang the program's teardown. An unfinished thread is detached;
        // the process ends anyway.)
        if done.is_some_and(|done| done.recv_timeout(SHUTDOWN_WAIT).is_ok()) {
            let _ = thread.join();
        }
    }
}

fn shutdown(control: &Control) {
    if let Some(closer) = control.closer.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = closer.shutdown(Shutdown::Both);
    }
}

/// Sleeps until the stop is asked, or `pause` ends.
fn pause(control: &Control, pause: Duration) -> bool {
    if control.stop.load(Ordering::Acquire) {
        return false;
    }
    let guard = control.wake.0.lock().unwrap_or_else(|e| e.into_inner());
    let _ = control.wake.1.wait_timeout_while(guard, pause, |_| !control.stop.load(Ordering::Acquire));
    !control.stop.load(Ordering::Acquire)
}

/// Announced, and waiting for a request to quit. When app_server
/// restarts in place, the connection ends and the app announces itself
/// to the new one. An app_server from before the roster refuses the
/// announcement; its connection is kept until that server is replaced
/// (the connection ends), then the app announces itself to the new one.
fn announce(app_id: &str, control: &Control) {
    loop {
        if control.stop.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut client) = Client::connect() else {
            if !pause(control, Duration::from_millis(500)) {
                return;
            }
            continue;
        };
        // (No announcement without its socket in hand for withdrawal to
        // shut down: a detached thread must not be able to announce a
        // row after the app ended and lingers for the clipboard.)
        let Ok(closer) = client.closer() else {
            if !pause(control, Duration::from_millis(500)) {
                return;
            }
            continue;
        };
        *control.closer.lock().unwrap_or_else(|e| e.into_inner()) = Some(closer);
        if control.stop.load(Ordering::Acquire) {
            shutdown(control);
            return;
        }
        match client.announce(app_id) {
            Ok(pending) => {
                let first = pending.into_iter().map(Ok);
                for event in first.chain(client.into_subscribed_events()) {
                    match event {
                        Ok(Event::QuitRequested) => crate::proxy().send(QuitAsked),
                        Ok(_) => {}
                        Err(ClientError::Server(message)) if message.starts_with("bad request:") => break,
                        Err(_) => break,
                    }
                }
                *control.closer.lock().unwrap_or_else(|e| e.into_inner()) = None;
                if control.stop.load(Ordering::Acquire) {
                    return;
                }
            }
            Err(ClientError::Server(message)) if message.starts_with("bad request:") => {
                // An app_server from before the roster doesn't know
                // `Announce`: wait quietly on the connection until it is
                // replaced (an in-place upgrade closes it), then try the
                // new one.
                for _ in client.into_subscribed_events() {}
                *control.closer.lock().unwrap_or_else(|e| e.into_inner()) = None;
                if control.stop.load(Ordering::Acquire) {
                    return;
                }
            }
            Err(ClientError::Server(_)) => {
                // Refused for what the app said (a duplicate or
                // unverified identity): asking again won't change it.
                *control.closer.lock().unwrap_or_else(|e| e.into_inner()) = None;
                return;
            }
            Err(_) => {
                *control.closer.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        // (The same pause as the look's watch before it connects again.)
        if !pause(control, Duration::from_millis(500)) {
            return;
        }
    }
}

/// Has `f` run on the app's looper when Deskbar's Quit (or an agent's
/// `Request::QuitApp`) asks the app to quit: the app's own Quit, which
/// may ask the person first. Without one, every window is asked to close
/// as its close box would ask it, and the app quits once none is left
/// (`olo_interface::close_all_and_quit`). That default is only for an app
/// whose windows answer at once: one that says no (`close_requested`
/// false) keeps the app running, resident again, even if it closes itself
/// a moment later after asking the person. So an app listed in Deskbar
/// whose windows can ask before closing registers this and runs its own
/// Quit, as Mail does.
pub fn on_quit_requested(app: &mut AppCx, f: impl FnMut(&mut AppCx) + 'static) {
    app.looper().set_state(QuitHandler(Box::new(f)));
}

/// A request to quit came: the app's handler, or the default.
pub(crate) fn quit_asked(app: &mut AppCx) {
    let Some(QuitHandler(mut f)) = app.looper().take_state::<QuitHandler>() else {
        olo_interface::close_all_and_quit();
        return;
    };
    f(app);
    if app.looper().state::<QuitHandler>().is_none() {
        app.looper().set_state(QuitHandler(f));
    }
}
