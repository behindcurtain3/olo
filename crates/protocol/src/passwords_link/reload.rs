//! One replacement at a time, on the control links. Normal direct links
//! and the one-use locker connections always close on exec.
use super::*;

const MAGIC: &[u8; 5] = b"OLRD\x01";
const CONTROL: u8 = 14;
const RECORD: u8 = 15;
const SAVED: u8 = 16;
const ONLINE: u8 = 17;
const UPGRADE: u8 = 18;
const LOCAL: u8 = 19;
const LOST: u8 = 22;
const REPAIR: &[u8] = b"olo-session/passwords-repair/1";
const LOCAL_LIMIT: usize = 512;
const SIZE: usize = 54;
const LIMIT: usize = 16 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Exchange {
    pub login: [u8; 16],
    pub serial: u64,
    pub old: u64,
    pub new: u64,
    /// The session records the sender before stopping the old server.
    pub server: i32,
    pub replacing: Role,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Begin = 1,
    Prepared,
    Replace,
    Joined,
    Commit,
    Abort,
}

pub enum Control {
    Pair(Link),
    Online(u64),
    Lost(u64),
    Upgrade(u64),
    Change(Exchange, Phase, Option<OwnedFd>),
}

fn code(role: Role) -> u8 {
    match role {
        Role::Server => 1,
        Role::Passwords => 2,
    }
}

impl Exchange {
    fn encode(self, role: Role, tag: u8, len: usize) -> io::Result<[u8; SIZE]> {
        if self.login == [0; 16] || self.serial == 0 || self.old == 0 || self.new <= self.old || self.server <= 1 || len > LIMIT {
            return Err(invalid());
        }
        let mut bytes = [0; SIZE];
        bytes[..5].copy_from_slice(MAGIC);
        bytes[5] = code(role);
        bytes[6] = tag;
        bytes[7..23].copy_from_slice(&self.login);
        bytes[23..31].copy_from_slice(&self.serial.to_le_bytes());
        bytes[31..39].copy_from_slice(&self.old.to_le_bytes());
        bytes[39..47].copy_from_slice(&self.new.to_le_bytes());
        bytes[47..51].copy_from_slice(&self.server.to_le_bytes());
        bytes[51] = code(self.replacing);
        bytes[52..].copy_from_slice(&(len as u16).to_le_bytes());
        Ok(bytes)
    }

    fn decode(bytes: &[u8], role: Role) -> io::Result<(Self, Phase)> {
        let b: &[u8; SIZE] = bytes.try_into().map_err(|_| invalid())?;
        let phase = match b[6] {
            1 => Phase::Begin,
            2 => Phase::Prepared,
            3 => Phase::Replace,
            4 => Phase::Joined,
            5 => Phase::Commit,
            6 => Phase::Abort,
            _ => return Err(invalid()),
        };
        let exchange = Self {
            login: b[7..23].try_into().unwrap(),
            serial: number(&b[23..31]),
            old: number(&b[31..39]),
            new: number(&b[39..47]),
            server: i32::from_le_bytes(b[47..51].try_into().unwrap()),
            replacing: match b[51] {
                1 => Role::Server,
                2 => Role::Passwords,
                _ => return Err(invalid()),
            },
        };
        if exchange.encode(role, phase as u8, 0)? != *b {
            return Err(invalid());
        }
        Ok((exchange, phase))
    }

    /// Put the small private record in a single packet. A larger draft
    /// travels separately as authenticated ciphertext.
    pub fn record(self, role: Role, bytes: &[u8], draft: Option<BorrowedFd<'_>>) -> io::Result<OwnedFd> {
        let tag = u8::from(draft.is_some());
        if tag != 0 && role != Role::Passwords {
            return Err(invalid());
        }
        let head = self.encode(role, tag, bytes.len())?;
        let mut body = Zeroizing::new(Vec::with_capacity(SIZE + bytes.len()));
        body.extend_from_slice(&head);
        body.extend_from_slice(bytes);
        let (writer, reader) = Link::local_pair()?;
        writer.write(RECORD, self.serial, &body, draft)?;
        Ok(reader.fd)
    }

    pub fn open(self, role: Role, fd: OwnedFd) -> io::Result<Contents> {
        let sender = match role {
            Role::Server => self.server,
            Role::Passwords => std::process::id() as i32,
        };
        if sender <= 1 {
            return Err(invalid());
        }
        let link = Link::new(fd, Pid::from_raw(sender).ok_or_else(invalid)?, 0);
        let mut buffer = Zeroizing::new(vec![0; HEADER + SIZE + LIMIT]);
        let (kind, id, body, draft) = link.read(&mut buffer)?;
        if kind != RECORD || id != self.serial || body.len() < SIZE || (draft.is_some() && role != Role::Passwords) {
            return Err(invalid());
        }
        if body[..SIZE] != self.encode(role, u8::from(draft.is_some()), body.len() - SIZE)? {
            return Err(invalid());
        }
        Ok((Zeroizing::new(body[SIZE..].to_vec()), draft))
    }
}

type Contents = (Zeroizing<Vec<u8>>, Option<OwnedFd>);

fn carries(role: Role, exchange: Exchange, phase: Phase) -> bool {
    role == Role::Server && exchange.replacing == Role::Server && matches!(phase, Phase::Prepared | Phase::Replace)
}

impl Link {
    /// A live child acknowledges a specific introduction. A sleeping
    /// Passwords waits for a launch before accepting an introduction.
    pub fn online(&self, role: Role, connection: u64) -> io::Result<()> {
        if self.connection != 0 || connection == 0 {
            return Err(invalid());
        }
        self.write(ONLINE, connection, &[MAGIC.as_slice(), &[code(role)]].concat(), None)
    }

    /// Only the Passwords reader reports a broken direct pair. Both ends
    /// see the break. A supervisor from before repair rejects unknown tags.
    pub fn lost(&self, connection: u64) -> io::Result<()> {
        if self.connection != 0 || connection == 0 {
            return Err(invalid());
        }
        let program = std::path::PathBuf::from(format!("/proc/{}/exe", self.peer.as_raw_nonzero()));
        // Every session with a verified priority witness speaks Lost.
        if self.witnessed || olo_xdg::supports_reader(&program, REPAIR) {
            self.write(LOST, connection, REPAIR, None)?;
        }
        Ok(())
    }

    pub fn request_upgrade(&self, connection: u64) -> io::Result<()> {
        if self.connection != 0 || connection == 0 {
            return Err(invalid());
        }
        self.write(UPGRADE, connection, MAGIC, None)
    }

    /// Take the reader left by this process at exec. Its first packet
    /// must carry this process's own credentials.
    ///
    /// # Safety
    /// The caller owns the inherited descriptor and must take it once
    /// before starting any threads or children.
    pub unsafe fn resume(number: std::ffi::OsString) -> Option<Self> {
        // SAFETY: the previous image left this socket to us.
        let mut reader = unsafe { Self::take(number) }?;
        reader.peer = rustix::process::getpid();
        Some(reader)
    }

    pub fn change(&self, role: Role, exchange: Exchange, phase: Phase, record: Option<BorrowedFd<'_>>) -> io::Result<()> {
        if self.connection != 0 || record.is_some() != carries(role, exchange, phase) {
            return Err(invalid());
        }
        self.write(CONTROL, exchange.serial, &exchange.encode(role, phase as u8, 0)?, record)
    }

    /// The introduction and the reload share a single packet sequence.
    pub fn control(&self, role: Role) -> io::Result<Control> {
        self.decode_control(role).inspect_err(|error| {
            if error.kind() != io::ErrorKind::WouldBlock {
                let _ = net::shutdown(self, net::Shutdown::Both);
            }
        })
    }

    fn decode_control(&self, role: Role) -> io::Result<Control> {
        if self.connection != 0 {
            return Err(invalid());
        }
        let mut buffer = Zeroizing::new([0; HEADER + SIZE]);
        let (kind, id, body, fd) = self.read(&mut *buffer)?;
        if id != 0 && fd.is_none() {
            if kind == ONLINE && body.strip_prefix(MAGIC) == Some(&[code(role)]) {
                return Ok(Control::Online(id));
            }
            // Keep the marker intact in the session binary for lost().
            if kind == LOST && role == Role::Passwords && body == std::hint::black_box(REPAIR) {
                return Ok(Control::Lost(id));
            }
            if kind == UPGRADE && role == Role::Passwords && body == MAGIC {
                return Ok(Control::Upgrade(id));
            }
        }
        if kind != CONTROL {
            return Self::introduction(role, kind, id, body, fd).map(Control::Pair);
        }
        let (exchange, phase) = Exchange::decode(body, role)?;
        if exchange.serial != id || fd.is_some() != carries(role, exchange, phase) {
            return Err(invalid());
        }
        Ok(Control::Change(exchange, phase, fd))
    }

    /// Session metadata or a Passwords replacement record for this
    /// same process. Control sockets follow as separate packets.
    pub fn save_local(&self, bytes: &[u8], record: Option<BorrowedFd<'_>>) -> io::Result<()> {
        if self.peer != rustix::process::getpid() || self.connection != 0 || bytes.len() > LOCAL_LIMIT {
            return Err(invalid());
        }
        self.write(LOCAL, 1, bytes, record)
    }

    pub fn take_local(&self) -> io::Result<Contents> {
        if self.peer != rustix::process::getpid() || self.connection != 0 {
            return Err(invalid());
        }
        let mut buffer = Zeroizing::new([0; HEADER + LOCAL_LIMIT]);
        let (kind, id, body, fd) = self.read(&mut *buffer)?;
        if kind != LOCAL || id != 1 {
            return Err(invalid());
        }
        Ok((Zeroizing::new(body.to_vec()), fd))
    }

    /// Queue a control socket for the same process after exec. The
    /// socket stays CLOEXEC. Only the one-use reader needs to survive.
    pub fn save_control(&self, role: Role, control: &Link) -> io::Result<()> {
        if self.peer != rustix::process::getpid() || self.connection != 0 || control.connection != 0 {
            return Err(invalid());
        }
        let mut bytes = [0; 26];
        bytes[..5].copy_from_slice(MAGIC);
        bytes[5] = code(role);
        bytes[6..10].copy_from_slice(&control.peer.as_raw_nonzero().get().to_le_bytes());
        bytes[10..18].copy_from_slice(&control.sent.get().to_le_bytes());
        bytes[18..].copy_from_slice(&control.received.get().to_le_bytes());
        self.write(SAVED, 0, &bytes, Some(control.as_fd()))
    }

    pub fn take_control(&self, role: Role, expected: i32) -> io::Result<Link> {
        if self.peer != rustix::process::getpid() || self.connection != 0 || expected <= 1 {
            return Err(invalid());
        }
        let mut buffer = Zeroizing::new([0; HEADER + 26]);
        let (kind, id, body, fd) = self.read(&mut *buffer)?;
        if kind != SAVED || id != 0 || body.len() != 26 || &body[..5] != MAGIC || body[5] != code(role) || body[6..10] != expected.to_le_bytes() {
            return Err(invalid());
        }
        let link = Link::new(fd.ok_or_else(invalid)?, Pid::from_raw(expected).ok_or_else(invalid)?, 0);
        link.sent.set(number(&body[10..18]));
        link.received.set(number(&body[18..]));
        Ok(link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::fcntl_getfd;

    fn exchange() -> Exchange {
        Exchange { login: [7; 16], serial: 1, old: 4, new: 5, server: std::process::id() as i32, replacing: Role::Server }
    }

    #[test]
    fn carried_controls_keep_both_sequences_and_get_a_new_pair() {
        let (session, server) = Link::local_pair().unwrap();
        let (other, passwords) = Link::local_pair().unwrap();
        let change = exchange();
        Link::introduce(&session, &other, change.old).unwrap();
        let old = server.accept(Role::Server).unwrap();
        let previous = passwords.accept(Role::Passwords).unwrap();
        server.online(Role::Server, old.connection()).unwrap();
        assert!(matches!(session.control(Role::Server), Ok(Control::Online(4))));
        passwords.request_upgrade(previous.connection()).unwrap();
        assert!(matches!(other.control(Role::Passwords), Ok(Control::Upgrade(4))));
        session.change(Role::Server, change, Phase::Begin, None).unwrap();
        assert!(matches!(server.control(Role::Server), Ok(Control::Change(x, Phase::Begin, None)) if x == change));
        let record = change.record(Role::Server, b"sample", None).unwrap();
        server.change(Role::Server, change, Phase::Prepared, Some(record.as_fd())).unwrap();
        let Control::Change(_, Phase::Prepared, Some(fd)) = session.control(Role::Server).unwrap() else { panic!("no record") };
        let here = std::process::id() as i32;
        assert!(fcntl_getfd(&fd).unwrap().contains(FdFlags::CLOEXEC));
        let (bytes, draft) = change.open(Role::Server, fd).unwrap();
        assert!(draft.is_none() && *bytes == b"sample");
        let (tx, rx) = Link::local_pair().unwrap();
        tx.save_control(Role::Server, &session).unwrap();
        drop((session, tx));
        let new = rx.take_control(Role::Server, here).unwrap();
        assert!(fcntl_getfd(&new).unwrap().contains(FdFlags::CLOEXEC));
        assert!(rx.take_control(Role::Server, here).is_err());
        Link::introduce(&new, &other, change.new).unwrap();
        let Control::Pair(current) = server.control(Role::Server).unwrap() else { panic!("no new pair") };
        let current_passwords = passwords.accept(Role::Passwords).unwrap();
        drop((old, previous));
        server.change(Role::Server, change, Phase::Joined, None).unwrap();
        assert!(matches!(new.control(Role::Server), Ok(Control::Change(x, Phase::Joined, None)) if x == change));
        assert_eq!(current.connection(), change.new);
        current_passwords.send(Message::Ready).unwrap();
        assert!(matches!(current.receive(), Ok(Message::Ready)));
    }

    #[test]
    fn the_successor_rejects_a_record_for_another_login_or_replacement() {
        let x = exchange();
        let here = std::process::id() as i32;
        let record = || x.record(Role::Server, b"sample", None).unwrap();
        for change in [Exchange { login: [8; 16], ..x }, Exchange { serial: 2, ..x }, Exchange { new: 6, ..x }] {
            assert!(change.open(Role::Server, record()).is_err());
        }
        assert!(x.open(Role::Passwords, record()).is_err());
        let wrong = Exchange { server: here + 1, ..x };
        let fd = wrong.record(Role::Server, b"sample", None).unwrap();
        assert!(wrong.open(Role::Server, fd).is_err());
        let (sender, receiver) = Link::local_pair().unwrap();
        let mut future = x.encode(Role::Server, Phase::Begin as u8, 0).unwrap();
        future[4] += 1;
        sender.write(CONTROL, x.serial, &future, None).unwrap();
        assert!(receiver.control(Role::Server).is_err(), "accepted an unknown version");
        let (sender, receiver) = Link::local_pair().unwrap();
        let head = x.encode(Role::Server, Phase::Prepared as u8, 0).unwrap();
        sender.write(CONTROL, x.serial, &head, None).unwrap();
        assert!(receiver.control(Role::Server).is_err(), "a server replacement needs a private record");
    }
}
