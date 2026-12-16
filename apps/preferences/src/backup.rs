//! Backup: every Olo setting and piece of saved state, in one file and
//! back, on this computer or another. A backup is a zstd-compressed tar
//! of `config/` (the settings directory, `~/.config/olo`) and `state/`
//! (`~/.local/state/olo`), with `manifest.json` first saying what it
//! holds and where it was made (`Origin`), and the GPUs' tuning, which
//! the computer keeps as root (`GPUS`: put back through polkit, as
//! Preferences ▸ Power does). Left out: the automatic backups, and Agent
//! Screens' own homes (`LEFT_OUT`).
//!
//! Sealed with a passphrase (`Seal::Passphrase`: Argon2id, then
//! XChaCha20-Poly1305 a megabyte at a time), a backup also holds the
//! secrets Olo keeps in the login keyring (`olo_system::secrets::KEPT`:
//! the keys to Passwords' and the Token Pool's vaults, the GitHub token,
//! Telegram's API ID and sign-in), so what it holds opens on another
//! computer; open, it holds no secret of the keyring's, and vaults whose
//! keys it lacks are left alone on another computer.
//!
//! Importing shows what a backup holds and asks before replacing
//! anything; what is there is saved first (`state/backups`, the last few,
//! sealed with a key kept in the keyring, secrets and all), so an import
//! can be undone by importing that. Files the backup doesn't have are
//! left alone. On another computer (`Origin::computer`), paths under the
//! old home folder are moved to this one's (`rehome`), Telegram's
//! sign-in stays behind (each computer signs in as itself:
//! `Carry::SameComputer`), and the Token Pool's accounts come in paused
//! (`ARRIVED`); what doesn't come along is said (`Imported::notes`).
//! Export and import run on a worker thread with progress.
//!
//! What goes in, and what comes back, is chosen a kind at a time
//! (`Choice`, of the `parts`): each app's files (`app_of`) with the
//! keyring's secrets that go with them (`part_of_secret`), and the saved
//! Wi-Fi networks; all of them unless some are left out. A backup of
//! everything can bring back only the Token Pool, say.
//!
//! Agents: `olo-preferences --export FILE [--sealed]`, `--inspect FILE`
//! and `--import FILE` do the same without a window (the summary on
//! stdout; a passphrase read from stdin), `--only "Token Pool,Passwords"`
//! for some of it.

use std::{
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, channel},
    },
    time::Duration,
};

use base64::Engine as _;
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use olo_kit::{
    Bounds, Child, ClickEvent, Cx, Element, FontWeight, InteractiveElement as _, IntoElement as _, Painter, ParentElement as _, Pixels, ScrollHandle, Styled as _, WindowCx, canvas, div,
    file_panel::{self, FilePanel, PanelResult},
    metrics as m, px,
    style::{self, c},
    theme,
    widgets::{Button, CheckBox, DEFAULT_RING, EmptyState, ScrollView, StatusBar, StringView, TextControl, TextField},
};
use olo_protocol::Settings;
use olo_system::{
    gpu_tuning::{self, Tuning},
    meters,
    network::{self, SavedWifi},
    secrets::{self, Carry},
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Msg, PanelView, form::Ui, panel};

pub const EXTENSION: &str = "olo-backup";
/// Backups made before the rename (Tabula), which still import.
pub const OLD_EXTENSION: &str = "tabula-backup";
const FORMAT: &str = "olo-backup";
const OLD_FORMAT: &str = "tabula-backup";
const VERSION: u32 = 2;
const MANIFEST: &str = "manifest.json";
/// A sealed backup's payload, after its manifest: a zstd tar of its files
/// and `SECRETS`, sealed.
const SEALED: &str = "sealed";
/// In a sealed payload: the keyring's secrets (`Secret`s), and the
/// saved Wi-Fi networks (`Wifi`).
const SECRETS: &str = "secrets.json";
const WIFI: &str = "wifi.json";
/// Automatic backups made before an import that are kept.
const KEEP: usize = 5;
/// Never in a backup, nor put back from one: the automatic backups,
/// Agent Screens' own homes (an agent's desktop on this computer: their
/// apps' settings and files, gigabytes of them), and Token Pool's
/// machine-local CA private keys / certificates / lock / shell helper files
/// (each machine generates and manages its own local proxy trust material).
const LEFT_OUT: &[&str] = &[
    "state/backups",
    "state/screens",
    "config/pool-ca.key",
    "config/pool-agy-ca.key",
    "config/pool-ca.pem",
    "config/pool-agy-ca.pem",
    "config/pool-ca-bundle.pem",
    "config/pool-ca.lock",
    "config/pool-clients.lock",
    "config/pool-agy.env",
    "config/pool-agy.sh",
    // (What a restore leaves beside the pool for its next opening, never
    // copied as a file of its own: carried so, it paused this computer's
    // own accounts on a keyless import; Astra's second review, 2026-11-28,
    // #9.)
    "config/pool-arrived.json",
    "config/pool-later-arrived.json",
    "config/pool-restored.json",
    "config/pool.lock",
    // (The Token Pool's one notice about Antigravity, read in the app: a
    // thing of this computer's, said once, never carried to another.)
    "state/pool/agy-notice.json",
];
/// Beside the Token Pool's store, from a backup imported on another
/// computer: the pool pauses its accounts as it next opens
/// (`olo_token_pool::store::ARRIVED`).
const ARRIVED: &str = "config/pool-arrived.json";
/// The same for the sidecar's accounts (`olo_token_pool::store::
/// LATER_ARRIVED`), written before its files and taken away only once they
/// are paused: a pool from before the sidecar, opening the pair first,
/// takes the other marker away having paused the vault's alone (Astra's
/// second review, 2026-11-28, #9).
const LATER_ARRIVED: &str = "config/pool-later-arrived.json";
/// Beside the pool's store once its files are put back from a backup: a
/// pool running now opens them again rather than save its own over them
/// (`olo_token_pool::store::RESTORED`; Astra's second review, #17).
const RESTORED: &str = "config/pool-restored.json";

/// The Token Pool's store lock (`olo_token_pool::store::lock_at`'s, an
/// `flock`), held while its pair is read or written, so neither straddles
/// one of the pool's saves (Astra's second review, 2026-11-28, #17).
fn pool_lock(roots: &[(&'static str, PathBuf)]) -> Option<std::fs::File> {
    use std::os::{fd::AsRawFd as _, unix::fs::OpenOptionsExt as _};
    let path = target(roots, Path::new("config/pool.lock"))?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(&path).ok()?;
    // (A renewal holds it for seconds at most.)
    loop {
        // SAFETY: flock on a file we hold open.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Some(f);
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return None;
        }
    }
}

/// A member's name as the file it's written to is found by ([`target`]):
/// its parts alone, no `.` or `//` in it, never `..` (None then); what
/// grouping, the vaults left alone and the files written all go by, so no
/// two of them take one member for different files (Astra's second
/// review, 2026-11-28, #8: `config//pool.vault` was left alone by name and
/// written by its parts).
fn normal(name: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in name.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The Token Pool's pair, as kept in a backup.
const POOL_PAIR: [&str; 2] = ["config/pool.vault", "config/pool-later.vault"];

/// The pool's key as the keyring had it before a restore put the backup's
/// there (its label, attributes and value, if there was one): put back
/// should the pair's restore fail.
type KeyBefore = (String, Vec<(String, String)>, Option<Vec<u8>>);
/// The GPUs' tuning and what each power mode puts them on, in a backup:
/// the computer's own, kept by root (`gpu_tuning::FILE`), not in the
/// settings' folders.
const GPUS: &str = "system/gpus.json";
pub const POWER_PART: &str = "Power (Preferences)";
/// The vaults whose keys are in the keyring: on another computer, one
/// comes only with its key. The Token Pool's is two files, sealed with
/// one key (`olo_token_pool::store::LATER`, its Antigravity accounts'),
/// that come or stay together (Astra's and Neon's reviews, 2026-11-28: a
/// keyless backup left this computer's vault and wrote its sidecar over,
/// which the pool then set aside as another key's).
const VAULTS: &[(&str, secrets::Kept)] =
    &[("config/passwords.vault", secrets::PASSWORDS_KEY), ("config/pool.vault", secrets::POOL_KEY), ("config/pool-later.vault", secrets::POOL_KEY), ("config/secrets.store", secrets::SECRETS_KEY)];

/// What a backup holds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    /// When it was made (RFC 3339, local time).
    pub created: String,
    pub files: Vec<FileEntry>,
    /// Where it was made (none before version 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Origin>,
    /// How its files are sealed (none: open).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<Sealing>,
    /// The keyring's secrets it holds, by what they are ("Passwords").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    /// `config/…` or `state/…`.
    pub path: String,
    pub size: u64,
}

/// Where a backup was made.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Origin {
    /// The home folder its paths are under.
    pub home: String,
    /// Which computer and person: a digest of the machine's id and the
    /// user's (the same both ways is the same computer; it says nothing
    /// more about either).
    pub computer: String,
    /// The processor ("aarch64", "x86_64").
    pub arch: String,
}

impl Origin {
    pub fn here() -> Origin {
        use sha2::Digest as _;
        let id = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
        // SAFETY: getuid can't fail.
        let uid = unsafe { libc::getuid() };
        let digest = sha2::Sha256::digest(format!("olo-backup\n{}\n{uid}", id.trim()).as_bytes());
        Origin { home: std::env::var("HOME").unwrap_or_default(), computer: digest[..12].iter().map(|b| format!("{b:02x}")).collect(), arch: std::env::consts::ARCH.into() }
    }
}

/// How a backup's files are sealed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Sealing {
    /// "passphrase" (Argon2id of what the person typed, with `salt` and
    /// these costs), or "keyring" (a key kept in the login keyring, the
    /// item named by `salt`: the backups made before an import).
    pub with: String,
    pub salt: String,
    #[serde(default)]
    pub m_kib: u32,
    #[serde(default)]
    pub passes: u32,
}

/// How to seal a backup being made.
pub enum Seal {
    /// Not: no secret of the keyring's in it.
    Open,
    /// With what the person typed.
    Passphrase(Zeroizing<String>),
    /// With a new key kept in the login keyring (the backups made before
    /// an import, which only this computer and person can open).
    Keyring,
}

/// Argon2id's costs for a passphrase: 64 MiB, three passes (a third of a
/// second or so, on the worker).
const ARGON_M_KIB: u32 = if cfg!(test) { 256 } else { 64 * 1024 };
const ARGON_PASSES: u32 = if cfg!(test) { 1 } else { 3 };
/// A sealed payload goes in pieces this big, each sealed on its own.
const CHUNK: usize = 1 << 20;
/// The sealed payload's header: magic and format, then a 16-byte nonce
/// prefix (each piece's nonce is it and the piece's number).
const SEAL_MAGIC: &[u8; 4] = b"OLOB";
const SEAL_FORMAT: u8 = 1;
/// The keyring item a "keyring" sealed backup's key is in.
fn backup_key_attrs(id: &str) -> [(&str, &str); 3] {
    [("application", "olo"), ("purpose", "backup-key"), ("backup", id)]
}

/// This computer, as Backup sees it: its keyring, its saved networks,
/// and where it is (tests make their own).
pub struct Here<'a> {
    pub keyring: &'a dyn Keyring,
    pub networks: &'a dyn Networks,
    pub system: &'a dyn System,
    pub origin: Origin,
}

impl Here<'static> {
    /// The computer this runs on.
    pub fn this() -> Here<'static> {
        Here { keyring: &Login, networks: &NetworkManager, system: &Root, origin: Origin::here() }
    }
}

/// What the computer keeps as root, as Backup uses it: the GPUs' tuning
/// and what each power mode puts them on (`gpu_tuning::FILE`, set by
/// `olo-gpu-tune` through polkit; tests use their own).
pub trait System: Sync {
    /// The tuning kept, as its file has it (None: there's none).
    fn tuning(&self) -> Option<Vec<u8>>;
    /// Keep `tuning` and apply it (polkit asks for an administrator's
    /// password first).
    fn set_tuning(&self, tuning: &Tuning) -> Result<(), String>;
}

/// This computer's.
pub struct Root;

impl System for Root {
    fn tuning(&self) -> Option<Vec<u8>> {
        std::fs::read(gpu_tuning::FILE).ok()
    }
    fn set_tuning(&self, tuning: &Tuning) -> Result<(), String> {
        restore_tuning(tuning).map(|_| ())
    }
}

/// The saved Wi-Fi networks, as Backup uses them (NetworkManager's; tests
/// use their own).
pub trait Networks: Sync {
    /// Those that can go to another computer, with their passwords, and
    /// the names of those that can't (enterprise ones). An error: there's
    /// no NetworkManager.
    fn saved(&self) -> Result<(Vec<SavedWifi>, Vec<String>), String>;
    fn has(&self, ssid: &[u8]) -> Result<bool, String>;
    fn add(&self, network: &SavedWifi) -> Result<(), String>;
}

/// NetworkManager's (`olo_system::network`).
pub struct NetworkManager;

impl Networks for NetworkManager {
    fn saved(&self) -> Result<(Vec<SavedWifi>, Vec<String>), String> {
        network::saved_wifi().map_err(|e| e.to_string())
    }
    fn has(&self, ssid: &[u8]) -> Result<bool, String> {
        network::has_wifi(ssid).map_err(|e| e.to_string())
    }
    fn add(&self, network: &SavedWifi) -> Result<(), String> {
        network::add_wifi(network).map_err(|e| e.to_string())
    }
}

/// A sealed backup's saved Wi-Fi networks, and those left behind.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct Wifi {
    networks: Vec<SavedWifi>,
    left: Vec<String>,
}

/// What a sealed backup holds besides its files.
#[derive(Default)]
struct Sealed {
    secrets: Vec<Secret>,
    wifi: Option<Wifi>,
}

/// The login keyring, as Backup uses it (tests use their own).
pub trait Keyring: Sync {
    /// There is one to keep secrets in.
    fn available(&self) -> bool;
    fn lookup(&self, attributes: &[(&str, &str)]) -> Result<Option<Vec<u8>>, String>;
    fn store(&self, label: &str, attributes: &[(&str, &str)], secret: &[u8]) -> Result<(), String>;
    fn delete(&self, attributes: &[(&str, &str)]) -> Result<(), String>;
}

/// The person's login keyring (`olo_system::secrets`).
pub struct Login;

impl Keyring for Login {
    fn available(&self) -> bool {
        secrets::present()
    }
    fn lookup(&self, attributes: &[(&str, &str)]) -> Result<Option<Vec<u8>>, String> {
        secrets::lookup(attributes).map_err(|e| e.to_string())
    }
    fn store(&self, label: &str, attributes: &[(&str, &str)], secret: &[u8]) -> Result<(), String> {
        secrets::store(label, attributes, secret).map_err(|e| e.to_string())
    }
    fn delete(&self, attributes: &[(&str, &str)]) -> Result<(), String> {
        secrets::delete(attributes).map(|_| ()).map_err(|e| e.to_string())
    }
}

/// A secret of the keyring's, in a sealed backup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Secret {
    label: String,
    attributes: Vec<(String, String)>,
    /// Base64.
    secret: String,
}

impl Secret {
    fn attrs(&self) -> Vec<(&str, &str)> {
        self.attributes.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    /// Which of Olo's it is, if one this Olo knows.
    fn kept(&self) -> Option<secrets::Kept> {
        secrets::KEPT.iter().copied().find(|k| k.attributes.len() == self.attributes.len() && k.attributes.iter().all(|(a, b)| self.attributes.iter().any(|(x, y)| x == a && y == b)))
    }
}

impl Manifest {
    /// The files by app: (app, files, bytes), apps by name.
    pub fn groups(&self) -> Vec<(String, usize, u64)> {
        let mut groups: Vec<(String, usize, u64)> = Vec::new();
        for f in &self.files {
            let app = app_of(&f.path);
            match groups.iter_mut().find(|g| g.0 == app) {
                Some(g) => {
                    g.1 += 1;
                    g.2 += f.size;
                }
                None => groups.push((app, 1, f.size)),
            }
        }
        groups.sort_by_key(|g| g.0.to_lowercase());
        groups
    }

    /// What it holds, part by part (`Choice`): (part, files, bytes), by
    /// name; a sealed backup's secrets and Wi-Fi networks with the part
    /// they go with (one of their own: no files).
    pub fn parts(&self) -> Vec<(String, usize, u64)> {
        let mut parts = self.groups();
        for what in &self.secrets {
            let part = part_of_secret(what);
            if !parts.iter().any(|p| p.0 == part) {
                parts.push((part, 0, 0));
            }
        }
        parts.sort_by_key(|p| p.0.to_lowercase());
        parts
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// "Oct 27, 2026, 2:20 AM" (or as written, if it can't be read).
    pub fn created_text(&self) -> String {
        self.created.parse::<jiff::Timestamp>().map(|t| olo_kit::when::full(t.as_second(), olo_kit::when::twenty_four_hour())).unwrap_or_else(|_| self.created.clone())
    }

    /// Sealed with a passphrase (asked for before importing).
    pub fn needs_passphrase(&self) -> bool {
        self.sealed.as_ref().is_some_and(|s| s.with == "passphrase")
    }

    /// Made on another computer (or by another person) than `here`.
    pub fn from_elsewhere(&self, here: &Origin) -> bool {
        self.from.as_ref().is_some_and(|f| f.computer != here.computer)
    }
}

/// The saved Wi-Fi networks, as a part of a backup (`Choice`).
pub const WIFI_PART: &str = "Wi-Fi Networks";

/// The part of a backup a secret of the keyring's goes with (by what
/// it is, `Kept::what`): Telegram's sign-in with Telegram, the rest
/// with what they open (the Token Pool's key with its accounts), or one
/// of their own (GitHub).
fn part_of_secret(what: &str) -> String {
    match what {
        "Telegram sign-in" => "Telegram".into(),
        "Wi-Fi networks" => WIFI_PART.into(),
        w => w.into(),
    }
}

/// Which parts of a backup go in, or come back: every one but those
/// left out (so a part new since is in).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choice {
    pub left_out: std::collections::BTreeSet<String>,
}

impl Choice {
    /// Everything.
    pub fn all() -> Choice {
        Choice::default()
    }

    pub fn has(&self, part: &str) -> bool {
        !self.left_out.contains(part)
    }

    /// Only `wanted` (as the parts are named, in any case) of `parts`;
    /// an error names those that aren't parts, and the parts.
    pub fn only(wanted: &[String], parts: &[String]) -> Result<Choice, String> {
        let found = |w: &String| parts.iter().find(|p| p.eq_ignore_ascii_case(w.trim()));
        let unknown: Vec<&String> = wanted.iter().filter(|w| found(w).is_none()).collect();
        if !unknown.is_empty() {
            return Err(olo_kit::tr!("not parts of it: {}; its parts are {}", unknown.iter().map(|u| format!("“{u}”")).collect::<Vec<_>>().join(", "), parts.join(", ")));
        }
        let keep: Vec<&String> = wanted.iter().filter_map(found).collect();
        Ok(Choice { left_out: parts.iter().filter(|p| !keep.contains(p)).cloned().collect() })
    }

    pub fn set(&mut self, part: &str, on: bool) {
        if on {
            self.left_out.remove(part);
        } else {
            self.left_out.insert(part.to_owned());
        }
    }
}

/// This computer's parts, as an export holds them: (part, files, bytes),
/// by name; the secrets' parts without files of their own (GitHub) and
/// the Wi-Fi networks go only in a sealed backup. Walks the settings'
/// folders: on a worker.
pub fn parts_here(roots: &[(&'static str, PathBuf)], system: &dyn System) -> Vec<(String, usize, u64)> {
    let mut parts: Vec<(String, usize, u64)> = Vec::new();
    for (name, path) in collect(roots) {
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        add_to(&mut parts, app_of(&name), size);
    }
    if let Some(tuning) = system.tuning() {
        add_to(&mut parts, POWER_PART.into(), tuning.len() as u64);
    }
    for k in secrets::KEPT {
        let part = part_of_secret(k.what);
        if !parts.iter().any(|p| p.0 == part) {
            parts.push((part, 0, 0));
        }
    }
    parts.push((WIFI_PART.into(), 0, 0));
    parts.sort_by_key(|p| p.0.to_lowercase());
    parts
}

fn add_to(parts: &mut Vec<(String, usize, u64)>, part: String, bytes: u64) {
    match parts.iter_mut().find(|g| g.0 == part) {
        Some(g) => {
            g.1 += 1;
            g.2 += bytes;
        }
        None => parts.push((part, 1, bytes)),
    }
}

/// Which app a backed-up file belongs to, for the summary.
fn app_of(path: &str) -> String {
    if path == GPUS {
        return POWER_PART.into();
    }
    let rel = path.split_once('/').map_or(path, |(_, r)| r);
    for part in rel.split('/') {
        let stem = part.split('.').next().unwrap_or(part);
        match stem {
            "olo" | "tabula" | "" => continue,
            "app_server" | "updates" => return olo_kit::words::tr("Desktop (Preferences)").into(),
            "signatures" => return "Viewer".into(),
            "desktop" => return "Tracker".into(),
            "palette" => return "Palette".into(),
            // (olo-secrets' store, in the part its key is; the Token Pool's
            // sidecar with its vault, in its part.)
            "secrets" => return secrets::SECRETS_KEY.what.into(),
            "pool-later" => return secrets::POOL_KEY.what.into(),
            _ => {}
        }
        if let Some((name, _)) = olo_xdg::apps::our_app(stem) {
            return name.into();
        }
        let mut name = stem.replace(['-', '_'], " ");
        if let Some(first) = name.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        return name;
    }
    "Other".into()
}

/// The directories a backup holds, by their name in it.
pub fn roots() -> Vec<(&'static str, PathBuf)> {
    vec![("config", olo_kit::config_dir()), ("state", olo_kit::state_dir())]
}

/// Where automatic backups go (left out of backups themselves).
fn backups_dir(roots: &[(&'static str, PathBuf)]) -> Option<PathBuf> {
    roots.iter().find(|(n, _)| *n == "state").map(|(_, d)| d.join("backups"))
}

/// A name in a backup that is never backed up nor put back (`LEFT_OUT`).
fn left_out(name: &str) -> bool {
    LEFT_OUT.iter().any(|l| name == *l || name.strip_prefix(l).is_some_and(|rest| rest.starts_with('/')))
}

/// Every regular file under the roots: (name in the backup, path).
fn collect(roots: &[(&'static str, PathBuf)]) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for (name, dir) in roots {
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else { continue };
            for e in entries.flatten() {
                let path = e.path();
                let Ok(t) = e.file_type() else { continue };
                let Ok(rel) = path.strip_prefix(dir) else { continue };
                let named = format!("{name}/{}", rel.to_string_lossy());
                if left_out(&named) {
                    continue;
                }
                if t.is_dir() {
                    stack.push(path);
                    continue;
                }
                let file = e.file_name().to_string_lossy().into_owned();
                // Half-written files (atomic saves in progress).
                if !t.is_file() || file.ends_with(".saving") || file.ends_with(".tmp") || file.ends_with(".partial") {
                    continue;
                }
                out.push((named, path));
            }
        }
    }
    out.sort();
    out
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("random bytes");
    b
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// The key a passphrase makes with `salt`.
fn passphrase_key(passphrase: &str, salt: &[u8], m_kib: u32, passes: u32) -> Result<Zeroizing<[u8; 32]>, String> {
    let params = argon2::Params::new(m_kib, passes, 1, Some(32)).map_err(|e| e.to_string())?;
    let mut key = Zeroizing::new([0u8; 32]);
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params).hash_password_into(passphrase.as_bytes(), salt, key.as_mut()).map_err(|e| e.to_string())?;
    Ok(key)
}

/// `plain` sealed: the header, then each `CHUNK` sealed with its number
/// and whether it's the last (so pieces can't be dropped, moved or cut
/// off the end unnoticed).
fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let prefix = random::<16>();
    let mut out = SEAL_MAGIC.to_vec();
    out.push(SEAL_FORMAT);
    out.extend_from_slice(&prefix);
    let cipher = XChaCha20Poly1305::new(key.into());
    let pieces: Vec<&[u8]> = if plain.is_empty() { vec![&[]] } else { plain.chunks(CHUNK).collect() };
    let n = pieces.len();
    for (i, piece) in pieces.into_iter().enumerate() {
        let (nonce, aad) = piece_nonce(&prefix, i as u64, i + 1 == n);
        out.extend(cipher.encrypt(&XNonce::from(nonce), Payload { msg: piece, aad: &aad }).expect("sealing"));
    }
    out
}

fn piece_nonce(prefix: &[u8; 16], i: u64, last: bool) -> ([u8; 24], [u8; 6]) {
    let mut nonce = [0u8; 24];
    nonce[..16].copy_from_slice(prefix);
    nonce[16..].copy_from_slice(&i.to_be_bytes());
    let mut aad = [0u8; 6];
    aad[..4].copy_from_slice(SEAL_MAGIC);
    aad[4] = SEAL_FORMAT;
    aad[5] = last as u8;
    (nonce, aad)
}

/// `seal` undone; an error if any of it was changed, or the key is
/// another's.
fn unseal(key: &[u8; 32], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
    let damaged = || olo_kit::words::tr("The backup is damaged.").to_string();
    if sealed.len() < 5 + 16 + 16 || &sealed[..4] != SEAL_MAGIC || sealed[4] != SEAL_FORMAT {
        return Err(damaged());
    }
    let prefix: [u8; 16] = sealed[5..21].try_into().map_err(|_| damaged())?;
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut out = Zeroizing::new(Vec::with_capacity(sealed.len()));
    let pieces: Vec<&[u8]> = sealed[21..].chunks(CHUNK + 16).collect();
    let n = pieces.len();
    for (i, piece) in pieces.into_iter().enumerate() {
        let (nonce, aad) = piece_nonce(&prefix, i as u64, i + 1 == n);
        let plain = cipher
            .decrypt(&XNonce::from(nonce), Payload { msg: piece, aad: &aad })
            .map_err(|_| if i == 0 { olo_kit::words::tr("That isn't the backup's password.").to_string() } else { damaged() })?;
        out.extend_from_slice(&plain);
    }
    Ok(out)
}

/// Progress: (bytes done, bytes in all).
pub type Progress<'a> = &'a dyn Fn(u64, u64);

/// Write a backup of `roots` to `dest` (atomically), sealed as `how`
/// says; a sealed one takes the keyring's secrets along. `here` is this
/// computer (`Origin::here`).
pub fn export(roots: &[(&'static str, PathBuf)], dest: &Path, how: &Seal, here: &Here, progress: Progress, cancel: &AtomicBool) -> Result<Manifest, String> {
    export_only(roots, dest, how, here, &Choice::all(), progress, cancel)
}

/// [`export`], of the parts `choice` has.
pub fn export_only(roots: &[(&'static str, PathBuf)], dest: &Path, how: &Seal, here: &Here, choice: &Choice, progress: Progress, cancel: &AtomicBool) -> Result<Manifest, String> {
    let keyring = here.keyring;
    let mut files = Vec::new();
    let mut data = Vec::new();
    // (The pool's pair found and read under its store's lock, taken before
    // the files are looked for: never one file of it as it was before a
    // save that moves rows between them and the other after, nor a sidecar
    // that save made missed; Astra's and Neon's third reviews, 2026-11-29,
    // #17 and #6.)
    let _pool = choice.has(&app_of(POOL_PAIR[0])).then(|| pool_lock(roots)).flatten();
    let collected: Vec<(String, PathBuf)> = collect(roots).into_iter().filter(|(name, _)| choice.has(&app_of(name))).collect();
    for (name, path) in collected {
        // Read now, so the manifest and the archive agree.
        match std::fs::read(&path) {
            Ok(bytes) => {
                let mode = std::fs::metadata(&path).map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777).unwrap_or(0o644);
                files.push(FileEntry { path: name.clone(), size: bytes.len() as u64 });
                data.push((name, Zeroizing::new(bytes), mode));
            }
            // (One of the pool's pair there and unreadable: never a backup
            // that looks like one of the other alone, whose import would
            // take this one away; the undo backup too, Astra's second
            // review, 2026-11-28, #7.)
            Err(e) if POOL_PAIR.contains(&name.as_str()) => return Err(olo_kit::tr!("“{}” couldn't be read: {}", path.display(), e)),
            Err(e) => tracing::info!("backup: skipping {}: {e}", path.display()),
        }
    }
    // The GPUs' tuning, from outside the settings' folders.
    if choice.has(POWER_PART)
        && let Some(bytes) = here.system.tuning()
    {
        files.push(FileEntry { path: GPUS.into(), size: bytes.len() as u64 });
        data.push((GPUS.into(), Zeroizing::new(bytes), 0o644));
    }
    // The key, and the keyring's secrets, if it's sealed.
    let created = jiff::Timestamp::now();
    let (key, sealing) = match how {
        Seal::Open => (None, None),
        Seal::Passphrase(words) => {
            let salt = random::<16>();
            let key = passphrase_key(words, &salt, ARGON_M_KIB, ARGON_PASSES)?;
            (Some(key), Some(Sealing { with: "passphrase".into(), salt: b64().encode(salt), m_kib: ARGON_M_KIB, passes: ARGON_PASSES }))
        }
        Seal::Keyring => {
            let id: String = random::<8>().iter().map(|b| format!("{b:02x}")).collect();
            let key = Zeroizing::new(random::<32>());
            let stamp = olo_kit::when::full(created.as_second(), olo_kit::when::twenty_four_hour());
            keyring.store(&olo_kit::tr!("Olo settings before an import ({})", stamp), &backup_key_attrs(&id), key.as_ref())?;
            (Some(key), Some(Sealing { with: "keyring".into(), salt: id, m_kib: 0, passes: 0 }))
        }
    };
    let mut kept = Vec::new();
    // (No keyring: sealed even so, with no secrets of its in it.)
    if key.is_some() && keyring.available() {
        for k in secrets::KEPT.iter().filter(|k| choice.has(&part_of_secret(k.what))) {
            match keyring.lookup(k.attributes) {
                Ok(Some(value)) => {
                    kept.push((k, Secret { label: k.label.into(), attributes: k.attributes.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), secret: b64().encode(&value) }))
                }
                Ok(None) => {}
                Err(e) => return Err(olo_kit::tr!("The login keyring couldn't be read: {}", e)),
            }
        }
    }
    let mut whats: Vec<String> = Vec::new();
    for (k, _) in &kept {
        if !whats.iter().any(|w| w == k.what) {
            whats.push(k.what.into());
        }
    }
    // The saved Wi-Fi networks, with their passwords: in a backup sealed
    // with a password (one made before an import leaves them: an import
    // only adds networks, so undoing it needs none). No NetworkManager:
    // none.
    let wifi = match how {
        Seal::Passphrase(_) if choice.has(WIFI_PART) => here.networks.saved().ok().map(|(networks, left)| Wifi { networks, left }).filter(|w| !w.networks.is_empty() || !w.left.is_empty()),
        _ => None,
    };
    if wifi.as_ref().is_some_and(|w| !w.networks.is_empty()) {
        whats.push(olo_kit::words::tr("Wi-Fi networks").into());
    }
    let manifest = Manifest { format: FORMAT.into(), version: VERSION, created: created.to_string(), files, from: Some(here.origin.clone()), sealed: sealing, secrets: whats };
    let total = manifest.bytes();
    let partial = dest.with_file_name(format!(".{}.partial", dest.file_name().unwrap_or_default().to_string_lossy()));
    let write = || -> Result<(), String> {
        let file = std::fs::File::create(&partial).map_err(|e| e.to_string())?;
        let enc = zstd::Encoder::new(file, 9).map_err(|e| e.to_string())?;
        let mut tar = tar::Builder::new(enc);
        let json = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
        append(&mut tar, MANIFEST, &json, 0o644)?;
        let mut done = 0;
        let mut each = |tar: &mut dyn FnMut(&str, &[u8], u32) -> Result<(), String>| -> Result<(), String> {
            for (name, bytes, mode) in &data {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled.".into());
                }
                tar(name, bytes, *mode)?;
                done += bytes.len() as u64;
                progress(done, total);
            }
            Ok(())
        };
        match &key {
            None => each(&mut |name, bytes, mode| append(&mut tar, name, bytes, mode))?,
            Some(key) => {
                // The files and the secrets, in a tar of their own, sealed.
                let mut inner = tar::Builder::new(zstd::Encoder::new(Vec::new(), 9).map_err(|e| e.to_string())?);
                each(&mut |name, bytes, mode| append(&mut inner, name, bytes, mode))?;
                let secrets = Zeroizing::new(serde_json::to_vec(&kept.iter().map(|(_, s)| s).collect::<Vec<_>>()).map_err(|e| e.to_string())?);
                append(&mut inner, SECRETS, &secrets, 0o600)?;
                if let Some(w) = &wifi {
                    append(&mut inner, WIFI, &Zeroizing::new(serde_json::to_vec(w).map_err(|e| e.to_string())?), 0o600)?;
                }
                let plain = Zeroizing::new(inner.into_inner().map_err(|e| e.to_string())?.finish().map_err(|e| e.to_string())?);
                append(&mut tar, SEALED, &seal(key, &plain), 0o600)?;
            }
        }
        let enc = tar.into_inner().map_err(|e| e.to_string())?;
        enc.finish().map_err(|e| e.to_string())?.sync_all().map_err(|e| e.to_string())
    };
    match write() {
        Ok(()) => std::fs::rename(&partial, dest).map_err(|e| e.to_string()).map(|()| manifest),
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            if let Some(s) = &manifest.sealed
                && s.with == "keyring"
            {
                let _ = keyring.delete(&backup_key_attrs(&s.salt));
            }
            Err(e)
        }
    }
}

fn append<W: Write>(tar: &mut tar::Builder<W>, name: &str, bytes: &[u8], mode: u32) -> Result<(), String> {
    let mut h = tar::Header::new_gnu();
    h.set_size(bytes.len() as u64);
    h.set_mode(mode);
    h.set_mtime(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    h.set_entry_type(tar::EntryType::Regular);
    tar.append_data(&mut h, name, bytes).map_err(|e| e.to_string())
}

fn open(path: &Path) -> Result<tar::Archive<zstd::Decoder<'static, std::io::BufReader<std::fs::File>>>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let dec = zstd::Decoder::new(file).map_err(|_| olo_kit::words::tr("This isn't an Olo backup.").to_string())?;
    Ok(tar::Archive::new(dec))
}

fn not_backup() -> String {
    olo_kit::words::tr("This isn't an Olo backup.").into()
}

/// What the backup at `path` holds (its manifest, checked).
pub fn inspect(path: &Path) -> Result<Manifest, String> {
    let mut archive = open(path)?;
    let mut entries = archive.entries().map_err(|_| not_backup())?;
    let mut first = entries.next().ok_or_else(not_backup)?.map_err(|_| not_backup())?;
    if first.path().ok().as_deref() != Some(Path::new(MANIFEST)) {
        return Err(not_backup());
    }
    let mut json = String::new();
    first.read_to_string(&mut json).map_err(|_| not_backup())?;
    let manifest: Manifest = serde_json::from_str(&json).map_err(|_| not_backup())?;
    if manifest.format != FORMAT && manifest.format != OLD_FORMAT {
        return Err(not_backup());
    }
    if manifest.version > VERSION || manifest.sealed.as_ref().is_some_and(|s| s.with != "passphrase" && s.with != "keyring") {
        return Err(olo_kit::words::tr("This backup was made by a newer Olo.").into());
    }
    Ok(manifest)
}

/// Where a file named `name` in a backup goes, if it is one of ours.
fn target(roots: &[(&'static str, PathBuf)], name: &Path) -> Option<PathBuf> {
    let mut parts = name.components();
    let Some(Component::Normal(root)) = parts.next() else { return None };
    let (_, dir) = roots.iter().find(|(n, _)| std::ffi::OsStr::new(n) == root)?;
    let rest: PathBuf = parts.clone().collect();
    if rest.as_os_str().is_empty() || !parts.all(|p| matches!(p, Component::Normal(_))) {
        return None;
    }
    Some(dir.join(rest))
}

/// `text` with the paths under `old` (a home folder) under `new`
/// instead: where `old` is a path's start ("/home/ben/x", `file://`
/// ones too) and the whole of a name (not "/home/benjamin", nor
/// "/srv/home/ben"). None if there are none.
fn rehome(text: &str, old: &str, new: &str) -> Option<String> {
    if old.is_empty() || old == new || !text.contains(old) {
        return None;
    }
    let name_char = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(i) = rest.find(old) {
        let before = rest[..i].chars().next_back().or(out.chars().next_back());
        let after = rest[i + old.len()..].chars().next();
        let starts = before.is_none_or(|c| !name_char(c));
        let ends = after.is_none_or(|c| !name_char(c));
        out.push_str(&rest[..i]);
        if starts && ends {
            out.push_str(new);
            changed = true;
        } else {
            out.push_str(old);
        }
        rest = &rest[i + old.len()..];
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// app_server's settings (`app_server.json`) from another computer,
/// without what was its own: displays known by their connector, not
/// their monitor (`is_connector_key`: on another computer the port means
/// another display, its built-in panel say), as the main display, with
/// their own settings or windowing modes. Edited as JSON, so what a newer
/// Olo saved comes along untouched. None if it changes nothing.
fn without_connectors(json: &[u8]) -> Option<Vec<u8>> {
    use olo_protocol::is_connector_key;
    let mut v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let mut changed = false;
    if let Some(display) = v.get_mut("display").and_then(|d| d.as_object_mut()) {
        if display.get("main").and_then(|m| m.as_str()).is_some_and(is_connector_key) {
            display.insert("main".into(), serde_json::Value::Null);
            changed = true;
        }
        if let Some(outputs) = display.get_mut("outputs").and_then(|o| o.as_object_mut()) {
            let before = outputs.len();
            outputs.retain(|k, _| !is_connector_key(k));
            changed |= outputs.len() != before;
        }
    }
    if let Some(modes) = v.pointer_mut("/tiling/modes").and_then(|m| m.as_array_mut()) {
        let before = modes.len();
        modes.retain(|m| !m.get("display").and_then(|d| d.as_str()).is_some_and(is_connector_key));
        changed |= modes.len() != before;
    }
    changed.then(|| serde_json::to_vec_pretty(&v).ok()).flatten()
}

/// Deskbar's widgets from another computer, on this one: one measuring a
/// GPU, disk, network interface, temperature sensor or volume this one
/// hasn't measures its default instead (the GPU it started on, every
/// disk, every interface, the processor's, the startup volume), each
/// said. None: nothing to change.
fn widgets_here(json: &[u8], here: &meters::Sources) -> Option<(Vec<u8>, Vec<String>)> {
    let mut v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let widgets = v.pointer_mut("/deskbar/widgets")?.as_array_mut()?;
    let mut said = Vec::new();
    for w in widgets.iter_mut() {
        let Some(m) = w.get_mut("measure").and_then(|m| m.as_object_mut()) else { continue };
        let (field, there, default, kind, instead): (&str, &[(String, String)], serde_json::Value, &str, &str) = match m.get("kind").and_then(|k| k.as_str()) {
            Some("gpu") => ("pci", &here.gpus, serde_json::Value::Null, "GPU", "the GPU it started on"),
            Some("disk") => ("device", &here.disks, serde_json::Value::Null, "disk", "every disk"),
            Some("network") => ("interface", &here.interfaces, serde_json::Value::Null, "network", "every interface"),
            Some("temperature") => ("sensor", &here.sensors, serde_json::Value::Null, "temperature", "the processor's"),
            Some("space") => ("mount", &here.volumes, "/".into(), "disk space", "the startup volume's"),
            _ => continue,
        };
        let Some(name) = m.get(field).and_then(|f| f.as_str()).map(str::to_owned) else { continue };
        if name == "/" || there.iter().any(|(id, _)| *id == name) {
            continue;
        }
        m.insert(field.into(), default);
        said.push(olo_kit::tr!("Deskbar: a {} widget measured “{}”, which this computer hasn't; it measures {} instead.", kind, name, instead));
    }
    if said.is_empty() {
        return None;
    }
    Some((serde_json::to_vec_pretty(&v).ok()?, said))
}

/// What an import did.
#[derive(Debug)]
pub struct Imported {
    pub manifest: Manifest,
    pub files: usize,
    /// The secrets put in the keyring.
    pub secrets: usize,
    /// The settings as they were, saved first.
    pub before: Option<PathBuf>,
    /// app_server's settings from the backup, to hand to it (it keeps its
    /// own copy and would write the old one back).
    pub settings: Option<Settings>,
    /// What didn't come along, or came differently, and why.
    pub notes: Vec<String>,
}

/// The backup's files (name, mode, bytes) and secrets, opened: sealed
/// ones with `passphrase` (or the keyring's key, for those sealed so).
fn contents(src: &Path, manifest: &Manifest, passphrase: Option<&str>, keyring: &dyn Keyring, mut each: impl FnMut(&Path, u32, Zeroizing<Vec<u8>>) -> Result<(), String>) -> Result<Sealed, String> {
    let mut archive = open(src)?;
    let mut sealed = None;
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let name = entry.path().map_err(|e| e.to_string())?.into_owned();
        if name == Path::new(MANIFEST) || entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
        let mut bytes = Zeroizing::new(Vec::new());
        entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        match &manifest.sealed {
            Some(_) if name == Path::new(SEALED) => sealed = Some(bytes),
            Some(_) => {}
            None => each(&name, mode, bytes)?,
        }
    }
    let Some(how) = &manifest.sealed else { return Ok(Sealed::default()) };
    let sealed = sealed.ok_or_else(|| olo_kit::words::tr("The backup is damaged.").to_string())?;
    let key = match how.with.as_str() {
        "passphrase" => {
            let words = passphrase.ok_or_else(|| olo_kit::words::tr("The backup's password is needed to open it.").to_string())?;
            let salt = b64().decode(&how.salt).map_err(|_| olo_kit::words::tr("The backup is damaged.").to_string())?;
            passphrase_key(words, &salt, how.m_kib, how.passes)?
        }
        _ => {
            let bytes =
                keyring.lookup(&backup_key_attrs(&how.salt))?.ok_or_else(|| olo_kit::words::tr("Its key isn't in this login keyring: it opens only on the computer that made it.").to_string())?;
            Zeroizing::new(bytes.as_slice().try_into().map_err(|_| olo_kit::words::tr("Its key is damaged.").to_string())?)
        }
    };
    let plain = unseal(&key, &sealed)?;
    let mut inner = tar::Archive::new(zstd::Decoder::new(plain.as_slice()).map_err(|_| olo_kit::words::tr("The backup is damaged.").to_string())?);
    let mut kept = Sealed::default();
    for entry in inner.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let name = entry.path().map_err(|e| e.to_string())?.into_owned();
        let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
        let mut bytes = Zeroizing::new(Vec::new());
        entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if name == Path::new(SECRETS) {
            kept.secrets = serde_json::from_slice(&bytes).map_err(|_| olo_kit::words::tr("The backup is damaged.").to_string())?;
        } else if name == Path::new(WIFI) {
            kept.wifi = Some(serde_json::from_slice(&bytes).map_err(|_| olo_kit::words::tr("The backup is damaged.").to_string())?);
        } else if entry.header().entry_type() == tar::EntryType::Regular {
            each(&name, mode, bytes)?;
        }
    }
    Ok(kept)
}

/// [`import_only`] of everything (the tests'; the panel and `--import`
/// choose).
pub(crate) fn restore_tuning(tuning: &olo_system::gpu_tuning::Tuning) -> Result<String, String> {
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = std::path::PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
    let tune = exe.with_file_name("olo-gpu-tune");
    let json = serde_json::to_string(tuning).map_err(|e| e.to_string())?;
    // (Polkit asks for the password with Olo's agent: there's no way
    // across to root in process. In tests, as this user: nothing changes.)
    let mut cmd = if olo_system::env::at_the_computer() {
        let mut c = Command::new("pkexec");
        c.arg("--disable-internal-agent").arg(&tune);
        c
    } else {
        return Err(olo_kit::words::tr("GPUs are tuned only in the person's own session (polkit asks there).").into());
    };
    let mut child = cmd.arg("set").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("{}: {e}", tune.display()))?;
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(json.as_bytes());
    }
    let errors: Vec<String> = child.stdout.take().map(|o| BufReader::new(o).lines().map_while(Result::ok).filter_map(|l| l.strip_prefix("error: ").map(str::to_owned)).collect()).unwrap_or_default();
    let status = child.wait().map_err(|e| e.to_string())?;
    match status.code() {
        Some(0) => Ok(olo_kit::words::tr("Applied: kept for this computer, and set again at every start.").into()),
        // pkexec: the password dialog dismissed, or not allowed.
        Some(126) | Some(127) => Err(olo_kit::words::tr("Not applied: an administrator's password is needed.").into()),
        _ if !errors.is_empty() => Err(olo_kit::tr!("Not all of it applied: {}.", errors.join("; "))),
        _ => Err(olo_kit::words::tr("Not applied.").into()),
    }
}

#[cfg(test)]
pub fn import(roots: &[(&'static str, PathBuf)], src: &Path, passphrase: Option<&str>, here: &Here, progress: Progress, cancel: &AtomicBool) -> Result<Imported, String> {
    import_only(roots, src, passphrase, here, &Choice::all(), progress, cancel)
}

/// Replace the files under `roots` with the backup's parts that
/// `choice` has, and the keyring's secrets with theirs, saving what is
/// there first (all of it); the other parts stay as they are here.
/// `here` is this computer: one made elsewhere is moved in (`rehome`,
/// `Carry`).
pub fn import_only(roots: &[(&'static str, PathBuf)], src: &Path, passphrase: Option<&str>, here: &Here, choice: &Choice, progress: Progress, cancel: &AtomicBool) -> Result<Imported, String> {
    let keyring = here.keyring;
    let manifest = inspect(src)?;
    let elsewhere = manifest.from_elsewhere(&here.origin);
    let old_home = manifest.from.as_ref().map(|f| f.home.clone()).filter(|h| !h.is_empty() && *h != here.origin.home);
    // Opened first, so a wrong password replaces nothing.
    let mut files: Vec<(PathBuf, u32, Zeroizing<Vec<u8>>)> = Vec::new();
    let Sealed { secrets: mut kept, wifi } = contents(src, &manifest, passphrase, keyring, |name, mode, bytes| {
        // (By its name as the file it's written to is found: `normal`.)
        let Some(name) = normal(name) else {
            tracing::info!("backup: ignoring {}", name.display());
            return Ok(());
        };
        if choice.has(&app_of(&name)) {
            files.push((PathBuf::from(name), mode, bytes));
        }
        Ok(())
    })?;
    kept.retain(|s| choice.has(&part_of_secret(s.kept().map_or(s.label.as_str(), |k| k.what))));
    let wifi = wifi.filter(|_| choice.has(WIFI_PART));
    let mut notes = Vec::new();
    // No keyring here to keep them in: as if the backup had none (and so
    // the vaults they open stay as they are, on another computer).
    if !kept.is_empty() && !keyring.available() {
        kept.clear();
        notes.push(olo_kit::words::tr("Passwords and sign-ins: there's no login keyring here to keep them in, so they didn't come along.").to_string());
    }
    // What is there, so this can be undone: sealed with a key in the
    // keyring, secrets and all; open, without them, if there is no
    // keyring (and then no secret is replaced).
    let before = match backups_dir(roots) {
        Some(dir) if !collect(roots).is_empty() || !kept.is_empty() => {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let stamp = jiff::Zoned::now().strftime("%Y-%m-%d %H.%M.%S").to_string();
            let path = dir.join(olo_kit::tr!("Before import {}.{}", stamp, EXTENSION));
            let sealed = export(roots, &path, &Seal::Keyring, here, &|_, _| {}, cancel).map(|_| true);
            match sealed {
                Ok(s) => Some((path, s)),
                Err(e) if !cancel.load(Ordering::Relaxed) => {
                    tracing::info!("backup: the settings before couldn't be sealed ({e}); saved open, without the keyring's secrets");
                    export(roots, &path, &Seal::Open, here, &|_, _| {}, cancel)?;
                    Some((path, false))
                }
                Err(e) => return Err(e),
            }
        }
        _ => None,
    };
    if let Some(dir) = backups_dir(roots) {
        prune(&dir, keyring);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled.".into());
    }
    // The vaults that come only with their keys: on another computer, a
    // backup without one leaves this computer's vault as it is.
    let has_secret = |k: &secrets::Kept| kept.iter().any(|s| s.kept() == Some(*k));
    // (A backup that names no computer, one from before they did, may be
    // another's: the pool's pair comes only with its key then too; Astra's
    // second review, 2026-11-28, #8: taken for this computer's, it took
    // this one's sidecar away with no key to open the vault it brought.)
    let unknown = manifest.from.is_none();
    let mut skip: Vec<&str> = VAULTS.iter().filter(|(_, k)| (elsewhere || (unknown && *k == secrets::POOL_KEY)) && !has_secret(k)).map(|(f, _)| *f).collect();
    let mut left: Vec<&str> = Vec::new();
    for (_, k) in VAULTS.iter().filter(|(f, _)| skip.contains(f) && files.iter().any(|(n, ..)| n == Path::new(f))) {
        if !left.contains(&k.what) {
            left.push(k.what);
            notes.push(olo_kit::tr!("{}: left as it is here. The backup holds no key to open what it has of it (one exported without passwords and sign-ins holds none).", k.what));
        }
    }
    let [pool_vault, sidecar] = POOL_PAIR;
    let has = |f: &str| files.iter().any(|(n, ..)| n == Path::new(f));
    let saved_before = before.as_ref().is_some_and(|(_, sealed)| *sealed);
    // The Token Pool's pair, with its key, put back as one before anything
    // else (Astra's second review, 2026-11-28, #6): its key in the keyring
    // first, or found the same there, else the pair left as it is here; the
    // pair under the pool's store lock, each file whole, both put back as
    // they were should either fail (and the key with them); the one the
    // backup hasn't taken away (from before there was a sidecar, or one
    // with only the sidecar: whichever is left here would come back beside
    // the backup's, or fail to open with its key: Astra's review, #1, and
    // the second, #5; Neon's, #10), all of it saved first, `before`; and a
    // pool running now told to open them again (#17).
    let (mut pool_written, mut written) = (0usize, 0usize);
    let pool_files: Vec<&str> = POOL_PAIR.into_iter().filter(|f| has(f) && !skip.contains(f)).collect();
    if !pool_files.is_empty() {
        let lock = pool_lock(roots);
        let key = kept.iter().find(|s| s.kept() == Some(secrets::POOL_KEY));
        let mut key_before: Option<KeyBefore> = None;
        let installed = match key {
            None => Ok(()),
            Some(_) if elsewhere && secrets::POOL_KEY.carry == Carry::SameComputer => Err(String::new()),
            Some(s) => {
                let value = Zeroizing::new(b64().decode(&s.secret).map_err(|_| olo_kit::words::tr("The backup is damaged.").to_string())?);
                let attrs = s.attrs();
                match keyring.lookup(&attrs)? {
                    Some(now) if now == value.as_slice() => Ok(()),
                    Some(_) if !saved_before => Err(olo_kit::words::tr("this computer's key couldn't be saved first").to_string()),
                    now => {
                        let owned: Vec<(String, String)> = attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
                        key_before = Some((s.label.clone(), owned, now));
                        keyring.store(&s.label, &attrs, &value)
                    }
                }
            }
        };
        match installed {
            Err(why) => {
                skip.extend(POOL_PAIR);
                notes.push(if why.is_empty() {
                    olo_kit::words::tr("Token Pool: left as it is here.").to_string()
                } else {
                    olo_kit::tr!("Token Pool: left as it is here, as its key couldn't be put in the login keyring ({}).", why)
                });
            }
            Ok(()) => {
                let dest = |f: &str| target(roots, Path::new(f));
                let was: Vec<(PathBuf, Option<Vec<u8>>)> = POOL_PAIR
                    .iter()
                    .filter_map(|f| dest(f))
                    .map(|d| {
                        let old = std::fs::read(&d).ok();
                        (d, old)
                    })
                    .collect();
                // (From elsewhere, its accounts paused as the pool next
                // opens them: said before they're there, #9. Each marker this
                // import made is known, so a rollback takes away those alone;
                // one that can't be written fails the restore through the
                // rollback, the key put back with it: Astra's and Neon's
                // third reviews, 2026-11-29, #15 and #6.)
                let mut failed = None;
                let mut made: Vec<PathBuf> = Vec::new();
                if elsewhere && key.is_some() {
                    for (marker, file) in [(ARRIVED, pool_vault), (LATER_ARRIVED, sidecar)] {
                        if has(file)
                            && let Some(m) = dest(marker)
                        {
                            let there = m.exists();
                            match write_atomic(&m, b"{}\n", 0o600) {
                                Ok(()) if !there => made.push(m),
                                Ok(()) => {}
                                Err(e) => {
                                    failed = Some(olo_kit::tr!("Token Pool: “{}” couldn't be written: {}", m.display(), e));
                                    break;
                                }
                            }
                        }
                    }
                }
                let pair = files.iter().filter(|(n, ..)| pool_files.iter().any(|f| n == Path::new(f)));
                for (name, mode, bytes) in pair.take_while(|_| failed.is_none()).collect::<Vec<_>>() {
                    let Some(d) = target(roots, name) else { continue };
                    if let Err(e) = write_atomic(&d, bytes, *mode) {
                        failed = Some(olo_kit::tr!("“{}” couldn't be written: {}", d.display(), e));
                        break;
                    }
                    pool_written += 1;
                }
                // (Whichever of the pair the backup hasn't, gone.)
                if failed.is_none() {
                    for f in POOL_PAIR.iter().filter(|f| !has(f)) {
                        if let Some(d) = dest(f)
                            && let Err(e) = std::fs::remove_file(&d)
                            && e.kind() != std::io::ErrorKind::NotFound
                        {
                            failed = Some(olo_kit::tr!("Token Pool: “{}” couldn't be taken away: {}", d.display(), e));
                        }
                    }
                }
                if let Some(e) = failed {
                    // (Both as they were, and the key.)
                    for (d, old) in &was {
                        let _ = match old {
                            Some(b) => write_atomic(d, b, 0o600),
                            None => std::fs::remove_file(d),
                        };
                    }
                    if let Some((label, attrs, old)) = key_before {
                        let attrs: Vec<(&str, &str)> = attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                        let _ = match old {
                            Some(old) => keyring.store(&label, &attrs, &old),
                            None => keyring.delete(&attrs),
                        };
                    }
                    for m in made {
                        let _ = std::fs::remove_file(m);
                    }
                    return Err(e);
                }
                if let Some(m) = dest(RESTORED) {
                    let _ = write_atomic(&m, b"{}\n", 0o600);
                }
            }
        }
        drop(lock);
        written += pool_written;
    }
    // From here on it runs to the end: each file is replaced whole.
    let total: u64 = files.iter().map(|(_, _, b)| b.len() as u64).sum();
    let (mut done, mut settings): (u64, Option<Settings>) = (0, None);
    let mut gpus = None;
    for (name, mode, bytes) in files {
        let shown = name.to_string_lossy();
        // (The pool's pair is put back above, as one with its key.)
        if left_out(&shown) || skip.contains(&shown.as_ref()) || POOL_PAIR.contains(&shown.as_ref()) {
            continue;
        }
        // (Put back as root, once the files are: below.)
        if name == Path::new(GPUS) {
            gpus = Some(bytes);
            continue;
        }
        let Some(dest) = target(roots, &name) else {
            tracing::info!("backup: ignoring {}", name.display());
            continue;
        };
        // Paths under the old home folder, under this one's.
        let moved = old_home.as_deref().and_then(|old| rehome(std::str::from_utf8(&bytes).ok()?, old, &here.origin.home)).map(|t| Zeroizing::new(t.into_bytes()));
        let mut bytes = moved.unwrap_or(bytes);
        if name == Path::new("config/app_server.json") {
            if elsewhere && let Some(own) = without_connectors(&bytes) {
                bytes = Zeroizing::new(own);
            }
            if elsewhere && let Some((own, said)) = widgets_here(&bytes, &meters::sources()) {
                bytes = Zeroizing::new(own);
                notes.extend(said);
            }
            settings = serde_json::from_slice(&bytes).ok();
        }
        write_atomic(&dest, &bytes, mode).map_err(|e| olo_kit::tr!("“{}” couldn't be written: {}", dest.display(), e))?;
        written += 1;
        done += bytes.len() as u64;
        progress(done, total);
    }
    // The keyring's secrets: each replaced, unless it is a sign-in of the
    // other computer's own, or the one here couldn't be saved first. (The
    // pool's key went with its pair, above.)
    let mut stored = usize::from(pool_written > 0 && kept.iter().any(|s| s.kept() == Some(secrets::POOL_KEY)));
    for s in kept.iter().filter(|s| s.kept() != Some(secrets::POOL_KEY)) {
        let kept_as = s.kept();
        let what = kept_as.map_or("A secret", |k| k.what);
        if elsewhere && kept_as.is_none_or(|k| k.carry == Carry::SameComputer) {
            notes.push(olo_kit::tr!("{}: sign in again on this computer (each computer signs in as itself).", what));
            continue;
        }
        let value = Zeroizing::new(b64().decode(&s.secret).map_err(|_| olo_kit::words::tr("The backup is damaged.").to_string())?);
        let attrs = s.attrs();
        let now = keyring.lookup(&attrs)?;
        if now.as_deref() == Some(value.as_slice()) {
            stored += 1;
            continue;
        }
        if now.is_some() && !saved_before {
            notes.push(olo_kit::tr!("{}: left as it is here, as this computer's couldn't be saved first.", what));
            continue;
        }
        match keyring.store(&s.label, &attrs, &value) {
            Ok(()) => stored += 1,
            Err(e) => notes.push(olo_kit::tr!("{}: the login keyring didn't take it ({}). Import the backup again once it does.", what, e)),
        }
    }
    // The saved Wi-Fi networks this computer hasn't saved (one it has
    // keeps its own settings).
    if let Some(w) = &wifi {
        let mut added = Vec::new();
        for n in &w.networks {
            match here.networks.has(&n.ssid) {
                Ok(true) => {}
                Ok(false) => match here.networks.add(n) {
                    Ok(()) => added.push(n.name()),
                    Err(e) => notes.push(olo_kit::tr!("Wi-Fi: “{}” couldn't be saved here ({}).", n.name(), e)),
                },
                Err(_) => {
                    notes.push(olo_kit::words::tr("Wi-Fi: there's no NetworkManager here to save the networks in.").into());
                    break;
                }
            }
        }
        if !added.is_empty() {
            notes.push(olo_kit::tr!("Wi-Fi: {} saved here, {}.", if added.len() == 1 { "a network".to_string() } else { format!("{} networks", added.len()) }, list(&added)));
        }
        if !w.left.is_empty() {
            let (what, them) = if w.left.len() == 1 { ("an enterprise network", "it") } else { ("enterprise networks", "them") };
            notes.push(olo_kit::tr!("Wi-Fi: {} didn't come along ({}, set up with the other computer's certificates): join {} again here.", list(&w.left), what, them));
        }
    }
    // The GPUs' tuning, kept as Preferences ▸ Power keeps it: as root,
    // polkit asking first, only if it changes anything. From another
    // computer, only what each power mode puts them on: each GPU's own
    // clocks are this one's.
    if let Some(bytes) = gpus {
        let now: Tuning = here.system.tuning().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        match serde_json::from_slice::<Tuning>(&bytes) {
            Ok(theirs) => {
                // (The driver's limits are this computer's, noted as it's set.)
                let wanted = if elsewhere { Tuning { plan: theirs.plan, ..now.clone() } } else { Tuning { driver: now.driver.clone(), ..theirs } };
                if wanted != now {
                    match here.system.set_tuning(&wanted) {
                        Ok(()) if elsewhere => {
                            notes.push(olo_kit::words::tr("Power: what each power mode puts the processors and GPUs on came along; each GPU's own clocks are this computer's.").into())
                        }
                        Ok(()) => {}
                        Err(e) => notes.push(olo_kit::tr!("Power: the GPUs' tuning is as it was here. {} Preferences ▸ Power sets it.", e)),
                    }
                }
            }
            Err(_) => notes.push(olo_kit::words::tr("Power: the backup's GPU tuning couldn't be read, so it's as it was here.").into()),
        }
    }
    if elsewhere {
        // (Said of the pool's files actually put back, never of others
        // written: #6.)
        if pool_written > 0 && has_secret(&secrets::POOL_KEY) {
            notes.push(olo_kit::words::tr("Token Pool: its accounts came in paused. Turn them on here once the other computer's pool no longer uses them: each sign-in renews itself, and two computers renewing one sign each other out.").into());
        }
        notes.push(if wifi.is_some() {
            olo_kit::words::tr("Bluetooth devices and Touch ID fingerprints belong to each computer: pair and enrol them again here.").into()
        } else {
            olo_kit::words::tr("Bluetooth devices, Wi-Fi networks and Touch ID fingerprints belong to each computer: pair, join and enrol them again here.").into()
        });
        if settings.as_ref().is_some_and(|s| s.keyboard.profile.platform == olo_protocol::shortcuts::Platform::Mac) {
            notes.push(
                olo_kit::words::tr("Keyboard: the Mac profile came along, ⌘ on the Super key (the Windows key on most PC keyboards). Preferences ▸ Keyboard picks another for this keyboard.").into(),
            );
        }
    }
    Ok(Imported { manifest, files: written, secrets: stored, before: before.map(|(p, _)| p), settings, notes })
}

/// A, B and C (unquoted).
fn list_plain(names: &[String]) -> String {
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// "A, B and C".
fn list(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("“{n}”")).collect();
    match quoted.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn write_atomic(dest: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = dest.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.partial", dest.file_name().unwrap_or_default().to_string_lossy()));
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(mode).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    std::fs::rename(&tmp, dest)
}

/// Keep only the newest automatic backups (and the keys of those gone).
fn prune(dir: &Path, keyring: &dyn Keyring) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut all: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(EXTENSION) || e.file_name().to_string_lossy().ends_with(OLD_EXTENSION))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    all.sort();
    let extra = all.len().saturating_sub(KEEP);
    for (_, p) in all.into_iter().take(extra) {
        if let Ok(Some(s)) = inspect(&p).map(|m| m.sealed)
            && s.with == "keyring"
        {
            let _ = keyring.delete(&backup_key_attrs(&s.salt));
        }
        let _ = std::fs::remove_file(p);
    }
}

/// A size as people read it.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        b if b < 1000 => format!("{b} bytes"),
        b if b < 1_000_000 => format!("{:.1} KB", b as f64 / 1e3),
        b => format!("{:.1} MB", b as f64 / 1e6),
    }
}

// ---- The panel ----

/// What the worker reports.
enum Report {
    Progress(u64, u64),
    Exported(PathBuf, Result<Manifest, String>),
    Inspected(PathBuf, Result<Manifest, String>),
    Imported(Result<Box<Imported>, String>),
}

enum Phase {
    Idle,
    Working {
        /// An export (its box shows the progress), else an import.
        export: bool,
        done: u64,
        total: u64,
        cancel: Arc<AtomicBool>,
        cancellable: bool,
    },
}

/// How many rows the Import box's list shows.
const WELL_ROWS: f32 = 7.0;
/// How many rows the Export box's list of what goes in shows.
const PARTS_ROWS: f32 = 5.0;
/// A part's row: a check box and room to the next (`TIGHT`; a list
/// row apart, check boxes crowd).
const PART_ROW: f32 = m::MARK_ROW + m::TIGHT;

/// This computer's parts, as an export holds them (`parts_here`).
type Parts = Vec<(String, usize, u64)>;

pub struct State {
    phase: Phase,
    rx: Option<Receiver<Report>>,
    /// The backup chosen to import, and what it holds.
    chosen: Option<(PathBuf, Manifest)>,
    /// How the last export went.
    exported: Option<(bool, String)>,
    /// How the last import (or reading a backup) went, and what it left
    /// behind or did differently.
    imported: Option<(bool, String)>,
    notes: Vec<String>,
    /// The settings as they were before the last import.
    before: Option<PathBuf>,
    /// Passwords and sign-ins go in the export, sealed with the password
    /// typed twice.
    sealed: bool,
    password: Child<TextField>,
    again: Child<TextField>,
    /// A sealed backup's password, to import it.
    unlock: Child<TextField>,
    proxy: olo_kit::Proxy,
    scroll: ScrollHandle,
    /// What an export holds, part by part (read on a thread as the panel
    /// opens, and after each export and import), and those left out.
    parts: Option<Parts>,
    parts_rx: Option<Receiver<Parts>>,
    export_choice: Choice,
    export_scroll: ScrollHandle,
    /// The parts of the backup chosen that come back.
    import_choice: Choice,
}

/// A backup opened from Tracker, for the panel to show (`open_later`):
/// its window may be made after it's asked.
static OPENED: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Show what `path` holds, ready to import, in the Backup panel: the one
/// open now (`take_opened`), or the next made.
pub fn open_later(path: PathBuf) {
    *OPENED.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
}

impl State {
    /// The backup opened from Tracker, if one waits: read it now.
    pub fn take_opened(&mut self) {
        if let Some(path) = OPENED.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.inspect(path);
        }
    }

    pub fn new(cx: &mut Cx<PanelView>) -> State {
        let field = |cx: &mut Cx<PanelView>| {
            let f = crate::form::text_field(cx, |f| f.password(true));
            // (The buttons it enables, redrawn as it's typed in.)
            cx.subscribe(&f, |_, _: &olo_kit::widgets::TextFieldEvent, cx| cx.notify());
            f
        };
        let mut st = State {
            phase: Phase::Idle,
            rx: None,
            chosen: None,
            exported: None,
            imported: None,
            notes: Vec::new(),
            before: None,
            sealed: true,
            password: field(cx),
            again: field(cx),
            unlock: field(cx),
            proxy: olo_kit::proxy(),
            scroll: ScrollHandle::new(),
            parts: None,
            parts_rx: None,
            export_choice: Choice::all(),
            export_scroll: ScrollHandle::new(),
            import_choice: Choice::all(),
        };
        st.read_parts();
        st.take_opened();
        st
    }

    /// This computer's parts, read again on a thread (it walks the
    /// settings' folders).
    fn read_parts(&mut self) {
        let (tx, rx) = channel();
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("backup parts".into()).spawn(move || {
            let _ = tx.send(parts_here(&roots(), &Root));
            proxy.send(Msg::Redraw);
        });
        if spawned.is_ok() {
            self.parts_rx = Some(rx);
        }
    }

    /// An export of what's chosen holds something.
    fn export_has_some(&self) -> bool {
        self.parts.as_ref().is_some_and(|parts| parts.iter().any(|(p, files, _)| self.export_choice.has(p) && (*files > 0 || self.sealed)))
    }

    fn work(&mut self, export: bool, cancellable: bool, job: impl FnOnce(&dyn Fn(Report), &AtomicBool) + Send + 'static) {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let proxy = self.proxy.clone();
        std::thread::Builder::new()
            .name("backup".into())
            .spawn(move || {
                // Progress drawn at most twenty times a second.
                let last = std::cell::Cell::new(None::<std::time::Instant>);
                let send = move |r: Report| {
                    let progress = matches!(r, Report::Progress(..));
                    let _ = tx.send(r);
                    if !progress || last.get().is_none_or(|t| t.elapsed() > Duration::from_millis(50)) {
                        last.set(Some(std::time::Instant::now()));
                        proxy.send(Msg::Redraw);
                    }
                };
                job(&send, &flag);
            })
            .expect("thread");
        self.rx = Some(rx);
        if export {
            self.exported = None;
        } else {
            self.imported = None;
            self.notes.clear();
            self.before = None;
        }
        self.phase = Phase::Working { export, done: 0, total: 0, cancel, cancellable };
    }

    /// The file panel chose where to export to.
    pub fn export_to(&mut self, dest: PathBuf, cx: &mut Cx<PanelView>) {
        let how = if self.sealed { Seal::Passphrase(Zeroizing::new(self.password.read(cx).text().to_owned())) } else { Seal::Open };
        for f in [&self.password, &self.again] {
            f.update(cx, |f, cx| f.set_text("", cx));
        }
        let choice = self.export_choice.clone();
        self.work(true, true, move |send, cancel| {
            let r = export_only(&roots(), &dest, &how, &Here::this(), &choice, &|d, t| send(Report::Progress(d, t)), cancel);
            send(Report::Exported(dest, r));
        });
    }

    /// A backup chosen to import (the file panel, or opened from
    /// Tracker): read what it holds.
    pub fn inspect(&mut self, src: PathBuf) {
        if matches!(self.phase, Phase::Working { .. }) {
            return;
        }
        self.chosen = None;
        self.work(false, false, move |send, _| {
            let r = inspect(&src);
            send(Report::Inspected(src, r));
        });
    }

    fn import(&mut self, cx: &mut Cx<PanelView>) {
        let Some((src, _)) = self.chosen.clone() else { return };
        let words = Zeroizing::new(self.unlock.read(cx).text().to_owned());
        self.unlock.update(cx, |f, cx| f.set_text("", cx));
        let choice = self.import_choice.clone();
        self.work(false, true, move |send, cancel| {
            let words = Some(words.as_str()).filter(|w| !w.is_empty());
            let r = import_only(&roots(), &src, words, &Here::this(), &choice, &|d, t| send(Report::Progress(d, t)), cancel);
            send(Report::Imported(r.map(Box::new)));
        });
    }

    /// Take in what the worker reported; app_server's settings from an
    /// import, when there were some.
    fn poll(&mut self) -> Option<Settings> {
        let mut settings = None;
        if let Some(parts) = self.parts_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.parts = Some(parts);
            self.parts_rx = None;
        }
        while let Some(r) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match r {
                Report::Progress(d, t) => {
                    if let Phase::Working { done, total, .. } = &mut self.phase {
                        (*done, *total) = (d, t);
                    }
                }
                Report::Exported(dest, r) => {
                    self.phase = Phase::Idle;
                    self.read_parts();
                    self.exported = Some(match r {
                        Ok(m) if m.sealed.is_some() => (true, format!("Saved “{}”, sealed.", name_of(&dest))),
                        Ok(_) => (true, format!("Saved “{}”.", name_of(&dest))),
                        Err(e) => (false, olo_kit::tr!("Not saved: {}", e)),
                    });
                }
                Report::Inspected(src, r) => {
                    self.phase = Phase::Idle;
                    match r {
                        Ok(m) => {
                            // (Everything it holds, until some is left out.)
                            self.import_choice = Choice::all();
                            self.chosen = Some((src, m));
                        }
                        Err(e) => self.imported = Some((false, olo_kit::tr!("“{}” can't be imported. {}", name_of(&src), e))),
                    }
                }
                Report::Imported(r) => {
                    self.phase = Phase::Idle;
                    self.read_parts();
                    match r {
                        Ok(i) => {
                            settings = i.settings;
                            self.chosen = None;
                            self.before = i.before.clone();
                            self.notes = i.notes.clone();
                            let undo = match &i.before {
                                Some(p) => format!(" {}", olo_kit::tr!("Your settings as they were are in “{}”.", name_of(p))),
                                None => String::new(),
                            };
                            let secrets = if i.secrets > 0 { format!(" and {} {}", i.secrets, if i.secrets == 1 { "password or sign-in" } else { "passwords and sign-ins" }) } else { String::new() };
                            // (Which parts, when some were left out.)
                            let parts: Vec<String> = i.manifest.parts().into_iter().map(|p| p.0).collect();
                            let chosen: Vec<String> = parts.iter().filter(|p| self.import_choice.has(p)).cloned().collect();
                            let of = if chosen.len() < parts.len() { format!(" of {}", list_plain(&chosen)) } else { String::new() };
                            let files = if i.files == 1 { "1 file".to_string() } else { format!("{} files", i.files) };
                            self.imported = Some((true, olo_kit::tr!("Imported {}{}{}. Apps that are open take some settings when they next start.{}", files, of, secrets, undo)));
                        }
                        // (Still chosen: a wrong password can be typed again.)
                        Err(e) => self.imported = Some((false, olo_kit::tr!("Not imported: {}", e))),
                    }
                }
            }
        }
        settings
    }
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::Backup(st) => Some(st),
        _ => None,
    }
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The name an export is offered under.
pub fn suggested_name() -> String {
    format!("Olo Settings {}.{}", jiff::Zoned::now().strftime("%Y-%m-%d"), EXTENSION)
}

/// A file panel for the backup (to export to, or to import), its answer
/// to this panel's window.
fn ask(ui: &Ui, export: bool) -> impl Fn(&ClickEvent, &mut WindowCx) + 'static {
    // (The panel answers on a looper of its own.)
    let view = ui.cx.doer();
    move |_, _| {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let (title, panel) =
            if export { ("Export Settings", FilePanel::save(home, suggested_name()).types(&[EXTENSION])) } else { ("Import Settings", FilePanel::open(home).types(&[EXTENSION, OLD_EXTENSION])) };
        let view = view.clone();
        file_panel::show(title, panel, move |a| {
            let PanelResult::Chosen(path) = a.result else { return };
            view.run(move |v, cx| {
                if let Some(st) = state_of(v) {
                    if export {
                        st.export_to(path, cx);
                    } else {
                        st.inspect(path);
                    }
                }
                cx.notify();
            });
        });
    }
}

/// A line of text cut short to fit (an ellipsis), in `color`: the kit's
/// own, so an agent reads it as it reads any label. (Drawn on a bare
/// canvas, "The two passwords aren’t the same." and "Saved …, sealed."
/// were in no tree: an agent saw Export… greyed with no reason, and
/// couldn't tell an export had gone through. QA 007.)
fn line(text: String, color: olo_kit::Hsla) -> impl olo_kit::IntoElement {
    div().w_full().min_w_0().child(StringView::new(text).cut(true).color(color))
}

/// The well a list of parts is in, as a `ScrollView` draws its own: the
/// document's ground inside the frame's two lines, and the sunken frame
/// (an empty one holds its empty state, not a list).
fn sunken_well(g: &mut Painter, b: Bounds<Pixels>) {
    let p = theme::palette();
    style::fill_rect(g, style::inset(g, b, 2.0), c(p.document_background));
    style::sunken(g, b, &p, false);
}

/// Progress, and Cancel if it can be.
fn progress(done: u64, total: u64, cancel: &Arc<AtomicBool>, cancellable: bool) -> Element {
    let fraction = if total > 0 { done as f32 / total as f32 } else { 0.0 };
    let mut row = div().flex().flex_row().items_center().gap(px(m::SPACING)).child(div().flex_1().child(StatusBar::new(fraction)));
    if cancellable {
        let cancel = cancel.clone();
        let stopping = cancel.load(Ordering::Relaxed);
        row = row.child(Button::new("Cancel").enabled(!stopping).on_click(move |_, _| cancel.store(true, Ordering::Relaxed)));
    }
    row
}

/// A part of a backup in a list: its check box, and what it holds on the
/// right (small, dim).
fn part_row(id: String, part: String, detail: String, on: bool, enabled: bool, toggle: impl Fn(&bool, &mut WindowCx) + 'static) -> olo_kit::Element {
    let detail = canvas(move |g, r| {
        let p = theme::palette();
        // On the check box's label's baseline (its size, centred in
        // the row): centred itself, the smaller text sat a point high.
        let baseline = style::baseline_at(g, r.center().y, style::PLAIN_SIZE);
        style::label_on_baseline(g, r.right(), baseline, style::Align::Right, detail.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), style::disabled_text(&p));
    })
    .w(px(140.0))
    .h_full()
    .flex_shrink_0();
    // An item of a list to agents (and so, being what's in it on this
    // computer, not one of the panel's settings to the palette's index).
    let name = part.clone();
    let item = canvas(move |g, b| {
        // (As much of it as shows: scrolled out of the list, none.)
        let shown = b.intersect(&g.content_mask().bounds);
        if shown.size.height > px(0.0) {
            olo_kit::agent::record(g, olo_kit::agent::Node { role: "ListItem", name: Some(name.clone().into()), bounds: shown, enabled: true, ..Default::default() });
        }
    })
    .absolute()
    .inset_0();
    div()
        .relative()
        .child(item)
        .flex()
        .flex_row()
        .items_center()
        .h(px(PART_ROW))
        .pl(px(m::TEXT_INSET))
        .pr(px(m::SPACING))
        // (The row's height, so its middle is the row's, where the detail's
        // baseline is taken: 20 points in 26, it sat a pixel off at 1.25×.)
        .child(div().flex_1().min_w_0().child(CheckBox::new(part, on).id(id).height(PART_ROW).enabled(enabled).on_toggle(toggle)))
        .child(detail)
        .into_element()
}

/// The rows of `PART_ROW` a list scrolled by `scroll` shows (its height,
/// or `rows` of them before it's laid out): only those are built, the
/// others are room (a control scrolled out of sight would still say
/// it's there, where it isn't, to agents).
fn shown_rows(scroll: &ScrollHandle, rows: f32) -> std::ops::Range<usize> {
    let top = (-f32::from(scroll.offset().y)).max(0.0);
    let height = match f32::from(scroll.bounds().size.height) {
        h if h > 0.0 => h,
        _ => rows * PART_ROW + 4.0,
    };
    // (Rows from 2 points down; those reaching inside the 2 points of
    // padding at each end.)
    (top / PART_ROW).floor() as usize..((top + height - 4.0) / PART_ROW).ceil().max(0.0) as usize
}

/// One check box over a list of parts for all of them (`id` tells the
/// two lists' apart): checked with every one of `parts` in, a dash with
/// some, empty with none; a click puts every one in, or (all in) takes
/// every one out. Its box over the list's boxes, at their left (Opus's
/// look, 2026-11-28: Select All and Select None were "web links in a
/// desktop panel"; "one tri-state "All" checkbox", "its box at the
/// list's checkboxes' x").
fn all_box(ui: &Ui, id: &str, parts: Vec<String>, choice: &Choice, enabled: bool, set: fn(&mut State) -> &mut Choice) -> olo_kit::Element {
    let (all, some) = all_marked(&parts, choice);
    let toggle = ui.on_view(move |v, all: &bool, cx| {
        if let Some(st) = state_of(v) {
            if *all {
                *set(st) = Choice::all();
            } else {
                set(st).left_out = parts.iter().cloned().collect();
            }
        }
        cx.notify();
    });
    // (The list's rim, then its rows' inset: where their boxes are. `TIGHT`
    // over the list it heads, not a stack: midway between the description
    // and the list, it belonged to neither: Opus's look, 2026-11-29.)
    let rim = olo_kit::widgets::list_height(0, 0.0, false) / 2.0;
    div()
        .h(px(ALL_ROW))
        .mb(px(m::TIGHT - m::STACK))
        .flex()
        .flex_row()
        .items_center()
        .pl(px(rim + m::TEXT_INSET))
        .child(mixed_to_agents(CheckBox::new("All", all).mixed(some).id(format!("{id}-all")).enabled(enabled).on_toggle(toggle).into_element(), some))
        .into_element()
}

/// The check box for all of a list's parts, as agents read it: a dash is
/// "mixed", neither checked nor not (the kit's check box says unchecked
/// for a dash, as for none: both reviews, 2026-11-29). Its own node, its
/// role, name and handlers as they are.
fn mixed_to_agents(boxed: olo_kit::Element, mixed: bool) -> olo_kit::Element {
    if mixed { boxed.agent_checked(None).agent_value("mixed") } else { boxed }
}

/// The check box for all of `parts`: checked with every one in (the
/// first), a dash with some in and some out (the second); empty with
/// none in, or none to choose.
fn all_marked(parts: &[String], choice: &Choice) -> (bool, bool) {
    let some_in = parts.iter().any(|p| choice.has(p));
    let some_out = parts.iter().any(|p| !choice.has(p));
    (some_in && !some_out, some_in && some_out)
}

/// The row the check box for all of a list's parts takes over it (and
/// what the Import box keeps in its place while nothing is chosen, so its
/// list starts where Export's does).
const ALL_ROW: f32 = m::MARK_ROW;

/// "3 files, 12 KB", or what a part with none is.
fn part_detail(files: usize, bytes: u64, none: &str) -> String {
    if files == 0 { none.to_owned() } else { format!("{} {}, {}", files, if files == 1 { "file" } else { "files" }, size_text(bytes)) }
}

pub fn ui(ui: &mut Ui, st: &mut State) {
    if let Some(s) = st.poll() {
        // app_server keeps its own copy: hand it the backup's.
        crate::prefs().edit_as("", "Restore from Backup", |now| *now = s);
    }
    let p = theme::palette();
    let idle = matches!(st.phase, Phase::Idle);
    let (export_it, choose_it) = (ask(ui, true), ask(ui, false));
    let divider = crate::form::divider_for(&["Password:", "Again:"]);
    let (password, again) = (st.password.read(ui.cx).text().to_owned(), st.again.read(ui.cx).text().to_owned());
    let sealed = st.sealed;
    let ready = !sealed || (!password.is_empty() && password == again);
    let ink = |ok: bool| if ok { c(p.panel_text) } else { c(p.failure) };

    // Side by side: one over the other, the panel was taller than a
    // 1280×800 screen once the lists had a row over them for all of their
    // parts. Level, their lists' tops and their feet lined up: Import's
    // list takes what's spare, and has its All box as Export's has
    // (Gemini's look, 2026-11-28).
    // Narrower than the two need (beside Deskbar at 2×): one over the
    // other, scrolled only down (side by side, scrolled across, Import was
    // cut mid-word and Export… half under the bar: Opus's look,
    // 2026-11-28).
    let stacked = f32::from(ui.cx.viewport_size().width) < TWO_COLUMNS;
    let export = |ui: &mut Ui| {
        boxed(ui, stacked, "Export", |ui| {
            ui.note("Saves Olo’s settings and what apps keep between runs in one file, to bring back here or to another computer. What goes in:");
            // A check box for each part (passwords, sign-ins and Wi-Fi
            // networks only in a sealed one).
            let mut rows: Vec<olo_kit::Element> = Vec::new();
            let shown = shown_rows(&st.export_scroll, PARTS_ROWS);
            for (i, (part, files, bytes)) in st.parts.clone().unwrap_or_default().into_iter().enumerate() {
                if !shown.contains(&i) {
                    rows.push(div().h(px(PART_ROW)).into_element());
                    continue;
                }
                let toggle = ui.on_view({
                    let part = part.clone();
                    move |v: &mut PanelView, on: &bool, cx: &mut Cx<PanelView>| {
                        if let Some(st) = state_of(v) {
                            st.export_choice.set(&part, *on);
                        }
                        cx.notify();
                    }
                });
                let usable = files > 0 || sealed;
                let detail = part_detail(files, bytes, if sealed { "sealed" } else { "sealed only" });
                rows.push(part_row(format!("export-part-{part}"), part.clone(), detail, usable && st.export_choice.has(&part), idle && usable, toggle));
            }
            if st.parts.is_none() {
                rows.push(div().pl(px(m::TEXT_INSET)).py(px(m::STACK / 2.0)).child(StringView::new("Looking…").color(style::disabled_text(&p))).into_element());
            }
            // (Those a backup that isn't sealed can't hold aren't counted.)
            let usable: Vec<String> = st.parts.iter().flatten().filter(|(_, files, _)| *files > 0 || sealed).map(|(p, ..)| p.clone()).collect();
            let some = !usable.is_empty();
            let all = all_box(ui, "export-parts", usable, &st.export_choice, idle && some, |st| &mut st.export_choice);
            ui.add(all);
            // (As tall as its rows, its frame and their room above and
            // below: at the rows and 4, the last was 2 points down,
            // under the bottom bevel.)
            ui.add(
                div().h(px(olo_kit::widgets::list_height(PARTS_ROWS as usize, PART_ROW, false) + 4.0)).child(
                    ScrollView::new(&st.export_scroll)
                        .background(p.document_background)
                        .auto_hide(true)
                        // (Its rows in view are made as it scrolls: `shown_rows`.)
                        .on_scroll(ui.cx.listener(|_: &mut PanelView, _: &olo_kit::Point<olo_kit::Pixels>, cx| cx.notify()))
                        .child(div().flex().flex_col().py(px(2.0)).children(rows)),
                ),
            );
            let toggle = ui.on_view(|v, on: &bool, cx| {
                if let Some(st) = state_of(v) {
                    st.sealed = *on;
                }
                cx.notify();
            });
            ui.add_mark(CheckBox::new("Include passwords and sign-ins, sealed with a password", sealed).enabled(idle).on_toggle(toggle));
            ui.enabled_if(idle && sealed, |ui| {
                ui.add(TextControl::new(ui.cx, &st.password).label("Password:").divider(divider));
                ui.add(TextControl::new(ui.cx, &st.again).label("Again:").divider(divider));
            });
            // How it's going, or went, beside the button (the box keeps its
            // height).
            let status = match &st.phase {
                Phase::Working { export: true, done, total, cancel, cancellable } => progress(*done, *total, cancel, *cancellable).into_element(),
                _ if sealed && !again.is_empty() && password != again => line(olo_kit::words::tr("The two passwords aren’t the same.").into(), c(p.failure)).into_element(),
                _ => match &st.exported {
                    Some((ok, text)) => line(text.clone(), ink(*ok)).into_element(),
                    None => div().into_element(),
                },
            };
            let export = Button::new("Export…").enabled(idle && ready && st.export_has_some()).on_click(export_it);
            ui.add(div().flex().flex_row().items_center().gap(px(m::SPACING)).child(div().flex_1().child(status)).child(export));
        });
    };
    let import = |ui: &mut Ui| {
        boxed(ui, stacked, "Import", |ui| {
            ui.note("Puts what you choose from a backup in place of what’s here; the rest stays as it is. What you have now is saved first.");
            // What the backup chosen holds; else what the last import did.
            let mut rows: Vec<olo_kit::Element> = Vec::new();
            // (Paragraphs a `STACK` apart, as notes are from what follows, and
            // clear of the scroll bar.)
            let text = |t: String, color| div().pl(px(m::TEXT_INSET)).pr(px(m::SPACING)).py(px(m::STACK / 2.0)).child(StringView::new(t).wrap(true).color(color)).into_element();
            if let Some((src, manifest)) = &st.chosen {
                let from = if manifest.from_elsewhere(&Origin::here()) { ", on another computer" } else { "" };
                ui.add(StringView::new(olo_kit::tr!("“{}”, made {}{}. What's checked comes back:", name_of(src), manifest.created_text(), from)).wrap(true));
                let parts: Vec<String> = manifest.parts().into_iter().map(|p| p.0).collect();
                // (Greyed with nothing in it to choose, as Export's is.)
                let some = !parts.is_empty();
                let all = all_box(ui, "import-parts", parts, &st.import_choice, idle && some, |st| &mut st.import_choice);
                ui.add(all);
                let shown = shown_rows(&st.scroll, WELL_ROWS * m::LIST_ROW / PART_ROW);
                for (i, (part, files, bytes)) in manifest.parts().into_iter().enumerate() {
                    if !shown.contains(&i) {
                        rows.push(div().h(px(PART_ROW)).into_element());
                        continue;
                    }
                    let toggle = ui.on_view({
                        let part = part.clone();
                        move |v: &mut PanelView, on: &bool, cx: &mut Cx<PanelView>| {
                            if let Some(st) = state_of(v) {
                                st.import_choice.set(&part, *on);
                            }
                            cx.notify();
                        }
                    });
                    rows.push(part_row(format!("import-part-{part}"), part.clone(), part_detail(files, bytes, "sealed"), st.import_choice.has(&part), idle, toggle));
                }
            }
            if let Some((ok, said)) = &st.imported {
                rows.push(text(said.clone(), if *ok { c(p.document_text) } else { c(p.failure) }));
                for note in &st.notes {
                    rows.push(text(format!("• {note}"), c(p.document_text)));
                }
            }
            // (Nothing chosen: the room the check box for all of them takes
            // when something is, so its well starts where Export's list
            // does. Room, not the box greyed: it would be a setting to the
            // palette's index of what panels hold.)
            if st.chosen.is_none() {
                ui.add(div().h(px(ALL_ROW)).mb(px(m::TIGHT - m::STACK)).flex_shrink_0());
            }
            // (Taking what the box has spare, so its foot is level with
            // Export's.)
            let well = if stacked { div().h(px(WELL_ROWS * m::LIST_ROW + 4.0)) } else { div().flex_1().min_h(px(WELL_ROWS * m::LIST_ROW + 4.0)) };
            if rows.is_empty() {
                // Nothing chosen yet, nothing imported: what the well is
                // for, a third of the way down it (an empty state, not a
                // grey sentence at its top: Opus's look, 2026-11-28, "Make
                // it a designed empty state"). A backup chosen that holds
                // nothing says so, as the same empty state (it said to
                // choose a backup, under the one chosen: both looks,
                // 2026-11-29).
                let empty = match st.chosen {
                    None => EmptyState::new("None chosen").icon("backup").detail("Choose a backup to see what it holds before importing it."),
                    Some(_) => EmptyState::new("Empty").icon("backup"),
                };
                // (As tall as it is, the room above it a third of what's
                // spare and below two thirds: the kit's empty state fills
                // what it's given, and stood in the middle.)
                let room = || div().flex_1();
                ui.add(
                    well.child(
                        div()
                            .relative()
                            .size_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .px(px(m::SPACING))
                            .child(canvas(sunken_well).absolute().inset_0())
                            .child(room())
                            .child(div().flex_none().w_full().child(empty))
                            .child(room())
                            .child(room()),
                    ),
                );
            } else {
                ui.add(
                    well.child(
                        ScrollView::new(&st.scroll)
                            .background(p.document_background)
                            .auto_hide(true)
                            .on_scroll(ui.cx.listener(|_: &mut PanelView, _: &olo_kit::Point<olo_kit::Pixels>, cx| cx.notify()))
                            .child(div().flex().flex_col().py(px(2.0)).children(rows)),
                    ),
                );
            }
            let locked = st.chosen.as_ref().is_some_and(|(_, m)| m.needs_passphrase());
            ui.enabled_if(idle && locked, |ui| ui.add(TextControl::new(ui.cx, &st.unlock).label("Password:").divider(divider)));
            let some = st.chosen.as_ref().is_some_and(|(_, m)| m.parts().iter().any(|(part, ..)| st.import_choice.has(part)));
            let can = idle && some && (!locked || !st.unlock.read(ui.cx).text().is_empty());
            let status = match &st.phase {
                Phase::Working { export: false, done, total, cancel, cancellable } => progress(*done, *total, cancel, *cancellable).into_element(),
                _ => match st.before.clone() {
                    Some(before) if st.chosen.is_none() => Button::new(olo_kit::tracker::LABEL)
                        .on_click(move |_, _| {
                            if let Err(e) = olo_kit::tracker::open(&before) {
                                tracing::warn!("couldn't open Tracker: {e}");
                            }
                        })
                        .into_element(),
                    _ => div().into_element(),
                },
            };
            let go = ui.on_click_view(move |v, cx| {
                if let Some(st) = state_of(v) {
                    st.import(cx);
                }
                cx.notify();
            });
            ui.add(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SPACING))
                    .child(div().flex_1().child(status))
                    .child(Button::new("Choose…").enabled(idle).on_click(choose_it))
                    // (The default only while it can import: greyed,
                    // it wore the default ring: both looks, 2026-11-29.
                    // The ring's room kept beside it either way, so
                    // Choose… stays where it is as parts are checked: the
                    // kit gives that room to a default button alone.)
                    .child({
                        let import = Button::new("Import").default(can).enabled(can).on_click(go).into_element();
                        if can { import } else { import.mx(px(DEFAULT_RING)) }
                    }),
            );
        });
    };
    if stacked {
        export(ui);
        import(ui);
    } else {
        ui.columns_level(export, import);
    }
}

/// How wide Backup's window is at least for Export and Import side by
/// side; narrower, one is over the other.
const TWO_COLUMNS: f32 = 860.0;

/// A box of Backup's: one of two level side by side, growing; one over
/// the other (`stacked`), as tall as it is.
fn boxed<'a, 'b, 'c>(ui: &mut Ui<'a, 'b, 'c>, stacked: bool, title: &str, build: impl FnOnce(&mut Ui<'a, 'b, 'c>)) {
    if stacked {
        ui.bbox(title, build);
    } else {
        ui.growing_bbox(title, build);
    }
}

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    /// The check box for all of a list's parts: checked with all of them
    /// in, a dash with some, empty with none (or none to choose).
    #[test]
    fn all_of_a_list_in_one_box() {
        let parts: Vec<String> = ["Mail", "Terminal", "Deskbar"].map(String::from).to_vec();
        let mut choice = Choice::all();
        assert_eq!(all_marked(&parts, &choice), (true, false));
        choice.set("Mail", false);
        assert_eq!(all_marked(&parts, &choice), (false, true));
        for p in &parts {
            choice.set(p, false);
        }
        assert_eq!(all_marked(&parts, &choice), (false, false));
        assert_eq!(all_marked(&[], &Choice::all()), (false, false));
    }

    /// What a test's keyring keeps: each item by its attributes, with its
    /// label and secret.
    type Items = HashMap<Vec<(String, String)>, (String, Vec<u8>)>;

    /// A keyring of the test's own.
    #[derive(Default)]
    struct Memory(Mutex<Items>, std::sync::atomic::AtomicBool);

    fn key_of(attrs: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut k: Vec<(String, String)> = attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        k.sort();
        k
    }

    impl Keyring for Memory {
        fn available(&self) -> bool {
            true
        }
        fn lookup(&self, attributes: &[(&str, &str)]) -> Result<Option<Vec<u8>>, String> {
            Ok(self.0.lock().unwrap().get(&key_of(attributes)).map(|(_, v)| v.clone()))
        }
        fn store(&self, label: &str, attributes: &[(&str, &str)], secret: &[u8]) -> Result<(), String> {
            if self.1.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return Err("refused".into());
            }
            self.0.lock().unwrap().insert(key_of(attributes), (label.into(), secret.to_vec()));
            Ok(())
        }
        fn delete(&self, attributes: &[(&str, &str)]) -> Result<(), String> {
            self.0.lock().unwrap().remove(&key_of(attributes));
            Ok(())
        }
    }

    impl Memory {
        fn get(&self, k: secrets::Kept) -> Option<Vec<u8>> {
            self.lookup(k.attributes).unwrap()
        }
        fn put(&self, k: secrets::Kept, v: &[u8]) {
            self.store(k.label, k.attributes, v).unwrap();
        }
        /// The next thing stored refused (the keyring locked as it's asked).
        fn refuse_store_once(&self) {
            self.1.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// No keyring at all (as with none on the bus).
    struct None_;

    impl Keyring for None_ {
        fn available(&self) -> bool {
            false
        }
        fn lookup(&self, _: &[(&str, &str)]) -> Result<Option<Vec<u8>>, String> {
            Ok(None)
        }
        fn store(&self, _: &str, _: &[(&str, &str)], _: &[u8]) -> Result<(), String> {
            Err("there is no keyring".into())
        }
        fn delete(&self, _: &[(&str, &str)]) -> Result<(), String> {
            Ok(())
        }
    }

    fn dirs(tag: &str) -> (tempfile::TempDir, Vec<(&'static str, PathBuf)>) {
        let base = test_dir::new(&format!("olo-backup-{tag}-"));
        let roots = vec![("config", base.path().join("config")), ("state", base.path().join("state"))];
        (base, roots)
    }

    /// No GPU tuning kept.
    struct NoSystem;

    impl System for NoSystem {
        fn tuning(&self) -> Option<Vec<u8>> {
            None
        }
        fn set_tuning(&self, _: &Tuning) -> Result<(), String> {
            Err("not here".into())
        }
    }

    /// GPU tuning of the test's own, and what was set.
    #[derive(Default)]
    struct Tuned(Mutex<Option<Vec<u8>>>, Mutex<Vec<Tuning>>);

    impl System for Tuned {
        fn tuning(&self) -> Option<Vec<u8>> {
            self.0.lock().unwrap().clone()
        }
        fn set_tuning(&self, tuning: &Tuning) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(serde_json::to_vec(tuning).unwrap());
            self.1.lock().unwrap().push(tuning.clone());
            Ok(())
        }
    }

    /// No NetworkManager.
    struct NoNets;

    impl Networks for NoNets {
        fn saved(&self) -> Result<(Vec<SavedWifi>, Vec<String>), String> {
            Err("no NetworkManager".into())
        }
        fn has(&self, _: &[u8]) -> Result<bool, String> {
            Err("no NetworkManager".into())
        }
        fn add(&self, _: &SavedWifi) -> Result<(), String> {
            Err("no NetworkManager".into())
        }
    }

    /// Saved networks of the test's own.
    #[derive(Default)]
    struct Nets(Mutex<Vec<SavedWifi>>, Vec<String>);

    impl Networks for Nets {
        fn saved(&self) -> Result<(Vec<SavedWifi>, Vec<String>), String> {
            Ok((self.0.lock().unwrap().clone(), self.1.clone()))
        }
        fn has(&self, ssid: &[u8]) -> Result<bool, String> {
            Ok(self.0.lock().unwrap().iter().any(|n| n.ssid == ssid))
        }
        fn add(&self, network: &SavedWifi) -> Result<(), String> {
            self.0.lock().unwrap().push(network.clone());
            Ok(())
        }
    }

    fn wifi(name: &str, psk: Option<&str>) -> SavedWifi {
        SavedWifi {
            id: name.into(),
            ssid: name.as_bytes().to_vec(),
            hidden: false,
            autoconnect: true,
            key_mgmt: if psk.is_some() { "wpa-psk".into() } else { String::new() },
            psk: psk.map(Into::into),
        }
    }

    /// This computer for a test: its keyring, no networks, `origin`.
    fn on<'a>(keyring: &'a dyn Keyring, origin: &Origin) -> Here<'a> {
        Here { system: &NoSystem, keyring, networks: &NoNets, origin: origin.clone() }
    }

    fn here(home: &str, computer: &str) -> Origin {
        Origin { home: home.into(), computer: computer.into(), arch: "aarch64".into() }
    }

    fn words(w: &str) -> Seal {
        Seal::Passphrase(Zeroizing::new(w.into()))
    }

    #[test]
    fn local_dates_backup_name_and_preview_match() {
        crate::test_language::in_language("ja", || {
            let (base, roots) = dirs("label");
            let memory = Memory::default();
            let file = base.path().join("Amber.olo-backup");
            let no = AtomicBool::new(false);
            olo_kit::clock::set_twenty_four_hour(true);
            let mut manifest = export(&roots, &file, &Seal::Keyring, &on(&memory, &here("/home/sam", "Blue")), &|_, _| {}, &no).unwrap();
            let items = memory.0.lock().unwrap();
            let label = &items.values().next().unwrap().0;
            assert!(label.contains(&manifest.created_text()), "{label}");
            manifest.created = "2026-11-14T15:21:00Z".into();
            assert_eq!(manifest.created_text(), "2026年11月14日 15:21");
        });
    }

    #[test]
    fn pager_layout_returns_with_the_desktop_backup() {
        use olo_protocol::deskbar::{DeskbarSettings, Measure, Widget};
        let (base, roots) = dirs("pager");
        let folder = &roots[0].1;
        std::fs::create_dir_all(folder).unwrap();
        let mut bar = DeskbarSettings { running_group: true, widgets: vec![Widget::new(1, Measure::Power), Widget::new(2, Measure::WorkspacePager)], ..Default::default() };
        let saved = bar.clone();
        let file = folder.join("app_server.json");
        let companion = folder.join("app_server.widgets.json");
        write_atomic(&companion, &serde_json::to_vec(&bar.pagers()).unwrap(), 0o600).unwrap();
        bar.pagers_omitted.0 = true;
        write_atomic(&file, &serde_json::to_vec(&serde_json::json!({"deskbar": bar})).unwrap(), 0o600).unwrap();
        let archive = base.path().join("desk.olo-backup");
        let no = AtomicBool::new(false);
        let ring = Memory::default();
        let me = here("/home/sam", "laptop");
        let saved_files = export(&roots, &archive, &Seal::Open, &on(&ring, &me), &|_, _| {}, &no).unwrap();
        assert_eq!(saved_files.files.len(), 2);
        assert_eq!(saved_files.groups().len(), 1);
        write_atomic(&file, b"{}", 0o600).unwrap();
        std::fs::remove_file(&companion).unwrap();
        import(&roots, &archive, None, &on(&ring, &me), &|_, _| {}, &no).unwrap();
        let mut restored: olo_protocol::Settings = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        restored.deskbar.put_pagers(serde_json::from_slice(&std::fs::read(companion).unwrap()).unwrap());
        assert_eq!(restored.deskbar, saved);
    }

    #[test]
    fn export_and_import_round_trip() {
        let (base, roots) = dirs("trip");
        let (cfg, state) = (roots[0].1.clone(), roots[1].1.clone());
        std::fs::create_dir_all(cfg.join("olo")).unwrap();
        std::fs::create_dir_all(state.join("notifications")).unwrap();
        std::fs::create_dir_all(state.join("screens/agent/home")).unwrap();
        std::fs::write(cfg.join("terminal.json"), b"{\"font\":12}").unwrap();
        std::fs::write(cfg.join("olo/palette.json"), b"[]").unwrap();
        write_atomic(&cfg.join("passwords.vault"), b"sealed", 0o600).unwrap();
        std::fs::write(cfg.join(".x.json.saving"), b"half").unwrap();
        std::fs::write(state.join("notifications/history.json"), b"[1,2]").unwrap();
        std::fs::write(state.join("screens/agent/home/big"), b"an agent's desktop").unwrap();
        let file = base.path().join("b.olo-backup");
        let no = AtomicBool::new(false);
        let keyring = Memory::default();
        let me = here("/home/ben", "mac");
        let m = export(&roots, &file, &Seal::Open, &on(&keyring, &me), &|_, _| {}, &no).unwrap();
        let names: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["config/olo/palette.json", "config/passwords.vault", "config/terminal.json", "state/notifications/history.json"], "Agent Screens' homes are left out");
        assert_eq!(inspect(&file).unwrap(), m);
        assert!(m.sealed.is_none() && m.secrets.is_empty());
        let groups: Vec<String> = m.groups().into_iter().map(|g| g.0).collect();
        assert_eq!(groups, ["Notifications", "Palette", "Passwords", "Terminal"]);

        // Change things, then bring the backup back (on the same computer).
        std::fs::write(cfg.join("terminal.json"), b"{\"font\":20}").unwrap();
        std::fs::remove_file(cfg.join("passwords.vault")).unwrap();
        std::fs::write(cfg.join("new.json"), b"{}").unwrap();
        let i = import(&roots, &file, None, &on(&keyring, &me), &|_, _| {}, &no).unwrap();
        assert_eq!(i.files, 4);
        assert!(i.notes.is_empty(), "{:?}", i.notes);
        assert_eq!(std::fs::read(cfg.join("terminal.json")).unwrap(), b"{\"font\":12}");
        assert_eq!(std::fs::read(cfg.join("passwords.vault")).unwrap(), b"sealed");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(cfg.join("passwords.vault")).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(cfg.join("new.json").exists(), "files the backup doesn't have are left alone");
        // What was there before was saved, sealed with a key in the
        // keyring, and isn't itself backed up.
        let before = inspect(i.before.as_ref().unwrap()).unwrap();
        assert!(before.files.iter().any(|f| f.path == "config/new.json"));
        assert_eq!(before.sealed.as_ref().unwrap().with, "keyring");
        assert!(collect(&roots).iter().all(|(n, _)| !n.starts_with("state/backups")));
    }

    /// A sealed backup brings Passwords and the rest to another computer
    /// and person: the keyring's secrets with it, paths moved to the new
    /// home, Telegram's sign-in left behind, the pool's accounts paused.
    #[test]
    fn sealed_onto_another_computer() {
        let (base, mac) = dirs("mac");
        let (_target, thinkpad) = dirs("thinkpad");
        let no = AtomicBool::new(false);
        let (old, new) = ("/home/ben", "/home/bfrank");
        std::fs::create_dir_all(&mac[0].1).unwrap();
        std::fs::write(mac[0].1.join("places.json"), format!("[\"{old}/src\",\"file://{old}/Pictures\",\"{old}\",\"{old}benjamin/x\",\"/srv{old}/y\"]")).unwrap();
        write_atomic(&mac[0].1.join("passwords.vault"), b"vault sealed with key A", 0o600).unwrap();
        write_atomic(&mac[0].1.join("pool.vault"), b"pool sealed with key P", 0o600).unwrap();
        let a = Memory::default();
        a.put(secrets::PASSWORDS_KEY, b"key A");
        a.put(secrets::POOL_KEY, b"key P");
        a.put(secrets::GITHUB, b"ghp_token");
        a.put(secrets::TELEGRAM_API, b"{\"id\":1}");
        a.put(secrets::TELEGRAM_SESSION, b"auth keys");
        let file = base.path().join("mac.olo-backup");
        let m = export(&mac, &file, &words("correct horse"), &on(&a, &here(old, "mac")), &|_, _| {}, &no).unwrap();
        assert_eq!(m.secrets, ["Passwords", "Token Pool", "GitHub", "Telegram", "Telegram sign-in"]);
        let raw = std::fs::read(&file).unwrap();
        for secret in [&b"key A"[..], b"ghp_token", b"auth keys", b"vault sealed"] {
            assert!(!raw.windows(secret.len()).any(|w| w == secret), "sealed: {}", String::from_utf8_lossy(secret));
        }
        assert!(m.needs_passphrase());

        // The ThinkPad has a vault of its own, and its own keyring.
        std::fs::create_dir_all(&thinkpad[0].1).unwrap();
        write_atomic(&thinkpad[0].1.join("passwords.vault"), b"empty vault, key B", 0o600).unwrap();
        let b = Memory::default();
        b.put(secrets::PASSWORDS_KEY, b"key B");
        let there = here(new, "thinkpad");
        assert!(m.from_elsewhere(&there));
        // A wrong password replaces nothing.
        let e = import(&thinkpad, &file, Some("wrong"), &on(&b, &there), &|_, _| {}, &no).unwrap_err();
        assert!(e.contains("password"), "{e}");
        assert_eq!(std::fs::read(thinkpad[0].1.join("passwords.vault")).unwrap(), b"empty vault, key B");
        assert_eq!(b.get(secrets::PASSWORDS_KEY).unwrap(), b"key B");
        assert!(import(&thinkpad, &file, None, &on(&b, &there), &|_, _| {}, &no).is_err(), "sealed: a password is needed");

        let i = import(&thinkpad, &file, Some("correct horse"), &on(&b, &there), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(thinkpad[0].1.join("passwords.vault")).unwrap(), b"vault sealed with key A");
        assert_eq!(b.get(secrets::PASSWORDS_KEY).unwrap(), b"key A");
        assert_eq!(b.get(secrets::GITHUB).unwrap(), b"ghp_token");
        assert_eq!(b.get(secrets::TELEGRAM_API).unwrap(), b"{\"id\":1}");
        assert_eq!(b.get(secrets::TELEGRAM_SESSION), None, "each computer signs in to Telegram as itself");
        assert_eq!(i.secrets, 4);
        assert!(thinkpad[0].1.join("pool-arrived.json").exists(), "the pool's accounts come in paused");
        assert!(i.notes.iter().any(|n| n.starts_with("Telegram sign-in")), "{:?}", i.notes);
        assert!(i.notes.iter().any(|n| n.starts_with("Token Pool")), "{:?}", i.notes);
        let places = std::fs::read_to_string(thinkpad[0].1.join("places.json")).unwrap();
        assert_eq!(places, format!("[\"{new}/src\",\"file://{new}/Pictures\",\"{new}\",\"{old}benjamin/x\",\"/srv{old}/y\"]"));

        // Undone: the ThinkPad's own vault, and its key, back.
        let undo = i.before.unwrap();
        let back = import(&thinkpad, &undo, None, &on(&b, &there), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(thinkpad[0].1.join("passwords.vault")).unwrap(), b"empty vault, key B");
        assert_eq!(b.get(secrets::PASSWORDS_KEY).unwrap(), b"key B");
        assert!(back.notes.is_empty(), "{:?}", back.notes);
        // Its key opens it on this computer alone.
        assert!(import(&mac, &undo, None, &on(&a, &here(old, "mac")), &|_, _| {}, &no).is_err());
    }

    /// Back on the computer it came from, a sealed backup brings back
    /// Telegram's sign-in too, and the pool as it was.
    #[test]
    fn sealed_back_onto_the_same_computer() {
        let (base, roots) = dirs("same");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&roots[0].1).unwrap();
        write_atomic(&roots[0].1.join("pool.vault"), b"pool", 0o600).unwrap();
        let k = Memory::default();
        k.put(secrets::TELEGRAM_SESSION, b"auth keys");
        k.put(secrets::POOL_KEY, b"key P");
        let me = here("/home/ben", "mac");
        let file = base.path().join("b.olo-backup");
        export(&roots, &file, &words("pw"), &on(&k, &me), &|_, _| {}, &no).unwrap();
        // The keyring lost them (a fresh login keyring, say).
        let fresh = Memory::default();
        let i = import(&roots, &file, Some("pw"), &on(&fresh, &me), &|_, _| {}, &no).unwrap();
        assert!(i.notes.is_empty(), "{:?}", i.notes);
        assert_eq!(fresh.get(secrets::TELEGRAM_SESSION).unwrap(), b"auth keys");
        assert_eq!(fresh.get(secrets::POOL_KEY).unwrap(), b"key P");
        assert!(!roots[0].1.join("pool-arrived.json").exists());
    }

    /// The Token Pool's vault and its sidecar (its Antigravity accounts')
    /// come and stay as one: a keyless backup onto another computer leaves
    /// both of that computer's as they are, said once (Astra's review,
    /// 2026-11-28, #1; Neon's, #1: it wrote the sidecar over, and the pool
    /// set that computer's accounts aside); one with its key brings both,
    /// the accounts paused, even where all it has is the sidecar; and the
    /// sidecar is a part of the Token Pool's, never one of its own.
    #[test]
    fn the_pools_vault_and_sidecar_come_together() {
        let (base, mac) = dirs("sidecar-mac");
        let (_target, other) = dirs("sidecar-other");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&mac[0].1).unwrap();
        write_atomic(&mac[0].1.join("pool.vault"), b"pool, key P", 0o600).unwrap();
        write_atomic(&mac[0].1.join("pool-later.vault"), b"agy, key P", 0o600).unwrap();
        let file = base.path().join("open.olo-backup");
        let m = export(&mac, &file, &Seal::Open, &on(&Memory::default(), &here("/home/alice", "mac")), &|_, _| {}, &no).unwrap();
        assert!(m.parts().iter().all(|p| p.0 != "Pool later"), "{:?}", m.parts());
        std::fs::create_dir_all(&other[0].1).unwrap();
        write_atomic(&other[0].1.join("pool.vault"), b"pool, key Q", 0o600).unwrap();
        write_atomic(&other[0].1.join("pool-later.vault"), b"agy, key Q", 0o600).unwrap();
        let there = here("/home/x", "other");
        let i = import(&other, &file, None, &on(&Memory::default(), &there), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(other[0].1.join("pool.vault")).unwrap(), b"pool, key Q");
        assert_eq!(std::fs::read(other[0].1.join("pool-later.vault")).unwrap(), b"agy, key Q", "this computer's Antigravity accounts written over");
        assert_eq!(i.notes.iter().filter(|n| n.starts_with("Token Pool: left as it is")).count(), 1, "{:?}", i.notes);
        assert!(!other[0].1.join("pool-arrived.json").exists());
        // With its key, all the sidecar a backup has: brought, paused.
        std::fs::remove_file(mac[0].1.join("pool.vault")).unwrap();
        let a = Memory::default();
        a.put(secrets::POOL_KEY, b"key P");
        let sealed = base.path().join("sealed.olo-backup");
        export(&mac, &sealed, &words("pw"), &on(&a, &here("/home/alice", "mac")), &|_, _| {}, &no).unwrap();
        let b = Memory::default();
        import(&other, &sealed, Some("pw"), &on(&b, &there), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(other[0].1.join("pool-later.vault")).unwrap(), b"agy, key P");
        // (The vault here, sealed with Q, gone with it: what's left is the
        // backup's alone, opened with its key; Astra's and Neon's second
        // reviews, #5 and #10.)
        assert!(!other[0].1.join("pool.vault").exists(), "a vault sealed with another key left beside the sidecar put back");
        assert_eq!(b.get(secrets::POOL_KEY).unwrap(), b"key P");
        // (Its accounts paused as the pool next opens them: the sidecar's
        // too, by a marker of its own, #9; and a pool running now told to
        // open them again, #17.)
        assert!(other[0].1.join("pool-later-arrived.json").exists(), "the sidecar's accounts didn't come in paused");
        assert!(other[0].1.join("pool-restored.json").exists(), "a pool running now not told");
    }

    /// The Token Pool's vault put back from a backup made before it had a
    /// sidecar: the sidecar made since goes (its accounts would come back
    /// beside the backup's: Astra's review, 2026-11-28, #1), and what was
    /// saved before the import has it.
    #[test]
    fn a_vault_put_back_without_its_sidecar_takes_the_one_since() {
        let (base, roots) = dirs("sidecar-since");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&roots[0].1).unwrap();
        write_atomic(&roots[0].1.join("pool.vault"), b"pool then", 0o600).unwrap();
        let k = Memory::default();
        k.put(secrets::POOL_KEY, b"key P");
        let me = here("/home/alice", "mac");
        let file = base.path().join("then.olo-backup");
        export(&roots, &file, &words("pw"), &on(&k, &me), &|_, _| {}, &no).unwrap();
        write_atomic(&roots[0].1.join("pool.vault"), b"pool now", 0o600).unwrap();
        write_atomic(&roots[0].1.join("pool-later.vault"), b"agy since", 0o600).unwrap();
        let i = import(&roots, &file, Some("pw"), &on(&k, &me), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(roots[0].1.join("pool.vault")).unwrap(), b"pool then");
        assert!(!roots[0].1.join("pool-later.vault").exists(), "the sidecar made since kept beside the vault put back");
        assert!(inspect(i.before.as_ref().unwrap()).unwrap().files.iter().any(|f| f.path == "config/pool-later.vault"), "not saved before the import");
    }

    /// One of the pool's pair there and unreadable fails the export, the
    /// undo export too, never a backup that looks like the other alone
    /// (Astra's second review, 2026-11-28, #7); and the markers a restore
    /// leaves beside the pool are never carried as files (#9).
    #[test]
    fn the_pools_pair_is_exported_whole_or_not_at_all() {
        use std::os::unix::fs::PermissionsExt as _;
        let (base, roots) = dirs("pair-whole");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&roots[0].1).unwrap();
        write_atomic(&roots[0].1.join("pool.vault"), b"pool", 0o600).unwrap();
        write_atomic(&roots[0].1.join("pool-arrived.json"), b"{}", 0o600).unwrap();
        write_atomic(&roots[0].1.join("pool-later.vault"), b"agy", 0o600).unwrap();
        let me = here("/home/alice", "mac");
        let m = export(&roots, &base.path().join("ok.olo-backup"), &Seal::Open, &on(&Memory::default(), &me), &|_, _| {}, &no).unwrap();
        assert!(m.files.iter().all(|f| !f.path.ends_with("arrived.json")), "a restore's marker carried as a file");
        std::fs::set_permissions(roots[0].1.join("pool-later.vault"), std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(roots[0].1.join("pool-later.vault")).is_err() {
            assert!(export(&roots, &base.path().join("half.olo-backup"), &Seal::Open, &on(&Memory::default(), &me), &|_, _| {}, &no).is_err(), "the vault exported without its unreadable sidecar");
        }
        std::fs::set_permissions(roots[0].1.join("pool-later.vault"), std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// The pool's pair is looked for under its store's lock, taken before
    /// the files are found: a sidecar the pool's save makes while the lock
    /// is held is in the backup, never missed (Astra's and Neon's third
    /// reviews, 2026-11-29, #17 and #6).
    #[test]
    fn the_pools_pair_is_looked_for_under_its_lock() {
        let (base, roots) = dirs("pair-lock");
        std::fs::create_dir_all(&roots[0].1).unwrap();
        write_atomic(&roots[0].1.join("pool.vault"), b"pool", 0o600).unwrap();
        // The pool saving: its lock held, its sidecar not there yet.
        let held = pool_lock(&roots).expect("the pool's lock");
        let (r, f) = (roots.clone(), base.path().join("locked.olo-backup"));
        let exporting = std::thread::spawn(move || {
            let k = Memory::default();
            export(&r, &f, &Seal::Open, &on(&k, &here("/home/alice", "mac")), &|_, _| {}, &AtomicBool::new(false))
        });
        std::thread::sleep(std::time::Duration::from_millis(400));
        write_atomic(&roots[0].1.join("pool-later.vault"), b"agy", 0o600).unwrap();
        drop(held);
        let m = exporting.join().unwrap().unwrap();
        assert!(m.files.iter().any(|f| f.path == "config/pool-later.vault"), "the sidecar the pool's save made missed: {:?}", m.files.iter().map(|f| &f.path).collect::<Vec<_>>());
    }

    /// A restore's marker that can't be written fails the pool's part
    /// whole, through its rollback: the key put back and the pair as it
    /// was; and a rollback takes away only the markers this restore made,
    /// never one an earlier restore left (Astra's and Neon's third reviews,
    /// 2026-11-29, #15 and #6).
    #[test]
    fn a_marker_that_cant_be_written_puts_the_pool_back() {
        let (base, mac) = dirs("marker-mac");
        let (_target, other) = dirs("marker-other");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&mac[0].1).unwrap();
        write_atomic(&mac[0].1.join("pool.vault"), b"pool, key P", 0o600).unwrap();
        write_atomic(&mac[0].1.join("pool-later.vault"), b"agy, key P", 0o600).unwrap();
        let a = Memory::default();
        a.put(secrets::POOL_KEY, b"key P");
        let sealed = base.path().join("sealed.olo-backup");
        export(&mac, &sealed, &words("pw"), &on(&a, &here("/home/alice", "mac")), &|_, _| {}, &no).unwrap();
        let there = here("/home/x", "other");
        std::fs::create_dir_all(&other[0].1).unwrap();
        write_atomic(&other[0].1.join("pool.vault"), b"pool, key Q", 0o600).unwrap();
        // (The vault's marker can't be written: something in its place.)
        std::fs::create_dir_all(other[0].1.join("pool-arrived.json/in-the-way")).unwrap();
        let b = Memory::default();
        b.put(secrets::POOL_KEY, b"key Q");
        assert!(import(&other, &sealed, Some("pw"), &on(&b, &there), &|_, _| {}, &no).is_err(), "restored with its marker unwritten");
        assert_eq!(b.get(secrets::POOL_KEY).unwrap(), b"key Q", "the key left replaced");
        assert_eq!(std::fs::read(other[0].1.join("pool.vault")).unwrap(), b"pool, key Q");
        assert!(!other[0].1.join("pool-later.vault").exists());
        // An earlier restore's marker there, and the sidecar can't be
        // written: that marker stays, this restore's goes.
        std::fs::remove_dir_all(other[0].1.join("pool-arrived.json")).unwrap();
        write_atomic(&other[0].1.join("pool-later-arrived.json"), b"{}\n", 0o600).unwrap();
        std::fs::create_dir_all(other[0].1.join("pool-later.vault/in-the-way")).unwrap();
        assert!(import(&other, &sealed, Some("pw"), &on(&b, &there), &|_, _| {}, &no).is_err(), "restored with its sidecar unwritten");
        assert!(other[0].1.join("pool-later-arrived.json").exists(), "an earlier restore's marker taken away");
        assert!(!other[0].1.join("pool-arrived.json").exists(), "this restore's marker left behind");
        assert_eq!(b.get(secrets::POOL_KEY).unwrap(), b"key Q");
    }

    /// A member named another way to the same file (`config//pool.vault`)
    /// is the same member: left alone with the rest of the pool's pair by a
    /// keyless backup from another computer, never written by its parts
    /// (Astra's second review, 2026-11-28, #8).
    #[test]
    fn a_member_named_another_way_is_the_same_member() {
        assert_eq!(normal(Path::new("config//pool.vault")).as_deref(), Some("config/pool.vault"));
        assert_eq!(normal(Path::new("config/./pool.vault")).as_deref(), Some("config/pool.vault"));
        assert_eq!(normal(Path::new("config/../pool.vault")), None);
        assert_eq!(normal(Path::new("/config/pool.vault")), None);
    }

    /// The pool's key that can't be put in the keyring (the one here
    /// couldn't be saved first) leaves the pair as it is here too, never a
    /// vault put back that its key can't open (Astra's second review,
    /// 2026-11-28, #6).
    #[test]
    fn the_pools_pair_comes_only_with_its_key() {
        let (base, mac) = dirs("pair-key-mac");
        let (_target, other) = dirs("pair-key-other");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&mac[0].1).unwrap();
        write_atomic(&mac[0].1.join("pool.vault"), b"pool, key P", 0o600).unwrap();
        let a = Memory::default();
        a.put(secrets::POOL_KEY, b"key P");
        let sealed = base.path().join("sealed.olo-backup");
        export(&mac, &sealed, &words("pw"), &on(&a, &here("/home/alice", "mac")), &|_, _| {}, &no).unwrap();
        std::fs::create_dir_all(&other[0].1).unwrap();
        write_atomic(&other[0].1.join("pool.vault"), b"pool, key Q", 0o600).unwrap();
        let b = Memory::default();
        b.put(secrets::POOL_KEY, b"key Q");
        // (No keyring to seal the settings before in: saved open, the
        // secrets here not saved first, so none is replaced.)
        b.refuse_store_once();
        let i = import(&other, &sealed, Some("pw"), &on(&b, &here("/home/x", "other")), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(other[0].1.join("pool.vault")).unwrap(), b"pool, key Q", "the vault put back without its key");
        assert_eq!(b.get(secrets::POOL_KEY).unwrap(), b"key Q");
        assert!(i.notes.iter().any(|n| n.starts_with("Token Pool: left as it is here")), "{:?}", i.notes);
    }

    /// An open backup has no keys: on another computer it leaves the
    /// vaults there alone, and says so.
    #[test]
    fn open_onto_another_computer_leaves_the_vaults() {
        let (base, mac) = dirs("open-mac");
        let (_target, other) = dirs("open-other");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&mac[0].1).unwrap();
        write_atomic(&mac[0].1.join("passwords.vault"), b"vault A", 0o600).unwrap();
        std::fs::write(mac[0].1.join("terminal.json"), b"{}").unwrap();
        let file = base.path().join("b.olo-backup");
        export(&mac, &file, &Seal::Open, &on(&Memory::default(), &here("/home/ben", "mac")), &|_, _| {}, &no).unwrap();
        std::fs::create_dir_all(&other[0].1).unwrap();
        write_atomic(&other[0].1.join("passwords.vault"), b"vault B", 0o600).unwrap();
        let i = import(&other, &file, None, &on(&Memory::default(), &here("/home/x", "other")), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(other[0].1.join("passwords.vault")).unwrap(), b"vault B");
        assert!(other[0].1.join("terminal.json").exists());
        assert!(i.notes.iter().any(|n| n.starts_with("Passwords: left as it is")), "{:?}", i.notes);
    }

    /// With no keyring, what was there is saved open, and the keyring's
    /// secrets (none to read) aren't replaced.
    #[test]
    fn without_a_keyring() {
        let (base, roots) = dirs("nokeyring");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&roots[0].1).unwrap();
        std::fs::write(roots[0].1.join("terminal.json"), b"{}").unwrap();
        let file = base.path().join("b.olo-backup");
        let me = here("/home/ben", "mac");
        export(&roots, &file, &Seal::Open, &on(&None_, &me), &|_, _| {}, &no).unwrap();
        let i = import(&roots, &file, None, &on(&None_, &me), &|_, _| {}, &no).unwrap();
        assert!(inspect(i.before.as_ref().unwrap()).unwrap().sealed.is_none());
        // A sealed one from another computer: its files, not its
        // secrets, and so not the vault they'd open.
        let k = Memory::default();
        k.put(secrets::PASSWORDS_KEY, b"key A");
        write_atomic(&roots[0].1.join("passwords.vault"), b"vault A", 0o600).unwrap();
        let sealed = base.path().join("s.olo-backup");
        export(&roots, &sealed, &words("pw"), &on(&k, &me), &|_, _| {}, &no).unwrap();
        write_atomic(&roots[0].1.join("passwords.vault"), b"vault here", 0o600).unwrap();
        let i = import(&roots, &sealed, Some("pw"), &on(&None_, &here("/home/x", "other")), &|_, _| {}, &no).unwrap();
        assert_eq!(std::fs::read(roots[0].1.join("passwords.vault")).unwrap(), b"vault here");
        assert!(i.notes.iter().any(|n| n.contains("no login keyring")), "{:?}", i.notes);
        assert!(export(&roots, &base.path().join("k.olo-backup"), &Seal::Keyring, &on(&None_, &me), &|_, _| {}, &no).is_err());
    }

    /// A sealed backup takes the saved Wi-Fi networks along, passwords and
    /// all: another computer saves those it hasn't, keeps its own, and
    /// hears which (enterprise ones) stayed behind. An open one, and the
    /// backup made before an import, read none (no password asked of
    /// NetworkManager for them).
    #[test]
    fn wifi_networks_come_along() {
        let (base, mac) = dirs("wifi-mac");
        let (_target, other) = dirs("wifi-other");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&mac[0].1).unwrap();
        std::fs::write(mac[0].1.join("terminal.json"), b"{}").unwrap();
        let theirs = Nets(Mutex::new(vec![wifi("Home", Some("hunter22")), wifi("Cafe", None), wifi("Office", Some("old"))]), vec!["eduroam".into()]);
        let k = Memory::default();
        let from = here("/home/ben", "mac");
        let file = base.path().join("b.olo-backup");
        let m = export(&mac, &file, &words("pw"), &Here { system: &NoSystem, keyring: &k, networks: &theirs, origin: from.clone() }, &|_, _| {}, &no).unwrap();
        assert!(m.secrets.iter().any(|s| s == "Wi-Fi networks"));
        let raw = std::fs::read(&file).unwrap();
        for secret in [&b"hunter22"[..], b"eduroam"] {
            assert!(!raw.windows(secret.len()).any(|w| w == secret), "sealed: {}", String::from_utf8_lossy(secret));
        }
        let open = export(&mac, &base.path().join("o.olo-backup"), &Seal::Open, &Here { system: &NoSystem, keyring: &k, networks: &theirs, origin: from.clone() }, &|_, _| {}, &no).unwrap();
        assert!(open.secrets.is_empty());

        std::fs::create_dir_all(&other[0].1).unwrap();
        std::fs::write(other[0].1.join("deskcalc.json"), b"{}").unwrap();
        let ours = Nets(Mutex::new(vec![wifi("Office", Some("new"))]), Vec::new());
        let k2 = Memory::default();
        let i = import(&other, &file, Some("pw"), &Here { system: &NoSystem, keyring: &k2, networks: &ours, origin: here("/home/b", "thinkpad") }, &|_, _| {}, &no).unwrap();
        let now = ours.0.lock().unwrap().clone();
        assert_eq!(now.iter().map(|n| n.name()).collect::<Vec<_>>(), ["Office", "Home", "Cafe"]);
        assert_eq!(now[0].psk.as_deref(), Some("new"), "its own kept");
        assert_eq!(now[1].psk.as_deref(), Some("hunter22"));
        assert!(i.notes.iter().any(|n| n == "Wi-Fi: 2 networks saved here, “Home” and “Cafe”."), "{:?}", i.notes);
        assert!(i.notes.iter().any(|n| n.contains("“eduroam” didn't come along (an enterprise network")), "{:?}", i.notes);
        assert!(i.notes.iter().any(|n| n.starts_with("Bluetooth devices and Touch ID")), "{:?}", i.notes);
        // (The backup made first asked for no network's password.)
        assert!(inspect(i.before.as_ref().unwrap()).unwrap().secrets.iter().all(|s| s != "Wi-Fi networks"));
        // No NetworkManager there: said so.
        let i = import(&other, &file, Some("pw"), &on(&k2, &here("/home/b", "thinkpad")), &|_, _| {}, &no).unwrap();
        assert!(i.notes.iter().any(|n| n.contains("no NetworkManager")), "{:?}", i.notes);
    }

    /// A backup of everything brings back only what's chosen (Ben: "maybe
    /// i have an export with everything but i just want to include token
    /// pooler settings/accounts for my import"), the rest left as it is;
    /// and an export holds only what's chosen.
    #[test]
    fn only_the_parts_chosen() {
        let (base, mac) = dirs("parts-mac");
        let (_target, other) = dirs("parts-other");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&mac[0].1).unwrap();
        std::fs::write(mac[0].1.join("terminal.json"), b"{\"font\":14}").unwrap();
        std::fs::write(mac[0].1.join("pool.json"), b"{\"order\":1}").unwrap();
        write_atomic(&mac[0].1.join("pool.vault"), b"pool sealed with key P", 0o600).unwrap();
        write_atomic(&mac[0].1.join("passwords.vault"), b"vault A", 0o600).unwrap();
        let a = Memory::default();
        a.put(secrets::POOL_KEY, b"key P");
        a.put(secrets::PASSWORDS_KEY, b"key A");
        a.put(secrets::GITHUB, b"ghp_token");
        let theirs = Nets(Mutex::new(vec![wifi("Home", Some("hunter22"))]), Vec::new());
        let from = here("/home/ben", "mac");
        let file = base.path().join("all.olo-backup");
        let m = export(&mac, &file, &words("pw"), &Here { system: &NoSystem, keyring: &a, networks: &theirs, origin: from.clone() }, &|_, _| {}, &no).unwrap();
        let parts: Vec<String> = m.parts().into_iter().map(|p| p.0).collect();
        assert_eq!(parts, ["GitHub", "Passwords", "Terminal", "Token Pool", WIFI_PART]);
        assert!(Choice::only(&["Nope".into()], &parts).unwrap_err().contains("“Nope”"));

        // Onto another computer: the Token Pool alone.
        std::fs::create_dir_all(&other[0].1).unwrap();
        std::fs::write(other[0].1.join("terminal.json"), b"{\"font\":11}").unwrap();
        write_atomic(&other[0].1.join("passwords.vault"), b"vault B", 0o600).unwrap();
        let b = Memory::default();
        b.put(secrets::PASSWORDS_KEY, b"key B");
        let ours = Nets::default();
        let only = Choice::only(&["token pool".into()], &parts).unwrap();
        let there = Here { system: &NoSystem, keyring: &b, networks: &ours, origin: here("/home/b", "thinkpad") };
        let i = import_only(&other, &file, Some("pw"), &there, &only, &|_, _| {}, &no).unwrap();
        assert_eq!((i.files, i.secrets), (2, 1));
        assert_eq!(std::fs::read(other[0].1.join("pool.vault")).unwrap(), b"pool sealed with key P");
        assert_eq!(std::fs::read(other[0].1.join("pool.json")).unwrap(), b"{\"order\":1}");
        assert_eq!(b.get(secrets::POOL_KEY).unwrap(), b"key P");
        assert!(other[0].1.join("pool-arrived.json").exists(), "its accounts come in paused");
        // The rest as it was here.
        assert_eq!(std::fs::read(other[0].1.join("terminal.json")).unwrap(), b"{\"font\":11}");
        assert_eq!(std::fs::read(other[0].1.join("passwords.vault")).unwrap(), b"vault B");
        assert_eq!(b.get(secrets::PASSWORDS_KEY).unwrap(), b"key B");
        assert_eq!(b.get(secrets::GITHUB), None);
        assert!(ours.0.lock().unwrap().is_empty(), "no Wi-Fi network");
        // What was here, all of it, saved first.
        let before: Vec<String> = inspect(i.before.as_ref().unwrap()).unwrap().parts().into_iter().map(|p| p.0).collect();
        assert!(before.contains(&"Terminal".to_string()) && before.contains(&"Passwords".to_string()), "{before:?}");

        // An export of Terminal alone: nothing else, no secret, no network.
        let t = export_only(
            &mac,
            &base.path().join("t.olo-backup"),
            &words("pw"),
            &Here { system: &NoSystem, keyring: &a, networks: &theirs, origin: from },
            &Choice::only(&["Terminal".into()], &parts).unwrap(),
            &|_, _| {},
            &no,
        )
        .unwrap();
        assert_eq!(t.parts().into_iter().map(|p| p.0).collect::<Vec<_>>(), ["Terminal"]);
        let raw = std::fs::read(base.path().join("t.olo-backup")).unwrap();
        assert!(t.secrets.is_empty() && !raw.is_empty());
    }

    #[test]
    fn this_computers_parts() {
        let (_base, roots) = dirs("parts-here");
        std::fs::create_dir_all(&roots[0].1).unwrap();
        std::fs::write(roots[0].1.join("terminal.json"), b"{}").unwrap();
        std::fs::write(roots[0].1.join("pool.json"), b"{}").unwrap();
        let parts = parts_here(&roots, &NoSystem);
        let names: Vec<&str> = parts.iter().map(|p| p.0.as_str()).collect();
        // Its apps' files, and what goes only in a sealed backup
        // (DiskBackup's key and its Google sign-in among them).
        assert_eq!(names, ["DiskBackup", "GitHub", "Passwords", "Programs’ Secrets", "Telegram", "Terminal", "Token Pool", WIFI_PART]);
        assert_eq!(parts.iter().find(|p| p.0 == "Terminal").map(|p| (p.1, p.2)), Some((1, 2)));
    }

    #[test]
    fn a_changed_seal_is_found() {
        let key = [7u8; 32];
        let plain: Vec<u8> = (0..(CHUNK * 2 + 100)).map(|i| i as u8).collect();
        let sealed = seal(&key, &plain);
        assert_eq!(unseal(&key, &sealed).unwrap().as_slice(), &plain[..]);
        assert!(unseal(&[8u8; 32], &sealed).is_err(), "another key");
        let mut changed = sealed.clone();
        changed[CHUNK + 100] ^= 1;
        assert!(unseal(&key, &changed).is_err(), "a byte changed");
        assert!(unseal(&key, &sealed[..21 + CHUNK + 16]).is_err(), "cut short at a piece's end");
        assert_eq!(unseal(&key, &seal(&key, b"")).unwrap().as_slice(), b"");
    }

    /// On another computer, displays known only by their port are
    /// another's: their settings stay behind; monitors' come along.
    #[test]
    fn displays_by_port_stay_behind() {
        let json = br#"{"display":{"scale":2.0,"main":"DP-1","outputs":{"eDP-1":{"scale":2.0},"Apple Computer Inc StudioDisplay 0x1D4440B7":{"scale":2.0}}},"tiling":{"modes":[{"workspace":3,"display":"eDP-1","mode":"auto_tiling"},{"workspace":2,"display":"Apple Computer Inc StudioDisplay 0x1D4440B7","mode":"auto_tiling"}]},"newer":{"kept":true}}"#;
        let v: serde_json::Value = serde_json::from_slice(&without_connectors(json).unwrap()).unwrap();
        assert!(v["display"]["main"].is_null());
        assert_eq!(v["display"]["outputs"].as_object().unwrap().keys().collect::<Vec<_>>(), ["Apple Computer Inc StudioDisplay 0x1D4440B7"]);
        assert_eq!(v["tiling"]["modes"].as_array().unwrap().len(), 1);
        assert_eq!(v["newer"]["kept"], true, "what a newer Olo saved comes along");
        assert!(serde_json::from_value::<Settings>(v).is_ok());
        assert_eq!(without_connectors(br#"{"display":{"main":"Dell Inc. DELL S2425HS 8K08534","outputs":{}}}"#), None);
    }

    #[test]
    fn moves_paths_to_the_new_home() {
        assert_eq!(rehome("\"/home/ben\"", "/home/ben", "/home/b").as_deref(), Some("\"/home/b\""));
        assert_eq!(rehome("cd /home/ben/src && ls", "/home/ben", "/home/b").as_deref(), Some("cd /home/b/src && ls"));
        assert_eq!(rehome("/home/benjamin /x/home/ben", "/home/ben", "/home/b"), None);
        assert_eq!(rehome("nothing here", "/home/ben", "/home/b"), None);
        assert_eq!(rehome("/home/ben", "/home/ben", "/home/ben"), None);
    }

    #[test]
    fn refuses_what_isnt_a_backup() {
        let (base, roots) = dirs("bad");
        let junk = base.path().join("junk.olo-backup");
        std::fs::write(&junk, b"not a backup").unwrap();
        assert!(inspect(&junk).is_err());
        // Names that would land outside the roots are not ours.
        assert_eq!(target(&roots, Path::new("config/../../etc/passwd")), None);
        assert_eq!(target(&roots, Path::new("/etc/passwd")), None);
        assert_eq!(target(&roots, Path::new("other/x.json")), None);
        assert_eq!(target(&roots, Path::new("config")), None);
        assert_eq!(target(&roots, Path::new("config/a/b.json")), Some(roots[0].1.join("a/b.json")));
        assert!(left_out("state/screens/agent/x") && left_out("state/backups") && !left_out("state/screensaver.json"));
        // (The Token Pool's Antigravity notice is this computer's own.)
        assert!(left_out("state/pool/agy-notice.json") && !left_out("state/pool-activity.json"));
    }

    #[test]
    fn names_apps() {
        assert_eq!(app_of("config/app_server.json"), "Desktop (Preferences)");
        assert_eq!(app_of("config/terminal.json"), "Terminal");
        assert_eq!(app_of("state/notifications/history.json"), "Notifications");
        assert_eq!(app_of("config/deskcalc.json"), "DeskCalc");
        assert_eq!(app_of("config/some-thing.json"), "Some thing");
    }

    /// The GPUs' tuning, kept by root outside the settings' folders, goes
    /// in a backup and comes back as it was; from another computer, only
    /// what each power mode puts them on, this one's clocks kept.
    #[test]
    fn the_gpus_tuning_comes_along() {
        let (base, roots) = dirs("gpus");
        let no = AtomicBool::new(false);
        std::fs::create_dir_all(&roots[0].1).unwrap();
        std::fs::write(roots[0].1.join("terminal.json"), b"{}").unwrap();
        let mut theirs = Tuning::default();
        theirs.gpus.push(gpu_tuning::GpuTune { pci: "0000:00:02.0".into(), preset: gpu_tuning::Preset::Fastest, min_mhz: Some(1600), ..Default::default() });
        theirs.plan.chosen.insert("balanced/0000:01:00.0".into(), "cooler".into());
        let tuned = Tuned::default();
        *tuned.0.lock().unwrap() = Some(serde_json::to_vec(&theirs).unwrap());
        let k = Memory::default();
        let origin = here("/home/ben", "thinkpad");
        let file = base.path().join("g.olo-backup");
        let m = export(&roots, &file, &Seal::Open, &Here { system: &tuned, keyring: &k, networks: &NoNets, origin: origin.clone() }, &|_, _| {}, &no).unwrap();
        assert!(m.files.iter().any(|f| f.path == GPUS));
        assert!(m.parts().iter().any(|p| p.0 == POWER_PART), "{:?}", m.parts());
        // Here, changed since: put back as it was.
        let here_now = Tuned::default();
        let i = import(&roots, &file, None, &Here { system: &here_now, keyring: &k, networks: &NoNets, origin: origin.clone() }, &|_, _| {}, &no).unwrap();
        assert_eq!(here_now.1.lock().unwrap().as_slice(), [theirs.clone()], "{:?}", i.notes);
        // The same again: nothing to set, no password asked.
        let i = import(&roots, &file, None, &Here { system: &here_now, keyring: &k, networks: &NoNets, origin: origin.clone() }, &|_, _| {}, &no).unwrap();
        assert_eq!(here_now.1.lock().unwrap().len(), 1, "{:?}", i.notes);
        // Another computer: its plan, this one's clocks.
        let mut ours = Tuning::default();
        ours.gpus.push(gpu_tuning::GpuTune { pci: "0000:00:02.0".into(), preset: gpu_tuning::Preset::Cooler, max_mhz: Some(900), ..Default::default() });
        let other = Tuned::default();
        *other.0.lock().unwrap() = Some(serde_json::to_vec(&ours).unwrap());
        let i = import(&roots, &file, None, &Here { system: &other, keyring: &k, networks: &NoNets, origin: here("/home/b", "mac") }, &|_, _| {}, &no).unwrap();
        let set = other.1.lock().unwrap().clone();
        assert_eq!(set.len(), 1);
        assert_eq!((&set[0].gpus, &set[0].plan), (&ours.gpus, &theirs.plan));
        assert!(i.notes.iter().any(|n| n.starts_with("Power: what each power mode")), "{:?}", i.notes);
        // Not allowed (the password dialog dismissed): said, nothing else lost.
        let i = import(&roots, &file, None, &Here { system: &NoSystem, keyring: &k, networks: &NoNets, origin: origin.clone() }, &|_, _| {}, &no).unwrap();
        assert!(i.notes.iter().any(|n| n.starts_with("Power: the GPUs' tuning is as it was here.")), "{:?}", i.notes);
        assert!(i.files > 0);
    }

    /// Deskbar's widgets from another computer: one measuring what this
    /// one hasn't measures its default, each said; what it has, kept.
    #[test]
    fn deskbar_widgets_measure_what_is_here() {
        let mut s = Settings::default();
        let w = |id, measure| olo_protocol::deskbar::Widget::new(id, measure);
        use olo_protocol::deskbar::Measure;
        s.deskbar.widgets = vec![
            w(1, Measure::Gpu { pci: Some("0000:01:00.0".into()) }),
            w(2, Measure::Network { interface: Some("wlp0s20f3".into()), down: true, up: true }),
            w(3, Measure::Space { mount: "/data".into() }),
            w(4, Measure::Cpu { cores: true }),
            w(5, Measure::Disk { device: Some("nvme0n1".into()), read: true, write: false }),
        ];
        let json = serde_json::to_vec(&s).unwrap();
        let here = meters::Sources {
            gpus: vec![("0000:00:02.0".into(), "Intel".into())],
            disks: vec![("nvme0n1".into(), "SSD".into())],
            interfaces: vec![("enp1s0".into(), "Ethernet".into())],
            ..Default::default()
        };
        let (moved, said) = widgets_here(&json, &here).unwrap();
        let s: Settings = serde_json::from_slice(&moved).unwrap();
        let m: Vec<Measure> = s.deskbar.widgets.iter().map(|w| w.measure.clone()).collect();
        assert_eq!(
            m,
            [
                Measure::Gpu { pci: None },
                Measure::Network { interface: None, down: true, up: true },
                Measure::Space { mount: "/".into() },
                Measure::Cpu { cores: true },
                Measure::Disk { device: Some("nvme0n1".into()), read: true, write: false }
            ]
        );
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(said[0].contains("“0000:01:00.0”") && said[0].ends_with("the GPU it started on instead."), "{said:?}");
        // All of it here: nothing to change.
        assert!(widgets_here(&serde_json::to_vec(&s).unwrap(), &here).is_none());
    }

    /// Token Pool's machine-local CA keys/certs/locks/shell helpers must never
    /// be exported into a backup (so CA private keys cannot leak into open
    /// backups or overwrite another machine's proxy trust), while pool.vault
    /// and pool.json are still backed up.
    #[test]
    fn token_pool_ca_keys_and_local_helpers_are_left_out_of_backups() {
        let (_base, roots) = dirs("pool-ca-left-out");
        std::fs::create_dir_all(&roots[0].1).unwrap();
        std::fs::write(roots[0].1.join("pool.json"), b"{}").unwrap();
        std::fs::write(roots[0].1.join("pool-ca.key"), b"PRIVATE-KEY").unwrap();
        std::fs::write(roots[0].1.join("pool-agy-ca.key"), b"AGY-PRIVATE-KEY").unwrap();
        std::fs::write(roots[0].1.join("pool-ca.pem"), b"CERT").unwrap();
        std::fs::write(roots[0].1.join("pool-agy-ca.pem"), b"AGY-CERT").unwrap();
        std::fs::write(roots[0].1.join("pool-ca-bundle.pem"), b"BUNDLE").unwrap();
        std::fs::write(roots[0].1.join("pool-ca.lock"), b"").unwrap();
        std::fs::write(roots[0].1.join("pool-clients.lock"), b"").unwrap();
        std::fs::write(roots[0].1.join("pool-agy.env"), b"HTTPS_PROXY=x\n").unwrap();
        std::fs::write(roots[0].1.join("pool-agy.sh"), b"agy() { :; }\n").unwrap();

        let collected: Vec<String> = collect(&roots).into_iter().map(|(n, _)| n).collect();
        assert!(collected.iter().any(|n| n == "config/pool.json"), "pool.json should be backed up: {collected:?}");
        for forbidden in [
            "config/pool-ca.key",
            "config/pool-agy-ca.key",
            "config/pool-ca.pem",
            "config/pool-agy-ca.pem",
            "config/pool-ca-bundle.pem",
            "config/pool-ca.lock",
            "config/pool-clients.lock",
            "config/pool-agy.env",
            "config/pool-agy.sh",
        ] {
            assert!(!collected.iter().any(|n| n == forbidden), "{forbidden} must never be backed up: {collected:?}");
        }
    }
}
