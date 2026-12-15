//! The running applications that can live with no windows
//! (`Request::Announce`, which `olo_kit::stay_resident` sends): kept by
//! connection, as `grabs.rs` keeps keys, so a program leaves the list
//! when its connection closes, however it ended. Deskbar lists them as
//! BeOS's Deskbar listed every application that wasn't a background one,
//! with windows or none, and its Quit reaches them through
//! `Request::QuitApp` as `Event::QuitRequested`. Nothing is polled: the
//! list changes on an announcement or a connection's end, and only then
//! is `Event::AppsChanged` sent.

use std::rc::Rc;

use olo_protocol::{AppInfo, Event, EventKind, Reply};
use tracing::info;

use crate::{
    ipc::Conn,
    state::{AnvilState, Backend},
};

/// The announced programs, each with the connection it announced on.
#[derive(Default)]
pub struct Roster {
    apps: Vec<(Rc<Conn>, AppInfo)>,
}

impl Roster {
    /// Every announced program whose connection is still open, in the
    /// order they announced.
    pub fn list(&self) -> Vec<AppInfo> {
        self.apps.iter().filter(|(c, _)| !c.is_dead()).map(|(_, a)| a.clone()).collect()
    }

    /// `conn` announced `app_id`, its process `pid`: kept (replacing what
    /// this connection said before). One process has one announcement:
    /// another connection of it is refused, so a process is one row and
    /// one place Quit goes. Whether the list changed.
    fn announce(&mut self, conn: &Rc<Conn>, app_id: String, pid: i32) -> Result<bool, &'static str> {
        // (An older connection of this process whose peer already closed
        // is only waiting for the event loop to notice: an app that
        // re-executed on the same pid connecting again replaces it. One
        // still open is a genuinely concurrent duplicate.)
        self.apps.retain(|(c, a)| !c.is_dead() && !(a.pid == Some(pid) && !Rc::ptr_eq(c, conn) && c.peer_closed()));
        if self.apps.iter().any(|(c, a)| !Rc::ptr_eq(c, conn) && a.pid == Some(pid)) {
            return Err("this program is already announced on another connection");
        }
        let app = AppInfo { app_id, pid: Some(pid) };
        match self.apps.iter_mut().find(|(c, _)| Rc::ptr_eq(c, conn)) {
            Some((_, had)) if *had == app => Ok(false),
            Some((_, had)) => {
                *had = app;
                Ok(true)
            }
            None => {
                self.apps.push((conn.clone(), app));
                Ok(true)
            }
        }
    }

    /// `conn` closed: its program goes, with any other whose connection
    /// was found dead meanwhile. Whether the list changed.
    fn closed(&mut self, conn: &Rc<Conn>) -> bool {
        let before = self.apps.len();
        self.apps.retain(|(c, _)| !Rc::ptr_eq(c, conn) && !c.is_dead());
        self.apps.len() != before
    }

    /// The connection that announced process `pid`.
    fn of(&self, pid: i32) -> Option<&Rc<Conn>> {
        self.apps.iter().find(|(c, a)| a.pid == Some(pid) && !c.is_dead()).map(|(c, _)| c)
    }
}

/// An app id is one path component, bounded, of letters, digits, `.`,
/// `-` and `_`: what Deskbar groups and forwards by, never a path or a
/// name another program could smuggle in.
fn valid_app_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// The program that owns a reserved Olo app id (`olo.mail` is
/// `olo-mail`), or None for an id another program may take.
fn olo_program(app_id: &str) -> Option<String> {
    if app_id == "olo" {
        return Some("olo".into());
    }
    app_id.strip_prefix("olo.").map(|rest| format!("olo-{rest}"))
}

impl<B: Backend> AnvilState<B> {
    /// `Request::Announce`.
    pub fn announce_app(&mut self, conn: &Rc<Conn>, app_id: String) -> Reply {
        let Some(pid) = conn.peer_pid().filter(|pid| *pid > 0) else {
            return Reply::Error { message: "the announcing program's process could not be told".into() };
        };
        if !valid_app_id(&app_id) {
            return Reply::Error { message: "an app id must be one short name of letters, digits, dots, dashes or underscores".into() };
        }
        if let Some(program) = olo_program(&app_id)
            && !conn.peer_is_ours(&program)
        {
            return Reply::Error { message: format!("{app_id} belongs to Olo's own program {program}") };
        }
        info!(by = conn.peer(), %app_id, "app announced");
        match self.ipc.roster.announce(conn, app_id, pid) {
            Ok(true) => {
                self.apps_changed();
                Reply::Ok
            }
            Ok(false) => Reply::Ok,
            Err(message) => Reply::Error { message: message.into() },
        }
    }

    /// `Request::QuitApp`: the program is told to quit, on its own
    /// connection.
    pub fn quit_app(&mut self, pid: i32) -> Reply {
        match self.ipc.roster.of(pid) {
            Some(conn) => {
                conn.send(&Reply::Event { event: Event::QuitRequested });
                Reply::Ok
            }
            None => Reply::Error { message: format!("no announced app has process {pid}") },
        }
    }

    /// A connection ended: its program leaves the list.
    pub fn roster_closed(&mut self, conn: &Rc<Conn>) {
        if self.ipc.roster.closed(conn) {
            self.apps_changed();
        }
    }

    fn apps_changed(&mut self) {
        if self.ipc.wanted(EventKind::Apps) {
            let apps = self.ipc.roster.list();
            self.ipc.broadcast(Event::AppsChanged { apps });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};

    use olo_protocol::{AppInfo, Event, Reply, Request};

    use super::*;
    use crate::test_panels::Rig;

    fn announce(rig: &mut Rig, conn: &Rc<Conn>, app_id: &str) -> Reply {
        rig.state.handle_ipc(Request::Announce { app_id: app_id.into() }, conn).expect("a reply")
    }

    fn apps(rig: &mut Rig) -> Vec<AppInfo> {
        match rig.state.handle_ipc(Request::ListApps, &Conn::test_pair().0).expect("a reply") {
            Reply::Apps { apps } => apps,
            other => panic!("expected apps, got {other:?}"),
        }
    }

    fn peer_line(peer: &mut std::os::unix::net::UnixStream) -> Reply {
        let mut line = String::new();
        BufReader::new(peer).read_line(&mut line).expect("an event");
        serde_json::from_str(&line).expect("an event reply")
    }

    /// Distinct processes are listed separately, and a Quit reaches each
    /// one on the connection that announced it; an unverified program
    /// may not take Olo's reserved id or pass as Tracker.
    #[test]
    fn peers_are_kept_apart_and_olo_ids_verified() {
        crate::test_panels::isolated("roster::tests::peers_are_kept_apart_and_olo_ids_verified", || {
            let mut rig = Rig::start();
            let (mail, mut mail_peer) = Conn::test_pair();
            mail.test_peer(Some(101), true);
            let (tracker, mut tracker_peer) = Conn::test_pair();
            tracker.test_peer(Some(102), true);
            let (stranger, _stranger_peer) = Conn::test_pair();
            stranger.test_peer(Some(103), false);
            assert_eq!(announce(&mut rig, &mail, "olo.mail"), Reply::Ok);
            assert_eq!(announce(&mut rig, &tracker, "olo.tracker"), Reply::Ok);
            assert!(matches!(announce(&mut rig, &stranger, "olo.tracker"), Reply::Error { .. }), "an unverified program announced itself as Tracker");
            assert_eq!(apps(&mut rig), vec![AppInfo { app_id: "olo.mail".into(), pid: Some(101) }, AppInfo { app_id: "olo.tracker".into(), pid: Some(102) },]);
            assert_eq!(rig.state.handle_ipc(Request::QuitApp { pid: 102 }, &Conn::test_pair().0), Some(Reply::Ok));
            assert_eq!(peer_line(&mut tracker_peer), Reply::Event { event: Event::QuitRequested });
            assert_eq!(rig.state.handle_ipc(Request::QuitApp { pid: 101 }, &Conn::test_pair().0), Some(Reply::Ok));
            assert_eq!(peer_line(&mut mail_peer), Reply::Event { event: Event::QuitRequested });
        });
    }

    /// One process has one announcement and one Quit destination: a
    /// second connection of the same process is refused, and the first
    /// still receives the Quit.
    #[test]
    fn one_announcement_per_process() {
        crate::test_panels::isolated("roster::tests::one_announcement_per_process", || {
            let mut rig = Rig::start();
            let (first, mut first_peer) = Conn::test_pair();
            first.test_peer(Some(201), true);
            let (second, second_peer) = Conn::test_pair();
            second.test_peer(Some(201), true);
            assert_eq!(announce(&mut rig, &first, "olo.mail"), Reply::Ok);
            assert!(matches!(announce(&mut rig, &second, "olo.mail"), Reply::Error { .. }), "a second connection of one process was announced too");
            assert_eq!(apps(&mut rig), vec![AppInfo { app_id: "olo.mail".into(), pid: Some(201) }]);
            assert_eq!(rig.state.handle_ipc(Request::QuitApp { pid: 201 }, &Conn::test_pair().0), Some(Reply::Ok));
            assert_eq!(peer_line(&mut first_peer), Reply::Event { event: Event::QuitRequested });
            second_peer.set_nonblocking(true).unwrap();
            let mut line = String::new();
            let mut second = BufReader::new(&second_peer);
            assert!(second.read_line(&mut line).is_err(), "the refused duplicate received a Quit");
        });
    }

    /// A previous connection that closed before the event-loop cleanup
    /// reaches it does not refuse a re-executed app's announcement on the
    /// same pid: the closed one is dropped and the new one is the row.
    #[test]
    fn a_closed_previous_connection_does_not_block_the_same_pid() {
        crate::test_panels::isolated("roster::tests::a_closed_previous_connection_does_not_block_the_same_pid", || {
            let mut rig = Rig::start();
            let (first, first_peer) = Conn::test_pair();
            first.test_peer(Some(401), true);
            assert_eq!(announce(&mut rig, &first, "olo.mail"), Reply::Ok);
            // The app re-executes: its old socket closes before the event
            // loop has handled the end, and it connects again at once.
            first_peer.shutdown(std::net::Shutdown::Both).unwrap();
            drop(first_peer);
            let (next, mut next_peer) = Conn::test_pair();
            next.test_peer(Some(401), true);
            assert_eq!(announce(&mut rig, &next, "olo.mail"), Reply::Ok, "the closed previous connection blocked the relaunch");
            assert_eq!(apps(&mut rig), vec![AppInfo { app_id: "olo.mail".into(), pid: Some(401) }], "the closed connection stayed listed");
            assert_eq!(rig.state.handle_ipc(Request::QuitApp { pid: 401 }, &Conn::test_pair().0), Some(Reply::Ok));
            assert_eq!(peer_line(&mut next_peer), Reply::Event { event: Event::QuitRequested });
        });
    }

    /// An announcing program whose process cannot be told is refused, as
    /// is an id that isn't one bounded name.
    #[test]
    fn announce_needs_a_pid_and_a_bounded_name() {
        crate::test_panels::isolated("roster::tests::announce_needs_a_pid_and_a_bounded_name", || {
            let mut rig = Rig::start();
            let (unknown, _unknown_peer) = Conn::test_pair();
            unknown.test_peer(None, true);
            assert!(matches!(announce(&mut rig, &unknown, "example.mail"), Reply::Error { .. }), "an announcement with no process id was accepted");
            unknown.test_peer(Some(301), true);
            for bad in ["", ".", "..", "olo.mail/x", "mail with spaces", "mail\nname", &"a".repeat(129)] {
                assert!(matches!(announce(&mut rig, &unknown, bad), Reply::Error { .. }), "the invalid app id {bad:?} was accepted");
            }
            assert!(apps(&mut rig).is_empty());
            assert_eq!(announce(&mut rig, &unknown, "example.mail"), Reply::Ok);
            assert_eq!(apps(&mut rig), vec![AppInfo { app_id: "example.mail".into(), pid: Some(301) }]);
        });
    }
}
