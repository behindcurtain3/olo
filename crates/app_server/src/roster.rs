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

    /// `conn` announced `app_id`: kept (replacing what it said before).
    /// Whether the list changed.
    fn announce(&mut self, conn: &Rc<Conn>, app_id: String) -> bool {
        let app = AppInfo { app_id, pid: conn.peer_pid() };
        match self.apps.iter_mut().find(|(c, _)| Rc::ptr_eq(c, conn)) {
            Some((_, had)) if *had == app => false,
            Some((_, had)) => {
                *had = app;
                true
            }
            None => {
                self.apps.push((conn.clone(), app));
                true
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

impl<B: Backend> AnvilState<B> {
    /// `Request::Announce`.
    pub fn announce_app(&mut self, conn: &Rc<Conn>, app_id: String) -> Reply {
        if app_id.is_empty() {
            return Reply::Error { message: "an app id is needed".into() };
        }
        info!(by = conn.peer(), %app_id, "app announced");
        if self.ipc.roster.announce(conn, app_id) {
            self.apps_changed();
        }
        Reply::Ok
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
