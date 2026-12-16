//! Navigation rows share the kit's selection colors and count badges.
//! Each destination keeps its own key even when the sidebar folds.
use super::*;
use olo_kit::words::tr;

pub const ROW: f32 = 28.;
pub const HEADER: f32 = 44.;
pub fn header_height(available: f32) -> f32 {
    if available < 330. { 32. } else { HEADER }
}

pub fn picker_gap(header: f32) -> f32 {
    (m::TIGHT - (header - m::CONTROL_HEIGHT) / 2.).max(0.)
}

pub const FOOTER: f32 = m::CONTROL_HEIGHT + 2. * m::WINDOW_INSET;

const ICON_X: f32 = 22.;
pub const LABEL_X: f32 = 40.;
pub const INSET: f32 = 14.;

pub fn ground() -> Hsla {
    let p = theme::palette();
    style::c(olo_theme::mix(p.panel_background, p.document_background, if p.is_dark() { 0.8 } else { 0.55 }))
}

fn edge() -> Hsla {
    let p = theme::palette();
    style::c(olo_theme::mix(p.panel_background, p.panel_text, 0.24))
}

pub fn backdrop(height: f32) -> Element {
    canvas(move |g, b| {
        let y = b.top() + px(height);
        style::fill_rect(g, Bounds::from_corners(b.origin, point(b.right(), y)), style::c(theme::palette().panel_background));
        // In a short window the field below the switch supplies this edge.
        if height >= HEADER {
            style::hline(g, b.left(), b.right(), y, edge());
        }
        style::vline_left_of(g, b.right(), b.top(), b.bottom(), edge());
    })
    .paint_key(style::key(height.to_bits()))
    .absolute()
    .inset_0()
    .into_element()
}

pub fn separator() -> Element {
    let p = theme::palette();
    div().h(px(1.)).w_full().flex_shrink_0().bg(style::c(olo_theme::mix(p.panel_background, p.panel_text, 0.12))).into_element()
}

fn symbol(g: &mut Painter, b: Bounds<Pixels>, icon: &str, ink: Hsla) {
    let c = b.center();
    let at = |x, y| point(c.x + px(x), c.y + px(y));
    let mut path = PathBuilder::stroke(px(1.5));
    let mut line = |points: &[(f32, f32)]| {
        path.move_to(at(points[0].0, points[0].1));
        for &(x, y) in &points[1..] {
            path.line_to(at(x, y));
        }
    };
    match icon {
        "helm" => {
            style::ring_of_width(g, c, 11., 1.5, ink);
            for (x, y) in [(7.5, 0.), (5.25, 5.25), (0., 7.5), (-5.25, 5.25)] {
                line(&[(-x, -y), (x, y)]);
            }
        }
        "requests" => {
            line(&[(-7., 5.5), (0., -6.5), (7., 5.5), (-7., 5.5)]);
            line(&[(0., -2.5), (0., 1.)]);
            style::dot(g, at(0., 3.), 1.8, ink);
        }
        "history" => {
            style::ring_of_width(g, c, 14., 1.5, ink);
            line(&[(0., -4.), (0., 0.), (3., 2.)]);
        }
        "hosts" => {
            for y in [-6., 1.5] {
                line(&[(-6., y), (6., y), (6., y + 4.5), (-6., y + 4.5), (-6., y)]);
                style::dot(g, at(-3.5, y + 2.25), 1.5, ink);
            }
        }
        "new-project" => return style::plus_mark(g, c, 12., 1.6, ink),
        "insert-table" => {
            line(&[(-6., -5.5), (6., -5.5), (6., 5.5), (-6., 5.5), (-6., -5.5)]);
            line(&[(-6., -2.), (6., -2.)]);
            line(&[(-1.5, -2.), (-1.5, 5.5)]);
        }
        "document" => {
            line(&[(-4., -6.), (4., -6.), (3., -5.), (3., -1.), (5., 2.), (-5., 2.), (-3., -1.), (-3., -5.), (-4., -6.)]);
            line(&[(0., 2.), (0., 7.)]);
        }
        "activity" => line(&[(-7., 0.), (-4., 0.), (-1., -6.), (2., 6.), (4., 0.), (7., 0.)]),
        "terminal" => {
            line(&[(-7., -5.5), (7., -5.5), (7., 5.5), (-7., 5.5), (-7., -5.5)]);
            line(&[(-4., -2.5), (-1.5, 0.), (-4., 2.5)]);
            line(&[(0., 2.5), (4., 2.5)]);
        }
        "tracker" => line(&[(-7., -5.), (-2., -5.), (0., -3.), (7., -3.), (7., 5.), (-7., 5.), (-7., -5.)]),
        "vault" => {
            line(&[(-6., -6.), (6., -6.), (6., 6.), (-6., 6.), (-6., -6.)]);
            style::ring_of_width(g, at(1.5, 0.), 5., 1.5, ink);
            line(&[(-3., -2.), (-3., 2.)]);
        }
        "integrations" => {
            line(&[(-3., -7.), (-3., -3.)]);
            line(&[(3., -7.), (3., -3.)]);
            line(&[(-5., -3.), (5., -3.), (5., 1.), (2., 4.), (-2., 4.), (-5., 1.), (-5., -3.)]);
            line(&[(0., 4.), (0., 7.)]);
        }
        "key" => {
            style::ring_of_width(g, at(-3., -3.), 7., 1.5, ink);
            line(&[(-1., -1.), (6., 6.)]);
            line(&[(5., 5.), (7., 3.)]);
            line(&[(2., 2.), (4., 0.)]);
        }
        "agent-screens" => {
            line(&[(-7., -6.), (7., -6.), (7., 3.), (-7., 3.), (-7., -6.)]);
            line(&[(0., 3.), (0., 6.)]);
            line(&[(-4., 6.), (4., 6.)]);
        }
        _ => {
            icons::paint_grey(g, b, icon);
            return;
        }
    }
    if let Ok(path) = path.build() {
        g.paint_path(path, ink);
    }
}

pub fn rule() -> Element {
    div().h(px(1.)).w_full().flex_shrink_0().bg(edge()).into_element()
}

pub fn amber(n: usize) -> badges::Badge {
    (n > 0).then(|| (n.to_string().into(), WARNING_AMBER))
}

pub struct Destination {
    pub title: &'static str,
    pub icon: &'static str,
    pub badge: badges::Badge,
    pub tip: Option<SharedString>,
    pub selected: Option<bool>,
    pub action: Msg,
}

impl Destination {
    pub fn row(self, width: f32, cx: &Cx<ArmadaApp>) -> Element {
        let Self { title, icon, badge, tip, selected, action } = self;
        let text = tr(title);
        let hint = tip.clone().unwrap_or_else(|| text.into());
        // Give the whole row the same hit area as its selection band.
        let edge = style::line_pixels(cx.scale_factor()) / cx.scale_factor();
        let button = olo_kit::widgets::control(title, width + 2. * m::SPACING - edge, ROW, move |g, b, s| {
            let p = theme::palette();
            let chosen = selected == Some(true);
            let ink = if chosen {
                style::fill_rect(g, b, style::c(style::selection_ground(&p, p.panel_background, true)));
                style::c(style::selection_text(&p, p.panel_text, true))
            } else {
                if s.hovered || s.pressed {
                    style::fill_rect(g, b, style::shade(&p, p.panel_background, 1.1));
                }
                style::c(p.panel_text)
            };
            let y = b.center().y;
            let mut end = b.right() - px(INSET - edge);
            if let Some((count, fill)) = &badge {
                end -= px(style::count_width(count, 15., 10.));
                let caps = style::baseline_at(g, y, style::PLAIN_SIZE) - px(style::PLAIN_SIZE * style::CAP_HEIGHT / 2.);
                style::count(g, end, caps, count, 15., 10., style::c(*fill), style::ink_on(*fill), (b.top(), b.bottom()));
                end -= px(m::TIGHT);
            }
            let r = style::snap_centred(g, point(b.left() + px(ICON_X), y), 16., 16.);
            symbol(g, r, icon, if chosen { ink } else { style::secondary_text(&p) });
            let x = b.left() + px(LABEL_X);
            style::label_fit(g, x, y, style::Align::Left, text, style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), ink, (end - x).max(px(0.)));
            if s.focused {
                style::frame_rect(g, style::snap(g, b), style::c(p.navigation_base));
            }
            g.agent(olo_kit::agent::Node {
                focused: s.focused,
                role: if selected.is_some() { "Tab" } else { "Button" },
                name: Some(text.into()),
                value: tip.clone().or_else(|| badge.as_ref().map(|(n, _)| n.clone())),
                bounds: b,
                enabled: true,
                clickable: true,
                selected,
                ..Default::default()
            });
        })
        .focusable()
        .tip(hint)
        .on_click(cx.msg(action));
        div().relative().w_full().h(px(ROW)).flex_shrink_0().child(div().absolute().left(-px(m::SPACING)).child(button)).into_element()
    }
}

impl ArmadaApp {
    pub(super) fn mode_header(&self, width: f32, height: f32, alone: bool, cx: &Cx<Self>) -> Element {
        use olo_kit::widgets::{Segment, SegmentedControl, segmented_width};
        let modes = ["Helm", "Project"];
        let room = width - 3. * m::SPACING - 2. * m::CONTROL_HEIGHT - if alone { m::CONTROL_HEIGHT + m::TIGHT } else { 0. };
        let switch = SegmentedControl::new("armada-view", modes, usize::from(!self.helm.active))
            .width(segmented_width(&modes.map(Segment::new)).min(room))
            .enabled(!self.navigation_blocked())
            .on_choose(cx.msg_with(|i: &usize| Msg::Helm(helm::Message::Switch(*i == 0))));
        div().flex().items_center().w_full().h(px(height)).flex_shrink_0()
            .child(self.arrows(cx))
            .child(div().pl(px(m::SPACING)).child(switch))
            .child(div().flex_1())
            .children(alone.then(|| ArrowButton::on("Hide Sidebar").on_click(cx.msg(Msg::Helm(helm::Message::Sidebar(false))))))
            .into_element()
    }

    pub(super) fn project_sections(&self, width: f32, full: bool, menu_width: f32, cx: &Cx<Self>) -> (Element, Option<Element>) {
        let (badges, tips) = self.tab_badges();
        let w = width - 2. * m::SPACING;
        let tab = |tab: MainTab, icon| {
            let i = tab.index();
            Destination { title: LONG_TABS[i], icon, badge: badges[i].clone(), tip: tips[i].clone(), selected: Some(self.tab == tab), action: Msg::SelectTab(i) }.row(w, cx)
        };
        let stack = || div().flex().flex_col().w_full().flex_shrink_0();
        if !full {
            let names = LONG_TABS.iter().zip(&badges).map(|(name, badge)| match badge {
                Some((n, _)) => format!("{} ({n})", tr(name)).into(),
                None => tr(name).into(),
            }).collect();
            let menu = MenuField::new("project-sections", names, self.tab.index()).width(menu_width).name("Project views").on_change(cx.msg_with(|i: &usize| Msg::SelectTab(*i)));
            let alerts = (self.tab != MainTab::TokenPool && badges[MainTab::TokenPool.index()].is_some()).then(|| tab(MainTab::TokenPool, "key"));
            return (menu.into_element(), alerts);
        }
        let top = stack().child(tab(MainTab::Board, "insert-table")).child(tab(MainTab::Pins, "document")).child(tab(MainTab::Activity, "activity")).child(separator());
        let bottom = stack()
            .child(separator())
            .child(div().pl(px(INSET - m::SPACING)).child(StringView::new("Tools").bold(true).height(ROW)))
            .child(tab(MainTab::Vault, "vault"))
            .child(tab(MainTab::Integrations, "integrations"))
            .child(tab(MainTab::TokenPool, "key"))
            .child(tab(MainTab::Screens, "agent-screens"));
        (top.into_element(), Some(bottom.into_element()))
    }
}
