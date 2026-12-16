//! Security ▸ Security Keys: a key (a YubiKey) set up so a touch of it
//! does what typing the account password does (`olo_fido`), and whether
//! a key's touches type its code (`SecurityKeySettings`).
//!
//! The keys plugged in are looked at on a worker (each asked what it is,
//! and whether it's one set up, without a touch), again whenever udev
//! says a HID device came or went (`olo_fido::hid::watch`: no polling).
//! Setting one up checks the password through PAM, then waits for the
//! key's two touches, either cancellable; a second key set up the same
//! way is a spare.

use olo_sync::Mutex;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc::{Sender, channel},
};

use olo_fido::{Device, Sealed};
use olo_kit::{
    Child, ClickEvent, Cx, IntoElement as _, ParentElement as _, SharedString, Styled as _, WindowCx, div, metrics as m, px,
    widgets::{Button, StatusBar, StringView, TextControl, TextField, TextFieldEvent},
};
use zeroize::Zeroizing;

use crate::{Msg, PanelView, form::Ui, integrations::buttons, panel};

enum Request {
    Look,
    /// A key set up with the password and, for a key with one, its PIN.
    SetUp(Device, Zeroizing<String>, Option<Zeroizing<String>>),
    Remove(String),
}

/// A key plugged in, as the box says it.
#[derive(Clone)]
struct Plugged {
    device: Device,
    /// What it is ("firmware 5.8.0"), or why it can't be used.
    about: Result<String, String>,
    set_up: bool,
    /// It has a PIN, which setting it up asks for.
    pin: bool,
}

struct Doing {
    /// What to do now, in full (where to touch, and when).
    message: String,
    /// The step, in a few words (the bar's label).
    step: &'static str,
    /// Touches had (of two).
    touched: u32,
    cancel: Arc<AtomicBool>,
}

/// Where to touch a key, said once in the steps and again as it waits.
const WHERE: &str = "its gold contact (on a YubiKey Nano, the gold edge at its end)";

/// What setting up says as the key waits for touch `a`.
fn asking(a: olo_fido::Asked) -> String {
    match (a.touch, a.again) {
        (1, false) => olo_kit::tr!("Touch the key now: its light is blinking. Touch {}.", WHERE),
        (1, true) => olo_kit::tr!("The key stopped waiting with no touch, and is blinking again: touch {} now.", WHERE),
        (_, false) => olo_kit::words::tr("Got it. Touch the key once more: its light is blinking again.").into(),
        (_, true) => olo_kit::words::tr("The key stopped waiting with no touch, and is blinking again: touch it once more now.").into(),
    }
}

#[derive(Default)]
struct Shared {
    /// None until first looked.
    plugged: Option<Vec<Plugged>>,
    set_up: Vec<Sealed>,
    doing: Option<Doing>,
    error: Option<String>,
    note: Option<String>,
}

struct Link {
    shared: Arc<Mutex<Shared>>,
    tx: Sender<Request>,
}

fn user() -> String {
    olo_system::auth::current_user().unwrap_or_default()
}

/// The worker (one for the app), telling the windows through `proxy`.
fn link(proxy: olo_kit::Proxy) -> &'static Link {
    static LINK: OnceLock<Link> = OnceLock::new();
    LINK.get_or_init(|| {
        let shared: Arc<Mutex<Shared>> = Default::default();
        let (tx, rx) = channel::<Request>();
        let sh = shared.clone();
        if cfg!(test) {
            // (The layout lint: one key, set up, none being set up.)
            let mut s = sh.lock().unwrap();
            let device = Device { path: "/dev/hidraw4".into(), name: "Yubico YubiKey OTP+FIDO+CCID".into(), vendor: 0x1050, product: 0x0407 };
            s.plugged = Some(vec![Plugged { device: device.clone(), about: Ok("firmware 5.8.0".into()), set_up: true, pin: false }]);
            s.set_up = vec![Sealed {
                name: device.name,
                aaguid: String::new(),
                user: "kim".into(),
                added: 1_793_000_000,
                credential: String::new(),
                salt: String::new(),
                nonce: String::new(),
                sealed: String::new(),
            }];
            drop(s);
            return Link { shared, tx };
        }
        let again = tx.clone();
        let _ = olo_fido::hid::watch(move || {
            let _ = again.send(Request::Look);
        });
        let _ = tx.send(Request::Look);
        std::thread::Builder::new()
            .name("security-keys".into())
            .spawn(move || {
                let me = user();
                while let Ok(req) = rx.recv() {
                    match req {
                        Request::Look => {}
                        Request::SetUp(device, password, pin) => set_up(&sh, &proxy, &me, &device, &password, pin.as_deref().map(String::as_str)),
                        Request::Remove(credential) => {
                            tracing::info!("removing a security key");
                            let keys: Vec<Sealed> = olo_fido::seal::load(&me).into_iter().filter(|k| k.credential != credential).collect();
                            let mut s = sh.lock().unwrap();
                            match olo_fido::seal::save(&me, &keys) {
                                Ok(()) => s.note = Some(olo_kit::words::tr("The key was removed: a touch of it no longer stands for your password.").into()),
                                Err(e) => s.error = Some(olo_kit::tr!("The key couldn’t be removed ({}).", e)),
                            }
                        }
                    }
                    // Look again after anything (a burst of plugging
                    // looked at once).
                    while rx.try_recv().is_ok_and(|r| matches!(r, Request::Look)) {}
                    let plugged = olo_fido::plugged(&me)
                        .into_iter()
                        .map(|p| {
                            let pin = p.info.as_ref().is_ok_and(|i| i.make_credential_needs_pin());
                            Plugged { about: p.info.map_err(|e| e.to_string()).and_then(|i| about(&i)), device: p.device, set_up: p.set_up, pin }
                        })
                        .collect();
                    let set_up = olo_fido::seal::load(&me);
                    let mut s = sh.lock().unwrap();
                    s.plugged = Some(plugged);
                    s.set_up = set_up;
                    drop(s);
                    proxy.send(Msg::Redraw);
                }
            })
            .expect("thread");
        Link { shared, tx }
    })
}

/// What a key says of itself, in a few words; why it can't be used, if
/// it can't.
fn about(i: &olo_fido::Info) -> Result<String, String> {
    let mut parts = Vec::new();
    if let Some(f) = i.firmware_text() {
        parts.push(format!("firmware {f}"));
    }
    if i.pin_set() {
        parts.push(olo_kit::words::tr("a PIN set").into());
    }
    if !i.hmac_secret() {
        return Err(olo_kit::tr!("{}: it can’t keep a secret for Olo (no hmac-secret)", parts.join(", ")));
    }
    if i.option("alwaysUv") == Some(true) {
        return Err(olo_kit::tr!("{}: it asks for its PIN at every use, so a touch can’t stand for your password", parts.join(", ")));
    }
    Ok(parts.join(", "))
}

/// Set `device` up: the password checked, then (its PIN given, if it has
/// one) two touches.
fn set_up(sh: &Arc<Mutex<Shared>>, proxy: &olo_kit::Proxy, me: &str, device: &Device, password: &str, pin: Option<&str>) {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut s = sh.lock().unwrap();
        (s.error, s.note) = (None, None);
        s.doing = Some(Doing { message: olo_kit::words::tr("Checking your password…").into(), step: "Checking your password", touched: 0, cancel: cancel.clone() });
    }
    proxy.send(Msg::Redraw);
    let checked = olo_system::auth::check_password(me, password);
    if cancel.load(Ordering::Relaxed) {
        sh.lock().unwrap().doing = None;
        return;
    }
    if let Err(e) = checked {
        let mut s = sh.lock().unwrap();
        s.doing = None;
        s.error = Some(match e {
            olo_system::auth::AuthError::Denied(_) => olo_kit::words::tr("That password isn’t right.").into(),
            told @ olo_system::auth::AuthError::Told(..) => told.shown(olo_kit::words::tr("That password isn’t right.")),
            e => olo_kit::tr!("Your password couldn’t be checked ({}).", e),
        });
        return;
    }
    tracing::info!(key = %device.name, "setting a security key up: the password checked, waiting for its touches");
    let touch = |a: olo_fido::Asked| {
        tracing::info!(touch = a.touch, again = a.again, "the security key waits for a touch");
        if let Some(d) = sh.lock().unwrap().doing.as_mut() {
            d.touched = u32::from(a.touch) - 1;
            d.step = if a.touch == 1 { "Waiting for the first touch" } else { "Waiting for the second touch" };
            d.message = asking(a);
        }
        proxy.send(Msg::Redraw);
    };
    let made = olo_fido::set_up(device, me, password, pin, &cancel, &touch);
    let mut s = sh.lock().unwrap();
    s.doing = None;
    match made {
        Ok(sealed) => {
            let mut keys = olo_fido::seal::load(me);
            keys.push(sealed);
            match olo_fido::seal::save(me, &keys) {
                Ok(()) => {
                    tracing::info!(key = %device.name, "a security key set up");
                    s.note = Some(olo_kit::words::tr("The key is set up: from now on, a touch of it does what typing your password does.").into());
                }
                Err(e) => s.error = Some(olo_kit::tr!("The key couldn’t be kept ({}).", e)),
            }
        }
        Err(olo_fido::Error::Cancelled) => tracing::info!("setting a security key up: cancelled"),
        Err(e) => {
            tracing::warn!(error = ?e, "setting a security key up failed");
            s.error = Some(olo_kit::tr!("{} Choose Set Up… to try again.", e));
        }
    }
}

pub struct State {
    /// Face unlock's box, beside the keys'.
    pub face: crate::face_unlock::State,
    link: &'static Link,
    /// The key being set up (its password being typed), and whether it
    /// has a PIN to type too.
    setting_up: Option<(Device, bool)>,
    password: Child<TextField>,
    pin: Child<TextField>,
}

impl State {
    pub fn new(cx: &mut Cx<PanelView>) -> State {
        let password = crate::form::text_field(cx, |f| f.password(true));
        cx.subscribe(&password, |v, e: &TextFieldEvent, cx| {
            if matches!(e, TextFieldEvent::Entered)
                && let Some(st) = state_of(v)
            {
                st.start(cx);
                cx.notify();
            }
        });
        let pin = crate::form::text_field(cx, |f| f.password(true));
        cx.subscribe(&pin, |v, e: &TextFieldEvent, cx| {
            if matches!(e, TextFieldEvent::Entered)
                && let Some(st) = state_of(v)
            {
                st.start(cx);
                cx.notify();
            }
        });
        State { face: crate::face_unlock::State::new(cx), link: link(olo_kit::proxy()), setting_up: None, password, pin }
    }

    /// Whether what setting up asks for is typed.
    fn ready(&self, cx: &WindowCx) -> bool {
        let Some((_, pin)) = &self.setting_up else { return false };
        !self.password.read(cx).text().is_empty() && (!pin || !self.pin.read(cx).text().is_empty())
    }

    /// Set the key chosen up with the password (and PIN) typed.
    fn start(&mut self, cx: &mut Cx<PanelView>) {
        if !self.ready(cx) {
            return;
        }
        let Some((device, has_pin)) = self.setting_up.take() else { return };
        let typed = Zeroizing::new(self.password.read(cx).text().to_owned());
        let pin = has_pin.then(|| Zeroizing::new(self.pin.read(cx).text().to_owned()));
        self.forget_typed(cx);
        let _ = self.link.tx.send(Request::SetUp(device, typed, pin));
    }

    fn forget_typed(&mut self, cx: &mut Cx<PanelView>) {
        self.password.update(cx, |f, cx| f.clear_secret(cx));
        self.pin.update(cx, |f, cx| f.clear_secret(cx));
    }
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::Security(st) => Some(&mut st.keys),
        _ => None,
    }
}

/// Something done to the box's state from a button.
fn act(ui: &Ui, f: impl Fn(&mut State, &mut Cx<PanelView>) + 'static) -> impl Fn(&ClickEvent, &mut WindowCx) + 'static {
    ui.on_click_view(move |v, cx| {
        if let Some(st) = state_of(v) {
            f(st, cx);
        }
        cx.notify();
    })
}

pub fn ui(ui: &mut Ui, st: &mut State) {
    let k = ui.s.security.keys.clone();
    let sh = st.link.shared.lock().unwrap();
    let plugged = sh.plugged.clone();
    let set_up = sh.set_up.clone();
    let doing = sh.doing.as_ref().map(|d| (d.message.clone(), d.step, d.touched, d.cancel.clone()));
    let (error, note) = (sh.error.clone(), sh.note.clone());
    drop(sh);
    let link = st.link;

    ui.ruled_section("Security Keys", |ui| {
        // The keys set up: each with whether it's plugged in, and Remove.
        for key in &set_up {
            let here = plugged.as_ref().is_some_and(|p| p.iter().any(|p| p.set_up && p.device.name == key.name));
            let when = jiff::Timestamp::from_second(key.added as i64).map(|t| olo_kit::when::local_day(t.as_second()).written(true, true)).unwrap_or_default();
            let line = olo_kit::tr!("{} · set up {}{}", key_name(&key.name), when, if here { " · plugged in" } else { "" });
            let credential = key.credential.clone();
            let idle = doing.is_none() && st.setting_up.is_none();
            ui.add(div().flex().flex_row().items_center().gap(px(m::SPACING)).child(div().flex_1().min_w_0().child(StringView::new(line).wrap(true))).child(
                // (An id of its own: Face Unlock also has a Remove,
                // and buttons with one id lose their clicks.)
                Button::new("Remove").id(format!("key-remove-{}", key.credential)).enabled(idle).on_click(move |_, _| {
                    let _ = link.tx.send(Request::Remove(credential.clone()));
                }),
            ));
        }
        match &plugged {
            None => ui.note("Looking for security keys…"),
            Some(p) if p.is_empty() && set_up.is_empty() => ui.add(StringView::new("Plug in a security key to set it up.").wrap(true)),
            Some(p) => {
                for key in p.iter().filter(|p| !p.set_up) {
                    match &key.about {
                        Err(why) => ui.add(StringView::new(format!("{}: {why}", key_name(&key.device.name))).wrap(true)),
                        Ok(about) => {
                            let what = if set_up.is_empty() { "" } else { " (a spare)" };
                            ui.add(StringView::new(olo_kit::tr!("{}{}, plugged in: {}.", key_name(&key.device.name), what, about)).wrap(true));
                            if st.setting_up.is_none() && doing.is_none() {
                                let (device, pin) = (key.device.clone(), key.pin);
                                let field = st.password.downgrade();
                                ui.add(buttons(vec![
                                    Button::new("Set Up…")
                                        .id(format!("key-set-up-{}", key.device.path.display()))
                                        .on_click(act(ui, move |st, cx| {
                                            st.setting_up = Some((device.clone(), pin));
                                            field.focus(cx);
                                        }))
                                        .into_element(),
                                ]));
                            }
                        }
                    }
                }
            }
        }
        if let Some((device, pin)) = &st.setting_up {
            let (name, pin) = (key_name(&device.name), *pin);
            if pin {
                ui.add(StringView::new(olo_kit::tr!("Setting up your {} takes your password, its PIN and two touches of the key:", name)).wrap(true));
                ui.add(StringView::new("1. Type your account password and the key’s PIN, and choose Set Up. Olo keeps the password locked so that only this key can unlock it; the PIN is asked for this once, not kept.").wrap(true));
            } else {
                ui.add(StringView::new(olo_kit::tr!("Setting up your {} takes your password and two touches of the key:", name)).wrap(true));
                ui.add(StringView::new("1. Type your account password and choose Set Up. Olo keeps it locked so that only this key can unlock it.").wrap(true));
            }
            ui.add(StringView::new(olo_kit::tr!("2. When the key’s light starts blinking, touch {}. A touch before it blinks does nothing.", WHERE)).wrap(true));
            ui.add(StringView::new("3. When it blinks again, touch it once more.").wrap(true));
            if pin {
                // (The two wells lined up.)
                let divider = crate::form::divider_for(&["Password:", "Key’s PIN:"]);
                ui.add(TextControl::new(ui.cx, &st.password).label("Password:").divider(divider));
                ui.add(TextControl::new(ui.cx, &st.pin).label("Key’s PIN:").divider(divider));
            } else {
                ui.add(TextControl::new(ui.cx, &st.password).label("Password:"));
            }
            let ready = st.ready(ui.cx);
            ui.add(buttons(vec![
                Button::new("Set Up").id("key-set-up").default(true).enabled(ready).on_click(act(ui, |st, cx| st.start(cx))).into_element(),
                Button::new("Cancel")
                    .on_click(act(ui, |st, cx| {
                        st.setting_up = None;
                        st.forget_typed(cx);
                    }))
                    .into_element(),
            ]));
        }
        if let Some((message, step, touched, cancel)) = doing {
            ui.add(StringView::new(message).wrap(true));
            ui.add(StatusBar::new(touched as f32 / 2.0).label(SharedString::from(step)).trailing(format!("{touched} of 2 touches")));
            ui.add(buttons(vec![Button::new("Cancel").on_click(move |_, _| cancel.store(true, Ordering::Relaxed)).into_element()]));
        } else if let Some(e) = error {
            ui.add(StringView::new(e).wrap(true));
        } else if let Some(n) = note {
            ui.note(n);
        }
        ui.note("Keys work for apps and administrator prompts after sign-in. They can’t sign you in or unlock the screen.");
        ui.check("Three touches type a code", k.three_touches_type, |s, v| s.security.keys.three_touches_type = v);
        ui.note("Three touches type the key’s one-time code into the active app.");
        if k != olo_protocol::SecurityKeySettings::default() {
            ui.section_reset("Security Keys", |s| s.security.keys.three_touches_type = olo_protocol::SecurityKeySettings::default().three_touches_type);
        }
    });
}

/// "YubiKey" for "Yubico YubiKey OTP+FIDO+CCID": the maker's name left out.
fn key_name(name: &str) -> String {
    let n = name.strip_prefix("Yubico ").unwrap_or(name);
    match n.split_once(' ') {
        Some((model, rest)) if rest.contains("FIDO") || rest.contains("OTP") || rest.contains("CCID") => model.to_owned(),
        _ => n.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_named_plainly() {
        assert_eq!(super::key_name("Yubico YubiKey OTP+FIDO+CCID"), "YubiKey");
        assert_eq!(super::key_name("Yubico YubiKey FIDO+CCID"), "YubiKey");
        assert_eq!(super::key_name("Nitrokey Nitrokey 3"), "Nitrokey Nitrokey 3");
        assert_eq!(super::key_name("Olo Soft Key"), "Olo Soft Key");
    }
}
