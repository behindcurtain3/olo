//! The service account owns the program choice. Each new agent keeps its own launch settings.
use super::{ArmadaEngine, CallerContext, CliKind, ResponseData, ServerPush, new_id, now_ms};
use olo_armada_proto::{AuthLevel, Principal, programs::*};
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

type Error = (String, String);
fn error(why: &str) -> Error {
    ("invalid_program".into(), why.into())
}
fn unavailable<Any>(_: Any) -> Error {
    error("Armada could not read or save the program settings.")
}

type Sample = (Target, Option<String>, Option<String>);
#[derive(Default)]
pub(super) struct Programs {
    // A restart invalidates confirmations even if the host has the same account name.
    host: std::sync::OnceLock<String>,
    gate: Mutex<Option<(String, Cancel)>>,
    progress: Mutex<HashMap<CliKind, Operation>>,
    checking: std::sync::atomic::AtomicBool,
    checked: Mutex<HashMap<CliKind, Sample>>,
    failed: Mutex<HashSet<PathBuf>>,
}

fn key(cli: CliKind) -> String {
    format!("program.{}.settings", cli.as_str())
}
fn executable(path: &Path) -> bool {
    path.is_absolute() && path.metadata().is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0) && access(path, libc::X_OK)
}

fn system_tool(name: &str) -> Option<PathBuf> {
    ["/usr/bin", "/bin"].into_iter().map(|dir| Path::new(dir).join(name)).find(|path| executable(path))
}

fn access(path: &Path, mode: i32) -> bool {
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else { return false };
    // SAFETY: name is a live C string.
    unsafe { libc::access(name.as_ptr(), mode) == 0 }
}

fn cli_script_invalid(script: &Path) -> bool {
    !script.is_absolute() || !matches!(script.extension().and_then(|s| s.to_str()), Some("js" | "cjs" | "mjs"))
}

fn check_command(settings: &Settings) -> Result<(), Error> {
    if let Some(bin) = &settings.executable
        && !executable(bin)
    {
        return Err(error("Choose an executable on this host or reset the command."));
    }
    if !settings.prefix.is_empty() {
        let [file] = settings.prefix.as_slice() else { return Err(error("Choose one script for the start command.")) };
        let script = Path::new(file);
        if settings.executable.as_ref().is_none_or(|p| !matches!(p.file_name().and_then(|n| n.to_str()), Some("node" | "nodejs")))
            || cli_script_invalid(script)
            || !script.is_file()
            || !access(script, libc::R_OK)
        {
            return Err(error("Choose a readable script on this host."));
        }
    }
    Ok(())
}

fn validate(cli: CliKind, s: &Settings) -> Result<(), Error> {
    check_command(s)?;
    if !s.prefix.is_empty() && cli != CliKind::Pi
        || s.model.as_deref().is_some_and(|m| m.is_empty() || m.starts_with('-') || m.len() > 256 || m.chars().any(char::is_whitespace))
        || s.effort.is_some_and(|e| !olo_armada_proto::Effort::choices(cli, s.model.as_deref()).contains(&e))
        || s.program_mode && !matches!(cli, CliKind::Claude | CliKind::Antigravity)
        || s.account_mcp && cli != CliKind::Claude
        || (s.sandbox.is_some() || s.ask_person) && cli != CliKind::Codex
        || !matches!(s.sandbox.as_deref(), None | Some("read-only" | "workspace-write"))
        || (s.trust_project || s.pi_folder.is_some()) && cli != CliKind::Pi
        || s.disable_quota && cli != CliKind::Antigravity
    {
        return Err(error("Choose settings supported by this program."));
    }
    if s.pi_folder.as_ref().is_some_and(|p| !p.is_absolute() || !p.is_dir() || !access(p, libc::W_OK | libc::X_OK | libc::R_OK)) {
        return Err(error("Choose a Pi agent folder this account can read and write."));
    }
    let mut keys = HashSet::new();
    for (row, (key, value)) in s.environment.iter().enumerate() {
        let upper = key.to_ascii_uppercase();
        if crate::harness::env_name_refused(key).is_some()
            || !keys.insert(key)
            || ["TOKEN", "KEY", "SECRET", "PASSWORD", "CREDENTIAL", "COOKIE", "AUTH"].iter().any(|k| upper.contains(k))
            || matches!(upper.as_str(), "PI_CODING_AGENT_DIR" | "PATH" | "BASH_ENV" | "ENV" | "NODE_OPTIONS")
            || upper.starts_with("LD_")
            || value.contains(['\n', '\r', '\0'])
            || value.contains("PRIVATE KEY")
            || value.starts_with("sk-")
        {
            return Err(error(&format!("environment[{row}] Remove the protected or duplicate variable. Keep secrets in the Vault.")));
        }
    }
    if s.environment.len() > 64 || serde_json::to_vec(s).map_err(unavailable)?.len() > 32768 || arguments(&quoted(&s.extra)).as_ref() != Ok(&s.extra) || !extra_allowed(cli, &s.extra) {
        return Err(error("Remove unsupported arguments. Armada supplies the model, permissions and session."));
    }
    Ok(())
}

impl ArmadaEngine {
    pub(crate) fn program_settings(&self, cli: CliKind) -> Result<Settings, Error> {
        self.db.get_meta(&key(cli)).map_err(unavailable)?.map(|text| serde_json::from_str(&text).map_err(unavailable)).unwrap_or_else(|| Ok(Settings::default()))
    }

    pub(crate) fn program_command(&self, cli: CliKind) -> Option<(PathBuf, Vec<String>)> {
        let settings = self.program_settings(cli).ok()?;
        check_command(&settings).ok()?;
        let bin = settings.executable.or_else(|| self.agy_auth.detected(cli))?;
        Some((bin, settings.prefix))
    }

    fn program_target(&self, cli: CliKind, revision: u64, installed: Option<String>) -> Target {
        Target { host: self.programs.host.get_or_init(new_id).clone(), user: self.user_name.clone(), cli, recipe: REVISION, revision, installed }
    }

    pub(super) fn program_status_info(&self, cli: CliKind) -> Option<Status> {
        let settings = self.program_settings(cli).ok()?;
        // PATH skips a dangling link or a directory. Neither is a free install destination.
        let detected = self.agy_auth.detected(cli).or_else(|| {
            let paths: &[&str] = if cli == CliKind::Pi { &[".local/bin", ".pi/agent/bin", "bin"] } else { &[".local/bin"] };
            paths.iter().map(|dir| self.home_dir.join(dir).join(cli.as_str())).find(|p| !p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound))
        });
        let command = self.program_command(cli);
        let installed = command.as_ref().and_then(|(p, _)| stamp(p));
        let owned = cli != CliKind::Antigravity
            && settings.executable.is_none()
            && installed.is_some()
            && self.db.get_meta(&format!("program.{}.owned", cli.as_str())).ok().flatten() == installed
            && detected.as_ref().is_some_and(|path| self.managed_launcher(cli, path));
        let issue = if ((settings.executable.is_some() || detected.is_some()) && command.is_none()) || command.as_ref().is_some_and(|(p, _)| !executable(p)) {
            Some("Check the executable in Customize.".into())
        } else {
            None
        };
        let operation = self.programs.progress.lock().unwrap().get(&cli).cloned().or_else(|| {
            let last = self.db.get_meta(&format!("program.{}.last", cli.as_str())).ok()??;
            let receipt: serde_json::Value = serde_json::from_str(&last).ok()?;
            serde_json::from_value(receipt["operation"].clone()).ok()
        });
        let target = self.program_target(cli, settings.revision, installed);
        let checked = self.programs.checked.lock().unwrap();
        let check = checked.get(&cli).filter(|(t, _, _)| t == &target);
        let version = check.and_then(|(_, v, _)| v.clone());
        let issue = issue
            .or_else(|| check.and_then(|(_, _, i)| i.clone()))
            .or_else(|| (!self.skills_written && command.is_none() && check.is_none()).then(|| "Use the host service to check this program.".into()));
        let operation = operation.filter(|op| version.is_none() || op.step != Step::Failed);
        Some(Status { checked: check.is_some() || !self.skills_written, target, detected, custom: settings.executable.is_some(), version, issue, owned, operation })
    }

    // A connection snapshot must not wait for four programs. Publish only changes,
    // including a version failure or a newly available installer prerequisite.
    pub(super) fn discover_programs(&self) {
        use std::sync::atomic::Ordering;
        let Some(engine) = self.self_weak.lock().unwrap().upgrade() else { return };
        if self.programs.checking.swap(true, Ordering::AcqRel) {
            return;
        }
        if std::thread::Builder::new()
            .name("armada-discovery".into())
            .spawn(move || {
                let mut changed = false;
                for cli in ALL {
                    if let Some(mut status) = engine.program_status_info(cli) {
                        let before = status.clone();
                        engine.verify_program(&mut status);
                        changed |= before != status;
                    }
                }
                if changed {
                    engine.refresh_program_skills(false);
                    engine.publish_programs();
                }
                engine.programs.checking.store(false, Ordering::Release);
            })
            .is_err()
        {
            self.programs.checking.store(false, Ordering::Release);
        }
    }

    fn verify_program(&self, status: &mut Status) {
        let cli = status.target.cli;
        if status.operation.as_ref().is_some_and(|op| op.step.active()) {
            return;
        }
        status.checked = true;
        if let Some((bin, args)) = self.program_command(cli) {
            // A development service cannot run an account's installed programs by discovery.
            if !self.skills_written && !bin.starts_with(&self.home_dir) {
                status.issue = Some("Use the host service to check this program.".into());
            } else {
                status.version = self.version(&bin, &args);
                status.issue = status.version.is_none().then(|| VERIFY.into());
            }
        } else if !status.custom && status.detected.is_none() {
            status.issue = self.prerequisites(cli).err().map(str::to_owned);
        }
        self.programs.checked.lock().unwrap().insert(cli, (status.target.clone(), status.version.clone(), status.issue.clone()));
    }

    fn managed_launcher(&self, cli: CliKind, path: &Path) -> bool {
        let Ok(real) = path.canonicalize() else { return false };
        let home = &self.home_dir;
        match cli {
            CliKind::Pi => {
                crate::agy_auth::read_regular_bounded(&home.join(".pi/agent/install/managed-install.json"), 65536)
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .is_some_and(|v| v.as_object().is_some_and(|m| !m.is_empty()))
                    && (path == home.join(".pi/agent/bin/pi") || real.starts_with(home.join(".pi/agent")))
            }
            CliKind::Codex => real.starts_with(home.join(".codex/packages/standalone/releases")),
            CliKind::Claude => real.starts_with(home.join(".local/share/claude")),
            _ => false,
        }
    }

    pub(super) fn agent_program(&self, caller: &CallerContext, request: Request) -> Result<ResponseData, Error> {
        let Some(user) = caller.user.as_ref().filter(|u| caller.principal == Principal::Operator && matches!(u.auth_level, AuthLevel::VerifiedKey { .. } | AuthLevel::LocalPeer { .. })) else {
            return Err(("denied".into(), "Only a verified host operator can manage agent programs.".into()));
        };
        let Request { target, action } = request;
        let save = matches!(action, Action::Save(_));
        let replace = matches!(action, Action::Reinstall);
        let stopping = matches!(action, Action::Stop(_));
        let cli = target.cli;
        if !ALL.contains(&cli) {
            return Err(error("Choose an agent program."));
        }
        let mut status = self.program_status_info(cli).ok_or_else(|| unavailable(()))?;
        let mut settings = self.program_settings(cli)?;
        if status.target.host != target.host
            || status.target.user != target.user
            || (!matches!(action, Action::Stop(_) | Action::Status(_)) && (status.target != target || settings.revision != target.revision))
        {
            return Err(("changed".into(), "The program changed. Refresh and review it again.".into()));
        }
        match action {
            Action::Defaults => {}
            Action::Read => {
                self.verify_program(&mut status);
                if status.version.is_some() {
                    self.refresh_program_skills(false);
                }
            }
            Action::Validate(draft) | Action::Save(draft) => {
                validate(cli, &draft)?;
                if draft.revision != settings.revision {
                    return Err(error("Refresh the settings before saving."));
                }
                if save {
                    let lock = self.programs.gate.lock().unwrap();
                    if lock.is_some() || settings != self.program_settings(cli)? {
                        return Err(error("The program changed. Refresh and review it again."));
                    }
                    settings = draft;
                    settings.revision += 1;
                    self.db.set_meta(&key(cli), Some(&serde_json::to_string(&settings).map_err(unavailable)?)).map_err(unavailable)?;
                    drop(lock);
                    if cli == CliKind::Antigravity && settings.disable_quota {
                        self.quota_ownership_lost(cli);
                    }
                    self.refresh_program_skills(false);
                    status = self.program_status_info(cli).ok_or_else(|| unavailable(()))?;
                    self.verify_program(&mut status);
                    self.publish_programs();
                }
            }
            Action::Install | Action::Reinstall => {
                self.begin_install(&status, replace, &user.handle)?;
                status.operation = self.programs.progress.lock().unwrap().get(&cli).cloned();
            }
            Action::Stop(id) | Action::Status(id) => {
                if status.operation.as_ref().is_none_or(|op| op.id != id) {
                    return Err(error("Refresh the program list."));
                }
                if stopping
                    && let Some((active, stop)) = self.programs.gate.lock().unwrap().as_ref()
                    && active == &id
                {
                    stop.cancel();
                }
            }
        }
        Ok(ResponseData::AgentProgram(Box::new(Editor { status, settings })))
    }

    fn publish_programs(&self) {
        self.broadcast(ServerPush::ProvidersUpdated(self.provider_configs()));
    }
}

fn stamp(path: &Path) -> Option<String> {
    let m = path.metadata().ok()?;
    Some(format!("{}:{}:{}:{}:{}", path.display(), m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

use crate::pool::managed::Cancel;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;

const VERIFY: &str = "The program did not report its version. Check the executable in Customize.";
const DOWNLOAD: &str = "The download failed. Check the host’s connection and try again.";
const INSTALL: &str = "The installer failed. Check the account’s free space and permissions.";
const STOPPED: &str = "Installation stopped.";

impl ArmadaEngine {
    fn command(&self, path: &Path) -> Command {
        let mut cmd = olo_armada_proto::fds::command(path);
        cmd.env_clear()
            .current_dir(&self.home_dir)
            .env("HOME", &self.home_dir)
            .env("USER", &self.user_name)
            .env("LOGNAME", &self.user_name)
            .env("PATH", crate::account_path::path(&self.home_dir, Some(path), None))
            .env("TMPDIR", &self.state_dir)
            .env("TERM", "dumb");
        cmd
    }

    fn version(&self, path: &Path, args: &[String]) -> Option<String> {
        let mut text = [0; 4096];
        let cmd = &mut self.command(path);
        cmd.args(args).arg("--version");
        let (status, n) = crate::probe::run(cmd, &mut text, Duration::from_secs(5), &Instant::now).ok()??;
        if !status.success() || n == text.len() {
            return None;
        }
        std::str::from_utf8(&text[..n])
            .ok()?
            .split_whitespace()
            .map(|s| s.trim_start_matches('v'))
            .find(|s| s.len() < 64 && s.split('.').take(2).filter(|p| p.parse::<u32>().is_ok()).count() == 2 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)))
            .map(str::to_owned)
    }

    fn prerequisites(&self, cli: CliKind) -> Result<(), &'static str> {
        // SAFETY: geteuid and getuid take no arguments.
        if unsafe { libc::geteuid() == 0 || libc::geteuid() != libc::getuid() } {
            return Err("Choose an unprivileged host account.");
        }
        if !self.skills_written || !self.host_sync.release().is_release {
            return Err("Install the release host service to set up agent programs.");
        }
        if !cfg!(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "x86_64"))) {
            return Err("This host cannot run the installer.");
        }
        if cli == CliKind::Claude {
            let free = fs::read_to_string("/proc/meminfo").ok().and_then(|text| text.lines().find_map(|line| line.strip_prefix("MemAvailable:")?.split_whitespace().next()?.parse::<u64>().ok()));
            if free.is_some_and(|kib| kib < 512 * 1024) {
                return Err("Free 512 MB of memory on this host before installing Claude Code.");
            }
        }
        if !access(&self.home_dir, libc::X_OK | libc::W_OK) {
            return Err("Check write access to the account’s home folder.");
        }
        let tools: &[&str] = match cli {
            CliKind::Claude => &["bash", "sha256sum"],
            CliKind::Codex => &["sh", "mktemp", "tar", "awk", "sha256sum"],
            CliKind::Antigravity => &["bash", "sha512sum", "tar", "sed"],
            CliKind::Pi => &["sh"],
            _ => return Err(INSTALL),
        };
        if system_tool("curl").is_none() || tools.iter().any(|tool| system_tool(tool).is_none()) {
            return Err("Install curl, the interpreter and the required system tools on this host.");
        }
        if cli == CliKind::Pi {
            let version = crate::account_path::find(&self.home_dir, "node").filter(|p| executable(p)).and_then(|bin| self.version(&bin, &[]));
            let available = version.as_deref().and_then(|v| {
                let mut pieces = v.split('.');
                Some((pieces.next()?.parse::<u32>().ok()?, pieces.next()?.parse::<u32>().ok()?, pieces.next()?.parse::<u32>().ok()?))
            });
            if available.is_none_or(|v| v < (22, 19, 0)) || !crate::account_path::find(&self.home_dir, "npm").is_some_and(|p| executable(&p)) {
                return Err("Install Node.js 22.19 or later and npm for this account before installing Pi.");
            }
        }
        Ok(())
    }

    fn begin_install(&self, status: &Status, replace: bool, actor: &str) -> Result<(), Error> {
        let cli = status.target.cli;
        if !status.checked || status.custom || status.issue.is_some() || replace != status.detected.is_some() || (replace && !status.owned) {
            return Err(error("Refresh the program list and review the change again."));
        }
        self.prerequisites(cli).map_err(error)?;
        let curl = system_tool("curl").ok_or_else(|| error(DOWNLOAD))?;
        let engine = self.self_weak.lock().unwrap().upgrade().ok_or_else(|| error("The service is stopping."))?;
        let stop = Cancel::new().map_err(unavailable)?;
        let target = status.target.clone();
        let mut gate = self.programs.gate.lock().unwrap();
        if self.program_settings(cli)?.revision != target.revision {
            return Err(error("Refresh the settings before saving."));
        }
        if gate.is_some() {
            return Err(("busy".into(), "Another program is being installed.".into()));
        }
        let id = new_id();
        *gate = Some((id.clone(), stop.clone()));
        self.programs.progress.lock().unwrap().insert(cli, Operation { id: id.clone(), step: Step::Checking, issue: None });
        let actor = actor.to_owned();
        let start = now_ms();
        if std::thread::Builder::new()
            .name("armada-program".into())
            .spawn(move || {
                let progress = |step| {
                    if let Some(op) = engine.programs.progress.lock().unwrap().get_mut(&cli) {
                        op.step = step;
                    }
                    engine.publish_programs();
                };
                progress(Step::Checking);
                let result = engine.install_program(&target, &stop, progress, &curl);
                let step = match result {
                    Ok(_) => Step::Done,
                    Err(STOPPED) => Step::Stopped,
                    Err(_) => Step::Failed,
                };
                let failed_step = engine.programs.progress.lock().unwrap().get(&cli).map(|o| o.step);
                let op = Operation { id, step, issue: result.as_ref().err().map(|s| s.to_string()) };
                let receipt =
                    serde_json::json!({"actor":actor,"cli":cli,"user":target.user,"recipe":target.recipe,"started":start,"ended":now_ms(),"operation":op,"stage":failed_step,"version":result.ok()});
                let _ = engine.db.set_meta(&format!("program.{}.last", cli.as_str()), Some(&receipt.to_string()));
                engine.programs.progress.lock().unwrap().insert(cli, op);
                if let Some(mut status) = engine.program_status_info(cli) {
                    engine.verify_program(&mut status);
                    if step != Step::Done && status.version.is_some() {
                        engine.refresh_program_skills(false);
                    }
                }
                *engine.programs.gate.lock().unwrap() = None;
                engine.publish_programs();
            })
            .is_err()
        {
            *gate = None;
            self.programs.progress.lock().unwrap().remove(&cli);
            return Err(error("The host could not start the installer."));
        }
        Ok(())
    }

    fn install_program(&self, target: &Target, stop: &Cancel, progress: impl Fn(Step), curl: &Path) -> Result<String, &'static str> {
        let cli = target.cli;
        let recipe = recipe(cli).ok_or(INSTALL)?;
        let check = || {
            if stop.wait(None).is_err() {
                return Err(STOPPED);
            }
            let current = self.program_status_info(cli).ok_or(INSTALL)?;
            if current.target != *target || current.custom || current.detected.is_some() != target.installed.is_some() || target.installed.is_some() && !current.owned {
                return Err("The program changed. Refresh and review it again.");
            }
            Ok(())
        };
        check()?;
        let _hold = self.admit_program(cli).map_err(|_| "Finish the account change before installing.")?;
        progress(Step::Download);
        let mut download = self.command(curl);
        download.args(["-q", "-fsSL", "--proto", "=https", "--max-time", "60", recipe.url]);
        let mut bytes = vec![0; 2 * 1024 * 1024];
        let ran = crate::probe::cancellable(&mut download, &mut bytes, Duration::from_secs(65), stop);
        check()?;
        let size = ran.filter(|(s, n)| s.success() && *n > 0 && *n < bytes.len()).ok_or(DOWNLOAD)?.1;
        let script = self.state_dir.join(format!("installer-{}.sh", new_id()));
        let mut file = fs::OpenOptions::new().write(true).mode(0o600).create_new(true).open(&script).map_err(|_| INSTALL)?;
        let run = || {
            file.write_all(&bytes[..size]).map_err(|_| INSTALL)?;
            drop(file);
            let mut interpreter = self.command(&system_tool(recipe.interpreter).ok_or(INSTALL)?);
            if cli == CliKind::Codex {
                interpreter.env("CODEX_NON_INTERACTIVE", "1");
            }
            interpreter.arg(&script);
            progress(Step::Install);
            check()?;
            Ok(crate::probe::cancellable(&mut interpreter, &mut vec![0; 1024 * 1024], Duration::from_secs(300), stop))
        };
        let ran: Result<_, &'static str> = run();
        let _ = fs::remove_file(&script);
        crate::account_path::forget(&self.home_dir);
        let bin = self.agy_auth.detected(cli);
        if stop.wait(None).is_err() {
            return Err(STOPPED);
        }
        if !ran?.is_some_and(|(s, _)| s.success()) {
            return Err(INSTALL);
        }
        progress(Step::Verify);
        let path = bin.ok_or(VERIFY)?;
        let version = self.version(&path, &[]).ok_or(VERIFY)?;
        if self.managed_launcher(cli, &path) {
            self.db.set_meta(&format!("program.{}.owned", cli.as_str()), stamp(&path).as_deref()).map_err(|_| INSTALL)?;
        }
        if stop.wait(None).is_err() {
            return Err(STOPPED);
        }
        progress(Step::Skills);
        self.refresh_program_skills(false);
        Ok(version)
    }
}

impl ArmadaEngine {
    /// Include idle programs and saved accounts. Several programs share the same folder.
    pub(crate) fn refresh_program_skills(&self, startup: bool) -> (bool, Option<String>) {
        if !self.host_sync.enabled() || (!startup && (!self.skills_written || !self.host_sync.release().is_release)) {
            return (false, None);
        }
        let carried = crate::skills::carried(self.screens.bin_dir().is_some());
        let mut places = std::collections::BTreeMap::new();
        let mut include = |cli, folders: Vec<PathBuf>| {
            for path in folders {
                places.entry(path).or_insert(cli);
            }
        };
        for cli in ALL {
            if !startup && self.agy_auth.find_cli_binary(cli).is_none() {
                continue;
            }
            let settings = self.program_settings(cli).unwrap_or_default();
            include(cli, crate::skills::folders(cli, &self.home_dir, |_| None).0);
            include(cli, crate::skills::folders(cli, &self.home_dir, |key| settings.environment.iter().find(|(k, _)| k == key).map(|(_, v)| PathBuf::from(v))).0);
            if self.account_hold(cli).is_some_and(|hold| hold.reason == olo_armada_proto::AccountReason::Managed)
                && let Ok(directory) = self.pool.directory(cli)
            {
                for entry in &directory.accounts {
                    let selection = crate::pool::managed::Selection { cli, generation: directory.generation, id: &entry.id, operation: &entry.id };
                    if let Ok(root) = selection.root(&self.pool, &self.home_dir)
                        && root.is_dir()
                        && !root.is_symlink()
                    {
                        include(cli, vec![crate::pool::managed::skill_folder(cli, &root)]);
                    }
                }
            }
        }
        for agent in self.db.list_stored_agents(None).unwrap_or_default() {
            let m = agent.manifest;
            if m.cli == CliKind::Command || self.account_hold(m.cli).is_some_and(|hold| hold.reason == olo_armada_proto::AccountReason::Managed) {
                continue;
            }
            include(m.cli, crate::skills::folders(m.cli, &self.home_dir, |key| m.env.get(key).filter(|_| !m.env_strip.iter().any(|k| k == key)).map(PathBuf::from)).0);
        }
        let mut changed = false;
        let mut first = None;
        for (folder, cli) in places {
            match crate::skills::install(&folder, &carried) {
                Ok(written) => {
                    self.programs.failed.lock().unwrap().remove(&folder);
                    changed |= !written.is_empty();
                }
                Err(why) => {
                    first.get_or_insert(why);
                    if self.programs.failed.lock().unwrap().insert(folder.clone()) {
                        let line = format!("{} could not update Olo’s skills in {}. Check folder permissions.", cli.display_name(), folder.display());
                        for tree in self.db.list_trees().unwrap_or_default() {
                            let _ = self.emit(&tree.tree_id, None, None, olo_armada_proto::EventKind::DaemonNotice, line.clone(), serde_json::json!({"program":cli,"step":"skills"}), None);
                        }
                    }
                }
            }
        }
        (changed, first)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{person, test_engine};
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_host_refresh_repairs_idle_overrides_once_and_leaves_personal_skills_alone() {
        use crate::skills::{ARMADA, MARKER};
        let dir = super::super::tests::short_test_dir("pr");
        let home = dir.join("home");
        let state = home.join(".local/state/olo-armada");
        let run = dir.join("run");
        std::os::unix::fs::DirBuilderExt::mode(fs::DirBuilder::new().recursive(true), 0o700).create(&run).unwrap();
        fs::create_dir_all(&state).unwrap();
        let engine = ArmadaEngine::open_in(state, dir.join("daemon.sock"), home.clone(), "test".into(), run).unwrap();
        let local = home.join("private");
        let shared = home.join(".agents/skills/olo-agent-armada/SKILL.md");
        fs::create_dir_all(shared.parent().unwrap()).unwrap();
        fs::write(&shared, "personal").unwrap();
        let custom = local.join("skills/olo-agent-armada/SKILL.md");
        let blocked = home.join("other");
        fs::create_dir_all(custom.parent().unwrap()).unwrap();
        fs::write(&custom, MARKER).unwrap();
        fs::write(&blocked, "file in the way").unwrap();
        for (cli, name, root) in [(CliKind::Codex, "CODEX_HOME", &local), (CliKind::Claude, "CLAUDE_CONFIG_DIR", &blocked)] {
            let opts = Settings { environment: vec![(name.into(), root.display().to_string())], ..Default::default() };
            engine.db.set_meta(&key(cli), Some(&serde_json::to_string(&opts).unwrap())).unwrap();
        }
        assert!(engine.refresh_program_skills(true).1.is_some());
        assert_eq!(fs::read_to_string(&custom).unwrap(), ARMADA.text);
        let installed = stamp(&custom);
        fs::remove_file(&blocked).unwrap();
        assert_eq!(engine.refresh_program_skills(true), (true, None));
        assert_eq!(fs::read_to_string(blocked.join("skills/olo-agent-armada/SKILL.md")).unwrap(), ARMADA.text);
        assert_eq!(engine.refresh_program_skills(true), (false, None));
        assert_eq!(stamp(&custom), installed);
        assert_eq!(fs::read_to_string(shared).unwrap(), "personal");
    }

    fn script(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn only_a_complete_download_can_start_the_unattended_installer() {
        let (engine, _dir) = test_engine();
        let home = &engine.home_dir;
        let curl = home.join("fake-download");
        let launcher = home.join(".local/bin/codex");
        engine.agy_auth.override_cli(CliKind::Codex, launcher.clone());
        let target = engine.program_status_info(CliKind::Codex).unwrap().target;
        let stop = Cancel::new().unwrap();
        let run = || engine.install_program(&target, &stop, |_| {}, &curl);
        script(&curl, "#!/bin/sh\necho 'touch \"$HOME/ran\"'\nexit 1\n");
        assert_eq!(run(), Err(DOWNLOAD));
        assert!(!home.join("ran").exists());
        script(
            &curl,
            r#"#!/bin/sh
cat <<'END'
set -eu
test "$CODEX_NON_INTERACTIVE" = 1
touch "$HOME/ran"
test ! -t 0 && test ! -t 1
if (exec </dev/tty) 2>/dev/null; then exit 5; fi
mkdir -p "$HOME/.local/bin" "$HOME/.codex/packages/standalone/releases/fixture"
cd "$HOME/.codex/packages/standalone/releases/fixture"
printf '#!/bin/sh\necho codex-cli 1.2.3\n' > codex
chmod +x codex
ln -s "$PWD/codex" "$HOME/.local/bin/codex"
END
"#,
        );
        fs::create_dir_all(launcher.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("missing", &launcher).unwrap();
        assert!(run().is_err());
        assert_eq!(launcher.read_link().unwrap(), Path::new("missing"));
        assert!(!home.join("ran").exists(), "started an installer over a broken link");
        fs::remove_file(&launcher).unwrap();
        assert_eq!(run().unwrap(), "1.2.3");
        assert!(engine.program_status_info(CliKind::Codex).unwrap().owned);
        assert!(run().is_err(), "a second client used an expired review");
        fs::remove_file(&launcher).unwrap();
        script(&launcher, "#!/bin/sh\necho 1.2.3\n");
        assert!(!engine.program_status_info(CliKind::Codex).unwrap().owned);
        let codex = engine.program_status_info(CliKind::Codex).unwrap().target;
        assert!(engine.agent_program(&person("ana"), Request { target: codex, action: Action::Reinstall }).is_err());
    }

    #[test]
    fn stop_ends_the_download_before_any_installer_runs() {
        let (engine, _dir) = test_engine();
        let home = &engine.home_dir;
        let curl = home.join("download");
        let listener = std::os::unix::net::UnixListener::bind(engine.state_dir.join("signal")).unwrap();
        script(
            &curl,
            "#!/bin/sh\nprintf 'touch \"$HOME/ran\"\\n'\nexec /usr/bin/python3 -c 'import os,socket; s=socket.socket(socket.AF_UNIX); s.connect(os.environ[\"TMPDIR\"]+\"/signal\"); s.recv(1)'\n",
        );
        engine.agy_auth.override_cli(CliKind::Claude, home.join("missing"));
        let target = engine.program_status_info(CliKind::Claude).unwrap().target;
        let stop = Cancel::new().unwrap();
        let cancel = stop.clone();
        let worker = std::thread::spawn(move || {
            use std::io::Read;
            let (mut socket, _) = listener.accept().unwrap();
            cancel.cancel();
            socket.set_read_timeout(Some(Duration::from_secs(75))).unwrap();
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        });
        let result = engine.install_program(&target, &stop, |_| {}, &curl);
        assert_eq!(result, Err(STOPPED));
        worker.join().unwrap();
        assert!(!home.join("ran").exists());
    }

    #[test]
    fn a_saved_start_command_follows_existing_agents_but_other_defaults_do_not() {
        let (engine, _dir) = test_engine();
        let cli = CliKind::Pi;
        let home = &engine.home_dir;
        let launcher = home.join("Agent Programs/node");
        let prefix = home.join("Agent Programs/pi.js");
        script(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/received\"\necho 1.2.3\n");
        fs::write(&prefix, "").unwrap();
        let old = engine.program_status_info(cli).unwrap().target;
        let request = |action| Request { target: old.clone(), action };
        let save = |action| engine.agent_program(&person("ana"), request(action));
        let settings = Settings {
            executable: Some(launcher.clone()),
            prefix: vec![prefix.display().to_string()],
            model: Some("private-model".into()),
            trust_project: true,
            pi_folder: Some(home.clone()),
            ..Default::default()
        };
        assert!(engine.agent_program(&CallerContext::agent("lead"), request(Action::Save(settings.clone()))).is_err());
        for name in ["HOME", "TMPDIR", "SSH_AUTH_SOCK", "OLO_ARMADA_AGENT", "API_TOKEN", "OLO_POOL_URL"] {
            let bad = Settings { environment: vec![(name.into(), "fixture".into())], ..settings.clone() };
            assert!(save(Action::Save(bad)).is_err());
        }
        for flag in ["--", "a prompt", "--model=gpt", "--resume", "--approve", "--session", "--tools"] {
            let bad = Settings { extra: vec![flag.to_owned()], ..settings.clone() };
            assert!(save(Action::Save(bad)).is_err(), "{flag}");
        }
        assert!(save(Action::Validate(settings.clone())).is_ok());
        assert!(!home.join("received").exists(), "typing ran the program");
        let add = |handle: &str| {
            let manifest = olo_armada_proto::AgentManifest::minimal("t", handle, cli, home.to_string_lossy());
            let reply = super::super::tests::ask(&engine, &person("ana"), olo_armada_proto::Request::AgentUpsert { manifest, start_now: false });
            assert!(reply.ok, "{:?}", reply.error);
        };
        add("before");
        save(Action::Save(settings)).unwrap();
        assert!(save(Action::Save(Settings::default())).is_err());
        assert_eq!(engine.program_command(cli).unwrap().0, launcher);
        add("after");
        let before = engine.db.get_agent("t", "before").unwrap().manifest;
        assert!(!before.policy.trust_project && before.model.is_none());
        let after = engine.db.get_agent("t", "after").unwrap().manifest;
        assert!(after.policy.trust_project && !after.policy.full_permissions);
        assert_eq!(after.model.as_deref(), Some("private-model"));
        assert_eq!(Path::new(&after.env["PI_CODING_AGENT_DIR"]), home);
        fs::remove_file(prefix).unwrap();
        assert!(engine.program_command(cli).is_none());
    }

    #[test]
    fn resuming_keeps_the_review_choice_and_explicit_agent_permissions() {
        use crate::harness::{CodexAccount, build_spawn_argv, codex_permissions};
        use olo_armada_proto::AgentManifest;
        for cli in ALL {
            let mut agent = AgentManifest::minimal("tree", "lead", cli, "/work");
            let mut defaults = Settings::default();
            match cli {
                CliKind::Codex => defaults.sandbox = Some("read-only".into()),
                CliKind::Pi => defaults.trust_project = true,
                _ => defaults.program_mode = true,
            }
            defaults.seed(&mut agent);
            let argv = build_spawn_argv(&agent, Some("existing"));
            assert!(argv.iter().any(|s| s == "existing"), "{argv:?}");
            match cli {
                CliKind::Codex => {
                    let (permissions, _) = codex_permissions(&agent, &CodexAccount::NoFile).unwrap();
                    assert_eq!(permissions.sandbox.unwrap().as_str(), Some("read-only"));
                    assert!(argv.iter().any(|s| s.contains("auto_review")));
                    assert!(argv.iter().any(|s| s == "--no-daemon"));
                }
                CliKind::Pi => assert_eq!(argv.iter().filter(|s| *s == "--approve").count(), 1),
                _ => assert!(!argv.iter().any(|s| s == "auto")),
            }

            let mut explicit = AgentManifest::minimal("tree", "lead", cli, "/work");
            explicit.policy.full_permissions = true;
            defaults.seed(&mut explicit);
            assert!(!explicit.policy.program_mode && !explicit.policy.trust_project && explicit.policy.sandbox.is_none());
            let argv = build_spawn_argv(&explicit, Some("existing"));
            if cli == CliKind::Pi {
                assert_eq!(argv.iter().filter(|s| *s == "--approve").count(), 1);
            } else {
                assert!(argv.iter().any(|s| s.starts_with("--dangerously-")), "{argv:?}");
            }
        }
    }
}
