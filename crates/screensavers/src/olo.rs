//! Olo, the module of Olo's own: the brand's donut (docs/BRAND.md: a
//! fat ring, its face Olo blue, its thick side and the wall of its hole
//! Olo yellow) turns slowly in a studio's light over a deep blue ground,
//! two small ones drift far behind it, and the time and the date stand
//! above it, as on a phone's lock screen.
//!
//! Everything is drawn on the GPU each frame except what is made once:
//!
//! - The ground (a gradient with a pool of blue light) is a
//!   picture made on a thread for the screen's size in device pixels. It
//!   is dithered so its slow gradients don't band, and shown a texel to a
//!   device pixel. Black shows until it is ready, then the scene fades in.
//! - Each donut is a mesh of its surface, lit by a material map (a
//!   matcap: the colour of the surface for each way it can face the
//!   viewer, made once for blue and for yellow). Each corner shows the
//!   colour for its normal and the GPU blends between corners, so the
//!   light is smooth. Triangles facing away are left out and the rest are
//!   painted from back to front.
//! - The GPU doesn't smooth a textured triangle's edges, so the module
//!   does. Along each outline (where the surface turns away, solved
//!   exactly from the shape rather than read off the mesh) a strip a
//!   device pixel wide fades out in the colour of the surface there.
//!   Where blue meets yellow, each colour fades half a pixel into the
//!   other.

use std::{
    f32::consts::{PI, TAU},
    sync::{Arc, Mutex, Weak, mpsc},
};

use crate::{Anchor, Color32, Frame, Info, Module, Opt, Picture, Pos2, Rect, Shaded, Vec2, get_bool, pos2, vec2};

pub const OLO: Info = Info {
    name: "Olo",
    about: "Olo",
    options: &[Opt::Check { key: "clock", label: "Show the time", default: true }],
    uses_desktop: false,
    make: |o, seed| Box::new(Olo::new(get_bool(o, "clock", true), seed)),
};

// ---- The shape ------------------------------------------------------------

/// The ring's cross-section, its outer radius 1: a rounded square
/// (|x/A|³ + |y/B|³ = 1, its face a little domed) centred `R0` from the
/// axis, as fat as the mark.
const R0: f32 = 0.72;
const A: f32 = 0.28;
const B: f32 = 0.19;
/// The cross-section as a curve: x = A·cos(s)^E, y = B·sin(s)^E (signs
/// kept), its normal along (cos(s)^Q / A, sin(s)^Q / B).
const E: f32 = 2.0 / 3.0;
const Q: f32 = 2.0 - E;
/// The face is blue where its normal rises more than this above the
/// ring's plane; the side and the wall of the hole are yellow.
const BLUE_FROM: f32 = 25.0 * PI / 180.0;
/// The eye, this many outer radii in front of a donut's middle: a gentle
/// perspective.
const EYE: f32 = 11.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Paint {
    Blue,
    Yellow,
}

/// A point of the cross-section: where (across, up), its normal, and the
/// paint of the surface from it to the next point.
#[derive(Clone, Copy, Debug)]
struct Section {
    x: f32,
    y: f32,
    nx: f32,
    ny: f32,
    paint: Paint,
}

/// The cross-section's point at `s` (0 the outside of the ring, π/2 its
/// face, π the wall of the hole), with its unit normal.
fn section(s: f32) -> (f32, f32, f32, f32) {
    let (c, n) = (s.cos(), s.sin());
    let x = A * c.signum() * c.abs().powf(E);
    let y = B * n.signum() * n.abs().powf(E);
    let (nx, ny) = (c.signum() * c.abs().powf(Q) / A, n.signum() * n.abs().powf(Q) / B);
    let l = (nx * nx + ny * ny).sqrt().max(1e-12);
    (x, y, nx / l, ny / l)
}

/// Where on the cross-section the normal points at angle `psi` (0
/// straight out from the axis, π/2 along it, towards the face).
fn s_facing(psi: f32) -> f32 {
    let (c, n) = (psi.cos(), psi.sin());
    let s = (B * n.abs()).powf(1.0 / Q).atan2((A * c.abs()).powf(1.0 / Q));
    match (c >= 0.0, n >= 0.0) {
        (true, true) => s,
        (false, true) => PI - s,
        (false, false) => PI + s,
        (true, false) => TAU - s,
    }
}

fn paint_at(s: f32) -> Paint {
    let (_, _, nx, ny) = section(s);
    let psi = ny.atan2(nx);
    if (BLUE_FROM..=PI - BLUE_FROM).contains(&psi) { Paint::Blue } else { Paint::Yellow }
}

/// The cross-section in `n` steps from the outside of the ring round
/// and back to it, with a point twice where the paint changes (in the
/// paint before, then in the paint after). The paint of a point is the
/// paint of the surface on both sides of it, but at those seams.
fn cross_section(n: usize) -> Vec<Section> {
    let seams = [(s_facing(BLUE_FROM), Paint::Yellow, Paint::Blue), (s_facing(PI - BLUE_FROM), Paint::Blue, Paint::Yellow)];
    let mut out = Vec::with_capacity(n + 5);
    let mut push = |s: f32, paint: Paint| {
        let (x, y, nx, ny) = section(s);
        out.push(Section { x, y, nx, ny, paint });
    };
    for k in 0..=n {
        let s = TAU * k as f32 / n as f32;
        let before = TAU * k.saturating_sub(1) as f32 / n as f32;
        let mut on_seam = false;
        for (seam, from, to) in seams {
            if before < seam && seam <= s {
                push(seam, from);
                push(seam, to);
                on_seam |= seam == s;
            }
        }
        if !on_seam {
            push(s, paint_at(s % TAU));
        }
    }
    out
}

// ---- The material ---------------------------------------------------------

/// The material map: blue's disc and yellow's side by side, and a ramp
/// of white fading out in a corner (the strips that smooth the edges).
const MAP: (u32, u32) = (1024, 512);
const DISC: f32 = 248.0;
const CENTRES: [(f32, f32); 2] = [(256.0, 256.0), (768.0, 256.0)];
/// The ramp: texels 4 to 20 of the first rows, solid to clear.
const RAMP_ROW: f32 = 4.5;
const RAMP_SOLID: f32 = 4.5;
const RAMP_HALF: f32 = 12.5;
const RAMP_CLEAR: f32 = 20.5;

fn centre(paint: Paint) -> (f32, f32) {
    CENTRES[paint as usize]
}

/// Where in the map the material shows for a normal (x right, y up).
fn uv(paint: Paint, nx: f32, ny: f32) -> Pos2 {
    let (cx, cy) = centre(paint);
    pos2((cx + nx * DISC) / MAP.0 as f32, (cy - ny * DISC) / MAP.1 as f32)
}

fn ramp(at: f32) -> Pos2 {
    pos2(at / MAP.0 as f32, RAMP_ROW / MAP.1 as f32)
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / l, v[1] / l, v[2] / l]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// sRGB's numbers (0–1) as light.
fn linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Light as sRGB's numbers (0–1).
fn encoded(l: f32) -> f32 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

fn light_of(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|c| linear(c as f32 / 255.0))
}

/// The colour (sRGB, 0–1) of `paint` where its normal is (nx, ny),
/// facing the viewer: the studio's light. A key light high on the left,
/// a cool fill on the right, and a clear coat that mirrors a large
/// softbox up on the left, glints, and catches a rim of light at the
/// edge.
fn shade(paint: Paint, nx: f32, ny: f32) -> [f32; 3] {
    let l = (nx * nx + ny * ny).sqrt();
    let (nx, ny) = if l > 1.0 { (nx / l, ny / l) } else { (nx, ny) };
    let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
    let n = [nx, ny, nz];
    // Olo Blue #0D6EFD and Olo Yellow #FFC700; in shadow, a deeper blue
    // and an amber rather than the greys and olives that dark versions
    // of them would be.
    let (albedo, shadow) = match paint {
        Paint::Blue => (light_of([13, 110, 253]), light_of([8, 30, 120])),
        Paint::Yellow => (light_of([255, 199, 0]), light_of([190, 70, 0])),
    };
    let wrap = |d: f32, w: f32| ((d + w) / (1.0 + w)).max(0.0);
    let key = norm([-0.55, 0.7, 0.5]);
    let fill = norm([0.85, -0.15, 0.5]);
    let k = wrap(dot(n, key), 0.25);
    let f = wrap(dot(n, fill), 0.3);
    let up = 0.5 + 0.5 * ny;
    let mut c = [0.0; 3];
    for i in 0..3 {
        let lit = albedo[i] * (0.9 * k + 0.1 * f + 0.05 + 0.05 * up);
        let dark = shadow[i] * 0.3 * (1.0 - k);
        c[i] = lit + dark;
    }
    // The clear coat: what it mirrors, by Schlick's Fresnel.
    let fresnel = 0.04 + 0.96 * (1.0 - nz).powi(5);
    let r = [2.0 * nz * nx, 2.0 * nz * ny, 2.0 * nz * nz - 1.0];
    // (By the Fresnel term the coat mirrors it faintly where the surface
    // faces the viewer, so the face keeps its blue, and brightly where
    // the surface turns away.)
    let softbox = light_box(r, norm([-0.45, 0.6, 0.66]), (0.55, 0.32), 0.12) * 4.0;
    let glint = dot(n, norm([key[0], key[1], key[2] + 1.0])).max(0.0).powf(400.0) * 3.0;
    // A rim of light, of the paint's own hue, where the surface turns
    // away.
    let rim = smoothstep(0.62, 1.0, 1.0 - nz) * (0.45 + 0.55 * smoothstep(-0.5, 0.7, ny - 0.4 * nx));
    for i in 0..3 {
        let rim_light = 0.45 + 0.55 * albedo[i];
        c[i] = c[i] * (1.0 - fresnel) + softbox * fresnel + glint + rim * 0.5 * rim_light;
    }
    tone(c)
}

/// A rectangular light seen in a mirror: how much of it the reflected
/// ray `r` meets, with soft edges `soft` wide. `at`: the way to its
/// middle; `half`: its half width and height, across that way.
fn light_box(r: [f32; 3], at: [f32; 3], half: (f32, f32), soft: f32) -> f32 {
    let facing = dot(r, at);
    if facing <= 0.0 {
        return 0.0;
    }
    let across = norm([at[2], 0.0, -at[0]]);
    let up = [at[1] * across[2] - at[2] * across[1], at[2] * across[0] - at[0] * across[2], at[0] * across[1] - at[1] * across[0]];
    let (x, y) = (dot(r, across) / facing, dot(r, up) / facing);
    let edge = |v: f32, h: f32| smoothstep(h + soft, h - soft, v.abs());
    // (Brightest in its middle, as a softbox's cloth is.)
    let middle = 1.0 - 0.4 * ((x / half.0).powi(2) + (y / half.1).powi(2)).min(1.0);
    edge(x, half.0) * edge(y, half.1) * middle
}

/// Light (any size) to sRGB's numbers: a gentle shoulder, so a glint
/// goes white rather than clipping one channel at a time.
fn tone(c: [f32; 3]) -> [f32; 3] {
    let aces = |x: f32| {
        let x = x * 0.92;
        ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0)
    };
    // (Mapped by the brightest channel, keeping the hue; then the
    // excess, if any, spread towards white.)
    let m = c[0].max(c[1]).max(c[2]).max(1e-6);
    let t = aces(m) / m;
    let mut out = c.map(|v| v * t);
    let over = (m - 1.2).max(0.0) * 0.25;
    for v in &mut out {
        *v = (*v + over * (1.0 - *v)).clamp(0.0, 1.0);
    }
    out.map(encoded)
}

fn rgb8(c: [f32; 3]) -> [u8; 3] {
    c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// The material map, made once for the process (each screen shares it).
fn material() -> Arc<Picture> {
    static MADE: Mutex<Weak<Picture>> = Mutex::new(Weak::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = made.upgrade() {
        return m;
    }
    let (w, h) = MAP;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for paint in [Paint::Blue, Paint::Yellow] {
        let (cx, cy) = centre(paint);
        let x0 = (cx - 256.0) as u32;
        for y in 0..h {
            for x in x0..x0 + 256 * 2 {
                // (Outside the disc, the colour at its edge: a texel
                // sampled beside the edge blends with its own kind.)
                let nx = (x as f32 + 0.5 - cx) / DISC;
                let ny = (cy - (y as f32 + 0.5)) / DISC;
                let [r, g, b] = rgb8(shade(paint, nx, ny));
                let i = ((y * w + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
    for y in 0..8 {
        for x in 0..24 {
            let alpha = (1.0 - (x as f32 - 4.0) / 16.0).clamp(0.0, 1.0);
            let i = ((y * w + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[255, 255, 255, (alpha * 255.0).round() as u8]);
        }
    }
    let m = Arc::new(Picture::new(rgba, w, h));
    *made = Arc::downgrade(&m);
    m
}

// ---- The ground -----------------------------------------------------------

/// Where the big donut floats (its middle, as a fraction of the screen's
/// height): under the clock, or in the middle without it.
fn home(clock: bool) -> f32 {
    if clock { 0.6 } else { 0.5 }
}

/// The big donut's outer radius, as a fraction of the screen's height
/// (of three quarters of its width, on a screen taller than that).
const SIZE: f32 = 0.2;

/// A falloff, 1 at the middle and a quarter at `d` = 1.
fn pool(d2: f32) -> f32 {
    let q = 1.0 / (1.0 + d2);
    q * q
}

/// The ground for a screen `w` × `h` device pixels: night blue at the
/// top to nearly black below, a pool of blue light behind the donut
/// (its middle `home` down the screen), darker at the corners.
fn ground(w: u32, h: u32, home: f32) -> Picture {
    let (wf, hf) = (w as f32, h as f32);
    let top = light_of([8, 17, 44]);
    let bottom = light_of([1, 3, 8]);
    let blue = light_of([30, 90, 255]).map(|c| c * 0.075);
    let core = light_of([60, 130, 255]).map(|c| c * 0.05);
    let (bx, by) = (0.5 * wf, (home - 0.03) * hf);
    // Sizes by the height (by the width on a screen taller than wide).
    let unit = hf.min(wf * 0.75);
    let (brx, bry) = (0.62 * unit, 0.42 * unit);
    let cr = 0.24 * unit;
    // sRGB's numbers for light, 12 bits in: the dither hides the steps.
    const STEPS: usize = 4096;
    let table: Vec<f32> = (0..=STEPS).map(|i| encoded(i as f32 / STEPS as f32) * 255.0).collect();
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let (cx, cy) = (wf / 2.0, hf / 2.0);
    let corner2 = cx * cx + cy * cy;
    for y in 0..h {
        let fy = y as f32 + 0.5;
        let t = smoothstep(0.0, 1.0, fy / hf);
        let row: [f32; 3] = std::array::from_fn(|i| top[i] + (bottom[i] - top[i]) * t);
        let (dby, dcy) = (((fy - by) / bry).powi(2), ((fy - by) / cr).powi(2));
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let pb = pool(((fx - bx) / brx).powi(2) + dby);
            let pc = pool(((fx - bx) / cr).powi(2) + dcy);
            let edge = ((fx - cx).powi(2) + (fy - cy).powi(2)) / corner2;
            let vignette = 1.0 - 0.6 * smoothstep(0.25, 1.0, edge);
            // Two uniform numbers from the pixel's place: their sum less
            // one is a dither of ±1 step, triangular.
            let hash = |k: u32| {
                let mut v = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77) ^ k.wrapping_mul(0xC2B2_AE3D);
                v ^= v >> 15;
                v = v.wrapping_mul(0x2C1B_3C6D);
                v ^= v >> 12;
                v = v.wrapping_mul(0x297A_2D39);
                v ^= v >> 15;
                (v >> 8) as f32 / (1 << 24) as f32
            };
            let i = ((y * w + x) * 4) as usize;
            for c in 0..3 {
                let light = (row[c] + blue[c] * pb + core[c] * pc) * vignette;
                let at = (light.clamp(0.0, 1.0) * STEPS as f32) as usize;
                let v = table[at] + hash(c as u32) + hash(c as u32 + 3) - 1.0;
                rgba[i + c] = v.round().clamp(0.0, 255.0) as u8;
            }
            rgba[i + 3] = 255;
        }
    }
    Picture::new(rgba, w, h)
}

// ---- A donut in a frame ---------------------------------------------------

/// A donut as one frame shows it.
struct Donut {
    /// Its middle on the screen and its outer radius, in points.
    at: Pos2,
    r: f32,
    /// Its axis, `tilt` from the line of sight, leaning towards `lean`
    /// (a direction on the screen: 0 right, π/2 up).
    tilt: f32,
    lean: f32,
    /// Its light (white as it is; darker far away).
    light: [f32; 3],
}

/// A corner of the mesh, as one frame shows it.
#[derive(Clone, Copy, Default)]
struct Corner {
    at: Pos2,
    /// Where it is, the donut's middle at 0 and its outer radius 1 (z
    /// towards the viewer).
    q: [f32; 3],
    z: f32,
    /// Its normal (x right, y up, z towards the viewer).
    n: [f32; 3],
    uv: Pos2,
}

/// A point of an outline: where on the screen, which way is out, how
/// far back, and the colour of the surface there.
#[derive(Clone, Copy)]
struct Rim {
    at: Pos2,
    out: Vec2,
    z: f32,
    psi: f32,
    color: [f32; 3],
}

fn tinted(c: [f32; 3], light: [f32; 3], alpha: f32) -> Color32 {
    let to = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    Color32([to(c[0] * light[0]), to(c[1] * light[1]), to(c[2] * light[2]), to(alpha)])
}

fn normalized(v: Vec2) -> Vec2 {
    let l = v.length();
    if l > 1e-9 { v / l } else { vec2(0.0, 0.0) }
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// What a frame paints of a donut, before it is put in order: each
/// triangle and how far back it is. (Kept from frame to frame, so a
/// frame allocates nothing.)
#[derive(Default)]
struct Paint3d {
    triangles: Vec<(f32, Shaded)>,
    corners: Vec<Corner>,
    /// Cross-sections by their step count (a small donut has fewer).
    sections: Vec<(usize, Vec<Section>)>,
    rims: [Vec<Rim>; 2],
    /// Each ring's colours at a seam, yellow and blue.
    seam_colors: Vec<[[f32; 3]; 2]>,
    counts: Vec<usize>,
}

/// How deep sorting looks: depths are put in this many buckets.
const BUCKETS: usize = 4096;

impl Paint3d {
    /// The mesh and the strips that smooth its edges, for `d`, one
    /// device pixel being `px` points.
    fn donut(&mut self, d: &Donut, px: f32) {
        // Enough steps round the ring that its outline is within a third
        // of a pixel of the true one; round the cross-section, as many
        // as its size on the screen asks for.
        let r_px = d.r / px;
        let ring = ((PI / (0.6 / r_px.max(1.0)).sqrt()).ceil() as usize).clamp(24, 160).next_multiple_of(4);
        let steps = ((r_px / 5.5).ceil() as usize).clamp(24, 88).next_multiple_of(4);
        let at = match self.sections.iter().position(|(n, _)| *n == steps) {
            Some(at) => at,
            None => {
                self.sections.push((steps, cross_section(steps)));
                self.sections.len() - 1
            }
        };
        let section = std::mem::take(&mut self.sections[at].1);
        // The axis, and two directions across it (turned from the
        // screen's own as little as possible, so they move smoothly).
        let a = [d.tilt.sin() * d.lean.cos(), d.tilt.sin() * d.lean.sin(), d.tilt.cos()];
        let k = 1.0 / (1.0 + a[2]);
        let e1 = [1.0 - a[0] * a[0] * k, -a[0] * a[1] * k, -a[0]];
        let e2 = [-a[0] * a[1] * k, 1.0 - a[1] * a[1] * k, -a[1]];
        let eye = [0.0, 0.0, EYE];
        let project = |p: [f32; 3]| {
            let f = EYE / (EYE - p[2]);
            d.at + vec2(p[0], -p[1]) * (d.r * f)
        };
        let n_sec = section.len();
        self.corners.clear();
        for i in 0..ring {
            let th = TAU * i as f32 / ring as f32;
            let (c, s) = (th.cos(), th.sin());
            let u = [c * e1[0] + s * e2[0], c * e1[1] + s * e2[1], c * e1[2] + s * e2[2]];
            for p in &section {
                let q: [f32; 3] = std::array::from_fn(|i| (R0 + p.x) * u[i] + p.y * a[i]);
                let n: [f32; 3] = std::array::from_fn(|i| p.nx * u[i] + p.ny * a[i]);
                self.corners.push(Corner { at: project(q), q, z: q[2], n, uv: uv(p.paint, n[0], n[1]) });
            }
        }
        let white = Color32([(d.light[0] * 255.0) as u8, (d.light[1] * 255.0) as u8, (d.light[2] * 255.0) as u8, 255]);
        // The surface: each quad between two rings and two points of the
        // cross-section, as two triangles, those facing the viewer.
        for i in 0..ring {
            let (r0, r1) = (i * n_sec, (i + 1) % ring * n_sec);
            for j in 0..n_sec - 1 {
                if section[j].x == section[j + 1].x && section[j].y == section[j + 1].y {
                    continue;
                }
                let q = [self.corners[r0 + j], self.corners[r1 + j], self.corners[r1 + j + 1], self.corners[r0 + j + 1]];
                for t in [[0, 1, 2], [0, 2, 3]] {
                    let [a, b, c] = t.map(|k| q[k]);
                    let area = (b.at - a.at).x * (c.at - a.at).y - (b.at - a.at).y * (c.at - a.at).x;
                    if area >= 0.0 {
                        continue;
                    }
                    let z = (a.z + b.z + c.z) / 3.0;
                    self.triangles.push((z, Shaded { corners: [(a.at, a.uv), (b.at, b.uv), (c.at, c.uv)], tint: white }));
                }
            }
        }
        self.outlines(d, ring, a, e1, e2, px, &project, eye);
        self.seams(d, ring, &section, px);
        self.sections[at].1 = section;
    }

    /// The outlines: on each ring, the two points where the surface
    /// turns away from the eye, and a strip along them fading out.
    #[allow(clippy::too_many_arguments)]
    fn outlines(&mut self, d: &Donut, ring: usize, a: [f32; 3], e1: [f32; 3], e2: [f32; 3], px: f32, project: &dyn Fn([f32; 3]) -> Pos2, eye: [f32; 3]) {
        for rims in &mut self.rims {
            rims.clear();
        }
        for i in 0..=ring {
            let th = TAU * (i % ring) as f32 / ring as f32;
            let (c, s) = (th.cos(), th.sin());
            let u = [c * e1[0] + s * e2[0], c * e1[1] + s * e2[1], c * e1[2] + s * e2[2]];
            let point = |psi: f32| {
                let (x, y, nx, ny) = section(s_facing(psi));
                let q: [f32; 3] = std::array::from_fn(|i| (R0 + x) * u[i] + y * a[i]);
                let n: [f32; 3] = std::array::from_fn(|i| nx * u[i] + ny * a[i]);
                (q, n)
            };
            // The normal at angle ψ is cos ψ·u + sin ψ·a; it is at right
            // angles to the line to the eye where tan ψ = −(u·v)/(a·v).
            // The line to the eye depends on the point, so solve again
            // from the point found.
            let mut found = [(0.0f32, [0.0f32; 3], [0.0f32; 3]); 2];
            for (k, slot) in found.iter_mut().enumerate() {
                let mut v = norm(sub3(eye, u.map(|c| c * R0)));
                let mut psi = 0.0;
                for _ in 0..3 {
                    psi = (-dot(u, v)).atan2(dot(a, v)) + PI * k as f32;
                    let (q, _) = point(psi);
                    v = norm(sub3(eye, q));
                }
                let (q, n) = point(psi);
                *slot = (psi.rem_euclid(TAU), q, n);
            }
            // (Each point joins the one on the next ring nearest it in
            // angle, so the two outlines never cross over.)
            if i > 0 {
                let last = self.rims[0].last().map_or(0.0, |r| r.psi);
                let gap = |p: f32| (p - last + PI).rem_euclid(TAU) - PI;
                if gap(found[0].0).abs() > gap(found[1].0).abs() {
                    found.swap(0, 1);
                }
            }
            for (k, (psi, q, n)) in found.into_iter().enumerate() {
                let s = s_facing(psi);
                let paint = paint_at(s);
                self.rims[k].push(Rim { at: project(q), out: normalized(vec2(n[0], -n[1])), z: q[2], psi, color: shade(paint, n[0], n[1]) });
            }
        }
        let (inside, outside) = (0.5 * px, 0.5 * px);
        let (solid, clear) = (ramp(RAMP_SOLID), ramp(RAMP_CLEAR));
        for rims in &self.rims {
            for w in rims.windows(2) {
                let (p, q) = (w[0], w[1]);
                let color: [f32; 3] = std::array::from_fn(|i| (p.color[i] + q.color[i]) / 2.0);
                let tint = tinted(color, d.light, 1.0);
                // (A little behind the outline: whatever is in front of
                // it there covers it.)
                let z = (p.z + q.z) / 2.0 - 0.02;
                let (pi, qi, qo, po) = (p.at - p.out * inside, q.at - q.out * inside, q.at + q.out * outside, p.at + p.out * outside);
                self.triangles.push((z, Shaded { corners: [(pi, solid), (qi, solid), (qo, clear)], tint }));
                self.triangles.push((z, Shaded { corners: [(pi, solid), (qo, clear), (po, clear)], tint }));
            }
        }
    }

    /// Where blue meets yellow: on each side, the other colour fading
    /// out over half a pixel, so the line between them is smooth.
    fn seams(&mut self, d: &Donut, ring: usize, section: &[Section], px: f32) {
        let n_sec = section.len();
        let (half, clear) = (ramp(RAMP_HALF), ramp(RAMP_CLEAR));
        let width = 0.5 * px;
        let eye = [0.0, 0.0, EYE];
        // The cross-section's seams: the point in yellow, then the same
        // point in blue (or the other way round); `towards` is the next
        // point into the blue.
        let seams = (0..n_sec - 1).filter_map(|j| {
            let (p, q) = (section[j], section[j + 1]);
            (p.x == q.x && p.y == q.y && p.paint != q.paint).then(|| if q.paint == Paint::Blue { (j + 1, j + 2) } else { (j, j - 1) })
        });
        for (blue, towards) in seams {
            let at = |i: usize| self.corners[(i % ring) * n_sec + blue];
            let into = |i: usize| self.corners[(i % ring) * n_sec + towards];
            // How squarely a corner faces the eye (the seam fades out
            // where it nears an outline).
            let facing = |c: Corner| dot(c.n, norm(sub3(eye, c.q)));
            let side = |i: usize| {
                let along = at(i + 1).at - at(i + ring - 1).at;
                let across = normalized(vec2(-along.y, along.x));
                let way = into(i).at - at(i).at;
                if across.x * way.x + across.y * way.y >= 0.0 { across } else { across * -1.0 }
            };
            self.seam_colors.clear();
            self.seam_colors.extend((0..ring).map(|i| {
                let n = at(i).n;
                [shade(Paint::Yellow, n[0], n[1]), shade(Paint::Blue, n[0], n[1])]
            }));
            for i in 0..ring {
                let (p, q) = (at(i), at(i + 1));
                let fade = smoothstep(0.02, 0.25, facing(p).min(facing(q)));
                if fade <= 0.0 {
                    continue;
                }
                let (sp, sq) = (side(i), side(i + 1));
                let z = (p.z + q.z) / 2.0 + 0.06;
                for (k, sign) in [1.0f32, -1.0].into_iter().enumerate() {
                    let (cp, cq) = (self.seam_colors[i][k], self.seam_colors[(i + 1) % ring][k]);
                    let color: [f32; 3] = std::array::from_fn(|c| (cp[c] + cq[c]) / 2.0);
                    let tint = tinted(color, d.light, fade);
                    let (po, qo) = (p.at + sp * (sign * width), q.at + sq * (sign * width));
                    self.triangles.push((z, Shaded { corners: [(p.at, half), (q.at, half), (qo, clear)], tint }));
                    self.triangles.push((z, Shaded { corners: [(p.at, half), (qo, clear), (po, clear)], tint }));
                }
            }
        }
    }

    /// The donut's triangles, from the back to the front, after `out`'s.
    fn sorted(&mut self, out: &mut Vec<Shaded>) {
        if self.triangles.is_empty() {
            return;
        }
        let (lo, hi) = self.triangles.iter().fold((f32::MAX, f32::MIN), |(lo, hi), (z, _)| (lo.min(*z), hi.max(*z)));
        let span = (hi - lo).max(1e-6);
        let bucket = |z: f32| (((z - lo) / span) * (BUCKETS - 1) as f32) as usize;
        self.counts.clear();
        self.counts.resize(BUCKETS + 1, 0);
        for (z, _) in &self.triangles {
            self.counts[bucket(*z) + 1] += 1;
        }
        for b in 1..=BUCKETS {
            self.counts[b] += self.counts[b - 1];
        }
        let start = out.len();
        out.resize(start + self.triangles.len(), Shaded { corners: [(Pos2::default(), Pos2::default()); 3], tint: Color32::WHITE });
        for (z, t) in self.triangles.drain(..) {
            let b = bucket(z);
            out[start + self.counts[b]] = t;
            self.counts[b] += 1;
        }
    }
}

// ---- The module -----------------------------------------------------------

/// What is made on a thread: the ground for a size, and the material.
struct Made {
    size: (u32, u32),
    ground: Picture,
    material: Arc<Picture>,
}

struct Olo {
    clock: bool,
    /// Seconds shown so far (f64: an f32 would step visibly after a few
    /// days).
    t: f64,
    /// This screen's own start in each motion.
    phase: [f32; 12],
    made: Option<Made>,
    making: Option<((u32, u32), mpsc::Receiver<Made>)>,
    /// Seconds since what was made came (the scene fades in).
    shown: f32,
    paint: Paint3d,
    sorted: Vec<Shaded>,
}

/// How long the scene takes to fade in.
const FADE: f32 = 1.6;

impl Olo {
    fn new(clock: bool, seed: u64) -> Olo {
        let mut rng = crate::Rng::new(seed);
        let phase = std::array::from_fn(|_| rng.range(0.0, TAU));
        Olo { clock, t: 0.0, phase, made: None, making: None, shown: 0.0, paint: Paint3d::default(), sorted: Vec::new() }
    }

    /// Start making the ground (and the material) for `size`, on a thread.
    fn make(&mut self, size: (u32, u32)) {
        let (send, receive) = mpsc::channel();
        let home = home(self.clock);
        let work = move || {
            let _ = send.send(Made { size, ground: ground(size.0, size.1, home), material: material() });
        };
        if let Err(e) = std::thread::Builder::new().name("olo saver".into()).spawn(work) {
            eprintln!("olo screen saver: no thread to make its pictures on ({e})");
        }
        self.making = Some((size, receive));
    }

    /// The donuts of this moment, the farthest first.
    fn donuts(&self, rect: Rect) -> [Donut; 3] {
        let (w, h) = (rect.width(), rect.height());
        let unit = h.min(w * 0.75);
        let t = self.t;
        let ph = &self.phase;
        let wave = |period: f32, phase: f32| (std::f64::consts::TAU * t / period as f64 + phase as f64).sin() as f32;
        let turn = |period: f32, phase: f32| ((std::f64::consts::TAU * t / period as f64) % std::f64::consts::TAU) as f32 + phase;
        let main = Donut {
            at: pos2(rect.left() + w * (0.5 + 0.035 * wave(71.0, ph[0])), rect.top() + h * home(self.clock) + unit * 0.025 * wave(53.0, ph[1])),
            r: SIZE * unit,
            tilt: (50.0 + 16.0 * wave(47.0, ph[2])).to_radians(),
            lean: (105.0 + 60.0 * wave(89.0, ph[3]) + 12.0 * wave(31.0, ph[4])).to_radians(),
            light: [1.0; 3],
        };
        // Far behind it, two small ones wander the whole screen.
        let far = |i: usize, r: f32, speed: f32| Donut {
            at: pos2(rect.left() + w * (0.5 + 0.43 * wave(173.0 / speed, ph[5 + i])), rect.top() + h * (0.5 + 0.4 * wave(127.0 / speed, ph[7 + i]))),
            r: r * unit,
            tilt: (55.0 + 25.0 * wave(37.0 / speed, ph[9 + i])).to_radians(),
            lean: turn(61.0 / speed, ph[11 - i]),
            light: [0.46, 0.52, 0.68],
        };
        [far(1, 0.035, 0.8), far(0, 0.055, 1.0), main]
    }

    fn scene(&mut self, f: &Frame, made: &Made) {
        let (canvas, rect) = (f.canvas, f.rect);
        canvas.picture(rect, &made.ground);
        let px = canvas.pixel();
        // (Each donut's triangles in order, then the next, nearer one's
        // over them: they never pass through each other.)
        self.sorted.clear();
        for d in self.donuts(rect) {
            self.paint.donut(&d, px);
            self.paint.sorted(&mut self.sorted);
        }
        canvas.mesh(&made.material, &self.sorted);
        if self.clock
            && let Some((time, date)) = canvas.clock()
        {
            let (h, w) = (rect.height(), rect.width());
            let k = h.min(w * 0.75) / 900.0;
            // (It drifts a little, as the donut does, so nothing stays
            // lit on one spot of a screen for hours.)
            let wave = |period: f64, phase: f32| (std::f64::consts::TAU * self.t / period + phase as f64).sin() as f32;
            let drift = vec2(6.0 * wave(613.0, self.phase[0]), 4.0 * wave(457.0, self.phase[1])) * k;
            let x = rect.center().x;
            let time_y = rect.top() + h * 0.2;
            let time_size = (112.0 * k).round().max(2.0);
            let date_size = (22.0 * k).round().max(1.0);
            canvas.line(&date, date_size, 500.0, pos2(x, time_y - time_size * 0.66) + drift, Anchor::Center, Color32([236, 241, 255, 205]));
            canvas.line(&time, time_size, 300.0, pos2(x, time_y) + drift, Anchor::Center, Color32([246, 248, 255, 240]));
        }
    }
}

impl Module for Olo {
    fn draw(&mut self, f: &Frame) {
        self.t += f.dt.clamp(0.0, 0.25) as f64;
        let px = f.canvas.pixel();
        let size = ((f.rect.width() / px).round().max(1.0) as u32, (f.rect.height() / px).round().max(1.0) as u32);
        if let Some((want, receive)) = &self.making
            && let Ok(made) = receive.try_recv()
        {
            if *want == size {
                self.made = Some(made);
            }
            self.making = None;
        }
        if self.made.as_ref().is_none_or(|m| m.size != size) && self.making.as_ref().is_none_or(|(want, _)| *want != size) {
            self.make(size);
        }
        let Some(made) = self.made.take() else {
            f.canvas.rect_filled(f.rect, 0.0, Color32::BLACK);
            return;
        };
        self.scene(f, &made);
        self.made = Some(made);
        self.shown += f.dt.clamp(0.0, 0.25);
        let dark = 1.0 - smoothstep(0.0, FADE, self.shown);
        if dark > 0.0 {
            f.canvas.rect_filled(f.rect, 0.0, Color32::from_black_alpha((dark * 255.0).round() as u8));
        }
    }
}
