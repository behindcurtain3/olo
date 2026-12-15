//! Status's Fleet view: the tree as an armada at sea, seen from above (Ben,
//! 2026-12-04: "… shows in real time what's flowing between them and who is working on
//! what etc and it should be interactive so clicking on something takes you to that
//! agent/terminal etc"; 2026-12-05, of the isometric chart it was at first: "the isometric
//! fleet view looks silly. just make it a 2d top-down type thing").
//!
//! - **The fleet sails to the right, the lead ahead.** The lead is the flagship (longer,
//!   three masts) at the right; the agents it started sail astern of it, a generation a
//!   column, those of one parent abreast, each parent beside the middle of its own. A
//!   ship is under sail (its sails set, a wake behind it) while its agent works, its sails
//!   furled while it rests, faded once it has ended. Under it: its state's mark, its name
//!   and what it says it is doing.
//! - **The harbour is at the left**, where the fleet put out from: on its land the vault,
//!   the Token Pool and the jobs' crane (a crate on its hook while a job runs); terminals
//!   are launches moored stern-to at its quay, and a screen no agent has is a barge moored
//!   there. An agent's screen is a barge in tow behind its ship.
//! - **What passes** is drawn as it happens, from the daemon's events: a message goes
//!   from its sender's ship to its reader's (from the quay, where a person sent it), a job
//!   from the ship that asked to the crane and its result back, and a ship that waits for
//!   another is tied to it by a dashed line for as long as it waits. The last few are
//!   listed under the chart.
//! - **A click goes there**: to the agent or terminal, the screen, the jobs, the pool,
//!   the vault. Each is a button to agents, named with what the chart shows of it.
//!
//! Nothing moves while nothing passes: a timer runs only while something is in flight.
//! Everything is drawn here, flat, from paths in colours of the look that is on: nothing
//! is scaled from a bitmap, and nothing waits to be made at a new size. Where the
//! formation and the harbour don't fit the well (a short tile, a narrow one with a large
//! fleet) the ships are in rows and the harbour gives way: its buildings are the tabs
//! beside this one.

use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

use olo_armada_proto::{EventKind, RemoteScreenInfo};
use olo_kit::{MouseDownEvent, MouseMoveEvent, PathBuilder, Point};

use super::*;
use crate::board::BoardMsg;

/// Something on the chart that can be gone to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot {
    Agent(String),
    Screen(String),
    Quay,
    Pool,
    Vault,
}

/// Where something that passes comes from or goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum End {
    Spot(Spot),
    /// The person (a message they sent): from the quay.
    Shore,
}

/// Something passing between two places, drawn while it does.
struct Flow {
    from: End,
    to: End,
    began: Instant,
    /// A warning's (an approval or a question asked): a ring about the ship, not a passage.
    ring: bool,
}

/// A passage's way on the chart: cubic curves end to end (a straight run is one too), and
/// how much of it is left (1 while it passes, to 0 as its trace goes).
type Way = (Vec<[Point<Pixels>; 4]>, f32);

/// The point at `t` (0 to 1) along a cubic curve.
fn on_curve(c: &[Point<Pixels>; 4], t: f32) -> Point<Pixels> {
    let u = 1.0 - t;
    let (a, b, d, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    point(c[0].x * a + c[1].x * b + c[2].x * d + c[3].x * e, c[0].y * a + c[1].y * b + c[2].y * d + c[3].y * e)
}

/// A quadratic curve, bent to `ctrl`, as the cubic that draws it.
fn cubic_of(from: Point<Pixels>, ctrl: Point<Pixels>, to: Point<Pixels>) -> [Point<Pixels>; 4] {
    let toward = |a: Point<Pixels>, b: Point<Pixels>| point(a.x + (b.x - a.x) * (2.0 / 3.0), a.y + (b.y - a.y) * (2.0 / 3.0));
    [from, toward(from, ctrl), toward(to, ctrl), to]
}

/// A straight run, as a cubic.
fn straight(from: Point<Pixels>, to: Point<Pixels>) -> [Point<Pixels>; 4] {
    cubic_of(from, point((from.x + to.x) / 2.0, (from.y + to.y) / 2.0), to)
}

/// A way flattened into short runs (half a point at most): the points along it.
fn flattened(pieces: &[[Point<Pixels>; 4]]) -> Vec<Point<Pixels>> {
    let mut points = vec![];
    for piece in pieces {
        // (Its length, near enough, from a coarse polyline: as many steps again.)
        let rough = (1..=16).map(|k| on_curve(piece, k as f32 / 16.0)).fold((piece[0], 0.0f32), |(last, sum), p| (p, sum + f32::from(p.x - last.x).hypot(f32::from(p.y - last.y)))).1;
        let steps = ((rough * 2.0).ceil() as usize).clamp(4, 4000);
        if points.is_empty() {
            points.push(piece[0]);
        }
        points.extend((1..=steps).map(|k| on_curve(piece, k as f32 / steps as f32)));
    }
    points
}

/// The point `t` (0 to 1) of the way along `points`, by length.
fn along_way(points: &[Point<Pixels>], t: f32) -> Point<Pixels> {
    let lengths: Vec<f32> = points.windows(2).map(|w| f32::from(w[1].x - w[0].x).hypot(f32::from(w[1].y - w[0].y))).collect();
    let mut left = lengths.iter().sum::<f32>() * t.clamp(0.0, 1.0);
    for (k, step) in lengths.iter().enumerate() {
        if left <= *step && *step > 0.0 {
            let f = left / step;
            return point(points[k].x + (points[k + 1].x - points[k].x) * f, points[k].y + (points[k + 1].y - points[k].y) * f);
        }
        left -= step;
    }
    points.last().copied().unwrap_or(point(px(0.0), px(0.0)))
}

/// A dashed line along a way, its dashes and gaps measured along it (5 points on, 4
/// off), left out where it would pass through what is in `keep` (a caption and the room
/// round it, another ship's ring): it passes behind them, with water either side. Cut off
/// by a caption's halo alone, the dashes ran up to each word and struck it through; a
/// dash a whole step on or off at a time, the steps fixed in number, ran into solid lines.
fn dashed_way(g: &mut Painter, pieces: &[[Point<Pixels>; 4]], ink: Hsla, width: f32, keep: &[Bounds<Pixels>]) {
    let (on, off) = (5.0f32, 4.0f32);
    let points = flattened(pieces);
    let mut path = PathBuilder::stroke(px(width));
    let (mut along, mut pen_down, mut drew) = (0.0f32, false, false);
    for w in points.windows(2) {
        let (last, here) = (w[0], w[1]);
        let step = f32::from(here.x - last.x).hypot(f32::from(here.y - last.y));
        let mid = point((here.x + last.x) / 2.0, (here.y + last.y) / 2.0);
        let dash = ((along + step / 2.0) % (on + off)) < on;
        if dash && !keep.iter().any(|b| b.contains(&mid)) {
            if !pen_down {
                path.move_to(last);
                pen_down = true;
            }
            path.line_to(here);
            drew = true;
        } else {
            pen_down = false;
        }
        along += step;
    }
    if drew && let Ok(path) = path.build() {
        g.paint_path(path, ink);
    }
}

/// A quarter turn of radius `r` from `from`, heading `(dx, dy)` (a unit step along an
/// axis), to heading `(ex, ey)`: a cubic of the circle's.
fn quarter(from: Point<Pixels>, (dx, dy): (f32, f32), (ex, ey): (f32, f32), r: f32) -> [Point<Pixels>; 4] {
    const K: f32 = 0.552_284_8;
    let to = point(from.x + px((dx + ex) * r), from.y + px((dy + ey) * r));
    [from, point(from.x + px(dx * K * r), from.y + px(dy * K * r)), point(to.x - px(ex * K * r), to.y - px(ey * K * r)), to]
}

/// How long a passage takes, and how long its trace stays after.
const PASSAGE: Duration = Duration::from_millis(1600);
const TRACE: Duration = Duration::from_millis(700);

/// The harbour's land, across: its buildings and their names, and the quay's stone.
const LAND_W: f32 = 108.0;

/// The flagship's length, a ship's being 1.
const FLAGSHIP: f32 = 1.18;

/// Half the height of the ring about a ship of length `len` (its beam 0.3 of that, its
/// sails set 1.25 of its beam across: the flagship's yards, 1.18 as long, are 4 points
/// inside the ring of a ship of its fleet's length).
fn ship_ring_y(len: f32) -> f32 {
    0.23 * len + 4.0
}

/// Room outside a thing's ring for the rings of the one chosen and the one pointed at:
/// on the ring itself they made one muddy ring with the amber of one that needs the
/// person.
const RING_OUT: f32 = 4.0;

/// The crane's drawing, as deep as a building is wide.
const CRANE_DEEP: f32 = 0.68;

/// The person's flag on the quay, at the land's foot, and its name: where their
/// messages leave from.
const YOU_H: f32 = 34.0;

/// What a placed thing is drawn as.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    /// An agent's ship: the flagship (a lead's) or a ship; under sail while it works.
    Ship {
        flagship: bool,
        under_sail: bool,
    },
    /// A terminal.
    Launch,
    /// A screen.
    Barge,
    Vault,
    Pool,
    /// The jobs' crane: a crate on its hook while one runs, its jib reaching `jib` points
    /// right of its middle, over the quay's edge.
    Crane {
        busy: bool,
        jib: f32,
    },
}

/// One thing as the chart has it placed.
#[derive(Clone)]
struct Placed {
    spot: Spot,
    look: Look,
    /// Its middle.
    at: Point<Pixels>,
    /// How long it is, bow to stern (a building: across), and how wide.
    len: f32,
    beam: f32,
    faded: bool,
    name: SharedString,
    under: SharedString,
    mark: Option<StatusMark>,
    /// Whether its name is written under it.
    labelled: bool,
    /// How wide its name and what it says may be.
    room: f32,
    /// Its name and what it says are set from here (a boat at the quay: along the quay's
    /// edge), not centred under it.
    caption_left: Option<f32>,
    /// Where its name and what it says were written, once drawn.
    said: Option<Bounds<Pixels>>,
    /// It needs the person (an approval or a question asked, or a decision of its own
    /// on the board): ringed in amber where it lies.
    needs: bool,
    /// Something of its own on the board is a decision for the person or is blocked: an
    /// amber mark after its name.
    flagged: bool,
    /// A barge in tow: where its line is made fast at the ship's stern.
    towed_by: Option<Point<Pixels>>,
    /// The x of open water astern of it, clear of its column's ships, wakes and words:
    /// where a passage of the person's rises to it.
    astern: f32,
    /// Where its mark is, once drawn, if that mark turns (work seen happening): drawn
    /// there by a drawing of its own over the chart, so a turn draws that ring alone,
    /// never the chart (`ArmadaApp::paint_fleet_turning`).
    turning_at: Option<Point<Pixels>>,
}

impl Placed {
    /// Its drawing: a ship's from its stern to its bowsprit's end, as wide as its sails
    /// set.
    fn rect(&self) -> Bounds<Pixels> {
        let (back, ahead, h) = match self.look {
            Look::Ship { .. } => (self.len / 2.0, 0.58 * self.len, 1.25 * self.beam),
            _ => (self.len / 2.0, self.len / 2.0, self.beam),
        };
        Bounds { origin: point(self.at.x - px(back), self.at.y - px(h / 2.0)), size: size(px(back + ahead), px(h)) }
    }

    /// All of it: its drawing with its name and what it says under it, which the pointer
    /// presses too.
    fn reach(&self) -> Bounds<Pixels> {
        match self.said {
            Some(said) => self.rect().union(&said),
            None => self.rect(),
        }
    }

    /// The ring it lies in when chosen, pointed at or needing the person: its half
    /// width and half height. Its name is written under it.
    fn ring(&self) -> (f32, f32) {
        match self.look {
            // (As deep for the flagship as for a ship: their names are on one line where
            // they sail abreast. Its sails, wider, are still inside it.)
            Look::Ship { flagship, .. } => (0.6 * self.len + 4.0, ship_ring_y(if flagship { self.len / FLAGSHIP } else { self.len })),
            Look::Launch | Look::Barge | Look::Vault | Look::Pool | Look::Crane { .. } => (self.len / 2.0 + 5.0, self.beam / 2.0 + 5.0),
        }
    }

    /// The middle of the line its name is written on: under its ring and the room
    /// outside it.
    fn name_line(&self) -> Pixels {
        self.at.y + px(self.ring().1 + RING_OUT + 10.0)
    }

    fn on_land(&self) -> bool {
        matches!(self.look, Look::Vault | Look::Pool | Look::Crane { .. })
    }
}

/// The chart as laid out in a well.
struct Chart {
    placed: Vec<Placed>,
    /// A ship's length.
    z: f32,
    /// Lines of what a ship says, under its name.
    under_lines: usize,
    /// How many the well had no room for.
    more: usize,
    /// Whether who waits for whom is drawn (in formation; in rows a tie crossed the
    /// names between).
    tied: bool,
    /// The harbour's land, where it is shown: its right edge is the quay's.
    land: Option<Bounds<Pixels>>,
    /// The person's flag on the quay, where it is shown: their messages leave from it.
    you: Option<Point<Pixels>>,
    /// The harbour in words, at the foot, where the well has no room to draw it: what was
    /// on it (a job running) went without a trace.
    harbour_said: Option<String>,
}

#[derive(Default)]
pub struct Fleet {
    hover: Option<Spot>,
    flows: Vec<Flow>,
    tick: Option<olo_kit::TimerId>,
    /// The latest of what passed, the newest first: when, and what.
    signals: VecDeque<(chrono::NaiveTime, String)>,
    /// The chart as it was last drawn, for the pointer.
    placed: Rc<RefCell<Vec<Placed>>>,
    /// The tree's jobs and the slots asked for and not yet answered; and asked again
    /// meanwhile, to be asked once more as that answer comes ([`ArmadaApp::reload_jobs`]).
    jobs_asking: bool,
    jobs_again: bool,
}

impl Fleet {
    /// Another tree is shown: what passed, and what is passing, were the last one's (its
    /// messages were listed under a tree with none of its agents).
    pub fn tree_changed(&mut self) {
        self.signals.clear();
        self.flows.clear();
        self.hover = None;
    }

    pub fn new_connection(&mut self) {
        self.jobs_asking = false;
        self.jobs_again = false;
    }
}

#[derive(Clone)]
pub enum FleetMsg {
    Over(Point<Pixels>),
    Left,
    Pressed(Point<Pixels>),
    Tick,
}

/// The sea's colour, its waves' and the land's, of the look that is on.
fn sea(p: &olo_theme::Palette) -> (Rgba, Rgba, Rgba) {
    let dark = p.mode == ThemeMode::Dark;
    let water = olo_theme::mix(p.document_background, [0x2f, 0x7f, 0xe6, 0xFF], if dark { 0.22 } else { 0.13 });
    let wave = olo_theme::mix(water, if dark { olo_theme::WHITE } else { [0x1f, 0x58, 0xc8, 0xFF] }, if dark { 0.10 } else { 0.14 });
    // (At night a dark warm earth: mixed from the night's blue ground it was a khaki on
    // which quiet words were 2.9:1; they are 4.9:1 on this.)
    let sand = if dark { [0x3B, 0x34, 0x2A, 0xFF] } else { olo_theme::mix(p.document_background, [0xe9, 0xc9, 0x7f, 0xFF], 0.62) };
    (water, wave, sand)
}

/// The neutral ink of what passes (a trace, a tether): slate, never a status colour.
fn slate(p: &olo_theme::Palette) -> Rgba {
    if p.mode == ThemeMode::Dark { [0x8C, 0x9D, 0xB3, 0xFF] } else { [0x5E, 0x6E, 0x84, 0xFF] }
}

/// What the chart is drawn in, of the look that is on. A ship is wood and canvas, a
/// building slate: none of a status's colours, which are the marks' by the names.
struct Inks {
    water: Hsla,
    /// What lies on the land and the stone and over the water: a pole, a bollard, a
    /// mooring or tow line (the hull's dark line ink was 1.2:1 on the night's stone).
    rope: Hsla,
    hull: Hsla,
    deck: Hsla,
    plank: Hsla,
    line: Hsla,
    sail: Hsla,
    furled: Hsla,
    sail_line: Hsla,
    wake: Hsla,
    roof: Hsla,
    slate: Hsla,
    steel: Hsla,
    stone: Hsla,
    edge: Hsla,
    cargo: Hsla,
    screen: Hsla,
    glare: Hsla,
    steel_box: Hsla,
    keyhole: Hsla,
    glass: Hsla,
    coin: Hsla,
    coin_edge: Hsla,
}

fn inks(p: &olo_theme::Palette, water: Rgba, sand: Rgba) -> Inks {
    use olo_theme::{BLACK, WHITE, mix};
    let dark = p.mode == ThemeMode::Dark;
    let hull: Rgba = if dark { [0x8A, 0x62, 0x3E, 0xFF] } else { [0xA8, 0x74, 0x46, 0xFF] };
    let deck: Rgba = if dark { [0xB3, 0x90, 0x66, 0xFF] } else { [0xDC, 0xBA, 0x8C, 0xFF] };
    let sail: Rgba = if dark { [0xE4, 0xDE, 0xD0, 0xFF] } else { [0xFF, 0xFC, 0xF4, 0xFF] };
    let sail_line: Rgba = if dark { [0x6E, 0x68, 0x5C, 0xFF] } else { [0x9A, 0x8E, 0x78, 0xFF] };
    let slate = slate(p);
    Inks {
        water: style::c(water),
        rope: style::c(if dark { slate } else { [0x4E, 0x35, 0x20, 0xFF] }),
        hull: style::c(hull),
        deck: style::c(deck),
        plank: style::c(mix(deck, hull, 0.4)),
        line: style::c(if dark { [0x24, 0x18, 0x0E, 0xFF] } else { [0x4E, 0x35, 0x20, 0xFF] }),
        sail: style::c(sail),
        furled: style::c(mix(sail, sail_line, 0.25)),
        sail_line: style::c(sail_line),
        // (White foam on the night's sea; by day a deeper blue: white on the pale water
        // was 1.1:1, and a ship under way looked moored.)
        wake: if dark { style::c(WHITE).opacity(0.3) } else { style::c(mix(water, [0x1F, 0x58, 0xC8, 0xFF], 0.35)) },
        roof: style::c(if dark { mix(slate, BLACK, 0.3) } else { mix(slate, WHITE, 0.5) }),
        slate: style::c(slate),
        steel: style::c(if dark { mix(slate, WHITE, 0.2) } else { mix(slate, WHITE, 0.66) }),
        stone: style::c(mix(sand, BLACK, 0.2)),
        edge: style::c(mix(sand, BLACK, 0.5)),
        cargo: style::c(if dark { [0xA5, 0x74, 0x42, 0xFF] } else { [0xC8, 0x8F, 0x52, 0xFF] }),
        screen: style::c(if dark { [0x14, 0x1B, 0x24, 0xFF] } else { [0x25, 0x31, 0x40, 0xFF] }),
        glare: style::c(WHITE).opacity(0.35),
        steel_box: style::c([0x4F, 0x5D, 0x70, 0xFF]),
        keyhole: style::c([0xDC, 0xE3, 0xEC, 0xFF]),
        glass: style::c(if dark { [0x9F, 0xB8, 0xCC, 0xFF] } else { [0xD4, 0xE6, 0xF2, 0xFF] }),
        coin: style::c([0xEF, 0xCB, 0x68, 0xFF]),
        coin_edge: style::c([0x9A, 0x6E, 0x1E, 0xFF]),
    }
}

fn pt(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

/// A shape, filled and outlined: `add` makes its path.
fn shape(g: &mut Painter, add: impl Fn(&mut PathBuilder), fill: Option<Hsla>, line: Option<(Hsla, Pixels)>) {
    if let Some(color) = fill {
        let mut path = PathBuilder::fill();
        add(&mut path);
        if let Ok(path) = path.build() {
            g.paint_path(path, color);
        }
    }
    if let Some((color, width)) = line {
        let mut path = PathBuilder::stroke(width);
        add(&mut path);
        if let Ok(path) = path.build() {
            g.paint_path(path, color);
        }
    }
}

fn stroke_line(g: &mut Painter, from: Point<Pixels>, to: Point<Pixels>, color: Hsla, width: Pixels) {
    shape(
        g,
        |path| {
            path.move_to(from);
            path.line_to(to);
        },
        None,
        Some((color, width)),
    );
}

/// A hull seen from above, its bow to the right: `a` half its length, `b` half its beam,
/// a fine bow and a square stern.
fn add_hull(path: &mut PathBuilder, cx: f32, cy: f32, a: f32, b: f32) {
    path.move_to(pt(cx + a, cy));
    path.cubic_bezier_to(pt(cx + 0.05 * a, cy - b), pt(cx + 0.78 * a, cy - 0.62 * b), pt(cx + 0.38 * a, cy - b));
    path.line_to(pt(cx - 0.72 * a, cy - 0.96 * b));
    path.cubic_bezier_to(pt(cx - a, cy - 0.6 * b), pt(cx - 0.88 * a, cy - 0.94 * b), pt(cx - a, cy - 0.8 * b));
    path.line_to(pt(cx - a, cy + 0.6 * b));
    path.cubic_bezier_to(pt(cx - 0.72 * a, cy + 0.96 * b), pt(cx - a, cy + 0.8 * b), pt(cx - 0.88 * a, cy + 0.94 * b));
    path.line_to(pt(cx + 0.05 * a, cy + b));
    path.cubic_bezier_to(pt(cx + a, cy), pt(cx + 0.38 * a, cy + b), pt(cx + 0.78 * a, cy + 0.62 * b));
    path.close();
}

fn add_ellipse(path: &mut PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32) {
    const K: f32 = 0.552_284_8;
    path.move_to(pt(cx + rx, cy));
    path.cubic_bezier_to(pt(cx, cy + ry), pt(cx + rx, cy + K * ry), pt(cx + K * rx, cy + ry));
    path.cubic_bezier_to(pt(cx - rx, cy), pt(cx - K * rx, cy + ry), pt(cx - rx, cy + K * ry));
    path.cubic_bezier_to(pt(cx, cy - ry), pt(cx - rx, cy - K * ry), pt(cx - K * rx, cy - ry));
    path.cubic_bezier_to(pt(cx + rx, cy), pt(cx + K * rx, cy - ry), pt(cx + rx, cy - K * ry));
    path.close();
}

/// A box, its corners rounded by `radius`, filled and edged.
/// (`at`: its left, top, width and height.)
fn boxed(g: &mut Painter, at: [f32; 4], radius: f32, ground: Hsla, edge: Hsla, width: Pixels) {
    let [x, y, w, h] = at;
    let r = style::snap(g, Bounds { origin: pt(x, y), size: size(px(w), px(h)) });
    g.paint_quad(fill(r, ground).corner_radii(px(radius)).border_widths(width).border_color(edge));
}

/// One thing on the chart, drawn where it is placed.
fn paint_piece(g: &mut Painter, item: &Placed, ink: &Inks, thin: Pixels) {
    let o = |c: Hsla| if item.faded { c.opacity(c.a * 0.45) } else { c };
    let (cx, cy) = (f32::from(item.at.x), f32::from(item.at.y));
    let (a, b) = (item.len / 2.0, item.beam / 2.0);
    // (A faded boat is laid on the water's own colour: the sea showed through its deck.)
    if item.faded {
        match item.look {
            Look::Ship { .. } | Look::Launch => shape(g, |p| add_hull(p, cx, cy, a, b), Some(ink.water), None),
            Look::Barge => boxed(g, [cx - a, cy - b, 2.0 * a, 2.0 * b], 0.3 * b, ink.water, ink.water, thin),
            _ => {}
        }
    }
    match item.look {
        Look::Ship { flagship, under_sail } => {
            stroke_line(g, pt(cx + 0.9 * a, cy), pt(cx + 1.16 * a, cy), o(ink.line), px(1.0));
            shape(g, |p| add_hull(p, cx, cy, a, b), Some(o(ink.hull)), Some((o(ink.line), thin)));
            shape(g, |p| add_hull(p, cx - 0.04 * a, cy, 0.8 * a, 0.66 * b), Some(o(ink.deck)), None);
            for k in [-0.3f32, 0.3] {
                stroke_line(g, pt(cx - 0.68 * a, cy + k * b), pt(cx + 0.4 * a, cy + k * b), o(ink.plank), thin);
            }
            // (Fewer on a small ship: three sails on thirty points read as a fish-bone.)
            let masts: &[f32] = match (flagship, item.len < 40.0) {
                (true, false) => &[-0.46, 0.0, 0.42],
                (true, true) | (false, false) => &[-0.32, 0.3],
                (false, true) => &[0.0],
            };
            for m in masts {
                let x = cx + m * a;
                if under_sail {
                    // A square sail from its yard, bellied forward by the wind astern, and
                    // wider than the hull, as a yard is.
                    let (half, belly) = (1.25 * b, 0.3 * a);
                    shape(
                        g,
                        |p| {
                            p.move_to(pt(x, cy - half));
                            p.curve_to(pt(x, cy + half), pt(x + 2.0 * belly, cy));
                            p.close();
                        },
                        Some(o(ink.sail)),
                        Some((o(ink.sail_line), thin)),
                    );
                    stroke_line(g, pt(x, cy - half - 1.0), pt(x, cy + half + 1.0), o(ink.line), px(1.0));
                } else {
                    // Furled on its yard: a bundle across the beam.
                    boxed(g, [x - 0.06 * a, cy - 1.04 * b, 0.12 * a, 2.08 * b], 0.06 * a, o(ink.furled), o(ink.sail_line), thin);
                }
                let r = (0.05 * a).max(1.2);
                shape(g, |p| add_ellipse(p, x, cy, r, r), Some(o(ink.line)), None);
            }
        }
        Look::Launch => {
            shape(g, |p| add_hull(p, cx, cy, a, b), Some(o(ink.hull)), Some((o(ink.line), thin)));
            shape(g, |p| add_hull(p, cx - 0.04 * a, cy, 0.8 * a, 0.66 * b), Some(o(ink.deck)), None);
            // Its cabin, a prompt on its roof: a terminal.
            let (x0, w, h) = (cx - 0.46 * a, 0.62 * a, 1.24 * b);
            boxed(g, [x0, cy - h / 2.0, w, h], (0.12 * b).max(1.0), o(ink.sail), o(ink.sail_line), thin);
            let (mx, my, s) = (x0 + 0.3 * w, cy, 0.24 * h);
            shape(
                g,
                |p| {
                    p.move_to(pt(mx - 0.5 * s, my - s));
                    p.line_to(pt(mx + 0.5 * s, my));
                    p.line_to(pt(mx - 0.5 * s, my + s));
                },
                None,
                Some((o(ink.line), px(1.0))),
            );
        }
        Look::Barge => {
            boxed(g, [cx - a, cy - b, 2.0 * a, 2.0 * b], 0.3 * b, o(ink.hull), o(ink.line), thin);
            boxed(g, [cx - 0.82 * a, cy - 0.74 * b, 1.64 * a, 1.48 * b], 0.2 * b, o(ink.deck), o(ink.deck), thin);
            // What it carries: a screen.
            boxed(g, [cx - 0.6 * a, cy - 0.52 * b, 1.2 * a, 1.04 * b], 1.0, o(ink.screen), o(ink.line), thin);
            stroke_line(g, pt(cx - 0.44 * a, cy - 0.22 * b), pt(cx + 0.14 * a, cy - 0.22 * b), o(ink.glare), thin);
        }
        Look::Vault => {
            // A strongbox from above: steel, its lid's bevel, a keyhole.
            let s = item.beam;
            boxed(g, [cx - s / 2.0, cy - s / 2.0, s, s], 3.0, o(ink.steel_box), o(ink.line), thin);
            let i = 0.1 * s;
            boxed(g, [cx - s / 2.0 + i, cy - s / 2.0 + i, s - 2.0 * i, s - 2.0 * i], 2.0, o(ink.steel_box), o(ink.keyhole.opacity(0.45)), thin);
            let (r, top) = (0.11 * s, cy - 0.08 * s);
            shape(g, |p| add_ellipse(p, cx, top, r, r), Some(o(ink.keyhole)), None);
            shape(g, |p| p.add_polygon(&[pt(cx - 0.05 * s, top), pt(cx + 0.05 * s, top), pt(cx + 0.09 * s, cy + 0.2 * s), pt(cx - 0.09 * s, cy + 0.2 * s)], true), Some(o(ink.keyhole)), None);
        }
        Look::Pool => {
            // A jar of coins from above, as the Token Pool's own icon is: its glass, and
            // the coins in it.
            let s = item.beam;
            shape(g, |p| add_ellipse(p, cx, cy, 0.5 * s, 0.5 * s), Some(o(ink.glass)), Some((o(ink.slate), thin)));
            shape(g, |p| add_ellipse(p, cx, cy, 0.4 * s, 0.4 * s), None, Some((o(ink.slate.opacity(0.5)), thin)));
            for (dx, dy) in [(-0.14f32, -0.1f32), (0.12, -0.13), (-0.02, 0.1), (0.17, 0.12)] {
                let (x, y, r) = (cx + dx * s, cy + dy * s, 0.13 * s);
                shape(g, |p| add_ellipse(p, x, y, r, r), Some(o(ink.coin)), Some((o(ink.coin_edge), thin)));
                shape(g, |p| add_ellipse(p, x, y, 0.62 * r, 0.62 * r), None, Some((o(ink.coin_edge.opacity(0.6)), thin)));
            }
        }
        Look::Crane { busy, jib } => {
            let s = item.len;
            // Its counter-jib and weight astern, its jib out over the quay's edge.
            let w = 0.16 * s;
            boxed(g, [cx - 0.62 * s, cy - w / 2.0, 0.62 * s, w], 1.0, o(ink.steel), o(ink.slate), thin);
            boxed(g, [cx - 0.74 * s, cy - 0.17 * s, 0.24 * s, 0.34 * s], 1.0, o(ink.slate), o(ink.slate), thin);
            boxed(g, [cx - 0.32 * s, cy - 0.32 * s, 0.64 * s, 0.64 * s], 2.0, o(ink.roof), o(ink.slate), thin);
            boxed(g, [cx, cy - w / 2.0, jib, w], 1.0, o(ink.steel), o(ink.slate), thin);
            // (Its lattice.)
            let steps = ((jib / (0.9 * w)).floor() as usize).max(2);
            shape(
                g,
                |p| {
                    p.move_to(pt(cx + 0.36 * s, cy - w / 2.0));
                    for k in 1..=steps {
                        let x = cx + 0.36 * s + (jib - 0.36 * s) * k as f32 / steps as f32;
                        p.line_to(pt(x, if k % 2 == 1 { cy + w / 2.0 } else { cy - w / 2.0 }));
                    }
                },
                None,
                Some((o(ink.slate), thin)),
            );
            shape(g, |p| add_ellipse(p, cx, cy, 0.2 * s, 0.2 * s), Some(o(ink.steel)), Some((o(ink.slate), thin)));
            let end = cx + jib;
            if busy {
                let c = 0.3 * s;
                boxed(g, [end - c / 2.0, cy - c / 2.0, c, c], 1.0, o(ink.cargo), o(ink.line), thin);
                stroke_line(g, pt(end - c / 2.0, cy - c / 2.0), pt(end + c / 2.0, cy + c / 2.0), o(ink.line), thin);
                stroke_line(g, pt(end - c / 2.0, cy + c / 2.0), pt(end + c / 2.0, cy - c / 2.0), o(ink.line), thin);
            } else {
                let r = 0.07 * s;
                shape(g, |p| add_ellipse(p, end, cy, r, r), None, Some((o(ink.rope), px(1.0))));
            }
        }
    }
}

impl ArmadaApp {
    /// What passed, from one of the daemon's events: drawn if the chart shows, listed
    /// either way.
    pub(crate) fn fleet_event(&mut self, ev: &olo_armada_proto::ArmadaEvent, cx: &mut Cx<Self>) {
        if self.active_tree.as_deref() != Some(ev.tree_id.as_str()) {
            return;
        }
        let agent = |handle: &Option<String>| handle.clone().map(|h| End::Spot(Spot::Agent(h)));
        let (flow, said) = match ev.kind {
            EventKind::PeerMessage | EventKind::RelayedMessage => {
                let to = ev.handle.clone().unwrap_or_default();
                let sender = ev.payload.get("envelope").and_then(|e| e.get("sender_agent")).and_then(|s| s.as_str()).map(str::to_owned);
                // (Between two projects' leads: listed with the other project named, and
                // nothing drawn, its other end not among this project's agents.)
                let text = |k: &str| ev.payload.get(k).and_then(|v| v.as_str()).filter(|v| !v.is_empty());
                let from_tree = ev.payload.get("envelope").and_then(|e| e.get("sender_tree")).and_then(|s| s.as_str()).filter(|t| !t.is_empty() && *t != ev.tree_id);
                match (text("to_project").zip(text("to")), from_tree.zip(sender.as_deref())) {
                    (Some((project, theirs)), _) => (None, olo_kit::tr!("{} → {}: message", to, format!("{project}/{theirs}"))),
                    (None, Some((project, from))) => (None, olo_kit::tr!("{} → {}: message", format!("{project}/{from}"), to)),
                    (None, None) => {
                        let said = match &sender {
                            Some(from) => olo_kit::tr!("{} → {}: message", from, to),
                            None => olo_kit::tr!("You → {}: message", to),
                        };
                        let from = sender.map_or(End::Shore, |h| End::Spot(Spot::Agent(h)));
                        (Some((from, End::Spot(Spot::Agent(to)), false)), said)
                    }
                }
            }
            EventKind::JobStarted | EventKind::JobFinished => {
                // (The jobs and the slots they hold are not told of as they change: asked for.)
                self.reload_jobs(cx);
                let name = ev.payload.get("name").and_then(|n| n.as_str()).unwrap_or(olo_kit::words::tr("a job"));
                let by = ev.handle.as_deref().map(|h| format!(" ({h})")).unwrap_or_default();
                if ev.kind == EventKind::JobStarted {
                    (agent(&ev.handle).map(|from| (from, End::Spot(Spot::Quay), false)), format!("{}{by}", olo_kit::tr!("Job {} started", name)))
                } else {
                    // (Each end its own sentence, in the person's language.)
                    let how = match ev.payload.get("status").and_then(|s| s.as_str()) {
                        Some("succeeded") => olo_kit::tr!("Job {} passed", name),
                        Some("cancelled") => olo_kit::tr!("Job {} was cancelled", name),
                        _ => match ev.payload.get("exit_code").and_then(|c| c.as_i64()) {
                            Some(code) => olo_kit::tr!("Job {} failed (exit {})", name, code),
                            None => olo_kit::tr!("Job {} failed", name),
                        },
                    };
                    (agent(&ev.handle).map(|to| (End::Spot(Spot::Quay), to, false)), format!("{how}{by}"))
                }
            }
            // (A job asking at its terminal, or writing again: its record changed, its row's
            // "Asking" with it. Activity has the line.)
            EventKind::SlotAcquired | EventKind::SlotReleased | EventKind::JobAsking | EventKind::JobArchived => {
                self.reload_jobs(cx);
                return;
            }
            // (A slot's new size, told in every tree: the slots' table shows it, the list says it.)
            EventKind::SlotSet => {
                self.reload_jobs(cx);
                (None, ev.summary.clone())
            }
            EventKind::ApprovalNeeded | EventKind::QuestionNeeded | EventKind::Escalation | EventKind::CutOff => (agent(&ev.handle).map(|at| (at.clone(), at, true)), ev.summary.clone()),
            EventKind::SocketsRemade => (None, ev.summary.clone()),
            EventKind::AgentStarted | EventKind::AgentDone | EventKind::AgentExited | EventKind::BoardUpdated | EventKind::ResumeMismatch | EventKind::HeldMessageStale => (None, ev.summary.clone()),
            _ => return,
        };
        let fleet = &mut self.board_pane.fleet;
        fleet.signals.push_front((chrono::Local::now().time(), said.replace('`', "")));
        fleet.signals.truncate(40);
        let showing = self.tab == MainTab::Board && self.board_pane.view == crate::board::BoardView::Fleet;
        if showing {
            if let Some((from, to, ring)) = flow {
                fleet.flows.push(Flow { from, to, began: Instant::now(), ring });
                if fleet.tick.is_none() {
                    fleet.tick = Some(cx.every(Duration::from_millis(33), || Msg::Board(BoardMsg::Fleet(FleetMsg::Tick))));
                }
            }
            cx.invalidate();
        }
    }

    /// The tree's jobs and the daemon's slots, asked for again: one ask at a time, a burst of
    /// changes (places taken and given back as builds start and end) asked for once more
    /// after the one out, never once each.
    pub(crate) fn reload_jobs(&mut self, cx: &mut Cx<Self>) {
        let (Some(conn), Some(tree_id)) = (self.conn.clone(), self.active_tree.clone()) else { return };
        self.pushed.jobs_asked();
        let fleet = &mut self.board_pane.fleet;
        if fleet.jobs_asking {
            fleet.jobs_again = true;
            return;
        }
        fleet.jobs_asking = true;
        let visit = self.connect_generation;
        cx.work(
            move || {
                // (The archived too: the list leaves them out unless its search names them. A
                // daemon older than archiving reads no `listed`, and has none archived.)
                let jobs = match conn.call(Request::JobList { tree_id: tree_id.clone(), listed: olo_armada_proto::JobsListed::Both }) {
                    Ok(ResponseData::Jobs(jobs)) => Some(jobs),
                    _ => None,
                };
                let slots = match conn.call(Request::SlotList) {
                    Ok(ResponseData::Slots(slots)) => Some(slots),
                    _ => None,
                };
                let locks = match conn.call(Request::LockList) {
                    Ok(ResponseData::Locks(locks)) => Some(locks),
                    _ => None,
                };
                (tree_id, jobs, slots, locks)
            },
            move |(tree_id, jobs, slots, locks)| Msg::JobsLoaded(visit, tree_id, jobs, slots, locks),
        );
    }

    /// An ask of [`Self::reload_jobs`] answered: the next made, where one was asked meanwhile.
    pub(crate) fn jobs_answered(&mut self, cx: &mut Cx<Self>) {
        let fleet = &mut self.board_pane.fleet;
        fleet.jobs_asking = false;
        if std::mem::take(&mut fleet.jobs_again) {
            self.reload_jobs(cx);
        }
    }

    pub(crate) fn fleet_message(&mut self, msg: FleetMsg, cx: &mut Cx<Self>) {
        match msg {
            FleetMsg::Tick => {
                let fleet = &mut self.board_pane.fleet;
                fleet.flows.retain(|f| f.began.elapsed() < PASSAGE + TRACE);
                let showing = self.tab == MainTab::Board && self.board_pane.view == crate::board::BoardView::Fleet;
                if fleet.flows.is_empty() || !showing {
                    fleet.flows.clear();
                    if let Some(tick) = fleet.tick.take() {
                        cx.cancel(tick);
                    }
                }
                cx.invalidate();
            }
            FleetMsg::Over(at) => {
                let over = self.fleet_spot_at(at);
                if over != self.board_pane.fleet.hover {
                    self.board_pane.fleet.hover = over;
                    cx.invalidate();
                }
            }
            FleetMsg::Left => {
                if self.board_pane.fleet.hover.take().is_some() {
                    cx.invalidate();
                }
            }
            FleetMsg::Pressed(at) => {
                let Some(spot) = self.fleet_spot_at(at) else { return };
                self.board_pane.fleet.hover = None;
                match spot {
                    Spot::Agent(handle) => {
                        self.choose_agent(handle);
                        self.keep_agent_row();
                        self.sync_terminal_for_selected(cx);
                        self.message(Msg::SelectTab(MainTab::Agent.index()), cx);
                    }
                    Spot::Screen(id) => {
                        self.screens_select(&id, cx);
                        self.message(Msg::SelectTab(MainTab::Screens.index()), cx);
                    }
                    // (The crane is the jobs': Status ▸ Jobs.)
                    Spot::Quay => self.message(Msg::Board(BoardMsg::View(crate::board::BoardView::Jobs.index())), cx),
                    Spot::Pool => self.message(Msg::SelectTab(MainTab::TokenPool.index()), cx),
                    Spot::Vault => self.message(Msg::SelectTab(MainTab::Vault.index()), cx),
                }
            }
        }
    }

    /// What of the chart is at `at` (the nearest thing whose drawing it is on).
    fn fleet_spot_at(&self, at: Point<Pixels>) -> Option<Spot> {
        let placed = self.board_pane.fleet.placed.borrow();
        placed.iter().rev().find(|p| p.rect().contains(&at)).or_else(|| placed.iter().rev().find(|p| p.reach().contains(&at))).map(|p| p.spot.clone())
    }

    /// The chart laid out in `b`.
    fn fleet_chart(&self, b: Bounds<Pixels>) -> Chart {
        // The ships: the agents as a tree, the lead ahead (to the right), each agent's
        // own astern of it; siblings abreast, a lane each.
        let ships: Vec<&AgentView> = self.agents.iter().filter(|a| a.role.as_deref() != Some(TERMINAL_ROLE)).collect();
        let launches: Vec<&AgentView> = self.agents.iter().filter(|a| a.role.as_deref() == Some(TERMINAL_ROLE)).collect();
        let is_root = |a: &AgentView| a.parent_handle.as_ref().is_none_or(|p| !ships.iter().any(|s| &s.handle == p));
        let mut slots: Vec<(usize, f32, &AgentView)> = Vec::new();
        let mut next_lane = 0.0f32;
        fn place<'a>(agent: &'a AgentView, depth: usize, ships: &[&'a AgentView], next_lane: &mut f32, slots: &mut Vec<(usize, f32, &'a AgentView)>) -> f32 {
            let mut children: Vec<&AgentView> = ships.iter().copied().filter(|s| s.parent_handle.as_deref() == Some(agent.handle.as_str()) && s.handle != agent.handle).collect();
            // (In natural order, as the sidebar beside it: w2 before w10.)
            children.sort_by(|a, b| olo_kit_base::files::natural_cmp(&a.handle, &b.handle));
            // (No deeper than the tree could be: a loop of parents ends here.)
            let lane = if children.is_empty() || depth > ships.len() {
                let lane = *next_lane;
                *next_lane += 1.0;
                lane
            } else {
                let lanes: Vec<f32> = children.iter().map(|c| place(c, depth + 1, ships, next_lane, slots)).collect();
                (lanes[0] + lanes[lanes.len() - 1]) / 2.0
            };
            slots.push((depth, lane, agent));
            lane
        }
        let mut roots: Vec<&AgentView> = ships.iter().copied().filter(|a| is_root(a)).collect();
        // (The lead first, then by name in natural order: w2 before w10.)
        roots.sort_by(|a, b| (a.role.as_deref() != Some("lead")).cmp(&(b.role.as_deref() != Some("lead"))).then_with(|| olo_kit_base::files::natural_cmp(&a.handle, &b.handle)));
        for root in roots {
            place(root, 0, &ships, &mut next_lane, &mut slots);
        }
        let gens = slots.iter().map(|(depth, _, _)| depth + 1).max().unwrap_or(0) as f32;
        let lanes = slots.iter().map(|(_, lane, _)| lane + 1.0).fold(0.0f32, f32::max);
        // An agent's screens are in tow behind its ship; the rest are moored at the quay.
        // (Of this project's agent: a handle names an agent in its project alone, and another
        // project's `b-1`'s screen was towed behind this one's.)
        let towed = |handle: &str| -> Vec<&RemoteScreenInfo> { self.screens.iter().filter(|s| s.assigned_agent.as_deref() == Some(handle) && self.screen_in_active_tree(s)).collect() };
        let most_towed = ships.iter().map(|a| towed(&a.handle).len()).max().unwrap_or(0) as f32;
        // (The host's screens are every tree's: one assigned to an agent of another tree is
        // that tree's, and was moored here saying "b-web's screen" in a tree with no b-web.)
        let moored: Vec<&RemoteScreenInfo> = self
            .screens
            .iter()
            .filter(|s| match s.assigned_agent.as_deref() {
                None => true,
                Some(h) => !ships.iter().any(|a| a.handle == h) && launches.iter().any(|a| a.handle == h) && self.screen_in_active_tree(s),
            })
            .collect();
        let berths = launches.len() + moored.len();
        let (left, top, bw, bh) = (f32::from(b.left()), f32::from(b.top()), f32::from(b.size.width), f32::from(b.size.height));

        // Everything is sized from a ship's length, `z`. A lane is a ship's ring and the
        // room outside it, its name and `u` lines of what it says; a column is a ship (the
        // flagship's length and its bowsprit), what it tows and room for its name.
        let ring_y = ship_ring_y;
        let lane_h = |z: f32, u: usize| 2.0 * (ring_y(z) + RING_OUT) + 28.0 + 14.0 * u as f32;
        let tow = |z: f32| most_towed * ((0.42 * z).max(20.0) + 10.0);
        let column_least = |z: f32| (1.3 * z + tow(z) + 26.0).max(112.0);
        // The harbour's buildings, each as wide as `building`, the crane flatter: a slot is
        // a gap, the drawing, its ring's room, its name and a line under it.
        let building = |z: f32| (0.48 * z).clamp(28.0, 38.0);
        let deep = |z: f32| [building(z), building(z), CRANE_DEEP * building(z)];
        let slot = |h: f32| 10.0 + h + 5.0 + RING_OUT + 10.0 + 7.0 + 14.0 + 10.0;
        let harbour_h = |z: f32| deep(z).iter().map(|h| slot(*h)).sum::<f32>() + YOU_H;
        // (A boat at the quay lies `MOOR_OFF` off its stone: its ring and the room outside
        // it in the water, not over the stone.)
        const MOOR_OFF: f32 = 5.0 + RING_OUT + 6.0;
        let moor_w = |z: f32| if berths > 0 { (0.6 * z + 16.0 + MOOR_OFF).max(108.0) } else { 0.0 };
        let fits = |z: f32, u: usize| harbour_h(z) + 8.0 <= bh && gens * column_least(z) <= bw - LAND_W - moor_w(z) - 16.0 && lanes * lane_h(z, u) <= bh - 8.0;
        // The largest ships with two lines of what each says, where they are still a good
        // size; else with one line (most say what they do in one); else with one, smaller;
        // else with none. (What each is doing is what the view is for: a line of it is
        // worth smaller ships. One cut short is shown whole under the pointer.)
        let mut formation = None;
        'search: for (u, least) in [(2usize, 64.0f32), (1, 36.0), (0, 32.0)] {
            let mut z = 84.0f32;
            while z >= least {
                if fits(z, u) {
                    formation = Some((z, u));
                    break 'search;
                }
                z -= 2.0;
            }
        }

        let mut placed: Vec<Placed> = Vec::new();
        let project_root = self.shown_project().map(|t| t.root_cwd.as_str());
        let ship = |agent: &AgentView, lead: bool, at: Point<Pixels>, z: f32, room: f32| -> Placed {
            let live = agent.state.is_live();
            let under_sail = matches!(agent.state, AgentState::Working | AgentState::Starting);
            let own = |section: BoardSection| self.board.iter().find(|e| e.section == section && e.owner.as_deref() == Some(agent.handle.as_str())).map(|e| e.text.clone());
            let (doing, decision, blocked) = (own(BoardSection::Doing), own(BoardSection::DecisionsForOwner), own(BoardSection::BlockedOn).is_some());
            // (What needs the person is said first: its decision for them, then what auto
            // mode refused it this turn, before what it is doing meanwhile.)
            let under = match (&agent.status_note, doing, &decision) {
                _ if agent.account_hold.is_some() => agent_subline_in(agent, project_root),
                (_, _, Some(decision)) => decision.clone(),
                _ if live && agent.refused.is_some() => agent.refused.as_ref().map(crate::refused_line).unwrap_or_default(),
                (Some(note), _, _) if !note.trim().is_empty() && live => note.trim().to_owned(),
                (_, Some(doing), _) if live => doing,
                _ => agent_subline_in(agent, project_root),
            };
            let len = if lead { FLAGSHIP * z } else { z };
            Placed {
                spot: Spot::Agent(agent.handle.clone()),
                look: Look::Ship { flagship: lead, under_sail },
                at,
                len,
                beam: 0.3 * len,
                faded: !live,
                name: agent.handle.clone().into(),
                under: under.into(),
                mark: Some(agent_state_mark(agent)),
                labelled: true,
                room,
                caption_left: None,
                said: None,
                needs: agent.needs_someone() || decision.is_some() || agent.refused.is_some(),
                flagged: decision.is_some() || blocked,
                towed_by: None,
                astern: 0.0,
                turning_at: None,
            }
        };
        let launch_len = |z: f32| (0.6 * z).max(26.0);
        let barge_len = |z: f32| (0.42 * z).max(20.0);
        let launch = |agent: &AgentView, at: Point<Pixels>, z: f32, room: f32, caption_left: Option<f32>| Placed {
            spot: Spot::Agent(agent.handle.clone()),
            look: Look::Launch,
            at,
            len: launch_len(z),
            beam: 0.42 * launch_len(z),
            faded: !agent.state.is_live(),
            name: agent.handle.clone().into(),
            // (A mark, a name and a line, as every other thing on the chart has.)
            under: agent_subline_in(agent, project_root).into(),
            mark: Some(agent_state_mark(agent)),
            labelled: true,
            room,
            caption_left,
            said: None,
            needs: false,
            flagged: false,
            towed_by: None,
            astern: 0.0,
            turning_at: None,
        };
        let barge = |screen: &RemoteScreenInfo, at: Point<Pixels>, z: f32, room: f32, caption_left: Option<f32>, towed_by: Option<Point<Pixels>>| Placed {
            spot: Spot::Screen(screen.screen_id.clone()),
            look: Look::Barge,
            at,
            len: barge_len(z),
            beam: 0.55 * barge_len(z),
            faded: !screen.running,
            name: screen.name.clone().into(),
            under: match &screen.assigned_agent {
                Some(agent) => olo_kit::tr!("{}’s screen", agent).into(),
                None => olo_kit::words::tr("unassigned").into(),
            },
            mark: None,
            labelled: towed_by.is_none(),
            room,
            caption_left,
            said: None,
            needs: false,
            flagged: false,
            towed_by,
            astern: 0.0,
            turning_at: None,
        };
        // The harbour's three buildings, `bz` across, at `ats`, the quay at `quay`: named
        // under each where `named`.
        let running = self.jobs.iter().filter(|j| j.status == JobStatus::Running).count();
        let buildings = |bz: f32, ats: [Point<Pixels>; 3], quay: f32, named: bool| -> Vec<Placed> {
            let waiting = self.jobs.iter().filter(|j| j.status == JobStatus::Queued).count();
            let jobs_said = match (running, waiting) {
                (0, 0) => olo_kit::words::tr("idle").to_owned(),
                (r, 0) => olo_kit::words::count(r as u64, "1 running", "{n} running"),
                // (None running yet: "0 running" said nothing.)
                (0, w) => olo_kit::words::count(w as u64, "1 waiting", "{n} waiting"),
                (r, w) => format!("{} · {}", olo_kit::words::count(r as u64, "1 running", "{n} running"), olo_kit::words::count(w as u64, "1 waiting", "{n} waiting")),
            };
            let pool_said = if !self.pool.running { olo_kit::words::tr("not running").to_owned() } else { olo_kit::words::count(self.pool.accounts.len() as u64, "1 account", "{n} accounts") };
            let one = |spot: Spot, look: Look, at: Point<Pixels>, beam: f32, faded: bool, name: &str, under: String, mark: Option<StatusMark>| Placed {
                spot,
                look,
                at,
                len: bz,
                beam,
                faded,
                name: SharedString::from(name.to_owned()),
                under: under.into(),
                mark,
                labelled: named,
                room: LAND_W - 12.0,
                caption_left: None,
                said: None,
                needs: false,
                flagged: false,
                towed_by: None,
                astern: 0.0,
                turning_at: None,
            };
            let crane = Look::Crane { busy: running > 0, jib: quay + 0.3 * bz - f32::from(ats[2].x) };
            vec![
                one(Spot::Vault, Look::Vault, ats[0], bz, false, olo_kit::words::tr("Vault"), olo_kit::words::count(self.vault.items.len() as u64, "1 item", "{n} items"), None),
                // (Down, it has the grey mark a stopped ship has.)
                one(Spot::Pool, Look::Pool, ats[1], bz, !self.pool.running, olo_kit::words::tr("Token Pool"), pool_said, (!self.pool.running).then_some(StatusMark::Off)),
                one(Spot::Quay, crane, ats[2], CRANE_DEEP * bz, false, olo_kit::words::tr("Jobs"), jobs_said, (running > 0).then_some(StatusMark::Busy)),
            ]
        };
        // (A ship's place in rows is by its generation and then its lane.)
        let mut in_line: Vec<usize> = (0..slots.len()).collect();
        in_line.sort_by(|x, y| (slots[*x].0, slots[*x].1).partial_cmp(&(slots[*y].0, slots[*y].1)).unwrap_or(std::cmp::Ordering::Equal));

        if let Some((z, u)) = formation {
            // The harbour: its land at the left, the quay its right edge; the person's flag
            // at its foot, its buildings in the middle of the rest.
            let quay = left + LAND_W;
            let land = Bounds { origin: b.origin, size: size(px(LAND_W), b.size.height) };
            let column = left + (LAND_W - 5.0) / 2.0;
            let bz = building(z);
            let hs = deep(z);
            let mut y = top + (bh - YOU_H - harbour_h(z) + YOU_H) / 2.0;
            let mut ats = [pt(0.0, 0.0); 3];
            for (k, h) in hs.iter().enumerate() {
                ats[k] = pt(column, y + 10.0 + h / 2.0);
                y += slot(*h);
            }
            placed.extend(buildings(bz, ats, quay, true));
            let you = pt(column - 10.0, top + bh - YOU_H / 2.0);

            // The boats at the quay, stern-to, from its head down: the terminals, then the
            // screens no agent has.
            let mut more = 0usize;
            // (A berth: the boat's ring and the room outside it above, and under it its
            // name and a line: with room for the name alone, a launch's line sat on the next
            // boat's hull.)
            let half_ring = (0.21 * launch_len(z) + 5.0).max(0.275 * barge_len(z) + 5.0);
            let berth_h = 2.0 * (half_ring + RING_OUT) + 10.0 + 7.0 + 14.0 + 10.0;
            let room_for = ((bh - YOU_H - 8.0) / berth_h).floor().max(0.0) as usize;
            let mut k = 0usize;
            let berth_at = |k: usize, len: f32, half_ring: f32| pt(quay + MOOR_OFF + len / 2.0, top + 6.0 + RING_OUT + k as f32 * berth_h + half_ring);
            for agent in &launches {
                if k >= room_for {
                    more += 1;
                    continue;
                }
                let at = berth_at(k, launch_len(z), 0.21 * launch_len(z) + 5.0);
                placed.push(Placed { astern: quay + 4.0, ..launch(agent, at, z, moor_w(z) - 12.0, Some(quay + MOOR_OFF)) });
                k += 1;
            }
            for screen in &moored {
                if k >= room_for {
                    more += 1;
                    continue;
                }
                let at = berth_at(k, barge_len(z), 0.275 * barge_len(z) + 5.0);
                placed.push(barge(screen, at, z, moor_w(z) - 12.0, Some(quay + MOOR_OFF), None));
                k += 1;
            }

            // The fleet, right of the quay's boats: a generation a column, the lead's at
            // the right; the whole in the middle of the room there is.
            let fleet_left = quay + moor_w(z) + 8.0;
            let fleet_w = left + bw - 8.0 - fleet_left;
            let least = column_least(z);
            let gx = if gens > 0.0 { (fleet_w / gens).clamp(least, (2.6 * z + 70.0).max(least)) } else { least };
            let right = fleet_left + (fleet_w + gens * gx) / 2.0;
            let lh = lane_h(z, u);
            let lanes_top = top + (bh - lanes * lh) / 2.0;
            for (depth, lane, agent) in &slots {
                let lead = *depth == 0;
                let x = right - gx / 2.0 - *depth as f32 * gx + tow(z) / 2.0;
                let y = lanes_top + lane * lh + 4.0 + RING_OUT + ring_y(z);
                // (Its column's edge astern: clear of the column's wakes and words.)
                let item = Placed { astern: right - *depth as f32 * gx - gx, ..ship(agent, lead, pt(x, y), z, gx - 12.0) };
                let mut stern = x - item.len / 2.0;
                placed.push(item);
                for screen in towed(&agent.handle) {
                    let bx = stern - 10.0 - barge_len(z) / 2.0;
                    placed.push(barge(screen, pt(bx, y), z, gx - 12.0, None, Some(pt(stern, y))));
                    stern = bx - barge_len(z) / 2.0;
                }
            }
            return Chart { placed, z, under_lines: u, more, tied: true, land: Some(land), you: Some(you), harbour_said: None };
        }

        // In rows: in the order of the tree (the lead first, each generation after the
        // one before), left to right and down, the boats last, in as many rows as the well
        // is tall for, each ship as large as its row allows. The harbour is a strip of
        // its buildings at the left where the well is wide enough, unnamed (the pointer
        // names them), else it gives way.
        let strip_b = ((bh - 16.0) / 3.0 - 14.0).clamp(18.0, 30.0);
        let strip = bw >= 420.0 && bh >= 3.0 * (strip_b + 14.0) + 8.0;
        let strip_w = if strip { 56.0 } else { 0.0 };
        let (left, bw) = (left + strip_w, bw - strip_w);
        // (In rows a ship's screens come right after it, as barges saying whose they are:
        // towed, one with no room behind its ship was dropped, and counted, while a third
        // of the well stood empty.)
        let screens_of: usize = slots.iter().map(|(_, _, a)| towed(&a.handle).len()).sum();
        let n = slots.len() + screens_of + berths;
        // (Without the strip, a line at the foot says what is in the harbour.)
        let foot = if strip { 0.0 } else { 18.0 };
        // A row `row_h` tall: the lines of what each says under its name, and the largest
        // ship whose lane, `lane_h`, is the row.
        // (Two lines of what each says where the ships are still a good size, as in the
        // formation; with two lines a row's ships fell to their floor.)
        let sized = |row_h: f32| {
            let z_of = |u: usize| (row_h - 8.0 - 4.0 * RING_OUT - 28.0 - 14.0 * u as f32) / 0.46;
            let u = [(2usize, 52.0f32), (1, 36.0)].iter().find(|(u, least)| z_of(*u) >= *least).map_or(0, |(u, _)| *u);
            let z = z_of(u).clamp(30.0, 72.0);
            (u, z, (1.3 * z + 20.0).max(100.0))
        };
        let across_of = |least: f32| (((bw - 16.0) / least).floor() as usize).max(1);
        let mut rows = 1usize;
        let (mut row_h, (mut u, mut z, mut least)) = loop {
            let row_h = (bh - 8.0 - foot) / rows as f32;
            let (u, z, least) = sized(row_h);
            if across_of(least) * rows >= n || (bh - 8.0 - foot) / (rows as f32 + 1.0) < lane_h(30.0, 0) {
                break (row_h, (u, z, least));
            }
            rows += 1;
        };
        // (Where some are left out, a line at the foot says how many: the rows give it
        // their room, or it sat under the last row's names.)
        if across_of(least) * rows < n && foot == 0.0 {
            row_h = (bh - 8.0 - 18.0) / rows as f32;
            (u, z, least) = sized(row_h);
        }
        let across = across_of(least);
        let shown = n.min(across * rows);
        let more = n - shown;
        let in_a_row = shown.div_ceil(rows).max(1);
        let pitch = ((bw - 16.0) / in_a_row as f32).clamp(least, 220.0);
        let block = lane_h(z, u);
        let post = |i: usize| {
            let (row, k) = (i / in_a_row, i % in_a_row);
            let here = (shown - row * in_a_row).min(in_a_row);
            let first = left + (bw - here as f32 * pitch) / 2.0;
            pt(first + pitch / 2.0 + k as f32 * pitch, top + 4.0 + row as f32 * row_h + ((row_h - block) / 2.0).max(0.0) + 4.0 + RING_OUT + ring_y(z))
        };
        let mut i = 0usize;
        for slot in &in_line {
            let (depth, _, agent) = slots[*slot];
            if i < shown {
                let at = post(i);
                placed.push(Placed { astern: f32::from(at.x) - pitch / 2.0, ..ship(agent, depth == 0, at, z, pitch - 10.0) });
                i += 1;
            }
            for screen in towed(&agent.handle) {
                if i < shown {
                    placed.push(barge(screen, post(i), z, pitch - 10.0, None, None));
                    i += 1;
                }
            }
        }
        for agent in &launches {
            if i < shown {
                let at = post(i);
                placed.push(Placed { astern: f32::from(at.x) - pitch / 2.0, ..launch(agent, at, z, pitch - 10.0, None) });
                i += 1;
            }
        }
        for screen in &moored {
            if i < shown {
                placed.push(barge(screen, post(i), z, pitch - 10.0, None, None));
                i += 1;
            }
        }
        let land = strip.then(|| {
            // (In one column, set so that the crane's whole drawing, its weight astern
            // too, is clear of the well's edge: the crane alone moved stood a few points
            // off the others' edge.)
            let column = (left - strip_w + (strip_w - 5.0) / 2.0).max(left - strip_w + 6.0 + 0.74 * strip_b);
            let third = bh / 3.0;
            let ats = [pt(column, top + 0.5 * third), pt(column, top + 1.5 * third), pt(column, top + 2.5 * third)];
            placed.extend(buildings(strip_b, ats, left, false));
            Bounds { origin: point(px(left - strip_w), px(top)), size: size(px(strip_w), px(bh)) }
        });
        let harbour_said = (!strip).then(|| {
            // (In the words the land's own captions use.)
            let said: Vec<String> = buildings(28.0, [pt(0.0, 0.0); 3], 0.0, false).iter().map(|b| format!("{}: {}", b.name, b.under)).collect();
            said.join(" · ")
        });
        Chart { placed, z, under_lines: u, more, tied: rows == 1, land, you: None, harbour_said }
    }

    /// `spot`'s turning mark, where the chart last put it ([`Placed::turning_at`]); nothing
    /// if it has none there.
    fn paint_fleet_turning(&self, g: &mut Painter, spot: &Spot) {
        let placed = self.board_pane.fleet.placed.borrow();
        if let Some(at) = placed.iter().find(|p| &p.spot == spot).and_then(|p| p.turning_at) {
            paint_status_mark(g, at, 7.0, StatusMark::Busy, theme::palette().document_background);
        }
    }

    fn paint_fleet(&self, g: &mut Painter, b: Bounds<Pixels>) {
        let p = theme::palette();
        let (water, wave, sand) = sea(&p);
        let ink = inks(&p, water, sand);
        let inner = style::inset(g, b, 2.0);
        style::fill_rect(g, inner, style::c(water));
        let Chart { mut placed, z, under_lines, more, tied, land, you, harbour_said } = self.fleet_chart(inner);
        let fleet = &self.board_pane.fleet;
        let thin = px(style::line_pixels(g.scale_factor()) / g.scale_factor());
        let text = style::c(p.document_text);
        let quiet = style::secondary_text(&p);

        // Every caption measured and set before anything is drawn: the waves, the lines
        // that pass, the pointer's plate and the pointer itself all go by where the words
        // are.
        let captions: Vec<Option<Caption>> = placed.iter().map(|item| set_caption(item, under_lines, inner)).collect();
        let ring_box = |x: &Placed, out: f32| {
            let (rx, ry) = x.ring();
            Bounds::from_corners(point(x.at.x - px(rx + out), x.at.y - px(ry + out)), point(x.at.x + px(rx + out), x.at.y + px(ry + out)))
        };
        let grown = |b: &Bounds<Pixels>, by: f32| Bounds::from_corners(point(b.left() - px(by), b.top() - px(by)), point(b.right() + px(by), b.bottom() + px(by)));
        // (The foot's line: what the harbour holds at the left, how many are left out at
        // the right: as wide as their words.)
        let more_said = (more > 0).then(|| olo_kit::words::count(more as u64, "and 1 more", "and {n} more"));
        let foot_words = |said: &str, right: bool| {
            let w = style::text_width(SharedString::from(said.to_owned()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)).min(inner.size.width - px(120.0));
            let x = if right { inner.right() - px(8.0) - w } else { inner.left() + px(8.0) };
            Bounds::from_corners(point(x - px(4.0), inner.bottom() - px(20.0)), point(x + w + px(4.0), inner.bottom() - px(2.0)))
        };
        let foot: Vec<Bounds<Pixels>> = harbour_said.iter().map(|s| foot_words(s, false)).chain(more_said.iter().map(|s| foot_words(s, true))).collect();
        // The water each thing keeps clear of waves: its ring and the room outside it, its
        // caption, a ship's wake, the crane's jib; the land, the foot's line, the well's
        // edges.
        let clear: Vec<Bounds<Pixels>> = placed
            .iter()
            .zip(&captions)
            .flat_map(|(x, caption)| {
                let (cx, cy) = (f32::from(x.at.x), f32::from(x.at.y));
                let mut boxes = vec![ring_box(x, RING_OUT + 6.0)];
                boxes.extend(caption.as_ref().map(|c| grown(&c.bounds, 6.0)));
                if let Look::Ship { under_sail: true, .. } = x.look {
                    let a = x.len / 2.0;
                    boxes.push(Bounds::from_corners(pt(cx - a - 0.8 * a - 6.0, cy - 0.75 * x.beam - 6.0), pt(cx - a, cy + 0.75 * x.beam + 6.0)));
                }
                if let Look::Crane { jib, .. } = x.look {
                    boxes.push(Bounds::from_corners(pt(cx - 0.8 * x.len, cy - x.len / 2.0 - 6.0), pt(cx + jib + 0.3 * x.len + 6.0, cy + x.len / 2.0 + 6.0)));
                }
                boxes
            })
            .chain(land.map(|l| Bounds::from_corners(l.origin, point(l.right() + px(6.0), l.bottom()))))
            .chain(foot.iter().copied())
            .collect();
        let edges = Bounds::from_corners(point(inner.left() + px(6.0), inner.top() + px(6.0)), point(inner.right() - px(6.0), inner.bottom() - px(6.0)));
        // What a line passing between two places leaves a gap round: every caption, and
        // the ring of every thing but the two it joins (it passes behind them).
        let keep = |ends: &[&Spot]| -> Vec<Bounds<Pixels>> {
            placed
                .iter()
                .zip(&captions)
                .flat_map(|(x, caption)| {
                    let ring = (!ends.contains(&&x.spot)).then(|| ring_box(x, RING_OUT + 2.0));
                    ring.into_iter().chain(caption.as_ref().map(|c| grown(&c.bounds, 4.0)))
                })
                .chain(foot.iter().copied())
                .collect()
        };

        g.with_content_mask(Some(olo_kit::ContentMask { bounds: inner }), |g| {
            // The sea: small waves, set unevenly (the same way each time: by where they
            // are), one in five left out, none on what keeps clear of them.
            let (w, h) = (f32::from(inner.size.width), f32::from(inner.size.height));
            let (x0, y0) = (f32::from(inner.left()), f32::from(inner.top()));
            let (mut row, mut y) = (0u32, 16.0f32);
            while y < h {
                let (mut col, mut x) = (0u32, 10.0 + (row % 3) as f32 * 27.0);
                while x < w {
                    let hash = row.wrapping_mul(73_856_093) ^ col.wrapping_mul(19_349_663);
                    let (wx, wy) = (x0 + x + (hash % 23) as f32 - 11.0, y0 + y + ((hash >> 5) % 7) as f32 - 3.0);
                    let wave_box = Bounds::from_corners(pt(wx, wy - 3.0), pt(wx + 10.0, wy + 3.0));
                    let inside = edges.contains(&wave_box.origin) && edges.contains(&wave_box.bottom_right());
                    if hash % 5 != 0 && inside && !clear.iter().any(|c| c.intersects(&wave_box)) {
                        shape(
                            g,
                            |p| {
                                p.move_to(pt(wx, wy));
                                p.curve_to(pt(wx + 5.0, wy), pt(wx + 2.5, wy - 2.2));
                                p.curve_to(pt(wx + 10.0, wy), pt(wx + 7.5, wy + 2.2));
                            },
                            None,
                            Some((style::c(wave), thin)),
                        );
                    }
                    x += 72.0;
                    col += 1;
                }
                y += 22.0;
                row += 1;
            }

            // The harbour's land, its quay's stone along the water, a bollard and a line
            // for each boat made fast there, and the person's flag.
            if let Some(land) = land {
                // (A region of its own to the layout review: what is written on it must fit
                // in it, and isn't held level with the ships' words across the quay.)
                olo_kit::review::container(g, land);
                style::fill_rect(g, land, style::c(sand));
                let stone = Bounds { origin: point(land.right() - px(5.0), land.top()), size: size(px(5.0), land.size.height) };
                style::fill_rect(g, stone, ink.stone);
                stroke_line(g, point(land.right(), land.top()), point(land.right(), land.bottom()), ink.edge, thin);
                for item in placed.iter().filter(|x| x.caption_left.is_some()) {
                    let (by, bx) = (f32::from(item.at.y), f32::from(land.right()) - 2.5);
                    stroke_line(g, pt(bx, by), pt(f32::from(item.at.x) - item.len / 2.0, by), ink.rope, thin);
                    shape(g, |p| add_ellipse(p, bx, by, 1.6, 1.6), Some(ink.rope), None);
                }
            }
            if let Some(flag) = you {
                let (fx, fy) = (f32::from(flag.x), f32::from(flag.y));
                stroke_line(g, pt(fx, fy - 9.0), pt(fx, fy + 7.0), ink.rope, px(1.25));
                shape(g, |p| p.add_polygon(&[pt(fx, fy - 9.0), pt(fx + 10.0, fy - 6.0), pt(fx, fy - 3.0)], true), Some(ink.slate), None);
                style::label(g, px(fx + 14.0), px(fy + 2.0), style::Align::Left, olo_kit::words::tr("You"), style::SMALL_SIZE, style::ui_font(FontWeight::BOLD), text);
            }

            // Wakes behind the ships under way (short of the well's or the quay's edge, and
            // of the ring of a ship astern), and the lines of what they tow.
            for item in &placed {
                if let Look::Ship { under_sail: true, .. } = item.look
                    && !item.faded
                {
                    let (cx, cy, a, b) = (f32::from(item.at.x), f32::from(item.at.y), item.len / 2.0, item.beam / 2.0);
                    let astern_ring = placed
                        .iter()
                        .filter(|o| o.spot != item.spot && o.towed_by.is_none() && o.at.x < item.at.x && (o.at.y - item.at.y).abs() < px(o.ring().1 + item.ring().1))
                        .map(|o| f32::from(o.at.x) + o.ring().0 + RING_OUT)
                        .fold(f32::from(land.map_or(inner.left(), |l| l.right())), f32::max);
                    let long = (0.8 * a).min(cx - a - astern_ring - 6.0).max(0.0);
                    // Two lines of foam opening astern from the quarters, broken as a
                    // wake is, and a short one where the rudder stirs it.
                    for s in [-1.0f32, 1.0] {
                        let mut path = PathBuilder::stroke(px(1.0)).dash_array(&[px(5.0), px(3.0)]);
                        path.move_to(pt(cx - a - 1.0, cy + s * 0.55 * b));
                        path.curve_to(pt(cx - a - long, cy + s * 1.5 * b), pt(cx - a - 0.45 * long, cy + s * 0.75 * b));
                        if let Ok(path) = path.build() {
                            g.paint_path(path, ink.wake);
                        }
                    }
                    stroke_line(g, pt(cx - a - 3.0, cy), pt(cx - a - 0.4 * long, cy), ink.wake.opacity(ink.wake.a * 0.7), px(1.0));
                }
                if let Some(stern) = item.towed_by {
                    let bow = point(item.at.x + px(item.len / 2.0), item.at.y);
                    stroke_line(g, stern, bow, ink.rope.opacity(if item.faded { 0.35 } else { 0.8 }), thin);
                }
            }

            // Where the person's messages leave from: the quay's edge beside their flag; in
            // rows, the well's foot at the left, after the word "You", named while one is on
            // its way.
            // (In rows there is no flag: a message of the person's comes in from the well's
            // left edge. Along the foot, with a word "You" of its own, it ran over the last
            // row's names or the foot's own words.)
            let shore = match (you, land) {
                (Some(flag), Some(land)) => point(land.right() + px(2.0), flag.y),
                _ => point(land.map_or(inner.left(), |l| l.right()) + px(2.0), inner.bottom() - px(12.0)),
            };
            let find = |end: &End| -> Option<&Placed> {
                match end {
                    End::Spot(spot) => placed.iter().find(|x| &x.spot == spot),
                    End::Shore => None,
                }
            };
            let tie = style::c(slate(&p));
            let over = fleet.hover.as_ref().and_then(|spot| placed.iter().find(|x| &x.spot == spot));
            let chosen = self.selected_agent.as_ref().and_then(|handle| placed.iter().find(|x| x.spot == Spot::Agent(handle.clone())));
            let arrow = |g: &mut Painter, curve: &[Point<Pixels>; 4]| {
                // (Along the line's last of its way; the line stops short of it, and it
                // stands clear.)
                let to = curve[3];
                let (dx, dy) = (f32::from(to.x - curve[2].x), f32::from(to.y - curve[2].y));
                let len = dx.hypot(dy).max(0.001);
                let (ux, uy) = (dx / len, dy / len);
                let back = point(to.x - px(ux * 10.0), to.y - px(uy * 10.0));
                shape(g, |p| p.add_polygon(&[to, point(back.x - px(uy * 4.5), back.y + px(ux * 4.5)), point(back.x + px(uy * 4.5), back.y - px(ux * 4.5))], true), Some(tie), None);
            };

            // Who waits for whom: a dashed line from the ship that waits to the one it
            // waits on, an arrow at that one; round ahead of a column (past the end of the
            // captions there), over a row (from the top of one ring to the top of the other,
            // where it clears every ring between).
            for agent in self.agents.iter().filter(|_| tied) {
                if !agent.state.is_live() {
                    continue;
                }
                let on = match &agent.wait_state {
                    olo_armada_proto::WaitState::WaitingForLane(handle) => Some(handle.clone()),
                    olo_armada_proto::WaitState::WaitingForLead => self.agents.iter().find(|a| a.role.as_deref() == Some("lead")).map(|a| a.handle.clone()),
                    _ => None,
                };
                let (Some(from), Some(to)) = (find(&End::Spot(Spot::Agent(agent.handle.clone()))), on.and_then(|h| find(&End::Spot(Spot::Agent(h))))) else { continue };
                // (The arrow stops clear of the ring drawn on the ship it is to, if one is:
                // at the bowsprit or the ring's top, it lay through the ring's line. The
                // outer edge of that ring: half width and half height.)
                let ringed = |x: &Placed| {
                    let (rx, ry) = x.ring();
                    let out = if chosen.is_some_and(|c| c.spot == x.spot) || over.is_some_and(|o| o.spot == x.spot) {
                        1.0 + RING_OUT + 1.0
                    } else if x.needs {
                        2.0
                    } else {
                        return None;
                    };
                    Some((rx + out, ry + out))
                };
                let curve = if (from.at.y - to.at.y).abs() < px(10.0) {
                    let top_of = |x: &Placed| point(x.at.x, x.at.y - px(x.ring().1 + RING_OUT));
                    // (Over the ring by 2 points and the arrow's half width: it comes in
                    // nearly level, its back corners beside its tip.)
                    let (a, b) = (top_of(from), ringed(to).map_or(top_of(to), |(_, ry)| point(to.at.x, to.at.y - px(ry + 2.0 + 4.5))));
                    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
                    let apex = placed
                        .iter()
                        .filter(|x| x.at.x > x0 && x.at.x < x1 && (x.at.y - from.at.y).abs() < px(10.0))
                        .map(|x| top_of(x).y - px(6.0))
                        .fold(a.y.min(top_of(to).y) - px(12.0), |m, t| m.min(t));
                    // (Measured from the two rings' plain tops, whatever is drawn on the one it
                    // is to: from the arrow's end, raised over a chosen ring, the tie went
                    // while its ship was chosen or pointed at, in a band of heights.)
                    if apex - inner.top() < px(6.0) {
                        continue;
                    }
                    // (Its top at the apex, with its ends at two heights too: from the control
                    // point's height c, a quadratic's top is (ya·yb − c²)/(ya + yb − 2c).
                    // Both ends are under the apex, by 3.5 points at least.)
                    let (ya, yb, m) = (f32::from(a.y), f32::from(b.y), f32::from(apex));
                    cubic_of(a, point((a.x + b.x) / 2.0, px(m - ((ya - m).max(0.0) * (yb - m).max(0.0)).sqrt())), b)
                } else {
                    let bow = |x: &Placed| point(x.at.x + px(0.58 * x.len), x.at.y);
                    let (a, b) = (bow(from), ringed(to).map_or(bow(to), |(rx, _)| point(to.at.x + px(rx + 2.0), to.at.y)));
                    // (Out until the line is 10 points past the captions of the two it joins,
                    // where it passes them: through them, it struck a word out.)
                    let theirs: Vec<Bounds<Pixels>> =
                        [from, to].iter().filter_map(|x| placed.iter().position(|y| y.spot == x.spot)).filter_map(|i| captions[i].as_ref().map(|c| grown(&c.bounds, 10.0))).collect();
                    // (Level at both ends: leaving one bowsprit and coming in to the other.
                    // Bent at mid-height, it headed into a caption at its end and had to swing
                    // far out to miss it.)
                    let out = |d: f32| {
                        let x = (a.x.max(b.x) + px(d)).min(inner.right() - px(8.0));
                        [a, point(x, a.y), point(x, b.y), b]
                    };
                    let mut ahead = 0.3 * z;
                    let mut curve = out(ahead);
                    while ahead < 6.0 * z && (0..=40).any(|k| theirs.iter().any(|c| c.contains(&on_curve(&curve, k as f32 / 40.0)))) {
                        ahead += 6.0;
                        curve = out(ahead);
                    }
                    curve
                };
                // (The dashes stop short of the arrow, which stands clear.)
                let points = flattened(&[curve]);
                let total: f32 = points.windows(2).map(|w| f32::from(w[1].x - w[0].x).hypot(f32::from(w[1].y - w[0].y))).sum();
                let short = along_way(&points, ((total - 12.0) / total.max(1.0)).max(0.0));
                let mut line = curve;
                line[3] = short;
                line[2] = point(line[2].x.max(short.x), short.y);
                dashed_way(g, &[line], tie, 1.25, &keep(&[&from.spot, &to.spot]));
                arrow(g, &curve);
            }

            // What passes just now, under the ships it goes between (its lamp is over them,
            // below): its way. The person's go along the foot and rise in the water astern of
            // their reader's column (rising at once, one crossed the crane; under the column,
            // through its ships' words).
            let way = |flow: &Flow| -> Option<Way> {
                let to = find(&flow.to)?;
                let age = flow.began.elapsed();
                let fade = if age > PASSAGE { 1.0 - ((age - PASSAGE).as_secs_f32() / TRACE.as_secs_f32()).clamp(0.0, 1.0) } else { 1.0 };
                if flow.from == End::Shore {
                    // (Straight runs and quarter turns, as a boat would take: one curve cut
                    // the corner, through the column before its reader's.)
                    let i = placed.iter().position(|x| x.spot == to.spot)?;
                    let words_left = captions[i].as_ref().map_or(f32::MAX, |c| f32::from(c.bounds.left()) - 8.0);
                    let stern = point(to.at.x - px(to.len / 2.0), to.at.y);
                    let x = to.astern.min(words_left).min(f32::from(stern.x) - 16.0).max(f32::from(shore.x) + 16.0);
                    let ty = f32::from(to.at.y);
                    if you.is_some() {
                        // Along the foot from the flag, up the water astern of the reader's
                        // column (and left of its words), in to its stern.
                        let sy = f32::from(shore.y);
                        let r = 12.0f32.min((sy - ty).abs() / 2.0).min((x - f32::from(shore.x)) / 2.0).min((f32::from(stern.x) - x) / 2.0).max(0.0);
                        let up = if ty <= sy { -1.0 } else { 1.0 };
                        let foot_end = pt(x - r, sy);
                        let rise_end = pt(x, ty - up * r);
                        return Some((
                            vec![
                                straight(shore, foot_end),
                                quarter(foot_end, (1.0, 0.0), (0.0, up), r),
                                straight(pt(x, sy + up * r), rise_end),
                                quarter(rise_end, (0.0, up), (1.0, 0.0), r),
                                straight(pt(x + r, ty), stern),
                            ],
                            fade,
                        ));
                    }
                    // In rows: in from the well's left edge, level to the stern of the first
                    // of a row; to another, under its row's words (over the row runs its tie,
                    // and the rings), up the gutter astern of it and in level to its stern.
                    // Where there is no room under the words, over the row, half way between
                    // the rings and what is above them (5 points over the rings, it was set
                    // against the chosen one's).
                    let x0 = f32::from(shore.x);
                    // (What is on the water: the harbour strip's vault, pool and crane stand
                    // at heights of their own, and counted as a row below, sent this over.)
                    let same_row = |p: &&Placed| !p.on_land() && (p.at.y - to.at.y).abs() < px(1.0);
                    if !placed.iter().filter(same_row).any(|p| p.at.x < to.at.x) {
                        return Some((vec![straight(pt(x0, ty), stern)], fade));
                    }
                    let bottom_of = |j: usize| captions[j].as_ref().map_or(f32::from(placed[j].at.y) + placed[j].ring().1 + RING_OUT, |c| f32::from(c.bounds.bottom()));
                    let row_words = (0..placed.len()).filter(|&j| same_row(&&placed[j])).map(bottom_of).fold(ty, f32::max);
                    let ring_top = |q: &Placed| f32::from(q.at.y) - q.ring().1 - RING_OUT - 2.0;
                    let floor =
                        placed.iter().filter(|q| !q.on_land() && q.at.y > to.at.y + px(1.0)).map(ring_top).chain(foot.iter().map(|f| f32::from(f.top()))).fold(f32::from(inner.bottom()), f32::min);
                    let under = row_words + 6.0;
                    let (band, turn_dir) = if under <= floor - 6.0 {
                        (under, -1.0)
                    } else {
                        let ceiling = (0..placed.len()).filter(|&j| !placed[j].on_land() && placed[j].at.y < to.at.y - px(1.0)).map(bottom_of).fold(f32::from(inner.top()), f32::max);
                        ((ceiling + placed.iter().filter(same_row).map(ring_top).fold(ty, f32::min)) / 2.0, 1.0)
                    };
                    let r = 10.0f32.min((ty - band).abs() / 2.0).min((x - x0) / 2.0).min((f32::from(stern.x) - x) / 2.0).max(0.0);
                    let turn = pt(x - r, band);
                    let rise_end = pt(x, ty - turn_dir * r);
                    return Some((
                        vec![
                            straight(pt(x0, band), turn),
                            quarter(turn, (1.0, 0.0), (0.0, turn_dir), r),
                            straight(pt(x, band + turn_dir * r), rise_end),
                            quarter(rise_end, (0.0, turn_dir), (1.0, 0.0), r),
                            straight(pt(x + r, ty), stern),
                        ],
                        fade,
                    ));
                }
                let from = find(&flow.from)?.at;
                let lift = (f32::from(to.at.x - from.x).hypot(f32::from(to.at.y - from.y)) * 0.28).max(18.0);
                Some((vec![cubic_of(from, point((from.x + to.at.x) / 2.0, (from.y + to.at.y) / 2.0 - px(lift)), to.at)], fade))
            };
            for flow in fleet.flows.iter().filter(|f| !f.ring) {
                if let Some((pieces, fade)) = way(flow) {
                    let ends: Vec<&Spot> = [&flow.from, &flow.to].into_iter().filter_map(|e| if let End::Spot(s) = e { Some(s) } else { None }).collect();
                    dashed_way(g, &pieces, tie.opacity(0.9 * fade), 1.5, &keep(&ends));
                }
            }

            // Rings on the water: amber about what needs the person (until it is
            // answered), on its own ring; outside it, the agent chosen in the tree (the
            // stronger), and what the pointer is over (lighter).
            let ring = |g: &mut Painter, item: &Placed, grow: f32, out: f32, ink: Hsla, width: f32| {
                let (rx, ry) = item.ring();
                shape(g, |p| add_ellipse(p, f32::from(item.at.x), f32::from(item.at.y), rx * grow + 1.0 + out, ry * grow + 1.0 + out), None, Some((ink, px(width))));
            };
            for item in placed.iter().filter(|x| x.needs) {
                ring(g, item, 1.0, 0.0, style::c(WARNING_AMBER), 2.0);
            }
            if let Some(chosen) = chosen {
                ring(g, chosen, 1.0, RING_OUT, style::c(p.keyboard_navigation), 2.0);
            }
            if let Some(over) = over.filter(|o| chosen.is_none_or(|c| c.spot != o.spot)) {
                ring(g, over, 1.0, RING_OUT, style::c(p.keyboard_navigation).opacity(0.55), 1.25);
            }

            for item in &placed {
                paint_piece(g, item, &ink, thin);
            }

            // Their names under each, as set: one size and weight for all.
            for (item, caption) in placed.iter().zip(&captions) {
                let Some(c) = caption else { continue };
                let ground = style::c(if item.on_land() { sand } else { water });
                let halo = |g: &mut Painter, left: Pixels, width: Pixels, at: Pixels| {
                    style::fill_rect(g, Bounds { origin: point(left - px(4.0), at - px(8.0)), size: size(width + px(8.0), px(16.0)) }, ground);
                };
                let line = item.name_line();
                halo(g, c.left, c.whole, line);
                // (A turning one is drawn over the chart by a drawing of its own: turning here,
                // it drew the whole chart again ten times a second.)
                if let Some(mark) = item.mark.filter(|m| *m != StatusMark::Busy) {
                    paint_status_mark(g, point(c.left + px(4.0), line), 7.0, mark, if item.on_land() { sand } else { water });
                }
                style::label_fit(
                    g,
                    c.left + c.mark_room,
                    line,
                    style::Align::Left,
                    item.name.clone(),
                    style::SMALL_SIZE,
                    style::ui_font(FontWeight::BOLD),
                    if item.faded { quiet } else { text },
                    px(item.room),
                );
                // (Flagged on the board, a decision for the person or blocked: the amber
                // mark after its name, as the board's own sections have it.)
                if c.flagged {
                    paint_status_mark(g, point(c.left + c.mark_room + c.name_w + px(8.0), line), 7.5, StatusMark::Warning, if item.on_land() { sand } else { water });
                }
                for (n, (said, left, width)) in c.lines.iter().enumerate() {
                    let at = line + px(14.0 + n as f32 * 14.0);
                    halo(g, *left, *width, at);
                    style::label_fit(g, *left, at, style::Align::Left, said.clone(), style::DETAIL_SIZE, style::ui_font(FontWeight::NORMAL), quiet, px(item.room));
                }
            }
            // (The foot: what the harbour holds where it isn't drawn; how many are left
            // out.)
            if let Some(said) = &harbour_said {
                style::label_fit(
                    g,
                    inner.left() + px(8.0),
                    inner.bottom() - px(10.0),
                    style::Align::Left,
                    said.clone(),
                    style::SMALL_SIZE,
                    style::ui_font(FontWeight::NORMAL),
                    quiet,
                    inner.size.width - px(120.0),
                );
            }
            if more > 0 {
                let said = olo_kit::words::count(more as u64, "and 1 more", "and {n} more");
                style::label(g, inner.right() - px(8.0), inner.bottom() - px(10.0), style::Align::Right, said, style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), quiet);
            }

            // What passes just now: a warning's ring, and each passage's lamp on its way.
            for flow in &fleet.flows {
                let age = flow.began.elapsed();
                if flow.ring {
                    // (A warning's: amber, as the mark under the ship is.)
                    let t = (age.as_secs_f32() / PASSAGE.as_secs_f32()).fract();
                    let fade = if age > PASSAGE { 1.0 - ((age - PASSAGE).as_secs_f32() / TRACE.as_secs_f32()).clamp(0.0, 1.0) } else { 1.0 };
                    if let Some(item) = find(&flow.to) {
                        ring(g, item, 0.9 + 0.7 * t, 0.0, style::c(WARNING_AMBER).opacity((1.0 - t) * fade), 2.0);
                    }
                    continue;
                }
                let Some((pieces, _)) = way(flow) else { continue };
                if age <= PASSAGE {
                    // (Eased: away slowly, arriving slowly.)
                    let t = age.as_secs_f32() / PASSAGE.as_secs_f32();
                    let at = along_way(&flattened(&pieces), t * t * (3.0 - 2.0 * t));
                    let lamp = style::snap(g, Bounds { origin: point(at.x - px(5.0), at.y - px(5.0)), size: size(px(10.0), px(10.0)) });
                    g.paint_quad(fill(lamp, style::c(olo_theme::WHITE)).corner_radii(px(5.0)).border_widths(px(1.5)).border_color(tie));
                }
            }

            // What the pointer is over, whole, where its caption was cut short or not
            // written: over its caption; else the first place round it on no one else's
            // words or ring, nor the land (above it, above to either side, astern, ahead,
            // below). Above a towed barge, it sat on its ship's name.
            let shown_whole = over.zip(placed.iter().position(|x| over.is_some_and(|o| o.spot == x.spot))).filter(|(o, i)| !o.labelled || captions[*i].as_ref().is_some_and(|c| c.cut));
            if let Some((over, _)) = shown_whole {
                let said = if over.under.is_empty() { over.name.to_string() } else { format!("{} — {}", over.name, over.under) };
                let width = style::text_width(SharedString::from(said.clone()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)).min(inner.size.width - px(24.0));
                let (w, h) = (width + px(12.0), px(m::LABEL_ROW));
                let (rx, ry) = over.ring();
                let (rx, ry) = (px(rx + RING_OUT + 6.0), px(ry + RING_OUT + 6.0));
                let keep_in = |o: Point<Pixels>| {
                    point(
                        o.x.clamp(inner.left() + px(4.0), (inner.right() - w - px(4.0)).max(inner.left() + px(4.0))),
                        o.y.clamp(inner.top() + px(4.0), (inner.bottom() - h - px(4.0)).max(inner.top() + px(4.0))),
                    )
                };
                let places = if over.labelled {
                    vec![point(over.at.x - w / 2.0, over.name_line() - h / 2.0)]
                } else {
                    vec![
                        point(over.at.x - w / 2.0, over.at.y - ry - h),
                        point(over.at.x - w, over.at.y - ry - h),
                        point(over.at.x, over.at.y - ry - h),
                        point(over.at.x - rx - w, over.at.y - h / 2.0),
                        point(over.at.x + rx, over.at.y - h / 2.0),
                        point(over.at.x - w / 2.0, over.at.y + ry),
                    ]
                };
                let taken: Vec<Bounds<Pixels>> = placed
                    .iter()
                    .zip(&captions)
                    .filter(|(x, _)| x.spot != over.spot)
                    .flat_map(|(x, c)| std::iter::once(ring_box(x, RING_OUT)).chain(c.as_ref().map(|c| c.bounds)))
                    .chain(land.map(|l| Bounds::from_corners(l.origin, point(l.right() + px(6.0), l.bottom()))))
                    .chain(foot.iter().copied())
                    .collect();
                let free = |o: &Point<Pixels>| !taken.iter().any(|t| t.intersects(&Bounds { origin: keep_in(*o), size: size(w, h) }));
                let at = keep_in(places.iter().find(|o| free(o)).copied().unwrap_or(places[0]));
                let plate = style::snap(g, Bounds { origin: at, size: size(w, h) });
                g.paint_quad(fill(plate, style::c(p.tooltip_background)).border_widths(thin).border_color(style::c(olo_theme::mix(p.tooltip_background, p.tooltip_text, 0.5))));
                style::label_fit(g, plate.left() + px(6.0), plate.center().y, style::Align::Left, said, style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), style::c(p.tooltip_text), width);
            }
        });

        // (Where each one's name and words are: its, for the pointer.)
        for (item, caption) in placed.iter_mut().zip(&captions) {
            item.said = caption.as_ref().map(|c| grown(&c.bounds, 2.0));
            item.turning_at = caption.as_ref().filter(|_| item.mark == Some(StatusMark::Busy)).map(|c| point(c.left + px(4.0), item.name_line()));
        }
        // To agents each is a button, named as the chart shows it.
        for item in &placed {
            let name = if item.under.is_empty() { item.name.to_string() } else { format!("{}: {}", item.name, item.under) };
            g.agent(olo_kit::agent::Node::button(name, item.rect()));
        }
        style::sunken(g, b, &p, false);
        *fleet.placed.borrow_mut() = placed;
    }

    pub(crate) fn build_fleet_view(&mut self, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        if self.agents.is_empty() {
            return armada_empty_well(
                "agent-armada",
                "No Ships at Sea",
                olo_kit::words::tr("Launch the project’s lead or open a terminal, and its fleet is charted here: who works on what, and what passes between them."),
                avail_h < 330.0,
            );
        }
        let over = self.board_pane.fleet.hover.is_some();
        // Over the chart, a drawing of its own for each mark that turns (an agent at work,
        // starting or draining; the crane while a job runs), where the chart last put it: a
        // turn draws that ring again, alone. (Drawn after the chart in every flush that draws
        // both, so where it was put is the chart's latest.) One whose ship isn't charted draws
        // nothing, and asks nothing.
        let turning: Vec<Spot> =
            self.agents.iter().filter(|a| agent_state_mark(a) == StatusMark::Busy).map(|a| Spot::Agent(a.handle.clone())).chain(std::iter::once(Spot::Quay)).collect();
        let mut chart = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(cx.canvas(|this: &Self, g, b| this.paint_fleet(g, b)).absolute().inset_0())
            .children(turning.into_iter().map(|spot| cx.canvas(move |this: &Self, g, _| this.paint_fleet_turning(g, &spot)).absolute().inset_0()))
            .on_mouse_move(cx.listener(|this: &mut Self, e: &MouseMoveEvent, cx| this.message(Msg::Board(BoardMsg::Fleet(FleetMsg::Over(e.position))), cx)))
            .on_hover(cx.listener(|this: &mut Self, over: &bool, cx| {
                if !*over {
                    this.message(Msg::Board(BoardMsg::Fleet(FleetMsg::Left)), cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this: &mut Self, e: &MouseDownEvent, cx| this.message(Msg::Board(BoardMsg::Fleet(FleetMsg::Pressed(e.position))), cx)));
        if over {
            chart = chart.cursor_pointer();
        }

        // Under the chart: the last of what passed, the newest first.
        let most = if avail_h >= 420.0 {
            3
        } else if avail_h >= 300.0 {
            1
        } else {
            0
        };
        // (As many lines as there is something to say: three kept for one left a blank
        // strip under the chart.)
        let lines = most.min(self.board_pane.fleet.signals.len().max(1));
        let mut page = div().size_full().flex().flex_col().gap(px(m::TIGHT)).child(chart);
        if lines > 0 {
            let fleet = &self.board_pane.fleet;
            let mut log = div().flex().flex_col().w_full().flex_shrink_0().h(px(lines as f32 * m::LABEL_ROW));
            if fleet.signals.is_empty() {
                // (The long words by the page's own width: by the width it is told, folded,
                // they came 16 points of page later than unfolded, found-6.)
                log = log.child(
                    StringView::new(if avail_w - self.page_insets() >= 604.0 { "Nothing has passed since this project was shown. Messages, jobs and questions show here as they happen." } else { "Nothing has passed yet." })
                        .small(true)
                        .dim(true)
                        .cut(true)
                        .height(m::LABEL_ROW),
                );
            }
            let shown: Vec<_> = fleet.signals.iter().take(lines).map(|(at, said)| (crate::hhmm(*at), said)).collect();
            let when_w = shown.iter().map(|(when, _)| f32::from(style::text_width(when.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL))).ceil()).fold(40.0, f32::max);
            for (when, said) in shown {
                log = log.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(m::TIGHT))
                        .w_full()
                        .child(div().w(px(when_w)).flex_shrink_0().child(StringView::new(when).small(true).dim(true).height(m::LABEL_ROW)))
                        .child(div().flex_1().min_w_0().child(StringView::new(said.clone()).small(true).cut(true).height(m::LABEL_ROW))),
                );
            }
            page = page.child(log);
        }
        page.into_element()
    }
}

/// A thing's caption as it is set under it: its state's mark, its name, the board's flag,
/// and what it says on as many lines as there is room for.
struct Caption {
    /// Where its first line (the mark, the name, the flag) starts, and how wide it is.
    left: Pixels,
    whole: Pixels,
    name_w: Pixels,
    mark_room: Pixels,
    flagged: bool,
    /// What it says, a line each: the words, where they start, how wide.
    lines: Vec<(SharedString, Pixels, Pixels)>,
    /// Something was cut short or left out (shown whole under the pointer).
    cut: bool,
    /// All of it.
    bounds: Bounds<Pixels>,
}

/// `item`'s caption, set: centred under it (or from its `caption_left`), kept inside
/// `inner`, a ship's on as many as `under_lines` lines. None where it has none.
fn set_caption(item: &Placed, under_lines: usize, inner: Bounds<Pixels>) -> Option<Caption> {
    if !item.labelled {
        return None;
    }
    let room = px(item.room);
    let line = item.name_line();
    let name_whole = style::text_width(item.name.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::BOLD));
    let name_w = name_whole.min(room);
    let mut cut = name_whole > room;
    let mark_room = if item.mark.is_some() { px(12.0) } else { px(0.0) };
    // (Not after a warning's own mark: "▲ b-web ▲" said one thing twice, or two things
    // alike.)
    let flagged = item.flagged && item.mark != Some(StatusMark::Warning);
    let flag_room = if flagged { px(13.0) } else { px(0.0) };
    let whole = mark_room + name_w + flag_room;
    let keep_in = |x: Pixels, width: Pixels| x.clamp(inner.left() + px(4.0), (inner.right() - width - px(4.0)).max(inner.left() + px(4.0)));
    let set = |width: Pixels| keep_in(item.caption_left.map_or(item.at.x - width / 2.0, px), width);
    let left = set(whole);
    let most = match item.look {
        Look::Ship { .. } => under_lines,
        Look::Vault | Look::Pool | Look::Crane { .. } => 1,
        Look::Launch | Look::Barge => under_lines.min(1),
    };
    cut |= !item.under.is_empty() && most == 0;
    let (mut l, mut r, mut bottom) = (left, left + whole, line + px(8.0));
    let mut lines = Vec::new();
    if !item.under.is_empty() && most > 0 {
        // (On as many lines as there is room for where one cuts it: each centred under
        // the name, and kept inside the well.)
        let font = style::ui_font(FontWeight::NORMAL);
        for (n, said) in wrapped(&item.under, f32::from(room), most, style::DETAIL_SIZE, &font).into_iter().enumerate() {
            let said = SharedString::from(said);
            let full = style::text_width(said.clone(), style::DETAIL_SIZE, font.clone());
            cut |= full > room || said.ends_with('…');
            let width = full.min(room);
            let at_left = set(width);
            (l, r, bottom) = (l.min(at_left), r.max(at_left + width), line + px(14.0 + n as f32 * 14.0 + 8.0));
            lines.push((said, at_left, width));
        }
    }
    Some(Caption { left, whole, name_w, mark_room, flagged, lines, cut, bounds: Bounds::from_corners(point(l - px(4.0), line - px(8.0)), point(r + px(4.0), bottom)) })
}

/// `text` on as many as `most` lines of at most `room`, for a caption centred under a
/// drawing: lines of about one length (the narrowest measure that takes no more lines:
/// "…before it is" over a lone "pushed" read as a mistake), and where it is still too
/// long for them, its last line cut at a word, with an ellipsis.
fn wrapped(text: &str, room: f32, most: usize, size: f32, font: &olo_kit::Font) -> Vec<String> {
    let wide = |line: &str| f32::from(style::text_width(SharedString::from(line.to_owned()), size, font.clone()));
    let at = |measure: f32| -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut rest = Some(text.trim().to_owned());
        while let Some(left) = rest.take() {
            if lines.len() + 1 >= most {
                lines.push(left);
                break;
            }
            let (first, more) = two_lines(&left, measure, size, font);
            lines.push(first);
            rest = more;
        }
        lines
    };
    if most == 0 {
        return Vec::new();
    }
    let mut lines = at(room);
    if lines.last().is_some_and(|last| wide(last) > room) {
        // (Too long for its lines: the last one's words while they fit with the mark.)
        let last = lines.pop().unwrap_or_default();
        let mut kept: Vec<&str> = last.split(' ').collect();
        while kept.len() > 1 && wide(&format!("{}…", kept.join(" "))) > room {
            kept.pop();
        }
        lines.push(format!("{}…", kept.join(" ").trim_end_matches([',', ':', ';', '.', ' '])));
        return lines;
    }
    if lines.len() > 1 {
        let n = lines.len();
        let mut measure = room;
        while measure > room * 0.5 {
            measure -= room * 0.04;
            let narrower = at(measure);
            if narrower.len() != n || narrower.iter().any(|line| wide(line) > measure) {
                break;
            }
            lines = narrower;
        }
    }
    lines
}

/// `text` on two lines of at most `width`: broken at the last space that fits, the second
/// line whatever is left (drawn cut where it is still too long). One line where it fits.
pub(crate) fn two_lines(text: &str, width: f32, size: f32, font: &olo_kit::Font) -> (String, Option<String>) {
    let fits = |part: &str| f32::from(style::text_width(SharedString::from(part.to_owned()), size, font.clone())) <= width;
    if fits(text) {
        return (text.to_owned(), None);
    }
    let mut at = None;
    for (i, c) in text.char_indices() {
        if c == ' ' {
            if !fits(&text[..i]) {
                break;
            }
            at = Some(i);
        }
    }
    match at {
        Some(i) => (text[..i].to_owned(), Some(text[i + 1..].to_owned())),
        None => (text.to_owned(), None),
    }
}
