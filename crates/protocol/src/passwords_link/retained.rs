//! Session can replace a missing control for its original Passwords child.
//! A legacy offer lasts for one upgrade. A repair is tied to the lifetime
//! of the supervised child. Neither carries a vault key or approval.
use super::*;
use std::{
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(15);

fn path(parent: Pid, child: Pid) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or_else(invalid)?);
    let m = fs::symlink_metadata(&dir)?;
    if !dir.is_absolute() || !m.is_dir() || m.uid() != getuid().as_raw() || m.mode() & 0o077 != 0 {
        return Err(invalid());
    }
    Ok(dir.join(format!("op-{}-{}", parent.as_raw_nonzero(), child.as_raw_nonzero())))
}

fn socket() -> io::Result<OwnedFd> {
    let fd = net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC | SocketFlags::NONBLOCK, None)?;
    net::sockopt::set_socket_passcred(&fd, true)?;
    Ok(fd)
}

fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let m = fs::metadata(path)?;
    Ok((m.dev(), m.ino()))
}

fn live_child(pid: i32) -> bool {
    // SAFETY: waitid writes to our siginfo. WNOWAIT leaves reaping to
    // the session. Only a live child returns success with no exit event.
    unsafe {
        let mut info = std::mem::zeroed::<libc::siginfo_t>();
        libc::waitid(libc::P_PID, pid as _, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) == 0 && info.si_pid() == 0
    }
}

fn check(fd: &OwnedFd, pid: Pid, name: &str, expected: (u64, u64)) -> io::Result<()> {
    let peer = net::sockopt::socket_peercred(fd)?;
    let n = pid.as_raw_nonzero().get();
    if peer.uid != getuid() || peer.pid != pid || !sibling(n, &[name]) || identity(Path::new(&format!("/proc/{n}/exe")))? != expected {
        return Err(invalid());
    }
    Ok(())
}

pub struct Offer {
    socket: OwnedFd,
    path: PathBuf,
    bound: (u64, u64),
    child: Pid,
    installed: fs::File,
    until: Option<Instant>,
}

impl AsFd for Offer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| (m.dev(), m.ino()) == self.bound) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Offer {
    pub fn new(child: i32) -> io::Result<Self> {
        Self::bind(child, false)
    }

    pub fn repair(child: i32) -> io::Result<Self> {
        Self::bind(child, true)
    }

    fn bind(child: i32, repair: bool) -> io::Result<Self> {
        if child <= 1 || !live_child(child) || !sibling(child, &["olo-passwords"]) {
            return Err(invalid());
        }
        let child = Pid::from_raw(child).ok_or_else(invalid)?;
        let path = path(rustix::process::getpid(), child)?;
        let path = if repair { path.with_extension("new") } else { path };
        let installed = fs::File::open(env::current_exe()?.with_file_name("olo-passwords"))?;
        let socket = socket()?;
        net::bind(&socket, &net::SocketAddrUnix::new(&path)?)?;
        let bound = identity(&path)?;
        let until = (!repair).then(|| Instant::now() + LIMIT);
        let mut offer = Self { socket, path, bound, child, installed, until };
        net::listen(&offer, 1)?;
        if repair {
            // The child watches for this name. Publish only once listen
            // has succeeded and never replace a file we did not bind.
            let published = offer.path.with_extension("join");
            fs::hard_link(&offer.path, &published)?;
            fs::remove_file(&offer.path)?;
            offer.path = published;
        }
        Ok(offer)
    }

    pub fn legacy_child(&self) -> Option<i32> {
        self.until.map(|_| self.child.as_raw_nonzero().get())
    }

    /// Only WouldBlock leaves the offer open. Even a refused connection
    /// spends it. The supervisor never waits for a packet from the child.
    pub fn accept(self, now: Instant) -> Result<Link, Option<Self>> {
        if self.until.is_some_and(|until| now >= until) {
            return Err(None);
        }
        let fd = loop {
            match net::accept_with(&self, SocketFlags::CLOEXEC | SocketFlags::NONBLOCK) {
                Ok(fd) => break fd,
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::AGAIN) => return Err(Some(self)),
                Err(_) => return Err(None),
            }
        };
        let child = self.child;
        let valid = self.installed.metadata().is_ok_and(|m| {
            let expected = (m.dev(), m.ino());
            live_child(child.as_raw_nonzero().get())
                && env::current_exe().and_then(|p| identity(&p.with_file_name("olo-passwords"))).ok() == Some(expected)
                && check(&fd, child, "olo-passwords", expected).is_ok()
        });
        // Close the listener before a refused peer can see the hangup.
        drop(self);
        if !valid {
            return Err(None);
        }
        net::sockopt::set_socket_passcred(&fd, true).map_err(|_| None)?;
        Ok(Link::new(fd, child, 0))
    }
}

/// Only the kit's re-exec of the original child tries the offer. The
/// window state is never evidence of an unlock or an approval.
pub fn connect() -> io::Result<Link> {
    let pid = rustix::process::getpid();
    let parent = getppid().ok_or_else(invalid)?;
    let saved = olo_xdg::runtime_dir().join(format!("olo-restore-{}.json", pid.as_raw_nonzero()));
    if env::var_os(INHERITED).is_some() || env::var_os("OLO_UPGRADE_FD").is_some() || env::var_os("OLO_RESTORE").as_deref() != Some(saved.as_os_str()) {
        return Err(invalid());
    }
    let fd = socket()?;
    net::connect(&fd, &net::SocketAddrUnix::new(&path(parent, pid)?)?)?;
    from_session(fd)
}

/// A repair starts with both ends locked. Only the live parent can
/// introduce the next pair. No saved window state is needed here.
pub fn repair_path() -> io::Result<PathBuf> {
    let parent = getppid().ok_or_else(invalid)?;
    // An updated agent may arrive before the priority supervisor can
    // answer. The watch confers no authority. Check the connected peer
    // in from_session even if the socket already exists.
    let pid = parent.as_raw_nonzero().get();
    if pid <= 1 {
        return Err(invalid());
    }
    match fs::read_link(format!("/proc/{pid}/exe")) {
        Ok(path) if sibling_path(&path, &["olo-session"]) => (),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => (),
        _ => return Err(invalid()),
    }
    Ok(path(parent, rustix::process::getpid())?.with_extension("join"))
}

pub fn reconnect() -> io::Result<Link> {
    let fd = socket()?;
    net::connect(&fd, &net::SocketAddrUnix::new(&repair_path()?)?)?;
    from_session(fd)
}

/// Check the live parent even if another program bound the name first.
pub fn from_session(fd: OwnedFd) -> io::Result<Link> {
    let parent = getppid().ok_or_else(invalid)?;
    fcntl_setfd(&fd, FdFlags::CLOEXEC)?;
    let mut link = Link::new(fd, parent, 0);
    link.check_parent("olo-session", true)?;
    Ok(link)
}

/// Before starting the kit, wait only for the normal introduction.
/// Leave its descriptor in the queue for the private reader.
pub fn introduced(link: &Link) -> bool {
    let mut fd = libc::pollfd { fd: link.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let until = Instant::now() + LIMIT;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        // SAFETY: the caller holds the control for the duration of poll.
        let count = unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) };
        if count >= 0 {
            return count == 1 && fd.revents == libc::POLLIN;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    false
}
