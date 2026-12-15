//! The lock screen. app_server starts it (on a socket of its own, so only
//! this process can lock and unlock) when the screen locks; it covers every
//! output, shows the time, and asks for the password, a fingerprint or
//! the person's face. Unlocking ends the session lock and the process.
//!
//! Not a security key (Ben, 2026-11-13: "if someone found the laptop and
//! got the login screen we can't have them just pressing the yubikey to
//! get access"): a YubiKey Nano never leaves its port, so a touch proves
//! nothing of who holds the computer. The key approves what asks once
//! someone is in (sudo, polkit, Passwords), not the way in.
//!
//! Both checks run on worker threads: PAM for the password (which sleeps on
//! a failure) and fprintd for Touch ID, listening the whole time.
//!
//! The lock itself (who is asked, what was answered) is kept on the app's
//! looper, apart from any window: each output's window is on a looper of
//! its own, is told what to show, and says what was typed. The panel
//! goes on the main display, or on the first that can be seen while the
//! main one is dark (`olo_protocol::password_displays`); if its window
//! goes (its display unplugged), the next display in that order has it.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use olo_kit::{
    AppCx, Bounds, Child, Cx, Element, FontWeight, InteractiveElement as _, ParentElement as _, SessionLockEvent, Styled as _, View, WindowHandle, canvas, div, icons, metrics as m, point, px, size,
    style, theme,
    widgets::{StringView, TextControl, TextField, TextFieldEvent, text_field},
};
use olo_protocol::passwords_link::{Link, Message, Method};
use olo_system::{auth, fingerprint};
use zeroize::Zeroizing;

const APP_ID: &str = "olo.lock";
const PANEL: (f32, f32) = (340.0, 150.0);
const BELOW_CENTRE: f32 = 40.0;
/// How long a wrong answer shakes the panel.
const SHAKE: f32 = 0.4;

enum Verified {
    Password(Zeroizing<String>),
    Face,
    Finger,
}

enum Msg {
    Password(Result<Zeroizing<String>, auth::AuthError>),
    Finger(fingerprint::Event),
    /// The sensor isn't there or has no prints for this user.
    NoFinger,
    /// How a look at the camera went (face unlock).
    Face(olo_system::face::Look),
    /// A screen says: a password was entered.
    Submit(String),
    /// A screen says: the password field's text changed.
    Typed,
    /// A screen says: someone is there (a key, the pointer).
    Activity,
    /// The displays changed: a window covering one may have gone.
    Displays,
    /// app_server says which displays are in the desktop now (one
    /// switched off, or on again, keeps its window but not the panel).
    Desktop(Vec<String>),
}

/// A look at the camera at most this often (someone being there, again
/// and again, doesn't keep its light on).
const FACE_EVERY: Duration = Duration::from_secs(5);

/// A screen says someone is there at most this often while the pointer
/// moves over it.
const ACTIVITY_EVERY: Duration = Duration::from_secs(1);

#[derive(PartialEq)]
enum Status {
    Idle,
    Checking,
    Error(String),
}

/// The one lock, on the app's looper.
struct Lock {
    passwords: Option<Link>,
    worker: std::sync::mpsc::Sender<std::thread::JoinHandle<()>>,
    user: String,
    status: Status,
    /// What the fingerprint sensor last said (None: not offered).
    finger: Option<String>,
    finger_stop: fingerprint::Stop,
    /// What the camera said, when it didn't know the face.
    face_note: Option<String>,
    /// A look going, and when the last began.
    face_looking: bool,
    face_last: Option<Instant>,
    unlocking: bool,
    /// Every output's window.
    screens: Vec<(String, WindowHandle<Screen>)>,
    /// The displays of the desktop, by connector, in the order the panel
    /// tries them (`olo_protocol::password_displays`), as app_server last
    /// said (empty until it has: every window has the panel then).
    desktop: Vec<String>,
}

fn clock_text() -> (String, String) {
    let now = olo_kit::clock::now();
    (now.clock(), now.date())
}

impl Lock {
    fn start_fingerprint(&self) {
        // Not in a test: `OLO_NO_FINGERPRINT`, a debug build checking
        // passwords with a private PAM service, or a session nobody sits
        // at, leaves the reader (the person's own) alone.
        if !olo_system::env::finger_here() || cfg!(debug_assertions) && std::env::var_os("OLO_PAM_CONFDIR").is_some() {
            return;
        }
        let (user, stop, proxy) = (self.user.clone(), self.finger_stop.clone(), olo_kit::proxy());
        std::thread::Builder::new()
            .name("fingerprint".into())
            .spawn(move || {
                match fingerprint::enrolled(&user) {
                    Ok(true) => {}
                    Ok(false) | Err(_) => {
                        proxy.send(Msg::NoFinger);
                        return;
                    }
                }
                let p = proxy.clone();
                match fingerprint::verify(&user, &stop, move |e| p.send(Msg::Finger(e))) {
                    Ok(_) => {}
                    Err(e) => {
                        tracing::info!("fingerprint: {e}");
                        proxy.send(Msg::NoFinger);
                    }
                }
            })
            .expect("thread");
    }

    /// Someone is there (a key, the pointer): the camera looks (not more
    /// often than `FACE_EVERY`).
    fn activity(&mut self) {
        self.look();
    }

    /// Look for this user's face (olo-faced), on a thread.
    fn look(&mut self) {
        if self.face_looking || self.unlocking || self.face_last.is_some_and(|t| t.elapsed() < FACE_EVERY) || !olo_system::env::face_here() {
            return;
        }
        self.face_looking = true;
        self.face_last = Some(Instant::now());
        let proxy = olo_kit::proxy();
        std::thread::Builder::new().name("face".into()).spawn(move || proxy.send(Msg::Face(olo_system::face::verify(3000)))).expect("thread");
    }

    /// Check `password` through PAM, on a thread.
    fn check(&mut self, password: String) {
        self.status = Status::Checking;
        let (user, proxy) = (self.user.clone(), olo_kit::proxy());
        std::thread::Builder::new()
            .name("pam".into())
            .spawn(move || {
                let password = Zeroizing::new(password);
                let result = auth::check_password(&user, &password).map(|()| password);
                proxy.send(Msg::Password(result));
            })
            .expect("thread");
    }

    fn unlock(&mut self, verified: Verified) {
        if self.unlocking {
            return;
        }
        self.unlocking = true;
        self.finger_stop.stop();
        // (app_server has heard by the time this returns.)
        olo_kit::unlock_session();
        if let Some(link) = self.passwords.take()
            && let Ok(Message::State(cycle, _)) = link.receive()
        {
            match verified {
                Verified::Password(password) => {
                    // The desktop is visible again. Derive on a worker,
                    // keeping this locker's connection to the server.
                    if let Ok(worker) = std::thread::Builder::new().name("passwords key".into()).spawn(move || {
                        if let Ok(salt) = olo_login_key::vault_salt(&olo_xdg::config_dir().join("passwords.vault")) {
                            let key = olo_login_key::vault_key(password.as_bytes(), salt);
                            drop(password);
                            let _ = link.send(Message::Screen(cycle, Method::Password(key)));
                        }
                    }) {
                        let _ = self.worker.send(worker);
                    }
                }
                Verified::Face => {
                    let _ = link.send(Message::Screen(cycle, Method::Face));
                }
                Verified::Finger => {
                    let _ = link.send(Message::Screen(cycle, Method::Finger));
                }
            }
        }
        olo_kit::quit();
    }

    /// A wrong answer: the panel shakes, where it is.
    fn shake(&self) {
        for (i, (_, screen)) in self.screens.iter().enumerate() {
            if self.has_panel(i) && screen.is_open() {
                screen.messenger().send(ScreenMsg::Shake);
            }
        }
    }

    /// Whether the screen at `i` shows the panel: the one on the first
    /// display in `desktop` that has a window (the main display, unless
    /// it is dark), or, until app_server has said which displays those
    /// are, every screen (the first may be switched off). app_server
    /// gives the keyboard to the window on the same display.
    fn has_panel(&self, i: usize) -> bool {
        match self.desktop.iter().find_map(|name| self.screens.iter().position(|(output, _)| output == name)) {
            Some(first) => i == first,
            None => true,
        }
    }

    fn message(&mut self, msg: Msg) {
        match msg {
            Msg::Password(Ok(password)) => self.unlock(Verified::Password(password)),
            Msg::Password(Err(e)) => {
                self.status = Status::Error(match e {
                    auth::AuthError::Denied(_) => olo_kit::tr!("Incorrect password").into(),
                    // (A module's error alone; its notices, a lockout's,
                    // under the refusal.)
                    told @ auth::AuthError::Told(..) => told.shown(olo_kit::tr!("Incorrect password")),
                    auth::AuthError::Unavailable(m) => olo_kit::tr!("Can’t check passwords ({})", m),
                });
                self.shake();
            }
            Msg::Finger(fingerprint::Event::Match) => self.unlock(Verified::Finger),
            Msg::Finger(fingerprint::Event::Ready { swipe }) => {
                let hint = if swipe { olo_kit::tr!("Swipe your finger or enter your password") } else { olo_kit::tr!("Touch ID or enter your password") };
                self.finger = Some(hint.into());
            }
            Msg::Finger(fingerprint::Event::Retry(s)) => self.finger = Some(s),
            Msg::Finger(fingerprint::Event::NoMatch) => {
                self.finger = Some(olo_kit::tr!("Fingerprint not recognised").into());
                self.shake();
            }
            Msg::Finger(fingerprint::Event::Failed(_)) | Msg::NoFinger => self.finger = None,
            Msg::Face(look) => {
                self.face_looking = false;
                match look {
                    olo_system::face::Look::Match => self.unlock(Verified::Face),
                    olo_system::face::Look::NotYou => self.face_note = Some(olo_kit::tr!("Your face wasn’t recognised.").into()),
                    _ => {}
                }
            }
            Msg::Submit(password) => {
                self.activity();
                if self.status == Status::Checking || password.is_empty() {
                    let mut password = password;
                    // SAFETY: zero bytes keep the string valid UTF-8.
                    unsafe { password.as_bytes_mut().fill(0) };
                } else {
                    self.check(password);
                }
            }
            Msg::Typed => {
                self.activity();
                if matches!(self.status, Status::Error(_)) {
                    self.status = Status::Idle;
                }
            }
            Msg::Activity => self.activity(),
            Msg::Displays => {}
            Msg::Desktop(names) => self.desktop = names,
        }
        self.tell_screens();
    }

    /// What shows under the field.
    fn note(&self) -> (String, bool) {
        match &self.status {
            Status::Checking => (olo_kit::tr!("Checking…").to_owned(), false),
            Status::Error(e) => (e.clone(), true),
            Status::Idle => (
                match (&self.finger, &self.face_note) {
                    (Some(f), _) => f.clone(),
                    (None, Some(k)) => k.clone(),
                    (None, None) => olo_kit::tr!("Enter your password").to_owned(),
                },
                false,
            ),
        }
    }

    /// Every screen is told what it shows now: the panel (with the note,
    /// and whether a password can be entered) where `has_panel` says,
    /// the others none. (Not on a display switched off in Preferences ▸
    /// Display, nor a mirror: its window is there, but nobody sees it.)
    fn tell_screens(&mut self) {
        if self.unlocking {
            return;
        }
        self.screens.retain(|(_, screen)| screen.is_open());
        let (note, error) = self.note();
        let checking = self.status == Status::Checking;
        for (i, (_, screen)) in self.screens.iter().enumerate() {
            screen.messenger().send(ScreenMsg::Shown(Shown { panel: self.has_panel(i), note: note.clone(), error, checking }));
        }
    }
}

/// Tells the lock which displays are in the desktop, now and each time
/// app_server says they changed (a display switched off or on, one
/// plugged in), on a thread of its own so typing never waits for it.
/// It subscribes before it reads the list, so no change comes between
/// the two unheard, and does both again each time it connects (after
/// app_server's reload), for as long as the lock lasts.
fn watch_desktop(proxy: olo_kit::Proxy) {
    use olo_protocol::{Client, Event, EventKind, Reply, Request};
    // The displays in the desktop, the main one first and dark ones last.
    // A panel turned down to dark is in the desktop still, but the
    // password box on it went unseen (found on a laptop with a monitor,
    // 2026-12-14).
    let names = |outputs: Vec<olo_protocol::OutputInfo>| olo_protocol::password_displays(&outputs);
    let spawned = std::thread::Builder::new().name("displays".into()).spawn(move || {
        let mut wait = Duration::from_millis(250);
        loop {
            if let Ok(events) = Client::connect().and_then(|c| c.into_events_of(&[EventKind::Outputs])) {
                // Subscribed, then the list as it is now. Without the list
                // the screens don't know which of them is lit, and only a
                // change would tell them: so it's tried again, subscribing
                // afresh, as if app_server were away (a review of #69).
                let Ok(Reply::Outputs { outputs }) = Client::connect().and_then(|mut c| c.request(&Request::Outputs)) else {
                    drop(events);
                    std::thread::sleep(wait);
                    wait = (wait * 2).min(Duration::from_secs(2));
                    continue;
                };
                wait = Duration::from_millis(250);
                proxy.send(Msg::Desktop(names(outputs)));
                for event in events {
                    match event {
                        Ok(Event::OutputsChanged { outputs }) => proxy.send(Msg::Desktop(names(outputs))),
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
            // app_server is away (reloading): it comes back within
            // seconds, so the wait grows to two at most.
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_secs(2));
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("lock: no display watch: {e}");
    }
}

/// What a screen shows of the lock.
#[derive(Clone, Default, PartialEq)]
struct Shown {
    /// It has the panel asking for the password.
    panel: bool,
    note: String,
    error: bool,
    /// A password is being checked: none can be entered.
    checking: bool,
}

enum ScreenMsg {
    Shown(Shown),
    /// A wrong answer just came (the panel shakes).
    Shake,
    /// The minute changed.
    Minute,
    /// The next frame of the panel's shake.
    Frame,
}

/// One output's window: the desktop's colour dimmed, the time, and on
/// the main display the panel asking for the password.
struct Screen {
    user: String,
    name: String,
    /// The first workspace's desktop colour (as the settings had it).
    desktop: [u8; 3],
    field: Child<TextField>,
    shown: Shown,
    shake: Option<Instant>,
    /// When it last said someone is there.
    told: Cell<Option<Instant>>,
}

impl Screen {
    fn new(user: String, name: String, desktop: [u8; 3], cx: &mut Cx<Self>) -> Screen {
        let field = text_field(cx, |f| f.name("Password").password(true).hint("Password"));
        cx.subscribe(&field, |screen: &mut Screen, e: &TextFieldEvent, cx| match e {
            TextFieldEvent::Entered => screen.submit(cx),
            TextFieldEvent::Changed => olo_kit::proxy().send(Msg::Typed),
            _ => olo_kit::proxy().send(Msg::Activity),
        });
        // The clock ticks on the minute.
        cx.after(olo_kit::clock::to_next_minute(), ScreenMsg::Minute);
        Screen { user, name, desktop, field, shown: Shown::default(), shake: None, told: Cell::new(None) }
    }

    /// The password entered goes to the lock, and leaves the field.
    fn submit(&mut self, cx: &mut Cx<Self>) {
        if self.shown.checking || self.field.read(cx).text().is_empty() {
            return;
        }
        let password = self.field.read(cx).text().to_owned();
        self.field.update(cx, |f, cx| {
            f.clear_secret(cx);
            f.set_enabled(false, cx);
        });
        self.shown.checking = true;
        olo_kit::proxy().send(Msg::Submit(password));
        cx.invalidate();
    }
}

impl View for Screen {
    type Message = ScreenMsg;

    fn message(&mut self, message: ScreenMsg, cx: &mut Cx<Self>) {
        match message {
            ScreenMsg::Shown(shown) => {
                if shown == self.shown {
                    return;
                }
                let enabled = !shown.checking;
                self.shown = shown;
                if self.field.read(cx).enabled() != enabled {
                    self.field.update(cx, |f, cx| f.set_enabled(enabled, cx));
                }
            }
            ScreenMsg::Shake => self.shake = Some(Instant::now()),
            ScreenMsg::Minute => cx.after(olo_kit::clock::to_next_minute(), ScreenMsg::Minute),
            ScreenMsg::Frame => {}
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let [r, g, b] = self.desktop;
        let (time, date) = clock_text();
        let backdrop = canvas({
            let (time, date) = (time.clone(), date.clone());
            move |g2, bounds| {
                let p = theme::palette();
                // The desktop colour under the look's scrim: the screen is
                // clearly locked but still the person's.
                let dimmed = olo_theme::mix([r, g, b, 255], [p.scrim[0], p.scrim[1], p.scrim[2], 255], 0.55);
                style::fill_rect(g2, bounds, style::c(dimmed));
                let ink = style::c(p.desktop_text);
                let x = bounds.center().x;
                let y = bounds.top() + bounds.size.height * 0.22;
                style::label(g2, x, y, style::Align::Center, time.clone(), 72.0, style::ui_font(FontWeight::BOLD), ink);
                style::label(g2, x, y + px(56.0), style::Align::Center, date.clone(), 20.0, style::ui_font(FontWeight::BOLD), ink);
            }
        })
        .paint_key(style::key((&time, &date, self.desktop)))
        .absolute()
        .inset_0();
        // Someone there: the camera looks again.
        let mut root = div().relative().size_full().child(backdrop).on_mouse_move(cx.listener(|screen: &mut Screen, _, _| {
            if screen.told.get().is_none_or(|at| at.elapsed() >= ACTIVITY_EVERY) {
                screen.told.set(Some(Instant::now()));
                olo_kit::proxy().send(Msg::Activity);
            }
        }));
        if self.shown.panel {
            root = root.child(self.panel(cx));
            // Typing always lands in the password.
            if self.field.read(cx).enabled() && !self.field.is_focused(cx) {
                self.field.focus(cx);
            }
        }
        root
    }
}

impl Screen {
    /// The panel: the person's picture and name, the field, the note;
    /// shaken for a moment after a wrong answer, as macOS does.
    fn panel(&mut self, cx: &mut Cx<Self>) -> Element {
        let mut dx = 0.0;
        if let Some(t) = self.shake {
            let e = t.elapsed().as_secs_f32();
            if e < SHAKE {
                dx = (e * 50.0).sin() * 10.0 * (1.0 - e / SHAKE);
                // (The next frame moves it on.)
                let me = cx.view_ref();
                cx.on_next_frame(move |cx| me.send(cx, ScreenMsg::Frame));
            } else {
                self.shake = None;
            }
        }
        let (name, user) = (self.name.clone(), self.user.clone());
        let (mut note, error) = (self.shown.note.clone(), self.shown.error);
        let inset = m::WINDOW_INSET;
        let key = style::key((&name, &user));
        let face = canvas(move |g, b| {
            let p = theme::palette();
            let outer = Bounds::from_corners(b.origin - point(px(1.0), px(1.0)), b.bottom_right() + point(px(1.0), px(1.0)));
            style::fill_rect(g, outer, style::c(p.frame_focused[0]));
            style::fill_rect(g, b, style::c(p.panel_background));
            style::raised(g, b, &p);
            let icon = Bounds { origin: b.origin + point(px(inset), px(inset)), size: size(px(64.0), px(64.0)) };
            icons::paint(g, icon, "people");
            let text_x = icon.right() + px(inset);
            let ink = style::c(p.panel_text);
            style::label(g, text_x, icon.top() + px(16.0), style::Align::Left, name.clone(), 16.0, style::ui_font(FontWeight::BOLD), ink);
            let mut y = icon.top() + px(38.0);
            if name != user {
                style::label(g, text_x, y, style::Align::Left, user.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), style::disabled_text(&p));
                y += px(18.0);
            }
            style::label(g, text_x, y, style::Align::Left, olo_kit::tr!("This computer is locked."), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), ink);
        })
        .paint_key(key)
        .absolute()
        .inset_0();
        let field = div().absolute().left(px(inset)).right(px(inset)).top(px(inset + 64.0 + inset)).h(px(m::CONTROL_HEIGHT)).child(TextControl::new(cx, &self.field));
        // Grow down from the field, leaving a margin at the screen edge.
        let p = theme::palette();
        let color = if error { style::c(p.failure) } else { style::disabled_text(&p) };
        let line = style::PLAIN_SIZE * style::LINE_HEIGHT;
        let room = (f32::from(cx.viewport_size().height) - PANEL.1) / 2.0 - BELOW_CENTRE - inset;
        let limit = 1 + (room.max(0.0) / line).floor() as usize;
        let layout = olo_kit::para::Para::plain(&note, style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), color, PANEL.0 - 2.0 * inset, None);
        let rows = (layout.h / layout.lh).round().max(1.0) as usize;
        if rows > limit && limit >= 3 {
            // Keep the refusal at the start and the retry time often given
            // at the end. Cut at the same row breaks the kit draws.
            let tail = 2.min(limit - 2);
            let start = |row| layout.index_at(point(px(0.0), px(row as f32 * layout.lh)));
            if let (Some(from), Some(to)) = (start(limit - tail - 1), start(rows - tail))
                && from < to
            {
                note = format!("{}\n…\n{}", note[..from].trim_end(), note[to..].trim_start());
            }
        }
        let more = rows.min(limit).saturating_sub(1) as f32 * line;
        let note = StringView::new(if note.is_empty() { " ".to_owned() } else { note }).wrap(true).centred(true).color(color);
        let note_top = inset + 64.0 + inset + m::CONTROL_HEIGHT + inset + 4.0 - line / 2.0;
        let note = div().absolute().left(px(inset)).right(px(inset)).top(px(note_top)).text_center().line_clamp(limit).child(note);
        // Centred, a little below the middle (grown downwards only: the
        // date and time above it stay clear).
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(div().relative().left(px(dx)).top(px(BELOW_CENTRE + more / 2.0)).w(px(PANEL.0)).h(px(PANEL.1 + more)).child(face).child(field).child(note).id("panel"))
    }
}

fn main() {
    olo_crash::install();
    // SAFETY: take the launcher's socket immediately, before threads can
    // read the environment or a child can inherit the descriptor.
    let passwords = unsafe { Link::inherited("olo-app-server") };
    let (worker, finished) = std::sync::mpsc::channel();
    // A session or install from before the rename (Tabula) carries on.
    olo_xdg::legacy::adopt();
    olo_kit::run(APP_ID, |app: &mut AppCx| {
        let user = auth::current_user().unwrap_or_else(|| "user".into());
        let name = auth::full_name(&user).unwrap_or_else(|| user.clone());
        let desktop = olo_kit::settings::current().unwrap_or_default().workspace_color(0);
        let lock = Rc::new(RefCell::new(Lock {
            passwords,
            worker,
            user: user.clone(),
            status: Status::Idle,
            finger: None,
            finger_stop: fingerprint::Stop::default(),
            face_note: None,
            face_looking: false,
            face_last: None,
            unlocking: false,
            screens: Vec::new(),
            desktop: Vec::new(),
        }));
        let l = lock.clone();
        olo_kit::message_handler(app, move |m, _| {
            if let Ok(m) = m.downcast::<Msg>() {
                l.borrow_mut().message(*m);
            }
        });
        // (A display unplugged: its window goes, and the panel with it
        // if it had it. The next screen has it then.)
        let proxy = olo_kit::proxy();
        olo_kit::on_displays_changed(move || proxy.send(Msg::Displays));
        watch_desktop(olo_kit::proxy());
        let events = lock.clone();
        let locked = olo_kit::lock_session(
            app,
            move |_, cx| Screen::new(user.clone(), name.clone(), desktop, cx),
            move |event, screens, _| match event {
                SessionLockEvent::Locked | SessionLockEvent::Outputs => {
                    let mut lock = events.borrow_mut();
                    lock.screens = screens.to_vec();
                    lock.tell_screens();
                    if event == SessionLockEvent::Locked {
                        lock.start_fingerprint();
                    }
                }
                // Refused (another lock screen?) or ended: nothing to do.
                SessionLockEvent::Finished => olo_kit::quit(),
            },
        );
        if let Err(e) = locked {
            eprintln!("olo-lock: {e}");
            olo_kit::quit();
        }
    });
    // The UI is gone. Let the single winning check finish delivery.
    if let Ok(thread) = finished.try_recv() {
        let _ = thread.join();
    }
}

#[cfg(test)]
#[path = "../../../tools/dev/test_language.rs"]
mod test_language;

#[test]
fn a_long_refusal_keeps_the_retry_time_on_the_smallest_screen() {
    test_language::in_language("en", || {
        let mut lint = olo_kit::lint::Lint::new();
        let options = olo_kit::WindowOptions::new("Lock", 1280.0, 800.0);
        for word in ["W", "界"] {
            let detail = [word.repeat(200), word.repeat(200), word.repeat(200), format!("{} Retry in 8 minutes.", word.repeat(180))].join(" ");
            let note = auth::AuthError::Told(auth::Said::Notice, detail).shown("Incorrect password");
            let nodes = lint.tree_after(
                &options,
                |cx| Screen::new("sam".into(), "Sam".into(), [0; 3], cx),
                move |screen, cx| screen.message(ScreenMsg::Shown(Shown { panel: true, note: note.clone(), error: true, checking: false }), cx),
            );
            let label = nodes.iter().find(|n| n.name.as_deref().is_some_and(|s| s.starts_with("Incorrect password"))).unwrap();
            assert!(label.y + label.height < 800.0, "refusal ends at {}", label.y + label.height);
            assert!(label.name.as_deref().unwrap().ends_with("Retry in 8 minutes."));
        }
    });
}

#[test]
fn a_password_error_takes_precedence_over_the_reader_hint_until_typing() {
    olo_kit::words::set("ja");
    let mut lock = Lock {
        passwords: None,
        worker: std::sync::mpsc::channel().0,
        user: "sam".into(),
        status: Status::Idle,
        finger: None,
        finger_stop: fingerprint::Stop::default(),
        face_note: None,
        face_looking: true, // Typing cannot start a camera check in this test.
        face_last: None,
        unlocking: false,
        screens: Vec::new(),
        desktop: Vec::new(),
    };
    lock.message(Msg::Finger(fingerprint::Event::Ready { swipe: true }));
    lock.message(Msg::Password(Err(auth::AuthError::Unavailable("EIO".into()))));
    assert_eq!(lock.note(), ("パスワードを確認できません（EIO）".into(), true));
    lock.message(Msg::Typed);
    assert_eq!(lock.note(), ("指をスライドするか、パスワードを入力してください".into(), false));
}
