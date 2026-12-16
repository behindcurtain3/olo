//! Windows: the windowing mode a workspace has until one is chosen for it
//! in Deskbar's tray (`TilingSettings::default_mode`), how auto-tiling
//! lays windows out (`TilingSettings::layout`), and the space Olo
//! leaves around the windows it arranges (`Settings::tiling`): a margin at
//! the display's edges and a gap between windows, kept by tiling, zooming,
//! Tile All, cascading and fanning out. app_server fits tiled
//! and zoomed windows to it as it changes, so the sliders move them live;
//! the miniature shows the main display with three windows tiled. And
//! the apps whose windows always float (keep their own size and place)
//! (`TilingSettings::floating_apps`, a window menu's Float Window ▸
//! Always), to tile them again. Where a new window of its own size opens
//! (`TilingSettings::new_window_place`): cascaded from the top left, or
//! in the middle of the screen.

use olo_kit::{
    Bounds, Child, ContentMask, Element, InteractiveElement as _, IntoElement as _, Painter, ParentElement as _, Pixels, SharedString, Styled as _, canvas, div,
    metrics::{self as m, DESKBAR_WIDTH},
    palette::Palette,
    point, px, rgb,
    search::{SearchEvent, SearchField, search_field},
    size,
    style::{self, c},
    theme,
    widgets::{Button, CheckBox, Column, ColumnListView, ListModel, MenuField, StringView, TabView, TextButton},
};
use olo_protocol::{MAX_MAINS, NewWindowPlace, NewWindows, OutputInfo, Settings, Tile, TilingLayout, WindowingMode};
use std::{cell::RefCell, rc::Rc, sync::Arc};

use crate::{PanelView, form::Ui};

/// The miniature's height; its width follows the display's shape.
const MINIATURE_H: f32 = 136.0;
/// Deskbar's height in the miniature (it grows with its apps), and the
/// space app_server leaves beside it (logical px).
const DESKBAR_H: f32 = 100.0;
const DESKBAR_GAP: f32 = 4.0;
/// A tab's height (logical px), and the least it is drawn in the
/// miniature (points).
const TAB_H: f32 = 22.0;
const MIN_TAB_H: f32 = 7.0;
/// What the miniature adds to the gap between windows (points), as a
/// tab keeps a size that reads.
const MIN_GAP: f32 = 4.0;

/// The four menus share a divider and the width of the longest choice.
fn mode_menus() -> f32 {
    thread_local! {
        static KEPT: std::cell::Cell<Option<(&'static str, f32)>> = const { std::cell::Cell::new(None) };
    }
    let code = olo_kit::words::current().code;
    KEPT.with(|kept| match kept.get() {
        Some((of, w)) if of == code => w,
        _ => {
            let font = style::ui_font(olo_kit::FontWeight::NORMAL);
            let w = |s: &'static str| f32::from(style::text_width(s, style::PLAIN_SIZE, font.clone())).max(f32::from(style::text_width(olo_kit::words::of_text(s), style::PLAIN_SIZE, font.clone())));
            let titles = WindowingMode::ALL
                .iter()
                .map(|x| x.title())
                .chain(TilingLayout::ALL.iter().map(|x| x.title()))
                .chain(NewWindows::ALL.iter().map(|x| x.title()))
                .chain(Tile::CHOOSABLE.iter().map(|x| x.title()));
            let widest = titles.map(w).fold(0.0, f32::max);
            let menus = (crate::form::divider_for(&MODE_LABELS) + m::TEXT_INSET + widest + 30.0).ceil();
            kept.set(Some((code, menus)));
            menus
        }
    })
}

/// Leave room for the longest localized menu and the live preview.
pub fn window_width() -> u32 {
    let width = mode_menus() + 204.0 + crate::form::COLUMN_GAP + 2.0 * (m::WINDOW_INSET + m::BOX_INSET);
    (width.max(626.0) / 2.0).ceil() as u32 * 2
}

const MODE_LABELS: [&str; 4] = ["Layout:", "New windows:", "Main window:", "Main windows:"];

// Both the window and the tab inset the page on each side.
pub(super) const fn page_width(width: f32) -> f32 {
    width - 4.0 * m::WINDOW_INSET
}

/// A form keeps its reading width even inside a pane sized for a wider sibling.
pub(super) fn tabbed(ui: &mut Ui, tabs: TabView, items: Vec<Element>, width: f32) {
    let page = div().flex_1().min_h_0().flex().flex_col().gap(px(m::SPACING)).children(items);
    let form = div().w_full().max_w(px(width - 2.0 * m::WINDOW_INSET)).flex_1().min_h_0().flex().flex_col().child(tabs.grows().child(page));
    ui.add(div().flex_1().min_h_0().flex().flex_col().items_center().child(form));
}

pub(super) fn section(ui: &mut Ui, title: &str, items: Vec<Element>) {
    heading(ui, title, items, None);
}

fn heading(ui: &mut Ui, title: &str, items: Vec<Element>, reset: Option<fn(&mut Settings)>) {
    let mut heading =
        div().flex().flex_row().items_center().gap(px(m::SPACING)).child(StringView::new(olo_kit::words::of_text(title)).bold(true)).child(div().flex_1().child(olo_kit::widgets::separator()));
    if let Some(reset) = reset {
        let name = olo_kit::tr!("Reset of “{}”", olo_kit::words::of_text(title));
        heading = heading.child(TextButton::new("Reset").id(title.to_owned()).on_click(move |_, _| crate::prefs().edit_as("", &name, reset)));
    }
    ui.add(div().flex().flex_col().gap(px(m::STACK)).child(heading).children(items));
}

type Applications = Arc<std::sync::OnceLock<Vec<(String, String)>>>;

#[derive(Default)]
struct Windows {
    tab: usize,
    adding: bool,
    apps: Option<Applications>,
}

pub fn ui(ui: &mut Ui, outputs: &[OutputInfo]) {
    let tab = ui.cx.window_state::<Windows>().tab;
    let items = ui.collect(|ui| match tab {
        1 => placement(ui),
        2 => rules(ui),
        _ => layout(ui, outputs),
    });
    let titles = ["Layout", "Placement & Dragging", "App Rules"].map(SharedString::from);
    let tabs = TabView::new("windows-tabs", titles.to_vec(), tab).on_select(ui.on_view(|_, i: &usize, cx| {
        cx.window_state::<Windows>().tab = *i;
        cx.notify();
    }));
    tabbed(ui, tabs, items, window_width() as f32);
}

fn layout(ui: &mut Ui, outputs: &[OutputInfo]) {
    let s = ui.s.clone();
    let divider = crate::form::divider_for(&MODE_LABELS);
    let menus = mode_menus();
    let names: Vec<SharedString> = WindowingMode::ALL.iter().map(|m| SharedString::from(m.title())).collect();
    let i = WindowingMode::ALL.iter().position(|m| *m == s.tiling.default_mode).unwrap_or(0);
    ui.menu("default-mode", names, i, |f| f.label("Default mode:").divider(divider).width(page_width(window_width() as f32)), |s, i| s.tiling.default_mode = WindowingMode::ALL[i]);
    let choices = ui.collect(|ui| {
        let layouts: Vec<SharedString> = TilingLayout::ALL.iter().map(|l| SharedString::from(l.title())).collect();
        let i = TilingLayout::ALL.iter().position(|l| *l == s.tiling.layout).unwrap_or(0);
        ui.menu("tiling-layout", layouts, i, |f| f.label("Layout:").divider(divider).width(menus), |s, i| s.tiling.layout = TilingLayout::ALL[i]);
        // Where a new window goes among the tiles (Halves always halves
        // the active one).
        let news: Vec<SharedString> = NewWindows::ALL.iter().map(|n| SharedString::from(n.title())).collect();
        let i = NewWindows::ALL.iter().position(|n| *n == s.tiling.new_windows).unwrap_or(0);
        ui.enabled_if(s.tiling.layout != TilingLayout::Halves, |ui| {
            ui.menu("new-windows", news, i, |f| f.label("New windows:").divider(divider).width(menus), |s, i| s.tiling.new_windows = NewWindows::ALL[i]);
        });
        // Where Main and Stack's main window goes on a workspace that
        // hasn't a place of its own (Deskbar's tray ▸ Main Window).
        let places: Vec<(Tile, &str)> = Tile::CHOOSABLE.iter().map(|t| (*t, t.title())).collect();
        ui.enabled_if(s.tiling.layout == TilingLayout::MainAndStack, |ui| {
            ui.choose("main-place", &places, &s.tiling.main_place, |f| f.label("Main window:").divider(divider).width(menus), |s, t| s.tiling.main_place = t);
            // How many share its place (dwm's nmaster), on a workspace
            // without its own number (Deskbar's tray ▸ Number of Main Windows).
            let counts: Vec<SharedString> = (1..=MAX_MAINS).map(|n| SharedString::from(n.to_string())).collect();
            let i = (s.tiling.main_count.clamp(1, MAX_MAINS) - 1) as usize;
            ui.menu("main-count", counts, i, |f| f.label("Main windows:").divider(divider).width(menus), |s, i| s.tiling.main_count = i as u32 + 1);
        });
    });
    let main = outputs.iter().find(|o| o.main).or(outputs.first());
    let display = main.map(crate::display::logical).map_or((1280.0, 800.0), |(w, h)| (w as f32, h as f32));
    let preview = canvas(move |g, b| miniature(g, b, &theme::palette(), &s, display)).w_full().h(px(MINIATURE_H));
    let row = div().flex().flex_row().items_center().gap(px(crate::form::COLUMN_GAP)).child(div().flex().flex_col().gap(px(m::STACK)).children(choices)).child(div().flex_1().min_w_0().child(preview));
    let t = &ui.s.tiling;
    let d = olo_protocol::TilingSettings::default();
    let changed = t.default_mode != d.default_mode || t.layout != d.layout || t.new_windows != d.new_windows || t.main_place != d.main_place || t.main_count != d.main_count;
    heading(
        ui,
        "Auto-tiling",
        vec![row.into_element()],
        changed.then_some(|s| {
            let d = olo_protocol::TilingSettings::default();
            s.tiling.default_mode = d.default_mode;
            s.tiling.layout = d.layout;
            s.tiling.new_windows = d.new_windows;
            s.tiling.main_place = d.main_place;
            s.tiling.main_count = d.main_count;
        }),
    );
    let spacing = ui.collect(|ui| {
        let margin = ui.s.tiling.margin as f32;
        let gap = ui.s.tiling.gap as f32;
        ui.slider("margin", margin, 0.0..=64.0, |sl| sl.step(1.0).label("At screen edges").value_text(olo_kit::tr!("{} pt", margin as u32)), |s, v| s.tiling.margin = v as u32);
        ui.slider("gap", gap, 0.0..=48.0, |sl| sl.step(1.0).label("Between windows").value_text(olo_kit::tr!("{} pt", gap as u32)), |s, v| s.tiling.gap = v as u32);
        ui.check("Skip spacing for a single auto-tiled window", ui.s.tiling.smart_gaps, |s, on| s.tiling.smart_gaps = on);
    });
    let changed = t.margin != d.margin || t.gap != d.gap || t.smart_gaps != d.smart_gaps;
    heading(
        ui,
        "Spacing",
        spacing,
        changed.then_some(|s| {
            let d = olo_protocol::TilingSettings::default();
            s.tiling.margin = d.margin;
            s.tiling.gap = d.gap;
            s.tiling.smart_gaps = d.smart_gaps;
        }),
    );
}

fn placement(ui: &mut Ui) {
    let place = ui.s.tiling.new_window_place();
    let items = ui.collect(|ui| {
        for p in NewWindowPlace::ALL {
            ui.radio(p.title(), place == p, move |s| s.tiling.new_window_place = Some(p));
        }
        ui.note("Applies to standard and floating windows.");
    });
    let d = olo_protocol::TilingSettings::default();
    heading(ui, "New windows", items, (place != d.new_window_place()).then_some(|s| s.tiling.new_window_place = Some(olo_protocol::TilingSettings::default().new_window_place())));
    let items = ui.collect(|ui| {
        ui.check_wrapped("Show the placement guide when dragging a tab", ui.s.tiling.snap, |s, on| s.tiling.snap = on);
        ui.note("Press a letter to place or swap. Escape puts the window back.");
        let choices: Vec<(olo_protocol::DragKey, &str)> = olo_protocol::DragKey::ALL.iter().map(|&d| (d, d.name())).collect();
        ui.choose("drag-windows", &choices, &ui.s.keyboard.drag_key(), |f| f.label("Drag inside windows:").width(page_width(window_width() as f32)), |s, v| s.keyboard.drag_windows = Some(v));
        ui.note("With the key held, left drag moves and right drag resizes.");
    });
    let changed = ui.s.tiling.snap != d.snap || ui.s.keyboard.drag_key() != olo_protocol::KeyboardSettings::default().drag_key();
    heading(
        ui,
        "Dragging",
        items,
        changed.then_some(|s| {
            s.tiling.snap = olo_protocol::TilingSettings::default().snap;
            s.keyboard.drag_windows = Some(olo_protocol::KeyboardSettings::default().drag_key());
        }),
    );
}

/// Search and list selection belong to the window. Remember the app,
/// since filtering or a new notification can change its row number.
pub(super) struct AppList {
    search: Child<SearchField>,
    pub model: ListModel,
    selected: RefCell<Option<String>>,
}

impl AppList {
    pub fn get(ui: &mut Ui) -> Rc<Self> {
        if let Some(list) = ui.cx.window_state::<Option<Rc<Self>>>() {
            return list.clone();
        }
        let search = search_field(ui.cx, "Find an app…");
        let model = ListModel::new(false);
        let results = model.clone();
        ui.cx.subscribe(&search, move |_, e: &SearchEvent, cx| match e {
            SearchEvent::Changed => {
                results.scroll().set_offset(cx, point(px(0.0), px(0.0)));
                cx.notify();
            }
            SearchEvent::Entered => results.focus(cx),
        });
        let list = Rc::new(Self { search, model, selected: RefCell::default() });
        *ui.cx.window_state::<Option<Rc<Self>>>() = Some(list.clone());
        list
    }

    pub fn query(&self, ui: &Ui) -> String {
        self.search.read(ui.cx).text(ui.cx).trim().to_lowercase()
    }

    fn selected(&self, ids: &[String]) -> usize {
        self.selected.borrow().as_ref().and_then(|id| ids.iter().position(|s| s == id)).unwrap_or(0)
    }

    pub fn show(self: &Rc<Self>, ui: &mut Ui, ids: Vec<String>, list: ColumnListView<PanelView>) -> Option<String> {
        let selected = self.selected(&ids);
        let choice = ids.get(selected).cloned();
        if choice.is_some() && self.model.state().single() != Some(selected) {
            self.model.state_mut().select(selected);
        }
        let this = self.clone();
        let count = ids.len();
        let ids = Rc::new(ids);
        let names = ids.clone();
        let list = list.on_select(ui.on_view(move |_, _: &(), cx| {
            *this.selected.borrow_mut() = this.model.state().single().and_then(|i| names.get(i).cloned());
            cx.notify();
        }));
        let find = self.clone();

        let content = div()
            .flex_1()
            .min_h(px(m::LIST_ROW * 6.0))
            .flex()
            .flex_col()
            .on_window_key_down(move |e, cx| {
                let k = &e.keystroke;
                if k.key == "f" && (k.modifiers.platform || k.modifiers.control) && !k.modifiers.alt {
                    find.search.update(cx, |search, cx| search.focus(cx));
                    cx.stop_propagation();
                }
            })
            .child(list);
        let keys = self.clone();
        let field = div().child(&self.search).capture_key_down(ui.on_view(move |_, e: &olo_kit::KeyDownEvent, cx| {
            let k = &e.keystroke;
            if count == 0 || k.modifiers.modified() {
                return;
            }
            let next = match k.key.as_str() {
                "up" => selected.saturating_sub(1),
                "down" => (selected + 1).min(count - 1),
                _ => return,
            };
            *keys.selected.borrow_mut() = Some(ids[next].clone());
            keys.model.state_mut().select(next);
            keys.model.reveal(cx, next);
            cx.notify();
            cx.stop_propagation();
        }));
        ui.add(field);
        ui.add(content);
        choice
    }
}

/// Read desktop entries away from the window thread. The same app ID is
/// used by the window menu, even if two applications share a name.
fn applications(ui: &mut Ui) -> Applications {
    let st = ui.cx.window_state::<Windows>();
    st.apps
        .get_or_insert_with(|| {
            let result = Arc::new(std::sync::OnceLock::new());
            if cfg!(test) {
                let _ = result.set(Vec::new());
                return result;
            }
            let ready = result.clone();
            let proxy = olo_kit::proxy();
            std::thread::spawn(move || {
                let mut apps = std::collections::BTreeMap::new();
                for entry in olo_xdg::desktop_entry::all_cached().iter().filter(|e| !e.no_display) {
                    apps.insert(olo_xdg::apps::window_app_id(entry.id.clone()), entry.name.clone());
                }
                for &(bin, name, _) in olo_xdg::apps::OUR_APPS {
                    if let Some(id) = olo_xdg::apps::app_id_of(bin) {
                        apps.insert(id, name.to_owned());
                    }
                }
                let _ = ready.set(apps.into_iter().collect());
                proxy.send(crate::Msg::Redraw);
            });
            result
        })
        .clone()
}

fn rules(ui: &mut Ui) {
    let adding = ui.cx.window_state::<Windows>().adding;
    let table = AppList::get(ui);
    let query = table.query(ui);
    let settings = ui.s;
    let tiling = &settings.tiling;
    let mut rows = Vec::new();
    let apps = applications(ui);
    if adding {
        let Some(apps) = apps.get() else {
            ui.label("Reading…");
            return;
        };
        rows.extend(apps.iter().cloned());
    } else {
        let mut seen = std::collections::HashSet::new();
        for id in tiling.floating_apps.iter().chain(tiling.app_workspaces.iter().map(|a| &a.app_id)) {
            if seen.insert(id) {
                let name = apps.get().and_then(|apps| apps.iter().find(|(key, _)| key == id)).map(|(_, name)| name.clone()).unwrap_or_else(|| olo_xdg::apps::app_name(id, None).0);
                rows.push((id.clone(), name));
            }
        }
    }
    rows.retain(|(id, name)| name.to_lowercase().contains(&query) || id.to_lowercase().contains(&query));
    rows.sort_by_cached_key(|(_, name)| name.to_lowercase());
    let rows = Rc::new(rows);
    let ids: Vec<_> = rows.iter().map(|r| r.0.clone()).collect();
    let selected = table.selected(&ids);
    let cells = rows.clone();
    let mut names = vec![olo_kit::words::of_text("Current workspace")];
    names.extend((1..=settings.workspace_count).map(|n| SharedString::from(olo_kit::tr!("Workspace {}", n))));
    let places: Vec<_> = ids.iter().map(|id| tiling.app_workspace(id).map_or(0, |w| w as usize + 1)).collect();
    let shown = names.clone();
    let positions = places.clone();
    let open = MenuField::new("workspace", names.clone(), 0).natural_width().max(160.0);
    let float = Column::new("Always float", 110.0).center().no_sort().fits_title();
    let app = (page_width(window_width() as f32) - open - float.width - olo_kit::widgets::SCROLL_BAR - m::STACK).clamp(145.0, 211.0);
    let columns = vec![Column::new("Application", app), float, Column::new("Open on", open).no_sort().fits_title()];
    let mut list = ColumnListView::new(ui.cx, "window-rules", &table.model, columns, rows.len(), move |_: &PanelView, cell, g| match cell.column {
        0 => cell.text(g, cells[cell.row].1.clone()),
        2 if cell.row != selected => cell.text(g, shown.get(positions[cell.row]).unwrap_or(&shown[0]).clone()),
        _ => {}
    })
    .row_height(m::CONTROL_HEIGHT + m::TIGHT)
    .empty_text(if query.is_empty() { "No app rules" } else { "No matching apps" });
    for (i, (id, name)) in rows.iter().enumerate() {
        let key = id.clone();
        let change = ui.edit(move |s, on| {
            s.tiling.floating_apps.retain(|a| *a != key);
            if on {
                s.tiling.floating_apps.push(key.clone());
            }
        });
        let float = CheckBox::new(olo_kit::tr!("Always float {}", name), tiling.floating_apps.contains(id)).mark_only().id(format!("float-{id}")).on_toggle(change);
        list = list.over_cell(i, 1, div().size_full().flex().items_center().justify_center().child(float));
    }
    if let Some((id, name)) = rows.get(selected) {
        let key = id.clone();
        let pick = ui.edit(move |s, at: usize| s.tiling.set_app_workspace(&key, at.checked_sub(1).map(|n| n as u32)));
        let menu = MenuField::new(format!("workspace-{id}"), names, places[selected]).name(olo_kit::tr!("Open {} on", name)).on_change(pick);
        list = list.over_cell(selected, 2, div().size_full().flex().items_center().child(menu));
    }
    let chosen = table.show(ui, ids, list);
    let pick = ui.on_click_view(move |_, cx| {
        cx.window_state::<Windows>().adding = !adding;
        cx.notify();
    });
    let mut buttons = div().flex().flex_row().gap(px(m::SPACING)).child(Button::new(if adding { "Done" } else { "Add App…" }).on_click(pick));
    if !adding {
        let remove = ui.edit_click(move |s| {
            if let Some(id) = &chosen {
                s.tiling.floating_apps.retain(|a| a != id);
                s.tiling.set_app_workspace(id, None);
            }
        });
        buttons = buttons
            .child(Button::new("Remove Rule").enabled(!rows.is_empty()).on_click(remove))
            .child(div().flex_1())
            .child(Button::new("Reset Floating").enabled(!tiling.floating_apps.is_empty()).on_click(ui.edit_click(|s| s.tiling.floating_apps.clear())));
    }
    ui.add(buttons);
    ui.note("Choose Current workspace to remove only the workspace rule.");
}

/// The main display to scale, Deskbar in its corner and three windows
/// tiled as app_server would: in Halves (and Spiral, the same for three),
/// the left half and the right half's top and bottom; in Main and Stack,
/// the main window in its place (in front) and two more in the rest; in
/// Columns and Rows, thirds; in Grid, two above and one below.
fn miniature(g: &mut Painter, well: Bounds<Pixels>, p: &Palette, s: &Settings, (dw, dh): (f32, f32)) {
    style::fill_rect(g, well, c(p.document_background));
    style::sunken(g, well, p, false);
    let room = well.dilate(px(-10.0));
    let k = (f32::from(room.size.width) / dw).min(f32::from(room.size.height) / dh);
    let screen = style::snap(g, Bounds::centered_at(room.center(), size(px(dw * k), px(dh * k))));
    g.with_content_mask(Some(ContentMask { bounds: screen }), |g| {
        let [red, green, blue] = s.workspace_color(0);
        style::fill_rect(g, screen, rgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)).into());
        let at = |g: &Painter, x: f32, y: f32, w: f32, h: f32| style::snap(g, Bounds { origin: point(screen.left() + px(x * k), screen.top() + px(y * k)), size: size(px(w * k), px(h * k)) });

        let bar = at(g, dw - DESKBAR_WIDTH, 0.0, DESKBAR_WIDTH, DESKBAR_H);
        style::fill_rect(g, bar, c(p.panel_background));
        style::frame_rect(g, bar, c(p.frame_focused[0]));

        // The usable area stops beside Deskbar; the margin and gap as in
        // app_server's `tile_area` and `tiling::part` (edges inside the
        // area give up half the gap each).
        let usable = (dw - DESKBAR_WIDTH - DESKBAR_GAP, dh);
        let margin = (s.tiling.margin.min(400) as f32).min(usable.0 / 4.0).min(usable.1 / 4.0);
        let (ax, ay, aw, ah) = (margin, margin, usable.0 - 2.0 * margin, usable.1 - 2.0 * margin);
        // (A gap to scale is a sliver, two frames' edges almost one: four
        // points more than that, so they read as two, and the slider
        // still moves them.)
        let gap = if s.tiling.gap > 0 { s.tiling.gap.min(200) as f32 + MIN_GAP / k } else { 0.0 };
        let (lo, hi) = ((gap / 2.0).floor(), gap - (gap / 2.0).floor());
        let parts = match s.tiling.layout {
            // (Three windows: as many main windows as there are, up to all
            // three, the rest stacked.)
            TilingLayout::MainAndStack => {
                let mains = (s.tiling.main_count.clamp(1, MAX_MAINS) as usize).min(3);
                s.tiling.main_place.main_and_stack_parts_with(mains, 3 - mains)
            }
            TilingLayout::Halves | TilingLayout::Spiral => vec![(0.0, 0.0, 0.5, 1.0), (0.5, 0.0, 0.5, 0.5), (0.5, 0.5, 0.5, 0.5)],
            TilingLayout::Columns => (0..3).map(|i| (i as f32 / 3.0, 0.0, 1.0 / 3.0, 1.0)).collect(),
            TilingLayout::Rows => (0..3).map(|i| (0.0, i as f32 / 3.0, 1.0, 1.0 / 3.0)).collect(),
            // (Three on a wide display: two above, one the width below.)
            TilingLayout::Grid => vec![(0.0, 0.0, 0.5, 0.5), (0.5, 0.0, 0.5, 0.5), (0.0, 0.5, 1.0, 0.5)],
            // (Columns half the room wide, the strip scrolled to the middle
            // one: the third partly past the right edge, cut there.)
            TilingLayout::Scrolling => vec![(-0.25, 0.0, 0.5, 1.0), (0.25, 0.0, 0.5, 1.0), (0.75, 0.0, 0.5, 1.0)],
        };
        let front = match s.tiling.layout {
            TilingLayout::MainAndStack => 0,
            TilingLayout::Scrolling => 1,
            _ => parts.len() - 1,
        };
        // (An edge inside the area gives up half the gap, each side.)
        let windows = parts.iter().enumerate().map(|(i, &(px, py, pw, ph))| {
            let edge = |a: f32, b: f32, start: f32, len: f32| {
                let (lo_in, hi_in) = (a > 1e-3, a + b < 1.0 - 1e-3);
                let (s0, s1) = ((start + a * len).round() + if lo_in { hi } else { 0.0 }, (start + (a + b) * len).round() - if hi_in { lo } else { 0.0 });
                (s0, s1 - s0)
            };
            let ((x, w), (y, h)) = (edge(px, pw, ax, aw), edge(py, ph, ay, ah));
            (x, y, w, h, i == front)
        });
        // Tabs to scale would be slivers; they keep a size that reads.
        let tab_h = (TAB_H * k).max(MIN_TAB_H) / k;
        // (Cut at the room beside Deskbar: a Scrolling column past its
        // edge goes under Deskbar, not over it.)
        let room = at(g, 0.0, 0.0, usable.0, usable.1);
        g.with_content_mask(Some(ContentMask { bounds: room }), |g| {
            for (x, y, w, h, front) in windows {
                let (body, tab) = (at(g, x, y + tab_h, w, h - tab_h), at(g, x, y, (w * 0.55).min(220.0), tab_h));
                let line = c(p.frame_focused[0]);
                style::fill_rect(g, tab, c(if front { p.tab_focused } else { p.tab_unfocused }));
                style::frame_rect(g, tab, line);
                style::fill_rect(g, body, c(p.document_background));
                style::frame_rect(g, body, line);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "live: rendering, headless windows"]
    fn ui_lint_reset_floating_keeps_workspace_rules_and_undo_restores_floating() {
        let mut lint = olo_kit::lint::Lint::new();
        let mut s = Settings::default();
        s.tiling.set_app_workspace("org.example.Mail", Some(1));
        s.tiling.floating_apps.push("org.example.Mail".into());
        crate::set_for_tests(crate::Prefs { settings: Some(s.clone()), ..crate::lint::fresh_prefs() });
        let panel = crate::Panel::Windows;
        let (w, h) = panel.design();
        let options = olo_kit::WindowOptions::new(panel.window_title(), w, h).fits_content();
        lint.tree_after(
            &options,
            move |cx| {
                cx.window_state::<Windows>().tab = 2;
                PanelView::new(panel, s.clone(), cx)
            },
            |_, cx| {
                let reset = cx.agent_nodes().into_iter().find(|n| n.name.as_ref().is_some_and(|name| name.as_ref() == olo_kit::words::tr("Reset Floating"))).expect("Reset Floating");
                cx.click_at(reset.bounds.center());
            },
        );
        let mut prefs = crate::prefs();
        let tiling = &prefs.settings.as_ref().unwrap().tiling;
        assert!(tiling.floating_apps.is_empty());
        assert_eq!(tiling.app_workspace("org.example.Mail"), Some(1));
        prefs.undo_redo(false);
        assert_eq!(prefs.settings.as_ref().unwrap().tiling.floating_apps, ["org.example.Mail"]);
    }
}
