//! Wind lifts sand from six moving ridges. Each gust curls and breaks
//! up downwind. The camera, grains and daylight share a 36 second loop.

use crate::{Clock, Color32, Frame, Info, Module, Rect, ShadeBlend, ShadeDraw, pos2, vec2};
use std::f32::consts::TAU;

pub const SLIPSTREAM: Info = Info { name: "Slipstream", about: "Slipstream", options: &[], uses_desktop: false, make: |_, _| Box::new(Slipstream { clock: Clock::new(), tick: 0, data: Vec::new() }) };

const TICKS: usize = 36 * 60;
const LAYERS: usize = 6;
const HEADER: usize = 6;

fn bell(x: f32) -> f32 {
    (-x * x).exp()
}

// Height as a fraction of the display. Each ridge drifts at a slightly
// different rate along the wind and shifts the ripples on its lee side.
fn ridge(x: f32, layer: usize, phase: f32) -> f32 {
    let l = layer as f32;
    let u = x + 0.012 * (phase + 1.1 * l).sin() * (1.0 + 0.3 * l);
    let drift = 0.003 * (3.0 * phase + 2.0 * l + 11.0 * x).sin();
    drift
        + match layer {
            0 => 0.601 - 0.036 * bell((u - 0.19) / 0.16) - 0.032 * bell((u - 0.68) / 0.19) + 0.008 * (14.0 * u).cos(),
            1 => 0.642 - 0.077 * bell((u - 0.305) / 0.142) - 0.028 * (8.0 * u).cos(),
            2 => 0.696 - 0.117 * bell((u - 1.01) / 0.28) - 0.026 * (6.0 * u + 0.1).cos(),
            3 => 0.798 - 0.109 * bell((u - 0.55) / 0.24) - 0.038 * (9.0 * u - 1.4).sin(),
            4 => 0.915 - 0.217 * bell((u - 0.008) / 0.31) - 0.018 * (8.0 * u + 0.45).sin(),
            _ => 0.979 - 0.169 * bell((u - 0.94) / 0.277) + 0.025 * (9.0 * u - 2.0).sin(),
        }
}

struct Gust {
    birth: f32,
    x: f32,
    y: f32,
    radius: f32,
    width: f32,
    slant: f32,
    wind: f32,
    intensity: f32,
    layer: usize,
}

const GUSTS: [Gust; 3] = [
    Gust { birth: -6.34, x: 0.36, y: 0.347, radius: 0.168, width: 0.80, slant: -0.47, wind: 0.047, intensity: 0.92, layer: 4 },
    Gust { birth: 5.42, x: 0.687, y: 0.343, radius: 0.132, width: 0.67, slant: -0.65, wind: 0.035, intensity: 0.82, layer: 3 },
    Gust { birth: 17.87, x: 0.514, y: 0.313, radius: 0.193, width: 0.86, slant: -0.29, wind: 0.044, intensity: 0.95, layer: 1 },
];

struct Slipstream {
    clock: Clock,
    tick: usize,
    data: Vec<[f32; 4]>,
}

impl Slipstream {
    fn advance(&mut self, dt: f32) {
        self.tick = (self.tick + self.clock.steps(dt)) % TICKS;
    }

    // The first rows describe the sky and the gust in flight, followed by
    // a strip per ridge. The same strip lights the sand and launches grains.
    fn frame(&mut self, w: f32, h: f32) -> [ShadeDraw; 3] {
        let seconds = self.tick as f32 / 60.0;
        let phase = seconds * (TAU / 36.0);
        let day = 0.49 + 0.48 * (phase - 1.8).cos();
        let sun = 0.224 + 0.108 * (phase - 0.3).sin();
        let columns = ((w / 5.0).ceil() as usize).clamp(64, 1024);
        let cells = columns + 1;
        let scale = (w * h) / (1920.0 * 1080.0);
        let breeze = (5000.0 * scale.sqrt()).clamp(80.0, 12000.0) as u32;
        let data = &mut self.data;
        data.resize(HEADER + LAYERS * cells, [0.0; 4]);
        data[0] = [w, h, phase, day];
        data[1] = [sun, columns as f32, seconds, scale * 17_500.0 / breeze as f32];
        for layer in 0..LAYERS {
            let l = layer as f32;
            for i in 0..cells {
                let x = i as f32 / columns as f32;
                let y = ridge(x, layer, phase);
                let slope = (ridge(x + 0.001, layer, phase) - ridge(x - 0.001, layer, phase)) * h / (0.002 * w);
                let bright = (0.61 - 0.44 * slope + 0.24 * (2.0 * phase + 8.0 * x + l).sin()).clamp(0.0, 1.0);
                let light = bell((x - sun) / (0.34 - 0.031 * l));
                data[HEADER + layer * cells + i] = [y, bright, light, (1.0 + slope * slope).sqrt()];
            }
        }

        // On narrow screens bring the eddy in from the edge, shrink it
        // equally on both axes and keep the same number of grains per area.
        let mut grains = 0;
        data[2..HEADER].fill([0.0; 4]);
        for (id, g) in GUSTS.iter().enumerate() {
            let age = (seconds - g.birth).rem_euclid(36.0);
            if age >= 10.6 {
                continue;
            }
            let size = h.min(w * 1.04);
            let travel = (w / (1.32 * h)).min(1.0);
            let wind = g.wind * travel;
            let origin = 0.5 + (g.x - 0.5) * travel;
            let cx = origin + (age - 6.6) * wind;
            let cy = g.y + 0.022 * (6.6 - age);
            let angle = g.slant + 0.16 * (age * 0.68 + id as f32).sin();
            let volume = g.intensity * (g.radius / 0.17).powi(2) * (size / 1080.0).powi(2);
            grains = (98_304.0 * volume.sqrt()).clamp(512.0, 163_840.0) as u32;
            data[2] = [age, id as f32, origin, g.layer as f32];
            data[3] = [w * cx, h * cy, size * g.radius, g.width];
            data[4] = [angle.cos(), angle.sin(), wind, travel];
            data[5] = [(1.0 - g.width * g.width).sqrt(), volume * 196_000.0 / grains as f32, 0.0, 0.0];
            break;
        }
        [
            ShadeDraw { vertex: "vs_land", fragment: "fs_land", count: 3, blend: ShadeBlend::Opaque },
            ShadeDraw { vertex: "vs_breeze", fragment: "fs_dust", count: 3 * 5 * breeze, blend: ShadeBlend::Alpha },
            ShadeDraw { vertex: "vs_gust", fragment: "fs_dust", count: 3 * grains, blend: ShadeBlend::Alpha },
        ]
    }
}

impl Module for Slipstream {
    fn draw(&mut self, f: &Frame) {
        let w = (f.rect.width() / f.pixel()).round();
        let h = (f.rect.height() / f.pixel()).round();
        if w < 1.0 || h < 1.0 {
            return;
        }
        self.advance(f.dt);
        let draws = self.frame(w, h);
        if !f.canvas.shade(f.rect, include_str!("slipstream.wgsl"), &self.data, &draws) {
            fallback(f, &self.data);
        }
    }
}
// A drawing surface without shaders uses the same ridges and orbit.
// Keep a few hundred grains so the curling motion still reads.
fn fallback(f: &Frame, data: &[[f32; 4]]) {
    let [w, h, phase, day] = data[0];
    let k = f.pixel();
    let at = |x: f32, y: f32| pos2(f.rect.left() + k * x, f.rect.top() + k * y);
    for i in 0..64 {
        let v = i as f32 / 64.0;
        let t = (v * 1.6).min(1.0);
        let warm = t.powi(4);
        let sky = Color32([(3.0 + 18.0 * day + 212.0 * warm) as u8, (10.0 + 63.0 * day + 113.0 * t) as u8, (40.0 + 120.0 * day + 66.0 * t - 63.0 * warm) as u8, 255]);
        f.canvas.rect_filled(Rect::from_min_size(at(0.0, h * v), vec2(w * k, (h / 64.0 + 1.0) * k)), 0.0, sky);
    }
    let count = data[1][1] as usize;
    let mut faces = Vec::with_capacity(2 * count);
    for (l, colour) in [[251, 183, 72], [224, 153, 66], [31, 94, 193], [11, 71, 177], [6, 47, 138], [3, 29, 89]].into_iter().enumerate() {
        faces.clear();
        let strip = HEADER + l * (count + 1);
        for j in 0..count {
            let x = w * j as f32 / count as f32;
            let next = w * (j + 1) as f32 / count as f32;
            let a = at(x, h * data[strip + j][0]);
            let b = at(next, h * data[strip + j + 1][0]);
            faces.extend([[a, b, at(x, h)], [at(x, h), b, at(next, h)]]);
        }
        f.canvas.triangles(&faces, Color32([colour[0], colour[1], colour[2], 255]));
    }
    let [age, _, _, _] = data[2];
    let [cx, cy, radius, width] = data[3];
    let [ca, sa, _, _] = data[4];
    if radius > 0.0 {
        for j in 0..360 {
            let birth = 4.78 * j as f32 / 360.0;
            let a = age - birth;
            if a <= 0.0 {
                continue;
            }
            let theta = (a - 1.78) * 1.19;
            let r = radius * (1.0 + 0.07 * (j as f32 * 13.7 + phase).sin());
            let (sin, cos) = theta.sin_cos();
            let x0 = cx + r * (ca * sin - sa * cos * width);
            let y0 = cy + r * (sa * sin + ca * cos * width);
            let opacity = (a / 0.8).min(1.0) * ((10.5 - age) / 3.7).clamp(0.0, 1.0);
            f.canvas.circle_filled(at(x0, y0), k * (radius / 108.0).max(0.6), Color32([255, 228, 178, (150.0 * opacity) as u8]));
        }
    }
}

// The first gust is already turning as the loop opens. Losing its earlier
// grains at the join leaves an empty sky. In portrait a radius based on
// height alone can put the whole left or right side outside the preview.
#[test]
fn three_gusts_turn_in_view_and_the_first_survives_the_join() {
    for (w, h) in [(130.0, 80.0), (2560.0, 1080.0), (640.0, 1440.0)] {
        let mut sand = Slipstream { clock: Clock::new(), tick: 0, data: Vec::new() };
        sand.frame(w, h);
        let opening = sand.data.clone();
        let mut centres = Vec::new();
        // At full curl, then in the quiet spell before the next gust.
        let mut elapsed = 0;
        for second in [0, 5, 12, 17, 24, 29, 36] {
            for _ in elapsed..second * 60 {
                sand.advance(crate::STEP);
            }
            elapsed = second * 60;
            let passes = sand.frame(w, h);
            if second % 12 == 0 {
                let [x, y, r, _] = sand.data[3];
                assert!(passes[2].count > 0 && r > 0.0 && x > r && w - x > r && y > r && h - y > r, "{w} × {h}, gust at {x} {y} radius {r}");
                centres.push(x);
            } else {
                assert_eq!(passes[2].count, 0, "sand should settle between gusts");
            }
        }
        assert!(centres[0] < centres[2] && centres[2] < centres[1]);
        assert!(sand.data == opening, "the scene changed at the join");
    }
}
