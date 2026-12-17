//! The History section: every transaction (when, who, what it did, the
//! command or comment), the selected one's packages by what was done to
//! each (installed, updated from which version, removed, …), and Undo:
//! the opposite of what it did, as one change to review (what it
//! installed removed, what it removed installed again, what it updated
//! put back to the version before, if the repositories still have it).
//! On Arch, Undo puts back from pacman's cache (`pacman -U`) what the
//! transaction updated, downgraded or removed, as each was before; what
//! it newly installed stays. Where a version isn't in the cache any more,
//! Undo is off and the details say which.

use std::rc::Rc;

use olo_kit::{
    ClickEvent, Cx, Element, IntoElement as _, ParentElement as _, ScrollHandle, Styled as _, div, metrics as m, px, theme,
    widgets::{Button, Column, ColumnListView, ListModel, ScrollView, StringView},
};
use olo_system::dnf::{Change2, Transaction};

use crate::{
    OsUpdates, arch,
    review::{self, Op, Plan},
    updates::{field, heading, text},
    words,
};

#[derive(Clone)]
pub enum Msg {
    Selected,
    Undo,
}

pub struct State {
    list: ListModel,
    pub selected: Option<i64>,
    /// On Arch, for the selected transaction: the files of pacman's cache
    /// that undo it, or why it can't be.
    undo: Option<Result<Vec<std::path::PathBuf>, String>>,
    scroll: ScrollHandle,
}

impl Default for State {
    fn default() -> State {
        State { list: ListModel::new(false), selected: None, undo: None, scroll: ScrollHandle::new() }
    }
}

impl OsUpdates {
    /// Whether the selected transaction can be undone now (on Arch, from
    /// what pacman's cache keeps).
    pub fn can_undo(&self) -> bool {
        // (Not on Debian: apt keeps no older packages to put back.)
        self.loading.is_none() && self.debian.is_none() && self.h.selected(&self.history).is_some_and(undoable) && (self.arch.is_none() || matches!(self.h.undo, Some(Ok(_))))
    }
}

impl State {
    pub fn took(&mut self, history: &[Transaction]) {
        let row = self.selected.and_then(|id| history.iter().position(|t| t.id == id));
        let mut st = self.list.state_mut();
        st.selected.clear();
        if let Some(r) = row {
            st.select(r);
        }
    }

    pub fn selected<'a>(&self, history: &'a [Transaction]) -> Option<&'a Transaction> {
        self.selected.and_then(|id| history.iter().find(|t| t.id == id))
    }
}

/// Whether a transaction can be undone: it changed something.
pub fn undoable(t: &Transaction) -> bool {
    !(t.installed.is_empty() && t.removed.is_empty() && t.upgraded.is_empty() && t.downgraded.is_empty())
}

/// What a transaction did, in a few words: "Updated 14, installed 2".
pub fn what(t: &Transaction) -> String {
    let mut parts = Vec::new();
    for (list, label) in [
        (&t.upgraded, "Updated {n}"),
        (&t.installed, "Installed {n}"),
        (&t.removed, "Removed {n}"),
        (&t.downgraded, "Downgraded {n}"),
        (&t.reinstalled, "Reinstalled {n}"),
    ] {
        if !list.is_empty() {
            let text = olo_kit::words::count(list.len() as u64, label, label);
            parts.push(if parts.is_empty() { text } else { olo_kit::words::mid_sentence(&text) });
        }
    }
    parts.join(", ")
}

/// A package by name, version and arch, as dnf takes it.
fn spec(c: &Change2, evr: &str) -> String {
    format!("{}-{evr}.{}", c.name, c.arch)
}

/// Undoing `t`: the opposite of each thing it did.
pub fn undo_plan(t: &Transaction) -> Plan {
    let mut ops: Vec<(Op, Vec<String>)> = Vec::new();
    let installed: Vec<String> = t.installed.iter().map(|c| spec(c, &c.evr)).collect();
    let removed: Vec<String> = t.removed.iter().map(|c| spec(c, &c.evr)).collect();
    let back: Vec<String> = t.upgraded.iter().filter(|c| !c.original_evr.is_empty()).map(|c| spec(c, &c.original_evr)).collect();
    let forward: Vec<String> = t.downgraded.iter().filter(|c| !c.original_evr.is_empty()).map(|c| spec(c, &c.original_evr)).collect();
    for (op, list) in [(Op::Remove, installed), (Op::Install, removed), (Op::Downgrade, back), (Op::Upgrade, forward)] {
        if !list.is_empty() {
            ops.push((op, list));
        }
    }
    let title = olo_kit::tr!("Undo Transaction {}", t.id);
    Plan { title: title.clone(), ops, release: None, offline_only: false, comment: title, arch: None }
}

pub fn message(app: &mut OsUpdates, msg: Msg, cx: &mut Cx<OsUpdates>) {
    match msg {
        Msg::Selected => {
            app.h.selected = app.h.list.state().single().and_then(|r| app.history.get(r)).map(|t| t.id);
            app.h.undo = match (&app.arch, app.h.selected(&app.history)) {
                (Some(a), Some(t)) => Some(arch::undo_files(t, &a.config)),
                _ => None,
            };
        }
        Msg::Undo => {
            let Some(t) = app.h.selected(&app.history).filter(|t| undoable(t)) else { return };
            if !app.can_undo() {
                return;
            }
            if app.arch.is_none() {
                review::open(undo_plan(t), cx.messenger());
                return;
            }
            let Some(Ok(files)) = &app.h.undo else { return };
            let title = olo_kit::tr!("Undo Transaction {}", t.id);
            let note = if t.installed.is_empty() {
                String::new()
            } else {
                olo_kit::words::count(
                    t.installed.len() as u64,
                    "The package it installed stays installed: remove it in Maintenance if nothing needs it.",
                    "The {n} packages it installed stay installed: remove them in Maintenance if nothing needs them.",
                )
            };
            let a = review::ArchPlan { files: files.clone(), note, ..Default::default() };
            review::open(Plan { title: title.clone(), ops: vec![(Op::Install, Vec::new())], release: None, offline_only: false, comment: title, arch: Some(a) }, cx.messenger());
        }
    }
}

pub fn command(app: &mut OsUpdates, command: &str, cx: &mut Cx<OsUpdates>) -> bool {
    match command {
        "undo-transaction" => message(app, Msg::Undo, cx),
        _ => return false,
    }
    true
}

pub fn body(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) -> Element {
    // (On Arch: pacman's log says no one.)
    let on_arch = arch::active();
    let mut columns = vec![
        Column::new("Id", 44.0).right(),
        Column::new("When", 206.0),
        Column::new("What", 154.0),
        Column::new("By", 70.0),
        Column::new(if on_arch { "Command" } else { "Command or Comment" }, 220.0),
        Column::new("Result", 60.0),
    ];
    if on_arch {
        columns.remove(3);
    }
    let columns: Rc<[Column]> = Rc::from(columns);
    let n = app.history.len();
    let list = ColumnListView::new(cx, "history-list", &app.h.list, columns, n, move |v: &OsUpdates, cell, g| {
        let Some(t) = v.history.get(cell.row) else { return };
        let column = if on_arch && cell.column >= 3 { cell.column + 1 } else { cell.column };
        let s = match column {
            0 => t.id.to_string(),
            1 => words::date_time(t.end.max(t.start)),
            2 => what(t),
            3 => words::user(t.user_id),
            4 => {
                if t.comment.is_empty() {
                    t.description.clone()
                } else {
                    t.comment.clone()
                }
            }
            _ => t.status.clone(),
        };
        cell.text(g, s);
    })
    .empty_text("Nothing in the history yet.")
    .on_select(cx.listener(|v: &mut OsUpdates, _: &(), cx| {
        message(v, Msg::Selected, cx);
        cx.invalidate();
    }))
    .on_open(cx.listener(|v: &mut OsUpdates, _: &usize, cx| message(v, Msg::Undo, cx)));
    let can = app.can_undo();
    let mut foot = div().flex().items_center().gap(px(m::SPACING));
    // (None on Debian: apt keeps nothing to undo with.)
    if app.debian.is_none() {
        foot = foot.child(Button::new("Undo…").id("undo").enabled(can).on_click(cx.listener(|v: &mut OsUpdates, _: &ClickEvent, cx| message(v, Msg::Undo, cx))));
    }
    let foot = foot.child(div().flex_1().min_w_0().child(app.status(cx)));
    let list = list.into_element();
    let at = app.details_at(cx);
    div().size_full().flex().flex_col().gap(px(m::SPACING)).child(crate::list_and_details(at, list, || details_view(app, cx))).child(foot).into_element()
}

fn details_view(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) -> Element {
    let p = theme::palette();
    let content: Element = match app.h.selected(&app.history) {
        None => StringView::new("Select a transaction to see what it did to each package.").dim(true).wrap(true).into_element(),
        Some(t) => {
            let mut col = div().flex().flex_col().gap(px(m::TIGHT));
            col = col.child(StringView::new(format!("Transaction {}", t.id)).bold(true).size(olo_kit::style::TITLE_SIZE).height(olo_kit::style::line_row(olo_kit::style::TITLE_SIZE)));
            col = col.child(field("When", text(words::date_time(t.start))));
            if t.user_id >= 0 {
                col = col.child(field("By", text(words::user(t.user_id))));
            }
            if !t.description.is_empty() {
                col = col.child(field("Command", text(t.description.clone())));
            }
            if !t.comment.is_empty() {
                col = col.child(field("Comment", text(t.comment.clone())));
            }
            if !t.releasever.is_empty() {
                col = col.child(field("Fedora", text(t.releasever.clone())));
            }
            col = col.child(field("Result", text(t.status.clone())));
            // (On Arch: why it can't be undone, where it can't.)
            if let Some(Err(why)) = &app.h.undo
                && undoable(t)
            {
                col = col.child(field("Undo", StringView::new(why.clone()).dim(true).wrap(true)));
            }
            for (list, title) in [(&t.upgraded, "Updated"), (&t.installed, "Installed"), (&t.removed, "Removed"), (&t.downgraded, "Downgraded"), (&t.reinstalled, "Reinstalled")] {
                if list.is_empty() {
                    continue;
                }
                col = col.child(heading(format!("{title} ({})", list.len())));
                for c in list {
                    let version = if c.original_evr.is_empty() { c.evr.clone() } else { format!("{} → {}", c.original_evr, c.evr) };
                    col = col.child(
                        div()
                            .flex()
                            .flex_col()
                            .child(StringView::new(if c.arch.is_empty() { c.name.clone() } else { format!("{}.{}", c.name, c.arch) }).wrap(true))
                            .child(StringView::new(format!("{version}{}", if c.repo_id.is_empty() { String::new() } else { format!(" · {}", c.repo_id) })).dim(true).small(true).wrap(true)),
                    );
                }
            }
            col.into_element()
        }
    };
    let inner = div().w_full().p(px(m::SPACING)).child(content);
    crate::well(cx, p.document_background, ScrollView::new(&app.h.scroll).border(false).auto_hide(true).background(p.document_background).child(inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_history_shows_package_counts() {
        const CASE: &str = "OLO_UPDATES_TEST_GERMAN_HISTORY";
        if std::env::var_os(CASE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "history::tests::german_history_shows_package_counts", "--nocapture"])
                .env(CASE, "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            return;
        }
        olo_kit::words::set("de");
        let transaction = Transaction { upgraded: vec![Change2::default(); 14], installed: vec![Change2::default(); 2], ..Default::default() };
        assert_eq!(what(&transaction), "14 aktualisiert, 2 installiert");
    }

    #[test]
    fn undo_is_the_opposite() {
        let c = |name: &str, evr: &str, orig: &str| Change2 { name: name.into(), arch: "x86_64".into(), evr: evr.into(), original_evr: orig.into(), ..Default::default() };
        let t = Transaction {
            id: 7,
            installed: vec![c("foo", "1.0-1.fc45", "")],
            upgraded: vec![c("expat", "2.9.0-1.fc45", "2.8.3-1.fc45")],
            removed: vec![c("bar", "2:3.1-2.fc45", "")],
            ..Default::default()
        };
        let p = undo_plan(&t);
        assert_eq!(
            p.ops,
            vec![(Op::Remove, vec!["foo-1.0-1.fc45.x86_64".to_owned()]), (Op::Install, vec!["bar-2:3.1-2.fc45.x86_64".to_owned()]), (Op::Downgrade, vec!["expat-2.8.3-1.fc45.x86_64".to_owned()])]
        );
        assert_eq!(what(&t), "Updated 1, installed 1, removed 1");
    }
}
