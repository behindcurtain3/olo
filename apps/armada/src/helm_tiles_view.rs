//! A window lends the grid a viewport below the heading. Each tile has one
//! focus target. Its terminal is painted from cells and owns no input.

use olo_armada_proto::helm_preview::{Frame, Ink, Tile};
use olo_kit::{Bounds, ContentMask, FontStyle, FontWeight, Painter, Pixels, TextRun, fill, metrics as m, point, px, size, style, theme, widgets::WARNING_AMBER};
use std::ops::Range;
use std::time::{Duration, Instant};

const HEADER: f32 = m::CONTROL_HEIGHT + 2. * m::TIGHT;
const GAP: f32 = 2. * m::TIGHT;
const PAD: f32 = m::SELECTION_PAD;
const MIN_WIDTH: f32 = 420.;
const MIN_HEIGHT: f32 = 180.;
const PAUSE: Duration = Duration::from_millis(60);

#[derive(Clone, Copy)]
pub struct Grid {
    pub columns: usize,
    pub width: f32,
    pub height: f32,
    pub extent: f32,
    viewport: f32,
    count: usize,
}

impl Grid {
    pub fn new(width: f32, viewport: f32, count: usize) -> Self {
        let columns = if count > 1 && width >= 2. * MIN_WIDTH + GAP { 2 } else { 1 };
        let bands = count.div_ceil(columns);
        let shown = if bands > 1 && viewport >= 2. * MIN_HEIGHT + GAP { 2. } else { 1. };
        let width = ((width + GAP) / columns as f32 - GAP).max(0.);
        let height = ((viewport + GAP) / shown - GAP).max(HEADER + 2. * PAD);
        let extent = (bands as f32 * (height + GAP) - GAP).max(0.);
        Self { columns, width, height, extent, viewport, count }
    }

    pub fn bounds(&self, index: usize) -> Bounds<Pixels> {
        let x = (index % self.columns) as f32 * (self.width + GAP);
        let y = (index / self.columns) as f32 * (self.height + GAP);
        Bounds { origin: point(px(x), px(y)), size: size(px(self.width), px(self.height)) }
    }

    /// Reflow from the project that was first before the resize, even
    /// when it shares a row with earlier projects at the new width.
    pub fn restore<T: PartialEq>(&self, projects: &[T], leading: &T) -> Option<f32> {
        let index = projects.iter().position(|p| p == leading)?;
        Some(f32::from(self.bounds(index).top()).min((self.extent - self.viewport).max(0.)))
    }

    pub fn visible(&self, top: f32) -> Range<usize> {
        let top = top.max(0.);
        let pitch = self.height + GAP;
        if self.viewport <= 0. {
            return 0..0;
        }
        let first = ((top + GAP) / pitch).floor() as usize;
        let end = (((top + self.viewport - HEADER) / pitch).ceil() as usize).max(first);
        (first * self.columns).min(self.count)..(end * self.columns).min(self.count)
    }
}

#[derive(Default)]
pub struct Visible {
    active: Vec<Tile>,
    pending: Vec<Tile>,
    pub deadline: Option<Instant>,
}

impl Visible {
    pub fn active(&self) -> &[Tile] {
        &self.active
    }

    /// Return true only when the worker needs a new watch.
    pub fn replace(&mut self, tiles: Vec<Tile>, scrolling: bool, now: Instant) -> bool {
        self.deadline = None;
        self.pending.clear();
        if scrolling {
            let count = self.active.len();
            self.active.retain(|tile| tiles.contains(tile));
            if tiles.iter().any(|tile| !self.active.contains(tile)) {
                self.pending = tiles;
                self.deadline = Some(now + PAUSE);
            }
            return self.active.len() != count;
        }
        if self.active == tiles {
            return false;
        }
        self.active = tiles;
        true
    }

    pub fn settle(&mut self, now: Instant) -> bool {
        if self.deadline.is_none_or(|when| when > now) {
            return false;
        }
        self.deadline = None;
        let tiles = std::mem::take(&mut self.pending);
        self.replace(tiles, false, now)
    }
}

/// The window supplies localized status and reason text. A lost connection,
/// stopped lead or older host never paints the last live terminal underneath.
pub enum Body<'a> {
    Live(&'a Frame, &'a olo_rex_term::terminal_pane::Metrics, Option<&'a str>),
    Waiting,
    Stale(&'a str),
    Disconnected(&'a str),
    Stopped(&'a str),
    OlderHost(&'a str),
}

pub struct Heading<'a> {
    pub project: &'a str,
    pub host: &'a str,
    pub requests: u32,
    pub handle: &'a str,
    pub status: &'a str,
    pub dot: crate::StatusMark,
}

impl Grid {
    pub fn paint(&self, g: &mut Painter, bounds: Bounds<Pixels>, heading: &Heading<'_>, body: Body<'_>, focused: bool) {
        let p = theme::palette();
        let bounds = style::snap(g, bounds);
        let header = style::snap(g, Bounds { origin: bounds.origin, size: size(bounds.size.width, px(HEADER)) });
        let screen = Bounds::from_corners(point(bounds.left(), header.bottom()), bounds.bottom_right());
        style::fill_rect(g, header, style::c(p.panel_background));
        style::raised(g, header, &p);
        g.with_content_mask(Some(ContentMask { bounds: header }), |g| heading.paint(g, header));
        style::fill_rect(g, screen, style::c(p.terminal.background));
        g.with_content_mask(Some(ContentMask { bounds: screen }), |g| match body {
            Body::Live(frame, metrics, hint) => {
                let mut area = screen;
                if let Some(hint) = hint {
                    area.size.height -= px(HEADER);
                    style::label_fit(
                        g,
                        screen.center().x,
                        area.bottom() + px(HEADER / 2.),
                        style::Align::Center,
                        hint.to_owned(),
                        style::DETAIL_SIZE,
                        style::ui_font(FontWeight::NORMAL),
                        style::c(p.terminal.foreground),
                        screen.size.width - px(2. * PAD),
                    );
                }
                self.cells(g, area, frame, metrics);
            }
            Body::Waiting => (),
            Body::Stale(reason) | Body::Disconnected(reason) | Body::Stopped(reason) | Body::OlderHost(reason) => {
                style::label_fit(
                    g,
                    screen.center().x,
                    screen.center().y,
                    style::Align::Center,
                    reason.to_owned(),
                    style::PLAIN_SIZE,
                    style::ui_font(FontWeight::NORMAL),
                    style::c(p.terminal.foreground),
                    screen.size.width - px(2. * PAD),
                );
            }
        });
        style::sunken(g, screen, &p, focused);
    }

    fn cells(&self, g: &mut Painter, screen: Bounds<Pixels>, frame: &Frame, metrics: &olo_rex_term::terminal_pane::Metrics) {
        let p = theme::palette();
        let palette = &p.terminal;
        let color = |rgb: Option<[u8; 3]>, fallback| rgb.map_or(fallback, |[r, g, b]| [r, g, b, 255]);
        // Fit the whole surface about its centre as in Ctrl+Up. Scale
        // the cell pitch once. Rounding every cell would move the last
        // column away from the right edge on fractional displays.
        let (cw, ch) = metrics.cell;
        let width = cw * f32::from(frame.cols);
        let height = ch * f32::from(frame.rows);
        let zoom = ((f32::from(screen.size.width) - 2. * PAD) / width).min((f32::from(screen.size.height) - 2. * PAD) / height).min(1.);
        if zoom <= 0. {
            return;
        }
        let left = screen.center().x - px(width * zoom / 2.);
        let top = screen.center().y - px(height * zoom / 2.);
        let (cw, ch) = (cw * zoom, ch * zoom);
        let font_size = px(metrics.size * zoom);
        let mut faces = [None; 4];
        let mut glyphs = Vec::new();
        for row in &frame.changed {
            for run in &row.runs {
                let mut fg = color(run.ink.fg, palette.foreground);
                let mut bg = color(run.ink.bg, palette.background);
                let marked = |mask| run.ink.marks & mask != 0;
                if marked(Ink::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if marked(Ink::FAINT) {
                    fg = olo_theme::mix(fg, bg, 0.4);
                }
                let origin = point(left + px(cw * f32::from(run.x)), top + px(ch * f32::from(row.y)));
                let rect = style::snap(g, Bounds { origin, size: size(px(cw * f32::from(run.width)), px(ch)) });
                if bg != palette.background {
                    style::fill_rect(g, rect, style::c(bg));
                }
                let ink = style::c(fg);
                let baseline = style::snap_coord(g, origin.y + px(metrics.baseline * zoom));
                let font = || {
                    let mut font = style::mono_font(if marked(Ink::BOLD) { FontWeight::BOLD } else { FontWeight::NORMAL });
                    if marked(Ink::ITALIC) {
                        font.style = FontStyle::Italic;
                    }
                    font
                };
                // ASCII has one glyph per cell. Shape a grapheme as a
                // unit so combining marks and wide characters stay intact.
                if run.text.is_ascii() {
                    let ts = g.text_system();
                    let face = usize::from(marked(Ink::BOLD)) + 2 * usize::from(marked(Ink::ITALIC));
                    let (id, table) = faces[face].get_or_insert_with(|| (ts.resolve_font(&font()), [None; 128]));
                    for (i, c) in run.text.bytes().enumerate() {
                        if c != b' '
                            && let Some(glyph) = *table[usize::from(c)].get_or_insert_with(|| ts.glyph_for_char(*id, char::from(c)))
                        {
                            glyphs.push((point(origin.x + px(i as f32 * cw), baseline), *id, glyph, font_size, ink));
                        }
                    }
                } else {
                    let text = TextRun { len: run.text.len(), font: font(), color: ink, background_color: None, underline: None, strikethrough: None, size: None };
                    let line = g.text_system().shape_line(run.text.clone().into(), font_size, &[text], None);
                    let x = origin.x + (px(cw * f32::from(run.width)) - line.width) / 2.;
                    let _ = line.paint(point(x, baseline - line.ascent), line.ascent + line.descent, g);
                }
                if marked(Ink::UNDERLINE) {
                    style::hline(g, rect.left(), rect.right(), baseline + px(1.), ink);
                }
                if marked(Ink::STRIKE) {
                    style::hline(g, rect.left(), rect.right(), rect.center().y, ink);
                }
                if marked(Ink::OVERLINE) {
                    style::hline(g, rect.left(), rect.right(), rect.top(), ink);
                }
            }
        }
        g.paint_glyphs(glyphs);
    }
}

impl Heading<'_> {
    fn paint(&self, g: &mut Painter, header: Bounds<Pixels>) {
        let p = theme::palette();
        let gap = px(GAP);
        let y = header.center().y;
        let ink = style::c(p.panel_text);
        let muted = style::c(olo_theme::mix(p.panel_text, p.panel_background, 0.25));
        let bold = style::ui_font(FontWeight::BOLD);
        let plain = style::ui_font(FontWeight::NORMAL);
        let mut left = header.left() + gap;
        let mut right = header.right() - gap;
        let badge = self.requests.to_string();
        let badge_width = if self.requests > 0 { (f32::from(style::text_width(badge.clone(), style::DETAIL_SIZE, bold.clone())) + GAP).ceil().max(16.) } else { 0. };
        let dot = 8.;
        let status = style::label_fit(g, right, y, style::Align::Right, self.status.to_owned(), style::DETAIL_SIZE, plain.clone(), ink, header.size.width * 0.32);
        right = status.left() - gap - px(dot / 2.);
        let lamp = style::snap_centred(g, point(right, y), dot, dot);
        crate::paint_status_mark(g, lamp.center(), dot, self.dot, p.panel_background);
        right = lamp.left() - gap;
        let handle = style::text_width(self.handle.to_owned(), style::DETAIL_SIZE, plain.clone());
        if !self.handle.is_empty() && right - left > handle + px(96. + badge_width) {
            right = style::label(g, right, y, style::Align::Right, self.handle.to_owned(), style::DETAIL_SIZE, plain.clone(), muted).left() - gap;
        }
        let room = right - left - px(badge_width) - gap;
        let host = style::text_width(self.host.to_owned(), style::DETAIL_SIZE, plain.clone());
        let show_host = room > host + px(80.);
        let max = if show_host { room - host - gap } else { room };
        left = style::label_fit(g, left, y, style::Align::Left, self.project.to_owned(), style::PLAIN_SIZE, bold.clone(), ink, max.max(px(0.))).right() + gap;
        if self.requests > 0 {
            let at = style::snap_centred(g, point(left + px(badge_width / 2.), y), badge_width, 16.);
            g.paint_quad(fill(at, style::c(WARNING_AMBER)).corner_radii(px(8.)));
            style::label(g, at.center().x, y, style::Align::Center, badge, style::DETAIL_SIZE, bold, style::c(olo_theme::BLACK));
            left = at.right() + gap;
        }
        if show_host {
            style::label_fit(g, left, y, style::Align::Left, self.host.to_owned(), style::DETAIL_SIZE, plain, muted, right - left);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tile_bodies_in_the_viewport_receive_previews() {
        for (w, h, n, x, y) in [(1350., 668., 7, 2, 2), (1382., 446., 7, 2, 2), (1382., 691., 16, 2, 2), (591., 465., 7, 1, 2), (591., 134., 7, 1, 1), (390., 320., 7, 1, 1)] {
            let grid = Grid::new(w, h, n);
            assert_eq!((grid.columns, grid.visible(0.)), (x, 0..x * y));
            assert_eq!(grid.visible(-h), grid.visible(0.));
            assert_eq!(grid.bounds(x * y - 1).bottom(), px(h));
            let projects = (0..n).collect::<Vec<_>>();
            let top = grid.restore(&projects, &(n - 1)).unwrap();
            assert!(grid.visible(top).contains(&(n - 1)));
            assert_eq!(grid.visible(GAP + HEADER).end, x * y, "only the next heading is visible");
            assert_eq!(grid.visible(GAP + HEADER + 1.).end, (x * (y + 1)).min(n));
        }
    }

    #[test]
    fn scrolling_releases_departures_at_once_and_never_subscribes_in_passing() {
        let tile = |run| Tile { run, tree_id: format!("p{run}"), lead_id: "lead".into(), pty_id: run.to_string(), max_cols: 40, max_rows: 5 };
        let mut v = Visible::default();
        let now = Instant::now();
        assert!(v.replace(vec![tile(1), tile(2)], false, now));
        assert!(v.replace(vec![tile(2), tile(3)], true, now));
        assert!(v.active() == [tile(2)]);
        assert!(!v.replace(vec![tile(2), tile(4)], true, now + PAUSE / 2));
        assert!(!v.settle(now + PAUSE));
        assert!(v.settle(now + PAUSE + PAUSE / 2));
        assert!(v.active() == [tile(2), tile(4)]);
        assert!(v.deadline.is_none());
        assert!(v.replace(Vec::new(), true, now + 2 * PAUSE));
        assert!(v.active().is_empty() && v.deadline.is_none());
    }
}
