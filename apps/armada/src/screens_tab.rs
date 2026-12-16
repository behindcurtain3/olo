//! The Agent Screens tab: the host's real screens (`screens_host.rs`), listed as the host
//! tells of them and shown by the pane Agent Screens and Olo Rex Client show a screen
//! with (`olo_screen_pane::ScreenPane`: live, with Take Control; its history; its stats).
//!
//! Where the host has no Olo for screens yet the tab says so and sets it up (the helper's
//! `screen install`: Olo's release under the account, some 600 MB to fetch), saying each
//! step as it goes; where the host lacks what a screen needs to draw, it says what, in
//! the helper's own words.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use olo_rex_link::screen_wire::{FollowEvent, HostScreen, HostScreenState, HostScreenStatus};
use olo_screen_pane::{HostProtocolCache, PaneCapabilities, PasswordsMode, Remedy, ScreenId, ScreenInfo, ScreenPane, ScreenState, StreamOpener as _, StreamScreenSource, Tab};

use olo_kit::Point;

use super::*;
use crate::screens_host::{ArmadaScreens, HelperSays};

/// Where the app stands with the helper on the host.
#[derive(Default)]
enum Helper {
    #[default]
    NotAsked,
    Putting,
    Ready(HelperSays),
    Failed(String),
}

/// Olo being put on the host for its screens: the step it is at, in words, how far along
/// that step is where the host says, and what went wrong on the way.
struct Install {
    doing: String,
    fraction: Option<f32>,
    /// What the host said last that is no step of its own (Chrome's fetch says its own).
    detail: String,
    errors: Vec<String>,
    /// Running screens that held the install (`"held": [...]`), if any.
    held: Vec<String>,
    stop: Arc<AtomicBool>,
    /// What moves the bar of a step whose end isn't known, and where it is.
    tick: Option<olo_kit::TimerId>,
    phase: f32,
}

impl Install {
    /// A line of the helper's `screen install`: a step and how far along it is
    /// (`{"doing": …, "fraction": …}`), something that failed (`{"error": …}`), screens
    /// holding it (`{"held": […]}`), the release put (`{"installed": …}`), or a line of
    /// a program it runs.
    fn said(&mut self, line: &str) {
        let Ok(said) = serde_json::from_str::<serde_json::Value>(line) else {
            self.detail = line.chars().filter(|c| !c.is_control()).take(120).collect();
            return;
        };
        if let Some(arr) = said.get("held").and_then(|v| v.as_array()) {
            let names: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
            if !names.is_empty() {
                self.held = names;
            }
        }
        if let Some(doing) = said.get("doing").and_then(|v| v.as_str()) {
            let step = match doing {
                "downloading" => olo_kit::words::tr("Fetching Olo’s release"),
                "unpacking" => olo_kit::words::tr("Unpacking it"),
                "installing" => olo_kit::words::tr("Putting it under the account"),
                "chrome" => olo_kit::words::tr("Fetching Chrome"),
                "emoji font" => olo_kit::words::tr("Fetching a font with emoji"),
                // (A newer helper's own step, in its words.)
                other => other,
            };
            if self.doing != step {
                self.detail.clear();
            }
            self.doing = step.to_owned();
            self.fraction = said.get("fraction").and_then(|v| v.as_f64()).map(|f| f as f32);
        } else if let Some(error) = said.get("error").and_then(|v| v.as_str()) {
            self.errors.push(error.to_owned());
        } else if let Some(version) = said.get("installed").and_then(|v| v.as_str())
            && self.held.is_empty()
        {
            self.doing = olo_kit::tr!("Olo {} is on the host", version);
            self.fraction = Some(1.0);
            self.detail.clear();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SavedScreen {
    id: String,
    preview: bool,
}

pub struct ScreensPane {
    restore_screen: Option<(String, Option<String>, SavedScreen)>,
    /// The host all of this is of (its id among the app's hosts).
    host: Option<String>,
    helper: Helper,
    opener: Option<Arc<ArmadaScreens>>,
    /// What the host says of its Olo for screens; none until it has said.
    status: Option<HostScreenStatus>,
    /// The account's screens, as the host tells of them.
    account: Vec<HostScreen>,
    /// The daemon lists these account screens as running in an owner's run.
    replaced_account: BTreeSet<String>,
    /// The project's screens before the tab's filters, by their qualified IDs.
    project_screens: BTreeMap<String, HostScreen>,
    /// What the list shows: the chosen project's agents' screens (each in its sandbox, as
    /// the daemon lists them), then those in no project (the account's own, and an older
    /// daemon's agents', which name none), each part in the list's order.
    screens: Vec<HostScreen>,
    /// The list's rows, of `screens` and the two lines that are none of them.
    rows: Vec<ScreenRow>,
    /// How many of the host's screens are other projects' agents': counted, never listed.
    elsewhere: usize,
    list: ListModel,
    /// The screens selected, by name, in the list's order, with where a ⇧ range starts and
    /// where the keyboard is: kept by name as screens come and go, and for each project
    /// while another is shown ([`ScreensKept`]).
    picked: Vec<String>,
    anchor: Option<String>,
    cursor: Option<String>,
    /// The selection before the list's last change, for a heading's row right-clicked,
    /// which the list selects as it does any row (and that moves to the screen beside it).
    before: (Vec<String>, Option<String>, Option<String>),
    /// The first screen listed is selected once there is one: at first, and in a project
    /// chosen for the first time. (Not after the person has selected none: every word of
    /// an agent's screen lists them again.)
    pick_first: bool,
    pane: Option<Child<ScreenPane>>,
    /// The screen the pane shows: its name, and when it was started; and its source.
    shown: Option<(String, Option<u64>)>,
    shown_source: Option<Arc<StreamScreenSource>>,
    /// What the host's helper can do, one answer for all its screens (the account's and
    /// the agents'), renewed whenever that may have changed: the helper put, the set-up
    /// ended, Olo put there by anyone, the host connected to again; and asked again by a
    /// screen before an action is refused for want of it. (Each screen kept what the app
    /// knew as it was shown: one shown before the set-up was refused its Stop for good.)
    caps: Arc<HostProtocolCache>,
    install: Option<Install>,
    failed: Option<String>,
    /// Running screens that held the last `screen install` attempt (cleared when resolved).
    held_by: Vec<String>,
    /// What is being asked of the host just now ("Starting…").
    busy: Option<String>,
    /// A screen to select once the host has told of it (one chosen on the Fleet).
    want: Option<String>,
    /// A tree selection can reveal one screen through the tab's filter.
    revealed: Option<String>,
    open_live: Option<(ScreenTarget, bool)>,
    /// Show the chosen screen in place of the list when the tab fits only one.
    compact_screen_open: bool,
    pub(crate) compact_back_in_section: bool,
    after_helper: Option<(ScreenAction, ScreenTargets)>,
    /// The host's telling being followed, and which one it is (an earlier one's last
    /// words are not this one's).
    following: Option<Arc<crate::screens_host::Following>>,
    telling: u64,
    /// Each agent's screens as the helper in its sandbox tells of them, through the
    /// daemon's relay (its last use, what was done on it, who has control, as the
    /// account's are told): followed while the daemon lists screens of that agent's run
    /// (the key), and what was told kept by each screen's `NAME@RUN`. Without it the
    /// pane took an agent's screen to have done nothing, and every Stop was refused.
    agent_follows: BTreeMap<String, Arc<crate::screens_host::Following>>,
    agent_told: BTreeMap<String, HostScreen>,
    /// Shared search field over screen names and assigned agents (request 136).
    search: Child<olo_kit::search::SearchField>,
    /// Active search query text (kept across reload; reset on project switch).
    query: String,
    /// Whether stopped screens are shown in the list (default false; kept per person across
    /// project switches and restarts, separate from the sidebar's Show Stopped).
    show_stopped: bool,
    /// A screen that was chosen and then stopped while shown: stays visible until another
    /// screen is chosen or the project changes.
    kept_stopped: Option<String>,
    /// Total screens in scope (project + account) before stopped-hiding and search.
    total_screens: usize,
    /// Total running screens in scope (for the header count).
    running_total: usize,
    /// Stopped screens currently hidden because `show_stopped` is false.
    hidden_stopped: usize,
    /// Total stopped screens in scope (for the Filter menu count).
    stopped_total: usize,
}

impl Drop for ScreensPane {
    fn drop(&mut self) {
        if let Some(following) = &self.following {
            following.stop();
        }
        for following in self.agent_follows.values() {
            following.stop();
        }
    }
}

impl ScreensPane {
    pub(crate) fn new(saved: Option<&SavedWindowState>, cx: &mut Cx<ArmadaApp>) -> Self {
        let query = saved.map(|s| s.screens_query.clone()).unwrap_or_default();
        let search = olo_kit::search::search_field(cx, "Filter…");
        search.update(cx, |s, cx| s.set_text(query.clone(), cx));
        cx.subscribe(&search, |app: &mut ArmadaApp, ev: &olo_kit::search::SearchEvent, cx| {
            if let olo_kit::search::SearchEvent::Changed = ev {
                app.message(Msg::Screens(ScreensMsg::Searched), cx);
            }
        });
        ScreensPane {
            restore_screen: saved.and_then(|s| Some((s.host_id.clone()?, s.tree_id.clone(), s.screen.clone()?))),
            host: None,
            helper: Helper::NotAsked,
            opener: None,
            status: None,
            account: Vec::new(),
            replaced_account: BTreeSet::new(),
            project_screens: BTreeMap::new(),
            screens: Vec::new(),
            rows: Vec::new(),
            elsewhere: 0,
            list: ListModel::new(true),
            picked: Vec::new(),
            anchor: None,
            cursor: None,
            before: (Vec::new(), None, None),
            pick_first: true,
            pane: None,
            shown: None,
            shown_source: None,
            caps: Arc::new(HostProtocolCache::new()),
            install: None,
            failed: None,
            held_by: Vec::new(),
            busy: None,
            want: None,
            revealed: None,
            open_live: None,
            compact_screen_open: false,
            compact_back_in_section: false,
            after_helper: None,
            following: None,
            telling: 0,
            agent_follows: BTreeMap::new(),
            agent_told: BTreeMap::new(),
            search,
            query,
            show_stopped: saved.is_some_and(|s| s.screens_show_stopped),
            kept_stopped: None,
            total_screens: 0,
            running_total: 0,
            hidden_stopped: 0,
            stopped_total: 0,
        }
    }

    /// Reset host-specific state when switching hosts while preserving the person's
    /// `search` view and `show_stopped` preference.
    fn reset_for_host(&mut self, host_id: String, cx: &mut Cx<ArmadaApp>) {
        if let Some(f) = self.following.take() {
            f.stop();
        }
        for f in std::mem::take(&mut self.agent_follows).into_values() {
            f.stop();
        }
        self.telling += 1;
        self.host = Some(host_id);
        self.helper = Helper::NotAsked;
        self.opener = None;
        self.status = None;
        self.account.clear();
        self.replaced_account.clear();
        self.project_screens.clear();
        self.screens.clear();
        self.rows.clear();
        self.elsewhere = 0;
        self.picked.clear();
        self.anchor = None;
        self.cursor = None;
        self.before = (Vec::new(), None, None);
        self.pick_first = true;
        self.pane = None;
        self.shown = None;
        self.shown_source = None;
        self.caps = Arc::new(HostProtocolCache::new());
        if let Some(tick) = self.install.take().and_then(|i| i.tick) {
            cx.cancel(tick);
        }
        self.failed = None;
        self.busy = None;
        self.want = None;
        self.clear_tree_open();
        self.agent_told.clear();
        self.kept_stopped = None;
        self.total_screens = 0;
        self.running_total = 0;
        self.hidden_stopped = 0;
        self.stopped_total = 0;
    }

    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn show_stopped(&self) -> bool {
        self.show_stopped
    }

    pub(crate) fn has_any_screens(&self) -> bool {
        self.total_screens > 0
    }

    pub(crate) fn focus_search(&self, cx: &mut olo_kit::WindowCx) {
        self.search.update(cx, |s, cx| s.focus(cx));
    }

    pub(crate) fn search_focused(&self, cx: &olo_kit::WindowCx) -> bool {
        self.search.read(cx).is_focused(cx)
    }

    /// The Agent Screens tab's `SearchField` child, for Edit ▸ Copy/Paste/Select All.
    pub(crate) fn search_view(&self) -> &Child<olo_kit::search::SearchField> {
        &self.search
    }

    #[cfg(test)]
    pub(crate) fn selected_count(&self) -> usize {
        self.picked.len()
    }

    /// A project switch clears the screens search text and any kept-stopped screen while
    /// preserving the person's `show_stopped` preference.
    pub(crate) fn project_changed(&mut self, cx: &mut Cx<ArmadaApp>) {
        self.query.clear();
        self.search.update(cx, |s, cx| s.set_text("", cx));
        self.kept_stopped = None;
        self.clear_tree_open();
    }

    fn clear_tree_open(&mut self) {
        if self.want.is_some() && self.want == self.revealed {
            self.want = None;
        }
        self.revealed = None;
        self.open_live = None;
        self.compact_screen_open = false;
        self.after_helper = None;
    }

    fn account_screen_in_scope(&self, screen: &HostScreen) -> bool {
        screen.state == HostScreenState::Running || !self.replaced_account.contains(&screen.name)
    }

    pub(crate) fn project_screen(&self, id: &str) -> Option<&HostScreen> {
        self.project_screens.get(id)
    }

    #[cfg(test)]
    pub(crate) fn seed_ready_for_test(&mut self, account: Vec<HostScreen>) {
        self.helper = Helper::Ready(HelperSays::default());
        self.status = Some(HostScreenStatus { installed: Some("0.1.0".into()), ..Default::default() });
        self.account = account;
    }
}

#[derive(Clone)]
pub(crate) enum ScreensMsg {
    /// The helper was put on the host (or not), and what it can do.
    HelperPut(std::sync::Weak<ArmadaScreens>, Result<HelperSays, String>),
    Told(String, u64, Box<FollowEvent>),
    TellingEnded(String, u64),
    /// What the helper in an agent's sandbox told of its screens: the host, the run.
    AgentTold(std::sync::Weak<crate::screens_host::Following>, String, Box<FollowEvent>),
    Selected,
    OpenRow(usize),
    ShowList,
    SetUp,
    /// Update an already-installed Agent Screens bundle to match the daemon's release (`--tag X --no-chrome`,
    /// never `--under-screens`).
    Update,
    SetUpSaid(String, String),
    SetUpEnded(String, Result<(), String>),
    SetUpTick,
    StopSetUp,
    TryAgain,
    New,
    /// A row's menu asked for: the row, and where.
    Context(usize, Point<Pixels>),
    /// Every screen listed selected (Edit ▸ Select All).
    SelectAll,
    /// The screens selected that run stopped; those stopped deleted, once asked.
    Stop,
    Delete,
    OnTargets(ScreenAction, ScreenTargets),
    /// What became of each screen a command was asked of (by the name it is shown by),
    /// and those it was refused before anything was asked, and why.
    Acted(Act, Vec<(String, Result<(), String>)>, Vec<(String, String)>),
    /// New Screen's screen started, or why not.
    Started(Result<(), String>),
    NameTyped,
    /// Screens search field changed by typing or clear.
    Searched,
    /// Screens search text set from the Filter menu or Clear Filter button.
    Filtered(String),
    /// Toggle whether stopped screens are shown in the list.
    ShowStopped(bool),
}

/// What is done to the screens selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Stop,
    Delete,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ScreenAction {
    Stop,
    Delete,
    TakeControl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScreenTarget {
    id: String,
    started: Option<u64>,
    last_used: Option<u64>,
    pub(crate) shown: String,
}

impl From<&HostScreen> for ScreenTarget {
    fn from(screen: &HostScreen) -> Self {
        Self { id: screen.name.clone(), started: screen.started, last_used: screen.last_used, shown: screen.title.clone().unwrap_or_else(|| screen.name.clone()) }
    }
}

fn screen_actions<'a>(screens: &[&'a HostScreen]) -> (Vec<&'a HostScreen>, Vec<&'a HostScreen>, Vec<&'a HostScreen>) {
    let (mut stop, mut held, mut delete) = (Vec::new(), Vec::new(), Vec::new());
    for &screen in screens {
        match (screen.state, screen.controlled) {
            (HostScreenState::Running, false) => stop.push(screen),
            (HostScreenState::Running, true) => held.push(screen),
            _ => delete.push(screen),
        }
    }
    (stop, held, delete)
}

pub(crate) fn paint_tree_screen(screen: &HostScreen, depth: usize, owner: Option<&str>, cell: &mut Cell, g: &mut Painter) {
    let p = theme::palette();
    let b = cell.bounds;
    let mark = b.left() + px(m::CELL_INSET + depth as f32 * 14.0);
    let guide = style::c(olo_theme::mix(p.document_background, p.document_text, 0.22));
    style::vline(g, mark - px(7.0), b.top(), b.bottom(), guide);

    let y = b.top() + px(13.0);
    let (l, r, t, bottom) = (mark, mark + px(14.0), y - px(5.0), y + px(4.0));
    let ink = if cell.selected { cell.text_color } else { style::neutral_bar(&p) };
    style::hline(g, l, r, t, ink);
    style::hline_above(g, l, r, bottom, ink);
    style::vline(g, l, t, bottom, ink);
    style::vline_left_of(g, r, t, bottom, ink);
    style::vline(g, l + px(7.0), bottom, bottom + px(2.0), ink);
    style::hline(g, l + px(4.0), r - px(4.0), bottom + px(2.0), ink);

    let stopped = crate::sidebar_filter::screen_is_stopped(screen);
    let state = olo_kit::words::tr(if stopped { "stopped" } else { "running" });
    let detail = if screen.width > 0 && screen.height > 0 { format!("{} · {state}", olo_kit::tr!("{} × {}", screen.width, screen.height)) } else { state.to_owned() };
    let title = screen.title.as_deref().unwrap_or(&screen.name);
    let text = mark + px(14.0 + m::TIGHT);
    let available = (b.right() - px(m::CELL_INSET) - text).max(px(1.0));
    let secondary = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
    style::label_fit(g, text, y, style::Align::Left, title.to_owned(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), if stopped { secondary } else { cell.text_color }, available);
    style::label_fit(g, text, b.top() + px(28.0), style::Align::Left, detail.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), secondary, available);
    cell.say(format!("{title} · {detail} · {}", owner.unwrap_or_default()));
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScreenTargets {
    host: Option<String>,
    tree: Option<String>,
    pub(crate) screens: Vec<ScreenTarget>,
}

/// A row of the screens' list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScreenRow {
    /// `screens[.0]`.
    Screen(usize),
    /// The project has no screen of its own, said over those in no project.
    NoneHere,
    /// The heading over the screens in no project.
    Apart,
}

/// What the tab keeps of a project while another is shown: the screens selected there,
/// as [`ScreensPane`] keeps them.
pub(crate) struct ScreensKept {
    picked: Vec<String>,
    anchor: Option<String>,
    cursor: Option<String>,
    pick_first: bool,
}

impl Default for ScreensKept {
    fn default() -> Self {
        ScreensKept { picked: Vec::new(), anchor: None, cursor: None, pick_first: true }
    }
}

/// The command of a menu's item on the screens selected.
fn screens_command(command: &str) -> Option<ScreenAction> {
    match command {
        "screens.stop" => Some(ScreenAction::Stop),
        "screens.delete" => Some(ScreenAction::Delete),
        "screens.take-control" => Some(ScreenAction::TakeControl),
        _ => None,
    }
}

impl ScreensPane {
    /// The tab's main control: the screens' list.
    pub(crate) fn main_list(&self) -> &ListModel {
        &self.list
    }

    /// The screen selected in the list, by name: one alone (several are said in the
    /// screen's place, none of them shown).
    pub fn selected_name(&self) -> Option<String> {
        match self.picked.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// Whether the list has any screen.
    pub(crate) fn lists_any(&self) -> bool {
        !self.screens.is_empty()
    }

    /// The screens selected, as listed.
    fn picked_screens(&self) -> Vec<&HostScreen> {
        self.picked.iter().filter_map(|name| self.screens.iter().find(|s| s.name == *name)).collect()
    }

    /// The row of screen `name`, where it is listed.
    fn row_of(&self, name: &str) -> Option<usize> {
        self.rows.iter().position(|r| matches!(r, ScreenRow::Screen(i) if self.screens[*i].name == name))
    }

    /// The name of the screen in row `row`: none for a row that is no screen.
    fn name_at(&self, row: usize) -> Option<&str> {
        match self.rows.get(row) {
            Some(ScreenRow::Screen(i)) => Some(self.screens[*i].name.as_str()),
            _ => None,
        }
    }

    /// The list's selection as the screens picked are: their rows, where a ⇧ range starts
    /// and where the keyboard is.
    fn mark_selection(&self) {
        let rows: BTreeSet<usize> = self.picked.iter().filter_map(|name| self.row_of(name)).collect();
        let first = rows.first().copied();
        let anchor = self.anchor.as_deref().and_then(|name| self.row_of(name)).or(first);
        let cursor = self.cursor.as_deref().and_then(|name| self.row_of(name)).filter(|c| rows.contains(c)).or(first);
        let mut state = self.list.state_mut();
        if state.selected != rows {
            state.selected = rows;
        }
        if (state.anchor, state.cursor) != (anchor, cursor) {
            (state.anchor, state.cursor) = (anchor, cursor);
        }
    }

    /// The list's selection, as the person left it, taken as the screens picked. The two
    /// rows that are no screen are never selected: a press on one is taken, and the
    /// keyboard landing on one goes on past it the way it was going (back, at the end).
    fn take_selection(&mut self) {
        let was = self.cursor.as_deref().and_then(|name| self.row_of(name));
        {
            let mut state = self.list.state_mut();
            if let Some(at) = state.cursor.filter(|c| self.name_at(*c).is_none()) {
                let screen = |r: &usize| self.name_at(*r).is_some();
                let (after, before) = ((at + 1..self.rows.len()).find(screen), (0..at).rev().find(screen));
                let on = if was.is_none_or(|w| w < at) { after.or(before) } else { before.or(after) };
                match on {
                    Some(to) => {
                        let extend = state.selected.len() > 1;
                        state.move_to(to, extend);
                    }
                    None => {
                        state.selected.clear();
                        state.cursor = None;
                    }
                }
            }
        }
        let state = self.list.state();
        let picked = state.selected.iter().filter_map(|r| self.name_at(*r).map(str::to_owned)).collect();
        let name = |row: Option<usize>| row.and_then(|r| self.name_at(r)).map(str::to_owned);
        let (anchor, cursor) = (name(state.anchor), name(state.cursor));
        drop(state);
        self.before = (std::mem::replace(&mut self.picked, picked), std::mem::replace(&mut self.anchor, anchor), std::mem::replace(&mut self.cursor, cursor));
        self.mark_selection();
    }

    /// The selection as it was before the list's last change.
    fn put_back_selection(&mut self) {
        (self.picked, self.anchor, self.cursor) = std::mem::take(&mut self.before);
        self.mark_selection();
    }

    /// Screen `name` alone selected.
    fn pick(&mut self, name: &str) {
        self.picked = vec![name.to_owned()];
        (self.anchor, self.cursor) = (Some(name.to_owned()), Some(name.to_owned()));
        self.mark_selection();
    }

    /// What is kept of the project shown as another is chosen.
    pub(crate) fn keep(&mut self) -> ScreensKept {
        ScreensKept { picked: std::mem::take(&mut self.picked), anchor: self.anchor.take(), cursor: self.cursor.take(), pick_first: std::mem::replace(&mut self.pick_first, true) }
    }

    /// The project chosen's own, as it was left (or as one never shown is), listed next.
    pub(crate) fn restore(&mut self, kept: ScreensKept) {
        (self.picked, self.anchor, self.cursor, self.pick_first) = (kept.picked, kept.anchor, kept.cursor, kept.pick_first);
    }

    /// The screen this window controls (Take Control in its own pane), by its name: of the
    /// screens the host says are controlled, the one "you" control. Another may be
    /// controlled by someone else, in another app or on the host.
    fn mine(&self, cx: &olo_kit::WindowCx) -> Option<String> {
        let (name, _) = self.shown.as_ref()?;
        self.pane.as_ref()?.read(cx).controlling().then(|| name.clone())
    }

    /// The screens selected that each command acts on: those running that nobody has
    /// taken over (one a person controls the host refuses to stop: `olo-screen stop`),
    /// those a person controls, and those stopped (only a stopped screen is deleted).
    fn fits(&self) -> (Vec<&HostScreen>, Vec<&HostScreen>, Vec<&HostScreen>) {
        screen_actions(&self.picked_screens())
    }

    /// The host was connected to again: what was asked over the old connection is asked
    /// again over the new one (the helper, its telling, the pane's streams).
    pub fn reconnected(&mut self) {
        if let Some(following) = self.following.take() {
            following.stop();
        }
        for following in std::mem::take(&mut self.agent_follows).into_values() {
            following.stop();
        }
        self.agent_told.clear();
        self.clear_tree_open();
        self.telling += 1;
        self.helper = Helper::NotAsked;
        self.opener = None;
        self.shown = None;
        self.shown_source = None;
        self.failed = None;
        self.held_by.clear();
        self.busy = None;
    }

    pub(crate) fn held_by(&self) -> &[String] {
        &self.held_by
    }

    /// The screen `name` is the one selected: now, or once the host has told of it (never
    /// one of another project's).
    pub fn select_named(&mut self, name: &str) {
        match self.row_of(name) {
            Some(_) => self.pick(name),
            None => self.want = Some(name.to_owned()),
        }
    }
}

impl ArmadaApp {
    pub(crate) fn saved_screen(&self) -> Option<SavedScreen> {
        let pane = &self.screens_pane;
        if pane.host.is_none() || pane.host != self.connected_host_id || pane.host != self.config.active_host_id {
            return None;
        }
        Some(SavedScreen { id: pane.selected_name()?, preview: pane.compact_screen_open })
    }

    /// The host's screens are asked for, once a host: the helper put there, then its
    /// telling followed. Called when the tab shows, and when a host is connected to.
    pub(crate) fn screens_begin(&mut self, cx: &mut Cx<Self>) {
        let (Some(conn), Some(host_id)) = (self.conn.clone(), self.connected_host_id.clone()) else { return };
        if self.screens_pane.host.as_deref() != Some(host_id.as_str()) {
            // (Another host's: its telling stopped, and a count no earlier telling had.)
            self.screens_pane.reset_for_host(host_id.clone(), cx);
        }
        if !matches!(self.screens_pane.helper, Helper::NotAsked) {
            return;
        }
        self.screens_pane.helper = Helper::Putting;
        let shell = conn.shell();
        let opener = Arc::new(ArmadaScreens::new(shell.clone()));
        let from = Arc::downgrade(&opener);
        self.screens_pane.opener = Some(opener.clone());
        cx.work(
            move || {
                crate::screens_host::put_helper(&shell)?;
                crate::screens_host::protocol(&opener)
            },
            move |put| Msg::Screens(ScreensMsg::HelperPut(from.clone(), put)),
        );
    }

    /// The host's telling of its screens, followed on a thread of its own until it ends
    /// or is stopped (a telling before it is stopped first: one at a time).
    fn screens_follow(&mut self, cx: &mut Cx<Self>) {
        let (Some(conn), Some(host_id)) = (self.conn.clone(), self.screens_pane.host.clone()) else { return };
        if let Some(before) = self.screens_pane.following.take() {
            before.stop();
        }
        self.screens_pane.telling += 1;
        let telling = self.screens_pane.telling;
        let following = Arc::new(crate::screens_host::Following::default());
        self.screens_pane.following = Some(following.clone());
        let shell = conn.shell();
        let messenger = cx.messenger();
        let spawned = std::thread::Builder::new().name("armada-screens-follow".into()).spawn(move || {
            let tell = messenger.clone();
            let of = host_id.clone();
            crate::screens_host::follow(&shell, &following, None, move |event| {
                tell.send(Msg::Screens(ScreensMsg::Told(of.clone(), telling, Box::new(event))));
                true
            });
            let _ = messenger.send(Msg::Screens(ScreensMsg::TellingEnded(host_id, telling)));
        });
        if let Err(e) = spawned {
            self.screens_pane.following = None;
            self.screens_pane.helper = Helper::Failed(olo_kit::tr!("No thread to follow the host’s screens: {}", e));
        }
    }

    /// What the host's helper can do, asked again (on a worker): its answer comes back as
    /// `HelperPut`, into the host's one answer and the screen shown. Where the helper isn't
    /// there to ask (it couldn't be put, or the host was connected to again), it is put
    /// and asked from the start; while it is being put, that answer is awaited.
    fn screens_ask_again(&mut self, cx: &mut Cx<Self>) {
        match (&self.screens_pane.helper, self.screens_pane.opener.clone()) {
            (Helper::Ready(_), Some(opener)) => {
                let from = Arc::downgrade(&opener);
                cx.work(move || crate::screens_host::protocol(&opener), move |says| Msg::Screens(ScreensMsg::HelperPut(from.clone(), says)));
            }
            (Helper::Putting, ..) => {}
            _ => {
                self.screens_pane.helper = Helper::NotAsked;
                self.screens_begin(cx);
            }
        }
    }

    /// Each agent's screens followed in its sandbox while the daemon lists any of its run's
    /// (one telling a run, through the relay); a run no longer listed is let go of, and
    /// what it told with it. A telling that ends isn't asked again till its run comes back
    /// or the host is connected to again: never asked again and again while it fails.
    fn screens_follow_agents(&mut self, cx: &mut Cx<Self>) {
        let (Some(conn), Some(_)) = (self.conn.clone(), &self.screens_pane.host) else { return };
        if !matches!(self.screens_pane.helper, Helper::Ready(_)) {
            return;
        }
        let runs: BTreeSet<String> = self.screens.iter().filter(|s| s.runtime.is_some()).filter_map(|s| crate::screens_host::agent_screen(&s.screen_id).map(|(_, run)| run.to_owned())).collect();
        let pane = &mut self.screens_pane;
        pane.agent_follows.retain(|run, following| {
            let listed = runs.contains(run);
            if !listed {
                following.stop();
            }
            listed
        });
        pane.agent_told.retain(|id, _| crate::screens_host::agent_screen(id).is_some_and(|(_, run)| runs.contains(run)));
        for run in runs {
            if pane.agent_follows.contains_key(&run) {
                continue;
            }
            let following = Arc::new(crate::screens_host::Following::default());
            let (shell, messenger, of, run_of) = (conn.shell(), cx.messenger(), Arc::downgrade(&following), run.clone());
            let held = following.clone();
            let spawned = std::thread::Builder::new().name("armada-agent-screens-follow".into()).spawn(move || {
                let told_of = run_of.clone();
                crate::screens_host::follow(&shell, &held, Some(&run_of), move |event| {
                    messenger.send(Msg::Screens(ScreensMsg::AgentTold(of.clone(), told_of.clone(), Box::new(event))));
                    true
                });
            });
            if spawned.is_ok() {
                pane.agent_follows.insert(run, following);
            }
        }
    }

    /// Whether the host's installed `olo-screen` keeps each agent's screens in its own folder
    /// (advertised as `"screens-state"` by `olo-rex-link screen --protocol`). True before the
    /// helper is ready so nothing flashes stale while connecting.
    fn host_screens_state(&self) -> bool {
        let Helper::Ready(says) = &self.screens_pane.helper else { return true };
        self.screens_pane.caps.get().unwrap_or_else(|| says.host.clone()).screens_state
    }

    fn screens_caps(&self) -> PaneCapabilities {
        let says = match &self.screens_pane.helper {
            Helper::Ready(says) => says.clone(),
            _ => HelperSays::default(),
        };
        // (The host's one answer, all of it: a screen may have asked it again since the
        // app did, and Take Control read from the app's own copy could disagree with what
        // Stop had just done.)
        let host = self.screens_pane.caps.get().unwrap_or(says.host);
        let can_control = host.control_lock;
        PaneCapabilities {
            can_move_windows: false,
            can_airplay: false,
            can_control,
            control_disabled_reason: (!can_control).then(|| Remedy::SetUpAgentScreens.say(&self.active_host_label(), olo_screen_pane::Refusal::TakeControl)),
            can_export_discontiguous: host.discontiguous_part,
            explicit_control_ack: host.control_ack,
            warning_status: host.warning_status,
            history_frame_error: host.history_frame_error,
            history_snapshot_done: host.history_snapshot_done,
            stop_expected_started: host.stop_expected_started,
            stop_expected: host.stop_expected,
            clear_expected: host.clear_expected,
            delete_expected: host.delete_expected,
            history_purge: host.history_purge,
            host_disconnected: self.conn.is_none(),
            show_location: true,
            on_this_computer: self.connection_host().is_some_and(crate::config::HostEntry::is_this_computer),
            passwords: PasswordsMode::Elsewhere { title: olo_kit::words::tr("Passwords Come from the Vault").into(), detail: crate::vault_tab::VaultReach::of(&self.vault).screens().into() },
        }
    }

    fn screen_info(&self, screen: &HostScreen) -> ScreenInfo {
        let host_id = self.screens_pane.host.clone().unwrap_or_default();
        ScreenInfo {
            id: ScreenId::host(host_id, self.active_host_label(), screen.name.clone()),
            title: screen.title.clone(),
            state: match screen.state {
                HostScreenState::Running => ScreenState::Running,
                HostScreenState::Stopped => ScreenState::Stopped,
                HostScreenState::Archived => ScreenState::Archived,
            },
            size: (screen.width > 0 && screen.height > 0).then_some((screen.width as i32, screen.height as i32)),
            scale: screen.scale,
            sound: screen.sound,
            started_ms: screen.started.map(|s| s.saturating_mul(1000)),
            last_used_ms: screen.last_used,
            disconnected_at_ms: None,
            actions: screen.actions,
            controlled: screen.controlled,
            owner: self.screens.iter().find(|s| s.screen_id == screen.name).and_then(|s| s.assigned_agent.clone()),
            capabilities: self.screens_caps(),
        }
    }

    /// The pane shows the screen selected: given its source when that is another screen
    /// (or the same started again), told what changed of it otherwise.
    fn screens_show_selected(&mut self, cx: &mut Cx<Self>) {
        let selected = self.screens_pane.selected_name().and_then(|name| self.screens_pane.screens.iter().find(|s| s.name == name).cloned());
        // (Fill Password…'s sheet types into the screen it was opened for: another selected in
        // its place, by a person or as the first's run ended, puts it away.)
        if self.screen_fill.as_ref().is_some_and(|(id, _)| selected.as_ref().is_none_or(|s| s.name != *id)) {
            self.close_fill_sheet();
        }
        let Some(opener) = self.screens_pane.opener.clone() else { return };
        // (No screen is shown before the host's helper is there and has said what it can
        // do: one shown meanwhile was given no capability at all, and kept none.)
        if !matches!(self.screens_pane.helper, Helper::Ready(_)) {
            return;
        }
        if self.screens_pane.pane.is_none() {
            let pane = cx.new_view(|cx| ScreenPane::new(Tab::Live, cx));
            self.screens_pane.pane = Some(pane);
        }
        let Some(pane) = &self.screens_pane.pane else { return };
        match selected {
            None => {
                if self.screens_pane.shown.take().is_some() {
                    self.screens_pane.shown_source = None;
                    pane.update(cx, |p, cx| p.set_source(None, cx));
                }
            }
            Some(screen) => {
                let info = self.screen_info(&screen);
                let key = (screen.name.clone(), screen.started);
                if self.screens_pane.shown.as_ref() != Some(&key) {
                    let source = Arc::new(StreamScreenSource::with_host_cache(info, opener, self.screens_pane.caps.clone()).with_remedy(Remedy::SetUpAgentScreens));
                    let shown: Arc<dyn olo_screen_pane::ScreenSource> = source.clone();
                    pane.update(cx, |p, cx| p.set_source(Some(shown), cx));
                    self.screens_pane.shown = Some(key);
                    self.screens_pane.shown_source = Some(source);
                } else {
                    pane.update(cx, |p, cx| p.update_info(info, cx));
                }
                if let Some((target, control)) = self.screens_pane.open_live.take()
                    && target.id == screen.name
                    && target.started == screen.started
                    && self.tab == MainTab::Screens
                {
                    pane.update(cx, |p, cx| {
                        p.set_tab(Tab::Live, cx);
                        if control && !screen.controlled {
                            p.request_control_when_ready(cx);
                        }
                    });
                }
            }
        }
    }

    /// `act` asked of each of `screens` (its name, and the name it is shown by), one after
    /// another on a worker, by the host's helper (an agent's in its sandbox): one refused
    /// doesn't stop the rest. What became of each is said once all are done, with those
    /// `refused` before anything was asked, and why.
    fn screens_act(&mut self, act: Act, screens: Vec<ScreenTarget>, refused: Vec<(String, String)>, cx: &mut Cx<Self>) {
        if screens.is_empty() {
            self.screens_message(ScreensMsg::Acted(act, Vec::new(), refused), cx);
            return;
        }
        let Some(opener) = self.screens_pane.opener.clone() else { return };
        let (doing, verb) = match act {
            Act::Stop => ("Stopping", "stop"),
            Act::Delete => ("Deleting", "delete"),
        };
        self.screens_pane.busy = Some(doing.to_owned());
        self.screens_pane.failed = None;
        cx.work(
            move || {
                screens
                    .into_iter()
                    .map(|screen| {
                        let mut args = vec![verb.to_owned(), screen.id];
                        if matches!(act, Act::Delete) {
                            args.extend(["--expected-started".into(), "0".into(), "--expected-last-used".into(), screen.last_used.unwrap_or(0).to_string()]);
                        }
                        let ran = match opener.run_command(&args, Arc::new(AtomicBool::new(false))) {
                            Ok(out) if out.success() => Ok(()),
                            Ok(out) => Err(out.error_words()),
                            Err(why) => Err(why),
                        };
                        (screen.shown, ran)
                    })
                    .collect::<Vec<_>>()
            },
            move |ran| Msg::Screens(ScreensMsg::Acted(act, ran, refused.clone())),
        );
        cx.invalidate();
    }

    fn host_can_purge_history(&mut self, cx: &mut Cx<Self>) -> bool {
        let caps = self.screens_caps();
        if caps.history_purge && caps.delete_expected {
            return true;
        }
        let words = Remedy::SetUpAgentScreens.say(&self.active_host_label(), olo_screen_pane::Refusal::Delete);
        self.say(words, true, cx);
        false
    }

    /// Delete the stopped screens that still match the confirmation.
    pub(crate) fn screens_delete(&mut self, targets: ScreenTargets, cx: &mut Cx<Self>) {
        if !self.screen_scope_matches(&targets) || !self.host_can_purge_history(cx) {
            return;
        }
        let (mut go, mut refused) = (Vec::new(), Vec::new());
        for target in targets.screens {
            match self.screen_in_scope(&target.id) {
                Some(s) if s.state != HostScreenState::Running && s.started == target.started => go.push(target),
                Some(_) => refused.push((target.shown, olo_kit::words::tr("it was started again").to_owned())),
                None if self.screens.iter().any(|s| s.screen_id == target.id && s.tree_id.is_some()) => refused.push((target.shown, olo_kit::words::tr("it is another project’s").to_owned())),
                None => refused.push((target.shown, olo_kit::words::tr("it is no longer on the host").to_owned())),
            }
        }
        self.screens_act(Act::Delete, go, refused, cx);
    }

    /// Screen `name` selected and shown, where it is listed here (the Fleet's).
    pub(crate) fn screens_select(&mut self, name: &str, cx: &mut Cx<Self>) {
        self.screens_pane.select_named(name);
        self.screens_show_selected(cx);
    }

    pub(crate) fn open_tree_screen(&mut self, id: &str, cx: &mut Cx<Self>) {
        if let Some(target) = self.screens_pane.project_screen(id).map(ScreenTarget::from) {
            self.open_screen_live(target, false, cx);
        }
    }

    fn open_screen_live(&mut self, target: ScreenTarget, control: bool, cx: &mut Cx<Self>) {
        if self.tab != MainTab::Screens {
            self.handle(Msg::SelectTab(MainTab::Screens.index()), cx);
        }
        self.side_pane.show_rest();
        self.screens_begin(cx);
        self.screens_pane.revealed = Some(target.id.clone());
        self.screens_pane.want = Some(target.id.clone());
        self.screens_pane.open_live = Some((target, control));
        self.screens_pane.compact_screen_open = true;
        self.screens_listed(cx);
    }

    pub(crate) fn screens_left(&mut self, cx: &mut Cx<Self>) {
        self.screens_pane.open_live = None;
        self.screens_pane.after_helper = None;
        if let Some(pane) = &self.screens_pane.pane {
            pane.update(cx, |p, cx| p.stop_controlling(cx));
        }
    }

    /// Whether the tab lists the host's screens (its helper there, and Olo on the host able
    /// to draw them).
    pub(crate) fn screens_ready(&self) -> bool {
        matches!(self.screens_pane.helper, Helper::Ready(_)) && self.screens_pane.status.as_ref().is_some_and(|s| s.installed.is_some() && s.not_set_up_reason.is_none())
    }

    /// The project shown, by its name.
    fn project_name(&self) -> Option<String> {
        let tree = self.active_tree.as_deref()?;
        Some(self.trees.iter().find(|t| t.tree_id == tree).map_or_else(|| tree.to_owned(), |t| t.name.clone()))
    }

    /// The commands on the screens selected, each saying how many of them it acts on, in
    /// a row's menu and the menu bar's Screen menu: Stop for those running (not one a
    /// person controls, which the host refuses to stop), Delete… for those stopped.
    pub(crate) fn screens_menu(&self, menu: Menu) -> Menu {
        self.screen_menu_for(menu, &self.screens_pane.picked_screens(), false)
    }

    fn screen_menu_for(&self, menu: Menu, picked: &[&HostScreen], from_tree: bool) -> Menu {
        let pane = &self.screens_pane;
        let (stop, _, delete) = screen_actions(picked);
        let n = picked.len();
        let starting = from_tree && self.conn.is_some() && matches!(pane.helper, Helper::NotAsked | Helper::Putting);
        let idle = pane.busy.is_none() && (matches!(pane.helper, Helper::Ready(_)) && pane.opener.is_some() || starting);
        let confirming = matches!(self.pending_confirm, Some(ConfirmAction::DeleteScreens { .. }));
        let can_control = n == 1 && stop.len() == 1 && (starting || self.screens_caps().can_control);
        menu.item(stop_label(stop.len(), n), "screens.stop")
            .enabled(idle && !stop.is_empty())
            .item(delete_label(delete.len(), n), "screens.delete")
            .enabled(idle && !confirming && !delete.is_empty())
            .separator()
            .item("Take Control…", "screens.take-control")
            .enabled(idle && can_control)
    }

    fn screen_targets(&self, screens: &[&HostScreen]) -> ScreenTargets {
        ScreenTargets { host: self.connected_host_id.clone(), tree: self.active_tree.clone(), screens: screens.iter().copied().map(ScreenTarget::from).collect() }
    }

    fn screen_scope_matches(&self, targets: &ScreenTargets) -> bool {
        self.connected_host_id == targets.host && self.active_tree == targets.tree
    }

    fn screen_in_scope(&self, id: &str) -> Option<&HostScreen> {
        let pane = &self.screens_pane;
        pane.project_screen(id).or_else(|| pane.screens.iter().chain(pane.account.iter().filter(|s| pane.account_screen_in_scope(s))).find(|s| s.name == id))
    }

    fn screen_context_menu(&self, picked: &[&HostScreen], from_tree: bool, at: Point<Pixels>, cx: &mut Cx<Self>) {
        let menu = self.screen_menu_for(Menu::new("Screen"), picked, from_tree);
        let targets = self.screen_targets(picked);
        let view = cx.view_ref();
        olo_kit::menu::context_menu(cx, menu, at, move |command, wcx| {
            if let Some(action) = screens_command(command) {
                view.send(wcx, Msg::Screens(ScreensMsg::OnTargets(action, targets.clone())));
            }
        });
    }

    pub(crate) fn tree_screen_context(&self, id: &str, at: Point<Pixels>, cx: &mut Cx<Self>) {
        if let Some(screen) = self.screens_pane.project_screen(id) {
            self.screen_context_menu(&[screen], true, at, cx);
        }
    }

    pub(crate) fn screens_menu_command(&mut self, command: &str, cx: &mut Cx<Self>) {
        if let Some(action) = screens_command(command) {
            self.screen_action_on_selection(action, cx);
        }
    }

    fn screen_action_on_selection(&mut self, action: ScreenAction, cx: &mut Cx<Self>) {
        let targets = self.screen_targets(&self.screens_pane.picked_screens());
        self.screen_action(action, targets, cx);
    }

    fn screen_action(&mut self, action: ScreenAction, targets: ScreenTargets, cx: &mut Cx<Self>) {
        if !self.screen_scope_matches(&targets) || self.screens_pane.busy.is_some() {
            return;
        }
        let found = targets.screens.iter().filter_map(|target| self.screen_in_scope(&target.id).filter(|s| s.started == target.started)).collect::<Vec<_>>();
        let (stop, held, delete) = screen_actions(&found);
        match action {
            ScreenAction::TakeControl => {
                if let [screen] = stop.as_slice()
                    && found.len() == 1
                    && targets.screens.len() == 1
                {
                    self.open_screen_live(ScreenTarget::from(*screen), true, cx);
                }
            }
            ScreenAction::Stop | ScreenAction::Delete => {
                let can_act = match action {
                    ScreenAction::Stop => !stop.is_empty(),
                    ScreenAction::Delete => !delete.is_empty() && !matches!(self.pending_confirm, Some(ConfirmAction::DeleteScreens { .. })),
                    ScreenAction::TakeControl => unreachable!(),
                };
                if !can_act {
                    return;
                }
                if !matches!(self.screens_pane.helper, Helper::Ready(_)) {
                    self.screens_begin(cx);
                    if matches!(self.screens_pane.helper, Helper::Putting) {
                        self.screens_pane.after_helper = Some((action, targets));
                    }
                    return;
                }
                if matches!(action, ScreenAction::Stop) {
                    let go = stop.into_iter().map(ScreenTarget::from).collect();
                    // Stop a selection without taking over any screen someone controls.
                    let held = held.into_iter().map(|s| (ScreenTarget::from(s).shown, controlled_said())).collect();
                    self.screens_act(Act::Stop, go, held, cx);
                } else {
                    let screens = delete.into_iter().map(ScreenTarget::from).collect();
                    if !self.host_can_purge_history(cx) {
                        return;
                    }
                    if self.tab != MainTab::Screens {
                        self.handle(Msg::SelectTab(MainTab::Screens.index()), cx);
                    }
                    self.sheet = InlineSheet::None;
                    self.pending_confirm = Some(ConfirmAction::DeleteScreens { targets: ScreenTargets { screens, ..targets } });
                    cx.invalidate();
                }
            }
        }
    }

    /// The list again: the project shown's agents' screens (an agent's, as the daemon lists
    /// it, named `NAME@RUN`: started in its sandbox, by it or for it), then, under a heading
    /// of their own, those in no project (the account's, and an older daemon's agents',
    /// which name none); another project's counted alone. Running first in each, then by
    /// name in natural order (screen-2 before screen-10). The selection stays on its
    /// screens where they are listed still, or goes to one asked for from elsewhere once
    /// it is listed here (one of another project's never is).
    pub(crate) fn screens_listed(&mut self, cx: &mut Cx<Self>) {
        self.screens_follow_agents(cx);
        let told = &self.screens_pane.agent_told;
        let tree = self.active_tree.as_deref();
        let as_listed = |s: &RemoteScreenInfo| {
            let told = told.get(&s.screen_id);
            HostScreen {
                name: s.screen_id.clone(),
                title: Some(s.name.clone()),
                state: if s.running { HostScreenState::Running } else { HostScreenState::Stopped },
                width: s.width,
                height: s.height,
                scale: f64::from(s.scale_pct.max(100)) / 100.0,
                sound: told.is_some_and(|t| t.sound),
                pid: None,
                started: (s.created_at > 0).then_some((s.created_at / 1000) as u64),
                last_used: told.and_then(|t| t.last_used),
                actions: told.and_then(|t| t.actions),
                controlled: told.is_some_and(|t| t.controlled),
                owner: told.and_then(|t| t.owner.clone()),
                started_by: told.and_then(|t| t.started_by.clone()),
            }
        };
        let (mut ours_all, mut none_all, mut elsewhere) = (Vec::new(), Vec::new(), 0);
        for s in self.screens.iter().filter(|s| s.runtime.is_some()) {
            match s.tree_id.as_deref() {
                None => none_all.push(as_listed(s)),
                Some(t) if Some(t) == tree => ours_all.push(as_listed(s)),
                Some(_) => elsewhere += 1,
            }
        }
        let pane = &mut self.screens_pane;
        // The account helper can see the stopped copy of a screen that runs in a
        // personal terminal. The daemon's complete list puts it under that terminal.
        // A bare ID still in the daemon's list names a distinct account screen.
        let account_ids: BTreeSet<_> = self.screens.iter().filter(|s| s.runtime.is_none()).map(|s| s.screen_id.as_str()).collect();
        pane.replaced_account = self
            .screens
            .iter()
            .filter(|s| s.running && s.tree_id.is_some() && s.runtime.is_some())
            .filter_map(|s| crate::screens_host::agent_screen(&s.screen_id).map(|(name, _)| name))
            .filter(|name| !account_ids.contains(name))
            .map(str::to_owned)
            .collect();
        none_all.extend(pane.account.iter().filter(|s| pane.account_screen_in_scope(s)).cloned());
        let order = |a: &HostScreen, b: &HostScreen| (a.state != HostScreenState::Running).cmp(&(b.state != HostScreenState::Running)).then_with(|| olo_kit_base::files::natural_cmp(&a.name, &b.name));
        ours_all.sort_by(order);
        none_all.sort_by(order);
        pane.project_screens = ours_all.iter().map(|s| (s.name.clone(), s.clone())).collect();
        // Wait for the helper's first snapshot too. The daemon's list alone
        // omits the account's screens. Reload never retakes control.
        if pane.status.is_some()
            && let Some((host, project, saved)) = pane.restore_screen.take()
            && pane.host.as_ref() == Some(&host)
            && self.connected_host_id.as_ref() == Some(&host)
            && project.as_deref() == tree
            && pane.want.is_none()
            && ours_all.iter().chain(&none_all).any(|s| s.name == saved.id)
        {
            pane.revealed = Some(saved.id.clone());
            pane.want = Some(saved.id);
            pane.compact_screen_open = saved.preview;
        }
        if pane.revealed.as_ref().is_some_and(|id| !ours_all.iter().chain(&none_all).any(|s| &s.name == id)) {
            pane.clear_tree_open();
        }

        let total_screens = ours_all.len() + none_all.len();
        let running_total = ours_all.iter().chain(&none_all).filter(|s| s.state == HostScreenState::Running).count();
        let stopped_total = ours_all.iter().chain(&none_all).filter(|s| crate::sidebar_filter::screen_is_stopped(s)).count();

        // A screen already chosen that stops while shown stays visible until another screen
        // is chosen or the project changes.
        if let [one] = pane.picked.as_slice() {
            if let Some(found) = ours_all.iter().chain(&none_all).find(|s| s.name == *one) {
                if crate::sidebar_filter::screen_is_stopped(found) {
                    pane.kept_stopped = Some(one.clone());
                } else if pane.kept_stopped.as_deref() == Some(one.as_str()) {
                    pane.kept_stopped = None;
                }
            } else {
                pane.kept_stopped = None;
            }
        } else if let Some(kept) = pane.kept_stopped.as_deref() {
            let still_stopped = ours_all.iter().chain(&none_all).any(|s| s.name == kept && crate::sidebar_filter::screen_is_stopped(s));
            if !still_stopped {
                pane.kept_stopped = None;
            }
        }

        let query = olo_kit::search::Query::parse(&pane.query, &[]);
        let query_active = !query.is_empty();
        let show_stopped = pane.show_stopped;
        let kept_stopped = pane.kept_stopped.clone();
        let assigned_by_id: HashMap<&str, &str> = self
            .screens
            .iter()
            .filter_map(|s| s.assigned_agent.as_deref().map(|a| (s.screen_id.as_str(), a)))
            .collect();

        let mut hidden_stopped = 0usize;
        let filter_group = |all: Vec<HostScreen>, hidden: &mut usize| -> Vec<HostScreen> {
            let mut out = Vec::with_capacity(all.len());
            for s in all {
                if pane.revealed.as_deref() == Some(s.name.as_str()) {
                    out.push(s);
                    continue;
                }
                let stopped = crate::sidebar_filter::screen_is_stopped(&s);
                let visible_by_state = show_stopped || !stopped || kept_stopped.as_deref() == Some(s.name.as_str());
                if !visible_by_state {
                    *hidden += 1;
                    continue;
                }
                if query_active {
                    let owner = assigned_by_id.get(s.name.as_str()).copied();
                    if !crate::sidebar_filter::screen_matches_query(&s, owner, &query) {
                        continue;
                    }
                }
                out.push(s);
            }
            out
        };
        let ours = filter_group(ours_all, &mut hidden_stopped);
        let none = filter_group(none_all, &mut hidden_stopped);

        let (mine, apart) = (ours.len(), none.len());
        let mut rows: Vec<ScreenRow> = (0..mine).map(ScreenRow::Screen).collect();
        if mine == 0 && apart > 0 && tree.is_some() && !query_active {
            rows.push(ScreenRow::NoneHere);
        }
        if apart > 0 {
            rows.push(ScreenRow::Apart);
            rows.extend((mine..mine + apart).map(ScreenRow::Screen));
        }
        pane.screens = ours.into_iter().chain(none).collect();
        pane.rows = rows;
        pane.elsewhere = elsewhere;
        pane.total_screens = total_screens;
        pane.running_total = running_total;
        pane.hidden_stopped = hidden_stopped;
        pane.stopped_total = stopped_total;
        // (Asked for from the Fleet or by New Screen: selected once it is listed here; one
        // of another project's never, and forgotten.)
        if let Some(want) = pane.want.clone() {
            if pane.row_of(&want).is_some() {
                pane.want = None;
                pane.pick(&want);
            } else if self.screens.iter().any(|s| s.screen_id == want && s.tree_id.as_deref().is_some_and(|t| Some(t) != tree)) {
                pane.want = None;
            }
        }
        let had = !pane.picked.is_empty();
        // (None listed, the host's doing: the first to come again is selected, as at first.)
        if pane.screens.is_empty() {
            pane.pick_first = true;
        }
        let listed: BTreeSet<String> = pane.screens.iter().map(|s| s.name.clone()).collect();
        pane.picked.retain(|name| listed.contains(name));
        if pane.picked.is_empty()
            && (had || pane.pick_first)
            && let Some(first) = pane.rows.iter().find_map(|r| if let ScreenRow::Screen(i) = r { Some(pane.screens[*i].name.clone()) } else { None })
        {
            pane.pick_first = false;
            pane.pick(&first);
        }
        pane.mark_selection();
        self.screens_show_selected(cx);
        cx.invalidate();
    }

    pub(crate) fn screens_message(&mut self, msg: ScreensMsg, cx: &mut Cx<Self>) {
        let of_this_host = |pane: &ScreensPane, host: &str| pane.host.as_deref() == Some(host);
        match msg {
            ScreensMsg::HelperPut(from, put) => {
                // The same host can have a new connection by the time the old
                // helper answers. Its failure would hide the live screens.
                if !self.screens_pane.opener.as_ref().is_some_and(|current| std::ptr::eq(from.as_ptr(), Arc::as_ptr(current))) {
                    return;
                }
                match put {
                    Ok(says) => {
                        // (Into the host's one answer, and the screen shown told in place:
                        // its streams and Take Control kept.)
                        self.screens_pane.caps.set_probed_caps(says.host.clone());
                        if let Some(source) = &self.screens_pane.shown_source {
                            source.set_probed_caps(says.host.clone());
                        }
                        self.screens_pane.helper = Helper::Ready(says);
                        self.screens_follow(cx);
                        self.screens_listed(cx);
                        if let Some((action, targets)) = self.screens_pane.after_helper.take() {
                            self.screen_action(action, targets, cx);
                        }
                    }
                    Err(why) => {
                        self.screens_pane.after_helper = None;
                        self.screens_pane.open_live = None;
                        self.screens_pane.helper = Helper::Failed(why);
                    }
                }
                cx.invalidate();
            }
            ScreensMsg::Told(host, telling, event) => {
                if !of_this_host(&self.screens_pane, &host) || telling != self.screens_pane.telling {
                    return;
                }
                let pane = &mut self.screens_pane;
                // (Olo put on the host or taken away, by the tab's set-up or anyone's: what
                // its helper can do follows it, so it is asked again. The set-up's own
                // end asks for itself.)
                let installed_before = pane.status.as_ref().map(|s| s.installed.clone());
                match *event {
                    FollowEvent::Snapshot { status, screens, .. } => {
                        pane.status = Some(status);
                        pane.account = screens.into_iter().filter(|s| s.state != HostScreenState::Archived).collect();
                    }
                    FollowEvent::Screen { screen } => {
                        pane.account.retain(|s| s.name != screen.name);
                        if screen.state != HostScreenState::Archived {
                            pane.account.push(*screen);
                        }
                    }
                    FollowEvent::LastUsed { name, last_used, actions } => {
                        if let Some(screen) = pane.account.iter_mut().find(|s| s.name == name) {
                            screen.last_used = Some(last_used);
                            if actions.is_some() {
                                screen.actions = actions;
                            }
                        }
                    }
                    FollowEvent::Gone { name } => pane.account.retain(|s| s.name != name),
                    FollowEvent::Status { status } => pane.status = Some(status),
                }
                let installed_now = pane.status.as_ref().map(|s| s.installed.clone());
                if installed_before.is_some() && installed_now != installed_before && pane.install.is_none() {
                    self.screens_ask_again(cx);
                }
                self.screens_listed(cx);
            }
            ScreensMsg::AgentTold(from, run, event) => {
                if !self.screens_pane.agent_follows.get(&run).is_some_and(|current| std::ptr::eq(from.as_ptr(), Arc::as_ptr(current))) {
                    return;
                }
                let told = &mut self.screens_pane.agent_told;
                let id = |name: &str| format!("{name}@{run}");
                match *event {
                    FollowEvent::Snapshot { screens, .. } => {
                        told.retain(|key, _| crate::screens_host::agent_screen(key).is_none_or(|(_, of)| of != run));
                        told.extend(screens.into_iter().filter(|s| s.state != HostScreenState::Archived).map(|s| (id(&s.name), s)));
                    }
                    FollowEvent::Screen { screen } => {
                        if screen.state == HostScreenState::Archived {
                            told.remove(&id(&screen.name));
                        } else {
                            told.insert(id(&screen.name), *screen);
                        }
                    }
                    FollowEvent::LastUsed { name, last_used, actions } => {
                        if let Some(screen) = told.get_mut(&id(&name)) {
                            screen.last_used = Some(last_used);
                            if actions.is_some() {
                                screen.actions = actions;
                            }
                        }
                    }
                    FollowEvent::Gone { name } => {
                        told.remove(&id(&name));
                    }
                    FollowEvent::Status { .. } => return,
                }
                self.screens_listed(cx);
            }
            ScreensMsg::TellingEnded(host, telling) => {
                if telling != self.screens_pane.telling {
                    return;
                }
                // (The connection went, and it is asked again once the host is connected to
                // again; or the helper there ended, which is said, with Try Again: never
                // asked again by itself, which would be asking for as long as it fails.)
                if of_this_host(&self.screens_pane, &host) && matches!(self.screens_pane.helper, Helper::Ready(_)) {
                    self.screens_pane.helper = if self.conn.is_some() { Helper::Failed(olo_kit::words::tr("The host stopped telling of its screens.").into()) } else { Helper::NotAsked };
                    cx.invalidate();
                }
            }
            ScreensMsg::OpenRow(row) => {
                if let Some(target) = self.screens_pane.name_at(row).and_then(|id| self.screen_in_scope(id)).map(ScreenTarget::from) {
                    self.open_screen_live(target, false, cx);
                }
            }
            ScreensMsg::ShowList => {
                self.screens_pane.compact_screen_open = false;
                self.screens_left(cx);
                self.screens_pane.main_list().focus(cx);
                cx.invalidate();
            }
            ScreensMsg::Selected => {
                let had_kept = self.screens_pane.kept_stopped.clone();
                self.screens_pane.take_selection();
                let moved = self.screens_pane.revealed.as_ref().is_some_and(|id| !matches!(self.screens_pane.picked.as_slice(), [one] if one == id));
                if moved {
                    self.screens_pane.clear_tree_open();
                }
                // If the person moved selection away from a kept stopped screen while Show
                // Stopped is off, drop the pin and rebuild the list so it hides cleanly.
                let next_kept = match self.screens_pane.picked.as_slice() {
                    [one] => self
                        .screens_pane
                        .screens
                        .iter()
                        .find(|s| s.name == *one && crate::sidebar_filter::screen_is_stopped(s))
                        .map(|_| one.clone()),
                    _ => None,
                };
                self.screens_pane.kept_stopped = next_kept;
                if moved || had_kept != self.screens_pane.kept_stopped && !self.screens_pane.show_stopped {
                    self.screens_listed(cx);
                } else {
                    self.screens_show_selected(cx);
                    cx.invalidate();
                }
            }
            ScreensMsg::Searched => {
                let text = self.screens_pane.search.read(cx).text(cx).to_owned();
                if self.screens_pane.query != text {
                    self.screens_pane.query = text;
                    self.screens_pane.clear_tree_open();
                    self.screens_listed(cx);
                }
            }
            ScreensMsg::Filtered(text) => {
                self.screens_pane.query = text.clone();
                self.screens_pane.clear_tree_open();
                self.screens_pane.search.update(cx, |s, cx| s.set_text(text, cx));
                self.screens_listed(cx);
            }
            ScreensMsg::ShowStopped(on) => {
                if self.screens_pane.show_stopped != on {
                    self.screens_pane.show_stopped = on;
                    if !on {
                        // Keeping whatever stopped screen is currently shown alone; if none
                        // is selected or several are, nothing stays pinned.
                        self.screens_pane.kept_stopped = self.screens_pane.selected_name().filter(|name| {
                            self.screens_pane.screens.iter().any(|s| s.name == *name && crate::sidebar_filter::screen_is_stopped(s))
                        });
                    }
                    self.screens_listed(cx);
                }
            }
            ScreensMsg::SelectAll => {
                let rows = self.screens_pane.rows.len();
                self.screens_pane.list.state_mut().select_all(rows);
                self.screens_pane.take_selection();
                self.screens_show_selected(cx);
                cx.invalidate();
            }
            ScreensMsg::TryAgain => {
                self.screens_pane.reconnected();
                self.screens_begin(cx);
                cx.invalidate();
            }
            ScreensMsg::SetUp | ScreensMsg::Update => {
                let is_update = matches!(msg, ScreensMsg::Update);
                let (Some(conn), Some(host_id)) = (self.conn.clone(), self.screens_pane.host.clone()) else { return };
                if self.screens_pane.install.is_some() {
                    return;
                }
                if is_update {
                    if let Some(hp) = self.status.as_ref().and_then(|s| s.host_pieces.as_ref())
                        && matches!(hp.screens.sync, olo_armada_proto::PieceSyncState::Failed { .. })
                    {
                        // Recheck the installed release and running screens
                        // even if the user clicked an older update prompt.
                        self.handle(Msg::RunUpdateAction(crate::update_bar::UpdateAction::RetryHostSync), cx);
                        return;
                    }
                    let running = self.running_screen_names_for_hold();
                    if !running.is_empty() {
                        self.screens_pane.held_by = running;
                        self.screens_pane.failed = None;
                        cx.invalidate();
                        return;
                    }
                }
                let stop = Arc::new(AtomicBool::new(false));
                let (target_spec, target_repo) = self.target_screens_release().unzip();
                let target_repo = target_repo.flatten();
                let doing = match &target_spec {
                    Some(tag) => olo_kit::tr!("Fetching Olo {}", tag),
                    None => olo_kit::words::tr("Asking for Olo’s release").into(),
                };
                // (The bar of a step with no end known is moved four times a second, for as
                // long as the setting up goes on and no longer.)
                let tick = cx.every(std::time::Duration::from_millis(250), || Msg::Screens(ScreensMsg::SetUpTick));
                self.screens_pane.install = Some(Install {
                    doing,
                    fraction: None,
                    detail: String::new(),
                    errors: Vec::new(),
                    held: Vec::new(),
                    stop: stop.clone(),
                    tick: Some(tick),
                    phase: 0.0,
                });
                self.screens_pane.failed = None;
                self.screens_pane.held_by.clear();
                let shell = conn.shell();
                let messenger = cx.messenger();
                let spawned = std::thread::Builder::new().name("armada-screens-install".into()).spawn(move || {
                    let (say, of) = (messenger.clone(), host_id.clone());
                    let mut owned_args: Vec<String> = vec!["install".into()];
                    if let Some(tag) = target_spec {
                        owned_args.push("--tag".into());
                        owned_args.push(tag);
                    }
                    // (The repository that publishes the release whose tag this is. A fork's
                    // tags exist only in the fork.)
                    if let Some(repo) = target_repo {
                        owned_args.push("--repo".into());
                        owned_args.push(repo);
                    }
                    if is_update {
                        owned_args.push("--no-chrome".into());
                    }
                    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
                    let ended = crate::screens_host::run_saying(
                        &shell,
                        &arg_refs,
                        move |line| {
                            say.send(Msg::Screens(ScreensMsg::SetUpSaid(of.clone(), line.to_owned())));
                        },
                        &stop,
                    );
                    let _ = messenger.send(Msg::Screens(ScreensMsg::SetUpEnded(host_id, ended)));
                });
                if let Err(e) = spawned {
                    if let Some(tick) = self.screens_pane.install.take().and_then(|i| i.tick) {
                        cx.cancel(tick);
                    }
                    self.screens_pane.failed = Some(e.to_string());
                }
                cx.invalidate();
            }
            ScreensMsg::SetUpTick => {
                if let Some(install) = &mut self.screens_pane.install
                    && install.fraction.is_none()
                {
                    install.phase += 0.25;
                    cx.invalidate();
                }
            }
            ScreensMsg::SetUpSaid(host, line) => {
                if of_this_host(&self.screens_pane, &host)
                    && let Some(install) = &mut self.screens_pane.install
                {
                    install.said(&line);
                    cx.invalidate();
                }
            }
            ScreensMsg::SetUpEnded(host, ended) => {
                if of_this_host(&self.screens_pane, &host) {
                    let install = self.screens_pane.install.take();
                    if let Some(tick) = install.as_ref().and_then(|i| i.tick) {
                        cx.cancel(tick);
                    }
                    let (errors, held) = install.map(|i| (i.errors, i.held)).unwrap_or_default();
                    if !held.is_empty() {
                        self.screens_pane.held_by = held;
                        self.screens_pane.failed = None;
                    } else {
                        self.screens_pane.held_by.clear();
                        // (What went wrong, in the host's own words: each thing it said failed,
                        // else how the command ended.)
                        self.screens_pane.failed = match (ended, errors.is_empty()) {
                            (_, false) => Some(errors.join(" ")),
                            (Err(why), true) => Some(serde_json::from_str::<serde_json::Value>(&why).ok().and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned)).unwrap_or(why)),
                            (Ok(()), true) => None,
                        };
                    }
                    // (And the host is asked how it stands now, however the set-up ended:
                    // what it lacked may be there, and what its helper can do follows what
                    // was put (stopping a screen, taking control need Olo's release there).)
                    self.screens_ask_again(cx);
                    if self.screens_pane.failed.is_none()
                        && self.screens_pane.held_by.is_empty()
                        && let Some(conn) = self.conn.clone()
                    {
                        cx.work(
                            move || {
                                let _ = conn.call(Request::HostSyncRetry);
                            },
                            |()| Msg::HostSyncRetried,
                        );
                    }
                    cx.invalidate();
                }
            }
            ScreensMsg::StopSetUp => {
                if let Some(install) = &self.screens_pane.install {
                    install.stop.store(true, Ordering::Release);
                }
            }
            ScreensMsg::NameTyped => cx.invalidate(),
            ScreensMsg::New => {
                let typed = self.screen_name_field.read(cx).text().trim().to_owned();
                // (A name the host's files take: letters, digits, '-' and '_'.)
                let name: String = typed.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' }).collect();
                if name.trim_matches('-').is_empty() {
                    return;
                }
                self.screen_name_field.update(cx, |f, cx| f.set_text("", cx));
                // (By the daemon, which keeps whose a screen is: this one nobody's, until
                // it is given to an agent from its row's menu. A session takes a few
                // seconds to come up: said while it does, and why not if it doesn't.)
                let Some(conn) = self.conn.clone() else { return };
                self.screens_pane.busy = Some("Starting".into());
                self.screens_pane.failed = None;
                self.screens_pane.want = Some(name.clone());
                let tree = self.active_tree.clone();
                let asked = Some(self.pushed.count());
                let messenger = cx.messenger();
                let from = std::sync::Arc::downgrade(&conn);
                cx.work(
                    move || {
                        conn.call(Request::ScreenCreate { name, width: 1280, height: 800, assign_agent: None, initial_command: None })?;
                        if let Ok(snap) = fetch_snapshot(&conn, tree, asked) {
                            messenger.send(Msg::Refreshed(from, Ok(Box::new(snap))));
                        }
                        Ok(())
                    },
                    |ran| Msg::Screens(ScreensMsg::Started(ran)),
                );
                cx.invalidate();
            }
            ScreensMsg::Context(row, at) => {
                // (On a row of the selection, its menu is the selection's; on another, the
                // list selected that row alone first, as Tracker and Mail have it. A heading
                // has no menu, and the selection it took is put back.)
                if self.screens_pane.name_at(row).is_none() {
                    self.screens_pane.put_back_selection();
                    self.screens_show_selected(cx);
                    cx.invalidate();
                    return;
                }
                // (A screen is its agent's from when it starts, in the agent's sandbox: none is
                // given to an agent afterwards, which would let it out. Ben, 2026-12-06.)
                self.screen_context_menu(&self.screens_pane.picked_screens(), false, at, cx);
                cx.invalidate();
            }
            ScreensMsg::Stop => self.screen_action_on_selection(ScreenAction::Stop, cx),
            ScreensMsg::Delete => self.screen_action_on_selection(ScreenAction::Delete, cx),
            ScreensMsg::OnTargets(action, targets) => self.screen_action(action, targets, cx),
            ScreensMsg::Acted(act, ran, refused) => {
                // (Only refusals, nothing asked of the host: another command's busy is its own.)
                if !ran.is_empty() {
                    self.screens_pane.busy = None;
                }
                let done = ran.iter().filter(|(_, r)| r.is_ok()).count();
                let alone = ran.len() + refused.len() == 1;
                let mut said: Vec<String> = Vec::new();
                if done > 0 {
                    said.push(match (act, alone) {
                        (Act::Stop, true) => olo_kit::tr!("Stopped the screen {}.", ran[0].0),
                        (Act::Delete, true) => olo_kit::tr!("Deleted the screen {}.", ran[0].0),
                        (Act::Stop, false) => olo_kit::words::count(done as u64, "Stopped 1 screen.", "Stopped {n} screens."),
                        (Act::Delete, false) => olo_kit::words::count(done as u64, "Deleted 1 screen.", "Deleted {n} screens."),
                    });
                }
                let not = ran.into_iter().filter_map(|(shown, r)| r.err().map(|why| (shown, host_refusal(&why)))).chain(refused);
                let mut failed = false;
                for (shown, why) in not {
                    failed = true;
                    said.push(match act {
                        Act::Stop => olo_kit::tr!("{} wasn’t stopped: {}.", shown, why),
                        Act::Delete => olo_kit::tr!("{} wasn’t deleted: {}.", shown, why),
                    });
                }
                if !said.is_empty() {
                    self.say(said.join(" "), failed, cx);
                }
                cx.invalidate();
            }
            ScreensMsg::Started(ran) => {
                self.screens_pane.busy = None;
                if let Err(why) = ran {
                    self.screens_pane.failed = Some(run_failed(why.trim()));
                }
                cx.invalidate();
            }
        }
    }

    pub(crate) fn build_screens_tab(&mut self, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        self.screens_begin(cx);
        self.screens_pane.compact_back_in_section = false;
        let host = self.active_host_label();
        let on_this_computer = self.connection_host().is_some_and(crate::config::HostEntry::is_this_computer);
        let location_heading = if on_this_computer { olo_kit::tr!("Screens on this computer").to_owned() } else { olo_kit::tr!("Screens on {}", host) };
        // The host is counted after it can draw screens. An unconfigured host can
        // still report screens left by an earlier installation.
        let ready = self.screens_ready();
        let count = (ready && self.screens_pane.total_screens > 0).then(|| {
            let run = olo_kit::words::count(self.screens_pane.running_total as u64, "1 running", "{n} running");
            let screens = if self.screens_pane.hidden_stopped > 0 {
                olo_kit::words::count(self.screens_pane.hidden_stopped as u64, "1 stopped, hidden", "{n} stopped, hidden")
            } else {
                olo_kit::words::count(self.screens_pane.total_screens as u64, "1 screen", "{n} screens")
            };
            format!("{run} · {screens}")
        });
        let back_to_agents = self.back_in_page();
        let heading = |back_to_screens: bool, cx: &mut Cx<Self>| {
            let mut head = div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().flex_shrink_0();
            if back_to_screens {
                head = head.child(ArrowButton::back("Show Screens").on_click(cx.msg(Msg::Screens(ScreensMsg::ShowList))));
            } else if back_to_agents {
                head = head.child(ArrowButton::back("Show Agents").on_click(cx.msg(Msg::ShowSidebar)));
            }
            head = head.child(StringView::new(location_heading.clone()).bold(true).cut(true).height(m::LABEL_ROW)).child(div().flex_1().min_w_0());
            if let Some(count) = &count {
                head = head.child(div().flex_shrink_0().child(StringView::new(count.clone()).small(true).beside(style::PLAIN_SIZE).dim(true).height(m::LABEL_ROW)));
            }
            head.into_element()
        };
        // (A third of the screen high: what stands in the screens' place has the page to
        // itself, the heading over it gone unless the way back is in it.)
        let squat = avail_h < 200.0;
        let headless = squat && !back_to_agents;
        let page = |back_to_screens: bool, body: Element, cx: &mut Cx<Self>| {
            let mut page = div().size_full().flex().flex_col().gap(px(m::STACK));
            if !headless || back_to_screens {
                page = page.child(heading(back_to_screens, cx));
            }
            // (A column, so that a well in it fills it: one as tall as its own words had
            // its button on its foot's edge.)
            page.child(div().flex_1().min_h_0().w_full().flex().flex_col().child(body))
        };
        let compact = avail_h < 330.0;
        // (An alert in the page: a third of the way down it, or at its top in a squat one.)
        let placed = move |alert: Element, widest: f32| {
            let mut col = div().size_full().flex().flex_col().items_center();
            if !squat {
                col = col.child(div().flex_1());
            }
            col.child(div().w_full().max_w(px(if squat { 760.0 } else { widest })).child(alert)).child(div().flex_1()).child(div().flex_1()).into_element()
        };

        // Not there yet: the helper, or Olo itself.
        match &self.screens_pane.helper {
            Helper::NotAsked | Helper::Putting => {
                return page(
                    false,
                    armada_empty_well("agent-screens", "Looking at the Host’s Screens", "Olo’s helper for hosts is being put there, under the account the daemon runs as.", compact),
                    cx,
                )
                .into_element();
            }
            Helper::Failed(why) => {
                let heading = if on_this_computer { olo_kit::tr!("Can’t Reach Screens on This Computer").into() } else { olo_kit::tr!("{}’s Screens Can’t Be Reached", host) };
                let alert = beos_alert_card(
                    "screens-helper-failed",
                    "stop",
                    theme::palette().failure,
                    heading,
                    vec![StringView::new(why.clone()).small(true).dim(true).wrap(true).into_element()],
                    button_row().child(Button::new("Try Again").default(self.page_default()).on_click(cx.msg(Msg::Screens(ScreensMsg::TryAgain)))).into_element(),
                );
                return page(false, placed(alert, 520.0), cx).into_element();
            }
            Helper::Ready(_) => {}
        }
        if self.screens_pane.status.is_none() {
            return page(false, armada_empty_well("agent-screens", "Looking at the Host’s Screens", "Asking the host what screens it has.", compact), cx).into_element();
        }
        // (Set up again from the list, below, the setting up is said in its place too.)
        if !ready || self.screens_pane.install.is_some() {
            let status = self.screens_pane.status.clone().unwrap_or_default();
            let failed = self.screens_pane.failed.as_deref().map(failure_said);
            let failed_line = |why: &String| {
                StringView::new(why.clone()).small(true).wrap(true).color(style::c(olo_theme::readable(theme::palette().failure, theme::palette().panel_background, 4.5))).into_element()
            };
            // Being set up, or not yet: said in the screens' own place, as any empty
            // list of the window's is, with what mends it under the words. (They were
            // alerts in a frame of the selection's blue, a colour with another meaning.)
            if let Some(install) = self.screens_pane.install.as_ref() {
                let slate = crate::host_wizard::neutral_bar_color();
                let bar = match install.fraction {
                    Some(fraction) => olo_kit::widgets::StatusBar::new(fraction).trailing(format!("{:.0}%", fraction.clamp(0.0, 1.0) * 100.0)),
                    None => olo_kit::widgets::StatusBar::busy(install.phase),
                };
                let mut more: Vec<Element> = vec![div().w_full().child(bar.label(install.doing.clone()).color(slate)).into_element()];
                if !install.detail.is_empty() {
                    more.push(div().w_full().child(StringView::new(install.detail.clone()).small(true).dim(true).cut(true).height(m::LABEL_ROW)).into_element());
                }
                more.push(Button::new("Stop").on_click(cx.msg(Msg::Screens(ScreensMsg::StopSetUp))).into_element());
                let heading = if on_this_computer { olo_kit::tr!("Setting Up Agent Screens on This Computer…").into() } else { olo_kit::tr!("Setting Up Agent Screens on {}…", host) };
                let well = armada_empty_well_with(
                    "agent-screens",
                    heading,
                    if squat {
                        "Olo is put under the account’s home on the host, and nowhere else."
                    } else {
                        "Olo is put under the account’s home on the host and nowhere else. About 600 MB is fetched: a few minutes."
                    },
                    compact,
                    420.0,
                    more,
                );
                return page(false, well, cx).into_element();
            }
            let Some(version) = status.installed.clone() else {
                let mut more: Vec<Element> = Vec::new();
                if let Some(why) = &failed {
                    more.push(failed_line(why));
                }
                more.push(Button::new("Set Up Agent Screens").default(self.page_default()).on_click(cx.msg(Msg::Screens(ScreensMsg::SetUp))).into_element());
                let heading = if on_this_computer { olo_kit::tr!("Agent Screens Aren’t Set Up on This Computer").into() } else { olo_kit::tr!("Agent Screens Aren’t Set Up on {}", host) };
                let well = armada_empty_well_with(
                    "agent-screens",
                    heading,
                    // (In fewer words where the page is a third of the screen high.)
                    if squat {
                        "A screen is an Olo desktop of an agent’s own on the host, with Chrome. Setting it up fetches Olo there (about 600 MB)."
                    } else {
                        "A screen is a whole Olo desktop of an agent’s own on the host, with Chrome ready: what it uses a browser or a graphical app on, and what you watch it do. Setting it up fetches Olo (about 600 MB) under the account the daemon runs as, and touches nothing else."
                    },
                    compact,
                    420.0,
                    more,
                );
                return page(false, well, cx).into_element();
            };
            // Olo is there and the host can't draw with it: something is wrong, said as
            // an alert, with what mends it.
            // (The helper's own words of what is lacking, as a sentence.)
            let why = status.not_set_up_reason.clone().unwrap_or_default();
            let mut letters = why.chars();
            let why: String = letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default();
            let why = if why.ends_with('.') || why.is_empty() { why } else { format!("{why}.") };
            let mut body: Vec<Element> = vec![
                StringView::new(olo_kit::tr!("Olo {} is there. {}", version, failure_said(&why))).small(true).dim(true).wrap(true).into_element(),
                StringView::new("Setting the host up again installs what is missing (it asks for an administrator’s sign-in there). If you install it yourself, choose Check Again.")
                    .small(true)
                    .dim(true)
                    .wrap(true)
                    .into_element(),
            ];
            if let Some(why) = &failed {
                body.push(failed_line(why));
            }
            // (Check Again sets Olo up again: nothing is fetched that is there, Chrome is
            // tried again, and the host says how it stands.)
            let actions = button_row()
                .child(Button::new("Check Again").on_click(cx.msg(Msg::Screens(ScreensMsg::SetUp))))
                .child(Button::new("Set Up Host Again…").default(self.page_default()).on_click(cx.msg(Msg::UpdateHost)));
            let heading = if on_this_computer { olo_kit::tr!("This Computer Can’t Draw a Screen Yet").into() } else { olo_kit::tr!("{} Can’t Draw a Screen Yet", host) };
            let alert = beos_alert_card("screens-not-set-up", "warning", WARNING_AMBER, heading, body, actions.into_element());
            return page(false, placed(alert, 560.0), cx).into_element();
        }

        // The screens, and the one selected.
        // (The page's own width: what the tabs' panel takes off, none where they are folded.
        // By the width it is told, folded, the list beside the screen and the footer's parts
        // came 16 points of page later than unfolded, found-6.)
        let page_w = avail_w - self.page_insets();
        let selected = self.screens_pane.selected_name().and_then(|name| self.screens_pane.screens.iter().find(|s| s.name == name).cloned());
        let filling_on = if self.sheet == InlineSheet::FillScreenVault { self.current_screen() } else { None };
        let filling = filling_on.is_some();
        // Update banner when the host's Agent Screens bundle is older than the daemon needs
        // (missing per-agent screen isolation, control/stop caps, or behind release X).
        let update_prompt = self.screens_update_prompt();
        let update_card_h = update_prompt.as_ref().map_or(0.0, |p| self.screens_update_card_height(p, page_w) + m::SPACING);

        // (The foot gives way in a squat tile, and while the sheet is open, unless it has
        // something to say: what the sheet does is the sheet's, and a screen is started once
        // it's put away. Kept, the sheet ran into it beside the screen in a short window.)
        let footless = (headless || filling) && self.screens_pane.busy.is_none() && self.screens_pane.failed.is_none();
        let foot = if footless { 0.0 } else { m::CONTROL_HEIGHT + m::STACK };
        // (Under the heading and over the foot; in a squat tile it has the page, both gone.
        // Over Fill Password…'s sheet where that is under it, so the pane plans its chrome
        // for the room it has: told more, it kept its header and tabs and the screen had a
        // strip.)
        // (In a squat tile too: there, given the page whole, a screen under the sheet was
        // weighed by room the sheet took, and won where beside it was larger.)
        let pane_h_over = |under: f32, floor: f32| {
            let under = under + update_card_h;
            if headless { (avail_h - 8.0 - foot - under).max(floor.min(100.0)) } else { (avail_h - m::LABEL_ROW - m::STACK - 16.0 - foot - under).max(floor) }
        };
        let stacked_list_h = olo_kit::widgets::list_height(2, 2.0 * m::LIST_ROW - 4.0, false);
        // The filter, two list rows and the gaps between the three children
        // all come out of the preview's share of the page.
        let heading_h = if headless { 0.0 } else { m::LABEL_ROW + m::STACK };
        let stacked_pane_room = avail_h - heading_h - update_card_h - foot - m::CONTROL_HEIGHT - stacked_list_h - 2.0 * m::TIGHT;
        // Side by side at the standard 604 pt width, or when an update prompt card above
        // leaves no room to stack list + screen pane in a short tile (such as a quarter of
        // 1280×800) while width still fits a compact list beside the pane.
        let short_beside = (440.0..604.0).contains(&page_w) && update_card_h > 0.0 && pane_h_over(stacked_list_h + m::SPACING, 0.0) < 120.0 && pane_h_over(0.0, 0.0) >= 88.0;
        let side_by_side = page_w >= 604.0 || short_beside;
        let compact_list = !side_by_side && !filling && !olo_screen_pane::pane::fits_tab_rows(page_w, stacked_pane_room);
        let compact_preview = compact_list && self.screens_pane.compact_screen_open && selected.is_some();
        let section_back = compact_preview && self.tabs_folded && self.side_pane.alone();
        self.screens_pane.compact_back_in_section = section_back;
        let hide_preview_footer = compact_preview && self.screens_pane.busy.is_none() && self.screens_pane.failed.is_none();
        let list_w = if page_w >= 604.0 {
            216.0
        } else if short_beside {
            188.0
        } else {
            page_w
        };
        let name_w = list_w - 4.0 - olo_kit::widgets::SCROLL_BAR;
        let cols = vec![Column::new("Screen", name_w)];
        // (What the two rows that are no screen say: the project's name, and how many
        // screens are other projects'.)
        let project = self.project_name().unwrap_or_default();
        let elsewhere = self.screens_pane.elsewhere;
        let mine = self.screens_pane.mine(cx);
        // (A press on either is taken: neither is ever selected.)
        let lines: Rc<BTreeSet<usize>> = Rc::new(self.screens_pane.rows.iter().enumerate().filter(|(_, r)| !matches!(r, ScreenRow::Screen(_))).map(|(i, _)| i).collect());
        let list = ColumnListView::new(cx, "armada-screens", &self.screens_pane.list, cols, self.screens_pane.rows.len(), move |this: &Self, cell: &mut Cell, g: &mut Painter| {
            let p = theme::palette();
            let left = cell.bounds.left() + px(m::CELL_INSET);
            let width = cell.bounds.size.width - px(2.0 * m::CELL_INSET);
            let line = cell.bounds.size.height / 2.0;
            let quiet = style::secondary_text(&p);
            let screen = match this.screens_pane.rows.get(cell.row) {
                Some(ScreenRow::Screen(i)) => &this.screens_pane.screens[*i],
                // (The project has none of its own: said where they would be, and how many
                // are other projects', over those in no project.)
                // (Its words whole in every language at the list's least width: the project's
                // name alone is cut, in its middle, its whole in its tip. "No agent of
                // Website has a screen." was cut at its end at 216 points: Ben's lead,
                // 2026-12-10.)
                Some(ScreenRow::NoneHere) => {
                    let template = olo_kit::words::tr("No screens in {}");
                    named_line(g, left, cell.bounds.top() + line / 2.0 + px(2.0), template, &project, quiet, width);
                    let mut said = template.replacen("{}", &project, 1);
                    if elsewhere > 0 {
                        let other = olo_kit::words::count(elsewhere as u64, "1 in another project", "{n} in other projects");
                        style::label_fit(g, left, cell.bounds.top() + line * 1.5 - px(2.0), style::Align::Left, other.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), quiet, width);
                        said = format!("{said} {other}");
                    }
                    cell.say(said);
                    return;
                }
                // (The heading over those in no project, as the kit's sidebar heads its
                // sections: on the row's lower line, the room over it setting them apart.)
                Some(ScreenRow::Apart) => {
                    let heading = olo_kit::words::tr("Not in a project");
                    style::label_fit(g, left, cell.bounds.top() + line * 1.5 - px(2.0), style::Align::Left, heading.to_uppercase(), style::SMALL_SIZE, style::ui_font(FontWeight::BOLD), quiet, width);
                    cell.say(heading);
                    return;
                }
                None => return,
            };
            let row_bg = if cell.selected { p.list_selected_background } else { p.document_background };
            let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
            let mark = if screen.state == HostScreenState::Running { StatusMark::Healthy } else { StatusMark::Off };
            paint_status_mark(g, point(left + px(4.0), cell.bounds.top() + line / 2.0 + px(2.0)), 7.5, mark, row_bg);
            let width = cell.bounds.size.width - px(2.0 * m::CELL_INSET + 14.0);
            let name = screen.title.clone().unwrap_or_else(|| screen.name.clone());
            style::label_fit(
                g,
                left + px(14.0),
                cell.bounds.top() + line / 2.0 + px(2.0),
                style::Align::Left,
                name.clone(),
                style::PLAIN_SIZE,
                style::ui_font(FontWeight::NORMAL),
                cell.text_color,
                width,
            );
            // (Under it: whose it is, and its size while it runs.)
            let whose = this.screens.iter().find(|s| s.screen_id == screen.name).and_then(|s| s.assigned_agent.clone());
            let mut under: Vec<String> = Vec::new();
            if let Some(agent) = whose {
                under.push(agent);
            }
            under.push(if screen.state == HostScreenState::Running { format!("{} × {}", screen.width, screen.height) } else { olo_kit::words::tr("stopped").to_owned() });
            if screen.controlled {
                under.push(if mine.as_deref() == Some(screen.name.as_str()) { olo_kit::words::tr("you control it") } else { olo_kit::words::tr("being controlled") }.into());
            }
            let under = under.join(" · ");
            style::label_fit(g, left + px(14.0), cell.bounds.top() + line * 1.5 - px(2.0), style::Align::Left, under.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), quiet, width);
            cell.say(format!("{name} ({under})"));
        })
        .no_header()
        .row_height(2.0 * m::LIST_ROW - 4.0)
        .empty_text("No screens yet.")
        .on_press(cx.asks(move |app: &mut Self, &(row, _): &(usize, Point<Pixels>), cx| {
            if lines.contains(&row) {
                return true;
            }
            if compact_list && !cx.modifiers().modified() {
                app.screens_message(ScreensMsg::OpenRow(row), cx);
                return true;
            }
            false
        }))
        .on_select(cx.msg(Msg::Screens(ScreensMsg::Selected)))
        .on_context(cx.msg_with(|(row, at): &(usize, Point<Pixels>)| Msg::Screens(ScreensMsg::Context(*row, *at))));
        let list = if compact_list { list.on_open(cx.msg_with(|row: &usize| Msg::Screens(ScreensMsg::OpenRow(*row)))) } else { list };

        let beside_w = |column: f32| page_w - column - GUTTER;
        // Fill Password…'s sheet in the list's place beside the screen where the list would
        // be; elsewhere beside it or under it, whichever leaves the screen drawn larger, the
        // pane showing it alone where it is cramped meanwhile (the sheet names it). Under
        // it, the sheet's height is what it says, measured: assumed, a third line of it ran
        // the page over its foot. (Under it in a quarter of the smallest screen, the screen
        // was a strip 6 points high; by a fixed width for beside, a tab 480 wide had it under,
        // 60 high, where beside it was twice that.)
        // Measure the full-width sheet only if it might go below the screen.
        let sheet_under_h = if side_by_side { None } else { filling_on.as_ref().map(|screen| self.fill_sheet_height(screen, page_w, false)) };
        let beside = side_by_side
            || filling_on.as_ref().zip(sheet_under_h).is_some_and(|(screen, sheet_h)| {
                let (sw, sh) = if screen.width > 0 && screen.height > 0 { (screen.width as f32, screen.height as f32) } else { (1280.0, 800.0) };
                // (Weighed by the room it has, none if none: with its floor, a stacked screen
                // given no room won over one beside.)
                let under = olo_screen_pane::fit_scale_in(page_w, pane_h_over(sheet_h + m::STACK, 0.0), true, sw, sh).unwrap_or(0.0);
                let by = beside_w(FILL_SHEET_W);
                by >= 120.0 && olo_screen_pane::fit_scale_in(by, pane_h_over(0.0, 120.0), true, sw, sh).unwrap_or(0.0) > under
            });
        // In a short tile, put the menus side by side and the actions on
        // one line if that still leaves a full column for the screen.
        let wide_sheet = compact && beside_w(WIDE_FILL_SHEET_W) >= FILL_SHEET_W;
        let sheet_w = if wide_sheet { WIDE_FILL_SHEET_W } else { FILL_SHEET_W };
        let stacked = filling && !beside;
        let show_list_over_pane = !beside && !((self.screens_pane.rows.len() <= 1 && selected.is_some()) || filling);
        let pane_w = if beside { beside_w(if filling { sheet_w } else { list_w }) } else { page_w };
        let sheet_h = if stacked {
            // Leave the same 48 points for the screen that pane_h reserves below.
            sheet_under_h.unwrap_or(0.0).min((pane_h_over(0.0, 0.0) - m::STACK - 48.0).max(0.0))
        } else {
            0.0
        };
        let pane_h = if compact_preview {
            let heading = if headless && !section_back { m::LABEL_ROW + m::STACK } else { 0.0 };
            let footer = if hide_preview_footer { foot } else { 0.0 };
            pane_h_over(heading, 60.0) + footer
        } else if stacked {
            pane_h_over(sheet_h + m::STACK, 48.0)
        } else if show_list_over_pane {
            stacked_pane_room.max(60.0)
        } else if short_beside {
            pane_h_over(0.0, 60.0)
        } else {
            pane_h_over(0.0, 120.0)
        };
        let query_active = !self.screens_pane.query.trim().is_empty();
        let screens_filter = (self.screens_pane.total_screens > 0).then(|| {
            let (v_toggle, v_query, v_down) = (cx.view_ref(), cx.view_ref(), cx.view_ref());
            let show_stopped = self.screens_pane.show_stopped;
            let list_model = self.screens_pane.list.clone();
            let first_screen = self.screens_pane.rows.iter().position(|r| matches!(r, ScreenRow::Screen(_)));
            crate::sidebar_filter::filter_row(
                "screens",
                &self.screens_pane.search,
                self.screens_pane.query.clone(),
                Rc::default(),
                show_stopped,
                self.screens_pane.stopped_total,
                move |wcx| v_toggle.send(wcx, Msg::Screens(ScreensMsg::ShowStopped(!show_stopped))),
                move |next, wcx| v_query.send(wcx, Msg::Screens(ScreensMsg::Filtered(next))),
                move |wcx| {
                    if let Some(row) = first_screen {
                        if list_model.state().selected.is_empty() {
                            list_model.state_mut().select(row);
                            v_down.send(wcx, Msg::Screens(ScreensMsg::Selected));
                        }
                        list_model.focus(wcx);
                    }
                },
            )
        });
        let shown: Element = match (&self.screens_pane.pane, &selected) {
            (Some(pane), Some(_)) => {
                pane.update(cx, |p, cx| {
                    p.set_size(pane_w, pane_h, cx);
                    p.set_beside_sheet(filling && beside, cx);
                    p.set_live_only_when_cramped(filling || short_beside || pane_h < 160.0, cx);
                });
                pane.element()
            }
            _ if self.screens_pane.picked.len() > 1 => self.build_screens_picked(cx, compact),
            _ if self.screens_pane.screens.is_empty() && query_active => {
                let mut acts = vec![Button::new("Clear Filter").on_click(cx.msg(Msg::Screens(ScreensMsg::Filtered(String::new())))).into_element()];
                if self.screens_pane.hidden_stopped > 0 {
                    acts.push(Button::new("Show Stopped").on_click(cx.msg(Msg::Screens(ScreensMsg::ShowStopped(true)))).into_element());
                }
                armada_empty_well_with("agent-screens", "No Screen Matches", olo_kit::tr!("Nothing matches “{}”.", self.screens_pane.query.trim()), compact, 300.0, acts)
            }
            _ if self.screens_pane.screens.is_empty() && self.screens_pane.hidden_stopped > 0 => {
                let detail = olo_kit::words::count(
                    self.screens_pane.hidden_stopped as u64,
                    "1 stopped screen is hidden. Choose Show Stopped to list it.",
                    "{n} stopped screens are hidden. Choose Show Stopped to list them.",
                );
                let acts = vec![Button::new("Show Stopped").default(self.page_default()).on_click(cx.msg(Msg::Screens(ScreensMsg::ShowStopped(true)))).into_element()];
                armada_empty_well_with("agent-screens", "All Screens Are Stopped", detail, compact, 300.0, acts)
            }
            _ => armada_empty_well(
                "agent-screens",
                "No Screen Selected",
                "An agent starts a screen when it needs a graphical app or a browser (olo-screen start), and it shows here. You can start one too, below.",
                compact,
            ),
        };
        // (A well fills what it is given where that is a column's share.)
        let filled = |inner: Element| div().flex().flex_col().size_full().overflow_hidden().child(div().flex_1().min_h_0().w_full().overflow_hidden().child(inner)).into_element();
        // Fill Password…'s sheet, open, where the list was: beside the screen it types into,
        // or over it, the list given way. (Under both, in a window a quarter of the smallest
        // screen, it pressed that screen to a strip 13 points high.)
        let kept = self.current_screen();
        let mut fill_sheet = match (&self.sheet, &kept) {
            (InlineSheet::FillScreenVault, Some(screen)) => {
                let narrow = beside && !wide_sheet;
                let (width, height) = if beside {
                    (sheet_w, self.fill_sheet_height(screen, sheet_w, narrow).min(pane_h))
                } else {
                    (page_w, sheet_h)
                };
                Some(self.build_fill_screen_vault_sheet(cx, &theme::palette(), screen, narrow, width, height))
            }
            _ => None,
        };
        let list_with_filter = |filter: Option<Element>, list: Element| -> Element {
            div()
                .flex()
                .flex_col()
                .gap(px(m::TIGHT))
                .size_full()
                .children(filter)
                .child(div().flex_1().min_h_0().w_full().child(list))
                .into_element()
        };
        let list_or_empty: Element = if self.screens_pane.screens.is_empty() && self.screens_pane.total_screens > 0 {
            let msg = if query_active {
                olo_kit::words::tr("No matching screens.")
            } else {
                olo_kit::words::tr("All screens are stopped.")
            };
            armada_empty_well("agent-screens", msg, "", true)
        } else {
            list.into_element()
        };
        let body: Element = if self.screens_pane.total_screens == 0 {
            // No screens at all: one thing said, in the middle, not an empty list beside
            // an empty pane. Of the project shown, with how many are other projects'
            // (never which: they are theirs).
            let title = match self.project_name() {
                Some(project) => olo_kit::tr!("No Agent of {} Has a Screen", project),
                None => olo_kit::words::tr("No Screens Yet").to_owned(),
            };
            let mut more: Vec<Element> = Vec::new();
            if self.screens_pane.elsewhere > 0 {
                let other = olo_kit::words::count(self.screens_pane.elsewhere as u64, "1 screen is in another project.", "{n} screens are in other projects.");
                // (Centred under the well's words, as they are.)
                more.push(div().w_full().text_center().text_size(px(style::SMALL_SIZE)).text_color(style::secondary_text(&theme::palette())).child(other).into_element());
            }
            let empty_avail_h = avail_h - update_card_h - foot;
            let empty_compact = compact || empty_avail_h < 280.0;
            let empty_detail = if empty_avail_h < 180.0 {
                "An agent starts a screen with olo-screen start, or name one below."
            } else {
                "An agent starts a screen when it needs a graphical app or a browser (olo-screen start), and you watch it here, live, and can take it over. Name one below to start one of your own, in no project."
            };
            filled(armada_empty_well_with("agent-screens", title, empty_detail, empty_compact, 300.0, more))
        } else if beside {
            let left: Element = match fill_sheet.take() {
                Some(sheet) => div().w(px(sheet_w)).flex_shrink_0().h_full().child(sheet).into_element(),
                None => div().w(px(list_w)).flex_shrink_0().h_full().child(list_with_filter(screens_filter, list_or_empty)).into_element(),
            };
            div().flex().flex_row().gap(px(GUTTER)).size_full().overflow_hidden().child(left).child(div().flex_1().min_w_0().h_full().overflow_hidden().child(filled(shown))).into_element()
        } else if fill_sheet.is_some() || compact_preview {
            filled(shown)
        } else if self.screens_pane.screens.is_empty() || (self.screens_pane.rows.len() <= 1 && selected.is_some() && !query_active && self.screens_pane.hidden_stopped == 0) {
            div().flex().flex_col().gap(px(m::TIGHT)).size_full().overflow_hidden().children(screens_filter).child(div().flex_1().min_h_0().w_full().overflow_hidden().child(filled(shown))).into_element()
        } else if compact_list {
            filled(list_with_filter(screens_filter, list_or_empty))
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(m::TIGHT))
                .size_full()
                .overflow_hidden()
                .children(screens_filter)
                .child(div().w_full().h(px(stacked_list_h)).flex_shrink_0().child(list_or_empty))
                .child(div().flex_1().min_h_0().w_full().overflow_hidden().child(shown))
                .into_element()
        };

        // The footer: a screen started by name; a shared password typed into the selected
        // one; a stopped one deleted. (Starting, stopping, renaming and taking control of
        // the selected screen are the pane's own, in its header.)
        let typed = !self.screen_name_field.read(cx).text().trim().is_empty();
        let idle = self.screens_pane.busy.is_none() && self.conn.is_some();
        let is_running = selected.as_ref().is_some_and(|s| s.state == HostScreenState::Running);
        // (Another tree's agent's screen, or one whose tree a daemon from before didn't say:
        // what it may type is the daemon's to say, in the sheet; the selected tree's vault
        // says nothing of it.)
        let can_fill = !footless
            && is_running
            && kept.as_ref().is_some_and(|s| if s.tree_id.is_some() && self.screen_in_active_tree(s) { !self.vault_items_for_screen(s).is_empty() } else { s.assigned_agent.is_some() });
        let confirming = matches!(self.pending_confirm, Some(ConfirmAction::DeleteScreens { .. }));
        // Keep the short name field and drop trailing buttons whose
        // translated labels would push them past the edge of the list.
        const SHORT_NAME: f32 = 104.0;
        let new = Button::new("New Screen").enabled(typed && idle).on_click(cx.msg(Msg::Screens(ScreensMsg::New)));
        let mut room = page_w - SHORT_NAME - new.natural_width() - m::TIGHT;
        if self.screens_pane.busy.is_some() || self.screens_pane.failed.is_some() {
            room -= m::TIGHT;
        }
        let mut fits = |button: &Button| {
            room -= button.natural_width() + m::TIGHT;
            room >= 0.0
        };
        let mut footer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .w_full()
            .flex_shrink_0()
            .child(div().flex_1().min_w(px(SHORT_NAME)).child(TextControl::new(cx, &self.screen_name_field)))
            .child(new);
        if let Some(fill) = (page_w >= 444.0).then(|| Button::new("Fill Password…")).filter(&mut fits) {
            let mut fill = fill.enabled(can_fill && idle && self.sheet == InlineSheet::None).on_click(cx.msg(Msg::OpenSheet(InlineSheet::FillScreenVault)));
            if !can_fill && is_running {
                fill = fill.tip(if kept.as_ref().is_some_and(|s| s.assigned_agent.is_some()) {
                    crate::vault_tab::VaultReach::of(&self.vault).nothing_to_fill()
                } else {
                    "Only an agent’s own screens are filled from the Vault: this one is the account’s."
                });
            }
            footer = footer.child(fill);
        }
        if let Some(delete) = (page_w >= 584.0).then(|| Button::new("Delete Screen…")).filter(fits) {
            footer = footer.child(delete.enabled(selected.is_some() && !is_running && idle && !confirming).on_click(cx.msg(Msg::Screens(ScreensMsg::Delete))));
        }
        let said = match (&self.screens_pane.busy, &self.screens_pane.failed) {
            (Some(doing), _) => Some((doing_said(doing).to_owned(), false)),
            (None, Some(why)) => Some((failure_said(why), true)),
            _ => None,
        };
        if let Some((said, failed)) = said {
            let p = theme::palette();
            let mut line = StringView::new(said).small(true).beside(style::PLAIN_SIZE).cut(true).height(m::LABEL_ROW);
            line = if failed { line.color(style::c(olo_theme::readable(p.failure, p.panel_background, 4.5))) } else { line.dim(true) };
            footer = footer.child(div().flex_shrink().min_w_0().child(line));
        }
        let body: Element = if let Some(prompt) = update_prompt {
            let card = self.build_screens_update_card(&prompt, page_w, idle, cx);
            div().flex().flex_col().gap(px(m::SPACING)).size_full().overflow_hidden().child(card).child(div().flex_1().min_h_0().w_full().overflow_hidden().child(body)).into_element()
        } else {
            body
        };
        let mut page = page(compact_preview && !section_back, body, cx);
        if let Some(sheet) = fill_sheet {
            page = page.child(sheet);
        }
        if let Some(alert) = self.build_confirm_alert_for_tab(MainTab::Screens, cx) {
            page = page.child(alert);
        }
        // (A screen is started from a taller window, or by its agent.)
        if footless || hide_preview_footer {
            return page.into_element();
        }
        page.child(footer).into_element()
    }
}

impl ArmadaApp {
    /// `(installed_version, supports_screens_state)` from the Agent Screens tab's live helper,
    /// or `None` before the helper has reported an installed desktop bundle.
    pub(crate) fn screens_update_helper_state(&self) -> Option<(Option<&str>, bool)> {
        if !matches!(self.screens_pane.helper, Helper::Ready(_)) {
            return None;
        }
        let installed = self.screens_pane.status.as_ref()?.installed.as_deref()?;
        Some((Some(installed), self.host_screens_state()))
    }

    /// Running screen names on the connected host (both agent screens reported by the daemon
    /// and account screens reported by the helper), in deterministic sorted order.
    pub(crate) fn running_screen_names_for_hold(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for s in &self.screens {
            if s.running {
                names.insert(s.screen_id.clone());
            }
        }
        for s in &self.screens_pane.account {
            if s.state == HostScreenState::Running {
                names.insert(s.name.clone());
            }
        }
        names.into_iter().collect()
    }

    /// Use the same build for the tag and its publisher. Only daemons
    /// from before host sync need the app to supply its own release.
    /// A development daemon has no target. If a build has no repository
    /// stamp, the helper chooses the repository.
    fn target_screens_release(&self) -> Option<(String, Option<String>)> {
        if let Some(st) = &self.status {
            if st.is_release {
                let tag = st.release_tag.as_deref().or(st.release_version.as_deref()).map(str::trim).filter(|s| !s.is_empty())?;
                return Some((tag.to_owned(), st.release_repo.clone()));
            }
            if st.host_pieces.is_some() {
                return None;
            }
        }
        let tag = olo_armada_proto::release::release_spec(olo_armada_proto::release::build_release_tag(), olo_armada_proto::release::build_release_version())?;
        Some((tag.to_owned(), olo_armada_proto::release::build_release_repo().map(str::to_owned)))
    }

    /// Update prompt shown on the Agent Screens tab when the host's Olo bundle is behind the
    /// daemon or lacks per-agent screen isolation / control capabilities.
    fn screens_update_prompt(&self) -> Option<ScreensUpdatePrompt> {
        if !self.screens_ready() || self.screens_pane.install.is_some() {
            return None;
        }
        let installed = self.screens_pane.status.as_ref().and_then(|s| s.installed.as_deref());
        let caps = self.screens_caps();
        let (target_tag, repo) = self.target_screens_release().unzip();
        let target_display = target_tag.as_deref().and_then(|t| olo_armada_proto::release::format_release_name(Some(t), None));
        let running = self.running_screen_names_for_hold();
        compute_screens_update_prompt(&ScreensUpdateCheck {
            host_pieces: self.status.as_ref().and_then(|s| s.host_pieces.as_ref()),
            installed_version: installed,
            helper_screens_state: self.host_screens_state(),
            helper_can_control: caps.can_control,
            helper_stop_expected: caps.stop_expected,
            target_release: target_display.as_deref(),
            target_repo: repo.flatten().as_deref(),
            live_held_by: &self.screens_pane.held_by,
            running_screens: &running,
        })
    }

    fn screens_update_card_height(&self, prompt: &ScreensUpdatePrompt, page_w: f32) -> f32 {
        let side_btn = page_w >= 480.0;
        let btn_w = olo_kit::widgets::button_width(&prompt.button_label, true);
        let text_w = if side_btn {
            (page_w - 2.0 * m::CARD_INSET - 32.0 - 2.0 * m::SPACING - btn_w).max(120.0)
        } else {
            (page_w - 2.0 * m::CARD_INSET - 32.0 - m::SPACING).max(120.0)
        };
        let title_lines = StringView::new(prompt.title.clone()).bold(true).small(true).lines_at(text_w) as f32;
        let detail_lines = StringView::new(prompt.detail.clone()).small(true).lines_at(text_w) as f32;
        let line_h = (style::SMALL_SIZE * style::LINE_HEIGHT).ceil();
        let text_h = (title_lines + detail_lines) * line_h + 2.0;
        let body_h = if side_btn {
            text_h.max(32.0).max(olo_kit::widgets::SMALL_BUTTON_HEIGHT)
        } else {
            text_h.max(32.0) + m::TIGHT + olo_kit::widgets::SMALL_BUTTON_HEIGHT
        };
        (body_h + 2.0 * m::TIGHT + 4.0).ceil()
    }

    fn build_screens_update_card(&self, prompt: &ScreensUpdatePrompt, page_w: f32, idle: bool, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let accent = if prompt.warning { WARNING_AMBER } else { p.keyboard_navigation };
        let icon_name = if prompt.warning { "warning" } else { "info" };
        let icon_el = canvas(move |g, b| {
            icons::paint(g, b, icon_name);
        })
        .paint_key(style::key(("screens-update-icon", icon_name)))
        .w(px(32.0))
        .h(px(32.0))
        .flex_shrink_0();

        let can_click = idle && prompt.held_by.is_empty() && !prompt.updating;
        let mut btn = Button::new(prompt.button_label.clone()).small().enabled(can_click);
        if !prompt.held_by.is_empty() {
            btn = btn.tip(olo_kit::tr!("Stop {} before updating Agent Screens.", prompt.held_by.join(", ")));
        } else if prompt.needs_wizard {
            btn = btn.on_click(cx.msg(Msg::UpdateHost));
        } else {
            btn = btn.on_click(cx.msg(Msg::Screens(ScreensMsg::Update)));
        }

        let text_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(StringView::new(prompt.title.clone()).bold(true).small(true).wrap(true))
            .child(StringView::new(prompt.detail.clone()).small(true).dim(true).wrap(true));

        let side_btn = page_w >= 480.0;
        let content: Element = if side_btn {
            div().flex().flex_row().items_center().gap(px(m::SPACING)).w_full().child(icon_el).child(text_col).child(div().flex_shrink_0().child(btn)).into_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(m::TIGHT))
                .w_full()
                .child(div().flex().flex_row().items_start().gap(px(m::SPACING)).w_full().child(icon_el).child(text_col))
                .child(button_row().child(btn))
                .into_element()
        };
        olo_card_inner("screens-update-prompt", false, None, Some(accent), m::TIGHT, content).agent("Alert", prompt.title.clone())
    }

    /// Several screens selected, said in a screen's place: how many, and their commands,
    /// each naming how many it acts on (as the Jobs view says several jobs).
    fn build_screens_picked(&self, cx: &mut Cx<Self>, compact: bool) -> Element {
        let pane = &self.screens_pane;
        let n = pane.picked.len();
        let title = olo_kit::words::count(n as u64, "1 Screen Selected", "{n} Screens Selected");
        let (stop, held, delete) = pane.fits();
        // (Who controls them unnamed: with several selected the pane shows none, so none is
        // this window's.)
        let (stop, held, delete) = (stop.len(), held.len(), delete.len());
        let mut detail = olo_kit::words::tr("Each command acts on every screen selected that it can. Choose one alone to watch it.").to_owned();
        if held > 0 {
            detail.push(' ');
            detail.push_str(&olo_kit::words::count(held as u64, "1 of them is being controlled: it can be stopped once it is handed back.", "{n} of them are being controlled: each can be stopped once it is handed back."));
        }
        let idle = pane.busy.is_none() && pane.opener.is_some();
        let confirming = matches!(self.pending_confirm, Some(ConfirmAction::DeleteScreens { .. }));
        let buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_center()
            .gap(px(m::TIGHT))
            .pt(px(m::STACK))
            .child(Button::new(stop_label(stop, n)).enabled(idle && stop > 0).on_click(cx.msg(Msg::Screens(ScreensMsg::Stop))))
            .child(Button::new(delete_label(delete, n)).enabled(idle && !confirming && delete > 0).on_click(cx.msg(Msg::Screens(ScreensMsg::Delete))));
        armada_empty_well_with("agent-screens", title, detail, compact, 300.0, vec![buttons.into_element()])
    }
}

/// Inputs for [`compute_screens_update_prompt`], separated from UI state for boundary tests.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScreensUpdateCheck<'a> {
    pub host_pieces: Option<&'a olo_armada_proto::HostPiecesStatus>,
    pub installed_version: Option<&'a str>,
    pub helper_screens_state: bool,
    pub helper_can_control: bool,
    pub helper_stop_expected: bool,
    pub target_release: Option<&'a str>,
    pub target_repo: Option<&'a str>,
    pub live_held_by: &'a [String],
    pub running_screens: &'a [String],
}

/// Computed prompt banner for the Agent Screens tab when the host's Olo bundle is behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScreensUpdatePrompt {
    pub title: String,
    pub detail: String,
    pub button_label: String,
    pub held_by: Vec<String>,
    pub needs_wizard: bool,
    pub updating: bool,
    pub warning: bool,
}

/// Pure decision function for the Agent Screens tab's update prompt.
pub(crate) fn compute_screens_update_prompt(check: &ScreensUpdateCheck<'_>) -> Option<ScreensUpdatePrompt> {
    let mut needed = false;
    let mut lacks_isolation = !check.helper_screens_state;
    let lacks_caps = !check.helper_can_control || !check.helper_stop_expected;
    let mut needs_wizard = false;
    let mut updating = false;
    let mut failed_reason: Option<String> = None;
    let mut held_by: Vec<String> = Vec::new();
    let mut from_release: Option<String> = None;

    if let Some(hp) = check.host_pieces {
        if hp.screens.installed {
            from_release = hp.screens.release.clone();
            let screens_is_newer = olo_armada_proto::release::release_ordering(
                from_release.as_deref(), hp.screens.version.as_deref(), check.target_release, None,
            ) == Some(std::cmp::Ordering::Greater);
            if !hp.screens_isolate {
                lacks_isolation = true;
            }
            match &hp.screens.sync {
                olo_armada_proto::PieceSyncState::Held { screens } => {
                    needed = true;
                    held_by = screens.clone();
                }
                olo_armada_proto::PieceSyncState::NeedsHelper => {
                    needed = true;
                    needs_wizard = true;
                }
                olo_armada_proto::PieceSyncState::Failed { reason } => {
                    if !screens_is_newer {
                        needed = true;
                        failed_reason = Some(reason.clone());
                    }
                }
                olo_armada_proto::PieceSyncState::Pending { .. } => {
                    if lacks_isolation || lacks_caps || !screens_is_newer {
                        needed = true;
                    }
                }
                olo_armada_proto::PieceSyncState::Updating => {
                    needed = true;
                    updating = true;
                }
                olo_armada_proto::PieceSyncState::Current | olo_armada_proto::PieceSyncState::NotInstalled | olo_armada_proto::PieceSyncState::Unknown => {
                    if lacks_isolation || lacks_caps {
                        needed = true;
                    } else if let Some(target) = check.target_release
                        && let Some(inst) = hp.screens.release.as_deref()
                        && olo_armada_proto::release::compare_release_tags(inst, target) == std::cmp::Ordering::Less
                    {
                        needed = true;
                    }
                }
            }
        }
    } else if lacks_isolation || lacks_caps || !check.live_held_by.is_empty() {
        needed = true;
    }

    if !needed {
        return None;
    }

    if from_release.is_none() {
        from_release = olo_armada_proto::release::format_release_name(None, check.installed_version);
    }

    if held_by.is_empty() && !check.live_held_by.is_empty() {
        held_by = check.live_held_by.to_vec();
    }
    if held_by.is_empty() && !check.running_screens.is_empty() && !updating && !needs_wizard {
        held_by = check.running_screens.to_vec();
    }

    let mut title = match (from_release.as_deref(), check.target_release) {
        (Some(from), Some(to)) if from != to => olo_kit::tr!("Update Agent Screens ({} → {})", from, to),
        (None, Some(to)) => olo_kit::tr!("Update Agent Screens (→ {})", to),
        _ => olo_kit::words::tr("Update Agent Screens").to_owned(),
    };

    if let Some(repo) = check.target_repo
        && (!repo.eq_ignore_ascii_case(olo_armada_proto::release::OFFICIAL_RELEASE_REPO)
            || check.target_release.is_some() && from_release.as_deref() == check.target_release)
    {
        title = olo_kit::tr!("{} from {}", title, repo);
    }

    let mut sentences: Vec<String> = Vec::new();
    if lacks_isolation {
        match (from_release.as_deref(), check.target_release) {
            (Some(from), Some(to)) if from != to => sentences.push(olo_kit::tr!(
                "This host runs Olo {} for Agent Screens. Updating to {} keeps each agent’s screens apart in its own folder.",
                from,
                to
            )),
            (Some(from), _) => sentences.push(olo_kit::tr!(
                "This host runs Olo {} for Agent Screens. Updating keeps each agent’s screens apart in its own folder.",
                from
            )),
            (None, Some(to)) => sentences.push(olo_kit::tr!(
                "Updating Agent Screens to {} keeps each agent’s screens apart in its own folder.",
                to
            )),
            (None, None) => sentences.push(olo_kit::words::tr("Updating Agent Screens keeps each agent’s screens apart in its own folder.").to_owned()),
        }
    } else if lacks_caps {
        match check.target_release {
            Some(to) => sentences.push(olo_kit::tr!("Updating Agent Screens to {} enables taking control and stopping screens cleanly.", to)),
            None => sentences.push(olo_kit::words::tr("Updating Agent Screens enables taking control and stopping screens cleanly.").to_owned()),
        }
    } else {
        match (from_release.as_deref(), check.target_release) {
            (Some(from), Some(to)) if from != to => sentences.push(olo_kit::tr!("This host runs Olo {} for Agent Screens. Updating to {} brings it in step with the daemon.", from, to)),
            (_, Some(to)) => sentences.push(olo_kit::tr!("Updating Agent Screens to {} brings it in step with the daemon.", to)),
            _ => sentences.push(olo_kit::words::tr("Updating Agent Screens brings it in step with the daemon.").to_owned()),
        }
    }

    if !held_by.is_empty() {
        let names = held_by.join(", ");
        sentences.push(olo_kit::tr!("Waiting for running screens to stop: {}. Stop them to update without interrupting running sessions.", names));
    } else if needs_wizard {
        sentences.push(olo_kit::words::tr("Set Up Again installs the matching host helper and updates Agent Screens.").to_owned());
    } else if updating {
        sentences.push(olo_kit::words::tr("Updating Agent Screens in the background…").to_owned());
    } else if let Some(why) = failed_reason.as_deref() {
        sentences.push(olo_kit::tr!("Last update failed: {}.", why));
    }

    let button_label = if needs_wizard {
        olo_kit::words::tr("Set Up Again…").to_owned()
    } else if updating {
        olo_kit::words::tr("Updating…").to_owned()
    } else {
        olo_kit::words::tr("Update Agent Screens").to_owned()
    };
    let warning = lacks_isolation || !held_by.is_empty() || failed_reason.is_some() || needs_wizard;

    Some(ScreensUpdatePrompt {
        title,
        detail: sentences.join(" "),
        button_label,
        held_by,
        needs_wizard,
        updating,
        warning,
    })
}

/// The width of Fill Password…'s sheet in the list's place, beside the screen.
const FILL_SHEET_W: f32 = 260.0;
const WIDE_FILL_SHEET_W: f32 = 440.0;

/// What the footer says while a screen's command runs (`Starting`, `Stopping`, `Deleting`:
/// the command's own name for it): whole words, each language's own.
fn doing_said(doing: &str) -> &'static str {
    match doing {
        "Deleting" => olo_kit::words::tr("Deleting…"),
        "Stopping" => olo_kit::words::tr("Stopping…"),
        _ => olo_kit::words::tr("Starting…"),
    }
}

fn run_failed(why: &str) -> String {
    olo_kit::tr!("Starting the screen didn’t work: {}", why)
}

/// Stop's name on the screens selected: `n` of them, `fit` of which it stops.
fn stop_label(fit: usize, n: usize) -> String {
    match n {
        0 | 1 => olo_kit::words::tr("Stop Screen").to_owned(),
        _ if fit == 0 || fit == n => olo_kit::words::count(n as u64, "Stop 1 Screen", "Stop {n} Screens"),
        _ => olo_kit::tr!("Stop {} of {} Screens", fit, n),
    }
}

/// Delete…'s name on the screens selected: `n` of them, `fit` of which it deletes.
fn delete_label(fit: usize, n: usize) -> String {
    match n {
        0 | 1 => olo_kit::words::tr("Delete Screen…").to_owned(),
        _ if fit == 0 || fit == n => olo_kit::words::count(n as u64, "Delete 1 Screen…", "Delete {n} Screens…"),
        _ => olo_kit::tr!("Delete {} of {} Screens…", fit, n),
    }
}

/// `template`'s words on one line from `x` (its middle at `y`), `name` in its "{}", at most
/// `width` across: the words whole, the name cut in its middle to the room they leave (the
/// kit's tip shows it whole).
fn named_line(g: &mut Painter, x: Pixels, y: Pixels, template: &str, name: &str, color: olo_kit::Hsla, width: Pixels) {
    let font = style::ui_font(FontWeight::NORMAL);
    let (before, after) = template.split_once("{}").unwrap_or((template, ""));
    let measure = |t: &str| style::text_width(SharedString::from(t.to_owned()), style::PLAIN_SIZE, font.clone());
    let room = width - measure(before) - measure(after);
    let mut at = x;
    if !before.is_empty() {
        at = style::label(g, at, y, style::Align::Left, before.to_owned(), style::PLAIN_SIZE, font.clone(), color).right();
    }
    at = style::label_fit_middle(g, at, y, style::Align::Left, name.to_owned(), style::PLAIN_SIZE, font.clone(), color, room).right();
    if !after.is_empty() {
        style::label(g, at, y, style::Align::Left, after.to_owned(), style::PLAIN_SIZE, font, color);
    }
}

/// Why a screen someone controls isn't stopped, naming no one (the host can't say who).
fn controlled_said() -> String {
    olo_kit::words::tr("it is being controlled: it must be handed back first").to_owned()
}

/// Why the host's helper refused a screen's command, in the window's words: one someone
/// controls said as the row says it, unnamed (`olo-screen` tells an agent at length, and
/// can't say who), the rest as the host put it, its last full stop taken off for the
/// sentence it goes into.
fn host_refusal(why: &str) -> String {
    if olo_screen_pane::screens::says_controlled(why) {
        return controlled_said();
    }
    let said = failure_said(why.trim());
    said.strip_suffix('.').map(str::to_owned).unwrap_or(said)
}

/// What the host's helper said went wrong, in a window's words: its marks for a
/// terminal taken out (backticks, a typewriter's apostrophe), and what it says of
/// Chrome said for someone who never ran its command ("Chrome wasn't put here
/// (olo-chrome --olo-install: exit status: 127); Olo is, and `olo screen install` again
/// tries Chrome again" stood in the window as it came).
fn failure_said(why: &str) -> String {
    let plain = why.replace('`', "").replace('\'', "’");
    if plain.contains("Chrome wasn’t put here") {
        let status = plain.split("exit status: ").nth(1).and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()).filter(|n| !n.is_empty());
        return match status {
            // (The loader's status: Olo's launcher for Chrome couldn't start there, for
            // want of a library. An older helper says it so.)
            Some("127") => olo_kit::words::tr("Chrome couldn’t be put on the host yet: its installer can’t start there until the host has the libraries Olo’s programs need. Check Again puts it.").to_owned(),
            Some(n) => olo_kit::tr!("Chrome couldn’t be put on the host (its installer ended with status {}). Screens work without it.", n),
            None if plain.contains("couldn’t start") => {
                olo_kit::words::tr("Chrome couldn’t be put on the host yet: its installer can’t start there until the host has the libraries Olo’s programs need. Check Again puts it.").to_owned()
            }
            None => olo_kit::words::tr("Chrome couldn’t be put on the host. Screens work without it.").to_owned(),
        };
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_kit::WindowHandle;
    use std::time::{Duration, Instant};

    const SCREEN_TREE_HANG_GUARD: Duration = Duration::from_secs(60);

    fn screen_tree_ask<R: Send + 'static>(window: &WindowHandle<ArmadaApp>, f: impl FnOnce(&mut ArmadaApp, &mut Cx<ArmadaApp>) -> R + Send + 'static) -> R {
        let (tx, rx) = std::sync::mpsc::channel();
        window.update(move |view, cx| {
            let answer = f(view, cx);
            cx.after_flush(move |_| {
                let _ = tx.send(answer);
            });
        });
        rx.recv_timeout(SCREEN_TREE_HANG_GUARD).expect("screen window's looper answers")
    }

    /// The setting up is said from the lines the host's helper writes (`olo-rex-link
    /// screen install`, as `crates/rex-link/src/screens.rs` writes them): each step with
    /// how far along it is, what failed kept for the end, and the host's long last line
    /// (its whole state) not taken for a step. (The first cut read keys the helper never
    /// writes, and would have shown its JSON.)
    #[test]
    fn the_setting_up_is_said_from_what_the_helper_writes() {
        let mut install = Install { doing: String::new(), fraction: None, detail: String::new(), errors: Vec::new(), held: Vec::new(), stop: Arc::new(AtomicBool::new(false)), tick: None, phase: 0.0 };
        install.said(r#"{"doing":"downloading","fraction":0.412}"#);
        assert_eq!((install.doing.as_str(), install.fraction), ("Fetching Olo’s release", Some(0.412)));
        install.said(r#"{"installed":"0.9.141","changed":212}"#);
        assert_eq!((install.doing.as_str(), install.fraction), ("Olo 0.9.141 is on the host", Some(1.0)));
        install.said(r#"{"doing":"chrome"}"#);
        assert_eq!((install.doing.as_str(), install.fraction), ("Fetching Chrome", None));
        install.said("Fetching google-chrome-stable_current_x86_64.rpm");
        assert_eq!(install.detail, "Fetching google-chrome-stable_current_x86_64.rpm");
        install.said(r#"{"error":"a font with emoji wasn't put here (timed out)"}"#);
        install.said(r#"{"installed":"0.9.141","prefix":"/home/a/.local/share/olo/desktop","missing":[],"older":{},"software_drawing":true,"running":[]}"#);
        assert_eq!(install.errors, ["a font with emoji wasn't put here (timed out)"]);
        assert_eq!(install.doing, "Olo 0.9.141 is on the host");
    }

    /// A screen of the host's, stopped: what the pane needs to draw its head.
    struct Stopped(ScreenId);

    impl olo_screen_pane::ScreenSource for Stopped {
        fn id(&self) -> &ScreenId {
            &self.0
        }
        fn info(&self) -> ScreenInfo {
            ScreenInfo {
                id: self.0.clone(),
                title: None,
                state: ScreenState::Stopped,
                size: None,
                scale: 1.0,
                sound: false,
                started_ms: None,
                last_used_ms: None,
                disconnected_at_ms: None,
                actions: None,
                controlled: false,
                owner: None,
                capabilities: PaneCapabilities::local(&self.0.name),
            }
        }
        fn watch_live(&self, _: Vec<u64>, _: Box<dyn Fn(olo_screen_pane::LiveEvent) + Send + Sync>) -> Box<dyn olo_screen_pane::LiveHandle> {
            Box::new(olo_screen_pane::NoopHandle)
        }
        fn set_controlled(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn send_input(&self, _: Vec<olo_protocol::SyntheticEvent>) {}
        fn join_clipboard(&self) -> Option<Box<dyn Send>> {
            None
        }
        fn follow_history(&self, event: Box<dyn Fn(olo_screen_pane::HistoryEvent) + Send + Sync>) -> Box<dyn olo_screen_pane::HistoryHandle> {
            event(olo_screen_pane::HistoryEvent::loaded(Vec::new(), true, Arc::default()));
            Box::new(olo_screen_pane::NoopHandle)
        }
        fn frame_at(&self, _: u64) -> Result<Option<(u64, olo_screen_pane::Frame)>, String> {
            Ok(None)
        }
        fn export_video(&self, _: Option<&[usize]>, _: usize, _: &std::path::Path, _: &mut dyn FnMut(f32) -> bool) -> Result<olo_screen_pane::export::Made, String> {
            Err("not in this test".into())
        }
        fn start(&self) -> Result<ScreenInfo, String> {
            Ok(self.info())
        }
        fn stop(&self) -> Result<(), String> {
            Ok(())
        }
        fn clear_history(&self) -> Result<(), String> {
            Ok(())
        }
        fn rename(&self, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
    }

    /// A screen of the host's, running, that the pane can take control of: what is typed on
    /// it while it is controlled, kept.
    struct Controllable(ScreenId, Arc<std::sync::Mutex<Vec<olo_protocol::SyntheticEvent>>>);

    impl olo_screen_pane::ScreenSource for Controllable {
        fn id(&self) -> &ScreenId {
            &self.0
        }
        fn info(&self) -> ScreenInfo {
            ScreenInfo { state: ScreenState::Running, size: Some((1280, 800)), ..Stopped(self.0.clone()).info() }
        }
        fn watch_live(&self, _: Vec<u64>, _: Box<dyn Fn(olo_screen_pane::LiveEvent) + Send + Sync>) -> Box<dyn olo_screen_pane::LiveHandle> {
            Box::new(olo_screen_pane::NoopHandle)
        }
        fn set_controlled(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn send_input(&self, events: Vec<olo_protocol::SyntheticEvent>) {
            self.1.lock().unwrap().extend(events);
        }
        fn join_clipboard(&self) -> Option<Box<dyn Send>> {
            None
        }
        fn follow_history(&self, _: Box<dyn Fn(olo_screen_pane::HistoryEvent) + Send + Sync>) -> Box<dyn olo_screen_pane::HistoryHandle> {
            Box::new(olo_screen_pane::NoopHandle)
        }
        fn frame_at(&self, _: u64) -> Result<Option<(u64, olo_screen_pane::Frame)>, String> {
            Ok(None)
        }
        fn export_video(&self, _: Option<&[usize]>, _: usize, _: &std::path::Path, _: &mut dyn FnMut(f32) -> bool) -> Result<olo_screen_pane::export::Made, String> {
            Err("not in this test".into())
        }
        fn start(&self) -> Result<ScreenInfo, String> {
            Ok(self.info())
        }
        fn stop(&self) -> Result<(), String> {
            Ok(())
        }
        fn clear_history(&self) -> Result<(), String> {
            Ok(())
        }
        fn rename(&self, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
    }

    /// A screen is told the page's own width, its tabs folded into their pop-up or not: at
    /// a page 466 points wide, folded, its head is one row, Start Screen beside its name, as
    /// it is at 584 unfolded. (Fault: folded, no panel is round the page and it is told its
    /// own width, but the panel's 16 points were taken off it all the same: the screen was
    /// told 450, under the 460 where its head's buttons go to a row of their own, and the
    /// screen under them was weighed and drawn for 16 points less than it had: builder-6,
    /// folded-width.)
    /// A current host helper that supports per-agent screen state, control locks, and safe stop.
    fn current_helper_says() -> HelperSays {
        HelperSays {
            proto: 1,
            commands: Vec::new(),
            capabilities: vec!["screens-state".into(), "control-lock".into(), "stop-expected".into(), "delete-expected".into(), "clear-expected".into(), "history-purge".into()],
            host: olo_screen_pane::HostCapabilities {
                proto: 1,
                control_lock: true,
                stop_expected: true,
                delete_expected: true,
                clear_expected: true,
                history_purge: true,
                screens_state: true,
                ..Default::default()
            },
        }
    }

    #[test]
    fn a_screen_is_told_the_pages_width_folded_or_not() {
        use crate::projects::test_host::{ask, drawn_at};
        let _lint = olo_kit::lint::Lint::new();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 640.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let screen: HostScreen = serde_json::from_value(serde_json::json!({ "name": "web", "state": "stopped", "width": 1280, "height": 800, "scale": 1.0 })).unwrap();
        ask(&window, move |app, cx| {
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.tab = MainTab::Screens;
            app.screens_pane.helper = Helper::Ready(current_helper_says());
            app.screens_pane.status = Some(HostScreenStatus { installed: Some("0.1.0".into()), ..Default::default() });
            app.screens_pane.account = vec![screen];
            // This test inspects a stopped screen's layout; show stopped rows.
            app.screens_pane.show_stopped = true;
            app.screens_listed(cx);
            let pane = cx.new_view(|cx| ScreenPane::new(Tab::Live, cx));
            let source: Arc<dyn olo_screen_pane::ScreenSource> = Arc::new(Stopped(ScreenId::local("web")));
            pane.update(cx, |p, cx| p.set_source(Some(source), cx));
            app.screens_pane.pane = Some(pane);
            cx.invalidate();
        });
        // (Whether the tabs are folded, and how far under the screen's name, on its head,
        // Start Screen stands: centre to centre.)
        let start_under = |width: f32| {
            let found = |nodes: &[olo_kit_base::commands::UiNode]| nodes.iter().any(|n| n.role == "Heading" && n.name.as_deref() == Some("web")) && nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Start Screen"));
            let (nodes, folded) = drawn_at(&window, width, found);
            let middle = |role: &str, name: &str| nodes.iter().find(|n| n.role == role && n.name.as_deref() == Some(name)).map(|n| n.y + n.height / 2.0).unwrap();
            (folded, middle("Button", "Start Screen") - middle("Heading", "web"))
        };
        // Keep the workspace 490 points wide with or without the sidebar.
        let side = ask(&window, |app, _| app.side_pane.width());
        let ((open, unfolded), (shut, folded)) = (start_under(490.0 + side), start_under(490.0));
        assert!(shut && !open, "Section should show at 490 ({shut}) and give way to the sidebar at {} ({open})", 490. + side);
        assert!((folded - unfolded).abs() < 1.0, "Start Screen stands {folded} points under the screen's name folded, {unfolded} unfolded");
        window.close();
    }

    /// The Screens tab's parts come by the page's own width, its tabs folded into their
    /// pop-up or not: each at the width of page it comes at unfolded, folded too. Fill
    /// Password… from 444; Delete Screen… from 584; the list beside the screen, not over it,
    /// from 604. In Russian, whose tabs fold in a page as wide as the last of them: run alone,
    /// in a process of its own. (Fault: folded, the page was told its own width and each came
    /// by that less the panel's 16 points it hasn't, 16 points of page later than unfolded:
    /// found-6.)
    #[test]
    fn the_screens_parts_come_at_the_pages_width_folded_or_not() {
        use crate::projects::test_host::{alone_in, ask, folded_shows};
        if !alone_in("ru", "screens_tab::tests::the_screens_parts_come_at_the_pages_width_folded_or_not") {
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 640.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let screen: HostScreen = serde_json::from_value(serde_json::json!({ "name": "web", "state": "stopped", "width": 1280, "height": 800, "scale": 1.0 })).unwrap();
        ask(&window, move |app, cx| {
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.tab = MainTab::Screens;
            app.screens_pane.helper = Helper::Ready(current_helper_says());
            app.screens_pane.status = Some(HostScreenStatus { installed: Some("0.1.0".into()), ..Default::default() });
            app.screens_pane.account = vec![screen];
            // This test inspects a stopped screen's layout; show stopped rows.
            app.screens_pane.show_stopped = true;
            app.screens_listed(cx);
            let pane = cx.new_view(|cx| ScreenPane::new(Tab::Live, cx));
            let source: Arc<dyn olo_screen_pane::ScreenSource> = Arc::new(Stopped(ScreenId::local("web")));
            pane.update(cx, |p, cx| p.set_source(Some(source), cx));
            app.screens_pane.pane = Some(pane);
            cx.invalidate();
        });
        let button = |name: &'static str| move |nodes: &[olo_kit_base::commands::UiNode]| nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr(name)));
        let (fill, delete) = (button("Fill Password…"), button("Delete Screen…"));
        // (Beside, the list is its own 216 points, and the screen's name right of it.)
        let beside = |nodes: &[olo_kit_base::commands::UiNode]| {
            let row = nodes.iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|name| name.starts_with("web")));
            let name = nodes.iter().find(|n| n.role == "Heading" && n.name.as_deref() == Some("web"));
            row.zip(name).is_some_and(|(row, name)| row.width < 216.0 && name.x >= row.x + row.width)
        };
        folded_shows(&window, 680.0, &[(448.0, "Fill Password…", &fill), (588.0, "Delete Screen…", &delete), (608.0, "the list beside the screen", &beside)]);
        window.close();
    }

    /// What the host's shell was asked, as the screens' tests record it.
    type Asked = Arc<std::sync::Mutex<Vec<String>>>;

    /// A daemon's listing of an agent's screen `name`, of project `tree`: `NAME@RUN`, as the
    /// daemon names one in an agent's sandbox.
    fn agents_screen(name: &str, tree: &str, running: bool) -> RemoteScreenInfo {
        serde_json::from_value(serde_json::json!({
            "screen_id": format!("{name}@r{}", name.len()), "name": name, "width": 1280, "height": 800, "scale_pct": 100,
            "running": running, "created_at": 1_765_000_000_000_i64, "runtime": "/run/user/1000/olo-armada/e/r", "tree_id": tree
        }))
        .unwrap()
    }

    /// One of the account's own screens, in no project.
    fn accounts_screen(name: &str, running: bool) -> HostScreen {
        serde_json::from_value(serde_json::json!({ "name": name, "state": if running { "running" } else { "stopped" }, "width": 1280, "height": 800, "scale": 1.0 })).unwrap()
    }

    /// The app on its Screens tab, project website shown, its host's helper there and each
    /// command asked of it answered by `answer` (whether it went well, and its words) and
    /// recorded. The daemon lists website's shop, web and mail running (mail controlled by
    /// the person) and api stopped, and billing's ledger running; the account has scratch,
    /// stopped, in no project. Docs is a project with none.
    fn screens_on_a_host(answer: impl Fn(&str) -> (bool, String) + Send + Sync + 'static) -> (WindowHandle<ArmadaApp>, Asked, crate::test_dir::TestDir) {
        let (window, asked, dir) = screens_window(None, answer);
        screen_tree_ask(&window, |app, cx| {
            app.screens = vec![
                agents_screen("web", "website", true),
                agents_screen("mail", "website", true),
                agents_screen("shop", "website", true),
                agents_screen("api", "website", false),
                agents_screen("ledger", "billing", true),
            ];
            let mail = agents_screen("mail", "website", true).screen_id;
            app.screens_pane.agent_told.insert(mail.clone(), HostScreen { controlled: true, ..accounts_screen(&mail, true) });
            app.screens_pane.account = vec![accounts_screen("scratch", false)];
            app.screens_listed(cx);
        });
        (window, asked, dir)
    }

    fn screens_window(saved: Option<SavedWindowState>, answer: impl Fn(&str) -> (bool, String) + Send + Sync + 'static) -> (WindowHandle<ArmadaApp>, Asked, crate::test_dir::TestDir) {
        use crate::projects::test_host::project;
        let dir = crate::test_dir::TestDir::new("screens-tab-test");
        let sock = dir.join("d.sock");
        let asked: Asked = Arc::default();
        let kept = asked.clone();
        crate::transport::test_roads::shell_answers(&sock, move |command| {
            kept.lock().unwrap().push(command.to_owned());
            answer(command)
        });
        let shell = crate::transport::test_roads::shell(&sock);
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(saved, config, cx));
        screen_tree_ask(&window, move |app, _| {
            app.connecting = true;
            app.trees = vec![project("website", "website", 4), project("billing", "billing", 1), project("docs", "docs", 1)];
            app.active_tree = Some("website".into());
            app.tab = MainTab::Screens;
            let helper = current_helper_says();
            app.screens_pane.caps.set_probed_caps(helper.host.clone());
            app.screens_pane.helper = Helper::Ready(helper);
            app.screens_pane.status = Some(HostScreenStatus { installed: Some("0.1.0".into()), ..Default::default() });
            app.screens_pane.opener = Some(Arc::new(ArmadaScreens::new(shell)));
        });
        (window, asked, dir)
    }

    fn push_tree_screens(window: &WindowHandle<ArmadaApp>) {
        screen_tree_ask(window, |app, cx| {
            let agent = |handle: &str, terminal| -> AgentView {
                serde_json::from_value(serde_json::json!({
                    "agent_id": handle, "handle": handle, "tree_id": "website", "cli": CliKind::Command,
                    "cwd": "/home/dana", "state": AgentState::Idle, "updated_at": 0,
                    "role": if terminal { Some(TERMINAL_ROLE) } else { None }
                }))
                .unwrap()
            };
            app.agents = vec![agent("builder", false), agent("terminal", true)];
            app.tab = MainTab::Agent;
            app.connecting = false;
            let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.status = Some(crate::projects::test_host::status(true));
            app.ever_connected = true;
            app.screens_pane.account = vec![accounts_screen("unowned", true)];
            let screen = |id: &str, owner: &str, title: &str, running, tree: &str| RemoteScreenInfo { screen_id: id.into(), assigned_agent: Some(owner.into()), ..agents_screen(title, tree, running) };
            let screens = vec![
                screen("same@a", "builder", "Shared name", true, "website"),
                screen("same@t", "terminal", "Shared name", true, "website"),
                screen("other@b", "builder", "Elsewhere", true, "billing"),
                screen("kept-1@a", "builder", "Kept one", false, "website"),
                screen("kept-2@a", "builder", "Kept two", false, "website"),
                screen("kept-3@a", "builder", "Kept three", false, "website"),
            ];
            app.screens_pane.agent_told.insert("same@t".into(), HostScreen { controlled: true, ..accounts_screen("same@t", true) });
            for _ in 0..2 {
                app.handle(Msg::Push(Box::new(ServerPush::ScreensUpdated(screens.clone()))), cx);
            }
        });
    }

    fn tree_says(window: &WindowHandle<ArmadaApp>, name: &str) -> bool {
        olo_kit::lint::nodes(window).iter().any(|node| node.name.as_deref().is_some_and(|said| said.contains(name)))
    }

    fn screen_tree_click(window: &WindowHandle<ArmadaApp>, needle: &str, button: olo_kit::MouseButton, inset: f32) {
        let nodes = olo_kit::lint::nodes(window);
        let row = nodes
            .iter()
            .find(|n| n.name.as_deref() == Some(needle))
            .or_else(|| nodes.iter().find(|n| n.name.as_deref().is_some_and(|s| s.contains(needle))))
            .unwrap_or_else(|| panic!("no node for {needle}"));
        let at = point(px(row.x + inset), px(row.y + row.height / 2.0));
        let plain = olo_kit::Modifiers::default();
        screen_tree_ask(window, move |_, cx| cx.headless_move(at, None, plain)).recv_timeout(SCREEN_TREE_HANG_GUARD).expect("the display moves over the screen row");
        for down in [true, false] {
            screen_tree_ask(window, move |_, cx| cx.headless_button_with(at, button, down, plain)).recv_timeout(SCREEN_TREE_HANG_GUARD).expect("the display handles the screen row click");
        }
        screen_tree_ask(window, |_, _| ());
    }

    /// Set Up Agent Screens asks the host for the daemon's release from the repository the
    /// daemon says publishes it, the official one or a fork's, never the repository this
    /// desktop's own Olo came from: a fork's tags exist only in the fork. A daemon that
    /// names none leaves the choice to the host's helper.
    #[test]
    fn set_up_asks_for_the_daemons_release_from_the_daemons_repository() {
        let (send, installs) = std::sync::mpsc::channel::<String>();
        let send = std::sync::Mutex::new(send);
        let (window, _, dir) = screens_window(None, move |command| {
            if command.contains(" screen 'install'") {
                let _ = send.lock().unwrap().send(command.to_owned());
            }
            (true, "olo-ended:0\n".into())
        });
        for (repo, asked) in [(Some("dana/olo"), " '--repo' 'dana/olo'"), (Some("benmyles/olo"), " '--repo' 'benmyles/olo'"), (None, "")] {
            let sock = dir.join("d.sock");
            screen_tree_ask(&window, move |app, cx| {
                let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
                app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
                app.screens_pane.host = Some("local".into());
                app.screens_pane.install = None;
                app.status = Some(DaemonStatus { is_release: true, release_tag: Some("v2026.12.14.3".into()), release_repo: repo.map(str::to_owned), ..crate::projects::test_host::status(true) });
                app.screens_message(ScreensMsg::SetUp, cx);
            });
            let command = installs.recv_timeout(SCREEN_TREE_HANG_GUARD).expect("Set Up asked the host's helper to install Olo");
            assert!(command.contains(&format!(" screen 'install' '--tag' 'v2026.12.14.3'{asked} 2>&1")), "daemon's repository {repo:?}: {command}");
        }
    }

    #[test]
    fn a_stopped_screens_stats_and_passwords_tabs_open_when_pressed() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, _, _dir) = screens_on_a_host(|_| (true, String::new()));
        screen_tree_ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        screen_tree_click(&window, "scratch (stopped)", olo_kit::MouseButton::Left, 24.0);
        let shown = || screen_tree_ask(&window, |app, cx| app.screens_pane.pane.as_ref().unwrap().read(cx).shown_tab());
        assert_eq!(shown(), Tab::History);
        for want in [Tab::Stats, Tab::Passwords] {
            let label = olo_kit::words::tr(want.label());
            let nodes = olo_kit::lint::nodes(&window);
            assert!(!nodes.iter().any(|n| n.role == "Tab" && n.name.as_deref() == Some("Live")));
            let tab = nodes.iter().find(|n| n.role == "Tab" && n.name.as_deref() == Some(label)).expect("the stopped screen offers this tab");
            screen_tree_click(&window, label, olo_kit::MouseButton::Left, tab.width / 2.0);
            assert_eq!(shown(), want, "pressing {label} kept the pane on another tab");
            assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Tab" && n.name.as_deref() == Some(label) && n.selected == Some(true)));
        }
        window.close();
    }

    fn stopped_screen_with_vault_sheet() -> (WindowHandle<ArmadaApp>, crate::test_dir::TestDir) {
        let (window, _, dir) = screens_on_a_host(|_| (true, String::new()));
        screen_tree_ask(&window, |app, cx| {
            app.screens_message(ScreensMsg::ShowStopped(true), cx);
            app.screens_select("api@r3", cx);
            app.sheet = InlineSheet::FillScreenVault;
            app.screen_fill = Some((app.current_screen().unwrap().screen_id, Some(VaultSnapshot::default())));
            cx.invalidate();
        });
        (window, dir)
    }

    #[test]
    fn the_vault_actions_line_up_in_russian() {
        use crate::projects::test_host::{alone_in, drawn_sized};
        if !alone_in("ru", "screens_tab::tests::the_vault_actions_line_up_in_russian") {
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::current().code, "ru");
        let (window, _dir) = stopped_screen_with_vault_sheet();
        for (width, height) in [(618.0, 357.0), (1060.0, 680.0)] {
            let (nodes, _) = drawn_sized(&window, width, height, |nodes| nodes.iter().any(|n| n.name.as_deref() == Some(olo_kit::tr!("Check Focused Field"))));
            let button = |name| nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr(name)) && !n.offscreen).unwrap();
            let (check, cancel, fill) = (button("Check Focused Field"), button("Cancel"), button("Type It"));
            assert!(check.y + check.height < cancel.y && cancel.y == fill.y);
            assert_eq!(check.x, cancel.x, "at {width} pt");
            assert!(cancel.x + cancel.width < fill.x && fill.x + fill.width <= check.x + check.width);
        }
        window.close();
    }

    #[test]
    fn the_german_screen_header_keeps_the_name_and_folds_the_screenshot() {
        if !crate::projects::test_host::alone_in("de", "screens_tab::tests::the_german_screen_header_keeps_the_name_and_folds_the_screenshot") {
            return;
        }
        let mut lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::current().code, "de");
        // The pane beside a Vault sheet in a horizontal third, a wide pane
        // and one whose second row can hold only the Screen menu.
        for (width, show_shot, show_start) in [(482.0, false, true), (750.0, true, true), (250.0, false, false)] {
            let options = olo_kit::WindowOptions::new("Agent Screens", width, 134.0);
            let nodes = lint.tree_after(
                &options,
                |cx| {
                    let mut pane = ScreenPane::new(Tab::History, cx);
                    pane.set_source(Some(Arc::new(Stopped(ScreenId::local("review")))), cx);
                    pane
                },
                |_, _| (),
            );
            let button = |name| nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr(name)));
            let title = nodes.iter().find(|n| n.role == "Heading" && n.name.as_deref() == Some("review")).expect("the screen name beside the monitor");
            let start = button("Start Screen");
            let menu = button("Screen").expect("Screen menu");
            let shot = button("Take Screenshot…");
            assert_eq!((shot.is_some(), start.is_some()), (show_shot, show_start));
            assert!(menu.x + menu.width <= width);
            if let Some(start) = start {
                assert!(title.x + title.width < shot.unwrap_or(start).x && start.x + start.width < menu.x);
            }
        }
    }

    #[test]
    fn a_stopped_screen_shows_whole_tab_names_beside_the_vault_sheet_in_a_quarter() {
        use crate::projects::test_host::drawn_sized;
        let _lint = olo_kit::lint::Lint::new();
        let (window, _dir) = stopped_screen_with_vault_sheet();
        let (nodes, _) = drawn_sized(&window, 618.0, 357.0, |nodes| nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Check Focused Field")));
        let cuts = screen_tree_ask(&window, |_, cx| cx.cut_texts());
        for name in ["History", "Stats", "Vault Passwords"] {
            assert!(nodes.iter().any(|n| n.role == "Tab" && n.name.as_deref() == Some(name) && !n.offscreen), "missing {name}");
            assert!(!cuts.iter().any(|(_, text)| text.as_ref() == name), "{name} was shortened beside the sheet");
        }
        window.close();
    }

    #[test]
    fn a_refused_vault_fill_keeps_the_actions_in_short_tiles() {
        use crate::projects::test_host::drawn_sized;
        use olo_screen_fill_wire::{Refusal, Report};

        const NAME: &str = "Review the storefront";
        let _lint = olo_kit::lint::Lint::new();
        let (window, _, _dir) = screens_on_a_host(|_| (true, String::new()));
        screen_tree_ask(&window, |app, cx| {
            app.screens.iter_mut().find(|s| s.screen_id == "web@r3").unwrap().name = NAME.into();
            app.screens_select("web@r3", cx);
            let id = app.current_screen().unwrap().screen_id;
            let item = serde_json::from_value(serde_json::json!({
                "tree_id": "website", "item_id": "shop", "title": "Storefront", "category": "login",
                "created_by": "dana", "created_at": 0, "updated_at": 0
            }))
            .unwrap();
            let vault = VaultSnapshot { tree_id: "website".into(), shared_with_project: true, items: vec![item], ..Default::default() };
            app.sheet = InlineSheet::FillScreenVault;
            app.screen_fill = Some((id.clone(), None));
            app.handle(Msg::ScreenFillItems(app.fill_asked, Ok((id, vault))), cx);
            app.handle(Msg::FillTargetChecked(app.fill_target_ticket, Err(Report::refused(Refusal::DeliveryUnknown))), cx);
        });
        // A quarter, a horizontal half and a horizontal third of a 1280 × 800 desktop.
        for (width, height) in [(618.0, 356.0), (1254.0, 356.0), (1254.0, 226.0)] {
            let (nodes, _) = drawn_sized(&window, width, height, |nodes| nodes.iter().any(|n| n.name.as_deref() == Some(olo_kit::tr!("Check Focused Field"))));
            let title = olo_kit::tr!("Type a Password into “{}”", NAME);
            let heading = nodes.iter().find(|n| n.name.as_deref() == Some(&title)).expect("the sheet names the screen");
            assert!(!heading.offscreen && heading.y + heading.height <= height);
            let cuts = screen_tree_ask(&window, |_, cx| cx.cut_texts());
            assert!(!cuts.iter().any(|(_, text)| text.as_ref() == title), "the sheet cut {title} at {width}");
            for label in ["Check Focused Field", "Cancel", "Type It"] {
                let button = nodes
                    .iter()
                    .find(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr(label)))
                    .unwrap_or_else(|| panic!("{width} × {height} lost {label}"));
                assert!(button.y + button.height <= height && button.height >= m::CONTROL_HEIGHT && !button.offscreen, "{width} × {height}: {button:?}");
            }
        }
        screen_tree_ask(&window, |app, cx| {
            app.screens.iter_mut().find(|s| s.screen_id == "web@r3").unwrap().name = NAME.repeat(6);
            cx.invalidate();
        });
        let full = olo_kit::tr!("Type a Password into “{}”", NAME.repeat(6));
        let (nodes, _) = drawn_sized(&window, 618.0, 356.0, |nodes| nodes.iter().any(|n| n.name.as_deref() == Some(&full)));
        assert!(screen_tree_ask(&window, |_, cx| cx.cut_texts()).iter().any(|(_, text)| text.as_ref() == full), "missing title tip");
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("Type It") && !n.offscreen && n.y + n.height <= 356.0));
        screen_tree_click(&window, olo_kit::tr!("Cancel"), olo_kit::MouseButton::Left, 12.0);
        assert!(!crate::projects::test_host::shows(&window, olo_kit::tr!("Check Focused Field")));
        window.close();
    }

    #[test]
    fn a_stopped_screens_empty_history_fits_the_horizontal_tiles() {
        let mut lint = olo_kit::lint::Lint::new();
        let title = "Nothing has been done on this screen yet. Its actions show here as an agent takes them.";
        for height in [112.0, 178.0] {
            let options = olo_kit::WindowOptions::new("Screen History", 716.0, height);
            let stopped = |cx: &mut Cx<ScreenPane>| {
                let mut pane = ScreenPane::new(Tab::History, cx);
                pane.set_source(Some(Arc::new(Stopped(ScreenId::local("dana-review")))), cx);
                pane
            };
            let nodes = lint.tree_after(&options, stopped, |_, _| ());
            assert!(nodes.iter().any(|node| node.name.as_deref() == Some(title)), "the empty recording was never shown");
            let found = lint.window(&options, stopped);
            let overflow = found.iter().filter(|finding| finding.kind == "overflow" && finding.text.contains("Nothing has been done")).collect::<Vec<_>>();
            assert!(overflow.is_empty(), "{height} pt pane: {overflow:?}");
        }
    }

    #[test]
    fn the_vault_explanation_fits_the_passwords_tab_in_a_horizontal_third() {
        const CASE: &str = "OLO_ARMADA_PASSWORDS_TILE_TEST";
        let language = std::env::var(CASE).ok();
        if language.is_none() {
            let test = "screens_tab::tests::the_vault_explanation_fits_the_passwords_tab_in_a_horizontal_third";
            for language in ["de", "ru"] {
                let run = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", test, "--nocapture", "--test-threads", "1"])
                    .env(CASE, language)
                    .env("OLO_LANGUAGE", language)
                    .output()
                    .unwrap();
                let out = String::from_utf8_lossy(&run.stdout);
                assert!(run.status.success() && out.contains("1 passed"), "{language}: {out}{}", String::from_utf8_lossy(&run.stderr));
            }
            return;
        }
        let mut lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::current().code, language.as_deref().unwrap());
        let title = olo_kit::tr!("Passwords Come from the Vault");
        let detail = crate::vault_tab::VaultReach::Project.screens();
        let options = olo_kit::WindowOptions::new("Screen Passwords", 690.0, 132.0);
        let stopped = move |cx: &mut Cx<ScreenPane>| {
            let mut pane = ScreenPane::new(Tab::Passwords, cx);
            pane.set_source(Some(Arc::new(Stopped(ScreenId::local("dana-review")))), cx);
            let mut info = pane.info().unwrap().clone();
            info.capabilities.passwords = PasswordsMode::Elsewhere { title: title.into(), detail: detail.into() };
            pane.update_info(info, cx);
            pane.set_tab(Tab::Passwords, cx);
            pane
        };
        let nodes = lint.tree_after(&options, stopped, |_, _| ());
        assert!(nodes.iter().any(|node| node.name.as_deref() == Some(title)), "the Passwords title was never shown");
        assert!(nodes.iter().any(|node| node.name.as_deref() == Some(detail)), "the project Vault explanation was never shown");
        let overflow: Vec<_> = lint.window(&options, stopped).into_iter()
            .filter(|found| found.kind == "overflow" && (found.text.contains(title) || found.text.contains(detail)))
            .collect();
        assert!(overflow.is_empty(), "{overflow:?}");
    }

    #[test]
    fn a_stopped_screen_names_this_computer_and_named_hosts_in_german() {
        if !crate::projects::test_host::alone_in("de", "screens_tab::tests::a_stopped_screen_names_this_computer_and_named_hosts_in_german") {
            return;
        }
        let mut lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::current().code, "de");
        let options = olo_kit::WindowOptions::new("Agent Screens", 750.0, 400.0);
        for (here, host, expected) in [(true, "Dieser Computer", "Gestoppt auf diesem Computer"), (false, "Werkstatt", "Gestoppt auf Werkstatt")] {
            let nodes = lint.tree_after(
                &options,
                move |cx| {
                    let mut pane = ScreenPane::new(Tab::History, cx);
                    pane.set_source(Some(Arc::new(Stopped(ScreenId::host("fixture", host, "review")))), cx);
                    let mut info = pane.info().unwrap().clone();
                    info.capabilities = PaneCapabilities::remote_default();
                    info.capabilities.on_this_computer = here;
                    pane.update_info(info, cx);
                    pane
                },
                |_, _| (),
            );
            assert!(nodes.iter().any(|node| node.name.as_deref() == Some(expected)), "{expected:?} missing from {nodes:?}");
        }
    }

    #[test]
    fn screen_push_nests_both_owners_and_uses_the_tree_stopped_and_fold_rules() {
        use crate::sidebar_filter::RowKey;
        use olo_kit::MouseButton::Left;
        let _lint = olo_kit::lint::Lint::new();
        let (window, _, _dir) = screens_on_a_host(|_| (true, String::new()));
        push_tree_screens(&window);
        let rows = || {
            screen_tree_ask(&window, |app, _| {
                app.side_rows
                    .iter()
                    .filter_map(|row| if let RowKey::Screen(id) = &row.key { Some((id.clone(), row.parent.as_ref().and_then(RowKey::as_agent).map(str::to_owned), row.depth)) } else { None })
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(rows(), [("same@a".into(), Some("builder".into()), 1), ("same@t".into(), Some("terminal".into()), 1),]);
        assert!(tree_says(&window, "Shared name · 1280 × 800 · running · builder"));
        assert!(tree_says(&window, "Shared name · 1280 × 800 · running · terminal"));
        assert!(tree_says(&window, "3 stopped, hidden"));
        screen_tree_ask(&window, |app, cx| app.handle(Msg::SidebarShowStopped(true), cx));
        assert_eq!(rows().iter().map(|(id, _, _)| id.as_str()).collect::<Vec<_>>(), ["same@a", "kept-1@a", "kept-3@a", "kept-2@a", "same@t"]);

        screen_tree_ask(&window, |app, cx| app.handle(Msg::ToggleFold(RowKey::Agent("builder".into()), false), cx));
        assert_eq!(rows().len(), 1, "the parent's latch folds its screens");
        assert!(tree_says(&window, "4 screens"));
        screen_tree_ask(&window, |app, cx| {
            app.handle(Msg::SidebarShowStopped(false), cx);
            app.handle(Msg::SidebarFiltered("state:stopped".into()), cx);
        });
        assert_eq!(rows().len(), 3, "a stopped search reveals all matching individual screens and their owner");
        assert!(tree_says(&window, "Kept two · 1280 × 800 · stopped · builder"));
        screen_tree_ask(&window, |app, cx| app.handle(Msg::SidebarFiltered(String::new()), cx));
        assert_eq!(rows().len(), 1, "clearing search restores the owner's fold");
        screen_tree_ask(&window, |app, cx| app.handle(Msg::ToggleFold(RowKey::Agent("builder".into()), false), cx));
        screen_tree_click(&window, "Show", Left, 16.0);
        assert_eq!(rows().len(), 5, "Show lists every stopped screen without its own subgroup");
        window.close();
    }

    #[test]
    fn choosing_a_tree_screen_reveals_its_exact_run_on_live_and_menu_actions_keep_their_target() {
        use olo_kit::MouseButton::{Left, Right};
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = screens_on_a_host(|_| (true, String::new()));
        push_tree_screens(&window);
        screen_tree_ask(&window, |app, cx| {
            app.screens_message(ScreensMsg::Filtered("unowned".into()), cx);
            app.screens_pane.pane.as_ref().unwrap().update(cx, |p, cx| p.set_tab(Tab::History, cx));
        });
        screen_tree_click(&window, "Shared name · 1280 × 800 · running · builder", Left, 24.0);
        assert_eq!(
            screen_tree_ask(&window, |app, cx| {
                let p = app.screens_pane.pane.as_ref().unwrap().read(cx);
                (app.tab, app.screens_pane.selected_name(), p.shown_tab(), p.controlling())
            }),
            (MainTab::Screens, Some("same@a".into()), Tab::Live, false)
        );

        let settings = |window: &WindowHandle<ArmadaApp>| {
            screen_tree_ask(window, |_, cx| {
                let menu = olo_kit::menu::shown(cx).expect("screen row menu");
                ["screens.stop", "screens.delete", "screens.take-control"].map(|command| menu.find_action(command).unwrap().enabled)
            })
        };
        screen_tree_click(&window, "Shared name · 1280 × 800 · running · terminal", Right, 24.0);
        assert_eq!(settings(&window), [false, false, false], "another person controls this screen");
        screen_tree_ask(&window, |app, cx| {
            app.handle(Msg::SidebarShowStopped(true), cx);
            app.screens_message(ScreensMsg::ShowStopped(true), cx);
            app.screens_message(ScreensMsg::Filtered(String::new()), cx);
        });
        screen_tree_click(&window, "Kept two · 1280 × 800 · stopped · builder", Right, 24.0);
        assert_eq!(settings(&window), [false, true, false]);
        let pane_menu = screen_tree_ask(&window, |app, cx| {
            let row = app.screens_pane.row_of("kept-2@a").expect("the tab shows the screen chosen from the tree");
            app.screens_message(ScreensMsg::Context(row, point(px(400.0), px(350.0))), cx);
            let menu = olo_kit::menu::shown(cx).unwrap();
            ["screens.stop", "screens.delete", "screens.take-control"].map(|command| menu.find_action(command).unwrap().enabled)
        });
        assert_eq!(pane_menu, [false, true, false]);
        screen_tree_click(&window, "Kept two · 1280 × 800 · stopped · builder", Right, 24.0);
        assert!(screen_tree_ask(&window, |app, cx| {
            app.screens_select("same@a", cx); // A selection change while the captured menu is open.
            assert_eq!(app.screens_pane.selected_name().as_deref(), Some("same@a"));
            olo_kit::menu::choose_shown(cx, "screens.delete")
        }));
        assert!(tree_says(&window, "Delete the Screen “Kept two”?"));
        assert!(asked.lock().unwrap().iter().all(|command| !command.contains("'delete'")));
        screen_tree_ask(&window, |app, cx| app.handle(Msg::ExecuteConfirm, cx));
        let until = Instant::now() + SCREEN_TREE_HANG_GUARD;
        loop {
            if asked.lock().unwrap().iter().any(|command| command.contains("'delete'")) {
                break;
            }
            assert!(Instant::now() < until, "the confirmed delete never reached the host");
            std::thread::yield_now();
        }
        let commands = asked.lock().unwrap();
        assert!(
            commands.iter().any(|command| command.contains("screen-relay --once 'a'") && command.contains("'delete' 'kept-2' '--expected-started' '0' '--expected-last-used' '0'")),
            "{commands:?}"
        );
        window.close();
    }

    #[test]
    fn a_stopped_screen_in_a_quarter_shows_its_page_and_keeps_its_selection() {
        use crate::projects::test_host::drawn_sized;
        let _lint = olo_kit::lint::Lint::new();
        let open = |saved| {
            let (window, _, dir) = screens_window(saved, |_| (true, String::new()));
            screen_tree_ask(&window, |app, cx| {
                app.config.active_host_id = Some("example.org".into());
                app.connected_host_id = app.config.active_host_id.clone();
                app.screens_pane.host = app.connected_host_id.clone();
                app.screens = vec![agents_screen("api", "website", false), agents_screen("web", "website", false)];
                app.screens_message(ScreensMsg::ShowStopped(true), cx);
                app.screens_listed(cx);
            });
            drawn_sized(&window, 734.0, 374.0, |_| true);
            (window, dir)
        };
        let (window, _dir) = open(None);
        let nodes = olo_kit::lint::nodes(&window);
        let right = |label: &str| nodes.iter().rev().find(|n| n.name.as_deref() == Some(label)).map(|n| n.x + n.width).unwrap();
        assert!((right("Filter") - right("Fill Password…")).abs() < 1.0);
        screen_tree_click(&window, "web (stopped)", olo_kit::MouseButton::Left, 24.0);
        screen_tree_click(&window, "Vault Passwords", olo_kit::MouseButton::Left, 24.0);
        let (nodes, _) = drawn_sized(&window, 734.0, 374.0, |_| true);
        let title = nodes.iter().find(|n| n.name.as_deref() == Some("Passwords Come from the Vault")).unwrap();
        assert!(!title.offscreen && title.height > 0.0, "the tab hid its text: {title:?}");
        assert!(tree_says(&window, "Show Screens"));
        drawn_sized(&window, 734.0, 800.0, |_| true);
        assert!(tree_says(&window, "web (stopped)") && tree_says(&window, "Passwords Come from the Vault") && !tree_says(&window, "Show Screens"));
        drawn_sized(&window, 734.0, 374.0, |_| true);
        let saved = screen_tree_ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        window.close();

        let (restored, _dir) = open(Some(saved));
        assert!(tree_says(&restored, "Show Screens"));
        assert!(olo_kit::lint::nodes(&restored).iter().any(|n| n.role == "Heading" && n.name.as_deref() == Some("web") && !n.offscreen));
        restored.close();
    }

    #[test]
    fn compact_screens_open_from_the_tree_and_list_and_keep_the_selection_when_back() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, _, _dir) = screens_on_a_host(|_| (true, String::new()));
        push_tree_screens(&window);
        screen_tree_ask(&window, |app, cx| {
            cx.resize_window(size(px(618.0), px(357.0)));
            app.side_pane.show_pane();
            cx.invalidate();
        });
        let until = Instant::now() + SCREEN_TREE_HANG_GUARD;
        while screen_tree_ask(&window, |_, cx| cx.resize_pending()) {
            assert!(Instant::now() < until, "the quarter viewport never arrived");
            std::thread::yield_now();
        }
        let click = |name| screen_tree_click(&window, name, olo_kit::MouseButton::Left, 24.0);
        let assert_preview = || {
            let buttons = olo_kit::lint::nodes(&window).iter().filter(|n| n.role == "Button").filter_map(|n| n.name.clone()).collect::<Vec<_>>();
            assert_eq!(buttons.iter().filter(|n| n.as_str() == "Show Screens").count(), 1, "{buttons:?}");
            assert!(buttons.iter().all(|n| n != "Show Agents"), "the preview has a second back control: {buttons:?}");
            assert!(!tree_says(&window, "Shared name (builder"), "the compact list still covers the screen");
        };
        click("Shared name · 1280 × 800 · running · builder");
        assert_preview();
        screen_tree_click(&window, "Show Screens", olo_kit::MouseButton::Left, 10.0);
        assert!(tree_says(&window, "Shared name (builder"));
        assert_eq!(screen_tree_ask(&window, |app, _| app.screens_pane.selected_name()), Some("same@a".into()));

        // Return opens the already selected row again, and so does clicking that same row.
        screen_tree_ask(&window, |_, cx| cx.headless_key("enter")).recv_timeout(SCREEN_TREE_HANG_GUARD).expect("the display opens the selected screen");
        screen_tree_ask(&window, |_, _| ());
        assert_preview();
        screen_tree_click(&window, "Show Screens", olo_kit::MouseButton::Left, 10.0);
        click("Shared name (builder");
        assert_preview();
        screen_tree_click(&window, "Show Screens", olo_kit::MouseButton::Left, 10.0);
        screen_tree_click(&window, "Show Agents", olo_kit::MouseButton::Left, 10.0);
        click("Shared name · 1280 × 800 · running · builder");
        assert_preview();

        screen_tree_ask(&window, |_, cx| cx.resize_window(size(px(500.0), px(325.0))));
        let until = Instant::now() + SCREEN_TREE_HANG_GUARD;
        while screen_tree_ask(&window, |_, cx| cx.resize_pending()) {
            assert!(Instant::now() < until, "the narrower viewport never arrived");
            std::thread::yield_now();
        }
        assert_preview();
        window.close();
    }

    #[test]
    fn the_screens_tab_counts_a_terminals_running_screen_once() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, _, _dir) = screens_on_a_host(|_| (true, String::new()));
        let tell = |account_has_same_name| {
            screen_tree_ask(&window, move |app, cx| {
                let terminal = RemoteScreenInfo { assigned_agent: Some("dana-shell".into()), ..agents_screen("proofs", "website", true) };
                let kept = |name: &str| RemoteScreenInfo { screen_id: name.into(), name: name.into(), ..Default::default() };
                let mut screens = vec![terminal, kept("archive")];
                if account_has_same_name {
                    screens.push(kept("proofs"));
                }
                app.screens_pane.account = vec![accounts_screen("proofs", false), accounts_screen("archive", false)];
                app.handle(Msg::Push(Box::new(ServerPush::ScreensUpdated(screens))), cx);
            })
        };
        tell(false);
        assert!(tree_says(&window, "1 running · 1 stopped, hidden"));
        screen_tree_ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        assert!(!tree_says(&window, "proofs (stopped)"));
        assert!(tree_says(&window, "archive (stopped)"));
        tell(true);
        assert!(tree_says(&window, "proofs (stopped)"), "the daemon lists a distinct same-named account screen");
        assert!(tree_says(&window, "1 running · 3 screens"));
        window.close();
    }

    /// The screens' rows the window shows, in order, by the first word of each.
    fn rows_shown(window: &WindowHandle<ArmadaApp>) -> Vec<String> {
        crate::projects::test_host::ask(window, |_, _| ());
        let names = ["web", "mail", "shop", "api", "ledger", "scratch"];
        let mut rows: Vec<_> = olo_kit::lint::nodes(window).into_iter().filter(|n| n.role == "Row" && n.name.as_deref().and_then(|n| n.split(' ').next()).is_some_and(|w| names.contains(&w))).collect();
        rows.sort_by_key(|n| n.row);
        rows.iter().map(|n| n.name.as_deref().unwrap_or_default().split(' ').next().unwrap_or_default().to_owned()).collect()
    }

    /// Whether the window says `words`, in a node's name or within one.
    fn says(window: &WindowHandle<ArmadaApp>, words: &str) -> bool {
        crate::projects::test_host::ask(window, |_, _| ());
        olo_kit::lint::nodes(window).iter().any(|n| n.name.as_deref().is_some_and(|n| n.contains(words)))
    }

    /// The row of screen `name` pressed with `button`, `modifiers` held (a Shift- or ⌘-click).
    fn press_row(window: &WindowHandle<ArmadaApp>, name: &str, button: olo_kit::MouseButton, modifiers: olo_kit::Modifiers) {
        use crate::projects::test_host::{WAIT, ask};
        let nodes = olo_kit::lint::nodes(window);
        let row = nodes.iter().find(|n| n.role == "Row" && n.name.as_deref().and_then(|n| n.split(' ').next()) == Some(name)).unwrap_or_else(|| panic!("no row {name}"));
        let at = olo_kit::point(olo_kit::px(row.x + 24.0), olo_kit::px(row.y + row.height / 2.0));
        ask(window, move |_, cx| cx.headless_move(at, None, modifiers)).recv_timeout(WAIT).expect("the display thread takes the move");
        ask(window, move |_, cx| cx.headless_button_with(at, button, true, modifiers)).recv_timeout(WAIT).expect("the display thread takes the press");
        ask(window, move |_, cx| cx.headless_button_with(at, button, false, modifiers)).recv_timeout(WAIT).expect("the display thread takes the release");
        ask(window, |_, _| ());
    }

    /// What the app says once the host has answered what it was asked (its toast), within
    /// the tests' bound.
    fn said_once_done(window: &WindowHandle<ArmadaApp>) -> (String, bool) {
        let until = std::time::Instant::now() + crate::projects::test_host::WAIT;
        loop {
            if let Some(said) = crate::projects::test_host::ask(window, |app, _| app.screens_pane.busy.is_none().then(|| app.toast.clone()).flatten()) {
                return said;
            }
            assert!(std::time::Instant::now() < until, "the host's answers never came");
            std::thread::yield_now();
        }
    }

    #[test]
    fn reconnect_keeps_screens_visible_when_the_previous_helper_fails_late() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, _, dir) = screens_on_a_host(|_| (true, String::new()));
        let shell = crate::transport::test_roads::shell(&dir.join("d.sock"));
        assert_eq!(rows_shown(&window), ["mail", "shop", "web"]);
        screen_tree_ask(&window, move |app, cx| {
            let pane = &mut app.screens_pane;
            let previous = Arc::downgrade(pane.opener.as_ref().unwrap());
            pane.reconnected();
            pane.opener = Some(Arc::new(ArmadaScreens::new(shell)));
            pane.helper = Helper::Ready(current_helper_says());
            app.screens_listed(cx);
            app.screens_message(ScreensMsg::HelperPut(previous, Err("SSH closed".into())), cx);
        });
        assert_eq!(rows_shown(&window), ["mail", "shop", "web"], "the previous connection hid the new one's screens");
        window.close();
    }

    /// The Agent Screens tab lists the project shown's screens, then the account's under
    /// "Not in a project"; another project's never, only counted. Each project keeps its
    /// own selection across a switch. A project with none says so and how many are in
    /// others. A screen selected for Delete that is another project's by the time it is
    /// confirmed is refused, and the host asked nothing. (Faults: every project's screens
    /// listed together, Ben 2026-12-10; another project's screen left selected and acted
    /// on after a switch.)
    #[test]
    fn the_tab_lists_the_project_shown_s_screens_and_keeps_each_project_s_selection() {
        use crate::projects::test_host::ask;
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = screens_on_a_host(|_| (true, String::new()));
        // This test exercises stopped screens (api, scratch) alongside running ones; turn Show Stopped on.
        ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        let none = olo_kit::Modifiers::default();
        assert_eq!(rows_shown(&window), ["mail", "shop", "web", "api", "scratch"], "not website's, running first, then the account's");
        assert!(says(&window, "Not in a project"), "no heading over the account's screens");
        press_row(&window, "api", olo_kit::MouseButton::Left, none);
        let to = |tree: &'static str| ask(&window, move |app, cx| app.set_active_tree(Some(tree.into()), cx));
        to("billing");
        assert_eq!(rows_shown(&window), ["ledger", "scratch"]);
        assert_eq!(ask(&window, |app, _| app.screens_pane.selected_name()), Some("ledger@r6".to_owned()), "billing's first isn't selected, or website's api still is");
        to("website");
        assert_eq!(ask(&window, |app, _| app.screens_pane.selected_name()), Some("api@r3".to_owned()), "website's selection wasn't kept");

        // (A project with none: said, with how many are in the others, never their names.)
        to("docs");
        assert_eq!(rows_shown(&window), ["scratch"]);
        assert!(says(&window, "No screens in docs") && says(&window, "5 in other projects"), "docs' empty part says nothing");
        ask(&window, |app, cx| {
            app.screens_pane.account.clear();
            app.screens_listed(cx);
        });
        assert!(says(&window, "No Agent of docs Has a Screen") && says(&window, "5 screens are in other projects."), "an empty tab says nothing of the others");
        assert!(!says(&window, "ledger") && !says(&window, "web"), "another project's screen is named");
        ask(&window, |app, cx| {
            app.screens_pane.account = vec![accounts_screen("scratch", false)];
            app.screens_listed(cx);
        });
        assert_eq!(ask(&window, |app, _| app.screens_pane.selected_name()), Some("scratch".to_owned()), "a screen come again after none was listed isn't selected");

        // (Delete asked of api, which is billing's by the time it is confirmed: refused.)
        ask(&window, |app, cx| {
            app.screens_pane.account = vec![accounts_screen("scratch", false)];
            app.set_active_tree(Some("website".into()), cx);
        });
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Delete, cx));
        assert!(says(&window, "Delete the Screen “api”?"), "Delete asked nothing");
        ask(&window, |app, cx| {
            for s in app.screens.iter_mut().filter(|s| s.name == "api") {
                s.tree_id = Some("billing".into());
            }
            app.screens_listed(cx);
            app.message(Msg::ExecuteConfirm, cx);
        });
        assert_eq!(said_once_done(&window), ("api wasn’t deleted: it is another project’s.".to_owned(), true));
        assert!(asked.lock().unwrap().is_empty(), "the host was asked: {:?}", asked.lock().unwrap());
        window.close();
    }

    /// Several screens selected as Tracker selects files: a Shift-click a range (the
    /// heading between left out), a ⌘-click one more or one less, ⇧↓ on from the last
    /// (across the heading), Select All every one. With several the pane says how many,
    /// and the menu bar's and a row's menus say how many each command acts on. A right-click
    /// outside the selection selects that row alone first; within it, keeps it. (Faults: one
    /// screen at a time, Ben 2026-12-10; a heading counted as a screen; a row's menu acting
    /// on a selection the row isn't in.)
    #[test]
    fn several_screens_are_selected_by_mouse_and_keys_and_the_menus_say_how_many() {
        use crate::projects::test_host::{WAIT, ask};
        use olo_kit::{Modifiers, MouseButton};
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = screens_on_a_host(|_| (true, String::new()));
        // This test selects stopped screens (api, scratch) across the heading; turn Show Stopped on.
        ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        let picked = |window: &WindowHandle<ArmadaApp>| ask(window, |app, _| app.screens_pane.picked.iter().map(|id| id.split('@').next().unwrap_or_default().to_owned()).collect::<Vec<_>>());
        let bar = |window: &WindowHandle<ArmadaApp>| -> Vec<(String, bool)> {
            let mut menus = ask(window, |app, cx| app.menus(cx));
            olo_kit::menu::resolve(&mut menus, true);
            let screen = menus.into_iter().find(|m| m.title.as_ref() == "Screen").expect("no Screen menu in the bar");
            screen.items.iter().filter_map(|i| if let olo_kit::menu::MenuItem::Action(a) = i { Some((a.label.to_string(), a.enabled)) } else { None }).collect()
        };
        let key = |keys: &'static str| ask(&window, move |_, cx| cx.headless_key(keys)).recv_timeout(WAIT).expect("the display thread takes the key");
        let (plain, shift, command) = (Modifiers::default(), Modifiers { shift: true, ..Default::default() }, Modifiers { platform: true, ..Default::default() });

        press_row(&window, "api", MouseButton::Left, plain);
        press_row(&window, "scratch", MouseButton::Left, shift);
        assert_eq!(picked(&window), ["api", "scratch"], "the range took the heading, or not both");
        press_row(&window, "Not", MouseButton::Right, plain);
        assert_eq!(picked(&window), ["api", "scratch"], "a right-click on the heading changed the selection");
        assert!(ask(&window, |_, cx| olo_kit::menu::shown(cx)).is_none(), "a heading opened a menu");
        assert!(says(&window, "2 Screens Selected"));
        assert_eq!(bar(&window), [("Stop 2 Screens".to_owned(), false), ("Delete 2 Screens…".to_owned(), true), ("Take Control…".to_owned(), false)]);
        press_row(&window, "web", MouseButton::Left, command);
        assert_eq!(picked(&window), ["web", "api", "scratch"]);
        assert_eq!(bar(&window), [("Stop 1 of 3 Screens".to_owned(), true), ("Delete 2 of 3 Screens…".to_owned(), true), ("Take Control…".to_owned(), false)]);
        press_row(&window, "api", MouseButton::Left, command);
        assert_eq!(picked(&window), ["web", "scratch"], "⌘-click didn't take one out");

        press_row(&window, "web", MouseButton::Left, plain);
        key("shift-down");
        key("shift-down");
        assert_eq!(picked(&window), ["web", "api", "scratch"], "⇧↓ didn't go on across the heading");
        ask(&window, |app, cx| app.message(Msg::RunCommand("terminal.select_all".into()), cx));
        assert_eq!(picked(&window), ["mail", "shop", "web", "api", "scratch"], "Select All didn't select every screen listed");
        assert!(says(&window, "5 Screens Selected") && says(&window, "1 of them is being controlled"), "the pane doesn't say how many, or the one someone controls");
        assert_eq!(bar(&window), [("Stop 2 of 5 Screens".to_owned(), true), ("Delete 2 of 5 Screens…".to_owned(), true), ("Take Control…".to_owned(), false)], "mail, controlled, counted as one Stop stops");

        // (A row's menu: within the selection, the selection's; outside it, that row alone.)
        press_row(&window, "web", MouseButton::Right, plain);
        let shown = ask(&window, |_, cx| olo_kit::menu::shown(cx)).expect("no menu on the row");
        let labels: Vec<String> = shown.items.iter().filter_map(|i| if let olo_kit::menu::MenuItem::Action(a) = i { Some(a.label.to_string()) } else { None }).collect();
        assert_eq!(labels, ["Stop 2 of 5 Screens", "Delete 2 of 5 Screens…", "Take Control…"]);
        // (Another row's menu, opened over it, puts this one away.)
        press_row(&window, "web", MouseButton::Left, plain);
        press_row(&window, "shop", MouseButton::Left, shift);
        press_row(&window, "scratch", MouseButton::Right, plain);
        assert_eq!(picked(&window), ["scratch"], "a right-click outside the selection didn't select its row alone");
        let shown = ask(&window, |_, cx| olo_kit::menu::shown(cx)).expect("no menu on the row");
        let items: Vec<(String, bool)> = shown.items.iter().filter_map(|i| if let olo_kit::menu::MenuItem::Action(a) = i { Some((a.label.to_string(), a.enabled)) } else { None }).collect();
        assert_eq!(items, [("Stop Screen".to_owned(), false), ("Delete Screen…".to_owned(), true), ("Take Control…".to_owned(), false)]);
        window.close();
    }

    /// Stop and Delete act on each screen selected that they fit, one after another, one
    /// refused never stopping the rest: what was done and each refusal said once, by name
    /// and why. One the person controls is never asked of the host. Delete asks once,
    /// naming five and how many more. (Faults: one host refusal ended the rest; a
    /// controlled screen stopped from a selection; a confirmation that didn't say what
    /// goes.)
    #[test]
    fn stop_and_delete_act_on_each_screen_selected_and_say_each_refusal() {
        use crate::projects::test_host::ask;
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = screens_on_a_host(|command| match command.contains("'shop") {
            true => (false, "olo-screen: screen shop: its desktop didn't answer in 10 s.\n".into()),
            false => (true, String::new()),
        });
        // This test deletes stopped screens (api, scratch, s1..s7); turn Show Stopped on.
        ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        let commands = |asked: &Asked| -> Vec<String> {
            asked.lock().unwrap().drain(..).map(|c| ["stop", "delete"].iter().find(|v| c.contains(&format!("'{v}'"))).map_or(c.clone(), |v| format!("{v} {}", ["web", "mail", "shop", "api", "scratch", "s1", "s2", "s3", "s4", "s5", "s6", "s7"].iter().find(|n| c.contains(&format!("'{n}")) ).unwrap_or(&"?")))).collect()
        };
        ask(&window, |app, cx| app.message(Msg::RunCommand("terminal.select_all".into()), cx));
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Stop, cx));
        let (said, failed) = said_once_done(&window);
        assert_eq!(commands(&asked), ["stop shop", "stop web"], "not each running one but mail, in turn");
        assert_eq!(said, "Stopped 1 screen. shop wasn’t stopped: olo-screen: screen shop: its desktop didn’t answer in 10 s. mail wasn’t stopped: it is being controlled: it must be handed back first.");
        assert!(failed);

        // (Delete: asked once, naming them; then each.)
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Delete, cx));
        assert!(says(&window, "Delete 2 screens?") && says(&window, "The histories and pictures of api and scratch will be deleted."), "the confirmation doesn't say what goes");
        assert!(commands(&asked).is_empty(), "deleted before it was confirmed");
        ask(&window, |app, cx| app.message(Msg::ExecuteConfirm, cx));
        assert_eq!(said_once_done(&window), ("Deleted 2 screens.".to_owned(), false));
        assert_eq!(commands(&asked), ["delete api", "delete scratch"]);

        // (Nine: five named, and how many more.)
        ask(&window, |app, cx| {
            app.screens_pane.account.extend((1..=7).map(|n| accounts_screen(&format!("s{n}"), false)));
            app.screens_listed(cx);
            app.message(Msg::RunCommand("terminal.select_all".into()), cx);
            app.screens_message(ScreensMsg::Delete, cx);
        });
        assert!(says(&window, "Delete 9 screens?") && says(&window, "The histories and pictures of api, s1, s2, s3, s4 and 4 more will be deleted."), "nine aren't named five and how many more");
        ask(&window, |app, cx| app.message(Msg::CancelConfirm, cx));
        assert!(commands(&asked).is_empty());
        window.close();
    }

    /// Delete, confirmed once the screens chosen changed on the host: one started again
    /// meanwhile and one gone from the host are each refused, by name and why, and the host is
    /// asked nothing of either. (Faults: a screen running again deleted, session and all,
    /// though Delete was asked of it stopped; one gone meanwhile said nothing.)
    #[test]
    fn delete_refuses_a_screen_started_again_or_gone_since_it_was_asked() {
        use crate::projects::test_host::ask;
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = screens_on_a_host(|_| (true, String::new()));
        // This test deletes stopped screens (api, scratch); turn Show Stopped on.
        ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        let (plain, shift) = (olo_kit::Modifiers::default(), olo_kit::Modifiers { shift: true, ..Default::default() });
        press_row(&window, "api", olo_kit::MouseButton::Left, plain);
        press_row(&window, "scratch", olo_kit::MouseButton::Left, shift);
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Delete, cx));
        assert!(says(&window, "Delete 2 screens?"), "Delete asked nothing");
        ask(&window, |app, cx| {
            for s in app.screens.iter_mut().filter(|s| s.name == "api") {
                s.running = true;
            }
            app.screens_pane.account.clear();
            app.screens_listed(cx);
            app.message(Msg::ExecuteConfirm, cx);
        });
        assert_eq!(said_once_done(&window), ("api wasn’t deleted: it was started again. scratch wasn’t deleted: it is no longer on the host.".to_owned(), true));
        assert!(asked.lock().unwrap().is_empty(), "the host was asked: {:?}", asked.lock().unwrap());
        window.close();
    }

    #[test]
    fn an_old_host_cannot_confirm_a_delete_that_leaves_pictures() {
        use crate::projects::test_host::ask;
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = screens_on_a_host(|_| (true, String::new()));
        ask(&window, |app, cx| {
            let mut old = current_helper_says().host;
            old.history_purge = false;
            app.screens_pane.caps = Arc::new(HostProtocolCache::fixed(old));
            app.screens_message(ScreensMsg::ShowStopped(true), cx);
        });
        press_row(&window, "api", olo_kit::MouseButton::Left, olo_kit::Modifiers::default());
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Delete, cx));
        let (words, failed) = said_once_done(&window);
        assert!(failed && words.contains("again to delete a screen from here."), "{words}");
        assert!(!says(&window, "Delete the Screen “api”?"));
        assert!(asked.lock().unwrap().is_empty());
        window.close();
    }

    /// Who controls a screen, said as this window knows it: "you" in the row of the one its
    /// own pane controls; of one controlled elsewhere (another person's app, a viewer on the
    /// host), that it is being controlled, in its row, in the count of several selected and
    /// in Stop's refusal, the host's own refusal too (in `olo-screen`'s words, as it prints
    /// them). While the pane controls its screen, the bar's Select All chord goes to the
    /// screen, not the list; Select All chosen from the menu selects the list. (Faults: "you
    /// control it" said of someone else's control; the host's refusal of a controlled screen
    /// said in the helper's words for an agent, once they changed.)
    #[test]
    fn a_screen_is_yours_only_where_this_window_controls_it() {
        use crate::projects::test_host::{WAIT, ask};
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = screens_on_a_host(|command| match command.contains("'web") {
            true => (false, format!("olo-screen: {}\n", olo_screen_pane::screens::controlled_answer("web@r3"))),
            false => (true, String::new()),
        });
        let picked = |window: &WindowHandle<ArmadaApp>| ask(window, |app, _| app.screens_pane.picked.iter().map(|id| id.split('@').next().unwrap_or_default().to_owned()).collect::<Vec<_>>());
        let rows = |window: &WindowHandle<ArmadaApp>| -> Vec<String> {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window).into_iter().filter(|n| n.role == "Row").filter_map(|n| n.name).filter(|n| n.starts_with("mail")).collect()
        };
        let select_all = || ask(&window, |app, cx| app.message(Msg::RunCommand("terminal.select_all".into()), cx));
        // (mail is controlled, not from this window.)
        assert!(rows(&window).iter().any(|r| r.contains("being controlled")) && !says(&window, "you control it"), "mail's row: {:?}", rows(&window));
        select_all();
        assert!(says(&window, "1 of them is being controlled: it can be stopped once it is handed back."), "the count of several doesn't say one is controlled");
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Stop, cx));
        assert_eq!(
            said_once_done(&window),
            ("Stopped 1 screen. web wasn’t stopped: it is being controlled: it must be handed back first. mail wasn’t stopped: it is being controlled: it must be handed back first.".to_owned(), true)
        );

        // (The bar's Select All chord, as it is now: with the list's, it selects every screen.)
        let chord = ask(&window, |app, cx| {
            let mut menus = app.menus(cx);
            olo_kit::menu::resolve(&mut menus, true);
            let keys = menus.iter().flat_map(|m| m.items.iter()).find_map(|i| match i {
                olo_kit::MenuItem::Action(a) if a.command.as_str() == "terminal.select_all" && a.enabled => a.shortcut,
                _ => None,
            });
            keys.map(|s| format!("{}{}", if s.command { "ctrl-" } else { "" }, olo_kit::keys::key_name(s.key).unwrap_or_default()))
        })
        .expect("Select All has no keys, or is off");
        let press_chord = |chord: String| {
            ask(&window, move |_, cx| cx.headless_key(&chord)).recv_timeout(WAIT).expect("the display thread takes the chord");
            ask(&window, |_, _| ());
        };
        press_row(&window, "mail", olo_kit::MouseButton::Left, olo_kit::Modifiers::default());
        press_chord(chord.clone());
        // Select All selects visible rows only (stopped api and scratch stay hidden by default).
        assert_eq!(picked(&window), ["mail", "shop", "web"], "the chord isn't Select All's");

        // (mail controlled from this window's own pane: "you", and the chord typed on it.)
        press_row(&window, "mail", olo_kit::MouseButton::Left, olo_kit::Modifiers::default());
        let typed: Arc<std::sync::Mutex<Vec<olo_protocol::SyntheticEvent>>> = Arc::default();
        let on_screen = typed.clone();
        let took = ask(&window, move |app, cx| {
            let pane = app.screens_pane.pane.as_ref().expect("mail is shown in the pane");
            let source: Arc<dyn olo_screen_pane::ScreenSource> = Arc::new(Controllable(ScreenId::local("mail@r4"), on_screen));
            pane.update(cx, |p, cx| {
                p.set_source(Some(source), cx);
                p.take_control(cx);
            });
            pane.read(cx).controlling()
        });
        assert!(took, "the pane didn't take control of mail");
        assert!(rows(&window).iter().any(|r| r.contains("you control it")), "mail's row: {:?}", rows(&window));
        press_chord(chord);
        assert_eq!(picked(&window), ["mail"], "the chord selected the list while the screen is controlled");
        assert!(typed.lock().unwrap().iter().any(|e| matches!(e, olo_protocol::SyntheticEvent::Key { key: 30, pressed: true })), "the screen wasn't sent A: {:?}", typed.lock().unwrap());
        select_all();
        assert_eq!(picked(&window), ["mail", "shop", "web"], "Select All chosen from the menu didn't select the visible list");
        window.close();
    }

    /// Status ▸ Fleet tows behind a ship the screens of that agent of this project alone, and
    /// moors at the quay those of this project's terminals alone: billing has a b-1 and a t-1
    /// with screens of their own, which website's Fleet never shows. (Faults: billing's
    /// b-1's screen towed behind website's b-1; billing's t-1's moored at website's quay.)
    #[test]
    fn the_fleet_shows_this_project_s_agents_screens_alone() {
        use crate::projects::test_host::ask;
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = screens_on_a_host(|_| (true, String::new()));
        ask(&window, |app, cx| {
            let agent = |handle: &str, role: Option<&str>| -> AgentView {
                serde_json::from_value(serde_json::json!({
                    "agent_id": handle, "handle": handle, "tree_id": "website", "cli": olo_armada_proto::CliKind::Claude, "cwd": "/var/tmp",
                    "state": olo_armada_proto::AgentState::Idle, "updated_at": 0, "role": role
                }))
                .unwrap()
            };
            let of = |name: &str, tree: &str, agent: &str| RemoteScreenInfo { assigned_agent: Some(agent.into()), ..agents_screen(name, tree, true) };
            app.agents = vec![agent("b-1", None), agent("t-1", Some(olo_armada_proto::TERMINAL_ROLE))];
            app.screens = vec![of("web", "website", "b-1"), of("ledger", "billing", "b-1"), of("mail", "website", "t-1"), of("audit", "billing", "t-1")];
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Fleet;
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        let mut barges: Vec<String> = olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "Button").filter_map(|n| n.name).filter(|n| n.ends_with("’s screen")).collect();
        barges.sort();
        assert_eq!(barges, ["mail: t-1’s screen", "web: b-1’s screen"], "not this project's screens alone");
        window.close();
    }

    /// The line where a project with no screens of its own would list them holds its words
    /// whole in a longer language at the list's width, beside the screen and with the page's
    /// tabs folded: the words on either side of the project's name drawn whole, and the count
    /// under it; the name alone cut, in its middle, drawn with its start, its "…" and its end
    /// inside the list. A project of twenty letters, in German, whose words come before the
    /// name, and in Japanese, whose words come after it; each run alone, in a process of its
    /// own. (Faults: "No agent of Website has a screen." cut at its end at the list's 216
    /// points, and in German for every name; the name given the line's whole width, run past
    /// the list and clipped there with its end lost, or the words after it pushed out.)
    #[test]
    fn the_empty_projects_line_holds_its_words_whole_in_german_and_japanese() {
        use crate::projects::test_host::{WAIT, alone_in, ask, drawn_at, project};
        const TEST: &str = "screens_tab::tests::the_empty_projects_line_holds_its_words_whole_in_german_and_japanese";
        if !alone_in("de", TEST) {
            alone_in("ja", TEST);
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = screens_on_a_host(|_| (true, String::new()));
        // Keep the account's stopped screen visible so the empty project row renders above Not in a project.
        ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        let template = olo_kit::words::tr("No screens in {}");
        assert!(["Keine Bildschirme in {}", "{} の画面はありません"].contains(&template), "not in German or Japanese: no catalog in Olo's data? {template}");
        let name = "Zahlungsverkehr Nord";
        ask(&window, |app, cx| {
            app.trees.push(project("kasse", name, 1));
            app.set_active_tree(Some("kasse".into()), cx);
        });
        let (before, after) = template.split_once("{}").map(|(b, a)| (b.trim(), a.trim())).unwrap();
        let other = olo_kit::words::count(5, "1 in another project", "{n} in other projects");
        let whole = format!("{} {other}", template.replacen("{}", name, 1));
        for width in [1060.0, 490.0] {
            let (nodes, folded) = drawn_at(&window, width, |nodes| nodes.iter().any(|n| n.role == "Row" && n.name.as_deref() == Some(whole.as_str())));
            assert_eq!(folded, width < 500.0, "the tabs aren't as meant at {width}");
            // (What the line draws, as the review reads it: each run of words drawn whole
            // inside what holds it, none clipped there.)
            let row = nodes.into_iter().find(|n| n.role == "Row" && n.name.as_deref() == Some(whole.as_str())).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            window.with(move |cx| {
                let _ = tx.send(olo_kit::review::drawn_lines(cx).into_iter().filter(|(_, y, _)| *y >= row.y && *y < row.y + row.height).map(|(words, _, _)| words).collect::<Vec<_>>());
            });
            let drawn = rx.recv_timeout(WAIT).expect("the window's looper answers");
            for words in [before, after, other.as_str()].into_iter().filter(|w| !w.is_empty()) {
                assert!(drawn.contains(&words.to_owned()), "at {width}, “{words}” isn't drawn whole: {drawn:?}");
            }
            let cut_in_its_middle = |shown: &str| shown.split_once('…').is_some_and(|(start, end)| !start.is_empty() && !end.is_empty() && name.starts_with(start) && name.ends_with(end));
            let shown: Vec<&String> = drawn.iter().filter(|d| d.as_str() == name || cut_in_its_middle(d)).collect();
            assert_eq!(shown.len(), 1, "at {width}, the name isn't drawn once, whole or cut in its middle inside the list: {drawn:?}");
            if width > 1000.0 {
                assert!(cut_in_its_middle(shown[0]), "beside the screen, the name must be cut in its middle, or the case tests nothing: {shown:?}");
            }
        }
        window.close();
    }

    /// Request 136: Agent Screens hides stopped screens by default, says how many are hidden
    /// in the header and empty state, keeps a chosen screen visible when it stops until
    /// another is chosen, searches by screen name and assigned agent, excludes hidden stopped
    /// screens from Select All, and persists Show Stopped separately from the sidebar.
    #[test]
    fn screens_hide_stopped_by_default_filter_select_all_and_persist() {
        use crate::projects::test_host::ask;
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = screens_on_a_host(|_| (true, String::new()));

        // Default: Show Stopped is off; running screens (mail, shop, web) show, stopped (api, scratch) hidden.
        assert!(!ask(&window, |app, _| app.screens_pane.show_stopped()));
        assert_eq!(rows_shown(&window), ["mail", "shop", "web"], "stopped screens must be hidden by default");
        assert!(says(&window, "3 running · 2 stopped, hidden"), "header must report hidden stopped count");

        // Select All selects ONLY the 3 visible running screens, never the 2 hidden stopped ones.
        ask(&window, |app, cx| app.message(Msg::RunCommand("terminal.select_all".into()), cx));
        let picked: Vec<String> = ask(&window, |app, _| app.screens_pane.picked.iter().map(|id| id.split('@').next().unwrap_or_default().to_owned()).collect());
        assert_eq!(picked, ["mail", "shop", "web"], "Select All must never select hidden stopped screens");

        // Search by screen name and by assigned agent narrows the list.
        ask(&window, |app, cx| {
            if let Some(s) = app.screens.iter_mut().find(|s| s.name == "shop") {
                s.assigned_agent = Some("b-checkout".into());
            }
            app.screens_message(ScreensMsg::Filtered("b-checkout".into()), cx);
        });
        assert_eq!(rows_shown(&window), ["shop"], "search must match assigned agent handle");
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Filtered("web".into()), cx));
        assert_eq!(rows_shown(&window), ["web"], "search must match screen name");
        ask(&window, |app, cx| app.screens_message(ScreensMsg::Filtered(String::new()), cx));

        // Choosing a running screen then stopping it keeps that screen visible until another is chosen.
        press_row(&window, "web", olo_kit::MouseButton::Left, olo_kit::Modifiers::default());
        ask(&window, |app, cx| {
            if let Some(s) = app.screens.iter_mut().find(|s| s.name == "web") {
                s.running = false;
            }
            app.screens_listed(cx);
        });
        assert!(rows_shown(&window).contains(&"web".to_owned()), "chosen screen must stay visible when it stops");
        press_row(&window, "shop", olo_kit::MouseButton::Left, olo_kit::Modifiers::default());
        assert!(!rows_shown(&window).contains(&"web".to_owned()), "stopped screen must hide once another is chosen");

        // When every screen is stopped, empty state says so with a Show Stopped button.
        ask(&window, |app, cx| {
            for s in &mut app.screens {
                s.running = false;
            }
            app.screens_pane.agent_told.clear();
            app.screens_pane.picked.clear();
            app.screens_pane.kept_stopped = None;
            app.screens_listed(cx);
        });
        assert!(rows_shown(&window).is_empty());
        assert!(says(&window, "0 running · 5 stopped, hidden"), "all-stopped header count");
        assert!(says(&window, "All Screens Are Stopped"), "all-stopped empty state title");
        assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Show Stopped")), "all-stopped empty state must offer Show Stopped");

        // Turning on Show Stopped reveals all 5 screens and persists across project switch + restart,
        // independently of sidebar_show_stopped.
        ask(&window, |app, cx| app.screens_message(ScreensMsg::ShowStopped(true), cx));
        assert_eq!(rows_shown(&window), ["api", "mail", "shop", "web", "scratch"]);
        assert!(!ask(&window, |app, _| app.sidebar_show_stopped), "Screens Show Stopped must stay independent of sidebar");
        ask(&window, |app, cx| app.set_active_tree(Some("billing".into()), cx));
        assert!(ask(&window, |app, _| app.screens_pane.show_stopped()), "Show Stopped persists across project switch");
        let saved: SavedWindowState = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        assert!(saved.screens_show_stopped);
        assert!(!saved.sidebar_show_stopped);
        window.close();

        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let restored = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(Some(saved), config, cx));
        assert!(ask(&restored, |app, _| app.screens_pane.show_stopped()), "Screens Show Stopped survives restart");
        assert!(!ask(&restored, |app, _| app.sidebar_show_stopped), "sidebar Show Stopped stays off");
        restored.close();
    }

    /// Boundary test for the Agent Screens tab update prompt:
    /// - an Olo bundle without per-agent screen state (`screens-state`) is offered the update
    ///   naming its version, the target version, and the isolation reason in one sentence;
    /// - a current bundle with per-agent screen state and control/stop capabilities hides it;
    /// - running screens holding the update are named explicitly and never reloaded.
    #[test]
    fn screens_tab_update_prompt_boundary_and_hold() {
        // 1. Current Olo with per-agent state and matching release: prompt hidden.
        let mut hp_cur = olo_armada_proto::HostPiecesStatus {
            daemon_release: Some("v2026.12.10.3".into()),
            daemon_release_version: None,
            is_release: true,
            screens: olo_armada_proto::HostPieceInfo {
                name: "Agent Screens".into(),
                installed: true,
                release: Some("v2026.12.10.3".into()),
                version: None,
                target_release: Some("v2026.12.10.3".into()),
                sync: olo_armada_proto::PieceSyncState::Current,
            },
            screens_isolate: true,
            pool: olo_armada_proto::HostPieceInfo::default(),
            helper: olo_armada_proto::HostPieceInfo::default(),
            skills: olo_armada_proto::HostPieceInfo::default(),
            pending_updates: Vec::new(),
        };
        let prompt_for = |pieces: &olo_armada_proto::HostPiecesStatus| compute_screens_update_prompt(&ScreensUpdateCheck {
            host_pieces: Some(pieces),
            installed_version: Some("2026.12.10.3"),
            helper_screens_state: true,
            helper_can_control: true,
            helper_stop_expected: true,
            target_release: Some("v2026.12.10.3"),
            target_repo: Some("benmyles/olo"),
            live_held_by: &[],
            running_screens: &[],
        });
        assert!(prompt_for(&hp_cur).is_none());
        hp_cur.screens.sync = olo_armada_proto::PieceSyncState::Pending { reason: "different publisher".into() };
        assert_eq!(prompt_for(&hp_cur).unwrap().title, "Update Agent Screens from benmyles/olo");
        hp_cur.screens.release = Some("v2026.12.11".into());
        hp_cur.screens.sync = olo_armada_proto::PieceSyncState::Failed { reason: "another release".into() };
        assert!(prompt_for(&hp_cur).is_none(), "retry would downgrade Agent Screens");

        // 2. Stale Olo (v2026.12.07) lacking per-agent screen state: offered update with version,
        // target version, and isolation reason (even when can_control and stop_expected are true!).
        let prompt = compute_screens_update_prompt(&ScreensUpdateCheck {
            host_pieces: None,
            installed_version: Some("2026.12.07-9951366e"),
            helper_screens_state: false,
            helper_can_control: true,
            helper_stop_expected: true,
            target_release: Some("v2026.12.10.3"),
            target_repo: Some("benmyles/olo"),
            live_held_by: &[],
            running_screens: &[],
        })
        .expect("stale screens bundle without per-run state must be offered update");
        assert_eq!(prompt.title, "Update Agent Screens (v2026.12.07 → v2026.12.10.3)");
        assert!(prompt.detail.contains("v2026.12.07") && prompt.detail.contains("v2026.12.10.3"), "{}", prompt.detail);
        assert!(prompt.detail.contains("keeps each agent’s screens apart"), "{}", prompt.detail);
        assert!(!prompt.detail.contains("9951366e"), "must not expose raw hash: {}", prompt.detail);
        assert!(prompt.held_by.is_empty());

        // 3. Running screen holds update: named explicitly and never reloads running screens.
        hp_cur.screens.release = Some("v2026.12.07".into());
        hp_cur.screens.sync = olo_armada_proto::PieceSyncState::Held { screens: vec!["qa@r1".into(), "web".into()] };
        hp_cur.screens_isolate = false;
        let held = compute_screens_update_prompt(&ScreensUpdateCheck {
            host_pieces: Some(&hp_cur),
            installed_version: Some("2026.12.07"),
            helper_screens_state: false,
            helper_can_control: true,
            helper_stop_expected: true,
            target_release: Some("v2026.12.10.3"),
            target_repo: Some("benmyles/olo"),
            live_held_by: &[],
            running_screens: &["qa@r1".into(), "web".into()],
        })
        .expect("held update must still be shown");
        assert_eq!(held.held_by, vec!["qa@r1", "web"]);
        assert!(held.detail.contains("qa@r1, web"), "{}", held.detail);
        assert!(!held.detail.contains("under-screens"), "must never offer reloading running screens");
    }
}
