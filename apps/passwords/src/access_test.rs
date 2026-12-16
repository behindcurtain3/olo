//! Each case runs Passwords in its own process. Only the child's private
//! display peer and its disposable local store answer it.
use super::*;
use crate::lock::LockMsg;
use olo_keychain::{CliQuery, read_reply};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    process::{Command, Stdio},
    sync::mpsc,
};

const CASE: &str = "OLO_PASSWORDS_CASE";
const GUARD: Duration = Duration::from_secs(75);

#[test]
#[ignore = "live: Passwords requests on a private olo-bus"]
fn passwords_questions_and_lock() {
    if let Ok(case) = std::env::var(CASE) {
        std::thread::spawn(|| {
            std::thread::sleep(GUARD);
            eprintln!("hang guard waiting for the Passwords test child");
            std::process::exit(2);
        });
        run_case(&case);
        return;
    }
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target")));
    let mut failures = Vec::new();
    for case in [
        "move",
        "late",
        "store",
        "cancel",
        "relock",
        "close",
        "reference",
        "cancel-write",
        "screen",
        "agent-screen",
        "setup",
        "edit",
        "public",
        "no-ssh",
        "private",
        "reload",
        "reload-locked",
        "reload-idle",
        "interrupted",
        "reload-abort",
        "reload-early",
        "reload-exec",
        "sleep",
        "open-now",
        "open-again",
        "open-hidden",
        "open-replaced",
        "open-other",
        "open-old",
        "open-stopped",
    ] {
        eprintln!("case {case}");
        let dir = test_dir::TestDir::new("pw");
        let address = format!("unix:path={}/bus", dir.display());
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .env_clear()
            .env(CASE, case)
            .env("HOME", &*dir)
            .env("TMPDIR", &*dir)
            .env("XDG_RUNTIME_DIR", &*dir)
            .env("XDG_CONFIG_HOME", &*dir)
            .env("OLO_HEADLESS", "1")
            .env("OLO_SOCKET", dir.join("display"))
            .env("OLO_PASSWORDS_KEYFILE", dir.join("key"))
            .env("OLO_1PASSWORD_SOCKET", dir.join("absent"))
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/absent", dir.display()))
            .args(["--ignored", "--exact", std::thread::current().name().unwrap(), "--nocapture"]);
        let restore = dir.join("restore");
        let saved = serde_json::json!({"unlocked":case == "interrupted","idle_secs":0,"window":case == "close","source":"All","selected":null,"search":""});
        std::fs::write(&restore, saved.to_string()).unwrap();
        if case.starts_with("open-") {
            child.env("WAYLAND_DISPLAY", "pw").env("OLO_APP_SERVER_SETTINGS", dir.join("settings"));
            let saved = Saved { source: Source::All, selected: None, search: "only in the old window".into(), window: case != "open-hidden", expected_open: true };
            std::fs::write(&restore, serde_json::to_vec(&saved).unwrap()).unwrap();
        }
        if !matches!(case, "sleep" | "open-now") {
            child.env("OLO_RESTORE", restore);
        }
        if case == "agent-screen" {
            child.env("OLO_SCREEN", "sam");
        }
        let mut bus = Command::new(target.join("debug/olo-bus"))
            .env_clear()
            .env("HOME", &*dir)
            .env("XDG_RUNTIME_DIR", &*dir)
            .args([&address, "--ready", "--with-parent"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pipe = bus.stdout.take().unwrap();
        let (ready, wait) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = ready.send(BufReader::new(pipe).lines().next());
        });
        let result = match wait.recv_timeout(GUARD) {
            Ok(Some(Ok(line))) if line == "ready" => child.status(),
            _ => Err(std::io::Error::other("private olo-bus did not start")),
        };
        let _ = bus.kill();
        bus.wait().unwrap();
        if !result.unwrap().success() {
            failures.push(case);
        }
    }
    assert!(failures.is_empty(), "failed cases {failures:?}");
}

fn display() {
    use olo_protocol::{PowerStatus, Reply, Request};
    let listener = UnixListener::bind(olo_protocol::socket_path().unwrap()).unwrap();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(socket);
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
                    let reply = match serde_json::from_str(&line).unwrap() {
                        Request::GetSettings => Reply::Settings { settings: Default::default() },
                        Request::PowerStatus => {
                            Reply::Power { status: PowerStatus { auto_approve_until: (std::env::var(CASE).as_deref() == Ok("public")).then_some(i64::MAX as u64), ..Default::default() } }
                        }
                        _ => Reply::Ok,
                    };
                    if writeln!(reader.get_mut(), "{}", serde_json::to_string(&reply).unwrap()).is_err() {
                        break;
                    }
                    line.clear();
                }
            });
        }
    });
}

fn request(request: Request) -> (Incoming, UnixStream) {
    Incoming::local(request, "sam".into(), std::process::id() as i32).unwrap()
}

fn search() -> Response {
    let (ask, socket) = request(Request::Search { query: "sample".into() });
    let proxy = APP.wait().lock().unwrap().proxy.clone();
    proxy.send(ask);
    read_reply(&socket).unwrap()
}

/// Only a normal open can ask Session to start the missing child. A
/// standalone that re-executes can ask for its window, never its state.
fn open_without_ssh(case: &str, home: &std::path::Path) {
    use olo_protocol::services::{Ask, socket_path};
    let settings = home.join("settings");
    let off = r#"{"security":{"passwords":{"ssh_agent":false}}}"#;
    std::fs::write(&settings, off).unwrap();
    let display = olo_xdg::display_name();
    let services = UnixListener::bind(socket_path(home, &display)).unwrap();
    let mut saved = None;
    for (args, inherited, extra) in [(vec![], true, false), (vec![], false, true), (vec![AGENT_FLAG.to_string()], false, false)] {
        assert!(!launch::hand_off(&args, inherited, extra, &mut saved));
        assert!(saved.is_none());
    }
    services.set_nonblocking(true).unwrap();
    assert_eq!(services.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    services.set_nonblocking(false).unwrap();

    let running = |pid: u32| serde_json::json!({"type":"services","services":[{"program":"olo-passwords","args":["--agent"],"pid":pid,"state":"running"}]}).to_string();
    let me = std::process::id();
    let changed = matches!(case, "open-replaced" | "open-other");
    let reply = match case {
        "open-old" => r#"{"type":"error","message":"unknown request"}"#.to_owned(),
        "open-stopped" => r#"{"type":"services","services":[{"program":"olo-passwords","args":["--agent"],"pid":0,"state":"stopped"}]}"#.to_owned(),
        _ if changed => running(me + 1),
        _ => running(me),
    };
    let visible = matches!(case, "open-now" | "open-again" | "open-replaced");
    let worker = std::thread::spawn(move || {
        let answer = |ask, reply: &str| {
            let mut peer = services.accept().unwrap().0;
            let line = BufReader::new(&peer).lines().next().unwrap().unwrap();
            assert_eq!(serde_json::from_str::<Ask>(&line).unwrap(), ask);
            writeln!(peer, "{reply}").unwrap();
        };
        answer(Ask::StartPasswordsIfWanted, &reply);
        if visible || changed {
            let listener = instance::Listener::new(APP_ID).unwrap();
            if changed {
                answer(Ask::List, &running(if visible { me } else { me + 1 }));
            }
            if !visible {
                return services;
            }
            let launch = listener.wait().unwrap();
            assert!(launch.args.is_empty() && launch.cwd.is_none());
        }
        services
    });
    let accepted = launch::hand_off(&[], false, false, &mut saved);
    assert_eq!(accepted, visible || case == "open-hidden");
    if case != "open-now" {
        let previous: Saved = serde_json::from_str(saved.as_ref().unwrap()).unwrap();
        assert_eq!(previous.search, "only in the old window");
        assert_eq!(previous.window, case != "open-hidden");
    }
    let services = worker.join().unwrap();
    services.set_nonblocking(true).unwrap();
    assert_eq!(services.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(std::fs::read_to_string(settings).unwrap(), off);
    assert!(!olo_xdg::ssh_agent_socket().exists() && !olo_keychain::socket_path().exists());
}

fn run_case(case: &str) {
    assert_eq!(std::env::var("OLO_HEADLESS").as_deref(), Ok("1"));
    let home = std::env::temp_dir();
    for (key, path) in [("HOME", home.clone()), ("XDG_RUNTIME_DIR", home.clone()), ("OLO_SOCKET", home.join("display")), ("OLO_PASSWORDS_KEYFILE", home.join("key"))] {
        assert_eq!(std::env::var_os(key).unwrap(), path);
    }
    assert!(!olo_system::env::readers_here());
    if case.starts_with("open-") {
        return open_without_ssh(case, &home);
    }
    if case == "sleep" {
        let (listening, ready) = mpsc::channel();
        let opener = std::thread::spawn(move || {
            ready.recv().unwrap();
            assert!(!olo_keychain::socket_path().exists() && !olo_xdg::ssh_agent_socket().exists());
            assert!(instance::forward(APP_ID, &[]));
        });
        let (_listener, agent) = receiver::listen_for_launch(|| listening.send(()).unwrap()).unwrap();
        assert!(!agent);
        opener.join().unwrap();
        return;
    }
    display();
    std::fs::create_dir_all(olo_kit::config_dir()).unwrap();
    std::fs::write(settings_path(), if case == "setup" { r#"{"local_only":false}"# } else { r#"{"local_only":true}"# }).unwrap();
    std::thread::spawn(main);
    if case == "agent-screen" {
        // An agent screen has an empty shared store until someone shares an item.
        assert!(matches!(search(), Response::Items { .. }));
        app().message(Box::new(ScreenLocked(true)));
        assert!(matches!(search(), Response::Items { .. }), "screen lock refused the agent's search");
        assert!(app().conn == Conn::Ready, "screen lock closed the shared store");
        return;
    }
    if case == "setup" {
        // Before setup there is no locked store to turn callers away.
        assert!(matches!(search(), Response::NotSetUp));
        {
            let mut a = app();
            a.security.lock_with_screen = false;
            a.message(Box::new(ScreenLocked(true)));
        }
        assert!(matches!(search(), Response::Locked), "a request reached setup during screen lock");
        return;
    }
    assert!(matches!(search(), Response::Locked), "a configured store must start locked");
    if case == "move" {
        // The submenu lists destinations. German distinguishes Archiv from Archivieren.
        olo_kit::words::set("de");
        let time = chrono::Utc::now();
        let item = ItemOverview {
            id: "1".into(),
            title: "Sam".into(),
            category: ItemCategory::Login,
            vault_id: "local".into(),
            websites: vec![],
            tags: vec![],
            created_at: time,
            updated_at: time,
            state: ItemState::Active,
        };
        let menu = app().move_to_submenu(&[item]);
        let archive = menu.find_action("archive").unwrap();
        assert_eq!(archive.label.to_string(), "Archiv");
        assert_eq!(archive.english.to_string(), "Archive");
        return;
    }
    // Hold replies at the app's message queue until the test delivers them.
    let (tx, rx) = mpsc::channel();
    let mut a = app();
    a.proxy = Proxy::new(move |msg| {
        let _ = tx.send(msg);
    });
    let answer = |a: &mut Passwords| loop {
        let msg = rx.recv().unwrap();
        if msg.is::<Approval>() {
            a.message(msg);
            break;
        }
    };
    if case == "interrupted" {
        assert!(a.lock.locked && !a.unlocked && !a.lock.cached);
        assert!(a.reload_failed, "a missing private handover left no explanation");
        a.store = Store::new(a.proxy.clone());
        a.open_verified(olo_login_key::vault_key(b"kim", [3; 16]), OpenSource::Prompt);
        while a.loading {
            let msg = rx.recv().unwrap();
            if msg.is::<FromStore>() {
                a.message(msg);
            }
        }
        assert!(a.unlocked);
        a.do_lock();
        assert!(!a.reload_failed, "the update notice returned on a later lock");
        return;
    }
    if case.starts_with("reload") {
        return reload_open(&mut a, rx, case);
    }
    if case == "private" {
        return private(&mut a, rx);
    }
    if case == "late" {
        let result = a.lock.checked(LockMsg::Face(olo_system::face::Look::Match));
        a.message(Box::new(ScreenLocked(true)));
        a.message(Box::new(ScreenLocked(false)));
        a.message(Box::new(result));
        assert!(a.lock.locked, "an old check unlocked Passwords");
        return;
    }
    let (loaded, pause) = mpsc::sync_channel(0);
    let (resume, go) = mpsc::channel();
    let go = Mutex::new(go);
    a.store = Store::new(Proxy::new(move |msg| {
        let reply = msg.downcast::<FromStore>().unwrap();
        let last = matches!(reply.reply, Reply::Loaded);
        if loaded.send(reply).is_ok() && last {
            let _ = go.lock().unwrap().recv();
        }
    }));
    let edit_key = || olo_login_key::vault_key(b"ana", [5; 16]);
    if case == "edit" {
        a.open_verified(edit_key(), OpenSource::Prompt);
    } else {
        let result = a.lock.checked(LockMsg::Face(olo_system::face::Look::Match));
        a.message(Box::new(result));
    }
    while a.loading {
        a.message(pause.recv().unwrap());
    }
    assert_eq!(a.conn, Conn::Ready);
    let session = cli::session_of(std::process::id() as i32).unwrap();
    if case == "store" {
        a.grants.allow(session);
        let (ask, socket) = request(Request::Cli { query: CliQuery::Vaults });
        a.keychain(ask);
        a.do_lock();
        resume.send(()).unwrap();
        assert!(!matches!(read_reply(&socket), Some(Response::Cli { .. })), "a queued read returned after lock");
        return;
    }
    resume.send(()).unwrap();
    let signin = || request(Request::Cli { query: CliQuery::Signin });
    if case == "public" {
        let (ask, _socket) = signin();
        a.keychain(ask);
        answer(&mut a);
        assert!(a.allow_shown.contains_key(&session), "public power status authorised op");
        assert!(!a.grants.check(session));
        return;
    }
    if case == "no-ssh" {
        a.security.ssh_agent = false;
        a.lock.cached = true;
        assert!(a.close_requested());
        assert!(a.return_to_dormancy);
        assert!(a.lock.locked && !a.lock.cached && !a.unlocked, "closing without SSH kept the vault open");
        return;
    }
    if matches!(case, "screen" | "edit") {
        if case == "screen" {
            assert!(a.unlocked && !a.lock.locked);
            a.security.lock_with_screen = false;
        }
        let pending = (case == "edit").then(|| {
            let mut editor = Editor::new_item(ItemCategory::Login, 0, None);
            editor.tags = "maps".into();
            a.editor = Some(editor);
            a.grants.allow(cli::Session::of_olo());
            let (ask, socket) = signin();
            a.keychain(ask);
            answer(&mut a);
            assert!(a.allow_shown.contains_key(&session));
            socket
        });
        a.message(Box::new(ScreenLocked(true)));
        if let Some(socket) = pending {
            assert!(!a.grants.check(cli::Session::of_olo()), "an unsaved edit kept a grant alive");
            assert!(a.allow_shown.is_empty() && read_reply(&socket).is_none());
            assert!(a.lock.locked && a.editor.is_none(), "an edit kept the vault open during a screen lock");
        } else {
            assert!(a.lock.locked && !a.unlocked && a.conn != Conn::Ready, "an old setting kept the store open during screen lock");
        }
        let (ask, socket) = signin();
        a.keychain(ask);
        assert!(a.waiting.is_empty() && a.cli_waiting.is_empty() && a.asking.is_empty(), "a request waited behind the locked screen");
        assert!(matches!(read_reply(&socket), Some(Response::Locked)));
        a.message(Box::new(ScreenLocked(false)));
        if case == "edit" {
            assert!(a.editor.is_none());
            a.open_verified(edit_key(), OpenSource::Prompt);
            while a.loading {
                a.message(pause.recv().unwrap());
            }
            assert_eq!(a.editor.as_ref().unwrap().tags, "maps");
        } else {
            assert!(a.main.is_none());
            let (ask, _socket) = signin();
            a.keychain(ask);
            assert!(a.main.is_some(), "the next caller got no unlock question");
            let result = a.lock.checked(LockMsg::Face(olo_system::face::Look::Match));
            a.message(Box::new(result));
            while a.loading {
                a.message(pause.recv().unwrap());
            }
            answer(&mut a);
            assert!(a.allow_shown.contains_key(&session), "the next sign-in got no Allow question");
        }
        return;
    }
    if case == "reference" {
        let (background, reply) = request(Request::BackgroundReference { reference: "op://Personal/sample/password".into() });
        a.keychain(background);
        assert!(a.reference_waiting.is_empty(), "a widget asked for permission");
        assert!(matches!(read_reply(&reply), Some(Response::Declined)));
        let (ask, socket) = request(Request::Reference { reference: "op://Personal/sample/password".into(), purpose: "sample".into() });
        a.keychain(ask);
        let key = a.reference_waiting[0].0.clone();
        drop(socket);
        a.answer_reference(&key, Grant::Always);
        assert!(a.allowed.is_empty(), "an abandoned question allowed the program permanently");
        return;
    }
    if case == "cancel-write" {
        let change = olo_keychain::ItemChange { category: Some("Login".into()), title: Some("sample".into()), ..Default::default() };
        let (ask, socket) = request(Request::Cli { query: CliQuery::Create { vault: None, change, dry_run: false } });
        a.keychain(ask);
        let question = *a.writing_shown.get(&session).expect("no question for a write");
        drop(socket);
        a.answer_write(question, session, WriteAnswer::Terminal);
        assert!(!a.grants.check_writes(session), "an abandoned write granted access");
        return;
    }
    let (ask, socket) = signin();
    a.keychain(ask);
    answer(&mut a);
    let shown = a.allow_shown.get(&session).expect("no Allow question");
    let question = shown.question;
    if case == "close" {
        assert!(a.agent && a.main.is_some());
        assert!(a.close_requested());
        a.answer_cli(session, question, true, None);
        assert!(!a.grants.check(session), "a closed question granted access");
        assert!(read_reply(&socket).is_none());
        assert!(a.main.is_none() && !a.leaving);
        let (ask, client) = request(Request::SshKeys);
        a.keychain(ask);
        assert!(matches!(read_reply(&client), Some(Response::SshKeys { .. })), "closing the window stopped SSH");
        return;
    }
    if case == "relock" {
        a.do_lock();
        a.answer_cli(session, question, true, None);
        assert!(!a.grants.check(session), "a late Allow restored a grant");
        assert!(read_reply(&socket).is_none());
        return;
    }
    drop(socket);
    let (ask, second) = signin();
    a.keychain(ask);
    a.answer_cli(session, question, true, None);
    assert!(!a.grants.check(session), "an abandoned question granted access to a new caller");
    answer(&mut a);
    a.message(Box::new(allow::Allowed { session, question, how: "a look" }));
    let next = a.allow_shown.get(&session).expect("the new question must stay open").window.clone();
    drop(a);
    next.messenger().send(olo_kit::widgets::alert::AlertMessage::Choose(1));
    assert!(matches!(read_reply(&second), Some(Response::Cli { .. })));
}

struct Notes(mpsc::Sender<(String, String, bool)>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notes {
    #[allow(clippy::too_many_arguments)] // The notification bus signature.
    fn notify(&self, _app: &str, _id: u32, _icon: &str, title: &str, body: &str, _actions: Vec<String>, hints: std::collections::HashMap<String, zbus::zvariant::OwnedValue>, _timeout: i32) -> u32 {
        let silent = hints.get("suppress-sound").is_some_and(|v| bool::try_from(v).unwrap_or(false));
        self.0.send((title.into(), body.into(), silent)).unwrap();
        1
    }
}

/// The socket pair is the session's. The fake display's public status
/// cannot provide a decision, even for the same caller.
fn private(a: &mut Passwords, rx: mpsc::Receiver<Box<dyn std::any::Any + Send>>) {
    use olo_protocol::passwords_link::{Link, Message, Method, Policy, Role};
    use std::os::fd::{AsFd, AsRawFd};
    let (server, s) = Link::local_pair().unwrap();
    let (passwords, p) = Link::local_pair().unwrap();
    Link::introduce(&server, &passwords, 7).unwrap();
    let peer = s.accept(Role::Server).unwrap();
    let _bridge = receiver::start(Some(reload::Launch { parent: p, record: None }), a.proxy.clone());
    let event = || loop {
        if let Ok(packet) = rx.recv().unwrap().downcast::<receiver::Event>() {
            return *packet;
        }
    };
    let next = || {
        let mut input = libc::pollfd { fd: peer.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: the peer owns this fd for the whole wait. The child
        // has its own hang guard.
        assert_eq!(unsafe { libc::poll(&mut input, 1, -1) }, 1);
        peer.receive().unwrap()
    };
    a.private_event(event());
    assert!(matches!(next(), Message::Ready));
    assert!(matches!(next(), Message::Check(olo_protocol::passwords_link::SYNC)));
    let deliver = |a: &mut Passwords, msg| {
        peer.send(msg).unwrap();
        a.private_event(event());
    };
    let mut state = Policy { locked: true, olo: true, unlock_with_screen: true, manual: false };
    let key = olo_login_key::vault_key(b"kim", [7; 16]);
    let screen = |cycle| Message::Screen(cycle, Method::Password(key.clone()));
    let (store, replies) = mpsc::channel();
    a.store = Store::new(Proxy::new(move |msg| {
        let _ = store.send(msg);
    }));
    let open = |a: &mut Passwords| {
        while a.loading {
            a.message(replies.recv().unwrap());
        }
        assert!(!a.lock.locked && a.conn == Conn::Ready);
        assert!(a.main.is_none(), "a hidden vault opened a window");
    };

    deliver(a, Message::State(1, state));
    deliver(a, Message::Sync { interval: 0, until: 0 });
    state.locked = false;
    deliver(a, Message::State(1, state));
    let generation = olo_keychain::socket_path().with_extension("unlock");
    assert!(a.lock.locked && a.main.is_none());
    for req in [Request::BackgroundSecrets { title: "Weather".into() }, Request::BackgroundReference { reference: "op://sam/weather/key".into() }] {
        let (ask, socket) = request(req);
        a.keychain(ask);
        assert!(a.waiting.is_empty() && a.main.is_none(), "a widget waited for an unlock or opened Passwords");
        assert!(matches!(read_reply(&socket), Some(Response::Locked)));
    }
    let (wake, unlocked) = mpsc::channel();
    let _watch = olo_kit::watch::watch([generation.clone()], move |_| {
        let _ = wake.send(());
    })
    .unwrap();
    assert!(!generation.exists());
    deliver(a, screen(1));
    assert_eq!(a.loading, receiver::UNLOCK_WITH_SCREEN, "the production gate was bypassed");
    if a.loading {
        open(a);
        use std::os::unix::fs::PermissionsExt;
        unlocked.recv().unwrap();
        assert_eq!(std::fs::read(&generation).unwrap(), b"1");
        assert_eq!(std::fs::metadata(&generation).unwrap().permissions().mode() & 0o777, 0o600);
        let (ask, socket) = request(Request::BackgroundSecrets { title: "Weather".into() });
        a.keychain(ask);
        assert!(matches!(read_reply(&socket), Some(Response::Secrets { .. })));
        a.close_store(false);
    }
    peer.send(screen(1)).unwrap();
    a.test_screen(event(), true);
    assert!(!a.loading, "the same unlock was spent twice");

    deliver(a, Message::State(2, Policy { locked: true, ..state }));
    deliver(a, Message::State(2, state));
    peer.send(screen(2)).unwrap();
    a.test_screen(event(), false);
    assert!(!a.loading && a.lock.locked, "a disabled receiver opened the vault");

    // A proof armed before the settings change cannot spend it afterwards.
    deliver(a, Message::State(3, Policy { locked: true, ..state }));
    deliver(a, Message::State(3, state));
    a.security.unlock_with_screen = false;
    peer.send(screen(3)).unwrap();
    a.test_screen(event(), true);
    assert!(!a.loading && a.lock.locked);
    a.security.unlock_with_screen = true;

    // Exercise the enabled path even before it ships.
    deliver(a, Message::State(3, Policy { locked: true, ..state }));
    deliver(a, Message::State(3, state));
    peer.send(screen(3)).unwrap();
    a.test_screen(event(), true);
    assert_eq!(a.opening, Some(OpenSource::Screen));
    deliver(a, Message::State(4, Policy { locked: true, ..state }));
    deliver(a, Message::State(4, state));
    peer.send(screen(4)).unwrap();
    a.test_screen(event(), true);
    open(a);

    a.do_lock();
    assert!(matches!(next(), Message::FileLock));
    deliver(a, Message::State(5, Policy { manual: true, ..state }));
    peer.send(screen(5)).unwrap();
    a.test_screen(event(), true);
    assert!(a.lock.locked && !a.lock.cached && !a.loading);
    deliver(a, Message::Approval(1, key.clone()));
    open(a);
    assert!(matches!(next(), Message::ExplicitUnlock(5)));
    assert!(matches!(peer.receive(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "confirmed before the server cleared File Lock");
    deliver(a, Message::State(6, state));
    assert!(matches!(next(), Message::Applied { interval: 1, cycle: 6, opened: true }));

    let caller = |a: &mut Passwords| {
        let (ask, socket) = request(Request::Cli { query: CliQuery::Signin });
        a.keychain(ask);
        let Message::Check(id) = next() else { panic!("op got no private check") };
        (id, socket)
    };
    let yes = |request| Message::Decision { request, interval: 1, until: i64::MAX as u64 };

    // The same caller gets a signature without an alert only for its
    // own positive decision. The private bus records what Deskbar sees.
    use onepassword::{ItemCreateParams, ItemField};
    let (tx, notes) = mpsc::channel();
    let _bus = zbus::blocking::connection::Builder::session().unwrap().name("org.freedesktop.Notifications").unwrap().serve_at("/org/freedesktop/Notifications", Notes(tx)).unwrap().build().unwrap();
    let mut item = ItemCreateParams::new(ItemCategory::SshKey, a.new_item_vault().unwrap(), "Sample");
    item.fields = vec![ItemField::new("private_key", "private key", ItemFieldType::SshKey, crate::sshkey::generate(crate::sshkey::Kind::Ed25519).unwrap())];
    a.store.send(Job::Create(Box::new(item), None));
    let (ask, socket) = request(Request::SshKeys);
    a.keychain(ask);
    let Some(Response::SshKeys { ref keys }) = read_reply(&socket) else { panic!("no sample key") };
    let sign = |a: &mut Passwords| {
        let request = Request::SshSign { key: keys[0].key.clone(), data: "U2FtcGxl".into(), flags: 0 };
        let (ask, socket) = Incoming::local(request, "Sample Editor".into(), std::process::id() as i32).unwrap();
        a.keychain(ask);
        let Message::Check(id) = next() else { panic!("SSH got no private check") };
        assert!(a.asking.is_empty() && a.allow_shown.is_empty());
        (id, socket)
    };
    let (id, socket) = sign(a);
    deliver(a, yes(id));
    assert!(a.asking.is_empty() && a.allow_shown.is_empty(), "started an approval or sensor wait");
    assert!(matches!(read_reply(&socket), Some(Response::SshSignature { ref signature }) if !signature.is_empty()));
    assert!(a.notifier.sync(GUARD));
    assert_eq!(notes.try_iter().collect::<Vec<_>>(), [("Auto approved".into(), "“Sample Editor” can sign in with your SSH keys.".into(), true)]);
    // The reader sees the unchanged policy before the UI has handled the
    // decision. A new check must still belong to this same SSH request.
    let (id, socket) = sign(a);
    peer.send(yes(id)).unwrap();
    peer.send(Message::State(7, state)).unwrap();
    let decision = event();
    let refresh = event();
    a.private_event(decision);
    a.private_event(refresh);
    let Ok(Message::Check(retry)) = peer.receive() else { panic!("a policy refresh sent SSH to the dialog") };
    assert_ne!(id, retry);
    deliver(a, yes(retry));
    assert!(a.asking.is_empty() && a.allow_shown.is_empty());
    assert!(matches!(read_reply(&socket), Some(Response::SshSignature { .. })));
    assert!(a.notifier.sync(GUARD) && notes.try_iter().count() == 1);
    let (id, socket) = sign(a);
    deliver(a, Message::Decision { request: id, interval: 1, until: 0 });
    loop {
        let msg = rx.recv().unwrap();
        if let Some(answer) = msg.downcast_ref::<Approval>() {
            assert_eq!(answer.ways, allow::Ways::default());
            a.message(msg);
            break;
        }
    }
    let (&session, asked) = a.allow_shown.iter().next().unwrap();
    assert!(asked.ssh && asked.window.is_open());
    a.answer_cli(session, asked.question, false, None);
    assert!(matches!(read_reply(&socket), Some(Response::Error { .. })));
    assert!(a.notifier.sync(GUARD) && notes.try_recv().is_err());

    // The note reports the permission, even if the store rejects the
    // change. It must never repeat the command or any of its arguments.
    let change = olo_keychain::ItemChange { category: Some("Login".into()), title: Some("Sample title".into()), ..Default::default() };
    let query = CliQuery::Create { vault: Some("Absent vault".into()), change, dry_run: false };
    let (ask, socket) = request(Request::Cli { query });
    a.keychain(ask);
    let Message::Check(id) = next() else { panic!("op got no private check") };
    deliver(a, yes(id));
    assert!(matches!(read_reply(&socket), Some(Response::Error { .. })));
    assert!(a.notifier.sync(GUARD));
    assert_eq!(notes.try_iter().collect::<Vec<_>>(), [("Auto approved".into(), "op can change your passwords.".into(), true)]);

    a.security.lock_minutes = 1;
    a.security.auto_sync = false;
    let due = a.last_use + Duration::from_secs(60);
    a.tick_at(due);
    let Message::Check(idle) = next() else { panic!("idle lock got no check") };
    deliver(a, yes(idle));
    a.tick_at(due);
    assert!(a.unlocked, "approval did not defer the idle lock");

    let (first, one) = caller(a);
    let (second, two) = caller(a);
    assert_ne!(first, second);
    deliver(a, yes(first));
    assert!(matches!(read_reply(&one), Some(Response::Cli { .. })));
    assert!(!a.grants.check(cli::session_of(std::process::id() as i32).unwrap()), "one use granted the terminal access");
    deliver(a, yes(first));
    deliver(a, Message::End(1));
    deliver(a, yes(second));
    assert!(!a.asking.is_empty(), "an expired decision authorised the second caller");
    assert!(a.notifier.sync(GUARD));
    assert_eq!(notes.try_iter().collect::<Vec<_>>(), [("Auto approved".into(), "op can use your passwords.".into(), true)]);
    a.tick_at(a.last_use + Duration::from_secs(60));
    let Message::Check(idle) = next() else { panic!("expiry did not restore the idle lock") };
    deliver(a, Message::Decision { request: idle, interval: 1, until: 0 });
    assert!(a.lock.locked && a.lock.cached, "the original idle deadline was lost");
    assert!(read_reply(&two).is_none(), "an expired decision reached another caller");

    a.security.manager = olo_protocol::PasswordManager::OnePassword;
    deliver(a, Message::Approval(2, key.clone()));
    assert!(matches!(next(), Message::Applied { interval: 2, opened: false, .. }));
    assert!(a.lock.locked && !a.loading);
    a.security.manager = olo_protocol::PasswordManager::Olo;
    deliver(a, Message::Approval(3, key));
    open(a);
    assert!(matches!(next(), Message::ExplicitUnlock(7)));
    assert!(matches!(next(), Message::Applied { interval: 3, cycle: 7, opened: true }));
    drop(peer);
    a.private_event(event());
    assert!(a.lock.locked && !a.lock.cached);
    assert!(a.notifier.sync(GUARD));
    assert_eq!(notes.try_iter().collect::<Vec<_>>(), [("Passwords".into(), "Passwords lost its connection. Olo will ask for approval again.".into(), true)]);

    // Session can replace only the direct socket. The new connection
    // cannot use the deadline, key or caller from its predecessor.
    Link::introduce(&server, &passwords, 8).unwrap();
    let fresh = s.accept(Role::Server).unwrap();
    a.private_event(event());
    assert!(matches!(fresh.receive(), Ok(Message::Ready)));
    assert!(matches!(fresh.receive(), Ok(Message::Check(olo_protocol::passwords_link::SYNC))));
    for msg in [Message::State(1, state), Message::Sync { interval: 0, until: 0 }, yes(id)] {
        fresh.send(msg).unwrap();
        a.private_event(event());
    }
    assert!(a.lock.locked && !a.lock.cached && !a.loading);
    assert!(a.notifier.sync(GUARD) && notes.try_recv().is_err());

    // Even a category template, which needs no vault, is refused while
    // the screen is locked. Only the new private pair may lift that lock.
    fresh.send(Message::State(2, Policy { locked: true, ..state })).unwrap();
    a.private_event(event());
    a.do_lock();
    assert!(matches!(fresh.receive(), Ok(Message::FileLock)));
    drop(fresh);
    a.private_event(event());
    a.message(Box::new(ScreenLocked(false)));
    let (ask, reply) = request(Request::Cli { query: CliQuery::Template { category: None } });
    a.keychain(ask);
    assert!(matches!(read_reply(&reply), Some(Response::Locked)), "losing a private socket cleared the screen lock");

    // The replacement knows nothing of the local File > Lock yet.
    Link::introduce(&server, &passwords, 9).unwrap();
    let repaired = s.accept(Role::Server).unwrap();
    a.private_event(event());
    assert!(matches!(repaired.receive(), Ok(Message::Ready)));
    assert!(matches!(repaired.receive(), Ok(Message::Check(olo_protocol::passwords_link::SYNC))));
    repaired.send(Message::State(1, state)).unwrap();
    a.private_event(event());
    assert!(matches!(repaired.receive(), Ok(Message::FileLock)), "the repaired link forgot File > Lock");
}

/// Drive both images of the private receiver. The old one stops reading
/// before Replace is queued. The worker and the direct socket are new.
fn reload_open(a: &mut Passwords, rx: mpsc::Receiver<Box<dyn std::any::Any + Send>>, case: &str) {
    use olo_protocol::passwords_link::{
        Link, Message, Policy, Role,
        reload::{Control, Exchange, Phase},
    };
    use std::os::fd::{AsFd, AsRawFd};
    let (server, s) = Link::local_pair().unwrap();
    let (passwords, p) = Link::local_pair().unwrap();
    let old = receiver::start(Some(reload::Launch { parent: p, record: None }), a.proxy.clone());
    let next = |link: &Link| {
        let mut fd = libc::pollfd { fd: link.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: the child has a hang guard and the descriptor belongs to link.
        assert_eq!(unsafe { libc::poll(&mut fd, 1, -1) }, 1);
    };
    let event = |a: &mut Passwords, private: bool| loop {
        let msg = rx.recv().unwrap();
        if msg.is::<receiver::Event>() || (!private && msg.is::<FromStore>()) {
            a.message(msg);
            return;
        }
    };
    let locked = case == "reload-locked";
    let idle = case == "reload-idle";
    let policy = Policy { locked: false, olo: true, unlock_with_screen: true, manual: false };
    let ready = |a: &mut Passwords, link: &Link, locked| {
        next(link);
        assert!(matches!(link.receive(), Ok(Message::Ready)));
        next(link);
        assert!(matches!(link.receive(), Ok(Message::Check(olo_protocol::passwords_link::SYNC))));
        link.send(Message::State(1, Policy { locked, ..policy })).unwrap();
        if link.connection() == 8 {
            link.send(Message::Sync { interval: 5, until: if idle || locked { 0 } else { i64::MAX as u64 } }).unwrap();
        } else {
            // Old servers answer the first Check like any other.
            link.send(Message::Decision { request: olo_protocol::passwords_link::SYNC, interval: 5, until: 0 }).unwrap();
        }
        for _ in 0..3 {
            event(a, true);
        }
    };
    Link::introduce(&server, &passwords, 7).unwrap();
    let peer = s.accept(Role::Server).unwrap();
    a.store = Store::new(a.proxy.clone());
    ready(a, &peer, false);
    next(&passwords);
    assert!(matches!(passwords.control(Role::Passwords), Ok(Control::Online(7))));
    a.open_verified(olo_login_key::vault_key(b"sam", [8; 16]), OpenSource::Prompt);
    while a.loading {
        event(a, false);
    }
    // The first browser paint has moved focus from the password field to the list.
    assert!(std::mem::take(&mut a.unlocked));
    let x = Exchange { login: [9; 16], serial: 1, old: 7, new: 8, server: std::process::id() as i32, replacing: Role::Server };
    passwords.change(Role::Passwords, x, Phase::Begin, None).unwrap();
    next(&passwords);
    assert!(matches!(passwords.control(Role::Passwords), Ok(Control::Change(y, Phase::Prepared, None)) if x == y));
    let abort = |a: &mut Passwords| {
        passwords.change(Role::Passwords, x, Phase::Abort, None).unwrap();
        Link::introduce(&server, &passwords, 9).expect("Passwords stopped listening after Abort");
        let replacement = s.accept(Role::Server).unwrap();
        event(a, true);
        assert!(a.reload_failed, "an aborted handover left no explanation");
        next(&passwords);
        assert!(matches!(passwords.control(Role::Passwords), Ok(Control::Online(9))));
        ready(a, &replacement, false);
        assert!(a.lock.locked && !a.lock.cached && !a.loading);
    };
    if case == "reload-early" {
        return abort(a);
    }
    passwords.change(Role::Passwords, x, Phase::Replace, None).unwrap();
    Link::introduce(&server, &passwords, 8).unwrap();
    let fresh = s.accept(Role::Server).unwrap();
    // The original idle deadline is past. Only an active interval
    // can keep the vault open without changing that deadline.
    a.security.lock_minutes = 1;
    a.last_use = Instant::now() - Duration::from_secs(120);
    let last = a.last_use;
    let capture = a.capture();
    let reader = old.reader(false, capture).unwrap();
    if case == "reload-exec" {
        drop(reader);
        old.exec_failed();
        next(&passwords);
        assert!(matches!(passwords.control(Role::Passwords), Ok(Control::Change(y, Phase::Abort, None)) if x == y));
        return abort(a);
    }
    // SAFETY: only this test owns the one-use reader.
    let reader = unsafe { Link::resume(std::os::fd::IntoRawFd::into_raw_fd(reader).to_string().into()) }.unwrap();
    let launch = reload::Launch::claim(reader, std::process::id() as i32).unwrap();
    a.store = Store::new(a.proxy.clone());
    a.receiver = Default::default();
    a.lock.cached = false;
    let _new = receiver::start(Some(launch), a.proxy.clone());
    next(&passwords);
    assert!(matches!(passwords.control(Role::Passwords), Ok(Control::Change(y, Phase::Joined, None)) if y == x));
    assert!(matches!(fresh.receive(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    assert!(a.lock.locked);
    if case == "reload-abort" {
        return abort(a);
    }
    passwords.change(Role::Passwords, x, Phase::Commit, None).unwrap();
    ready(a, &fresh, locked);
    if locked || idle {
        assert!(a.lock.locked && !a.loading && !a.unlocked);
        if locked {
            fresh.send(Message::State(1, policy)).unwrap();
            event(a, true);
        }
        assert!(a.open_cached(), "lost the verified key under the locked screen");
    }
    while a.loading {
        event(a, false);
    }
    assert!(a.unlocked && a.main.is_none(), "the replacement lost the hidden open vault");
    if !locked && !idle {
        next(&fresh);
        assert!(matches!(fresh.receive(), Ok(Message::Applied { interval: 5, cycle: 1, opened: true })));
        assert!(a.last_use <= last, "the update reset the idle interval");
    }
    drop(passwords);
    old.abort();
}
