//! app_server and the kit draw controls with different painters.
//! They share the colours for each state of a control.

use super::{Palette, Rgba, WHITE, mix, tint};

pub struct Face {
    /// Top to bottom, or left to right on a vertical scroll bar.
    pub gradient: (Rgba, Rgba),
    pub border: Rgba,
    /// Top and left, then bottom and right, inside the border.
    pub bevel: (Rgba, Rgba),
}

/// The Kit and the window server use the same grip, in either direction.
pub struct ScrollThumb {
    pub face: Face,
    pub grip: (Rgba, Rgba),
    /// Ridge positions along the thumb, in points from the centre.
    pub ridges: &'static [f32],
}

pub struct Heading {
    pub gradient: (Rgba, Rgba),
    pub rule: Rgba,
    pub divider: Rgba,
    pub pressed: Rgba,
}

impl Palette {
    pub fn button_face(&self, pressed: bool, hovered: bool) -> Face {
        let base = self.control_background;
        let gradient = if pressed {
            if self.is_dark() {
                let hole = self.document_background;
                (hole, mix(hole, base, 0.25))
            } else {
                (self.shade(base, 1.24), self.shade(base, 1.14))
            }
        } else if hovered {
            (tint(base, 0.7), self.shade(base, 1.02))
        } else {
            (tint(base, 0.85), self.shade(base, 1.06))
        };
        let bevel = if !pressed {
            (self.shine, self.shade(base, 1.2))
        } else if self.is_dark() {
            ([0, 0, 0, 180], mix(base, self.panel_text, 0.22))
        } else {
            (self.shade(base, 1.38), self.shine)
        };
        Face { gradient, border: self.shade(self.panel_background, 1.6), bevel }
    }

    pub fn column_heading(&self) -> Heading {
        let bg = self.panel_background;
        Heading { gradient: (tint(bg, 0.8), self.shade(bg, 1.04)), rule: self.shade(bg, 1.45), divider: self.shade(bg, 1.3), pressed: self.shade(bg, 1.1) }
    }

    /// Track and the line along its near edge.
    pub fn scroll_track(&self) -> (Rgba, Rgba) {
        (self.shade(self.panel_background, 1.1), self.shade(self.panel_background, 1.35))
    }

    pub fn scroll_grip(&self) -> (Rgba, Rgba) {
        (self.shade(self.control_background, 1.3), self.shine)
    }

    /// Pick the grip after snapping the ends to pixels. Even when the
    /// track is too short for a grip, the thumb must still have room to move.
    pub fn scroll_thumb_at(&self, length: f32, pressed: bool) -> ScrollThumb {
        let mut face = self.scroll_thumb(pressed);
        if length > 20.0 {
            return ScrollThumb { face, grip: self.scroll_grip(), ridges: &[-3.0, 0.0, 3.0] };
        }
        if self.is_dark() {
            let (start, end) = if pressed { (0.05, 0.03) } else { (0.14, 0.12) };
            face.gradient = (mix(face.gradient.0, self.panel_text, start), mix(face.gradient.1, self.panel_text, end));
        }
        let grip = if self.theme == super::looks::CLASSIC && self.custom.is_empty() {
            if self.is_dark() { (super::hex(0x14222f), super::hex(0xd3e0ed)) } else { (super::hex(0x717e8c), WHITE) }
        } else if self.is_dark() {
            (self.shade(self.control_background, 1.25), mix(self.control_background, self.panel_text, 0.9))
        } else {
            (mix(self.control_background, self.panel_text, 0.55), self.shine)
        };
        ScrollThumb { face, grip, ridges: if length >= 12.0 { &[-1.5, 1.5] } else { &[] } }
    }

    pub fn scroll_arrow(&self, pressed: bool) -> Face {
        let base = self.control_background;
        let fill = if pressed { self.shade(base, 1.15) } else { tint(base, 0.9) };
        let bevel = if pressed { (self.shade(base, 1.3), self.shade(base, 1.05)) } else { (self.shine, self.shade(base, 1.18)) };
        Face { gradient: (fill, fill), border: self.shade(self.panel_background, 1.55), bevel }
    }

    pub fn scroll_thumb(&self, pressed: bool) -> Face {
        let base = self.control_background;
        let gradient = if self.is_dark() {
            // Keep a dark thumb lighter than the track even when pressed.
            (mix(base, self.panel_text, if pressed { 0.08 } else { 0.14 }), mix(base, self.panel_text, if pressed { 0.04 } else { 0.08 }))
        } else if pressed {
            (self.shade(base, 1.12), self.shade(base, 1.05))
        } else {
            (tint(base, 0.85), self.shade(base, 1.04))
        };
        let shine = if self.is_dark() { mix(base, WHITE, 0.24) } else { self.shine };
        Face { gradient, border: self.shade(self.panel_background, 1.55), bevel: (shine, self.shade(base, 1.18)) }
    }
}

#[cfg(test)]
mod tests {
    use crate::{ThemeMode, contrast, looks};

    /// A short thumb used to lose its grip entirely. Keep the long grip
    /// and leave a thumb smaller than the two ridges plain.
    #[test]
    fn scroll_grips_fit_the_track() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let p = looks::palette("classic", mode);
            for held in [false, true] {
                assert!(p.scroll_thumb_at(11.5, held).ridges.is_empty());
                for length in [12., 18., 20.] {
                    let thumb = p.scroll_thumb_at(length, held);
                    assert_eq!(thumb.ridges, [-1.5, 1.5]);
                    if mode == ThemeMode::Dark {
                        let track = p.scroll_track().0;
                        assert!(contrast(thumb.face.gradient.1, track) > contrast(p.scroll_thumb(held).gradient.1, track));
                    }
                }
                let long = p.scroll_thumb_at(20.5, held);
                assert_eq!(long.ridges, [-3., 0., 3.]);
                assert_eq!(long.face.gradient, p.scroll_thumb(held).gradient);
            }
        }
    }
}
