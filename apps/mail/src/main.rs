//! Mail: every connected mail account in one place (Ben, 2026-11-17:
//! "build a beautiful olo native email app … it should also aggregate
//! all the connected email accounts into one unified place, and support
//! read and write/send actions"). The design, and why: docs/MAIL-STUDY.md.
//!
//! - main.rs: the window's state and what changes it: the mail kept,
//!   read again as it changes; each account kept in step (its `Live`
//!   watch, its `Worker` for what's asked now); changes shown at once and
//!   sent after, each taken back by Edit ▸ Undo; the menus, the keys, the
//!   agents' commands.
//! - view.rs: the window: the mailboxes down the left, the conversations,
//!   the one open (each giving way in a narrow window); list.rs: the
//!   conversations' rows; reader.rs: a conversation's messages;
//!   body.rs: a message's words laid out.
//! - composer.rs: a message being written. assistant.rs: the assistant.
//! - glance.rs: Deskbar's Unread Mail. service.rs: the session's
//!   service (mail kept in step, and told of, while the window's shut).
//!   resident.rs: Mail running on with its window closed, and Quit
//!   stopping the service until Mail is opened again.
//!
//! The engine is crates/mail (HACKING.md, "Mail's engine"). For agents
//! and scripts: `olo-mail --print [--place ID] [--search WORDS]` prints
//! the conversations as JSON, no window; the window's commands
//! (`select:KEY`, `search:WORDS`, `place:ID`, `archive`, `compose:TO`,
//! `ask:QUESTION`, `dismiss:N`…: a card is never approved by a command)
//! are in "Agents" in HACKING.md.

mod assistant;
mod body;
mod composer;
mod glance;
mod list;
mod mailboxes;
mod reader;
mod resident;
mod service;
mod view;
mod words;

use std::{
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use olo_kit::{
    Cx, Element, FocusHandle, Messenger, ScrollHandle, View, WindowHandle, WindowOptions,
    due::Due,
    instance::{self, Launch},
    notify::{Note, NoteEvent, Notifier},
    widgets::{SidePane, TextField, TextFieldEvent},
};
use olo_mail::{
    Account, Provider,
    book::{Book, Gathered, Place, Query, Thread},
    store::{Draft, Role, Snooze, Store},
    sync::{Act, Done, Job, Live, Progress, Told, Worker},
};
use serde::{Deserialize, Serialize};

pub const APP_ID: &str = "olo.mail";

/// What Mail keeps (`$XDG_CONFIG_HOME/olo/mail-app.json`: `mail.json`
/// is the accounts').
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub sidebar: bool,
    pub assistant: bool,
    pub place: Place,
    /// The accounts whose mailboxes are folded away (their ids).
    pub folded: Vec<String>,
    /// The conversations' column, as the person sized it.
    pub list_width: Option<f32>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { sidebar: true, assistant: false, place: Place::default(), folded: Vec::new(), list_width: None }
    }
}

pub fn settings_path() -> PathBuf {
    olo_kit::config_dir().join("mail-app.json")
}

/// The demo, if asked for (`OLO_MAIL_DEMO=1`).
pub fn demo() -> bool {
    std::env::var("OLO_MAIL_DEMO").is_ok_and(|v| v == "1")
}

/// The demo with no account set up (`OLO_MAIL_EMPTY=1`): the window as a
/// person sees it before they connect one.
fn empty_demo() -> bool {
    demo() && std::env::var_os("OLO_MAIL_EMPTY").is_some()
}

/// Now, in Unix seconds (`OLO_MAIL_NOW=2026-11-18T10:30`, on the
/// person's clock: a test's own now, so its pictures are the same every
/// day).
pub fn now() -> i64 {
    if let Ok(fixed) = std::env::var("OLO_MAIL_NOW")
        && let Ok(at) = fixed.parse::<jiff::civil::DateTime>()
        && let Ok(z) = at.to_zoned(jiff::tz::TimeZone::system())
    {
        return z.timestamp().as_second();
    }
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The demo's servers, in this process, while it runs.
static DEMO: OnceLock<olo_mail::demo::Demo> = OnceLock::new();

/// The store this process reads: the demo's own (filled as a sync of its
/// servers would, so the window opens on it), else the person's.
/// Where the demo's window keeps its mail (one a display), which the
/// demo's Deskbar widget reads (`glance::serve`).
fn demo_root() -> std::path::PathBuf {
    olo_xdg::cache_dir().join(format!("mail-demo-{}", olo_xdg::display_name()))
}

/// The demo's window's store, made afresh (its servers started in this
/// process, its mail as a sync of them keeps it): the window's alone.
/// `--print` and the widget read what a window made, never making it
/// again (that wiped a demo window's changes from under it).
fn open_store() -> Store {
    if !demo() {
        return Store::open();
    }
    let root = demo_root();
    let store = Store::at(&root);
    if DEMO.get().is_none() && !empty_demo() {
        let _ = std::fs::remove_dir_all(&root);
        let at = now();
        let _ = DEMO.set(olo_mail::demo::start(at));
        fill(&store, at);
    }
    store
}

/// `store` filled with the demo's mail and snoozes, as kept at `at`.
fn fill(store: &Store, at: i64) {
    for k in olo_mail::demo::kept(at) {
        let folders: Vec<olo_mail::Folder> = k.folders.iter().map(|(f, _)| f.clone()).collect();
        let _ = store.save_folders(&k.account.id(), &folders);
        for (f, list) in &k.folders {
            let _ = store.save_summaries(&k.account.id(), &f.name, list);
        }
    }
    let _ = store.save_snoozed(&olo_mail::demo::snoozed(at));
}

/// A move's letters as it's asked to keep them: each one's key, its UID
/// where it's moved from, its Message-ID.
type Tracking = Vec<(String, u32, String)>;

/// The trash's copies of a conversation asked to go for good: its
/// account, its trash and its UIDVALIDITY then, its letters' UIDs there.
#[derive(Debug, Clone)]
pub struct Doomed {
    account: String,
    folder: String,
    validity: u32,
    numbered: Vec<(String, u32)>,
    /// The saved version of the account they were numbered in
    /// ([`olo_mail::servers::reach`]): deleted only there.
    reach: Option<String>,
}

/// A search of the servers as its accounts answer: how many are still
/// to, the keys found (by the account and the saved version of it they
/// were found in), what went wrong.
type Gathering = (usize, Vec<Found>, Vec<String>);

/// Keys a server search found in an account (its id), and the saved
/// version of the account it asked ([`olo_mail::servers::reach`]).
type Found = (String, Option<String>, Vec<String>);

/// A place as one string (to key what a search found by).
fn place_id(place: &Place) -> String {
    match place {
        Place::All { of } => format!("{of:?}"),
        Place::Folder { account, folder } => format!("{account}/{folder}"),
    }
}

/// An account's name as a menu or a card says it: its address, and its
/// provider beside where another account has the address (two "ada@…"
/// in From weren't told apart: Astra's and Neon's reviews).
pub fn account_named(accounts: &[Account], a: &Account) -> String {
    if accounts.iter().filter(|b| b.address.eq_ignore_ascii_case(&a.address)).count() > 1 { format!("{} ({})", a.address, a.provider.name()) } else { a.address.clone() }
}

/// A draft kept only here, as [`reader::Reading`]'s `read_at` says what
/// it was read from: when it was saved (its top bit apart from a UID's).
fn local_revision(d: &Draft) -> u64 {
    // (Its own revision, never another save's: two in a second shared
    // their second: Astra's review.)
    (1 << 63) | (d.rev.max(d.saved.unsigned_abs()) & !(1 << 63))
}

/// What a reader of what's kept (`--print`) reads, and its snoozes: the
/// person's; in the demo, what a demo window keeps if one has, else the
/// demo's own mail, made in memory (the window's store left alone).
fn kept_mail() -> (Vec<olo_mail::store::Kept>, Vec<Snooze>) {
    let accounts = accounts();
    let read = |store: Store| {
        let mut kept = store.load(&accounts);
        olo_mail::store::add_local_drafts(&mut kept, &store.drafts());
        (kept, store.snoozed())
    };
    if !demo() {
        return read(Store::open());
    }
    let window = Store::at(demo_root());
    if empty_demo() || accounts.iter().any(|a| !window.folders(&a.id()).is_empty()) {
        return read(window);
    }
    (olo_mail::demo::kept(now()), olo_mail::demo::snoozed(now()))
}

/// The accounts mail is read from: the demo's, or the person's
/// (Preferences ▸ Integrations). Blocking (it may ask the keyring).
fn accounts() -> Vec<Account> {
    if empty_demo() {
        return Vec::new();
    }
    if demo() { olo_mail::demo::accounts() } else { olo_mail::accounts() }
}

/// How an account stands with its server.
#[derive(Debug, Clone, Default)]
pub struct Standing {
    pub progress: Option<Progress>,
    pub error: Option<String>,
    pub synced: Option<SystemTime>,
}

/// A change made here, shown at once, before the server and what's kept
/// say so: put on each book read until its job is done.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Flags {
        letter: String,
        seen: Option<bool>,
        flagged: Option<bool>,
    },
    /// Out of the mailbox `from` (by name; None: none), into `to`.
    Move {
        letter: String,
        from: Option<String>,
        to: Option<String>,
    },
}

/// What a step of Edit ▸ Undo does (to take one back, or to make it
/// again): Undo's steps are what takes each back. `account`: its id
/// ([`Account::id`]).
#[derive(Debug, Clone, PartialEq)]
pub enum What {
    /// A flag set (or cleared) on these copies (a mailbox's name, its
    /// UIDVALIDITY then, the UID there) of these letters (by key).
    Flag {
        account: String,
        flag: &'static str,
        on: bool,
        targets: Vec<(String, u32, u32)>,
        letters: Vec<String>,
    },
    /// Letters moved (or, `copy`, copied: Gmail's inbox label put back)
    /// from one mailbox (numbered as `validity` says) to another: by
    /// their UIDs where they're known, else found by their Message-IDs
    /// (one with none: where the move's answer said it went).
    Move {
        account: String,
        from: String,
        validity: u32,
        to: String,
        uids: Vec<u32>,
        ids: Vec<String>,
        letters: Vec<String>,
        copy: bool,
        /// Gmail's labels the letters had, each with its own letters (their
        /// Message-IDs): put back with them, each only on those it was on,
        /// when a move to the trash (which takes them all) is taken back
        /// (every label put on every letter of the conversation: Astra's
        /// review).
        labels: Vec<(String, Vec<String>)>,
    },
    /// A draft kept only here let go of (`on`: false), or put back.
    Draft {
        draft: Box<olo_mail::store::Draft>,
        on: bool,
    },
    Snooze {
        snooze: Snooze,
        on: bool,
    },
    /// Several done together (one step of Undo).
    Steps(Vec<What>),
}

impl What {
    /// Several steps as one.
    fn batch(mut steps: Vec<What>) -> What {
        if steps.len() == 1 { steps.remove(0) } else { What::Steps(steps) }
    }

    /// The steps it is, each by itself.
    fn steps(&self) -> Vec<What> {
        match self {
            What::Steps(s) => s.iter().flat_map(What::steps).collect(),
            w => vec![w.clone()],
        }
    }
}

/// What can be done to a conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Archive,
    Trash,
    /// Out of the trash, gone (asked first: nothing takes it back).
    Delete,
    /// To one of its account's mailboxes (by name).
    MoveTo(String),
    /// Back to the inbox (from the archive, the trash, a folder).
    ToInbox,
    Read(bool),
    Star(bool),
    Snooze(i64),
    Wake,
}

impl Action {
    /// Its name, as Edit ▸ Undo says it.
    fn name(&self) -> &'static str {
        match self {
            Action::Archive => "Archive",
            Action::Trash => "Move to Trash",
            Action::Delete => "Delete",
            Action::MoveTo(_) => "Move",
            Action::ToInbox => "Move to Inbox",
            Action::Read(true) => "Mark as Read",
            Action::Read(false) => "Mark as Unread",
            Action::Star(true) => "Star",
            Action::Star(false) => "Unstar",
            Action::Snooze(_) => "Snooze",
            Action::Wake => "Unsnooze",
        }
    }

    /// It takes the conversation out of the place it's shown in.
    fn removes(&self) -> bool {
        matches!(self, Action::Archive | Action::Trash | Action::Delete | Action::MoveTo(_) | Action::Snooze(_))
    }
}

/// A place the person has been: Go ▸ Back and Forward.
#[derive(Debug, Clone, PartialEq)]
pub struct Visit {
    pub place: Place,
    pub thread: Option<String>,
}

#[derive(Clone)]
pub enum Msg {
    /// A card's Undo (its change taken back), and a failed card's Try
    /// Again.
    UndoProposal(u64),
    Retry(u64),
    /// Each account in the book carries the reach read with its messages.
    Loaded(u64, Vec<Account>, Arc<Book>, Vec<Snooze>, Vec<Draft>),
    Arrivals(String, Option<String>, Vec<Note>),
    /// What's kept changed (another process, a sync of ours).
    Kept,
    /// The accounts set up changed (Preferences ▸ Integrations).
    Accounts,
    /// An account's watch (by its id, and what the account reached when
    /// the watch began) says how it's going. One begun for where the
    /// account was before it was moved is let go of.
    Told(String, Option<String>, Told),
    /// A message read whole (its key, the revision it was read at: its
    /// copy's UID, or a draft kept here's own), or why not.
    Whole(String, u64, Result<Arc<reader::Read>, String>),
    /// A change sent to the server (its job), and how it went.
    Done(u64, Result<Done, String>),
    /// A worker's answer for an account (by its id), with what the account
    /// reached when it was asked: taken only while it still does; else
    /// said as gone wrong ([`Msg::moved`]), never applied to the server
    /// the account was moved to.
    Bound(String, Option<String>, Box<Msg>),
    /// The servers searched for what's looked for (its words): the
    /// letters found (their keys, by account), and what went wrong in any
    /// account.
    Searched(String, Vec<Found>, Vec<String>),
    Clock(bool),
    Place(Place),
    Select(Option<String>),
    /// A conversation opened (its key) in front, where the window is too
    /// narrow for the list beside it.
    Open(String),
    /// A letter's message opened or folded in the conversation.
    Expand(String),
    Act(Vec<String>, Action),
    /// Show a message from a notification or widget, including its IMAP revision.
    Reveal(String),
    /// A conversation the assistant points to, opened to look at:
    /// nothing marked read by it.
    Look(String),
    /// The composer's: a message sent (the letter it answered, if any:
    /// marked answered in its own account; what filing it still needs,
    /// and why), or a draft saved or let go.
    Sent(Option<String>, Option<(composer::Filing, String)>),
    Drafted,
    /// A composer closed (its draft's id); Mail quitting, or not (the
    /// person said Cancel to a composer's "save changes?").
    ComposerClosed(String),
    Quit,
    QuitCancelled,
    /// Mail started again while its window waited for a send to close:
    /// it stays open.
    Stay,
    Assistant(assistant::Asked),
    /// One of what an answer proposes (by its id), its button pressed:
    /// done, or dismissed.
    Approve(u64),
    Dismiss(u64),
    /// A proposal's own job done (a reply sent).
    Proposed(u64, Result<String, String>),
    /// Something Mail waited on to quit is done (what's left of filing a
    /// message sent).
    Released,
    /// The worker that told the service Mail quit has finished, with why
    /// if it couldn't: Ok ends Mail, an error leaves it running and says so.
    QuitResult(Result<(), String>),
    /// A deferred launch kept Mail alive after its Quit worker succeeded:
    /// clear the quitting flags so the surviving window stays open.
    QuitSuperseded,
    /// Deskbar asked Mail to Quit, with the token the app looper watches
    /// for this attempt's confirmation.
    DeskbarQuit(u64),
    /// The answer to "delete for good?" (Delete).
    Asked(Option<usize>),
    /// Something to say for a moment in the status line.
    Say(String),
}

impl Msg {
    /// What a worker's answer becomes when its account was saved again
    /// or taken away since it was asked: a job gone wrong, so what waits
    /// on it hears; anything else (a read, whose asking was let go of
    /// then, and a search) dropped, never taken for a newer one's.
    fn moved(self) -> Option<Msg> {
        match self {
            Msg::Done(job, _) => Some(Msg::Done(job, Err(olo_kit::words::tr("the account was moved to another server").to_owned()))),
            _ => None,
        }
    }
}

/// A question the assistant is answering.
pub struct Asking {
    n: u64,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    pub question: String,
    pub so_far: String,
    pub model: String,
}

/// A snooze to write, as the snooze thread is given it: its job, the
/// snooze, whether it's put on (or taken off), and whom to tell.
type SnoozeWrite = (u64, Snooze, bool, Messenger<Msg>);

/// Changes shown locally while the server is still working on them.
/// A replacement account can reuse every message key in the old one.
struct Pending {
    account: String,
    reach: Option<String>,
    jobs: Vec<u64>,
    ops: Vec<Op>,
}

pub struct Mail {
    pub settings: Settings,
    pub demo: bool,
    pub h24: bool,
    store: Store,
    pub accounts: Vec<Account>,
    pub book: Arc<Book>,
    /// Nothing's been read from disk yet.
    pub loading: bool,
    loads: u64,
    /// A load is under way, and another is wanted after it.
    reading_again: bool,
    pub snoozed: Vec<Snooze>,
    pub drafts: Vec<Draft>,
    /// The conversations shown (their places in the book), and a count
    /// that goes up whenever that's another list.
    pub rows: Rc<Vec<usize>>,
    /// From a thread in the book back to its row. An arrow need only
    /// look up the selected keys, even in a mailbox with years of mail.
    row_of: Vec<Option<usize>>,
    pub rows_version: u64,
    /// Where each row starts, for the display's scale.
    pub tops: Rc<[f32]>,
    pub tops_scale: f32,
    /// The conversation open (its key): the one the reader shows, the
    /// one chosen alone. None while several are chosen.
    pub selected: Option<String>,
    /// The conversations chosen together, where the keyboard is and where
    /// a ⇧ range starts (list.rs: `Choice`).
    pub choice: list::Choice,
    pub reading: reader::Reading,
    /// Find: the search field, and what's being looked for.
    pub search: olo_kit::Child<olo_kit::search::SearchField>,
    pub finding: String,
    pub searching_servers: bool,
    /// The mailboxes' column; the conversations' (beside the one open);
    /// the assistant's.
    pub sidebar_pane: SidePane,
    /// The mailboxes folded away for the assistant (a window too narrow
    /// for four columns), and asked back meanwhile: never kept.
    pub mailboxes_folded: bool,
    pub mailboxes_out: bool,
    pub list_pane: SidePane,
    pub assistant_pane: SidePane,
    pub list_scroll: ScrollHandle,
    pub mailbox_scroll: ScrollHandle,
    /// The mailboxes' rows, made again when what they say changes.
    pub mailboxes: Option<mailboxes::Made>,
    pub reader_scroll: ScrollHandle,
    pub chat_scroll: ScrollHandle,
    /// Whether the conversation had its scroll bar when last drawn.
    pub chat_bar: bool,
    pub focus: FocusHandle,
    pub reader_focus: FocusHandle,
    /// Each account's watch and worker, by its id; whether the session's
    /// service keeps them in step (the window's watches let go of then,
    /// started again when it stops: its lock file's watched).
    lives: Vec<(String, Live)>,
    workers: HashMap<String, Worker>,
    /// What each account's worker was started for ([`olo_mail::servers::reach`]).
    reaches: HashMap<String, Option<String>>,
    served: bool,
    pub standing: HashMap<String, Standing>,
    jobs: u64,
    pending: Vec<Pending>,
    /// The thread that writes snoozes in turn (made the first time), and
    /// the jobs that let go of or put back a draft's record.
    snooze_tx: Option<std::sync::mpsc::Sender<SnoozeWrite>>,
    draft_jobs: std::collections::HashSet<u64>,
    /// Where letters with no Message-ID went (their keys: the mailbox,
    /// its UIDVALIDITY, their UID there, as the move's answer said): what
    /// taking the move back finds them by.
    moved_to: HashMap<String, (String, u32, u32, String)>,
    /// The servers' finds for what's looked for (its words, the letters'
    /// keys): shown with what's kept that's found.
    pub found: Option<(String, Vec<String>)>,
    /// Proposals approved whose changes are out: each proposal's id, its
    /// jobs still out, and what went wrong, if anything.
    awaiting: Vec<(u64, Vec<u64>, Option<String>)>,
    /// The next proposal's id (never one used before).
    proposals: u64,
    /// The composers open (their drafts' ids); quitting (once they've all
    /// closed); drafts to open again after an upgrade.
    open_composers: Vec<String>,
    quitting: bool,
    /// The service is being told Mail quit on a worker; its result ends
    /// Mail, or says why it stays.
    leaving: bool,
    /// Closing the window (once the composers have closed and nothing is
    /// being sent): Mail runs on with no window.
    closing: bool,
    restore_composers: Vec<String>,
    /// Drafts carried across an upgrade that couldn't be kept here (why):
    /// their composers opened from these.
    carried: Vec<(Draft, String)>,
    /// Approved replies being sent (their cards): Mail quits once each has
    /// been told of.
    replying: std::collections::HashSet<u64>,
    /// What's left of filing a message sent, out on the servers: counted as
    /// a message being sent while it is.
    holding: HashMap<u64, composer::Held>,
    /// Edit ▸ Undo's steps, each with a number of its own (a card's Undo
    /// takes back its own step, never another of the same name: Astra's
    /// review), and the numbers of the steps as they stand, the last on
    /// top (to say whether a card's is the one Undo takes next).
    pub history: olo_kit::undo::History<(u64, What)>,
    undo_tokens: Vec<u64>,
    redo_tokens: Vec<u64>,
    tokens: u64,
    /// Changes approved on cards being taken back: each card, the jobs out,
    /// what went wrong.
    undoing: Vec<(u64, Vec<u64>, Option<String>)>,
    /// Drafts' records to let go of once their copies on the servers are
    /// in the trash (the jobs moving them), never before: let go of at
    /// once, a move that failed left neither (Astra's and Neon's
    /// reviews).
    after_moves: Vec<(Vec<u64>, Vec<What>, bool)>,
    pub places: olo_kit::history::History<Visit>,
    // The assistant: the field to ask in, the conversation, the
    // question being answered.
    pub question: olo_kit::Child<TextField>,
    pub turns: Vec<assistant::Turn>,
    pub answering: Option<Asking>,
    asks: u64,
    composers: Vec<WindowHandle<composer::Composer>>,
    notifier: Option<Notifier>,
    /// A message to show once it's among what's kept (`--show`).
    reveal: Option<String>,
    /// What the status line says for a moment, and until when.
    pub notice: Option<(String, Instant)>,
    /// Letters waiting for "delete for good?".
    deleting: Option<(Vec<String>, Vec<Doomed>)>,
    /// The last load whose book came.
    loaded_n: u64,
    /// Each change to the book (read again, or a change put on it in
    /// place: `Arc::make_mut` keeps its address), counted: what's worked
    /// out from it (the mailboxes' counts) is made again when it moves.
    book_edits: u64,
    /// A conversation opened that the person didn't open to read (the
    /// demo's first, one the assistant points to, the next chosen after an
    /// archive, one stepped to while the reader's hidden): its unread
    /// stays unread.
    quiet_open: bool,
    _watch: Option<olo_kit::watch::Watch>,
    due: Due,
    pub active: bool,
}

/// What an upgrade in place carries: the main window's (`Saved`), and
/// the composers open (their drafts' ids: each saved here as it went,
/// opened again after).
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Carried {
    main: Option<String>,
    composers: Vec<String>,
    /// Each composer's draft as it was, whole: kept by the new process
    /// (written by the old one on its way out, a full disk lost the only
    /// copy, and a slow one ran past the upgrade's wait: Astra's review).
    drafts: Vec<Draft>,
    /// No window was open: the new process opens none either (a window
    /// the person closed doesn't come back with an upgrade), and `main`
    /// is what the next one opens with.
    windowless: bool,
}

/// The windows' states made one (`olo_kit::on_upgrade`): a composer's
/// says its draft's id, the main window's is its own. With no window
/// open, what the next one opens with, and that none is open.
fn carried(states: Vec<String>) -> Option<String> {
    // (Counted, not read from the states: a window busy past the
    // upgrade's wait for them answers nothing, and is still open.)
    if olo_kit::window_count() == 0 {
        let main = resident::peek().and_then(|s| serde_json::from_str::<Carried>(&s).ok()).and_then(|c| c.main);
        return serde_json::to_string(&Carried { main, windowless: true, ..Carried::default() }).ok();
    }
    let mut c = Carried::default();
    for s in states {
        let v = serde_json::from_str::<serde_json::Value>(&s).ok();
        match v.as_ref().and_then(|v| v.get("composer").and_then(|id| id.as_str()).map(str::to_owned)) {
            Some(id) => {
                if let Some(d) = v.and_then(|v| v.get("draft").cloned()).and_then(|d| serde_json::from_value::<Draft>(d).ok()) {
                    c.drafts.push(d);
                }
                c.composers.push(id);
            }
            None => c.main = Some(s),
        }
    }
    serde_json::to_string(&c).ok()
}

/// What's kept across an upgrade in place.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    place: Place,
    selected: Option<String>,
    /// The conversations chosen together (several: the one open alone
    /// isn't said again here).
    chosen: Vec<String>,
    anchor: Option<String>,
    cursor: Option<String>,
    finding: String,
    expanded: Vec<String>,
    /// The assistant's conversation: each question, its answer, whether
    /// that went wrong.
    turns: Vec<(String, String, bool)>,
}

/// How long a notice shows.
const NOTICE: Duration = Duration::from_secs(6);
/// How many conversations a server search brings back, an account.
const SERVER_FINDS: usize = 40;

impl Mail {
    fn new(cx: &mut Cx<Self>) -> Mail {
        let demo = demo();
        let settings: Settings = if demo { Settings::default() } else { olo_kit::store::load(&settings_path()).unwrap_or_default() };
        let clock = cx.messenger();
        olo_kit::settings::watch(move |s| {
            clock.send(Msg::Clock(s.clock.twenty_four_hour));
        });
        let mut v = Self::with_store(cx, open_store(), settings, demo);
        if let Some(key) = to_show(&std::env::args().skip(1).collect::<Vec<_>>()) {
            v.reveal = Some(key);
        }
        // Notifications of new mail: a click shows the message.
        let shown = cx.messenger();
        v.notifier = Some(Notifier::with_events("Mail", "olo-mail", move |e| {
            if let NoteEvent::Action { key, .. } = &e
                && let Some(letter) = key.strip_prefix("show:")
            {
                shown.send(Msg::Reveal(letter.to_owned()));
            }
        }));
        v.load(cx);
        v
    }

    fn with_store(cx: &mut Cx<Self>, store: Store, mut settings: Settings, demo: bool) -> Mail {
        let mut selected = None;
        let mut choice = list::Choice::default();
        let mut restored = false;
        let mut finding = String::new();
        let mut turns = Vec::new();
        let mut expanded = Vec::new();
        // (What the last main window left, or what an upgrade carried,
        // which `main` took; a window opened without `main`, as a test
        // opens one, takes it here.)
        let carried = resident::take()
            .or_else(olo_kit::restored_state)
            .and_then(|s| serde_json::from_str::<Carried>(&s).ok().filter(|c| c.main.is_some() || !c.composers.is_empty()).or(Some(Carried { main: Some(s), ..Carried::default() })));
        let restore_composers = carried.as_ref().map(|c| c.composers.clone()).unwrap_or_default();
        let carried_drafts = carried.as_ref().map(|c| c.drafts.clone()).unwrap_or_default();
        if let Some(saved) = carried.and_then(|c| c.main).and_then(|s| serde_json::from_str::<Saved>(&s).ok()) {
            settings.place = saved.place;
            selected = saved.selected;
            restored = true;
            choice.keys.extend(saved.chosen);
            choice.keys.extend(selected.iter().cloned());
            choice.anchor = saved.anchor.or_else(|| selected.clone());
            choice.cursor = saved.cursor.or_else(|| selected.clone());
            finding = saved.finding;
            expanded = saved.expanded;
            turns = saved.turns.into_iter().map(|(question, answer, failed)| assistant::Turn { question, answer, failed, ..Default::default() }).collect();
        } else if demo {
            // (The demo's conversation is made of its mail, once read.)
            settings.assistant = std::env::var_os("OLO_MAIL_ASSISTANT").is_some();
        }
        let question = olo_kit::widgets::text_field(cx, |f| f.name("Question").hint("Ask about your mail"));
        cx.subscribe(&question, |v: &mut Mail, e: &TextFieldEvent, cx| {
            if matches!(e, TextFieldEvent::Entered) {
                v.ask_typed(cx);
            }
        });
        let search = olo_kit::search::search_field(cx, "Search");
        search.update(cx, |f, cx| f.set_facets(Rc::new(facets()), cx));
        cx.subscribe(&search, |v: &mut Mail, e: &olo_kit::search::SearchEvent, cx| match e {
            olo_kit::search::SearchEvent::Changed => {
                let text = v.search.read(cx).text(cx).to_owned();
                v.find(text, cx);
            }
            olo_kit::search::SearchEvent::Entered => {
                if let Some(&first) = v.rows.first() {
                    let key = v.book.threads[first].key.clone();
                    v.select(Some(key), cx);
                    v.focus.focus(cx);
                }
            }
        });
        if !finding.is_empty() {
            let text = finding.clone();
            search.update(cx, |f, cx| f.set_text(text, cx));
        }
        let kept_drafts = store.drafts();
        let mut carried = Vec::new();
        for d in carried_drafts {
            if kept_drafts.iter().find(|k| k.id == d.id).is_none_or(|k| k.rev <= d.rev)
                && let Err(e) = store.save_draft(&d)
            {
                // (Not kept (a full disk): its composer opened from this,
                // never from what's kept, an older revision or none: Astra's
                // and Neon's reviews.)
                carried.push((d, e.to_string()));
            }
        }
        let place = settings.place.clone();
        let list_width = settings.list_width;
        let mut v = Mail {
            settings,
            demo,
            h24: olo_kit::when::twenty_four_hour(),
            store,
            accounts: Vec::new(),
            book: Arc::new(Book::default()),
            loading: true,
            loads: 0,
            reading_again: false,
            snoozed: Vec::new(),
            drafts: Vec::new(),
            rows: Rc::new(Vec::new()),
            row_of: Vec::new(),
            rows_version: 0,
            tops: Rc::from(vec![0.0f32]),
            tops_scale: 0.0,
            choice,
            selected,
            reading: reader::Reading::default(),
            search,
            finding,
            searching_servers: false,
            sidebar_pane: SidePane::new(view::SIDEBAR, view::SIDEBAR_MIN).first(olo_kit::widgets::Front::Rest),
            mailboxes_folded: false,
            mailboxes_out: false,
            list_pane: SidePane::new(view::LIST, view::LIST_MIN).restored(list_width, false).first(olo_kit::widgets::Front::Pane),
            assistant_pane: SidePane::new(view::ASSISTANT, view::ASSISTANT_MIN).first(olo_kit::widgets::Front::Rest),
            list_scroll: ScrollHandle::new(),
            mailbox_scroll: ScrollHandle::new(),
            mailboxes: None,
            reader_scroll: ScrollHandle::new(),
            chat_scroll: ScrollHandle::new(),
            chat_bar: false,
            focus: FocusHandle::new(),
            reader_focus: FocusHandle::new(),
            lives: Vec::new(),
            workers: HashMap::new(),
            reaches: HashMap::new(),
            served: false,
            standing: HashMap::new(),
            jobs: 0,
            pending: Vec::new(),
            snooze_tx: None,
            draft_jobs: std::collections::HashSet::new(),
            moved_to: HashMap::new(),
            found: None,
            awaiting: Vec::new(),
            proposals: 100,
            open_composers: Vec::new(),
            quitting: false,
            leaving: false,
            closing: false,
            restore_composers,
            carried,
            replying: Default::default(),
            holding: HashMap::new(),
            history: Default::default(),
            undo_tokens: Vec::new(),
            redo_tokens: Vec::new(),
            tokens: 0,
            undoing: Vec::new(),
            after_moves: Vec::new(),
            places: olo_kit::history::History::new(Visit { place, thread: None }),
            question,
            turns,
            answering: None,
            asks: 0,
            composers: Vec::new(),
            notifier: None,
            reveal: None,
            notice: None,
            deleting: None,
            loaded_n: 0,
            book_edits: 0,
            quiet_open: restored,
            _watch: None,
            due: Due::default(),
            active: true,
        };
        v.reading.expanded.extend(expanded);
        v
    }

    fn load(&mut self, cx: &mut Cx<Self>) {
        if self.loads > 0 && self.loading_in_flight() {
            self.reading_again = true;
            return;
        }
        self.loads += 1;
        let n = self.loads;
        let store = self.store.clone();
        let t = now();
        cx.work(
            move || {
                let accounts = accounts();
                let mut kept = store.load(&accounts);
                let snoozed = store.snoozed();
                let drafts = store.drafts();
                olo_mail::store::add_local_drafts(&mut kept, &drafts);
                let book = Arc::new(Book::new(kept, &snoozed, t));
                (accounts, book, snoozed, drafts)
            },
            move |(accounts, book, snoozed, drafts)| Msg::Loaded(n, accounts, book, snoozed, drafts),
        );
    }

    fn loading_in_flight(&self) -> bool {
        self.loaded_n != self.loads
    }

    /// Retire state tied to a previous save before following repaired
    /// Message-IDs or applying local changes to the incoming book.
    fn install_book(&mut self, book: Arc<Book>) -> bool {
        let reaches: HashMap<_, _> = book.accounts.iter().map(|m| (m.account.id(), m.reach.clone())).collect();
        let moved = reaches != self.reaches;
        let same = |a: &String| reaches.get(a).is_some_and(|r| self.reaches.get(a) == Some(r));
        // A new inbox at the same address can reuse the old Message-IDs.
        if self.reaches.iter().any(|(a, r)| reaches.get(a) != Some(r)) {
            let kept = |key: &String| self.book.letter(key).is_some_and(|i| same(&self.book.accounts[self.book.letters[i].account].account.id()));
            self.choice.keys.retain(kept);
            self.choice.anchor = self.choice.anchor.take().filter(kept);
            self.choice.cursor = self.choice.cursor.take().filter(kept);
            self.selected = self.selected.take().filter(kept);
            if self.selected.is_none() {
                self.reading = reader::Reading::default();
            } else {
                let r = &self.reading;
                let old: Vec<_> = r.bodies.keys().chain(r.failed.keys()).chain(r.asked.iter()).chain(r.read_at.keys()).filter(|k| !kept(k)).cloned().collect();
                for k in old {
                    self.reading.forget(&k);
                }
                self.reading.compose_after = self.reading.compose_after.take().filter(|(key, _)| kept(key));
            }
            self.history.clear();
            self.undo_tokens.clear();
            self.redo_tokens.clear();
            self.moved_to.clear();
            self.found = None;
        }
        self.workers.retain(|a, _| same(a));
        self.lives.retain(|(a, _)| same(a));
        self.pending.retain(|p| reaches.get(&p.account) == Some(&p.reach) && (p.reach.is_some() || !p.account.starts_with("imap:")));
        self.book_edits += 1;
        if let Some(key) = &self.selected
            && book.letter(key).is_none()
            && let Some(repaired) = self.reading.follow(key, &self.book, &book)
        {
            self.choice.replace(key, &repaired);
            self.selected = Some(repaired);
            self.places.update(Visit { place: self.settings.place.clone(), thread: self.selected.clone() });
        }
        self.book = if self.pending.is_empty() {
            book
        } else {
            let mut book = Arc::unwrap_or_clone(book);
            for pending in &self.pending {
                apply(&mut book, &pending.ops);
            }
            Arc::new(book)
        };
        self.reaches = reaches;
        moved
    }

    fn connect(&mut self, cx: &mut Cx<Self>) {
        self.served = service::running(&self.store);
        if self.served {
            // (The service keeps them in step: two watches of one
            // account were two syncs of everything.)
            self.lives.clear();
        }
        for a in self.accounts.clone() {
            let id = a.id();
            if !self.workers.contains_key(&id) {
                let reach = self.reaches.get(&id).cloned().flatten();
                self.workers.insert(id.clone(), Worker::start(a.clone(), self.store.clone(), reach));
            }
            if !self.served && !self.lives.iter().any(|(x, _)| *x == id) {
                let send = cx.messenger();
                let told = id.clone();
                let reach = self.reaches.get(&id).cloned().flatten();
                self.lives.push((
                    id,
                    Live::start(a.clone(), self.store.clone(), reach.clone(), move |t| {
                        send.send(Msg::Told(told.clone(), reach.clone(), t));
                    }),
                ));
            }
        }
        // What's kept followed: a sync's, the service's, another window's.
        let changed = cx.messenger();
        let mut paths = self.store.watched(&self.accounts);
        if !self.demo {
            paths.extend(olo_mail::watched());
        }
        let accounts_files = olo_mail::watched();
        self._watch = olo_kit::watch::watch(paths, move |what| {
            if what.iter().any(|p| accounts_files.contains(p)) {
                changed.send(Msg::Accounts);
            } else {
                changed.send(Msg::Kept);
            }
        });
    }

    /// The conversations the window shows, worked out again: the place's,
    /// or what a search finds there (and what the servers found for it,
    /// whatever its words say where a list can see them).
    pub fn refresh(&mut self, cx: &mut Cx<Self>) {
        let rows = if self.finding.is_empty() {
            self.book.list(&self.settings.place)
        } else {
            let query = Query::parse(&self.finding);
            let mut rows = self.book.find(&self.settings.place, &query);
            if let Some((words, keys)) = &self.found
                && *words == self.found_for()
            {
                for t in keys.iter().filter_map(|k| self.book.thread(k)) {
                    if !rows.contains(&t) && self.book.found_belongs(t, &self.settings.place, &query) {
                        rows.push(t);
                    }
                }
                rows.sort_by_key(|&t| std::cmp::Reverse(self.book.threads[t].latest));
            }
            rows
        };
        if *self.rows != rows {
            self.row_of.clear();
            self.row_of.resize(self.book.threads.len(), None);
            for (i, &thread) in rows.iter().enumerate() {
                self.row_of[thread] = Some(i);
            }
            self.rows = Rc::new(rows);
            self.rows_version += 1;
        }
        // After a search, sync or move, only rows still shown can be
        // acted on. Seeing the last remaining row doesn't mark it read.
        let quiet = self.quiet_open;
        if !self.loading {
            let mut choice = std::mem::take(&mut self.choice);
            choice.retain(self);
            self.choice = choice;
            let open = self.choice.single();
            if self.selected != open {
                self.selected = open;
                self.reading.thread = None;
                self.quiet_open = true;
            }
        }
        self.read_open(cx);
        self.quiet_open = quiet;
        self.wake_when_due(cx);
        cx.invalidate();
    }

    /// The conversation chosen.
    pub fn thread(&self) -> Option<&Thread> {
        self.selected.as_ref().and_then(|k| self.thread_index(k)).map(|i| &self.book.threads[i])
    }

    fn thread_index(&self, key: &str) -> Option<usize> {
        self.book.thread_of(self.book.letter(key)?)
    }

    fn row(&self, key: &str) -> Option<usize> {
        let t = self.thread_index(key)?;
        self.row_of.get(t).copied().flatten()
    }

    fn shown_key(&self, key: &str) -> Option<&String> {
        self.row(key).map(|row| &self.book.threads[self.rows[row]].key)
    }

    fn row_of_selected(&self) -> Option<usize> {
        self.row(self.selected.as_ref()?)
    }

    /// Choose `place` (a visit, for Go ▸ Back).
    pub fn choose_place(&mut self, place: Place, cx: &mut Cx<Self>) {
        if place == self.settings.place && self.finding.is_empty() {
            self.sidebar_pane.show_rest();
            cx.invalidate();
            return;
        }
        self.settings.place = place.clone();
        self.save();
        if !self.finding.is_empty() {
            self.search.update(cx, |f, cx| f.set_text("", cx));
            self.finding.clear();
        }
        self.selected = None;
        self.choice = list::Choice::default();
        self.places.visit(Visit { place, thread: None });
        self.sidebar_pane.show_rest();
        self.list_pane.show_pane();
        self.list_scroll.set_offset_once_laid_out(cx, olo_kit::point(olo_kit::px(0.0), olo_kit::px(0.0)));
        self.refresh(cx);
    }

    /// Choose a conversation alone (None: none): the reader shows it, its
    /// unread marked read.
    pub fn select(&mut self, key: Option<String>, cx: &mut Cx<Self>) {
        self.choice = list::Choice::one(key.clone());
        self.open(key, cx);
        cx.invalidate();
    }

    /// Apply the kit's selection rules to the rows on screen. Moving
    /// the cursor or narrowing a range to one row never marks mail read.
    pub fn choose(&mut self, f: impl FnOnce(&mut olo_kit::list::ListState, usize), cx: &mut Cx<Self>) {
        let mut l = self.choice.state(self);
        f(&mut l, self.rows.len());
        self.choice = list::Choice::of(self, &l);
        self.focus.focus(cx);
        self.reading.selection = None;
        let quiet = self.quiet_open;
        self.quiet_open = true;
        self.open(self.choice.single(), cx);
        self.quiet_open = quiet;
        if let Some(row) = l.cursor {
            list::reveal(self, row);
        }
        cx.invalidate();
    }

    /// In list order, including when just one row is highlighted.
    pub fn chosen_threads(&self) -> Vec<&Thread> {
        let mut rows: Vec<_> = self.choice.keys.iter().filter_map(|k| self.row(k)).collect();
        rows.sort_unstable();
        rows.into_iter().map(|i| &self.book.threads[self.rows[i]]).collect()
    }

    /// The conversation of `key` opened in the reader (None: none), what's
    /// chosen left as it is.
    fn open(&mut self, key: Option<String>, cx: &mut Cx<Self>) {
        if self.selected == key {
            return;
        }
        self.selected = key.clone();
        self.places.update(Visit { place: self.settings.place.clone(), thread: key });
        self.reading.thread = None;
        self.reader_scroll.set_offset_once_laid_out(cx, olo_kit::point(olo_kit::px(0.0), olo_kit::px(0.0)));
        self.read_open(cx);
        if let Some(row) = self.row_of_selected() {
            list::reveal(self, row);
        }
        cx.invalidate();
    }

    /// A conversation chosen to look at, not to read (one the assistant
    /// points to): nothing in it marked read.
    pub fn look(&mut self, key: Option<String>, cx: &mut Cx<Self>) {
        self.quiet_open = true;
        self.select(key, cx);
        self.quiet_open = false;
    }

    /// Whether the reader shows (not the list alone in a narrow window).
    fn reader_shown(&self) -> bool {
        !(self.list_pane.alone() && self.list_pane.showing())
    }

    /// The conversation open read: which of its messages show whole (the
    /// newest, and those unread), each read whole; those unread marked
    /// read, where it's opened to be read: the reader showing it, and not
    /// a look (the assistant's), the next chosen after an archive, or a
    /// step past while the reader's hidden.
    fn read_open(&mut self, cx: &mut Cx<Self>) {
        let Some(t) = self.thread().cloned() else { return };
        if self.reading.thread.as_deref() != Some(t.key.as_str()) {
            self.reading.open(&self.book, &t);
            if t.unread > 0 && !self.quiet_open && self.reader_shown() {
                self.act_quietly(&t, Action::Read(true), cx);
            }
        }
        let want: Vec<String> = t.letters.iter().map(|&l| self.book.letters[l].key.clone()).filter(|k| self.reading.expanded.contains(k)).collect();
        for key in want {
            self.read_whole(&key, cx);
        }
    }

    /// A letter read whole (its account's worker: what's kept, else its
    /// server), and made blocks, off the UI thread.
    pub fn read_whole(&mut self, key: &str, cx: &mut Cx<Self>) {
        if self.reading.bodies.contains_key(key) || self.reading.asked.contains(key) {
            return;
        }
        let Some(li) = self.book.letter(key) else { return };
        let l = &self.book.letters[li];
        let a = &self.book.accounts[l.account];
        let Some(copy) = l.copies.iter().find(|c| c.uid > 0) else {
            // (A draft kept only here: its words from its record, made a
            // message on a worker.)
            if let Some(d) = self.drafts.iter().find(|d| d.id == l.s.id && a.account.is(&d.account)).cloned() {
                let from = a.account.address.clone();
                self.reading.asked.insert(key.to_owned());
                let rev = local_revision(&d);
                self.reading.read_at.insert(key.to_owned(), rev);
                self.reading.fresh.remove(key);
                let k = key.to_owned();
                cx.work(move || Arc::new(reader::Read::of(olo_mail::compose::draft(&d.outgoing(&from)))), move |read| Msg::Whole(k, rev, Ok(read)));
            }
            return;
        };
        let Some((folder, validity)) = a.folders.get(copy.folder).map(|f| (f.name.clone(), f.validity)) else { return };
        let Some(worker) = self.workers.get(&a.account.id()) else { return };
        let copy_uid = copy.uid;
        self.reading.asked.insert(key.to_owned());
        self.reading.read_at.insert(key.to_owned(), u64::from(copy.uid));
        let fresh = self.reading.fresh.remove(key);
        let send = cx.messenger();
        let k = key.to_owned();
        let (id, reach) = (a.account.id(), self.reaches.get(&a.account.id()).cloned().flatten());
        worker.ask(Job::Whole {
            folder,
            validity,
            uid: copy.uid,
            key: key.to_owned(),
            fresh,
            reply: Box::new(move |r| {
                let read = r.map(|raw| Arc::new(reader::Read::of(raw)));
                send.send(Msg::Bound(id, reach, Box::new(Msg::Whole(k, u64::from(copy_uid), read))));
            }),
        });
    }

    /// The account of an address's mailboxes, by name, of a role.
    fn folder_of(&self, account: usize, role: Role) -> Option<String> {
        let a = self.book.accounts.get(account)?;
        let i = if role == Role::Archive { a.archive()? } else { a.role(role)? };
        Some(a.folders[i].name.clone())
    }

    /// What doing `action` to conversation `t` takes: each step, as Edit
    /// ▸ Undo would do it. Err: why it can't be done.
    fn plan(&self, t: &Thread, action: &Action) -> Result<Vec<What>, String> {
        let a = &self.book.accounts[t.account];
        let id = a.account.id();
        let gmail = a.account.provider == Provider::Gmail;
        let letters = || t.letters.iter().map(|&l| &self.book.letters[l]);
        let name = |f: usize| a.folders.get(f).map(|x| x.name.clone()).unwrap_or_default();
        let validity = |f: usize| a.folders.get(f).map_or(0, |x| x.validity);
        let role_of = |f: usize| a.folders.get(f).map_or(Role::Other, |x| x.role);
        let flag = |flag: &'static str, on: bool, which: &dyn Fn(&olo_mail::book::Letter) -> bool| -> Vec<What> {
            let chosen: Vec<&olo_mail::book::Letter> = letters().filter(|l| which(l)).collect();
            // (Only copies not so already: taken back, each is put back as
            // it was, not every copy the other way: Astra's review.)
            let so = |c: &olo_mail::book::Copy| if flag == "\\Flagged" { c.flagged } else { c.seen };
            let changing: Vec<(String, u32, u32)> = chosen
                .iter()
                .flat_map(|l| {
                    let copies: Vec<(String, u32, u32)> = l.copies.iter().filter(|c| c.uid > 0 && (gmail || so(c) != on)).map(|c| (name(c.folder), validity(c.folder), c.uid)).collect();
                    if gmail { copies.into_iter().take(1).collect::<Vec<_>>() } else { copies }
                })
                .collect();
            if chosen.is_empty() || changing.is_empty() {
                return Vec::new();
            }
            vec![What::Flag { account: id.clone(), flag, on, targets: changing, letters: chosen.iter().map(|l| l.key.clone()).collect() }]
        };
        // Letters in the mailboxes `from` says moved to `to`.
        let moving = |from: &dyn Fn(usize) -> bool, to: &str, copy: bool| -> Vec<What> {
            let mut by_folder: Vec<(usize, Vec<&olo_mail::book::Letter>)> = Vec::new();
            for l in letters() {
                for c in l.copies.iter().filter(|c| from(c.folder) && name(c.folder) != to) {
                    // (Gmail: one move a letter does it, wherever from.)
                    if gmail && by_folder.iter().any(|(_, ls)| ls.iter().any(|x| x.key == l.key)) {
                        continue;
                    }
                    match by_folder.iter_mut().find(|(f, _)| *f == c.folder) {
                        Some((_, ls)) => ls.push(l),
                        None => by_folder.push((c.folder, vec![l])),
                    }
                }
            }
            // (Gmail's labels the letters had, each with its own letters:
            // put back if a move to the trash, which takes them all, is
            // taken back.)
            let mut labels: Vec<(String, Vec<String>)> = Vec::new();
            if gmail {
                for l in letters().filter(|l| !l.s.id.is_empty()) {
                    for c in l.copies.iter().filter(|c| role_of(c.folder) == Role::Other) {
                        match labels.iter_mut().find(|(n, _)| *n == name(c.folder)) {
                            Some((_, ids)) => ids.push(l.s.id.clone()),
                            None => labels.push((name(c.folder), vec![l.s.id.clone()])),
                        }
                    }
                }
            }
            by_folder
                .into_iter()
                .map(|(f, ls)| What::Move {
                    account: id.clone(),
                    from: name(f),
                    validity: validity(f),
                    to: to.to_owned(),
                    uids: ls.iter().filter_map(|l| l.copies.iter().find(|c| c.folder == f).map(|c| c.uid)).filter(|u| *u > 0).collect(),
                    ids: ls.iter().map(|l| l.s.id.clone()).filter(|i| !i.is_empty()).collect(),
                    letters: ls.iter().map(|l| l.key.clone()).collect(),
                    copy,
                    labels: labels.clone(),
                })
                .collect()
        };
        let need = |role: Role, what: &str| self.folder_of(t.account, role).ok_or_else(|| olo_kit::tr!("{} has no {} mailbox.", a.account.address, what));
        Ok(match action {
            Action::Read(on) => flag("\\Seen", *on, &|l| l.s.flags.seen != *on),
            Action::Star(true) => {
                let newest = self.book.newest(t).key.clone();
                flag("\\Flagged", true, &|l| l.key == newest && !l.s.flags.flagged)
            }
            Action::Star(false) => flag("\\Flagged", false, &|l| l.s.flags.flagged),
            Action::Archive => {
                let to = need(Role::Archive, "Archive")?;
                moving(&|f| role_of(f) == Role::Inbox, &to, false)
            }
            Action::Trash => {
                // (A draft kept only here: its record let go of, kept for
                // Undo; the server can't find it to move: Astra's review.
                // One with a copy there, moved, and its record let go of
                // too, or it came back from the draft command.)
                let records: Vec<(String, olo_mail::store::Draft)> =
                    letters().filter(|l| l.s.flags.draft).filter_map(|l| self.drafts.iter().find(|d| d.id == l.s.id && a.account.is(&d.account)).map(|d| (l.key.clone(), d.clone()))).collect();
                let local: Vec<What> = records.iter().map(|(_, d)| What::Draft { draft: Box::new(d.clone()), on: false }).collect();
                let only_here = letters().all(|l| l.copies.iter().all(|c| c.uid == 0));
                if only_here && !local.is_empty() {
                    // (Edited here since it was put on its server (its copy
                    // there hidden by these words): that copy to the trash
                    // too, by where it was put, the record after it, or the
                    // old words came back: Astra's and Neon's reviews.)
                    let mut out = Vec::new();
                    for (key, d) in &records {
                        // (Only where the account is still the saved version
                        // it was put on: else its copy there is left, the
                        // record here let go of all the same.)
                        if let Some(old) = &d.server
                            && self.reaches.get(&old.account) == Some(&old.reach)
                            && let Some(ai) = self.book.account(&old.account)
                            && let Some(trash) = self.folder_of(ai, Role::Trash)
                        {
                            out.push(What::Move {
                                account: old.account.clone(),
                                from: old.folder.clone(),
                                validity: old.validity,
                                to: trash,
                                uids: vec![old.uid],
                                ids: vec![d.id.clone()],
                                letters: vec![key.clone()],
                                copy: false,
                                labels: Vec::new(),
                            });
                        }
                    }
                    out.extend(local);
                    out
                } else {
                    let to = need(Role::Trash, "Trash")?;
                    let mut out = moving(&|f| !matches!(role_of(f), Role::Trash | Role::Virtual), &to, false);
                    out.extend(local);
                    out
                }
            }
            Action::MoveTo(to) => {
                // Out of the mailbox shown, where it's this conversation's
                // account's (a folder of the person's: that one, never
                // every folder of its role); else out of the inbox, the
                // archive or All Mail.
                // (The mailbox shown only where the conversation is in it:
                // shown another, nothing was moved and it said "It was so
                // already"; in none of the usual ones, out of those of the
                // person's it's in: Neon's review.)
                let here = match &self.settings.place {
                    Place::Folder { account, folder } if a.account.is(account) => {
                        a.folders.iter().position(|x| x.name == *folder).filter(|&h| letters().any(|l| l.copies.iter().any(|c| c.folder == h)))
                    }
                    _ => None,
                };
                match here {
                    Some(h) => moving(&|f| f == h, to, false),
                    None => {
                        let usual = moving(&|f| matches!(role_of(f), Role::Inbox | Role::Archive | Role::All), to, false);
                        if usual.is_empty() { moving(&|f| role_of(f) == Role::Other, to, false) } else { usual }
                    }
                }
            }
            Action::ToInbox => {
                let to = need(Role::Inbox, "Inbox")?;
                // (Gmail's archive put back: a copy into the inbox, All
                // Mail keeping it; out of the trash, moved.)
                let mut out = moving(&|f| matches!(role_of(f), Role::Trash | Role::Junk) || !gmail && matches!(role_of(f), Role::Archive | Role::Other), &to, false);
                if gmail && !self.book.in_role(t, Role::Inbox) && !self.book.in_role(t, Role::Trash) {
                    out.extend(moving(&|f| role_of(f) == Role::All, &to, true));
                }
                out
            }
            // (One without a Message-ID can't be found again to wake: said
            // now, not "snoozed" and lost: Astra's review.)
            Action::Snooze(_) if letters().all(|l| l.s.id.is_empty()) => {
                return Err(olo_kit::words::tr("This conversation can’t be snoozed: its messages have no Message-ID to find them by again.").into());
            }
            Action::Snooze(until) => vec![What::Snooze {
                snooze: Snooze {
                    account: id.clone(),
                    ids: letters().map(|l| l.s.id.clone()).filter(|i| !i.is_empty()).collect(),
                    until: *until,
                    at: now(),
                    subject: t.subject.clone(),
                    reach: a.reach.clone(),
                },
                on: true,
            }],
            Action::Wake => match self.snoozed.iter().find(|s| s.account.eq_ignore_ascii_case(&id) && s.reach == a.reach && letters().any(|l| s.ids.contains(&l.s.id))) {
                Some(s) => vec![What::Snooze { snooze: s.clone(), on: false }],
                None => Vec::new(),
            },
            Action::Delete => Vec::new(),
        })
    }

    /// What takes `what` back.
    fn inverse(&self, what: &What) -> What {
        match what.clone() {
            What::Flag { account, flag, on, targets, letters } => What::Flag { account, flag, on: !on, targets, letters },
            What::Move { account, from, to, ids, letters, copy, labels, .. } => {
                let gmail = self.accounts.iter().any(|a| a.is(&account) && a.provider == Provider::Gmail);
                let at = self.book.account(&account);
                let all = at.and_then(|i| self.folder_of(i, Role::All));
                let trash = at.and_then(|i| self.folder_of(i, Role::Trash));
                // (Gmail's archive taken back is a copy into the inbox;
                // that taken back, a move out of it again.)
                let back_copy = gmail && !copy && all.as_deref() == Some(to.as_str());
                let back = What::Move {
                    account: account.clone(),
                    from: to.clone(),
                    validity: 0,
                    to: from.clone(),
                    uids: Vec::new(),
                    ids: ids.clone(),
                    letters: letters.clone(),
                    copy: back_copy,
                    labels: Vec::new(),
                };
                // (Gmail's trash takes every label: taken back, each put
                // back too, a copy into it.)
                if gmail && !copy && trash.as_deref() == Some(to.as_str()) && labels.iter().any(|(l, _)| *l != from) {
                    let mut steps = vec![back];
                    for (l, on) in labels.iter().filter(|(l, _)| *l != from) {
                        steps.push(What::Move {
                            account: account.clone(),
                            from: from.clone(),
                            validity: 0,
                            to: l.clone(),
                            uids: Vec::new(),
                            ids: on.clone(),
                            letters: letters.iter().filter(|k| self.book.letter(k).is_some_and(|i| on.contains(&self.book.letters[i].s.id))).cloned().collect(),
                            copy: true,
                            labels: Vec::new(),
                        });
                    }
                    return What::Steps(steps);
                }
                back
            }
            What::Draft { draft, on } => What::Draft { draft, on: !on },
            What::Snooze { snooze, on } => What::Snooze { snooze, on: !on },
            What::Steps(steps) => What::Steps(steps.iter().rev().map(|s| self.inverse(s)).collect()),
        }
    }

    /// `what` done: shown at once (the book changed here, and on every
    /// book read until the server's done), then sent to the server. Its
    /// jobs (each told back by `Msg::Done`). Err: nothing could be sent
    /// (a letter not yet numbered where it went, its account's connection
    /// gone): nothing shown either (shown, it stayed so, never sent).
    fn perform(&mut self, what: &What, cx: &mut Cx<Self>) -> Result<Vec<u64>, String> {
        if let What::Steps(steps) = what {
            let mut jobs = Vec::new();
            for s in steps.clone() {
                match self.perform(&s, cx) {
                    Ok(j) => jobs.extend(j),
                    // (A later step that couldn't be sent, after earlier ones
                    // were: told as a job gone wrong, so what waits on them
                    // (a card) hears it, not "done": Astra's review.)
                    Err(e) if !jobs.is_empty() => {
                        self.jobs += 1;
                        let job = self.jobs;
                        cx.send(Msg::Done(job, Err(e)));
                        jobs.push(job);
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            return Ok(jobs);
        }
        let mut ops = Vec::new();
        let mut jobs: Vec<u64> = Vec::new();
        match what {
            What::Flag { account, flag, on, targets, letters } => {
                for l in letters {
                    ops.push(match *flag {
                        "\\Flagged" => Op::Flags { letter: l.clone(), seen: None, flagged: Some(*on) },
                        _ => Op::Flags { letter: l.clone(), seen: Some(*on), flagged: None },
                    });
                }
                let mut by_folder: Vec<(String, u32, Vec<u32>)> = Vec::new();
                for (f, validity, uid) in targets {
                    match by_folder.iter_mut().find(|(x, _, _)| x == f) {
                        Some((_, _, uids)) => uids.push(*uid),
                        None => by_folder.push((f.clone(), *validity, vec![*uid])),
                    }
                }
                for (folder, validity, uids) in by_folder {
                    jobs.extend(self.send_act(account, Act::Flag { folder, validity, uids, flag: flag.to_string(), on: *on }, cx));
                }
            }
            What::Move { account, from, validity, to, uids, ids, letters, copy, .. } => {
                let gmail = self.accounts.iter().any(|a| a.is(account) && a.provider == Provider::Gmail);
                let to_trash = self.book.account(account).and_then(|i| self.folder_of(i, Role::Trash)).as_deref() == Some(to.as_str());
                for l in letters {
                    if gmail && to_trash {
                        // (Gmail's trash: out of every label.)
                        if let Some(li) = self.book.letter(l) {
                            let a = self.book.letters[li].account;
                            for c in self.book.letters[li].copies.clone() {
                                ops.push(Op::Move { letter: l.clone(), from: self.book.accounts[a].folders.get(c.folder).map(|f| f.name.clone()), to: None });
                            }
                        }
                        ops.push(Op::Move { letter: l.clone(), from: None, to: Some(to.clone()) });
                    } else {
                        ops.push(Op::Move { letter: l.clone(), from: (!copy).then(|| from.clone()), to: Some(to.clone()) });
                    }
                }
                let mut acts: Vec<(Act, Option<Tracking>)> = Vec::new();
                if uids.len() == letters.len() && !uids.is_empty() {
                    acts.push((Act::Move { from: from.clone(), validity: *validity, uids: uids.clone(), to: to.clone(), copy: *copy }, None));
                } else {
                    // (Each letter where its move's answer said it went
                    // (COPYUID), every one, kept by the key it had: looked
                    // for by Message-ID, another message of that id there was
                    // taken, and two made it no move at all (Astra's
                    // review); read again since, an id-less one's key is
                    // another. By Message-ID only those it didn't say of.)
                    let mapped: Vec<(String, u32, u32, String)> =
                        letters.iter().filter_map(|l| self.moved_to.get(l).filter(|(f, ..)| f == from).map(|(_, v, u, mid)| (l.clone(), *v, *u, mid.clone()))).collect();
                    let rest: Vec<String> = ids.iter().filter(|id| !mapped.iter().any(|(_, _, _, mid)| mid == *id)).cloned().collect();
                    if !rest.is_empty() {
                        acts.push((Act::MoveIds { from: from.clone(), ids: rest, to: to.clone(), copy: *copy }, None));
                    }
                    let mut numberings: Vec<u32> = mapped.iter().map(|(_, v, _, _)| *v).collect();
                    numberings.dedup();
                    for v in numberings {
                        let these: Vec<&(String, u32, u32, String)> = mapped.iter().filter(|m| m.1 == v).collect();
                        let tracking = these.iter().map(|(l, _, u, mid)| (l.clone(), *u, mid.clone())).collect();
                        acts.push((Act::Move { from: from.clone(), validity: v, uids: these.iter().map(|m| m.2).collect(), to: to.clone(), copy: *copy }, Some(tracking)));
                    }
                    if acts.is_empty() {
                        return Err(olo_kit::words::tr("where it went isn’t known yet: try again in a moment").into());
                    }
                }
                for (act, tracking) in acts {
                    jobs.extend(self.send_act_tracked(account, act, tracking, cx));
                }
            }
            What::Draft { draft, on } => {
                // (Its record let go of, or put back, here: the book read
                // again after.)
                self.jobs += 1;
                let job = self.jobs;
                let (store, draft, on) = (self.store.clone(), (**draft).clone(), *on);
                cx.work(move || if on { store.save_draft(&draft) } else { store.remove_draft(&draft.id) }.map(|()| Done::default()).map_err(|e| e.to_string()), move |r| Msg::Done(job, r));
                self.draft_jobs.insert(job);
                jobs.push(job);
            }
            What::Snooze { snooze, on } => {
                self.snoozed.retain(|s| !(s.account == snooze.account && s.reach == snooze.reach && s.ids == snooze.ids));
                if *on {
                    self.snoozed.push(snooze.clone());
                }
                // (Read afresh and written while held: a snooze the service
                // woke meanwhile isn't put back, nor another's change lost;
                // and in the order made, one after another: a snooze and
                // its Undo at once wrote the other way round, and the snooze
                // came back: Astra's review.)
                self.jobs += 1;
                let job = self.jobs;
                self.snoozes(job, snooze.clone(), *on, cx);
                jobs.push(job);
                self.book_edits += 1;
                Arc::make_mut(&mut self.book).snooze(&self.snoozed);
            }
            What::Steps(_) => {}
        }
        if jobs.is_empty() {
            return Err(olo_kit::words::tr("That isn’t on its server yet: try again in a moment.").into());
        }
        self.book_edits += 1;
        apply(Arc::make_mut(&mut self.book), &ops);
        if !ops.is_empty()
            && let What::Flag { account, .. } | What::Move { account, .. } = what
        {
            let reach = self.reaches.get(account).cloned().flatten();
            self.pending.push(Pending { account: account.clone(), reach, jobs: jobs.clone(), ops });
        }
        Ok(jobs)
    }

    /// A snooze written (`on`), or let go of, after those asked before it:
    /// one thread writes them all, in turn.
    fn snoozes(&mut self, job: u64, snooze: Snooze, on: bool, cx: &mut Cx<Self>) {
        let tx = self.snooze_tx.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<(u64, Snooze, bool, Messenger<Msg>)>();
            let store = self.store.clone();
            let _ = std::thread::Builder::new().name("mail-snoozes".into()).spawn(move || {
                for (job, snooze, on, send) in rx {
                    let r = store
                        .change_snoozed(|all| {
                            all.retain(|s| !(s.account == snooze.account && s.reach == snooze.reach && s.ids == snooze.ids));
                            if on {
                                all.push(snooze);
                            }
                        })
                        .map(|_| Done::default())
                        .map_err(|e| e.to_string());
                    send.send(Msg::Done(job, r));
                }
            });
            tx
        });
        let _ = tx.send((job, snooze, on, cx.messenger()));
    }

    /// A change sent to an account's worker (by the account's id), its
    /// answer told as a job of its own: that job. None: there's no worker
    /// for it.
    fn send_act(&mut self, account: &str, act: Act, cx: &mut Cx<Self>) -> Option<u64> {
        self.send_act_tracked(account, act, None, cx)
    }

    /// [`Self::send_act`], a move's letters said (`tracking`: each one's
    /// key, its UID where it's moved from, its Message-ID) rather than
    /// found in the book by their UIDs: a move taken back after the book
    /// was read again keeps the key the step has, so Redo finds it
    /// (Astra's and Neon's reviews).
    fn send_act_tracked(&mut self, account: &str, act: Act, tracking: Option<Tracking>, cx: &mut Cx<Self>) -> Option<u64> {
        let worker = self.workers.get(account)?;
        self.jobs += 1;
        let job = self.jobs;
        // (Where the letters moved go: kept by their keys when the answer
        // says, every one's, to take the move back by. Of the mailbox moved
        // from only: a UID of another mailbox is another message: Neon's
        // review.)
        let moving = match &act {
            Act::Move { from, uids, to, .. } => {
                let letters: Vec<(String, u32, String)> = tracking.unwrap_or_else(|| {
                    uids.iter()
                        .filter_map(|u| {
                            self.book
                                .letters
                                .iter()
                                .find(|l| {
                                    let a = &self.book.accounts[l.account];
                                    a.account.is(account) && l.copies.iter().any(|c| c.uid == *u && a.folders.get(c.folder).is_some_and(|f| f.name == *from))
                                })
                                .map(|l| (l.key.clone(), *u, l.s.id.clone()))
                        })
                        .collect()
                });
                (!letters.is_empty()).then(|| (to.clone(), letters))
            }
            _ => None,
        };
        let send = cx.messenger();
        let (id, reach) = (account.to_owned(), self.reaches.get(account).cloned().flatten());
        worker.ask(Job::Act {
            act,
            reply: Box::new(move |r| {
                let bound = |m: Msg| Msg::Bound(id, reach, Box::new(m));
                send.send(bound(Msg::Done(
                    job,
                    r.map(|mut d| {
                        if let Some((to, letters)) = &moving {
                            d.moved.retain(|(old, _)| letters.iter().any(|(_, u, _)| u == old));
                            d.moved_keys = letters.iter().filter_map(|(k, u, mid)| d.moved.iter().find(|(old, _)| old == u).map(|(_, new)| (k.clone(), to.clone(), *new, mid.clone()))).collect();
                        }
                        d
                    }),
                )));
            }),
        });
        Some(job)
    }

    /// `action` done to the conversations of `keys`: each step shown at
    /// once and sent after; Undo takes them all back together. What it
    /// takes out of the place shown, the next below is chosen in its
    /// place (to look at: nothing marked read by it). Its jobs (none:
    /// nothing to do, it's so already). Err: it can't be done (why, said).
    pub fn act(&mut self, keys: &[String], action: Action, cx: &mut Cx<Self>) -> Result<Vec<u64>, String> {
        if action == Action::Delete {
            self.ask_delete(keys, cx);
            return Ok(Vec::new());
        }
        let threads: Vec<Thread> = keys.iter().filter_map(|k| self.thread_index(k)).map(|i| self.book.threads[i].clone()).collect();
        if threads.is_empty() {
            return Err(olo_kit::words::tr("That conversation isn’t here any more.").into());
        }
        let mut steps = Vec::new();
        // A folder name belongs to one account. A command can arrive
        // after the menu opened, or directly from an agent.
        if let Action::MoveTo(to) = &action {
            let account = threads[0].account;
            if threads.iter().any(|t| t.account != account) || !self.book.accounts[account].folders.iter().any(|f| f.name == *to && !matches!(f.role, Role::Drafts | Role::Sent)) {
                let why = olo_kit::words::tr("Choose a folder in the same account as the selected conversations.").to_owned();
                self.say(why.clone(), cx);
                return Err(why);
            }
        }
        for t in &threads {
            match self.plan(t, &action) {
                Ok(s) => steps.extend(s),
                Err(why) => {
                    self.say(why.clone(), cx);
                    return Err(why);
                }
            }
        }
        if steps.is_empty() {
            return Ok(Vec::new());
        }
        // (The next one chosen, where this one leaves the place.)
        let chose = |t: &Thread| self.choice.keys.contains(&t.key);
        let next = if action.removes() && threads.iter().any(chose) { self.next_after(keys) } else { None };
        let left = threads.iter().any(chose);
        let mut jobs = Vec::new();
        let mut done = Vec::new();
        let mut failed = None;
        // (A draft's record let go of only once its copies on the servers
        // are in the trash.)
        let (drafts, servers): (Vec<What>, Vec<What>) = steps.iter().cloned().partition(|s| matches!(s, What::Draft { on: false, .. }));
        for s in &servers {
            match self.perform(s, cx) {
                Ok(j) => {
                    jobs.extend(j);
                    done.push(s.clone());
                }
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        if failed.is_none() && !drafts.is_empty() {
            if jobs.is_empty() {
                for s in &drafts {
                    match self.perform(s, cx) {
                        Ok(j) => jobs.extend(j),
                        Err(e) => failed = Some(e),
                    }
                }
            } else {
                self.after_moves.push((jobs.clone(), drafts.clone(), false));
            }
            done.extend(drafts);
        }
        if done.is_empty() {
            let e = failed.unwrap_or_default();
            self.say(e.clone(), cx);
            return Err(e);
        }
        let verb = olo_kit::words::tr(action.name());
        let name = if threads.len() == 1 { format!("{verb} “{}”", threads[0].subject) } else { olo_kit::tr!("{} ({})", verb, threads.len()) };
        let back: Vec<What> = done.iter().rev().map(|s| self.inverse(s)).collect();
        self.record(olo_kit::undo::Purpose::Do, name.clone(), What::batch(back));
        if action.removes() {
            if let Some(n) = next {
                self.look(Some(n), cx);
            } else if left {
                self.selected = None;
                self.choice = list::Choice::default();
            }
            // (Taken back by Message-ID: one with none only by where the
            // server says it went, which it may not: no promise made.)
            let sure = done.iter().flat_map(What::steps).all(|s| match s {
                What::Move { ids, letters, .. } => ids.len() == letters.len(),
                _ => true,
            });
            self.say(if sure { olo_kit::tr!("{}. ⌘Z takes it back.", name) } else { olo_kit::tr!("{}.", name) }, cx);
        }
        self.refresh(cx);
        // (Part of it not done: said, and the asker told (a card's not
        // said done for what wasn't: Astra's and Neon's reviews); what was
        // done stays, Edit ▸ Undo's to take back.)
        if let Some(e) = failed {
            let why = olo_kit::tr!("{} (what was done of it, Edit ▸ Undo takes back)", e);
            self.say(why.clone(), cx);
            return Err(why);
        }
        Ok(jobs)
    }

    /// `action` done with nothing to take back (reading a conversation
    /// marks it read).
    fn act_quietly(&mut self, t: &Thread, action: Action, cx: &mut Cx<Self>) {
        if let Ok(steps) = self.plan(t, &action) {
            for s in &steps {
                let _ = self.perform(s, cx);
            }
            self.refresh(cx);
        }
    }

    /// The row after those of `keys` (else the one before them), from
    /// the one open or, of several chosen, the keyboard's.
    fn next_after(&self, keys: &[String]) -> Option<String> {
        let at = self.row_of_selected().or_else(|| {
            let key = self.choice.cursor.as_ref()?;
            self.rows.iter().position(|&t| self.book.threads[t].key == *key)
        })?;
        let gone: std::collections::HashSet<_> = keys.iter().collect();
        let gone = |i: usize| gone.contains(&self.book.threads[i].key);
        self.rows[at + 1..].iter().find(|&&t| !gone(t)).or_else(|| self.rows[..at].iter().rev().find(|&&t| !gone(t))).map(|&t| self.book.threads[t].key.clone())
    }

    /// "Delete for good?": nothing takes it back.
    fn ask_delete(&mut self, keys: &[String], cx: &mut Cx<Self>) {
        // (For good only from the trash shown: in the inbox, a reply there
        // whose earlier letter was in the trash had that one taken for good,
        // and itself left: Astra's review. Elsewhere it goes to the trash.)
        let in_trash: Vec<String> =
            if self.trash_shown() { keys.iter().filter(|k| self.book.thread(k).is_some_and(|i| self.book.in_role(&self.book.threads[i], Role::Trash))).cloned().collect() } else { Vec::new() };
        if in_trash.is_empty() {
            let _ = self.act(keys, Action::Trash, cx);
            return;
        }
        // (The very copies asked about, by their mailbox's numbering: what
        // came to the trash meanwhile isn't taken with them: Astra's
        // review.)
        let doomed = self.doomed(&in_trash);
        self.deleting = Some((in_trash.clone(), doomed));
        let asked = cx.msg_with(|choice: &Option<usize>| Msg::Asked(*choice));
        let what = if in_trash.len() == 1 { olo_kit::words::tr("Delete this conversation for good?").to_owned() } else { olo_kit::tr!("Delete {} conversations for good?", in_trash.len()) };
        olo_kit::widgets::open_alert(cx, "Mail", "warning", &format!("{what}\n\nIt goes from the server's trash, and nothing brings it back."), &["Cancel", "Delete"], asked);
    }

    /// The trash's letters of `keys` gone for good: those numbered there
    /// only (one not yet numbered, just put there, is left: none at all,
    /// and nothing's asked of the server).
    /// The trash's copies of `keys`' conversations, as they're numbered now:
    /// each account's trash, its UIDVALIDITY, and its letters' UIDs there
    /// (those numbered only: one not yet, just put there, is left).
    fn doomed(&self, keys: &[String]) -> Vec<Doomed> {
        let mut out = Vec::new();
        for key in keys {
            let Some(ti) = self.book.thread(key) else { continue };
            let t = &self.book.threads[ti];
            let a = &self.book.accounts[t.account];
            let Some(trash) = a.role(Role::Trash) else { continue };
            let numbered: Vec<(String, u32)> =
                t.letters.iter().filter_map(|&l| self.book.letters[l].copies.iter().find(|c| c.folder == trash && c.uid > 0).map(|c| (self.book.letters[l].key.clone(), c.uid))).collect();
            if !numbered.is_empty() {
                out.push(Doomed { account: a.account.id(), folder: a.folders[trash].name.clone(), validity: a.folders[trash].validity, numbered, reach: a.reach.clone() });
            }
        }
        out
    }

    /// The trash's copies asked about gone for good: those, and only
    /// those, numbered as they were when asked (renumbered since, the
    /// server refuses).
    fn delete_for_good(&mut self, keys: &[String], doomed: Vec<Doomed>, cx: &mut Cx<Self>) {
        for Doomed { account, folder, validity, numbered, reach } in doomed {
            // (The account saved again while it was asked: nothing deleted
            // by numbers that may be another message's now.)
            if self.reaches.get(&account) != Some(&reach) {
                self.say(olo_kit::words::tr("Nothing was deleted: the account was saved again while you were asked."), cx);
                continue;
            }
            let uids: Vec<u32> = numbered.iter().map(|(_, u)| *u).collect();
            if let Some(job) = self.send_act(&account, Act::Delete { folder: folder.clone(), validity, uids }, cx) {
                let ops: Vec<Op> = numbered.iter().map(|(l, _)| Op::Move { letter: l.clone(), from: Some(folder.clone()), to: None }).collect();
                self.book_edits += 1;
                apply(Arc::make_mut(&mut self.book), &ops);
                self.pending.push(Pending { account, reach, jobs: vec![job], ops });
            }
        }
        // (The next to look at: nothing marked read by it: Neon's review.)
        if keys.iter().any(|k| self.choice.keys.contains(k)) {
            let next = self.next_after(keys);
            self.look(next, cx);
        }
        self.refresh(cx);
    }

    /// Whether the trash is what's shown (every account's, or one's).
    pub fn trash_shown(&self) -> bool {
        match &self.settings.place {
            Place::All { of } => *of == Gathered::Trash,
            Place::Folder { account, folder } => self.book.account(account).and_then(|a| self.book.accounts[a].folders.iter().find(|f| f.name == *folder)).is_some_and(|f| f.role == Role::Trash),
        }
    }
    /// The last step taken back (`redo`: one taken back, made again).
    fn undo(&mut self, redo: bool, cx: &mut Cx<Self>) {
        let Some(step) = (if redo { self.history.take_redo() } else { self.history.take_undo() }) else { return };
        if redo {
            self.redo_tokens.pop();
        } else {
            self.undo_tokens.pop();
        }
        self.undo_step(step, redo, cx);
    }

    /// A step of Edit ▸ Undo's taken back (`redo`: made again): its
    /// changes made as they can be, the step that goes the other way
    /// recorded; the jobs out. Nothing of it could be made: it stays where
    /// it was (said why), and None: it was taken off and said "Redone"
    /// over the failure (Astra's review).
    fn undo_step(&mut self, step: olo_kit::undo::Step<(u64, What)>, redo: bool, cx: &mut Cx<Self>) -> Option<Vec<u64>> {
        use olo_kit::undo::Purpose;
        let (token, what) = step.change;
        let steps = what.steps();
        let (mut jobs, mut done, mut wrong) = (Vec::new(), Vec::new(), None);
        for s in &steps {
            match self.perform(s, cx) {
                Ok(j) => {
                    jobs.extend(j);
                    done.push(s.clone());
                }
                Err(e) => wrong = Some(e),
            }
        }
        if done.is_empty() {
            self.record_as(if redo { Purpose::Undo } else { Purpose::Redo }, step.name.clone(), what, token);
            self.say(olo_kit::tr!("It couldn’t be taken back: {}", wrong.unwrap_or_default()), cx);
            return None;
        }
        self.refresh(cx);
        let back: Vec<What> = done.iter().rev().map(|s| self.inverse(s)).collect();
        self.record(if redo { Purpose::Redo } else { Purpose::Undo }, step.name.clone(), What::batch(back));
        match wrong {
            Some(e) => self.say(olo_kit::tr!("It couldn’t all be taken back: {}", e), cx),
            None => self.say(if redo { olo_kit::tr!("Redone: {}.", step.name) } else { olo_kit::tr!("Taken back: {}.", step.name) }, cx),
        }
        Some(jobs)
    }

    /// A step put on Edit ▸ Undo's lists, a number of its own given it:
    /// that number.
    fn record(&mut self, purpose: olo_kit::undo::Purpose, name: String, what: What) -> u64 {
        self.tokens += 1;
        let token = self.tokens;
        self.record_as(purpose, name, what, token);
        token
    }

    fn record_as(&mut self, purpose: olo_kit::undo::Purpose, name: String, what: What, token: u64) {
        use olo_kit::undo::Purpose;
        match purpose {
            Purpose::Do => {
                self.redo_tokens.clear();
                self.undo_tokens.push(token);
            }
            Purpose::Redo => self.undo_tokens.push(token),
            Purpose::Undo => self.redo_tokens.push(token),
        }
        self.history.record(purpose, name, (token, what));
    }

    /// The number of the step Edit ▸ Undo takes back next.
    pub fn undo_top(&self) -> Option<u64> {
        self.history.can_undo().then(|| self.undo_tokens.last().copied()).flatten()
    }

    /// Something said in the status line for a moment.
    pub fn say(&mut self, text: impl Into<String>, cx: &mut Cx<Self>) {
        self.notice = Some((text.into(), Instant::now() + NOTICE));
        self.wake_when_due(cx);
        cx.invalidate();
    }

    /// One timer for what's next: a notice going, a snooze ending.
    fn wake_when_due(&mut self, cx: &mut Cx<Self>) {
        let notice = self.notice.as_ref().map(|(_, until)| *until);
        let t = now();
        let snooze = self.snoozed.iter().filter(|s| s.until > t).map(|s| Instant::now() + Duration::from_secs((s.until - t) as u64)).min();
        let next = [notice, snooze].into_iter().flatten().min();
        self.due.at(next, cx, |v: &mut Mail, cx| v.woken(cx));
    }

    fn woken(&mut self, cx: &mut Cx<Self>) {
        if self.notice.as_ref().is_some_and(|(_, until)| *until <= Instant::now()) {
            self.notice = None;
        }
        // A snooze over: back in the inbox, at the top (the service, where
        // it runs, also marks it unread and tells of it).
        let t = now();
        if self.snoozed.iter().any(|s| s.until <= t) {
            self.book_edits += 1;
            let book = Arc::make_mut(&mut self.book);
            book.now = t;
            book.snooze(&self.snoozed);
        }
        self.refresh(cx);
    }

    /// Keep the entire target until the message arrives. A bare key
    /// from an older notification cannot identify an IMAP account.
    fn reveal_notice(&mut self, target: &str, cx: &mut Cx<Self>) {
        let key = target.split_once(':').map_or(target, |(key, _)| key);
        let Some(ti) = self.book.thread(key) else {
            self.reveal = Some(target.to_owned());
            return;
        };
        self.reveal = None;
        let (id, reach) = assistant::origin(&self.book, ti);
        if self.reaches.get(&id) == Some(&reach) && service::target(&id, reach.as_deref(), key).as_deref() == Some(target) {
            self.reveal(key, false, cx);
        }
    }

    /// A message shown: its conversation chosen, in a place that shows it
    /// (`quiet`: to look at, the assistant's link: nothing marked read).
    fn reveal(&mut self, key: &str, quiet: bool, cx: &mut Cx<Self>) {
        let Some(ti) = self.book.thread(key) else {
            if !quiet {
                self.reveal = Some(key.to_owned());
            }
            return;
        };
        self.reveal = None;
        let t = self.book.threads[ti].clone();
        if !self.book.shows(&t, &self.settings.place) || !self.finding.is_empty() {
            let place = if self.book.shows(&t, &Place::All { of: Gathered::Inboxes }) {
                Place::All { of: Gathered::Inboxes }
            } else {
                let a = &self.book.accounts[t.account];
                t.folders.first().and_then(|&f| a.folders.get(f)).map_or(Place::default(), |f| Place::Folder { account: a.account.id(), folder: f.name.clone() })
            };
            self.choose_place(place, cx);
        }
        // The letter itself open in it (the reader shown first: what's
        // read is what it shows).
        if let Some(li) = self.book.letter(key) {
            self.reading.expanded.insert(self.book.letters[li].key.clone());
        }
        self.list_pane.show_rest();
        if quiet {
            self.look(Some(t.key.clone()), cx);
        } else {
            self.select(Some(t.key.clone()), cx);
        }
        cx.invalidate();
    }

    /// Find: `text` looked for from now on.
    pub fn find(&mut self, text: String, cx: &mut Cx<Self>) {
        let text = text.trim().to_owned();
        if text == self.finding {
            return;
        }
        self.finding = text;
        self.places.update(Visit { place: self.settings.place.clone(), thread: self.selected.clone() });
        self.refresh(cx);
    }

    /// The servers asked for what's being looked for (what's kept is only
    /// each mailbox's newest): in the mailbox shown, where it's one, else
    /// each account's usual ones. What they find is kept, and shown as
    /// found (whatever its words say where a list can see them); what
    /// went wrong in any account, said.
    pub fn search_servers(&mut self, cx: &mut Cx<Self>) {
        if self.finding.is_empty() || self.searching_servers {
            return;
        }
        let query = Query::parse(&self.finding);
        let criteria = query.imap();
        // (Where to look, each account's: the mailboxes of the role asked
        // for (`in:trash`), else the mailbox shown, else the usual ones.
        // `in:trash` looked in the inbox and the rest: Astra's review.)
        let mut workers: Vec<(String, Vec<String>)> = Vec::new();
        for a in self.workers.keys() {
            let Some(ai) = self.book.account(a) else { continue };
            let folders = &self.book.accounts[ai].folders;
            // (A gathered place shown, its mailboxes: All ▸ Trash searched
            // the inbox and the rest, and found nothing: Neon's review.)
            let shown_role = match &self.settings.place {
                Place::All { of: Gathered::Trash } => Some(Role::Trash),
                Place::All { of: Gathered::Drafts } => Some(Role::Drafts),
                Place::All { of: Gathered::Sent } => Some(Role::Sent),
                Place::All { of: Gathered::Archive } => Some(Role::Archive),
                Place::All { of: Gathered::Inboxes } => Some(Role::Inbox),
                _ => None,
            };
            let within: Vec<String> = match (&self.settings.place, query.within.or(shown_role.filter(|_| !query.anywhere))) {
                (_, Some(role)) => folders.iter().filter(|f| f.role == role || role == Role::Archive && f.role == Role::All).map(|f| f.name.clone()).collect(),
                (Place::Folder { account, folder }, None) if !query.anywhere => {
                    if account != a {
                        continue;
                    }
                    vec![folder.clone()]
                }
                _ => Vec::new(),
            };
            if query.within.is_some() && within.is_empty() {
                continue;
            }
            workers.push((a.clone(), within));
        }
        if workers.is_empty() {
            return;
        }
        self.searching_servers = true;
        let words = self.found_for();
        let gathered: Arc<std::sync::Mutex<Gathering>> = Arc::new(std::sync::Mutex::new((workers.len(), Vec::new(), Vec::new())));
        for (a, within) in workers {
            let (send, gathered, words, id) = (cx.messenger(), gathered.clone(), words.clone(), a.clone());
            let reach = self.reaches.get(&a).cloned().flatten();
            // (Keys as the book makes them: Gmail's messages sharing a
            // Message-ID by their Gmail ids too.)
            let ai = self.book.account(&a);
            let shared = olo_mail::book::shared_ids(self.book.letters.iter().filter(|l| Some(l.account) == ai).map(|l| &l.s));
            if let Some(w) = self.workers.get(&a) {
                w.ask(Job::Search {
                    criteria: criteria.clone(),
                    most: SERVER_FINDS,
                    within,
                    reply: Box::new(move |r| {
                        let mut g = gathered.lock().unwrap_or_else(|e| e.into_inner());
                        match r {
                            Ok(found) => {
                                let keys = found.into_iter().map(|(folder, validity, m)| olo_mail::book::letter_key(&id, &m, &folder, validity, &shared)).collect();
                                g.1.push((id.clone(), reach, keys));
                            }
                            Err(e) => g.2.push(format!("{}: {e}", id.split_once(':').map_or(id.as_str(), |(_, a)| a))),
                        }
                        g.0 -= 1;
                        if g.0 == 0 {
                            send.send(Msg::Searched(words, std::mem::take(&mut g.1), std::mem::take(&mut g.2)));
                        }
                    }),
                });
            }
        }
        cx.invalidate();
    }

    /// What a server search's finds are kept by: its words and the place
    /// it was made in (by its words alone, a search made again in another
    /// mailbox took the first one's finds: Astra's review).
    pub(crate) fn found_for(&self) -> String {
        format!("{}\u{1}{}", self.finding, place_id(&self.settings.place))
    }

    /// Every account asked what's new now.
    pub fn refresh_all(&mut self, cx: &mut Cx<Self>) {
        for (_, l) in &self.lives {
            l.kick();
        }
        if self.lives.is_empty() {
            for (id, w) in &self.workers {
                let send = cx.messenger();
                let id = id.clone();
                let reach = self.reaches.get(&id).cloned().flatten();
                w.ask(Job::Sync {
                    reply: Box::new(move |r| {
                        send.send(Msg::Told(id, reach, r.map_or_else(Told::Failed, Told::Synced)));
                    }),
                });
            }
        }
        cx.invalidate();
    }

    /// The composer, for a new message (to `to`, if given).
    pub fn compose(&mut self, to: &str, cx: &mut Cx<Self>) {
        let from = self.account_here();
        self.open_composer(composer::Opening::new(&self.accounts, from, to), cx);
    }

    /// The account the place shown is of (the first, where it's all of them).
    fn account_here(&self) -> usize {
        let id = match &self.settings.place {
            Place::Folder { account, .. } => Some(account.clone()),
            _ => self.thread().map(|t| self.book.accounts[t.account].account.id()),
        };
        id.and_then(|a| self.accounts.iter().position(|x| x.is(&a))).unwrap_or(0)
    }

    /// A reply (or to all, or a forward) to the newest message of the
    /// conversation chosen that isn't a draft of the person's own, once
    /// it's read whole.
    pub fn reply(&mut self, how: composer::How, cx: &mut Cx<Self>) {
        let Some(t) = self.thread().cloned() else { return };
        let letter = t.letters.iter().rev().map(|&l| &self.book.letters[l]).find(|l| !l.s.flags.draft).unwrap_or(self.book.newest(&t)).key.clone();
        self.reply_to(&letter, how, cx);
    }

    /// A reply (or to all, or a forward) to `letter` (its key), once it's
    /// read whole: that letter's, whatever's chosen by then (chosen after
    /// it was asked for, another conversation got the reply).
    fn reply_to(&mut self, letter: &str, how: composer::How, cx: &mut Cx<Self>) {
        let Some(li) = self.book.letter(letter) else { return };
        match self.reading.bodies.get(letter).cloned() {
            Some(read) => {
                let l = &self.book.letters[li];
                let a = &self.book.accounts[l.account];
                let from = self.accounts.iter().position(|x| x.is(&a.account.id())).unwrap_or(0);
                // (A forward's attachments from its own account's copy:
                // its mailbox, numbering and UID, and its key.)
                let forwards = l.copies.iter().find(|c| c.uid > 0).and_then(|c| {
                    let f = a.folders.get(c.folder)?;
                    Some(olo_mail::store::OnServer { account: a.account.id(), folder: f.name.clone(), uid: c.uid, validity: f.validity, key: l.key.clone(), reach: a.reach.clone() })
                });
                let opening = composer::Opening::reply(&self.accounts, from, &read.mail, how, letter.to_owned(), forwards, now(), self.h24);
                self.open_composer(opening, cx);
            }
            None => {
                self.reading.expanded.insert(letter.to_owned());
                self.reading.compose_after = Some((letter.to_owned(), how));
                self.read_whole(letter, cx);
            }
        }
    }

    pub fn open_composer(&mut self, opening: composer::Opening, cx: &mut Cx<Self>) {
        if self.leaving || self.quitting || resident::quit_pending() {
            return;
        }
        if self.accounts.is_empty() {
            olo_kit::widgets::open_alert(cx, "Mail", "info", "There's no account to send from yet: connect one in Preferences ▸ Integrations.", &["OK"], |_, _| {});
            return;
        }
        self.composers.retain(|c| c.is_open());
        self.open_composers.push(opening.id.clone());
        let handle = composer::Composer::open(opening, self.store.clone(), cx.messenger());
        self.composers.push(handle);
    }

    /// What draft `key`'s words are read from now (as [`reader::Reading`]'s
    /// `read_at` says it): its copy's UID, or when it was saved, kept only
    /// here. None: not a draft.
    fn draft_revision(&self, key: &str) -> Option<u64> {
        let l = &self.book.letters[self.book.letter(key)?];
        if !l.s.flags.draft {
            return None;
        }
        if let Some(c) = l.copies.iter().find(|c| c.uid > 0) {
            return Some(u64::from(c.uid));
        }
        let a = &self.book.accounts[l.account];
        self.drafts.iter().find(|d| d.id == l.s.id && a.account.is(&d.account)).map(local_revision)
    }

    /// The draft conversation `key` is, where Drafts is shown and this
    /// Mail keeps it (its newest such): its id.
    fn draft_to_edit(&self, key: &str) -> Option<String> {
        let in_drafts = match &self.settings.place {
            Place::All { of: Gathered::Drafts } => true,
            Place::Folder { account, folder } => self.book.account(account).and_then(|a| self.book.accounts[a].folders.iter().find(|f| f.name == *folder)).is_some_and(|f| f.role == Role::Drafts),
            Place::All { .. } => false,
        };
        if !in_drafts {
            return None;
        }
        let t = &self.book.threads[self.book.thread(key)?];
        t.letters.iter().rev().map(|&l| &self.book.letters[l]).filter(|l| l.s.flags.draft).find_map(|l| self.drafts.iter().find(|d| d.id == l.s.id).map(|d| d.id.clone()))
    }

    /// A draft opened again in the composer (one open already: that one
    /// to the front).
    pub fn open_draft(&mut self, id: &str, cx: &mut Cx<Self>) {
        if self.open_composers.iter().any(|c| c == id) {
            return;
        }
        if let Some(d) = self.drafts.iter().find(|d| d.id == id).cloned() {
            let opening = composer::Opening::draft(&self.accounts, &d);
            self.open_composer(opening, cx);
        }
    }

    /// Close (the window's close box, Mail ▸ Close): the window closes and
    /// Mail runs on with none. First the same one check as Quit: the
    /// composers report to this window, so each is closed first (asked to
    /// save its changes), and a reply being sent or a save is waited for.
    fn close(&mut self, cx: &mut Cx<Self>) {
        if self.leaving || self.quitting || resident::quit_pending() {
            return;
        }
        self.composers.retain(|c| c.is_open());
        if self.composers.is_empty() {
            self.open_composers.clear();
        }
        self.closing = true;
        if self.may_quit() {
            self.close_now(cx);
            return;
        }
        if self.composers.is_empty() {
            self.say(olo_kit::words::tr("Mail closes its window once the message being sent has gone."), cx);
            return;
        }
        for c in &self.composers {
            c.messenger().send(composer::Said::Quit);
        }
    }

    /// Quit: each composer closed first, as closing one does (asked to
    /// save its changes: quitting lost them); Mail quits once they're all
    /// closed, unless one's "save changes?" is cancelled.
    fn quit(&mut self, cx: &mut Cx<Self>) {
        if self.leaving {
            // (A Quit worker is already running: another Quit must not
            // publish a pending intent whose worker won't start. Its result
            // ends Mail or clears the flags.)
            return;
        }
        self.composers.retain(|c| c.is_open());
        if self.composers.is_empty() {
            self.open_composers.clear();
        }
        self.quitting = true;
        if !demo() {
            resident::request_quit();
        }
        if self.may_quit() {
            self.quit_now(cx);
            return;
        }
        // (A message being sent (an approved reply's, a composer's, what's
        // left of filing one), or a draft saved: quit once that's done,
        // not part way through it: Astra's review.)
        if self.composers.is_empty() {
            self.say(olo_kit::words::tr("Mail quits once the message being sent has gone."), cx);
            return;
        }
        for c in &self.composers {
            c.messenger().send(composer::Said::Quit);
        }
    }

    /// Whether Mail may go now: no composer open, nothing being sent or
    /// saved. Every way out asks this one thing: the last composer closing
    /// quit with an approved reply part way out, and a reply that failed
    /// quit before its card said so (Astra's and Neon's reviews).
    fn may_quit(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.open_composers.is_empty() && self.replying.is_empty() && self.holding.is_empty() && composer::SENDING.load(SeqCst) == 0 && composer::SAVING.load(SeqCst) == 0
    }

    /// Something Mail waited on to quit is done: it quits, if it's quitting
    /// and that was the last.
    fn released(&mut self, cx: &mut Cx<Self>) {
        if self.leaving || !self.may_quit() {
            return;
        }
        if self.quitting {
            self.quit_now(cx);
        } else if self.closing {
            self.close_now(cx);
        }
    }

    /// Tells the service Mail quit on a worker (blocking work stays off
    /// the looper), then ends Mail when it says so; if it couldn't, Mail
    /// stays open and says why. `demo()` has no service to tell.
    fn quit_now(&mut self, cx: &mut Cx<Self>) {
        if self.leaving {
            return;
        }
        if demo() {
            end_mail();
            return;
        }
        self.leaving = true;
        let messenger = cx.messenger();
        match resident::start_quit(&olo_mail::store::root(), move |result| {
            let _ = messenger.send(Msg::QuitResult(result));
        }) {
            Ok(true) => {}
            Ok(false) => {
                self.leaving = false;
                self.quitting = false;
            }
            Err(e) => {
                self.leaving = false;
                self.quitting = false;
                self.closing = false;
                olo_kit::proxy().send(FlushLaunches);
                self.after_quit_flushed(cx);
                self.say(olo_kit::tr!("Mail didn’t quit: the service couldn’t be told ({}).", e), cx);
            }
        }
    }

    /// Clears a pending Close or Quit notice that a superseded Quit, a
    /// cancelled Close or a failed Quit replaces; true if one was there.
    fn clear_quit_notices(&mut self) -> bool {
        let close = olo_kit::words::tr("Mail closes its window once the message being sent has gone.");
        let quit = olo_kit::words::tr("Mail quits once the message being sent has gone.");
        if self.notice.as_ref().is_some_and(|(said, _)| *said == close || *said == quit) {
            self.notice = None;
            true
        } else {
            false
        }
    }

    /// A deferred launch was handed back to Mail's main handler; clear any
    /// closing or quitting notice it replaces and redraw.
    fn after_quit_flushed(&mut self, cx: &mut Cx<Self>) {
        self.clear_quit_notices();
        cx.invalidate();
    }

    /// The window closes and Mail runs on without it: what the next one
    /// opens with kept (its place, its selection).
    fn close_now(&mut self, cx: &mut Cx<Self>) {
        if self.leaving {
            return;
        }
        let main = self.save_state(cx);
        if let Ok(state) = serde_json::to_string(&Carried { main, ..Carried::default() }) {
            resident::keep(state);
        }
        cx.close_window();
    }
    // The assistant.

    pub fn ask_typed(&mut self, cx: &mut Cx<Self>) {
        let q = self.question.read(cx).text().trim().to_owned();
        if !q.is_empty() {
            self.question.update(cx, |f, cx| f.set_text("", cx));
            self.ask(q, cx);
        }
    }

    /// Ask the assistant `question` about the mail kept: it's given the
    /// conversations (and the open one's words), made on its worker.
    pub fn ask(&mut self, question: String, cx: &mut Cx<Self>) {
        self.stop_asking();
        if !self.settings.assistant {
            self.settings.assistant = true;
            self.save();
        }
        if self.assistant_pane.alone() {
            self.assistant_pane.show_pane();
        }
        self.asks += 1;
        let n = self.asks;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let history: Vec<olo_ai::Turn> = self.turns.iter().filter(|t| !t.failed && !t.answer.is_empty()).map(|t| olo_ai::Turn { question: t.question.clone(), answer: t.answer.clone() }).collect();
        let open = self.thread().map(|t| {
            let texts: Vec<String> = t.letters.iter().filter_map(|&l| self.reading.bodies.get(&self.book.letters[l].key).map(|r| r.mail.text.clone())).collect();
            (t.key.clone(), texts)
        });
        let given = assistant::Given { book: self.book.clone(), place: self.settings.place.clone(), open, now: now(), h24: self.h24 };
        let send = cx.messenger();
        assistant::ask(n, question.clone(), given, history, cancel.clone(), move |a| {
            send.send(Msg::Assistant(a));
        });
        self.answering = Some(Asking { n, cancel, question, so_far: String::new(), model: String::new() });
        self.chat_scroll.scroll_to_bottom(cx);
        cx.invalidate();
    }

    pub fn stop_asking(&mut self) {
        if let Some(a) = self.answering.take() {
            a.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            let answer = if a.so_far.is_empty() { String::new() } else { format!("{} …", a.so_far) };
            self.turns.push(assistant::Turn { question: a.question, answer, ..Default::default() });
        }
    }

    pub fn new_conversation(&mut self, cx: &mut Cx<Self>) {
        self.stop_asking();
        self.turns.clear();
        // (Changes approved and still out finish, their cards gone: their
        // answers find none to mark.)
        self.awaiting.clear();
        cx.invalidate();
    }

    /// The proposal of `id`, wherever it is in the conversation.
    fn proposal(&self, id: u64) -> Option<&assistant::Proposal> {
        self.turns.iter().flat_map(|t| &t.proposals).find(|p| p.id == id)
    }

    /// One of what an answer proposes, its button pressed (by the person:
    /// no agent's command does this): done as the person would do it (and
    /// taken back the same way), its card done once the server's said so;
    /// or sent (a reply, to whom and what its card fixed).
    fn approve(&mut self, id: u64, cx: &mut Cx<Self>) {
        if self.leaving || self.quitting || resident::quit_pending() {
            return;
        }
        let Some(p) = self.proposal(id).cloned() else { return };
        if p.state != assistant::State::Waiting {
            return;
        }
        let Some(ti) = self.book.thread(&p.thread) else {
            self.set_proposal(id, assistant::State::Failed(olo_kit::words::tr("That conversation isn't here any more.").into()));
            return;
        };
        let key = self.book.threads[ti].key.clone();
        // (Only on the account, and the saved version of it, the card was
        // made from: else a conversation of the same Message-ID in the one
        // that took its place.)
        let (account, reach) = &p.origin;
        if assistant::origin(&self.book, ti) != p.origin || self.reaches.get(account) != Some(reach) || (account.starts_with("imap:") && reach.is_none()) {
            self.set_proposal(id, assistant::State::Failed(olo_kit::words::tr("This account changed. Mail didn’t apply the suggestion.").into()));
            return;
        }
        match &p.kind {
            assistant::Kind::Reply(r) => {
                // (The message it answers still where the card found it,
                // in an account still set up.)
                let Some(account) = self.accounts.iter().find(|a| a.is(&r.account)).cloned() else {
                    self.set_proposal(id, assistant::State::Failed(olo_kit::words::tr("Its account isn't set up any more: nothing was sent.").into()));
                    return;
                };
                if self.book.letter(&r.letter).is_none() {
                    self.set_proposal(id, assistant::State::Failed(olo_kit::words::tr("The message it answers isn't here any more: nothing was sent.").into()));
                    return;
                }
                self.set_proposal(id, assistant::State::Doing);
                // (Counted as a message being sent, as a composer's is: an
                // upgrade or Quit waits for it, filing and all, and Quit
                // until its card has been told: killed part way, the card
                // said nothing of how it went: Astra's review.)
                self.replying.insert(id);
                let held = composer::Held::new(&composer::SENDING);
                let (store, send, r, now, h24) = (self.store.clone(), cx.messenger(), (**r).clone(), now(), self.h24);
                std::thread::spawn(move || {
                    let _held = held;
                    // (Told whatever happens: a card left "Sending…" for
                    // good kept Mail from quitting.)
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| assistant::send_reply(&account, &store, &r, now, h24, |a| accounts().iter().any(|b| b.is(&a.id())))))
                        .unwrap_or_else(|_| Err(olo_kit::words::tr("Mail went wrong while sending it: it may have been sent").into()));
                    send.send(Msg::Proposed(id, result));
                });
            }
            kind => {
                let action = match kind {
                    assistant::Kind::Archive => Action::Archive,
                    assistant::Kind::Trash => Action::Trash,
                    assistant::Kind::Read(on) => Action::Read(*on),
                    assistant::Kind::Star(on) => Action::Star(*on),
                    assistant::Kind::Snooze(until) => Action::Snooze(*until),
                    assistant::Kind::Move(folder) => Action::MoveTo(folder.clone()),
                    assistant::Kind::Reply(_) => return,
                };
                match self.act(&[key], action, cx) {
                    Ok(jobs) if jobs.is_empty() => self.set_proposal(id, assistant::State::Done(olo_kit::words::tr("It was so already: nothing changed").into())),
                    Ok(jobs) => {
                        self.set_proposal(id, assistant::State::Doing);
                        // (The step it made, by its number, for its card's
                        // Undo.)
                        let undo = self.undo_top();
                        if let Some(p) = self.turns.iter_mut().flat_map(|t| &mut t.proposals).find(|p| p.id == id) {
                            p.undo = undo;
                        }
                        self.awaiting.push((id, jobs, None));
                    }
                    Err(e) => self.set_proposal(id, assistant::State::Failed(e)),
                }
            }
        }
        cx.invalidate();
    }

    fn set_proposal(&mut self, id: u64, state: assistant::State) {
        if let Some(p) = self.turns.iter_mut().flat_map(|t| &mut t.proposals).find(|p| p.id == id) {
            p.state = state;
        }
    }

    /// A reply's sending done: its card says how it went; failed, Try
    /// Again only where it surely wasn't sent (one that may have gone,
    /// sent again, went twice).
    fn proposal_sent(&mut self, id: u64, r: Result<String, String>) {
        match r {
            Ok(said) => self.set_proposal(id, assistant::State::Done(said)),
            Err(e) => {
                let retry = !e.contains(olo_mail::smtp::MAYBE_SENT);
                self.set_proposal(id, assistant::State::Failed(olo_kit::tr!("It wasn’t sent: {}", e)));
                self.set_retry(id, retry);
            }
        }
    }

    /// Whether proposal `id`'s card offers Try Again.
    fn set_retry(&mut self, id: u64, retry: bool) {
        if let Some(p) = self.turns.iter_mut().flat_map(|t| &mut t.proposals).find(|p| p.id == id) {
            p.retry = retry;
        }
    }

    /// Job `job` back: each approved proposal waiting on it told; one
    /// whose jobs are all back done (or failed, saying why).
    fn proposal_jobs(&mut self, job: u64, result: &Result<Done, String>) {
        for (_, jobs, wrong) in &mut self.awaiting {
            if jobs.contains(&job) {
                jobs.retain(|j| *j != job);
                if let Err(e) = result {
                    *wrong = Some(e.clone());
                }
            }
        }
        // (A card's change taken back: done once all of that is.)
        for (_, jobs, wrong) in &mut self.undoing {
            if jobs.contains(&job) {
                jobs.retain(|j| *j != job);
                if let Err(e) = result {
                    *wrong = Some(e.clone());
                }
            }
        }
        let back: Vec<(u64, Option<String>)> = self.undoing.iter().filter(|(_, jobs, _)| jobs.is_empty()).map(|(id, _, wrong)| (*id, wrong.clone())).collect();
        self.undoing.retain(|(_, jobs, _)| !jobs.is_empty());
        for (id, wrong) in back {
            self.set_proposal(
                id,
                match wrong {
                    None => assistant::State::Done(olo_kit::words::tr("Taken back").into()),
                    Some(e) => assistant::State::Failed(olo_kit::tr!("It couldn’t be taken back: {}", e)),
                },
            );
        }
        let finished: Vec<(u64, Option<String>)> = self.awaiting.iter().filter(|(_, jobs, _)| jobs.is_empty()).map(|(id, _, wrong)| (*id, wrong.clone())).collect();
        self.awaiting.retain(|(_, jobs, _)| !jobs.is_empty());
        for (id, wrong) in finished {
            let done = self.proposal(id).map(|p| p.kind.done()).unwrap_or("Done");
            // (The server's job failed: tried again, the change is made
            // from where the message is then.)
            let retry = wrong.is_some();
            let state = match wrong {
                None => assistant::State::Done(olo_kit::words::tr(done).to_owned()),
                Some(e) => assistant::State::Failed(olo_kit::tr!("It couldn’t be done: {}", e)),
            };
            self.set_proposal(id, state);
            self.set_retry(id, retry);
        }
    }

    /// What's being done with the servers, or what went wrong, in words;
    /// and whether it's something wrong.
    pub fn status(&self) -> (String, bool) {
        if let Some((text, _)) = &self.notice {
            return (text.clone(), false);
        }
        if self.loading {
            return (olo_kit::words::tr("Opening…").into(), false);
        }
        if self.searching_servers {
            return (olo_kit::words::tr("Searching the servers…").into(), false);
        }
        if let Some(p) = self.standing.values().find_map(|s| s.progress.as_ref()) {
            return (olo_kit::tr!("Checking {}: {}…", p.account.split_once(':').map_or(p.account.as_str(), |(_, a)| a), p.folder), false);
        }
        let wrong: Vec<String> = self.accounts.iter().filter_map(|a| self.standing.get(&a.id()).and_then(|s| s.error.as_ref()).map(|e| format!("{}: {e}", a.address))).collect();
        if !wrong.is_empty() {
            return (wrong.join(" · "), true);
        }
        match self.standing.values().filter_map(|s| s.synced).min() {
            Some(at) => (
                olo_kit::tr!(
                    "Updated {}",
                    olo_kit::ago::ago(at, |age| match age.as_secs() {
                        s if s < 60 => "just now".into(),
                        s if s < 120 => "a minute ago".into(),
                        s if s < 3600 => format!("{} minutes ago", s / 60),
                        s if s < 7200 => "an hour ago".into(),
                        s => format!("{} hours ago", s / 3600),
                    })
                ),
                false,
            ),
            None => (String::new(), false),
        }
    }

    fn save(&self) {
        if !self.demo {
            olo_kit::store::save(settings_path(), &self.settings);
        }
    }

    /// The conversations chosen that can be acted on (those chosen
    /// together, else the one open), by key.
    fn chosen(&self) -> Option<Vec<String>> {
        let keys: Vec<String> = self.chosen_threads().iter().map(|t| t.key.clone()).collect();
        (!keys.is_empty()).then_some(keys)
    }

    pub fn menus(&self) -> Vec<olo_kit::Menu> {
        use olo_kit::Menu;
        // (One open, or several chosen together: what's said of them is
        // what any of them is; Reply and its kind only for one.)
        let t = self.thread();
        let ts = self.chosen_threads();
        let one = t.is_some();
        let some = !ts.is_empty();
        let unread = ts.iter().any(|t| t.unread > 0);
        let starred = !ts.is_empty() && ts.iter().all(|t| t.flagged);
        let snoozed = ts.iter().any(|t| t.snoozed.is_some());
        let in_trash = self.trash_shown() && ts.iter().any(|t| self.book.in_role(t, Role::Trash));
        let in_inbox = ts.iter().any(|t| self.book.in_role(t, Role::Inbox));
        let all_in_inbox = some && ts.iter().all(|t| self.book.in_role(t, Role::Inbox));
        let rows = !self.rows.is_empty();
        let mut snooze = Menu::new("Snooze");
        for (name, at) in words::snooze_times(now()) {
            snooze = snooze.item(name, format!("snooze:{at}")).detail(words::until(at, now(), self.h24)).enabled(some);
        }
        if snoozed {
            snooze = snooze.separator().item("Unsnooze", "wake");
        }
        // Move to: the conversations' own account's mailboxes (several
        // only while they're one account's).
        let mut move_to = Menu::new("Move To");
        if let Some(t) = ts.first().filter(|f| ts.iter().all(|t| t.account == f.account)) {
            for &f in &self.book.folders_of(t.account) {
                let folder = &self.book.accounts[t.account].folders[f];
                if !matches!(folder.role, Role::Drafts | Role::Sent) && !ts.iter().all(|t| t.folders.contains(&f)) {
                    move_to = move_to.item(folder.shown(), format!("move:{}", folder.name));
                }
            }
        }
        let mut go = olo_kit::history::go_items(Menu::new("Go"), self.places.can_back(), self.places.can_forward()).separator();
        for g in Gathered::ALL {
            go = go.item(olo_kit::SharedString::new(mailboxes::label(g)), format!("place:{}", g.id())).english(g.name()).checked(self.settings.place == Place::All { of: g });
        }
        go = go.separator().item("Next Conversation", "next").keys("J").item("Previous Conversation", "previous").keys("K");
        vec![
            Menu::new("Mail").app_items(Some("mail")).item("New Message", "new").key("n").item("Get New Mail", "refresh").key("r").enabled(!self.accounts.is_empty()).close_quit(),
            self.history
                .edit_items(Menu::new("Edit"))
                .separator()
                .item("Copy", "copy")
                .key("c")
                .enabled(self.reading.selection.is_some())
                .item("Select All", "select-all")
                .key("a")
                .item("Deselect All Conversations", "select-none")
                .enabled(some || self.choice.cursor.is_some())
                .separator()
                .item("Find…", "find")
                .key("f")
                .keys("/")
                .item("Search the Servers", "search-servers")
                .enabled(!self.finding.is_empty() && !self.searching_servers),
            Menu::new("View")
                .item("Show Mailboxes", "sidebar")
                .checked(self.sidebar_pane.showing() || !self.sidebar_pane.alone() && self.settings.sidebar && !self.mailboxes_folded)
                .item("Show Assistant", "assistant")
                .checked(self.assistant_pane.showing() || !self.assistant_pane.alone() && self.settings.assistant)
                .separator()
                .item("Show Every Message", "expand-all")
                .enabled(one)
                .item("Show Quoted Text", "quoted")
                .enabled(one),
            Menu::new("Message")
                .item("Reply", "reply")
                .keys("R")
                .enabled(one)
                .item("Reply All", "reply-all")
                .keys("A")
                .enabled(one)
                .item("Forward", "forward-message")
                .keys("F")
                .enabled(one)
                .separator()
                .item("Archive", "archive")
                .keys("E")
                .enabled(in_inbox)
                .item(if in_trash { "Delete for Good…" } else { "Move to Trash" }, "trash")
                .keys("⌫")
                .enabled(some)
                .item("Move to Inbox", "to-inbox")
                .enabled(some && !all_in_inbox)
                .submenu(move_to)
                .separator()
                .item(if unread { "Mark as Read" } else { "Mark as Unread" }, "toggle-read")
                .keys("U")
                .enabled(some)
                .item(if starred { "Unstar" } else { "Star" }, "toggle-star")
                .keys("S")
                .enabled(some)
                .submenu(snooze)
                .separator()
                .item("Toggle Selection", "choose-cursor")
                .keys("X")
                .enabled(rows),
            go,
            Menu::new("Assistant")
                .item("Ask…", "assistant-ask")
                .item("New Conversation", "new-conversation")
                .enabled(!self.turns.is_empty() || self.answering.is_some())
                .item("Stop", "stop-asking")
                .enabled(self.answering.is_some()),
        ]
    }

    /// A step of Go ▸ Back or Forward.
    fn go(&mut self, by: isize, cx: &mut Cx<Self>) {
        let Some(visit) = self.places.go(by) else { return };
        if visit.place != self.settings.place {
            self.settings.place = visit.place.clone();
            self.save();
            self.refresh(cx);
        }
        let key = visit.thread.as_deref().and_then(|key| self.shown_key(key)).cloned();
        self.choice = list::Choice::one(key.clone());
        self.selected = key;
        self.reading.thread = None;
        self.read_open(cx);
        cx.invalidate();
    }

    /// The conversation below (or above) the chosen one chosen alone.
    /// (From the keyboard's row: of several chosen, or moved alone with
    /// ⌘ and an arrow, that one.)
    pub fn step(&mut self, by: i32, cx: &mut Cx<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let row = self.choice.cursor.as_deref().and_then(|key| self.row(key)).map_or(0, |i| i.saturating_add_signed(by as isize).min(self.rows.len() - 1));
        self.focus.focus(cx);
        self.select(Some(self.book.threads[self.rows[row]].key.clone()), cx);
    }
}

/// `ops` put on `book`.
fn apply(book: &mut Book, ops: &[Op]) {
    for op in ops {
        match op {
            Op::Flags { letter, seen, flagged } => {
                if let Some(l) = book.letter(letter) {
                    book.set_flags(l, *seen, *flagged);
                }
            }
            Op::Move { letter, from, to } => {
                let Some(l) = book.letter(letter) else { continue };
                let a = book.letters[l].account;
                let index = |name: &Option<String>| name.as_ref().and_then(|n| book.accounts[a].folders.iter().position(|f| f.name == *n));
                let (f, t) = (index(from), index(to));
                if from.is_some() && f.is_none() && to.is_none() {
                    continue;
                }
                book.move_letter(l, f, t);
            }
        }
    }
}

/// The search field's filters, as Mail reads them (`book::Query`).
fn facets() -> Vec<olo_kit::search::Facet> {
    use olo_kit::search::Facet;
    use olo_kit::words::{tr, tr_keyed};
    vec![
        Facet::new("is", tr("Status")).value("unread", tr("Unread"), None).value("read", tr("Read"), None).value("starred", tr("Starred"), None).typed_only(),
        Facet::new("has", tr("Has")).value("attachment", tr("Attachments"), None).typed_only(),
        Facet::new("in", tr("In"))
            .value("inbox", tr("Inbox"), None)
            .value("sent", tr("Sent"), None)
            .value("drafts", tr("Drafts"), None)
            .value("archive", mailboxes::label(Gathered::Archive), None)
            .value("trash", tr("Trash"), None)
            .value("anywhere", tr("Anywhere"), None)
            .typed_only(),
        Facet::new("from", tr_keyed("Mail From", "From")).typed_only(),
        Facet::new("to", tr_keyed("Mail To", "To")).typed_only(),
        Facet::new("subject", tr("Subject")).typed_only(),
    ]
}

impl View for Mail {
    type Message = Msg;

    fn message(&mut self, message: Msg, cx: &mut Cx<Self>) {
        match message {
            Msg::Loaded(n, accounts, book, snoozed, drafts) => {
                self.loaded_n = n;
                let first = self.loading;
                self.loading = false;
                let changed_accounts = accounts != self.accounts;
                self.accounts = accounts;
                // (The worker's book as it came: copied only where changes
                // not yet on the server are put on it. Copied every time,
                // a big store was copied whole on the window's thread at
                // each sync.)
                let moved = self.install_book(book);
                self.snoozed = snoozed;
                self.drafts = drafts;
                // (A draft saved again since it was read, here or by
                // another program: its words read again.)
                let stale: Vec<String> = self.reading.read_at.iter().filter(|&(k, &was)| self.draft_revision(k).is_some_and(|now| now != was)).map(|(k, _)| k.clone()).collect();
                for k in stale {
                    self.reading.forget(&k);
                }
                // (An account moved to another server is the same account,
                // by its address: what it reaches says it moved.)
                if changed_accounts || first || moved {
                    self.connect(cx);
                }
                let restored = first && self.quiet_open;
                self.refresh(cx);
                self.quiet_open = false;
                if !self.reading_again
                    && let Some(key) = self.reveal.clone()
                {
                    self.reveal_notice(&key, cx);
                }
                if self.reading_again {
                    self.reading_again = false;
                    self.load(cx);
                }
                if first {
                    // (In the demo, the reader opens on the first
                    // conversation, the assistant's conversation made of
                    // its mail: what the pictures show.)
                    if self.demo && !empty_demo() {
                        if !restored && self.selected.is_none() {
                            self.quiet_open = true;
                            self.step(0, cx);
                            self.quiet_open = false;
                        }
                        if self.turns.is_empty() {
                            self.turns = assistant::demo_turns(&self.book);
                            // (Every state a card can be in, for pictures:
                            // "settled-end", the conversation at its end.)
                            if let Ok(how) = std::env::var("OLO_MAIL_DEMO_CARDS")
                                && how.starts_with("settled")
                            {
                                assistant::settle_demo(&mut self.turns, &self.book, now(), self.h24);
                                if how == "settled-end" {
                                    self.chat_scroll.scroll_to_bottom(cx);
                                }
                                self.approve(3, cx);
                            }
                            self.proposals = self.proposals.max(10);
                        }
                    }
                    // (Composers open before an upgrade in place, opened
                    // again: each saved here as it went.)
                    for id in std::mem::take(&mut self.restore_composers) {
                        match self.carried.iter().position(|(d, _)| d.id == id) {
                            Some(i) => {
                                let (d, why) = self.carried.remove(i);
                                let opening = composer::Opening { unsaved: Some(why), ..composer::Opening::draft(&self.accounts, &d) };
                                self.open_composer(opening, cx);
                            }
                            None => self.open_draft(&id, cx),
                        }
                    }
                }
            }
            Msg::Kept => {
                // (The service started, or stopped: its lock file's in the
                // store's own folder, watched. The window's watches let go
                // of, or started.)
                if service::running(&self.store) != self.served {
                    self.connect(cx);
                }
                self.load(cx);
                return;
            }
            Msg::Accounts => {
                self.load(cx);
                return;
            }
            // (From where the account was before it was moved, or from an
            // account gone: let go of.)
            Msg::Told(id, reach, _) if self.reaches.get(&id) != Some(&reach) => {}
            Msg::Arrivals(id, reach, notes) => {
                if !self.active
                    && self.reaches.get(&id) == Some(&reach)
                    && let Some(n) = &self.notifier
                {
                    for note in notes {
                        n.show(None, note);
                    }
                }
            }
            Msg::Told(id, reach, told) => {
                let s = self.standing.entry(id.clone()).or_default();
                match told {
                    Told::Progress(p) => s.progress = Some(p),
                    Told::Synced(synced) => {
                        s.progress = None;
                        s.error = None;
                        s.synced = Some(SystemTime::now());
                        if !synced.new.is_empty() && !self.active && self.notifier.is_some() {
                            let check = id.clone();
                            let origin = reach.clone();
                            cx.work(move || service::arrivals(&check, origin.as_deref(), &synced.new), move |notes| Msg::Arrivals(id, reach, notes));
                        }
                    }
                    Told::Failed(e) => {
                        s.progress = None;
                        s.error = Some(e);
                    }
                }
            }
            Msg::Bound(id, reach, inner) => {
                if self.reaches.get(&id) == Some(&reach) {
                    self.message(*inner, cx);
                } else if let Some(gone) = inner.moved() {
                    self.message(gone, cx);
                }
                return;
            }
            Msg::Whole(key, rev, read) => {
                // (Only as read at the revision it's at now: one let go of
                // while it was read (saved again since) is read again, its
                // old words never kept as the new: Astra's review.)
                if self.reading.read_at.get(&key) != Some(&rev) {
                    return;
                }
                self.reading.asked.remove(&key);
                match read {
                    Ok(r) => {
                        self.reading.keep(key.clone(), r);
                        self.reading.failed.remove(&key);
                        // (A reply asked for while this was read: to this
                        // letter, whatever's chosen now.)
                        if let Some((letter, how)) = self.reading.compose_after.take() {
                            if letter == key {
                                self.reply_to(&letter, how, cx);
                            } else {
                                self.reading.compose_after = Some((letter, how));
                            }
                        }
                    }
                    Err(e) => {
                        self.reading.failed.insert(key, e);
                    }
                }
            }
            Msg::Done(job, result) => {
                // (What's left of filing a message sent, done: no longer
                // waited on to quit.)
                if self.holding.remove(&job).is_some() {
                    self.released(cx);
                }
                // (A job's changes all back, or one gone wrong: no longer
                // put on what's read.)
                if let Some(i) = self.pending.iter().position(|p| p.jobs.contains(&job)) {
                    self.pending[i].jobs.retain(|j| *j != job);
                    if self.pending[i].jobs.is_empty() || result.is_err() {
                        self.pending.remove(i);
                    }
                }
                // (A draft's record let go of or put back: the book read
                // again with it.)
                if result.is_ok() && self.draft_jobs.remove(&job) {
                    self.load(cx);
                }
                if let Ok(done) = &result {
                    for (letter, to, uid, mid) in &done.moved_keys {
                        self.moved_to.insert(letter.clone(), (to.clone(), done.validity, *uid, mid.clone()));
                    }
                }
                // (A draft's copies moved to the trash: its record let go of
                // now, all of them there; a move that failed leaves it.)
                for (jobs, _, wrong) in &mut self.after_moves {
                    if jobs.contains(&job) {
                        jobs.retain(|j| *j != job);
                        *wrong |= result.is_err();
                    }
                }
                let ready: Vec<(Vec<What>, bool)> = self.after_moves.iter().filter(|(jobs, _, _)| jobs.is_empty()).map(|(_, steps, wrong)| (steps.clone(), *wrong)).collect();
                self.after_moves.retain(|(jobs, _, _)| !jobs.is_empty());
                for (steps, wrong) in ready {
                    if wrong {
                        self.say(olo_kit::words::tr("A draft’s copy on the server couldn’t be moved to the trash: the draft is kept."), cx);
                        continue;
                    }
                    for s in &steps {
                        if let Err(e) = self.perform(s, cx) {
                            self.say(e, cx);
                        }
                    }
                    self.refresh(cx);
                }
                self.proposal_jobs(job, &result);
                if let Err(e) = result {
                    tracing::warn!("mail: a change couldn't be made: {e}");
                    // (What the steps would put back is no longer what's
                    // there: read again, and the history let go.)
                    self.history.clear();
                    self.load(cx);
                    olo_kit::widgets::open_alert(cx, "Mail", "stop", &olo_kit::tr!("The change couldn’t be made: {}.", e), &["OK"], |_, _| {});
                }
            }
            Msg::Searched(words, found, wrong) => {
                self.searching_servers = false;
                // (Only what was found in an account still the saved
                // version it was asked of.)
                let found: Vec<String> = found.into_iter().filter(|(a, reach, _)| self.reaches.get(a) == Some(reach)).flat_map(|(_, _, keys)| keys).collect();
                let n = found.len();
                self.found = Some((words, found));
                if wrong.is_empty() {
                    match n {
                        0 => self.say(olo_kit::words::tr("The servers found nothing more."), cx),
                        n => self.say(olo_kit::words::count(n as u64, "The servers found 1 message.", "The servers found {n} messages."), cx),
                    }
                } else {
                    self.say(olo_kit::tr!("The servers couldn’t all be searched: {}", wrong.join(" · ")), cx);
                }
                self.load(cx);
            }
            Msg::Clock(h24) => {
                if self.h24 == h24 {
                    return;
                }
                self.h24 = h24;
            }
            Msg::Place(place) => return self.choose_place(place, cx),
            Msg::Select(key) => return self.select(key, cx),
            Msg::Open(key) => {
                // (A draft this Mail keeps, opened in Drafts: in the
                // composer, to go on with it. It was only ever read
                // there: Astra's review.)
                if let Some(id) = self.draft_to_edit(&key) {
                    self.select(Some(key), cx);
                    self.open_draft(&id, cx);
                    return;
                }
                // (The reader shown, then the conversation in it read:
                // stepped to while the list was alone, it wasn't.)
                self.list_pane.show_rest();
                if self.selected.as_ref() == Some(&key) {
                    if let Some(t) = self.thread().cloned()
                        && t.unread > 0
                    {
                        self.act_quietly(&t, Action::Read(true), cx);
                    }
                } else {
                    self.select(Some(key), cx);
                }
            }
            Msg::Expand(key) => {
                if !self.reading.expanded.remove(&key) {
                    self.reading.expanded.insert(key.clone());
                    self.read_whole(&key, cx);
                }
            }
            Msg::Act(keys, action) => {
                let _ = self.act(&keys, action, cx);
                return;
            }
            Msg::Reveal(target) if !target.contains(':') => return self.reveal_notice(&target, cx),
            Msg::Reveal(target) => {
                // An IMAP click can beat the settings change notification.
                self.reveal = Some(target);
                self.load(cx);
            }
            Msg::Look(key) => return self.reveal(&key, true, cx),
            Msg::Sent(answered, outstanding) => {
                // (The message answered, marked so in its own account,
                // whichever this was sent from.)
                if let Some(letter) = answered
                    && let Some(li) = self.book.letter(&letter)
                {
                    let l = &self.book.letters[li];
                    let a = &self.book.accounts[l.account];
                    if let Some((c, f)) = l.copies.iter().find(|c| c.uid > 0).and_then(|c| Some((c, a.folders.get(c.folder)?))) {
                        let act = Act::Flag { folder: f.name.clone(), validity: f.validity, uids: vec![c.uid], flag: "\\Answered".into(), on: true };
                        let id = a.account.id();
                        self.send_act(&id, act, cx);
                    }
                }
                match outstanding {
                    None => self.say(olo_kit::words::tr("Message sent."), cx),
                    // Sent, not filed: what's left done by the accounts' own
                    // connections (each tried once more, nothing sent again).
                    Some((filing, why)) => {
                        self.say(olo_kit::tr!("Message sent. What’s left of filing it is being done again ({}).", why), cx);
                        // (Only what's left: each step done was taken off.
                        // One that goes wrong again said, not let go of in
                        // silence: Neon's review.)
                        // (Each counted as a message being sent till it's
                        // done: Quit and upgrades wait for it.)
                        // (Only where the account still reaches the server it
                        // was sent through: never filed on one it moved to.
                        // Never sent again, whatever happens here.)
                        let moved = self.reaches.get(&filing.account) != Some(&filing.reach);
                        if moved && filing.sent.is_some() {
                            self.say(olo_kit::words::tr("A message sent couldn’t be put in Sent: the account was moved to another server since it was sent."), cx);
                        }
                        if let (false, Some(raw), Some(w)) = (moved, filing.sent, self.workers.get(&filing.account)) {
                            let send = cx.messenger();
                            let held = composer::Held::new(&composer::SENDING);
                            w.ask(Job::Append {
                                role: Role::Sent,
                                raw,
                                flags: vec!["\\Seen".into()],
                                replacing: None,
                                through: filing.secret.clone(),
                                reply: Box::new(move |r| {
                                    drop(held);
                                    if let Err(e) = r {
                                        send.send(Msg::Say(olo_kit::tr!("A message sent couldn’t be put in Sent: {}", e)));
                                    }
                                    send.send(Msg::Released);
                                }),
                            });
                        }
                        // (Its draft's copy and its copies in other accounts'
                        // Drafts, each let go of in its own account.)
                        // (Only where the account still reaches the server
                        // each was put on: on another, its numbers may be
                        // another draft's.)
                        let here: Vec<_> = filing.draft.into_iter().chain(filing.left).filter(|old| self.reaches.get(&old.account).is_some_and(|r| *r == old.reach)).collect();
                        for old in here {
                            let act = Act::Delete { folder: old.folder.clone(), validity: old.validity, uids: vec![old.uid] };
                            if let Some(job) = self.send_act(&old.account, act, cx) {
                                self.holding.insert(job, composer::Held::new(&composer::SENDING));
                            }
                        }
                        if let Some(id) = filing.local {
                            let store = self.store.clone();
                            let held = composer::Held::new(&composer::SENDING);
                            cx.work(
                                move || {
                                    let _held = held;
                                    store.remove_draft(&id).map_err(|e| e.to_string())
                                },
                                |r| match r {
                                    Ok(()) => Msg::Drafted,
                                    Err(e) => Msg::Say(olo_kit::tr!("A message sent is still in Drafts here (its record couldn’t be let go of: {}): delete it, don’t send it again.", e)),
                                },
                            );
                        }
                    }
                }
                self.load(cx);
            }
            Msg::Drafted => {
                self.released(cx);
                self.load(cx);
            }
            Msg::ComposerClosed(id) => {
                self.open_composers.retain(|c| *c != id);
                self.released(cx);
                self.load(cx);
            }
            Msg::Quit => return self.quit(cx),
            Msg::DeskbarQuit(token) => {
                // (Confirmed that a live window actually took the Deskbar
                // Quit; the app looper otherwise falls back to the
                // windowless path.)
                DESKBAR_QUIT_ACK.store(token, std::sync::atomic::Ordering::Release);
                return self.quit(cx);
            }
            Msg::QuitCancelled => {
                self.quitting = false;
                self.closing = false;
                if !demo() {
                    resident::cancel_quit(&olo_mail::store::root());
                }
                olo_kit::proxy().send(FlushLaunches);
                self.after_quit_flushed(cx);
            }
            Msg::Stay => {
                self.closing = false;
                if self.clear_quit_notices() {
                    cx.invalidate();
                }
            }
            Msg::Assistant(a) => match a {
                assistant::Asked::Model(n, model) => match &mut self.answering {
                    Some(asking) if asking.n == n => asking.model = model,
                    _ => return,
                },
                assistant::Asked::SoFar(n, words) => match &mut self.answering {
                    Some(asking) if asking.n == n => {
                        asking.so_far = words;
                        self.chat_scroll.scroll_to_bottom(cx);
                    }
                    _ => return,
                },
                assistant::Asked::Done(n, result) => {
                    let Some(asking) = self.answering.take_if(|a| a.n == n) else { return };
                    let turn = match result {
                        Ok((answer, threads, mut proposals)) => {
                            // (Each its own number, never another's.)
                            for p in &mut proposals {
                                self.proposals += 1;
                                p.id = self.proposals;
                            }
                            assistant::Turn { question: asking.question, answer, threads, proposals, failed: false }
                        }
                        Err(e) => assistant::Turn { question: asking.question, answer: e, failed: true, ..Default::default() },
                    };
                    self.turns.push(turn);
                    self.chat_scroll.scroll_to_bottom(cx);
                }
            },
            Msg::Approve(id) => return self.approve(id, cx),
            // (A card's Undo: its change taken back, while it's still the
            // step Edit ▸ Undo takes back; the card says so.)
            Msg::UndoProposal(id) => {
                // (Its own step, by its number, checked on the step itself:
                // two of one name, the first card's Undo took back the
                // second's: Astra's review. Its card says so once what
                // takes it back is done, or why not.)
                let Some(token) = self.proposal(id).and_then(|p| p.undo) else { return };
                if self.undo_top() != Some(token) {
                    return;
                }
                let Some(step) = self.history.take_undo() else { return };
                self.undo_tokens.pop();
                if step.change.0 != token {
                    let (t, what) = step.change;
                    self.record_as(olo_kit::undo::Purpose::Redo, step.name, what, t);
                    return;
                }
                if let Some(jobs) = self.undo_step(step, false, cx) {
                    if let Some(p) = self.turns.iter_mut().flat_map(|t| &mut t.proposals).find(|p| p.id == id) {
                        p.undo = None;
                    }
                    if jobs.is_empty() {
                        self.set_proposal(id, assistant::State::Done(olo_kit::words::tr("Taken back").into()));
                    } else {
                        self.set_proposal(id, assistant::State::Doing);
                        self.undoing.push((id, jobs, None));
                    }
                }
            }
            // (A failed card's Try Again: waiting again, then approved, as
            // its button's press would.)
            Msg::Retry(id) => {
                if self.proposal(id).is_some_and(|p| p.retry && matches!(p.state, assistant::State::Failed(_))) {
                    self.set_proposal(id, assistant::State::Waiting);
                    self.set_retry(id, false);
                    return self.approve(id, cx);
                }
            }
            // (Only a card still waiting: one being done, or done, isn't
            // said to be dismissed.)
            Msg::Dismiss(id) => {
                if self.proposal(id).is_some_and(|p| matches!(p.state, assistant::State::Waiting | assistant::State::Failed(_))) {
                    self.set_proposal(id, assistant::State::Cancelled);
                }
            }
            Msg::Proposed(id, r) => {
                self.replying.remove(&id);
                let failed = r.is_err();
                if self.proposal(id).is_some_and(|p| p.state == assistant::State::Doing) {
                    self.proposal_sent(id, r);
                }
                // (Quitting or closing, and it failed: Mail stays, its card
                // saying so; it went with the card unseen: Neon's review,
                // and the lead's of Close.)
                if failed && self.quitting {
                    self.quitting = false;
                    self.closing = false;
                    if !demo() {
                        resident::cancel_quit(&olo_mail::store::root());
                    }
                    olo_kit::proxy().send(FlushLaunches);
                    self.say(olo_kit::words::tr("Mail didn’t quit: a reply wasn’t sent (its card says why)."), cx);
                } else if failed && self.closing {
                    self.closing = false;
                    self.say(olo_kit::words::tr("Mail didn’t close: a reply wasn’t sent (its card says why)."), cx);
                }
                self.released(cx);
                self.load(cx);
            }
            Msg::Released => self.released(cx),
            Msg::QuitResult(Ok(())) => {
                // (The end-or-continue decision and the deferred-launch
                // queue belong to the app looper, where launch intake is
                // sequential with them. Only without an app looper (tests)
                // is it decided here.)
                if !post_windowed_quit_ok() {
                    if has_deferred_launches() {
                        self.quitting = false;
                        self.leaving = false;
                        self.closing = false;
                        if !demo() {
                            resident::reopen_after_quit(&olo_mail::store::root());
                        }
                        olo_kit::proxy().send(FlushLaunches);
                        self.after_quit_flushed(cx);
                    } else {
                        end_mail();
                    }
                }
            }
            Msg::QuitSuperseded => {
                self.quitting = false;
                self.leaving = false;
                self.closing = false;
                self.after_quit_flushed(cx);
            }
            Msg::QuitResult(Err(e)) => {
                self.quitting = false;
                self.leaving = false;
                self.closing = false;
                if !demo() {
                    resident::finish_quit_failure(&olo_mail::store::root());
                }
                olo_kit::proxy().send(FlushLaunches);
                self.after_quit_flushed(cx);
                self.say(olo_kit::tr!("Mail didn’t quit: the service couldn’t be told ({}).", e), cx);
            }
            Msg::Asked(choice) => {
                if let (Some((keys, doomed)), Some(1)) = (self.deleting.take(), choice) {
                    self.delete_for_good(&keys, doomed, cx);
                }
            }
            Msg::Say(text) => return self.say(text, cx),
        }
        cx.invalidate();
    }

    fn command(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        let chosen = self.chosen();
        match command {
            "new" | "compose" => {
                if self.leaving || self.quitting || resident::quit_pending() {
                    return false;
                }
                self.compose("", cx)
            }
            "refresh" => self.refresh_all(cx),
            "undo" => self.undo(false, cx),
            "redo" => self.undo(true, cx),
            "find" => self.search.update(cx, |f, cx| f.focus(cx)),
            "search-servers" => self.search_servers(cx),
            "copy" => {
                if let Some(text) = reader::selected_text(self) {
                    olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(text));
                }
            }
            "select-all" => {
                if self.search.read(cx).is_focused(cx) {
                    self.search.update(cx, |field, cx| field.focus(cx));
                } else if self.question.read(cx).is_focused() {
                    self.question.update(cx, |field, cx| field.select_all_text(cx));
                } else if self.focus.is_focused(cx) || self.selected.is_none() {
                    self.choose(|l, n| l.select_all(n), cx);
                } else {
                    reader::select_all(self);
                }
            }
            "select-none" => self.select(None, cx),
            "choose-cursor" => self.choose(
                |l, n| {
                    if l.cursor().is_none() && n > 0 {
                        l.move_cursor(0);
                    }
                    l.toggle_cursor();
                },
                cx,
            ),
            "reply" => {
                if self.leaving || self.quitting || resident::quit_pending() {
                    return false;
                }
                self.reply(composer::How::Reply, cx)
            }
            "reply-all" => {
                if self.leaving || self.quitting || resident::quit_pending() {
                    return false;
                }
                self.reply(composer::How::ReplyAll, cx)
            }
            "forward-message" => {
                if self.leaving || self.quitting || resident::quit_pending() {
                    return false;
                }
                self.reply(composer::How::Forward, cx)
            }
            "archive" => drop(self.act(&chosen.unwrap_or_default(), Action::Archive, cx)),
            "trash" => {
                let keys = chosen.unwrap_or_default();
                // (For good only from the trash shown: Astra's review.
                // Every row shown there is in the trash, so several
                // chosen there go for good together.)
                let in_trash = self.trash_shown() && self.chosen_threads().iter().any(|t| self.book.in_role(t, Role::Trash));
                drop(self.act(&keys, if in_trash { Action::Delete } else { Action::Trash }, cx));
            }
            // (A conversation's menu: its key, and what it's made, said;
            // with no key, those chosen.)
            c if c.starts_with("read:") || c.starts_with("star:") => {
                let mut parts = c.splitn(3, ':');
                let (what, on, key) = (parts.next().unwrap_or_default(), parts.next() == Some("true"), parts.next().map(str::to_owned));
                let action = if what == "read" { Action::Read(on) } else { Action::Star(on) };
                let keys = match key {
                    Some(k) => vec![k],
                    None => chosen.unwrap_or_default(),
                };
                drop(self.act(&keys, action, cx));
            }
            "to-inbox" => drop(self.act(&chosen.unwrap_or_default(), Action::ToInbox, cx)),
            // (Of several: all read where any is unread, and all starred
            // where any isn't, as the menu says.)
            "toggle-read" => {
                let unread = self.chosen_threads().iter().any(|t| t.unread > 0);
                drop(self.act(&chosen.unwrap_or_default(), Action::Read(unread), cx));
            }
            "toggle-star" => {
                let ts = self.chosen_threads();
                let starred = !ts.is_empty() && ts.iter().all(|t| t.flagged);
                drop(self.act(&chosen.unwrap_or_default(), Action::Star(!starred), cx));
            }
            "wake" => drop(self.act(&chosen.unwrap_or_default(), Action::Wake, cx)),
            "expand-all" => {
                if let Some(t) = self.thread().cloned() {
                    for &l in &t.letters {
                        let key = self.book.letters[l].key.clone();
                        self.reading.expanded.insert(key.clone());
                        self.read_whole(&key, cx);
                    }
                    cx.invalidate();
                }
            }
            "quoted" => {
                let letters: Vec<String> = self.reading.expanded.iter().cloned().collect();
                for l in letters {
                    if !self.reading.quoted.remove(&l) {
                        self.reading.quoted.insert(l);
                    }
                }
                cx.invalidate();
            }
            "sidebar" => {
                if self.sidebar_pane.alone() {
                    self.sidebar_pane.toggle();
                    self.assistant_pane.show_rest();
                    if self.sidebar_pane.showing() && !self.settings.sidebar {
                        self.settings.sidebar = true;
                        self.save();
                    }
                } else if self.mailboxes_folded || self.mailboxes_out {
                    // (Folded for the assistant: out, or folded again;
                    // what's kept, the mailboxes shown, stays.)
                    self.mailboxes_out = !self.mailboxes_out;
                } else {
                    self.settings.sidebar = !self.settings.sidebar;
                    self.save();
                }
                cx.invalidate();
            }
            "assistant" => {
                if self.assistant_pane.alone() {
                    self.assistant_pane.toggle();
                    self.sidebar_pane.show_rest();
                    if self.assistant_pane.showing() && !self.settings.assistant {
                        self.settings.assistant = true;
                        self.save();
                    }
                } else {
                    self.settings.assistant = !self.settings.assistant;
                    self.save();
                }
                // (The mailboxes as they were when it opened: folded for
                // it again where there's no room, back when it closes.)
                self.mailboxes_out = false;
                if self.assistant_pane.showing() || (!self.assistant_pane.alone() && self.settings.assistant) {
                    self.question.focus(cx);
                }
                cx.invalidate();
            }
            "assistant-ask" => {
                if !self.settings.assistant || self.assistant_pane.alone() && !self.assistant_pane.showing() {
                    self.command("assistant", cx);
                }
                self.question.focus(cx);
            }
            "new-conversation" => self.new_conversation(cx),
            "stop-asking" => {
                self.stop_asking();
                cx.invalidate();
            }
            "back" => self.go(-1, cx),
            "forward" => self.go(1, cx),
            "next" => self.step(1, cx),
            "previous" => self.step(-1, cx),
            // (Every composer closed first, each as closing does.) Close
            // (⌘W) closes the window and Mail runs on; Quit (⌘Q) ends it.
            "close" => self.close(cx),
            "quit" => self.quit(cx),
            // The agents' commands (HACKING.md, "Mail": agents).
            c if c.starts_with("place:") => match place_of(&c[6..]) {
                // (An account named by its address where only one has
                // it: its id.)
                Some(Place::Folder { account, folder }) => match self.book.account(&account) {
                    Some(i) => self.choose_place(Place::Folder { account: self.book.accounts[i].account.id(), folder }, cx),
                    None => return false,
                },
                Some(p) => self.choose_place(p, cx),
                None => return false,
            },
            c if c.starts_with("select:") => {
                let key = &c[7..];
                if self.book.thread(key).is_none() {
                    return false;
                }
                self.reveal(key, false, cx);
            }
            // (`choose:KEY`, as a ⌘-click on its row: chosen with those
            // chosen, or taken from them; `choose-to:KEY`, as a ⇧-click:
            // every row from the last chosen to it.)
            c if c.starts_with("choose:") || c.starts_with("choose-to:") => {
                let (range, key) = c.split_once(':').map(|(how, k)| (how == "choose-to", k)).unwrap_or_default();
                let Some(row) = self.row(key) else { return false };
                let mods = olo_kit::list::Mods { command: !range, shift: range };
                self.choose(|l, _| l.click(row, mods), cx);
            }
            c if c.starts_with("search:") => {
                let text = c[7..].to_owned();
                self.search.update(cx, |f, cx| f.set_text(text.clone(), cx));
                self.find(text, cx);
            }
            c if c.starts_with("compose:") => {
                if self.leaving || self.quitting || resident::quit_pending() {
                    return false;
                }
                let to = c[8..].to_owned();
                self.compose(&to, cx);
            }
            c if c.starts_with("snooze:") => {
                let Ok(at) = c[7..].parse::<i64>() else { return false };
                return self.act(&chosen.unwrap_or_default(), Action::Snooze(at), cx).is_ok();
            }
            c if c.starts_with("move:") => {
                let to = c[5..].to_owned();
                return self.act(&chosen.unwrap_or_default(), Action::MoveTo(to), cx).is_ok();
            }
            c if c.starts_with("ask:") => {
                let q = c[4..].trim().to_owned();
                if q.is_empty() {
                    return false;
                }
                self.ask(q, cx);
            }
            // (`dismiss:ID`: one of what the assistant proposed, by its
            // card's id (its buttons' `dismiss-ID`), let go of. There's no
            // command that approves one: an agent that asked for a change
            // can't make it happen itself; the person's click does.)
            c if c.starts_with("dismiss:") || c.starts_with("cancel:") => {
                let Some(id) = c.split_once(':').and_then(|(_, n)| n.parse::<u64>().ok()) else { return false };
                cx.send(Msg::Dismiss(id));
            }
            c if c.starts_with("draft:") => {
                if self.leaving || self.quitting || resident::quit_pending() {
                    return false;
                }
                let id = c[6..].to_owned();
                self.open_draft(&id, cx);
            }
            _ => return false,
        }
        true
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        view::body(self, cx)
    }

    fn window_activated(&mut self, active: bool, cx: &mut Cx<Self>) {
        self.active = active;
        if active && let Some(n) = &self.notifier {
            let _ = n;
        }
        let _ = cx;
    }

    /// The main window's close closes the window, and Mail runs on with
    /// none (issue #89: Close and Quit are two things, as in BeOS), its
    /// service keeping the mail in step. First the same one check as
    /// Quit: the composers report to this window, so each is closed
    /// first (asked to save its changes), and a reply being sent or a
    /// save is waited for. (Close was Quit until then: it closed at
    /// once, a reply part way out with it: Astra's and Neon's reviews.)
    fn close_requested(&mut self, cx: &mut Cx<Self>) -> bool {
        self.close(cx);
        false
    }

    fn save_state(&mut self, _: &mut Cx<Self>) -> Option<String> {
        let turns = self.turns.iter().map(|t| (t.question.clone(), t.answer.clone(), t.failed)).collect();
        serde_json::to_string(&Saved {
            place: self.settings.place.clone(),
            selected: self.selected.clone(),
            chosen: if self.selected.is_none() { self.choice.keys.iter().cloned().collect() } else { Vec::new() },
            anchor: self.choice.anchor.clone(),
            cursor: self.choice.cursor.clone(),
            finding: self.finding.clone(),
            expanded: self.reading.expanded.iter().cloned().collect(),
            turns,
        })
        .ok()
    }
}

/// A place by an agent's name for it: a gathered one's id ("inboxes",
/// "unread"), or `ADDRESS/MAILBOX` (an account's).
fn place_of(name: &str) -> Option<Place> {
    if let Some(of) = Gathered::by_id(name) {
        return Some(Place::All { of });
    }
    let (account, folder) = name.split_once('/')?;
    Some(Place::Folder { account: account.to_owned(), folder: folder.to_owned() })
}

/// `--show KEY` among a launch's arguments: the message to show.
fn to_show(args: &[String]) -> Option<String> {
    let at = args.iter().position(|a| a == "--show")?;
    args.get(at + 1).cloned()
}

/// `olo-mail --print [--place ID] [--search WORDS]`: the conversations,
/// as JSON, from what's kept (the demo's, in the demo), with no window.
fn print(args: &[String]) -> std::process::ExitCode {
    let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1));
    let place = value("--place").and_then(|p| place_of(p)).unwrap_or_default();
    let (kept, snoozed) = kept_mail();
    let book = Book::new(kept, &snoozed, now());
    // (An account named by its address where only one has it: its id.)
    let place = match place {
        Place::Folder { account, folder } => Place::Folder { account: book.account(&account).map_or(account, |i| book.accounts[i].account.id()), folder },
        p => p,
    };
    let rows = match value("--search") {
        Some(words) => book.find(&place, &Query::parse(words)),
        None => book.list(&place),
    };
    let out: Vec<serde_json::Value> = rows
        .iter()
        .map(|&i| {
            let t = &book.threads[i];
            let newest = book.newest(t);
            serde_json::json!({
                "key": t.key,
                "account": book.accounts[t.account].account.address,
                "subject": t.subject,
                "people": book.people(t).iter().map(|p| p.shown().to_owned()).collect::<Vec<_>>(),
                "messages": t.letters.len(),
                "unread": t.unread,
                "starred": t.flagged,
                "attachments": t.attachments,
                "snoozed_until": t.snoozed,
                "latest": t.latest,
                "snippet": newest.s.snippet,
            })
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "place": place, "conversations": out })).unwrap_or_default());
    std::process::ExitCode::SUCCESS
}

fn main() -> std::process::ExitCode {
    olo_crash::install();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--print") => return print(&args),
        // Deskbar's widget (no window).
        Some("--glance") => return glance::serve(),
        // The session's service (no window). Not in the demo: it would keep
        // the person's own accounts and store in step, take the real
        // service's place and tell of their mail (the demo's window keeps
        // its own in step).
        Some("--service") => {
            if demo() {
                return std::process::ExitCode::SUCCESS;
            }
            let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
            let _ = tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).try_init();
            return service::run();
        }
        _ => {}
    }
    if instance::forward(APP_ID, &args) {
        return std::process::ExitCode::SUCCESS;
    }
    // An upgrade in place waits for what's being sent; carries the main
    // window's state and the composers open (each saved as it went).
    olo_kit::upgrade_waits_while(upgrade_busy);
    olo_kit::on_upgrade(carried);
    // (What an upgrade carried, for the first main window; with none
    // open then, none opens now.)
    let restored = olo_kit::restored_state();
    let windowless = startup_windowless(restored.as_deref());
    if let Some(state) = restored {
        resident::keep(state);
    }
    olo_kit::run(APP_ID, |app| {
        // Opened: the mail comes again, if Quit had stopped it. (Spawned
        // here, inside the kit's startup, after its environment changes,
        // so the worker never reads the environment beside kit's unsafe
        // mutations.)
        if !demo() {
            resident::mail_on(&olo_mail::store::root());
        }
        // Closing the window leaves Mail running, listed in Deskbar.
        olo_kit::stay_resident();
        // (On the app's looper alone, as both of these are.)
        let window = Rc::new(std::cell::RefCell::new(open_startup_window(windowless)));
        let open = window.clone();
        instance::listen(APP_ID, olo_kit::proxy());
        olo_kit::message_handler(app, move |message, _| handle_app_message(message, &open));
        APP_LOOPER_READY.store(true, std::sync::atomic::Ordering::Release);
        // Deskbar's Quit: the window's own Quit (composers asked first),
        // or with no window, Mail ends and the mail stops coming.
        olo_kit::on_quit_requested(app, move |_| deskbar_quit(&window));
    });
    std::process::ExitCode::SUCCESS
}

/// Deskbar Quit attempts: a token per attempt and the token a live window
/// confirmed it handled. The window-looper follow-up checks the ack and
/// tells the app looper when the window was gone before taking the message.
static NEXT_DESKBAR_QUIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DESKBAR_QUIT_ACTIVE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DESKBAR_QUIT_ACK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tells the app looper a Deskbar Quit's window never took its message.
pub(crate) struct DeskbarQuitUnhandled(u64, olo_kit::WindowId);

fn post_deskbar_quit_unhandled(token: u64, id: olo_kit::WindowId) {
    #[cfg(test)]
    {
        let tx = TEST_APP_LOOPER.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tx) = tx {
            let _ = tx.send(Box::new(DeskbarQuitUnhandled(token, id)));
            return;
        }
    }
    if APP_LOOPER_READY.load(std::sync::atomic::Ordering::Acquire) {
        olo_kit::proxy().send(DeskbarQuitUnhandled(token, id));
    } else if resident::quit_pending() {
        leave_without_window();
    }
}

/// The app looper's fallback when a Deskbar Quit's window was removed
/// before its looper took the message: drop the dead window handle so a
/// deferred launch opens a fresh window, and settle a still-pending Quit
/// through the windowless path (or in the demo, leave if the window is
/// gone). A pending Quit already settled/cancelled is left alone.
fn on_deskbar_quit_unhandled(token: u64, id: olo_kit::WindowId, window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>) {
    if DESKBAR_QUIT_ACTIVE.compare_exchange(token, 0, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire).is_err() {
        return;
    }
    {
        let mut slot = window.borrow_mut();
        if slot.as_ref().is_some_and(|w| w.id() == id) {
            slot.take();
        }
    }
    if resident::quit_pending() || demo() {
        leave_without_window();
    }
}

/// Deskbar's Quit on the app looper: publish the pending Quit before
/// posting the window's Msg::DeskbarQuit so a launch forwarded in the
/// interval before the window handles it is deferred, not treated as
/// staying. A follow-up on the window's looper confirms the live window
/// actually took the message; if its window was removed/closed first (or
/// the send/post fails), the app looper settles the pending Quit through
/// the windowless path instead of leaving it pending with no worker.
pub(crate) fn deskbar_quit(window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>) {
    let target = window.borrow().as_ref().filter(|w| w.is_open()).cloned();
    let Some(w) = target else {
        DESKBAR_QUIT_ACTIVE.store(0, std::sync::atomic::Ordering::Release);
        window.borrow_mut().take();
        leave_without_window();
        return;
    };
    if !demo() {
        resident::request_quit();
    }
    let token = NEXT_DESKBAR_QUIT.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    let id = w.id();
    DESKBAR_QUIT_ACTIVE.store(token, std::sync::atomic::Ordering::Release);
    // (If the looper ends without a live window having confirmed the
    // message, report it so the app looper settles the Quit instead of
    // leaving it pending with no worker. on_end runs immediately if the
    // looper already ended; the active token check there makes a send
    // failure's own windowless path win.)
    w.looper().on_end(move || {
        if DESKBAR_QUIT_ACK.load(std::sync::atomic::Ordering::Acquire) != token {
            post_deskbar_quit_unhandled(token, id);
        }
    });
    if !w.messenger().send(Msg::DeskbarQuit(token)) {
        DESKBAR_QUIT_ACTIVE.store(0, std::sync::atomic::Ordering::Release);
        {
            let mut slot = window.borrow_mut();
            if slot.as_ref().is_some_and(|w| w.id() == id) {
                slot.take();
            }
        }
        leave_without_window();
    }
}

/// Whether an upgrade's carried state says no main window was open:
/// startup opens none in the new process either.
pub(crate) fn startup_windowless(restored: Option<&str>) -> bool {
    restored.and_then(|s| serde_json::from_str::<Carried>(s).ok()).is_some_and(|c| c.windowless)
}

/// The main window startup opens, if any (`None` for a windowless start).
pub(crate) fn open_startup_window(windowless: bool) -> Option<WindowHandle<Mail>> {
    (!windowless).then(open_main)
}

/// The main window.
fn open_main() -> WindowHandle<Mail> {
    olo_kit::open_window(WindowOptions::new("Mail", 1180.0, 740.0).min_size(view::MIN_WIDTH, view::MIN_HEIGHT).keep_size("main"), Mail::new)
}

/// Ends Mail. A seam for tests, which have no running kit app to end.
fn end_mail() {
    #[cfg(test)]
    QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::Release);
    olo_kit::quit();
}

#[cfg(test)]
static QUIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub(crate) fn set_quit_worker_hook(hook: impl FnOnce() + Send + 'static) {
    resident::set_quit_worker_hook(hook);
}

#[cfg(test)]
pub(crate) fn quit_requested_for_tests() -> bool {
    QUIT_REQUESTED.load(std::sync::atomic::Ordering::Acquire)
}

/// Whether an upgrade in place waits: something is being sent or saved,
/// or a Quit is pending.
pub(crate) fn upgrade_busy() -> bool {
    composer::SENDING.load(std::sync::atomic::Ordering::SeqCst) > 0 || composer::SAVING.load(std::sync::atomic::Ordering::SeqCst) > 0 || resident::quit_pending()
}

/// Whether the app's message handler on its looper is set (so successful
/// windowed Quits are decided there with launch intake).
static APP_LOOPER_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
static TEST_APP_LOOPER: olo_sync::Mutex<Option<std::sync::mpsc::Sender<Box<dyn std::any::Any + Send>>>> = olo_sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_app_looper(tx: std::sync::mpsc::Sender<Box<dyn std::any::Any + Send>>) {
    *TEST_APP_LOOPER.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
}

/// The window's successful QuitResult, decided on the app looper together
/// with launch intake.
pub(crate) struct WindowedQuitOk;

/// Routes a successful windowed QuitResult to the app looper; false when
/// there is no app looper (a window opened by a unit test without run).
fn post_windowed_quit_ok() -> bool {
    #[cfg(test)]
    {
        let tx = TEST_APP_LOOPER.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tx) = tx {
            return tx.send(Box::new(WindowedQuitOk)).is_ok();
        }
    }
    if APP_LOOPER_READY.load(std::sync::atomic::Ordering::Acquire) {
        olo_kit::proxy().send(WindowedQuitOk);
        return true;
    }
    false
}

/// Launches accepted while a Quit was pending: delivered when the Quit is
/// cancelled or fails, or when a successful Quit is cancelled by the launch
/// itself so the surviving copy stays and reconciles the service. Only ever
/// held for the app's looper (short memory lock).
static DEFERRED_LAUNCHES: olo_sync::Mutex<Vec<Vec<String>>> = olo_sync::Mutex::new(Vec::new());

/// Asks Mail's main handler (on the app's looper) to deliver deferred
/// launches now that the pending Quit has settled.
pub(crate) struct FlushLaunches;

/// The windowless Quit worker's result, handled on the app's looper.
pub(crate) struct WindowlessQuitResult(pub(crate) Result<(), String>);

/// Whether a forwarded launch is waiting for a pending Quit to settle.
pub(crate) fn has_deferred_launches() -> bool {
    !DEFERRED_LAUNCHES.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// A launch forwarded to Mail (Deskbar's row, Mail chosen again, an
/// agent): while a Quit is pending it is accepted and deferred (never
/// dropped, and never refused so the launcher starts a second copy); else
/// a window with none open opens one where the last was left, or an open
/// one is raised and told it stays. Returns whether it was taken.
pub(crate) fn handle_launch(window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>, args: &[String]) -> bool {
    if resident::quit_pending() {
        DEFERRED_LAUNCHES.lock().unwrap_or_else(|e| e.into_inner()).push(args.to_vec());
        return true;
    }
    deliver_launch(window, args);
    true
}

fn deliver_launch(window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>, args: &[String]) {
    let mut window = window.borrow_mut();
    let main = match window.as_ref().filter(|w| w.is_open()) {
        Some(w) => {
            olo_kit::raise(Some(w));
            // (Asked for again: no longer closing once a message has gone.)
            w.messenger().send(Msg::Stay);
            w.clone()
        }
        None => window.insert(open_main()).clone(),
    };
    if let Some(key) = to_show(args) {
        main.messenger().send(Msg::Reveal(key));
    }
}

/// Delivers the launches deferred by a pending Quit (after cancellation,
/// failure, or a Quit superseded by the launch itself).
pub(crate) fn flush_deferred_launches(window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>) {
    let queued = std::mem::take(&mut *DEFERRED_LAUNCHES.lock().unwrap_or_else(|e| e.into_inner()));
    for args in queued {
        deliver_launch(window, &args);
    }
}

/// The app's messages on its looper: forwarded launches, deferred-launch
/// flushes from windows, and the result of a windowless Quit worker.
pub(crate) fn handle_app_message(message: Box<dyn std::any::Any + Send>, window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>) {
    if message.is::<FlushLaunches>() {
        flush_deferred_launches(window);
        return;
    }
    let message = match message.downcast::<WindowlessQuitResult>() {
        Ok(result) => {
            on_windowless_quit_result(result.0, window);
            return;
        }
        Err(message) => message,
    };
    let message = match message.downcast::<WindowedQuitOk>() {
        Ok(_) => {
            on_windowed_quit_ok(window);
            return;
        }
        Err(message) => message,
    };
    let message = match message.downcast::<DeskbarQuitUnhandled>() {
        Ok(unhandled) => {
            on_deskbar_quit_unhandled(unhandled.0, unhandled.1, window);
            return;
        }
        Err(message) => message,
    };
    if let Ok(launch) = message.downcast::<Launch>() {
        // (Accepted here, deferred if a Quit is pending: the launcher is
        // told ok either way, and a successful Quit is cancelled by the
        // deferred launch so the surviving copy stays and serves it.)
        let _ = launch.take();
        let _ = handle_launch(window, &launch.args);
    }
}

/// A windowed Quit worker succeeded, decided on the app looper where
/// launch intake is sequential with it: a deferred launch keeps Mail
/// alive, reconciles the service and is delivered; otherwise Mail ends.
fn on_windowed_quit_ok(window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>) {
    if has_deferred_launches() {
        if !demo() {
            resident::reopen_after_quit(&olo_mail::store::root());
        }
        if let Some(w) = window.borrow().as_ref().filter(|w| w.is_open()) {
            w.messenger().send(Msg::QuitSuperseded);
        }
        flush_deferred_launches(window);
    } else {
        end_mail();
    }
}

/// A windowless Quit settled on the app's looper: if a launch arrived
/// while it was pending, Mail stays, reconciles the service and delivers
/// it; otherwise Ok ends Mail and an error says so in an alert.
pub(crate) fn on_windowless_quit_result(result: Result<(), String>, window: &Rc<std::cell::RefCell<Option<WindowHandle<Mail>>>>) {
    match result {
        Ok(()) => {
            if has_deferred_launches() {
                if !demo() {
                    resident::reopen_after_quit(&olo_mail::store::root());
                }
                flush_deferred_launches(window);
            } else {
                end_mail();
            }
        }
        Err(e) => {
            flush_deferred_launches(window);
            let message = olo_kit::tr!("Mail didn’t quit: the service couldn’t be told ({}).", e);
            let _ = olo_kit::widgets::open_app_alert("Mail", "warning", &message, &["OK"], |_| {});
        }
    }
}

/// Mail quits with no window open (Deskbar's Quit): the mail stops
/// coming until Mail is opened again (the service told through the
/// store's folder), then the program ends. One pending Quit only; the
/// marker is written off the app's looper. If it couldn't be written
/// Mail stays resident (so the service keeps in step with a Mail that
/// didn't end) and says so in an alert.
fn leave_without_window() {
    if demo() {
        end_mail();
        return;
    }
    resident::request_quit();
    let root = olo_mail::store::root();
    let started = resident::start_quit(&root, |result| post_windowless_quit_result(result));
    match started {
        Ok(true) | Ok(false) => {}
        Err(e) => post_windowless_quit_result(Err(e.to_string())),
    }
}

/// Routes a windowless Quit worker's result to the app looper (the kit
/// proxy in the app, a test channel in tests, no-op only where no app
/// looper exists).
fn post_windowless_quit_result(result: Result<(), String>) {
    #[cfg(test)]
    {
        let tx = TEST_APP_LOOPER.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tx) = tx {
            let _ = tx.send(Box::new(WindowlessQuitResult(result)));
            return;
        }
    }
    olo_kit::proxy().send(WindowlessQuitResult(result));
}
#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;
#[cfg(test)]
mod tests;
