//! An update carried out by libalpm, pacman's own library, in one
//! transaction: the lists fetched, what the update comes to worked out
//! ([`Transaction::prepare`]: libalpm's plan, replacements and conflicts
//! included), and then that same plan carried out ([`Transaction::commit`])
//! or dropped. What the person reviews is exactly what is committed.
//!
//! libalpm is opened with `dlopen` when a transaction is first made, never
//! linked: Olo's releases are built on Fedora, which has no libalpm, and
//! the same program runs on both. Only libalpm 16 (pacman 7.1) is taken,
//! since its structures are read as that version lays them out.
//!
//! A transaction holds pacman's lock from the moment it's worked out until
//! it is committed or dropped, as pacman does while it asks to proceed. A
//! preview ([`Transaction::preview`]) takes no lock and can't be
//! committed: what the person sees when this session can't change the
//! system, worked out against Olo's copy of the lists.
//!
//! Every question libalpm asks ([`Question`]: a package to replace, one to
//! remove for a conflict, a held-back one to install, a damaged download
//! to delete, a provider to choose, a key to trust) goes to the caller
//! while libalpm waits for the answer, whether it comes while the lists
//! are fetched, while the plan is worked out or while it's committed.
//! Dropping a transaction before its commit is the only way to stop it: a
//! commit, downloads included, runs to its end.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::{CStr, CString, c_char, c_int, c_uint, c_ushort, c_void},
    path::{Path, PathBuf},
    sync::OnceLock,
};

use serde::{Deserialize, Serialize};

use crate::Config;

/// What a change does to one package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Install,
    Upgrade,
    Reinstall,
    Downgrade,
    Remove,
}

/// Why a package is in the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    /// Asked for: an update, a package removed or a file installed.
    Chosen,
    /// Another package in the plan needs it.
    Needed,
    /// Taken away because this package replaces it.
    ReplacedBy(String),
    /// Taken away because this package conflicts with it.
    ConflictsWith(String),
    /// Taken away because nothing needs it once the chosen ones go.
    Unneeded,
}

/// One package in the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub action: Action,
    pub name: String,
    /// The version installed afterwards, or the one removed.
    pub version: String,
    /// The version installed before, where one is replaced by this one.
    pub old: Option<String>,
    /// The repository it comes from ("local" for a file).
    pub repo: String,
    /// Bytes to download (0 where pacman's cache has it).
    pub download: u64,
    /// Its installed size, and the size of the version it replaces.
    pub size: u64,
    pub old_size: u64,
    pub reason: Reason,
}

/// What a transaction comes to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Planned {
    pub changes: Vec<Change>,
    /// libalpm's warnings, and its errors where it can't be done.
    pub problems: Vec<String>,
    /// Whether it can be carried out.
    pub ok: bool,
}

/// The helper sends the package names separately so the window can
/// describe a conflict in the user's language.
#[derive(Debug, Serialize, Deserialize)]
pub struct Collision {
    pub package: String,
    pub other: String,
    pub both_incoming: bool,
    pub files: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Failure {
    pub message: String,
    pub conflicts: Vec<Collision>,
    pub more: bool,
    /// None for failures before commit.
    pub logged: Option<bool>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, conflicts: Vec::new(), more: false, logged: None }
    }
}

/// A step of a transaction as it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// Fetching a repository's list.
    Syncing(String),
    /// Downloading a file (a package, or a list).
    Downloading(String),
    /// Checking the packages before anything changes (keys, signatures,
    /// conflicts between files, disk space).
    Checking,
    /// From here the system changes.
    Committing,
    Package {
        action: Action,
        name: String,
    },
    /// A hook after the change: its place, of how many, and what it does.
    Hook {
        done: u32,
        total: u32,
        what: String,
    },
    /// A line a package's install script says.
    Said(String),
    /// A settings file kept as it was, the package's own written beside it.
    Pacnew(String),
    Warning(String),
}

/// A question libalpm asks, which only the person can answer. Each is
/// answered with [`YES`] or [`NO`], but [`Question::Provider`], which is
/// answered with the place of the package chosen in its list.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Question {
    /// A packager's key to import into pacman's keyring.
    Key { fingerprint: String, owner: String },
    /// A package pacman.conf holds back (`IgnorePkg`, `IgnoreGroup`, or
    /// one held back in the review), which the update needs: install it
    /// anyway?
    Ignored { name: String },
    /// An installed package replaced by another of `repo`'s: replace it?
    Replace { old: String, new: String, repo: String },
    /// An installed package that conflicts with one coming: remove it?
    Conflict { installed: String, coming: String },
    /// A downloaded package file that is damaged: delete it?
    Corrupted { file: String, why: String },
    /// Packages whose dependencies can't be met: update without them?
    Skip { names: Vec<String> },
    /// Several packages provide what `needed` names: which one?
    Provider { needed: String, choices: Vec<String> },
}

/// The answers to a yes-or-no [`Question`].
pub const YES: i32 = 1;
pub const NO: i32 = 0;

/// What a transaction says as it goes. What the callback returns answers
/// `Asked` (a [`Question`]'s answer), and is ignored for anything else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Heard {
    Step(Step),
    /// Bytes downloaded of the packages, of how many.
    Downloaded { done: u64, total: u64 },
    Asked(Question),
}

/// Where a transaction says what it hears, and is answered.
pub type Hear<'a> = dyn FnMut(Heard) -> i32 + 'a;

/// The failures a person can act on, said plainly (OS Updates translates
/// them: each is in its catalogs).
pub const PLAN_CHANGED: &str = "The replacement changed. Check for updates again.";
pub const LOCKED: &str = "Another program is changing packages (pacman, perhaps in a terminal). Try again once it’s done.";
pub const NOT_DOWNLOADED: &str = "Some packages couldn’t be downloaded: the mirrors couldn’t be reached, or are behind. Try again later.";
pub const UNTRUSTED: &str = "A package’s signing key wasn’t trusted, so nothing was changed.";
pub const NO_SPACE: &str = "There isn’t enough free disk space for the update. Clean the package cache (Maintenance), then try again.";
/// A plan the person turned down, dropped with nothing changed.
pub const STOPPED: &str = "Stopped before anything was changed.";

// libalpm 16's numbers (alpm.h).
const SIG_PACKAGE: c_int = 1;
const SIG_DATABASE: c_int = 1 << 10;
const DB_USAGE_INSTALL: c_int = 1 << 2;
const FLAG_NOSAVE: c_int = 1 << 2;
const FLAG_RECURSE: c_int = 1 << 5;
const FLAG_NOLOCK: c_int = 1 << 17;
const ERR_DISK_SPACE: c_int = 7;
const ERR_HANDLE_LOCK: c_int = 10;
const ERR_DB_INVALID_SIG: c_int = 17;
const ERR_PKG_INVALID_SIG: c_int = 37;
const ERR_PKG_MISSING_SIG: c_int = 38;
const ERR_SIG_MISSING: c_int = 43;
const ERR_SIG_INVALID: c_int = 44;
const ERR_UNSATISFIED_DEPS: c_int = 45;
const ERR_CONFLICTING_DEPS: c_int = 46;
const ERR_FILE_CONFLICTS: c_int = 47;
const ERR_RETRIEVE_PREPARE: c_int = 48;
const ERR_RETRIEVE: c_int = 49;
const ERR_LIBCURL: c_int = 52;
const LOG_ERROR: c_int = 1;
const LOG_WARNING: c_int = 2;
// alpm_depmod_t: what a dependency's version says of the one it names.
const DEP_MOD_EQ: c_int = 2;
const DEP_MOD_LE: c_int = 4;
const DEP_MOD_LT: c_int = 6;

/// The signature levels pacman.conf asks for, as libalpm takes them: the
/// default's, a file installed from the disk's, one downloaded's, and
/// each repository's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigLevels {
    pub default: i32,
    pub local_file: i32,
    pub remote_file: i32,
    pub repos: BTreeMap<String, i32>,
}

/// pacman.conf's `SigLevel` words read as pacman reads them. Where none
/// are said, pacman's own default: packages and lists checked where
/// they're signed, untrusted keys refused. A file's and a repository's own
/// words change only what they name.
pub fn sig_levels(config: &Config) -> SigLevels {
    let optional = |check: c_int| check | (check << 1);
    let base = merge(optional(SIG_PACKAGE) | optional(SIG_DATABASE), &config.sig_level);
    SigLevels {
        default: base,
        local_file: merge(base, &config.local_file_sig_level),
        remote_file: merge(base, &config.remote_file_sig_level),
        repos: config.repos.iter().map(|r| (r.name.clone(), merge(base, &r.sig_level))).collect(),
    }
}

/// `base` with what `words` set (pacman's `process_siglevel` and
/// `merge_siglevel`): each word for packages and lists, or for one where
/// it starts `Package` or `Database`.
fn merge(base: c_int, words: &[String]) -> c_int {
    let (mut level, mut mask) = (0, 0);
    for w in words {
        let (package, database, w) = match (w.strip_prefix("Package"), w.strip_prefix("Database")) {
            (Some(rest), _) => (true, false, rest),
            (_, Some(rest)) => (false, true, rest),
            _ => (true, true, w.as_str()),
        };
        for (on, shift) in [(package, 0), (database, 10)] {
            if !on {
                continue;
            }
            let (check, optional, marginal, unknown) = (1 << shift, 2 << shift, 4 << shift, 8 << shift);
            match w {
                "Never" => {
                    level &= !check;
                    mask |= check;
                }
                "Optional" => {
                    level |= check | optional;
                    mask |= check | optional;
                }
                "Required" => {
                    level |= check;
                    level &= !optional;
                    mask |= check | optional;
                }
                "TrustedOnly" => {
                    level &= !(marginal | unknown);
                    mask |= marginal | unknown;
                }
                "TrustAll" => {
                    level |= marginal | unknown;
                    mask |= marginal | unknown;
                }
                _ => {}
            }
        }
    }
    (level & mask) | (base & !mask)
}

// The library, opened once.

type Cb = *mut c_void;

type NetworkOption = unsafe extern "C" fn(*mut c_void, c_ushort) -> c_int;

/// `alpm_logaction`: a line in pacman's log, under a prefix of ours.
type LogAction = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, ...) -> c_int;

macro_rules! alpm {
    ($( fn $name:ident($($arg:ty),*) $(-> $ret:ty)?; )*) => {
        #[allow(non_snake_case)]
        struct Lib { disable_network: Option<NetworkOption>, logaction: LogAction, $( $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?, )* }
        fn load() -> Result<Lib, String> {
            // SAFETY: a library name, NUL-terminated; the handle is kept for
            // good.
            let lib = unsafe { libc::dlopen(c"libalpm.so.16".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if lib.is_null() {
                return Err("pacman’s library (libalpm.so.16, pacman 7.1) couldn’t be opened.".into());
            }
            // This setter arrived after pacman 7.1.0. Look it up on the
            // same handle as the required symbols, once per process.
            // SAFETY: dlopen returned this handle. The name ends in NUL.
            let setter = unsafe { libc::dlsym(lib, c"alpm_option_set_disable_sandbox_network".as_ptr()) };
            // SAFETY: NetworkOption matches the setter in alpm.h.
            let disable_network = (!setter.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, NetworkOption>(setter) });
            // (Variadic, so not among the functions below.)
            // SAFETY: dlopen returned this handle. The name ends in NUL.
            let logaction = unsafe { libc::dlsym(lib, c"alpm_logaction".as_ptr()) };
            if logaction.is_null() {
                return Err("pacman’s library has no alpm_logaction.".into());
            }
            // SAFETY: LogAction is alpm_logaction's type in alpm.h.
            let logaction = unsafe { std::mem::transmute::<*mut c_void, LogAction>(logaction) };
            Ok(Lib { disable_network, logaction, $( $name: {
                // SAFETY: the handle dlopen gave; a NUL-terminated name.
                let f = unsafe { libc::dlsym(lib, concat!(stringify!($name), "\0").as_ptr().cast()) };
                if f.is_null() {
                    return Err(format!("pacman’s library has no {}.", stringify!($name)));
                }
                // SAFETY: libalpm 16's function of that name, whose C type
                // the field's is (alpm.h).
                unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(f) }
            }, )* })
        }
    };
}

alpm! {
    fn alpm_initialize(*const c_char, *const c_char, *mut c_int) -> *mut c_void;
    fn alpm_release(*mut c_void) -> c_int;
    fn alpm_errno(*mut c_void) -> c_int;
    fn alpm_strerror(c_int) -> *const c_char;
    fn alpm_option_add_cachedir(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_add_hookdir(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_set_usesyslog(*mut c_void, c_int) -> c_int;
    fn alpm_option_set_gpgdir(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_set_logfile(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_set_sandboxuser(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_set_disable_sandbox_filesystem(*mut c_void, c_ushort) -> c_int;
    fn alpm_option_set_disable_sandbox_syscalls(*mut c_void, c_ushort) -> c_int;
    fn alpm_option_add_noupgrade(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_add_noextract(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_add_ignorepkg(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_add_ignoregroup(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_add_architecture(*mut c_void, *const c_char) -> c_int;
    fn alpm_option_set_checkspace(*mut c_void, c_int) -> c_int;
    fn alpm_option_set_disable_dl_timeout(*mut c_void, c_ushort) -> c_int;
    fn alpm_option_set_parallel_downloads(*mut c_void, c_uint) -> c_int;
    fn alpm_option_set_default_siglevel(*mut c_void, c_int) -> c_int;
    fn alpm_option_set_local_file_siglevel(*mut c_void, c_int) -> c_int;
    fn alpm_option_set_remote_file_siglevel(*mut c_void, c_int) -> c_int;
    fn alpm_option_set_eventcb(*mut c_void, Cb, *mut c_void) -> c_int;
    fn alpm_option_set_questioncb(*mut c_void, Cb, *mut c_void) -> c_int;
    fn alpm_option_set_dlcb(*mut c_void, Cb, *mut c_void) -> c_int;
    fn alpm_option_set_logcb(*mut c_void, Cb, *mut c_void) -> c_int;
    fn alpm_register_syncdb(*mut c_void, *const c_char, c_int) -> *mut c_void;
    fn alpm_db_add_server(*mut c_void, *const c_char) -> c_int;
    fn alpm_db_set_usage(*mut c_void, c_int) -> c_int;
    fn alpm_get_syncdbs(*mut c_void) -> *mut List;
    fn alpm_get_localdb(*mut c_void) -> *mut c_void;
    fn alpm_db_update(*mut c_void, *mut List, c_int) -> c_int;
    fn alpm_db_get_usage(*mut c_void, *mut c_int) -> c_int;
    fn alpm_db_get_pkgcache(*mut c_void) -> *mut List;
    fn alpm_find_satisfier(*mut List, *const c_char) -> *mut c_void;
    fn alpm_pkg_should_ignore(*mut c_void, *mut c_void) -> c_int;
    fn alpm_db_get_pkg(*mut c_void, *const c_char) -> *mut c_void;
    fn alpm_db_get_name(*const c_void) -> *const c_char;
    fn alpm_trans_init(*mut c_void, c_int) -> c_int;
    fn alpm_trans_prepare(*mut c_void, *mut *mut List) -> c_int;
    fn alpm_trans_commit(*mut c_void, *mut *mut List) -> c_int;
    fn alpm_trans_release(*mut c_void) -> c_int;
    fn alpm_trans_get_add(*mut c_void) -> *mut List;
    fn alpm_trans_get_remove(*mut c_void) -> *mut List;
    fn alpm_sync_sysupgrade(*mut c_void, c_int) -> c_int;
    fn alpm_add_pkg(*mut c_void, *mut c_void) -> c_int;
    fn alpm_remove_pkg(*mut c_void, *mut c_void) -> c_int;
    fn alpm_pkg_load(*mut c_void, *const c_char, c_int, c_int, *mut *mut c_void) -> c_int;
    fn alpm_pkg_free(*mut c_void) -> c_int;
    fn alpm_pkg_get_name(*mut c_void) -> *const c_char;
    fn alpm_pkg_get_version(*mut c_void) -> *const c_char;
    fn alpm_pkg_get_db(*mut c_void) -> *mut c_void;
    fn alpm_pkg_get_isize(*mut c_void) -> i64;
    fn alpm_pkg_download_size(*mut c_void) -> i64;
    fn alpm_pkg_get_replaces(*mut c_void) -> *mut List;
    fn alpm_dep_compute_string(*const Depend) -> *mut c_char;
    fn alpm_list_free(*mut List);
    fn alpm_depmissing_free(*mut c_void);
    fn alpm_conflict_free(*mut c_void);
    fn alpm_fileconflict_free(*mut c_void);
}

fn lib() -> Result<&'static Lib, String> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// Whether libalpm 16 can be opened here.
pub fn available() -> bool {
    lib().is_ok()
}

// libalpm 16's structures (alpm.h, alpm_list.h), as far as they're read.

#[repr(C)]
struct List {
    data: *mut c_void,
    prev: *mut List,
    next: *mut List,
}

#[repr(C)]
struct Depend {
    name: *mut c_char,
    version: *mut c_char,
    desc: *mut c_char,
    name_hash: libc::c_ulong,
    modifier: c_int,
}

#[repr(C)]
struct DepMissing {
    target: *mut c_char,
    depend: *mut Depend,
    causing: *mut c_char,
}

#[repr(C)]
struct Conflict {
    package1: *mut c_void,
    package2: *mut c_void,
    reason: *mut Depend,
}

#[repr(C)]
struct FileConflict {
    target: *mut c_char,
    kind: c_int,
    file: *mut c_char,
    ctarget: *mut c_char,
}

#[repr(C)]
struct PackageOperation {
    kind: c_int,
    operation: c_int,
    old: *mut c_void,
    new: *mut c_void,
}

#[repr(C)]
struct Scriptlet {
    kind: c_int,
    line: *const c_char,
}

#[repr(C)]
struct Pacnew {
    kind: c_int,
    from_noupgrade: c_int,
    old: *mut c_void,
    new: *mut c_void,
    file: *const c_char,
}

#[repr(C)]
struct HookRun {
    kind: c_int,
    name: *const c_char,
    desc: *const c_char,
    position: usize,
    total: usize,
}

#[repr(C)]
struct Retrieve {
    kind: c_int,
    num: usize,
    total_size: i64,
}

#[repr(C)]
struct QuestionAny {
    kind: c_int,
    answer: c_int,
}

#[repr(C)]
struct QuestionPackage {
    kind: c_int,
    answer: c_int,
    pkg: *mut c_void,
}

#[repr(C)]
struct QuestionReplace {
    kind: c_int,
    answer: c_int,
    old: *mut c_void,
    new: *mut c_void,
    db: *mut c_void,
}

#[repr(C)]
struct QuestionCorrupted {
    kind: c_int,
    answer: c_int,
    filepath: *const c_char,
    reason: c_int,
}

#[repr(C)]
struct QuestionList {
    kind: c_int,
    answer: c_int,
    list: *mut List,
}

#[repr(C)]
struct QuestionProvider {
    kind: c_int,
    answer: c_int,
    providers: *mut List,
    depend: *mut Depend,
}

#[repr(C)]
struct QuestionConflict {
    kind: c_int,
    answer: c_int,
    conflict: *mut Conflict,
}

#[repr(C)]
struct QuestionKey {
    kind: c_int,
    answer: c_int,
    uid: *const c_char,
    fingerprint: *const c_char,
}

#[repr(C)]
struct DownloadProgress {
    downloaded: i64,
    total: i64,
}

fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string libalpm gave, read before it's freed.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// The items of a libalpm list.
fn items(mut l: *mut List) -> Vec<*mut c_void> {
    let mut out = Vec::new();
    while !l.is_null() {
        // SAFETY: a node of a list libalpm made, read before it's freed.
        unsafe {
            out.push((*l).data);
            l = (*l).next;
        }
    }
    out
}

fn cstring(s: impl AsRef<std::ffi::OsStr>) -> CString {
    use std::os::unix::ffi::OsStrExt as _;
    CString::new(s.as_ref().as_bytes()).unwrap_or_default()
}

/// What the callbacks share: where what's heard goes, and what the
/// questions while preparing were answered with.
#[derive(Default)]
struct Shared {
    hear: Option<*mut Hear<'static>>,
    /// Each package taken away, by the one that replaces it or conflicts
    /// with it (the person said yes to each).
    replaced: HashMap<String, String>,
    conflicted: HashMap<String, String>,
    problems: Vec<String>,
    /// Each file's bytes downloaded, and the packages' total.
    downloaded: HashMap<String, u64>,
    total: u64,
    /// Only while planning one upgrade. A provider's order is part of the question.
    answers: Option<HashMap<Question, i32>>,
}

impl Shared {
    /// `h` said, and its answer: [`NO`] where nobody hears.
    fn hear(&mut self, h: Heard) -> i32 {
        match self.hear {
            // SAFETY: set by `Transaction::hearing` for as long as the call
            // it wraps, on this thread.
            Some(f) => unsafe { (*f)(h) },
            None => NO,
        }
    }

    /// `q` put to whoever hears, or answered as it was before.
    fn ask(&mut self, q: Question) -> i32 {
        if self.answers.is_none() || matches!(q, Question::Key { .. } | Question::Corrupted { .. }) {
            return self.hear(Heard::Asked(q));
        }
        if let Some(answer) = self.answers.as_ref().and_then(|answers| answers.get(&q)) {
            return *answer;
        }
        let answer = self.hear(Heard::Asked(q.clone()));
        if let Some(answers) = &mut self.answers {
            answers.insert(q, answer);
        }
        answer
    }
}

/// A transaction against pacman's databases under `root`, as pacman.conf
/// sets it up.
pub struct Transaction {
    lib: &'static Lib,
    handle: *mut c_void,
    // The handle and every callback use this one pointer until alpm_release.
    shared: *mut Shared,
    begun: bool,
    /// What was asked for (removals and files): chosen, not needed.
    chosen: Vec<String>,
    /// The signature level a package file is loaded with.
    local_file_level: c_int,
    /// Packages never removed (`HoldPkg`; `*` and `?` as a shell's).
    hold: Vec<String>,
    held_removal: Option<String>,
    /// What it does, as pacman's log says it ("update", "remove nano").
    what: String,
    /// A preview: no lock, never committed.
    preview: bool,
}

impl Transaction {
    /// libalpm set up for the system under `root` ("/", or a test's), as
    /// its pacman.conf (`config`, read under that root) says.
    pub fn open(root: &Path, config: &Config) -> Result<Transaction, String> {
        Transaction::at(root, config, &config.db_path, false)
    }

    /// A preview against the databases at `db_path` (Olo's copy of the
    /// lists, or pacman's own): worked out without pacman's lock, as the
    /// person, and never committed.
    pub fn preview(root: &Path, config: &Config, db_path: &Path) -> Result<Transaction, String> {
        Transaction::at(root, config, db_path, true)
    }

    fn at(root: &Path, config: &Config, db_path: &Path, preview: bool) -> Result<Transaction, String> {
        let lib = lib()?;
        let mut err: c_int = 0;
        // (libalpm wants both ending in a slash.)
        let slash = |p: &Path| cstring(format!("{}/", p.display().to_string().trim_end_matches('/')));
        // SAFETY: two NUL-terminated paths and where to put the error.
        let handle = unsafe { (lib.alpm_initialize)(slash(root).as_ptr(), slash(db_path).as_ptr(), &mut err) };
        if handle.is_null() {
            return Err(format!("pacman’s databases couldn’t be opened: {}", text(unsafe { (lib.alpm_strerror)(err) })));
        }
        let mut t = Transaction { lib, handle, shared: Box::into_raw(Box::default()), begun: false, chosen: Vec::new(), local_file_level: sig_levels(config).local_file, hold: config.hold.clone(), held_removal: None, what: String::new(), preview };
        t.configure(root, config)?;
        if preview {
            // (Nothing is logged by a preview.)
            t.set("LogFile", |l, h| unsafe { (l.alpm_option_set_logfile)(h, c"/dev/null".as_ptr()) })?;
        }
        Ok(t)
    }

    /// One of libalpm's settings made by `f`, which calls its setter on
    /// the handle: pacman.conf's `what`, named where it's refused.
    fn set(&self, what: &str, f: impl FnOnce(&Lib, *mut c_void) -> c_int) -> Result<(), String> {
        if f(self.lib, self.handle) < 0 {
            return Err(format!("pacman.conf’s {what} couldn’t be applied: {}", self.error()));
        }
        Ok(())
    }

    fn configure(&mut self, root: &Path, config: &Config) -> Result<(), String> {
        let ctx = self.shared.cast::<c_void>();
        let levels = sig_levels(config);
        // SAFETY (each setter below): the handle we own; NUL-terminated
        // strings, which libalpm copies; callbacks of the types libalpm
        // calls them as, with a context that lives as long as the handle
        // (boxed, freed after it).
        for d in &config.cache_dirs {
            self.set("CacheDir", |l, h| unsafe { (l.alpm_option_add_cachedir)(h, cstring(d).as_ptr()) })?;
        }
        // libalpm's own hooks first, as pacman adds them.
        for d in std::iter::once(&root.join("usr/share/libalpm/hooks")).chain(&config.hook_dirs) {
            self.set("HookDir", |l, h| unsafe { (l.alpm_option_add_hookdir)(h, cstring(d).as_ptr()) })?;
        }
        self.set("GPGDir", |l, h| unsafe { (l.alpm_option_set_gpgdir)(h, cstring(&config.gpg_dir).as_ptr()) })?;
        self.set("LogFile", |l, h| unsafe { (l.alpm_option_set_logfile)(h, cstring(&config.log_file).as_ptr()) })?;
        if let Some(u) = &config.download_user {
            self.set("DownloadUser", |l, h| unsafe { (l.alpm_option_set_sandboxuser)(h, cstring(u).as_ptr()) })?;
        }
        self.set("DisableSandboxFilesystem", |l, h| unsafe { (l.alpm_option_set_disable_sandbox_filesystem)(h, c_ushort::from(config.disable_sandbox_filesystem)) })?;
        self.set("DisableSandboxSyscalls", |l, h| unsafe { (l.alpm_option_set_disable_sandbox_syscalls)(h, c_ushort::from(config.disable_sandbox_syscalls)) })?;
        if config.disable_sandbox_network {
            // (Newer than 7.1.0: refused where the library hasn't it.)
            let Some(set) = self.lib.disable_network else {
                return Err("pacman.conf’s DisableSandboxNetwork needs a newer pacman than this one.".into());
            };
            self.set("DisableSandboxNetwork", |_, h| unsafe { set(h, 1) })?;
        }
        let lists: [(&str, unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int, &Vec<String>); 5] = [
            ("NoUpgrade", self.lib.alpm_option_add_noupgrade, &config.no_upgrade),
            ("NoExtract", self.lib.alpm_option_add_noextract, &config.no_extract),
            ("IgnorePkg", self.lib.alpm_option_add_ignorepkg, &config.ignore),
            ("IgnoreGroup", self.lib.alpm_option_add_ignoregroup, &config.ignore_groups),
            ("Architecture", self.lib.alpm_option_add_architecture, &config.architectures),
        ];
        for (what, add, list) in lists {
            for v in list {
                self.set(what, |_, h| unsafe { add(h, cstring(v).as_ptr()) })?;
            }
        }
        self.set("UseSyslog", |l, h| unsafe { (l.alpm_option_set_usesyslog)(h, c_int::from(config.use_syslog && !self.preview)) })?;
        self.set("CheckSpace", |l, h| unsafe { (l.alpm_option_set_checkspace)(h, c_int::from(config.check_space)) })?;
        self.set("DisableDownloadTimeout", |l, h| unsafe { (l.alpm_option_set_disable_dl_timeout)(h, c_ushort::from(config.disable_download_timeout)) })?;
        self.set("ParallelDownloads", |l, h| unsafe { (l.alpm_option_set_parallel_downloads)(h, config.parallel_downloads.max(1)) })?;
        self.set("SigLevel", |l, h| unsafe { (l.alpm_option_set_default_siglevel)(h, levels.default) })?;
        self.set("LocalFileSigLevel", |l, h| unsafe { (l.alpm_option_set_local_file_siglevel)(h, levels.local_file) })?;
        self.set("RemoteFileSigLevel", |l, h| unsafe { (l.alpm_option_set_remote_file_siglevel)(h, levels.remote_file) })?;
        // (Olo's own callbacks: their names aren't pacman.conf's.)
        self.set("(events)", |l, h| unsafe { (l.alpm_option_set_eventcb)(h, on_event as Cb, ctx) })?;
        self.set("(questions)", |l, h| unsafe { (l.alpm_option_set_questioncb)(h, on_question as Cb, ctx) })?;
        self.set("(downloads)", |l, h| unsafe { (l.alpm_option_set_dlcb)(h, on_download as Cb, ctx) })?;
        #[cfg(target_arch = "x86_64")]
        self.set("(log)", |l, h| unsafe { (l.alpm_option_set_logcb)(h, on_log as Cb, ctx) })?;
        for r in &config.repos {
            let level = levels.repos.get(&r.name).copied().unwrap_or(levels.default);
            // SAFETY: the handle we own; a NUL-terminated name, copied.
            let db = unsafe { (self.lib.alpm_register_syncdb)(self.handle, cstring(&r.name).as_ptr(), level) };
            if db.is_null() {
                return Err(format!("[{}] couldn’t be set up: {}", r.name, self.error()));
            }
            let what = format!("[{}]", r.name);
            // SAFETY: a database of the handle we own; NUL-terminated
            // addresses, copied.
            self.set(&what, |l, _| unsafe { (l.alpm_db_set_usage)(db, usage(&r.usage)) })?;
            for s in &r.servers {
                self.set(&what, |l, _| unsafe { (l.alpm_db_add_server)(db, cstring(s).as_ptr()) })?;
            }
        }
        Ok(())
    }

    /// libalpm's last error, in its words.
    fn error(&self) -> String {
        // SAFETY: the handle we own.
        text(unsafe { (self.lib.alpm_strerror)((self.lib.alpm_errno)(self.handle)) })
    }

    fn errno(&self) -> c_int {
        // SAFETY: the handle we own.
        unsafe { (self.lib.alpm_errno)(self.handle) }
    }

    // Borrow only between calls to libalpm. A call may give its callback
    // exclusive access to the same state.
    fn state(&mut self) -> &mut Shared {
        // SAFETY: this transaction owns the allocation until Drop.
        unsafe { &mut *self.shared }
    }

    /// `f` run with what libalpm says (and asks) going to `hear`.
    fn hearing<R>(&mut self, hear: &mut Hear<'_>, f: impl FnOnce(&mut Self) -> R) -> R {
        // SAFETY: the closure's lifetime is erased only for as long as `f`
        // runs: it's taken away again before this returns.
        let hear: *mut Hear<'_> = hear;
        self.state().hear = Some(unsafe { std::mem::transmute::<*mut Hear<'_>, *mut Hear<'static>>(hear) });
        let r = f(self);
        self.state().hear = None;
        r
    }

    /// The repositories' lists fetched afresh, where they've changed
    /// (`pacman -Sy`).
    pub fn sync(&mut self, hear: &mut Hear<'_>) -> Result<(), String> {
        self.hearing(hear, |t| {
            // SAFETY: the handle we own, and its own list of databases.
            let r = unsafe { (t.lib.alpm_db_update)(t.handle, (t.lib.alpm_get_syncdbs)(t.handle), 0) };
            if r < 0 { Err(t.failure()) } else { Ok(()) }
        })
    }

    /// The transaction begun (pacman's lock taken, but for a preview),
    /// with `flags`.
    fn begin(&mut self, flags: c_int) -> Result<(), String> {
        let flags = if self.preview { flags | FLAG_NOLOCK } else { flags };
        // SAFETY: the handle we own.
        if unsafe { (self.lib.alpm_trans_init)(self.handle, flags) } < 0 {
            return Err(self.failure());
        }
        self.begun = true;
        Ok(())
    }

    /// Every package updated, but those in `held` (`pacman -Syu
    /// --ignore`), worked out. (libalpm asks about replacements here.)
    ///
    /// A package coming in can replace an installed
    /// package by a version the installed one has outgrown only as a
    /// rebuild: CachyOS's `geocode-glib-2 3.26.4-5.3` is its rebuild of
    /// Arch's `3.26.4-5`, but `geocode-glib` names `<=3.26.4-5.1`. libalpm
    /// then keeps both, and the commit fails on the files they share once
    /// everything is downloaded. Each of those is asked as a replacement
    /// here, and the plan is worked out again with the ones accepted
    /// removed in the same transaction.
    pub fn upgrade(&mut self, held: &[String], hear: &mut Hear<'_>) -> Result<Planned, String> {
        for name in held {
            self.set("IgnorePkg", |l, h| unsafe { (l.alpm_option_add_ignorepkg)(h, cstring(name).as_ptr()) })?;
        }
        self.what = if held.is_empty() { "update".to_owned() } else { format!("update, holding back {}", held.join(" ")) };
        self.begin(0)?;
        self.state().answers = Some(HashMap::new());
        let plan = self.plan_upgrade(hear);
        self.state().answers = None;
        plan
    }

    fn plan_upgrade(&mut self, hear: &mut Hear<'_>) -> Result<Planned, String> {
        self.sysupgrade(hear)?;
        let plan = self.prepare(hear)?;
        if !plan.ok {
            return Ok(plan);
        }
        let mut accepted = Vec::new();
        for (old, new, repo) in self.outgrown_replacements() {
            let q = Question::Replace { old: old.clone(), new: new.clone(), repo: repo.clone() };
            if self.hearing(hear, |t| t.state().ask(q)) == YES {
                accepted.push((old, new, repo));
            }
        }
        if accepted.is_empty() {
            return Ok(plan);
        }
        // libalpm takes removals only before prepare. Rebuild the plan and
        // check it again before offering it for review.
        // SAFETY: our handle has a prepared transaction.
        if unsafe { (self.lib.alpm_trans_release)(self.handle) } != 0 {
            return Err(self.error());
        }
        self.begun = false;
        self.state().replaced.clear();
        self.state().conflicted.clear();
        self.begin(0)?;
        self.sysupgrade(hear)?;
        // SAFETY: the handle owns the database and its packages.
        let local = unsafe { (self.lib.alpm_get_localdb)(self.handle) };
        for (old, new, _) in &accepted {
            // SAFETY: a NUL-terminated name and our active transaction.
            let p = unsafe { (self.lib.alpm_db_get_pkg)(local, cstring(old).as_ptr()) };
            if p.is_null() || unsafe { (self.lib.alpm_remove_pkg)(self.handle, p) } < 0 {
                return Err(format!("{old}: {}", self.error()));
            }
            self.state().replaced.insert(old.clone(), new.clone());
        }
        let mut final_plan = self.prepare(hear)?;
        if final_plan.ok
            && !accepted.iter().all(|(old, new, repo)| {
                let replaces = |c: &Change| c.action != Action::Remove && c.name == *new && c.repo == *repo;
                let first = plan.changes.iter().find(|c| replaces(c));
                final_plan.changes.iter().any(|c| replaces(c) && first.is_some_and(|p| p.version == c.version))
                    && final_plan.changes.iter().any(|c| c.name == *old && c.action == Action::Remove && matches!(&c.reason, Reason::ReplacedBy(by) if by == new))
            })
        {
            self.held_removal = Some(PLAN_CHANGED.to_owned());
            final_plan.ok = false;
            final_plan.problems.push(PLAN_CHANGED.to_owned());
        }
        Ok(final_plan)
    }

    fn sysupgrade(&mut self, hear: &mut Hear<'_>) -> Result<(), String> {
        // SAFETY: the handle we own, its transaction begun.
        if self.hearing(hear, |t| unsafe { (t.lib.alpm_sync_sysupgrade)(t.handle, 0) }) < 0 {
            return Err(self.failure());
        }
        Ok(())
    }

    /// The installed packages a package of the prepared transaction
    /// explicitly replaces by a version they have outgrown only as
    /// a rebuild ([`rebuild_of`]), which libalpm leaves installed: each
    /// with the package and repository that take its place. (Not one the
    /// update brings in itself, nor one pacman.conf holds: `HoldPkg`.)
    fn outgrown_replacements(&self) -> Vec<(String, String, String)> {
        let l = self.lib;
        let mut out: Vec<(String, String, String)> = Vec::new();
        // SAFETY: the handle we own, its transaction prepared: its lists,
        // packages and dependencies are libalpm's, read here and not kept.
        unsafe {
            let local = (l.alpm_get_localdb)(self.handle);
            let added = items((l.alpm_trans_get_add)(self.handle));
            let names = |list: Vec<*mut c_void>| list.into_iter().map(|p| text((l.alpm_pkg_get_name)(p))).collect::<Vec<String>>();
            let coming = names(added.clone());
            let removed = names(items((l.alpm_trans_get_remove)(self.handle)));
            for p in added {
                let new = text((l.alpm_pkg_get_name)(p));
                let db = (l.alpm_pkg_get_db)(p);
                let repo = if db.is_null() { String::new() } else { text((l.alpm_db_get_name)(db)) };
                for d in items((l.alpm_pkg_get_replaces)(p)) {
                    let dep = d.cast::<Depend>();
                    if dep.is_null() || !matches!((*dep).modifier, DEP_MOD_EQ | DEP_MOD_LE | DEP_MOD_LT) {
                        continue;
                    }
                    let old = text((*dep).name);
                    if coming.contains(&old) || removed.contains(&old) || self.hold.iter().any(|h| matches(h, &old)) || out.iter().any(|(o, ..)| *o == old) {
                        continue;
                    }
                    let installed = (l.alpm_db_get_pkg)(local, cstring(&old).as_ptr());
                    if !installed.is_null()
                        && (l.alpm_pkg_should_ignore)(self.handle, installed) == 0
                        && (l.alpm_pkg_should_ignore)(self.handle, p) == 0
                        && rebuild_of(&text((l.alpm_pkg_get_version)(installed)), &text((*dep).version))
                    {
                        out.push((old, new.clone(), repo.clone()));
                    }
                }
            }
        }
        out
    }

    /// Install missing names from the configured repositories, in order.
    /// Use the lists that go with the installed system. Refreshing them
    /// alone would risk a partial upgrade.
    pub fn install_missing(&mut self, names: &[String], hear: &mut Hear<'_>) -> Result<Planned, String> {
        self.what = format!("install {}", names.join(" "));
        self.begin(0)?;
        let l = self.lib;
        // SAFETY: our handle owns the databases, the lists and their packages.
        let (local, repos) = unsafe { ((l.alpm_db_get_pkgcache)((l.alpm_get_localdb)(self.handle)), items((l.alpm_get_syncdbs)(self.handle))) };
        for name in names {
            let key = cstring(name);
            // An installed provider counts too (zlib-ng-compat for zlib).
            // SAFETY: the local cache and a NUL-terminated dependency.
            if !unsafe { (l.alpm_find_satisfier)(local, key.as_ptr()) }.is_null() {
                continue;
            }
            let mut found = false;
            for &db in &repos {
                let mut usage = 0;
                // SAFETY: a registered database, a writable int and a
                // NUL-terminated name. The package belongs to the database.
                unsafe {
                    if (l.alpm_db_get_usage)(db, &mut usage) < 0 {
                        return Err(self.error());
                    }
                    if usage & DB_USAGE_INSTALL == 0 {
                        continue;
                    }
                    let p = (l.alpm_db_get_pkg)(db, key.as_ptr());
                    if p.is_null() {
                        continue;
                    }
                    if (l.alpm_pkg_should_ignore)(self.handle, p) != 0 {
                        return Err(format!("pacman.conf excludes {name}."));
                    }
                    if (l.alpm_add_pkg)(self.handle, p) < 0 {
                        return Err(format!("{name}: {}", self.error()));
                    }
                }
                self.chosen.push(name.clone());
                found = true;
                break;
            }
            if !found {
                return Err(format!("The configured repositories have no package named {name}."));
            }
        }
        self.prepare(hear)
    }

    /// Doctor removes only installed targets and unused dependencies.
    /// Keep modified configuration files as .pacsave.
    pub fn remove_installed(&mut self, names: &[String], hear: &mut Hear<'_>) -> Result<Planned, String> {
        self.removal(names, true, hear)
    }

    /// `names` removed, with what only they needed and their saved
    /// settings (`pacman -Rns`), worked out. A plan that would remove a
    /// package pacman.conf holds (`HoldPkg`) can't be done, as pacman
    /// refuses it unless told otherwise.
    pub fn remove(&mut self, names: &[String], hear: &mut Hear<'_>) -> Result<Planned, String> {
        self.removal(names, false, hear)
    }

    fn removal(&mut self, names: &[String], keep_settings: bool, hear: &mut Hear<'_>) -> Result<Planned, String> {
        self.what = format!("remove {}", names.join(" "));
        self.begin(if keep_settings { FLAG_RECURSE } else { FLAG_RECURSE | FLAG_NOSAVE })?;
        // SAFETY: the handle we own.
        let local = unsafe { (self.lib.alpm_get_localdb)(self.handle) };
        for name in names {
            // SAFETY: the local database, a NUL-terminated name.
            let p = unsafe { (self.lib.alpm_db_get_pkg)(local, cstring(name).as_ptr()) };
            if p.is_null() {
                if keep_settings {
                    continue;
                }
                return Err(format!("{name} isn’t installed."));
            }
            // SAFETY: the handle we own, its transaction begun; a package of
            // its local database.
            if unsafe { (self.lib.alpm_remove_pkg)(self.handle, p) } < 0 {
                return Err(format!("{name}: {}", self.error()));
            }
            self.chosen.push(name.clone());
        }
        self.prepare(hear)
    }

    /// Package `files` installed (`pacman -U`: an older version put back,
    /// one reinstalled), worked out.
    pub fn install(&mut self, files: &[PathBuf], hear: &mut Hear<'_>) -> Result<Planned, String> {
        self.what = format!("install {}", files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(" "));
        self.begin(0)?;
        for f in files {
            let mut p: *mut c_void = std::ptr::null_mut();
            // SAFETY: the handle we own; a NUL-terminated path; where to put
            // the package.
            let r = self.hearing(hear, |t| unsafe { (t.lib.alpm_pkg_load)(t.handle, cstring(f).as_ptr(), 1, t.local_file_level, &mut p) });
            if r < 0 || p.is_null() {
                return Err(format!("{}: {}", f.display(), self.error()));
            }
            // SAFETY: a package libalpm loaded.
            let name = text(unsafe { (self.lib.alpm_pkg_get_name)(p) });
            // SAFETY: the handle we own, its transaction begun; a package
            // libalpm loaded. Added, the transaction owns it and frees it
            // when it's released; refused, it's still ours to free.
            if unsafe { (self.lib.alpm_add_pkg)(self.handle, p) } < 0 {
                let e = format!("{}: {}", f.display(), self.error());
                // SAFETY: the package we loaded, which nothing else holds.
                unsafe { (self.lib.alpm_pkg_free)(p) };
                return Err(e);
            }
            self.chosen.push(name);
        }
        self.prepare(hear)
    }

    /// The transaction worked out: what it adds and takes away, or why it
    /// can't be.
    fn prepare(&mut self, hear: &mut Hear<'_>) -> Result<Planned, String> {
        self.state().problems.clear();
        let mut data: *mut List = std::ptr::null_mut();
        // SAFETY: the handle we own, its transaction begun.
        let r = self.hearing(hear, |t| unsafe { (t.lib.alpm_trans_prepare)(t.handle, &mut data) });
        let mut problems = std::mem::take(&mut self.state().problems);
        if r < 0 {
            problems.extend(self.failed_with(data));
            return Ok(Planned { changes: Vec::new(), problems, ok: false });
        }
        // Only the prepared transaction tells us all the removals,
        // including conflicts and replacements accepted during an upgrade.
        let mut plan = Planned { changes: self.changes(), problems, ok: true };
        let held: Vec<&str> = plan.changes.iter().filter(|c| c.action == Action::Remove && self.hold.iter().any(|h| matches(h, &c.name))).map(|c| c.name.as_str()).collect();
        if !held.is_empty() {
            let why = format!("pacman.conf holds {} (HoldPkg), so it isn’t removed.", held.join(", "));
            self.held_removal = Some(why.clone());
            plan.problems.push(why);
            plan.ok = false;
        }
        Ok(plan)
    }

    /// What the transaction, prepared, adds and takes away.
    fn changes(&self) -> Vec<Change> {
        let l = self.lib;
        // SAFETY: the handle we own, its transaction prepared: its lists and
        // packages are libalpm's, read here and not kept.
        unsafe {
            let local = (l.alpm_get_localdb)(self.handle);
            let name = |p| text((l.alpm_pkg_get_name)(p));
            let version = |p| text((l.alpm_pkg_get_version)(p));
            let adds = items((l.alpm_trans_get_add)(self.handle));
            let mut out = Vec::new();
            for &p in &adds {
                let n = name(p);
                let old = (l.alpm_db_get_pkg)(local, cstring(&n).as_ptr());
                let v = version(p);
                let action = if old.is_null() {
                    Action::Install
                } else {
                    match crate::vercmp(&v, &version(old)) {
                        std::cmp::Ordering::Less => Action::Downgrade,
                        std::cmp::Ordering::Equal => Action::Reinstall,
                        std::cmp::Ordering::Greater => Action::Upgrade,
                    }
                };
                let db = (l.alpm_pkg_get_db)(p);
                let repo = if db.is_null() { "local".to_owned() } else { text((l.alpm_db_get_name)(db)) };
                let chosen = self.chosen.contains(&n) || action != Action::Install;
                out.push(Change {
                    action,
                    name: n,
                    version: v,
                    old: (!old.is_null()).then(|| version(old)),
                    repo,
                    download: (l.alpm_pkg_download_size)(p).max(0) as u64,
                    size: (l.alpm_pkg_get_isize)(p).max(0) as u64,
                    old_size: if old.is_null() { 0 } else { (l.alpm_pkg_get_isize)(old).max(0) as u64 },
                    reason: if chosen { Reason::Chosen } else { Reason::Needed },
                });
            }
            // What each added package replaces, by name.
            let mut replacer: HashMap<String, String> = (*self.shared).replaced.clone();
            for &p in &adds {
                for d in items((l.alpm_pkg_get_replaces)(p)) {
                    let dep = d.cast::<Depend>();
                    if !dep.is_null() {
                        replacer.entry(text((*dep).name)).or_insert_with(|| name(p));
                    }
                }
            }
            for p in items((l.alpm_trans_get_remove)(self.handle)) {
                let n = name(p);
                let conflicts = &(*self.shared).conflicted;
                let reason = if self.chosen.contains(&n) {
                    Reason::Chosen
                } else if let Some(by) = replacer.get(&n) {
                    Reason::ReplacedBy(by.clone())
                } else if let Some(by) = conflicts.get(&n) {
                    Reason::ConflictsWith(by.clone())
                } else {
                    Reason::Unneeded
                };
                out.push(Change {
                    action: Action::Remove,
                    name: n,
                    version: version(p),
                    old: None,
                    repo: "local".into(),
                    download: 0,
                    size: (l.alpm_pkg_get_isize)(p).max(0) as u64,
                    old_size: 0,
                    reason,
                });
            }
            out
        }
    }

    /// The prepared transaction carried out: what it says and asks as it
    /// goes to `hear`. Once begun, it runs to its end: nothing stops a
    /// commit, its downloads included.
    pub fn commit(&mut self, hear: &mut Hear<'_>) -> Result<(), String> {
        self.commit_for("olo", hear).map_err(|failure| failure.message)
    }

    /// OS Updates can show the details in the session's language.
    pub fn commit_update(&mut self, hear: &mut Hear<'_>) -> Result<(), Failure> {
        self.commit_for("olo-updates", hear)
    }

    fn commit_for(&mut self, caller: &str, hear: &mut Hear<'_>) -> Result<(), Failure> {
        if let Some(why) = &self.held_removal {
            return Err(why.clone().into());
        }
        if self.preview {
            return Err("A preview isn’t carried out.".to_owned().into());
        }
        let mut logged = self.log(&format!("Running '{caller}: {}'", self.what));
        self.state().problems.clear();
        let mut data: *mut List = std::ptr::null_mut();
        // SAFETY: the handle we own, its transaction prepared.
        let r = self.hearing(hear, |t| unsafe { (t.lib.alpm_trans_commit)(t.handle, &mut data) });
        if r >= 0 {
            return Ok(());
        }
        let errno = self.errno();
        let mut failure = Failure::from(self.error());
        if errno == ERR_FILE_CONFLICTS {
            self.file_conflicts(data, &mut failure, &mut logged);
        } else {
            let mut said = self.failed_with(data);
            said.extend(std::mem::take(&mut self.state().problems));
            for line in &said {
                logged &= self.log(line);
            }
            if let Some(reason) = plain(errno, &said) {
                failure.message = reason;
            } else {
                (failure.message, failure.more) = briefly(&said);
            }
        }
        logged &= self.log(&format!("failed: {}", failure.message));
        failure.logged = Some(logged);
        Err(failure)
    }

    fn log(&self, line: &str) -> bool {
        let line = cstring(line.replace(char::is_control, " "));
        // SAFETY: our handle, fixed prefix and format, one NUL-terminated argument.
        unsafe { (self.lib.logaction)(self.handle, c"OLO".as_ptr(), c"%s\n".as_ptr(), line.as_ptr()) == 0 }
    }

    /// Bound the number of pairs in the window even if a package
    /// conflicts with many owners. Write every filename to pacman's log.
    fn file_conflicts(&self, data: *mut List, failure: &mut Failure, logged: &mut bool) {
        const FILECONFLICT_TARGET: c_int = 1;
        // SAFETY: libalpm gave us a list of file conflicts. Copy the
        // strings before freeing each record, then free the list once.
        unsafe {
            for item in items(data) {
                let c = item.cast::<FileConflict>();
                let (package, file, other) = (text((*c).target), text((*c).file), text((*c).ctarget));
                let both_incoming = (*c).kind == FILECONFLICT_TARGET;
                *logged &= self.log(&if both_incoming {
                    format!("{package} and {other} both include {file}")
                } else if other.is_empty() {
                    format!("{package}: {file} exists in filesystem")
                } else {
                    format!("{package}: {file} exists in filesystem (owned by {other})")
                });
                if let Some(pair) = failure.conflicts.iter_mut().find(|p| p.package == package && p.other == other && p.both_incoming == both_incoming) {
                    pair.files += 1;
                } else if failure.conflicts.len() < SHOWN {
                    failure.conflicts.push(Collision { package, other, both_incoming, files: 1 });
                } else {
                    failure.more = true;
                }
                (self.lib.alpm_fileconflict_free)(item);
            }
            (self.lib.alpm_list_free)(data);
        }
        for pair in &mut failure.conflicts {
            pair.package = clipped(&pair.package, 40);
            pair.other = clipped(&pair.other, 40);
        }
    }

    /// What libalpm said went wrong, and what it handed back of it
    /// (`data`, freed here).
    fn failed_with(&self, data: *mut List) -> Vec<String> {
        let (l, errno) = (self.lib, self.errno());
        let mut out = vec![self.error()];
        // SAFETY: the list libalpm handed back for this error, of the type
        // alpm.h says it holds for it; each item and the list freed once.
        unsafe {
            let dep = |d: *const Depend| {
                if d.is_null() {
                    return String::new();
                }
                let s = (l.alpm_dep_compute_string)(d);
                let t = text(s);
                libc::free(s.cast());
                t
            };
            for item in items(data) {
                match errno {
                    ERR_UNSATISFIED_DEPS => {
                        let m = item.cast::<DepMissing>();
                        out.push(format!("{} needs {}", text((*m).target), dep((*m).depend)));
                        (l.alpm_depmissing_free)(item);
                    }
                    ERR_CONFLICTING_DEPS => {
                        let c = item.cast::<Conflict>();
                        out.push(format!("{} and {} conflict", text((l.alpm_pkg_get_name)((*c).package1)), text((l.alpm_pkg_get_name)((*c).package2))));
                        (l.alpm_conflict_free)(item);
                    }
                    ERR_FILE_CONFLICTS => {
                        let c = item.cast::<FileConflict>();
                        let owner = text((*c).ctarget);
                        out.push(if owner.is_empty() {
                            format!("{}: {} is already on the disk", text((*c).target), text((*c).file))
                        } else {
                            format!("{}: {} is also {}’s", text((*c).target), text((*c).file), owner)
                        });
                        (l.alpm_fileconflict_free)(item);
                    }
                    // (The package files at fault, by name.)
                    _ => {
                        out.push(text(item.cast()));
                        libc::free(item);
                    }
                }
            }
            (l.alpm_list_free)(data);
        }
        out
    }

    /// The last error, said plainly where a person can act on it.
    fn failure(&self) -> String {
        let errno = self.errno();
        let said = vec![self.error()];
        plain(errno, &said).unwrap_or_else(|| said.join("\n"))
    }
}

const SHOWN: usize = 4;

fn clipped(text: &str, limit: usize) -> String {
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut out: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Show distinct diagnostic lines. Mirror attempts are already in the log.
fn briefly(said: &[String]) -> (String, bool) {
    let mut lines = Vec::new();
    for line in said.iter().flat_map(|s| s.lines()).map(str::trim) {
        if line.is_empty() || line.starts_with("failed retrieving file") || line.starts_with("too many errors from") {
            continue;
        }
        let line = clipped(line, 140);
        if !lines.contains(&line) {
            if lines.len() == SHOWN {
                return (lines.join("\n"), true);
            }
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return (NOT_DOWNLOADED.to_owned(), false);
    }
    (lines.join("\n"), false)
}

/// Whether the installed `version` has outgrown `named` only as a rebuild
/// of it: the same epoch, version and whole release, and a later rebuild
/// of that release (CachyOS's `3.26.4-5.3`, of Arch's `3.26.4-5`, past a
/// `3.26.4-5.1` that a package coming in names).
fn rebuild_of(version: &str, named: &str) -> bool {
    let ((e1, v1, r1), (e2, v2, r2)) = (crate::evr(version), crate::evr(named));
    let (Some(r1), Some(r2)) = (r1, r2) else { return false };
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let Some((release, rebuild)) = r1.split_once('.') else { return false };
    let (base, threshold) = r2.split_once('.').unwrap_or((r2, "0"));
    e1 == e2 && v1 == v2 && release == base && numeric(release) && numeric(rebuild) && numeric(threshold) && crate::vercmp(version, named) == std::cmp::Ordering::Greater
}

/// libalpm's error `errno` (with what it said) in plainer words, where
/// there are some.
fn plain(errno: c_int, said: &[String]) -> Option<String> {
    let all = said.join("\n");
    Some(
        match errno {
            ERR_HANDLE_LOCK => LOCKED,
            ERR_DISK_SPACE => NO_SPACE,
            ERR_RETRIEVE | ERR_RETRIEVE_PREPARE | ERR_LIBCURL => NOT_DOWNLOADED,
            ERR_PKG_INVALID_SIG | ERR_PKG_MISSING_SIG | ERR_SIG_MISSING | ERR_SIG_INVALID | ERR_DB_INVALID_SIG => UNTRUSTED,
            _ if all.contains("key") && all.contains("unknown trust") => UNTRUSTED,
            _ => return None,
        }
        .to_owned(),
    )
}

/// `Usage` words as libalpm's bits (everything where none are said).
fn usage(words: &[String]) -> c_int {
    let mut u = 0;
    for w in words {
        u |= match w.as_str() {
            "Sync" => 1,
            "Search" => 2,
            "Install" => DB_USAGE_INSTALL,
            "Upgrade" => 8,
            "All" => 15,
            _ => 0,
        };
    }
    if u == 0 { 15 } else { u }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        // SAFETY: the handle we own: its transaction released (its lock,
        // and the packages added to it, with it), then the handle.
        unsafe {
            if self.begun {
                (self.lib.alpm_trans_release)(self.handle);
            }
            (self.lib.alpm_release)(self.handle);
            // No callback can run after release. Reclaim the allocation from at().
            drop(Box::from_raw(self.shared));
        }
    }
}

/// Whether `name` is what pacman.conf's `pattern` names (`*` and `?` as a
/// shell's, as pacman matches `HoldPkg`).
fn matches(pattern: &str, name: &str) -> bool {
    // SAFETY: two NUL-terminated strings.
    unsafe { libc::fnmatch(cstring(pattern).as_ptr(), cstring(name).as_ptr(), 0) == 0 }
}

/// The shared state behind a callback's context.
///
/// # Safety
/// `ctx` is the `Shared` a `Transaction` set as its callbacks' context.
unsafe fn shared<'a>(ctx: *mut c_void) -> &'a mut Shared {
    // SAFETY: as the function says.
    unsafe { &mut *ctx.cast::<Shared>() }
}

// libalpm 16's event numbers (alpm_event_type_t).
const EVENT_TRANSACTION_START: c_int = 9;
const EVENT_PACKAGE_OPERATION_START: c_int = 11;
const EVENT_INTEGRITY_START: c_int = 13;
const EVENT_LOAD_START: c_int = 15;
const EVENT_SCRIPTLET_INFO: c_int = 17;
const EVENT_PKG_RETRIEVE_START: c_int = 21;
const EVENT_DISKSPACE_START: c_int = 24;
const EVENT_KEYRING_START: c_int = 28;
const EVENT_PACNEW_CREATED: c_int = 32;
const EVENT_HOOK_RUN_START: c_int = 36;
const EVENT_FILECONFLICTS_START: c_int = 3;

extern "C" fn on_event(ctx: *mut c_void, event: *mut c_void) {
    // SAFETY: our context; an event of the type its first field says.
    unsafe {
        let s = shared(ctx);
        let kind = *event.cast::<c_int>();
        let step = match kind {
            EVENT_TRANSACTION_START => Step::Committing,
            EVENT_PACKAGE_OPERATION_START => {
                let e = event.cast::<PackageOperation>();
                let Ok(lib) = lib() else { return };
                let action = match (*e).operation {
                    1 => Action::Install,
                    2 => Action::Upgrade,
                    3 => Action::Reinstall,
                    4 => Action::Downgrade,
                    _ => Action::Remove,
                };
                let p = if (*e).new.is_null() { (*e).old } else { (*e).new };
                Step::Package { action, name: text((lib.alpm_pkg_get_name)(p)) }
            }
            EVENT_INTEGRITY_START | EVENT_LOAD_START | EVENT_KEYRING_START | EVENT_FILECONFLICTS_START | EVENT_DISKSPACE_START => Step::Checking,
            EVENT_SCRIPTLET_INFO => Step::Said(text((*event.cast::<Scriptlet>()).line).trim_end().to_owned()),
            EVENT_PACNEW_CREATED => Step::Pacnew(text((*event.cast::<Pacnew>()).file)),
            EVENT_HOOK_RUN_START => {
                let e = event.cast::<HookRun>();
                let desc = text((*e).desc);
                Step::Hook { done: (*e).position as u32, total: (*e).total as u32, what: if desc.is_empty() { text((*e).name) } else { desc } }
            }
            EVENT_PKG_RETRIEVE_START => {
                s.total = (*event.cast::<Retrieve>()).total_size.max(0) as u64;
                s.downloaded.clear();
                return;
            }
            _ => return,
        };
        s.hear(Heard::Step(step));
    }
}

// libalpm 16's question numbers (alpm_question_type_t).
const QUESTION_INSTALL_IGNOREPKG: c_int = 1;
const QUESTION_REPLACE_PKG: c_int = 1 << 1;
const QUESTION_CONFLICT_PKG: c_int = 1 << 2;
const QUESTION_CORRUPTED_PKG: c_int = 1 << 3;
const QUESTION_REMOVE_PKGS: c_int = 1 << 4;
const QUESTION_SELECT_PROVIDER: c_int = 1 << 5;
const QUESTION_IMPORT_KEY: c_int = 1 << 6;

/// Each of libalpm's questions put to whoever hears the transaction, and
/// answered as they say while libalpm waits. A question nobody hears is
/// answered no (a provider: none), so nothing is done that wasn't asked.
extern "C" fn on_question(ctx: *mut c_void, question: *mut c_void) {
    // SAFETY: our context; a question of the type its first field says,
    // whose structure (alpm.h) is read and answered before it returns.
    unsafe {
        let s = shared(ctx);
        let q = question.cast::<QuestionAny>();
        let Ok(lib) = lib() else { return };
        let name = |p: *mut c_void| if p.is_null() { String::new() } else { text((lib.alpm_pkg_get_name)(p)) };
        let yes = |a: i32| a == YES;
        (*q).answer = match (*q).kind {
            QUESTION_INSTALL_IGNOREPKG => {
                let p = (*question.cast::<QuestionPackage>()).pkg;
                i32::from(yes(s.ask(Question::Ignored { name: name(p) })))
            }
            QUESTION_REPLACE_PKG => {
                let r = question.cast::<QuestionReplace>();
                let (old, new) = (name((*r).old), name((*r).new));
                let repo = if (*r).db.is_null() { String::new() } else { text((lib.alpm_db_get_name)((*r).db)) };
                let answer = yes(s.ask(Question::Replace { old: old.clone(), new: new.clone(), repo }));
                if answer {
                    s.replaced.insert(old, new);
                }
                i32::from(answer)
            }
            QUESTION_CONFLICT_PKG => {
                let c = (*question.cast::<QuestionConflict>()).conflict;
                if c.is_null() {
                    NO
                } else {
                    // (package1 is the one coming, package2 the one installed.)
                    let (coming, installed) = (name((*c).package1), name((*c).package2));
                    let answer = yes(s.ask(Question::Conflict { installed: installed.clone(), coming: coming.clone() }));
                    if answer {
                        s.conflicted.insert(installed, coming);
                    }
                    i32::from(answer)
                }
            }
            QUESTION_CORRUPTED_PKG => {
                let c = question.cast::<QuestionCorrupted>();
                let file = text((*c).filepath);
                let why = text((lib.alpm_strerror)((*c).reason));
                i32::from(yes(s.ask(Question::Corrupted { file, why })))
            }
            QUESTION_REMOVE_PKGS => {
                let names = items((*question.cast::<QuestionList>()).list).into_iter().map(name).collect();
                i32::from(yes(s.ask(Question::Skip { names })))
            }
            QUESTION_SELECT_PROVIDER => {
                let p = question.cast::<QuestionProvider>();
                let choices: Vec<String> = items((*p).providers).into_iter().map(name).collect();
                let needed = if (*p).depend.is_null() {
                    String::new()
                } else {
                    let d = (lib.alpm_dep_compute_string)((*p).depend);
                    let t = text(d);
                    libc::free(d.cast());
                    t
                };
                let count = choices.len() as i32;
                // (Anything but one of them, or nobody to ask: none, and it
                // can't be done.)
                let chosen = if s.hear.is_some() { s.ask(Question::Provider { needed, choices }) } else { -1 };
                if (0..count).contains(&chosen) { chosen } else { -1 }
            }
            QUESTION_IMPORT_KEY => {
                let k = question.cast::<QuestionKey>();
                i32::from(yes(s.ask(Question::Key { fingerprint: text((*k).fingerprint), owner: text((*k).uid) })))
            }
            _ => NO,
        };
    }
}

const DOWNLOAD_INIT: c_int = 0;
const DOWNLOAD_PROGRESS: c_int = 1;

extern "C" fn on_download(ctx: *mut c_void, file: *const c_char, event: c_int, data: *mut c_void) {
    // SAFETY: our context; the file's name; the event's data, of the type
    // its number says.
    unsafe {
        let s = shared(ctx);
        let file = text(file);
        match event {
            DOWNLOAD_INIT if !file.ends_with(".sig") => {
                let step = match file.strip_suffix(".db") {
                    Some(repo) => Step::Syncing(repo.to_owned()),
                    None => Step::Downloading(file),
                };
                s.hear(Heard::Step(step));
            }
            DOWNLOAD_PROGRESS if !data.is_null() && !file.ends_with(".db") && !file.ends_with(".sig") => {
                let p = data.cast::<DownloadProgress>();
                s.downloaded.insert(file, (*p).downloaded.max(0) as u64);
                let done = s.downloaded.values().sum();
                let total = s.total;
                s.hear(Heard::Downloaded { done, total });
            }
            _ => {}
        }
    }
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn vsnprintf(s: *mut c_char, n: usize, format: *const c_char, args: *mut c_void) -> c_int;
}

/// libalpm's warnings and errors, kept with the plan or said as they come.
/// (On x86_64 a `va_list` is passed as a pointer, which `vsnprintf` takes
/// as it is.)
#[cfg(target_arch = "x86_64")]
extern "C" fn on_log(ctx: *mut c_void, level: c_int, format: *const c_char, args: *mut c_void) {
    if level != LOG_ERROR && level != LOG_WARNING {
        return;
    }
    let mut buf = [0 as c_char; 1024];
    // SAFETY: our context; libalpm's format and its arguments, written into
    // a buffer of the size given.
    unsafe {
        vsnprintf(buf.as_mut_ptr(), buf.len(), format, args);
        let line = text(buf.as_ptr()).trim().to_owned();
        if line.is_empty() {
            return;
        }
        let s = shared(ctx);
        s.problems.push(line.clone());
        if level == LOG_WARNING {
            s.hear(Heard::Step(Step::Warning(line)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fake::{depends, installed, repository},
        tests::scratch,
    };

    fn versions(config: &Config) -> Vec<String> {
        crate::local(&config.db_path).unwrap().into_iter().map(|p| format!("{} {}", p.name, p.version)).collect()
    }

    #[test]
    fn signature_downloads_do_not_announce_another_package() {
        let mut steps = Vec::new();
        let mut hear = |h| {
            steps.push(h);
            NO
        };
        let mut state = Shared::default();
        let callback: *mut Hear<'_> = &mut hear;
        // SAFETY: all callbacks below finish while hear is alive.
        state.hear = Some(unsafe { std::mem::transmute::<*mut Hear<'_>, *mut Hear<'static>>(callback) });
        for file in [c"core.db.sig", c"nano.pkg.tar.zst", c"nano.pkg.tar.zst.sig"] {
            on_download(std::ptr::from_mut(&mut state).cast(), file.as_ptr(), DOWNLOAD_INIT, std::ptr::null_mut());
        }
        assert_eq!(steps, [Heard::Step(Step::Downloading("nano.pkg.tar.zst".into()))]);
    }

    #[test]
    #[ignore = "live: needs libalpm (Arch guest)"]
    fn pacman_applies_the_requested_sandbox_options() {
        let tmp = scratch("options");
        let root = tmp.path();
        installed(root, &[]);
        let open = |option| {
            crate::tests::write(root, "etc/pacman.conf", &format!("[options]\n{option}\n"));
            Transaction::open(root, &Config::read(root).unwrap())
        };
        drop(open("DisableSandbox").unwrap());
        let network = open("DisableSandboxNetwork");
        if lib().unwrap().disable_network.is_none() {
            assert!(network.err().unwrap().contains("DisableSandboxNetwork"));
        } else {
            drop(network.unwrap());
        }
    }

    /// An update through libalpm, on a made-up Arch: what it plans is what
    /// it does. libalpm's questions reach the person while it waits, and
    /// the answer shapes the plan: a replacement turned down leaves the
    /// package, one accepted is in the review with the package that
    /// replaces it. Nothing changes until the plan is committed, while
    /// pacman's lock is held; committing does what was planned; a plan
    /// dropped changes nothing and lets the lock go. A package pacman.conf
    /// holds isn't removed. A file of pacman's cache (Undo) is previewed
    /// as the person and dropped, then installed: libalpm frees each
    /// package it was given once, and a file it refuses is ours to free.
    #[test]
    #[ignore = "live: needs libalpm (Arch guest)"]
    fn what_is_reviewed_is_what_is_committed() {
        assert!(available(), "{:?}", lib().err());
        let tmp = scratch("alpm");
        let root = tmp.path().to_path_buf();
        installed(&root, &[("pipewire-media-session", "1:0.4.2-3", &["usr/bin/pipewire-media-session"]), ("nano", "8.6-1", &["usr/bin/nano"])]);
        // (An older nano's file first, for the cache later.)
        repository(&root, &[("nano", "8.6-1", "", &["usr/bin/nano"])]);
        repository(&root, &[("wireplumber", "0.5.12-1", "pipewire-media-session", &["usr/bin/wireplumber"]), ("nano", "8.7-1", "", &["usr/bin/nano"])]);
        let config = Config::read(&root).unwrap();
        let lock = root.join("var/lib/pacman/db.lck");
        // The replacement asked about while libalpm works it out, and
        // turned down: the plan leaves it.
        let mut t = Transaction::open(&root, &config).unwrap();
        t.sync(&mut |_| NO).unwrap();
        let mut asked = Vec::new();
        let plan = t
            .upgrade(&[], &mut |h| {
                if let Heard::Asked(q) = h {
                    asked.push(q);
                }
                NO
            })
            .unwrap();
        assert_eq!(asked, [Question::Replace { old: "pipewire-media-session".into(), new: "wireplumber".into(), repo: "core".into() }]);
        assert_eq!(plan.changes.iter().map(|c| (c.name.as_str(), c.action)).collect::<Vec<_>>(), [("nano", Action::Upgrade)]);
        drop(t);
        assert!(!lock.exists());
        // Even an accepted replacement cannot remove a held package.
        let mut held = config.clone();
        held.hold.push("pipewire-*".into());
        let mut t = Transaction::open(&root, &held).unwrap();
        let plan = t.upgrade(&[], &mut |h| if matches!(h, Heard::Asked(Question::Replace { .. })) { YES } else { NO }).unwrap();
        assert!(!plan.ok && plan.problems.iter().any(|p| p.contains("HoldPkg") && p.contains("pipewire-media-session")), "{plan:?}");
        assert!(t.commit(&mut |_| YES).unwrap_err().contains("HoldPkg"));
        drop(t);
        // Accepted: in the plan, by the package that replaces it.
        let mut t = Transaction::open(&root, &config).unwrap();
        let mut plan = t.upgrade(&[], &mut |h| if matches!(h, Heard::Asked(Question::Replace { .. })) { YES } else { NO }).unwrap();
        assert!(plan.ok, "{plan:?}");
        assert!(lock.exists(), "pacman's lock is held while it's reviewed");
        plan.changes.sort_by(|a, b| a.name.cmp(&b.name));
        let said: Vec<(Action, &str, &str, Option<&str>, &Reason)> = plan.changes.iter().map(|c| (c.action, c.name.as_str(), c.version.as_str(), c.old.as_deref(), &c.reason)).collect();
        assert_eq!(
            said,
            [
                (Action::Upgrade, "nano", "8.7-1", Some("8.6-1"), &Reason::Chosen),
                (Action::Remove, "pipewire-media-session", "1:0.4.2-3", None, &Reason::ReplacedBy("wireplumber".into())),
                (Action::Install, "wireplumber", "0.5.12-1", None, &Reason::Needed),
            ]
        );
        assert!(plan.changes.iter().filter(|c| c.action != Action::Remove).all(|c| c.download > 0), "{plan:?}");
        assert!(root.join("usr/bin/pipewire-media-session").exists(), "nothing changed while it's reviewed");
        let mut t2 = Transaction::open(&root, &config).unwrap();
        assert_eq!(t2.upgrade(&[], &mut |_| NO).err().as_deref(), Some(LOCKED), "a second transaction waits for the lock");
        drop(t2);
        let mut steps = Vec::new();
        t.commit(&mut |h| {
            if let Heard::Step(s) = h {
                steps.push(s);
            }
            NO
        })
        .unwrap();
        drop(t);
        assert!(steps.contains(&Step::Committing), "{steps:?}");
        let mut done: Vec<(Action, String)> = steps.iter().filter_map(|s| if let Step::Package { action, name } = s { Some((*action, name.clone())) } else { None }).collect();
        done.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(done, [(Action::Upgrade, "nano".into()), (Action::Remove, "pipewire-media-session".into()), (Action::Install, "wireplumber".into())]);
        assert_eq!(versions(&config), ["nano 8.7-1", "wireplumber 0.5.12-1"]);
        assert!(root.join("usr/bin/wireplumber").exists() && !root.join("usr/bin/pipewire-media-session").exists());
        assert!(!lock.exists());
        // Another update, reviewed and then dropped: nothing changes.
        repository(&root, &[("wireplumber", "0.5.12-1", "", &["usr/bin/wireplumber"]), ("nano", "8.8-1", "", &["usr/bin/nano"])]);
        let mut t = Transaction::open(&root, &config).unwrap();
        t.sync(&mut |_| NO).unwrap();
        let plan = t.upgrade(&[], &mut |_| NO).unwrap();
        assert_eq!(plan.changes.iter().map(|c| (c.name.as_str(), c.version.as_str())).collect::<Vec<_>>(), [("nano", "8.8-1")]);
        drop(t);
        assert!(!lock.exists());
        assert_eq!(versions(&config), ["nano 8.7-1", "wireplumber 0.5.12-1"]);
        // A package pacman.conf holds: never removed.
        let conf = root.join("etc/pacman.conf");
        std::fs::write(&conf, std::fs::read_to_string(&conf).unwrap().replace("[options]\n", "[options]\nHoldPkg = wire*\n")).unwrap();
        let holding = Config::read(&root).unwrap();
        let mut t = Transaction::open(&root, &holding).unwrap();
        let plan = t.remove(&["wireplumber".into()], &mut |_| NO).unwrap();
        assert!(!plan.ok && plan.problems.iter().any(|p| p.contains("HoldPkg")), "{plan:?}");
        drop(t);
        assert_eq!(versions(&config), ["nano 8.7-1", "wireplumber 0.5.12-1"]);
        // The older nano from pacman's cache: previewed and dropped, then
        // put back. The same file twice is refused, and freed by us.
        let cache = root.join("var/cache/pacman/pkg");
        std::fs::create_dir_all(&cache).unwrap();
        let file = cache.join("nano-8.6-1-x86_64.pkg.tar");
        std::fs::copy(root.join("repo/nano-8.6-1-x86_64.pkg.tar"), &file).unwrap();
        let mut t = Transaction::preview(&root, &config, &config.db_path).unwrap();
        let plan = t.install(std::slice::from_ref(&file), &mut |_| NO).unwrap();
        let said: Vec<(Action, &str, &str, Option<&str>, &str)> = plan.changes.iter().map(|c| (c.action, c.name.as_str(), c.version.as_str(), c.old.as_deref(), c.repo.as_str())).collect();
        assert_eq!(said, [(Action::Downgrade, "nano", "8.6-1", Some("8.7-1"), "local")]);
        assert!(!lock.exists(), "a preview takes no lock");
        drop(t);
        let mut t = Transaction::open(&root, &config).unwrap();
        assert!(t.install(&[file.clone(), file.clone()], &mut |_| NO).is_err());
        drop(t);
        let mut t = Transaction::open(&root, &config).unwrap();
        assert!(t.install(std::slice::from_ref(&file), &mut |_| NO).unwrap().ok);
        t.commit(&mut |_| NO).unwrap();
        drop(t);
        assert_eq!(versions(&config), ["nano 8.6-1", "wireplumber 0.5.12-1"]);
    }

    /// CachyOS's rebuild of a package outgrows the version another names
    /// to replace it (the update of 2026-12-16: `geocode-glib` replaces
    /// and conflicts with `geocode-glib-2<=3.26.4-5.1`, and the computer
    /// had CachyOS's `3.26.4-5.3`). libalpm alone kept both and failed at
    /// the commit on the files they share, after downloading everything.
    /// Here the replacement is asked while the plan is worked out. Turned
    /// down, the commit stops on the files, says whose they are in a few
    /// lines, lists each file in pacman's log, and changes nothing.
    /// Accepted, each question is asked once, both rebuilt packages go as
    /// replaced, and what needed them is still satisfied by what replaces
    /// them.
    #[test]
    #[ignore = "live: needs libalpm (Arch guest)"]
    fn a_rebuild_past_its_replacement_is_replaced() {
        assert!(available(), "{:?}", lib().err());
        let tmp = scratch("outgrown");
        let root = tmp.path().to_path_buf();
        let lib = "usr/lib/libgeocode-glib-2.so.0";
        let icon = "usr/share/icons/hicolor/scalable/places/poi-bar.svg";
        installed(
            &root,
            &[("geocode-glib-2", "3.26.4-5.3", &[lib]), ("geocode-glib-common", "3.26.4-5.3", &[icon]), ("gnome-clocks", "49.0-1", &["usr/bin/gnome-clocks"]), ("gnome-calendar", "50.0-1", &["usr/bin/gnome-calendar"])],
        );
        depends(&root, "gnome-clocks", "49.0-1", &["geocode-glib-2"]);
        depends(&root, "geocode-glib-2", "3.26.4-5.3", &["geocode-glib-common"]);
        let relations = "provides geocode-glib-2=3.26.4-6\nconflicts geocode-glib-2<=3.26.4-5.1\nconflicts geocode-glib-common<=3.26.4-5.1\nreplaces geocode-glib-2<=3.26.4-5.1\nreplaces geocode-glib-common<=3.26.4-5.1";
        repository(&root, &[("gnome-calendar", "51.0-2", "depends geocode-glib", &["usr/bin/gnome-calendar"]), ("geocode-glib", "3.26.4-6", relations, &[lib, icon])]);
        let config = Config::read(&root).unwrap();
        let replaced = |old: &str| Question::Replace { old: old.into(), new: "geocode-glib".into(), repo: "core".into() };
        // Turned down: the commit stops on the files they share.
        let mut t = Transaction::open(&root, &config).unwrap();
        t.sync(&mut |_| NO).unwrap();
        let mut asked = Vec::new();
        let plan = t
            .upgrade(&[], &mut |h| {
                if let Heard::Asked(q) = h {
                    asked.push(q);
                }
                NO
            })
            .unwrap();
        assert_eq!(asked, [replaced("geocode-glib-2"), replaced("geocode-glib-common")]);
        assert!(plan.ok && plan.changes.iter().all(|c| c.action != Action::Remove), "{plan:?}");
        let failure = t.commit_update(&mut |_| NO).unwrap_err();
        drop(t);
        assert_eq!(failure.logged, Some(true));
        assert_eq!(failure.conflicts.len(), 2);
        assert!(failure.conflicts.iter().all(|c| !c.both_incoming && c.package == "geocode-glib" && c.files == 1));
        assert!(failure.conflicts.iter().any(|c| c.other == "geocode-glib-2"));
        assert!(failure.conflicts.iter().any(|c| c.other == "geocode-glib-common"));
        let log = std::fs::read_to_string(&config.log_file).unwrap();
        assert!(log.contains("[OLO] Running 'olo-updates: update'") && log.contains(&format!("[OLO] geocode-glib: {}/{lib} exists in filesystem (owned by geocode-glib-2)", root.display())), "{log}");
        assert_eq!(versions(&config), ["geocode-glib-2 3.26.4-5.3", "geocode-glib-common 3.26.4-5.3", "gnome-calendar 50.0-1", "gnome-clocks 49.0-1"]);
        // Accepted: asked once each, though the plan is worked out twice.
        let mut t = Transaction::open(&root, &config).unwrap();
        let mut asked = Vec::new();
        let mut plan = t
            .upgrade(&[], &mut |h| {
                if let Heard::Asked(q) = h {
                    asked.push(q);
                }
                YES
            })
            .unwrap();
        assert_eq!(asked, [replaced("geocode-glib-2"), replaced("geocode-glib-common")]);
        assert!(plan.ok, "{plan:?}");
        plan.changes.sort_by(|a, b| a.name.cmp(&b.name));
        let said: Vec<(Action, &str, &Reason)> = plan.changes.iter().map(|c| (c.action, c.name.as_str(), &c.reason)).collect();
        let by = Reason::ReplacedBy("geocode-glib".into());
        assert_eq!(said, [(Action::Install, "geocode-glib", &Reason::Needed), (Action::Remove, "geocode-glib-2", &by), (Action::Remove, "geocode-glib-common", &by), (Action::Upgrade, "gnome-calendar", &Reason::Chosen)]);
        t.commit(&mut |_| NO).unwrap();
        drop(t);
        assert_eq!(versions(&config), ["geocode-glib 3.26.4-6", "gnome-calendar 51.0-2", "gnome-clocks 49.0-1"]);
        assert!(std::fs::read_to_string(root.join(lib)).unwrap().contains("geocode-glib 3.26.4-6"));
    }

    #[test]
    #[ignore = "live: needs libalpm (Arch guest)"]
    fn a_conflict_or_a_hold_does_not_offer_to_replace_a_rebuild() {
        let tmp = scratch("held");
        let root = tmp.path();
        installed(root, &[("editor", "1-1", &[]), ("old", "1-2.3", &[]), ("fixed", "1-2.3", &[]), ("pinned", "1-2.3", &[]), ("kept", "1-2.3", &[]), ("other", "1-2.3custom", &[])]);
        repository(root, &[("editor", "2-1", "conflicts old<=1-2.1\nreplaces fixed<=1-2.1\nreplaces pinned<=1-2.1\nreplaces kept<=1-2.1\nreplaces other<=1-2.1", &["usr/bin/editor"])]);
        let mut config = Config::read(root).unwrap();
        config.hold.push("fix*".into());
        config.ignore.push("pin*".into());
        let mut t = Transaction::open(root, &config).unwrap();
        t.sync(&mut |_| NO).unwrap();
        let mut asked = Vec::new();
        let plan = t
            .upgrade(&["kept".into()], &mut |h| {
                if let Heard::Asked(q) = h {
                    asked.push(q);
                }
                YES
            })
            .unwrap();
        assert!(asked.is_empty(), "{asked:?}");
        assert!(plan.ok && plan.changes.len() == 1 && plan.changes[0].name == "editor", "{plan:?}");
    }

    #[test]
    #[ignore = "live: needs libalpm (Arch guest)"]
    fn incoming_packages_claim_the_same_file() {
        let tmp = scratch("collision");
        let root = tmp.path();
        installed(root, &[("writer", "1-1", &[]), ("reader", "1-1", &[])]);
        repository(root, &[("writer", "2-1", "", &["usr/bin/shared"]), ("reader", "2-1", "", &["usr/bin/shared"])]);
        let config = Config::read(root).unwrap();
        // The log cannot be opened. The summary must stand on its own.
        std::fs::create_dir(&config.log_file).unwrap();
        let mut t = Transaction::open(root, &config).unwrap();
        t.sync(&mut |_| NO).unwrap();
        assert!(t.upgrade(&[], &mut |_| NO).unwrap().ok);
        let failure = t.commit_update(&mut |_| NO).unwrap_err();
        assert_eq!(failure.logged, Some(false));
        assert_eq!(failure.conflicts.len(), 1);
        let pair = &failure.conflicts[0];
        assert!(pair.both_incoming && pair.files == 1);
        assert!(matches!((pair.package.as_str(), pair.other.as_str()), ("writer", "reader") | ("reader", "writer")));
        assert!(!root.join("usr/bin/shared").exists());
    }
}
