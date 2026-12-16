use std::{
    io::{BufRead, BufReader, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::net::UnixStream,
    },
    time::Instant,
};

use olo_protocol::{Event as OloEvent, EventKind, OutputInfo, Reply, Request};
use smithay::backend::input::TouchSlot;
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    protocol::{wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch},
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1, ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ext_session_lock_v1::ExtSessionLockV1,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1, zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_confined_pointer_v1::ZwpConfinedPointerV1,
    zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{zwp_pointer_gesture_swipe_v1 as swipe, zwp_pointer_gestures_v1::ZwpPointerGesturesV1};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::toplevel_icon::v1::client::{xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, xdg_toplevel_icon_v1::XdgToplevelIconV1};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1::ZxdgOutputManagerV1, zxdg_output_v1};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use super::*;
use crate::{
    input_thread::{Abs, Dev, Ev, Threaded, TouchAt, TouchOf, test_touch_device},
    state::ClientState,
};

use crate::test_panels::{HANG_GUARD, HEIGHT, Rig, WIDTH, isolated, ready};

impl Rig {
    fn add(&mut self, device: &Dev) {
        let (output, capacity) = device.touch_info();
        self.state.touch_screen_added(device.touch_id(), output, capacity);
    }

    fn at(device: &Dev, slot: Option<u32>, fx: f64, fy: f64) -> Ev<TouchAt> {
        Ev { device: device.clone(), time: 1000, data: TouchAt { slot: TouchSlot::from(slot), at: Abs { x: fx, y: fy, fx, fy } } }
    }

    fn down(&mut self, device: &Dev, slot: Option<u32>, fx: f64, fy: f64) {
        self.state.on_touch_down::<Threaded>(device.touch_id(), Self::at(device, slot, fx, fy));
        self.state.touch_frame();
    }

    fn motion(&mut self, device: &Dev, slot: Option<u32>, fx: f64, fy: f64) {
        self.state.on_touch_motion::<Threaded>(device.touch_id(), Self::at(device, slot, fx, fy));
        self.state.touch_frame();
    }

    fn up(&mut self, device: &Dev, slot: Option<u32>) {
        let event = Ev { device: device.clone(), time: 2000, data: TouchOf { slot: TouchSlot::from(slot) } };
        self.state.on_touch_up::<Threaded>(device.touch_id(), event);
        self.state.touch_frame();
    }

    pub(super) fn request_ok(&mut self, request: Request) -> BufReader<UnixStream> {
        let stream = UnixStream::connect(olo_protocol::socket_path().unwrap()).unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut listener = BufReader::new(stream);
        serde_json::to_writer(listener.get_mut(), &request).unwrap();
        listener.get_mut().write_all(b"\n").unwrap();
        let reply = self.read_reply(&mut listener);
        assert!(matches!(reply, Reply::Ok), "{request:?}: {reply:?}");
        listener
    }

    fn read_reply(&mut self, listener: &mut BufReader<UnixStream>) -> Reply {
        let deadline = Instant::now() + HANG_GUARD;
        let mut line = String::new();
        loop {
            self.step();
            match listener.read_line(&mut line) {
                Ok(0) => panic!("the IPC connection closed before its reply"),
                Ok(_) if line.ends_with('\n') => return serde_json::from_str(&line).unwrap(),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("{e}"),
            }
            assert!(Instant::now() < deadline, "hit the IPC reply hang guard");
        }
    }

    fn reported_touch(&mut self, listener: &mut BufReader<UnixStream>) -> [Option<bool>; 2] {
        let Reply::Event { event: OloEvent::OutputsChanged { outputs } } = self.read_reply(listener) else {
            panic!("Preferences' display subscription did not receive the change");
        };
        fn panel(outputs: &[OutputInfo], name: &str) -> Option<bool> {
            outputs.iter().find(|output| output.name == name).expect("the panel stays attached").touch
        }
        [panel(&outputs, "DSI-1"), panel(&outputs, "DSI-2")]
    }
}

#[derive(Debug, PartialEq)]
enum Touch {
    Down(i32),
    Motion(i32),
    Up(i32),
    Cancel,
}

struct SeenOutput {
    wl: wl_output::WlOutput,
    name: String,
    geometry: Option<(i32, i32)>,
    logical: Option<(i32, i32)>,
    // The kit reads both positions at wl_output.done.
    published: Option<((i32, i32), (i32, i32))>,
}

#[derive(Default)]
struct Client {
    locker: Option<ExtSessionLockManagerV1>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    icons: Option<XdgToplevelIconManagerV1>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    layers: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    inhibits: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    wants_touch: bool,
    frame: bool,
    manager: Option<ZxdgDecorationManagerV1>,
    decoration: Option<ZxdgToplevelDecorationV1>,
    touch: Option<wl_touch::WlTouch>,
    pointer: Option<wl_pointer::WlPointer>,
    constraints: Option<ZwpPointerConstraintsV1>,
    gestures: Option<ZwpPointerGesturesV1>,
    swipe: Option<swipe::ZwpPointerGestureSwipeV1>,
    /// The swipe going on (fingers, how far across) and those that ended
    /// (fingers, how far across, whether called off).
    swiping: Option<(u32, f64)>,
    swipes: Vec<(u32, f64, bool)>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    keys: Vec<u32>,
    modifiers: Vec<u32>,
    received: Vec<Touch>,
    touch_frames: usize,
    buttons: Vec<wl_pointer::ButtonState>,
    closes: usize,
    layer_closes: usize,
    synced: usize,
    outputs: std::collections::HashMap<u32, SeenOutput>,
    xdg_outputs: Option<ZxdgOutputManagerV1>,
    /// Draws at the size each configure asks (else always WIDTH x HEIGHT).
    follows: bool,
    asked: Option<(i32, i32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(c: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::GlobalRemove { name } = event {
            c.outputs.remove(&name);
        } else if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "ext_session_lock_manager_v1" => c.locker = Some(registry.bind(name, 1, qh, ())),
                "wl_output" => {
                    let wl = registry.bind(name, version.min(4), qh, name);
                    c.outputs.insert(name, SeenOutput { wl, name: String::new(), geometry: None, logical: None, published: None });
                }
                "zxdg_output_manager_v1" => c.xdg_outputs = Some(registry.bind(name, 3, qh, ())),
                "wl_compositor" => c.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "xdg_toplevel_icon_manager_v1" => c.icons = Some(registry.bind(name, 1, qh, ())),
                "wl_shm" => c.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => c.shell = Some(registry.bind(name, 1, qh, ())),
                "zwlr_layer_shell_v1" => c.layers = Some(registry.bind(name, version.min(4), qh, ())),
                "zwp_keyboard_shortcuts_inhibit_manager_v1" => c.inhibits = Some(registry.bind(name, 1, qh, ())),
                "zxdg_decoration_manager_v1" if c.frame => c.manager = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => c.seat = Some(registry.bind(name, version.min(5), qh, ())),
                "zwp_pointer_constraints_v1" => c.constraints = Some(registry.bind(name, 1, qh, ())),
                "zwp_pointer_gestures_v1" => c.gestures = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for Client {
    fn event(c: &mut Self, _: &wl_output::WlOutput, event: wl_output::Event, global: &u32, _: &Connection, _: &QueueHandle<Self>) {
        let Some(seen) = c.outputs.get_mut(global) else { return };
        match event {
            wl_output::Event::Geometry { x, y, .. } => seen.geometry = Some((x, y)),
            wl_output::Event::Name { name } => seen.name = name,
            wl_output::Event::Done => seen.published = seen.geometry.zip(seen.logical),
            _ => {}
        }
    }
}

delegate_noop!(Client: ignore ZxdgOutputManagerV1);

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, u32> for Client {
    fn event(c: &mut Self, _: &zxdg_output_v1::ZxdgOutputV1, event: zxdg_output_v1::Event, global: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let zxdg_output_v1::Event::LogicalPosition { x, y } = event
            && let Some(seen) = c.outputs.get_mut(global)
        {
            seen.logical = Some((x, y));
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Client {
    fn event(c: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: wayland_client::WEnum::Value(caps) } = event {
            if c.frame && c.keyboard.is_none() && caps.contains(wl_seat::Capability::Keyboard) {
                c.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if c.wants_touch && c.touch.is_none() && caps.contains(wl_seat::Capability::Touch) {
                c.touch = Some(seat.get_touch(qh, ()));
            }
            if !c.wants_touch && c.pointer.is_none() && caps.contains(wl_seat::Capability::Pointer) {
                let pointer = seat.get_pointer(qh, ());
                c.swipe = c.gestures.as_ref().map(|g| g.get_swipe_gesture(&pointer, qh, ()));
                c.pointer = Some(pointer);
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(c: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Enter { keys, .. } => c.keys.extend(keys.as_chunks::<4>().0.iter().copied().map(u32::from_ne_bytes)),
            wl_keyboard::Event::Key { key, .. } => c.keys.push(key),
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => c.modifiers.push(mods_depressed),
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for Client {
    fn event(c: &mut Self, _: &wl_touch::WlTouch, event: wl_touch::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_touch::Event::Down { id, .. } => c.received.push(Touch::Down(id)),
            wl_touch::Event::Motion { id, .. } => c.received.push(Touch::Motion(id)),
            wl_touch::Event::Up { id, .. } => c.received.push(Touch::Up(id)),
            wl_touch::Event::Cancel => c.received.push(Touch::Cancel),
            wl_touch::Event::Frame => c.touch_frames += 1,
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(c: &mut Self, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button { state: wayland_client::WEnum::Value(state), .. } = event {
            c.buttons.push(state);
        }
    }
}

impl Dispatch<swipe::ZwpPointerGestureSwipeV1, ()> for Client {
    fn event(c: &mut Self, _: &swipe::ZwpPointerGestureSwipeV1, event: swipe::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            swipe::Event::Begin { fingers, .. } => c.swiping = Some((fingers, 0.0)),
            swipe::Event::Update { dx, .. } => {
                if let Some((_, across)) = &mut c.swiping {
                    *across += dx;
                }
            }
            swipe::Event::End { cancelled, .. } => {
                let (fingers, across) = c.swiping.take().expect("a swipe ended that never began");
                c.swipes.push((fingers, across, cancelled != 0));
            }
            _ => {}
        }
    }
}

delegate_noop!(Client: ignore ZwpPointerGesturesV1);
delegate_noop!(Client: ignore ZwpPointerConstraintsV1);
delegate_noop!(Client: ignore ZwpConfinedPointerV1);

impl Dispatch<wl_callback::WlCallback, ()> for Client {
    fn event(c: &mut Self, _: &wl_callback::WlCallback, _: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        c.synced += 1;
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(_: &mut Self, shell: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, wl_surface::WlSurface> for Client {
    fn event(c: &mut Self, xdg: &xdg_surface::XdgSurface, event: xdg_surface::Event, surface: &wl_surface::WlSurface, _: &Connection, qh: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            let (w, h) = c.asked.filter(|&(w, h)| c.follows && w > 0 && h > 0).unwrap_or((WIDTH, HEIGHT));
            let file = tempfile::tempfile().unwrap();
            let size = w * h * 4;
            file.set_len(size as u64).unwrap();
            let pool = c.shm.as_ref().unwrap().create_pool(file.as_fd(), size, qh, ());
            let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, qh, ());
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, wl_surface::WlSurface> for Client {
    fn event(c: &mut Self, layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, surface: &wl_surface::WlSurface, _: &Connection, qh: &QueueHandle<Self>) {
        if let zwlr_layer_surface_v1::Event::Closed = event {
            c.layer_closes += 1;
        } else if let zwlr_layer_surface_v1::Event::Configure { serial, width, height } = event {
            layer.ack_configure(serial);
            let (w, h) = if width > 0 && height > 0 { (width as i32, height as i32) } else { (WIDTH, HEIGHT) };
            let file = tempfile::tempfile().unwrap();
            let size = w * h * 4;
            file.set_len(size as u64).unwrap();
            let pool = c.shm.as_ref().unwrap().create_pool(file.as_fd(), size, qh, ());
            let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, qh, ());
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
        }
    }
}

delegate_noop!(Client: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
delegate_noop!(Client: ignore ZwpKeyboardShortcutsInhibitManagerV1);
delegate_noop!(Client: ignore ZwpKeyboardShortcutsInhibitorV1);
delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore ExtSessionLockManagerV1);
delegate_noop!(Client: ignore ExtSessionLockV1);
delegate_noop!(Client: ignore ExtSessionLockSurfaceV1);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore XdgToplevelIconManagerV1);
delegate_noop!(Client: ignore XdgToplevelIconV1);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore ZxdgDecorationManagerV1);
delegate_noop!(Client: ignore ZxdgToplevelDecorationV1);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_surface::WlSurface);

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(c: &mut Self, _: &xdg_toplevel::XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            xdg_toplevel::Event::Close => c.closes += 1,
            xdg_toplevel::Event::Configure { width, height, .. } => c.asked = Some((width, height)),
            _ => {}
        }
    }
}

pub(crate) struct Window {
    connection: Connection,
    queue: EventQueue<Client>,
    client: Client,
    _surface: wl_surface::WlSurface,
    _xdg: xdg_surface::XdgSurface,
    _toplevel: xdg_toplevel::XdgToplevel,
}

impl Window {
    pub(super) fn on_panel(rig: &mut Rig, n: i32, wants_touch: bool) -> Self {
        Self::open(rig, n, wants_touch, false)
    }

    pub(crate) fn framed(rig: &mut Rig, n: i32) -> Self {
        Self::open(rig, n, false, true)
    }

    fn open(rig: &mut Rig, n: i32, wants_touch: bool, frame: bool) -> Self {
        let (server, peer) = UnixStream::pair().unwrap();
        rig.state.display_handle.insert_client(server, std::sync::Arc::new(ClientState::default())).unwrap();
        let connection = Connection::from_socket(peer).unwrap();
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        let mut client = Client { wants_touch, frame, ..Client::default() };
        let _registry = connection.display().get_registry(&qh, ());
        Self::roundtrip(rig, &connection, &mut queue, &mut client);
        Self::roundtrip(rig, &connection, &mut queue, &mut client);
        assert!(client.touch.is_some() == wants_touch && client.pointer.is_some() != wants_touch, "the client bound its Wayland input");
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = client.shell.as_ref().unwrap().get_xdg_surface(&surface, &qh, surface.clone());
        let toplevel = xdg.get_toplevel(&qh, ());
        if frame {
            toplevel.set_title(if n == 0 { "Amber" } else { "Blue" }.into());
            client.decoration = Some(client.manager.as_ref().unwrap().get_toplevel_decoration(&toplevel, &qh, ()));
        }
        let app_id = format!("olo.test.touch-{n}");
        toplevel.set_app_id(app_id.clone());
        surface.commit();
        let mut window = Self { connection, queue, client, _surface: surface, _xdg: xdg, _toplevel: toplevel };
        let deadline = Instant::now() + HANG_GUARD;
        let mapped = loop {
            window.sync(rig);
            if let Some(window) = rig.state.space.elements().find(|w| w.app_id() == app_id && w.content_size().w > 0 && w.content_size().h > 0).cloned() {
                break window;
            }
            assert!(Instant::now() < deadline, "hit the hang guard waiting for the Wayland surface to map");
        };
        // The fixture has two outputs. Further windows share those panels.
        let n = n % 2;
        rig.state.space.map_element(mapped, (n * WIDTH, 0), false);
        let center = (f64::from(n * WIDTH + WIDTH / 2), f64::from(HEIGHT / 2)).into();
        let target = rig.state.surface_under(center);
        assert!(matches!(&target, Some((PointerFocusTarget::WlSurface(_), _))), "the drawn client takes input on panel {n}: {target:?}");
        assert_eq!(rig.state.takes_touch(&target), wants_touch);
        window
    }

    fn roundtrip(rig: &mut Rig, connection: &Connection, queue: &mut EventQueue<Client>, client: &mut Client) {
        let before = client.synced;
        let _callback = connection.display().sync(&queue.handle(), ());
        let deadline = Instant::now() + HANG_GUARD;
        while client.synced == before {
            queue.flush().unwrap();
            rig.step();
            if let Some(guard) = queue.prepare_read()
                && ready(guard.connection_fd().as_raw_fd(), 0)
            {
                guard.read().unwrap();
            }
            queue.dispatch_pending(client).unwrap();
            assert!(Instant::now() < deadline, "hit the Wayland round-trip hang guard");
        }
    }

    fn sync(&mut self, rig: &mut Rig) {
        Self::roundtrip(rig, &self.connection, &mut self.queue, &mut self.client);
    }

    fn take_touch(&mut self, rig: &mut Rig) -> Vec<Touch> {
        self.sync(rig);
        std::mem::take(&mut self.client.received)
    }

    pub(crate) fn go_fullscreen(&mut self, rig: &mut Rig) {
        self._toplevel.set_fullscreen(None);
        self.sync(rig);
    }

    pub(crate) fn confine(&mut self, rig: &mut Rig) -> ZwpConfinedPointerV1 {
        let pointer = self.client.pointer.as_ref().unwrap();
        let fence = self.client.constraints.as_ref().unwrap().confine_pointer(&self._surface, pointer, None, Lifetime::Persistent, &self.queue.handle(), ());
        self.sync(rig);
        fence
    }

    pub(crate) fn title(&mut self, rig: &mut Rig, title: &str) {
        self._toplevel.set_title(title.into());
        self._surface.commit();
        self.sync(rig);
    }

    /// From now on it draws at the size Olo asks, as a real app does.
    pub(super) fn follow_sizes(&mut self, rig: &mut Rig) {
        self.client.follows = true;
        // (Its configure answered, then the buffer it drew taken in.)
        self.sync(rig);
        self.sync(rig);
    }

    pub(super) fn resize(&mut self, rig: &mut Rig, width: i32, height: i32) {
        self._xdg.set_window_geometry(0, 0, width, height);
        self._surface.commit();
        self.sync(rig);
    }

    pub(super) fn closes(&mut self, rig: &mut Rig) -> usize {
        self.sync(rig);
        self.client.closes
    }

    /// The window says it is now `app_id`'s.
    pub(crate) fn app_id(&mut self, rig: &mut Rig, app_id: &str) {
        self._toplevel.set_app_id(app_id.into());
        self._surface.commit();
        self.sync(rig);
    }

    pub(crate) fn accept_close(&mut self, rig: &mut Rig) {
        self.client.decoration.take().unwrap().destroy();
        self._toplevel.destroy();
        self._xdg.destroy();
        self.sync(rig);
    }

    /// It asks for every key, shortcuts too, as a remote desktop's viewer
    /// does (Olo grants it at once).
    pub(crate) fn inhibit_shortcuts(&mut self, rig: &mut Rig) -> ZwpKeyboardShortcutsInhibitorV1 {
        let qh = self.queue.handle();
        let inhibitor = self.client.inhibits.as_ref().expect("the server's shortcuts inhibitor").inhibit_shortcuts(&self._surface, self.client.seat.as_ref().unwrap(), &qh, ());
        self.sync(rig);
        inhibitor
    }

    pub(super) fn take_keys(&mut self, rig: &mut Rig) -> Vec<u32> {
        self.sync(rig);
        assert!(self.client.keyboard.is_some());
        std::mem::take(&mut self.client.keys)
    }

    pub(super) fn take_modifiers(&mut self, rig: &mut Rig) -> Vec<u32> {
        self.sync(rig);
        std::mem::take(&mut self.client.modifiers)
    }

    /// The swipes that reached it and ended: fingers, how far across,
    /// and whether called off.
    pub(super) fn take_swipes(&mut self, rig: &mut Rig) -> Vec<(u32, f64, bool)> {
        self.sync(rig);
        std::mem::take(&mut self.client.swipes)
    }

    pub(super) fn take_buttons(&mut self, rig: &mut Rig) -> Vec<wl_pointer::ButtonState> {
        self.sync(rig);
        std::mem::take(&mut self.client.buttons)
    }
}

/// Whether a layer surface named `namespace` shows on a display.
pub(crate) fn layer_shows(rig: &Rig, namespace: &str) -> bool {
    rig.state.space.outputs().any(|o| layer_map_for_output(o).layers().any(|l| l.namespace() == namespace))
}

/// A layer surface over every window that takes every key, as the login
/// screen's, the palette's and the emoji picker's do (an Overlay layer,
/// the keyboard its own).
pub(crate) struct KeyboardLayer {
    _connection: Connection,
    _queue: EventQueue<Client>,
    _client: Client,
    _surface: wl_surface::WlSurface,
    _layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
}

impl KeyboardLayer {
    /// Shown once it returns.
    pub(crate) fn open(rig: &mut Rig, namespace: &str) -> Self {
        let (server, peer) = UnixStream::pair().unwrap();
        rig.state.display_handle.insert_client(server, std::sync::Arc::new(ClientState::default())).unwrap();
        let connection = Connection::from_socket(peer).unwrap();
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = connection.display().get_registry(&qh, ());
        Window::roundtrip(rig, &connection, &mut queue, &mut client);
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let layer = client.layers.as_ref().expect("the server's layer shell").get_layer_surface(&surface, None, zwlr_layer_shell_v1::Layer::Overlay, namespace.into(), &qh, surface.clone());
        use zwlr_layer_surface_v1::Anchor;
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        surface.commit();
        let deadline = Instant::now() + HANG_GUARD;
        while !layer_shows(rig, namespace) {
            Window::roundtrip(rig, &connection, &mut queue, &mut client);
            assert!(Instant::now() < deadline, "hit the hang guard waiting for the layer to show");
        }
        Self { _connection: connection, _queue: queue, _client: client, _surface: surface, _layer: layer }
    }
}

// Bind the private lock protocol on a socket pair. Exercise the keyboard
// before the locker draws its first buffer, then unlock through the protocol.
fn lock_cycle(rig: &mut Rig, start: impl FnOnce(&mut Rig), locked: impl FnOnce(&mut Rig)) {
    let (server, peer) = UnixStream::pair().unwrap();
    let locker = rig.state.display_handle.insert_client(server, std::sync::Arc::new(ClientState::default())).unwrap();
    rig.state.lock.use_test_locker(locker.id());
    let connection = Connection::from_socket(peer).unwrap();
    let mut queue = connection.new_event_queue();
    let qh = queue.handle();
    let mut client = Client { frame: true, ..Client::default() };
    let _registry = connection.display().get_registry(&qh, ());
    Window::roundtrip(rig, &connection, &mut queue, &mut client);
    Window::roundtrip(rig, &connection, &mut queue, &mut client);
    start(rig);
    let lock = client.locker.as_ref().unwrap().lock(&qh, ());
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let output = &client.outputs.values().next().unwrap().wl;
    let _role = lock.get_lock_surface(&surface, output, &qh, ());
    Window::roundtrip(rig, &connection, &mut queue, &mut client);
    assert!(rig.state.lock.locked());
    client.keys.clear();
    locked(rig);
    for key in [31, 106, 28] {
        // S, Right, Return
        rig.state.press_physical(&[key]);
    }
    Window::roundtrip(rig, &connection, &mut queue, &mut client);
    assert_eq!(client.keys, [31, 31, 106, 106, 28, 28], "the locker missed a press or release");
    lock.unlock_and_destroy();
    Window::roundtrip(rig, &connection, &mut queue, &mut client);
    assert!(!rig.state.lock.locked());
    assert!(rig.state.overview.is_none() && !rig.state.hints.active(), "an overlay survived unlock");
}

/// Locked, with a lock window on every display, as olo-lock covers them:
/// the keyboard goes to the window with the password box. olo-lock puts
/// the box on the first display `olo_protocol::password_displays` lists,
/// which is the main display, or the first that can be seen while the
/// main one is dark. The built-in panel turned down to dark passes the
/// keyboard to the next, and brightened takes it back (typing went to
/// the dark panel while the box was on the monitor: found on a laptop
/// with a monitor, 2026-12-14). A monitor made the main display takes
/// the box and the keyboard (both stayed on the first display, whichever
/// was main).
#[test]
fn the_keyboard_goes_to_the_lock_on_a_display_that_can_be_seen() {
    isolated("input_handler::touch_input_tests::the_keyboard_goes_to_the_lock_on_a_display_that_can_be_seen", || {
        let mut rig = Rig::start();
        rig.state.displays_changed();
        let monitor = rig.attach("DP-1");
        let (server, peer) = UnixStream::pair().unwrap();
        let locker = rig.state.display_handle.insert_client(server, std::sync::Arc::new(ClientState::default())).unwrap();
        rig.state.lock.use_test_locker(locker.id());
        let connection = Connection::from_socket(peer).unwrap();
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        let mut client = Client { frame: true, ..Client::default() };
        let _registry = connection.display().get_registry(&qh, ());
        Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
        Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
        let lock = client.locker.as_ref().unwrap().lock(&qh, ());
        let outputs: Vec<_> = client.outputs.values().map(|o| o.wl.clone()).collect();
        let covers: Vec<_> = outputs
            .iter()
            .map(|wl| {
                let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
                let role = lock.get_lock_surface(&surface, wl, &qh, ());
                (surface, role)
            })
            .collect();
        Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
        assert!(rig.state.lock.locked());
        // Which display's lock window has the keyboard.
        let typed_on = |rig: &Rig| {
            let focus = rig.state.seat.get_keyboard().unwrap().current_focus();
            let Some(crate::focus::KeyboardFocusTarget::Surface(s)) = focus else { return None };
            rig.state.space.outputs().find(|o| rig.state.lock.surface_for(o) == Some(&s)).map(|o| o.name())
        };
        // Where olo-lock puts the password box, from what it is told.
        let box_on = |rig: &Rig| olo_protocol::password_displays(&rig.state.output_infos()).into_iter().next();
        assert_eq!(typed_on(&rig).as_deref(), Some("DSI-1"));
        assert_eq!(box_on(&rig).as_deref(), Some("DSI-1"));
        rig.state.set_brightness(0.0);
        let now = typed_on(&rig);
        assert!(now.is_some() && now.as_deref() != Some("DSI-1"), "the dark panel kept the keyboard: {now:?}");
        assert_eq!(now, box_on(&rig), "the keyboard isn't where the box is");
        rig.state.set_brightness(0.6);
        assert_eq!(typed_on(&rig).as_deref(), Some("DSI-1"));
        let mut settings = rig.state.settings.clone();
        settings.display.main = Some(crate::desktop::display_key(&monitor));
        rig.state.apply_settings(settings);
        assert_eq!(box_on(&rig).as_deref(), Some("DP-1"), "the box isn't on the main display");
        assert_eq!(typed_on(&rig).as_deref(), Some("DP-1"), "the keyboard must follow the box before the first key");
        drop(covers);
        lock.unlock_and_destroy();
        Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
        assert!(!rig.state.lock.locked());
    });
}

/// The login screen has a window on every display, as olo-greeter opens
/// them. The window with the password box asks for the keyboard and the
/// others don't. When the box moves to another display (one made main),
/// that display's window, already shown, asks for the keyboard and has
/// it from then on, before any key is pressed. It used to stay with the
/// window the box had left until a key came (found in review of the
/// greeter's change, 2026-12-15).
#[test]
fn the_keyboard_follows_the_login_screens_password_box_to_another_display() {
    isolated("input_handler::touch_input_tests::the_keyboard_follows_the_login_screens_password_box_to_another_display", || {
        use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as Keyboard};
        // (The rig's two panels, DSI-1 and DSI-2.)
        let mut rig = Rig::start();
        let (server, peer) = UnixStream::pair().unwrap();
        rig.state.display_handle.insert_client(server, std::sync::Arc::new(ClientState::default())).unwrap();
        let connection = Connection::from_socket(peer).unwrap();
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = connection.display().get_registry(&qh, ());
        Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
        Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
        let screens: std::collections::HashMap<String, _> = client
            .outputs
            .values()
            .map(|output| {
                let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
                let layer = client.layers.as_ref().unwrap().get_layer_surface(&surface, Some(&output.wl), zwlr_layer_shell_v1::Layer::Overlay, crate::power::LOGIN_LAYER.into(), &qh, surface.clone());
                layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
                layer.set_keyboard_interactivity(if output.name == "DSI-1" { Keyboard::Exclusive } else { Keyboard::None });
                surface.commit();
                (output.name.clone(), (surface, layer))
            })
            .collect();
        assert_eq!(screens.len(), 2);
        // Each window shows once it has drawn the size it was asked to be.
        let drawn = |rig: &Rig| {
            rig.state.space.outputs().all(|o| {
                layer_map_for_output(o).layers().any(|l| {
                    l.namespace() == crate::power::LOGIN_LAYER
                        && smithay::wayland::compositor::with_states(l.wl_surface(), |s| s.data_map.get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>().is_some_and(|d| d.lock().unwrap().buffer().is_some()))
                })
            })
        };
        let deadline = Instant::now() + HANG_GUARD;
        while !drawn(&rig) {
            Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
            assert!(Instant::now() < deadline, "hit the hang guard waiting for the login screen's windows to show");
        }
        // Which display's login window has the keyboard.
        let typed_on = |rig: &Rig| {
            let focus = rig.state.seat.get_keyboard().unwrap().current_focus();
            let Some(crate::focus::KeyboardFocusTarget::LayerSurface(s)) = focus else { return None };
            rig.state.space.outputs().find(|o| layer_map_for_output(o).layers().any(|l| l.wl_surface() == s.wl_surface())).map(|o| o.name())
        };
        assert_eq!(typed_on(&rig).as_deref(), Some("DSI-1"));

        // The box moves to DSI-2: DSI-1's window lets the keyboard go and
        // DSI-2's asks for it, each with a commit and nothing drawn anew.
        for (name, keyboard) in [("DSI-1", Keyboard::None), ("DSI-2", Keyboard::Exclusive)] {
            let (surface, layer) = &screens[name];
            layer.set_keyboard_interactivity(keyboard);
            surface.commit();
        }
        Window::roundtrip(&mut rig, &connection, &mut queue, &mut client);
        assert_eq!(typed_on(&rig).as_deref(), Some("DSI-2"), "the keyboard stayed behind when the password box moved");
    });
}

fn lock_by_shortcut(rig: &mut Rig, key: u32) {
    rig.state.press_physical(&[29, 125, key]);
    assert!(rig.state.lock.locked(), "the overlay took the Lock shortcut");
}

#[test]
fn screen_lock_keeps_overview_letters_on_the_lock_surface() {
    isolated("input_handler::touch_input_tests::screen_lock_keeps_overview_letters_on_the_lock_surface", || {
        let mut rig = Rig::start();
        let mut amber = Window::framed(&mut rig, 0);
        let mut blue = Window::framed(&mut rig, 1);
        let front = rig.state.space.elements().find(|w| w.title() == "Amber").unwrap().clone();
        let parked = rig.state.space.elements().find(|w| w.title() == "Blue").unwrap().clone();
        rig.state.move_to_workspace(&parked, 1);
        rig.state.focus_window(&front);
        rig.state.open_overview();
        let info = rig.state.overview_info();
        assert!(info.windows.iter().any(|w| w.id == parked.id() && w.letter.as_deref() == Some("S")));
        lock_cycle(
            &mut rig,
            |r| {
                r.request_ok(Request::Lock);
                assert!(r.state.lock.locked());
            },
            |_| {},
        );
        assert!(amber.take_keys(&mut rig).is_empty() && blue.take_keys(&mut rig).is_empty());
        assert_eq!(rig.state.showing(&rig.panels[1]), 0);
        assert_eq!(rig.state.focused_window(), Some(front));
        rig.state.open_overview();
        rig.state.press_physical(&[31]);
        assert_eq!(rig.state.focused_window(), Some(parked));
        // The lock client can also request the cover itself, without IPC.
        lock_cycle(&mut rig, |r| r.state.open_overview(), |r| assert!(r.state.overview.is_none()));
    });
}

#[test]
fn screen_lock_cancels_an_overview_drag_before_release() {
    isolated("input_handler::touch_input_tests::screen_lock_cancels_an_overview_drag_before_release", || {
        let mut rig = Rig::start();
        let _client = Window::framed(&mut rig, 0);
        let window = rig.state.space.elements().next().unwrap().clone();
        lock_cycle(
            &mut rig,
            |r| {
                let state = &mut r.state;
                state.open_overview();
                let info = state.overview_info();
                let from = info.windows[0].frame;
                let to = info.panes.iter().find(|p| p.new && p.output == r.panels[1].name()).unwrap().frame;
                for (frame, press) in [(from, true), (to, false)] {
                    state.warp_pointer(((frame.x + frame.width / 2) as f64, (frame.y + frame.height / 2) as f64).into());
                    state.overview_pointer();
                    if press {
                        assert!(state.overview_button(BTN_LEFT, true));
                    }
                }
                state.lock_screen();
            },
            |r| {
                r.state.pointer_button(BTN_LEFT, super::wl_pointer::ButtonState::Released, InputTime::now());
                assert_eq!(r.state.workspace_of(&window), 0);
                assert_eq!(r.state.display_of(&window).as_ref(), Some(&r.panels[0]));
            },
        );
    });
}

#[test]
fn screen_lock_cancels_pending_hints_and_honours_the_lock_binding() {
    isolated("input_handler::touch_input_tests::screen_lock_cancels_pending_hints_and_honours_the_lock_binding", || {
        let mut rig = Rig::start();
        let _windows = [Window::framed(&mut rig, 0), Window::framed(&mut rig, 1)];
        rig.state.settings.keyboard.hints = true;
        lock_cycle(
            &mut rig,
            |r| {
                r.state.toggle_hints();
                assert!(r.state.hints.active());
                r.state.lock_screen();
                assert!(!r.state.hints.active(), "still fetching hints under the lock");
            },
            |r| assert!(!r.state.hints.active()),
        );
        lock_cycle(
            &mut rig,
            |r| {
                r.state.toggle_hints();
                let deadline = Instant::now() + HANG_GUARD;
                while r.state.hints.showing().is_empty() {
                    r.step();
                    assert!(Instant::now() < deadline, "waiting for the other window's hint");
                }
                lock_by_shortcut(r, 16);
            },
            |r| assert!(!r.state.hints.active()),
        );
    });
}

#[test]
fn screen_lock_shortcut_works_in_overview() {
    isolated("input_handler::touch_input_tests::screen_lock_shortcut_works_in_overview", || {
        let mut rig = Rig::start();
        for key in [16, 38] {
            if key == 38 {
                rig.state.keymap.set_bindings(vec![("Ctrl+Cmd+L".parse().unwrap(), olo_protocol::Shortcut::Lock)]);
            }
            lock_cycle(
                &mut rig,
                |r| {
                    r.state.open_overview();
                    assert!(r.state.overview_info().shown);
                    lock_by_shortcut(r, key);
                },
                |r| assert!(r.state.overview.is_none()),
            );
        }
    });
}

/// A dock can reconnect between Deskbar binding the output and asking
/// for its bar. The connector name is the same on both sides of the gap.
#[test]
fn a_late_bar_for_a_disconnected_output_closes_and_can_reopen() {
    isolated("input_handler::touch_input_tests::a_late_bar_for_a_disconnected_output_closes_and_can_reopen", || {
        let mut rig = Rig::start();
        let mut window = Window::framed(&mut rig, 0);
        let open = |w: &Window| {
            let qh = w.queue.handle();
            let output = w.client.outputs.values().find(|o| o.name == "DP-1").unwrap();
            let surface = w.client.compositor.as_ref().unwrap().create_surface(&qh, ());
            let layer = w.client.layers.as_ref().unwrap().get_layer_surface(&surface, Some(&output.wl), zwlr_layer_shell_v1::Layer::Top, "deskbar".into(), &qh, surface.clone());
            layer.set_size(172, 200);
            surface.commit();
            (surface, layer)
        };
        let mut results = Vec::new();
        for held in [false, true] {
            let old = rig.attach("DP-1");
            window.sync(&mut rig);
            window.sync(&mut rig);
            rig.detach("DP-1");
            let _keep_alive = held.then_some(old);
            let new = rig.attach("DP-1");

            // The request is already on its way when global_remove arrives.
            let before = window.client.layer_closes;
            let (surface, layer) = open(&window);
            window.sync(&mut rig);
            results.push((window.client.layer_closes - before, layer_shows(&rig, "deskbar")));
            layer.destroy();
            surface.destroy();
            window.sync(&mut rig);

            let (surface, layer) = open(&window);
            window.sync(&mut rig);
            assert!(layer_map_for_output(&new).layers().any(|l| l.namespace() == "deskbar"));
            layer.destroy();
            surface.destroy();
            window.sync(&mut rig);
            rig.detach("DP-1");
        }
        assert_eq!(results, [(1, false), (1, false)], "close once without placing a second bar on the main display");
    });
}

#[test]
fn clients_learn_where_a_display_moves_to() {
    isolated("input_handler::touch_input_tests::clients_learn_where_a_display_moves_to", || {
        let mut rig = Rig::start();
        let mut window = Window::framed(&mut rig, 0);
        let manager = window.client.xdg_outputs.as_ref().unwrap();
        for (&global, seen) in &window.client.outputs {
            manager.get_xdg_output(&seen.wl, &window.queue.handle(), global);
        }
        let check = |window: &mut Window, rig: &mut Rig| {
            window.sync(rig);
            for panel in &rig.panels {
                let name = panel.name();
                let at: (i32, i32) = rig.state.space.output_geometry(panel).unwrap().loc.into();
                let seen = window.client.outputs.values().find(|o| o.name == name).unwrap();
                assert_eq!(seen.published, Some((at, at)), "{name} geometry and logical position at wl_output.done");
            }
        };
        check(&mut window, &mut rig);
        rig.state.configure_output("DSI-2", olo_protocol::OutputConfig { position: Some((-WIDTH, 0)), ..Default::default() }).unwrap();
        assert_ne!(rig.state.space.output_geometry(&rig.panels[0]).unwrap().loc.x, 0);
        check(&mut window, &mut rig);
    });
}

#[test]
fn overview_wakes_the_display_showing_a_parked_window() {
    use wayland_client::Proxy;

    isolated("input_handler::touch_input_tests::overview_wakes_the_display_showing_a_parked_window", || {
        let mut rig = Rig::start();
        // A wallpaper load finishing during pre_repaint can wake both
        // panels independently of the client's commit. Use a plain desk.
        rig.state.settings.wallpaper = None;
        let mut client = Window::framed(&mut rig, 1);
        let window = rig.state.space.elements().next().unwrap().clone();
        rig.state.move_to_workspace(&window, 1);
        client.sync(&mut rig);
        let damage = |rig: &mut Rig, client: &mut Window| {
            rig.state.backend_data.woken.clear();
            client._surface.damage(0, 0, 1, 1);
            client._surface.commit();
            client.sync(rig);
            std::mem::take(&mut rig.state.backend_data.woken)
        };
        assert!(damage(&mut rig, &mut client).is_empty(), "a hidden window woke a display");
        rig.state.open_overview();
        assert_eq!(rig.state.overview_info().windows[0].output, rig.panels[1].name());
        client.sync(&mut rig);
        assert_eq!(damage(&mut rig, &mut client), [rig.panels[1].name()].into());

        // Even without damage, the next frame must reach the client.
        rig.state.backend_data.woken.clear();
        let frame = client._surface.frame(&client.queue.handle(), ());
        client._surface.commit();
        client.sync(&mut rig);
        assert_eq!(rig.state.backend_data.woken, [rig.panels[1].name()].into());
        rig.state.pre_repaint(&rig.panels[1], rig.state.clock.now());
        client.sync(&mut rig);
        assert!(!frame.is_alive(), "the parked window missed its frame");
        // A surface without a window has no display to narrow the wake to.
        let unknown = client.client.compositor.as_ref().unwrap().create_surface(&client.queue.handle(), ());
        rig.state.backend_data.woken.clear();
        unknown.commit();
        client.sync(&mut rig);
        assert_eq!(rig.state.backend_data.woken, rig.panels.iter().map(|p| p.name()).collect());

        rig.state.plug_display("DSI-2", false).unwrap();
        assert_eq!(rig.state.overview_info().windows[0].output, rig.panels[0].name());
        assert_eq!(damage(&mut rig, &mut client), [rig.panels[0].name()].into());
    });
}

#[test]
fn each_panel_owns_its_touch_switch_and_pointer_gesture() {
    isolated("input_handler::touch_input_tests::each_panel_owns_its_touch_switch_and_pointer_gesture", || {
        let mut rig = Rig::start();
        let left = test_touch_device(1, "left", "DSI-1");
        let right = test_touch_device(2, "right", "DSI-2");
        let mut watcher = rig.request_ok(Request::SubscribeTo { events: vec![EventKind::Outputs] });
        rig.add(&left);
        assert_eq!(rig.reported_touch(&mut watcher), [Some(true), None]);
        rig.add(&right);
        assert_eq!(rig.reported_touch(&mut watcher), [Some(true), Some(true)]);

        rig.down(&left, Some(0), 0.25, 0.25);
        let first = rig.state.pointer.current_location();
        assert_eq!(first.x, f64::from(WIDTH) / 4.0);
        rig.down(&right, Some(0), 0.25, 0.25);
        rig.motion(&right, Some(0), 0.55, 0.25);
        rig.up(&right, Some(0));
        rig.motion(&left, Some(0), 0.50, 0.25);
        assert_eq!(rig.state.pointer.current_location().x, f64::from(WIDTH) / 2.0);
        assert!(rig.state.pointer.is_grabbed(), "the first panel can still drag");
        rig.up(&left, Some(0));
        assert!(!rig.state.pointer.is_grabbed());

        rig.state.settings.display.config_mut("DSI-2", "DSI-2").touch = Some(false);
        let before = rig.state.pointer.current_location();
        rig.down(&right, None, 0.25, 0.25);
        rig.up(&right, None);
        assert_eq!(rig.state.pointer.current_location(), before);
        rig.down(&left, None, 0.25, 0.25);
        rig.up(&left, None);
        assert_eq!(rig.state.pointer.current_location(), first);

        rig.state.settings.display.config_mut("DSI-2", "DSI-2").touch = Some(true);
        let mut pointer = Window::on_panel(&mut rig, 1, false);
        use wl_pointer::ButtonState::{Pressed, Released};
        rig.down(&right, None, 0.25, 0.25);
        assert_eq!(rig.state.pointer.current_location().x, f64::from(WIDTH) * 1.25);
        rig.motion(&right, None, 0.50, 0.25);
        assert!(rig.state.pointer.is_grabbed());
        assert_eq!(pointer.take_buttons(&mut rig), [Pressed]);
        rig.state.touch_screen_removed(right.touch_id());
        assert_eq!(rig.reported_touch(&mut watcher), [Some(true), None]);
        assert!(!rig.state.pointer.is_grabbed(), "removing the panel releases the held drag");
        assert_eq!(pointer.take_buttons(&mut rig), [Released]);
        rig.add(&right);
        assert_eq!(rig.reported_touch(&mut watcher), [Some(true), Some(true)]);
        rig.up(&right, None);
        rig.down(&right, None, 0.25, 0.25);
        rig.state.touch_screen_removed(right.touch_id());
        assert_eq!(rig.reported_touch(&mut watcher), [Some(true), None]);
        assert!(pointer.take_buttons(&mut rig).is_empty(), "unplugging a resting finger cannot make a tap");
        rig.add(&right);
        assert_eq!(rig.reported_touch(&mut watcher), [Some(true), Some(true)]);
        rig.down(&right, None, 0.25, 0.25);
        rig.up(&right, None);
        assert_eq!(pointer.take_buttons(&mut rig), [Pressed, Released]);
        assert_eq!(rig.state.pointer.current_location().x, f64::from(WIDTH) * 1.25);

        rig.down(&right, Some(0), 0.30, 0.25);
        let on_right = rig.state.pointer.current_location();
        rig.state.space.unmap_output(&rig.panels[1]);
        rig.state.refresh_touch_outputs();
        rig.motion(&right, Some(0), 0.50, 0.25);
        rig.up(&right, Some(0));
        assert_eq!(rig.state.pointer.current_location(), on_right, "a held contact never jumps to the fallback display");
    });
}

#[test]
fn native_touch_survives_the_other_panels_pointer_and_cancels_after_a_frame() {
    isolated("input_handler::touch_input_tests::native_touch_survives_the_other_panels_pointer_and_cancels_after_a_frame", || {
        let mut rig = Rig::start();
        let left = test_touch_device(1, "left", "DSI-1");
        let right = test_touch_device(2, "right", "DSI-2");
        rig.add(&left);
        rig.add(&right);
        let mut window = Window::on_panel(&mut rig, 1, true);
        for slot in [Some(0), None] {
            rig.down(&right, slot, 0.5, 0.5);
            let [Touch::Down(id)] = window.take_touch(&mut rig)[..] else { panic!("the right panel did not report a native down") };
            rig.down(&left, slot, 0.25, 0.25);
            rig.motion(&right, slot, 0.6, 0.5);
            rig.up(&right, slot);
            assert_eq!(window.take_touch(&mut rig), [Touch::Motion(id), Touch::Up(id)]);
            rig.up(&left, slot);

            rig.down(&left, slot, 0.25, 0.25);
            rig.down(&right, slot, 0.5, 0.5);
            assert!(matches!(&window.take_touch(&mut rig)[..], [Touch::Down(_)]), "the right panel receives a native down while the left panel owns the pointer");
            rig.state.touch_screen_removed(right.touch_id());
            assert_eq!(window.take_touch(&mut rig), [Touch::Cancel], "a contact in an already delivered frame is cancelled");
            rig.up(&left, slot);
            rig.add(&right);
        }
    });
}

#[test]
fn native_contacts_on_two_panels_get_distinct_ids_even_without_slots() {
    isolated("input_handler::touch_input_tests::native_contacts_on_two_panels_get_distinct_ids_even_without_slots", || {
        let mut rig = Rig::start();
        let left = test_touch_device(1, "left", "DSI-1");
        let right = test_touch_device(2, "right", "DSI-2");
        rig.add(&left);
        rig.add(&right);
        let mut a = Window::on_panel(&mut rig, 0, true);
        let mut b = Window::on_panel(&mut rig, 1, true);
        for (first, second) in [(None, None), (Some(64), Some(0))] {
            rig.down(&left, first, 0.5, 0.5);
            rig.down(&right, second, 0.5, 0.5);
            let [Touch::Down(one)] = a.take_touch(&mut rig)[..] else { panic!("the left client has one contact") };
            let [Touch::Down(two)] = b.take_touch(&mut rig)[..] else { panic!("the right client has one contact") };
            assert_ne!(one, two);
            let frames = [a.client.touch_frames, b.client.touch_frames];
            rig.up(&left, first);
            rig.up(&right, second);
            assert_eq!(a.take_touch(&mut rig), [Touch::Up(one)]);
            assert_eq!(b.take_touch(&mut rig), [Touch::Up(two)]);
            assert_eq!([a.client.touch_frames, b.client.touch_frames], frames.map(|n| n + 1));
        }
    });
}

#[path = "lid_tests.rs"]
mod lid_tests;

#[path = "roster_tests.rs"]
mod roster_tests;

#[path = "icon_tests.rs"]
mod icon_tests;
