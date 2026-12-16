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
//! - Keys that aren't picks close the strip and reach the program:
//!   Shift+2, a digit with no accent over it, the keypad's digits with
//!   Num Lock off. Esc closes it and reaches no one; a click picks the
//!   accent under it, and a click elsewhere closes it.
//! - A capital shows its small letter's accents in capitals, leaving out
//!   ß (whose capital is two letters).
//! - No strip comes, and the letter repeats, where the field says the
//!   letter isn't before its caret, or that text is selected after it.
//! - An input method of the person's own (IBus's protocol) takes the
//!   fields over while it's bound, and hands them back as it goes.
//! - Text put in for someone (the emoji picker's `InsertText`) and a
//!   Vault fill go into the field with accents on, and put the strip
//!   away.
//! - Olo Rescue and the lock screen put the strip away, and a key it
//!   took, let go meanwhile, is heard let go the next time.

#[path = "../../../tools/dev/test_dir.rs"]
pub mod test_dir;

mod headless;
use headless::{Server, pump_until};

use std::{
    fs::File,
    os::{
        fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    process::{Child, Command},
    time::Instant,
};

use olo_protocol::{AccentsInfo, Event, EventKind, Reply, Request, SyntheticEvent, screen_fill::SecretText};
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
use wayland_protocols_misc::zwp_input_method_v2::client::{zwp_input_method_manager_v2, zwp_input_method_v2};

/// evdev key codes.
const KEY_ESC: u32 = 1;
const KEY_2: u32 = 3;
const KEY_9: u32 = 10;
const KEY_E: u32 = 18;
const KEY_S: u32 = 31;
const KEY_SHIFT: u32 = 42;
const KEY_NUMLOCK: u32 = 69;
const KEY_KP1: u32 = 79;
const RIGHT: u32 = 106;
const BTN_LEFT: u32 = 0x110;

/// The window's size, in points, and where its field's caret is in it.
const SIZE: (i32, i32) = (320, 240);
const CARET: (i32, i32, i32, i32) = (40, 120, 1, 16);
/// The strip's cells, in points: their width, and the padding round them
/// (app_server's `CELL_W` and `PAD`).
const CELL_W: i32 = 28;
const PAD: i32 = 3;

impl Server {
    fn key(&self, key: u32, pressed: bool) {
        self.ask(Request::Synthetic { events: vec![SyntheticEvent::Key { key, pressed }] });
    }

    /// A key pressed and let go.
    fn tap(&self, key: u32) {
        self.key(key, true);
        self.key(key, false);
    }

    /// The left button pressed and let go at `at` (points, on the display).
    fn click(&self, at: (i32, i32)) {
        let (x, y) = (at.0 as f64, at.1 as f64);
        self.ask(Request::Synthetic {
            events: vec![SyntheticEvent::Move { x, y }, SyntheticEvent::Button { button: BTN_LEFT, pressed: true }, SyntheticEvent::Button { button: BTN_LEFT, pressed: false }],
        });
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

    /// Accents turned on or off, as Preferences turns them.
    fn set_accents(&self, on: bool) {
        let Reply::Settings { mut settings } = self.request(&Request::GetSettings) else { panic!("no settings") };
        settings.keyboard.accents = Some(on);
        self.ask(Request::SetSettings { settings });
    }

    fn scale(&self) -> i32 {
        let Reply::Outputs { outputs } = self.request(&Request::Outputs) else { panic!("no outputs") };
        let scale = outputs.first().expect("a display").scale;
        assert_eq!(scale.fract(), 0.0, "the test draws at a whole scale");
        scale as i32
    }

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

/// The middle of cell `i` of a strip (points, on the display).
fn cell(strip: &AccentsInfo, i: i32) -> (i32, i32) {
    (strip.frame.x + PAD + i * CELL_W + CELL_W / 2, strip.frame.y + strip.frame.height / 2)
}

/// A key's state, as the program heard it.
#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Pressed(u32),
    Released(u32),
    Repeated(u32),
}

/// One Wayland connection: a program with a window and a text field, or
/// an input method of the person's own.
#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    text_inputs: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    input_methods: Option<zwp_input_method_manager_v2::ZwpInputMethodManagerV2>,
    configure: Option<u32>,
    synced: usize,
    /// The compositor offers an input method to the field (`enter`), and
    /// how many times it has, and taken it back (`leave`).
    entered: bool,
    enters: usize,
    leaves: usize,
    keys: Vec<Heard>,
    /// What the input method sent, and its `done`s.
    deleted: Option<(u32, u32)>,
    committed: Option<String>,
    done: usize,
    /// As an input method: how many times a field was turned on for it.
    activated: usize,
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
                "zwp_input_method_manager_v2" => c.input_methods = Some(registry.bind(name, 1, qh, ())),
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
            zwp_text_input_v3::Event::Enter { .. } => {
                c.entered = true;
                c.enters += 1;
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                c.entered = false;
                c.leaves += 1;
            }
            zwp_text_input_v3::Event::DeleteSurroundingText { before_length, after_length } => c.deleted = Some((before_length, after_length)),
            zwp_text_input_v3::Event::CommitString { text } => c.committed = text,
            zwp_text_input_v3::Event::Done { .. } => c.done += 1,
            _ => {}
        }
    }
}

impl Dispatch<zwp_input_method_v2::ZwpInputMethodV2, ()> for Client {
    fn event(c: &mut Self, _: &zwp_input_method_v2::ZwpInputMethodV2, event: zwp_input_method_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwp_input_method_v2::Event::Activate = event {
            c.activated += 1;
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
delegate_noop!(Client: ignore zwp_input_method_manager_v2::ZwpInputMethodManagerV2);

/// A Wayland connection to app_server, its globals bound.
fn connect(server: &Server) -> (Connection, EventQueue<Client>, Client) {
    let conn = Connection::from_socket(UnixStream::connect(&server.wayland).expect("connect")).expect("wayland connection");
    let mut queue = conn.new_event_queue::<Client>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut client = Client::default();
    let _registered = conn.display().sync(&qh, ());
    pump_until(server.deadline, &mut queue, &mut client, "the Wayland registry round trip", |c| c.synced == 1);
    assert!(client.compositor.is_some() && client.shm.is_some() && client.wm.is_some() && client.seat.is_some(), "the server's required Wayland globals");
    (conn, queue, client)
}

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
        let (conn, mut queue, mut client) = connect(server);
        let qh = queue.handle();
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

    /// The program's window given the keyboard, and its field offered an
    /// input method: app_server's, once the accents' lists are read (the
    /// Mac profile's default).
    fn focused(server: &Server) -> Self {
        let mut app = App::open(server);
        server.ask(Request::Activate { id: server.notes().id });
        app.until("the field offered an input method", |c| c.entered);
        app
    }

    /// The field turned on for `purpose`, its caret at `CARET` after the
    /// text `before` (as a field holding what was typed says).
    fn field(&mut self, purpose: ContentPurpose, before: &str) {
        self.field_selecting(purpose, before, "");
    }

    /// As [`App::field`], with `after` after the caret, selected (as a
    /// field completing a word selects the rest of it).
    fn field_selecting(&mut self, purpose: ContentPurpose, before: &str, after: &str) {
        let hint = if purpose == ContentPurpose::Password { ContentHint::SensitiveData | ContentHint::HiddenText } else { ContentHint::None };
        self.field.enable();
        self.field.set_content_type(hint, purpose);
        self.field.set_cursor_rectangle(CARET.0, CARET.1, CARET.2, CARET.3);
        self.field.set_surrounding_text(format!("{before}{after}"), before.len() as i32, (before.len() + after.len()) as i32);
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

    /// What the input method last put in, and what it took out, forgotten
    /// with the keys heard.
    fn forget(&mut self) {
        self.sync();
        self.client.keys.clear();
        (self.client.deleted, self.client.committed, self.client.done) = (None, None, 0);
    }

    /// `key` held until it repeats, in a field that shows no accents for
    /// it, and let go.
    fn repeats(&mut self, server: &Server, key: u32, why: &str) {
        self.sync();
        let start = self.client.keys.len();
        server.key(key, true);
        self.until(why, |c| c.keys[start..].contains(&Heard::Repeated(key)));
        server.key(key, false);
        self.sync();
    }
}

/// `key` held (with whatever else is held) until its accents come up.
fn held(server: &Server, changes: &mut Changes, key: u32) -> AccentsInfo {
    server.key(key, true);
    changes.next("the held letter's accents").expect("the accents came up")
}

#[test]
#[ignore = "live: headless app_server with a Wayland client"]
fn a_held_letter_shows_its_accents_and_a_key_picks_one() {
    let server = Server::start();
    let mut app = App::focused(&server);

    // A password field: the e repeats, and no accents come up.
    app.field(ContentPurpose::Password, "e");
    app.repeats(&server, KEY_E, "the e to repeat in a password field");
    assert_eq!(server.accents(), None, "no accents over a password");

    // A field for words, holding the e just typed: held, it shows its
    // accents over the caret.
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    let mut changes = server.accents_changes();
    let shown = held(&server, &mut changes, KEY_E);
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

#[test]
#[ignore = "live: headless app_server with a Wayland client"]
fn keys_that_are_no_pick_close_the_accents_and_reach_the_program() {
    let server = Server::start();
    let mut app = App::focused(&server);
    let mut changes = server.accents_changes();
    let nothing_put_in = |app: &App, what: &str| assert_eq!((app.client.deleted, app.client.committed.as_deref()), (None, None), "{what}: nothing put in");

    // Each with the e's accents up: the key closes them, and the program
    // hears it as typed, the letter kept.
    for (what, keys, heard) in
        [("Shift+2 (@)", vec![(KEY_SHIFT, true), (KEY_2, true), (KEY_2, false), (KEY_SHIFT, false)], KEY_2), ("9, with no ninth accent", vec![(KEY_9, true), (KEY_9, false)], KEY_9)]
    {
        app.field(ContentPurpose::Normal, "e");
        app.forget();
        held(&server, &mut changes, KEY_E);
        server.ask(Request::Synthetic { events: keys.into_iter().map(|(key, pressed)| SyntheticEvent::Key { key, pressed }).collect() });
        assert_eq!(changes.next(what), None, "{what} closes the accents");
        server.key(KEY_E, false);
        app.sync();
        assert!(app.client.keys.contains(&Heard::Pressed(heard)) && app.client.keys.contains(&Heard::Released(heard)), "{what} reaches the program: {:?}", app.client.keys);
        nothing_put_in(&app, what);
    }

    // The keypad's 1 picks with Num Lock on (as it is when Olo starts);
    // with it off, the key is End's, and reaches the program.
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    held(&server, &mut changes, KEY_E);
    server.tap(KEY_KP1);
    assert_eq!(changes.next("the keypad's 1 to pick"), None);
    server.key(KEY_E, false);
    app.until("è in the e's place", |c| c.done > 0);
    assert_eq!(app.client.committed.as_deref(), Some("è"));
    server.tap(KEY_NUMLOCK);
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    held(&server, &mut changes, KEY_E);
    server.tap(KEY_KP1);
    assert_eq!(changes.next("the keypad's End to close the accents"), None);
    server.key(KEY_E, false);
    app.sync();
    assert!(app.client.keys.contains(&Heard::Pressed(KEY_KP1)), "the keypad's End reaches the program: {:?}", app.client.keys);
    nothing_put_in(&app, "the keypad's End");
    server.tap(KEY_NUMLOCK);

    // Esc closes them and reaches no one.
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    held(&server, &mut changes, KEY_E);
    server.tap(KEY_ESC);
    assert_eq!(changes.next("Esc to close the accents"), None);
    server.key(KEY_E, false);
    app.sync();
    assert!(!app.client.keys.iter().any(|k| matches!(k, Heard::Pressed(KEY_ESC) | Heard::Released(KEY_ESC))), "Esc was the accents': {:?}", app.client.keys);
    nothing_put_in(&app, "Esc");

    // A click on an accent picks it; one elsewhere closes them.
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    let strip = held(&server, &mut changes, KEY_E);
    server.key(KEY_E, false);
    server.click(cell(&strip, 2));
    assert_eq!(changes.next("a click to pick"), None);
    app.until("ê in the e's place", |c| c.done > 0);
    assert_eq!((app.client.deleted, app.client.committed.as_deref()), (Some((1, 0)), Some("ê")));
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    let strip = held(&server, &mut changes, KEY_E);
    server.key(KEY_E, false);
    server.click((strip.frame.x + strip.frame.width + 40, strip.frame.y + strip.frame.height + 40));
    assert_eq!(changes.next("a click elsewhere to close the accents"), None);
    app.sync();
    nothing_put_in(&app, "a click elsewhere");

    // A capital: its small letter's accents in capitals. ß has none of
    // one letter, and is left out of S's.
    app.field(ContentPurpose::Normal, "s");
    let small = held(&server, &mut changes, KEY_S);
    assert_eq!((small.letter.as_str(), small.choices.as_slice()), ("s", ["ß", "ś", "š"].map(String::from).as_slice()));
    server.tap(KEY_ESC);
    assert_eq!(changes.next("Esc"), None);
    server.key(KEY_S, false);
    app.field(ContentPurpose::Normal, "S");
    app.forget();
    server.key(KEY_SHIFT, true);
    let capital = held(&server, &mut changes, KEY_S);
    assert_eq!((capital.letter.as_str(), capital.choices.as_slice()), ("S", ["Ś", "Š"].map(String::from).as_slice()));
    server.key(KEY_S, false);
    server.key(KEY_SHIFT, false);
    server.tap(KEY_2);
    assert_eq!(changes.next("2 to pick Š"), None);
    app.until("Š in the S's place", |c| c.done > 0);
    assert_eq!((app.client.deleted, app.client.committed.as_deref()), (Some((1, 0)), Some("Š")));

    // A field that says the letter isn't before its caret (it refused
    // it), or that text after it is selected (it completed a word): no
    // accents, and the letter repeats.
    app.field(ContentPurpose::Normal, "x");
    app.repeats(&server, KEY_E, "the e to repeat where the field says it didn't take it");
    app.field_selecting(ContentPurpose::Normal, "e", "ach");
    app.repeats(&server, KEY_E, "the e to repeat with the rest of a word selected after it");
    assert_eq!(server.accents(), None, "no accents in either");
}

#[test]
#[ignore = "live: headless app_server with a Wayland client"]
fn an_accent_stays_with_the_field_and_caret_that_typed_the_letter() {
    let server = Server::start();
    let mut app = App::focused(&server);
    let mut changes = server.accents_changes();

    // The first field does not accept the letter. A second field that
    // already ends in e must not inherit the key while it is down.
    app.field(ContentPurpose::Normal, "");
    app.forget();
    server.key(KEY_E, true);
    app.until("the first field heard e", |c| c.keys.contains(&Heard::Pressed(KEY_E)));
    app.field(ContentPurpose::Normal, "e");
    app.until("a repeat or the picker taking the key", |c| c.keys.iter().any(|k| matches!(k, Heard::Repeated(KEY_E) | Heard::Released(KEY_E))));
    assert_eq!(server.accents(), None);
    server.key(KEY_E, false);
    app.sync();

    for change in ["next field", "caret", "selection", "purpose", "edited text", "scroll", "wheel", "touchpad", "swipe", "layout"] {
        app.field(ContentPurpose::Normal, "ee");
        app.forget();
        held(&server, &mut changes, KEY_E);
        // The next field has the same surface, text, caret and text input
        // object. The client can switch to it without a key or click.
        match change {
            "next field" => app.field(ContentPurpose::Normal, "ee"),
            "caret" => app.field.set_surrounding_text("ee".into(), 1, 1),
            "selection" => app.field.set_surrounding_text("ee".into(), 2, 1),
            "purpose" => app.field.set_content_type(ContentHint::SensitiveData, ContentPurpose::Password),
            "edited text" => app.field.set_surrounding_text("be".into(), 2, 2),
            "scroll" => app.field.set_cursor_rectangle(CARET.0, CARET.1 - 20, CARET.2, CARET.3),
            "wheel" => server.ask(Request::Synthetic { events: vec![SyntheticEvent::Wheel { dx: 0, dy: 1 }] }),
            "touchpad" => server.ask(Request::Synthetic { events: vec![SyntheticEvent::Scroll { dx: 1.0, dy: 0.0, at_us: None }] }),
            "swipe" => server.ask(Request::Synthetic { events: vec![SyntheticEvent::Swipe { fingers: 3, dx: 0.0, dy: 0.0 }] }),
            "layout" => {
                let Reply::Settings { mut settings } = server.request(&Request::GetSettings) else { panic!("no settings") };
                settings.keyboard.layout = "de".into();
                server.ask(Request::SetSettings { settings });
            }
            _ => unreachable!(),
        }
        app.field.commit();
        app.sync();
        let visible = server.accents();
        server.tap(KEY_2);
        server.key(KEY_E, false);
        app.sync();
        assert_eq!((app.client.deleted, app.client.committed.as_deref()), (None, None), "{change} must not receive a replacement");
        assert_eq!(visible, None, "{change} must close the strip before the next key");
        assert_eq!(changes.next(change), None);
        assert!(app.client.keys.contains(&Heard::Pressed(KEY_2)), "{change} gets the digit");
    }
}

#[test]
#[ignore = "live: headless app_server with a Wayland client"]
fn an_input_method_of_the_persons_own_takes_the_fields_over_and_hands_them_back() {
    let server = Server::start();
    let mut app = App::focused(&server);
    app.field(ContentPurpose::Normal, "e");
    let mut changes = server.accents_changes();
    held(&server, &mut changes, KEY_E);
    let (enters, leaves) = (app.client.enters, app.client.leaves);

    // An input method bound (as IBus binds): the field hears it leave and
    // come again, and turned on afresh, the input method hears of it.
    let (im_conn, mut im_queue, mut im) = connect(&server);
    let im_qh = im_queue.handle();
    let method = im.input_methods.as_ref().expect("app_server's input-method-v2").get_input_method(im.seat.as_ref().unwrap(), &im_qh, ());
    let _bound = im_conn.display().sync(&im_qh, ());
    pump_until(server.deadline, &mut im_queue, &mut im, "the input method bound", |c| c.synced == 2);
    app.until("the field handed to the input method", |c| c.leaves == leaves + 1 && c.enters == enters + 1);
    assert!(app.client.entered);
    assert_eq!(server.accents(), None);
    assert_eq!(changes.next("the input method taking over"), None);
    server.key(KEY_E, false);
    app.sync();
    assert_eq!((app.client.deleted, app.client.committed.as_deref()), (None, None));
    app.field(ContentPurpose::Normal, "e");
    pump_until(server.deadline, &mut im_queue, &mut im, "the input method told of the field", |c| c.activated > 0);

    // Its own now: a held letter repeats, with no accents.
    app.forget();
    app.repeats(&server, KEY_E, "the e to repeat under the person's input method");
    assert_eq!(server.accents(), None);

    // Accents turned off and on while it is bound: the field stays its.
    server.set_accents(false);
    server.set_accents(true);
    app.sync();
    assert_eq!((app.client.entered, app.client.leaves), (true, leaves + 1), "the field kept through a change of settings");

    // It goes: the field is handed back to app_server, and a held letter
    // shows its accents again.
    method.destroy();
    let _gone = im_conn.display().sync(&im_qh, ());
    pump_until(server.deadline, &mut im_queue, &mut im, "the input method gone", |c| c.synced == 3);
    app.until("the field handed back", |c| c.leaves == leaves + 2 && c.enters == enters + 2);
    app.field(ContentPurpose::Normal, "e");
    let mut changes = server.accents_changes();
    assert_eq!(held(&server, &mut changes, KEY_E).letter, "e");
    server.tap(KEY_ESC);
    server.key(KEY_E, false);
}

// Reap the helper even if the test fails while the helper is waiting for IPC.
struct Asker(Child);

impl Drop for Asker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Asker {
    fn finish(mut self, deadline: Instant) {
        // SAFETY: This child has not been reaped. A successful call returns a new descriptor.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, self.0.id(), 0u32) };
        assert!(raw >= 0, "open helper pidfd: {}", std::io::Error::last_os_error());
        let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
        let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "hit the helper hang guard");
            // SAFETY: poll covers one live descriptor.
            let n = unsafe { libc::poll(&mut poll, 1, left.as_millis().max(1) as i32) };
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            assert!(n > 0 && poll.revents & libc::POLLIN != 0, "the helper failed to exit");
            assert!(self.0.wait().unwrap().success(), "app_server refused the text");
            return;
        }
    }
}

/// Not a test of its own: `text_put_in_and_a_fill_go_into_the_field_with_accents_on`
/// runs this binary again for it, to ask app_server to put text in from
/// another program, as the emoji picker does (app_server puts none into
/// the asking program's own window).
#[test]
#[ignore = "a helper the accents tests run in a process of their own"]
fn put_in_from_another_program() {
    let (Some(socket), Ok(text)) = (std::env::var_os("OLO_ACCENTS_IPC"), std::env::var("OLO_ACCENTS_TEXT")) else { return };
    let mut client = olo_protocol::Client::connect_to(Path::new(&socket)).expect("app_server's IPC");
    let reply = client.request(&Request::InsertText { text }).expect("an answer");
    assert!(matches!(reply, Reply::Ok), "{reply:?}");
}

#[test]
#[ignore = "live: headless app_server with a Wayland client"]
fn text_put_in_and_a_fill_go_into_the_field_with_accents_on() {
    let server = Server::start();
    let mut app = App::focused(&server);
    let mut changes = server.accents_changes();

    // A Vault fill begun with accents up: they go, the e kept, and the
    // fill's letters go into the field.
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    held(&server, &mut changes, KEY_E);
    let Reply::ScreenFillStarted { guard } = server.request(&Request::ScreenFillBegin { window: server.notes().id }) else { panic!("the fill refused") };
    assert_eq!(changes.next("the fill to put the accents away"), None);
    server.key(KEY_E, false);
    assert!(matches!(server.request(&Request::ScreenFillReady { guard: guard.clone() }), Reply::ScreenFillReady { ready: true }), "the field on for the fill");
    // (While it lasts, a held letter repeats.)
    app.repeats(&server, KEY_E, "the e to repeat during a fill");
    assert_eq!(server.accents(), None);
    assert!(matches!(server.request(&Request::ScreenFillChunk { guard: guard.clone(), text: SecretText("ü".into()) }), Reply::ScreenFillDispatched));
    app.until("the fill's letter in the field", |c| c.committed.is_some());
    assert_eq!((app.client.deleted, app.client.committed.as_deref()), (None, Some("ü")));
    server.ask(Request::ScreenFillEnd { guard });

    // Text put in for another program with accents up: they go, and the
    // text goes in where the caret is.
    app.field(ContentPurpose::Normal, "e");
    app.forget();
    held(&server, &mut changes, KEY_E);
    let asker = Asker(
        Command::new(std::env::current_exe().expect("the test's own program"))
            .args(["put_in_from_another_program", "--exact", "--ignored", "--quiet"])
            .env_clear()
            .env("HOME", server.dir.path().join("h"))
            .env("TMPDIR", server.dir.path())
            .env("OLO_ACCENTS_IPC", server.ipc_path())
            .env("OLO_ACCENTS_TEXT", "naïve ☕")
            .spawn()
            .expect("the test's program again, to ask"),
    );
    assert_eq!(changes.next("the text put in to put the accents away"), None);
    server.key(KEY_E, false);
    app.until("the text in the field", |c| c.committed.is_some());
    assert_eq!((app.client.deleted, app.client.committed.as_deref()), (None, Some("naïve ☕")));
    asker.finish(server.deadline);
}

#[test]
#[ignore = "live: headless app_server with a Wayland client"]
fn rescue_and_the_lock_put_the_accents_away() {
    let server = Server::start();
    let mut app = App::focused(&server);
    let mut changes = server.accents_changes();

    // → pressed on the accents, and let go only in Olo Rescue.
    app.field(ContentPurpose::Normal, "e");
    held(&server, &mut changes, KEY_E);
    server.key(RIGHT, true);
    assert_eq!(changes.next("→ to choose").and_then(|a| a.chosen), Some(0));
    server.ask(Request::Rescue { on: true });
    assert_eq!(changes.next("Rescue to put the accents away"), None);
    server.key(RIGHT, false);
    server.key(KEY_E, false);
    server.ask(Request::Rescue { on: false });

    // Back from Rescue, → is heard pressed and let go, as any key.
    server.ask(Request::Activate { id: server.notes().id });
    app.until("the field offered an input method again", |c| c.entered);
    app.forget();
    server.tap(RIGHT);
    app.sync();
    assert_eq!(app.client.keys, [Heard::Pressed(RIGHT), Heard::Released(RIGHT)], "→ let go, not kept by the accents from before");

    // The lock screen puts them away too.
    app.field(ContentPurpose::Normal, "e");
    held(&server, &mut changes, KEY_E);
    server.ask(Request::Lock);
    assert_eq!(changes.next("the lock to put the accents away"), None);
    server.key(KEY_E, false);
}
