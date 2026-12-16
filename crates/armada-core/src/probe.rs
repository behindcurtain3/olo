//! Bounded output from a short-lived program, even when a child keeps stdout open.
use std::io::Read as _;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Capture at most `said.len()` bytes. Only an exit before the deadline counts.
pub(crate) fn run(command: &mut Command, said: &mut [u8], timeout: Duration, clock: &dyn Fn() -> Instant) -> std::io::Result<Option<(ExitStatus, usize)>> {
    run_until(command, said, timeout, clock, -1)
}

pub(crate) fn cancellable(command: &mut Command, said: &mut [u8], timeout: Duration, stop: &crate::pool::managed::Cancel) -> Option<(ExitStatus, usize)> {
    stop.wait(None).ok()?;
    run_until(command, said, timeout, &Instant::now, stop.event().as_raw_fd()).ok()?
}

fn run_until(command: &mut Command, said: &mut [u8], timeout: Duration, clock: &dyn Fn() -> Instant, stop: i32) -> std::io::Result<Option<(ExitStatus, usize)>> {
    // An interactive shell must not take job control on the terminal running oa.
    // setsid gives the probe its own process group and no controlling terminal.
    // SAFETY: only setsid and errno access between fork and exec.
    unsafe {
        command.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let group = child.id() as libc::pid_t;
    // (Its leader's end, known without reaping it: until it is reaped, its id, the group's,
    // can be no other process's.)
    // SAFETY: pidfd_open takes a number and no flags, and gives a descriptor of ours or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, group, 0) };
    // SAFETY: the descriptor pidfd_open just gave, ours alone.
    let pidfd = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd as i32) });
    let mut got = 0;
    let ended = match (&pidfd, child.stdout.take()) {
        (Some(pidfd), Some(out)) => read_till_end(pidfd, out, said, &mut got, clock, timeout, stop),
        _ => false,
    };
    // (Its whole group ended, whatever it left (a program that hangs or forks is not kept),
    // its leader still unreaped: the signal reaches the probe's own and nothing else.)
    // SAFETY: a signal to the group this probe made, by its leader's id, which is still its.
    unsafe {
        libc::kill(-group, libc::SIGKILL);
    }
    let status = reap(child, pidfd.as_ref());
    Ok(status.filter(|_| ended).map(|status| (status, got)))
}

fn read_till_end(pidfd: &OwnedFd, mut out: std::process::ChildStdout, said: &mut [u8], got: &mut usize, clock: &dyn Fn() -> Instant, timeout: Duration, stop: i32) -> bool {
    let deadline = clock() + timeout;
    // SAFETY: the pipe's descriptor, ours, made not to block a read.
    unsafe {
        let flags = libc::fcntl(out.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(out.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return false;
        }
    }
    let mut open = true;
    let mut ended = false;
    loop {
        // (What it wrote by now; after its end, all its leader wrote.)
        while open && *got < said.len() {
            match out.read(&mut said[*got..]) {
                Ok(0) => open = false,
                Ok(n) => *got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => open = false,
            }
        }
        // A full capture cannot prove that the installer arrived whole. A writer
        // with more output would block on the pipe until the deadline.
        if stop >= 0 && *got == said.len() {
            return false;
        }
        if ended {
            return true;
        }
        let left = deadline.saturating_duration_since(clock());
        if left.is_zero() {
            return false;
        }
        let mut fds = [
            libc::pollfd { fd: pidfd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: stop, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: out.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        let watched = if open && *got < said.len() { 3 } else { 2 };
        // SAFETY: pollfds of ours, waited on for what is left of the deadline.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), watched, i32::try_from(left.as_millis()).unwrap_or(i32::MAX).max(1)) };
        if n < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
        if fds[1].revents != 0 {
            return false;
        }
        ended = fds[0].revents != 0;
    }
}

/// The probe's leader, killed, reaped: its status. Where it hasn't ended a second after its
/// kill (it can't be woken), it is left to a thread of its own to reap, and there is none.
fn reap(mut child: Child, pidfd: Option<&OwnedFd>) -> Option<std::process::ExitStatus> {
    if let Some(pidfd) = pidfd {
        let mut fd = libc::pollfd { fd: pidfd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd of ours, waited on for a second at most.
        if unsafe { libc::poll(&mut fd, 1, 1000) } <= 0 {
            let _ = std::thread::Builder::new().name("armada-probe".into()).spawn(move || {
                let _ = child.wait();
            });
            return None;
        }
    }
    child.wait().ok()
}
