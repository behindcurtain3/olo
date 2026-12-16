//! The BeOS window decorator: a yellow tab sized to the title, close box on
//! the left, zoom box on the right, and a five-line 3D frame.
//!
//! Everything is laid out in logical pixels relative to the element origin
//! (the frame's top-left corner, tab row included) and drawn directly in
//! device pixels, so lines stay crisp at any output scale: the frame is
//! drawn out from where the content lands, its lines whole pixels and the
//! same on every side ([`lines`]), and the tab is a picture drawn pixel for
//! pixel (`render::exact`).

use olo_sync::Mutex;
use std::{
    cell::{RefCell, RefMut},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

use olo_theme::{Palette, Rgba, deco::*, fonts, mix};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportMem, Renderer,
            element::{
                Id, Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorRenderElement,
            },
            utils::CommitCounter,
        },
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};
use tiny_skia::{Color, GradientStop, LinearGradient, Paint, Pixmap, Rect, Shader, SpreadMode, Transform as SkTransform};

use super::{ResizeEdge, WindowElement};
use crate::{render::Exact, text, theme};

/// What part of the decoration a point falls on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Part {
    #[default]
    None,
    Tab,
    Bundle,
    Panel,
    Close,
    Zoom,
    Frame(ResizeEdge),
}

pub struct Decoration {
    pub(crate) mark: crate::window_name::Mark,
    pub(crate) requested_mark: Option<Arc<crate::window_name::Request>>,
    /// Server-side decorations negotiated (and not fullscreen).
    pub enabled: bool,
    pub(crate) bundle: Option<super::bundles::Slot>,
    pub focused: bool,
    /// Shift-drag slides the tab along the top edge.
    pub tab_offset: i32,
    pub hover: Part,
    /// Part the button went down on; close/zoom act on release over it.
    pub pressed: Part,
    /// Where the pointer last moved over the decoration. Button handlers
    /// run inside smithay's pointer lock, so they can't ask the pointer.
    pub pointer: Point<f64, Logical>,
    /// The last press on the tab or an edge (when, where, which), to
    /// tell a double-click.
    pub last_press: Option<(Instant, Point<f64, Logical>, Part)>,
    /// Rolled up: only the tab shows (and takes the pointer).
    pub rolled: bool,
    /// Its tab has no zoom box: Focus keeps it zoomed (`focus_tick`),
    /// so the box would do nothing (Ben, 2026-11-17: "when in focus mode
    /// hide the zoom button on window tabs since it wouldn't do anything
    /// as we are already always zoomed"). The title has its room.
    pub zoomless: bool,
    /// Its window is of one size both ways (an alert, a fixed panel): its
    /// tab has no zoom box, which would do nothing ("An alert can't be
    /// zoomed, so the zoom box is a dead control", Opus 5.5's look at
    /// the kit's alerts, 2026-11-24; "a fixed-size modal alert should not
    /// carry a zoom/resize control on its tab", Gemini 4 Neon, 2026-11-26;
    /// BeOS's B_NOT_ZOOMABLE). Kept from its sizes as it commits
    /// (`AnvilState::commit_inner`), apart from Focus's `zoomless`.
    pub fixed: bool,
    /// Behind another window of its group: only the tab shows, as when
    /// rolled up (`groups::mark_behind`).
    pub behind: bool,
    /// It has been its group's front window (a window new to a group
    /// waits to have drawn at the group's size before it is, as one
    /// brought from behind does: `groups::mark_behind`).
    pub fronted: bool,
    /// Its tab's width when the window is in a group (each window's tab
    /// gets its place along the shared top, `groups`); else as wide as its
    /// title wants.
    pub tab_width: Option<i32>,
    /// The number of the group it is in (`groups::Groups::place`).
    pub group: Option<u64>,
    /// Being put in a group by hand (`tabdrag`): only its tab shows, in
    /// its place among the group's, while it is held over them and until
    /// it has drawn at the group's size (since then, if let go).
    pub docked: bool,
    pub docked_since: Option<Instant>,
    /// Come to the front of its group with something new to draw (its
    /// client waiting for a frame callback, which a window showing only
    /// its tab gets once a second): only its tab shows, and the window
    /// that was in front stays drawn, until it commits or `FRONTING`
    /// passes (`groups::mark_behind`). Its last buffer was up to a second
    /// old: a Terminal tab clicked showed what it had printed then, and
    /// jumped to now a frame or two later, a flash.
    pub fronting: Option<Instant>,
    /// Its group is where the tab being dragged would go: lit up.
    pub target: bool,
    title_width: Option<(String, usize, i32)>,
    strip: Option<(Strip, usize)>,
    /// The tab as drawn for its last few looks (focused or not, a box
    /// hovered or pressed), the current one first: going back to one
    /// (Cmd+Tab back and forth, the pointer over the boxes) shows the
    /// texture already on the GPU rather than uploading another, which
    /// can hold up a frame by milliseconds while the GPU is busy. Each
    /// buffer is its look's size rounded up (`tab_buffer_size`), and goes
    /// to the spares (`SPARE_TABS`) when it's dropped.
    tabs: Vec<(TabKey, MemoryRenderBuffer, (i32, i32))>,
    /// Which decoration it is, to the tab worker (`tab_worker`), and the
    /// look it was last asked to draw.
    id: u64,
    asked: Vec<TabKey>,
    frame_ids: Vec<Id>,
    frame_commit: CommitCounter,
    frame_key: Option<(bool, u64, bool)>,
    /// Its window has something unread (`WindowMeta::unread`): room on
    /// the tab for the red dot, drawn over it (`dot_elements`).
    pub dot: bool,
    /// Its window is locked into an explicit slot in auto-tiling mode:
    /// draws a crisp padlock glyph beside the zoom box.
    pub locked: bool,
    /// The red dot as drawn (its device size and colour).
    dot_look: Option<((i32, [u8; 4]), MemoryRenderBuffer)>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The red dot on a window's tab (`Decoration::dot`): its size, and its
/// gap from the title.
const DOT: i32 = 7;
const DOT_GAP: i32 = 5;
/// The slot-lock padlock glyph on a locked auto-tiled window's tab:
/// 7 × 9 pt overall (`7×9 px` at 1×, `10×13 px` at 1.5×, `14×18 px` at 2×),
/// grouped 4 pt after the title and 7–8 pt (`TITLE_GAP`) before the zoom box.
const LOCK_W: i32 = 7;
const LOCK_H: i32 = 9;
const LOCK_GAP: i32 = 4;

/// The red dot is after the title, by the zoom box, as Deskbar's is
/// after the app's name; not before it, by the close box (both tried,
/// 2026-11-17): there it read as a document's unsaved mark, and the
/// title moved over as the dot came and went, where after it the tab
/// only grows.
fn dot_left() -> bool {
    false
}

/// Tabs drawn off the frame: a tab's text is shaped and its glyphs drawn
/// by cosmic-text, which took 4-13 ms now and then (its first use of a
/// face, a glyph at a new size, its lock held by another thread), a frame's
/// whole budget. A changed tab is asked of this worker; frames show the
/// window's tab as it was until the new one is done (the next frame,
/// usually). Asked: (decoration, look, layout, scale, palette); done:
/// (decoration, look, pixels).
struct TabWorker {
    jobs: Mutex<mpsc::Sender<TabJob>>,
    done: Arc<Mutex<Vec<(u64, TabKey, Pixmap)>>>,
}

type TabImage<R> = Exact<MemoryRenderBufferRenderElement<R>>;

type TabJob = (u64, TabKey, TabLayout, f64, Arc<Palette>);

fn tab_worker() -> &'static TabWorker {
    static WORKER: OnceLock<TabWorker> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (jobs, todo) = mpsc::channel::<TabJob>();
        let done = Arc::new(Mutex::new(Vec::new()));
        let out = done.clone();
        let _ = std::thread::Builder::new().name("tabs".into()).spawn(move || {
            while let Ok(job) = todo.recv() {
                // Only each decoration's latest look at each scale (a
                // window on two displays has a tab for each).
                let mut latest: Vec<TabJob> = Vec::new();
                for job in std::iter::once(job).chain(todo.try_iter()) {
                    latest.retain(|j| !(j.0 == job.0 && j.1.same_scale(&job.1)));
                    latest.push(job);
                }
                for (id, key, tab, s, palette) in latest {
                    let pixmap = draw_tab(&palette, &key, &tab, s);
                    let mut done = out.lock().unwrap();
                    // (One waiting per decoration and scale: the latest.)
                    done.retain(|d: &(u64, TabKey, Pixmap)| !(d.0 == id && d.1.same_scale(&key)));
                    done.push((id, key, pixmap));
                }
            }
        });
        TabWorker { jobs: Mutex::new(jobs), done }
    })
}

type Strip = std::rc::Rc<Vec<Arc<GroupTitle>>>;

/// Compare the effective names once per strip, even when a drag or resize
/// lays it out again. A tab can move without changing what it says.
pub(crate) fn tab_widths<'a>(windows: impl Iterator<Item = &'a WindowElement>) -> Vec<i32> {
    let mut widths = Vec::new();
    let entries: Vec<_> = windows
        .map(|w| {
            let name = w.window_label();
            widths.push(w.decoration().wanted_tab_width(&name));
            (w, name)
        })
        .collect();
    let Some((first, _)) = entries.first() else { return widths };
    let old = first.decoration().strip.as_ref().map(|(strip, _)| strip.clone());
    if old.is_some_and(|strip| {
        strip.len() == entries.len()
            && entries.iter().enumerate().all(|(i, (w, name))| strip[i].name == *name && w.decoration().strip.as_ref().is_some_and(|(s, j)| std::rc::Rc::ptr_eq(s, &strip) && *j == i))
    }) {
        return widths;
    }
    let hints = olo_kit_base::names::differences(entries.iter().map(|(_, name)| name.as_str()));
    let strip = std::rc::Rc::new(entries.iter().zip(hints).map(|((_, name), difference)| Arc::new(GroupTitle { name: name.clone(), difference, fit: Default::default() })).collect::<Vec<_>>());
    for (i, (w, _)) in entries.into_iter().enumerate() {
        w.decoration().strip = Some((strip.clone(), i));
    }
    widths
}

#[derive(Debug)]
struct GroupTitle {
    name: String,
    difference: olo_kit_base::names::Difference,
    fit: Mutex<Option<(Space, String)>>,
}

impl PartialEq for GroupTitle {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.difference == other.difference
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Space {
    pixels: i32,
    font: f32,
    limit: usize,
    generation: u64,
}

impl GroupTitle {
    fn label(&self, space: Space) -> String {
        if let Some((old, label)) = &*self.fit.lock().unwrap()
            && *old == space
        {
            return label.clone();
        }
        let fits = |s: &str| text::measure(s, space.font, true) <= space.pixels as f32;
        let label = if self.name.graphemes(true).nth(space.limit).is_none() && fits(&self.name) { self.name.clone() } else { self.difference.shorten(&self.name, Some(space.limit), fits) };
        *self.fit.lock().unwrap() = Some((space, label.clone()));
        label
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Title {
    Single(String),
    Grouped(Arc<GroupTitle>, usize),
}

#[derive(Debug, Clone, PartialEq)]
struct TabKey {
    mark: crate::window_name::Mark,
    title: Title,
    focused: bool,
    hover: Part,
    pressed: Part,
    width: i32,
    phys: (i32, i32),
    generation: u64,
    target: bool,
    /// Closed along its bottom too: rolled up, with no frame under it.
    closed: bool,
    /// It has a zoom box (`Decoration::zoomless`).
    zoom: bool,
    /// It has room for the red dot (`Decoration::dot`).
    dot: bool,
    /// It is locked into an auto-tiling slot (`Decoration::locked`).
    locked: bool,
}

impl TabKey {
    /// Drawn for the same scale: tabs as tall in device pixels.
    fn same_scale(&self, other: &TabKey) -> bool {
        self.phys.1 == other.phys.1
    }
}

/// Which of the looks kept (the latest first) shows for `key`: that very
/// look, else the latest drawn for the same scale (the tab as it was,
/// until the worker has the new look), and never one drawn for another
/// scale. A window part way from one display to another of another
/// scale is drawn for each in turn; shown "the tab as it was" whatever
/// it was drawn for, the display at 1× showed the tab made for 2×, twice
/// its size (Ben, 2026-11-18: "when dragging a window from one display
/// to another with different resolution/dpi the title bar doesn't
/// render right when mid drag").
fn look_for<'a>(kept: impl Iterator<Item = &'a TabKey> + Clone, key: &TabKey) -> Option<usize> {
    kept.clone().position(|k| k == key).or_else(|| kept.clone().position(|k| k.same_scale(key)))
}

pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// How many looks of a tab are kept drawn (`Decoration::tabs`).
const TAB_LOOKS: usize = 6;

thread_local! {
    /// Tab looks' buffers no tab shows any more (a look dropped, a window
    /// closed), for the next look of their size: drawing it into one
    /// writes a texture already on the GPU, where a new texture needs new
    /// GPU memory, and mapping that for the GPU can hold the CPU for tens
    /// of milliseconds while the GPU is busy (Apple's, at least).
    static SPARE_TABS: std::cell::RefCell<Vec<((i32, i32), MemoryRenderBuffer)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// How many spare tab buffers are kept.
const SPARE_TABS_MAX: usize = 48;

thread_local! {
    /// The tab heights (device pixels) spares were made for.
    static WARMED_TABS: std::cell::RefCell<Vec<i32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The first time tabs `height` device pixels high are drawn (a scale's
/// first window): spares of both widths (`tab_buffer_size`) made and put
/// on the GPU at once, so windows opened later don't wait for theirs.
fn warm_tabs<R>(renderer: &mut R, height: i32)
where
    R: Renderer + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    if height <= 0 || WARMED_TABS.with(|w| w.borrow().contains(&height)) {
        return;
    }
    WARMED_TABS.with(|w| w.borrow_mut().push(height));
    for (width, n) in [(TAB_NARROW, 12), (TAB_WIDE, 4)] {
        for _ in 0..n {
            let size = (width, height);
            let buffer = MemoryRenderBuffer::new(Fourcc::Abgr8888, size, 1, Transform::Normal, None);
            let _ = MemoryRenderBufferRenderElement::from_buffer(renderer, (0.0, 0.0), &buffer, None, None, None, Kind::Unspecified);
            keep_spare(size, buffer);
        }
    }
}

/// The widths tab looks' buffers have (device pixels): most tabs fit the
/// narrow one.
const TAB_NARROW: i32 = 512;
const TAB_WIDE: i32 = 1024;

/// The buffer a tab look `phys` device pixels big is drawn in: one of two
/// widths (wider still in steps of the wide one), and always written
/// whole. The GPU's driver puts a picture in a texture through a buffer
/// of its own as big as what's written, kept for the next of about that
/// size for a second or two; a size it hasn't one for is new memory to
/// map for the GPU, which can hold the CPU tens of milliseconds while
/// the GPU is busy. So every look's writing is one of two sizes, those
/// kept warm (`warm_tab_upload`), and a spare buffer is there for most
/// new looks.
fn tab_buffer_size(phys: (i32, i32)) -> (i32, i32) {
    let w = if phys.0 <= TAB_NARROW { TAB_NARROW } else { (phys.0 + TAB_WIDE - 1) / TAB_WIDE * TAB_WIDE };
    (w, phys.1)
}

/// Write a spare tab buffer of each width whole (with the frames that
/// keep the GPU's memory warm, `render::keep_warm`), so the driver's
/// buffers for writing looks stay ready.
pub fn warm_tab_upload<R>(renderer: &mut R)
where
    R: Renderer + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let heights: Vec<i32> = WARMED_TABS.with(|w| w.borrow().clone());
    for height in heights {
        for width in [TAB_NARROW, TAB_WIDE] {
            let size = (width, height);
            let Some(mut buffer) = spare_tab(size) else { continue };
            let _ = buffer.render().draw(|_| Ok::<_, ()>(vec![Rectangle::from_size(size.into())]));
            let _ = MemoryRenderBufferRenderElement::from_buffer(renderer, (0.0, 0.0), &buffer, None, None, None, Kind::Unspecified);
            keep_spare(size, buffer);
        }
    }
}

/// A spare tab buffer `size` big, if there is one.
fn spare_tab(size: (i32, i32)) -> Option<MemoryRenderBuffer> {
    SPARE_TABS.with(|s| {
        let mut s = s.borrow_mut();
        let i = s.iter().position(|(k, _)| *k == size)?;
        Some(s.swap_remove(i).1)
    })
}

/// Keep `buffer` for another look (the oldest spare goes if there are
/// too many).
fn keep_spare(size: (i32, i32), buffer: MemoryRenderBuffer) {
    SPARE_TABS.with(|s| {
        let mut s = s.borrow_mut();
        s.push((size, buffer));
        if s.len() > SPARE_TABS_MAX {
            s.remove(0);
        }
    });
}

/// `pixmap` into the top left of a buffer `width` pixels wide.
fn copy_tab(mem: &mut [u8], width: i32, pixmap: &Pixmap) {
    let row = pixmap.width() as usize * 4;
    let stride = width as usize * 4;
    for (y, src) in pixmap.data().chunks_exact(row).enumerate() {
        if let Some(dst) = mem.get_mut(y * stride..y * stride + row) {
            dst.copy_from_slice(src);
        }
    }
}

impl Drop for Decoration {
    fn drop(&mut self) {
        for (_, buffer, size) in self.tabs.drain(..) {
            keep_spare(size, buffer);
        }
    }
}

/// Logical extra size the decoration adds around the client's geometry.
pub fn extra_size() -> Size<i32, Logical> {
    (2 * BORDER, TAB_HEIGHT + 2 * BORDER).into()
}

/// Where the client's geometry sits inside the decorated element.
pub fn content_offset() -> Point<i32, Logical> {
    (BORDER, TAB_HEIGHT + BORDER).into()
}

impl Default for Decoration {
    fn default() -> Self {
        Decoration {
            enabled: false,
            bundle: None,
            focused: false,
            tab_offset: 0,
            hover: Part::None,
            pressed: Part::None,
            pointer: Point::default(),
            last_press: None,
            rolled: false,
            zoomless: false,
            fixed: false,
            behind: false,
            fronted: false,
            tab_width: None,
            group: None,
            docked: false,
            docked_since: None,
            fronting: None,
            target: false,
            title_width: None,
            strip: None,
            mark: Default::default(),
            requested_mark: None,
            tabs: Vec::new(),
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            asked: Vec::new(),
            frame_ids: (0..16).map(|_| Id::new()).collect(),
            frame_commit: CommitCounter::default(),
            frame_key: None,
            dot: false,
            locked: false,
            dot_look: None,
        }
    }
}

/// Tab placement for a window whose content is `content` wide.
#[derive(Debug, Clone, Copy)]
pub struct TabLayout {
    pub x: i32,
    pub width: i32,
    /// It has a zoom box at its right (not in Focus: `Decoration::zoomless`).
    pub zoom: bool,
    /// It has the red dot beside its title (`Decoration::dot`).
    pub dot: bool,
    /// It is locked into an auto-tiling slot (`Decoration::locked`).
    pub locked: bool,
}

/// What a tab holds beside its title: the close box and its gap at the
/// left, and at the right the zoom box and its gap, or, with no zoom
/// box, the tab's own edge as far from the title; plus the padlock glyph
/// and red dot when present.
fn beside_title(zoom: bool, dot: bool, locked: bool) -> i32 {
    (BOX_INSET + BOX_SIZE + TITLE_GAP) + if zoom { BOX_INSET + BOX_SIZE + TITLE_GAP } else { BOX_INSET + TITLE_GAP } + if dot { DOT + DOT_GAP } else { 0 } + if locked { LOCK_W + LOCK_GAP } else { 0 }
}

impl TabLayout {
    pub fn rect(&self) -> Rectangle<i32, Logical> {
        Rectangle::new((self.x, 0).into(), (self.width, TAB_HEIGHT).into())
    }
    pub fn close_rect(&self) -> Rectangle<i32, Logical> {
        Rectangle::new((self.x + BOX_INSET, (TAB_HEIGHT - BOX_SIZE) / 2).into(), (BOX_SIZE, BOX_SIZE).into())
    }
    pub fn zoom_rect(&self) -> Rectangle<i32, Logical> {
        Rectangle::new((self.x + self.width - BOX_INSET - BOX_SIZE, (TAB_HEIGHT - BOX_SIZE) / 2).into(), (BOX_SIZE, BOX_SIZE).into())
    }
    /// Room for the title between the boxes (to the tab's edge, with no
    /// zoom box), and the red dot / lock glyph beside it.
    pub fn title_space(&self) -> i32 {
        self.width - beside_title(self.zoom, self.dot, self.locked)
    }

    /// Where the title starts, from the tab's left (past the red dot,
    /// where it's on the left).
    pub fn title_x(&self) -> i32 {
        BOX_INSET + BOX_SIZE + TITLE_GAP + if self.dot && dot_left() { DOT + DOT_GAP } else { 0 }
    }

    /// Where the red dot is (element-local), with one: by the close box
    /// before the title, or left of the lock glyph / zoom box after it.
    pub fn dot_rect(&self) -> Rectangle<i32, Logical> {
        let right_reserve = if self.zoom { BOX_INSET + BOX_SIZE + TITLE_GAP } else { BOX_INSET + TITLE_GAP } + if self.locked { LOCK_W + LOCK_GAP } else { 0 };
        let x = if dot_left() { self.x + BOX_INSET + BOX_SIZE + TITLE_GAP } else { self.x + self.width - right_reserve - DOT };
        Rectangle::new((x, (TAB_HEIGHT - DOT) / 2).into(), (DOT, DOT).into())
    }
}

/// The most characters of a title a tab shows (Preferences ▸ Appearance).
static TITLE_CHARS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(100);

pub fn set_title_chars(n: u32) {
    TITLE_CHARS.store(n.max(1) as usize, std::sync::atomic::Ordering::Relaxed);
}

/// `title` cut to the most a tab shows, with an ellipsis if it was cut.
fn cut(title: &str) -> std::borrow::Cow<'_, str> {
    cut_to(title, TITLE_CHARS.load(std::sync::atomic::Ordering::Relaxed))
}

/// `title` cut to `max` characters, with an ellipsis if it was cut. (Its
/// test gives its own `max`: setting the tabs' own for it raced the other
/// tests' titles: Astra's review, 2026-11-28.)
fn cut_to(title: &str, max: usize) -> std::borrow::Cow<'_, str> {
    if title.len() <= max {
        return title.into();
    }
    match title.grapheme_indices(true).nth(max) {
        Some(_) => {
            let end = title.grapheme_indices(true).nth(max.saturating_sub(1)).map_or(title.len(), |(i, _)| i);
            format!("{}…", title[..end].trim_end()).into()
        }
        None => title.into(),
    }
}

impl Decoration {
    fn tab_title(&self, title: &str) -> Title {
        if self.tab_width.is_some()
            && let Some((strip, i)) = &self.strip
            && strip[*i].name == title
        {
            return Title::Grouped(strip[*i].clone(), TITLE_CHARS.load(Ordering::Relaxed));
        }
        Title::Single(cut(title).into_owned())
    }

    pub(crate) fn clear_mark(&mut self) {
        self.requested_mark = None;
        self.mark = Default::default();
    }

    fn title_width(&mut self, title: &str) -> i32 {
        let limit = TITLE_CHARS.load(Ordering::Relaxed);
        match &self.title_width {
            Some((t, cap, w)) if *cap == limit && t == title => *w,
            _ => {
                let w = text::measure(&cut_to(title, limit), fonts::TAB_SIZE, true).ceil() as i32;
                self.title_width = Some((title.to_owned(), limit, w));
                w
            }
        }
    }

    /// Whether its tab has a zoom box: not in Focus (`zoomless`), nor on a
    /// window of one size (`fixed`).
    pub fn zoomable(&self) -> bool {
        !self.zoomless && !self.fixed
    }

    /// How wide a tab wants to be for `title`: room for it all, up to
    /// `MAX_TAB_WIDTH`.
    pub fn wanted_tab_width(&mut self, title: &str) -> i32 {
        (beside_title(self.zoomable(), self.dot, self.locked) + self.title_width(title) + self.mark.width()).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
    }

    pub fn tab_layout(&mut self, title: &str, content: Size<i32, Logical>) -> TabLayout {
        let frame_w = content.w + 2 * BORDER;
        let wanted = match self.tab_width {
            Some(w) => w,
            None => self.wanted_tab_width(title),
        };
        // Docked: its place among another frame's tabs, wherever that is.
        if self.docked {
            return TabLayout { x: self.tab_offset.max(0), width: wanted.max(1), zoom: self.zoomable(), dot: self.dot, locked: self.locked };
        }
        let width = wanted.min(frame_w).max(1);
        let x = self.tab_offset.clamp(0, (frame_w - width).max(0));
        TabLayout { x, width, zoom: self.zoomable(), dot: self.dot, locked: self.locked }
    }

    /// Where the tab's title is (element-local), if the tab cuts it short
    /// (more than a tab shows, or wider than its room): for its tip
    /// (`tabtip`).
    pub fn cut_title(&mut self, title: &str, content: Size<i32, Logical>) -> Option<Rectangle<i32, Logical>> {
        let tab = self.tab_layout(title, content);
        let space = tab.title_space();
        let cut_short = cut(title).len() != title.len() || self.title_width(title) + self.mark.width() > space;
        (cut_short && space > 4).then(|| Rectangle::new((tab.x + tab.title_x(), 0).into(), (space, TAB_HEIGHT).into()))
    }

    /// Classify an element-local point.
    pub fn hit(&mut self, title: &str, content: Size<i32, Logical>, p: Point<f64, Logical>) -> Part {
        let tab = self.tab_layout(title, content);
        let (w, h) = (content.w + 2 * BORDER, content.h + TAB_HEIGHT + 2 * BORDER);
        let contains = |r: Rectangle<i32, Logical>| r.to_f64().contains(p);
        if (self.rolled || self.behind || self.docked) && p.y >= TAB_HEIGHT as f64 {
            return Part::None;
        }
        if p.y < TAB_HEIGHT as f64 {
            if let Some(slot) = &self.bundle {
                if !self.behind && !self.docked && p.y >= 0. && p.x >= 0. && p.x < slot.face.width as f64 {
                    return Part::Bundle;
                }
                if slot.hidden {
                    return Part::None;
                }
            }
            if !contains(tab.rect()) {
                return Part::None;
            }
            // Generous hit boxes: the full tab height around each box.
            let grow = |r: Rectangle<i32, Logical>| Rectangle::<i32, Logical>::new((r.loc.x - 2, 0).into(), (r.size.w + 4, TAB_HEIGHT).into());
            if contains(grow(tab.close_rect())) {
                return Part::Close;
            }
            if tab.zoom && contains(grow(tab.zoom_rect())) {
                return Part::Zoom;
            }
            return Part::Tab;
        }
        let (x, y) = (p.x, p.y - TAB_HEIGHT as f64);
        let (fw, fh) = (w as f64, (h - TAB_HEIGHT) as f64);
        if x < 0.0 || y < 0.0 || x >= fw || y >= fh {
            return Part::None;
        }
        let b = BORDER as f64;
        let c = CORNER as f64;
        let (left, right) = (x < b, x >= fw - b);
        let (top, bottom) = (y < b, y >= fh - b);
        if !(left || right || top || bottom) {
            if self.bundle.as_ref().is_some_and(|slot| slot.panel) {
                return Part::Panel;
            }
            return Part::None;
        }
        let mut edges = ResizeEdge::NONE;
        if left {
            edges |= ResizeEdge::LEFT;
        }
        if right {
            edges |= ResizeEdge::RIGHT;
        }
        if top {
            edges |= ResizeEdge::TOP;
        }
        if bottom {
            edges |= ResizeEdge::BOTTOM;
        }
        // Corners extend CORNER pixels along each edge.
        if left || right {
            if y < c {
                edges |= ResizeEdge::TOP;
            } else if y >= fh - c {
                edges |= ResizeEdge::BOTTOM;
            }
        }
        if top || bottom {
            if x < c {
                edges |= ResizeEdge::LEFT;
            } else if x >= fw - c {
                edges |= ResizeEdge::RIGHT;
            }
        }
        Part::Frame(edges)
    }

    /// Whether `p` is on the tab or the frame (not the content).
    pub fn is_on_decoration(&mut self, title: &str, content: Size<i32, Logical>, p: Point<f64, Logical>) -> bool {
        self.hit(title, content, p) != Part::None
    }

    /// Render elements for the tab and frame, front-most first.
    /// Its outline in device pixels from `location`, as `render_elements`
    /// draws it: the frame's outer rectangle, and its tab's left and right
    /// (from the frame's left) and height (`shell::glow`).
    pub fn outline(&mut self, title: &str, content: Size<i32, Logical>, location: Point<i32, Physical>, scale: Scale<f64>) -> (Rectangle<i32, Physical>, (i32, i32, i32)) {
        let s = scale.x;
        let px = |l: i32| (l as f64 * s).round() as i32;
        let tab = self.tab_layout(title, content);
        let border = px(BORDER);
        let frame_top = px(TAB_HEIGHT + BORDER) - border;
        let content_px = Size::<i32, Physical>::from(((content.w as f64 * s).round() as i32, (content.h as f64 * s).round() as i32));
        let frame_w = content.w + 2 * BORDER;
        let frame_right = border + content_px.w + border;
        let tx = |l: i32| if l >= frame_w { frame_right + px(l) - px(frame_w) } else { px(l) };
        let frame = Rectangle::new((location.x, location.y + frame_top).into(), (content_px.w + 2 * border, content_px.h + 2 * border).into());
        (frame, (tx(tab.x), tx(tab.x + tab.width), frame_top))
    }

    /// A look drawn (`pixmap`, for `key`) kept, the latest: in a buffer
    /// of its size already made, if any (the oldest look kept, or a
    /// spare), its texture written again rather than one made
    /// (`SPARE_TABS`).
    fn keep_look(&mut self, key: TabKey, pixmap: &Pixmap) {
        let bsize = tab_buffer_size(key.phys);
        let oldest = (self.tabs.len() >= TAB_LOOKS && self.tabs.last().is_some_and(|t| t.2 == bsize)).then(|| self.tabs.pop()).flatten().map(|t| t.1);
        let buffer = match oldest.or_else(|| spare_tab(bsize)) {
            Some(mut buffer) => {
                let _ = buffer.render().draw(|mem| {
                    copy_tab(mem, bsize.0, pixmap);
                    // (Whole: see `tab_buffer_size`.)
                    Ok::<_, ()>(vec![Rectangle::from_size(bsize.into())])
                });
                buffer
            }
            None => {
                let mut mem = vec![0u8; bsize.0 as usize * bsize.1 as usize * 4];
                copy_tab(&mut mem, bsize.0, pixmap);
                let size: Size<i32, Buffer> = bsize.into();
                MemoryRenderBuffer::from_slice(&mem, Fourcc::Abgr8888, size, 1, Transform::Normal, Some(vec![Rectangle::from_size(size)]))
            }
        };
        self.tabs.insert(0, (key, buffer, bsize));
        while self.tabs.len() > TAB_LOOKS {
            let (_, buffer, size) = self.tabs.pop().expect("a look");
            keep_spare(size, buffer);
        }
    }

    pub fn render_elements<R>(
        &mut self,
        renderer: &mut R,
        title: &str,
        content: Size<i32, Logical>,
        location: Point<i32, Physical>,
        scale: Scale<f64>,
        alpha: f32,
    ) -> (Vec<TabImage<R>>, Vec<SolidColorRenderElement>, Option<TabImage<R>>)
    where
        R: Renderer + ImportMem,
        R::TextureId: Send + Clone + 'static,
    {
        let palette = theme::palette();
        let generation = theme::generation();
        let s = scale.x;
        let px = |l: i32| (l as f64 * s).round() as i32;
        let tab = self.tab_layout(title, content);

        // Where things land, in device pixels from `location`. The content
        // is where `client_render_offset` puts it, as big as its buffer;
        // the frame is a border's width around it on every side (so it can
        // reach a pixel past `px` of its logical right and bottom), and the
        // tab sits on it.
        let border = px(BORDER);
        let content_at = Point::<i32, Physical>::from((border, px(TAB_HEIGHT + BORDER)));
        let content_px = Size::<i32, Physical>::from(((content.w as f64 * s).round() as i32, (content.h as f64 * s).round() as i32));
        let frame_top = content_at.y - border;
        let frame_w = content.w + 2 * BORDER;
        let frame_right = content_at.x + content_px.w + border;
        // Along the top: past the frame's right edge, as far past where it
        // is drawn, so a tab ending there ends on it.
        let tx = |l: i32| if l >= frame_w { frame_right + px(l) - px(frame_w) } else { px(l) };

        let mut tabs = Vec::new();
        let mut tip = None;
        if !self.bundle.as_ref().is_some_and(|slot| slot.hidden) {
            // Tab: rendered to a pixmap at the exact device size it covers.
            let phys = (tx(tab.x + tab.width) - tx(tab.x), frame_top);
            let key = TabKey {
                mark: self.mark.clone(),
                title: self.tab_title(title),
                focused: self.focused && !self.bundle.as_ref().is_some_and(|s| s.panel),
                hover: self.hover,
                pressed: self.pressed,
                width: tab.width,
                phys,
                generation,
                target: self.target,
                closed: self.rolled,
                zoom: tab.zoom,
                dot: tab.dot,
                locked: tab.locked,
            };
            warm_tabs(renderer, phys.1);
            // A look drawn before, or done by the worker, is shown at once; a
            // new one is asked of the worker, and the latest look of the same
            // scale shows meanwhile. Where there's none of this scale (the
            // window's first frame, or its first on a display of another
            // scale), it's drawn here: there is nothing to show meanwhile.
            //
            // What the worker finished is kept whichever display this frame is
            // for: a frame is drawn for one display at a time, and a look done
            // for the other was dropped here, never asked for again (it was
            // still "the one asked for"), and the other display kept the
            // stand-in.
            let done: Vec<(TabKey, Pixmap)> = {
                let mut done = tab_worker().done.lock().unwrap();
                let mut mine = Vec::new();
                let mut i = 0;
                while i < done.len() {
                    if done[i].0 == self.id {
                        let (_, look, pixmap) = done.remove(i);
                        mine.push((look, pixmap));
                    } else {
                        i += 1;
                    }
                }
                mine
            };
            for (look, pixmap) in done {
                // (One no longer asked for was overtaken: let go.)
                if let Some(i) = self.asked.iter().position(|k| *k == look) {
                    self.asked.remove(i);
                    self.keep_look(look, &pixmap);
                }
            }
            if let Some(i) = self.tabs.iter().position(|(k, ..)| *k == key) {
                let looked = self.tabs.remove(i);
                self.tabs.insert(0, looked);
            } else if phys.0 > 0 && phys.1 > 0 {
                if self.tabs.iter().any(|(k, ..)| k.same_scale(&key)) {
                    if !self.asked.contains(&key) {
                        self.asked.retain(|k| !k.same_scale(&key));
                        self.asked.push(key.clone());
                        let _ = tab_worker().jobs.lock().unwrap().send((self.id, key.clone(), tab, s, palette.clone()));
                    }
                } else {
                    self.asked.retain(|k| !k.same_scale(&key));
                    let pixmap = draw_tab(&palette, &key, &tab, s);
                    self.keep_look(key.clone(), &pixmap);
                }
            }
            if let Some((shown, buffer, _)) = look_for(self.tabs.iter().map(|(k, ..)| k), &key).and_then(|i| self.tabs.get(i)) {
                let at = location + Point::<i32, Physical>::from((tx(tab.x), 0));
                let rect = Rectangle::new(at, shown.phys.into());
                let (t, used) = (std::time::Instant::now(), crate::render::ThreadUse::now());
                tabs.extend(crate::render::exact(renderer, rect, buffer, shown.phys, Some(alpha), Kind::Unspecified));
                if t.elapsed() > Duration::from_millis(2) {
                    let used = crate::render::ThreadUse::now().since(&used);
                    tracing::info!("slow tab: {:.1} ms putting its {}×{} look on the GPU; {used}", t.elapsed().as_secs_f64() * 1e3, shown.phys.0, shown.phys.1);
                }
            }
        }

        // Frame: concentric bands out from the content (an outline, the
        // bevel's light, the flat middle and the bevel's shadow, BeOS's five
        // lines), each drawn as four rects.
        let fkey = (self.focused, generation, self.target);
        if self.frame_key != Some(fkey) {
            self.frame_key = Some(fkey);
            self.frame_commit.increment();
        }
        let f = if self.focused { &palette.frame_focused } else { &palette.frame_unfocused };
        // A group a tab is held over: its outer lines in the focus blue,
        // as its tabs' outlines are.
        let lit = [palette.keyboard_navigation, palette.keyboard_navigation, f[2], f[3], f[4], f[5]];
        let f = if self.target { &lit } else { f };
        let (outline, bevel) = lines(s);
        let rings = [(outline, f[0], f[0]), (bevel, f[1], f[4]), (border - outline - 2 * bevel, f[2], f[2]), (bevel, f[4], f[1])];
        let (x0, y0) = (location.x + content_at.x - border, location.y + frame_top);
        let (mut l, mut t, mut r, mut b) = (x0, y0, x0 + content_px.w + 2 * border, y0 + content_px.h + 2 * border);
        let rect = |l: i32, t: i32, r: i32, b: i32| -> Rectangle<i32, Physical> { Rectangle::new((l, t).into(), (r - l, b - t).into()) };
        let mut frame = Vec::with_capacity(16);
        for (i, (n, tl, br)) in rings.into_iter().enumerate() {
            if n <= 0 {
                continue;
            }
            let sides = [
                (rect(l, t, r, t + n), tl),         // top
                (rect(l, t + n, l + n, b), tl),     // left
                (rect(r - n, t + n, r, b), br),     // right
                (rect(l + n, b - n, r - n, b), br), // bottom
            ];
            for (j, (geo, color)) in sides.into_iter().enumerate() {
                if geo.size.w <= 0 || geo.size.h <= 0 {
                    continue;
                }
                let c = theme::to_f32(color);
                frame.push(SolidColorRenderElement::new(self.frame_ids[i * 4 + j].clone(), geo, self.frame_commit, [c[0] * alpha, c[1] * alpha, c[2] * alpha, c[3] * alpha], Kind::Unspecified));
            }
            (l, t, r, b) = (l + n, t + n, r - n, b - n);
        }
        if let Some(slot) = &self.bundle
            && !self.behind
            && !self.docked
        {
            if !self.rolled
                && self.pressed == Part::None
                && let Some((at, (buffer, size))) = slot.face.tip(location, self.focused && slot.panel)
            {
                tip = crate::render::exact(renderer, Rectangle::new(at, size), &buffer, (size.w, size.h), Some(alpha), Kind::Unspecified);
            }
            if let Some((buffer, size)) = slot.face.tab(self.focused && slot.panel)
                && size.h == frame_top
                && size.w == tx(slot.face.width)
            {
                tabs.extend(crate::render::exact(renderer, Rectangle::new(location, size), &buffer, (size.w, size.h), Some(alpha), Kind::Unspecified));
            }
            if slot.panel && !self.rolled {
                let rect = Rectangle::new(location + content_at, content_px);
                if let Some((buffer, size)) = slot.face.body().filter(|(_, size)| *size == content_px) {
                    tabs.extend(crate::render::exact(renderer, rect, &buffer, (size.w, size.h), Some(alpha), Kind::Unspecified));
                } else {
                    // Cover the client even on the first frame, before the painter answers.
                    let colour = theme::to_f32(palette.panel_background).map(|v| v * alpha);
                    frame.push(SolidColorRenderElement::new(slot.face.backdrop.clone(), rect, self.frame_commit, colour, Kind::Unspecified));
                }
            }
        }
        (tabs, frame, tip)
    }
}

impl Decoration {
    /// The red dot on the tab (`dot`), `alpha` as strong (fading): a
    /// circle in the look's unread red drawn once for its device size, one
    /// texture pixel to a device pixel, over the tab where `dot_rect` says.
    pub fn dot_elements<R>(
        &mut self,
        renderer: &mut R,
        title: &str,
        content: Size<i32, Logical>,
        location: Point<i32, Physical>,
        scale: Scale<f64>,
        alpha: f32,
    ) -> Vec<Exact<MemoryRenderBufferRenderElement<R>>>
    where
        R: Renderer + ImportMem,
        R::TextureId: Send + Clone + 'static,
    {
        let tab = self.tab_layout(title, content);
        if !tab.dot || alpha <= 0.0 || tab.title_space() < 0 {
            return Vec::new();
        }
        let s = scale.x;
        let r = tab.dot_rect();
        // On device pixels: its left and top rounded, its size the dot's
        // rounded (even, so it's centred on the boxes' middle at every
        // scale).
        let d = ((DOT as f64 * s).round() as i32).max(2);
        let centre_y = (TAB_HEIGHT as f64 * s / 2.0).round() as i32;
        let x = (r.loc.x as f64 * s).round() as i32;
        let at = location + Point::<i32, Physical>::from((x, centre_y - d / 2));
        let color = theme::palette().unread;
        let key = (d, color);
        if self.dot_look.as_ref().is_none_or(|(k, _)| *k != key) {
            self.dot_look = Some((key, dot_buffer(d, color)));
        }
        let Some((_, buffer)) = &self.dot_look else { return Vec::new() };
        crate::render::exact(renderer, Rectangle::new(at, (d, d).into()), buffer, (d, d), Some(alpha), Kind::Unspecified).into_iter().collect()
    }
}

/// A disc `d` device pixels across in `color` (premultiplied `Abgr8888`),
/// its edge antialiased by coverage.
fn dot_buffer(d: i32, color: Rgba) -> MemoryRenderBuffer {
    let mut data = Vec::with_capacity((d * d * 4) as usize);
    let (c, radius) = (d as f32 / 2.0, d as f32 / 2.0);
    for y in 0..d {
        for x in 0..d {
            // Coverage, 4 × 4 samples a pixel.
            let mut n = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let (px, py) = (x as f32 + (sx as f32 + 0.5) / 4.0 - c, y as f32 + (sy as f32 + 0.5) / 4.0 - c);
                    if px * px + py * py <= radius * radius {
                        n += 1;
                    }
                }
            }
            let a = n as f32 / 16.0 * color[3] as f32 / 255.0;
            data.extend_from_slice(&[(color[0] as f32 * a).round() as u8, (color[1] as f32 * a).round() as u8, (color[2] as f32 * a).round() as u8, (255.0 * a).round() as u8]);
        }
    }
    let size: Size<i32, Buffer> = (d, d).into();
    MemoryRenderBuffer::from_slice(&data, Fourcc::Abgr8888, size, 1, Transform::Normal, None)
}

fn sk(c: Rgba) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// Pixel-snapped closed padlock glyph inside `(x, y, w, h)` in device pixels.
/// Keeps body width, shackle width, and keyhole cutout parity-aligned so the
/// glyph is dead-center at 1×, 1.25×, 1.5×, 1.75×, and 2×, and ensures the
/// body is always at least as tall as the shackle even at compact 1× sizes.
pub(crate) fn draw_lock_glyph(pixmap: &mut Pixmap, x: i32, y: i32, w: i32, h: i32, stroke: i32, ink: Rgba, cutout: Rgba) {
    let t = stroke.max(1);
    let kw = if t == 1 { 1 } else { t.min(2) };
    let mut bw = w.max(5 * t);
    // Keep body width parity aligned with keyhole width (`kw`) at every scale
    // (odd at 1×/1.25× for a 1 px keyhole, even at 1.5×/1.75×/2× for a 2 px keyhole).
    if bw % 2 != kw % 2 && bw > 5 * t {
        bw -= 1;
    }
    let bx = x + (w - bw) / 2;
    let bh_raw = ((h * 5 + 4) / 9).max((h + 1) / 2).max(3 * t);
    let sh = (h - bh_raw).max(2 * t);
    let bh = (h - sh).max(3 * t);
    // Match shackle width parity with body width so legs sit symmetrically.
    let mut sw = ((bw * 5) / 7).max(3 * t);
    if sw % 2 != bw % 2 {
        sw = (sw - 1).max(3 * t);
    }
    let sx = bx + (bw - sw) / 2;
    let by = y + sh;
    // Shackle arch (top bar + left/right legs).
    fill(pixmap, sx, y, sw, t, ink);
    fill(pixmap, sx, y + t, t, sh - t, ink);
    fill(pixmap, sx + sw - t, y + t, t, sh - t, ink);
    // Solid body.
    fill(pixmap, bx, by, bw, bh, ink);
    // Centered keyhole cutout when body is large enough.
    if bw >= 5 * t && bh >= 3 * t {
        let kh = ((bh * 2) / 5).clamp(t.min(2), (bh - 2 * t).max(1));
        let kx = bx + (bw - kw) / 2;
        let ky = by + (bh - kh) / 2;
        fill(pixmap, kx, ky, kw, kh, cutout);
    }
}

/// Pixel-snapped open padlock glyph inside `(x, y, w, h)` in device pixels:
/// same integer body + keyhole, with the shackle lifted and unlatched on the
/// right with an unmistakable gap of at least `t` (1 pt) above the body.
pub(crate) fn draw_open_lock_glyph(pixmap: &mut Pixmap, x: i32, y: i32, w: i32, h: i32, stroke: i32, ink: Rgba, cutout: Rgba) {
    let t = stroke.max(1);
    let kw = if t == 1 { 1 } else { t.min(2) };
    let mut bw = w.max(5 * t);
    if bw % 2 != kw % 2 && bw > 5 * t {
        bw -= 1;
    }
    let bx = x + (w - bw) / 2;
    let bh_raw = ((h * 5 + 4) / 9).max((h + 1) / 2).max(3 * t);
    let sh = (h - bh_raw).max(2 * t);
    let bh = (h - sh).max(3 * t);
    let mut sw = ((bw * 5) / 7).max(3 * t);
    if sw % 2 != bw % 2 {
        sw = (sw - 1).max(3 * t);
    }
    let sx = bx + (bw - sw) / 2;
    let by = y + sh;
    // Open shackle: left leg meets body, right leg stops short leaving a clear
    // open gap of at least `t` (1 pt) above the body — never collapsing to closed.
    let open_gap = (((sh - t) * 3) / 4).max(t);
    let right_leg = (sh - t - open_gap).max(0);
    fill(pixmap, sx, y, sw, t, ink);
    fill(pixmap, sx, y + t, t, sh - t, ink);
    if right_leg > 0 {
        fill(pixmap, sx + sw - t, y + t, t, right_leg, ink);
    }
    // Solid body.
    fill(pixmap, bx, by, bw, bh, ink);
    if bw >= 5 * t && bh >= 3 * t {
        let kh = ((bh * 2) / 5).clamp(t.min(2), (bh - 2 * t).max(1));
        let kx = bx + (bw - kw) / 2;
        let ky = by + (bh - kh) / 2;
        fill(pixmap, kx, ky, kw, kh, cutout);
    }
}

pub(crate) fn fill(pixmap: &mut Pixmap, x: i32, y: i32, w: i32, h: i32, c: Rgba) {
    if let Some(r) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) {
        let mut paint = Paint::default();
        paint.set_color(sk(c));
        paint.anti_alias = false;
        pixmap.fill_rect(r, &paint, SkTransform::identity(), None);
    }
}

/// A BeOS "blended" box: diagonal gradient with a dark outline.
#[allow(clippy::too_many_arguments)]
fn blended_box(pixmap: &mut Pixmap, x: i32, y: i32, size: i32, u: i32, from: Rgba, to: Rgba, outline: Rgba) {
    fill(pixmap, x, y, size, size, outline);
    let (ix, iy, is) = (x + u, y + u, size - 2 * u);
    if is <= 0 {
        return;
    }
    let Some(r) = Rect::from_xywh(ix as f32, iy as f32, is as f32, is as f32) else {
        return;
    };
    let shader = LinearGradient::new(
        tiny_skia::Point::from_xy(ix as f32, iy as f32),
        tiny_skia::Point::from_xy((ix + is) as f32, (iy + is) as f32),
        vec![GradientStop::new(0.0, sk(from)), GradientStop::new(1.0, sk(to))],
        SpreadMode::Pad,
        SkTransform::identity(),
    )
    .unwrap_or(Shader::SolidColor(sk(from)));
    let paint = Paint { shader, anti_alias: false, ..Default::default() };
    pixmap.fill_rect(r, &paint, SkTransform::identity(), None);
}

/// The decoration's lines in device pixels at scale `s`, the same on
/// every side: an outline is a hairline, whole pixels and never more than
/// a point (as the kit's, `style::line_pixels`), and a bevel's light or
/// shadow is its point rounded. The frame's flat middle takes the rest of
/// the border, so at 1.5× it is 1, 2, 3 and 2 pixels (not the 2, 1, 2, 1, 2
/// that rounding each logical line from the window's corner gave, and
/// mirrored differently on the far side).
pub fn lines(s: f64) -> (i32, i32) {
    ((s.floor() as i32).max(1), (s.round() as i32).max(1))
}

/// A bundle tab has the same outline and bevel as a window tab.
pub(super) fn tab_face(palette: &Palette, (w, h): (i32, i32), s: f64, focused: bool, target: bool, closed: bool) -> (Pixmap, Rgba, Rgba, Rgba, Rgba) {
    let mut pixmap = Pixmap::new(w as u32, h as u32).expect("tab pixmap");
    let (hair, bevel) = lines(s);

    let (base, light, shadow, text_color) = if focused {
        (palette.tab_focused, palette.tab_focused_light, palette.tab_focused_shadow, palette.tab_text_focused)
    } else {
        (palette.tab_unfocused, palette.tab_unfocused_light, palette.tab_unfocused_shadow, palette.tab_text_unfocused)
    };
    let outline = if focused { palette.frame_focused[0] } else { palette.frame_unfocused[0] };
    // Where a dragged tab would go: tinted, and outlined twice as thick
    // in the focus blue (`Decoration::target`).
    // As thick as the frame's lit outline and light under it.
    let nav = palette.keyboard_navigation;
    let (base, outline, line) = if target { (mix(base, nav, 0.18), nav, hair + bevel) } else { (base, outline, hair) };

    fill(&mut pixmap, 0, 0, w, h, base);
    // Outline on three sides; the frame's top line closes the bottom, or
    // rolled up, with no frame under it, the tab's own (Ben, 2026-11-13:
    // "just the tab itself but it just needs a bottom border").
    let foot = if closed { line } else { 0 };
    fill(&mut pixmap, 0, 0, w, line, outline);
    fill(&mut pixmap, 0, 0, line, h, outline);
    fill(&mut pixmap, w - line, 0, line, h, outline);
    fill(&mut pixmap, 0, h - foot, w, foot, outline);
    // Bevel, inside it: light along the top and left, shadow along the
    // right (and the bottom, closed), as a raised box's.
    fill(&mut pixmap, line, line, w - 2 * line, bevel, light);
    fill(&mut pixmap, line, line, bevel, h - line - foot, light);
    fill(&mut pixmap, w - line - bevel, line, bevel, h - line - foot, shadow);
    if closed {
        fill(&mut pixmap, line + bevel, h - foot - bevel, w - 2 * line - bevel, bevel, shadow);
    }

    (pixmap, base, light, shadow, text_color)
}

fn draw_tab(palette: &Palette, key: &TabKey, tab: &TabLayout, s: f64) -> Pixmap {
    let w = key.phys.0;
    let (mut pixmap, base, light, shadow, text_color) = tab_face(palette, key.phys, s, key.focused, key.target, key.closed);
    let px = |l: i32| (l as f64 * s).round() as i32;
    let (hair, _) = lines(s);

    // The boxes: the close box from the left edge, the zoom box from the
    // right, the same size and as far in.
    let size = px(BOX_SIZE);
    let top = px(tab.close_rect().loc.y);
    let inset = px(BOX_INSET);
    let box_colors = |part: Part| {
        let (mut from, mut to) = (mix(light, [255, 255, 255, 255], 0.5), mix(base, shadow, 0.6));
        if key.pressed == part && key.hover == part {
            std::mem::swap(&mut from, &mut to);
        } else if key.hover == part && key.pressed == Part::None {
            from = [255, 255, 255, 255];
            to = mix(base, shadow, 0.3);
        }
        (from, to)
    };
    let box_outline = mix(shadow, [0, 0, 0, 255], 0.35);

    // Close box.
    let (from, to) = box_colors(Part::Close);
    blended_box(&mut pixmap, inset, top, size, hair, from, to, box_outline);

    // Zoom box: a small square overlapping a larger one behind it. (None
    // in Focus, where every window is zoomed already: the title has its
    // room.)
    if tab.zoom {
        let (zx, zy, zs) = (w - inset - size, top, size);
        let (from, to) = box_colors(Part::Zoom);
        let big = (zs as f64 * 0.69).round() as i32;
        let small = (zs as f64 * 0.54).round() as i32;
        blended_box(&mut pixmap, zx + zs - big, zy + zs - big, big, hair, from, to, box_outline);
        blended_box(&mut pixmap, zx, zy, small, hair, from, to, box_outline);
    }

    // Title (drawn first so we know exact hinted device-pixel extent at every scale).
    let space = tab.title_space();
    let mut rendered_title_end: Option<i32> = None;
    if space > 4 {
        let centre = top as f32 + px(BOX_SIZE) as f32 / 2.0;
        let advance = if space >= 13 { key.mark.draw(&mut pixmap, px(tab.title_x()), centre, s, text_color) } else { 0 };
        let font_px = fonts::TAB_SIZE * s as f32;
        let title = match &key.title {
            Title::Single(name) => text::ellipsize(name, fonts::TAB_SIZE, true, (space as f32 - advance as f32 / s as f32).max(0.)),
            Title::Grouped(name, limit) => {
                let pixels = px(tab.title_x() + space) - px(tab.title_x()) - advance;
                name.label(Space { pixels, font: font_px, limit: *limit, generation: key.generation })
            }
        };
        let tx = (px(tab.title_x()) + advance) as f32;
        // Level with the boxes.
        let ty = text::top_for_centre(centre, font_px, true);
        text::draw(&mut pixmap, &title, tx, ty, font_px, true, text_color);
        rendered_title_end = Some(tx as i32 + text::measure(&title, font_px, true).ceil() as i32);
    }

    // Slot-lock padlock glyph: 7:9 portrait proportion (`7×9 px` at 1×, `10×13 px`
    // at 1.5×, `14×18 px` at 2×) so its bottom sits flush on the title baseline
    // and its keyhole is centered at every scale, grouped exactly 4 pt after the
    // rendered title end so it reads as a badge on the title rather than floating.
    if tab.locked {
        let lh = (LOCK_H as f64 * s).floor() as i32;
        let shackle_t = (s.round() as i32).max(1);
        let lw = ((lh as f64 * LOCK_W as f64 / LOCK_H as f64).round() as i32).max(5 * shackle_t);
        let right_edge = if tab.zoom { w - inset - size - px(TITLE_GAP) } else { w - inset - px(TITLE_GAP) };
        let gap_px = (LOCK_GAP as f64 * s).round() as i32;
        let max_lx = if tab.zoom { w - inset - size - px(5) - lw } else { w - inset - px(4) - lw };
        let lx = match rendered_title_end {
            Some(te) => (te + gap_px).min(max_lx),
            None => right_edge - lw,
        };
        let ly = top + (size - lh) / 2;
        let lock_ink = if key.focused { box_outline } else { mix(text_color, base, 0.34) };
        draw_lock_glyph(&mut pixmap, lx, ly, lw, lh, shackle_t, lock_ink, base);
    }
    pixmap
}

impl WindowElement {
    pub fn decoration(&self) -> RefMut<'_, Decoration> {
        self.user_data().insert_if_missing(|| RefCell::new(Decoration::default()));
        self.user_data().get::<RefCell<Decoration>>().unwrap().borrow_mut()
    }

    pub fn set_ssd(&self, ssd: bool) {
        self.decoration().enabled = ssd;
    }

    pub fn has_ssd(&self) -> bool {
        self.decoration().enabled
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    /// In Focus a tab has no zoom box: the title has its room, the tab
    /// is the narrower for it, and where the box was is the tab's.
    #[test]
    fn a_tab_without_its_zoom_box() {
        let mut d = Decoration::default();
        d.enabled = true;
        let content: Size<i32, Logical> = (800, 600).into();
        let with = d.tab_layout("Network", content);
        let at_zoom: Point<f64, Logical> = (f64::from(with.zoom_rect().loc.x + 2), 4.0).into();
        assert!(with.zoom);
        assert_eq!(d.hit("Network", content, at_zoom), Part::Zoom);
        d.zoomless = true;
        let without = d.tab_layout("Network", content);
        assert!(!without.zoom);
        assert_eq!(with.width - without.width, BOX_SIZE, "narrower by the box");
        assert_eq!(without.title_space(), with.title_space(), "the title's room the same in a tab made for it");
        // (A tab of a set width: the box's room is the title's.)
        d.tab_width = Some(with.width);
        let set = d.tab_layout("Network", content);
        assert_eq!(set.title_space() - with.title_space(), BOX_SIZE);
        assert_eq!(d.hit("Network", content, at_zoom), Part::Tab, "no zoom box to press");
        assert_eq!(d.hit("Network", content, (f64::from(set.close_rect().loc.x + 2), 4.0).into()), Part::Close);
    }

    /// A long title (a web page's) doesn't stretch its tab across the
    /// frame: the tab stops at its cap, the title cut short with a tip.
    #[test]
    fn a_long_title_stops_at_the_tabs_cap() {
        let mut d = Decoration::default();
        d.enabled = true;
        let content: Size<i32, Logical> = (1600, 900).into();
        let title = "Amber and Blue, a guide to the walking paths along the river at example.org";
        assert_eq!(d.tab_layout(title, content).width, MAX_TAB_WIDTH);
        assert!(d.cut_title(title, content).is_some(), "its tip shows the whole title");
    }

    /// A window of one size both ways (an alert) has no zoom box on its
    /// tab, whatever Focus says; its close box stays.
    #[test]
    fn a_fixed_windows_tab_has_no_zoom_box() {
        let mut d = Decoration::default();
        d.enabled = true;
        let content: Size<i32, Logical> = (380, 140).into();
        let with = d.tab_layout("Erase the Disk", content);
        let at_zoom: Point<f64, Logical> = (f64::from(with.zoom_rect().loc.x + 2), 4.0).into();
        d.fixed = true;
        assert!(!d.zoomable());
        let without = d.tab_layout("Erase the Disk", content);
        assert!(!without.zoom);
        assert_eq!(with.width - without.width, BOX_SIZE);
        assert_ne!(d.hit("Erase the Disk", content, at_zoom), Part::Zoom, "no zoom box to press");
        assert_eq!(d.hit("Erase the Disk", content, (f64::from(without.close_rect().loc.x + 2), 4.0).into()), Part::Close);
        // (Leaving Focus gives a fixed window no box back.)
        d.zoomless = false;
        assert!(!d.tab_layout("Erase the Disk", content).zoom);
        // One size both ways only: a panel as tall as what it shows, of
        // any width, keeps its box.
        assert!(super::super::one_size((380, 140).into(), (380, 140).into()));
        assert!(!super::super::one_size((380, 140).into(), (0, 140).into()));
        assert!(!super::super::one_size((300, 140).into(), (900, 140).into()));
        assert!(!super::super::one_size((0, 0).into(), (0, 0).into()));
    }

    #[test]
    fn long_titles_are_cut() {
        assert_eq!(cut_to("abcde", 5), "abcde");
        assert_eq!(cut_to("abcdef", 5), "abcd…");
        assert_eq!(cut_to("ab  défg", 5), "ab…");
    }

    /// Rolled up, a tab is closed along its bottom by its own outline and
    /// shadow (Ben, 2026-11-13: "just the tab itself but it just needs a
    /// bottom border"); on its frame, the frame's top line closes it.
    #[test]
    fn a_rolled_up_tab_is_closed_along_its_bottom() {
        let palette = theme::palette();
        for s in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let mut d = Decoration::default();
            let tab = d.tab_layout("Network", (800, 600).into());
            let phys = ((tab.width as f64 * s).round() as i32, (TAB_HEIGHT as f64 * s).round() as i32);
            let key = |closed| TabKey {
                mark: Default::default(),
                title: Title::Single("Network".into()),
                focused: true,
                hover: Part::None,
                pressed: Part::None,
                width: tab.width,
                phys,
                generation: 0,
                target: false,
                closed,
                zoom: tab.zoom,
                dot: false,
                locked: false,
            };
            let (hair, bevel) = lines(s);
            let at = |p: &Pixmap, x: i32, y: i32| {
                let c = p.pixel(x as u32, y as u32).expect("in the tab");
                [c.red(), c.green(), c.blue(), c.alpha()]
            };
            let (closed, open) = (draw_tab(&palette, &key(true), &tab, s), draw_tab(&palette, &key(false), &tab, s));
            let mid = phys.0 / 2;
            // The bottom rows: outline, and the shadow above it, all along.
            for y in phys.1 - hair..phys.1 {
                assert_eq!(at(&closed, mid, y), palette.frame_focused[0], "outline at {s}×, row {y}");
                assert_eq!(at(&closed, hair + bevel, y), palette.frame_focused[0], "outline's left end at {s}×");
            }
            for y in phys.1 - hair - bevel..phys.1 - hair {
                assert_eq!(at(&closed, mid, y), palette.tab_focused_shadow, "shadow at {s}×, row {y}");
            }
            // Open, its bottom is the tab's own colour, the frame's line under it.
            assert_eq!(at(&open, mid, phys.1 - 1), palette.tab_focused, "open at {s}×");
        }
    }

    /// How long tabs take to draw, cold and warm (`cargo test --release
    /// -p app_server tab_timing -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn tab_timing() {
        let palette = theme::palette();
        let t = std::time::Instant::now();
        let w = text::measure("Warm", fonts::TAB_SIZE, true);
        eprintln!("fonts loaded and first measure: {:.1} ms ({w})", t.elapsed().as_secs_f64() * 1e3);
        for (i, title) in ["Untitled 1", "long.txt — StyledEdit", "Notifications", "Untitled 1", "Terminal: ~/src/olo", "Header & Footer"].iter().enumerate() {
            for s in [2.0, 1.5] {
                let mut d = Decoration::default();
                let t = std::time::Instant::now();
                let tab = d.tab_layout(title, (800, 600).into());
                let laid = t.elapsed();
                let key = TabKey {
                    mark: Default::default(),
                    title: Title::Single(title.to_string()),
                    focused: i % 2 == 0,
                    hover: Part::None,
                    pressed: Part::None,
                    width: tab.width,
                    phys: ((tab.width as f64 * s) as i32, (TAB_HEIGHT as f64 * s) as i32),
                    generation: 0,
                    target: false,
                    closed: false,
                    zoom: tab.zoom,
                    dot: false,
                    locked: false,
                };
                let t = std::time::Instant::now();
                let _ = draw_tab(&palette, &key, &tab, s);
                eprintln!("{title:24} at {s}: measured {:.2} ms, drawn {:.2} ms", laid.as_secs_f64() * 1e3, t.elapsed().as_secs_f64() * 1e3);
            }
        }
    }
}

#[cfg(test)]
mod line_tests {
    use super::*;

    /// The frame's bands (outline, light, middle, shadow) in device pixels
    /// at every scale Preferences offers: whole, the same on every side,
    /// the middle never gone, and adding up to the border the content's
    /// offset leaves.
    #[test]
    fn frame_bands_at_every_scale() {
        let bands = |s: f64| {
            let (outline, bevel) = lines(s);
            let border = (BORDER as f64 * s).round() as i32;
            [outline, bevel, border - outline - 2 * bevel, bevel]
        };
        assert_eq!(bands(1.0), [1, 1, 2, 1]);
        assert_eq!(bands(1.25), [1, 1, 3, 1]);
        assert_eq!(bands(1.5), [1, 2, 3, 2]);
        assert_eq!(bands(1.75), [1, 2, 4, 2]);
        assert_eq!(bands(2.0), [2, 2, 4, 2]);
        assert_eq!(bands(2.5), [2, 3, 5, 3]);
        assert_eq!(bands(3.0), [3, 3, 6, 3]);
    }
}

#[cfg(test)]
mod look_tests {
    use super::*;

    fn key(title: &str, focused: bool, phys: (i32, i32)) -> TabKey {
        TabKey {
            mark: Default::default(),
            title: Title::Single(title.into()),
            focused,
            hover: Part::None,
            pressed: Part::None,
            width: phys.0,
            phys,
            generation: 1,
            target: false,
            closed: false,
            zoom: true,
            dot: false,
            locked: false,
        }
    }

    #[test]
    fn grouped_documents_show_their_different_versions() {
        let palette = theme::palette();
        let tab = TabLayout { x: 0, width: 240, zoom: true, dot: false, locked: false };
        let titles = ["Garden planting plan for the spring season 01.txt", "Garden planting plan for the spring season 02.txt"];
        for s in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let phys = ((tab.width as f64 * s).round() as i32, (TAB_HEIGHT as f64 * s).round() as i32);
            let hints = olo_kit_base::names::differences(titles.into_iter());
            let pictures: Vec<_> = titles
                .into_iter()
                .zip(hints)
                .map(|(title, difference)| {
                    let name = Arc::new(GroupTitle { name: title.into(), difference, fit: Default::default() });
                    let k = TabKey { title: Title::Grouped(name, 100), width: tab.width, ..key(title, true, phys) };
                    draw_tab(&palette, &k, &tab, s)
                })
                .collect();
            assert!(pictures[0].data() != pictures[1].data(), "both documents have the same tab at {s}×");
        }
    }

    #[test]
    fn locked_tab_reserves_lock_glyph_space_and_renders_across_scales() {
        let palette = theme::palette();
        let mut unlocked = Decoration::default();
        let mut locked = Decoration::default();
        locked.locked = true;
        let t_u = unlocked.tab_layout("Terminal", (800, 600).into());
        let t_l = locked.tab_layout("Terminal", (800, 600).into());
        assert_eq!(t_l.width - t_u.width, LOCK_W + LOCK_GAP);
        for s in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let phys = ((t_l.width as f64 * s).round() as i32, (TAB_HEIGHT as f64 * s).round() as i32);
            let k = TabKey { locked: true, width: t_l.width, phys, ..key("Terminal", true, phys) };
            let pm = draw_tab(&palette, &k, &t_l, s);
            assert_eq!((pm.width() as i32, pm.height() as i32), phys);
        }
    }

    /// A window on two displays of different scales has a tab drawn for
    /// each. What shows on a display is the look for its scale: the very
    /// one wanted, else the latest drawn for that scale while the new one
    /// is made, and never the other display's (twice the size, or half).
    #[test]
    fn a_tab_shows_at_its_displays_own_scale() {
        // At 2x a tab is 42 pixels high; at 1x, 21.
        let (big, small) = (key("Olo Doctor", true, (240, 42)), key("Olo Doctor", true, (120, 21)));
        // Only the 2x look drawn so far: nothing to show at 1x (it's drawn there and then).
        assert_eq!(look_for([&big].into_iter(), &small), None);
        assert_eq!(look_for([&big].into_iter(), &big), Some(0));
        // Both drawn, the 2x one the latest: each display its own.
        assert_eq!((look_for([&big, &small].into_iter(), &small), look_for([&big, &small].into_iter(), &big)), (Some(1), Some(0)));
        // The window loses the keyboard: until the new looks are drawn, each display shows its own old one.
        let (big_dim, small_dim) = (key("Olo Doctor", false, (240, 42)), key("Olo Doctor", false, (120, 21)));
        assert_eq!((look_for([&big, &small].into_iter(), &small_dim), look_for([&big, &small].into_iter(), &big_dim)), (Some(1), Some(0)));
        // The new look for one display drawn: it shows there, the other keeps its own.
        assert_eq!((look_for([&small_dim, &big, &small].into_iter(), &small_dim), look_for([&small_dim, &big, &small].into_iter(), &big_dim)), (Some(0), Some(1)));
        // A title that changed makes the tab wider: still the same scale's.
        assert_eq!(look_for([&big, &small].into_iter(), &key("Olo Doctor: 2 recommendations", true, (300, 21))), Some(1));
        // The worker keeps one job waiting a scale, not one a window.
        assert!(big.same_scale(&big_dim) && !big.same_scale(&small));
    }
}
