//! The server paints the bundle in the group's content rectangle.
//! Measuring, painting and finding a row all use the same device pixels.
//! The compositor supplies public rows and icons already decoded at
//! their display size. Nothing here opens a file or talks to a client.

mod controls;
mod edit;
mod navigation;
pub use navigation::{Input, Navigation, Response};

use std::sync::Arc;

use olo_kit_base::{metrics, tr};
use olo_theme::{
    Palette, Rgba,
    deco::{MAX_TAB_WIDTH, TAB_HEIGHT},
    fonts::{PLAIN_SIZE, TAB_SIZE},
    mix, readable,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::Row;
use crate::{
    shell::deco::{fill, lines},
    text,
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w: w.max(0), h: h.max(0) }
    }

    fn inset(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w - dx * 2, self.h - dy * 2)
    }

    fn right(self) -> i32 {
        self.x + self.w
    }

    fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn contains(self, (x, y): (i32, i32)) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    fn paint(self, image: &mut Pixmap, c: Rgba) {
        fill(image, self.x, self.y, self.w, self.h, c);
    }

    fn edge(self, image: &mut Pixmap, line: i32, top: Rgba, bottom: Rgba) {
        if self.w < 2 * line || self.h < 2 * line {
            return;
        }
        fill(image, self.x, self.y, self.w - line, line, top);
        fill(image, self.x, self.y + line, line, self.h - line * 2, top);
        fill(image, self.x, self.bottom() - line, self.w, line, bottom);
        fill(image, self.right() - line, self.y, line, self.h - line, bottom);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Filter,
    Row(u64),
    Check(u64),
    Scroll,
    Clear,
    Selected,
    All,
    Show,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Panel {
    pub name: String,
    edit: Option<edit::Edit>,
    pub mixed: bool,
    pub rows: Vec<Row>,
    pub total: usize,
    pub filter: String,
    pub checked: Vec<u64>,
    pub focus: Option<Hit>,
    pub first: usize,
}

impl Panel {
    pub(super) fn editing(&self) -> bool {
        self.edit.is_some()
    }
}

#[derive(Default)]
pub struct Cuts {
    pub heading: bool,
    pub rows: Vec<u64>,
}

/// All areas are relative to the same top left physical pixel.
pub struct Layout {
    pub heading: Area,
    pub filter: Area,
    pub well: Area,
    pub columns: Area,
    pub scroll: Area,
    pub track: Area,
    pub thumb: Area,
    pub rows: Vec<(u64, Area, Area)>,
    pub first: usize,
    pub capacity: usize,
    pub buttons: Vec<(Hit, Area, String)>,
    hint: Area,
    placeholder: String,
    narrow: bool,
    scale: f64,
}

fn width(value: &str, size: f32, bold: bool) -> i32 {
    text::measure(value, size, bold).ceil() as i32
}

impl Panel {
    pub fn layout(&self, w: i32, h: i32, scale: f64) -> Layout {
        let px = |v: f32| (scale * v as f64).round() as i32;
        let font = PLAIN_SIZE * scale as f32;
        let (line, _) = lines(scale);
        let control = px(metrics::CONTROL_HEIGHT);
        let short = h < px(190.);
        let gap = px(if short { metrics::TIGHT } else { metrics::SPACING });
        let margin = px(if short || w < px(300.) { metrics::TIGHT } else { metrics::WINDOW_INSET }).min(w / 8).min(h / 8);
        let room = Area::new(0, 0, w, h).inset(margin, margin);
        let app_column = width(tr!("Application"), font, true) + px(2. * metrics::CELL_INSET);
        let narrow = room.w < px(370.).max(app_column * 5 / 2 + px(50.));
        let placeholder = if narrow { tr!("Filter") } else { tr!("Filter tabs") }.to_owned();
        let filter_min = width(&placeholder, font, false) + 2 * px(metrics::TEXT_INSET);
        let filter_w = (room.w * 2 / 5).clamp(filter_min, px(200.).max(filter_min)).min(room.w);
        let mut heading = Area::default();
        let mut filter = Area::default();
        let mut top = room.y;
        let mut bottom = room.bottom();
        let row_h = px(if narrow { 2. * metrics::LABEL_ROW + metrics::TIGHT } else { metrics::DESKBAR_ROW_HEIGHT });
        let minimum = if self.rows.is_empty() { control + gap + px(metrics::LABEL_ROW) } else { row_h } + 4 * line;
        let mut buttons = Vec::new();
        let mut hint = Area::default();
        let all = if self.total == 1 { tr!("Show Last Tab").to_owned() } else { tr!("Show All {}", self.total) };
        let mut actions = Vec::new();
        if !self.checked.is_empty() {
            actions.push((Hit::Selected, tr!("Show Selected").to_owned()));
        }
        actions.push((Hit::All, all));
        let button_w = |label: &str| (width(label, font, false) + 2 * px(metrics::CONTROL_PAD)).max(px(metrics::BUTTON_MIN_WIDTH));
        let wanted = actions.iter().map(|(_, s)| button_w(s)).sum::<i32>() + gap * (actions.len() as i32 - 1);
        if wanted > room.w {
            actions = vec![(Hit::Show, tr!("Show").to_owned())];
        }
        if room.h >= minimum + gap + control && ((self.edit.is_none() && self.focus != Some(Hit::Filter)) || room.h >= minimum + 2 * (gap + control)) {
            let mut end = room.right();
            for (action, label) in actions.into_iter().rev() {
                let size = button_w(&label).min(room.w);
                let at = Area::new(end - size, bottom - control, size, control);
                end = at.x - gap;
                buttons.push((action, at, label));
            }
            buttons.reverse();
            hint = Area::new(room.x, bottom - control, end - room.x, control);
            bottom -= gap + control;
        }
        if self.edit.is_some() || bottom - top >= minimum + gap + control {
            let head = Area::new(room.x, top, room.w, control);
            if self.edit.is_some() {
                heading = head;
            } else if room.w >= filter_min + gap + px(90.) {
                heading = Area::new(head.x, top, head.w - gap - filter_w, control);
                filter = Area::new(head.right() - filter_w, top, filter_w, control);
            } else if self.focus == Some(Hit::Filter) || !self.filter.is_empty() {
                filter = head;
            } else {
                heading = head;
            }
            top += control + gap;
        }
        let well = Area::new(room.x, top, room.w, bottom - top);
        let mut list = well.inset(2 * line, 2 * line);
        let mut columns = Area::default();
        let header = px(controls::HEADER_HEIGHT);
        if !narrow && list.h >= header + minimum - 4 * line {
            columns = Area::new(list.x, list.y, list.w, header);
            list.y += header;
            list.h -= header;
        }
        let capacity = (list.h / row_h).max(1) as usize;
        let first = self.first.min(self.rows.len().saturating_sub(capacity));
        let mut scroll = Area::default();
        let mut track = Area::default();
        let mut thumb = Area::default();
        if self.rows.len() > capacity && list.w > px(80.) {
            let bar = px(controls::SCROLL_BAR);
            scroll = Area::new(list.right() - bar, list.y, bar, list.h);
            list.w -= bar;
            let least = px(controls::SCROLL_BAR + 4.);
            track = if list.h > 2 * bar + least { scroll.inset(0, bar) } else { scroll };
            let min = least.min(track.h / 2);
            let h = (track.h as usize * capacity).div_ceil(self.rows.len()) as i32;
            let h = h.clamp(min, track.h);
            let offset = ((track.h - h) as usize * first / (self.rows.len() - capacity)) as i32;
            thumb = Area::new(track.x, track.y + offset, bar, h);
        }
        let mut rows = Vec::new();
        for (i, row) in self.rows.iter().skip(first).take(capacity).enumerate() {
            let at = Area::new(list.x, list.y + row_h * i as i32, list.w, row_h.min(list.h));
            let mark = px(metrics::MARK_SIZE).min(at.h);
            let check = Area::new(at.x + px(metrics::CELL_INSET), at.y + (at.h - mark) / 2, mark, mark);
            rows.push((row.id, at, check));
        }
        if self.rows.is_empty() && list.h >= control {
            let label = tr!("Clear Filter").to_owned();
            let bw = button_w(&label).min(list.w);
            let y = (list.y + (list.h / 3).max(px(metrics::LABEL_ROW)) + gap).min(list.bottom() - control);
            buttons.push((Hit::Clear, Area::new(list.x + (list.w - bw) / 2, y, bw, control), label));
        }
        Layout { heading, filter, well, columns, scroll, track, thumb, rows, first, capacity, buttons, hint, placeholder, narrow, scale }
    }
}

impl Layout {
    pub fn hit(&self, at: (i32, i32)) -> Option<Hit> {
        if self.filter.contains(at) {
            return Some(Hit::Filter);
        }
        if self.scroll.contains(at) {
            return Some(Hit::Scroll);
        }
        for (target, area, _) in &self.buttons {
            if area.contains(at) {
                return Some(*target);
            }
        }
        for &(id, row, check) in &self.rows {
            if row.contains(at) {
                return Some(if check.contains(at) { Hit::Check(id) } else { Hit::Row(id) });
            }
        }
        None
    }
}

fn label(image: &mut Pixmap, area: Area, value: &str, ink: Rgba, size: f32, bold: bool, centre: bool) -> bool {
    if area.w <= 0 || area.h < size.ceil() as i32 || value.is_empty() {
        return !value.is_empty();
    }
    // A client can put newlines in a public title. Each cell owns one line.
    let clean;
    let value = if value.contains(char::is_control) {
        clean = value.replace(char::is_control, " ");
        &clean
    } else {
        value
    };
    let said = text::middle(value, size, bold, area.w);
    let x = if centre { area.x + (area.w - width(&said, size, bold)) / 2 } else { area.x };
    text::draw(image, &said, x as f32, text::top_for_centre(area.y as f32 + area.h as f32 / 2., size, bold), size, bold, ink);
    said != value
}

fn icon(image: &mut Pixmap, at: Area, picture: Option<Arc<Pixmap>>) {
    if let Some(picture) = picture.filter(|p| p.width() as i32 == at.w && p.height() as i32 == at.h) {
        image.draw_pixmap(at.x, at.y, picture.as_ref().as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
}

impl Layout {
    /// Paint into exactly the content size passed to layout. The icon
    /// lookup is a cache read. Its argument is the requested pixel size.
    pub fn paint(&self, image: &mut Pixmap, p: &Palette, data: &Panel, lookup: impl Fn(&str, u32) -> Option<Arc<Pixmap>>) -> Cuts {
        let mut cuts = Cuts::default();
        let px = |v: f32| (self.scale * v as f64).round() as i32;
        let font = PLAIN_SIZE * self.scale as f32;
        let (line, _) = lines(self.scale);
        let inset = px(metrics::CELL_INSET);
        let gap = px(metrics::TIGHT);
        let faint = |ink, bg| readable(mix(ink, bg, 0.3), bg, 4.5);
        let bg = p.panel_background;
        Area::new(0, 0, image.width() as i32, image.height() as i32).paint(image, p.panel_background);
        if let Some(edit) = &data.edit {
            edit.paint(self, image, p);
        } else {
            cuts.heading = label(image, self.heading, &data.name, p.panel_text, 1.25 * font, true, false);
        }
        if self.filter.w > 0 {
            let focused = data.focus == Some(Hit::Filter);
            self.filter.paint(image, p.document_background);
            self.filter.well(image, line, p.sunken_well(), focused.then_some(p.keyboard_navigation));
            let field = self.filter.inset(inset, 0);
            if data.filter.is_empty() && !focused {
                let hint = mix(p.panel_text, bg, if p.is_dark() { 0.6 } else { 0.5 });
                label(image, field, &self.placeholder, hint, font, false, false);
            } else {
                let value = text::middle(&data.filter, font, false, field.w - line);
                label(image, field, &value, p.document_text, font, false, false);
                if focused {
                    fill(image, field.x + width(&value, font, false), field.y + line * 3, line, field.h - line * 6, p.document_text);
                }
            }
        }

        self.well.paint(image, p.list_background);
        self.well.well(image, line, p.sunken_well(), None);
        let content = self.well.inset(2 * line, 2 * line);
        let icon_px = px(16.);
        let left = content.x + inset * 2 + px(metrics::MARK_SIZE);
        let right = content.right() - self.scroll.w - inset;
        let app = tr!("Application");
        let title = tr!("Window");
        let (one, two) = if data.mixed { (app, title) } else { (title, app) };
        let split = if data.mixed { left + (right - left) * 2 / 5 } else { right - (right - left) * 2 / 5 };
        let first = |r: Area| Area::new(left, r.y, split - left - inset, r.h);
        let second = |r: Area| Area::new(split + inset, r.y, right - split - inset, r.h);
        if self.columns.h > 0 {
            self.header(image, p, split);
            let h = Area { h: self.columns.h - line, ..self.columns };
            label(image, first(h), one, p.panel_text, font, false, false);
            label(image, second(h), two, p.panel_text, font, false, false);
        }
        for (&(id, at, check), row) in self.rows.iter().zip(data.rows.iter().skip(self.first)) {
            let selected = data.edit.is_none() && matches!(data.focus, Some(Hit::Row(n) | Hit::Check(n)) if n == id);
            let (ink, bg) = if selected {
                at.paint(image, p.list_selected_background);
                (p.list_selected_item_text, p.list_selected_background)
            } else {
                (p.list_item_text, p.list_background)
            };
            if at.w < 2 * inset + check.w {
                continue;
            }
            check.check(image, p, self.scale, data.checked.contains(&id));
            let (mut caption, mut who) = if self.narrow {
                let y = at.y + at.h / 2;
                let x = left + icon_px + gap;
                (Area::new(x, y - px(metrics::LABEL_ROW), right - x, px(metrics::LABEL_ROW)), Area::new(x, y, right - x, px(metrics::LABEL_ROW)))
            } else if data.mixed {
                (second(at), first(at))
            } else {
                (first(at), second(at))
            };
            let icon_x = if self.narrow { left } else { who.x };
            if icon_x + icon_px <= right && at.h >= icon_px {
                icon(image, Area::new(icon_x, at.y + (at.h - icon_px) / 2, icon_px, icon_px), lookup(&row.app_id, icon_px as u32));
            }
            if !self.narrow {
                who.x += icon_px + gap;
                who.w -= icon_px + gap;
            }
            if caption.w >= row.mark.advance(self.scale) {
                let gap = row.mark.draw(image, caption.x, caption.y as f32 + caption.h as f32 / 2., self.scale, ink);
                caption.x += gap;
                caption.w -= gap;
            }
            let cut = label(image, caption, &row.name, ink, font, false, false);
            if label(image, who, &row.app, if self.narrow { faint(ink, bg) } else { ink }, font, false, false) || cut {
                cuts.rows.push(id);
            }
        }
        if self.scroll.w != 0 {
            self.scrollbar(image, p);
        }
        if let Some((_, clear, _)) = self.buttons.iter().find(|(hit, _, _)| *hit == Hit::Clear) {
            let msg = Area::new(content.x + inset, clear.y - gap - px(metrics::LABEL_ROW), content.w - inset * 2, px(metrics::LABEL_ROW));
            if msg.y >= content.y + self.columns.h {
                label(image, msg, tr!("No matching tabs"), p.list_item_text, font, false, true);
            }
        }
        for (hit, button, word) in &self.buttons {
            button.face(image, line, p.button_face(false, false), false);
            let words = button.inset(inset, 0);
            label(image, words, word, p.control_text, font, false, true);
            if data.focus == Some(*hit) {
                let w = width(word, font, false).min(words.w);
                fill(image, words.x + (words.w - w) / 2, words.bottom() - 2 * line - px(2.), w, line, p.keyboard_navigation);
            }
        }
        let hint = if !data.checked.is_empty() {
            // English uses one form. French and Russian change the word with the count.
            let selected = olo_kit_base::words::count(data.checked.len() as u64, "{n} selected", "{n} selected");
            if data.filter.is_empty() {
                selected
            } else {
                let both = tr!("{} · {}", selected, tr!("{} of {}", data.rows.len(), data.total));
                if width(&both, font, false) <= self.hint.w { both } else { selected }
            }
        } else if !data.filter.is_empty() {
            tr!("{} of {}", data.rows.len(), data.total)
        } else if !self.narrow {
            tr!("Click a row to show its tab.").to_owned()
        } else {
            String::new()
        };
        if width(&hint, font, false) <= self.hint.w {
            label(image, self.hint, &hint, faint(p.panel_text, p.panel_background), font, false, false);
        }
        cuts
    }
}

/// A bundle occupies the first slot on the strip. Leave room for its
/// mark, number and count before dividing the rest between exposed tabs.
pub struct Strip<'a> {
    pub name: &'a str,
    /// The automatic name when two custom names coincide. Prefer it
    /// whole to a cut suffix that could belong to either bundle.
    pub distinguish: Option<&'a str>,
    pub number: u64,
    pub count: usize,
    pub has_icon: bool,
    pub attention: bool,
}

pub(super) const MARK_END: i32 = 22;

impl Strip<'_> {
    pub(super) fn full_name(&self) -> String {
        self.distinguish.map_or_else(|| self.name.to_owned(), |suffix| tr!("{} ({})", self.name, suffix))
    }

    pub fn slots(&self, exposed: &[i32], frame: i32, scale: f64) -> Vec<(i32, i32)> {
        let compact = format!("{} ({})", self.number, self.count);
        let full = format!("{} ({})", self.full_name(), self.count);
        // Each edge can round outwards at an odd frame origin.
        let pads = 30 + if self.attention { 12 } else { 0 };
        let points = |s: &str| (width(s, TAB_SIZE * scale as f32, true) as f64 / scale).ceil() as i32;
        let least = pads + points(&compact);
        let wanted = pads + points(&full) + if self.has_icon { 20 } else { 0 };
        let n = exposed.len() as i32;
        // Allow every exposed tab its equal share before growing the
        // label beyond the bundle's number and count.
        let outside = exposed.iter().copied().max().unwrap_or(0).saturating_mul(n);
        let room = (frame - outside).max(least).min(frame - n);
        let take = wanted.min(MAX_TAB_WIDTH).min(room).max(1);
        let mut slots = vec![(0, take)];
        slots.extend(super::groups::tab_bar(exposed, frame - take).into_iter().map(|(x, w)| (x + take, w)));
        slots
    }

    fn caption(&self, room: i32, scale: f64) -> (String, bool) {
        let size = TAB_SIZE * scale as f32;
        let count = format!(" ({})", self.count);
        let full = format!("{}{count}", self.full_name());
        let needed = width(&full, size, true);
        if needed <= room {
            return (full, self.has_icon && needed + (20. * scale).round() as i32 <= room);
        }
        let available = room - width(&count, size, true);
        let short = if let Some(identity) = self.distinguish { identity.to_owned() } else { text::middle(self.name, size, true, available) };
        let brief = format!("{}{count}", self.number);
        let suffix = self.number.to_string();
        if short.chars().count() < 5 || (self.name.contains(&suffix) && !short.contains(&suffix)) || width(&format!("{short}{count}"), size, true) > room {
            return (brief, false);
        }
        (format!("{short}{count}"), false)
    }

    pub(super) fn cut(&self, w: i32, scale: f64) -> bool {
        let pads = [MARK_END, 6, if self.attention { 12 } else { 0 }].map(|v| (v as f64 * scale).round() as i32);
        width(&format!("{} ({})", self.full_name(), self.count), TAB_SIZE * scale as f32, true) > w - pads.iter().sum::<i32>()
    }

    pub fn paint(&self, palette: &Palette, w: i32, scale: f64, focused: bool, picture: Option<Arc<Pixmap>>) -> Pixmap {
        let px = |v: i32| (v as f64 * scale).round() as i32;
        let h = px(TAB_HEIGHT + olo_theme::deco::BORDER) - px(olo_theme::deco::BORDER);
        let (mut image, _, _, _, ink) = crate::shell::deco::tab_face(palette, (w, h), scale, focused, false, false);
        let (line, _) = lines(scale);
        // Three rows with checks, in the same ink as the title.
        for y in [6, 10, 14] {
            fill(&mut image, px(6), px(y), px(2), px(2), ink);
            fill(&mut image, px(10), px(y), px(8), line, ink);
        }
        let mut left = px(MARK_END);
        let right = w - px(6);
        let attention = if self.attention { px(12) } else { 0 };
        let (title, with_icon) = self.caption(right - left - attention, scale);
        if with_icon {
            let size = px(16);
            icon(&mut image, Area::new(left, (h - size) / 2, size, size), picture);
            left += px(20);
        }
        label(&mut image, Area::new(left, 0, right - left - attention, h), &title, ink, TAB_SIZE * scale as f32, true, false);
        if self.attention {
            label(&mut image, Area::new(right - attention, 0, attention, h), "!", ink, TAB_SIZE * scale as f32, true, true);
        }
        image
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALES: [f64; 5] = [1., 1.25, 1.5, 1.75, 2.];

    fn terminals() -> Panel {
        let rows = (1..=32).map(|id| Row { id, mark: Default::default(), app_id: "olo.terminal".into(), app: "Terminal".into(), name: format!("Amber {id}") }).collect();
        Panel { name: "Terminal 3".into(), rows, total: 32, checked: vec![6, 9], first: 5, focus: Some(Hit::Row(9)), ..Default::default() }
    }

    // The bundle panel paints its own scrollbar, outside the Kit.
    #[test]
    fn a_short_bundle_thumb_has_both_ridges() {
        let panel = terminals();
        for s in SCALES {
            let w = (350. * s).round() as i32;
            let h = (215. * s).round() as i32;
            let layout = panel.layout(w, h, s);
            let t = layout.thumb;
            let length = (t.h as f64 / s) as f32;
            assert!((12.0..=20.0).contains(&length));
            for p in [Palette::light(), Palette::dark()] {
                let mut image = Pixmap::new(w as u32, h as u32).unwrap();
                layout.scrollbar(&mut image, &p);
                let (shadow, light) = p.scroll_thumb_at(length, false).grip;
                let at = |y: i32| {
                    let i = ((t.y + y) * w + t.x + t.w / 2) as usize * 4;
                    &image.data()[i..i + 4]
                };
                let ridges: Vec<_> = (1..t.h).filter(|&y| at(y - 1) == shadow && at(y) == light).collect();
                assert_eq!(ridges, [-1.5, 1.5].map(|offset| (t.h as f64 / 2. + offset * s).round() as i32));
            }
        }
    }

    #[test]
    fn scrolled_checks_and_actions_reach_their_own_rows_at_every_tile_size() {
        let panel = terminals();
        let centre = |a: Area| (a.x + a.w / 2, a.y + a.h / 2);
        for s in SCALES {
            let px = |n: i32| (s * n as f64).round() as i32;
            // Measured from an odd frame origin with room for borders,
            // Deskbar and the title already taken out.
            for (w, h) in [(1070, 748), (530, 748), (1070, 348), (530, 348), (350, 748), (1070, 215), (304, 172), (180, 104)] {
                let layout = panel.layout(px(w + 3) - px(3), px(h + 5) - px(5), s);
                assert!(!layout.rows.is_empty());
                assert_eq!(layout.hit(centre(layout.scroll)), Some(Hit::Scroll));
                for (i, &(_, row, check)) in layout.rows.iter().enumerate() {
                    let id = panel.rows[panel.first + i].id;
                    assert_eq!(layout.hit(centre(check)), Some(Hit::Check(id)));
                    assert_eq!(layout.hit(centre(row)), Some(Hit::Row(id)));
                    assert!(row.bottom() <= layout.well.bottom());
                }
                assert!(!layout.buttons.is_empty());
                for (action, button, _) in &layout.buttons {
                    assert_eq!(layout.hit(centre(*button)), Some(*action));
                    assert!(button.y >= layout.well.bottom());
                }
                let empty = Panel { total: 32, filter: "Blue".into(), focus: Some(Hit::Filter), ..Panel::default() };
                let layout = empty.layout(px(w), px(h), s);
                let clear = layout.buttons.iter().find(|b| b.0 == Hit::Clear).unwrap().1;
                assert_eq!(layout.hit(centre(clear)), Some(Hit::Clear));
                assert_eq!(layout.hit(centre(layout.filter)), Some(Hit::Filter));
            }
        }
    }

    #[test]
    fn a_short_strip_keeps_the_identity_and_count_and_leaves_each_exposed_tab_a_slot() {
        let strip = Strip { distinguish: Some("Terminal 23"), name: "Amber notes for the review", number: 23, count: 18, has_icon: true, attention: true };
        for s in SCALES {
            let room = |points: i32| (s * points as f64).floor() as i32 - (s * 22.).round() as i32 - (s * 6.).round() as i32 - (s * 12.).round() as i32;
            let wide = strip.slots(&[240, 90], 1070, s);
            assert_eq!(wide, [(0, 240), (240, 240), (480, 240)]);
            assert!(strip.cut((240.0 * s) as i32, s));
            let named = Strip { name: "Amber", distinguish: None, ..strip };
            let first = named.slots(&[240, 90], 1070, s)[0].1;
            assert_eq!(named.caption(room(first), s), ("Amber (18)".into(), true));
            let mixed = strip.slots(&[240, 90], 660, s);
            assert_eq!(mixed, [(0, 180), (180, 240), (420, 240)]);
            for w in [304, 570, 1070] {
                let slots = strip.slots(&[142, 142, 142], w, s);
                assert_eq!(slots.len(), 4);
                assert!(slots.iter().all(|(x, len)| *len > 0 && x + len <= w));
                let room = room(slots[0].1);
                let (title, with_icon) = strip.caption(room, s);
                assert!(title.contains("23") && title.ends_with("(18)"), "{title}");
                assert!(width(&title, TAB_SIZE * s as f32, true) <= room);
                assert!(!with_icon);
                if w >= 570 {
                    assert_eq!(title, "Terminal 23 (18)");
                }
            }
        }
    }

    #[test]
    fn app_only_rows_draw_the_icon_at_native_size_without_asking_for_a_title() {
        use super::super::{Frame, Session, Tab};
        let tabs = (1..=3).map(|id| Tab::new(id, "olo.terminal".into(), true, false)).collect();
        let frame = Frame { tabs, front: 2, hold: None };
        let mut session = Session::default();
        let mut bundle = frame.bundle(&mut session, &[1, 2, 3]).unwrap();
        bundle.use_app_names_only(true);
        let rows = bundle.rows(&frame, &session, |_| "Terminal".into(), |_| panic!("read a masked title"));
        let data = Panel { rows, total: 3, ..Panel::default() };
        let ink = tiny_skia::Color::from_rgba8(253, 7, 81, 255);
        for s in SCALES {
            let px = (s * 16.).round() as u32;
            let mut image = Pixmap::new(510, 520).unwrap();
            let layout = data.layout(510, 520, s);
            let draw = |size, image: &mut Pixmap| {
                let mut app = Pixmap::new(size, size).unwrap();
                app.fill(ink);
                let icon = Arc::new(app);
                layout.paint(image, &Palette::light(), &data, |id, w| {
                    assert_eq!((id, w), ("olo.terminal", px));
                    Some(icon.clone())
                });
                image.pixels().iter().filter(|p| **p == ink.premultiply().to_color_u8()).count() as u32
            };
            assert_eq!(draw(px, &mut image), 3 * px * px);
            assert_eq!(draw(px + 1, &mut image), 0);
        }
    }
}
