//! Hot corners (Preferences ▸ Hot Corners, `Settings::hot_corners`). When
//! the person moves the pointer into a corner of the screen with Shift
//! held, app_server runs that corner's action: the Overview, the App
//! Overview or Show Desktop. Shift keeps a move to Deskbar's corner, or
//! across to another display, from running anything. The screen saver's
//! two corners (`saver.rs`) are found here too, and they work without
//! Shift.
//!
//! Only the desktop's outer corners count, where the pointer stops. Where
//! two displays meet, the pointer passes through a corner of each, and
//! neither corner counts. An action runs when the pointer comes into its
//! corner, and runs again only after the pointer has left. Nothing runs
//! while the pointer is busy (`pointer_busy`). An agent's synthetic moves
//! (`synthetic_input`) only record where the pointer is. When no corner
//! has an action, each move returns at once.

use olo_protocol::{Corner, CornerUse};
use smithay::utils::{Logical, Point, Rectangle};
use tracing::info;

use crate::state::{AnvilState, Backend};

/// How close to a corner counts, in points.
const CORNER: f64 = 3.0;

#[derive(Debug, Default)]
pub struct HotCorner {
    /// The corner the pointer was in after the last move.
    at: Option<Corner>,
}

/// The outer corner of `screens` that `p` is in, if any. A corner is
/// outer when no display lies just beyond it to the side, above or
/// below, or diagonally across.
pub fn corner_of(screens: &[Rectangle<i32, Logical>], p: Point<f64, Logical>) -> Option<Corner> {
    let on_one = |x: f64, y: f64| screens.iter().any(|s| s.to_f64().contains(Point::from((x, y))));
    let g = screens.iter().map(|s| s.to_f64()).find(|g| g.contains(p))?;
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
    (!on_one(side, p.y) && !on_one(p.x, end) && !on_one(side, end)).then_some(corner)
}

impl<B: Backend + 'static> AnvilState<B> {
    /// The corner the pointer is in, if any (`corner_of`).
    pub fn pointer_corner(&self) -> Option<Corner> {
        let screens: Vec<_> = self.space.outputs().filter_map(|o| self.space.output_geometry(o)).collect();
        corner_of(&screens, self.pointer.current_location())
    }

    /// Called after each move of the person's pointer. Runs the action of
    /// the corner the pointer has just come into, if Shift is held alone
    /// and the pointer isn't busy.
    pub fn hot_corner_moved(&mut self) {
        if !self.settings.hot_corners.as_ref().is_some_and(|h| h.any()) {
            self.hot_corner.at = None;
            return;
        }
        let at = self.pointer_corner();
        let came = at.is_some() && at != self.hot_corner.at;
        self.hot_corner.at = at;
        let Some(corner) = at.filter(|_| came) else { return };
        // (As Preferences shows it: a screen saver corner is the screen
        // saver's, whatever else the settings say of it.)
        let Some(CornerUse::Action(action)) = self.settings.corner_use(corner) else { return };
        if !self.shift_alone() || self.pointer_busy() {
            return;
        }
        info!(?corner, ?action, "hot corner");
        self.run_shortcut(action.shortcut(), None);
    }

    /// Called after an agent's synthetic move. Records the corner the
    /// pointer is in and runs nothing. The person's next move inside that
    /// corner runs nothing either, because the pointer hasn't come into it.
    pub fn hot_corner_followed(&mut self) {
        if self.settings.hot_corners.as_ref().is_some_and(|h| h.any()) {
            self.hot_corner.at = self.pointer_corner();
        }
    }

    /// Whether Shift is held with no other modifier. A chord such as
    /// Ctrl+Shift belongs to a shortcut, so it runs no corner.
    fn shift_alone(&self) -> bool {
        self.seat.get_keyboard().is_some_and(|k| {
            let m = k.modifier_state();
            m.shift && !(m.ctrl || m.alt || m.logo)
        })
    }

    /// Whether the pointer is busy with something a corner must not
    /// interrupt: a held button or any drag, a client that has locked or
    /// confined the pointer (a game), a full-screen window under it, the
    /// lock screen or Olo Rescue.
    fn pointer_busy(&self) -> bool {
        self.pointer.is_grabbed()
            || self.dragging
            || self.bundles.tab_held()
            || self.overview_held()
            || self.pointer_constrained
            || self.lock.locked()
            || self.rescue.is_some()
            || self.pointer_held_and_over_fullscreen().1
    }
}

#[cfg(all(test, feature = "udev"))]
mod tests {
    use olo_protocol::{Corner, CornerAction, CornerUse, SyntheticEvent as Input};
    use smithay::{backend::input::InputTime, input::pointer::MotionEvent, utils::SERIAL_COUNTER};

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

    /// The person's mouse moved the pointer to `(x, y)`: placed, and then
    /// looked at as `on_pointer_move` does after every motion.
    fn mouse_to(rig: &mut Rig, x: f64, y: f64) {
        let location = (x, y).into();
        let under = rig.state.surface_under(location);
        let pointer = rig.state.pointer.clone();
        pointer.motion(&mut rig.state, under, &MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time: InputTime::now() });
        pointer.frame(&mut rig.state);
        rig.state.hot_corner_moved();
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
            key(&mut rig, CTRL, true);
            key(&mut rig, SHIFT, true);
            mouse_to(&mut rig, RIGHT, 0.0);
            assert!(!overview(&rig), "Control and Shift");
            key(&mut rig, CTRL, false);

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

    /// The screen saver's "Fade now" corner is an outer corner too.
    /// Crossing to the other display along the top no longer starts it.
    #[test]
    fn the_screen_savers_corner_is_an_outer_corner_too() {
        isolated("hot_corners::tests::the_screen_savers_corner_is_an_outer_corner_too", || {
            let mut rig = Rig::start();
            rig.state.saver.use_test_launches();
            rig.state.settings.set_corner_use(Corner::TopRight, Some(CornerUse::StartScreenSaver));
            let reach = |rig: &mut Rig, x: f64| {
                mouse_to(rig, x, 0.0);
                rig.state.power_activity();
                rig.step();
                rig.state.saver.test_launches().len()
            };
            assert_eq!(reach(&mut rig, WIDTH as f64 - 1.0), 0, "the first display's top right, where the second begins");
            assert_eq!(reach(&mut rig, RIGHT), 1, "the second display's top right");
        });
    }
}
