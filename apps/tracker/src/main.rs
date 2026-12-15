//! Tracker: the desktop (icons for volumes, Home, Trash and ~/Desktop) and
//! spatial folder windows, one per folder on each workspace, as on BeOS.
//! On olo-kit: every window is its own view on a looper of its own, and
//! does what it can itself (lists its folder, selects, drags, takes
//! drops, edits a name). The app's looper is a hub ([`Hub`]): the windows
//! open, the file operations running and their history (Undo), the
//! folders followed on disk, Quick Look. A window asks things of it
//! through the proxy ([`ToHub`]) and is told what happened by a message;
//! what the windows all read (Undo's names, the places, the jobs running,
//! what each window shows) is the app's, behind locks.

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

mod appimages;
mod archive_win;
mod archives;
mod backups;
mod desktop;
mod filemanager;
mod holder;
mod ops;
mod panels;
mod quicklook;
mod rex;
mod thumbs;
mod undo;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use olo_kit::{
    WindowHandle, WindowOptions,
    instance::{self, Launch},
    notify::{Note, NoteEvent, NoteId, Notifier},
    places,
    widgets::open_app_alert,
    workspaces,
};
use olo_sync::Mutex;

// A folder's view is `olo-folder-view`'s (Tracker's windows, the Armada
// app's file manager), Find's engine `olo-find`'s; Tracker holds them
// (`holder.rs`).
use olo_find as find;
pub use olo_folder_view::{
    Entry, FolderAsk, JobKind, PendingRemoteSave, SavedFolder, ViewMode, WinInfo, confirm_empty_trash, copy_clip, dropped_into, hidden, info_of, now_on_disk, open_with, publish, say_leftovers,
    say_leftovers_alone, shared,
};
use olo_folder_view::{columns, folder, fs, goto, items, launchers, watch};

use crate::{
    desktop::{Desktop, DesktopMsg},
    folder::{FolderMsg, FolderWin},
    panels::{FindMsg, FindWin, InfoMsg, InfoWin, StatusWin},
    quicklook::{QuickLook, QuickMsg},
};

const APP_ID: &str = "olo.tracker";

/// What a window (or a worker of the app's) asks of the app, on its
/// looper.
pub enum ToHub {
    // ---- from workers ----
    JobDone(u64, ops::Outcome),
    /// A job has been running a while: time to show the status window.
    JobSlow(u64),
    /// Files changed in folders being shown.
    Changed(Vec<watch::Change>),
    /// Preferences ▸ Tracker changed (or was first read).
    Settings(olo_protocol::TrackerSettings),
    /// Deskbar moved (Preferences ▸ Deskbar ▸ Place): redraw any open desktop window.
    Deskbar(olo_protocol::deskbar::Spot),
    /// A panel changed the space available for desktop icons.
    FreeAreas,
    /// A picture is ready: a thumbnail, an AppImage's icon.
    Thumb,
    /// DiskBackup's service said which of a folder's files are backed up
    /// as they are now (None: it couldn't).
    Marks(PathBuf, Option<HashSet<String>>),
    /// DiskBackup went on or off, or finished a backup (on, its last).
    Backup(bool, Option<i64>),
    /// A remote `rex://HOST/PATH` was stat'ed off the looper for Reveal.
    RemoteRevealed {
        orig: PathBuf,
        in_parent: bool,
        result: Result<rex::StatResult, String>,
    },
    /// A remote rename finished off the looper.
    RemoteRenamed {
        win: Option<u64>,
        old: PathBuf,
        result: Result<PathBuf, String>,
    },
    /// A `.desktop` file renamed on a worker (a launcher, its name): what
    /// it was shown as, what was typed (`None` where typing again can't
    /// help) and how it went.
    Renamed {
        win: Option<u64>,
        old: PathBuf,
        current: String,
        again: Option<String>,
        result: Result<PathBuf, String>,
    },
    /// A step done there and then (a new folder, a paste, icons placed).
    Done(String, undo::Change),
    /// Quick Look's arrows: its window's selection a step on.
    LookStep(isize),
    LookClosed,
    StopJob(u64),
    /// Compress or Extract (`archives.rs`): `targets`, a name chosen for
    /// the archive; `password`, an archive's.
    ArchiveJob {
        kind: ops::Kind,
        sources: Vec<PathBuf>,
        dest: Option<PathBuf>,
        targets: Vec<PathBuf>,
        origin: Option<u64>,
        password: Option<String>,
        /// Keep the password in Passwords once the job has worked.
        keep: bool,
    },
    /// A window to another display has its copy there: it goes here.
    Gone(u64),
    ShowTrash(PathBuf, bool),
    /// What a folder window (or what it shares with the app) asks.
    Asked(FolderAsk),
}

pub fn to_hub(message: impl Into<ToHub>) {
    // (A `ToHub`, always: the looper takes nothing else.)
    let message: ToHub = message.into();
    olo_kit::proxy().send(message);
}

impl From<FolderAsk> for ToHub {
    fn from(ask: FolderAsk) -> ToHub {
        ToHub::Asked(ask)
    }
}

/// This Tracker shows the desktop (`Hub::open_desktop`): it doesn't quit
/// when asked to.
static SHOWS_DESKTOP: AtomicBool = AtomicBool::new(false);

/// Tracker's one way out, whenever Quit is asked (a folder window's Quit,
/// Deskbar's Quit, an agent's `QuitApp`). The desktop's Tracker stays:
/// ending it would take the desktop away until the session started it
/// again; Close All still closes its folder windows as any window's close
/// box does.
fn quit() {
    if SHOWS_DESKTOP.load(Ordering::Acquire) {
        tracing::info!("tracker: asked to quit; the desktop keeps running");
    } else {
        olo_kit::close_all_and_quit();
    }
}

/// The file operations running (Tracker Status shows them; an upgrade
/// waits for them).
static JOBS: Mutex<Vec<Arc<ops::Job>>> = Mutex::new(Vec::new());

/// The file operations running.
pub fn jobs() -> Vec<Arc<ops::Job>> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Jobs that finish sooner than this never show the status window.
const STATUS_DELAY: Duration = Duration::from_millis(400);
/// Jobs that ran this long notify when they finish.
const NOTIFY_AFTER: Duration = Duration::from_secs(10);
/// A Find window's results are followed in at most this many folders.
pub const FIND_FOLLOWS: usize = 256;

/// [`NOTIFY_AFTER`]; debug builds take `OLO_TRACKER_NOTIFY_AFTER_MS`
/// (tests have no ten-second copies).
fn notify_after() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("OLO_TRACKER_NOTIFY_AFTER_MS").ok().and_then(|v| v.parse().ok()) {
        return Duration::from_millis(ms);
    }
    NOTIFY_AFTER
}

// ---- the app's looper ---------------------------------------------------------

enum Win {
    Folder(WindowHandle<FolderWin>),
    Desktop(WindowHandle<Desktop>),
    Info(WindowHandle<InfoWin>),
    Find(WindowHandle<FindWin>),
}

/// One of Tracker's windows: the app's number for it, its window, and
/// (a folder's) the folder it was opened on, until it says what it shows.
struct Shown {
    id: u64,
    win: Win,
    path: Option<PathBuf>,
}

impl Shown {
    fn is_open(&self) -> bool {
        match &self.win {
            Win::Folder(w) => w.is_open(),
            Win::Desktop(w) => w.is_open(),
            Win::Info(w) => w.is_open(),
            Win::Find(w) => w.is_open(),
        }
    }

    fn raise(&self) {
        match &self.win {
            Win::Folder(w) => olo_kit::raise(Some(w)),
            Win::Desktop(w) => olo_kit::raise(Some(w)),
            Win::Info(w) => olo_kit::raise(Some(w)),
            Win::Find(w) => olo_kit::raise(Some(w)),
        };
    }
}

/// Quick Look, open: the window whose selection it shows, the item, and
/// its own window.
struct Looking {
    source: u64,
    path: PathBuf,
    window: WindowHandle<QuickLook>,
}

struct Hub {
    /// In opening order.
    windows: Vec<Shown>,
    next: u64,
    /// How new folder windows show their folder (Preferences ▸ Tracker).
    default_view: ViewMode,
    /// Running file operations, each with the window that started it.
    jobs: Vec<(Arc<ops::Job>, Option<u64>)>,
    next_job: u64,
    /// Edit ▸ Undo and Redo, for every window; and the jobs running whose
    /// outcome becomes a step (what to call it, and why it runs).
    history: undo::History<undo::Change>,
    recording: HashMap<u64, (String, undo::Purpose)>,
    /// The step each Undo's (or Redo's) job is taking back: what of it the
    /// job doesn't manage stays the next to try (`Change::left_after`).
    undoing: HashMap<u64, undo::Change>,
    status: Option<WindowHandle<StatusWin>>,
    /// Passwords to keep in Passwords once their job has worked, by job.
    keep_password: HashMap<u64, String>,
    go_to: Option<WindowHandle<goto::GoToWin>>,
    /// Long jobs say when they're done; Show opens where the items went.
    notes: Notifier,
    note_dirs: HashMap<NoteId, PathBuf>,
    /// Live updates for every folder shown (None if inotify is missing).
    watcher: Option<watch::Watcher>,
    /// What the watcher was last given.
    watched: BTreeSet<PathBuf>,
    look: Option<Looking>,
    preview_generation: u64,
}

/// What an upgraded Tracker needs to reopen its windows as they were.
/// The desktop comes back from `--desktop`.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    hidden: bool,
    folders: Vec<SavedFolder>,
    find: usize,
    #[serde(default)]
    desktop_selected: Vec<PathBuf>,
    /// A Tracker that shows the desktop keeps that role across an
    /// upgrade, even when `--desktop` reached it as a forwarded launch
    /// (its original arguments may say only `--file-manager`).
    #[serde(default)]
    desktop: bool,
}

/// What one window keeps for an upgrade (`View::save_state`).
#[derive(serde::Serialize, serde::Deserialize)]
pub enum SavedWindow {
    Folder(SavedFolder),
    Find,
    /// The desktop: what's selected on it.
    Desktop(Vec<PathBuf>),
}

/// Something couldn't be done: said as that, with a failure's icon (it
/// wore the blue "i" that news wears: QA 004).
fn error(message: String) {
    let _ = open_app_alert("Tracker", "warning", &message, &["OK"], |_| {});
}

impl Hub {
    fn shown(&self, id: u64) -> Option<&Shown> {
        self.windows.iter().find(|s| s.id == id)
    }

    fn folder(&self, id: u64) -> Option<&WindowHandle<FolderWin>> {
        match self.shown(id).map(|s| &s.win) {
            Some(Win::Folder(f)) => Some(f),
            _ => None,
        }
    }

    fn desktop(&self) -> Option<&WindowHandle<Desktop>> {
        self.windows.iter().find_map(|s| match &s.win {
            Win::Desktop(d) => Some(d),
            _ => None,
        })
    }

    fn take_id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The desktop (its window), unless this Tracker has it already: as it
    /// starts with `--desktop`, or told so by the session's Tracker when
    /// another, started by D-Bus as the file manager (`--file-manager`),
    /// was running first.
    fn open_desktop(&mut self, selected: Vec<PathBuf>) {
        if self.desktop().is_some() {
            return;
        }
        // The file manager can receive its first desktop by forwarding.
        static WATCH: std::sync::Once = std::sync::Once::new();
        WATCH.call_once(|| olo_kit::theme::on_free_areas_changed(|| to_hub(ToHub::FreeAreas)));
        olo_kit::stay_resident();
        SHOWS_DESKTOP.store(true, Ordering::Release);
        let id = self.take_id();
        let window = olo_kit::open_window(desktop::options(), move |cx| Desktop::new(id, selected, cx));
        self.windows.push(Shown { id, win: Win::Desktop(window), path: None });
        self.sync_watches();
    }

    /// The folder's window, brought forward, if it has one on this
    /// workspace; else a new one here (each workspace has its own).
    fn open_folder(&mut self, path: &Path) -> u64 {
        let local_unwrapped = fs::rex_path(path).and_then(|r| r.local_path());
        let path = local_unwrapped.as_deref().unwrap_or(path);
        let path = if fs::is_remote(path) {
            fs::rex_path(path).map_or_else(|| path.to_owned(), |r| r.to_path_buf())
        } else {
            let p = path.canonicalize().unwrap_or_else(|_| path.to_owned());
            // A recent folder now, for the Go menu and file panels (off the
            // looper).
            let visited = p.clone();
            std::thread::spawn(move || places::visited(&visited));
            p
        };
        self.open_resolved_folder(path)
    }

    fn open_resolved_folder(&mut self, path: PathBuf) -> u64 {
        if let Some(id) = self.folder_window(&path) {
            if let Some(s) = self.shown(id) {
                s.raise();
            }
            return id;
        }
        self.new_folder_window(path, self.default_view, (560, 380), |_| {})
    }

    fn new_folder_window(&mut self, path: PathBuf, view: ViewMode, (w, h): (u32, u32), setup: impl FnOnce(&mut FolderWin) + Send + 'static) -> u64 {
        let id = self.take_id();
        let (hidden, opened) = (hidden(), path.clone());
        let window = olo_kit::open_window(WindowOptions::new(fs::display_name(&path), w as f32, h as f32).min_size(240.0, 160.0), move |cx| {
            let mut f = FolderWin::new(id, opened, view, hidden, cx);
            // (Its size as it's opened: what it keeps for an upgrade
            // before it has drawn and found out.)
            f.size = (w, h);
            setup(&mut f);
            f
        });
        self.windows.push(Shown { id, win: Win::Folder(window), path: Some(path) });
        self.sync_watches();
        id
    }

    /// `path`'s window on this workspace, if there is one.
    fn folder_window(&mut self, path: &Path) -> Option<u64> {
        self.windows.retain(|s| s.is_open());
        self.windows
            .iter()
            .find(|s| {
                matches!(s.win, Win::Folder(_)) && {
                    let info = info_of(s.id);
                    info.as_ref().map(|i| i.path.as_path()).or(s.path.as_deref()) == Some(path) && info.and_then(|i| i.surface).and_then(workspaces::here_surface).unwrap_or(true)
                }
            })
            .map(|s| s.id)
    }

    /// Show `path`: a folder opens; anything else is selected in its
    /// folder's window. `rex://local/…` resolves directly to this desktop.
    fn reveal(&mut self, path: &Path) {
        if let Some(rp) = fs::rex_path(path) {
            if let Some(local) = rp.local_path() {
                if local.is_dir() {
                    self.open_folder(&local);
                } else {
                    self.show_in_parent(&local);
                }
                return;
            }
            let orig = rp.to_path_buf();
            std::thread::spawn(move || {
                let result = rex::stat(&rp);
                to_hub(ToHub::RemoteRevealed { orig, in_parent: false, result });
            });
            return;
        }
        if path.is_dir() {
            self.open_folder(path);
        } else {
            self.show_in_parent(path);
        }
    }

    /// Open `path`'s folder with it selected.
    fn show_in_parent(&mut self, path: &Path) {
        if let Some(rp) = fs::rex_path(path) {
            if let Some(local) = rp.local_path() {
                self.show_in_parent(&local);
                return;
            }
            let orig = rp.to_path_buf();
            std::thread::spawn(move || {
                let result = rex::stat(&rp);
                to_hub(ToHub::RemoteRevealed { orig, in_parent: true, result });
            });
            return;
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return };
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
        let id = self.open_folder(&dir);
        if let Some(f) = self.folder(id) {
            f.messenger().send(FolderMsg::Select(vec![dir.join(name)]));
        }
    }

    fn remote_revealed(&mut self, orig: PathBuf, in_parent: bool, result: Result<rex::StatResult, String>) {
        match result {
            Ok(st) if st.exists => {
                let canon = fs::RexPath::new(&st.host, &st.resolved);
                let is_dir = st.entry.as_ref().is_some_and(|e| e.is_dir);
                if is_dir && !in_parent {
                    self.open_folder(&canon.to_path_buf());
                } else if let Some(parent) = canon.parent() {
                    let id = self.open_folder(&parent.to_path_buf());
                    if let Some(f) = self.folder(id) {
                        f.messenger().send(FolderMsg::Select(vec![canon.to_path_buf()]));
                    }
                } else {
                    self.open_folder(&canon.to_path_buf());
                }
            }
            Ok(st) => {
                let shown = fs::RexPath::new(&st.host, &st.resolved).to_uri();
                error(olo_kit::tr!("There’s nothing at {}.", shown));
            }
            // Rex isn't running or the host is disconnected: open the folder
            // window so the window itself shows the live status and error.
            Err(_) => {
                self.open_folder(&orig);
            }
        }
    }

    fn open_info(&mut self, e: Entry) {
        let title = format!("{} info", e.name);
        let id = self.take_id();
        let window = olo_kit::open_window(WindowOptions::new(title, 360.0, 80.0).min_size(300.0, 80.0).fits_content().floating(), move |cx| InfoWin::new(id, e, cx));
        self.windows.push(Shown { id, win: Win::Info(window), path: None });
    }

    fn open_find(&mut self) {
        let id = self.take_id();
        let window = olo_kit::open_window(WindowOptions::new("Find", 680.0, 420.0).min_size(440.0, 260.0), move |cx| FindWin::new(id, cx));
        self.windows.push(Shown { id, win: Win::Find(window), path: None });
    }

    /// Go to File or Folder, from the window whose folder is `base` (a
    /// relative path is from there): the one open brought forward, else
    /// a new one.
    fn open_go_to(&mut self, base: PathBuf) {
        if let Some(w) = self.go_to.as_ref().filter(|w| w.is_open()) {
            olo_kit::raise(Some(w));
            return;
        }
        self.go_to = Some(goto::open(base));
    }

    fn reload_all(&mut self) {
        let hidden = hidden();
        for s in &self.windows {
            let _ = match &s.win {
                Win::Folder(f) => f.messenger().send(FolderMsg::Reload(hidden)),
                Win::Desktop(d) => d.messenger().send(DesktopMsg::Reload),
                _ => false,
            };
        }
    }

    /// Lay out the icons again when Deskbar or another panel moves.
    fn desktop_refresh(&self) {
        for s in &self.windows {
            if let Win::Desktop(d) = &s.win {
                d.messenger().send(DesktopMsg::Refresh);
            }
        }
    }

    /// The windows that show folders say what they show again (Undo's
    /// name, the places, marks, a thumbnail).
    fn refresh(&self) {
        for s in &self.windows {
            let _ = match &s.win {
                Win::Folder(f) => f.messenger().send(FolderMsg::Refresh),
                Win::Desktop(d) => d.messenger().send(DesktopMsg::Refresh),
                _ => false,
            };
        }
    }

    fn restore(&mut self, saved: Saved) {
        shared().hidden.store(saved.hidden, Ordering::Relaxed);
        if let Some(d) = self.desktop() {
            d.messenger().send(DesktopMsg::Select(saved.desktop_selected));
        }
        for f in saved.folders {
            let root = f.root_path();
            if !fs::is_remote(&root) && !root.is_dir() {
                continue;
            }
            let location = f.location_path();
            let selected = f.selected_paths();
            let sort = f.own_sort.then_some(f.sort);
            self.new_folder_window(root, f.view, f.size, move |w| {
                if sort.is_some() {
                    w.sort = sort;
                }
                w.restore_columns(location.as_deref(), &selected);
            });
        }
        for _ in 0..saved.find {
            self.open_find();
        }
    }

    fn handle_args(&mut self, args: &[String]) {
        // Never open operands from a Trash request on the ordinary launch socket.
        if requests_trash(args) {
            return;
        }
        let mut opened = false;
        let mut left = args.iter();
        while let Some(a) = left.next() {
            match a.as_str() {
                "--find" => {
                    self.open_find();
                    opened = true;
                }
                // Any app's Open in Tracker (`olo_kit_base::tracker`).
                "--reveal" => {
                    if let Some(p) = left.next() {
                        self.reveal(Path::new(p));
                    }
                    opened = true;
                }
                // (A Tracker D-Bus started as the file manager, then
                // the session's: the desktop is this one's to show.)
                "--desktop" => self.open_desktop(Vec::new()),
                FILE_MANAGER_ARG => {}
                // Another window, always (not one brought forward): home.
                "--new-window" => {
                    self.new_folder_window(fs::home(), self.default_view, (560, 380), |_| {});
                    opened = true;
                }
                p => {
                    let path = PathBuf::from(p);
                    if fs::is_remote(&path) {
                        self.reveal(&path);
                    } else if path.is_dir() {
                        self.open_folder(&path);
                    } else if let Some(e) = fs::entry(&path) {
                        fs::open(&e);
                    }
                    opened = true;
                }
            }
        }
        if !opened && !args.iter().any(|a| a == "--desktop" || a == FILE_MANAGER_ARG) {
            self.open_folder(&fs::home());
        }
    }

    /// A worker reads a .desktop file again to decide whether Edit Name
    /// changes the application name or renames the file.
    fn rename(&mut self, win: Option<u64>, p: &Path, name: &str) -> Option<PathBuf> {
        let current = fs::leaf_name(p);
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if launchers::may_be(p) {
            let (old, typed) = (p.to_owned(), name.to_owned());
            std::thread::spawn(move || {
                let Some((current, result, again)) = launchers::rename(&old, &typed) else { return };
                let again = again.then_some(typed);
                to_hub(ToHub::Renamed { win, old, current, again, result: result.map_err(|e| e.to_string()) });
            });
            return None;
        }
        if name == current {
            return None;
        }
        if fs::is_remote(p) {
            let old = p.to_owned();
            let new_name = name.to_owned();
            std::thread::spawn(move || {
                let result = fs::rename(&old, &new_name).map_err(|e| e.to_string());
                to_hub(ToHub::RemoteRenamed { win, old, result });
            });
            return None;
        }
        let r = fs::rename(p, name).map_err(|e| e.to_string());
        self.renamed(win, p, &current, Some(name), r)
    }

    /// What renaming `old` (shown as `current`) came to: the new path, or
    /// the failure said, then the name field open again with `again`, what
    /// was typed, where it is given.
    fn renamed(&mut self, win: Option<u64>, old: &Path, current: &str, again: Option<&str>, r: Result<PathBuf, String>) -> Option<PathBuf> {
        if let Ok(new) = &r
            && new != old
        {
            if let Some(d) = self.desktop() {
                // A desktop icon keeps its place under its new name.
                d.messenger().send(DesktopMsg::Renamed(vec![(old.to_owned(), new.clone())]));
            }
            self.done("Rename", undo::Change::Moved(vec![(old.to_owned(), new.clone())]));
        }
        self.reload_all();
        match r {
            Ok(new) => Some(new),
            Err(e) => {
                // (Said as a failure, and once it is read, its name field
                // open again with what was typed: a clash threw seventy
                // characters away, to be typed again. QA 004. After the
                // alert, not under it: the alert takes the keyboard, which
                // ends an edit by taking its name, and the same failure
                // was said twice.)
                let folder = win.and_then(|w| self.folder(w)).map(|f| f.messenger());
                let again = again.map(|typed| (old.to_owned(), typed.to_owned()));
                let _ = open_app_alert("Tracker", "warning", &olo_kit::tr!("Couldn’t rename “{}”: {}", current, e), &["OK"], move |_| {
                    if let (Some(folder), Some((path, typed))) = (&folder, &again) {
                        folder.send(FolderMsg::EditNameAgain(path.clone(), typed.clone()));
                    }
                });
                None
            }
        }
    }

    /// Watch exactly the local folders on screen: every folder window's folder
    /// and columns, the desktop's, items' Info and Find's results.
    fn sync_watches(&mut self) {
        self.windows.retain(|s| s.is_open());
        let mut want = BTreeSet::new();
        for s in &self.windows {
            match &s.win {
                Win::Desktop(_) => want.extend(desktop::watched()),
                // (A folder's window before it has said what it shows:
                // its folder.)
                _ => match info_of(s.id) {
                    Some(info) => want.extend(info.watched.into_iter().filter(|p| !fs::is_remote(p))),
                    None => want.extend(s.path.clone().filter(|p| !fs::is_remote(p))),
                },
            }
        }
        if want != self.watched {
            self.watched = want.clone();
            if let Some(w) = &mut self.watcher {
                w.set(want);
            }
            // (DiskBackup's marks for the folders shown now.)
            backups::shown(&self.watched, &olo_kit::proxy());
        }
    }

    // ---- Quick Look -------------------------------------------------------

    /// Space / ⌘Y: show the selection in Quick Look, or close it.
    fn toggle_quick_look(&mut self, source: u64) {
        if let Some(l) = self.look.as_ref().filter(|l| l.window.is_open())
            && l.source == source
        {
            l.window.messenger().send(QuickMsg::Close);
            return;
        }
        let Some(entry) = info_of(source).and_then(|i| i.selected) else { return };
        self.show_quick_look(source, entry);
    }

    fn show_quick_look(&mut self, source: u64, entry: Entry) {
        self.preview_generation += 1;
        let generation = self.preview_generation;
        let path = entry.path.clone();
        if let Some(l) = self.look.as_mut().filter(|l| l.window.is_open()) {
            l.source = source;
            l.path = path;
            l.window.messenger().send(QuickMsg::Show(source, entry, generation));
            return;
        }
        let window = olo_kit::open_window(quicklook::window_options(quicklook::window_title(&entry)), move |cx| QuickLook::new(source, entry, generation, cx));
        self.look = Some(Looking { source, path, window });
    }

    /// While Quick Look shows a window's selection, follow it as it moves.
    fn follow_selection(&mut self, id: u64) {
        let Some(l) = self.look.as_ref().filter(|l| l.window.is_open() && l.source == id) else { return };
        match info_of(id).and_then(|i| i.selected) {
            Some(e) if e.path != l.path => self.show_quick_look(id, e),
            _ => {}
        }
    }

    // ---- jobs ---------------------------------------------------------------

    /// Run a file operation in the background. Short ones finish without a
    /// trace; longer ones show in the Tracker Status window.
    fn start_job(&mut self, kind: ops::Kind, sources: Vec<PathBuf>, dest: Option<PathBuf>, origin: Option<u64>) {
        // (What it does is a step Undo takes back; emptying the Trash, permanent
        // remote deletes, and remote copies/cross-host moves aren't.)
        let any_remote = sources.iter().any(|s| fs::is_remote(s)) || dest.as_deref().is_some_and(fs::is_remote);
        let same_host_move =
            kind == ops::Kind::Move && dest.as_deref().and_then(fs::rex_path).is_some_and(|dr| sources.iter().all(|s| fs::rex_path(s).is_some_and(|sr| sr.host.eq_ignore_ascii_case(&dr.host))));
        let record = (kind != ops::Kind::EmptyTrash && kind != ops::Kind::Delete && (!any_remote || same_host_move)).then(|| (undo::name_of(kind).to_owned(), undo::Purpose::Do));
        self.run_job(kind, sources, dest, ops::Targets::Paths(Vec::new()), origin, record);
    }

    /// Edit ▸ Undo (or Redo): the step's inverse run as a job, what it
    /// does then the step for the other way (`undo.rs`).
    fn undo_redo(&mut self, redo: bool, origin: Option<u64>) {
        let step = if redo { self.history.take_redo() } else { self.history.take_undo() };
        let Some(step) = step else { return };
        let purpose = if redo { undo::Purpose::Redo } else { undo::Purpose::Undo };
        match step.change.inverse() {
            Some((kind, sources, targets)) => {
                self.undoing.insert(self.next_job, step.change);
                self.run_job(kind, sources, None, targets, origin, Some((step.name, purpose)));
            }
            // Desktop icons: back where they were, at once.
            None => {
                if let undo::Change::Placed(moved) = &step.change {
                    if let Some(d) = self.desktop() {
                        d.messenger().send(DesktopMsg::PutPlaces(moved.clone()));
                    }
                    self.history.record(purpose, step.name, undo::Change::swapped(moved));
                }
            }
        }
        self.refresh_menus();
    }

    /// A step done here and now (a rename, a new folder, icons placed: no
    /// job).
    fn done(&mut self, name: &str, change: undo::Change) {
        if change.is_empty() {
            return;
        }
        self.history.done(name, change);
        self.refresh_menus();
    }

    /// The windows' menus again (Undo's name changed).
    fn refresh_menus(&mut self) {
        let h = &self.history;
        // (Each says which step it takes: "Undo Move “notes 3.txt”".)
        let said = |label: String, step: Option<&olo_kit::undo::Step<undo::Change>>| match step.map(|s| s.change.what()).filter(|w| !w.is_empty()) {
            Some(what) => format!("{label} {what}"),
            None => label,
        };
        *shared().undo.lock().unwrap_or_else(|e| e.into_inner()) = [(said(h.undo_label(), h.next_undo()), h.can_undo()), (said(h.redo_label(), h.next_redo()), h.can_redo())];
        self.refresh();
    }

    fn run_job(&mut self, kind: ops::Kind, sources: Vec<PathBuf>, dest: Option<PathBuf>, targets: ops::Targets, origin: Option<u64>, record: Option<(String, undo::Purpose)>) {
        self.run_job_with(kind, sources, dest, targets, origin, record, None);
    }

    fn start_remote_save(&mut self, dir: PathBuf, save: PendingRemoteSave, origin: Option<u64>) {
        let Some(rex_dir) = fs::rex_path(&dir) else { return };
        let id = self.next_job;
        self.next_job += 1;
        let preview_name = save.preview_name().to_owned();
        let initial_len = save.raw_len() as u64;
        let to = format!(" to “{}”", fs::display_name(&dir));
        let title = format!("Saving “{preview_name}”{to}");
        let finished = format!("Finished saving “{preview_name}”{to}");
        let progress = Arc::new(ops::Progress::default());
        progress.total_bytes.store(initial_len, Ordering::Relaxed);
        progress.total_items.store(1, Ordering::Relaxed);
        progress.counting.store(false, Ordering::Relaxed);
        if let Ok(mut c) = progress.current.lock() {
            c.clone_from(&preview_name);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_wake = Arc::new(ops::CancelWake::new());
        let job = Arc::new(ops::Job {
            id,
            kind: ops::Kind::Copy,
            title,
            finished,
            dest: Some(dir),
            sources: vec![PathBuf::from(&preview_name)],
            progress: progress.clone(),
            cancel: cancel.clone(),
            cancel_wake: cancel_wake.clone(),
            started: Instant::now(),
        });
        std::thread::Builder::new()
            .name("tracker-paste".into())
            .spawn(move || {
                let mut out = ops::Outcome::default();
                let Some((name, data)) = save.materialize() else {
                    to_hub(ToHub::JobDone(id, out));
                    return;
                };
                progress.total_bytes.store(data.len() as u64, Ordering::Relaxed);
                if let Ok(mut c) = progress.current.lock() {
                    c.clone_from(&name);
                }
                let target = rex_dir.join(&name);
                match rex::write_file_with_progress(&target, true, &data, &progress, &cancel, Some(&cancel_wake)) {
                    Ok(made) => {
                        progress.done_bytes.store(data.len() as u64, Ordering::Relaxed);
                        progress.done_items.store(1, Ordering::Relaxed);
                        out.created.push(made.to_path_buf());
                    }
                    // Classify cancellation strictly from the operation result
                    // so a simultaneous Stop never masks an independent disk or
                    // permission error.
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                        out.cancelled = true;
                    }
                    Err(e) => {
                        out.error = Some(e.to_string());
                    }
                }
                to_hub(ToHub::JobDone(id, out));
            })
            .expect("thread");
        std::thread::spawn(move || {
            std::thread::sleep(STATUS_DELAY);
            to_hub(ToHub::JobSlow(id));
        });
        self.jobs.push((job, origin));
        self.share_jobs();
    }

    #[allow(clippy::too_many_arguments)]
    fn run_job_with(
        &mut self,
        kind: ops::Kind,
        sources: Vec<PathBuf>,
        dest: Option<PathBuf>,
        targets: ops::Targets,
        origin: Option<u64>,
        record: Option<(String, undo::Purpose)>,
        password: Option<String>,
    ) {
        let id = self.next_job;
        self.next_job += 1;
        if let Some(r) = record {
            self.recording.insert(id, r);
        }
        let job = Arc::new(ops::start_with(id, kind, sources, dest, targets, password, move |outcome| to_hub(ToHub::JobDone(id, outcome))));
        std::thread::spawn(move || {
            std::thread::sleep(STATUS_DELAY);
            to_hub(ToHub::JobSlow(id));
        });
        self.jobs.push((job, origin));
        self.share_jobs();
    }

    fn share_jobs(&self) {
        *JOBS.lock().unwrap_or_else(|e| e.into_inner()) = self.jobs.iter().map(|(j, _)| j.clone()).collect();
    }

    fn job_done(&mut self, id: u64, outcome: ops::Outcome) {
        let Some(i) = self.jobs.iter().position(|(j, _)| j.id == id) else { return };
        let (job, origin) = self.jobs.remove(i);
        self.share_jobs();
        // What it did, for Undo (or Redo): some of it, if it stopped part
        // way. A desktop icon moved back by an undone rename keeps its place.
        let undoing = self.undoing.remove(&id);
        if let Some((name, purpose)) = self.recording.remove(&id) {
            // (What an Undo or a Redo didn't take back and still could —
            // refused, stopped, part of it failed — stays the next to try:
            // dropped, the same ⌘Z took back an older step instead.)
            if let Some(left) = undoing.map(|step| step.left_after(&outcome)).filter(|left| !left.is_empty()) {
                self.history.put_back(purpose, name.clone(), left);
            }
            if let Some(change) = undo::Change::of(job.kind, &outcome) {
                if let (undo::Change::Moved(pairs), Some(d)) = (&change, self.desktop()) {
                    d.messenger().send(DesktopMsg::Renamed(pairs.clone()));
                }
                self.history.record(purpose, name, change);
            }
        }
        // (The Trash emptied: a step that put things there can't bring
        // them back, so it is no step any more.)
        if job.kind == ops::Kind::EmptyTrash {
            self.history.retain(undo::Change::still_in_the_trash);
        }
        self.refresh_menus();
        self.reload_all();
        // New items come up selected, as after a drop.
        if let Some(f) = origin.and_then(|k| self.folder(k))
            && !outcome.created.is_empty()
        {
            f.messenger().send(FolderMsg::Select(outcome.created.clone()));
        }
        // What an emptying couldn't remove stayed in the Trash, and why: a
        // warning alert over the window it was asked in, always (it is no
        // failure, and the person should know before they try again). It
        // is the emptying's only word: a note, "Finished emptying the
        // Trash", would say nothing more.
        let stayed = outcome.stayed.clone();
        if let Some(left) = stayed.clone() {
            match origin.and_then(|k| self.windows.iter().find(|s| s.id == k)).map(|s| &s.win) {
                Some(Win::Folder(f)) => {
                    f.messenger().send(FolderMsg::Leftovers(left));
                }
                Some(Win::Desktop(d)) => {
                    d.messenger().send(DesktopMsg::Leftovers(left));
                }
                _ => say_leftovers_alone(left),
            }
        }
        // A long job may have been left to run in the background: say it's
        // done.
        if stayed.is_none() && outcome.error.is_none() && !outcome.cancelled && job.started.elapsed() >= notify_after() {
            let note = Note::new(&job.finished);
            let note = if job.dest.is_some() { note.action("default", "Show") } else { note };
            let n = self.notes.show(None, note);
            if let Some(d) = job.dest.clone() {
                self.note_dirs.insert(n, d);
            }
        }
        // A password that worked, kept in Passwords as asked: the archive
        // made, or each one extracted.
        if let Some(pw) = self.keep_password.remove(&id)
            && outcome.error.is_none()
            && !outcome.cancelled
            && outcome.needs_password.is_none()
        {
            let archives = if matches!(job.kind, ops::Kind::Compress(_)) { outcome.created.clone() } else { job.sources.clone() };
            std::thread::spawn(move || {
                for a in archives {
                    if let Err(e) = archives::keep_password(&a, &pw) {
                        to_hub(FolderAsk::Said(olo_kit::tr!("The password of “{}” couldn’t be kept: {}", a.file_name().unwrap_or_default().to_string_lossy(), e)));
                    }
                }
            });
        }
        // An archive wants its password: asked for, then done again.
        if let Some(wrong) = outcome.needs_password {
            archives::AskPassword::open(archives::Again { kind: job.kind, sources: job.sources.clone(), dest: job.dest.clone(), origin }, wrong);
        }
        if let Some(e) = outcome.error {
            if outcome.stale_trash {
                error(e);
                return;
            }
            let what = job.title.chars().next().map(|c| c.to_lowercase().chain(job.title.chars().skip(1)).collect::<String>());
            error(olo_kit::tr!("An error occurred while {}: {}", what.unwrap_or_default(), e));
        }
    }

    // ---- messages ---------------------------------------------------------

    fn message(&mut self, message: Box<dyn std::any::Any + Send>) {
        use olo_kit::tracker::{TrashLaunch, TrashRequest};

        let message = match message.downcast::<TrashLaunch>() {
            Ok(launch) => {
                match launch.take() {
                    Some(TrashRequest::Move(paths)) => self.start_job(ops::Kind::RequestedTrash, paths, None, None),
                    Some(TrashRequest::Empty) => {
                        std::thread::spawn(|| {
                            let path = fs::trash_files();
                            to_hub(ToHub::ShowTrash(path.canonicalize().unwrap_or(path), !fs::trash_is_empty()));
                        });
                    }
                    None => {}
                }
                return;
            }
            Err(m) => m,
        };
        let message = match message.downcast::<Launch>() {
            Ok(launch) => return self.handle_args(&launch.args),
            Err(m) => m,
        };
        let message = match message.downcast::<NoteEvent>() {
            Ok(e) => {
                match *e {
                    NoteEvent::Action { id, token, .. } => {
                        if let Some(dir) = self.note_dirs.remove(&id) {
                            let path = dir.canonicalize().unwrap_or(dir);
                            match self.folder_window(&path).and_then(|k| self.folder(k)) {
                                Some(f) => {
                                    f.messenger().send(FolderMsg::Activate(token));
                                }
                                None => {
                                    self.open_folder(&path);
                                }
                            }
                        }
                    }
                    NoteEvent::Closed { id } => {
                        self.note_dirs.remove(&id);
                    }
                    NoteEvent::Replied { .. } => {}
                }
                return;
            }
            Err(m) => m,
        };
        let Ok(msg) = message.downcast::<ToHub>() else { return };
        match *msg {
            ToHub::Settings(s) => {
                self.default_view = s.default_view;
                let nav_changed = shared().show_navigator.swap(s.show_navigator, Ordering::Relaxed) != s.show_navigator;
                // (The columns' width: every window in columns draws
                // again at it.)
                if columns::follow_settings(&s) || nav_changed {
                    self.refresh();
                }
            }
            ToHub::Deskbar(spot) => {
                if desktop::set_deskbar_spot(spot) {
                    self.desktop_refresh();
                }
            }
            ToHub::FreeAreas => self.desktop_refresh(),
            ToHub::Thumb | ToHub::Asked(FolderAsk::Refresh) => self.refresh(),
            ToHub::JobSlow(id) => {
                if self.jobs.iter().any(|(j, _)| j.id == id) && self.status.as_ref().is_none_or(|w| !w.is_open()) {
                    self.status = Some(olo_kit::open_window(panels::status_options(), StatusWin::new));
                }
            }
            ToHub::JobDone(id, outcome) => self.job_done(id, outcome),
            ToHub::Changed(changes) => self.changed(changes),
            ToHub::Marks(dir, names) => {
                if backups::answered(dir, names, &olo_kit::proxy()) {
                    self.refresh();
                }
            }
            ToHub::Backup(on, last_ok) => {
                if backups::followed(&self.watched, &olo_kit::proxy(), on, last_ok) {
                    self.refresh();
                }
            }
            ToHub::Asked(FolderAsk::Told(id)) => {
                self.sync_watches();
                self.follow_selection(id);
            }
            ToHub::Asked(FolderAsk::Closed(id)) => {
                self.windows.retain(|s| s.id != id);
                shared().infos.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                self.sync_watches();
            }
            ToHub::Asked(FolderAsk::Open { path, from }) => {
                let id = self.open_folder(&path);
                if let (Some(from), Some(f)) = (from, self.folder(id)) {
                    f.messenger().send(FolderMsg::CameFrom(from));
                }
            }
            ToHub::Asked(FolderAsk::GoIn { win, path }) => match self.folder(win) {
                Some(f) => {
                    f.messenger().send(FolderMsg::GoTo(path));
                }
                None => {
                    self.open_folder(&path);
                }
            },
            ToHub::Asked(FolderAsk::NewWindow(path, view)) => {
                self.new_folder_window(path, view.unwrap_or(self.default_view), (560, 380), |_| {});
            }
            ToHub::Asked(FolderAsk::Reveal(path, true)) => self.show_in_parent(&path),
            ToHub::Asked(FolderAsk::Reveal(path, false)) => self.reveal(&path),
            ToHub::RemoteRevealed { orig, in_parent, result } => self.remote_revealed(orig, in_parent, result),
            ToHub::RemoteRenamed { win, old, result } => {
                self.reload_all();
                match result {
                    Ok(new) => {
                        self.done("Rename", undo::Change::Moved(vec![(old, new.clone())]));
                        if let Some(f) = win.and_then(|w| self.folder(w)) {
                            f.messenger().send(FolderMsg::Select(vec![new]));
                        }
                    }
                    Err(e) => error(olo_kit::tr!("Couldn’t rename “{}”: {}", fs::leaf_name(&old), e)),
                }
            }
            ToHub::Asked(FolderAsk::ToggleNavigator) => {
                let now = !shared().show_navigator.load(Ordering::Relaxed);
                shared().show_navigator.store(now, Ordering::Relaxed);
                olo_kit_base::settings::update(move |s| s.tracker.show_navigator = now);
                self.refresh();
            }
            ToHub::Asked(FolderAsk::GetInfo(entries)) => {
                for e in entries {
                    self.open_info(e);
                }
            }
            ToHub::Asked(FolderAsk::Find) => self.open_find(),
            ToHub::Asked(FolderAsk::GoTo(base)) => self.open_go_to(base),
            ToHub::Asked(FolderAsk::Rename { win, path, name }) => {
                if let Some(new) = self.rename(win, &path, &name)
                    && let Some(f) = win.and_then(|w| self.folder(w))
                {
                    f.messenger().send(FolderMsg::Select(vec![new]));
                }
            }
            ToHub::Renamed { win, old, current, again, result } => {
                if let Some(new) = self.renamed(win, &old, &current, again.as_deref(), result)
                    && let Some(f) = win.and_then(|w| self.folder(w))
                {
                    f.messenger().send(FolderMsg::Select(vec![new]));
                }
            }
            ToHub::Asked(FolderAsk::Job { kind, sources, dest, origin }) => self.start_job(kind.into(), sources, dest, origin),
            ToHub::Asked(FolderAsk::Incoming { .. }) => {}
            ToHub::Asked(FolderAsk::RemoteSave { dir, save, origin }) => self.start_remote_save(dir, save, origin),
            ToHub::Asked(FolderAsk::OpenArchive(path)) => {
                let options = archive_win::options(&path);
                olo_kit::open_window(options, move |cx| archive_win::ArchiveWin::new(path, cx));
            }
            ToHub::ArchiveJob { kind, sources, dest, targets, origin, password, keep } => {
                let record = Some((undo::name_of(kind).to_owned(), undo::Purpose::Do));
                if keep && let Some(pw) = &password {
                    self.keep_password.insert(self.next_job, pw.clone());
                }
                self.run_job_with(kind, sources, dest, targets.into(), origin, record, password);
            }
            ToHub::Asked(FolderAsk::Said(message)) => error(message),
            ToHub::Done(name, change) => self.done(&name, change),
            ToHub::Asked(FolderAsk::Made(name, made)) => self.done(&name, undo::Change::Made(made)),
            ToHub::Asked(FolderAsk::UndoRedo(redo, origin)) => self.undo_redo(redo, origin),
            ToHub::Asked(FolderAsk::Hidden) => {
                shared().hidden.fetch_xor(true, Ordering::Relaxed);
                self.reload_all();
            }
            ToHub::Asked(FolderAsk::ReloadAll) => self.reload_all(),
            ToHub::Asked(FolderAsk::Reread(paths)) => {
                if let Some(watcher) = &self.watcher {
                    watcher.reread(paths);
                } else {
                    std::thread::spawn(move || {
                        let read = fs::worker_reader();
                        let changes = paths.into_iter().filter_map(|path| Some(watch::Change::Item { dir: path.parent()?.to_owned(), entry: read(&path), path })).collect();
                        to_hub(ToHub::Changed(changes));
                    });
                }
            }
            ToHub::Asked(FolderAsk::QuickLook(source)) => self.toggle_quick_look(source),
            ToHub::Asked(FolderAsk::Look(source, entry)) => self.show_quick_look(source, entry),
            ToHub::LookStep(d) => {
                let Some(source) = self.look.as_ref().map(|l| l.source) else { return };
                let _ = match self.shown(source).map(|s| &s.win) {
                    Some(Win::Folder(f)) => f.messenger().send(FolderMsg::Step(d)),
                    Some(Win::Find(f)) => f.messenger().send(FindMsg::Step(d)),
                    _ => false,
                };
            }
            ToHub::LookClosed => {
                // The window it showed the selection of has the keyboard
                // again.
                if let Some(l) = self.look.take()
                    && let Some(s) = self.shown(l.source)
                {
                    s.raise();
                }
            }
            ToHub::StopJob(id) => {
                if let Some((job, _)) = self.jobs.iter().find(|(j, _)| j.id == id) {
                    job.request_cancel();
                }
            }
            ToHub::Gone(id) => {
                let _ = match self.shown(id).map(|s| &s.win) {
                    Some(Win::Folder(f)) => f.messenger().send(FolderMsg::Close),
                    Some(Win::Find(f)) => f.messenger().send(FindMsg::Close),
                    _ => false,
                };
            }
            ToHub::ShowTrash(path, ask) => {
                let id = self.open_resolved_folder(path);
                if ask && let Some(f) = self.folder(id) {
                    f.messenger().send(FolderMsg::AskEmptyTrash);
                }
            }
            ToHub::Asked(FolderAsk::Quit) => quit(),
        }
    }

    /// Changes seen on disk, to the windows showing them.
    fn changed(&mut self, changes: Vec<watch::Change>) {
        // (DiskBackup's marks of a folder changed: asked again.)
        let dirs: BTreeSet<&Path> = changes
            .iter()
            .filter_map(|c| match c {
                watch::Change::Item { dir, .. } | watch::Change::Rescan(dir) => Some(dir.as_path()),
                // (DiskBackup is asked of a folder as it is shown.)
                watch::Change::Watched(_) | watch::Change::Mounts => None,
            })
            .collect();
        let proxy = olo_kit::proxy();
        for dir in dirs {
            backups::changed(dir, &proxy);
        }
        let changes = Arc::new(changes);
        for s in &self.windows {
            match &s.win {
                Win::Folder(f) => f.messenger().send(FolderMsg::Changed(changes.clone())),
                Win::Desktop(d) => d.messenger().send(DesktopMsg::Changed(changes.clone())),
                Win::Info(i) => i.messenger().send(InfoMsg::Changed(changes.clone())),
                Win::Find(f) => f.messenger().send(FindMsg::Changed(changes.clone())),
            };
        }
    }
}

/// One window to another display (an agent screen's, or from one to the
/// person's): a folder or Find window goes as a Tracker there opens it,
/// as it was; the desktop and the rest stay.
fn move_window(surface: u32) -> Result<olo_kit::WindowMove, String> {
    let (id, info) = shared().infos.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(_, i)| i.surface == Some(surface)).map(|(id, i)| (*id, i.clone())).ok_or("it has no such window")?;
    let mut saved = Saved { hidden: hidden(), folders: Vec::new(), find: 0, desktop_selected: Vec::new(), desktop: false };
    match (info.folder, info.find) {
        (Some(f), _) => saved.folders.push(f),
        (None, true) => saved.find = 1,
        (None, false) if info.path == fs::home().join("Desktop") => return Err(olo_kit::words::tr("the desktop stays with its display").into()),
        _ => return Err(olo_kit::words::tr("only folder and Find windows move").into()),
    }
    Ok(olo_kit::WindowMove { args: Vec::new(), state: serde_json::to_string(&saved).ok(), gone: Box::new(move || to_hub(ToHub::Gone(id))) })
}

/// Started by D-Bus to be the file manager other programs ask
/// (`filemanager`): serving `org.freedesktop.FileManager1` without the
/// desktop and without opening a window of its own (Olo Doctor's "Always
/// Use Tracker" names it in the user's activation file for the name, so
/// D-Bus starts Tracker, never another file manager, when no Tracker has
/// it: as Olo restarts after an upgrade, or outside an Olo session).
/// Passed to a Tracker running already, it changes nothing.
pub const FILE_MANAGER_ARG: &str = "--file-manager";

// These invocations can finish before the kit starts the window loop.
fn command_language() {
    let settings = olo_kit_base::settings::current();
    olo_kit::words::start(settings.as_ref().map_or("en", |s| s.language.as_str()));
}

fn requests_trash(args: &[String]) -> bool {
    args.iter().any(|a| matches!(a.split_once('=').map_or(a.as_str(), |(name, _)| name), "--trash" | "--empty-trash"))
}

fn main() {
    olo_crash::install();
    // A session or install from before the rename (Tabula) carries on.
    olo_xdg::legacy::adopt();
    let Ok(args) = std::env::args_os().skip(1).map(|arg| arg.into_string()).collect::<Result<Vec<_>, _>>() else {
        command_language();
        eprintln!("{}", olo_kit::words::tr("Tracker needs file names in UTF-8."));
        std::process::exit(2);
    };
    if requests_trash(&args) {
        command_language();
        if let Err(e) = olo_kit::tracker::send_trash(&args) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if instance::forward(APP_ID, &args) {
        // The session's desktop, handed to a Tracker D-Bus started first
        // (as the file manager, `FILE_MANAGER_ARG`), which shows it now.
        // This process is the one the session looks after: it stays
        // while that one runs, so when that one goes the session starts
        // the desktop's Tracker again (gone at once, it was started
        // again and again, then left stopped).
        if args.iter().any(|a| a == "--desktop")
            && let Some(pid) = instance::running_pid(APP_ID)
        {
            instance::wait_for_exit(pid);
        }
        return;
    }
    // (Before any other thread: the few that read the text in pictures,
    // for Quick Look.)
    olo_preview::kit::at_start();
    olo_preview::audio::set_identity("Tracker", "olo-tracker");
    // (Tracker holds its folder windows, and reaches `rex://` through Rex.)
    olo_folder_view::set_holder(holder::Tracker);
    olo_folder_view::remote::set(olo_kit_base::tracker::RemoteScheme::Rex, holder::Rex);
    olo_kit::run(APP_ID, move |app| {
        olo_kit::tracker::listen_trash(olo_kit::proxy());
        olo_kit::menu::on_quit_shortcut(quit);
        instance::listen(APP_ID, olo_kit::proxy());
        // (What an emptying that never finished left hidden in the Trash —
        // Tracker killed, the power gone — is put back as this one starts:
        // off the window thread, and seen by whoever watches the Trash.)
        let _ = std::thread::Builder::new().name("trash-recover".into()).spawn(|| {
            let back = ops::recover_trash(&fs::trash_dir());
            if back > 0 {
                tracing::info!("tracker: {back} items an emptying cut short left are back in the Trash");
            }
        });
        workspaces::follow();
        thumbs::init(olo_kit::proxy());
        let watcher = watch::Watcher::new(|changes| to_hub(ToHub::Changed(changes)));
        olo_kit_base::settings::watch(|s| {
            if let Ok(mut u) = fs::UNGROUPED.lock() {
                *u = s.tiling.ungrouped_apps.clone();
            }
            to_hub(ToHub::Deskbar(s.deskbar.spot()));
            to_hub(ToHub::Settings(s.tracker))
        });
        let desktop_arg = args.iter().any(|a| a == "--desktop");
        // Folders opened at startup can't wait for the watcher's first
        // read: how they show, whether Navigator shows, how wide their columns
        // are, and where Deskbar sits.
        let current = olo_kit_base::settings::current().unwrap_or_default();
        desktop::set_deskbar_spot(current.deskbar.spot());
        let settings = current.tracker;
        shared().show_navigator.store(settings.show_navigator, Ordering::Relaxed);
        columns::follow_settings(&settings);
        let mut hub = Hub {
            windows: Vec::new(),
            next: 0,
            default_view: settings.default_view,
            jobs: Vec::new(),
            next_job: 1,
            history: undo::History::default(),
            recording: HashMap::new(),
            undoing: HashMap::new(),
            status: None,
            go_to: None,
            keep_password: HashMap::new(),
            notes: Notifier::new(olo_kit::proxy(), "Tracker", "olo-tracker"),
            note_dirs: HashMap::new(),
            watcher,
            watched: BTreeSet::new(),
            look: None,
            preview_generation: 0,
        };
        // DiskBackup, followed: its ticks (`backups`). Its state file is
        // written every 2 s while it backs up: looked at on the watch's
        // thread, the app told only when it went on or off or finished one.
        // Its state file only while it's set up (`backups::follow_state`).
        let following = Arc::new(Mutex::new(backups::set_up()));
        let backup_watch: Arc<OnceLock<olo_kit::watch::Watch>> = Arc::new(OnceLock::new());
        // What it shows told now, before the watch can tell anything newer,
        // and each later look read and told under `was`'s lock, so none
        // older comes after a newer one. (It had been read before the watch
        // and told after it, a newer state the watch had told then put back:
        // Astra's review, 2026-11-29.)
        let first = backups::state();
        to_hub(ToHub::Backup(first.0, first.1));
        let was = Arc::new(Mutex::new(first));
        let tell = move || {
            let mut was = was.lock().unwrap_or_else(|e| e.into_inner());
            let now = backups::state();
            if *was != now {
                *was = now;
                to_hub(ToHub::Backup(now.0, now.1));
            }
        };
        let followed_now = *following.lock().unwrap_or_else(|e| e.into_inner());
        let paths = std::iter::once(olo_protocol::diskbackup::Settings::path()).chain(followed_now.then(olo_protocol::diskbackup::State::path));
        let (kept, follows, told) = (backup_watch.clone(), following.clone(), tell.clone());
        let watch = olo_kit::watch::watch(paths, move |_| {
            if let Some(w) = kept.get() {
                backups::follow_state(w, &follows);
            }
            told();
        });
        // (Tracker's for as long as it runs. Set up or not, or its state
        // changed, since they were looked at, before the watch was kept
        // here: caught up with.)
        if let Some(w) = watch {
            let _ = backup_watch.set(w);
        }
        if let Some(w) = backup_watch.get() {
            backups::follow_state(w, &following);
        }
        tell();
        std::mem::forget(backup_watch);
        // What each window keeps, as one state: its folder windows as they
        // are, how many Find windows, what's selected on the desktop.
        olo_kit::on_upgrade(|windows| {
            let mut saved = Saved { hidden: hidden(), folders: Vec::new(), find: 0, desktop_selected: Vec::new(), desktop: SHOWS_DESKTOP.load(Ordering::Acquire) };
            for w in windows.iter().filter_map(|s| serde_json::from_str::<SavedWindow>(s).ok()) {
                match w {
                    SavedWindow::Folder(f) => saved.folders.push(f),
                    SavedWindow::Find => saved.find += 1,
                    SavedWindow::Desktop(selected) => saved.desktop_selected = selected,
                }
            }
            serde_json::to_string(&saved).ok()
        });
        olo_kit::on_move_window(move_window);
        // A file operation under way: the new version waits for it.
        olo_kit::upgrade_waits_while(|| !JOBS.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        let restored = olo_kit::restored_state().and_then(|s| serde_json::from_str::<Saved>(&s).ok());
        // (A desktop role acquired by a forwarded `--desktop` is kept
        // across the upgrade, though the re-executed arguments only say
        // how this Tracker was started.)
        let desktop = desktop_arg || restored.as_ref().is_some_and(|s| s.desktop);
        let file_manager = desktop || args.iter().any(|a| a == FILE_MANAGER_ARG);
        if desktop {
            hub.open_desktop(restored.as_ref().map(|s| s.desktop_selected.clone()).unwrap_or_default());
        }
        // The desktop doesn't quit: Deskbar offers no Quit for it, and an
        // agent's `QuitApp` leaves it running, logged. Ending it would take
        // the desktop away for the session to start again; closing its
        // folder windows instead is Close All, which an agent can ask for
        // by name. Asked of a Tracker showing no desktop (D-Bus's file
        // manager), its folder windows close and it quits, as any app's.
        // (Set here, decided when asked: a file manager is given the
        // desktop later, by `--desktop`.)
        olo_kit::on_quit_requested(app, |_| quit());
        if file_manager {
            // (Started by D-Bus for the name alone: it stays to answer.)
            olo_kit::stay_resident();
            // Other programs' "show in folder", while the desktop's Tracker
            // runs, or one D-Bus started for it (`filemanager`).
            let proxy = olo_kit::proxy();
            let _ = std::thread::Builder::new().name("tracker-filemanager".into()).spawn(move || {
                let reveal = move |paths: Vec<PathBuf>| {
                    let args = paths.into_iter().flat_map(|p| ["--reveal".to_owned(), p.display().to_string()]).collect();
                    proxy.send(Launch::new(args, None));
                };
                match filemanager::serve(reveal) {
                    Ok((_conn, ours)) => {
                        if !ours {
                            tracing::info!("tracker: {} is another program's for now: waiting for it", filemanager::NAME);
                        }
                        loop {
                            std::thread::park();
                        }
                    }
                    Err(e) => tracing::info!("tracker: not serving {}: {e}", filemanager::NAME),
                }
            });
        }
        match restored {
            Some(saved) => hub.restore(saved),
            None => hub.handle_args(&args),
        }
        olo_kit::message_handler(app, move |message, _| hub.message(message));
    });
}
