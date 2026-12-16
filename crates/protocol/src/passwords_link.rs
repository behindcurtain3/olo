//! Private connections for Passwords. Only olo-session introduces the two
//! children. The server gives each locker a separate pair of its own.
//! The sender of a packet matters even after the socket has been passed.
use std::{
    cell::Cell,
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Child, Command},
};

use rustix::{
    io::{FdFlags, fcntl_setfd},
    net::{self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType},
    process::{Pid, getppid, getuid},
};
use zeroize::Zeroizing;

mod parent;
pub mod reload;
pub mod retained;

const INHERITED: &str = "OLO_PASSWORDS_FD";
const VERSION: &[u8; 5] = b"OLPW\x01";
const HEADER: usize = 32;
const MAX_BODY: usize = 49;

pub type Key = Zeroizing<[u8; 49]>;

/// The first Check asks for the current interval and offers confirmation.
/// Old servers echo this number in a Decision. Only a Sync invites Applied.
pub const SYNC: u64 = u64::MAX;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Server,
    Passwords,
}

/// Each change of policy or screen state retires the preceding cycle.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub locked: bool,
    pub olo: bool,
    pub unlock_with_screen: bool,
    pub manual: bool,
}

/// The cycle number matches a proof to its unlock. A decision belongs
/// only to the request that asked, even when two come from the same app.
pub enum Message {
    Ready,
    State(u64, Policy),
    Screen(u64, Method),
    Check(u64),
    Decision { request: u64, interval: u64, until: u64 },
    Approval(u64, Key),
    End(u64),
    FileLock,
    ExplicitUnlock(u64),
    Sync { interval: u64, until: u64 },
    Applied { interval: u64, cycle: u64, opened: bool },
}

pub enum Method {
    Password(Key),
    Face,
    Finger,
}

pub struct Link {
    fd: OwnedFd,
    peer: Pid,
    connection: u64,
    witnessed: bool,
    sent: Cell<u64>,
    received: Cell<u64>,
}

impl AsFd for Link {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// The running program can outlive its installed copy across an upgrade.
pub fn sibling(pid: i32, names: &[&str]) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|path| sibling_path(&path, names))
}

fn sibling_path(theirs: &std::path::Path, names: &[&str]) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(mine) = std::env::current_exe() else { return false };
    let Some(name) = theirs.file_name() else { return false };
    let bytes = name.as_bytes();
    let name = bytes.strip_suffix(b" (deleted)").unwrap_or(bytes);
    theirs.parent() == mine.parent() && names.iter().any(|n| n.as_bytes() == name)
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let (a, b) = net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC | SocketFlags::NONBLOCK, None)?;
    for fd in [&a, &b] {
        net::sockopt::set_socket_passcred(fd, true)?;
    }
    Ok((a, b))
}

impl Link {
    fn new(fd: OwnedFd, peer: Pid, connection: u64) -> Self {
        Self { fd, peer, connection, witnessed: false, sent: Cell::new(0), received: Cell::new(0) }
    }

    /// Both ends start here. A launch replaces the expected sender
    /// at the parent's end with the actual child pid.
    pub fn local_pair() -> io::Result<(Self, Self)> {
        let (a, b) = pair()?;
        let here = rustix::process::getpid();
        Ok((Self::new(a, here, 0), Self::new(b, here, 0)))
    }

    /// Only the program being started may inherit this end. Consume
    /// the command so the parent's copy closes on return.
    pub fn spawn(mut cmd: Command) -> io::Result<(Child, Self)> {
        let (mut parent, child) = Self::local_pair()?;
        let child = child.fd;
        cmd.env(INHERITED, child.as_raw_fd().to_string());
        // SAFETY: fcntl is async-signal-safe. The closure owns the fd.
        unsafe {
            cmd.pre_exec(move || Ok(fcntl_setfd(&child, FdFlags::empty())?));
        }
        let process = cmd.spawn()?;
        let pid = Pid::from_raw(process.id() as i32).ok_or_else(invalid)?;
        parent.peer = pid;
        Ok((process, parent))
    }

    /// Take the launcher's connection once, as main starts.
    ///
    /// # Safety
    /// Call before starting threads. The launcher must pass ownership
    /// of the named descriptor to this process.
    pub unsafe fn inherited(launcher: &str) -> Option<Self> {
        let number = std::env::var_os(INHERITED)?;
        // SAFETY: main is still single-threaded.
        unsafe { std::env::remove_var(INHERITED) };
        // SAFETY: this is the one fd supplied by the launcher.
        let mut link = unsafe { Self::take(number) }?;
        link.check_parent(launcher, false).ok()?;
        Some(link)
    }

    unsafe fn take(number: std::ffi::OsString) -> Option<Self> {
        use std::os::unix::fs::FileTypeExt as _;
        let raw = number.to_str()?.parse::<i32>().ok().filter(|n| *n >= 3)?;
        if !std::fs::metadata(format!("/proc/self/fd/{raw}")).ok()?.file_type().is_socket() {
            return None;
        }
        // SAFETY: the launcher handed over this socket at exec.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        fcntl_setfd(&fd, FdFlags::CLOEXEC).ok()?;
        Some(Self::new(fd, getppid()?, 0))
    }

    /// A new pair every time either child starts. The session retains
    /// neither end of the direct connection.
    pub fn introduce(server: &Self, passwords: &Self, connection: u64) -> io::Result<()> {
        let (a, b) = pair()?;
        server.write(1, connection, &passwords.peer.as_raw_nonzero().get().to_le_bytes(), Some(a.as_fd()))?;
        passwords.write(2, connection, &server.peer.as_raw_nonzero().get().to_le_bytes(), Some(b.as_fd()))
    }

    pub fn accept(&self, role: Role) -> io::Result<Self> {
        let mut buf = Zeroizing::new([0; HEADER + MAX_BODY]);
        let (kind, id, bytes, passed) = self.read(&mut *buf)?;
        Self::introduction(role, kind, id, bytes, passed)
    }

    fn introduction(role: Role, kind: u8, id: u64, bytes: &[u8], passed: Option<OwnedFd>) -> io::Result<Self> {
        let expected = match role {
            Role::Server => 1,
            Role::Passwords => 2,
        };
        if id == 0 || kind != expected {
            return Err(invalid());
        }
        let pid = i32::from_le_bytes(bytes.try_into().map_err(|_| invalid())?);
        if pid <= 1 {
            return Err(invalid());
        }
        let peer = Pid::from_raw(pid).ok_or_else(invalid)?;
        Ok(Self::new(passed.ok_or_else(invalid)?, peer, id))
    }

    pub fn connection(&self) -> u64 {
        self.connection
    }

    pub fn send(&self, message: Message) -> io::Result<()> {
        use Message::*;
        match message {
            Ready => self.write(3, 0, &[], None),
            State(id, p) => self.write(4, id, &[p.locked as u8, p.olo as u8, p.unlock_with_screen as u8, p.manual as u8], None),
            Screen(id, Method::Password(key)) => self.write(5, id, &*key, None),
            Screen(id, Method::Face) => self.write(6, id, &[], None),
            Screen(id, Method::Finger) => self.write(7, id, &[], None),
            Check(id) => self.write(8, id, &[], None),
            Decision { request, interval, until } => {
                let mut body = [0; 16];
                body[..8].copy_from_slice(&interval.to_le_bytes());
                body[8..].copy_from_slice(&until.to_le_bytes());
                self.write(9, request, &body, None)
            }
            Approval(id, key) => self.write(10, id, &*key, None),
            End(id) => self.write(11, id, &[], None),
            FileLock => self.write(12, 0, &[], None),
            ExplicitUnlock(cycle) => self.write(13, cycle, &[], None),
            Sync { interval, until } => self.write(20, interval, &until.to_le_bytes(), None),
            Applied { interval, cycle, opened } => {
                let mut body = [0; 9];
                body[..8].copy_from_slice(&cycle.to_le_bytes());
                body[8] = u8::from(opened);
                self.write(21, interval, &body, None)
            }
        }
    }

    pub fn receive(&self) -> io::Result<Message> {
        let message = self.decode();
        if matches!(&message, Err(e) if e.kind() != io::ErrorKind::WouldBlock) {
            let _ = net::shutdown(self, net::Shutdown::Both);
        }
        message
    }

    fn decode(&self) -> io::Result<Message> {
        use Message::*;
        let mut buf = Zeroizing::new([0; HEADER + MAX_BODY]);
        let (kind, id, bytes, passed) = self.read(&mut *buf)?;
        if passed.is_some() {
            return Err(invalid());
        }
        match (kind, id, bytes) {
            (3, 0, []) => Ok(Ready),
            (4, _, [a, b, c, d]) if bytes.iter().all(|v| *v <= 1) => Ok(State(id, Policy { locked: *a != 0, olo: *b != 0, unlock_with_screen: *c != 0, manual: *d != 0 })),
            (5 | 10, _, [1, ..]) if bytes.len() == MAX_BODY => {
                let mut key = Zeroizing::new([0; 49]);
                key.copy_from_slice(bytes);
                Ok(if kind == 5 { Screen(id, Method::Password(key)) } else { Approval(id, key) })
            }
            (6, _, []) => Ok(Screen(id, Method::Face)),
            (7, _, []) => Ok(Screen(id, Method::Finger)),
            (8, _, []) => Ok(Check(id)),
            (9, _, _) if bytes.len() == 16 => Ok(Decision { request: id, interval: number(&bytes[..8]), until: number(&bytes[8..]) }),
            (11, _, []) => Ok(End(id)),
            (12, 0, []) => Ok(FileLock),
            (13, _, []) => Ok(ExplicitUnlock(id)),
            (20, _, _) if bytes.len() == 8 && (id != 0 || number(bytes) == 0) => Ok(Sync { interval: id, until: number(bytes) }),
            (21, 1.., [cycle @ .., opened @ 0..=1]) if cycle.len() == 8 => Ok(Applied { interval: id, cycle: number(cycle), opened: *opened == 1 }),
            _ => Err(invalid()),
        }
    }

    fn write(&self, kind: u8, id: u64, body: &[u8], pass: Option<BorrowedFd<'_>>) -> io::Result<()> {
        // A full socket ends the exchange. Never queue a proof or a new
        // connection for delivery to a later program.
        self.packet(kind, id, body, pass).inspect_err(|_| {
            let _ = net::shutdown(self, net::Shutdown::Both);
        })
    }

    fn packet(&self, kind: u8, id: u64, body: &[u8], pass: Option<BorrowedFd<'_>>) -> io::Result<()> {
        let seq = self.sent.get().checked_add(1).ok_or_else(invalid)?;
        let mut header = [0; HEADER];
        header[..5].copy_from_slice(VERSION);
        header[5] = kind;
        header[6..8].copy_from_slice(&(body.len() as u16).to_le_bytes());
        header[8..16].copy_from_slice(&self.connection.to_le_bytes());
        header[16..24].copy_from_slice(&seq.to_le_bytes());
        header[24..].copy_from_slice(&id.to_le_bytes());
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        if pass.is_some() && !ancillary.push(SendAncillaryMessage::ScmRights(pass.as_slice())) {
            return Err(invalid());
        }
        let n = net::sendmsg(self, &[IoSlice::new(&header), IoSlice::new(body)], &mut ancillary, SendFlags::NOSIGNAL | SendFlags::DONTWAIT)?;
        if n != HEADER + body.len() {
            return Err(invalid());
        }
        self.sent.set(seq);
        Ok(())
    }

    fn read<'a>(&self, buf: &'a mut [u8]) -> io::Result<(u8, u64, &'a [u8], Option<OwnedFd>)> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmCredentials(1), ScmRights(1))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let msg = net::recvmsg(self, &mut [IoSliceMut::new(buf)], &mut ancillary, RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT)?;
        if msg.bytes == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if msg.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) || msg.bytes < HEADER || &buf[..5] != VERSION {
            return Err(invalid());
        }
        let mut sender = false;
        let mut passed = None;
        for part in ancillary.drain() {
            match part {
                RecvAncillaryMessage::ScmCredentials(c) if !sender && c.pid == self.peer && c.uid == getuid() => sender = true,
                RecvAncillaryMessage::ScmRights(mut fds) if passed.is_none() => {
                    passed = fds.next();
                    if passed.is_none() || fds.next().is_some() {
                        return Err(invalid());
                    }
                }
                _ => return Err(invalid()),
            }
        }
        let len = u16::from_le_bytes([buf[6], buf[7]]) as usize;
        let seq = number(&buf[16..24]);
        if !sender || msg.bytes != HEADER + len || number(&buf[8..16]) != self.connection || self.received.get().checked_add(1) != Some(seq) {
            return Err(invalid());
        }
        self.received.set(seq);
        Ok((buf[5], number(&buf[24..32]), &buf[HEADER..msg.bytes], passed))
    }
}

fn number(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet_or_eof(link: &Link) -> bool {
        use std::time::{Duration, Instant};

        const HANG_GUARD: Duration = Duration::from_secs(75);
        let deadline = Instant::now() + HANG_GUARD;
        let mut fd = libc::pollfd { fd: link.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            // SAFETY: the link keeps this descriptor open for the entire wait.
            let count = unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) };
            if count >= 0 {
                return count == 1 && fd.revents & (libc::POLLIN | libc::POLLHUP) != 0;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
        false
    }

    #[test]
    fn the_session_replaces_only_the_direct_connection() {
        let (session, server) = Link::local_pair().unwrap();
        for connection in [1, 2] {
            let (child, passwords) = Link::local_pair().unwrap();
            Link::introduce(&session, &child, connection).unwrap();
            let peer = server.accept(Role::Server).unwrap();
            let link = passwords.accept(Role::Passwords).unwrap();
            assert_eq!(peer.connection(), connection);
            link.send(Message::Check(72)).unwrap();
            assert!(matches!(peer.receive(), Ok(Message::Check(72))));
            peer.send(Message::Approval(4, Zeroizing::new([1; 49]))).unwrap();
            assert!(matches!(link.receive(), Ok(Message::Approval(4, k)) if *k == [1; 49]));
            drop(link);
            // A concurrent fork can keep a copy of the socket open until exec.
            // Wait for the last copy to close before reading the nonblocking peer.
            assert!(packet_or_eof(&peer), "hang guard waiting for the direct connection to close");
            assert!(matches!(peer.receive(), Err(e) if e.kind() == io::ErrorKind::UnexpectedEof));
        }
    }

    #[test]
    fn an_unexpected_sender_cannot_deliver_a_packet() {
        const CHILD: &str = "OLO_TEST_SENDER";
        if std::env::var_os(CHILD).is_some() {
            let number = std::env::var_os(INHERITED).unwrap();
            // SAFETY: the parent below passed this socket to this one test.
            let link = unsafe { Link::take(number) }.unwrap();
            link.send(Message::Ready).unwrap();
            link.send(Message::Check(3)).unwrap();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.env_clear()
            .env(CHILD, "1")
            .env("HOME", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("TMPDIR", dir.path())
            .env("WAYLAND_DISPLAY", "sample")
            .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/bus", dir.path().display()))
            .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/none", dir.path().display()))
            .args(["--exact", std::thread::current().name().unwrap()]);
        let (mut child, mut link) = Link::spawn(cmd).unwrap();
        if !packet_or_eof(&link) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("hang guard waiting for sender");
        }
        assert!(child.wait().unwrap().success());
        assert!(matches!(link.receive(), Ok(Message::Ready)));
        // The same bytes from the same socket must fail if this was
        // not the process the launcher named.
        link.peer = rustix::process::getpid();
        assert!(link.receive().is_err());
    }

    #[test]
    fn a_full_connection_and_an_unknown_version_both_end_the_exchange() {
        let (peer, link) = Link::local_pair().unwrap();
        let mut packet = [0; HEADER];
        packet[..5].copy_from_slice(b"OLPW\x02");
        packet[5] = 3;
        packet[16] = 1;
        net::send(&peer, &packet, SendFlags::NOSIGNAL).unwrap();
        assert!(matches!(link.receive(), Err(e) if e.kind() == io::ErrorKind::InvalidData));
        assert!(peer.send(Message::Ready).is_err(), "the connection stayed open after a version error");

        let (peer, link) = Link::local_pair().unwrap();
        let error = loop {
            if let Err(e) = link.send(Message::Check(1)) {
                break e;
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(peer.send(Message::Ready).is_err(), "a full connection could still answer");
    }

    #[test]
    fn the_connection_rejects_repeated_packets_and_unexpected_contents() {
        let (peer, link) = Link::local_pair().unwrap();
        peer.send(Message::Check(1)).unwrap();
        assert!(link.receive().is_ok());
        peer.sent.set(0);
        peer.send(Message::Check(1)).unwrap();
        assert!(link.receive().is_err());
        for body in [&[1; 48][..], &[1; 50], &[2; 49]] {
            let (peer, link) = Link::local_pair().unwrap();
            peer.write(5, 1, body, None).unwrap();
            assert!(link.receive().is_err());
        }
        let (peer, link) = Link::local_pair().unwrap();
        peer.write(3, 0, &[], Some(peer.as_fd())).unwrap();
        assert!(link.receive().is_err());
        // A deadline requires an interval. A confirmation carries a
        // cycle, one boolean and no descriptor.
        for (tag, interval, body) in [(20, 0, &[1; 8][..]), (20, 7, &[1; 9]), (21, 0, &[1; 9]), (21, 7, &[1; 8]), (21, 7, &[2; 9])] {
            let (peer, link) = Link::local_pair().unwrap();
            peer.write(tag, interval, body, None).unwrap();
            assert!(link.receive().is_err());
        }
    }
}
