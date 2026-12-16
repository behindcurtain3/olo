//! The overview (⌃↑ on a Mac, `Shortcut::Overview`): every display's workspaces at once, each a
//! pane with its windows spread out so none covers another, all of them
//! live (they go on drawing, those on other workspaces too). Clicking a
//! window, or typing the letter on it, makes it the active window, on its
//! workspace, and leaves; the arrows walk the windows and Return picks
//! one. With Ctrl held, the window picked is made its tiles' main window
//! too (Main and Stack). Esc, its shortcut again or a click on nothing
//! leaves everything as it was.
//!
//! BeOS had nothing like it: its Workspaces applet draws every
//! workspace's windows as outlines, too small to tell apart. This is
//! macOS's Mission Control with every workspace out together, lettered
//! as keyboard hints letter things (`hints.rs`). Windows on the workspace
//! showing glide from where they are into place and back; the rest, the
//! panes and the letters fade in and out.
//!
//! A window dragged onto another pane goes to that workspace (another
//! display's too), and onto the New Workspace pane at the end of each
//! display's, to an empty one there (one more made if every one has
//! windows); the overview stays out, its windows gliding to their new
//! places. A click on New Workspace shows an empty workspace and leaves.
//!
//! The app Overview (⌃↓, `Shortcut::AppOverview`, macOS's App Exposé)
//! is the same overview with only the focused app's windows: on every
//! workspace and display, each in its workspace's pane, lettered and
//! picked as in the full one. Minimized windows stay out of both. Either
//! shortcut puts away whichever overview is out.
//!
//! Agents: `{"type":"overview"}` says what it shows (each window's place
//! and letter, each pane, and the app it is limited to), `{"show":true}`
//! opens it (with `"app"`, that app's windows alone) and `false` leaves
//! it; dragging is the pointer's (`synthetic` down, moves, up).

use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportAll, ImportMem, Renderer,
            element::{
                Kind,
                memory::MemoryRenderBuffer,
                utils::{ConstrainAlign, ConstrainScaleBehavior, constrain_as_render_elements},
            },
        },
    },
    desktop::space::SpaceElement,
    output::Output,
    utils::{Buffer, IsAlive, Logical, Physical, Point, Rectangle, Size, Transform},
};
use tiny_skia::Pixmap;

use crate::{
    render::{CustomRenderElements, OutputRenderElements},
    shell::{WindowElement, WindowRenderElement},
    state::{AnvilState, Backend},
    text, theme,
};

/// How long opening and leaving take.
const OPEN: Duration = Duration::from_millis(220);
const CLOSE: Duration = Duration::from_millis(180);
/// Logical sizes: around the panes, between them, the line naming each
/// above it, and between windows in a pane.
const MARGIN: f64 = 32.0;
const GAP: f64 = 24.0;
const LABEL: f64 = 24.0;
const SPACING: f64 = 16.0;
const FONT: f32 = 12.0;
/// A gap below the ring and room for the chosen name's plate.
const CAPTION: f64 = RING_OUT + crate::tabtip::GAP + crate::tabtip::PLATE_H;
/// How far in from a window's corner its letter sits.
const LETTER_IN: f64 = 6.0;
/// The ring round the window chosen: how far out and how thick.
const RING_OUT: f64 = 3.0;
const RING: f64 = 2.0;
/// How dark the desktop goes behind it, and how light a pane is on it.
const DIM: f32 = 0.5;
const PANE_FILL: f32 = 0.08;
const PANE_LINE: f32 = 0.35;
/// Half the New Workspace pane's plus, in points.
const PLUS: f64 = 12.0;
/// The New Workspace pane's strip: this much of the display's width, at
/// most so many points.
const NEW_STRIP: f64 = 0.16;
const NEW_MOST: f64 = 240.0;

pub type Rect = Rectangle<f64, Logical>;

/// A workspace on a display.
#[derive(Debug, Clone)]
pub struct Pane {
    pub output: String,
    pub workspace: u32,
    /// What it is called: "Workspace 2", or with several displays,
    /// which one's ("D1 Workspace 2").
    pub name: String,
    pub rect: Rect,
    /// The workspace its display shows.
    pub current: bool,
    /// The New Workspace pane: `workspace` is the empty one it stands for
    /// (one past the last if every one has windows).
    pub new: bool,
}

/// A window, where it goes.
#[derive(Debug, Clone)]
pub struct Cell {
    pub window: WindowElement,
    pub output: String,
    pub workspace: u32,
    /// Where it is on screen (its frame, tab and all), if it shows: it
    /// glides from there; one on another workspace fades in.
    pub from: Option<Rect>,
    pub to: Rect,
    /// The caption belongs to the hit target, outside the live picture.
    caption: f64,
    name: String,
    mark: crate::window_name::Mark,
    pub letter: Option<char>,
    /// Its place in the stacking, front highest, while it glides.
    z: usize,
    /// Where it was in the overview before a window was moved (it glides
    /// from there, `Overview::moved_at`).
    prev: Option<Rect>,
}

/// A window being dragged: which, where the press was, the point of its
/// picture held (where the press was on it, moved with the picture when
/// the overview is laid out again), where the pointer is, and whether it
/// has moved enough to be a drag (not a click).
#[derive(Debug, Clone)]
struct Drag {
    id: u64,
    press: Point<f64, Logical>,
    grab: Point<f64, Logical>,
    at: Point<f64, Logical>,
    moved: bool,
}

/// Past this (points), a press on a window is a drag.
const DRAG_START: f64 = 4.0;

impl std::fmt::Debug for Overview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Overview").field("panes", &self.panes.len()).field("cells", &self.cells.len()).field("closing", &self.closing).finish()
    }
}

pub struct Overview {
    /// The app Overview's app (its `app_id`): only its windows show.
    pub app: Option<String>,
    opened: Instant,
    /// Leaving: since when, and how far out it was then.
    closing: Option<(Instant, f64)>,
    pub panes: Vec<Pane>,
    pub cells: Vec<Cell>,
    /// The window under the pointer.
    pub hovered: Option<u64>,
    /// The window the arrows chose (until the pointer moves).
    pub selected: Option<u64>,
    /// Keys and buttons it took, whose releases are its too.
    swallowed: Vec<u32>,
    buttons: Vec<u32>,
    /// Something else chose a window or workspace: it leaves next frame.
    interrupted: bool,
    /// A window held down on, maybe being dragged to another workspace.
    drag: Option<Drag>,
    /// When a window was dropped on another workspace: the windows glide
    /// from where they were (`Cell::prev`).
    moved_at: Option<Instant>,
    /// Moving a window itself (what that sets off doesn't make it leave).
    moving: bool,
    /// How far out it is while a touchpad swipe's fingers hold it there
    /// (`swipe.rs`): they open it, or close it, as they go.
    held: Option<f64>,
    drawn: RefCell<HashMap<String, Drawn>>,
}

/// One display's pictures, made for its scale and the look.
#[derive(Default)]
struct Drawn {
    key: (i64, u64),
    badges: HashMap<char, (MemoryRenderBuffer, (i32, i32))>,
    names: HashMap<(String, bool), (MemoryRenderBuffer, (i32, i32))>,
    captions: HashMap<u64, Option<Caption>>,
    /// Single pixels stretched into lines and fills, each used once a
    /// frame (an element's id is its buffer's).
    solids: HashMap<[u8; 4], Vec<MemoryRenderBuffer>>,
}

type Picture = (MemoryRenderBuffer, (i32, i32));

struct Caption {
    plain: Picture,
    plate: Picture,
}

impl Caption {
    fn minimum_width(scale: f64) -> f64 {
        let pad = (crate::tabtip::PAD * scale).round();
        let ellipsis = text::measure("…", FONT * scale as f32, false).ceil();
        (2.0 * pad + f64::from(ellipsis)) / scale
    }

    fn new(p: &olo_theme::Palette, name: &str, mark: &crate::window_name::Mark, width: i32, scale: f64) -> Option<Self> {
        let pad = (crate::tabtip::PAD * scale).round() as i32;
        let shown = text::middle(name, FONT * scale as f32, false, width - 2 * pad - mark.advance(scale));
        if shown.is_empty() {
            return None;
        }
        let plate = crate::tabtip::plate(p, &shown, mark, width, scale)?;
        Some(Self { plain: picture(&name_pixmap(p, &shown, false, mark, scale), false), plate: picture(&plate, true) })
    }
}

impl WindowElement {
    /// A panel borrows a client's frame. Even while its painter is busy,
    /// the name belongs to the panel and never to the client behind it.
    fn overview_name(&self) -> (String, crate::window_name::Mark) {
        let deco = self.decoration();
        let (name, mark) = match &deco.bundle {
            Some(slot) if slot.panel || slot.hidden => (slot.face.panel_name().unwrap_or_default(), Default::default()),
            _ => (self.window_label(), deco.mark.clone()),
        };
        let name = if name.trim().is_empty() { crate::twitcher::app_label(&self.app_id()) } else { name };
        let name = if name.is_empty() {
            olo_kit_base::tr!("Unknown app").to_owned()
        } else if name.contains(char::is_control) {
            name.replace(char::is_control, " ")
        } else {
            name
        };
        (name, mark)
    }
}

/// Ease out: fast, then settling.
pub(crate) fn ease(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

/// How far along the ease is when it has come `p` of the way: [`ease`]
/// undone, so an animation can go on from where fingers left it.
fn eased_to(p: f64) -> f64 {
    1.0 - (1.0 - p.clamp(0.0, 1.0)).cbrt()
}

fn lerp(a: Rect, b: Rect, t: f64) -> Rect {
    let m = |x: f64, y: f64| x + (y - x) * t;
    Rectangle::new((m(a.loc.x, b.loc.x), m(a.loc.y, b.loc.y)).into(), (m(a.size.w, b.size.w), m(a.size.h, b.size.h)).into())
}

/// Where `n` panes go in `area`, each `aspect` (width / height) with a
/// line for its name above it: in the grid that makes them biggest,
/// centred, a short last row centred too.
pub fn panes(area: Rect, n: usize, aspect: f64) -> Vec<Rect> {
    if n == 0 || aspect <= 0.0 {
        return Vec::new();
    }
    let mut best = (f64::MIN, 1);
    for cols in 1..=n {
        let rows = n.div_ceil(cols);
        let w = (area.size.w - (cols - 1) as f64 * GAP) / cols as f64;
        let h = (area.size.h - rows as f64 * LABEL - (rows - 1) as f64 * GAP) / rows as f64;
        let pw = w.min(h * aspect);
        if pw > best.0 {
            best = (pw, cols);
        }
    }
    let (pw, cols) = (best.0.max(0.0), best.1);
    let ph = pw / aspect;
    let rows = n.div_ceil(cols);
    let height = rows as f64 * (LABEL + ph) + (rows - 1) as f64 * GAP;
    let top = area.loc.y + (area.size.h - height) / 2.0;
    (0..n)
        .map(|i| {
            let (row, col) = (i / cols, i % cols);
            let in_row = if row == rows - 1 { n - row * cols } else { cols };
            let width = in_row as f64 * pw + (in_row - 1) as f64 * GAP;
            let left = area.loc.x + (area.size.w - width) / 2.0;
            let y = top + row as f64 * (LABEL + ph + GAP) + LABEL;
            Rectangle::new((left + col as f64 * (pw + GAP), y).into(), (pw, ph).into())
        })
        .collect()
}

/// [`places`]: each pane's display, workspace and whether it is New
/// Workspace's; each window's id, display and workspace.
type Places = (Vec<(String, u32, bool)>, Vec<(u64, String, u32)>);

/// One display's part of an overview before it is laid out: the
/// display, where it is and the room on it, the workspace it shows, the
/// empty one New Workspace stands for, and the windows, each with its
/// workspace.
struct Members {
    output: Output,
    geo: Rectangle<i32, Logical>,
    area: Rectangle<i32, Logical>,
    current: u32,
    empty: u32,
    windows: Vec<(WindowElement, u32)>,
}

/// [`places`] of an overview `members` would lay out, without laying it
/// out.
fn places_of(members: &[Members]) -> Places {
    let (mut p, mut c) = (Vec::new(), Vec::new());
    for m in members {
        let name = m.output.name();
        let mut workspaces: Vec<u32> = m.windows.iter().map(|w| w.1).chain([m.current]).collect();
        workspaces.sort();
        workspaces.dedup();
        p.push((name.clone(), m.empty, true));
        p.extend(workspaces.into_iter().map(|ws| (name.clone(), ws, false)));
        c.extend(m.windows.iter().map(|(w, ws)| (w.id(), name.clone(), *ws)));
    }
    p.sort();
    c.sort();
    (p, c)
}

/// What an overview's layout puts where: each window on its display and
/// workspace, and each pane (New Workspace's: the empty workspace it
/// stands for). Two layouts with the same places differ only in where the
/// pictures sit.
fn places(panes: &[Pane], cells: &[Cell]) -> Places {
    let mut p: Vec<_> = panes.iter().map(|p| (p.output.clone(), p.workspace, p.new)).collect();
    let mut c: Vec<_> = cells.iter().map(|c| (c.window.id(), c.output.clone(), c.workspace)).collect();
    p.sort();
    c.sort();
    (p, c)
}

/// Where each window (`frames`, where they are) goes in `pane`: all at
/// one scale, at most `most`, in rows in the order they stand (top to
/// bottom, then left to right), each row and the whole centred.
fn spread(pane: Rect, frames: &[Rect], most: f64, min_name: f64) -> (Vec<Rect>, f64) {
    if frames.is_empty() {
        return (Vec::new(), 0.0);
    }
    let pictures = spread_rows(pane, frames, most, CAPTION, SPACING);
    if pictures.iter().all(|r| r.size.w >= 1.0 && r.size.h >= 1.0) && pictures.iter().any(|r| r.size.w >= min_name) {
        return (pictures, CAPTION);
    }
    // No room for the rows, or even one ellipsis. Give the space back
    // to the pictures, leaving room for the focus ring between them.
    let gap = (2.0 * RING_OUT).min(pane.size.w / (frames.len() + 2) as f64).min(pane.size.h / 3.0);
    (spread_rows(pane, frames, most, 0.0, gap), 0.0)
}

fn spread_rows(pane: Rect, frames: &[Rect], most: f64, caption: f64, gap: f64) -> Vec<Rect> {
    let pane: Rect = Rectangle::new((pane.loc.x + gap, pane.loc.y + gap).into(), ((pane.size.w - 2.0 * gap).max(1.0), (pane.size.h - 2.0 * gap).max(1.0)).into());
    let middle = |r: &Rect| (r.loc.y + r.size.h / 2.0, r.loc.x + r.size.w / 2.0);
    let mut order: Vec<usize> = (0..frames.len()).collect();
    // (total_cmp: a sort panics on an order that isn't total, a NaN's.)
    order.sort_by(|&a, &b| {
        let (a, b) = (middle(&frames[a]), middle(&frames[b]));
        a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    let rows_at = |s: f64| -> Option<Vec<Vec<usize>>> {
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut width = 0.0;
        for &i in &order {
            let w = frames[i].size.w * s;
            if w > pane.size.w {
                return None;
            }
            match rows.last_mut() {
                Some(row) if width + gap + w <= pane.size.w => {
                    row.push(i);
                    width += gap + w;
                }
                _ => {
                    rows.push(vec![i]);
                    width = w;
                }
            }
        }
        let tallest = |row: &Vec<usize>| row.iter().map(|&i| frames[i].size.h * s).fold(0.0, f64::max);
        let height = rows.iter().map(tallest).sum::<f64>() + rows.len() as f64 * caption + (rows.len() - 1) as f64 * gap;
        (height <= pane.size.h).then_some(rows)
    };
    let (mut lo, mut hi) = (0.0, most);
    if rows_at(hi).is_some() {
        lo = hi;
    } else {
        for _ in 0..40 {
            let mid = (lo + hi) / 2.0;
            if rows_at(mid).is_some() {
                lo = mid;
            } else {
                hi = mid;
            }
        }
    }
    let s = lo;
    let rows = rows_at(s).unwrap_or_else(|| vec![order.clone()]);
    let heights: Vec<f64> = rows.iter().map(|row| row.iter().map(|&i| frames[i].size.h * s).fold(0.0, f64::max)).collect();
    let total = heights.iter().sum::<f64>() + rows.len() as f64 * caption + (rows.len() - 1) as f64 * gap;
    let mut y = pane.loc.y + (pane.size.h - total) / 2.0;
    let mut out = vec![Rect::default(); frames.len()];
    for (row, h) in rows.iter().zip(heights) {
        let width = row.iter().map(|&i| frames[i].size.w * s).sum::<f64>() + (row.len() - 1) as f64 * gap;
        let mut x = pane.loc.x + (pane.size.w - width) / 2.0;
        for &i in row {
            let (w, wh) = (frames[i].size.w * s, frames[i].size.h * s);
            out[i] = Rectangle::new((x, y + (h - wh) / 2.0).into(), (w, wh).into());
            x += w + gap;
        }
        y += h + caption + gap;
    }
    out
}

impl Overview {
    /// How far out it is: 0 the desktop as it is, 1 all out.
    pub fn progress(&self, now: Instant) -> f64 {
        let open = ease(now.saturating_duration_since(self.opened).as_secs_f64() / OPEN.as_secs_f64());
        match (self.closing, self.held) {
            (Some((at, from)), _) => from * (1.0 - ease(now.saturating_duration_since(at).as_secs_f64() / CLOSE.as_secs_f64())),
            (None, Some(held)) => held,
            (None, None) => open,
        }
    }

    pub fn leaving(&self) -> bool {
        self.closing.is_some()
    }

    // The last frame of the closing animation puts the desktop back in overview_tick.
    pub(crate) fn animating(&self, now: Instant) -> bool {
        // (Held by fingers, it moves only as they do: each move wakes the
        // displays.)
        self.interrupted || self.leaving() || self.held.is_none() && now.saturating_duration_since(self.moved_at.unwrap_or(self.opened)) < OPEN
    }

    pub(crate) fn dragged(&self) -> Option<u64> {
        self.drag.as_ref().filter(|d| d.moved).map(|d| d.id)
    }

    /// Gone: left, and back to the desktop.
    fn done(&self, now: Instant) -> bool {
        self.closing.is_some_and(|(at, _)| now.saturating_duration_since(at) >= CLOSE)
    }

    pub fn shows(&self, output: &str) -> bool {
        self.panes.iter().any(|p| p.output == output)
    }

    /// The window or caption at `pos` (global), at rest.
    fn cell_at(&self, pos: Point<f64, Logical>) -> Option<&Cell> {
        self.cells.iter().find(|c| {
            let mut hit = c.to;
            hit.size.h += c.caption;
            hit.contains(pos) && c.window.alive()
        })
    }

    /// The pane at `pos` (global).
    fn pane_at(&self, pos: Point<f64, Logical>) -> Option<&Pane> {
        self.panes.iter().find(|p| p.rect.contains(pos))
    }

    /// Where `cell` is drawn now: under the pointer while dragged, gliding
    /// to its place after a move, else from the desktop into it.
    fn drawn_at(&self, cell: &Cell, t: f64, now: Instant) -> Rect {
        if let Some(d) = self.drag.as_ref().filter(|d| d.moved && d.id == cell.window.id()) {
            return Rectangle::new(cell.to.loc + (d.at - d.grab), cell.to.size);
        }
        if let (Some(at), Some(prev)) = (self.moved_at, cell.prev) {
            let k = ease(now.saturating_duration_since(at).as_secs_f64() / OPEN.as_secs_f64());
            if k < 1.0 {
                return lerp(prev, cell.to, k);
            }
        }
        match cell.from {
            Some(from) => lerp(from, cell.to, t),
            None => cell.to,
        }
    }

    /// The window ringed: the pointer's, else the arrows'.
    fn chosen(&self) -> Option<u64> {
        self.hovered.or(self.selected)
    }

    /// Draw the letters and focus ring ahead of the windows on `output`.
    /// Keep captions behind the windows so a dragged window covers them.
    pub fn elements<R>(&self, renderer: &mut R, output: &Output, origin: Point<i32, Logical>, screen: Size<i32, Logical>) -> Vec<OutputRenderElements<R, WindowRenderElement<R>>>
    where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let name = output.name();
        let scale = output.current_scale().fractional_scale();
        let now = Instant::now();
        let t = self.progress(now);
        let fade = t as f32;
        let palette = theme::palette();
        let mut drawn = self.drawn.borrow_mut();
        let drawn = drawn.entry(name.clone()).or_default();
        let key = ((scale * 1000.0).round() as i64, theme::generation());
        if drawn.key != key {
            *drawn = Drawn { key, ..Default::default() };
        }
        let mut used: HashMap<[u8; 4], usize> = HashMap::new();
        // Global logical to this display's device pixels.
        let phys = |x: f64, y: f64| -> Point<f64, Physical> { (((x - origin.x as f64) * scale).round(), ((y - origin.y as f64) * scale).round()).into() };
        let device = |r: Rect| -> Rectangle<i32, Physical> {
            let a = phys(r.loc.x, r.loc.y).to_i32_round::<i32>();
            let z = phys(r.loc.x + r.size.w, r.loc.y + r.size.h).to_i32_round::<i32>();
            Rectangle::new(a, (z.x - a.x, z.y - a.y).into())
        };
        let line = (scale.floor() as i32).max(1);
        let mut solid = |renderer: &mut R, drawn: &mut Drawn, c: [u8; 4], rect: Rectangle<i32, Physical>, alpha: f32| {
            let n = used.entry(c).or_insert(0);
            let list = drawn.solids.entry(c).or_default();
            if list.len() <= *n {
                list.push(MemoryRenderBuffer::from_slice(&c, Fourcc::Abgr8888, (1, 1), 1, Transform::Normal, Some(vec![Rectangle::from_size((1, 1).into())])));
            }
            let buffer = &list[*n];
            *n += 1;
            crate::render::exact(renderer, rect, buffer, (1, 1), Some(alpha), Kind::Unspecified).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e)))
        };
        let mut front = Vec::new();
        let mut windows = Vec::new();
        let mut back = Vec::new();
        let mut ring_over = Vec::new();
        let dragged = self.dragged();
        let cells: Vec<&Cell> = {
            // (A window dragged from another display's pane is drawn here
            // too, under the pointer.)
            let mut c: Vec<&Cell> = self.cells.iter().filter(|c| (c.output == name || dragged == Some(c.window.id())) && c.window.alive()).collect();
            c.sort_by_key(|c| (dragged != Some(c.window.id()), std::cmp::Reverse(c.z)));
            c
        };
        let settled = !self.leaving() && dragged.is_none();
        let chosen = self.chosen();
        let show_names = t >= 1.0 && self.moved_at.is_none_or(|at| now.saturating_duration_since(at) >= OPEN);
        // The pane a dragged window would go to (not its own).
        let target = self.drag.as_ref().filter(|d| d.moved).and_then(|d| {
            let from = self.cells.iter().find(|c| c.window.id() == d.id)?;
            self.pane_at(d.at).filter(|p| p.new || p.output != from.output || p.workspace != from.workspace).map(|p| (p.output.clone(), p.workspace, p.new))
        });
        for cell in &cells {
            let rect = self.drawn_at(cell, t, now);
            let alpha = if cell.from.is_some() { 1.0 } else { fade };
            let reference = SpaceElement::bbox(&cell.window).to_physical_precise_round(scale);
            let constrain = device(rect);
            if constrain.size.w <= 0 || constrain.size.h <= 0 {
                continue;
            }
            windows.extend(
                // Drawn with its frame's corner at the cell's, then scaled
                // about it (as smithay's `constrain_space_element`).
                constrain_as_render_elements(&cell.window, renderer, constrain.loc - reference.loc, alpha, constrain, reference, ConstrainScaleBehavior::Fit, ConstrainAlign::CENTER, scale)
                    .map(OutputRenderElements::Preview),
            );
            // Its letter, at its top left.
            if let Some(c) = cell.letter {
                let (buffer, (w, h)) = drawn.badges.entry(c).or_insert_with(|| picture(&crate::hints::badge_pixmap(&palette, c, scale), true));
                let at = phys(rect.loc.x + LETTER_IN, rect.loc.y + LETTER_IN);
                front.extend(crate::render::picture(renderer, at, buffer, (*w, *h), Some(fade), Kind::Unspecified).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))));
            }
            let selected = settled && chosen == Some(cell.window.id());
            // Keep captions off neighbouring windows during the glide.
            if show_names && cell.caption > 0.0 && dragged != Some(cell.window.id()) {
                let caption = drawn.captions.entry(cell.window.id()).or_insert_with(|| Caption::new(&palette, &cell.name, &cell.mark, constrain.size.w, scale));
                if let Some(caption) = caption {
                    let (buffer, (w, h)) = if selected { &caption.plate } else { &caption.plain };
                    let x = constrain.loc.x + (constrain.size.w - *w) / 2;
                    let centre = rect.loc.y + rect.size.h + cell.caption - crate::tabtip::PLATE_H / 2.0;
                    let y = ((centre - origin.y as f64) * scale - *h as f64 / 2.).round();
                    back.extend(
                        crate::render::picture(renderer, (x as f64, y).into(), buffer, (*w, *h), Some(fade), Kind::Unspecified).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))),
                    );
                }
            }
            if selected {
                let out = Rectangle::new((rect.loc.x - RING_OUT, rect.loc.y - RING_OUT).into(), (rect.size.w + 2.0 * RING_OUT, rect.size.h + 2.0 * RING_OUT).into());
                let r = device(out);
                let k = ((RING * scale).round() as i32).max(1);
                for edge in [
                    Rectangle::new(r.loc, (r.size.w, k).into()),
                    Rectangle::new((r.loc.x, r.loc.y + r.size.h - k).into(), (r.size.w, k).into()),
                    Rectangle::new(r.loc, (k, r.size.h).into()),
                    Rectangle::new((r.loc.x + r.size.w - k, r.loc.y).into(), (k, r.size.h).into()),
                ] {
                    front.extend(solid(renderer, drawn, palette.keyboard_navigation, edge, fade));
                }
            }
        }
        // The panes: named above, a light fill, a line round (the
        // workspace showing in the focus colour).
        for pane in self.panes.iter().filter(|p| p.output == name) {
            let (buffer, (w, h)) = drawn.names.entry((pane.name.clone(), pane.current)).or_insert_with(|| picture(&name_pixmap(&palette, &pane.name, pane.current, &Default::default(), scale), false));
            let at = phys(pane.rect.loc.x, pane.rect.loc.y - (LABEL + *h as f64 / scale) / 2.0);
            back.extend(crate::render::picture(renderer, at, buffer, (*w, *h), Some(fade), Kind::Unspecified).map(|e| OutputRenderElements::Custom(CustomRenderElements::Overlay(e))));
            let r = device(pane.rect);
            // The one a dragged window would go to: ringed, as the one
            // showing is.
            let aimed = target.as_ref().is_some_and(|(o, ws, new)| *o == pane.output && *ws == pane.workspace && *new == pane.new);
            let (c, k, a) = if pane.current || aimed { (palette.keyboard_navigation, ((RING * scale).round() as i32).max(1), 1.0) } else { (palette.desktop_text, line, PANE_LINE) };
            // New Workspace: a plus in its middle.
            if pane.new {
                let k = ((RING * scale).round() as i32).max(1);
                let arm = ((PLUS * scale).round() as i32).max(4);
                let mid = device(pane.rect);
                let (cx, cy) = (mid.loc.x + mid.size.w / 2, mid.loc.y + mid.size.h / 2);
                for bar in [Rectangle::new((cx - arm, cy - k / 2).into(), (2 * arm, k).into()), Rectangle::new((cx - k / 2, cy - arm).into(), (k, 2 * arm).into())] {
                    back.extend(solid(renderer, drawn, palette.desktop_text, bar, fade * PANE_LINE));
                }
            }
            for edge in [
                Rectangle::new(r.loc, (r.size.w, k).into()),
                Rectangle::new((r.loc.x, r.loc.y + r.size.h - k).into(), (r.size.w, k).into()),
                Rectangle::new(r.loc, (k, r.size.h).into()),
                Rectangle::new((r.loc.x + r.size.w - k, r.loc.y).into(), (k, r.size.h).into()),
            ] {
                // (The target's ring over the windows: the one dragged
                // would hide it.)
                let e = solid(renderer, drawn, c, edge, fade * a);
                if aimed { ring_over.extend(e) } else { back.extend(e) }
            }
            back.extend(solid(renderer, drawn, [255, 255, 255, 255], r, fade * PANE_FILL));
        }
        let whole = device(Rectangle::new(origin.to_f64(), screen.to_f64()));
        back.extend(solid(renderer, drawn, [0, 0, 0, 255], whole, fade * DIM));
        let mut all = ring_over;
        all.extend(front);
        all.extend(windows);
        all.extend(back);
        all
    }
}

/// `pm` as a buffer, said to be `opaque` throughout or not.
fn picture(pm: &Pixmap, opaque: bool) -> (MemoryRenderBuffer, (i32, i32)) {
    let size: Size<i32, Buffer> = (pm.width() as i32, pm.height() as i32).into();
    let b = MemoryRenderBuffer::from_slice(pm.data(), Fourcc::Abgr8888, size, 1, Transform::Normal, opaque.then(|| vec![Rectangle::from_size(size)]));
    (b, (size.w, size.h))
}

/// A pane's name, on the desktop as its icons' are (shadowed); bold for
/// the workspace showing.
fn name_pixmap(p: &olo_theme::Palette, name: &str, bold: bool, mark: &crate::window_name::Mark, s: f64) -> Pixmap {
    let size = FONT * s as f32;
    let u = (s.round() as i32).max(1);
    let w = text::measure(name, size, bold).ceil() as i32 + u + mark.advance(s);
    let h = (18.0 * s).round() as i32;
    let mut pm = Pixmap::new(w.max(1) as u32, h.max(1) as u32).expect("overview name");
    let y = text::top_for_centre(h as f32 / 2.0, size, bold).round();
    let x = mark.draw(&mut pm, 0, h as f32 / 2., s, p.desktop_text);
    text::draw(&mut pm, name, (x + u) as f32, y + u as f32, size, bold, p.desktop_text_shadow);
    text::draw(&mut pm, name, x as f32, y, size, bold, p.desktop_text);
    pm
}

impl<B: Backend + 'static> AnvilState<B> {
    /// ⌃↑: out, or back (the app Overview too).
    pub fn toggle_overview(&mut self) {
        if self.overview.as_ref().is_some_and(|o| !o.leaving()) {
            self.close_overview(None);
        } else {
            self.open_overview();
        }
    }

    /// ⌃↓: the windows of `of`'s app out (the focused window, or the one
    /// the Palette opened over or an agent named), or whichever overview
    /// is out back.
    pub fn toggle_app_overview(&mut self, of: Option<WindowElement>) {
        if self.overview.as_ref().is_some_and(|o| !o.leaving()) {
            self.close_overview(None);
        } else if let Some(w) = of {
            self.open_app_overview(w.app_id());
        }
    }

    /// The app whose windows three fingers down bring out: the focused
    /// window's, as ⌃↓ has it (`run_shortcut`).
    pub fn focused_app(&self) -> Option<String> {
        self.focused_window().or_else(|| self.focused_bundle()).map(|w| w.app_id())
    }

    pub fn open_overview(&mut self) {
        self.open_overview_of(None);
    }

    /// The app Overview: `app`'s windows (its `app_id`) alone. It stays
    /// away for an app with none to show (all minimized, or none open),
    /// and for windows with no `app_id` (`""`), which are no one app's.
    pub fn open_app_overview(&mut self, app: String) {
        self.open_overview_of(Some(app));
    }

    /// Either overview, out. Not over the lock screen, Twitcher or Olo
    /// Rescue (which takes no overview's keys, so nothing would put it
    /// away), nor while a press or drag holds the pointer or a finger
    /// (a window being moved, a tab dragged, a button held down).
    fn open_overview_of(&mut self, app: Option<String>) {
        if self.twitch.is_some() || !self.overview_may_open() {
            return;
        }
        if app.as_deref() == Some("") {
            return;
        }
        let (panes_out, cells) = self.overview_layout(app.as_deref());
        if app.is_some() && cells.is_empty() {
            tracing::debug!("no windows of the app for its overview");
            return;
        }
        // Lifting must not change the workspace behind the new overview.
        self.swipe_gives_way();
        if self.hints.active() {
            self.hints.close();
        }
        // (A held letter's accents go: the field is out of reach.)
        self.accents_dismiss();
        let focused = self.focused_bundle().or_else(|| self.focused_window()).map(|w| w.id());
        // For another app, start on its most recently used window.
        let focused = match &app {
            Some(_) if !focused.is_some_and(|id| cells.iter().any(|c| c.window.id() == id)) => cells.iter().map(|c| c.window.id()).min_by_key(|id| self.recency(*id)),
            _ => focused,
        };
        self.overview = Some(Overview {
            app,
            opened: Instant::now(),
            closing: None,
            panes: panes_out,
            cells,
            hovered: None,
            selected: focused,
            swallowed: Vec::new(),
            buttons: Vec::new(),
            interrupted: false,
            drag: None,
            moved_at: None,
            moving: false,
            held: None,
            drawn: RefCell::new(HashMap::new()),
        });
        // (Windows of other workspaces show in it, drawing: in sight.)
        self.sight_changed = true;
        // Off whatever window the pointer was over.
        self.warp_pointer(self.pointer.current_location());
        self.overview_hover();
    }

    /// Whether an overview may come out now, Twitcher aside (see
    /// [`Self::open_overview_of`]).
    fn overview_may_open(&self) -> bool {
        let grabbed = self.pointer.is_grabbed() || self.seat.get_touch().is_some_and(|t| t.is_grabbed());
        !(self.lock.locked() || self.rescue.is_some() || grabbed || self.overview.as_ref().is_some_and(|o| !o.leaving()))
    }

    /// Cancelling Twitcher hides any minimized window it was previewing.
    /// Keep Twitcher open unless a window will remain to choose.
    pub(crate) fn twitch_app_overview(&mut self, app: String, preview: Option<u64>) {
        if app.is_empty() || !self.overview_may_open() {
            return;
        }
        let members = self.overview_members(Some(&app));
        if !members.iter().flat_map(|m| &m.windows).any(|(w, _)| Some(w.id()) != preview) {
            return;
        }
        self.twitch_cancel();
        self.open_app_overview(app);
        self.keymap.finish_switching();
    }

    /// The panes and where each window goes in them, as things are now:
    /// each display's workspaces with windows (and the one it shows), and
    /// its New Workspace pane in a strip at the side. With `app`, only
    /// that app's windows, and only the workspaces with any of them (and
    /// the one each display shows).
    fn overview_layout(&self, app: Option<&str>) -> (Vec<Pane>, Vec<Cell>) {
        self.overview_packed(self.overview_members(app))
    }

    /// What an overview of `app` (every app's: None) holds on each display
    /// now, before it is laid out ([`Self::overview_packed`], which costs
    /// more).
    fn overview_members(&self, app: Option<&str>) -> Vec<Members> {
        let windows = self.all_windows();
        let mut outputs: Vec<Output> = self.space.outputs().cloned().collect();
        outputs.sort_by_key(|o| self.space.output_geometry(o).map(|g| (g.loc.x, g.loc.y)));
        let count = self.settings.workspace_count.max(1);
        outputs
            .into_iter()
            .filter_map(|output| {
                let (geo, area) = (self.space.output_geometry(&output)?, self.usable_area(&output)?);
                // Each display has its own workspaces.
                let current = self.showing(&output);
                let here: Vec<&WindowElement> =
                    windows.iter().filter(|w| w.alive() && !w.meta().minimized.get() && !(w.decorated() && w.decoration().behind)).filter(|w| self.display_of(w).as_ref() == Some(&output)).collect();
                // (Every app's count for New Workspace: an empty workspace,
                // never one of another app's.)
                let taken: Vec<u32> = here.iter().map(|w| self.workspace_of(w)).collect();
                let empty = (0..count).find(|i| *i != current && !taken.contains(i)).unwrap_or(count);
                let windows = here.into_iter().filter(|w| app.is_none_or(|a| w.app_id() == a)).map(|w| (w.clone(), self.workspace_of(w))).collect();
                Some(Members { output, geo, area, current, empty, windows })
            })
            .collect()
    }

    /// `members` laid out: each display's panes, and its windows spread
    /// in them.
    fn overview_packed(&self, members: Vec<Members>) -> (Vec<Pane>, Vec<Cell>) {
        let infos = self.output_infos();
        let stacking: Vec<WindowElement> = self.space.elements().cloned().collect();
        let mut panes_out = Vec::new();
        let mut cells = Vec::new();
        for Members { output, geo, area, current, empty, windows } in members {
            let number = olo_protocol::display_number(&infos, &output.name());
            let area = area.to_f64();
            let area = Rectangle::new((area.loc.x + MARGIN, area.loc.y + MARGIN).into(), ((area.size.w - 2.0 * MARGIN).max(1.0), (area.size.h - 2.0 * MARGIN).max(1.0)).into());
            // Its windows: (window, workspace, frame, where it shows).
            let mine: Vec<(WindowElement, u32, Rect, Option<Rect>)> = windows
                .into_iter()
                .map(|(w, ws)| {
                    let shown = self.space.element_bbox(&w).map(|b| b.to_f64());
                    let frame = shown.unwrap_or_else(|| {
                        let b = SpaceElement::bbox(&w);
                        let at = w.meta().saved_location.get() - SpaceElement::geometry(&w).loc + b.loc;
                        Rectangle::new(at, b.size).to_f64()
                    });
                    (w, ws, frame, shown)
                })
                .collect();
            let mut workspaces: Vec<u32> = mine.iter().map(|m| m.1).chain([current]).collect();
            workspaces.sort();
            workspaces.dedup();
            let min_name = Caption::minimum_width(output.current_scale().fractional_scale());
            let aspect = geo.size.w as f64 / geo.size.h.max(1) as f64;
            // New Workspace: a strip at the side, a pane of the display's
            // shape in its middle (the workspaces keep the rest).
            let strip = (area.size.w * NEW_STRIP).min(NEW_MOST);
            let new_w = strip - GAP;
            let new_h = (new_w / aspect).min(area.size.h);
            let new_rect = Rectangle::new((area.loc.x + area.size.w - new_w, area.loc.y + (area.size.h - new_h) / 2.0).into(), (new_w, new_h).into());
            let area = Rectangle::new(area.loc, ((area.size.w - strip).max(1.0), area.size.h).into());
            panes_out.push(Pane { output: output.name(), workspace: empty, name: "New Workspace".into(), rect: new_rect, current: false, new: true });
            for (ws, rect) in workspaces.iter().zip(panes(area, workspaces.len(), aspect)) {
                let in_it: Vec<_> = mine.iter().filter(|m| m.1 == *ws).collect();
                let frames: Vec<Rect> = in_it.iter().map(|m| m.2).collect();
                let most = rect.size.w / geo.size.w.max(1) as f64;
                let (pictures, caption) = spread(rect, &frames, most, min_name);
                // In reading order, so the letters run as the eye does (a
                // row's windows share their middle).
                let mut placed: Vec<_> = in_it.iter().zip(pictures).collect();
                placed.sort_by(|a, b| (a.1.loc.y + a.1.size.h / 2.0).total_cmp(&(b.1.loc.y + b.1.size.h / 2.0)).then(a.1.loc.x.total_cmp(&b.1.loc.x)));
                for (m, to) in placed {
                    let z = stacking.iter().position(|s| s == &m.0).map_or(0, |i| i + 1);
                    let caption = if to.size.w >= min_name { caption } else { 0.0 };
                    let (name, mark) = m.0.overview_name();
                    cells.push(Cell { window: m.0.clone(), output: output.name(), workspace: *ws, from: m.3, to, caption, name, mark, letter: None, z, prev: None });
                }
                let name = olo_protocol::workspace_name(number, *ws);
                panes_out.push(Pane { output: output.name(), workspace: *ws, name, rect, current: *ws == current, new: false });
            }
        }
        for (cell, c) in cells.iter_mut().zip(crate::hints::LETTERS.chars()) {
            cell.letter = Some(c);
        }
        (panes_out, cells)
    }

    pub(crate) fn overview_resized(&mut self) {
        if self.overview.as_ref().is_some_and(|o| !o.leaving()) {
            self.overview_relayout(None);
        }
    }

    /// Laid out again where things are now (a window moved to another
    /// workspace), each window gliding from where it was in it
    /// (`dropped`: the one just let go, from where it was let go).
    fn overview_relayout(&mut self, dropped: Option<(u64, Rect)>) {
        let app = self.overview.as_ref().and_then(|o| o.app.clone());
        let layout = self.overview_layout(app.as_deref());
        self.overview_laid_out(layout, dropped);
    }

    /// [`Self::overview_relayout`] with the layout made. The window the
    /// arrows chose, gone, gives way to the one left nearest where it was,
    /// so Return still picks one; a window held down on, gone, is let go
    /// of, so the pointer chooses again, and one still held stays under
    /// the pointer as it was in its picture, moved or resized. The app
    /// Overview with none of its windows left goes away, whatever laid it
    /// out (a window closed, or the room on a display changed before the
    /// tick saw it close).
    fn overview_laid_out(&mut self, (panes, mut cells): (Vec<Pane>, Vec<Cell>), dropped: Option<(u64, Rect)>) {
        let Some(o) = self.overview.as_mut() else { return };
        let none_left = o.app.is_some() && cells.is_empty();
        if let Some(d) = o.drag.as_mut()
            && let (Some(old), Some(new)) = (o.cells.iter().find(|c| c.window.id() == d.id).map(|c| c.to), cells.iter().find(|c| c.window.id() == d.id).map(|c| c.to))
        {
            let (fx, fy) = ((d.grab.x - old.loc.x) / old.size.w.max(1.0), (d.grab.y - old.loc.y) / old.size.h.max(1.0));
            d.grab = (new.loc.x + fx * new.size.w, new.loc.y + fy * new.size.h).into();
        }
        if let Some(id) = o.selected
            && !cells.iter().any(|c| c.window.id() == id)
        {
            let middle = |r: Rect| (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
            let was = o.cells.iter().find(|c| c.window.id() == id).map(|c| middle(c.to));
            let away = |c: &Cell, (x, y): (f64, f64)| {
                let (cx, cy) = middle(c.to);
                (cx - x).hypot(cy - y)
            };
            o.selected = was.and_then(|at| cells.iter().min_by(|a, b| away(a, at).total_cmp(&away(b, at)))).map(|c| c.window.id());
        }
        if o.drag.as_ref().is_some_and(|d| !cells.iter().any(|c| c.window.id() == d.id)) {
            o.drag = None;
        }
        for c in &mut cells {
            // (Out all the way: from the overview, not the desktop.)
            c.from = None;
            c.prev = match dropped {
                Some((id, r)) if id == c.window.id() => Some(r),
                _ => o.cells.iter().find(|x| x.window == c.window).map(|x| x.to),
            };
        }
        for display in o.drawn.get_mut().values_mut() {
            display.captions.clear();
        }
        (o.panes, o.cells, o.moved_at, o.hovered) = (panes, cells, Some(Instant::now()), None);
        self.sight_changed = true;
        self.backend_data.wake(None);
        if none_left {
            self.close_overview(None);
        }
    }

    /// Follow the same changes as the window list. A moving picture
    /// doesn't need its title read or shaped again. The app Overview
    /// keeps to its app: a window of it closed, minimized or now another
    /// app's (its `app_id`), a window now its, or another app taking or
    /// leaving a workspace (the empty one New Workspace stands for) lays
    /// it out again, and with none of its windows left it goes away.
    pub(crate) fn overview_names_changed(&mut self) {
        let Some(o) = &mut self.overview else { return };
        for cell in &mut o.cells {
            let (name, mark) = cell.window.overview_name();
            if name != cell.name || mark != cell.mark {
                cell.mark = mark;
                cell.name = name;
                if let Some(display) = o.drawn.get_mut().get_mut(&cell.output) {
                    display.captions.remove(&cell.window.id());
                }
            }
        }
        let Some(app) = o.app.clone().filter(|_| !o.leaving()) else { return };
        // (Laid out again only if other windows or workspaces are in it
        // now, not for a title.)
        let members = self.overview_members(Some(&app));
        let Some(o) = &self.overview else { return };
        if places_of(&members) == places(&o.panes, &o.cells) {
            return;
        }
        let layout = self.overview_packed(members);
        self.overview_laid_out(layout, None);
    }

    /// A press on a window let go: picked, if it didn't move; else put on
    /// the workspace of the pane it was let go over (New Workspace: an
    /// empty one, made if need be), or back where it was.
    fn overview_drop(&mut self, d: Drag) {
        let Some(o) = self.overview.as_ref() else { return };
        let Some(cell) = o.cells.iter().find(|c| c.window.id() == d.id).cloned() else { return };
        if !d.moved {
            self.close_overview(Some(cell.window));
            return;
        }
        let dropped = Rectangle::new(cell.to.loc + (d.at - d.grab), cell.to.size);
        let pane = o.pane_at(d.at).cloned().filter(|p| p.new || p.output != cell.output || p.workspace != cell.workspace);
        let to = pane.as_ref().and_then(|p| self.space.outputs().find(|o| o.name() == p.output).cloned());
        let (Some(pane), Some(output)) = (pane, to) else {
            // Nowhere else: back to its place.
            self.overview_relayout(Some((d.id, dropped)));
            return;
        };
        let index = pane.workspace;
        if index >= self.settings.workspace_count.max(1) {
            let mut s = self.settings.clone();
            s.workspace_count = index + 1;
            self.set_settings(s);
        }
        let w = cell.window.clone();
        w.meta().moved_by_hand();
        self.remember_moves(std::slice::from_ref(&w), &format!("Move to Workspace {}", index + 1));
        // (Its own move: the overview stays out.)
        if let Some(o) = self.overview.as_mut() {
            o.moving = true;
        }
        self.move_to_display_workspace(&w, &output, index);
        if let Some(o) = self.overview.as_mut() {
            o.moving = false;
        }
        tracing::info!(window = d.id, output = output.name(), workspace = index, "moved in the overview");
        self.overview_relayout(Some((d.id, dropped)));
    }

    /// Leave: with `chosen`, that window made the active one (on its
    /// workspace); without, everything as it was.
    pub fn close_overview(&mut self, chosen: Option<WindowElement>) {
        let now = Instant::now();
        let Some(o) = self.overview.as_mut().filter(|o| !o.leaving()) else { return };
        // Leaving first, so what the choice sets off doesn't leave again.
        o.closing = Some((now, o.progress(now)));
        // If the last matching window closes during a swipe, its next
        // motion would open the full Overview. Ignore it until lift.
        self.swipe_gives_way();
        self.backend_data.wake(None);
        if let Some(w) = chosen.filter(|w| w.alive()) {
            self.restore_visible_tab(&w);
        }
        // The windows showing now glide back to their places.
        let shown: Vec<(u64, Option<Rect>)> =
            self.overview.as_ref().map(|o| o.cells.iter().map(|c| (c.window.id(), self.space.element_bbox(&c.window).map(|b| b.to_f64()))).collect()).unwrap_or_default();
        let stacking: Vec<WindowElement> = self.space.elements().cloned().collect();
        if let Some(o) = self.overview.as_mut() {
            for (cell, (_, from)) in o.cells.iter_mut().zip(shown) {
                cell.from = from;
                cell.z = stacking.iter().position(|s| s == &cell.window).map_or(0, |i| i + 1);
            }
        }
    }

    /// A touchpad swipe's fingers hold it `p` of the way out (0 the
    /// desktop, 1 all out), opening it first if it isn't out or is going
    /// away (with `app`, the app Overview of that app): false where it
    /// can't be (the screen locked, Twitcher up, Olo Rescue, whose
    /// workspace is its own, nothing of the app's to show).
    pub fn hold_overview(&mut self, p: f64, app: Option<&str>) -> bool {
        if self.rescue.is_some() {
            return false;
        }
        if self.overview.as_ref().is_none_or(Overview::leaving) {
            self.open_overview_of(app.map(str::to_owned));
        }
        let Some(o) = self.overview.as_mut().filter(|o| !o.leaving()) else { return false };
        o.held = Some(p.clamp(0.0, 1.0));
        self.backend_data.wake(None);
        true
    }

    /// The fingers holding it lifted: all the way out (`open`), going on
    /// from where they left it, or back to the desktop from there.
    pub fn let_go_overview(&mut self, open: bool) {
        let Some(o) = self.overview.as_mut().filter(|o| !o.leaving()) else { return };
        let Some(held) = o.held else { return };
        if open {
            let now = Instant::now();
            o.opened = now.checked_sub(OPEN.mul_f64(eased_to(held))).unwrap_or(now);
            o.held = None;
            self.backend_data.wake(None);
        } else {
            // (From where the fingers left it: `progress` is the held.)
            self.close_overview(None);
            if let Some(o) = self.overview.as_mut() {
                o.held = None;
            }
        }
    }

    /// Whether a window of it is held down on (`overview_button` takes the
    /// button, so the pointer has no grab): a swipe leaves it alone.
    pub fn overview_held(&self) -> bool {
        self.overview.as_ref().is_some_and(|o| o.drag.is_some())
    }

    /// Something else chose a window or a workspace (Deskbar, an agent,
    /// a shortcut): it steps aside, once that is done, gliding back to the
    /// desktop as it is then.
    pub fn overview_interrupted(&mut self) {
        if let Some(o) = self.overview.as_mut().filter(|o| !o.leaving() && !o.moving) {
            o.interrupted = true;
            self.backend_data.wake(None);
        }
    }

    /// Before each frame: gone once it has faded, and the window under
    /// the pointer.
    pub fn overview_tick(&mut self) {
        if self.overview.as_ref().is_some_and(|o| o.interrupted && !o.leaving()) {
            self.close_overview(None);
        }
        if self.overview.as_ref().is_some_and(|o| o.done(Instant::now())) {
            self.overview = None;
            self.sight_changed = true;
            self.warp_pointer(self.pointer.current_location());
        }
    }

    fn overview_hover(&mut self) {
        let pos = self.pointer.current_location();
        if let Some(o) = self.overview.as_mut() {
            let id = o.cell_at(pos).map(|c| c.window.id());
            if id != o.hovered {
                o.hovered = id;
                // Pointer motion wakes the displays it crossed. A keyboard
                // selection on a third display can lose its ring here too.
                if id.is_some() && o.selected.take().is_some() {
                    self.backend_data.wake(None);
                }
            }
        }
    }

    /// The pointer moved, while it may be out: a window held down on
    /// follows it once it has gone far enough.
    pub fn overview_pointer(&mut self) {
        let pos = self.pointer.current_location();
        if let Some(d) = self.overview.as_mut().and_then(|o| o.drag.as_mut()) {
            d.at = pos;
            if !d.moved && (pos.x - d.press.x).hypot(pos.y - d.press.y) > DRAG_START {
                d.moved = true;
            }
            if let Some(o) = self.overview.as_mut() {
                o.hovered = None;
            }
            self.backend_data.wake(None);
            return;
        }
        if self.overview.is_some() {
            self.overview_hover();
        }
    }

    /// A button, while it may be out: true if it was its. A click on a
    /// window picks it; on nothing, leaves.
    pub fn overview_button(&mut self, button: u32, pressed: bool) -> bool {
        const LEFT: u32 = 0x110;
        let Some(o) = self.overview.as_mut() else { return false };
        if !pressed {
            let Some(i) = o.buttons.iter().position(|b| *b == button) else { return false };
            o.buttons.swap_remove(i);
            if button == LEFT
                && let Some(d) = o.drag.take()
            {
                self.overview_drop(d);
            }
            return true;
        }
        if o.leaving() {
            return false;
        }
        // Deskbar and the like over it still take clicks.
        let pos = self.pointer.current_location();
        if self.surface_under(pos).is_some() {
            return false;
        }
        let Some(o) = self.overview.as_mut() else { return false };
        o.buttons.push(button);
        // The left button on a window: picked as it's let go, or dragged
        // to another workspace.
        if button == LEFT
            && let Some(id) = o.cell_at(pos).map(|c| c.window.id())
        {
            o.drag = Some(Drag { id, press: pos, grab: pos, at: pos, moved: false });
            return true;
        }
        // New Workspace: an empty one shown, and out.
        if let Some(p) = o.pane_at(pos).filter(|p| p.new && o.cell_at(pos).is_none()).cloned() {
            if p.workspace >= self.settings.workspace_count.max(1) {
                let mut s = self.settings.clone();
                s.workspace_count = p.workspace + 1;
                self.set_settings(s);
            }
            self.close_overview(None);
            let output = self.space.outputs().find(|o| o.name() == p.output).cloned();
            if let Some(output) = output {
                self.switch_workspace_on(&output, p.workspace);
            }
            return true;
        }
        let chosen = o.cell_at(pos).map(|c| c.window.clone());
        self.close_overview(chosen);
        true
    }

    /// A key, while it may be out: true if it was its. Esc leaves,
    /// a letter or Return picks, and the arrows walk. Either overview's
    /// shortcut (which leaves) and the Lock shortcut go on to the keymap;
    /// anything else does nothing.
    pub fn overview_key(&mut self, key: u32, pressed: bool) -> bool {
        const ESC: u32 = 1;
        const RETURN: u32 = 28;
        const KP_ENTER: u32 = 96;
        const UP: u32 = 103;
        const LEFT: u32 = 105;
        const RIGHT: u32 = 106;
        const DOWN: u32 = 108;
        let Some(o) = self.overview.as_mut() else { return false };
        if !pressed {
            let Some(i) = o.swallowed.iter().position(|k| *k == key) else { return false };
            o.swallowed.swap_remove(i);
            return true;
        }
        if o.leaving() || olo_protocol::shortcuts::MODIFIER_KEYS.contains(&key) {
            return false;
        }
        if matches!(self.keymap.shortcut_for(key), Some(olo_protocol::Shortcut::Overview | olo_protocol::Shortcut::AppOverview | olo_protocol::Shortcut::Lock)) {
            return false;
        }
        o.swallowed.push(key);
        // Swallowed with ⌘ held: letting go of ⌘ is no tap of it.
        self.keymap.command_used();
        let Some(o) = self.overview.as_mut() else { return true };
        match key {
            ESC => self.close_overview(None),
            RETURN | KP_ENTER => {
                let chosen = o.chosen().and_then(|id| o.cells.iter().find(|c| c.window.id() == id)).map(|c| c.window.clone());
                if let Some(w) = chosen {
                    self.pick_from_overview(w, key);
                }
            }
            LEFT | RIGHT | UP | DOWN => {
                let (dx, dy) = match key {
                    LEFT => (-1.0, 0.0),
                    RIGHT => (1.0, 0.0),
                    UP => (0.0, -1.0),
                    _ => (0.0, 1.0),
                };
                o.selected = step(&o.cells, o.chosen(), (dx, dy));
                o.hovered = None;
            }
            k => {
                let chosen = crate::hints::letter(k).and_then(|c| o.cells.iter().find(|cell| cell.letter == Some(c))).map(|c| c.window.clone());
                if let Some(w) = chosen {
                    self.pick_from_overview(w, key);
                }
            }
        }
        true
    }

    /// A window picked from the overview by `key` (its letter, or Return
    /// for the one walked to): it's the active one, and it leaves. With
    /// Ctrl held, it's made its tiles' main window too, if they are Main
    /// and Stack's (Ben, 2026-11-14: "i also want to be able to change
    /// the main window with the kb from the ctrl+up overview screen"):
    /// on its workspace first, so its tiles are the ones showing.
    fn pick_from_overview(&mut self, w: WindowElement, key: u32) {
        if self.keymap.chord_now(key).ctrl {
            self.keymap.ctrl_used();
            self.restore_visible_tab(&w);
            self.make_main(&w);
        }
        self.close_overview(Some(w));
    }

    /// Frame callbacks for the windows it shows that aren't on screen
    /// (other workspaces'), so they go on drawing.
    pub fn overview_frames(&self, output: &Output, time: Duration) {
        let Some(o) = self.overview.as_ref() else { return };
        let name = output.name();
        for c in o.cells.iter().filter(|c| c.output == name) {
            if self.space.element_location(&c.window).is_none() {
                c.window.send_frame(output, time, Some(Duration::from_secs(1)), |_, _| Some(output.clone()));
            }
        }
    }

    /// What it shows, for agents.
    pub fn overview_info(&self) -> olo_protocol::OverviewInfo {
        let frame = |r: Rect| {
            let r = r.to_i32_round::<i32>();
            olo_protocol::Frame { x: r.loc.x, y: r.loc.y, width: r.size.w, height: r.size.h }
        };
        let Some(o) = self.overview.as_ref().filter(|o| !o.leaving()) else { return olo_protocol::OverviewInfo::default() };
        olo_protocol::OverviewInfo {
            shown: true,
            app: o.app.clone(),
            panes: o.panes.iter().map(|p| olo_protocol::OverviewPane { output: p.output.clone(), workspace: p.workspace, current: p.current, new: p.new, frame: frame(p.rect) }).collect(),
            windows: o
                .cells
                .iter()
                .filter(|c| c.window.alive())
                .map(|c| olo_protocol::OverviewWindow {
                    id: c.window.id(),
                    title: c.name.clone(),
                    app_id: c.window.app_id(),
                    output: c.output.clone(),
                    workspace: c.workspace,
                    frame: frame(c.to),
                    letter: c.letter.map(|l| l.to_ascii_uppercase().to_string()),
                    chosen: o.chosen() == Some(c.window.id()),
                })
                .collect(),
        }
    }
}

/// The window the arrows go to from `from` in direction `d`: the nearest
/// whose middle lies that way (on any display), else the first.
fn step(cells: &[Cell], from: Option<u64>, d: (f64, f64)) -> Option<u64> {
    let middle = |r: &Rect| (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
    let Some(here) = from.and_then(|id| cells.iter().find(|c| c.window.id() == id)) else {
        return cells.first().map(|c| c.window.id());
    };
    let (hx, hy) = middle(&here.to);
    cells
        .iter()
        .filter(|c| c.window.id() != here.window.id())
        .filter_map(|c| {
            let (x, y) = middle(&c.to);
            let (dx, dy) = (x - hx, y - hy);
            let along = dx * d.0 + dy * d.1;
            // That way, and more that way than across.
            let across = (dx * d.1 - dy * d.0).abs();
            (along > 0.0 && along >= across * 0.5).then_some((along + 2.0 * across, c.window.id()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id)| id)
        .or(Some(here.window.id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn reading_the_overview_leaves_the_displays_asleep() {
        crate::test_panels::isolated("overview::tests::reading_the_overview_leaves_the_displays_asleep", || {
            let mut rig = crate::test_panels::Rig::start();
            let (connection, _peer) = crate::ipc::Conn::test_pair();
            rig.state.open_overview();
            rig.state.backend_data.woken.clear();
            let reply = rig.state.handle_ipc(olo_protocol::Request::Overview { show: None, app: None }, &connection);
            assert!(matches!(reply, Some(olo_protocol::Reply::Overview { overview }) if overview.shown));
            assert!(rig.state.backend_data.woken.is_empty(), "reading the panes woke the displays");
        });
    }

    /// The app Overview never comes out over Olo Rescue, whose workspace
    /// is its own, and does again once Rescue is left. On the rig, whose
    /// Rescue starts no `olo-rescue` (`start_rescue_app`). An app Overview
    /// over Rescue would fail here.
    #[cfg(feature = "udev")]
    #[test]
    fn the_app_overview_stays_away_from_rescue() {
        crate::test_panels::isolated("overview::tests::the_app_overview_stays_away_from_rescue", || {
            let mut rig = crate::test_panels::Rig::start();
            let _window = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 0);
            let (connection, _peer) = crate::ipc::Conn::test_pair();
            let shown = |rig: &mut crate::test_panels::Rig| {
                let ask = olo_protocol::Request::Overview { show: Some(true), app: Some("olo.test.touch-0".into()) };
                let Some(olo_protocol::Reply::Overview { overview }) = rig.state.handle_ipc(ask, &connection) else { panic!("no overview") };
                overview.shown
            };
            rig.state.enter_rescue();
            assert!(!shown(&mut rig), "the app Overview came out over Olo Rescue");
            rig.state.leave_rescue();
            assert!(shown(&mut rig), "the app Overview stayed away after Rescue");
        });
    }

    /// A closed window can stay listed on another workspace until the
    /// next tick. Its shortcuts must leave the new front window alone.
    /// Lock still covers the session.
    #[cfg(feature = "udev")]
    #[test]
    fn a_closed_windows_shortcut_is_refused_but_lock_still_runs() {
        crate::test_panels::isolated("overview::tests::a_closed_windows_shortcut_is_refused_but_lock_still_runs", || {
            let mut rig = crate::test_panels::Rig::start();
            let mut window = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 0);
            let id = rig.state.all_windows()[0].id();
            rig.state.switch_workspace(1);
            let _other = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 2);
            let other = rig.state.space.elements().find(|w| w.id() != id).unwrap().clone();
            rig.state.focus_window(&other);
            window.accept_close(&mut rig);
            assert_eq!(rig.state.focused_window().unwrap().id(), other.id());
            assert!(rig.state.window_by_id(id).is_some(), "the closed window was no longer listed");
            let (connection, _peer) = crate::ipc::Conn::test_pair();
            let run = |rig: &mut crate::test_panels::Rig, shortcut: &str| rig.state.handle_ipc(olo_protocol::Request::RunShortcut { id: shortcut.into(), window: Some(id), output: None }, &connection);
            for refused in ["app-overview", "screenshot-window", "cascade-others", "fan-out-others", "swap-main", "focus-left", "focus-next-tile"] {
                assert!(matches!(run(&mut rig, refused), Some(olo_protocol::Reply::Error { .. })), "{refused} ran for a closed window");
            }
            assert!(rig.state.overview.is_none());
            assert!(matches!(run(&mut rig, "lock"), Some(olo_protocol::Reply::Ok)));
            assert!(rig.state.lock.locked(), "Lock named with a closed window left the screen uncovered");
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn cancelling_a_swipe_keeps_the_overview_going_the_way_it_was() {
        crate::test_panels::isolated("overview::tests::cancelling_a_swipe_keeps_the_overview_going_the_way_it_was", || {
            use olo_protocol::SyntheticEvent as S;

            let mut rig = crate::test_panels::Rig::start();
            let _window = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 0);
            let state = &mut rig.state;
            let window = state.all_windows().into_iter().next().unwrap();
            state.restore(&window);
            // Hold the first frame for the life of the fixture. An opening
            // view is still below halfway and a closing one starts at ¾.
            let frame = Instant::now() + crate::test_panels::HANG_GUARD;
            let mut outcomes = Vec::new();
            for (app, opening_dy) in [(None, -50.0), (Some(window.app_id()), 50.0)] {
                state.open_overview_of(app.clone());
                state.overview.as_mut().unwrap().opened = frame;
                state.synthetic_input(S::SwipeBegin { fingers: 3 });
                state.synthetic_input(S::SwipeMove { dx: 0.0, dy: -opening_dy, ms: None });
                state.swipe_interrupted();
                state.synthetic_input(S::SwipeEnd { cancelled: false, ms: None });
                let opening = state.overview_info();

                state.close_overview(None);
                state.overview.as_mut().unwrap().closing = Some((frame, 0.75));
                state.synthetic_input(S::SwipeBegin { fingers: 3 });
                state.synthetic_input(S::SwipeMove { dx: 0.0, dy: opening_dy, ms: None });
                assert!(state.overview_info().shown);
                state.synthetic_input(S::SwipeEnd { cancelled: true, ms: None });
                let reopened = state.overview_info().shown;
                outcomes.push((opening.shown && opening.app == app, reopened));
                state.close_overview(None);

                // The same view can take its own exit back. A short swipe
                // for the other one must start at the desktop instead.
                for (dy, shows) in [(-opening_dy, false), (opening_dy, true)] {
                    state.open_overview_of(app.clone());
                    state.close_overview(None);
                    state.overview.as_mut().unwrap().closing = Some((frame, 0.75));
                    state.synthetic_input(S::Swipe { fingers: 3, dx: 0.0, dy });
                    assert_eq!(state.overview_info().shown, shows, "swipe {dy} during the exit of {app:?}");
                }
                state.close_overview(None);
            }
            assert_eq!(outcomes, [(true, false); 2], "interrupted opening and cancelled return for full and app Overview");
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn swiping_down_with_a_tab_bundle_focused_shows_its_app() {
        crate::test_panels::isolated("overview::tests::swiping_down_with_a_tab_bundle_focused_shows_its_app", || {
            use crate::input_handler::touch_input_tests::Window;
            let mut rig = crate::test_panels::Rig::start();
            let _clients = [Window::framed(&mut rig, 0), Window::framed(&mut rig, 1)];
            let state = &mut rig.state;
            let windows = state.all_windows();
            for w in &windows {
                w.meta().placed.set(true);
                state.space.map_element(w.clone(), (0, 0), false);
            }
            let front = &windows[1];
            assert!(state.put_in_group(front, &windows[0], None));
            state.sync_groups();
            let ids = state.bundle_frame(front).unwrap().candidates(None).unwrap();
            state.bundle_tabs(front, &ids).unwrap();
            let focused = state.focused_bundle().expect("the bundle has the keyboard");
            state.synthetic_input(olo_protocol::SyntheticEvent::Swipe { fingers: 3, dx: 0.0, dy: 300.0 });
            let overview = state.overview_info();
            assert_eq!(overview.app, Some(focused.app_id()));
            assert_eq!(overview.windows.len(), 1);
        });
    }

    /// The app Overview with none of its windows left goes away, however
    /// it comes to be laid out again: here the room on a display changes
    /// before the tick sees the window close, while three fingers down
    /// bring it out. An empty app Overview left out, or the rest of the
    /// swipe bringing out an overview again, fails here.
    #[cfg(feature = "udev")]
    #[test]
    fn an_app_overview_laid_out_with_no_windows_goes_away() {
        crate::test_panels::isolated("overview::tests::an_app_overview_laid_out_with_no_windows_goes_away", || {
            let mut rig = crate::test_panels::Rig::start();
            use olo_protocol::SyntheticEvent as S;

            let mut window = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 0);
            let _other = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 1);
            let first = rig.state.all_windows().into_iter().find(|w| w.app_id() == "olo.test.touch-0").unwrap();
            rig.state.restore(&first);
            rig.state.synthetic_input(S::SwipeBegin { fingers: 3 });
            let down = || S::SwipeMove { dx: 0.0, dy: 40.0, ms: None };
            rig.state.synthetic_input(down());
            assert_eq!(rig.state.overview_info().app.as_deref(), Some("olo.test.touch-0"), "three fingers down brought out no app Overview");
            window.accept_close(&mut rig);
            rig.state.overview_resized();
            assert!(!rig.state.overview_info().shown, "the app Overview stayed out with none of its windows");

            // The last window closed while the fingers were moving down.
            // The rest of that swipe must bring out no overview again.
            rig.state.synthetic_input(down());
            assert!(!rig.state.overview_info().shown, "the swipe reopened the full Overview");
            rig.state.synthetic_input(S::SwipeEnd { cancelled: true, ms: None });
            assert!(!rig.state.overview_info().shown);
        });
    }

    /// Closing a neighbour must preserve both the start of a press
    /// and the point under the pointer during a drag.
    #[cfg(feature = "udev")]
    #[test]
    fn a_held_window_keeps_its_grab_when_another_closes() {
        crate::test_panels::isolated("overview::tests::a_held_window_keeps_its_grab_when_another_closes", || {
            let mut rig = crate::test_panels::Rig::start();
            let _held = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 0);
            let mut others = [2, 4].map(|n| crate::input_handler::touch_input_tests::Window::framed(&mut rig, n));
            // (Each on its own, as an app's windows are when it isn't set
            // to group them: not tabs of one window.)
            for w in rig.state.all_windows() {
                *w.meta().grouping.borrow_mut() = crate::shell::groups::Grouping::Alone;
            }
            for other in &mut others {
                other.app_id(&mut rig, "olo.test.touch-0");
            }
            let id = rig.state.space.elements().find(|w| w.overview_name().0 == "Amber").unwrap().id();
            rig.state.open_app_overview("olo.test.touch-0".into());
            assert_eq!(rig.state.overview_info().windows.len(), 3);
            let place = |state: &crate::state::AnvilState<crate::test_panels::TestBackend>| state.overview.as_ref().unwrap().cells.iter().find(|c| c.window.id() == id).unwrap().to;
            let held = |state: &crate::state::AnvilState<crate::test_panels::TestBackend>| {
                let o = state.overview.as_ref().unwrap();
                let d = o.drag.as_ref().filter(|d| d.moved).expect("the window was not being dragged");
                let cell = o.cells.iter().find(|c| c.window.id() == id).unwrap();
                let r = o.drawn_at(cell, 1.0, Instant::now());
                ((d.at.x - r.loc.x) / r.size.w, (d.at.y - r.loc.y) / r.size.h)
            };
            let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
            let first = place(&rig.state);
            let (x, y) = (first.loc.x + first.size.w / 3.0, first.loc.y + first.size.h / 3.0);
            rig.state.warp_pointer((x, y).into());
            rig.state.overview_pointer();
            assert!(rig.state.overview_button(0x110, true));
            others[0].accept_close(&mut rig);
            // (The rig's first tick: one runs at most each `TICK`.)
            rig.state.tick();
            let second = place(&rig.state);
            assert_ne!(first, second, "the held window's place didn't change");
            rig.state.warp_pointer((x + 2.0, y + 1.0).into());
            rig.state.overview_pointer();
            assert!(rig.state.overview.as_ref().unwrap().drag.as_ref().is_some_and(|d| !d.moved), "a press became a drag without moving");
            rig.state.warp_pointer((x + 40.0, y + 10.0).into());
            rig.state.overview_pointer();
            assert!(near(held(&rig.state), (1.0 / 3.0, 1.0 / 3.0)), "the picture pressed moved under the pointer: {:?}", held(&rig.state));
            others[1].accept_close(&mut rig);
            // (What the tick does when the windows change.)
            rig.state.overview_names_changed();
            assert_ne!(second, place(&rig.state), "the held window's place didn't change");
            assert!(near(held(&rig.state), (1.0 / 3.0, 1.0 / 3.0)), "the picture dragged moved under the pointer: {:?}", held(&rig.state));
        });
    }

    /// A new title in the app Overview changes only a caption: nothing is
    /// laid out again, so the settled overview draws no frames for it. A
    /// layout made again for a title fails here.
    #[cfg(feature = "udev")]
    #[test]
    fn a_new_title_leaves_the_app_overview_at_rest() {
        crate::test_panels::isolated("overview::tests::a_new_title_leaves_the_app_overview_at_rest", || {
            let mut rig = crate::test_panels::Rig::start();
            let mut window = crate::input_handler::touch_input_tests::Window::framed(&mut rig, 0);
            rig.state.open_app_overview("olo.test.touch-0".into());
            rig.state.overview.as_mut().unwrap().opened -= OPEN;
            assert!(!rig.state.keeps_awake());
            window.title(&mut rig, "Garden");
            rig.state.overview_names_changed();
            assert_eq!(rig.state.overview_info().windows[0].title, "Garden");
            assert!(!rig.state.keeps_awake(), "a new title laid the app Overview out again");
        });
    }

    /// Down still navigates rows in both switchers. Only the app
    /// switcher can open App Overview from the bottom row.
    #[cfg(feature = "udev")]
    #[test]
    fn down_on_twitchers_bottom_row_opens_the_chosen_apps_windows() {
        crate::test_panels::isolated("overview::tests::down_on_twitchers_bottom_row_opens_the_chosen_apps_windows", || {
            let mut rig = crate::test_panels::Rig::start();
            // Workspace 1: app 0's two windows. Workspace 2: apps 1 and 2.
            let mut windows: Vec<_> = (0..4).map(|n| crate::input_handler::touch_input_tests::Window::framed(&mut rig, n)).collect();
            windows[3].app_id(&mut rig, "olo.test.touch-0");
            for w in rig.state.all_windows() {
                *w.meta().grouping.borrow_mut() = crate::shell::groups::Grouping::Alone;
            }
            let of = |state: &crate::state::AnvilState<crate::test_panels::TestBackend>, app: &str| state.all_windows().into_iter().filter(|w| w.app_id() == app).collect::<Vec<_>>();
            for app in ["olo.test.touch-1", "olo.test.touch-2"] {
                let w = of(&rig.state, app)[0].clone();
                rig.state.move_to_workspace(&w, 1);
            }
            let first = of(&rig.state, "olo.test.touch-0")[0].clone();
            rig.state.restore(&first);

            // (The keymap's actions for ⌘`, ↓, Esc, ⌘Tab, ↑ and letting go
            // of ⌘: `keymap_action`.)
            rig.state.twitch_step(false, true, false);
            assert_eq!(rig.state.twitch.as_ref().map(|t| t.rows.len()), Some(1));
            rig.state.twitch_move(0, 1);
            assert!(rig.state.twitch.is_some() && rig.state.overview.is_none(), "↓ in ⌘` opened an overview");
            rig.state.twitch_cancel();

            rig.state.twitch_step(true, true, false);
            rig.state.twitch_move(0, -1);
            assert_eq!(rig.state.twitch.as_ref().map(|t| (t.rows.len(), t.row)), Some((2, 0)));
            rig.state.twitch_move(0, 1);
            let t = rig.state.twitch.as_ref().expect("↓ off the top row put Twitcher away");
            assert_eq!(t.row, 1);
            assert!(rig.state.overview.is_none());
            let chosen = rig.state.window_by_id(t.rows[1].1[t.index]).unwrap().app_id();
            rig.state.twitch_move(0, 1);
            assert!(rig.state.twitch.is_none());
            let o = rig.state.overview.as_ref().expect("↓ on the bottom row opened no overview");
            assert_eq!(o.app.as_deref(), Some(chosen.as_str()));
            assert_eq!(rig.state.overview_info().windows.len(), 1);
            rig.state.twitch_done();
            assert!(rig.state.overview.as_ref().is_some_and(|o| !o.leaving()), "letting go of ⌘ put the app Overview away");
        });
    }

    #[test]
    fn settled_overview_lets_the_displays_rest() {
        crate::test_panels::isolated("overview::tests::settled_overview_lets_the_displays_rest", || {
            let mut rig = crate::test_panels::Rig::start();
            let state = &mut rig.state;
            assert!(!state.keeps_awake());
            state.open_overview();
            let o = state.overview.as_mut().unwrap();
            assert!(o.animating(o.opened));
            o.opened -= OPEN;
            assert!(!state.keeps_awake(), "a still overview kept both displays drawing");
            state.overview_resized();
            let o = state.overview.as_mut().unwrap();
            assert!(o.animating(o.moved_at.unwrap()));
            *o.moved_at.as_mut().unwrap() -= OPEN;
            assert!(!state.keeps_awake(), "the last move kept the overview drawing");
            state.close_overview(None);
            assert!(state.keeps_awake());
            state.overview.as_mut().unwrap().closing.as_mut().unwrap().0 -= CLOSE;
            state.overview_tick();
            assert!(!state.keeps_awake());
        });
    }

    #[test]
    fn one_pane_fills_the_area() {
        let p = panes(r(0.0, 0.0, 1600.0, 1024.0), 1, 1.6);
        assert_eq!(p.len(), 1);
        // As high as it can be under its name, as wide as that allows.
        assert_eq!(p[0].size.h, 1000.0);
        assert_eq!(p[0].size.w, 1600.0);
        assert_eq!(p[0].loc, (0.0, LABEL).into());
    }

    #[test]
    fn panes_in_the_grid_that_makes_them_biggest() {
        let area = r(0.0, 0.0, 1600.0, 1000.0);
        let p = panes(area, 4, 1.6);
        assert_eq!(p.len(), 4);
        // Two by two beats four in a row or one above another.
        assert_eq!(p[0].loc.y, p[1].loc.y);
        assert!(p[2].loc.y > p[0].loc.y);
        for q in &p {
            assert!((q.size.w / q.size.h - 1.6).abs() < 1e-9);
            assert!(area.contains_rect(*q));
        }
        // Three: a short last row, centred.
        let p = panes(area, 3, 1.6);
        let middle = p[2].loc.x + p[2].size.w / 2.0;
        assert!((middle - 800.0).abs() < 1e-6, "{middle}");
    }

    #[test]
    fn windows_spread_without_covering_each_other() {
        let pane = r(0.0, 0.0, 800.0, 500.0);
        // Three windows on top of each other.
        let frames = [r(100.0, 100.0, 900.0, 600.0), r(150.0, 150.0, 900.0, 600.0), r(200.0, 120.0, 400.0, 300.0)];
        let (out, caption) = spread(pane, &frames, 0.5, Caption::minimum_width(1.0));
        assert_eq!(caption, CAPTION);
        for (i, mut a) in out.iter().copied().enumerate() {
            a.size.h += CAPTION;
            assert!(pane.contains_rect(a), "{a:?}");
            for mut b in out[i + 1..].iter().copied() {
                b.size.h += CAPTION;
                assert!(!a.overlaps(b), "{a:?} {b:?}");
            }
        }
        // One scale for all: their sizes keep their proportions.
        let s = out[0].size.w / 900.0;
        assert!((out[2].size.w / 400.0 - s).abs() < 1e-9);
        assert!(s <= 0.5);
    }

    #[test]
    fn dense_workspace_keeps_all_nine_windows_pickable() {
        // Five workspaces at 640 × 400 and eight at 800 × 500, both
        // below a 26 pt Deskbar. The last pane fits two caption rows
        // only by shrinking every picture below the width of a caption.
        let frames = [r(0., 0., 400., 240.); 9];
        for (w, h) in [(113.28, 58.8), (122.67, 64.67), (140., 84.)] {
            let pane = r(0., 0., w + 2. * SPACING, h + 2. * SPACING);
            let (pictures, caption) = spread(pane, &frames, 0.22, Caption::minimum_width(2.));
            assert_eq!(caption, 0.);
            assert_eq!(pictures.len(), frames.len());
            for (i, picture) in pictures.iter().enumerate() {
                assert!(picture.size.w >= 14. && picture.size.h >= 8., "{pane:?} {picture:?}");
                assert!(pane.contains_rect(*picture));
                assert!(pictures[i + 1..].iter().all(|other| !picture.overlaps(*other)));
            }
        }
    }

    #[test]
    fn a_lone_window_keeps_to_the_most() {
        let pane = r(0.0, 0.0, 800.0, 500.0);
        let (out, _) = spread(pane, &[r(0.0, 0.0, 400.0, 300.0)], 0.5, Caption::minimum_width(1.0));
        assert_eq!(out[0].size, (200.0, 150.0).into());
        // Centred.
        assert_eq!(out[0].loc, (300.0, 175.0 - CAPTION / 2.).into());
    }
}
