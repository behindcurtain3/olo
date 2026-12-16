//! Private software displays for Wayland tests.

use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    os::{fd::AsRawFd, unix::fs::DirBuilderExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use olo_protocol::{Reply, Request};
use tempfile::TempDir;
use wayland_client::EventQueue;

use super::{Client, test_dir};

const HANG_GUARD: Duration = Duration::from_secs(75);

pub struct Server {
    pub deadline: Instant,
    pub dir: TempDir,
    pub wayland: PathBuf,
    ipc: PathBuf,
    stop: mpsc::Sender<()>,
    finished: mpsc::Receiver<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        // Both the child and its log reader must finish within the same guard.
        for _ in 0..2 {
            if self.finished.recv_timeout(self.deadline.saturating_duration_since(Instant::now())).is_err() {
                assert!(thread::panicking(), "the headless server or its log reader failed to stop");
                return;
            }
        }
    }
}

impl Server {
    #[allow(dead_code)] // Some tests need several screens.
    pub fn start() -> Self {
        Self::start_with(&[])
    }

    pub fn start_with(env: &[(&str, &str)]) -> Self {
        Self::with_screens("1280x800", env)
    }

    pub fn with_screens(screens: &str, env: &[(&str, &str)]) -> Self {
        let deadline = Instant::now() + HANG_GUARD;
        // Leave space for the socket names under the 107 byte Linux limit.
        let dir = test_dir::with_limit("ws.", 78);
        let (runtime, home) = (dir.path().join("r"), dir.path().join("h"));
        std::fs::DirBuilder::new().mode(0o700).create(&runtime).unwrap();
        std::fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
        // A wallpaper arriving between frames would hide the workspace colours.
        let config = home.join(".config/olo");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("app_server.json"), r#"{"wallpaper":null}"#).unwrap();
        let log = dir.path().join("app_server.log");
        let mut log_file = File::create(&log).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_olo-app-server"));
        cmd.args(["--headless", screens])
            .env_clear()
            .env("TMPDIR", dir.path())
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/absent", runtime.display()))
            .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/absent", runtime.display()))
            .env("OLO_DATA", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"))
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("OLO_REALTIME", "0")
            .env("OLO_POOL_PORT", "0")
            .env("OLO_POOL_PROXY_PORT", "0")
            .env("RUST_LOG", "info")
            // Test compositors draw in software, never on the person's GPU.
            .env("OLO_HEADLESS_RENDERER", "software")
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .env("GALLIUM_DRIVER", "llvmpipe")
            .env("LP_NUM_THREADS", "2")
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log_file.try_clone().unwrap()));
        if let Some(mesa) = ["/usr/share/glvnd/egl_vendor.d/50_mesa.json", "/etc/glvnd/egl_vendor.d/50_mesa.json"].into_iter().find(|p| Path::new(p).is_file()) {
            cmd.env("__EGL_VENDOR_LIBRARY_FILENAMES", mesa);
        }
        let mut child = cmd.spawn().expect("spawn headless olo-app-server");
        let stdout = child.stdout.take().unwrap();
        let (stop, stopping) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let reaped = done.clone();
        // End even a busy stream of unrelated events at the deadline. Killing
        // our child closes the IPC and Wayland connections the test waits on.
        thread::spawn(move || {
            let _ = stopping.recv_timeout(deadline.saturating_duration_since(Instant::now()));
            let _ = child.kill();
            if child.wait().is_ok() {
                let _ = reaped.send(());
            }
        });
        let (ready, listening) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut ready = Some(ready);
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = writeln!(log_file, "{line}");
                if line.contains("IPC listening")
                    && let Some(ready) = ready.take()
                {
                    let _ = ready.send(());
                }
            }
            let _ = done.send(());
        });
        let server = Server { deadline, stop, finished, dir, wayland: runtime.join("wayland-1"), ipc: runtime.join("olo-wayland-1.sock") };
        listening.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|error| {
            let reason = match error {
                mpsc::RecvTimeoutError::Timeout => "hit the server hang guard waiting for the app_server IPC listener",
                mpsc::RecvTimeoutError::Disconnected => "app_server closed its log before its IPC listener was ready",
            };
            panic!("{reason}:\n{}", std::fs::read_to_string(&log).unwrap_or_default())
        });
        assert!(matches!(server.request(&Request::Ping), Reply::Pong { .. }));
        server
    }

    /// app_server's IPC socket: for a test's own child process to ask
    /// from another program.
    #[allow(dead_code)]
    pub fn ipc_path(&self) -> &Path {
        &self.ipc
    }

    pub fn ipc(&self) -> olo_protocol::Client {
        let left = self.deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "hit the IPC hang guard");
        olo_protocol::Client::connect_to(&self.ipc).unwrap().answers_within(left)
    }

    pub fn request(&self, req: &Request) -> Reply {
        self.ipc().request(req).unwrap()
    }

    pub fn ask(&self, req: Request) {
        let reply = self.request(&req);
        assert!(matches!(reply, Reply::Ok), "{req:?} answered {reply:?}");
    }
}

/// Wait for a protocol event with a hang guard.
pub fn pump_until(deadline: Instant, queue: &mut EventQueue<Client>, client: &mut Client, what: &str, done: impl Fn(&Client) -> bool) {
    loop {
        queue.flush().expect("flush Wayland requests");
        queue.dispatch_pending(client).expect("dispatch Wayland events");
        if done(client) {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "hit the Wayland hang guard waiting for {what}");
        if let Some(guard) = queue.prepare_read() {
            let mut fd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: fd describes one descriptor held open by the guard.
            let n = unsafe { libc::poll(&mut fd, 1, remaining.as_millis().max(1) as i32) };
            if n > 0 {
                guard.read().expect("read Wayland events");
            } else if n < 0 {
                let e = std::io::Error::last_os_error();
                assert_eq!(e.kind(), std::io::ErrorKind::Interrupted, "poll Wayland events: {e}");
            }
        }
    }
}
