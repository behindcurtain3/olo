//! Accents for a held letter (app_server's `accents`), on a headless
//! app_server with a real Wayland client that speaks text-input-v3:
//!
//! - In a password field a held letter repeats, as it does anywhere,
//!   and no accents come up.
//! - In a field for words, the letter held shows its accents over the
//!   caret (as `Event::Accents` and `{"type":"accents"}` tell an agent):
//!   on by default, for the Mac profile. → chooses one and a digit picks
//!   one, which takes the letter's place in the field through the input
//!   method (`delete_surrounding_text` and `commit_string`, in one
//!   `done`). The program hears the letter let up once, as the accents
//!   come, and no repeat of it, nor the keys the accents took.

#[path = "../../../tools/dev/test_dir.rs"]
pub mod test_dir;

mod headless;
use headless::{Server, pump_until};

use std::{
    fs::File,
    os::{fd::AsFd, unix::net::UnixStream},
    time::Instant,
};

use olo_protocol::{AccentsInfo, Event, EventKind, Reply, Request, SyntheticEvent};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop,
    protocol::{wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface},
};
use wayland_protocols::{
    wp::text_input::zv3::client::{
        zwp_text_input_manager_v3,
        zwp_text_input_v3::{self, ContentHint, ContentPurpose},
    },
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};

/// evdev key codes.
const KEY_2: u32 = 3;
const KEY_E: u32 = 18;
const RIGHT: u32 = 106;

/// The window's size, in points, and where its field's caret is in it.
const SIZE: (i32, i32) = (320, 240);
const CARET: (i32, i32, i32, i32) = (40, 120, 1, 16);

impl Server {
    fn key(&self, key: u32, pressed: bool) {
        self.ask(Request::Synthetic { events: vec![SyntheticEvent::Key { key, pressed }] });
    }

    /// A key pressed and let go.
    fn tap(&self, key: u32) {
        self.key(key, true);
        self.key(key, false);
    }

    fn accents(&self) -> Option<AccentsInfo> {
        let Reply::Accents { accents } = self.request(&Request::Accents) else { panic!("no accents reply") };
        accents
    }

    /// A connection told each change to the accents showing.
    fn accents_changes(&self) -> Changes {
        let mut client = self.ipc();
        assert!(matches!(client.request(&Request::SubscribeTo { events: vec![EventKind::Accents] }).unwrap(), Reply::Ok));
        Changes(client)
    }

    fn scale(&self) -> i32 {
        let Reply::Outputs { outputs } = self.request(&Request::Outputs) else { panic!("no outputs") };
        let scale = outputs.first().expect("a display").scale;
        assert_eq!(scale.fract(), 0.0, "the test draws at a whole scale");
        scale as i32
    }
}

/// The accents' changes as app_server sends them.
struct Changes(olo_protocol::Client);

impl Changes {
    fn next(&mut self, what: &str) -> Option<AccentsInfo> {
        loop {
            let reply = self.0.read().unwrap_or_else(|e| panic!("waiting for {what}: {e}"));
            if let Reply::Event { event: Event::Accents { accents } } = reply {
                return accents;
            }
        }
    }
}

/// A key's state, as the program heard it.
#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Pressed(u32),
    Released(u32),
    Repeated(u32),
}

/// One Wayland connection: a program with a window and a text field.
#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    text_inputs: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    configure: Option<u32>,
    synced: usize,
    /// The compositor offers an input method to the field (`enter`).
    entered: bool,
    keys: Vec<Heard>,
    /// What the input method sent, and its `done`s.
    deleted: Option<(u32, u32)>,
    committed: Option<String>,
    done: usize,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(c: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => c.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_shm" => c.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => c.wm = Some(registry.bind(name, version.min(2), qh, ())),
                // (Version 10: app_server repeats its keys, as the kit's.)
                "wl_seat" => c.seat = Some(registry.bind(name, version.min(10), qh, ())),
                "zwp_text_input_manager_v3" => c.text_inputs = Some(registry.bind(name, 1, qh, ())),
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
    fn event(c: &mut Self, _: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            c.configure = Some(serial);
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

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(c: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_keyboard::Event::Key { key, state, .. } = event {
            c.keys.push(match state {
                WEnum::Value(wl_keyboard::KeyState::Pressed) => Heard::Pressed(key),
                WEnum::Value(wl_keyboard::KeyState::Repeated) => Heard::Repeated(key),
                _ => Heard::Released(key),
            });
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for Client {
    fn event(c: &mut Self, _: &zwp_text_input_v3::ZwpTextInputV3, event: zwp_text_input_v3::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => c.entered = true,
            zwp_text_input_v3::Event::Leave { .. } => c.entered = false,
            zwp_text_input_v3::Event::DeleteSurroundingText { before_length, after_length } => c.deleted = Some((before_length, after_length)),
            zwp_text_input_v3::Event::CommitString { text } => c.committed = text,
            zwp_text_input_v3::Event::Done { .. } => c.done += 1,
            _ => {}
        }
    }
}

delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore zwp_text_input_manager_v3::ZwpTextInputManagerV3);

struct App {
    deadline: Instant,
    conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
    field: zwp_text_input_v3::ZwpTextInputV3,
    _keyboard: wl_keyboard::WlKeyboard,
    _window: (wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel),
    _file: File,
}

impl App {
    /// A program with one window, its keyboard and its text field.
    fn open(server: &Server) -> Self {
        let conn = Connection::from_socket(UnixStream::connect(&server.wayland).expect("connect")).expect("wayland connection");
        let mut queue = conn.new_event_queue::<Client>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut client = Client::default();
        let _registered = conn.display().sync(&qh, ());
        pump_until(server.deadline, &mut queue, &mut client, "the Wayland registry round trip", |c| c.synced == 1);
        assert!(client.compositor.is_some() && client.shm.is_some() && client.wm.is_some() && client.seat.is_some(), "the server's required Wayland globals");
        let seat = client.seat.as_ref().unwrap();
        let keyboard = seat.get_keyboard(&qh, ());
        let field = client.text_inputs.as_ref().expect("app_server's text-input-v3").get_text_input(seat, &qh, ());
        let scale = server.scale();
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = client.wm.as_ref().unwrap().get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_app_id("olo.test.notes".into());
        toplevel.set_title("Notes".into());
        surface.set_buffer_scale(scale);
        surface.commit();
        pump_until(server.deadline, &mut queue, &mut client, "the first configure", |c| c.configure.is_some());
        xdg.ack_configure(client.configure.take().unwrap());
        let (w, h) = (SIZE.0 * scale, SIZE.1 * scale);
        let file = tempfile::tempfile_in(server.dir.path()).expect("a file for the window's buffer");
        file.set_len((w * h * 4) as u64).unwrap();
        let pool = client.shm.as_ref().unwrap().create_pool(file.as_fd(), w * h * 4, &qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, &qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        buffer.destroy();
        pool.destroy();
        let mut app = App { deadline: server.deadline, conn, queue, client, field, _keyboard: keyboard, _window: (surface, xdg, toplevel), _file: file };
        app.sync();
        app
    }

    /// The field turned on for `purpose`, its caret at `CARET` after the
    /// text `before` (as a field holding what was typed says).
    fn field(&mut self, purpose: ContentPurpose, before: &str) {
        let hint = if purpose == ContentPurpose::Password { ContentHint::SensitiveData | ContentHint::HiddenText } else { ContentHint::None };
        self.field.enable();
        self.field.set_content_type(hint, purpose);
        self.field.set_cursor_rectangle(CARET.0, CARET.1, CARET.2, CARET.3);
        self.field.set_surrounding_text(before.into(), before.len() as i32, before.len() as i32);
        self.field.commit();
        self.sync();
    }

    fn until(&mut self, what: &str, done: impl Fn(&Client) -> bool) {
        pump_until(self.deadline, &mut self.queue, &mut self.client, what, done);
    }

    /// A round trip: app_server has what was sent, and the program what
    /// app_server sent before it.
    fn sync(&mut self) {
        let before = self.client.synced;
        let _cb = self.conn.display().sync(&self.queue.handle(), ());
        self.until("a round trip", |c| c.synced > before);
    }
}

#[test]
#[ignore = "live: headless app_server with a Wayland client"]
fn a_held_letter_shows_its_accents_and_a_key_picks_one() {
    let server = Server::start();
    let mut app = App::open(&server);
    server.ask(Request::Activate { id: server.notes().id });
    // (Its window has the keyboard; app_server offers its field an input
    // method once the accents' lists are read: the Mac profile's default.)
    app.until("the field offered an input method", |c| c.entered);

    // A password field: the e repeats, and no accents come up.
    app.field(ContentPurpose::Password, "e");
    server.key(KEY_E, true);
    app.until("the e to repeat", |c| c.keys.contains(&Heard::Repeated(KEY_E)));
    assert_eq!(server.accents(), None, "no accents over a password");
    server.key(KEY_E, false);
    app.sync();

    // A field for words, holding the e just typed: held, it shows its
    // accents over the caret.
    app.field(ContentPurpose::Normal, "e");
    app.client.keys.clear();
    let mut changes = server.accents_changes();
    server.key(KEY_E, true);
    let shown = changes.next("the e's accents").expect("the e's accents came up");
    assert_eq!(shown.letter, "e");
    assert_eq!(shown.choices, ["è", "é", "ê", "ë", "ē", "ė", "ę"], "English's accents of e, in macOS's order");
    assert_eq!(shown.chosen, None);
    assert_eq!(server.accents(), Some(shown.clone()), "agents read what the event said");
    let caret = server.accents_caret();
    assert!(shown.frame.y + shown.frame.height <= caret.1, "the accents are over the caret ({:?}, caret at {caret:?})", shown.frame);
    assert!(shown.frame.x <= caret.0 && caret.0 < shown.frame.x + shown.frame.width, "the accents start at the caret ({:?}, caret at {caret:?})", shown.frame);

    // → chooses the first; 2 picks é, which takes the e's place.
    server.tap(RIGHT);
    assert_eq!(changes.next("→ to choose").and_then(|a| a.chosen), Some(0));
    server.tap(KEY_2);
    assert_eq!(changes.next("the accents to go"), None);
    server.key(KEY_E, false);
    app.until("é in the e's place", |c| c.done > 0);
    assert_eq!((app.client.deleted, app.client.committed.as_deref()), (Some((1, 0)), Some("é")));
    app.sync();
    assert_eq!(app.client.keys, [Heard::Pressed(KEY_E), Heard::Released(KEY_E)], "the e let up once as its accents came; no repeat, no → nor 2");
}

impl Server {
    /// Where the field's caret is on the display (points): the window's
    /// content where app_server shows it, and the caret in it.
    fn accents_caret(&self) -> (i32, i32) {
        let w = self.notes();
        let content = w.content.or(w.frame).expect("the window's place on the display");
        (content.x + CARET.0, content.y + CARET.1)
    }

    fn notes(&self) -> olo_protocol::WindowInfo {
        let Reply::Windows { windows } = self.request(&Request::ListWindows) else { panic!("no windows") };
        windows.into_iter().find(|w| w.title == "Notes").expect("the Notes window")
    }
}
