//! A window's stage: what it last showed, kept on the display thread,
//! and the frames drawn from it.
//!
//! A window's looper lays out and paints what changed, then commits:
//! every view's drawing ([`Recording`], kept from commit to commit unless
//! the view drew again), where each goes ([`Item`]) and what scrolls
//! ([`Layer`]). The stage finds what differs from the commit before (its
//! damage), puts a frame together from the recordings and has the
//! renderer draw it. It needs nothing more from the looper to draw, so a
//! frame that only scrolls or animates is drawn while the looper works.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use olo_app::{Latest, LooperHandle};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{
    Bounds, Elastic, FrameRegion, FrameStats, ImeInput, Pixels, PlatformAtlas, PlatformInput, PlatformWindow, Point, RequestFrameOptions, ScaledPixels, Scene, ScrollWheelEvent, Size, TextRendering,
    TouchPhase, WindowId, point, px, size,
};

/// What a view drew, kept: its display list. Made on the window's
/// looper, read by the display thread; never changed once made (a view
/// that draws again makes another).
pub(crate) struct Recording {
    pub(crate) scene: Scene,
    /// What it painted reaches, where it was painted.
    pub(crate) bounds: Bounds<ScaledPixels>,
}

/// A recording's place in a frame.
#[derive(Clone)]
pub(crate) struct Item {
    pub(crate) list: Arc<Recording>,
    /// How far it is from where it was painted (whole device pixels),
    /// before its layer's scrolling.
    pub(crate) by: Point<ScaledPixels>,
    /// What holds it clips it to this, in its layer's own coordinates.
    pub(crate) clip: Bounds<ScaledPixels>,
    /// Which layer it scrolls with (an index into the commit's layers).
    pub(crate) layer: u32,
}

impl Item {
    fn same_place(&self, other: &Item) -> bool {
        Arc::ptr_eq(&self.list, &other.list) && self.by == other.by && self.clip == other.clip && self.layer == other.layer
    }

    /// What shows of it, in its layer's coordinates.
    fn shown(&self) -> Bounds<ScaledPixels> {
        Bounds { origin: self.list.bounds.origin + self.by, size: self.list.bounds.size }.intersect(&self.clip)
    }
}

/// Something that scrolls: what's in it moves together, by an offset the
/// display thread keeps (so it can move it without the looper: the
/// wheel and the touchpad scroll it here, and the looper hears where it
/// got to).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layer {
    /// The same from commit to commit for the same scroller (0: the
    /// window itself, which doesn't scroll).
    pub(crate) id: u64,
    /// The layer it's in.
    pub(crate) parent: u32,
    /// Where it shows, in its parent's coordinates (within everything
    /// that clips it there).
    pub(crate) viewport: Bounds<ScaledPixels>,
    /// How far it scrolls each way (nothing, a way it doesn't), and how
    /// big its view is, in points.
    pub(crate) max: Size<Pixels>,
    pub(crate) view: Size<Pixels>,
    /// Which ways it scrolls: across, down.
    pub(crate) axes: (bool, bool),
    /// Where the looper has it, and which of the looper's own moves
    /// that is: where the display thread starts it when it hasn't one
    /// (new, or not in the last commit: a list on a tab that wasn't
    /// chosen, which it let go), and where it goes when `set`.
    pub(crate) at: (Point<Pixels>, u32),
    /// The looper moved it (a view scrolled to, a scroll bar dragged)
    /// since it last said: otherwise the display thread's own stands.
    pub(crate) set: bool,
}

/// Where the wheel means something, in painting order (the last one
/// under the pointer has it).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WheelRegion {
    /// The layer it's in, and where in it.
    pub(crate) layer: u32,
    pub(crate) rect: Bounds<ScaledPixels>,
    pub(crate) kind: WheelKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum WheelKind {
    /// A scroller's view: the wheel scrolls that layer.
    Scroller(u32),
    /// Something that takes the wheel itself (its looper hears it), or
    /// that nothing under it is to get the wheel through.
    Taker,
}

/// Where the pointer's moves mean something with no button held, in
/// painting order: the display thread sends the window's looper a move
/// only where one does (or while a button is held, or wherever the
/// window asks for every move), so a pointer passing over a window
/// changes nothing there wakes nothing.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MotionRegion {
    /// The layer it's in, and where in it.
    pub(crate) layer: u32,
    pub(crate) rect: Bounds<ScaledPixels>,
    /// Every move over it matters (something follows the pointer there),
    /// or only with ⌘ or Ctrl held, or only the pointer coming over it
    /// or leaving (hover, a cursor, a cut text's tip).
    pub(crate) every: crate::element::Motion,
}

/// How far either side of a region's edge every move is sent: the stage
/// places a scrolled layer by whole device pixels and the looper finds
/// what's under the pointer by the exact offset, and a drawing's notes
/// are moved by whole ones, so their edges can be a pixel apart. A move
/// near an edge goes, and the looper decides.
const EDGE: f32 = 1.5;

/// Where the pointer last moved over a window, which its stage keeps for
/// the looper (moves that went nowhere still moved it): where, and after
/// which input sent to the looper (`WindowEvent::Input`'s number). The
/// looper looks again at what's under a still pointer here (something
/// moved or scrolled under it), and its `mouse_position` is this, unless
/// it has taken input that came after it.
#[derive(Default)]
pub(crate) struct PointerPlace(std::sync::Mutex<Option<(Point<Pixels>, u64)>>);

impl PointerPlace {
    fn set(&self, at: Point<Pixels>, after: u64) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((at, after));
    }

    /// Where the pointer is, if it moved after input number `taken`
    /// (the last the looper took).
    pub(crate) fn since(&self, taken: u64) -> Option<Point<Pixels>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).filter(|(_, after)| *after >= taken).map(|(at, _)| at)
    }
}

/// Where a scroller is: (its layer's id, where it's scrolled to, where
/// its content shows, which of the looper's own moves it has taken).
pub(crate) type ScrollReport = (u64, Point<Pixels>, Point<Pixels>, u32);

/// What a window shows now, from its looper.
pub(crate) struct Commit {
    /// The size and scale it was laid out for.
    pub(crate) size: Size<Pixels>,
    pub(crate) scale: f32,
    /// Every recording that shows, in painting order.
    pub(crate) items: Vec<Item>,
    pub(crate) layers: Vec<Layer>,
    pub(crate) wheel: Vec<WheelRegion>,
    /// Where the pointer's moves matter (the same list from commit to
    /// commit until what's listed changes), and whether every move in
    /// the window does (`on_window_mouse_move`).
    pub(crate) motion: Arc<Vec<MotionRegion>>,
    pub(crate) all_motion: bool,
    /// How long the looper worked on it, from taking what led to it
    /// (input): the frame's `ui` time.
    pub(crate) work: Duration,
    /// Everything is to be drawn again whatever matches (the look or the
    /// text's rendering changed what the same drawings mean).
    pub(crate) everything: bool,
    /// The looper animates: it wants [`WindowEvent::Frame`] as the next
    /// frame starts.
    pub(crate) animating: bool,
    /// Where other programs' pictures show (`Painter::place_external`).
    pub(crate) externals: Vec<(u64, Bounds<Pixels>)>,
    /// Where what scrolls itself was as it drew
    /// (`Painter::note_scroll`), for the frames' marks.
    pub(crate) noted: Vec<[f32; 4]>,
    /// The last input the looper had taken when it made this
    /// (`WindowEvent::Input`'s number): a frame kept back for the answer
    /// to input (`INPUT_HOLD`) is kept until the commit that has it, not
    /// drawn with one made before the looper got to it (a worker's
    /// layout or colours arriving in between).
    pub(crate) answered: u64,
    /// Sight watches marked since the commit before
    /// (`WindowCx::mark_sight`): their `mark` goes out right before the
    /// first frame drawn from this commit or a later one is committed.
    pub(crate) marks: Vec<u64>,
}

/// What the display thread tells a window's looper.
#[derive(Debug)]
pub(crate) enum WindowEvent {
    /// Input, its number among what this window's stage has sent its
    /// looper (0: not from the stage): what the looper commits says how
    /// far through them it has got (`Commit::answered`); and whether the
    /// right Ctrl (app_server's ⌘) was held as it was made, which by the
    /// time the looper takes it may no longer be so
    /// (`right_control_held`).
    /// The last field identifies the physical key on a Wayland keyboard.
    Input(PlatformInput, u64, bool, Option<u32>),
    Ime(ImeInput),
    /// An offscreen window drew a frame, read back, or couldn't
    /// (`crate::WindowKind::Offscreen`).
    Drawn(Result<crate::OffscreenPicture, String>),
    /// The window is this size now, at this scale: laid out again and
    /// committed for it.
    Resized {
        size: Size<Pixels>,
        scale: f32,
    },
    /// It has the keyboard, or lost it.
    Active(bool),
    /// The pointer came over it, or left.
    Hovered(bool),
    Moved,
    /// The person asked to close it (its tab's close box).
    CloseRequested,
    /// Its surface is gone.
    Closed,
    /// How text is drawn changed (it moved to another display).
    TextRendering(TextRendering),
    /// A frame is starting: what animates takes its next step.
    Frame,
    /// A frame can be drawn now: what the looper kept for it
    /// ([`FramePace`]) is laid out, painted and committed.
    FrameDue,
    /// The display bounds in points and its refresh rate in millihertz.
    Display(Option<Bounds<Pixels>>, u32),
    /// Where what scrolls is now (the wheel or the touchpad moved it,
    /// or an end let go of it).
    Scrolled(Vec<ScrollReport>),
    /// How app_server holds the window changed.
    State(WindowState),
    /// The compositor gave it its first size (told by `Resized` just
    /// before if it isn't the one it opened at): a window that waited
    /// for it ([`Opened::awaits_size`]) is laid out and drawn now.
    Sized,
}

/// How app_server holds a window: its size isn't the program's to set
/// while any of these is so.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowState {
    pub maximized: bool,
    pub fullscreen: bool,
    /// The sides of it that are against a tile's.
    pub tiling: crate::Tiling,
    /// Out of sight: minimized, on a workspace its display doesn't show,
    /// or a scratchpad window put away (xdg_toplevel's `suspended`). Not
    /// a way of holding its size.
    pub hidden: bool,
}

impl WindowState {
    /// Whether app_server holds its size (a side of it in a tile,
    /// maximized, full screen).
    pub fn held(&self) -> bool {
        let t = self.tiling;
        self.maximized || self.fullscreen || t.top || t.bottom || t.left || t.right
    }

    /// How it is held, without whether it shows.
    pub(crate) fn held_as(&self) -> (bool, bool, crate::Tiling) {
        (self.maximized, self.fullscreen, self.tiling)
    }
}

/// How the display thread reaches a window's looper.
#[derive(Clone)]
pub(crate) struct WindowLink {
    pub(crate) looper: LooperHandle,
    pub(crate) id: WindowId,
}

impl WindowLink {
    pub(crate) fn send(&self, event: WindowEvent) {
        let id = self.id;
        self.looper.post(move |looper| crate::window::deliver(looper, id, event));
    }
}

/// What a looper gets back for opening a window.
pub(crate) struct Opened {
    pub(crate) pace: Arc<FramePace>,
    pub(crate) size: Size<Pixels>,
    pub(crate) scale: f32,
    pub(crate) atlas: Arc<dyn PlatformAtlas>,
    pub(crate) text_rendering: TextRendering,
    pub(crate) surface_id: Option<u32>,
    pub(crate) display: Option<Bounds<Pixels>>,
    pub(crate) refresh_mhz: u32,
    pub(crate) pointer: Arc<PointerPlace>,
    /// Its `size` stands in for the compositor's, not yet given
    /// (`PlatformWindow::awaits_size`): nothing is laid out or drawn
    /// until the stage says it came (`WindowEvent::Sized`).
    pub(crate) awaits_size: bool,
}

/// How a window's looper and its stage agree on drawing something once
/// a frame, at the last moment ([`crate::Cx::invalidate_at_frame`]): a
/// view fed faster than frames are shown (a terminal's shell printing)
/// isn't laid out and painted for frames nobody sees.
///
/// The stage draws a commit at once when it's free, and then waits for
/// the compositor's word that the frame was shown before it draws
/// another. While it waits, the looper keeps what was invalidated for
/// the frame, and says so here; as the compositor's word comes and the
/// stage has nothing of its own to draw, it asks for it
/// ([`WindowEvent::FrameDue`]), and draws the commit that answers at
/// once: what shows is as it was when the frame was asked for, as GPUI
/// drew everything. (Here only what asks to be is kept for it: the rest
/// is committed as it changes, and the stage draws the latest.) What's
/// kept also goes with anything else the looper lays out meanwhile, and
/// with each step of something animating, so it is never behind them.
#[derive(Default)]
pub(crate) struct FramePace {
    /// A commit is on its way to the stage, or drawn and not yet shown:
    /// the next frame is drawn when the compositor asks for it.
    pub(crate) waiting: AtomicBool,
    /// The looper keeps something for that frame.
    pub(crate) held: AtomicBool,
    /// Nothing asks this window for frames (it's drawn nowhere: a test's
    /// window with no display): nothing is kept for one.
    pub(crate) unpaced: bool,
    /// The stage keeps a frame back for the looper's answer to input
    /// (`INPUT_HOLD`): a looper that makes nothing to show of what it
    /// was sent says so, and the frame is drawn.
    pub(crate) holding: AtomicBool,
    /// Number of the last input that needs the targets in the current
    /// layout. The stage sets it before posting to the window's looper.
    pub(crate) targeted: AtomicU64,
}

/// How long a new size waits for the looper to lay out for it before
/// the old layout is drawn at it (a looper that's stuck doesn't keep the
/// window from following the person's hand).
const SIZE_WAIT: Duration = Duration::from_millis(250);

/// A scroller as the display thread keeps it.
#[derive(Default)]
struct Scroller {
    /// Where it's scrolled to, within its ends: zero at its start, down
    /// to minus how far it goes (as GPUI's), in points.
    offset: Point<Pixels>,
    /// Its ends' stretch (fingers pull past them, a glide bounces).
    elastic: Elastic,
    /// Where its content shows, as last drawn: `offset`, and past an
    /// end as far as it's stretched.
    shown: Point<Pixels>,
    /// The last of the looper's own moves it took.
    epoch: u32,
}

/// Whose a turn of the wheel is.
#[derive(Clone, Copy, PartialEq)]
enum Wheel {
    /// Something here scrolls with it (if it isn't at its end).
    Here,
    /// Something takes it itself: its looper's.
    Taker,
    /// Nothing there does anything with it.
    Nobody,
}

#[derive(Default)]
struct Showing {
    commit: Option<Commit>,
    scrollers: FxHashMap<u64, Scroller>,
    /// Damage since the last attempt to draw.
    dirty: bool,
    /// A failed attempt still owes a whole repaint. An input answer
    /// with no new damage must not restart a parked window's retries.
    missed: bool,
    /// How long the looper worked on what the next frame shows (its
    /// commits since the last frame drawn): the frame's `ui` time.
    work: Duration,
    /// What changed, in device pixels (empty with `dirty`: all of it).
    damage: Vec<Bounds<ScaledPixels>>,
    /// The size the window is now, and since when the commit hasn't
    /// matched it.
    size: Size<Pixels>,
    scale: f32,
    resized_at: Option<Instant>,
    stats: FrameStats,
    scene: Scene,
    /// Sight watches marked in commits not drawn yet: told right before
    /// the next frame drawn is committed.
    marks: Vec<u64>,
}

impl Showing {
    /// Accumulate damage and tell Stage whether to place or hide external pictures.
    fn update_damage(&mut self, commit: &Commit) -> bool {
        let before = self.commit.as_ref();
        let placement_changed = before.map_or(!commit.externals.is_empty(), |old| old.externals != commit.externals);
        if let Some(old) = before
            && !commit.everything
            && old.scale == commit.scale
            && old.size == commit.size
        {
            // Dirty with no rectangles already means a full repaint.
            if !self.dirty || !self.damage.is_empty() {
                damage(old, commit, &self.scrollers, &mut self.damage);
                self.dirty |= !self.damage.is_empty();
            }
        } else {
            self.dirty = true;
            self.damage.clear();
        }
        // Wayland applies a subsurface change on the parent's next commit.
        // Replacing a page in the same place or hiding the last picture can
        // leave the parent unchanged. A sight mark also needs a commit.
        if !self.dirty && (placement_changed || !commit.marks.is_empty()) {
            self.dirty = true;
            self.damage.push(Bounds { origin: point(ScaledPixels(0.0), ScaledPixels(0.0)), size: size(ScaledPixels(1.0), ScaledPixels(1.0)) });
        }
        placement_changed
    }
}

impl FrameRegion {
    /// Only the platform knows whether a submitted buffer reached the
    /// display. Report a miss even when there was no image to draw into.
    pub(crate) fn present<T>(self, draw: impl FnOnce(Option<Vec<Bounds<ScaledPixels>>>) -> Option<T>, missed: impl FnOnce()) -> Option<T> {
        let shown = match self {
            Self::None => None,
            Self::All => draw(None),
            Self::Part(part) => draw(Some(part)),
        };
        if shown.is_none() {
            missed();
        }
        shown
    }
}

/// A part of the window is to be drawn again.
fn add_damage(dirty: &mut bool, damage: &mut Vec<Bounds<ScaledPixels>>, rect: Bounds<ScaledPixels>) {
    // (Dirty with no damage: all of it already is.)
    if !(*dirty && damage.is_empty()) && !rect.is_empty() {
        damage.push(rect);
        *dirty = true;
    }
}

pub(crate) struct Stage {
    id: WindowId,
    window: RefCell<Option<Box<dyn PlatformWindow>>>,
    link: WindowLink,
    showing: RefCell<Showing>,
    waker: RefCell<Option<Rc<dyn Fn(bool)>>>,
    /// Pointer motion not yet taken by the looper: the latest stands for
    /// all of it.
    motion: RefCell<Latest<(PlatformInput, u64, bool)>>,
    /// Which of the commit's motion regions the pointer was in at its
    /// last move (none known: the next move goes to the looper), and
    /// where it is, for the looper.
    inside: RefCell<Option<SmallVec<[u32; 8]>>>,
    pointer: Arc<PointerPlace>,
    /// Where each layer is, worked out again at each move (kept: no
    /// allocation a move).
    places: RefCell<Vec<(Point<ScaledPixels>, Bounds<ScaledPixels>)>>,
    /// Where the scrollers are, not yet taken by the looper.
    scrolled: Latest<Vec<ScrollReport>>,
    /// How app_server held the window, as the looper was last told.
    state: Cell<WindowState>,
    closed: Cell<bool>,
    pace: Arc<FramePace>,
    /// When the looper was last asked for what it kept for a frame
    /// (`OLO_FRAME_PHASES` says how long its answer took to draw).
    asked: Cell<Option<Instant>>,
    /// Frames drawn in a row while the looper kept something for one.
    passed_over: Cell<u8>,
    /// Input went to the looper and what it makes of it hasn't come
    /// back (a commit, or word that nothing came of it): how many have
    /// gone, how far the looper has said it's got, and when the first
    /// not yet answered went.
    sent: Cell<u64>,
    answered: Cell<u64>,
    input_at: Cell<Instant>,
    /// The looper waits for the window's first size (`Opened::awaits_size`):
    /// told with the first frame, which comes once it's given.
    awaits_size: Cell<bool>,
    /// When it was made, until its first frame is drawn
    /// (`OLO_FRAME_PHASES` says how long that took).
    made: Cell<Option<Instant>>,
}

/// How long a frame waits for the looper's answer to input that has
/// just gone to it. The compositor sends input and then calls for a
/// frame, at once: a wheel's step for a view that scrolls itself (the
/// editor, a terminal) goes to the looper, whose commit comes back half
/// a millisecond later. With nothing else to draw, the call draws
/// nothing and the commit is drawn as it comes, in time for the
/// display's next frame. But with something else to draw (colours or
/// layout a worker brought, a caret), the call drew that, and the
/// commit, a moment too late, waited for the next call: shown a frame
/// later, and so was every step after it, with one frame in which
/// nothing moved. So what the call would draw waits for the answer and
/// is drawn with it, once. No longer than this: a looper that takes its
/// time holds nothing up.
const INPUT_HOLD: Duration = Duration::from_millis(4);

impl Stage {
    pub(crate) fn new(id: WindowId, window: Box<dyn PlatformWindow>, link: WindowLink) -> (Rc<Stage>, Opened) {
        let size = window.content_size();
        let scale = window.scale_factor();
        let pace = Arc::new(FramePace { unpaced: window.frame_waker().is_none(), ..Default::default() });
        let awaits_size = window.awaits_size();
        let pointer = Arc::new(PointerPlace::default());
        let opened = Opened {
            pointer: pointer.clone(),
            pace: pace.clone(),
            size,
            scale,
            atlas: window.sprite_atlas(),
            text_rendering: window.text_rendering(),
            surface_id: window.surface_id(),
            display: window.display().map(|d| d.bounds()),
            refresh_mhz: window.refresh_mhz(),
            awaits_size,
        };
        let waker = window.frame_waker();
        let stage = Rc::new(Stage {
            id,
            window: RefCell::new(None),
            link,
            showing: RefCell::new(Showing { size, scale, resized_at: Some(Instant::now()), ..Default::default() }),
            waker: RefCell::new(waker),
            motion: RefCell::new(Latest::new()),
            inside: RefCell::new(None),
            pointer,
            places: RefCell::default(),
            scrolled: Latest::new(),
            state: Cell::new(WindowState::default()),
            closed: Cell::new(false),
            pace,
            asked: Cell::new(None),
            passed_over: Cell::new(0),
            sent: Cell::new(0),
            answered: Cell::new(0),
            input_at: Cell::new(Instant::now()),
            awaits_size: Cell::new(awaits_size),
            made: Cell::new(Some(Instant::now())),
        });
        let weak = Rc::downgrade(&stage);
        let on = |f: fn(&Stage)| {
            let weak = weak.clone();
            Box::new(move || {
                if let Some(stage) = weak.upgrade() {
                    f(&stage)
                }
            })
        };
        window.on_request_frame(Box::new({
            let weak = weak.clone();
            move |options| weak.upgrade().is_some_and(|stage| stage.frame(options))
        }));
        window.on_input_with_keycode(Box::new({
            let weak = weak.clone();
            move |input, keycode| {
                if let Some(stage) = weak.upgrade() {
                    stage.input(input, keycode)
                }
            }
        }));
        window.on_ime(Box::new({
            let weak = weak.clone();
            move |ime| {
                if let Some(stage) = weak.upgrade() {
                    stage.break_motion();
                    stage.link.send(WindowEvent::Ime(ime))
                }
            }
        }));
        window.on_active_status_change(Box::new({
            let weak = weak.clone();
            move |active| {
                if let Some(stage) = weak.upgrade() {
                    stage.break_motion();
                    stage.link.send(WindowEvent::Active(active))
                }
            }
        }));
        window.on_hover_status_change(Box::new({
            let weak = weak.clone();
            move |hovered| {
                if let Some(stage) = weak.upgrade() {
                    stage.break_motion();
                    stage.link.send(WindowEvent::Hovered(hovered))
                }
            }
        }));
        window.on_resize(Box::new({
            let weak = weak.clone();
            move |size, scale| {
                if let Some(stage) = weak.upgrade() {
                    stage.resized(size, scale)
                }
            }
        }));
        window.on_moved(on(|stage| {
            stage.tell_state();
            stage.link.send(WindowEvent::Moved);
            let display = stage.window.borrow().as_ref().map(|w| (w.display().map(|d| d.bounds()), w.refresh_mhz()));
            if let Some((display, refresh_mhz)) = display {
                stage.link.send(WindowEvent::Display(display, refresh_mhz));
            }
        }));
        window.on_should_close(Box::new({
            let weak = weak.clone();
            move || {
                // The window's looper decides (unsaved changes): it closes
                // the window itself if it's to go.
                if let Some(stage) = weak.upgrade() {
                    stage.link.send(WindowEvent::CloseRequested);
                }
                false
            }
        }));
        window.on_close(Box::new({
            let weak = weak.clone();
            move || {
                if let Some(stage) = weak.upgrade() {
                    stage.closed.set(true);
                    stage.link.send(WindowEvent::Closed);
                }
            }
        }));
        window.on_appearance_changed(on(|stage| {
            stage.tell_state();
            let rendering = stage.window.borrow().as_ref().map(|w| w.text_rendering());
            if let Some(rendering) = rendering {
                stage.link.send(WindowEvent::TextRendering(rendering));
            }
        }));
        *stage.window.borrow_mut() = Some(window);
        (stage, opened)
    }

    pub(crate) fn id(&self) -> WindowId {
        self.id
    }

    /// Does something with the window (what its looper asked for: a
    /// title, a size, the pointer's shape).
    pub(crate) fn with_window<R>(&self, f: impl FnOnce(&mut dyn PlatformWindow) -> R) -> Option<R> {
        let mut window = self.window.borrow_mut();
        window.as_mut().map(|w| f(w.as_mut()))
    }

    /// Lets the window go: its surface is destroyed.
    pub(crate) fn close(&self) {
        self.closed.set(true);
        self.waker.borrow_mut().take();
        let window = self.window.borrow_mut().take();
        drop(window);
    }

    fn wake(&self, fresh_damage: bool) {
        let waker = self.waker.borrow().clone();
        if let Some(waker) = waker {
            waker(fresh_damage);
        }
    }

    /// Input goes to the looper: a frame that would be drawn before its
    /// answer waits for it ([`INPUT_HOLD`]).
    /// Its number goes with it.
    fn input_sent(&self) -> u64 {
        // (From the first of it not yet answered: more input to a looper
        // that's taking its time doesn't hold a frame any longer.)
        if !self.answering() {
            self.input_at.set(Instant::now());
        }
        let number = self.sent.get() + 1;
        self.sent.set(number);
        number
    }

    /// The looper hasn't said what it makes of the last input sent it.
    fn answering(&self) -> bool {
        self.answered.get() < self.sent.get()
    }

    /// Nothing to show came of the input the looper took (as far as
    /// number `upto`): what waited for its answer is drawn, if that was
    /// the last of it.
    pub(crate) fn input_answered(&self, upto: u64) {
        self.answered.set(self.answered.get().max(upto));
        if self.answering() {
            // (Not the last of it yet: the looper says again when it
            // has taken that.)
            self.pace.holding.store(true, Ordering::SeqCst);
        } else {
            let showing = self.showing.borrow();
            if showing.dirty || showing.missed {
                self.wake(false);
            }
        }
    }

    /// The next motion starts afresh: something else was sent, and
    /// motion from before it mustn't be taken for motion after. (And the
    /// next move goes to the looper whatever it's over: the first after
    /// the pointer comes in, after a press or a key.)
    fn break_motion(&self) {
        *self.motion.borrow_mut() = Latest::new();
        *self.inside.borrow_mut() = None;
    }

    /// Whether a move to `at` (no button held) means anything to the
    /// looper: the window asks for every move, or the pointer is where
    /// every move matters, near a region's edge, or in other regions than
    /// at its last move (it came over something or left it).
    fn motion_matters(&self, at: Point<Pixels>, command: bool) -> bool {
        // (`OLO_EVERY_MOVE=1`: every move sent, as before there were
        // regions: to compare, or to rule them out.)
        static EVERY_MOVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *EVERY_MOVE.get_or_init(|| std::env::var_os("OLO_EVERY_MOVE").is_some_and(|v| v == "1")) {
            return true;
        }
        let showing = self.showing.borrow();
        let Some(commit) = &showing.commit else { return true };
        if commit.all_motion {
            return true;
        }
        let scale = commit.scale;
        let at = point(ScaledPixels(at.x.0 * scale), ScaledPixels(at.y.0 * scale));
        let mut places = self.places.borrow_mut();
        layer_places_into(&commit.layers, &showing.scrollers, scale, &mut places);
        let edge = ScaledPixels(EDGE);
        let mut now: SmallVec<[u32; 8]> = SmallVec::new();
        let mut matters = false;
        for (i, region) in commit.motion.iter().enumerate() {
            let Some((shift, clip)) = places.get(region.layer as usize) else {
                matters = true;
                continue;
            };
            let rect = Bounds { origin: region.rect.origin + *shift, size: region.rect.size }.intersect(clip);
            if rect.is_empty() || !rect.dilate(edge).contains(&at) {
                continue;
            }
            let well_in = rect.dilate(ScaledPixels(-EDGE));
            if !well_in.contains(&at) {
                // (Near its edge: the looper's own edge may be just here.)
                matters = true;
            }
            if rect.contains(&at) {
                now.push(i as u32);
                use crate::element::Motion;
                matters |= match region.every {
                    Motion::Every => true,
                    Motion::WithCommand => command,
                    Motion::Edge | Motion::None => false,
                };
            }
        }
        let mut inside = self.inside.borrow_mut();
        matters |= inside.as_ref() != Some(&now);
        *inside = Some(now);
        matters
    }

    fn input(&self, input: PlatformInput, keycode: Option<u32>) {
        let id = self.id;
        // (This thread heard the keys: as they are now is as they were
        // when this was made.)
        let command = crate::platform::right_control_now();
        match input {
            PlatformInput::MouseMove(ref event) => {
                // A move with no button held where none matters: kept
                // from the looper (only where it is, for when it looks).
                if event.pressed_button.is_some() {
                    *self.inside.borrow_mut() = None;
                } else if !self.motion_matters(event.position, event.modifiers.control || event.modifiers.platform) {
                    self.pointer.set(event.position, self.sent.get());
                    return;
                }
                // (Motion gathers on its way: the last of it has the
                // number that answers for all it stood in for.)
                let number = self.input_sent();
                self.pointer.set(event.position, number);
                let motion = self.motion.borrow().clone();
                motion.put(&self.link.looper, (input, number, command), move |looper, (input, number, command)| crate::window::deliver(looper, id, WindowEvent::Input(input, number, command, None)));
            }
            // The wheel and the touchpad scroll here, at once: the
            // looper hears where things got to. What nothing here
            // scrolls is the looper's (something takes the wheel
            // itself).
            PlatformInput::ScrollWheel(event) => {
                let whose = self.scroll(&event);
                // (Nothing under the pointer scrolls or takes the wheel:
                // nobody is told. Its end is, though: what took the steps
                // before the pointer left it waits for that.)
                if whose == Wheel::Nobody && !matches!(event.touch_phase, TouchPhase::Ended) {
                    return;
                }
                if whose != Wheel::Here {
                    if whose == Wheel::Taker {
                        // (Its notches' ease isn't dropped for want of
                        // a frame drawn now: the looper's answer draws.
                        // Not while something has the window: a wheel
                        // turned with no display comes from inside
                        // `with_window` (`headless_wheel`), and its
                        // window holds nothing.)
                        if let Ok(window) = self.window.try_borrow()
                            && let Some(window) = window.as_ref()
                        {
                            window.hold_wheel();
                        }
                    }
                    self.send_input(PlatformInput::ScrollWheel(event), command, None);
                }
            }
            other => self.send_input(other, command, keycode),
        }
    }

    fn send_input(&self, input: PlatformInput, command: bool, keycode: Option<u32>) {
        use crate::FileDropEvent;
        self.break_motion();
        let number = self.input_sent();
        // Hover and drag previews follow whatever moves under the pointer.
        // An action belongs to what was there when it arrived.
        if matches!(
            input,
            PlatformInput::MouseDown(_)
                | PlatformInput::MouseUp(_)
                | PlatformInput::ScrollWheel(_)
                | PlatformInput::Pinch(_)
                | PlatformInput::FileDrop(FileDropEvent::Submit { .. } | FileDropEvent::Contents { .. } | FileDropEvent::Dropped(_))
        ) {
            self.pace.targeted.store(number, Ordering::Release);
        }
        self.link.send(WindowEvent::Input(input, number, command, keycode));
    }

    /// Scrolls what's under the pointer, if something there scrolls;
    /// else says whose the wheel is.
    fn scroll(&self, event: &ScrollWheelEvent) -> Wheel {
        let mut showing = self.showing.borrow_mut();
        let showing = &mut *showing;
        let Some(commit) = &showing.commit else { return Wheel::Nobody };
        let scale = commit.scale;
        let places = layer_places(&commit.layers, &showing.scrollers, scale);
        let mut moved: Option<Bounds<ScaledPixels>> = None;
        let mut whose = Wheel::Nobody;
        if matches!(event.touch_phase, TouchPhase::Ended) {
            // The fingers lifted, or the glide stopped: every end they
            // held lets go. (The looper hears too: what takes the wheel
            // itself may be waiting for it.)
            for (i, layer) in commit.layers.iter().enumerate().skip(1) {
                let Some(scroller) = showing.scrollers.get_mut(&layer.id) else { continue };
                if scroller.elastic.scroll(&mut scroller.offset, Point::default(), event.kind, event.touch_phase) {
                    moved = Some(moved.map_or(places[i].1, |m| m.union(&places[i].1)));
                }
            }
        } else {
            let at = point(ScaledPixels(event.position.x.0 * scale), ScaledPixels(event.position.y.0 * scale));
            let delta = event.delta.pixel_delta(px(20.));
            for region in commit.wheel.iter().rev() {
                let Some((shift, clip)) = places.get(region.layer as usize).copied() else { continue };
                let rect = Bounds { origin: region.rect.origin + shift, size: region.rect.size }.intersect(&clip);
                if !rect.contains(&at) {
                    continue;
                }
                let WheelKind::Scroller(index) = region.kind else {
                    whose = Wheel::Taker;
                    break;
                };
                let Some(layer) = commit.layers.get(index as usize) else { continue };
                let Some(scroller) = showing.scrollers.get_mut(&layer.id) else { continue };
                // Which way: a wheel that only turns one way scrolls
                // what only scrolls the other (a row of tabs), and never
                // both at once.
                let (across, down) = layer.axes;
                let mut d = Point::default();
                if across {
                    d.x = if delta.x != px(0.) || down { delta.x } else { delta.y };
                }
                if down {
                    d.y = if delta.y != px(0.) || across { delta.y } else { delta.x };
                }
                if d.x != px(0.) && d.y != px(0.) {
                    if d.x.abs() > d.y.abs() {
                        d.y = px(0.);
                    } else {
                        d.x = px(0.);
                    }
                }
                // Nothing to scroll that way here: what holds it may
                // have.
                let room = (d.x != px(0.) && layer.max.width > px(0.)) || (d.y != px(0.) && layer.max.height > px(0.));
                if !room && !scroller.elastic.stretched() {
                    continue;
                }
                whose = Wheel::Here;
                if scroller.elastic.scroll(&mut scroller.offset, d, event.kind, event.touch_phase) {
                    moved = Some(places[index as usize].1);
                }
                break;
            }
        }
        if let Some(rect) = moved {
            add_damage(&mut showing.dirty, &mut showing.damage, rect);
            self.report(&showing.scrollers);
            self.wake(true);
        }
        whose
    }

    /// Tells the looper where the scrollers are.
    fn report(&self, scrollers: &FxHashMap<u64, Scroller>) {
        let report: Vec<ScrollReport> = scrollers.iter().map(|(id, s)| (*id, s.offset, s.shown_now(), s.epoch)).collect();
        let id = self.id;
        self.scrolled.put(&self.link.looper, report, move |looper, report| crate::window::deliver(looper, id, WindowEvent::Scrolled(report)));
    }

    /// Tells the looper how app_server holds the window, if that
    /// changed. (Before a new size: what's laid out for it knows.)
    pub(crate) fn tell_state(&self) {
        // (Not while something has the window: told with what comes
        // next.)
        let Ok(window) = self.window.try_borrow() else { return };
        let Some(window) = window.as_ref() else { return };
        let state = WindowState { maximized: window.is_maximized(), fullscreen: window.is_fullscreen(), tiling: window.tiling(), hidden: window.is_suspended() };
        if self.state.replace(state) != state {
            self.link.send(WindowEvent::State(state));
        }
    }

    fn resized(&self, size: Size<Pixels>, scale: f32) {
        self.tell_state();
        {
            let mut showing = self.showing.borrow_mut();
            if showing.size == size && showing.scale == scale {
                return;
            }
            showing.size = size;
            showing.scale = scale;
            showing.resized_at.get_or_insert_with(Instant::now);
        }
        self.break_motion();
        self.link.send(WindowEvent::Resized { size, scale });
    }

    /// The looper's new commit: what it shows from now on.
    pub(crate) fn commit(&self, commit: Commit) {
        if self.closed.get() {
            return;
        }
        self.answered.set(self.answered.get().max(commit.answered));
        let fresh_damage;
        {
            let mut showing = self.showing.borrow_mut();
            let showing = &mut *showing;
            // What scrolls: each layer's scroller is kept from commit to
            // commit (where it is is the display thread's), told its
            // ends, and put where the looper moved it if it did.
            let mut told = false;
            for layer in commit.layers.iter().skip(1) {
                // (One it hasn't, or let go while it wasn't shown, starts
                // where the looper has it, and as the same move: else it
                // was at its top here while the looper had it scrolled,
                // whose rows were all elsewhere, and the looper took
                // every report of it for stale. Agent Screens' History,
                // back from another tab, was blank, its bar at the end,
                // and stayed so: Ben, 2026-11-14.)
                let (scroller, had) = match showing.scrollers.entry(layer.id) {
                    std::collections::hash_map::Entry::Occupied(e) => (e.into_mut(), true),
                    std::collections::hash_map::Entry::Vacant(e) => (e.insert(Scroller::default()), false),
                };
                scroller.elastic.set_extent(layer.max, layer.view);
                if !had {
                    (scroller.offset, scroller.epoch) = layer.at;
                }
                let before = scroller.offset;
                if layer.set {
                    (scroller.offset, scroller.epoch) = layer.at;
                    told = true;
                }
                scroller.offset = point(scroller.offset.x.clamp(-layer.max.width, px(0.)), scroller.offset.y.clamp(-layer.max.height, px(0.)));
                told |= scroller.offset != before;
            }
            if showing.scrollers.len() + 1 > commit.layers.len() {
                showing.scrollers.retain(|id, _| commit.layers.iter().any(|l| l.id == *id));
            }
            if told {
                self.report(&showing.scrollers);
            }
            if showing.update_damage(&commit) {
                self.with_window(|window| window.place_externals(&commit.externals));
            }
            // A commit replaced before its frame passes its sight marks on.
            for watch in &commit.marks {
                if !showing.marks.contains(watch) {
                    showing.marks.push(*watch);
                }
            }
            if commit.size == showing.size && commit.scale == showing.scale {
                showing.resized_at = None;
            }
            // Other places where moves matter: which the pointer is in is
            // found afresh at its next move.
            if showing.commit.as_ref().is_none_or(|before| !Arc::ptr_eq(&before.motion, &commit.motion) || before.layers.len() != commit.layers.len()) {
                *self.inside.borrow_mut() = None;
            }
            fresh_damage = showing.dirty || told;
            showing.work += commit.work;
            showing.commit = Some(commit);
        }
        // (The looper's answer to what it was sent, if it had got to
        // the last of it: else its next is, and what's kept back for
        // that stays so.)
        if !self.answering() {
            self.pace.holding.store(false, Ordering::SeqCst);
        }
        self.wake(fresh_damage);
    }

    /// Asks whether the window has been seen since sight watch `watch`
    /// was shown (`WindowCx::check_sight`). `marked`: the looper holds a
    /// mark for it not yet committed. A mark not yet sent (the looper's,
    /// or one waiting here for its frame) means nothing was shown since:
    /// the window answers at once, not seen.
    pub(crate) fn check_sight(&self, watch: u64, serial: u32, marked: bool) {
        let marked = marked || self.showing.borrow().marks.contains(&watch);
        self.with_window(|window| window.check_sight(watch, serial, marked));
    }

    /// An offscreen window's frame, drawn now whole from what was last
    /// committed and read back (`WindowCx::draw_offscreen`): told to its
    /// looper as `WindowEvent::Drawn`. Not drawn now (a size still on
    /// its way), it is the next frame drawn; the looper's own deadline
    /// ends a wait that never ends.
    pub(crate) fn capture(&self) {
        let link = self.link.clone();
        self.with_window(|window| window.capture(Box::new(move |drawn| link.send(WindowEvent::Drawn(drawn)))));
        self.draw_frame(RequestFrameOptions { force_render: true, started: false });
    }

    /// For a screenshot requested by a test, submit any drawing the window still owes.
    pub(crate) fn picture_ready(&self, answered: u64) -> bool {
        let showing = self.showing.borrow();
        // A move that changed nothing may never have produced a commit.
        // Use the window's answer to this query. A later input needs a new one.
        if showing.commit.is_none() || showing.resized_at.is_some() || answered != self.sent.get() {
            return false;
        }
        let needs_draw = showing.dirty || showing.missed;
        drop(showing);
        !needs_draw || self.draw_frame(RequestFrameOptions { force_render: false, started: false })
    }

    /// Draws a frame if there's anything new to show. Whether it drew.
    fn frame(&self, options: RequestFrameOptions) -> bool {
        if self.closed.get() {
            return false;
        }
        // (The first frame comes with the first configure: its size, if
        // another, went to the looper as it came, `resized`.)
        if self.awaits_size.replace(false) {
            self.link.send(WindowEvent::Sized);
        }
        let asked = self.asked.take();
        let drew = self.draw_frame(options);
        // (What's drawn is shown when the compositor says so, and the
        // next frame drawn then: until it is, the looper keeps what's
        // invalidated for a frame.)
        self.pace.waiting.store(drew, Ordering::SeqCst);
        if drew {
            if let Some(asked) = asked
                && crate::stats::frame_phases()
            {
                eprintln!("frame due: drawn {:.3} ms after the looper was asked", asked.elapsed().as_secs_f64() * 1000.0);
            }
            // What the looper keeps waits for a frame of its own: asked
            // for now, its answer would wait a frame to be drawn, as it
            // was when asked, and the one after it too (while a shell
            // prints, every frame a frame late). Unless frames go by
            // with something else to draw in each (a scroller gliding):
            // then it goes in every other.
            if self.pace.held.load(Ordering::SeqCst) {
                self.passed_over.set(self.passed_over.get() + 1);
                if self.passed_over.get() >= 2 {
                    self.ask_looper();
                }
            } else {
                self.passed_over.set(0);
            }
        } else {
            // Nothing to draw, and nothing waiting to be shown: what
            // the looper kept for this frame is asked for, and its
            // commit drawn at once.
            self.ask_looper();
        }
        drew
    }

    /// Asks the looper for what it kept for a frame, if anything.
    fn ask_looper(&self) {
        self.passed_over.set(0);
        if self.pace.held.swap(false, Ordering::SeqCst) {
            self.link.send(WindowEvent::FrameDue);
            self.asked.set(Some(Instant::now()));
        }
    }

    fn draw_frame(&self, options: RequestFrameOptions) -> bool {
        let started = Instant::now();
        let mut showing = self.showing.borrow_mut();
        let showing = &mut *showing;
        if options.force_render {
            showing.dirty = true;
            showing.damage.clear();
        }
        let Some(commit) = &showing.commit else { return false };
        // A size the looper hasn't laid out for yet: its commit for it is
        // on its way, and draws then. (Unless it's taking too long.)
        if let Some(since) = showing.resized_at {
            let waited = since.elapsed();
            if waited < SIZE_WAIT {
                // (Drawn when the wait is over whether or not the looper
                // has laid out for it: nothing else may ask for a frame
                // by then, as the size isn't committed, and so no frame
                // called for, until one is drawn at it.)
                if let Some(window) = self.window.borrow().as_ref() {
                    window.frame_after(SIZE_WAIT - waited);
                }
                return false;
            }
            showing.dirty = true;
            showing.damage.clear();
        }
        let animating = commit.animating;
        // Where each scroller's content shows now: where it's scrolled
        // to, and past an end as far as that's stretched (springing
        // back: it moves by itself, frame by frame).
        let mut springing = false;
        if !showing.scrollers.is_empty() {
            let mut moved: SmallVec<[Bounds<ScaledPixels>; 2]> = SmallVec::new();
            let mut told = false;
            let places = layer_places(&commit.layers, &showing.scrollers, commit.scale);
            for (i, layer) in commit.layers.iter().enumerate().skip(1) {
                let Some(scroller) = showing.scrollers.get_mut(&layer.id) else { continue };
                let (shown, moving) = scroller.elastic.offset(scroller.offset);
                springing |= moving;
                // Its view: what it showed there, and what it shows now.
                // (Drawn while it springs though it's moved less than a
                // device pixel: the frames it's paced by are the ones
                // drawn, and it's a handful at the end.)
                if moving || device(shown, commit.scale) != device(scroller.shown, commit.scale) {
                    moved.push(places[i].1);
                }
                told |= shown != scroller.shown;
                scroller.shown = shown;
            }
            for rect in moved {
                add_damage(&mut showing.dirty, &mut showing.damage, rect);
            }
            if told {
                self.report(&showing.scrollers);
            }
        }
        // The looper's answer to input just sent is on its way: what
        // there is to draw is drawn with it ([`INPUT_HOLD`]).
        if (showing.dirty || showing.missed) && !options.force_render && showing.resized_at.is_none() && self.answering() {
            let waited = self.input_at.get().elapsed();
            if waited < INPUT_HOLD {
                // (Drawn when the hold is over whether or not the looper
                // has answered: nothing else may ask for a frame by then.)
                if !self.pace.holding.swap(true, Ordering::SeqCst) {
                    if let Some(window) = self.window.borrow().as_ref() {
                        window.frame_after(INPUT_HOLD - waited);
                    }
                }
                if crate::stats::frame_phases() {
                    eprintln!("frame kept back: input {} sent, {} answered, {:.2} ms ago", self.sent.get(), self.answered.get(), waited.as_secs_f64() * 1000.0);
                }
                return false;
            }
            // (Too long: what it answers when it does is another frame's.)
            self.answered.set(self.sent.get());
            self.pace.holding.store(false, Ordering::SeqCst);
        }
        if !showing.dirty && !showing.missed {
            // (Commits that changed nothing to draw made no frame: the
            // next one that does doesn't take their work for its own.)
            showing.work = Duration::ZERO;
            if animating {
                if options.started {
                    self.link.send(WindowEvent::Frame);
                } else if let Some(window) = self.window.borrow().as_ref() {
                    // A commit between frames that changed nothing (what
                    // moves with time drew what it showed: a screen saver
                    // stepping 60 times a second on a 120 Hz display):
                    // the looper hears when the next frame starts, not
                    // now. (Told at once, it drew again at once, for as
                    // long as it drew the same: a saver's whole drawing
                    // made four times for each frame shown, at the
                    // clock's quickest, and half the frames missed.)
                    window.want_frame();
                }
            }
            return false;
        }
        // What changed, as rectangles (none: all of it), and how much of
        // the image the renderer hands out has to be drawn for it: an
        // image keeps what it last held, so most frames draw a small
        // part of the window, or a few apart (a line typed in and the
        // status line under it), and tell app_server only those.
        // The last attempt may have drawn into an image we never showed.
        // Keep its whole repaint separate from damage that can wake it.
        let changed = (!showing.missed && !showing.damage.is_empty()).then(|| std::mem::take(&mut showing.damage));
        let work = std::mem::take(&mut showing.work);
        {
            let window = self.window.borrow();
            let Some(window) = window.as_ref() else { return false };
            let region = window.begin_frame(changed.as_deref());
            let scene = &mut showing.scene;
            let Some((part, begun, assembled)) = region.present(
                |part| {
                    let begun = started.elapsed();
                    scene.clear();
                    assemble(commit, &showing.scrollers, scene, part.as_deref());
                    scene.finish();
                    let assembled = started.elapsed();
                    // The sight watches marked for what this frame shows: told
                    // now, as its commit (the present, in `draw`) is the next
                    // with a buffer that the protocol's mark is for.
                    for watch in showing.marks.drain(..) {
                        window.mark_sight(watch);
                    }
                    window.draw(scene).then_some((part, begun, assembled))
                },
                || window.missed_frame(),
            ) else {
                showing.missed = true;
                showing.dirty = false;
                showing.damage.clear();
                return false;
            };
            let drawn = started.elapsed();
            window.completed_frame();
            if crate::stats::frame_phases() {
                let ms = |d: Duration| d.as_secs_f64() * 1000.0;
                let part = match &part {
                    Some(parts) if parts.is_empty() => "nothing".to_owned(),
                    Some(parts) => parts.iter().map(|p| format!("{}×{} at {},{}", p.size.width.0, p.size.height.0, p.origin.x.0, p.origin.y.0)).collect::<Vec<_>>().join(" + "),
                    None => "all".to_owned(),
                };
                // (How many draws it was: things of a kind at one order
                // are one, so a frame of rows drawn row by row, each
                // above the last, is hundreds where it could be ten.)
                let batches = scene.batches().count();
                if crate::stats::frame_batches() {
                    use crate::scene::PrimitiveBatch as B;
                    let kinds: Vec<String> = scene
                        .batches()
                        .map(|b| match b {
                            B::Shadows(s) => format!("shadow{}", s.len()),
                            B::Quads(s) => format!("quad{}", s.len()),
                            B::Paths(s) => format!("path{}", s.len()),
                            B::Underlines(s) => format!("ul{}", s.len()),
                            B::Segments(s) => format!("seg{}", s.len()),
                            B::Sectors(s) => format!("sec{}", s.len()),
                            B::MonochromeSprites { sprites, .. } => format!("mono{}", sprites.len()),
                            B::PolychromeSprites { sprites, .. } => format!("poly{}", sprites.len()),
                            B::ImageTriangles { triangles, .. } => format!("img{}", triangles.len()),
                            B::Surfaces(s) => format!("surf{}", s.len()),
                        })
                        .collect();
                    eprintln!("draws: {}", kinds.join(" "));
                }
                eprintln!(
                    "frame {:.3} ms: begin {:.3}, assemble {:.3}, draw {:.3}, complete {:.3}; {part}; {} of {} items, {} sprites, {} quads, {batches} batches; looper {:.3} ms",
                    ms(started.elapsed()),
                    ms(begun),
                    ms(assembled - begun),
                    ms(drawn - assembled),
                    ms(started.elapsed() - drawn),
                    scene.len(),
                    commit.items.len(),
                    scene.glyph_count() + scene.polychrome_sprites.len(),
                    scene.quads.len(),
                    ms(work),
                );
                if let Some(made) = self.made.take() {
                    eprintln!("first frame drawn {:.3} ms after its window was made", ms(made.elapsed()));
                }
            }
        }
        showing.dirty = false;
        showing.missed = false;
        showing.damage.clear();
        let whole = work + started.elapsed();
        // Where each scroller showed its content in this frame, and where
        // what scrolls itself said it was (none: no allocation). How far
        // it's scrolled, across and down, and the furthest it goes.
        let scrolls = match &showing.commit {
            Some(commit) if !showing.scrollers.is_empty() || !commit.noted.is_empty() => commit
                .layers
                .iter()
                .filter_map(|layer| showing.scrollers.get(&layer.id).map(|s| [-s.shown.x.0, -s.shown.y.0, layer.max.width.0, layer.max.height.0]))
                .chain(commit.noted.iter().copied())
                .collect(),
            _ => Vec::new(),
        };
        // (Marked when it was drawn, not when what led to it began: how
        // evenly frames come is read from these.)
        showing.stats.record(started, work, whole, scrolls);
        // (Drawn as a frame started: the looper's next begins now. Drawn
        // between frames, for a commit that came after one started: it
        // begins with the next, whose callback goes with this drawing.
        // Told now, it drew again before that, its drawing a frame old
        // when shown, and a screen saver's twice for each picture.)
        if animating && options.started {
            self.link.send(WindowEvent::Frame);
        }
        if springing {
            // (An end springing back: the next frame moves it on.)
            self.wake(true);
        }
        true
    }

    /// The frames drawn since last asked (`{"frames":true}`).
    pub(crate) fn take_frame_stats(&self) -> FrameStats {
        std::mem::take(&mut self.showing.borrow_mut().stats)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.waker.borrow_mut().take();
    }
}

impl Scroller {
    /// Where its content shows now.
    fn shown_now(&self) -> Point<Pixels> {
        self.elastic.clone().offset(self.offset).0
    }
}

/// An offset in whole device pixels (what's drawn is moved by whole
/// ones: nothing is drawn again for being scrolled).
fn device(offset: Point<Pixels>, scale: f32) -> Point<ScaledPixels> {
    point(ScaledPixels((offset.x.0 * scale).round()), ScaledPixels((offset.y.0 * scale).round()))
}

const EVERYTHING: Bounds<ScaledPixels> = Bounds { origin: Point { x: ScaledPixels(-1.0e7), y: ScaledPixels(-1.0e7) }, size: Size { width: ScaledPixels(2.0e7), height: ScaledPixels(2.0e7) } };

/// Where each layer's content is now (how far from where it was
/// painted), and what clips it, in the window's device pixels.
fn layer_places(layers: &[Layer], scrollers: &FxHashMap<u64, Scroller>, scale: f32) -> Vec<(Point<ScaledPixels>, Bounds<ScaledPixels>)> {
    let mut places = Vec::with_capacity(layers.len().max(1));
    layer_places_into(layers, scrollers, scale, &mut places);
    places
}

/// [`layer_places`], into `places`.
fn layer_places_into(layers: &[Layer], scrollers: &FxHashMap<u64, Scroller>, scale: f32, places: &mut Vec<(Point<ScaledPixels>, Bounds<ScaledPixels>)>) {
    let nowhere = point(ScaledPixels(0.0), ScaledPixels(0.0));
    places.clear();
    for (i, layer) in layers.iter().enumerate() {
        if i == 0 {
            places.push((nowhere, EVERYTHING));
            continue;
        }
        // (A layer comes after the one it's in.)
        let (parent_shift, parent_clip) = places.get(layer.parent as usize).copied().unwrap_or((nowhere, EVERYTHING));
        let viewport = Bounds { origin: layer.viewport.origin + parent_shift, size: layer.viewport.size };
        let offset = scrollers.get(&layer.id).map(|s| device(s.shown, scale)).unwrap_or_default();
        places.push((parent_shift + offset, viewport.intersect(&parent_clip)));
    }
    if places.is_empty() {
        places.push((nowhere, EVERYTHING));
    }
}

/// Puts a frame together from what's committed: all of it, or only
/// what shows in `parts` (each drawn under a scissor of its own): a
/// drawing in none is left out, and one in some is cut to those (a text
/// area typed in gives the frame its line, not all its glyphs).
fn assemble(commit: &Commit, scrollers: &FxHashMap<u64, Scroller>, scene: &mut Scene, parts: Option<&[Bounds<ScaledPixels>]>) {
    let places = layer_places(&commit.layers, scrollers, commit.scale);
    for item in &commit.items {
        let (shift, layer_clip) = places.get(item.layer as usize).copied().unwrap_or(places[0]);
        let by = item.by + shift;
        let mut clip = Bounds { origin: item.clip.origin + shift, size: item.clip.size }.intersect(&layer_clip);
        if let Some(parts) = parts {
            let reach = Bounds { origin: item.list.bounds.origin + by, size: item.list.bounds.size }.intersect(&clip);
            match parts.iter().filter(|p| !reach.intersect(p).is_empty()).copied().reduce(|a, b| a.union(&b)) {
                Some(hit) => clip = clip.intersect(&hit),
                None => continue,
            }
        }
        if clip.is_empty() {
            continue;
        }
        let reach = Bounds { origin: item.list.bounds.origin + by, size: item.list.bounds.size };
        if reach.intersect(&clip).is_empty() {
            continue;
        }
        scene.append(&item.list.scene, by, &clip);
    }
}

/// What differs between two commits of one size: where anything was or
/// is that isn't the same drawing in the same place.
fn damage(before: &Commit, now: &Commit, scrollers: &FxHashMap<u64, Scroller>, into: &mut Vec<Bounds<ScaledPixels>>) {
    let whole = Bounds { origin: point(ScaledPixels(0.0), ScaledPixels(0.0)), size: size(ScaledPixels(now.size.width.0 * now.scale), ScaledPixels(now.size.height.0 * now.scale)) };
    let same_layers = before.layers.len() == now.layers.len() && before.layers.iter().zip(&now.layers).all(|(a, b)| a.id == b.id && a.parent == b.parent);
    if !same_layers {
        // (What scrolls changed: all of it.)
        into.clear();
        into.push(whole);
        return;
    }
    let places = layer_places(&now.layers, scrollers, now.scale);
    // A scroller's view moved or changed size: where it was and is.
    if before.layers.iter().zip(&now.layers).any(|(a, b)| a.viewport != b.viewport) {
        let was = layer_places(&before.layers, scrollers, before.scale);
        for (i, (a, b)) in before.layers.iter().zip(&now.layers).enumerate() {
            if a.viewport != b.viewport {
                into.extend([was[i].1, places[i].1].into_iter().filter(|r| !r.is_empty()).map(|r| r.intersect(&whole)));
            }
        }
    }
    let (a, b) = (&before.items, &now.items);
    // Most of a window is the same from commit to commit, and in the
    // same order: what's the same at each end is passed over.
    let mut start = 0;
    while start < a.len() && start < b.len() && a[start].same_place(&b[start]) {
        start += 1;
    }
    let (mut end_a, mut end_b) = (a.len(), b.len());
    while end_a > start && end_b > start && a[end_a - 1].same_place(&b[end_b - 1]) {
        end_a -= 1;
        end_b -= 1;
    }
    let (a, b) = (&a[start..end_a], &b[start..end_b]);
    if a.is_empty() && b.is_empty() {
        return;
    }
    // Part `r` of an item's drawing (where it was painted), where it
    // shows in the window.
    let place = |item: &Item, r: Bounds<ScaledPixels>| {
        let (shift, clip) = places.get(item.layer as usize).copied().unwrap_or(places[0]);
        let shown = Bounds { origin: r.origin + item.by, size: r.size }.intersect(&item.clip);
        Bounds { origin: shown.origin + shift, size: shown.size }.intersect(&clip)
    };
    let mut add = |r: Bounds<ScaledPixels>| {
        if !r.is_empty() {
            into.push(r);
        }
    };
    // A drawing big enough that, where it differs from the one it
    // replaces, only what differs is drawn again (a smaller one that
    // differs is drawn again whole: fewer pieces), unless it differs in
    // one place only: one piece is no more pieces than the whole (a
    // working agent's ring turning in its row: the ring's square, not
    // the row, ten times a second).
    let big = |item: &Item| {
        let shown = item.shown();
        shown.size.width.0 * shown.size.height.0 * 16.0 >= whole.size.width.0 * whole.size.height.0
    };
    // In between, what's in both in the same place and the same order
    // didn't change; the rest did, where it was and where it is.
    let mut j = 0;
    let mut differ = Vec::new();
    // (Where in `a` each drawing is last: made the first time a drawing
    // made again is met, and not for a commit that has none.)
    let mut last_at: Option<FxHashMap<*const Recording, usize>> = None;
    for (i, item) in a.iter().enumerate() {
        match b[j..].iter().position(|other| other.same_place(item)) {
            Some(at) => {
                b[j..j + at].iter().for_each(|x| add(place(x, x.list.bounds)));
                j += at + 1;
            }
            None => {
                // Painted again where it was, and not what a later one
                // is: compared with what it replaces. The same throughout
                // (a view whose body ran and painted what it had: a clock
                // between two seconds, a chart whose figures didn't move)
                // is nothing new to show, whatever its size: it was a
                // frame every time, drawn and presented for nothing. One
                // that differs is drawn again only where it does if it
                // is big (a text area typed in: a line and the caret).
                if let Some(next) = b.get(j)
                    && next.by == item.by
                    && next.clip == item.clip
                    && next.layer == item.layer
                    && last_at.get_or_insert_with(|| a.iter().enumerate().map(|(at, x)| (Arc::as_ptr(&x.list), at)).collect()).get(&Arc::as_ptr(&next.list)).is_none_or(|at| *at <= i)
                {
                    differ.clear();
                    if next.list.scene.changed_since(&item.list.scene, &mut differ) && (differ.len() <= 1 || big(item)) {
                        differ.iter().for_each(|r| add(place(item, *r)));
                        j += 1;
                        continue;
                    }
                }
                add(place(item, item.list.bounds));
            }
        }
    }
    b[j..].iter().for_each(|x| add(place(x, x.list.bounds)));
    // (Many small pieces cost more to draw apart than together.)
    const MOST: usize = 16;
    if into.len() > MOST {
        let all = into.iter().copied().reduce(|a, b| a.union(&b)).unwrap_or_default();
        into.clear();
        into.push(all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContentMask, Hsla, Quad, Shadow, scene::Sector};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
        Bounds { origin: point(ScaledPixels(x), ScaledPixels(y)), size: size(ScaledPixels(w), ScaledPixels(h)) }
    }

    /// A small drawing: a card's face and its shadow, the face `shade`.
    fn card(at: Bounds<ScaledPixels>, shade: f32) -> Arc<Recording> {
        let everywhere = ContentMask { bounds: rect(-1e4, -1e4, 2e4, 2e4) };
        let mut scene = Scene::recording();
        scene.insert_primitive(Shadow { order: 0, blur_radius: ScaledPixels(4.0), bounds: at, corner_radii: Default::default(), content_mask: everywhere.clone(), color: Default::default() });
        scene.insert_primitive(Quad { bounds: at, content_mask: everywhere, background: crate::hsla(0.0, 0.0, shade, 1.0).into(), ..Default::default() });
        Arc::new(Recording { scene, bounds: at })
    }

    fn item(list: &Arc<Recording>) -> Item {
        Item { list: list.clone(), by: point(ScaledPixels(0.0), ScaledPixels(0.0)), clip: EVERYTHING, layer: 0 }
    }

    fn commit(items: Vec<Item>) -> Commit {
        Commit {
            size: size(px(800.0), px(600.0)),
            scale: 1.0,
            items,
            layers: Vec::new(),
            wheel: Vec::new(),
            motion: Arc::new(Vec::new()),
            all_motion: false,
            work: Duration::ZERO,
            everything: false,
            animating: false,
            externals: Vec::new(),
            noted: Vec::new(),
            answered: 0,
            marks: Vec::new(),
        }
    }

    fn damaged(before: &Commit, now: &Commit) -> Vec<Bounds<ScaledPixels>> {
        let mut into = Vec::new();
        damage(before, now, &FxHashMap::default(), &mut into);
        into
    }

    #[test]
    fn changing_a_subsurface_commits_an_unchanged_parent_once() {
        let parent = card(rect(8., 8., 80., 32.), 0.5);
        let mut showing = Showing { commit: Some(commit(vec![item(&parent)])), ..Default::default() };
        let mut next = commit(vec![item(&parent)]);
        let place = Bounds { origin: point(px(12.), px(50.)), size: size(px(400.), px(300.)) };
        let moved = Bounds { origin: point(px(12.), px(98.)), ..place };
        for pictures in [vec![(1, place)], vec![(2, place)], vec![(2, moved)], vec![]] {
            next.externals = pictures;
            assert!(showing.update_damage(&next));
            assert!(showing.dirty);
            assert_eq!(showing.damage, [rect(0., 0., 1., 1.)]);

            showing.dirty = false;
            showing.damage.clear();
            showing.commit.as_mut().unwrap().externals.clone_from(&next.externals);
            assert!(!showing.update_damage(&next));
            assert!(!showing.dirty);
        }
        next.externals.push((3, place));
        next.items[0] = item(&card(rect(8., 8., 80., 32.), 0.7));
        assert!(showing.update_damage(&next));
        assert_eq!(showing.damage, [rect(8., 8., 80., 32.)]);
    }

    /// A view whose body ran and painted what it had (a small one: a
    /// label, a card with its shadow) leaves nothing to show, so no
    /// frame is drawn or presented for it; one that changed is drawn
    /// again where it is; and a drawing that only stands where another
    /// went isn't taken for that one made again.
    #[test]
    fn the_same_drawing_made_again_is_no_damage() {
        let (place, other) = (rect(20.0, 20.0, 60.0, 30.0), rect(200.0, 20.0, 60.0, 30.0));
        let (kept, was) = (card(other, 0.5), card(place, 0.5));
        let before = commit(vec![item(&kept), item(&was)]);
        // Made again the same, beside one that was kept.
        let again = card(place, 0.5);
        assert!(!Arc::ptr_eq(&again, &was));
        assert_eq!(damaged(&before, &commit(vec![item(&kept), item(&again)])), []);
        // Made again another shade: all of it (it is small).
        let changed = card(place, 0.7);
        let all = damaged(&before, &commit(vec![item(&kept), item(&changed)]));
        assert!(!all.is_empty() && all.iter().all(|r| *r == place), "{all:?}");
        // Gone, with the one kept after it now in its turn: where it was,
        // though the kept one draws the same thing elsewhere.
        let before = commit(vec![item(&was), item(&kept)]);
        assert_eq!(damaged(&before, &commit(vec![item(&kept)])), [place]);
        // Two the same in one place, the first gone: the second isn't
        // the first made again (it is there in both), so the place is
        // drawn again.
        let twin = card(place, 0.5);
        let before = commit(vec![item(&was), item(&twin)]);
        assert_eq!(damaged(&before, &commit(vec![item(&twin)])), [place]);
    }

    /// A list's row as one drawing (a small one): its ground, its words
    /// (as bars), a pill at its right, and a working agent's ring at its
    /// left and another at its right, each turned to its own angle.
    fn row(left_turn: f32, right_turn: f32, pill: f32) -> Arc<Recording> {
        let at = rect(0.0, 100.0, 300.0, 26.0);
        let everywhere = ContentMask { bounds: rect(-1e4, -1e4, 2e4, 2e4) };
        let mut scene = Scene::recording();
        let quad = |scene: &mut Scene, r: Bounds<ScaledPixels>, shade: f32| {
            scene.insert_primitive(Quad { bounds: r, content_mask: everywhere.clone(), background: crate::hsla(0.6, 0.2, shade, 1.0).into(), ..Default::default() })
        };
        quad(&mut scene, at, 0.95);
        let ring = |scene: &mut Scene, x: f32, turn: f32| {
            let centre = point(ScaledPixels(x), ScaledPixels(113.0));
            let bounds = rect(x - 6.0, 107.0, 12.0, 12.0);
            let sector = |start: f32, sweep: f32, a: f32| Sector {
                order: 0,
                pad: 0,
                bounds,
                content_mask: everywhere.clone(),
                color: crate::hsla(0.6, 0.15, 0.45, a),
                center: centre,
                inner: ScaledPixels(3.5),
                outer: ScaledPixels(5.0),
                start,
                sweep,
            };
            scene.insert_primitive(sector(0.0, std::f32::consts::TAU, 0.3));
            scene.insert_primitive(sector(turn, 1.5 * std::f32::consts::PI, 1.0));
        };
        ring(&mut scene, 14.0, left_turn);
        quad(&mut scene, rect(30.0, 104.0, 120.0, 8.0), 0.2);
        quad(&mut scene, rect(30.0, 116.0, 80.0, 6.0), 0.5);
        quad(&mut scene, rect(230.0, 106.0, 30.0, 12.0), pill);
        ring(&mut scene, 286.0, right_turn);
        Arc::new(Recording { scene, bounds: at })
    }

    /// What a frame shows, drawn plainly, pixel by pixel (by each one's
    /// middle): each quad its face over its bounds, each sector the
    /// pixels in its ring and its sweep, each within its clip; over
    /// `pixels` as they were, in `parts` alone if given (each rounded out
    /// to whole pixels, as the stage's scissors are). What the stage
    /// shows after a frame of only what changed must be what this draws
    /// of the whole commit.
    fn draw(commit: &Commit, parts: Option<&[Bounds<ScaledPixels>]>, pixels: &mut [[u32; 4]], width: usize) {
        let mut scene = Scene::recording();
        assemble(commit, &FxHashMap::default(), &mut scene, parts);
        let inside = |r: &Bounds<ScaledPixels>, x: f32, y: f32| x >= r.left().0 && x < r.right().0 && y >= r.top().0 && y < r.bottom().0;
        let whole = |r: &Bounds<ScaledPixels>| Bounds::from_corners(point(ScaledPixels(r.left().0.floor()), ScaledPixels(r.top().0.floor())), point(ScaledPixels(r.right().0.ceil()), ScaledPixels(r.bottom().0.ceil())));
        let parts: Option<Vec<Bounds<ScaledPixels>>> = parts.map(|p| p.iter().map(whole).collect());
        let bits = |c: Hsla| [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()];
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let (x, y) = ((i % width) as f32 + 0.5, (i / width) as f32 + 0.5);
            if parts.as_ref().is_some_and(|parts| !parts.iter().any(|p| inside(p, x, y))) {
                continue;
            }
            // (Cleared, then drawn: what was there before isn't seen through.)
            *pixel = [0; 4];
            for q in &scene.quads {
                if inside(&q.bounds, x, y) && inside(&q.content_mask.bounds, x, y) {
                    *pixel = bits(q.background.solid);
                }
            }
            for s in &scene.sectors {
                let (dx, dy) = (x - s.center.x.0, y - s.center.y.0);
                let d = (dx * dx + dy * dy).sqrt();
                let angle = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
                let swept = s.sweep >= std::f32::consts::TAU || (angle - s.start).rem_euclid(std::f32::consts::TAU) <= s.sweep;
                if inside(&s.bounds, x, y) && inside(&s.content_mask.bounds, x, y) && d >= s.inner.0 && d <= s.outer.0 && swept {
                    *pixel = bits(s.color);
                }
            }
        }
    }

    /// A small drawing made again: where it differs in one place only,
    /// only that place is damaged (a ring turning in its row, not the
    /// row); in two far places, or in none, as before; and in every
    /// case, the frame drawn from what was there with only the damage
    /// drawn again is pixel for pixel the whole commit drawn afresh (no
    /// stale pixel left).
    #[test]
    fn a_small_drawing_that_differs_in_one_place_is_drawn_again_there_alone() {
        let (width, height) = (320, 140);
        let was = row(0.0, 0.0, 0.5);
        let before = commit(vec![item(&was)]);
        let one_place = row(0.5, 0.0, 0.5);
        let two_far_places = row(0.5, 0.5, 0.5);
        let two_kinds = row(0.5, 0.0, 0.7);
        let none = row(0.0, 0.0, 0.5);
        for (case, now) in [("one place", &one_place), ("two far places", &two_far_places), ("a ring and the pill", &two_kinds), ("none", &none)] {
            let now = commit(vec![item(now)]);
            let damage = damaged(&before, &now);
            let mut shown = vec![[0u32; 4]; width * height];
            draw(&before, None, &mut shown, width);
            draw(&now, Some(&damage), &mut shown, width);
            let mut afresh = vec![[0u32; 4]; width * height];
            draw(&now, None, &mut afresh, width);
            let stale = shown.iter().zip(&afresh).filter(|(a, b)| a != b).count();
            assert_eq!(stale, 0, "{case}: {stale} pixels left as they were, damage {damage:?}");
            match case {
                "one place" => assert_eq!(damage, [rect(8.0, 107.0, 12.0, 12.0)], "{case}: the ring's square alone"),
                "none" => assert_eq!(damage, [], "{case}"),
                _ => assert!(!damage.is_empty(), "{case}"),
            }
        }
    }
}
