//! One process per app, as on BeOS: launching an app that is already
//! running hands its arguments to the running copy, which opens the new
//! window(s) itself.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
};

use crate::Proxy;

/// A launch forwarded from another process.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Launch {
    pub args: Vec<String>,
    /// The launching process's working directory.
    pub cwd: Option<PathBuf>,
    /// Told when the app's UI thread has taken it (olo-kit does, as it
    /// hands it to the app): the launching process waits for that, and
    /// starts a copy of its own if it doesn't come.
    #[serde(skip)]
    pub taken: Option<std::sync::mpsc::Sender<()>>,
    /// What the first [`Launch::take`] found, kept for any after it.
    #[serde(skip)]
    took: std::sync::OnceLock<bool>,
}

impl Launch {
    /// A launch of this process's own making (its arguments as it was
    /// started; one a program hands itself): nobody waits to hear it
    /// was taken.
    pub fn new(args: Vec<String>, cwd: Option<PathBuf>) -> Launch {
        Launch { args, cwd, taken: None, took: Default::default() }
    }

    /// The app has it ([`Launch::taken`]): false if the launching process
    /// gave up waiting (it starts a copy of its own, so this one is not to
    /// open it too).
    ///
    /// Asked again, it answers as it did the first time. The kit takes
    /// every launch before an app's handler has it (`olo_kit::run`); an
    /// app that asked once more (Rex did) was told "no" whenever the
    /// listening thread had, between the two, heard the first, answered
    /// the launching process and let go of its end: so the launcher
    /// left, satisfied, and the app dropped what it was asked. A launch
    /// in thirty went nowhere on a busy machine (2026-11-22).
    pub fn take(&self) -> bool {
        *self.took.get_or_init(|| self.taken.as_ref().is_none_or(|tx| tx.send(()).is_ok()))
    }
}

/// What a copy says first as a launch connects: it answers whether it
/// took the launch ("ok", "no"). A copy from before said nothing.
const HELLO: &str = "olo-instance 2";

/// How long a launch waits for the running copy to take it.
pub(crate) const TAKEN_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

pub(crate) fn socket_path(app_id: &str) -> PathBuf {
    socket_on(app_id, &olo_xdg::display_name())
}

fn socket_on(app_id: &str, display: &str) -> PathBuf {
    let rt = olo_xdg::runtime_dir();
    let display = if display.is_empty() { "wayland-0" } else { display };
    rt.join(format!("{app_id}-{display}.sock"))
}

/// Whether a program's first argument asks what it is or does, not for
/// it to run: `--help`, `-h`, `--version`, `-V`.
pub fn asks(first: Option<&str>) -> bool {
    matches!(first, Some("--help" | "-h" | "--version" | "-V"))
}

/// A window program asked `--help` (or its version) says it has none and
/// ends, with no window: here before a launch is handed to the copy that
/// runs ([`forward`]), and in the kit before a program of its own starts
/// (`olo_kit::run`). A program with help of its own answers before
/// either. (Asked from a shell in the person's session, a question
/// opened a window on their screen: `olo-logs --help`, then
/// `olo-terminal --help` from an agent's shell, 2026-11-17.)
pub fn no_window_for_a_question(app_id: &str, first: Option<&str>) {
    if asks(first) {
        eprintln!("{app_id}: a window program with no {} of its own (nothing was opened); see docs/HACKING.md", first.unwrap_or_default());
        std::process::exit(2);
    }
}

/// If `app_id` is already running, hand it `args` and return true. Not
/// when this process was moved here from another display (`moving`), or
/// carries state (`restore`: re-executing): not a launch, and handed to
/// the copy here its state would be lost.
///
/// Nor when started as a copy of its own (`olo_xdg::NEW_INSTANCE`,
/// Deskbar's ⌘-click): it runs beside the one running, which keeps its
/// launch socket (this one doesn't take launches). The variable is
/// cleared, so what it starts isn't a copy too: call this first thing,
/// before any thread starts.
pub fn forward(app_id: &str, args: &[String]) -> bool {
    no_window_for_a_question(app_id, args.first().map(String::as_str));
    if std::env::var_os(olo_xdg::NEW_INSTANCE).is_some_and(|v| v == "1") {
        // SAFETY: called first thing in main, before threads start.
        unsafe { std::env::remove_var(olo_xdg::NEW_INSTANCE) };
        return false;
    }
    if crate::moving::claim() || std::env::var_os(crate::restore::ENV).is_some() {
        return false;
    }
    send(socket_path(app_id), args)
}

/// [`forward`] to the copy running on `display` (its name, `wayland-1`),
/// from a program that may have no display of its own (one a coding
/// agent's daemon started).
pub fn forward_on(app_id: &str, display: &str, args: &[String]) -> bool {
    send(socket_on(app_id, display), args)
}

/// Ask a service that Session started to open its window. Send one
/// empty launch on the socket whose peer we checked, without a working
/// directory or arguments. An error means nothing was sent. Once we try
/// the write, report whether the service took it by the deadline.
pub fn open_service(app_id: &str, pid: i32, until: std::time::Instant) -> std::io::Result<bool> {
    open_at(&socket_path(app_id), pid, until)
}

fn open_at(path: &std::path::Path, pid: i32, until: std::time::Instant) -> std::io::Result<bool> {
    if std::time::Instant::now() >= until {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    let socket = olo_protocol::services::connect_to_service(path, pid)?;
    Ok(send_open(socket, until).is_ok())
}

fn send_open(mut socket: UnixStream, until: std::time::Instant) -> std::io::Result<()> {
    use std::io::{ErrorKind, Read};
    let left = || until.checked_duration_since(std::time::Instant::now()).filter(|d| !d.is_zero()).ok_or(ErrorKind::TimedOut);
    let mut request = serde_json::to_vec(&Launch::new(Vec::new(), None))?;
    request.push(b'\n');
    left()?;
    socket.write_all(&request)?;
    socket.set_nonblocking(false)?;
    let expected = format!("{HELLO}\nok\n");
    let mut reply = [0; HELLO.len() + 4];
    let mut read = 0;
    while read < reply.len() {
        socket.set_read_timeout(Some(left()?))?;
        let n = socket.read(&mut reply[read..])?;
        if n == 0 || !expected.as_bytes()[read..].starts_with(&reply[read..read + n]) {
            return Err(ErrorKind::InvalidData.into());
        }
        read += n;
    }
    Ok(())
}

/// Hands the launch over, true once the running copy took it. A copy
/// that was quitting (its last window closed, its loop ending) still
/// accepted connections and dropped what came: nothing opened. Now it
/// greets, then answers whether its UI thread took the launch; no
/// answer, and this process starts a copy of its own. A copy from before
/// that (no greeting: mid-upgrade) is trusted as it was.
fn send(path: PathBuf, args: &[String]) -> bool {
    let Ok(s) = UnixStream::connect(path) else { return false };
    send_on(s, args)
}

pub(crate) fn send_on(mut s: UnixStream, args: &[String]) -> bool {
    let launch = Launch::new(args.to_vec(), std::env::current_dir().ok());
    let line = serde_json::to_string(&launch).unwrap_or_default();
    if !(s.write_all(line.as_bytes()).is_ok() && s.write_all(b"\n").is_ok()) {
        return false;
    }
    let _ = s.set_read_timeout(Some(TAKEN_WITHIN));
    let mut reader = BufReader::new(s);
    let mut hello = String::new();
    // No greeting: a copy quitting (its socket still accepting as it
    // goes), so this process opens its own. (Copies from before the
    // greeting read the launch and closed: they're long gone, and taking
    // the close for "taken" left launches with no window at all.)
    if reader.read_line(&mut hello).is_err() || hello.trim() != HELLO {
        return false;
    }
    let mut answer = String::new();
    reader.read_line(&mut answer).is_ok() && answer.trim() == "ok"
}

/// Whether `app_id` is running in this session (its copy is listening).
pub fn running(app_id: &str) -> bool {
    UnixStream::connect(socket_path(app_id)).is_ok()
}

/// The process of `app_id`'s copy running in this session (the one
/// listening for launches), if there is one.
pub fn running_pid(app_id: &str) -> Option<i32> {
    use std::os::fd::AsRawFd as _;
    let s = UnixStream::connect(socket_path(app_id)).ok()?;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: getsockopt into a ucred of the size given, on our socket.
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &raw mut len) };
    (r == 0 && cred.pid > 0).then_some(cred.pid)
}

/// Return once process `pid` has ended (at once if it has): asleep on a
/// pidfd till then, nothing polled.
pub fn wait_for_exit(pid: i32) {
    // SAFETY: pidfd_open makes a new descriptor, ours to close.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if fd < 0 {
        return;
    }
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: poll on the one pollfd above; closing our own descriptor.
    unsafe {
        while libc::poll(&raw mut p, 1, -1) < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {}
        libc::close(fd);
    }
}

/// Accept forwarded launches; each arrives in `App::message` as a
/// [`Launch`].
pub fn listen(app_id: &str, proxy: Proxy) {
    listen_at(socket_path(app_id), proxy);
}

/// Keep the inode of each listening socket so closing this copy
/// leaves another copy's sockets alone.
static LISTENING: std::sync::Mutex<Vec<(PathBuf, u64)>> = std::sync::Mutex::new(Vec::new());

/// Stop taking launches: the app is quitting. Its socket goes at once, so
/// a launch from now on starts a copy of its own straight away rather
/// than waiting for this one to answer (Preferences took seconds to open
/// just after its last window closed).
pub fn close() {
    use std::os::unix::fs::MetadataExt as _;
    for (path, ino) in LISTENING.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        // A newer copy may already have bound its own socket.
        if std::fs::metadata(&path).is_ok_and(|m| m.ino() == ino) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn listen_at(path: PathBuf, proxy: Proxy) {
    if let Some(listener) = Listener::bind(path) {
        listener.listen(proxy);
    }
}

/// A service can wait for a launch before the kit starts. Keep the
/// same socket when handing subsequent launches to the looper.
pub struct Listener(UnixListener);

impl Listener {
    pub fn new(app_id: &str) -> Option<Self> {
        Self::bind(socket_path(app_id))
    }

    fn bind(path: PathBuf) -> Option<Self> {
        use std::os::unix::fs::MetadataExt as _;
        if UnixStream::connect(&path).is_ok() {
            return None;
        }
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        if let Ok(m) = std::fs::metadata(&path) {
            LISTENING.lock().unwrap_or_else(|e| e.into_inner()).push((path, m.ino()));
        }
        Some(Self(listener))
    }

    /// Wait on the calling thread, before the kit sets up the environment.
    pub fn wait(&self) -> std::io::Result<Launch> {
        loop {
            let (socket, _) = self.0.accept()?;
            let mut taken = None;
            Self::receive(socket, |launch| {
                if launch.take() {
                    taken = Some(launch);
                }
            });
            if let Some(launch) = taken {
                return Ok(launch);
            }
        }
    }

    pub fn listen(self, proxy: Proxy) {
        self.listen_with(move |launch| proxy.send(launch));
    }

    pub(crate) fn listen_with(self, deliver: impl Fn(Launch) + Send + 'static) {
        std::thread::spawn(move || {
            for socket in self.0.incoming().flatten() {
                Self::receive(socket, &deliver);
            }
        });
    }

    fn receive(mut s: UnixStream, deliver: impl FnOnce(Launch)) {
        let _ = s.write_all(format!("{HELLO}\n").as_bytes());
        let mut line = String::new();
        let Ok(reader) = s.try_clone() else { return };
        if BufReader::new(reader).read_line(&mut line).is_ok()
            && let Ok(mut launch) = serde_json::from_str::<Launch>(&line)
        {
            let (tx, rx) = std::sync::mpsc::channel();
            launch.taken = Some(tx);
            deliver(launch);
            let answer = if rx.recv_timeout(TAKEN_WITHIN).is_ok() { "ok\n" } else { "no\n" };
            let _ = s.write_all(answer.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const HANG_GUARD: Duration = Duration::from_secs(75);

    /// A launch taken is taken, however often it is asked: the second
    /// asking, after whoever waited for the first has gone, says the
    /// same; one nobody waits for any more stays not taken.
    #[test]
    fn a_launch_taken_once_stays_taken() {
        let (tx, rx) = std::sync::mpsc::channel();
        let launch = Launch { args: vec!["--hosts".into()], cwd: None, taken: Some(tx), took: Default::default() };
        assert!(launch.take());
        assert!(rx.recv().is_ok());
        drop(rx);
        assert!(launch.take(), "asked again after the listener let go");
        // The launching process gave up before the app got to it.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        drop(rx);
        let late = Launch { args: Vec::new(), cwd: None, taken: Some(tx), took: Default::default() };
        assert!(!late.take());
        assert!(!late.take());
        // One with nobody to tell (a copy's own first launch) is taken.
        assert!(Launch::new(Vec::new(), None).take());
    }

    /// A question isn't a launch: only as the first argument (a
    /// command's own `-h` after `-e` is its).
    #[test]
    fn a_question_is_not_a_launch() {
        for q in ["--help", "-h", "--version", "-V"] {
            assert!(asks(Some(q)), "{q}");
        }
        for not in ["--tab", "-e", "notes.txt", "help", "--print", ""] {
            assert!(!asks(Some(not)), "{not}");
        }
        assert!(!asks(None));
    }

    fn at(name: &str) -> PathBuf {
        socket_on(&format!("olo-test-{name}-{}", std::process::id()), "test")
    }

    /// A waiting service gets one empty open. A missing acknowledgement,
    /// a peer that leaves, or a different listener can't claim the window.
    #[test]
    fn a_service_must_take_the_open_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent");
        let listener = UnixListener::bind(&path).unwrap();
        let pid = std::process::id() as i32;
        let open = |pid, limit| open_at(&path, pid, Instant::now() + limit);
        let read = |socket| BufReader::new(socket).lines().next().transpose().unwrap();

        assert_eq!(open(pid + 1, HANG_GUARD).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(read(listener.accept().unwrap().0), None);
        // Nothing answers while the connection waits in the listen queue.
        assert!(!open(pid, Duration::from_millis(50)).unwrap());
        let request = read(listener.accept().unwrap().0).unwrap();
        let launch: Launch = serde_json::from_str(&request).unwrap();
        assert!(launch.args.is_empty() && launch.cwd.is_none());

        for take in [false, true] {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let mut peer = listener.accept().unwrap().0;
                    assert_eq!(read(peer.try_clone().unwrap()).as_ref(), Some(&request));
                    if take {
                        writeln!(peer, "{HELLO}\nok").unwrap();
                    }
                });
                assert_eq!(open(pid, HANG_GUARD).unwrap(), take);
            });
        }
        listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    /// A launch the app takes is answered so; one dropped (the app's loop
    /// ending) isn't, at once, and the launching process opens a copy of
    /// its own.
    #[test]
    fn a_launch_is_taken_or_refused() {
        let taken = at("taken");
        listen_at(
            taken.clone(),
            Proxy::new(|m| {
                if let Some(launch) = m.downcast_ref::<Launch>() {
                    assert!(launch.take());
                }
            }),
        );
        assert!(send(taken.clone(), &["a".into()]));
        assert!(send(taken.clone(), &["b".into()]));

        let dropped = at("dropped");
        listen_at(dropped.clone(), Proxy::new(|_| {}));
        // A timeout also makes send return false. Check that the listener
        // actually tells the launcher it dropped the request.
        let mut client = UnixStream::connect(&dropped).unwrap();
        client.set_read_timeout(Some(HANG_GUARD)).unwrap();
        writeln!(client, "{}", serde_json::to_string(&Launch::new(vec!["a".into()], None)).unwrap()).unwrap();
        let mut lines = BufReader::new(client).lines();
        assert_eq!(lines.next().unwrap().unwrap(), HELLO);
        assert_eq!(lines.next().transpose().unwrap().as_deref(), Some("no"));
        assert!(!send(dropped.clone(), &["a".into()]));

        // A socket that takes the connection and closes it, saying
        // nothing (a copy quitting): not taken.
        let mute = at("mute");
        let listener = UnixListener::bind(&mute).unwrap();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                drop(s);
            }
        });
        assert!(!send(mute.clone(), &["a".into()]));
        let _ = std::fs::remove_file(mute);

        assert!(!send(at("nobody"), &[]));
        let _ = std::fs::remove_file(taken);
        let _ = std::fs::remove_file(dropped);
    }

    /// The copy listening is found by its process, and waited for till it
    /// ends.
    #[test]
    fn the_running_copy_is_waited_for() {
        let id = format!("olo-test-pid-{}", std::process::id());
        let path = socket_path(&id);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        assert_eq!(running_pid(&id), Some(std::process::id() as i32));
        drop(listener);
        let _ = std::fs::remove_file(&path);
        assert_eq!(running_pid(&id), None);
        let mut child = std::process::Command::new("cat").stdin(std::process::Stdio::piped()).spawn().unwrap();
        let pid = child.id() as i32;
        let wait = move || {
            let (done, result) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                wait_for_exit(pid);
                let _ = done.send(());
            });
            result
        };

        // Keep the copy alive until the kernel shows the waiter has its
        // pidfd. A waiter that returns early can't pass by starting late.
        let waiting = wait();
        let target = format!("Pid:\t{pid}");
        let deadline = Instant::now() + HANG_GUARD;
        while !std::fs::read_dir("/proc/self/fdinfo").unwrap().flatten().any(|fd| std::fs::read_to_string(fd.path()).is_ok_and(|info| info.lines().any(|line| line == target))) {
            assert_eq!(waiting.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty), "wait returned while the copy was running");
            assert!(Instant::now() < deadline, "the waiter never opened the copy's pidfd");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(child.stdin.take());
        waiting.recv_timeout(HANG_GUARD).unwrap();
        assert!(child.try_wait().unwrap().expect("wait returned before the copy exited").success());

        // Already reaped, so there is nothing left to wait for.
        wait().recv_timeout(HANG_GUARD).unwrap();
    }

    /// A launch the launching process gave up on isn't to be opened too.
    #[test]
    fn a_launch_given_up_on_is_not_taken() {
        let (tx, rx) = std::sync::mpsc::channel();
        let launch = Launch { taken: Some(tx), ..Launch::new(vec![], None) };
        drop(rx);
        assert!(!launch.take());
        assert!(Launch::new(vec![], None).take());
    }
}
