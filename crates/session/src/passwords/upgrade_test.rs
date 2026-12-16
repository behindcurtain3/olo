//! The parent and its two children run in a disposable directory. Only
//! the session starts a new server. Passwords keeps its pid through exec.
use super::*;
use olo_protocol::passwords_link::{Message, retained};
use std::{
    env, fs,
    io::{Read, Write},
    os::{
        fd::{FromRawFd, IntoRawFd},
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    process::Stdio,
};

const CASE: &str = "OLO_TEST_RETAINED";
const HANG_GUARD: Duration = Duration::from_secs(75);
const TEST: &str = "passwords::upgrade_test::a_retained_passwords_can_check_again_after_upgrade";

fn child(name: &str, role: &str) -> Command {
    let mut cmd = Command::new(env::current_exe().unwrap().with_file_name(name));
    cmd.env(CASE, role).args(["--exact", TEST, "--nocapture"]);
    cmd
}

fn wait(fd: &impl AsFd) {
    let mut input = libc::pollfd { fd: fd.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: the caller keeps the descriptor for the whole wait.
    assert_eq!(unsafe { libc::poll(&mut input, 1, HANG_GUARD.as_millis() as i32) }, 1);
}

fn take() -> u8 {
    let mut byte = [0];
    io::stdin().read_exact(&mut byte).unwrap();
    byte[0]
}

fn signal(child: &mut Child, byte: u8) {
    child.stdin.as_mut().unwrap().write_all(&[byte]).unwrap();
}

fn offered(child: &mut Child) -> bool {
    let mut byte = [0];
    child.stderr.as_mut().unwrap().read_exact(&mut byte).unwrap();
    byte[0] == b'Y'
}

extern "C" fn ending(_: i32) {
    // SAFETY: an async-signal-safe write to the fixture's own pipe.
    unsafe { libc::write(2, b"Y".as_ptr().cast(), 1) };
}

fn launched() -> Link {
    let fd = env::var("OLO_PASSWORDS_FD").unwrap().parse().unwrap();
    // SAFETY: the fixture launcher passed this end to this child.
    retained::from_session(unsafe { OwnedFd::from_raw_fd(fd) }).unwrap()
}

fn program(role: &str) {
    if role == "old-server" {
        // SAFETY: this process stands in for the outgoing compositor.
        unsafe { libc::signal(libc::SIGTERM, ending as *const () as _) };
        io::stderr().write_all(b"Y").unwrap();
        if take() != 0 {
            std::process::exit(1)
        }
        return;
    }
    if role == "server" || role == "same-server" {
        if role == "same-server" {
            io::stderr().write_all(b"Y").unwrap();
        }
        // Hold startup before even taking the inherited descriptor.
        let mut start = UnixStream::connect("start").unwrap();
        let mut run = [0];
        start.read_exact(&mut run).unwrap();
        if run[0] == 0 {
            return;
        }
        let control = launched();
        wait(&control);
        let peer = control.accept(Role::Server).unwrap();
        wait(&peer);
        assert!(matches!(peer.receive(), Ok(Message::Check(9))));
        peer.send(Message::Decision { request: 9, interval: 0, until: 0 }).unwrap();
        return;
    }
    if role == "old" {
        let command = take();
        if matches!(command, b'C' | b'F') {
            // A cold start cannot use the window file or collect a spent
            // legacy offer. The new supervisor might not be running yet.
            let err = child(if command == b'C' { "olo-passwords" } else { "other" }, "repair").exec();
            panic!("upgrade exec failed: {err}");
        }
        let name = if command == b'X' { "olo-passwords" } else { "other" };
        let file = olo_xdg::runtime_dir().join(format!("olo-restore-{}.json", std::process::id()));
        fs::write(&file, r#"{"window":false,"search":"","unlocked":true}"#).unwrap();
        let err = child(name, "retained").env("OLO_RESTORE", file).exec();
        panic!("upgrade exec failed: {err}");
    }
    let control = if role == "repair" {
        // The old image's buffered stdin must not take a command
        // intended for the new image.
        io::stderr().write_all(b"Y").unwrap();
        if take() == b'E' {
            // The new agent has to arm its watch before the old supervisor
            // can answer. Knowing the name must not establish a connection.
            let watch = retained::repair_path();
            assert!(retained::reconnect().is_err());
            io::stderr().write_all(if watch.is_ok() { b"Y" } else { b"N" }).unwrap();
            take();
        }
        retained::reconnect().ok()
    } else {
        retained::connect().ok()
    };
    io::stderr().write_all(if control.is_some() { b"Y" } else { b"N" }).unwrap();
    let Some(control) = control else { return };
    let joined = retained::introduced(&control);
    let again = if role == "repair" { retained::reconnect() } else { retained::connect() };
    assert!(again.is_err(), "the offer could be used twice");
    io::stderr().write_all(if joined { b"Y" } else { b"N" }).unwrap();
    if joined {
        let peer = control.accept(Role::Passwords).unwrap();
        peer.send(Message::Check(9)).unwrap();
        wait(&peer);
        assert!(matches!(peer.receive(), Ok(Message::Decision { request: 9, until: 0, .. })));
    }
}

fn supervised(case: &str) {
    // SAFETY: only this disposable supervisor ignores SIGIO. Its pipes
    // tell us exactly when to process the queued connection.
    unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
    let start = UnixListener::bind("start").unwrap();
    let mut app = child("olo-passwords", "old").stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let unchanged = case == "unchanged-server";
    let mut stage = child("olo-app-server", if unchanged { "same-server" } else { "old-server" });
    stage.stdin(Stdio::piped()).stderr(Stdio::piped());
    let mut links = Links::default();
    let stranded = matches!(case, "stranded" | "wrong-binary") || unchanged;
    let mut old = if case == "server-only" || stranded { links.start("olo-app-server", stage).unwrap() } else { stage.spawn().unwrap() };
    assert!(offered(&mut old));
    let record = match case {
        "server-only" => Ok(Some(links.save().unwrap())),
        "stranded" | "unchanged-server" | "wrong-binary" => {
            // The 12.14.2 supervisor has introduced a pair in this login
            // and has since lost just the agent's control.
            links.connection = 9;
            links.serial = 3;
            links.login = [7; 16];
            links.server_online = true;
            Ok(Some(links.save().unwrap()))
        }
        "invalid" => Err(()),
        _ => Ok(None),
    };
    drop(links);
    // The saved child list does not contain private descriptors. They
    // travel only through the optional reader supplied at exec.
    let mut state = serde_json::json!({
        "display": "sample",
        "wayland_fd": UnixListener::bind("sample").unwrap().into_raw_fd(),
        "ipc_fd": UnixListener::bind("olo-sample.sock").unwrap().into_raw_fd(),
        "lock_fd": fs::File::create("sample.lock").unwrap().into_raw_fd(),
        "server": crate::Child::started(vec!["olo-app-server".into()], old.id() as i32),
        "shell": [crate::Child::started(vec!["olo-passwords".into(), "--agent".into()], app.id() as i32)],
        "backend": ["--exact", TEST, "--nocapture", "--", "--tty-udev"],
        "reloading": true
    });
    if case == "spent" || stranded {
        state["private_launch"] = true.into();
    }
    if unchanged {
        state["reloading"] = false.into();
        signal(&mut app, b'C');
        assert!(offered(&mut app), "agent did not exec");
        // Make /proc/<parent>/exe unreadable to this disposable child
        // until the supervisor upgrades. No capability is needed.
        // SAFETY: these calls affect only this fixture's supervisor.
        let dumpable = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
        assert!(matches!(dumpable, 0 | 1));
        // SAFETY: as above.
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0);
        signal(&mut app, b'E');
        let watching = offered(&mut app);
        // SAFETY: restore the fixture's original setting.
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, dumpable, 0, 0, 0) }, 0);
        assert!(watching, "the upgraded agent gave up before the supervisor could offer repair");
        let mut session = crate::Session::resume(serde_json::from_value(state).unwrap(), record);
        assert_eq!(session.server.pid, old.id() as i32);
        signal(&mut app, b'R');
        assert!(offered(&mut app), "no fresh control after the apps upgraded first");
        session.links.collect(Instant::now);
        assert!(offered(&mut app));
        let (mut release, _) = start.accept().unwrap();
        release.write_all(&[1]).unwrap();
        assert!(old.wait().unwrap().success() && app.wait().unwrap().success());
        return;
    }
    if case == "permissions" {
        fs::set_permissions(".", fs::Permissions::from_mode(0o750)).unwrap();
    }
    let early = matches!(case, "app-first" | "failed-stop");
    let (mut session, connected) = std::thread::scope(|scope| {
        let replace = scope.spawn(|| {
            // The supervisor is in reload and has sent SIGTERM. Keep the
            // old server alive until the first child has connected.
            assert!(offered(&mut old));
            let connected = early.then(|| {
                signal(&mut app, b'X');
                offered(&mut app)
            });
            signal(&mut old, u8::from(case == "failed-stop"));
            connected
        });
        let session = crate::Session::resume(serde_json::from_value(state).unwrap(), record);
        (session, replace.join().unwrap())
    });
    assert!(session.server.pid > 1 && session.links.server.is_some());
    let (mut release, _) = start.accept().unwrap();
    let failed = case == "failed-pair";
    if failed {
        release.write_all(&[0]).unwrap();
        assert_eq!(crate::wait_status(session.server.pid, HANG_GUARD), Some(0));
    }
    if case == "late" {
        session.links.collect(|| Instant::now() + Duration::from_secs(60));
    }
    let connected = connected.unwrap_or_else(|| {
        if stranded {
            signal(&mut app, if case == "wrong-binary" { b'F' } else { b'C' });
            assert!(offered(&mut app), "agent did not exec");
            signal(&mut app, b'R');
        } else {
            signal(&mut app, if case == "refused" { b'R' } else { b'X' });
        }
        offered(&mut app)
    });
    session.links.collect(Instant::now);
    let joined = connected && offered(&mut app);
    assert_eq!(session.links.passwords.is_some(), joined);
    if !failed {
        release.write_all(&[u8::from(joined)]).unwrap();
        assert_eq!(crate::wait_status(session.server.pid, HANG_GUARD), Some(0));
    }
    let pid = app.id();
    let output = app.wait_with_output().unwrap();
    session.links.retire_offer();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!fs::read_dir(".").unwrap().any(|e| e.unwrap().file_name().as_encoded_bytes().starts_with(b"op-")));
    eprintln!("{case} retained pid {pid}, connected {connected}, check answered {joined}");
    assert_eq!(joined, matches!(case, "neither" | "server-only" | "app-first" | "stranded"));
    assert_eq!(connected, joined || matches!(case, "refused" | "wrong-binary" | "failed-stop" | "failed-pair"));
}

#[test]
fn a_retained_passwords_can_check_again_after_upgrade() {
    if let Ok(role) = env::var(CASE) {
        std::thread::spawn(|| {
            std::thread::sleep(HANG_GUARD);
            eprintln!("hang guard waiting for private children");
            std::process::exit(2);
        });
        if env::var_os("OLO_WAYLAND_FD").is_some() {
            program("server");
        } else if matches!(role.as_str(), "old-server" | "old" | "retained" | "repair" | "same-server") {
            program(&role);
        } else {
            supervised(&role);
        }
        return;
    }
    let dir = tempfile::tempdir_in(env::temp_dir()).unwrap();
    let installed = dir.path().join("olo-session");
    fs::copy(env::current_exe().unwrap(), &installed).unwrap();
    for name in ["olo-app-server", "olo-passwords", "other"] {
        fs::hard_link(&installed, dir.path().join(name)).unwrap();
    }
    for case in ["stranded", "wrong-binary", "neither", "server-only", "app-first", "unchanged-server", "permissions", "spent", "invalid", "refused", "late", "failed-stop", "failed-pair"] {
        let home = dir.path().join(case);
        fs::create_dir(&home).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        // Another test may have forked while the copy was open for writing.
        let mut command = Command::new(&installed);
        command
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &home)
            .env("TMPDIR", &home)
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=absent")
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=absent")
            .env("OLO_REALTIME", "0")
            .env("OLO_NO_WAYLAND_PROXY", "1")
            .env(CASE, case)
            .args(["--exact", TEST, "--nocapture"]);
        let status = crate::spawn_just_copied(&mut command).wait().unwrap();
        assert!(status.success(), "{case}");
    }
}
