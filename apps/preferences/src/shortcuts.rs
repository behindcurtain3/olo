//! Keyboard ▸ Shortcuts: every shortcut of the keyboard profile:
//! app_server's (tiling, workspaces, Twitcher, Find, screenshots, …),
//! then every app's (Copy, Close, …) and each app's own (Tracker's Move to
//! Trash), as the profile's platform writes keys. Click a shortcut's keys,
//! then type new ones: app_server records them (only it can tell ⌘ from
//! Ctrl) and they replace the old, taken from any other shortcut that
//! had them. Any change makes a platform's profile "… (Customized)".
//!
//! A shortcut can be two chords in turn (`olo_protocol::Keys`: the first
//! begins a group, the second picks from it): Add a Second Key, for the
//! shortcut just given a chord, records the second. It is asked for, not
//! waited for after every chord: the next key typed after giving a
//! shortcut its keys is as likely that shortcut being tried.
//!
//! Search matches each row by its title, group and displayed keys.
//! Excluding a word hides the row even when the group matches. A
//! heading stays visible while at least one shortcut matches.

mod commands;

use std::rc::Rc;

use olo_kit::{
    Bounds, Child, Cx, FontWeight, InteractiveElement as _, IntoElement as _, MouseButton, MouseDownEvent, Painter, ParentElement as _, Pixels, ScrollHandle, Styled as _, canvas, div, metrics as m,
    palette::Palette,
    point, px,
    search::{Query, SearchEvent, SearchField, search_field},
    size,
    style::{self, c},
    theme,
    widgets::{Button, ScrollView, StringView, TextField},
};
use olo_protocol::{
    Chord, Keys, Settings, app_keys,
    shortcuts::{self, Entry, GROUPS, SHORTCUTS},
};

use crate::{PanelView, form::Ui, keyboard, server::Server};

pub struct State {
    commands: commands::Commands,
    /// The shortcut being recorded (its id).
    recording: Option<&'static str>,
    /// The chord the shortcut being recorded has: what's recorded now is
    /// its second (Add a Second Key).
    first: Option<Chord>,
    /// The shortcut last given one chord here, and the chord: the one
    /// Add a Second Key adds to.
    last: Option<(&'static str, Chord)>,
    /// The shortcut whose keys were last changed here: lit faintly till
    /// another is clicked, so what a change did is in sight (after a
    /// second key too, when there's nothing more to add).
    lit: Option<&'static str>,
    /// What the last change did, to say under the list.
    /// What the last change took from another shortcut, said under the
    /// list, and the shortcuts as that change left them: said only while
    /// they stand so (after Revert or Defaults it was still said, of keys
    /// that had gone back: QA 005).
    /// (And whether the panel has been drawn with them yet: the change
    /// is on its way to the settings the panel draws from as it is made.)
    note: Option<(String, olo_protocol::shortcuts::KeyboardProfile, bool)>,
    /// The name being typed for the profile's Save As.
    pub saving: Option<Child<TextField>>,
    scroll: ScrollHandle,
    rows: Rc<Vec<Row>>,
    /// The search field above the list.
    search: Child<SearchField>,
    /// The text in the search field. Each `SearchEvent::Changed` sets
    /// this value again.
    searched: String,
    /// The rows that show (indices into `rows`).
    shown: Rc<Vec<usize>>,
    /// The search text and the profile that `shown` agrees with. When one
    /// of them changes, the panel finds the rows again. The panel examines
    /// the keys as the profile writes them.
    shown_for: Option<(String, olo_protocol::shortcuts::KeyboardProfile)>,
}

impl State {
    /// A shortcut's keys are being typed: nothing else of the panel's
    /// is to be pressed meanwhile (Defaults, Revert).
    pub fn recording(&self) -> bool {
        self.recording.is_some() || self.commands.editor.is_some()
    }

    pub fn leave_tab(&mut self, server: &Server) {
        if self.recording.take().is_some() || self.commands.recording() {
            server.record_shortcut(false);
            self.commands.stop_recording();
            self.first = None;
        }
    }

    pub fn received(&mut self, answer: Result<Vec<shortcuts::CommandShortcut>, String>, cx: &mut Cx<PanelView>) {
        self.commands.busy = false;
        self.commands.loaded = true;
        match answer {
            Ok(commands) => {
                let mut all = Vec::new();
                if !commands.is_empty() {
                    all.push(Row::Group("Commands"));
                    for (i, row) in commands.iter().enumerate() {
                        all.push(Row::Command(i, row.name.clone(), row.keys.iter().filter_map(|key| key.parse().ok()).collect()));
                    }
                }
                all.extend(rows());
                self.rows = Rc::new(all);
                self.commands.rows = commands;
                self.commands.editor = None;
                self.commands.error = None;
                self.shown_for = None;
                self.scroll.set_offset(cx, point(px(0.0), px(0.0)));
            }
            Err(message) => self.commands.error = Some(message),
        }
        cx.notify();
    }

    // A new search can hide the row. A profile change can also replace
    // its first key before the second click reaches us.
    fn second_target(&self, s: &Settings) -> Option<(&'static str, Chord)> {
        let (id, first) = self.last?;
        let (text, profile) = self.shown_for.as_ref()?;
        if self.recording.is_some() || text != &self.searched || profile != &s.keyboard.profile {
            return None;
        }
        self.shown.iter().find_map(|&i| match &self.rows[i] {
            Row::Shortcut(e) if e.id == id && e.keys(profile) == [Keys::from(first)] => Some((id, first)),
            _ => None,
        })
    }

    pub fn new(cx: &mut Cx<PanelView>) -> State {
        let search = search_field(cx, "Search");
        cx.subscribe(&search, |v: &mut PanelView, e: &SearchEvent, cx| {
            if let SearchEvent::Changed = e
                && let Some(st) = keyboard::state_of(v).map(|k| &mut k.shortcuts)
            {
                st.searched = st.search.read(cx).text(cx).to_owned();
                // Show the results from the top of the list.
                st.scroll.set_offset(cx, point(px(0.0), px(0.0)));
                cx.notify();
            }
        });
        State {
            commands: commands::Commands::default(),
            recording: None,
            first: None,
            last: None,
            lit: None,
            note: None,
            saving: None,
            scroll: ScrollHandle::new(),
            rows: Rc::new(rows()),
            search,
            searched: String::new(),
            shown: Rc::default(),
            shown_for: None,
        }
    }
}

enum Row {
    Group(&'static str),
    Shortcut(Entry),
    Command(usize, String, Vec<Keys>),
}

fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    for g in GROUPS {
        rows.push(Row::Group(g));
        rows.extend(SHORTCUTS.iter().filter(|i| i.group == *g).filter_map(|i| shortcuts::entry(i.id)).map(Row::Shortcut));
    }
    let apps = std::iter::once(None).chain(app_keys::APPS.iter().map(|(a, _)| Some(*a)));
    for app in apps {
        let keys: Vec<Entry> = shortcuts::entries().filter(|e| e.scope == Some(app)).collect();
        if !keys.is_empty() {
            rows.push(Row::Group(app_keys::app_title(app)));
            rows.extend(keys.into_iter().map(Row::Shortcut));
        }
    }
    rows
}

/// Returns the rows that agree with `text` (indices into `rows`). The
/// keys are written as the profile in `s` writes them. If `text` has no
/// words, the function returns all the rows.
fn found(rows: &[Row], text: &str, s: &Settings) -> Vec<usize> {
    let query = Query::parse(text, &[]);
    if query.is_empty() {
        return (0..rows.len()).collect();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let Row::Group(name) = &rows[i] else {
            i += 1;
            continue;
        };
        let group = olo_kit::words::tr(name);
        let end = rows[i + 1..].iter().position(|r| matches!(r, Row::Group(_))).map_or(rows.len(), |n| i + 1 + n);
        let hits: Vec<usize> = (i + 1..end)
            .filter(|&j| match &rows[j] {
                Row::Shortcut(e) => query.words_in(&[olo_kit::words::tr(e.title), e.title, group, name, &keys_text(e, s)]),
                Row::Command(_, title, keys) => query.words_in(&[title, group, name, &Keys::labels(keys, s.keyboard.profile.platform)]),
                Row::Group(_) => false,
            })
            .collect();
        if !hits.is_empty() {
            out.push(i);
            out.extend(hits);
        }
        i = end;
    }
    out
}

/// The keys' place in the row whose keys are being typed: a field waiting
/// for them, as a text field with the keyboard is (its white in the
/// keyboard's ring, the caret drawn as the kit draws one), at the row's
/// right where the keys go. `words` is the first chord, typed (the caret
/// after it, for the second), or what to do, in a hint's grey with the
/// caret at its start as an empty field's. (A row being recorded looked
/// like any chosen row: the looks at Keyboard, 2026-11-20, "a well, a
/// caret".)
fn waiting_field(g: &mut Painter, row: Bounds<Pixels>, words: &str, typed: bool, p: &Palette) {
    let font = style::ui_font(FontWeight::NORMAL);
    let w = f32::from(style::text_width(words.to_owned(), style::PLAIN_SIZE, font.clone())).ceil();
    let width = (w + 2.0 * m::TEXT_INSET + 2.0 * CARET_ROOM).max(KEYS_FIELD);
    // (A list's row is 20 points: a field's two-line sunken bevel in it
    // left a line of text no room for its descenders, so the field is a
    // text field's white and the keyboard's ring, one line, the row's
    // height (a point in from the row, the descenders touched the ring:
    // both looks, 2026-11-29), its right edge the keys column's.)
    let field = style::snap(g, Bounds { origin: point(row.right() - px(FIELD_END + width), row.top()), size: size(px(width), row.size.height) });
    style::fill_rect(g, field, c(p.document_background));
    style::frame_rect(g, field, c(p.keyboard_navigation));
    let (x, y) = (style::snap_coord(g, field.left() + px(m::TEXT_INSET)), row.center().y);
    let caret_at = if typed {
        let drawn = style::label(g, x, y, style::Align::Left, words.to_owned(), style::PLAIN_SIZE, font, c(p.document_text));
        drawn.right() + px(CARET_ROOM)
    } else {
        // (Clear of the caret before it: at the caret, its "T" touched
        // it.)
        style::label(g, x + px(CARET_ROOM), y, style::Align::Left, words.to_owned(), style::PLAIN_SIZE, font, style::disabled_text(p));
        x
    };
    // (As tall as the words' capitals and descenders, in from the ring.)
    let tall = CARET.min(f32::from(field.size.height) - 6.0);
    let caret = Bounds { origin: point(style::snap_coord(g, caret_at), style::snap_coord(g, y - px(tall / 2.0))), size: size(style::hairline(g), px(tall)) };
    style::fill_rect(g, caret, c(p.navigation_base));
}

/// The caret's height in the field.
const CARET: f32 = 13.0;

/// The field a shortcut's keys are typed into: as wide as its words, this
/// at least (a chord of four keys and a second), its right edge where the
/// keys column ends (as far in from the row's as the keys are: at 4 it
/// stood 4 points past them, near the scroll bar: both looks,
/// 2026-11-29), and the room between its caret and its words.
const KEYS_FIELD: f32 = 112.0;
const FIELD_END: f32 = 8.0;
const CARET_ROOM: f32 = 3.0;

/// How a shortcut's keys read: "⇧⌘←", several with a comma between
/// (two chords in turn have room between: "⌃⌥⌘Z  V"), or "None".
fn keys_text(e: &Entry, s: &Settings) -> String {
    let p = &s.keyboard.profile;
    let keys = e.keys(p);
    if keys.is_empty() { olo_kit::words::tr("None").to_owned() } else { olo_protocol::Keys::labels(&keys, p.platform) }
}

pub fn ui(ui: &mut Ui, server: &Server, st: &mut State) {
    if !st.commands.loaded && !cfg!(test) {
        st.commands.request(ui.cx, None);
    }
    if st.commands.editor.is_some() {
        commands::editor(ui, server, &mut st.commands);
        return;
    }
    // The keys typed while recording (or that it ended).
    if let Some(id) = st.recording
        && let Some(recorded) = server.take_recorded()
    {
        st.recording = None;
        let first = st.first.take();
        // What it's given: the chord typed; with a first chord, that and
        // the one typed, in turn. (Esc, or no key, for a second: it
        // keeps the one it has.)
        let typed = recorded.map(|keys| if keys.is_empty() { None } else { keys.parse::<Chord>().ok() });
        let given = match (first, typed) {
            (_, None) | (Some(_), Some(None)) => None,
            (None, Some(chord)) => Some(chord.map(Keys::from)),
            (Some(first), Some(Some(then))) => Some(Some(Keys { first, then: Some(then) })),
        };
        st.last = None;
        st.lit = given.is_some().then_some(id).or(st.lit.filter(|l| *l == id));
        st.note = given.and_then(|keys| {
            if let Some(key) = keys
                && let Some(row) = st.commands.rows.iter().find(|c| c.keys.iter().filter_map(|k| k.parse::<Keys>().ok()).any(|k| k.clashes(&key)))
            {
                return Some((olo_kit::tr!("“{}” already uses these keys. Choose other keys.", row.name), ui.s.keyboard.profile.clone(), true));
            }
            let mut keyboard = ui.s.keyboard.clone();
            let taken = shortcuts::assign(&mut keyboard.profile, id, keys);
            keyboard.profile_changed();
            let platform = keyboard.profile.platform;
            let after = keyboard.profile.clone();
            crate::prefs().edit_as("", "Shortcut", |s| s.keyboard = keyboard);
            st.last = keys.and_then(|k| k.single()).map(|c| (id, c));
            let taken: Vec<&str> = taken.into_iter().map(olo_kit::words::tr).collect();
            (!taken.is_empty()).then(|| (olo_kit::tr!("{} was taken from “{}”.", keys.map(|c| c.label(platform)).unwrap_or_default(), taken.join("”, “")).to_string(), after, false))
        });
    }

    keyboard::profile(ui, st.saving.as_ref());
    // (A section of its own under the profile's box, as the list is.)
    keyboard::hints(ui);
    ui.apart_last(keyboard::SECTIONS_APART, m::SPACING);

    let s = ui.s.clone();
    if st.shown_for.as_ref().is_none_or(|(text, profile)| *text != st.searched || *profile != s.keyboard.profile) {
        st.shown = Rc::new(found(&st.rows, &st.searched, &s));
        st.shown_for = Some((st.searched.clone(), s.keyboard.profile.clone()));
    }
    let rows = st.rows.clone();
    let shown = st.shown.clone();
    let has_own = !s.keyboard.profile.shortcuts.is_empty();
    let recording = st.recording;
    let has_first = st.first;
    // (The shortcut last changed: the one Add a Second Key is for,
    // while that's offered.)
    let given = st.lit.filter(|_| st.recording.is_none());
    let n = shown.len();
    // A click on a shortcut records its keys (again: stops).
    let server2 = server.clone();
    let click = Rc::new(ui.on_view(move |v, i: &usize, cx| {
        let Some(st) = keyboard::state_of(v).map(|k| &mut k.shortcuts) else { return };
        let row = st.shown.get(*i).and_then(|r| st.rows.get(*r));
        if let Some(Row::Command(index, ..)) = row {
            if st.recording.is_none() && !st.commands.busy {
                st.commands.open(Some(*index), cx);
            }
            return;
        }
        let Some(Row::Shortcut(info)) = row else { return };
        let id = info.id;
        st.first = None;
        if st.recording == Some(id) {
            st.recording = None;
            server2.record_shortcut(false);
        } else {
            st.recording = Some(id);
            st.note = None;
            st.last = None;
            st.lit = None;
            server2.take_recorded();
            server2.record_shortcut(true);
        }
        cx.notify();
    }));
    // Add a Second Key: the shortcut last given a chord records another,
    // to be pressed after it.
    let server3 = server.clone();
    let second = ui.on_click_view(move |v, cx| {
        let Some(st) = keyboard::state_of(v).map(|k| &mut k.shortcuts) else { return };
        let Some((id, chord)) = crate::prefs().settings.as_ref().and_then(|s| st.second_target(s)) else { return };
        (st.recording, st.first, st.note) = (Some(id), Some(chord), None);
        server3.take_recorded();
        server3.record_shortcut(true);
        cx.notify();
    });
    let platform = s.keyboard.profile.platform;
    // Only the rows in view are drawn (again as it scrolls: what shows
    // of a drawing is the painter's to say).
    let list = canvas(move |g, b| {
        let p = theme::palette();
        let clip = g.visible_bounds().intersect(&b);
        let first = (f32::from(clip.top() - b.top()) / m::LIST_ROW).floor().max(0.0) as usize;
        let last = ((f32::from(clip.bottom() - b.top()) / m::LIST_ROW).ceil().max(0.0) as usize).min(n);
        let text = c(p.document_text);
        for i in first..last {
            let r = Bounds { origin: point(b.left(), b.top() + px(i as f32 * m::LIST_ROW)), size: size(b.size.width, px(m::LIST_ROW)) };
            match &rows[shown[i]] {
                // (The list is painted here, so its words are asked for
                // here: a shortcut's title and its group are the
                // protocol's, in English, for every program that shows
                // them.)
                Row::Group(name) => {
                    style::label(g, r.left() + px(6.0), r.center().y, style::Align::Left, olo_kit::words::tr(name), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD), text);
                }
                Row::Command(_, title, keys) => {
                    let keys = Keys::labels(keys, platform);
                    let font = style::ui_font(FontWeight::NORMAL);
                    let width = r.size.width - px(38.0 + style::key_combo_column_width(&keys));
                    let label = style::fit(g, title.clone().into(), style::PLAIN_SIZE, &font, width);
                    style::label(g, r.left() + px(18.0), r.center().y, style::Align::Left, label, style::PLAIN_SIZE, font, text);
                    style::key_combo_column(g, point(r.right() - px(FIELD_END), r.center().y), &keys, text);
                    olo_kit::agent::record(g, olo_kit::agent::Node {
                        role: "ListItem", name: Some(format!("{title}: {keys}").into()), bounds: r, enabled: true, clickable: true, ..Default::default()
                    });
                }
                Row::Shortcut(info) => {
                    let on = recording == Some(info.id);
                    let (fg, keys) = if on {
                        style::fill_rect(g, r, c(p.list_selected_background));
                        // (The second key's place kept by an ellipsis,
                        // where it will be: a comma is between a
                        // shortcut's several keys.)
                        let words = match has_first {
                            Some(chord) => format!("{}  …", chord.label(platform)),
                            None => olo_kit::words::tr("Type the keys…").to_owned(),
                        };
                        (c(p.list_selected_item_text), words)
                    } else {
                        // (The one last changed, which Add a Second Key
                        // is for: lit faintly, so it's in sight.)
                        if given == Some(info.id) {
                            style::fill_rect(g, r, c(p.list_selected_background).opacity(0.45));
                        }
                        (text, keys_text(info, &s))
                    };
                    let title = olo_kit::words::tr(info.title);
                    style::label(g, r.left() + px(18.0), r.center().y, style::Align::Left, title, style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), fg);
                    let right = point(r.right() - px(8.0), r.center().y);
                    if on {
                        waiting_field(g, r, &keys, has_first.is_some(), &p);
                    } else if keys == olo_kit::words::tr("None") {
                        style::label(g, right.x, right.y, style::Align::Right, keys.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), style::disabled_text(&p));
                    } else {
                        style::key_combo_column(g, right, &keys, fg);
                    }
                    olo_kit::agent::record(
                        g,
                        olo_kit::agent::Node { role: "ListItem", name: Some(format!("{title}: {keys}").into()), bounds: r, enabled: true, clickable: true, selected: Some(on), ..Default::default() },
                    );
                }
            }
        }
    })
    .w_full()
    .h(px(n as f32 * m::LIST_ROW))
    // (Where the list is now, scrolled: the listener's own bounds.)
    .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, cx| {
        let b = cx.listener_bounds();
        click(&((f32::from(e.position.y - b.top()) / m::LIST_ROW).floor().max(0.0) as usize), cx);
    });
    let p = theme::palette();

    match &mut st.note {
        Some((_, then, seen)) if *then == ui.s.keyboard.profile => *seen = true,
        Some((_, _, true)) => st.note = None,
        _ => {}
    }
    let text = match (&st.recording, st.first, &st.note) {
        (Some(_), Some(chord), _) => olo_kit::tr!("Type the key to press after {}. Esc leaves it as it is.", chord.label(platform)),
        (Some(_), None, _) => olo_kit::words::tr("Type the keys. Esc cancels; ⌫ removes them.").to_owned(),
        (None, _, Some((note, _, _))) => note.clone(),
        (None, _, None) => olo_kit::words::tr("Click a shortcut to give it other keys.").to_owned(),
    };
    let can_add = st.second_target(ui.s).is_some();
    let add = ui.on_click_view(|v, cx| {
        if let Some(k) = keyboard::state_of(v) {
            k.shortcuts.commands.open(None, cx);
        }
    });
    if let Some(error) = &st.commands.error {
        ui.problem_note(error.clone());
    }
    // (Only the idle hint steps back: what to type now, and what a
    // change took, are said in full.)
    let dim = st.note.is_none() && st.recording.is_none();
    let defaults = ui.edit_click(|s| {
        s.keyboard.profile.shortcuts.clear();
        s.keyboard.profile_changed();
    });
    let clear_note = ui.on_click_view(|v, cx| {
        if let Some(k) = keyboard::state_of(v) {
            k.shortcuts.note = None;
        }
        cx.notify();
    });
    // (The note a line of its own under the list, whose caption it is,
    // nearer it than the buttons are: beside two buttons it had half
    // the width, and English's wrapped too. It wraps where a language's
    // words are longer. A section under the profile's box, more than the
    // gaps inside it: at the page's spacing, it was no further from the box
    // than the box's own rows were apart: both looks, 2026-11-29.)
    ui.add(
        div()
            .mt(px(keyboard::SECTIONS_APART - m::SPACING))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(m::TIGHT))
            .child(div().w_full().flex().flex_row().gap(px(m::SPACING)).items_center().flex_shrink_0()
                .child(div().flex_1().min_w_0().child(&st.search))
                .child(Button::new("Add Command…").enabled(st.recording.is_none() && !st.commands.busy && st.commands.error.is_none()).on_click(add)))
            .child(div().flex_1().min_h_0().child(ScrollView::new(&st.scroll).background(p.document_background).child(if n == 0 {
                // When no row agrees with the search, show "Nothing
                // matches." in the list, one row below its top.
                div().w_full().pt(px(m::LIST_ROW)).flex().justify_center().child(StringView::new("Nothing matches.").dim(true)).into_element()
            } else {
                list.into_element()
            })))
            .child(div().w_full().min_w_0().flex_shrink_0().child(StringView::new(text).dim(dim).wrap(true))),
    );
    ui.add(
        div()
            .flex()
            .flex_row()
            .items_center()
            // (The one shortcut's at the left, under the note about it;
            // every shortcut's at the right.)
            .justify_between()
            .gap(px(m::SPACING))
            // (Two chords in turn: the first begins a group, as ⌃⌥⌘Z does
            // Zoom's; the second picks from it.)
            .child(olo_kit::tip::on(
                olo_kit::IntoElement::into_element(Button::new("Add a Second Key").enabled(can_add).on_click(second)),
                "shortcut-second",
                "The shortcut you just gave keys can have a second, pressed after them: the first keys begin a group of shortcuts, the second picks one.",
            ))
            // (Every shortcut's, not the one lit: said, with the panel's
            // own Defaults a row below it.)
            .child(Button::new("All Default Keys").enabled(has_own && st.recording.is_none()).on_click(move |window, cx| {
                defaults(window, cx);
                clear_note(window, cx);
            })),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the found rows are: a group's name, or a shortcut's id.
    fn names(rows: &[Row], found: &[usize]) -> Vec<&'static str> {
        found
            .iter()
            .map(|&i| match &rows[i] {
                Row::Group(g) => *g,
                Row::Shortcut(e) => e.id,
                Row::Command(..) => "command",
            })
            .collect()
    }

    #[test]
    fn search_narrows_the_list() {
        let rows = rows();
        let mut s = Settings::default();
        // A shortcut by its title: its group's heading, then only it.
        assert_eq!(names(&rows, &found(&rows, "left half", &s)), [shortcuts::HALVES, "tile-left"]);
        assert_eq!(names(&rows, &found(&rows, r#""left half""#, &s)), [shortcuts::HALVES, "tile-left"]);
        for text in ["-left", "halves -left"] {
            let hits = names(&rows, &found(&rows, text, &s));
            assert!(hits.contains(&"tile-right") && !hits.contains(&"tile-left"), "{text}");
        }
        // A group by its name: all of it, heading first.
        let rearrange: Vec<&str> = std::iter::once(shortcuts::REARRANGE).chain(SHORTCUTS.iter().filter(|i| i.group == shortcuts::REARRANGE).map(|i| i.id)).collect();
        assert_eq!(names(&rows, &found(&rows, "rearranging", &s)), rearrange);
        // By its keys as the profile has them, not as they came.
        let keys: Keys = "Ctrl+Alt+Shift+Cmd+Q".parse().unwrap();
        let label = Keys::labels(std::slice::from_ref(&keys), s.keyboard.profile.platform);
        assert!(found(&rows, &label, &s).is_empty());
        shortcuts::assign(&mut s.keyboard.profile, "tile-left", Some(keys));
        assert_eq!(names(&rows, &found(&rows, &label, &s)), [shortcuts::HALVES, "tile-left"]);
        // Nothing, and everything.
        assert!(found(&rows, "zzzz", &s).is_empty());
        assert_eq!(found(&rows, "  ", &s).len(), rows.len());
    }
}
