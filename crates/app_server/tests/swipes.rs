//! Touchpad swipes on a headless app_server, made as agents make them
//! (`SyntheticEvent::SwipeBegin`, `SwipeMove`, `SwipeEnd` and `Swipe`):
//! a workspace follows the fingers and settles on the nearer one, three
//! fingers up and down open and close the Overview and, the other way
//! round, the app Overview, a flick goes as far as a long swipe, natural
//! swiping off turns the workspaces round,
//! the window under the pointer gets every swipe app_server doesn't use,
//! as Preferences ▸ Touchpad & Mouse sets it, and a swipe gives way to a
//! click or a finger on the touch screen.

#[path = "../../../tools/dev/test_dir.rs"]
pub mod test_dir;

mod headless;
use headless::{Server, pump_until};

use std::{
    fs::File,
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    time::Instant,
};

use olo_protocol::{Frame, ImageFormat, Reply, Request, SyntheticEvent as S, TouchPhase, WindowId};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop,
    protocol::{wl_buffer, wl_callback, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch},
};
use wayland_protocols::{
    wp::pointer_gestures::zv1::client::{zwp_pointer_gesture_swipe_v1 as swipe, zwp_pointer_gestures_v1 as gestures},
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};

/// Each workspace's colour as app_server's settings have it by default
/// (`Settings::workspace_colors`), the first two.
const FIRST: [u8; 3] = [51, 102, 152];
const SECOND: [u8; 3] = [0, 128, 128];

/// The test window's content, white, in points.
const SIZE: (i32, i32) = (160, 120);

/// The left mouse button (evdev's `BTN_LEFT`).
const LEFT: u32 = 0x110;

impl Server {
    /// Fingers on the touchpad, as one batch (IPC requests are made in
    /// order, so what's asked next sees what they did).
    fn swipe(&self, events: Vec<S>) {
        self.ask(Request::Synthetic { events });
    }

    fn workspace(&self) -> u32 {
        let Reply::Workspaces { current, .. } = self.request(&Request::Workspaces) else { panic!("no workspaces") };
        current
    }

    fn overview_shown(&self) -> bool {
        self.overview().0
    }

    /// Whether an overview is out, and the app it's of if it's the app
    /// Overview.
    fn overview(&self) -> (bool, Option<String>) {
        let Reply::Overview { overview } = self.request(&Request::Overview { show: None, app: None }) else { panic!("no overview") };
        (overview.shown, overview.app)
    }

    fn scale(&self) -> f64 {
        let Reply::Outputs { outputs } = self.request(&Request::Outputs) else { panic!("no outputs") };
        outputs.first().expect("a display").scale
    }

    /// Window `id`'s content, in points.
    fn content(&self, id: WindowId) -> Frame {
        let Reply::Windows { windows } = self.request(&Request::ListWindows) else { panic!("no windows") };
        windows.into_iter().find(|w| w.id == id).and_then(|w| w.content).expect("the window's content")
    }

    /// The display's size in points.
    fn screen(&self) -> (f64, f64) {
        let Reply::Outputs { outputs } = self.request(&Request::Outputs) else { panic!("no outputs") };
        let output = outputs.first().expect("a display");
        let mode = output.current_mode.as_ref().expect("the display's mode");
        (f64::from(mode.width) / output.scale, f64::from(mode.height) / output.scale)
    }

    /// Window `id` put in the middle of the display, its size kept.
    fn centre(&self, id: WindowId) {
        let Reply::Windows { windows } = self.request(&Request::ListWindows) else { panic!("no windows") };
        let frame = windows.into_iter().find(|w| w.id == id).and_then(|w| w.frame).expect("the window's frame");
        let (w, h) = self.screen();
        self.ask(Request::Place { id, frame: Frame { x: (w as i32 - frame.width) / 2, y: (h as i32 - frame.height) / 2, ..frame } });
    }

    fn id(&self, app_id: &str) -> WindowId {
        let Reply::Windows { windows } = self.request(&Request::ListWindows) else { panic!("no windows") };
        windows.into_iter().find(|w| w.app_id == app_id).unwrap_or_else(|| panic!("no window {app_id}")).id
    }

    fn set_workspace_swipe(&self, fingers: u8) {
        self.touchpad(|t| t.workspace_swipe = Some(fingers));
    }

    fn touchpad(&self, f: impl FnOnce(&mut olo_protocol::TouchpadSettings)) {
        let Reply::Settings { mut settings } = self.request(&Request::GetSettings) else { panic!("no settings") };
        f(&mut settings.touchpad);
        self.ask(Request::SetSettings { settings });
    }

    /// The screen as it is drawn now.
    fn shot(&self) -> Shot {
        let path = self.dir.path().join("shot.rgba");
        self.ask(Request::Screenshot { path: path.to_string_lossy().into_owned(), output: None, window: None, border: true, pointer: false, format: ImageFormat::Rgba, as_shown: false });
        let bytes = std::fs::read(&path).unwrap();
        let (w, h) = (u32::from_le_bytes(bytes[0..4].try_into().unwrap()), u32::from_le_bytes(bytes[4..8].try_into().unwrap()));
        Shot { w, h, rgba: bytes[8..].to_vec(), scale: self.scale() }
    }
}

struct Shot {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    scale: f64,
}

impl Shot {
    /// The colour at (`x`, `y`) points.
    fn at(&self, x: f64, y: f64) -> [u8; 3] {
        let (px, py) = ((x * self.scale) as u32, (y * self.scale) as u32);
        assert!(px < self.w && py < self.h, "({x}, {y}) is off the {}x{} screen at {}", self.w, self.h, self.scale);
        let i = ((py * self.w + px) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }
}

/// A Wayland client with a white window, its pointer and its swipes.
#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    gestures: Option<gestures::ZwpPointerGesturesV1>,
    configured: bool,
    synced: usize,
    /// The swipe going on: its fingers and how far they went.
    swiping: Option<(u32, f64)>,
    /// The swipes that reached the window, ended: fingers, how far
    /// across, whether called off.
    swipes: Vec<(u32, f64, bool)>,
    /// Whether the seat has a touch screen.
    touch_screen: bool,
    /// Whether the pointer is on the window, and the button presses and
    /// releases that reached it.
    pointer_on: bool,
    buttons: usize,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(c: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => c.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_shm" => c.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => c.wm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => c.seat = Some(registry.bind(name, version.min(5), qh, ())),
                "zwp_pointer_gestures_v1" => c.gestures = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(_: &mut Self, wm: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(c: &mut Self, xdg: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            c.configured = true;
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Client {
    fn event(c: &mut Self, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            c.synced += 1;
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

delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_touch::WlTouch);

impl Dispatch<wl_seat::WlSeat, ()> for Client {
    fn event(c: &mut Self, _: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            c.touch_screen = caps.contains(wl_seat::Capability::Touch);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(c: &mut Self, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter { .. } => c.pointer_on = true,
            wl_pointer::Event::Leave { .. } => c.pointer_on = false,
            wl_pointer::Event::Button { .. } => c.buttons += 1,
            _ => {}
        }
    }
}
delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(Client: ignore gestures::ZwpPointerGesturesV1);

struct App {
    deadline: Instant,
    conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
    _pool: (File, wl_shm_pool::WlShmPool),
    _window: (wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel),
    _swipe: swipe::ZwpPointerGestureSwipeV1,
    _touch: Option<wl_touch::WlTouch>,
}

impl App {
    /// A white window of [`SIZE`], `app_id`, that hears its swipes.
    fn open(server: &Server, app_id: &str) -> Self {
        let conn = Connection::from_socket(UnixStream::connect(&server.wayland).expect("connect")).expect("wayland connection");
        let mut queue = conn.new_event_queue::<Client>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut client = Client::default();
        let _registered = conn.display().sync(&qh, ());
        pump_until(server.deadline, &mut queue, &mut client, "the Wayland registry round trip", |c| c.synced == 1);
        assert!(client.compositor.is_some() && client.shm.is_some() && client.wm.is_some() && client.seat.is_some(), "the server's required Wayland globals");
        let gestures = client.gestures.as_ref().expect("app_server offers pointer gestures");
        let pointer = client.seat.as_ref().unwrap().get_pointer(&qh, ());
        let swipes = gestures.get_swipe_gesture(&pointer, &qh, ());
        let scale = server.scale() as i32;
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = client.wm.as_ref().unwrap().get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_app_id(app_id.into());
        surface.set_buffer_scale(scale);
        surface.commit();
        pump_until(server.deadline, &mut queue, &mut client, "the first configure", |c| c.configured);
        let (w, h) = (SIZE.0 * scale, SIZE.1 * scale);
        let file = tempfile::tempfile_in(server.dir.path()).expect("a file for the window's buffer");
        file.write_all_at(&vec![255; (w * h * 4) as usize], 0).unwrap();
        let pool = client.shm.as_ref().unwrap().create_pool(file.as_fd(), w * h * 4, &qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, &qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        buffer.destroy();
        let mut app = App { deadline: server.deadline, conn, queue, client, _pool: (file, pool), _window: (surface, xdg, toplevel), _swipe: swipes, _touch: None };
        app.sync();
        app
    }

    /// Touches asked for, as a program that takes them (Chrome, GTK)
    /// does: a finger on it is its own, and app_server grabs the touch
    /// screen while one is down.
    fn take_touch(&mut self) {
        pump_until(self.deadline, &mut self.queue, &mut self.client, "the seat's touch screen", |c| c.touch_screen);
        self._touch = Some(self.client.seat.as_ref().unwrap().get_touch(&self.queue.handle(), ()));
        self.sync();
    }

    /// Waits for the pointer to be on the window: a display that slides
    /// takes it from its windows until it rests. (What app_server did for
    /// the requests before has reached the window by the round trip.)
    fn pointer_on(&mut self) {
        self.sync();
        pump_until(self.deadline, &mut self.queue, &mut self.client, "the pointer on the window as its workspace rests", |c| c.pointer_on);
    }

    /// The pointer's button presses and releases that have reached the
    /// window since this was last asked.
    fn buttons(&mut self) -> usize {
        self.sync();
        std::mem::take(&mut self.client.buttons)
    }

    /// A round trip: every event app_server has sent is in.
    fn sync(&mut self) {
        let before = self.client.synced;
        let _cb = self.conn.display().sync(&self.queue.handle(), ());
        pump_until(self.deadline, &mut self.queue, &mut self.client, "a round trip", |c| c.synced > before);
    }

    /// The swipes that have reached the window since this was last asked.
    fn swipes(&mut self) -> Vec<(u32, f64, bool)> {
        self.sync();
        std::mem::take(&mut self.client.swipes)
    }
}

const WHITE: [u8; 3] = [255, 255, 255];

/// How far the fingers go to slide a whole workspace across, on any
/// display (app_server's `swipe::WORKSPACE_TRAVEL`).
const TRAVEL: f64 = 400.0;

/// Four fingers (Preferences' default for workspaces) moved `dx` to the
/// side and held there.
fn held(dx: f64) -> Vec<S> {
    vec![S::SwipeBegin { fingers: 4 }, S::SwipeMove { dx, dy: 0.0, ms: None }]
}

/// The fingers lifting, slowly (as they would after resting).
fn lift() -> S {
    S::SwipeEnd { cancelled: false, ms: None }
}

/// A swipe of `fingers` going `dx`, `dy` in all in 32 ms, a touchpad's
/// report every 8 ms, lifted `rest` ms after the last.
fn quick(fingers: u32, dx: f64, dy: f64, rest: u32) -> Vec<S> {
    let mut events = vec![S::SwipeBegin { fingers }];
    events.extend((0..4).map(|_| S::SwipeMove { dx: dx / 4.0, dy: dy / 4.0, ms: Some(8) }));
    events.push(S::SwipeEnd { cancelled: false, ms: Some(rest) });
    events
}

/// The workspace showing slides with the fingers, the one beside it coming
/// in with its own colour and windows, and when they lift it settles on
/// the nearer of the two: back where it was from a quarter of the way,
/// the next one from three quarters, but back where it was if the swipe
/// is called off; the one before for fingers to the right; and no
/// further than the last. A slide drawn from the wrong side, a window
/// left behind while its workspace slides, a switch made at less than
/// half, a called-off swipe that switched all the same or one past the
/// last workspace would fail here.
#[test]
fn a_workspace_follows_the_fingers_and_settles_on_the_nearer_one() {
    let server = Server::start();
    let mut app = App::open(&server, "olo.test.swipe");
    let id = server.id("olo.test.swipe");
    server.centre(id);
    app.sync();
    let (wide, _) = server.screen();
    let c = server.content(id);
    let (cx, cy) = (f64::from(c.x) + f64::from(c.width) / 2.0, f64::from(c.y) + f64::from(c.height) / 2.0);
    let before = server.shot();
    assert_eq!(before.at(cx, cy), WHITE, "the window shows before the swipe");
    assert_eq!(before.at(wide - 40.0, cy), FIRST);

    // A quarter of the way to the next workspace, held: a quarter of the
    // display, however wide.
    let quarter = wide / 4.0;
    server.swipe(held(-TRAVEL / 4.0));
    let mid = server.shot();
    assert_eq!(mid.at(cx - quarter, cy), WHITE, "the window moved with the fingers");
    assert_eq!(mid.at(f64::from(c.x + c.width) - 10.0, cy), FIRST, "nothing is left where the window was");
    assert_eq!(mid.at(wide - quarter - 20.0, cy), FIRST, "the workspace showing reaches to where the fingers took it");
    assert_eq!(mid.at(wide - quarter + 20.0, cy), SECOND, "the next workspace comes in beside it");
    assert!(app.swipes().is_empty(), "the window was sent a swipe app_server kept");

    // Let go short of half: back where it was.
    server.swipe(vec![lift()]);
    assert_eq!(server.workspace(), 0);

    // Past half: the next one.
    server.swipe(held(-0.75 * TRAVEL));
    assert_eq!(server.workspace(), 0, "nothing switches while the fingers are down");
    server.swipe(vec![lift()]);
    assert_eq!(server.workspace(), 1);

    // Past half and called off (an agent's): back where it was, flicked
    // or not.
    let mut flicked = held(-0.75 * TRAVEL);
    flicked.push(S::SwipeMove { dx: -20.0, dy: 0.0, ms: Some(8) });
    server.swipe(flicked);
    server.swipe(vec![S::SwipeEnd { cancelled: true, ms: Some(8) }]);
    assert_eq!(server.workspace(), 1, "a swipe called off switched the workspace");

    // To the right: the one before.
    server.swipe(vec![S::Swipe { fingers: 4, dx: 0.75 * TRAVEL, dy: 0.0 }]);
    assert_eq!(server.workspace(), 0);

    // From the last of the four, as far as the fingers go: it stays.
    server.ask(Request::SwitchWorkspace { index: 3, output: None });
    server.swipe(vec![S::Swipe { fingers: 4, dx: -2.0 * TRAVEL, dy: 0.0 }]);
    assert_eq!(server.workspace(), 3);
    assert!(app.swipes().is_empty());
}

/// Three fingers up bring the Overview out as they go, and it stays out
/// when they lift past half way; down put it away. Not far enough, or
/// called off, it goes back as it was. An Overview that opened only on
/// lift, stayed open from a short swipe or a called-off one, or ignored
/// the swipe down would fail here.
#[test]
fn three_fingers_up_open_the_overview_and_down_close_it() {
    let server = Server::start();
    let up = |by: f64| vec![S::SwipeBegin { fingers: 3 }, S::SwipeMove { dx: 0.0, dy: -by, ms: None }];
    server.swipe(up(60.0));
    assert!(server.overview_shown(), "the Overview comes out with the fingers");
    server.swipe(vec![lift()]);
    assert!(!server.overview_shown(), "a short swipe up leaves the Overview away");

    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: -300.0 }]);
    assert!(server.overview_shown());
    // (Up again with it out: nothing.)
    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: -300.0 }]);
    assert!(server.overview_shown());

    server.swipe(vec![S::SwipeBegin { fingers: 3 }, S::SwipeMove { dx: 0.0, dy: 60.0, ms: None }, lift()]);
    assert!(server.overview_shown(), "a short swipe down leaves it out");
    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: 300.0 }]);
    assert!(!server.overview_shown());

    // Called off past half (an agent's): away as it was.
    server.swipe(vec![S::SwipeBegin { fingers: 3 }, S::SwipeMove { dx: 0.0, dy: -300.0, ms: None }]);
    assert!(server.overview_shown());
    server.swipe(vec![S::SwipeEnd { cancelled: true, ms: None }]);
    assert!(!server.overview_shown(), "a swipe called off left the Overview out");
}

/// With no overview out, three fingers down bring out the focused app's
/// windows (the app Overview, ⌃↓) as they go, and up put them away; down
/// again with them out does nothing, and neither does down with no app
/// to show. The Overview still comes out with fingers up and goes with
/// them down. A swipe down left to the window, the full Overview opened
/// in its place, an app Overview that stayed out from a short swipe or
/// that up left out would fail here.
#[test]
fn three_fingers_down_bring_out_the_apps_windows_and_up_put_them_away() {
    let server = Server::start();
    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: 300.0 }]);
    assert_eq!(server.overview(), (false, None), "three fingers down with no app brought out an overview");

    let mut app = App::open(&server, "olo.test.swipe");
    let id = server.id("olo.test.swipe");
    let c = server.content(id);
    server.ask(Request::Synthetic { events: vec![S::MoveOn { window: id, x: f64::from(c.width) / 2.0, y: f64::from(c.height) / 2.0 }] });
    let swipe = Some("olo.test.swipe".to_owned());
    let short = TRAVEL / 8.0;
    server.swipe(vec![S::SwipeBegin { fingers: 3 }, S::SwipeMove { dx: 0.0, dy: 60.0, ms: None }]);
    assert_eq!(server.overview(), (true, swipe.clone()), "the app Overview comes out with the fingers");
    server.swipe(vec![lift()]);
    assert!(!server.overview_shown(), "a short swipe down leaves the app Overview away");

    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: 300.0 }]);
    assert_eq!(server.overview(), (true, swipe.clone()));
    // (Down again with it out: nothing.)
    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: 300.0 }]);
    assert_eq!(server.overview(), (true, swipe.clone()));
    server.swipe(quick(3, 0.0, -short, 100));
    assert!(server.overview_shown(), "rested fingers closed the app Overview");
    server.swipe(quick(3, 0.0, -short, 8));
    assert!(!server.overview_shown(), "a flick up left the app Overview open");

    server.swipe(quick(3, 0.0, -short, 100));
    assert!(!server.overview_shown(), "the full Overview took over the app’s progress");
    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: -300.0 }]);
    assert_eq!(server.overview(), (true, None), "three fingers up bring out every window");
    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: 300.0 }]);
    assert!(!server.overview_shown());
    server.swipe(quick(3, 0.0, short, 100));
    assert!(!server.overview_shown(), "the app Overview took over the full Overview’s progress");
    server.swipe(quick(3, 0.0, short, 8));
    assert_eq!(server.overview(), (true, swipe), "a flick down left the app Overview closed");
    server.swipe(vec![S::Swipe { fingers: 3, dx: 0.0, dy: -300.0 }]);
    assert!(!server.overview_shown(), "three fingers up left the app Overview out");
    assert!(app.swipes().is_empty(), "the window was sent a swipe app_server kept");

    let _unnamed = App::open(&server, "");
    server.ask(Request::Activate { id: server.id("") });
    server.swipe(quick(3, 0.0, short, 8));
    assert!(!server.overview_shown(), "a window without an app ID opened an overview");
}

/// Fingers still moving fast as they lift carry on, as a flick does on a
/// Mac: a short quick swipe switches the workspace and opens or closes
/// the Overview as a long one does, but not if they rested before
/// lifting, and a flick back from past half stays where it began. A
/// swipe judged by where the fingers stopped alone, a flick carried
/// past where its swipe began, a rest that still flicked, or a flick lost
/// while libinput held back its moves would fail here.
#[test]
fn a_flick_goes_as_far_as_a_long_swipe() {
    let server = Server::start();
    let short = TRAVEL / 8.0;

    // An eighth of the way, resting before the lift: it stays.
    server.swipe(quick(4, -short, 0.0, 100));
    assert_eq!(server.workspace(), 0, "fingers that rested flicked");
    // The same, lifted as they went: the next one.
    server.swipe(quick(4, -short, 0.0, 8));
    assert_eq!(server.workspace(), 1, "a flick to the left stayed");

    // Past half, then flicked back: where it began, not on to the one
    // before.
    let mut back = held(-0.75 * TRAVEL);
    back.extend(quick(4, short, 0.0, 8).into_iter().skip(1));
    server.swipe(back);
    assert_eq!(server.workspace(), 1, "a flick back went on past where the swipe began");

    server.swipe(quick(4, short, 0.0, 8));
    assert_eq!(server.workspace(), 0, "a flick to the right stayed");

    // The Overview: a short swipe up rested, then flicked; down flicked.
    server.swipe(quick(3, 0.0, -short, 100));
    assert!(!server.overview_shown(), "fingers that rested flicked the Overview out");
    server.swipe(quick(3, 0.0, -short, 8));
    assert!(server.overview_shown(), "a flick up left the Overview away");
    server.swipe(quick(3, 0.0, short, 8));
    assert!(!server.overview_shown(), "a flick down left the Overview out");

    // Flicked up as the fingers lifted one by one, libinput's last move
    // 64 ms before the lift (as one of a tester's was): out all the same.
    server.swipe(quick(3, 0.0, -short, 64));
    assert!(server.overview_shown(), "a flick lifted finger by finger left the Overview away");
}

/// Fingers that set off diagonally go the way they turn: a tester's
/// swipe up began 12 points left and 11 up, and switched the workspace
/// when its first 8 points decided it. Deciding at the first 8 points
/// whatever their way would fail here.
#[test]
fn a_swipe_that_sets_off_diagonally_goes_the_way_it_turns() {
    let server = Server::start();
    server.set_workspace_swipe(3);
    // (The tester's moves, a report every 8 ms, lifted as they went.)
    let mut events = vec![S::SwipeBegin { fingers: 3 }];
    let moves = [(-5.5, -5.5), (-6.6, -5.9), (-6.3, -6.8), (-6.0, -8.1), (-5.9, -9.2), (-7.7, -12.8), (-8.4, -15.5), (-11.4, -23.1), (-8.6, -22.6), (-6.0, -19.8), (-5.9, -18.2)];
    events.extend(moves.iter().map(|&(dx, dy)| S::SwipeMove { dx, dy, ms: Some(8) }));
    events.push(S::SwipeEnd { cancelled: false, ms: Some(40) });
    server.swipe(events);
    assert_eq!(server.workspace(), 0, "a swipe up that set off diagonally switched the workspace");
    assert!(server.overview_shown(), "a swipe up that set off diagonally left the Overview away");
}

/// The window under the pointer gets the swipes app_server doesn't use:
/// three fingers sideways (Back and Forward in a kit window) while
/// workspaces have four, and four once Preferences gives them three; a
/// swipe too short to say which way, whole. A setting app_server didn't
/// follow, or a swipe both kept and sent on, would fail here.
#[test]
fn the_window_gets_the_swipes_app_server_does_not_use() {
    let server = Server::start();
    let mut app = App::open(&server, "olo.test.swipe");
    let id = server.id("olo.test.swipe");
    let c = server.content(id);
    server.ask(Request::Synthetic { events: vec![S::MoveOn { window: id, x: f64::from(c.width) / 2.0, y: f64::from(c.height) / 2.0 }] });

    server.swipe(vec![S::Swipe { fingers: 3, dx: -200.0, dy: 0.0 }]);
    assert_eq!(app.swipes(), [(3, -200.0, false)]);
    server.swipe(vec![S::Swipe { fingers: 4, dx: -200.0, dy: 0.0 }]);
    assert!(app.swipes().is_empty(), "four fingers switch workspaces");
    app.pointer_on();
    // (Begun and moved a point: sent whole as it lifts.)
    server.swipe(vec![S::SwipeBegin { fingers: 4 }, S::SwipeMove { dx: -1.0, dy: 0.0, ms: None }, lift()]);
    assert_eq!(app.swipes(), [(4, -1.0, false)]);

    server.set_workspace_swipe(3);
    server.swipe(vec![S::Swipe { fingers: 3, dx: -200.0, dy: 0.0 }]);
    assert!(app.swipes().is_empty(), "three fingers switch workspaces now");
    app.pointer_on();
    server.swipe(vec![S::Swipe { fingers: 4, dx: 200.0, dy: 0.0 }]);
    assert_eq!(app.swipes(), [(4, 200.0, false)]);
    assert_eq!(server.workspace(), 0);
}

/// With natural swiping off (Preferences ▸ Touchpad & Mouse ▸ Swiping),
/// fingers to the right bring in the next workspace: the one showing
/// slides left, against them, and settles there; to the left, back. A
/// window still gets its swipes as the fingers went (the kit turns Back
/// and Forward round itself). A setting app_server ignored, a slide drawn
/// with the fingers while the switch goes against them, or a window's
/// swipe turned round twice would fail here.
#[test]
fn natural_swiping_off_turns_the_workspaces_round() {
    let server = Server::start();
    let mut app = App::open(&server, "olo.test.swipe");
    let id = server.id("olo.test.swipe");
    server.centre(id);
    app.sync();
    server.touchpad(|t| t.natural_swipe = Some(false));
    let (wide, _) = server.screen();
    let c = server.content(id);
    let (cx, cy) = (f64::from(c.x) + f64::from(c.width) / 2.0, f64::from(c.y) + f64::from(c.height) / 2.0);

    // A quarter of the way, to the right: the window goes left.
    let quarter = wide / 4.0;
    server.swipe(held(TRAVEL / 4.0));
    let mid = server.shot();
    assert_eq!(mid.at(cx - quarter, cy), WHITE, "the window didn't slide left, against the fingers");
    assert_eq!(mid.at(wide - quarter + 20.0, cy), SECOND, "the next workspace doesn't come in from the right");
    server.swipe(vec![lift()]);
    assert_eq!(server.workspace(), 0);

    server.swipe(vec![S::Swipe { fingers: 4, dx: 0.75 * TRAVEL, dy: 0.0 }]);
    assert_eq!(server.workspace(), 1, "fingers to the right didn't bring the next one");
    server.swipe(quick(4, -TRAVEL / 8.0, 0.0, 8));
    assert_eq!(server.workspace(), 0, "a flick to the left didn't go back");

    // Over the window, three fingers: its own, as they went.
    server.ask(Request::Synthetic { events: vec![S::MoveOn { window: id, x: f64::from(c.width) / 2.0, y: f64::from(c.height) / 2.0 }] });
    app.pointer_on();
    server.swipe(vec![S::Swipe { fingers: 3, dx: -200.0, dy: 0.0 }]);
    assert_eq!(app.swipes(), [(3, -200.0, false)]);
}

/// A finger on the touch screen takes the swipe from the workspaces. A
/// swipe begun while a finger is down in a window that takes touch (the
/// touch screen grabbed for it, as for a drag) switches nothing, and one
/// held past half when a finger comes down springs back, its fingers
/// lifting to nothing. A touch grab app_server didn't look at (it asked
/// only the pointer's), or a lift that still switched, would fail here.
#[test]
fn a_finger_on_the_touch_screen_takes_the_swipe() {
    let server = Server::start_with(&[("OLO_HEADLESS_TOUCH", "0")]);
    let mut app = App::open(&server, "olo.test.swipe");
    app.take_touch();
    let id = server.id("olo.test.swipe");
    let c = server.content(id);
    let finger = |phase| S::Touch { slot: 0, phase, x: f64::from(c.width) / 2.0, y: f64::from(c.height) / 2.0, window: Some(id) };

    server.swipe(vec![finger(TouchPhase::Down)]);
    server.swipe(vec![S::Swipe { fingers: 4, dx: -0.75 * TRAVEL, dy: 0.0 }]);
    assert_eq!(server.workspace(), 0, "a swipe switched the workspace under a finger held down");
    server.swipe(vec![finger(TouchPhase::Up)]);

    server.swipe(held(-0.75 * TRAVEL));
    server.swipe(vec![finger(TouchPhase::Down), lift(), finger(TouchPhase::Up)]);
    assert_eq!(server.workspace(), 0, "a swipe held as a finger came down switched as it lifted");
}

/// While a workspace slides, and while it settles after, its windows
/// aren't where they're drawn, so a click reaches none of them: a click
/// where the window is (drawn three quarters of the display away) doesn't
/// reach it, and calls the swipe off, so its lift switches nothing. Once
/// the workspace rests, the pointer is on the window again and a click
/// reaches it. A click hit-tested at the windows' places while they
/// slid, or windows left without the pointer after, would fail here.
#[test]
fn a_click_while_a_workspace_slides_reaches_no_window() {
    let server = Server::start();
    let mut app = App::open(&server, "olo.test.swipe");
    let id = server.id("olo.test.swipe");
    server.centre(id);
    let c = server.content(id);
    server.ask(Request::Synthetic { events: vec![S::MoveOn { window: id, x: f64::from(c.width) / 2.0, y: f64::from(c.height) / 2.0 }] });
    app.pointer_on();
    let click = || vec![S::Button { button: LEFT, pressed: true }, S::Button { button: LEFT, pressed: false }];

    server.swipe(held(-0.75 * TRAVEL));
    let mut pressed = click();
    pressed.push(lift());
    server.swipe(pressed);
    assert_eq!(app.buttons(), 0, "a click reached a window drawn elsewhere");
    assert_eq!(server.workspace(), 0, "a swipe a click called off switched as it lifted");

    app.pointer_on();
    server.swipe(click());
    assert_eq!(app.buttons(), 2, "a click at rest didn't reach the window");
}
