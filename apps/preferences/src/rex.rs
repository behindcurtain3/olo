//! Olo Rex Client's pane: everything of the app's that is set, in one
//! place (Ben, 2026-12-01: "all the different settings etc are spread
//! out in different panels, windows, menu items etc it's crazy
//! complicated. please change it so that the only place to open
//! settings/preferences is by going to the "Olo Rex Client >
//! Preferences..." … everything should be in there organized with a left
//! sidebar"). Its sections (`panel::Panel::sections`), each a [`Page`]
//! here:
//!
//! - **General**: what the app tells the person of its agents, and
//!   typing over a slow link.
//! - **Appearance**: the terminals' text and colours, and where a
//!   window's tabs are (`term_look`; the app's Settings menu, until
//!   then). What a window shows or hides (its sidebar, its panes'
//!   headers) stays in the app's View menu.
//! - **Agents**: Keep It Going (its message, how long an agent is quiet
//!   first, how many times; the app's Agents ▸ Settings… window, until
//!   then).
//! - **Hosts**: the hosts it knows, how the connection to each stands
//!   (and Connect, Disconnect), and what the sessions of each may ask
//!   this computer to do; failed connections first.
//! - **Ports**, **Remote Access**, **Diagnostics**: what stands now, not
//!   what is set: the ports forwarded here and listened on, this
//!   computer's server reached from the person's other devices, and what
//!   the app and its server are. The app says them and `rex_hosts` draws
//!   them (`rex_live`); they were windows of the app's own until
//!   2026-12-02 (Ben: "all the host management etc for olo rex client
//!   should have moved under preferences too everything should be in
//!   there").
//!
//! Hosts keeps the search and selected ID while one host's sections
//! replace the app sidebar. Only the selected host supplies live details.

use std::{collections::HashSet, rc::Rc};

use olo_kit::{
    Child, ClickEvent, InteractiveElement as _, ParentElement as _, SharedString, Styled as _, WindowCx, div, metrics as m, px,
    search::{SearchEvent, SearchField, search_field},
    style,
    widgets::{Button, Column, ColumnListView, ListModel, StringView},
    words,
};
use olo_protocol::{RexGrants, RexHost, RexSettings, Settings};
use serde::{Deserialize, Serialize};

use crate::{PanelView, form::Ui, panel, prefs};

/// The pane's own pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Appearance,
    Agents,
    Hosts,
    Ports,
    Access,
    Diagnostics,
}

impl Page {
    /// Appearance needs the most height. The sidebar stays in place
    /// when a shorter page opens beside it.
    pub fn size(self) -> (u32, u32) {
        let height = match self {
            Page::General => 438,
            Page::Appearance => SIZE.1,
            Page::Agents => 366,
            Page::Hosts => 312,
            Page::Ports => 440,
            Page::Access => 270,
            Page::Diagnostics => 424,
        };
        (SIZE.0, height)
    }

    /// Whether it shows settings (and so has Revert): not what stands
    /// now, which the app says.
    pub fn is_settings(self) -> bool {
        !matches!(self, Page::Ports | Page::Access | Page::Diagnostics)
    }
}

/// Ports sets the width. A host's details can grow taller.
pub const SIZE: (u32, u32) = (602, 460);
pub const LEAST_WIDTH: f32 = 450.0;

/// The six sections after Permissions keep the server's existing tab indices.
pub const SECTIONS: [&str; 8] = ["Connection", "Permissions", "Rex", "Olo Integration", "Files", "Screens", "Tweaks", "Backups"];

/// What the pane keeps over a reload: the row chosen on Hosts (and, for
/// a build from before its sections, whether Hosts was showing; its
/// section is kept with every pane's, `crate::Kept`). Its fields' names
/// are its own, and no others are taken: the Power pane's kept state,
/// read from the same list, is never this.
#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    pub rex_tab: usize,
    pub rex_selected: Selection,
    #[serde(default)]
    pub detail: Option<usize>,
    #[serde(default)]
    pub query: String,
}

/// `host:ID` opens Connection and `host:ID:permissions` opens Permissions
/// on Hosts, which is then the page to show. Any other name: not this
/// pane's own to place (a section's, by `Panel::section_called`).
///
/// `host:ID:TAB`: that host's page at the tab named (`rex`, `olo`,
/// `files`, `screens`, `tweaks`; `settings`, its own, where nothing is
/// named). `host:ID:server`: its Rex server, looked after as root, in
/// its window (`rex_server`), and `host:ID:server-update` straight to
/// the question of updating it: what the app's Manage Rex Server… opens.
/// `host:ID:account`, `host:ID:carry`, `host:ID:move`: that host's
/// account, its agent settings against this computer's, and its
/// account's move to another host, each in its window (`rex_windows`),
/// as `add-host`, `move` and `repos` are.
pub fn show(st: &mut State, name: &str) -> Option<Page> {
    // Windows of the pane's own that are of no host in particular, each
    // over Hosts: Add Host; the move under way; the repositories, and
    // their form for a new one (`repos:add`) or the one at a place in the
    // list (`repos:edit:N`).
    // Palette links keep the host already selected in Preferences.
    match name {
        "Connection" => st.open(0),
        "Permissions" => st.open(1),
        "add-host" => crate::rex_windows::open_add_host(),
        "move" => crate::rex_windows::open_move(None),
        "repos" => crate::rex_windows::open_repos(),
        "repos:add" => crate::rex_windows::open_repo_form(None),
        _ => match name.strip_prefix("repos:edit:").map(str::parse::<usize>) {
            Some(Ok(at)) => crate::rex_windows::open_repo_form(Some(at)),
            Some(Err(_)) => return None,
            None => return show_host(st, name),
        },
    }
    Some(Page::Hosts)
}

fn show_host(st: &mut State, name: &str) -> Option<Page> {
    let rest = name.strip_prefix("host:")?;
    let (id, tab) = rest.split_once(':').map_or((rest, None), |(id, tab)| (id, Some(tab.trim())));
    st.selected = if id.is_empty() || id == "local" { Selection::Local } else { Selection::Host(id.to_owned()) };
    // (Its server is looked after from the page's Rex tab: shown behind
    // the window. Its account, its agent settings and its move are
    // windows over its page too.)
    let (tab, server) = match tab {
        Some("server") => (Some("rex"), Some(false)),
        Some("server-update") => (Some("rex"), Some(true)),
        Some("backup-restore") => {
            if let Selection::Host(id) = &st.selected {
                crate::rex_windows::open_backup_restore(id);
            }
            (Some("backups"), None)
        }
        Some(window @ ("account" | "carry" | "move")) => {
            if let Selection::Host(id) = &st.selected {
                match window {
                    "account" => crate::rex_windows::open_account(id),
                    "carry" => crate::rex_windows::open_carry(id),
                    _ => crate::rex_windows::open_move(Some(id)),
                }
            }
            (None, None)
        }
        tab => (tab, None),
    };
    let section = match tab {
        Some(t) if t.eq_ignore_ascii_case("permissions") => 1,
        Some(t) if st.selected != Selection::Local => olo_rex_panels::records::tab_named(t).map_or(0, |i| i + 2),
        _ => 0,
    };
    st.open(section);
    if let (Some(update), Selection::Host(id)) = (server, &st.selected) {
        crate::rex_server::open(id, update);
    }
    Some(Page::Hosts)
}

/// Put `page`'s part of `settings` back to `from` (`panel::Page::reset`):
/// what the page shows and nothing else. Hosts only by Revert, as the
/// pane opened with them: there is no list of them to go back to, and
/// Defaults emptied the person's (Opus's review, 2026-11-24). Never what
/// the app's Account window sets (the repositories, how far back sessions
/// go).
pub fn reset(page: Page, settings: &mut Settings, from: &Settings, to_defaults: bool) {
    let (r, f) = (&mut settings.rex, &from.rex);
    match page {
        Page::General => {
            (r.notify_blocked, r.notify_done, r.notify_failed, r.notify_minded_subagents) = (f.notify_blocked, f.notify_done, f.notify_failed, f.notify_minded_subagents);
            (r.show_typing_at_once, r.typing_helper) = (f.show_typing_at_once, f.typing_helper);
        }
        Page::Appearance => r.look.clone_from(&f.look),
        Page::Agents => {
            r.keep_going_says.clone_from(&f.keep_going_says);
            (r.keep_going_after_minutes, r.keep_going_in_a_row, r.keep_going_a_session, r.keep_going_every_agent) =
                (f.keep_going_after_minutes, f.keep_going_in_a_row, f.keep_going_a_session, f.keep_going_every_agent);
        }
        Page::Hosts => {
            if !to_defaults {
                r.local = f.local;
                r.hosts.clone_from(&f.hosts);
            }
        }
        // (What stands, not what is set: nothing to put back.)
        Page::Ports | Page::Access | Page::Diagnostics => {}
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Selection {
    #[default]
    #[serde(alias = "None")]
    Local,
    Host(String),
}

impl Selection {
    fn at(hosts: &[RexHost], row: usize) -> Self {
        if row == 0 { Self::Local } else { hosts.get(row - 1).map_or(Self::Local, |h| Self::Host(h.id.clone())) }
    }

    fn row(&self, hosts: &[RexHost]) -> Option<usize> {
        match self {
            Self::Local => Some(0),
            Self::Host(id) => hosts.iter().position(|h| h.id == *id).map(|i| i + 1),
        }
    }

    fn host_mut<'a>(&self, hosts: &'a mut [RexHost]) -> Option<&'a mut RexHost> {
        let Self::Host(id) = self else { return None };
        hosts.iter_mut().find(|h| h.id == *id)
    }

    fn grants_mut<'a>(&self, rex: &'a mut RexSettings) -> Option<&'a mut RexGrants> {
        match self {
            Self::Local => Some(&mut rex.local),
            Self::Host(id) => rex.hosts.iter_mut().find(|h| h.id == *id).map(|h| &mut h.grants),
        }
    }

    /// Keep the row in the same place chosen, or the one before it if
    /// this was the last. This computer stays even with no other hosts.
    fn remove(&mut self, hosts: &mut Vec<RexHost>) {
        if let Self::Host(id) = self
            && let Some(i) = hosts.iter().position(|h| h.id == *id)
        {
            hosts.remove(i);
            *self = Self::at(hosts, (i + 1).min(hosts.len()));
        }
    }
}

pub struct State {
    pub detail: Option<usize>,
    message: Option<Child<olo_kit::widgets::TextField>>,
    scroll: olo_kit::ScrollHandle,
    search: Option<Child<SearchField>>,
    query: String,
    refocus: bool,
    list: ListModel,
    pub selected: Selection,
    editing: Option<String>,
    focus_name: bool,
    edited_addresses: HashSet<String>,
    /// Whether Revert would change anything on Hosts, whose button is
    /// the page's own to place (`panel::render` says it at each drawing).
    pub reverts: bool,
    /// What the pages of what stands now keep (`rex_hosts`).
    pub live: crate::rex_hosts::Kept,
}

impl Default for State {
    fn default() -> Self {
        Self {
            detail: None,
            message: None,
            scroll: olo_kit::ScrollHandle::new(),
            search: None,
            query: String::new(),
            refocus: false,
            list: ListModel::new(false),
            selected: Selection::Local,
            editing: None,
            focus_name: false,
            edited_addresses: HashSet::new(),
            reverts: false,
            live: Default::default(),
        }
    }
}

impl State {
    pub fn inspector(&mut self, hosts: &[RexHost]) -> Option<(usize, String, usize)> {
        let at = self.detail?;
        let (name, count) = match &self.selected {
            Selection::Local => (words::tr("This computer").to_owned(), 2),
            Selection::Host(id) => {
                let Some(host) = hosts.iter().find(|h| &h.id == id) else {
                    self.back();
                    self.selected = Selection::Local;
                    return None;
                };
                let label = if host.label.is_empty() { &host.endpoint } else { &host.label };
                crate::rex_live::show_host(Some(id), self.live.tab_wanted.take().as_deref());
                let known = crate::rex_live::has_page(id);
                (label.clone(), if known { SECTIONS.len() } else { 2 })
            }
        };
        Some((if at < count { at } else { 0 }, name, count))
    }

    pub fn open(&mut self, section: usize) {
        let section = if section >= SECTIONS.len() || (self.selected == Selection::Local && section > 1) { 0 } else { section };
        self.detail = Some(section);
        self.live.tab_wanted = (section >= 2).then(|| SECTIONS[section].to_owned());
    }

    pub fn back(&mut self) {
        self.detail = None;
        self.live.tab_wanted = None;
        self.refocus = true;
    }

    pub fn save(&self, hosts: bool) -> Saved {
        Saved { rex_tab: usize::from(hosts), rex_selected: self.selected.clone(), detail: self.detail, query: self.query.clone() }
    }

    pub fn restore(&mut self, saved: Saved) {
        self.detail = None;
        self.selected = saved.rex_selected;
        self.query = saved.query;
        if let Some(at) = saved.detail {
            self.open(at);
        }
    }
}

fn add_host(hosts: &mut Vec<RexHost>) -> Selection {
    let id = loop {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("random host id");
        let candidate = format!("{:032x}", u128::from_be_bytes(bytes));
        if !hosts.iter().any(|h| h.id == candidate) {
            break candidate;
        }
    };
    hosts.push(RexHost { id: id.clone(), label: words::tr("New host").to_owned(), ..Default::default() });
    Selection::Host(id)
}

pub fn ui(ui: &mut Ui, page: Page, st: &mut State) {
    // (What it says of each setting in the detail size, as Terminal's
    // pane: "The help text is too loud in size", Opus's look,
    // 2026-11-28.)
    ui.small_notes(true);
    if page != Page::Hosts {
        st.live.rest(ui.cx);
    }
    match page {
        // (The agents' first, what people come here for; typing, set
        // once and left, last: Opus's review, 2026-11-24.)
        Page::General => {
            notifications(ui);
            typing(ui);
        }
        Page::Appearance => crate::term_look::ui(ui, olo_protocol::REX_TEXT_SIZE, &olo_protocol::REX_TEXT_SIZES, |s| &mut s.rex.look),
        Page::Agents => keep_going(ui, st),
        Page::Hosts => hosts(ui, st),
        Page::Ports => crate::rex_hosts::ports(ui, st),
        Page::Access => crate::rex_hosts::access(ui, st),
        Page::Diagnostics => crate::rex_hosts::diagnostics(ui),
    }
    // (A page of settings alone asks nothing of the app: it says nothing
    // more until a page that shows what it says is in sight again.)
    if matches!(page, Page::General | Page::Appearance | Page::Agents) {
        crate::rex_live::showing(&[]);
    }
}

/// What Keep It Going's pop-ups offer: the minutes of an agent's silence
/// before it speaks, its times in a row, and its times to a session.
const GOING_MINUTES: [u32; 12] = [1, 2, 3, 4, 5, 10, 15, 20, 30, 45, 60, 120];
const GOING_ROW: [u32; 8] = [1, 2, 3, 4, 5, 6, 8, 10];
const GOING_SESSION: [u32; 9] = [5, 10, 15, 25, 40, 50, 75, 100, 200];

/// The numbers a pop-up offers, the one in force among them where it is
/// none of the usual (written into the settings by hand).
fn offered(usual: &[u32], now: u32) -> Vec<u32> {
    let mut all = usual.to_vec();
    if !all.contains(&now) {
        all.push(now);
        all.sort_unstable();
    }
    all
}

/// Keep It Going: what it says, after how long of an agent's silence,
/// how many times in a row and to a session at most, and whether it is
/// on for every agent. Each in force as it is chosen: the app follows
/// them. (Ben, 2026-12-01: its own window in the app, Agents ▸
/// Settings…, the same day it came here with the rest.)
fn keep_going(ui: &mut Ui, st: &mut State) {
    use olo_kit::words::count;
    let rex = ui.s.rex.clone();
    let divider = crate::form::divider_for(&["Send after:", "In a row, at most:", "In a session, at most:"]);
    ui.bbox("Keep It Going", |ui| {
        let default = olo_protocol::REX_KEEP_GOING_SAYS;
        use olo_kit::widgets::{ScrollView, TextFieldEvent};
        let field = st.message.get_or_insert_with(|| {
            let field = olo_kit::widgets::text_field(ui.cx, |f| f.hint(default).name("Message").multiline(false).scrolled_by(&st.scroll));
            ui.cx.subscribe(&field, |v: &mut PanelView, event: &TextFieldEvent, cx| {
                if matches!(event, TextFieldEvent::Changed)
                    && let panel::State::Rex(st) = &v.state
                    && let Some(f) = &st.message
                {
                    let text = f.read(cx).text().to_owned();
                    prefs().edit_as("field:rex-keep-going-says", words::tr("Message"), |s| s.rex.keep_going_says = text);
                    cx.notify();
                }
            });
            field
        });
        let focused = field.is_focused(ui.cx);
        let enabled = ui.enabled();
        field.update(ui.cx, |f, cx| {
            if !focused && f.text() != rex.keep_going_says {
                f.set_text(rex.keep_going_says.clone(), cx);
            }
            f.set_enabled(enabled, cx);
        });
        let changed = rex.keep_going_says.trim() != default;
        let set_default = ui.edit_click(move |s| s.rex.keep_going_says = default.into());
        // (The field too: it keeps what's typed while it has the keyboard.)
        let editor = field.downgrade();
        let use_default = move |e: &ClickEvent, cx: &mut WindowCx| {
            editor.update(cx, |f, cx| f.set_text(default.to_owned(), cx));
            set_default(e, cx);
        };
        ui.add(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::SPACING))
                .child(div().flex_1().child(StringView::new("Message")))
                .child(Button::new("Use Default").id("rex-keep-going-default").enabled(enabled && changed).on_click(use_default)),
        );
        let height = style::line_row(style::PLAIN_SIZE) * 3.0 + m::SPACING;
        ui.add(div().w_full().h(px(height)).child(
            ScrollView::new(&st.scroll).auto_hide(true).focused(focused).background(olo_kit::theme::palette().document_background).child(div().min_h(px(height - 4.0)).p(px(m::TIGHT)).child(&*field)),
        ));
        let minutes = |m: u32| if m.is_multiple_of(60) { count(u64::from(m / 60), "1 hour", "{n} hours") } else { count(u64::from(m), "1 minute", "{n} minutes") };
        let times = |n: u32| count(u64::from(n), "1 time", "{n} times");
        let mut menu = |id: &str, label: &'static str, values: Vec<u32>, now: u32, said: &dyn Fn(u32) -> String, set: fn(&mut RexSettings, u32)| {
            let options: Vec<SharedString> = values.iter().map(|v| said(*v).into()).collect();
            let chosen = values.iter().position(|v| *v == now).unwrap_or(0);
            ui.menu(
                id,
                options,
                chosen,
                |f| f.label(label).divider(divider),
                move |s, i| {
                    if let Some(v) = values.get(i) {
                        set(&mut s.rex, *v);
                    }
                },
            );
        };
        menu("rex-keep-going-after", "Send after:", offered(&GOING_MINUTES, rex.keep_going_after_minutes), rex.keep_going_after_minutes, &minutes, |r, v| r.keep_going_after_minutes = v);
        menu("rex-keep-going-row", "In a row, at most:", offered(&GOING_ROW, rex.keep_going_in_a_row), rex.keep_going_in_a_row, &times, |r, v| r.keep_going_in_a_row = v);
        menu("rex-keep-going-session", "In a session, at most:", offered(&GOING_SESSION, rex.keep_going_a_session), rex.keep_going_a_session, &times, |r, v| r.keep_going_a_session = v);
        ui.check_wrapped("On for every agent, and the agents they start", rex.keep_going_every_agent, |s, v| s.rex.keep_going_every_agent = v);
        ui.note("Rex waits until the turn ends and the pane is quiet. Your own input takes priority.");
    });
}

/// Typing over a slow link.
fn typing(ui: &mut Ui) {
    ui.bbox("Typing on Hosts", |ui| {
        ui.check("Show typing immediately", ui.s.rex.show_typing_at_once, |s, v| s.rex.show_typing_at_once = v);
        ui.note("Rex checks what you type against the host’s reply.");
        ui.check("Use Olo’s typing helper on hosts", ui.s.rex.typing_helper, |s, v| s.rex.typing_helper = v);
        ui.note("Rex installs the helper on each host to send keystrokes in order.");
    });
}

fn notifications(ui: &mut Ui) {
    ui.bbox("Notifications", |ui| {
        ui.label("Notify me when a background agent");
        ui.check("Needs my attention", ui.s.rex.notify_blocked, |s, v| s.rex.notify_blocked = v);
        ui.check("Finishes", ui.s.rex.notify_done, |s, v| s.rex.notify_done = v);
        ui.check("Fails", ui.s.rex.notify_failed, |s, v| s.rex.notify_failed = v);
        ui.enabled_if(ui.s.rex.notify_blocked || ui.s.rex.notify_done || ui.s.rex.notify_failed, |ui| {
            ui.check_wrapped("Also for subagents watched by a minder", ui.s.rex.notify_minded_subagents, |s, v| s.rex.notify_minded_subagents = v);
        });
        ui.button("Open Notifications", |_, _| prefs().open("notifications"));
    });
}

fn hosts(ui: &mut Ui, st: &mut State) {
    let rex = &ui.s.rex;
    if st.selected.row(&rex.hosts).is_none() {
        st.selected = Selection::Local;
        st.back();
    }
    use olo_rex_manage::Page as Live;
    let Some(section) = st.detail else {
        crate::rex_live::showing(&[Live::Hosts]);
        crate::rex_live::show_host(None, None);
        st.live.rest(ui.cx);
        host_list(ui, st);
        return;
    };
    let host = st.selected.row(&rex.hosts).and_then(|n| n.checked_sub(1)).and_then(|i| rex.hosts.get(i));
    let changed_host = st.editing.as_deref() != host.map(|h| h.id.as_str());
    if changed_host {
        if st.editing.is_some() {
            st.live.reset_host();
        }
        ui.clear_fields();
        st.editing = host.map(|h| h.id.clone());
        crate::rex_live::forget(Live::Hosts);
    }
    crate::rex_live::showing(if host.is_some() { &[Live::Hosts, Live::Host] } else { &[Live::Hosts] });
    let details = ui.collect(|ui| {
        if section == 1 {
            grants(ui, &st.selected, host.map(|h| if h.label.is_empty() { h.endpoint.as_str() } else { h.label.as_str() }), host.map_or(rex.local, |h| h.grants));
        } else {
            ui.add(StringView::new("Connection").bold(true));
            fields(ui, host, st, changed_host);
            crate::rex_hosts::connection(ui, st);
        }
    });
    let page = crate::rex_hosts::host_page(ui, st, host.is_some(), details);
    ui.add(page);
}

struct HostLine {
    id: Selection,
    name: String,
    address: String,
    light: olo_kit::widgets::Light,
    status: String,
    sessions: Option<usize>,
    summary: String,
}

fn results(hosts: &[RexHost], live: olo_rex_manage::Hosts, query: &str) -> Vec<HostLine> {
    let mut by_key: std::collections::HashMap<_, _> = live.rows.into_iter().map(|row| (row.key.clone(), row)).collect();
    let filter = query.trim().to_lowercase();
    let mut rows = Vec::new();
    for (i, host) in std::iter::once(None).chain(hosts.iter().map(Some)).enumerate() {
        let name = match host {
            None => words::tr("This computer"),
            Some(h) if !h.label.is_empty() => &h.label,
            Some(h) if !h.endpoint.is_empty() => &h.endpoint,
            _ => words::tr("New host"),
        };
        let address = host.map_or("", |h| h.endpoint.as_str());
        if !filter.is_empty() && !name.to_lowercase().contains(&filter) && !address.to_lowercase().contains(&filter) {
            continue;
        }
        let row = by_key.remove(host.map_or("local", |h| h.id.as_str()));
        let (light, status, sessions, summary) = match row {
            Some(row) => {
                let summary = row.trouble.unwrap_or_else(|| match row.forwards {
                    Some(n) if n > 0 => words::count(n as u64, "1 forwarded port", "{n} forwarded ports").to_string(),
                    Some(_) => String::new(),
                    None => row.line,
                });
                (crate::rex_hosts::lit(row.light), row.state, row.sessions, summary)
            }
            None => (olo_kit::widgets::Light::Off, words::tr("Not connected").to_owned(), None, String::new()),
        };
        rows.push(HostLine { id: Selection::at(hosts, i), name: name.to_owned(), address: address.trim_start_matches("ssh://").to_owned(), light, status, sessions, summary });
    }
    // Only the view changes order. The saved host order drives Rex's menus.
    rows.sort_by_key(|row| row.light != olo_kit::widgets::Light::Down);
    rows
}

fn host_list(ui: &mut Ui, st: &mut State) {
    if st.search.is_none() {
        let search = search_field(ui.cx, "Find a host…");
        search.update(ui.cx, |f, cx| f.set_text(st.query.clone(), cx));
        ui.cx.subscribe(&search, |v: &mut PanelView, event: &SearchEvent, cx| {
            let panel::State::Rex(st) = &mut v.state else { return };
            match event {
                SearchEvent::Changed => {
                    if let Some(f) = &st.search {
                        st.query = f.read(cx).text(cx).to_owned();
                    }
                }
                SearchEvent::Entered if st.list.state().single().is_some() => st.open(0),
                _ => return,
            }
            cx.notify();
        });
        st.search = Some(search);
    }
    let search = st.search.as_ref().unwrap();
    let rows = Rc::new(results(&ui.s.rex.hosts, crate::rex_live::hosts().unwrap_or_default(), &st.query));
    let chosen = rows.iter().position(|r| r.id == st.selected).or_else(|| (!rows.is_empty()).then_some(0));
    if let Some(i) = chosen {
        st.selected = rows[i].id.clone();
        if st.list.state().single() != chosen || st.refocus {
            st.list.state_mut().select(i);
            let list = st.list.clone();
            ui.cx.on_next_frame(move |cx| list.reveal(cx, i));
        }
    } else {
        st.list.state_mut().selected.clear();
    }
    if std::mem::take(&mut st.refocus) {
        let list = st.list.clone();
        ui.cx.on_next_frame(move |cx| list.focus(cx));
    }
    let keys = rows.clone();
    let field = div().w_full().child(search).capture_key_down(ui.on_view(move |v, e: &olo_kit::KeyDownEvent, cx| {
        let panel::State::Rex(st) = &mut v.state else { return };
        let Some(i) = chosen else { return };
        let next = match e.keystroke.key.as_str() {
            "up" => i.saturating_sub(1),
            "down" => (i + 1).min(keys.len() - 1),
            _ => return,
        };
        st.selected = keys[next].id.clone();
        cx.notify();
        cx.stop_propagation();
    }));
    ui.add(field);
    let status = Column::new("Status", 148.).fits_title();
    let sessions = Column::new("Sessions", 96.).fits_title().right();
    let width = ui.width() - 2. * (m::WINDOW_INSET + list_rim(ui)) - olo_kit::widgets::SCROLL_BAR - status.width - sessions.width - 2.;
    let columns = vec![Column::new("Host", width.max(80.)), status, sessions];
    let (cells, picked, opened) = (rows.clone(), rows.clone(), rows.clone());
    let list = ColumnListView::new(ui.cx, "rex-hosts", &st.list, columns, rows.len(), move |_: &PanelView, cell, g| {
        let Some(row) = cells.get(cell.row) else { return };
        match cell.column {
            0 => cell.text(g, row.name.clone()),
            1 => crate::rex_hosts::lit_cell(g, cell, row.light, &row.status),
            _ => {
                if let Some(n) = row.sessions {
                    cell.text(g, n.to_string())
                }
            }
        }
    })
    .empty_text("No matching hosts")
    .on_select(ui.on_view(move |v, _: &(), cx| {
        if let panel::State::Rex(st) = &mut v.state
            && let Some(r) = st.list.state().single().and_then(|i| picked.get(i))
        {
            st.selected = r.id.clone();
            cx.notify();
        }
    }))
    .on_open(ui.on_view(move |v, i: &usize, cx| {
        if let panel::State::Rex(st) = &mut v.state
            && let Some(row) = opened.get(*i)
        {
            st.selected = row.id.clone();
            st.open(0);
            cx.notify();
        }
    }));
    let find = search.downgrade();
    ui.add(div().w_full().h(px(olo_kit::widgets::list_height(6, m::LIST_ROW, true))).child(list).on_window_key_down(move |e, cx| {
        let k = &e.keystroke;
        if k.key == "f" && (k.modifiers.platform || k.modifiers.control) && !k.modifiers.alt {
            find.update(cx, |f, cx| f.focus(cx));
            cx.stop_propagation();
        }
    }));
    let add = ui.on_click_view(|v, cx| {
        if crate::rex_live::there() {
            crate::rex_windows::open_add_host();
        } else if let panel::State::Rex(st) = &mut v.state {
            prefs().edit_as("", words::tr("Add Host"), |s| st.selected = add_host(&mut s.rex.hosts));
            st.focus_name = true;
            st.open(0);
            cx.notify();
        }
    });
    let remove = ui.on_click_view(|v, cx| {
        if let panel::State::Rex(st) = &mut v.state {
            prefs().edit_as("", words::tr("Remove Host"), |s| st.selected.remove(&mut s.rex.hosts));
            cx.notify();
        }
    });
    let revert = ui.on_click_view(|v, cx| {
        panel::Page::Rex(Page::Hosts).reset_pressed("Revert", &v.opened);
        cx.notify();
    });
    let open = ui.on_click_view(|v, cx| {
        if let panel::State::Rex(st) = &mut v.state {
            st.open(0);
            cx.notify();
        }
    });
    let enabled = ui.enabled();
    let selected = chosen.map(|i| &rows[i]);
    ui.add(
        div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(m::SPACING))
            .child(Button::new("Add…").enabled(enabled).on_click(add))
            .child(Button::new("Remove").enabled(enabled && selected.is_some_and(|r| r.id != Selection::Local)).on_click(remove))
            .child(Button::new("Revert").id("rex-hosts-revert").enabled(st.reverts && enabled).on_click(revert))
            .child(div().flex_1())
            .child(Button::new("Host Settings…").id("rex-host-open").enabled(selected.is_some()).on_click(open)),
    );
    if let Some(row) = selected {
        let info = [row.name.as_str(), &row.address, &row.summary].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
        ui.add(StringView::new(info).small(true).dim(true).wrap(true));
    } else {
        // Keep the window still when the search no longer matches a host.
        ui.add(div().h(px(style::SMALL_SIZE * style::LINE_HEIGHT)));
    }
}

fn list_rim(ui: &Ui) -> f32 {
    let scale = ui.cx.scale_factor();
    2.0 * style::line_pixels(scale) / scale
}

fn fields(ui: &mut Ui, host: Option<&RexHost>, st: &mut State, changed_host: bool) {
    const STARTUP: &str = "Connect when Olo Rex Client starts";
    // The labels' own column, so that each field begins beside its
    // label. (It was as wide as the startup choice, to have the address's
    // note beside that choice begin under the address: the fields then
    // began 170 points from "Name:". The note has a row of its own now.)
    let divider = crate::form::divider_for(&["Name:", "Address:"]);
    let remote = host.is_some();
    let record = host.map_or("local", |h| h.id.as_str());
    let name_key = format!("rex-name-{record}");
    let address_key = format!("rex-address-{record}");
    let name_value = host.map_or_else(|| words::tr("This computer"), |h| h.label.as_str());
    // (This computer's isn't a missing value: said, in the disabled field.)
    let address = host.map_or_else(|| words::tr("On this computer"), |h| h.endpoint.as_str());
    let show_hint = host.is_some_and(|h| h.endpoint.contains(char::is_whitespace) || h.endpoint.is_empty() && st.edited_addresses.contains(&h.id));

    let fields = ui.collect(|ui| {
        ui.enabled_if(remote, |ui| {
            let selected = st.selected.clone();
            let name = ui.field(
                &name_key,
                name_value,
                |f| f.name("Name"),
                move |s, text| {
                    if let Some(h) = selected.host_mut(&mut s.rex.hosts) {
                        h.label = text;
                    }
                },
            );
            ui.add(ui.control_of(&name_key).label("Name:").divider(divider));
            if std::mem::take(&mut st.focus_name) {
                ui.cx.on_next_frame(move |cx| {
                    name.focus(cx);
                    name.update(cx, |f, cx| f.select_all_text(cx));
                });
            }
            let selected = st.selected.clone();
            let address_row = ui.collect(|ui| {
                ui.text(
                    &address_key,
                    address,
                    |f| if remote { f.name("Address").hint("ssh://you@host") } else { f.name("Address") },
                    |c| c.label("Address:").divider(divider),
                    move |s, text| {
                        if let Some(h) = selected.host_mut(&mut s.rex.hosts) {
                            h.endpoint = text;
                        }
                    },
                );
            });
            // The address's note, right under its field and beginning
            // where the field does; its row is always there, so that
            // nothing below moves when it shows.
            let hint = div().pl(px(divider)).h(px(m::LABEL_ROW)).child(StringView::new("Olo Rex Client needs an address to connect.").dim(true).cut(true));
            ui.add(div().flex().flex_col().gap(px(m::TIGHT / 2.0)).children(address_row).child(if show_hint { hint } else { hint.invisible() }));
            if changed_host
                && let Some(h) = host
                && !st.edited_addresses.contains(&h.id)
            {
                let id = h.id.clone();
                ui.on_first_field_edit(&address_key, move |v| {
                    if let panel::State::Rex(st) = &mut v.state {
                        st.edited_addresses.insert(id);
                    }
                });
            }
            let startup = ui.collect(|ui| {
                let selected = st.selected.clone();
                ui.check(STARTUP, host.is_none_or(|h| h.connect_at_start), move |s, v| {
                    if let Some(h) = selected.host_mut(&mut s.rex.hosts) {
                        h.connect_at_start = v;
                    }
                });
            });
            ui.add(div().children(startup));
        });
    });
    ui.add(div().flex().flex_col().gap(px(m::TIGHT)).children(fields));
}

fn grants(ui: &mut Ui, selected: &Selection, name: Option<&str>, grants: RexGrants) {
    let local = *selected == Selection::Local;
    // (The heading names whose sessions: "Its sessions may:" pointed at
    // nothing in particular, and a note under the choices said again
    // what the heading and the ticks say. Both design reviews.)
    let heading: SharedString = match name.filter(|n| !n.trim().is_empty()) {
        _ if local => words::of_text("Sessions on this computer may:"),
        Some(name) => olo_kit::tr!("Sessions on {} may:", name).into(),
        None => words::of_text("Its sessions may:"),
    };
    ui.add(StringView::new(heading).bold(true).wrap(true));
    if !local {
        ui.note("Only allow this for hosts you trust as much as this computer.");
    }
    let checks = ui.collect(|ui| {
        let mut check = |label, on, field: fn(&mut RexGrants) -> &mut bool| {
            let selected = selected.clone();
            ui.check_wrapped(label, on, move |s, v| {
                if let Some(g) = selected.grants_mut(&mut s.rex) {
                    *field(g) = v;
                }
            });
        };
        check("Open links on this computer", grants.open_links, |g| &mut g.open_links);
        // (Into Downloads ▸ Rex ▸ the host's name, and nowhere else:
        // `olo send` there.)
        check("Send files to Downloads on this computer", grants.send_files, |g| &mut g.send_files);
        check(if local { "Reach their local servers" } else { "Reach its local servers" }, grants.forward_ports, |g| &mut g.forward_ports);
        check("Use Agent Screens", grants.agent_screens, |g| &mut g.agent_screens);
        check("Get items from Passwords", grants.passwords, |g| &mut g.passwords);
        if !local {
            check("Sign in to other hosts with your SSH keys", grants.ssh_keys, |g| &mut g.ssh_keys);
        }
        check("Read and set the clipboard", grants.clipboard, |g| &mut g.clipboard);
        check("Ask to run commands on this computer", grants.run_commands, |g| &mut g.run_commands);
    });
    ui.add(div().flex().flex_col().gap(px(m::STACK)).children(checks));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_asked_for_is_chosen_on_hosts() {
        let mut st = State::default();
        assert_eq!((show(&mut st, "host:far"), &st.selected), (Some(Page::Hosts), &Selection::Host("far".into())));
        assert_eq!(st.detail, Some(0));
        show(&mut st, "host:far:permissions");
        assert_eq!(st.detail, Some(1));
        for (i, tab) in ["Connection", "Permissions"].into_iter().enumerate() {
            assert_eq!(show(&mut st, tab), Some(Page::Hosts));
            assert_eq!(st.detail, Some(i));
            assert_eq!(st.selected, Selection::Host("far".into()));
        }
        assert_eq!((show(&mut st, "host:local"), &st.selected), (Some(Page::Hosts), &Selection::Local));
        assert_eq!((show(&mut st, "Agents"), &st.selected), (None, &Selection::Local));
    }

    /// Defaults and Revert put back what the section in sight shows, and
    /// nothing of another section's: Defaults on General left Keep It
    /// Going and the look alone, and never empties the hosts (nor what
    /// the app's Account window sets); Revert on Hosts puts the hosts
    /// back as the pane opened with them.
    #[test]
    fn a_page_puts_back_its_own_settings_alone() {
        let mut s = Settings::default();
        s.rex.hosts.push(RexHost { id: "a".into(), label: "A".into(), endpoint: "ssh://a".into(), ..Default::default() });
        s.rex.repos.push(olo_protocol::RexRepo { url: "u".into(), ..Default::default() });
        (s.rex.sessions_days, s.rex.notify_done, s.rex.notify_minded_subagents) = (30, false, true);
        s.rex.keep_going_says = "Go on.".into();
        s.rex.keep_going_after_minutes = 9;
        s.rex.look.text_size = 14.0;
        let fresh = Settings::default();
        let mut d = s.clone();
        reset(Page::General, &mut d, &fresh, true);
        assert!(d.rex.notify_done && !d.rex.notify_minded_subagents);
        assert_eq!((d.rex.hosts.len(), d.rex.repos.len(), d.rex.sessions_days), (1, 1, 30));
        assert_eq!((d.rex.keep_going_says.as_str(), d.rex.keep_going_after_minutes, d.rex.look.text_size), ("Go on.", 9, 14.0));
        let mut d = s.clone();
        reset(Page::Agents, &mut d, &fresh, true);
        assert_eq!((d.rex.keep_going_says.as_str(), d.rex.keep_going_after_minutes), (olo_protocol::REX_KEEP_GOING_SAYS, fresh.rex.keep_going_after_minutes));
        assert_eq!((d.rex.look.text_size, d.rex.notify_done), (14.0, false));
        let mut d = s.clone();
        reset(Page::Appearance, &mut d, &fresh, true);
        assert_eq!((d.rex.look.text_size, d.rex.keep_going_after_minutes), (0.0, 9));
        // Hosts: nothing by Defaults; by Revert, as the pane opened.
        let mut d = s.clone();
        reset(Page::Hosts, &mut d, &fresh, true);
        assert_eq!(d, s);
        reset(Page::Hosts, &mut d, &fresh, false);
        assert!(d.rex.hosts.is_empty());
        assert_eq!((d.rex.repos.len(), d.rex.sessions_days, d.rex.keep_going_after_minutes), (1, 30, 9));
    }

    #[test]
    fn an_older_rex_can_send_status_without_counts() {
        use olo_rex_manage::{HostRow, Hosts, Light};
        let hosts = [RexHost { id: "a".into(), label: "Amber".into(), ..Default::default() }];
        let older = Hosts { rows: vec![HostRow { key: "a".into(), light: Light::Down, line: "Waiting".into(), ..Default::default() }] };
        let wire = serde_json::to_string(&older).unwrap();
        assert!(!wire.contains("sessions"));
        let rows = results(&hosts, serde_json::from_str(&wire).unwrap(), "");
        assert_eq!(rows[0].summary, "Waiting");
        assert_eq!(rows[0].sessions, None);
        let selected = rows[0].id.clone();
        let updated = Hosts { rows: vec![HostRow { key: "a".into(), sessions: Some(0), forwards: Some(0), light: Light::On, ..Default::default() }] };
        let rows = results(&hosts, updated, "");
        assert_eq!(rows[1].id, selected);
        assert_eq!(rows[1].sessions, Some(0));
    }

    #[test]
    fn host_search_and_permissions_survive_reload_but_not_removal() {
        let mut st = State { query: "EXAMPLE".into(), ..Default::default() };
        let mut hosts = vec![
            RexHost { id: "a".into(), label: "Amber".into(), endpoint: "ssh://sam@example.org".into(), ..Default::default() },
            RexHost { id: "b".into(), label: "Blue".into(), ..Default::default() },
        ];
        show(&mut st, "host:a:permissions");
        let saved = serde_json::to_string(&st.save(true)).unwrap();
        let mut reopened = State::default();
        reopened.restore(serde_json::from_str(&saved).unwrap());
        hosts.reverse();
        let rows = results(&hosts, Default::default(), &reopened.query);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, reopened.selected);
        assert_eq!(reopened.inspector(&hosts).unwrap().0, 1);
        hosts.pop();
        assert!(reopened.inspector(&hosts).is_none());
        assert_eq!(reopened.detail, None);
        assert_eq!(reopened.selected, Selection::Local);
        assert!(results(&hosts, Default::default(), &reopened.query).is_empty());
    }

    #[test]
    fn kept_state_is_its_own() {
        let kept = serde_json::to_string(&Saved { rex_tab: 1, rex_selected: Selection::Host("far".into()), ..Default::default() }).unwrap();
        assert_eq!(serde_json::from_str::<Saved>(&kept).unwrap().rex_selected, Selection::Host("far".into()));
        // Not the pane's kept state from before it had tabs (read as such,
        // by the app), nor Power's, nor a pane's section (`crate::Kept`).
        assert!(serde_json::from_str::<Saved>("\"Local\"").is_err());
        assert!(serde_json::from_str::<Saved>(r#"{"Host":"far"}"#).is_err());
        assert!(serde_json::from_str::<Saved>(r#"{"tab":1,"hardware":false,"idle_options":false}"#).is_err());
        assert!(serde_json::from_str::<crate::power::Saved>(&kept).is_err());
    }

    #[test]
    fn a_new_host_has_its_own_id_even_after_removal() {
        let mut hosts = Vec::new();
        let first = add_host(&mut hosts);
        let second = add_host(&mut hosts);
        assert_ne!(first, second);
        assert_eq!(second.row(&hosts), Some(2));
        assert_eq!(hosts[1], RexHost { id: hosts[1].id.clone(), label: words::tr("New host").to_owned(), ..Default::default() });
        hosts.clear();
        let third = add_host(&mut hosts);
        assert_ne!(first, third);
        assert_ne!(second, third);
    }

    #[test]
    fn remove_selects_the_next_host_then_the_previous_then_this_computer() {
        let mut hosts = Vec::new();
        let first = add_host(&mut hosts);
        let mut chosen = add_host(&mut hosts);
        let last = add_host(&mut hosts);
        chosen.remove(&mut hosts);
        assert_eq!(chosen, last);
        chosen.remove(&mut hosts);
        assert_eq!(chosen, first);
        chosen.remove(&mut hosts);
        assert_eq!(chosen, Selection::Local);
        assert!(hosts.is_empty());
        let saved = add_host(&mut hosts);
        chosen.remove(&mut hosts);
        assert_eq!(serde_json::from_str::<Selection>(r#""None""#).unwrap(), Selection::Local);
        assert_eq!(saved.row(&hosts), Some(1));
        assert_eq!(chosen, Selection::Local);
    }

    #[test]
    fn grants_follow_the_host_id_and_a_missing_host_cannot_edit_local_grants() {
        let mut rex = RexSettings::default();
        let first = add_host(&mut rex.hosts);
        let second = add_host(&mut rex.hosts);
        rex.hosts.swap(0, 1);
        assert_eq!(first.row(&rex.hosts), Some(2));
        first.grants_mut(&mut rex).unwrap().clipboard = true;
        assert!(!second.grants_mut(&mut rex).unwrap().clipboard);
        rex.hosts.clear();
        assert!(first.grants_mut(&mut rex).is_none());
        assert_eq!(rex.local, RexGrants::all());
    }
}
