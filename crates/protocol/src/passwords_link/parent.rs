//! A child without GPU priority cannot read its launcher's /proc/PID/exe.
//! The launcher starts a clean copy of its own image. It checks the live
//! parent before giving up priority, then answers on a one-use socket.
//! Neither the verifier nor its socket ever sees an approval or a key.
use super::*;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    time::{Duration, Instant},
};

const WITNESS: u8 = 23;
const READY: u8 = 24;
const CHALLENGE: u8 = 25;
const ANSWER: u8 = 26;
const LIMIT: Duration = Duration::from_secs(15);

fn from_parent(fd: &OwnedFd, parent: Pid) -> io::Result<()> {
    let peer = net::sockopt::socket_peercred(fd)?;
    if peer.pid != parent || peer.uid != getuid() || getppid() != Some(parent) || parent.as_raw_nonzero().get() <= 1 {
        return Err(invalid());
    }
    Ok(())
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> io::Result<bool> {
    let a = fs::metadata(a)?;
    let b = fs::metadata(b)?;
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

fn wait(link: &Link, until: Instant) -> io::Result<()> {
    let mut fd = libc::pollfd { fd: link.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        // SAFETY: link owns this descriptor throughout the wait.
        let n = unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) };
        if n > 0 {
            return Ok(());
        }
        if n == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

impl Link {
    /// Queue the private verifier before the first introduction to a new
    /// image. Only its parent can name the process and pass the socket.
    pub fn offer_parent(&self, start: impl FnOnce(OwnedFd, i32) -> io::Result<Child>) -> io::Result<Child> {
        if self.connection != 0 {
            return Err(invalid());
        }
        let (agent, verifier) = pair()?;
        let mut child = start(verifier, self.peer.as_raw_nonzero().get())?;
        if let Err(e) = self.write(WITNESS, child.id().into(), &[], Some(agent.as_fd())) {
            drop(agent);
            // The compositor must never wait for a failed locker launch.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Err(e);
        }
        Ok(child)
    }

    /// Called only in the fresh verifier. Check the running parent while
    /// we still have the same permissions. No packet precedes the drop.
    pub fn verify_parent(fd: OwnedFd, child: i32, drop_priority: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let parent = getppid().ok_or_else(invalid)?;
        from_parent(&fd, parent)?;
        let exe = std::path::PathBuf::from(format!("/proc/{}/exe", parent.as_raw_nonzero()));
        if fs::read_link(&exe)? != std::env::current_exe()? || !same_file(&exe, std::path::Path::new("/proc/self/exe"))? {
            return Err(invalid());
        }
        drop_priority()?;
        let link = Link::new(fd, Pid::from_raw(child).ok_or_else(invalid)?, 0);
        let until = Instant::now() + LIMIT;
        let id = parent.as_raw_nonzero().get() as u64;
        link.write(READY, id, &[], None)?;
        wait(&link, until)?;
        let mut buf = [0; HEADER + 16];
        let (kind, target, challenge, passed) = link.read(&mut buf)?;
        if kind != CHALLENGE || target != id || challenge.len() != 16 || passed.is_some() || getppid() != Some(parent) {
            return Err(invalid());
        }
        link.write(ANSWER, id, challenge, None)?;
        // Stay inspectable until the other end has checked our image.
        wait(&link, until)
    }

    /// Check the launcher again at exec. A private repair also requires
    /// the installed inode. Ordinary IPC keeps its own executable checks.
    pub fn check_parent(&mut self, launcher: &str, installed: bool) -> io::Result<()> {
        let parent = self.peer;
        from_parent(&self.fd, parent)?;
        let pid = parent.as_raw_nonzero().get();
        let exe = std::path::PathBuf::from(format!("/proc/{pid}/exe"));
        match fs::read_link(&exe) {
            Ok(path) => {
                if sibling_path(&path, &[launcher]) && (!installed || same_file(&exe, &std::env::current_exe()?.with_file_name(launcher))?) {
                    return Ok(());
                }
                Err(invalid())
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => self.check_witness(launcher, installed),
            Err(e) => Err(e),
        }
    }

    // After a failed exec the old agent still owns this control. Retire
    // only the offer meant for its replacement, before reading Abort.
    pub fn cancel_parent_offer(&self) -> io::Result<()> {
        if self.witnessed {
            self.take_witness(Instant::now() + LIMIT)?;
        }
        Ok(())
    }

    fn take_witness(&self, until: Instant) -> io::Result<Link> {
        wait(self, until)?;
        let (kind, id, [], Some(fd)) = self.read(&mut [0; HEADER])? else { return Err(invalid()) };
        let pid = i32::try_from(id).map_err(|_| invalid())?;
        if kind != WITNESS || pid <= 1 || pid == self.peer.as_raw_nonzero().get() {
            return Err(invalid());
        }
        from_parent(&fd, self.peer)?;
        Ok(Link::new(fd, Pid::from_raw(pid).ok_or_else(invalid)?, 0))
    }

    fn check_witness(&mut self, launcher: &str, installed: bool) -> io::Result<()> {
        let until = Instant::now() + LIMIT;
        let link = self.take_witness(until)?;
        let pid = link.peer.as_raw_nonzero().get();
        let parent = self.peer.as_raw_nonzero().get() as u64;
        let exe = std::path::PathBuf::from(format!("/proc/{pid}/exe"));
        let check = || -> io::Result<()> {
            if !sibling(pid, &[launcher]) || installed && !same_file(&exe, &std::env::current_exe()?.with_file_name(launcher))? {
                return Err(invalid());
            }
            from_parent(&self.fd, self.peer)
        };
        wait(&link, until)?;
        let (READY, who, [], None) = link.read(&mut [0; HEADER])? else { return Err(invalid()) };
        if who != parent {
            return Err(invalid());
        }
        check()?;
        let mut challenge = [0; 16];
        // SAFETY: getrandom writes at most the size of the challenge.
        if unsafe { libc::getrandom(challenge.as_mut_ptr().cast(), challenge.len(), 0) } != challenge.len() as isize {
            return Err(invalid());
        }
        link.write(CHALLENGE, parent, &challenge, None)?;
        wait(&link, until)?;
        let mut buf = [0; HEADER + 16];
        let (ANSWER, who, answer, None) = link.read(&mut buf)? else { return Err(invalid()) };
        if who != parent || answer != challenge {
            return Err(invalid());
        }
        check()?;
        self.witnessed = true;
        Ok(())
    }
}
