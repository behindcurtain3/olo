//! Hot Corners: what each corner of the screen does when the pointer
//! comes into it (`Settings::hot_corners`, app_server's hot_corners.rs).
//! The pane shows a monitor with a menu beside each corner of its screen.
//! A corner holds one use: the Overview, the App Overview, Show Desktop,
//! or one of the screen saver's two corners, which the Screen Saver
//! pane's small monitors also set (`Settings::set_corner_use`).

use olo_kit::{
    Bounds, ParentElement as _, PathBuilder, SharedString, Styled as _, canvas, div, metrics as m, point, px, rgb, size,
    style::{self, c},
    theme,
    widgets::MenuField,
};
use olo_protocol::{Corner, CornerUse};

use crate::form::Ui;

/// The monitor's case, its screen inset in it, and its stand, in points.
const CASE: (f32, f32) = (176.0, 112.0);
const BEZEL: f32 = 8.0;
const STAND: f32 = 8.0;
/// A corner in use, drawn on the monitor's screen.
const WEDGE: f32 = 22.0;
/// Between a menu and the monitor.
const GAP: f32 = m::SPACING * 2.0;

/// What a corner's menu offers: nothing, then each use.
fn choices() -> Vec<(Option<CornerUse>, &'static str)> {
    std::iter::once((None, "None")).chain(CornerUse::ALL.into_iter().map(|u| (Some(u), u.title()))).collect()
}

/// A corner's menu's width: its longest choice in the language shown.
fn menu_width() -> f32 {
    let names = choices().into_iter().map(|(_, n)| SharedString::from(n)).collect();
    MenuField::new("corner", names, 0).natural_width()
}

/// The panel's window's width: the monitor with a menu on either side.
pub fn window_width() -> u32 {
    let w = 2.0 * (menu_width() + GAP) + CASE.0 + 2.0 * m::WINDOW_INSET;
    ((w / 2.0).ceil() * 2.0).max(360.0) as u32
}

fn id(corner: Corner) -> &'static str {
    match corner {
        Corner::TopLeft => "top-left",
        Corner::TopRight => "top-right",
        Corner::BottomLeft => "bottom-left",
        Corner::BottomRight => "bottom-right",
    }
}

/// Its menu's name for agents (no label is shown: where it is says it).
fn name(corner: Corner) -> &'static str {
    match corner {
        Corner::TopLeft => "Top left corner",
        Corner::TopRight => "Top right corner",
        Corner::BottomLeft => "Bottom left corner",
        Corner::BottomRight => "Bottom right corner",
    }
}

pub fn ui(ui: &mut Ui) {
    let s = ui.s;
    let choices = choices();
    let menu = |ui: &mut Ui, corner: Corner| {
        ui.collect(|ui| ui.choose(&format!("corner-{}", id(corner)), &choices, &s.corner_use(corner), |f| f.name(name(corner)), move |s, to| s.set_corner_use(corner, to)))
    };
    // (Each menu level with its edge of the screen, not of the case.)
    let side = |top: Vec<olo_kit::Element>, bottom: Vec<olo_kit::Element>| {
        div().mt(px(BEZEL)).h(px(CASE.1 - 2.0 * BEZEL)).flex().flex_col().justify_between().child(div().children(top)).child(div().children(bottom))
    };
    let left = side(menu(ui, Corner::TopLeft), menu(ui, Corner::BottomLeft));
    let right = side(menu(ui, Corner::TopRight), menu(ui, Corner::BottomRight));
    let desktop = s.workspace_color(0);
    let assigned = Corner::ALL.map(|corner| s.corner_use(corner).is_some());
    let monitor = canvas(move |g, b| monitor(g, b, desktop, assigned)).w(px(CASE.0)).h(px(CASE.1 + STAND)).flex_shrink_0();
    ui.add(div().flex().flex_row().justify_center().gap(px(GAP)).child(left).child(monitor).child(right));
    ui.note("Hold Shift and move to an outer corner for a desktop action. Screen saver corners work without Shift, even where displays meet.");
    let saver = &s.screen_saver;
    if !saver.enabled && (saver.fade_now.is_some() || saver.never_fade.is_some()) {
        ui.note("The screen saver is off. “Don’t Start Screen Saver” can still keep the display awake.");
    }
}

/// The monitor: its case in the panel's colours, its screen in the
/// desktop's, a wedge in each corner that does something.
fn monitor(g: &mut olo_kit::Painter, rect: Bounds<olo_kit::Pixels>, desktop: [u8; 3], assigned: [bool; 4]) {
    let p = theme::palette();
    let body = Bounds { origin: rect.origin, size: size(px(CASE.0), px(CASE.1)) };
    g.paint_quad(olo_kit::fill(body, c(p.control_background)).corner_radii(px(3.0)));
    style::bevel(g, body, c(p.shine), style::shade(&p, p.control_background, 1.45));
    let edge = style::inset(g, body, -1.0);
    style::frame_rect(g, edge, c(p.control_border));
    // (On whole device pixels, so the wedges meet its frame exactly.)
    let screen = style::snap(g, body.dilate(px(-BEZEL)));
    let [red, green, blue] = desktop;
    style::fill_rect(g, screen, rgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)).into());
    let stand = style::snap(g, Bounds::from_corners(point(body.center().x - px(24.0), edge.bottom()), point(body.center().x + px(24.0), edge.bottom() + px(STAND - 1.0))));
    g.paint_quad(olo_kit::fill(stand, style::shade(&p, p.control_background, 1.2)).corner_radii(px(1.0)));
    style::frame_rect(g, stand, c(p.control_border));
    for (corner, used) in Corner::ALL.into_iter().zip(assigned) {
        if !used {
            continue;
        }
        let (x, y) = match corner {
            Corner::TopLeft => (screen.left(), screen.top()),
            Corner::TopRight => (screen.right(), screen.top()),
            Corner::BottomLeft => (screen.left(), screen.bottom()),
            Corner::BottomRight => (screen.right(), screen.bottom()),
        };
        let dx = if x == screen.left() { 1.0 } else { -1.0 };
        let dy = if y == screen.top() { 1.0 } else { -1.0 };
        let mut wedge = PathBuilder::fill();
        wedge.move_to(point(x, y));
        wedge.line_to(point(x + px(WEDGE * dx), y));
        wedge.line_to(point(x, y + px(WEDGE * dy)));
        wedge.close();
        if let Ok(path) = wedge.build() {
            g.paint_path(path, c(p.tab_focused));
        }
    }
    // (Over the wedges: its line goes all the way round.)
    style::frame_rect(g, screen, c(p.frame_focused[0]));
}
