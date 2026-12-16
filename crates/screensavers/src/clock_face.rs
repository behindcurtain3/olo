//! The date and time share a layer above the picture and below its fade.

use crate::{Anchor, Color32, Frame, Module, Rect, Rng, pos2, vec2};

pub(super) fn show(name: &'static str, module: Box<dyn Module>, clock: bool, seed: u64) -> Box<dyn Module> {
    let mut rng = Rng::new(seed);
    let clock = clock.then(|| Face { name, t: 0.0, phase: std::array::from_fn(|_| rng.range(0.0, std::f32::consts::TAU)) });
    Box::new(Show { module, clock })
}

struct Show {
    module: Box<dyn Module>,
    clock: Option<Face>,
}

impl Module for Show {
    fn animates(&self) -> bool {
        self.clock.is_some() || self.module.animates()
    }

    fn draw(&mut self, f: &Frame) {
        self.module.draw(f);
        let opacity = self.module.opacity();
        if let Some(clock) = &mut self.clock {
            clock.t += f.dt.clamp(0.0, 0.25) as f64;
            if opacity > 0.0 {
                clock.draw(f);
            }
        }
        if opacity < 1.0 {
            let alpha = (255.0 * (1.0 - opacity)).round() as u8;
            f.canvas.rect_filled(f.rect, 0.0, Color32::from_black_alpha(alpha));
        }
    }
}

struct Face {
    name: &'static str,
    t: f64,
    phase: [f32; 2],
}

impl Face {
    fn draw(&self, f: &Frame) {
        let canvas = f.canvas;
        let (w, h) = (f.rect.width(), f.rect.height());
        if w < 8.0 || h < 8.0 {
            return;
        }
        let Some((time, date)) = canvas.clock() else { return };
        let plain = matches!(self.name, "Orrery" | "Blackness");
        let k = h.min(w * 0.75) / 900.0;
        // Use the width of the actual date. A long month or weekday in
        // the person's language can need more room than the numbers.
        let fit = |text: &str, size: f32, weight| {
            let size = (size * k).round().max(1.0);
            let width = canvas.line_width(text, size, weight);
            let ratio = ((0.82 * w) / width.max(1.0)).min(1.0);
            (size * ratio, width * ratio)
        };
        let (big, hours) = fit(&time, if plain { 112.0 } else { 88.0 }, 300.0);
        let (small, days) = fit(&date, if plain { 22.0 } else { 20.0 }, 500.0);
        // On the little monitor in Preferences a two-point date looks
        // like a line through the clock. Keep the hours and minutes.
        let show_date = small >= 7.0;
        let width = if show_date { hours.max(days) } else { hours } + 50.0 * k;
        // Independent, slow motions keep the digits from standing still.
        let wave = |period: f64, phase: f32| (std::f64::consts::TAU * self.t / period + phase as f64).sin() as f32;
        // Give Night Shift the sky above the ring, and keep Slipstream's
        // clock down on the dark dunes, clear of all three gusts.
        let right = f.rect.right() - 54.0 * k - width / 2.0;
        let centre = f.rect.center().x;
        let position = match self.name {
            // BuyNow already has a dark background. Leave the space
            // below the time free for the first word, even as it flashes.
            "BuyNow" => pos2(centre, f.rect.top() + 0.145 * h),
            "Night Shift" => pos2(if w > h { right } else { centre }, f.rect.top() + 143.0 * k),
            "Slipstream" => pos2(f.rect.left() + 54.0 * k + width / 2.0, f.rect.bottom() - 104.0 * k),
            _ => pos2(centre, f.rect.top() + 0.2 * h),
        };
        let drift = vec2(6.0 * wave(613.0, self.phase[0]), 4.0 * wave(457.0, self.phase[1])) * k;
        let at = position + drift;
        let date_y = at.y - big * 0.66;
        if !plain && self.name != "BuyNow" {
            let y = if show_date { date_y - small * 0.8 } else { at.y - 0.55 * big } - 14.0 * k;
            let r = Rect::from_min_size(pos2(at.x - width / 2.0, y), vec2(width, at.y + 0.55 * big - y + 14.0 * k));
            let shade = if self.name == "Slipstream" { 100 } else { 172 };
            canvas.rect_filled(r, 20.0 * k, Color32([4, 9, 24, shade]));
        }
        if show_date {
            canvas.line(&date, small, 500.0, pos2(at.x, date_y), Anchor::Center, Color32([236, 241, 255, 205]));
        }
        canvas.line(&time, big, 300.0, at, Anchor::Center, Color32([246, 248, 255, 240]));
    }
}
