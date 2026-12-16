//! The Maintenance section (Arch): what CachyOS's own updater
//! (arch-update) does after an update, done here instead. Its rows, in a
//! fixed order with those that need something first: Arch's news since
//! the last update, a kernel replaced (restart to use it), settings files
//! a package left beside the person's own (`.pacnew`), packages nothing
//! needs, old packages in pacman's cache, services still running
//! libraries an update replaced, and CachyOS's updater checking on its
//! own too. The selected row's details and its action beside the list.

use std::rc::Rc;

use olo_kit::{
    ClickEvent, Cx, Element, FontWeight, IntoElement as _, ParentElement as _, ScrollHandle, Styled as _, div, metrics as m, px, style, theme,
    widgets::{Button, Column, ColumnListView, ListModel, ScrollView, StringView, open_alert},
};
use olo_system::dnf;

use crate::{
    Msg as AppMsg, OsUpdates, arch, helper,
    review::{self, Op, Plan},
    updates::{field, heading, link, text},
    words,
};

/// A row of the section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    News,
    Restart,
    Pacnew,
    Orphans,
    Cache,
    Services,
    Cachy,
}

#[derive(Clone)]
pub enum Msg {
    Selected,
    /// The cache was cleaned (what it freed), or why not.
    Cleaned(Result<u64, String>),
    /// Services restarted (those that were), or why not.
    Restarted(Result<Vec<String>, String>),
    /// CachyOS's updater's checks turned off, or why not.
    CachyOff(Result<(), String>),
    /// Something under way (the cache being cleaned).
    Busy(String),
}

pub struct State {
    list: ListModel,
    pub selected: Option<Row>,
    scroll: ScrollHandle,
    /// What's being done now.
    pub busy: Option<String>,
    /// Services still running a library the last update replaced.
    pub services: Vec<String>,
    rows: Rc<Vec<Row>>,
}

impl Default for State {
    fn default() -> State {
        State { list: ListModel::new(false), selected: None, scroll: ScrollHandle::new(), busy: None, services: Vec::new(), rows: Rc::default() }
    }
}

/// Whether CachyOS's updater is installed.
fn cachy_update_installed() -> bool {
    arch::real() && (std::path::Path::new("/usr/bin/cachy-update").exists() || std::path::Path::new("/usr/bin/arch-update").exists())
}

/// A row's name, what it says now, and whether it needs something.
fn row_words(app: &OsUpdates, row: Row) -> (String, String, bool) {
    let Some(a) = &app.arch else { return (String::new(), String::new(), false) };
    let c = &a.care;
    match row {
        Row::News => {
            let unread = c.unread_news().len();
            let said = match &c.news {
                Err(_) => olo_kit::words::tr("Couldn’t be read").to_owned(),
                Ok(_) if unread > 0 => olo_kit::words::count(unread as u64, "1 since the last update", "{n} since the last update").to_string(),
                Ok(_) => olo_kit::words::tr("None since the last update").to_owned(),
            };
            (olo_kit::words::tr("Arch news").into(), said, unread > 0)
        }
        Row::Restart => {
            if c.kernel_replaced {
                (olo_kit::words::tr("Restart").into(), olo_kit::words::tr("The kernel was updated: restart to use it").into(), true)
            } else {
                (olo_kit::words::tr("Restart").into(), olo_kit::words::tr("Not needed").into(), false)
            }
        }
        Row::Pacnew => {
            let n = c.pacnew.len();
            let said = if n == 0 { olo_kit::words::tr("None to merge").to_owned() } else { olo_kit::words::count(n as u64, "1 file to merge", "{n} files to merge").to_string() };
            (olo_kit::words::tr("Settings files").into(), said, n > 0)
        }
        Row::Orphans => {
            let n = c.orphans.len();
            let size: u64 = c.orphans.iter().map(|p| p.isize).sum();
            let said = if n == 0 { olo_kit::words::tr("None").to_owned() } else { format!("{}, {}", olo_kit::words::count(n as u64, "1 package", "{n} packages"), dnf::size_words(size)) };
            (olo_kit::words::tr("Packages nothing needs").into(), said, n > 0)
        }
        Row::Cache => {
            let size: u64 = c.cache.iter().map(|f| f.size).sum::<u64>() + c.leftovers.iter().map(|(_, n)| n).sum::<u64>();
            let said = if c.cache.is_empty() && c.leftovers.is_empty() { olo_kit::words::tr("Nothing to clean").to_owned() } else { olo_kit::tr!("{} can go", dnf::size_words(size)) };
            (olo_kit::words::tr("Package cache").into(), said, size >= 1 << 30)
        }
        Row::Services => {
            let n = app.care.services.len();
            let said = if n == 0 {
                olo_kit::words::tr("Checked after each update").to_owned()
            } else {
                olo_kit::words::count(n as u64, "1 runs replaced libraries", "{n} run replaced libraries").to_string()
            };
            (olo_kit::words::tr("Services").into(), said, n > 0)
        }
        Row::Cachy => {
            // (A choice, not a fault: never counted as needing something.)
            let said = if c.cachy_timer { olo_kit::words::tr("Checks once a day") } else { olo_kit::words::tr("Its checks are off") };
            (olo_kit::words::tr("CachyOS’s updater").into(), said.into(), false)
        }
    }
}

/// The rows, those that need something first, each group in its fixed
/// order.
fn rows(app: &OsUpdates) -> Vec<Row> {
    let mut all = vec![Row::News, Row::Restart, Row::Pacnew, Row::Orphans, Row::Cache, Row::Services];
    if cachy_update_installed() || app.arch.as_ref().is_some_and(|a| a.care.cachy_timer) {
        all.push(Row::Cachy);
    }
    let (mut first, rest): (Vec<Row>, Vec<Row>) = all.into_iter().partition(|r| row_words(app, *r).2);
    first.extend(rest);
    first
}

impl State {
    /// New things read: the rows again, the selection kept on its row.
    pub fn took(app: &mut OsUpdates) {
        let rows = rows(app);
        let at = app.care.selected.and_then(|s| rows.iter().position(|r| *r == s));
        app.care.rows = Rc::new(rows);
        let mut st = app.care.list.state_mut();
        st.selected.clear();
        if let Some(r) = at {
            st.select(r);
        }
    }

    /// How many rows need something (the sidebar's count).
    pub fn needing(app: &OsUpdates) -> usize {
        app.care.rows.iter().filter(|r| row_words(app, **r).2).count()
    }
}

pub fn message(app: &mut OsUpdates, msg: Msg, cx: &mut Cx<OsUpdates>) {
    match msg {
        Msg::Selected => {
            let row = app.care.list.state().single();
            app.care.selected = row.and_then(|r| app.care.rows.get(r)).copied();
        }
        Msg::Cleaned(r) => {
            app.care.busy = None;
            match r {
                Ok(freed) => app.say(olo_kit::tr!("The cache was cleaned: {} freed.", dnf::size_words(freed)), false),
                Err(e) => app.say(olo_kit::tr!("The cache wasn’t cleaned: {}", crate::review::plainly(e)), true),
            }
            app.load(false, cx);
        }
        Msg::Restarted(r) => {
            app.care.busy = None;
            match r {
                Ok(done) => {
                    app.care.services.retain(|s| !done.contains(s));
                    app.say(olo_kit::words::count(done.len() as u64, "1 service restarted.", "{n} services restarted."), false);
                }
                Err(e) => app.say(e, true),
            }
            State::took(app);
        }
        Msg::Busy(what) => app.care.busy = Some(what),
        Msg::CachyOff(r) => {
            app.care.busy = None;
            match r {
                Ok(()) => {
                    app.say("CachyOS’s updater no longer checks: open OS Updates to see what’s waiting.", false);
                    app.load(false, cx);
                }
                Err(e) => app.say(olo_kit::tr!("CachyOS’s updater’s checks couldn’t be turned off: {}", e), true),
            }
        }
    }
}

pub fn command(app: &mut OsUpdates, command: &str, cx: &mut Cx<OsUpdates>) -> bool {
    match command {
        "remove-orphans" => remove_orphans(app, cx),
        "clean-cache" => clean_cache(app, cx),
        "restart-services" => restart_services(app, cx),
        "cachy-off" => cachy_off(app, cx),
        _ => return false,
    }
    cx.invalidate();
    true
}

/// Review removing the packages nothing needs (and what only they need).
fn remove_orphans(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) {
    let Some(a) = &app.arch else { return };
    let names: Vec<String> = a.care.orphans.iter().map(|p| p.name.clone()).collect();
    if names.is_empty() {
        return;
    }
    let title = olo_kit::words::count(names.len() as u64, "Remove 1 Package Nothing Needs", "Remove {n} Packages Nothing Needs").to_string();
    review::open(Plan { title: title.clone(), ops: vec![(Op::Remove, names)], release: None, offline_only: false, comment: title, arch: Some(review::ArchPlan::default()) }, cx.messenger());
}

/// Ask, then take what can go out of pacman's cache.
fn clean_cache(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) {
    let Some(a) = &app.arch else { return };
    if (a.care.cache.is_empty() && a.care.leftovers.is_empty()) || app.care.busy.is_some() {
        return;
    }
    let mut files: Vec<String> =
        a.care.cache.iter().flat_map(|c| [c.path.display().to_string(), format!("{}.sig", c.path.display())]).filter(|p| std::path::Path::new(p).symlink_metadata().is_ok()).collect();
    files.extend(a.care.leftovers.iter().map(|(p, _)| p.display().to_string()));
    let size: u64 = a.care.cache.iter().map(|c| c.size).sum();
    // An interrupted download may be the only file to clean up.
    let mut message = if a.care.cache.is_empty() {
        format!("{}\n\n", olo_kit::words::tr("Clean pacman’s package cache?"))
    } else {
        olo_kit::tr!(
            "Clean pacman’s package cache?\n\n{} of old packages are removed: every version of each installed package but its newest {}, and every version of a package no longer installed. A package removed can’t be put back from the cache without downloading it again.",
            dnf::size_words(size),
            arch::CACHE_KEEPS
        ) + " "
    };
    if !a.care.leftovers.is_empty() {
        message.push_str(&olo_kit::words::count(a.care.leftovers.len() as u64, "Remove the partial file from 1 interrupted download.", "Remove the partial files from {n} interrupted downloads."));
    }
    let message = message.trim_end().to_owned();
    let to = cx.messenger();
    open_alert(cx, "Clean Package Cache", "warning", &message, &["Cancel", "Clean"], move |choice, _| {
        if *choice == Some(1) {
            let files = files.clone();
            let to = to.clone();
            to.send(AppMsg::Care(Msg::Busy(olo_kit::words::tr("Cleaning the cache…").into())));
            std::thread::spawn(move || {
                let r = helper::pacman(helper::Pacman::Clean { files }, &mut |_| olo_pacman::alpm::NO, &helper::Stop::default()).map(|e| e.freed);
                to.send(AppMsg::Care(Msg::Cleaned(r)));
            });
        }
    });
}

/// Restart the services still running replaced libraries (systemd asks
/// polkit, which asks the person).
fn restart_services(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) {
    if app.care.services.is_empty() || app.care.busy.is_some() {
        return;
    }
    if !arch::may_change() {
        app.say(dnf::why_not(), true);
        return;
    }
    let services = app.care.services.clone();
    app.care.busy = Some(olo_kit::words::tr("Restarting the services…").into());
    cx.work(
        move || {
            let mut done = Vec::new();
            for s in &services {
                olo_system::systemd::restart(s).map_err(|e| olo_kit::tr!("{} couldn’t be restarted: {}", s, e))?;
                done.push(s.clone());
            }
            Ok(done)
        },
        |r| AppMsg::Care(Msg::Restarted(r)),
    );
}

/// Turn off CachyOS's updater's own checks and notices (its timer).
fn cachy_off(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) {
    if !arch::real() || app.care.busy.is_some() {
        return;
    }
    app.care.busy = Some(olo_kit::words::tr("Turning off CachyOS’s updater’s checks…").into());
    cx.work(|| olo_system::systemd::user_disable(arch::CACHY_TIMER).map_err(|e| e.to_string()), |r| AppMsg::Care(Msg::CachyOff(r)));
}

/// The section.
pub fn body(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) -> Element {
    let columns: Rc<[Column]> = Rc::from(vec![Column::new("What", 200.0), Column::new("Now", 300.0)]);
    let rows = app.care.rows.clone();
    let n = rows.len();
    let list = ColumnListView::new(cx, "care-list", &app.care.list, columns, n, move |v: &OsUpdates, cell, g| {
        let Some(row) = rows.get(cell.row) else { return };
        let (name, said, needs) = row_words(v, *row);
        if cell.column == 0 {
            cell.text(g, name);
        } else if needs && !cell.selected {
            cell.text_with(g, said, style::ui_font(FontWeight::BOLD), cell.text_color);
        } else if needs {
            cell.text(g, said);
        } else {
            let p = theme::palette();
            let color = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
            cell.text_with(g, said, style::ui_font(FontWeight::NORMAL), color);
        }
    })
    .empty_text("Nothing read yet.")
    .on_select(cx.listener(|v: &mut OsUpdates, _: &(), cx| {
        message(v, Msg::Selected, cx);
        cx.invalidate();
    }))
    .into_element();
    let foot = div().flex().items_center().gap(px(m::SPACING)).child(div().flex_1().min_w_0().child(match &app.care.busy {
        Some(b) => StringView::new(b.clone()).dim(true).into_element(),
        None => app.status(cx),
    }));
    let at = app.details_at(cx);
    div().size_full().flex().flex_col().gap(px(m::SPACING)).child(crate::list_and_details(at, list, || details(app, cx))).child(foot).into_element()
}

/// A button for the details, its command run on the app.
fn action(label: &'static str, id: &str, enabled: bool, command: &'static str, cx: &mut Cx<OsUpdates>) -> Element {
    div()
        .pt(px(m::SPACING))
        .flex()
        .child(Button::new(label).id(id.to_owned()).enabled(enabled).on_click(cx.listener(move |v: &mut OsUpdates, _: &ClickEvent, cx| {
            v.run(command, cx);
        })))
        .into_element()
}

fn details(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) -> Element {
    let p = theme::palette();
    let busy = app.care.busy.is_some() || app.loading.is_some();
    let content: Element = match (app.care.selected, app.arch.clone()) {
        (Some(row), Some(a)) => {
            let c = &a.care;
            let mut col = div().flex().flex_col().gap(px(m::TIGHT));
            let (name, _, _) = row_words(app, row);
            col = col.child(StringView::new(name).bold(true).size(style::TITLE_SIZE).height(style::line_row(style::TITLE_SIZE)).wrap(true));
            match row {
                Row::News => {
                    col = col.child(text("Arch’s news says when an update needs something done by hand. Read what’s new before updating."));
                    match &c.news {
                        Err(e) => col = col.child(StringView::new(olo_kit::tr!("The news couldn’t be read: {}", e)).dim(true).wrap(true)),
                        Ok(news) => {
                            let unread = c.unread_news();
                            if !unread.is_empty() {
                                col = col.child(heading("Since the Last Update"));
                                for n in &unread {
                                    col = col.child(news_item(n));
                                }
                            }
                            let earlier: Vec<_> = news.iter().filter(|n| !unread.contains(n)).take(6).collect();
                            if !earlier.is_empty() {
                                col = col.child(heading("Earlier"));
                                for n in earlier {
                                    col = col.child(news_item(n));
                                }
                            }
                        }
                    }
                }
                Row::Restart => {
                    if c.kernel_replaced {
                        col = col.child(text("An update replaced the running kernel. Until the computer restarts, drivers that aren’t loaded yet (a USB device plugged in) can’t load."));
                        col = col.child(action("Restart Now…", "restart", true, "restart", cx));
                    } else {
                        col = col.child(text("The computer runs the newest kernel installed."));
                    }
                }
                Row::Pacnew => {
                    col = col.child(text(
                        "When a package brings a new version of a settings file that was changed here, the change is kept and the package’s version is put beside it (.pacnew). Compare the two, merge what’s new, then remove the .pacnew file. A .pacsave file is a changed one kept aside when its package was removed, or when the package’s version took its place.",
                    ));
                    if c.pacnew.is_empty() {
                        col = col.child(StringView::new("None now.").dim(true));
                    }
                    for f in &c.pacnew {
                        let other = f.other.clone();
                        col = col.child(
                            div()
                                .pt(px(m::TIGHT))
                                .flex()
                                .flex_col()
                                .child(StringView::new(f.other.display().to_string()).wrap(true))
                                .child(StringView::new(olo_kit::tr!("From {}", f.package)).dim(true).small(true))
                                .child(div().flex().child(olo_kit::widgets::LinkButton::new("Show in Tracker").on_click(move |_, _| {
                                    if let Err(e) = olo_kit::tracker::open(&other) {
                                        tracing::warn!("open {} in Tracker: {e}", other.display());
                                    }
                                }))),
                        );
                    }
                }
                Row::Orphans => {
                    col = col.child(text("Installed only because another package needed them, and nothing installed needs them now."));
                    if !c.orphans.is_empty() {
                        col = col.child(heading(olo_kit::words::count(c.orphans.len() as u64, "1 Package", "{n} Packages")));
                        let mut names = div().flex().flex_col();
                        for o in c.orphans.iter().take(40) {
                            names = names.child(
                                div()
                                    .flex()
                                    .gap(px(m::TIGHT))
                                    .child(div().flex_1().min_w_0().child(StringView::new(o.name.clone()).cut(true)))
                                    .child(StringView::new(dnf::size_words(o.isize)).dim(true)),
                            );
                        }
                        if c.orphans.len() > 40 {
                            names = names.child(StringView::new(olo_kit::tr!("and {} more", c.orphans.len() - 40)).dim(true));
                        }
                        col = col.child(names);
                    }
                    col = col.child(action("Remove These Packages…", "remove-orphans", !c.orphans.is_empty() && !busy, "remove-orphans", cx));
                }
                Row::Cache => {
                    let size: u64 = c.cache.iter().map(|f| f.size).sum();
                    col = col.child(text(olo_kit::tr!(
                        "pacman keeps every package it downloads, to go back to an older version without downloading it. Cleaning keeps the newest {} versions of each installed package.",
                        arch::CACHE_KEEPS
                    )));
                    if !c.cache.is_empty() || c.leftovers.is_empty() {
                        col = col.child(field("Packages", text(olo_kit::tr!("{} in {}", dnf::size_words(size), words::count(c.cache.len(), "package", "packages")))));
                    }
                    if !c.leftovers.is_empty() {
                        let left: u64 = c.leftovers.iter().map(|(_, n)| n).sum();
                        let what = olo_kit::words::count(c.leftovers.len() as u64, "1 interrupted download", "{n} interrupted downloads");
                        col = col.child(field("Leftovers", text(format!("{what}, {}", dnf::size_words(left)))));
                    }
                    let root = arch::root();
                    let folders: Vec<String> =
                        a.config.cache_dirs.iter().map(|d| d.strip_prefix(&root).map_or_else(|_| d.clone(), |p| std::path::Path::new("/").join(p)).display().to_string()).collect();
                    col = col.child(field("Folder", text(folders.join("\n"))));
                    col = col.child(action("Clean Package Cache…", "clean-cache", (!c.cache.is_empty() || !c.leftovers.is_empty()) && !busy, "clean-cache", cx));
                }
                Row::Services => {
                    col = col.child(text("After an update, a service that was running still uses the libraries it started with until it restarts. OS Updates finds them as each update ends."));
                    for s in &app.care.services {
                        col = col.child(StringView::new(s.clone()));
                    }
                    col = col.child(action("Restart These Services", "restart-services", !app.care.services.is_empty() && !busy, "restart-services", cx));
                }
                Row::Cachy => {
                    col = col.child(text(if c.cachy_timer {
                        "cachy-update checks daily. If OS Updates also checks automatically, you may get two notices. You can still run cachy-update in Terminal if you turn off its checks."
                    } else {
                        "Automatic checks are off for cachy-update. You can still run it in Terminal."
                    }));
                    col = col.child(action("Turn Off Its Checks", "cachy-off", c.cachy_timer && !busy, "cachy-off", cx));
                }
            }
            col.into_element()
        }
        _ => StringView::new("Select a row to see what it is and what can be done.").dim(true).wrap(true).into_element(),
    };
    let inner = div().w_full().p(px(m::SPACING)).child(content);
    crate::well(cx, p.document_background, ScrollView::new(&app.care.scroll).border(false).auto_hide(true).background(p.document_background).child(inner))
}

fn news_item(n: &olo_pacman::care::News) -> Element {
    div()
        .pt(px(m::TIGHT))
        .flex()
        .flex_col()
        .child(StringView::new(n.time().map(words::date).unwrap_or_default()).dim(true).small(true))
        .child(if n.link.is_empty() { text(n.title.clone()) } else { link(n.title.clone(), n.link.clone()) })
        .into_element()
}
