#[cfg(feature = "udev")]
use crate::touch_screens::TouchDevice;
use crate::touch_screens::{Contact, Route, Source};

use std::{convert::TryInto, process::Command, sync::atomic::Ordering};

use crate::{AnvilState, focus::PointerFocusTarget};

#[cfg(feature = "udev")]
use crate::udev::UdevData;
#[cfg(feature = "udev")]
use smithay::{backend::renderer::DebugFlags, input::tablet, reexports::wayland_server::Resource};

use smithay::{
    backend::input::{
        self, Axis, AxisSource, Device, DeviceCapability, Event, GestureBeginEvent, GestureEndEvent, GesturePinchUpdateEvent as _, GestureSwipeUpdateEvent as _, InputBackend, InputEvent, InputTime,
        KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, TouchEvent,
    },
    desktop::{WindowSurfaceType, layer_map_for_output, utils::under_from_surface_tree},
    input::{
        keyboard::{FilterResult, KeyboardSource, Keysym, ModifiersState, keysyms as xkb},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
        pointer::{GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent},
        tablet::{TabletDescriptor, TabletSeatTrait},
        touch::{DownEvent, UpEvent},
    },
    reexports::{wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1, wayland_server::protocol::wl_pointer},
    utils::{Logical, Point, SERIAL_COUNTER as SCOUNTER, Serial, Transform},
    wayland::{
        input_method::InputMethodSeat,
        keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat,
        shell::wlr_layer::{KeyboardInteractivity, Layer as WlrLayer},
        virtual_keyboard::{VirtualKeyboardBackend, VirtualKeyboardHandler, VirtualKeyboardSpecialEvent},
    },
};

use smithay::backend::input::AbsolutePositionEvent;

/// The left button (linux/input-event-codes.h), a finger on the touch
/// screen being the pointer presses.
const BTN_LEFT: u32 = 0x110;

#[cfg(feature = "winit")]
use smithay::output::Output;
use tracing::{debug, error, info, warn};

use crate::state::Backend;
#[cfg(feature = "udev")]
use smithay::{
    backend::{
        input::{PointerMotionEvent, ProximityState, TabletToolButtonEvent, TabletToolEvent, TabletToolProximityEvent, TabletToolTipEvent, TabletToolTipState},
        session::Session,
    },
    input::pointer::RelativeMotionEvent,
    reexports::wayland_server::DisplayHandle,
    wayland::{
        pointer_constraints::{PointerConstraint, with_pointer_constraint},
        seat::WaylandFocus,
    },
};

impl<BackendData: Backend> AnvilState<BackendData> {
    // Allow in this method because of existing usage
    #[allow(clippy::uninlined_format_args)]
    fn process_common_key_action(&mut self, action: KeyAction) {
        match action {
            KeyAction::None => (),

            KeyAction::Quit => {
                info!("Quitting.");
                self.running.store(false, Ordering::SeqCst);
            }

            KeyAction::Run(cmd) => {
                info!(cmd, "Starting program");

                let mut program = Command::new(&cmd);
                crate::realtime::start_off_kept(&mut program);
                if let Err(e) = program.envs(self.socket_name.clone().map(|v| ("WAYLAND_DISPLAY", v))).spawn() {
                    error!(cmd, err = %e, "Failed to start program");
                }
            }

            KeyAction::ToggleDecorations => {
                for element in self.space.elements() {
                    #[allow(irrefutable_let_patterns)]
                    if let Some(toplevel) = element.0.toplevel() {
                        let mode_changed = toplevel.with_pending_state(|state| {
                            if let Some(current_mode) = state.decoration_mode {
                                let new_mode = if current_mode == zxdg_toplevel_decoration_v1::Mode::ClientSide {
                                    zxdg_toplevel_decoration_v1::Mode::ServerSide
                                } else {
                                    zxdg_toplevel_decoration_v1::Mode::ClientSide
                                };
                                state.decoration_mode = Some(new_mode);
                                true
                            } else {
                                false
                            }
                        });

                        if mode_changed && toplevel.is_initial_configure_sent() {
                            toplevel.send_pending_configure();
                        }
                    }
                }
            }

            _ => unreachable!("Common key action handler encountered backend specific action {:?}", action),
        }
    }

    fn keyboard_key_to_action<B: InputBackend>(&mut self, evt: B::KeyboardKeyEvent) -> KeyAction {
        let key = evt.key_code().raw().saturating_sub(8);
        // The power button: the computer's own does what Preferences ▸
        // Keyboard says (power_button.rs); another keyboard's power key,
        // nothing.
        if key == crate::power_button::KEY_POWER {
            if crate::power_button::built_in(evt.device().syspath().as_deref()) {
                self.power_button(evt.state() == KeyState::Pressed);
            }
            return KeyAction::None;
        }
        // A security key's typing goes to nobody, but three touches in a
        // row (security_key.rs).
        if !self.security_key_ids.is_empty() && evt.device().usb_id().is_some_and(|id| self.security_key_ids.contains(&id)) {
            let pressed = evt.state() == KeyState::Pressed;
            let typing = self.settings.security.keys.three_touches_type;
            if let Some(keys) = self.security_key_taps.feed(key, pressed, std::time::Instant::now(), typing) {
                let time = Event::time(&evt);
                for (k, p) in keys {
                    let _ = self.physical_key(k, p, time);
                }
            }
            return KeyAction::None;
        }
        // An ASUS laptop's own keyboard: its display, camera and ASUS keys
        // (asus_keys.rs).
        let pressed = evt.state() == KeyState::Pressed;
        let swap = &self.settings.keyboard.swap_alt_super;
        let key = match self.asus_rows.route(|| evt.device().id(), key, pressed, Event::time(&evt).micros(), self.settings.keyboard.asus_display_key(), |key| as_swapped(swap, || evt.device().name(), key)) {
            crate::asus_keys::Route::Pass => key,
            crate::asus_keys::Route::Modifier(sent) => sent,
            crate::asus_keys::Route::Swallow => return KeyAction::None,
            crate::asus_keys::Route::Display { release } => {
                // (The firmware's Super is let go now, not a tap: no
                // palette; its own release later is taken. Let go as it
                // was passed on: Alt, where this keyboard's Alt and Super
                // change places; not at all where another keyboard holds
                // it too. Nothing opens over the lock screen.)
                self.keymap.command_used();
                if let Some(release) = release {
                    let _ = self.physical_key(release, false, Event::time(&evt));
                }
                if !self.lock.locked() {
                    self.spawn_program("olo-preferences", &["display"]);
                }
                return KeyAction::None;
            }
            crate::asus_keys::Route::Control => {
                if !self.lock.locked() {
                    self.spawn_program("olo-preferences", &["power"]);
                }
                return KeyAction::None;
            }
            crate::asus_keys::Route::Camera => {
                self.camera_key();
                return KeyAction::None;
            }
        };
        // A keyboard with Apple's row (a Magic Keyboard, a MacBook's own):
        // its top row (F-keys first, if chosen for it), its Do Not
        // Disturb key, its Globe key alone (apple_keys.rs).
        let route = self.apple_rows.route(
            || evt.device().id(),
            key,
            || {
                let fkeys = &self.settings.keyboard.fkeys_first;
                !fkeys.is_empty() && fkeys.contains(&evt.device().name())
            },
        );
        let key = if let Some(route) = route {
            use crate::apple_keys::RowKey;
            let pressed = evt.state() == KeyState::Pressed;
            if self.globe.feed(key, pressed, std::time::Instant::now()) && self.settings.keyboard.globe_emoji {
                self.spawn_program("olo-emoji-picker", &["--toggle"]);
            }
            match route {
                RowKey::Key(code) => code,
                RowKey::Globe => return KeyAction::None,
                RowKey::DoNotDisturb => {
                    if pressed {
                        self.toggle_do_not_disturb();
                    }
                    return KeyAction::None;
                }
            }
        } else {
            key
        };
        self.physical_key(key, pressed, Event::time(&evt))
    }

    /// A ring where the pointer is, when clicks are shown (`showing`).
    fn show_click(&mut self) {
        self.zoom_click();
        if !crate::showing::clicks() {
            return;
        }
        let at = self.pointer.current_location();
        if let Some(o) = self.space.output_under(at).next()
            && let Some(g) = self.space.output_geometry(o)
        {
            crate::showing::click(o, at - g.loc.to_f64());
        }
        self.backend_data.wake(None);
    }

    /// A press, for a recording's zoom that follows clicks (`zoom`): in
    /// around it, and the displays woken once the hold is up (a timer at
    /// a time, put off while clicks and keys hold it).
    fn zoom_click(&mut self) {
        let at = self.pointer.current_location();
        let Some((o, g)) = self.space.output_under(at).next().and_then(|o| self.space.output_geometry(o).map(|g| (o.clone(), g))) else { return };
        if !crate::zoom::click(&o.name(), at - g.loc.to_f64(), g.size.to_f64()) {
            return;
        }
        self.backend_data.wake(None);
        if !self.zoom_timer {
            self.zoom_timer = true;
            use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
            let _ = self.handle.insert_source(Timer::from_duration(crate::zoom::HOLD), |_, _, state| match crate::zoom::hold_left() {
                Some(left) => TimeoutAction::ToDuration(left + std::time::Duration::from_millis(10)),
                None => {
                    state.zoom_timer = false;
                    state.backend_data.wake(None);
                    TimeoutAction::Drop
                }
            });
        }
    }

    /// Physical `key` pressed while keys are shown (`showing`): its chord
    /// put up as the keyboard profile writes it, if it's one (⌃, ⌥ or ⌘
    /// held) or a key shown alone; typing never.
    fn show_chord(&mut self, key: u32) {
        let chord = self.keymap.chord_now(key);
        let modified = chord.ctrl || chord.alt || chord.cmd;
        let modifier = matches!(key, 29 | 97 | 42 | 54 | 56 | 100 | 125 | 126 | 58);
        if modifier || !olo_protocol::Chord::known_key(key) || !(modified || crate::showing::shown_alone(key)) {
            return;
        }
        let label = chord.label(self.settings.keyboard.profile.platform);
        let at = self.pointer.current_location();
        if let Some(o) = self.space.output_under(at).next().or_else(|| self.space.outputs().next()).cloned() {
            crate::showing::chord(&o, label);
        }
        self.backend_data.wake(None);
    }

    /// A key from a device (or a test): map it (⌘, Caps Lock, …), act on
    /// app_server's own chords and send the rest to the focused client.
    fn physical_key(&mut self, key: u32, pressed: bool, time: InputTime) -> KeyAction {
        if pressed {
            crate::contacts::note_key();
            if crate::showing::keys() {
                self.show_chord(key);
            }
            crate::zoom::key();
        }
        // Escape while something is dragged: the drag ends, nothing
        // dropped (and the Escape reaches nobody).
        const KEY_ESC: u32 = 1;
        if key == KEY_ESC {
            if pressed && self.escape_drag() {
                self.escaped = true;
                return KeyAction::None;
            }
            if !pressed && std::mem::take(&mut self.escaped) {
                return KeyAction::None;
            }
        }
        // A window being dragged: a place's letter puts it there
        // (`shell::snap`).
        if self.snap_key(key, pressed) {
            return KeyAction::None;
        }
        // Olo Rescue's keys, before anything else sees them (rescue.rs).
        match self.rescue_chord.feed(key, pressed) {
            crate::rescue::Fed::Pass => {}
            crate::rescue::Fed::Swallow => return KeyAction::None,
            crate::rescue::Fed::Rescue => {
                // (Super let go now is no tap: no palette.)
                self.keymap.command_used();
                self.rescue_chord();
                return KeyAction::None;
            }
        }
        if self.media_key(key, pressed) {
            return KeyAction::None;
        }
        if self.rescue.is_none() && !self.lock.locked() && (self.accents_key(key, pressed) || self.hints_key(key, pressed) || self.overview_key(key, pressed)) {
            return KeyAction::None;
        }
        let mut opts = crate::keymap::Options::from(&self.settings.keyboard);
        opts.commands = !self.commands.is_empty() && self.commands_live();
        let focused = self.focused_window();
        opts.frame_tabs = self.bundles.active() && (focused.as_ref().is_some_and(|w| w.has_bundle()) || self.focused_bundle().is_some());
        // A key for the window with the keyboard (typed, or a shortcut):
        // its display is the active one again, not one pressed on since.
        if pressed && focused.is_some() && self.pressed_display.is_some() && !olo_protocol::shortcuts::MODIFIER_KEYS.contains(&key) {
            self.pressed_display = None;
        }
        // (The focused app's own keys of two parts, if the profile has any.)
        if !self.app_chords.is_empty() {
            let app = focused.as_ref().map(|w| w.app_id()).unwrap_or_default();
            self.chord_focus(&app);
        }
        let focus = focused.map_or(crate::keymap::Focus::Olo, |w| crate::keymap::Focus::of(&w.app_id(), &self.settings.keyboard.terminal_apps, &self.settings.keyboard.browser_apps));
        let outs = self.keymap.feed(key, pressed, std::time::Instant::now(), opts, focus);
        // ⌘ on a tab's cut title: its tip at once (`tabtip`).
        if pressed && self.keymap.command_held() {
            self.tab_tip_now();
        }
        let mut action = KeyAction::None;
        for out in outs {
            match out {
                crate::keymap::Out::Key(k, p) => {
                    // A held letter's release: its program heard it let
                    // up as its accents came (`accents`).
                    if !p && self.accents_letter_released(k) {
                        continue;
                    }
                    let state = if p { KeyState::Pressed } else { KeyState::Released };
                    match self.client_key((k + 8).into(), state, time) {
                        KeyAction::None => {}
                        a => action = a,
                    }
                }
                // Switching apps, Find and the like stay off while locked.
                crate::keymap::Out::Action(a) if !self.lock.locked() => self.keymap_action(a),
                crate::keymap::Out::Action(_) => {}
                crate::keymap::Out::Recorded(chord) => {
                    let keys = chord.map(|c| c.map(|c| c.to_string()).unwrap_or_default());
                    self.ipc.broadcast(olo_protocol::Event::ShortcutRecorded { keys });
                }
                // (Nor in Rescue: what took them is put away.)
                crate::keymap::Out::Grabbed(chord, pressed) if !self.lock.locked() && self.rescue.is_none() => self.key_grabbed(chord, pressed),
                crate::keymap::Out::Grabbed(..) => {}
            }
        }
        action
    }

    /// Whether the person's command shortcuts may start now. They don't
    /// at the lock screen, at the login screen (`desktop::greeter_session`)
    /// or in Rescue. They don't while the keyboard is with a layer (the
    /// Palette, a menu of Deskbar's), a menu or a window that inhibits
    /// shortcuts, and then their keys reach whoever has it.
    pub(crate) fn commands_live(&self) -> bool {
        self.keyboard_free_for(None)
    }

    /// Whether the keyboard is free for a key of app_server's own to start
    /// something, as for command shortcuts (`commands_live`). The layer
    /// named `own` (the Palette's, `"palette"`) may have it: the key is
    /// its own, and puts it away.
    pub(crate) fn keyboard_free_for(&self, own: Option<&str>) -> bool {
        if self.rescue.is_some() || self.lock.locked() || crate::desktop::greeter_session() {
            return false;
        }
        let is_own = |surface: &crate::focus::WlSurface| {
            own.is_some_and(|own| self.space.outputs().any(|o| layer_map_for_output(o).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).is_some_and(|l| l.namespace() == own)))
        };
        let exclusive = self.layer_shell_state.layer_surfaces().any(|layer| {
            layer.with_cached_state(|data| data.keyboard_interactivity == KeyboardInteractivity::Exclusive && matches!(data.layer, WlrLayer::Top | WlrLayer::Overlay)) && !is_own(layer.wl_surface())
        });
        if exclusive {
            return false;
        }
        let Some(keyboard) = self.seat.get_keyboard() else { return true };
        // (A menu open holds the keyboard: `PopupKeyboardGrab`.)
        if keyboard.is_grabbed() {
            return false;
        }
        match keyboard.current_focus() {
            Some(crate::focus::KeyboardFocusTarget::LayerSurface(l)) if own.is_some_and(|own| l.namespace() == own) => true,
            focus => self.keyboard_free_for_commands(focus.as_ref()),
        }
    }

    /// Whether the keyboard with `focus` is free for command shortcuts:
    /// nobody's, a window's (one that doesn't inhibit shortcuts) or a
    /// frame's, never a menu's, a layer's or the lock screen's.
    pub(crate) fn keyboard_free_for_commands(&self, focus: Option<&crate::focus::KeyboardFocusTarget>) -> bool {
        use crate::focus::KeyboardFocusTarget as K;
        match focus {
            None | Some(K::Bundle(_)) => true,
            Some(K::Popup(_) | K::LayerSurface(_) | K::Surface(_)) => false,
            Some(K::Window(w)) => !w.wl_surface().and_then(|s| self.seat.keyboard_shortcuts_inhibitor_for_surface(&s)).is_some_and(|i| i.is_active()),
        }
    }

    /// Escape, with something dragged: a drag-and-drop ends with nothing
    /// dropped (its source told it was cancelled, the window it was over
    /// that it left), a window being moved goes back where it was. False
    /// when nothing is.
    fn escape_drag(&mut self) -> bool {
        if self.cancel_bundle_drag() {
            return true;
        }
        let pointer = self.pointer.clone();
        let moving = pointer.with_grab(|_, g| g.downcast_ref::<crate::shell::PointerMoveSurfaceGrab<BackendData>>().is_some_and(|m| m.started || m.bundle_tab.is_some())).unwrap_or(false);
        if !(moving || self.dragging) {
            return false;
        }
        info!(moving, "Escape: the drag ends");
        self.move_cancelled = moving;
        pointer.unset_grab(self, SCOUNTER.next_serial(), InputTime::now());
        true
    }

    fn keymap_action(&mut self, action: crate::keymap::Action) {
        use crate::keymap::Action as A;
        let action = match (self.rescue.is_some(), crate::rescue::in_rescue(action)) {
            (false, _) => action,
            (true, Some(a)) => a,
            (true, None) => {
                debug!(?action, "not in Olo Rescue");
                return;
            }
        };
        debug!(?action, "keymap action");
        match action {
            A::NextApp { back, all } => self.twitch_step(true, all, back),
            A::NextWindow { back } => self.twitch_step(false, true, back),
            A::SwitchDone => self.twitch_done(),
            A::SwitchMove { dx, dy } => self.twitch_move(dx, dy),
            A::SwitchPick(c) => self.twitch_pick(c),
            A::SwitchCancel => self.twitch_cancel(),
            A::Palette => self.shortcut(olo_protocol::Shortcut::Palette),
            A::Shortcut(s) => self.shortcut(s),
            A::Hints => self.toggle_hints(),
            A::HintsAhead => self.hints_ahead(),
            A::ChordBegun(first) => self.chord_begun(first),
            A::ChordEnded => self.chord_ended(),
            A::AppCommand(id) => self.app_command(id),
        }
    }

    /// One of the shortcuts in the settings.
    fn shortcut(&mut self, shortcut: olo_protocol::Shortcut) {
        self.run_shortcut(shortcut, None);
    }

    /// A shortcut, done to `target` (or the focused window).
    pub fn run_shortcut(&mut self, shortcut: olo_protocol::Shortcut, target: Option<crate::shell::WindowElement>) {
        let focused = target.or_else(|| self.focused_window()).or_else(|| self.focused_bundle());
        self.run_shortcut_at(shortcut, focused, None);
    }

    /// An explicit display takes the place of a focused window when the
    /// Palette opened over the desktop.
    pub(crate) fn run_shortcut_at(&mut self, shortcut: olo_protocol::Shortcut, focused: Option<crate::shell::WindowElement>, output: Option<Output>) {
        use olo_protocol::Shortcut as S;
        if let Some(w) = focused.as_ref().filter(|w| w.has_bundle()) {
            match shortcut {
                S::NextTab | S::PreviousTab => return self.cycle_bundle(w, shortcut == S::PreviousTab),
                // The panel has no close target. A request by window ID
                // goes straight to close_window, even for a bundled tab.
                S::CloseWindow if w.frame_keyboard() => return,
                S::Hide if w.frame_keyboard() => {
                    let _ = self.hide_bundle_group(w);
                    return;
                }
                _ => {}
            }
        }
        // On replug, the window goes back unless someone moved it while
        // its display was away. A shortcut can leave it where it was.
        let moved = |changed: bool| {
            if changed && let Some(w) = &focused {
                w.meta().moved_by_hand();
            }
        };
        let workspaces = self.settings.workspace_count.max(1);
        // (A part zoom's own frame to go back to, taken before Focus or
        // full screen is left below: left first, the screen-sized buffer
        // the window still had was taken for it: Astra's review,
        // 2026-11-29.)
        let own_before = if matches!(shortcut, S::ZoomTo75 | S::ZoomTo50) { focused.as_ref().and_then(|w| self.own_frame_before_leaving(w)) } else { None };
        // Arranging leaves Focus mode (which zooms every window) first.
        if matches!(
            shortcut,
            S::Tile(_)
                | S::ZoomVertical
                | S::ZoomHorizontal
                | S::ZoomTo75
                | S::ZoomTo50
                | S::Restore
                | S::RestoreOrHide
                | S::Center
                | S::TileAll
                | S::ZoomAll
                | S::CascadeAll
                | S::FanOut
                | S::CascadeOthers
                | S::FanOutOthers
        ) {
            self.arranging(focused.as_ref().and_then(|w| self.window_output(w)));
        }
        match shortcut {
            S::Command(n) => {
                if let Some(c) = self.commands.get(usize::from(n)) {
                    self.spawn_command(&c.name, &c.command);
                }
            }
            // Resident: a second start hands --toggle to the running one.
            S::Palette => self.spawn_program("olo-palette", &["--toggle"]),
            S::EmojiPicker => self.spawn_program("olo-emoji-picker", &["--toggle"]),
            S::Find => {
                // Bring back an open Find window rather than stacking more.
                let open = self.all_windows().into_iter().find(|w| w.app_id() == "olo.tracker" && w.title() == "Find");
                match open {
                    Some(w) => self.restore(&w),
                    None => self.spawn_program("olo-tracker", &["--find"]),
                }
            }
            S::Lock => self.lock_screen(),
            S::Overview => self.toggle_overview(),
            S::AppOverview => self.toggle_app_overview(focused),
            // From the palette or an agent, with no keys to hold: a quick
            // press and release, to the app (or window) before.
            S::SwitchApps | S::SwitchAppsHere | S::SwitchWindows => {
                self.twitch_step(shortcut != S::SwitchWindows, shortcut != S::SwitchAppsHere, false);
                self.twitch_done();
            }
            S::ShortcutHelp => self.spawn_program("olo-palette", &["--shortcuts"]),
            S::ActivityMonitor => {
                let open = self.all_windows().into_iter().find(|w| w.app_id() == "olo.activity");
                match open {
                    Some(w) => self.restore(&w),
                    None => self.spawn_program("olo-activity", &[]),
                }
            }
            S::HideApp => {
                // Its windows on this display: those on another are
                // theirs to hide.
                let Some(focused) = focused else { return };
                let (app, here) = (focused.app_id(), self.window_output(&focused));
                let windows: Vec<_> = self.all_windows().into_iter().filter(|w| w.app_id() == app && self.shows(w) && self.window_output(w) == here).collect();
                for w in &windows {
                    self.minimize_window(w);
                }
            }
            S::SendToBack => {
                if let Some(w) = focused {
                    self.send_to_back(&w);
                }
            }
            S::CloseWindow => {
                if let Some(w) = focused {
                    self.close_window(&w);
                }
            }
            // Deskbar folded away or back, as its button does it (every
            // display's; saved, so it stays so). Only at the top right.
            S::ToggleDeskbar => {
                let mut settings = self.settings.clone();
                if toggle_deskbar_folded(&mut settings.deskbar) {
                    self.set_settings(settings);
                }
            }
            S::Caffeinate => {
                let on = !self.power.caffeinated();
                self.set_caffeinated(on, None, false);
                let detail = if on { "Until you turn it off" } else { "Sleeps when idle" };
                self.show_indicator(crate::osd::Indicator::Caffeinated { on, detail: detail.into() });
            }
            S::ScreenshotScreen => self.spawn_program("olo-screenshot", &["--silent"]),
            // The target by id: from the palette, the palette is active.
            S::ScreenshotWindow => match &focused {
                Some(w) => self.spawn_program("olo-screenshot", &["--silent", "--window", &w.meta().id.to_string()]),
                None => self.spawn_program("olo-screenshot", &["--silent", "--window"]),
            },
            S::ScreenshotRegion => self.spawn_program("olo-screenshot", &["--region"]),
            // Started, or the one going finished (olo-screenshot knows).
            S::ScreenRecording => self.spawn_program("olo-screenshot", &["--toggle-record"]),
            S::ScreenshotApp => {
                let open = self.all_windows().into_iter().find(|w| w.app_id() == "olo.screenshot");
                match open {
                    Some(w) => self.restore(&w),
                    None => self.spawn_program("olo-screenshot", &[]),
                }
            }
            S::TileAll => {
                if !self.auto_balance() {
                    self.tile_all();
                }
            }
            S::AutoTile | S::FocusMode => {
                use olo_protocol::WindowingMode as M;
                let mode = if shortcut == S::AutoTile { M::AutoTiling } else { M::Focus };
                let Some(o) = self.active_output() else { return };
                let to = if self.mode_now(&o) == mode { M::Standard } else { mode };
                let now = self.set_windowing_mode(to, None, Some(o));
                self.show_indicator(crate::osd::Indicator::Mode(now));
            }
            S::ZoomAll => self.zoom_all(),
            // Arrangements that aren't tiles: auto-tiling off there first.
            S::CascadeAll | S::FanOut | S::CascadeOthers | S::FanOutOthers => {
                let keep = matches!(shortcut, S::CascadeOthers | S::FanOutOthers).then_some(focused).flatten();
                let output = keep.as_ref().and_then(|w| self.window_output(w)).or_else(|| self.active_output());
                if let Some(o) = output.filter(|o| self.auto_on(o, self.showing(o))) {
                    self.set_auto_tiling(Some(false), None, Some(o));
                    self.show_indicator(crate::osd::Indicator::Mode(olo_protocol::WindowingMode::Standard));
                }
                match shortcut {
                    S::CascadeAll | S::CascadeOthers => self.cascade_all(keep.as_ref()),
                    _ => self.fan_out(keep.as_ref()),
                }
            }
            S::UndoArrangement => self.undo_window_arrangement(),
            S::RedoArrangement => self.redo_window_arrangement(),
            S::ShowDesktop => self.show_desktop(),
            // The active display's workspaces; the others stay as they are.
            S::NextWorkspace => self.switch_workspace((self.workspace() + 1).min(workspaces - 1)),
            S::PreviousWorkspace => self.switch_workspace(self.workspace().saturating_sub(1)),
            S::Workspace(i) => self.switch_workspace(u32::from(i)),
            // Along its display's workspaces.
            S::WindowToNextWorkspace | S::WindowToPreviousWorkspace => {
                let Some(w) = focused else { return };
                let here = self.workspace_of(&w);
                let to = if shortcut == S::WindowToNextWorkspace { (here + 1).min(workspaces - 1) } else { here.saturating_sub(1) };
                if to != here {
                    w.meta().moved_by_hand();
                    self.remember_moves(std::slice::from_ref(&w), &format!("Move to Workspace {}", to + 1));
                    self.move_to_workspace(&w, to);
                    self.restore(&w);
                }
            }
            S::WindowToWorkspace(i) => {
                let Some(w) = focused else { return };
                let to = u32::from(i);
                if to < workspaces && to != self.workspace_of(&w) {
                    w.meta().moved_by_hand();
                    self.remember_moves(std::slice::from_ref(&w), &format!("Move to Workspace {}", to + 1));
                    self.move_to_workspace(&w, to);
                    self.restore(&w);
                }
            }
            S::RollUp => {
                if let Some(w) = focused {
                    self.toggle_rolled(&w);
                }
            }
            S::NextTab | S::PreviousTab => {
                // From the palette or an agent: the keys the shortcut
                // stands for (keymap.rs), typed into the window.
                let Some(w) = focused else { return };
                if self.focused_window().as_ref() != Some(&w) {
                    self.focus_window(&w);
                }
                use crate::keymap::code::{LEFTCTRL, LEFTSHIFT, TAB};
                let keys: &[u32] = if shortcut == S::PreviousTab { &[LEFTCTRL, LEFTSHIFT, TAB] } else { &[LEFTCTRL, TAB] };
                let time = InputTime::now();
                for (&k, pressed) in keys.iter().map(|k| (k, true)).chain(keys.iter().rev().map(|k| (k, false))) {
                    let state = if pressed { KeyState::Pressed } else { KeyState::Released };
                    self.client_key((k + 8).into(), state, time);
                }
            }
            S::Float => {
                let Some(w) = focused else { return };
                let floats = self.floats(&w);
                self.set_floating(&w, Some(!floats));
            }
            // Alone: out of its group, if it's in one (the window menu's
            // Float ▸ This Window).
            S::FloatAlone => {
                let Some(w) = focused else { return };
                let floats = self.floats(&w);
                self.float_window(&w, Some(!floats), true);
            }
            // Its app's windows always, or no longer (Float ▸ Always).
            S::FloatApp => {
                let Some(app_id) = focused.map(|w| w.app_id()).filter(|a| !a.is_empty()) else { return };
                let always = self.settings.tiling.floating_apps.iter().any(|a| *a == app_id);
                self.set_app_floating(&app_id, !always);
            }
            // Main and Stack's; nothing where the tiles aren't laid out so.
            S::MakeMain | S::PinMain => {
                let Some(w) = &focused else { return };
                let was_main = self.is_main(w);
                let made = if shortcut == S::MakeMain { self.make_main(w) } else { self.pin_main(w, None) };
                moved(made && !was_main);
            }
            S::SwapMain => {
                let was_main = focused.as_ref().is_some_and(|w| self.is_main(w));
                if self.swap_main(output.or_else(|| focused.as_ref().and_then(|w| self.window_output(w)))) {
                    moved(focused.as_ref().is_some_and(|w| self.is_main(w) != was_main));
                }
            }
            // Auto-tiling's layouts round, on the active display's workspace.
            S::NextLayout | S::PreviousLayout => {
                if let Some(o) = self.active_output() {
                    let ws = self.showing(&o);
                    let now = self.settings.tiling.layout_of(ws, &crate::desktop::display_key(&o));
                    let all = olo_protocol::TilingLayout::ALL;
                    let i = all.iter().position(|l| *l == now).unwrap_or(0);
                    let next = if shortcut == S::NextLayout { all[(i + 1) % all.len()] } else { all[(i + all.len() - 1) % all.len()] };
                    self.set_tiling_layout(next, Some(ws), Some(o));
                }
            }
            // How many main windows Main and Stack has on the active
            // display's workspace.
            S::MoreMains | S::FewerMains => {
                if let Some(o) = self.active_output() {
                    let ws = self.showing(&o);
                    let now = self.settings.tiling.main_count_of(ws, &crate::desktop::display_key(&o));
                    let count = if shortcut == S::MoreMains { now + 1 } else { now.saturating_sub(1) };
                    self.set_main_count(count, Some(ws), Some(o));
                }
            }
            S::ColumnWidth => {
                if let Some(w) = &focused {
                    moved(self.column_width(w, None));
                }
            }
            S::Preselect(dir) => {
                if let Some(w) = focused {
                    self.preselect(&w, dir);
                }
            }
            S::FocusInOrder(forward) => {
                self.in_order_step(focused, crate::shell::autotile::OrderStep::Focus(forward), output);
            }
            S::SwapInOrder(forward) => {
                moved(self.in_order_step(focused.clone(), crate::shell::autotile::OrderStep::Swap(forward), None));
            }
            S::RotateWindows(on) => {
                if self.in_order_step(focused.clone(), crate::shell::autotile::OrderStep::Rotate(on), None) {
                    moved(focused.as_ref().is_some_and(|w| self.auto_tiled(w)));
                }
            }
            S::AllWorkspaces => {
                if let Some(w) = focused {
                    let on = !w.meta().all_workspaces.get();
                    self.set_all_workspaces(&w, on);
                }
            }
            S::ToScratchpad => {
                if let Some(w) = focused {
                    self.toggle_scratch(&w);
                }
            }
            S::Scratchpad => {
                self.show_scratchpad();
            }
            S::BiggerMain | S::SmallerMain => {
                self.grow_main(shortcut == S::BiggerMain);
            }
            // Reshaping the arrangement (shell/reshape.rs).
            S::RotateTiles(cw) => {
                self.reshape_tiles(None, crate::shell::autotile::Reshape::Rotate(cw));
            }
            S::FlipTiles(across) => {
                self.reshape_tiles(None, crate::shell::autotile::Reshape::Flip(across));
            }
            S::EvenOutTiles => {
                self.reshape_tiles(None, crate::shell::autotile::Reshape::EvenOut);
            }
            S::ToggleSplit => {
                if let Some(w) = &focused {
                    moved(self.toggle_split(w));
                }
            }
            // A step of the space between arranged windows, as Preferences'
            // slider has it (0 to 48), saved and laid out at once.
            S::MoreGap | S::LessGap => {
                let mut settings = self.settings.clone();
                let gap = settings.tiling.gap as i32 + if shortcut == S::MoreGap { 4 } else { -4 };
                settings.tiling.gap = gap.clamp(0, 48) as u32;
                if settings.tiling.gap != self.settings.tiling.gap {
                    self.set_settings(settings);
                }
            }
            // By direction (shell/directional.rs).
            S::Focus(dir) => {
                self.focus_toward(focused, dir, output);
            }
            S::Swap(dir) => {
                if let Some(w) = &focused {
                    moved(self.swap_toward(w, dir));
                }
            }
            S::Resize(dir) => {
                if let Some(w) = &focused {
                    moved(self.resize_toward(w, dir));
                }
            }
            S::Tile(_) | S::Zoom | S::ZoomVertical | S::ZoomHorizontal | S::ZoomTo75 | S::ZoomTo50 | S::Restore | S::RestoreOrHide | S::Center | S::Hide | S::NextDisplay | S::PreviousDisplay => {
                let Some(w) = focused else { return };
                // Windows' ⊞↓: a window arranged goes back to its own
                // size, one at its own size hides.
                let shortcut = match shortcut {
                    S::RestoreOrHide if self.arranged(&w) => S::Restore,
                    S::RestoreOrHide => S::Hide,
                    s => s,
                };
                if shortcut == S::Hide {
                    return self.minimize_window(&w);
                }
                self.front_of_group(&w);
                if matches!(shortcut, S::NextDisplay | S::PreviousDisplay) {
                    return self.window_to_next_output(&w, shortcut == S::PreviousDisplay);
                }
                // The client may still be drawing the old size, or the
                // window may have only started gliding to its new frame.
                let destination = |s: &Self| s.glide_goal(&w).map(|(to, _)| to).or_else(|| s.heading_frame(&w));
                let before = destination(self);
                // Full screen: Restore leaves it (back where it was); the
                // other arrangements leave it first. (Sent to another
                // display, it fills that one; hidden, it stays so.)
                if w.meta().fullscreen.get() || crate::shell::autotile::fullscreen(&w) {
                    self.leave_fullscreen(&w);
                    w.meta().moved_by_hand();
                    if shortcut == S::Restore {
                        return;
                    }
                }
                match shortcut {
                    // (Where a shortcut puts one window, it glides: `glide`.)
                    S::Tile(tile) => {
                        if self.auto_tile_window(&w, tile) {
                            w.meta().moved_by_hand();
                        } else {
                            self.glided(|s| s.tile_window(&w, tile));
                        }
                    }
                    // Unzooming puts it back in its tile, if it was
                    // tiled (Restore goes back to its own frame).
                    S::Zoom => self.toggle_zoom(&w),
                    S::ZoomVertical | S::ZoomHorizontal => {
                        let axis = if shortcut == S::ZoomVertical { crate::shell::tiling::Axis::Vertical } else { crate::shell::tiling::Axis::Horizontal };
                        if self.auto_zoom_along(&w, axis) {
                            w.meta().moved_by_hand();
                        } else {
                            self.toggle_zoom_along(&w, axis);
                        }
                    }
                    // To a part of the display, in its middle: a tile
                    // floats over the tiles first (Ben, 2026-11-20: "if
                    // in tiling mode and it's not already a floated
                    // window choosing that should float it too").
                    S::ZoomTo75 | S::ZoomTo50 => {
                        // (Its own frame as it is before floating: what
                        // Restore takes it back to; as it was before Focus
                        // or full screen was left, above.)
                        let own = own_before.or_else(|| self.own_frame(&w));
                        if self.auto_tiled(&w) {
                            self.set_floating(&w, Some(true));
                        }
                        let part = if shortcut == S::ZoomTo75 { 0.75 } else { 0.5 };
                        self.glided(|s| s.zoom_to_part(&w, part, own));
                    }
                    // A tile given its own frame floats over the tiles.
                    S::Restore | S::Center => {
                        if self.auto_tiled(&w) {
                            self.set_floating(&w, Some(true));
                        }
                        if shortcut == S::Restore {
                            self.glided(|s| s.restore_frame(&w));
                        } else {
                            self.glided(|s| s.center_window(&w));
                        }
                    }
                    _ => {}
                }
                if destination(self) != before {
                    w.meta().moved_by_hand();
                }
            }
        }
    }

    /// A held key let up for the program with the keyboard, before the
    /// person lets it go (`accents`: its repeat stops as a letter's
    /// accents come up).
    pub(crate) fn client_key_release(&mut self, keycode: smithay::input::keyboard::Keycode) {
        let _ = self.client_key(keycode, KeyState::Released, InputTime::now());
    }

    fn client_key(&mut self, keycode: smithay::input::keyboard::Keycode, state: KeyState, time: InputTime) -> KeyAction {
        debug!(?keycode, ?state, "key");
        let serial = SCOUNTER.next_serial();
        let mut suppressed_keys = self.suppressed_keys.clone();
        let keyboard = self.seat.get_keyboard().unwrap();

        // Twitcher, a layer or the lock screen can move focus while a
        // panel key is down. The new client saw the modifiers on enter.
        // Tell it when they change, but keep the release in the frame.
        if self.bundles.keys.contains(&keycode.raw()) {
            let result = keyboard.input_intercept(KeyboardSource::MAIN, self, keycode, state, |_, _, _| ());
            if state == KeyState::Released {
                self.bundles.keys.remove(&keycode.raw());
                if result.is_some_and(|(_, modifiers_changed)| modifiers_changed) {
                    keyboard.advertise_modifier_state(self);
                }
            }
            return KeyAction::None;
        }

        // Locked: keys go to the lock screen and nowhere else.
        if self.lock.locked() {
            self.lock_guard_focus();
            keyboard.input::<(), _>(self, keycode, state, serial, time, |_, _, _| FilterResult::Forward);
            return KeyAction::None;
        }

        for layer in self.layer_shell_state.layer_surfaces().rev() {
            let exclusive = layer.with_cached_state(|data| data.keyboard_interactivity == KeyboardInteractivity::Exclusive && (data.layer == WlrLayer::Top || data.layer == WlrLayer::Overlay));
            if exclusive {
                let surface = self.space.outputs().find_map(|o| {
                    let map = layer_map_for_output(o);
                    map.layers().find(|l| l.layer_surface() == &layer).cloned()
                });
                if let Some(surface) = surface.filter(crate::rescue::shows_layer) {
                    keyboard.set_focus(self, Some(surface.into()), serial);
                    keyboard.input::<(), _>(self, keycode, state, serial, time, |_, _, _| FilterResult::Forward);
                    return KeyAction::None;
                };
            }
        }

        // Intercept the press in Smithay as well as taking client focus
        // away. Otherwise the next focus enter can include the held key.
        if self.bundles.active()
            && state == KeyState::Pressed
            && let Some(owner) = self.focused_bundle()
        {
            let stroke = keyboard.input(self, keycode, state, serial, time, |_, mods, handle| FilterResult::Intercept((handle.modified_sym(), mods.shift)));
            self.bundles.keys.insert(keycode.raw());
            if let Some((sym, shift)) = stroke {
                self.bundle_key(&owner, sym, shift);
            }
            return KeyAction::None;
        }

        let inhibited = self
            .window_under(self.pointer.current_location())
            .and_then(|(window, _)| {
                let surface = window.wl_surface()?;
                self.seat.keyboard_shortcuts_inhibitor_for_surface(&surface)
            })
            .map(|inhibitor| inhibitor.is_active())
            .unwrap_or(false);

        // (A key that changes nothing by itself isn't followed to the
        // display: `felt`.)
        let mut alone = false;
        // What a press typed, where it went on to the program (`accents`).
        let mut typed = None;
        let action = keyboard
            .input(self, keycode, state, serial, time, |_, modifiers, handle| {
                let keysym = handle.modified_sym();
                alone = keysym.is_modifier_key();

                debug!(
                    ?state,
                    mods = ?modifiers,
                    keysym = ::xkbcommon::xkb::keysym_get_name(keysym),
                    "keysym"
                );

                // If the key is pressed and triggered a action
                // we will not forward the key to the client.
                // Additionally add the key to the suppressed keys
                // so that we can decide on a release if the key
                // should be forwarded to the client or not.
                if let KeyState::Pressed = state {
                    if !inhibited {
                        let action = process_keyboard_shortcut(*modifiers, keysym);

                        if action.is_some() {
                            suppressed_keys.push(keysym);
                        } else {
                            typed = Some((keysym, *modifiers));
                        }

                        action.map(FilterResult::Intercept).unwrap_or(FilterResult::Forward)
                    } else {
                        FilterResult::Forward
                    }
                } else {
                    let suppressed = suppressed_keys.contains(&keysym);
                    if suppressed {
                        suppressed_keys.retain(|k| *k != keysym);
                        FilterResult::Intercept(KeyAction::None)
                    } else {
                        FilterResult::Forward
                    }
                }
            })
            .unwrap_or(KeyAction::None);

        self.suppressed_keys = suppressed_keys;
        // A letter held in a text field shows its accents (`accents`).
        self.accents_typed(keycode, state, typed);
        // Handed to the program with the keyboard: followed to the display.
        if state == KeyState::Pressed
            && matches!(action, KeyAction::None)
            && !alone
            && let Some(surface) = keyboard.current_focus().and_then(|focus| focus.wl_surface().map(std::borrow::Cow::into_owned))
        {
            self.follow_to_display(crate::felt::What::Key, &surface, time);
        }
        action
    }

    /// A key or a button press handed to `surface`'s program is followed
    /// to the display (`felt`): `time` is the device's stamp on it.
    fn follow_to_display(&mut self, what: crate::felt::What, surface: &crate::focus::WlSurface, time: InputTime) {
        let now = std::time::Instant::now();
        if !self.felt.would_follow(now) {
            return;
        }
        let Some(client) = surface.client() else { return };
        let now_us = smithay::utils::Clock::<smithay::utils::Monotonic>::new().now().as_micros();
        let to_here = crate::felt::since_stamp(time.micros(), now_us);
        let app = || {
            let mut root = surface.clone();
            while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                root = parent;
            }
            self.window_for_surface(&root).map(|w| w.app_id()).filter(|id| !id.is_empty()).unwrap_or_else(|| "a program".to_owned())
        };
        let app = app();
        self.felt.pressed(what, client.id(), || app, to_here, now);
    }

    pub(crate) fn absolute_mouse_motion(&mut self, location: Point<f64, Logical>, time: InputTime) {
        let action = self.entering_hot_corner(location);
        let pointer = self.pointer.clone();
        let under = self.surface_under(location);
        pointer.motion(self, under, &MotionEvent { location, serial: SCOUNTER.next_serial(), time });
        pointer.frame(self);
        self.overview_pointer();
        self.twitch_pointer();
        self.spring_pointer();
        self.finish_hot_corner(action);
    }

    fn on_pointer_button<B: InputBackend>(&mut self, evt: B::PointerButtonEvent) {
        self.pointer_button(evt.button_code(), wl_pointer::ButtonState::from(evt.state()), evt.time());
    }

    /// A pointer button pressed or let go: a mouse's, a touchpad's, or a
    /// finger on the touch screen being the pointer.
    fn pointer_button(&mut self, button: u32, state: wl_pointer::ButtonState, time: InputTime) {
        self.stop_glide();
        // Escape can end a grab before the physical release. Overview and
        // Twitcher can take either event before it reaches the seat.
        if state == wl_pointer::ButtonState::Pressed {
            if !self.corner_buttons.contains(&button) {
                self.corner_buttons.push(button);
            }
            self.chord_let_go();
        } else {
            self.corner_buttons.retain(|&held| held != button);
        }
        let serial = SCOUNTER.next_serial();
        // (A workspace sliding or the Overview held by a swipe goes back as
        // it was: the press is the person's next move.)
        if state == wl_pointer::ButtonState::Pressed {
            self.swipe_gives_way();
        }

        if self.accents_button(button, state == wl_pointer::ButtonState::Pressed)
            || self.overview_button(button, state == wl_pointer::ButtonState::Pressed)
            || self.twitch_button(button, state == wl_pointer::ButtonState::Pressed)
        {
            return;
        }

        if wl_pointer::ButtonState::Pressed == state {
            self.repoint();
            self.show_click();
            // Clicking puts keyboard hints away.
            if self.hints.active() {
                self.hints.close();
            }
            // A ⌘-click: letting go of ⌘ after isn't a tap of it.
            self.keymap.command_used();
            self.update_keyboard_focus(self.pointer.current_location(), serial);
            self.begin_press_drag(button, serial);
        };
        let pointer = self.pointer.clone();
        pointer.button(self, &ButtonEvent { button, state: state.try_into().unwrap(), serial, time });
        pointer.frame(self);
        // Handed to the program under the pointer: followed to the display.
        if state == wl_pointer::ButtonState::Pressed
            && let Some(surface) = pointer.current_focus().and_then(|focus| focus.wl_surface().map(std::borrow::Cow::into_owned))
        {
            self.follow_to_display(crate::felt::What::Click, &surface, time);
        }
    }

    /// A swipe switches workspaces or opens the Overview where it is
    /// one app_server keeps (`swipe.rs`), else reaches the window under
    /// the pointer.
    fn on_gesture_swipe_begin<B: InputBackend>(&mut self, evt: B::GestureSwipeBeginEvent) {
        // (The touchpad's own: an agent's connection that began the swipe
        // before it no longer calls this one off as it ends, as another
        // connection's begin takes it from it: `ipc::owners_after`.)
        for (_, held) in &mut self.ipc.owned_input {
            held.retain(|h| *h != crate::ipc::HeldInput::Swipe);
        }
        self.swipe_begin(evt.fingers(), evt.time(), crate::swipe::Hand::Touchpad);
    }

    fn on_gesture_swipe_update<B: InputBackend>(&mut self, evt: B::GestureSwipeUpdateEvent) {
        let delta = evt.delta();
        self.swipe_update(delta.x, delta.y, evt.time(), crate::swipe::Hand::Touchpad);
    }

    /// libinput calls a swipe off when its count of fingers changes for
    /// more than 100 ms: fingers lifting one by one, or one put down or
    /// lifted for a swipe of another count. app_server's own lands as on
    /// a lift; a window's stays called off (`swipe.rs` says why).
    fn on_gesture_swipe_end<B: InputBackend>(&mut self, evt: B::GestureSwipeEndEvent) {
        self.swipe_end(evt.cancelled(), evt.time(), crate::swipe::Hand::Touchpad);
    }

    /// A pinch reaches the window under the pointer only with
    /// Preferences ▸ Touchpad's "Pinch to zoom" on: off, two fingers
    /// that come together a little while scrolling don't zoom a page.
    fn on_gesture_pinch_begin<B: InputBackend>(&mut self, evt: B::GesturePinchBeginEvent) {
        self.stop_glide();
        self.pinching = self.settings.touchpad.pinch_zoom;
        if !self.pinching {
            return;
        }
        let serial = SCOUNTER.next_serial();
        let pointer = self.pointer.clone();
        pointer.gesture_pinch_begin(self, &GesturePinchBeginEvent { serial, time: evt.time(), fingers: evt.fingers() });
    }

    fn on_gesture_pinch_update<B: InputBackend>(&mut self, evt: B::GesturePinchUpdateEvent) {
        if !self.pinching {
            return;
        }
        let pointer = self.pointer.clone();
        pointer.gesture_pinch_update(self, &GesturePinchUpdateEvent { time: evt.time(), delta: evt.delta(), scale: evt.scale(), rotation: evt.rotation() });
    }

    fn on_gesture_pinch_end<B: InputBackend>(&mut self, evt: B::GesturePinchEndEvent) {
        if !std::mem::take(&mut self.pinching) {
            return;
        }
        let serial = SCOUNTER.next_serial();
        let pointer = self.pointer.clone();
        pointer.gesture_pinch_end(self, &GesturePinchEndEvent { serial, time: evt.time(), cancelled: evt.cancelled() });
    }

    fn on_gesture_hold_begin<B: InputBackend>(&mut self, evt: B::GestureHoldBeginEvent) {
        // Fingers resting on the touchpad.
        self.stop_glide();
        let serial = SCOUNTER.next_serial();
        let pointer = self.pointer.clone();
        pointer.gesture_hold_begin(self, &GestureHoldBeginEvent { serial, time: evt.time(), fingers: evt.fingers() });
    }

    fn on_gesture_hold_end<B: InputBackend>(&mut self, evt: B::GestureHoldEndEvent) {
        let serial = SCOUNTER.next_serial();
        let pointer = self.pointer.clone();
        pointer.gesture_hold_end(self, &GestureHoldEndEvent { serial, time: evt.time(), cancelled: evt.cancelled() });
    }

    fn update_keyboard_focus(&mut self, location: Point<f64, Logical>, serial: Serial) {
        // A press on a display makes it the active one (while no window
        // has the keyboard: a workspace switched from there).
        if let Some(o) = self.space.output_under(location).next() {
            let name = o.name();
            self.last_display = Some(name.clone());
            self.pressed_display = Some(name);
        }
        if self.lock.locked() {
            self.lock_guard_focus();
            return;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let touch = self.seat.get_touch();
        let input_method = self.seat.input_method();
        // change the keyboard focus unless the pointer or keyboard is grabbed
        // We test for any matching surface type here but always use the root
        // (in case of a window the toplevel) surface for the focus.
        // So for example if a user clicks on a subsurface or popup the toplevel
        // will receive the keyboard focus. Directly assigning the focus to the
        // matching surface leads to issues with clients dismissing popups and
        // subsurface menus (for example firefox-wayland).
        // see here for a discussion about that issue:
        // https://gitlab.freedesktop.org/wayland/wayland/-/issues/294
        if !self.pointer.is_grabbed() && (!keyboard.is_grabbed() || input_method.keyboard_grabbed()) && !touch.map(|touch| touch.is_grabbed()).unwrap_or(false) {
            let output = self.space.output_under(location).next().cloned();
            // (Sliding to the workspace beside, or settling after: its
            // windows aren't where they're drawn, so a press there raises
            // and focuses none, as `surface_under` gives them none.)
            let sliding = output.as_ref().is_some_and(crate::swipe::slides);
            if let Some(output) = output.as_ref() {
                let output_geo = self.space.output_geometry(output).unwrap();
                // (Not a window in front of it, which the windows below take.)
                if !sliding
                    && let Some(window) = crate::shell::shown_fullscreen(&self.space, output)
                    && !self.in_front_of_fullscreen_under(output, &window, location)
                    && let Some((_, _)) = window.surface_under(location - output_geo.loc.to_f64(), WindowSurfaceType::ALL)
                {
                    // In front again, as any window clicked: what was over
                    // it (`shell::in_front_of_fullscreen`) goes behind,
                    // its own dialogs staying over it.
                    self.space.raise_element(&window, true);
                    self.keep_children_above();
                    keyboard.set_focus(self, Some(window.into()), serial);
                    return;
                }

                // The front layer surface of `layer` at `location`, its
                // menus too or (they're over it all: `layer_menu_under`) not.
                let front = |layer, kind| {
                    let at = location - output_geo.loc.to_f64();
                    let layers = layer_map_for_output(output);
                    layers
                        .layers_on(layer)
                        .rev()
                        .find(|l| crate::rescue::shows_layer(l) && crate::shell::layer_frame(output, &layers, l).is_some_and(|g| l.surface_under(g.local(at), kind).is_some()))
                        .cloned()
                };
                // One that takes the keyboard gets it; one that never does
                // (Deskbar) leaves it where it is: a click on Deskbar went
                // through to the desktop under it, which took the keyboard
                // from the window being typed into.
                let take = |state: &mut Self, layer: smithay::desktop::LayerSurface| {
                    if layer.can_receive_keyboard_focus() {
                        keyboard.set_focus(state, Some(layer.into()), serial);
                    }
                };
                if let Some(layer) = front(WlrLayer::Overlay, WindowSurfaceType::ALL) {
                    return take(self, layer);
                }
                // A layer surface's menu (Deskbar's, the desktop's), over
                // the windows and the Top layer: not what is under it.
                if self.layer_menu_under(output, location).is_some() {
                    return;
                }
                if let Some(layer) = front(WlrLayer::Top, WindowSurfaceType::ALL - WindowSurfaceType::POPUP) {
                    return take(self, layer);
                }
            }
            if sliding {
                return;
            }

            if let Some((window, at)) = self.window_under(location).map(|(w, p)| (w.clone(), p)) {
                if window.has_bundle() {
                    use crate::shell::deco::Part;
                    let hit = window.decoration().hit(&window.window_label(), window.content_size(), location - at.to_f64());
                    match hit {
                        Part::Bundle => return,
                        Part::Tab | Part::Close | Part::Zoom => self.expose_bundle_window(&window),
                        _ => {}
                    }
                }
                self.space.raise_element(&window, true);
                self.keep_children_above();
                keyboard.set_focus(self, Some(window.into()), serial);
                return;
            }

            if let Some(output) = output.as_ref() {
                let output_geo = self.space.output_geometry(output).unwrap();
                let layers = layer_map_for_output(output);
                let at = location - output_geo.loc.to_f64();
                let under = |layer| {
                    layers.layers_on(layer).rev().filter(|l| crate::rescue::shows_layer(l)).find_map(|l| {
                        let g = crate::shell::layer_frame(output, &layers, l)?;
                        g.rect.contains(at).then(|| (l, g.local(at)))
                    })
                };
                if let Some((layer, local)) = under(WlrLayer::Bottom).or_else(|| under(WlrLayer::Background))
                    && layer.can_receive_keyboard_focus()
                    && layer.surface_under(local, WindowSurfaceType::ALL).is_some()
                {
                    keyboard.set_focus(self, Some(layer.clone().into()), serial);
                    return;
                }
                drop(layers);
                // Nothing there takes it: the bare desktop of another
                // display than the focused window's is the one in use now
                // (as the main display's desktop takes the keyboard), so
                // no window keeps it, and that display is the active one.
                if self.focused_window().is_some_and(|w| self.window_output(&w).as_ref() != Some(output)) {
                    keyboard.set_focus(self, None, serial);
                }
            };
        }
    }

    /// What the pointer is over if it isn't window `window` (its surface,
    /// a subsurface or menu of it, its tab or frame), said for an error
    /// ("window 12 “Untitled”", "Deskbar", "nothing"); None where it is
    /// (`SyntheticEvent::ButtonOn`). As `hints::clicks_reach` asks it of
    /// a hint's target.
    pub fn pointer_misses(&mut self, window: olo_protocol::WindowId) -> Option<String> {
        // (Who a press goes to: the pointer's focus as a press finds it,
        // the surface under it, brought up to date; or, while a grab holds
        // the pointer (a button held down in another window), the grab's,
        // whatever is under it: Astra's review, 2026-11-28.)
        self.repoint();
        // (What app_server draws itself takes a press before any window
        // does: the window switcher over one of its windows, the overview
        // of the windows. Let through, the press chose a switcher's window
        // and the one named had none: Astra's review, 2026-11-29.)
        if self.twitch.is_some() && self.twitch_cell_at(self.pointer.current_location()).is_some() {
            return Some("the window switcher".into());
        }
        if self.overview.as_ref().is_some_and(|o| !o.leaving()) {
            return Some("the overview of the windows".into());
        }
        let Some(under) = self.pointer.current_focus() else { return Some("nothing".into()) };
        let owner = match &under {
            PointerFocusTarget::SSD(ssd) => Some(ssd.0.clone()),
            PointerFocusTarget::WlSurface(surface) => {
                // Up from subsurfaces and popups to the window or layer.
                let mut s = surface.clone();
                for _ in 0..16 {
                    if let Some(parent) = smithay::wayland::compositor::get_parent(&s) {
                        s = parent;
                    } else if let Some(root) = self.popups.find_popup(&s).and_then(|p| smithay::desktop::find_popup_root_surface(&p).ok()) {
                        s = root;
                    } else {
                        break;
                    }
                }
                match self.window_for_surface(&s) {
                    Some(w) => Some(w),
                    None => {
                        let layer = self.space.outputs().find_map(|o| layer_map_for_output(o).layer_for_surface(&s, WindowSurfaceType::TOPLEVEL).map(|l| l.namespace().to_owned()));
                        return Some(layer.map_or_else(|| "another surface".to_owned(), |name| format!("the {name} layer")));
                    }
                }
            }
        };
        match owner {
            Some(w) if w.id() == window => None,
            Some(w) => Some(format!("window {} “{}”", w.id(), w.title())),
            None => Some("nothing".into()),
        }
    }

    pub fn surface_under(&self, pos: Point<f64, Logical>) -> Option<(PointerFocusTarget, Point<f64, Logical>)> {
        if self.lock.locked() {
            return self.lock_surface_under(pos).map(|(s, loc)| (PointerFocusTarget::from(s), loc));
        }
        let (output, output_geo) = screen_at(self.space.outputs().filter_map(|o| self.space.output_geometry(o).map(|g| (o, g))), pos)?;
        // (Before the layer map is taken: it takes it too.)
        let menu = self.layer_menu_under(output, pos).map(|(surface, loc)| (PointerFocusTarget::from(surface), loc));
        let layers = layer_map_for_output(output);
        // The front surface of `layer` at `pos`: the Overlay layer's with
        // its menus, the rest without (`menu` has them, over everything).
        let layer_under = |layer| {
            let kind = if layer == WlrLayer::Overlay { WindowSurfaceType::ALL } else { WindowSurfaceType::ALL - WindowSurfaceType::POPUP };
            let at = pos - output_geo.loc.to_f64();
            layers.layers_on(layer).rev().filter(|l| crate::rescue::shows_layer(l)).find_map(|l| {
                let local = crate::shell::layer_frame(output, &layers, l)?.local(at);
                l.surface_under(local, kind).map(|(surface, loc)| (PointerFocusTarget::from(surface), pos - local + loc.to_f64()))
            })
        };

        // The overview out, or the display sliding to the workspace beside
        // under a swipe's fingers or settling after (its windows aren't
        // where they're drawn: `swipe.rs`): only what is over them
        // (Deskbar) takes the pointer; windows and the desktop under it
        // don't.
        if self.overview.as_ref().is_some_and(|o| !o.leaving()) || crate::swipe::slides(output) {
            return layer_under(WlrLayer::Overlay).or(menu).or_else(|| layer_under(WlrLayer::Top));
        }
        let mut under = None;
        // (In Rescue a full-screen window is put away with the rest.)
        let fullscreen = crate::shell::shown_fullscreen(&self.space, output);
        // A window in front of it (a dialog) takes the pointer over itself.
        let front = fullscreen.as_ref().and_then(|full| {
            crate::shell::in_front_of_fullscreen(&self.space, output, full).into_iter().find_map(|w| {
                let loc = self.render_location(&w)?;
                w.surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL).map(|(surface, surf_loc)| (surface, surf_loc + loc))
            })
        });
        if let Some(focus) = front {
            under = Some(focus);
        } else if let Some((surface, loc)) = fullscreen.and_then(|w| w.surface_under(pos - output_geo.loc.to_f64(), WindowSurfaceType::ALL)) {
            under = Some((surface, loc + output_geo.loc));
        } else if let Some(focus) = layer_under(WlrLayer::Overlay)
            .or(menu)
            // A window's menus, drawn over Deskbar (`menu_elements`).
            .or_else(|| self.window_menu_under(pos).map(|(s, l)| (s, l.to_f64())))
            .or_else(|| layer_under(WlrLayer::Top))
        {
            return Some(focus);
        } else if let Some(focus) =
            self.window_under(pos).and_then(|(window, loc)| window.surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL).map(|(surface, surf_loc)| (surface, surf_loc + loc)))
        {
            under = Some(focus);
        } else if let Some(focus) = layer_under(WlrLayer::Bottom).or_else(|| layer_under(WlrLayer::Background)) {
            return Some(focus);
        };
        under.map(|(s, l)| (s, l.to_f64()))
    }

    /// Whether a window in front of `full` (filling `output`) is at
    /// `pos` (global): a click there is that window's.
    fn in_front_of_fullscreen_under(&self, output: &Output, full: &crate::shell::WindowElement, pos: Point<f64, Logical>) -> bool {
        crate::shell::in_front_of_fullscreen(&self.space, output, full).iter().any(|w| self.render_location(w).is_some_and(|loc| w.surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL).is_some()))
    }

    /// Where window `w`'s surfaces are, as `Space::element_under` gives it:
    /// its place less its geometry's own offset (a client-decorated
    /// window's shadow; none for Olo's decorated ones), so a point is
    /// tried where the window is drawn.
    fn render_location(&self, w: &crate::shell::WindowElement) -> Option<Point<i32, Logical>> {
        Some(self.space.element_location(w)? - smithay::desktop::space::SpaceElement::geometry(w).loc)
    }

    /// A window's menu at `pos` (global): its surface there and where it
    /// is, the front window's first.
    fn window_menu_under(&self, pos: Point<f64, Logical>) -> Option<(PointerFocusTarget, Point<i32, Logical>)> {
        self.space.elements().rev().find_map(|w| {
            let at = self.space.element_location(w)? - smithay::desktop::space::SpaceElement::geometry(w).loc;
            w.menu_under(pos - at.to_f64()).map(|(s, loc)| (s, loc + at))
        })
    }

    /// The surface of a layer surface's menu at `pos` (global), Deskbar's
    /// or the desktop's, and where it is (`shell::layer_menus`). Takes
    /// `output`'s layer map.
    fn layer_menu_under(&self, output: &smithay::output::Output, pos: Point<f64, Logical>) -> Option<(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface, Point<f64, Logical>)> {
        let origin = self.space.output_geometry(output)?.loc.to_f64();
        crate::shell::layer_menus(output, &crate::shell::MENU_LAYERS).into_iter().find_map(|(menu, at)| {
            let start = origin + at;
            under_from_surface_tree(&menu, pos - start, (0, 0), WindowSurfaceType::ALL).map(|(s, loc)| (s, start + loc.to_f64()))
        })
    }

    fn on_pointer_axis<B: InputBackend>(&mut self, evt: B::PointerAxisEvent) {
        // A held letter's accents go: the field may scroll from under them.
        self.accents_dismiss();
        // Nothing under the overview scrolls.
        if self.overview.as_ref().is_some_and(|o| !o.leaving()) {
            return;
        }
        self.repoint();
        let horizontal_amount = evt.amount(input::Axis::Horizontal).unwrap_or_else(|| evt.amount_v120(input::Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.);
        let vertical_amount = evt.amount(input::Axis::Vertical).unwrap_or_else(|| evt.amount_v120(input::Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.);
        let horizontal_amount_discrete = evt.amount_v120(input::Axis::Horizontal);
        let vertical_amount_discrete = evt.amount_v120(input::Axis::Vertical);
        // Preferences ▸ Touchpad & Mouse ▸ Scrolling speed, before momentum
        // samples it so a glide goes as far again.
        let (horizontal_amount, vertical_amount) = match evt.source() {
            AxisSource::Finger => {
                let k = self.settings.touchpad.scroll_speed.clamp(0.25, 4.0);
                (horizontal_amount * k, vertical_amount * k)
            }
            _ => (horizontal_amount, vertical_amount),
        };
        let ((horizontal_amount, vertical_amount), (horizontal_amount_discrete, vertical_amount_discrete)) = match evt.source() {
            AxisSource::Wheel | AxisSource::WheelTilt => self.wheel_at_speed((horizontal_amount, vertical_amount), (horizontal_amount_discrete, vertical_amount_discrete)),
            _ => ((horizontal_amount, vertical_amount), (horizontal_amount_discrete, vertical_amount_discrete)),
        };

        {
            let mut frame = AxisFrame::new(evt.time()).source(evt.source());
            if horizontal_amount != 0.0 {
                frame = frame.relative_direction(Axis::Horizontal, evt.relative_direction(Axis::Horizontal));
                frame = frame.value(Axis::Horizontal, horizontal_amount);
                if let Some(discrete) = horizontal_amount_discrete {
                    frame = frame.v120(Axis::Horizontal, discrete as i32);
                }
            }
            if vertical_amount != 0.0 {
                frame = frame.relative_direction(Axis::Vertical, evt.relative_direction(Axis::Vertical));
                frame = frame.value(Axis::Vertical, vertical_amount);
                if let Some(discrete) = vertical_amount_discrete {
                    frame = frame.v120(Axis::Vertical, discrete as i32);
                }
            }
            if evt.source() == AxisSource::Finger {
                // Sent on the frame clock (`pace.rs`), the stop too, by
                // when the pad reported it.
                let now = crate::pace::reported(evt.time().micros());
                let (h, v) = (evt.amount(Axis::Horizontal), evt.amount(Axis::Vertical));
                if h.unwrap_or(0.0) == 0.0 && v.unwrap_or(0.0) == 0.0 {
                    self.pacer.lifted(now);
                } else {
                    self.scroll_direction = (evt.relative_direction(Axis::Horizontal), evt.relative_direction(Axis::Vertical));
                    let out = self.pacer.fingers(now, horizontal_amount, vertical_amount);
                    self.send_paced(out);
                }
                return;
            }
            self.stop_glide();
            let pointer = self.pointer.clone();
            pointer.axis(self, frame);
            pointer.frame(self);
        }
    }

    /// A wheel's notch (or tilt), libinput's or synthetic, at the speed
    /// Preferences ▸ Touchpad & Mouse ▸ Wheel sets: its values and 120ths
    /// (what Chrome goes by) scaled alike, so every program scrolls a
    /// notch as far as Olo's apps do; noted as it came (`Reply::Frames`'
    /// `wheel`, its sending noted in `focus.rs`).
    fn wheel_at_speed(&mut self, (h, v): (f64, f64), (h120, v120): (Option<f64>, Option<f64>)) -> ((f64, f64), (Option<f64>, Option<f64>)) {
        let k = self.settings.wheel_speed.clamp(0.25, 4.0);
        let (value, d) = if v != 0.0 { (v, v120) } else { (h, h120) };
        self.last_wheel = Some((olo_protocol::WheelNotch { value, v120: d.unwrap_or(0.0) as i32, speed: k, ..Default::default() }, std::time::Instant::now()));
        let scale = |d: Option<f64>| d.map(|d| (d * k).round());
        ((h * k, v * k), (scale(h120), scale(v120)))
    }

    /// Fingers back on the touchpad, a click or another scroll: a glide
    /// stops where it is (what the fingers scrolled is sent first).
    pub fn stop_glide(&mut self) {
        self.send_held_stop();
        let out = self.pacer.stop();
        self.send_paced(out);
    }

    /// Chromium flings on its own when a finger scroll stops within
    /// 200 ms of its last move, however long the fingers rested, where
    /// Olo's apps don't glide (`momentum.rs`, RESTED): so its stop waits
    /// until then (or until whatever comes next). Whether it was held.
    fn hold_stop(&mut self) -> bool {
        let Some(PointerFocusTarget::WlSurface(surface)) = self.pointer.current_focus() else {
            return false;
        };
        let now = std::time::Instant::now();
        let due = match self.last_paced_move {
            Some(t) if t + crate::scroll::CHROMIUM_FLINGS_WITHIN > now => t + crate::scroll::CHROMIUM_FLINGS_WITHIN,
            _ => return false,
        };
        let chromium = surface.client().and_then(|c| crate::state::client_pid(&c, &self.display_handle));
        if chromium.map(crate::scroll::toolkit) != Some(crate::scroll::Toolkit::Chromium) {
            return false;
        }
        self.held_stop = Some((surface, due));
        let timer = smithay::reexports::calloop::timer::Timer::from_deadline(due);
        let _ = self.handle.insert_source(timer, |_, _, state| {
            if state.held_stop.as_ref().is_some_and(|(_, due)| *due <= std::time::Instant::now()) {
                state.send_held_stop();
            }
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        });
        true
    }

    /// The held stop, now, if the pointer is still on its window.
    fn send_held_stop(&mut self) {
        let Some((surface, _)) = self.held_stop.take() else { return };
        if !matches!(self.pointer.current_focus(), Some(PointerFocusTarget::WlSurface(s)) if s == surface) {
            return;
        }
        let frame = AxisFrame::new(InputTime::now()).source(AxisSource::Finger).stop(Axis::Horizontal).stop(Axis::Vertical);
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// A frame of `output`: if the pointer is on it, the scroll that
    /// goes with it (`pace.rs`), before clients are told to draw.
    pub fn pace_scroll(&mut self, output: &smithay::output::Output) {
        let pointer = self.pointer.current_location();
        let ours = match self.space.output_under(pointer).next() {
            Some(o) => o == output,
            None => self.space.outputs().next() == Some(output),
        };
        if ours {
            let out = self.pacer.tick(std::time::Instant::now());
            self.send_paced(out);
        }
    }

    fn send_paced(&mut self, out: Vec<crate::pace::Out>) {
        if out.is_empty() {
            return;
        }
        // A held stop goes before what comes after it.
        self.send_held_stop();
        // Stamped with when the fingers were where it says.
        let time = InputTime::from_micros(InputTime::now().micros().saturating_sub(self.pacer.delay().as_micros() as u64));
        let pointer = self.pointer.clone();
        let (h_dir, v_dir) = self.scroll_direction;
        for o in out {
            let mut frame = AxisFrame::new(time).source(AxisSource::Finger);
            match o {
                crate::pace::Out::Move { dx, dy, glide } => {
                    self.pacer.sending_glide = glide;
                    if dx != 0.0 {
                        frame = frame.relative_direction(Axis::Horizontal, h_dir).value(Axis::Horizontal, dx);
                    }
                    if dy != 0.0 {
                        frame = frame.relative_direction(Axis::Vertical, v_dir).value(Axis::Vertical, dy);
                    }
                    self.last_paced_move = Some(std::time::Instant::now());
                }
                crate::pace::Out::Stop { glide } => {
                    self.pacer.sending_glide = glide;
                    if !glide && self.hold_stop() {
                        continue;
                    }
                    frame = frame.stop(Axis::Horizontal).stop(Axis::Vertical);
                }
            }
            pointer.axis(self, frame);
            pointer.frame(self);
        }
        self.pacer.sending_glide = false;
    }

    fn touch_on(&self, output: &Output) -> bool {
        self.settings.display.touch_for(&crate::desktop::display_key(output), &output.name())
    }

    fn touch_location_transformed<B: InputBackend, E: AbsolutePositionEvent<B>>(&self, output: &Output, evt: &E) -> Option<Point<f64, Logical>> {
        let output_geometry = self.space.output_geometry(output)?;

        let transform = output.current_transform();
        let size = transform.invert().transform_size(output_geometry.size);
        Some(transform.transform_point_in(evt.position_transformed(size), &size.to_f64()) + output_geometry.loc.to_f64())
    }

    /// Whether what a finger came down on takes touch: a client's
    /// surface whose client has `wl_touch` (Chrome, GTK). Not app_server's
    /// own frames and tabs, nor an app without it (every Olo
    /// app): there the finger is the pointer.
    fn takes_touch(&self, under: &Option<(PointerFocusTarget, Point<f64, Logical>)>) -> bool {
        use smithay::reexports::wayland_server::Resource as _;
        let (Some(touch), Some((PointerFocusTarget::WlSurface(surface), _))) = (self.seat.get_touch(), under) else { return false };
        surface.client().is_some_and(|client| touch.client_touch(&client).next().is_some())
    }

    /// The touch screen's finger as the pointer, moved to `at`, as a
    /// mouse's would be (window moves and resizes, menus, the overview).
    fn touch_pointer_to(&mut self, at: Point<f64, Logical>, time: InputTime) {
        // (On the touch screen's display: no clamping needed.)
        let under = self.surface_under(at);
        let pointer = self.pointer.clone();
        pointer.motion(self, under, &MotionEvent { location: at, serial: SCOUNTER.next_serial(), time });
        pointer.frame(self);
        self.overview_pointer();
        self.twitch_pointer();
        self.spring_pointer();
    }

    fn on_touch_down<B: InputBackend>(&mut self, device: &str, evt: B::TouchDownEvent) {
        let Some((source, Some(output))) = self.touch_screens.device(device) else { return };
        if !self.touch_on(output) {
            return;
        }
        if let Some(at) = self.touch_location_transformed(output, &evt) {
            self.touch_down(source, evt.slot(), Some(output.clone()), at, evt.time());
        }
    }

    fn on_touch_up<B: InputBackend>(&mut self, device: &str, evt: B::TouchUpEvent) {
        if let Some((source, _)) = self.touch_screens.device(device) {
            self.touch_up(source, evt.slot(), evt.time(), true);
        }
    }

    fn on_touch_motion<B: InputBackend>(&mut self, device: &str, evt: B::TouchMotionEvent) {
        let Some((source, _)) = self.touch_screens.device(device) else { return };
        let Some(contact) = self.touch_screens.contact(source, evt.slot()) else { return };
        let Some(output) = contact.output.as_ref() else { return };
        if !self.touch_on(output) {
            return;
        }
        if let Some(at) = self.touch_location_transformed(output, &evt) {
            self.move_contact(contact.slot, contact.route, at, evt.time());
        }
    }

    fn touch_down(&mut self, source: Source, raw: input::TouchSlot, output: Option<Output>, touch_location: Point<f64, Logical>, time: InputTime) {
        if self.touch_screens.contact(source, raw).is_some() {
            return;
        }
        // (As a press does: `pointer_button`.)
        self.swipe_gives_way();
        let Some(touch_slot) = self.touch_screens.free_slot() else { return };
        let slot = i32::from(touch_slot);
        self.touch_hides_pointer = true;

        // A second finger on this panel can take over as a scroll or
        // pinch. A contact on another panel cannot join the gesture.
        if let Some(mut tp) = self.touch_pointer
            && tp.source == source
        {
            if tp.scroll.is_none() && !tp.lifting {
                self.touch_screens.begin(source, raw, touch_slot, output, Route::Pointer);
                if tp.pressed {
                    self.pointer_button(BTN_LEFT, wl_pointer::ButtonState::Released, time);
                    tp.pressed = false;
                }
                tp.scroll = Some([(tp.slot, tp.at), (slot, touch_location)]);
                tp.started = [tp.at, touch_location];
                tp.two = TwoFingers::Undecided;
                self.touch_pointer = Some(tp);
            }
            return;
        }

        let under = self.surface_under(touch_location);
        // (A held letter's accents: a finger on them works the pointer, so
        // it picks as a click does, `accents_button`.)
        if !self.takes_touch(&under) || self.accents_under(touch_location) {
            // The seat has one pointer. Another panel can deliver
            // native touch while it is held, but cannot move it.
            if self.touch_pointer.is_some() {
                return;
            }
            self.touch_screens.begin(source, raw, touch_slot, output, Route::Pointer);
            self.touch_pointer = Some(TouchPointer {
                source,
                slot,
                down_at: touch_location,
                at: touch_location,
                pressed: false,
                scroll: None,
                lifting: false,
                started: [touch_location; 2],
                two: TwoFingers::Undecided,
            });
            self.touch_pointer_to(touch_location, time);
            return;
        }
        let Some(handle) = self.seat.get_touch() else {
            return;
        };
        // A touch elsewhere puts them away, as a click does.
        self.accents_dismiss();
        self.touch_screens.begin(source, raw, touch_slot, output, Route::Native);
        let serial = SCOUNTER.next_serial();
        self.update_keyboard_focus(touch_location, serial);
        self.touch_sent = true;
        handle.down(self, under, &DownEvent { slot: touch_slot, location: touch_location, serial, time });
    }

    fn touch_up(&mut self, source: Source, raw: input::TouchSlot, time: InputTime, tap: bool) {
        let Some(contact) = self.touch_screens.end(source, raw) else { return };
        match contact.route {
            Route::Pointer => self.touch_pointer_up(contact.slot, time, tap),
            Route::Native => {
                if let Some(handle) = self.seat.get_touch() {
                    self.touch_sent = true;
                    handle.up(self, &UpEvent { slot: contact.slot, serial: SCOUNTER.next_serial(), time });
                }
            }
        }
    }

    fn touch_pointer_up(&mut self, slot: input::TouchSlot, time: InputTime, tap: bool) {
        let id = i32::from(slot);
        if let Some(mut tp) = self.touch_pointer {
            if let Some(fingers) = tp.scroll {
                if fingers.iter().any(|(s, _)| *s == id) {
                    // One of the two lifts: the scroll or the pinch ends,
                    // and the other does nothing until it lifts too.
                    if !tp.lifting {
                        self.end_touch_gesture(tp.two, time, false);
                        tp.lifting = true;
                        tp.scroll = Some(fingers.map(|f| if f.0 == id { (-1, f.1) } else { f }));
                        self.touch_pointer = Some(tp);
                    } else {
                        self.touch_pointer = None;
                    }
                }
                return;
            }
            if tp.slot == id {
                if !tp.pressed && tap {
                    self.pointer_button(BTN_LEFT, wl_pointer::ButtonState::Pressed, time);
                }
                if tp.pressed || tap {
                    self.pointer_button(BTN_LEFT, wl_pointer::ButtonState::Released, time);
                }
                self.touch_pointer = None;
            }
        }
    }

    fn end_touch_gesture(&mut self, gesture: TwoFingers, time: InputTime, cancelled: bool) {
        let pointer = self.pointer.clone();
        match gesture {
            TwoFingers::Scroll => {
                let frame = AxisFrame::new(time).source(AxisSource::Finger).stop(Axis::Horizontal).stop(Axis::Vertical);
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            TwoFingers::Pinch { .. } => {
                let serial = SCOUNTER.next_serial();
                pointer.gesture_pinch_end(self, &GesturePinchEndEvent { serial, time, cancelled });
            }
            TwoFingers::Undecided => {}
        }
    }

    fn move_contact(&mut self, slot: input::TouchSlot, route: Route, at: Point<f64, Logical>, time: InputTime) {
        match route {
            Route::Pointer => self.move_touch_pointer(slot, at, time),
            Route::Native => {
                if let Some(handle) = self.seat.get_touch() {
                    let under = self.surface_under(at);
                    self.touch_sent = true;
                    handle.motion(self, under, &smithay::input::touch::MotionEvent { slot, location: at, time });
                }
            }
        }
    }

    fn move_touch_pointer(&mut self, slot: input::TouchSlot, touch_location: Point<f64, Logical>, time: InputTime) {
        let id = i32::from(slot);
        if let Some(mut tp) = self.touch_pointer {
            match tp.scroll {
                Some(mut fingers) => {
                    if tp.lifting {
                        return;
                    }
                    let Some(i) = fingers.iter().position(|(s, _)| *s == id) else { return };
                    let middle = |a: Point<f64, Logical>, b: Point<f64, Logical>| (a + b).downscale(2.0);
                    let apart = |a: Point<f64, Logical>, b: Point<f64, Logical>| (a.x - b.x).hypot(a.y - b.y);
                    let before = middle(fingers[0].1, fingers[1].1);
                    fingers[i].1 = touch_location;
                    let now = middle(fingers[0].1, fingers[1].1);
                    let moved = now - before;
                    tp.scroll = Some(fingers);
                    // What the two do, once they've moved: closer or
                    // further apart is a pinch (the window's, as a
                    // touchpad's), together a scroll.
                    if tp.two == TwoFingers::Undecided {
                        let start = middle(tp.started[0], tp.started[1]);
                        let travel = (now.x - start.x).hypot(now.y - start.y);
                        let spread = (apart(fingers[0].1, fingers[1].1) - apart(tp.started[0], tp.started[1])).abs();
                        if travel.max(spread) < TOUCH_DECIDE {
                            self.touch_pointer = Some(tp);
                            return;
                        }
                        tp.two = if spread > travel { TwoFingers::Pinch { apart: apart(tp.started[0], tp.started[1]).max(1.0) } } else { TwoFingers::Scroll };
                        if matches!(tp.two, TwoFingers::Pinch { .. }) {
                            let serial = SCOUNTER.next_serial();
                            let pointer = self.pointer.clone();
                            pointer.gesture_pinch_begin(self, &GesturePinchBeginEvent { serial, time, fingers: 2 });
                        }
                    }
                    self.touch_pointer = Some(tp);
                    if let TwoFingers::Pinch { apart: from } = tp.two {
                        let scale = apart(fingers[0].1, fingers[1].1) / from;
                        let pointer = self.pointer.clone();
                        pointer.gesture_pinch_update(self, &GesturePinchUpdateEvent { time, delta: (moved.x, moved.y).into(), scale, rotation: 0.0 });
                        return;
                    }
                    // The content follows the fingers (a touch screen's
                    // scroll is direct: inverted, as natural scrolling).
                    let mut frame = AxisFrame::new(time).source(AxisSource::Finger);
                    if moved.x != 0.0 {
                        frame = frame.relative_direction(Axis::Horizontal, smithay::backend::input::AxisRelativeDirection::Inverted).value(Axis::Horizontal, -moved.x);
                    }
                    if moved.y != 0.0 {
                        frame = frame.relative_direction(Axis::Vertical, smithay::backend::input::AxisRelativeDirection::Inverted).value(Axis::Vertical, -moved.y);
                    }
                    let pointer = self.pointer.clone();
                    pointer.axis(self, frame);
                    pointer.frame(self);
                }
                None if tp.slot == id => {
                    tp.at = touch_location;
                    // Moved past a few points: a drag, pressed where the
                    // finger came down.
                    if !tp.pressed && (touch_location - tp.down_at).to_f64().x.hypot((touch_location - tp.down_at).y) > TOUCH_DRAG {
                        tp.pressed = true;
                        self.touch_pointer = Some(tp);
                        self.touch_pointer_to(tp.down_at, time);
                        self.pointer_button(BTN_LEFT, wl_pointer::ButtonState::Pressed, time);
                    }
                    self.touch_pointer = Some(tp);
                    self.touch_pointer_to(touch_location, time);
                }
                None => {}
            }
        }
    }

    fn on_touch_frame<B: InputBackend>(&mut self, _evt: B::TouchFrameEvent) {
        self.touch_frame();
    }

    /// The end of a touch screen's report: the seat's touch ends its
    /// frame, if any of the report was its (none of a finger that is
    /// the pointer's is).
    fn touch_frame(&mut self) {
        if !std::mem::take(&mut self.touch_sent) {
            return;
        }
        if let Some(handle) = self.seat.get_touch() {
            handle.frame(self);
        }
    }

    fn on_touch_cancel<B: InputBackend>(&mut self, device: &str, evt: B::TouchCancelEvent) {
        if let Some((source, _)) = self.touch_screens.device(device) {
            let raw = evt.slot();
            self.cancel_touch_contacts(|contact| contact.source == source && contact.raw == raw, evt.time());
        }
    }

    fn cancel_touch_contacts(&mut self, mut affected: impl FnMut(&Contact) -> bool, time: InputTime) {
        let pointer = self.touch_screens.has_contact(|contact| contact.route == Route::Pointer && affected(contact));
        let native = self.touch_screens.has_contact(|contact| contact.route == Route::Native && affected(contact));
        // A native cancel ends the Wayland seat's touch sequence.
        // A pointer-only cancel leaves native touch running.
        self.touch_screens.forget(|contact| match contact.route {
            Route::Native => native,
            Route::Pointer => pointer,
        });
        if pointer && let Some(tp) = self.touch_pointer.take() {
            if tp.pressed {
                self.pointer_button(BTN_LEFT, wl_pointer::ButtonState::Released, time);
            }
            if !tp.lifting {
                self.end_touch_gesture(tp.two, time, true);
            }
        }
        if native && let Some(handle) = self.seat.get_touch() {
            self.touch_sent = false;
            handle.cancel(self);
        }
    }

    pub(crate) fn refresh_touch_outputs(&mut self) {
        let outputs: Vec<_> = self.space.outputs().cloned().collect();
        self.cancel_touch_contacts(|contact| contact.output.as_ref().is_some_and(|out| !outputs.contains(out)), InputTime::now());
        self.touch_screens.resolve_outputs(&outputs);
    }

    pub(crate) fn touch_screen_added(&mut self, id: &str, connector: Option<String>, capacity: usize) {
        if self.touch_screens.add(id, connector, capacity) {
            if self.seat.get_touch().is_none() {
                self.seat.add_touch();
            }
            self.refresh_touch_outputs();
            self.ipc.broadcast(olo_protocol::Event::OutputsChanged { outputs: self.output_infos() });
        }
    }

    pub(crate) fn touch_screen_removed(&mut self, id: &str) {
        if let Some(source) = self.touch_screens.remove(id) {
            self.cancel_touch_contacts(|contact| contact.source == source, InputTime::now());
            self.ipc.broadcast(olo_protocol::Event::OutputsChanged { outputs: self.output_infos() });
        }
    }

    #[cfg(feature = "udev")]
    pub(crate) fn touch_input_restarted(&mut self) {
        self.cancel_touch_contacts(|contact| matches!(contact.source, Source::Device(_)), InputTime::now());
        if self.touch_screens.clear_devices() {
            self.ipc.broadcast(olo_protocol::Event::OutputsChanged { outputs: self.output_infos() });
        }
    }

    fn on_device_added<B: InputBackend>(&mut self, device: B::Device) {
        // A security key's keyboard (its one-time codes): known by the
        // device, its typing taken from now on.
        if device.has_capability(DeviceCapability::Keyboard)
            && let Some(id) = device.usb_id()
            && olo_protocol::keyboards::security_key(&device.name(), id.1)
            && !self.security_key_ids.contains(&id)
        {
            info!(name = device.name(), "a security key's keyboard: its touches type nothing on their own");
            self.security_key_ids.push(id);
        }
        // Read the bus once when the device is added.
        if device.has_capability(DeviceCapability::Keyboard)
            && let Some(id) = device.usb_id()
            && self.apple_rows.add(std::path::Path::new("/sys"), device.id(), id)
        {
            info!(name = device.name(), "a keyboard with Apple's top row: its Do Not Disturb key is Olo's");
        }
        if device.has_capability(DeviceCapability::Keyboard)
            && let Some((_, vendor)) = device.usb_id()
            && self.asus_rows.add(device.id(), &device.name(), vendor)
        {
            info!(name = device.name(), "an ASUS laptop's keyboard: its display, camera and ASUS keys are Olo's");
        }
        let dh = &self.display_handle;
        if device.has_capability(DeviceCapability::TabletTool) {
            self.seat.tablet_seat().add_wp_tablet(dh, &TabletDescriptor::from(&device));
        }
    }

    fn on_device_removed<B: InputBackend>(&mut self, device: B::Device) {
        self.apple_rows.remove(|| device.id());
        for sent in self.asus_rows.remove(|| device.id()) {
            self.keymap.command_used();
            let _ = self.physical_key(sent, false, InputTime::now());
        }
        if device.has_capability(DeviceCapability::TabletTool) {
            let tablet_seat = self.seat.tablet_seat();

            tablet_seat.remove_tablet(&TabletDescriptor::from(&device));

            // If there are no tablets in seat we can remove all tools
            if tablet_seat.count_tablets() == 0 {
                tablet_seat.clear_tools();
            }
        }
    }
}

#[cfg(feature = "winit")]
impl<BackendData: Backend> AnvilState<BackendData> {
    pub fn process_input_event_windowed<B: InputBackend>(&mut self, event: InputEvent<B>, output_name: &str) {
        self.backend_data.wake(None);
        self.power_activity();
        match event {
            InputEvent::Keyboard { event } => match self.keyboard_key_to_action::<B>(event) {
                KeyAction::ScaleUp => {
                    let output = self.space.outputs().find(|o| o.name() == output_name).unwrap().clone();

                    let current_scale = output.current_scale().fractional_scale();
                    let new_scale = current_scale + 0.25;
                    self.set_output_scale(&output, new_scale, None);

                    crate::shell::fixup_positions(&mut self.space, &self.settings.display, self.pointer.current_location());
                    self.backend_data.reset_buffers(&output);
                }

                KeyAction::ScaleDown => {
                    let output = self.space.outputs().find(|o| o.name() == output_name).unwrap().clone();

                    let current_scale = output.current_scale().fractional_scale();
                    let new_scale = f64::max(1.0, current_scale - 0.25);
                    self.set_output_scale(&output, new_scale, None);

                    crate::shell::fixup_positions(&mut self.space, &self.settings.display, self.pointer.current_location());
                    self.backend_data.reset_buffers(&output);
                }

                KeyAction::RotateOutput => {
                    let output = self.space.outputs().find(|o| o.name() == output_name).unwrap().clone();

                    let current_transform = output.current_transform();
                    let new_transform = match current_transform {
                        Transform::Normal => Transform::_90,
                        Transform::_90 => Transform::_180,
                        Transform::_180 => Transform::_270,
                        Transform::_270 => Transform::Flipped,
                        Transform::Flipped => Transform::Flipped90,
                        Transform::Flipped90 => Transform::Flipped180,
                        Transform::Flipped180 => Transform::Flipped270,
                        Transform::Flipped270 => Transform::Normal,
                    };
                    tracing::info!(?current_transform, ?new_transform, output = ?output.name(), "changing output transform");
                    output.change_current_state(None, Some(new_transform), None, None);
                    crate::shell::fixup_positions(&mut self.space, &self.settings.display, self.pointer.current_location());
                    self.backend_data.reset_buffers(&output);
                }

                action => match action {
                    KeyAction::None | KeyAction::Quit | KeyAction::Run(_) | KeyAction::ToggleDecorations => self.process_common_key_action(action),

                    _ => tracing::warn!(?action, output_name, "Key action unsupported on on output backend.",),
                },
            },

            InputEvent::PointerMotionAbsolute { event } => {
                let output = self.space.outputs().find(|o| o.name() == output_name).unwrap().clone();
                self.on_pointer_move_absolute_windowed::<B>(event, &output)
            }
            InputEvent::PointerButton { event } => self.on_pointer_button::<B>(event),
            InputEvent::PointerAxis { event } => self.on_pointer_axis::<B>(event),

            InputEvent::GestureSwipeBegin { event, .. } => self.on_gesture_swipe_begin::<B>(event),
            InputEvent::GestureSwipeUpdate { event, .. } => self.on_gesture_swipe_update::<B>(event),
            InputEvent::GestureSwipeEnd { event, .. } => self.on_gesture_swipe_end::<B>(event),
            InputEvent::GesturePinchBegin { event, .. } => self.on_gesture_pinch_begin::<B>(event),
            InputEvent::GesturePinchUpdate { event, .. } => self.on_gesture_pinch_update::<B>(event),
            InputEvent::GesturePinchEnd { event, .. } => self.on_gesture_pinch_end::<B>(event),
            InputEvent::GestureHoldBegin { event, .. } => self.on_gesture_hold_begin::<B>(event),
            InputEvent::GestureHoldEnd { event, .. } => self.on_gesture_hold_end::<B>(event),

            InputEvent::TouchDown { event } => self.on_touch_down::<B>("windowed", event),
            InputEvent::TouchUp { event } => self.on_touch_up::<B>("windowed", event),
            InputEvent::TouchMotion { event } => self.on_touch_motion::<B>("windowed", event),
            InputEvent::TouchFrame { event } => self.on_touch_frame::<B>(event),
            InputEvent::TouchCancel { event } => self.on_touch_cancel::<B>("windowed", event),
            InputEvent::DeviceAdded { device } => {
                if device.has_capability(DeviceCapability::Touch) {
                    self.touch_screen_added("windowed", Some(output_name.to_owned()), 0);
                }
                self.on_device_added::<B>(device);
            }
            InputEvent::DeviceRemoved { device } => {
                if device.has_capability(DeviceCapability::Touch) {
                    self.touch_screen_removed("windowed");
                }
                self.on_device_removed::<B>(device);
            }
            _ => (), // other events are not handled in anvil (yet)
        }
    }

    fn on_pointer_move_absolute_windowed<B: InputBackend>(&mut self, evt: B::PointerMotionAbsoluteEvent, output: &Output) {
        let output_geo = self.space.output_geometry(output).unwrap();

        let pos = evt.position_transformed(output_geo.size) + output_geo.loc.to_f64();
        self.pointer_track.note(std::time::Duration::from_micros(evt.time().micros()), pos);
        self.absolute_mouse_motion(pos, evt.time());
    }

    /// Input injected over IPC by UI tests.
    /// Take the next key as a shortcut (Preferences is recording one), for
    /// up to 30 s.
    pub fn record_shortcut(&mut self, on: bool) {
        self.keymap.record(on);
        self.recording_shortcut += 1;
        if !on {
            return;
        }
        let ticket = self.recording_shortcut;
        let timer = smithay::reexports::calloop::timer::Timer::from_duration(std::time::Duration::from_secs(30));
        let _ = self.handle.insert_source(timer, move |_, _, state| {
            if state.recording_shortcut == ticket && state.keymap.recording() {
                state.keymap.record(false);
                state.ipc.broadcast(olo_protocol::Event::ShortcutRecorded { keys: None });
            }
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        });
    }

    /// The pointer enters what is under it now, if that isn't what it is
    /// in (or it is, but has moved): a window that opened, closed, moved
    /// or came forward under a still pointer (Space in Tracker opening
    /// Viewer under it) takes the scroll or the click that comes next,
    /// not only once the pointer has moved. Not while a grab has the
    /// pointer (a button held, a window dragged, a menu open): the grab
    /// says where it goes.
    pub fn repoint(&mut self) {
        let t = std::time::Instant::now();
        let pointer = self.pointer.clone();
        if pointer.is_grabbed() {
            return;
        }
        let location = pointer.current_location();
        let under = self.surface_under(location);
        if under != pointer.current_focus_at() {
            self.repointing = true;
            pointer.motion(self, under, &MotionEvent { location, serial: SCOUNTER.next_serial(), time: InputTime::now() });
            self.repointing = false;
            pointer.frame(self);
        }
        self.timings.phase("repoint", t);
    }

    /// [`repoint`](Self::repoint) once this turn of the loop is done
    /// (what changed under the pointer has settled): so the window under
    /// it has it (its cursor, its hover) without waiting for the pointer
    /// to move. Once, however often asked in a turn.
    pub fn repoint_soon(&mut self) {
        if std::mem::replace(&mut self.repoint_queued, true) {
            return;
        }
        self.handle.insert_idle(|state| {
            state.repoint_queued = false;
            state.repoint();
        });
    }

    /// Where the pointer moving from `from` to `to` ends: `to`, or, off
    /// every display, the nearest point of the display it was on (as
    /// libinput's motion is kept on the screens).
    pub fn kept_on_screens(&self, from: Point<f64, Logical>, to: Point<f64, Logical>) -> Point<f64, Logical> {
        let on = |p: Point<f64, Logical>| self.space.outputs().filter_map(|o| self.space.output_geometry(o)).find(|g| g.to_f64().contains(p));
        if on(to).is_some() {
            return to;
        }
        let Some(g) = on(from).or_else(|| self.space.outputs().next().and_then(|o| self.space.output_geometry(o))) else { return from };
        let g = g.to_f64();
        Point::from((to.x.clamp(g.loc.x, g.loc.x + g.size.w - 1.0), to.y.clamp(g.loc.y, g.loc.y + g.size.h - 1.0)))
    }

    /// Move the pointer to `pos` (its display went away).
    pub fn warp_pointer(&mut self, pos: Point<f64, Logical>) {
        let under = self.surface_under(pos);
        let pointer = self.pointer.clone();
        // (Not brought anywhere: its display went.)
        self.repointing = true;
        pointer.motion(self, under, &MotionEvent { location: pos, serial: SCOUNTER.next_serial(), time: InputTime::now() });
        self.repointing = false;
        pointer.frame(self);
    }

    /// The displays under the pointer, where it was (`before`) and is, look
    /// again if resting (`Backend::wake`).
    pub fn wake_under_pointer(&mut self, before: Point<f64, Logical>) {
        let now = self.pointer.current_location();
        let mut under: Vec<Output> = self.space.output_under(before).cloned().collect();
        for o in self.space.output_under(now) {
            if !under.contains(o) {
                under.push(o.clone());
            }
        }
        if under.is_empty() {
            self.backend_data.wake(None);
        } else {
            self.backend_data.wake(Some(&under));
        }
    }

    /// Physical keys pressed together and let go, as a keyboard would
    /// (`insert::press_keys`): through the profile, its shortcuts too.
    pub(crate) fn press_physical(&mut self, keys: &[u32]) {
        let time = InputTime::now();
        for &k in keys {
            let _ = self.physical_key(k, true, time);
        }
        for &k in keys.iter().rev() {
            let _ = self.physical_key(k, false, time);
        }
    }

    /// Makes `event` as input. False where it can't be made as it is (what
    /// it names, a window to move or put a finger down by, is gone): not
    /// kept as made (`ipc::PutDown`).
    pub fn synthetic_input(&mut self, event: olo_protocol::SyntheticEvent) -> bool {
        self.synthetic_input_by(event, crate::swipe::Hand::Anyone)
    }

    /// [`Self::synthetic_input`] by `hand`: a swipe it begins is its own,
    /// which another hand's moves and lift leave alone (`swipe::Hand`).
    pub fn synthetic_input_by(&mut self, event: olo_protocol::SyntheticEvent, hand: crate::swipe::Hand) -> bool {
        use olo_protocol::SyntheticEvent as S;
        // (A sensor's reading, not input: nothing wakes for it.)
        if let S::Presence { present, attentive } = event {
            self.presence_changed(olo_system::presence::Presence { present, attentive });
            return true;
        }
        if !deliverable(&event, |window| crate::render::content_origin(&self.space, window).is_some()) {
            return false;
        }
        // As real input wakes the displays (`process_input_event`).
        let before = self.pointer.current_location();
        let pointing = matches!(event, S::Move { .. } | S::MoveBy { .. } | S::MoveOn { .. } | S::Scroll { .. } | S::Touch { .. });
        // (Counted as real input is, for Activity Monitor ▸ Inputs.)
        let counted = match &event {
            S::Button { pressed: true, .. } | S::ButtonOn { pressed: true, .. } | S::Touch { phase: olo_protocol::TouchPhase::Down, .. } => Some(crate::input_counts::Input::Click),
            S::Key { pressed: true, .. } | S::Keysym { pressed: true, .. } => Some(crate::input_counts::Input::Key),
            S::Scroll { .. } | S::Wheel { .. } => Some(crate::input_counts::Input::Scroll),
            S::Swipe { .. } | S::SwipeBegin { .. } => Some(crate::input_counts::Input::Gesture),
            _ => None,
        };
        if let Some(what) = counted {
            self.input_counts.note(what, std::time::Instant::now());
        }
        if matches!(event, S::Swipe { .. } | S::SwipeBegin { .. } | S::SwipeMove { .. } | S::SwipeEnd { .. }) {
            self.power_activity();
            self.synthetic_swipe(event, hand);
        } else {
            self.synthetic_input_inner(event);
        }
        if pointing {
            self.wake_under_pointer(before);
        } else {
            self.backend_data.wake(None);
        }
        true
    }

    fn synthetic_input_inner(&mut self, event: olo_protocol::SyntheticEvent) {
        use olo_protocol::SyntheticEvent as S;
        self.power_activity();
        let serial = SCOUNTER.next_serial();
        let time = InputTime::now();
        let pointer = self.pointer.clone();
        match event {
            // (Taken in `synthetic_input`, before anything wakes.)
            S::Presence { .. } => {}
            S::MoveBy { dx, dy } => {
                let from = pointer.current_location();
                let to = self.kept_on_screens(from, from + Point::from((dx, dy)));
                self.synthetic_input_inner(S::Move { x: to.x, y: to.y });
            }
            S::MoveOn { window, x, y } => {
                if let Some(at) = crate::render::content_origin(&self.space, window) {
                    self.synthetic_input_inner(S::Move { x: at.x as f64 + x, y: at.y as f64 + y });
                }
            }
            // (Where the pointer is over `window`: `Request::Synthetic`
            // looked before it came here.)
            S::ButtonOn { button, pressed, .. } => self.synthetic_input_inner(S::Button { button, pressed }),
            // (Taken in `synthetic_input_by`, with whose they are:
            // `swipe::synthetic_swipe`.)
            S::Swipe { .. } | S::SwipeBegin { .. } | S::SwipeMove { .. } | S::SwipeEnd { .. } => {}
            S::Keysym { keysym, pressed } => {
                let _ = (serial, time, pointer);
                self.keysym_input(keysym, pressed);
            }
            S::Move { x, y } => {
                let pos: Point<f64, Logical> = (x, y).into();
                self.pointer_moved();
                let under = self.surface_under(pos);
                pointer.motion(self, under, &MotionEvent { location: pos, serial, time });
                pointer.frame(self);
                self.overview_pointer();
                self.twitch_pointer();
                self.spring_pointer();
            }
            S::Button { button, pressed } => {
                let state = if pressed { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
                self.pointer_button(button, state, time);
            }
            // (A synthetic power key: a headless session's, for tests,
            // which never restarts the computer; the session's is dropped.)
            S::Key { key, pressed } if key == crate::power_button::KEY_POWER => {
                if !BackendData::IS_SESSION {
                    self.power_button(pressed);
                }
            }
            S::Key { key, pressed } => {
                let _ = serial;
                let action = self.physical_key(key, pressed, time);
                if let KeyAction::Quit = action {
                    self.process_common_key_action(action);
                }
            }
            S::Wheel { dx, dy } => {
                if dx != 0 || dy != 0 {
                    self.accents_dismiss();
                }
                // As libinput reports a wheel: 15° and 120 a notch.
                self.repoint();
                self.stop_glide();
                let ((h, v), (h120, v120)) = self.wheel_at_speed((dx as f64 * 15.0, dy as f64 * 15.0), (Some(dx as f64 * 120.0), Some(dy as f64 * 120.0)));
                let mut frame = AxisFrame::new(time).source(AxisSource::Wheel);
                if dx != 0 {
                    frame = frame.value(Axis::Horizontal, h).v120(Axis::Horizontal, h120.unwrap_or(0.0) as i32);
                }
                if dy != 0 {
                    frame = frame.value(Axis::Vertical, v).v120(Axis::Vertical, v120.unwrap_or(0.0) as i32);
                }
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            S::Touch { slot, phase, x, y, window } => {
                // As a finger on a touch screen (agents, tests, remote
                // control).
                let _ = pointer;
                let slot = input::TouchSlot::from(Some(slot));
                // A finger lifted by its slot, wherever it went down: by a
                // window that has gone since too (looked up first, it was
                // left down, and the next tap read as a second finger), a
                // tap it was making let go of, not clicked on what's there
                // now (Astra's review, 2026-11-29).
                if matches!(phase, olo_protocol::TouchPhase::Up) {
                    let tap = window.is_none_or(|w| crate::render::content_origin(&self.space, w).is_some());
                    self.touch_up(Source::Synthetic, slot, time, tap);
                    self.touch_frame();
                    return;
                }
                let origin = match window {
                    Some(w) => match crate::render::content_origin(&self.space, w) {
                        Some(o) => o.to_f64(),
                        None => return,
                    },
                    None => Point::default(),
                };
                let at: Point<f64, Logical> = origin + Point::from((x, y));
                match phase {
                    olo_protocol::TouchPhase::Down => {
                        self.touch_down(Source::Synthetic, slot, None, at, time);
                        self.touch_frame();
                    }
                    olo_protocol::TouchPhase::Motion => {
                        if let Some(contact) = self.touch_screens.contact(Source::Synthetic, slot) {
                            self.move_contact(contact.slot, contact.route, at, time);
                        }
                        self.touch_frame();
                    }
                    // Up already ended the contact above, even if its window is gone.
                    olo_protocol::TouchPhase::Up => {}
                }
            }
            S::Contacts { contacts, pad, button } => {
                // As a pad's report would say (a MacBook's unless it says:
                // testing the palm trainer headless).
                let _ = (pointer, time);
                if self.ipc.wanted(olo_protocol::EventKind::TouchContacts) {
                    let pad = pad.unwrap_or_else(olo_protocol::touchpad::PadAxes::macbook);
                    self.ipc.broadcast(olo_protocol::Event::TouchContacts { pad, time_us: crate::contacts::now_us(), contacts, since_key_us: crate::contacts::since_key_us(), button });
                }
            }
            S::Scroll { dx, dy, at_us } => {
                // As from the touchpad: 0, 0 is the fingers lifting.
                let _ = (pointer, time);
                let now = at_us.map_or_else(std::time::Instant::now, crate::pace::reported);
                if dx == 0.0 && dy == 0.0 {
                    self.pacer.lifted(now);
                } else {
                    self.repoint();
                    self.accents_dismiss();
                    let out = self.pacer.fingers(now, dx, dy);
                    self.send_paced(out);
                }
            }
        }
    }

    pub fn release_all_keys(&mut self) {
        let keyboard = self.seat.get_keyboard().unwrap();
        for keycode in keyboard.pressed_keys() {
            keyboard.input(self, keycode, KeyState::Released, SCOUNTER.next_serial(), InputTime::now(), |_, _, _| FilterResult::Forward::<bool>);
        }
    }
}

#[cfg(feature = "udev")]
impl AnvilState<UdevData> {
    pub(crate) fn process_input_event<B: InputBackend>(&mut self, dh: &DisplayHandle, event: InputEvent<B>)
    where
        B::Device: TouchDevice,
    {
        // The pointer moving or scrolling changes only what is under it
        // (the pointer drawn, a scroll paced there): those displays look.
        // Anything else may show something of ours anywhere: every one.
        let pointing = matches!(event, InputEvent::PointerMotion { .. } | InputEvent::PointerMotionAbsolute { .. } | InputEvent::PointerAxis { .. });
        let before = self.pointer.current_location();
        if !pointing {
            self.backend_data.wake(None);
        }
        let start = std::time::Instant::now();
        {
            use crate::input_counts::Input;
            let counted = match &event {
                InputEvent::Keyboard { event } if event.state() == KeyState::Pressed => Some(Input::Key),
                InputEvent::PointerButton { event } if event.state() == smithay::backend::input::ButtonState::Pressed => Some(Input::Click),
                InputEvent::PointerAxis { .. } => Some(Input::Scroll),
                InputEvent::GestureSwipeBegin { .. } | InputEvent::GesturePinchBegin { .. } | InputEvent::GestureHoldBegin { .. } => Some(Input::Gesture),
                _ => None,
            };
            if let Some(what) = counted {
                self.input_counts.note(what, start);
            }
        }
        let kind = match &event {
            InputEvent::Keyboard { .. } => "key",
            InputEvent::PointerMotion { .. } | InputEvent::PointerMotionAbsolute { .. } => "pointer motion",
            InputEvent::PointerButton { .. } => "pointer button",
            InputEvent::PointerAxis { .. } => "scroll",
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. } => "device",
            _ => "gesture or touch",
        };
        // How long after the kernel stamped it (libinput's clock is the
        // monotonic one): the pointer stood still that long.
        let stamped = event_time(&event);
        self.handle_input_event(dh, event);
        if pointing {
            self.wake_under_pointer(before);
        }
        if let Some(stamped) = stamped {
            let now = std::time::Duration::from(self.clock.now()).as_micros() as u64;
            self.timings.input(kind, std::time::Duration::from_micros(now.saturating_sub(stamped)));
        }
        self.timings.handled(|| format!("input {kind}"), start);
        self.timings.phase("input", start);
    }

    fn handle_input_event<B: InputBackend>(&mut self, dh: &DisplayHandle, event: InputEvent<B>)
    where
        B::Device: TouchDevice,
    {
        if !matches!(event, InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }) {
            self.power_activity();
        }
        match event {
            InputEvent::Keyboard { event, .. } => match self.keyboard_key_to_action::<B>(event) {
                #[cfg(feature = "udev")]
                KeyAction::VtSwitch(vt) => {
                    info!(to = vt, "Trying to switch vt");
                    if let Err(err) = self.backend_data.session.change_vt(vt) {
                        error!(vt, "Error switching vt: {}", err);
                    }
                }
                KeyAction::Screen(num) => {
                    let geometry = self.space.outputs().nth(num).map(|o| self.space.output_geometry(o).unwrap());

                    if let Some(geometry) = geometry {
                        let x = geometry.loc.x as f64 + geometry.size.w as f64 / 2.0;
                        let y = geometry.size.h as f64 / 2.0;
                        let location = (x, y).into();
                        let pointer = self.pointer.clone();
                        let under = self.surface_under(location);
                        pointer.motion(self, under, &MotionEvent { location, serial: SCOUNTER.next_serial(), time: InputTime::now() });
                        pointer.frame(self);
                    }
                }
                KeyAction::ScaleUp => {
                    let pos = self.pointer.current_location().to_i32_round();
                    let output = self.space.outputs().find(|o| self.space.output_geometry(o).unwrap().contains(pos)).cloned();

                    if let Some(output) = output {
                        let (output_location, scale) = (self.space.output_geometry(&output).unwrap().loc, output.current_scale().fractional_scale());
                        let new_scale = scale + 0.25;
                        self.set_output_scale(&output, new_scale, None);

                        let rescale = scale / new_scale;
                        let output_location = output_location.to_f64();
                        let mut pointer_output_location = self.pointer.current_location() - output_location;
                        pointer_output_location.x *= rescale;
                        pointer_output_location.y *= rescale;
                        let pointer_location = output_location + pointer_output_location;

                        crate::shell::fixup_positions(&mut self.space, &self.settings.display, pointer_location);
                        let pointer = self.pointer.clone();
                        let under = self.surface_under(pointer_location);
                        // (The windows put back under a still pointer.)
                        self.repointing = true;
                        pointer.motion(self, under, &MotionEvent { location: pointer_location, serial: SCOUNTER.next_serial(), time: InputTime::now() });
                        self.repointing = false;
                        pointer.frame(self);
                        self.backend_data.reset_buffers(&output);
                    }
                }
                KeyAction::ScaleDown => {
                    let pos = self.pointer.current_location().to_i32_round();
                    let output = self.space.outputs().find(|o| self.space.output_geometry(o).unwrap().contains(pos)).cloned();

                    if let Some(output) = output {
                        let (output_location, scale) = (self.space.output_geometry(&output).unwrap().loc, output.current_scale().fractional_scale());
                        let new_scale = f64::max(1.0, scale - 0.25);
                        self.set_output_scale(&output, new_scale, None);

                        let rescale = scale / new_scale;
                        let output_location = output_location.to_f64();
                        let mut pointer_output_location = self.pointer.current_location() - output_location;
                        pointer_output_location.x *= rescale;
                        pointer_output_location.y *= rescale;
                        let pointer_location = output_location + pointer_output_location;

                        crate::shell::fixup_positions(&mut self.space, &self.settings.display, pointer_location);
                        let pointer = self.pointer.clone();
                        let under = self.surface_under(pointer_location);
                        // (The windows put back under a still pointer.)
                        self.repointing = true;
                        pointer.motion(self, under, &MotionEvent { location: pointer_location, serial: SCOUNTER.next_serial(), time: InputTime::now() });
                        self.repointing = false;
                        pointer.frame(self);
                        self.backend_data.reset_buffers(&output);
                    }
                }
                KeyAction::RotateOutput => {
                    let pos = self.pointer.current_location().to_i32_round();
                    let output = self.space.outputs().find(|o| self.space.output_geometry(o).unwrap().contains(pos)).cloned();

                    if let Some(output) = output {
                        let current_transform = output.current_transform();
                        let new_transform = match current_transform {
                            Transform::Normal => Transform::_90,
                            Transform::_90 => Transform::_180,
                            Transform::_180 => Transform::_270,
                            Transform::_270 => Transform::Flipped,
                            Transform::Flipped => Transform::Flipped90,
                            Transform::Flipped90 => Transform::Flipped180,
                            Transform::Flipped180 => Transform::Flipped270,
                            Transform::Flipped270 => Transform::Normal,
                        };
                        output.change_current_state(None, Some(new_transform), None, None);
                        crate::shell::fixup_positions(&mut self.space, &self.settings.display, self.pointer.current_location());
                        self.backend_data.reset_buffers(&output);
                    }
                }
                KeyAction::ToggleTint => {
                    let mut debug_flags = self.backend_data.debug_flags();
                    debug_flags.toggle(DebugFlags::TINT);
                    self.backend_data.set_debug_flags(debug_flags);
                }

                action => match action {
                    KeyAction::None | KeyAction::Quit | KeyAction::Run(_) | KeyAction::ToggleDecorations => self.process_common_key_action(action),

                    _ => unreachable!(),
                },
            },
            InputEvent::PointerMotion { event, .. } => self.on_pointer_move::<B>(dh, event),
            InputEvent::PointerMotionAbsolute { event, .. } => self.on_pointer_move_absolute::<B>(dh, event),
            InputEvent::PointerButton { event, .. } => self.on_pointer_button::<B>(event),
            InputEvent::PointerAxis { event, .. } => self.on_pointer_axis::<B>(event),
            InputEvent::TabletToolAxis { event, .. } => self.on_tablet_tool_axis::<B>(event),
            InputEvent::TabletToolProximity { event, .. } => self.on_tablet_tool_proximity::<B>(dh, event),
            InputEvent::TabletToolTip { event, .. } => self.on_tablet_tool_tip::<B>(event),
            InputEvent::TabletToolButton { event, .. } => self.on_tablet_button::<B>(event),
            InputEvent::GestureSwipeBegin { event, .. } => self.on_gesture_swipe_begin::<B>(event),
            InputEvent::GestureSwipeUpdate { event, .. } => self.on_gesture_swipe_update::<B>(event),
            InputEvent::GestureSwipeEnd { event, .. } => self.on_gesture_swipe_end::<B>(event),
            InputEvent::GesturePinchBegin { event, .. } => self.on_gesture_pinch_begin::<B>(event),
            InputEvent::GesturePinchUpdate { event, .. } => self.on_gesture_pinch_update::<B>(event),
            InputEvent::GesturePinchEnd { event, .. } => self.on_gesture_pinch_end::<B>(event),
            InputEvent::GestureHoldBegin { event, .. } => self.on_gesture_hold_begin::<B>(event),
            InputEvent::GestureHoldEnd { event, .. } => self.on_gesture_hold_end::<B>(event),

            InputEvent::TouchDown { event } => self.on_touch_down::<B>(event.device().touch_id(), event),
            InputEvent::TouchUp { event } => self.on_touch_up::<B>(event.device().touch_id(), event),
            InputEvent::TouchMotion { event } => self.on_touch_motion::<B>(event.device().touch_id(), event),
            InputEvent::TouchFrame { event } => self.on_touch_frame::<B>(event),
            InputEvent::TouchCancel { event } => self.on_touch_cancel::<B>(event.device().touch_id(), event),
            InputEvent::DeviceAdded { device } => {
                if device.has_capability(DeviceCapability::Touch) && self.touch_screens.device(device.touch_id()).is_none() {
                    let (connector, capacity) = device.touch_info();
                    self.touch_screen_added(device.touch_id(), connector, capacity);
                }
                self.on_device_added::<B>(device);
            }
            InputEvent::DeviceRemoved { device } => {
                if device.has_capability(DeviceCapability::Touch) {
                    self.touch_screen_removed(device.touch_id());
                }
                self.on_device_removed::<B>(device);
            }
            InputEvent::SwitchToggle { event } => {
                use smithay::backend::input::{Switch, SwitchState, SwitchToggleEvent as _};
                if event.switch() == Some(Switch::TabletMode) {
                    self.tablet_mode(event.state() == SwitchState::On);
                }
            }
            _ => {
                // other events are not handled in anvil (yet)
            }
        }
    }

    fn on_pointer_move<B: InputBackend>(&mut self, _dh: &DisplayHandle, evt: B::PointerMotionEvent) {
        self.stop_glide();
        // (A mouse or a touchpad: the pointer shows again.)
        self.touch_hides_pointer = false;
        self.pointer_moved();
        let mut pointer_location = self.pointer.current_location();
        let serial = SCOUNTER.next_serial();

        let pointer = self.pointer.clone();
        let under = self.surface_under(pointer_location);

        let mut pointer_locked = false;
        let mut pointer_confined = false;
        let mut confine_region = None;
        if let Some((surface, surface_loc)) = under.as_ref().and_then(|(target, l)| Some((target.wl_surface()?, l))) {
            with_pointer_constraint(&surface, &pointer, |constraint| match constraint {
                Some(constraint) if constraint.is_active() => {
                    // Constraint does not apply if not within region
                    if !constraint.region().is_none_or(|x| x.contains((pointer_location - *surface_loc).to_i32_round())) {
                        return;
                    }
                    match &*constraint {
                        PointerConstraint::Locked(_locked) => {
                            pointer_locked = true;
                        }
                        PointerConstraint::Confined(confine) => {
                            pointer_confined = true;
                            confine_region = confine.region().cloned();
                        }
                    }
                }
                _ => {}
            });
        }

        // (The input thread leaves a held or fenced pointer alone.)
        self.pointer_constrained = pointer_locked || pointer_confined;
        pointer.relative_motion(self, under.clone(), &RelativeMotionEvent { delta: evt.delta(), delta_unaccel: evt.delta_unaccel(), time: evt.time() });

        // If pointer is locked, only emit relative motion
        if pointer_locked {
            pointer.frame(self);
            return;
        }

        // Clamp delta, such that the pointer never moves out of bounds
        let mut delta = self.clamp_coords(pointer_location + evt.delta()) - pointer_location;

        // Clamp the individual x and y components of delta to respect confinement regions
        if pointer_confined
            && let Some((_, surface_loc)) = &under
            && let Some(region) = &confine_region
        {
            // Clamp delta.x
            if !region.contains((pointer_location + Point::new(delta.x, 0f64) - *surface_loc).to_i32_round()) {
                delta.x = 0f64;
            }

            // Clamp delta.y
            if !region.contains((pointer_location + Point::new(0f64, delta.y) - *surface_loc).to_i32_round()) {
                delta.y = 0f64;
            }
        }

        pointer_location += delta;

        let new_under = self.surface_under(pointer_location);

        // If confined, don't move pointer if it would go outside surface
        if pointer_confined
            && let Some((surface, _)) = &under
            && new_under.as_ref().and_then(|(under, _)| under.wl_surface()) != surface.wl_surface()
        {
            pointer.frame(self);
            return;
        }

        // The surface where the pointer is now, not where it was before
        // this motion (a window just entered gets the pointer with this
        // motion, not the next).
        self.pointer_track.note(std::time::Duration::from_micros(evt.time().micros()), pointer_location);
        let action = self.entering_hot_corner(pointer_location);
        pointer.motion(self, new_under.clone(), &MotionEvent { location: pointer_location, serial, time: evt.time() });
        pointer.frame(self);
        self.overview_pointer();
        self.twitch_pointer();
        self.spring_pointer();

        // If pointer is now in a constraint region, activate it
        // TODO Anywhere else pointer is moved needs to do this
        if let Some((under, surface_location)) = new_under.and_then(|(target, loc)| Some((target.wl_surface()?.into_owned(), loc))) {
            with_pointer_constraint(&under, &pointer, |constraint| match constraint {
                Some(constraint) if !constraint.is_active() => {
                    let point = (pointer_location - surface_location).to_i32_round();
                    if constraint.region().is_none_or(|region| region.contains(point)) {
                        constraint.activate();
                    }
                }
                _ => {}
            });
        }
        self.finish_hot_corner(action);
    }

    fn on_pointer_move_absolute<B: InputBackend>(&mut self, _dh: &DisplayHandle, evt: B::PointerMotionAbsoluteEvent) {
        self.touch_hides_pointer = false;
        self.pointer_moved();

        // An absolute device (a tablet, a VM's pointer) spans every screen.
        let Some(all) = self.space.outputs().filter_map(|o| self.space.output_geometry(o)).reduce(|a, b| a.merge(b)) else {
            return;
        };
        let mut pointer_location: Point<f64, Logical> = (all.loc.x as f64 + evt.x_transformed(all.size.w), all.loc.y as f64 + evt.y_transformed(all.size.h)).into();

        // clamp to screen limits
        pointer_location = self.clamp_coords(pointer_location);

        self.absolute_mouse_motion(pointer_location, evt.time());
    }

    fn on_tablet_tool_axis<B: InputBackend>(&mut self, evt: B::TabletToolAxisEvent) {
        let tablet_seat = self.seat.tablet_seat();

        if let Some(pointer_location) = crate::touch_screens::fallback_output(self.space.outputs()).and_then(|output| self.touch_location_transformed(output, &evt)) {
            let pointer = self.pointer.clone();
            let under = self.surface_under(pointer_location);
            let tool = tablet_seat.get_tool(&evt.tool());
            let time = InputTime::now();

            pointer.motion(self, under.clone(), &MotionEvent { location: pointer_location, serial: SCOUNTER.next_serial(), time });

            if let Some(tool) = tool {
                let frame = tablet::tool::AxisFrame {
                    pressure: evt.pressure_has_changed().then(|| evt.pressure()),
                    distance: evt.distance_has_changed().then(|| evt.distance()),
                    tilt: evt.tilt_has_changed().then(|| evt.tilt()),
                    rotation: evt.rotation_has_changed().then(|| evt.rotation()),
                    slider: evt.slider_has_changed().then(|| evt.slider_position()),
                    wheel: evt.wheel_has_changed().then(|| (evt.wheel_delta(), evt.wheel_delta_discrete())),
                };

                tool.axis(self, frame);

                tool.motion(self, under, &tablet::tool::MotionEvent { location: pointer_location, serial: SCOUNTER.next_serial(), time });

                tool.frame(self, time);
            }

            pointer.frame(self);
        }
    }

    fn on_tablet_tool_proximity<B: InputBackend>(&mut self, dh: &DisplayHandle, evt: B::TabletToolProximityEvent) {
        let tablet_seat = self.seat.tablet_seat();

        if let Some(pointer_location) = crate::touch_screens::fallback_output(self.space.outputs()).and_then(|output| self.touch_location_transformed(output, &evt)) {
            let tool = evt.tool();

            let pointer = self.pointer.clone();
            let under = self.surface_under(pointer_location);
            let tablet = tablet_seat.get_tablet(&TabletDescriptor::from(&evt.device()));
            let tool = tablet_seat.get_tool(&tool).unwrap_or_else(|| tablet_seat.add_wp_tool(self, dh, &tool));

            pointer.motion(self, under.clone(), &MotionEvent { location: pointer_location, serial: SCOUNTER.next_serial(), time: evt.time() });
            pointer.frame(self);

            if let Some(tablet) = tablet {
                let frame = tablet::tool::AxisFrame {
                    pressure: evt.pressure_has_changed().then(|| evt.pressure()),
                    distance: evt.distance_has_changed().then(|| evt.distance()),
                    tilt: evt.tilt_has_changed().then(|| evt.tilt()),
                    rotation: evt.rotation_has_changed().then(|| evt.rotation()),
                    slider: evt.slider_has_changed().then(|| evt.slider_position()),
                    wheel: evt.wheel_has_changed().then(|| (evt.wheel_delta(), evt.wheel_delta_discrete())),
                };

                match evt.state() {
                    ProximityState::In => {
                        tool.proximity_in(self, under, tablet, &tablet::tool::ProximityInEvent { location: pointer_location, axis: Some(frame), serial: SCOUNTER.next_serial(), time: evt.time() });
                    }
                    ProximityState::Out => {
                        tool.proximity_out(self, &tablet::tool::ProximityOutEvent { serial: SCOUNTER.next_serial(), time: evt.time() });
                    }
                }

                // Doing this in an idle handler would allow other events (e.g. buttons) to be
                // sent as part of the same frame, which is closer to what the protocol
                // expect, and let well behaved clients accumulate events.
                tool.frame(self, evt.time());
            }
        }
    }

    fn on_tablet_tool_tip<B: InputBackend>(&mut self, evt: B::TabletToolTipEvent) {
        let tool = self.seat.tablet_seat().get_tool(&evt.tool());

        if let Some(tool) = tool {
            let serial = SCOUNTER.next_serial();

            match evt.tip_state() {
                TabletToolTipState::Down => {
                    tool.down(self, &tablet::tool::DownEvent { serial, time: evt.time() });

                    // change the keyboard focus
                    self.update_keyboard_focus(self.pointer.current_location(), serial);
                }
                TabletToolTipState::Up => {
                    tool.up(self, &tablet::tool::UpEvent { serial, time: evt.time() });
                }
            }

            tool.frame(self, evt.time());
        }
    }

    fn on_tablet_button<B: InputBackend>(&mut self, evt: B::TabletToolButtonEvent) {
        let tool = self.seat.tablet_seat().get_tool(&evt.tool());

        if let Some(tool) = tool {
            tool.button(self, &tablet::tool::ButtonEvent { serial: SCOUNTER.next_serial(), button: evt.button(), state: evt.button_state(), time: evt.time() });

            tool.frame(self, evt.time());
        }
    }

    /// Keep the pointer on a screen: a point off every screen goes to the
    /// nearest point of the nearest one, so it slides along edges and
    /// crosses wherever screens touch, however they are arranged.
    fn clamp_coords(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let screens: Vec<smithay::utils::Rectangle<i32, Logical>> = self.space.outputs().filter_map(|o| self.space.output_geometry(o)).collect();
        clamp_to_screens(&screens, pos)
    }
}

/// When the kernel stamped an input event, in microseconds of the
/// monotonic clock (libinput's): for the ones whose lateness is felt.
fn event_time<B: InputBackend>(event: &InputEvent<B>) -> Option<u64> {
    use smithay::backend::input::{Device as _, DeviceCapability, Event as _};
    Some(match event {
        InputEvent::Keyboard { event } => event.time().micros(),
        InputEvent::PointerMotion { event } => event.time().micros(),
        InputEvent::PointerMotionAbsolute { event } => event.time().micros(),
        // Not a touchpad's (one with gestures): libinput sends a tap's
        // click as the finger lifts, stamped when it touched (and with
        // tap-and-drag on, only after its tap timeout): "late" by the tap
        // itself. (Ben's log, 2026-11-13: 18 "pointer button came 104 to
        // 160 ms late", nothing else late, the loop idle.)
        InputEvent::PointerButton { event } if event.device().has_capability(DeviceCapability::Gesture) => return None,
        InputEvent::PointerButton { event } => event.time().micros(),
        InputEvent::PointerAxis { event } => event.time().micros(),
        _ => return None,
    })
}

/// `pos` if it is on one of `screens`, else the nearest point that is.
pub(crate) fn clamp_to_screens(screens: &[smithay::utils::Rectangle<i32, Logical>], pos: Point<f64, Logical>) -> Point<f64, Logical> {
    screens
        .iter()
        .map(|g| {
            // The last pixel's far edge is the next screen's.
            let x = pos.x.clamp(g.loc.x as f64, (g.loc.x + g.size.w) as f64 - 0.001);
            let y = pos.y.clamp(g.loc.y as f64, (g.loc.y + g.size.h) as f64 - 0.001);
            let d = (x - pos.x).powi(2) + (y - pos.y).powi(2);
            (d, Point::from((x, y)))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(pos, |(_, p)| p)
}

/// Use the full pointer position. Rounding the last half point puts
/// the pointer on the next screen or outside every screen.
fn screen_at<T>(screens: impl IntoIterator<Item = (T, smithay::utils::Rectangle<i32, Logical>)>, pos: Point<f64, Logical>) -> Option<(T, smithay::utils::Rectangle<i32, Logical>)> {
    screens.into_iter().find(|(_, g)| g.to_f64().contains(pos))
}

#[cfg(test)]
mod clamp_tests {
    use super::*;
    use smithay::utils::Rectangle;

    #[test]
    fn pointer_stays_on_screens() {
        // Dell at (0, 180), built-in at (4480, 180), Studio at (1920, 0).
        let screens = [Rectangle::new((0, 180).into(), (1920, 1080).into()), Rectangle::new((1920, 0).into(), (2560, 1440).into()), Rectangle::new((4480, 180).into(), (1728, 1080).into())];
        let at = |x: f64, y: f64| clamp_to_screens(&screens, (x, y).into());
        // On a screen: unchanged.
        assert_eq!(at(5000.0, 500.0), (5000.0, 500.0).into());
        // Across the Dell's right edge onto the Studio (which once couldn't be reached).
        assert_eq!(at(1925.0, 100.0), (1925.0, 100.0).into());
        // Above the Dell (no screen there): onto its top edge, not lost.
        assert_eq!(at(100.0, 50.0), (100.0, 180.0).into());
        // Far right, below everything: the built-in's corner.
        let p = at(9000.0, 5000.0);
        assert!(p.x < 6208.0 && p.x > 6207.9 && p.y < 1260.0 && p.y > 1259.9);
        // No screens: as it is.
        assert_eq!(clamp_to_screens(&[], (5.0, 5.0).into()), (5.0, 5.0).into());
    }

    #[test]
    fn pointer_held_at_an_edge_is_on_its_screen() {
        // Two screens side by side, 800 × 500 points each.
        let screens = [(1, Rectangle::new((0, 0).into(), (800, 500).into())), (2, Rectangle::new((800, 0).into(), (800, 500).into()))];
        let on = |x: f64, y: f64| screen_at(screens, clamp_to_screens(&screens.map(|(_, g)| g), (x, y).into())).map(|(n, _)| n);
        // A push past the bottom stops at y = 499.999 on the first screen.
        assert_eq!(on(400.0, 600.0), Some(1));
        // The last device pixel of the second screen at 2×.
        assert_eq!(on(1599.6, 499.6), Some(2));
        // The shared edge belongs to the second screen.
        assert_eq!(on(799.6, 100.0), Some(1));
        assert_eq!(on(800.0, 100.0), Some(2));
    }
}

/// Possible results of a keyboard action
#[allow(dead_code)] // some of these are only read if udev is enabled
#[derive(Debug)]
enum KeyAction {
    /// Quit the compositor
    Quit,
    /// Trigger a vt-switch
    VtSwitch(i32),
    /// run a command
    Run(String),
    /// Switch the current screen
    Screen(usize),
    ScaleUp,
    ScaleDown,
    RotateOutput,
    ToggleTint,
    ToggleDecorations,
    /// Do nothing more
    None,
}

/// `key` from a keyboard (`name`, asked only when it could matter) as Olo
/// takes it: Alt for Super and Super for Alt where that keyboard's change
/// places (`KeyboardSettings::swap_alt_super`: a PC keyboard's, not an
/// Apple one's on the same computer).
fn as_swapped(swap: &[String], name: impl FnOnce() -> String, key: u32) -> u32 {
    if !swap.is_empty() && matches!(key, 56 | 100 | 125 | 126) && swap.contains(&name()) { crate::keymap::swap_alt_super(key) } else { key }
}

fn process_keyboard_shortcut(modifiers: ModifiersState, keysym: Keysym) -> Option<KeyAction> {
    // The ⌘ chords live in `keymap`; Super never reaches here as a command
    // key, so these are only the emergency exits.
    if modifiers.ctrl && modifiers.alt && keysym == Keysym::BackSpace {
        Some(KeyAction::Quit)
    } else if (xkb::KEY_XF86Switch_VT_1..=xkb::KEY_XF86Switch_VT_12).contains(&keysym.raw()) {
        Some(KeyAction::VtSwitch((keysym.raw() - xkb::KEY_XF86Switch_VT_1 + 1) as i32))
    } else {
        None
    }
}

impl<BackendData: Backend> VirtualKeyboardHandler for AnvilState<BackendData> {
    fn process_virtual_keyboard_event(&mut self, event: InputEvent<VirtualKeyboardBackend>) {
        let keyboard = self.seat.get_keyboard().unwrap();

        match event {
            // The device's keycodes only mean anything under its own keymap, so
            // activate it before processing events. Anvil never switches back;
            // a real compositor should track which device the seat keymap came
            // from and restore its configured one when a physical key arrives.
            InputEvent::DeviceAdded { device } | InputEvent::Special(VirtualKeyboardSpecialEvent::KeymapChanged { device }) => {
                let Some(keymap) = device.keymap() else {
                    return;
                };
                if let Err(err) = keyboard.set_keymap_from_string(self, keymap.to_string()) {
                    warn!(?err, "Failed to apply virtual keyboard keymap");
                }
            }
            InputEvent::Keyboard { event } => {
                match self.keyboard_key_to_action::<VirtualKeyboardBackend>(event) {
                    action @ (KeyAction::None | KeyAction::Quit | KeyAction::Run(_) | KeyAction::ToggleDecorations) => self.process_common_key_action(action),
                    // VT switching and output changes are out-of-scope for virtual keyboards.
                    action => debug!(?action, "ignoring key action from a virtual keyboard"),
                }
            }
            InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. }) => {
                keyboard.with_xkb_state(self, |mut context| context.set_modifier_mask(mods_depressed, mods_latched, mods_locked, group));
            }
            _ => (),
        }
    }
}

/// How far (points) a finger being the pointer moves before it's a drag
/// (its button pressed where it came down), not a tap.
const TOUCH_DRAG: f64 = 6.0;

/// How far (points) two fingers move before what they do is decided.
const TOUCH_DECIDE: f64 = 8.0;

/// What two fingers on what takes no touch do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TwoFingers {
    Undecided,
    Scroll,
    /// Their distance apart as it began.
    Pinch {
        apart: f64,
    },
}

/// The touch screen's fingers being the pointer (`AnvilState::touch_pointer`).
#[derive(Debug, Clone, Copy)]
pub struct TouchPointer {
    source: Source,
    /// The finger that is the pointer.
    pub slot: i32,
    /// Where it came down, and where it is.
    pub down_at: Point<f64, Logical>,
    pub at: Point<f64, Logical>,
    /// Its button is pressed (it moved: a drag).
    pub pressed: bool,
    /// A second finger came: the two scroll, each one's slot and place.
    pub scroll: Option<[(i32, Point<f64, Logical>); 2]>,
    /// One of the two lifted: nothing until the other does.
    pub lifting: bool,
    /// Where the two were as the second came, and what they do.
    pub started: [Point<f64, Logical>; 2],
    pub two: TwoFingers,
}

/// Whether a synthetic `event` can be made as it is: what it names is
/// there (`there`: whether a window is), for a move over a window or a
/// finger put down or moved by one. A finger lifted is always (by its
/// slot), as is everything else.
fn deliverable(event: &olo_protocol::SyntheticEvent, there: impl Fn(olo_protocol::WindowId) -> bool) -> bool {
    use olo_protocol::{SyntheticEvent as S, TouchPhase as P};
    match event {
        S::MoveOn { window, .. } => there(*window),
        S::Touch { window: Some(w), phase: P::Down | P::Motion, .. } => there(*w),
        _ => true,
    }
}

/// Toggles Deskbar's folded state when it sits at the top right; does nothing
/// at any other corner or along the top or bottom edge.
fn toggle_deskbar_folded(deskbar: &mut olo_protocol::deskbar::DeskbarSettings) -> bool {
    if !deskbar.spot().can_fold() {
        return false;
    }
    deskbar.folded = !deskbar.folded;
    true
}

#[cfg(test)]
mod deliverable_tests {
    use olo_protocol::{
        SyntheticEvent as S, TouchPhase as P,
        deskbar::{DeskbarSettings, Spot},
    };

    #[test]
    fn toggle_deskbar_only_folds_at_top_right() {
        for off in [Spot::TopLeft, Spot::BottomRight, Spot::BottomLeft, Spot::Top, Spot::Bottom] {
            let mut d = DeskbarSettings { place: Some(off), folded: false, ..Default::default() };
            assert!(!super::toggle_deskbar_folded(&mut d), "{off:?} must not fold");
            assert!(!d.folded);
        }
        let mut d = DeskbarSettings { place: Some(Spot::TopRight), folded: false, ..Default::default() };
        assert!(super::toggle_deskbar_folded(&mut d));
        assert!(d.folded);
        assert!(super::toggle_deskbar_folded(&mut d));
        assert!(!d.folded);
    }

    /// A finger put down or moved by a window that has gone isn't made (and
    /// so isn't kept as down); one lifted is, by its slot, gone or not
    /// (Astra's review, 2026-11-29).
    #[test]
    fn a_finger_by_a_window_gone_goes_down_nowhere_and_lifts_all_the_same() {
        let touch = |phase| S::Touch { slot: 0, phase, x: 1.0, y: 1.0, window: Some(9) };
        let gone = |_| false;
        assert!(!super::deliverable(&touch(P::Down), gone), "down by a window gone: not made");
        assert!(!super::deliverable(&touch(P::Motion), gone));
        assert!(super::deliverable(&touch(P::Up), gone), "lifted by its slot, always");
        assert!(super::deliverable(&touch(P::Down), |_| true));
        assert!(!super::deliverable(&S::MoveOn { window: 9, x: 1.0, y: 1.0 }, gone));
        assert!(super::deliverable(&S::Key { key: 30, pressed: true }, gone));
    }
}

#[cfg(all(test, feature = "udev"))]
#[path = "touch_input_tests.rs"]
pub(crate) mod touch_input_tests;

#[cfg(all(test, feature = "udev"))]
#[path = "bundle_input_tests.rs"]
mod bundle_input_tests;

#[cfg(all(test, feature = "udev"))]
#[path = "command_input_tests.rs"]
mod command_input_tests;

#[cfg(all(test, feature = "udev"))]
#[path = "swipe_input_tests.rs"]
mod swipe_input_tests;

#[cfg(all(test, feature = "udev"))]
#[path = "sight_tests.rs"]
mod sight_tests;

#[cfg(all(test, feature = "udev"))]
#[path = "twitch_input_tests.rs"]
mod twitch_input_tests;

#[cfg(all(test, feature = "udev"))]
#[path = "program_key_tests.rs"]
mod program_key_tests;
