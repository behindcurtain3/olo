//! app_server's settings (what Preferences changes) for apps that follow
//! some of them. Outside Olo (no `$OLO_SOCKET`) there are none.

use std::time::Duration;

use olo_protocol::{Client, Event, EventKind, PowerStatus, Reply, Request, Settings};

/// The settings now, asked once (a local round trip; fine at startup).
pub fn current() -> Option<Settings> {
    olo_protocol::socket_path()?;
    match Client::connect().ok()?.answers_within(Duration::from_secs(3)).request(&Request::GetSettings).ok()? {
        Reply::Settings { settings } => Some(settings),
        _ => None,
    }
}

/// app_server's power status now, asked once (a local round trip).
pub fn power_now() -> Option<PowerStatus> {
    olo_protocol::socket_path()?;
    match Client::connect().ok()?.answers_within(Duration::from_secs(3)).request(&Request::PowerStatus).ok()? {
        Reply::Power { status } => Some(status),
        _ => None,
    }
}

/// Call `f` with the settings on a thread: now, after every change, and
/// again after app_server restarts.
pub fn watch(f: impl Fn(Settings) + Send + 'static) {
    watch_status(move |s| {
        if let Some(s) = s {
            f(s);
        }
    });
}

/// Like [`watch`], also calling `f(None)` when subscribing or reading the
/// initial snapshot fails, before retrying.
pub fn watch_status(f: impl Fn(Option<Settings>) + Send + 'static) {
    if olo_protocol::socket_path().is_none() {
        return;
    }
    std::thread::Builder::new()
        .name("settings-watch".into())
        .spawn(move || {
            loop {
                // Subscribe before reading the snapshot so a change
                // between GetSettings and SubscribeTo is queued on the
                // event stream instead of missed. Drop the subscription
                // and retry if the initial snapshot fails.
                if let Ok(client) = Client::connect()
                    && let Ok(events) = client.into_events_of(&[EventKind::Settings])
                    && let Some(s) = current()
                {
                    f(Some(s));
                    for event in events {
                        if let Ok(Event::SettingsChanged { settings }) = event {
                            f(Some(settings));
                        }
                    }
                } else {
                    f(None);
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
        .ok();
}

/// Call `f` on a thread with app_server's power status: now, after every
/// change (the screen locking, the displays sleeping, …), and again after
/// app_server restarts.
pub fn watch_power(f: impl Fn(PowerStatus) + Send + 'static) {
    if olo_protocol::socket_path().is_none() {
        return;
    }
    std::thread::Builder::new()
        .name("power-watch".into())
        .spawn(move || {
            loop {
                if let Ok(mut c) = Client::connect()
                    && let Ok(Reply::Power { status }) = c.request(&Request::PowerStatus)
                {
                    f(status);
                }
                if let Ok(client) = Client::connect()
                    && let Ok(events) = client.into_events_of(&[EventKind::Power])
                {
                    for event in events {
                        if let Ok(Event::PowerChanged { status }) = event {
                            f(status);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
        .ok();
}

/// Change the settings: `edit` is given the current ones and app_server
/// gets the result (and tells every app that follows them). On a thread,
/// so it never holds up the UI; false outside Olo.
/// Whether `app_id`'s windows are grouped (share one frame, a tab each:
/// the default) in `settings`.
pub fn groups_windows(settings: &Settings, app_id: &str) -> bool {
    !settings.tiling.ungrouped_apps.iter().any(|a| a == app_id)
}

/// Group `app_id`'s windows, or not (Deskbar's and Tracker's Group
/// Windows), off the UI thread as `update`.
pub fn set_groups_windows(app_id: &str, on: bool) -> bool {
    let app = app_id.to_owned();
    update(move |s| {
        s.tiling.ungrouped_apps.retain(|a| *a != app);
        if !on {
            s.tiling.ungrouped_apps.push(app);
        }
    })
}

pub fn update(edit: impl FnOnce(&mut Settings) + Send + 'static) -> bool {
    if olo_protocol::socket_path().is_none() {
        return false;
    }
    std::thread::Builder::new()
        .name("settings-update".into())
        .spawn(move || {
            if let Some(mut s) = current() {
                edit(&mut s);
                if let Ok(mut c) = Client::connect() {
                    let _ = c.request(&Request::SetSettings { settings: s });
                }
            }
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        sync::mpsc,
        time::Duration,
    };

    use olo_protocol::PasswordManager;

    use super::*;

    const HANG_GUARD: Duration = Duration::from_secs(75);

    fn settings_with(manager: PasswordManager) -> Settings {
        let mut s = Settings::default();
        s.security.passwords.manager = manager;
        s
    }

    fn send_reply(stream: &mut UnixStream, reply: &Reply) -> std::io::Result<()> {
        let mut bytes = serde_json::to_vec(reply).unwrap();
        bytes.push(b'\n');
        stream.write_all(&bytes)
    }

    fn read_request(stream: &UnixStream) -> Option<Request> {
        let mut line = String::new();
        let n = BufReader::new(stream).read_line(&mut line).ok()?;
        (n > 0).then(|| serde_json::from_str(&line).ok()).flatten()
    }

    fn run_in_child(child_env: &str, test_name: &str, body: impl FnOnce(&std::path::Path)) {
        if std::env::var_os(child_env).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let sock = dir.path().join("o");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test_name, "--nocapture"])
                .env_clear()
                .env(child_env, "1")
                .env("HOME", dir.path())
                .env("TMPDIR", dir.path())
                .env("XDG_RUNTIME_DIR", dir.path())
                .env("OLO_SOCKET", &sock)
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && report.contains("test result: ok. 1 passed;"), "{report}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        std::thread::spawn(|| {
            std::thread::sleep(HANG_GUARD);
            std::process::exit(2);
        });
        let sock = olo_protocol::socket_path().expect("OLO_SOCKET set in child");
        body(&sock);
    }

    /// A settings change that lands right after the initial GetSettings
    /// snapshot must still reach `watch`, not fall into a gap before
    /// SubscribeTo.
    #[test]
    fn watch_does_not_miss_a_change_between_snapshot_and_subscription() {
        run_in_child("OLO_TEST_SETTINGS_WATCH_GAP", std::thread::current().name().unwrap(), |sock| {
            enum Note {
                Saw(PasswordManager),
                MissedGap,
            }
            let listener = UnixListener::bind(sock).unwrap();
            let (tx, rx) = mpsc::channel();
            let server_tx = tx.clone();
            std::thread::spawn(move || {
                let mut subscribers: Vec<UnixStream> = Vec::new();
                let mut got_settings = false;
                let mut subscribed = false;
                for mut stream in listener.incoming().flatten() {
                    let Some(req) = read_request(&stream) else { continue };
                    match req {
                        Request::SubscribeTo { .. } | Request::Subscribe => {
                            let _ = send_reply(&mut stream, &Reply::Ok);
                            subscribed = true;
                            if got_settings {
                                // Client fetched the snapshot before subscribing, so
                                // the broadcast to OnePassword reached no subscriber.
                                drop(stream);
                                let _ = server_tx.send(Note::MissedGap);
                                break;
                            }
                            subscribers.push(stream);
                        }
                        Request::GetSettings => {
                            let _ = send_reply(&mut stream, &Reply::Settings { settings: settings_with(PasswordManager::Olo) });
                            got_settings = true;
                            let changed = Reply::Event { event: Event::SettingsChanged { settings: settings_with(PasswordManager::OnePassword) } };
                            for sub in &mut subscribers {
                                let _ = send_reply(sub, &changed);
                            }
                            if subscribed {
                                drop(subscribers);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            });

            watch(move |s| {
                let _ = tx.send(Note::Saw(s.security.passwords.manager));
            });

            let mut seen = Vec::new();
            loop {
                match rx.recv_timeout(HANG_GUARD).expect("settings watch stalled") {
                    Note::Saw(m) => {
                        seen.push(m);
                        if m == PasswordManager::OnePassword {
                            break;
                        }
                    }
                    Note::MissedGap => panic!("watch missed change between initial GetSettings and SubscribeTo (saw only {seen:?})"),
                }
            }
            assert_eq!(seen.last(), Some(&PasswordManager::OnePassword));
        });
    }

    /// If the initial GetSettings snapshot fails, `watch` must drop the
    /// subscription and retry rather than sitting subscribed without an
    /// initial snapshot.
    #[test]
    fn watch_retries_when_initial_snapshot_fails() {
        run_in_child("OLO_TEST_SETTINGS_WATCH_RETRY", std::thread::current().name().unwrap(), |sock| {
            enum Note {
                Saw(PasswordManager),
                SubDropped,
                SubscribedAfterFailedSnapshot,
            }
            let listener = UnixListener::bind(sock).unwrap();
            let (tx, rx) = mpsc::channel();
            let server_tx = tx.clone();
            std::thread::spawn(move || {
                let mut subs = 0usize;
                let mut gets = 0usize;
                let mut failed_first = false;
                let mut active_subs = Vec::new();
                for mut stream in listener.incoming().flatten() {
                    let Some(req) = read_request(&stream) else { continue };
                    match req {
                        Request::SubscribeTo { .. } | Request::Subscribe => {
                            let _ = send_reply(&mut stream, &Reply::Ok);
                            if failed_first && subs == 0 {
                                let _ = server_tx.send(Note::SubscribedAfterFailedSnapshot);
                                break;
                            }
                            subs += 1;
                            if subs == 1 {
                                let mut watch_eof = stream.try_clone().unwrap();
                                let eof_tx = server_tx.clone();
                                std::thread::spawn(move || {
                                    let mut buf = [0u8; 1];
                                    let _ = watch_eof.read(&mut buf);
                                    let _ = eof_tx.send(Note::SubDropped);
                                });
                            }
                            active_subs.push(stream);
                        }
                        Request::GetSettings => {
                            gets += 1;
                            if gets == 1 {
                                failed_first = true;
                                // Close without replying so current() returns None.
                                drop(stream);
                            } else {
                                let _ = send_reply(&mut stream, &Reply::Settings { settings: settings_with(PasswordManager::OnePassword) });
                            }
                        }
                        _ => {}
                    }
                }
            });

            watch(move |s| {
                let _ = tx.send(Note::Saw(s.security.passwords.manager));
            });

            let mut sub_dropped = false;
            loop {
                match rx.recv_timeout(HANG_GUARD).expect("settings watch retry stalled") {
                    Note::SubDropped => sub_dropped = true,
                    Note::SubscribedAfterFailedSnapshot => panic!("watch subscribed without retrying after failed initial GetSettings"),
                    Note::Saw(m) => {
                        assert_eq!(m, PasswordManager::OnePassword);
                        assert!(sub_dropped, "first subscription should be dropped before retry");
                        break;
                    }
                }
            }
        });
    }
}
