//! BeOS menus: a [`Menu`] of items (commands, separators, submenus),
//! shown as a popup over a window ([`popup`], [`context_menu`]): a
//! Wayland popup, so it can reach past the window's edge, which the
//! compositor keeps on screen (flipped or slid). It's a window on the
//! looper of the window it opened over, so what's chosen is handed over
//! at once. Drawn as BeOS drew them: the menu colour in a dark outline
//! with a light inner edge on top and left, the item under the pointer
//! or chosen from the keyboard in the selection colours, check marks,
//! separators as a groove, a triangle for a submenu, which opens beside
//! its item. ↑ ↓ choose, → opens a submenu, ← and Escape close a level,
//! Enter or Space takes the item; a release over an item takes it.
//! Agents read each item (`MenuItem`, with whether it's checked or can
//! be chosen). One taller than its display scrolls, with an arrow at
//! each end there's more past (the pointer resting there scrolls it),
//! the wheel and the keys.
//!
//! What's chosen is a command by name, as BeOS's menu items carried a
//! message's `what`: the same names the command palette and agents
//! choose by. It goes to a handler on the window's looper; a window's
//! own view takes it in `View::command` ([`on_command`]).

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use olo_interface::{
    Bounds, ContentMask, Corner, Cx, Element, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, LocalWindow, MouseButton, MouseMoveEvent, MouseUpEvent, NodeRef, Painter,
    ParentElement as _, PathBuilder, Pixels, Point, ScrollWheelEvent, SharedString, Styled as _, TimerId, View, WindowCx, WindowId, WindowKind, WindowSpec, canvas, div, point, px, size,
};

use crate::{
    agent,
    keys::{self, Shortcut},
    style, theme,
};

pub use crate::style::check_mark;

pub const ITEM_HEIGHT: f32 = 20.0;
const SEPARATOR_HEIGHT: f32 = 10.0;
/// Where an item's label begins, from its left: past the check column,
/// whose mark stands midway between the frame's inner line and the label
/// ([`CHECK_MIDDLE`]), about five points clear of each (both looks at
/// the menus, 2026-11-27 and 28: "Give the checkmark column slightly
/// more breathing room (~4–5pt on each side of ✓)"; "Move it to an 8pt
/// inset at about 8pt tall").
const ITEM_LEFT: f32 = 21.0;
/// The check column's middle, from an item's left: halfway between the
/// frame's inner line (a line in from the item's left) and the label.
const CHECK_MIDDLE: f32 = (1.0 + ITEM_LEFT) / 2.0;
const ITEM_RIGHT: f32 = 14.0;
const SHORTCUT_GAP: f32 = 28.0;
const POPUP_BORDER: f32 = 1.0;
/// How far left of a field a menu of plain items opens over it
/// ([`popup_over`]: its check column left of the field's words).
pub(crate) const POPUP_REACH: f32 = POPUP_BORDER + ITEM_LEFT - olo_kit_base::metrics::TEXT_INSET;
/// How much of the shine a dark menu's right and bottom inner edge has
/// (its top and left have all of it): 1.5 to 1 against the menu's own
/// ground where the near edge is 1.7 to 1. (At 0.6, 1.4 to 1, Gemini 4
/// Neon found it "too faint to separate the menu cleanly"; Opus 5.5,
/// "don't dim the far edge further".)
const FAR_EDGE: f32 = 0.8;
/// The room above a menu's first item and under its last: a separator's
/// half and a point, so a group at either end of a menu is as far from
/// the frame's inner line as one is from a separator (its capitals'
/// tops under a separator or the top, its baseline over one or the
/// foot). At 4, the first and last groups sat tighter than the rest
/// ("`Quit` sits closer to the bottom menu border than `About …` sits to
/// the top border"; "it sits visibly above vertical centre in its top
/// compartment": Gemini 4 Neon's looks, 2026-11-26 and 27).
const POPUP_PAD: f32 = SEPARATOR_HEIGHT / 2.0 + 1.0;
/// How far an item's label stands above its row's middle: centred by its
/// capitals, a label's lowercase and descenders sat low in the selection
/// bar, and a separator looked nearer the row above it than the one
/// under it ("Shift menu item text baselines upward by about 1.5–2px (at
/// 1x) so the text sits visually centered inside the hover highlight
/// bar"; "every etched separator sits visibly closer to the baseline of
/// the row above it than to the cap-top of the row below it": Gemini 4
/// Neon's looks at the menus, 2026-11-27 and 28). Its check mark, icon,
/// keys and submenu triangle stand on the label's line with it.
const LABEL_LIFT: f32 = 1.0;
const MIN_WIDTH: f32 = 120.0;
/// A menu taller than its display: kept this far from the display's top
/// and bottom, with a scroll arrow this tall at each end there's more
/// past, which scrolls it this fast while the pointer rests on it.
const SCREEN_MARGIN: f32 = 24.0;
const ARROW_HEIGHT: f32 = 16.0;
const ARROW_SPEED: f32 = 480.0;
/// Item icons, and the room between one and its label.
const ICON_SIZE: f32 = 16.0;
const ICON_GAP: f32 = olo_kit_base::metrics::MARK_GAP;

/// Where a popup's item icons go (their left edge, if the menu has any)
/// and where the labels start, from the item's left. Check marks keep
/// their column in front of the icons when the menu has both.
fn columns(menu: &Menu) -> (Option<f32>, f32) {
    if !menu.has_icons() {
        return (None, ITEM_LEFT);
    }
    let checks = menu.items.iter().any(|item| matches!(item, MenuItem::Action(a) if a.checked));
    let icon = if checks { ITEM_LEFT } else { 6.0 };
    (Some(icon), icon + ICON_SIZE + ICON_GAP)
}

/// An item's icon in its column (the generic application's if there's
/// no such icon), faded when it can't be chosen: centred on `middle`, its
/// label's capitals' middle.
fn item_icon(g: &mut Painter, row: Bounds<Pixels>, middle: Pixels, left: f32, name: &str, enabled: bool) {
    let r = style::snap_centred(g, point(row.left() + px(left + ICON_SIZE / 2.0), middle), ICON_SIZE, ICON_SIZE);
    g.with_element_opacity(Some(if enabled { 1.0 } else { 110.0 / 255.0 }), |g| {
        if !crate::icons::paint(g, r, name) {
            crate::icons::paint(g, r, "application");
        }
    });
}

/// A menu: its title (a menu bar's, a submenu's item) and items.
///
/// Its words are [`SharedString`]s: a window says its menus at every
/// body (as it says everything it shows), and most of their words are
/// fixed (`"Copy"`, `"copy"`), kept as they're given rather than copied
/// each time; words made as it goes (a file's name) are shared, so a
/// menu handed on (to a popup, to agents) copies none of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Menu {
    pub title: SharedString,
    pub items: Vec<MenuItem>,
    /// Drawn beside the title where this is a submenu (an icon name).
    pub icon: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuItem {
    Action(Action),
    Separator,
    Submenu(Menu),
}

/// What in `menu` (a bar's menu, or a popup) isn't as Olo's menus are
/// grouped (HACKING, "Menus in groups"), a line each: in a submenu named
/// for a verb, an item or a submenu that says the verb again before
/// where it goes or what with ("Move ▸ Move to Workspace 2", "Show ▸
/// Show on AirPlay": the verb is the menu's). The verb itself, or the
/// verb and how ("Zoom ▸ Zoom Vertically"), is as it should be. By the
/// words as the app wrote them, in English: in another language a
/// submenu's title is that language's, and nothing is found.
pub fn review_groups(menu: &Menu) -> Vec<String> {
    const WHERE: &[&str] = &["to", "on", "in", "into", "onto", "with", "from"];
    fn walk(menu: &Menu, group: bool, found: &mut Vec<String>) {
        for item in &menu.items {
            let (said, sub) = match item {
                MenuItem::Action(a) => (if a.english.is_empty() { &a.label } else { &a.english }, None),
                MenuItem::Submenu(s) => (&s.title, Some(s)),
                MenuItem::Separator => continue,
            };
            if group
                && let Some(rest) = said.strip_prefix(menu.title.as_ref()).and_then(|r| r.strip_prefix(' '))
                && let Some((first, what)) = rest.split_once(' ')
                && WHERE.contains(&first.to_lowercase().as_str())
            {
                found.push(format!("{} ▸ {said}: the verb is the menu’s, say “{what}”", menu.title));
            }
            if let Some(s) = sub {
                walk(s, true, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(menu, false, &mut found);
    found
}

/// Horizontal indent per nesting level for hierarchical tree items ([`Menu::tree`]).
const TREE_INDENT: f32 = 14.0;

/// Semantic colour tone for a menu item's right-aligned status detail ([`Menu::detail_status`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailTone {
    #[default]
    Secondary,
    Muted,
    Warning,
    Error,
}

/// Right-aligned secondary metadata on a [`Menu`] item, optionally highlighting a trailing status word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailText {
    pub prefix: SharedString,
    pub status: Option<(SharedString, DetailTone)>,
}

/// Tree branch geometry for a hierarchical [`Menu`] item ([`Menu::tree`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeBranch {
    /// Nesting depth (`1` = direct child of the parent item above it).
    pub depth: usize,
    /// True when this item is the last sibling at its depth (`└─` instead of `├─`).
    pub is_last: bool,
    /// For each ancestor level `0..depth - 1`, true if that ancestor has more siblings below (`│`).
    pub guides: Vec<bool>,
}

/// A command in a menu.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Action {
    /// Its words, in the person's language.
    pub label: SharedString,
    /// Its words as the app wrote them, in English: what the menus'
    /// check reads (`app_menu`), a command's name being the code's.
    pub english: SharedString,
    pub command: SharedString,
    pub enabled: bool,
    /// An informational row, readable without being a command.
    pub informational: bool,
    pub checked: bool,
    /// Its keys as the app presses them (the command key is Ctrl):
    /// apps give the Mac's ([`Menu::key`]), [`resolve`] the profile's.
    pub shortcut: Option<Shortcut>,
    /// Its keys as shown ("⌘C", "Ctrl+C"): the shortcut's, or keys the
    /// window doesn't take itself (a desktop shortcut, a chord).
    pub keys: Option<SharedString>,
    /// Quiet right-aligned secondary metadata (e.g. subagent harness & live state).
    pub detail: Option<DetailText>,
    /// Optional hierarchical tree branch geometry painted with pixel-snapped BeOS guides.
    pub tree: Option<TreeBranch>,
    /// Drawn at its left (an icon name, as for `icons::paint`). A menu
    /// with any gives them all a column, between the check marks and the
    /// labels.
    pub icon: Option<SharedString>,
    /// Kept separate so sorting and type-ahead use the name alone.
    pub window_emoji: Option<SharedString>,
    /// A colour it stands for, drawn as a swatch in the icons' column (a
    /// Color menu's choices).
    pub swatch: Option<Hsla>,
    /// It stands for a minimized window, in a list of windows: a hollow
    /// diamond where the check mark goes, as a Mac's Window menu shows
    /// one. It can still be chosen (to bring it back), so its label is
    /// as any that can (lighter, it was a third grey beside a note's and
    /// a dimmed item's: Opus's look, 2026-11-28).
    pub minimized: bool,
}

impl Menu {
    pub fn new(title: impl Into<SharedString>) -> Menu {
        Menu { title: crate::words::ellipsis(crate::words::of(title)), items: Vec::new(), icon: None }
    }

    /// The last item's (an action's or a submenu's) icon.
    pub fn icon(mut self, name: impl Into<SharedString>) -> Menu {
        match self.items.last_mut() {
            Some(MenuItem::Action(a)) => a.icon = Some(name.into()),
            Some(MenuItem::Submenu(m)) => m.icon = Some(name.into()),
            _ => {}
        }
        self
    }

    /// Whether any item has an icon, so the popup has an icon column.
    pub fn has_icons(&self) -> bool {
        self.items.iter().any(|item| match item {
            MenuItem::Action(a) => a.icon.is_some() || a.swatch.is_some(),
            MenuItem::Submenu(m) => m.icon.is_some(),
            MenuItem::Separator => false,
        })
    }

    /// Adds a command.
    /// Adds a command. (Its words written with three full stops at their
    /// end are shown with the one ellipsis: `words::ellipsis`.)
    pub fn item(mut self, label: impl Into<SharedString>, command: impl Into<SharedString>) -> Menu {
        let written: SharedString = label.into();
        let label = crate::words::ellipsis(crate::words::of(written.clone()));
        self.items.push(MenuItem::Action(Action { label, english: crate::words::ellipsis(written), command: command.into(), enabled: true, ..Default::default() }));
        self
    }

    /// A status line in the popup, skipped by keyboard and pointer
    /// selection: in the detail size and the secondary text's grey, so
    /// it reads as said, not as an item that can't be chosen now.
    pub fn note(mut self, label: impl Into<SharedString>) -> Menu {
        let english = label.into();
        self.items.push(MenuItem::Action(Action { label: crate::words::of(english.clone()), english, informational: true, ..Default::default() }));
        self
    }

    pub fn separator(mut self) -> Menu {
        self.items.push(MenuItem::Separator);
        self
    }

    /// As it's shown: no separator at either end or two together (as left
    /// where items a menu has only sometimes aren't there).
    fn tidied(mut self) -> Menu {
        let mut items = Vec::with_capacity(self.items.len());
        for item in self.items {
            if matches!(item, MenuItem::Separator) && matches!(items.last(), None | Some(MenuItem::Separator)) {
                continue;
            }
            items.push(item);
        }
        if matches!(items.last(), Some(MenuItem::Separator)) {
            items.pop();
        }
        self.items = items;
        self
    }

    pub fn submenu(mut self, menu: Menu) -> Menu {
        self.items.push(MenuItem::Submenu(menu));
        self
    }

    /// Move to Agent Screen ▸ (titled `title`): each agent screen running,
    /// by the name the person gave it, then New Agent Screen; commands
    /// `prefix` and the screen's name (`olo_kit_base::moving`'s
    /// `SCREEN_COMMAND`, `NEW_SCREEN_COMMAND` with no prefix of its own).
    /// The program keeps running as it goes (`olo-screen take`).
    pub fn agent_screens(title: impl Into<SharedString>, screens: &[olo_kit_base::moving::RunningScreen], prefix: &str) -> Menu {
        let mut m = Menu::new(title);
        for s in screens {
            m = m.item(s.label.clone(), format!("{prefix}{}{}", olo_kit_base::moving::SCREEN_COMMAND, s.name));
        }
        if !screens.is_empty() {
            m = m.separator();
        }
        m.item("New Agent Screen", format!("{prefix}{}", olo_kit_base::moving::NEW_SCREEN_COMMAND))
    }

    /// Show on AirPlay ▸ or Play On ▸ (titled `title`): each AirPlay
    /// receiver paired with, by name (`olo_protocol::airplay::paired`: a
    /// small file, no network asked), then Pair a Receiver… for another
    /// (greyed "No Receivers Paired" above it when there are none): what
    /// one goes to AirPlay's panel from here to do, said as that. (It
    /// said "AirPlay Settings…": a second settings item in the bars of
    /// the apps that have this menu, whose one way to settings is their
    /// Preferences…, `Menu::app_items`.) Commands are `prefix` and
    /// `airplay::MENU_COMMAND` with the receiver's key, or
    /// `airplay::SETTINGS_COMMAND`, as `airplay::menu_command` reads
    /// them; the app runs `show_on` or `play_on` with the key, or
    /// `open_settings`.
    pub fn airplay(title: impl Into<SharedString>, paired: &[olo_protocol::airplay::Paired], prefix: &str) -> Menu {
        use olo_protocol::airplay::{MENU_COMMAND, SETTINGS_COMMAND};
        let mut m = Menu::new(title);
        if paired.is_empty() {
            m = m.item("No Receivers Paired", "none").enabled(false);
        }
        for p in paired {
            m = m.item(p.name.clone(), format!("{prefix}{MENU_COMMAND}{}", p.key()));
        }
        m.separator().item("Pair a Receiver…", format!("{prefix}{SETTINGS_COMMAND}"))
    }

    /// Move to Window ▸ (titled `title`): every tabbed app's tab, and tab
    /// group, offers its app's other windows by their titles, in
    /// alphabetical order, each item's command what `others` gives with
    /// it; with none, "No Other Windows", greyed. Moved there, the tab (or
    /// the group's tabs) goes in after the window's own and shows; a
    /// window whose last tab went closes (Ben, 2026-11-08: "a pattern and
    /// works for all tabbed olo apps … if that leaves no more tabs in the
    /// origin window then that window should close"). Terminal's tabs and
    /// tab groups, and a window's own tab (the window menu: into that
    /// window's group) use it.
    pub fn move_to_window(title: impl Into<SharedString>, others: impl IntoIterator<Item = (String, String)>) -> Menu {
        let mut others: Vec<(String, String)> = others.into_iter().collect();
        others.sort_by(|a, b| olo_kit_base::files::natural_cmp(&a.0, &b.0));
        let mut m = Menu::new(title);
        if others.is_empty() {
            return m.item("No Other Windows", "none").enabled(false);
        }
        for (label, command) in others {
            m = m.item(label, command);
        }
        m
    }

    /// Show the window's emoji beside the last command's label, after any app icon.
    pub fn window_emoji(mut self, sequence: impl Into<SharedString>) -> Self {
        if let Some(MenuItem::Action(action)) = self.items.last_mut() {
            let sequence = sequence.into();
            action.window_emoji = (!sequence.is_empty()).then_some(sequence);
        }
        self
    }

    /// Its items in alphabetical order by what they say (natural order,
    /// case aside: "Item 2" before "item 10"), each run between
    /// separators on its own, and its submenus' the same, all the way
    /// down (a list of apps, of panels).
    pub fn sorted(mut self) -> Menu {
        fn label(item: &MenuItem) -> &str {
            match item {
                MenuItem::Action(a) => &a.label,
                MenuItem::Submenu(m) => &m.title,
                MenuItem::Separator => "",
            }
        }
        for item in &mut self.items {
            if let MenuItem::Submenu(m) = item {
                *m = std::mem::replace(m, Menu::new("")).sorted();
            }
        }
        for run in self.items.split_mut(|i| matches!(i, MenuItem::Separator)) {
            run.sort_by(|a, b| olo_kit_base::files::natural_cmp(label(a), label(b)));
        }
        self
    }

    /// The last item's colour, shown as a swatch (see [`Action::swatch`]).
    pub fn swatch(mut self, color: Hsla) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.swatch = Some(color);
        }
        self
    }

    /// Marks the last item a minimized window (see [`Action::minimized`]).
    pub fn minimized(mut self, on: bool) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.minimized = on;
        }
        self
    }

    /// The last item checked or not.
    pub fn checked(mut self, on: bool) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.checked = on;
        }
        self
    }

    /// The last item's words as the app wrote them, in English, where
    /// its label was made in the person's language already (`tr!`: "Undo
    /// Rename"): what the menus' check reads (`Action::english`).
    pub fn english(mut self, words: impl Into<SharedString>) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.english = words.into();
        }
        self
    }

    /// The last item can be chosen or not.
    pub fn enabled(mut self, on: bool) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.enabled = on;
        }
        self
    }

    /// The last item's keys, as shown ("⌘C"), when not a shortcut of
    /// the window's own (a desktop shortcut, a chord).
    pub fn keys(mut self, keys: impl Into<SharedString>) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.keys = Some(keys.into());
        }
        self
    }

    /// Quiet right-aligned secondary metadata on the last item (e.g. live status).
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.detail = Some(DetailText { prefix: detail.into(), status: None });
        }
        self
    }

    /// Quiet right-aligned prefix plus a semantically toned trailing status word
    /// (e.g. `"antigravity · "` in secondary grey + `"Waiting"` in warning orange).
    pub fn detail_status(mut self, prefix: impl Into<SharedString>, status: impl Into<SharedString>, tone: DetailTone) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.detail = Some(DetailText { prefix: prefix.into(), status: Some((status.into(), tone)) });
        }
        self
    }

    /// Marks the last item as a hierarchical tree child painted with crisp
    /// pixel-snapped BeOS tree guides (`depth >= 1`).
    pub fn tree(mut self, depth: usize, is_last: bool, guides: Vec<bool>) -> Menu {
        if depth > 0
            && let Some(MenuItem::Action(a)) = self.items.last_mut()
        {
            a.tree = Some(TreeBranch { depth, is_last, guides });
        }
        self
    }

    /// The last item pressed with the command key and `key` (as the kit
    /// names it: "w", "f3", "="): ⌘W on a Mac's keys, Ctrl+W on
    /// Windows'; the profile's keys for its command win ([`resolve`]).
    pub fn key(self, key: &str) -> Menu {
        self.shortcut(Shortcut::command(keys::evdev(key)))
    }

    /// With Shift too: ⇧⌘Z.
    pub fn shift_key(self, key: &str) -> Menu {
        self.shortcut(Shortcut::command(keys::evdev(key)).shifted())
    }

    /// Any chord: with Alt, or a key of its own.
    pub fn shortcut(mut self, shortcut: Shortcut) -> Menu {
        if let Some(MenuItem::Action(a)) = self.items.last_mut() {
            a.shortcut = Some(shortcut);
        }
        self
    }

    /// The command its keys press, searching submenus too.
    pub fn find_shortcut(&self, k: &olo_interface::Keystroke) -> Option<&str> {
        self.items.iter().find_map(|item| match item {
            MenuItem::Action(a) if a.enabled && a.shortcut.is_some_and(|s| keys::pressed(&s, k)) => Some(a.command.as_str()),
            MenuItem::Submenu(m) => m.find_shortcut(k),
            _ => None,
        })
    }

    /// The item for `command`, searching submenus too.
    pub fn find_action(&self, command: &str) -> Option<&Action> {
        self.items.iter().find_map(|item| match item {
            MenuItem::Action(a) if a.command == command => Some(a),
            MenuItem::Submenu(m) => m.find_action(command),
            _ => None,
        })
    }

    /// Gives every item without keys the keys its command has in `bar`
    /// (the window's menu bar), so a command shows its shortcut in a
    /// context menu too without the app saying it twice.
    pub fn keys_from(&mut self, bar: &[Menu]) {
        for item in &mut self.items {
            match item {
                MenuItem::Action(a) if a.shortcut.is_none() && a.keys.is_none() => {
                    if let Some(b) = bar.iter().find_map(|m| m.find_action(&a.command)) {
                        a.shortcut = b.shortcut;
                        a.keys = b.keys.clone();
                    }
                }
                MenuItem::Submenu(m) => m.keys_from(bar),
                _ => {}
            }
        }
    }

    fn any_enabled(&self) -> bool {
        self.items.iter().any(|i| match i {
            MenuItem::Action(a) => a.enabled,
            MenuItem::Submenu(m) => m.any_enabled(),
            MenuItem::Separator => false,
        })
    }

    /// Its commands for the command palette, flattened (`agent::set_menus`).
    pub fn entries(&self, app_id: &str) -> olo_kit_base::commands::Menus {
        fn walk(menu: &Menu, path: &mut Vec<String>, out: &mut Vec<olo_kit_base::commands::Entry>) {
            path.push(menu.title.to_string());
            for item in &menu.items {
                match item {
                    MenuItem::Action(a) => out.push(olo_kit_base::commands::Entry {
                        path: path.clone(),
                        label: a.label.to_string(),
                        command: a.command.to_string(),
                        keys: a.keys.as_ref().map(|k| k.to_string()),
                        enabled: a.enabled,
                        checked: a.checked,
                    }),
                    MenuItem::Submenu(m) => walk(m, path, out),
                    MenuItem::Separator => {}
                }
            }
            path.pop();
        }
        let mut entries = Vec::new();
        walk(self, &mut Vec::new(), &mut entries);
        olo_kit_base::commands::Menus { app_id: app_id.into(), entries }
    }
}

/// Gives `menus`' items the keys their commands have in the keyboard
/// profile, as the platform writes them; a terminal-style window's
/// (`raw`) as it presses them. Every app's keys (Copy, Close) go to items
/// the app gave keys; the app's own in the profile go to its items
/// whether or not it did. The menu bar does this to its menus.
pub fn resolve(menus: &mut [Menu], raw: bool) {
    fn walk(items: &mut [MenuItem], raw: bool) {
        for item in items {
            match item {
                MenuItem::Action(a) => match olo_kit_base::keys::known(crate::app_menu::keyed_as(&a.command), raw) {
                    // (Keys of two parts are shown, and pressed nowhere in
                    // the app: app_server takes both and chooses the item.)
                    Some(known) if known.own || a.shortcut.is_some() => {
                        a.shortcut = known.keys.as_ref().and_then(|(s, _)| *s);
                        a.keys = known.keys.map(|(_, label)| label.into());
                    }
                    Some(_) => {}
                    None => {
                        if let Some(s) = a.shortcut.filter(|_| a.keys.is_none()) {
                            a.keys = Some(s.label().into());
                            if cfg!(debug_assertions) {
                                olo_kit_base::keys::unlisted(&a.command, &s);
                            }
                        }
                    }
                },
                MenuItem::Submenu(m) => walk(&mut m.items, raw),
                MenuItem::Separator => {}
            }
        }
    }
    for m in menus {
        walk(&mut m.items, raw);
    }
}

/// The command `k` presses in `menus`, if any.
pub fn find_shortcut(menus: &[Menu], k: &olo_interface::Keystroke) -> Option<String> {
    menus.iter().find_map(|m| m.find_shortcut(k)).map(str::to_owned)
}

/// What to do with the command chosen, in the window the menu opened
/// over.
pub type OnChoose = Rc<dyn Fn(&str, &mut WindowCx)>;
/// What to do once a menu has gone, in the window it opened over.
type OnClose = Rc<dyn Fn(&mut WindowCx)>;

/// Hands a command to the window's own view (`View::command`): what a
/// menu bar and a context menu do with what's chosen unless told
/// otherwise.
pub fn on_command(command: &str, cx: &mut WindowCx) {
    cx.command(command);
}

/// Column spacing between primary detail column (e.g. agent name) and status column.
const DETAIL_COL_GAP: f32 = 12.0;
/// Minimum gutter between longest menu item label and detail columns.
const DETAIL_LABEL_GAP: f32 = 24.0;

/// Maximum widths `(prefix_col_w, status_col_w)` across all [`DetailText`] rows in `menu`,
/// so agent names and states align vertically into two crisp left-aligned columns.
fn detail_columns(menu: &Menu) -> (f32, f32) {
    let font = style::ui_font(FontWeight::NORMAL);
    let (mut pref_w, mut stat_w) = (0.0f32, 0.0f32);
    for item in &menu.items {
        if let MenuItem::Action(a) = item
            && let Some(detail) = &a.detail
        {
            if !detail.prefix.is_empty() {
                pref_w = pref_w.max(f32::from(style::text_width(detail.prefix.clone(), style::SMALL_SIZE, font.clone())).ceil());
            }
            if let Some((st, tone)) = &detail.status {
                let st_font = if matches!(tone, DetailTone::Warning | DetailTone::Error) { style::ui_font(FontWeight::BOLD) } else { font.clone() };
                stat_w = stat_w.max(f32::from(style::text_width(st.clone(), style::SMALL_SIZE, st_font)).ceil());
            }
        }
    }
    (pref_w, stat_w)
}

/// A popup's rows as they stand on the device's pixels, `scale` of them
/// to a point: every item the same whole number of pixels tall, every
/// separator too, and the pad over the first item, each row from where
/// the one before it ended. (Laid out in points, a separator was 12.5
/// pixels at 1.25× and came out 12 or 13 by where it fell, so a menu's
/// separators stood unlike one another and a pixel nearer one row than
/// the next: "At 1.25x, 1.5x, and 1.75x, the separators within the same
/// menu visibly differ from one another", Gemini 4 Neon's look at Rex's
/// menus, 2026-11-28.) At 1×, 1.5× and 2× it is the points as they are.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pitch {
    scale: f32,
    /// Device pixels: the pad over the first item, an item, a separator.
    pad: f32,
    item: f32,
    separator: f32,
}

impl Pitch {
    fn at(scale: f32) -> Pitch {
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        Pitch { scale: s, pad: (POPUP_PAD * s).round(), item: (ITEM_HEIGHT * s).round(), separator: (SEPARATOR_HEIGHT * s).round() }
    }

    /// How tall `item` is, in device pixels.
    fn pixels(&self, item: &MenuItem) -> f32 {
        if matches!(item, MenuItem::Separator) { self.separator } else { self.item }
    }

    /// How tall `item` is, in points.
    fn height(&self, item: &MenuItem) -> f32 {
        self.pixels(item) / self.scale
    }

    /// An item's height in points (the scroll arrows count by them).
    fn item_points(&self) -> f32 {
        self.item / self.scale
    }

    /// The pad over the first item, in points.
    fn pad_points(&self) -> f32 {
        self.pad / self.scale
    }

    /// Where item `i` of `menu` begins below its first, in device pixels.
    fn offset_pixels(&self, menu: &Menu, i: usize) -> f32 {
        menu.items.iter().take(i).map(|item| self.pixels(item)).sum()
    }

    /// The same in points.
    fn offset(&self, menu: &Menu, i: usize) -> f32 {
        self.offset_pixels(menu, i) / self.scale
    }

    /// A popup's height for `content` points of rows: whole points (a
    /// popup's size is), with at least the pad over and under them.
    fn popup_height(&self, content: f32) -> f32 {
        (2.0 * self.pad_points() + content - 1e-3).ceil()
    }
}

/// A popup's size for `menu`, at `scale` (its window's: [`Pitch`]).
#[cfg(test)]
fn popup_size(menu: &Menu, scale: f32, least: f32) -> (f32, f32) {
    popup_size_hung(menu, scale, least, false)
}

/// How much less than [`ITEM_RIGHT`] a menu hung from a control may keep
/// at its right, to end where the control ends.
const SNUG: f32 = 8.0;

/// [`popup_size`]; `snug`, hung from a control (`least` its width): within
/// [`SNUG`] of it, as wide as it, its right margin the less, so the two
/// right edges meet. (New ▾'s menu stood 4 points past New ▾, near enough
/// to read as a slip: Opus's and Neon's looks, 2026-11-29.)
fn popup_size_hung(menu: &Menu, scale: f32, least: f32, snug: bool) -> (f32, f32) {
    let pitch = Pitch::at(scale);
    let (mut label_w, mut key_w) = (0.0f32, 0.0f32);
    // (The widest label with nothing to its right: see below.)
    let mut alone_w = 0.0f32;
    let mut has_detail = false;
    let mut has_keys = false;
    let font = style::ui_font(FontWeight::NORMAL);
    for item in &menu.items {
        match item {
            MenuItem::Action(a) => {
                let indent = a.tree.as_ref().map_or(0.0, |t| (t.depth.min(6) as f32) * TREE_INDENT);
                let mark = a.window_emoji.as_ref().map_or(0.0, |emoji| crate::window_emoji::advance(emoji, scale));
                let w = indent + mark + f32::from(style::text_width(a.label.clone(), style::PLAIN_SIZE, font.clone()));
                if let Some(keys) = &a.keys {
                    has_keys = true;
                    key_w = key_w.max(style::key_combo_column_width(keys));
                    label_w = label_w.max(w);
                } else if a.detail.is_some() {
                    has_detail = true;
                    label_w = label_w.max(w);
                } else {
                    alone_w = alone_w.max(w);
                }
            }
            MenuItem::Submenu(m) => {
                label_w = label_w.max(f32::from(style::text_width(m.title.clone(), style::PLAIN_SIZE, font.clone())));
                has_keys = true;
                key_w = key_w.max(10.0);
            }
            MenuItem::Separator => {}
        }
    }
    let (pref_w, stat_w) = if has_detail { detail_columns(menu) } else { (0.0, 0.0) };
    let detail_total = pref_w + if pref_w > 0.0 && stat_w > 0.0 { DETAIL_COL_GAP } else { 0.0 } + stat_w;
    let labels = labels_width(label_w, alone_w, has_keys.then_some(key_w), detail_total);
    // On the two-point grid: whole device pixels at 1×, 1.5× and 2×.
    let natural = columns(menu).1 + labels + ITEM_RIGHT;
    let inner = if snug && natural > least && natural - least <= SNUG { least } else { natural.max(least) };
    let w = (inner / 2.0).ceil() * 2.0;
    (w + 2.0 * POPUP_BORDER, pitch.popup_height(pitch.offset(menu, menu.items.len())))
}

/// The room a popup's labels and what stands right of them take:
/// `beside`, the widest label with keys or a detail to its right;
/// `alone`, the widest with neither; `keys`, the keys' column where any
/// item has keys; `detail`, the detail columns' width (none: 0).
///
/// A label with nothing to its right keeps no room for the detail
/// columns: it runs under them, so a long command at a menu's foot
/// ("Stop 2 Subagents and 1 Command…") doesn't push every row's details
/// a hand's width from their names. Among keys every label keeps clear
/// of their column, as menus do.
fn labels_width(beside: f32, alone: f32, keys: Option<f32>, detail: f32) -> f32 {
    match keys {
        Some(key_w) => beside.max(alone) + SHORTCUT_GAP + key_w.max(detail),
        None if detail > 0.0 => (beside + DETAIL_LABEL_GAP + detail).max(alone),
        None => beside.max(alone),
    }
}

/// Opens `menu` over the window, its top left at `corner` of `anchor`
/// (in the window's content). `on_choose` gets the command chosen, in
/// the window.
pub fn popup(cx: &mut WindowCx, menu: Menu, anchor: Bounds<Pixels>, corner: Corner, on_choose: impl Fn(&str, &mut WindowCx) + 'static) -> Option<LocalWindow<MenuPopup>> {
    open_first(cx, menu, Place { anchor, corner, least: hung_from(anchor), ..Place::default() }, Rc::new(on_choose), None)
}

/// What a menu's lit row becomes as the pointer moves over `row` (None:
/// over none of its rows, in its padding), `selectable` whether that row
/// can be chosen: that row; none over one that can't be (dimmed, a note,
/// a separator), as BeOS's menus and a Mac's have it; as it was off the
/// rows. (Kept lit over a dimmed row, Return chose the row the pointer
/// had left: the Round 2 pictures, 2026-11-29.)
fn lit_after(selected: Option<usize>, row: Option<usize>, selectable: bool) -> Option<usize> {
    match row {
        Some(i) => selectable.then_some(i),
        None => selected,
    }
}

/// How narrow a menu hung from `anchor` may be: from a control narrower
/// than a menu (a menu button), as wide as the control (a button's least
/// width at least) or what it says, whichever is wider, not
/// [`MIN_WIDTH`] (New ▾'s Folder and Text File were 122 points for 45 of
/// words, 42 wider than the button: Opus's look, 2026-11-28); from a wider
/// one, or a point (a context menu), as menus are.
fn hung_from(anchor: Bounds<Pixels>) -> Option<f32> {
    // (A point, a pointer's place, is no control.)
    (anchor.size.width > px(1.0)).then(|| f32::from(anchor.size.width).clamp(olo_kit_base::metrics::BUTTON_MIN_WIDTH, MIN_WIDTH + 2.0 * POPUP_BORDER) - 2.0 * POPUP_BORDER)
}

/// [`popup`], and `on_close` once it has gone, chosen from or not (after
/// `on_choose`): what opened it shows it open until then (Deskbar's
/// rows).
pub fn popup_then(
    cx: &mut WindowCx,
    menu: Menu,
    anchor: Bounds<Pixels>,
    corner: Corner,
    on_choose: impl Fn(&str, &mut WindowCx) + 'static,
    on_close: impl Fn(&mut WindowCx) + 'static,
) -> Option<LocalWindow<MenuPopup>> {
    open_first(cx, menu, Place { anchor, corner, least: hung_from(anchor), ..Place::default() }, Rc::new(on_choose), Some(Rc::new(on_close)))
}

/// Opens `menu` over `field` (in the window's content) with item
/// `current` lying over it, chosen, as a menu field's on BeOS, and at
/// least as wide as the field.
pub fn popup_over(cx: &mut WindowCx, menu: Menu, field: Bounds<Pixels>, current: usize, on_choose: impl Fn(&str, &mut WindowCx) + 'static) -> Option<LocalWindow<MenuPopup>> {
    // (The chosen item's words on the field's: its label stands
    // `LABEL_LIFT` over its row's middle, the field's on its own.)
    let pitch = Pitch::at(olo_interface::scale_factor());
    let dy = pitch.pad_points() + pitch.offset(&menu, current) + pitch.item_points() / 2.0 - LABEL_LIFT - f32::from(field.size.height) / 2.0;
    // (Its words over the field's: the chosen item's on the field's own,
    // as far left as its check column, and as much wider, so the field is
    // still covered to its right end. At the field's left edge, the words
    // stood a check mark's width right of the field's: both looks at Rex's
    // Agent sessions row.)
    let dx = (POPUP_BORDER + columns(&menu).1 - olo_kit_base::metrics::TEXT_INSET).max(0.0).round();
    let place = Place { anchor: field, corner: Corner::TopLeft, offset: point(px(-dx), px(-dy.round())), min_width: (f32::from(field.size.width) + dx).round(), least: None, selected: Some(current) };
    open_first(cx, menu, place, Rc::new(on_choose), None)
}

/// The menu open over a window (not its menu bar's, which keeps its
/// own), from where, and the one a press in the window just put away;
/// a button that opens a menu just clicked ([`menu_button_clicked`]),
/// and those held down while the menus they opened are open.
#[derive(Default)]
struct Popped {
    menu: Option<(LocalWindow<MenuPopup>, Bounds<Pixels>)>,
    closed: Option<Bounds<Pixels>>,
    clicked: Option<MenuButton>,
    held: Vec<(WindowId, Rc<Cell<bool>>, NodeRef)>,
}

/// A button that opens a menu, just clicked: where it is, what says
/// it's held down (its drawing reads it), its element, and when.
struct MenuButton {
    bounds: Bounds<Pixels>,
    held: Rc<Cell<bool>>,
    node: NodeRef,
    at: Instant,
}

/// How long after a menu button's click the menu it opens may come
/// (an app may open it from a message of its own, a moment later).
const MENU_BUTTON_WAIT: Duration = Duration::from_secs(2);

/// A button that opens a menu (`Button::menu`) was clicked, in the
/// handler of its click, before its own: the menu that opens next over
/// the window from a place within it holds it down while it's open
/// (`held` set, its element drawn again, and again as it goes), as
/// BeOS's menu fields and a Mac's pop-up buttons stay pressed (Opus's
/// look at Passwords' SSH key editor, 2026-11-24: "New should also look
/// pressed (sunken bevel) while its menu is open").
pub(crate) fn menu_button_clicked(cx: &mut WindowCx, held: Rc<Cell<bool>>) {
    let Some(node) = cx.listener_node() else { return };
    let bounds = cx.listener_bounds();
    cx.window_state::<Popped>().clicked = Some(MenuButton { bounds, held, node, at: Instant::now() });
}

/// The menu `menu` opened from `anchor`: a menu button clicked just
/// before, within which it opens, is held down while it's open.
fn hold_menu_button(cx: &mut WindowCx, menu: WindowId, anchor: Bounds<Pixels>) {
    let popped = cx.window_state::<Popped>();
    let Some(button) = popped.clicked.take() else { return };
    if button.at.elapsed() > MENU_BUTTON_WAIT || !button.bounds.contains(&anchor.origin) {
        return;
    }
    button.held.set(true);
    popped.held.push((menu, button.held, button.node));
    cx.repaint_node(button.node);
}

/// The menu `menu` has gone: what it held down is let go.
fn let_go_menu_buttons(cx: &mut WindowCx, menu: Option<WindowId>) {
    let popped = cx.window_state::<Popped>();
    let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut popped.held).into_iter().partition(|(w, ..)| Some(*w) == menu);
    popped.held = kept;
    for (_, held, node) in gone {
        held.set(false);
        cx.repaint_node(node);
    }
}

/// A press in the window (its frame sees every one): a menu open over it
/// goes, as a press outside a menu puts it away (the compositor hands an
/// app's own window the presses outside its menu); and that press
/// doesn't open it again, on what opened it.
pub(crate) fn press_in(at: Point<Pixels>, cx: &mut WindowCx) {
    let popped = cx.window_state::<Popped>();
    let taken = popped.menu.take();
    popped.closed = taken.as_ref().map(|(_, anchor)| *anchor);
    if let Some((menu, _)) = taken {
        menu.update(cx, |m, cx| m.close(cx));
    }
    // The menu bar's menu too: a press anywhere in the window puts it
    // away, its own title's included (which then leaves it away), but
    // for the first press on the title of one that slid open.
    let bar = cx.window_state::<Bar>();
    bar.closed = None;
    let open = match bar.open {
        Some((i, _, title)) if !bar.pressed && title.contains(&at) => {
            bar.pressed = true;
            let _ = i;
            None
        }
        Some((i, ..)) => {
            bar.closed = Some(i);
            bar.open.take()
        }
        None => None,
    };
    if let Some((_, menu, _)) = open {
        bar.shared.open.set(None);
        menu.update(cx, |m, cx| m.close(cx));
        repaint_bar(cx);
    }
}

/// Opens a first menu over the window (see [`Popped`]).
fn open_first(cx: &mut WindowCx, menu: Menu, place: Place, on_choose: OnChoose, on_close: Option<OnClose>) -> Option<LocalWindow<MenuPopup>> {
    let popped = cx.window_state::<Popped>();
    // The press that put it away, on what opened it: away it stays.
    if popped.closed.take() == Some(place.anchor) {
        popped.clicked = None;
        if let Some(f) = on_close {
            f(cx);
        }
        return None;
    }
    if let Some((old, _)) = popped.menu.take() {
        old.update(cx, |m, cx| m.close(cx));
    }
    let anchor = place.anchor;
    let origin = cx.window_id();
    // Gone (chosen from, put away, a click elsewhere): no menu open over
    // the window, unless another has opened since.
    let mine: Rc<Cell<Option<WindowId>>> = Rc::default();
    let closing = mine.clone();
    let gone: OnClose = Rc::new(move |cx: &mut WindowCx| {
        let popped = cx.window_state::<Popped>();
        if popped.menu.as_ref().is_some_and(|(m, _)| Some(m.id()) == closing.get()) {
            popped.menu = None;
        }
        let_go_menu_buttons(cx, closing.get());
        if let Some(f) = &on_close {
            f(cx);
        }
    });
    let handle = open(cx, menu, place, on_choose, None, origin, Some(gone))?;
    mine.set(Some(handle.id()));
    cx.window_state::<Popped>().menu = Some((handle, anchor));
    hold_menu_button(cx, handle.id(), anchor);
    Some(handle)
}

/// Where a popup opens and how it starts.
#[derive(Clone, Copy)]
struct Place {
    anchor: Bounds<Pixels>,
    corner: Corner,
    offset: Point<Pixels>,
    min_width: f32,
    /// How narrow it may be ([`MIN_WIDTH`] where None).
    least: Option<f32>,
    selected: Option<usize>,
}

impl Default for Place {
    fn default() -> Place {
        Place { anchor: Bounds::default(), corner: Corner::TopLeft, offset: Point::default(), min_width: 0.0, least: None, selected: None }
    }
}

/// A context menu at `position` (the pointer, in the window's content).
pub fn context_menu(cx: &mut WindowCx, menu: Menu, position: Point<Pixels>, on_choose: impl Fn(&str, &mut WindowCx) + 'static) -> Option<LocalWindow<MenuPopup>> {
    open_first(cx, menu, context_place(position), Rc::new(on_choose), None)
}

/// Where a context menu opens: at the pointer's point, as wide as menus
/// are at least ([`MIN_WIDTH`]), whichever way it's opened. (Through
/// `popup`, its point was taken for a narrow control's width, and the
/// same menu was 42 points narrower than `context_menu_then`'s: Astra's
/// review, 2026-11-29.)
fn context_place(position: Point<Pixels>) -> Place {
    Place { anchor: Bounds { origin: position, size: size(px(1.0), px(1.0)) }, corner: Corner::TopLeft, ..Place::default() }
}

/// [`context_menu`], and `on_close` once it has gone, chosen from or not
/// (after `on_choose`): for a menu that is all its window is for (a
/// window's menu over a clear layer).
pub fn context_menu_then(
    cx: &mut WindowCx,
    menu: Menu,
    position: Point<Pixels>,
    on_choose: impl Fn(&str, &mut WindowCx) + 'static,
    on_close: impl Fn(&mut WindowCx) + 'static,
) -> Option<LocalWindow<MenuPopup>> {
    open_first(cx, menu, context_place(position), Rc::new(on_choose), Some(Rc::new(on_close)))
}

/// The menu open over the window `cx` is now (a menu button's, a
/// context menu, a pop-up field's), as it was given; None while none
/// is (the menu bar's are its own). What a person sees over the window,
/// for a test of a control that opens one to read.
pub fn shown(cx: &mut WindowCx) -> Option<Menu> {
    let handle = cx.window_state::<Popped>().menu.as_ref().map(|(handle, _)| *handle)?;
    handle.update(cx, |popup, _| popup.menu.clone())
}

/// Chooses `command` in the menu open over the window `cx` is, as a
/// click on its row does: the window is handed the command, and every
/// menu closes. False where none is open, or it has no such item that
/// can be chosen now.
pub fn choose_shown(cx: &mut WindowCx, command: &str) -> bool {
    let Some(handle) = cx.window_state::<Popped>().menu.as_ref().map(|(handle, _)| *handle) else { return false };
    let chosen = handle.update(cx, |popup, _| popup.menu.items.iter().any(|item| matches!(item, MenuItem::Action(a) if a.enabled && a.command == command)).then(|| popup.on_choose.clone()));
    let Some(Some(on_choose)) = chosen else { return false };
    // (Handed here, in the window it opened over: `MenuPopup::take` reaches this window
    // from the menu's own, which it can't from inside it.)
    on_choose(command, cx);
    handle.update(cx, |popup, cx| popup.close_all(cx));
    true
}

/// Opens a menu over the window `cx` is (the window itself, or the menu
/// it's a submenu of, `parent_menu`); commands go to `origin`.
fn open(cx: &mut WindowCx, menu: Menu, place: Place, on_choose: OnChoose, parent_menu: Option<LocalWindow<MenuPopup>>, origin: WindowId, on_close: Option<OnClose>) -> Option<LocalWindow<MenuPopup>> {
    // (A menu field's items stay as counted: one of them lies over it.)
    let menu = if place.selected.is_none() { menu.tidied() } else { menu };
    // (On the pixels of the window it opens over, as it will be.)
    let scale = olo_interface::scale_factor();
    let pitch = Pitch::at(scale);
    let (w, full_h) = popup_size_hung(&menu, scale, place.least.unwrap_or(MIN_WIDTH), place.least.is_some());
    let w = w.max(place.min_width);
    let Place { anchor, corner, mut offset, selected, .. } = place;
    // Taller than the display: as tall as it allows, its items scrolled
    // (the one chosen in view: a pop-up field's over the field still).
    let room = crate::app::display_height(cx) - 2.0 * SCREEN_MARGIN;
    let (pad, item) = (pitch.pad_points(), pitch.item_points());
    let h = if full_h <= room {
        full_h
    } else {
        // Whole items and one arrow: at either end, nothing half shown.
        let n = ((room - 2.0 * pad - ARROW_HEIGHT) / item).floor().max(4.0);
        (2.0 * pad + ARROW_HEIGHT + n * item).ceil()
    };
    let content = pitch.offset(&menu, menu.items.len());
    let mut scroll = 0.0;
    if h < full_h
        && let Some(i) = selected
    {
        let view = h - 2.0 * pad - 2.0 * ARROW_HEIGHT;
        scroll = (pitch.offset(&menu, i) - (view - item) / 2.0).clamp(0.0, (content - (h - 2.0 * pad)).max(0.0));
        offset.y += px(scroll);
    }
    let owner = cx.window_id();
    let spec = WindowSpec { kind: WindowKind::Popup { parent: owner, anchor, corner, offset }, ..WindowSpec::new(menu.title.clone(), w, h) };
    let privacy = crate::agent::popup_privacy(cx);
    cx.open_window_here(spec, move |cx| {
        *cx.window_state::<crate::agent::Privacy>() = privacy;
        // (A menu isn't a window's layout: the review leaves it out.)
        cx.window_state::<crate::review::NotReviewed>().0 = true;
        let counts = counts(&menu);
        MenuPopup {
            menu,
            selected,
            on_choose,
            origin,
            parent_menu,
            sub: None,
            pressed_inside: false,
            scroll,
            height: h,
            scrolling: None,
            pointer: None,
            on_close,
            scale: Cell::new(pitch.scale),
            counts,
        }
    })
}

/// A menu showing.
pub struct MenuPopup {
    menu: Menu,
    selected: Option<usize>,
    on_choose: OnChoose,
    /// The window the first menu opened over, where commands go.
    origin: WindowId,
    /// The menu this one is a submenu of.
    parent_menu: Option<LocalWindow<MenuPopup>>,
    /// The submenu open from an item.
    sub: Option<(usize, LocalWindow<MenuPopup>)>,
    /// A press began in it (a click, rather than the release of the
    /// press that opened it).
    pressed_inside: bool,
    /// Scrolled this far down its items (a menu taller than its display),
    /// of [`Self::content`] in all, [`Self::view_h`] showing (arrows
    /// included): both from its pitch at the scale it's drawn at, and its
    /// height as it opened (kept as it opened, an open menu moved to
    /// another scale could no longer scroll to its last items: Astra's
    /// review, 2026-11-28).
    scroll: f32,
    height: f32,
    /// Scrolling while the pointer rests on an arrow: which way, the
    /// ticks doing it and when the last was; and where the pointer last
    /// was (the item under it is the one lit as the items scroll by).
    scrolling: Option<(f32, TimerId, Instant)>,
    pointer: Option<Point<Pixels>>,
    /// Told, in the window it opened over, once it has gone.
    on_close: Option<OnClose>,
    /// The scale it was last drawn at: its rows stand on that one's
    /// pixels ([`Pitch`]), and the pointer finds them there.
    scale: Cell<f32>,
    /// How many items and separators it has: its height at any pitch
    /// worked out at once, not summed row by row at each move of the
    /// pointer (`content`; Astra's review, 2026-11-29).
    counts: (usize, usize),
}

/// The row of `rows` under `p`: each from its top and left to (not
/// including) its bottom and right, so a point on the line between two
/// rows is the lower's. One test for a click and for the wheel's lit row:
/// a click took the upper (both edges in) where the wheel lit the lower,
/// and Return and a click at one still pointer ran two commands, or none
/// where the upper was dimmed (Astra's review, 2026-11-29).
fn row_hit(mut rows: impl Iterator<Item = (usize, Bounds<Pixels>)>, p: Point<Pixels>) -> Option<usize> {
    rows.find(|(_, r)| p.x >= r.left() && p.x < r.right() && p.y >= r.top() && p.y < r.bottom()).map(|(i, _)| i)
}

/// How tall a menu of `counts` items and separators is at `pitch`, in
/// points: its rows' device pixels, summed as they're laid.
fn content_of(counts: (usize, usize), pitch: &Pitch) -> f32 {
    (counts.0 as f32 * pitch.item + counts.1 as f32 * pitch.separator) / pitch.scale
}

/// How many items (submenus too) and separators `menu` has.
fn counts(menu: &Menu) -> (usize, usize) {
    let separators = menu.items.iter().filter(|i| matches!(i, MenuItem::Separator)).count();
    (menu.items.len() - separators, separators)
}

/// What a menu is told: a moment has passed with the pointer resting on
/// a scroll arrow.
#[derive(Clone)]
pub enum PopupMessage {
    Tick,
}

impl MenuPopup {
    fn selectable(&self, i: usize) -> bool {
        match &self.menu.items[i] {
            MenuItem::Action(a) => a.enabled,
            MenuItem::Submenu(m) => m.any_enabled(),
            MenuItem::Separator => false,
        }
    }

    fn step(&self, dir: isize) -> Option<usize> {
        let n = self.menu.items.len() as isize;
        let mut i = self.selected.map(|i| i as isize).unwrap_or(if dir > 0 { -1 } else { n });
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if self.selectable(i as usize) {
                return Some(i as usize);
            }
        }
        None
    }

    /// How its rows stand on the pixels it was last drawn on.
    fn pitch(&self) -> Pitch {
        Pitch::at(self.scale.get())
    }

    /// Each item's index and where it is in a menu `width` wide (as
    /// scrolled now), on device pixels.
    fn rows(&self, width: Pixels) -> impl Iterator<Item = (usize, Bounds<Pixels>)> + '_ {
        let pitch = self.pitch();
        let s = pitch.scale;
        let mut top = pitch.pad - (self.scrolled() * s).round();
        self.menu.items.iter().enumerate().map(move |(i, item)| {
            let h = pitch.pixels(item);
            let row = Bounds::from_corners(point(px(POPUP_BORDER), px(top / s)), point(width - px(POPUP_BORDER), px((top + h) / s)));
            top += h;
            (i, row)
        })
    }

    /// Where item `i` is in a menu `width` wide (as scrolled now).
    fn row(&self, i: usize, width: Pixels) -> Bounds<Pixels> {
        self.rows(width).nth(i).map_or_else(Bounds::default, |(_, r)| r)
    }

    /// The row under `p` in a menu `width` wide, as a click and the wheel
    /// both find it (`row_hit`; not under a scroll arrow).
    fn row_at(&self, p: Point<Pixels>, width: Pixels) -> Option<usize> {
        // (Not under a scroll arrow.)
        if self.arrow_at(p).is_some() {
            return None;
        }
        row_hit(self.rows(width), p)
    }

    /// How far it can scroll.
    fn max_scroll(&self) -> f32 {
        (self.content() - self.view_h()).max(0.0)
    }

    /// How tall all its items are, at its pitch now.
    fn content(&self) -> f32 {
        content_of(self.counts, &self.pitch())
    }

    /// How much of them shows: its height less its pads, at its pitch now.
    fn view_h(&self) -> f32 {
        self.height - 2.0 * self.pitch().pad_points()
    }

    /// How far down it's scrolled, kept within what it can scroll at its
    /// pitch now.
    fn scrolled(&self) -> f32 {
        self.scroll.clamp(0.0, self.max_scroll())
    }

    /// The arrows shown: more above, more below.
    fn arrows(&self) -> (bool, bool) {
        (self.scrolled() > 0.5, self.scrolled() < self.max_scroll() - 0.5)
    }

    /// The scroll arrow under `p` (window coordinates): -1 up, 1 down.
    fn arrow_at(&self, p: Point<Pixels>) -> Option<f32> {
        let (up, down) = self.arrows();
        let y = f32::from(p.y);
        let pad = self.pitch().pad_points();
        if up && y < pad + ARROW_HEIGHT {
            Some(-1.0)
        } else if down && y > pad + self.view_h() - ARROW_HEIGHT {
            Some(1.0)
        } else {
            None
        }
    }

    fn scroll_to(&mut self, to: f32) -> bool {
        let to = to.clamp(0.0, self.max_scroll());
        let moved = (to - self.scrolled()).abs() > 0.01;
        self.scroll = to;
        moved
    }

    /// The items moved under a still pointer (the wheel, an arrow rested
    /// on): what's under it now lit as the pointer moving there would light
    /// it (`lit_after`: none over a row that can't be chosen, and a
    /// submenu of the row that went by shut). (Only the lit row that could
    /// be was, and Return chose the item that had scrolled away: Astra's
    /// review, 2026-11-29. Not for the keys' own scrolling: the item they
    /// chose stays chosen.)
    fn follow_pointer(&mut self, cx: &mut WindowCx) {
        let Some(p) = self.pointer.filter(|p| self.arrow_at(*p).is_none()) else { return };
        // (The row a click there takes: `row_at`.)
        let under = self.row_at(p, cx.viewport_size().width);
        let now = lit_after(self.selected, under, under.is_some_and(|i| self.selectable(i)));
        if now != self.selected {
            self.selected = now;
            if self.sub.as_ref().is_some_and(|(i, _)| Some(*i) != now) {
                self.close_sub(cx);
            }
        }
    }

    /// The selected item brought into view (between the arrows).
    fn reveal(&mut self) {
        let Some(i) = self.selected else { return };
        if self.max_scroll() <= 0.0 {
            return;
        }
        let pitch = self.pitch();
        let top = pitch.offset(&self.menu, i);
        let h = pitch.height(&self.menu.items[i]);
        let (lo, hi) = (self.scrolled() + ARROW_HEIGHT, self.scrolled() + self.view_h() - ARROW_HEIGHT);
        if top < lo {
            self.scroll_to(top - ARROW_HEIGHT);
        } else if top + h > hi {
            self.scroll_to(top + h - self.view_h() + ARROW_HEIGHT);
        }
    }

    /// The pointer on an arrow (`dir`), or off them (None): scrolling,
    /// a tick every few milliseconds, while it rests there and there's
    /// more.
    fn rest_on_arrow(&mut self, dir: Option<f32>, cx: &mut Cx<Self>) {
        if dir == self.scrolling.as_ref().map(|(d, ..)| *d) {
            return;
        }
        if let Some((_, timer, _)) = self.scrolling.take() {
            cx.looper().cancel(timer);
        }
        let Some(dir) = dir else { return };
        let timer = cx.every(Duration::from_millis(8), || PopupMessage::Tick);
        self.scrolling = Some((dir, timer, Instant::now()));
    }

    /// Takes the item: a command goes to the window, every menu closes.
    fn take(&mut self, i: usize, cx: &mut Cx<Self>) {
        match self.menu.items[i].clone() {
            MenuItem::Action(a) if a.enabled => {
                let on_choose = self.on_choose.clone();
                let origin = self.origin;
                olo_interface::with_window_on(cx.looper(), origin, |cx| on_choose(&a.command, cx));
                self.close_all(cx);
            }
            MenuItem::Submenu(_) if self.selectable(i) => self.open_sub(i, cx),
            _ => {}
        }
    }

    fn open_sub(&mut self, i: usize, cx: &mut Cx<Self>) {
        if self.sub.is_some_and(|(s, _)| s == i) {
            return;
        }
        self.close_sub(cx);
        let MenuItem::Submenu(menu) = self.menu.items[i].clone() else { return };
        let row = self.row(i, cx.viewport_size().width);
        let me = LocalWindow::<MenuPopup>::of(cx);
        // Beside the item, its first item level with it (the popup's
        // own pad above its first item: a point less set every submenu's
        // first label a point under its item's, 2 px at 2×; Astra's look
        // at the window menu, 2026-11-20), overlapping this menu's edge.
        let anchor = Bounds { origin: point(row.left(), row.top() - px(self.pitch().pad_points())), size: size(row.size.width - px(2.0), row.size.height) };
        let place = Place { anchor, corner: Corner::TopRight, ..Place::default() };
        if let Some(handle) = open(cx, menu, place, self.on_choose.clone(), Some(me), self.origin, None) {
            self.sub = Some((i, handle));
        }
        cx.invalidate();
    }

    fn close_sub(&mut self, cx: &mut WindowCx) {
        if let Some((_, handle)) = self.sub.take() {
            handle.update(cx, |m, cx| m.close(cx));
        }
    }

    /// Closes this menu and its submenus (as a click elsewhere in a
    /// clear layer it popped from: a window's menu).
    pub fn close(&mut self, cx: &mut WindowCx) {
        self.close_sub(cx);
        cx.close_window();
    }

    /// Closes every menu, up to the first.
    fn close_all(&mut self, cx: &mut WindowCx) {
        let parent = self.parent_menu;
        self.close(cx);
        if let Some(parent) = parent {
            parent.update(cx, |m, cx| m.close_all(cx));
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, cx: &mut Cx<Self>) {
        match e.keystroke.key.as_str() {
            "down" => {
                self.selected = self.step(1);
                self.reveal();
            }
            "up" => {
                self.selected = self.step(-1);
                self.reveal();
            }
            "right" => {
                if let Some(i) = self.selected
                    && matches!(self.menu.items[i], MenuItem::Submenu(_))
                {
                    self.open_sub(i, cx);
                }
            }
            "left" | "escape" => {
                self.close(cx);
                return;
            }
            "enter" | "space" => {
                if let Some(i) = self.selected {
                    self.take(i, cx);
                }
                return;
            }
            _ => return,
        }
        cx.invalidate();
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, cx: &mut Cx<Self>) {
        self.pointer = Some(e.position);
        self.rest_on_arrow(self.arrow_at(e.position), cx);
        let row = self.row_at(e.position, cx.viewport_size().width);
        let over = lit_after(self.selected, row, row.is_some_and(|i| self.selectable(i)));
        if over != self.selected {
            self.selected = over;
            match over {
                Some(i) if matches!(self.menu.items[i], MenuItem::Submenu(_)) => self.open_sub(i, cx),
                _ => self.close_sub(cx),
            }
            cx.invalidate();
        }
    }

    fn wheel(&mut self, e: &ScrollWheelEvent, cx: &mut Cx<Self>) {
        // (Where the wheel turned is where the pointer is: the row lit after
        // it is the row a click there takes.)
        self.pointer = Some(e.position);
        let dy = f32::from(e.delta.pixel_delta(px(ITEM_HEIGHT)).y);
        if self.scroll_to(self.scrolled() - dy) {
            self.follow_pointer(cx);
            cx.invalidate();
        }
    }

    fn mouse_up(&mut self, e: &MouseUpEvent, cx: &mut Cx<Self>) {
        if let Some(i) = self.row_at(e.position, cx.viewport_size().width)
            && matches!(self.menu.items[i], MenuItem::Action(_))
        {
            self.take(i, cx);
        }
        self.pressed_inside = false;
    }

    fn paint(&self, g: &mut Painter, b: Bounds<Pixels>) {
        let p = theme::palette();
        // (Its rows on this window's pixels, where the pointer finds them
        // too.)
        self.scale.set(g.scale_factor());
        let pitch = self.pitch();
        let menu = &self.menu;
        let selected = self.selected;
        let open = self.sub.map(|(i, _)| i);
        let (icon_left, label_left) = columns(menu);
        let (arrow_up, arrow_down) = self.arrows();
        let ground = menu_ground(&p);
        paint_frame(g, b, &p, ground);
        let (detail_pref_w, detail_stat_w) = detail_columns(menu);
        let (left, right) = (b.left() + px(POPUP_BORDER), b.right() - px(POPUP_BORDER));
        // Scrolled: the items between the arrows, each arrow on the
        // menu's ground.
        let pad = pitch.pad_points();
        let items_top = b.top() + px(pad + if arrow_up { ARROW_HEIGHT } else { 0.0 });
        let items_bottom = b.bottom() - px(pad + if arrow_down { ARROW_HEIGHT } else { 0.0 });
        for (on, dir, top) in [(arrow_up, -1.0f32, b.top() + px(pad)), (arrow_down, 1.0, b.bottom() - px(pad + ARROW_HEIGHT))] {
            if on {
                let c = style::snap_centred(g, point(b.center().x, top + px(ARROW_HEIGHT / 2.0)), 8.0, 8.0).center();
                let mut path = PathBuilder::fill();
                path.move_to(point(c.x - px(4.5), c.y - px(2.25 * dir)));
                path.line_to(point(c.x + px(4.5), c.y - px(2.25 * dir)));
                path.line_to(point(c.x, c.y + px(2.25 * dir)));
                path.close();
                if let Ok(path) = path.build() {
                    g.paint_path(path, style::c(p.menu_item_text));
                }
                g.agent(agent::Node::button(if dir < 0.0 { "Scroll Up" } else { "Scroll Down" }, Bounds::from_corners(point(left, top), point(right, top + px(ARROW_HEIGHT)))));
            }
        }
        let mask = ContentMask { bounds: Bounds::from_corners(point(b.left(), items_top), point(b.right(), items_bottom)) };
        let font = style::ui_font(FontWeight::NORMAL);
        // The selection and the separators run between the frame's inner
        // lines, two lines in on device pixels as the frame is: the raised
        // edge stays whole on all four sides (a bar over the inner lines
        // broke it at the item under the pointer; Gemini 4 Neon's look at
        // the menus, 2026-11-28: "Inset separators inside the 1px inner
        // bevel so the raised frame stays unbroken around all four
        // sides").
        let within = style::inset(g, b, 2.0);
        let disabled = menu_disabled_text(&p, ground);
        g.with_content_mask(Some(mask), |g| {
            for (i, row) in self.rows(b.size.width) {
                let item = &menu.items[i];
                let row = Bounds { origin: row.origin + b.origin, size: row.size };
                let selectable = self.selectable(i);
                let lit = selectable && (selected == Some(i) || open == Some(i));
                let face = Bounds::from_corners(point(within.left(), row.top()), point(within.right(), row.bottom()));
                let text = |enabled: bool| {
                    if !enabled {
                        disabled
                    } else if lit {
                        style::c(p.menu_selected_item_text)
                    } else {
                        style::c(p.menu_item_text)
                    }
                };
                // Its words stand `LABEL_LIFT` over the row's middle; its
                // mark, icon and triangle on their capitals' middle, where
                // `style::label` puts it on the pixels.
                let cy = row.center().y - px(LABEL_LIFT);
                let caps = style::baseline_at(g, cy, style::PLAIN_SIZE) - px(style::PLAIN_SIZE * style::CAP_HEIGHT / 2.0);
                let mark_x = row.left() + px(CHECK_MIDDLE);
                match item {
                    MenuItem::Separator => groove(g, within, row, &p, ground),
                    MenuItem::Action(a) => {
                        if lit {
                            style::fill_rect(g, face, style::c(p.menu_selected_background));
                        }
                        let ink = if a.informational { style::secondary_text(&p) } else { text(a.enabled) };
                        if a.checked {
                            menu_check(g, point(mark_x, caps), ink);
                        } else if a.minimized {
                            diamond(g, Bounds::centered_at(point(mark_x, caps), size(px(9.0), px(9.0))), ink);
                        }
                        if let (Some(left), Some(icon)) = (icon_left, &a.icon) {
                            item_icon(g, row, caps, left, icon, a.enabled);
                        } else if let (Some(left), Some(color)) = (icon_left, a.swatch) {
                            let r = style::snap_centred(g, point(row.left() + px(left + ICON_SIZE / 2.0), caps), ICON_SIZE - 2.0, ICON_SIZE - 2.0);
                            g.with_element_opacity((!a.enabled).then_some(110.0 / 255.0), |g| style::paint_swatch(g, r, color, &p));
                        }
                        let mut text_left = label_left;
                        if let Some(tr) = &a.tree {
                            let depth = tr.depth.clamp(1, 6);
                            let guide_c = if lit {
                                style::c(olo_theme::mix(p.menu_selected_item_text, p.menu_selected_background, 0.35))
                            } else if p.mode == olo_theme::ThemeMode::Dark {
                                style::c(olo_theme::mix(ground, p.menu_item_text, 0.34))
                            } else {
                                style::shade(&p, ground, 1.32)
                            };
                            let stem_y = style::snap_coord(g, caps);
                            for (lvl, &more) in tr.guides.iter().take(depth.saturating_sub(1)).enumerate() {
                                if more {
                                    let gx = style::snap_coord(g, row.left() + px(label_left + (lvl as f32) * TREE_INDENT + 4.0));
                                    style::vline(g, gx, row.top(), row.bottom(), guide_c);
                                }
                            }
                            let px_x = style::snap_coord(g, row.left() + px(label_left + ((depth - 1) as f32) * TREE_INDENT + 4.0));
                            let end_y = if tr.is_last { stem_y } else { row.bottom() };
                            style::vline(g, px_x, row.top(), end_y, guide_c);
                            let elbow_end = style::snap_coord(g, row.left() + px(label_left + (depth as f32) * TREE_INDENT - 3.0));
                            style::hline(g, px_x, elbow_end, stem_y, guide_c);
                            text_left += (depth as f32) * TREE_INDENT;
                        }
                        if let Some(emoji) = &a.window_emoji {
                            let fill = if lit { p.menu_selected_background } else { ground };
                            let centre = point(row.left() + px(text_left + crate::window_emoji::SIDE / 2.0), caps);
                            if crate::window_emoji::paint(g, centre, emoji, crate::window_emoji::SIDE, fill) != crate::window_emoji::Drawn::Missing {
                                text_left += crate::window_emoji::ADVANCE;
                            }
                        }
                        // (A note in the detail size: a look of its own, not
                        // a grey between the items' and a dimmed one's.)
                        let size = if a.informational { style::DETAIL_SIZE } else { style::PLAIN_SIZE };
                        style::label(g, row.left() + px(text_left), cy, style::Align::Left, a.label.clone(), size, font.clone(), ink);
                        if let Some(keys) = &a.keys {
                            style::key_combo_column(g, point(row.right() - px(ITEM_RIGHT), cy), keys, ink);
                        } else if let Some(detail) = &a.detail {
                            let base = style::baseline_at(g, cy, style::PLAIN_SIZE);
                            let right_edge = row.right() - px(ITEM_RIGHT);
                            let status_x = right_edge - px(detail_stat_w);
                            let prefix_x = status_x - px(if detail_pref_w > 0.0 && detail_stat_w > 0.0 { DETAIL_COL_GAP + detail_pref_w } else { detail_pref_w });
                            if !detail.prefix.is_empty() {
                                let pref_ink = if lit { ink } else { style::secondary_text(&p) };
                                style::label_on_baseline(g, prefix_x, base, style::Align::Left, detail.prefix.clone(), style::SMALL_SIZE, font.clone(), pref_ink);
                            }
                            if let Some((status_txt, tone)) = &detail.status {
                                let status_ink = if lit {
                                    ink
                                } else {
                                    match tone {
                                        DetailTone::Secondary => style::secondary_text(&p),
                                        // Full secondary contrast in light mode so "Done" never reads as disabled at 1×;
                                        // softly muted yet legible in dark mode.
                                        DetailTone::Muted => {
                                            if p.mode == olo_theme::ThemeMode::Dark {
                                                style::c(olo_theme::mix(p.menu_item_text, ground, 0.44))
                                            } else {
                                                style::secondary_text(&p)
                                            }
                                        }
                                        DetailTone::Warning => {
                                            let raw = p.hue(olo_theme::Hue::Orange);
                                            if p.mode == olo_theme::ThemeMode::Dark { style::c(olo_theme::mix(raw, p.panel_text, 0.22)) } else { style::c(olo_theme::mix(raw, p.panel_text, 0.44)) }
                                        }
                                        DetailTone::Error => style::c(p.failure),
                                    }
                                };
                                let weight = if matches!(tone, DetailTone::Warning | DetailTone::Error) { FontWeight::BOLD } else { FontWeight::NORMAL };
                                style::label_on_baseline(g, status_x, base, style::Align::Left, status_txt.clone(), style::SMALL_SIZE, style::ui_font(weight), status_ink);
                            }
                        }
                        g.agent(agent::Node {
                            role: if a.informational { "Label" } else { "MenuItem" },
                            name: Some(a.label.clone()),
                            value: a.window_emoji.as_ref().and_then(|e| emojis::get(e)).map(|e| e.name().into()),
                            bounds: row,
                            enabled: a.enabled,
                            clickable: a.enabled,
                            checked: a.checked.then_some(true),
                            selected: Some(lit),
                            minimized: a.minimized,
                            ..Default::default()
                        });
                    }
                    MenuItem::Submenu(m) => {
                        if lit {
                            style::fill_rect(g, face, style::c(p.menu_selected_background));
                        }
                        let ink = text(selectable);
                        if let (Some(left), Some(icon)) = (icon_left, &m.icon) {
                            item_icon(g, row, caps, left, icon, selectable);
                        }
                        style::label(g, row.left() + px(label_left), cy, style::Align::Left, m.title.clone(), style::PLAIN_SIZE, font.clone(), ink);
                        // A triangle pointing right, on the label's line.
                        let tx = row.right() - px(ITEM_RIGHT);
                        let mut path = PathBuilder::fill();
                        path.move_to(point(tx - px(3.0), caps - px(4.0)));
                        path.line_to(point(tx + px(1.0), caps));
                        path.line_to(point(tx - px(3.0), caps + px(4.0)));
                        path.close();
                        if let Ok(path) = path.build() {
                            g.paint_path(path, ink);
                        }
                        g.agent(agent::Node {
                            role: "MenuItem",
                            name: Some(SharedString::from(m.title.clone())),
                            bounds: row,
                            enabled: selectable,
                            clickable: selectable,
                            selected: Some(lit),
                            ..Default::default()
                        });
                    }
                }
            }
        });
    }
}

/// A popup menu's ground: a step lighter than the window it opens over,
/// in both looks, so it reads as lifted off what's under it, not a patch
/// of it (Opus 5.5's looks: "the menu is the same colour as the sidebar,
/// or within a shade of it in dark … Give menus their own background
/// colour one step lighter than the panel in both themes", 2026-11-27;
/// "a fill one step lighter than the panel", 2026-11-28).
pub(crate) fn menu_ground(p: &olo_theme::Palette) -> olo_theme::Rgba {
    if p.mode == olo_theme::ThemeMode::Dark { olo_theme::mix(p.menu_background, p.menu_item_text, 0.06) } else { olo_theme::mix(p.menu_background, olo_theme::WHITE, LIGHT_GROUND) }
}

/// How far a light look's menu ground is towards white from the panel's.
const LIGHT_GROUND: f32 = 0.35;
/// How dark a light look's far inner line is against the menu's ground.
const LIGHT_FAR_EDGE: f32 = 1.12;

/// What a menu's item that can't be chosen says in: as far towards the
/// menu's own ground as a disabled control is faded, as `disabled_text`
/// is towards the panel's (on the lighter ground the panel's grey stood
/// a step fainter in the dark look).
fn menu_disabled_text(p: &olo_theme::Palette, ground: olo_theme::Rgba) -> Hsla {
    style::c(olo_theme::mix(p.menu_item_text, ground, 1.0 - olo_interface::DISABLED_OPACITY))
}

/// A popup's frame filling `b`, as BeOS raised one: its ground, an outer
/// line in the window frame's dark role, and inside it a light line on
/// the top and left and a shade on the bottom and right. In a dark look
/// the far line is a dimmer light, not a shade: next to the nearly black
/// outline a darker line is no edge at all (1.2 to 1 against a dark
/// panel), and a menu's right side and foot ran into what was under them
/// (Opus 5.5 on Token Pool, 2026-11-25). The near lines own the corners.
fn paint_frame(g: &mut Painter, b: Bounds<Pixels>, p: &olo_theme::Palette, ground: olo_theme::Rgba) {
    style::fill_rect(g, b, style::c(ground));
    style::frame_rect(g, b, style::c(p.frame_focused[0]));
    let lined = style::inset(g, b, 1.0);
    let far = if p.mode == olo_theme::ThemeMode::Dark { style::c(olo_theme::mix(ground, p.shine, FAR_EDGE)) } else { style::tint(ground, LIGHT_FAR_EDGE) };
    style::hline_above(g, lined.left(), lined.right(), lined.bottom(), far);
    style::vline_left_of(g, lined.right(), lined.top(), lined.bottom(), far);
    style::hline(g, lined.left(), lined.right(), lined.top(), style::c(p.shine));
    style::vline(g, lined.left(), lined.top(), lined.bottom(), style::c(p.shine));
}

/// A separator's groove across `row` (its device pixels), from the
/// frame's inner line to its inner line (`within`): a shade line over a
/// light one, the two in the row's middle as its pixels allow, at the
/// same place in every separator's row (they are all as many pixels
/// tall: [`Pitch`]).
fn groove(g: &mut Painter, within: Bounds<Pixels>, row: Bounds<Pixels>, p: &olo_theme::Palette, ground: olo_theme::Rgba) {
    let s = g.scale_factor();
    let line = style::hairline(g);
    let (top, tall) = ((f32::from(row.top()) * s).round(), (f32::from(row.size.height) * s).round());
    let y = px((top + ((tall - 2.0 * f32::from(line) * s) / 2.0).round()) / s);
    style::hline(g, within.left(), within.right(), y, style::shade(p, ground, 1.16));
    style::hline(g, within.left(), within.right(), y + line, style::c(p.shine));
}

/// A menu item's check mark, its ink centred on `at` (the check column's
/// middle, the label's capitals' middle) and as tall as the capitals:
/// BeOS's stroke down and up, its foot's point on the label's baseline
/// rather than a point and more under it (Gemini's look at the kit's
/// menus: "Checkmarks hang below the label baselines … its bottom vertex
/// drops about 1.5–2 logical px below the text baseline"). The path is
/// 8 × 7; its ink, with the stroke's square ends and the foot's mitre,
/// reaches 0.60 left of it and 0.65 right, 0.46 over it and 1.29 under
/// (lyon's mitred 1.6-point stroke), so centred it is moved by half the
/// difference.
pub(crate) fn menu_check(g: &mut Painter, at: Point<Pixels>, ink: Hsla) {
    const W: f32 = 8.0;
    const H: f32 = 7.0;
    let origin = point(at.x - px((W + 0.65 - 0.60) / 2.0), at.y - px((H + 1.29 - 0.46) / 2.0));
    check_mark(g, Bounds { origin, size: size(px(W), px(H)) }, ink);
}

impl View for MenuPopup {
    type Message = PopupMessage;

    fn message(&mut self, message: PopupMessage, cx: &mut Cx<Self>) {
        match message {
            PopupMessage::Tick => {
                let Some((dir, _, last)) = self.scrolling.as_mut() else { return };
                let now = Instant::now();
                let step = ARROW_SPEED * (now - *last).as_secs_f32();
                *last = now;
                let dir = *dir;
                if self.scroll_to(self.scrolled() + dir * step) {
                    self.follow_pointer(cx);
                    cx.invalidate();
                } else if let Some((_, timer, _)) = self.scrolling.take() {
                    cx.looper().cancel(timer);
                }
            }
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        div()
            .size_full()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_down(MouseButton::Left, cx.listener(|m: &mut Self, _, _| m.pressed_inside = true))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_scroll_wheel(cx.listener(Self::wheel))
            .child(cx.canvas(Self::paint).size_full())
    }

    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.close_sub(cx);
        if let Some((_, timer, _)) = self.scrolling.take() {
            cx.looper().cancel(timer);
        }
        // Whoever opened it hears, once this is over.
        if let Some(on_close) = self.on_close.take() {
            let origin = self.origin;
            cx.looper().defer(move |looper| {
                olo_interface::with_window_on(looper, origin, |cx| on_close(cx));
            });
        }
    }
}

/// A minimized window's mark: a hollow diamond, its middle on the
/// device grid, a line 1.2 points wide.
pub fn diamond(g: &mut Painter, r: Bounds<Pixels>, color: Hsla) {
    let m = style::snap_centred(g, r.center(), 8.0, 8.0).center();
    let h = f32::from(r.size.width.min(r.size.height)) / 2.0 - 0.5;
    let mut path = PathBuilder::stroke(px(1.2));
    path.move_to(point(m.x, m.y - px(h)));
    path.line_to(point(m.x + px(h), m.y));
    path.line_to(point(m.x, m.y + px(h)));
    path.line_to(point(m.x - px(h), m.y));
    path.close();
    if let Ok(path) = path.build() {
        g.paint_path(path, color);
    }
}

// ---- the menu bar ----------------------------------------------------------

/// As tall as a tab strip's row and a pane's head, so the chrome under it
/// keeps one rhythm.
pub const BAR_HEIGHT: f32 = crate::metrics::MENU_BAR_HEIGHT;
const BAR_PAD: f32 = 8.0;

/// What a bar's drawing and the bar's state share: which menu is open.
#[derive(Default)]
struct BarShared {
    open: Cell<Option<usize>>,
}

/// A window's menu bar, as the kit keeps it with the window: its menus
/// (keys resolved), where commands go, which menu is open.
struct Bar {
    menus: Vec<Menu>,
    on_command: OnChoose,
    /// The menu open, its popup, and its title (in the window).
    open: Option<(usize, LocalWindow<MenuPopup>, Bounds<Pixels>)>,
    /// The open menu's title was pressed since it opened: the next press
    /// there puts it away (one that slid open stays for its press, as on
    /// BeOS).
    pressed: bool,
    /// The menu the press now under way put away (`press_in`), so a
    /// press on its own title doesn't open it again.
    closed: Option<usize>,
    shared: Rc<BarShared>,
    /// The bar's element, to draw again when the open menu changes.
    node: Option<NodeRef>,
    /// Its keys are a terminal-style window's ([`MenuBar::raw`]).
    raw: bool,
    /// The menus as things are now, asked of the window's view
    /// ([`MenuBar::of`]).
    now: Option<MenusNow>,
    /// The titles the frame last drew pinned (`pinned_bar`): menus said
    /// again with other titles, however they came (its view's body, or
    /// asked for as they're used, `menus_now`), are told it.
    drawn: Vec<SharedString>,
    /// Held by each bar its view makes, in what the window shows: none
    /// left, the view makes no bar any more, and the window has none (its
    /// last menus were kept, pinned and their keys taken: Astra's review,
    /// 2026-11-29).
    made: Rc<()>,
    /// The chord the menus were said for as it came (`chord_coming`),
    /// until it has gone where it goes: the frame's own lookup for it
    /// needn't say them again.
    said_for: Option<olo_interface::Keystroke>,
}

impl Bar {
    /// Whether the window has a bar now: menus its view makes a bar of.
    fn here(&self) -> bool {
        !self.menus.is_empty() && Rc::strong_count(&self.made) > 1
    }

    /// Whether the frame's pinned bar shows other titles than its menus'
    /// now.
    fn drawn_otherwise(&self) -> bool {
        self.drawn.len() != self.menus.len() || self.drawn.iter().zip(&self.menus).any(|(was, now)| *was != now.title)
    }
}

/// A window's menus as its view would say them now (None: the view is
/// busy or gone).
type MenusNow = Rc<dyn Fn(&mut WindowCx) -> Option<Vec<Menu>>>;

impl Default for Bar {
    fn default() -> Bar {
        Bar {
            menus: Vec::new(),
            on_command: Rc::new(on_command),
            open: None,
            pressed: false,
            closed: None,
            shared: Rc::default(),
            node: None,
            raw: false,
            now: None,
            drawn: Vec::new(),
            made: Rc::default(),
            said_for: None,
        }
    }
}

fn repaint_bar(cx: &mut WindowCx) {
    let repainted = match cx.window_state::<Bar>().node {
        Some(node) => cx.repaint_node(node),
        None => false,
    };
    // (Its element not known (no pointer on it yet: a menu opened by its
    // title, `open_bar_menu_titled`), or gone: the bar said again, its
    // look with the open title in it. Opened so, the title stayed unlit:
    // review of the menus, 2026-11-28.)
    if !repainted {
        cx.send_root::<crate::app::Frame>(crate::app::FrameMessage::BarOpened);
    }
}

/// BMenuBar: the window's menus across its top (the menu colour, a light
/// top and left edge, a dark line under it; the open menu's title in the
/// selection colours). A press on a title opens its menu as a popup
/// under it; with one open, the pointer sliding across the bar opens the
/// others; a press on the open title puts it away. The menus' keys come
/// from the keyboard profile ([`resolve`]), and the window takes them
/// when nothing in it did (a text field's ⌘C is its own). Agents read
/// each title (`MenuBarItem`), and the command palette finds the
/// commands.
pub struct MenuBar {
    titles: Vec<(SharedString, f32)>,
    shared: Rc<BarShared>,
    /// The window's frame draws it, over what it scrolls (`BarPinned`):
    /// here, nothing.
    pinned: bool,
    /// The window's `Bar::made`, for a bar its view makes (not the
    /// frame's pinned copy): held while it's in what the window shows.
    made: Option<BarHeld>,
}

/// A bar its view made, held in what the window shows: the last let go
/// (the view made no bar this time), the window's frame is told, so a
/// bar it pins goes too (`Bar::here`).
struct BarHeld {
    made: Rc<()>,
    looper: olo_interface::LooperHandle,
    window: olo_interface::WindowId,
}

impl Drop for BarHeld {
    fn drop(&mut self) {
        // (The window's own and this one: no other bar of its view's.)
        if Rc::strong_count(&self.made) == 2 {
            let window = self.window;
            self.looper.post(move |looper| {
                olo_interface::with_window_on(looper, window, |cx| cx.send_root::<crate::app::Frame>(crate::app::FrameMessage::BarChanged));
            });
        }
    }
}

/// The window's bar is drawn by its frame, pinned over what the frame
/// scrolls (a window that follows what it shows, held shorter than that:
/// a tile), and the bar its view says is nothing there. Scrolled with the
/// rest, a window's bar went up out of sight with it, its scroll bar
/// starting level with File and Edit ("No native window does this":
/// Opus 5.5's look at Speed Test in a tile, 2026-11-28).
#[derive(Default)]
pub(crate) struct BarPinned(pub bool);

/// Whether the window has a menu bar (its view said one), as last said.
pub(crate) fn has_bar(cx: &mut WindowCx) -> bool {
    cx.window_state::<Bar>().here()
}

/// The window's bar as its frame pins it over what it scrolls
/// ([`BarPinned`]): its menus as its view last said them. None for a
/// window without one.
pub(crate) fn pinned_bar(cx: &mut WindowCx) -> Option<MenuBar> {
    let bar = cx.window_state::<Bar>();
    if !bar.here() {
        return None;
    }
    bar.drawn = bar.menus.iter().map(|m| m.title.clone()).collect();
    Some(MenuBar { titles: bar_titles(&bar.menus), shared: bar.shared.clone(), pinned: false, made: None })
}

/// A bar's titles, each with its width there.
fn bar_titles(menus: &[Menu]) -> Vec<(SharedString, f32)> {
    let font = style::ui_font(FontWeight::NORMAL);
    menus.iter().map(|m| (m.title.clone(), f32::from(style::text_width(m.title.clone(), style::PLAIN_SIZE, font.clone())) + 2.0 * BAR_PAD)).collect()
}

impl MenuBar {
    /// The menus of the window whose view is `view`, across its top:
    /// `menus` says them from the view, now as its body runs **and again
    /// whenever they're used** (a key that may be an item's, a menu
    /// opening, the command palette or an agent asking), as BeOS's
    /// `MenusBeginning` let a window bring its menus up to date before
    /// they showed or a shortcut was looked up. So an item's `enabled`,
    /// its check or its label can go by anything the view can read, a
    /// child view's state too, and is right when it matters without the
    /// view having to be told to say its body again. What's chosen or
    /// pressed goes to the window's own view (`View::command`).
    ///
    /// **Every window's bar is made so** (the window review says where
    /// one isn't). A bar from [`MenuBar::new`] had its menus as the
    /// window's last body left them, and an item that was off then has
    /// no shortcut: Viewer's Find Again and Find Previous go by what its
    /// preview, a view of its own, has found, the window's body didn't
    /// run as that changed, and ⌘G did nothing (Ben, 2026-11-17: "in
    /// viewer find again and find previous shortcuts don't work").
    pub fn of<V: olo_interface::View>(view: &mut V, cx: &mut olo_interface::Cx<V>, menus: impl Fn(&mut V, &mut olo_interface::Cx<V>) -> Vec<Menu> + 'static) -> MenuBar {
        let said = menus(view, cx);
        Self::said(cx, said, menus, on_command, false)
    }

    /// [`MenuBar::of`] with the menus as they are now already made
    /// (`said`: a body that made them for something else too, or that
    /// holds what `menus` would take), what's chosen going to
    /// `on_command` in the window ([`on_command`]: its own view); `raw`
    /// for a terminal-style window ([`MenuBar::raw`]).
    pub fn said<V: olo_interface::View>(
        cx: &mut olo_interface::Cx<V>,
        said: Vec<Menu>,
        menus: impl Fn(&mut V, &mut olo_interface::Cx<V>) -> Vec<Menu> + 'static,
        on_command: impl Fn(&str, &mut WindowCx) + 'static,
        raw: bool,
    ) -> MenuBar {
        let ask = cx.asks(move |v: &mut V, _: &(), cx: &mut olo_interface::Cx<V>| menus(v, cx));
        Self::asked(cx, said, move |cx| ask(&(), cx), on_command, raw)
    }

    /// [`MenuBar::said`] for a window whose menus aren't its view's to
    /// say (an app that keeps its windows' state itself, as Terminal):
    /// `now` says them as things are, or None where it can't just then
    /// (what it would read is in use), and they stay as last said.
    pub fn asked(cx: &mut WindowCx, said: Vec<Menu>, now: impl Fn(&mut WindowCx) -> Option<Vec<Menu>> + 'static, on_command: impl Fn(&str, &mut WindowCx) + 'static, raw: bool) -> MenuBar {
        let bar = Self::with(cx, said, on_command, raw);
        cx.window_state::<Bar>().now = Some(Rc::new(now));
        bar
    }

    /// A bar whose `menus` never change (no item of theirs goes on or
    /// off, is checked or named by anything): said once, the same
    /// whenever they're used.
    pub fn fixed(cx: &mut WindowCx, menus: Vec<Menu>) -> MenuBar {
        let again = menus.clone();
        Self::asked(cx, menus, move |_| Some(again.clone()), on_command, false)
    }

    /// `menus` across the top of the window `cx` is, as they are now and
    /// until its body runs again ([`MenuBar::of`] keeps them current:
    /// use that); what's chosen or pressed goes to the window's own view
    /// (`View::command`).
    pub fn new(cx: &mut WindowCx, menus: Vec<Menu>) -> MenuBar {
        Self::with(cx, menus, on_command, false)
    }

    /// For a terminal-style window (one of app_server's `terminal_apps`,
    /// whose command key arrives with Shift: ⌘C as Ctrl+Shift+C): its keys
    /// as they're pressed there ([`resolve`]).
    pub fn raw(cx: &mut WindowCx, menus: Vec<Menu>) -> MenuBar {
        Self::with(cx, menus, on_command, true)
    }

    /// [`MenuBar::new`], what's chosen going to `on_command` in the
    /// window.
    pub fn with(cx: &mut WindowCx, mut menus: Vec<Menu>, on_command: impl Fn(&str, &mut WindowCx) + 'static, raw: bool) -> MenuBar {
        resolve(&mut menus, raw);
        if menus.iter().any(|m| m.find_action("quit").is_some()) {
            QUITS.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        crate::app_menu::note_bar(&menus);
        let titles = bar_titles(&menus);
        let pinned = cx.window_state::<BarPinned>().0;
        let (looper, window) = (cx.looper().handle(), cx.window_id());
        let bar = cx.window_state::<Bar>();
        bar.menus = menus;
        // (Pinned, the frame draws the bar from the titles it last drew:
        // other titles, or none, are told it, or the old Edit opened the
        // new View by its place: Astra's and Neon's reviews, 2026-11-28.
        // Held against what it drew, not the menus last said, which an
        // on-demand saying may have changed already: 2026-11-29.)
        let retitled = pinned && bar.drawn_otherwise();
        let made = bar.made.clone();
        let held = BarHeld { made, looper, window };
        bar.raw = raw;
        bar.now = None;
        // (The kit's own first: About, Keyboard Shortcuts, settings.)
        bar.on_command = Rc::new(move |command: &str, cx: &mut WindowCx| {
            if !crate::app_menu::run(command, cx) {
                on_command(command, cx);
            }
        });
        let shared = bar.shared.clone();
        if retitled {
            cx.send_root::<crate::app::Frame>(crate::app::FrameMessage::BarChanged);
        }
        MenuBar { titles, shared, pinned, made: Some(held) }
    }
}

/// The window's bar's menus as things are now, said outside its body and
/// without drawing it: BeOS's `MenusBeginning`, for a view that looks a
/// shortcut up itself ([`shortcut_command`]). A bar's menus are as the
/// window's last body left them, and an item that's off has no
/// shortcut, so its keystroke goes on to whatever takes it next. Where
/// an item's `enabled` goes by something that may have changed a moment
/// ago (Terminal's Copy, by a selection just made), asking for the
/// window's body isn't soon enough on a busy computer: say the menus
/// first, then look. The bar's titles are as they were.
/// The bar's menus brought up to date, where its window says them on
/// demand ([`MenuBar::of`]): before a key is looked up in them, one
/// opens, or they're told to the palette or an agent.
fn menus_now(cx: &mut WindowCx) {
    let in_use = cx.view_in_use();
    let bar = cx.window_state::<Bar>();
    // (A view that makes no bar any more: none, its keys not taken.)
    if !bar.menus.is_empty() && !bar.here() {
        bar.menus.clear();
        bar.now = None;
    }
    // (Never while one of the window's views is in use: they're as last
    // said then. A view's menus may read the very view whose handler
    // asks, taken out of the window while it runs, and reading it ended
    // the window's thread: any chord pressed in Olo Agent Armada's
    // terminal, whose Agent menu read the terminal's lock, 2026-12-10. A
    // chord's are said as it comes, before anything has it:
    // `chord_coming`.)
    if in_use {
        return;
    }
    if let (Some(now), raw) = (bar.now.clone(), bar.raw)
        && let Some(mut menus) = now(cx)
    {
        resolve(&mut menus, raw);
        let pinned = cx.window_state::<BarPinned>().0;
        let bar = cx.window_state::<Bar>();
        bar.menus = menus;
        // (Other titles while pinned: the frame draws them.)
        if pinned && bar.drawn_otherwise() {
            cx.send_root::<crate::app::Frame>(crate::app::FrameMessage::BarChanged);
        }
    }
    // (And what a window offers without a bar: `offer`.)
    if let Some(now) = cx.window_state::<Offered>().1.clone()
        && let Some(mut menus) = now(cx)
    {
        resolve(&mut menus, false);
        cx.window_state::<Offered>().0 = menus;
    }
}

/// Whether the window keeps its menus current ([`MenuBar::of`],
/// [`offer`]); true for a window with none. For the window review.
pub(crate) fn bar_is_current(cx: &mut WindowCx) -> bool {
    let bar = cx.window_state::<Bar>();
    if !(bar.menus.is_empty() || bar.now.is_some()) {
        return false;
    }
    let offered = cx.window_state::<Offered>();
    offered.0.is_empty() || offered.1.is_some()
}

pub fn menus_beginning(cx: &mut WindowCx, mut menus: Vec<Menu>) {
    let pinned = cx.window_state::<BarPinned>().0;
    let bar = cx.window_state::<Bar>();
    resolve(&mut menus, bar.raw);
    bar.menus = menus;
    // (Other titles while pinned: the frame draws them.)
    if pinned && bar.drawn_otherwise() {
        cx.send_root::<crate::app::Frame>(crate::app::FrameMessage::BarChanged);
    }
}

/// The » title's width: what doesn't fit a bar is in its menu.
const MORE_TITLE: f32 = 16.0 + 2.0 * BAR_PAD;

/// Where each title is in a bar at `b`, as many as fit; where they
/// don't all fit, the » title after them, whose menu has the rest (as
/// Qt's menu bar's extension, and the toolbar's »: a window tiled narrow
/// keeps every menu), and the first of those (the » title's index).
fn title_rects(titles: &[(SharedString, f32)], b: Bounds<Pixels>) -> (Vec<Bounds<Pixels>>, Option<usize>) {
    // The first title's text lines up with the window's content.
    let start = f32::from(b.left()) + olo_kit_base::metrics::WINDOW_INSET - BAR_PAD;
    let room = f32::from(b.right()) - start;
    let mut fit = titles.len();
    if titles.iter().map(|(_, w)| w).sum::<f32>() > room {
        let mut used = MORE_TITLE;
        fit = titles
            .iter()
            .take_while(|(_, w)| {
                used += w;
                used <= room
            })
            .count();
    }
    let mut x = start;
    let mut at = |w: f32| {
        let r = Bounds { origin: point(px(x), b.top() + px(1.0)), size: size(px(w), px(BAR_HEIGHT - 2.0)) };
        x += w;
        r
    };
    let mut rects: Vec<Bounds<Pixels>> = titles[..fit].iter().map(|(_, w)| at(*w)).collect();
    let more = (fit < titles.len()).then(|| {
        rects.push(at(MORE_TITLE));
        fit
    });
    (rects, more)
}

/// The window's menu bar's command for `k` (Frame takes the keys nothing
/// else in the window did), and where to send it. A window with no bar:
/// the command of the menus it offers without one ([`set_menus`]), which
/// goes to its own view.
pub(crate) fn bar_shortcut(cx: &mut WindowCx, k: &olo_interface::Keystroke) -> Option<(String, OnChoose)> {
    // (A chord's were said as it came: `chord_coming`.)
    if cx.window_state::<Bar>().said_for.as_ref() != Some(k) {
        menus_now(cx);
    }
    let bar = cx.window_state::<Bar>();
    if let Some(command) = find_shortcut(&bar.menus, k) {
        return Some((command, bar.on_command.clone()));
    }
    if !bar.menus.is_empty() {
        return None;
    }
    let command = find_shortcut(&cx.window_state::<Offered>().0, k)?;
    Some((command, Rc::new(on_command)))
}

/// A key coming to the window, heard by its frame before anything in it
/// (`capture_key_down`): a chord (Ctrl, the command key, Alt or Super
/// held), which may be an item's, has the bar's menus said now, while
/// none of the window's views is in use, as a BeOS window called
/// `MenusBeginning` before it looked a shortcut up. A view that looks a
/// chord up itself ([`shortcut_command`]: a terminal, whose program has
/// the chords the bar hasn't) finds them as things are, and its window's
/// menus are never said from inside it.
pub(crate) fn chord_coming(cx: &mut WindowCx, k: &olo_interface::Keystroke) {
    let m = &k.modifiers;
    if !(m.control || m.alt || m.platform) {
        return;
    }
    menus_now(cx);
    cx.window_state::<Bar>().said_for = Some(k.clone());
    // (For this chord alone: forgotten once it has gone where it goes.)
    let window = cx.window_id();
    cx.looper().defer(move |looper| {
        olo_interface::with_window_on(looper, window, |cx| cx.window_state::<Bar>().said_for = None);
    });
}

/// Some window of this app has Quit in its menu bar: the app can be quit
/// from its menus, so ⌘Q quits it from a window with none of its own
/// too (a dialog, a form), as BeOS's Alt+Q went to the app from any of
/// its windows. Not an app with no bar that quits (Deskbar, the login
/// screen, an agent-only Passwords): ⌘Q in one of its windows is
/// nothing, as before.
static QUITS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this app can be quit from its menus ([`QUITS`]).
pub fn app_quits() -> bool {
    QUITS.load(std::sync::atomic::Ordering::Relaxed)
}

static QUIT_SHORTCUT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Register once at startup to handle Quit in windows without their own
/// Quit menu item. The handler runs on the window's looper. A resident
/// app can close its windows here and keep serving requests.
pub fn on_quit_shortcut(quit: fn()) {
    QUIT_SHORTCUT.set(quit).expect("Quit shortcut already registered");
}

pub(crate) fn quit_from_shortcut() {
    let quit = QUIT_SHORTCUT.get().copied().unwrap_or(olo_interface::quit);
    quit();
}

/// The command of the window's menu bar that keystroke `k` chooses, if
/// any (for a view that takes the keys for itself, to let one through).
/// From a view's key handler, the menus are as they were said as the
/// chord came (`chord_coming`), before the view had it: they're never
/// said from inside a view, whose menus may read that very view.
pub fn shortcut_command(cx: &mut WindowCx, k: &olo_interface::Keystroke) -> Option<String> {
    bar_shortcut(cx, k).map(|(command, _)| command)
}

/// The window's bar's menus, as its last body said them (none without a
/// bar): what the window review checks (`app_menu::review`).
pub(crate) fn bar_menus(cx: &mut WindowCx) -> Vec<Menu> {
    menus_now(cx);
    cx.window_state::<Bar>().menus.clone()
}

/// The window's menus, for the command palette and agents: its bar's,
/// else what it offers without one ([`set_menus`]).
pub(crate) fn window_menus(cx: &mut WindowCx) -> Vec<Menu> {
    menus_now(cx);
    let bar = cx.window_state::<Bar>().menus.clone();
    if !bar.is_empty() {
        return bar;
    }
    cx.window_state::<Offered>().0.clone()
}

/// The menus a window with no menu bar offers the command palette and
/// agents (a calculator's context menu, Quick Look's Copy): said as its
/// view says what it shows. Their commands go to the window's own view
/// (`View::command`), and their items have their keys as a bar's do
/// ([`resolve`]): pressed where nothing else in the window took them,
/// they choose the item (a window with no bar had no keys at all: ⌘C did
/// nothing in Tracker's Quick Look, Ben, 2026-11-16).
pub fn set_menus(cx: &mut WindowCx, mut menus: Vec<Menu>) {
    resolve(&mut menus, false);
    *cx.window_state::<Offered>() = Offered(menus, None);
}

/// [`set_menus`], the menus said from the window's view now and again
/// whenever they're used (a key that may be an item's, the palette or an
/// agent asking), as [`MenuBar::of`] keeps a bar's: every window that
/// offers menus without a bar says them so. (Quick Look's Find Again
/// went by what its preview, a view of its own, had found, and was as
/// its body last left it.)
pub fn offer<V: olo_interface::View>(view: &mut V, cx: &mut olo_interface::Cx<V>, menus: impl Fn(&mut V, &mut olo_interface::Cx<V>) -> Vec<Menu> + 'static) {
    let said = menus(view, cx);
    let ask = cx.asks(move |v: &mut V, _: &(), cx: &mut olo_interface::Cx<V>| menus(v, cx));
    offer_asked(cx, said, move |cx| ask(&(), cx));
}

/// [`offer`] for a window whose menus aren't its view's to say: `said`
/// now, and `now` when they're used (None: it can't just then, and they
/// stay as last said), as [`MenuBar::asked`].
pub fn offer_asked(cx: &mut WindowCx, mut said: Vec<Menu>, now: impl Fn(&mut WindowCx) -> Option<Vec<Menu>> + 'static) {
    resolve(&mut said, false);
    *cx.window_state::<Offered>() = Offered(said, Some(Rc::new(now)));
}

/// What a window offers without a bar ([`set_menus`]), and how to ask
/// for it again ([`offer`]).
#[derive(Default)]
struct Offered(Vec<Menu>, Option<MenusNow>);

/// Opens bar menu `i` under its title `title` (in the window), by a
/// press on it or sliding onto it; the » title's (`more`, the first menu
/// that didn't fit), the rest of them as its submenus.
fn open_bar_menu(cx: &mut WindowCx, i: usize, title: Bounds<Pixels>, pressed: bool, more: Option<usize>) {
    menus_now(cx);
    let bar = cx.window_state::<Bar>();
    let menu = match more {
        Some(first) if i == first => bar.menus[first.min(bar.menus.len())..].iter().fold(Menu::new("More Menus"), |m, sub| m.submenu(sub.clone())),
        _ => match bar.menus.get(i) {
            Some(m) => m.clone(),
            None => return,
        },
    };
    let on_command = bar.on_command.clone();
    close_bar_menu(cx);
    // Its popup gone (chosen, put away, a click elsewhere): no menu open,
    // unless another has opened since. By its popup, not its place: the
    // menu it replaced goes after the new one opens, and a menu that
    // slid open and then was pressed open again is the same menu.
    let mine: Rc<Cell<Option<WindowId>>> = Rc::default();
    let closing = mine.clone();
    let on_close: OnClose = Rc::new(move |cx: &mut WindowCx| {
        let bar = cx.window_state::<Bar>();
        if bar.open.is_some_and(|(_, h, _)| Some(h.id()) == closing.get()) {
            bar.open = None;
            bar.shared.open.set(None);
            repaint_bar(cx);
        }
    });
    let place = Place { anchor: title, corner: Corner::BottomLeft, ..Place::default() };
    let origin = cx.window_id();
    let handle = open(cx, menu, place, on_command, None, origin, Some(on_close));
    mine.set(handle.map(|h| h.id()));
    let bar = cx.window_state::<Bar>();
    bar.open = handle.map(|h| (i, h, title));
    bar.pressed = pressed;
    bar.shared.open.set(handle.map(|_| i));
    repaint_bar(cx);
}

/// Opens the window's menu bar's menu titled `title`, as a click on its
/// title does: hung from the title, which is lit while it's open. For an
/// agent or a test that opens a menu by its name (the bar is across the
/// window's top). Whether it did: false where the bar has no such title
/// shown, as for one folded into the » of a bar too narrow for it (open
/// that, "More Menus", to reach it). (One at the »'s place opened More
/// Menus and said it had opened the menu asked for: Astra's and Neon's
/// reviews, 2026-11-29.)
pub fn open_bar_menu_titled(cx: &mut WindowCx, title: &str) -> bool {
    menus_now(cx);
    let titles = bar_titles(&cx.window_state::<Bar>().menus);
    let bar = Bounds { origin: point(px(0.0), px(0.0)), size: size(cx.viewport_size().width, px(BAR_HEIGHT)) };
    let (rects, more) = title_rects(&titles, bar);
    let shown = more.unwrap_or(rects.len());
    let Some(i) = titles.iter().position(|(t, _)| t.as_ref() == title).filter(|&i| i < shown && i < rects.len()) else { return false };
    open_bar_menu(cx, i, rects[i], false, more);
    true
}

/// The window's own bar's settings (`app_menu::settings_now`): None for a
/// window with no bar; for one with a bar, the panel its first enabled
/// settings item opens, or none (no settings item, or only a dimmed one:
/// a bar that doesn't offer them isn't a bar that has none, and the app's
/// last one's opened in its place: Astra's and Neon's reviews,
/// 2026-11-29).
pub(crate) fn bar_settings(cx: &mut WindowCx) -> Option<Option<String>> {
    menus_now(cx);
    let menus = &cx.window_state::<Bar>().menus;
    (!menus.is_empty()).then(|| crate::app_menu::first_settings(menus))
}

/// Puts the bar's open menu away.
fn close_bar_menu(cx: &mut WindowCx) {
    let bar = cx.window_state::<Bar>();
    bar.shared.open.set(None);
    if let Some((_, handle, _)) = bar.open.take() {
        handle.update(cx, |m, cx| m.close(cx));
    }
    repaint_bar(cx);
}

impl IntoElement for MenuBar {
    fn into_element(self) -> Element {
        // (Its frame draws it, pinned: `BarPinned`.)
        let made = self.made;
        if self.pinned {
            // (Nothing, holding the window's bar as its view's.)
            return canvas(move |_, _| {
                let _ = &made;
            })
            .w_full()
            .h(px(0.0))
            .flex_shrink_0()
            .into_element();
        }
        let (titles, shared) = (Rc::new(self.titles), self.shared);
        let (down, slide) = (titles.clone(), titles.clone());
        // Kept while the titles and the open one are the same (a key
        // typed in the window draws its line, not the bar too); a menu
        // opening or put away paints it again itself (`repaint_bar`).
        let look = {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for (title, width) in titles.iter() {
                (title, width.to_bits()).hash(&mut hasher);
            }
            shared.open.get().hash(&mut hasher);
            hasher.finish()
        };
        canvas(move |g, b| {
            // (Held while it's shown: the window's bar is its view's.)
            let _ = &made;
            // Its titles sit where their own widths put them, not on a
            // column of what lies below the bar (as Toolbar and TabStrip
            // mark their own grid); titles inside the bar still share it.
            crate::review::own_grid(g, b);
            let p = theme::palette();
            style::fill_rect(g, b, style::c(p.menu_background));
            // BeOS's bevel: light top and left, dark bottom.
            style::hline(g, b.left(), b.right(), b.top(), style::c(p.shine));
            style::vline(g, b.left(), b.top(), b.bottom(), style::c(p.shine));
            style::hline_above(g, b.left(), b.right(), b.bottom(), style::tint(p.menu_background, 1.4));
            let open = shared.open.get();
            let font = style::ui_font(FontWeight::NORMAL);
            let (rects, more) = title_rects(&titles, b);
            for (i, r) in rects.into_iter().enumerate() {
                let ink = if open == Some(i) {
                    // Between the bar's bevel lines, on device pixels.
                    let line = style::hairline(g);
                    style::fill_rect(g, Bounds::from_corners(point(r.left(), b.top() + line), point(r.right(), b.bottom() - line)), style::c(p.menu_selected_background));
                    style::c(p.menu_selected_item_text)
                } else {
                    style::c(p.menu_item_text)
                };
                // (The » of the menus that didn't fit.)
                let title = if more == Some(i) {
                    crate::widgets::toolbar::chevrons(g, r, ink, false);
                    // (Said in the language chosen, as its menu's title is:
                    // English here, a lint in French found no "Autres
                    // menus": Astra's review, 2026-11-29.)
                    SharedString::from(crate::words::tr("More Menus"))
                } else {
                    let title = titles[i].0.clone();
                    style::label(g, r.left() + px(BAR_PAD), r.center().y, style::Align::Left, title.clone(), style::PLAIN_SIZE, font.clone(), ink);
                    title
                };
                g.agent(agent::Node { role: "MenuBarItem", name: Some(title), bounds: r, enabled: true, clickable: true, selected: Some(open == Some(i)), ..Default::default() });
            }
        })
        .paint_key(look)
        // (A window's menus work on what has its keyboard: the bar
        // never takes it.)
        .keeps_focus()
        // Menus open on the press, as on BeOS.
        .on_mouse_down(MouseButton::Left, move |e, cx| {
            let b = cx.listener_bounds();
            let node = cx.listener_node();
            cx.window_state::<Bar>().node = node;
            let (rects, more) = title_rects(&down, b);
            let Some(i) = rects.iter().position(|r| r.contains(&e.position)) else { return };
            // Its menu was open: the press put it away (`press_in`), and
            // away it stays; or it slid open, and stays for this press.
            let bar = cx.window_state::<Bar>();
            let (put_away, showing) = (bar.closed.take() == Some(i), bar.open.is_some_and(|(o, ..)| o == i));
            if !put_away && !showing {
                open_bar_menu(cx, i, rects[i], true, more);
            }
            cx.stop_propagation();
        })
        // Sliding across the bar with one open opens the others.
        .on_mouse_move(move |e, cx| {
            let b = cx.listener_bounds();
            let node = cx.listener_node();
            let bar = cx.window_state::<Bar>();
            bar.node = node;
            let Some((open, ..)) = bar.open else { return };
            let (rects, more) = title_rects(&slide, b);
            if let Some(i) = rects.iter().position(|r| r.contains(&e.position))
                && i != open
            {
                open_bar_menu(cx, i, rects[i], false, more);
            }
        })
        .w_full()
        .h(px(BAR_HEIGHT))
        .flex_shrink_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A long label with nothing beside it doesn't widen a menu of
    /// detail columns past what its rows need; among keys, and in a
    /// plain menu, the widest label sets the width as it always did.
    #[test]
    fn a_label_alone_runs_under_the_detail_columns() {
        // (Names 100 wide with details 120 wide, and a 190 command below.)
        assert_eq!(labels_width(100.0, 190.0, None, 120.0), 100.0 + DETAIL_LABEL_GAP + 120.0);
        // (A command wider than any row: the menu is as wide as it.)
        assert_eq!(labels_width(100.0, 300.0, None, 120.0), 300.0);
        // (Keys: every label clear of their column.)
        assert_eq!(labels_width(100.0, 190.0, Some(40.0), 0.0), 190.0 + SHORTCUT_GAP + 40.0);
        assert_eq!(labels_width(100.0, 190.0, Some(40.0), 120.0), 190.0 + SHORTCUT_GAP + 120.0);
        // (Neither: the widest label.)
        assert_eq!(labels_width(0.0, 190.0, None, 0.0), 190.0);
    }

    /// A menu's height from its counts is the height its rows make, laid
    /// one by one, at every scale.
    #[test]
    fn a_menus_height_from_its_counts_is_its_rows() {
        let menu = Menu::new("File").item("New", "new").item("Open", "open").separator().item("Close", "close").separator().separator().item("Quit", "quit");
        assert_eq!(counts(&menu), (4, 3));
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let pitch = Pitch::at(scale);
            assert_eq!(content_of(counts(&menu), &pitch), pitch.offset(&menu, menu.items.len()), "at {scale}×");
        }
    }

    /// On the line between two rows the pointer is on the lower, for a
    /// click and for the wheel's lit row alike; over a dimmed upper row
    /// at its last pixel, still the dimmed one (lighting nothing), never
    /// the action under it (Astra's review, 2026-11-29).
    #[test]
    fn a_row_boundary_is_the_lower_rows_for_clicks_and_the_wheel() {
        let row = |i: usize, top: f32| (i, Bounds::from_corners(point(px(1.0), px(top)), point(px(199.0), px(top + 20.0))));
        let rows = || [row(0, 4.0), row(1, 24.0), row(2, 44.0)].into_iter();
        assert_eq!(row_hit(rows(), point(px(50.0), px(24.0))), Some(1), "on the line: the lower");
        assert_eq!(row_hit(rows(), point(px(50.0), px(23.9))), Some(0));
        assert_eq!(row_hit(rows(), point(px(50.0), px(64.0))), None, "past the last: none");
        assert_eq!(row_hit(rows(), point(px(199.0), px(30.0))), None, "on the right edge: off the rows");
        // (Row 0 dimmed: on its last pixel the wheel lights nothing, the
        // row lit before staying as it was off the rows; a click finds the
        // same row, which takes nothing.)
        let under = row_hit(rows(), point(px(50.0), px(23.5)));
        assert_eq!(under, Some(0));
        assert_eq!(lit_after(Some(2), under, false), None, "a dimmed row lights nothing");
    }

    /// The pointer on a row lights it if it can be chosen, and lights
    /// none if it can't (a dimmed row, a note, a separator); off the
    /// rows, what was lit stays lit.
    #[test]
    fn a_row_that_cant_be_chosen_lights_nothing() {
        assert_eq!(lit_after(Some(1), Some(2), true), Some(2), "another row");
        assert_eq!(lit_after(Some(1), Some(5), false), None, "a dimmed row: none lit, not the row left");
        assert_eq!(lit_after(Some(1), None, false), Some(1), "in the padding");
        assert_eq!(lit_after(None, Some(0), true), Some(0));
    }

    /// A menu hung from a button narrower than a menu is as narrow as the
    /// button (a button's least width at least) where its words allow; a
    /// context menu, or one hung from something wide, is a menu's least
    /// width, as before (Opus's look, 2026-11-28: New ▾'s menu 42 points
    /// wider than New ▾).
    #[test]
    fn a_menu_hung_from_a_button_is_as_narrow_as_the_button() {
        let menu = Menu::new("New").item("Folder", "folder").item("Text File", "text");
        let from = |w: f32| hung_from(Bounds { origin: point(px(0.0), px(0.0)), size: size(px(w), px(24.0)) });
        let wide = |least: Option<f32>| popup_size_hung(&menu, 1.0, least.unwrap_or(MIN_WIDTH), least.is_some()).0;
        // (What its words need, borders and all.)
        let need = popup_size(&menu, 1.0, 0.0).0;
        assert!(need < MIN_WIDTH, "its words narrower than a menu: {need}");
        assert_eq!(from(0.0), None, "a context menu");
        assert_eq!(from(1.0), None, "a point");
        // (Both ways of opening a context menu: a menu's least width.)
        assert_eq!(context_place(point(px(40.0), px(40.0))).least, None);
        // (Its words need a few points more than the 80-point button: as
        // wide as the button, the right margin the less.)
        assert!(need > 80.0 && need - 80.0 <= SNUG, "{need}");
        assert_eq!(wide(from(80.0)), 80.0, "as wide as its 80-point button");
        assert_eq!(wide(from(24.0)), olo_kit_base::metrics::BUTTON_MIN_WIDTH, "from a small icon: a button's least width");
        assert_eq!(wide(from(110.0)), 110.0);
        assert_eq!(wide(from(300.0)), MIN_WIDTH + 2.0 * POPUP_BORDER, "from a wide row: as menus are");
        assert_eq!(wide(from(0.0)), MIN_WIDTH + 2.0 * POPUP_BORDER);
        // (Words wider than the button: as wide as they need.)
        let long = Menu::new("New").item("A Folder of Many Long Words", "folder");
        assert_eq!(popup_size(&long, 1.0, from(80.0).unwrap()).0, popup_size(&long, 1.0, 0.0).0);
    }

    /// A bar's titles where they fit; where they don't, as many as fit
    /// with the » after them, inside the bar, its menu the rest.
    #[test]
    fn titles_that_dont_fit_go_in_the_more_title() {
        let titles: Vec<(SharedString, f32)> = ["File", "Edit", "Font", "Paragraph", "Table", "Document"].iter().map(|t| (SharedString::from(*t), 50.0)).collect();
        let bar = |w: f32| Bounds { origin: point(px(0.0), px(0.0)), size: size(px(w), px(BAR_HEIGHT)) };
        let (rects, more) = title_rects(&titles, bar(400.0));
        assert_eq!((rects.len(), more), (6, None));
        let (rects, more) = title_rects(&titles, bar(250.0));
        let first = more.expect("they don't all fit");
        assert_eq!(rects.len(), first + 1);
        assert!(first >= 3 && first < 6, "{first}");
        assert!(rects.last().is_some_and(|r| r.right() <= px(250.0) && (f32::from(r.size.width) - MORE_TITLE).abs() < 1e-3), "{rects:?}");
        // None fits: the » alone.
        let (rects, more) = title_rects(&titles, bar(40.0));
        assert_eq!((rects.len(), more), (1, Some(0)));
    }

    #[test]
    fn a_window_emoji_takes_room_only_when_the_window_menu_can_draw_it() {
        let menu = Menu::new("Windows").item("Garden notes for next spring", "go");
        let width = |menu: &Menu| popup_size(menu, 1.5, 0.0).0;
        let plain = width(&menu);
        let absent = SharedString::from("\u{10ffff}");
        crate::window_emoji::wait_for_mark(&absent, 1.5);
        assert_eq!(width(&menu.clone().window_emoji(absent)), plain);
        if crate::window_emoji::kit_shapes()("🌱") == Some(true) {
            let seedling = SharedString::from("🌱");
            crate::window_emoji::wait_for_mark(&seedling, 1.5);
            assert_eq!(width(&menu.window_emoji(seedling)), plain + crate::window_emoji::ADVANCE);
        }
    }

    /// Every tabbed app's Move to Window ▸: the other windows by title in
    /// natural order, each its command; none, a greyed line.
    #[test]
    fn move_to_window_lists_the_others() {
        let m = Menu::move_to_window("Move to Window", [("Notes 10".to_owned(), "to:10".to_owned()), ("notes 2".to_owned(), "to:2".to_owned()), ("Build".to_owned(), "to:b".to_owned())]);
        assert_eq!(m.title, "Move to Window");
        let items: Vec<(String, String, bool)> = m
            .items
            .iter()
            .filter_map(|i| match i {
                MenuItem::Action(a) => Some((a.label.to_string(), a.command.to_string(), a.enabled)),
                _ => None,
            })
            .collect();
        assert_eq!(items, [("Build".into(), "to:b".into(), true), ("notes 2".into(), "to:2".into(), true), ("Notes 10".into(), "to:10".into(), true)]);
        let none = Menu::move_to_window("Move Group to Window", std::iter::empty());
        assert!(matches!(&none.items[..], [MenuItem::Action(a)] if a.label.to_string() == "No Other Windows" && !a.enabled));
    }

    /// Show on AirPlay ▸: each receiver paired with, its command the
    /// receiver's key (its id, or its name without one), then the way to
    /// pair another; none, a greyed line above it.
    #[test]
    fn airplay_lists_the_receivers_paired_with() {
        use olo_protocol::airplay::{Paired, menu_command};
        let said = |m: &Menu| -> Vec<(String, String, bool)> {
            m.items
                .iter()
                .filter_map(|i| match i {
                    MenuItem::Action(a) => Some((a.label.to_string(), a.command.to_string(), a.enabled)),
                    _ => None,
                })
                .collect()
        };
        let paired = [Paired { device_id: "AA:BB:CC:DD:EE:FF".into(), name: "Front Room".into() }, Paired { device_id: String::new(), name: "Den".into() }];
        let m = Menu::airplay("Show on AirPlay", &paired, "w:");
        assert_eq!(
            said(&m),
            [("Front Room".into(), "w:airplay-on:AA:BB:CC:DD:EE:FF".into(), true), ("Den".into(), "w:airplay-on:Den".into(), true), ("Pair a Receiver…".into(), "w:airplay-settings".into(), true)]
        );
        assert_eq!(menu_command(&said(&m)[0].1["w:".len()..]), Some(Some("AA:BB:CC:DD:EE:FF")));
        let none = said(&Menu::airplay("Play On", &[], ""));
        assert_eq!(none, [("No Receivers Paired".into(), "none".into(), false), ("Pair a Receiver…".into(), "airplay-settings".into(), true)]);
    }

    #[test]
    fn sorted_by_what_they_say_within_separators_and_down() {
        let m = Menu::new("Olo")
            .item("terminal", "t")
            .submenu(Menu::new("Games").item("Zork", "z").item("chess", "c"))
            .item("Item 10", "10")
            .item("Item 2", "2")
            .separator()
            .item("b", "b")
            .item("A", "a")
            .sorted();
        let said: Vec<&str> = m
            .items
            .iter()
            .map(|i| match i {
                MenuItem::Action(a) => a.label.as_str(),
                MenuItem::Submenu(s) => s.title.as_str(),
                MenuItem::Separator => "|",
            })
            .collect();
        assert_eq!(said, ["Games", "Item 2", "Item 10", "terminal", "|", "A", "b"]);
        let MenuItem::Submenu(games) = &m.items[0] else { panic!() };
        assert!(matches!(&games.items[..], [MenuItem::Action(a), MenuItem::Action(b)] if a.label == "chess" && b.label == "Zork"));
    }

    #[test]
    fn the_verb_is_the_menus() {
        let menu = Menu::new("Weather").item("Hide", "hide").submenu(
            Menu::new("Move")
                .item("Workspace 2", "ws:1")
                .item("Move to Workspace 3", "ws:2")
                .submenu(Menu::new("Move to Agent Screen").item("agent", "screen:agent"))
                .submenu(Menu::new("Another Window").item("Kache", "to:1")),
        );
        assert_eq!(review_groups(&menu), ["Move ▸ Move to Workspace 3: the verb is the menu’s, say “Workspace 3”", "Move ▸ Move to Agent Screen: the verb is the menu’s, say “Agent Screen”"]);
        // The verb itself, and the verb and how, are as they should be;
        // a bar's menu (or a popup itself) isn't a group named for a verb.
        let zoom = Menu::new("Weather").submenu(Menu::new("Zoom").item("Zoom", "zoom").item("Zoom Vertically", "zoom-v").item("Back to Its Own Size", "restore"));
        assert!(review_groups(&zoom).is_empty());
        assert!(review_groups(&Menu::new("Go").item("Go to Line…", "go-to-line")).is_empty());
    }

    #[test]
    fn separators_tidied() {
        let menu = Menu::new("M").separator().item("A", "a").separator().separator().item("B", "b").separator().tidied();
        let separators: Vec<bool> = menu.items.iter().map(|item| matches!(item, MenuItem::Separator)).collect();
        assert_eq!(separators, [false, true, false]);
    }
}
