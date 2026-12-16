//! Mail, Calendar and Integrations all act on the account the user chose.
//! A check can move a failed account to the top while the list is open.

use std::{cell::RefCell, rc::Rc};

use olo_kit::{
    Child, Element, InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _, div, metrics as m, point, px,
    search::{SearchEvent, SearchField, search_field},
    style, theme,
    widgets::{Button, Column, ColumnListView, ListModel, StringView, list_height},
};

use crate::{PanelView, form::Ui};

pub struct Row {
    pub id: String,
    pub name: String,
    pub used: String,
    pub status: String,
    pub detail: String,
    pub problem: bool,
}

pub struct Table {
    search: Option<Child<SearchField>>,
    model: ListModel,
    chosen: Rc<RefCell<Option<String>>>,
}

impl Table {
    pub fn new() -> Self {
        Self { search: None, model: ListModel::new(false), chosen: Rc::default() }
    }

    pub fn clear(&self) {
        *self.chosen.borrow_mut() = None;
        self.model.state_mut().selected.clear();
    }

    /// Only a visible selection enables actions. The click and double click
    /// both use the IDs in the drawn list, even if a worker has newer rows.
    pub fn show(&mut self, ui: &mut Ui, items: &mut Vec<Element>, provider: &'static str, mut rows: Vec<Row>, reading: bool, edit: Option<fn(String)>) -> Option<String> {
        let search = self.search.get_or_insert_with(|| {
            let search = search_field(ui.cx, "Find an account…");
            let model = self.model.clone();
            ui.cx.subscribe(&search, move |_, e: &SearchEvent, cx| match e {
                SearchEvent::Changed => {
                    model.scroll().set_offset(cx, point(px(0.0), px(0.0)));
                    cx.notify();
                }
                SearchEvent::Entered => model.focus(cx),
            });
            search
        });
        let query = search.read(ui.cx).text(ui.cx).trim().to_lowercase();
        let find = search.read(ui.cx).field().downgrade();
        items.push(
            div()
                .child(&*search)
                .on_window_key_down(move |e, cx| {
                    let k = &e.keystroke;
                    if k.key == "f" && (k.modifiers.platform || k.modifiers.control) && !k.modifiers.alt {
                        find.focus(cx);
                        cx.stop_propagation();
                    }
                })
                .into_element(),
        );
        let empty = rows.is_empty();
        if !query.is_empty() {
            rows.retain(|r| [&r.name, &r.used, &r.detail, &r.status, &r.id].iter().any(|s| s.to_lowercase().contains(&query)));
        }
        rows.sort_by_key(|r| !r.problem);
        let at = self.chosen.borrow().as_ref().and_then(|id| rows.iter().position(|r| &r.id == id));
        if at != self.model.state().single() {
            if let Some(i) = at {
                self.model.select_row(i);
                self.model.reveal(ui.cx, i);
            } else {
                self.model.state_mut().selected.clear();
            }
        }
        let reason = at.map(|i| &rows[i]).filter(|r| r.problem).map(|r| r.detail.clone());
        let selected = at.map(|i| rows[i].id.clone());
        let ids = Rc::new(rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>());
        // The same list can sit inside two tabs in Mail. Leave room for
        // the vertical scrollbar and let Status take the remaining width.
        let used = if provider == "Google" { 138.0 } else { 108.0 };
        let titles = vec![Column::new("Account", 202.0), Column::new("Used by", used).fits_title(), Column::new("Status", 128.0).fits_title()];
        let count = rows.len();
        let trouble: Vec<_> = rows.iter().enumerate().filter(|(_, r)| r.problem).map(|(i, r)| (i, r.id.clone())).collect();
        let mut table = ColumnListView::new(ui.cx, format!("{provider}-accounts"), &self.model, titles, count, move |_: &PanelView, cell, g| {
            let row = &rows[cell.row];
            let p = theme::palette();
            let left = cell.bounds.left() + px(m::CELL_INSET);
            let width = cell.bounds.size.width - px(2.0 * m::CELL_INSET);
            let (first, second) = style::two_line_centres(cell.bounds);
            let font = style::ui_font(olo_kit::FontWeight::NORMAL);
            let ink = if row.problem && !cell.selected { style::c(p.failure) } else { cell.text_color };
            let value = match cell.column {
                0 => &row.name,
                1 => &row.used,
                _ => &row.status,
            };
            if cell.column != 2 || edit.is_none() || !row.problem {
                let y = if row.detail.is_empty() { cell.bounds.center().y } else { first };
                style::label_fit(g, left, y, style::Align::Left, value.clone(), style::PLAIN_SIZE, font.clone(), if cell.column == 1 { cell.text_color } else { ink }, width);
            }
            if cell.column == 0 && !row.detail.is_empty() {
                let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
                style::label_fit(g, left, second, style::Align::Left, row.detail.clone(), style::SMALL_SIZE, font, quiet, width);
                cell.say(format!("{} ({})", row.name, row.detail));
            } else {
                cell.say(value.clone());
            }
        })
        .row_height(style::TWO_LINE_ROW);
        if let Some(edit) = edit {
            for (i, id) in trouble {
                let button = Button::new("Edit…").id(format!("imap-edit-{i}")).small().on_click(move |_, _| edit(id.clone()));
                table = table.over_cell(i, 2, div().size_full().flex().pt(px(1.0)).px(px(m::CELL_INSET)).child(button));
            }
            let visible = ids.clone();
            table = table.on_open(ui.on_view(move |_, i: &usize, _| {
                if let Some(id) = visible.get(*i) {
                    edit(id.clone());
                }
            }));
        }
        let model = self.model.clone();
        let chosen = self.chosen.clone();
        table = table.on_select(ui.on_view(move |_, _: &(), cx| {
            *chosen.borrow_mut() = model.state().single().and_then(|i| ids.get(i).cloned());
            cx.notify();
        }));
        let mut well = div().relative().h(px(list_height(3, style::TWO_LINE_ROW, true))).child(table);
        if count == 0 {
            let title = if reading {
                olo_kit::words::tr("Reading…").to_owned()
            } else if empty {
                olo_kit::tr!("No {} accounts", provider)
            } else {
                olo_kit::words::tr("No matching accounts").to_owned()
            };
            let mut message = div().absolute().inset_0().pt(px(m::LIST_ROW)).flex().flex_col().justify_center().items_center().gap(px(m::SPACING)).child(StringView::new(title).bold(true));
            if empty && !reading {
                message = message.child(StringView::new("Add an account to choose what Olo can use.").dim(true));
            }
            well = well.child(message);
        }
        items.push(well.into_element());
        // A long refusal may not fit in the account column.
        if let Some(reason) = reason.filter(|s| !s.is_empty()) {
            items.push(StringView::new(reason).wrap(true).into_element());
        }
        selected
    }
}

pub fn actions(buttons: Vec<Element>, check: Button) -> Element {
    div().flex().flex_row().flex_wrap().items_center().gap(px(m::SPACING)).children(buttons).child(div().flex_1()).child(check).into_element()
}
