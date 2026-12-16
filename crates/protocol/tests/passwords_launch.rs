//! Use the test executable for the session, both children and a program
//! each starts. Take the launch environment before any test threads run.
use std::{
    env,
    io::{Read, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
};

use olo_protocol::passwords_link::{
    Link, Message, Role,
    reload::{Control, Exchange, Phase},
};
use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};

const NAME: &str = "OLO_PASSWORDS_FD";

fn wait(link: &Link) {
    const HANG_GUARD_MS: i32 = 75_000;
    let mut fd = libc::pollfd { fd: link.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: the pollfd names the live socket.
    assert_eq!(unsafe { libc::poll(&mut fd, 1, HANG_GUARD_MS) }, 1, "hang guard waiting for a private packet");
}

fn replacement_server(server: u32) -> Exchange {
    Exchange { login: [7; 16], serial: 1, old: 2, new: 3, server: server as i32, replacing: Role::Server }
}

// The verifier can inspect its parent before the agent tries. Reproduce
// that difference without granting any capability to the test.
fn opaque_parent(exe: &std::path::Path, other: &std::path::Path, case: &str) {
    let mut cmd = Command::new(exe);
    cmd.env_clear().args(["agent", case]).stdin(Stdio::piped());
    let (mut agent, link) = Link::spawn(cmd).unwrap();
    let mut verifiers = Vec::new();
    // The first exec fails. A subsequent replacement gets its own offer.
    for _ in 0..if case == "valid" { 3 } else { 1 } {
        let mut verifier = link
            .offer_parent(|socket, child| {
                let program = if case == "other" { other } else { exe };
                let target = if case == "wrong-child" { std::process::id() as i32 } else { child };
                Command::new(program).env_clear().arg("verify").arg(target.to_string()).stdin(socket).stdout(Stdio::piped()).spawn()
            })
            .unwrap();
        let mut ready = [0];
        let checked = verifier.stdout.take().unwrap().read(&mut ready).unwrap();
        assert_eq!(checked, usize::from(case != "other"));
        verifiers.push(verifier);
    }
    // SAFETY: only this single-threaded test's own visibility changes.
    let original = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
    assert!(matches!(original, 0 | 1));
    assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0);
    agent.stdin.take().unwrap().write_all(b"X").unwrap();
    let status = agent.wait().unwrap();
    assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, original, 0, 0, 0) }, 0);
    for (i, mut verifier) in verifiers.into_iter().enumerate() {
        assert_eq!(verifier.wait().unwrap().success(), case == "valid" && i != 1);
    }
    assert!(status.success(), "{case}");
    if case == "valid" {
        assert!(matches!(link.control(Role::Passwords), Ok(Control::Lost(8))));
    }
}

fn main() {
    let exe = env::current_exe().unwrap();
    match env::args().nth(1).as_deref() {
        Some("verify") => {
            // SAFETY: the parent gave this verifier the one proof socket as stdin.
            let fd = unsafe { OwnedFd::from_raw_fd(0) };
            let child = env::args().nth(2).unwrap().parse().unwrap();
            let result = Link::verify_parent(fd, child, || std::io::stdout().write_all(b"Y").and_then(|_| std::io::stdout().flush()));
            std::process::exit(i32::from(result.is_err()));
        }
        Some("agent") => {
            std::io::stdin().read_exact(&mut [0]).unwrap();
            let parent = rustix::process::getppid().unwrap().as_raw_nonzero();
            assert_eq!(std::fs::read_link(format!("/proc/{parent}/exe")).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
            // SAFETY: take the launch descriptor before starting threads.
            let link = unsafe { Link::inherited(exe.file_name().unwrap().to_str().unwrap()) };
            assert_eq!(link.is_some(), env::args().nth(2).unwrap() == "valid");
            if let Some(link) = link {
                link.cancel_parent_offer().unwrap();
                let (save, reader) = Link::local_pair().unwrap();
                save.save_control(Role::Passwords, &link).unwrap();
                fcntl_setfd(&reader, FdFlags::empty()).unwrap();
                panic!("exec failed: {}", Command::new(exe).arg("retake").arg(reader.as_fd().as_raw_fd().to_string()).exec());
            }
        }
        Some("retake") => {
            // SAFETY: the previous image left its one-use reader open.
            let reader = unsafe { Link::resume(env::args_os().nth(2).unwrap()) }.unwrap();
            let parent = rustix::process::getppid().unwrap().as_raw_nonzero().get();
            let mut link = reader.take_control(Role::Passwords, parent).unwrap();
            link.check_parent(exe.file_name().unwrap().to_str().unwrap(), false).unwrap();
            link.lost(8).unwrap();
        }
        Some(child @ ("server" | "passwords")) => {
            let launcher = exe.file_name().unwrap().to_str().unwrap();
            // SAFETY: the launcher below passed one socket to this main.
            let link = unsafe { Link::inherited(launcher) }.unwrap();
            let role = if child == "server" { Role::Server } else { Role::Passwords };
            wait(&link);
            let direct = link.accept(role).unwrap();
            let mut helper = Command::new(exe);
            helper.arg("helper");
            let mut private = env::var_os(NAME).is_none();
            for fd in [&link, &direct] {
                private &= fcntl_getfd(fd).unwrap().contains(FdFlags::CLOEXEC);
                helper.arg(std::fs::read_link(format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd())).unwrap());
            }
            let status = helper.status().unwrap();
            assert!(private && status.success(), "{child} passed its connection on");
            if role == Role::Passwords {
                direct.send(Message::Ready).unwrap();
                let mut next = Command::new(env::current_exe().unwrap());
                next.arg("resume");
                let (save, reader) = Link::local_pair().unwrap();
                save.save_control(role, &link).unwrap();
                drop(save);
                next.arg(reader.as_fd().as_raw_fd().to_string());
                fcntl_setfd(&reader, FdFlags::empty()).unwrap();
                panic!("exec failed: {}", next.exec());
            } else {
                wait(&direct);
                assert!(matches!(direct.receive(), Ok(Message::Ready)));
                wait(&link);
                let replacement = link.accept(role).unwrap();
                wait(&replacement);
                assert!(matches!(replacement.receive(), Ok(Message::Ready)));
                let change = replacement_server(std::process::id());
                let fd = change.record(role, b"sample", None).unwrap();
                link.change(role, change, Phase::Prepared, Some(fd.as_fd())).unwrap();
            }
        }
        Some("resume") => {
            let number = env::args_os().nth(2).unwrap();
            // SAFETY: the previous image left its one-use reader open.
            let reader = unsafe { Link::resume(number) }.unwrap();
            assert!(fcntl_getfd(&reader).unwrap().contains(FdFlags::CLOEXEC));
            let parent = rustix::process::getppid().unwrap().as_raw_nonzero().get();
            let link = reader.take_control(Role::Passwords, parent).unwrap();
            assert!(fcntl_getfd(&link).unwrap().contains(FdFlags::CLOEXEC));
            wait(&link);
            let replacement = link.accept(Role::Passwords).expect("lost the control sequence across exec");
            assert_eq!(replacement.connection(), 2);
            replacement.send(Message::Ready).unwrap();
        }
        Some("helper") => {
            let sockets: Vec<_> = env::args_os().skip(2).map(std::path::PathBuf::from).collect();
            let kept = std::fs::read_dir("/proc/self/fd").unwrap().flatten().any(|f| std::fs::read_link(f.path()).is_ok_and(|path| sockets.contains(&path)));
            assert_eq!((kept, env::var_os(NAME).is_some()), (false, false));
        }
        _ if env::args().any(|a| a == "--ignored") => (),
        _ => {
            let dir = tempfile::tempdir().unwrap();
            let other = dir.path().join("another-launcher");
            std::fs::copy(&exe, &other).unwrap();
            for case in ["valid", "wrong-child", "other"] {
                opaque_parent(&exe, &other, case);
            }
            let launch = |role: &str| {
                let mut cmd = Command::new(&exe);
                cmd.env_clear()
                    .arg(role)
                    .env("HOME", dir.path())
                    .env("TMPDIR", dir.path())
                    .env("XDG_RUNTIME_DIR", dir.path())
                    .env("WAYLAND_DISPLAY", "sample")
                    .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/bus", dir.path().display()))
                    .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/none", dir.path().display()));
                Link::spawn(cmd).unwrap()
            };
            let (mut server, a) = launch("server");
            let (mut passwords, b) = launch("passwords");
            Link::introduce(&a, &b, 1).unwrap();
            Link::introduce(&a, &b, 2).unwrap();
            let results = [server.wait().unwrap(), passwords.wait().unwrap()];
            assert!(results.iter().all(|s| s.success()));
            // The server has exited by the time its successor reads the packet.
            let Control::Change(change, Phase::Prepared, Some(fd)) = a.control(Role::Server).unwrap() else { panic!("missing server record") };
            assert!(change == replacement_server(server.id()));
            let (bytes, draft) = change.open(Role::Server, fd).unwrap();
            assert!(draft.is_none() && *bytes == b"sample");
        }
    }
}
