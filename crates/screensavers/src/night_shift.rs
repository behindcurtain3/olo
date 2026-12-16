//! Night Shift. Three winged windows fly through Olo's ring, leaving six lines of light apiece.
//! All distances in the flight plan use a 1920 × 1080 camera with its eye on the positive Z axis.

use std::f32::consts::{PI, TAU};

use crate::{Clock, Color32, Frame, Info, Module, ShadeBlend, ShadeDraw, pos2};

pub const NIGHT_SHIFT: Info = Info { name: "Night Shift", about: "Night Shift", options: &[], uses_desktop: false, make: |_, _| Box::new(NightShift::new()) };

const TICKS: usize = 36 * 60;
const EYE: f32 = 1900.0;

fn phase(tick: usize) -> f32 {
    tick as f32 * (TAU / TICKS as f32)
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn bell(x: f32, width: f32) -> f32 {
    (-(x / width).powi(2)).exp()
}

// Each manoeuvre fades in and out over part of the loop.
fn cue(t: f32, start: f32, end: f32, fade: f32) -> f32 {
    let sec = t * (36.0 / TAU);
    smooth((sec - start) / fade) * smooth((end - sec) / fade)
}

#[derive(Clone, Copy, Default)]
struct V {
    x: f32,
    y: f32,
    z: f32,
}

const fn v(x: f32, y: f32, z: f32) -> V {
    V { x, y, z }
}

impl std::ops::Add for V {
    type Output = Self;

    fn add(self, b: Self) -> Self {
        v(self.x + b.x, self.y + b.y, self.z + b.z)
    }
}

impl std::ops::Sub for V {
    type Output = Self;

    fn sub(self, b: Self) -> Self {
        v(self.x - b.x, self.y - b.y, self.z - b.z)
    }
}

impl std::ops::Mul<f32> for V {
    type Output = Self;

    fn mul(self, k: f32) -> Self {
        v(self.x * k, self.y * k, self.z * k)
    }
}

impl V {
    fn dot(self, b: Self) -> f32 {
        self.x * b.x + self.y * b.y + self.z * b.z
    }

    fn roll(self, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        v(self.x * c - self.y * s, self.x * s + self.y * c, self.z)
    }

    fn yaw(self, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        v(self.x * c + self.z * s, self.y, self.z * c - self.x * s)
    }

    fn pitch(self, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        v(self.x, self.y * c - self.z * s, self.y * s + self.z * c)
    }
}

#[derive(Clone, Copy)]
struct Pose {
    centre: V,
    x: V,
    y: V,
    z: V,
}

impl Pose {
    fn new(centre: V, rotate: impl Fn(V) -> V) -> Self {
        Self { centre, x: rotate(v(1.0, 0.0, 0.0)), y: rotate(v(0.0, 1.0, 0.0)), z: rotate(v(0.0, 0.0, 1.0)) }
    }

    fn axis(self, p: V) -> V {
        self.x * p.x + self.y * p.y + self.z * p.z
    }

    fn at(self, p: V) -> V {
        self.centre + self.axis(p)
    }

    fn joint(self, offset: V, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        Self { centre: self.at(offset), x: self.x * c + self.y * s, y: self.y * c - self.x * s, z: self.z }
    }
}

struct Camera {
    portrait: bool,
    scale: f32,
    along: f32,
    across: f32,
}

impl Camera {
    fn new(width: f32, height: f32) -> Self {
        let portrait = height > width;
        // Portrait needs more room across the flight path for the wings.
        let (long, short, breadth) = if portrait { (height, width, 1360.0) } else { (width, height, 1080.0) };
        let scale = (long / 1920.0).min(short / breadth);
        Self { portrait, scale, along: (long / (1920.0 * scale)).min(3.0), across: (short / (breadth * scale)).min(2.0) }
    }

    fn orient(&self, p: V) -> V {
        if self.portrait { v(-p.y, p.x, p.z) } else { p }
    }

    // Only the paths expand. The ring, tabs and wings retain their proportions.
    fn place(&self, p: V) -> V {
        self.orient(v(p.x * self.along, p.y * self.across, p.z))
    }

    fn ring(&self, t: f32) -> Pose {
        let tilt = 0.80 + 0.165 * (3.0 * t + 1.7).sin() + 0.105 * (5.0 * t).sin();
        let bearing = 0.7 + 0.51 * (2.0 * t - 0.4).sin() + 0.24 * (3.0 * t).sin();
        let zoom = 1.0 + 0.47 * cue(t, 13.0, 22.0, 4.0) - 0.16 * cue(t, 23.0, 31.0, 3.0);
        Pose::new(self.place(hub(t)), |p| self.orient(p.pitch(-tilt).roll(bearing)) * zoom)
    }
}

fn hub(t: f32) -> V {
    let width = 307.0 + 52.0 * (t * 3.0).sin() - 86.0 * cue(t, 24.0, 32.0, 2.5);
    v(width * (2.0 * t + 0.7).sin(), 124.0 * (3.0 * t - 0.3).sin(), 0.0)
}

#[derive(Clone, Copy, Default)]
struct Flight {
    position: V,
    angle: f32,
    fold: f32,
    size: f32,
    drift: f32,
}

impl Flight {
    fn at(t: f32, id: usize) -> Self {
        let lane = [0.0, 1.0, -1.0][id];
        let lead = cue(t, 6.2, 17.8, 3.5);
        let mut angle = t * 4.0 + 1.03 - id as f32 * (0.82 + 0.18 * (t - 0.2).sin()) + 0.15 * (t * 4.0 - 0.7).sin();
        // Cyan cuts through the ring while gold and pink circle the outside.
        if id == 1 {
            angle += 1.76 * lead;
        }
        let orbit = if id == 1 { 0.0 } else { cue(t, 5.8, 15.5, 2.6) };
        let roll = cue(t, 16.0, 22.0, 2.0);
        let sweep = cue(t, 23.0, 33.0, 3.0);
        let wide = (t * 2.0 + 0.3).sin();
        let spread = (t * 3.0 + 0.6).sin();
        let centre = hub(t);
        let (s, c) = angle.sin_cos();
        let wave = 2.0 * s * c;
        let mut x = centre.x * (1.0 - 0.69 * s * s) - (588.0 + lane * 48.0 * wide + 52.0 * orbit - 69.0 * roll) * s;
        x -= centre.x * 0.56 * ((s * s + 0.0121).sqrt() - 0.11 - 0.893 * s * s);
        let mut y = centre.y * (1.0 - 0.9 * s * s) + (271.0 + lane * 37.0 * spread) * wave + s * (51.0 * (t * 3.0).sin() + lane * 68.0);
        y = y * (1.0 - orbit) + orbit * ((368.0 + lane * 57.0) * c - 72.0 * s);
        y = y * (1.0 - sweep) + sweep * (centre.y * (1.0 - s * s).powi(2) + 262.0 * wave + 50.0 * (3.0 * angle).sin() - s * lane * 59.0);
        y -= 75.0 * cue(t, 25.8, 28.6, 1.1);

        // Stagger the turns and leave room for the wingtips through the roll.
        let size = match id {
            0 => {
                x += 79.0 * cue(t, 17.8, 20.8, 1.1) + 160.0 * cue(t, 27.1, 30.2, 1.42);
                y += 99.0 * cue(t, 18.7, 20.6, 0.75) - 68.0 * cue(t, 6.3, 7.7, 0.62);
                1.19 - 0.32 * lead
            }
            1 => {
                x += lead * (181.0 * s + 188.0 * cue(t, 13.0, 17.7, 1.3)) + 120.0 * cue(t, 14.8, 17.9, 1.0) + 353.0 * cue(t, 11.1, 15.4, 1.9);
                y += lead * (118.0 * s - 128.0 * wave) - 89.0 * cue(t, 11.5, 15.3, 1.5) - 180.0 * cue(t, 8.0, 11.0, 1.1) - 35.0 * cue(t, 0.0, 2.25, 0.92);
                y -= 247.0 * cue(t, 14.43, 16.8, 1.06) + 80.0 * cue(t, 7.91, 9.61, 0.74);
                0.87 + 0.42 * lead
            }
            _ => {
                x += 58.0 * cue(t, 26.0, 30.0, 1.0) - 52.0 * cue(t, 19.43, 21.63, 1.0);
                y += 77.0 * cue(t, 20.8, 22.9, 1.0);
                0.86
            }
        };
        let z = s * (555.0 + 175.0 * wide + lane * 70.0) + s * s * s * roll * 395.0 + s * 490.0 * bell(s, 0.46);
        let fold = bell(s, 0.29) * (1.0 - orbit);
        let distance = 1.0 - z / EYE;
        let position = v(x * distance, y * distance, z);
        let drift = bell(s, 0.54) * bell(position.x - centre.x, 280.0) * (1.0 - orbit);
        Self { position, angle, fold, size: size * (1.0 - 0.48 * fold), drift }
    }

    fn pose(self, camera: &Camera, t: f32, id: usize) -> Pose {
        let position = |angle: f32| camera.place(Self::at(angle.rem_euclid(TAU), id).position);
        let velocity = position(t + 0.002) - position(t - 0.002);
        let direction = velocity * (1.0 / (velocity.dot(velocity) + 7.0).sqrt());
        let turn = smooth((t * 36.0 / TAU - 17.93 - id as f32 * 1.25) / 2.28);
        let bank = 0.45 * (2.0 * self.angle + 0.2).sin() + 0.23 * direction.x + TAU * turn;
        let yaw = 0.52 * direction.x - 0.24 * self.angle.sin();
        let pitch = -0.29 * direction.y + 0.07 * (3.0 * self.angle).sin();
        Pose::new(camera.place(self.position), |p| p.pitch(pitch).yaw(yaw).roll(bank) * self.size)
    }
}

// The film trails cover 0.75 radians, or 258 ticks. Keep the centre line in
// world space so changing screens never leaves a trail at the old scale.
const TAIL: usize = 258;

struct Moment {
    centre: V,
    flights: [Flight; 3],
}

struct History {
    samples: std::collections::VecDeque<Moment>,
}

impl History {
    fn sample(tick: usize) -> Moment {
        let t = phase(tick);
        Moment { centre: hub(t), flights: std::array::from_fn(|id| Flight::at(t, id)) }
    }

    fn new() -> Self {
        let samples = (0..=TAIL).map(|age| Self::sample((TICKS - age) % TICKS)).collect();
        Self { samples }
    }

    fn push(&mut self, tick: usize) {
        self.samples.pop_back();
        self.samples.push_front(Self::sample(tick));
    }
}

struct Wing {
    shoulder: Pose,
    wrist: Pose,
    vanes: [Pose; 3],
}

fn wing(body: Pose, side: f32, beat: f32, fold: f32) -> Wing {
    let stroke = 0.37 + 0.61 * beat.sin() - fold * 0.59;
    let elbow = -0.08 + 0.34 * (beat - 0.87).sin() - fold * 0.26;
    let twist = 0.28 * (beat - 1.3).sin();
    let shoulder = Pose::new(body.at(v(side * 48.0, 3.0, -7.0)), |p| {
        let mut p = p.pitch(twist).roll(stroke).yaw(0.32 + fold * 0.73);
        p.x *= side;
        body.axis(p)
    });
    let wrist = shoulder.joint(v(30.0, 0.0, 0.0), elbow);
    // Each vane follows the wrist a little later than the one above it.
    let vanes = std::array::from_fn(|i| {
        let j = i as f32;
        wrist.joint(v(-5.0, 3.0 - j * 4.0, -2.0 * j), 0.28 - j * 0.17 + 0.12 * (beat - 1.45 - j * 0.3).sin())
    });
    Wing { shoulder, wrist, vanes }
}

impl V {
    fn row(self, w: f32) -> [f32; 4] {
        [self.x, self.y, self.z, w]
    }

    fn project(self) -> V {
        let k = EYE / (EYE - self.z);
        v(self.x * k, self.y * k, k)
    }
}

// The film seeded its stars and nebula with MT19937. Generate the same
// sequence once so the blue cloud and bright stars sit in the same places.
fn sky_random() -> impl FnMut() -> f32 {
    let mut state = [52342_u32; 624];
    for i in 1..624 {
        let p = state[i - 1];
        state[i] = (p ^ (p >> 30)).wrapping_mul(1812433253).wrapping_add(i as u32);
    }
    let mut i = 0;
    move || {
        let x = (state[i] & 0x80000000) | (state[(i + 1) % 624] & 0x7fffffff);
        let mut y = state[(i + 397) % 624] ^ (x >> 1) ^ (0x9908b0df * (x & 1));
        state[i] = y;
        i = (i + 1) % 624;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c5680;
        y ^= (y << 15) & 0xefc60000;
        y ^= y >> 18;
        y as f32 / 4294967296.0
    }
}

type Rows = Vec<[f32; 4]>;
const STARS: usize = 1450;

fn sky(data: &mut Rows) {
    let mut random = sky_random();
    let grid: Vec<_> = (0..65536).map(|_| random() - 0.5).collect();
    let noise = |x: f32, y: f32| {
        let (u, v) = (smooth(x.fract()), smooth(y.fract()));
        let i = x as usize;
        let j = y as usize;
        let row = |j: usize| {
            let base = (j & 255) * 256;
            grid[base + (i & 255)] * (1.0 - u) + grid[base + ((i + 1) & 255)] * u
        };
        row(j) * (1.0 - v) + row(j + 1) * v
    };
    // Bake two low frequency fields with enough margin for the camera drift.
    // Each row holds the values at two adjacent points of a 96 by 64 grid.
    for j in 0..64 {
        for i in 0..48 {
            let sample = |x: usize| {
                let x = (x as f32 - 47.5) / 80.0 * 3.0 + 3.0;
                let y = (j as f32 - 31.5) / 52.0 * 1.9 + 4.0;
                let (mut n, mut m) = (0.0, 0.0);
                let (mut a, mut b) = (1.0, 1.0);
                for f in [1.0, 2.0, 4.0, 8.0, 16.0] {
                    n += a * noise(x * f, y * f);
                    m += b * noise(x * f + 19.0, y * f + 62.0);
                    a *= 0.6372803;
                    b *= 0.6241653;
                }
                [n, m]
            };
            let [n, m] = sample(2 * i);
            let [p, q] = sample(2 * i + 1);
            data.push([n, m, p, q]);
        }
    }
    data[5][0] = data.len() as f32;
    for _ in 0..STARS {
        let radius = 0.65 + 1.28 * random().powi(5);
        let (x, y, angle) = (random(), random(), random());
        let frequency = 2.0 + (random() * 8.0).floor();
        let tint = (random() * 255.0).round();
        data.push([x, y, radius, frequency * 256.0 + tint + angle]);
    }
}

// The enamel wraps over the gold rim and down the inner wall.
// Each point gives the radius, height, normal angle and sRGB colour.
const SECTION: [[f32; 4]; 28] = [
    [108.0, 18.0, -1.61, 0xba6000 as f32],
    [111.0, -18.0, -1.78, 0xffca00 as f32],
    [120.0, -42.0, -2.32, 0xffbc00 as f32],
    [130.0, -51.0, -2.85, 0xff8c00 as f32],
    [150.0, -54.0, PI, 0xe88200 as f32],
    [204.0, -54.0, PI, 0xffac00 as f32],
    [220.0, -50.0, 2.65, 0xde7300 as f32],
    [233.0, -39.0, 2.2, 0xf88a00 as f32],
    [240.0, -24.0, 1.83, 0xffa200 as f32],
    [243.0, -6.0, 1.6, 0xffbd00 as f32],
    [242.0, 12.0, 1.38, 0xffd300 as f32],
    [239.0, 22.0, 1.12, 0xffe44e as f32],
    [236.0, 27.0, 1.04, 0xfff5a6 as f32],
    [235.0, 28.0, 1.02, 0xfff2a9 as f32],
    [234.0, 29.0, 1.0, 0x063898 as f32],
    [231.0, 33.0, 0.91, 0x0652d1 as f32],
    [221.0, 43.0, 0.6, 0x0661f6 as f32],
    [207.0, 49.0, 0.31, 0x0d6efd as f32],
    [187.0, 53.0, 0.1, 0x0d6efd as f32],
    [163.0, 53.0, -0.11, 0x1575fe as f32],
    [144.0, 49.0, -0.32, 0x1575fe as f32],
    [128.0, 42.0, -0.58, 0x0661f6 as f32],
    [117.0, 33.0, -0.98, 0x1145b5 as f32],
    [115.0, 31.0, -1.07, 0x9dccff as f32],
    [114.0, 30.0, -1.1, 0x102051 as f32],
    [113.0, 29.0, -1.16, 0x35200f as f32],
    [111.0, 26.0, -1.25, 0xf49500 as f32],
    [108.0, 18.0, -1.61, 0xba6000 as f32],
];

const INK: [u32; 3] = [0xffac19, 0x23edff, 0xff6298];

fn tint(a: u32, b: u32, f: f32) -> u32 {
    let channel = |n: u32| {
        let byte = |c: u32| ((c >> n) & 255) as f32;
        ((byte(a) * (1.0 - f) + byte(b) * f).round() as u32) << n
    };
    channel(16) | channel(8) | channel(0)
}

fn panel(data: &mut Rows, pose: Pose, offset: V, [w, h, r, d, b]: [f32; 5], [top, bottom, side]: [u32; 3]) {
    data.extend([pose.at(offset).row(w), pose.x.row(h), pose.y.row(r), pose.z.row(d), [top as f32, bottom as f32, side as f32, b]]);
}

fn window(data: &mut Rows, body: Pose, flight: Flight, t: f32, id: usize) {
    let beat = t * (53 + id * 4) as f32 + 0.64 * (5.0 * t).sin() + 2.0 * id as f32;
    for side in [-1.0, 1.0] {
        let arm = wing(body, side, beat, flight.fold);
        panel(data, arm.shoulder, v(16.0, 0.0, 0.0), [43.0, 19.0, 8.0, 9.0, 2.0], [0xffec91, 0xffad00, 0x8d4700]);
        panel(data, arm.shoulder, v(17.0, 0.0, 1.0), [34.0, 11.0, 5.0, 1.0, 0.8], [0x606981, 0x363d61, 0x152038]);
        for (j, blade) in arm.vanes.into_iter().enumerate().rev() {
            let length = 65.0 - j as f32 * 11.0;
            panel(data, blade, v(0.5 * length - 4.0, 6.0 - j as f32 * 6.0, 2.0), [length, 17.0, 8.0, 6.0, 2.2], [0xffffff, 0xacd0f5, 0x365397]);
        }
        panel(data, arm.wrist, v(0.0, 0.0, 5.0), [20.0, 20.0, 10.0, 8.0, 2.0], [0xfff184, 0xffac00, 0x994300]);
        panel(data, arm.wrist, v(0.0, 0.0, 6.0), [10.0, 10.0, 5.0, 1.0, 1.0], [0xffeb63, 0xc27400, 0x682607]);
    }
    let mut face = |offset, shape, colours| panel(data, body, offset, shape, colours);
    face(v(-18.0, 40.0, 4.0), [74.0, 22.0, 3.0, 17.0, 2.0], [0xffed59, 0xffa200, 0x913e00]);
    face(v(-44.0, 40.0, 5.0), [12.0, 12.0, 1.0, 1.0, 1.0], [0x864502, 0xe89000, 0x734200]);
    face(v(-44.0, 40.0, 6.0), [9.0, 9.0, 1.0, 1.0, 1.0], [0xffed70, 0xffbf00, 0xf8a400]);
    face(v(7.0, 40.0, 5.0), [11.0, 11.0, 1.0, 1.0, 1.0], [0x835700, 0xd08200, 0x884411]);
    face(v(9.0, 42.0, 6.0), [7.0, 7.0, 1.0, 1.0, 0.6], [0xffea45, 0xffbf06, 0x573200]);
    face(v(0.0, 0.0, 5.0), [110.0, 66.0, 5.0, 19.0, 3.0], [0xf8fbff, 0xa8b7d2, 0x435077]);
    face(v(0.0, 0.0, 6.0), [98.0, 54.0, 5.0, 1.0, 1.0], [0x13182f, 0xe7edf4, 0x596998]);
    face(v(0.0, 0.2, 7.0), [94.0, 50.0, 4.0, 1.0, 1.0], [0x020d25, 0x142958, 0x020826]);
    let ink = INK[id];
    face(v(0.0, -17.0, 7.1), [88.0, 10.0, 4.0, 0.08, 0.05], [0x10224c, tint(0x0d2551, ink, 0.48), 0x102047]);
    let blink = smooth(((t * 9.0 + id as f32 * 2.0 + 1.4).cos() - 0.997) / 0.003);
    let height = 18.0 - 15.0 * blink;
    for side in [-1.0, 1.0] {
        face(v(side * 17.0, 3.0, 8.0), [8.0, height, 4.0_f32.min(height * 0.5), 0.8, 0.3], [0xffffff, tint(ink, 0xffffff, 0.5), ink]);
        face(v(side * 29.0, -5.0, 8.0), [8.0, 3.0, 1.0, 0.5, 0.2], [ink, tint(0, ink, 0.7), tint(0, ink, 0.6)]);
    }
    for i in -2..=2 {
        face(v(i as f32 * 3.5, -9.0 + (i * i) as f32 * 0.81, 8.0), [3.65, 3.8, 0.45, 0.4, 0.1], [0xffffff, 0xc2eaff, 0x56caff]);
    }
}

fn light(data: &mut Rows, p: V, r: f32, colour: u32, strength: f32, sparkle: bool) {
    data.extend([p.row(r), [colour as f32, strength, if sparkle { 1.0 } else { 0.0 }, 0.0]]);
}

struct NightShift {
    clock: Clock,
    tick: usize,
    history: History,
    data: Rows,
    fixed: usize,
}

impl NightShift {
    fn new() -> Self {
        // The header holds the camera, the ring pose and the row offsets
        // for night_shift.wgsl. The sky and the section never change.
        let mut data = Vec::with_capacity(7000);
        data.resize(8, [0.0; 4]);
        sky(&mut data);
        data[5][1] = data.len() as f32;
        data.extend(SECTION);
        let fixed = data.len();
        Self { clock: Clock::new(), tick: 0, history: History::new(), data, fixed }
    }

    fn frame(&mut self, width: f32, height: f32) {
        let t = phase(self.tick);
        let camera = Camera::new(width, height);
        let ring = camera.ring(t);
        let flights = self.history.samples[0].flights;
        let bodies: [Pose; 3] = std::array::from_fn(|id| flights[id].pose(&camera, t, id));
        let data = &mut self.data;
        data.truncate(self.fixed);
        data[0] = [width, height, camera.scale, t];
        let (sin, cos) = t.sin_cos();
        data[1] = ring.centre.row(sin);
        data[2] = ring.x.row(cos);
        data[3] = ring.y.row(0.0);
        data[4] = ring.z.row(0.0);
        data[5][2] = (240.0 * camera.scale.sqrt()).round().clamp(72.0, 384.0);
        data[5][3] = (6.0 * camera.scale.sqrt()).round().clamp(3.0, 8.0);
        let start = data.len();
        for (id, body) in bodies.into_iter().enumerate() {
            window(data, body, flights[id], t, id);
        }
        let paths = data.len();
        // A small preview needs fewer segments, but its tangents must match
        // the full screen even on the tightest turns.
        let stride = if camera.scale < 0.45 { 3 } else { 1 };
        let knots = TAIL / stride;
        for id in 0..3 {
            for i in 0..knots {
                let age = i * stride;
                let moment = &self.history.samples[age];
                let sample = moment.flights[id];
                let drift = ring.centre - camera.place(moment.centre);
                let p = camera.place(sample.position).project();
                let next = camera.place(self.history.samples[age + 1].flights[id].position).project();
                let normal = v(p.y - next.y, next.x - p.x, 0.0);
                let normal = normal * (1.0 / (normal.dot(normal) + 1.66 * 1.66).sqrt());
                let age = i as f32 / (knots - 1) as f32;
                let power = (1.0 - age) * (1.0 - 0.45 * age) * smooth(age * 15.0);
                let radius = (13.0 + 38.0 * age) * sample.size * p.z;
                // Keep the narrow part of the trail threaded through the moving hole.
                data.push((p + drift * sample.drift).row(power));
                data.push(normal.row(radius));
            }
        }
        // Keep the painter's order for Canvas. The GPU instead batches solids
        // by their edges and thin inlays by their faces, two triangles each.
        let indices = data.len();
        for inlay in [false, true] {
            for row in (start..paths).step_by(5) {
                if (data[row + 3][3] <= 1.0) == inlay {
                    data.push([row as f32, 0.0, 0.0, 0.0]);
                }
            }
            if !inlay {
                data[3][3] = indices as f32;
                data[4][3] = (data.len() - indices) as f32;
            }
        }
        let lights = data.len();
        for (id, ink) in INK.into_iter().enumerate() {
            let body = bodies[id];
            for side in [-1.0, 1.0] {
                let mut eye = body.at(v(side * 17.0, 3.0, 8.0)).project();
                eye.z += 0.1;
                light(data, eye, 12.0 * flights[id].size * body.centre.project().z, ink, 0.30, false);
            }
            let flash = flights[id].fold.powi(2);
            if flash > 0.001 {
                let a = 2.1 + flights[id].angle.sin() * 2.0 + id as f32 * 0.31;
                let mut gleam = ring.at(v(217.0, 0.0, 45.0).roll(a)).project();
                gleam.z += 0.02;
                light(data, gleam, 4.1, tint(ink, 0xffffff, 0.82), flash, true);
                light(data, gleam, 36.0, ink, 0.4 * flash, false);
            }
            for i in (10..knots).step_by(10) {
                let idx = paths + 2 * (id * knots + i);
                let [x, y, z, power] = data[idx];
                let [dx, dy, _, radius] = data[idx + 1];
                let shift = (i as f32 * 32.41 + id as f32).sin() * 2.14 * radius;
                light(data, v(x + dx * shift, y + dy * shift, z), 2.14, ink, 0.71 * power, false);
            }
        }
        data[6] = [start as f32, paths as f32, lights as f32, knots as f32];
        data[7] = [INK[0] as f32, INK[1] as f32, INK[2] as f32, 0.0];
    }

    fn advance(&mut self, dt: f32, width: f32, height: f32) {
        let steps = self.clock.steps(dt);
        for _ in 0..steps {
            self.tick = (self.tick + 1) % TICKS;
            self.history.push(self.tick);
        }
        if steps != 0 || self.data[0][0] != width || self.data[0][1] != height {
            self.frame(width, height);
        }
    }

    fn draws(&self) -> [ShadeDraw; 8] {
        use ShadeBlend::{Additive, Alpha, Opaque};
        let [_, _, slices, corner] = self.data[5].map(|v| v as u32);
        let [start, paths, lights, knots] = self.data[6].map(|v| v as u32);
        let stars = (STARS as f32 * self.data[0][2].clamp(0.12, 1.0)) as u32;
        let solids = self.data[4][3] as u32;
        let edges = solids * 4 * corner;
        let inlays = (paths - start) / 5 - solids;
        [
            ShadeDraw { vertex: "vs_sky", fragment: "fs_sky", count: 3, blend: Opaque },
            ShadeDraw { vertex: "vs_stars", fragment: "fs_glow", count: 6 * stars, blend: Additive },
            ShadeDraw { vertex: "vs_ring", fragment: "fs_surface", count: 6 * slices * (SECTION.len() as u32 - 1), blend: Opaque },
            ShadeDraw { vertex: "vs_trails", fragment: "fs_trails", count: 6 * (knots - 1) * 7 * 3, blend: Additive },
            ShadeDraw { vertex: "vs_panels", fragment: "fs_surface", count: 15 * edges, blend: Opaque },
            ShadeDraw { vertex: "vs_rim", fragment: "fs_surface", count: 6 * (slices * 2 + edges), blend: Alpha },
            ShadeDraw { vertex: "vs_inlay", fragment: "fs_inlay", count: 6 * inlays, blend: Alpha },
            ShadeDraw { vertex: "vs_lights", fragment: "fs_glow", count: 3 * (self.data.len() as u32 - lights), blend: Additive },
        ]
    }
}

impl Module for NightShift {
    fn draw(&mut self, f: &Frame) {
        let (width, height) = ((f.rect.width() / f.pixel()).round(), (f.rect.height() / f.pixel()).round());
        if width < 1.0 || height < 1.0 {
            return;
        }
        self.advance(f.dt, width, height);
        if !f.canvas.shade(f.rect, include_str!("night_shift.wgsl"), &self.data, &self.draws()) {
            fallback(f, &self.data);
        }
    }
}

// A canvas without shaders can still draw the same poses. Split the flight
// at the ring plane and paint the far half first. The tabs and faces use
// flat colours so the preview stays legible without specular highlights.
fn fallback(f: &Frame, data: &[[f32; 4]]) {
    let [w, h, k, t] = data[0];
    let [panels, paths, _, knots] = data[6].map(|x| x as usize);
    let scale = k * f.pixel();
    let mid = f.rect.center();
    let screen = |p: V| pos2(mid.x + p.x * scale, mid.y - p.y * scale);
    let xyz = |r: [f32; 4]| v(r[0], r[1], r[2]);
    let rgb = |c: u32, a: u8| Color32([(c >> 16) as u8, (c >> 8) as u8, c as u8, a]);
    let canvas = f.canvas;
    canvas.rect_filled(f.rect, 0.0, rgb(0x091231, 255));
    let stars = data[5][0] as usize;
    let (s, c) = t.sin_cos();
    for &[x, y, r, phase] in &data[stars..stars + 168] {
        let dx = x * (w / k + 500.0) - 250.0 - 110.0 * r * s;
        let dy = y * (h / k + 400.0) - 200.0 - 80.0 * r * c;
        let p = pos2(f.rect.min.x + dx * scale, f.rect.min.y + dy * scale);
        let flash = (phase.fract() * TAU + t * (phase / 256.0).floor()).cos();
        canvas.circle_filled(p, (r * scale).max(0.65 * f.pixel()), rgb(0xc6e6ff, (138.0 + 90.0 * flash) as u8));
    }
    let per_window = (paths - panels) / 3;
    let step = (knots / 64).max(1);
    let mut order = [0, 1, 2];
    order.sort_unstable_by(|&a, &b| data[panels + a * per_window][2].total_cmp(&data[panels + b * per_window][2]));
    for near in [false, true] {
        if near {
            let mut band = [[mid; 3]; 144];
            let radius = |i: usize| {
                let (sin, cos) = (TAU * (i % 72) as f32 / 72.0).sin_cos();
                xyz(data[2]) * cos + xyz(data[3]) * sin
            };
            for (inner, outer, z, colour) in
                [(108.0, 243.0, -18.0, 0xffb600), (113.0, 236.0, 26.0, 0xffe987), (116.0, 233.0, 30.0, 0x064ac6), (120.0, 222.0, 34.0, 0x0d6efd), (210.0, 217.0, 35.0, 0x69bfff)]
            {
                let centre = xyz(data[1]) + xyz(data[4]) * z;
                let pair = |i| [inner, outer].map(|r| screen((centre + radius(i) * r).project()));
                let [mut a, mut b] = pair(0);
                for (i, quad) in band.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let [c, d] = pair(i + 1);
                    *quad = [[a, b, c], [b, d, c]];
                    [a, b] = [c, d];
                }
                canvas.triangles(&band, rgb(colour, 255));
            }
        }
        for (id, ink) in INK.into_iter().enumerate() {
            let start = paths + id * knots * 2;
            for strand in [-0.8, 0.0, 0.8] {
                for i in (0..knots - step).step_by(step) {
                    let row = start + i * 2;
                    let p = data[row];
                    if (p[2] >= 1.0) != near {
                        continue;
                    }
                    let at = |idx: usize| screen(xyz(data[idx]) + xyz(data[idx + 1]) * (strand * data[idx + 1][3]));
                    canvas.line_segment(at(row), at(row + step * 2), (2.4 * scale).max(f.pixel()), rgb(ink, (p[3] * 240.0) as u8));
                }
            }
        }
        for id in order {
            let start = panels + id * per_window;
            if (data[start][2] >= 0.0) != near {
                continue;
            }
            for panel in data[start..start + per_window].as_chunks::<5>().0 {
                let p = xyz(panel[0]);
                let x = xyz(panel[1]) * (panel[0][3] * 0.5);
                let y = xyz(panel[2]) * (panel[1][3] * 0.5);
                let [a, b, c, d] = [p - x - y, p + x - y, p + x + y, p - x + y].map(|v| screen(v.project()));
                let colour = tint(panel[4][0] as u32, panel[4][1] as u32, 0.55);
                canvas.triangles(&[[a, b, c], [a, c, d]], rgb(colour, 255));
            }
        }
    }
}

// Follow the submitted geometry for one whole flight after each resize.
// The hinge positions come from the film poster and its portrait rendering.
#[test]
fn the_flock_fits_and_returns_to_its_opening_pose() {
    let mut scene = NightShift::new();
    for (w, h, pose_tick, hinges) in
        [(1920.0, 1080.0, 147, [(1033.0, 583.0), (1182.0, 584.0), (628.0, 631.0), (692.0, 330.0)]), (1440.0, 1920.0, 0, [(347.0, 1360.0), (562.0, 1258.0), (698.0, 845.0), (1005.0, 516.0)])]
    {
        scene.advance(0.0, w, h);
        let opening = scene.data.clone();
        for tick in 0..=2160 {
            if tick > 0 {
                scene.advance(crate::STEP, w, h);
            }
            let data = &scene.data;
            if tick >= 2159 {
                assert_eq!(*data == opening, tick == 2160, "{w} × {h} at tick {tick}");
            }
            let [start, end, _, _] = data[6].map(|x| x as usize);
            let xyz = |row: [f32; 4]| v(row[0], row[1], row[2]);
            let screen = |p: V| {
                let q = p.project() * data[0][2];
                (w * 0.5 + q.x, h * 0.5 - q.y)
            };
            let (panels, extra) = data[start..end].as_chunks::<5>();
            assert!(extra.is_empty(), "incomplete panel at tick {tick}");
            if tick == pose_tick {
                for (x, y) in hinges {
                    assert!(
                        panels.iter().any(|m| {
                            let (u, v) = screen(xyz(m[0]));
                            m[0][3] == 20.0 && (u - x).abs() < 4.0 && (v - y).abs() < 4.0
                        }),
                        "missing wing hinge near ({x}, {y}) at tick {tick}"
                    );
                }
            }
            for m in panels {
                let x = xyz(m[1]) * (0.5 * m[0][3]);
                let y = xyz(m[2]) * (0.5 * m[1][3]);
                let z = xyz(m[3]) * m[3][3];
                for centre in [xyz(m[0]), xyz(m[0]) - z] {
                    for corner in [centre - x - y, centre + x - y, centre + x + y, centre - x + y] {
                        let (u, v) = screen(corner);
                        assert!((0.0..w).contains(&u) && (0.0..h).contains(&v), "window clipped at ({u}, {v}) on {w} × {h} at tick {tick}");
                    }
                }
            }
        }
    }
}
