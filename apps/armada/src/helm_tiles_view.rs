//! Each column shows one read-only screen. The client can wrap ordinary
//! output at a different width without resizing the agent's terminal.
use olo_armada_proto::helm_preview::{Frame, Ink, Tile};
use olo_kit::{Bounds, ContentMask, FontStyle, FontWeight, Painter, Pixels, TextRun, fill, metrics as m, point, px, size, style, theme, widgets::WARNING_AMBER};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

pub const HEADER: f32 = m::CONTROL_HEIGHT + 2. * m::TIGHT;
pub const GAP: f32 = 2. * m::TIGHT;
pub const PAUSE: Duration = Duration::from_millis(60);

#[derive(Clone, Copy, PartialEq)]
pub struct Grid {
    pub columns: usize,
    pub width: f32,
    pub pitch: f32,
    pub extent: f32,
    viewport: f32,
    count: usize,
}

impl Grid {
    pub fn new(viewport: f32, count: usize, cell: f32) -> Self {
        let minimum = 70. * cell + 2. * GAP;
        let columns = (((viewport + GAP) / (minimum + GAP)) as usize).min(count).max(1);
        let pitch = (viewport + GAP) / columns as f32;
        let extent = count.saturating_sub(columns) as f32 * pitch;
        Self { columns, width: pitch - GAP, pitch, extent, viewport, count }
    }

    pub fn visible(&self, left: f32) -> Range<usize> {
        if self.viewport <= 0. {
            return 0..0;
        }
        let x = left.clamp(0., self.extent);
        let first = ((x + GAP) / self.pitch).floor() as usize;
        let end = ((x + self.viewport) / self.pitch).ceil() as usize;
        first.min(self.count)..end.min(self.count)
    }
}

// A slice points into the bounded wire frame. Never split a grapheme.
// Each slice occupies a single display line, even at the narrowest width.
struct Slice {
    row: usize,
    run: usize,
    start: u16,
    width: u16,
    x: usize,
}

pub struct Screen {
    pub frame: Arc<Frame>,
    pub columns: usize,
    lines: Vec<Vec<Slice>>,
    cursor: Option<(usize, usize)>,
    pub fixed: bool,
}

impl Screen {
    pub fn new(frame: Arc<Frame>, columns: usize) -> Self {
        let layout = frame.layout.as_ref();
        let fixed = layout.is_none_or(|l| l.alternate);
        let width = if fixed { frame.cols as usize } else { columns.max(2) };
        let mut lines = vec![Vec::new()];
        let mut cursor = None;
        let mut base = 0;
        let mut wraps = layout.into_iter().flat_map(|l| &l.wrapped).peekable();
        let mut used = 1;
        for (y, row) in frame.changed.iter().enumerate() {
            let mut caret = layout.and_then(|l| l.cursor).filter(|&(_, cy)| cy == row.y).map(|(x, _)| base + x as usize);
            let mut end = base;
            for (i, run) in row.runs.iter().enumerate() {
                let mut at = base + run.x as usize;
                if !run.text.is_ascii() && at % width + run.width as usize > width {
                    if let Some(pos) = &mut caret
                        && *pos >= at
                    {
                        *pos += 1;
                    }
                    base += 1;
                    at += 1;
                }
                let mut start = 0;
                while start < run.width {
                    let x = at % width;
                    let take = (width - x).min((run.width - start) as usize) as u16;
                    if lines.len() <= at / width {
                        lines.resize_with(at / width + 1, Vec::new);
                    }
                    lines[at / width].push(Slice { row: y, run: i, start, width: take, x });
                    start += take;
                    at += take as usize;
                }
                end = at;
                used = lines.len();
            }
            if let Some(pos) = caret {
                cursor = Some((pos % width, pos / width));
                used = used.max(pos / width + 1);
                end = end.max(pos + 1);
            }
            if !fixed && let Some(&(_, span)) = wraps.next_if(|&&(r, _)| r == row.y) {
                base = (base + span as usize).max(end);
            } else {
                base = (end.max(base + 1)).div_ceil(width) * width;
            }
        }
        lines.resize_with(if fixed { frame.rows as usize } else { used }, Vec::new);
        Self { frame, columns, lines, cursor, fixed }
    }

    pub fn rows(&self) -> usize {
        self.lines.len()
    }

    fn text(&self, s: &Slice) -> &str {
        let text = &self.frame.changed[s.row].runs[s.run].text;
        if text.is_ascii() { &text[s.start as usize..(s.start + s.width) as usize] } else { text }
    }

    pub fn read(&self, row: usize) -> String {
        let mut out = String::new();
        let mut end = 0;
        for s in &self.lines[row] {
            out.extend(std::iter::repeat_n(' ', s.x - end));
            out.push_str(self.text(s));
            end = s.x + s.width as usize;
        }
        out
    }
}

#[derive(Clone)]
pub struct View {
    pub screen: Arc<Screen>,
    pub top: usize,
    pub left: usize,
    pub rows: usize,
    pub reading: Option<usize>,
}

impl View {
    pub fn paint(&self, g: &mut Painter, bounds: Bounds<Pixels>, metrics: &olo_rex_term::terminal_pane::Metrics, focused: bool) {
        let p = theme::palette();
        let bounds = style::snap(g, bounds);
        style::fill_rect(g, bounds, style::c(p.terminal.background));
        let mask = Bounds::from_corners(bounds.origin + point(px(GAP), px(m::TIGHT)), bounds.bottom_right() - point(px(GAP), px(m::TIGHT)));
        g.with_content_mask(Some(ContentMask { bounds: mask }), |g| self.cells(g, mask, metrics));
        style::sunken(g, bounds, &p, focused);
    }

    fn cells(&self, g: &mut Painter, screen: Bounds<Pixels>, metrics: &olo_rex_term::terminal_pane::Metrics) {
        let p = theme::palette();
        let palette = &p.terminal;
        let color = |rgb: Option<[u8; 3]>, fallback| rgb.map_or(fallback, |[r, g, b]| [r, g, b, 255]);
        let (cw, ch) = metrics.cell;
        let left = screen.left() - px(self.left as f32 * cw);
        let top = screen.top();
        let font_size = px(metrics.size);
        let mut faces = [None; 4];
        let mut glyphs = Vec::new();
        for (i, line) in self.screen.lines.iter().skip(self.top).take(self.rows).enumerate() {
            for s in line {
                if s.x + s.width as usize <= self.left || s.x >= self.left + self.screen.columns {
                    continue;
                }
                let run = &self.screen.frame.changed[s.row].runs[s.run];
                let cell_text = self.screen.text(s);
                let mut fg = color(run.ink.fg, palette.foreground);
                let mut bg = color(run.ink.bg, palette.background);
                let marked = |mask| run.ink.marks & mask != 0;
                if marked(Ink::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if marked(Ink::FAINT) {
                    fg = olo_theme::mix(fg, bg, 0.4);
                }
                let origin = point(left + px(cw * s.x as f32), top + px(ch * i as f32));
                let rect = style::snap(g, Bounds { origin, size: size(px(cw * f32::from(s.width)), px(ch)) });
                if bg != palette.background {
                    style::fill_rect(g, rect, style::c(bg));
                }
                let ink = style::c(fg);
                let baseline = style::snap_coord(g, origin.y + px(metrics.baseline));
                let font = || {
                    let mut font = style::mono_font(if marked(Ink::BOLD) { FontWeight::BOLD } else { FontWeight::NORMAL });
                    if marked(Ink::ITALIC) {
                        font.style = FontStyle::Italic;
                    }
                    font
                };
                // ASCII has one glyph per cell. Shape a grapheme as a
                // unit so combining marks and wide characters stay intact.
                if cell_text.is_ascii() {
                    let ts = g.text_system();
                    let face = usize::from(marked(Ink::BOLD)) + 2 * usize::from(marked(Ink::ITALIC));
                    let (id, table) = faces[face].get_or_insert_with(|| (ts.resolve_font(&font()), [None; 128]));
                    for (i, c) in cell_text.bytes().enumerate() {
                        if c != b' '
                            && let Some(glyph) = *table[usize::from(c)].get_or_insert_with(|| ts.glyph_for_char(*id, char::from(c)))
                        {
                            glyphs.push((point(origin.x + px(i as f32 * cw), baseline), *id, glyph, font_size, ink));
                        }
                    }
                } else {
                    let text = TextRun { len: cell_text.len(), font: font(), color: ink, background_color: None, underline: None, strikethrough: None, size: None };
                    let line = g.text_system().shape_line(cell_text.to_owned().into(), font_size, &[text], None);
                    let x = origin.x + (px(cw * f32::from(s.width)) - line.width) / 2.;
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
        let ink = style::c(p.terminal.foreground);
        if let Some((x, y)) = self.screen.cursor
            && (self.top..self.top + self.rows).contains(&y)
        {
            let at = point(left + px(x as f32 * cw), top + px((y - self.top + 1) as f32 * ch - 2.));
            style::hline(g, at.x, at.x + px(cw), at.y, ink);
        }
        if let Some(y) = self.reading
            && (self.top..self.top + self.rows).contains(&y)
        {
            style::hline(g, screen.left(), screen.right(), top + px((y - self.top + 1) as f32 * ch - 1.), ink);
        }
    }
}

#[derive(Default)]
pub struct Visible {
    active: Vec<Tile>,
}

impl Visible {
    pub fn active(&self) -> &[Tile] {
        &self.active
    }

    // Drop departing streams immediately. The deck requests new streams
    // once the strip settles on whole columns.
    pub fn replace(&mut self, tiles: Vec<Tile>, scrolling: bool) {
        if scrolling {
            self.active.retain(|tile| tiles.contains(tile));
        } else {
            self.active = tiles;
        }
    }
}

pub struct Heading<'a> {
    pub project: &'a str,
    pub host: &'a str,
    pub requests: u32,
    pub handle: &'a str,
    pub fixed: bool,
    pub status: &'a str,
    pub dot: crate::StatusMark,
}

impl Heading<'_> {
    pub fn paint(&self, g: &mut Painter, header: Bounds<Pixels>) {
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
        if !self.fixed && !self.handle.is_empty() && right - left > handle + px(96. + badge_width) {
            right = style::label(g, right, y, style::Align::Right, self.handle.to_owned(), style::DETAIL_SIZE, plain.clone(), muted).left() - gap;
        }
        let room = right - left - px(badge_width) - gap;
        let host = style::text_width(self.host.to_owned(), style::DETAIL_SIZE, plain.clone());
        let show_host = room > host + px(if self.fixed { 32. } else { 80. });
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
    fn reading_reflows_soft_breaks_and_keeps_wide_ink_and_hard_breaks() {
        use olo_armada_proto::helm_preview::{Layout, Row, Run, WHOLE};
        let tile = Tile { run: 1, tree_id: "t".into(), lead_id: "l".into(), pty_id: "p".into(), max_cols: WHOLE.0, max_rows: WHOLE.1 };
        let run = |x, width, text: &str| Run { x, width, text: text.into(), ink: Ink { fg: Some([1, 2, 3]), ..Default::default() } };
        let mut input = Frame {
            watch: 1,
            tile: 0,
            revision: 1,
            seq: 1,
            frame_base: None,
            source_cols: 5,
            source_rows: 3,
            cols: 5,
            rows: 3,
            top: 0,
            omitted_right: false,
            layout: None,
            changed: vec![Row { y: 0, runs: vec![run(0, 4, "word")] }, Row { y: 1, runs: vec![run(0, 2, "界"), run(2, 2, "ab")] }, Row { y: 2, runs: vec![run(1, 2, "ok")] }],
        };
        let mut received = None;
        assert!(input.clone().apply(&mut received, &tile));
        let old = Screen::new(Arc::new(input.clone()), 7);
        assert!(old.fixed);
        assert_eq!(old.read(0), "word");
        input.revision += 1;
        input.layout = Some(Layout { cursor: Some((4, 1)), wrapped: vec![(0, 4)], alternate: false });
        let patch = input.changes(received.as_ref()).unwrap();
        assert!(patch.changed.is_empty() && patch.apply(&mut received, &tile));
        let normal = Screen::new(Arc::new(received.unwrap()), 7);
        assert_eq!((normal.read(0), normal.read(1), normal.read(2)), ("word界a".into(), "b".into(), " ok".into()));
        assert_eq!(normal.cursor, Some((1, 1)));
        let narrow = Screen::new(normal.frame, 5);
        assert_eq!(narrow.read(1), "界ab");
        assert_eq!(narrow.cursor, Some((4, 1)));
        input.layout.as_mut().unwrap().alternate = true;
        let alternate = Screen::new(Arc::new(input), 7);
        assert!(alternate.fixed);
        assert_eq!(alternate.read(0), "word");
    }

    #[test]
    fn only_columns_in_the_viewport_receive_previews() {
        for (w, n) in [(390., 1), (899., 1), (900., 2), (1355., 2), (1356., 3), (1812., 4)] {
            let grid = Grid::new(w, 7, 6.);
            assert_eq!(grid.visible(0.), 0..n);
            assert_eq!(grid.visible(grid.extent), 7 - n..7);
            assert_eq!(grid.visible(GAP), 0..n);
            assert_eq!(grid.visible(GAP + 1.), 0..n + 1);
            assert_eq!(grid.visible(grid.pitch), 1..n + 1);
        }
        assert_eq!(Grid::new(1356., 1, 6.).width, 1356.);
    }

    #[test]
    fn scrolling_releases_departures_at_once_and_never_subscribes_in_passing() {
        let tile = |run| Tile { run, tree_id: format!("p{run}"), lead_id: "lead".into(), pty_id: run.to_string(), max_cols: 40, max_rows: 5 };
        let mut v = Visible::default();
        v.replace(vec![tile(1), tile(2)], false);
        v.replace(vec![tile(2), tile(3)], true);
        assert!(v.active() == [tile(2)]);
        v.replace(vec![tile(2), tile(4)], true);
        assert!(v.active() == [tile(2)]);
        v.replace(vec![tile(2), tile(4)], false);
        assert!(v.active() == [tile(2), tile(4)]);
        v.replace(Vec::new(), true);
        assert!(v.active().is_empty());
    }
}
