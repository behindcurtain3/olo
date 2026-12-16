//! Touchpad swipes app_server keeps for itself (issue #60).
//!
//! Sideways, with the fingers Preferences ▸ Touchpad & Mouse gives
//! workspaces (`TouchpadSettings::workspace_swipe`: four unless set to
//! three), the display under the pointer slides to the workspace beside
//! it as the fingers go ([`WORKSPACE_TRAVEL`] for a whole one, however
//! wide the display), and settles on the nearer of the two when they
//! lift: the switch is made then, and the rest of the way is an
//! animation. Three fingers up open the Overview and down close it,
//! following the fingers the same way; with neither overview out, down
//! open the app Overview (the focused app's windows, as ⌃↓ does) and up
//! close it, as on a Mac. Every other swipe reaches the
//! window under the pointer as it came: a kit window takes three fingers
//! or more sideways as Back and Forward (`olo_interface`'s `swiped_to`),
//! so whichever count workspaces don't have keeps doing that.
//!
//! Sideways swipes go with the fingers unless natural swiping is off
//! (`TouchpadSettings::natural_swipe`, [`AnvilState::swipe_way`]): then
//! fingers to the right bring in the next workspace. The kit turns Back
//! and Forward round the same way; up is the Overview either way.
//!
//! As on a Mac, fingers still moving as they lift carry on: where a
//! swipe lands is where they would have come to rest gliding as momentum
//! scrolling does (`momentum::flick`, `momentum::coast`), so a short
//! flick switches as well as a long, slow swipe.
//!
//! libinput calls a swipe off when its count of fingers changes for more
//! than 100 ms (`DEFAULT_GESTURE_SWITCH_TIMEOUT`): fingers lifting one by
//! one, the last that long after the first, which people do all the
//! time, and a finger put down or lifted to make a swipe of another
//! count. One of app_server's own it calls off is a lift
//! (`on_gesture_swipe_end`), as GNOME Shell's swipe tracker takes one
//! (its `TouchpadGesturePhase.CANCEL` ends a swipe as `END` does): taking
//! it back undid swipes that had plainly gone far enough. A window's
//! stays called off, so the swipe of three fingers that a fourth turned
//! into another makes no Back or Forward. While the fingers lift one by
//! one libinput sends no moves ([`HELD`]), so a lift that soon after the
//! last move is judged as if it came right after it: on a tester's
//! MacBook Pro, flicks lifted 56 and 64 ms after libinput's last move
//! otherwise sprang back.
//!
//! A swipe is its [`Hand`]'s: the touchpad's, a connection's that owns
//! its input, or the one hand every other connection shares (as their
//! keys and buttons are). Only that hand moves it and ends it, and a move
//! or a lift that comes late from another (one whose swipe was taken
//! from it by a newer begin) does nothing. A swipe called off by its hand
//! (an agent's `SwipeEnd` with `cancelled`, or the connection that began
//! it gone, `ipc::HeldInput::Swipe`) puts back what it held as it was
//! when it began, with no flick: the workspace springs back, the
//! Overview goes back out or away, and a window's swipe is sent as
//! called off. What takes the pointer or the screen while a swipe is
//! app_server's or still being decided takes it the same way, and the
//! rest of the gesture does nothing until the fingers lift
//! ([`AnvilState::swipe_interrupted`]): the lock screen, a press or a
//! finger on the touch screen, a grab of the pointer or of the touch
//! screen (a window moved, a drag), a window of the Overview held down
//! on, Twitcher, the session paused, and the display sliding not as it
//! was ([`AnvilState::swipe_displays_changed`]). A swipe that begins
//! over one of those is the window's from the start, as it comes.
//!
//! What a swipe is for is decided once its fingers have moved [`DECIDE`]
//! points one way at least twice as far as the other ([`LEADS`]), or
//! [`DECIDE_ANYWAY`] points if they set off diagonally: until then its
//! begin is held back from the window, and sent with the way the fingers
//! went so far if the swipe is the window's. (A tester's swipe up that
//! set off 12 points left and 11 up switched the workspace.)
//!
//! While a display slides, `render::space_elements` draws its workspace's
//! windows [`Slide::offset`] points to the side, and the workspace beside
//! it next to them: its windows as they were left (parked, they show
//! their last frame) and its colour under the wallpaper. Deskbar, the
//! desktop, the wallpaper and windows on every workspace (picture in
//! picture, `all_workspaces`) stay where they are. Nothing is drawn for
//! it at rest: a display rests as soon as its slide has settled. Its
//! windows aren't where they are drawn meanwhile, so the pointer and the
//! touch screen reach only what is over them (Deskbar) until it rests
//! (`input_handler`'s `surface_under`); and a share of one of its
//! workspaces shows that workspace at rest, never the one beside it
//! ([`AtRest`]).
//!
//! Agents and tests swipe as a touchpad does: `SyntheticEvent::SwipeBegin`,
//! `SwipeMove` and `SwipeEnd`, or a whole `Swipe`. A synthetic swipe keeps
//! its own time ([`Moves::after`]): each move and the lift come as many
//! milliseconds after the event before as they say, so a flick is the
//! same however fast the requests arrive.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        input::InputTime,
        renderer::{
            element::{Id, Kind, solid::SolidColorRenderElement},
            utils::CommitCounter,
        },
    },
    input::pointer::{GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent},
    output::{Output, WeakOutput},
    utils::{Logical, Physical, Point, Rectangle, SERIAL_COUNTER as SCOUNTER, Serial},
};

use crate::{
    shell::WindowElement,
    state::{AnvilState, Backend},
};

/// How far a swipe's fingers move before it is decided (points of the
/// pointer's travel): sideways or up and down, and so whose it is.
const DECIDE: f64 = 8.0;

/// How many times further one way than the other the fingers go for a
/// swipe to be decided at [`DECIDE`].
const LEADS: f64 = 2.0;

/// How far fingers that set off diagonally go before their swipe is
/// decided anyway, the way they went further (points).
const DECIDE_ANYWAY: f64 = 6.0 * DECIDE;

/// How long libinput holds back a swipe's moves while its fingers lift
/// one by one, waiting to see how many stay (its gesture switch timeout):
/// a lift sooner than this after the last move is the fingers lifting as
/// they went, not resting first.
const HELD: Duration = Duration::from_millis(100);

/// How far three fingers go up to bring the Overview all the way out
/// (points of the pointer's travel), and down to put it all the way away
/// (the app Overview the other way round).
pub const OVERVIEW_TRAVEL: f64 = 400.0;

/// How far the fingers go sideways to slide a whole workspace across
/// (points of the pointer's travel), on any display: half of it, or a
/// flick, switches.
pub const WORKSPACE_TRAVEL: f64 = 400.0;

/// How long after the event before it a synthetic swipe's move or lift
/// comes, unless it says: slow enough that it lands where it was left.
const SYNTHETIC_MS: u32 = 100;

/// How long a workspace takes to settle from a whole display away after
/// the fingers lift (from nearer, less, down to [`SETTLE_LEAST`] of it).
const SETTLE: Duration = Duration::from_millis(260);
const SETTLE_LEAST: f64 = 0.4;

/// How far past the first or last workspace the fingers can pull it, at
/// most (of the display's width): it gives, and comes back.
const PULL: f64 = 0.12;

/// The most of a swipe's moves kept to tell a flick: a touchpad sends a
/// few dozen in [`crate::momentum::WINDOW`], and an agent's moves all at
/// once (`ms` 0) are bounded too.
const MOVES_KEPT: usize = 64;

/// Whose fingers a swipe's are: only the hand that began a swipe moves
/// it and lifts or calls it off.
#[derive(Clone, Debug)]
pub enum Hand {
    /// The touchpad's (libinput's).
    Touchpad,
    /// A connection's that owns its input (`Request::OwnInput`).
    Owner(Weak<crate::ipc::Conn>),
    /// Every other connection's, and app_server's own synthetic input:
    /// one hand, as their keys and buttons are (`tsession` sends each step
    /// of a swipe on a connection of its own).
    Anyone,
}

impl PartialEq for Hand {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Owner(a), Self::Owner(b)) => a.ptr_eq(b),
            (Self::Touchpad, Self::Touchpad) | (Self::Anyone, Self::Anyone) => true,
            _ => false,
        }
    }
}

/// What the swipe going on is for.
#[derive(Debug)]
pub enum Swipe {
    /// Not far enough yet to say: its begin, held back from the window,
    /// and how far the fingers have gone.
    Deciding { fingers: u32, serial: Serial, time: InputTime, dx: f64, dy: f64 },
    /// The window under the pointer's: everything goes to it as it comes.
    Window,
    /// Switching the workspace of display `output` (named), the fingers
    /// `travel` points to the right so far (left negative).
    Workspaces { output: String, travel: f64 },
    /// Holding the Overview: it was `from` of the way out, and the fingers
    /// have gone `up` points up since (down negative). With `app`, the
    /// app Overview of that app, which down brings out.
    /// Cancellation restores whether it was open even mid-animation.
    Overview { from: f64, up: f64, app: Option<String>, was_open: bool },
    /// Kept, and nothing done with it (up with the Overview out, down
    /// with the app Overview out, or with nothing to show).
    Kept,
}

/// A display's workspaces sliding under the fingers, or settling after.
struct Slide {
    output: String,
    /// The display it began on (smithay's: another monitor on the
    /// connector, or the same one plugged in again, is another), where it
    /// was, and the workspace it showed: any of them changed ends the
    /// slide and switches nothing ([`AnvilState::slide_display`]).
    display: WeakOutput,
    geometry: Rectangle<i32, Logical>,
    showing: u32,
    /// The display's width (points): the workspace beside is this far
    /// from the one showing.
    width: f64,
    /// Where the workspace showing is drawn while the fingers hold it:
    /// how far right of its place (points; left negative).
    offset: f64,
    /// Settling, once they lifted: since when, and from what offset.
    settling: Option<(Instant, f64)>,
    /// The workspaces beside it: the one before, on the left, and the one
    /// after, on the right (none past the first or the last).
    before: Option<Beside>,
    after: Option<Beside>,
}

/// A workspace beside the one showing, as a slide draws it.
struct Beside {
    /// Its windows, front first, where they were left.
    windows: Vec<(WindowElement, Point<i32, Logical>)>,
    /// Its colour (premultiplied: opaque), and the fill's id.
    color: [f32; 4],
    fill: Id,
}

impl Slide {
    /// Where the workspace showing is drawn now.
    fn offset(&self, now: Instant) -> f64 {
        match self.settling {
            Some((at, from)) => from * (1.0 - crate::overview::ease(now.saturating_duration_since(at).as_secs_f64() / self.settle_time(from).as_secs_f64())),
            None => self.offset,
        }
    }

    fn settle_time(&self, from: f64) -> Duration {
        SETTLE.mul_f64((from.abs() / self.width.max(1.0)).clamp(SETTLE_LEAST, 1.0))
    }

    /// Settled: where it was going, and nothing more to draw.
    fn settled(&self, now: Instant) -> bool {
        self.settling.is_some_and(|(at, from)| now.saturating_duration_since(at) >= self.settle_time(from))
    }

    /// The workspace uncovered at `offset`: before it for a slide to the
    /// right, after it for one to the left.
    fn beside(&self, offset: f64) -> Option<&Beside> {
        if offset > 0.0 { self.before.as_ref() } else { self.after.as_ref() }
    }

    /// Where `travel` points of the fingers put the workspace showing:
    /// the display's width for [`WORKSPACE_TRAVEL`], and no further;
    /// past the first or the last workspace, giving less and less
    /// ([`PULL`]).
    fn follow(&self, travel: f64) -> f64 {
        let along = travel * self.width / WORKSPACE_TRAVEL;
        let beside = if along > 0.0 { self.before.is_some() } else { self.after.is_some() };
        if beside {
            along.clamp(-self.width, self.width)
        } else {
            let most = PULL * self.width;
            along.signum() * most * along.abs() / (along.abs() + most)
        }
    }
}

/// The swipe going on's events: when it began and its fingers' moves
/// since (event time in microseconds, and how far), the last
/// `momentum::WINDOW` of them and no more than [`MOVES_KEPT`], to tell a
/// flick when they lift.
#[derive(Debug, Default)]
pub struct Moves {
    began: u64,
    moves: VecDeque<(u64, f64, f64)>,
}

impl Moves {
    fn begin(&mut self, time: InputTime) {
        self.began = time.micros();
        self.moves.clear();
    }

    fn moved(&mut self, time: InputTime, dx: f64, dy: f64) {
        let t = time.micros();
        self.moves.push_back((t, dx, dy));
        while self.moves.len() > MOVES_KEPT || self.moves.front().is_some_and(|m| t.saturating_sub(m.0) > crate::momentum::WINDOW.as_micros() as u64) {
            self.moves.pop_front();
        }
    }

    /// A synthetic swipe's next event's time: `ms` after the last one
    /// ([`SYNTHETIC_MS`] unless given).
    pub fn after(&self, ms: Option<u32>) -> InputTime {
        let last = self.moves.back().map_or(self.began, |m| m.0);
        InputTime::from_micros(last + u64::from(ms.unwrap_or(SYNTHETIC_MS)) * 1000)
    }

    /// How much further the fingers lifting at `time` carry it (points,
    /// x and y): where a flick would glide to rest, nothing if they were
    /// slow or resting.
    fn carry(&mut self, time: InputTime) -> (f64, f64) {
        let mut lift = time.micros();
        let moves = std::mem::take(&mut self.moves);
        // (Lifted while libinput held its moves back: as it went.)
        if let Some(&(last, ..)) = moves.back()
            && lift.saturating_sub(last) < HELD.as_micros() as u64
        {
            lift = lift.min(last + crate::momentum::STEP.as_micros() as u64);
        }
        let speed = crate::momentum::flick(moves.iter().map(|m| (Duration::from_micros(lift.saturating_sub(m.0)), m.1, m.2)));
        speed.map_or((0.0, 0.0), |(vx, vy)| (crate::momentum::coast(vx), crate::momentum::coast(vy)))
    }
}

/// How far out an overview held from `from` is, the fingers `up` points
/// up since: up brings the Overview out, down the app Overview (`app`).
fn overview_at(from: f64, up: f64, app: bool) -> f64 {
    let out = if app { -up } else { up };
    from + out / OVERVIEW_TRAVEL
}

/// Whether a swipe whose fingers have gone `x`, `y` is decided: once one
/// way leads, or diagonally far enough that they've shown which they
/// meant.
fn decided(x: f64, y: f64) -> bool {
    let (far, most, least) = (x.hypot(y), x.abs().max(y.abs()), x.abs().min(y.abs()));
    far >= DECIDE_ANYWAY || (far >= DECIDE && most >= LEADS * least)
}

thread_local! {
    /// The display sliding, if one is (the pointer is on one display at a
    /// time, and a swipe's fingers on one touchpad).
    static SLIDE: RefCell<Option<Slide>> = const { RefCell::new(None) };
    /// Drawing every display at rest ([`AtRest`]).
    static STILL: Cell<bool> = const { Cell::new(false) };
}

/// While it lives, every display is drawn at rest, sliding or not: for a
/// share of one workspace (`capture::picture`), which shows that
/// workspace and never the one beside it coming in. Made by [`at_rest`].
pub struct AtRest(bool);

/// Every display drawn at rest until what this returns is dropped.
pub fn at_rest() -> AtRest {
    AtRest(STILL.replace(true))
}

impl Drop for AtRest {
    fn drop(&mut self) {
        STILL.set(self.0);
    }
}

/// The slide going on, unless displays are drawn at rest.
fn shown<T>(f: impl FnOnce(Option<&Slide>) -> T) -> T {
    SLIDE.with(|s| f(s.borrow().as_ref().filter(|_| !STILL.get())))
}

/// What `render` draws of display `output`'s slide this frame.
pub struct Drawn {
    /// How far right of their places its workspace's windows go (points).
    pub offset: f64,
    /// The workspace beside, uncovered: its windows, front first, each
    /// where it was left, to be drawn `beside_offset` to the right of it.
    pub beside: Vec<(WindowElement, Point<i32, Logical>)>,
    pub beside_offset: f64,
}

/// Display `output`'s slide, as it is drawn now: None when it isn't
/// sliding.
pub fn drawn(output: &str) -> Option<Drawn> {
    shown(|s| {
        let slide = s.filter(|s| s.output == output)?;
        let offset = slide.offset(Instant::now());
        let (beside, beside_offset) = match slide.beside(offset) {
            Some(b) => (b.windows.clone(), offset - offset.signum() * slide.width),
            None => (Vec::new(), 0.0),
        };
        Some(Drawn { offset, beside, beside_offset })
    })
}

/// The colour of the workspace beside, over the part of display `output`
/// it shows on (`scale` its scale), under the wallpaper as a workspace's
/// colour is: the workspace showing's colour is the screen's clear colour.
pub fn beside_fill(output: &str, scale: f64, height: i32) -> Option<SolidColorRenderElement> {
    shown(|s| {
        let slide = s.filter(|s| s.output == output)?;
        let offset = slide.offset(Instant::now());
        let beside = slide.beside(offset)?;
        // (Its part, from the display's left edge in points: left of the
        // workspace showing, or right of it.)
        let (from, to) = if offset > 0.0 { (0.0, offset) } else { (slide.width + offset, slide.width) };
        let (x0, x1) = ((from * scale).round() as i32, (to * scale).round() as i32);
        let rect: Rectangle<i32, Physical> = Rectangle::new((x0, 0).into(), (x1 - x0, height).into());
        (rect.size.w > 0 && rect.size.h > 0).then(|| SolidColorRenderElement::new(beside.fill.clone(), rect, CommitCounter::default(), beside.color, Kind::Unspecified))
    })
}

/// Whether display `output` is sliding, or settling after (its
/// full-screen window is drawn as every window is meanwhile, so it can
/// slide, and its windows take no pointer).
pub fn sliding(output: &str) -> bool {
    shown(|s| s.is_some_and(|s| s.output == output))
}

/// [`sliding`], for input: `output`'s name is asked only while a display
/// slides, not at every pointer move.
pub fn slides(output: &Output) -> bool {
    shown(|s| s.is_some_and(|s| s.output == output.name()))
}

/// Whether a slide is settling, so the displays draw on until it has.
pub fn settling() -> bool {
    SLIDE.with(|s| s.borrow().as_ref().is_some_and(|s| s.settling.is_some()))
}

/// Display `output`'s slide ends where it is: its workspace switched
/// some other way (a shortcut, Deskbar, an agent), or it settled.
pub fn end_slide(output: &str) {
    SLIDE.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_some_and(|s| s.output == output) {
            *s = None;
        }
    });
}

fn slide_mut<T>(output: &str, f: impl FnOnce(&mut Slide) -> T) -> Option<T> {
    SLIDE.with(|s| s.borrow_mut().as_mut().filter(|s| s.output == output).map(f))
}

impl<B: Backend + 'static> AnvilState<B> {
    /// `fingers` put down to swipe, by `hand`. One still going on,
    /// another hand's (a touchpad never sends two, but an agent can), is
    /// called off and its hand's moves and lift do nothing more. Behind
    /// the lock screen it is no one's, even once unlocked before the
    /// fingers lift: the pointer's focus is still the window it was over
    /// when the screen locked. Over what else holds the pointer or the
    /// screen ([`Self::swipe_taken`]) the swipe is the window's from the
    /// start, as it comes.
    pub fn swipe_begin(&mut self, fingers: u32, time: InputTime, hand: Hand) {
        self.stop_glide();
        // (A held letter's accents go: what they're over may move.)
        self.accents_dismiss();
        if self.swipe.is_some() {
            self.call_off_swipe(time);
        }
        self.swipe_hand = Some(hand);
        self.swipe_moves.begin(time);
        let serial = SCOUNTER.next_serial();
        self.swipe = Some(if self.lock.locked() {
            Swipe::Kept
        } else if self.swipe_taken() {
            let pointer = self.pointer.clone();
            pointer.gesture_swipe_begin(self, &GestureSwipeBeginEvent { serial, time, fingers });
            Swipe::Window
        } else {
            Swipe::Deciding { fingers, serial, time, dx: 0.0, dy: 0.0 }
        });
    }

    /// The swipe's fingers moved by `dx`, `dy` points (nothing if the
    /// swipe going on isn't `hand`'s).
    pub fn swipe_update(&mut self, dx: f64, dy: f64, time: InputTime, hand: Hand) {
        if self.swipe_hand.as_ref() != Some(&hand) {
            return;
        }
        if self.swipe_taken() {
            self.swipe_gives_way();
        }
        let pointer = self.pointer.clone();
        if self.swipe.is_some() {
            self.swipe_moves.moved(time, dx, dy);
        }
        self.swipe = match self.swipe.take() {
            None => None,
            Some(Swipe::Deciding { fingers, serial, time: began, dx: x, dy: y }) => {
                let (x, y) = (x + dx, y + dy);
                if !decided(x, y) {
                    Some(Swipe::Deciding { fingers, serial, time: began, dx: x, dy: y })
                } else {
                    let swipe = self.swipe_for(fingers, x, y);
                    if matches!(swipe, Swipe::Window) {
                        pointer.gesture_swipe_begin(self, &GestureSwipeBeginEvent { serial, time: began, fingers });
                        pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta: (x, y).into() });
                    }
                    Some(self.swipe_moved(swipe, x, y))
                }
            }
            Some(Swipe::Window) => {
                pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta: (dx, dy).into() });
                Some(Swipe::Window)
            }
            Some(swipe) => Some(self.swipe_moved(swipe, dx, dy)),
        };
    }

    /// The swipe's fingers lifted, or (`cancelled`) `hand` called the
    /// swipe off (nothing if it isn't `hand`'s). Lifted, what app_server
    /// holds lands where the fingers took it, flicked; called off, it goes
    /// back as it was when the swipe began. A window's is sent as it
    /// ended. The touchpad's call-off of app_server's own swipe is a lift
    /// (the module's doc says why); of a window's, it stays called off.
    pub fn swipe_end(&mut self, cancelled: bool, time: InputTime, hand: Hand) {
        if self.swipe_hand.as_ref() != Some(&hand) {
            return;
        }
        self.swipe_hand = None;
        let ours = matches!(self.swipe, Some(Swipe::Workspaces { .. } | Swipe::Overview { .. }));
        if cancelled && !(hand == Hand::Touchpad && ours) {
            self.call_off_swipe(time);
            return;
        }
        if self.swipe_taken() {
            self.swipe_gives_way();
        }
        let pointer = self.pointer.clone();
        let (carry_x, carry_y) = self.swipe_moves.carry(time);
        match self.swipe.take() {
            None | Some(Swipe::Kept) => {}
            // (Too short to say: the window's, as it would have been.)
            Some(Swipe::Deciding { fingers, serial, time: began, dx, dy }) => {
                pointer.gesture_swipe_begin(self, &GestureSwipeBeginEvent { serial, time: began, fingers });
                if dx != 0.0 || dy != 0.0 {
                    pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta: (dx, dy).into() });
                }
                pointer.gesture_swipe_end(self, &GestureSwipeEndEvent { serial: SCOUNTER.next_serial(), time, cancelled: false });
            }
            Some(Swipe::Window) => pointer.gesture_swipe_end(self, &GestureSwipeEndEvent { serial: SCOUNTER.next_serial(), time, cancelled: false }),
            Some(Swipe::Workspaces { output, travel }) => self.settle_slide(&output, travel, carry_x * self.swipe_way()),
            Some(Swipe::Overview { from, up, app, .. }) => {
                // (Up is negative y.)
                self.let_go_overview(overview_at(from, up - carry_y, app.is_some()) >= 0.5);
            }
        }
    }

    /// The hand of synthetic input from `connection`: its own if it owns
    /// its input, else the one every other connection shares.
    pub fn hand_of(&self, connection: &Rc<crate::ipc::Conn>) -> Hand {
        if self.ipc.owned_input.iter().any(|(who, _)| Rc::ptr_eq(who, connection)) { Hand::Owner(Rc::downgrade(connection)) } else { Hand::Anyone }
    }

    /// An agent's or a test's swipe (`SyntheticEvent::Swipe`, a whole one,
    /// or `SwipeBegin`, `SwipeMove` and `SwipeEnd`) by `hand`, each move
    /// and the lift on the swipe's own clock ([`Moves::after`]).
    pub fn synthetic_swipe(&mut self, event: olo_protocol::SyntheticEvent, hand: Hand) {
        use olo_protocol::SyntheticEvent as S;
        match event {
            S::Swipe { fingers, dx, dy } => {
                self.swipe_begin(fingers, InputTime::now(), hand.clone());
                self.swipe_update(dx, dy, self.swipe_moves.after(None), hand.clone());
                self.swipe_end(false, self.swipe_moves.after(None), hand);
            }
            S::SwipeBegin { fingers } => self.swipe_begin(fingers, InputTime::now(), hand),
            S::SwipeMove { dx, dy, ms } => self.swipe_update(dx, dy, self.swipe_moves.after(ms), hand),
            S::SwipeEnd { cancelled, ms } => self.swipe_end(cancelled, self.swipe_moves.after(ms), hand),
            _ => {}
        }
    }

    /// The swipe going on ends, called off: what it held goes back as it
    /// was when it began (the workspace springs back from where the
    /// fingers left it, the Overview goes back out or away), with no
    /// flick; a window's is sent as called off, and one still being
    /// decided never reaches it.
    fn call_off_swipe(&mut self, time: InputTime) {
        match self.swipe.take() {
            None | Some(Swipe::Kept) | Some(Swipe::Deciding { .. }) => {}
            Some(Swipe::Window) => {
                let pointer = self.pointer.clone();
                pointer.gesture_swipe_end(self, &GestureSwipeEndEvent { serial: SCOUNTER.next_serial(), time, cancelled: true });
            }
            Some(Swipe::Workspaces { output, .. }) => {
                if slide_mut(&output, |s| s.settling = s.settling.or(Some((Instant::now(), s.offset)))).is_some() {
                    self.backend_data.wake(None);
                }
            }
            Some(Swipe::Overview { was_open, .. }) => self.let_go_overview(was_open),
        }
    }

    /// What takes the swipe going on from where it was (the lock screen,
    /// the session paused, a display changed) has it: called off, and its
    /// fingers do nothing more until they lift, to app_server or to a
    /// window.
    pub fn swipe_interrupted(&mut self) {
        if matches!(self.swipe, None | Some(Swipe::Kept)) {
            return;
        }
        self.call_off_swipe(InputTime::now());
        self.swipe = Some(Swipe::Kept);
    }

    /// A swipe app_server holds (a workspace sliding, the Overview held)
    /// or one still being decided gives way to a press or a finger on the
    /// touch screen (`pointer_button`, `touch_down`), and to what has
    /// taken the pointer or the screen since it began, at its next move or
    /// lift ([`Self::swipe_taken`]): [`Self::swipe_interrupted`]. So one
    /// still being decided never becomes app_server's once the grab has
    /// ended. A window's swipe goes on as the window's grabs have it.
    pub fn swipe_gives_way(&mut self) {
        if matches!(self.swipe, Some(Swipe::Deciding { .. } | Swipe::Workspaces { .. } | Swipe::Overview { .. })) {
            self.swipe_interrupted();
        }
    }

    /// Whether something holds the pointer or the screen that a swipe
    /// leaves alone: the lock screen, Twitcher, a window of the Overview
    /// held down on (no grab: `overview_button` takes the button), a grab
    /// of the pointer (a window being moved, a menu, a button held) or of
    /// the touch screen (a finger down on a window that takes touch, a
    /// window moved or a drag by touch).
    fn swipe_taken(&self) -> bool {
        self.lock.locked() || self.twitch.is_some() || self.overview_held() || self.pointer.is_grabbed() || self.seat.get_touch().is_some_and(|t| t.is_grabbed())
    }

    /// What a swipe of `fingers` that has gone `x`, `y` is for.
    fn swipe_for(&mut self, fingers: u32, x: f64, y: f64) -> Swipe {
        if y.abs() > x.abs() {
            if fingers != 3 {
                return Swipe::Window;
            }
            // Resume the same animation from its current frame. A closing
            // overview already counts as closed, however much is visible.
            let open = self.overview.as_ref().filter(|o| !o.leaving());
            let hold = |app: Option<String>| {
                let from = self.overview.as_ref().filter(|o| o.app == app).map_or(0.0, |o| o.progress(Instant::now()));
                Swipe::Overview { from, up: 0.0, app, was_open: open.is_some() }
            };
            // (Not in Olo Rescue, whose workspace is its own and where the
            // overviews' shortcuts aren't taken either: `hold_overview`
            // refuses, and the swipe is kept, so it reaches no window.)
            return match (y < 0.0, open.map(|o| o.app.clone())) {
                // Up brings the Overview out, down the focused app's.
                (true, None) => hold(None),
                (false, None) => self.focused_app().map_or(Swipe::Window, |app| hold(Some(app))),
                // Down puts the Overview away, up the app Overview.
                (false, Some(None)) => hold(None),
                (true, Some(Some(app))) => hold(Some(app)),
                // (Up with the Overview out, or down with the app Overview:
                // nothing to do, and nothing to a window behind it.)
                (true, Some(None)) | (false, Some(Some(_))) => Swipe::Kept,
            };
        }
        if fingers != u32::from(self.settings.touchpad.workspace_fingers()) {
            return Swipe::Window;
        }
        // (Not with the Overview out, which shows every workspace, nor in
        // Olo Rescue, which keeps to its own.)
        if self.overview.is_some() || self.rescue.is_some() {
            return Swipe::Kept;
        }
        let at = self.pointer.current_location();
        let Some(output) = self.space.output_under(at).next().cloned() else { return Swipe::Kept };
        self.start_slide(&output);
        // (The window under the pointer isn't drawn there now: it no
        // longer has it, `surface_under`.)
        self.repoint_soon();
        Swipe::Workspaces { output: output.name(), travel: 0.0 }
    }

    /// Which way a workspace slides for the fingers: 1 with them (natural
    /// swiping), -1 against them, so fingers to the right bring in the
    /// next one (`TouchpadSettings::natural_swipe`).
    pub fn swipe_way(&self) -> f64 {
        if self.settings.touchpad.natural_swiping() { 1.0 } else { -1.0 }
    }

    /// `swipe`, kept, after its fingers moved `dx`, `dy` more.
    fn swipe_moved(&mut self, swipe: Swipe, dx: f64, dy: f64) -> Swipe {
        match swipe {
            Swipe::Workspaces { output, travel } => {
                let travel = travel + dx * self.swipe_way();
                if slide_mut(&output, |s| s.offset = s.follow(travel)).is_some() {
                    self.backend_data.wake(None);
                }
                Swipe::Workspaces { output, travel }
            }
            Swipe::Overview { from, up, app, was_open } => {
                let up = up - dy;
                if self.hold_overview(overview_at(from, up, app.is_some()), app.as_deref()) { Swipe::Overview { from, up, app, was_open } } else { Swipe::Kept }
            }
            other => other,
        }
    }

    /// Display `output` starts sliding from where it is: the workspaces
    /// beside the one it shows, as they were left. (From rest, even if the
    /// last swipe is still settling: what a swipe does depends on its own
    /// fingers alone, the same however soon it comes.)
    fn start_slide(&mut self, output: &Output) {
        let Some(geometry) = self.space.output_geometry(output) else { return };
        let width = f64::from(geometry.size.w);
        let desk = self.capture_desk(output);
        let beside = |index: u32| -> Beside {
            let windows = desk.parked.iter().rev().filter(|(_, ws)| *ws == index).map(|(w, _)| (w.clone(), w.meta().saved_location.get())).collect();
            let c = desk.colors.get(index as usize).copied().unwrap_or(smithay::backend::renderer::Color32F::BLACK);
            Beside { windows, color: [c.r(), c.g(), c.b(), 1.0], fill: Id::new() }
        };
        let (showing, last) = (desk.showing, desk.last);
        let (before, after) = (showing.checked_sub(1).map(beside), (showing < last).then(|| beside(showing + 1)));
        let slide = Slide { output: output.name(), display: output.downgrade(), geometry, showing, width, offset: 0.0, settling: None, before, after };
        SLIDE.with(|s| *s.borrow_mut() = Some(slide));
    }

    /// The display slide `name` began on, as it was: the same display,
    /// still laid out, where it was and as big, showing the workspace it
    /// showed. None once it has gone (unplugged, a mirror now, hidden by
    /// the lid), another is in its place or the same one came back, it
    /// moved or changed size, or another workspace shows there.
    fn slide_display(&self, name: &str) -> Option<Output> {
        let (display, geometry, showing) = slide_mut(name, |s| (s.display.clone(), s.geometry, s.showing))?;
        let output = display.upgrade()?;
        let same = self.space.output_geometry(&output) == Some(geometry) && self.showing(&output) == showing;
        same.then_some(output)
    }

    /// The displays changed (one gone or come, mirrored, hidden by the
    /// lid, moved, of another size or scale): a slide whose display isn't
    /// as it began ends at once, and its swipe's fingers do nothing more
    /// ([`Self::slide_display`]).
    pub fn swipe_displays_changed(&mut self) {
        let Some(name) = SLIDE.with(|s| s.borrow().as_ref().map(|s| s.output.clone())) else { return };
        if self.slide_display(&name).is_some() {
            return;
        }
        end_slide(&name);
        if matches!(&self.swipe, Some(Swipe::Workspaces { output, .. }) if *output == name) {
            self.swipe = Some(Swipe::Kept);
        }
        self.repoint_soon();
        self.backend_data.wake(None);
    }

    /// The fingers sliding display `name` lifted, `travel` points from
    /// where they began and `carry` more to go as a flick: it switches to
    /// the workspace beside if that would be more than half in where they
    /// carried it, and either way settles from where they left it. On a
    /// display that isn't as it began, nothing ([`Self::slide_display`]).
    fn settle_slide(&mut self, name: &str, travel: f64, carry: f64) {
        // (A flick back carries it to where the swipe began, not past.)
        let carried = if (travel + carry) * travel < 0.0 { 0.0 } else { travel + carry };
        let Some(output) = self.slide_display(name) else {
            end_slide(name);
            self.repoint_soon();
            return;
        };
        let Some((offset, width, lands, showing, before, after)) = slide_mut(name, |s| (s.offset, s.width, s.follow(carried), s.showing, s.before.is_some(), s.after.is_some())) else { return };
        let to = if lands.abs() <= width / 2.0 {
            None
        } else if lands > 0.0 && before {
            showing.checked_sub(1).map(|index| (index, offset - width))
        } else if lands < 0.0 && after {
            showing.checked_add(1).map(|index| (index, offset + width))
        } else {
            None
        };
        let from = match to {
            Some((index, from)) => {
                // (Switched now, so what the switch sets off, and what is
                // asked of it, is the workspace's it went to; the slide
                // drawn from there, beside the one it left.)
                self.switch_workspace_on(&output, index);
                self.start_slide(&output);
                from
            }
            None => offset,
        };
        slide_mut(name, |s| s.settling = Some((Instant::now(), from)));
        self.backend_data.wake(None);
    }

    /// Before each frame: a slide that has settled ends, and the windows
    /// on its display take the pointer again.
    pub fn slide_tick(&mut self) {
        let done = SLIDE.with(|s| s.borrow().as_ref().filter(|s| s.settled(Instant::now())).map(|s| s.output.clone()));
        if let Some(output) = done {
            end_slide(&output);
            self.repoint_soon();
            self.backend_data.wake(None);
        }
    }
}
