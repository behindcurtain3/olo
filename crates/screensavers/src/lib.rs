//! The screen saver modules of BeOS R5, redrawn for Olo: Blackness,
//! BuyNow, Flip, Icons, Lens, Lissart, Message, Spiral, Spots, StringTheme
//! and SuperString (the list in R5's ScreenSaver preferences), and Olo's
//! own Night Shift, Orrery and Slipstream. Any of them can show the date and time.
//!
//! A module draws a whole frame into a rect through a [`Canvas`], so the
//! same code runs full screen in `olo-screensaver` and in the little
//! monitor of Preferences ▸ Screen Saver, through `kit_canvas` (or any
//! other canvas). Sizes scale with the rect ([`Frame::k`]); motion is simulated in
//! fixed steps, so it looks the same at any frame rate.

use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

mod basic;
mod clock_face;
mod desktop;
pub mod geom;
#[cfg(feature = "kit")]
pub mod kit_canvas;
mod lines;
mod message;
mod night_shift;
mod orrery;
mod slipstream;

pub use geom::{Color32, Pos2, Rect, Vec2, hsv, pos2, vec2};

/// Where a piece of text goes, from the point it's placed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// Its middle.
    Center,
    /// Its left end, halfway up.
    LeftCenter,
}

/// The passes of a scene. Opaque triangles write depth, and every
/// pass tests it. Colours in an alpha pass are straight sRGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadeBlend {
    Opaque,
    Alpha,
    Additive,
}

#[derive(Clone, Copy, Debug)]
pub struct ShadeDraw {
    pub vertex: &'static str,
    pub fragment: &'static str,
    pub count: u32,
    pub blend: ShadeBlend,
}

/// What a module draws with: a toolkit's painter, clipped to the frame.
/// Methods take `&self` (an implementation keeps what it paints with in
/// a cell) so a module's frame can be shared while it draws.
pub trait Canvas {
    /// Draw a scene in the device pixels of `r` with the supplied WGSL
    /// program. The caller draws a simpler version on a canvas without it.
    fn shade(&self, _r: Rect, _shader: &'static str, _data: &[[f32; 4]], _draws: &[ShadeDraw]) -> bool {
        false
    }
    fn rect_filled(&self, r: Rect, radius: f32, color: Color32);
    fn line_segment(&self, a: Pos2, b: Pos2, width: f32, color: Color32);
    /// Joined lines through `points`.
    fn polyline(&self, points: &[Pos2], width: f32, color: Color32);
    fn circle_filled(&self, center: Pos2, radius: f32, color: Color32);
    fn circle_stroke(&self, center: Pos2, radius: f32, width: f32, color: Color32);
    /// Flat triangles.
    fn triangles(&self, triangles: &[[Pos2; 3]], color: Color32);
    /// A word in bold, `size` points high (hundreds of pixels: a toolkit
    /// may show it once it's made), placed by `anchor` at `at`.
    fn big_text(&self, word: &str, size: f32, at: Pos2, anchor: Anchor, color: Color32);
    /// The size `text` takes in the mono font at `size`, wrapped to `width`.
    fn measure(&self, text: &str, size: f32, width: f32) -> Vec2;
    /// `text` in the mono font, wrapped to `width`, its top left at `at`.
    fn text(&self, at: Pos2, text: &str, size: f32, width: f32, color: Color32);
    /// An icon of the system's, faded to `alpha`.
    fn icon(&self, r: Rect, name: &str, alpha: f32);
    /// There's a picture of the desktop (Flip, Lens).
    fn has_desktop(&self) -> bool;
    /// The desktop picture, filling `r`.
    fn desktop(&self, r: Rect);
    /// Triangles of the desktop picture, each corner where it goes and
    /// where in the picture (0–1 across) it shows, darkened to `light`
    /// (1 as it is).
    fn desktop_triangles(&self, triangles: &[[(Pos2, Pos2); 3]], light: f32);
    /// One device pixel, in points (hairlines).
    fn pixel(&self) -> f32;
    /// A picture the module made, filling `r`: a texel to a device pixel
    /// when `r` is on whole device pixels and the picture is its size in
    /// them.
    fn picture(&self, r: Rect, picture: &Picture);
    /// Triangles of a picture the module made, each corner where it goes
    /// and where in the picture (0–1 across) it shows, each triangle
    /// tinted (white leaves it as it is), painted in the order given: a
    /// later triangle covers an earlier one.
    fn mesh(&self, picture: &Picture, triangles: &[Shaded]);
    /// A line of text in the UI face at `weight` (100 thin to 900 black),
    /// `size` points high, placed by `anchor` at `at`.
    fn line(&self, text: &str, size: f32, weight: f32, at: Pos2, anchor: Anchor, color: Color32);
    /// Measure a line drawn in that same face.
    fn line_width(&self, text: &str, size: f32, _weight: f32) -> f32 {
        self.measure(text, size, f32::MAX).x
    }
    /// The time (hours and minutes, without a period) and the date, as
    /// the person's settings and language write them, or None where
    /// there's no clock to read.
    fn clock(&self) -> Option<(String, String)>;
}

/// A triangle of a [`Picture`] for [`Canvas::mesh`]: each corner where
/// it goes and where in the picture (0–1 across) it shows, and its tint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shaded {
    pub corners: [(Pos2, Pos2); 3],
    pub tint: Color32,
}

/// A picture a module makes (straight RGBA): a backdrop, a material. A
/// toolkit keeps its own form of it, made once from these pixels
/// ([`Picture::made`]), for as long as the picture lives.
pub struct Picture {
    width: u32,
    height: u32,
    /// The pixels, until the toolkit takes them.
    rgba: Mutex<Vec<u8>>,
    made: OnceLock<Box<dyn Any + Send + Sync>>,
}

impl Picture {
    /// `rgba`: `width` × `height` pixels, straight (not premultiplied).
    pub fn new(rgba: Vec<u8>, width: u32, height: u32) -> Picture {
        debug_assert_eq!(rgba.len(), (width * height * 4) as usize);
        Picture { width, height, rgba: Mutex::new(rgba), made: OnceLock::new() }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The toolkit's form of the picture, made by `make` from its pixels
    /// the first time (which takes them: they aren't kept twice).
    pub fn made<T: Any + Send + Sync + Clone>(&self, make: impl FnOnce(Vec<u8>, u32, u32) -> T) -> Option<T> {
        self.made
            .get_or_init(|| {
                let rgba = std::mem::take(&mut *self.rgba.lock().unwrap_or_else(|e| e.into_inner()));
                Box::new(make(rgba, self.width, self.height))
            })
            .downcast_ref::<T>()
            .cloned()
    }
}

/// One frame to draw.
pub struct Frame<'a> {
    pub canvas: &'a dyn Canvas,
    pub rect: Rect,
    /// Seconds since the last frame.
    pub dt: f32,
}

impl Frame<'_> {
    /// Size factor: 1 on a 900-point-high screen.
    pub fn k(&self) -> f32 {
        (self.rect.height() / 900.0).max(0.02)
    }

    /// One device pixel, in points (hairlines).
    pub fn pixel(&self) -> f32 {
        self.canvas.pixel()
    }
}

pub trait Module: Send {
    fn draw(&mut self, f: &Frame);
    /// Whether the picture needs another frame without a resize or
    /// settings change. Also true while waiting for an image to load.
    fn animates(&self) -> bool {
        true
    }
    /// Fade the picture and the time in together.
    fn opacity(&self) -> f32 {
        1.0
    }
}

/// A setting a module offers in Preferences.
pub enum Opt {
    Check { key: &'static str, label: &'static str, default: bool },
    Choice { key: &'static str, label: &'static str, choices: &'static [&'static str], default: usize },
    Slider { key: &'static str, label: &'static str, min: f32, max: f32, default: f32 },
    Text { key: &'static str, label: &'static str, default: &'static str },
}

/// Module settings as stored in Settings (strings, so any kind fits).
pub type Options = BTreeMap<String, String>;

pub fn get_bool(o: &Options, key: &str, default: bool) -> bool {
    o.get(key).map_or(default, |v| v == "true")
}

pub fn get_f32(o: &Options, key: &str, default: f32) -> f32 {
    o.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

pub fn get_usize(o: &Options, key: &str, default: usize) -> usize {
    o.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

pub fn get_text<'a>(o: &'a Options, key: &str, default: &'a str) -> &'a str {
    o.get(key).map_or(default, String::as_str)
}

pub struct Info {
    pub name: &'static str,
    /// The line Preferences shows above the settings (R5 credited authors
    /// there, e.g. "SuperString, by Jon Watte").
    pub about: &'static str,
    pub options: &'static [Opt],
    /// Whether it draws the desktop (the saver then grabs it first).
    pub uses_desktop: bool,
    make: fn(&Options, u64) -> Box<dyn Module>,
}

impl Info {
    pub fn make(&self, options: &Options, seed: u64) -> Box<dyn Module> {
        clock_face::show(self.name, (self.make)(options, seed), get_bool(options, "clock", false), seed)
    }
}

/// Every module, in R5's order (by name), Olo's own among them.
pub static MODULES: &[Info] = &[
    basic::BLACKNESS,
    basic::BUY_NOW,
    desktop::FLIP,
    basic::ICONS,
    desktop::LENS,
    lines::LISSART,
    message::MESSAGE,
    night_shift::NIGHT_SHIFT,
    orrery::ORRERY,
    slipstream::SLIPSTREAM,
    lines::SPIRAL,
    basic::SPOTS,
    lines::STRING_THEME,
    lines::SUPER_STRING,
];

pub fn find(name: &str) -> Option<&'static Info> {
    // The first version of Orrery saved its name as "Olo".
    let name = if name == "Olo" { "Orrery" } else { name };
    MODULES.iter().find(|m| m.name == name)
}

/// A seed from the clock, for a fresh show each time.
pub fn seed() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1
}

/// xorshift64*: small, fast, and plenty for pictures.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Uniform in [0, 1).
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
}

/// Runs `step` at a fixed 60 Hz for the time that has passed.
pub(crate) struct Clock {
    left: f32,
}

pub(crate) const STEP: f32 = 1.0 / 60.0;

impl Clock {
    pub fn new() -> Clock {
        Clock { left: 0.0 }
    }

    /// How many steps to run now (capped, so a stall doesn't spin).
    pub fn steps(&mut self, dt: f32) -> usize {
        self.left = (self.left + dt.clamp(0.0, 0.25)).min(0.25);
        let n = (self.left / STEP) as usize;
        self.left -= n as f32 * STEP;
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new install's saver is a module there is: the saver shows an
    /// unknown name as Blackness, a black screen.
    #[test]
    fn the_default_module_is_there() {
        let default = olo_protocol::ScreenSaverSettings::default().module;
        assert_eq!(default, "Night Shift");
        assert!(find(&default).is_some(), "no module {default:?}");
    }

    #[test]
    fn modules_are_r5s() {
        let names: Vec<&str> = MODULES.iter().map(|m| m.name).collect();
        assert_eq!(names, ["Blackness", "BuyNow", "Flip", "Icons", "Lens", "Lissart", "Message", "Night Shift", "Orrery", "Slipstream", "Spiral", "Spots", "StringTheme", "SuperString"]);
        assert!(find("SuperString").is_some_and(|m| m.about == "SuperString, by Jon Watte"));
        assert_eq!(find("Olo").unwrap().name, "Orrery");
    }

    /// app_server grabs the desktop for these by name (saver.rs
    /// DESKTOP_MODULES); keep the two in step.
    #[test]
    fn desktop_modules() {
        let names: Vec<&str> = MODULES.iter().filter(|m| m.uses_desktop).map(|m| m.name).collect();
        assert_eq!(names, ["Flip", "Lens"]);
    }

    #[test]
    fn rng_spreads() {
        let mut r = Rng::new(42);
        let xs: Vec<f32> = (0..1000).map(|_| r.f32()).collect();
        assert!(xs.iter().all(|x| (0.0..1.0).contains(x)));
        let mean = xs.iter().sum::<f32>() / 1000.0;
        assert!((mean - 0.5).abs() < 0.05);
    }

    #[test]
    fn clock_steps_fixed() {
        let mut c = Clock::new();
        let n: usize = (0..60).map(|_| c.steps(1.0 / 30.0)).sum();
        assert!((119..=121).contains(&n));
        // A stall runs at most a quarter second's worth.
        assert!((14..=15).contains(&c.steps(10.0)));
    }

    /// Counts what a module draws (and nothing else), keeping the last
    /// mesh's triangles and the text of each line. It has a clock when
    /// `clock` is set, and a device pixel `pixel` points wide.
    #[derive(Default)]
    struct Count(std::cell::Cell<usize>, std::cell::RefCell<Vec<Shaded>>, std::cell::RefCell<Vec<String>>, bool, f32);

    impl Canvas for Count {
        fn shade(&self, _: Rect, source: &'static str, data: &[[f32; 4]], draws: &[ShadeDraw]) -> bool {
            // A broken shader would take down both Preferences and the
            // full screen saver. Validate as Blade does before binding.
            use naga::{
                ShaderStage,
                valid::{Capabilities, ValidationFlags, Validator},
            };
            assert!(data.iter().flatten().all(|f| f.is_finite()));
            let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|err| panic!("{}", err.emit_to_string(source)));
            Validator::new(ValidationFlags::all() - ValidationFlags::BINDINGS, Capabilities::empty()).validate(&module).unwrap();
            for d in draws {
                for (name, stage) in [(d.vertex, ShaderStage::Vertex), (d.fragment, ShaderStage::Fragment)] {
                    assert!(module.entry_points.iter().any(|e| e.name == name && e.stage == stage), "missing {name}");
                }
            }
            // Exercise the unshaded drawing too.
            false
        }

        fn rect_filled(&self, _: Rect, _: f32, _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn line_segment(&self, _: Pos2, _: Pos2, _: f32, _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn polyline(&self, _: &[Pos2], _: f32, _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn circle_filled(&self, _: Pos2, _: f32, _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn circle_stroke(&self, _: Pos2, _: f32, _: f32, _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn triangles(&self, _: &[[Pos2; 3]], _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn big_text(&self, _: &str, _: f32, _: Pos2, _: Anchor, _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn measure(&self, text: &str, size: f32, _: f32) -> Vec2 {
            vec2(text.len() as f32 * size * 0.6, size)
        }
        fn text(&self, _: Pos2, _: &str, _: f32, _: f32, _: Color32) {
            self.0.set(self.0.get() + 1);
        }
        fn icon(&self, _: Rect, _: &str, _: f32) {
            self.0.set(self.0.get() + 1);
        }
        fn has_desktop(&self) -> bool {
            false
        }
        fn desktop(&self, _: Rect) {}
        fn desktop_triangles(&self, _: &[[(Pos2, Pos2); 3]], _: f32) {}
        fn pixel(&self) -> f32 {
            if self.4 > 0.0 { self.4 } else { 0.5 }
        }
        fn picture(&self, _: Rect, _: &Picture) {
            self.0.set(self.0.get() + 1);
        }
        fn mesh(&self, _: &Picture, triangles: &[Shaded]) {
            self.0.set(self.0.get() + 1);
            *self.1.borrow_mut() = triangles.to_vec();
        }
        fn line(&self, text: &str, _: f32, _: f32, _: Pos2, _: Anchor, _: Color32) {
            self.0.set(self.0.get() + 1);
            self.2.borrow_mut().push(text.to_owned());
        }
        fn clock(&self) -> Option<(String, String)> {
            self.3.then(|| ("4:05".to_owned(), "Tuesday, December 15".to_owned()))
        }
    }

    /// Every module draws frames (into a canvas that counts) without
    /// panicking, and draws something.
    #[test]
    fn all_draw() {
        for m in MODULES {
            let mut module = m.make(&Options::new(), 7);
            let canvas = Count::default();
            for _ in 0..3 {
                module.draw(&Frame { canvas: &canvas, rect: Rect::from_min_size(Pos2::default(), vec2(640.0, 400.0)), dt: 0.5 });
            }
            assert!(canvas.0.get() > 0, "{} drew nothing", m.name);
        }
    }

    /// Even the plain black screen can show the time. A module without
    /// its desktop picture, or a canvas without a clock, still draws.
    #[test]
    fn show_the_time_is_shared() {
        let options = [("clock".to_owned(), "true".to_owned())].into();
        for info in MODULES {
            // The ring scene waits for its worker. See the turning test below.
            if info.name == "Orrery" {
                continue;
            }
            for (with_time, has_clock) in [(false, true), (true, true), (true, false)] {
                for (size, lines) in [(vec2(130.0, 80.0), vec!["4:05"]), (vec2(1280.0, 800.0), vec!["Tuesday, December 15", "4:05"])] {
                    let rect = Rect::from_min_size(pos2(12.0, 30.0), size);
                    let canvas = Count(Default::default(), Default::default(), Default::default(), has_clock, 1.0);
                    let plain = Options::new();
                    info.make(if with_time { &options } else { &plain }, 7).draw(&Frame { canvas: &canvas, rect, dt: STEP });
                    let shown = if with_time && has_clock { lines } else { vec![] };
                    assert_eq!(*canvas.2.borrow(), shown, "{}, {size:?}", info.name);
                }
            }
        }
    }

    /// Orrery shows its scene once its pictures are made: on Preferences'
    /// little monitor, a wide screen and a tall one, every frame of two
    /// minutes of its turning paints donuts whose corners are numbers on
    /// the screen, and the time and the date only when asked for.
    #[test]
    fn orrery_paints_its_scene() {
        for (size, pixel) in [(vec2(130.0, 80.0), 0.5), (vec2(1280.0, 800.0), 0.5), (vec2(800.0, 1280.0), 1.0)] {
            for clock in [true, false] {
                let options: Options = [("clock".to_owned(), clock.to_string())].into();
                let mut module = orrery::ORRERY.make(&options, 7);
                let canvas = Count(Default::default(), Default::default(), Default::default(), true, pixel);
                let rect = Rect::from_min_size(Pos2::default(), size);
                // (Its pictures are made on a thread: the scene shows on
                // the first frame after they come.)
                let guard = std::time::Instant::now() + std::time::Duration::from_secs(75);
                while canvas.1.borrow().is_empty() {
                    assert!(std::time::Instant::now() < guard, "hang guard: Orrery's pictures never came");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    module.draw(&Frame { canvas: &canvas, rect, dt: 0.0 });
                }
                // (Near the screen, and a number: NaN is in no range.)
                let near = |p: Pos2| (-size.x..=2.0 * size.x).contains(&p.x) && (-size.y..=2.0 * size.y).contains(&p.y);
                for frame in 0..240 {
                    canvas.1.borrow_mut().clear();
                    canvas.2.borrow_mut().clear();
                    module.draw(&Frame { canvas: &canvas, rect, dt: 0.5 });
                    let mesh = canvas.1.borrow();
                    assert!(mesh.len() > 100, "{size:?}, frame {frame}: {} triangles", mesh.len());
                    let bad = mesh.iter().flat_map(|t| t.corners).find(|(at, uv)| !near(*at) || !(0.0..=1.0).contains(&uv.x) || !(0.0..=1.0).contains(&uv.y));
                    assert!(bad.is_none(), "{size:?}, frame {frame}: a corner at {bad:?}");
                    let lines = canvas.2.borrow();
                    assert_eq!(
                        *lines,
                        if !clock {
                            vec![]
                        } else if size.y == 80.0 {
                            vec!["4:05"]
                        } else {
                            vec!["Tuesday, December 15", "4:05"]
                        },
                        "{size:?}, frame {frame}"
                    );
                }
            }
        }
    }
}
