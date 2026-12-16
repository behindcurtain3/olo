//! The kit paints with an Interface Kit window. The frame draws the same
//! edges on its own pixmap, with a hairline at each edge of a bevel.

use super::{Area, Layout, Palette, Pixmap, Rgba, Transform, fill, lines};
use olo_theme::controls::Face;
use tiny_skia::{Color, GradientStop, LinearGradient, Paint, PathBuilder, Point, Rect, SpreadMode};

pub(super) const HEADER_HEIGHT: f32 = 18.;
pub(super) const SCROLL_BAR: f32 = 14.;

fn color([r, g, b, a]: Rgba) -> Color {
    Color::from_rgba8(r, g, b, a)
}

impl Area {
    fn gradient(self, image: &mut Pixmap, from: Rgba, to: Rgba, across: bool) {
        let Some(rect) = Rect::from_xywh(self.x as f32, self.y as f32, self.w as f32, self.h as f32) else { return };
        let start = Point::from_xy(rect.left(), rect.top());
        let end = if across { Point::from_xy(rect.right(), start.y) } else { Point::from_xy(start.x, rect.bottom()) };
        let stops = vec![GradientStop::new(0., color(from)), GradientStop::new(1., color(to))];
        if let Some(shader) = LinearGradient::new(start, end, stops, SpreadMode::Pad, Transform::identity()) {
            image.fill_rect(rect, &Paint { shader, anti_alias: false, ..Paint::default() }, Transform::identity(), None);
        }
    }

    pub(super) fn well(self, image: &mut Pixmap, line: i32, colors: olo_theme::Well, ring: Option<Rgba>) {
        self.edge(image, line, colors.outer.0, colors.outer.1);
        let (near, far) = ring.map_or(colors.inner, |c| (c, c));
        self.inset(line, line).edge(image, line, near, far);
    }

    pub(super) fn face(self, image: &mut Pixmap, line: i32, face: Face, across: bool) {
        self.edge(image, line, face.border, face.border);
        let inner = self.inset(line, line);
        let (start, end) = face.gradient;
        if start == end {
            inner.paint(image, start);
        } else {
            inner.gradient(image, start, end, across);
        }
        inner.edge(image, line, face.bevel.0, face.bevel.1);
    }

    pub(super) fn check(self, image: &mut Pixmap, p: &Palette, scale: f64, tick: bool) {
        self.paint(image, p.document_background);
        self.well(image, lines(scale).0, p.check_well(), None);
        if !tick {
            return;
        }
        // The same stroke and insets as check_in and style::check_mark.
        let s = scale as f32;
        let (x, y) = (self.x as f32 + 3.6 * s, self.y as f32 + 3.5 * s);
        let (w, h) = (self.w as f32 - 7.2 * s, self.h as f32 - 7.75 * s);
        if w > 0. && h > 0. {
            let mut mark = PathBuilder::new();
            mark.move_to(x, y + h * 0.5);
            mark.line_to(x + w * 0.38, y + h);
            mark.line_to(x + w, y);
            if let Some(path) = mark.finish() {
                let mut ink = Paint::default();
                ink.set_color(color(p.control_mark));
                let stroke = tiny_skia::Stroke { width: 1.6 * s, ..Default::default() };
                image.stroke_path(&path, &ink, &stroke, Transform::identity(), None);
            }
        }
    }

    fn arrow(self, image: &mut Pixmap, p: &Palette, line: i32, scale: f32, up: bool) {
        self.face(image, line, p.scroll_arrow(false), false);
        let (x, y) = (self.x as f32 + self.w as f32 * 0.5, self.y as f32 + self.h as f32 * 0.5);
        let half = 3.5 * scale;
        let dy = if up { 2. } else { -2. } * scale;
        let mut arrow = PathBuilder::new();
        arrow.move_to(x - half, y + dy);
        arrow.line_to(x + half, y + dy);
        arrow.line_to(x, y - dy);
        arrow.close();
        if let Some(path) = arrow.finish() {
            let mut ink = Paint::default();
            ink.set_color(color(p.control_text));
            image.fill_path(&path, &ink, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }
    }
}

impl Layout {
    pub(super) fn header(&self, image: &mut Pixmap, p: &Palette, split: i32) {
        let h = self.columns;
        let line = lines(self.scale).0;
        let colors = p.column_heading();
        let inset = (2. * self.scale).round() as i32;
        h.gradient(image, colors.gradient.0, colors.gradient.1, false);
        fill(image, h.x, h.bottom() - line, h.w, line, colors.rule);
        fill(image, h.x, h.y, line, h.h - line, p.shine);
        for x in [split - line, self.scroll.x] {
            if x > h.x && x + line < h.right() {
                fill(image, x, h.y + inset, line, h.h - 2 * inset - line, colors.divider);
                fill(image, x + line, h.y, line, h.h - line, p.shine);
            }
        }
    }

    pub(super) fn scrollbar(&self, image: &mut Pixmap, p: &Palette) {
        let bar = self.scroll;
        let line = lines(self.scale).0;
        let px = |n: f64| (self.scale * n).round() as i32;
        let (track, edge) = p.scroll_track();
        bar.paint(image, track);
        fill(image, bar.x, bar.y, line, bar.h, edge);
        if self.track != bar {
            let end = bar.w;
            Area::new(bar.x, bar.y, end, end).arrow(image, p, line, self.scale as f32, true);
            Area::new(bar.x, bar.bottom() - end, end, end).arrow(image, p, line, self.scale as f32, false);
        }

        let thumb = self.thumb;
        let knob = p.scroll_thumb_at((thumb.h as f64 / self.scale) as f32, false);
        thumb.face(image, line, knob.face, true);
        let (shadow, shine) = knob.grip;
        let pad = px(4.);
        for &offset in knob.ridges {
            let dy = f64::from(offset);
            let y = thumb.y + if knob.ridges.len() == 3 { (thumb.h + 1) / 2 + px(dy) } else { (thumb.h as f64 * 0.5 + dy * self.scale).round() as i32 };
            fill(image, thumb.x + pad, y - line, thumb.w - 2 * pad, line, shadow);
            fill(image, thumb.x + pad, y, thumb.w - 2 * pad, line, shine);
        }
    }
}
