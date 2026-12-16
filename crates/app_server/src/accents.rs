//! Accents: holding a letter down in a text field shows the letters that
//! can replace it, in a strip over the caret, as macOS's press and hold
//! does (and GNOME's Accent Hold extension). The keys 1 to 9 pick one at
//! once, ← and → choose one and Return picks it, and a click picks the
//! one under the pointer (or the finger, on a touch screen). Esc closes
//! the strip and keeps the letter. Any other key, a digit with no accent
//! or a key with Shift, Ctrl, Alt or Cmd held closes it and is typed as
//! usual, and so does a scroll, a swipe, the Overview or a touch elsewhere.
//! Preferences ▸ Keyboard ▸ Typing turns accents on or off
//! (`KeyboardSettings::accents`, on by default for the Mac profile).
//!
//! Only fields that describe themselves take part: those of programs
//! that speak text-input-v3 (Olo's apps, GTK, Qt, Chrome), enabled for
//! typing and not meant for a password, a number or a terminal
//! (`takes_accents`). For them app_server acts as the input method while
//! accents are on (`input_method_settle`). Everything else (a terminal,
//! Vim, a game) keeps its key repeat.
//!
//! The letter is typed when it is pressed, like any other key. If the
//! person still holds it just before its first repeat (`LEAD` before the
//! repeat delay), app_server sends the program the key's release. That
//! stops both the program's own repeat (on an older keyboard protocol)
//! and app_server's (`key_repeat`), and the real release later goes to
//! no program (`letter_up`). A repeat delay shorter than `LEAST` and
//! `LEAD` together leaves no time for this, and only a hand-edited
//! settings file can set one: the key then repeats, and no accents come.
//! The picked letter replaces the typed one
//! through text-input-v3: `delete_surrounding_text` removes the letter
//! before the caret and `commit_string` puts in the accent, in one
//! `done`. When a field reports the text before its caret, the strip
//! appears only if that text ends with the letter and nothing is
//! selected, so a field that refused the letter (a number field calling
//! itself normal) or completed it (the rest of a word selected after it)
//! loses nothing.
//!
//! The lock screen, Olo Rescue, text put in for an agent (`insert`) and
//! a Vault fill (`screen_fill`) each put the strip away as they start
//! (`accents_reset`), and no strip comes while they last.
//!
//! The lists are data files, like the word catalogs:
//! `data/accents/LANGUAGE.txt`, each naming the keyboard layouts it
//! covers (`Table::parse` describes the format). A worker thread reads
//! them when the layout changes. A capital letter gets its small
//! letter's accents in capitals.
//!
//! Agents read the strip with `{"type":"accents"}` (the letter, the
//! choices in order, the chosen one and the strip's frame), hear it open,
//! change and close with `Event::Accents`, and pick with keys as a
//! person does.

use std::{collections::HashMap, time::Duration};

use olo_protocol::{AccentsInfo, Frame};
use olo_sync::Mutex;
use olo_theme::{Palette, ThemeMode};
use smithay::{
    backend::{
        allocator::Fourcc,
        input::KeyState,
        renderer::{
            ImportMem, Renderer,
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            },
        },
    },
    desktop::{WindowSurfaceType, layer_map_for_output},
    input::keyboard::{Keycode, Keysym, ModifiersState, xkb},
    output::Output,
    reexports::{
        calloop::{
            RegistrationToken, channel,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{ContentHint, ContentPurpose},
        wayland_server::{Resource, protocol::wl_surface::WlSurface},
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Size, Transform},
    wayland::{
        input_method::InputMethodSeat,
        seat::WaylandFocus,
        text_input::{ActiveTextInput, TextInputSeat},
    },
};
use tiny_skia::Pixmap;

use crate::{
    render::Exact,
    shell::fill,
    state::{AnvilState, Backend},
    text, theme,
};

/// How long before the key's first repeat the strip comes up: the
/// program must hear the key let up before its own repeat starts.
const LEAD: Duration = Duration::from_millis(40);
/// At the shortest, after the press: a key held while typing fast is let
/// go before this.
const LEAST: Duration = Duration::from_millis(100);

/// The strip, in points: a cell for each choice, its letter's size and
/// its number's under it, the plate's padding round the cells, and how
/// far over (or under) the caret it sits.
const CELL_W: f64 = 28.0;
const CELL_H: f64 = 38.0;
const LETTER: f32 = 18.0;
const NUMBER: f32 = 10.0;
/// Where the letter's capitals and the number's are centred, down the
/// cell.
const LETTER_MIDDLE: f64 = 15.0;
const NUMBER_MIDDLE: f64 = 31.0;
const PAD: f64 = 3.0;
/// Between the strip and the caret's top (or bottom, when it shows
/// below): a field's border is a few points from its caret, and the strip
/// stays clear of it.
const GAP: f64 = 8.0;
/// Kept this far from the display's edges.
const MARGIN: f64 = 4.0;
/// At most this many choices show (the keys 1 to 9 pick them).
const MOST: usize = 9;

/// evdev's codes for the keys the strip takes.
const KEY_ESC: u32 = 1;
const KEY_1: u32 = 2;
const KEY_9: u32 = 10;
const KEY_ENTER: u32 = 28;
const KEY_KP1: u32 = 79;
const KEY_KP2: u32 = 80;
const KEY_KP3: u32 = 81;
const KEY_KP4: u32 = 75;
const KEY_KP5: u32 = 76;
const KEY_KP6: u32 = 77;
const KEY_KP7: u32 = 71;
const KEY_KP8: u32 = 72;
const KEY_KP9: u32 = 73;
const KEY_KPENTER: u32 = 96;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
/// Ctrl, Shift, Alt, Super and Caps Lock: they pass, and the strip stays
/// (a key pressed with one held closes it).
const MODIFIERS: [u32; 9] = [29, 97, 42, 54, 56, 100, 125, 126, 58];

/// Each letter's accents, for a keyboard layout.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Table(HashMap<char, Vec<String>>);

impl Table {
    /// One language's file: the layouts it is for, and its letters'
    /// accents. A line `layouts us gb au` names the layouts (xkb's
    /// names; `*` for any layout no file names), and every other line is
    /// a small letter and what can take its place, in order, apart by
    /// spaces: `e é è ê ë ē ė ę`. Blank lines and those beginning `#`
    /// are left out.
    pub fn parse(text: &str) -> (Vec<String>, Table) {
        let mut layouts = Vec::new();
        let mut table = HashMap::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut words = line.split_whitespace();
            let Some(first) = words.next() else { continue };
            if first == "layouts" {
                layouts.extend(words.map(str::to_owned));
                continue;
            }
            let mut chars = first.chars();
            let (Some(letter), None) = (chars.next(), chars.next()) else { continue };
            let mut choices: Vec<String> = Vec::new();
            for w in words {
                if !choices.iter().any(|c| c == w) && w != first {
                    choices.push(w.to_owned());
                }
            }
            if !choices.is_empty() {
                table.insert(letter, choices);
            }
        }
        (layouts, Table(table))
    }

    /// Whether it has no letters (no lists found).
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What can take `letter`'s place, in order (at most nine): its own
    /// accents, or a capital's its small letter's in capitals (those
    /// with no capital of one letter, as ß, left out).
    pub fn choices(&self, letter: char) -> Option<Vec<String>> {
        if let Some(own) = self.0.get(&letter) {
            return Some(own.iter().take(MOST).cloned().collect());
        }
        let mut lower = letter.to_lowercase();
        let (Some(small), None) = (lower.next(), lower.next()) else { return None };
        if small == letter {
            return None;
        }
        let mut out: Vec<String> = Vec::new();
        for c in self.0.get(&small)? {
            let capital: String = c.chars().flat_map(char::to_uppercase).collect();
            if capital.chars().count() == c.chars().count() && capital != *c && !out.contains(&capital) {
                out.push(capital);
            }
        }
        out.truncate(MOST);
        (!out.is_empty()).then_some(out)
    }
}

/// The lists for `layout` (xkb's name; the first of several), from Olo's
/// data: the file naming it, else the one naming `*`. File system work:
/// done off the loop (`accents_settings_changed`).
pub fn load(layout: &str) -> Table {
    let layout = layout.split(',').next().unwrap_or_default().trim();
    let mut any = None;
    for dir in olo_xdg::data_dirs() {
        let Ok(entries) = std::fs::read_dir(dir.join("accents")) else { continue };
        let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "txt")).collect();
        files.sort();
        for path in files {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let (layouts, table) = Table::parse(&text);
            if layouts.iter().any(|l| l == layout) {
                return table;
            }
            if any.is_none() && layouts.iter().any(|l| l == "*") {
                any = Some(table);
            }
        }
        // (The first folder with the lists is the one used.)
        if any.is_some() {
            break;
        }
    }
    any.unwrap_or_default()
}

/// Whether a text field of this kind takes accents: one for words, not
/// for a password, a number, a date, an address, a phone or a terminal.
/// A field that never said what it is for is for words.
pub fn takes_accents(content: Option<(ContentHint, ContentPurpose)>) -> bool {
    match content {
        None => true,
        Some((hint, purpose)) => matches!(purpose, ContentPurpose::Normal | ContentPurpose::Alpha | ContentPurpose::Name) && !hint.intersects(ContentHint::SensitiveData | ContentHint::HiddenText),
    }
}

/// A letter pressed in a text field, waiting to be held long enough.
#[derive(Debug)]
struct Held {
    /// Its key (evdev's code, as the keymap sent it on) and the letter it
    /// typed.
    key: u32,
    letter: char,
    field: ActiveTextInput,
    inserted: bool,
    timer: RegistrationToken,
}

impl Held {
    // The key goes to the client first. Allow its insertion once, including
    // replacement of a selection. The kit sends the rectangle and text in
    // separate commits and can trim context at either end of a long line.
    fn update(&mut self, next: ActiveTextInput) -> bool {
        let old = &self.field;
        if old.id != next.id || old.surface != next.surface || old.content_type != next.content_type {
            return false;
        }
        if old.surrounding_text == next.surrounding_text {
            return true;
        }
        let Some((text, cursor, anchor)) = &next.surrounding_text else { return false };
        let Some(left) = text.get(..*cursor as usize).and_then(|s| s.strip_suffix(self.letter)) else { return false };
        if self.inserted || cursor != anchor {
            return false;
        }
        if let Some((before, at, end)) = &old.surrounding_text {
            let right = &text[*cursor as usize..];
            let Some(prefix) = before.get(..*at.min(end) as usize) else { return false };
            let Some(suffix) = before.get(*at.max(end) as usize..) else { return false };
            if !prefix.ends_with(left) || !right.starts_with(suffix) || (text == before && at == end) {
                return false;
            }
        }
        self.field = next;
        self.inserted = true;
        true
    }
}

/// The strip showing.
#[derive(Debug)]
struct Strip {
    letter: char,
    choices: Vec<String>,
    chosen: Option<usize>,
    field: ActiveTextInput,
    output: Output,
    geometry: Rectangle<i32, Logical>,
    /// The caret it shows over (global logical), and the display's scale
    /// it was drawn at.
    caret: Rectangle<f64, Logical>,
    scale: f64,
    /// Where it is and each choice's cell (global logical).
    frame: Rectangle<f64, Logical>,
    cells: Vec<Rectangle<f64, Logical>>,
}

/// Accents' state (`AnvilState::accents`).
#[derive(Debug, Default)]
pub struct Accents {
    /// The lists as last read, and the layout they are for.
    table: Option<(String, Table)>,
    /// The layout they were last asked for, and where the worker that
    /// reads them hands them back to the loop.
    asked: Option<String>,
    read: Option<channel::Sender<(String, Table)>>,
    held: Option<Held>,
    strip: Option<Strip>,
    /// Keys the strip took (evdev's codes, before the keymap): their
    /// releases go to no one.
    taken: Vec<u32>,
    /// The held letter's key, let up for its program as the strip came:
    /// its real release goes to no one.
    letter_up: Option<u32>,
    /// A button pressed on the strip: its release goes to no one.
    button: Option<u32>,
}

/// The strip's picture on a display, where (its pixels), its size and
/// the scale it was drawn at.
#[derive(Default)]
struct Slot(Mutex<Option<Drawn>>);

type Drawn = (MemoryRenderBuffer, Point<i32, Physical>, (i32, i32), f64);

fn slot(output: &Output) -> &Slot {
    output.user_data().insert_if_missing_threadsafe(Slot::default);
    output.user_data().get::<Slot>().unwrap()
}

/// The strip on `output`, while it shows.
pub fn element<R>(renderer: &mut R, output: &Output) -> Option<Exact<MemoryRenderBufferRenderElement<R>>>
where
    R: Renderer + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let slot = slot(output).0.lock().unwrap();
    let (buffer, at, size, scale) = slot.as_ref()?;
    // (Drawn for another scale, it never shows resampled: the next key
    // or click puts it away, `accents_stale`.)
    if *scale != output.current_scale().fractional_scale() {
        return None;
    }
    crate::render::picture(renderer, at.to_f64(), buffer, *size, None, Kind::Unspecified)
}

/// The strip's sizes in device pixels at scale `s`: a cell's width and
/// height, the padding and the frame's line.
fn metrics(s: f64) -> (i32, i32, i32, i32) {
    let px = |v: f64| (v * s).round() as i32;
    (px(CELL_W), px(CELL_H), px(PAD), (s.floor() as i32).max(1))
}

/// A popup's ground, as the kit's menus have it (`menu_ground`): a step
/// lighter than the window under it, in both looks.
fn ground(p: &Palette) -> olo_theme::Rgba {
    if p.mode == ThemeMode::Dark { olo_theme::mix(p.menu_background, p.menu_item_text, 0.06) } else { olo_theme::mix(p.menu_background, olo_theme::WHITE, 0.35) }
}

/// The strip drawn at scale `s`: a popup's raised frame round a row of
/// cells, each a choice with the key that picks it under it, the one
/// chosen lit as a menu's item is.
pub(crate) fn draw(p: &Palette, choices: &[String], chosen: Option<usize>, s: f64) -> Option<Pixmap> {
    let (cw, ch, pad, u) = metrics(s);
    let n = choices.len().min(MOST) as i32;
    if n == 0 {
        return None;
    }
    let (w, h) = (2 * pad + n * cw, 2 * pad + ch);
    let mut pm = Pixmap::new(w as u32, h as u32)?;
    let ground = ground(p);
    // BeOS's raised popup, as the kit's menus draw it (`paint_frame`): an
    // outer line, then a light line on the top and left and on the
    // bottom and right a shade (a dimmer light in the dark look).
    fill(&mut pm, 0, 0, w, h, p.frame_focused[0]);
    fill(&mut pm, u, u, w - 2 * u, h - 2 * u, ground);
    let far = if p.mode == ThemeMode::Dark { olo_theme::mix(ground, p.shine, 0.8) } else { olo_theme::tint(ground, 1.12) };
    fill(&mut pm, u, h - 2 * u, w - 2 * u, u, far);
    fill(&mut pm, w - 2 * u, u, u, h - 2 * u, far);
    fill(&mut pm, u, u, w - 2 * u, u, p.shine);
    fill(&mut pm, u, u, u, h - 2 * u, p.shine);
    let (letter, number) = (LETTER * s as f32, NUMBER * s as f32);
    let quiet = |on: olo_theme::Rgba, ink: olo_theme::Rgba| olo_theme::mix(ink, on, if p.mode == ThemeMode::Dark { 0.37 } else { 0.42 });
    for (i, choice) in choices.iter().take(MOST).enumerate() {
        let x = pad + i as i32 * cw;
        let lit = chosen == Some(i);
        let (on, ink) = if lit { (p.menu_selected_background, p.menu_selected_item_text) } else { (ground, p.menu_item_text) };
        if lit {
            fill(&mut pm, x, pad, cw, ch, on);
        }
        let lw = text::measure(choice, letter, false);
        let lx = (x as f32 + (cw as f32 - lw) / 2.0).round();
        text::draw(&mut pm, choice, lx, text::top_for_centre((LETTER_MIDDLE * s) as f32 + pad as f32, letter, false), letter, false, ink);
        let key = (i + 1).to_string();
        let nw = text::measure(&key, number, false);
        let nx = (x as f32 + (cw as f32 - nw) / 2.0).round();
        text::draw(&mut pm, &key, nx, text::top_for_centre((NUMBER_MIDDLE * s) as f32 + pad as f32, number, false), number, false, quiet(on, ink));
    }
    Some(pm)
}

impl<B: Backend> AnvilState<B> {
    /// Whether accents are turned on and their lists read (and found:
    /// with no `data/accents`, no field is served for nothing).
    fn accents_on(&self) -> bool {
        self.settings.keyboard.accents() && self.accents.table.as_ref().is_some_and(|(_, table)| !table.is_empty())
    }

    /// Whether accents may show now: turned on, their lists read, no
    /// input method of the person's own (IBus, fcitx) has the fields, and
    /// no text is on its way into one (`insert`, `screen_fill`).
    pub(crate) fn accents_wanted(&self) -> bool {
        self.accents_on() && !self.seat.input_method().has_instance() && !self.inserting.pending() && !self.screen_fill.pinned()
    }

    /// app_server acts as the input method for the fields of the program
    /// with the keyboard while accents are on, or while text waits to go
    /// into a field (`insert`, `screen_fill`), and not otherwise. An input
    /// method of the person's own serves the fields while it is bound,
    /// whatever this says (smithay's `set_input_method_bound`), and
    /// app_server serves them again when it goes.
    pub(crate) fn input_method_settle(&mut self) {
        let want = self.accents_on() || self.inserting.offering() || self.screen_fill.offering();
        self.seat.text_input().set_compositor_input_method(want);
    }

    /// The keyboard's settings changed (or app_server started): the lists
    /// for the layout read again off the loop if it changed, the input
    /// method as accents now want it, and what showed put away if they're
    /// off.
    pub(crate) fn accents_settings_changed(&mut self) {
        let layout = self.settings.keyboard.layout.clone();
        if self.accents.asked.as_deref() != Some(layout.as_str()) {
            self.accents_dismiss();
            self.accents.asked = Some(layout.clone());
            let read = match &self.accents.read {
                Some(read) => read.clone(),
                None => {
                    let (read, lists) = channel::channel::<(String, Table)>();
                    let _ = self.handle.insert_source(lists, |event, _, state| {
                        if let channel::Event::Msg((layout, table)) = event {
                            state.accents_read(layout, table);
                        }
                    });
                    self.accents.read = Some(read.clone());
                    read
                }
            };
            let _ = std::thread::Builder::new().name("accents".into()).spawn(move || {
                let table = load(&layout);
                let _ = read.send((layout, table));
            });
        }
        self.input_method_settle();
        if !self.settings.keyboard.accents() {
            self.accents_dismiss();
        }
    }

    /// A worker read the lists for `layout`: kept, if it's still the
    /// layout in use, and app_server the input method from then (a field
    /// told it's on hears it only once accents can show).
    fn accents_read(&mut self, layout: String, table: Table) {
        if self.accents.asked.as_ref() == Some(&layout) {
            self.accents.table = Some((layout, table));
            self.input_method_settle();
        }
    }

    /// The accents of `letter` for the layout in use, once read.
    fn accent_choices(&self, letter: char) -> Option<Vec<String>> {
        let (layout, table) = self.accents.table.as_ref()?;
        (Some(layout) == self.accents.asked.as_ref()).then(|| table.choices(letter)).flatten()
    }

    /// A key went to the program with the keyboard (`client_key`): a
    /// letter with accents pressed in a field that takes them starts the
    /// wait for it to be held; any other press, or its release, ends
    /// that. `typed` is what a press typed (its keysym, and the modifiers
    /// with it), where it went on to the program.
    pub(crate) fn accents_typed(&mut self, keycode: Keycode, state: KeyState, typed: Option<(Keysym, ModifiersState)>) {
        let key = keycode.raw().saturating_sub(8);
        if state == KeyState::Released {
            if self.accents.held.as_ref().is_some_and(|h| h.key == key) {
                self.accents_cancel();
            }
            return;
        }
        self.accents_cancel();
        // (Its release lost, as a keyboard pulled out mid-press loses it:
        // the next one isn't kept from its program.)
        if self.accents.letter_up == Some(key) {
            self.accents.letter_up = None;
        }
        let Some((sym, mods)) = typed else { return };
        if mods.ctrl || mods.alt || mods.logo || mods.iso_level3_shift || mods.iso_level5_shift || !self.accents_wanted() || self.lock.locked() || self.rescue.is_some() {
            return;
        }
        let Some(letter) = char::from_u32(xkb::keysym_to_utf32(sym)).filter(|c| c.is_alphabetic()) else { return };
        if self.accent_choices(letter).is_none() {
            return;
        }
        let Some(active) = self.accent_field() else { return };
        let delay = Duration::from_millis(self.settings.keyboard.repeat_delay_ms.max(0) as u64);
        // The program must hear the letter let up before its first
        // repeat, and a letter held only while typing must show nothing: a
        // delay too short for both (only set by hand, as Preferences'
        // shortest is 150 ms) keeps the key repeating instead.
        if self.settings.keyboard.repeat_rate_hz > 0 && delay < LEAST + LEAD {
            return;
        }
        let after = delay.saturating_sub(LEAD).max(LEAST);
        let Ok(timer) = self.handle.insert_source(Timer::from_duration(after), |_, _, state| {
            state.accents_open();
            TimeoutAction::Drop
        }) else {
            return;
        };
        self.accents.held = Some(Held { key, letter, field: active, inserted: false, timer });
    }

    /// The field with the keyboard, if accents may go into it: its
    /// program's text-input turned on for a field of words, in a window
    /// that isn't a terminal's.
    fn accent_field(&self) -> Option<ActiveTextInput> {
        let active = self.seat.text_input().active_state()?;
        if !takes_accents(active.content_type) {
            return None;
        }
        let focus = self.seat.get_keyboard()?.current_focus()?;
        let surface = focus.wl_surface()?;
        if *surface != active.surface {
            return None;
        }
        if let Some(w) = self.focused_window() {
            let app = w.app_id();
            if self.settings.keyboard.terminal_apps.contains(&app) {
                return None;
            }
        }
        Some(active)
    }

    /// A new field, input method or display arrangement ends both stages.
    /// Keep swallowing releases for the keys we already took.
    pub(crate) fn accents_dismiss(&mut self) {
        self.accents_cancel();
        self.accents_close();
    }

    /// Text input can change without a key or a click, even in the same window.
    pub(crate) fn accents_updated(&mut self) {
        if self.accents.held.is_some() {
            let active = self.accent_field();
            if let Some(held) = &mut self.accents.held
                && !active.is_some_and(|next| held.update(next))
            {
                self.accents_cancel();
            }
        } else {
            self.accents_stale();
        }
    }

    /// The wait for a letter to be held ends (it was let go, another key
    /// came, the keyboard went elsewhere).
    pub(crate) fn accents_cancel(&mut self) {
        if let Some(held) = self.accents.held.take() {
            self.handle.remove(held.timer);
        }
    }

    /// The letter was held long enough: let up for its program, and its
    /// accents shown over the caret, if it is still in the field it was
    /// typed into and that field says it holds it.
    fn accents_open(&mut self) {
        let Some(held) = self.accents.held.take() else { return };
        // (Still wanted: an input method of the person's own, or text put
        // in for someone, may have come since the letter was pressed.)
        if self.accents.strip.is_some() || self.lock.locked() || self.rescue.is_some() || !self.accents_wanted() {
            return;
        }
        let Some(active) = self.accent_field().filter(|a| {
            a.id == held.field.id
                && a.surface == held.field.surface
                && a.content_type == held.field.content_type
                && a.surrounding_text == held.field.surrounding_text
                && (held.inserted || a.surrounding_text.is_none() || a.cursor_rectangle == held.field.cursor_rectangle)
        }) else {
            return;
        };
        // A field that says what is before its caret: the letter is there
        // (not refused, nor changed by the program), and nothing is
        // selected after it (the rest of a word the field completed).
        if let Some((text, cursor, anchor)) = &active.surrounding_text
            && (cursor != anchor || !text.get(..*cursor as usize).is_some_and(|before| before.ends_with(held.letter)))
        {
            return;
        }
        let Some(choices) = self.accent_choices(held.letter) else { return };
        // Let up for its program: it repeats no more, whoever repeats it.
        self.client_key_release(Keycode::from(held.key + 8));
        self.accents.letter_up = Some(held.key);
        let caret = self.accent_caret(&active);
        self.accents_show(held.letter, choices, None, active, caret);
    }

    /// Where the field's caret is (global logical): the rectangle its
    /// program said, on its surface wherever that is (a window, one of
    /// its menus, a layer); the window's top middle if it said none.
    fn accent_caret(&self, active: &ActiveTextInput) -> Rectangle<f64, Logical> {
        let origin = self.surface_origin(&active.surface);
        match (origin, active.cursor_rectangle) {
            (Some(origin), Some(r)) => Rectangle::new(origin + r.loc.to_f64(), r.size.to_f64()),
            (Some(origin), None) => {
                let w = self.focused_window().map(|w| w.content_size().w).unwrap_or(0) as f64;
                Rectangle::new(origin + Point::from((w / 2.0, 0.0)), (0.0, 0.0).into())
            }
            (None, _) => Rectangle::new(self.pointer.current_location(), (0.0, 0.0).into()),
        }
    }

    /// Where `surface`'s own (0, 0) is on screen (global logical): a
    /// window's, one of a window's menus', or a layer's.
    fn surface_origin(&self, surface: &WlSurface) -> Option<Point<f64, Logical>> {
        for w in self.space.elements() {
            let Some(at) = self.space.element_location(w) else { continue };
            let origin = at - smithay::desktop::space::SpaceElement::geometry(w).loc + w.client_render_offset();
            let Some(root) = w.wl_surface() else { continue };
            if *root == *surface {
                return Some(origin.to_f64());
            }
            // (A menu's place is from the client's own geometry, as
            // `menu_elements` draws it.)
            let geo = smithay::desktop::space::SpaceElement::geometry(&w.0);
            for (popup, offset) in smithay::desktop::PopupManager::popups_for_surface(&root) {
                if popup.wl_surface() == surface {
                    return Some((origin + geo.loc + offset - popup.geometry().loc).to_f64());
                }
            }
        }
        for o in self.space.outputs() {
            let Some(geo) = self.space.output_geometry(o) else { continue };
            let map = layer_map_for_output(o);
            let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::ALL) else { continue };
            let frame = crate::shell::layer_frame(o, &map, layer)?;
            return Some(geo.loc.to_f64() + frame.rect.loc);
        }
        None
    }

    /// Show `choices` for `letter` over `caret` (global logical), `chosen`
    /// lit: above it, its first cell over the caret, or under it where
    /// there's no room above; kept on the display.
    fn accents_show(&mut self, letter: char, choices: Vec<String>, chosen: Option<usize>, field: ActiveTextInput, caret: Rectangle<f64, Logical>) {
        let middle = caret.loc + Point::from((caret.size.w / 2.0, caret.size.h / 2.0));
        let Some(output) = self.space.output_under(middle).next().or_else(|| self.space.outputs().next()).cloned() else { return };
        let Some(geo) = self.space.output_geometry(&output) else { return };
        let s = output.current_scale().fractional_scale();
        let Some(pm) = draw(&theme::palette(), &choices, chosen, s) else { return };
        let (w, h) = (pm.width() as i32, pm.height() as i32);
        let (pw, ph) = (w as f64 / s, h as f64 / s);
        let local = caret.loc - geo.loc.to_f64();
        let mut y = local.y - GAP - ph;
        if y < MARGIN {
            y = local.y + caret.size.h + GAP;
        }
        let y = y.clamp(MARGIN, (geo.size.h as f64 - MARGIN - ph).max(MARGIN));
        let first = PAD + CELL_W / 2.0;
        let x = (local.x + caret.size.w / 2.0 - first).clamp(MARGIN, (geo.size.w as f64 - MARGIN - pw).max(MARGIN));
        let at = Point::<f64, Logical>::from((x, y)).to_physical(s).to_i32_round();
        // Back to points from the pixels it is drawn on, for clicks and
        // agents.
        let origin = geo.loc.to_f64() + Point::<f64, Physical>::from((at.x as f64, at.y as f64)).to_logical(s);
        let (cw, ch, pad, _) = metrics(s);
        let cells = (0..choices.len().min(MOST) as i32).map(|i| Rectangle::new(origin + Point::from(((pad + i * cw) as f64 / s, pad as f64 / s)), (cw as f64 / s, ch as f64 / s).into())).collect();
        let size: Size<i32, Buffer> = (w, h).into();
        let buffer = MemoryRenderBuffer::from_slice(pm.data(), Fourcc::Abgr8888, size, 1, Transform::Normal, Some(vec![Rectangle::from_size(size)]));
        if let Some(old) = self.accents.strip.as_ref().map(|s| s.output.clone())
            && old != output
        {
            *slot(&old).0.lock().unwrap() = None;
        }
        *slot(&output).0.lock().unwrap() = Some((buffer, at, (w, h), s));
        self.accents.strip = Some(Strip { letter, choices, chosen, field, output, geometry: geo, caret, scale: s, frame: Rectangle::new(origin, (pw, ph).into()), cells });
        self.backend_data.wake(None);
        let info = self.accents_info();
        self.ipc.broadcast(olo_protocol::Event::Accents { accents: info });
    }

    /// A choice applies only to the insertion point and display it was
    /// drawn for. Check again before handling a key or pointer press.
    fn accents_stale(&mut self) -> bool {
        let stale = self.accents.strip.as_ref().is_some_and(|s| {
            !self.accents_wanted()
                || self.accent_field().as_ref() != Some(&s.field)
                || self.accent_caret(&s.field) != s.caret
                || self.space.output_geometry(&s.output) != Some(s.geometry)
                || s.scale != s.output.current_scale().fractional_scale()
        });
        if stale {
            self.accents_close();
        }
        stale
    }

    /// The strip goes, the letter kept.
    pub(crate) fn accents_close(&mut self) {
        let Some(strip) = self.accents.strip.take() else { return };
        *slot(&strip.output).0.lock().unwrap() = None;
        self.backend_data.wake(None);
        self.ipc.broadcast(olo_protocol::Event::Accents { accents: None });
    }

    /// Everything of accents' put away: the wait for a letter, the strip,
    /// and the keys and button it took, whose releases then go where they
    /// would. As the lock screen covers the screen, Olo Rescue comes, or
    /// text is put into a field for someone (`insert`, `screen_fill`).
    pub(crate) fn accents_reset(&mut self) {
        self.accents_dismiss();
        self.accents.taken.clear();
        self.accents.button = None;
    }

    /// Whether the strip shows at `at` (global logical): a touch there
    /// picks as a click does (`touch_down`).
    pub(crate) fn accents_under(&self, at: Point<f64, Logical>) -> bool {
        self.accents.strip.as_ref().is_some_and(|s| s.frame.contains(at))
    }

    /// The keyboard went to `surface` (or nowhere): a strip or a wait for
    /// another field ends.
    pub(crate) fn accents_focus(&mut self, surface: Option<&WlSurface>) {
        if self.accents.held.as_ref().is_some_and(|h| Some(&h.field.surface) != surface) {
            self.accents_cancel();
        }
        if self.accents.strip.as_ref().is_some_and(|s| Some(&s.field.surface) != surface) {
            self.accents_close();
        }
    }

    /// Choice `i` takes the letter's place in its field, and the strip
    /// goes.
    fn accents_pick(&mut self, i: usize) {
        let Some(strip) = self.accents.strip.as_ref() else { return };
        let (Some(text), letter, id) = (strip.choices.get(i).cloned(), strip.letter, strip.field.id.clone()) else { return };
        self.accents_close();
        let input = self.seat.text_input().clone();
        let mut sent = false;
        input.with_active_text_input(|field, _| {
            if field.id() == id {
                field.delete_surrounding_text(letter.len_utf8() as u32, 0);
                field.commit_string(Some(text.clone()));
                sent = true;
            }
        });
        if sent {
            input.done(false);
        }
    }

    /// A key while the strip shows (evdev's code, before the keymap):
    /// whether it was the strip's. Its digits pick (the keypad's with Num
    /// Lock on), ← and → choose and Return picks what's chosen, Esc puts
    /// it away; a modifier passes and it stays; anything else (a digit
    /// with no accent, a key with Shift, Ctrl, Alt or Cmd held) puts it
    /// away and goes on as typed. The release of a key it took is its
    /// too, and so is the held letter's.
    pub(crate) fn accents_key(&mut self, key: u32, pressed: bool) -> bool {
        if !pressed {
            if let Some(i) = self.accents.taken.iter().position(|k| *k == key) {
                self.accents.taken.swap_remove(i);
                return true;
            }
            return false;
        }
        // (Pressed again, a key whose release was lost, as a keyboard
        // pulled out mid-press loses it, is no longer the strip's.)
        self.accents.taken.retain(|k| *k != key);
        if self.accents_stale() {
            return false;
        }
        let Some(strip) = self.accents.strip.as_ref() else { return false };
        if MODIFIERS.contains(&key) {
            return false;
        }
        let n = strip.choices.len();
        let chord = self.keymap.chord_now(key);
        if chord.shift || chord.ctrl || chord.alt || chord.cmd {
            self.accents_close();
            return false;
        }
        let keypad = self.seat.get_keyboard().is_some_and(|k| k.modifier_state().num_lock);
        let digit = match key {
            KEY_1..=KEY_9 => Some((key - KEY_1) as usize),
            KEY_KP1 | KEY_KP2 | KEY_KP3 if keypad => Some((key - KEY_KP1) as usize),
            KEY_KP4 | KEY_KP5 | KEY_KP6 if keypad => Some((key - KEY_KP4) as usize + 3),
            KEY_KP7 | KEY_KP8 | KEY_KP9 if keypad => Some((key - KEY_KP7) as usize + 6),
            _ => None,
        };
        if let Some(i) = digit.filter(|i| *i < n) {
            self.accents.taken.push(key);
            self.accents_pick(i);
            return true;
        }
        match key {
            KEY_LEFT | KEY_RIGHT => {
                self.accents.taken.push(key);
                let chosen = match (strip.chosen, key == KEY_RIGHT) {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(c), true) => (c + 1) % n,
                    (Some(c), false) => (c + n - 1) % n,
                };
                let (letter, choices, field, caret) = (strip.letter, strip.choices.clone(), strip.field.clone(), strip.caret);
                self.accents_show(letter, choices, Some(chosen), field, caret);
                true
            }
            KEY_ENTER | KEY_KPENTER => match strip.chosen {
                Some(c) => {
                    self.accents.taken.push(key);
                    self.accents_pick(c);
                    true
                }
                None => {
                    self.accents_close();
                    false
                }
            },
            KEY_ESC => {
                self.accents.taken.push(key);
                self.accents_close();
                true
            }
            _ => {
                self.accents_close();
                false
            }
        }
    }

    /// The left button (or another) pressed or let go: on the strip, a
    /// press picks the choice under the pointer (the strip's either way,
    /// and its release); elsewhere a press puts the strip away and goes
    /// on to what's there.
    pub(crate) fn accents_button(&mut self, button: u32, pressed: bool) -> bool {
        if !pressed {
            if self.accents.button == Some(button) {
                self.accents.button = None;
                return true;
            }
            return false;
        }
        self.accents_cancel();
        if self.accents_stale() {
            return false;
        }
        let Some(strip) = self.accents.strip.as_ref() else { return false };
        let at = self.pointer.current_location();
        if let Some(i) = strip.cells.iter().position(|c| c.contains(at)) {
            self.accents.button = Some(button);
            self.accents_pick(i);
            return true;
        }
        if strip.frame.contains(at) {
            self.accents.button = Some(button);
            return true;
        }
        self.accents_close();
        false
    }

    /// The held letter's release, as the keymap sends it on (evdev's
    /// code): its program heard it let up already.
    pub(crate) fn accents_letter_released(&mut self, key: u32) -> bool {
        if self.accents.letter_up == Some(key) {
            self.accents.letter_up = None;
            return true;
        }
        false
    }

    /// The strip showing, for agents.
    pub(crate) fn accents_info(&self) -> Option<AccentsInfo> {
        let strip = self.accents.strip.as_ref()?;
        let f = strip.frame;
        let frame = Frame { x: f.loc.x.round() as i32, y: f.loc.y.round() as i32, width: f.size.w.round() as i32, height: f.size.h.round() as i32 };
        Some(AccentsInfo { letter: strip.letter.to_string(), choices: strip.choices.clone(), chosen: strip.chosen, frame })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every list Olo ships reads, names its layouts, and gives each
    /// letter accents that differ from it and from each other; English
    /// is for every layout no other names, and no two lists claim one.
    #[test]
    fn every_list_reads() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/accents");
        let mut claimed: HashMap<String, String> = HashMap::new();
        let mut any = 0;
        for e in std::fs::read_dir(&dir).expect("data/accents").flatten() {
            let path = e.path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap();
            let (layouts, table) = Table::parse(&text);
            assert!(!layouts.is_empty(), "{name}: no layouts line");
            assert!(!table.0.is_empty(), "{name}: no letters");
            for l in layouts {
                if l == "*" {
                    any += 1;
                }
                if let Some(other) = claimed.insert(l.clone(), name.clone()) {
                    panic!("{name} and {other} both name {l}");
                }
            }
            // Every line is a letter and its accents, no line dropped.
            let lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("layouts")).count();
            assert_eq!(lines, table.0.len(), "{name}: a line that isn't a letter and its accents, or a letter twice");
            for (letter, choices) in &table.0 {
                assert!(letter.is_lowercase(), "{name}: {letter} isn't a small letter");
                assert!(choices.len() <= MOST, "{name}: {letter} has more than {MOST}");
                let raw = text.lines().find(|l| l.split_whitespace().next() == Some(&*letter.to_string())).unwrap();
                assert_eq!(raw.split_whitespace().count() - 1, choices.len(), "{name}: {letter} names one twice, or itself");
            }
        }
        assert_eq!(any, 1, "one list for every other layout");
    }
}
