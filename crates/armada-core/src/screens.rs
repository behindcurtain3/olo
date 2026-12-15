//! The host's Agent Screens, as the daemon runs them.
//!
//! A screen is one of Olo's real Agent Screens: a headless Olo session of its own on the
//! host, drawn in software, that an agent runs a graphical app or a browser on and a
//! person watches and can take over. Olo's release is under the account
//! (`~/.local/share/olo/desktop`, put there from the app's Agent Screens tab), and its
//! `olo-screen` is what starts, stops, lists and types into screens. The daemon runs that
//! program and nothing of its own: it adds whose a screen is (the agent it was started
//! for: the tree's vault fills into it, and an agent has no more of them than its policy
//! allows), kept in the database by the screen's name.
//!
//! An agent drives its screen with `olo-screen` itself, which is on its PATH
//! ([`ScreenManager::bin_dir`]). The app shows a screen live through Olo's helper on the
//! host (`apps/armada/src/screens_host.rs`), not through the daemon.
//!
//! (Until 2026-12-04 this painted a grey picture with an arrow on it and called it a
//! screen: no session was ever started.)

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use olo_armada_proto::{RemoteScreenInfo, now_ms};
use olo_armada_pty::SuperviseAnswer;
use olo_screen_fill_wire::{Find, MAX_INPUT_BYTES, REFUSED_EXIT, Refusal, Report, Target};
use olo_sync::Mutex;

use crate::db::Db;
use crate::endpoints::Supervisor;

/// How long a listing answers for: what asks for the screens several times in one request
/// (a vault's sync of each) runs the host's program once.
const LISTED_FOR: Duration = Duration::from_millis(800);

/// An older helper never sees a secret pipe or a guarded command.
const GUARDED_FILL: &[u8] = olo_screen_fill_wire::CAPABILITY.as_bytes();

/// What `olo-screen` carries since commit `5fcf3ed2f` (2026-12-08) when it reads per-agent
/// screen state from `OLO_SCREENS_STATE` (`olo_xdg::screens_state_dir`): looked for before
/// putting it on an agent's PATH or listing/driving an agent's screens, since an older build
/// ignores the variable and reads and writes the account's `~/.local/state/olo/screens`.
const ISOLATES_AGENT_SCREENS: &[u8] = b"OLO_SCREENS_STATE";

/// What the host's installed `olo-screen` binary supports, read in one pass over the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ToolCaps {
    guarded_fill: bool,
    isolates_agent_screens: bool,
}

/// Inspect `program` (`desktop/bin/olo-screen`) once for the markers we depend on.
fn inspect_program(program: &Path) -> ToolCaps {
    let Ok(bytes) = std::fs::read(program) else { return ToolCaps::default() };
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    ToolCaps { guarded_fill: has(GUARDED_FILL), isolates_agent_screens: has(ISOLATES_AGENT_SCREENS) }
}

/// Installed `(tag, version)` metadata under `prefix/share/olo` (`release.json` + `version`).
pub fn installed_tag_and_version(prefix: &Path) -> (Option<String>, Option<String>) {
    let release = installed_release(prefix);
    (release.tag, release.version)
}

/// Keep any usable version for the downgrade check, even when the two
/// files disagree. Only an intact record can confirm a new installation.
#[derive(Default)]
pub(crate) struct InstalledRelease {
    pub tag: Option<String>,
    pub version: Option<String>,
    pub repo: Option<String>,
    pub problem: Option<&'static str>,
}

fn metadata_file(path: &Path, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        opened => opened?,
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}

fn installed_release(prefix: &Path) -> InstalledRelease {
    let mut release = InstalledRelease::default();
    if !prefix.join("bin/olo-screen").is_file() {
        return release;
    }
    let share = prefix.join("share/olo");
    let clean = |s: &str| (!s.trim().is_empty() && !s.trim().contains(char::is_control)).then(|| s.trim().to_owned());
    match metadata_file(&share.join("version"), 1024) {
        Ok(None) => {}
        other => {
            release.version = other.ok().flatten().and_then(|bytes| clean(std::str::from_utf8(&bytes).ok()?));
            if release.version.is_none() {
                release.problem = Some("cannot read the Agent Screens version");
            }
        }
    }
    let invalid = "cannot read the Agent Screens release.json";
    let record = match metadata_file(&share.join("release.json"), 64 * 1024) {
        Ok(None) => return release,
        other => other.ok().flatten().and_then(|bytes| serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes).ok()),
    };
    let Some(record) = record else {
        release.problem = Some(invalid);
        return release;
    };
    let mut field = |key: &str| {
        let value = record.get(key)?;
        if value.is_null() {
            return None;
        }
        let text = value.as_str().and_then(clean);
        if text.is_none() {
            release.problem = Some(invalid);
        }
        text
    };
    release.tag = field("tag");
    release.repo = field("repo");
    if let Some(version) = field("version") {
        if release.version.as_ref().is_some_and(|v| *v != version) {
            release.problem = Some("the Agent Screens versions disagree in version and release.json");
        } else {
            release.version = Some(version);
        }
    }
    release
}

/// Human-readable installed release name under `prefix` (`v2026.12.07`, never a raw commit hash).
pub fn installed_release_name(prefix: &Path) -> Option<String> {
    let (tag, version) = installed_tag_and_version(prefix);
    olo_armada_proto::release::format_release_name(tag.as_deref(), version.as_deref())
}

/// One running agent's execution context as [`ScreenManager`] sees it: its run supervisor,
/// runtime folder, per-agent screens state folder, environment overrides, and handle.
pub struct AgentRunScreens<'a> {
    pub supervisor: &'a Supervisor,
    pub run: &'a Path,
    pub screens_state: &'a Path,
    pub screens_env: &'a [(String, String)],
    pub handle: &'a str,
}

pub struct ScreenManager {
    db: Arc<Db>,
    /// Where Olo is on this host, for its screens.
    prefix: PathBuf,
    /// The runtime folder the host's screens are kept in ([`runtime_dir`]).
    runtime: PathBuf,
    listed: Mutex<Option<(Instant, Vec<RemoteScreenInfo>)>>,
    /// What the installed `olo-screen` supports, cached by `(len, modified)`.
    tool_caps: Mutex<Option<((u64, std::time::SystemTime), ToolCaps)>>,
}

/// The runtime folder of the account the daemon runs as, for the account's screens: the
/// one it was given (`XDG_RUNTIME_DIR`: a service of the account's own has it), else, as
/// `olo-screen` itself falls back, the account's `/run/user/UID` where that is there and its
/// own, else a private one on disk. A daemon run as a system service is given none, and
/// what it starts would each have to guess: the daemon says it once, to `olo-screen`, so
/// that a screen it starts for the account is the one the account's own `olo-screen` (over
/// a person's ssh) lists and follows. (Its agents' sockets are elsewhere: [`agents_root`].)
///
/// With neither (a daemon no login ever started), `/var/tmp/olo-runtime-UID` as before, where
/// it is this account's alone; else, where another account made it first, its state folder's
/// `runtime` (`state_dir`).
pub fn runtime_dir(state_dir: &Path) -> PathBuf {
    use std::os::unix::fs::DirBuilderExt as _;
    if let Some(given) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(given);
    }
    // SAFETY: `geteuid()` has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let logins = PathBuf::from(format!("/run/user/{uid}"));
    if own_private_dir(&logins, uid) {
        return logins;
    }
    let own = PathBuf::from(format!("/var/tmp/olo-runtime-{uid}"));
    if std::fs::symlink_metadata(&own).is_err() {
        let _ = std::fs::DirBuilder::new().mode(0o700).create(&own);
    }
    if own_private_dir(&own, uid) {
        return own;
    }
    let state = state_dir.join("runtime");
    let _ = crate::endpoints::make_private_dir(&state);
    state
}

/// The variable a daemon's next build is given its agents' root in ([`agents_root`]).
pub const AGENTS_ROOT_ENV: &str = "OLO_ARMADA_AGENTS_ROOT";

/// Where logind keeps each login's runtime folder (`/run/user/UID`): removed with the
/// account's last login where it doesn't linger.
pub const LOGINS: &str = "/run/user";

/// Where new runs' sockets and runtime folders are made (`…/e/RUN`, `…/r/RUN`): a folder
/// that lasts as long as the daemon and that no other account can make first. Where the
/// build before made them (`handed`, which only its hand-over plan vouches for), for a
/// daemon's next build; else in the runtime folder the daemon was given; else in its state
/// folder. Never in a login's runtime folder or within one, the account lingering or not:
/// anything the account runs can turn its lingering off, with no password (the app's own
/// unit tests did, 2026-12-08), and the folder goes with its last login, every agent's
/// sockets with it (16:38 that day). The daemon doesn't depend on it. (Runs a build before
/// made in a login's folder stay there till they end: [`crate::endpoints::Endpoints`].)
///
/// (One in `/var/tmp` by a name known before, which another account could make first, was
/// refused, and no agent started. Whether the folder chosen is this daemon's own, and its
/// sockets' paths short enough: [`crate::endpoints::Endpoints::new`].)
pub fn agents_root(state_dir: &Path, handed: Option<&Path>) -> PathBuf {
    let given = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    agents_root_in(state_dir, handed, given, Path::new(LOGINS))
}

/// [`agents_root`], the runtime folder given `given` and logins' folders in `logins`.
pub(crate) fn agents_root_in(state_dir: &Path, handed: Option<&Path>, given: Option<PathBuf>, logins: &Path) -> PathBuf {
    let fit = |p: &Path| !within_logins(p, logins) && crate::endpoints::private_dir(p);
    if let Some(handed) = handed.filter(|h| fit(h)) {
        return handed.to_path_buf();
    }
    match given {
        Some(given) if fit(&given) => given.join("olo-armada"),
        _ => state_dir.join("run"),
    }
}

/// Whether `path` is a login's runtime folder or within one (in `logins`, [`LOGINS`]):
/// what goes with that login. (Its links followed: a folder elsewhere that leads into one
/// goes with it as much.)
pub fn within_logins(path: &Path, logins: &Path) -> bool {
    path.starts_with(logins) || std::fs::canonicalize(path).is_ok_and(|p| p.starts_with(logins))
}

/// Whether this account lingers (logind keeps its `/run/user/UID` with nobody signed in):
/// none where nothing says (no logind's folder for it at all).
pub fn account_lingers() -> Option<bool> {
    // SAFETY: `geteuid()` has no preconditions.
    let uid = unsafe { libc::geteuid() };
    Path::new("/var/lib/systemd").exists().then(|| lingers(uid))
}

/// Whether `dir` is a folder of account `uid`'s that only it can enter (not a link).
fn own_private_dir(dir: &Path, uid: libc::uid_t) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_dir() && m.uid() == uid && (m.mode() & 0o077) == 0)
}

/// Whether account `uid` lingers: logind keeps its `/run/user/UID` with nobody signed in.
fn lingers(uid: libc::uid_t) -> bool {
    // (Its own copy of the record: `accounts` says why never `getpwuid`'s.)
    let name = crate::accounts::record(uid).map(|record| record.name);
    name.is_some_and(|name| !name.is_empty() && !name.contains('/') && Path::new("/var/lib/systemd/linger").join(name).exists())
}

/// A screen as `olo-screen list` tells of it (none: one archived, or not one).
fn listed_screen(s: &serde_json::Value) -> Option<RemoteScreenInfo> {
    let name = s["name"].as_str()?.to_owned();
    if s["state"].as_str() == Some("archived") {
        return None;
    }
    Some(RemoteScreenInfo {
        screen_id: name.clone(),
        name: s["title"].as_str().filter(|t| !t.is_empty()).map(str::to_owned).unwrap_or(name),
        width: s["width"].as_u64().unwrap_or(0) as u32,
        height: s["height"].as_u64().unwrap_or(0) as u32,
        scale_pct: (s["scale"].as_f64().unwrap_or(1.0) * 100.0).round() as u32,
        running: s["state"].as_str() == Some("running"),
        assigned_agent: None,
        active_app: None,
        pid: s["pid"].as_u64().map(|pid| pid as u32),
        created_at: s["started"].as_i64().map_or(0, |secs| secs.saturating_mul(1000)),
        runtime: None,
        screens_state: None,
        tree_id: None,
    })
}

/// A name the host's screens take, of what was asked for: letters, digits, '-' and '_'.
pub fn screen_name(asked: &str) -> String {
    let name: String = asked.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' }).collect();
    name.trim_matches('-').to_owned()
}

/// Whether a screen named `name` can be opened in a run's runtime folder `run`: each of its
/// sockets' paths within what a socket may have ([`crate::endpoints::SOCKET_PATH_MAX`]), its
/// session's (`RUN/olo-session-wayland-256.sock`) and its own bus's
/// (`RUN/olo-screens/NAME.bus`); else why not, in words that say what to set. Its agent's
/// own sockets are shorter, and it runs on: an agent is refused only where its own don't fit
/// ([`crate::endpoints::longest_socket_path`]).
pub fn sockets_fit(run: &Path, name: &str) -> Result<(), String> {
    use crate::endpoints::{LONGEST_RUN_SOCKET, SCREENS_DIR, SOCKET_PATH_MAX};
    let session = run.join(LONGEST_RUN_SOCKET);
    let bus = run.join(SCREENS_DIR).join(format!("{name}.bus"));
    let longest = if bus.as_os_str().len() > session.as_os_str().len() { bus } else { session };
    let n = longest.as_os_str().len();
    if n <= SOCKET_PATH_MAX {
        return Ok(());
    }
    Err(format!(
        "the screen `{name}` can't be opened: the longest of its sockets would be {} ({n} bytes), and a socket's path has at most {SOCKET_PATH_MAX}. Its agent runs on. Give the screen a shorter name, or give the daemon a shorter state folder (OLO_ARMADA_STATE_DIR) or a runtime folder of its own that is no login's (XDG_RUNTIME_DIR, such as a service's RuntimeDirectory) and start the agent again",
        longest.display()
    ))
}

/// A program to run and its environment, as a run's supervisor is asked to run it.
pub type RunInRun = (Vec<String>, Vec<(String, String)>);

/// Where Olo's desktop programs for hosts are, for the account of home `home`:
/// `OLO_HOST_DESKTOP` (another place, as Olo's helper for hosts reads it), else
/// `~/.local/share/olo/desktop`.
fn desktop_prefix(home: &Path) -> PathBuf {
    std::env::var_os("OLO_HOST_DESKTOP").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".local/share/olo/desktop"))
}

/// Whether Agent Screens are set up on this host for the account of home `home` and new
/// enough to keep each agent's screens in its own folder ([`ScreenManager::bin_dir`]'s test,
/// with no manager).
pub fn set_up(home: &Path) -> bool {
    let program = desktop_prefix(home).join("bin/olo-screen");
    program.is_file() && inspect_program(&program).isolates_agent_screens
}

impl ScreenManager {
    /// The host's screens, kept in runtime folder `runtime` (the account's: [`runtime_dir`]).
    pub fn new(db: Arc<Db>, home_dir: &Path, runtime: PathBuf) -> Self {
        let prefix = desktop_prefix(home_dir);
        Self { db, prefix, runtime, listed: Mutex::new(None), tool_caps: Mutex::new(None) }
    }

    fn program(&self) -> PathBuf {
        self.prefix.join("bin/olo-screen")
    }

    /// Prefix where Olo's Agent Screens bundle lives (`~/.local/share/olo/desktop` or `OLO_HOST_DESKTOP`).
    pub fn prefix(&self) -> &Path {
        &self.prefix
    }

    /// Whether `bin/olo-screen` exists under [`Self::prefix`].
    pub fn installed(&self) -> bool {
        self.program().is_file()
    }

    pub(crate) fn installed_meta(&self) -> InstalledRelease {
        installed_release(&self.prefix)
    }

    /// Drop cached listings and capability probes (for example after an Agent Screens update).
    pub fn invalidate_caches(&self) {
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.tool_caps.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Plain-words refusal when an installed `olo-screen` predates per-agent screen
    /// isolation, or `None` when it is absent or current.
    pub fn stale_installed(&self) -> Option<String> {
        (self.program().is_file() && !self.isolates_agent_screens()).then(|| self.stale_agent_screens_refusal())
    }

    /// Check that Agent Screens are installed and new enough to keep each agent's screens
    /// in its own folder, returning the plain-words refusal otherwise.
    pub fn require_agent_screens(&self) -> Result<(), String> {
        if !self.program().is_file() {
            return Err("Agent Screens aren’t set up on this host yet: open Olo Agent Armada’s Agent Screens tab and choose Set Up Agent Screens.".into());
        }
        if !self.isolates_agent_screens() {
            return Err(self.stale_agent_screens_refusal());
        }
        Ok(())
    }

    /// Plain-words refusal when the installed Olo on this host predates per-agent screen
    /// isolation and would read and write the account's folder instead.
    pub fn stale_agent_screens_refusal(&self) -> String {
        match installed_release_name(&self.prefix) {
            Some(ver) => format!("Olo on this host ({ver}) keeps every agent's screens in the account's folder: press Update in Olo Agent Armada (or Agent Screens \u{25b8} Update)"),
            None => "Olo on this host keeps every agent's screens in the account's folder: press Update in Olo Agent Armada (or Agent Screens \u{25b8} Update)".into(),
        }
    }

    /// Olo's programs on this host, for an agent's PATH (`olo-screen`, and what it runs
    /// on a screen: `olo-chrome`); none until Agent Screens are set up here with a build
    /// that keeps each agent's screens in its own folder.
    pub fn bin_dir(&self) -> Option<PathBuf> {
        (self.program().is_file() && self.isolates_agent_screens()).then(|| self.prefix.join("bin"))
    }

    /// The runtime folder the host's screens are kept in, for what the daemon runs (an
    /// agent's `XDG_RUNTIME_DIR`).
    pub fn runtime(&self) -> &Path {
        &self.runtime
    }

    /// The host's `olo-screen`, to be run with `args`: Olo's own programs first on its
    /// path, as Olo's helper runs it.
    fn tool(&self, args: &[&str]) -> Result<Command, String> {
        let program = self.program();
        if !program.is_file() {
            return Err("Agent Screens aren’t set up on this host yet: open Olo Agent Armada’s Agent Screens tab and choose Set Up Agent Screens.".into());
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(self.prefix.join("bin")).chain(std::env::split_paths(&path))).unwrap_or(path);
        // (Nothing of the daemon's goes with it, a screen it starts living on: `fds::command`.)
        let mut tool = olo_armada_proto::fds::command(program);
        tool.args(args)
            .env("PATH", path)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env_remove("OLO_SCREENS_STATE")
            .env_remove("OLO_SCREENS_STATE_FOR")
            .stdin(Stdio::null());
        Ok(tool)
    }

    /// Run it, and what it answered: its output, or its own words of why not.
    fn run(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let out = self.tool(args)?.output().map_err(|e| format!("olo-screen: {e}"))?;
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if out.status.success() {
            return Ok(out.stdout);
        }
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if said.is_empty() { format!("olo-screen {} failed", args.first().copied().unwrap_or("")) } else { said })
    }

    /// The host's screens, running and stopped, each with whose it is.
    pub fn list(&self) -> Vec<RemoteScreenInfo> {
        if let Some((at, listed)) = &*self.listed.lock().unwrap_or_else(|e| e.into_inner())
            && at.elapsed() < LISTED_FOR
        {
            return listed.clone();
        }
        let owned = self.db.list_screens().unwrap_or_default();
        // (None: the host couldn't be asked, or has no Olo yet.)
        let answered: Option<Vec<serde_json::Value>> = match self.tool(&["list"]).and_then(|mut tool| tool.output().map_err(|e| e.to_string())) {
            Ok(out) if out.status.success() => serde_json::from_slice(&out.stdout).ok(),
            _ => None,
        };
        let said = answered.clone().unwrap_or_default();
        let mut screens: Vec<RemoteScreenInfo> = said
            .iter()
            .filter_map(|s| {
                let mut info = listed_screen(s)?;
                let kept = owned.iter().find(|o| o.screen_id == info.screen_id);
                info.assigned_agent = kept.and_then(|o| o.assigned_agent.clone());
                if let Some(kept) = kept {
                    info.created_at = kept.created_at;
                }
                Some(info)
            })
            .collect();
        screens.sort_by(|a, b| (!a.running, a.screen_id.as_str()).cmp(&(!b.running, b.screen_id.as_str())));
        // (Whose a screen was is forgotten with the screen, one deleted on the host; a host
        // that couldn't be asked has forgotten nothing.)
        if answered.is_some() {
            for gone in owned.iter().filter(|o| !said.iter().any(|s| s["name"].as_str() == Some(o.screen_id.as_str()))) {
                let _ = self.db.remove_screen(&gone.screen_id);
            }
        }
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), screens.clone()));
        screens
    }

    /// `olo-screen` with `args`, run in an agent's run by its supervisor, its screens
    /// kept in the agent's runtime folder and state environment (`ctx`); given `stdin`
    /// on its input.
    fn run_for(&self, ctx: &AgentRunScreens<'_>, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
        let said = self.call_for(ctx, args, stdin)?;
        if said.code == 0 {
            return Ok(said.stdout);
        }
        let why = said.stderr.trim().to_owned();
        Err(if why.is_empty() { format!("olo-screen {} failed", args.first().copied().unwrap_or("")) } else { why })
    }

    fn call_for(&self, ctx: &AgentRunScreens<'_>, args: &[&str], stdin: Option<&str>) -> Result<SuperviseAnswer, String> {
        self.require_agent_screens()?;
        let program = self.program();
        let mut argv = vec![program.to_string_lossy().into_owned()];
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        let path = format!("{}:/usr/local/bin:/usr/bin:/bin", self.prefix.join("bin").display());
        let mut env = vec![("XDG_RUNTIME_DIR".to_owned(), ctx.run.to_string_lossy().into_owned()), ("PATH".to_owned(), path)];
        env.extend(ctx.screens_env.iter().cloned());
        ctx.supervisor.run(&argv, &env, stdin, Duration::from_secs(60))
    }

    /// What runs Olo's helper for hosts (`olo-rex-link-ID-ARCH`, as the app put it under
    /// the account) in an agent's run (`ctx`): `screen ARGS`, as the agent's own are there.
    pub fn helper_for(&self, ctx: &AgentRunScreens<'_>, home: &Path, helper: &str, args: &[String]) -> Result<RunInRun, String> {
        if helper.is_empty() || helper.contains("..") || !helper.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
            return Err("that isn't Olo's helper".into());
        }
        if args.is_empty() || args.len() > 64 || args.iter().any(|a| a.contains('\0') || a.len() > 4096) {
            return Err("nothing to ask the helper".into());
        }
        let program = home.join(".local/share/olo/rex-link").join(format!("olo-rex-link-{helper}-{}", std::env::consts::ARCH));
        if !program.is_file() {
            return Err("Olo’s helper isn’t on the host: open the Agent Screens tab again.".into());
        }
        let mut argv = vec![program.to_string_lossy().into_owned(), "screen".to_owned()];
        argv.extend(args.iter().cloned());
        let path = format!("{}:/usr/local/bin:/usr/bin:/bin", self.prefix.join("bin").display());
        let mut env = vec![("XDG_RUNTIME_DIR".to_owned(), ctx.run.to_string_lossy().into_owned()), ("PATH".to_owned(), path)];
        env.extend(ctx.screens_env.iter().cloned());
        Ok((argv, env))
    }

    /// The screens of the agent described by `ctx`, each named `NAME@RUN` (its name, and
    /// the run's folder). Returns empty when the installed `olo-screen` predates per-agent
    /// screen isolation, so the account's screens are never listed as any agent's.
    pub fn list_for(&self, ctx: &AgentRunScreens<'_>) -> Vec<RemoteScreenInfo> {
        if !self.isolates_agent_screens() {
            return Vec::new();
        }
        let Some(run_name) = ctx.run.file_name().map(|n| n.to_string_lossy().into_owned()) else { return Vec::new() };
        let Ok(out) = self.run_for(ctx, &["list"], None) else { return Vec::new() };
        let said: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap_or_default();
        said.iter()
            .filter_map(|s| {
                let mut info = listed_screen(s)?;
                info.screen_id = format!("{}@{run_name}", info.screen_id);
                info.assigned_agent = Some(ctx.handle.to_owned());
                info.runtime = Some(ctx.run.to_string_lossy().into_owned());
                info.screens_state = Some(ctx.screens_state.to_string_lossy().into_owned());
                Some(info)
            })
            .collect()
    }

    /// A screen started for an agent, in its run (`ctx`), and a program run on it if one
    /// was asked for. Its name as the agent knows it.
    pub fn create_for(&self, ctx: &AgentRunScreens<'_>, name: &str, width: u32, height: u32, initial_command: Option<Vec<String>>) -> Result<String, String> {
        let name = screen_name(name);
        if name.is_empty() {
            return Err("a screen needs a name (letters, digits, - and _)".into());
        }
        let size = format!("{}x{}", width.clamp(640, 3840), height.clamp(400, 2160));
        self.run_for(ctx, &["start", &name, "--size", &size], None)?;
        if let Some(command) = initial_command.filter(|c| !c.is_empty()) {
            let mut args = vec!["run", name.as_str()];
            args.extend(command.iter().map(String::as_str));
            self.run_for(ctx, &args, None)?;
        }
        Ok(name)
    }

    pub fn stop_for(&self, ctx: &AgentRunScreens<'_>, name: &str) -> Result<(), String> {
        self.run_for(ctx, &["stop", name], None).map(|_| ())
    }

    pub fn get(&self, screen_id: &str) -> Option<RemoteScreenInfo> {
        self.list().into_iter().find(|s| s.screen_id == screen_id)
    }

    /// A screen of the account's started (or one that was stopped, started again), and a
    /// program run on it if one was asked for. (An agent's starts in its run:
    /// [`Self::create_for`].)
    pub fn create(&self, name: String, width: u32, height: u32, initial_command: Option<Vec<String>>) -> Result<RemoteScreenInfo, String> {
        let name = screen_name(&name);
        if name.is_empty() {
            return Err("a screen needs a name (letters, digits, - and _)".into());
        }
        let size = format!("{}x{}", width.clamp(640, 3840), height.clamp(400, 2160));
        self.run(&["start", &name, "--size", &size])?;
        if let Some(command) = initial_command.filter(|c| !c.is_empty()) {
            let mut args = vec!["run", name.as_str()];
            args.extend(command.iter().map(String::as_str));
            self.run(&args)?;
        }
        let mut info = self.get(&name).ok_or_else(|| format!("the screen `{name}` was started and isn’t listed"))?;
        info.assigned_agent = None;
        info.created_at = now_ms();
        let _ = self.db.upsert_screen(&info);
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(info)
    }

    pub fn stop(&self, screen_id: &str) -> Result<RemoteScreenInfo, String> {
        let before = self.get(screen_id).ok_or_else(|| format!("screen `{screen_id}` not found"))?;
        self.run(&["stop", screen_id])?;
        Ok(self.get(screen_id).unwrap_or(RemoteScreenInfo { running: false, pid: None, ..before }))
    }

    pub fn assign(&self, screen_id: &str, agent_handle: Option<String>) -> Result<RemoteScreenInfo, String> {
        let mut info = self.get(screen_id).ok_or_else(|| format!("screen `{screen_id}` not found"))?;
        info.assigned_agent = agent_handle;
        if info.created_at == 0 {
            info.created_at = now_ms();
        }
        let _ = self.db.upsert_screen(&info);
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(info)
    }

    /// Capabilities of the host's installed `olo-screen`, cached by `(len, modified)`.
    fn tool_caps(&self) -> ToolCaps {
        let program = self.program();
        let Ok(meta) = std::fs::metadata(&program) else { return ToolCaps::default() };
        let key = (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH));
        let mut known = self.tool_caps.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((of, caps)) = &*known
            && *of == key
        {
            return *caps;
        }
        let caps = inspect_program(&program);
        *known = Some((key, caps));
        caps
    }

    /// Whether the host's `olo-screen` honours `OLO_SCREENS_STATE` to keep each agent's
    /// screens in its own folder.
    pub fn isolates_agent_screens(&self) -> bool {
        self.tool_caps().isolates_agent_screens
    }

    pub(crate) fn fill_target(&self, ctx: Option<&AgentRunScreens<'_>>, name: &str, find: Option<&Find>, actor: Option<&str>) -> Result<Target, Report> {
        let probe = serde_json::json!({ "find": find, "actor": actor }).to_string();
        self.call_guarded_fill(ctx, &["fill-target", name, &probe], None)
    }

    pub(crate) fn fill_ready(&self, ctx: Option<&AgentRunScreens<'_>>, name: &str, guard: &str, actor: &str) -> Result<(), Report> {
        let pin = serde_json::json!({ "guard": guard, "actor": actor }).to_string();
        self.call_guarded_fill::<Report>(ctx, &["fill-ready", name, &pin], None).map(|_| ())
    }

    pub(crate) fn fill_end(&self, ctx: Option<&AgentRunScreens<'_>>, name: &str, guard: &str) {
        let _ = self.call_guarded_fill::<Report>(ctx, &["fill-end", name, guard], None);
    }

    pub(crate) fn fill_guarded(&self, ctx: Option<&AgentRunScreens<'_>>, name: &str, guard: &str, actor: &str, secret: &str) -> Report {
        if secret.is_empty() || secret.len() > MAX_INPUT_BYTES || secret.chars().any(char::is_control) {
            self.fill_end(ctx, name, guard);
            return Report::refused(Refusal::InvalidInput);
        }
        let pin = serde_json::json!({ "guard": guard, "actor": actor }).to_string();
        let mut report = match self.call_guarded_fill(ctx, &["fill-guarded", name, &pin], Some(secret)) {
            Ok(report) => report,
            Err(report) => {
                self.fill_end(ctx, name, guard);
                report
            }
        };
        // Only the probe may return a field name. After the helper has
        // read a secret, relay only the reason and the count.
        report.focused_name = None;
        report
    }

    /// Only known exit codes and typed replies cross the daemon boundary.
    /// Never relay stderr from a process that has handled a secret.
    fn call_guarded_fill<T: serde::de::DeserializeOwned>(&self, ctx: Option<&AgentRunScreens<'_>>, args: &[&str], secret: Option<&str>) -> Result<T, Report> {
        let unsupported = || Report::refused(Refusal::Unsupported);
        if !self.tool_caps().guarded_fill || ctx.is_some() && self.require_agent_screens().is_err() {
            return Err(unsupported());
        }
        let lost = || if secret.is_some() { Report::refused(Refusal::DeliveryUnknown) } else { unsupported() };
        let (code, stdout) = if let Some(ctx) = ctx {
            let said = self.call_for(ctx, args, secret).map_err(|_| lost())?;
            (said.code, said.stdout.into_bytes())
        } else {
            let mut cmd = self.tool(args).map_err(|_| unsupported())?;
            if secret.is_some() {
                cmd.stdin(Stdio::piped());
            }
            let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| unsupported())?;
            if let (Some(secret), Some(mut input)) = (secret, child.stdin.take()) {
                let _ = input.write_all(secret.as_bytes());
            }
            let said = child.wait_with_output().map_err(|_| lost())?;
            (said.status.code().unwrap_or(-1), said.stdout)
        };
        match code {
            0 => serde_json::from_slice(&stdout).map_err(|_| lost()),
            REFUSED_EXIT => Err(serde_json::from_slice::<Report>(&stdout).ok().filter(|r| r.reason.is_some()).unwrap_or_else(lost)),
            _ => Err(lost()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// No new run's sockets go in a login's runtime folder, lingering or not: not one the
    /// build before handed over, nor one the daemon was given, nor one reached by a link;
    /// those runs go in the state's own folder. A runtime folder that is no login's (a
    /// service's) is used where it is the account's alone; a folder the last build handed
    /// over there too. (The logins' folder is the test's own, in place of `/run/user`.)
    #[test]
    fn no_new_run_is_put_in_a_logins_folder() {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let dir = crate::engine::tests::TestDir::make("olo-roots-", "", usize::MAX, None);
        let (logins, service, state) = (dir.join("user"), dir.join("service"), dir.join("state"));
        let login = logins.join("1002");
        for d in [&login.join("olo-armada"), &service.join("olo-armada"), &state] {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d).unwrap();
        }
        let into_login = dir.join("link");
        std::os::unix::fs::symlink(&login, &into_login).unwrap();
        let own = state.join("run");
        let root = |handed: Option<&Path>, given: &Path| agents_root_in(&state, handed, Some(given.to_path_buf()), &logins);

        assert_eq!(root(None, &login), own, "given a login's folder");
        assert_eq!(root(Some(&login.join("olo-armada")), &login), own, "handed one in a login's folder");
        assert_eq!(root(None, &into_login), own, "given a link into a login's folder");
        assert_eq!(root(None, &service), service.join("olo-armada"));
        assert_eq!(root(Some(&service.join("olo-armada")), &login), service.join("olo-armada"));
        // (A service's folder open to others: not the account's alone.)
        std::fs::set_permissions(&service, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(root(None, &service), own);
    }

    /// A stand-in for Olo on a host, under `home`: an `olo-screen` that keeps its screens
    /// as files beside it, answers `list` as the real one does, and writes what it is
    /// told to type, and how it was told, where a test can read it.
    pub(crate) fn stand_in_olo(home: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = home.join(".local/share/olo/desktop/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let kept = home.join("screens-kept");
        std::fs::create_dir_all(&kept).unwrap();
        let script = format!(
            r#"#!/bin/sh
# (olo-screen type NAME --stdin and OLO_SCREENS_STATE: the words the daemon looks for.)
kept="${{OLO_SCREENS_STATE:-{kept}}}"
mkdir -p "$kept"
case "$1" in
  list)
    printf '['; sep=''
    for f in "$kept"/*.state; do
      [ -e "$f" ] || continue
      name=$(basename "$f" .state)
      printf '%s{{"name":"%s","state":"%s","width":1280,"height":800,"scale":1.0,"title":null}}' "$sep" "$name" "$(cat "$f")"; sep=','
    done
    printf ']\n';;
  start) echo running > "$kept/$2.state"; printf '{{"name":"%s"}}\n' "$2";;
  stop) [ -e "$kept/$2.state" ] || {{ echo "no screen $2" >&2; exit 1; }}; echo stopped > "$kept/$2.state";;
  run) shift; echo "$@" >> "$kept/ran";;
  type)
    echo "$@" >> "$kept/argv"
    [ "$3" = "--stdin" ] && cat > "$kept/$2.typed";;
  *) exit 2;;
esac
"#,
            kept = kept.display()
        );
        let program = bin.join("olo-screen");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        kept
    }
}
