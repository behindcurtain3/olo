//! Passwords: logins and other secrets kept on this computer, encrypted
//! (`vault.rs`), and synced both ways with a 1Password account if asked
//! (`sync.rs`, through `olo-onepassword`). Locked with Touch ID.
//!
//! On olo-kit. Passwords runs with no window (started at login as the
//! SSH agent and the keychain, locked) and its window comes and goes, so
//! its state and logic are the app's: one [`Passwords`] behind a lock
//! ([`app`]). The app's looper takes what the proxy brings (the store's
//! replies, the lock's, other programs' requests, settings, what's due)
//! and the windows' views lock it to draw and to act (`view.rs`); what
//! changed is told to the windows ([`Passwords::changed`]). What only a
//! window has (its text fields, lists, scrolls) is its view's, and what
//! the logic wants of those it leaves in [`Ui`] for the view to take.

#[cfg(test)]
mod access_test;
mod agent;
mod allow;
mod allowed;
mod cli;
mod cli_write;
mod edit;
mod generator;
mod launch;
mod lock;
mod merge;
mod merge_dialog;
mod passkey;
mod qr;
mod questions;
mod receiver;
mod recovery;
mod reload;
mod sshkey;
mod store;
mod sync;
#[cfg(test)]
mod test_dir;
mod undo;
mod vault;
mod vaults;
mod view;

#[cfg(test)]
#[path = "../../../tools/dev/test_language.rs"]
mod test_language;

use std::{
    collections::{HashMap, HashSet},
    os::unix::{fs::MetadataExt as _, net::UnixStream},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use olo_keychain::{Incoming, Request, Response};
use olo_kit::{
    ClickEvent, ClipboardItem, Cx, Element, FocusHandle, InteractiveElement as _, IntoElement as _, KeyDownEvent, Menu, ParentElement as _, Proxy, SharedString, Styled as _, View, WindowHandle,
    WindowOptions, div,
    due::Notice,
    instance::{self, Launch},
    metrics as m,
    notify::{Note, Notifier},
    px,
    search::{self, Facet, Needle, Query},
    widgets::{Alert, AlertFrame, Button, RadioButton, alert, button_row, open_app_alert, paragraph},
};
use olo_protocol::PasswordsSecurity;
use onepassword::{Item, ItemCategory, ItemFieldType, ItemOverview, ItemState, VaultOverview, totp::Totp};
use serde::{Deserialize, Serialize};

use crate::{
    edit::Editor,
    generator::{Generator, GeneratorMsg, GeneratorView},
    lock::{Checked, Lock},
    questions::{Deferred, Question, Questions},
    store::{FieldText, FromStore, Job, Open, OpenSource, Reply, Searchable, Store, SyncState},
    view::{MainMsg, MainView, ProblemsView, ReviewView},
};

const APP_ID: &str = "olo.passwords";
/// The main window's least: a third of the smallest screen, either way,
/// as tiling has it beside Deskbar (349 points of content across;
/// CLAUDE.md, "Every tiling layout"; it asked for 680 × 420).
const MIN_WIDTH: f32 = 346.0;
const MIN_HEIGHT: f32 = 220.0;

/// A 1Password account Passwords syncs with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Linked {
    /// Its UUID (or its name in 1Password's sidebar, if typed).
    pub id: String,
    /// How to name it to the person.
    pub label: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    /// The 1Password accounts to sync with; the first takes items made
    /// here. None: no syncing.
    accounts: Vec<Linked>,
    /// Chosen to keep items only on this computer.
    local_only: bool,
    /// From when there was one account (read once into `accounts`).
    #[serde(skip_serializing)]
    account: Option<String>,
    #[serde(skip_serializing)]
    account_label: Option<String>,
    /// From before these moved to Preferences ▸ Security (read once, to
    /// carry them over).
    #[serde(skip_serializing)]
    lock_minutes: Option<u32>,
    #[serde(skip_serializing)]
    clear_seconds: Option<u32>,
    generator: generator::Recipe,
    /// The window's size, kept here before the kit kept windows' sizes
    /// (`keep_size`): its first size, then.
    #[serde(skip_serializing)]
    size: Option<(u32, u32)>,
}

/// Passwords on an agent screen: what's shared with the screen, opened
/// already (the person chose what, in Agent Screens), read only, never
/// locked or synced, and the person's settings left alone.
pub(crate) fn on_screen() -> bool {
    olo_keychain::shared::this_screen().is_some()
}

/// The passkey a page is signed in with without anyone asked: on an
/// agent's screen, the one shared with it for the site (vault, item).
/// None on the person's own display, or with several to choose from.
fn unasked(on_screen: bool, found: &[olo_keychain::Passkey]) -> Option<(String, String)> {
    match found {
        [one] if on_screen => Some((one.vault.clone(), one.id.clone())),
        _ => None,
    }
}

/// What a screen's Passwords says of a change it can't make.
const SHARED_ONLY: &str = "Shared with this screen: change it in your own Passwords.";

fn settings_path() -> std::path::PathBuf {
    olo_kit::config_dir().join("passwords.json")
}

/// Where the person is, for Back and Forward: what the list shows (its
/// source and search) and the item chosen in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    source: Source,
    search: String,
    selected: Option<String>,
}

/// Where the list's items come from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    All,
    Vault(String),
    Category(ItemCategory),
    Archive,
}

fn item_archive() -> &'static str {
    olo_kit::words::tr_keyed("Item Archive", "Archive")
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    /// Asking which account.
    Setup,
    Connecting,
    Ready,
    Failed(String),
}

/// What to do once changes are discarded.
enum Then {
    Select(Option<String>),
    SelectMany(Vec<String>, Option<String>),
    Source(Source),
    /// Back (-1) or Forward (1).
    Go(isize),
    New(ItemCategory),
    Close,
}

/// Saved for an in-place upgrade.
#[derive(Serialize, Deserialize)]
struct Saved {
    source: Source,
    selected: Option<String>,
    search: String,
    /// Its window was open (not running for the SSH agent alone).
    #[serde(default = "yes")]
    window: bool,
    // A hint for the lock panel. Only the private reader can reopen a vault.
    #[serde(default, alias = "unlocked")]
    expected_open: bool,
}

fn yes() -> bool {
    true
}

/// The accounts in the 1Password app, for the setup panel.
pub enum Accounts {
    Unknown,
    Finding,
    Found(Vec<onepassword::accounts::Account>),
}

/// What removing accounts does, for the alert.
fn remove_message(removed: &[Linked]) -> String {
    let names = removed.iter().map(|l| format!("“{}”", l.label)).collect::<Vec<_>>().join(" and ");
    if removed.len() == 1 {
        olo_kit::tr!("Stop syncing with {}? Its items are removed from this computer, along with changes made here and not yet sent. Nothing in 1Password changes.", names)
    } else {
        olo_kit::tr!("Stop syncing with {}? Their items are removed from this computer, along with changes made here and not yet sent. Nothing in 1Password changes.", names)
    }
}

/// A key worked on for the editor's SSH key field `field` (of item
/// `item`: its id, "" for a new one): a key file chosen (to read and open
/// off the UI thread), a key made, a key file opened.
enum KeyWork {
    Chosen {
        item: String,
        field: String,
        path: std::path::PathBuf,
    },
    Made {
        item: String,
        field: String,
        kind: sshkey::Kind,
        got: Result<String, String>,
    },
    /// `text`: the file's, kept while it waits for its passphrase; `name`:
    /// the file's, for the item's title if it has none.
    Opened {
        item: String,
        field: String,
        text: String,
        name: String,
        got: Result<String, sshkey::Refused>,
    },
}

/// Where the person chose to save a file attached to an item.
struct SaveTo {
    file: String,
    name: String,
    to: std::path::PathBuf,
}

/// Which sensors can answer a terminal session's Allow question.
struct Approval {
    question: Question,
    session: cli::Session,
    ways: allow::Ways,
}

/// A terminal session’s Allow alert and its sensor checks.
struct Allowing {
    question: Question,
    window: WindowHandle<Alert>,
    _waits: allow::Waits,
    command: String,
    ssh: bool,
}

/// Said in a notification that makes no sound.
fn quietly(n: &Notifier, title: &str, body: String) {
    let mut note = Note::new(title).body(body);
    note.silent = true;
    n.show(None, note);
}

fn auto_approved(n: &Notifier, detail: String) {
    quietly(n, olo_kit::words::tr("Auto approved"), detail);
}

/// The question for letting `op` use the passwords, with what else
/// allows it (`ways`: a touch, a finger, a look).
fn allow_message(a: &cli::Asker, ssh: bool, ways: Option<String>) -> String {
    let what = if ssh { "sign in with your SSH keys" } else { "use your passwords" };
    let mut m = format!("Allow “{}” to {what}?", a.command);
    match (&a.parent, &a.cwd) {
        (Some(p), Some(d)) => m.push_str(&format!(" {}", olo_kit::tr!("It was run by {} in {}.", p, d))),
        (Some(p), None) => m.push_str(&format!(" {}", olo_kit::tr!("It was run by {}.", p))),
        _ => {}
    }
    if let Some(ways) = ways {
        m.push(' ');
        m.push_str(&ways);
    }
    m.push_str(" Other commands from the same terminal can then use them too, until Passwords locks or for 10 minutes after the last.");
    m
}

/// What the person answered to a change `op` asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteAnswer {
    Deny,
    /// This one.
    Once,
    /// This session's additions and changes until Passwords locks.
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeKind {
    Add,
    Change,
    Delete,
    Archive,
    Unarchive,
    Move,
}

/// A change `op` asks for, as the person is told it.
struct AskedChange {
    kind: ChangeKind,
    title: Option<String>,
    /// The item's vault's name (a new one's: where it goes).
    vault: String,
    /// Where a move takes it.
    to: String,
    /// The title an edit gives it.
    renamed: Option<String>,
    /// The fields an edit sets.
    fields: Vec<String>,
}

impl AskedChange {
    /// Whether it takes an item away (asked on its own, Deny the default).
    fn removes(&self) -> bool {
        matches!(self.kind, ChangeKind::Delete | ChangeKind::Archive)
    }

    /// The question: "Allow op to add “GitHub” to Personal?"
    fn question(&self, who: &str) -> String {
        let title = self.title.clone().unwrap_or_default();
        match self.kind {
            ChangeKind::Add if self.title.is_none() => olo_kit::tr!("Allow {} to add an item to {}?", who, self.vault),
            ChangeKind::Add => olo_kit::tr!("Allow {} to add “{}” to {}?", who, title, self.vault),
            ChangeKind::Change => olo_kit::tr!("Allow {} to change “{}” in {}?", who, title, self.vault),
            ChangeKind::Delete => olo_kit::tr!("Allow {} to delete “{}” from {}?", who, title, self.vault),
            ChangeKind::Archive => olo_kit::tr!("Allow {} to move “{}” to the Archive?", who, title),
            ChangeKind::Unarchive => olo_kit::tr!("Allow {} to restore “{}” from the Archive?", who, title),
            ChangeKind::Move => olo_kit::tr!("Allow {} to move “{}” from {} to {}?", who, title, self.vault, self.to),
        }
    }

    /// What else it does, under the question: an edit's new title and
    /// fields; a deletion's way back.
    fn details(&self) -> String {
        match self.kind {
            ChangeKind::Change => {
                let mut said = Vec::new();
                if let Some(t) = &self.renamed {
                    said.push(olo_kit::tr!("Renames it “{}”.", t));
                }
                if !self.fields.is_empty() {
                    said.push(olo_kit::tr!("Changes its {}.", self.fields.join(", ")));
                }
                said.join(" ")
            }
            ChangeKind::Delete => olo_kit::tr!("{} in Passwords brings it back until Passwords locks.", olo_kit::words::menu_path(&["Edit", "Undo"])),
            _ => String::new(),
        }
    }
}

/// A command line's name as a person reads it: `op` and its
/// subcommands ("op item edit"), its flags and values left out.
fn command_name(line: &str) -> String {
    let mut words = line.split_whitespace();
    let Some(first) = words.next() else { return String::new() };
    let program = match first.rsplit('/').next().unwrap_or(first) {
        "olo-op" => "op",
        p => p,
    };
    std::iter::once(program).chain(words.take_while(|w| !w.starts_with('-')).take(2)).collect::<Vec<_>>().join(" ")
}

/// A host as it is said to the person: its name here and its address
/// (“build (you@build.example)”), or the address where that is its name.
fn host_named(origin: &olo_keychain::SshOrigin) -> String {
    if origin.host.is_empty() || origin.host == origin.address { origin.address.clone() } else { format!("{} ({})", origin.host, origin.address) }
}

/// The question for letting a host's terminals sign with the SSH keys
/// (asked through `carrier`, Olo Rex Client or Olo Agent Armada), with what
/// else allows it (`ways`).
fn allow_host_message(origin: &olo_keychain::SshOrigin, carrier: &str, ways: Option<String>) -> String {
    // (A terminal of Olo Agent Armada's asks the desktop of whoever typed in it last: what is
    // asked for is the terminals there the person types in. Its agents run as the host's
    // account with no sandbox, so what is allowed is in reach of every program there, the
    // agents among them, and the words say so. The host's name in its quotes, its address
    // after them: the two in one quoted run broke across lines inside it.)
    let named = !origin.host.is_empty() && origin.host != origin.address;
    let mut m = match origin.terminal.as_deref() {
        Some(terminal) if named => {
            olo_kit::tr!("Allow the terminals you type in on “{}” to sign in with your SSH keys? Its terminal “{}” asks, through {}, from {}.", origin.host, terminal, carrier, origin.address)
        }
        Some(terminal) => olo_kit::tr!("Allow the terminals you type in on “{}” to sign in with your SSH keys? Its terminal “{}” asks, through {}.", origin.address, terminal, carrier),
        None => olo_kit::tr!("Allow programs on “{}” to sign in with your SSH keys? A terminal there asks, through {}.", host_named(origin), carrier),
    };
    if let Some(ways) = ways {
        m.push(' ');
        m.push_str(&ways);
    }
    m.push(' ');
    m.push_str(match origin.terminal {
        _ if carrier == ARMADA => {
            olo_kit::tr!("Programs on that host, its agents included, can then use your keys until Passwords locks, or for 10 minutes after their last use. The keys themselves stay on this computer.")
        }
        // (Not "they … with them": two pronouns, the terminals' and the keys'.)
        Some(_) => olo_kit::tr!("Those terminals can then use your keys until Passwords locks, or until 10 minutes after their last use. The keys themselves stay on this computer."),
        None => olo_kit::tr!("Programs on that host can then use them, until Passwords locks or for 10 minutes after their last use. The keys themselves stay here."),
    });
    m
}

/// Olo Agent Armada, by the name [`carrier_of`] gives it.
const ARMADA: &str = "Olo Agent Armada";

/// The question for letting one of Olo's own apps sign in to hosts
/// with the SSH keys (`app`: its name, "Olo Rex Client", "Token Pool"). They have
/// no terminal, so nothing is said of one (the Token Pool asked as
/// “olo-pool --service”, of "other commands from the same terminal").
fn allow_own_message(app: &str, ways: Option<String>) -> String {
    let mut m = olo_kit::tr!("Allow {} to sign in to your hosts with your SSH keys?", app).to_string();
    if let Some(ways) = ways {
        m.push(' ');
        m.push_str(&ways);
    }
    m.push(' ');
    m.push_str(olo_kit::tr!("Olo’s own apps can then sign in with them, until Passwords locks or for 10 minutes after their last use. The keys themselves stay here."));
    m
}

/// The Olo app the program `theirs` is, by the name the person knows:
/// one of Olo's own, beside Passwords' own program `ours` (the one
/// build, or the one install). A file replaced under a running program
/// (an upgrade, before it starts anew) is still that program.
fn olo_app(theirs: &std::path::Path, ours: &std::path::Path) -> Option<&'static str> {
    let file = theirs.file_name()?.to_str()?.trim_end_matches(" (deleted)");
    (theirs.parent() == ours.parent()).then(|| olo_xdg::apps::OUR_APPS.iter().find(|(bin, ..)| *bin == file).map(|(_, name, _)| *name)).flatten()
}

/// [`olo_app`] of the running program `pid`.
fn olos_own(pid: i32) -> Option<&'static str> {
    olo_app(&std::fs::read_link(format!("/proc/{pid}/exe")).ok()?, &std::env::current_exe().ok()?)
}

/// Which of this Olo's apps carries a host's request, by the asking
/// program's file (as it connected): Olo Rex Client (`olo-rex`) or Olo
/// Agent Armada (`olo-armada`), beside Passwords' own (the one build, or the
/// one install); None for any other, whose request is refused (any program
/// could otherwise name a host the person has allowed).
fn host_carrier(exe: Option<&std::path::Path>) -> Option<&'static str> {
    carrier_of(exe?, &std::env::current_exe().ok()?)
}

/// [`host_carrier`] of the program `theirs`, beside Passwords' own `ours`. A file replaced
/// under it (an upgrade, before it starts anew) is still that program.
fn carrier_of(theirs: &std::path::Path, ours: &std::path::Path) -> Option<&'static str> {
    if theirs.parent() != ours.parent() {
        return None;
    }
    match theirs.file_name()?.to_str()?.trim_end_matches(" (deleted)") {
        "olo-rex" => Some("Olo Rex Client"),
        "olo-armada" => Some(ARMADA),
        _ => None,
    }
}

/// Whether the program `pid` is this Olo's Rex: its file is `olo-rex`,
/// beside Passwords' own (the one build, or the one install).
fn carried_by_rex(pid: i32) -> bool {
    let (Ok(theirs), Ok(ours)) = (std::fs::read_link(format!("/proc/{pid}/exe")), std::env::current_exe()) else { return false };
    theirs.file_name().is_some_and(|name| name == "olo-rex") && theirs.parent() == ours.parent()
}

/// The question for letting `program` (an executable) have the secret
/// `reference` names, for `purpose`: Olo's apps by their names.
/// `named`: what the reference names, as a person reads it (“the
/// password of “Weather key” in Personal”), or the reference itself.
fn reference_message(program: &str, named: &str, purpose: &str) -> String {
    let name = program_name(program);
    let purpose = purpose.trim();
    let what = if purpose.is_empty() { String::new() } else { format!(" ({purpose})") };
    olo_kit::tr!("Allow “{}” to use {}{}? Always lets it have it whenever it asks, until you take it back (File ▸ Apps Allowed…).", name, named, what)
}

/// A program as the person knows it: an Olo app's name, else its file's.
pub fn program_name(program: &str) -> &str {
    let file = program.rsplit('/').next().unwrap_or(program);
    olo_xdg::apps::OUR_APPS.iter().find(|(bin, ..)| *bin == file).map_or(file, |(_, name, _)| *name)
}

/// How the person answered a program's ask for an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grant {
    No,
    /// This time only (and those asking alongside).
    Once,
    /// For good, until taken back.
    Always,
}

/// The accounts, as `op account list --format json` prints them: those
/// Passwords syncs with (with what the 1Password app says of them), or
/// this computer's own when it syncs with none.
fn cli_accounts(linked: &[Linked]) -> serde_json::Value {
    if linked.is_empty() {
        return serde_json::json!([{ "url": "local", "email": "", "user_uuid": "", "account_uuid": "local" }]);
    }
    let known = onepassword::accounts::local();
    serde_json::Value::Array(
        linked
            .iter()
            .map(|l| match known.iter().find(|a| a.uuid == l.id || a.name.eq_ignore_ascii_case(&l.id)) {
                Some(a) => serde_json::json!({ "url": a.address, "email": a.email, "user_uuid": "", "account_uuid": a.uuid }),
                None => serde_json::json!({ "url": l.label, "email": "", "user_uuid": "", "account_uuid": l.id }),
            })
            .collect(),
    )
}

const RESET: &str = "Erase everything Passwords keeps on this computer and start again? Its items, changes not yet sent to 1Password, and the choice of account all go. Nothing in 1Password is changed. This can’t be undone.";

/// A sync's changes, waiting for the person's approval.
pub struct Review {
    pub plan: u64,
    pub rows: Vec<sync::Row>,
    pub problems: Vec<sync::Problem>,
    /// The Review Sync window, while it's open.
    pub window: Option<WindowHandle<ReviewView>>,
}

/// The Sync Problems window and what it lists.
pub struct Problems {
    pub window: Option<WindowHandle<ProblemsView>>,
    pub list: Vec<sync::Problem>,
}

/// The screen locked.
struct ScreenLocked(bool);

/// What's shared with this agent screen changed: opened again.
struct SharedChanged;

/// How often to sync while unlocked, and how soon after a change here.
const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);
const SYNC_AFTER_CHANGE: Duration = Duration::from_secs(3);
/// How long something said in the status line stays.
const STATUS_FOR: Duration = Duration::from_secs(6);

/// What the logic wants of the main window's own things (its text
/// fields, its lists, its scrolls), left here for its views to take as
/// they next show.
#[derive(Default)]
pub struct Ui {
    /// The password field lets go of what was typed.
    pub clear_lock: bool,
    /// The setup's account field is emptied.
    pub clear_account: bool,
    /// The search field shows the app's search (set here, not typed).
    pub push_search: bool,
    /// The search field takes the keyboard (Edit ▸ Find).
    pub focus_search: bool,
    /// The item's pane starts at its top again (another item).
    pub detail_top: bool,
    /// The editor starts at its top (just opened), or shows its end (why
    /// it can't be saved is said there).
    pub editor_top: bool,
    pub editor_bottom: bool,
    /// The editor's fields came or went: counted, and its form is made
    /// again when this moves.
    pub form: u64,
    /// A value put in the form from outside (the generator's Use, a key
    /// made or imported): the field, its text, and whether it's shown.
    pub form_value: Option<(usize, String, bool)>,
    /// The key file's passphrase field takes the keyboard (an import waits
    /// for it), or lets go of what was typed in it.
    pub focus_passphrase: bool,
    pub clear_passphrase: bool,
}

/// The filters, and the language they were made in.
type MadeFacets = (&'static str, Arc<Vec<Facet>>);

pub struct Passwords {
    /// Edit ▸ Undo and Redo (`undo.rs`): items as they were. Secrets: gone
    /// when it locks.
    history: olo_kit::undo::History<undo::Change>,
    /// Where the person has been, for Back and Forward (Ben, 2026-11-20:
    /// "navigate forward and back should work in passwords app").
    places: olo_kit::history::History<Place>,
    pub settings: Settings,
    /// Preferences ▸ Security's choices for Passwords (followed live).
    security: PasswordsSecurity,
    store: Store,
    opening: Option<OpenSource>,
    recovery: recovery::Panel,
    cleanup: recovery::Cleanup,
    sync_lost: bool,
    reload_failed: bool,
    pub conn: Conn,
    /// The setup's choices: listed accounts ticked, and one named by hand.
    pub chosen: Vec<String>,
    pub accounts: Accounts,
    /// Naming an account by hand rather than choosing a listed one.
    pub other_account: bool,
    pub vaults: Vec<VaultOverview>,
    /// Which account each synced vault is in.
    pub vault_accounts: HashMap<String, String>,
    pub items: Vec<ItemOverview>,
    pub loading: bool,
    pub details: HashMap<String, Item>,
    /// What search and the filters need of every item (store.rs).
    index: HashMap<String, Searchable>,
    /// The filters, made again when the items change, and in another language.
    facets: Mutex<Option<MadeFacets>>,
    /// The list worked out last (see `visible`), for which items
    /// (`rev`), source and search, and where in each item the search
    /// found what it did (`found_in`).
    #[allow(clippy::type_complexity)]
    listed: Mutex<Option<(u64, Source, String, Arc<Vec<ItemOverview>>, Arc<Vec<Option<String>>>)>>,
    /// Counts changes to the items (and what's known of them).
    pub rev: u64,
    pub missing: HashMap<String, String>,
    pub source: Source,
    pub selected: Option<String>,
    /// All currently selected item IDs (contains `selected` when one item is selected,
    /// or 2+ IDs when multi-selecting in the list).
    pub selected_ids: Vec<String>,
    pub reveal_selection: bool,
    pub search: String,
    revealed: HashSet<String>,
    pub editor: Option<Editor>,
    /// The editor just opened: its title takes the keyboard.
    pub focus_title: bool,
    /// The editor's field to focus when next drawn (one just added).
    pub focus_field: Option<usize>,
    pub lock: Lock,
    questions: Questions,
    clients: Clients,
    screen_locked: bool,
    private_screen: bool,
    receiver: receiver::Receiver,
    /// The main window, while it's open.
    main: Option<WindowHandle<MainView>>,
    generator: Option<WindowHandle<GeneratorView>>,
    /// The New Vault or Vault Info dialog, while it's open.
    vault_info: Option<WindowHandle<vaults::VaultInfo>>,
    /// The Merge Items dialog, while it's open.
    merge_window: Option<WindowHandle<merge_dialog::MergeDialog>>,
    /// The terminal sessions being asked about (an alert showing).
    allow_shown: HashMap<cli::Session, Allowing>,
    pub status: Notice,
    last_use: Instant,
    /// Just unlocked: the list takes the keyboard from the password
    /// field.
    pub unlocked: bool,
    /// Other apps' requests waiting for an unlock or the item list.
    pub waiting: Vec<Incoming>,
    /// `op`'s, waiting for the person to allow their sessions.
    cli_waiting: Vec<(cli::Session, Incoming)>,
    /// `op`'s changes waiting for the person (one asked about at a time
    /// for each session: `writing_shown`).
    cli_writing: Vec<(cli::Session, Incoming)>,
    writing_shown: HashMap<cli::Session, Question>,
    /// The terminal sessions allowed to use `op`.
    grants: cli::Grants,
    /// The programs allowed an item for good (Approve Always), as the
    /// vault keeps them (File ▸ Apps Allowed… shows and takes them back).
    pub allowed: Vec<vault::Allowed>,
    /// The Apps Allowed window, while it's open.
    pub allowed_window: Option<WindowHandle<allowed::AllowedView>>,
    /// Their requests waiting for the person's answer, by the same.
    reference_waiting: Vec<((String, String), Incoming)>,
    asking: HashMap<cli::Session, Question>,
    notifier: Notifier,
    /// Weak SSH keys already warned about in this session (dedup so we warn once per key).
    warned_weak_ssh_keys: HashSet<String>,
    /// Syncing with 1Password: how the last one went.
    pub sync: Option<SyncState>,
    /// When the last sync was asked for, and when the next is due early.
    pub sync_asked: Option<Instant>,
    sync_due: Option<Instant>,
    /// The latest sync's changes, until applied or declined.
    pub review: Option<Review>,
    /// The Sync Problems window and what it lists.
    pub problems: Option<Problems>,
    /// Open the review as soon as the sync asked for has one (the person
    /// asked; automatic syncs only say so in the status line).
    pub show_review: bool,
    /// What the main window's views are to do with their own things.
    pub ui: Ui,
    /// A secret copied here is on the clipboard until then.
    secret_until: Option<Instant>,
    /// Closed with a secret still on the clipboard: running on without
    /// its windows until that has left (`quit`).
    leaving: bool,
    return_to_dormancy: bool,
    /// The sockets this Passwords serves (the keychain, the SSH agent),
    /// let go of as it quits (`Served`).
    served: Vec<Served>,
    /// It serves the SSH agent: closing its window doesn't end it.
    agent: bool,
    proxy: Proxy,
    /// On an agent screen: what's shared with it, followed (the person's
    /// Passwords writes it again as they share more or less).
    _shared: Option<olo_kit::watch::Watch>,
}

/// The app: its state and what it does, the one of it, behind a lock
/// (the app's looper and each window's take it in turn, briefly; nothing
/// that waits is done under it).
static APP: OnceLock<Mutex<Passwords>> = OnceLock::new();

pub fn app() -> MutexGuard<'static, Passwords> {
    APP.get().expect("made as it starts").lock().unwrap_or_else(|e| e.into_inner())
}

/// The app, where nothing holds it just now.
pub fn app_if_free() -> Option<MutexGuard<'static, Passwords>> {
    APP.get()?.try_lock().ok()
}

/// Something is due to be looked at on the app's looper (a timer set for
/// what's next due): asked once until it has been.
static SCHEDULING: AtomicBool = AtomicBool::new(false);

/// What the app's looper is told by the app itself.
enum Tell {
    /// Look at what's next due, and set a timer for it.
    Schedule,
    /// Quit from a dialog goes through the main window's discard check.
    Quit,
    /// A timer came due.
    Tick,
}

/// `s` as a filter value: lower case, words joined by `-`
/// ("secure-note").
fn slug(s: &str) -> String {
    s.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>().join("-")
}

/// Whether `n` names `name` (a section's title, a field's label): as
/// typed, or as its filter value (`credit-card`).
pub fn names(n: &Needle, name: &str) -> bool {
    !name.is_empty() && (n.starts(&slug(name)) || n.in_text(name))
}

fn host(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).or_else(|_| url::Url::parse(&format!("https://{url}"))).ok()?;
    Some(parsed.host_str()?.trim_start_matches("www.").to_string())
}

impl Passwords {
    /// Something the windows show changed: they are told (each says what
    /// it shows again), and what's next due is looked at on the app's
    /// looper.
    pub fn changed(&self) {
        if let Some(w) = &self.main {
            w.messenger().send(MainMsg::Refresh);
        }
        if let Some(w) = self.review.as_ref().and_then(|r| r.window.as_ref()) {
            w.messenger().send(());
        }
        if let Some(w) = self.problems.as_ref().and_then(|p| p.window.as_ref()) {
            w.messenger().send(());
        }
        if let Some(w) = &self.allowed_window {
            w.messenger().send(());
        }
        if let Some(w) = &self.merge_window {
            w.messenger().send(());
        }
        if !SCHEDULING.swap(true, Ordering::AcqRel) {
            self.proxy.send(Tell::Schedule);
        }
    }

    /// The person did something in the main window: the auto-lock is put
    /// off.
    pub fn used(&mut self) {
        self.last_use = Instant::now();
    }

    /// A vault's name, with its account's when there are several.
    pub fn vault_title(&self, id: &str) -> String {
        self.vaults.iter().find(|v| v.id == id).map_or(String::new(), |v| self.vault_name(v))
    }

    pub fn vault_name(&self, v: &VaultOverview) -> String {
        match self.vault_accounts.get(&v.id).and_then(|a| self.settings.accounts.iter().find(|l| &l.id == a)) {
            Some(l) if self.settings.accounts.len() > 1 => format!("{} ({})", v.title, l.label),
            _ => v.title.clone(),
        }
    }

    pub fn overview(&self, id: &str) -> Option<&ItemOverview> {
        self.items.iter().find(|i| i.id == id)
    }

    /// What secret reference `reference` names, as a person reads it:
    /// “the password of “Weather key” in Personal” (its vault and item by
    /// ID or name, as resolving it finds them); the reference itself when
    /// it names nothing here (resolving it then says why).
    pub fn reference_named(&self, reference: &str) -> String {
        let fallback = || olo_kit::tr!("the secret at {}", reference);
        let Ok(r) = onepassword::reference::validate(reference) else { return fallback() };
        let vault = self.vaults.iter().find(|v| v.id == r.vault).or_else(|| self.vaults.iter().find(|v| v.title.eq_ignore_ascii_case(&r.vault)));
        let Some(vault) = vault else { return fallback() };
        let active = |i: &&ItemOverview| i.state == ItemState::Active && i.vault_id == vault.id;
        let item = self.items.iter().filter(active).find(|i| i.id == r.item).or_else(|| self.items.iter().filter(active).find(|i| i.title.eq_ignore_ascii_case(&r.item)));
        let Some(item) = item else { return fallback() };
        format!("the “{}” of “{}” in {}", r.field, item.title, self.vault_name(vault))
    }

    /// The items (or what's known of them) changed: the list and the
    /// filters are worked out again when next wanted.
    fn invalidate(&mut self) {
        self.rev += 1;
        *self.facets.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The list for the current source and search: best matches first
    /// while searching, else by title. (Worked out once for each.)
    pub fn visible(&self) -> Arc<Vec<ItemOverview>> {
        self.listing().0
    }

    /// For each item `visible` lists, where the search found what it
    /// looks for when that's inside it (`found_in`).
    pub fn found(&self) -> Arc<Vec<Option<String>>> {
        self.listing().1
    }

    fn listing(&self) -> (Arc<Vec<ItemOverview>>, Arc<Vec<Option<String>>>) {
        if let Some((rev, source, search, list, found)) = &*self.listed.lock().unwrap_or_else(|e| e.into_inner())
            && *rev == self.rev
            && *source == self.source
            && *search == self.search
        {
            return (list.clone(), found.clone());
        }
        let facets = self.facets_rc();
        let q = Query::parse(&self.search, &search::keys(&facets));
        let mut list: Vec<(u32, &ItemOverview)> = self
            .items
            .iter()
            .filter(|i| match &self.source {
                Source::Archive => i.state == ItemState::Archived,
                _ if i.state == ItemState::Archived => false,
                Source::All => true,
                Source::Vault(v) => &i.vault_id == v,
                Source::Category(c) => i.category == *c,
            })
            .filter(|i| q.matches(|key, n| self.has(i, key, n)))
            .map(|i| {
                let s = self.index.get(&i.id);
                let user = self.username_of(i);
                let hosts: Vec<String> = i.websites.iter().filter_map(|w| host(&w.url)).collect();
                let mut fields: Vec<(&str, u32)> = vec![(i.title.as_str(), 4), (user, 3)];
                fields.extend(hosts.iter().map(|h| (h.as_str(), 3)));
                fields.extend(i.tags.iter().map(|t| (t.as_str(), 2)));
                if let Some(s) = s {
                    fields.push((s.text.as_str(), 1));
                }
                (q.score(&fields), i)
            })
            .collect();
        list.sort_by_cached_key(|(score, i)| (std::cmp::Reverse(*score), i.title.to_lowercase(), i.id.clone()));
        let found: Arc<Vec<Option<String>>> = Arc::new(list.iter().map(|(_, i)| self.found_in(i, &q)).collect());
        let list: Arc<Vec<ItemOverview>> = Arc::new(list.into_iter().map(|(_, i)| i.clone()).collect());
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = Some((self.rev, self.source.clone(), self.search.clone(), list.clone(), found.clone()));
        (list, found)
    }

    /// Where in item `i` query `q` found what it looks for, when that's
    /// in its sections and fields rather than its title, username,
    /// websites or tags: the field with most of it, as "Section › label:
    /// value" (a secret's without its value).
    fn found_in(&self, i: &ItemOverview, q: &Query) -> Option<String> {
        let s = self.index.get(&i.id)?;
        let user = self.username_of(i);
        let outside = |n: &Needle| n.in_text(&i.title) || n.in_text(user) || i.websites.iter().any(|w| n.in_text(&w.url)) || i.tags.iter().any(|t| n.in_text(t));
        let words: Vec<&Needle> = q.words().filter(|n| !outside(n)).collect();
        let (sections, labels) = (q.values("section"), q.values("field"));
        if words.is_empty() && sections.is_empty() && labels.is_empty() {
            return None;
        }
        let asked = |f: &FieldText| (sections.is_empty() || sections.iter().any(|n| names(n, &f.section))) && (labels.is_empty() || labels.iter().any(|n| names(n, &f.label)));
        let has = |f: &FieldText| words.iter().filter(|n| n.in_text(&f.section) || n.in_text(&f.label) || n.in_text(&f.value)).count();
        // The first of those with most of the words.
        let (n, f) = s.fields.iter().filter(|f| asked(f)).map(|f| (has(f), f)).fold(None, |best: Option<(usize, &FieldText)>, (n, f)| match best {
            Some((m, _)) if m >= n => best,
            _ => Some((n, f)),
        })?;
        if n == 0 && !words.is_empty() {
            return None;
        }
        let mut out = if f.section.is_empty() { f.label.clone() } else { format!("{} › {}", f.section, f.label) };
        // Its line that has a word (a long value's), else its first.
        let line = f.value.lines().find(|l| words.iter().any(|n| n.in_text(l))).or_else(|| f.value.lines().next()).unwrap_or_default().trim();
        if !line.is_empty() {
            out = if out.is_empty() { line.to_owned() } else { format!("{out}: {line}") };
        }
        (!out.is_empty()).then_some(out)
    }

    /// An item's username: from the index, else its details.
    pub fn username_of<'a>(&'a self, i: &ItemOverview) -> &'a str {
        match self.index.get(&i.id).map(|s| s.username.as_str()).filter(|u| !u.is_empty()) {
            Some(u) => u,
            None => self.details.get(&i.id).and_then(|d| d.username()).unwrap_or_default(),
        }
    }

    /// Whether item `i` has `n` under filter `key` (none: anywhere).
    fn has(&self, i: &ItemOverview, key: Option<&str>, n: &Needle) -> bool {
        let s = self.index.get(&i.id);
        let sites = || i.websites.iter().any(|w| n.in_text(&w.url));
        match key {
            None => n.in_text(&i.title) || n.in_text(self.username_of(i)) || sites() || i.tags.iter().any(|t| n.in_text(t)) || n.in_text(i.category.label()) || s.is_some_and(|s| n.in_text(&s.text)),
            // (A value still being typed matches by its start.)
            Some("type") => n.starts(&slug(i.category.label())) || n.in_text(i.category.label()),
            Some("vault") => self.vaults.iter().find(|v| v.id == i.vault_id).is_some_and(|v| n.starts(&slug(&v.title)) || n.in_text(&v.title)),
            Some("tag") => i.tags.iter().any(|t| n.starts(t)),
            Some("site") => sites(),
            Some("user") => n.in_text(self.username_of(i)),
            Some("section") => s.is_some_and(|s| s.fields.iter().any(|f| names(n, &f.section))),
            Some("field") => s.is_some_and(|s| s.fields.iter().any(|f| names(n, &f.label))),
            Some("has") => {
                let Some(s) = s else { return false };
                let flags =
                    [("otp", s.otp), ("passkey", s.passkey.is_some()), ("password", s.password), ("website", !i.websites.is_empty()), ("files", s.files), ("reused", s.reused), ("weak", s.weak)];
                flags.iter().any(|(name, on)| *on && n.starts(name))
            }
            Some(_) => false,
        }
    }

    /// The list's filters: typed (`type:`, `vault:`, `tag:`, `site:`,
    /// `user:`, `has:`) and, for tags and what items have, in the bar;
    /// with how many items have each value.
    pub fn facets_rc(&self) -> Arc<Vec<Facet>> {
        use olo_kit::words::tr;
        let language = olo_kit::words::current().code;
        if let Some((made_in, f)) = &*self.facets.lock().unwrap_or_else(|e| e.into_inner())
            && *made_in == language
        {
            return f.clone();
        }
        let active: Vec<&ItemOverview> = self.items.iter().filter(|i| i.state == ItemState::Active).collect();
        let mut types: Vec<(ItemCategory, usize)> = Vec::new();
        let mut tags: std::collections::BTreeMap<String, usize> = Default::default();
        for i in &active {
            match types.iter_mut().find(|(c, _)| *c == i.category) {
                Some((_, n)) => *n += 1,
                None => types.push((i.category, 1)),
            }
            for t in &i.tags {
                *tags.entry(t.clone()).or_default() += 1;
            }
        }
        types.sort_by_key(|(c, _)| tr(c.label()));
        // ("Type" is English in every language: in some catalogs it is typing.)
        let mut ty = Facet::new("type", "Type").multiple().typed_only();
        for (c, n) in types {
            ty = ty.value(slug(c.label()), tr(c.label()), Some(n));
        }
        let mut vault = Facet::new("vault", tr("Vault")).multiple().typed_only();
        for v in &self.vaults {
            let n = active.iter().filter(|i| i.vault_id == v.id).count();
            vault = vault.value(slug(&v.title), self.vault_name(v), Some(n));
        }
        let mut tag = Facet::new("tag", tr("Tag")).multiple();
        for (t, n) in tags {
            tag = tag.value(t.clone(), t, Some(n));
        }
        let count = |f: &dyn Fn(&Searchable) -> bool| Some(active.iter().filter(|i| self.index.get(&i.id).is_some_and(f)).count());
        let has = Facet::new("has", tr("Has"))
            .multiple()
            .value("otp", tr("One-Time Code"), count(&|s| s.otp))
            .value("passkey", tr("Passkey"), count(&|s| s.passkey.is_some()))
            .value("password", tr("Password"), count(&|s| s.password))
            .value("website", tr("Website"), Some(active.iter().filter(|i| !i.websites.is_empty()).count()))
            .value("files", tr("Attachments"), count(&|s| s.files))
            .value("reused", tr("Reused Password"), count(&|s| s.reused))
            .value("weak", tr("Weak Password"), count(&|s| s.weak));
        // Sections and fields by their names, with how many items have each.
        let (mut sections, mut labels): (std::collections::BTreeMap<String, (String, usize)>, std::collections::BTreeMap<String, (String, usize)>) = Default::default();
        for s in active.iter().filter_map(|i| self.index.get(&i.id)) {
            let mut seen: std::collections::HashSet<(bool, String)> = Default::default();
            for f in &s.fields {
                for (field, name, map) in [(false, &f.section, &mut sections), (true, &f.label, &mut labels)] {
                    let key = slug(name);
                    if !key.is_empty() && seen.insert((field, key.clone())) {
                        map.entry(key).or_insert_with(|| (name.clone(), 0)).1 += 1;
                    }
                }
            }
        }
        let mut section = Facet::new("section", tr("Section")).multiple().typed_only();
        for (key, (name, n)) in sections {
            section = section.value(key, name, Some(n));
        }
        let mut field = Facet::new("field", tr("Field")).multiple().typed_only();
        for (key, (name, n)) in labels {
            field = field.value(key, name, Some(n));
        }
        let facets = Arc::new(vec![tag, has, ty, vault, Facet::new("site", tr("Website")).typed_only(), Facet::new("user", tr("Username")).typed_only(), section, field]);
        *self.facets.lock().unwrap_or_else(|e| e.into_inner()) = Some((language, facets.clone()));
        facets
    }

    /// The second line under an item's title: an SSH key's fingerprint
    /// (1Password's way: its hash, without the `SHA256:` every one
    /// starts with), else its username, else its site, else its kind.
    pub fn subtitle(&self, item: &ItemOverview) -> String {
        if let Some(print) = self.fingerprint_of(item) {
            return print.trim_start_matches("SHA256:").to_owned();
        }
        // (One that can't be read says so, as its item does.)
        if self.index.get(&item.id).is_some_and(|s| s.key_unread) {
            return olo_kit::words::tr("can’t be read").to_owned();
        }
        let user = self.username_of(item);
        if !user.is_empty() {
            return user.to_owned();
        }
        if let Some(h) = item.websites.first().and_then(|w| host(&w.url)) {
            return h;
        }
        olo_kit::words::tr(item.category.label()).to_string()
    }

    /// Item `item`'s SSH key's fingerprint, when it has one that reads.
    pub fn fingerprint_of(&self, item: &ItemOverview) -> Option<&str> {
        self.index.get(&item.id).and_then(|s| s.fingerprint.as_deref())
    }

    pub fn select(&mut self, id: Option<String>) {
        let ids: Vec<String> = id.clone().into_iter().collect();
        self.select_many(ids, id);
    }

    pub fn select_many(&mut self, ids: Vec<String>, primary: Option<String>) {
        let mut unique = Vec::with_capacity(ids.len());
        for id in ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        let next_primary = primary.filter(|p| unique.contains(p)).or_else(|| unique.first().cloned());
        if self.editor.as_ref().is_some_and(|e| e.changed()) && (self.selected != next_primary || self.selected_ids != unique) {
            if unique.len() <= 1 {
                self.ask_discard(Then::Select(next_primary));
            } else {
                self.ask_discard(Then::SelectMany(unique, next_primary));
            }
            return;
        }
        if self.selected != next_primary || self.selected_ids != unique {
            self.close_editor();
            self.revealed.clear();
            self.selected = next_primary;
            self.selected_ids = unique;
            self.ui.detail_top = true;
            self.fetch_selected();
            if self.selected_ids.len() <= 1 {
                self.places.visit(self.place());
            }
        }
        self.changed();
    }

    pub fn select_all(&mut self) {
        if self.editor.is_some() || self.lock.locked || self.conn != Conn::Ready {
            return;
        }
        let ids: Vec<String> = self.visible().iter().map(|i| i.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        let primary = self.selected.clone().filter(|s| ids.contains(s)).or_else(|| ids.first().cloned());
        self.select_many(ids, primary);
    }

    /// Overviews of all currently selected items (multi-select or single).
    pub fn selected_overviews(&self) -> Vec<ItemOverview> {
        let ids: Vec<&str> = if self.selected_ids.is_empty() { self.selected.as_deref().into_iter().collect() } else { self.selected_ids.iter().map(String::as_str).collect() };
        ids.into_iter().filter_map(|id| self.overview(id).cloned()).collect()
    }

    fn fetch_selected(&mut self) {
        if let Some(id) = &self.selected
            && let Some(o) = self.overview(id)
            && !self.details.contains_key(id)
        {
            self.store.send(Job::Get { vault: o.vault_id.clone(), item: id.clone() });
        }
    }

    pub fn set_source(&mut self, source: Source) {
        if self.editor.as_ref().is_some_and(|e| e.changed()) {
            self.ask_discard(Then::Source(source));
            return;
        }
        self.close_editor();
        self.source = source;
        self.keep_selection_listed();
        self.places.visit(self.place());
        self.changed();
    }

    /// Where the person is now ([`Place`]).
    fn place(&self) -> Place {
        Place { source: self.source.clone(), search: self.search.clone(), selected: self.selected.clone() }
    }

    /// Back (`by` -1) or Forward (1): where the person was, as it was
    /// (its list, its search, its item), not a visit itself.
    pub fn go(&mut self, by: isize) {
        if self.editor.as_ref().is_some_and(|e| e.changed()) {
            self.ask_discard(Then::Go(by));
            return;
        }
        let Some(p) = self.places.go(by) else { return };
        self.close_editor();
        self.source = p.source;
        if self.search != p.search {
            self.search = p.search;
            self.ui.push_search = true;
        }
        if self.selected != p.selected || self.selected_ids.len() > 1 {
            self.selected = p.selected.clone();
            self.selected_ids = p.selected.into_iter().collect();
            self.revealed.clear();
            self.reveal_selection = true;
            self.ui.detail_top = true;
            self.fetch_selected();
        }
        self.changed();
    }

    pub fn can_go(&self, by: isize) -> bool {
        if by < 0 { self.places.can_back() } else { self.places.can_forward() }
    }

    /// The search (or a filter) changed; `from_bar`: not typed, so the
    /// field is told.
    pub fn set_search(&mut self, text: String, from_bar: bool) {
        if from_bar {
            self.ui.push_search = true;
        }
        if text == self.search {
            return;
        }
        self.search = text;
        self.keep_selection_listed();
        // (The place as it is now, not a new one: Back returns to the
        // search as it was left.)
        self.places.update(self.place());
        self.changed();
    }

    /// Keep the selection if it's still listed, else the first.
    fn keep_selection_listed(&mut self) {
        let visible = self.visible();
        self.selected_ids.retain(|id| visible.iter().any(|i| &i.id == id));
        let keep = self.selected.as_ref().is_some_and(|s| visible.iter().any(|i| &i.id == s));
        if !keep {
            let next = self.selected_ids.first().cloned().or_else(|| visible.first().map(|i| i.id.clone()));
            self.selected = next.clone();
            if self.selected_ids.is_empty() {
                self.selected_ids = next.into_iter().collect();
            }
            self.revealed.clear();
            self.reveal_selection = true;
            self.fetch_selected();
            // (Chosen for the person, not by them: where they are, not
            // somewhere they went.)
            self.places.update(self.place());
        } else if self.selected_ids.is_empty()
            && let Some(s) = self.selected.clone()
        {
            self.selected_ids.push(s);
        }
    }

    /// Whether the person has chosen how to keep their items.
    pub fn set_up(&self) -> bool {
        !self.settings.accounts.is_empty() || self.settings.local_only
    }

    /// Open the store (the setup comes first if it hasn't been done).
    pub fn connect(&mut self) {
        if !self.set_up() {
            self.conn = Conn::Setup;
            self.changed();
            return;
        }
        self.conn = Conn::Connecting;
        if on_screen() || std::env::var_os("OLO_PASSWORDS_KEYFILE").is_some() && !self.lock.locked {
            self.loading = true;
            self.store.connect();
        } else {
            // Coming back from account setup may still leave a store
            // open, even if the last account had no vaults.
            return self.close_store(false);
        }
        self.changed();
    }

    /// Sync with 1Password now, if there's an account and the store is open.
    pub fn sync_now(&mut self) {
        if self.settings.accounts.is_empty() {
            return;
        }
        let accounts = self.settings.accounts.iter().map(|l| (l.id.clone(), l.label.clone())).collect();
        if self.lock.locked || self.conn != Conn::Ready || self.sync == Some(SyncState::Running) {
            return;
        }
        self.sync_asked = Some(Instant::now());
        self.sync_due = None;
        self.store.send(Job::Sync { accounts });
    }

    /// Sync now because the person asked: its changes open for review.
    pub fn sync_and_review(&mut self) {
        if self.review.as_ref().is_some_and(|r| r.window.is_some()) {
            return self.open_review();
        }
        self.show_review = true;
        self.sync_now();
        self.changed();
    }

    /// Show the waiting changes.
    pub fn open_review(&mut self) {
        let Some(review) = &mut self.review else { return };
        if let Some(w) = review.window.as_ref().filter(|w| w.is_open()) {
            olo_kit::raise(Some(w));
            return;
        }
        let options = WindowOptions::new("Review Sync", 560.0, 440.0).min_size(420.0, 300.0).floating();
        review.window = Some(olo_kit::open_window(options, ReviewView::new));
    }

    /// The Review Sync window was closed from its tab: as Cancel.
    pub fn review_closed(&mut self) {
        if let Some(r) = &mut self.review
            && r.window.take().is_some()
        {
            self.store.send(Job::Decline);
            self.review = None;
            self.changed();
        }
    }

    /// The review is over (applied, declined, or overtaken).
    pub fn end_review(&mut self) {
        if let Some(w) = self.review.take().and_then(|r| r.window) {
            w.messenger().send(());
            w.close();
        }
        self.changed();
    }

    /// Ask, then erase everything kept here (nothing in 1Password).
    fn confirm_reset(&mut self) {
        self.alert("Reset Passwords", "warning", RESET.to_owned(), &["Cancel", "Erase and Start Again"], |a, choice| {
            if choice == Some(1) {
                a.retire_questions();
                a.end_review();
                a.sync = None;
                a.show_review = false;
                a.store.reset();
            }
        });
    }

    /// Handle the answer with the app locked so a lock or reset cannot
    /// intervene between checking the question and acting on it.
    fn alert(&mut self, title: &'static str, icon: &'static str, message: String, buttons: &'static [&'static str], on_choose: impl Fn(&mut Passwords, Option<usize>) + Send + Sync + 'static) {
        let question = self.questions.begin();
        let window = open_app_alert(title, icon, &message, buttons, move |choice| {
            let mut a = app();
            if a.questions.finish(question) {
                on_choose(&mut a, choice);
            }
        });
        self.questions.watch(question, window);
    }

    /// The store was erased: back to the start.
    fn after_reset(&mut self) {
        self.retire_questions();
        self.history.clear();
        self.allowed.clear();
        self.index.clear();
        self.end_review();
        self.close_editor();
        self.vaults.clear();
        self.items.clear();
        self.details.clear();
        self.missing.clear();
        self.revealed.clear();
        self.selected = None;
        self.selected_ids.clear();
        if let Some(w) = self.merge_window.take() {
            w.close();
        }
        self.source = Source::All;
        self.settings.accounts.clear();
        self.settings.local_only = false;
        self.save_settings();
        self.sync = None;
        self.sync_due = None;
        self.sync_asked = None;
        self.ui.clear_account = true;
        self.chosen.clear();
        self.accounts = Accounts::Unknown;
        self.conn = Conn::Setup;
        self.lock.cached = false;
        self.cleanup = recovery::Cleanup::Done;
        self.sync_lost = false;
        self.invalidate();
        self.reload_failed = false;
        self.flash("Passwords was reset");
    }

    /// Keep items only here from now on (no syncing).
    pub fn keep_local(&mut self) {
        self.settings.accounts.clear();
        self.settings.local_only = true;
        self.sync = None;
        self.save_settings();
        self.connect();
    }

    /// Back to choosing the accounts (listing the app's afresh).
    pub fn change_account(&mut self) {
        self.chosen = self.settings.accounts.iter().map(|l| l.id.clone()).collect();
        self.ui.clear_account = true;
        self.other_account = false;
        self.accounts = Accounts::Unknown;
        self.conn = Conn::Setup;
        self.changed();
    }

    /// The setup's Sync: the accounts ticked and any named by hand.
    pub fn sync_chosen(&mut self, typed: &str) {
        let listed = view::listed_accounts(self);
        let mut chosen: Vec<Linked> = listed.iter().filter(|a| self.chosen.iter().any(|c| view::same(a, c))).map(|a| Linked { id: view::linked_id(self, a), label: a.name.clone() }).collect();
        let typed = typed.trim().to_string();
        if (listed.is_empty() || self.other_account) && !typed.is_empty() && !chosen.iter().any(|c| c.id == typed) {
            chosen.push(Linked { id: typed.clone(), label: typed });
        }
        if chosen.is_empty() && !self.set_up() {
            return;
        }
        self.choose_accounts(chosen);
    }

    /// The setup's choice: sync with `chosen` (the accounts kept keep
    /// their order, so the first stays first). Dropping any asks first.
    pub fn choose_accounts(&mut self, chosen: Vec<Linked>) {
        let mut keep: Vec<Linked> = self.settings.accounts.iter().filter(|l| chosen.iter().any(|c| c.id == l.id)).cloned().collect();
        keep.extend(chosen.into_iter().filter(|c| !self.settings.accounts.iter().any(|l| l.id == c.id)));
        let removed: Vec<Linked> = self.settings.accounts.iter().filter(|l| !keep.iter().any(|k| k.id == l.id)).cloned().collect();
        if removed.is_empty() {
            return self.link_accounts(Vec::new(), keep);
        }
        let message = remove_message(&removed);
        let what = Mutex::new(Some((removed, keep)));
        self.alert("Remove Account", "warning", message, &["Cancel", "Remove"], move |a, choice| {
            if choice == Some(1)
                && let Some((removed, keep)) = what.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                a.link_accounts(removed, keep);
            }
        });
    }

    fn link_accounts(&mut self, removed: Vec<Linked>, keep: Vec<Linked>) {
        for l in &removed {
            self.store.send(Job::RemoveAccount { account: l.id.clone() });
        }
        let first = self.settings.accounts.is_empty() && !self.settings.local_only;
        self.settings.accounts = keep;
        self.settings.local_only = self.settings.accounts.is_empty();
        self.save_settings();
        self.sync = None;
        // Sync at once, and its changes open for review.
        self.show_review = true;
        self.sync_asked = None;
        if first || self.vaults.is_empty() {
            self.connect();
        } else {
            self.conn = Conn::Ready;
            self.sync_now();
            self.changed();
        }
    }

    /// Read the 1Password app's accounts off the UI thread.
    pub fn find_accounts(&mut self) {
        self.accounts = Accounts::Finding;
        let proxy = self.questions.replies(&self.proxy);
        std::thread::spawn(move || proxy.send(Accounts::Found(onepassword::accounts::local())));
    }

    /// The accounts as the person knows them: "Family", "Family and
    /// Work", "Family, Work and Club".
    pub fn account_label(&self) -> String {
        let names: Vec<&str> = self.settings.accounts.iter().map(|l| l.label.as_str()).collect();
        match names.as_slice() {
            [] => String::new(),
            [one] => one.to_string(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        }
    }

    /// Says `text` in the status line for a few seconds.
    fn flash(&mut self, text: impl Into<String>) {
        self.status.say(text.into(), STATUS_FOR);
    }

    fn save_settings(&self) {
        // (A screen's Passwords keeps nothing of its own: these are the
        // person's.)
        if on_screen() {
            return;
        }
        olo_kit::store::save(settings_path(), &self.settings);
    }

    /// Another app asks (Chrome's extension for a page's logins, the
    /// palette, op).
    fn keychain(&mut self, incoming: Incoming) {
        self.checked_request(incoming, None);
    }

    fn checked_request(&mut self, incoming: Incoming, decision: Option<bool>) {
        if incoming.gone() {
            return;
        }
        if self.screen_locked && !on_screen() {
            return incoming.reply(Response::Locked);
        }
        // What's shared with agent screens is the person's to choose, from
        // their own display: never an agent's on a screen (which could
        // share itself more), nor a screen's Passwords' to say.
        if matches!(incoming.request, Request::Shares | Request::SetShares { .. }) && (olo_keychain::shared::this_screen().is_some() || olo_keychain::shared::on_a_screen(incoming.pid)) {
            let message = "What’s shared with agent screens is chosen in Agent Screens on your own display.".into();
            return incoming.reply(Response::Error { message });
        }
        if let Request::Cli { query } = &incoming.request {
            if !self.security.op_cli {
                let message = "Olo’s op is turned off (Preferences ▸ Security).".into();
                return incoming.reply(Response::Error { message });
            }
            // A category's template (`op item template`) holds nothing of
            // the person's: no permission, nor unlocking.
            if let olo_keychain::CliQuery::Template { category } = query {
                let json = match category {
                    Some(c) => cli_write::category_named(c).map(cli_write::template),
                    None => Ok(cli_write::templates()),
                };
                return incoming.reply(match json {
                    Ok(json) => Response::Cli { json },
                    Err(message) => Response::Error { message },
                });
            }
            // Which accounts there are needs no permission (or unlocking).
            if matches!(query, olo_keychain::CliQuery::Accounts) {
                let linked = self.settings.accounts.clone();
                std::thread::spawn(move || incoming.reply(Response::Cli { json: cli_accounts(&linked) }));
                return;
            }
        }
        if matches!(incoming.request, Request::SshKeys | Request::SshSign { .. } | Request::SshKeysFor { .. } | Request::SshSignFor { .. }) && !self.security.ssh_agent {
            let message = "Passwords isn’t the SSH agent (Preferences ▸ Security).".into();
            return incoming.reply(Response::Error { message });
        }
        // A host's request is Rex's or Armada's to carry and nobody
        // else's ([`host_carrier`]).
        if matches!(incoming.request, Request::SshKeysFor { .. } | Request::SshSignFor { .. }) && host_carrier(incoming.exe.as_deref()).is_none() {
            return incoming.reply(Response::Error { message: "only Olo Rex Client and Olo Agent Armada ask for a host".into() });
        }
        if !self.set_up() {
            return incoming.reply(Response::NotSetUp);
        }
        let waits = !matches!(
            incoming.request,
            Request::BackgroundSecrets { .. }
                | Request::BackgroundReference { .. }
                | Request::OtpScan { .. }
                | Request::Logins { .. }
                | Request::Code { .. }
                | Request::Cards { .. }
                | Request::Check { .. }
                | Request::Search { .. }
                | Request::Passkeys { .. }
        );
        if self.lock.locked {
            if !waits {
                return incoming.reply(Response::Locked);
            }
            // The caller waits until the worker has opened the vault.
            self.waiting.push(incoming);
            if !self.lock.opening {
                self.open_main();
            }
            self.changed();
            return;
        }
        if let Conn::Failed(message) = &self.conn {
            return incoming.reply(Response::Error { message: message.clone() });
        }
        if self.loading || self.conn == Conn::Connecting {
            self.waiting.push(incoming);
            return;
        }
        let checked = matches!(incoming.request, Request::SshSign { .. } | Request::SshSignFor { .. } | Request::Cli { .. } | Request::Reference { .. } | Request::BackgroundReference { .. });
        let incoming = if checked && decision.is_none() && !on_screen() {
            let Some(caller) = self.ask_server(incoming) else { return };
            caller
        } else {
            incoming
        };
        let automatic = decision == Some(true);
        // The items the request may concern, by their websites.
        let fits: Box<dyn Fn(&onepassword::Website) -> bool> = match &incoming.request {
            Request::Unlock => return incoming.reply(Response::Unlocked),
            // An Olo program's own secrets: the items with that title.
            Request::KeepSecret { title, .. } | Request::Secrets { title } | Request::BackgroundSecrets { title } => {
                let title = title.clone();
                let candidates = self.items.iter().filter(|i| i.state == ItemState::Active && i.title == title).map(|i| (i.vault_id.clone(), i.id.clone())).collect();
                let Some(vault) = self.new_item_vault() else {
                    return incoming.reply(Response::Error { message: "There’s no vault to keep it in.".into() });
                };
                return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates, vault });
            }
            // A secret by its reference, for the Olo program asking
            // (Weather's key): once the person allows that program it.
            Request::Reference { reference, .. } | Request::BackgroundReference { reference } => {
                let Some(program) = std::fs::read_link(format!("/proc/{}/exe", incoming.pid)).ok().map(|p| p.to_string_lossy().into_owned()) else {
                    return incoming.reply(Response::Error { message: "the program went away".into() });
                };
                let asked = (program, reference.clone());
                // (On a screen: what it was given is the agents' there.)
                if automatic {
                    let caller = olos_own(incoming.pid).unwrap_or(&incoming.from);
                    auto_approved(&self.notifier, olo_kit::tr!("“{}” can use the requested item.", caller));
                }
                if automatic || on_screen() || self.allowed.iter().any(|a| (&a.program, &a.reference) == (&asked.0, &asked.1)) {
                    return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates: Vec::new(), vault: String::new() });
                }
                let Request::Reference { purpose, .. } = &incoming.request else { return incoming.reply(Response::Declined) };
                let shown = self.reference_waiting.iter().any(|(a, _)| *a == asked);
                let message = reference_message(&asked.0, &self.reference_named(&asked.1), purpose);
                self.reference_waiting.push((asked.clone(), incoming));
                if !shown {
                    // (Return: Approve Always; Escape: Deny.)
                    self.alert("Passwords", "warning", message, &["Deny", "Approve Once", "Approve Always"], move |a, choice| {
                        let answer = match choice {
                            Some(2) => Grant::Always,
                            Some(1) => Grant::Once,
                            _ => Grant::No,
                        };
                        a.answer_reference(&asked, answer)
                    });
                }
                return;
            }
            Request::Shares | Request::SetShares { .. } | Request::SshKeys | Request::SshKeysFor { .. } => {
                return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates: Vec::new(), vault: String::new() });
            }
            // A signature for a program on a host, carried here by Rex:
            // once the person has allowed that host, as a terminal
            // session of this computer is allowed (asked by the host's
            // name and address; for 10 minutes after its last request,
            // 12 hours at most, until Passwords locks; without asking
            // while the tray says so).
            Request::SshSignFor { origin, .. } => {
                let session = cli::Session::of_host(&origin.address);
                if automatic {
                    let Some(app) = host_carrier(incoming.exe.as_deref()) else { return incoming.reply(Response::Declined) };
                    auto_approved(&self.notifier, olo_kit::tr!("“{}” can sign in with your SSH keys.", app));
                } else if !self.grants.check(session) {
                    self.cli_waiting.push((session, incoming));
                    self.ask_approval(session);
                    return;
                }
                return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates: Vec::new(), vault: String::new() });
            }
            // A signature with an SSH key: once the asking program's
            // terminal session is allowed, as `op` is (one grant for both).
            Request::SshSign { .. } => {
                let Some(session) = cli::session_of(incoming.pid) else {
                    return incoming.reply(Response::Error { message: "the program went away".into() });
                };
                // (One of Olo's own apps, signing in to a host by
                // itself: one leave for them all, asked by its name.)
                let own = olos_own(incoming.pid);
                let session = if own.is_some() { cli::Session::of_olo() } else { session };
                if automatic {
                    auto_approved(&self.notifier, olo_kit::tr!("“{}” can sign in with your SSH keys.", own.unwrap_or(&incoming.from)));
                } else if !on_screen() && !self.grants.check(session) {
                    self.cli_waiting.push((session, incoming));
                    self.ask_approval(session);
                    return;
                }
                return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates: Vec::new(), vault: String::new() });
            }
            Request::Cli { query } => {
                let Some(session) = cli::session_of(incoming.pid) else {
                    return incoming.reply(Response::Error { message: "op went away".into() });
                };
                // A change: asked about on its own (each, or Allow Until
                // Locked), never taken from a session allowed to read; not
                // on an agent's screen, whose store is a copy.
                if query.writes() {
                    if on_screen() {
                        return incoming.reply(Response::Error { message: "op can’t change Passwords on an agent screen: its items are a copy of the person’s.".into() });
                    }
                    let removes = matches!(query, olo_keychain::CliQuery::Delete { .. });
                    if !automatic && !removes && self.grants.check_writes(session) {
                        return self.store.send(Job::Cli { incoming: Box::new(incoming) });
                    }
                    if automatic {
                        tracing::info!("op's change allowed without asking");
                        auto_approved(&self.notifier, olo_kit::words::tr("op can change your passwords.").into());
                        return self.store.send(Job::Cli { incoming: Box::new(incoming) });
                    }
                    self.cli_writing.push((session, incoming));
                    self.ask_write(session);
                    return;
                }
                // (On a screen: what it was given is the agents' there.)
                if automatic {
                    auto_approved(&self.notifier, olo_kit::words::tr("op can use your passwords.").into());
                } else if !on_screen() && !self.grants.check(session) {
                    self.cli_waiting.push((session, incoming));
                    self.ask_approval(session);
                    return;
                }
                if matches!(query, olo_keychain::CliQuery::Signin) {
                    return incoming.reply(Response::Cli { json: serde_json::json!({}) });
                }
                self.store.send(Job::Cli { incoming: Box::new(incoming) });
                return;
            }
            Request::Search { query } => {
                let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
                let mut items: Vec<olo_keychain::Found> = self
                    .items
                    .iter()
                    .filter(|i| i.state == ItemState::Active)
                    .filter(|i| {
                        !words.is_empty()
                            && words
                                .iter()
                                .all(|w| i.title.to_lowercase().contains(w) || i.websites.iter().any(|s| s.url.to_lowercase().contains(w)) || i.tags.iter().any(|t| t.to_lowercase().contains(w)))
                    })
                    .map(|i| olo_keychain::Found { vault: i.vault_id.clone(), id: i.id.clone(), title: i.title.clone(), subtitle: self.subtitle(i) })
                    .collect();
                items.sort_by_cached_key(|f| (f.title.to_lowercase(), f.id.clone()));
                items.truncate(50);
                return incoming.reply(Response::Items { items });
            }
            Request::Show { id, .. } => {
                let id = id.clone();
                if self.overview(&id).is_some() {
                    self.set_source(Source::All);
                    self.set_search(String::new(), true);
                    self.select(Some(id));
                    self.reveal_selection = true;
                }
                self.open_main();
                self.changed();
                return incoming.reply(Response::Shown);
            }
            // Credit cards: every one for the menu (not kept for sites);
            // only a card, and the one chosen, to fill.
            Request::Cards { .. } | Request::FillCard { .. } => {
                let chosen = match &incoming.request {
                    Request::FillCard { vault, id, .. } => Some((vault.clone(), id.clone())),
                    _ => None,
                };
                let candidates = self
                    .items
                    .iter()
                    .filter(|i| i.state == ItemState::Active && i.category == ItemCategory::CreditCard)
                    .map(|i| (i.vault_id.clone(), i.id.clone()))
                    .filter(|c| chosen.as_ref().is_none_or(|w| w == c))
                    .collect();
                return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates, vault: String::new() });
            }
            // A page's picture that may show a one-time code to set up:
            // read by the store's thread (a tab's worth of pixels), with
            // the site's logins it could go in; the question follows
            // (`Reply::OtpFound`), if it shows one no login has.
            Request::OtpScan { url, .. } => {
                if on_screen() {
                    return incoming.reply(Response::Error { message: SHARED_ONLY.into() });
                }
                let url = url.clone();
                let candidates = self
                    .items
                    .iter()
                    .filter(|i| i.state == ItemState::Active && i.category == ItemCategory::Login && i.websites.iter().any(|w| store::fits(w, &url)))
                    .map(|i| (i.vault_id.clone(), i.id.clone()))
                    .collect();
                return self.store.send(Job::OtpRead { incoming: Box::new(incoming), candidates });
            }
            Request::Logins { url } | Request::Fill { url, .. } | Request::Code { url, .. } | Request::Check { url, .. } | Request::Save { url, .. } => {
                let url = url.clone();
                Box::new(move |w| store::fits(w, &url))
            }
            Request::Passkeys { url, rp_id, allow } => {
                let passkeys = if olo_keychain::rp_id_fits(rp_id, url) { self.passkeys_for(rp_id, allow) } else { Vec::new() };
                return incoming.reply(Response::Passkeys { passkeys });
            }
            Request::PasskeySign { url, rp_id, allow, chosen, .. } => {
                if !olo_keychain::rp_id_fits(rp_id, url) {
                    let message = format!("This page can’t use passkeys for {rp_id}.");
                    return incoming.reply(Response::Error { message });
                }
                let found = self.passkeys_for(rp_id, allow);
                if found.is_empty() {
                    return incoming.reply(Response::NoPasskey);
                }
                // Picked in Chrome's menu already: signed with at once.
                if let Some(c) = chosen.clone().filter(|(v, id)| found.iter().any(|p| &p.vault == v && &p.id == id)) {
                    return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates: vec![c], vault: String::new() });
                }
                // On an agent's screen, what's here was given to the
                // screen's agents (the person chose it, in Agent Screens),
                // a passkey with it: the one for the site is used without
                // asking, and the store writes the use in the screen's
                // history (Ben, 2026-11-16: "they should NOT require a tap
                // / user approval to use the passkey, it should be
                // approved automatically but logged in the agent
                // history"). Several for the site: which is the agent's
                // to say, in the question on its own screen.
                if let Some(only) = unasked(on_screen(), &found) {
                    return self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates: vec![only], vault: String::new() });
                }
                let rp = rp_id.clone();
                let label = |p: &olo_keychain::Passkey| if p.user_name.is_empty() { p.title.clone() } else { p.user_name.clone() };
                let message = match found.as_slice() {
                    [one] => olo_kit::tr!("Sign in to {} as “{}” with your passkey?", rp, label(one)),
                    _ => olo_kit::tr!("Sign in to {} with which passkey?", rp),
                };
                let choices = found.iter().map(|p| ((p.vault.clone(), p.id.clone()), label(p))).collect();
                return self.ask_passkey(incoming, message, choices, Vec::new());
            }
            Request::PasskeyCreate { url, rp_id, user_name, exclude, .. } => {
                if !olo_keychain::rp_id_fits(rp_id, url) {
                    let message = format!("This page can’t make passkeys for {rp_id}.");
                    return incoming.reply(Response::Error { message });
                }
                if !exclude.is_empty() && !self.passkeys_for(rp_id, exclude).is_empty() {
                    return incoming.reply(Response::PasskeyExists);
                }
                // The logins it may join: the site's, and any with a
                // passkey for it.
                let near: Vec<&ItemOverview> = self
                    .items
                    .iter()
                    .filter(|i| i.state == ItemState::Active)
                    .filter(|i| i.websites.iter().any(|w| passkey::near(&w.url, rp_id)) || self.index.get(&i.id).and_then(|s| s.passkey.as_ref()).is_some_and(|p| p.rp_id.eq_ignore_ascii_case(rp_id)))
                    .collect();
                let joins = near.iter().find(|i| self.username_of(i).eq_ignore_ascii_case(user_name) && !user_name.is_empty());
                // (Each a whole sentence: an English " for “name”" put in a
                // translated one was English in every language.)
                let message = match (joins, user_name.is_empty()) {
                    (Some(i), false) => olo_kit::tr!("Save a passkey for “{}” on {} in Passwords? It goes with your login “{}”.", user_name, rp_id, i.title),
                    (Some(i), true) => olo_kit::tr!("Save a passkey on {} in Passwords? It goes with your login “{}”.", rp_id, i.title),
                    (None, false) => olo_kit::tr!("Save a passkey for “{}” on {} in Passwords?", user_name, rp_id),
                    (None, true) => olo_kit::tr!("Save a passkey on {} in Passwords?", rp_id),
                };
                let candidates = near.iter().map(|i| (i.vault_id.clone(), i.id.clone())).collect();
                return self.ask_passkey(incoming, message, Vec::new(), candidates);
            }
        };
        let candidates: Vec<(String, String)> = self.items.iter().filter(|i| i.state == ItemState::Active && i.websites.iter().any(&fits)).map(|i| (i.vault_id.clone(), i.id.clone())).collect();
        let Some(vault) = self.new_item_vault() else {
            return incoming.reply(Response::Error { message: "There’s no vault to save in.".into() });
        };
        self.store.send(Job::Keychain { incoming: Box::new(incoming), candidates, vault });
    }

    /// Where a login made for another app goes.
    fn new_item_vault(&self) -> Option<String> {
        self.vaults.iter().find(|v| matches!(v.title.as_str(), "Personal" | "Private" | "Employee")).or(self.vaults.first()).map(|v| v.id.clone())
    }

    /// The passkeys kept for `rp_id` (those in `allow`, if any), by user.
    fn passkeys_for(&self, rp_id: &str, allow: &[String]) -> Vec<olo_keychain::Passkey> {
        let mut found: Vec<olo_keychain::Passkey> = self
            .items
            .iter()
            .filter(|i| i.state == ItemState::Active)
            .filter_map(|i| {
                let p = self.index.get(&i.id)?.passkey.as_ref()?;
                let fits = p.rp_id.eq_ignore_ascii_case(rp_id) && (allow.is_empty() || allow.contains(&p.credential_id));
                fits.then(|| olo_keychain::Passkey { vault: i.vault_id.clone(), id: i.id.clone(), title: i.title.clone(), user_name: p.user_name.clone(), credential_id: p.credential_id.clone() })
            })
            .collect();
        found.sort_by_cached_key(|p| (p.user_name.to_lowercase(), p.title.to_lowercase()));
        found
    }

    /// A page shows a one-time code to set up (its QR code, read from the
    /// page's picture) that no login for the site has: asked, in an alert
    /// in front, whether to keep it, and in which login when the code
    /// doesn't say (`qr::joins`): added, in place of the one a login has,
    /// or in a new login when there's none for the site.
    fn ask_otp(&mut self, incoming: Box<Incoming>, uri: String, logins: Vec<store::OtpLogin>) {
        let Request::OtpScan { url, .. } = &incoming.request else { return };
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| olo_kit::words::tr("this site").into());
        let account = Totp::parse(&uri).ok().and_then(|t| t.account.clone());
        let named = |l: &store::OtpLogin| if l.username.is_empty() { format!("“{}”", l.title) } else { format!("“{}” ({})", l.title, l.username) };
        let known: Vec<(String, bool)> = logins.iter().map(|l| (l.username.clone(), l.has)).collect();
        let (message, done, choices) = match (qr::joins(account.as_deref(), &known), logins.as_slice()) {
            (_, []) => (olo_kit::tr!("Save a login for {} with the one-time code this page shows?", host), "Save Login", Vec::new()),
            (Some(i), _) if logins[i].has => (olo_kit::tr!("Replace the one-time code of your login {} with the one this page shows?", named(&logins[i])), "Replace", vec![logins[i].clone()]),
            (Some(i), _) => (olo_kit::tr!("Add the one-time code this page shows to your login {}?", named(&logins[i])), "Add", vec![logins[i].clone()]),
            (None, _) => (olo_kit::tr!("This page shows a one-time code for {}. Add it to which login?", host), "Add", logins.clone()),
        };
        let question = self.questions.begin();
        let window = OtpAsk::open(question, incoming, message, done, choices, uri);
        self.questions.watch(question, window);
    }

    /// The person answered the one-time code's alert: `chosen` of
    /// `choices` (none: a new login), or not (closed, Cancel, or the page
    /// went).
    fn answer_otp(&mut self, incoming: Box<Incoming>, choices: Vec<store::OtpLogin>, chosen: usize, uri: String, add: bool) {
        if !add {
            return incoming.reply(Response::Declined);
        }
        let item = choices.get(chosen).map(|l| (l.vault.clone(), l.id.clone()));
        let vault = self.new_item_vault().unwrap_or_default();
        if item.is_none() && vault.is_empty() {
            return incoming.reply(Response::Error { message: "There’s no vault to save in.".into() });
        }
        self.store.send(Job::OtpSave { incoming, item, vault, uri });
    }

    /// Ask the person about a page's passkey, in an alert in front: to
    /// sign in with one of `choices`, or (with none) to save a new one.
    fn ask_passkey(&mut self, incoming: Incoming, message: String, choices: Vec<((String, String), String)>, candidates: Vec<(String, String)>) {
        let question = self.questions.begin();
        let window = PasskeyAsk::open(question, incoming, message, choices, candidates);
        self.questions.watch(question, window);
    }

    /// The person answered a passkey alert with button `choice` (None:
    /// closed, or the page gave up).
    fn answer_passkey(&mut self, incoming: Box<Incoming>, choices: Vec<((String, String), String)>, chosen: usize, candidates: Vec<(String, String)>, choice: Option<usize>) {
        match choice {
            Some(0) => incoming.reply(Response::OtherDevice),
            Some(2) => {
                let candidates = if choices.is_empty() { candidates } else { choices.into_iter().nth(chosen).map(|(c, _)| c).into_iter().collect() };
                let vault = self.new_item_vault().unwrap_or_default();
                self.store.send(Job::Keychain { incoming, candidates, vault });
            }
            _ => incoming.reply(Response::Declined),
        }
    }

    /// A button and a sensor can both answer. Only the first reply to
    /// the open question counts, and only while the caller still waits.
    fn answer_cli(&mut self, session: cli::Session, question: Question, allow: bool, how: Option<&str>) {
        if self.allow_shown.get(&session).is_none_or(|a| a.question != question) {
            return;
        }
        let asked = self.allow_shown.remove(&session).unwrap();
        asked.window.close();
        if self.cli_waiting.iter().find(|(s, _)| *s == session).is_none_or(|(_, i)| i.gone()) {
            self.cli_waiting.retain(|(s, i)| *s != session || !i.gone());
            if self.cli_waiting.iter().any(|(s, _)| *s == session) {
                self.ask_approval(session);
            }
            return;
        }
        if let Some(how) = how {
            tracing::info!(command = asked.command, how, "op allowed");
            let what = if asked.ssh { "sign in with your SSH keys" } else { "use your passwords" };
            quietly(&self.notifier, &olo_kit::tr!("Allowed with {}", how), format!("“{}” can {what}.", asked.command));
        }
        self.finish_cli(session, allow);
    }

    fn finish_cli(&mut self, session: cli::Session, allow: bool) {
        if allow {
            self.grants.allow(session);
        }
        let (theirs, rest) = std::mem::take(&mut self.cli_waiting).into_iter().partition::<Vec<_>, _>(|(s, _)| *s == session);
        self.cli_waiting = rest;
        for (_, incoming) in theirs {
            if allow {
                self.keychain(incoming);
            } else {
                incoming.reply(Response::Error { message: "Passwords: not allowed".into() });
            }
        }
    }

    /// The next change `session`'s `op` asks for, put to the person (one
    /// at a time). The question is the change ("Allow op to add “GitHub”
    /// to Personal?"); under it what else changes, who asked and where
    /// (the command's name, not its line: its assignments are the values
    /// being set, a password among them), and what Allow This Terminal
    /// covers. A deletion is asked on its own each time, its default
    /// Deny (Return and Escape both), Delete the button that does it, and
    /// never covered by Allow This Terminal. (Opus's and Astra's looks,
    /// 2026-11-24: the default deleted; the question named the command.)
    fn ask_write(&mut self, session: cli::Session) {
        if self.writing_shown.contains_key(&session) {
            return;
        }
        self.cli_writing.retain(|(s, i)| *s != session || !i.gone());
        let Some((_, incoming)) = self.cli_writing.iter().find(|(s, _)| *s == session) else { return };
        let Request::Cli { query } = &incoming.request else { return };
        let asked = self.asked_change(query);
        let host = self.cli_waiting_host(incoming);
        let who = host.clone().unwrap_or_else(|| "op".to_owned());
        let mut message = asked.question(&who);
        let details = asked.details();
        if !details.is_empty() {
            message.push_str("\n\n");
            message.push_str(&details);
        }
        message.push_str("\n\n");
        message.push_str(&match (host, cli::asker(incoming.pid)) {
            (Some(h), _) => olo_kit::tr!("Asked by “{}”.", h),
            (None, a) => {
                let command = command_name(&a.command);
                let place = |d: &str| if d == "~" { olo_kit::words::tr("your home folder").to_owned() } else { d.to_owned() };
                match (&a.parent, &a.cwd) {
                    (Some(p), Some(d)) => olo_kit::tr!("Asked by “{}” from {} in {}.", command, p, place(d)),
                    (Some(p), None) => olo_kit::tr!("Asked by “{}” from {}.", command, p),
                    _ => olo_kit::tr!("Asked by “{}”.", command),
                }
            }
        });
        let question = self.questions.begin();
        self.writing_shown.insert(session, question);
        let window = if asked.removes() {
            let button = if asked.kind == ChangeKind::Archive { "Archive" } else { "Delete" };
            olo_kit::widgets::open_app_alert_escaping("Passwords", "stop", &message, &[button, "Deny"], 1, move |choice| {
                app().answer_write(question, session, if choice == Some(0) { WriteAnswer::Once } else { WriteAnswer::Deny })
            })
        } else {
            message.push_str("\n\n");
            message.push_str(olo_kit::words::tr("Allow This Terminal lets it add and change items without asking until Passwords locks."));
            open_app_alert("Passwords", "warning", &message, &["Deny", "Allow This Terminal", "Allow Once"], move |choice| {
                app().answer_write(
                    question,
                    session,
                    match choice {
                        Some(1) => WriteAnswer::Terminal,
                        Some(2) => WriteAnswer::Once,
                        _ => WriteAnswer::Deny,
                    },
                )
            })
        };
        self.questions.watch(question, window);
    }

    /// What a change `op` asks for is, as the person is told it: its kind,
    /// the item (its title), its vault's name, and what else changes.
    fn asked_change(&self, query: &olo_keychain::CliQuery) -> AskedChange {
        use olo_keychain::CliQuery;
        let vault_of = |key: &Option<String>| key.as_ref().and_then(|k| self.vaults.iter().find(|v| v.id == *k || v.title.eq_ignore_ascii_case(k)));
        let named = |key: &Option<String>| match (key, vault_of(key)) {
            (_, Some(v)) => v.title.clone(),
            (Some(k), None) => k.clone(),
            (None, None) => vault::Vault::default_vault(&self.vaults).map_or_else(String::new, |v| v.title.clone()),
        };
        // (The item by its id or name, in its vault if one is named: its
        // title and its vault's name.)
        let item = |vault: &Option<String>, key: &str| -> (String, String) {
            let in_vault = vault_of(vault).map(|v| v.id.clone());
            let found = self.items.iter().filter(|i| in_vault.as_ref().is_none_or(|v| &i.vault_id == v)).find(|i| i.id == key || i.title.eq_ignore_ascii_case(key));
            match found {
                Some(i) => (i.title.clone(), self.vaults.iter().find(|v| v.id == i.vault_id).map_or_else(String::new, |v| v.title.clone())),
                None => (key.to_owned(), named(vault)),
            }
        };
        let empty = AskedChange { kind: ChangeKind::Add, title: None, vault: String::new(), to: String::new(), renamed: None, fields: Vec::new() };
        match query {
            CliQuery::Create { vault, change, .. } => {
                let title = change.title.clone().or_else(|| change.template.as_ref().and_then(|t| t.get("title")).and_then(|t| t.as_str()).filter(|t| !t.is_empty()).map(str::to_owned));
                AskedChange { kind: ChangeKind::Add, title, vault: named(vault), ..empty }
            }
            CliQuery::Edit { vault, item: key, change, .. } => {
                let (title, vault) = item(vault, key);
                let mut fields: Vec<String> = change.assignments.iter().map(|a| a.field.clone()).collect();
                for (given, word) in [(change.url.is_some(), "website"), (change.tags.is_some(), "tags"), (change.generate_password.is_some(), "password"), (change.template.is_some(), "fields")] {
                    if given && !fields.iter().any(|w| w == word) {
                        fields.push(olo_kit::words::tr(word).to_owned());
                    }
                }
                AskedChange { kind: ChangeKind::Change, title: Some(title), vault, renamed: change.title.clone(), fields, ..empty }
            }
            CliQuery::Delete { vault, item: key, archive, .. } => {
                let (title, vault) = item(vault, key);
                AskedChange { kind: if *archive { ChangeKind::Archive } else { ChangeKind::Delete }, title: Some(title), vault, ..empty }
            }
            CliQuery::Move { vault, item: key, to, .. } => {
                let (title, vault) = item(vault, key);
                AskedChange { kind: ChangeKind::Move, title: Some(title), vault, to: named(&Some(to.clone())), ..empty }
            }
            CliQuery::Unarchive { vault, item: key } => {
                let (title, vault) = item(vault, key);
                AskedChange { kind: ChangeKind::Unarchive, title: Some(title), vault, ..empty }
            }
            _ => empty,
        }
    }

    /// A host's `op`, where Rex's bridge carries the request ("op on
    /// build"): the host it says in its environment, believed only of an
    /// `op` this Olo's own Rex started (any program could say it).
    fn cli_waiting_host(&self, incoming: &Incoming) -> Option<String> {
        let parent = std::fs::read_to_string(format!("/proc/{}/stat", incoming.pid)).ok()?.rsplit_once(") ")?.1.split(' ').nth(1)?.parse::<i32>().ok()?;
        if !carried_by_rex(parent) {
            return None;
        }
        let env = std::fs::read(format!("/proc/{}/environ", incoming.pid)).ok()?;
        let host = env.split(|b| *b == 0).find_map(|kv| kv.strip_prefix(b"OLO_REX_REMOTE_HOST=")).filter(|h| !h.is_empty())?;
        Some(olo_kit::tr!("op on {}", String::from_utf8_lossy(host)))
    }

    /// The person's answer to a change `op` asked for: Deny (everything
    /// the session has waiting), Allow This Terminal (all of it but
    /// deletions, and what it asks after, until Passwords locks), Allow
    /// Once (this one; the next asked about in turn).
    fn answer_write(&mut self, question: Question, session: cli::Session, answer: WriteAnswer) {
        if self.writing_shown.get(&session) != Some(&question) || !self.questions.finish(question) {
            return;
        }
        self.writing_shown.remove(&session);
        if self.cli_writing.iter().find(|(s, _)| *s == session).is_none_or(|(_, i)| i.gone()) {
            self.ask_write(session);
            return;
        }
        let (theirs, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.cli_writing).into_iter().partition(|(s, _)| *s == session);
        self.cli_writing = rest;
        let mut theirs = theirs.into_iter();
        match answer {
            WriteAnswer::Terminal => {
                self.grants.allow_writes(session);
                for (_, incoming) in theirs {
                    let removes = matches!(&incoming.request, Request::Cli { query: olo_keychain::CliQuery::Delete { .. } });
                    if removes {
                        self.cli_writing.push((session, incoming));
                    } else {
                        self.store.send(Job::Cli { incoming: Box::new(incoming) });
                    }
                }
                self.ask_write(session);
            }
            WriteAnswer::Once => {
                self.grants.allow(session);
                if let Some((_, incoming)) = theirs.next() {
                    self.store.send(Job::Cli { incoming: Box::new(incoming) });
                }
                self.cli_writing.extend(theirs);
                self.ask_write(session);
            }
            WriteAnswer::Deny => {
                for (_, incoming) in theirs {
                    incoming.reply(Response::Error { message: "Passwords: not allowed".into() });
                }
            }
        }
    }

    /// The person's answer to a program asking for a secret by its
    /// reference, while the original caller is still waiting.
    fn answer_reference(&mut self, asked: &(String, String), answer: Grant) {
        let (theirs, rest) = std::mem::take(&mut self.reference_waiting).into_iter().partition::<Vec<_>, _>(|(a, _)| a == asked);
        self.reference_waiting = rest;
        if theirs.first().is_none_or(|(_, i)| i.gone()) {
            for (_, incoming) in theirs {
                self.keychain(incoming);
            }
            return;
        }
        let allow = answer != Grant::No;
        // Always: kept in the vault (across restarts and upgrades), and
        // here at once so the next ask isn't asked.
        if answer == Grant::Always {
            self.allowed.push(vault::Allowed { program: asked.0.clone(), reference: asked.1.clone(), since: chrono::Utc::now() });
            self.store.send(Job::Allow { program: asked.0.clone(), reference: asked.1.clone() });
            self.changed();
        }
        for (_, incoming) in theirs {
            if allow {
                self.keychain(incoming);
            } else {
                incoming.reply(Response::Error { message: "Passwords: not allowed".into() });
            }
        }
    }

    fn ask_approval(&mut self, session: cli::Session) {
        if self.allow_shown.contains_key(&session) || self.asking.contains_key(&session) {
            return;
        }
        let question = self.questions.begin();
        self.asking.insert(session, question);
        let (proxy, user) = (self.proxy.clone(), self.lock.user().to_owned());
        std::thread::spawn(move || proxy.send(Approval { question, session, ways: allow::Ways::find(&user) }));
    }

    fn approval(&mut self, Approval { question, session, ways }: Approval) {
        if self.asking.get(&session) != Some(&question) {
            return;
        }
        self.asking.remove(&session);
        self.cli_waiting.retain(|(s, i)| *s != session || !i.gone());
        let Some(pid) = self.cli_waiting.iter().find(|(s, _)| *s == session).map(|(_, i)| i.pid) else { return };
        let ssh = self.cli_waiting.iter().any(|(s, i)| *s == session && matches!(i.request, Request::SshSign { .. } | Request::SshSignFor { .. }));
        // (A host's terminals, through Rex or Armada: asked by the
        // host's name and address, not by the carrier's command line.)
        let host = self.cli_waiting.iter().find_map(|(s, i)| match &i.request {
            Request::SshSignFor { origin, .. } if *s == session => Some((origin.clone(), host_carrier(i.exe.as_deref()).unwrap_or("Olo Rex Client"))),
            _ => None,
        });
        let own = if session == cli::Session::of_olo() { olos_own(pid) } else { None };
        let asker = match (&host, own) {
            (Some((origin, _)), _) => cli::Asker { command: host_named(origin), parent: None, cwd: None },
            (None, Some(app)) => cli::Asker { command: app.to_owned(), parent: None, cwd: None },
            (None, None) => cli::asker(pid),
        };
        // Allowed by its button, or by what unlocks Passwords.
        let message = match (&host, own) {
            (Some((origin, carrier)), _) => allow_host_message(origin, carrier, ways.sentence()),
            (None, Some(app)) => allow_own_message(app, ways.sentence()),
            (None, None) => allow_message(&asker, ssh, ways.sentence()),
        };
        let waits = allow::Waits::start(ways, self.lock.user(), session, question, &self.proxy);
        let window = open_app_alert("Passwords", "warning", &message, &["Deny", "Allow"], move |choice| app().answer_cli(session, question, choice == Some(1), None));
        self.allow_shown.insert(session, Allowing { question, window, _waits: waits, command: asker.command, ssh });
    }

    /// The worker has opened the store. The item list follows in the
    /// same generation. Only Loaded can release the waiting callers.
    fn now_unlocked(&mut self) {
        self.reload_failed = false;
        self.opening = None;
        self.recovery = recovery::Panel::Login;
        self.lock.opening = false;
        self.lock.locked = false;
        self.lock.cancel();
        self.last_use = Instant::now();
        self.unlocked = true;
        self.store.send(Job::AnnounceUnlock);
        self.ui.clear_lock = true;
        self.conn = Conn::Ready;
        if self.security.auto_sync && self.sync_asked.is_none_or(|t| t.elapsed() > SYNC_EVERY) {
            self.sync_due = Some(Instant::now());
        }
    }

    /// Answer what waited for an unlock or for the items.
    fn serve_waiting(&mut self) {
        for incoming in std::mem::take(&mut self.waiting) {
            self.keychain(incoming);
        }
    }

    /// The password typed in the lock panel, checked.
    pub fn submit_password(&mut self) {
        if self.recovery == recovery::Panel::Previous {
            if !self.lock.password.is_empty() && !self.loading {
                let password = std::mem::take(&mut self.lock.password);
                self.resume_open(Open::Previous(password));
            }
        } else if self.recovery == recovery::Panel::Login {
            self.lock.submit();
        }
        // (The lock took the password; the field lets go of it too.)
        self.ui.clear_lock = true;
        self.changed();
    }

    fn retire_questions(&mut self) {
        self.clients.cancel();
        self.grants.clear();
        self.close_questions();
    }

    /// Retire the questions before closing their windows. A callback
    /// may already be queued on another looper.
    fn close_questions(&mut self) {
        self.questions.retire();
        self.lock.cancel();
        self.ui.clear_lock = true;
        self.asking.clear();
        self.receiver.cancel_checks();
        for (_, asked) in self.allow_shown.drain() {
            asked.window.close();
        }
        self.writing_shown.clear();
        self.cli_waiting.clear();
        self.cli_writing.clear();
        self.reference_waiting.clear();
        self.waiting.clear();
        if matches!(self.accounts, Accounts::Finding) {
            self.accounts = Accounts::Unknown;
        }
    }

    fn do_lock(&mut self) {
        if on_screen() {
            return;
        }
        self.receiver.file_lock();
        self.close_store(true);
    }

    fn close_store(&mut self, forget: bool) {
        self.retire_questions();
        let draft = self.editor.take().filter(|e| e.changed()).map(Box::new);
        self.ui.form_value = None;
        self.close_editor();
        if let Some(w) = self.problems.take().and_then(|p| p.window) {
            w.close();
        }
        if let Some(w) = self.vault_info.take() {
            w.close();
        }
        if let Some(w) = self.allowed_window.take() {
            w.close();
        }
        self.clear_open();
        if forget {
            self.lock.cached = false;
        }
        self.items.clear();
        self.index.clear();
        self.allowed.clear();
        self.vaults.clear();
        self.vault_accounts.clear();
        self.missing.clear();
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.details.clear();
        self.revealed.clear();
        self.invalidate();
        if let Some(w) = self.generator.take() {
            w.messenger().send(GeneratorMsg::Close);
        }
        if let Some(w) = self.merge_window.take() {
            w.close();
        }
        // A waiting plan holds secrets too; it is worked out again later.
        self.end_review();
        // Undo and the worker's copy both hold secrets.
        self.store.close_with_draft(forget, draft);
        self.history.clear();
        self.sync = None;
        self.show_review = false;
        self.loading = false;
        self.unlocked = false;
        self.lock.locked = self.set_up() && !on_screen();
        self.conn = if self.lock.locked { Conn::Connecting } else { Conn::Setup };
        self.changed();
    }

    /// A secret on the clipboard, taken off again after the time chosen
    /// in Preferences ▸ Security.
    pub fn copy_secret(&mut self, what: &str, text: &str) {
        let seconds = self.security.clear_seconds;
        olo_kit::copy::secret(text, Duration::from_secs(seconds as u64));
        self.secret_until = Some(Instant::now() + Duration::from_secs(seconds as u64));
        self.flash(olo_kit::tr!("Copied {}. It leaves the clipboard in {} seconds.", what, seconds));
        self.changed();
    }

    /// What dragging a field out takes (onto another app's field): its
    /// value (a one-time password's current code) and its name, which
    /// the drag's picture shows, never the secret. `field` is `url:…`
    /// for a website.
    pub fn dragged_field(&self, item: &str, field: &str) -> Option<(String, String)> {
        match field.strip_prefix("url:") {
            Some(url) => Some((url.to_owned(), "website".to_owned())),
            None => {
                let f = self.details.get(item).and_then(|i| i.field(field).cloned().or_else(|| agent::derived_field(i, field)))?;
                let label = if f.title.is_empty() { edit::kind_label(f.field_type).to_lowercase() } else { f.title.clone() };
                let value = match f.field_type {
                    ItemFieldType::Totp => otp_code(&f.value).or_else(|| f.otp().and_then(|o| o.code.clone()))?,
                    _ => f.value.clone(),
                };
                Some((value, label))
            }
        }
    }

    pub fn copy_field(&mut self, item: &str, field: &str) {
        if let Some(url) = field.strip_prefix("url:") {
            olo_kit::clipboard::write(ClipboardItem::new_string(url.to_owned()));
            self.flash("Copied the website.");
            self.changed();
            return;
        }
        // (Or one worked out from its SSH key: its public key, fingerprint
        // or type.)
        let Some(f) = self.details.get(item).and_then(|i| i.field(field).cloned().or_else(|| agent::derived_field(i, field))) else { return };
        let label = if f.title.is_empty() { edit::kind_label(f.field_type).to_lowercase() } else { f.title.clone() };
        match f.field_type {
            ItemFieldType::Totp => {
                if let Some(code) = otp_code(&f.value).or_else(|| f.otp().and_then(|o| o.code.clone())) {
                    self.copy_secret("the one-time password", &code);
                }
            }
            t if edit::concealed(t) || t == ItemFieldType::CreditCardNumber => self.copy_secret(&format!("the {label}"), &f.value),
            _ => {
                olo_kit::clipboard::write(ClipboardItem::new_string(f.value.clone()));
                self.flash(olo_kit::tr!("Copied the {}.", label));
                self.changed();
            }
        }
    }

    /// A secret field shown, or hidden again.
    pub fn toggle_revealed(&mut self, field: String) {
        if !self.revealed.remove(&field) {
            self.revealed.insert(field);
        }
        self.changed();
    }

    pub fn revealed(&self, field: &str) -> bool {
        self.revealed.contains(field)
    }

    /// The selected item's username, password or one-time code.
    /// An `op://` reference to field `field` of `item` (its main one when
    /// None: `cli::main_field`), for the `op` command (Ben, 2026-11-05:
    /// "right click and get a reference that will work in the op cli
    /// shim"): copied as plain text, no secret in it.
    pub fn copy_reference(&mut self, item: &str, field: Option<&str>) {
        let Some(i) = self.details.get(item).cloned() else { return };
        let vault = self.vaults.iter().find(|v| v.id == i.vault_id).map_or_else(|| i.vault_id.clone(), |v| v.title.clone());
        let found = match field {
            Some("notesPlain") => Some((cli::notes_reference(&vault, &i), "notes".to_owned())),
            Some(f) => i
                .field(f)
                .cloned()
                .or_else(|| agent::derived_field(&i, f))
                .map(|f| (cli::reference(&vault, &i, &f), if f.title.is_empty() { edit::kind_label(f.field_type).to_lowercase() } else { f.title.clone() })),
            None => cli::main_field(&i).map(|f| (cli::reference(&vault, &i, f), if f.title.is_empty() { edit::kind_label(f.field_type).to_lowercase() } else { f.title.clone() })),
        };
        match found {
            Some((reference, what)) => {
                olo_kit::clipboard::write(ClipboardItem::new_string(reference));
                self.flash(olo_kit::tr!("Copied the reference to “{}”’s {}.", i.title, what));
            }
            None => self.flash(olo_kit::tr!("“{}” has nothing to refer to.", i.title)),
        }
        self.changed();
    }

    fn copy_selected(&mut self, kind: &str) {
        if kind == "reference" {
            if let Some(id) = self.selected.clone() {
                self.copy_reference(&id, None);
            }
            return;
        }
        let Some(item) = self.selected.as_ref().and_then(|s| self.details.get(s)).cloned() else { return };
        let field = match kind {
            "username" => {
                item.fields.iter().find(|f| f.id == "username").or_else(|| item.fields.iter().find(|f| matches!(f.field_type, ItemFieldType::Email) || f.title.eq_ignore_ascii_case("username")))
            }
            "password" => item.fields.iter().find(|f| f.id == "password").or_else(|| item.fields.iter().find(|f| f.field_type == ItemFieldType::Concealed)),
            _ => item.fields.iter().find(|f| f.field_type == ItemFieldType::Totp),
        };
        match field {
            Some(f) => self.copy_field(&item.id, &f.id.clone()),
            None => self.flash(olo_kit::tr!("“{}” has no {}.", item.title, if kind == "otp" { "one-time password" } else { kind })),
        }
        self.changed();
    }

    pub fn open_website(&mut self) {
        let Some(url) = self.selected.as_ref().and_then(|s| self.overview(s)).and_then(|o| o.websites.first()).map(|w| w.url.clone()) else { return };
        open_url(&url);
        self.flash(format!("Opening {}", host(&url).unwrap_or(url)));
        self.changed();
    }

    /// The editor closed (saved, cancelled or overtaken).
    fn close_editor(&mut self) {
        self.editor = None;
        self.ui.form += 1;
    }

    /// The editor opened on `editor`: its fields are made (by the item
    /// pane, as it next shows), the title given the keyboard.
    fn open_editor(&mut self, editor: Editor) {
        // A new item's title takes the keyboard (an item edited keeps it
        // where it was).
        self.focus_title = editor.base.is_none();
        self.editor = Some(editor);
        self.ui.form += 1;
        self.ui.editor_top = true;
        self.changed();
    }

    /// The editor's fields came or went: its form made again.
    fn rebuild_form(&mut self) {
        self.ui.form += 1;
        self.changed();
    }

    fn new_item(&mut self, category: ItemCategory) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        if self.lock.locked || self.conn != Conn::Ready || self.vaults.is_empty() {
            return;
        }
        if self.editor.as_ref().is_some_and(|e| e.changed()) {
            self.ask_discard(Then::New(category));
            return;
        }
        // The vault being looked at, else the first (Personal).
        let vault = match &self.source {
            Source::Vault(v) => self.vaults.iter().position(|x| &x.id == v).unwrap_or(0),
            _ => 0,
        };
        self.open_editor(Editor::new_item(category, vault, None));
    }

    pub fn edit_selected(&mut self) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let Some(item) = self.selected.as_ref().and_then(|s| self.details.get(s)) else { return };
        if self.overview(&item.id).is_some_and(|o| o.state == ItemState::Archived) {
            return;
        }
        let vault = self.vaults.iter().position(|v| v.id == item.vault_id).unwrap_or(0);
        let editor = Editor::edit(item, vault);
        self.open_editor(editor);
    }

    pub fn save_editor(&mut self) {
        let Some(editor) = &mut self.editor else { return };
        if editor.base.is_some() && !editor.changed() {
            self.close_editor();
            self.changed();
            return;
        }
        // What 1Password wouldn't take is said here, not found at sync,
        // under the form (scrolled to: it's below the fold on a long item).
        if !editor.ready() {
            self.ui.editor_bottom = true;
            self.changed();
            return;
        }
        let tag = |name: String, before: Option<Box<onepassword::Item>>| Some(store::Tag { purpose: olo_kit::undo::Purpose::Do, name, before });
        if let Some(base) = editor.base.clone() {
            if let Some(item) = editor.to_item(&self.vaults) {
                let name = olo_kit::tr!("Changes to “{}”", base.title);
                self.store.send(Job::Put(Box::new(item), tag(name, Some(Box::new(base)))));
                self.flash("Saving…");
            }
        } else if let Some(params) = editor.to_params(&self.vaults) {
            let name = format!("New “{}”", params.title);
            self.store.send(Job::Create(Box::new(params), tag(name, None)));
            self.flash("Saving…");
        }
        self.changed();
    }

    pub fn cancel_editor(&mut self) {
        self.close_editor();
        self.changed();
    }

    /// The generator, opened for an editor's field (its New).
    pub fn generate_for(&mut self, field: String) {
        let item = self.editor.as_ref().and_then(|e| e.item_id()).unwrap_or("").to_string();
        self.open_generator(Some((item, field)));
    }

    pub fn toggle_edit_reveal(&mut self, i: usize) {
        let Some(f) = self.editor.as_mut().and_then(|e| e.fields.get_mut(i)) else { return };
        f.reveal = !f.reveal;
        self.changed();
    }

    pub fn remove_edit_field(&mut self, i: usize) {
        if let Some(e) = self.editor.as_mut()
            && i < e.fields.len()
        {
            e.fields.remove(i);
            self.rebuild_form();
        }
    }

    /// A field of `kind` added to `section` (a titled one; `None`: the
    /// first group), and focused: its label if it has none yet, else its
    /// value.
    pub fn add_edit_field(&mut self, kind: ItemFieldType, section: Option<&str>) {
        if let Some(e) = self.editor.as_mut() {
            let at = e.add_field(kind, section);
            self.focus_field = Some(at);
            self.rebuild_form();
        }
    }

    pub fn remove_edit_website(&mut self, i: usize) {
        if let Some(e) = self.editor.as_mut()
            && i < e.websites.len()
        {
            e.websites.remove(i);
            self.rebuild_form();
        }
    }

    pub fn add_edit_website(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.websites.push((String::new(), "website".into(), onepassword::AutofillBehavior::AnywhereOnWebsite));
            self.rebuild_form();
        }
    }

    /// The generator's Use: its password into the field it was opened
    /// for (`target`: the item and the field).
    pub fn use_generated(&mut self, password: String, target: Option<(String, String)>) {
        let Some((item, field)) = target else { return };
        let Some(editor) = &mut self.editor else { return };
        if editor.item_id().unwrap_or("") != item {
            return;
        }
        let Some(i) = editor.fields.iter().position(|f| f.id == field) else { return };
        editor.fields[i].value = password.clone();
        editor.fields[i].reveal = true;
        self.ui.form_value = Some((i, password, true));
        self.changed();
    }

    /// A new SSH key of `kind` in the editor's field `field`: made on a
    /// worker thread (an RSA key of 4096 bits takes a second or more) and
    /// put there when made, if the editor is still on that item.
    pub fn make_key(&mut self, field: String, kind: sshkey::Kind) {
        let Some(e) = self.editor.as_mut() else { return };
        if e.key_busy.is_some() {
            return;
        }
        let item = e.item_id().unwrap_or("").to_owned();
        e.key_busy = Some(field.clone());
        e.key_import = None;
        let proxy = self.questions.replies(&self.proxy);
        let spawned = std::thread::Builder::new().name("make-key".into()).spawn(move || proxy.send(KeyWork::Made { item, field, kind, got: sshkey::generate(kind) }));
        if spawned.is_err()
            && let Some(e) = self.editor.as_mut()
        {
            e.key_busy = None;
        }
        self.changed();
    }

    /// A key file chosen in an Open panel (in `~/.ssh` where there is
    /// one), imported into the editor's field `field` on a worker thread:
    /// one under a passphrase asks for it under the field.
    pub fn import_key(&mut self, field: String) {
        let Some(e) = self.editor.as_ref() else { return };
        let item = e.item_id().unwrap_or("").to_owned();
        let home = std::env::var_os("HOME").map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from);
        let ssh = home.join(".ssh");
        let dir = if ssh.is_dir() { ssh } else { home };
        let proxy = self.questions.replies(&self.proxy);
        olo_kit::file_panel::show(olo_kit::words::tr("Import Key File"), olo_kit::file_panel::FilePanel::open(dir), move |answer| {
            if let olo_kit::file_panel::PanelResult::Chosen(path) = answer.result {
                proxy.send(KeyWork::Chosen { item, field, path });
            }
        });
    }

    /// File `file` attached to item `item` (`name`: the file's) saved where
    /// the person chooses, from what's kept here (the store writes it).
    pub fn save_file(&mut self, file: String, name: String) {
        let home = std::env::var_os("HOME").map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from);
        let proxy = self.questions.replies(&self.proxy);
        olo_kit::file_panel::show(olo_kit::words::tr("Save File"), olo_kit::file_panel::FilePanel::save(home, name.clone()), move |answer| {
            if let olo_kit::file_panel::PanelResult::Chosen(to) = answer.result {
                proxy.send(SaveTo { file, name, to });
            }
        });
    }

    /// The passphrase typed for a key file being imported: tried on a
    /// worker thread (opening one takes most of a second, by design).
    pub fn open_key_with(&mut self, passphrase: String) {
        let Some(e) = self.editor.as_mut() else { return };
        let Some(import) = e.key_import.as_ref() else { return };
        if e.key_busy.is_some() || passphrase.is_empty() {
            return;
        }
        let (item, field, text, name) = (e.item_id().unwrap_or("").to_owned(), import.field.clone(), import.text.clone(), import.name.clone());
        e.key_busy = Some(field.clone());
        self.ui.clear_passphrase = true;
        let proxy = self.questions.replies(&self.proxy);
        let spawned = std::thread::Builder::new().name("open-key".into()).spawn(move || {
            let got = sshkey::import(&text, Some(&passphrase));
            proxy.send(KeyWork::Opened { item, field, text, name, got })
        });
        if spawned.is_err()
            && let Some(e) = self.editor.as_mut()
        {
            e.key_busy = None;
        }
        self.changed();
    }

    /// The key file waiting for its passphrase let go of.
    pub fn cancel_key_import(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.key_import = None;
        }
        self.ui.clear_passphrase = true;
        self.changed();
    }

    /// What a worker made or opened for a key field, put in the editor if
    /// it's still on that item.
    fn key_work(&mut self, work: KeyWork) {
        let (item, field) = match &work {
            KeyWork::Chosen { item, field, .. } | KeyWork::Made { item, field, .. } | KeyWork::Opened { item, field, .. } => (item.clone(), field.clone()),
        };
        let Some(e) = self.editor.as_mut().filter(|e| e.item_id().unwrap_or("") == item) else { return };
        let got = match work {
            // (Read and opened off the UI thread: a file can be anywhere.)
            KeyWork::Chosen { path, .. } => {
                e.key_busy = Some(field.clone());
                e.key_import = None;
                let proxy = self.questions.replies(&self.proxy);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let _ = std::thread::Builder::new().name("open-key".into()).spawn(move || {
                    let text = match std::fs::File::open(&path).and_then(|f| {
                        let mut text = String::new();
                        std::io::Read::read_to_string(&mut std::io::Read::take(f, 1 << 20), &mut text).map(|_| text)
                    }) {
                        Ok(text) => text,
                        Err(e) => return proxy.send(KeyWork::Opened { item, field, text: String::new(), name, got: Err(sshkey::Refused::Unread(e.to_string())) }),
                    };
                    let got = sshkey::import(&text, None);
                    proxy.send(KeyWork::Opened { item, field, text, name, got })
                });
                self.changed();
                return;
            }
            KeyWork::Made { kind, got, .. } => {
                e.key_busy = None;
                match got {
                    Ok(key) => {
                        self.flash(olo_kit::tr!("Made a new {} key.", kind.label()));
                        Ok(key)
                    }
                    Err(why) => Err(olo_kit::tr!("Couldn’t make the key: {}", why).to_string()),
                }
            }
            KeyWork::Opened { text, name, got, .. } => {
                e.key_busy = None;
                match got {
                    Ok(key) => {
                        e.key_import = None;
                        // (Named after its file, as it was on disk, when
                        // nothing else names it yet.)
                        if e.title.trim().is_empty() && !name.is_empty() {
                            e.title = name;
                            self.ui.form += 1;
                        }
                        self.flash(olo_kit::words::tr("Imported the key."));
                        Ok(key)
                    }
                    Err(sshkey::Refused::Passphrase { wrong }) => {
                        e.key_import = Some(edit::KeyImport { field, text, wrong, name });
                        self.ui.focus_passphrase = true;
                        self.changed();
                        return;
                    }
                    Err(sshkey::Refused::Unread(why)) => {
                        e.key_import = None;
                        Err(olo_kit::tr!("That file isn’t a key Passwords can import: {}", why).to_string())
                    }
                }
            }
        };
        match got {
            Ok(key) => {
                let Some(e) = self.editor.as_mut() else { return };
                if let Some(i) = e.fields.iter().position(|f| f.id == field) {
                    e.fields[i].value = key.clone();
                    e.fields[i].reveal = false;
                    self.ui.form_value = Some((i, key, false));
                }
            }
            Err(why) => self.show_error(why),
        }
        self.changed();
    }

    /// The generator's window went.
    pub fn generator_closed(&mut self) {
        self.generator = None;
        self.save_settings();
    }

    fn ask_discard(&mut self, then: Then) {
        let then = Mutex::new(Some(then));
        self.alert("Passwords", "warning", olo_kit::words::tr("Discard the changes to this item?").into(), &["Keep Editing", "Discard"], move |a, choice| {
            if choice == Some(1)
                && let Some(then) = then.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                a.after_discard(then);
            }
        });
    }

    fn show_error(&mut self, message: String) {
        self.alert("Passwords", "stop", message, &["OK"], |_, _| {});
    }

    /// The whole of a sync problem, from the status line.
    pub fn show_problem(&mut self, message: String) {
        self.show_error(message);
    }

    /// What a sync couldn't do, item by item, grouped by vault.
    pub fn show_problems(&mut self, list: Vec<sync::Problem>) {
        let list = sync::grouped(list);
        let open = self.problems.as_ref().and_then(|p| p.window.as_ref()).filter(|w| w.is_open()).cloned();
        match open {
            Some(w) => {
                self.problems = Some(Problems { window: Some(w.clone()), list });
                olo_kit::raise(Some(&w));
            }
            None => {
                let window = olo_kit::open_window(WindowOptions::new("Sync Problems", 520.0, 400.0).min_size(400.0, 260.0).dialog().child(), ProblemsView::new);
                self.problems = Some(Problems { window: Some(window), list });
            }
        }
        self.changed();
    }

    /// The Sync Problems window went (closed from its tab, or by us).
    pub fn problems_gone(&mut self) {
        self.problems = None;
    }

    /// The Sync Problems window closed from its buttons.
    pub fn close_problems(&mut self) {
        if let Some(w) = self.problems.take().and_then(|p| p.window) {
            w.close();
        }
    }

    /// The review's Apply or Cancel.
    pub fn answer_review(&mut self, apply: bool) {
        let Some(plan) = self.review.as_ref().map(|r| r.plan) else { return };
        self.store.send(if apply { Job::Approve { plan } } else { Job::Decline });
        self.end_review();
    }

    /// Edit ▸ Undo (or Redo): the step's inverse as a save, a creation or
    /// a deletion, its reply recording what it did for the other way.
    fn undo_redo(&mut self, redo: bool) {
        let step = if redo { self.history.take_redo() } else { self.history.take_undo() };
        let Some(step) = step else { return };
        let purpose = if redo { olo_kit::undo::Purpose::Redo } else { olo_kit::undo::Purpose::Undo };
        let name = step.name.clone();
        self.store.send(step.change.inverse(|before| Some(store::Tag { purpose, name, before })));
        self.flash(if redo { "Redoing…" } else { "Undoing…" });
        self.changed();
    }

    pub fn archive_selected(&mut self) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let targets: Vec<ItemOverview> = self.selected_overviews().into_iter().filter(|o| o.state == ItemState::Active).collect();
        if targets.is_empty() {
            return;
        }
        let name = if targets.len() == 1 { olo_kit::tr!("Archive “{}”", targets[0].title) } else { olo_kit::words::count(targets.len() as u64, "Archive 1 Item", "Archive {n} Items") };
        let ids = targets.into_iter().map(|o| o.id).collect();
        let tag = Some(store::Tag { purpose: olo_kit::undo::Purpose::Do, name, before: None });
        self.store.send(Job::ArchiveItems { ids, tag });
    }

    pub fn unarchive_selected(&mut self) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let targets: Vec<ItemOverview> = self.selected_overviews().into_iter().filter(|o| o.state == ItemState::Archived).collect();
        if targets.is_empty() {
            return;
        }
        let name = if targets.len() == 1 { olo_kit::tr!("Unarchive “{}”", targets[0].title) } else { olo_kit::words::count(targets.len() as u64, "Unarchive 1 Item", "Unarchive {n} Items") };
        let ids = targets.into_iter().map(|o| o.id).collect();
        let tag = Some(store::Tag { purpose: olo_kit::undo::Purpose::Do, name, before: None });
        self.store.send(Job::UnarchiveItems { ids, tag });
    }

    pub fn move_selected_to(&mut self, vault_id: &str) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let Some(dest) = self.vaults.iter().find(|v| v.id == vault_id).cloned() else { return };
        let to_title = self.vault_name(&dest);
        let targets: Vec<ItemOverview> = self.selected_overviews().into_iter().filter(|o| o.vault_id != vault_id || o.state == ItemState::Archived).collect();
        if targets.is_empty() {
            self.flash(olo_kit::tr!("Already in {}.", to_title));
            return;
        }
        let name = if targets.len() == 1 { olo_kit::tr!("Move “{}” to {}", targets[0].title, to_title) } else { olo_kit::tr!("Move {} Items to {}", targets.len(), to_title) };
        let ids = targets.into_iter().map(|o| o.id).collect();
        let tag = Some(store::Tag { purpose: olo_kit::undo::Purpose::Do, name, before: None });
        self.store.send(Job::MoveItems { ids, to_vault: dest.id, to_title, unarchive: true, tag });
    }

    pub fn open_merge(&mut self) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let targets = self.selected_overviews();
        if targets.len() < 2 {
            return;
        }
        // Pick the most recently updated active item as the default primary (or most recent overall).
        let primary_idx = targets.iter().enumerate().max_by_key(|(_, o)| (o.state == ItemState::Active, o.updated_at)).map(|(i, _)| i).unwrap_or(0);
        let primary = &targets[primary_idx];
        let vault_idx = self.vaults.iter().position(|v| v.id == primary.vault_id).unwrap_or(0);
        let initial_title = primary.title.clone();
        // Fetch full details for any selected items not already cached.
        let missing: Vec<(String, String)> = targets.iter().filter(|o| !self.details.contains_key(&o.id)).map(|o| (o.vault_id.clone(), o.id.clone())).collect();
        if !missing.is_empty() {
            self.store.send(Job::GetMany(missing));
        }
        if let Some(w) = self.merge_window.take() {
            w.close();
        }
        let ids: Vec<String> = targets.into_iter().map(|o| o.id).collect();
        self.merge_window = Some(merge_dialog::MergeDialog::open(ids, primary_idx, initial_title, vault_idx));
    }

    pub fn merge_closed(&mut self) {
        self.merge_window = None;
    }

    pub fn confirm_delete(&mut self) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let targets = self.selected_overviews();
        if targets.is_empty() {
            return;
        }
        if targets.len() == 1 {
            let o = targets[0].clone();
            // (Undone, it's made again: not with files attached.)
            let back = self.details.get(&o.id).is_none_or(undo::can_come_back) && self.index.get(&o.id).is_none_or(|s| !s.files);
            let message = if back {
                olo_kit::tr!("Delete “{}”? Edit ▸ Undo makes it again until Passwords locks.", o.title)
            } else {
                olo_kit::tr!("Delete “{}” for good? Its attached files can’t come back.", o.title)
            };
            let tag = back.then(|| store::Tag { purpose: olo_kit::undo::Purpose::Do, name: format!("Delete “{}”", o.title), before: None });
            self.alert("Delete Item", "warning", message, &["Cancel", "Delete"], move |a, choice| {
                if choice == Some(1) {
                    a.store.send(Job::DeleteItems { ids: vec![o.id.clone()], tag: tag.clone() });
                }
            });
            return;
        }
        let n = targets.len();
        let back = targets.iter().all(|o| self.details.get(&o.id).is_none_or(undo::can_come_back) && self.index.get(&o.id).is_none_or(|s| !s.files));
        let message = if back {
            olo_kit::tr!("Delete {} items? Edit ▸ Undo makes them again until Passwords locks.", n)
        } else {
            olo_kit::tr!("Delete {} items for good? Items with attached files can’t come back.", n)
        };
        let ids: Vec<String> = targets.iter().map(|o| o.id.clone()).collect();
        let tag = back.then(|| store::Tag { purpose: olo_kit::undo::Purpose::Do, name: olo_kit::words::count(n as u64, "Delete 1 Item", "Delete {n} Items"), before: None });
        self.alert("Delete Items", "warning", message, &["Cancel", "Delete"], move |a, choice| {
            if choice == Some(1) {
                a.store.send(Job::DeleteItems { ids: ids.clone(), tag: tag.clone() });
            }
        });
    }

    /// The vault chosen in the sources, if one is.
    fn chosen_vault(&self) -> Option<&onepassword::VaultOverview> {
        match &self.source {
            Source::Vault(id) => self.vaults.iter().find(|v| &v.id == id),
            _ => None,
        }
    }

    /// New Vault… (`id` None) or Vault Info… for vault `id`.
    fn open_vault_info(&mut self, id: Option<String>) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let shown = id.as_ref().and_then(|id| self.vaults.iter().find(|v| &v.id == id)).cloned();
        if id.is_some() && shown.is_none() {
            return;
        }
        // Where it goes: made in 1Password at the next sync (in the first
        // account), or kept here while none is synced.
        let first = self.settings.accounts.first().map(|l| l.label.clone());
        let synced = shown.as_ref().is_some_and(|v| self.vault_accounts.contains_key(&v.id));
        let note = match (&shown, first) {
            (None, Some(account)) => olo_kit::tr!("Made here now, and in 1Password ({}) at the next sync, once you’ve reviewed it.", account),
            (None, None) => olo_kit::words::tr("Kept on this computer; made in 1Password once you sync an account.").to_owned(),
            (Some(_), _) if synced => olo_kit::words::tr("Changed here now, and in 1Password at the next sync.").to_owned(),
            (Some(_), _) => olo_kit::words::tr("Kept on this computer.").to_owned(),
        };
        if let Some(w) = self.vault_info.take() {
            w.close();
        }
        let (title, description) = shown.map(|v| (v.title, v.description)).unwrap_or_default();
        self.vault_info = Some(vaults::VaultInfo::open(id, &title, &description, note));
    }

    /// Delete Vault…: asks, saying what goes with it.
    fn confirm_delete_vault(&mut self, id: Option<String>) {
        if on_screen() {
            return self.flash(SHARED_ONLY);
        }
        let Some(v) = id.as_ref().and_then(|id| self.vaults.iter().find(|v| &v.id == id)).or_else(|| self.chosen_vault()).cloned() else { return };
        if !vault::deletable(&v) {
            return self.show_error(olo_kit::tr!("“{}” can’t be deleted: 1Password keeps it for every account.", v.title));
        }
        let n = self.items.iter().filter(|i| i.vault_id == v.id).count();
        let items = match n {
            0 => String::new(),
            n => format!(" {}", olo_kit::words::count(n as u64, "and the 1 item in it", "and the {n} items in it")),
        };
        let there = if self.vault_accounts.contains_key(&v.id) { format!(", {}", olo_kit::words::tr("here now and in 1Password at the next sync (after you review it)")) } else { String::new() };
        let message = olo_kit::tr!("Delete the vault “{}”{}{}? This can’t be undone.", v.title, items, there);
        let id = v.id.clone();
        self.alert("Delete Vault", "warning", message, &["Cancel", "Delete Vault"], move |a, choice| {
            if choice == Some(1) {
                a.store.send(Job::DeleteVault { id: id.clone() });
            }
        });
    }

    /// A vault's right-click menu in the sources.
    pub fn vault_menu(&self, id: &str) -> Option<Menu> {
        let v = self.vaults.iter().find(|v| v.id == id)?;
        let shared = on_screen();
        Some(
            Menu::new("Vault")
                .item("Vault Info…", format!("vault-info:{id}"))
                .enabled(!shared)
                .item("Delete Vault…", format!("delete-vault:{id}"))
                .enabled(!shared && vault::deletable(v))
                .separator()
                .item("New Vault…", "new-vault")
                .enabled(!shared),
        )
    }

    fn after_discard(&mut self, then: Then) {
        self.close_editor();
        match then {
            Then::Select(id) => self.select(id),
            Then::SelectMany(ids, primary) => self.select_many(ids, primary),
            Then::Source(s) => self.set_source(s),
            Then::Go(by) => self.go(by),
            Then::New(c) => self.new_item(c),
            Then::Close => self.quit(),
        }
        self.changed();
    }

    /// Close the windows. Keep serving SSH if we own the socket, or
    /// stay until a copied secret expires. A launch can reopen the window.
    fn quit(&mut self) {
        self.save_settings();
        let agent = self.agent && self.security.ssh_agent;
        if !agent {
            if self.secret_until.is_none_or(|t| t <= Instant::now()) {
                return self.end();
            }
            self.close_store(true);
        }
        olo_kit::background_app();
        self.leaving = !agent;
        // Closing the windows retires their questions. The SSH
        // agent keeps its open store, connections and existing grants.
        self.close_questions();
        if self.lock.locked {
            self.cancel_open();
        }
        self.revealed.clear();
        self.close_editor();
        // Keep the sync plan. Only closing Review Sync itself declines it.
        if let Some(review) = &mut self.review {
            review.window = None;
        }

        // The main window has already asked about edits. Give dialogs
        // their usual close request so a prompt answers with no choice.
        let main = self.main.take().map(|w| w.id());
        olo_kit::all_windows(move |cx| {
            if Some(cx.window_id()) == main {
                cx.close_window();
            } else {
                cx.request_close();
            }
        });
        self.changed();
    }

    /// Quit: let go of the sockets it serves first, then end. (The kit
    /// may run on for what was copied, its launch name given up: a
    /// Passwords opened meanwhile is a new one, and found the keychain
    /// "already served" by this one, served nothing, and went on so once
    /// this had gone: Chrome's passkeys and logins answered "Passwords
    /// isn't running", 2026-11-18.)
    fn end(&mut self) {
        self.close_store(true);
        for s in self.served.drain(..) {
            s.release();
        }
        self.main = None;
        self.return_to_dormancy = !self.security.ssh_agent;
        olo_kit::quit();
    }

    pub fn open_generator(&mut self, target: Option<(String, String)>) {
        if let Some(w) = self.generator.as_ref().filter(|w| w.is_open()) {
            w.messenger().send(GeneratorMsg::Target(target));
            return;
        }
        let generator = Generator::new(self.settings.generator.clone(), target);
        // (A panel beside the app's window: it floats, never a tab.)
        self.generator = Some(olo_kit::open_window(WindowOptions::new("Password Generator", 380.0, 330.0).min_size(340.0, 300.0).dialog(), move |cx| GeneratorView::new(generator, cx)));
    }

    fn open_main(&mut self) {
        self.leaving = false;
        if let Some(w) = self.main.as_ref().filter(|w| w.is_open()) {
            olo_kit::raise(Some(w));
            return;
        }
        let (w, h) = self.settings.size.unwrap_or((920, 580));
        self.main = Some(olo_kit::open_window(WindowOptions::new("Passwords", w as f32, h as f32).min_size(MIN_WIDTH, MIN_HEIGHT).keep_size("main"), MainView::new));
    }

    /// Ask about unsaved changes before closing the windows.
    pub fn close_requested(&mut self) -> bool {
        if self.editor.as_ref().is_some_and(|e| e.changed()) {
            self.ask_discard(Then::Close);
            return false;
        }
        self.quit();
        true
    }

    fn apply_reply(&mut self, reply: Reply) {
        // (The list and the filters' values and counts follow the items.
        // Not an item's own details coming in, for one the index has:
        // what the list and the filters show of it they have from
        // there, and each item the arrows pass would have had the whole
        // list and every filter worked out again.)
        let listed = !matches!(&reply, Reply::Item(item) if self.index.contains_key(&item.id));
        if listed {
            self.invalidate();
        }
        match reply {
            Reply::OtpFound { incoming, uri, logins } => self.ask_otp(incoming, uri, logins),
            Reply::Index(index) => self.index = index,
            Reply::Allowed(list) => self.allowed = list,
            Reply::WeakSshKeyUsed { title, algorithm } => {
                if self.warned_weak_ssh_keys.insert(title.clone()) {
                    let mut note = Note::new(format!("Weak SSH key used: {title}"))
                        .body(format!(
                            "Signed in with a legacy {algorithm} key. Your connection was not blocked — open Olo Doctor’s Post-Quantum Transition Wizard to generate an Ed25519 replacement."
                        ))
                        .badge("Legacy Crypto")
                        .apart(format!("weak-ssh-key:{title}"))
                        .action("pqc-wizard", "Transition Wizard");
                    note.silent = true;
                    self.notifier.show(None, note);
                }
            }
            Reply::Connected => self.now_unlocked(),
            Reply::Opened(opened) => self.opened(opened),
            Reply::Draft(editor) => {
                if !self.lock.locked && self.editor.is_none() {
                    self.open_editor(*editor);
                    self.store.send(Job::DraftTaken);
                }
            }
            Reply::Locked(source, need) => self.needs(source, need),
            Reply::Cleanup(pending) => self.cleanup = recovery::Cleanup::from(pending),
            Reply::Renamed { old, new } => {
                if self.selected.as_deref() == Some(old.as_str()) {
                    self.selected = Some(new.clone());
                }
                for id in &mut self.selected_ids {
                    if id == &old {
                        *id = new.clone();
                    }
                }
                if let Some(mut d) = self.details.remove(&old) {
                    d.id = new.clone();
                    self.details.insert(new.clone(), d);
                }
                for i in self.items.iter_mut().filter(|i| i.id == old) {
                    i.id = new.clone();
                }
                if let Some(base) = self.editor.as_mut().and_then(|e| e.base.as_mut()).filter(|b| b.id == old) {
                    base.id = new;
                }
            }
            Reply::Sync(state) => {
                if let SyncState::Done { problems, .. } = &state {
                    self.sync_lost = false;
                    for e in problems.iter().filter(|e| !e.note) {
                        tracing::warn!("sync: {}: {}: {}", e.vault, e.item.as_deref().unwrap_or("(vault)"), e.reason);
                    }
                }
                if !matches!(state, SyncState::Review { .. }) {
                    self.end_review();
                }
                if !matches!(state, SyncState::Running | SyncState::Review { .. }) {
                    self.show_review = false;
                }
                self.sync = Some(state);
            }
            Reply::Review { plan, rows, problems } => {
                let window = self.review.take().and_then(|r| r.window);
                let open = window.is_some();
                self.review = Some(Review { plan, rows, problems, window });
                if std::mem::take(&mut self.show_review) || open {
                    self.open_review();
                }
            }
            Reply::Reset => self.after_reset(),
            Reply::Failed(message) => {
                self.conn = Conn::Failed(message);
                self.loading = false;
                self.serve_waiting();
            }
            Reply::Vaults { vaults, accounts } => {
                let ids: HashSet<&str> = vaults.iter().map(|v| v.id.as_str()).collect();
                self.items.retain(|i| ids.contains(i.vault_id.as_str()));
                if let Source::Vault(v) = &self.source
                    && !ids.contains(v.as_str())
                {
                    // A vault made here, now in 1Password under its id
                    // there: still the one chosen (the new id of that name).
                    let was = self.vaults.iter().find(|x| &x.id == v).map(|x| x.title.clone());
                    let known: HashSet<&str> = self.vaults.iter().map(|x| x.id.as_str()).collect();
                    let now = was.filter(|_| v.starts_with(vault::LOCAL)).and_then(|t| vaults.iter().find(|x| x.title == t && !known.contains(x.id.as_str())));
                    self.source = now.map_or(Source::All, |x| Source::Vault(x.id.clone()));
                }
                self.vaults = vaults;
                self.vault_accounts = accounts;
            }
            Reply::Items { vault, items } => {
                self.items.retain(|i| i.vault_id != vault);
                // Drop cached secrets for items that changed elsewhere.
                for item in &items {
                    if self.details.get(&item.id).is_some_and(|d| d.updated_at != item.updated_at) {
                        self.details.remove(&item.id);
                    }
                }
                self.items.extend(items);
                self.invalidate();
                self.fetch_selected();
            }
            Reply::Loaded => {
                self.loading = false;
                // Start on the top row once every vault is in.
                if self.selected.is_none() {
                    let first = self.visible().first().map(|i| i.id.clone());
                    self.selected = first.clone();
                    self.selected_ids = first.into_iter().collect();
                    self.reveal_selection = true;
                }
                self.fetch_selected();
                self.serve_waiting();
            }
            Reply::Item(item) => {
                self.missing.remove(&item.id);
                self.details.insert(item.id.clone(), *item);
            }
            Reply::Missing { item, error } => {
                self.missing.insert(item, error);
            }
            Reply::Saved { item, created, tag } => {
                if let Some(tag) = &tag
                    && let Some(change) = undo::Change::of_saved(&item, created, tag)
                {
                    self.history.record(tag.purpose, tag.name.clone(), change);
                }
                let overview = ItemOverview {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    category: item.category,
                    vault_id: item.vault_id.clone(),
                    websites: item.websites.clone(),
                    tags: item.tags.clone(),
                    created_at: item.created_at,
                    updated_at: item.updated_at,
                    state: ItemState::Active,
                };
                self.items.retain(|i| i.id != item.id);
                self.items.push(overview);
                self.invalidate();
                let title = item.title.clone();
                self.selected = Some(item.id.clone());
                self.selected_ids = vec![item.id.clone()];
                self.reveal_selection = true;
                self.details.insert(item.id.clone(), *item);
                if self.editor.as_ref().is_some_and(|e| e.item_id().is_none() == created) {
                    self.close_editor();
                }
                if created && !self.visible().iter().any(|i| Some(&i.id) == self.selected.as_ref()) {
                    self.source = Source::All;
                    self.set_search(String::new(), true);
                }
                self.flash(format!("Saved “{title}”."));
                self.changed_here();
            }
            Reply::OpSaved { item, created, state, tag } => {
                if let Some(tag) = &tag
                    && let Some(change) = undo::Change::of_saved(&item, created, tag)
                {
                    self.history.record(tag.purpose, tag.name.clone(), change);
                }
                let overview = ItemOverview {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    category: item.category,
                    vault_id: item.vault_id.clone(),
                    websites: item.websites.clone(),
                    tags: item.tags.clone(),
                    created_at: item.created_at,
                    updated_at: item.updated_at,
                    state,
                };
                self.items.retain(|i| i.id != item.id);
                self.items.push(overview);
                let title = item.title.clone();
                let vault = self.vaults.iter().find(|v| v.id == item.vault_id).map_or_else(String::new, |v| v.title.clone());
                self.details.insert(item.id.clone(), *item);
                self.invalidate();
                self.flash(if created { olo_kit::tr!("op added “{}” to {}.", title, vault) } else { olo_kit::tr!("op changed “{}”.", title) });
                self.changed_here();
            }
            Reply::BatchDone { message, select, inverse, tag, reveal_vault } => {
                if let (Some(tag), Some(change)) = (tag, inverse) {
                    self.history.record(tag.purpose, tag.name, change);
                }
                let alive: HashSet<&str> = self.items.iter().map(|i| i.id.as_str()).collect();
                self.details.retain(|id, _| alive.contains(id.as_str()));
                self.invalidate();
                if !select.is_empty() {
                    if let Some(vault_id) = reveal_vault
                        && !select.iter().any(|id| self.visible().iter().any(|i| &i.id == id))
                    {
                        self.source = Source::Vault(vault_id);
                        self.invalidate();
                        if !select.iter().any(|id| self.visible().iter().any(|i| &i.id == id)) {
                            self.source = Source::All;
                            self.search.clear();
                            self.ui.push_search = true;
                            self.invalidate();
                        }
                    }
                    let visible = self.visible();
                    let still_visible: Vec<String> = select.into_iter().filter(|id| visible.iter().any(|i| &i.id == id)).collect();
                    if !still_visible.is_empty() {
                        self.selected = still_visible.first().cloned();
                        self.selected_ids = still_visible;
                        self.revealed.clear();
                        self.reveal_selection = true;
                        self.fetch_selected();
                    } else {
                        self.keep_selection_listed();
                    }
                } else {
                    self.keep_selection_listed();
                }
                if !message.is_empty() {
                    self.flash(message);
                }
                self.changed_here();
            }
            Reply::Archived { item } => {
                let row = self.visible().iter().position(|i| i.id == item);
                if let Some(i) = self.items.iter_mut().find(|i| i.id == item) {
                    i.state = ItemState::Archived;
                    let title = i.title.clone();
                    self.flash(olo_kit::tr!("Moved “{}” to the Archive.", title));
                }
                self.invalidate();
                self.after_removal(&item, row);
                self.changed_here();
            }
            Reply::Deleted { item, was, tag } => {
                if let (Some(tag), Some(was)) = (tag, was)
                    && undo::can_come_back(&was)
                {
                    self.history.record(tag.purpose, tag.name, undo::Change::Deleted(was));
                }
                let row = self.visible().iter().position(|i| i.id == item);
                if let Some(i) = self.items.iter().find(|i| i.id == item) {
                    self.flash(format!("Deleted “{}”.", i.title));
                }
                self.items.retain(|i| i.id != item);
                self.details.remove(&item);
                self.invalidate();
                self.after_removal(&item, row);
                self.changed_here();
            }
            Reply::VaultDone { vault, title, what } => {
                match what {
                    store::VaultDone::Made => {
                        // (Chosen, to fill: New Item goes into it.)
                        self.set_source(Source::Vault(vault));
                        self.flash(olo_kit::tr!("Made the vault “{}”.", title));
                    }
                    store::VaultDone::Changed => self.flash(olo_kit::tr!("Saved the vault “{}”.", title)),
                    store::VaultDone::Deleted { items: 0 } => self.flash(olo_kit::tr!("Deleted the vault “{}”.", title)),
                    store::VaultDone::Deleted { items: 1 } => self.flash(olo_kit::tr!("Deleted the vault “{}” and its item.", title)),
                    store::VaultDone::Deleted { items } => self.flash(olo_kit::tr!("Deleted the vault “{}” and its {} items.", title, items)),
                }
                self.changed_here();
            }
            Reply::Error(message) => {
                if self.status.says("Saving…") {
                    self.status.clear();
                }
                self.show_error(message);
            }
            Reply::FileSaved { name } => self.flash(olo_kit::tr!("Saved “{}”.", name)),
        }
        if listed {
            self.invalidate();
        }
        self.changed();
    }

    /// Once `gone` (listed at `row`) leaves the list, select what took
    /// its place.
    fn after_removal(&mut self, gone: &str, row: Option<usize>) {
        if self.selected.as_deref() != Some(gone) || self.visible().iter().any(|i| i.id == gone) {
            return;
        }
        self.close_editor();
        let visible = self.visible();
        let next = row.unwrap_or(0).min(visible.len().saturating_sub(1));
        self.selected = visible.get(next).map(|i| i.id.clone());
        self.selected_ids = self.selected.clone().into_iter().collect();
        self.reveal_selection = true;
        self.fetch_selected();
    }

    /// Something changed here: send it to 1Password soon.
    fn changed_here(&mut self) {
        if !self.settings.accounts.is_empty() && self.security.auto_sync {
            self.sync_due = Some(Instant::now() + SYNC_AFTER_CHANGE);
        }
    }

    /// When something is next due: a sync, the auto-lock, the status
    /// line clearing.
    fn next_due(&self) -> Option<Instant> {
        let mut due: Vec<Instant> = Vec::new();
        // (Only what the tick would do something about: a sync not while
        // one runs or its review is open.
        // Each is looked at again when those change.)
        let reviewing = self.review.as_ref().is_some_and(|r| r.window.is_some());
        if self.security.auto_sync && !self.lock.locked && self.conn == Conn::Ready && !self.settings.accounts.is_empty() && self.sync != Some(SyncState::Running) && !reviewing {
            due.extend(self.sync_due);
            due.extend(self.sync_asked.map(|t| t + SYNC_EVERY));
        }
        if self.receiver.idle_due(self.last_use) && self.set_up() && !self.lock.locked && self.security.lock_minutes > 0 && !on_screen() {
            due.push(self.last_use + Duration::from_secs(self.security.lock_minutes as u64 * 60));
        }
        due.extend(self.status.until());
        if self.leaving {
            due.extend(self.secret_until);
        }
        due.into_iter().min()
    }

    /// What's next due has come (the app's looper's timer).
    fn tick(&mut self) {
        self.tick_at(Instant::now());
    }

    fn tick_at(&mut self, now: Instant) {
        // Closed with a secret copied: that has left the clipboard now.
        if self.leaving && self.secret_until.is_none_or(|t| now >= t) {
            return self.end();
        }
        // (Syncing only when asked: File ▸ Sync Now.)
        let due = self.security.auto_sync && (self.sync_due.is_some_and(|t| now >= t) || self.sync_asked.is_some_and(|t| now >= t + SYNC_EVERY));
        // Not while the person is looking at what the last one found.
        if due && self.review.as_ref().is_none_or(|r| r.window.is_none()) {
            self.sync_now();
        }
        let idle = now.saturating_duration_since(self.last_use);
        if self.set_up()
            && !on_screen()
            && !self.lock.locked
            && self.security.lock_minutes > 0
            && idle >= Duration::from_secs(self.security.lock_minutes as u64 * 60)
            && !self.receiver.defer_idle(self.last_use)
        {
            self.close_store(false);
        }
        self.changed();
    }

    /// The cascading `Move to ▸` submenu listing every vault (plus Archive
    /// when any target is active). Moving an archived item into a vault also
    /// restores it.
    pub fn move_to_submenu(&self, targets: &[ItemOverview]) -> Menu {
        let shared = on_screen();
        let mut sub = Menu::new("Move to");
        for v in &self.vaults {
            let can = !shared && targets.iter().any(|t| t.vault_id != v.id || t.state == ItemState::Archived);
            let here = !targets.is_empty() && targets.iter().all(|t| t.vault_id == v.id && t.state == ItemState::Active);
            sub = sub.item(self.vault_name(v), format!("move-to:{}", v.id)).enabled(can).checked(here);
        }
        if targets.iter().any(|t| t.state == ItemState::Active) {
            if !self.vaults.is_empty() {
                sub = sub.separator();
            }
            sub = sub.item(SharedString::new(item_archive()), "archive").english("Archive").enabled(!shared);
        }
        sub
    }

    pub fn menus(&self) -> Vec<Menu> {
        let ready = self.conn == Conn::Ready && !self.lock.locked;
        let editing = self.editor.is_some();
        let targets = self.selected_overviews();
        let multi = targets.len() >= 2;
        let selected = (!multi).then(|| self.selected.as_ref().and_then(|s| self.items.iter().find(|i| &i.id == s))).flatten();
        let has = ready && !targets.is_empty() && !editing;
        let has_single = ready && selected.is_some() && !editing;
        let any_active = targets.iter().any(|t| t.state == ItemState::Active);
        let any_archived = targets.iter().any(|t| t.state == ItemState::Archived);
        let archived = selected.is_some_and(|s| s.state == ItemState::Archived);
        let details = (!multi).then(|| self.selected.as_ref().and_then(|s| self.details.get(s))).flatten();
        let has_otp = details.is_some_and(|d| d.fields.iter().any(|f| f.field_type == ItemFieldType::Totp));
        let has_site = selected.is_some_and(|s| !s.websites.is_empty());

        let shared = on_screen();
        let file = Menu::new("File")
            // (Its settings are Security's Passwords tab.)
            .app_items(Some("passwords"))
            .submenu(category_menu(Menu::new("New Item"), "new:"))
            .enabled(ready && !shared)
            .item("New Vault…", "new-vault")
            .enabled(ready && !shared)
            .item("Vault Info…", "vault-info")
            .enabled(ready && !shared && self.chosen_vault().is_some())
            .item("Delete Vault…", "delete-vault")
            .enabled(ready && !shared && self.chosen_vault().is_some_and(vault::deletable))
            .separator()
            .item("Password Generator", "generator")
            .key("g")
            .separator()
            .item("Lock", "lock")
            .key("l")
            .enabled(!self.lock.locked && !shared)
            .item("Sync Now", "sync")
            .enabled(ready && !self.settings.accounts.is_empty() && self.sync != Some(SyncState::Running) && !shared)
            .item("1Password Accounts…", "account")
            .enabled(!self.lock.locked && !shared)
            .item("Apps Allowed…", "allowed")
            .enabled(!self.lock.locked && !shared)
            .item("Reset Passwords…", "reset")
            .enabled(!self.lock.locked && self.set_up() && !shared)
            .close_quit();
        let edit = self
            .history
            .edit_items(Menu::new("Edit"))
            .separator()
            .item("Copy Username", "copy:username")
            .key("c")
            .enabled(has_single && details.is_some())
            .item("Copy Password", "copy:password")
            .shift_key("c")
            .enabled(has_single && details.is_some())
            .item("Copy One-Time Password", "copy:otp")
            .shift_key("o")
            .enabled(has_single && has_otp)
            .item("Copy Reference", "copy:reference")
            .enabled(has_single && details.is_some())
            .separator()
            .item("Select All", "select-all")
            .key("a")
            .enabled(ready && !editing && !self.visible().is_empty())
            .separator()
            .item("Find…", "find")
            .key("f")
            .enabled(ready);
        let mut item = Menu::new("Item");
        if multi {
            let n = targets.len();
            item = item
                .item(olo_kit::words::count(n as u64, "Merge Item…", "Merge {n} Items…"), "merge")
                .enabled(has && !shared)
                .separator()
                .submenu(self.move_to_submenu(&targets))
                .enabled(has && !shared);
            if any_archived {
                item = item.item("Unarchive", "unarchive").enabled(has && !shared);
            }
            if any_active {
                item = item.item("Move to Archive", "archive").enabled(has && !shared);
            }
            item = item.separator().item(olo_kit::words::count(n as u64, "Delete…", "Delete {n} Items…"), "delete").enabled(has && !shared);
        } else {
            item = item
                .item("Edit", "edit")
                .key("e")
                .enabled(has_single && details.is_some() && !archived && !shared)
                .item("Open Website", "open-website")
                .key("o")
                .enabled(has_single && has_site)
                .separator()
                .submenu(self.move_to_submenu(&targets))
                .enabled(has && !shared);
            if archived {
                item = item.item("Unarchive", "unarchive").enabled(has && !shared);
            } else {
                item = item.item("Move to Archive", "archive").enabled(has && !archived && !shared);
            }
            item = item.item("Delete…", "delete").enabled(has && !shared);
        }
        let mut view = Menu::new("View").item("All Items", "source:all").key("0").checked(self.source == Source::All);
        for (i, v) in self.vaults.iter().enumerate().take(9) {
            // (By place, as app_keys has them: ⌘1 the first vault.)
            view = view.item(v.title.clone(), format!("vault:{i}")).key(&(i + 1).to_string()).checked(self.source == Source::Vault(v.id.clone()));
        }
        view = view.separator().item(SharedString::new(item_archive()), "source:archive").english("Archive").checked(self.source == Source::Archive);
        let mut lock_after = Menu::new("Lock After");
        for (minutes, label) in [(1, "1 Minute"), (5, "5 Minutes"), (10, "10 Minutes"), (30, "30 Minutes"), (60, "1 Hour"), (0, "Never")] {
            lock_after = lock_after.item(label, format!("lockafter:{minutes}")).checked(self.security.lock_minutes == minutes);
        }
        if !shared {
            view = view.separator().submenu(lock_after);
        }
        // Back and Forward through where the person has been, as every
        // app's are (`olo_kit::history`).
        let go = olo_kit::history::go_items(Menu::new("Go"), ready && self.can_go(-1), ready && self.can_go(1));
        vec![file, edit, item, view, go]
    }

    /// The item menu, for a right-click on one or more selected items in the list.
    pub fn item_menu(&self, ids: &[String]) -> Option<Menu> {
        let targets: Vec<ItemOverview> = ids.iter().filter_map(|id| self.overview(id).cloned()).collect();
        if targets.is_empty() {
            return None;
        }
        let shared = on_screen();
        if targets.len() >= 2 {
            let n = targets.len();
            let any_active = targets.iter().any(|t| t.state == ItemState::Active);
            let any_archived = targets.iter().any(|t| t.state == ItemState::Archived);
            let mut m = Menu::new("Items")
                .item(olo_kit::words::count(n as u64, "Merge Item…", "Merge {n} Items…"), "merge")
                .enabled(!shared)
                .separator()
                .submenu(self.move_to_submenu(&targets))
                .enabled(!shared);
            if any_archived {
                m = m.item("Unarchive", "unarchive").enabled(!shared);
            }
            if any_active {
                m = m.item("Move to Archive", "archive").enabled(!shared);
            }
            m = m.separator().item(olo_kit::words::count(n as u64, "Delete…", "Delete {n} Items…"), "delete").enabled(!shared);
            return Some(m);
        }
        let o = &targets[0];
        let archived = o.state == ItemState::Archived;
        // Right-clicking selected it, so its details are on the way;
        // until they arrive the copies stay enabled.
        let details = self.details.get(&o.id);
        let has = |t: ItemFieldType| details.is_none_or(|d| d.fields.iter().any(|f| f.field_type == t && !f.value.is_empty()));
        let mut m = Menu::new("Item")
            .item("Copy Username", "copy:username")
            .enabled(details.is_none_or(|d| d.username().is_some()))
            .item("Copy Password", "copy:password")
            .enabled(has(ItemFieldType::Concealed))
            .item("Copy One-Time Password", "copy:otp")
            .enabled(has(ItemFieldType::Totp))
            .item("Copy Reference", "copy:reference")
            .separator()
            .item("Open Website", "open-website")
            .enabled(!o.websites.is_empty())
            .item("Edit", "edit")
            .enabled(!archived && !shared)
            .separator()
            .submenu(self.move_to_submenu(&targets))
            .enabled(!shared);
        if archived {
            m = m.item("Unarchive", "unarchive").enabled(!shared);
        } else {
            m = m.item("Move to Archive", "archive").enabled(!shared);
        }
        m = m.item("Delete…", "delete").enabled(!shared);
        Some(m)
    }

    pub fn command(&mut self, command: &str) {
        self.last_use = Instant::now();
        match command {
            "quit" | "close" => {
                if self.editor.as_ref().is_some_and(|e| e.changed()) {
                    self.ask_discard(Then::Close);
                } else {
                    self.quit();
                }
            }
            _ if self.lock.locked => {}
            "sync" | "account" | "reset" | "lock" if on_screen() => {}
            "lock" => self.do_lock(),
            "account" => self.change_account(),
            "allowed" => self.show_allowed(),
            "sync" => self.sync_and_review(),
            "reset" => self.confirm_reset(),
            "generator" => self.open_generator(None),
            "find" => self.ui.focus_search = true,
            "back" => self.go(-1),
            "forward" => self.go(1),
            "edit" => self.edit_selected(),
            "open-website" => self.open_website(),
            "select-all" => self.select_all(),
            "archive" => self.archive_selected(),
            "unarchive" => self.unarchive_selected(),
            "merge" => self.open_merge(),
            c if c.starts_with("move-to:") => self.move_selected_to(&c[8..]),
            "delete" => self.confirm_delete(),
            "new-vault" => self.open_vault_info(None),
            "vault-info" => {
                let id = self.chosen_vault().map(|v| v.id.clone());
                if id.is_some() {
                    self.open_vault_info(id);
                }
            }
            c if c.starts_with("vault-info:") => self.open_vault_info(Some(c[11..].to_owned())),
            "delete-vault" => self.confirm_delete_vault(None),
            c if c.starts_with("delete-vault:") => self.confirm_delete_vault(Some(c[13..].to_owned())),
            "undo" | "redo" if on_screen() => self.flash(SHARED_ONLY),
            "undo" | "redo" => self.undo_redo(command == "redo"),
            c if c.starts_with("copy:") => self.copy_selected(&c[5..]),
            c if c.starts_with("new:") => {
                if let Some(cat) = ItemCategory::ALL.iter().find(|x| x.as_str() == &c[4..]) {
                    self.new_item(*cat);
                }
            }
            "source:all" => self.set_source(Source::All),
            "source:archive" => self.set_source(Source::Archive),
            c if c.starts_with("source:vault:") => self.set_source(Source::Vault(c[13..].to_string())),
            c if c.starts_with("vault:") => {
                if let Some(v) = c[6..].parse::<usize>().ok().and_then(|i| self.vaults.get(i)) {
                    let id = v.id.clone();
                    self.set_source(Source::Vault(id));
                }
            }
            c if c.starts_with("lockafter:") => {
                // The same choice as Preferences ▸ Security's.
                let minutes = c[10..].parse().unwrap_or(10);
                self.receiver.cancel_idle();
                self.security.lock_minutes = minutes;
                olo_kit::settings::update(move |s| s.security.passwords.lock_minutes = minutes);
            }
            _ => {}
        }
        self.changed();
    }

    fn message(&mut self, msg: Box<dyn std::any::Any + Send>) {
        let msg = match msg.downcast::<Deferred>() {
            Ok(reply) => {
                let Some(message) = self.questions.receive(*reply) else { return };
                message
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<FromStore>() {
            Ok(m) => {
                if m.generation == self.store.generation {
                    self.apply_reply(m.reply);
                }
                return;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<Checked>() {
            Ok(m) => {
                if !self.screen_locked
                    && let Some(proof) = self.lock.message(*m)
                {
                    if std::env::var_os("OLO_PASSWORDS_KEYFILE").is_some() {
                        self.begin_open(Open::Copy, OpenSource::Prompt);
                    } else {
                        match proof {
                            lock::Proof::Unreadable(kind) => self.unreadable(kind == std::io::ErrorKind::Unsupported),
                            lock::Proof::Password(key) => self.open_verified(key, OpenSource::Prompt),
                            lock::Proof::Biometric => {
                                self.open_cached();
                            }
                        }
                    }
                }
                self.changed();
                return;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<SaveTo>() {
            Ok(s) => {
                let SaveTo { file, name, to } = *s;
                self.store.send(Job::SaveFile { file, name, to });
                return;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<KeyWork>() {
            Ok(work) => {
                self.key_work(*work);
                return;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<Accounts>() {
            Ok(found) => {
                if let Accounts::Found(list) = &*found {
                    // Those in use; with none yet, the first listed.
                    if self.chosen.is_empty()
                        && let Some(a) = list.first()
                    {
                        self.chosen.push(a.uuid.clone());
                    }
                    self.other_account = list.is_empty();
                }
                self.accounts = *found;
                self.changed();
                return;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<PasswordsSecurity>() {
            Ok(security) => {
                if !security.auto_sync {
                    self.sync_due = None;
                }
                let changed_agent = self.agent && self.security.ssh_agent != security.ssh_agent;
                if self.security.manager != security.manager || self.security.unlock_with_screen != security.unlock_with_screen {
                    self.receiver.settings_changed();
                    self.retire_questions();
                    if matches!(self.opening, Some(OpenSource::Screen | OpenSource::Deskbar)) {
                        self.close_store(true);
                    }
                }
                if self.security.lock_minutes != security.lock_minutes {
                    self.receiver.cancel_idle();
                }
                self.security = *security;
                if changed_agent && self.main.is_none() {
                    if !self.security.ssh_agent {
                        return self.quit();
                    }
                    // Turned back on before the clipboard cleared.
                    self.leaving = false;
                }
                self.changed();
                return;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<SharedChanged>() {
            Ok(_) => {
                self.retire_questions();
                self.store.close(true);
                self.history.clear();
                self.connect();
                return;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<receiver::Event>() {
            Ok(event) => return self.private_event(*event),
            Err(m) => m,
        };
        let msg = match msg.downcast::<ScreenLocked>() {
            Ok(_) if self.private_screen => return,
            Ok(status) => return self.screen_changed(status.0),
            Err(m) => m,
        };
        let msg = match msg.downcast::<Incoming>() {
            Ok(incoming) => return self.keychain(*incoming),
            Err(m) => m,
        };
        let msg = match msg.downcast::<allow::Allowed>() {
            Ok(a) => return self.answer_cli(a.session, a.question, true, Some(a.how)),
            Err(m) => m,
        };
        let msg = match msg.downcast::<Approval>() {
            Ok(a) => {
                self.approval(*a);
                self.changed();
                return;
            }
            Err(m) => m,
        };
        // Opened (Deskbar, a link), its window shows; olo-session's
        // `--agent` for a Passwords already running asks nothing to show.
        if let Ok(launch) = msg.downcast::<Launch>()
            && launch.args.first().map(String::as_str) != Some(AGENT_FLAG)
        {
            self.open_main();
        }
    }

    /// Up or Down in the search field: the list's selection moves.
    pub fn step_selection(&mut self, up: bool) {
        let visible = self.visible();
        if visible.is_empty() {
            return;
        }
        let row = visible.iter().position(|i| Some(&i.id) == self.selected.as_ref());
        let next = match (up, row) {
            (true, Some(r)) => r.saturating_sub(1),
            (false, Some(r)) => (r + 1).min(visible.len() - 1),
            (_, None) => 0,
        };
        if Some(next) != row {
            let id = visible[next].id.clone();
            self.select(Some(id));
            self.reveal_selection = true;
        }
    }
}

/// The question of a page's passkey: sign in with one (which, if more
/// than one), save a new one, or use another device; its answer goes to
/// the page. The page giving up (gone, or its time out) closes it.
struct PasskeyAsk {
    question: Question,
    incoming: Option<Box<Incoming>>,
    message: SharedString,
    choices: Vec<((String, String), String)>,
    chosen: usize,
    candidates: Vec<(String, String)>,
    focus: FocusHandle,
}

impl PasskeyAsk {
    fn open(question: Question, incoming: Incoming, message: String, choices: Vec<((String, String), String)>, candidates: Vec<(String, String)>) -> WindowHandle<Self> {
        let buttons = ["Use Another Device…", "Cancel", if choices.is_empty() { "Save Passkey" } else { "Sign In" }];
        let width = alert::alert_width(&buttons);
        let radios = if choices.is_empty() { 0.0 } else { m::SPACING + choices.len() as f32 * (m::CONTROL_HEIGHT + m::TIGHT) };
        let height = alert::alert_height(&message, width) + radios;
        olo_kit::open_window(WindowOptions::alert("Passwords", width, height), move |cx| {
            // Keep the account list and approval buttons inside this window.
            olo_kit::agent::protect(cx, true);
            cx.activate_window();
            let focus = FocusHandle::new();
            focus.focus(cx);
            // The page may give up (gone, or its time out): looked for
            // twice a second while asking, and the question goes with it.
            cx.every(Duration::from_millis(500), || ());
            PasskeyAsk { question, incoming: Some(Box::new(incoming)), message: message.into(), choices, chosen: 0, candidates, focus }
        })
    }

    /// Answered with button `choice` (None: closed, or the page gave
    /// up: declined).
    fn answer(&mut self, choice: Option<usize>) {
        let Some(incoming) = self.incoming.take() else { return };
        let (choices, candidates, chosen) = (std::mem::take(&mut self.choices), std::mem::take(&mut self.candidates), self.chosen);
        let mut a = app();
        if a.questions.finish(self.question) && !incoming.gone() {
            a.answer_passkey(incoming, choices, chosen, candidates, choice);
        }
    }
}

impl View for PasskeyAsk {
    type Message = ();

    fn message(&mut self, _: (), cx: &mut Cx<Self>) {
        if self.incoming.as_ref().is_some_and(|i| i.gone()) {
            self.answer(None);
            cx.close_window();
        }
    }

    fn window_closing(&mut self, _: &mut Cx<Self>) {
        self.answer(None);
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let mut col = AlertFrame::new("key").child(paragraph(self.message.clone()));
        if !self.choices.is_empty() {
            let mut radios = div().mt(px(m::SPACING)).flex().flex_col().gap(px(m::TIGHT));
            for (i, (_, label)) in self.choices.iter().enumerate() {
                radios = radios.child(RadioButton::new(label.clone(), i == self.chosen).id(format!("passkey-{i}")).on_select(cx.listener(move |p: &mut PasskeyAsk, _: &(), cx| {
                    p.chosen = i;
                    cx.invalidate();
                })));
            }
            col = col.child(radios);
        }
        let done = if self.choices.is_empty() { "Save Passkey" } else { "Sign In" };
        let mut row = button_row();
        for (i, label) in ["Use Another Device…", "Cancel", done].into_iter().enumerate() {
            row = row.child(Button::new(label).default(i == 2).on_click(cx.listener(move |p: &mut PasskeyAsk, _: &ClickEvent, cx| {
                p.answer(Some(i));
                cx.close_window();
            })));
        }
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|p: &mut PasskeyAsk, e: &KeyDownEvent, cx| {
                let choice = match e.keystroke.key.as_str() {
                    "escape" => 1,
                    "enter" => 2,
                    _ => return,
                };
                cx.stop_propagation();
                p.answer(Some(choice));
                cx.close_window();
            }))
            .child(col.child(div().flex_1()).child(row))
            .into_any_element()
    }
}

/// The question of a one-time code a page shows to set up: keep it (in
/// which login, if the code doesn't say), or not. The page going closes
/// it.
struct OtpAsk {
    question: Question,
    incoming: Option<Box<Incoming>>,
    message: SharedString,
    done: &'static str,
    /// The logins to choose from (one: that one; none: a new login).
    choices: Vec<store::OtpLogin>,
    chosen: usize,
    uri: String,
    focus: FocusHandle,
}

impl OtpAsk {
    fn open(question: Question, incoming: Box<Incoming>, message: String, done: &'static str, choices: Vec<store::OtpLogin>, uri: String) -> WindowHandle<Self> {
        let buttons = ["Cancel", done];
        let width = alert::alert_width(&buttons);
        let several = choices.len() > 1;
        let radios = if several { m::SPACING + choices.len() as f32 * (m::CONTROL_HEIGHT + m::TIGHT) } else { 0.0 };
        let height = alert::alert_height(&message, width) + radios;
        olo_kit::open_window(WindowOptions::alert("Passwords", width, height), move |cx| {
            cx.activate_window();
            let focus = FocusHandle::new();
            focus.focus(cx);
            // (The page may go: looked for twice a second while asking.)
            cx.every(Duration::from_millis(500), || ());
            OtpAsk { question, incoming: Some(incoming), message: message.into(), done, choices, chosen: 0, uri, focus }
        })
    }

    fn answer(&mut self, add: bool) {
        let Some(incoming) = self.incoming.take() else { return };
        let mut a = app();
        if a.questions.finish(self.question) && !incoming.gone() {
            a.answer_otp(incoming, std::mem::take(&mut self.choices), self.chosen, std::mem::take(&mut self.uri), add);
        }
    }
}

impl View for OtpAsk {
    type Message = ();

    fn message(&mut self, _: (), cx: &mut Cx<Self>) {
        if self.incoming.as_ref().is_some_and(|i| i.gone()) {
            self.answer(false);
            cx.close_window();
        }
    }

    fn window_closing(&mut self, _: &mut Cx<Self>) {
        self.answer(false);
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let mut col = AlertFrame::new("key").child(paragraph(self.message.clone()));
        if self.choices.len() > 1 {
            let mut radios = div().mt(px(m::SPACING)).flex().flex_col().gap(px(m::TIGHT));
            for (i, l) in self.choices.iter().enumerate() {
                let who = if l.username.is_empty() { l.title.clone() } else { format!("{} ({})", l.title, l.username) };
                let label = if l.has { olo_kit::tr!("{}, in place of its code", who) } else { who };
                radios = radios.child(RadioButton::new(label, i == self.chosen).id(format!("otp-{i}")).on_select(cx.listener(move |p: &mut OtpAsk, _: &(), cx| {
                    p.chosen = i;
                    cx.invalidate();
                })));
            }
            col = col.child(radios);
        }
        let mut row = button_row();
        for (i, label) in ["Cancel", self.done].into_iter().enumerate() {
            row = row.child(Button::new(label).default(i == 1).on_click(cx.listener(move |p: &mut OtpAsk, _: &ClickEvent, cx| {
                p.answer(i == 1);
                cx.close_window();
            })));
        }
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|p: &mut OtpAsk, e: &KeyDownEvent, cx| {
                let add = match e.keystroke.key.as_str() {
                    "escape" => false,
                    "enter" => true,
                    _ => return,
                };
                cx.stop_propagation();
                p.answer(add);
                cx.close_window();
            }))
            .child(col.child(div().flex_1()).child(row))
            .into_any_element()
    }
}

/// The code a TOTP field's value gives now.
pub fn otp_code(value: &str) -> Option<String> {
    Totp::parse(value).ok().map(|t| t.now().0)
}

pub fn open_url(url: &str) {
    let url = url.to_string();
    std::thread::spawn(move || {
        if let Err(e) = olo_xdg::open::open(&olo_xdg::open::Target::Url(url)) {
            tracing::warn!("open: {e}");
        }
    });
}

pub fn category_menu(menu: Menu, prefix: &str) -> Menu {
    let mut menu = menu;
    for (i, c) in view::NEW_CATEGORIES.iter().enumerate() {
        if i == 3 {
            menu = menu.separator();
        }
        menu = menu.item(c.label(), format!("{prefix}{}", c.as_str()));
        if *c == ItemCategory::Login && prefix == "new:" {
            menu = menu.key("n");
        }
    }
    menu
}

/// Keep a way to cancel even a reply already on its way through the
/// worker or the SSH agent. No socket write holds this lock.
#[derive(Clone, Default)]
struct Clients(Arc<Mutex<Vec<Weak<UnixStream>>>>);

impl Clients {
    fn deliver(&self, proxy: Proxy) -> impl Fn(Incoming) + Send + Sync + 'static {
        let clients = self.clone();
        move |incoming| {
            let caller = incoming.caller();
            let mut active = clients.0.lock().unwrap();
            active.retain(|c| c.strong_count() > 0 && !c.ptr_eq(&caller));
            active.push(caller);
            drop(active);
            proxy.send(incoming);
        }
    }

    fn cancel(&self) {
        let active = std::mem::take(&mut *self.0.lock().unwrap());
        for caller in active.into_iter().filter_map(|c| c.upgrade()) {
            let _ = caller.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// How olo-session starts Passwords at login: the SSH agent (and the
/// keychain), no window until it's opened.
const AGENT_FLAG: &str = "--agent";

fn main() {
    olo_crash::install();
    let inherited = std::env::var_os("OLO_UPGRADE_FD").is_some() || std::env::var_os("OLO_PASSWORDS_FD").is_some();
    // SAFETY: take the launcher's socket immediately, before threads can
    // read the environment or a child can inherit the descriptor.
    let session = unsafe { reload::Launch::take() }.filter(|_| !on_screen());
    // A session or install from before the rename (Tabula) carries on.
    olo_xdg::legacy::adopt();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let extra = std::env::var_os(olo_xdg::NEW_INSTANCE).is_some_and(|v| v == "1");
    if (!inherited || session.is_some()) && instance::forward(APP_ID, &args) {
        if session.is_some() {
            std::process::exit(olo_xdg::SERVICE_NOT_WANTED);
        }
        return;
    }
    let mut previous = None;
    if olo_xdg::session::real() && launch::hand_off(&args, inherited, extra, &mut previous) {
        return;
    }
    let agent_only = args.first().map(String::as_str) == Some(AGENT_FLAG);
    // An invalid launch or handover must never fall back to recovery.
    // Only the original agent can be missing both descriptors at exec.
    let retained = !inherited && agent_only && !on_screen() && std::env::var_os("OLO_RESTORE").is_some();
    let session = session.or_else(|| {
        use olo_protocol::passwords_link::retained;
        if !retained {
            return None;
        }
        let parent = retained::connect().ok()?;
        retained::introduced(&parent).then_some(reload::Launch { parent, record: None })
    });
    // An older supervisor may have already spent its offer, or nudged
    // this agent before exec. Only the original child can rejoin. Neither
    // a window file nor a failed inherited record proves anything.
    let repairing = !inherited && session.is_none() && args == [AGENT_FLAG] && !on_screen() && olo_xdg::session::real() && olo_protocol::passwords_link::retained::repair_path().is_ok();
    let supervised = session.is_some() || repairing;
    let sleeping = agent_only && supervised && std::env::var_os("OLO_RESTORE").is_none() && receiver::dormant();
    let (listener, agent_only) = if sleeping {
        let Some((listener, agent)) = receiver::listen_for_launch(|| {}) else {
            std::process::exit(olo_xdg::SERVICE_NOT_WANTED);
        };
        (Some(listener), agent)
    } else {
        (None, agent_only)
    };
    olo_kit::run(APP_ID, move |cx| {
        let proxy = olo_kit::proxy();
        if let Some(listener) = listener {
            listener.listen(proxy.clone());
        } else {
            instance::listen(APP_ID, proxy.clone());
        }
        olo_kit::menu::on_quit_shortcut(|| olo_kit::proxy().send(Tell::Quit));
        // A disabled agent exits without leaving a keychain socket behind.
        let mut security = olo_kit::settings::current().map(|s| s.security.passwords).unwrap_or_default();
        if agent_only && !security.ssh_agent && !supervised {
            std::process::exit(olo_xdg::SERVICE_NOT_WANTED);
        }
        // Logins for Chrome's pages, the palette's search and op.
        let clients = Clients::default();
        let mut served = Vec::new();
        match olo_keychain::serve(clients.deliver(proxy.clone())) {
            Ok(()) => served.extend(Served::now(olo_keychain::socket_path())),
            Err(e) => tracing::warn!("keychain: {e}"),
        }
        let mut settings: Settings = std::fs::read_to_string(settings_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        // From when there was one account.
        if let Some(id) = settings.account.take()
            && settings.accounts.is_empty()
        {
            let label = settings.account_label.take().unwrap_or_else(|| id.clone());
            settings.accounts.push(Linked { id, label });
        }
        // The SSH agent (on by default): its socket served while Passwords
        // runs, and Passwords kept running without a window for it.
        let mut agent = false;
        if security.ssh_agent {
            let path = olo_xdg::ssh_agent_socket();
            match agent::serve(&path, clients.deliver(proxy.clone())) {
                Ok(()) => {
                    served.extend(Served::now(path));
                    agent = true;
                    olo_kit::background_app();
                }
                Err(e) => tracing::warn!("ssh agent: {e}"),
            }
        }
        let (old_lock, old_clear) = (settings.lock_minutes.take(), settings.clear_seconds.take());
        if (old_lock.is_some() || old_clear.is_some()) && security == PasswordsSecurity::default() {
            security.lock_minutes = old_lock.unwrap_or(security.lock_minutes);
            security.clear_seconds = old_clear.unwrap_or(security.clear_seconds);
            let carried = security.clone();
            olo_kit::settings::update(move |s| s.security.passwords = carried);
        }
        let resuming = session.as_ref().is_some_and(|s| s.record.is_some());
        let watch_lock = session.is_none() && !on_screen();
        let private = supervised.then(|| receiver::start(session, proxy.clone()));
        {
            let settings = proxy.clone();
            olo_kit::settings::watch(move |s| settings.send(s.security.passwords));
            if watch_lock {
                // Keep the standalone lock check while waiting for Session.
                // The first private policy supersedes these reports for good.
                let proxy = proxy.clone();
                let was = AtomicBool::new(false);
                olo_kit::settings::watch_power(move |status| {
                    if was.swap(status.locked, Ordering::Relaxed) != status.locked {
                        proxy.send(ScreenLocked(status.locked));
                    }
                });
            }
        }
        let saved: Option<Saved> = previous.or_else(olo_kit::restored_state).and_then(|s| serde_json::from_str(&s).ok());
        // On an agent screen: what's shared with it, no account of its own.
        if on_screen() {
            settings.accounts.clear();
            settings.local_only = true;
        }
        // Locked from the start once there are items to protect (never
        // what's shared with a screen: the person chose to give it).
        let locked = !on_screen() && (!settings.accounts.is_empty() || settings.local_only);
        let notifier = Notifier::with_events("Passwords", "olo-passwords", |event| {
            if let olo_kit::notify::NoteEvent::Action { key, .. } = event
                && key == "pqc-wizard"
            {
                let _ = olo_xdg::open::spawn_app(&["olo-doctor".into(), "--pqc-wizard".into()], "olo.doctor");
            }
        });
        let mut app = Passwords {
            history: Default::default(),
            chosen: settings.accounts.iter().map(|l| l.id.clone()).collect(),
            accounts: Accounts::Unknown,
            other_account: false,
            store: Store::new(proxy.clone()),
            opening: None,
            recovery: recovery::Panel::Login,
            cleanup: recovery::Cleanup::Done,
            sync_lost: false,
            reload_failed: locked && !resuming && saved.as_ref().is_some_and(|s| s.expected_open),
            lock: Lock::new(proxy.clone(), locked),
            conn: if locked { Conn::Connecting } else { Conn::Setup },
            settings,
            security,
            vaults: Vec::new(),
            vault_accounts: HashMap::new(),
            items: Vec::new(),
            loading: false,
            details: HashMap::new(),
            index: HashMap::new(),
            facets: Default::default(),
            listed: Default::default(),
            rev: 0,
            missing: HashMap::new(),
            source: Source::All,
            selected: None,
            selected_ids: Vec::new(),
            places: olo_kit::history::History::new(Place { source: Source::All, search: String::new(), selected: None }),
            reveal_selection: true,
            search: String::new(),
            revealed: HashSet::new(),
            editor: None,
            focus_title: false,
            focus_field: None,
            main: None,
            generator: None,
            vault_info: None,
            merge_window: None,
            allow_shown: HashMap::new(),
            cli_writing: Vec::new(),
            writing_shown: HashMap::new(),
            status: Notice::default(),
            last_use: Instant::now(),
            unlocked: false,
            waiting: Vec::new(),
            cli_waiting: Vec::new(),
            allowed: Vec::new(),
            allowed_window: None,
            reference_waiting: Vec::new(),
            grants: cli::Grants::default(),
            asking: HashMap::new(),
            questions: Questions::default(),
            clients,
            screen_locked: false,
            private_screen: false,
            receiver: receiver::Receiver::default(),
            notifier,
            warned_weak_ssh_keys: HashSet::new(),
            sync: None,
            sync_asked: None,
            sync_due: None,
            review: None,
            problems: None,
            show_review: false,
            ui: Ui::default(),
            secret_until: None,
            leaving: false,
            return_to_dormancy: false,
            served,
            agent,
            proxy: proxy.clone(),
            _shared: olo_keychain::shared::this_screen().and_then(|screen| {
                let proxy = proxy.clone();
                let copies = [olo_keychain::shared::copy_path(Some(&screen)), olo_keychain::shared::copy_path(None)];
                olo_kit::watch::watch(copies, move |_| proxy.send(SharedChanged))
            }),
        };
        // There is no authenticated record of File ▸ Lock in a legacy
        // upgrade. Keep the vault locked until the person unlocks it.
        if (retained || repairing) && supervised && locked {
            app.receiver.file_lock();
        }
        // Started for the SSH agent, no window: unless it's coming back
        // from an upgrade with its window open.
        let show = saved.as_ref().map_or(!agent_only, |s| s.window);
        if let Some(saved) = saved {
            app.source = saved.source;
            app.selected = saved.selected.clone();
            app.selected_ids = saved.selected.into_iter().collect();
            app.search = saved.search;
        }
        if APP.set(Mutex::new(app)).is_err() {
            return;
        }
        {
            let mut app = crate::app();
            if show {
                app.open_main();
            }
            // Locked, the store opens at the unlock.
            if !locked {
                app.connect();
            }
            app.changed();
        }
        // What the proxy brings is the app's, on its looper; and its one
        // timer, for what's next due (none while nothing is: idle costs
        // nothing).
        let mut timer: Option<olo_kit::app_kit::TimerId> = None;
        let mut ticked: Option<(Instant, Instant)> = None;
        olo_kit::message_handler(cx, move |message, cx| {
            let message = match message.downcast::<Tell>() {
                Ok(tell) => {
                    match *tell {
                        Tell::Quit => {
                            crate::app().close_requested();
                        }
                        Tell::Tick => {
                            timer = None;
                            crate::app().tick();
                        }
                        Tell::Schedule => {
                            SCHEDULING.store(false, Ordering::Release);
                            if let Some(t) = timer.take() {
                                cx.looper().cancel(t);
                            }
                            let due = crate::app().next_due();
                            if let Some(at) = due {
                                let now = Instant::now();
                                let mut delay = at.saturating_duration_since(now);
                                // (Due already, and just looked at: the
                                // tick left it, so not round and round.)
                                if delay.is_zero() && ticked.is_some_and(|(for_, when)| for_ == at && now.saturating_duration_since(when) < Duration::from_secs(1)) {
                                    delay = Duration::from_secs(1);
                                }
                                if delay.is_zero() {
                                    ticked = Some((at, now));
                                }
                                let proxy = olo_kit::proxy();
                                timer = Some(cx.looper().after(delay, move |_| proxy.send(Tell::Tick)));
                            }
                        }
                    }
                    return;
                }
                Err(m) => m,
            };
            crate::app().message(message);
        });
        let captured = private.map(reload::install);
        olo_kit::on_upgrade(move |_| {
            let mut a = crate::app();
            a.save_settings();
            let window = a.main.as_ref().is_some_and(|w| w.is_open());
            let expected_open = a.conn == Conn::Ready && !a.lock.locked;
            let saved = serde_json::to_string(&Saved { expected_open, source: a.source.clone(), selected: a.selected.clone(), search: a.search.clone(), window }).ok();
            // If exec returns, this copy will show the locked window.
            a.reload_failed |= expected_open;
            if let Some(slot) = &captured {
                *slot.lock().unwrap() = Some(a.capture());
            } else {
                a.close_store(true);
            }
            saved
        });
    });
    if supervised && APP.get().is_some_and(|app| app.lock().is_ok_and(|a| a.return_to_dormancy)) {
        std::process::exit(olo_xdg::PASSWORDS_DORMANT);
    }
}

/// A socket this Passwords serves, as it bound it (its file's device and
/// inode): let go of as it quits, for the Passwords opened next to serve.
struct Served {
    path: PathBuf,
    file: (u64, u64),
}

impl Served {
    /// `path` as it is now, just bound.
    fn now(path: PathBuf) -> Option<Served> {
        let m = std::fs::symlink_metadata(&path).inspect_err(|e| tracing::warn!("{}: {e}", path.display())).ok()?;
        Some(Served { path, file: (m.dev(), m.ino()) })
    }

    /// Removed, if it's still the one this bound (never another's: a test
    /// session's Passwords beside the person's, one that took it since).
    fn release(&self) {
        if std::fs::symlink_metadata(&self.path).is_ok_and(|m| (m.dev(), m.ino()) == self.file)
            && let Err(e) = std::fs::remove_file(&self.path)
        {
            tracing::warn!("{}: not let go of: {e}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{command_name, unasked};

    /// A write's approval names the command, never its values.
    #[test]
    fn a_commands_name_leaves_its_values_out() {
        assert_eq!(command_name("olo-op item edit HBO username=jane password=hunter2"), "op item edit");
        assert_eq!(command_name("/usr/bin/op item create --category login --title X"), "op item create");
        assert_eq!(command_name("op on build"), "op on build");
    }

    /// Olo's own apps that sign in to hosts by themselves are known by
    /// their program beside Passwords' own, asked about by the name the
    /// person knows, and share one leave.
    #[test]
    fn olos_own_apps_are_asked_about_by_name_with_one_leave() {
        use std::path::Path;
        let ours = Path::new("/opt/olo/bin/olo-passwords");
        assert_eq!(super::olo_app(Path::new("/opt/olo/bin/olo-pool"), ours), Some("Token Pool"));
        assert_eq!(super::olo_app(Path::new("/opt/olo/bin/olo-rex"), ours), Some("Olo Rex Client"));
        // (Replaced by an upgrade under the running program.)
        assert_eq!(super::olo_app(Path::new("/opt/olo/bin/olo-pool (deleted)"), ours), Some("Token Pool"));
        // Another's program of that name, and one that isn't Olo's: as any program is.
        assert_eq!(super::olo_app(Path::new("/home/someone/bin/olo-pool"), ours), None);
        // (A host's carrier as well: Armada upgraded under itself still asks for its hosts'
        // terminals; one elsewhere, or another of Olo's apps, never does.)
        assert_eq!(super::carrier_of(Path::new("/opt/olo/bin/olo-armada (deleted)"), ours), Some("Olo Agent Armada"));
        assert_eq!(super::carrier_of(Path::new("/home/someone/bin/olo-armada"), ours), None);
        assert_eq!(super::carrier_of(Path::new("/opt/olo/bin/olo-pool"), ours), None);
        assert_eq!(super::olo_app(Path::new("/opt/olo/bin/ssh"), ours), None);
        let asked = super::allow_own_message("Token Pool", None);
        assert_eq!(
            asked,
            "Allow Token Pool to sign in to your hosts with your SSH keys? Olo’s own apps can then sign in with them, until Passwords locks or for 10 minutes after their last use. The keys themselves stay here."
        );
        // (No session of the kernel's, nor a host's.)
        let own = crate::cli::Session::of_olo();
        assert!(own.sid < 1 && own != crate::cli::Session::of_host("you@build.example"));
    }

    /// A socket served is let go of as Passwords quits, and so is free
    /// for the next; one bound since by another is left alone.
    #[test]
    fn a_quitting_passwords_lets_go_of_its_sockets() {
        let dir = crate::test_dir::TestDir::new("passwords-served-");
        let path = dir.join("keychain.sock");
        let _listening = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let served = super::Served::now(path.clone()).unwrap();
        served.release();
        assert!(!path.exists(), "let go of");
        // Bound since by another: left.
        let _theirs = std::os::unix::net::UnixListener::bind(&path).unwrap();
        served.release();
        assert!(path.exists(), "another's left alone");
    }

    /// A passkey is used without anyone asked only on an agent's screen
    /// (what's there was shared with it), and only when it's the one for
    /// the site: several are the agent's to choose from, and on the
    /// person's own display each is asked for.
    #[test]
    fn a_shared_passkey_needs_no_asking_on_a_screen() {
        let p = |id: &str, user: &str| olo_keychain::Passkey { vault: "v".into(), id: id.into(), title: "Example".into(), user_name: user.into(), credential_id: format!("c-{id}") };
        let one = [p("1", "ann")];
        let two = [p("1", "ann"), p("2", "bob")];
        assert_eq!(unasked(true, &one), Some(("v".to_owned(), "1".to_owned())));
        assert_eq!(unasked(false, &one), None);
        assert_eq!(unasked(true, &two), None);
        assert_eq!(unasked(true, &[]), None);
    }
}
