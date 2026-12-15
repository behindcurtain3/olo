//! The shortcuts sheet: every shortcut of the keyboard profile on one
//! sheet, over everything (Keyboard Shortcuts: ⇧⌘/ on a Mac, Win+Shift+/
//! on Windows, Alt+Shift+/ on BeOS, as a Mac's Help is ⌘?). app_server
//! starts `olo-palette --shortcuts`, which hands it to the running copy.
//! The front app's own come first (its menus' keys, as it shows them;
//! Chrome's, which has no menus to read, from the profile: `app_keys`'
//! Chrome table, sent as Chrome takes them by app_server), then text
//! editing's, then the desktop's (app_server's), each group a
//! card in columns. Esc, a click outside or the keys again put it away.
//!
//! A search field above the cards has the keyboard as the sheet opens, so
//! typing narrows it at once (the kit's search words: words in any order,
//! `"phrases"`, `-word`): a shortcut shows when its title, its card's
//! title and its keys as written ("⌘O", "Tab") together match the query.
//! Exclusions apply to each row. Esc clears the search, then puts the
//! sheet away. The panel keeps the size it has with every card, so it
//! doesn't move while typing.

use olo_kit::{
    Bounds, Child, Cx, Element, FocusHandle, FontWeight, InteractiveElement as _, IntoElement as _, KeyDownEvent, MouseButton, MouseDownEvent, Painter, ParentElement as _, Pixels, Proxy,
    ScrollHandle, Styled as _, View, WindowHandle, agent, commands, div, metrics as m, point, px,
    search::{Query, SearchEvent, SearchField, search_field},
    size,
    style::{self, c},
    theme,
    widgets::{SCROLL_BAR, ScrollView, StringView},
};
use olo_kit_base::masonry;
use olo_protocol::{Chord, Client, KeyboardProfile, Platform, Reply, Request, shortcuts};
use olo_xdg::apps::our_app;

/// One card: a heading and its shortcuts (title, keys as the platform
/// writes them).
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

/// What the sheet shows, learned off the UI thread.
pub struct Learned {
    pub profile: String,
    pub groups: Vec<Group>,
    column: f32,
}

/// Learn the profile and the front app's menus, then send [`Learned`].
pub fn learn(proxy: Proxy) {
    let _ = std::thread::Builder::new().name("palette-sheet".into()).spawn(move || {
        let mut client = Client::connect().ok();
        let mut ask = |r: &Request| client.as_mut().and_then(|c| c.request(r).ok());
        let profile = match ask(&Request::GetSettings) {
            Some(Reply::Settings { settings }) => settings.keyboard.profile,
            _ => KeyboardProfile::default(),
        };
        let front = match ask(&Request::ListWindows) {
            Some(Reply::Windows { windows }) => windows.into_iter().find(|w| w.focused),
            _ => None,
        };
        let app_id = front.as_ref().map(|w| w.app_id.clone());
        let menus = front.and_then(|w| w.pid).and_then(|p| u32::try_from(p).ok()).and_then(commands::menus);
        let active = match ask(&Request::CommandKeys) {
            Some(Reply::CommandKeys { keys }) => keys,
            _ => Vec::new(),
        };
        let groups = groups(&profile, menus.as_ref(), app_id.as_deref(), &active);
        // Measure once on this worker. Reserve the whole chord beside
        // each translated title, even on a card narrowed by a search.
        let font = style::ui_font(FontWeight::NORMAL);
        let bold = style::ui_font(FontWeight::BOLD);
        let mut column = COLUMN;
        for group in &groups {
            column = column.max(f32::from(style::text_width(group.title.clone(), style::PLAIN_SIZE, bold.clone())));
            for (title, keys) in &group.rows {
                let label = style::text_width(title.clone(), style::PLAIN_SIZE, font.clone());
                column = column.max(f32::from(label) + m::SPACING + style::key_combo_column_width(keys));
            }
        }
        proxy.send(Learned { profile: profile.name.clone(), groups, column: column.ceil() });
    });
}

/// Chrome's keys on the sheet, by card: its title and the commands' ids.
const CHROME_CARDS: &[(&str, &[&str])] = &[
    ("Chrome: Tabs and Windows", &["chrome.new-tab", "chrome.reopen-tab", "chrome.close-tab", "chrome.new-window", "chrome.incognito", "chrome.close-window", "chrome.quit"]),
    ("Chrome: Going Places", &["chrome.location", "chrome.back", "chrome.forward", "chrome.home", "chrome.reload", "chrome.hard-reload", "chrome.find-next", "chrome.find-previous"]),
    ("Chrome: View", &["chrome.zoom-in", "chrome.zoom-out", "chrome.actual-size", "chrome.full-screen", "chrome.bookmarks-bar"]),
    ("Chrome: Bookmarks and History", &["chrome.bookmark", "chrome.bookmark-manager", "chrome.history", "chrome.downloads", "chrome.clear-data"]),
    ("Chrome: Developer", &["chrome.devtools", "chrome.console", "chrome.view-source"]),
];

/// The sheet's cards: the front app's menus (by menu; Chrome's keys for a
/// Chromium browser, `front` its app id), text editing, then app_server's
/// groups.
pub fn groups(profile: &KeyboardProfile, menus: Option<&commands::Menus>, front: Option<&str>, active: &[(String, String)]) -> Vec<Group> {
    // (The sheet paints its own words, so they are asked for as its
    // cards are made: a shortcut's title and its group are the
    // protocol's, in English; an app's menus come in its language.)
    let tr = olo_kit::words::tr;
    let mut out = Vec::new();
    let active: Vec<_> = active.iter().filter_map(|(title, key)| Some((title, key.parse::<olo_protocol::Keys>().ok()?))).collect();
    let free = |k: &olo_protocol::Keys| !active.iter().any(|(_, key)| key.clashes(k));
    if !active.is_empty() {
        let rows = active.iter().map(|(title, keys)| ((*title).clone(), keys.label(profile.platform))).collect();
        out.push(Group { title: tr("Commands").to_owned(), rows });
    }
    if menus.is_none() && front.is_some_and(|a| olo_protocol::app_keys::CHROMIUM_APPS.contains(&a)) {
        for (title, ids) in CHROME_CARDS {
            let rows: Vec<(String, String)> = ids
                .iter()
                .filter_map(|id| {
                    let e = shortcuts::entry(id)?;
                    let mut keys = e.keys(profile);
                    keys.retain(free);
                    (!keys.is_empty()).then(|| (tr(e.title).to_owned(), olo_protocol::Keys::labels(&keys, profile.platform)))
                })
                .collect();
            if !rows.is_empty() {
                out.push(Group { title: tr(title).to_owned(), rows });
            }
        }
    }
    if let Some(menus) = menus {
        // (Its name as the person's language has it, "Настройки: Правка":
        // the menu's own name comes in that language.)
        let app = our_app(&menus.app_id).map_or_else(|| menus.app_id.clone(), |(name, _)| tr(name).to_owned());
        for e in menus.entries.iter().filter(|e| e.keys.is_some()) {
            // (The colon as the language sets it: "環境設定：編集".)
            let title = olo_kit::tr!("{}: {}", app, e.path.first().map_or("", String::as_str));
            let row = (e.label.trim_end_matches('…').to_owned(), e.keys.clone().unwrap_or_default());
            match out.iter_mut().find(|g: &&mut Group| g.title == title) {
                Some(g) if !g.rows.contains(&row) => g.rows.push(row),
                Some(_) => {}
                None => out.push(Group { title, rows: vec![row] }),
            }
        }
    }
    out.push(text_editing(profile.platform));
    for g in shortcuts::GROUPS {
        let rows: Vec<(String, String)> = shortcuts::SHORTCUTS
            .iter()
            .filter(|i| i.group == *g)
            .filter_map(|i| {
                let mut keys = shortcuts::keys_for(i, profile);
                keys.retain(free);
                (!keys.is_empty()).then(|| (tr(i.title).to_owned(), olo_protocol::Keys::labels(&keys, profile.platform)))
            })
            .collect();
        if !rows.is_empty() {
            out.push(Group { title: tr(g).to_owned(), rows });
        }
    }
    out
}

/// Moving about text, as the platform does it (the kit's fields, and
/// app_server's keys for programs that aren't Olo's).
/// Text editing's keys as the person presses them with `platform`'s
/// profile (app_server's keymap turns them into what each program takes):
/// each a line of the sheet ("Start or end of the line") and what each of
/// its keys does, a command of its own in the palette ("Move to the end
/// of the line"; with Shift, "Select to …", which the sheet says once).
pub fn text_keys(platform: Platform) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
    match platform {
        Platform::Mac => &[
            ("Start or end of the line", &[("Move to the start of the line", "Cmd+Left"), ("Move to the end of the line", "Cmd+Right")]),
            ("Start or end of the document", &[("Move to the start of the document", "Cmd+Up"), ("Move to the end of the document", "Cmd+Down")]),
            ("A word back or on", &[("Move a word back", "Alt+Left"), ("Move a word on", "Alt+Right")]),
            ("Delete to the line's start", &[("Delete to the start of the line", "Cmd+Backspace")]),
            ("Delete a word", &[("Delete the word before", "Alt+Backspace")]),
        ],
        Platform::Windows => &[
            ("Start or end of the line", &[("Move to the start of the line", "Home"), ("Move to the end of the line", "End")]),
            ("Start or end of the document", &[("Move to the start of the document", "Ctrl+Home"), ("Move to the end of the document", "Ctrl+End")]),
            ("A word back or on", &[("Move a word back", "Ctrl+Left"), ("Move a word on", "Ctrl+Right")]),
            ("Delete a word", &[("Delete the word before", "Ctrl+Backspace")]),
        ],
        Platform::Beos => &[
            ("Start or end of the line", &[("Move to the start of the line", "Home"), ("Move to the end of the line", "End")]),
            ("Start or end of the document", &[("Move to the start of the document", "Alt+Home"), ("Move to the end of the document", "Alt+End")]),
            ("A word back or on", &[("Move a word back", "Alt+Left"), ("Move a word on", "Alt+Right")]),
            ("Delete a word", &[("Delete the word before", "Alt+Backspace")]),
        ],
    }
}

fn text_editing(platform: Platform) -> Group {
    let rows = text_keys(platform)
        .iter()
        .map(|(line, keys)| {
            let keys = keys.iter().filter_map(|(_, k)| k.parse::<Chord>().ok()).map(|c| c.label(platform)).collect::<Vec<_>>().join("  ");
            (olo_kit::words::tr(line).to_owned(), keys)
        })
        .chain(std::iter::once((olo_kit::words::tr("Select as you go: with any of these").to_owned(), if platform == Platform::Mac { "⇧" } else { "Shift" }.to_owned())))
        .collect();
    Group { title: olo_kit::words::tr("Text").into(), rows }
}

/// Include the heading in each match so `halves -left` still excludes
/// Left half. An empty query can reuse all the original cards.
fn found(groups: &[Group], text: &str) -> Option<Vec<Group>> {
    let query = Query::parse(text, &[]);
    if query.is_empty() {
        return None;
    }
    let cards = groups
        .iter()
        .filter_map(|g| {
            let rows: Vec<(String, String)> = g.rows.iter().filter(|(title, keys)| query.words_in(&[title, keys, &g.title])).cloned().collect();
            (!rows.is_empty()).then(|| Group { title: g.title.clone(), rows })
        })
        .collect();
    Some(cards)
}

/// The sheet's window.
pub struct Sheet {
    column: f32,
    profile: String,
    groups: Vec<Group>,
    /// The search field above the cards, with the keyboard.
    search: Child<SearchField>,
    /// None shows the original cards, including when the field contains only spaces.
    shown: Option<Vec<Group>>,
    has_text: bool,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// Where it was last laid out: the panel, and each card in it.
    panel: Bounds<Pixels>,
    places: Vec<masonry::Place>,
    scrolls: bool,
}

/// Covers the screen with the sheet.
pub fn open(learned: Learned) -> WindowHandle<Sheet> {
    olo_kit::open_window(crate::overlay("Keyboard Shortcuts", "shortcuts", None), move |cx| {
        let search = search_field(cx, "Search");
        cx.subscribe(&search, |s: &mut Sheet, e: &SearchEvent, cx| {
            if let SearchEvent::Changed = e {
                let text = s.search.read(cx).text(cx);
                s.has_text = !text.is_empty();
                s.shown = found(&s.groups, text);
                // What's found, from the top.
                s.scroll.set_offset(cx, point(px(0.0), px(0.0)));
                cx.notify();
            }
        });
        search.update(cx, |s, cx| s.focus(cx));
        Sheet {
            column: learned.column,
            profile: learned.profile,
            groups: learned.groups,
            search,
            shown: None,
            has_text: false,
            scroll: ScrollHandle::new(),
            focus: FocusHandle::new(),
            panel: Bounds::default(),
            places: Vec::new(),
            scrolls: false,
        }
    })
}

// Everything on one grid of rows, so the cards' lines line up across
// the columns: a heading takes a row, and the gap between cards one.
const COLUMN: f32 = 300.0;
const ROW: f32 = 20.0;
const GAP: f32 = ROW;
const HEADING: f32 = ROW;
const TITLE: f32 = 40.0;
/// The search field's row, under the title: the field, and a card's gap
/// less the title's own room under its words.
const SEARCH: f32 = m::CONTROL_HEIGHT + GAP - 4.0;
const FOOT: f32 = 30.0;

impl Sheet {
    /// The panel, its title and foot.
    fn paint_panel(&self, g: &mut Painter) {
        let (panel, p) = (self.panel, theme::palette());
        style::soft_shadow(g, panel, &p);
        style::fill_rect(g, panel, c(p.panel_background));
        style::frame_rect(g, panel, style::tint(p.panel_background, 1.6));
        style::raised(g, style::inset(g, panel, 1.0), &p);
        let (fg, dim) = (c(p.panel_text), style::disabled_text(&p));
        let title_y = panel.top() + px(TITLE / 2.0 + 2.0);
        let tr = olo_kit::words::tr;
        style::label(g, panel.left() + px(GAP), title_y, style::Align::Left, tr("Keyboard Shortcuts"), 15.0, style::ui_font(FontWeight::BOLD), fg);
        style::label(g, panel.right() - px(GAP), title_y, style::Align::Right, olo_kit::tr!("{} keys", self.profile), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), dim);
        // Where to change them.
        let foot_y = panel.bottom() - px(FOOT / 2.0);
        let small = style::ui_font(FontWeight::NORMAL);
        style::label(g, panel.left() + px(GAP), foot_y, style::Align::Left, tr("Change them in Preferences ▸ Keyboard ▸ Shortcuts."), style::DETAIL_SIZE, small.clone(), dim);
        let more = match (self.has_text, self.scrolls) {
            (true, true) => "Scroll for more · Esc clears the search",
            (true, false) => "Esc clears the search",
            (false, true) => "Scroll for more · Esc closes",
            (false, false) => "Esc closes",
        };
        style::label(g, panel.right() - px(GAP), foot_y, style::Align::Right, tr(more), style::DETAIL_SIZE, small, dim);
    }

    /// The cards, from the panel's edge (so they line up with the title).
    fn paint_cards(&self, g: &mut Painter, b: Bounds<Pixels>) {
        let p = theme::palette();
        let fg = c(p.panel_text);
        let font = style::ui_font(FontWeight::NORMAL);
        for (group, place) in self.shown.as_deref().unwrap_or(&self.groups).iter().zip(&self.places) {
            let r = Bounds { origin: point(self.panel.left() + px(place.x), b.top() - px(GAP) + px(place.y)), size: size(px(place.w), px(place.h)) };
            let heading = Bounds { origin: r.origin, size: size(r.size.width, px(HEADING)) };
            style::label_fit(g, r.left(), r.top() + px(HEADING / 2.0), style::Align::Left, group.title.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD), fg, r.size.width);
            agent::record(g, agent::Node { role: "Heading", name: Some(group.title.clone().into()), bounds: heading, enabled: true, ..Default::default() });
            for (i, (title, keys)) in group.rows.iter().enumerate() {
                let y = r.top() + px(HEADING + i as f32 * ROW + ROW / 2.0);
                let keys_w = style::key_combo_column_width(keys);
                style::key_combo_column(g, point(r.right(), y), keys, fg);
                style::label_fit(g, r.left(), y, style::Align::Left, title.clone(), style::PLAIN_SIZE, font.clone(), fg, (r.size.width - px(keys_w + m::SPACING)).max(px(40.0)));
                // For agents: each shortcut and its keys.
                let row = Bounds { origin: point(r.left(), y - px(ROW / 2.0)), size: size(r.size.width, px(ROW)) };
                agent::record(g, agent::Node { role: "Row", name: Some(title.clone().into()), value: Some(keys.clone().into()), bounds: row, enabled: true, ..Default::default() });
            }
        }
    }
}

impl View for Sheet {
    type Message = ();

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let screen = cx.viewport_size();
        let room = (f32::from(screen.width) - 4.0 * GAP, f32::from(screen.height) - 4.0 * GAP);
        let (cols, col_w) = masonry::columns(room.0.min(self.column * 4.0 + GAP * 5.0), self.column, GAP);
        let cols = cols.min(self.groups.len().max(1));
        let heights = |groups: &[Group]| -> Vec<(usize, f32)> { groups.iter().map(|g| (1, HEADING + g.rows.len() as f32 * ROW)).collect() };
        // (The panel's size is the one every card needs, so it stays put
        // while a search narrows what's in it.)
        let (all, all_h) = masonry::arrange(cols, col_w, GAP, &heights(&self.groups));
        let body_h = all_h.min(room.1 - TITLE - SEARCH - FOOT).max(ROW);
        // Room for the scroll bar beside the cards if they don't all fit.
        let bar = if all_h > body_h { SCROLL_BAR } else { 0.0 };
        let (places, content_h) = match &self.shown {
            Some(cards) => masonry::arrange(cols, col_w, GAP, &heights(cards)),
            None => (all, all_h),
        };
        let scrolls = content_h > body_h;
        let width = masonry::span_width(cols, col_w, GAP) + 2.0 * GAP + bar;
        let height = TITLE + SEARCH + body_h + FOOT;
        let panel = crate::snapped(cx.scale_factor(), Bounds { origin: point((screen.width - px(width)) / 2.0, (screen.height - px(height)) / 2.0), size: size(px(width), px(height)) });
        (self.panel, self.places, self.scrolls) = (panel, places, scrolls);

        // The panel, its title and foot; a click outside puts it away.
        let backdrop = cx.canvas(|s: &Sheet, g, _| s.paint_panel(g)).id("sheet-backdrop").absolute().left(px(0.0)).top(px(0.0)).size_full().on_mouse_down(
            MouseButton::Left,
            cx.listener(|s: &mut Self, e: &MouseDownEvent, cx| {
                if !s.panel.contains(&e.position) {
                    cx.close_window();
                }
            }),
        );
        // The search field, as wide as a column, over the first.
        let search = div().absolute().left(panel.left() + px(GAP)).top(panel.top() + px(TITLE)).w(px(col_w)).child(&self.search);
        // The cards, in a scroll view if they don't all fit; a line where
        // none agree with the search.
        let body = div().absolute().left(panel.left() + px(2.0)).top(panel.top() + px(TITLE + SEARCH)).w(px(width - 4.0)).h(px(body_h));
        let body = if self.places.is_empty() {
            body.child(div().w_full().flex().justify_center().child(StringView::new("Nothing matches.").dim(true))).into_element()
        } else {
            let cards = cx.canvas(|s: &Sheet, g, b| s.paint_cards(g, b)).w(px(width - 4.0 - bar)).h(px(content_h - GAP));
            if scrolls { body.child(ScrollView::new(&self.scroll).border(false).background(theme::palette().panel_background).child(cards)) } else { body.child(cards) }.into_element()
        };
        div()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .child(backdrop)
            .child(search)
            .child(body)
            // Esc with nothing searched puts the sheet away at once (the
            // field would only let go of the keyboard); with a search,
            // the field clears it.
            .capture_key_down(cx.listener(|s: &mut Self, e: &KeyDownEvent, cx| {
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() && s.search.read(cx).text(cx).is_empty() {
                    cx.stop_propagation();
                    cx.close_window();
                }
            }))
            .on_key_down(cx.listener(|_: &mut Self, e: &KeyDownEvent, cx| {
                if e.keystroke.key == "escape" {
                    cx.close_window();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_for_the_front_app_text_and_desktop() {
        let entry = |path: &str, label: &str, keys: Option<&str>| commands::Entry {
            path: vec![path.into()],
            label: label.into(),
            command: label.to_lowercase(),
            keys: keys.map(Into::into),
            enabled: true,
            checked: false,
        };
        let menus = commands::Menus { app_id: "olo.tracker".into(), entries: vec![entry("File", "Open", Some("⌘O")), entry("File", "Get Info…", Some("⌘I")), entry("Edit", "Select All", None)] };
        let mac = KeyboardProfile::default();
        let g = groups(&mac, Some(&menus), Some("olo.tracker"), &[]);
        assert_eq!(g[0], Group { title: "Tracker: File".into(), rows: vec![("Open".into(), "⌘O".into()), ("Get Info".into(), "⌘I".into())] });
        assert_eq!(g[1].title, "Text");
        assert_eq!(g[1].rows[0], ("Start or end of the line".into(), "⌘←  ⌘→".into()));
        let switching = g.iter().find(|g| g.title == shortcuts::SWITCHING).unwrap();
        assert!(switching.rows.contains(&("Switch applications (Twitcher)".into(), "⌘⇥".into())));
        // Windows' names.
        let w = groups(&KeyboardProfile::builtin(Platform::Windows), None, None, &[]);
        assert_eq!(w[0].rows[0].1, "Home  End");
        let desktop = w.iter().find(|g| g.title == shortcuts::DESKTOP).unwrap();
        assert!(desktop.rows.contains(&("Keyboard shortcuts".into(), "Win+Shift+/".into())));
        // Chrome in front: its keys first, as the profile has them.
        let c = groups(&mac, None, Some("google-chrome"), &[]);
        assert_eq!(c[0].title, "Chrome: Tabs and Windows");
        assert_eq!(c[0].rows[0], ("New Tab".into(), "⌘T".into()));
        let tools = c.iter().find(|g| g.title == "Chrome: Bookmarks and History").unwrap();
        assert!(tools.rows.contains(&("History".into(), "⌘Y".into())), "{:?}", tools.rows);
        let w = groups(&KeyboardProfile::builtin(Platform::Windows), None, Some("chromium"), &[]);
        assert!(w.iter().any(|g| g.rows.contains(&("History".into(), "Ctrl+H".into()))));
        // Not for another browser.
        assert!(groups(&mac, None, Some("firefox"), &[]).iter().all(|g| !g.title.starts_with("Chrome")));
    }

    #[test]
    fn search_narrows_the_cards() {
        let right = ("Right half".into(), "⌘→".into());
        let g = vec![Group { title: "Halves and Quarters".into(), rows: vec![("Left half".into(), "⌘←".into()), right.clone()] }];
        for text in [r#""right half""#, "⌘→", "-left", "halves -left"] {
            let hits = found(&g, text).unwrap();
            assert_eq!(hits.len(), 1, "{text}");
            assert_eq!(hits[0].rows, std::slice::from_ref(&right), "{text}");
        }
        assert_eq!(found(&g, "quarters").unwrap(), g);
        assert!(found(&g, "zzzz").unwrap().is_empty());
        assert!(found(&g, "  ").is_none());
    }
}
