//! The Activity tab: what concerns the person in the tree shown, newest first, as the host's
//! daemon keeps it (`olo_armada_proto::activity`): files an agent sent, pins added, changed
//! or removed, what an agent asks of them (an approval, a question, a decision), an agent
//! stopped on a failure or out of quota, a failed job, a top-level agent waiting for them.
//! Each item says where it stands now (answered, removed). What the person has seen and
//! archived is kept by the host, theirs alone, so their other computers agree; where this
//! app saved a file is this computer's own ([`Saved`]).
//!
//! The list is asked for when the tree is shown, and again (once, a moment after) when the
//! daemon tells of something that may change it: nothing is asked while nothing happens.
//! Shown in front, what it lists is seen: the tab's count goes, and the items new to the
//! person keep their dot until they leave the tab. A host whose daemon is older has no
//! Activity: its files are listed alone, by what it does have (`DeliveryList`), and a line
//! says so.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use olo_armada_proto::activity::{
    ACTIVITY_PAGE_MAX, ACTIVITY_REACH, ActivityItem, ActivityKind, ActivityPage, ActivityReading, ActivitySort, ActivitySortBy, ActivityState, ActivityTarget, act, activity_of,
};
use olo_armada_proto::files::{Delivery, DeliveryKind, size_said};
use olo_armada_proto::{Request, ResponseData};
use olo_kit::widgets::{Button, Cell, Column, ColumnListView, ListModel, MenuField, StringView};
use olo_kit::menu::Menu;
use olo_kit::{Cx, Element, FontWeight, IntoElement as _, Painter, ParentElement as _, SharedString, Styled as _, View as _, div, metrics as m, px, style, theme};

use crate::arrivals::Arrival;
use crate::saving::{self, Progress, save_folder, save_items};
use crate::transport::ArmadaConn;
use crate::{ArmadaApp, MainTab, Msg, WARNING_AMBER};

/// How long after the daemon tells of something the list is asked for again: what comes
/// together (a burst of a pin's data, an approval and its answer) is one asking.
const GATHER: Duration = Duration::from_millis(400);

/// A page of the list: more rows than a tall window shows; the rest are asked for as the
/// list is scrolled to its end.
const PAGE: u32 = 100;

/// What the list shows: its filter's choices, in the menu's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Filter {
    #[default]
    All,
    Files,
    Pins,
    WantsYou,
    AgentsAndJobs,
    /// What people did (the person's own too).
    People,
    Archived,
}

impl Filter {
    const ALL: [Filter; 7] = [Filter::All, Filter::Files, Filter::Pins, Filter::WantsYou, Filter::AgentsAndJobs, Filter::People, Filter::Archived];

    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Files => "Files",
            Filter::Pins => "Pins",
            Filter::WantsYou => "Wants You",
            Filter::AgentsAndJobs => "Agents & Jobs",
            Filter::People => "People",
            Filter::Archived => "Archived",
        }
    }

    /// The kinds the daemon is asked for (none: every kind).
    fn kinds(self) -> Vec<ActivityKind> {
        match self {
            Filter::All | Filter::Archived => Vec::new(),
            Filter::Files => vec![ActivityKind::File],
            Filter::Pins => vec![ActivityKind::Pin],
            Filter::WantsYou => vec![ActivityKind::WantsYou],
            Filter::AgentsAndJobs => vec![ActivityKind::Agent, ActivityKind::Job],
            Filter::People => vec![ActivityKind::People],
        }
    }
}

/// The Activity tab's own state, kept by the window.
pub struct ActivityPane {
    /// The tree and host these items are of (the host as the app keys it).
    pub tree_id: Option<String>,
    pub host: String,
    /// The items the filter shows, newest first, as the daemon last answered (older pages
    /// put after); and the page's counts.
    pub items: Vec<ActivityItem>,
    pub unseen: u32,
    pub total: u32,
    pub more: bool,
    /// Answered at least once for this tree.
    pub listed: bool,
    /// The newest event listed: what comes after it, unseen, is said in a note.
    pub newest: u64,
    pub filter: Filter,
    pub list: ListModel,
    /// What is selected, by item (its newest event's seq): the rows move as items come.
    pub selected: BTreeSet<u64>,
    /// Each name under Who, once, and whether it is a person's (drawn after their mark):
    /// the column is as wide as the longest.
    pub who_names: BTreeSet<(String, bool)>,
    /// Items unseen when the tab was last shown in front: drawn new until it is left.
    pub fresh: BTreeSet<u64>,
    /// An item to select once it is listed (a note pressed).
    pub want: Option<u64>,
    /// Remove File… asked of these files (their ids), waiting for the person's word.
    pub confirm: Option<Vec<String>>,
    pub saving: Option<Saving>,
    pub saved: Saved,
    /// When the list was last answered ("Checked 14:02").
    pub checked: Option<chrono::NaiveTime>,
    /// A list asked for and not answered; another wanted once it is; one due to be asked.
    pub asking: bool,
    pub again: bool,
    pub due: bool,
    /// The host's daemon is older, with no Activity: its files listed alone.
    pub older: bool,
    /// The host is still reading its older history, once after an update: nothing is
    /// listed till it has, and how far it has come is said.
    pub reading: Option<ActivityReading>,
    /// The tree's pins the person hasn't seen as they are, as the host last said
    /// (`ActivityPage::pins_new`): the Pins tab's badge and marks.
    pub pins_new: Vec<olo_armada_proto::activity::PinNew>,
    /// The order the person chose for the list by its columns, the same for every project
    /// and kept with the window, as the Jobs view's is: none, newest first (the host's own).
    pub sort: Option<ActivitySort>,
    /// The list's columns as last laid out, by key: what its sort's column is.
    pub columns: Vec<&'static str>,
    /// A sort just chosen, till the list comes in its order: the item it follows (the one
    /// the keyboard is on, else the first selected), asked for till it is listed and shown
    /// then; none, the list shown from its top.
    pub resort: Option<Option<u64>>,
    /// The split pane under the list showing the selected item's preview, kept apart from
    /// Status's reader split.
    pub split: olo_kit::widgets::Split,
    /// Preview pane views and bounded caches for files, details and job output.
    pub preview: crate::activity_preview::ActivityPreview,
}

impl ActivityPane {
    /// Its pane, keeping where it saved each item in `saved_at`.
    pub fn new(saved_at: PathBuf, sort: Option<ActivitySort>, split_kept: Option<(f32, bool)>, cx: &mut Cx<ArmadaApp>) -> Self {
        let split = olo_kit::widgets::Split::new(crate::activity_preview::PREVIEW_HEIGHT, crate::activity_preview::PREVIEW_LEAST)
            .restored(split_kept.map(|(h, _)| h), split_kept.is_some_and(|(_, away)| away));
        ActivityPane {
            tree_id: None,
            host: String::new(),
            items: Vec::new(),
            who_names: BTreeSet::new(),
            unseen: 0,
            total: 0,
            more: false,
            listed: false,
            newest: 0,
            filter: Filter::All,
            list: ListModel::new(true),
            selected: BTreeSet::new(),
            fresh: BTreeSet::new(),
            want: None,
            confirm: None,
            saving: None,
            saved: Saved::load_at(saved_at),
            checked: None,
            asking: false,
            again: false,
            due: false,
            older: false,
            reading: None,
            pins_new: Vec::new(),
            sort,
            columns: Vec::new(),
            resort: None,
            split,
            preview: crate::activity_preview::ActivityPreview::new(cx),
        }
    }
}

/// The list's own order: newest first.
const NEWEST: ActivitySort = ActivitySort { by: ActivitySortBy::When, up: false };

/// The column of the list an order is by, by its key.
fn column_of(by: ActivitySortBy) -> &'static str {
    match by {
        ActivitySortBy::When => "When",
        ActivitySortBy::Who => "Who",
        ActivitySortBy::What => "What",
    }
}

/// What a list was asked for: the tree, the filter and the order it was asked in; the
/// page after those listed, to be put after them, where `past`.
#[derive(Clone, Debug)]
pub struct Asked {
    pub tree: String,
    pub filter: Filter,
    pub sort: Option<ActivitySort>,
    pub past: bool,
}

/// Items being saved: how far, and the way to stop.
pub struct Saving {
    pub stop: Arc<AtomicBool>,
    pub progress: Progress,
}

#[derive(Clone, Debug)]
pub enum ActivityMsg {
    /// The list asked for again now (its gathering's moment up).
    Ask,
    /// The daemon's answer, on the connection asked, to what was asked.
    Listed(Weak<ArmadaConn>, Asked, Result<ActivityPage, String>),
    /// A column's title clicked: the list sorted by it (again: the other way).
    Sorted,
    Filter(usize),
    Picked,
    /// A row opened (a double click, Return): a file saved, or opened once saved; anything
    /// else shown where it is.
    Opened(usize),
    /// A row's own menu asked for (a right click), where.
    Context(usize, olo_kit::Point<olo_kit::Pixels>),
    Save,
    SaveAll,
    Open,
    ShowInFolder,
    Archive(bool),
    RemoveFiles,
    ConfirmRemove,
    CancelRemove,
    Progress(Progress),
    Stop,
    /// One file saved (its id, where), as the rest go on.
    Saved(String, PathBuf),
    /// Saving ended: why it stopped short, if it did, and whether the person stopped it.
    SavingEnded(Option<String>, bool),
    /// The host's answer to an archive or a removal, and what to say of it.
    Done(u64, Result<(), String>, String),
    /// The preview split divider was dragged or double-clicked.
    SplitMoved,
    /// An async preview load finished or a picture preview was clicked.
    Preview(crate::activity_preview::PreviewMsg),
}

/// Where this app saved the files of each tree on each host: this computer's own.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Saved {
    /// Where it is kept (the window's, [`crate::config::AppFiles`]).
    #[serde(skip)]
    path: PathBuf,
    #[serde(default)]
    hosts: BTreeMap<String, BTreeMap<String, BTreeMap<String, PathBuf>>>,
}

impl Saved {
    /// Its file in the state folder `state` (`olo_kit::state_dir()`, the account's).
    pub(crate) fn file_in(state: &Path) -> PathBuf {
        state.join("armada").join("saved.json")
    }

    fn load_at(path: PathBuf) -> Saved {
        let saved = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Saved { path, ..saved }
    }

    /// Written whole beside the app's other state (a few KB: a moment). Not one read from
    /// anywhere but its file (a test's), which has nowhere to go.
    fn keep(&self) {
        let path = &self.path;
        if path.as_os_str().is_empty() {
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec(self) {
            let part = path.with_extension("json.part");
            if std::fs::write(&part, json).is_ok() {
                let _ = std::fs::rename(&part, path);
            }
        }
    }

    /// Where item `item` of project `tree` on host `host` (as the app keys it) was saved.
    pub(crate) fn get(&self, host: &str, tree: &str, item: &str) -> Option<&PathBuf> {
        self.hosts.get(host)?.get(tree)?.get(item)
    }

    /// Item `item` of project `tree` on host `host` saved at `path`: kept.
    pub(crate) fn put(&mut self, host: &str, tree: &str, item: &str, path: PathBuf) {
        self.hosts.entry(host.to_owned()).or_default().entry(tree.to_owned()).or_default().insert(item.to_owned(), path);
        self.keep();
    }
}

/// The event stores a menu outcome. An older daemon sent the app
/// only the English line. Keep the two inputs distinct.
fn codex_menu(outcome: Option<&str>, line: &str) -> Option<&'static str> {
    Some(match (outcome, line) {
        (Some("kept_model"), _) | (None, "Armada kept the model at Codex’s rate-limit menu.") => olo_kit::tr!("Armada kept the model at Codex’s rate-limit menu."),
        (Some("changed"), _) | (None, "Codex’s rate-limit menu has changed. Choose an option in the terminal.") => {
            olo_kit::tr!("Codex’s rate-limit menu has changed. Choose an option in the terminal.")
        }
        (Some("still_open"), _) | (None, "Codex’s rate-limit menu stayed open. Choose an option in the terminal.") => {
            olo_kit::tr!("Codex’s rate-limit menu stayed open. Choose an option in the terminal.")
        }
        (Some("unverified_keys"), _) | (None, "Armada couldn’t verify the shortcut for Codex’s rate-limit menu. Choose an option in the terminal.") => {
            olo_kit::tr!("Armada couldn’t verify the shortcut for Codex’s rate-limit menu. Choose an option in the terminal.")
        }
        _ => return None,
    })
}

fn release_name(target: &str) -> &str {
    if target == "this release" { olo_kit::tr!("this release") } else { target }
}

/// The project sees the program and its own agents. The account name belongs in Providers.
fn account_line(program: olo_armada_proto::CliKind, step: olo_armada_proto::activity::AccountStep, who: &str) -> String {
    use crate::provider_accounts::{mode_name, time};
    use olo_armada_proto::activity::AccountStep as S;
    use olo_kit::{tr, words};

    let text = match step {
        S::ChangeRequested => tr!("Armada started the account change.").to_owned(),
        S::WaitingForHandoffs => tr!("Waiting for agents to finish their handoffs.").to_owned(),
        S::ModeChanged { mode } => tr!("Armada changed the sign-in mode to {}.", words::tr(mode_name(mode))),
        S::ModeBlocked => tr!("Armada couldn’t finish the mode change. Check Providers.").to_owned(),
        S::Added => tr!("Account added.").to_owned(),
        S::NotAdded => tr!("No account added.").to_owned(),
        S::LoginBlocked => tr!("Armada couldn’t verify the account after sign-in. Check Providers.").to_owned(),
        S::PauseRequested => tr!("Armada asked {} to write a handoff and pause.", who),
        S::Stopping { missing: 0 } => tr!("Armada is stopping {} and its jobs.", who),
        S::Stopping { missing } => tr!("Armada is stopping {} and its jobs. {}.", who, words::count(missing as u64, "1 handoff is missing", "{n} handoffs are missing")),
        S::Saved => tr!("Armada saved the sign-in and transcript for {}.", who),
        S::MissingHandoff => tr!("{} stopped without a handoff. The next session will use the saved transcript.", who),
        S::RepairTranscript => tr!("Restore the transcript for {} in its original workspace, then retry the account change.", who),
        S::SaveBlocked => tr!("Armada couldn’t confirm the save for {}. The original files are still on this host.", who),
        S::PauseBlocked => tr!("Armada couldn’t save the pause for {}. Check the database and retry.", who),
        S::StopBlocked => tr!("Check the jobs, pins and locks for {}. Armada couldn’t verify that all work stopped.", who),
        S::SwitchBlocked => tr!("Armada couldn’t change accounts for {}. Check Providers.", who),
        S::WaitingForQuota { wake, expected } => match (wake, expected) {
            (Some(next), Some(reset)) if next != reset => tr!("{} is waiting for quota. Expected reset at {}. Next check at {}.", who, time(reset), time(next)),
            (_, Some(reset)) => tr!("{} is waiting for quota. Expected reset at {}.", who, time(reset)),
            (Some(next), None) => tr!("{} is waiting for quota. Next check at {}.", who, time(next)),
            (None, None) => tr!("{} is waiting for quota.", who),
        },
        S::Changed => tr!("Armada changed the active account.").to_owned(),
        S::Resumed => tr!("{} resumed in a fresh session with the saved transcript.", who),
        S::RestartBlocked => tr!("{} couldn’t resume. Check Providers.", who),
        S::Finished => tr!("Armada finished the account handoff.").to_owned(),
    };
    format!("{} · {text}", program.display_name())
}

/// Translate only Armada's words. Keep what the person typed, even if it
/// contains the name of an action or punctuation used in the English line.
fn activity_line(item: &ActivityItem, wording: &olo_armada_proto::activity::ActivityWording) -> Option<String> {
    use olo_armada_proto::activity::{ActivitySender, ActivityWording as W};
    use olo_armada_proto::{JobStatus, PinWaitsOn};
    use olo_kit::{tr, words};

    let who = who_of(item).unwrap_or_else(|| words::tr("Someone"));
    let with_text = |line: String, text: &str| if text.is_empty() { line } else { tr!("{}: {}", line, text) };
    let folded = |fold: &Option<bool>, what: String| match fold {
        Some(true) => tr!("{} collapsed {}", who, what),
        Some(false) => tr!("{} expanded {}", who, what),
        None => tr!("{} let fold as its view suggests {}", who, what),
    };
    let until_utc = |until: i64| {
        let m = until.div_euclid(60).rem_euclid(1440);
        format!("{:02}:{:02} UTC", m / 60, m % 60)
    };
    Some(match wording {
        W::ShareExpired { item } => tr!("Sharing expired for Vault item {}.", item),
        W::ShareRefused { item, caller } => tr!("Vault item {} is no longer shared. The service refused a request from {}.", item, caller),
        W::Signed { repo, tag, role, item } => tr!("{} signed {} {} with the {} key ({}).", who, repo, tag, role, item),
        W::HostUpdated { target, skills, screens, from } => {
            let mut pieces = Vec::new();
            if *screens {
                let versions = from.as_ref().map_or_else(|| target.clone(), |old| format!("{old} → {target}"));
                pieces.push(format!("{} {versions}", tr!("Agent Screens")));
            }
            if *skills {
                pieces.push(tr!("Skills").to_owned());
            }
            tr!("Host updated to {} · {}", release_name(target), pieces.join(", "))
        }
        W::HostNeedsHelper { target } => tr!("Connect to the host once with Olo Agent Armada to update Agent Screens to {}.", release_name(target)),
        W::HostHeld { target, screens } => {
            let line = tr!("Agent Screens will update to {} when the running screens stop.", release_name(target));
            if screens.is_empty() { line } else { tr!("{} · {}", line, screens.join(", ")) }
        }
        W::HostFailed { target, reason } if reason == olo_armada_proto::release::SCREENS_MISSING => {
            tr!("Agent Screens is missing after the update to {}. Choose Set Up Agent Screens in Olo Agent Armada.", release_name(target))
        }
        W::HostFailed { target, reason } if reason == olo_armada_proto::release::SCREENS_NEWER => {
            tr!("Agent Screens is newer than {}. Keep the installed release.", release_name(target))
        }
        W::HostFailed { target, reason } => tr!("Agent Screens could not update to {} ({}). Press Update in Olo Agent Armada to try again.", release_name(target), words::of_said(reason)),
        W::CodexMenu { outcome } => codex_menu(Some(outcome), &item.line)?.to_owned(),
        W::Settings { whose, clauses, unread } => {
            let parts = crate::brings_said::clauses(*whose, clauses, unread);
            if parts.len() != clauses.len() + unread.len() || parts.is_empty() {
                return None;
            }
            tr!("{} started · {}", who, parts.join(" · "))
        }
        W::Waiting { excerpt } => with_text(tr!("{} is waiting for you", who), excerpt.as_deref().unwrap_or_default()),
        W::PinChanged { title, last, multiple } => match (item.count, multiple) {
            (1, _) => tr!("{} changed the pin “{}”", last, title),
            (n, true) => tr!("The pin “{}” was changed {} times, last by {}", title, n, last),
            (n, false) => tr!("{} changed the pin “{}” {} times", last, title, n),
        },
        W::FileSent { name, size, note } => {
            let amount = if *size < 1000 { format!("{size} B") } else { size_said(*size) };
            with_text(tr!("{} sent {} ({})", who, name, amount), note.as_deref().unwrap_or_default())
        }
        W::PinAdded { title } => tr!("{} pinned “{}”", who, title),
        W::PinRemoved { title } => tr!("{} removed the pin “{}”", who, title),
        W::PinTransferred { title, from, to } => tr!("{} gave the pin “{}” to {} and removed the command set by {}", who, title, to, from),
        W::PinSourceOff { title } => tr!("{} removed the source of the pin “{}”", who, title),
        W::PinSourceSet { title, command, seconds, cwd } => tr!("{} set the pin “{}” to run “{}” every {} s in {}", who, title, command, seconds, cwd),
        W::Question { prompt, dialog } => match dialog.as_deref().and_then(crate::question_label) {
            Some(label) => tr!("{}: {}", who, label),
            None => tr!("{} asks: {}", who, prompt),
        },
        W::ApprovalNeeded { summary, call, silent } => {
            let line = with_text(tr!("{} asks: {}", who, summary), call.as_deref().unwrap_or_default());
            if *silent { tr!("{} · {}", line, tr!("The hook sent no request. Armada read this from the screen.")) } else { line }
        }
        W::UnreadApproval { tool, call } => {
            let what = match tool.as_deref() {
                Some("Bash") => tr!("{} asks to run a command", who),
                Some(tool) => tr!("{} asks to use {}", who, tool),
                None => tr!("{} asks to use a tool", who),
            };
            tr!("{} · {}", with_text(what, call), tr!("The prompt is too tall to read here. Answer in the agent’s terminal."))
        }
        W::PinAsked { title, waits, why } => {
            let message = match waits {
                Some(PinWaitsOn::Answer) => tr!("{} waits for your answer on the pin “{}”", who, title),
                Some(PinWaitsOn::Approval) => tr!("{} waits for your approval of the pin “{}”", who, title),
                _ => tr!("{} asks you to look at the pin “{}”", who, title),
            };
            with_text(message, why)
        }
        W::DecisionAsked { text } => tr!("{} asks you to decide: {}", who, text),
        W::Quota { provider, menu: true } => tr!("{} ran out of quota ({}). Choose an option in the terminal.", who, provider),
        W::Quota { provider, menu: false } => tr!("{} ran out of quota ({})", who, provider),
        W::CutOff { why: Some(why) } => words::of_said(&format!("{who} is cut off from the daemon: {why}")),
        W::CutOff { why: None } => tr!("{} is cut off from the daemon", who),
        W::ExitAtStart { code, first } => tr!("{} stopped as it started: it exited with code {}: {}", who, code, first),
        W::Exited { code } => tr!("{} stopped: it exited with code {}", who, code),
        W::Lost => tr!("Olo Agent Armada lost contact with {} when it restarted on the host.", who),
        W::ChooseConversation => tr!("{}’s conversation may have changed. Choose which one to resume.", who),
        W::UnknownScreen { kept, tries, sender, excerpt, inspect } => {
            let held = if item.state == ActivityState::Open {
                words::count(*kept, "1 message is held behind an unknown screen.", "{n} messages are held behind an unknown screen.")
            } else {
                words::count(*kept, "1 message was held behind an unknown screen.", "{n} messages were held behind an unknown screen.")
            };
            let mut parts = vec![tr!("{}: {}", who, held), tr!("Delivery attempts: {}", tries)];
            if let Some(sender) = sender {
                let name = match sender {
                    ActivitySender::Person { name: Some(name) } => tr!("{} ({})", name, tr!("Person")),
                    ActivitySender::Person { name: None } => tr!("Person").to_owned(),
                    ActivitySender::Peer { name } => tr!("Agent: {}", name),
                    ActivitySender::Relayed { name, via } => tr!("{} via agent {} (no approval)", name, via),
                    ActivitySender::Unknown => return None,
                };
                parts.push(with_text(tr!("Oldest message from {}", name), excerpt.as_deref().unwrap_or_default()));
            }
            if let Some(command) = inspect {
                parts.push(tr!("Inspect with {}", command));
            }
            parts.join(" · ")
        }
        W::JobResult { name, status, code } => match status {
            JobStatus::Succeeded => tr!("Job {} passed", name),
            JobStatus::Cancelled => tr!("Job {} was cancelled", name),
            _ => match code {
                Some(code) => tr!("Job {} failed (exit {})", name, code),
                None => tr!("Job {} failed (no exit code)", name),
            },
        },
        W::JobAsking { name } => tr!("Job {} may be waiting for an answer in its terminal", name),
        W::Generic => match item.kind {
            ActivityKind::File => tr!("{} sent a file", who),
            ActivityKind::Pin => tr!("{} changed a pin", who),
            ActivityKind::WantsYou => tr!("{} asked for your attention", who),
            ActivityKind::Agent => tr!("{} stopped running", who),
            ActivityKind::Job => tr!("A job ended").to_owned(),
            ActivityKind::People => tr!("{} did something", who),
            ActivityKind::Unknown => return None,
        },
        W::PortForwarded { port, person } => tr!("{} forwarded port {} for {}.", who, port, person),
        W::PortChanged { port, person } => tr!("{} changed the forward to port {} for {}.", who, port, person),
        W::PortStopped { port, person } => tr!("{} stopped forwarding port {} for {}.", who, port, person),
        W::Pressed { action, title } => tr!("{} pressed “{}” on the pin “{}”", who, action, title),
        W::Command { handle, text } => tr!("{} gave {} its own command: {}", who, handle, text),
        W::Message { handle, text } if text.is_empty() => tr!("{} sent {} a message", who, handle),
        W::Message { handle, text } => tr!("{} told {}: {}", who, handle, text),
        W::AccountHold { hold } => crate::account_hold_line(hold),
        W::Account { program, step } => account_line(*program, *step, who),
        W::Started { handle } => tr!("{} started {}", who, handle),
        W::Paused { handle } => tr!("{} paused {}", who, handle),
        W::WindDown { handle } => tr!("{} asked {} to wind down and save its work", who, handle),
        W::Approval { handle, label } if label.is_empty() => tr!("{} answered {}’s approval", who, handle),
        W::Approval { handle, label } => tr!("{} answered {}’s approval: {}", who, handle, label),
        W::Board { text, section, removed } => {
            // The daemon writes the full section name. Translations use
            // the label on the board (“Next” elsewhere is a button).
            let name = if words::current().code == "en" { section.label() } else { crate::board::short_label(*section) };
            if *removed { tr!("{} took “{}” off the Status Board, from {}", who, text, name) } else { tr!("{} put “{}” under {} on the Status Board", who, text, name) }
        }
        W::Conversation { handle, fresh: true } => tr!("{} chose a new conversation for {}", who, handle),
        W::Conversation { handle, fresh: false } => tr!("{} chose the conversation {} resumes", who, handle),
        W::MadeProject { name, folder } => tr!("{} made the project “{}”, in {}", who, name, folder),
        W::RenamedProject { from, to } => tr!("{} renamed the project “{}” to “{}”", who, from, to),
        W::MovedProject { name, folder } => tr!("{} changed the folder of the project “{}” to {}", who, name, folder),
        W::AppliedManifest { name } => tr!("{} changed the project “{}” from a manifest", who, name),
        W::MadeLead { handle, fork: true } => tr!("{} made the fork {} the project’s lead", who, handle),
        W::MadeLead { handle, fork: false } => tr!("{} made {} the project’s lead", who, handle),
        W::Resumed { handle } => tr!("{} resumed {}", who, handle),
        W::Stopped { handle } => tr!("{} stopped {}", who, handle),
        W::Removed { handle } => tr!("{} removed {}", who, handle),
        W::Answered { handle } => tr!("{} answered {}’s question", who, handle),
        W::FoldPin { title, fold } => folded(fold, tr!("“{}”", title)),
        W::FoldPins { count, fold } => folded(fold, words::count(*count, "{n} pin", "{n} pins")),
        W::FoldSection { title, section, fold } => folded(fold, tr!("the section “{}” of “{}”", section, title)),
        W::FoldSections { title, count, fold } => folded(fold, tr!("{} of “{}”", words::count(*count, "{n} section", "{n} sections"), title)),
        W::Acknowledged { title } => tr!("{} said Got It to “{}”", who, title),
        W::Switched { handle, setting, on } => {
            let name = match setting.as_str() {
                "auto_approve" => return Some(if *on { tr!("{} turned Auto Approve on for {}", who, handle) } else { tr!("{} turned Auto Approve off for {}", who, handle) }),
                "keep_going" => tr!("Keep It Going"),
                "full_permissions" => tr!("Full Permissions"),
                "account_mcp" => tr!("the account’s MCP servers"),
                _ => return None,
            };
            if *on { tr!("{} turned {} on for {}", who, name, handle) } else { tr!("{} turned {} off for {}", who, name, handle) }
        }
        W::KeepGoingMessage { handle } => tr!("{} changed Keep It Going’s words for {}", who, handle),
        W::ChangedSettings { handle, settings } => {
            let (last, rest) = settings.split_last()?;
            let mut list = rest.iter().map(|key| setting_name(key));
            let last = setting_name(last)?;
            let names = if let Some(first) = list.next() {
                let others = list.try_fold(first?.to_owned(), |s, name| Some(tr!("{}, {}", s, name?)))?;
                tr!("{} and {}", others, last)
            } else {
                last.to_owned()
            };
            tr!("{} changed {}’s {}", who, handle, names)
        }
        W::HeldCountdown { handle } => tr!("{} stopped Auto Approve’s countdown on {}", who, handle),
        W::AddedReminder { handle, text } => tr!("{} added a reminder for {}: {}", who, handle, text),
        W::EditedReminder { handle, text } => tr!("{} changed a reminder of {}’s: {}", who, handle, text),
        W::RemovedReminder { handle, text } => tr!("{} removed a reminder of {}’s: {}", who, handle, text),
        W::GaveReminder { handle, text } => tr!("{} gave {} its reminder: {}", who, handle, text),
        W::ChangedHarness { handle, from, from_model, entry, to, to_model } => {
            let choice = |cli: &str, model: &Option<String>, entry: bool| {
                let model = model.as_deref().unwrap_or_else(|| tr!("CLI default"));
                let cli = if cli == "Command" { tr!("Command") } else { cli };
                if entry { tr!("{} ({})", cli, tr!("entry model {}", model)) } else { tr!("{} ({})", cli, model) }
            };
            tr!("{} changed {} from {} to {}", who, handle, choice(from, from_model, *entry), choice(to, to_model, false))
        }
        W::Elevated { handle, minutes, until } => tr!("{} elevated {} for {}, until {}", who, handle, words::count(*minutes, "{n} minute", "{n} minutes"), until_utc(*until)),
        W::ResetElevation { handle, until } => tr!("{} reset {}’s elevation until {}", who, handle, until_utc(*until)),
        W::EndedElevation { handle } => tr!("{} ended {}’s elevation", who, handle),
        W::Unknown => return None,
    })
}

fn setting_name(key: &str) -> Option<&'static str> {
    use olo_kit::tr;
    Some(match key {
        "model" => tr!("model"),
        "effort" => tr!("effort"),
        "allow_token_pool" => tr!("use of the Token Pool"),
        "keep_going_message" => tr!("Keep It Going’s words"),
        "keep_going_after_minutes" => tr!("Keep It Going’s wait"),
        "keep_going_in_a_row" => tr!("Keep It Going’s most in a row"),
        "auto_approve_after_secs" => tr!("Auto Approve’s countdown"),
        "kept_prompt" => tr!("kept prompt"),
        "environment" => tr!("environment"),
        "denied tools" => tr!("denied tools"),
        "flags" => tr!("flags"),
        "tags" => tr!("tags"),
        _ => return None,
    })
}

/// An older daemon or event may have only the English line. Check the
/// event kind too, since a message can contain any of these phrases.
fn translated_activity(item: &ActivityItem) -> Option<String> {
    use olo_kit::tr;

    if let Some(wording) = item.wording.as_deref()
        && let Some(line) = activity_line(item, wording)
    {
        return Some(line);
    }
    let line = item.line.as_str();
    if item.kind == ActivityKind::Job {
        let job = line.strip_prefix("job ")?;
        return if let Some(name) = job.strip_suffix(" passed") {
            Some(tr!("Job {} passed", name))
        } else if let Some(name) = job.strip_suffix(" was cancelled") {
            Some(tr!("Job {} was cancelled", name))
        } else if let Some(name) = job.strip_suffix(" may be waiting at its terminal for an answer") {
            Some(tr!("Job {} may be waiting for an answer in its terminal", name))
        } else if let Some(name) = job.strip_suffix(" failed (no exit code)") {
            Some(tr!("Job {} failed (no exit code)", name))
        } else {
            let (name, code) = job.strip_suffix(')')?.rsplit_once(" failed (exit ")?;
            Some(tr!("Job {} failed (exit {})", name, code))
        };
    }
    let who = who_of(item)?;
    let action = line.strip_prefix(who)?;
    match item.kind {
        ActivityKind::People => {
            if let Some(message) = action.strip_prefix(" told ") {
                let (handle, text) = message.split_once(": ")?;
                return Some(tr!("{} told {}: {}", who, handle, text));
            }
            if let Some(handle) = action.strip_prefix(" started ") {
                return Some(tr!("{} started {}", who, handle));
            }
            if let Some(project) = action.strip_prefix(" made the project “") {
                let (name, folder) = project.split_once("”, in ")?;
                return Some(tr!("{} made the project “{}”, in {}", who, name, folder));
            }
            if let Some(project) = action.strip_prefix(" renamed the project “") {
                let (from, to) = project.strip_suffix('”')?.split_once("” to “")?;
                return Some(tr!("{} renamed the project “{}” to “{}”", who, from, to));
            }
            if let Some(project) = action.strip_prefix(" changed the folder of the project “") {
                let (name, folder) = project.split_once("” to ")?;
                return Some(tr!("{} changed the folder of the project “{}” to {}", who, name, folder));
            }
            if let Some(card) = action.strip_prefix(" put “") {
                let (text, label) = card.strip_suffix(" on the Status Board")?.rsplit_once("” under ")?;
                let section = crate::board::SECTIONS.into_iter().find(|s| s.label() == label)?;
                return Some(tr!("{} put “{}” under {} on the Status Board", who, text, crate::board::short_label(section)));
            }
            if let Some(reminder) = action.strip_prefix(" added a reminder for ") {
                let (handle, text) = reminder.split_once(": ")?;
                return Some(tr!("{} added a reminder for {}: {}", who, handle, text));
            }
            if let Some(handle) = action.strip_prefix(" turned Auto Approve on for ") {
                return Some(tr!("{} turned Auto Approve on for {}", who, handle));
            }
            if let Some(handle) = action.strip_prefix(" turned Auto Approve off for ") {
                return Some(tr!("{} turned Auto Approve off for {}", who, handle));
            }
            if let Some(handle) = action.strip_prefix(" chose the conversation ").and_then(|s| s.strip_suffix(" resumes")) {
                return Some(tr!("{} chose the conversation {} resumes", who, handle));
            }
            None
        }
        ActivityKind::Pin => {
            if let Some(title) = action.strip_prefix(" pinned “") {
                return Some(tr!("{} pinned “{}”", who, title.strip_suffix('”')?));
            }
            let changed = action.strip_prefix(" changed the pin “")?;
            if let Some(title) = changed.strip_suffix('”') {
                return Some(tr!("{} changed the pin “{}”", who, title));
            }
            let (title, n) = changed.strip_suffix(" times")?.rsplit_once("” ")?;
            Some(tr!("{} changed the pin “{}” {} times", who, title, n))
        }
        ActivityKind::WantsYou if matches!(item.target, ActivityTarget::Decision { .. }) => Some(tr!("{} asks you to decide: {}", who, action.strip_prefix(" asks you to decide: ")?)),
        ActivityKind::Agent => {
            if let Some(reason) = action.strip_prefix(" stopped as it started: it exited with code ") {
                let (code, text) = reason.split_once(": ")?;
                return Some(tr!("{} stopped as it started: it exited with code {}: {}", who, code, text));
            }
            if let Some(code) = action.strip_prefix(" stopped: it exited with code ") {
                return Some(tr!("{} stopped: it exited with code {}", who, code));
            }
            if action == " stopped: it was lost as the host’s Olo Agent Armada restarted" {
                return Some(tr!("Olo Agent Armada lost contact with {} when it restarted on the host.", who));
            }
            if let Some(provider) = action.strip_prefix(" ran out of quota (") {
                if let Some(name) = provider.strip_suffix("): its menu is yours to answer") {
                    return Some(tr!("{} ran out of quota ({}). Choose an option in the terminal.", who, name));
                }
                return Some(tr!("{} ran out of quota ({})", who, provider.strip_suffix(')')?));
            }
            action.starts_with(" is cut off from the daemon").then(|| olo_kit::words::of_said(line))
        }
        ActivityKind::File => {
            let file = item.file.as_ref()?;
            let sent = action.strip_prefix(" sent ")?.strip_prefix(&file.name)?.strip_prefix(" (")?;
            let (size, note) = sent.split_once(')')?;
            Some(format!("{}{note}", tr!("{} sent {} ({})", who, file.name, size)))
        }
        _ => None,
    }
}

impl ArmadaApp {
    /// The tree shown changed, or the host: its list asked for, the last one's let go.
    pub(crate) fn activity_tree(&mut self, cx: &mut Cx<Self>) {
        let host = self.host_key();
        if self.activity.tree_id == self.active_tree && self.activity.host == host {
            return;
        }
        self.activity.asking = false;
        self.activity.again = false;
        self.activity.tree_id = self.active_tree.clone();
        self.activity.host = host;
        self.activity.items.clear();
        self.activity.listed = false;
        self.activity.newest = 0;
        self.activity.unseen = 0;
        self.activity.pins_new.clear();
        self.pins_left();
        self.activity.selected.clear();
        self.activity.fresh.clear();
        self.activity.confirm = None;
        self.activity.preview.clear();
        self.activity_sync_rows();
        if !self.bringing_activity() {
            self.activity_ask(false, cx);
        }
    }

    /// Whether event `ev` may change the Activity list: an event that is an item of it (a
    /// turn's end only of a top-level agent, whose person it waits for; an exit only on a
    /// failure; a job only failed), as the daemon itself decides ([`activity_of`]).
    pub(crate) fn activity_concerns(&self, ev: &olo_armada_proto::ArmadaEvent) -> bool {
        // (A job archived or put back is no item, and changes its lines: drawn seen for
        // everyone, or news again. Not asked again, an archived job's "may be waiting at its
        // terminal" stayed new in the list and in the tab's count.)
        if ev.kind == olo_armada_proto::EventKind::JobArchived {
            return self.activity.tree_id.as_deref() == Some(ev.tree_id.as_str());
        }
        match activity_of(ev.kind, ev.handle.as_deref(), &ev.payload) {
            Some((act::IDLE, handle)) => self.activity.tree_id.as_deref() == Some(ev.tree_id.as_str()) && self.agents.iter().any(|a| a.handle == handle && a.parent_handle.is_none()),
            Some(_) => true,
            None => false,
        }
    }

    /// Whether agent `was`, now `now`, changes an item the list shows: the approval or the
    /// question it stood on answered, a top-level agent no longer waiting for its person, a
    /// stopped agent running again.
    pub(crate) fn activity_agent_changed(&self, was: &olo_armada_proto::AgentView, now: &olo_armada_proto::AgentView) -> bool {
        let listed = |of: &dyn Fn(&ActivityItem) -> bool| self.activity.items.iter().any(|i| i.state == ActivityState::Open && i.by.as_deref() == Some(now.handle.as_str()) && of(i));
        let answered = was.state.needs_attention() && !now.state.needs_attention() && listed(&|i| i.kind == ActivityKind::WantsYou);
        let waiting = |a: &olo_armada_proto::AgentView| a.parent_handle.is_none() && matches!(a.state, olo_armada_proto::AgentState::Idle) && a.wait_state == olo_armada_proto::WaitState::WaitingForLead;
        // (Out of quota counts as live: its work going on again is running again too.)
        let running = |s: &olo_armada_proto::AgentState| s.is_live() && !matches!(s, olo_armada_proto::AgentState::QuotaExhausted { .. });
        let runs = !running(&was.state) && running(&now.state) && listed(&|i| i.kind == ActivityKind::Agent);
        answered || (waiting(was) && !waiting(now)) || runs
    }

    /// Whether the board, now `entries`, answers a decision the list shows open.
    pub(crate) fn activity_board_changed(&self, entries: &[olo_armada_proto::BoardEntry]) -> bool {
        self.activity.items.iter().any(|i| {
            matches!(&i.target, ActivityTarget::Decision { entry_id } if i.state == ActivityState::Open
                && !entries.iter().any(|e| &e.id == entry_id && e.section == olo_armada_proto::BoardSection::DecisionsForOwner))
        })
    }

    /// The daemon told of something that may change the list (an event of the tree shown,
    /// a file removed, the board changed): asked for again a moment after, once.
    /// Pin `name`'s counted changes are news (`ServerPush::PinNews`): asked again where its
    /// changes' row is drawn seen. Once it is new, or drawn new while the tab is in front,
    /// nothing more is asked for it. (That row is the pin's newest: its first change was
    /// written at once, after the pin was made. Its "pinned" row is no reason to ask.)
    pub(crate) fn activity_pin_news(&mut self, tree_id: &str, name: &str, cx: &mut Cx<Self>) {
        let newest = self.activity.items.iter().find(|i| matches!(&i.target, ActivityTarget::Pin { name: n } if n == name));
        if newest.is_some_and(|i| i.seen && !self.activity.fresh.contains(&i.seq) && i.state == ActivityState::Open) {
            self.activity_poke(tree_id, cx);
        }
    }

    /// How far the host has come reading its older history (`ServerPush::ActivityRead`):
    /// said where the tab waits on it, and the list asked again as it ends.
    pub(crate) fn activity_read(&mut self, read: u64, of: u64, cx: &mut Cx<Self>) {
        if read >= of {
            if let Some(tree) = self.activity.tree_id.clone() {
                self.activity_poke(&tree, cx);
            }
        } else if let Some(reading) = self.activity.reading.as_mut() {
            *reading = ActivityReading { read, of };
            cx.invalidate();
        }
    }

    pub(crate) fn activity_poke(&mut self, tree_id: &str, cx: &mut Cx<Self>) {
        if self.activity.tree_id.as_deref() != Some(tree_id) || std::mem::replace(&mut self.activity.due, true) {
            return;
        }
        cx.after(GATHER, Msg::Activity(ActivityMsg::Ask));
    }

    /// Whether the host sorts its Activity as the person chooses (an older one lists newest
    /// first whatever is asked: its headers sort nothing).
    fn activity_sorts(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.activity && s.activity_sort)
    }

    /// The order the list is asked in: the person's, where the host sorts.
    pub(super) fn activity_order(&self) -> Option<ActivitySort> {
        self.activity.sort.filter(|_| self.activity_sorts())
    }

    /// The list asked of the host on a worker: the first page, or where `past`, the one
    /// after those listed. One at a time: asked while one is out, it is asked again after.
    fn activity_ask(&mut self, past: bool, cx: &mut Cx<Self>) {
        let (Some(conn), Some(tree)) = (self.conn.clone(), self.activity.tree_id.clone()) else { return };
        if self.activity.asking {
            self.activity.again = true;
            return;
        }
        self.activity.asking = true;
        let filter = self.activity.filter;
        // (Asked again, as many as are loaded, so a list scrolled down stays as it was: past a
        // page's most, the rest after it, a page at a time.)
        let loaded = self.activity.items.len() as u32;
        let limit = if past { PAGE } else { loaded.clamp(PAGE, ACTIVITY_PAGE_MAX) };
        // (What is new since the last list, whatever the filter shows: its notes.)
        let news_after = (self.activity.listed && !past).then_some(self.activity.newest);
        let sort = self.activity_order();
        let after = if past { page_after(&self.activity.items, sort.is_some()) } else { (None, 0) };
        // (A sort just chosen: the list asked on till the row it follows is in it.)
        let reach = self.activity.resort.flatten().filter(|_| !past);
        let older = !self.status.as_ref().is_some_and(|s| s.activity);
        let weak = Arc::downgrade(&conn);
        let asked_tree = tree.clone();
        cx.work(
            move || {
                if older {
                    // (A daemon with no Activity: its files, as items, all of them seen.)
                    return match conn.call(Request::DeliveryList { tree_id: tree }) {
                        Ok(ResponseData::Deliveries(files)) => Ok(files_alone(files, filter)),
                        Ok(_) => Err(olo_kit::tr!("The host’s answer wasn’t understood.").to_owned()),
                        Err(e) => Err(olo_kit_base::words::of_said(&e).to_string()),
                    };
                }
                let ask = |(before_seq, skip): (Option<u64>, u32), limit: u32, news_after: Option<u64>| {
                    let request = Request::ActivityList { tree_id: tree.clone(), kinds: filter.kinds(), archived: filter == Filter::Archived, before_seq, limit, news_after, sort, skip };
                    match conn.call(request) {
                        Ok(ResponseData::Activity(page)) => Ok(page),
                        Ok(_) => Err(olo_kit::tr!("The host’s answer wasn’t understood.").to_owned()),
                        Err(e) => Err(olo_kit_base::words::of_said(&e).to_string()),
                    }
                };
                let page = ask(after, limit, news_after)?;
                if past {
                    return Ok(page);
                }
                filled(page, loaded, reach, sort.is_some(), |listed, n| ask(page_after(listed, sort.is_some()), n, None))
            },
            move |page| Msg::Activity(ActivityMsg::Listed(weak, Asked { tree: asked_tree, filter, sort, past }, page)),
        );
    }

    fn activity_listed(&mut self, conn: Weak<ArmadaConn>, asked: Asked, page: Result<ActivityPage, String>, cx: &mut Cx<Self>) {
        let Asked { tree, filter, sort, past } = asked;
        if !self.still_connected_by(&conn) {
            return;
        }
        self.activity.asking = false;
        if self.activity.tree_id.as_deref() == Some(tree.as_str()) && self.activity.filter == filter && self.activity_order() == sort {
            match page {
                Ok(page) => self.activity_took(page, past, cx),
                // (Said where the list is; the last list stays.)
                Err(why) => self.toast = Some((olo_kit::tr!("Activity couldn’t be read: {}", why), true)),
            }
        }
        if std::mem::take(&mut self.activity.again) {
            self.activity_ask(false, cx);
        }
        cx.invalidate();
    }

    /// A pin of a project other than the one shown asks for the person, or waits on them
    /// (`ev`, a `PinAsked`): said in a note from the event, as Activity lists only the
    /// project shown. Pressed, its project is chosen and its pin shown.
    pub(crate) fn pin_asked_elsewhere(&mut self, ev: &olo_armada_proto::ArmadaEvent, cx: &mut Cx<Self>) {
        if ev.kind != olo_armada_proto::EventKind::PinAsked || self.active_tree.as_deref() == Some(ev.tree_id.as_str()) {
            return;
        }
        let Some(name) = ev.payload.get("name").and_then(|n| n.as_str()) else { return };
        let Some(tree) = self.trees.iter().find(|t| t.tree_id == ev.tree_id) else { return };
        let arrival = Arrival {
            host: self.host_key(),
            tree_id: ev.tree_id.clone(),
            tab: MainTab::Pins,
            also: Some((MainTab::Activity, None)),
            item_id: name.to_owned(),
            from: ev.handle.clone().unwrap_or_default(),
            title: ev.summary.clone(),
            body: crate::projects::name(tree).to_owned(),
            asks: true,
        };
        self.arrived(arrival, many_pins, cx);
    }

    /// A page taken: the list (or its older part), what is new said in a note, and, in
    /// front, seen.
    pub(super) fn activity_took(&mut self, mut page: ActivityPage, past: bool, cx: &mut Cx<Self>) {
        let pane = &mut self.activity;
        pane.checked = Some(chrono::Local::now().time());
        // (Nothing listed from part of the host's history, nor taken for listed: what was
        // done while it was read is no burst of notes after.)
        pane.reading = page.reading;
        if page.reading.is_some() {
            pane.items.clear();
            pane.more = false;
            pane.unseen = page.unseen;
            self.activity_sync_rows();
            return;
        }
        let translate = olo_kit::words::current().code != "en";
        for item in page.items.iter_mut().chain(&mut page.news) {
            // Account rows also need the local reset time in English.
            let account = matches!(item.wording.as_deref(), Some(olo_armada_proto::activity::ActivityWording::Account { .. }));
            if (translate || account) && let Some(line) = translated_activity(item) {
                item.line = line;
                continue;
            }
            if translate
                && item.kind == ActivityKind::Agent
                && let Some(line) = codex_menu(None, &item.line)
            {
                item.line = line.to_owned();
            }
        }
        pane.older = !self.status.as_ref().is_some_and(|s| s.activity);
        pane.total = page.total;
        if past {
            // (A page that brings nothing new ends the paging till the list is asked again:
            // its end still in view, the same page would be asked for by itself, for ever.)
            let sorted = self.activity_order().is_some();
            let pane = &mut self.activity;
            let (next, more) = next_part(&pane.items, sorted, page);
            pane.more = more;
            pane.items.extend(next);
            self.activity_sync_rows();
            return;
        }
        pane.more = page.more;
        pane.unseen = page.unseen;
        pane.pins_new = page.pins_new;
        let was_listed = std::mem::replace(&mut pane.listed, true);
        pane.newest = pane.newest.max(page.newest);
        // (What came since the last list, unseen, of every kind whatever the filter shows:
        // said. Not the first list of a tree: what waited for the person is the tab's count,
        // not a burst of notes.)
        let fresh: Vec<ActivityItem> = if was_listed { page.news } else { Vec::new() };
        pane.items = page.items;
        if let Some(seq) = pane.want
            && pane.items.iter().any(|i| i.seq == seq)
        {
            pane.want = None;
            self.activity_select(seq, cx);
        }
        let (host, tree) = (self.activity.host.clone(), self.activity.tree_id.clone().unwrap_or_default());
        let project = self.trees.iter().find(|t| t.tree_id == tree).map_or_else(|| tree.clone(), |t| crate::projects::name(t).to_owned());
        for item in fresh.into_iter().rev() {
            // (Nor what the person is looking at already: the agent asking, selected on the
            // Agent tab; a pin with Agent Pins in front; a decision with the Board.)
            let also = match &item.target {
                ActivityTarget::Approval { handle, .. } | ActivityTarget::Question { handle, .. } => Some((MainTab::Agent, Some(handle.clone()))),
                ActivityTarget::Pin { .. } => Some((MainTab::Pins, None)),
                ActivityTarget::Decision { .. } => Some((MainTab::Board, None)),
                _ => None,
            };
            let mut arrival = Arrival {
                host: host.clone(),
                tree_id: tree.clone(),
                tab: MainTab::Activity,
                also,
                item_id: item.seq.to_string(),
                from: item.by.clone().unwrap_or_default(),
                title: item.line.clone(),
                body: project.clone(),
                asks: item.kind == ActivityKind::WantsYou,
            };
            // (A pin's, pressed, shows the pin itself on Agent Pins: Activity in front, it is
            // no news either.)
            if let ActivityTarget::Pin { name } = &item.target {
                (arrival.tab, arrival.also, arrival.item_id) = (MainTab::Pins, Some((MainTab::Activity, None)), name.clone());
                self.arrived(arrival, many_pins, cx);
                continue;
            }
            self.arrived(arrival, many_new, cx);
        }
        self.activity_sync_rows();
        // (The list in a sort just chosen: the row it follows shown, where the keyboard is,
        // or its top.)
        if let Some(follow) = self.activity.resort.take() {
            let row = follow.and_then(|seq| self.activity.items.iter().position(|i| i.seq == seq));
            if let Some(row) = row {
                let mut state = self.activity.list.state_mut();
                (state.cursor, state.anchor) = (Some(row), Some(row));
            }
            self.activity.list.reveal(cx, row.unwrap_or(0));
        }
        self.activity_looked(cx);
        self.pins_looked(cx);
    }

    /// The tab in front, in the window the person is using: what it lists is seen now,
    /// and kept new on the rows until the tab is left.
    pub(crate) fn activity_looked(&mut self, cx: &mut Cx<Self>) {
        if self.tab != MainTab::Activity || !cx.is_window_active() || self.activity.older {
            return;
        }
        let unseen: Vec<&ActivityItem> = self.activity.items.iter().filter(|i| !i.seen && !i.archived).collect();
        if !unseen.is_empty() {
            let seqs: Vec<u64> = unseen.iter().flat_map(|i| i.seqs.iter().copied()).collect();
            let shown: Vec<u64> = unseen.iter().map(|i| i.seq).collect();
            self.activity.fresh.extend(shown);
            let n = self.activity.items.iter_mut().filter(|i| !i.seen && !i.archived).map(|i| i.seen = true).count() as u32;
            self.activity.unseen = self.activity.unseen.saturating_sub(n);
            self.activity_mark(seqs, Some(true), None, None, cx);
        }
        self.arrivals_seen(MainTab::Activity, cx);
    }

    /// The tab left: its items are no longer drawn new.
    pub(crate) fn activity_left(&mut self) {
        self.activity.fresh.clear();
    }

    /// The person's marks put on events `seqs` on a worker; said, where `said`.
    pub(crate) fn activity_mark(&mut self, seqs: Vec<u64>, seen: Option<bool>, archived: Option<bool>, said: Option<String>, cx: &mut Cx<Self>) {
        let (Some(conn), Some(tree)) = (self.conn.clone(), self.activity.tree_id.clone()) else { return };
        let project = self.project_generation;
        cx.work(
            move || match conn.call(Request::ActivityMark { tree_id: tree, seqs, seen, archived }) {
                Ok(ResponseData::Ok) => Ok(()),
                Ok(_) => Err(olo_kit::tr!("The host’s answer wasn’t understood.").to_owned()),
                Err(e) => Err(olo_kit_base::words::of_said(&e).to_string()),
            },
            move |answer| Msg::Activity(ActivityMsg::Done(project, answer, said.unwrap_or_default())),
        );
    }

    /// How many items the person hasn't seen (the tab's slate count).
    pub(crate) fn activity_unseen(&self) -> u32 {
        if self.activity.older { 0 } else { self.activity.unseen }
    }

    /// The item of event `seq` selected, alone (a note pressed).
    pub(crate) fn activity_select(&mut self, seq: u64, cx: &mut Cx<Self>) {
        let Some(row) = self.activity.items.iter().position(|i| i.seq == seq || i.seqs.contains(&seq)) else {
            self.activity.want = Some(seq);
            return;
        };
        self.activity.selected = BTreeSet::from([self.activity.items[row].seq]);
        self.activity_sync_rows();
        self.activity.list.reveal(cx, row);
        cx.invalidate();
    }

    /// A row's own menu: what the footer's buttons do for the selection, there too where
    /// the window is too narrow for them (a quarter has no Show in Folder or Remove File…).
    /// A row not selected is selected alone first.
    fn activity_context(&mut self, row: usize, at: olo_kit::Point<olo_kit::Pixels>, cx: &mut Cx<Self>) {
        let Some(seq) = self.activity.items.get(row).map(|i| i.seq) else { return };
        if !self.activity.selected.contains(&seq) {
            self.activity.selected = BTreeSet::from([seq]);
            self.activity_sync_rows();
        }
        let archived = self.activity.filter == Filter::Archived;
        let idle = self.activity.saving.is_none() && self.activity.confirm.is_none() && self.conn.is_some();
        let files = self.activity_chosen_files();
        let saved = files.iter().filter(|f| self.activity_saved(&f.item_id).is_some()).count();
        let (unsaved, files) = (files.len() - saved, files.len());
        let menu = Menu::new("Item")
            .item("Save", "save")
            .enabled(unsaved > 0 && idle)
            .item("Open", "open")
            .enabled(saved > 0 && idle)
            .item("Show in Folder", "show")
            .enabled(saved > 0 && idle)
            .separator()
            .item(if archived { "Unarchive" } else { "Archive" }, "archive")
            .enabled(idle && !self.activity.older)
            .item("Remove File…", "remove")
            .enabled(files > 0 && idle);
        let view = cx.view_ref();
        olo_kit::menu::context_menu(cx, menu, at, move |command, wcx| {
            let msg = match command {
                "save" => ActivityMsg::Save,
                "open" => ActivityMsg::Open,
                "show" => ActivityMsg::ShowInFolder,
                "archive" => ActivityMsg::Archive(!archived),
                "remove" => ActivityMsg::RemoveFiles,
                _ => return,
            };
            view.send(wcx, Msg::Activity(msg));
        });
        cx.invalidate();
    }

    /// What is selected, as items, in the list's order.
    fn activity_chosen(&self) -> Vec<&ActivityItem> {
        self.activity.items.iter().filter(|i| self.activity.selected.contains(&i.seq)).collect()
    }

    /// The files of what is selected that are still on the host.
    fn activity_chosen_files(&self) -> Vec<Delivery> {
        self.activity_chosen().into_iter().filter_map(|i| i.file.clone()).collect()
    }

    /// The list's selection, from the items selected (the rows move as items come and go).
    pub(super) fn activity_sync_rows(&mut self) {
        self.activity.who_names = self.activity.items.iter().filter_map(|i| who_of(i).map(|w| (w.to_owned(), is_persons(i)))).collect();
        let rows: Vec<u64> = self.activity.items.iter().map(|i| i.seq).collect();
        let listed: std::collections::HashSet<u64> = rows.iter().copied().collect();
        self.activity.selected.retain(|seq| listed.contains(seq));
        let mut state = self.activity.list.state_mut();
        state.selected = rows.iter().enumerate().filter(|(_, seq)| self.activity.selected.contains(*seq)).map(|(i, _)| i).collect();
        if state.selected.is_empty() {
            state.anchor = None;
        }
        if state.cursor.is_some_and(|c| c >= rows.len()) {
            state.cursor = None;
        }
    }

    /// Edit ▸ Select All, over the list.
    pub(crate) fn activity_select_all(&mut self, cx: &mut Cx<Self>) {
        self.activity.selected = self.activity.items.iter().map(|i| i.seq).collect();
        self.activity_sync_rows();
        cx.invalidate();
    }

    /// Where this computer saved file `item_id`, while it is there.
    pub(crate) fn activity_saved_path(&self, item_id: &str) -> Option<PathBuf> {
        let tree = self.activity.tree_id.as_deref()?;
        self.activity.saved.get(&self.activity.host, tree, item_id).filter(|p| p.is_file()).cloned()
    }

    fn activity_saved(&self, item_id: &str) -> Option<PathBuf> {
        self.activity_saved_path(item_id)
    }

    /// The host's name, as what is saved from it is filed under.
    pub(crate) fn saves_under(&self) -> String {
        self.host_label().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| "olo-armadad".into())
    }

    /// Where pressing `item` goes: its file saved or opened; the rest shown where it is.
    pub(crate) fn activity_show_item(&mut self, item: ActivityItem, cx: &mut Cx<Self>) {
        self.activity_show(item, cx);
    }

    fn activity_show(&mut self, item: ActivityItem, cx: &mut Cx<Self>) {
        let show_agent = |this: &mut Self, handle: String, cx: &mut Cx<Self>| {
            this.choose_agent(handle);
            this.keep_agent_row();
            this.sync_terminal_for_selected(cx);
            this.message(Msg::SelectTab(MainTab::Agent.index()), cx);
        };
        match item.target {
            ActivityTarget::File { item_id } => match (self.activity_saved(&item_id), item.file) {
                (Some(path), file) => {
                    let name = file.map(|f| f.name).or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or(item_id);
                    if let Err(why) = saving::open_saved(&path, &name) {
                        self.toast = Some((why, true));
                    }
                }
                (None, Some(file)) => self.activity_save(vec![file], cx),
                (None, None) => self.toast = Some((olo_kit::tr!("That file has been removed from the host.").to_owned(), false)),
            },
            ActivityTarget::Pin { name } => {
                self.message(Msg::SelectTab(MainTab::Pins.index()), cx);
                self.pin_reveal(name.clone(), cx);
            }
            ActivityTarget::Approval { handle, .. } | ActivityTarget::Question { handle, .. } | ActivityTarget::Agent { handle } => show_agent(self, handle, cx),
            ActivityTarget::Decision { entry_id } => {
                self.board_pane.view = crate::board::BoardView::List;
                self.selected_board_entries = vec![entry_id];
                self.message(Msg::SelectTab(MainTab::Board.index()), cx);
            }
            ActivityTarget::Job { job_id } => {
                self.board_pane.view = crate::board::BoardView::Jobs;
                self.jobs_pane.show_job(job_id);
                self.message(Msg::SelectTab(MainTab::Board.index()), cx);
            }
            // (Its conversation to choose: its Advanced… window, at Conversation.)
            ActivityTarget::Conversation { handle } => {
                show_agent(self, handle.clone(), cx);
                self.open_advanced(cx);
                if let Some(agent) = self.current_agent().filter(|a| a.handle == handle) {
                    self.tell_advanced(&agent.tree_id, &agent.handle, crate::advanced::AdvancedMsg::Conversation(crate::advanced::ConversationMsg::Show));
                }
            }
            ActivityTarget::HostUpdate => {
                if let Some(action) = self.host_update_banner().and_then(|b| b.action) {
                    self.message(Msg::RunUpdateAction(action), cx);
                } else {
                    self.message(Msg::SelectTab(MainTab::Screens.index()), cx);
                }
            }
            ActivityTarget::Unknown => {}
        }
        cx.invalidate();
    }

    pub(crate) fn activity_message(&mut self, msg: ActivityMsg, cx: &mut Cx<Self>) {
        let say = |this: &mut Self, said: String, error: bool, cx: &mut Cx<Self>| {
            this.toast = Some((said, error));
            cx.invalidate();
        };
        match msg {
            ActivityMsg::Ask => {
                self.activity.due = false;
                self.activity_ask(false, cx);
            }
            ActivityMsg::Listed(conn, asked, page) => self.activity_listed(conn, asked, page, cx),
            ActivityMsg::Sorted => {
                let at = self.activity.list.state().sort;
                let by = |key: &str| [ActivitySortBy::When, ActivitySortBy::Who, ActivitySortBy::What].into_iter().find(|by| column_of(*by) == key);
                let sort = at.and_then(|(column, up)| Some(ActivitySort { by: by(self.activity.columns.get(column)?)?, up })).filter(|s| *s != NEWEST);
                if sort != self.activity.sort {
                    self.activity.sort = sort;
                    // (The row the keyboard is on, or the first selected, followed into the
                    // new order; the list asked for in it, an answer still out in the last
                    // let go when it comes.)
                    let state = self.activity.list.state();
                    let row = state.cursor.filter(|c| state.selected.contains(c)).or_else(|| state.single());
                    drop(state);
                    self.activity.resort = Some(row.and_then(|r| self.activity.items.get(r)).map(|i| i.seq));
                    self.activity.again = self.activity.asking;
                    self.activity_ask(false, cx);
                }
                cx.invalidate();
            }
            ActivityMsg::Filter(i) => {
                let filter = Filter::ALL.get(i).copied().unwrap_or_default();
                if self.activity.filter != filter {
                    self.activity.filter = filter;
                    self.activity.items.clear();
                    self.activity.selected.clear();
                    self.activity.confirm = None;
                    self.activity_sync_rows();
                    // (An answer for the last filter, still out, is let go when it comes.)
                    self.activity.again = self.activity.asking;
                    self.activity_ask(false, cx);
                    cx.invalidate();
                }
            }
            ActivityMsg::Context(row, at) => self.activity_context(row, at, cx),
            ActivityMsg::Picked => {
                let rows: Vec<u64> = self.activity.items.iter().map(|i| i.seq).collect();
                let state = self.activity.list.state();
                self.activity.selected = state.selected.iter().filter_map(|r| rows.get(*r).copied()).collect();
                drop(state);
                cx.invalidate();
            }
            ActivityMsg::Opened(row) => {
                if let Some(item) = self.activity.items.get(row).cloned() {
                    self.activity_show(item, cx);
                }
            }
            ActivityMsg::Save => {
                let files: Vec<Delivery> = self.activity_chosen_files().into_iter().filter(|f| self.activity_saved(&f.item_id).is_none()).collect();
                self.activity_save(files, cx);
            }
            ActivityMsg::SaveAll => {
                let files: Vec<Delivery> = self.activity.items.iter().filter_map(|i| i.file.clone()).filter(|f| self.activity_saved(&f.item_id).is_none()).collect();
                self.activity_save(files, cx);
            }
            ActivityMsg::Open => {
                for file in self.activity_chosen_files() {
                    let Some(path) = self.activity_saved(&file.item_id) else { continue };
                    if let Err(why) = saving::open_saved(&path, &file.name) {
                        return say(self, why, true, cx);
                    }
                }
            }
            ActivityMsg::ShowInFolder => {
                let Some(path) = self.activity_chosen_files().iter().find_map(|f| self.activity_saved(&f.item_id)) else { return };
                if let Err(why) = saving::show_in_folder(&path) {
                    say(self, why, true, cx);
                }
            }
            ActivityMsg::Archive(archived) => {
                let chosen = self.activity_chosen();
                let n = chosen.len() as u64;
                let seqs: Vec<u64> = chosen.iter().flat_map(|i| i.seqs.iter().copied()).collect();
                let shown: BTreeSet<u64> = chosen.iter().map(|i| i.seq).collect();
                let unseen_gone = chosen.iter().filter(|i| !i.seen).count() as u32;
                let said = if archived {
                    olo_kit::words::count(n, "1 item archived: it is under Archived.", "{n} items archived: they are under Archived.")
                } else {
                    olo_kit::words::count(n, "1 item back in Activity.", "{n} items back in Activity.")
                };
                // (Out of this list and its counts at once, marked seen; the host's next
                // list agrees.)
                self.activity.items.retain(|i| !shown.contains(&i.seq));
                self.activity.total = self.activity.total.saturating_sub(shown.len() as u32);
                self.activity.unseen = self.activity.unseen.saturating_sub(unseen_gone);
                self.activity.selected.clear();
                self.activity_sync_rows();
                self.activity_mark(seqs, Some(true), Some(archived), Some(said), cx);
                cx.invalidate();
            }
            ActivityMsg::RemoveFiles => {
                let ids: Vec<String> = self.activity_chosen_files().into_iter().map(|f| f.item_id).collect();
                if !ids.is_empty() {
                    self.activity.confirm = Some(ids);
                    cx.invalidate();
                }
            }
            ActivityMsg::CancelRemove => {
                self.activity.confirm = None;
                cx.invalidate();
            }
            ActivityMsg::ConfirmRemove => {
                let (Some(ids), Some(conn)) = (self.activity.confirm.take(), self.conn.clone()) else { return };
                let said = olo_kit::words::count(ids.len() as u64, "1 file removed from the host.", "{n} files removed from the host.");
                let tree_id = self.activity.tree_id.clone().unwrap_or_default();
                let project = self.project_generation;
                cx.work(
                    move || match conn.call(Request::DeliveryRemove { tree_id, item_ids: ids }) {
                        Ok(_) => Ok(()),
                        Err(e) => Err(olo_kit_base::words::of_said(&e).to_string()),
                    },
                    move |answer| Msg::Activity(ActivityMsg::Done(project, answer, said)),
                );
                cx.invalidate();
            }
            ActivityMsg::Stop => {
                if let Some(saving) = &self.activity.saving {
                    saving.stop.store(true, Ordering::Relaxed);
                }
            }
            ActivityMsg::Progress(progress) => {
                if let Some(saving) = &mut self.activity.saving {
                    saving.progress = progress;
                    cx.invalidate();
                }
            }
            ActivityMsg::Saved(id, path) => {
                if let Some(tree) = self.activity.tree_id.clone() {
                    let host = self.activity.host.clone();
                    self.activity.saved.put(&host, &tree, &id, path);
                }
                cx.invalidate();
            }
            ActivityMsg::SavingEnded(failed, stopped) => {
                self.activity.saving = None;
                if let Some(why) = failed {
                    say(self, why, true, cx);
                } else if stopped {
                    say(self, olo_kit::tr!("Saving stopped: what was saved before is kept.").to_owned(), false, cx);
                } else {
                    let folder = save_folder(&self.saves_under());
                    say(self, olo_kit::tr!("Saved in {}.", folder.display()), false, cx);
                }
            }
            ActivityMsg::Done(project, ..) if project != self.project_generation => {}
            ActivityMsg::Done(_, Ok(()), said) => {
                if !said.is_empty() {
                    say(self, said, false, cx);
                }
            }
            ActivityMsg::Done(_, Err(why), _) => say(self, why, true, cx),
            ActivityMsg::SplitMoved => cx.invalidate(),
            ActivityMsg::Preview(pmsg) => self.activity_preview_message(pmsg, cx),
        }
    }

    /// `files` saved from the host, one after another, on a thread of their own.
    fn activity_save(&mut self, files: Vec<Delivery>, cx: &mut Cx<Self>) {
        let files: Vec<Delivery> = files.into_iter().filter(|f| f.kind == DeliveryKind::File).collect();
        let Some(conn) = self.conn.clone() else { return };
        if files.is_empty() || self.activity.saving.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let first = files[0].name.clone();
        self.activity.saving = Some(Saving { stop: stop.clone(), progress: Progress { name: first, index: 1, count: files.len(), done: 0, total: files.iter().map(|f| f.size).sum() } });
        let folder = save_folder(&self.saves_under());
        let to = cx.messenger();
        let _ = std::thread::Builder::new().name("armada-save".into()).spawn(move || {
            let (told, saved_to) = (to.clone(), to.clone());
            let failed = save_items(
                &conn,
                &files,
                &folder,
                &stop,
                &mut |file, path| {
                    saved_to.send(Msg::Activity(ActivityMsg::Saved(file.item_id.clone(), path)));
                },
                &mut |p| {
                    told.send(Msg::Activity(ActivityMsg::Progress(p)));
                },
            );
            to.send(Msg::Activity(ActivityMsg::SavingEnded(failed, stop.load(Ordering::Relaxed))));
        });
        cx.invalidate();
    }

    pub(crate) fn build_activity_tab(&mut self, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        let p = theme::palette();
        let rows = self.activity.items.len();
        let archived = self.activity.filter == Filter::Archived;

        // The heading: what this is, the filter, and the count, right-aligned.
        let mut head = div().flex().flex_row().items_center().gap(px(m::SPACING)).w_full().flex_shrink_0();
        if self.back_in_page() {
            head = head.child(olo_kit::widgets::ArrowButton::back("Show Agent Tree").on_click(cx.msg(Msg::ShowSidebar)));
        }
        let filters: Vec<SharedString> = Filter::ALL.iter().map(|f| SharedString::from(f.label())).collect();
        let chosen_filter = Filter::ALL.iter().position(|f| *f == self.activity.filter).unwrap_or(0);
        let menu = MenuField::new("activity-filter", filters, chosen_filter).enabled(!self.activity.older && self.activity.saving.is_none()).on_change(cx.msg_with(|i: &usize| Msg::Activity(ActivityMsg::Filter(*i))));
        head = head.child(div().flex_shrink_0().child(menu));
        head = head.child(div().flex_1().min_w_0());
        if self.activity.listed && rows > 0 {
            let total = self.activity.total.max(rows as u32) as u64;
            // (New as the rows draw it: unseen, or seen since the tab was shown. What people did
            // is drawn new, never counted: as the tab's count isn't.)
            let new = self.activity.items.iter().filter(|i| i.kind != ActivityKind::People && !i.archived && (!i.seen || self.activity.fresh.contains(&i.seq))).count() as u64;
            let count = if new > 0 && !archived { olo_kit::tr!("{} new · {}", new, total) } else { total.to_string() };
            head = head.child(StringView::new(count).small(true).beside(style::PLAIN_SIZE).dim(true).height(m::LABEL_ROW));
        }

        // The list: new, the kind's icon, what, who, when; who and when go as it narrows.
        let inner_w = avail_w - self.page_insets();
        let table_w = inner_w - 4.0 - olo_kit::widgets::SCROLL_BAR;
        const NEW_W: f32 = 14.0;
        const ICON_W: f32 = 24.0;
        // (Who as wide as its longest name, within reason: an account's name is longer than
        // an agent's handle; every name after the marks' room where a person is listed.
        // Measured over the names alone, once each.)
        let room = if self.activity.who_names.iter().any(|(_, person)| *person) { WHO_MARK_ROOM } else { 0.0 };
        let longest = self.activity.who_names.iter().map(|(n, _)| f32::from(style::text_width(n.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) + room).fold(0.0, f32::max);
        let who_w = (longest.ceil() + 2.0 * m::CELL_INSET).clamp(80.0, 150.0);
        const WHEN_W: f32 = 88.0;
        let fixed = NEW_W + ICON_W;
        // (Each column with the painter's key for it, kept as it is made: its title is the
        // person's language's, and read back it matched no key but in English, whose rows
        // alone drew their words, who and when; rows-words.)
        // (The two narrow ones, a dot and an icon under no title, sort nothing: a title is
        // pressed to sort by what, who or when.)
        let (new, icon) = (("new", Column::new("", NEW_W).no_sort()), ("icon", Column::new("", ICON_W).no_sort()));
        let keyed: Vec<(&'static str, Column)> = if table_w >= fixed + 220.0 + who_w + WHEN_W {
            vec![new, icon, ("What", Column::new("What", table_w - fixed - who_w - WHEN_W)), ("Who", Column::new("Who", who_w)), ("When", Column::new("When", WHEN_W).right())]
        } else if table_w >= fixed + 180.0 + WHEN_W {
            vec![new, icon, ("What", Column::new("What", table_w - fixed - WHEN_W)), ("When", Column::new("When", WHEN_W).right())]
        } else {
            vec![new, icon, ("What", Column::new("What", (table_w - fixed).max(120.0)))]
        };
        let (names, cols): (Vec<&'static str>, Vec<Column>) = keyed.into_iter().unzip();
        // (The list's order shown by its column's arrow, newest first where the person chose
        // none; none where the host sorts nothing, or the column isn't shown at this width.)
        let sorts = self.activity_sorts();
        let shown = sorts.then(|| self.activity.sort.unwrap_or(NEWEST)).and_then(|s| names.iter().position(|n| *n == column_of(s.by)).map(|at| (at, s.up)));
        if self.activity.columns != names {
            self.activity.columns = names.clone();
        }
        {
            let mut state = self.activity.list.state_mut();
            if state.sort != shown {
                state.sort = shown;
            }
        }
        let table = ColumnListView::new(cx, "activity-items", &self.activity.list, cols, rows, move |this: &Self, cell: &mut Cell, g: &mut Painter| {
            let Some(item) = this.activity.items.get(cell.row) else { return };
            let p = theme::palette();
            let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
            let new = !item.archived && (!item.seen || this.activity.fresh.contains(&item.seq));
            match names.get(cell.column).copied().unwrap_or_default() {
                "new" => {
                    if new {
                        let dot = if cell.selected { cell.text_color } else { style::c(slate(&p)) };
                        style::dot(g, cell.bounds.center(), 6.0, dot);
                    }
                }
                "icon" => {
                    let at = style::snap_centred(g, cell.bounds.center(), 16.0, 16.0);
                    olo_kit::icons::paint_grey(g, at, kind_icon(item.kind));
                }
                "What" => {
                    let weight = if new { FontWeight::BOLD } else { FontWeight::NORMAL };
                    let now = match (item.state, item.answered_by.as_ref()) {
                        (ActivityState::Answered, Some(by)) => Some(olo_kit::tr!("answered by {}", this.people.named(&by.name, by.known_by).name)),
                        (ActivityState::Answered, None) => Some(olo_kit::tr!("answered").to_owned()),
                        (ActivityState::Removed, _) => Some(olo_kit::tr!("removed").to_owned()),
                        (ActivityState::RunningAgain, _) => Some(olo_kit::tr!("running again").to_owned()),
                        _ => None,
                    };
                    let font = style::ui_font(weight);
                    match now {
                        None => cell.text_with(g, item.line.clone(), font, cell.text_color),
                        // (Short of room, the line is cut and how it stands now is kept whole
                        // after it: "… · answered by Kim". Too narrow for that, the whole is
                        // cut at its end.)
                        Some(now) => {
                            let tail = format!(" · {now}");
                            let line = format!("{}{tail}", item.line);
                            let inset = px(m::CELL_INSET);
                            let room = cell.bounds.size.width - inset * 2.0;
                            let tail_w = style::text_width(tail.clone(), style::PLAIN_SIZE, font.clone());
                            if style::text_width(line.clone(), style::PLAIN_SIZE, font.clone()) <= room || tail_w * 2.0 > room {
                                cell.text_with(g, line, font, quiet);
                            } else {
                                let y = cell.bounds.center().y;
                                let cut = style::label_fit(g, cell.bounds.left() + inset, y, style::Align::Left, item.line.clone(), style::PLAIN_SIZE, font.clone(), quiet, room - tail_w);
                                style::label(g, cut.right(), y, style::Align::Left, tail, style::PLAIN_SIZE, font, quiet);
                                cell.say(line);
                            }
                        }
                    }
                }
                "Who" => {
                    let person = item.person.as_deref().filter(|_| is_persons(item)).map(|h| this.people.named(h, item.known_by));
                    who_cell(g, cell, person, item.by.as_deref().unwrap_or_default(), room > 0.0);
                }
                "When" => cell.text_with(g, crate::board::said_when(item.at_ms), style::ui_font(FontWeight::NORMAL), quiet),
                _ => {}
            }
        })
        .type_select(|this: &Self, row| this.activity.items.get(row).map(|i| SharedString::from(i.line.clone())).unwrap_or_default())
        .on_select(cx.msg(Msg::Activity(ActivityMsg::Picked)))
        .on_context(cx.msg_with(|(row, at): &(usize, olo_kit::Point<olo_kit::Pixels>)| Msg::Activity(ActivityMsg::Context(*row, *at))));
        // (Not while Remove asks: Return is its question's, Cancel's. With the list's
        // keyboard it opened the row instead, found-3.)
        let table = if self.activity.confirm.is_none() { table.on_open(cx.msg_with(|row: &usize| Msg::Activity(ActivityMsg::Opened(*row)))) } else { table };
        let table = if sorts { table.on_sort(cx.msg(Msg::Activity(ActivityMsg::Sorted))) } else { table };

        let show_split = rows > 0 && self.activity.reading.is_none() && (self.conn.is_none() || self.activity.listed);
        let chrome_h = 2.0 * (m::CONTROL_HEIGHT + m::STACK)
            + if self.activity.older { 2.0 * m::LABEL_ROW + m::STACK } else { 0.0 }
            + if self.activity.saving.is_some() { m::CONTROL_HEIGHT + 16.0 + m::STACK } else { 0.0 }
            + if self.activity.confirm.is_some() { 116.0 + m::STACK } else { 0.0 };
        let middle_h = (avail_h - chrome_h).max(0.0);
        let rest = olo_kit::widgets::list_height(3, m::LIST_ROW, true);
        let (pane_h, list_h) = if show_split { crate::board::split_heights(&self.activity.split, middle_h, rest) } else { (0.0, middle_h) };

        let list: Element = if let Some(reading) = self.activity.reading.filter(|_| self.conn.is_some()) {
            let said = olo_kit::tr!("The host reads its history once after an update, to list it here: {}% read.", reading.percent());
            crate::armada_empty_well_for("notifications", "Reading Activity…", said, list_h)
        } else if self.conn.is_some() && !self.activity.listed {
            crate::armada_empty_well_for("notifications", "Reading Activity…", "", list_h)
        } else if rows == 0 && archived {
            crate::armada_empty_well_for("archive", "Nothing Archived", "An item archived leaves the list and the tab’s count, and is kept here till you bring it back.", list_h)
        } else if rows == 0 && self.activity.filter != Filter::All {
            crate::armada_empty_well_for("notifications", "Nothing Here", "Nothing of this kind has happened in this tree yet.", list_h)
        } else if rows == 0 {
            crate::armada_empty_well_for("notifications", "Nothing Yet", "Files your agents send, pins they make, and what they need from you appear here.", list_h)
        } else {
            table.into_element()
        };
        // (Older ones asked for as the list's end comes into view.)
        if rows > 0 && self.activity.more && !self.activity.asking && self.activity.list.at_end() {
            self.activity_ask(true, cx);
        }

        let chosen: Vec<ActivityItem> = self.activity_chosen().into_iter().cloned().collect();
        let middle = if show_split {
            let split = self.activity.split.clone();
            let on_change = cx.msg(Msg::Activity(ActivityMsg::SplitMoved));
            crate::board::split_under(&split, pane_h, "Activity Preview", on_change, list, |h| self.build_activity_preview(cx, &chosen, inner_w, h))
        } else {
            div().flex_1().min_h_0().w_full().child(list).into_element()
        };

        let mut page = div().size_full().flex().flex_col().gap(px(m::STACK)).child(head).child(middle);
        if let Some(agent) = self.agents.iter().find(|agent| self.selected_agent.as_ref() == Some(&agent.handle) && agent.codex_wait_menu_dismissals != 0) {
            page = page.child(StringView::new(olo_kit::tr!("{} · Faster-model menus dismissed · {}", agent.handle, agent.codex_wait_menu_dismissals)).small(true).dim(true).wrap(true));
        }
        if self.activity.older {
            page = page.child(
                StringView::new(olo_kit::tr!(
                    "This host’s Olo Agent Armada is older: only files are shown. To update it, choose {}.",
                    olo_kit::words::menu_path(&["Armada", "Set Up This Host Again…"])
                ))
                .small(true)
                .dim(true)
                .wrap(true),
            );
        }
        if let Some(saving) = &self.activity.saving {
            let pr = &saving.progress;
            let label = if pr.count > 1 { olo_kit::tr!("Saving {} of {}: {}…", pr.index, pr.count, pr.name) } else { olo_kit::tr!("Saving {}…", pr.name) };
            let fraction = if pr.total > 0 { pr.done as f32 / pr.total as f32 } else { 0.0 };
            let bar = olo_kit::widgets::StatusBar::new(fraction).label(label).trailing(olo_kit::tr!("{} of {}", size_said(pr.done), size_said(pr.total))).color(style::neutral_bar(&p)).bar_height(8.0);
            let stop = Button::new("Stop").small().tip("Stop saving: what was saved is kept, the file being saved isn’t.").on_click(cx.msg(Msg::Activity(ActivityMsg::Stop)));
            page = page.child(div().flex().flex_row().items_end().gap(px(m::SPACING)).w_full().flex_shrink_0().child(div().flex_1().min_w_0().child(bar)).child(div().flex_shrink_0().child(stop)));
        }
        if let Some(ids) = &self.activity.confirm {
            let n = ids.len();
            let named = self.activity.items.iter().filter_map(|i| i.file.as_ref()).find(|f| Some(&f.item_id) == ids.first()).map(|f| f.name.clone());
            let title = match (n, named) {
                (1, Some(name)) => olo_kit::tr!("Remove “{}” from the host?", name),
                _ => olo_kit::words::count(n as u64, "Remove 1 file from the host?", "Remove {n} files from the host?"),
            };
            let detail = olo_kit::tr!("It is deleted from the host for everyone who uses it; what you saved on this computer stays. To keep it and have it out of the way, Archive it instead.");
            // (Cancel the default, Return's and Escape's, on the right: a stray Return removed
            // the file from the host for everyone, found-3.)
            let remove = Button::new(if n == 1 { "Remove File" } else { "Remove Files" }).on_click(cx.msg(Msg::Activity(ActivityMsg::ConfirmRemove)));
            let actions = crate::keep_or_go(cx, remove, "Cancel", Msg::Activity(ActivityMsg::CancelRemove));
            page = page.child(crate::beos_alert_card("activity-remove-alert", "warning", WARNING_AMBER, title, vec![StringView::new(detail).small(true).dim(true).wrap(true).into_element()], actions));
        }

        // The footer, in the rules' order: what acts on the selection, then the time the
        // list was checked.
        let idle = self.activity.saving.is_none() && self.activity.confirm.is_none() && self.conn.is_some();
        let any = !chosen.is_empty();
        let files: Vec<&Delivery> = chosen.iter().filter_map(|i| i.file.as_ref()).collect();
        let saved_any = files.iter().any(|f| self.activity_saved(&f.item_id).is_some());
        let unsaved_files = files.iter().filter(|f| self.activity_saved(&f.item_id).is_none()).count();
        let unsaved_all = self.activity.items.iter().filter_map(|i| i.file.as_ref()).filter(|f| self.activity_saved(&f.item_id).is_none()).count();
        let mut footer = div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().flex_shrink_0();
        let save_label = if unsaved_files > 1 { olo_kit::words::count(unsaved_files as u64, "Save {n} File", "Save {n} Files") } else { olo_kit::tr!("Save").to_owned() };
        let save_default = unsaved_files > 0 && idle && self.page_default();
        let checked = self.activity.checked.map(|at| olo_kit::tr!("Checked {}", crate::hhmm(at)));
        let (archive, archive_tip) = if archived { ("Unarchive", "Back to the list and its count.") } else { ("Archive", "Out of the list and the tab’s count, for you alone: under Archived.") };
        // (What else the footer holds, in the order it gives way as the page narrows: the
        // time checked, then each button, every one only where it fits whole beside Save and
        // all before it, as wide as it measures in the language shown. By widths sized for
        // English, a folded page 284 to 300 points wide set German's "Geprüft um 7:10 PM"
        // 7.5 points past its side, found-6 c. The page's own width: `inner_w`.)
        let shows = {
            let button = |label: &'static str| olo_kit::widgets::button_width(label, false);
            // (Save, its ring where it is the default, and the gap before the room between.
            // Its label is in the language shown already, as `Button::new` shows it: measured
            // as it is, never looked up again.)
            let mut room = inner_w - olo_kit::widgets::button_width_of(save_label.clone(), false) - if save_default { 2.0 * olo_kit::widgets::DEFAULT_RING } else { 0.0 } - m::TIGHT;
            let checked_w = checked.as_ref().map(|c| f32::from(style::text_width(c.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL))).ceil());
            let mut fits = true;
            let mut next = |width: Option<f32>| {
                let Some(width) = width else { return false };
                fits = fits && width + m::TIGHT <= room;
                if fits {
                    room -= width + m::TIGHT;
                }
                fits
            };
            let checked = next(checked_w);
            let open = next(Some(button("Open")));
            let save_all = next(Some(button("Save All")));
            let archive = next(Some(button(archive)));
            let folder = next(Some(button("Show in Folder")));
            let remove = next(Some(button("Remove File…")));
            FooterShows { checked, open, save_all, archive, folder, remove }
        };
        footer = footer.child(
            Button::new(save_label)
                .default(save_default)
                .enabled(unsaved_files > 0 && idle)
                .tip("Save to Downloads ▸ Olo Agent Armada, checked against what the agent sent.")
                .on_click(cx.msg(Msg::Activity(ActivityMsg::Save))),
        );
        if shows.save_all {
            footer = footer.child(
                Button::new("Save All")
                    .enabled(unsaved_all > 0 && idle)
                    .tip(olo_kit::words::count(unsaved_all as u64, "Save the 1 file of this list not saved yet.", "Save the {n} files of this list not saved yet."))
                    .on_click(cx.msg(Msg::Activity(ActivityMsg::SaveAll))),
            );
        }
        if shows.open {
            let open_tip = if files.is_empty() { "Select a saved file to open it." } else if !saved_any { "Save it first: it is opened from this computer." } else { "Opens with this computer’s app for its kind; a program is never opened." };
            footer = footer.child(Button::new("Open").enabled(saved_any && idle).tip(open_tip).on_click(cx.msg(Msg::Activity(ActivityMsg::Open))));
        }
        if shows.folder {
            footer = footer.child(Button::new("Show in Folder").enabled(saved_any && idle).on_click(cx.msg(Msg::Activity(ActivityMsg::ShowInFolder))));
        }
        if shows.archive {
            footer = footer.child(Button::new(archive).enabled(any && idle && !self.activity.older).tip(archive_tip).on_click(cx.msg(Msg::Activity(ActivityMsg::Archive(!archived)))));
        }
        if shows.remove {
            footer = footer.child(
                Button::new("Remove File…")
                    .enabled(!files.is_empty() && idle)
                    .tip("Deletes the selected files from the host, for everyone.")
                    .on_click(cx.msg(Msg::Activity(ActivityMsg::RemoveFiles))),
            );
        }
        footer = footer.child(div().flex_1().min_w_0());
        if let Some(checked) = checked.filter(|_| shows.checked) {
            footer = footer.child(StringView::new(checked).small(true).beside(style::PLAIN_SIZE).dim(true).height(m::LABEL_ROW));
        }
        page.child(footer).into_element()
    }
}

/// The neutral ink of what is new: slate, never a status colour.
fn slate(p: &olo_theme::Palette) -> olo_theme::Rgba {
    if p.mode == olo_theme::ThemeMode::Dark { [0x8C, 0x9D, 0xB3, 0xFF] } else { [0x5E, 0x6E, 0x84, 0xFF] }
}

/// The icon of an item's kind, drawn small and grey in the list.
fn kind_icon(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::File => "document",
        ActivityKind::Pin => "page-view",
        ActivityKind::WantsYou => "notifications",
        ActivityKind::Agent => "terminal",
        ActivityKind::Job => "process",
        ActivityKind::People => "people",
        ActivityKind::Unknown => "notifications",
    }
}

/// Who made an item: its agent, or the person (a pin set, a decision put on the board, what
/// they did).
fn who_of(item: &ActivityItem) -> Option<&str> {
    item.by.as_deref().or(item.person.as_deref())
}

/// Whether an item is a person's doing, shown under Who by their mark and name.
fn is_persons(item: &ActivityItem) -> bool {
    item.by.is_none() && item.person.is_some()
}

/// The room a person's mark takes under Who, before their name: the mark, inset as the
/// name is.
const WHO_MARK_ROOM: f32 = m::CELL_INSET + olo_kit::person::MARK_ROW;

/// Activity's Who and Ports' Added By align handles with people's names.
pub(super) fn who_cell(g: &mut Painter, cell: &mut Cell, person: Option<olo_kit::person::Someone>, agent: &str, has_people: bool) {
    let p = theme::palette();
    let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
    let whole = cell.bounds;
    if has_people {
        cell.bounds = olo_kit::Bounds::from_corners(olo_kit::point(whole.left() + px(WHO_MARK_ROOM), whole.top()), whole.bottom_right());
    }
    if let Some(someone) = person {
        let ground = if cell.selected { p.list_selected_background } else { p.document_background };
        let centre = olo_kit::point(whole.left() + px(m::CELL_INSET + olo_kit::person::MARK_ROW / 2.0), whole.center().y);
        olo_kit::person::mark(g, centre, olo_kit::person::MARK_ROW, &someone, ground);
        let rest = cell.bounds;
        style::label_fit(g, rest.left() + px(m::CELL_INSET), rest.center().y, style::Align::Left, someone.name.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), quiet, rest.size.width - px(2.0 * m::CELL_INSET));
        g.note_cut(someone.tip, rest);
        cell.say(someone.name);
    } else {
        cell.text_with(g, agent.to_owned(), style::ui_font(FontWeight::NORMAL), quiet);
    }
    cell.bounds = whole;
}

/// A host's files as items, where its daemon has no Activity: newest first, each seen
/// (the host keeps no marks to say otherwise), under All and Files alone.
fn files_alone(files: Vec<Delivery>, filter: Filter) -> ActivityPage {
    if !matches!(filter, Filter::All | Filter::Files) {
        return ActivityPage::default();
    }
    let mut files: Vec<Delivery> = files.into_iter().filter(|f| f.owner.is_sent()).collect();
    files.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| b.item_id.cmp(&a.item_id)));
    let n = files.len();
    let items: Vec<ActivityItem> = files
        .into_iter()
        .enumerate()
        .map(|(i, f)| {
            // (Its place stands for its event: newest first, as the list goes.)
            let seq = (n - i) as u64;
            let note = f.note.lines().next().map(|l| format!(": {l}")).filter(|l| l.len() > 2).unwrap_or_default();
            ActivityItem {
                seq,
                seqs: vec![seq],
                at_ms: f.at_ms,
                since_ms: f.at_ms,
                kind: ActivityKind::File,
                by: Some(f.from_handle.clone()),
                person: None,
                known_by: None,
                answered_by: None,
                wording: None,
                line: format!("{}{note}", olo_kit::tr!("{} sent {} ({})", f.from_handle, f.name, size_said(f.size))),
                target: ActivityTarget::File { item_id: f.item_id.clone() },
                state: ActivityState::Open,
                count: 1,
                seen: true,
                archived: false,
                file: Some(f),
            }
        })
        .collect();
    ActivityPage { total: items.len() as u32, items, ..ActivityPage::default() }
}

/// The first page, `page`, filled from the pages after it that `ask` gives (`ask(listed,
/// n)`: at most `n` items after those listed) up to `want` items in all, as a refresh keeps
/// a list scrolled down as it was; and on, where `reach` is given, till that item is listed
/// (the row a sort just chosen follows). It ends where a page brings nothing new, and asks
/// at most one page more than `want` takes, or than the whole list (what the host reaches)
/// where it goes on to `reach`: a host that gives a few at a time leaves the rest to the
/// scroll.
fn filled<E>(mut page: ActivityPage, want: u32, reach: Option<u64>, sorted: bool, mut ask: impl FnMut(&[ActivityItem], u32) -> Result<ActivityPage, E>) -> Result<ActivityPage, E> {
    let most = if reach.is_some() { want.max(ACTIVITY_REACH as u32) } else { want };
    for _ in 0..=most.div_ceil(ACTIVITY_PAGE_MAX) {
        let had = page.items.len() as u32;
        let reaching = reach.is_some_and(|seq| !page.items.iter().any(|i| i.seq == seq));
        if !page.more || (had >= want && !reaching) {
            break;
        }
        let n = if had < want { (want - had).min(ACTIVITY_PAGE_MAX) } else { ACTIVITY_PAGE_MAX };
        let (next, more) = next_part(&page.items, sorted, ask(&page.items, n)?);
        page.more = more;
        page.items.extend(next);
    }
    Ok(page)
}

/// Where the page after `listed` begins: newest first, older than its last item's event;
/// sorted, past as many items as it lists.
fn page_after(listed: &[ActivityItem], sorted: bool) -> (Option<u64>, u32) {
    if sorted { (None, listed.len() as u32) } else { (listed.last().map(|i| i.seq), 0) }
}

/// What the page after `listed` adds: newest first, its items older than the last listed;
/// sorted, those not listed yet (an item that came in at the top since moves the rest one
/// on); and whether there is more to ask for. One that brings none says there is no more,
/// whatever the host said (where it said more and gave nothing: its rows' events removed
/// between its two reads): asked again by itself, it would be the same page.
fn next_part(listed: &[ActivityItem], sorted: bool, page: ActivityPage) -> (Vec<ActivityItem>, bool) {
    let last = listed.last().map_or(u64::MAX, |i| i.seq);
    let had: std::collections::HashSet<u64> = if sorted { listed.iter().map(|i| i.seq).collect() } else { Default::default() };
    let next: Vec<ActivityItem> = page.items.into_iter().filter(|i| if sorted { !had.contains(&i.seq) } else { i.seq < last }).collect();
    let more = page.more && !next.is_empty();
    (next, more)
}

// Locate the exact event before moving the window. Activity groups
// messages and other events, so a former row can now be part of another.
pub(super) fn visit_page(conn: &ArmadaConn, tree_id: String, filter: Filter, sort: Option<ActivitySort>, seq: u64) -> Result<Option<ActivityPage>, ()> {
    let ask = |before_seq, skip| {
        let req = Request::ActivityList { tree_id: tree_id.clone(), kinds: filter.kinds(), archived: filter == Filter::Archived, before_seq, limit: ACTIVITY_PAGE_MAX, news_after: None, sort, skip };
        match conn.call(req) {
            Ok(ResponseData::Activity(page)) if page.reading.is_none() => Ok(page),
            _ => Err(()),
        }
    };
    let mut page = ask(None, 0)?;
    loop {
        if page.items.iter().any(|i| i.seq == seq || i.seqs.contains(&seq)) {
            return Ok(Some(page));
        }
        if !page.more || page.items.is_empty() || page.items.len() >= ACTIVITY_REACH {
            return Ok(None);
        }
        let (before, skip) = page_after(&page.items, sort.is_some());
        let (next, more) = next_part(&page.items, sort.is_some(), ask(before, skip)?);
        page.items.extend(next);
        page.more = more;
    }
}

/// What a note of several new items says.
/// A note of several of Agent Pins' (pinned, changed, asking): how many, and from whom.
fn many_pins(arrivals: &[Arrival]) -> (String, String) {
    let (_, body) = many_new(arrivals);
    (olo_kit::words::count(arrivals.len() as u64, "1 new item on Agent Pins", "{n} new items on Agent Pins"), body)
}

fn many_new(arrivals: &[Arrival]) -> (String, String) {
    let mut from: Vec<&str> = Vec::new();
    for a in arrivals {
        if !a.from.is_empty() && !from.contains(&a.from.as_str()) {
            from.push(&a.from);
        }
    }
    let title = olo_kit::words::count(arrivals.len() as u64, "1 new item in Activity", "{n} new items in Activity");
    let body = match from.as_slice() {
        [] => arrivals[0].tree_id.clone(),
        [one] => olo_kit::tr!("From {}", one),
        [rest @ .., last] => olo_kit::tr!("From {} and {}", rest.join(", "), last),
    };
    (title, body)
}

/// Which of the Activity page's footer's parts it has room for (Save it always has).
struct FooterShows {
    checked: bool,
    open: bool,
    save_all: bool,
    archive: bool,
    folder: bool,
    remove: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The English catalog keys follow the lines in the daemon's People
    /// events. The app normally skips the formatter in English.
    #[test]
    fn the_english_words_for_each_action_match_oa_activity() {
        use olo_armada_proto::{BoardSection, activity::ActivityWording as W};
        let agent = || "studio".to_owned();
        let settings = |keys: &[&str]| W::ChangedSettings { handle: agent(), settings: keys.iter().map(|k| k.to_string()).collect() };
        let mut cases = vec![
            (
                "Agent Screens is missing after the update to v2026.12.10. Choose Set Up Agent Screens in Olo Agent Armada.",
                W::HostFailed { target: "v2026.12.10".into(), reason: "the helper ended without leaving Agent Screens in place (no bin/olo-screen)".into() },
            ),
            ("dana pressed “Send” on the pin “Notes”", W::Pressed { action: "Send".into(), title: "Notes".into() }),
            ("dana gave studio its own command: check", W::Command { handle: agent(), text: "check".into() }),
            ("dana sent studio a message", W::Message { handle: agent(), text: String::new() }),
            ("dana told studio: start", W::Message { handle: agent(), text: "start".into() }),
            ("dana started studio", W::Started { handle: agent() }),
            ("dana paused studio", W::Paused { handle: agent() }),
            ("dana asked studio to wind down and save its work", W::WindDown { handle: agent() }),
            ("dana answered studio’s approval", W::Approval { handle: agent(), label: String::new() }),
            ("dana answered studio’s approval: Yes", W::Approval { handle: agent(), label: "Yes".into() }),
            ("dana put “Check” under Next on the Status Board", W::Board { section: BoardSection::Next, text: "Check".into(), removed: false }),
            ("dana took “Check” off the Status Board, from Blocked On", W::Board { section: BoardSection::BlockedOn, text: "Check".into(), removed: true }),
            ("dana put “Check” under Decisions for Owner on the Status Board", W::Board { section: BoardSection::DecisionsForOwner, text: "Check".into(), removed: false }),
            ("dana took “Check” off the Status Board, from Doing", W::Board { section: BoardSection::Doing, text: "Check".into(), removed: true }),
            ("dana chose a new conversation for studio", W::Conversation { handle: agent(), fresh: true }),
            ("dana chose the conversation studio resumes", W::Conversation { handle: agent(), fresh: false }),
            ("dana made the project “Maple”, in ~/src", W::MadeProject { name: "Maple".into(), folder: "~/src".into() }),
            ("dana renamed the project “Oak” to “Maple”", W::RenamedProject { from: "Oak".into(), to: "Maple".into() }),
            ("dana changed the folder of the project “Maple” to ~/src", W::MovedProject { name: "Maple".into(), folder: "~/src".into() }),
            ("dana changed the project “Maple” from a manifest", W::AppliedManifest { name: "Maple".into() }),
            ("dana made the fork studio the project’s lead", W::MadeLead { handle: agent(), fork: true }),
            ("dana made studio the project’s lead", W::MadeLead { handle: agent(), fork: false }),
            ("dana resumed studio", W::Resumed { handle: agent() }),
            ("dana stopped studio", W::Stopped { handle: agent() }),
            ("dana removed studio", W::Removed { handle: agent() }),
            ("dana answered studio’s question", W::Answered { handle: agent() }),
            ("dana said Got It to “Notes”", W::Acknowledged { title: "Notes".into() }),
            ("dana changed Keep It Going’s words for studio", W::KeepGoingMessage { handle: agent() }),
            ("dana changed studio’s Keep It Going’s words", settings(&["keep_going_message"])),
            ("dana changed studio’s model and effort", settings(&["model", "effort"])),
            ("dana changed studio’s environment, denied tools and flags", settings(&["environment", "denied tools", "flags"])),
            ("dana changed studio’s tags", settings(&["tags"])),
            ("dana changed studio’s use of the Token Pool, Keep It Going’s wait and Keep It Going’s most in a row",
                settings(&["allow_token_pool", "keep_going_after_minutes", "keep_going_in_a_row"])),
            ("dana changed studio’s Auto Approve’s countdown and kept prompt", settings(&["auto_approve_after_secs", "kept_prompt"])),
            ("dana stopped Auto Approve’s countdown on studio", W::HeldCountdown { handle: agent() }),
            ("dana added a reminder for studio: Tuesday", W::AddedReminder { handle: agent(), text: "Tuesday".into() }),
            ("dana changed a reminder of studio’s: Friday", W::EditedReminder { handle: agent(), text: "Friday".into() }),
            ("dana removed a reminder of studio’s: Friday", W::RemovedReminder { handle: agent(), text: "Friday".into() }),
            ("dana gave studio its reminder: Friday", W::GaveReminder { handle: agent(), text: "Friday".into() }),
            ("dana changed studio from Claude Code (Sonnet) to Pi (CLI default)", W::ChangedHarness {
                handle: agent(), from: "Claude Code".into(), from_model: Some("Sonnet".into()), entry: false, to: "Pi".into(), to_model: None,
            }),
            ("dana changed studio from Claude Code (entry model Sonnet) to Pi (Maple)", W::ChangedHarness {
                handle: agent(), from: "Claude Code".into(), from_model: Some("Sonnet".into()), entry: true, to: "Pi".into(), to_model: Some("Maple".into()),
            }),
            ("dana changed studio from Pi (entry model CLI default) to Claude Code (Sonnet)", W::ChangedHarness {
                handle: agent(), from: "Pi".into(), from_model: None, entry: true, to: "Claude Code".into(), to_model: Some("Sonnet".into()),
            }),
            ("dana elevated studio for 15 minutes, until 00:15 UTC", W::Elevated { handle: agent(), minutes: 15, until: 900 }),
            ("dana reset studio’s elevation until 01:00 UTC", W::ResetElevation { handle: agent(), until: 3600 }),
            ("dana ended studio’s elevation", W::EndedElevation { handle: agent() }),
        ];
        for (fold, pin, pins, section, sections) in [
            (Some(true), "dana collapsed “Notes”", "dana collapsed 2 pins", "dana collapsed the section “Bugs” of “Notes”", "dana collapsed 2 sections of “Notes”"),
            (Some(false), "dana expanded “Notes”", "dana expanded 2 pins", "dana expanded the section “Bugs” of “Notes”", "dana expanded 2 sections of “Notes”"),
            (None, "dana let fold as its view suggests “Notes”", "dana let fold as its view suggests 2 pins",
                "dana let fold as its view suggests the section “Bugs” of “Notes”", "dana let fold as its view suggests 2 sections of “Notes”"),
        ] {
            cases.extend([
                (pin, W::FoldPin { title: "Notes".into(), fold }),
                (pins, W::FoldPins { count: 2, fold }),
                (section, W::FoldSection { title: "Notes".into(), section: "Bugs".into(), fold }),
                (sections, W::FoldSections { title: "Notes".into(), count: 2, fold }),
            ]);
        }
        for (key, yes, no) in [
            ("auto_approve", "dana turned Auto Approve on for studio", "dana turned Auto Approve off for studio"),
            ("keep_going", "dana turned Keep It Going on for studio", "dana turned Keep It Going off for studio"),
            ("full_permissions", "dana turned Full Permissions on for studio", "dana turned Full Permissions off for studio"),
            ("account_mcp", "dana turned the account’s MCP servers on for studio", "dana turned the account’s MCP servers off for studio"),
        ] {
            cases.push((yes, W::Switched { handle: agent(), setting: key.into(), on: true }));
            cases.push((no, W::Switched { handle: agent(), setting: key.into(), on: false }));
        }
        for (line, action) in cases {
            assert_eq!(activity_line(&ActivityItem { by: None, person: Some("dana".into()), ..item(1) }, &action).as_deref(), Some(line), "{action:?}");
        }
    }

    #[test]
    fn account_activity_names_the_agent_and_the_repair_in_the_list_and_preview() {
        use crate::projects::test_host::{ask, drawn_sized, status};
        let _lint = olo_kit::lint::Lint::new();
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 900., 680.), |cx| {
            let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            ArmadaApp::with_config(None, config, cx)
        });
        ask(&window, |app, cx| {
            app.connecting = true;
            app.active_tree = Some("tools".into());
            app.status = Some(status(true));
            app.status.as_mut().unwrap().activity = true;
            app.tab = MainTab::Activity;
            let row = |seq, step: &str| ActivityItem {
                by: Some("kim".into()), line: "Fallback from host".into(), seen: true,
                wording: Some(serde_json::from_value(serde_json::json!({"kind":"account","program":"codex","step":{"step":step}})).unwrap()),
                ..item(seq)
            };
            let items = vec![row(2, "repair_transcript"), row(1, "missing_handoff")];
            app.activity_took(ActivityPage { items, ..Default::default() }, false, cx);
            app.activity_select(2, cx);
        });
        let (nodes, _) = drawn_sized(&window, 900., 680., |ns| ns.iter().any(|n| n.role == "Document"));
        for role in ["Row", "Document"] {
            assert!(nodes.iter().any(|n| n.role == role && n.name.iter().chain(n.value.iter()).any(|s| {
                s.contains("Codex") && s.contains("kim") && s.contains("transcript") && s.contains("retry")
            })), "{role} must explain the repair");
        }
        assert!(nodes.iter().any(|n| n.role == "Row" && n.name.as_deref().is_some_and(|s| s.contains("without a handoff"))));
        window.close();
    }

    fn item(seq: u64) -> ActivityItem {
        ActivityItem {
            seq,
            seqs: vec![seq],
            at_ms: 0,
            since_ms: 0,
            kind: ActivityKind::Agent,
            by: None,
            person: None,
            known_by: None,
            answered_by: None,
            wording: None,
            line: String::new(),
            target: ActivityTarget::Unknown,
            state: ActivityState::Open,
            count: 1,
            seen: false,
            archived: false,
            file: None,
        }
    }

    /// A refresh asks the host no further than it gives: one that answers "more" with
    /// nothing older (nothing at all, or what the list has already) is asked once and the
    /// list then says there is no more, so its end in view asks nothing by itself (the
    /// scroll's page is taken by the same rule); one that gives an item a page is asked a
    /// page more than the list's length takes, and no more.
    #[test]
    fn a_refresh_ends_where_the_host_gives_nothing_older() {
        let first = ActivityPage { items: vec![item(1000), item(999)], more: true, ..ActivityPage::default() };
        for answer in [vec![], vec![item(1000), item(999)]] {
            let mut asked = Vec::new();
            let page = filled(first.clone(), 600, None, false, |listed, n| {
                asked.push((page_after(listed, false).0.unwrap_or_default(), n));
                Ok::<_, ()>(ActivityPage { items: answer.clone(), more: true, ..ActivityPage::default() })
            })
            .unwrap();
            assert_eq!((asked, page.items.len(), page.more), (vec![(999, 500)], 2, false));
        }
        let mut asked = 0;
        let page = filled(first, 600, None, false, |listed, _| {
            asked += 1;
            Ok::<_, ()>(ActivityPage { items: vec![item(listed.last().unwrap().seq - 1)], more: true, ..ActivityPage::default() })
        })
        .unwrap();
        assert_eq!((asked, page.items.len(), page.more), (3, 5, true));
    }

    /// A title of Activity's list clicked sorts it on the host, as the person chose: Who,
    /// up, is asked of the host and shown so, the arrow on Who; the row selected (the
    /// keyboard on it) is still selected in the new order, on its new row; the order is
    /// kept with the window and asked in again when it opens. The two narrow columns of
    /// marks take no press; and none does on a host that sorts nothing, which is asked for
    /// the list as it comes. (Fault: the titles took a click, drew their arrow and sorted
    /// nothing, activity-sort.)
    #[test]
    fn a_title_clicked_sorts_the_list_on_the_host_and_the_order_is_kept() {
        use crate::projects::test_host::{WAIT, ask, serve};
        use olo_kit::{MouseButton, point, px};
        let _lint = olo_kit::lint::Lint::new();
        let said = [
            (6, ActivityKind::Job, Some("c-1"), "job build-j-2 failed"),
            (5, ActivityKind::File, Some("b-1"), "b-1 sent notes.txt"),
            (4, ActivityKind::Job, None, "job build-j-1 failed"),
            (3, ActivityKind::Agent, Some("c-1"), "c-1 stopped"),
            (2, ActivityKind::File, Some("b-1"), "b-1 sent report.pdf"),
            (1, ActivityKind::Agent, Some("b-2"), "b-2 stopped"),
        ];
        let items: Vec<ActivityItem> = said.iter().map(|&(seq, kind, by, line)| ActivityItem { kind, by: by.map(Into::into), line: line.into(), seen: true, ..item(seq) }).collect();
        let dir = crate::test_dir::TestDir::new("activity-sort");
        let sock = dir.join("d.sock");
        // (The host: its list in the order asked, by the order's own rule, a page past `skip`.)
        let asked = serve(&sock, move |request| {
            Ok(match request {
                Request::ActivityList { sort, skip, .. } => {
                    let mut listed = items.clone();
                    if let Some(sort) = sort {
                        listed.sort_by(|a, b| sort.cmp(a, b));
                    }
                    ResponseData::Activity(ActivityPage { total: 6, items: listed.into_iter().skip(*skip as usize).collect(), marked: true, ..ActivityPage::default() })
                }
                _ => ResponseData::Ok,
            })
        });
        let orders = || asked.try_iter().filter_map(|r| if let Request::ActivityList { sort, .. } = r { Some(sort) } else { None }).collect::<Vec<_>>();
        let open = |saved: Option<crate::SavedWindowState>, sorts: bool| {
            let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let user = olo_armada_proto::UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
            let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock.clone(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
            let status: olo_armada_proto::DaemonStatus = serde_json::from_value(serde_json::json!({
                "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "dana", "home": "/home/dana",
                "uptime_secs": 1, "trees": 1, "live_agents": 0, "connected_users": 1, "activity": true, "activity_sort": sorts
            }))
            .unwrap();
            let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 900.0, 680.0), move |cx| ArmadaApp::with_config(saved, config, cx));
            ask(&window, move |app, cx| {
                (app.connecting, app.conn, app.status) = (false, Some(conn), Some(status));
                (app.active_tree, app.activity.tree_id, app.tab) = (Some("t".into()), Some("t".into()), MainTab::Activity);
                app.activity_ask(false, cx);
            });
            window
        };
        // (The list as it shows, by its items, once it has come: in `order`.)
        let comes = |window: &olo_kit::WindowHandle<ArmadaApp>, order: [u64; 6]| {
            let until = std::time::Instant::now() + WAIT;
            while ask(window, |app, _| app.activity.items.iter().map(|i| i.seq).collect::<Vec<u64>>()) != order {
                assert!(std::time::Instant::now() < until, "the list never came in the order {order:?}");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        // (Each title: its name, whether it takes a click, the way it sorts where it does,
        // and its middle.)
        let titles = |window: &olo_kit::WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window)
                .into_iter()
                .filter(|n| n.role == "ColumnHeader")
                .map(|n| (n.name.unwrap_or_default(), n.clickable, n.value.filter(|_| n.selected == Some(true)), point(px(n.x + n.width / 2.0), px(n.y + n.height / 2.0))))
                .collect::<Vec<_>>()
        };
        let way = |titles: &[(String, bool, Option<String>, olo_kit::Point<olo_kit::Pixels>)]| titles.iter().map(|t| (t.0.clone(), t.1, t.2.clone())).collect::<Vec<_>>();
        let arrow = |on: &str, which: &str| ["", "", "What", "Who", "When"].map(|t| (t.to_owned(), !t.is_empty(), (t == on).then(|| which.to_owned()))).to_vec();
        let click = |window: &olo_kit::WindowHandle<ArmadaApp>, at| {
            let queued = |rx: std::sync::mpsc::Receiver<()>| rx.recv_timeout(WAIT).expect("the display thread takes it");
            queued(ask(window, move |_, cx| cx.headless_move(at, None, Default::default())));
            queued(ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)));
            queued(ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)));
        };

        let window = open(None, true);
        comes(&window, [6, 5, 4, 3, 2, 1]);
        let first = titles(&window);
        assert_eq!(way(&first), arrow("When", "descending"), "newest first, as it comes");
        // (b-2's, the last row, selected and the keyboard on it.)
        ask(&window, |app, cx| {
            app.activity.list.state_mut().select(5);
            app.message(Msg::Activity(ActivityMsg::Picked), cx);
        });
        click(&window, first.iter().find(|t| t.0.is_empty()).unwrap().3);
        assert_eq!(way(&titles(&window)), arrow("When", "descending"), "a column of marks sorted the list");
        click(&window, first.iter().find(|t| t.0 == "Who").unwrap().3);
        let who = ActivitySort { by: ActivitySortBy::Who, up: true };
        comes(&window, [5, 2, 1, 6, 3, 4]);
        assert_eq!(way(&titles(&window)), arrow("Who", "ascending"));
        assert_eq!(orders(), [None, Some(who)], "the host isn't asked for the list by Who");
        let (rows, chosen) = ask(&window, |app, _| (app.activity.list.state().clone(), app.activity.selected.clone()));
        assert_eq!((rows.selected.into_iter().collect::<Vec<_>>(), rows.cursor, chosen.into_iter().collect::<Vec<_>>()), (vec![2], Some(2), vec![1]), "b-2's isn't selected on its new row");
        let saved: crate::SavedWindowState = serde_json::from_str(&ask(&window, |app, cx| app.save_state(cx)).unwrap()).unwrap();
        window.close();

        // (Opened again, as after a restart: by Who still.)
        let window = open(Some(saved), true);
        comes(&window, [5, 2, 1, 6, 3, 4]);
        assert_eq!((orders(), way(&titles(&window))), (vec![Some(who)], arrow("Who", "ascending")));
        window.close();

        // (On a host that sorts nothing: as it comes, and no title to press.)
        let window = open(None, false);
        comes(&window, [6, 5, 4, 3, 2, 1]);
        let titles = titles(&window);
        assert_eq!(way(&titles), ["", "", "What", "Who", "When"].map(|t| (t.to_owned(), false, None)).to_vec());
        click(&window, titles.iter().find(|t| t.0 == "Who").unwrap().3);
        assert_eq!((ask(&window, |app, _| (app.activity.sort, app.activity.list.state().sort)), orders()), ((None, None), vec![None]));
        window.close();
    }

    /// The list's columns are laid out for the page's own width, its tabs folded into their
    /// pop-up or not: a page as wide either way has the same columns, each as wide. (Fault:
    /// folded, no panel is round the page and it is told its own width, but the panel's 16
    /// points were taken off it all the same: When drew 16 points wider than it was given
    /// and What 16 narrower, cut that much sooner, in a vertical third, and Who went where
    /// it fitted: builder-6, folded-width.)
    #[test]
    fn the_lists_columns_have_the_pages_width_folded_or_not() {
        use crate::projects::test_host::{ask, columns, folded_and_not};
        let _lint = olo_kit::lint::Lint::new();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 640.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, |app, cx| {
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.tab = MainTab::Activity;
            app.activity.items = (1..=3).map(|seq| ActivityItem { line: format!("Line {seq} of what passed"), ..item(seq) }).collect();
            app.activity.listed = true;
            cx.invalidate();
        });
        let (folded, unfolded) = folded_and_not(&window, |nodes| columns(nodes).iter().any(|(title, _)| title == "When"));
        assert_eq!(columns(&folded), columns(&unfolded), "the list's columns folded, and unfolded in a page as wide");
        window.close();
    }

    /// Each row of the list says what passed, who and when, in the language shown as in
    /// English, to the person and to an agent reading the window: an agent's item and a
    /// person's (their mark, then their name). In German, run alone in a process of its own.
    /// (Fault: the painter knew a column by its title read back as shown, and "Was", "Wer"
    /// and "Wann" were no column it knew: in German every row showed its icon alone and was
    /// named nothing, rows-words.)
    #[test]
    fn each_row_says_what_who_and_when_in_the_language_shown() {
        use crate::projects::test_host::{alone_in, ask, drawn_sized};
        let german = alone_in("de", "activity_tab::tests::each_row_says_what_who_and_when_in_the_language_shown");
        let _lint = olo_kit::lint::Lint::new();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 900.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        assert_eq!(olo_kit::words::tr("When") != "When", german, "German in its own process alone: no catalog for it in Olo's data?");
        // (Three and a half hours ago: said the same however long the test takes.)
        let at = olo_armada_proto::now_ms() - 12_600_000;
        let said = [
            (ActivityKind::Agent, "b-api", "b-api is cut off from the daemon", "b-api hat keine Verbindung zum Dienst"),
            (ActivityKind::Agent, "lead", "lead ran out of quota (openai): its menu is yours to answer", "lead hat das Kontingent ausgeschöpft (openai). Wählen Sie im Terminal eine Option."),
            (ActivityKind::Agent, "api", "api stopped: it was lost as the host’s Olo Agent Armada restarted", "Olo Agent Armada hat beim Neustart auf dem Host die Verbindung zu api verloren."),
            (ActivityKind::People, "sam", "sam told b-api: dana started lead", "sam an b-api: dana started lead"),
            (
                ActivityKind::People,
                "dana",
                "dana changed studio from Claude Code (claude-sonnet-5-5) to Pi (CLI default)",
                "dana hat studio von Claude Code (claude-sonnet-5-5) auf Pi (Standard der CLI) umgestellt",
            ),
            (ActivityKind::People, "sam", "sam added a reminder for studio: kim started studio", "sam hat eine Erinnerung für studio hinzugefügt: kim started studio"),
            (ActivityKind::Agent, "studio", "studio is waiting for you: kim started studio", "studio wartet auf Sie: kim started studio"),
            (ActivityKind::Pin, "ana", "The pin “Draft” was changed 3 times, last by ana", "Der Pin „Draft“ wurde 3 Mal geändert, zuletzt von ana"),
            (ActivityKind::Agent, "ana", "Sharing expired for Vault item v1.", "Die Freigabe für den Tresoreintrag v1 ist abgelaufen."),
            (ActivityKind::Agent, "ana", "Updated host to v2: Skills", "Host auf v2 aktualisiert · Skills"),
            (ActivityKind::Agent, "ana", "older Codex menu text", "Armada hat das Modell im Codex-Menü zum Nutzungslimit beibehalten."),
            (ActivityKind::Agent, "ana", "ana started: folder hooks", "Start von ana · Die Einstellungen dieses Ordners führen 1 Programm aus: check"),
            (ActivityKind::People, "dana", "dana started lead", "dana hat lead gestartet"),
            (ActivityKind::People, "dana", "dana made the project “Website”, in ~/src", "dana hat das Projekt „Website“ in ~/src erstellt"),
        ];
        ask(&window, move |app, cx| {
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.tab = MainTab::Activity;
            let items = said
                .iter()
                .enumerate()
                .map(|(i, &(kind, who, line, _))| {
                    let person = kind == ActivityKind::People;
                    let row = ActivityItem { kind, line: line.into(), by: (!person).then(|| who.into()), person: person.then(|| who.into()), at_ms: at, seen: true, ..item((said.len() - i) as u64) };
                    let mut wire = serde_json::to_value(row).unwrap();
                    // One page with an older host's rows, a known action
                    // and an action from a host ahead of this app.
                    if line.contains("Claude Code") {
                        wire["wording"] = serde_json::json!({
                            "kind":"changed_harness", "handle":"studio", "from":"Claude Code", "from_model":"claude-sonnet-5-5",
                            "entry":false, "to":"Pi", "to_model":null
                        });
                    } else if line.contains("added a reminder") {
                        wire["wording"] = serde_json::json!({"kind":"added_reminder", "handle":"studio", "text":"kim started studio"});
                    } else if kind == ActivityKind::Pin {
                        wire["count"] = 3.into();
                        wire["wording"] = serde_json::json!({"kind":"pin_changed", "title":"Draft", "last":"ana", "multiple":true});
                    } else if who == "studio" {
                        wire["wording"] = serde_json::json!({"kind":"waiting", "excerpt":"kim started studio"});
                    } else if who == "ana" {
                        wire["wording"] = match line {
                            "Sharing expired for Vault item v1." => serde_json::json!({"kind":"share_expired", "item":"v1"}),
                            "Updated host to v2: Skills" => serde_json::json!({"kind":"host_updated", "target":"v2", "skills":true, "screens":false}),
                            "older Codex menu text" => serde_json::json!({"kind":"codex_menu", "outcome":"kept_model"}),
                            _ => serde_json::json!({"kind":"settings", "whose":"folder", "clauses":[{"kind":"hook","count":1,"names":["check"]}]}),
                        };
                    } else if line == "dana started lead" {
                        wire["wording"] = serde_json::json!({"kind":"later", "handle":"lead"});
                    }
                    serde_json::from_value::<ActivityItem>(wire).unwrap()
                })
                .collect();
            app.activity_took(ActivityPage { items, ..Default::default() }, false, cx);
            cx.invalidate();
        });
        let rows = |nodes: &[olo_kit_base::commands::UiNode]| nodes.iter().filter(|n| n.role == "Row").map(|n| n.name.clone().unwrap_or_default()).collect::<Vec<_>>();
        let (nodes, _) = drawn_sized(&window, 900.0, 680.0, |nodes| rows(nodes).len() == said.len());
        let when = crate::board::said_when(at);
        let expected = said.map(|(_, who, english, de)| format!("{}  {who}  {when}", if german { de } else { english }));
        assert_eq!(rows(&nodes), expected, "the rows, each what, who and when");
        window.close();
    }

    /// The footer's parts come where they fit whole, as wide as they are in the language
    /// shown: at every width from the window's least to a wide window's, folded or not, each
    /// of Save, its buttons and the time checked stands inside its page's sides and beside
    /// the one before it, none goes as the page widens, all are there at the widest; and
    /// folded and unfolded show the same at a page as wide. In German and in Russian, each
    /// run alone in a process of its own. (Faults: each came at a width sized for English,
    /// and German's "Geprüft um 7:10 PM" stood 3.5 points past its page's side, 8.5 from
    /// the window's edge, in a vertical half and a quarter, found-6 c; folded, each came by
    /// the width the page was told, 16 points of page late, found-6.)
    #[test]
    fn the_footers_parts_come_where_they_fit_in_the_language_shown() {
        use crate::projects::test_host::{alone_in, ask, drawn_sized, folded_and_not};
        const TEST: &str = "activity_tab::tests::the_footers_parts_come_where_they_fit_in_the_language_shown";
        if !alone_in("de", TEST) {
            assert!(!alone_in("ru", TEST));
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 640.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        // (The language is taken as the headless program starts, here with the lint.)
        assert_ne!(olo_kit::words::tr("Save"), "Save", "not in another language: no catalog for it in Olo's data?");
        ask(&window, |app, cx| {
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.tab = MainTab::Activity;
            app.activity.items = (1..=3).map(|seq| ActivityItem { line: format!("Line {seq} of what passed"), ..item(seq) }).collect();
            app.activity.listed = true;
            app.activity.checked = chrono::NaiveTime::from_hms_opt(22, 10, 0);
            // (Counts on two other tabs: the tabs fold in a page as wide as the footer's last
            // parts come at only with them.)
            app.activity.pins_new = (0..999).map(|i| olo_armada_proto::activity::PinNew { name: format!("pin-{i}"), added: true, seqs: Vec::new() }).collect();
            app.board = (0..999)
                .map(|i| serde_json::from_value(serde_json::json!({ "id": format!("e{i}"), "tree_id": "t", "section": "decisions_for_owner", "text": "Which payment provider", "owner": "a", "updated_by": "a", "updated_at": 1 })).unwrap())
                .collect();
            app.side_pane.set_collapsed(true);
            cx.invalidate();
        });
        let checked = olo_kit::tr!("Checked {}", crate::hhmm(chrono::NaiveTime::from_hms_opt(22, 10, 0).unwrap()));
        let labels = ["Save", "Save All", "Open", "Show in Folder", "Archive", "Remove File…"].map(olo_kit::words::tr);
        // (The footer's parts as drawn, left to right: its buttons, on Save's line, and the
        // time checked.)
        let footer = |nodes: &[olo_kit_base::commands::UiNode]| -> Vec<olo_kit_base::commands::UiNode> {
            let Some(save) = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(labels[0])) else { return Vec::new() };
            let line = save.y + save.height / 2.0;
            let mut parts: Vec<_> = nodes
                .iter()
                .filter(|n| {
                    (n.role == "Button" && n.name.as_deref().is_some_and(|name| labels.contains(&name)) || n.name.as_deref() == Some(checked.as_str())) && (n.y + n.height / 2.0 - line).abs() < 4.0
                })
                .cloned()
                .collect();
            parts.sort_by(|a, b| a.x.total_cmp(&b.x));
            parts
        };
        let names = |parts: &[olo_kit_base::commands::UiNode]| parts.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>();
        let mut pages = Vec::new();
        // (From the window's least width, `MIN_WIDTH`.)
        for width in (348..=1000).step_by(4).map(|w| w as f32) {
            let (nodes, _) = drawn_sized(&window, width, 680.0, |nodes| !footer(nodes).is_empty());
            let parts = footer(&nodes);
            // (The page's right side: with the agents' list put away the page is centred in
            // the window, as far in from its right as Save, at the page's left, is from its
            // left: 12 points from it folded, as the layout lint asks, and further in, inside
            // the tabs' panel, unfolded.)
            let side = width - parts[0].x;
            for (i, part) in parts.iter().enumerate() {
                let name = part.name.as_deref().unwrap_or_default();
                assert!(part.x + part.width <= side + 0.5, "at {width}, “{name}” stands {:.1} past its page's side: {:?}", part.x + part.width - side, names(&parts));
                if let Some(before) = i.checked_sub(1).map(|j| &parts[j]) {
                    assert!(part.x >= before.x + before.width - 0.5, "at {width}, “{name}” is over the part before it: {:?}", names(&parts));
                }
            }
            pages.push((side - parts[0].x, names(&parts)));
        }
        // When the tabs unfold, their panel takes room on both sides. In Russian
        // the page at 696 points was narrower than the one at 692.
        pages.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut was: Vec<String> = Vec::new();
        for (width, now) in pages {
            assert!(was.iter().all(|name| now.contains(name)), "on a wider page ({width}), the footer lost a part: {was:?} to {now:?}");
            was = now;
        }
        assert_eq!(was.len(), 7, "at 1000 not every part of the footer: {was:?}");
        // (The counts gone, so that the tabs unfold in a window the panel's sides wider than
        // the widest they fold in, as `folded_and_not` asks.)
        ask(&window, |app, cx| {
            app.activity.pins_new.clear();
            app.board.clear();
            cx.invalidate();
        });
        let (folded, unfolded) = folded_and_not(&window, |nodes| !footer(nodes).is_empty());
        assert_eq!(names(&footer(&folded)), names(&footer(&unfolded)), "the footer folded, and unfolded in a page as wide");
        window.close();
    }

    /// Tiny test server speaking JSON-RPC, `FILES_HEADER` (file downloads), and `JOB_LOG_HEADER`
    /// (job output tails) over one Unix socket, just like `olo-armadad`.
    fn serve_activity_host(
        sock: &Path,
        rpc: impl Fn(&Request) -> Result<ResponseData, String> + Send + Sync + 'static,
        files: std::collections::HashMap<String, Vec<u8>>,
        job_logs: std::collections::HashMap<String, (olo_armada_proto::JobRecord, u64, Vec<u8>)>,
    ) {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::os::unix::net::UnixListener;
        let _ = std::fs::remove_file(sock);
        let listener = UnixListener::bind(sock).expect("bind test socket");
        let rpc = Arc::new(rpc);
        let files = Arc::new(files);
        let job_logs = Arc::new(job_logs);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (rpc, files, job_logs) = (rpc.clone(), files.clone(), job_logs.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut writer = stream;
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    if let Some(rest) = line.strip_prefix(&format!("{} ", olo_armada_proto::files::FILES_HEADER)) {
                        let hdr: olo_armada_proto::files::FileHeader = serde_json::from_str(rest).unwrap();
                        if let olo_armada_proto::files::FileAsk::Get { item_id, .. } = hdr.ask
                            && let Some(bytes) = files.get(&item_id)
                        {
                            use sha2::Digest as _;
                            let sha: String = sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
                            let ans = serde_json::json!({ "ok": true, "size": bytes.len(), "sha256": sha });
                            let _ = writeln!(writer, "{ans}");
                            let _ = writer.write_all(bytes);
                        } else {
                            let _ = writeln!(writer, "{}", serde_json::json!({ "ok": false, "error": "not found" }));
                        }
                        return;
                    }
                    if let Some(rest) = line.strip_prefix(&format!("{} ", olo_armada_proto::job_log::JOB_LOG_HEADER)) {
                        let ask: olo_armada_proto::job_log::JobLogAsk = serde_json::from_str(rest).unwrap();
                        if let Some((job, from, bytes)) = job_logs.get(&ask.job_id) {
                            let said = olo_armada_proto::job_log::JobLogSaid { job: Some(job.clone()), refused: None, from: *from, end: None };
                            let _ = writeln!(writer, "{}", serde_json::to_string(&said).unwrap());
                            let _ = writer.write_all(bytes);
                        } else {
                            let said = olo_armada_proto::job_log::JobLogSaid { job: None, refused: Some("no log".into()), from: 0, end: None };
                            let _ = writeln!(writer, "{}", serde_json::to_string(&said).unwrap());
                        }
                        return;
                    }
                    loop {
                        if let Ok(env) = serde_json::from_str::<olo_armada_proto::RpcEnvelope>(&line) {
                            let reply = match rpc(&env.request) {
                                Ok(data) => olo_armada_proto::RpcReply::ok(env.id, data),
                                Err(err) => olo_armada_proto::RpcReply::err(env.id, "err", err),
                            };
                            let _ = writeln!(writer, "{}", serde_json::to_string(&reply).unwrap());
                        }
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                    }
                });
            }
        });
    }

    fn make_test_png(w: u32, h: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x * 7) as u8, (y * 11) as u8, 200, 255]));
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png).unwrap();
        buf
    }

    /// Activity's preview pane renders each item kind whole instead of repeating the row:
    /// empty well when nothing is selected; a sent PNG drawn as an Image with full >240-char
    /// note; a sent text file shown whole; a non-text archive showing its name, size, kind and
    /// full >240-char note; a live pin drawn as Agent Pins draws it and a removed pin marked
    /// removed; an approval and a question with full words and answers; a failed job with how
    /// it ended, its last ANSI-stripped lines, and `Show in Jobs` jumping to Status ▸ Jobs;
    /// a person's action whole; and several selected showing the count and file count.
    #[test]
    fn preview_shows_each_kind_whole_and_jumps_to_jobs() {
        use crate::projects::test_host::{WAIT, ask};
        use olo_armada_proto::activity::{ActivityDetail, DetailAnswer, DetailAnsweredBy, DetailTool};
        use sha2::Digest as _;

        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("activity-preview-kinds");
        let sock = dir.join("d.sock");

        let png_bytes = make_test_png(32, 20);
        let png_sha: String = sha2::Sha256::digest(&png_bytes).iter().map(|b| format!("{b:02x}")).collect();
        let rs_text = format!("// Full source preview past 240 characters\npub fn check_refund() -> bool {{\n    let note = \"{}\";\n    !note.is_empty()\n}}\n", "verified-chunk-".repeat(20));
        assert!(rs_text.len() > 260);
        let rs_sha: String = sha2::Sha256::digest(rs_text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let long_note = format!("Full delivery note that must never be cut at 240 characters: {}TAIL_NOTE_MARKER", "alpha beta gamma delta ".repeat(12));
        assert!(long_note.len() > 260);
        let long_question = format!("Which deployment window should we lock for billing? {}TAIL_QUESTION_MARKER", "Compare traffic dips across regions. ".repeat(8));
        let long_answer = format!("Use Sunday 03:00 UTC after canary checks clear. {}TAIL_ANSWER_MARKER", "Notify ops 30 minutes prior. ".repeat(8));
        let long_person = format!("Please double check the migration rollback script before tagging: {}TAIL_PERSON_MARKER", "Ensure idempotent down migrations. ".repeat(8));

        let mut files = std::collections::HashMap::new();
        files.insert("f-pic".into(), png_bytes.clone());
        files.insert("f-txt".into(), rs_text.as_bytes().to_vec());

        let failed_job: olo_armada_proto::JobRecord = serde_json::from_value(serde_json::json!({
            "job_id": "j-1", "tree_id": "t", "name": "verify", "command": ["jato", "test", "-p", "olo-armada"],
            "cwd": "/srv/t", "status": "failed", "exit_code": 2, "requested_by": "b-1",
            "created_at": 1_700_000_000_000_i64, "started_at": 1_700_000_001_000_i64, "finished_at": 1_700_000_009_000_i64
        }))
        .unwrap();

        let mut job_logs = std::collections::HashMap::new();
        job_logs.insert("j-1".into(), (failed_job.clone(), 64, b"\x1b[31merror[E0425]\x1b[0m: cannot find value `x`\nfinal failed job line\n".to_vec()));

        let detail_q = ActivityDetail {
            body: long_question.clone(),
            choices: vec!["Sunday 03:00 UTC".into(), "Monday 05:00 UTC".into()],
            answer: Some(DetailAnswer::Text { text: long_answer.clone() }),
            answered_by: Some(DetailAnsweredBy::Person { name: "sam".into(), known_by: None }),
            answered_at_ms: Some(1_700_000_100_000),
            ..Default::default()
        };
        let detail_ap = ActivityDetail {
            body: "Run database schema verification".into(),
            tool: Some(DetailTool::Named { name: "Bash".into() }),
            command: Some("jato test -p olo-armada-core -- activity_detail".into()),
            choices: vec!["1. Yes".into(), "2. No".into()],
            answer: Some(DetailAnswer::Yes),
            answered_by: Some(DetailAnsweredBy::AutoApprove),
            ..Default::default()
        };
        let detail_people = ActivityDetail { body: long_person.clone(), ..Default::default() };

        serve_activity_host(
            &sock,
            move |req| match req {
                Request::ActivityDetail { seq: 5, .. } => Ok(ResponseData::ActivityDetail(detail_q.clone())),
                Request::ActivityDetail { seq: 4, .. } => Ok(ResponseData::ActivityDetail(detail_ap.clone())),
                Request::ActivityDetail { seq: 2, .. } => Ok(ResponseData::ActivityDetail(detail_people.clone())),
                Request::ActivityDetail { .. } => Ok(ResponseData::ActivityDetail(ActivityDetail::default())),
                _ => Ok(ResponseData::Ok),
            },
            files,
            job_logs,
        );

        let user = olo_armada_proto::UserIdentity { handle: "dana".into(), email: String::new(), display_name: "dana".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let status: olo_armada_proto::DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "dana", "home": "/home/dana",
            "uptime_secs": 1, "trees": 1, "live_agents": 1, "connected_users": 1, "activity": true, "activity_sort": true, "activity_detail": true
        }))
        .unwrap();

        let mk_delivery = |id: &str, name: &str, size: u64, sha: &str, pixels: Option<(u32, u32)>| Delivery {
            item_id: id.into(),
            tree_id: "t".into(),
            from_agent_id: Some("a-b1".into()),
            from_handle: "b-1".into(),
            owner: olo_armada_proto::files::DeliveryOwner::Sent,
            kind: DeliveryKind::File,
            name: name.into(),
            size,
            sha256: sha.into(),
            note: long_note.clone(),
            at_ms: 1_700_000_000_000,
            pixels,
        };

        let items = vec![
            ActivityItem {
                kind: ActivityKind::File,
                by: Some("b-1".into()),
                line: "b-1 sent shot.png".into(),
                target: ActivityTarget::File { item_id: "f-pic".into() },
                file: Some(mk_delivery("f-pic", "shot.png", png_bytes.len() as u64, &png_sha, Some((32, 20)))),
                seen: true,
                ..item(9)
            },
            ActivityItem {
                kind: ActivityKind::File,
                by: Some("b-1".into()),
                line: "b-1 sent report.rs".into(),
                target: ActivityTarget::File { item_id: "f-txt".into() },
                file: Some(mk_delivery("f-txt", "report.rs", rs_text.len() as u64, &rs_sha, None)),
                seen: true,
                ..item(8)
            },
            ActivityItem {
                kind: ActivityKind::File,
                by: Some("b-1".into()),
                line: "b-1 sent bundle.zip".into(),
                target: ActivityTarget::File { item_id: "f-zip".into() },
                file: Some(mk_delivery("f-zip", "bundle.zip", 4096, "", None)),
                seen: true,
                ..item(7)
            },
            ActivityItem {
                kind: ActivityKind::Pin, by: Some("b-1".into()), line: "b-1 pinned “Build Status”".into(), target: ActivityTarget::Pin { name: "build-pin".into() }, seen: true, ..item(6)
            },
            ActivityItem {
                kind: ActivityKind::WantsYou,
                by: Some("c-1".into()),
                line: "c-1 asks: Which deployment window?".into(),
                target: ActivityTarget::Question { handle: "c-1".into(), question_id: "q-1".into() },
                state: ActivityState::Answered,
                seen: true,
                ..item(5)
            },
            ActivityItem {
                kind: ActivityKind::WantsYou,
                by: Some("b-1".into()),
                line: "b-1 asks approval".into(),
                target: ActivityTarget::Approval { handle: "b-1".into(), approval_id: "ap-1".into() },
                state: ActivityState::Answered,
                seen: true,
                ..item(4)
            },
            ActivityItem { kind: ActivityKind::Job, by: Some("b-1".into()), line: "job verify failed (exit 2)".into(), target: ActivityTarget::Job { job_id: "j-1".into() }, seen: true, ..item(3) },
            ActivityItem {
                kind: ActivityKind::People,
                person: Some("sam".into()),
                line: "sam told b-1: Please double check...".into(),
                target: ActivityTarget::Agent { handle: "b-1".into() },
                seen: true,
                ..item(2)
            },
            ActivityItem {
                kind: ActivityKind::Pin,
                by: Some("b-1".into()),
                line: "b-1 removed the pin “Old Notes”".into(),
                target: ActivityTarget::Pin { name: "gone-pin".into() },
                state: ActivityState::Removed,
                seen: true,
                ..item(1)
            },
        ];

        let live_pin: olo_armada_proto::PinInfo = serde_json::from_value(serde_json::json!({
            "tree_id": "t", "name": "build-pin", "title": "Build Status", "owner": "b-1",
            "view": { "type": "column", "children": [{ "type": "stat", "label": "Passing Suites", "value": "{{passing}}" }] },
            "data": { "passing": "18 of 18" },
            "created_at": 1_700_000_000_000_i64, "updated_at": 1_700_000_000_000_i64, "data_updated_at": 1_700_000_000_000_i64
        }))
        .unwrap();

        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 960.0, 700.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            (app.connecting, app.conn, app.status) = (false, Some(conn), Some(status));
            (app.active_tree, app.activity.tree_id, app.tab) = (Some("t".into()), Some("t".into()), MainTab::Activity);
            app.activity.preview.rest = Duration::from_millis(1);
            app.pins = vec![live_pin];
            app.jobs = vec![failed_job];
            app.activity.items = items;
            app.activity.listed = true;
            app.activity_sync_rows();
            cx.invalidate();
        });

        let wait_nodes = |pred: &dyn Fn(&[olo_kit_base::commands::UiNode]) -> bool, what: &str| {
            let until = std::time::Instant::now() + WAIT;
            loop {
                ask(&window, |_, _| ());
                let nodes = olo_kit::lint::nodes(&window);
                if pred(&nodes) {
                    return nodes;
                }
                assert!(std::time::Instant::now() < until, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let has_label = |nodes: &[olo_kit_base::commands::UiNode], needle: &str| nodes.iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains(needle)));
        let has_doc = |nodes: &[olo_kit_base::commands::UiNode], needle: &str| nodes.iter().any(|n| n.role == "Document" && n.value.as_deref().is_some_and(|s| s.contains(needle)));
        let pick_seqs = |seqs: &[u64]| {
            let set: BTreeSet<u64> = seqs.iter().copied().collect();
            ask(&window, move |app, cx| {
                app.activity.selected = set;
                app.activity_sync_rows();
                cx.invalidate();
            });
        };

        // 0. Nothing selected -> "No Item Selected" empty well + Splitter present.
        let nodes = wait_nodes(&|ns| has_label(ns, "No Item Selected"), "empty preview well");
        assert!(nodes.iter().any(|n| n.role == "Splitter" && n.name.as_deref() == Some("Activity Preview")));

        // 1. Picture file -> rendered as Image node with full >240-char note.
        pick_seqs(&[9]);
        let nodes = wait_nodes(&|ns| ns.iter().any(|n| n.role == "Image" && n.name.as_deref() == Some("shot.png") && n.clickable), "rendered picture preview");
        assert!(has_label(&nodes, "TAIL_NOTE_MARKER"), "picture file note was cut");

        // 2. Text file -> note rendered above in body face, file text alone in mono Document.
        pick_seqs(&[8]);
        let nodes = wait_nodes(&|ns| has_doc(ns, "pub fn check_refund()"), "text file preview");
        assert!(has_label(&nodes, "TAIL_NOTE_MARKER"), "text file note missing above reader");
        assert!(!has_doc(&nodes, "TAIL_NOTE_MARKER"), "code file note must stay out of mono reader");
        assert!(has_doc(&nodes, "!note.is_empty()"), "text file body was cut");

        // 3. Archive/other file -> name, size, kind, saved status, and full >240-char note.
        pick_seqs(&[7]);
        let nodes = wait_nodes(&|ns| has_label(ns, "bundle.zip") && has_label(ns, "TAIL_NOTE_MARKER"), "other file card preview");
        assert!(has_label(&nodes, &size_said(4096)), "missing file size");
        assert!(has_label(&nodes, olo_kit::files::kind_for_name("bundle.zip", false, 0).name()), "missing file kind");

        // 4. Live pin -> rendered via Agent Pins box ("Build Status", "18 of 18") + jump button.
        pick_seqs(&[6]);
        let nodes = wait_nodes(&|ns| has_label(ns, "18 of 18") && has_label(ns, "Passing Suites"), "live pin preview");
        assert!(nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Show in Agent Pins")));

        // 5. Removed pin -> removed notice.
        pick_seqs(&[1]);
        wait_nodes(&|ns| has_label(ns, "Pin Removed") || has_label(ns, "gone-pin"), "removed pin preview");

        // 6. Answered question -> full >240-char question + options + full answer whole.
        pick_seqs(&[5]);
        let nodes = wait_nodes(&|ns| has_doc(ns, "TAIL_QUESTION_MARKER") && has_doc(ns, "TAIL_ANSWER_MARKER"), "question preview");
        assert!(has_doc(&nodes, "Sunday 03:00 UTC"), "question options missing");

        // 7. Approval -> tool, command, choices, and Auto Approve answer.
        pick_seqs(&[4]);
        let nodes = wait_nodes(&|ns| has_doc(ns, "jato test -p olo-armada-core") && has_doc(ns, "Auto Approve"), "approval preview");
        assert!(has_doc(&nodes, "1. Yes"), "approval choices missing");

        // 8. Person's action -> full >240-char message whole.
        pick_seqs(&[2]);
        wait_nodes(&|ns| has_doc(ns, "TAIL_PERSON_MARKER"), "person action full words");

        // 9. Several selected -> count + file count.
        pick_seqs(&[9, 7, 2]);
        let nodes = wait_nodes(&|ns| has_label(ns, "3 Items Selected"), "multi-selection count");
        assert!(has_label(&nodes, "2 files"), "multi-selection file count missing");

        // 10. Job -> ended status, ANSI-stripped last lines, and clicking Show in Jobs jumps to Status ▸ Jobs.
        pick_seqs(&[3]);
        let nodes = wait_nodes(&|ns| has_doc(ns, "error[E0425]: cannot find value") && has_doc(ns, "final failed job line"), "job log preview");
        assert!(has_label(&nodes, "exit 2") || has_label(&nodes, "Failed"), "job ended status missing");
        let btn = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Show in Jobs")).expect("Show in Jobs button");
        let at = olo_kit::point(px(btn.x + btn.width / 2.0), px(btn.y + btn.height / 2.0));
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, olo_kit::MouseButton::Left, true)).recv_timeout(WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, olo_kit::MouseButton::Left, false)).recv_timeout(WAIT).unwrap();
        let (tab, view) = ask(&window, |app, _| (app.tab, app.board_pane.view));
        assert_eq!((tab, view), (MainTab::Board, crate::board::BoardView::Jobs), "Show in Jobs didn't jump to Status ▸ Jobs");
        window.close();
    }

    /// Activity's split height and collapsed state save and restore independently from Status's
    /// split, and View ▸ Hide/Show Preview toggles only the active tab's split.
    #[test]
    fn preview_split_height_and_collapse_save_apart_from_status() {
        use crate::projects::test_host::{ask, drawn_sized};
        let _lint = olo_kit::lint::Lint::new();
        let open = |saved: Option<crate::SavedWindowState>| {
            let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 900.0, 680.0), move |cx| ArmadaApp::with_config(saved, config, cx));
            ask(&window, |app, cx| {
                app.connecting = true;
                app.active_tree = Some("t".into());
                app.tab = MainTab::Activity;
                app.activity.items = vec![ActivityItem { line: "b-1 stopped".into(), seen: true, ..item(1) }];
                app.activity.listed = true;
                app.activity_sync_rows();
                cx.invalidate();
            });
            window
        };

        let window = open(None);
        let (nodes, _) = drawn_sized(&window, 900.0, 680.0, |ns| ns.iter().any(|n| n.role == "Splitter" && n.name.as_deref() == Some("Activity Preview")));
        assert_eq!(nodes.iter().find(|n| n.role == "Splitter" && n.name.as_deref() == Some("Activity Preview")).and_then(|n| n.value.as_deref()), Some("220"));

        // Resize Activity split to 275 and collapse it via View ▸ Hide Preview; leave Status open at default height.
        let saved_json = ask(&window, |app, cx| {
            app.activity.split = olo_kit::widgets::Split::new(crate::activity_preview::PREVIEW_HEIGHT, crate::activity_preview::PREVIEW_LEAST).restored(Some(275.0), false);
            assert!(app.command("preview", cx), "View ▸ Hide Preview failed");
            assert!(app.activity.split.collapsed(), "Activity split didn't collapse");
            assert!(!app.status_split.collapsed(), "Status split collapsed when Activity's was toggled");
            app.save_state(cx).expect("save_state")
        });
        window.close();

        // Reopen: Activity is still 275 & collapsed, while Status is still open at its own default height.
        let saved: crate::SavedWindowState = serde_json::from_str(&saved_json).unwrap();
        let window = open(Some(saved));
        let (act_h, act_c, st_h, st_c) = ask(&window, |app, _| (app.activity.split.height(), app.activity.split.collapsed(), app.status_split.height(), app.status_split.collapsed()));
        assert_eq!((act_h, act_c), (275.0, true), "Activity split wasn't restored");
        assert_eq!((st_h, st_c), (crate::board::READER_HEIGHT, false), "Status split wasn't kept apart from Activity's");
        let (nodes, _) = drawn_sized(&window, 900.0, 680.0, |ns| ns.iter().any(|n| n.role == "Splitter" && n.name.as_deref() == Some("Activity Preview")));
        assert_eq!(nodes.iter().find(|n| n.role == "Splitter" && n.name.as_deref() == Some("Activity Preview")).and_then(|n| n.value.as_deref()), Some("hidden"));
        window.close();
    }

    /// Activity's preview split gives way cleanly in a short window (horizontal third) so the
    /// list keeps its rows, and returns automatically when the window grows taller again.
    #[test]
    fn preview_split_gives_way_in_a_short_window_and_returns() {
        use crate::projects::test_host::{ask, drawn_sized};
        let _lint = olo_kit::lint::Lint::new();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 900.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, |app, cx| {
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.tab = MainTab::Activity;
            app.activity.items = (1..=4).map(|seq| ActivityItem { line: format!("Event {seq}"), seen: true, ..item(seq) }).collect();
            app.activity.listed = true;
            app.activity_sync_rows();
            cx.invalidate();
        });
        let has_split = |ns: &[olo_kit_base::commands::UiNode]| ns.iter().any(|n| n.role == "Splitter" && n.name.as_deref() == Some("Activity Preview"));
        let (tall, _) = drawn_sized(&window, 900.0, 680.0, has_split);
        assert!(has_split(&tall) && !ask(&window, |app, _| app.activity.split.gave_way()));

        // Short window (horizontal third): preview gives way, divider is absent, rows stay visible.
        let (short, _) = drawn_sized(&window, 900.0, 240.0, |ns| !has_split(ns) && ns.iter().any(|n| n.role == "Row"));
        assert!(!has_split(&short), "Splitter stayed in a short window");
        assert!(ask(&window, |app, _| app.activity.split.gave_way()), "gave_way wasn't set");
        assert!(!short.iter().any(|n| n.name.as_deref() == Some("No Item Selected")), "preview still rendered when gave_way");

        // Tall again: preview and divider return as before.
        let (back, _) = drawn_sized(&window, 900.0, 680.0, has_split);
        assert!(has_split(&back) && !ask(&window, |app, _| app.activity.split.gave_way()));
        window.close();
    }

    /// Moving selection with keyboard Up/Down moves the preview pane, and sorting the list
    /// through a column header keeps the preview locked onto the selected item at its new row.
    #[test]
    fn keyboard_selection_and_sorting_move_the_preview() {
        use crate::projects::test_host::{WAIT, ask};
        use olo_armada_proto::activity::ActivityDetail;
        use olo_kit::{MouseButton, point, px};
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("activity-preview-keys-sort");
        let sock = dir.join("d.sock");

        let items = vec![
            ActivityItem { kind: ActivityKind::People, person: Some("zoe".into()), line: "zoe told b-1: first".into(), seen: true, ..item(3) },
            ActivityItem { kind: ActivityKind::People, person: Some("ana".into()), line: "ana told b-1: second".into(), seen: true, ..item(2) },
            ActivityItem { kind: ActivityKind::People, person: Some("kim".into()), line: "kim told b-1: third".into(), seen: true, ..item(1) },
        ];
        let items_srv = items.clone();
        serve_activity_host(
            &sock,
            move |req| match req {
                Request::ActivityList { sort, skip, .. } => {
                    let mut listed = items_srv.clone();
                    if let Some(sort) = sort {
                        listed.sort_by(|a, b| sort.cmp(a, b));
                    }
                    Ok(ResponseData::Activity(ActivityPage { total: 3, items: listed.into_iter().skip(*skip as usize).collect(), marked: true, ..ActivityPage::default() }))
                }
                Request::ActivityDetail { seq, .. } => {
                    let body = match seq {
                        3 => "PREVIEW_BODY_ZOE_3",
                        2 => "PREVIEW_BODY_ANA_2",
                        _ => "PREVIEW_BODY_KIM_1",
                    };
                    Ok(ResponseData::ActivityDetail(ActivityDetail { body: body.into(), ..Default::default() }))
                }
                _ => Ok(ResponseData::Ok),
            },
            Default::default(),
            Default::default(),
        );

        let user = olo_armada_proto::UserIdentity { handle: "dana".into(), email: String::new(), display_name: "dana".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let status: olo_armada_proto::DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "dana", "home": "/home/dana",
            "uptime_secs": 1, "trees": 1, "live_agents": 0, "connected_users": 1, "activity": true, "activity_sort": true, "activity_detail": true
        }))
        .unwrap();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 900.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            (app.connecting, app.conn, app.status) = (false, Some(conn), Some(status));
            (app.active_tree, app.activity.tree_id, app.tab) = (Some("t".into()), Some("t".into()), MainTab::Activity);
            app.activity_ask(false, cx);
        });

        let wait_doc = |needle: &str| {
            let until = std::time::Instant::now() + WAIT;
            loop {
                ask(&window, |_, _| ());
                let nodes = olo_kit::lint::nodes(&window);
                if nodes.iter().any(|n| n.role == "Document" && n.value.as_deref().is_some_and(|v| v.contains(needle))) {
                    return nodes;
                }
                assert!(std::time::Instant::now() < until, "preview never showed {needle}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let click = |at| {
            ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).unwrap();
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).unwrap();
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).unwrap();
        };

        // Wait for rows, then click the first row (zoe, seq 3) to focus the list and select it.
        let until = std::time::Instant::now() + WAIT;
        let first_row = loop {
            ask(&window, |_, _| ());
            if let Some(row) = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|s| s.contains("zoe"))) {
                break row;
            }
            assert!(std::time::Instant::now() < until, "rows never appeared");
            std::thread::sleep(Duration::from_millis(20));
        };
        click(point(px(first_row.x + 40.0), px(first_row.y + first_row.height / 2.0)));
        wait_doc("PREVIEW_BODY_ZOE_3");

        // Down arrow moves selection to row 1 (ana, seq 2) and updates preview.
        ask(&window, |_, cx| cx.headless_key("down")).recv_timeout(WAIT).unwrap();
        wait_doc("PREVIEW_BODY_ANA_2");

        // Down arrow again moves selection to row 2 (kim, seq 1) and updates preview.
        ask(&window, |_, cx| cx.headless_key("down")).recv_timeout(WAIT).unwrap();
        wait_doc("PREVIEW_BODY_KIM_1");

        // Up arrow moves back to row 1 (ana, seq 2) and updates preview.
        ask(&window, |_, cx| cx.headless_key("up")).recv_timeout(WAIT).unwrap();
        let nodes = wait_doc("PREVIEW_BODY_ANA_2");

        // Sort by Who ascending: ana (seq 2) moves from row 1 to row 0, and preview stays on ana.
        let who = nodes.iter().find(|n| n.role == "ColumnHeader" && n.name.as_deref() == Some("Who")).expect("Who header");
        click(point(px(who.x + who.width / 2.0), px(who.y + who.height / 2.0)));
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| app.activity.items.iter().map(|i| i.seq).collect::<Vec<u64>>()) != [2, 1, 3] {
            assert!(std::time::Instant::now() < until, "list never sorted by Who");
            std::thread::sleep(Duration::from_millis(20));
        }
        wait_doc("PREVIEW_BODY_ANA_2");
        let sel: Vec<u64> = ask(&window, |app, _| app.activity.selected.iter().copied().collect());
        assert_eq!(sel, vec![2], "selection didn't stay on ana through sort");
        window.close();
    }

    /// Activity's preview words typed `ActivityDetail` values through the language catalogs:
    /// in German, an approval answered by Auto Approve uses the quoted whole sentence
    /// ("Von „Automatisch genehmigen“ beantwortet" / "von „Automatisch genehmigen“ beantwortet"),
    /// an allow rule uses its own sentence ("Durch eine Erlaubnisregel beantwortet"), a decision
    /// moved to Next says "Nach „Als Nächstes“ verschoben", a pin press builds its heading in
    /// German, and unknown-screen stalls word kept counts, headings, and blank screens in German.
    #[test]
    fn preview_words_auto_approve_and_board_decision_in_german() {
        use crate::projects::test_host::{WAIT, alone_in, ask};
        use olo_armada_proto::BoardSection;
        use olo_armada_proto::activity::{ActivityDetail, DetailAnswer, DetailAnsweredBy, DetailNote, DetailPinPress, DetailTool, DetailUnknownScreen};
        if !alone_in("de", "activity_tab::tests::preview_words_auto_approve_and_board_decision_in_german") {
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        assert_ne!(olo_kit::words::tr("Auto Approve"), "Auto Approve", "German catalog wasn't loaded");
        let dir = crate::test_dir::TestDir::new("activity-preview-de");
        let sock = dir.join("d.sock");

        let d_ap = ActivityDetail {
            body: "Trust /srv/shop?".into(),
            tool: Some(DetailTool::FolderTrust),
            answer: Some(DetailAnswer::Yes),
            answered_by: Some(DetailAnsweredBy::AutoApprove),
            answered_at_ms: Some(1_700_000_100_000),
            notes: vec![DetailNote::BoxTaller, DetailNote::ReadFromScreen],
            ..Default::default()
        };
        let d_rule = ActivityDetail {
            body: "Run jato test".into(),
            tool: Some(DetailTool::Named { name: "Bash".into() }),
            answer: Some(DetailAnswer::Yes),
            answered_by: Some(DetailAnsweredBy::AllowRule),
            answered_at_ms: Some(1_700_000_150_000),
            ..Default::default()
        };
        let d_dec = ActivityDetail {
            body: "Choose EU billing window".into(),
            answer: Some(DetailAnswer::MovedTo { section: BoardSection::Next }),
            answered_by: Some(DetailAnsweredBy::Person { name: "sam".into(), known_by: None }),
            answered_at_ms: Some(1_700_000_200_000),
            notes: vec![DetailNote::BoardSection { section: BoardSection::Next }],
            ..Default::default()
        };
        let d_press = ActivityDetail {
            pin_press: Some(DetailPinPress { title: "Release Checks".into(), action: "deploy".into(), fields: vec![("env".into(), "staging".into())] }),
            notes: vec![DetailNote::Agent { handle: "b-1".into() }],
            ..Default::default()
        };
        let d_stall = ActivityDetail {
            unknown_screen: Some(DetailUnknownScreen {
                handle: "solo".into(),
                kept: 2,
                screen_tail: "Workspace sign-in required\nPress Esc to cancel".into(),
                screen_blank: false,
                first_words: "Check the staging rollout log".into(),
            }),
            ..Default::default()
        };
        let d_stall_blank = ActivityDetail {
            unknown_screen: Some(DetailUnknownScreen { handle: "solo".into(), kept: 1, screen_tail: String::new(), screen_blank: true, first_words: String::new() }),
            ..Default::default()
        };

        serve_activity_host(
            &sock,
            move |req| match req {
                Request::ActivityDetail { seq: 6, .. } => Ok(ResponseData::ActivityDetail(d_stall_blank.clone())),
                Request::ActivityDetail { seq: 5, .. } => Ok(ResponseData::ActivityDetail(d_stall.clone())),
                Request::ActivityDetail { seq: 4, .. } => Ok(ResponseData::ActivityDetail(d_rule.clone())),
                Request::ActivityDetail { seq: 3, .. } => Ok(ResponseData::ActivityDetail(d_ap.clone())),
                Request::ActivityDetail { seq: 2, .. } => Ok(ResponseData::ActivityDetail(d_dec.clone())),
                Request::ActivityDetail { seq: 1, .. } => Ok(ResponseData::ActivityDetail(d_press.clone())),
                _ => Ok(ResponseData::Ok),
            },
            Default::default(),
            Default::default(),
        );

        let user = olo_armada_proto::UserIdentity { handle: "dana".into(), email: String::new(), display_name: "dana".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let status: olo_armada_proto::DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "dana", "home": "/home/dana",
            "uptime_secs": 1, "trees": 1, "live_agents": 1, "connected_users": 1, "activity": true, "activity_sort": true, "activity_detail": true
        }))
        .unwrap();
        let items = vec![
            ActivityItem {
                kind: ActivityKind::Agent,
                by: Some("solo".into()),
                line: "solo: 1 message kept behind an unknown screen".into(),
                target: ActivityTarget::Agent { handle: "solo".into() },
                state: ActivityState::AsItStood,
                seen: true,
                ..item(6)
            },
            ActivityItem {
                kind: ActivityKind::Agent,
                by: Some("solo".into()),
                line: "solo: 2 messages kept behind an unknown screen".into(),
                target: ActivityTarget::Agent { handle: "solo".into() },
                state: ActivityState::Open,
                seen: true,
                ..item(5)
            },
            ActivityItem {
                kind: ActivityKind::WantsYou,
                by: Some("b-1".into()),
                line: "b-1 asks Bash".into(),
                target: ActivityTarget::Approval { handle: "b-1".into(), approval_id: "ap-rule".into() },
                state: ActivityState::Answered,
                seen: true,
                ..item(4)
            },
            ActivityItem {
                kind: ActivityKind::WantsYou,
                by: Some("b-1".into()),
                line: "b-1 asks folder trust".into(),
                target: ActivityTarget::Approval { handle: "b-1".into(), approval_id: "ap-de".into() },
                state: ActivityState::Answered,
                seen: true,
                ..item(3)
            },
            ActivityItem {
                kind: ActivityKind::WantsYou,
                by: Some("b-1".into()),
                line: "b-1 asks a decision".into(),
                target: ActivityTarget::Decision { entry_id: "dec-de".into() },
                state: ActivityState::Answered,
                seen: true,
                ..item(2)
            },
            ActivityItem {
                kind: ActivityKind::People,
                person: Some("sam".into()),
                line: "sam pressed pin".into(),
                target: ActivityTarget::Agent { handle: "b-1".into() },
                seen: true,
                ..item(1)
            },
        ];

        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 960.0, 700.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            (app.connecting, app.conn, app.status) = (false, Some(conn), Some(status));
            (app.active_tree, app.activity.tree_id, app.tab) = (Some("t".into()), Some("t".into()), MainTab::Activity);
            app.activity.items = items;
            app.activity.listed = true;
            app.activity_sync_rows();
            cx.invalidate();
        });

        let wait_doc_text = |needle: &str| {
            let until = std::time::Instant::now() + WAIT;
            loop {
                ask(&window, |_, _| ());
                let nodes = olo_kit::lint::nodes(&window);
                if let Some(val) = nodes.iter().find(|n| n.role == "Document" && n.value.as_deref().is_some_and(|v| v.contains(needle))).and_then(|n| n.value.clone()) {
                    return (nodes, val);
                }
                assert!(std::time::Instant::now() < until, "timed out waiting for German preview containing {needle:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let pick = |seq: u64| {
            ask(&window, move |app, cx| {
                app.activity.selected = std::iter::once(seq).collect();
                app.activity_sync_rows();
                cx.invalidate();
            });
        };

        // 1. Auto Approve approval in German uses the quoted whole-sentence catalog entries.
        pick(3);
        let (nodes, doc) = wait_doc_text("Automatisch genehmigen");
        assert!(doc.contains("Ordnervertrauen"), "FolderTrust not translated: {doc}");
        assert!(doc.contains("Ja"), "Yes answer not translated: {doc}");
        assert!(doc.contains("Von „Automatisch genehmigen“ beantwortet"), "Auto Approve attribution didn't use quoted German sentence: {doc}");
        assert!(!doc.contains("Beantwortet von Automatisch genehmigen"), "old unquoted Auto Approve wording leaked: {doc}");
        assert!(doc.contains("Antwort"), "Response heading not translated: {doc}");
        assert!(!doc.contains("Auto Approve") && !doc.contains("Folder trust") && !doc.contains("Answered by") && !doc.contains("Annehmen"), "English or phone-call wording leaked: {doc}");
        assert!(
            nodes.iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains("von „Automatisch genehmigen“ beantwortet"))),
            "header status didn't use quoted German Auto Approve sentence"
        );
        assert!(
            !nodes.iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains("beantwortet von Automatisch genehmigen"))),
            "old unquoted German Auto Approve status leaked in header"
        );

        // 2. Allow rule approval in German uses its own whole-sentence catalog entries.
        pick(4);
        let (nodes, doc) = wait_doc_text("Erlaubnisregel");
        assert!(doc.contains("Durch eine Erlaubnisregel beantwortet"), "AllowRule attribution didn't use whole German sentence: {doc}");
        assert!(!doc.contains("Allow rule") && !doc.contains("Answered by"), "English allow-rule wording leaked: {doc}");
        assert!(
            nodes.iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains("durch eine Erlaubnisregel beantwortet"))),
            "header status didn't use whole German allow-rule sentence"
        );

        // 3. Decision moved to Next in German (uses Status's German section name "Als Nächstes").
        pick(2);
        let (_nodes, doc) = wait_doc_text("Als Nächstes");
        assert!(doc.contains("Nach „Als Nächstes“ verschoben"), "MovedTo(Next) not translated: {doc}");
        assert!(doc.contains("Bereich: Als Nächstes"), "BoardSection note not translated: {doc}");
        assert!(doc.contains("Beantwortet von sam"), "person attribution not translated: {doc}");
        assert!(!doc.contains("Moved to ") && !doc.contains("Section: ") && !doc.contains("Weiter"), "wrong section or English leaked: {doc}");

        // 4. Pin press heading in German with fields from inbox.
        pick(1);
        let (_nodes, doc) = wait_doc_text("„deploy“ auf dem Pin „Release Checks“ gedrückt");
        assert!(doc.contains("env: staging"), "pin press field missing: {doc}");
        assert!(!doc.contains("Pressed “"), "English pin press heading leaked: {doc}");

        // 5. Standing unknown-screen stall in German: kept count, oldest kept message, screen tail.
        pick(5);
        let (_nodes, doc) = wait_doc_text("unbekannten Bildschirm");
        assert!(doc.contains("2 Nachrichten werden hinter einem unbekannten Bildschirm zurückgehalten."), "standing stall headline not translated: {doc}");
        assert!(doc.contains("Älteste zurückgehaltene Nachricht"), "oldest kept message label not translated: {doc}");
        assert!(doc.contains("Check the staging rollout log"), "oldest kept message missing: {doc}");
        assert!(doc.contains("Letzte Zeilen auf dem Bildschirm"), "screen tail heading not translated: {doc}");
        assert!(doc.contains("Workspace sign-in required"), "screen tail missing: {doc}");
        assert!(!doc.contains("messages are held") && !doc.contains("Oldest kept message") && !doc.contains("Last lines on screen"), "English stall wording leaked: {doc}");

        // 6. Cleared unknown-screen stall with blank screen in German.
        pick(6);
        let (_nodes, doc) = wait_doc_text("Der Bildschirm ist leer.");
        assert!(doc.contains("1 Nachricht wurde hinter einem unbekannten Bildschirm zurückgehalten."), "past singular stall headline not translated: {doc}");
        assert!(!doc.contains("Screen is blank") && !doc.contains("was held"), "English blank-screen wording leaked: {doc}");
        window.close();
    }

    /// Picture previews fit the room left by a three-line note without clipping or vertical
    /// scroll overflow at default split height; code file notes render in the body face above
    /// the mono reader; non-text file cards state name/size/kind/saved once; and the job
    /// preview cache is bounded to `JOBS_CACHE_MAX`.
    #[test]
    fn preview_picture_fits_three_line_note_code_note_outside_mono_card_once_and_jobs_bounded() {
        use crate::projects::test_host::{WAIT, ask};
        use sha2::Digest as _;

        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("activity-preview-polish");
        let sock = dir.join("d.sock");

        let png_bytes = make_test_png(480, 260);
        let png_sha: String = sha2::Sha256::digest(&png_bytes).iter().map(|b| format!("{b:02x}")).collect();
        let three_line_note = "Visual diff of the EU checkout summary against last week's baseline after moving totals to currency minor units. Both VAT breakdown rows and promotional discounts line up to the pixel across 1x, 1.5x and 2x scales; the darker bars show this branch's latency distribution across six staging regions with zero regressions.";
        let rs_text = "pub fn reconcile(cents: i64) -> i64 {\n    cents * 2\n}\n";
        let rs_sha: String = sha2::Sha256::digest(rs_text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let rs_note = "Updated minor-unit reconciliation module ready for review.";

        let mut files = std::collections::HashMap::new();
        files.insert("f-pic".into(), png_bytes.clone());
        files.insert("f-rs".into(), rs_text.as_bytes().to_vec());

        serve_activity_host(&sock, |_| Ok(ResponseData::Ok), files, Default::default());

        let user = olo_armada_proto::UserIdentity { handle: "dana".into(), email: String::new(), display_name: "dana".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let status: olo_armada_proto::DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "dana", "home": "/home/dana",
            "uptime_secs": 1, "trees": 1, "live_agents": 1, "connected_users": 1, "activity": true, "activity_sort": true, "activity_detail": true
        }))
        .unwrap();

        let mk_delivery = |id: &str, name: &str, size: u64, sha: &str, note: &str, pixels: Option<(u32, u32)>| Delivery {
            item_id: id.into(),
            tree_id: "t".into(),
            from_agent_id: Some("a-b1".into()),
            from_handle: "b-1".into(),
            owner: olo_armada_proto::files::DeliveryOwner::Sent,
            kind: DeliveryKind::File,
            name: name.into(),
            size,
            sha256: sha.into(),
            note: note.into(),
            at_ms: 1_700_000_000_000,
            pixels,
        };
        let items = vec![
            ActivityItem {
                kind: ActivityKind::File,
                by: Some("b-1".into()),
                line: "b-1 sent checkout-diff.png".into(),
                target: ActivityTarget::File { item_id: "f-pic".into() },
                file: Some(mk_delivery("f-pic", "checkout-diff.png", png_bytes.len() as u64, &png_sha, three_line_note, Some((480, 260)))),
                seen: true,
                ..item(3)
            },
            ActivityItem {
                kind: ActivityKind::File,
                by: Some("b-1".into()),
                line: "b-1 sent ledger.rs".into(),
                target: ActivityTarget::File { item_id: "f-rs".into() },
                file: Some(mk_delivery("f-rs", "ledger.rs", rs_text.len() as u64, &rs_sha, rs_note, None)),
                seen: true,
                ..item(2)
            },
            ActivityItem {
                kind: ActivityKind::File,
                by: Some("b-1".into()),
                line: "b-1 sent billing-export.zip".into(),
                target: ActivityTarget::File { item_id: "f-zip".into() },
                file: Some(mk_delivery("f-zip", "billing-export.zip", 2048, "", "Export note", None)),
                seen: true,
                ..item(1)
            },
        ];

        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 1088.0, 686.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            (app.connecting, app.conn, app.status) = (false, Some(conn), Some(status));
            (app.active_tree, app.activity.tree_id, app.tab) = (Some("t".into()), Some("t".into()), MainTab::Activity);
            app.activity.preview.rest = Duration::from_millis(1);
            app.activity.items = items;
            app.activity.listed = true;
            app.activity_sync_rows();
            cx.invalidate();
        });

        let wait_nodes = |pred: &dyn Fn(&[olo_kit_base::commands::UiNode]) -> bool, what: &str| {
            let until = std::time::Instant::now() + WAIT;
            loop {
                ask(&window, |_, _| ());
                let nodes = olo_kit::lint::nodes(&window);
                if pred(&nodes) {
                    return nodes;
                }
                assert!(std::time::Instant::now() < until, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let pick = |seq: u64| {
            ask(&window, move |app, cx| {
                app.activity.selected = std::iter::once(seq).collect();
                app.activity_sync_rows();
                cx.invalidate();
            });
        };

        // 1. Picture with three-line note at default split height: fits whole with no scroll overflow.
        pick(3);
        let nodes = wait_nodes(&|ns| ns.iter().any(|n| n.role == "Image" && n.name.as_deref() == Some("checkout-diff.png") && n.clickable), "picture with three-line note");
        let img = nodes.iter().find(|n| n.role == "Image" && n.name.as_deref() == Some("checkout-diff.png")).unwrap();
        let max_scroll = ask(&window, |app, _| f32::from(app.activity.preview.scroll.max_offset().height));
        assert!(max_scroll <= 0.5, "picture preview overflowed and scrolled by {max_scroll:.1} pt (image height {:.1})", img.height);

        // 2. Code file: note is a Label above the Document, never inside the mono Document.
        pick(2);
        let nodes = wait_nodes(&|ns| ns.iter().any(|n| n.role == "Document" && n.value.as_deref().is_some_and(|v| v.contains("pub fn reconcile"))), "code file preview");
        let doc = nodes.iter().find(|n| n.role == "Document").unwrap();
        let note_label = nodes.iter().find(|n| n.role != "Document" && n.name.as_deref().is_some_and(|s| s.contains(rs_note))).expect("body-face note label above mono reader");
        assert!(note_label.y + note_label.height <= doc.y + 1.0, "note label should sit above mono reader");
        assert!(!doc.value.as_deref().unwrap_or_default().contains(rs_note), "code note leaked into mono Document");

        // 3. Other file card: name, size, kind and "Not saved on this computer" each appear once (not in head).
        pick(1);
        let nodes = wait_nodes(&|ns| ns.iter().any(|n| n.name.as_deref() == Some("billing-export.zip")), "zip card preview");
        let preview_labels: Vec<&str> = nodes.iter().filter(|n| !matches!(n.role.as_str(), "Row" | "Button")).filter_map(|n| n.name.as_deref()).collect();
        let size_str = size_said(2048);
        for once in ["billing-export.zip", size_str.as_str(), "Not saved on this computer", "Archive"] {
            let count = preview_labels.iter().filter(|s| s.contains(once)).count();
            assert_eq!(count, 1, "expected {once:?} exactly once in preview labels, got {count}: {preview_labels:?}");
        }

        // 4. Jobs cache is bounded to JOBS_CACHE_MAX and evicts the oldest entries.
        let (len, has_old, has_new) = ask(&window, |app, cx| {
            let weak = Arc::downgrade(app.conn.as_ref().unwrap());
            let total = crate::activity_preview::JOBS_CACHE_MAX + 6;
            for i in 0..total {
                let rec: olo_armada_proto::JobRecord = serde_json::from_value(serde_json::json!({
                    "job_id": format!("job-{i}"), "tree_id": "t", "name": format!("j{i}"), "command": ["true"],
                    "cwd": "/srv/t", "status": "succeeded", "exit_code": 0, "requested_by": "b-1",
                    "created_at": 1_i64, "started_at": 2_i64, "finished_at": 3_i64
                }))
                .unwrap();
                app.activity_preview_message(crate::activity_preview::PreviewMsg::JobFetched(weak.clone(), format!("job-{i}"), Ok(Box::new(rec))), cx);
            }
            let keys = app.activity.preview.job_cache_keys();
            (keys.len(), keys.iter().any(|k| k == "job-0"), keys.iter().any(|k| k == &format!("job-{}", total - 1)))
        });
        assert_eq!(len, crate::activity_preview::JOBS_CACHE_MAX, "jobs cache exceeded bound");
        assert!(!has_old, "oldest job wasn't evicted from jobs cache");
        assert!(has_new, "newest job missing from jobs cache");
        window.close();
    }
}
