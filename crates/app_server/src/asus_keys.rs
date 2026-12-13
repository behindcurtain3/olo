//! An ASUS laptop's own keyboard ("ASUSTeK Computer Inc. N-KEY Device",
//! hid-asus, USB 0b05): the keys of its top row that Olo would otherwise
//! not know. Read from a ProArt PX13 (HN7306WV) on 2026-12-11, each key
//! pressed with Fn:
//!
//! - F7, the display key, comes as Windows' own shortcut for it: Super,
//!   then P a millisecond later (.622257, .623274), and Super is held
//!   until Fn is let go (twelve seconds later there, every key between
//!   pressed with it). Olo makes it Preferences ▸ Display, as a ThinkPad's
//!   KEY_SWITCHVIDEOMODE, and lets Super go at once, where the person has
//!   turned that on (`KeyboardSettings::asus_display_key`, off to begin
//!   with): the same two keys are what a quick Super+P types, and nothing
//!   else tells them apart. Super to P took 0.8 to 1.0 ms in all 20 of
//!   the PX13's F7 presses and 2.0 ms or more in 22 chords pressed as fast
//!   as a person could (2, 4, 9, 11, 18 ms and up; 2026-12-15).
//! - F10, the camera key, is KEY_CAMERA, once: the kernel hears its
//!   first press only. Olo's root service reads its presses from the
//!   keyboard itself and switches the cameras (apps/camera-key);
//!   app_server only takes the key, so no app gets it, and shows what
//!   the service did (power.rs, `camera_key`).
//! - F12, ASUS's own key, is KEY_PROG1: Preferences ▸ Power, where ASUS's
//!   own program has its power and fan settings.
//!
//! The emoji key (F8, KEY_EMOJI_PICKER) and the rest are any keyboard's
//! and are handled where those are (power.rs). F4, the keyboard's light,
//! sends nothing: the kernel changes the light itself, and Olo follows it
//! (`Backlight::watch_hw_changed`).
//!
//! Each keyboard's keys are tracked apart: the firmware's Super on one
//! keyboard and a P typed on another are never the display key, and a
//! keyboard that goes takes what it held with it.

use std::collections::BTreeMap;

/// ASUS's USB vendor id.
const ASUS: u32 = 0x0b05;
/// What hid-asus calls a laptop's own keyboard.
pub const N_KEY: &str = olo_protocol::keyboards::ASUS_LAPTOP;

const KEY_P: u32 = 25;
pub const KEY_LEFTMETA: u32 = 125;
pub const KEY_PROG1: u32 = 148;
pub const KEY_CAMERA: u32 = 212;
/// The firmware's Super and its P come this far apart (0.8 to 1.0 ms in
/// 20 presses); a person's chord never did (2.0 ms at the quickest in
/// 22). Not the same instant: two events at one time, or P before Super,
/// are not the firmware's.
const DISPLAY_KEY_GAP_US: std::ops::RangeInclusive<u64> = 500..=1_500;

/// What a key of the row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Not the row's: as any key.
    Pass,
    /// First press or last release of an Alt or Super key, already mapped.
    Modifier(u32),
    /// Taken (a release of a key acted on).
    Swallow,
    /// The display key: Preferences ▸ Display, and `release` (the key
    /// the firmware's Super was passed on as: Super, or Alt where this
    /// keyboard's Alt and Super change places) let go of now, unless it
    /// is `None`: another keyboard holds that key too, and it stays down
    /// for that one.
    Display { release: Option<u32> },
    /// ASUS's own key.
    Control,
    /// The camera key (the root service switches the cameras).
    Camera,
}

/// What one keyboard's row is doing.
#[derive(Debug, Default)]
struct Held {
    super_down: Option<u64>,
    taken_p: bool,
    taken_super: bool,
    /// ASUS's own key and the camera key, to be taken when they're let
    /// go.
    taken_prog1: bool,
    taken_camera: bool,
}

/// The ASUS laptop keyboards there are (by libinput's id for each), and
/// what each one's row is doing.
#[derive(Debug, Default)]
pub struct Keyboards {
    held: BTreeMap<String, Held>,
    modifiers: Vec<Modifier>,
}

#[derive(Debug)]
struct Modifier {
    device: String,
    code: u32,
    sent: u32,
}

/// Whether a device is an ASUS laptop's own keyboard.
pub fn is_asus_keyboard(name: &str, vendor: u32) -> bool {
    vendor == ASUS && name.contains(N_KEY)
}

impl Keyboards {
    pub fn add(&mut self, device: String, name: &str, vendor: u32) -> bool {
        is_asus_keyboard(name, vendor) && self.held.insert(device, Held::default()).is_none()
    }

    pub fn has_asus(&self) -> bool {
        !self.held.is_empty()
    }

    /// Release the seat keys that have no owner left after unplug.
    pub fn remove(&mut self, device: impl FnOnce() -> String) -> Vec<u32> {
        let device = device();
        self.held.remove(&device);
        let mut released = Vec::new();
        self.modifiers.retain(|m| {
            if m.device != device {
                return true;
            }
            if !released.contains(&m.sent) {
                released.push(m.sent);
            }
            false
        });
        released.retain(|&key| !self.owns(key));
        released
    }

    fn owns(&self, sent: u32) -> bool {
        self.modifiers.iter().any(|m| m.sent == sent)
    }

    fn release(&mut self, device: &str, code: u32) -> Option<u32> {
        let index = self.modifiers.iter().position(|m| m.device == device && m.code == code)?;
        let sent = self.modifiers.swap_remove(index).sent;
        (!self.owns(sent)).then_some(sent)
    }

    /// Remember Alt and Super as sent on press, even before the first
    /// ASUS keyboard arrives. The swap setting can change before release.
    pub fn route(&mut self, device: impl FnOnce() -> String, key: u32, pressed: bool, micros: u64, display_key: bool, as_sent: impl FnOnce(u32) -> u32) -> Route {
        if matches!(key, 56 | 100 | 125 | 126) {
            let device = device();
            if key == KEY_LEFTMETA
                && let Some(held) = self.held.get_mut(&device)
            {
                // A fresh press also ends the wait for a lost firmware release.
                if std::mem::take(&mut held.taken_super) && !pressed {
                    return Route::Swallow;
                }
                if !pressed || held.super_down.is_none() {
                    held.super_down = pressed.then_some(micros);
                }
            }
            if !pressed {
                return self.release(&device, key).map_or(Route::Swallow, Route::Modifier);
            }
            if self.modifiers.iter().any(|m| m.device == device && m.code == key) {
                return Route::Swallow;
            }
            let sent = as_sent(key);
            let held = self.owns(sent);
            self.modifiers.push(Modifier { device, code: key, sent });
            return if held { Route::Swallow } else { Route::Modifier(sent) };
        }

        if self.held.is_empty() || !matches!(key, KEY_P | KEY_PROG1) {
            return Route::Pass;
        }
        let device = device();
        let Some(held) = self.held.get_mut(&device) else { return Route::Pass };
        match (key, pressed) {
            (KEY_P, true) if display_key && held.super_down.and_then(|at| micros.checked_sub(at)).is_some_and(|gap| DISPLAY_KEY_GAP_US.contains(&gap)) => {
                held.super_down = None;
                held.taken_p = true;
                held.taken_super = true;
                Route::Display { release: self.release(&device, KEY_LEFTMETA) }
            }
            (KEY_P, false) if std::mem::take(&mut held.taken_p) => Route::Swallow,
            (KEY_PROG1, true) => {
                held.taken_prog1 = true;
                Route::Control
            }
            (KEY_PROG1, false) if std::mem::take(&mut held.taken_prog1) => Route::Swallow,
            (KEY_CAMERA, true) => {
                held.taken_camera = true;
                Route::Camera
            }
            (KEY_CAMERA, false) if std::mem::take(&mut held.taken_camera) => Route::Swallow,
            _ => Route::Pass,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const KEY_A: u32 = 30;
    const KEY_LEFTALT: u32 = 56;

    fn px13() -> Keyboards {
        let mut k = Keyboards::default();
        assert!(k.add("event5".into(), "ASUSTeK Computer Inc. N-KEY Device", 0x0b05));
        assert!(!k.add("event26".into(), "Keychron Q6 Max Keyboard", 0x3434));
        k
    }

    /// What reaches the seat from a run of keys: each passed on (as
    /// `as_sent` has it), the display key's release, and what's opened.
    fn typed(k: &mut Keyboards, keys: &[(&str, u32, bool, u64)], as_sent: impl Fn(u32) -> u32) -> (Vec<(u32, bool)>, Vec<&'static str>) {
        typed_with(k, keys, true, as_sent)
    }

    /// [`typed`], with the display key Olo's (`display_key`) or not.
    fn typed_with(k: &mut Keyboards, keys: &[(&str, u32, bool, u64)], display_key: bool, as_sent: impl Fn(u32) -> u32) -> (Vec<(u32, bool)>, Vec<&'static str>) {
        let (mut seat, mut opened) = (Vec::new(), Vec::new());
        for &(dev, key, pressed, t) in keys {
            match k.route(|| dev.to_owned(), key, pressed, t, display_key, &as_sent) {
                Route::Pass => seat.push((key, pressed)),
                Route::Modifier(sent) => seat.push((sent, pressed)),
                Route::Swallow => {}
                Route::Display { release } => {
                    seat.extend(release.map(|release| (release, false)));
                    opened.push("display");
                }
                Route::Control => opened.push("power"),
                Route::Camera => opened.push("camera"),
            }
        }
        (seat, opened)
    }

    #[test]
    fn only_the_asus_row_offers_the_display_key() {
        let mut k = Keyboards::default();
        assert!(!k.add("event3".into(), N_KEY, 0x3434));
        assert!(!k.has_asus());
        assert!(k.add("event5".into(), N_KEY, ASUS));
        assert!(k.has_asus());
        k.remove(|| "event5".into());
        assert!(!k.has_asus());
    }

    #[test]
    fn a_fresh_super_works_after_the_firmware_loses_its_release() {
        let mut k = px13();
        let keys = [("event5", KEY_LEFTMETA, true, 0), ("event5", KEY_P, true, 1000), ("event5", KEY_P, false, 2000)];
        assert_eq!(typed(&mut k, &keys, |key| key).1, ["display"]);
        let next = [("event5", KEY_LEFTMETA, true, 5000), ("event5", KEY_LEFTMETA, false, 8000)];
        assert_eq!(typed(&mut k, &next, |key| key).0, [(KEY_LEFTMETA, true), (KEY_LEFTMETA, false)]);
    }

    #[test]
    fn unplug_after_a_swap_releases_a_shared_modifier_once() {
        let mut k = px13();
        typed(&mut k, &[("event26", KEY_LEFTALT, true, 0)], |key| key);
        typed(&mut k, &[("event26", KEY_LEFTMETA, true, 1000)], crate::keymap::swap_alt_super);
        assert_eq!(k.remove(|| "event26".into()), [KEY_LEFTALT]);
    }

    /// The PX13's F7 as recorded: Super and P a millisecond apart, P let
    /// go, Super held twelve seconds (Fn held through F12). Preferences ▸
    /// Display opens, Super is let go at once, and its late release and
    /// P's are taken; a person's Super+P, or one across two keyboards,
    /// stays Super+P.
    #[test]
    fn the_display_key() {
        let mut k = px13();
        let same = |key| key;
        let (seat, opened) = typed(
            &mut k,
            &[
                ("event5", KEY_LEFTMETA, true, 246_622_257),
                ("event5", KEY_P, true, 246_623_274),
                ("event5", KEY_P, false, 246_827_254),
                ("event5", KEY_PROG1, true, 257_058_360),
                ("event5", KEY_PROG1, false, 257_256_353),
                ("event5", KEY_LEFTMETA, false, 258_553_380),
            ],
            same,
        );
        assert_eq!(seat, [(KEY_LEFTMETA, true), (KEY_LEFTMETA, false)]);
        assert_eq!(opened, ["display", "power"]);

        // A person's Super+P.
        let person = [("event5", KEY_LEFTMETA, true, 300_000_000), ("event5", KEY_P, true, 300_045_000), ("event5", KEY_P, false, 300_120_000), ("event5", KEY_LEFTMETA, false, 300_200_000)];
        assert_eq!(typed(&mut k, &person, same), (vec![(KEY_LEFTMETA, true), (KEY_P, true), (KEY_P, false), (KEY_LEFTMETA, false)], vec![]));

        // Super from the laptop's keyboard and P from another, however
        // quick; and another keyboard's PROG1.
        let (seat, opened) = typed(&mut k, &[("event5", KEY_LEFTMETA, true, 400_000_000), ("event26", KEY_P, true, 400_000_500), ("event26", KEY_PROG1, true, 400_100_000)], same);
        assert_eq!(seat, [(KEY_LEFTMETA, true), (KEY_P, true), (KEY_PROG1, true)]);
        assert!(opened.is_empty());
    }

    /// The display key is Olo's only where the person turned it on, and
    /// then only for the firmware's own gap (1.0 ms at most in 20 presses
    /// of the PX13's F7): the gaps of the quick chords recorded beside
    /// them (2, 4, 9 and 11 ms) are Super+P as typed, as is every F7
    /// while it is off.
    #[test]
    fn the_display_key_is_the_persons_to_turn_on_and_only_for_its_own_gap() {
        let chord = |gap_us: u64| [("event5", KEY_LEFTMETA, true, 5_000_000), ("event5", KEY_P, true, 5_000_000 + gap_us), ("event5", KEY_P, false, 5_150_000), ("event5", KEY_LEFTMETA, false, 5_200_000)];
        let typed_as_is = (vec![(KEY_LEFTMETA, true), (KEY_P, true), (KEY_P, false), (KEY_LEFTMETA, false)], vec![]);
        for gap in [500, 800, 1_000, 1_500] {
            assert_eq!(typed_with(&mut px13(), &chord(gap), false, |k| k), typed_as_is, "off: F7 ({gap} µs) is Super+P");
            assert_eq!(typed_with(&mut px13(), &chord(gap), true, |k| k).1, ["display"], "on: F7 ({gap} µs)");
        }
        for gap in [499, 1_501, 2_000, 4_000, 9_000, 11_000] {
            assert_eq!(typed_with(&mut px13(), &chord(gap), true, |k| k), typed_as_is, "on: a chord of {gap} µs is Super+P");
        }
        // Two events at one instant are not the firmware's; nor is a P
        // that comes before the Super (a clock that went back).
        for (super_at, p_at) in [(5_000_000, 5_000_000), (5_000_000, 4_999_000), (5_000_000, 5_000_400), (u64::MAX - 499, 500)] {
            let keys = [("event5", KEY_LEFTMETA, true, super_at), ("event5", KEY_P, true, p_at), ("event5", KEY_P, false, 5_150_000), ("event5", KEY_LEFTMETA, false, 5_200_000)];
            assert_eq!(typed_with(&mut px13(), &keys, true, |k| k), typed_as_is, "on: Super at {super_at}, P at {p_at}");
        }
    }

    /// With the laptop keyboard's Alt and Super swapped, the firmware's
    /// Super reaches the seat as Alt, so F7 lets go of Alt: typing after
    /// it is plain typing, no Alt held. A keyboard that goes mid-press
    /// leaves nothing behind for the one that comes back.
    #[test]
    fn typing_after_the_display_key_with_alt_and_super_swapped() {
        let mut k = px13();
        let swapped = |key| match key {
            KEY_LEFTMETA => KEY_LEFTALT,
            KEY_LEFTALT => KEY_LEFTMETA,
            key => key,
        };
        let (seat, opened) = typed(
            &mut k,
            &[
                ("event5", KEY_LEFTMETA, true, 10_000_000),
                ("event5", KEY_P, true, 10_001_000),
                ("event5", KEY_P, false, 10_200_000),
                ("event5", KEY_A, true, 10_400_000),
                ("event5", KEY_A, false, 10_450_000),
                ("event5", KEY_LEFTMETA, false, 12_000_000),
            ],
            swapped,
        );
        assert_eq!(opened, ["display"]);
        assert_eq!(seat, [(KEY_LEFTALT, true), (KEY_LEFTALT, false), (KEY_A, true), (KEY_A, false)], "Alt let go before the A, and nothing else held");

        // Gone with Super down, and back: a P soon after isn't F7.
        typed(&mut k, &[("event5", KEY_LEFTMETA, true, 20_000_000)], swapped);
        k.remove(|| "event5".into());
        assert!(k.add("event5".into(), "ASUSTeK Computer Inc. N-KEY Device", 0x0b05));
        assert_eq!(typed(&mut k, &[("event5", KEY_P, true, 20_001_000)], swapped).0, [(KEY_P, true)]);
    }

    /// The seat has one Super however many keyboards hold it: F7 on the
    /// laptop lets go of Super at once, but never one an external
    /// keyboard is still holding, in either order of the two, through the
    /// real keymap; and a keyboard unplugged mid-press stops holding.
    #[test]
    fn f7_never_lets_go_of_a_super_another_keyboard_holds() {
        use crate::keymap::{Focus, Keymap, Options, Out};
        use olo_protocol::shortcuts::CommandKey;
        use std::time::{Duration, Instant};
        const EXTERNAL: &str = "event26";
        struct Rig {
            keys: Keyboards,
            keymap: Keymap,
            down: BTreeSet<u32>,
            now: Instant,
        }
        impl Rig {
            fn new() -> Rig {
                Rig { keys: px13(), keymap: Keymap::default(), down: BTreeSet::new(), now: Instant::now() }
            }
            fn feed(&mut self, key: u32, pressed: bool) {
                self.now += Duration::from_millis(10);
                let opts = Options { command: CommandKey::Command, caps_lock_control: true, frame_tabs: false, palette_on_tap: false, hints: false, double_press: Duration::from_millis(400), commands: true };
                for out in self.keymap.feed(key, pressed, self.now, opts, Focus::Olo) {
                    if let Out::Key(k, down) = out {
                        if down { self.down.insert(k) } else { self.down.remove(&k) };
                    }
                }
            }
            /// A key as app_server's input handler takes it.
            fn key(&mut self, device: &str, key: u32, pressed: bool, micros: u64) -> bool {
                self.mapped(device, key, pressed, micros, false)
            }
            fn unplug(&mut self, device: &str) {
                for sent in self.keys.remove(|| device.to_owned()) {
                    self.keymap.command_used();
                    self.feed(sent, false);
                }
            }
            fn mapped(&mut self, device: &str, key: u32, pressed: bool, micros: u64, swap: bool) -> bool {
                let sent = |k| if swap { crate::keymap::swap_alt_super(k) } else { k };
                match self.keys.route(|| device.to_owned(), key, pressed, micros, true, sent) {
                    Route::Pass => self.feed(key, pressed),
                    Route::Modifier(sent) => self.feed(sent, pressed),
                    Route::Swallow | Route::Control | Route::Camera => {}
                    Route::Display { release } => {
                        self.keymap.command_used();
                        if let Some(release) = release {
                            self.feed(release, false);
                        }
                        return true;
                    }
                }
                false
            }
        }

        // The external keyboard's Super is down first, then F7.
        let mut r = Rig::new();
        r.key(EXTERNAL, KEY_LEFTMETA, true, 1_000_000);
        let held = r.down.clone();
        assert!(!held.is_empty(), "Super is held");
        r.key("event5", KEY_LEFTMETA, true, 2_000_000);
        assert!(r.key("event5", KEY_P, true, 2_001_000), "F7 opens Display");
        assert_eq!(r.down, held, "the external Super is still held");
        r.key("event5", KEY_P, false, 2_200_000);
        r.key("event5", KEY_LEFTMETA, false, 3_000_000);
        assert_eq!(r.down, held, "the firmware's late release changes nothing");
        r.key(EXTERNAL, KEY_LEFTMETA, false, 4_000_000);
        assert!(r.down.is_empty(), "and its own release lets go");

        // F7 first, then the external keyboard's Super, held across the
        // firmware's late release.
        let mut r = Rig::new();
        r.key("event5", KEY_LEFTMETA, true, 2_000_000);
        assert!(r.key("event5", KEY_P, true, 2_001_000));
        assert!(r.down.is_empty(), "F7 let go of its own Super");
        r.key(EXTERNAL, KEY_LEFTMETA, true, 2_500_000);
        let held = r.down.clone();
        assert!(!held.is_empty());
        r.key("event5", KEY_LEFTMETA, false, 3_000_000);
        assert_eq!(r.down, held, "the late release is taken, not the external Super");
        r.key(EXTERNAL, KEY_LEFTMETA, false, 4_000_000);
        assert!(r.down.is_empty());

        // Either keyboard can swap Alt and Super. Try both orders of
        // press and release, including an external press before hotplug.
        for (laptop, external) in [(false, false), (true, false), (false, true), (true, true)] {
            for code in [KEY_LEFTALT, KEY_LEFTMETA] {
                for first in [false, true] {
                    let mut r = Rig::new();
                    r.mapped(EXTERNAL, code, true, 0, external);
                    let held = r.down.clone();
                    r.mapped(EXTERNAL, code, false, 1, external);
                    if first {
                        r.unplug("event5");
                        r.mapped(EXTERNAL, code, true, 500, external);
                        assert!(r.keys.add("event5".into(), N_KEY, ASUS));
                    }
                    r.mapped("event5", KEY_LEFTMETA, true, 1000, laptop);
                    if !first {
                        r.mapped(EXTERNAL, code, true, 1200, external);
                    }
                    assert!(r.key("event5", KEY_P, true, 2000));
                    assert_eq!(r.down, held, "laptop swap={laptop}, external swap={external}, key={code}, first={first}");
                    r.key("event5", KEY_P, false, 2500);
                    if first {
                        r.unplug(EXTERNAL);
                    } else {
                        // Changing the profile while held cannot change the release.
                        r.mapped(EXTERNAL, code, false, 3000, !external);
                    }
                    r.key("event5", KEY_A, true, 3500);
                    assert_eq!(r.down, BTreeSet::from([KEY_A]));
                    r.key("event5", KEY_A, false, 4000);
                    r.key("event5", KEY_LEFTMETA, false, 5000);
                    assert!(r.down.is_empty());
                    assert!(!r.keymap.command_held());
                }
            }
        }

        // The laptop owns Super too when the other keyboard lets go first.
        let mut r = Rig::new();
        r.key("event5", KEY_LEFTMETA, true, 1000);
        r.mapped(EXTERNAL, KEY_LEFTALT, true, 1200, true);
        r.mapped(EXTERNAL, KEY_LEFTALT, false, 1400, true);
        assert!(r.keymap.command_held());
        assert!(r.key("event5", KEY_P, true, 2000));
        assert!(r.down.is_empty());

        // Release the external Super while the laptop is away. The
        // laptop's next F7 must not leave Command held.
        let mut r = Rig::new();
        r.key(EXTERNAL, KEY_LEFTMETA, true, 0);
        r.unplug("event5");
        r.key(EXTERNAL, KEY_LEFTMETA, false, 100);
        assert!(r.keys.add("event5".into(), N_KEY, ASUS));
        r.key("event5", KEY_LEFTMETA, true, 1000);
        assert!(r.key("event5", KEY_P, true, 2000));
        assert!(r.down.is_empty());
    }
}
