//! Deskbar: its live widgets (`olo_protocol::deskbar`; Ben, 2026-11-07:
//! "add a preferences app for the deskbar and in it support
//! configuring/adding live performance widgets into it e.g. cpu, gpu,
//! disk, network monitors etc. -- it should all be very customizable in
//! terms of where they appear on the deskbar, how they look, how often
//! they update, exactly what to show and so on"). The widgets in their
//! order beside the chosen one's settings: what it measures and which
//! (a GPU, a disk, an interface, a sensor), its own name, where, its
//! look and size, its words, how often it's read, how far back its graph
//! looks, its colour; an app's widget (Weather's: `olo_protocol::glance`),
//! its kind's options, where and how big. Each change shows in the
//! Deskbar at once.

use std::sync::{Arc, Mutex};

use olo_kit::{
    Child, Cx, InteractiveElement as _, ParentElement as _, SharedString, Styled as _, WindowCx, div, metrics as m,
    palette::Hue,
    px,
    search::{SearchEvent, SearchField, search_field},
    widgets::{Button, Column, ColumnListView, ListModel, MenuField, SCROLL_BAR, StringView, TabView, button_width, list_height},
    words,
};
use olo_protocol::deskbar::Spot;
use olo_protocol::{
    deskbar::{Look, Measure, Place, PoolView, Size, Widget},
    pool,
};
use olo_system::meters::{self, Sources};

use crate::{PanelView, form::Ui, panel};

pub struct State {
    list: ListModel,
    pub(super) widgets: bool,
    chosen: Option<Choice>,
    pub(super) search: Child<SearchField>,
    /// What there is to measure, read off the UI thread as the panel
    /// opens.
    sources: Arc<Mutex<Option<Sources>>>,
    /// Mail's accounts, for its widget's Account menu (read as the panel
    /// opens, off the UI thread).
    mail_accounts: MailAccounts,
    /// The kind Add adds.
    add: Option<Measure>,
}

/// The mail accounts set up, for Mail's widget's Account menu: each
/// one's id and how it's said (its address; with its provider where two
/// share one).
type MailAccounts = Arc<Mutex<Vec<(String, String)>>>;

/// The accounts as the menu says them. Blocking (reading them may ask
/// the keyring): the panel's worker's.
fn mail_accounts(accounts: Vec<olo_mail::Account>) -> Vec<(String, String)> {
    accounts
        .iter()
        .map(|a| {
            let shared = accounts.iter().filter(|b| b.address.eq_ignore_ascii_case(&a.address)).count() > 1;
            (a.id(), if shared { format!("{} ({})", a.address, a.provider.name()) } else { a.address.clone() })
        })
        .collect()
}

impl State {
    pub fn new(cx: &mut Cx<PanelView>) -> State {
        let sources = Arc::new(Mutex::new(None));
        let accounts: MailAccounts = Arc::default();
        let (found, mail, proxy) = (sources.clone(), accounts.clone(), olo_kit::proxy());
        std::thread::spawn(move || {
            *found.lock().unwrap_or_else(|e| e.into_inner()) = Some(meters::sources());
            // (The person's accounts: never in a test, nor the lint, nor
            // Mail's demo, where reading them reaches the keyring and moves
            // old ones: the panel's own, set up for it then.)
            let listed = if cfg!(test) {
                Vec::new()
            } else if std::env::var("OLO_MAIL_DEMO").is_ok_and(|v| v == "1") {
                olo_mail::demo::accounts()
            } else {
                olo_mail::accounts()
            };
            *mail.lock().unwrap_or_else(|e| e.into_inner()) = mail_accounts(listed);
            proxy.send(crate::Msg::Redraw);
        });
        let search = search_field(cx, "Find a widget…");
        let list = ListModel::new(false);
        let results = list.clone();
        cx.subscribe(&search, move |_, event: &SearchEvent, cx| match event {
            SearchEvent::Changed => {
                results.scroll().set_offset(cx, olo_kit::point(px(0.), px(0.)));
                cx.notify();
            }
            SearchEvent::Entered => results.focus(cx),
        });
        State { list, search, widgets: false, chosen: None, sources, mail_accounts: accounts, add: Some(Measure::Cpu { cores: false }) }
    }
}

/// For the lint: what there is to measure made up (`sources`, as long as
/// real machines' and pools' come), Mail's accounts the demo's, and
/// widget `chosen` chosen, its editor showing.
#[cfg(test)]
pub fn for_lint(st: &mut State, sources: Sources, chosen: Option<u32>) {
    // (New ones: the real machine's, read as the panel opened, go to the
    // old.)
    st.sources = Arc::new(Mutex::new(Some(sources)));
    st.mail_accounts = Arc::new(Mutex::new(mail_accounts(olo_mail::demo::accounts())));
    st.widgets = true;
    st.chosen = Some(chosen.map_or(Choice::Background, Choice::Widget));
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::Deskbar(st) => Some(st),
        _ => None,
    }
}

/// The choices a widget's interval and span are made from.
const EVERY: [(u32, &str); 8] =
    [(250, "¼ second"), (500, "½ second"), (1000, "1 second"), (2000, "2 seconds"), (5000, "5 seconds"), (10_000, "10 seconds"), (30_000, "30 seconds"), (60_000, "1 minute")];
const SPANS: [(u32, &str); 7] = [(30, "30 seconds"), (60, "1 minute"), (120, "2 minutes"), (300, "5 minutes"), (600, "10 minutes"), (1800, "30 minutes"), (3600, "1 hour")];

fn pager_place(place: Place, spot: Spot) -> &'static str {
    match (place, spot.is_bottom()) {
        (Place::Top, true) => "Above the Tray",
        (Place::Foot, true) => "At the Top",
        _ => place.name(),
    }
}

fn can_share(widgets: &[Widget], i: usize) -> bool {
    let w = &widgets[i];
    !w.takes_row() && w.place != Place::Tray && widgets[..i].iter().rev().find(|o| o.place == w.place).is_some_and(|o| !o.takes_row())
}

fn measures(ui: &Ui, current: Option<&Widget>) -> Vec<Measure> {
    let bar = &ui.s.deskbar;
    let pager = !bar.pagers_omitted.0 && (!bar.spot().is_row() || current.is_some_and(Widget::is_pager));
    Measure::kinds().into_iter().filter(|m| pager || !matches!(m, Measure::WorkspacePager)).collect()
}

const BACKGROUND: &str = "Background Applications";
const DIVIDER: f32 = 112.0;
// Menus shrink to the width of the inspector, even when the list's
// buttons take more room in translation.
const EDITOR_WIDTH: f32 = 324.;

/// Background Applications has a fixed place on each edge. Keep its
/// existing setting so a saved Running choice adds the widget just once.
fn kinds(regular: &[Measure], include_background: bool) -> Vec<SharedString> {
    let mut names: Vec<_> = regular.iter().map(|k| SharedString::from(k.kind_name())).collect();
    if include_background {
        names.push(BACKGROUND.into());
    }
    names
}

fn select_widget(list: &ListModel, at: usize, cx: &mut WindowCx) {
    list.state_mut().select(at);
    let list = list.clone();
    cx.on_next_frame(move |cx| list.reveal(cx, at));
}

fn widget_kind(ui: &mut Ui, current: Option<&Widget>) {
    let id = current.map(|w| w.id);
    let regular = measures(ui, current);
    let n = regular.len();
    let now = current.map_or(regular.len(), |w| regular.iter().position(|k| k.same_kind(&w.measure)).unwrap_or(0));
    let new_id = ui.s.deskbar.next_id();
    let choices = kinds(&regular, !ui.s.deskbar.running_group || current.is_none());
    let change = ui.edit(move |s, i: usize| {
        let d = &mut s.deskbar;
        let kind = regular.get(i).cloned();
        match (id, kind) {
            (Some(id), Some(k)) => {
                if let Some(w) = d.get_mut(id)
                    && !k.same_kind(&w.measure)
                {
                    w.hue = (!k.is_divider()).then(|| k.hue());
                    w.measure = k;
                    if matches!(w.measure, Measure::WorkspacePager) {
                        w.place = Place::Top;
                        w.beside = false;
                    }
                }
            }
            (Some(id), None) if !d.running_group => {
                if let Some(at) = d.widgets.iter().position(|w| w.id == id) {
                    d.widgets.remove(at);
                    d.running_group = true;
                }
            }
            (None, Some(k)) if d.running_group => {
                d.running_group = false;
                d.widgets.push(Widget::new(d.next_id(), k));
            }
            _ => {}
        }
    });
    ui.add(MenuField::new("widget-kind", choices, now).label("Shows:").divider(DIVIDER).width(EDITOR_WIDTH).on_change(ui.on_view(move |v, i, cx| {
        change(i, cx);
        if let Some(st) = state_of(v) {
            st.chosen = Some(if *i == n { Choice::Background } else { Choice::Widget(id.unwrap_or(new_id)) });
            st.search.update(cx, |s, cx| s.choose("", cx));
        }
        cx.notify();
    })));
}

fn background_editor(ui: &mut Ui) {
    ui.ruled_section(BACKGROUND, |ui| {
        widget_kind(ui, None);
        let row = ui.s.deskbar.spot().is_row();
        let place = if row { "Beside the tray" } else { "Below the workspaces" };
        ui.add(div().flex().flex_row().items_center().child(div().w(px(DIVIDER)).child(StringView::new("Where:"))).child(div().flex_1().min_w_0().child(StringView::new(place).wrap(true))));
        ui.note(if row {
            "Background lists running apps with no open windows. Choose an app from the menu to open a window. Removing this widget leaves the apps running."
        } else {
            "Background lists running apps with no open windows. Click an app to open a window. Removing this widget leaves the apps running."
        });
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Widget(u32),
    Background,
}

impl Choice {
    fn index(self, widgets: &[Widget]) -> Option<usize> {
        widgets.iter().position(|w| self == Self::Widget(w.id))
    }
}

impl State {
    pub fn tab_name(&self) -> &'static str {
        if self.widgets { "Widgets" } else { "Layout" }
    }

    pub fn show_tab(&mut self, name: &str) {
        if name.eq_ignore_ascii_case("Widgets") || name.eq_ignore_ascii_case("Layout") {
            self.widgets = name.eq_ignore_ascii_case("Widgets");
        }
    }
}

pub fn ui(ui: &mut Ui, st: &mut State, pool: bool) {
    ui.small_notes(true);
    if pool {
        ui.action_row(
            "Deskbar widgets",
            Button::new("Layout…").on_click(|_, _| {
                crate::prefs().handle_args(&["deskbar".into(), "--tab".into(), "Layout".into()]);
            }),
        );
        widgets(ui, st);
        return;
    }
    let items = ui.collect(|ui| {
        if st.widgets {
            widgets(ui, st);
        } else {
            layout(ui);
        }
    });
    let tabs = TabView::new("deskbar-tabs", vec!["Layout".into(), "Widgets".into()], usize::from(st.widgets)).on_select(ui.on_view(|v, i: &usize, cx| {
        if let Some(st) = state_of(v) {
            st.widgets = *i == 1;
        }
        cx.notify();
    }));
    crate::windows::tabbed(ui, tabs, items, ui.width());
}

fn layout(ui: &mut Ui) {
    let spot = ui.s.deskbar.spot();
    ui.ruled_section("Position", |ui| {
        let choices: Vec<_> = Spot::ALL.iter().map(|&s| (s, s.name())).collect();
        ui.choose("deskbar-place", &choices, &spot, |f| f.label("Deskbar:").width(EDITOR_WIDTH), |s, v| s.deskbar.place = Some(v));
        ui.note("In a corner, windows stop beside it. Along the top or the bottom, it keeps that edge from windows.");
        if !spot.can_fold() {
            ui.note("Deskbar folds only at the top right, where it covers no window.");
        }
    });
    ui.ruled_section("Applications", |ui| {
        ui.check("Show a red dot for unread items", ui.s.deskbar.unread_dots, |s, v| s.deskbar.unread_dots = v);
        ui.check("Collapse apps on other workspaces", ui.s.deskbar.others_collapsed, |s, v| s.deskbar.others_collapsed = v);
    });
}

fn widgets(ui: &mut Ui, st: &mut State) {
    let d = &ui.s.deskbar;
    let sources = st.sources.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    let mail = st.mail_accounts.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let query = st.search.read(ui.cx).text(ui.cx).trim().to_lowercase();
    let mut rows = Vec::new();
    for w in &d.widgets {
        let kind = words::tr(w.measure.kind_name());
        let name = w.own_name().unwrap_or(kind);
        let position = words::tr(match (w.place, w.is_pager() && d.spot().is_bottom()) {
            (Place::Top, false) | (Place::Foot, true) => "At the Top",
            (Place::Foot, false) | (Place::Top, true) => "At the Bottom",
            (Place::Tray, _) => "In the Tray",
        });
        if query.is_empty() || [name, kind, position, words::tr(w.place.name())].iter().any(|s| s.to_lowercase().contains(&query)) {
            rows.push((Choice::Widget(w.id), SharedString::new(name.to_owned()), position));
        }
    }
    if d.running_group {
        let place = if d.spot().is_row() { "In the Tray" } else { "Workspaces" };
        if query.is_empty() || [BACKGROUND, place].iter().any(|label| words::tr(label).to_lowercase().contains(&query)) {
            rows.push((Choice::Background, words::of(BACKGROUND), words::tr(place)));
        }
    }
    // Keep the widget's identity across moves and edits from another
    // window. A row number belongs only to the filtered list on screen.
    let ids: Vec<_> = rows.iter().map(|r| r.0).collect();
    let selected = st.chosen.and_then(|id| ids.iter().position(|k| *k == id)).unwrap_or(0);
    let chosen = ids.get(selected).copied();
    if chosen.is_some() {
        if st.list.selected_row() != Some(selected) {
            select_widget(&st.list, selected, ui.cx);
        }
    } else {
        st.list.state_mut().selected.clear();
    }
    let down = button_width("Move Down", false).max(button_width("Add", false));
    let up = button_width("Move Up", false);
    let width = (button_width("Remove", false) + up + down + 2. * m::TIGHT).max(284.);
    let left = ui.collect(|ui| {
        ui.add(div().child(&st.search).on_window_key_down(ui.on_view(|v, e: &olo_kit::KeyDownEvent, cx| {
            let k = &e.keystroke;
            if k.key == "f" && (k.modifiers.platform || k.modifiers.control) && !k.modifiers.alt {
                if let Some(st) = state_of(v) {
                    st.search.update(cx, |s, cx| s.focus(cx));
                }
                cx.stop_propagation();
            }
        })));
        let columns = vec![Column::new("Widget", width - SCROLL_BAR - list_height(0, 0., false) - 108.).no_sort(), Column::new("Position", 108.).no_sort()];
        let list = ColumnListView::new(ui.cx, "deskbar-widgets", &st.list, columns, rows.len(), move |_: &PanelView, cell, g| {
            let (_, name, position) = &rows[cell.row];
            if cell.column == 0 {
                cell.text(g, name.clone());
            } else {
                let ink = if cell.selected { cell.text_color } else { olo_kit::style::secondary_text(&olo_kit::theme::palette()) };
                cell.text_with(g, *position, olo_kit::style::ui_font(olo_kit::FontWeight::NORMAL), ink);
            }
        })
        .row_height(30.)
        .empty_text(if query.is_empty() { "No widgets: add one below." } else { "No matching widgets" })
        .on_select(ui.on_view(move |v, _: &(), cx| {
            if let Some(st) = state_of(v) {
                st.chosen = st.list.selected_row().and_then(|i| ids.get(i).copied());
            }
            cx.notify();
        }));
        ui.add(div().h(px(list_height(6, 30., true))).child(list));
        let regular = measures(ui, None);
        let choices = kinds(&regular, true);
        let at = st.add.as_ref().map_or(regular.len(), |kind| regular.iter().position(|k| k.same_kind(kind)).unwrap_or(0));
        let adding = regular.get(at).cloned();
        let enabled = adding.is_some() || !d.running_group;
        let pick = ui.on_view(move |v, i: &usize, cx| {
            if let Some(st) = state_of(v) {
                st.add = regular.get(*i).cloned();
            }
            cx.notify();
        });
        let add = ui.on_click_view(move |v, cx| {
            let Some(st) = state_of(v) else { return };
            crate::prefs().edit_as("", "Add", |s| {
                let bar = &mut s.deskbar;
                st.chosen = Some(if let Some(kind) = adding.clone() {
                    let at = chosen.and_then(|c| c.index(&bar.widgets)).map_or(bar.widgets.len(), |i| i + 1);
                    let id = bar.next_id();
                    bar.widgets.insert(at, Widget::new(id, kind));
                    Choice::Widget(id)
                } else {
                    bar.running_group = true;
                    Choice::Background
                });
            });
            st.search.update(cx, |s, cx| s.choose("", cx));
            cx.notify();
        });
        ui.add(
            div()
                .flex()
                .flex_row()
                .gap(px(m::TIGHT))
                .child(div().flex_1().min_w_0().child(MenuField::new("deskbar-add-kind", choices, at).name("Widget").width(width - down - m::TIGHT).on_change(pick)))
                .child(Button::new("Add").min_width(down).enabled(enabled).on_click(add)),
        );
        let remove = ui.edit_click(move |s| {
            if chosen == Some(Choice::Background) {
                s.deskbar.running_group = false;
            } else if let Some(i) = chosen.and_then(|c| c.index(&s.deskbar.widgets)) {
                s.deskbar.widgets.remove(i);
            }
        });
        // Keep the order visible while moving. The previous or next
        // widget in a filtered view might be several places away.
        let move_button = |label: &'static str, step: isize| {
            let can_move = move |widgets: &[Widget]| {
                let i = chosen?.index(widgets)?;
                let j = i.checked_add_signed(step)?;
                (j < widgets.len()).then_some((i, j))
            };
            let enabled = query.is_empty() && can_move(&d.widgets).is_some();
            Button::new(label).min_width(if step > 0 { down } else { up }).enabled(enabled).on_click(ui.edit_click(move |s| {
                if let Some((i, j)) = can_move(&s.deskbar.widgets) {
                    s.deskbar.widgets.swap(i, j);
                }
            }))
        };
        ui.add(
            div()
                .flex()
                .flex_row()
                .gap(px(m::TIGHT))
                .child(Button::new("Remove").min_width(width - up - down - 2. * m::TIGHT).enabled(chosen.is_some()).on_click(remove))
                .child(move_button("Move Up", -1))
                .child(move_button("Move Down", 1)),
        );
        ui.add(div().flex().pt(px(m::STACK)).child(Button::new("Reset Widgets…").enabled(!d.widgets.is_empty() || d.running_group).on_click(|_, cx| {
            olo_kit::widgets::open_alert(cx, "Deskbar", "warning", "Remove all widgets from Deskbar?", &["Cancel", "Remove All"], |reply, _| {
                if *reply == Some(1) {
                    crate::prefs().edit_as("", "Reset Widgets…", |s| {
                        s.deskbar.widgets.clear();
                        s.deskbar.running_group = false;
                    });
                }
            });
        })));
    });
    let right = ui.collect(|ui| match chosen {
        Some(Choice::Background) => background_editor(ui),
        Some(Choice::Widget(id)) => {
            if let Some(i) = d.widgets.iter().position(|w| w.id == id) {
                editor(ui, &d.widgets[i], can_share(&d.widgets, i), &sources, &mail);
            }
        }
        None => ui.note("Choose a widget to change it, or add one."),
    });
    let left = div().relative().w(px(width)).flex_shrink_0().flex().flex_col().gap(px(m::STACK)).child(crate::security::section_group("Widgets")).children(left);
    let right = div().flex_1().min_w_0().flex().flex_col().gap(px(m::SECTION)).children(right);
    let rule = olo_kit::canvas(|g, b| {
        olo_kit::style::vline(g, b.left(), b.top(), b.bottom(), olo_kit::style::c(olo_kit::theme::palette().control_border));
    })
    .w(px(1.));
    ui.add(div().flex().flex_row().gap(px(m::SPACING)).child(left).child(rule).child(right));
}

/// The chosen widget's settings, each changing it (by id) at once
/// (`after` one in its place: it can share that one's row).
fn editor(ui: &mut Ui, w: &Widget, after: bool, sources: &Sources, mail: &[(String, String)]) {
    let id = w.id;
    // A change to the widget `id`, whatever its place in the list now.
    fn change(id: u32, f: impl Fn(&mut Widget) + 'static) -> impl Fn(&mut olo_protocol::Settings) + 'static {
        move |s| {
            if let Some(w) = s.deskbar.get_mut(id) {
                f(w);
            }
        }
    }
    ui.ruled_section(w.measure.kind_name(), |ui| {
        widget_kind(ui, Some(w));
        measure_options(ui, w, sources, mail, DIVIDER);
    });
    ui.ruled_section("Placement", |ui| {
        if w.is_pager() {
            let spot = ui.s.deskbar.spot();
            if spot.is_row() {
                ui.note("The workspace pager appears when Deskbar is in a corner.");
                return;
            }
            ui.choose(
                "widget-place",
                &[Place::Top, Place::Foot].map(|p| (p, pager_place(p, spot))),
                &w.place,
                |f| f.label("Where:").divider(DIVIDER).width(EDITOR_WIDTH),
                move |s, v| change(id, move |w| w.place = v)(s),
            );
            ui.note("Click a workspace to switch to it. Drag a window to another workspace to move it.");
            return;
        }
        // Its own name (Ben, 2026-11-14: "let me provide a custom name for
        // the widget if i want to override/customize the name"), its name
        // by what it measures as the hint; emptied, that again.
        let field_id = format!("widget-name-{id}");
        let field = ui.field(
            &field_id,
            w.name.as_deref().unwrap_or(""),
            |f| f.name("Widget name"),
            move |s, v| {
                let v = v.trim().to_owned();
                change(id, move |w| w.name = (!v.is_empty()).then(|| v.clone()))(s)
            },
        );
        let label = w.default_label();
        let hint = words::lookup(&label).unwrap_or(&label).to_owned();
        field.update(ui.cx, move |f, cx| f.set_hint(hint, cx));
        let name = ui.control_of(&field_id).label("Name:").divider(DIVIDER);
        ui.add(name);
        ui.choose("widget-place", &Place::ALL.map(|p| (p, p.name())), &w.place, |f| f.label("Where:").divider(DIVIDER).width(EDITOR_WIDTH), move |s, v| change(id, move |w| w.place = v)(s));
        // A divider: where, how much room, and its colour.
        if w.measure.is_divider() {
            ui.choose(
                "widget-size",
                &[(Size::Small, "A little room"), (Size::Medium, "Some room"), (Size::Large, "A lot of room")],
                &w.size,
                |f| f.label("Room:").divider(DIVIDER).width(EDITOR_WIDTH),
                move |s, v| change(id, move |w| w.size = v)(s),
            );
            let mut hues: Vec<(Option<Hue>, &str)> = vec![(None, "The look's own")];
            hues.extend(Hue::ALL.iter().map(|h| (Some(*h), h.name())));
            ui.choose("widget-hue", &hues, &w.hue, |f| f.label("Colour:").divider(DIVIDER).width(EDITOR_WIDTH), move |s, v| change(id, move |w| w.hue = v)(s));
            ui.note(if w.place == Place::Tray {
                "A divider shows among the widgets, not in the tray: choose where."
            } else {
                "Named, it's a heading: its name at the left, the line going on from it."
            });
            return;
        }
        // (An app's widget looks as its app made it: where and how big.)
        let app = matches!(w.measure, Measure::App { .. });
        if !app {
            ui.choose("widget-look", &Look::ALL.map(|l| (l, l.name())), &w.look, |f| f.label("Look:").divider(DIVIDER).width(EDITOR_WIDTH), move |s, v| change(id, move |w| w.look = v)(s));
        }
        let in_tray = w.place == Place::Tray;
        ui.enabled_if(!in_tray, |ui| {
            ui.choose("widget-size", &Size::ALL.map(|z| (z, z.name())), &w.size, |f| f.label("Size:").divider(DIVIDER).width(EDITOR_WIDTH), move |s, v| change(id, move |w| w.size = v)(s));
            if !app {
                ui.row(|ui| {
                    ui.check("Show its name", w.label, move |s, v| change(id, move |w| w.label = v)(s));
                    ui.check("Show its value", w.value, move |s, v| change(id, move |w| w.value = v)(s));
                });
            }
        });
        // (Side by side, each small: its name over its drawing.)
        ui.enabled_if(!in_tray && after, |ui| {
            ui.check("Beside the widget before it", after && w.beside, move |s, v| change(id, move |w| w.beside = v)(s));
        });
        if in_tray {
            ui.note("In the tray it's an icon's size; its name and value are in its tip.");
        }
        if app {
            if !in_tray && matches!(&w.measure, Measure::App {app,..} if app == "weather") {
                ui.note("Small: one line. Medium and Large: all it shows, Large's sky bigger.");
            }
            return;
        }
        ui.choose("widget-every", &EVERY, &w.every_ms, |f| f.label("Update every:").divider(DIVIDER).width(EDITOR_WIDTH), move |s, v| change(id, move |w| w.every_ms = v)(s));
        if w.look == Look::Graph {
            ui.choose("widget-span", &SPANS, &w.span_s, |f| f.label("Graph shows:").divider(DIVIDER).width(EDITOR_WIDTH), move |s, v| change(id, move |w| w.span_s = v)(s));
        }
        let mut hues: Vec<(Option<Hue>, &str)> = vec![(None, "Accent")];
        hues.extend(Hue::ALL.iter().map(|h| (Some(*h), h.name())));
        // (A Token Pool heatmap's cells are coloured by how used each
        // quota is, green to red: no colour of its own.)
        let by_use = w.look == Look::Heatmap && matches!(w.measure, Measure::Pool { .. });
        if !by_use {
            ui.choose("widget-hue", &hues, &w.hue, |f| f.label("Colour:").divider(DIVIDER).width(EDITOR_WIDTH), move |s, v| change(id, move |w| w.hue = v)(s));
        } else {
            ui.note("Coloured by use: green unused, red used up.");
        }
    });
}

/// The options of what `w` measures: which core, GPU, disk, volume,
/// interface or sensor, and which of its series.
fn measure_options(ui: &mut Ui, w: &Widget, sources: &Sources, mail: &[(String, String)], divider: f32) {
    let id = w.id;
    let set = move |f: Box<dyn Fn(&mut Measure)>| {
        move |s: &mut olo_protocol::Settings| {
            if let Some(w) = s.deskbar.get_mut(id) {
                f(&mut w.measure);
            }
        }
    };
    // A menu of `list`'s (key, name), with `none` first as None.
    let pick = |ui: &mut Ui, mid: &str, label: &'static str, none: Option<&str>, list: &[(String, String)], now: &Option<String>, f: fn(&mut Measure, Option<String>)| {
        let mut choices: Vec<(Option<String>, &str)> = Vec::new();
        if let Some(n) = none {
            choices.push((None, n));
        }
        choices.extend(list.iter().map(|(k, n)| (Some(k.clone()), n.as_str())));
        ui.choose(
            mid,
            &choices,
            now,
            |m| m.label(label).divider(divider).width(EDITOR_WIDTH),
            move |s, v| {
                if let Some(w) = s.deskbar.get_mut(id) {
                    f(&mut w.measure, v);
                }
            },
        );
    };
    match &w.measure {
        Measure::Cpu { cores } => ui.check(olo_kit::tr!("Each core ({})", sources.cores), *cores, move |s, v| set(Box::new(move |m| *m = Measure::Cpu { cores: v }))(s)),
        Measure::Memory { swap } => ui.check("Swap too", *swap, move |s, v| set(Box::new(move |m| *m = Measure::Memory { swap: v }))(s)),
        Measure::Gpu { pci } => pick(ui, "widget-gpu", "GPU:", Some("The one it started on"), &sources.gpus, pci, |m, v| *m = Measure::Gpu { pci: v }),
        Measure::Disk { device, read, write } => {
            pick(ui, "widget-disk", "Disk:", Some("Every disk"), &sources.disks, device, |m, v| {
                if let Measure::Disk { device, .. } = m {
                    *device = v;
                }
            });
            let (r, wr) = (*read, *write);
            ui.check("Reads", r, move |s, v| {
                set(Box::new(move |m| {
                    if let Measure::Disk { read, .. } = m {
                        *read = v
                    }
                }))(s)
            });
            ui.check("Writes", wr, move |s, v| {
                set(Box::new(move |m| {
                    if let Measure::Disk { write, .. } = m {
                        *write = v
                    }
                }))(s)
            });
        }
        Measure::Space { mount } => {
            let now = Some(mount.clone());
            pick(ui, "widget-volume", "Volume:", None, &sources.volumes, &now, |m, v| *m = Measure::Space { mount: v.unwrap_or_else(|| "/".into()) });
        }
        Measure::Network { interface, down, up } => {
            pick(ui, "widget-interface", "Interface:", Some("Every interface"), &sources.interfaces, interface, |m, v| {
                if let Measure::Network { interface, .. } = m {
                    *interface = v;
                }
            });
            let (d, u) = (*down, *up);
            ui.check("Down (received)", d, move |s, v| {
                set(Box::new(move |m| {
                    if let Measure::Network { down, .. } = m {
                        *down = v
                    }
                }))(s)
            });
            ui.check("Up (sent)", u, move |s, v| {
                set(Box::new(move |m| {
                    if let Measure::Network { up, .. } = m {
                        *up = v
                    }
                }))(s)
            });
        }
        Measure::Temperature { sensor } => pick(ui, "widget-sensor", "Sensor:", Some("The processor"), &sources.sensors, sensor, |m, v| *m = Measure::Temperature { sensor: v }),
        Measure::Power => ui.note(if sources.battery { "What it draws from the battery; on power, it says so." } else { "This computer has no battery." }),
        Measure::WorkspacePager => {}
        Measure::Pool { provider, quotas, view, used, count_off, warn, notify } => {
            pool_options(ui, id, provider, quotas, *view, [*used, *count_off, *warn, *notify], w.look == Look::Heatmap, sources, divider)
        }
        Measure::App { app, glance, options } => app_options(ui, id, app, glance, options, mail, divider),
        Measure::Divider { line, reach } => {
            use olo_protocol::deskbar::{DividerLine, DividerReach};
            ui.choose("widget-line", &DividerLine::ALL.map(|l| (l, l.name())), line, |f| f.label("Line:").divider(divider).width(EDITOR_WIDTH), {
                let set = set.clone();
                move |s, v| {
                    set(Box::new(move |m| {
                        if let Measure::Divider { line, .. } = m {
                            *line = v
                        }
                    }))(s)
                }
            });
            ui.enabled_if(*line != DividerLine::None, |ui| {
                ui.choose(
                    "widget-reach",
                    &DividerReach::ALL.map(|r| (r, r.name())),
                    reach,
                    |f| f.label("Reaches:").divider(divider).width(EDITOR_WIDTH),
                    move |s, v| {
                        set(Box::new(move |m| {
                            if let Measure::Divider { reach, .. } = m {
                                *reach = v
                            }
                        }))(s)
                    },
                );
            });
        }
    }
}

/// An app widget's options, as its kind offers them (`olo_protocol::glance`):
/// a menu each.
fn app_options(ui: &mut Ui, id: u32, app: &str, glance: &str, options: &std::collections::BTreeMap<String, String>, mail: &[(String, String)], divider: f32) {
    let Some(kind) = olo_protocol::glance::kind(app, glance) else { return };
    if app != "notifications" {
        ui.note(kind.about);
    }
    // Mail's: whose inbox, every account's together or one's (its
    // `account` option, the account's id: an address can be a Gmail and a
    // Fastmail account's; the accounts are the person's, not the kind's
    // to list).
    if app == "mail" {
        let mut values: Vec<(String, &str)> = vec![("all".to_owned(), "All accounts")];
        values.extend(mail.iter().map(|(id, said)| (id.clone(), said.as_str())));
        // (One chosen by its address before: that account, where only one
        // has it.)
        let chosen = options.get("account").map(String::as_str).unwrap_or("all");
        let by_address: Vec<&(String, String)> = mail.iter().filter(|(id, _)| id.split_once(':').is_some_and(|(_, a)| a.eq_ignore_ascii_case(chosen))).collect();
        let now = match mail.iter().find(|(id, _)| id == chosen) {
            Some((id, _)) => id.clone(),
            None if by_address.len() == 1 => by_address[0].0.clone(),
            None => "all".to_owned(),
        };
        ui.choose(
            &format!("widget-{app}-account"),
            &values,
            &now,
            |f| f.label("Account:").divider(divider).width(EDITOR_WIDTH),
            move |s, v: String| {
                if let Some(w) = s.deskbar.get_mut(id)
                    && let Measure::App { options, .. } = &mut w.measure
                {
                    options.insert("account".to_owned(), v);
                }
            },
        );
    }
    for opt in kind.options {
        let values: Vec<(String, &str)> = opt.values.iter().map(|(v, name)| ((*v).to_owned(), *name)).collect();
        let now = kind.value(options, opt.id).to_owned();
        let oid = opt.id;
        ui.choose(
            &format!("widget-{app}-{oid}"),
            &values,
            &now,
            |f| f.label(opt.label).divider(divider).width(EDITOR_WIDTH),
            move |s, v: String| {
                if let Some(w) = s.deskbar.get_mut(id)
                    && let Measure::App { options, .. } = &mut w.measure
                {
                    options.insert(oid.to_owned(), v);
                }
            },
        );
    }
}

/// A Token Pool widget's options: whose quotas, which (any of them:
/// Ben, 2026-11-13, "make the quota type a multi-select"), how they're
/// shown, and whether it warns and tells.
#[allow(clippy::too_many_arguments)]
fn pool_options(ui: &mut Ui, id: u32, provider: &str, chosen: &[String], view: PoolView, [used, count_off, warn, notify]: [bool; 4], by_use: bool, sources: &Sources, divider: f32) {
    // A change to the widget's Pool measure.
    fn set(id: u32, f: impl Fn(&mut Vec<String>, &mut String, &mut PoolView, &mut [&mut bool; 4]) + 'static) -> impl Fn(&mut olo_protocol::Settings) + 'static {
        move |s| {
            if let Some(w) = s.deskbar.get_mut(id)
                && let Measure::Pool { provider, quotas, view, used, count_off, warn, notify } = &mut w.measure
            {
                f(quotas, provider, view, &mut [used, count_off, warn, notify]);
            }
        }
    }
    // (The two it serves, and the one the person's widget already has — an
    // Antigravity setting written by an older build reads as its own name,
    // never as "Other", and is never offered to a widget that hasn't it.)
    let mut names: Vec<(String, String)> = pool::SERVED.iter().map(|p| (p.to_string(), pool::provider_name(p))).collect();
    if !provider.is_empty() && !names.iter().any(|(p, _)| p == provider) {
        names.push((provider.to_owned(), pool::provider_name(provider).to_owned()));
    }
    let providers: Vec<(String, &str)> = names.iter().map(|(p, n)| (p.clone(), n.as_str())).collect();
    ui.choose(
        "widget-pool-provider",
        &providers,
        &provider.to_owned(),
        |f| f.label("Provider:").divider(divider).width(EDITOR_WIDTH),
        move |s, v: String| {
            set(id, move |quotas, provider, _, _| {
                if *provider != v {
                    // (Another provider's quotas are its own.)
                    *provider = v.clone();
                    quotas.clear();
                }
            })(s)
        },
    );
    // Its quotas as the pool last said them, and those chosen even if the
    // pool doesn't say them now (not running, or no account has one): a
    // pop-up field of several, each checked or not.
    let mut offered: Vec<String> = sources.pool.iter().find(|(p, _)| p == provider).map(|(_, q)| q.clone()).unwrap_or_default();
    for q in chosen {
        if !offered.contains(q) {
            offered.push(q.clone());
        }
    }
    if !offered.is_empty() {
        // (One field however many: as many and as long as the pool says.)
        ui.choose_many(
            "widget-pool-quotas",
            &offered,
            chosen,
            "Whichever holds each back",
            |f| f.label("Quotas:").divider(divider).width(EDITOR_WIDTH),
            move |s, now| set(id, move |quotas, _, _, _| *quotas = now.clone())(s),
        );
    }
    ui.choose("widget-pool-view", &PoolView::ALL.map(|v| (v, v.name())), &view, |f| f.label("Accounts:").divider(divider).width(EDITOR_WIDTH), move |s, v| set(id, move |_, _, view, _| *view = v)(s));
    ui.check("Show what's used, not what's left", used, move |s, v| set(id, move |_, _, _, b| *b[0] = v)(s));
    ui.enabled_if(view == PoolView::Together, |ui| {
        ui.check("Count accounts turned off or signed out", count_off, move |s, v| set(id, move |_, _, _, b| *b[1] = v)(s));
    });
    // (A heatmap's cells are coloured by use already: `editor`.)
    ui.enabled_if(!by_use, |ui| {
        ui.check("Orange, then red, as it runs low", warn, move |s, v| set(id, move |_, _, _, b| *b[2] = v)(s));
    });
    ui.check("Tell me when it runs out, and when it's back", notify, move |s, v| set(id, move |_, _, _, b| *b[3] = v)(s));
    if sources.pool.is_empty() {
        ui.note("Token Pool isn't running: its quotas are listed once it is.");
    }
}
