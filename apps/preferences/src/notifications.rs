//! Notifications: Do Not Disturb (now, and every day at set times), how
//! long banners stay, how the history fades away, and what each app's
//! notifications may do. A watcher reads changes to `notifications.json`
//! from Deskbar and the notifications service.

use std::{
    rc::Rc,
    sync::{
        Arc,
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant, SystemTime},
};

use olo_kit::{
    Cx, FontWeight, ParentElement as _, SharedString, Styled as _, WindowCx, div, metrics as m, px, style,
    widgets::{Button, CheckBox, Column, ColumnListView, MenuField, StringView, TabView},
};
use olo_protocol::{AppNotifications, ClockSettings, NotificationSettings};

use crate::{
    Msg, PanelView,
    form::Ui,
    panel,
    windows::{AppList, section, tabbed},
};

const WIDTH: f32 = 550.0;
const PAGE: f32 = crate::windows::page_width(WIDTH);

/// What the watcher hands over: the settings and the apps known to have
/// sent notifications.
type Loaded = (NotificationSettings, Vec<String>);

pub struct State {
    settings: Option<NotificationSettings>,
    pub telegram: bool,
    opened: Option<NotificationSettings>,
    apps: Vec<String>,
    rx: Receiver<Loaded>,
    /// Our own last change: the watcher's echoes of older files are
    /// ignored for a moment after it.
    edited: Option<Instant>,
    /// The settings and the history, followed as they change while the
    /// panel is open (`olo_kit::watch`).
    _watch: Option<olo_kit::watch::Watch>,
    tab: usize,
    /// A frame is due as Do Not Disturb's minutes count down.
    ticking: bool,
}

impl State {
    pub fn new(_cx: &mut Cx<PanelView>) -> State {
        let (tx, rx) = channel();
        // Tests (the layout lint): the defaults and apps with long names,
        // not this account's files.
        if cfg!(test) {
            drop(tx);
            let apps = ["Telegram", "Google Chrome", "Olo Passwords", "Microsoft Teams (work or school)", "Visual Studio Code - Insiders"].map(str::to_owned).to_vec();
            return State { telegram: false, opened: None, settings: Some(NotificationSettings::default()), apps, rx, edited: None, _watch: None, tab: 0, ticking: false };
        }
        let proxy = olo_kit::proxy();
        let read = Arc::new(move || {
            // The settings, and the history (for apps new to it).
            let _ = tx.send((NotificationSettings::load(), known_apps()));
            proxy.send(Msg::Redraw);
        });
        let now = read.clone();
        std::thread::Builder::new().name("notifications-read".into()).spawn(move || now()).expect("thread");
        let history = olo_kit::state_dir().join("notifications").join("history.json");
        let watch = olo_kit::watch::watch([NotificationSettings::path(), history], move |_| read());
        State { telegram: false, opened: None, settings: None, apps: Vec::new(), rx, edited: None, _watch: watch, tab: 0, ticking: false }
    }
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::Notifications(st) => Some(st),
        _ => None,
    }
}

/// A change to the settings, saved (off the UI thread).
fn change(v: &mut PanelView, f: impl FnOnce(&mut NotificationSettings)) {
    let Some(st) = state_of(v) else { return };
    let Some(s) = st.settings.as_mut() else { return };
    let before = s.clone();
    f(s);
    if *s == before {
        return;
    }
    st.edited = Some(Instant::now());
    let s = s.clone();
    std::thread::spawn(move || {
        if let Err(e) = s.save() {
            tracing::warn!("notification settings: {e}");
        }
    });
}

/// A control's change to the settings.
fn set<T: Clone + 'static>(ui: &Ui, f: impl Fn(&mut NotificationSettings, T) + 'static) -> impl Fn(&T, &mut WindowCx) + 'static {
    ui.on_view(move |v, value: &T, cx| {
        change(v, |s| f(s, value.clone()));
        cx.notify();
    })
}

fn check(ui: &mut Ui, label: impl Into<SharedString>, on: bool, f: impl Fn(&mut NotificationSettings, bool) + 'static) {
    let c = CheckBox::new(label, on).height(m::CONTROL_HEIGHT).enabled(ui.enabled()).on_toggle(set(ui, f));
    ui.add(c);
}

/// Apps that have sent notifications (from the history), by name.
fn known_apps() -> Vec<String> {
    let path = olo_kit::state_dir().join("notifications").join("history.json");
    let v: serde_json::Value = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut apps: Vec<String> = v.as_array().into_iter().flatten().filter_map(|e| e["app"].as_str()).filter(|a| !a.is_empty()).map(str::to_owned).collect();
    apps.sort_by_key(|a| a.to_lowercase());
    apps.dedup();
    apps
}

/// "10:30 PM" or "22:30", as the clock shows times.
fn time_text(clock: &ClockSettings, minute: u16) -> String {
    olo_kit::when::civil_time(minute as u32 / 60, minute as u32 % 60, None, clock.twenty_four_hour)
}

/// A time of day in half hours.
fn time_menu(ui: &mut Ui, id: &str, label: &str, clock: &ClockSettings, value: u16, f: fn(&mut (u16, u16), u16)) -> MenuField {
    let names: Vec<SharedString> = (0..48).map(|i| time_text(clock, i * 30).into()).collect();
    let divider = f32::from(style::text_width(label.to_owned(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) + 8.0;
    let on = set(ui, move |s, i: usize| {
        if let Some(sched) = s.schedule.as_mut() {
            f(sched, i as u16 * 30);
        }
    });
    MenuField::new(id.to_owned(), names, (value / 30).min(47) as usize).label(label.to_owned()).divider(divider).width(divider + 130.0).on_change(on)
}

pub fn ui(ui: &mut Ui, st: &mut State) {
    while let Ok((settings, apps)) = st.rx.try_recv() {
        if st.edited.is_none_or(|t| t.elapsed() > Duration::from_millis(1500)) {
            st.settings = Some(settings);
        }
        st.apps = apps;
    }
    let Some(s) = st.settings.clone() else {
        ui.note("Reading…");
        return;
    };
    if st.telegram {
        telegram(ui, st, &s);
        return;
    }
    let items = ui.collect(|ui| match st.tab {
        1 => history(ui, &s),
        2 => apps_ui(ui, st, &s),
        _ => alerts(ui, st, &s),
    });
    let names = ["Alerts", "History", "Applications"].map(SharedString::from);
    let tabs = TabView::new("notification-tabs", names.to_vec(), st.tab).on_select(ui.on_view(|v, i: &usize, cx| {
        if let Some(st) = state_of(v) {
            st.tab = *i;
            cx.notify();
        }
    }));
    tabbed(ui, tabs, items, WIDTH);
}

fn quiet_hours(ui: &mut Ui, st: &mut State, s: &NotificationSettings, title: &str) {
    let clock = ui.s.clock.clone();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let quiet = ui.collect(|ui| {
        let on = s.dnd && s.dnd_until.is_none_or(|t| now < t);
        let label = match s.dnd_until {
            Some(t) if on => {
                // Counting down: shown again as the next minute goes.
                if !st.ticking {
                    st.ticking = true;
                    let wait = Duration::from_secs(t.saturating_sub(now) % 60 + 1);
                    ui.cx.after_do(wait, |v, cx| {
                        if let Some(st) = state_of(v) {
                            st.ticking = false;
                        }
                        cx.notify();
                    });
                }
                olo_kit::words::count(t.saturating_sub(now).div_ceil(60), "Do Not Disturb (for 1 more minute)", "Do Not Disturb (for {n} more minutes)")
            }
            _ => olo_kit::words::tr("Silence banners and sounds").to_owned(),
        };
        check(ui, label, on, |s, on| {
            s.dnd = on;
            s.dnd_until = None;
        });
        check(ui, "Every day at set times", s.schedule.is_some(), |s, daily| s.schedule = daily.then_some((22 * 60, 7 * 60)));
        if let Some((from, to)) = s.schedule {
            let from = time_menu(ui, "dnd-from", olo_kit::words::tr("From:"), &clock, from, |s, v| s.0 = v);
            let to = time_menu(ui, "dnd-to", olo_kit::words::tr_keyed("Until:", "to:"), &clock, to, |s, v| s.1 = v);
            // (Under the check box's words, not two points past them.)
            ui.add(div().flex().flex_row().gap(px(m::SPACING)).pl(px(m::MARK_SIZE + m::MARK_GAP)).child(from).child(to));
        }
        check(ui, "While sharing or recording the screen", s.while_sharing, |s, v| s.while_sharing = v);
        ui.note(if s.while_sharing { "Errors still appear unless you’re sharing or recording." } else { "Errors still appear." });
    });
    section(ui, title, quiet);
}

/// The Telegram pane edits Olo's quiet hours. Reverting them must leave
/// banner duration, history and per-app choices alone.
fn telegram(ui: &mut Ui, st: &mut State, s: &NotificationSettings) {
    quiet_hours(ui, st, s, "Olo notifications");
    ui.add(
        div()
            .flex()
            .items_center()
            .gap(px(m::SPACING))
            .child(div().flex_1().min_w_0().child(StringView::new("Banners, history and app overrides").wrap(true)))
            .child(Button::new("Notifications…").on_click(|_, _| crate::prefs().open("notifications"))),
    );
    ui.add(olo_kit::widgets::separator());
    let opened = st.opened.get_or_insert_with(|| s.clone());
    let button = |label: &'static str, from: &NotificationSettings| {
        let (dnd, until, schedule, sharing) = (from.dnd, from.dnd_until, from.schedule, from.while_sharing);
        let changed = (s.dnd, s.dnd_until, s.schedule, s.while_sharing) != (dnd, until, schedule, sharing);
        Button::new(label).enabled(changed).on_click(ui.on_click_view(move |v, cx| {
            change(v, |s| {
                s.dnd = dnd;
                s.dnd_until = until;
                s.schedule = schedule;
                s.while_sharing = sharing;
            });
            cx.notify();
        }))
    };
    ui.add(div().flex().gap(px(m::SPACING)).child(button("Defaults", &NotificationSettings::default())).child(button("Revert", opened)));
}

fn alerts(ui: &mut Ui, st: &mut State, s: &NotificationSettings) {
    quiet_hours(ui, st, s, "Do Not Disturb");
    let divider = crate::form::divider_for(&["Show banners for:", "Bell count colour:", "Fade over:"]);
    let banners = ui.collect(|ui| {
        // 0: never (errors still show).
        const BANNER_SECONDS: [u32; 6] = [3, 6, 10, 20, 30, 0];
        let mut names: Vec<SharedString> = BANNER_SECONDS.iter().map(|&s| if s == 0 { "Never".into() } else { seconds_text(s).into() }).collect();
        let i = match BANNER_SECONDS.iter().position(|&c| c == s.seconds) {
            Some(i) => i,
            None => {
                names.push(seconds_text(s.seconds).into());
                names.len() - 1
            }
        };
        let on = set(ui, |s, i: usize| {
            if let Some(&c) = BANNER_SECONDS.get(i) {
                s.seconds = c;
            }
        });
        ui.add(MenuField::new("banner-seconds", names, i).label("Show banners for:").divider(divider).width(PAGE).on_change(on));
        if s.seconds == 0 {
            ui.note("Only errors show. Other notifications go to History.");
        }
        // The count on the tray's bell: the look's own blue (the colour
        // of unread, as the dots are), or a hue.
        let hues = olo_theme::Hue::ALL;
        let names: Vec<SharedString> = std::iter::once("The look's own").chain(hues.iter().map(|h| h.name())).map(SharedString::from).collect();
        let at = s.badge.and_then(|b| hues.iter().position(|h| *h == b)).map_or(0, |i| i + 1);
        let on = set(ui, move |s, i: usize| s.badge = i.checked_sub(1).and_then(|i| hues.get(i).copied()));
        ui.add(MenuField::new("bell-badge", names, at).label("Bell count colour:").divider(divider).width(PAGE).on_change(on));
        // Unread dots belong to the desktop. Keep these two changes on
        // its undo stack. The other controls write notifications.json.
        const DOT_SECONDS: [u32; 7] = [1, 2, 3, 5, 10, 20, 30];
        let (fades, seconds) = (ui.s.unread_dot_fades, ui.s.unread_dot_fade_seconds);
        let mut names: Vec<SharedString> = DOT_SECONDS.iter().map(|&s| seconds_text(s).into()).collect();
        let i = match DOT_SECONDS.iter().position(|&c| c == seconds) {
            Some(i) => i,
            None => {
                names.push(seconds_text(seconds).into());
                names.len() - 1
            }
        };
        let on = ui.edit(|s, i: usize| {
            if let Some(&c) = DOT_SECONDS.get(i) {
                s.unread_dot_fade_seconds = c;
            }
        });
        ui.add(CheckBox::new("Fade unread dots after viewing", fades).id("dot-fades").height(m::CONTROL_HEIGHT).on_toggle(ui.edit(|s, v: bool| s.unread_dot_fades = v)));
        ui.add(MenuField::new("dot-fade-seconds", names, i).label("Fade over:").divider(divider).width(PAGE).enabled(fades).on_change(on));
    });
    section(ui, "Banners and Deskbar", banners);
}

fn history(ui: &mut Ui, s: &NotificationSettings) {
    let read = ui.collect(|ui| {
        check(ui, "Move read notifications to Cleared", s.fade, |s, v| s.fade = v);
        const CHOICES: [u32; 8] = [15, 30, 60, 120, 240, 480, 1440, 10080];
        let mut names: Vec<SharedString> = CHOICES.iter().map(|&m| duration_text(m).into()).collect();
        let i = match CHOICES.iter().position(|&c| c == s.fade_minutes) {
            Some(i) => i,
            None => {
                names.push(duration_text(s.fade_minutes).into());
                names.len() - 1
            }
        };
        let on = set(ui, |s, i: usize| {
            if let Some(&c) = CHOICES.get(i) {
                s.fade_minutes = c;
            }
        });
        ui.add(MenuField::new("fade-minutes", names, i).label("After:").width(PAGE).enabled(s.fade).on_change(on));
        ui.note(if s.fade { "Unread notifications stay in the list." } else { "Olo keeps the last 200 until you clear them." });
    });
    section(ui, "Read notifications", read);
    let repeated = ui.collect(|ui| {
        check(ui, "Keep only the latest matching notification", s.one_of_each, |s, v| s.one_of_each = v);
        ui.note("Olo matches the app, title and text.");
    });
    section(ui, "Repeated notifications", repeated);
}

fn duration_text(minutes: u32) -> String {
    use olo_kit::words::count;
    match minutes {
        m if m > 0 && m % 10080 == 0 => count(u64::from(m / 10080), "1 week", "{n} weeks"),
        m if m > 0 && m % 1440 == 0 => count(u64::from(m / 1440), "1 day", "{n} days"),
        m if m > 0 && m % 60 == 0 => count(u64::from(m / 60), "1 hour", "{n} hours"),
        m => count(u64::from(m), "1 minute", "{n} minutes"),
    }
}

/// "6 seconds", in the person's language.
fn seconds_text(s: u32) -> String {
    olo_kit::words::count(u64::from(s), "1 second", "{n} seconds")
}

/// Each app's column of choices, as it is now.
fn columns(a: &AppNotifications) -> [bool; 3] {
    [a.banners, a.sounds, a.history]
}

/// App `app`'s choices with column `k` set to `v` (none kept for an app
/// with the defaults).
fn set_column(s: &mut NotificationSettings, app: &str, k: usize, v: bool) {
    let mut a = s.app(app);
    *[&mut a.banners, &mut a.sounds, &mut a.history][k] = v;
    if a == AppNotifications::default() {
        s.apps.remove(app);
    } else {
        s.apps.insert(app.to_owned(), a);
    }
}

/// All Apps stays in the same columns as the rows it controls, including
/// when the user drags a column. Filtering only narrows the individual rows.
fn apps_ui(ui: &mut Ui, st: &State, s: &NotificationSettings) {
    let table = AppList::get(ui);
    let query = table.query(ui);
    let mut apps: Vec<String> = st.apps.iter().chain(s.apps.keys()).cloned().collect();
    apps.sort_by_cached_key(|a| (a.to_lowercase(), a.clone()));
    apps.dedup();
    let visible: Vec<_> = apps.iter().filter(|app| app.to_lowercase().contains(&query)).cloned().collect();
    let labels = ["Banners", "Sounds", "History"];
    let switches = labels.map(|s| Column::new(s, 88.0).center().no_sort().fits_title());
    let available = PAGE - olo_kit::widgets::SCROLL_BAR - m::STACK;
    let app_width = (available - switches.iter().map(|c| c.width).sum::<f32>()).max(130.0);
    let mut headings = vec![Column::new("Application", app_width)];
    headings.extend(switches);
    let mut rows = visible.clone();
    if !visible.is_empty() {
        rows.insert(0, olo_kit::words::tr("All Apps").to_owned());
    }
    let empty = if apps.is_empty() { "Apps appear here once they have sent a notification." } else { "No matching apps" };
    let mut list = ColumnListView::new(ui.cx, "notification-apps", &table.model, headings, rows.len(), move |_: &PanelView, cell, g| {
        if cell.column == 0 {
            cell.text(g, rows[cell.row].clone());
        }
    })
    .empty_text(empty);
    let mut ids = Vec::new();
    if !visible.is_empty() {
        ids.push(String::new());
        let apps = Rc::new(apps);
        for (k, label) in labels.iter().enumerate() {
            let on = apps.iter().filter(|app| columns(&s.app(app))[k]).count();
            let names = apps.clone();
            let toggle = set(ui, move |s, v: bool| {
                for app in names.iter() {
                    set_column(s, app, k, v);
                }
            });
            let name = format!("{} · {}", olo_kit::words::tr("All Apps"), olo_kit::words::tr(label));
            let mark = CheckBox::new(name, on == apps.len()).mark_only().id(format!("all-apps-{k}")).mixed(on > 0 && on < apps.len()).on_toggle(toggle);
            list = list.over_cell(0, k + 1, div().size_full().flex().items_center().justify_center().child(mark));
        }
    }
    for (i, app) in visible.into_iter().enumerate() {
        for (k, v) in columns(&s.app(&app)).into_iter().enumerate() {
            let name = app.clone();
            let toggle = set(ui, move |s, v: bool| set_column(s, &name, k, v));
            let label = format!("{app} · {}", olo_kit::words::tr(labels[k]));
            let mark = CheckBox::new(label, v).mark_only().id(format!("app-{app}-{k}")).on_toggle(toggle);
            list = list.over_cell(i + 1, k + 1, div().size_full().flex().items_center().justify_center().child(mark));
        }
        ids.push(app);
    }
    table.show(ui, ids, list);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_text(15), "15 minutes");
        assert_eq!(duration_text(60), "1 hour");
        assert_eq!(duration_text(480), "8 hours");
        assert_eq!(duration_text(1440), "1 day");
        assert_eq!(duration_text(10080), "1 week");
        assert_eq!(duration_text(90), "90 minutes");
    }

    #[test]
    fn local_dates_quiet_hours_use_the_pending_choice() {
        crate::test_language::in_language("ja", || {
            olo_kit::clock::set_twenty_four_hour(true);
            let clock = ClockSettings { twenty_four_hour: false, ..Default::default() };
            assert_eq!(time_text(&clock, 22 * 60 + 30), "午後10:30");
        });
    }

    #[test]
    fn times() {
        let mut clock = ClockSettings { twenty_four_hour: true, ..Default::default() };
        assert_eq!(time_text(&clock, 22 * 60 + 30), "22:30");
        clock.twenty_four_hour = false;
        assert_eq!(time_text(&clock, 7 * 60), "7:00 AM");
    }
}
