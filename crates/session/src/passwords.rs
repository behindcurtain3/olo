//! The session owns both control sockets. Each direct pair lasts only
//! until one program is replaced, even if its pid stays the same.
use std::{
    io,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    process::{Child, Command},
    time::{Duration, Instant},
};

use olo_protocol::passwords_link::{
    Link, Role,
    reload::{Control, Exchange, Phase},
    retained::Offer,
};

pub const READER: &[u8] = b"olo-session/passwords-control/1";
const SERVER: &[u8] = b"olo-app-server/passwords-reload/1";
const PASSWORDS: &[u8] = b"olo-passwords/private-reload/1";

/// Only this launch can still earn a retry if an older window took
/// its greeting. An explicit Stop always takes precedence.
pub(super) enum UpgradeLaunch {
    OnOpen(i32),
    OnDecline(i32),
}

#[derive(Default)]
pub(super) struct Links {
    pub(super) upgrade_launch: Option<UpgradeLaunch>,
    server: Option<Link>,
    passwords: Option<Link>,
    connection: u64,
    login: [u8; 16],
    serial: u64,
    server_online: bool,
    passwords_online: bool,
    replacing: bool,
    offer: Option<Offer>,
    damaged: bool,
    /// When we noticed the server was missing its control.
    lost_server: Option<Instant>,
    upgrade: Option<u64>,
    retry: bool,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// How long a server whose control closed has to exit, as in a reload.
const SERVER_EXIT: Duration = Duration::from_secs(5);

pub(super) type Reader = Result<Option<Link>, ()>;

pub(super) fn offer(child: i32) -> Option<Offer> {
    Offer::new(child).ok().filter(|o| super::services::signalled(o.as_fd().as_raw_fd()))
}

impl super::Session {
    /// Reap first. Log Out and a crash both close the control before the
    /// exit status is available. Only a running agent needs a replacement.
    pub(super) fn take_server_reload(&mut self, now: Instant) -> bool {
        if self.stopping {
            return false;
        }
        let Some(at) = self.links.lost_server else { return false };
        if !self.links.needs_server() {
            self.links.lost_server = None;
            return false;
        }
        if now.saturating_duration_since(at) < SERVER_EXIT || self.passwords_agent().is_none() {
            return false;
        }
        self.links.lost_server = None;
        true
    }
}

impl Links {
    /// The original offer is only for a login predating private controls.
    /// Later logins can start a separate, locked repair after resume.
    pub fn resume(reader: Reader, server: i32, child: i32, legacy: bool) -> (Self, Option<i32>) {
        let links = match reader {
            Ok(None) => Self::default(),
            Ok(Some(reader)) => match Self::restore(reader, server, child) {
                Ok(links) if links.server.is_some() => links,
                Ok(links) => return (links, None),
                Err(_) => return (Self { damaged: true, ..Self::default() }, None),
            },
            Err(()) => return (Self { damaged: true, ..Self::default() }, None),
        };
        let retained = (legacy
            && server > 1
            && child > 1
            && child != server
            && links.passwords.is_none()
            && links.connection == 0
            && links.serial == 0
            && links.login == [0; 16]
            && !links.server_online
            && !links.passwords_online)
            .then_some(child);
        (links, retained)
    }

    /// Only the replacement server can introduce the retained child.
    /// A connection queued before the server started is ready now.
    pub fn after_reload(&mut self, offer: Offer) {
        if self.server.is_some() && self.passwords.is_none() && self.connection == 0 {
            self.offer = Some(offer);
            self.collect(Instant::now);
        }
    }

    fn needs_server(&self) -> bool {
        !self.damaged && self.server.is_none()
    }

    /// An exec keeps the controls but cannot carry an Instant. A missing
    /// control may belong to a server still on its way out.
    pub fn resume_server(&mut self, now: Instant) {
        self.lost_server = self.needs_server().then_some(now);
    }

    pub fn repair(&mut self, child: i32) {
        if self.damaged || self.replacing || self.server.is_none() || self.passwords.is_some() || self.offer.is_some() {
            return;
        }
        // A new control for a known child. Keep the connection counter
        // even when a previous introduction never made it to Ready.
        if let Ok(offer) = Offer::repair(child)
            && super::services::signalled(offer.as_fd().as_raw_fd())
        {
            self.offer = Some(offer);
            self.collect(Instant::now);
        }
    }

    pub fn collect(&mut self, now: impl FnOnce() -> Instant) {
        let Some(offer) = self.offer.take() else { return };
        if self.server.is_none() || self.passwords.is_some() {
            return;
        }
        let legacy = offer.legacy_child();
        match offer.accept(now()) {
            Ok(link) if super::services::signalled(link.as_fd().as_raw_fd()) => {
                if olo_system::caps::passwords::offer(&link).is_err() {
                    return;
                }
                self.passwords = Some(link);
                if self.introduce().is_err() {
                    self.passwords = None;
                }
            }
            Err(pending) => self.offer = pending,
            _ => (),
        }
        // The kit may have exec'd before the legacy socket existed.
        // Give the waiting child the cold path after that offer ends.
        if let Some(child) = legacy {
            self.repair(child);
        }
    }

    pub fn retire_offer(&mut self) {
        self.offer = None;
    }

    pub fn start(&mut self, name: &str, mut cmd: Command) -> io::Result<Child> {
        let end = match name {
            "olo-app-server" => {
                self.lost_server = None;
                &mut self.server
            }
            "olo-passwords" => &mut self.passwords,
            _ => return cmd.spawn(),
        };
        self.offer = None;
        if name == "olo-passwords" {
            self.damaged = false;
        }
        *end = None;
        let (child, link) = Link::spawn(cmd)?;
        if name == "olo-passwords" && olo_system::caps::passwords::offer(&link).is_err() {
            // Still supervise the child. Never introduce an unverified link.
            return Ok(child);
        }
        super::services::signalled(link.as_fd().as_raw_fd());
        *end = Some(link);
        if !self.replacing
            && let Err(e) = self.introduce()
        {
            super::log(format!("could not connect Passwords to app_server: {e}"));
        }
        Ok(child)
    }

    fn introduce(&mut self) -> io::Result<()> {
        self.server_online = false;
        self.passwords_online = false;
        if let (Some(server), Some(passwords)) = (&self.server, &self.passwords) {
            self.connection = self.connection.checked_add(1).ok_or_else(invalid)?;
            Link::introduce(server, passwords, self.connection)?;
        }
        Ok(())
    }

    pub fn save(&self) -> io::Result<Link> {
        let (writer, reader) = Link::local_pair()?;
        let mut bytes = [0u8; 37];
        bytes[0] = 1;
        bytes[1..17].copy_from_slice(&self.login);
        bytes[17..25].copy_from_slice(&self.serial.to_le_bytes());
        bytes[25..33].copy_from_slice(&self.connection.to_le_bytes());
        bytes[33..].copy_from_slice(&[self.server.is_some() as u8, self.passwords.is_some() as u8, self.server_online as u8, self.passwords_online as u8]);
        writer.save_local(&bytes, None)?;
        if let Some(server) = &self.server {
            writer.save_control(Role::Server, server)?;
        }
        if let Some(passwords) = &self.passwords {
            writer.save_control(Role::Passwords, passwords)?;
        }
        Ok(reader)
    }

    pub fn restore(reader: Link, server: i32, passwords: i32) -> io::Result<Self> {
        let (bytes, fd) = reader.take_local()?;
        if fd.is_some() || bytes.len() != 37 || bytes[0] != 1 || bytes[33..].iter().any(|&n| n > 1) {
            return Err(invalid());
        }
        // The open file descriptions keep their SIGIO owner across exec.
        Ok(Self {
            login: bytes[1..17].try_into().unwrap(),
            serial: u64::from_le_bytes(bytes[17..25].try_into().unwrap()),
            connection: u64::from_le_bytes(bytes[25..33].try_into().unwrap()),
            server: (bytes[33] == 1).then(|| reader.take_control(Role::Server, server)).transpose()?,
            passwords: (bytes[34] == 1).then(|| reader.take_control(Role::Passwords, passwords)).transpose()?,
            server_online: bytes[35] == 1,
            passwords_online: bytes[36] == 1,
            ..Self::default()
        })
    }

    // SIGIO wakes the session. The two controls share its existing
    // signal loop with service requests. Neither needs an idle timer.
    pub fn requests(&mut self) -> bool {
        self.requests_at(Instant::now)
    }

    fn requests_at(&mut self, now: impl Fn() -> Instant) -> bool {
        let mut lost = false;
        for (role, slot, ready) in [(Role::Server, &mut self.server, &mut self.server_online), (Role::Passwords, &mut self.passwords, &mut self.passwords_online)] {
            let Some(link) = slot else { continue };
            loop {
                match link.control(role) {
                    Ok(Control::Online(n)) if n < self.connection => (),
                    Ok(Control::Online(n)) if n == self.connection => {
                        *ready = true;
                        if role == Role::Passwords {
                            self.retry = false;
                        }
                    }
                    Ok(Control::Lost(n)) if n <= self.connection => lost |= n == self.connection,
                    Ok(Control::Upgrade(n)) if n <= self.connection => {
                        if *ready && n == self.connection {
                            self.upgrade = Some(n);
                        }
                    }
                    // A reply can cross Abort. It belongs to the retired
                    // pair and cannot act on the new one.
                    Ok(Control::Change(x, Phase::Prepared | Phase::Joined | Phase::Abort, _)) if x.login == self.login && x.serial == self.serial && x.new < self.connection => (),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    _ => {
                        if role == Role::Server && *ready {
                            self.lost_server = Some(now());
                        }
                        *ready = false;
                        *slot = None;
                        break;
                    }
                }
            }
        }
        if lost && !self.retry {
            self.retry = true;
            if let Err(e) = self.introduce() {
                super::log(format!("could not replace the broken Passwords pair: {e}"));
            }
        }
        self.server_online && self.passwords_online && self.upgrade == Some(self.connection)
    }

    pub fn prepare(&mut self, program: Role, server_pid: i32) -> Option<Transfer> {
        if !self.server_online || self.passwords.is_none() || program == Role::Passwords && !self.passwords_online {
            return None;
        }
        // A server reload also replaces Passwords. A simultaneous binary
        // request is covered by that exchange, including its Abort.
        self.upgrade = None;
        let (name, marker) = match program {
            Role::Server => ("olo-app-server", SERVER),
            Role::Passwords => ("olo-passwords", PASSWORDS),
        };
        if !super::services::supports(&super::exe().parent()?.join(name), marker) {
            return None;
        }
        self.begin(program, server_pid).ok()
    }

    fn begin(&mut self, program: Role, server_pid: i32) -> io::Result<Transfer> {
        if self.login == [0; 16] {
            // SAFETY: getrandom writes at most the length of login.
            let mut login = [0u8; 16];
            if unsafe { libc::getrandom(login.as_mut_ptr().cast(), login.len(), 0) } != login.len() as isize {
                return Err(invalid());
            }
            self.login = login;
        }
        self.serial = self.serial.checked_add(1).ok_or_else(invalid)?;
        let change = Exchange { login: self.login, serial: self.serial, old: self.connection, new: self.connection.checked_add(1).ok_or_else(invalid)?, server: server_pid, replacing: program };
        let mut transfer = Transfer { change, awake: self.passwords_online, record: None };
        if let Err(e) = transfer.step(self, Phase::Begin, Phase::Prepared) {
            self.abort(&transfer);
            return Err(e);
        }
        self.replacing = true;
        Ok(transfer)
    }

    pub fn abort(&mut self, transfer: &Transfer) {
        self.replacing = false;
        // Even a candidate that never reached Joined owns its number.
        self.connection = self.connection.max(transfer.change.new);
        self.server_online = false;
        self.passwords_online = false;
        let mut connected = true;
        for role in transfer.roles() {
            connected &= self.peer(role).and_then(|peer| peer.change(role, transfer.change, Phase::Abort, None)).is_ok();
        }
        // A child that has exited gets its introduction at the next start.
        if connected && let Err(e) = self.introduce() {
            super::log(format!("could not reconnect Passwords after Abort: {e}"));
        }
    }

    fn peer(&self, role: Role) -> io::Result<&Link> {
        match role {
            Role::Server => &self.server,
            Role::Passwords => &self.passwords,
        }
        .as_ref()
        .ok_or_else(invalid)
    }

    /// Before dropping the previous server's control check that it did
    /// not revoke the prepared record on its way out.
    pub fn server_finished(&self) -> bool {
        self.server.as_ref().is_some_and(|link| matches!(link.control(Role::Server), Err(e) if e.kind() == io::ErrorKind::UnexpectedEof))
    }

    pub fn finish(&mut self, mut transfer: Transfer) {
        self.replacing = false;
        if let Err(e) = transfer.complete(self) {
            self.abort(&transfer);
            super::log(format!("could not carry the private connection across reload: {e}"));
        }
    }
}

pub(super) struct Transfer {
    change: Exchange,
    awake: bool,
    record: Option<OwnedFd>,
}

impl Transfer {
    fn roles(&self) -> impl Iterator<Item = Role> + use<> {
        [Role::Server].into_iter().chain(self.awake.then_some(Role::Passwords))
    }

    fn step(&mut self, links: &mut Links, send: Phase, expect: Phase) -> io::Result<()> {
        for role in self.roles() {
            let record = if role == Role::Server { self.record.as_ref().map(AsFd::as_fd) } else { None };
            links.peer(role)?.change(role, self.change, send, record)?;
        }
        self.record = None;
        if send == Phase::Replace {
            if self.awake {
                olo_system::caps::passwords::offer(links.peer(Role::Passwords)?)?;
            }
            links.introduce()?;
        }
        // The server can exit after it has answered, while Passwords
        // still owes a reply. Watch both controls until the last reply.
        let peers = self.roles().map(|role| links.peer(role).map(|link| (role, link))).collect::<io::Result<Vec<_>>>()?;
        let mut fds = peers.iter().map(|(_, link)| libc::pollfd { fd: link.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect::<Vec<_>>();
        let deadline = Instant::now() + Duration::from_secs(15);
        while fds.iter().any(|p| p.events != 0) {
            let left = deadline.saturating_duration_since(Instant::now());
            // SAFETY: peers keep each control open for the entire wait.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, left.as_millis() as i32) };
            if ready < 0 {
                return Err(io::Error::last_os_error());
            }
            if ready == 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if fds.iter().any(|p| p.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            for (fd, &(role, link)) in fds.iter_mut().zip(&peers) {
                if fd.revents & libc::POLLIN == 0 {
                    continue;
                }
                match link.control(role)? {
                    Control::Change(x, phase, record) if x == self.change && phase == expect => {
                        if role == Role::Server {
                            self.record = record;
                        }
                        // poll still reports a hangup with events cleared.
                        fd.events = 0;
                    }
                    _ => return Err(invalid()),
                }
            }
        }
        Ok(())
    }

    fn complete(&mut self, links: &mut Links) -> io::Result<()> {
        self.step(links, Phase::Replace, Phase::Joined)?;
        // A lock or peer loss can arrive while the other child joins.
        // A pending sign-out also takes priority over Commit.
        let mut pending = std::mem::MaybeUninit::uninit();
        // SAFETY: sigpending fills the set before either membership test.
        unsafe {
            if libc::sigpending(pending.as_mut_ptr()) != 0 || libc::sigismember(pending.as_ptr(), libc::SIGTERM) != 0 || libc::sigismember(pending.as_ptr(), libc::SIGINT) != 0 {
                return Err(invalid());
            }
        }
        for role in self.roles() {
            if !matches!(links.peer(role)?.control(role), Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
                return Err(invalid());
            }
        }
        for role in self.roles() {
            links.peer(role)?.change(role, self.change, Phase::Commit, None)?;
        }
        links.server_online = true;
        links.passwords_online = self.awake;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_protocol::passwords_link::{Message, Role};

    #[test]
    fn session_exec_keeps_the_live_pair_and_can_replace_either_child() {
        let (a, server) = Link::local_pair().unwrap();
        let (b, passwords) = Link::local_pair().unwrap();
        Link::introduce(&a, &b, 4).unwrap();
        let first = server.accept(Role::Server).unwrap();
        let other = passwords.accept(Role::Passwords).unwrap();
        let links = Links { server: Some(a), passwords: Some(b), connection: 4, ..Default::default() };
        let saved = links.save().unwrap();
        drop(links);
        let here = std::process::id() as i32;
        let resumed = Links::restore(saved, here, here).unwrap();
        other.send(Message::Check(8)).unwrap();
        assert!(matches!(first.receive(), Ok(Message::Check(8))));
        let (Some(a), Some(b)) = (resumed.server, resumed.passwords) else { panic!("session exec lost the control links") };
        Link::introduce(&a, &b, resumed.connection + 1).unwrap();
        assert_eq!(server.accept(Role::Server).unwrap().connection(), 5);
        assert_eq!(passwords.accept(Role::Passwords).unwrap().connection(), 5);
    }

    fn packet(peer: &Link, role: Role) -> Control {
        const HANG_GUARD_MS: i32 = 75_000;
        let mut fd = libc::pollfd { fd: peer.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: the live descriptor belongs to peer.
        assert_eq!(unsafe { libc::poll(&mut fd, 1, HANG_GUARD_MS) }, 1, "hang guard waiting for the session");
        peer.control(role).unwrap()
    }

    fn pair() -> (Links, Link, Link) {
        let (a, server) = Link::local_pair().unwrap();
        let (b, passwords) = Link::local_pair().unwrap();
        let mut links = Links { server: Some(a), passwords: Some(b), connection: 4, ..Default::default() };
        server.online(Role::Server, 4).unwrap();
        passwords.online(Role::Passwords, 4).unwrap();
        passwords.request_upgrade(4).unwrap();
        assert!(links.requests());
        (links, server, passwords)
    }

    // Only the decision runs here. The process id identifies our local
    // sockets across save and restore. No program is started or signalled.
    fn with_server(check: impl FnOnce(&mut crate::Session, Link, Instant)) {
        let dir = crate::test_dir::with_limit("out-", 80);
        let here = std::process::id() as i32;
        let agent = crate::Child::started(vec!["olo-passwords".into(), "--agent".into()], here);
        let mut session = crate::service_restart_tests::with_service(dir.path(), agent);
        session.real = true;
        let (links, server, _passwords) = pair();
        session.links = links;
        check(&mut session, server, Instant::now());
    }

    #[test]
    fn server_control_loss_leaves_log_out_and_crashes_to_the_reaper() {
        for status in [0, 1 << 8, libc::SIGABRT] {
            with_server(|session, server, now| {
                drop(server);
                session.links.requests_at(|| now);
                assert!(session.links.needs_server());
                assert!(!session.take_server_reload(now));
                assert!(!session.take_server_reload(now + Duration::from_secs(5) - Duration::from_nanos(1)));
                if status == 0 {
                    assert_eq!(session.server_exit(status, now + Duration::from_secs(5)), crate::ServerExit::LogOut);
                    assert_eq!(session.server.restarts, 0);
                } else {
                    for count in 1..=crate::CRASH_LIMIT {
                        assert_eq!(session.server_exit(status, now + Duration::from_secs(5)), crate::ServerExit::Restart);
                        assert_eq!(session.server.restarts as usize, count);
                        assert_eq!(std::mem::take(&mut session.rescue_next), count >= crate::RESCUE_AFTER);
                    }
                    assert_eq!(session.server_exit(status, now + Duration::from_secs(5)), crate::ServerExit::GiveUp);
                }
            });
        }
    }

    #[test]
    fn server_control_loss_waits_for_an_agent_and_reloads_only_once() {
        with_server(|session, server, now| {
            drop(server);
            session.links.requests_at(|| now);
            session.shell[0].held = Some(crate::Held::Stopped);
            assert!(!session.take_server_reload(now + Duration::from_secs(5)));
            session.shell[0].held = None;
            assert!(session.take_server_reload(now + Duration::from_secs(5)));
            assert!(!session.take_server_reload(now + Duration::from_secs(10)));
        });
    }

    #[test]
    fn server_control_loss_never_reloads_during_shutdown() {
        with_server(|session, server, now| {
            drop(server);
            session.links.requests_at(|| now);
            assert!(session.passwords_agent().is_some());
            session.stopping = true;
            assert!(!session.take_server_reload(now + Duration::from_secs(5)));
        });
    }

    #[test]
    fn server_control_loss_is_cancelled_by_a_new_control() {
        with_server(|session, server, now| {
            drop(server);
            session.links.requests_at(|| now);
            let (control, new_server) = Link::local_pair().unwrap();
            session.links.server = Some(control);
            assert!(!session.take_server_reload(now + Duration::from_secs(5)));
            // The new control never announced Ready.
            drop(new_server);
            session.links.requests_at(|| now + Duration::from_secs(5));
            assert!(!session.take_server_reload(now + Duration::from_secs(10)));
        });
    }

    #[test]
    fn server_control_loss_on_either_side_of_exec_allows_time_to_exit() {
        for before in [true, false] {
            with_server(|session, server, now| {
                drop(server);
                if before {
                    session.links.requests_at(|| now);
                }
                let here = std::process::id() as i32;
                let saved = session.links.save().unwrap();
                session.links = Links::resume(Ok(Some(saved)), here, here, false).0;
                let resumed = now + Duration::from_secs(2);
                session.links.resume_server(resumed);
                session.links.requests_at(|| resumed);
                assert!(!session.take_server_reload(resumed + Duration::from_secs(4)));
                assert!(session.take_server_reload(resumed + Duration::from_secs(5)));
            });
        }
    }

    #[test]
    fn a_broken_pair_gets_one_replacement_and_late_reports_cannot_retire_it() {
        let (mut links, server, passwords) = pair();
        passwords.lost(4).unwrap();
        passwords.lost(4).unwrap();
        assert!(!links.requests());
        let fresh = server.accept(Role::Server).unwrap();
        let client = passwords.accept(Role::Passwords).unwrap();
        let number = client.connection();
        assert!(number > 4);
        passwords.online(Role::Passwords, number).unwrap();
        passwords.lost(4).unwrap();
        passwords.request_upgrade(number).unwrap();
        assert!(!links.requests(), "the replacement server has yet to answer");
        server.online(Role::Server, number).unwrap();
        assert!(links.requests(), "lost the queued upgrade");
        client.send(Message::Check(11)).unwrap();
        assert!(matches!(fresh.receive(), Ok(Message::Check(11))));
        assert!(matches!(server.control(Role::Server), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    }

    #[test]
    fn an_aborted_upgrade_restores_private_checks_on_a_fresh_pair() {
        let (mut links, server, passwords) = pair();
        let child = std::thread::spawn(move || {
            for (role, peer) in [(Role::Server, &server), (Role::Passwords, &passwords)] {
                let Control::Change(x, Phase::Begin, None) = packet(peer, role) else { panic!("expected Begin") };
                peer.change(role, x, Phase::Prepared, None).unwrap();
            }
            (server, passwords)
        });
        let transfer = links.begin(Role::Passwords, std::process::id() as i32).unwrap();
        let (server, passwords) = child.join().unwrap();
        links.abort(&transfer);
        for (role, peer) in [(Role::Server, &server), (Role::Passwords, &passwords)] {
            assert!(matches!(packet(peer, role), Control::Change(_, Phase::Abort, None)));
        }
        let fresh = server.accept(Role::Server).expect("Abort left the server without a pair");
        let client = passwords.accept(Role::Passwords).unwrap();
        assert!(fresh.connection() > transfer.change.new);
        client.send(Message::Check(42)).unwrap();
        assert!(matches!(fresh.receive(), Ok(Message::Check(42))));
    }

    #[test]
    fn an_invalid_packet_during_reload_retires_the_control() {
        let (mut links, server, passwords) = pair();
        let child = std::thread::spawn(move || {
            let Control::Change(change, Phase::Begin, _) = packet(&server, Role::Server) else { panic!("expected Begin") };
            server.send(Message::Ready).unwrap();
            assert!(matches!(packet(&passwords, Role::Passwords), Control::Change(x, Phase::Begin, _) if x == change));
            assert!(matches!(packet(&passwords, Role::Passwords), Control::Change(x, Phase::Abort, _) if x == change));
            assert!(server.online(Role::Server, 4).is_err(), "bad packet left the control open");
        });
        assert!(links.begin(Role::Passwords, std::process::id() as i32).is_err());
        child.join().unwrap();
    }

    #[test]
    fn either_exit_interrupts_a_join_with_no_reply_from_the_other_child() {
        for leaving in [Role::Server, Role::Passwords] {
            let (mut links, server, passwords) = pair();
            let run = move |peer: Link, role| {
                let Control::Change(x, Phase::Begin, None) = packet(&peer, role) else { panic!("expected Begin") };
                peer.change(role, x, Phase::Prepared, None).unwrap();
                assert!(matches!(packet(&peer, role), Control::Change(_, Phase::Replace, None)));
                let Control::Pair(_direct) = packet(&peer, role) else { panic!("expected the replacement pair") };
                if role == leaving {
                    peer.change(role, x, Phase::Joined, None).unwrap();
                    return;
                }
                // Keep the control open but never answer. The session must
                // see the other child's exit and cancel this transfer.
                assert!(matches!(packet(&peer, role), Control::Change(y, Phase::Abort, None) if x == y));
            };
            let a = std::thread::spawn(move || run(server, Role::Server));
            let b = std::thread::spawn(move || run(passwords, Role::Passwords));
            let mut transfer = links.begin(Role::Passwords, std::process::id() as i32).unwrap();
            let result = transfer.complete(&mut links);
            links.abort(&transfer);
            a.join().unwrap();
            b.join().unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe, "the session missed the child's exit");
        }
    }

    #[test]
    fn both_children_must_join_before_the_session_commits() {
        for lost in [false, true] {
            let (mut links, server, passwords) = pair();
            let run = move |peer: Link, role| {
                let Control::Change(change, Phase::Begin, None) = packet(&peer, role) else { panic!("expected Begin") };
                peer.change(role, change, Phase::Prepared, None).unwrap();
                assert!(matches!(packet(&peer, role), Control::Change(x, Phase::Replace, None) if x == change));
                let Control::Pair(fresh) = packet(&peer, role) else { panic!("no direct pair") };
                assert_eq!(fresh.connection(), 5);
                if lost && role == Role::Passwords {
                    return;
                }
                peer.change(role, change, Phase::Joined, None).unwrap();
                let expected = if lost { Phase::Abort } else { Phase::Commit };
                assert!(matches!(packet(&peer, role), Control::Change(x, phase, None) if x == change && phase == expected));
            };
            let a = std::thread::spawn(move || run(server, Role::Server));
            let b = std::thread::spawn(move || run(passwords, Role::Passwords));
            let transfer = links.begin(Role::Passwords, std::process::id() as i32).unwrap();
            links.finish(transfer);
            a.join().unwrap();
            b.join().unwrap();
        }
    }

    #[test]
    fn a_server_can_be_replaced_while_passwords_is_dormant() {
        let (mut links, server, passwords) = pair();
        links.passwords_online = false;
        let old = std::thread::spawn(move || {
            let Control::Change(x, Phase::Begin, None) = packet(&server, Role::Server) else { panic!("expected Begin") };
            let record = x.record(Role::Server, b"manual", None).unwrap();
            server.change(Role::Server, x, Phase::Prepared, Some(record.as_fd())).unwrap();
            server
        });
        let transfer = links.begin(Role::Server, std::process::id() as i32).unwrap();
        // Keep the server alive until the session has read Prepared. Another
        // test may have forked and still hold a copy of the socket until exec.
        let old = old.join().unwrap();
        // SAFETY: old owns the socket. End its writes even if a copy is open.
        assert_eq!(unsafe { libc::shutdown(old.as_fd().as_raw_fd(), libc::SHUT_WR) }, 0);
        drop(old);
        assert!(links.server_finished());
        let (new, server) = Link::local_pair().unwrap();
        links.server = Some(new);
        let child = std::thread::spawn(move || {
            let Control::Change(x, Phase::Replace, Some(fd)) = packet(&server, Role::Server) else { panic!("missing server record") };
            assert!(*x.open(Role::Server, fd).unwrap().0 == b"manual");
            assert!(matches!(packet(&server, Role::Server), Control::Pair(link) if link.connection() == x.new));
            server.change(Role::Server, x, Phase::Joined, None).unwrap();
            assert!(matches!(packet(&server, Role::Server), Control::Change(y, Phase::Commit, None) if y == x));
        });
        links.finish(transfer);
        child.join().unwrap();
        assert_eq!(passwords.accept(Role::Passwords).unwrap().connection(), 5);
        assert!(matches!(passwords.control(Role::Passwords), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    }
}

#[cfg(test)]
mod upgrade_test;
