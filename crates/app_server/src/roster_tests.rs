//! The applications that run on with no windows (roster.rs), driven over
//! the IPC socket as the kit and Deskbar drive it.
use std::{
    io::{BufReader, Write},
    os::unix::net::UnixStream,
};

use olo_protocol::{AppInfo, Event, EventKind, Reply, Request};

use super::{Rig, isolated};

/// A connection of its own, as an agent or Deskbar's menu makes one.
fn connect() -> BufReader<UnixStream> {
    let stream = UnixStream::connect(olo_protocol::socket_path().unwrap()).unwrap();
    stream.set_nonblocking(true).unwrap();
    BufReader::new(stream)
}

fn ask(rig: &mut Rig, conn: &mut BufReader<UnixStream>, request: Request) -> Reply {
    serde_json::to_writer(conn.get_mut(), &request).unwrap();
    conn.get_mut().write_all(b"\n").unwrap();
    rig.read_reply(conn)
}

/// An app that announces itself stays listed for as long as its
/// connection is open, and Deskbar is told each time the list changes.
/// Quit reaches the app on that connection. When the process ends without
/// a word (killed, crashed), its connection closes and the app leaves the
/// list: a windowless Mail that died must not keep a row in Deskbar.
#[test]
fn an_announced_app_is_listed_until_its_connection_closes() {
    isolated("input_handler::touch_input_tests::roster_tests::an_announced_app_is_listed_until_its_connection_closes", || {
        let mut rig = Rig::start();
        let mut deskbar = rig.request_ok(Request::SubscribeTo { events: vec![EventKind::Apps] });
        let mut mail = rig.request_ok(Request::Announce { app_id: "example.mail".into() });
        let pid = std::process::id() as i32;
        let listed = vec![AppInfo { app_id: "example.mail".into(), pid: Some(pid) }];
        assert_eq!(rig.read_reply(&mut deskbar), Reply::Event { event: Event::AppsChanged { apps: listed.clone() } });

        let mut agent = connect();
        assert_eq!(ask(&mut rig, &mut agent, Request::ListApps), Reply::Apps { apps: listed });
        assert_eq!(ask(&mut rig, &mut agent, Request::QuitApp { pid }), Reply::Ok);
        assert_eq!(rig.read_reply(&mut mail), Reply::Event { event: Event::QuitRequested });

        drop(mail);
        assert_eq!(rig.read_reply(&mut deskbar), Reply::Event { event: Event::AppsChanged { apps: Vec::new() } });
        assert_eq!(ask(&mut rig, &mut agent, Request::ListApps), Reply::Apps { apps: Vec::new() });
        assert!(matches!(ask(&mut rig, &mut agent, Request::QuitApp { pid }), Reply::Error { .. }), "nothing left to quit");
        assert!(matches!(ask(&mut rig, &mut agent, Request::Announce { app_id: "olo.tracker".into() }), Reply::Error { .. }), "an unverified program took Tracker's id");
    });
}
