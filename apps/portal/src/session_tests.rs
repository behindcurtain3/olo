//! An isolated desktop portal, two frontend connections and a display
//! peer that can hold a grant reply across a session change.
use crate::portal;
use olo_protocol::{Reply, Request};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixListener,
    process::{Command, Stdio},
    sync::mpsc,
};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder},
    zvariant::{ObjectPath, OwnedValue},
};

const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(75);

#[test]
#[ignore = "live: session teardown on a private olo-bus"]
fn closing_a_session_releases_only_its_own_grants() {
    if std::env::var_os("OLO_PORTAL_CHILD").is_some() {
        std::thread::spawn(|| {
            std::thread::sleep(HANG_GUARD);
            eprintln!("hang guard waiting for the private portal");
            std::process::exit(2);
        });
        exercise();
        return;
    }
    let home = std::env::temp_dir().join(format!("portal-{}", std::process::id()));
    std::fs::create_dir(&home).unwrap();
    let address = format!("unix:path={}/bus", home.display());
    let exe = std::env::current_exe().unwrap();
    let target = std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target")));
    let mut child = Command::new(exe);
    child
        .env_clear()
        .env("OLO_PORTAL_CHILD", "1")
        .env("HOME", &home)
        .env("TMPDIR", &home)
        .env("XDG_RUNTIME_DIR", &home)
        .env("OLO_SOCKET", home.join("display"))
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/absent", home.display()))
        .args(["--ignored", "--exact", std::thread::current().name().unwrap(), "--nocapture"]);
    let mut bus =
        Command::new(target.join("debug/olo-bus")).env_clear().env("HOME", &home).env("XDG_RUNTIME_DIR", &home).args([&address, "--ready", "--with-parent"]).stdout(Stdio::piped()).spawn().unwrap();
    let stdout = bus.stdout.take().unwrap();
    let (ready, wait) = mpsc::channel();
    let reader = std::thread::Builder::new().spawn(move || {
        let _ = ready.send(BufReader::new(stdout).lines().next());
    });
    let result = match wait.recv_timeout(HANG_GUARD) {
        Ok(Some(Ok(line))) if line == "ready" => child.status(),
        _ => Err(std::io::Error::other("the private bus did not signal readiness")),
    };
    let _ = bus.kill();
    let stopped = bus.wait();
    let joined = reader.map(|thread| thread.join());
    std::fs::remove_dir_all(home).unwrap();
    stopped.unwrap();
    joined.unwrap().unwrap();
    assert!(result.unwrap().success());
}

const SESSION: &str = "org.freedesktop.impl.portal.Session";
const CAST: &str = "org.freedesktop.impl.portal.ScreenCast";
const REMOTE: &str = "org.freedesktop.impl.portal.RemoteDesktop";
const KEYS: &str = "org.freedesktop.impl.portal.GlobalShortcuts";
type Options = HashMap<String, OwnedValue>;

fn exercise() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let (send, events) = mpsc::channel();
    let backend = portal::serve(Some(&address), move |event| send.send(event).unwrap()).unwrap();
    let connect = || Builder::address(address.as_str()).unwrap().build().unwrap();
    let owner = connect();
    let other = connect();
    let request = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/example/pick").unwrap();
    let path = ObjectPath::try_from("/org/freedesktop/portal/desktop/session/example/share").unwrap();
    let session = |who: &Connection, path: &ObjectPath<'_>| Proxy::new_owned(who.clone(), portal::NAME, path.to_owned(), SESSION).unwrap();
    let service = |who: &Connection, interface: &'static str| Proxy::new_owned(who.clone(), portal::NAME, portal::PATH, interface).unwrap();
    let create = |who: &Connection, interface| {
        let (code, _): (u32, Options) = service(who, interface).call("CreateSession", &(&request, &path, "example", Options::new())).unwrap();
        code
    };
    let close = |who: &Connection| session(who, &path).call::<_, _, ()>("Close", &());
    let select = || {
        let (code, _): (u32, Options) = service(&owner, REMOTE).call("SelectDevices", &(&request, &path, "example", Options::new())).unwrap();
        code
    };
    let monitor = |path: &ObjectPath<'_>| {
        let reply: u32 = service(&owner, "org.freedesktop.impl.portal.Inhibit").call("CreateMonitor", &(&request, path, "example", "")).unwrap();
        assert_eq!(reply, 2);
    };
    // The desktop portal closes a refused monitor without an app Close.
    monitor(&path);
    close(&owner).expect("the frontend can finish a refused monitor");
    assert!(matches!(close(&owner), Err(zbus::Error::MethodError(name, ..)) if name.as_str() == "org.freedesktop.DBus.Error.UnknownObject"));

    assert_eq!(create(&owner, REMOTE), 0);
    assert_eq!(create(&owner, CAST), 2);
    assert_eq!(create(&owner, KEYS), 2);
    assert!(matches!(close(&other), Err(zbus::Error::MethodError(name, ..)) if name.as_str() == "org.freedesktop.DBus.Error.AccessDenied"));
    assert_eq!(select(), 0);
    let (code, _): (u32, Options) = service(&owner, KEYS).call("ListShortcuts", &(&request, &path)).unwrap();
    assert_eq!(code, 2);
    // Deskbar and a stream loss can both race a Close in the frontend.
    let object = session(&owner, &path);
    let mut signals = object.receive_all_signals().unwrap();
    portal::end(&backend, path.as_str(), None);
    portal::end(&backend, path.as_str(), None);
    // A marker from the same connection bounds the observed signals.
    backend.emit_signal(None::<&str>, &path, SESSION, "Barrier", &()).unwrap();
    for expected in ["Closed", "Barrier"] {
        let signal = signals.next().unwrap();
        assert_eq!(signal.header().member().unwrap().as_str(), expected);
    }
    assert_eq!(select(), 2);
    assert!(matches!(close(&other), Err(zbus::Error::MethodError(name, ..)) if name.as_str() == "org.freedesktop.DBus.Error.AccessDenied"));
    close(&owner).expect("Close crossed the local stop");
    assert!(matches!(close(&owner), Err(zbus::Error::MethodError(name, ..)) if name.as_str() == "org.freedesktop.DBus.Error.UnknownObject"));
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Ended));
    assert!(events.try_recv().is_err());

    // On Closed the frontend can immediately reuse the path without
    // sending Close. Only that owner can replace the outstanding reply.
    assert_eq!(create(&owner, CAST), 0);
    portal::end(&backend, path.as_str(), None);
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Ended));
    assert_eq!(create(&other, REMOTE), 2);
    assert!(close(&other).is_err());
    assert_eq!(create(&owner, REMOTE), 0, "Closed permits immediate reuse without Close");
    assert_eq!(select(), 0);
    close(&owner).unwrap();
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Ended));

    // The frontend goes away while the person is deciding.
    let leaving = connect();
    assert_eq!(create(&leaving, REMOTE), 0);
    let start = |who: &Connection| {
        let remote = service(who, REMOTE);
        let args = (request.clone(), path.clone(), "example", "", Options::new());
        let call = std::thread::spawn(move || remote.call::<_, _, (u32, Options)>("Start", &args));
        let portal::ToUi::Access(ask) = events.recv().unwrap() else { panic!("expected a permission question") };
        (call, ask)
    };
    let (call, ask) = start(&leaving);
    let names = zbus::blocking::fdo::DBusProxy::new(&owner).unwrap();
    let mut changes = names.receive_name_owner_changed().unwrap();
    let departed = leaving.unique_name().unwrap().to_string();
    leaving.close().unwrap();
    // Wait for the bus, without waiting for Olo to handle the signal.
    assert!(changes.any(|change| change.args().is_ok_and(|args| args.name().as_str() == departed && args.new_owner().is_none())));
    assert_eq!(create(&owner, REMOTE), 0);
    assert!(call.join().unwrap().is_err());
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Cancel(id) if id == request.as_str()));
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Ended));
    assert!(ask.reply.send_blocking(Some(Vec::new())).is_err());
    assert_eq!(select(), 0);
    close(&owner).unwrap();
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Ended));

    // An older portal can leave failed monitors unclaimed. Its oldest
    // reply goes first. A real session must outlive that eviction.
    assert_eq!(create(&owner, REMOTE), 0);
    let orphan = |i| ObjectPath::try_from(format!("{path}_{i}")).unwrap();
    for i in 0..=crate::session::MAX_REPLIES {
        monitor(&orphan(i));
    }
    assert!(session(&owner, &orphan(0)).call::<_, _, ()>("Close", &()).is_err());
    for i in 1..=crate::session::MAX_REPLIES {
        session(&owner, &orphan(i)).call::<_, _, ()>("Close", &()).unwrap();
    }
    assert_eq!(select(), 0);

    // Let app_server process the grant, but hold its reply across Stop
    // and a new session at the same path.
    let allow = || {
        let (call, ask) = start(&owner);
        ask.reply.send_blocking(Some(Vec::new())).unwrap();
        assert_eq!(call.join().unwrap().unwrap().0, 0);
    };
    let connect_eis = || {
        let remote = service(&owner, REMOTE);
        let args = (path.clone(), "example", Options::new());
        std::thread::spawn(move || remote.call::<_, _, zbus::zvariant::OwnedFd>("ConnectToEIS", &args))
    };
    allow();
    let display = UnixListener::bind(olo_protocol::socket_path().unwrap()).unwrap();
    let eis = UnixListener::bind(olo_protocol::eis_socket(&std::env::temp_dir(), &olo_xdg::display_name())).unwrap();
    let next = || loop {
        let (socket, _) = display.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&socket).read_line(&mut line).unwrap();
        let message = serde_json::from_str::<Request>(&line).unwrap();
        // Settings can reconnect to the display at any point.
        if matches!(message, Request::RemoteControl { .. } | Request::RemoteControlEnd { .. } | Request::GrabKeys { .. }) {
            break (socket, message);
        }
    };
    let grant = connect_eis();
    let (mut connection, Request::RemoteControl { session: id, .. }) = next() else { panic!("missing grant") };
    portal::end(&backend, path.as_str(), None);
    close(&owner).unwrap();
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Ended));
    assert_eq!(create(&owner, REMOTE), 0);
    let ok = serde_json::to_string(&Reply::Ok).unwrap();
    writeln!(connection, "{ok}").unwrap();
    let (mut stop, Request::RemoteControlEnd { session: ended }) = next() else { panic!("missing revocation") };
    assert_eq!(ended, id);
    writeln!(stop, "{ok}").unwrap();
    assert!(grant.join().unwrap().is_err(), "a late reply handed out a revoked EIS socket");
    allow();
    let grant = connect_eis();
    let (mut connection, Request::RemoteControl { session: fresh, .. }) = next() else { panic!("missing new grant") };
    assert_ne!(fresh, id);
    writeln!(connection, "{ok}").unwrap();
    let _socket = grant.join().unwrap().unwrap();
    let _peer = eis.accept().unwrap();
    assert!(connect_eis().join().unwrap().is_err());
    close(&owner).unwrap();
    assert!(matches!(events.recv().unwrap(), portal::ToUi::Ended));
    let (mut stop, Request::RemoteControlEnd { session: ended }) = next() else { panic!("missing new revocation") };
    assert_eq!(ended, fresh);
    writeln!(stop, "{ok}").unwrap();

    // The frontend drops a live shortcut session. app_server sees EOF
    // on the socket that actually holds its keys.
    assert_eq!(create(&other, KEYS), 0);
    let keys = service(&other, KEYS);
    let wanted = vec![("talk", HashMap::from([("preferred_trigger", portal::value("CTRL+t"))]))];
    let args = (request.clone(), path.clone(), wanted, "", Options::new());
    let bind = std::thread::spawn(move || keys.call::<_, _, (u32, Options)>("BindShortcuts", &args));
    let grabbed = serde_json::to_string(&Reply::KeysGrabbed { refused: vec![] }).unwrap();
    let (mut probe, Request::GrabKeys { .. }) = next() else { panic!("missing key probe") };
    writeln!(probe, "{grabbed}").unwrap();
    let portal::ToUi::Shortcuts(ask) = events.recv().unwrap() else { panic!("expected a shortcuts question") };
    ask.reply.send_blocking(true).unwrap();
    let (mut held, Request::GrabKeys { keys }) = next() else { panic!("missing key grab") };
    assert_eq!(keys.len(), 1);
    writeln!(held, "{grabbed}").unwrap();
    assert_eq!(bind.join().unwrap().unwrap().0, 0);
    other.close().unwrap();
    assert_eq!(BufReader::new(held).read_line(&mut String::new()).unwrap(), 0);
    let (code, _): (u32, Options) = service(&owner, KEYS).call("ListShortcuts", &(&request, &path)).unwrap();
    assert_eq!(code, 2);
}
