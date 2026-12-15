//! Two DSI outputs in an isolated app_server. No session hardware.
#[path = "../../../tools/dev/test_dir.rs"]
pub(crate) mod test_dir;

use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    process::Command,
    time::Duration,
};

use smithay::{
    input::keyboard::LedState,
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::EventLoop,
        wayland_server::{Display, protocol::wl_surface::WlSurface},
    },
    utils::Transform,
};

use crate::{desktop::OutputGlobal, state::{AnvilState, Backend}};

pub(crate) const HANG_GUARD: Duration = Duration::from_secs(75);
const CASE_ENV: &str = "OLO_TEST_PANEL_CASE";
pub(crate) const WIDTH: i32 = 640;
pub(crate) const HEIGHT: i32 = 480;

#[derive(Default)]
pub(crate) struct TestBackend {
    pub(crate) off: std::collections::HashSet<String>,
    pub(crate) woken: std::collections::HashSet<String>,
    /// Displays whose picture can't be cleared: switching them off fails.
    pub(crate) cant_switch_off: std::collections::HashSet<String>,
    /// Report an outside connector connected without any output mapped.
    pub(crate) extra_external_connector: bool,
    /// Report VRR support but refuse to enable it, as a driver can.
    pub(crate) refuses_vrr: bool,
    pub(crate) refused_refresh: Option<i32>,
    monitors: Vec<Output>,
}

impl Backend for TestBackend {
    // (As udev's: a touchpad's swipes reach windows that take them.)
    const HAS_GESTURES: bool = true;
    /// (A laptop's panels.)
    fn output_local(&self, _: &Output) -> bool {
        true
    }
    fn output_on(&self, output: &Output) -> bool {
        !self.off.contains(&output.name())
    }
    fn external_connector_connected(&self) -> bool {
        self.extra_external_connector
    }
    fn seat_name(&self) -> String {
        "panels".into()
    }
    fn wake(&mut self, outputs: Option<&[Output]>) {
        self.woken.extend(outputs.unwrap_or(&self.monitors).iter().map(Output::name));
    }
    fn set_output_on(&mut self, output: &Output, on: bool) -> bool {
        if on {
            self.off.remove(&output.name());
        } else if self.cant_switch_off.contains(&output.name()) {
            return false;
        } else {
            self.off.insert(output.name());
        }
        true
    }
    fn vrr(&self, _: &Output) -> Option<bool> {
        self.refuses_vrr.then_some(false)
    }
    fn set_mode(&mut self, output: &Output, mode: Mode) -> Result<(), String> {
        if output.current_mode().is_none_or(|was| was.size != mode.size) {
            return Err("This panel only changes refresh rate.".into());
        }
        if self.refused_refresh == Some(mode.refresh) {
            return Err("The panel refused that refresh rate.".into());
        }
        output.change_current_state(Some(mode), None, None, None);
        Ok(())
    }
    fn test_display(&self, name: &str) -> Result<Output, String> {
        self.monitors.iter().find(|o| o.name() == name).cloned().ok_or_else(|| format!("no test monitor {name}"))
    }
    fn reset_buffers(&mut self, _: &Output) {}
    fn early_import(&mut self, _: &WlSurface) {}
    fn update_led_state(&mut self, _: LedState) {}
}

pub(crate) struct Rig {
    events: EventLoop<'static, AnvilState<TestBackend>>,
    pub(crate) state: AnvilState<TestBackend>,
    pub(crate) panels: [Output; 2],
}

impl Rig {
    pub(crate) fn start() -> Self {
        let events = EventLoop::try_new().unwrap();
        let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut state = AnvilState::init(Display::new().unwrap(), events.handle(), TestBackend::default(), false, running).expect("test keyboard");
        state.ipc = crate::ipc::init(&events.handle(), "panels").unwrap();
        let panels = std::array::from_fn(|n| {
            let output = Output::new(format!("DSI-{}", n + 1), PhysicalProperties {
                size: (150, 100).into(), subpixel: Subpixel::Unknown, make: "Test".into(), model: format!("Panel {}", n + 1), serial_number: n.to_string(),
            });
            let mode = Mode { size: (WIDTH, HEIGHT).into(), refresh: 60_000 };
            let location = ((n as i32) * WIDTH, 0);
            output.change_current_state(Some(mode), Some(Transform::Normal), Some(Scale::Integer(1)), Some(location.into()));
            output.set_preferred(mode);
            let global = output.create_global::<AnvilState<TestBackend>>(&state.display_handle);
            output.user_data().insert_if_missing(|| OutputGlobal(Some(global).into()));
            state.backend_data.monitors.push(output.clone());
            state.space.map_output(&output, location);
            output
        });
        Self { events, state, panels }
    }

    pub(crate) fn attach(&mut self, name: &str) -> Output {
        self.attach_sized(name, WIDTH, HEIGHT)
    }

    /// A stand-in monitor of its own size, plugged in.
    pub(crate) fn attach_sized(&mut self, name: &str, width: i32, height: i32) -> Output {
        let output = Output::new(name.into(), PhysicalProperties {
            size: (300, 200).into(), subpixel: Subpixel::Unknown, make: "Test".into(), model: "Monitor".into(), serial_number: name.into(),
        });
        let mode = Mode { size: (width, height).into(), refresh: 60_000 };
        output.change_current_state(Some(mode), Some(Transform::Normal), Some(Scale::Integer(1)), None);
        output.set_preferred(mode);
        output.user_data().insert_if_missing(|| OutputGlobal(None.into()));
        self.state.backend_data.monitors.push(output.clone());
        self.state.plug_display(name, true).unwrap();
        output
    }

    /// A connector that comes back will have a new Wayland output.
    pub(crate) fn detach(&mut self, name: &str) {
        self.state.plug_display(name, false).unwrap();
        self.state.backend_data.monitors.retain(|o| o.name() != name);
    }

    /// Stand in for the lock screen. Keep the other end open so the
    /// server never needs to start the installed locker.
    pub(crate) fn locker(&mut self) -> std::os::unix::net::UnixStream {
        let (server, client) = std::os::unix::net::UnixStream::pair().unwrap();
        let peer = self.state.display_handle.insert_client(server, std::sync::Arc::new(crate::state::ClientState::default())).unwrap();
        self.state.lock.use_test_locker(peer.id());
        client
    }

    pub(crate) fn replace_commands(&mut self, commands: Vec<olo_protocol::shortcuts::CommandShortcut>) -> olo_protocol::Reply {
        use std::{io::BufRead, os::fd::AsRawFd};
        let (conn, peer) = crate::ipc::Conn::test_pair();
        if let Some(reply) = self.state.handle_ipc(olo_protocol::Request::SetCommands { commands }, &conn) {
            return reply;
        }
        while !ready(peer.as_raw_fd(), 0) {
            self.step();
        }
        let mut line = String::new();
        std::io::BufReader::new(peer).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    pub(crate) fn wait_for_commands(&mut self) {
        while self.state.runnable_commands.len() != self.state.commands.len() {
            self.step();
        }
    }

    pub(crate) fn step(&mut self) {
        self.events.dispatch(Duration::from_millis(5), &mut self.state).unwrap();
        self.state.display_handle.flush_clients().unwrap();
    }
}

pub(crate) fn ready(fd: i32, ms: i32) -> bool {
    let mut fd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // The caller owns the descriptor for the whole wait.
    (unsafe { libc::poll(&mut fd, 1, ms) }) > 0
}

pub(crate) fn isolated(case: &str, test: impl FnOnce()) {
    isolated_with_env(case, &[], test);
}

pub(crate) fn isolated_with_env(case: &str, env: &[(&str, &str)], test: impl FnOnce()) {
    if std::env::var(CASE_ENV).as_deref() == Ok(case) {
        test();
        return;
    }
    let dirs = test_dir::new("panels.");
    let executable = std::env::current_exe().unwrap();
    let mut cmd = Command::new(executable);
    cmd.args(["--exact", case, "--nocapture"]).env_clear().env(CASE_ENV, case).env("TMPDIR", dirs.path());
    cmd.envs(env.iter().copied());
    for bus in ["DBUS_SYSTEM_BUS_ADDRESS", "DBUS_SESSION_BUS_ADDRESS"] {
        cmd.env(bus, format!("unix:path={}/no-bus", dirs.path().display()));
    }
    cmd.env("RUST_LIB_BACKTRACE", "1");
    cmd.env("OLO_DATA", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"));
    for (var, leaf) in [("HOME", "h"), ("XDG_RUNTIME_DIR", "r"), ("XDG_CONFIG_HOME", "c"), ("XDG_CACHE_HOME", "k"), ("XDG_STATE_HOME", "s"), ("XDG_DATA_HOME", "d")] {
        let path = dirs.path().join(leaf);
        std::fs::create_dir(&path).unwrap();
        cmd.env(var, path);
    }
    let mut child = cmd.spawn().unwrap();
    // Only wait on the process started above. A pidfd becomes readable on exit.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) };
    assert!(fd >= 0, "open the fixture's pidfd: {}", std::io::Error::last_os_error());
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    if !ready(fd.as_raw_fd(), HANG_GUARD.as_millis() as i32) {
        let _ = child.kill();
        let _ = child.wait();
        panic!("hit the fixture hang guard in {case}");
    }
    assert!(child.wait().unwrap().success(), "the isolated fixture failed in {case}");
}
