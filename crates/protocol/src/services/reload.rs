//! A diagnostic for a lost Wayland connection. Only olo-session knows
//! when it asked app_server to stop. It locks the first byte of its PID
//! file during that stop. The kernel reports the owner of a POSIX record
//! lock and releases it if the session dies. No message or file survives
//! to explain away the next crash.

use std::{
    fs::{File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

fn pid_file(runtime: &Path, display: &str, pid: i32, write: bool) -> Option<File> {
    let number = display.strip_prefix("wayland-")?;
    if !runtime.is_absolute() || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) || pid <= 1 {
        return None;
    }
    let path = runtime.join(format!("olo-session-{display}.pid"));
    let before = path.symlink_metadata().ok()?;
    if !before.is_file() || before.nlink() != 1 {
        return None;
    }
    // Even if the name changed under us, never wait for a FIFO or
    // follow a link. A missing or replaced file leaves the warning on.
    let file = OpenOptions::new().read(true).write(write).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY).open(path).ok()?;
    let now = file.metadata().ok()?;
    if !now.is_file() || now.nlink() != 1 || now.dev() != before.dev() || now.ino() != before.ino() {
        return None;
    }
    let mut bytes = [0; 16];
    let n = file.read_at(&mut bytes, 0).ok()?;
    (&bytes[..n] == pid.to_string().as_bytes()).then_some(file)
}

fn record() -> libc::flock {
    // SAFETY: zero initializes all fields, including SEEK_SET and offset 0.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_len = 1;
    lock
}

/// Hold this file only while stopping the old server for a reload.
/// Dropping it releases the lock. Never delay a reload to get the lock.
pub fn mark(runtime: &Path, display: &str) -> Option<File> {
    let file = pid_file(runtime, display, std::process::id() as i32, true)?;
    // SAFETY: F_SETLK reads the initialized record on this open file.
    (unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &record()) } == 0).then_some(file)
}

/// Does this program's session have a reload in progress? For logging
/// only. A crash and a reload both need the same recovery.
pub fn in_progress() -> bool {
    let (Some(runtime), Ok(display), Some(socket), Ok(owner)) =
        (std::env::var_os("XDG_RUNTIME_DIR"), std::env::var("WAYLAND_DISPLAY"), std::env::var_os("OLO_SOCKET"), std::env::var("OLO_SESSION_PID"))
    else {
        return false;
    };
    let Ok(pid) = owner.parse::<i32>() else { return false };
    if pid.to_string() != owner {
        return false;
    }
    let runtime = PathBuf::from(runtime);
    if Path::new(&socket) != runtime.join(format!("olo-{display}.sock")) {
        return false;
    }
    let Some(file) = pid_file(&runtime, &display, pid, false) else { return false };
    let mut lock = record();
    // SAFETY: F_GETLK fills this record with the conflicting lock, if any.
    let found = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) };
    found == 0 && i32::from(lock.l_type) == libc::F_WRLCK && lock.l_pid == pid && lock.l_start == 0 && lock.l_len == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, process::Command};

    #[test]
    fn a_reload_belongs_to_one_live_session_and_ends_with_its_lock() {
        const ANSWER: &str = "OLO_TEST_RELOADING";
        if let Ok(expected) = std::env::var(ANSWER) {
            assert_eq!(in_progress(), expected == "yes");
            println!("checked reload");
            return;
        }
        let dir = crate::test_dir::new("reload");
        let runtime = dir.path();
        let pid = std::process::id();
        let file = runtime.join("olo-session-wayland-1.pid");
        fs::write(&file, pid.to_string()).unwrap();
        symlink(&file, runtime.join("olo-session-wayland-2.pid")).unwrap();
        let fifo = std::ffi::CString::new(runtime.join("olo-session-wayland-3.pid").as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a terminated path in this test's private directory.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

        // A process cannot see its own POSIX lock through F_GETLK.
        let check = |display: &str, owner: &str, expected: &str| {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
                .env_clear()
                .env(ANSWER, expected)
                .env("HOME", runtime)
                .env("TMPDIR", runtime)
                .env("XDG_RUNTIME_DIR", runtime)
                .env("WAYLAND_DISPLAY", display)
                .env("OLO_SESSION_PID", owner)
                .env("OLO_SOCKET", runtime.join(format!("olo-{display}.sock")))
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            const HANG_GUARD_MS: i32 = 75_000;
            let mut fd = libc::pollfd { fd: child.stdout.as_ref().unwrap().as_raw_fd(), events: 0, revents: 0 };
            // SAFETY: the child's output pipe stays open until poll returns.
            if unsafe { libc::poll(&mut fd, 1, HANG_GUARD_MS) } != 1 {
                let _ = child.kill();
                let _ = child.wait();
                panic!("waiting for the reload check on {display}");
            }
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("checked reload"), "{display}, session {owner}");
        };
        let owner = pid.to_string();
        check("wayland-1", &owner, "no");
        let hold = mark(runtime, "wayland-1").unwrap();
        check("wayland-1", &owner, "yes");
        for bad in ["", "0", "1", "unknown", &format!("+{pid}"), &(pid + 1).to_string()] {
            check("wayland-1", bad, "no");
        }
        for display in ["wayland-2", "wayland-3", "wayland-4", "wayland-", "wayland-../other", "/wayland-1"] {
            check(display, &owner, "no");
        }
        // A lock covering the whole file is not a reload.
        let mut whole = record();
        whole.l_len = 0;
        // SAFETY: F_SETLK reads the initialized record on this open file.
        assert_eq!(unsafe { libc::fcntl(hold.as_raw_fd(), libc::F_SETLK, &whole) }, 0);
        check("wayland-1", &owner, "no");
        drop(hold);
        check("wayland-1", &owner, "no");
    }
}
