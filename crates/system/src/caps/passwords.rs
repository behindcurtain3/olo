//! A verifier runs only for an ordinary child of a priority launcher.
//! It starts with a clean address space, empty environment and one
//! socket. The supervisor reaps it like its other short-lived children.
use super::{SYS_NICE, for_exec, held, rest};
use olo_protocol::passwords_link::Link;
use std::{
    io,
    os::{fd::FromRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio},
};

const MODE: &str = "--verify-passwords-parent";

pub fn offer(link: &Link) -> io::Result<Option<Child>> {
    if !held(SYS_NICE) {
        return Ok(None);
    }
    link.offer_parent(|socket, pid| {
        let mut cmd = Command::new("/proc/self/exe");
        // The crash reporter redirects /dev/null stderr to the journal.
        // Leave it a private pipe with no reader instead.
        cmd.env_clear().current_dir("/").arg(MODE).arg(pid.to_string()).stdin(socket).stdout(Stdio::null()).stderr(Stdio::piped());
        // SAFETY: only system calls in this child. Keep the exec error
        // pipe open until exec succeeds, like Command does.
        unsafe {
            cmd.pre_exec(|| {
                if libc::syscall(libc::SYS_close_range, 3_u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) != 0 {
                    return Err(io::Error::last_os_error());
                }
                for_exec(SYS_NICE)
            });
        }
        let mut witness = cmd.spawn()?;
        drop(witness.stderr.take());
        Ok(witness)
    })
    .map(Some)
}

/// Call immediately after the crash reporter, before any threads.
pub fn dispatch() {
    let mut args = std::env::args_os().skip(1);
    if !args.next().is_some_and(|a| a == MODE) {
        return;
    }
    let Some(child) = args.next().and_then(|a| a.to_str()?.parse::<i32>().ok()).filter(|n| *n > 1) else {
        std::process::exit(1);
    };
    if !held(SYS_NICE) || args.next().is_some() {
        std::process::exit(1);
    }
    // SAFETY: this mode exclusively owns stdin and exits here.
    let socket = unsafe { std::os::fd::OwnedFd::from_raw_fd(libc::STDIN_FILENO) };
    let verified = Link::verify_parent(socket, child, || rest(None));
    std::process::exit(i32::from(verified.is_err()));
}
