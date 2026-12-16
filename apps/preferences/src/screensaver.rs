//! Screen Saver: R5's two tabs. Fade: when the saver starts, when the
//! screen turns off, and the corners that start it at once or
//! hold it off. Modules: the R5 modules with a live preview in a little
//! monitor, their settings, and Test.

use std::{cell::RefCell, rc::Rc, time::Instant};

use olo_kit::{
    Bounds, Cx, Element, FontWeight, InteractiveElement as _, MouseButton, MouseDownEvent, ParentElement as _, PathBuilder, Pixels, ScrollHandle, SharedString, Styled as _, canvas, div, metrics as m,
    point, px, rgb, size,
    style::{self, c},
    theme,
    widgets::{BBox, Button, CheckBox, ScrollView, TabView, separator},
};
use olo_protocol::{Corner, CornerUse, Settings};
use olo_screensavers::{Frame, MODULES, Module, Opt, Options, kit_canvas::KitCanvas};

use crate::{PanelView, form::Ui, panel, server::Server};

/// The module drawing in the preview, with what it was made from.
type Preview = Rc<RefCell<Option<(String, Options, Box<dyn Module>, Instant)>>>;

pub struct State {
    tab: usize,
    /// Actions this pane displaced, even if the corner was cleared later.
    pub displaced: olo_protocol::HotCorners,
    preview: Preview,
    /// What "Turn off screen" goes back to when ticked again.
    last_display_off: [Option<u32>; 2],
    scroll: ScrollHandle,
    revealed: Option<&'static str>,
}

impl State {
    pub fn new(_: &mut Cx<PanelView>) -> State {
        State { tab: 0, displaced: Default::default(), preview: Rc::default(), last_display_off: [None; 2], scroll: ScrollHandle::new(), revealed: None }
    }
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::ScreenSaver(st) => Some(st),
        _ => None,
    }
}

/// The minutes the sliders step through.
const MINUTES: &[u32] = &[1, 2, 3, 4, 5, 10, 15, 20, 30, 45, 60, 90, 120, 180];

/// A slider over [`MINUTES`] (the nearest step to `value`).
pub fn minutes_slider(ui: &mut Ui, id: &str, label: &str, value: u32, set: impl Fn(&mut Settings, u32) + 'static) {
    steps_slider(ui, id, label, MINUTES.to_vec(), (value, value), set);
}

/// A slider over [`MINUTES`] that starts at `least`. A value below
/// `least` acts as `least` (the screen saver's lock can't come before the
/// saver starts), so the slider shows `least` for it.
pub fn minutes_slider_from(ui: &mut Ui, id: &str, label: &str, least: u32, value: u32, set: impl Fn(&mut Settings, u32) + 'static) {
    let steps = std::iter::once(least).chain(MINUTES.iter().copied().filter(|&m| m > least)).collect();
    steps_slider(ui, id, label, steps, (value.max(least), value), set);
}

/// A slider at the first step from `shown` on. Its Reset compares
/// `saved`, the minutes in the settings, with the default.
fn steps_slider(ui: &mut Ui, id: &str, label: &str, steps: Vec<u32>, (shown, saved): (u32, u32), set: impl Fn(&mut Settings, u32) + 'static) {
    let last = steps.len() - 1;
    let i = steps.iter().position(|&m| m >= shown).unwrap_or(last);
    let text = crate::power::minutes_text(shown);
    let label = olo_kit::words::of_text(label);
    let set = std::rc::Rc::new(set);
    let probe = set.clone();
    ui.slider_with_probe(id, i as f32, 0.0..=last as f32, |s| s.step(1.0).label(label).value_text(text), move |s| probe(s, saved), move |s, v| set(s, steps[(v.round() as usize).min(last)]));
}

pub fn ui(ui: &mut Ui, server: &Server, st: &mut State, battery: bool) {
    let items = ui.collect(|ui| match st.tab {
        0 => fade(ui, battery),
        _ => modules(ui, server, st),
    });
    let pick = ui.on_view(|v, i: &usize, cx| {
        if let Some(st) = state_of(v) {
            st.tab = *i;
            st.revealed = None;
        }
        cx.notify();
    });
    let tabs: Vec<SharedString> = ["Fade", "Modules"].into_iter().map(SharedString::from).collect();
    let content = if st.tab == 0 { div().flex_1().flex().flex_col().gap(px(m::SPACING)) } else { div().flex_1().flex().flex_row().gap(px(m::SPACING * 2.0)) };
    ui.add(div().flex_1().flex().flex_col().child(TabView::new("screensaver-tabs", tabs, st.tab).grows().on_select(pick).child(content.children(items))));
}

fn fade(ui: &mut Ui, battery: bool) {
    let s = ui.s.clone();
    let ss = s.screen_saver.clone();
    ui.check("Enable Screen Saver", ss.enabled, |s, v| s.screen_saver.enabled = v);
    ui.enabled_if(ss.enabled, |ui| minutes_slider(ui, "run-minutes", "Run module", ss.run_minutes, |s, v| s.screen_saver.run_minutes = v));
    // "Turn off screen" is Power's display-off time (0: never).
    let minutes = s.power.idle_minutes(battery).0;
    let off = minutes > 0;
    let toggle = ui.on_view(move |v, on: &bool, cx| {
        let Some(st) = state_of(v) else { return };
        let back = st.last_display_off[usize::from(battery)].unwrap_or(10);
        let mut remember = None;
        let on = *on;
        crate::prefs().edit_as("", "Screen Saver", |s| {
            if on {
                s.power.set_idle_minutes(battery, false, back);
            } else {
                remember = Some(s.power.idle_minutes(battery).0);
                s.power.set_idle_minutes(battery, false, 0);
            }
        });
        if let (Some(st), Some(m)) = (state_of(v), remember) {
            st.last_display_off[usize::from(battery)] = Some(m);
        }
        cx.notify();
    });
    ui.add_mark(CheckBox::new("Turn off screen", off).on_toggle(toggle));
    ui.enabled_if(off, |ui| minutes_slider(ui, "off-minutes", "Turn off after", minutes.max(1), move |s, v| s.power.set_idle_minutes(battery, false, v)));
    crate::security::open_lock_settings(ui);
    ui.add(separator());
    let desktop = s.workspace_color(0);
    ui.enabled_if(ss.enabled, |ui| {
        // (A corner holds one thing: what it did before, the other
        // monitor's or a hot corner's, is let go.)
        let now = corner_monitor(ui, ss.fade_now, "Fade now when\nmouse is here", desktop, |s, k| match k {
            Some(k) => s.set_corner_use(k, Some(CornerUse::StartScreenSaver)),
            None => s.screen_saver.fade_now = None,
        });
        let never = corner_monitor(ui, ss.never_fade, "Don't fade when\nmouse is here", desktop, |s, k| match k {
            Some(k) => s.set_corner_use(k, Some(CornerUse::NoScreenSaver)),
            None => s.screen_saver.never_fade = None,
        });
        ui.add(div().flex().flex_row().gap(px(m::SPACING * 3.0)).child(now).child(never));
    });
}

/// A small monitor, its screen in the desktop's colour: click a corner of
/// its screen to choose it, the middle for none (shown, as on R5, by a
/// "no" sign); its label beside it.
fn corner_monitor(ui: &mut Ui, corner: Option<Corner>, label: &'static str, desktop: [u8; 3], set: impl Fn(&mut Settings, Option<Corner>) + 'static) -> Element {
    let enabled = ui.enabled();
    let pick = ui.on_view(move |v, k: &Option<Corner>, _| {
        let Some(st) = state_of(v) else { return };
        crate::prefs().edit_as("", "Screen Saver", |s| {
            if let Some(corner) = *k
                && let Some(CornerUse::Action(action)) = s.corner_use(corner)
            {
                st.displaced.set(corner, Some(action));
            }
            set(s, *k);
        });
    });
    let monitor = canvas(move |g, rect: Bounds<Pixels>| {
        let p = theme::palette();
        let body = Bounds { origin: rect.origin, size: size(px(56.0), px(42.0)) };
        // The case in the panel's colours, bevelled as a raised control.
        g.paint_quad(olo_kit::fill(body, c(p.control_background)).corner_radii(px(2.0)));
        style::bevel(g, body, c(p.shine), style::shade(&p, p.control_background, 1.45));
        // The case's edge a line outside its bevel, on device pixels.
        let edge = style::inset(g, body, -1.0);
        style::frame_rect(g, edge, c(p.control_border));
        let screen = body.dilate(px(-4.0));
        let [red, green, blue] = desktop;
        style::fill_rect(g, screen, rgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)).into());
        style::frame_rect(g, screen, c(p.frame_focused[0]));
        // The stand hangs from the case's edge, on device pixels (it
        // was a pixel off it at 1.25×).
        let stand = style::snap(g, Bounds::from_corners(point(body.center().x - px(12.0), edge.bottom()), point(body.center().x + px(12.0), edge.bottom() + px(4.0))));
        g.paint_quad(olo_kit::fill(stand, style::shade(&p, p.control_background, 1.2)).corner_radii(px(1.0)));
        style::frame_rect(g, stand, c(p.control_border));
        match corner {
            Some(k) => {
                let (x, y) = match k {
                    Corner::TopLeft => (screen.left(), screen.top()),
                    Corner::TopRight => (screen.right(), screen.top()),
                    Corner::BottomLeft => (screen.left(), screen.bottom()),
                    Corner::BottomRight => (screen.right(), screen.bottom()),
                };
                let dx = if x == screen.left() { 1.0 } else { -1.0 };
                let dy = if y == screen.top() { 1.0 } else { -1.0 };
                let mut tri = PathBuilder::fill();
                tri.move_to(point(x, y));
                tri.line_to(point(x + px(14.0 * dx), y));
                tri.line_to(point(x, y + px(14.0 * dy)));
                tri.close();
                if let Ok(path) = tri.build() {
                    g.paint_path(path, c(p.tab_focused));
                }
            }
            None => {
                let red = if enabled { c(p.failure) } else { c(olo_kit::palette::mix(p.failure, p.panel_background, 0.5)) };
                let ctr = screen.center();
                g.paint_quad(olo_kit::outline(Bounds::centered_at(ctr, size(px(16.0), px(16.0))), red, olo_kit::BorderStyle::Solid).border_widths(px(2.0)).corner_radii(px(8.0)));
                let d = 8.0 * std::f32::consts::FRAC_1_SQRT_2;
                let mut slash = PathBuilder::stroke(px(2.0));
                slash.move_to(point(ctr.x - px(d), ctr.y - px(d)));
                slash.line_to(point(ctr.x + px(d), ctr.y + px(d)));
                if let Ok(path) = slash.build() {
                    g.paint_path(path, red);
                }
            }
        }
    })
    .w(px(56.0))
    .h(px(50.0))
    .flex_shrink_0()
    // (Its case and screen where it was drawn: the listener's bounds.)
    .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, cx| {
        let rect = cx.listener_bounds();
        let body = Bounds { origin: rect.origin, size: size(px(56.0), px(42.0)) };
        let screen = body.dilate(px(-4.0));
        if !enabled || !body.contains(&e.position) {
            return;
        }
        let f = |v: Pixels, lo: Pixels, w: Pixels| f32::from(v - lo) / f32::from(w);
        let (fx, fy) = (f(e.position.x, screen.left(), screen.size.width), f(e.position.y, screen.top(), screen.size.height));
        let side = |f: f32| {
            if f < 0.34 {
                Some(false)
            } else if f > 0.66 {
                Some(true)
            } else {
                None
            }
        };
        let k = match (side(fx), side(fy)) {
            (Some(false), Some(false)) => Some(Corner::TopLeft),
            (Some(true), Some(false)) => Some(Corner::TopRight),
            (Some(false), Some(true)) => Some(Corner::BottomLeft),
            (Some(true), Some(true)) => Some(Corner::BottomRight),
            _ => None,
        };
        pick(&k, cx);
    });
    let p = theme::palette();
    let ink = if enabled { c(p.panel_text) } else { style::disabled_text(&p) };
    let text = div().flex().flex_col().justify_center().line_height(olo_kit::relative(style::LINE_HEIGHT)).text_color(ink).children(olo_kit::words::tr(label).lines().map(|l| l.to_owned()));
    div().flex().flex_row().items_center().gap(px(m::SPACING)).child(monitor).child(text)
}

const LIST_W: f32 = 150.0;

fn modules(ui: &mut Ui, server: &Server, st: &mut State) {
    let ss = ui.s.screen_saver.clone();
    let info = olo_screensavers::find(&ss.module).unwrap_or(&MODULES[0]);
    let options = ss.module_options();
    // The preview monitor: its screen draws the module, a frame each time
    // the display shows one, while the tab is open.
    let stale = st.preview.borrow().as_ref().is_none_or(|(n, o, _, _)| n != info.name || *o != options);
    if stale {
        *st.preview.borrow_mut() = Some((info.name.to_owned(), options.clone(), info.make(&options, olo_screensavers::seed()), Instant::now()));
    }
    let preview = st.preview.clone();
    let monitor = canvas(move |g, b| {
        let p = theme::palette();
        let screen = Bounds { origin: point(b.left() + px(10.0), b.top() + px(8.0)), size: size(px(LIST_W - 20.0), px(80.0)) };
        let bezel = Bounds::from_corners(b.origin, point(b.right(), screen.bottom() + px(12.0)));
        let case = olo_kit::palette::tint(p.control_background, 1.25);
        g.paint_quad(olo_kit::fill(bezel, c(case)).corner_radii(px(4.0)));
        style::bevel(g, bezel, c(p.shine), style::shade(&p, case, 1.4));
        let edge = style::inset(g, bezel, -1.0);
        style::frame_rect(g, edge, c(p.control_border));
        // The screen itself: off, as a screen saver's starts.
        style::fill_rect(g, screen, olo_kit::black());
        for (i, col) in [c(p.success), style::shade(&p, case, 1.6)].into_iter().enumerate() {
            let at = point(bezel.right() - px(22.0 - i as f32 * 7.0), bezel.bottom() - px(6.0));
            g.paint_quad(olo_kit::fill(Bounds::centered_at(at, size(px(3.2), px(3.2))), col).corner_radii(px(1.6)));
        }
        if let Some((_, _, module, last)) = preview.borrow_mut().as_mut() {
            let now = Instant::now();
            let dt = (now - *last).as_secs_f32();
            *last = now;
            let rect = olo_screensavers::Rect::from_min_max(
                olo_screensavers::pos2(f32::from(screen.left()), f32::from(screen.top())),
                olo_screensavers::pos2(f32::from(screen.right()), f32::from(screen.bottom())),
            );
            let canvas = KitCanvas::new(g, rect, None);
            module.draw(&Frame { canvas: &canvas, rect, dt });
            canvas.finish();
            if module.animates() {
                g.paint_again_within(1.0 / 120.0);
            }
        }
    })
    .w(px(LIST_W))
    // The 100 pt case and its edge leave six whole rows below.
    .h(px(102.0))
    .flex_shrink_0();

    // The module list.
    let p = theme::palette();
    let rows = MODULES.iter().enumerate().map(|(i, module)| {
        let chosen = module.name == info.name;
        if chosen && st.revealed != Some(info.name) {
            // Open with the next choices in view too. Once the list is
            // open, leave it where the user scrolled to pick a row.
            let end = (i + if st.revealed.is_none() { 3 } else { 1 }).min(MODULES.len());
            st.scroll.reveal_span(px(i as f32 * m::LIST_ROW), px(end as f32 * m::LIST_ROW));
            st.revealed = Some(info.name);
        }
        let name = module.name;
        let pick = ui.bind_click(chosen, move |s| s.screen_saver.module = name.to_owned());
        div()
            .id(SharedString::from(format!("module-{name}")))
            .h(px(m::LIST_ROW))
            .w_full()
            .child(
                canvas(move |g, r| {
                    let p = theme::palette();
                    if chosen {
                        style::fill_rect(g, r, c(p.list_selected_background));
                    }
                    let color = if chosen { c(p.list_selected_item_text) } else { c(p.document_text) };
                    style::label(g, r.left() + px(m::CELL_INSET), r.center().y, style::Align::Left, name, style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), color);
                    olo_kit::agent::record(
                        g,
                        olo_kit::agent::Node { role: "ListItem", name: Some(name.into()), bounds: r, enabled: true, clickable: true, selected: Some(chosen), ..Default::default() },
                    );
                })
                .size_full(),
            )
            .on_click(pick)
    });
    let list = div().flex_1().min_h_0().child(ScrollView::new(&st.scroll).background(p.document_background).child(div().flex().flex_col().children(rows.collect::<Vec<_>>())));
    let server = server.clone();
    let left = div()
        .w(px(LIST_W))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(m::SPACING))
        .child(monitor)
        .child(list)
        .child(Button::new("Test").min_width(m::BUTTON_MIN_WIDTH).on_click(move |_, _| server.start_screen_saver()));
    ui.add(left);

    // Its settings.
    let settings = ui.collect(|ui| {
        ui.label(info.about);
        ui.check("Show the time", ss.show_time, |s, v| s.screen_saver.show_time = v);
        for opt in info.options {
            option_ui(ui, info.name, opt, &options);
        }
        if info.uses_desktop {
            ui.note("Works on a picture of the desktop.");
        }
    });
    ui.add(div().flex_1().child(BBox::new("Module settings").children(settings)));
}

/// Module `module`'s option `key` set to `value` (an untouched module
/// leaves no trace).
fn set_option(s: &mut Settings, module: &str, key: &str, value: String) {
    s.screen_saver.options.entry(module.to_owned()).or_default().insert(key.into(), value);
}

fn option_ui(ui: &mut Ui, module: &'static str, opt: &Opt, opts: &Options) {
    match *opt {
        Opt::Check { key, label, default } => {
            let v = olo_screensavers::get_bool(opts, key, default);
            ui.check(label, v, move |s, v| set_option(s, module, key, v.to_string()));
        }
        Opt::Choice { key, label, choices, default } => {
            let i = olo_screensavers::get_usize(opts, key, default);
            let names: Vec<SharedString> = choices.iter().map(|c| SharedString::from(*c)).collect();
            ui.menu(&format!("{module}-{key}"), names, i, |f| f.label(label).divider(90.0), move |s, i| set_option(s, module, key, i.to_string()));
        }
        Opt::Slider { key, label, min, max, default } => {
            let v = olo_screensavers::get_f32(opts, key, default);
            let whole = max - min >= 4.0;
            let text = if whole { format!("{v:.0}") } else { format!("{v:.2}") };
            let step = if whole { 1.0 } else { 0.05 };
            ui.slider(&format!("{module}-{key}"), v, min..=max, |s| s.step(step).label(label).value_text(text), move |s, v| set_option(s, module, key, v.to_string()));
        }
        Opt::Text { key, label, default } => {
            let v = olo_screensavers::get_text(opts, key, default).to_owned();
            ui.label(label);
            let id = format!("{module}-{key}");
            ui.field(&id, &v, |f| f, move |s, v| set_option(s, module, key, v));
            let control = ui.control_of(&id);
            ui.add(control);
        }
    }
}

#[test]
fn a_still_preview_rests_until_it_has_something_to_animate() {
    use std::{sync::mpsc, time::Duration};

    const HANG_GUARD: Duration = Duration::from_secs(75);
    let _lint = olo_kit::lint::Lint::new();
    let panel = panel::Panel::ScreenSaver;
    let (w, h) = panel.design();
    for (module, clock, flash, moving) in
        [("Blackness", false, false, false), ("Blackness", true, false, true), ("BuyNow", false, false, false), ("BuyNow", false, true, true), ("Orrery", false, false, true)]
    {
        let mut settings = Settings::default();
        settings.screen_saver.module = module.into();
        settings.screen_saver.show_time = clock;
        if flash {
            set_option(&mut settings, module, "flash", "true".into());
        }
        crate::set_for_tests(crate::Prefs { settings: Some(settings.clone()), ..crate::lint::fresh_prefs() });
        let window = olo_kit::open_window(olo_kit::WindowOptions::new(panel.window_title(), w, h).fits_content(), move |cx| {
            let mut view = PanelView::new(panel, settings, cx);
            state_of(&mut view).unwrap().tab = 1;
            view
        });
        let (tx, rx) = mpsc::channel();
        window.with(move |cx| cx.flush_then(move |cx| tx.send(cx.headless_paint_asked()).unwrap()));
        let next = rx.recv_timeout(HANG_GUARD).unwrap();
        window.close();
        assert_eq!(next.is_some(), moving, "{module}, clock {clock}, flash {flash}, next frame {next:?}");
    }
}
