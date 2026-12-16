//! End-to-end tests for moving open windows clear of Deskbar when Deskbar
//! moves to a new spot or when a row first takes its edge.
//!
//! 1. Moving Deskbar to Top Left over a floating window shifts it beside the
//!    column while leaving untouched windows where they are; a window placed
//!    under Deskbar afterwards stays put on subsequent redraws at that spot.
//! 2. Moving Deskbar to Along the Bottom over a floating window whose foot sits
//!    at the screen's bottom lifts it above the row (preserving size when it
//!    fits, shrinking to usable height when taller than the usable area),
//!    while an untouched window stays put.
//! 3. Moving Deskbar to Top Right shifts a covered window left beside it and
//!    leaves an untouched window on the left completely unmoved.
//! 4. When a row Deskbar first takes its edge on a display with an already-open
//!    floating window at that edge, the window lifts clear at once.
//! 5. When the last display leaves, the desktop waits for the next display
//!    and the old bar gives up its place to a new one.
//! 6. A panel moving to a new edge clears the windows under it. A restart
//!    at the same edge leaves them in place.

mod headless;
#[path = "../../../tools/dev/test_dir.rs"]
pub mod test_dir;
type Client = ClientState;
use headless::Server as TestServer;

use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::{
        fd::{AsFd, AsRawFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use olo_protocol::{Frame, Reply, Request, WindowInfo};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    protocol::{wl_buffer, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface},
};
use wayland_protocols::xdg::{
    decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1},
    shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, Layer},
    zwlr_layer_surface_v1::{self, Anchor},
};

impl TestServer {
    fn pager_reply(&self, request: &Request) -> Reply {
        let mut ipc = self.ipc();
        ipc.send(request).unwrap();
        ipc.read().unwrap()
    }

    fn plug_display(&self, name: &str, plugged: bool) {
        assert!(matches!(self.request(&Request::PlugDisplay { name: name.to_owned(), plugged }), Reply::Ok));
    }

    fn layers(&self) -> Vec<String> {
        let Reply::LayerClients { clients } = self.request(&Request::LayerClients) else { panic!("missing layer clients") };
        let mut names: Vec<_> = clients.into_iter().map(|(_, name)| name).collect();
        names.sort();
        names
    }

    fn list_windows(&self) -> Vec<WindowInfo> {
        match self.request(&Request::ListWindows) {
            Reply::Windows { windows } => windows,
            other => panic!("unexpected ListWindows reply: {other:?}"),
        }
    }

    fn usable_area(&self) -> Frame {
        match self.request(&Request::UsableAreas) {
            Reply::UsableAreas { areas } => areas[0].area,
            other => panic!("unexpected UsableAreas reply: {other:?}"),
        }
    }

    fn place(&self, id: u64, frame: Frame) {
        self.ask(Request::Place { id, frame });
    }
}

#[derive(Default)]
struct ClientState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    deco_mgr: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    output: Option<wl_output::WlOutput>,
    pending_size: Option<(i32, i32)>,
    commit_size: Option<(i32, i32)>,
    configured: bool,
    layer_configured: Option<(u32, u32)>,
    layer_closes: usize,
    presses: usize,
}

delegate_noop!(ClientState: ignore wl_seat::WlSeat);

impl Dispatch<wl_pointer::WlPointer, ()> for ClientState {
    fn event(state: &mut Self, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button { state: wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed), .. } = event {
            state.presses += 1;
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientState {
    fn event(state: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(5), qh, ())),
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, version.min(5), qh, ());
                    seat.get_pointer(qh, ());
                }
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, version.min(2), qh, ())),
                "zxdg_decoration_manager_v1" => state.deco_mgr = Some(registry.bind(name, 1, qh, ())),
                "zwlr_layer_shell_v1" => state.layer_shell = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_output" if state.output.is_none() => state.output = Some(registry.bind(name, version.min(4), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientState {
    fn event(_: &mut Self, wm: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for ClientState {
    fn event(state: &mut Self, surface: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = true;
            state.commit_size = Some(state.pending_size.take().unwrap_or((0, 0)));
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for ClientState {
    fn event(state: &mut Self, _: &xdg_toplevel::XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.pending_size = Some((width, height));
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for ClientState {
    fn event(state: &mut Self, ls: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                ls.ack_configure(serial);
                state.layer_configured = Some((width, height));
            }
            zwlr_layer_surface_v1::Event::Closed => state.layer_closes += 1,
            _ => {}
        }
    }
}

delegate_noop!(ClientState: ignore wl_compositor::WlCompositor);
delegate_noop!(ClientState: ignore wl_surface::WlSurface);
delegate_noop!(ClientState: ignore wl_shm::WlShm);
delegate_noop!(ClientState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(ClientState: ignore wl_buffer::WlBuffer);
delegate_noop!(ClientState: ignore wl_output::WlOutput);
delegate_noop!(ClientState: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(ClientState: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);
delegate_noop!(ClientState: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);

fn make_buffer(dir: &Path, w: i32, h: i32, shm: &wl_shm::WlShm, qh: &QueueHandle<ClientState>) -> (File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer) {
    let stride = w * 4;
    let len = (stride * h) as usize;
    // A restarted client can reuse its title while the compositor
    // still holds the old buffer.
    static NEXT_BUFFER: AtomicU32 = AtomicU32::new(0);
    let seq = NEXT_BUFFER.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("shm-{seq}.bin"));
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(&path).unwrap();
    file.write_all(&vec![0xff; len]).unwrap();
    let pool = shm.create_pool(file.as_fd(), len as i32, qh, ());
    let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Argb8888, qh, ());
    (file, pool, buffer)
}

struct FloatWindow {
    conn: Connection,
    queue: EventQueue<ClientState>,
    app: ClientState,
    dir: PathBuf,
    default_size: (i32, i32),
    current_size: (i32, i32),
    surface: wl_surface::WlSurface,
    _xdg_surface: xdg_surface::XdgSurface,
    _toplevel: xdg_toplevel::XdgToplevel,
    _deco: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    _pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    _file: File,
}

impl FloatWindow {
    fn open(server: &TestServer, title: &str, app_id: &str, w: i32, h: i32) -> Self {
        let stream = UnixStream::connect(&server.wayland).expect("connect wayland");
        let conn = Connection::from_socket(stream).unwrap();
        let mut queue = conn.new_event_queue::<ClientState>();
        let qh = queue.handle();
        let mut app = ClientState::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut app).unwrap();

        let compositor = app.compositor.as_ref().unwrap().clone();
        let shm = app.shm.as_ref().unwrap().clone();
        let wm_base = app.wm_base.as_ref().unwrap().clone();
        let surface = compositor.create_surface(&qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());
        toplevel.set_title(title.into());
        toplevel.set_app_id(app_id.into());
        let deco = app.deco_mgr.as_ref().map(|m| {
            let d = m.get_toplevel_decoration(&toplevel, &qh, ());
            d.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            d
        });
        surface.commit();
        headless::pump_until(server.deadline, &mut queue, &mut app, "window configure", |app| app.configured);
        let dir = server.dir.path().to_owned();
        let (file, pool, buffer) = make_buffer(&dir, w, h, &shm, &qh);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        queue.roundtrip(&mut app).unwrap();
        app.commit_size = None;
        Self { conn, queue, app, dir, default_size: (w, h), current_size: (w, h), surface, _xdg_surface: xdg_surface, _toplevel: toplevel, _deco: deco, _pool: pool, buffer, _file: file }
    }

    fn pump(&mut self) {
        let _ = self.queue.flush();
        let _ = self.queue.dispatch_pending(&mut self.app);
        if let Some(guard) = self.queue.prepare_read() {
            let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let r = unsafe { libc::poll(&mut pfd, 1, 5) };
            if r > 0 {
                let _ = guard.read();
            }
        }
        let _ = self.queue.dispatch_pending(&mut self.app);
        if let Some((cw, ch)) = self.app.commit_size.take() {
            let (w, h) = if cw > 0 && ch > 0 { (cw, ch) } else { self.default_size };
            if (w, h) != self.current_size {
                let qh = self.queue.handle();
                let (file, pool, buffer) = make_buffer(&self.dir, w, h, self.app.shm.as_ref().unwrap(), &qh);
                self._file = file;
                self._pool = pool;
                self.buffer = buffer;
                self.current_size = (w, h);
            }
            self.surface.attach(Some(&self.buffer), 0, 0);
            self.surface.commit();
            let _ = self.queue.flush();
        }
        let _ = &self.conn;
    }
}

struct FakeLayer {
    conn: Connection,
    queue: EventQueue<ClientState>,
    app: ClientState,
    dir: PathBuf,
    surface: wl_surface::WlSurface,
    layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    _pool: Option<wl_shm_pool::WlShmPool>,
    _buffer: Option<wl_buffer::WlBuffer>,
    _file: Option<File>,
}

impl FakeLayer {
    fn open(server: &TestServer, anchor: Anchor, exclusive_zone: i32, w: u32, h: u32) -> Self {
        Self::connect(server, Layer::Top, "deskbar", anchor, exclusive_zone, (w, h), true)
    }

    fn desktop(server: &TestServer) -> Self {
        Self::open_layer(server, Layer::Background, "desktop", Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right, -1, 0, 0)
    }

    fn open_layer(server: &TestServer, plane: Layer, name: &str, anchor: Anchor, exclusive_zone: i32, w: u32, h: u32) -> Self {
        Self::connect(server, plane, name, anchor, exclusive_zone, (w, h), false)
    }

    fn connect(server: &TestServer, plane: Layer, name: &str, anchor: Anchor, exclusive_zone: i32, (w, h): (u32, u32), bind_output: bool) -> Self {
        let stream = UnixStream::connect(&server.wayland).expect("connect wayland");
        let conn = Connection::from_socket(stream).unwrap();
        let mut queue = conn.new_event_queue::<ClientState>();
        let qh = queue.handle();
        let mut app = ClientState::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut app).unwrap();

        let compositor = app.compositor.as_ref().unwrap().clone();
        let layer_shell = app.layer_shell.as_ref().unwrap().clone();
        // An unbound layer follows the main display.
        let output = bind_output.then(|| app.output.as_ref().expect("Deskbar needs an output"));
        let surface = compositor.create_surface(&qh, ());
        let layer = layer_shell.get_layer_surface(&surface, output, plane, name.into(), &qh, ());
        let mut bar = Self { conn, queue, app, dir: server.dir.path().to_owned(), surface, layer, _pool: None, _buffer: None, _file: None };
        bar.set_place(anchor, exclusive_zone, w, h);
        bar
    }

    fn set_place(&mut self, anchor: Anchor, exclusive_zone: i32, req_w: u32, req_h: u32) {
        self.app.layer_configured = None;
        self.layer.set_anchor(anchor);
        self.layer.set_exclusive_zone(exclusive_zone);
        // Stretched axes ask for 0 per layer-shell protocol.
        let ask_w = if anchor.contains(Anchor::Left | Anchor::Right) { 0 } else { req_w };
        let ask_h = if anchor.contains(Anchor::Top | Anchor::Bottom) { 0 } else { req_h };
        self.layer.set_size(ask_w, ask_h);
        self.surface.commit();
        self.queue.roundtrip(&mut self.app).unwrap();
        let (cw, ch) = self.app.layer_configured.unwrap_or((req_w, req_h));
        let bw = if cw > 0 { cw as i32 } else { req_w as i32 };
        let bh = if ch > 0 { ch as i32 } else { req_h as i32 };
        let qh = self.queue.handle();
        let shm = self.app.shm.as_ref().unwrap().clone();
        let (file, pool, buffer) = make_buffer(&self.dir, bw, bh, &shm, &qh);
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.commit();
        self.queue.roundtrip(&mut self.app).unwrap();
        self._file = Some(file);
        self._pool = Some(pool);
        self._buffer = Some(buffer);
        let _ = &self.conn;
    }

    fn click(&mut self, server: &TestServer, x: f64, y: f64) {
        use olo_protocol::SyntheticEvent::{Button, Move};

        let events = vec![Move { x, y }, Button { button: 0x110, pressed: true }, Button { button: 0x110, pressed: false }];
        assert!(matches!(server.request(&Request::Synthetic { events }), Reply::Ok));
        self.queue.roundtrip(&mut self.app).unwrap();
        assert_eq!(std::mem::take(&mut self.app.presses), 1, "Deskbar click at ({x}, {y})");
    }

    fn destroy(mut self) {
        self.layer.destroy();
        self.surface.destroy();
        self.queue.roundtrip(&mut self.app).unwrap();
    }
}

fn find_win(server: &TestServer, title: &str) -> WindowInfo {
    server.list_windows().into_iter().find(|w| w.title == title).expect("window exists")
}

fn wait_until<T>(server: &TestServer, wins: &mut [&mut FloatWindow], desc: &str, mut f: impl FnMut(&TestServer) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        for w in wins.iter_mut() {
            w.pump();
        }
        if let Some(v) = f(server) {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {desc}");
        std::thread::sleep(Duration::from_millis(12));
    }
}

#[test]
fn pager_hands_the_keyboard_back_without_closing_the_bar() {
    use zwlr_layer_surface_v1::KeyboardInteractivity::{Exclusive, None as Off};
    let server = TestServer::start();
    let mut window = FloatWindow::open(&server, "Map", "map", 240, 160);
    let focused = || server.list_windows().iter().any(|w| w.focused && w.title == "Map");
    wait_until(&server, &mut [&mut window], "focused window", |_| focused().then_some(()));
    let mut bar = FakeLayer::open(&server, Anchor::Top | Anchor::Right, 0, 172, 240);
    let mut keyboard = |mode| {
        bar.layer.set_keyboard_interactivity(mode);
        bar.surface.commit();
        bar.queue.roundtrip(&mut bar.app).unwrap();
    };
    keyboard(Exclusive);
    assert!(!focused(), "Deskbar didn't take Escape for the drag");
    keyboard(Off);
    assert!(focused(), "the bar stayed focused after the drag");
    keyboard(Exclusive);
    let mut menu = FakeLayer::open_layer(&server, Layer::Overlay, "menu", Anchor::Top, 0, 90, 50);
    menu.layer.set_keyboard_interactivity(Exclusive);
    menu.surface.commit();
    menu.queue.roundtrip(&mut menu.app).unwrap();
    keyboard(Off);
    assert!(!focused(), "Deskbar took the keyboard back from another layer");
    menu.destroy();
}

#[test]
fn pager_only_updates_the_display_that_changed() {
    use olo_protocol::{
        Event, EventKind,
        deskbar::{Measure, Widget},
    };
    let server = TestServer::with_screens("2560x1600,2880x1800", &[]);
    let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
    settings.workspace_count = 4;
    settings.deskbar.widgets = vec![Widget::new(1, Measure::WorkspacePager)];
    server.ask(Request::SetSettings { settings: settings.clone() });
    let mut socket = server.ipc();
    socket.send(&Request::SubscribeTo { events: vec![EventKind::WorkspaceMap] }).unwrap();
    assert!(matches!(socket.read().unwrap(), Reply::Ok));
    let mut next = || match socket.read().unwrap() {
        Reply::Event { event: Event::WorkspaceMapChanged { output, revision, windows } } => (output, revision, windows),
        event => panic!("unexpected map event {event:?}"),
    };
    let mut originals = [next(), next()];
    originals.sort_by(|a, b| a.0.cmp(&b.0));
    let [(first, initial, empty), (second, other, _)] = originals;
    assert!(empty.is_empty() && first != second);
    let action = |output: &str, revision| server.pager_reply(&Request::PagerAction { widget: 1, output: output.into(), revision, index: 1, window: None });
    let mut window = FloatWindow::open(&server, "Mountain", "map", 220, 150);
    let output = wait_until(&server, &mut [&mut window], "mapped window", |s| s.list_windows().into_iter().find(|w| w.title == "Mountain")?.output);
    let (changed, version, windows) = next();
    assert_eq!(changed, output);
    assert_eq!(windows.len(), 1);
    let (unchanged, good, stale) = if output == first { (second, other, initial) } else { (first, initial, other) };
    assert_ne!(version, stale);
    assert!(matches!(action(&output, stale), Reply::Error { .. }));
    assert!(matches!(action(&unchanged, good), Reply::Ok));
    server.plug_display(&unchanged, false);
    assert!(matches!(action(&unchanged, good), Reply::Error { .. }));
    loop {
        let (display, revision, _) = next();
        if display == unchanged {
            assert_eq!(revision, 0);
            break;
        }
    }
    settings.deskbar.folded = true;
    server.ask(Request::SetSettings { settings });
    loop {
        let (display, revision, _) = next();
        if display == output && revision == 0 {
            break;
        }
    }
    assert!(matches!(action(&output, version), Reply::Error { .. }));
}

#[test]
fn pager_survives_old_edits_and_restore() {
    use olo_protocol::deskbar::{Measure, Widget};
    let server = TestServer::start();
    let config = server.dir.path().join("h/.config/olo/app_server.json");
    let layout = config.with_extension("widgets.json");
    let get = || {
        let Reply::Settings { settings } = server.request(&Request::GetSettings) else { panic!("missing settings") };
        settings
    };
    let mut current = get();
    current.deskbar.running_group = true;
    current.deskbar.widgets = vec![Widget::new(1, Measure::Power), Widget::new(2, Measure::WorkspacePager), Widget::new(3, Measure::Cpu { cores: false })];
    server.ask(Request::SetSettings { settings: current.clone() });
    let base = std::fs::read(&config).unwrap();
    let mut old: serde_json::Value = serde_json::from_slice(&base).unwrap();
    let bar = old["deskbar"].as_object_mut().unwrap();
    assert!(bar.get("pagers").is_none());
    assert_eq!(bar["widgets"].as_array().unwrap().len(), 2);
    let backup = std::fs::read(&layout).expect("pager backup");
    bar.remove("running_group");
    bar.get_mut("widgets").unwrap().as_array_mut().unwrap().reverse();
    let edited = serde_json::from_value(serde_json::json!({"type":"set_settings","settings":old})).unwrap();
    server.ask(edited);
    let loaded = get();
    assert_eq!(loaded.deskbar.widgets.iter().map(|w| w.id).collect::<Vec<_>>(), [3, 1, 2]);
    assert!(loaded.deskbar.running_group);
    let mut reset = loaded;
    reset.deskbar = Default::default();
    server.ask(Request::SetSettings { settings: reset });
    assert!(get().deskbar.widgets.is_empty());
    server.ask(Request::SetSettings { settings: current.clone() });
    assert_eq!(get().deskbar, current.deskbar);
    assert_eq!(std::fs::read(layout).unwrap(), backup);
}

#[test]
#[ignore = "live: workspace map tracks real Wayland windows"]
fn workspace_map_tracks_moved_and_parked_windows() {
    use olo_protocol::{
        Event, EventKind,
        deskbar::{Measure, Place, Widget},
    };
    let server = TestServer::with_screens("1280x800", &[]);
    let mut window = FloatWindow::open(&server, "Pager test", "pager-test", 300, 200);
    let id = wait_until(&server, &mut [&mut window], "window mapped", |server| server.list_windows().into_iter().find(|w| w.title == "Pager test").map(|w| w.id));
    let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
    settings.workspace_count = 2;
    let mut pager = Widget::new(1, Measure::WorkspacePager);
    pager.place = Place::Tray;
    settings.deskbar.widgets.push(pager);
    assert!(matches!(server.request(&Request::SetSettings { settings }), Reply::Ok));
    let Reply::Settings { settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
    assert_eq!(settings.deskbar.widgets.iter().find(|w| w.id == 1).unwrap().place, Place::Top);
    let mut socket = server.ipc();
    socket.send(&Request::SubscribeTo { events: vec![EventKind::WorkspaceMap] }).unwrap();
    assert!(matches!(socket.read().unwrap(), Reply::Ok), "subscription must answer before its first event");
    let mut map_until = |predicate: &dyn Fn(&olo_protocol::WorkspaceMapWindow) -> bool| {
        loop {
            if let Reply::Event { event: Event::WorkspaceMapChanged { output, revision, windows } } = socket.read().expect("workspace map event")
                && let Some(window) = windows.into_iter().find(|w| w.id == id && predicate(w))
            {
                break (window, output, revision);
            }
        }
    };
    let (initial, output, old) = map_until(&|w| w.workspace == 0 && w.frame.width > 0);
    let action = |revision, index, window| server.pager_reply(&Request::PagerAction { widget: 1, output: output.clone(), revision, index, window });
    let mut late = server.ipc();
    late.send(&Request::SubscribeTo { events: vec![EventKind::UsableAreas, EventKind::WorkspaceMap] }).unwrap();
    assert!(matches!(late.read().unwrap(), Reply::Ok));
    assert!(matches!(late.read().unwrap(), Reply::Event { event: Event::UsableAreasChanged { .. } }));
    assert!(matches!(late.read().unwrap(), Reply::Event { event: Event::WorkspaceMapChanged { revision, .. } } if revision == old));
    server.place(id, Frame { x: 100, y: 120, width: initial.frame.width, height: initial.frame.height });
    let (moved, _, version) = map_until(&|w| w.frame.x == 100 && w.frame.y == 120);
    assert!(matches!(action(old, 1, Some(id)), Reply::Error { .. }));
    assert!(matches!(action(version, 2, Some(id)), Reply::Error { .. }));
    assert!(matches!(action(version, 1, Some(id)), Reply::Ok));
    let (_, _, version) = map_until(&|w| w.workspace == 1 && w.frame == moved.frame);
    assert!(matches!(action(version, 1, None), Reply::Ok));
    assert!(matches!(action(version, 0, Some(id)), Reply::Ok));
    let (_, _, version) = map_until(&|w| w.workspace == 0 && w.frame.width > 0);
    assert!(matches!(action(version, 0, None), Reply::Ok));
    window._toplevel.set_fullscreen(None);
    window.surface.commit();
    window.conn.flush().unwrap();
    let fullscreen = wait_until(&server, &mut [&mut window], "fullscreen window", |server| server.list_windows().into_iter().find(|w| w.id == id && w.fullscreen).and_then(|w| w.frame));
    map_until(&|w| w.frame == fullscreen);
}

#[test]
#[ignore = "live: app_server routes clicks at the screen edge to Deskbar"]
fn bottom_row_gets_clicks_against_the_screen_edges() {
    let server = TestServer::with_screens("2560x1600", &[]);
    let mut bar = FakeLayer::open(&server, Anchor::Bottom | Anchor::Left | Anchor::Right, 30, 1280, 30);
    // A mouse pushed past the bottom stops at 799.999. At 2× the last
    // device pixel on the right starts at 1279.5 points.
    for (x, y) in [(640.0, 799.999), (1279.5, 785.0)] {
        bar.click(&server, x, y);
    }
}

/// Measure both edges and click the first and last pixels of the layer.
/// A 1600-pixel display at 1.5× rounds to 1067 points, which put its last row off screen.
#[test]
fn deskbar_reaches_the_last_pixel_without_losing_a_row() {
    for (width, height, scale) in [(2560, 1600, 1.5), (2559, 1599, 1.25), (2561, 1601, 1.75), (2559, 1599, 2.0)] {
        let server = TestServer::with_screens(&format!("{width}x{height}"), &[]);
        let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
        settings.display.scale = scale;
        assert!(matches!(server.request(&Request::SetSettings { settings }), Reply::Ok));
        let mut bar = FakeLayer::open(&server, Anchor::Bottom | Anchor::Right, 0, 172, 110);
        let path = server.dir.path().join("bar.png");
        let shot = Request::Screenshot { path: path.to_string_lossy().into_owned(), format: olo_protocol::ImageFormat::Png, output: None, window: None, border: true, pointer: false, as_shown: false };
        assert!(matches!(server.request(&shot), Reply::Ok));
        let frame = image::open(path).unwrap().to_rgb8();
        // The test layer is opaque white. Count through the middle of each edge.
        let white = |x, y| frame.get_pixel(x, y).0.iter().all(|&channel| channel >= 250);
        let rows = (0..height).rev().take_while(|&y| white(width - 100, y)).count();
        let cols = (0..width).rev().take_while(|&x| white(x, height - 80)).count();
        assert_eq!((cols, rows), ((172.0 * scale).round() as usize, (110.0 * scale).round() as usize), "{width}×{height} at {scale}×");
        let (w, h) = (width as f64, height as f64);
        bar.click(&server, (w - cols as f64 + 0.1) / scale, (h - rows as f64 + 0.1) / scale);
        bar.click(&server, (w - 0.1) / scale, (h - 0.1) / scale);
        bar.click(&server, (w / scale).ceil() - 0.001, (h / scale).ceil() - 0.001);
    }
}

#[test]
fn moving_deskbar_clears_covered_floating_windows_and_leaves_untouched_alone() {
    let server = TestServer::with_screens("2560x1600", &[]);
    let mut deskbar = FakeLayer::open(&server, Anchor::Top | Anchor::Right, 0, 172, 200);
    let mut alpha = FloatWindow::open(&server, "Alpha", "olo.test.alpha", 560, 360);
    let mut beta = FloatWindow::open(&server, "Beta", "olo.test.beta", 460, 340);

    let (id_a, id_b) = wait_until(&server, &mut [&mut alpha, &mut beta], "both mapped", |s| {
        let ws = s.list_windows();
        let a = ws.iter().find(|w| w.title == "Alpha" && w.frame.is_some())?.id;
        let b = ws.iter().find(|w| w.title == "Beta" && w.frame.is_some())?.id;
        Some((a, b))
    });

    // 1. Deskbar moves to Top Left over Alpha; Beta sits clear on the right half.
    let alpha_size = find_win(&server, "Alpha").frame.unwrap();
    let beta_size = find_win(&server, "Beta").frame.unwrap();
    server.place(id_a, Frame { x: 24, y: 36, width: alpha_size.width, height: alpha_size.height });
    server.place(id_b, Frame { x: 420, y: 120, width: beta_size.width, height: beta_size.height });
    let beta_before = wait_until(&server, &mut [&mut alpha, &mut beta], "placed before TopLeft", |s| {
        let fa = find_win(s, "Alpha").frame?;
        let fb = find_win(s, "Beta").frame?;
        (fa.x == 24 && fb.x == 420).then_some(fb)
    });

    deskbar.set_place(Anchor::Top | Anchor::Left, 0, 172, 200);
    let fa_tl = wait_until(&server, &mut [&mut alpha, &mut beta], "Alpha moved clear of TopLeft Deskbar", |s| {
        let u = s.usable_area();
        let f = find_win(s, "Alpha").frame?;
        (u.x >= 176 && f.x >= u.x).then_some(f)
    });
    assert_eq!(fa_tl.x, 176, "Alpha shifts beside TopLeft column with DESKBAR_GAP");
    assert_eq!(fa_tl.y, 36);
    assert_eq!((fa_tl.width, fa_tl.height), (alpha_size.width, alpha_size.height), "Alpha keeps its size");
    assert_eq!(find_win(&server, "Beta").frame.unwrap(), beta_before, "untouched Beta must not move");

    // Dragging/placing Alpha back under TopLeft Deskbar afterwards: redrawing
    // Deskbar at the same spot (e.g. growing taller) must NOT push Alpha back.
    server.place(id_a, Frame { x: 24, y: 36, width: alpha_size.width, height: alpha_size.height });
    wait_until(&server, &mut [&mut alpha, &mut beta], "Alpha back under Deskbar", |s| (find_win(s, "Alpha").frame?.x == 24).then_some(()));
    deskbar.set_place(Anchor::Top | Anchor::Left, 0, 172, 260);
    assert_eq!(find_win(&server, "Alpha").frame.unwrap().x, 24, "window placed under Deskbar afterwards stays put");

    // 2. Deskbar moves to Along the Bottom over Alpha whose foot is at screen bottom (800).
    let a_bot_y = 800 - alpha_size.height;
    server.place(id_a, Frame { x: 200, y: a_bot_y, width: alpha_size.width, height: alpha_size.height });
    server.place(id_b, Frame { x: 300, y: 40, width: beta_size.width, height: beta_size.height });
    let beta_before_bot = wait_until(&server, &mut [&mut alpha, &mut beta], "placed before Bottom", |s| {
        let fa = find_win(s, "Alpha").frame?;
        let fb = find_win(s, "Beta").frame?;
        (fa.y == a_bot_y && fb.y == 40).then_some(fb)
    });

    deskbar.set_place(Anchor::Bottom | Anchor::Left | Anchor::Right, 30, 1280, 30);
    let fa_bot = wait_until(&server, &mut [&mut alpha, &mut beta], "Alpha lifted above Bottom row", |s| {
        let u = s.usable_area();
        let f = find_win(s, "Alpha").frame?;
        (u.height == 770 && f.y + f.height <= u.height).then_some(f)
    });
    assert_eq!(fa_bot.x, 200);
    assert_eq!(fa_bot.y + fa_bot.height, 770, "Alpha's foot sits clear above Bottom row");
    assert_eq!((fa_bot.width, fa_bot.height), (alpha_size.width, alpha_size.height), "Alpha keeps its size");
    assert_eq!(find_win(&server, "Beta").frame.unwrap(), beta_before_bot, "untouched Beta stays put on Bottom move");

    // 3. Deskbar moves to Top Right: Alpha on the left stays untouched; Beta under TopRight shifts left.
    server.place(id_a, Frame { x: 40, y: 40, width: alpha_size.width, height: alpha_size.height });
    server.place(id_b, Frame { x: 740, y: 40, width: beta_size.width, height: beta_size.height });
    let alpha_before_tr = wait_until(&server, &mut [&mut alpha, &mut beta], "placed before TopRight", |s| {
        let fa = find_win(s, "Alpha").frame?;
        let fb = find_win(s, "Beta").frame?;
        (fa.x == 40 && fb.x == 740).then_some(fa)
    });

    deskbar.set_place(Anchor::Top | Anchor::Right, 0, 172, 200);
    let fb_tr = wait_until(&server, &mut [&mut alpha, &mut beta], "Beta shifted left of TopRight Deskbar", |s| {
        let u = s.usable_area();
        let f = find_win(s, "Beta").frame?;
        (u.x == 0 && u.width == 1104 && f.x + f.width <= u.width).then_some(f)
    });
    assert_eq!(fb_tr.x + fb_tr.width, 1104, "Beta's right edge stops beside TopRight column");
    assert_eq!((fb_tr.width, fb_tr.height), (beta_size.width, beta_size.height), "Beta keeps its size");
    assert_eq!(find_win(&server, "Alpha").frame.unwrap(), alpha_before_tr, "untouched Alpha must not move on TopRight move");
}

#[test]
fn bottom_row_first_taking_edge_lifts_covered_window_and_shrinks_tall_window() {
    let server = TestServer::with_screens("2560x1600", &[]);
    let mut foot = FloatWindow::open(&server, "Foot", "olo.test.foot", 500, 400);
    let mut tall = FloatWindow::open(&server, "Tall", "olo.test.tall", 420, 750);

    let (id_f, id_t) = wait_until(&server, &mut [&mut foot, &mut tall], "both mapped before Deskbar", |s| {
        let ws = s.list_windows();
        let f = ws.iter().find(|w| w.title == "Foot" && w.frame.is_some())?.id;
        let t = ws.iter().find(|w| w.title == "Tall" && w.frame.is_some())?.id;
        Some((f, t))
    });

    let f_sz = find_win(&server, "Foot").frame.unwrap();
    let t_sz = find_win(&server, "Tall").frame.unwrap();
    assert!(t_sz.height > 770, "Tall frame ({} pt) must exceed 770 pt usable height", t_sz.height);
    server.place(id_f, Frame { x: 60, y: 800 - f_sz.height, width: f_sz.width, height: f_sz.height });
    server.place(id_t, Frame { x: 620, y: 0, width: t_sz.width, height: t_sz.height });
    wait_until(&server, &mut [&mut foot, &mut tall], "positioned at screen bottom", |s| {
        let ff = find_win(s, "Foot").frame?;
        let ft = find_win(s, "Tall").frame?;
        (ff.y + ff.height == 800 && ft.y == 0).then_some(())
    });

    // Bottom row Deskbar appears for the first time and takes the bottom 30 pt edge.
    let _deskbar = FakeLayer::open(&server, Anchor::Bottom | Anchor::Left | Anchor::Right, 30, 1280, 30);

    let (ff_after, ft_after) = wait_until(&server, &mut [&mut foot, &mut tall], "Foot lifted and Tall shrunk", |s| {
        let ff = find_win(s, "Foot").frame?;
        let ft = find_win(s, "Tall").frame?;
        (ff.y + ff.height == 770 && ft.height == 770 && ft.y == 0).then_some((ff, ft))
    });
    assert_eq!(ff_after.height, f_sz.height, "Foot keeps its size");
    assert_eq!(ft_after.y, 0);
    assert_eq!(ft_after.height, 770, "Tall shrinks to fit the 770 pt usable height");
}

#[test]
fn fold_unfold_leaves_window_alone_and_subsequent_move_still_clears() {
    let server = TestServer::with_screens("2560x1600", &[]);
    let mut deskbar = FakeLayer::open(&server, Anchor::Top | Anchor::Right, 0, 172, 200);
    let mut right_win = FloatWindow::open(&server, "RightWin", "olo.test.right", 440, 320);
    let mut left_win = FloatWindow::open(&server, "LeftWin", "olo.test.left", 440, 320);

    let (id_r, id_l) = wait_until(&server, &mut [&mut right_win, &mut left_win], "both mapped", |s| {
        let ws = s.list_windows();
        let r = ws.iter().find(|w| w.title == "RightWin" && w.frame.is_some())?.id;
        let l = ws.iter().find(|w| w.title == "LeftWin" && w.frame.is_some())?.id;
        Some((r, l))
    });
    wait_until(&server, &mut [&mut right_win, &mut left_win], "TopRight active", |s| (s.usable_area().width == 1104).then_some(()));

    // Fold Deskbar at Top Right (`28x26` <= DESKBAR_FOLDED): usable width returns to 1280.
    deskbar.set_place(Anchor::Top | Anchor::Right, 0, 28, 26);
    wait_until(&server, &mut [&mut right_win, &mut left_win], "Deskbar folded", |s| (s.usable_area().width == 1280).then_some(()));

    // Place RightWin under Top Right while Deskbar is folded.
    let r_sz = find_win(&server, "RightWin").frame.unwrap();
    let l_sz = find_win(&server, "LeftWin").frame.unwrap();
    server.place(id_r, Frame { x: 760, y: 40, width: r_sz.width, height: r_sz.height });
    server.place(id_l, Frame { x: 24, y: 36, width: l_sz.width, height: l_sz.height });
    let r_before = wait_until(&server, &mut [&mut right_win, &mut left_win], "placed while folded", |s| {
        let fr = find_win(s, "RightWin").frame?;
        let fl = find_win(s, "LeftWin").frame?;
        (fr.x == 760 && fl.x == 24).then_some(fr)
    });
    assert!(r_before.x + r_before.width > 1108, "RightWin must sit under the TopRight column");

    // Unfold Deskbar back at Top Right: RightWin must stay where the person left it.
    deskbar.set_place(Anchor::Top | Anchor::Right, 0, 172, 200);
    wait_until(&server, &mut [&mut right_win, &mut left_win], "Deskbar unfolded", |s| (s.usable_area().width == 1104).then_some(()));
    assert_eq!(find_win(&server, "RightWin").frame.unwrap(), r_before, "unfolding at TopRight must not shove aside a window placed there while folded");

    // Moving Deskbar to Top Left afterwards still clears covered LeftWin.
    deskbar.set_place(Anchor::Top | Anchor::Left, 0, 172, 200);
    let fl_after = wait_until(&server, &mut [&mut right_win, &mut left_win], "LeftWin moved clear after fold+unfold+move", |s| {
        let u = s.usable_area();
        let f = find_win(s, "LeftWin").frame?;
        (u.x >= 176 && f.x >= u.x).then_some(f)
    });
    assert_eq!(fl_after.x, 176);
    assert_eq!((fl_after.width, fl_after.height), (l_sz.width, l_sz.height));
}

#[test]
fn deskbar_restart_at_same_spot_leaves_covered_window_alone() {
    let server = TestServer::with_screens("2560x1600", &[]);
    let deskbar = FakeLayer::open(&server, Anchor::Top | Anchor::Right, 0, 172, 200);
    let mut win = FloatWindow::open(&server, "UnderBar", "olo.test.under", 440, 320);

    let id = wait_until(&server, &mut [&mut win], "mapped", |s| s.list_windows().into_iter().find(|w| w.title == "UnderBar" && w.frame.is_some()).map(|w| w.id));
    wait_until(&server, &mut [&mut win], "TopRight active", |s| (s.usable_area().width == 1104).then_some(()));

    // Person places UnderBar under Deskbar at Top Right.
    let sz = find_win(&server, "UnderBar").frame.unwrap();
    server.place(id, Frame { x: 760, y: 40, width: sz.width, height: sz.height });
    let before = wait_until(&server, &mut [&mut win], "placed under Deskbar", |s| {
        let f = find_win(s, "UnderBar").frame?;
        (f.x == 760 && f.y == 40).then_some(f)
    });
    assert!(before.x + before.width > 1108, "UnderBar must overlap TopRight Deskbar");

    // Deskbar exits / destroys its layer surface (as on restart or crash), then returns at Top Right.
    deskbar.destroy();
    wait_until(&server, &mut [&mut win], "Deskbar layer gone", |s| (s.usable_area().width == 1280).then_some(()));

    let _deskbar_restarted = FakeLayer::open(&server, Anchor::Top | Anchor::Right, 0, 172, 200);
    wait_until(&server, &mut [&mut win], "Deskbar layer back at TopRight", |s| (s.usable_area().width == 1104).then_some(()));

    assert_eq!(find_win(&server, "UnderBar").frame.unwrap(), before, "Deskbar restarting at the same spot must not move a window placed under it");
}

fn with_server(size: &str, check: impl FnOnce(&TestServer)) {
    check(&TestServer::with_screens(size, &[]));
}

/// A real connector returns with a fresh layer map. Use a second headless
/// output for that case, then reuse it to check for a stale reservation.
#[test]
fn desktop_and_deskbar_return_after_the_last_display_leaves() {
    with_server("2560x1600,2880x1800", |server| {
        server.plug_display("HEADLESS-2", false);
        let mut desktop = FakeLayer::desktop(server);
        let mut bar = FakeLayer::open(server, Anchor::Top | Anchor::Right, 0, 172, 200);
        assert_eq!(desktop.app.layer_configured, Some((1280, 800)));
        assert_eq!(server.usable_area().width, 1104);

        for (leaving, width) in [("HEADLESS-1", 172), ("HEADLESS-2", 144)] {
            server.plug_display(leaving, false);
            bar.queue.roundtrip(&mut bar.app).unwrap();
            desktop.queue.roundtrip(&mut desktop.app).unwrap();
            let Reply::Outputs { outputs } = server.request(&Request::Outputs) else { panic!("missing outputs") };
            let waiting = server.layers();
            desktop.app.layer_configured = None;

            // Keep the old client alive until after the new bar draws.
            server.plug_display("HEADLESS-2", true);
            desktop.queue.roundtrip(&mut desktop.app).unwrap();
            let before = server.usable_area().width;
            let mut replacement = FakeLayer::open(server, Anchor::Top | Anchor::Right, 0, width, 200);
            bar.queue.roundtrip(&mut bar.app).unwrap();
            let layers = server.layers();
            let after = server.usable_area().width;
            use olo_protocol::SyntheticEvent::{Button, Move};
            for x in [640.0, 1400.0] {
                let events = vec![Move { x, y: 100.0 }, Button { button: 0x110, pressed: true }, Button { button: 0x110, pressed: false }];
                assert!(matches!(server.request(&Request::Synthetic { events }), Reply::Ok));
            }
            desktop.queue.roundtrip(&mut desktop.app).unwrap();
            replacement.queue.roundtrip(&mut replacement.app).unwrap();
            let desktop_clicks = std::mem::take(&mut desktop.app.presses);
            let bar_clicks = replacement.app.presses;

            assert!(outputs.is_empty());
            assert_eq!(waiting, ["desktop"]);
            assert_eq!(bar.app.layer_closes, 1);
            assert_eq!(desktop.app.layer_closes, 0);
            assert_eq!(desktop.app.layer_configured, Some((1440, 900)));
            assert_eq!(before, 1440, "the closed bar still reserves space");
            assert_eq!(layers, ["deskbar", "desktop"]);
            assert_eq!(after, 1440 - width as i32 - 4);
            assert_eq!((desktop_clicks, bar_clicks), (1, 1));
            bar.destroy();
            bar = replacement;
        }
    });
}

#[test]
fn a_panel_clears_only_the_edge_it_newly_reserves() {
    with_server("2560x1600", |server| {
        let _bar = FakeLayer::open(server, Anchor::Top | Anchor::Right, 0, 172, 200);
        let _low = FloatWindow::open(server, "Low", "olo.test.low", 400, 300);
        let _side = FloatWindow::open(server, "Side", "olo.test.side", 400, 300);
        let low = find_win(server, "Low");
        let side = find_win(server, "Side");
        let foot = low.frame.unwrap();
        let edge = side.frame.unwrap();
        let foot = Frame { x: 400, y: 800 - foot.height, ..foot };
        let edge = Frame { x: 1280 - edge.width, y: 260, ..edge };
        let place = |id, frame| assert!(matches!(server.request(&Request::Place { id, frame }), Reply::Ok));
        place(low.id, foot);
        place(side.id, edge);
        let frames = || (find_win(server, "Low").frame.unwrap(), find_win(server, "Side").frame.unwrap());
        assert_eq!(frames(), (foot, edge));

        // Each layer commit has made a Wayland round trip before we ask for
        // the frames. Neither window needs a resize to clear the panel.
        let mut panel = FakeLayer::open_layer(server, Layer::Top, "panel", Anchor::Bottom, 80, 600, 80);
        let lifted = Frame { y: foot.y - 80, ..foot };
        assert_eq!(frames(), (lifted, edge));

        // Side is below Deskbar. It clears the strip but stays in the column.
        panel.set_place(Anchor::Right, 80, 80, 600);
        let clear = Frame { x: edge.x - 80, ..edge };
        assert_eq!(frames(), (lifted, clear));
        assert_eq!(server.usable_area().width, 1024);

        panel.destroy();
        assert_eq!(server.usable_area().width, 1104);
        place(side.id, edge);
        let mut panel = FakeLayer::open_layer(server, Layer::Top, "panel", Anchor::Right, 80, 80, 600);
        assert_eq!(server.usable_area().width, 1024);
        assert_eq!(frames(), (lifted, edge), "a restart moved a window left there by hand");

        panel.set_place(Anchor::Right, 96, 96, 600);
        assert_eq!(frames(), (lifted, Frame { x: edge.x - 96, ..edge }));

        panel.set_place(Anchor::Right, 40, 40, 600);
        assert_eq!(frames(), (lifted, Frame { x: edge.x - 96, ..edge }), "a shrink moved a window");
        place(side.id, edge);
        let second = FakeLayer::open_layer(server, Layer::Top, "second", Anchor::Right, 40, 40, 600);
        assert_eq!(frames(), (lifted, clear));
        second.destroy();
        place(side.id, edge);
        let again = FakeLayer::open_layer(server, Layer::Top, "second", Anchor::Right, 40, 40, 600);
        assert_eq!(frames(), (lifted, edge), "the second panel restarted beside the first");
        again.destroy();
        // A different panel can take the same space as the one that quit.
        panel.destroy();
        place(side.id, edge);
        let replacement = FakeLayer::open_layer(server, Layer::Top, "replacement", Anchor::Right, 40, 40, 600);
        assert_eq!(frames(), (lifted, Frame { x: edge.x - 40, ..edge }), "another panel took the edge");
        replacement.destroy();
    });
}

#[test]
fn a_window_opens_between_panels_and_clears_a_returning_one() {
    with_server("2560x1600", |server| {
        let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
        settings.tiling.new_window_place = Some(olo_protocol::NewWindowPlace::Center);
        assert!(matches!(server.request(&Request::SetSettings { settings }), Reply::Ok));
        let first = FakeLayer::open_layer(server, Layer::Top, "panel", Anchor::Right, 80, 80, 600);
        let _window = FloatWindow::open(server, "Side", "olo.test.side", 400, 300);
        let side = find_win(server, "Side");
        let frame = side.frame.unwrap();
        assert_eq!(server.usable_area().width, 1200);
        assert_eq!((frame.x, frame.y), ((1200 - frame.width) / 2, (800 - frame.height) / 2));
        first.destroy();

        // A wider panel now covers the window's right edge.
        let replacement = FakeLayer::open_layer(server, Layer::Top, "replacement", Anchor::Right, 520, 520, 600);
        let clear = Frame { x: 760 - frame.width, ..frame };
        assert_eq!(find_win(server, "Side").frame, Some(clear));
        replacement.destroy();

        // The connector returns at twice the logical size. Move the
        // window to its edge before the same panel starts there.
        server.plug_display("HEADLESS-1", false);
        server.plug_display("HEADLESS-1", true);
        let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
        settings.display.scale = 1.0;
        assert!(matches!(server.request(&Request::SetSettings { settings }), Reply::Ok));
        assert_eq!(server.usable_area().width, 2560);
        let at = Frame { x: 2560 - frame.width, ..frame };
        server.place(side.id, at);
        assert_eq!(find_win(server, "Side").frame, Some(at));
        let _panel = FakeLayer::open_layer(server, Layer::Top, "replacement", Anchor::Right, 520, 520, 600);
        assert_eq!(find_win(server, "Side").frame, Some(Frame { x: at.x - 520, ..at }));
    });
}

#[test]
fn panel_margins_cannot_extend_the_display() {
    with_server("2560x1600", |server| {
        let mut panel = FakeLayer::open_layer(server, Layer::Top, "panel", Anchor::Right, 80, 80, 600);
        let mut widths = Vec::new();
        for margin in [1, i32::MIN, -40] {
            panel.layer.set_margin(0, margin, 0, 0);
            panel.set_place(Anchor::Right, if margin == 1 { i32::MAX } else { 80 }, 80, 600);
            let Reply::UsableAreas { areas } = server.request(&Request::UsableAreas) else { panic!("no areas") };
            widths.push((areas[0].area.width, areas[0].free.unwrap().width));
        }
        assert_eq!(widths, [(0, 0), (1280, 1280), (1240, 1240)]);
    });
}

#[test]
fn opposing_panels_can_leave_no_room_for_windows() {
    with_server("2560x1600", |server| {
        let mut window = FloatWindow::open(server, "Amber", "olo.test.amber", 300, 180);
        let amber = find_win(server, "Amber");
        // The window fits beside either first panel. The second covers it.
        let frame = Frame { x: 864, y: 540, ..amber.frame.unwrap() };
        server.place(amber.id, frame);
        let mut check = |expected: Frame| {
            let Reply::UsableAreas { areas } = server.request(&Request::UsableAreas) else { panic!("no areas") };
            assert_eq!((areas[0].area, areas[0].free), (expected, Some(expected)));
            // Commit any resize the server asked for before checking the frame.
            window.queue.roundtrip(&mut window.app).unwrap();
            window.pump();
            window.queue.roundtrip(&mut window.app).unwrap();
            assert_eq!(find_win(server, "Amber").frame, Some(frame));
        };
        let full = Frame { x: 0, y: 0, width: 1280, height: 800 };
        let right = Frame { x: 800, width: 480, ..full };
        let bottom = Frame { y: 500, height: 300, ..full };
        check(full);
        for (first, second, depth, remaining, empty) in
            [(Anchor::Left, Anchor::Right, 800, right, Frame { width: 0, ..right }), (Anchor::Top, Anchor::Bottom, 500, bottom, Frame { height: 0, ..bottom })]
        {
            let a = FakeLayer::open_layer(server, Layer::Top, "first", first, depth, 80, 80);
            check(remaining);
            let b = FakeLayer::open_layer(server, Layer::Top, "second", second, depth, 80, 80);
            check(empty);
            b.destroy();
            check(remaining);
            a.destroy();
            check(full);
        }
    });
}

#[test]
fn moving_a_display_keeps_windows_left_under_its_panels() {
    with_server("2560x1600,2560x1600", |server| {
        let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
        settings.display.main = Some("HEADLESS-2".into());
        assert!(matches!(server.request(&Request::SetSettings { settings }), Reply::Ok));
        let mut bar = FakeLayer::open_layer(server, Layer::Top, "deskbar", Anchor::Top | Anchor::Left, 0, 172, 200);
        let mut panel = FakeLayer::open_layer(server, Layer::Top, "panel", Anchor::Bottom, 80, 600, 80);
        let _top = FloatWindow::open(server, "Top", "olo.test.top", 400, 300);
        let _low = FloatWindow::open(server, "Low", "olo.test.low", 400, 300);
        let top = find_win(server, "Top");
        let low = find_win(server, "Low");
        let a = Frame { x: 24, y: 40, ..top.frame.unwrap() };
        let b = Frame { x: 400, y: 800 - low.frame.unwrap().height, ..low.frame.unwrap() };
        let on_second = |f: Frame| Frame { x: 1280 + f.x, ..f };
        server.place(top.id, on_second(a));
        server.place(low.id, on_second(b));
        let frames = || (find_win(server, "Top").frame.unwrap(), find_win(server, "Low").frame.unwrap());
        assert_eq!(frames(), (on_second(a), on_second(b)));

        // Neither a change of origin nor a change of scale means
        // Deskbar or the bottom panel has taken a new edge.
        let mut redraw = || {
            bar.set_place(Anchor::Top | Anchor::Left, 0, 172, 200);
            panel.set_place(Anchor::Bottom, 80, 600, 80);
            frames()
        };
        server.plug_display("HEADLESS-1", false);
        let moved = redraw();
        let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
        settings.display.scale = 2.25;
        assert!(matches!(server.request(&Request::SetSettings { settings }), Reply::Ok));
        let scaled = redraw();
        assert!(server.usable_area().height < 720);
        assert_eq!((moved, scaled), ((a, b), (a, b)));
    });
}

#[test]
fn new_windows_open_in_the_middle_of_the_space_between_panels() {
    let mut positions = Vec::new();
    let mut centres = Vec::new();
    for (deskbar, panel, width) in [(true, false, 1104), (false, true, 1200), (true, true, 1024)] {
        let server = TestServer::with_screens("2560x1600", &[]);
        let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
        settings.tiling.new_window_place = Some(olo_protocol::NewWindowPlace::Center);
        assert!(matches!(server.request(&Request::SetSettings { settings }), Reply::Ok));
        let _bar = deskbar.then(|| FakeLayer::open(&server, Anchor::Top | Anchor::Right, 0, 172, 200));
        let _panel = panel.then(|| FakeLayer::open_layer(&server, Layer::Top, "panel", Anchor::Right, 80, 80, 600));
        let area = server.usable_area();
        assert_eq!(area.width, width);
        let _window = FloatWindow::open(&server, "Amber", "olo.test.amber", 400, 300);
        let frame = find_win(&server, "Amber").frame.unwrap();
        positions.push((frame.x, frame.y));
        centres.push((area.x + (width - frame.width) / 2, area.y + (area.height - frame.height) / 2));
    }
    assert_eq!(positions, centres);
}
#[test]
fn pager_moves_a_group_together_and_omits_minimized_windows() {
    use olo_protocol::{
        Event, EventKind,
        deskbar::{Measure, Widget},
    };
    let server = TestServer::start();
    let mut a = FloatWindow::open(&server, "Birch", "map-a", 280, 180);
    let mut b = FloatWindow::open(&server, "Pine", "map-b", 280, 180);
    let mut c = FloatWindow::open(&server, "Ash", "map-c", 280, 180);
    wait_until(&server, &mut [&mut a, &mut b, &mut c], "three windows", |s| (s.list_windows().iter().filter(|w| w.frame.is_some()).count() == 3).then_some(()));
    let (front, back, hidden) = (find_win(&server, "Pine").id, find_win(&server, "Birch").id, find_win(&server, "Ash").id);
    server.ask(Request::Minimize { id: hidden });
    server.ask(Request::GroupWindow { id: front, with: back, index: None });
    wait_until(&server, &mut [&mut a, &mut b], "tabs", |s| find_win(s, "Birch").behind.then_some(()));
    let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
    settings.workspace_count = 3;
    settings.deskbar.widgets = vec![Widget::new(1, Measure::WorkspacePager)];
    server.ask(Request::SetSettings { settings });
    let mut socket = server.ipc();
    socket.send(&Request::SubscribeTo { events: vec![EventKind::WorkspaceMap] }).unwrap();
    assert!(matches!(socket.read().unwrap(), Reply::Ok));
    for source in 0..2 {
        let Reply::Event { event: Event::WorkspaceMapChanged { output, revision, windows } } = socket.read().unwrap() else { panic!("expected group map") };
        assert_eq!(windows.iter().map(|w| (w.id, w.workspace)).collect::<Vec<_>>(), [(front, source)]);
        let action = |window| Request::PagerAction { widget: 1, output: output.clone(), revision, index: source + 1, window: Some(window) };
        assert!(matches!(server.pager_reply(&action(back)), Reply::Error { .. }));
        server.ask(action(front));
        let list = server.list_windows();
        assert_eq!(list.iter().filter(|w| w.workspace == source + 1).count(), 2);
        assert!(list.iter().any(|w| w.id == hidden && w.minimized && w.workspace == 0));
    }
}
