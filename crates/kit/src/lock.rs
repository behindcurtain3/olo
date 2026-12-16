//! Locking the session (the lock screen, apps/lock): a window the app
//! makes on every output, and on any output added while locked, until
//! [`unlock_session`]. Over app_server's ext-session-lock. The displays a
//! lock or login screen puts its password box on are followed by
//! [`watch_password_displays`].

use std::sync::Arc;

use olo_interface::{AppCx, Cx, SessionLockEvent, View, WindowHandle};

use crate::WindowOptions;

/// Locks the session: `build` makes the view covering each output
/// (named), in a window on a looper of its own; `on_event` hears, on the
/// app's looper, `Locked` (once), `Outputs` (each time the outputs
/// covered changed) and `Finished` (the lock was refused or ended:
/// quit), with the windows covering outputs now. A window whose output
/// went is closed and forgotten, and the output covered again if it
/// comes back, under the same name or another.
pub fn lock_session<V: View>(
    app: &mut AppCx,
    build: impl Fn(&str, &mut Cx<V>) -> V + Send + Sync + 'static,
    mut on_event: impl FnMut(SessionLockEvent, &[(String, WindowHandle<V>)], &mut AppCx) + 'static,
) -> olo_interface::Result<()> {
    let build = Arc::new(build);
    // Each window with the display it covers and that display's arrival:
    // a display plugged back in under the same name is covered again at
    // once, though the window of the one that went may still be closing.
    let mut covered: Vec<(String, u64, WindowHandle<V>)> = Vec::new();
    let mut told = false;
    olo_interface::lock_session(app, move |event, app| {
        let list = |covered: &[(String, u64, WindowHandle<V>)]| covered.iter().map(|(name, _, window)| (name.clone(), window.clone())).collect::<Vec<_>>();
        if event == SessionLockEvent::Finished {
            return on_event(event, &list(&covered), app);
        }
        let now: Vec<(String, u64)> = olo_interface::display_arrivals().into_iter().filter_map(|(name, arrival)| Some((name?, arrival))).collect();
        let before = covered.len();
        // A window whose display went (or came back as another) is closed
        // and forgotten.
        covered.retain(|(name, arrival, window)| {
            let here = now.iter().any(|(n, a)| n == name && a == arrival);
            if !here {
                window.close();
            }
            here && window.is_open()
        });
        let mut changed = covered.len() != before;
        for (name, arrival) in now {
            if covered.iter().any(|(n, a, _)| *n == name && *a == arrival) {
                continue;
            }
            let options = WindowOptions { lock_output: Some(name.clone()), panel: false, ..WindowOptions::new("Locked", 1.0, 1.0) };
            let (build, output) = (build.clone(), name.clone());
            covered.push((name, arrival, crate::open_window(options, move |cx| build(&output, cx))));
            changed = true;
        }
        if event == SessionLockEvent::Locked && !told {
            told = true;
            on_event(event, &list(&covered), app);
        } else if changed {
            on_event(SessionLockEvent::Outputs, &list(&covered), app);
        }
    })
}

/// Ends the lock (the person was let in): app_server has been told by
/// the time this returns.
pub fn unlock_session() {
    olo_interface::unlock_session();
}

/// Follows the displays a lock or login screen may put its password box
/// on: `told` hears them in `olo_protocol::password_displays`' order (the
/// main display first, dark ones last) now, and again each time app_server
/// says the displays changed (one plugged in, switched off, made the main
/// one). It runs on a thread of its own so typing never waits for it. It
/// subscribes before it reads the list, so no change comes between the
/// two unheard, and does both again each time it connects (after
/// app_server's reload), for as long as the program runs.
pub fn watch_password_displays(told: impl Fn(Vec<String>) + Send + 'static) {
    use olo_protocol::{Client, Event, EventKind, Reply, Request};
    use std::time::Duration;
    let spawned = std::thread::Builder::new().name("displays".into()).spawn(move || {
        let mut wait = Duration::from_millis(250);
        loop {
            if let Ok(events) = Client::connect().and_then(|c| c.into_events_of(&[EventKind::Outputs])) {
                // Subscribed, then the list as it is now. Without the list
                // the screens don't know which of them is lit, and only a
                // change would tell them: so it's tried again, subscribing
                // afresh, as if app_server were away (a review of #69).
                let Ok(Reply::Outputs { outputs }) = Client::connect().and_then(|mut c| c.request(&Request::Outputs)) else {
                    drop(events);
                    std::thread::sleep(wait);
                    wait = (wait * 2).min(Duration::from_secs(2));
                    continue;
                };
                wait = Duration::from_millis(250);
                told(olo_protocol::password_displays(&outputs));
                for event in events {
                    match event {
                        Ok(Event::OutputsChanged { outputs }) => told(olo_protocol::password_displays(&outputs)),
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
            // app_server is away (reloading): it comes back within
            // seconds, so the wait grows to two at most.
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_secs(2));
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("no watch of the displays for the password box: {e}");
    }
}
