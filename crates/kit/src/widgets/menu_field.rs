//! BMenuField: an optional label and a raised field showing the current
//! choice; a click opens the choices as a menu with the current one over
//! the field (as BeOS and macOS do), and choosing one changes it.
//!
//! Its menu can say something of each choice at its right ([`MenuField::details`]:
//! "3 of 5 running"), and end with commands of its own after a line
//! ([`MenuField::actions`]: "New Project…"), as a BeOS pop-up's menu could
//! hold any item; with no choices it says what there is instead
//! ([`MenuField::empty`]: "No Project"), and opens on its commands alone.
//!
//! Closed, it can carry a count at its right, before its drop-down mark
//! ([`MenuField::mark`]: how many of the choices not shown need the
//! person), drawn as a tab's count is, with a tip of its own.
//!
//! Or several choices ([`MenuField::many`]): the field says those chosen
//! ("Weekly, Weekly Fable", cut short with "…"), and its menu opens under
//! it with what none chosen means first, then each choice checked or not;
//! choosing one turns it on or off. One row however many there are, as
//! long as they come (a Token Pool's quotas: Ben, 2026-11-13, his ran out
//! of the window as a row of check boxes).

use std::rc::Rc;

use olo_interface::{Bounds, ContentMask, Corner, Element, FontWeight, Hsla, IntoElement, Painter, PathBuilder, Pixels, SharedString, WindowCx, point, px};
use olo_kit_base::metrics as m;

use super::control::{Control, control};
use crate::menu::DetailText;
use crate::{Menu, agent, menu, style, theme};

/// Where the controls of a column of labelled ones begin: the widest of
/// `labels` as they're shown, in the language chosen, and the gap after
/// it. Give each of the column's fields this `divider`, so their fields
/// line up whatever the language (a fixed divider lets a longer label
/// push its own field over, out of line with the rest).
pub fn divider_for(labels: &[&str]) -> f32 {
    labels.iter().map(|l| f32::from(style::text_width(crate::words::of_text(l), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil()).fold(0.0, f32::max) + m::LABEL_GAP
}

/// Labelled menu fields set one under another in a form, lined up: each
/// given the divider of the widest of their labels as shown (in the
/// person's language) and the gap after it, so their fields begin on one
/// edge, at least `least` in (the column's own, where other fields under
/// them have one). A form's pop-ups each begun after their own label
/// began at as many places as there were labels ("one edge, after the
/// longest label; the kit's forms to offer": Opus 5.5's look at
/// Preferences, 2026-11-20). Fields without a label are as they were.
pub fn line_up(fields: Vec<MenuField>, least: f32) -> Vec<MenuField> {
    let font = style::ui_font(FontWeight::NORMAL);
    let widest = fields.iter().filter_map(|f| f.label.as_ref()).map(|l| f32::from(style::text_width(l.clone(), style::PLAIN_SIZE, font.clone())).ceil()).fold(0.0, f32::max);
    let divider = (widest + m::LABEL_GAP).max(least);
    fields.into_iter().map(|f| if f.label.is_some() { f.divider(divider) } else { f }).collect()
}

type OnChange = Rc<dyn Fn(&usize, &mut WindowCx)>;
type OnCommand = Rc<dyn Fn(&str, &mut WindowCx)>;

pub struct MenuField {
    id: SharedString,
    label: Option<SharedString>,
    /// What agents (and the settings index) call it when it shows no
    /// label of its own (`name`).
    name: Option<SharedString>,
    quiet: bool,
    divider: Option<f32>,
    /// Its label still in view while its menu is open
    /// ([`MenuField::label_shown_open`]).
    label_open: bool,
    options: Vec<SharedString>,
    selected: usize,
    notify_reselect: bool,
    width: Option<f32>,
    /// What it may come to show that isn't among its options now
    /// (`room_for`).
    room: Vec<SharedString>,
    enabled: bool,
    on_change: Option<OnChange>,
    /// Several chosen ([`MenuField::many`]): which, and what none means.
    many: Option<(Vec<bool>, SharedString)>,
    /// What its menu says at each choice's right ([`MenuField::details`]).
    details: Vec<Option<DetailText>>,
    /// Commands after its choices ([`MenuField::actions`]), and what gets them.
    actions: Option<(Menu, OnCommand)>,
    /// What it says with no choices ([`MenuField::empty`]).
    empty: Option<SharedString>,
    tip: Option<SharedString>,
    /// A count at its right ([`MenuField::mark`]): its figures, its fill, its tip.
    mark: Option<(SharedString, olo_theme::Rgba, SharedString)>,
}

/// What a field of several hands its `on_change` for its first item:
/// none chosen.
pub const NONE_CHOSEN: usize = usize::MAX;

impl MenuField {
    pub fn new(id: impl Into<SharedString>, options: Vec<SharedString>, selected: usize) -> MenuField {
        // (Choices written in the code are in the person's language.)
        let options = if crate::words::current().code == "en" {
            if crate::words::recording() {
                for o in options.iter().filter_map(|o| o.as_static()) {
                    crate::words::note(o);
                }
            }
            options
        } else {
            options.into_iter().map(crate::words::of).collect()
        };
        MenuField {
            id: id.into(),
            label: None,
            name: None,
            quiet: false,
            divider: None,
            label_open: false,
            options,
            selected,
            notify_reselect: false,
            width: None,
            room: Vec::new(),
            enabled: true,
            on_change: None,
            many: None,
            details: Vec::new(),
            actions: None,
            empty: None,
            tip: None,
            mark: None,
        }
    }

    /// Also notify when the displayed fallback is explicitly selected.
    pub fn notify_reselect(mut self, on: bool) -> Self {
        self.notify_reselect = on;
        self
    }

    /// A field of several choices, those `chosen` on (one for each of
    /// `options`), `none` what it says with none (its menu's first item).
    /// `on_change` gets the choice to turn on or off, or [`NONE_CHOSEN`].
    pub fn many(id: impl Into<SharedString>, options: Vec<SharedString>, chosen: Vec<bool>, none: impl Into<SharedString>) -> MenuField {
        MenuField { many: Some((chosen, crate::words::of(none))), ..MenuField::new(id, options, NONE_CHOSEN) }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(crate::words::of(label));
        self
    }

    /// What it's called: its label, else its `name` (an undo step's name,
    /// the settings index's).
    pub fn title(&self) -> Option<SharedString> {
        self.label.clone().or_else(|| self.name.clone())
    }

    /// Its name for agents, with no label shown: a field in a grid, named
    /// by its row and column ("Processors in Power Saver").
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(crate::words::of_name(name));
        self
    }

    /// Its label quiet, as facts' are (a field set among them, its
    /// choice on their values' line with [`Self::divider`]).
    pub fn quiet_label(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Where the field starts after the label (lining fields up), at the
    /// least: a wider label (another language's) pushes it over.
    pub fn divider(mut self, x: f32) -> Self {
        self.divider = Some(x);
        self
    }

    /// Its label stays in view while its menu is open: the field starts
    /// far enough after the label that the menu, which opens with the
    /// chosen item's words on the field's (its check column to their
    /// left), stops short of it. For a lone field, as on Camera's bar;
    /// a form's fields line up by their `divider` instead.
    pub fn label_shown_open(mut self) -> Self {
        self.label_open = true;
        self
    }

    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }

    /// As wide as these would need too: what it may come to show that
    /// isn't among its options yet, so the field (and what's beside it)
    /// stays where it is when it does (Preferences' keyboard profile,
    /// "Mac" till a shortcut is changed, then "Mac (Customized)").
    pub fn room_for(mut self, texts: impl IntoIterator<Item = SharedString>) -> Self {
        self.room.extend(texts);
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    /// Gets the index chosen (`cx.msg_with(|i: &usize| Msg::Chose(*i))`).
    pub fn on_change(mut self, f: impl Fn(&usize, &mut WindowCx) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }

    /// What its menu says at the right of each choice, one for each
    /// (in order; none for a choice with nothing to say): quiet, its
    /// last word in a tone where it has one ("3 of 5 running · 2 need
    /// you"). The field shows the choice alone.
    pub fn details(mut self, details: Vec<Option<DetailText>>) -> Self {
        self.details = details;
        self
    }

    /// Commands its menu ends with, after a line under its choices (a
    /// pop-up of projects' "New Project…", "Rename Project…"): `menu`'s
    /// items, each with its own command (never a bare number: those are
    /// its choices'), which `on_command` gets. Agents read them in the
    /// menu, as they read the choices.
    pub fn actions(mut self, menu: Menu, on_command: impl Fn(&str, &mut WindowCx) + 'static) -> Self {
        self.actions = Some((menu, Rc::new(on_command)));
        self
    }

    /// What it says, dimmed, with no choices ("No Project"); its menu
    /// then holds its [`Self::actions`] alone.
    pub fn empty(mut self, text: impl Into<SharedString>) -> Self {
        self.empty = Some(crate::words::of(text));
        self
    }

    /// A tip, once the pointer rests on it (what its choice stands for,
    /// in more words than fit).
    pub fn tip(mut self, text: impl Into<SharedString>) -> Self {
        self.tip = Some(text.into());
        self
    }

    /// A count on the closed field, at its right before its drop-down
    /// mark: `figures` in a disc of `fill`, as a tab's count is drawn
    /// (`TabView::badges`), `tip` what it counts, in words, its own tip
    /// where the pointer rests on it and what agents read of it (a
    /// project picker's "2 other projects need you"). The choice is cut
    /// short before it, never under it.
    pub fn mark(mut self, figures: impl Into<SharedString>, fill: olo_theme::Rgba, tip: impl Into<SharedString>) -> Self {
        self.mark = Some((figures.into(), fill, tip.into()));
        self
    }
}

/// How wide a [`MenuField::mark`] saying `figures` is, with its gap from the choice.
fn mark_width(figures: &str) -> f32 {
    m::MARK_GAP + style::count_width(figures, super::tabs::TAB_BADGE, super::tabs::TAB_BADGE_FONT_SIZE)
}

impl MenuField {
    /// The width of the label and the widest choice before a width is set.
    pub fn natural_width(&self) -> f32 {
        (self.label_width() + self.choice_width()).ceil()
    }

    fn choice_width(&self) -> f32 {
        let font = style::ui_font(FontWeight::NORMAL);
        let widest = self
            .options
            .iter()
            .chain(self.many.as_ref().map(|(_, none)| none))
            .chain(&self.room)
            .chain(&self.empty)
            .map(|o| f32::from(style::text_width(o.clone(), style::PLAIN_SIZE, font.clone())))
            .fold(0.0, f32::max);
        let marked = self.mark.as_ref().map_or(0.0, |(figures, _, _)| mark_width(figures));
        m::TEXT_INSET + widest + marked + 12.0 + 18.0
    }

    fn label_width(&self) -> f32 {
        // (A divider given is where the field starts at the least: a
        // label wider than it, as a translation can be, pushes the field
        // over rather than being drawn under it.)
        match &self.label {
            Some(l) => {
                let gap = if self.label_open { crate::menu::POPUP_REACH + m::TIGHT } else { m::LABEL_GAP };
                let own = f32::from(style::text_width(l.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil() + gap;
                self.divider.map_or(own, |d| d.max(own))
            }
            None => 0.0,
        }
    }
}

impl IntoElement for MenuField {
    fn into_element(self) -> Element {
        let label_w = self.label_width();
        let width = self.width.unwrap_or_else(|| (label_w + self.choice_width()).ceil());
        let current = match &self.many {
            Some((chosen, none)) => {
                let on: Vec<&str> = self.options.iter().zip(chosen).filter(|(_, c)| **c).map(|(o, _)| o.as_ref()).collect();
                if on.is_empty() { none.clone() } else { SharedString::from(on.join(", ")) }
            }
            None => self.options.get(self.selected).cloned().or_else(|| self.empty.clone()).unwrap_or_default(),
        };
        // (Its empty text dimmed, as a field's hint is: no choice is shown.)
        let unchosen = self.many.is_none() && self.options.get(self.selected).is_none() && self.empty.is_some();
        let (details, actions, tip) = (self.details.clone(), self.actions.clone(), self.tip.clone());
        let many = self.many.clone();
        let label = self.label.clone();
        let name = self.label.clone().map(|l| SharedString::from(l.trim_end_matches(':').to_string())).or_else(|| self.name.clone()).unwrap_or_default();
        let (options, selected, on_change) = (self.options.clone(), self.selected, self.on_change.clone());
        let notify_reselect = self.notify_reselect;
        let id = self.id.clone();
        let shown = current.clone();
        let quiet = self.quiet;
        let mark = self.mark.clone();
        let field = control(self.id.clone(), width, m::CONTROL_HEIGHT, move |g, r, s| {
            let p = theme::palette();
            let color = if s.enabled { style::c(p.panel_text) } else { style::disabled_text(&p) };
            let label_color = if quiet || !s.enabled { style::disabled_text(&p) } else { color };
            let value_color = if unchosen { style::disabled_text(&p) } else { color };
            let named = label.as_ref().map(|l| style::label(g, r.left(), r.center().y, style::Align::Left, l.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), label_color));
            let field = field_bounds(r, label_w);
            let inside = paint_field(g, field, color, &p, s.enabled);
            // (Cut short with "…" when the field is narrower than its
            // choice: it's no wider than what it's in.)
            // (Its words inset from its frame's edge as that's drawn, on
            // its device pixel, as a text field's are from its box's: from
            // where the edge would be between pixels, they stood a pixel
            // left of a text field's under them at 1.25× and 1.75×.)
            let left = style::snap_coord(g, inside.left()) + px(m::TEXT_INSET);
            let mut room = inside.right() - left;
            // (Its count, at the right of where the choice goes; the choice
            // cut short before it.)
            if let Some((figures, fill, tip)) = &mark {
                let (size, font_size) = (super::tabs::TAB_BADGE, super::tabs::TAB_BADGE_FONT_SIZE);
                let x = inside.right() - px(style::count_width(figures, size, font_size));
                let disc = g.with_element_opacity((!s.enabled).then_some(olo_interface::DISABLED_OPACITY), |g| {
                    style::count(g, x, field.center().y, figures, size, font_size, style::c(*fill), style::ink_on(*fill), (field.top(), field.bottom()))
                });
                crate::cut::note(g, tip.clone(), disc);
                g.agent(agent::Node { role: "Status", name: Some(tip.clone()), value: Some(figures.clone()), bounds: disc, enabled: true, ..Default::default() });
                room = disc.left() - px(m::MARK_GAP) - left;
            }
            let value = g.with_content_mask(Some(ContentMask { bounds: inside }), |g| {
                style::label_fit(g, left, field.center().y, style::Align::Left, shown.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), value_color, room)
            });
            // With the keyboard: its label underlined (the choice, when
            // it has none).
            if s.focused {
                super::buttons::focus_underline(g, named.unwrap_or(value), &p);
            }
        })
        .look((&self.label, &current, quiet, label_w.to_bits(), unchosen, &self.mark))
        .shrinks()
        .focusable()
        .agent_value("ComboBox", name, current)
        .on_click(move |_, cx| {
            let field = field_bounds(cx.listener_bounds(), label_w);
            // Several: under the field, none first, then each to turn on
            // or off.
            if let Some((chosen, none)) = &many {
                let mut menu = Menu::new(id.to_string()).item(none.to_string(), "none").checked(!chosen.contains(&true)).separator();
                for (i, o) in options.iter().enumerate() {
                    menu = menu.item(o.to_string(), i.to_string()).checked(chosen.get(i).copied().unwrap_or(false));
                }
                let on_change = on_change.clone();
                menu::popup(cx, menu, field, Corner::BottomLeft, move |command, cx| {
                    let i = if command == "none" { NONE_CHOSEN } else { command.parse::<usize>().unwrap_or(NONE_CHOSEN) };
                    if let Some(f) = &on_change {
                        f(&i, cx);
                    }
                });
                return;
            }
            // Opened from the click: the choices, the current one over
            // the field, each with what it says at its right; then its
            // commands after a line.
            let mut menu = Menu::new(id.to_string());
            for (i, o) in options.iter().enumerate() {
                menu = menu.item(o.to_string(), i.to_string()).checked(i == selected);
                if let Some(Some(detail)) = details.get(i) {
                    menu = match &detail.status {
                        Some((status, tone)) => menu.detail_status(detail.prefix.clone(), status.clone(), *tone),
                        None => menu.detail(detail.prefix.clone()),
                    };
                }
            }
            if let Some((extra, _)) = &actions {
                if !options.is_empty() {
                    menu = menu.separator();
                }
                menu.items.extend(extra.items.iter().cloned());
            }
            let on_change = on_change.clone();
            let on_command = actions.as_ref().map(|(_, f)| f.clone());
            menu::popup_over(cx, menu, field, selected.min(options.len().saturating_sub(1)), move |command, cx| match command.parse::<usize>() {
                Ok(i) => {
                    if let Some(f) = &on_change
                        && (i != selected || notify_reselect)
                    {
                        f(&i, cx);
                    }
                }
                Err(_) => {
                    if let Some(f) = &on_command {
                        f(command, cx);
                    }
                }
            });
        });
        let field = enable_field(field, self.enabled);
        match tip {
            Some(tip) => field.tip(tip).into_element(),
            None => field.into_element(),
        }
    }
}

/// In a dark look the field draws its own disabled face and ink. Only
/// light looks fade the raised field as a whole.
pub(super) fn enable_field(field: Control, enabled: bool) -> Control {
    let field = field.enabled(enabled);
    if !enabled && super::buttons::dims_itself() { field.unfaded() } else { field }
}

/// A pop-up field's look, filling `field`, with the drop-down
/// mark at its right in `ink`. Returns where its choice goes (left of the
/// mark). A menu field's, and a tool bar's pickers'.
pub(super) fn paint_field(g: &mut Painter, field: Bounds<Pixels>, ink: Hsla, p: &olo_theme::Palette, enabled: bool) -> Bounds<Pixels> {
    if enabled {
        let base = p.menu_background;
        let inner = style::inset(g, field, 1.0);
        style::vgradient(g, inner, style::tint(base, 0.82), style::shade(p, base, 1.05));
        style::frame_rect(g, field, style::shade(p, p.panel_background, 1.55));
        style::bevel(g, inner, style::c(p.shine), style::shade(p, base, 1.2));
    } else {
        super::buttons::disabled_face(g, field, p, p.button_face(false, false).border);
    }
    let ax = field.right() - px(11.0);
    let ay = px(f32::from(field.center().y).round());
    let mut path = PathBuilder::fill();
    path.move_to(point(ax - px(4.0), ay - px(2.0)));
    path.line_to(point(ax + px(4.0), ay - px(2.0)));
    path.line_to(point(ax, ay + px(2.5)));
    path.close();
    if let Ok(path) = path.build() {
        g.paint_path(path, ink);
    }
    Bounds::from_corners(field.origin, point(field.right() - px(15.0 + m::TIGHT), field.bottom()))
}

fn field_bounds(r: Bounds<Pixels>, label_w: f32) -> Bounds<Pixels> {
    Bounds::from_corners(point(r.left() + px(label_w), r.top()), r.bottom_right())
}
