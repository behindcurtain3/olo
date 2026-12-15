//! The camera bubble (`olo-screenshot --camera-bubble [--camera ID]`):
//! the camera in a circle low in the screen's right corner, over
//! everything, as CleanShot X shows the presenter in a recording. The
//! recorder starts it with a recording that asks (`--camera`, Record… ▸
//! Show Camera) and ends it after: on the screen, so the person sees
//! themselves and a recording of the screen or a region has it. Dragged,
//! it moves (its layer surface's margins). Frames come from the camera
//! (`olo_camera`) on a worker: the middle square, mirrored as a mirror
//! shows you; the window takes only the latest (one waiting at a time).
//! It says "ready" and the camera's name on its standard output once the
//! first camera image has reached app_server. If that fails, the bubble
//! reports the error and quits.

use olo_sync::Mutex;
use std::{
    io::Write as _,
    sync::{Arc, Once, mpsc},
    time::{Duration, Instant},
};

use olo_kit::{
    Bounds, BoxShadow, Corners, Cx, Element, InteractiveElement as _, LayerKeyboard, LayerShellLayer, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    RenderImage, Styled as _, View, WindowCx, WindowHandle, WindowId, WindowOptions, div, hsla, point, px, size, theme,
};

const APP_ID: &str = "olo.screenshot";
/// The bubble's size and its margin from the screen's edges (points), and
/// room around it for its shadow.
const SIDE: f32 = 176.0;
const MARGIN: i32 = 24;
const SHADOW: f32 = 10.0;

/// Where the circle is in a window whose top left is `origin`: in from
/// the shadow's room at the sides, and higher than the middle, as the
/// shadow falls below it.
fn circle(origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(origin + point(px(SHADOW), px(SHADOW * 0.6)), size(px(SIDE), px(SIDE)))
}

/// The circle `c` as rows of whole points, each as wide as the circle is
/// anywhere in it, rows of one width joined: the window's input region,
/// so the circle takes clicks and the corners of its square and its
/// shadow leave them to the window under it.
fn disc(c: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
    let r = f32::from(c.size.width) / 2.0;
    let (mid_x, mid_y) = (f32::from(c.center().x), f32::from(c.center().y));
    let mut rows: Vec<Bounds<Pixels>> = Vec::new();
    for y in f32::from(c.top()).floor() as i32..f32::from(c.bottom()).ceil() as i32 {
        let (top, bottom) = (y as f32, y as f32 + 1.0);
        // (At its widest in this row: where the row is nearest the middle.)
        let dy = mid_y.clamp(top, bottom) - mid_y;
        let half = (r * r - dy * dy).max(0.0).sqrt();
        let (left, right) = ((mid_x - half).floor(), (mid_x + half).ceil());
        if right <= left {
            continue;
        }
        match rows.last_mut() {
            Some(last) if f32::from(last.left()) == left && f32::from(last.right()) == right && f32::from(last.bottom()) == top => last.size.height += px(1.0),
            _ => rows.push(Bounds::new(point(px(left), px(top)), size(px(right - left), px(1.0)))),
        }
    }
    rows
}

/// The latest frame (BGRA, square), waiting for the window; and whether
/// the window has been told.
type Latest = Arc<Mutex<(Option<image::RgbaImage>, bool)>>;

/// Leave room for the recorder's six-second startup guard.
const DRAW_HANG_GUARD: Duration = Duration::from_secs(5);

/// A held layout can finish drawing before the kit sends it to the stage.
/// Wait for the flush that releases it. Closing the window drops the sender.
fn first_commit(cx: &mut WindowCx, first: mpsc::Sender<WindowId>) {
    if cx.commit_is_held() {
        cx.after_flush(move |cx| first_commit(cx, first));
    } else {
        let _ = first.send(cx.window_id());
    }
}

struct Bubble {
    latest: Latest,
    name: String,
    /// Tell the camera worker when the first image can be checked on the display thread.
    first: Option<mpsc::Sender<WindowId>>,
    /// The frame shown (the one before goes, its texture with it).
    frame: Option<Arc<RenderImage>>,
    /// Its margins from the right and bottom edges (points).
    margin: (i32, i32),
    /// Being dragged: where it was taken (points in the window).
    drag: Option<Point<Pixels>>,
}

impl Bubble {
    /// Moved by `by` (points): its margins less that, kept on the screen.
    fn moved(&mut self, by: Point<Pixels>, cx: &mut Cx<Self>) {
        let screen = cx.display_bounds().map(|d| d.size).unwrap_or(size(px(1280.0), px(800.0)));
        let outer = (SIDE + 2.0 * SHADOW) as i32;
        let right = (self.margin.0 - f32::from(by.x).round() as i32).clamp(0, (f32::from(screen.width) as i32 - outer).max(0));
        let bottom = (self.margin.1 - f32::from(by.y).round() as i32).clamp(0, (f32::from(screen.height) as i32 - outer).max(0));
        if (right, bottom) != self.margin {
            self.margin = (right, bottom);
            cx.set_layer_margin((0, right, bottom, 0));
        }
    }
}

impl View for Bubble {
    type Message = ();

    fn message(&mut self, _: (), cx: &mut Cx<Self>) {
        let img = {
            let mut l = self.latest.lock().unwrap_or_else(|e| e.into_inner());
            l.1 = false;
            l.0.take()
        };
        if let Some(img) = img {
            self.frame = Some(Arc::new(RenderImage::new([image::Frame::new(img)])));
            cx.invalidate();
            if let Some(first) = self.first.take() {
                cx.after_flush(move |cx| first_commit(cx, first));
            }
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        div()
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(|b: &mut Bubble, e: &MouseDownEvent, _| b.drag = Some(e.position)))
            .moves_matter_while_pressed()
            .on_mouse_move(cx.listener(|b: &mut Bubble, e: &MouseMoveEvent, cx| {
                if let Some(at) = b.drag.filter(|_| e.pressed_button == Some(MouseButton::Left)) {
                    b.moved(e.position - at, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|b: &mut Bubble, _: &MouseUpEvent, _| b.drag = None))
            .child(
                cx.canvas(|bubble: &Bubble, g, bounds| {
                    let circle = circle(bounds.origin);
                    let round = Corners::all(px(SIDE) / 2.0);
                    g.paint_shadows(circle, round, &[BoxShadow { color: hsla(0.0, 0.0, 0.0, 0.35), offset: point(px(0.0), px(3.0)), blur_radius: px(SHADOW * 0.8), spread_radius: px(0.0) }]);
                    match &bubble.frame {
                        Some(img) => {
                            let _ = g.paint_image(circle, round, img.clone(), 0, false);
                        }
                        None => g.paint_quad(olo_kit::fill(circle, hsla(0.0, 0.0, 0.15, 1.0)).corner_radii(round)),
                    }
                    // A thin ring in the panel's colour, so it shows on anything.
                    let ring = olo_kit::style::c(theme::palette().panel_background);
                    g.paint_quad(olo_kit::outline(circle, ring, olo_kit::BorderStyle::Solid).border_widths(px(2.0)).corner_radii(round));
                    olo_kit::agent::record(g, olo_kit::agent::Node { role: "Image", name: Some(format!("Camera: {}", bubble.name).into()), bounds: circle, enabled: true, ..Default::default() });
                })
                .size_full(),
            )
    }
}

/// The middle square of `f`, mirrored, as an image for the window.
pub(crate) fn square(f: &olo_camera::Frame) -> Option<image::RgbaImage> {
    let side = f.width.min(f.height) as usize;
    let (x0, y0) = ((f.width as usize - side) / 2, (f.height as usize - side) / 2);
    let row = f.width as usize * 4;
    let mut out = Vec::with_capacity(side * side * 4);
    for y in y0..y0 + side {
        let line = &f.bgra[y * row + x0 * 4..y * row + (x0 + side) * 4];
        for px in line.as_chunks::<4>().0.iter().rev() {
            out.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
    }
    image::RgbaImage::from_raw(side as u32, side as u32, out)
}

/// The bubble's window, low in the right corner of display `on` (a
/// connector; else the active one), showing the frames left in `latest`.
fn open(on: Option<String>, name: String, latest: Latest, first: Option<mpsc::Sender<WindowId>>) -> WindowHandle<Bubble> {
    let options =
        WindowOptions::new("Camera", SIDE + 2.0 * SHADOW, SIDE + 2.0 * SHADOW).no_panel().layer("screenshot-camera", LayerShellLayer::Overlay, (false, true, false, true)).layer_options(move |l| {
            l.output = on;
            l.margin = (0, MARGIN, MARGIN, 0);
            l.keyboard = LayerKeyboard::None;
        });
    olo_kit::open_window(options, move |cx| {
        // It sits over everything, so only its circle takes clicks.
        cx.set_input_region(Some(disc(circle(point(px(0.0), px(0.0))))));
        Bubble { latest, name, first, frame: None, margin: (MARGIN, MARGIN), drag: None }
    })
}

/// `--camera-bubble [--camera ID]`: runs till it's ended (SIGTERM).
pub fn run(args: &[String]) -> i32 {
    let id = args.iter().position(|a| a == "--camera").and_then(|i| args.get(i + 1)).filter(|v| !v.starts_with("--") && *v != "auto").cloned();
    let mut camera = match olo_camera::open(id.as_deref(), (640, 480)) {
        Ok(c) => c,
        Err(e) => {
            println!("{e}");
            return 1;
        }
    };
    let name = camera.info.name.clone();
    // (The display recorded: its corner.)
    let on = args.iter().position(|a| a == "--display").and_then(|i| args.get(i + 1)).cloned();
    let latest: Latest = Arc::default();
    // The recorder closes the pipe after one line. A window can close
    // while the worker waits for its first picture.
    let answered = Arc::new(Once::new());
    let reply = move |line: &str| {
        answered.call_once(|| {
            println!("{line}");
            let _ = std::io::stdout().flush();
        });
    };
    let on_close = reply.clone();
    olo_kit::run(APP_ID, move |_| {
        let (first, picture) = mpsc::channel();
        let ready = format!("ready\t{name}");
        let window = open(on, name, latest.clone(), Some(first));
        let to = window.messenger();
        let on_error = reply.clone();
        let worker = std::thread::Builder::new().name("camera".into()).spawn(move || {
            let mut startup = Some(picture);
            loop {
                let frame = match camera.frame() {
                    Ok(f) => f,
                    Err(e) => {
                        reply(&format!("the camera stopped: {e}"));
                        break;
                    }
                };
                let Some(img) = square(&frame) else { continue };
                let tell = {
                    let mut l = latest.lock().unwrap_or_else(|e| e.into_inner());
                    l.0 = Some(img);
                    !std::mem::replace(&mut l.1, true)
                };
                if tell && !to.send(()) {
                    reply("the camera window closed");
                    break;
                }
                if let Some(picture) = startup.take() {
                    // The first image stays in place until app_server has it.
                    let deadline = Instant::now() + DRAW_HANG_GUARD;
                    let shown = picture.recv_timeout(DRAW_HANG_GUARD).is_ok_and(|id| olo_kit::wait_for_window_picture(id, deadline.saturating_duration_since(Instant::now())));
                    if !shown {
                        reply("the camera window couldn't show its first frame");
                        break;
                    }
                    reply(&ready);
                }
            }
            olo_kit::quit();
        });
        if let Err(e) = worker {
            on_error(&format!("could not start the camera worker: {e}"));
            olo_kit::quit();
        }
    });
    on_close("the camera window closed before its first frame");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_square_mirrored() {
        // 4 × 2: columns 0..3, the middle square is columns 1 and 2.
        let bgra: Vec<u8> = (0..2).flat_map(|_| (0..4u8).flat_map(|x| [x, 0, 0, 255])).collect();
        let s = square(&olo_camera::Frame { width: 4, height: 2, bgra }).unwrap();
        assert_eq!(s.dimensions(), (2, 2));
        // Mirrored: column 2 first.
        assert_eq!(s.get_pixel(0, 0).0, [2, 0, 0, 255]);
        assert_eq!(s.get_pixel(1, 1).0, [1, 0, 0, 255]);
    }

    // Even after the view has painted, a held commit leaves the previous
    // picture on screen. A closed window must also wake the recorder.
    #[test]
    fn the_recorder_waits_for_the_first_bubble_picture() {
        use std::sync::mpsc::{self, TryRecvError};

        const TEST_GUARD: Duration = Duration::from_secs(30);
        let _lint = olo_kit::lint::Lint::new();
        for close in [false, true] {
            let (first, picture) = mpsc::channel();
            let (held, observed) = mpsc::channel();
            let window = olo_kit::open_window(WindowOptions::new("Camera", 196.0, 196.0), move |_| Bubble {
                latest: Arc::new(Mutex::new((Some(image::RgbaImage::new(32, 32)), true))),
                name: "Test Camera".into(),
                frame: None,
                first: Some(first),
                margin: (MARGIN, MARGIN),
                drag: None,
            });
            window.update(move |bubble, cx| {
                cx.hold_commit(TEST_GUARD);
                bubble.message((), cx);
                cx.after_flush(move |cx| held.send(cx.commit_is_held()).unwrap());
            });
            assert!(observed.recv_timeout(TEST_GUARD).unwrap());
            assert_eq!(picture.try_recv(), Err(TryRecvError::Empty), "the camera image is still held back");
            if close {
                window.close();
                assert_eq!(picture.recv_timeout(TEST_GUARD), Err(mpsc::RecvTimeoutError::Disconnected));
            } else {
                window.with(|cx| cx.release_commit());
                let id = picture.recv_timeout(TEST_GUARD).unwrap();
                assert_eq!(id, window.id());
                assert!(olo_kit::wait_for_window_picture(id, TEST_GUARD));
                window.close();
            }
        }
    }

    const HANG_GUARD: Duration = Duration::from_secs(75);

    /// Click through the transparent corners and check that the circle
    /// keeps its own clicks, including after changes to the input region.
    #[test]
    #[ignore = "live: the camera bubble over a window on a private desktop"]
    fn a_click_beside_the_circle_reaches_the_window_under_it() {
        use std::{path::PathBuf, process::Command};

        if let Some(root) = std::env::var_os("OLO_BUBBLE_CLICK_CHILD") {
            let root = PathBuf::from(root);
            let path = |key| PathBuf::from(std::env::var_os(key).unwrap());
            assert!(root.is_absolute());
            assert_eq!(path("TMPDIR"), root);
            assert_eq!(path("HOME"), root.join("home"));
            assert_eq!(path("XDG_RUNTIME_DIR"), root.join("run"));
            assert_eq!(path("OLO_SOCKET").parent().unwrap(), root.join("run"));
            assert_eq!(root.join("run").join(path("WAYLAND_DISPLAY")).parent().unwrap(), root.join("run"));
            assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), format!("unix:path={}/desks/bubble/bus", root.display()));
            return clicks_in_the_session();
        }
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target")));
        for name in ["olo-app-server", "olo-bus"] {
            assert!(target.join("debug").join(name).is_file(), "missing {name}, run jato build -p app_server -p olo-bus");
        }
        let scratch = crate::test_dir::new("bb");
        let dir = scratch.path();
        let status = Command::new("/usr/bin/python3")
            .args(["-I", "tests/bubble.py"])
            .arg(std::env::current_exe().unwrap())
            .arg(std::thread::current().name().unwrap())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.join("home"))
            .env("TMPDIR", dir)
            .env("TSESSION_DIR", dir)
            .env("CARGO_TARGET_DIR", target)
            .env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={}/no-bus", dir.display()))
            .env("PULSE_SERVER", format!("unix:{}/no-sound", dir.display()))
            .env("OLO_REALTIME", "0")
            .env("OLO_POOL_PORT", "0")
            .env("OLO_POOL_PROXY_PORT", "0")
            .status()
            .unwrap();
        assert!(status.success(), "bubble test on its private desktop exited with {status}");
    }

    /// A window that says where each press on it was (points in it).
    struct Under(mpsc::Sender<Point<Pixels>>);

    impl View for Under {
        type Message = ();

        fn body(&mut self, cx: &mut Cx<Self>) -> Element {
            div().size_full().on_mouse_down(
                MouseButton::Left,
                cx.listener(|under: &mut Under, e: &MouseDownEvent, _| {
                    let _ = under.0.send(e.position);
                }),
            )
        }
    }

    fn clicks_in_the_session() {
        use olo_protocol::{Client, EventKind, Frame, Reply, Request, SyntheticEvent};

        let (ran, running) = mpsc::channel();
        std::thread::spawn(move || {
            olo_kit::run("olo.bubble-click-test", move |_| {
                olo_kit::background_app();
                let _ = ran.send(());
            })
        });
        running.recv_timeout(HANG_GUARD).expect("the program runs");
        let (heard, presses) = mpsc::channel();
        let under = olo_kit::open_window(WindowOptions::new("Under the Bubble", 400.0, 340.0), move |_| Under(heard));
        let bubble = open(None, "Test Camera".into(), Latest::default(), None);
        // Both on the screen before any click: looked for again each time
        // the screen draws something new, as a window draws only once
        // app_server has configured it. (Asked before the first look, so
        // no drawing is missed between looks.)
        let mut painted = Client::connect().expect("app_server answers").answers_within(HANG_GUARD).into_events_of(&[EventKind::Painted]).expect("app_server says when the screen changes");
        while !(olo_kit::wait_for_window_picture(under.id(), HANG_GUARD) && olo_kit::wait_for_window_picture(bubble.id(), HANG_GUARD)) {
            painted.next().expect("the screen draws again").expect("the screen draws again");
        }
        let mut server = Client::connect().expect("app_server answers").answers_within(HANG_GUARD);
        let Ok(Reply::Windows { windows }) = server.request(&Request::ListWindows) else { panic!("app_server lists its windows") };
        let shown = windows.iter().find(|w| w.title == "Under the Bubble").expect("the window is listed");
        // In the screen's bottom right corner, under the bubble.
        let Some(Frame { width: w, height: h, .. }) = shown.frame else { panic!("the window has its frame") };
        server.request(&Request::Place { id: shown.id, frame: Frame { x: 1280 - w, y: 800 - h, width: w, height: h } }).expect("the window is placed");
        let outer = f64::from(SIDE + 2.0 * SHADOW);
        let (left, top) = (1280.0 - f64::from(MARGIN) - outer, 800.0 - f64::from(MARGIN) - outer);
        let middle = circle(point(px(left as f32), px(top as f32))).center();
        let (away, corner) = ((left - 100.0, top + 20.0), (left + 3.0, top + 3.0));
        let middle = (f64::from(f32::from(middle.x)), f64::from(f32::from(middle.y)));
        let mut check = |expected: &[(f64, f64)]| {
            // Two clicks outside the square bracket the ones we want to
            // check. The first gives the window origin and the last tells
            // us when to stop, even if the bubble took both clicks.
            for (x, y) in [away, middle, corner, away] {
                let click = vec![SyntheticEvent::Move { x, y }, SyntheticEvent::Button { button: 0x110, pressed: true }, SyntheticEvent::Button { button: 0x110, pressed: false }];
                server.request(&Request::Synthetic { events: click }).expect("app_server clicks");
            }
            let first = presses.recv_timeout(HANG_GUARD).expect("first outside click");
            let (dx, dy) = (away.0 - f64::from(f32::from(first.x)), away.1 - f64::from(f32::from(first.y)));
            let near = |(x, y): (f64, f64), (ax, ay): (f64, f64)| (x - ax).abs() < 1.0 && (y - ay).abs() < 1.0;
            let mut between = Vec::new();
            loop {
                let p = presses.recv_timeout(HANG_GUARD).expect("last outside click");
                let on_screen = (f64::from(f32::from(p.x)) + dx, f64::from(f32::from(p.y)) + dy);
                if near(on_screen, away) {
                    break;
                }
                between.push(on_screen);
            }
            assert!(between.len() == expected.len() && between.iter().zip(expected).all(|(a, b)| near(*a, *b)), "received {between:?}, expected {expected:?}");
        };
        let id = bubble.id();
        let set = |region: Option<Vec<Bounds<Pixels>>>| {
            let changed = olo_kit::ask_windows(HANG_GUARD, move |cx| (cx.window_id() == id).then(|| cx.set_input_region(region.clone())));
            assert_eq!(changed.len(), 1);
            assert!(olo_kit::wait_for_display_input(HANG_GUARD));
        };
        check(&[corner]);
        set(None);
        check(&[]);
        set(Some(Vec::new()));
        check(&[middle, corner]);
        let rect = |x, y, w, h| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        set(Some(vec![rect(3.5, 0.0, 0.0, 10.0), rect(50.0, 50.0, f32::INFINITY, 100.0)]));
        check(&[middle, corner]);
        set(Some(vec![rect(-1.0e10, 0.0, 2.0e10, 200.0)]));
        check(&[]);
        set(Some(disc(circle(point(px(0.0), px(0.0))))));
        check(&[corner]);
    }
}
