//! Files as Tracker sees them: entries with a kind and an icon, plus the
//! operations (trash, copy, move, rename, open) behind its menus.

use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

use olo_kit::SharedString;
use olo_xdg::{mime, open as opener};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    /// A link whose target is gone (deleted, moved, on a disk that isn't
    /// there): nothing to measure or open. Its Kind says "Broken Link",
    /// its Size nothing, and opening it says why it can't be (it showed
    /// the length of the target's name as its size, and opened an empty
    /// StyledEdit window: QA, 2026-11-28).
    pub broken: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub mode: u32,
    pub kind: Kind,
    /// The icon of the Olo application this program (or a link to it)
    /// is.
    pub app_icon: Option<&'static str>,
    /// Tracker shows the final name of a Browser or Chrome download and
    /// its progress when the file has `olo_kit_base::files::EXPECTED_SIZE`.
    pub downloading: Option<Option<u64>>,
    /// A link leading out of what the view may show (an Olo Agent Armada
    /// host's home, `armada://`), with where it says it leads: drawn as a
    /// broken link is ([`Entry::broken`] is set: nothing here to measure,
    /// follow or open), its Kind "Link to /etc".
    pub leads_out: Option<String>,
    /// The application it starts, when it is a launcher (a `.desktop`
    /// file on this computer). Views show that application's name and
    /// icon, and opening the item starts it (`launchers`).
    pub launcher: Option<std::sync::Arc<crate::launchers::Launcher>>,
    /// Its texts in a list, made when it's first drawn.
    pub shown: Shown,
}

/// What a list shows of an [`Entry`] (its name, Size, Modified and
/// Kind), made the first time it's drawn and kept with it: a list drawn
/// again (a live resize, a theme) doesn't format them again; and what it
/// is, as a number (`Entry::look`), worked out the first time a view
/// asks whether it changed. An item changed on disk comes as a new
/// entry, so they're never stale. (Allocated on demand: most entries
/// never show.)
#[derive(Clone, Default)]
pub struct Shown(std::sync::OnceLock<std::sync::Arc<ShownTexts>>, std::sync::OnceLock<u64>);

pub struct ShownTexts {
    pub name: SharedString,
    pub size: SharedString,
    modified: olo_sync::Mutex<Option<Modified>>,
    pub kind: SharedString,
}

struct Modified {
    format: (&'static str, bool),
    text: SharedString,
}

/// (Made of the entry's other fields: two entries alike in those are
/// alike.)
impl PartialEq for Shown {
    fn eq(&self, _: &Shown) -> bool {
        true
    }
}

impl std::fmt::Debug for Shown {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Shown")
    }
}

// Browser adds the download ID and a UUID to keep concurrent transfers
// apart. A .download suffix alone can belong to an ordinary file.
fn download_name(name: &str) -> Option<&str> {
    if let Some(done) = name.strip_suffix(olo_kit_base::files::DOWNLOADING) {
        return (!done.is_empty()).then_some(done);
    }
    let (stem, uuid) = name.strip_suffix(".download")?.rsplit_once('.')?;
    let (done, id) = stem.rsplit_once('.')?;
    if done.is_empty() || id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || uuid.len() != 36 {
        return None;
    }
    for (i, b) in uuid.bytes().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return None;
            }
        } else if !b.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(done)
}

impl Entry {
    /// What it is, as a number that differs from another entry's when
    /// anything a view shows of it from its own fields does (its path,
    /// size, date, kind, whether it's a link or a download): hashed once
    /// (`folder::row_key` adds what can change about it, its icon and
    /// mark).
    pub fn look(&self) -> u64 {
        *self.shown.1.get_or_init(|| {
            // (A launcher's program can be removed or installed while
            // the launcher's file stays the same.)
            let missing = self.launcher.as_ref().map(|l| (l.missing.is_some(), &l.label));
            olo_kit::style::key((&self.path, self.is_link, self.broken, &self.leads_out, self.size, self.modified, self.kind.name(), self.downloading, missing))
        })
    }

    /// Its texts in a list, made the first time they're asked for.
    pub fn shown(&self) -> &ShownTexts {
        self.shown.0.get_or_init(|| {
            let kind = match (self.downloading, self.broken) {
                (None, false) if self.launcher.is_none() => SharedString::new_static(self.kind.name()),
                _ => self.kind_text().into(),
            };
            std::sync::Arc::new(ShownTexts { name: self.label().to_owned().into(), size: self.size_text().into(), modified: olo_sync::Mutex::new(None), kind })
        })
    }

    /// Keep the formatted date across repaints and resizes. Only a row
    /// that comes into view after a settings change needs new text.
    pub fn modified_text(&self) -> SharedString {
        let format = olo_kit_base::files::time_format();
        let mut saved = self.shown().modified.lock().unwrap();
        if let Some(date) = saved.as_ref()
            && date.format == format
        {
            return date.text.clone();
        }
        let text: SharedString = format_time(self.modified).into();
        *saved = Some(Modified { format, text: text.clone() });
        text
    }

    /// Downloads show the final name. Launchers keep their file name
    /// until the main command has permission to run.
    pub fn label(&self) -> &str {
        if let Some(l) = &self.launcher {
            return &l.label;
        }
        match self.downloading {
            Some(_) => download_name(&self.name).unwrap_or(&self.name),
            None => &self.name,
        }
    }

    /// How far along a download being written is (0–1), if it knows.
    pub fn progress(&self) -> Option<f32> {
        let total = self.downloading.flatten().filter(|&t| t > 0)?;
        Some((self.size as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    /// Its Size column: a download's "3.1 of 10 MB"; nothing for a
    /// broken link, which has nothing to measure.
    pub fn size_text(&self) -> String {
        match (self.is_dir || self.broken, self.downloading.flatten()) {
            (true, _) => "—".into(),
            (false, Some(total)) => olo_kit_base::files::format_progress(self.size, total),
            (false, None) => format_size(self.size),
        }
    }

    /// Its Size column's text in `room` points: a download's "3.1 of 10
    /// MB" where that fits, else what's done so far, "3.1 MB" (its Kind
    /// says how far along it is), not "3.1 of 1…"; else `shown`'s.
    pub fn size_text_within(&self, room: f32) -> SharedString {
        let size = &self.shown().size;
        let font = olo_kit::style::ui_font(olo_kit::FontWeight::NORMAL);
        if self.downloading.is_some() && f32::from(olo_kit::style::text_width(size.clone(), olo_kit::style::PLAIN_SIZE, font)) > room {
            return format_size(self.size).into();
        }
        size.clone()
    }

    /// Its Kind column: "Downloading, 31%" for a download, "Broken Link"
    /// for a link whose target is gone, "Link to /etc" for one leading out
    /// of what the view may show.
    pub fn kind_text(&self) -> String {
        if let Some(to) = &self.leads_out {
            return olo_kit::tr!("Link to {}", to);
        }
        if self.broken {
            return olo_kit::tr!("Broken Link").into();
        }
        if let Some(l) = &self.launcher {
            let kind = if l.missing.is_some() { olo_kit::tr!("Broken Launcher") } else { olo_kit::tr!("Launcher") };
            return kind.into();
        }
        match (self.downloading, self.progress()) {
            (Some(_), Some(p)) => format!("Downloading, {}%", (p * 100.0).floor() as u32),
            (Some(_), None) => "Downloading".into(),
            (None, _) => self.kind.name().into(),
        }
    }

    /// Whether views draw the item faded with the broken mark: a broken
    /// link, or a launcher whose program is gone.
    pub fn faded(&self) -> bool {
        self.broken || self.launcher.as_ref().is_some_and(|l| l.missing.is_some())
    }
}

/// Why a link can't be opened, as it is when it's opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkProblem {
    /// What it points to isn't there.
    Missing,
    /// What it points to is a link to something that isn't there.
    Chain,
    /// What it points to is where this person may not go.
    NoPermission,
    /// It points through links that lead round in a loop.
    Loop,
    /// Anything else (a disk that doesn't answer; logged).
    Unreachable,
    /// It isn't there itself any more (gone since it was listed).
    Gone,
}

/// A link that can't be opened: its label, the folder it is in, why,
/// and what it points to (`.` and `..` taken out), for an alert.
#[derive(Debug, Clone, PartialEq)]
pub struct Unopened {
    pub label: String,
    pub folder: Option<PathBuf>,
    pub problem: LinkProblem,
    pub target: Option<PathBuf>,
}

/// Why the link at `path` can't be opened, looked at now (not as it was
/// listed: what it points to may be back, or gone, since), with what it
/// points to; None where `path` isn't a link or what it points to is
/// there. It reads the disk: for a worker thread.
pub fn link_problem(path: &Path) -> Option<(LinkProblem, Option<PathBuf>)> {
    if !fs::symlink_metadata(path).ok()?.file_type().is_symlink() {
        return None;
    }
    let e = fs::metadata(path).err()?;
    let problem = match (e.kind(), e.raw_os_error()) {
        // (A file where the way to it has a folder: as good as missing.)
        (std::io::ErrorKind::NotFound, _) | (_, Some(libc::ENOTDIR)) => LinkProblem::Missing,
        (std::io::ErrorKind::PermissionDenied, _) => LinkProblem::NoPermission,
        (_, Some(libc::ELOOP)) => LinkProblem::Loop,
        _ => {
            tracing::info!("link {}: {e}", path.display());
            LinkProblem::Unreachable
        }
    };
    // What it points to as written, joined to its folder: that is what's
    // looked at (with its "." and ".." taken out, "missing/../notes.txt"
    // was taken for the "notes.txt" beside it, which may well be there:
    // review, 2026-11-28); and shown so where taking them out could change
    // what it names (`collapses_safely`).
    let raw = fs::read_link(path).ok().map(|t| path.parent().map_or_else(|| t.clone(), |p| p.join(&t)));
    // (Where what it points to is there and a link itself, it's that
    // link's that's missing.)
    let problem = match &raw {
        Some(t) if problem == LinkProblem::Missing && fs::symlink_metadata(t).is_ok_and(|m| m.file_type().is_symlink()) => LinkProblem::Chain,
        _ => problem,
    };
    let target = raw.map(|t| if collapses_safely(&t) { lexical(&t) } else { t });
    Some((problem, target))
}

/// Whether taking `path`'s ".." out as written names what it names: each
/// ".." is after a folder that's there and is a folder, not a link (one
/// that isn't there, or a link to another, makes ".." mean something else
/// on the disk). It reads the disk: for a worker thread.
fn collapses_safely(path: &Path) -> bool {
    use std::path::Component;
    let mut at = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                if !fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
                    return false;
                }
                at.pop();
            }
            Component::CurDir => {}
            c => at.push(c),
        }
    }
    true
}

/// `path` with its "." and ".." taken out as written, not following any
/// link on the way (a link to "../Documents/a.txt" points to the
/// Documents beside its folder, and says so by that name).
fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // ("/.." is "/".)
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            c => out.push(c),
        }
    }
    out
}

/// `entries` parted, each local one looked at as it is now (not as it
/// was listed: a file since a link to nothing, a link since gone): those
/// that can be opened, read again, and those that can't, and why. It reads
/// the disk: for a worker thread.
pub fn reachable(entries: Vec<Entry>) -> (Vec<Entry>, Vec<Unopened>) {
    let permissions = std::sync::OnceLock::new();
    let (mut fine, mut unopened) = (Vec::new(), Vec::new());
    for e in entries {
        if is_remote(&e.path) {
            fine.push(e);
            continue;
        }
        let unopened_as = |problem, target| Unopened { label: e.label().to_owned(), folder: e.path.parent().map(Path::to_owned), problem, target };
        match link_problem(&e.path) {
            Some((problem, target)) => unopened.push(unopened_as(problem, target)),
            // (Gone itself: not the row it was, opened as if there.)
            None => match entry_checked(&e.path, Some(&permissions)).ok().flatten() {
                Some(fresh) => fine.push(fresh),
                None => unopened.push(unopened_as(LinkProblem::Gone, None)),
            },
        }
    }
    (fine, unopened)
}

/// What an alert says of links that can't be opened: which, in bold,
/// and why under it ("“a” can’t be opened." over "The item it points to
/// is missing: “b”.": both visual reviews, 2026-11-28), with what each
/// points to by name (and the folder that is in, where that isn't the
/// link's own); several together, once. None for none.
pub fn cannot_open_text(unopened: &[Unopened]) -> Option<String> {
    let (first, rest) = unopened.split_first()?;
    if rest.is_empty() {
        let name = first.target.as_ref().and_then(|t| t.file_name()).map(|n| n.to_string_lossy().into_owned());
        let folder = first.target.as_ref().and_then(|t| t.parent()).filter(|f| Some(*f) != first.folder.as_deref());
        let what = name.map(|name| match folder {
            Some(folder) => olo_kit::tr!("“{}” in {}", name, display_path(folder)),
            None => olo_kit::tr!("“{}”", name),
        });
        let why = match (first.problem, what) {
            // (The name last: a long one, which can't be broken, takes the
            // next line whole, not "is missing." left alone on it: Gemini's
            // look, 2026-11-28.)
            (LinkProblem::Missing, Some(what)) => olo_kit::tr!("The item it points to is missing: {}.", what),
            (LinkProblem::Missing, None) => olo_kit::tr!("The item it points to is missing.").to_owned(),
            (LinkProblem::Chain, Some(what)) => olo_kit::tr!("The link it points to, {}, points to an item that’s missing.", what),
            (LinkProblem::Chain, None) => olo_kit::tr!("The link it points to points to an item that’s missing.").to_owned(),
            (LinkProblem::NoPermission, Some(what)) => olo_kit::tr!("You don’t have permission to open the item it points to, {}.", what),
            (LinkProblem::NoPermission, None) => olo_kit::tr!("You don’t have permission to open the item it points to.").to_owned(),
            (LinkProblem::Loop, _) => olo_kit::tr!("It points through links that lead round in a loop.").to_owned(),
            (LinkProblem::Unreachable, Some(what)) => olo_kit::tr!("The item it points to, {}, can’t be reached.", what),
            (LinkProblem::Unreachable, None) => olo_kit::tr!("The item it points to can’t be reached.").to_owned(),
            (LinkProblem::Gone, _) => olo_kit::tr!("It’s no longer there.").to_owned(),
        };
        return Some(format!("{}\n\n{why}", olo_kit::tr!("“{}” can’t be opened.", first.label)));
    }
    let which = match rest {
        [second] => olo_kit::tr!("“{}” and “{}” can’t be opened.", first.label, second.label),
        _ => olo_kit::tr!("“{}” and {} other links can’t be opened.", first.label, rest.len()),
    };
    let all = |p: LinkProblem| unopened.iter().all(|u| u.problem == p);
    let why = if unopened.iter().all(|u| matches!(u.problem, LinkProblem::Missing | LinkProblem::Chain)) {
        olo_kit::tr!("The items they point to are missing.")
    } else if all(LinkProblem::NoPermission) {
        olo_kit::tr!("You don’t have permission to open the items they point to.")
    } else {
        olo_kit::tr!("The items they point to are missing or can’t be reached.")
    };
    Some(format!("{which}\n\n{why}"))
}

pub use olo_kit_base::files::{Kind, format_size, format_time, kind_for};
pub use olo_kit_base::tracker::{ARMADA_SCHEME, REX_SCHEME, RemoteScheme, RexPath};

/// Whether `path` addresses a remote host: a Rex host's (`rex://HOST/PATH`),
/// or an Olo Agent Armada host's home (`armada://HOST/~/PATH`).
pub fn is_remote(path: &Path) -> bool {
    RexPath::is_remote_path(path)
}

/// Parse `path` as a `RexPath` (of either scheme), if it is one.
pub fn rex_path(path: &Path) -> Option<RexPath> {
    RexPath::from_remote_path(path)
}

/// Parent directory of a local or `rex://` path.
pub fn parent_of(path: &Path) -> Option<PathBuf> {
    if let Some(rex) = rex_path(path) {
        return rex.parent().map(|p| p.to_path_buf());
    }
    if is_remote(path) {
        return None;
    }
    path.parent().map(Path::to_owned)
}

/// Append a child segment to a local or `rex://` folder path.
pub fn join_name(dir: &Path, name: &str) -> PathBuf {
    if let Some(rex) = rex_path(dir) {
        return rex.join(name).to_path_buf();
    }
    dir.join(name)
}

/// Leaf name of a local or `rex://` path.
pub fn leaf_name(path: &Path) -> String {
    if let Some(rex) = rex_path(path) {
        return rex.file_name().to_owned();
    }
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into())
}

/// Whether `path` equals `ancestor` or lies beneath it (handles both local and `rex://`).
/// Rejects unmatched `..` segments in home-relative `rex://` suffixes (e.g.
/// `~/../shared` is NOT beneath `~`, while hidden names like `..foo` are).
pub fn starts_with_dir(path: &Path, ancestor: &Path) -> bool {
    match (rex_path(path), rex_path(ancestor)) {
        (Some(p), Some(a)) => {
            if !p.host.eq_ignore_ascii_case(&a.host) {
                return false;
            }
            if p.path == a.path {
                return true;
            }
            let Some(tail) = (if a.path == "/" { p.path.strip_prefix('/') } else { p.path.strip_prefix(&a.path).and_then(|r| r.strip_prefix('/')) }) else {
                return false;
            };
            tail != ".." && !tail.starts_with("../")
        }
        (None, None) => path.starts_with(ancestor),
        _ => false,
    }
}

/// Child path segments from `ancestor` down to `path` (empty if equal, `None` if unrelated).
pub fn relative_segments(path: &Path, ancestor: &Path) -> Option<Vec<String>> {
    match (rex_path(path), rex_path(ancestor)) {
        (Some(p), Some(a)) => {
            if !p.host.eq_ignore_ascii_case(&a.host) {
                return None;
            }
            if p.path == a.path {
                return Some(Vec::new());
            }
            let tail = if a.path == "/" { p.path.strip_prefix('/')? } else { p.path.strip_prefix(&a.path)?.strip_prefix('/')? };
            if tail == ".." || tail.starts_with("../") {
                return None;
            }
            Some(tail.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect())
        }
        (None, None) => path.strip_prefix(ancestor).ok().map(|r| r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect()),
        _ => None,
    }
}

/// Lossless child components from `ancestor` down to `path` (preserving non-UTF-8
/// Unix filenames locally while reusing `relative_segments` for `rex://` paths).
pub fn relative_components(path: &Path, ancestor: &Path) -> Option<Vec<std::ffi::OsString>> {
    if is_remote(path) || is_remote(ancestor) {
        return relative_segments(path, ancestor).map(|v| v.into_iter().map(std::ffi::OsString::from).collect());
    }
    path.strip_prefix(ancestor).ok().map(|r| r.components().map(|c| c.as_os_str().to_os_string()).collect())
}

/// Append a lossless `OsStr` child segment to a local or `rex://` folder path.
pub fn join_os(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    if let Some(rex) = rex_path(dir) {
        return rex.join(&name.to_string_lossy()).to_path_buf();
    }
    dir.join(name)
}

/// Read metadata without opening a launcher or resolving its program or icon.
pub fn entry(path: &Path) -> Option<Entry> {
    entry_checked(path, None).ok().flatten()
}

/// Read an item for display or launch on a worker.
pub fn entry_on_worker(path: &Path) -> Option<Entry> {
    worker_reader()(path)
}

/// Use one permission snapshot per listing, search or batch of changes.
pub fn worker_reader() -> impl Fn(&Path) -> Option<Entry> + Send + Sync {
    let permissions = std::sync::OnceLock::new();
    move |path| entry_checked(path, Some(&permissions)).ok().flatten()
}

/// Fallible local/remote entry read used by strict listing verification so
/// metadata I/O and permission errors (e.g. a mode-`0444` directory whose names
/// can be enumerated without search permission) propagate instead of yielding
/// an apparently empty directory.
/// With `launchers`, a launcher's file is read (`launchers::read`): its
/// name and icon, and whether its program is there.
fn entry_checked(path: &Path, launchers: Option<&std::sync::OnceLock<olo_xdg::launcher::Permissions>>) -> std::io::Result<Option<Entry>> {
    if let Some(rex) = rex_path(path) {
        return Ok(crate::remote::stat(&rex).ok().and_then(|s| s.entry));
    }
    if is_remote(path) {
        return Ok(None);
    }
    let lmeta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let is_link = lmeta.file_type().is_symlink();
    // A link is what it points to; one pointing to nothing is broken,
    // and has only its own (its size the length of the target's name).
    let (meta, broken) = match is_link.then(|| fs::metadata(path)) {
        Some(Ok(target)) => (target, false),
        Some(Err(_)) => (lmeta, true),
        None => (lmeta, false),
    };
    let is_dir = meta.is_dir();
    let mode = meta.permissions().mode();
    let downloading = (!is_dir).then(|| download_name(path.file_name()?.to_str()?)).flatten().map(|done| (path.with_file_name(done), olo_kit_base::files::expected_size(path)));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
    // (A launcher is read as it is listed, on the lister's worker: a file
    // of a few hundred bytes, and only one named `….desktop`.)
    let launcher = if is_dir || broken || downloading.is_some() { None } else { launchers.and_then(|permissions| crate::launchers::read(path, permissions)) };
    Ok(Some(Entry {
        name,
        path: path.to_owned(),
        is_dir,
        is_link,
        broken,
        size: if is_dir || broken { 0 } else { meta.size() },
        modified: meta.modified().ok(),
        mode,
        // A download is the kind it will be.
        kind: kind_for(downloading.as_ref().map_or(path, |(done, _)| done.as_path()), is_dir, mode),
        app_icon: if is_dir || broken { None } else { app_icon(path, is_link) },
        launcher,
        downloading: downloading.map(|(_, total)| total),
        leads_out: None,
        shown: Shown::default(),
    }))
}

/// One of our applications' icons, for its program or a link to it.
fn app_icon(path: &Path, is_link: bool) -> Option<&'static str> {
    let target = if is_link { fs::read_link(path).ok()? } else { path.to_owned() };
    let name = target.file_name()?.to_str()?;
    olo_xdg::apps::OUR_APPS.iter().find(|(bin, _, _)| *bin == name).map(|(_, _, icon)| *icon)
}

/// The app id of the running application program `e` is (or links to),
/// when it can open another window: New Window asks it for one.
pub fn running_app(e: &Entry) -> Option<String> {
    e.app_icon?;
    let target = if e.is_link { fs::read_link(&e.path).ok()? } else { e.path.clone() };
    let bin = target.file_name()?.to_str()?;
    if !olo_xdg::apps::NEW_WINDOW.contains(&bin) {
        return None;
    }
    let id = olo_xdg::apps::app_id_of(bin)?;
    olo_kit_base::instance::running(&id).then_some(id)
}

/// Apps whose windows aren't grouped, as app_server's settings last said
/// (kept by the settings watch, so menus never wait for app_server).
pub static UNGROUPED: olo_sync::Mutex<Vec<String>> = olo_sync::Mutex::new(Vec::new());

/// The app id of the application `e` is: one of our programs (or a link
/// to one), or a `.desktop` entry (its id, which Wayland apps use).
pub fn app_id(e: &Entry) -> Option<String> {
    if e.is_dir {
        return None;
    }
    if e.app_icon.is_some() {
        let target = if e.is_link { fs::read_link(&e.path).ok()? } else { e.path.clone() };
        return olo_xdg::apps::app_id_of(target.file_name()?.to_str()?);
    }
    e.name.strip_suffix(".desktop").filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Group Windows for `e`'s app: shown when it is an application, checked
/// while its windows are grouped.
pub fn grouping_item(menu: olo_kit::Menu, e: Option<&Entry>) -> olo_kit::Menu {
    let Some(app) = e.and_then(app_id) else { return menu };
    let grouped = !UNGROUPED.lock().is_ok_and(|u| u.contains(&app));
    menu.item("Group Windows", "group-windows").checked(grouped)
}

/// Group or ungroup `e`'s app's windows (saved in app_server's settings).
pub fn toggle_grouping(e: Option<&Entry>) {
    if let Some(app) = e.and_then(app_id) {
        let grouped = !UNGROUPED.lock().is_ok_and(|u| u.contains(&app));
        olo_kit_base::settings::set_groups_windows(&app, !grouped);
    }
}

/// Ask the running app `app_id` for another window, off the UI thread.
pub fn new_window(app_id: String) {
    std::thread::spawn(move || olo_kit_base::instance::forward(&app_id, &["--new-window".to_owned()]));
}

pub fn list(dir: &Path, hidden: bool) -> std::io::Result<Vec<Entry>> {
    list_counting(dir, hidden, &std::sync::atomic::AtomicU64::new(0))
}

/// [`list`], counting items into `count` as it goes (for progress).
pub fn list_counting(dir: &Path, hidden: bool, count: &std::sync::atomic::AtomicU64) -> std::io::Result<Vec<Entry>> {
    if dir == Path::new(REX_SCHEME) {
        let mut hosts = crate::remote::hosts().map_err(std::io::Error::other)?;
        hosts.sort_by(|a, b| b.state.is_connected().cmp(&a.state.is_connected()).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())));
        let entries: Vec<Entry> = hosts
            .into_iter()
            .map(|h| Entry {
                path: RexPath::new(&h.label, "/").to_path_buf(),
                name: h.label,
                is_dir: true,
                is_link: false,
                broken: false,
                size: 0,
                modified: None,
                mode: 0o755,
                kind: Kind::Folder,
                app_icon: Some("network"),
                downloading: None,
                leads_out: None,
                launcher: None,
                shown: Shown::default(),
            })
            .collect();
        count.fetch_add(entries.len() as u64, std::sync::atomic::Ordering::Relaxed);
        return Ok(entries);
    }
    if let Some(rex) = rex_path(dir) {
        let res = crate::remote::list(&rex, hidden).map_err(std::io::Error::other)?;
        count.fetch_add(res.entries.len() as u64, std::sync::atomic::Ordering::Relaxed);
        return Ok(res.entries);
    }
    list_local_entries(dir, hidden, count, None, false, true)
}

/// [`list`] of a local folder with no launcher's file read: each listed
/// as the file it is. For a list made on the UI thread (the desktop's),
/// whose launchers a worker reads after.
pub fn list_quick(dir: &Path, hidden: bool) -> std::io::Result<Vec<Entry>> {
    list_local_entries(dir, hidden, &std::sync::atomic::AtomicU64::new(0), None, false, false)
}

/// List a local directory with per-entry cancellation checks and strict I/O
/// error propagation (for inline address verification, where a partial read
/// must not replace the currently shown folder).
pub fn list_local_cancellable(dir: &Path, hidden: bool, count: &std::sync::atomic::AtomicU64, cancel: &std::sync::atomic::AtomicBool) -> std::io::Result<Vec<Entry>> {
    list_local_entries(dir, hidden, count, Some(cancel), true, true)
}

fn list_local_entries(
    dir: &Path,
    hidden: bool,
    count: &std::sync::atomic::AtomicU64,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    strict_errors: bool,
    launchers: bool,
) -> std::io::Result<Vec<Entry>> {
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
        return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"));
    }
    let mut v = Vec::new();
    let permissions = launchers.then(std::sync::OnceLock::new);
    let mut rd = fs::read_dir(dir)?;
    loop {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"));
        }
        let Some(res) = rd.next() else { break };
        let e = match res {
            Ok(e) => e,
            Err(err) if strict_errors => return Err(err),
            Err(_) => continue,
        };
        let name = e.file_name();
        if !hidden && name.to_string_lossy().starts_with('.') {
            continue;
        }
        let en = match entry_checked(&e.path(), permissions.as_ref()) {
            Ok(en) => en,
            Err(err) if strict_errors => return Err(err),
            Err(_) => None,
        };
        if let Some(en) = en {
            v.push(en);
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    Ok(v)
}

pub fn home() -> PathBuf {
    // (Read once: it's asked for every row drawn, and the environment
    // is searched from its start each time.)
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())).clone()
}

/// A path for display, with the home folder shortened to `~`.
pub fn display_path(p: &Path) -> String {
    if let Some(rex) = rex_path(p) {
        return rex.to_uri();
    }
    match p.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Where a folder window says it is, in its path field: [`display_path`],
/// but the Trash by its name, as its tab and the desktop call it, and a
/// folder in it under that name. (The field said
/// "~/.local/share/Trash/files", a folder nobody chose or knows: QA 001.)
pub fn shown_place(p: &Path) -> String {
    match p.strip_prefix(trash_files()) {
        Ok(rest) if rest.as_os_str().is_empty() => olo_kit::words::tr("Trash").to_owned(),
        Ok(rest) => format!("{}/{}", olo_kit::words::tr("Trash"), rest.display()),
        Err(_) => display_path(p),
    }
}

/// Where an item in the Trash came from, and when it was put there (its
/// record's own time: written as it went). None where it has no record.
/// Reads the disk: call it on a worker.
pub fn trashed_from(item: &Path) -> Option<(PathBuf, Option<std::time::SystemTime>)> {
    let (origin, record) = trash_origin(item).ok()?;
    Some((origin, fs::metadata(record).and_then(|m| m.modified()).ok()))
}

/// A display name for a folder: "Home" for $HOME, the volume name for "/",
/// or `"folder — host"` for a remote Rex host folder.
pub fn display_name(path: &Path) -> String {
    if let Some(rex) = rex_path(path) {
        return rex.window_title();
    }
    if path == home() {
        return "Home".into();
    }
    if path == Path::new("/") {
        return volume_label();
    }
    if path == trash_files() {
        return "Trash".into();
    }
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// The boot volume's name, as BeOS showed it on the desktop: the
/// computer's. (`OLO_TRACKER_DEMO_VOLUME=NAME` gives it another, for
/// pictures taken on a computer whose own name isn't theirs to show:
/// tools/dev/readme-shots on a dev server.)
pub fn volume_label() -> String {
    if let Some(name) = std::env::var("OLO_TRACKER_DEMO_VOLUME").ok().filter(|n| !n.trim().is_empty()) {
        return name.trim().to_owned();
    }
    fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty() && s != "localhost").unwrap_or_else(|| "System".into())
}

// ---- operations ---------------------------------------------------------

pub use olo_files::file::{NotYours, OwnFolder, rename_new, rename_new_from};
pub use olo_files::trash::{Moved, claim, move_into_free, move_to_trash_in, trash_dir, trash_files, trash_is_empty, trash_name, trash_origin, unique, write_new};

pub use olo_files::names::{copy_name, copy_target};

pub fn new_folder(dir: &Path) -> std::io::Result<PathBuf> {
    if let Some(rex) = rex_path(dir) {
        let (made, _) = crate::remote::mkdir(&rex.join("New Folder"), true).map_err(std::io::Error::other)?;
        return Ok(made.to_path_buf());
    }
    let p = unique(dir, "New Folder");
    fs::create_dir(&p)?;
    Ok(p)
}

pub fn rename(path: &Path, name: &str) -> std::io::Result<PathBuf> {
    if name.is_empty() || name.contains('/') {
        return Err(std::io::Error::other("invalid name"));
    }
    if let Some(rex) = rex_path(path) {
        let parent = rex.parent().ok_or_else(|| std::io::Error::other("cannot rename root"))?;
        let to = parent.join(name);
        let moved = crate::remote::rename(&rex, &to, false).map_err(std::io::Error::other)?;
        return Ok(moved.to_path_buf());
    }
    let to = path.with_file_name(name);
    if to == path {
        return Ok(to);
    }
    // (Never over what has that name: not one that was looked for and
    // not seen (a link to nothing), nor one made since the look. BUG-16.)
    match rename_new(path, &to) {
        Ok(()) => Ok(to),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(std::io::Error::other("a file with that name already exists")),
        Err(e) => Err(e),
    }
}

pub fn make_link(path: &Path) -> std::io::Result<PathBuf> {
    let dir = path.parent().unwrap_or(Path::new("/"));
    let name = format!("{} link", path.file_name().unwrap_or_default().to_string_lossy());
    let to = unique(dir, &name);
    std::os::unix::fs::symlink(path, &to)?;
    Ok(to)
}

/// A link to `path` in `dir` ("name link" if `dir` is where it is).
pub fn link_into(path: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let to = if path.parent() == Some(dir) { unique(dir, format!("{name} link")) } else { unique(dir, &name) };
    std::os::unix::fs::symlink(path, &to)?;
    Ok(to)
}

/// A link to the program `path` in `dir`, named as the application is when
/// it is one of ours ("Terminal", not "olo-terminal").
pub fn app_link_into(path: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let name = olo_xdg::apps::OUR_APPS.iter().find(|(bin, _, _)| *bin == file).map_or(file.as_str(), |(_, name, _)| *name);
    let to = unique(dir, name);
    std::os::unix::fs::symlink(path, &to)?;
    Ok(to)
}

/// Text dropped on a folder, saved there as a clipping file named after
/// its first words (BeOS's Tracker made the same).
pub fn clipping(dir: &Path, text: &str) -> std::io::Result<PathBuf> {
    let first: String = text.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
    let mut name: String = first.chars().filter(|c| *c != '/' && !c.is_control()).take(40).collect();
    name = name.trim_matches(['.', ' ']).to_owned();
    if name.is_empty() {
        name = "Clipping".into();
    }
    let file_name = format!("{name} clipping.txt");
    if let Some(rex) = rex_path(dir) {
        let made = crate::remote::write_file(&rex.join(&file_name), true, text.as_bytes()).map_err(std::io::Error::other)?;
        return Ok(made.to_path_buf());
    }
    write_new(dir, &file_name, text.as_bytes())
}

/// A file dropped by its contents (`name`, `data`) into `dir`: under its
/// name, or a free one beside it.
pub fn save_new(dir: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    if let Some(rex) = rex_path(dir) {
        let made = crate::remote::write_file(&rex.join(name), true, data).map_err(std::io::Error::other)?;
        return Ok(made.to_path_buf());
    }
    write_new(dir, name, data)
}

/// A link dropped on a folder: a clipping holding its address, named by
/// its text (or its site).
pub fn link_clipping(dir: &Path, url: &str, title: &str) -> std::io::Result<PathBuf> {
    let site = url.split_once("://").map_or(url, |(_, r)| r).split(['/', '?', '#']).next().unwrap_or("").trim_start_matches("www.");
    let words = if title.trim().is_empty() || title.trim() == url { site } else { title };
    let mut name: String = words.chars().filter(|c| *c != '/' && !c.is_control()).take(40).collect();
    name = name.trim_matches(['.', ' ']).to_owned();
    if name.is_empty() {
        name = "Link".into();
    }
    let file_name = olo_kit::tr!("{} link clipping.txt", name);
    let body = format!("{url}\n");
    if let Some(rex) = rex_path(dir) {
        let made = crate::remote::write_file(&rex.join(&file_name), true, body.as_bytes()).map_err(std::io::Error::other)?;
        return Ok(made.to_path_buf());
    }
    write_new(dir, &file_name, body.as_bytes())
}

/// A picture pasted into a folder (`image/KIND` data from the
/// clipboard), saved there as "Pasted Picture" of its kind.
pub fn pasted_picture(dir: &Path, kind: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    let ext = match kind.trim_start_matches("x-") {
        "jpeg" | "jpg" | "pjpeg" => "jpg",
        "svg+xml" => "svg",
        "vnd.microsoft.icon" | "icon" => "ico",
        other => other,
    };
    let ext: String = ext.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let file_name = olo_kit::tr!("Pasted Picture.{}", if ext.is_empty() { "img" } else { &ext });
    if let Some(rex) = rex_path(dir) {
        let made = crate::remote::write_file(&rex.join(&file_name), true, data).map_err(std::io::Error::other)?;
        return Ok(made.to_path_buf());
    }
    write_new(dir, &file_name, data)
}

/// The name of the application `open` would use, when it is one of ours
/// (none for a broken link, which nothing opens).
pub fn opener_name(entry: &Entry) -> Option<String> {
    // (Nothing opens a launcher with another program: opening it starts
    // its application.)
    if entry.broken || entry.launcher.is_some() {
        return None;
    }
    let fmt = entry.mode & 0o170000;
    if fmt != 0 && fmt != 0o100000 && !entry.is_dir {
        return None;
    }
    match entry.kind {
        Kind::Folder => Some("Tracker".into()),
        Kind::Executable | Kind::Application => None,
        _ if is_remote(&entry.path) => {
            let mime = mime::from_name(&entry.name)?;
            opener::handler_cached(&mime).map(|h| h.name())
        }
        _ => opener::handler_cached(&mime::for_path(&entry.path)).map(|h| h.name()),
    }
}

/// Show any file in its own Viewer window.
/// A new Terminal tab in `dir` (in the Terminal window last in front;
/// a window if there is none).
pub fn open_in_terminal(dir: &Path) {
    let terminal = olo_xdg::find_program("olo-terminal").map_or_else(|| "olo-terminal".into(), PathBuf::into_os_string);
    if let Err(e) = opener::spawn(&[terminal, "--tab".into(), "-w".into(), dir.as_os_str().to_owned()]) {
        tracing::warn!("terminal in {}: {e}", dir.display());
    }
}

/// A new Rex workspace session in `dir` (or focuses the host in Rex for a remote folder).
pub fn open_in_rex(dir: &Path) {
    let rex = olo_xdg::find_program("olo-rex").map_or_else(|| "olo-rex".into(), PathBuf::into_os_string);
    if let Some(rp) = rex_path(dir) {
        if let Err(e) = opener::spawn(&[rex, "--focus-host".into(), rp.host.into()]) {
            tracing::warn!("rex host {}: {e}", dir.display());
        }
        return;
    }
    if let Err(e) = opener::spawn(&[rex, "--dir".into(), dir.as_os_str().to_owned()]) {
        tracing::warn!("rex in {}: {e}", dir.display());
    }
}

pub fn open_in_viewer(path: &Path) {
    if let Some(rp) = rex_path(path) {
        std::thread::spawn(move || match crate::remote::read_to_cache(&rp) {
            Ok(local) => {
                let viewer = olo_xdg::find_program("olo-viewer").map_or_else(|| "olo-viewer".into(), PathBuf::into_os_string);
                if let Err(e) = opener::spawn(&[viewer, local.into_os_string()]) {
                    tracing::warn!("viewer {}: {e}", rp.to_uri());
                }
            }
            Err(e) => crate::ask(crate::FolderAsk::Said(olo_kit::tr!("Couldn’t open “{}”: {}", rp.file_name(), e))),
        });
        return;
    }
    let viewer = olo_xdg::find_program("olo-viewer").map_or_else(|| "olo-viewer".into(), PathBuf::into_os_string);
    if let Err(e) = opener::spawn(&[viewer, path.as_os_str().to_owned()]) {
        tracing::warn!("viewer {}: {e}", path.display());
    }
}

/// Open a file with the right application: ours where we have one,
/// otherwise the user's default (see `olo_xdg::open`). Programs run. A
/// link that can't be opened says why instead (`open_files`).
pub fn open(entry: &Entry) {
    open_files(std::slice::from_ref(entry), None);
}

/// Opens files, each as `open` does, the links among them looked at
/// first as they are now, on a worker thread (`reachable`: reading a
/// link waits on its disk, and what it points to may have come back, or
/// gone, since it was listed): those that can't be opened are said in
/// one alert however many there are (a selection of broken links was a
/// stack of alerts: review, 2026-11-28), and the rest opened.
pub fn open_files(entries: &[Entry], from: Option<OpenedFrom>) {
    let (local, remote): (Vec<&Entry>, Vec<&Entry>) = entries.iter().partition(|e| !is_remote(&e.path));
    // (A link to a folder on a host is listed as the folder it leads to: gone into as one,
    // not read as a file there.)
    let folders = from.as_ref().map_or(0, |f| f.folders) + remote.iter().filter(|e| e.is_dir).count();
    for e in remote {
        open_one(e, from.as_ref(), folders);
    }
    if local.is_empty() {
        return;
    }
    let local: Vec<Entry> = local.into_iter().cloned().collect();
    std::thread::spawn(move || {
        let (fine, unopened) = reachable(local);
        // A folder now (a link to one that wasn't there when it was
        // listed): as a folder of the selection goes, in the window it
        // was opened from where it's the only one, else a window of its
        // own (it opened a window even for a lone folder in an existing
        // one: review, 2026-11-28).
        let folders = from.as_ref().map_or(0, |f| f.folders) + fine.iter().filter(|e| e.is_dir).count();
        for e in &fine {
            open_one(e, from.as_ref(), folders);
        }
        if let Some(why) = cannot_open_text(&unopened) {
            cannot_open(why);
        }
    });
}

/// Opens `e`, one of `folders` folders opened together from `from`: a file by its app, a
/// lone folder in the window it was opened from, several each in a window.
fn open_one(e: &Entry, from: Option<&OpenedFrom>, folders: usize) {
    match (from, e.is_dir) {
        (_, false) => open_now(e),
        (Some(f), true) if folders == 1 => crate::ask(crate::FolderAsk::GoIn { win: f.win, path: e.path.clone() }),
        (Some(f), true) => crate::holder().open_from(f.win, e.path.clone(), Some(f.path.clone())),
        (None, true) => crate::ask(crate::FolderAsk::Open { path: e.path.clone(), from: None }),
    }
}

/// The folder window a selection was opened in (`open_files`): its id
/// and folder, and how many folders of the selection it opened itself
/// (as they were listed).
#[derive(Clone, Debug)]
pub struct OpenedFrom {
    pub win: u64,
    pub path: PathBuf,
    pub folders: usize,
}

/// Shows `entry` in Viewer, looked at as it is now, on a worker (a link
/// to nothing since it was listed is said so, not handed to Viewer).
pub fn open_in_viewer_checked(entry: &Entry) {
    let entry = entry.clone();
    std::thread::spawn(move || {
        let (fine, unopened) = reachable(vec![entry]);
        if let Some(why) = cannot_open_text(&unopened) {
            return cannot_open(why);
        }
        if let Some(e) = fine.first() {
            open_in_viewer(&e.path);
        }
    });
}

/// Opens `entry`, a file, as it is (`open`).
fn open_now(entry: &Entry) {
    if let Some(rp) = rex_path(&entry.path) {
        let name = entry.name.clone();
        std::thread::spawn(move || match crate::remote::read_to_cache(&rp) {
            Ok(local) => {
                if let Err(e) = olo_protocol::launch::open(&opener::Target::Path(local)) {
                    crate::ask(crate::FolderAsk::Said(olo_kit::tr!("Couldn’t open “{}”: {}", name, e)));
                }
            }
            Err(e) => crate::ask(crate::FolderAsk::Said(olo_kit::tr!("Couldn’t open “{}”: {}", name, e))),
        });
        return;
    }
    // A launcher starts its application, asking first when Olo can't
    // vouch for what it runs. That reads files, so it runs off the UI
    // thread.
    if entry.launcher.is_some() {
        let e = entry.clone();
        std::thread::spawn(move || crate::launchers::open(&e, None));
        return;
    }
    // An archive Olo reads is looked into in Tracker, as a folder is.
    if !entry.is_dir && entry.kind == Kind::Archive && opens_inside(&entry.name) {
        crate::ask(crate::FolderAsk::OpenArchive(entry.path.clone()));
        return;
    }
    let (path, program) = (entry.path.clone(), matches!(entry.kind, Kind::Executable | Kind::Application));
    // Finding the handler reads files: not on the UI thread.
    std::thread::spawn(move || {
        let r = if program { opener::spawn(&[path.clone().into_os_string()]) } else { olo_protocol::launch::open(&opener::Target::Path(path.clone())) };
        if let Err(e) = r {
            tracing::warn!("open {}: {e}", path.display());
        }
    });
}

/// Says why something can't be opened, in a BeOS warning alert (from any
/// thread: an alert of the program's own).
pub fn cannot_open(why: String) {
    let _ = olo_kit::widgets::open_app_alert("Tracker", "warning", &why, &["OK"], |_| {});
}

/// Whether an archive by this name is one Tracker looks into (not a
/// package: an .rpm or .deb opens as it always has).
fn opens_inside(name: &str) -> bool {
    let n = name.to_lowercase();
    !(n.ends_with(".rpm") || n.ends_with(".deb"))
}

/// Recursive size of a folder and the number of items (files and folders)
/// inside it, for Get Info; capped by `limit` entries.
pub fn dir_size(path: &Path, limit: &mut u32) -> (u64, u64) {
    let (mut bytes, mut files) = (0, 0);
    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            if *limit == 0 {
                break;
            }
            *limit -= 1;
            if let Ok(m) = e.metadata() {
                if m.is_dir() {
                    let (b, f) = dir_size(&e.path(), limit);
                    bytes += b;
                    files += f + 1; // the folder is an item too
                } else {
                    bytes += m.len();
                    files += 1;
                }
            }
        }
    }
    (bytes, files)
}

/// Mounted volumes worth showing on the desktop: the root and anything
/// under /run/media or /media.
pub fn volumes() -> Vec<(String, PathBuf, &'static str)> {
    let mut v = vec![(volume_label(), PathBuf::from("/"), "disk")];
    if let Ok(m) = fs::read_to_string("/proc/mounts") {
        for line in m.lines() {
            let mut f = line.split_whitespace();
            let (_dev, mnt) = (f.next().unwrap_or(""), f.next().unwrap_or(""));
            let mnt = mnt.replace("\\040", " ");
            if mnt.starts_with("/run/media/") || mnt.starts_with("/media/") {
                let p = PathBuf::from(&mnt);
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(mnt.clone());
                v.push((name, p, "usb"));
            }
        }
    }
    v
}

/// Free / total bytes of the file system holding `path`.
pub fn fs_space(path: &Path) -> Option<(u64, u64)> {
    if is_remote(path) {
        return None;
    }
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs fills the zeroed struct we own.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        Some((st.f_bavail as u64 * st.f_frsize as u64, st.f_blocks as u64 * st.f_frsize as u64))
    }
}

pub fn permissions_string(mode: u32, is_dir: bool) -> String {
    let mut s = String::with_capacity(10);
    s.push(if is_dir { 'd' } else { '-' });
    for shift in [6, 3, 0] {
        let m = (mode >> shift) & 7;
        s.push(if m & 4 != 0 { 'r' } else { '-' });
        s.push(if m & 2 != 0 { 'w' } else { '-' });
        s.push(if m & 1 != 0 { 'x' } else { '-' });
    }
    s
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Rename never takes a name that is there, whatever is there: a link
    /// to nothing has the name too (looked for, it "wasn't there", and the
    /// rename went over it), and a file keeps its own. (BUG-16.)
    #[test]
    fn rename_never_takes_a_name_that_is_there() {
        let scratch = crate::test_dir::new("rename-");
        let dir = scratch.path();
        let (notes, link, other) = (dir.join("notes.txt"), dir.join("draft.txt"), dir.join("other.txt"));
        fs::write(&notes, "mine").unwrap();
        fs::write(&other, "another").unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), &link).unwrap();
        for taken in ["draft.txt", "other.txt"] {
            assert!(rename(&notes, taken).is_err(), "{taken} is taken");
        }
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is still there");
        assert_eq!((fs::read_to_string(&notes).unwrap(), fs::read_to_string(&other).unwrap()), ("mine".to_owned(), "another".to_owned()));
        assert_eq!(rename(&notes, "final.txt").unwrap(), dir.join("final.txt"));
        assert_eq!(fs::read_to_string(dir.join("final.txt")).unwrap(), "mine");
    }

    #[test]
    fn a_lists_texts_are_made_once_and_kept() {
        let e = Entry {
            path: PathBuf::from("/f/notes.txt"),
            name: "notes.txt".into(),
            is_dir: false,
            is_link: false,
            broken: false,
            size: 2048,
            modified: Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)),
            mode: 0o644,
            kind: Kind::Text,
            app_icon: None,
            downloading: None,
            leads_out: None,
            launcher: None,
            shown: Shown::default(),
        };
        let fresh = e.clone();
        let s = e.shown();
        assert_eq!((s.name.as_str(), s.size.as_str(), s.kind.as_str()), ("notes.txt", "2.0 KB", "Text"));
        assert_eq!(e.modified_text().as_str(), format_time(e.modified));
        // Made once: asked again, the same texts.
        assert!(std::ptr::eq(e.shown(), s));
        // An entry whose texts were made is the entry it was.
        assert_eq!(e, fresh);
        // A copy keeps them.
        assert_eq!(e.clone().shown().size.as_str(), "2.0 KB");
    }

    #[test]
    fn downloads_show_as_they_will_be() {
        let scratch = crate::test_dir::new("dl-");
        let dir = scratch.path();
        let p = dir.join("Report.pdf.crdownload");
        std::fs::write(&p, vec![0u8; 3 * 1024 * 1024 + 100_000]).unwrap();
        let e = entry(&p).unwrap();
        assert_eq!((e.label(), e.kind, e.downloading), ("Report.pdf", Kind::Pdf, Some(None)));
        assert_eq!(e.kind_text(), "Downloading");
        if olo_kit_base::files::set_expected_size(&p, 10 * 1024 * 1024) {
            let e = entry(&p).unwrap();
            assert_eq!(e.kind_text(), "Downloading, 30%");
            assert_eq!(e.size_text(), "3.1 of 10 MB");
        }
        let uuid = "97559cc6-3e24-4649-9af3-dd7c9d7ee72d";
        let p = dir.join(format!("May.2026.pdf.3.{uuid}.download"));
        std::fs::write(&p, b"data").unwrap();
        let e = entry(&p).unwrap();
        assert_eq!((e.label(), e.kind, e.downloading), ("May.2026.pdf", Kind::Pdf, Some(None)));
        assert_eq!(e.progress(), None);
        if olo_kit_base::files::set_expected_size(&p, 16) {
            let e = entry(&p).unwrap();
            assert_eq!(e.downloading, Some(Some(16)));
            assert_eq!(e.progress(), Some(0.25));
            assert_eq!(e.kind_text(), "Downloading, 25%");
        }
        for name in [
            ".crdownload".into(),
            ".download".into(),
            "name.download".into(),
            format!("name.a.{uuid}.download"),
            format!("name..{uuid}.download"),
            format!("name.3.{}.download", uuid.replace('-', "0")),
            format!("name.3.{}.download", uuid.replace('a', "g")),
            "name.3.bad.download".into(),
            format!(".3.{uuid}.download"),
        ] {
            let p = dir.join(&name);
            std::fs::write(&p, b"x").unwrap();
            let e = entry(&p).unwrap();
            assert_eq!(e.downloading, None, "{name}");
            assert_eq!(e.label(), name);
        }
    }

    #[test]
    fn launcher_reads_wait_for_the_worker() {
        use crate::launchers::READS;
        let dir = crate::test_dir::new("tracker-reads");
        let p = dir.path().join("sam.desktop");
        std::fs::write(&p, "[Desktop Entry]\nType=Application\nName=Sam\nExec=/bin/true sam\n").unwrap();
        READS.set(0);
        let item = entry(&p).unwrap();
        let _ = list_quick(dir.path(), false).unwrap();
        assert_eq!(READS.get(), 0);
        let (fresh, _) = reachable(vec![item]);
        assert!(fresh[0].launcher.is_some());
        assert_eq!(READS.get(), 1);
    }

    #[test]
    fn launcher_hides_an_unapproved_name_and_icon() {
        let dir = crate::test_dir::new("tracker-unapproved");
        let icon = dir.path().join("picture.svg");
        std::fs::write(&icon, "<svg/>").unwrap();
        let p = dir.path().join("notes.desktop");
        std::fs::write(&p, format!("[Desktop Entry]\nType=Application\nName=Report.pdf\nIcon={}\nExec=/bin/true %k\n", icon.display())).unwrap();
        let items = list(dir.path(), false).unwrap();
        let item = items.iter().find(|e| e.path == p).unwrap();
        assert_eq!((item.label(), crate::items::icon_of(item)), ("notes.desktop", "application"));
        assert_eq!(item.shown().name.as_ref(), "notes.desktop");
        assert_eq!(item.launcher.as_ref().unwrap().entry.name, "Report.pdf");
    }

    /// A file cannot supply its own display name before approval, even
    /// when its program is missing. Other text files keep their kind.
    #[test]
    fn a_missing_launcher_is_marked_broken_and_plain_text_stays_text() {
        let scratch = crate::test_dir::new("olo-tracker-launchers");
        let dir = scratch.path();
        let app = "[Desktop Entry]\nType=Application\nName=Zeta Mail\nExec=/bin/sh --app-id=zeta\nIcon=no-such-icon-anywhere\n";
        std::fs::write(dir.join("chrome-zeta-Default.desktop"), app).unwrap();
        std::fs::write(dir.join("chrome-gone-Default.desktop"), app.replace("Zeta Mail", "Alpha Drive").replace("/bin/sh", "/nonexistent/chromium-browser.sh")).unwrap();
        std::fs::write(dir.join("notes.desktop"), "some text\n").unwrap();
        std::fs::write(dir.join("beta.txt"), "b").unwrap();
        let mut all = list(dir, false).unwrap();
        crate::model::sort_entries(&mut all, Some((crate::model::SortKey::Name, true)));
        let shown: Vec<_> = all.iter().map(|e| (e.label(), e.shown().kind.to_string(), crate::items::icon_of(e), e.faded())).collect();
        assert_eq!(
            shown,
            [
                ("beta.txt", "Text".to_owned(), "text", false),
                ("chrome-gone-Default.desktop", "Broken Launcher".to_owned(), "application", true),
                ("chrome-zeta-Default.desktop", "Launcher".to_owned(), "application", false),
                ("notes.desktop", "Text".to_owned(), "text", false),
            ]
        );
        assert_eq!(opener_name(&all[2]), None, "it opens as itself, not in StyledEdit");
        // Listed for the UI thread, none is read: each is the file it is.
        assert!(list_quick(dir, false).unwrap().iter().all(|e| e.launcher.is_none()));
    }

    /// A link is what it points to; one whose target is gone says "Broken
    /// Link", has no size (not its target's name's length) and can't be
    /// opened, saying why, as it is when it's opened.
    #[test]
    fn broken_links_say_so() {
        let scratch = crate::test_dir::new("links-");
        let dir = scratch.path();
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        let target = dir.join("notes.txt");
        std::fs::write(&target, b"hello").unwrap();
        let (good, bad) = (dir.join("good.txt"), dir.join("broken_link.txt"));
        std::os::unix::fs::symlink(&target, &good).unwrap();
        std::os::unix::fs::symlink(dir.join("does_not_exist_target.txt"), &bad).unwrap();
        let e = entry(&good).unwrap();
        assert!(e.is_link && !e.broken);
        assert_eq!((e.size, e.kind, e.size_text().as_str(), e.kind_text().as_str()), (5, Kind::Text, "5 bytes", "Text"));
        assert_eq!(link_problem(&good), None);
        assert_eq!(link_problem(&target), None, "not a link");
        let b = entry(&bad).unwrap();
        assert!(b.is_link && b.broken);
        assert_eq!((b.size, b.size_text().as_str(), b.kind_text().as_str()), (0, "—", "Broken Link"));
        assert_eq!((b.shown().size.as_str(), b.shown().kind.as_str()), ("—", "Broken Link"));
        assert_ne!(b.look(), entry(&good).unwrap().look());
        assert_eq!(opener_name(&b), None);
        let why = |paths: &[&Path]| cannot_open_text(&reachable(paths.iter().map(|p| entry(p).unwrap()).collect()).1);
        assert_eq!(why(&[&bad]).unwrap(), "“broken_link.txt” can’t be opened.\n\nThe item it points to is missing: “does_not_exist_target.txt”.");
        assert_eq!(why(&[&good]), None);
        // To another folder, written relative with "." and ".." through
        // folders that are there: that folder said too, as it is, not as
        // written.
        let far = dir.join("inner/far.txt");
        std::os::unix::fs::symlink("./../inner/../away/./x.txt", &far).unwrap();
        let (_, unopened) = reachable(vec![entry(&far).unwrap()]);
        assert_eq!(unopened[0].target.as_deref(), Some(dir.join("away/x.txt").as_path()));
        let text = cannot_open_text(&unopened).unwrap();
        assert!(text.ends_with(&format!("missing: “x.txt” in {}.", display_path(&dir.join("away")))), "{text}");
        // Through a folder that isn't there: ".." after it isn't the
        // folder it's in, so it's looked at and shown as written; and the
        // "notes.txt" it would name taken out, there and a file, doesn't
        // make it a link to a link.
        let odd = dir.join("odd.txt");
        std::os::unix::fs::symlink("missing-dir/../notes.txt", &odd).unwrap();
        let (_, unopened) = reachable(vec![entry(&odd).unwrap()]);
        assert_eq!(unopened[0].problem, LinkProblem::Missing);
        assert_eq!(unopened[0].target.as_deref(), Some(dir.join("missing-dir/../notes.txt").as_path()));
        // Gone itself since it was listed: said so, not opened as the row
        // it was; a file since a link to nothing: looked at as it is.
        let gone_link = dir.join("gone_link.txt");
        std::os::unix::fs::symlink(&target, &gone_link).unwrap();
        let listed = entry(&gone_link).unwrap();
        std::fs::remove_file(&gone_link).unwrap();
        let (fine, unopened) = reachable(vec![listed]);
        assert!(fine.is_empty() && unopened[0].problem == LinkProblem::Gone, "{unopened:?}");
        assert!(cannot_open_text(&unopened).unwrap().ends_with("It’s no longer there."));
        let plain = dir.join("plain.txt");
        std::fs::write(&plain, b"x").unwrap();
        let listed = entry(&plain).unwrap();
        assert!(!listed.is_link);
        std::fs::remove_file(&plain).unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere.txt"), &plain).unwrap();
        let (fine, unopened) = reachable(vec![listed]);
        assert!(fine.is_empty() && unopened[0].problem == LinkProblem::Missing, "{unopened:?}");
        // Beside it, by "..": the same folder as the link's, so not said.
        let near = dir.join("inner/near.txt");
        std::os::unix::fs::symlink("../inner/gone.txt", &near).unwrap();
        assert!(why(&[&near]).unwrap().ends_with("is missing: “gone.txt”."));
        // As it is when opened, not as listed: back since, it opens; gone
        // since, it says so.
        let listed = entry(&bad).unwrap();
        std::fs::write(dir.join("does_not_exist_target.txt"), b"back").unwrap();
        let (fine, unopened) = reachable(vec![listed]);
        assert!(unopened.is_empty() && fine.len() == 1 && !fine[0].broken && fine[0].size == 4, "{fine:?}");
        let listed = entry(&good).unwrap();
        std::fs::remove_file(&target).unwrap();
        let (fine, unopened) = reachable(vec![listed]);
        assert!(fine.is_empty() && unopened[0].problem == LinkProblem::Missing);
        // A loop of links, and a folder this person may not go into.
        let looped = dir.join("loop.txt");
        std::os::unix::fs::symlink("loop.txt", &looped).unwrap();
        assert_eq!(link_problem(&looped).map(|(p, _)| p), Some(LinkProblem::Loop));
        // A link to a broken link: what it points to is there, a link to
        // what isn't.
        let chain = dir.join("chain.txt");
        std::os::unix::fs::symlink("inner/near.txt", &chain).unwrap();
        assert_eq!(
            why(&[&chain]).unwrap(),
            "“chain.txt” can’t be opened.\n\nThe link it points to, “near.txt” in inner, points to an item that’s missing.".replace("inner", &display_path(&dir.join("inner")))
        );
        let shut = dir.join("shut");
        std::fs::create_dir(&shut).unwrap();
        std::fs::write(shut.join("secret.txt"), b"x").unwrap();
        let barred = dir.join("barred.txt");
        std::os::unix::fs::symlink(shut.join("secret.txt"), &barred).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        // (Root goes anywhere: there it isn't barred.)
        let barred_problem = link_problem(&barred).map(|(p, _)| p);
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(barred_problem, Some(LinkProblem::NoPermission));
        }
        // Several: said together, once, and only those (`good`'s target
        // back).
        std::fs::write(&target, b"hello").unwrap();
        let two = why(&[&near, &far]).unwrap();
        assert_eq!(two, "“near.txt” and “far.txt” can’t be opened.\n\nThe items they point to are missing.");
        let three = why(&[&near, &far, &looped, &good]).unwrap();
        assert_eq!(three, "“near.txt” and 2 other links can’t be opened.\n\nThe items they point to are missing or can’t be reached.");
    }

    #[test]
    fn rex_home_relative_paths_reject_parent_traversal_and_non_utf8_local_components_roundtrip() {
        let home = PathBuf::from("rex://dev-box/~");
        assert!(starts_with_dir(Path::new("rex://dev-box/~/src/olo"), &home));
        assert_eq!(relative_segments(Path::new("rex://dev-box/~/src/olo"), &home), Some(vec!["src".to_owned(), "olo".to_owned()]));
        // Escaping `~` via `..` must NOT match `starts_with_dir` or produce traversal segments.
        assert!(!starts_with_dir(Path::new("rex://dev-box/~/../shared"), &home));
        assert_eq!(relative_segments(Path::new("rex://dev-box/~/../shared"), &home), None);
        assert!(!starts_with_dir(Path::new("rex://dev-box/~/.."), &home));
        assert_eq!(relative_segments(Path::new("rex://dev-box/~/.."), &home), None);
        assert!(!starts_with_dir(Path::new("rex://dev-box/~/src/../../etc"), &home));

        // Non-UTF-8 local column paths round-trip through relative_components + join_os.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let root = PathBuf::from("/tmp/root");
            let bad_seg = std::ffi::OsString::from_vec(b"dir-\xff".to_vec());
            let leaf = root.join(&bad_seg).join("sub");
            assert!(starts_with_dir(&leaf, &root));
            let comps = relative_components(&leaf, &root).unwrap();
            assert_eq!(comps, vec![bad_seg.clone(), std::ffi::OsString::from("sub")]);
            let rebuilt = comps.into_iter().fold(root.clone(), |at, c| join_os(&at, &c));
            assert_eq!(rebuilt, leaf);
        }

        // `list_local_cancellable` aborts promptly when `cancel` is already set —
        // even on an empty directory before `read_dir` runs.
        let scratch = crate::test_dir::new("cancel-list-");
        let dir = scratch.path();
        let counter = std::sync::atomic::AtomicU64::new(0);
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let err_empty = list_local_cancellable(dir, false, &counter, &cancel).unwrap_err();
        assert_eq!(err_empty.kind(), std::io::ErrorKind::Interrupted);
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        let err = list_local_cancellable(dir, false, &counter, &cancel).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);

        // `olo_xdg::mime::for_path` and `fs::opener_name` never block on an extensionless FIFO.
        let fifo = dir.join("pipe");
        let c_fifo = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: valid NUL-terminated path for mkfifo.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        let probe = fifo.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let m = olo_xdg::mime::for_path(&probe);
            let op = entry(&probe).and_then(|e| opener_name(&e));
            let _ = tx.send((m, op));
        });
        // (One that blocks never answers: 30 s is only how long a thread may be kept waiting
        // for its turn on a busy computer.)
        let res = rx.recv_timeout(std::time::Duration::from_secs(30));
        if res.is_err() {
            let _ = std::fs::OpenOptions::new().write(true).open(&fifo);
        }
        let (_, op) = res.expect("mime::for_path / opener_name hung on FIFO");
        assert_eq!(op, None);
    }
}
