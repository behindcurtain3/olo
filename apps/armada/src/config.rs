//! Cross-platform host configuration & user identity persistence.
//!
//! Stores host entries (including SSH auth method / `op://` references — NEVER
//! raw private keys or sudo passwords!) and the local operator's
//! `{ handle, email, display_name }` under:
//! - Linux: `$XDG_CONFIG_HOME/olo-agent-armada/hosts.json` (or `~/.config/olo-agent-armada/hosts.json`)
//! - macOS: `~/Library/Application Support/Olo Agent Armada/hosts.json`

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How `Olo Agent Armada` authenticates over SSH to a remote host.
/// Raw private keys and passwords are NEVER persisted to disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SshAuth {
    /// Automatically try the SSH agent (Olo Passwords / 1Password / `SSH_AUTH_SOCK`),
    /// then standard `~/.ssh/id_ed25519`, `~/.ssh/id_ecdsa`, and `~/.ssh/id_rsa`.
    #[default]
    Auto,
    /// Use an SSH agent socket (Olo Passwords, 1Password, or `SSH_AUTH_SOCK`),
    /// optionally pinned to a single SHA-256 key fingerprint.
    Agent {
        #[serde(default)]
        key_fingerprint: Option<String>,
    },
    /// Resolve an SSH private key in memory via `op` CLI (`op://VAULT/ITEM[/FIELD]`),
    /// working with both Olo Passwords and 1Password.
    OpRef { reference: String },
    /// Load a local SSH private key file (e.g. `~/.ssh/id_ed25519`).
    KeyFile { path: String },
}

impl SshAuth {
    pub fn summary(&self) -> String {
        match self {
            SshAuth::Auto => olo_kit::words::tr("Auto (SSH Agent or ~/.ssh)").into(),
            SshAuth::Agent { key_fingerprint: Some(fp) } => olo_kit::tr!("SSH Agent ({})", short_fp(fp)),
            SshAuth::Agent { key_fingerprint: None } => olo_kit::words::tr("SSH Agent").into(),
            SshAuth::OpRef { reference } => reference.clone(),
            SshAuth::KeyFile { path } => path.clone(),
        }
    }
}

fn short_fp(fp: &str) -> &str {
    if fp.len() > 18 { &fp[..18] } else { fp }
}

/// Saved connection entry for one remote (or local) `olo-armadad` host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEntry {
    pub id: String,
    pub label: String,
    /// `"local"` for local Unix socket, or `"[ssh://]user@hostname[:22]"`.
    pub address: String,
    /// Legacy optional `op://VAULT/ITEM[/FIELD]` reference (kept for backward compatibility).
    #[serde(default)]
    pub ssh_key_op_ref: Option<String>,
    /// Structured SSH authentication method for remote hosts.
    #[serde(default)]
    pub ssh_auth: SshAuth,
    /// Optional local Unix socket path override for `"local"` hosts.
    #[serde(default)]
    pub socket_path: Option<String>,
    /// Optional SSH admin address (`user@host[:port]`) used during provisioning,
    /// kept so one-click Deprovision can sign in with sudo without re-typing it.
    #[serde(default)]
    pub admin_address: Option<String>,
    /// Provisioning mode recorded by the setup wizard (`"dedicated"` or `"login_user"`).
    #[serde(default)]
    pub setup_mode: Option<String>,
    /// Programs on the host, its agents among them, may ask this desktop for the person's
    /// SSH keys through the terminals they type in, while the app is connected to it: Olo
    /// Passwords on Olo, asking the person first, or the desktop's own SSH agent elsewhere
    /// (the keys channel, `keys_channel.rs`). Off for a host made now
    /// ([`NEW_HOSTS_SSH_KEYS`]; Ben, 2026-12-08: "Off for new hosts; plain words; hosts you
    /// have keep their setting"), till the person turns it on in Edit Host; a host stored
    /// before, which says nothing of it, keeps it on, as it was.
    #[serde(default = "yes")]
    pub ssh_keys: bool,
    /// The agents' account's passwordless sudo here, as this app's last Set Up of the host
    /// found it: Set Up's own is said over the agents' list till the person keeps it or takes
    /// it back (Ben's E5). None where this app hasn't set the host up: nothing is said that
    /// no probe of its saw.
    #[serde(default)]
    pub agents_sudo: AgentsSudo,
    /// The person kept it (Keep It), for this host alone: not said over the list again.
    #[serde(default)]
    pub agents_sudo_kept: bool,
    /// The person chose that agents here run no containers, for this host alone: Set Up's
    /// "Let ACCOUNT run containers" unticked where it was offered. Set Up Again still shows
    /// the box, unticked as the person left it.
    #[serde(default)]
    pub containers_declined: bool,
}

/// The agents' account's passwordless sudo on a host, as Set Up's probe found it. Set Up
/// gives it no more (Ben's E5): with no sandbox, it made every agent there root. What an
/// earlier Set Up gave is said, and taken back at the person's press; a file written by hand
/// is named and left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentsSudo {
    /// None there, or none Set Up can speak of.
    #[default]
    None,
    /// Set Up's own file, read: its text is one a Set Up wrote.
    SetUps,
    /// Set Up's record on the host says a Set Up gave it; the file itself can't be read
    /// without the person's sudo password.
    Recorded,
    /// A file there that no Set Up wrote: left as it is.
    ByHand,
}

impl AgentsSudo {
    /// A Set Up's own, read or recorded: what Take Back… takes back.
    pub fn set_ups(self) -> bool {
        matches!(self, Self::SetUps | Self::Recorded)
    }

    /// What is said of it, where it is said: in Set Up's summary, over the agents' list, in
    /// Manage Hosts. None where there is nothing to say.
    pub fn said(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::SetUps => Some("olo-agent-armada has passwordless sudo here, from an earlier Set Up: with no sandbox, every agent on this host can be root."),
            Self::Recorded => Some("An earlier Set Up gave olo-agent-armada passwordless sudo here, as its record on the host says: while it has it, every agent on this host can be root, with no sandbox."),
            Self::ByHand => Some("/etc/sudoers.d/olo-agent-armada wasn’t written by Set Up, and Set Up leaves it: whatever it lets olo-agent-armada do as root, every agent on this host can do."),
        }
    }
}

/// Whether a host made now lets its programs ask for the person's SSH keys
/// ([`HostEntry::ssh_keys`]): not till the person says so.
pub const NEW_HOSTS_SSH_KEYS: bool = false;

fn yes() -> bool {
    true
}

/// The local host's name where the person has given it none: ours, stored as it is here, in
/// English, and shown in the person's language ([`HostEntry::shown_label`]).
pub const THIS_COMPUTER: &str = "This Computer";

impl HostEntry {
    pub fn is_local(&self) -> bool {
        self.address.trim().eq_ignore_ascii_case("local")
    }

    /// Only the default label of the local host belongs to Olo. A person
    /// can also name a remote host “This Computer” or give this one a name.
    pub fn is_this_computer(&self) -> bool {
        self.is_local() && self.label == THIS_COMPUTER
    }

    /// The host's name as shown: the local host's own default ([`THIS_COMPUTER`], ours) in the
    /// person's language, and any other as it is stored, never translated: a name the person
    /// gave. (A local host the person named "This Computer" by hand is shown in their
    /// language too: the same words, ours.)
    pub fn shown_label(&self) -> String {
        if self.is_this_computer() { olo_kit::words::tr(THIS_COMPUTER).to_owned() } else { self.label.clone() }
    }

    /// Resolve effective SSH authentication method, honoring legacy `ssh_key_op_ref`.
    pub fn effective_ssh_auth(&self) -> SshAuth {
        match &self.ssh_auth {
            SshAuth::Auto => match self.ssh_key_op_ref.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(r) => SshAuth::OpRef { reference: r.to_owned() },
                None => SshAuth::Auto,
            },
            other => other.clone(),
        }
    }

    pub fn auth_summary(&self) -> String {
        if self.is_local() { olo_kit::words::tr("Local Unix socket").into() } else { self.effective_ssh_auth().summary() }
    }
}

/// Local operator identity sent in `Hello` (and saved alongside host entries).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalUserConfig {
    pub handle: String,
    pub email: String,
    pub display_name: String,
}

impl Default for LocalUserConfig {
    fn default() -> Self {
        let user = std::env::var("USER").unwrap_or_else(|_| "operator".into());
        Self { handle: user.clone(), email: String::new(), display_name: user }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClientConfig {
    #[serde(default)]
    pub user: LocalUserConfig,
    #[serde(default)]
    pub hosts: Vec<HostEntry>,
    #[serde(default)]
    pub active_host_id: Option<String>,
    /// Standalone theme override (`"system"`, `"light"`, `"dark"`).
    #[serde(default)]
    pub standalone_theme: Option<String>,
    /// The terminals' look: the text's size, and which of Olo's terminal themes they
    /// are in for light and for dark (none: the look's own, followed). Read as
    /// [`kept_look`] has it: its size always one the terminals draw.
    #[serde(default, deserialize_with = "kept_look")]
    pub terminal: olo_rex_term::settings::TermLook,
    /// The Vault tab's notices of the update that shared a project's Vault with every agent,
    /// closed by this person: each by host, project and the update's time (said once).
    #[serde(default)]
    pub vault_notices_closed: Vec<String>,
    #[serde(default)]
    pub helm_tiles: bool,
    #[serde(default)]
    pub helm_active_only: bool,
    #[serde(default)]
    pub helm_leads: crate::helm::Picks,
}

/// The terminals' look as the file keeps it, its text's size the nearest of those Bigger and
/// Smaller Text give (their least or their most, past them): the one drawn, and the one they
/// step from. A size that isn't a number, or a look that isn't one, is the default's, and the
/// rest of the file is read. (Kept as written past their bounds, a size was drawn at the
/// bound, so the terminal's measuring never matched it and was done again at each of its
/// frames, and Smaller Text stepped down from it unseen; one not a number lost the whole
/// file, every host in it, and the next connection wrote that out.) Not written back here:
/// the file has it so at its next save.
fn kept_look<'de, D: serde::Deserializer<'de>>(d: D) -> Result<olo_rex_term::settings::TermLook, D::Error> {
    use olo_rex_term::settings::{TEXT_SIZES, TermLook};
    let mut kept = serde_json::Value::deserialize(d)?;
    if let Some(look) = kept.as_object_mut()
        && look.get("font_size").is_some_and(|size| !size.is_number())
    {
        look.remove("font_size");
    }
    let mut look = TermLook::deserialize(kept).unwrap_or_default();
    look.font_size = look.font_size.clamp(TEXT_SIZES.0, TEXT_SIZES.1);
    Ok(look)
}

pub fn config_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        PathBuf::from(home).join("Library/Application Support/Olo Agent Armada")
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(xdg).join("olo-agent-armada")
        } else {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
            PathBuf::from(home).join(".config/olo-agent-armada")
        }
    }
}

/// The account's settings file. Never a test's: a test's window keeps its own
/// ([`AppFiles::of_a_test`]), and a test that reaches the account's panics.
pub fn config_path() -> PathBuf {
    account_file(config_dir().join("hosts.json"))
}

pub fn load_config() -> ClientConfig {
    load_config_at(&config_path())
}

/// The settings a window found in its file: read, or none (no file, an empty one, or one of
/// only whitespace, as a first start finds); or a file there that didn't read, which nothing
/// writes over until the person starts fresh ([`put_aside`]). This Computer is among their
/// hosts either way. (A file that didn't read was taken for none, and the start's connection
/// saved This Computer alone over it: a newer build's file, read by an older one, lost every
/// host, found-7.)
pub(crate) struct Settings {
    pub(crate) config: ClientConfig,
    pub(crate) unread: Option<Unread>,
}

/// A settings file there that didn't read: why, and which file it was.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Unread {
    pub(crate) why: Unreadable,
    /// The file as it was found (none where even that couldn't be asked): one put in its
    /// place since, by another window started fresh or the person mending it, is never moved.
    found: Option<Found>,
}

/// Why a settings file there didn't read, as the window says it: in the app's own words,
/// never a value from the file (serde's messages quote what they met, and the file holds
/// addresses, key paths and `op://` references). Lines and columns count from 1, a column in
/// characters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Unreadable {
    /// JSON with a value this build doesn't know (a newer build's kind of sign-in), or one
    /// not of the kind the setting takes.
    Unknown { line: usize, column: usize },
    /// It ends before its JSON does.
    CutOff { line: usize, column: usize },
    /// Text that isn't JSON.
    NotJson { line: usize, column: usize },
    /// Bytes that aren't text (UTF-8).
    NotText { line: usize, column: usize },
    /// The account may not read it.
    NotAllowed,
    /// A folder, not a file.
    AFolder,
    /// The system wouldn't read it.
    NotRead,
}

/// A file as it was found: one with another of these is another file, or changed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Found {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
}

impl Found {
    fn of(meta: &std::fs::Metadata) -> Found {
        use std::os::unix::fs::MetadataExt as _;
        Found { device: meta.dev(), inode: meta.ino(), len: meta.len(), modified: (meta.mtime(), meta.mtime_nsec()) }
    }
}

/// `path` as the person knows it: under their home, `~/…`.
pub(crate) fn shown_path(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|home| !home.as_os_str().is_empty());
    match home.and_then(|home| path.strip_prefix(home).ok().map(|rest| format!("~/{}", rest.display()))) {
        Some(short) => short,
        None => path.display().to_string(),
    }
}

impl Unread {
    /// What the window says of it, `path` its file: where in it, and why.
    pub(crate) fn said(&self, path: &Path) -> String {
        let file = shown_path(path);
        match self.why {
            Unreadable::Unknown { line, column } => olo_kit::tr!("{}, line {}, column {}: a setting this version of Armada doesn’t know. A newer version may have written it.", file, line, column),
            Unreadable::CutOff { line, column } => olo_kit::tr!("{}, line {}, column {}: the file ends there, cut off.", file, line, column),
            Unreadable::NotJson { line, column } => olo_kit::tr!("{}, line {}, column {}: the text there isn’t JSON.", file, line, column),
            Unreadable::NotText { line, column } => olo_kit::tr!("{}, line {}, column {}: the bytes there aren’t text.", file, line, column),
            Unreadable::NotAllowed => olo_kit::tr!("{}: Armada isn’t allowed to read it.", file),
            Unreadable::AFolder => olo_kit::tr!("{}: it’s a folder, not a file.", file),
            Unreadable::NotRead => olo_kit::tr!("{}: the system couldn’t read it.", file),
        }
    }

    /// Its one row's words (a short window's): the file's name and where in it.
    pub(crate) fn short(&self, path: &Path) -> String {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match self.why {
            Unreadable::Unknown { line, column } | Unreadable::CutOff { line, column } | Unreadable::NotJson { line, column } | Unreadable::NotText { line, column } => {
                olo_kit::tr!("{}, line {}, column {} · nothing is saved", name, line, column)
            }
            Unreadable::NotAllowed | Unreadable::AFolder | Unreadable::NotRead => olo_kit::tr!("{} · nothing is saved", name),
        }
    }
}

/// The settings in the file `p` ([`Settings`]).
pub(crate) fn load_settings_at(p: &Path) -> Settings {
    let (config, unread) = match read_settings(p) {
        Ok(config) => (config, None),
        Err(unread) => (ClientConfig::default(), Some(*unread)),
    };
    Settings { config: with_this_computer(config), unread }
}

/// The settings `p` holds: none where there is no file, or it is empty or only whitespace.
fn read_settings(p: &Path) -> Result<ClientConfig, Box<Unread>> {
    use std::io::{ErrorKind, Read as _};
    let unread = |why, found| Err(Box::new(Unread { why, found }));
    let why_not = |e: &std::io::Error| match e.kind() {
        ErrorKind::PermissionDenied => Unreadable::NotAllowed,
        ErrorKind::IsADirectory => Unreadable::AFolder,
        _ => Unreadable::NotRead,
    };
    let file = match std::fs::File::open(p) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(ClientConfig { helm_active_only: true, ..Default::default() }),
        Err(e) => return unread(why_not(&e), std::fs::metadata(p).ok().map(|meta| Found::of(&meta))),
    };
    // (What was read is what was found: the open file's own.)
    let meta = file.metadata().ok();
    let found = meta.as_ref().map(Found::of);
    if meta.is_some_and(|meta| meta.is_dir()) {
        return unread(Unreadable::AFolder, found);
    }
    let mut bytes = Vec::new();
    if let Err(e) = (&file).read_to_end(&mut bytes) {
        return unread(why_not(&e), found);
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(e) => {
            // (Where the first byte that isn't text is: the text before it is.)
            let before = std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default();
            let line = 1 + before.matches('\n').count();
            let column = 1 + before.rsplit('\n').next().unwrap_or_default().chars().count();
            return unread(Unreadable::NotText { line, column }, found);
        }
    };
    if text.trim_matches([' ', '\t', '\n', '\r']).is_empty() {
        return Ok(ClientConfig { helm_active_only: true, ..Default::default() });
    }
    serde_json::from_str(text).or_else(|e| {
        use serde_json::error::Category;
        let line = e.line();
        // (serde's column is in bytes, of the line: the characters to it, the one it ends in
        // counted.)
        let row = text.split('\n').nth(line.saturating_sub(1)).unwrap_or_default();
        let mut end = e.column().min(row.len());
        while !row.is_char_boundary(end) {
            end += 1;
        }
        let column = row[..end].chars().count().max(1);
        unread(
            match e.classify() {
                Category::Data => Unreadable::Unknown { line, column },
                Category::Eof => Unreadable::CutOff { line, column },
                Category::Syntax => Unreadable::NotJson { line, column },
                Category::Io => Unreadable::NotRead,
            },
            found,
        )
    })
}

/// What became of Start Fresh: the file put aside, by the name given.
pub(crate) enum Fresh {
    Aside(PathBuf),
    /// The file there isn't the one read any more (another window started fresh, or it was
    /// mended): nothing was moved.
    Changed,
    /// It couldn't be moved.
    NotMoved(std::io::ErrorKind),
}

/// The settings file `path` that didn't read (`unread`) renamed beside itself, as
/// `hosts.json.unread-N` (the first `N` free from 1): the same file, its bytes, its mode, its
/// owner and its times as they were, never a copy, and never over another; and only while it
/// is still the file that was read.
pub(crate) fn put_aside(path: &Path, unread: &Unread) -> Fresh {
    let now = std::fs::metadata(path).ok().map(|meta| Found::of(&meta));
    if now.is_none() || now != unread.found {
        return Fresh::Changed;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for n in 1..=9999 {
        let aside = path.with_file_name(format!("{name}.unread-{n}"));
        match rename_new(path, &aside) {
            Ok(()) => return Fresh::Aside(aside),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Fresh::NotMoved(e.kind()),
        }
    }
    Fresh::NotMoved(std::io::ErrorKind::AlreadyExists)
}

/// The name [`put_aside`] would give `path` now: the first `.unread-N` free.
pub(crate) fn aside_name(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    (1..=9999).map(|n| path.with_file_name(format!("{name}.unread-{n}"))).find(|aside| std::fs::symlink_metadata(aside).is_err()).unwrap_or_else(|| path.with_file_name(format!("{name}.unread")))
}

/// `from` renamed `to`, never over what is there (`AlreadyExists` then): `renameat2`'s
/// `RENAME_NOREPLACE`; where the file system hasn't that, a second name linked to it (which a
/// name taken refuses) and the first taken away while both are the same file.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _};
    let (f, t) = (std::ffi::CString::new(from.as_os_str().as_bytes())?, std::ffi::CString::new(to.as_os_str().as_bytes())?);
    // SAFETY: two NUL-ended paths, alive for the call.
    if unsafe { libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    if !matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)) {
        return Err(e);
    }
    std::fs::hard_link(from, to)?;
    let (a, b) = (std::fs::symlink_metadata(from)?, std::fs::symlink_metadata(to)?);
    if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
        std::fs::remove_file(from)
    } else {
        // (`from` replaced between the two: the file there is left where it is.)
        let _ = std::fs::remove_file(to);
        Err(std::io::Error::other("the file changed as it was moved"))
    }
}

/// `path`, one of the account's own files (its settings, where Activity saved each item, its
/// Downloads, its known hosts, the cache it opens a host's files from), as the app reaches it.
/// Under test, only where it is in a test's own folder (a test given a home of its own, as
/// `pin_files`' is): a test that reaches the account's files panics. (Every test window
/// saved its made-up hosts over the account's settings as it connected, found-7.)
pub(crate) fn account_file(path: PathBuf) -> PathBuf {
    #[cfg(test)]
    assert!(crate::test_dir::is_a_tests(&path), "a test reached one of the account's files, {}: give it one of its own", path.display());
    path
}

/// The account's files a window of the app keeps as it goes: its settings, and where
/// Activity saved each item. A test's window keeps them in a folder of its own.
pub(crate) struct AppFiles {
    pub(crate) hosts: PathBuf,
    pub(crate) activity_saved: PathBuf,
    /// (A test's window's folder, removed with the window.)
    #[cfg(test)]
    _dir: Option<crate::test_dir::WindowDir>,
}

impl AppFiles {
    /// The account's.
    pub(crate) fn the_accounts() -> AppFiles {
        AppFiles {
            hosts: config_path(),
            activity_saved: account_file(crate::activity_tab::Saved::file_in(&olo_kit::state_dir())),
            #[cfg(test)]
            _dir: None,
        }
    }

    /// Each test window owns a folder unless the test supplies a private
    /// home for several windows to share (`pin_files`).
    #[cfg(test)]
    pub(crate) fn of_a_test() -> AppFiles {
        let (hosts, activity_saved) = (config_dir().join("hosts.json"), crate::activity_tab::Saved::file_in(&olo_kit::state_dir()));
        if crate::test_dir::is_a_tests(&hosts) && crate::test_dir::is_a_tests(&activity_saved) {
            return AppFiles { hosts, activity_saved, _dir: None };
        }
        let dir = crate::test_dir::WindowDir::new();
        AppFiles { hosts: dir.0.join("hosts.json"), activity_saved: dir.0.join("saved.json"), _dir: Some(dir) }
    }
}

/// [`load_config`] of the hosts file `p`: its settings, or none where it didn't read.
pub(crate) fn load_config_at(p: &std::path::Path) -> ClientConfig {
    load_settings_at(p).config
}

/// `cfg` with This Computer among its hosts (the one host where it has none).
fn with_this_computer(mut cfg: ClientConfig) -> ClientConfig {
    for h in &mut cfg.hosts {
        if h.is_local() && (h.label == "This Computer (local)" || h.label == "This Host (local)") {
            h.label = THIS_COMPUTER.into();
        }
    }
    if cfg.hosts.is_empty() {
        cfg.hosts.push(HostEntry {
            id: "local".into(),
            label: THIS_COMPUTER.into(),
            address: "local".into(),
            ssh_key_op_ref: None,
            ssh_auth: SshAuth::Auto,
            socket_path: None,
            admin_address: None,
            setup_mode: None,
            ssh_keys: NEW_HOSTS_SSH_KEYS,
            agents_sudo: AgentsSudo::None,
            agents_sudo_kept: false,
            containers_declined: false,
        });
        cfg.active_host_id = Some("local".into());
    }
    cfg
}

/// `cfg` in place of the settings file `path` (the window's, [`AppFiles`]), whole: written
/// beside it under a name of this write's own, the person's alone from its first byte (or
/// with the mode the file has), and renamed over it. (Every window wrote one `hosts.tmp`,
/// made with the account's default mode: two saving at once could rename the other's bytes
/// in, or find none, and the hosts' addresses and key paths were readable by others for a
/// moment, found-7.)
pub fn save_config_at(path: &Path, cfg: &ClientConfig) -> std::io::Result<()> {
    olo_kit_base::store::write(path, &serde_json::to_vec_pretty(cfg).map_err(std::io::Error::other)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The guard: a test's own file is given back as it is; one of the account's, reached
    /// from a test, panics, saying which. (It had no test: had it stopped asserting, every
    /// test window would save its made-up hosts over the account's settings again unseen,
    /// found-7.)
    #[test]
    #[should_panic(expected = "a test reached one of the account's files, /home/sam/.config/olo-agent-armada/hosts.json: give it one of its own")]
    fn a_file_of_the_accounts_reached_from_a_test_panics() {
        let dir = crate::test_dir::TestDir::new("guard-test");
        assert_eq!(account_file(dir.join("hosts.json")), dir.join("hosts.json"));
        account_file(PathBuf::from("/home/sam/.config/olo-agent-armada/hosts.json"));
    }

    /// A settings file that doesn't read is said where and why, in the app's own words and
    /// never by a value from it, and isn't taken for none: a newer build's kind of sign-in, a
    /// file cut off, bytes that aren't text, text that isn't JSON. None (no file, an empty one,
    /// one of only whitespace) is a first start's: This Computer, nothing held. (Fault: each
    /// read as none, and the start's connection saved This Computer alone over it, every host
    /// lost: found-7.)
    #[test]
    fn a_settings_file_that_doesnt_read_is_said_where_and_why_never_by_its_values() {
        let dir = crate::test_dir::TestDir::new("config-test");
        let path = dir.join("hosts.json");
        // (The place is the end of the kind it doesn't know; line 4 has "ä", two bytes,
        // before it: a column counts characters.)
        let newer = "{\n  \"hosts\": [\n    {\"id\": \"h1\", \"address\": \"sam@lab.example\",\n     \"label\": \"Läb\", \"ssh_auth\": {\"kind\": \"passkey\", \"reference\": \"op://sam-vault/lab/key\"}}\n  ]\n}\n";
        let line4 = newer.lines().nth(3).unwrap();
        let newer_at = line4[..line4.find("passkey").unwrap() + "passkey\"".len()].chars().count();
        // (Cut off: the place is its last character.)
        let cut = "{\"hosts\": [{\"id\": \"h1\", \"address\": \"sam@lab.example\"";
        let cases: [(&[u8], Option<Unreadable>); 8] = [
            (newer.as_bytes(), Some(Unreadable::Unknown { line: 4, column: newer_at })),
            (cut.as_bytes(), Some(Unreadable::CutOff { line: 1, column: cut.chars().count() })),
            (b"{\"hosts\": [],\n \"user\": {\"handle\": \"d\xffna\"}}", Some(Unreadable::NotText { line: 2, column: 23 })),
            (b"hosts = sam@lab.example\n", Some(Unreadable::NotJson { line: 1, column: 1 })),
            (b"", None),
            (b" \n\t\r\n", None),
            (b"{}", None),
            (b"{\"hosts\": [{\"id\": \"h1\", \"label\": \"Lab\", \"address\": \"sam@lab.example\"}]}", None),
        ];
        for (bytes, why) in cases {
            std::fs::write(&path, bytes).unwrap();
            let settings = load_settings_at(&path);
            assert_eq!(settings.unread.as_ref().map(|u| u.why), why, "{:?}", String::from_utf8_lossy(bytes));
            if let Some(unread) = &settings.unread {
                assert_eq!(settings.config.hosts.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["local"], "This Computer, while it doesn't read");
                for said in [unread.said(&path), unread.short(&path)] {
                    assert!(["sam@", "lab.example", "passkey", "op://", "Läb", "d\u{fffd}na"].iter().all(|value| !said.contains(value)), "a value from the file said: {said}");
                }
            }
        }
        std::fs::remove_file(&path).unwrap();
        let none = load_settings_at(&path);
        assert!(none.unread.is_none());
        assert_eq!(none.config.hosts.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["local"]);
    }

    /// Start Fresh puts the file that didn't read aside as the first `hosts.json.unread-N`
    /// free, renamed, its bytes and mode as they were, never over another's; and moves nothing
    /// where the file there isn't the one read any more (another window started fresh, or
    /// it was mended). (Fault: none of it was there: found-7.)
    #[test]
    fn start_fresh_renames_the_file_read_beside_itself_never_over_another() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = crate::test_dir::TestDir::new("config-test");
        let path = dir.join("hosts.json");
        let bytes = b"{\"hosts\": [{\"id\": \"h1\", \"ssh_auth\": {\"kind\": \"passkey\"}}]}";
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::write(dir.join("hosts.json.unread-1"), "kept").unwrap();
        let unread = load_settings_at(&path).unread.expect("it doesn't read");
        let file = std::fs::metadata(&path).unwrap().ino();
        assert_eq!(aside_name(&path), dir.join("hosts.json.unread-2"));
        let Fresh::Aside(aside) = put_aside(&path, &unread) else { panic!("not put aside") };
        assert_eq!(aside, dir.join("hosts.json.unread-2"));
        assert!(!path.exists());
        assert_eq!(std::fs::read(&aside).unwrap(), bytes);
        assert_eq!(std::fs::metadata(&aside).unwrap().ino(), file, "a copy, not the file renamed");
        assert_eq!(std::fs::metadata(&aside).unwrap().permissions().mode() & 0o7777, 0o640);
        assert_eq!(std::fs::read_to_string(dir.join("hosts.json.unread-1")).unwrap(), "kept");

        // (Another file there since: mended by hand, or the other window's fresh start.)
        std::fs::write(&path, bytes).unwrap();
        let unread = load_settings_at(&path).unread.expect("it doesn't read");
        std::fs::write(&path, b"{\"hosts\": []}").unwrap();
        assert!(matches!(put_aside(&path, &unread), Fresh::Changed));
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"hosts\": []}");
        assert!(!dir.join("hosts.json.unread-3").exists());
    }

    #[test]
    fn legacy_hosts_json_loads_with_op_ref_preserved() {
        let json = r#"{
            "id": "h1",
            "label": "Prod",
            "address": "olo-agent-armada@prod.example",
            "ssh_key_op_ref": "op://Team/Key/private key"
        }"#;
        let entry: HostEntry = serde_json::from_str(json).unwrap();
        assert_eq!(entry.effective_ssh_auth(), SshAuth::OpRef { reference: "op://Team/Key/private key".into() });
    }

    /// A host's "Let this host sign in to other hosts with your SSH keys" is off for one made
    /// now (This Computer, made where there is no hosts file yet), and a host stored before,
    /// whose entry says nothing of it, keeps it on as it was (Ben's K1, 2026-12-08).
    #[test]
    fn hosts_made_now_have_ssh_keys_off_and_stored_ones_keep_theirs() {
        let dir = crate::test_dir::TestDir::new("config-test");
        let fresh = load_config_at(&dir.join("hosts.json"));
        assert_eq!(fresh.hosts.iter().map(|h| (h.id.as_str(), h.ssh_keys)).collect::<Vec<_>>(), [("local", false)]);
        let stored = r#"{"hosts":[{"id":"h1","label":"Prod","address":"olo-agent-armada@prod.example"},{"id":"h2","label":"Lab","address":"lab","ssh_keys":false}]}"#;
        std::fs::write(dir.join("hosts.json"), stored).unwrap();
        let kept = load_config_at(&dir.join("hosts.json"));
        assert_eq!(kept.hosts.iter().map(|h| (h.id.as_str(), h.ssh_keys)).collect::<Vec<_>>(), [("h1", true), ("h2", false)]);
    }
}
