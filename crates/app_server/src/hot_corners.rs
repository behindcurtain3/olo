//! Hold Shift and enter an exposed corner to run a desktop shortcut.
//! The screen saver still uses every display's own corners without Shift.

use olo_protocol::{Corner, CornerAction, CornerUse};
use smithay::{
    output::Output,
    utils::{Logical, Point},
};

use crate::state::{AnvilState, Backend};

/// The screen saver's original reach, in points from the last pixel.
const CORNER: f64 = 3.0;

impl<B: Backend + 'static> AnvilState<B> {
    /// The screen saver also works at the join between displays.
    pub fn pointer_corner(&self) -> Option<Corner> {
        self.corner_at(self.pointer.current_location(), false).map(|(_, corner)| corner)
    }

    fn corner_at(&self, p: Point<f64, Logical>, outer_only: bool) -> Option<(&Output, Corner)> {
        let (output, g) = self.space.outputs().find_map(|output| {
            let g = self.space.output_geometry(output)?.to_f64();
            g.contains(p).then_some((output, g))
        })?;
        let (x0, y0, x1, y1) = (g.loc.x, g.loc.y, g.loc.x + g.size.w, g.loc.y + g.size.h);
        let (left, top) = (p.x - x0 <= CORNER, p.y - y0 <= CORNER);
        let (right, bottom) = (x1 - p.x <= CORNER + 1.0, y1 - p.y <= CORNER + 1.0);
        let (corner, side, end) = match (left, right, top, bottom) {
            (true, _, true, _) => (Corner::TopLeft, x0 - 0.5, y0 - 0.5),
            (_, true, true, _) => (Corner::TopRight, x1 + 0.5, y0 - 0.5),
            (true, _, _, true) => (Corner::BottomLeft, x0 - 0.5, y1 + 0.5),
            (_, true, _, true) => (Corner::BottomRight, x1 + 0.5, y1 + 0.5),
            _ => return None,
        };
        // A neighbour across either edge or the diagonal leaves a way through.
        if outer_only && [(side, p.y), (p.x, end), (side, end)].into_iter().any(|probe| self.space.output_under(probe).next().is_some()) {
            return None;
        }
        Some((output, corner))
    }

    /// Compare both ends of a real move in the current layout. Warps,
    /// settings changes and synthetic moves need no latch of their own.
    pub(crate) fn entering_hot_corner(&self, to: Point<f64, Logical>) -> Option<CornerAction> {
        if !self.settings.hot_corners.as_ref().is_some_and(|h| h.any()) {
            return None;
        }
        let (output, corner) = self.corner_at(to, true)?;
        let Some(CornerUse::Action(action)) = self.settings.corner_use(corner) else { return None };
        if self.corner_at(self.pointer.current_location(), true) == Some((output, corner))
            || !self.shift_alone()
            || !self.corner_buttons.is_empty()
            || self.pointer.is_grabbed()
            || self.dragging
            || self.bundles.tab_held()
            || self.overview_held()
            || self.lock.locked()
            || self.rescue.is_some()
            || crate::shell::shown_fullscreen(&self.space, output).is_some()
            || self.pointer_held_and_over_fullscreen().0
        {
            return None;
        }
        Some(action)
    }

    /// A client may have taken the pointer as it entered the surface.
    pub(crate) fn finish_hot_corner(&mut self, action: Option<CornerAction>) {
        if let Some(action) = action
            && self.pointer_held_and_over_fullscreen() == (false, false)
        {
            self.run_shortcut(action.shortcut(), None);
        }
    }

    fn shift_alone(&self) -> bool {
        let chord = self.keymap.chord_now(0);
        self.seat.get_keyboard().is_some_and(|k| {
            let m = k.modifier_state();
            m.shift && !(chord.ctrl || chord.alt || chord.cmd || m.ctrl || m.alt || m.logo || m.iso_level3_shift || m.iso_level5_shift)
        })
    }
}

#[cfg(all(test, feature = "udev"))]
mod tests {
    use olo_protocol::{Corner, CornerAction, CornerUse, SyntheticEvent as Input};

    use crate::{
        input_handler::touch_input_tests::Window,
        test_panels::{HEIGHT, Rig, WIDTH, isolated},
    };

    const SHIFT: u32 = 42;
    const CTRL: u32 = 29;
    const LEFT_BUTTON: u32 = 0x110;
    /// The rig's two displays side by side: the second's right edge.
    const RIGHT: f64 = 2.0 * WIDTH as f64 - 1.0;
    const BOTTOM: f64 = HEIGHT as f64 - 1.0;

    // Send an absolute move through the windowed backend on builds that
    // include it. The device spans the output under the requested point.
    fn mouse_to(rig: &mut Rig, x: f64, y: f64) {
        #[cfg(feature = "winit")]
        {
            use crate::input_thread::{Abs, Absolute, Ev, Threaded, test_touch_device};
            use smithay::backend::input::InputEvent;
            let output = rig.state.space.output_under((x, y)).next().unwrap();
            let name = output.name();
            let g = rig.state.space.output_geometry(output).unwrap().to_f64();
            let at = Abs { x, y, fx: (x - g.loc.x) / g.size.w, fy: (y - g.loc.y) / g.size.h };
            let event = Ev { time: 1, device: test_touch_device(1, "Pointer", &name), data: Absolute { at } };
            rig.state.process_input_event_windowed::<Threaded>(InputEvent::PointerMotionAbsolute { event }, &name);
        }
        #[cfg(not(feature = "winit"))]
        rig.state.absolute_mouse_motion((x, y).into(), smithay::backend::input::InputTime::now());
    }

    fn key(rig: &mut Rig, key: u32, pressed: bool) {
        assert!(rig.state.synthetic_input(Input::Key { key, pressed }));
    }

    fn overview(rig: &Rig) -> bool {
        rig.state.overview_info().shown
    }

    /// The Overview's corner is the second display's top right. Reaching
    /// it with Shift held opens the Overview once, and reaching it again
    /// closes it. The corners where the two displays meet do nothing, and
    /// so does reaching the corner without Shift, with Ctrl and Shift,
    /// with a button held (tried on Show Desktop's corner) or by an
    /// agent's move.
    #[test]
    fn a_corner_runs_its_action_where_the_pointer_stops_with_shift_held() {
        isolated("hot_corners::tests::a_corner_runs_its_action_where_the_pointer_stops_with_shift_held", || {
            let mut rig = Rig::start();
            rig.state.settings.set_corner_use(Corner::TopRight, Some(CornerUse::Action(CornerAction::Overview)));
            mouse_to(&mut rig, 300.0, 300.0);
            key(&mut rig, SHIFT, true);
            // Along the top, through the corners where the displays meet.
            for x in [600.0, 639.0, 640.0, 700.0] {
                mouse_to(&mut rig, x, 0.0);
                assert!(!overview(&rig), "the displays meet at {x}");
            }
            mouse_to(&mut rig, RIGHT, 0.0);
            assert!(overview(&rig), "out at the outer corner");
            // Moving inside the corner runs nothing again.
            mouse_to(&mut rig, RIGHT - 1.0, 1.0);
            assert!(overview(&rig));
            mouse_to(&mut rig, 900.0, 200.0);
            mouse_to(&mut rig, RIGHT, 0.0);
            assert!(!overview(&rig), "back, as its shortcut does");

            // Without Shift, or with Control too: nothing.
            key(&mut rig, SHIFT, false);
            mouse_to(&mut rig, 900.0, 200.0);
            mouse_to(&mut rig, RIGHT, 0.0);
            assert!(!overview(&rig), "no Shift");
            mouse_to(&mut rig, 900.0, 200.0);
            key(&mut rig, SHIFT, true);
            for extra in [CTRL, 56, 125, 100] {
                key(&mut rig, extra, true);
                mouse_to(&mut rig, RIGHT, 0.0);
                assert!(!overview(&rig), "Shift with key {extra}");
                key(&mut rig, extra, false);
                mouse_to(&mut rig, 900.0, 200.0);
            }

            // A held button, as in a drag heading there, runs nothing.
            // This uses Show Desktop's corner at the bottom right, because
            // the Overview refuses to open during a grab on its own.
            rig.state.settings.set_corner_use(Corner::BottomRight, Some(CornerUse::Action(CornerAction::ShowDesktop)));
            let _amber = Window::framed(&mut rig, 0);
            let shown = |rig: &Rig| rig.state.all_windows().iter().any(|w| !w.meta().minimized.get());
            mouse_to(&mut rig, 900.0, 200.0);
            assert!(rig.state.synthetic_input(Input::Button { button: LEFT_BUTTON, pressed: true }));
            mouse_to(&mut rig, RIGHT, BOTTOM);
            assert!(shown(&rig), "a button held");
            assert!(rig.state.synthetic_input(Input::Button { button: LEFT_BUTTON, pressed: false }));
            mouse_to(&mut rig, 900.0, 200.0);
            mouse_to(&mut rig, RIGHT, BOTTOM);
            assert!(!shown(&rig), "the desktop shown once the button is up");

            // An agent's move into the corner runs nothing, and neither
            // does the person's next move inside it.
            mouse_to(&mut rig, 900.0, 200.0);
            assert!(rig.state.synthetic_input(Input::Move { x: RIGHT, y: 0.0 }));
            assert!(!overview(&rig), "an agent's move");
            mouse_to(&mut rig, RIGHT - 1.0, 1.0);
            assert!(!overview(&rig), "the person's move inside the corner an agent reached");
        });
    }

    #[test]
    fn fade_now_still_works_at_a_shared_corner_without_shift() {
        isolated("hot_corners::tests::fade_now_still_works_at_a_shared_corner_without_shift", || {
            let mut rig = Rig::start();
            rig.state.saver.use_test_launches();
            rig.state.settings.screen_saver.enabled = true;
            rig.state.settings.set_corner_use(Corner::TopRight, Some(CornerUse::StartScreenSaver));
            mouse_to(&mut rig, WIDTH as f64 - 1.0, 0.0);
            rig.state.power_activity();
            rig.step();
            assert_eq!(rig.state.saver.test_launches().len(), 1);
        });
    }

    #[test]
    fn offset_displays_have_separate_exposed_corners() {
        isolated("hot_corners::tests::offset_displays_have_separate_exposed_corners", || {
            let mut rig = Rig::start();
            rig.state.space.map_output(&rig.panels[1], (WIDTH, 100));
            rig.state.settings.set_corner_use(Corner::TopRight, Some(CornerUse::Action(CornerAction::Overview)));
            key(&mut rig, SHIFT, true);
            rig.state.warp_pointer((WIDTH as f64 - 1.0, 0.0).into());
            mouse_to(&mut rig, WIDTH as f64 - 2.0, 0.0);
            assert!(!overview(&rig), "a nudge after a warp");
            mouse_to(&mut rig, 200.0, 200.0);
            mouse_to(&mut rig, WIDTH as f64 - 1.0, 0.0);
            assert!(overview(&rig));
            mouse_to(&mut rig, RIGHT, 100.0);
            assert!(!overview(&rig), "the second top right is a new entry");
        });
    }

    #[test]
    fn the_corner_waits_for_release_even_after_escape_or_an_overview_click() {
        isolated("hot_corners::tests::the_corner_waits_for_release_even_after_escape_or_an_overview_click", || {
            for drag in [false, true] {
                let mut rig = Rig::start();
                let _client = Window::framed(&mut rig, 0);
                let window = rig.state.space.elements().next().unwrap().clone();
                rig.state.settings.set_corner_use(Corner::BottomRight, Some(CornerUse::Action(CornerAction::ShowDesktop)));
                if drag {
                    window.meta().placed.set(true);
                    rig.state.settings.keyboard.drag_windows = Some(olo_protocol::DragKey::Alt);
                    mouse_to(&mut rig, 240.0, 240.0);
                    key(&mut rig, 56, true);
                } else {
                    rig.state.open_overview();
                    mouse_to(&mut rig, 2.0, 2.0);
                }
                let button = |rig: &mut Rig, pressed| assert!(rig.state.synthetic_input(Input::Button { button: LEFT_BUTTON, pressed }));
                button(&mut rig, true);
                if drag {
                    mouse_to(&mut rig, 280.0, 280.0);
                    assert!(rig.state.pointer.is_grabbed());
                    key(&mut rig, 1, true);
                    key(&mut rig, 1, false);
                    key(&mut rig, 56, false);
                }
                assert!(!rig.state.pointer.is_grabbed());
                key(&mut rig, SHIFT, true);
                mouse_to(&mut rig, RIGHT, BOTTOM);
                assert!(!window.meta().minimized.get(), "the button is still down (drag: {drag})");
                button(&mut rig, false);
                mouse_to(&mut rig, RIGHT - 1.0, BOTTOM);
                assert!(!window.meta().minimized.get());
                mouse_to(&mut rig, 800.0, 100.0);
                mouse_to(&mut rig, RIGHT, BOTTOM);
                assert!(window.meta().minimized.get());
            }
        });
    }

    #[test]
    fn a_corner_on_a_full_screen_display_ignores_the_window_in_front() {
        isolated("hot_corners::tests::a_corner_on_a_full_screen_display_ignores_the_window_in_front", || {
            let mut rig = Rig::start();
            let mut full = Window::framed(&mut rig, 0);
            let window = rig.state.space.elements().next().unwrap().clone();
            window.meta().placed.set(true);
            let _front = Window::framed(&mut rig, 2);
            let front = rig.state.space.elements().find(|&w| *w != window).unwrap().clone();
            full.go_fullscreen(&mut rig);
            rig.state.space.map_element(front, (-80, -80), true);
            rig.state.space.refresh();
            rig.state.settings.set_corner_use(Corner::TopLeft, Some(CornerUse::Action(CornerAction::Overview)));
            rig.state.settings.set_corner_use(Corner::TopRight, Some(CornerUse::Action(CornerAction::Overview)));
            assert!(crate::shell::shown_fullscreen(&rig.state.space, &rig.panels[0]).is_some());
            mouse_to(&mut rig, 200.0, 200.0);
            key(&mut rig, SHIFT, true);
            mouse_to(&mut rig, 0.0, 0.0);
            assert!(rig.state.pointer.current_focus().is_some() && !rig.state.pointer_held_and_over_fullscreen().1);
            assert!(!overview(&rig));
            mouse_to(&mut rig, RIGHT, 0.0);
            assert!(overview(&rig));
        });
    }

    #[test]
    fn a_pointer_fence_blocks_the_corner_until_released() {
        isolated("hot_corners::tests::a_pointer_fence_blocks_the_corner_until_released", || {
            let mut rig = Rig::start();
            let mut client = Window::framed(&mut rig, 0);
            rig.state.settings.set_corner_use(Corner::TopRight, Some(CornerUse::Action(CornerAction::Overview)));
            mouse_to(&mut rig, 200.0, 200.0);
            let fence = client.confine(&mut rig);
            assert!(rig.state.pointer_held_and_over_fullscreen().0);
            key(&mut rig, SHIFT, true);
            mouse_to(&mut rig, RIGHT, 0.0);
            assert!(!overview(&rig));
            fence.destroy();
            client.title(&mut rig, "Amber");
            mouse_to(&mut rig, 200.0, 200.0);
            mouse_to(&mut rig, RIGHT, 0.0);
            assert!(overview(&rig));
        });
    }
}
