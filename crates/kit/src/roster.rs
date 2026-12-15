//! An application listed in Deskbar with no windows open
//! ([`stay_resident`](crate::stay_resident)), or kept off the list
//! ([`background_app`](crate::background_app), BeOS's
//! `B_BACKGROUND_APP`). A listed app announces itself to app_server
//! (`Request::Announce`) on a connection of its own and keeps that
//! connection open. When it closes, the app leaves the list, however the
//! app ended. Deskbar's Quit comes over the same connection
//! (`Event::QuitRequested`) and runs on the app's looper as
//! [`on_quit_requested`] says. The thread sleeps in a read, so an idle
//! app costs nothing.

use std::{
    sync::{
        Once,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use olo_protocol::{Client, ClientError, Event, Request};

use crate::AppCx;

static BACKGROUND: AtomicBool = AtomicBool::new(false);
static ANNOUNCED: Once = Once::new();

/// Sent to the app's looper when app_server passes on a request to quit.
pub(crate) struct QuitAsked;

/// What the app does when asked to quit from outside, on its looper.
struct QuitHandler(Box<dyn FnMut(&mut AppCx)>);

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
        let app_id = app_id.to_owned();
        let _ = std::thread::Builder::new().name("roster".into()).spawn(move || announce(&app_id));
    });
}

/// Announced, and waiting for a request to quit. When app_server
/// restarts in place, the connection ends and the app announces itself
/// to the new one. An app_server from before the roster refuses the
/// announcement, and the app stays off a list that isn't there.
fn announce(app_id: &str) {
    loop {
        if let Ok(mut client) = Client::connect() {
            match client.request(&Request::Announce { app_id: app_id.to_owned() }) {
                Err(ClientError::Server(_)) => return,
                Ok(_) => {
                    if let Ok(events) = client.into_events_of(&[]) {
                        for event in events {
                            if let Ok(Event::QuitRequested) = event {
                                crate::proxy().send(QuitAsked);
                            }
                        }
                    }
                }
                Err(_) => {}
            }
        }
        // (The same pause as the look's watch before it connects again.)
        std::thread::sleep(Duration::from_millis(500));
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
