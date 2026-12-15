//! The keyboard as the profile has it (olo_protocol::shortcuts::KeyboardProfile:
//! Mac, Windows or BeOS). The command key (⌘ on a Mac, Alt on BeOS) reaches
//! apps as Ctrl, so ⌘C copies everywhere, GTK and Firefox included; on
//! Windows the command key is Ctrl itself and nothing is changed. First of
//! all app_server takes the profile's shortcuts (olo_protocol::shortcuts:
//! tiling, workspaces, Twitcher, Find, lock, screenshots, …): Twitcher's
//! (⌘Tab, Alt+Tab, Ctrl+Tab) stay up while their modifiers are held, Shift
//! going back. A tap of the Super key alone opens the command palette, if
//! the profile says so (the Windows key), and Control pressed twice
//! quickly shows keyboard hints, if chosen. Caps Lock is another Ctrl if
//! chosen. Terminals keep physical Ctrl for the tty, so the command key
//! reaches them as Ctrl+Shift. Next / Previous Tab (⌃Tab, ⌃⇧Tab, or
//! whatever they are set to) reach the app as Ctrl+Tab / Ctrl+Shift+Tab.
//!
//! With ⌘ as the command key (Mac), the rest of the Mac: ⌘ arrows and
//! ⌘⌫ are line and document navigation (Olo's apps get them as they are,
//! and the kit does that in text fields), and programs that aren't Olo's
//! get the Mac's keys in their own terms ([`Focus`]): ⌥ moves and deletes
//! by word (Ctrl there), ⌘[ / ⌘] go back and forward (Alt+← / Alt+→:
//! Chrome, Slack, GTK's Files), and in browsers ⌘⇧[ / ⌘⇧] change tabs.
//! ⌘← / ⌘→ never navigate: they are the line's start and end everywhere.
//! In Chrome and the browsers that are Chrome underneath ([`Focus::Chrome`],
//! `app_keys::CHROMIUM_APPS`), each of Chrome's keys the profile has
//! (`app_keys::chrome_keys`: its own, changed or not) is sent as what Linux
//! Chrome takes for that command (`CHROME_NATIVE`): a Mac's ⌘Y is History
//! (Ctrl+H), ⌥⌘I the developer tools (Ctrl+Shift+I), ⌃⌘F full screen (F11),
//! ⌘Q quits (Ctrl+Shift+Q).
//! With Alt (BeOS), Alt arrows are Ctrl arrows already (a word, the
//! document, as on BeOS), the Super key is Option (Alt for apps), and
//! the left Alt alone is the command key (the right one stays AltGr).
//!
//! This sits between the input devices and the seat: physical evdev codes
//! go in, the codes clients should see (plus app_server actions) come out.
//! It is pure state, so it is tested without a compositor.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use olo_protocol::{Chord, Keys, Shortcut, shortcuts::CommandKey};

/// evdev key codes used here.
pub mod code {
    pub const ESC: u32 = 1;
    pub const KEY3: u32 = 4;
    pub const KEY4: u32 = 5;
    pub const KEY5: u32 = 6;
    pub const BACKSPACE: u32 = 14;
    pub const TAB: u32 = 15;
    pub const Q: u32 = 16;
    pub const LEFTBRACE: u32 = 26;
    pub const RIGHTBRACE: u32 = 27;
    pub const A: u32 = 30;
    pub const U: u32 = 22;
    pub const O: u32 = 24;
    pub const LEFTCTRL: u32 = 29;
    pub const GRAVE: u32 = 41;
    pub const LEFTSHIFT: u32 = 42;
    pub const RIGHTSHIFT: u32 = 54;
    pub const LEFTALT: u32 = 56;
    pub const SPACE: u32 = 57;
    pub const CAPSLOCK: u32 = 58;
    pub const SYSRQ: u32 = 99;
    pub const RIGHTCTRL: u32 = 97;
    pub const RIGHTALT: u32 = 100;
    pub const HOME: u32 = 102;
    pub const UP: u32 = 103;
    pub const PAGEUP: u32 = 104;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const END: u32 = 107;
    pub const DOWN: u32 = 108;
    pub const PAGEDOWN: u32 = 109;
    pub const DELETE: u32 = 111;
    pub const LEFTMETA: u32 = 125;
    pub const RIGHTMETA: u32 = 126;
}
use code::*;

/// A Super press and release with nothing in between, shorter than this,
/// is a tap (the command palette).
pub const TAP: Duration = Duration::from_millis(350);

/// The virtual Ctrl that stands for the command key. Physical Ctrl
/// (either) and Caps Lock use the left one, so a client that cares (a terminal) can tell
/// them apart; keys are reference-counted, so sharing is harmless.
const CMD_CTRL: u32 = RIGHTCTRL;

/// What has the keyboard, as far as the keys it should see go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    /// Olo's own apps (and Deskbar, the desktop), which know the Mac
    /// keyboard themselves: ⌥← is a word back there already.
    #[default]
    Olo,
    /// A terminal (`terminal_apps`): ⌘ reaches it as Ctrl+Shift.
    Terminal,
    /// A web browser (`browser_apps`): as `Other`, and ⌘⇧[ / ⌘⇧] and
    /// ⌘⌥← / ⌘⌥→ are the tab before / after.
    Browser,
    /// Chrome, or a browser that is Chrome underneath: a browser, and
    /// Chrome's keys sent as Chrome takes them (`set_chrome`).
    Chrome,
    /// Any other program (GTK, Qt, Electron): ⌥←/⌥→ and ⌥⌫/⌥⌦ move and
    /// delete by word, which is Ctrl there (Alt+← is Back), and ⌘[ / ⌘]
    /// are Back / Forward, which is Alt+← / Alt+→ there.
    Other,
}

impl Focus {
    /// What a window of app `id` is, as far as keys go. Our web apps
    /// (olo-slack: `olo_xdg::apps::WEB_APPS`) go by an `olo.` id but are
    /// Chrome's windows, so they take Chrome's keys as the profile has
    /// them (⌥← a word back, not Back; ⌘[ Back) (Ben, 2026-11-09: "in
    /// slack option+left/right isn't moving back/forward a word it's
    /// navigating back forward").
    pub fn of(id: &str, terminal_apps: &[String], browser_apps: &[String]) -> Focus {
        // (Olo's own terminals are terminals whatever the list says: a
        // list saved before Rex was, or one the person emptied. Their
        // keys are built on it: `app_keys::OLO_TERMINALS`.)
        if olo_protocol::app_keys::OLO_TERMINALS.contains(&id) || terminal_apps.iter().any(|a| a == id) {
            Focus::Terminal
        } else if olo_protocol::app_keys::CHROMIUM_APPS.contains(&id) || olo_xdg::apps::is_web_app(id) {
            Focus::Chrome
        } else if browser_apps.iter().any(|a| a == id) {
            Focus::Browser
        } else if id.starts_with("olo.") {
            Focus::Olo
        } else {
            Focus::Other
        }
    }
}

/// Modifier pairs, the one pressed for a chord first.
const CTRL: [u32; 2] = [LEFTCTRL, RIGHTCTRL];
const SHIFT: [u32; 2] = [LEFTSHIFT, RIGHTSHIFT];
const ALT: [u32; 2] = [LEFTALT, RIGHTALT];

/// How long a group begun waits for its second chord before it's let go
/// of (app_server's timer takes it down then, `chord`; here, for a key
/// that comes later all the same).
pub const CHORD_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Switch Applications (⌘Tab; `back` with Shift): the next app in
    /// Twitcher, on any workspace (`all`); Switch Applications Here
    /// (⌥Tab): on those showing.
    NextApp { back: bool, all: bool },
    /// Switch Windows (⌘\`): the next window of the focused app.
    NextWindow { back: bool },
    /// The switcher's modifiers released: commit Twitcher's choice.
    SwitchDone,
    /// An arrow while switching: along the row (←/→) or to another
    /// workspace's row (↑/↓).
    SwitchMove { dx: i32, dy: i32 },
    /// A letter while switching, with keyboard hints on: the cell it marks.
    SwitchPick(char),
    /// Esc while switching: everything back as it was.
    SwitchCancel,
    /// A tap of the Super key (if chosen), or keyd's spelling of one.
    Palette,
    /// Control pressed twice quickly (if chosen): keyboard hints.
    Hints,
    /// Control pressed and let go once on its own (keyboard hints
    /// chosen): the second time may well follow.
    HintsAhead,
    /// One of the shortcuts in the settings.
    Shortcut(Shortcut),
    /// The first chord of a group went down (⌃⌥⌘Z, Zoom's): what it
    /// begins waits for its second, and is shown meanwhile (`chord`).
    ChordBegun(Chord),
    /// The group begun waits no more: a second chord picked from it (its
    /// action comes after this), or it was let go of.
    ChordEnded,
    /// A group's second chord picked a command of the focused app's (the
    /// profile's entry for it, by its id: `olo_protocol::app_keys`).
    AppCommand(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    /// An evdev code clients should see pressed (`true`) or released.
    Key(u32, bool),
    Action(Action),
    /// The key pressed while recording a shortcut (None: cancelled with
    /// Escape; `Some(None)`: no keys, Backspace or Delete).
    Recorded(Option<Option<Chord>>),
    /// A chord another program took (`Request::GrabKeys`) went down or up.
    Grabbed(Chord, bool),
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The key apps take as the command key (they see Ctrl).
    pub command: CommandKey,
    pub caps_lock_control: bool,
    /// The server owns tab switching in a frame with a bundle.
    pub frame_tabs: bool,
    /// A tap of the Super key on its own opens the command palette.
    pub palette_on_tap: bool,
    pub hints: bool,
    /// How quickly a double press must come: the second press within this
    /// of the first, each press shorter than it.
    pub double_press: Duration,
    /// The person's command shortcuts may start now: false at the lock
    /// screen, while the Palette or another layer has the keyboard, and
    /// while the focused window inhibits shortcuts. Their keys then reach
    /// whoever has the keyboard, as if they weren't bound.
    pub commands: bool,
}

impl From<&olo_protocol::KeyboardSettings> for Options {
    fn from(k: &olo_protocol::KeyboardSettings) -> Self {
        Options {
            command: k.profile.command_key,
            caps_lock_control: k.profile.caps_lock_control,
            frame_tabs: false,
            palette_on_tap: k.profile.palette_on_tap,
            hints: k.hints,
            double_press: Duration::from_millis(k.double_press_ms.clamp(100, 1000) as u64),
            commands: true,
        }
    }
}

impl Options {
    /// The Mac's keys: ⌘ is the command key.
    fn mac(self) -> bool {
        self.command == CommandKey::Command
    }
}

/// The physical command key.
fn command_key(key: u32, opts: Options) -> bool {
    match opts.command {
        CommandKey::Command => matches!(key, LEFTMETA | RIGHTMETA),
        CommandKey::Alt => key == LEFTALT,
        CommandKey::Control => false,
    }
}

fn super_key(key: u32) -> bool {
    matches!(key, LEFTMETA | RIGHTMETA)
}

/// What a physical key that is down produced, so its release undoes exactly
/// that, whatever has changed since.
#[derive(Debug, Default)]
struct Held {
    /// Emitted keys to release, in order.
    release: Vec<u32>,
    /// It is a command key.
    cmd: bool,
    /// It is a Super key.
    sup: bool,
    /// It lifted ⌘'s Ctrl (⌘← is Home, not Ctrl+Home): put it back after.
    restore_ctrl: bool,
    /// It pressed another program's grabbed chord: its release goes there.
    grab: Option<Chord>,
}

#[derive(Debug, Default)]
pub struct Keymap {
    held: HashMap<u32, Held>,
    /// How many holders each emitted key has.
    down: HashMap<u32, u32>,
    /// Command keys physically down.
    cmd_keys: u32,
    /// The command key's Ctrl is currently pressed.
    cmd_ctrl: bool,
    /// Super keys physically down, for a tap.
    super_keys: u32,
    /// Something was typed with Super (so releasing it is not a tap).
    super_used: bool,
    super_since: Option<Instant>,
    /// Twitcher is up, while its modifiers are held.
    switching: Option<Switching>,
    /// The shortcuts (from the settings).
    bindings: Vec<(Keys, Shortcut)>,
    /// The focused app's commands with keys of two parts in the profile
    /// (every app's and its own), by their entries' ids.
    app_chords: Vec<(Keys, &'static str)>,
    /// A group begun and waiting for its second chord: its first, and
    /// when that went down.
    pending: Option<(Chord, Instant)>,
    /// Chrome's keys as the profile has them, and what Chrome takes for
    /// each (modifier pairs and the key), for [`Focus::Chrome`].
    chrome: Vec<(Chord, Vec<[u32; 2]>, u32)>,
    /// Chords other programs took (their global shortcuts).
    grabs: Vec<Chord>,
    /// The next key is a shortcut being recorded.
    recording: bool,
    /// Control going down and up on its own, for a double press
    /// (keyboard hints).
    ctrl_presses: Option<CtrlPresses>,
    /// Modifiers let go of for a key that stood for another chord (⌥ for
    /// Next Tab set to ⌥Tab, which is Ctrl+Tab), kept up until another
    /// key needs them.
    lifted: Vec<u32>,
}

/// Modifiers physically held (Shift aside).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Mods {
    ctrl: bool,
    alt: bool,
    cmd: bool,
}

/// What Twitcher was brought up with, and is held for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Switching {
    /// The modifiers of the shortcut (⌘ for ⌘Tab): letting go of one
    /// commits.
    hold: Mods,
    /// Its key (Tab): again for the next, with Shift the one before.
    key: u32,
    action: Shortcut,
}

/// One of Twitcher's shortcuts.
fn switcher(s: Shortcut) -> bool {
    matches!(s, Shortcut::SwitchApps | Shortcut::SwitchAppsHere | Shortcut::SwitchWindows)
}

/// The modifier keys clients see.
const MODIFIERS: [u32; 8] = [LEFTCTRL, RIGHTCTRL, LEFTSHIFT, RIGHTSHIFT, LEFTALT, RIGHTALT, LEFTMETA, RIGHTMETA];

#[derive(Debug)]
struct CtrlPresses {
    /// The first press.
    since: Instant,
    /// The press going on now.
    down: Instant,
    /// Presses already let go.
    done: u8,
}

/// Physical Control (or Caps Lock as one), for the hints' double press.
pub(crate) fn ctrl_key(key: u32, opts: Options) -> bool {
    matches!(key, LEFTCTRL | RIGHTCTRL) || (opts.caps_lock_control && key == CAPSLOCK)
}

/// A key of a keyboard whose Alt and Super change places
/// (`KeyboardSettings::swap_alt_super`), as the other.
pub fn swap_alt_super(key: u32) -> u32 {
    match key {
        LEFTALT => LEFTMETA,
        LEFTMETA => LEFTALT,
        RIGHTALT => RIGHTMETA,
        RIGHTMETA => RIGHTALT,
        k => k,
    }
}

impl Keymap {
    /// Feed one physical key, for `focus`.
    pub fn feed(&mut self, key: u32, pressed: bool, now: Instant, opts: Options, focus: Focus) -> Vec<Out> {
        let mut out = Vec::new();
        if pressed {
            self.press(key, now, opts, focus, &mut out);
        } else {
            self.release(key, now, opts, &mut out);
        }
        out
    }

    /// Twitcher handed control to App Overview. Keep the modifiers
    /// and the releases owed for keys that are still down.
    pub(crate) fn finish_switching(&mut self) {
        self.switching = None;
    }

    /// Forget everything (session switched away, keyboard focus reset):
    /// releases whatever is still down.
    pub fn reset(&mut self) -> Vec<Out> {
        let mut out: Vec<Out> = self.down.keys().map(|&k| Out::Key(k, false)).collect();
        out.sort_by_key(|o| match o {
            Out::Key(k, _) => *k,
            Out::Action(_) | Out::Recorded(_) | Out::Grabbed(..) => 0,
        });
        // A taken chord still down is let go of too.
        out.extend(self.held.values().filter_map(|h| h.grab).map(|c| Out::Grabbed(c, false)));
        if self.switching.is_some() {
            out.push(Out::Action(Action::SwitchDone));
        }
        if self.pending.is_some() {
            out.push(Out::Action(Action::ChordEnded));
        }
        let (bindings, grabs, recording, chrome) = (std::mem::take(&mut self.bindings), std::mem::take(&mut self.grabs), self.recording, std::mem::take(&mut self.chrome));
        let app_chords = std::mem::take(&mut self.app_chords);
        *self = Keymap { bindings, grabs, recording, chrome, app_chords, ..Keymap::default() };
        out
    }

    /// Chrome's keys as the profile has them, each with what Chrome takes
    /// for its command (`app_keys::chrome_keys`).
    pub fn set_chrome(&mut self, keys: Vec<(Keys, Chord)>) {
        self.chrome = keys
            .into_iter()
            // (One of two parts is a group's: `app_chords`.)
            .filter_map(|(from, to)| Some((from.single()?, to)))
            .map(|(from, to)| {
                let mods = [(to.ctrl, CTRL), (to.alt, ALT), (to.shift, SHIFT)].into_iter().filter(|(on, _)| *on).map(|(_, pair)| pair).collect();
                (from, mods, to.key)
            })
            .collect();
    }

    /// The active command keys, after the current profile has taken
    /// its reserved shortcuts and Rescue has taken effect.
    pub fn command_keys(&self) -> impl Iterator<Item = (Keys, usize)> + '_ {
        self.bindings.iter().filter_map(|&(key, action)| match action {
            Shortcut::Command(index) => Some((key, usize::from(index))),
            _ => None,
        })
    }

    pub fn set_bindings(&mut self, bindings: Vec<(Keys, Shortcut)>) {
        self.bindings = bindings;
    }

    /// The focused app's commands that have keys of two parts.
    pub fn set_app_chords(&mut self, chords: Vec<(Keys, &'static str)>) {
        self.app_chords = chords;
    }

    /// The first chord of the group that's waiting for its second.
    pub fn chord_waiting(&self) -> Option<Chord> {
        self.pending.map(|(first, _)| first)
    }

    /// The group that's waiting is let go of (it waited too long, the
    /// pointer was pressed): true if one was.
    pub fn chord_let_go(&mut self) -> bool {
        self.pending.take().is_some()
    }

    /// The chords other programs have taken.
    pub fn set_grabs(&mut self, grabs: Vec<Chord>) {
        self.grabs = grabs;
    }

    /// Whether `chord` is one of app_server's own shortcuts (or begins
    /// some).
    pub fn is_bound(&self, chord: Chord) -> bool {
        self.bindings.iter().any(|(c, _)| c.first == chord)
    }

    /// Take the next key as a shortcut being recorded (or stop).
    pub fn record(&mut self, on: bool) {
        self.recording = on;
    }

    /// A command key is held.
    pub fn command_held(&self) -> bool {
        self.cmd_keys > 0
    }

    /// Something was done with a modifier held other than typing (a
    /// click, a ⌘-drag of a tab): letting go of Super is no tap.
    pub fn command_used(&mut self) {
        if self.super_keys > 0 {
            self.super_used = true;
        }
    }

    /// Control was used with a key something else took (hints', the
    /// overview's Ctrl+letter): letting it go is no tap of it.
    pub fn ctrl_used(&mut self) {
        self.ctrl_presses = None;
    }

    pub fn recording(&self) -> bool {
        self.recording
    }

    /// The shortcut `key` makes with the modifiers held now, if any.
    pub fn shortcut_for(&self, key: u32) -> Option<Shortcut> {
        let chord = self.chord(key);
        self.bindings.iter().find(|(c, _)| *c == chord).map(|&(_, s)| s)
    }

    /// `key` with the modifiers held now, as the person pressed it (for
    /// showing keys: `showing`).
    pub fn chord_now(&self, key: u32) -> Chord {
        self.chord(key)
    }

    /// The key with the modifiers held now (physically: Cmd is Super, Alt
    /// is Alt, whichever is the command key).
    fn chord(&self, key: u32) -> Chord {
        Chord { ctrl: self.ctrl(), alt: self.alt(), shift: self.shift(), cmd: self.is_held(&[LEFTMETA, RIGHTMETA]), key }
    }

    fn mods(&self) -> Mods {
        let c = self.chord(0);
        Mods { ctrl: c.ctrl, alt: c.alt, cmd: c.cmd }
    }

    /// Every modifier of `hold` is still down.
    fn holding(&self, hold: Mods) -> bool {
        let now = self.mods();
        (!hold.ctrl || now.ctrl) && (!hold.alt || now.alt) && (!hold.cmd || now.cmd)
    }

    /// Option: ⌥ on a Mac, the Super key on BeOS.
    fn option(&self, opts: Options) -> bool {
        match opts.command {
            CommandKey::Command => self.alt(),
            CommandKey::Alt => self.is_held(&[LEFTMETA, RIGHTMETA]),
            CommandKey::Control => false,
        }
    }

    fn emit_press(&mut self, key: u32, out: &mut Vec<Out>) {
        let n = self.down.entry(key).or_insert(0);
        *n += 1;
        if *n == 1 {
            out.push(Out::Key(key, true));
        }
    }

    fn emit_release(&mut self, key: u32, out: &mut Vec<Out>) {
        match self.down.get_mut(&key) {
            Some(n) if *n > 1 => *n -= 1,
            Some(_) => {
                self.down.remove(&key);
                out.push(Out::Key(key, false));
            }
            None => {}
        }
    }

    fn is_held(&self, keys: &[u32]) -> bool {
        keys.iter().any(|k| self.held.contains_key(k))
    }

    fn shift(&self) -> bool {
        self.is_held(&[LEFTSHIFT, RIGHTSHIFT])
    }

    /// Physical Ctrl (or Caps Lock acting as it).
    fn ctrl(&self) -> bool {
        self.is_held(&[LEFTCTRL, RIGHTCTRL]) || self.held.get(&CAPSLOCK).is_some_and(|h| h.release == [LEFTCTRL])
    }

    fn alt(&self) -> bool {
        self.is_held(&[LEFTALT, RIGHTALT])
    }

    /// Whether the configured drag key is held after the device's key
    /// swap. Leave right Alt available for AltGr.
    pub fn drag_key_held(&self, key: olo_protocol::DragKey) -> bool {
        match key {
            olo_protocol::DragKey::Off => false,
            olo_protocol::DragKey::Alt => self.is_held(&[LEFTALT]),
            olo_protocol::DragKey::Super => self.is_held(&[LEFTMETA, RIGHTMETA]),
        }
    }

    /// Lift ⌘'s Ctrl for a key that stands for an unmodified one.
    fn lift_ctrl(&mut self, h: &mut Held, out: &mut Vec<Out>) {
        if self.cmd_ctrl {
            self.cmd_ctrl = false;
            self.emit_release(CMD_CTRL, out);
            h.restore_ctrl = true;
        }
    }

    /// `h`'s key stands for `to` with the modifiers in `with` (Ctrl+Tab,
    /// Alt+←): the modifiers clients see become just those. They go down
    /// before the others are let go of, and those stay up until another
    /// key needs them (`restore_lifted`), so a ⌥ chord never looks like a
    /// tap of ⌥ (Firefox shows its menu bar on one). ⌘'s Ctrl, when it isn't
    /// wanted, comes back as this key is let go of.
    fn stand_for(&mut self, h: &mut Held, with: &[[u32; 2]], to: u32, out: &mut Vec<Out>) {
        let wanted = |k: u32| with.iter().any(|pair| pair.contains(&k));
        if !wanted(CMD_CTRL) {
            self.lift_ctrl(h, out);
        }
        let mut pressed = Vec::new();
        for pair in with {
            if !pair.iter().any(|k| self.down.contains_key(k)) {
                pressed.push(pair[0]);
            }
        }
        for &k in &pressed {
            self.emit_press(k, out);
        }
        for k in MODIFIERS.into_iter().filter(|&k| !wanted(k)) {
            if self.down.remove(&k).is_some() {
                out.push(Out::Key(k, false));
                self.lifted.push(k);
            }
        }
        self.emit_press(to, out);
        h.release.push(to);
        h.release.extend(pressed.into_iter().rev());
    }

    /// Put back the modifiers `stand_for` let go of that are still held.
    fn restore_lifted(&mut self, out: &mut Vec<Out>) {
        for k in std::mem::take(&mut self.lifted) {
            let holders = self.held.values().filter(|h| h.release.contains(&k)).count() as u32;
            if holders > 0 && !self.down.contains_key(&k) {
                self.down.insert(k, holders);
                out.push(Out::Key(k, true));
            }
        }
    }

    /// Tap `key` (press and release), wrapped in Shift unless it's down.
    fn tap_shifted(&mut self, key: u32, out: &mut Vec<Out>) {
        let shift = !self.shift();
        if shift {
            self.emit_press(LEFTSHIFT, out);
        }
        self.emit_press(key, out);
        self.emit_release(key, out);
        if shift {
            self.emit_release(LEFTSHIFT, out);
        }
    }

    /// The chord a key is in `focus`'s terms, if it isn't itself there:
    /// the modifiers wanted and the key. (Only with a command key that
    /// isn't Ctrl: on Windows, every program has the same keys already.)
    fn translate(&self, key: u32, focus: Focus, opts: Options) -> Option<(&'static [[u32; 2]], u32)> {
        if opts.command == CommandKey::Control {
            return None;
        }
        let (cmd, ctrl, opt, shift) = (self.cmd_keys > 0, self.ctrl(), self.option(opts), self.shift());
        let foreign = matches!(focus, Focus::Browser | Focus::Chrome | Focus::Other);
        let word = opts.mac() && foreign && opt && !cmd && !ctrl;
        let browser = matches!(focus, Focus::Browser | Focus::Chrome) && cmd && !ctrl;
        let history = foreign && cmd && !ctrl && !opt && !shift;
        Some(match key {
            // A word back or on (selecting with ⇧), or deleted.
            LEFT | RIGHT if word && shift => (&[CTRL, SHIFT], key),
            LEFT | RIGHT | BACKSPACE | DELETE if word => (&[CTRL], key),
            // Back and Forward.
            LEFTBRACE if history => (&[ALT], LEFT),
            RIGHTBRACE if history => (&[ALT], RIGHT),
            // The tab before and after.
            LEFTBRACE if browser && !opt => (&[CTRL], PAGEUP),
            RIGHTBRACE if browser && !opt => (&[CTRL], PAGEDOWN),
            LEFT if browser && opt && !shift => (&[CTRL], PAGEUP),
            RIGHT if browser && opt && !shift => (&[CTRL], PAGEDOWN),
            _ => return None,
        })
    }

    fn press(&mut self, key: u32, now: Instant, opts: Options, focus: Focus, out: &mut Vec<Out>) {
        let terminal = focus == Focus::Terminal;
        if self.held.contains_key(&key) {
            // A duplicate press (two devices, or a stuck state): ignore.
            return;
        }
        if opts.hints {
            // Control on its own, nothing else down (⌘, Shift, a letter),
            // starts a double press or is its second.
            self.ctrl_presses = match self.ctrl_presses.take() {
                _ if !ctrl_key(key, opts) || !self.held.is_empty() => None,
                Some(p) if p.done == 1 && now.duration_since(p.since) < opts.double_press => Some(CtrlPresses { down: now, ..p }),
                _ => Some(CtrlPresses { since: now, down: now, done: 0 }),
            };
        }
        if super_key(key) {
            self.super_keys += 1;
            if self.super_keys == 1 {
                self.super_used = false;
                self.super_since = Some(now);
            }
        } else if self.super_keys > 0 {
            self.super_used = true;
        }
        let mut h = Held { sup: super_key(key), ..Held::default() };
        if command_key(key, opts) {
            self.cmd_keys += 1;
            if !self.cmd_ctrl {
                self.cmd_ctrl = true;
                self.emit_press(CMD_CTRL, out);
            }
            h.cmd = true;
            self.held.insert(key, h);
            return;
        }
        if super_key(key) && opts.command == CommandKey::Alt {
            // BeOS's Option, Alt for apps.
            self.emit_press(LEFTALT, out);
            h.release.push(LEFTALT);
            self.held.insert(key, h);
            return;
        }
        if opts.caps_lock_control && key == CAPSLOCK {
            self.emit_press(LEFTCTRL, out);
            h.release.push(LEFTCTRL);
            self.held.insert(key, h);
            return;
        }
        if opts.command != CommandKey::Control && key == RIGHTCTRL {
            // The right Ctrl clients see is the command key's alone, so a
            // terminal can tell ⌘- (Smaller) from the shell's Ctrl+_ (the
            // kit's `theme_watch::command_key`).
            self.emit_press(LEFTCTRL, out);
            h.release.push(LEFTCTRL);
            self.held.insert(key, h);
            return;
        }
        if self.recording && !olo_protocol::shortcuts::MODIFIER_KEYS.contains(&key) {
            // Swallowed, press and release.
            self.recording = false;
            let chord = self.chord(key);
            let plain = Chord::new(key) == chord;
            out.push(Out::Recorded(match key {
                ESC if plain => None,
                BACKSPACE | DELETE if plain => Some(None),
                _ => Some(Some(chord)),
            }));
            self.held.insert(key, h);
            return;
        }
        let chord = self.chord(key);
        // (A command shortcut's keys, while commands may not start, are
        // keys like any other.)
        // Right Alt can select a character on the current layout (AltGr).
        let commands = opts.commands && !self.is_held(&[RIGHTALT]);
        let live = |(_, s): &&(Keys, Shortcut)| commands || !matches!(s, Shortcut::Command(_));
        // A group begun, waiting for its second chord: this key picks
        // from it (pressed alone, or with the first's modifiers still
        // held), or lets go of it (Escape, a key that's none of the
        // group's). Either way it goes nowhere else. (Modifiers came by
        // above: they're still to be part of the second.)
        if !olo_protocol::shortcuts::MODIFIER_KEYS.contains(&key)
            && let Some((first, since)) = self.pending.take()
        {
            out.push(Out::Action(Action::ChordEnded));
            // Lock, the Palette, Activity Monitor, the emergency quit and a
            // switch to a text console: never taken by a group waiting. The
            // group is let go of, and the key goes on to do what it does.
            let picked = self.bindings.iter().filter(|b| live(b)).find(|(k, _)| k.first == first && k.picked_by(chord));
            let through = matches!(picked, None | Some((_, Shortcut::Command(_)))) && olo_protocol::shortcuts::desktop_keeps(chord, &self.bindings);
            // (Waited too long, and nothing let go of it: this key is
            // its own.)
            if !through && now.duration_since(since) <= CHORD_WAIT {
                if let Some(&(_, s)) = picked {
                    if switcher(s) {
                        out.extend([Out::Action(self.switch_step(s, false)), Out::Action(Action::SwitchDone)]);
                    } else {
                        out.push(Out::Action(Action::Shortcut(s)));
                    }
                } else if let Some(&(_, id)) = self.app_chords.iter().find(|(k, _)| k.first == first && k.picked_by(chord)) {
                    // Chrome's: pressed as Chrome takes it (what's held
                    // of the two parts let go of for it). A kit app's
                    // is chosen from its menus (`chord::app_command`).
                    match olo_protocol::app_keys::CHROME_NATIVE.iter().find(|(i, _)| *i == id).and_then(|(_, native)| native.parse::<Chord>().ok()) {
                        Some(to) if focus == Focus::Chrome => {
                            let with: Vec<[u32; 2]> = [(to.ctrl, CTRL), (to.alt, ALT), (to.shift, SHIFT)].into_iter().filter(|(on, _)| *on).map(|(_, pair)| pair).collect();
                            self.stand_for(&mut h, &with, to.key, out);
                        }
                        _ => out.push(Out::Action(Action::AppCommand(id))),
                    }
                }
                self.held.insert(key, h);
                return;
            }
        }
        if let Some(sw) = self.switching.filter(|sw| self.holding(sw.hold)) {
            // Twitcher is up: its key again (with Shift, back), and with
            // just its modifiers the arrows, Esc and the hints' letters.
            let alone = self.mods() == sw.hold;
            let action = match key {
                _ if key == sw.key => Some(self.switch_step(sw.action, chord.shift)),
                LEFT if alone => Some(Action::SwitchMove { dx: -1, dy: 0 }),
                RIGHT if alone => Some(Action::SwitchMove { dx: 1, dy: 0 }),
                UP if alone => Some(Action::SwitchMove { dx: 0, dy: -1 }),
                DOWN if alone => Some(Action::SwitchMove { dx: 0, dy: 1 }),
                ESC if alone => {
                    self.switching = None;
                    Some(Action::SwitchCancel)
                }
                _ if alone && opts.hints && !chord.shift => crate::hints::letter(key).map(Action::SwitchPick),
                _ => None,
            };
            if let Some(action) = action {
                out.push(Out::Action(action));
                self.held.insert(key, h);
                return;
            }
        }
        // The first chord of a group (one of app_server's, or of the
        // focused app's commands): it waits for its second.
        if self.bindings.iter().filter(|b| live(b)).any(|(k, _)| k.then.is_some() && k.first == chord) || self.app_chords.iter().any(|(k, _)| k.first == chord) {
            self.pending = Some((chord, now));
            out.push(Out::Action(Action::ChordBegun(chord)));
            self.held.insert(key, h);
            return;
        }
        let mut shortcut = self.bindings.iter().filter(|b| live(b)).find(|(c, _)| *c == chord).map(|&(_, s)| s);
        let mut back = false;
        if shortcut.is_none() && chord.shift {
            // A switcher's keys with Shift: the one before.
            let plain = Chord { shift: false, ..chord };
            if let Some(&(_, s)) = self.bindings.iter().find(|(c, s)| *c == plain && switcher(*s)) {
                (shortcut, back) = (Some(s), true);
            }
        }
        if let Some(s) = shortcut.filter(|s| switcher(*s)) {
            // Up while its modifiers are held; the app keeps them down, as
            // for any switcher, and loses the focus to the window chosen.
            let hold = Mods { ctrl: chord.ctrl, alt: chord.alt, cmd: chord.cmd };
            out.push(Out::Action(self.switch_step(s, back)));
            if hold == Mods::default() {
                // Nothing to hold: just the one step.
                out.push(Out::Action(Action::SwitchDone));
            } else {
                self.switching = Some(Switching { hold, key, action: s });
            }
            self.held.insert(key, h);
            return;
        }
        // Another program's global shortcut (`GrabKeys`): its press and
        // release go to that program, not to the focused window.
        if shortcut.is_none() && self.grabs.contains(&chord) {
            out.push(Out::Grabbed(chord, true));
            h.grab = Some(chord);
            self.held.insert(key, h);
            return;
        }
        let tab = !opts.frame_tabs && matches!(shortcut, Some(Shortcut::NextTab | Shortcut::PreviousTab));
        // Chrome's own keys first, as Chrome takes them.
        let chrome = if shortcut.is_none() && focus == Focus::Chrome { self.chrome.iter().find(|(c, ..)| *c == chord).map(|(_, with, to)| (with.clone(), *to)) } else { None };
        let translated = if shortcut.is_none() && chrome.is_none() { self.translate(key, focus, opts) } else { None };
        // (⌥ stays up through a run of ⌥← words, as through Next Tabs.)
        if !tab && translated.is_none() && chrome.is_none() && !olo_protocol::shortcuts::MODIFIER_KEYS.contains(&key) {
            self.restore_lifted(out);
        }
        if let Some((with, to)) = chrome {
            self.stand_for(&mut h, &with, to, out);
            self.held.insert(key, h);
            return;
        }
        if let Some((with, to)) = translated {
            self.stand_for(&mut h, with, to, out);
            self.held.insert(key, h);
            return;
        }
        if let Some(shortcut) = shortcut {
            if tab {
                // What every toolkit takes for the next / previous tab.
                let with: &[[u32; 2]] = if shortcut == Shortcut::PreviousTab { &[CTRL, SHIFT] } else { &[CTRL] };
                self.stand_for(&mut h, with, TAB, out);
            } else {
                out.push(Out::Action(Action::Shortcut(shortcut)));
            }
            self.held.insert(key, h);
            return;
        }
        if self.cmd_keys > 0 {
            let (shift, ctrl) = (self.shift(), self.ctrl());
            // Olo's apps take ⌘ arrows and ⌘⌫ as ⌘ chords (Open Parent,
            // Move to Trash), and as the line's keys in a text field (the
            // kit's `mac_text_keys`).
            let mac = opts.mac() && focus != Focus::Olo;
            let handled = match key {
                // keyd's spelling of a ⌘ tap (Ctrl+Alt+Super+O), in case it
                // is still running underneath.
                O if opts.mac() && ctrl && self.alt() => {
                    out.push(Out::Action(Action::Palette));
                    true
                }
                LEFT | RIGHT if mac && !ctrl => {
                    // Start and end of the line.
                    self.lift_ctrl(&mut h, out);
                    let to = if key == LEFT { HOME } else { END };
                    self.emit_press(to, out);
                    h.release.push(to);
                    true
                }
                UP | DOWN if mac && !ctrl => {
                    let to = if key == UP { HOME } else { END };
                    if terminal {
                        // Shift+Home/End: the top and bottom of the
                        // scrollback.
                        self.lift_ctrl(&mut h, out);
                        self.tap_shifted(to, out);
                    } else {
                        // Ctrl+Home/End: the start and end of the document.
                        self.emit_press(to, out);
                        h.release.push(to);
                    }
                    true
                }
                BACKSPACE if mac && !ctrl => {
                    if terminal {
                        // Ctrl+U: the shell's "delete to start of line".
                        self.emit_press(U, out);
                        h.release.push(U);
                    } else {
                        // Select to the start of the line, then delete it.
                        self.lift_ctrl(&mut h, out);
                        self.tap_shifted(HOME, out);
                        self.emit_press(BACKSPACE, out);
                        h.release.push(BACKSPACE);
                    }
                    true
                }
                // (BeOS: the command key's arrows and ⌫ are Ctrl's, a word
                // in the shell too.)
                LEFT | RIGHT | UP | DOWN | HOME | END | PAGEUP | PAGEDOWN | BACKSPACE | DELETE if !opts.mac() => false,
                _ if terminal && !shift && !ctrl => {
                    // ⌘C in a terminal is Ctrl+Shift+C (copy), not ^C.
                    self.emit_press(LEFTSHIFT, out);
                    self.emit_press(key, out);
                    h.release.extend([key, LEFTSHIFT]);
                    true
                }
                _ => false,
            };
            if handled {
                self.held.insert(key, h);
                return;
            }
        }
        self.emit_press(key, out);
        h.release.push(key);
        self.held.insert(key, h);
    }

    /// Twitcher's step for one of its shortcuts.
    fn switch_step(&self, s: Shortcut, back: bool) -> Action {
        match s {
            Shortcut::SwitchWindows => Action::NextWindow { back },
            Shortcut::SwitchAppsHere => Action::NextApp { back, all: false },
            _ => Action::NextApp { back, all: true },
        }
    }

    fn release(&mut self, key: u32, now: Instant, opts: Options, out: &mut Vec<Out>) {
        let Some(h) = self.held.remove(&key) else {
            // Pressed before we were watching: pass it through.
            out.push(Out::Key(key, false));
            return;
        };
        if let Some(chord) = h.grab {
            out.push(Out::Grabbed(chord, false));
        }
        for k in h.release {
            self.emit_release(k, out);
        }
        if h.cmd {
            self.cmd_keys = self.cmd_keys.saturating_sub(1);
            if self.cmd_keys == 0 && self.cmd_ctrl {
                self.cmd_ctrl = false;
                self.emit_release(CMD_CTRL, out);
            }
        } else if h.restore_ctrl && self.cmd_keys > 0 && !self.cmd_ctrl {
            self.cmd_ctrl = true;
            self.emit_press(CMD_CTRL, out);
        }
        if let Some(sw) = self.switching
            && !self.holding(sw.hold)
        {
            self.switching = None;
            out.push(Out::Action(Action::SwitchDone));
        }
        if h.sup {
            self.super_keys = self.super_keys.saturating_sub(1);
            if self.super_keys == 0 {
                let tap = !self.super_used && self.super_since.is_some_and(|t| now.duration_since(t) < TAP);
                if tap && opts.palette_on_tap {
                    out.push(Out::Action(Action::Palette));
                }
                self.super_since = None;
            }
        }
        // Control let go, quickly and with nothing else pressed: the
        // second time, that's a double press.
        if ctrl_key(key, opts)
            && let Some(mut p) = self.ctrl_presses.take()
            && opts.hints
            && now.duration_since(p.down) < opts.double_press
        {
            p.done += 1;
            if p.done == 2 {
                out.push(Out::Action(Action::Hints));
            } else {
                out.push(Out::Action(Action::HintsAhead));
                self.ctrl_presses = Some(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use olo_protocol::shortcuts::{KeyboardProfile, Platform};

    const OPTS: Options = Options { command: CommandKey::Command, caps_lock_control: true, frame_tabs: false, palette_on_tap: true, hints: true, double_press: Duration::from_millis(400), commands: true };
    const C: u32 = 46;
    const MINUS: u32 = 12;
    const F9: u32 = 67;

    struct Rig {
        k: Keymap,
        t: Instant,
        focus: Focus,
        opts: Options,
    }

    impl Rig {
        fn new() -> Self {
            Rig::with(&KeyboardProfile::default())
        }
        /// With a profile's keys and command key (the Mac's otherwise).
        fn with(profile: &KeyboardProfile) -> Self {
            let mut k = Keymap::default();
            k.set_bindings(olo_protocol::shortcuts::bindings(profile));
            k.set_chrome(olo_protocol::app_keys::chrome_keys(profile));
            let opts = Options { command: profile.command_key, palette_on_tap: true, ..OPTS };
            Rig { k, t: Instant::now(), focus: Focus::Olo, opts }
        }
        fn down(&mut self, key: u32) -> Vec<Out> {
            self.t += Duration::from_millis(10);
            self.k.feed(key, true, self.t, self.opts, self.focus)
        }
        fn up(&mut self, key: u32) -> Vec<Out> {
            self.t += Duration::from_millis(10);
            self.k.feed(key, false, self.t, self.opts, self.focus)
        }
    }

    use Out::Key;

    #[test]
    fn grabbed_chords_go_to_their_program() {
        let mut r = Rig::new();
        let push = "Ctrl+Alt+F9".parse::<Chord>().unwrap();
        r.k.set_grabs(vec![push]);
        r.focus = Focus::Other;
        r.down(LEFTCTRL);
        r.down(LEFTALT);
        // Its press and release go to the program, not the focused window.
        assert_eq!(r.down(F9), [Out::Grabbed(push, true)]);
        assert_eq!(r.up(F9), [Out::Grabbed(push, false)]);
        r.up(LEFTALT);
        r.up(LEFTCTRL);
        // Other chords type as ever.
        assert_eq!(r.down(F9), [Key(F9, true)]);
        r.up(F9);
        // Still down when the keyboard resets: let go of.
        r.down(LEFTCTRL);
        r.down(LEFTALT);
        r.down(F9);
        assert!(r.k.reset().contains(&Out::Grabbed(push, false)));
    }

    #[test]
    fn command_is_ctrl() {
        let mut r = Rig::new();
        assert_eq!(r.down(LEFTMETA), [Key(RIGHTCTRL, true)]);
        assert_eq!(r.down(C), [Key(C, true)]);
        assert_eq!(r.up(C), [Key(C, false)]);
        assert_eq!(r.up(LEFTMETA), [Key(RIGHTCTRL, false)]);
    }

    /// Next / Previous Tab set to ⌥Tab / ⌥⇧Tab, as they once were.
    fn option_tab_for_tabs() -> Rig {
        let mut p = KeyboardProfile::default();
        olo_protocol::shortcuts::assign(&mut p, "next-tab", "Alt+Tab".parse().ok());
        olo_protocol::shortcuts::assign(&mut p, "previous-tab", "Alt+Shift+Tab".parse().ok());
        Rig::with(&p)
    }

    #[test]
    fn control_tab_is_the_next_tab() {
        let mut r = Rig::new();
        r.down(LEFTCTRL);
        assert_eq!(r.down(TAB), [Key(TAB, true)]);
        assert_eq!(r.up(TAB), [Key(TAB, false)]);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(TAB), [Key(TAB, true)]);
        r.up(TAB);
        r.up(LEFTSHIFT);
        // Caps Lock as Ctrl too.
        r.up(LEFTCTRL);
        r.down(CAPSLOCK);
        assert_eq!(r.down(TAB), [Key(TAB, true)]);

        // With a bundle on the strip, Ctrl+Tab visits the frame's tabs.
        // Ctrl+Page Down and Ctrl+Page Up still reach the app.
        for focus in [Focus::Olo, Focus::Terminal, Focus::Chrome] {
            let mut r = Rig::new();
            r.focus = focus;
            r.opts.frame_tabs = true;
            assert_eq!(r.down(LEFTCTRL), [Key(LEFTCTRL, true)]);
            assert_eq!(r.down(TAB), [Out::Action(Action::Shortcut(Shortcut::NextTab))]);
            assert!(r.up(TAB).is_empty());
            r.down(LEFTSHIFT);
            assert_eq!(r.down(TAB), [Out::Action(Action::Shortcut(Shortcut::PreviousTab))]);
            assert!(r.up(TAB).is_empty());
            r.up(LEFTSHIFT);
            for key in [PAGEDOWN, PAGEUP] {
                assert_eq!(r.down(key), [Key(key, true)]);
                assert_eq!(r.up(key), [Key(key, false)]);
            }
        }
    }

    #[test]
    fn option_tab_is_ctrl_tab() {
        let mut r = option_tab_for_tabs();
        assert_eq!(r.down(LEFTALT), [Key(LEFTALT, true)]);
        // Ctrl goes down before ⌥ comes up, so ⌥ was never tapped alone.
        assert_eq!(r.down(TAB), [Key(LEFTCTRL, true), Key(LEFTALT, false), Key(TAB, true)]);
        assert_eq!(r.up(TAB), [Key(TAB, false), Key(LEFTCTRL, false)]);
        // Again, ⌥ still held.
        assert_eq!(r.down(TAB), [Key(LEFTCTRL, true), Key(TAB, true)]);
        assert_eq!(r.up(TAB), [Key(TAB, false), Key(LEFTCTRL, false)]);
        // ⇧ as well: the previous tab.
        assert_eq!(r.down(LEFTSHIFT), [Key(LEFTSHIFT, true)]);
        assert_eq!(r.down(TAB), [Key(LEFTCTRL, true), Key(TAB, true)]);
        assert_eq!(r.up(TAB), [Key(TAB, false), Key(LEFTCTRL, false)]);
        assert_eq!(r.up(LEFTSHIFT), [Key(LEFTSHIFT, false)]);
        // ⌥ is already up for the app.
        assert_eq!(r.up(LEFTALT), []);
    }

    #[test]
    fn shift_option_tab_is_ctrl_shift_tab() {
        let mut r = option_tab_for_tabs();
        r.down(LEFTSHIFT);
        r.down(RIGHTALT);
        assert_eq!(r.down(TAB), [Key(LEFTCTRL, true), Key(RIGHTALT, false), Key(TAB, true)]);
        assert_eq!(r.up(TAB), [Key(TAB, false), Key(LEFTCTRL, false)]);
    }

    #[test]
    fn option_comes_back_after_option_tab() {
        const F: u32 = 33;
        let mut r = option_tab_for_tabs();
        r.down(LEFTALT);
        r.down(TAB);
        r.up(TAB);
        // ⌥F is still ⌥F.
        assert_eq!(r.down(F), [Key(LEFTALT, true), Key(F, true)]);
        assert_eq!(r.up(F), [Key(F, false)]);
        assert_eq!(r.up(LEFTALT), [Key(LEFTALT, false)]);
        // Let go of first: nothing comes back.
        r.down(LEFTALT);
        r.down(TAB);
        r.up(TAB);
        assert_eq!(r.up(LEFTALT), []);
        assert_eq!(r.down(F), [Key(F, true)]);
    }

    #[test]
    fn caps_lock_is_ctrl_and_plain_keys_pass() {
        let mut r = Rig::new();
        // (Let go on its own, it may be the first of two for hints.)
        assert_eq!(r.down(CAPSLOCK), [Key(LEFTCTRL, true)]);
        assert_eq!(r.up(CAPSLOCK), [Key(LEFTCTRL, false), Out::Action(Action::HintsAhead)]);
        assert_eq!(r.down(C), [Key(C, true)]);
        assert_eq!(r.up(C), [Key(C, false)]);
        // Physical Ctrl is untouched.
        r.t += Duration::from_secs(1);
        assert_eq!(r.down(LEFTCTRL), [Key(LEFTCTRL, true)]);
        assert_eq!(r.up(LEFTCTRL), [Key(LEFTCTRL, false), Out::Action(Action::HintsAhead)]);
    }

    #[test]
    fn tap_finds_but_a_chord_does_not() {
        let mut r = Rig::new();
        r.down(LEFTMETA);
        assert_eq!(r.up(LEFTMETA), [Key(RIGHTCTRL, false), Out::Action(Action::Palette)]);
        r.down(LEFTMETA);
        r.down(C);
        r.up(C);
        assert_eq!(r.up(LEFTMETA), [Key(RIGHTCTRL, false)]);
        // Held too long: not a tap.
        r.down(LEFTMETA);
        r.t += TAP;
        assert_eq!(r.up(LEFTMETA), [Key(RIGHTCTRL, false)]);
        // A ⌘-click (⌘-dragging a tab) in between: not a tap either.
        r.down(LEFTMETA);
        assert!(r.k.command_held());
        r.k.command_used();
        assert_eq!(r.up(LEFTMETA), [Key(RIGHTCTRL, false)]);
        assert!(!r.k.command_held());
    }

    #[test]
    fn control_pressed_twice_shows_hints() {
        let hints = |outs: Vec<Out>| outs.contains(&Out::Action(Action::Hints));
        let mut r = Rig::new();
        r.down(LEFTCTRL);
        // The first time asks the apps ahead.
        let first = r.up(LEFTCTRL);
        assert!(first.contains(&Out::Action(Action::HintsAhead)) && !hints(first));
        r.down(LEFTCTRL);
        assert!(hints(r.up(LEFTCTRL)));
        // Either Control, or Caps Lock as one.
        r.t += Duration::from_secs(1);
        r.down(CAPSLOCK);
        r.up(CAPSLOCK);
        r.down(RIGHTCTRL);
        assert!(hints(r.up(RIGHTCTRL)));
        // A third press starts again.
        r.down(LEFTCTRL);
        assert!(!hints(r.up(LEFTCTRL)));
        // Too slow between the presses: the second is a first.
        r.t += Duration::from_millis(400);
        r.down(LEFTCTRL);
        assert!(!hints(r.up(LEFTCTRL)));
        r.down(LEFTCTRL);
        assert!(hints(r.up(LEFTCTRL)));
        // Held too long: not a press.
        r.t += Duration::from_secs(1);
        r.down(LEFTCTRL);
        r.up(LEFTCTRL);
        r.down(LEFTCTRL);
        r.t += Duration::from_millis(400);
        assert!(!hints(r.up(LEFTCTRL)));
        // Something typed with it (^C, then Control): not a double press.
        r.t += Duration::from_secs(1);
        r.down(LEFTCTRL);
        r.down(C);
        r.up(C);
        r.up(LEFTCTRL);
        r.down(LEFTCTRL);
        assert!(!hints(r.up(LEFTCTRL)));
        // A key between the presses spoils it too.
        r.t += Duration::from_secs(1);
        r.down(LEFTCTRL);
        r.up(LEFTCTRL);
        r.down(C);
        r.up(C);
        r.down(LEFTCTRL);
        assert!(!hints(r.up(LEFTCTRL)));
        // With Shift or ⌘ down: no.
        r.t += Duration::from_secs(1);
        r.down(LEFTSHIFT);
        r.down(LEFTCTRL);
        r.up(LEFTCTRL);
        r.down(LEFTCTRL);
        assert!(!hints(r.up(LEFTCTRL)));
        r.up(LEFTSHIFT);
        // The speed is a setting.
        let slow = Options { double_press: Duration::from_millis(800), ..OPTS };
        let mut k = Keymap::default();
        let t = Instant::now();
        k.feed(LEFTCTRL, true, t, slow, Focus::Olo);
        k.feed(LEFTCTRL, false, t + Duration::from_millis(100), slow, Focus::Olo);
        k.feed(LEFTCTRL, true, t + Duration::from_millis(600), slow, Focus::Olo);
        assert!(hints(k.feed(LEFTCTRL, false, t + Duration::from_millis(700), slow, Focus::Olo)));
        // Off in the settings: nothing.
        let off = Options { hints: false, ..OPTS };
        let mut k = Keymap::default();
        for _ in 0..2 {
            k.feed(LEFTCTRL, true, t, off, Focus::Olo);
            assert!(!hints(k.feed(LEFTCTRL, false, t, off, Focus::Olo)));
        }
    }

    #[test]
    fn twitcher() {
        let mut r = Rig::new();
        r.down(LEFTMETA);
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: false, all: true })]);
        assert_eq!(r.up(TAB), []);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: true, all: true })]);
        r.up(TAB);
        r.up(LEFTSHIFT);
        assert_eq!(r.down(GRAVE), [Out::Action(Action::NextWindow { back: false })]);
        r.up(GRAVE);
        assert_eq!(r.up(LEFTMETA), [Key(RIGHTCTRL, false), Out::Action(Action::SwitchDone)]);
    }

    #[test]
    fn option_tab_is_twitcher_for_this_workspace() {
        let mut r = Rig::new();
        assert_eq!(r.down(LEFTALT), [Key(LEFTALT, true)]);
        // The app keeps ⌥; the Tab is Twitcher's.
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: false, all: false })]);
        assert_eq!(r.up(TAB), []);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: true, all: false })]);
        r.up(TAB);
        r.up(LEFTSHIFT);
        // While ⌥ is held: the arrows, Esc.
        assert_eq!(r.down(DOWN), [Out::Action(Action::SwitchMove { dx: 0, dy: 1 })]);
        r.up(DOWN);
        // Letting go of ⌥ commits.
        assert_eq!(r.up(LEFTALT), [Key(LEFTALT, false), Out::Action(Action::SwitchDone)]);
        // ⌥ again, without Tab: just ⌥.
        r.down(RIGHTALT);
        assert_eq!(r.down(DOWN), [Key(DOWN, true)]);
        r.up(DOWN);
        assert_eq!(r.up(RIGHTALT), [Key(RIGHTALT, false)]);
        // Both ⌥ keys: done when the last is let go of.
        r.down(LEFTALT);
        r.down(RIGHTALT);
        r.down(TAB);
        r.up(TAB);
        assert_eq!(r.up(LEFTALT), [Key(LEFTALT, false)]);
        assert_eq!(r.up(RIGHTALT), [Key(RIGHTALT, false), Out::Action(Action::SwitchDone)]);
        // Esc: cancelled, nothing to commit.
        r.down(LEFTALT);
        r.down(TAB);
        r.up(TAB);
        assert_eq!(r.down(ESC), [Out::Action(Action::SwitchCancel)]);
        r.up(ESC);
        assert_eq!(r.up(LEFTALT), [Key(LEFTALT, false)]);
    }

    #[test]
    fn command_and_option_keep_their_own_switching() {
        let mut r = Rig::new();
        // ⌘Tab: ⌥ going up meanwhile commits nothing.
        r.down(LEFTALT);
        r.up(LEFTALT);
        r.down(LEFTMETA);
        r.down(TAB);
        r.up(TAB);
        r.down(LEFTALT);
        assert!(!r.up(LEFTALT).contains(&Out::Action(Action::SwitchDone)));
        assert!(r.up(LEFTMETA).contains(&Out::Action(Action::SwitchDone)));
        // ⌥ down while ⌘Tab is up: Tab is still ⌘Tab's, not ⌥Tab's.
        r.down(LEFTMETA);
        r.down(TAB);
        r.up(TAB);
        r.down(LEFTALT);
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: false, all: true })]);
    }

    #[test]
    fn twitcher_arrows_letters_and_esc() {
        let mut r = Rig::new();
        r.down(LEFTMETA);
        // Not switching yet: ⌘← is Home.
        assert!(!r.down(LEFT).contains(&Out::Action(Action::SwitchMove { dx: -1, dy: 0 })));
        r.up(LEFT);
        r.down(TAB);
        r.up(TAB);
        assert_eq!(r.down(DOWN), [Out::Action(Action::SwitchMove { dx: 0, dy: 1 })]);
        assert_eq!(r.up(DOWN), []);
        assert_eq!(r.down(LEFT), [Out::Action(Action::SwitchMove { dx: -1, dy: 0 })]);
        r.up(LEFT);
        // Letters only with hints on.
        let off = Options { hints: false, ..OPTS };
        assert!(!r.k.feed(A, true, r.t, off, Focus::Olo).iter().any(|o| matches!(o, Out::Action(_))));
        r.k.feed(A, false, r.t, off, Focus::Olo);
        assert_eq!(r.down(A), [Out::Action(Action::SwitchPick('a'))]);
        r.up(A);
        assert_eq!(r.down(ESC), [Out::Action(Action::SwitchCancel)]);
        r.up(ESC);
        // Cancelled: letting go of ⌘ commits nothing.
        assert_eq!(r.up(LEFTMETA), [Key(RIGHTCTRL, false)]);
    }

    #[test]
    fn arrows_navigate() {
        let mut r = Rig::new();
        r.focus = Focus::Other;
        r.down(LEFTMETA);
        // ⌘← is Home without Ctrl; Ctrl comes back afterwards.
        assert_eq!(r.down(LEFT), [Key(RIGHTCTRL, false), Key(HOME, true)]);
        assert_eq!(r.up(LEFT), [Key(HOME, false), Key(RIGHTCTRL, true)]);
        // ⌘↓ is Ctrl+End.
        assert_eq!(r.down(DOWN), [Key(END, true)]);
        assert_eq!(r.up(DOWN), [Key(END, false)]);
        // ⌘⌫ selects to the line start and deletes.
        assert_eq!(r.down(BACKSPACE), [Key(RIGHTCTRL, false), Key(LEFTSHIFT, true), Key(HOME, true), Key(HOME, false), Key(LEFTSHIFT, false), Key(BACKSPACE, true)]);
        assert_eq!(r.up(BACKSPACE), [Key(BACKSPACE, false), Key(RIGHTCTRL, true)]);
        // Released ⌘ before the arrow: Ctrl stays up.
        r.down(RIGHT);
        assert_eq!(r.up(LEFTMETA), []);
        assert_eq!(r.up(RIGHT), [Key(END, false)]);
        assert!(r.k.down.is_empty());
        // Olo's apps get ⌘↑ and ⌘⌫ as they are (Open Parent, Move to
        // Trash; the kit makes them the line's keys in a text field).
        r.focus = Focus::Olo;
        r.down(LEFTMETA);
        assert_eq!(r.down(UP), [Key(UP, true)]);
        r.up(UP);
        assert_eq!(r.down(BACKSPACE), [Key(BACKSPACE, true)]);
    }

    #[test]
    fn other_apps_move_by_word_with_option() {
        let mut r = Rig::new();
        // Olo's apps take ⌥← as it is.
        r.down(LEFTALT);
        assert_eq!(r.down(LEFT), [Key(LEFT, true)]);
        r.up(LEFT);
        r.up(LEFTALT);
        r.focus = Focus::Other;
        assert_eq!(r.down(LEFTALT), [Key(LEFTALT, true)]);
        // Elsewhere it's Ctrl+←, without the Alt (Back, in a browser)…
        assert_eq!(r.down(LEFT), [Key(LEFTCTRL, true), Key(LEFTALT, false), Key(LEFT, true)]);
        assert_eq!(r.up(LEFT), [Key(LEFT, false), Key(LEFTCTRL, false)]);
        // …which stays up for the next word.
        assert_eq!(r.down(LEFT), [Key(LEFTCTRL, true), Key(LEFT, true)]);
        r.up(LEFT);
        // ⌥⇧→ selects a word on; ⌥⌫ deletes one.
        r.down(LEFTSHIFT);
        assert_eq!(r.down(RIGHT), [Key(LEFTCTRL, true), Key(RIGHT, true)]);
        r.up(RIGHT);
        r.up(LEFTSHIFT);
        assert_eq!(r.down(BACKSPACE), [Key(LEFTCTRL, true), Key(BACKSPACE, true)]);
        r.up(BACKSPACE);
        assert_eq!(r.up(LEFTALT), []);
        assert_eq!(r.down(C), [Key(C, true)]);
        r.up(C);
        assert!(r.k.down.is_empty());
    }

    /// Slack (olo-slack: Chrome, under an `olo.` id) is Chrome: on a Mac,
    /// ⌥← and ⌥→ move a word (Ctrl+← there), ⌘[ and ⌘] go back and on
    /// (Alt+←), as the profile's Chrome keys say.
    #[test]
    fn slack_takes_chromes_keys() {
        assert_eq!(Focus::of("olo.slack", &[], &[]), Focus::Chrome);
        assert_eq!(Focus::of("google-chrome", &[], &[]), Focus::Chrome);
        assert_eq!(Focus::of("olo.tracker", &[], &[]), Focus::Olo);
        assert_eq!(Focus::of("org.gnome.Nautilus", &[], &[]), Focus::Other);
        assert_eq!(Focus::of("olo.terminal", &["olo.terminal".to_owned()], &[]), Focus::Terminal);
        assert_eq!(Focus::of("olo.rex", &["foot".to_owned()], &[]), Focus::Terminal);
        assert_eq!(Focus::of("olo.terminal", &[], &[]), Focus::Terminal);
        assert_eq!(Focus::of("olo.tracker", &[], &[]), Focus::Olo);
        let mut r = Rig::new();
        r.focus = Focus::of("olo.slack", &[], &[]);
        // ⌥←: a word back (Ctrl+←), ⌥ let go of meanwhile; ⌥⇧→ selects one.
        r.down(LEFTALT);
        assert_eq!(r.down(LEFT), [Key(LEFTCTRL, true), Key(LEFTALT, false), Key(LEFT, true)]);
        r.up(LEFT);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(RIGHT), [Key(LEFTCTRL, true), Key(RIGHT, true)]);
        r.up(RIGHT);
        r.up(LEFTSHIFT);
        r.up(LEFTALT);
        // ⌘[ and ⌘]: Back and Forward (Alt+← and Alt+→).
        r.down(LEFTMETA);
        assert_eq!(r.down(LEFTBRACE), [Key(RIGHTCTRL, false), Key(LEFTALT, true), Key(LEFT, true)]);
        r.up(LEFTBRACE);
        assert_eq!(r.down(RIGHTBRACE), [Key(RIGHTCTRL, false), Key(LEFTALT, true), Key(RIGHT, true)]);
        r.up(RIGHTBRACE);
        r.up(LEFTMETA);
        assert!(r.k.down.is_empty(), "{:?}", r.k.down);
        // As an Olo app it had: ⌥← reached it as Alt+← (Back).
        r.focus = Focus::Olo;
        r.down(LEFTALT);
        assert_eq!(r.down(LEFT), [Key(LEFT, true)]);
    }

    /// Chrome's keys as a Mac has them, sent as Linux Chrome takes them;
    /// in another browser, not.
    #[test]
    fn chrome_gets_its_own_keys() {
        let (key_y, key_h, key_i, key_f, key_f11): (u32, u32, u32, u32, u32) = (21, 35, 23, 33, 87);
        let mut r = Rig::new();
        r.focus = Focus::Chrome;
        r.down(LEFTMETA);
        // ⌘Y is History: Ctrl+H (⌘'s Ctrl is the Ctrl it wants).
        assert_eq!(r.down(key_y), [Key(key_h, true)]);
        assert_eq!(r.up(key_y), [Key(key_h, false)]);
        // ⌥⌘I, the developer tools: Ctrl+Shift+I, ⌥ let go of meanwhile.
        r.down(LEFTALT);
        assert_eq!(r.down(key_i), [Key(LEFTSHIFT, true), Key(LEFTALT, false), Key(key_i, true)]);
        r.up(key_i);
        r.up(LEFTALT);
        // ⌘[ is still Back (Alt+←).
        assert_eq!(r.down(LEFTBRACE), [Key(RIGHTCTRL, false), Key(LEFTALT, true), Key(LEFT, true)]);
        r.up(LEFTBRACE);
        r.up(LEFTMETA);
        // ⌃⌘F, full screen: F11, alone.
        r.down(LEFTCTRL);
        r.down(LEFTMETA);
        let out = r.down(key_f);
        assert_eq!(out.last(), Some(&Key(key_f11, true)), "{out:?}");
        assert!(r.k.down.keys().all(|k| ![LEFTCTRL, RIGHTCTRL].contains(k)), "{:?}", r.k.down);
        r.up(key_f);
        r.up(LEFTMETA);
        r.up(LEFTCTRL);
        assert!(r.k.down.is_empty(), "{:?}", r.k.down);
        // In Firefox, ⌘Y is just Ctrl+Y.
        r.focus = Focus::Browser;
        r.down(LEFTMETA);
        assert_eq!(r.down(key_y), [Key(key_y, true)]);
    }

    #[test]
    fn browsers_go_back_and_change_tabs() {
        let mut r = Rig::new();
        r.focus = Focus::Browser;
        r.down(LEFTMETA);
        // ⌘[ is Alt+← (Back), with ⌘'s Ctrl let go of meanwhile.
        assert_eq!(r.down(LEFTBRACE), [Key(RIGHTCTRL, false), Key(LEFTALT, true), Key(LEFT, true)]);
        assert_eq!(r.up(LEFTBRACE), [Key(LEFT, false), Key(LEFTALT, false), Key(RIGHTCTRL, true)]);
        // ⌘⇧] is Ctrl+PgDn (the next tab), without the Shift (that moves the tab).
        r.down(LEFTSHIFT);
        assert_eq!(r.down(RIGHTBRACE), [Key(LEFTSHIFT, false), Key(PAGEDOWN, true)]);
        assert_eq!(r.up(RIGHTBRACE), [Key(PAGEDOWN, false)]);
        assert_eq!(r.up(LEFTSHIFT), []);
        // ⌘⌥← is Ctrl+PgUp.
        r.down(LEFTALT);
        assert_eq!(r.down(LEFT), [Key(LEFTALT, false), Key(PAGEUP, true)]);
        r.up(LEFT);
        r.up(LEFTALT);
        // ⌘C still copies.
        assert_eq!(r.down(C), [Key(C, true)]);
        r.up(C);
        r.up(LEFTMETA);
        assert!(r.k.down.is_empty());
        // Any other program's Back and Forward are Alt+← / Alt+→ too
        // (Slack's); ⌘← is still the line's start.
        r.focus = Focus::Other;
        r.down(LEFTMETA);
        assert_eq!(r.down(LEFTBRACE), [Key(RIGHTCTRL, false), Key(LEFTALT, true), Key(LEFT, true)]);
        r.up(LEFTBRACE);
        assert_eq!(r.down(RIGHTBRACE), [Key(RIGHTCTRL, false), Key(LEFTALT, true), Key(RIGHT, true)]);
        r.up(RIGHTBRACE);
        assert_eq!(r.down(LEFT), [Key(RIGHTCTRL, false), Key(HOME, true)]);
        r.up(LEFT);
        r.up(LEFTMETA);
        assert!(r.k.down.is_empty());
        // Olo's apps take ⌘[ as it is.
        r.focus = Focus::Olo;
        r.down(LEFTMETA);
        assert_eq!(r.down(LEFTBRACE), [Key(LEFTBRACE, true)]);
    }

    #[test]
    fn terminals_keep_ctrl() {
        let mut r = Rig::new();
        r.focus = Focus::Terminal;
        r.down(LEFTMETA);
        assert_eq!(r.down(C), [Key(LEFTSHIFT, true), Key(C, true)]);
        assert_eq!(r.up(C), [Key(C, false), Key(LEFTSHIFT, false)]);
        assert_eq!(r.down(BACKSPACE), [Key(U, true)]);
        r.up(BACKSPACE);
        r.up(LEFTMETA);
        // Physical Ctrl+C is ^C.
        assert_eq!(r.down(LEFTCTRL), [Key(LEFTCTRL, true)]);
        assert_eq!(r.down(C), [Key(C, true)]);
        r.up(C);
        r.up(LEFTCTRL);
        // Either physical Ctrl is the left one, so Ctrl+Shift+- (Ctrl+_)
        // isn't taken for ⌘-, which is the right one.
        assert_eq!(r.down(RIGHTCTRL), [Key(LEFTCTRL, true)]);
        assert_eq!(r.down(LEFTSHIFT), [Key(LEFTSHIFT, true)]);
        assert_eq!(r.down(MINUS), [Key(MINUS, true)]);
        r.up(MINUS);
        r.up(LEFTSHIFT);
        assert_eq!(r.up(RIGHTCTRL), [Key(LEFTCTRL, false)]);
        r.down(LEFTMETA);
        assert_eq!(r.down(MINUS), [Key(LEFTSHIFT, true), Key(MINUS, true)]);
    }

    #[test]
    fn lock_and_shared_ctrl() {
        let mut r = Rig::new();
        r.down(CAPSLOCK);
        r.down(LEFTMETA);
        assert_eq!(r.down(Q), [Out::Action(Action::Shortcut(Shortcut::Lock))]);
        assert_eq!(r.up(Q), []);
        assert_eq!(r.down(A), [Out::Action(Action::Shortcut(Shortcut::Caffeinate))]);
        assert_eq!(r.up(A), []);
        r.up(LEFTMETA);
        // Physical Ctrl and Caps Lock share the left Ctrl.
        assert_eq!(r.down(LEFTCTRL), []);
        assert_eq!(r.up(CAPSLOCK), []);
        assert_eq!(r.up(LEFTCTRL), [Key(LEFTCTRL, false)]);
    }

    #[test]
    fn screenshots() {
        let mut r = Rig::new();
        r.down(LEFTMETA);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(KEY3), [Out::Action(Action::Shortcut(Shortcut::ScreenshotScreen))]);
        assert_eq!(r.up(KEY3), []);
        assert_eq!(r.down(KEY4), [Out::Action(Action::Shortcut(Shortcut::ScreenshotRegion))]);
        r.up(KEY4);
        assert_eq!(r.down(KEY5), [Out::Action(Action::Shortcut(Shortcut::ScreenshotApp))]);
        r.up(KEY5);
        r.up(LEFTSHIFT);
        // ⌘3 without Shift is the app's.
        assert_eq!(r.down(KEY3), [Key(KEY3, true)]);
        r.up(KEY3);
        r.up(LEFTMETA);
        assert_eq!(r.down(SYSRQ), [Out::Action(Action::Shortcut(Shortcut::ScreenshotScreen))]);
        assert_eq!(r.up(SYSRQ), []);
        r.down(LEFTALT);
        assert_eq!(r.down(SYSRQ), [Out::Action(Action::Shortcut(Shortcut::ScreenshotWindow))]);
    }

    #[test]
    fn tiling_and_find() {
        use olo_protocol::Tile;
        let mut r = Rig::new();
        r.focus = Focus::Other;
        // ⌃⌥ arrows tile (as Rectangle's); ⇧⌘ arrows select text.
        r.down(LEFTCTRL);
        r.down(LEFTALT);
        assert_eq!(r.down(LEFT), [Out::Action(Action::Shortcut(Shortcut::Tile(Tile::Left)))]);
        assert_eq!(r.up(LEFT), []);
        assert_eq!(r.down(RIGHT), [Out::Action(Action::Shortcut(Shortcut::Tile(Tile::Right)))]);
        r.up(RIGHT);
        r.up(LEFTALT);
        r.up(LEFTCTRL);
        r.down(LEFTMETA);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(LEFT), [Key(RIGHTCTRL, false), Key(HOME, true)]);
        r.up(LEFT);
        r.up(LEFTSHIFT);
        assert_eq!(r.down(SPACE), [Out::Action(Action::Shortcut(Shortcut::Palette))]);
        r.up(SPACE);
        // ⌘M hides the window in front, whatever the app.
        assert_eq!(r.down(50), [Out::Action(Action::Shortcut(Shortcut::Hide))]);
        assert_eq!(r.up(50), []);
        // ⌘← is still Home.
        assert_eq!(r.down(LEFT), [Key(RIGHTCTRL, false), Key(HOME, true)]);
        r.up(LEFT);
        // A tap of ⌘ alone is nothing unless chosen.
        r.up(LEFTMETA);
        r.down(LEFTMETA);
        let off = Options { palette_on_tap: false, ..OPTS };
        r.t += Duration::from_millis(10);
        assert_eq!(r.k.feed(LEFTMETA, false, r.t, off, Focus::Olo), [Key(RIGHTCTRL, false)]);
    }

    /// A group of shortcuts: its first chord begins it (and reaches no
    /// program); the next key picks from it, alone or with the first's
    /// modifiers still held, or lets go of it (Escape, a key that's none
    /// of its own), and reaches no program either way; modifiers
    /// meanwhile are still modifiers; left too long, the next key is its
    /// own again.
    #[test]
    fn a_group_is_begun_and_picked_from() {
        const Z: u32 = 44;
        const V: u32 = 47;
        const F: u32 = 33;
        const W: u32 = 17;
        const C: u32 = 46;
        let mut r = Rig::new();
        let begun = |first: &str| vec![Out::Action(Action::ChordBegun(first.parse().unwrap()))];
        let picked = |s: Shortcut| vec![Out::Action(Action::ChordEnded), Out::Action(Action::Shortcut(s))];
        let hold = |r: &mut Rig| {
            for k in [LEFTCTRL, LEFTALT, LEFTMETA] {
                r.down(k);
            }
        };
        let lift = |r: &mut Rig| {
            for k in [LEFTMETA, LEFTALT, LEFTCTRL] {
                r.up(k);
            }
        };
        // ⌃⌥⌘Z, let go of, then V: Zoom Vertically. Neither key is typed.
        hold(&mut r);
        assert_eq!(r.down(Z), begun("Ctrl+Alt+Cmd+Z"));
        assert_eq!((r.up(Z), r.k.chord_waiting()), (vec![], "Ctrl+Alt+Cmd+Z".parse().ok()));
        lift(&mut r);
        assert_eq!(r.down(V), picked(Shortcut::ZoomVertical));
        assert_eq!((r.up(V), r.k.chord_waiting()), (vec![], None));
        // The same with ⌃⌥⌘ still held for the second key.
        hold(&mut r);
        assert_eq!(r.down(Z), begun("Ctrl+Alt+Cmd+Z"));
        r.up(Z);
        assert_eq!(r.down(Z), picked(Shortcut::Zoom));
        r.up(Z);
        // Float's three, and one of Move's.
        for (first, key, does) in
            [(F, F, Shortcut::Float), (F, W, Shortcut::FloatAlone), (F, A, Shortcut::FloatApp), (V, KEY3, Shortcut::WindowToWorkspace(2)), (V, RIGHT, Shortcut::WindowToNextWorkspace)]
        {
            assert_eq!(r.down(first).len(), 1, "{first} begins a group");
            r.up(first);
            assert_eq!(r.down(key), picked(does));
            r.up(key);
        }
        lift(&mut r);
        // Escape, or a key that's none of the group's: let go of, typed nowhere.
        for key in [ESC, Q] {
            hold(&mut r);
            r.down(Z);
            r.up(Z);
            lift(&mut r);
            assert_eq!((r.down(key), r.up(key)), (vec![Out::Action(Action::ChordEnded)], vec![]));
        }
        // A modifier meanwhile is a modifier; with Shift, V is not V.
        hold(&mut r);
        r.down(Z);
        r.up(Z);
        lift(&mut r);
        assert_eq!(r.down(LEFTSHIFT), [Key(LEFTSHIFT, true)]);
        assert!(r.k.chord_waiting().is_some());
        assert_eq!(r.down(V), [Out::Action(Action::ChordEnded)]);
        r.up(V);
        r.up(LEFTSHIFT);
        // Left too long (app_server's timer lets go of it then; a key
        // that came all the same is typed).
        hold(&mut r);
        r.down(Z);
        r.up(Z);
        lift(&mut r);
        r.t += CHORD_WAIT;
        assert_eq!(r.down(C), [Out::Action(Action::ChordEnded), Key(C, true)]);
        r.up(C);
        // Let go of by something else (the pointer pressed): gone.
        hold(&mut r);
        r.down(Z);
        assert!(r.k.chord_let_go() && !r.k.chord_let_go() && r.k.chord_waiting().is_none());
        r.up(Z);
        lift(&mut r);
        // Its first chord is app_server's: no program may take it.
        assert!(r.k.is_bound("Ctrl+Alt+Cmd+Z".parse().unwrap()) && r.k.is_bound("Ctrl+Alt+Return".parse().unwrap()));
    }

    /// An app's command with keys of two parts: begun and picked as
    /// app_server's are, and handed on by its entry's id; Chrome's is
    /// pressed as Chrome takes it.
    #[test]
    fn an_apps_command_by_two_parts() {
        const K: u32 = 37;
        const S: u32 = 31;
        const T: u32 = 20;
        let mut r = Rig::new();
        r.k.set_app_chords(vec![("Cmd+K Cmd+S".parse().unwrap(), "app.save"), ("Cmd+K T".parse().unwrap(), "chrome.new-tab")]);
        r.down(LEFTMETA);
        assert_eq!(r.down(K), [Out::Action(Action::ChordBegun("Cmd+K".parse().unwrap()))]);
        r.up(K);
        assert_eq!(r.down(S), [Out::Action(Action::ChordEnded), Out::Action(Action::AppCommand("app.save"))]);
        r.up(S);
        r.up(LEFTMETA);
        // In Chrome, New Tab by ⌘K T is Ctrl+T to Chrome.
        r.focus = Focus::Chrome;
        r.down(LEFTMETA);
        r.down(K);
        r.up(K);
        r.up(LEFTMETA);
        let outs = r.down(T);
        assert_eq!(outs.first(), Some(&Out::Action(Action::ChordEnded)));
        assert!(outs.contains(&Key(LEFTCTRL, true)) && outs.contains(&Key(T, true)) && !outs.iter().any(|o| matches!(o, Out::Action(Action::AppCommand(_)))), "{outs:?}");
        let outs = r.up(T);
        assert!(outs.contains(&Key(T, false)), "{outs:?}");
    }

    /// What a key costs the keymap (`cargo test --release -p app_server
    /// --lib what_a_key_costs -- --ignored --nocapture`): a plain key down
    /// and up, and one with ⌘ held, with a Mac profile's shortcuts.
    #[test]
    #[ignore]
    fn what_a_key_costs() {
        const C: u32 = 46;
        const N: u32 = 400_000;
        let mut r = Rig::new();
        for round in 0..3 {
            let t = Instant::now();
            for _ in 0..N {
                std::hint::black_box(r.k.feed(C, true, r.t, r.opts, r.focus));
                std::hint::black_box(r.k.feed(C, false, r.t, r.opts, r.focus));
            }
            let plain = t.elapsed().as_nanos() as f64 / N as f64;
            r.k.feed(LEFTMETA, true, r.t, r.opts, r.focus);
            let t = Instant::now();
            for _ in 0..N {
                std::hint::black_box(r.k.feed(C, true, r.t, r.opts, r.focus));
                std::hint::black_box(r.k.feed(C, false, r.t, r.opts, r.focus));
            }
            let held = t.elapsed().as_nanos() as f64 / N as f64;
            r.k.feed(LEFTMETA, false, r.t, r.opts, r.focus);
            eprintln!("round {round}: a plain key, down and up: {plain:.0} ns; with the command key held: {held:.0} ns");
        }
    }

    #[test]
    fn records_a_shortcut() {
        let mut r = Rig::new();
        r.k.record(true);
        r.down(LEFTCTRL);
        r.down(LEFTMETA);
        // Not acted on (Ctrl+⌘Q locks), just recorded.
        let lock_keys = r.down(Q);
        assert_eq!(lock_keys, [Out::Recorded(Some(Some("Ctrl+Cmd+Q".parse().unwrap())))]);
        assert_eq!(r.up(Q), []);
        r.up(LEFTMETA);
        r.up(LEFTCTRL);
        r.k.record(true);
        assert_eq!(r.down(ESC), [Out::Recorded(None)]);
        r.up(ESC);
        r.k.record(true);
        assert_eq!(r.down(BACKSPACE), [Out::Recorded(Some(None))]);
        r.up(BACKSPACE);
        // Recording ends with the one key.
        assert_eq!(r.down(C), [Key(C, true)]);
    }

    /// On a PC keyboard with the Mac profile, Alt swapped with the Windows
    /// key: the key beside the space bar is ⌘ (apps see Ctrl), the
    /// Windows key Option (Alt).
    #[test]
    fn alt_and_super_swapped() {
        let mut k = Keymap::default();
        let opts = Options { palette_on_tap: false, ..OPTS };
        let t = Instant::now();
        let s = swap_alt_super;
        // Alt+C: ⌘C, Copy (Ctrl+C to apps).
        assert!(k.feed(s(LEFTALT), true, t, opts, Focus::Olo).contains(&Key(CMD_CTRL, true)));
        assert_eq!(k.feed(s(C), true, t, opts, Focus::Olo), [Key(C, true)]);
        k.feed(s(C), false, t, opts, Focus::Olo);
        assert!(k.feed(s(LEFTALT), false, t, opts, Focus::Olo).contains(&Key(CMD_CTRL, false)));
        // The Windows key: Alt.
        assert_eq!(k.feed(s(LEFTMETA), true, t, opts, Focus::Olo), [Key(LEFTALT, true)]);
        assert_eq!(k.feed(s(LEFTMETA), false, t, opts, Focus::Olo), [Key(LEFTALT, false)]);
        assert_eq!((s(RIGHTALT), s(RIGHTMETA)), (RIGHTMETA, RIGHTALT));
    }

    #[test]
    fn disabled_passes_through() {
        let mut k = Keymap::default();
        let off = Options { command: CommandKey::Control, caps_lock_control: false, frame_tabs: false, palette_on_tap: false, commands: true, hints: false, double_press: Duration::from_millis(400) };
        let t = Instant::now();
        assert_eq!(k.feed(LEFTMETA, true, t, off, Focus::Olo), [Key(LEFTMETA, true)]);
        assert_eq!(k.feed(TAB, true, t, off, Focus::Olo), [Key(TAB, true)]);
        assert_eq!(k.feed(CAPSLOCK, true, t, off, Focus::Olo), [Key(CAPSLOCK, true)]);
    }

    #[test]
    fn command_shortcuts_start_the_persons_programs() {
        use olo_protocol::shortcuts::CommandShortcut;
        const Z: u32 = 44;
        let p = KeyboardProfile::builtin(Platform::Windows);
        let command = |keys: &str| CommandShortcut { name: "Speak".into(), command: "/bin/true".into(), keys: vec![keys.into()] };
        // The person's own before the platform's: Win+Left is Snap Left until they take it.
        let commands = [command("Cmd+Q"), command("Cmd+Left"), CommandShortcut { command: " ".into(), ..command("Cmd+Z") }];
        let mut r = Rig::with(&p);
        r.k.set_bindings(olo_protocol::shortcuts::bindings_with(&p, &commands));
        r.down(LEFTMETA);
        assert_eq!(r.down(Q), [Out::Action(Action::Shortcut(Shortcut::Command(0)))]);
        r.up(Q);
        assert_eq!(r.down(LEFT), [Out::Action(Action::Shortcut(Shortcut::Command(1)))]);
        r.up(LEFT);
        // One with no program binds nothing.
        assert_ne!(r.down(Z), [Out::Action(Action::Shortcut(Shortcut::Command(2)))]);
        r.up(Z);
        // The Windows key was used for a shortcut, so letting go of it isn't a tap that opens the palette.
        assert_eq!(r.up(LEFTMETA), [Key(LEFTMETA, false)]);

        // Two parts, the second pressed with the first's modifiers still held.
        const Y: u32 = 21;
        const U: u32 = 22;
        r.k.set_bindings(olo_protocol::shortcuts::bindings_with(&p, &[command("Ctrl+Alt+Y U")]));
        r.down(LEFTCTRL);
        r.down(LEFTALT);
        r.down(Y);
        r.up(Y);
        assert!(r.down(U).contains(&Out::Action(Action::Shortcut(Shortcut::Command(0)))));
        r.up(U);
        r.up(LEFTALT);
        r.up(LEFTCTRL);

        const L: u32 = 38;
        // A group waiting for its second key never takes Lock (Win+L): the
        // group is let go of and the screen locks.
        r.down(LEFTCTRL);
        r.down(LEFTALT);
        r.down(Y);
        r.up(Y);
        r.up(LEFTALT);
        r.up(LEFTCTRL);
        r.down(LEFTMETA);
        assert!(r.down(L).contains(&Out::Action(Action::Shortcut(Shortcut::Lock))));
        r.up(L);
        r.up(LEFTMETA);

        // While commands may not start (locked, the Palette open): Win+Q is
        // a key like any other, for whoever has the keyboard.
        r.k.set_bindings(olo_protocol::shortcuts::bindings_with(&p, &commands));
        r.opts.commands = false;
        r.down(LEFTMETA);
        assert!(r.down(Q).iter().all(|o| !matches!(o, Out::Action(_))));
        r.up(Q);
        r.up(LEFTMETA);
    }

    #[test]
    fn a_pending_command_does_not_swallow_the_start_of_lock() {
        use olo_protocol::shortcuts::{CommandShortcut, bindings_with};
        let mut p = KeyboardProfile::builtin(Platform::Windows);
        p.shortcuts.insert("lock".into(), vec!["Cmd+K L".into()]);
        let command = |keys: &str| CommandShortcut { name: "Read".into(), command: "/bin/true".into(), keys: vec![keys.into()] };
        let mut r = Rig::with(&p);
        r.k.set_bindings(bindings_with(&p, &[command("Ctrl+Y U"), command("Alt+Q")]));
        r.down(LEFTCTRL);
        r.down(21); // Y
        r.up(21);
        r.up(LEFTCTRL);
        assert!(r.k.chord_waiting().is_some());
        r.down(LEFTMETA);
        r.down(37); // K
        r.up(37);
        r.up(LEFTMETA);
        assert!(r.down(38).contains(&Out::Action(Action::Shortcut(Shortcut::Lock))));
        r.up(38);
    }

    #[test]
    fn a_command_on_alt_q_leaves_altgr_q_for_typing() {
        let p = KeyboardProfile::builtin(Platform::Windows);
        let mut r = Rig::with(&p);
        let row = olo_protocol::shortcuts::CommandShortcut { name: "Read".into(), command: "/bin/true".into(), keys: vec!["Alt+Q".into()] };
        r.k.set_bindings(olo_protocol::shortcuts::bindings_with(&p, &[row]));
        r.down(RIGHTALT);
        assert_eq!(r.down(Q), [Key(Q, true)]);
        r.up(Q);
        r.up(RIGHTALT);
        r.down(LEFTALT);
        assert!(r.down(Q).contains(&Out::Action(Action::Shortcut(Shortcut::Command(0)))));
    }

    #[test]
    fn windows_keys() {
        use olo_protocol::Tile;
        let mut r = Rig::with(&KeyboardProfile::builtin(Platform::Windows));
        // Ctrl is Ctrl, the command key itself.
        assert_eq!(r.down(LEFTCTRL), [Key(LEFTCTRL, true)]);
        assert_eq!(r.down(C), [Key(C, true)]);
        r.up(C);
        r.up(LEFTCTRL);
        // The Windows key: Snap, and a tap alone is the palette (Start).
        assert_eq!(r.down(LEFTMETA), [Key(LEFTMETA, true)]);
        assert_eq!(r.down(LEFT), [Out::Action(Action::Shortcut(Shortcut::Tile(Tile::Left)))]);
        r.up(LEFT);
        assert_eq!(r.up(LEFTMETA), [Key(LEFTMETA, false)]);
        r.down(LEFTMETA);
        assert_eq!(r.up(LEFTMETA), [Key(LEFTMETA, false), Out::Action(Action::Palette)]);
        // Alt+Tab is Twitcher while Alt is held; Alt+Shift+Tab goes back.
        r.down(LEFTALT);
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: false, all: true })]);
        r.up(TAB);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: true, all: true })]);
        r.up(TAB);
        r.up(LEFTSHIFT);
        assert_eq!(r.down(RIGHT), [Out::Action(Action::SwitchMove { dx: 1, dy: 0 })]);
        r.up(RIGHT);
        assert_eq!(r.up(LEFTALT), [Key(LEFTALT, false), Out::Action(Action::SwitchDone)]);
        // Home is Home: nothing is translated, for any program.
        r.focus = Focus::Other;
        r.down(LEFTALT);
        assert_eq!(r.down(LEFT), [Key(LEFT, true)]);
        r.up(LEFT);
        r.up(LEFTALT);
        // Ctrl+Shift+Esc: Task Manager, Activity Monitor here.
        r.down(LEFTCTRL);
        r.down(LEFTSHIFT);
        assert_eq!(r.down(ESC), [Out::Action(Action::Shortcut(Shortcut::ActivityMonitor))]);
    }

    #[test]
    fn beos_keys() {
        const F1: u32 = 59;
        let mut r = Rig::with(&KeyboardProfile::builtin(Platform::Beos));
        // The left Alt is the command key: Ctrl for apps.
        assert_eq!(r.down(LEFTALT), [Key(RIGHTCTRL, true)]);
        assert_eq!(r.down(C), [Key(C, true)]);
        r.up(C);
        // Alt+← is Ctrl+←, a word back, as it is on BeOS.
        assert_eq!(r.down(LEFT), [Key(LEFT, true)]);
        r.up(LEFT);
        // Alt+F1: workspace 1.
        assert_eq!(r.down(F1), [Out::Action(Action::Shortcut(Shortcut::Workspace(0)))]);
        r.up(F1);
        assert_eq!(r.up(LEFTALT), [Key(RIGHTCTRL, false)]);
        // The Super key is Option: Alt for apps.
        assert_eq!(r.down(LEFTMETA), [Key(LEFTALT, true)]);
        assert_eq!(r.up(LEFTMETA), [Key(LEFTALT, false), Out::Action(Action::Palette)]);
        // Ctrl+Tab is Twitcher while Ctrl is held.
        r.down(LEFTCTRL);
        assert_eq!(r.down(TAB), [Out::Action(Action::NextApp { back: false, all: true })]);
        r.up(TAB);
        assert_eq!(r.up(LEFTCTRL), [Key(LEFTCTRL, false), Out::Action(Action::SwitchDone)]);
        // Ctrl+Alt+Z zooms, Ctrl+Alt+Del is Team Monitor (Activity Monitor).
        r.t += Duration::from_secs(1);
        r.down(LEFTCTRL);
        r.down(LEFTALT);
        assert_eq!(r.down(44), [Out::Action(Action::Shortcut(Shortcut::Zoom))]);
        r.up(44);
        assert_eq!(r.down(DELETE), [Out::Action(Action::Shortcut(Shortcut::ActivityMonitor))]);
        r.up(DELETE);
        r.up(LEFTALT);
        r.up(LEFTCTRL);
        // A terminal: Alt+C is Ctrl+Shift+C (copy); Alt+⌫ a word.
        r.focus = Focus::Terminal;
        r.down(LEFTALT);
        assert_eq!(r.down(C), [Key(LEFTSHIFT, true), Key(C, true)]);
        r.up(C);
        assert_eq!(r.down(BACKSPACE), [Key(BACKSPACE, true)]);
    }

    #[test]
    fn reset_releases_everything() {
        let mut r = Rig::new();
        r.down(LEFTMETA);
        r.down(LEFTSHIFT);
        r.down(TAB);
        assert_eq!(r.k.reset(), [Key(LEFTSHIFT, false), Key(RIGHTCTRL, false), Out::Action(Action::SwitchDone)]);
        assert_eq!(r.up(TAB), [Key(TAB, false)]);
    }
}
