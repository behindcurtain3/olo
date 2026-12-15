//! The keys that open a program, pressed through the same key dispatch
//! as a keyboard's: a ThinkPad T460s's F9 and F12 (KEY_CONFIG, KEY_FILE),
//! the emoji key, the display key, the notification centre's, the
//! palette's and Mission Control's. They start what they name, and
//! nothing where command shortcuts can't start: over the lock screen, the
//! login screen or in Olo Rescue, or while something else has the keyboard.
use olo_protocol::{Reply, SyntheticEvent as Input, shortcuts::CommandShortcut};
use smithay::{
    backend::input::{InputTime, KeyState},
    input::keyboard::{GrabStartData, KeyboardGrab, KeyboardInnerHandle, Keycode, ModifiersState},
    utils::{SERIAL_COUNTER, Serial},
};

use super::touch_input_tests::{KeyboardLayer, Window, layer_shows};
use crate::{
    desktop::started_by_tests,
    power::{EMOJI_PICKER_LAYER, LOGIN_LAYER, PALETTE_LAYER, keys},
    state::AnvilState,
    test_panels::{HANG_GUARD, Rig, TestBackend, isolated, isolated_with_env},
};

/// The keys that open something, and what each opens.
const OPENING: [(u32, &str); 7] = [
    (keys::CONFIG, "olo-preferences"),
    (keys::FILE, "olo-tracker"),
    (keys::EMOJI_PICKER, "olo-emoji-picker --toggle"),
    (keys::SWITCH_VIDEO_MODE, "olo-preferences display"),
    (keys::NOTIFICATION_CENTER, "olo-notifications --history"),
    (keys::SEARCH, "olo-palette --toggle"),
    (keys::SCALE, "the overview"),
];

fn tap(rig: &mut Rig, key: u32) {
    for pressed in [true, false] {
        assert!(rig.state.synthetic_input(Input::Key { key, pressed }));
    }
}

fn overview_out(rig: &Rig) -> bool {
    rig.state.overview.as_ref().is_some_and(|o| !o.leaving())
}

/// Each key that opens something, pressed in turn: what they opened (the
/// overview put away again).
fn press_every_opening_key(rig: &mut Rig) -> Vec<String> {
    let mut opened = Vec::new();
    for (key, _) in OPENING {
        let out = overview_out(rig);
        tap(rig, key);
        opened.extend(started_by_tests());
        if overview_out(rig) != out {
            opened.push("the overview".to_owned());
            rig.state.toggle_overview();
        }
    }
    opened
}

fn nothing() -> Vec<String> {
    Vec::new()
}

/// Until `namespace`'s layer is gone, under the hang guard.
fn gone(rig: &mut Rig, layer: KeyboardLayer, namespace: &str) {
    drop(layer);
    let deadline = std::time::Instant::now() + HANG_GUARD;
    while layer_shows(rig, namespace) {
        rig.step();
        assert!(std::time::Instant::now() < deadline, "hit the hang guard waiting for the {namespace} layer to go");
    }
}

/// The keyboard held, every key passed on, as an open menu holds it
/// (`PopupKeyboardGrab`).
struct Held(GrabStartData<AnvilState<TestBackend>>);

impl KeyboardGrab<AnvilState<TestBackend>> for Held {
    fn input(
        &mut self,
        data: &mut AnvilState<TestBackend>,
        handle: &mut KeyboardInnerHandle<'_, AnvilState<TestBackend>>,
        keycode: Keycode,
        state: KeyState,
        modifiers: Option<ModifiersState>,
        serial: Serial,
        time: InputTime,
    ) {
        handle.input(data, keycode, state, modifiers, serial, time);
    }

    fn set_focus(&mut self, data: &mut AnvilState<TestBackend>, handle: &mut KeyboardInnerHandle<'_, AnvilState<TestBackend>>, focus: Option<crate::focus::KeyboardFocusTarget>, serial: Serial) {
        handle.set_focus(data, focus, serial);
    }

    fn start_data(&self) -> &GrabStartData<AnvilState<TestBackend>> {
        &self.0
    }

    fn unset(&mut self, _: &mut AnvilState<TestBackend>) {}
}

/// F9 and F12 start Preferences and Tracker, and the window with the
/// keyboard gets neither their press nor their release. Before, both
/// keys went to that window, which did nothing with them. A command
/// shortcut of two keys waiting for its second waits no more: the next
/// key typed in Preferences would have run it.
#[test]
fn the_settings_and_files_keys_start_preferences_and_tracker() {
    isolated("input_handler::program_key_tests::the_settings_and_files_keys_start_preferences_and_tracker", || {
        let mut rig = Rig::start();
        let mut window = Window::framed(&mut rig, 0);
        let element = rig.state.all_windows().into_iter().find(|w| w.app_id() == "olo.test.touch-0").unwrap();
        rig.state.focus_window(&element);
        window.take_keys(&mut rig);
        // (A letter reaches it, so the keys below were kept from a window
        // that has the keyboard.)
        const KEY_A: u32 = 30;
        tap(&mut rig, KEY_A);
        assert_eq!(window.take_keys(&mut rig), [KEY_A, KEY_A]);

        tap(&mut rig, keys::CONFIG);
        tap(&mut rig, keys::FILE);
        assert_eq!(started_by_tests(), ["olo-preferences", "olo-tracker"]);
        assert_eq!(window.take_keys(&mut rig), Vec::<u32>::new(), "the window got a program's key");

        const CTRL: u32 = 29;
        const ALT: u32 = 56;
        const Y: u32 = 21;
        let two_keys = CommandShortcut { name: "Two keys".into(), command: "/bin/sh".into(), keys: vec!["Ctrl+Alt+Y U".into()] };
        assert_eq!(rig.replace_commands(vec![two_keys]), Reply::Ok);
        rig.state.press_physical(&[CTRL, ALT, Y]);
        assert!(rig.state.keymap.chord_waiting().is_some());
        tap(&mut rig, keys::CONFIG);
        assert!(rig.state.keymap.chord_waiting().is_none(), "the shortcut still waited for its second key");
    });
}

/// Where the keyboard isn't free for command shortcuts, no key opens
/// anything: over the login screen, in Olo Rescue, under an open menu,
/// in a window that takes every key (a remote desktop's viewer) or over
/// the lock screen, where the brightness keys still work. Over the
/// Palette or the emoji picker, which take every key, only that one's
/// own key works, and puts it away. Before, F9 and F12 started their
/// programs over all of them.
#[test]
fn no_key_opens_anything_where_the_keyboard_isnt_free() {
    isolated("input_handler::program_key_tests::no_key_opens_anything_where_the_keyboard_isnt_free", || {
        let mut rig = Rig::start();
        assert_eq!(press_every_opening_key(&mut rig), OPENING.map(|(_, opened)| opened), "each key opens what it names");

        let palette = KeyboardLayer::open(&mut rig, PALETTE_LAYER);
        assert_eq!(press_every_opening_key(&mut rig), ["olo-palette --toggle"], "over the Palette");
        gone(&mut rig, palette, PALETTE_LAYER);
        let picker = KeyboardLayer::open(&mut rig, EMOJI_PICKER_LAYER);
        assert_eq!(press_every_opening_key(&mut rig), ["olo-emoji-picker --toggle"], "over the emoji picker");
        gone(&mut rig, picker, EMOJI_PICKER_LAYER);

        let login = KeyboardLayer::open(&mut rig, LOGIN_LAYER);
        assert_eq!(press_every_opening_key(&mut rig), nothing(), "over the login screen");
        gone(&mut rig, login, LOGIN_LAYER);

        rig.state.rescue = Some(crate::rescue::Rescue { real: rig.state.settings.clone(), workspace: 1, before: Default::default(), since: std::time::Instant::now() });
        assert_eq!(press_every_opening_key(&mut rig), nothing(), "in Olo Rescue");
        rig.state.rescue = None;

        let keyboard = rig.state.seat.get_keyboard().unwrap();
        keyboard.set_grab(&mut rig.state, Held(GrabStartData { focus: None }), SERIAL_COUNTER.next_serial());
        assert_eq!(press_every_opening_key(&mut rig), nothing(), "under an open menu");
        keyboard.unset_grab(&mut rig.state);

        let mut window = Window::framed(&mut rig, 0);
        let element = rig.state.all_windows().into_iter().find(|w| w.app_id() == "olo.test.touch-0").unwrap();
        rig.state.focus_window(&element);
        let inhibitor = window.inhibit_shortcuts(&mut rig);
        assert_eq!(press_every_opening_key(&mut rig), nothing(), "in a window that takes every key");
        inhibitor.destroy();
        // Wait for the server to process the release while this window still has focus.
        window.take_keys(&mut rig);
        assert_eq!(press_every_opening_key(&mut rig), OPENING.map(|(_, opened)| opened), "after the window releases shortcuts");
        drop(window);

        let _locker = rig.locker();
        rig.state.lock_screen();
        let before = rig.state.power_status().brightness;
        assert_eq!(press_every_opening_key(&mut rig), nothing(), "over the lock screen");
        tap(&mut rig, keys::BRIGHTNESS_DOWN);
        assert!(rig.state.power_status().brightness < before, "the brightness key works over the lock screen");
    });
}

/// The login screen's own session opens nothing before its window shows
/// (or while it starts again), where no login layer says so yet.
#[test]
fn no_key_opens_anything_in_the_login_screens_session() {
    isolated_with_env("input_handler::program_key_tests::no_key_opens_anything_in_the_login_screens_session", &[("OLO_GREETER", "1")], || {
        let mut rig = Rig::start();
        assert!(!layer_shows(&rig, LOGIN_LAYER));
        assert_eq!(press_every_opening_key(&mut rig), nothing());
    });
}
