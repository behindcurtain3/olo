//! Only the session can tell the new process which exchange to open.
//! The worker reopens the named vault with the verified password key.
//! The working key and decrypted items never leave the old worker.
use crate::{store::PasswordKey, vault::draft::Draft};
use olo_protocol::passwords_link::{Link, Role, reload::Exchange};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const VERSION: &[u8] = b"olo-passwords/private-reload/1";
const SEALS: i32 = libc::F_SEAL_SEAL | libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn anonymous(bytes: &[u8]) -> io::Result<File> {
    // SAFETY: the name is a C string. Take ownership on success.
    let fd = unsafe { libc::memfd_create(c"edit".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes)?;
    file.rewind()?;
    // SAFETY: the file owns fd and there are no writable mappings.
    if unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, SEALS) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

#[derive(Default)]
pub(crate) struct Held {
    pub generation: u64,
    pub cached: Option<([u8; 16], PasswordKey)>,
    pub draft: Option<Draft>,
    pub open: bool,
}

pub(crate) struct Resume {
    pub held: Held,
    pub manual: bool,
    pub last_use: Instant,
}

// Instant has no portable representation. Sample CLOCK_MONOTONIC on
// the early side in the old process and on the late side in the new one.
fn ticks() -> io::Result<Duration> {
    let mut at = std::mem::MaybeUninit::uninit();
    // SAFETY: a successful clock_gettime fills the whole timespec.
    let at = unsafe {
        if libc::clock_gettime(libc::CLOCK_MONOTONIC, at.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        at.assume_init()
    };
    let now = Duration::new(at.tv_sec as u64, at.tv_nsec as u32);
    // The reload tests place the last edit two minutes ago. Give both
    // processes the same clock origin even on a freshly booted guest.
    #[cfg(test)]
    let now = now + Duration::from_secs(180);
    Ok(now)
}

impl Resume {
    pub fn record(self, x: Exchange) -> io::Result<OwnedFd> {
        let Held { generation, cached, draft, open } = self.held;
        let last = ticks()?.saturating_sub(self.last_use.elapsed());
        let mut body = Zeroizing::new(Vec::with_capacity(VERSION.len() + 4 + 16 + 65 + 32));
        body.extend_from_slice(VERSION);
        body.extend_from_slice(&[self.manual as u8, open as u8, cached.is_some() as u8, draft.is_some() as u8]);
        body.extend_from_slice(&generation.to_le_bytes());
        body.extend_from_slice(&(last.as_nanos() as u64).to_le_bytes());
        if let Some((id, key)) = cached {
            body.extend_from_slice(&id);
            body.extend_from_slice(&*key);
        }
        let edit = if let Some(edit) = draft {
            body.extend_from_slice(&edit.id);
            body.extend_from_slice(&edit.generation.to_le_bytes());
            body.extend_from_slice(&(edit.ciphertext.len() as u64).to_le_bytes());
            Some(anonymous(&edit.ciphertext)?)
        } else {
            None
        };
        x.record(Role::Passwords, &body, edit.as_ref().map(AsFd::as_fd))
    }

    pub fn read(x: Exchange, record: OwnedFd) -> io::Result<Self> {
        let (body, file) = x.open(Role::Passwords, record)?;
        let bytes = body.strip_prefix(VERSION).ok_or_else(invalid)?;
        if bytes.len() < 20 || bytes[..4].iter().any(|&n| n > 1) {
            return Err(invalid());
        }
        let manual = bytes[0] == 1;
        let open = bytes[1] == 1;
        let has_key = bytes[2] == 1;
        let has_edit = bytes[3] == 1;
        if bytes.len() != 20 + 65 * has_key as usize + 32 * has_edit as usize || file.is_some() != has_edit || open && !has_key || manual && has_key {
            return Err(invalid());
        }
        let generation = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
        if generation >= u64::MAX - 1 {
            return Err(invalid());
        }
        let last = Duration::from_nanos(u64::from_le_bytes(bytes[12..20].try_into().unwrap()));
        let last_use = Instant::now().checked_sub(ticks()?.checked_sub(last).ok_or_else(invalid)?).ok_or_else(invalid)?;
        let cached = if has_key {
            if bytes[36] != 1 {
                return Err(invalid());
            }
            let mut key = Zeroizing::new([0; 49]);
            key.copy_from_slice(&bytes[36..85]);
            Some((bytes[20..36].try_into().unwrap(), key))
        } else {
            None
        };
        let draft = if let Some(fd) = file {
            let bytes = &bytes[bytes.len() - 32..];
            let id = bytes[..16].try_into().unwrap();
            let at = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
            let size = u64::from_le_bytes(bytes[24..].try_into().unwrap());
            let mut file = File::from(fd);
            // SAFETY: file owns the descriptor during F_GET_SEALS.
            let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
            if seals != SEALS || size == 0 || file.metadata()?.len() != size || at > generation {
                return Err(invalid());
            }
            let mut ciphertext = Vec::new();
            ciphertext.try_reserve_exact(usize::try_from(size).map_err(|_| invalid())?).map_err(|_| invalid())?;
            if file.read_to_end(&mut ciphertext)? as u64 != size {
                return Err(invalid());
            }
            Some(Draft { id, generation: at, ciphertext })
        } else {
            None
        };
        Ok(Self { held: Held { generation, cached, draft, open }, manual, last_use })
    }
}

use olo_protocol::passwords_link::reload::{Control, Phase};
use std::{
    path::Path,
    sync::{Arc, Condvar, Mutex, mpsc},
};

// The old reader accepts Replace and leaves the direct pair queued.
// Until Replace it must be able to receive Abort without an exec.
const HANDOFF_LIMIT: Duration = Duration::from_secs(15);

pub(crate) struct Launch {
    pub parent: Link,
    pub record: Option<(Exchange, OwnedFd)>,
}

impl Launch {
    /// # Safety
    /// Call once before threads or children can inherit a descriptor.
    pub unsafe fn take() -> Option<Self> {
        // SAFETY: main calls this once before any threads start.
        unsafe {
            if let Some(number) = std::env::var_os("OLO_UPGRADE_FD") {
                std::env::remove_var("OLO_UPGRADE_FD");
                let reader = Link::resume(number)?;
                let pid = libc::getppid();
                let mut launch = Self::claim(reader, pid).ok()?;
                launch.parent.check_parent("olo-session", false).ok()?;
                return Some(launch);
            }
            Some(Self { parent: Link::inherited("olo-session")?, record: None })
        }
    }

    pub fn claim(reader: Link, pid: i32) -> io::Result<Self> {
        let (bytes, record) = reader.take_local()?;
        if bytes.as_slice() != VERSION {
            return Err(invalid());
        }
        let Control::Change(x, Phase::Replace, None) = reader.control(Role::Passwords)? else { return Err(invalid()) };
        Ok(Self { parent: reader.take_control(Role::Passwords, pid)?, record: Some((x, record.ok_or_else(invalid)?)) })
    }
}

pub(crate) struct Bridge {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    parent: Option<Link>,
    connection: u64,
    prepared: Option<Exchange>,
    replacing: bool,
    failed: bool,
}

pub(crate) struct Capture {
    pub worker: mpsc::Receiver<Held>,
    pub generation: u64,
    pub open: bool,
    pub manual: bool,
    pub last_use: Instant,
}

impl State {
    fn parent(&self) -> io::Result<&Link> {
        self.parent.as_ref().ok_or_else(invalid)
    }
}

impl Bridge {
    pub fn new(parent: Option<Link>) -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(State { parent, connection: 0, prepared: None, replacing: false, failed: false }), changed: Condvar::new() })
    }

    pub fn fd(&self) -> i32 {
        self.state.lock().unwrap().parent.as_ref().map_or(-1, |link| link.as_fd().as_raw_fd())
    }

    pub fn reconnect(&self, link: Link) {
        let mut state = self.state.lock().unwrap();
        state.parent = Some(link);
        state.connection = 0;
        state.failed = false;
        state.replacing = false;
    }

    pub fn control(&self) -> io::Result<Control> {
        self.state.lock().unwrap().parent()?.control(Role::Passwords)
    }

    pub fn online(&self, number: u64, joined: bool) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.connection = number;
        if !joined {
            state.parent()?.online(Role::Passwords, number)?;
        }
        Ok(())
    }

    pub fn lost(&self, number: u64) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.connection = 0;
        self.changed.notify_all();
        state.parent()?.lost(number)
    }

    pub fn joined(&self, x: Exchange) -> io::Result<()> {
        self.state.lock().unwrap().parent()?.change(Role::Passwords, x, Phase::Joined, None)
    }

    fn next(&self) -> io::Result<Control> {
        let mut fd = libc::pollfd { fd: self.fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: the bridge owns the control for the entire wait.
        if unsafe { libc::poll(&mut fd, 1, HANDOFF_LIMIT.as_millis() as i32) } != 1 || fd.revents != libc::POLLIN {
            return Err(invalid());
        }
        self.control()
    }

    pub fn outcome(&self, x: Exchange, expected: Phase) -> io::Result<bool> {
        match self.next()? {
            Control::Change(y, phase, None) if y == x && phase == expected => Ok(true),
            Control::Change(y, Phase::Abort, None) if y == x => Ok(false),
            _ => Err(invalid()),
        }
    }

    pub fn suspend(&self, x: Exchange) -> io::Result<()> {
        {
            let mut state = self.state.lock().unwrap();
            if state.failed || state.prepared.is_some() || state.connection != x.old {
                return Err(invalid());
            }
            state.prepared = Some(x);
            state.parent()?.change(Role::Passwords, x, Phase::Prepared, None)?;
        }
        if self.outcome(x, Phase::Replace)? {
            let mut state = self.state.lock().unwrap();
            state.replacing = true;
            self.changed.notify_all();
            // A successful exec replaces this thread. On failure discard
            // the candidate pair and take the next ordinary introduction.
            let (mut state, _) = self.changed.wait_timeout_while(state, HANDOFF_LIMIT, |s| s.replacing).unwrap();
            state.replacing = false;
            state.parent()?.change(Role::Passwords, x, Phase::Abort, None)?;
            state.parent()?.cancel_parent_offer()?;
            drop(state);
            match self.next()? {
                Control::Change(y, Phase::Abort, None) if y == x => (),
                Control::Pair(link) if link.connection() == x.new => {
                    drop(link);
                    if !matches!(self.next()?, Control::Change(y, Phase::Abort, None) if y == x) {
                        return Err(invalid());
                    }
                }
                _ => return Err(invalid()),
            }
        }
        let mut state = self.state.lock().unwrap();
        state.connection = 0;
        state.prepared = None;
        self.changed.notify_all();
        Ok(())
    }

    pub fn cancel(&self, x: Exchange) -> io::Result<()> {
        self.state.lock().unwrap().parent()?.change(Role::Passwords, x, Phase::Abort, None)?;
        if !matches!(self.next()?, Control::Change(y, Phase::Abort, None) if y == x) {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn exec_failed(&self) {
        self.state.lock().unwrap().replacing = false;
        self.changed.notify_all();
    }

    pub fn abort(&self) {
        let mut state = self.state.lock().unwrap();
        state.failed = true;
        if let Some(parent) = state.parent.take() {
            if let Some(x) = state.prepared.take() {
                let _ = parent.change(Role::Passwords, x, Phase::Abort, None);
            }
            // Release Session even if an exec still holds a copy.
            // SAFETY: parent owns this connected socket.
            unsafe { libc::shutdown(parent.as_fd().as_raw_fd(), libc::SHUT_RDWR) };
        }
        self.changed.notify_all();
    }

    pub fn reader(&self, binary: bool, capture: Capture) -> io::Result<OwnedFd> {
        let state = self.state.lock().unwrap();
        if state.connection == 0 || state.failed || (!binary && state.prepared.is_none()) {
            return Err(invalid());
        }
        if binary && state.prepared.is_none() {
            state.parent()?.request_upgrade(state.connection)?;
        }
        let number = state.connection;
        let (state, _) = self.changed.wait_timeout_while(state, HANDOFF_LIMIT, |s| !s.failed && s.connection == number && !s.replacing).unwrap();
        let x = state.prepared.filter(|x| !state.failed && state.replacing && x.old == number).ok_or_else(invalid)?;
        drop(state);
        let mut held = capture.worker.recv_timeout(HANDOFF_LIMIT).map_err(|_| invalid())?;
        if held.generation != capture.generation {
            return Err(invalid());
        }
        held.open &= capture.open && !capture.manual;
        if capture.manual {
            held.cached = None;
        }
        let record = Resume { held, manual: capture.manual, last_use: capture.last_use }.record(x)?;
        let (writer, reader) = Link::local_pair()?;
        writer.save_local(VERSION, Some(record.as_fd()))?;
        writer.change(Role::Passwords, x, Phase::Replace, None)?;
        let state = self.state.lock().unwrap();
        if state.failed || !state.replacing || state.prepared != Some(x) {
            return Err(invalid());
        }
        writer.save_control(Role::Passwords, state.parent()?)?;
        reader.as_fd().try_clone_to_owned()
    }
}

pub fn install(bridge: Arc<Bridge>) -> Arc<Mutex<Option<Capture>>> {
    let slot = Arc::new(Mutex::new(None::<Capture>));
    let saved = slot.clone();
    let fail = bridge.clone();
    olo_kit::on_upgrade_reader(
        move |reason, path: &Path| {
            let capture = saved.lock().unwrap().take()?;
            let generation = capture.generation;
            let reader = if olo_xdg::supports_reader(path, VERSION) { bridge.reader(reason == olo_kit::UpgradeReason::Binary, capture).ok() } else { None };
            let reader = reader.filter(|_| crate::app().store.generation == generation);
            if reader.is_none() {
                bridge.exec_failed();
            }
            reader
        },
        move || fail.exec_failed(),
    );
    slot
}

impl crate::Passwords {
    pub(crate) fn capture(&mut self) -> Capture {
        let manual = self.receiver.manual();
        let forget = manual || !self.lock.cached || self.opening.is_some();
        let open = self.conn == crate::Conn::Ready && !self.lock.locked && !forget;
        self.close_store(forget);
        Capture { worker: self.store.carry(), generation: self.store.generation, open, manual, last_use: self.last_use }
    }
}
