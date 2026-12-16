//! A service manager's PATH often lacks both Pi and the Node that its shebang needs.
//! Ask the account's shell for PATH alone, never for the rest of its environment.

use std::collections::{HashMap, HashSet};
use std::env;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const SYSTEM: &[&str] = &["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];
const STARTUP: &[&str] = &[".profile", ".bash_profile", ".bash_login", ".bashrc", ".zprofile", ".zshrc", ".zshenv", ".config/fish/config.fish", ".cshrc", ".tcshrc", ".login"];

/// Also look here when the shell needs a terminal or a version manager has no startup script.
pub fn account_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<_> = [".local/bin", ".cargo/bin", ".npm-global/bin", "bin"].map(|dir| home.join(dir)).into();
    let managers = [
        ".local/share/mise/shims",
        ".volta/bin",
        ".asdf/shims",
        ".nodenv/shims",
        ".local/share/fnm/aliases/default/bin",
        ".fnm/aliases/default/bin",
        ".local/share/pnpm",
        ".bun/bin",
        ".nvm/current/bin",
        "/home/linuxbrew/.linuxbrew/bin",
    ];
    dirs.extend(managers.iter().map(|dir| home.join(dir)).filter(|p| p.is_dir()));
    dirs
}

pub(crate) fn find(home: &Path, name: &str) -> Option<PathBuf> {
    let lookup = |dirs: &[PathBuf], tool: &str| dirs.iter().map(|dir| dir.join(tool)).find(|p| p.is_file());
    let dirs = directories(home, None, false);
    let found = lookup(&dirs, name);
    if found.is_none() || (name == "pi" && lookup(&dirs, "node").is_none()) {
        return lookup(&directories(home, None, true), name);
    }
    found
}

/// Private sign-ins pass the installed path here even when they execute a verified open file.
pub(crate) fn path(home: &Path, program: Option<&Path>, screens: Option<PathBuf>) -> String {
    let mut dirs = directories(home, program, false);
    if let Some(last) = screens.filter(|p| usable(p)) {
        dirs.retain(|dir| dir != &last);
        dirs.push(last);
    }
    dirs.iter().filter_map(|d| d.to_str()).collect::<Vec<_>>().join(":")
}

fn usable(dir: &Path) -> bool {
    dir.is_absolute() && dir.to_str().is_some_and(|d| !d.contains(':'))
}

fn directories(home: &Path, program: Option<&Path>, missed: bool) -> Vec<PathBuf> {
    let daemon = env::var_os("PATH").unwrap_or_default();
    let system = |dir: &Path| SYSTEM.iter().any(|p| dir == Path::new(p));
    let mut dirs: Vec<_> = env::split_paths(&daemon).filter(|d| !system(d)).collect();
    // Keep inherited system entries at the end. Otherwise /usr/bin/node would hide
    // the matching Node even when the shell contributed no paths of its own.
    dirs.extend(shell_dirs(home, missed).into_iter().filter(|d| !system(d)));
    if let Some(bin) = program {
        dirs.extend(bin.parent().map(Path::to_owned));
        if let Ok(real) = bin.canonicalize() {
            dirs.extend(real.parent().map(Path::to_owned));
            if let Some(modules) = real.ancestors().find(|p| p.ends_with("lib/node_modules"))
                && let Some(prefix) = modules.parent().and_then(Path::parent)
            {
                dirs.push(prefix.join("bin"));
            }
        }
    }
    dirs.extend(account_bin_dirs(home));
    dirs.extend(env::split_paths(&daemon).filter(|d| system(d)));
    dirs.extend(SYSTEM.iter().map(PathBuf::from));
    let mut seen = HashSet::new();
    dirs.retain(|dir| usable(dir) && seen.insert(dir.clone()));
    dirs
}

struct Sample {
    when: Instant,
    dirs: Vec<PathBuf>,
}

type Samples = HashMap<(PathBuf, String), Arc<Mutex<Option<Sample>>>>;
static SAMPLES: LazyLock<Mutex<Samples>> = LazyLock::new(Mutex::default);

pub(crate) fn forget(home: &Path) {
    SAMPLES.lock().unwrap_or_else(|e| e.into_inner()).retain(|(dir, _), _| dir != home);
}

fn shell_dirs(home: &Path, missed: bool) -> Vec<PathBuf> {
    // SAFETY: getuid takes no arguments.
    let account = crate::accounts::record(unsafe { libc::getuid() });
    if account.as_ref().is_none_or(|a| a.home != home) && !STARTUP.iter().any(|f| home.join(f).is_file()) {
        return Vec::new();
    }
    let shell = crate::harness::login_shell();
    // Only callers for this home and shell wait behind a slow login.
    let slot = SAMPLES.lock().unwrap_or_else(|e| e.into_inner()).entry((home.to_owned(), shell.clone())).or_default().clone();
    let mut sample = slot.lock().unwrap_or_else(|e| e.into_inner());
    let age = Duration::from_secs(if missed { 10 } else { 60 });
    if let Some(current) = &*sample
        && current.when.elapsed() < age
    {
        return current.dirs.clone();
    }
    let dirs = probe(home, Path::new(&shell), account.as_ref().map_or("", |a| &a.name));
    *sample = Some(Sample { when: Instant::now(), dirs: dirs.clone() });
    dirs
}

fn probe(home: &Path, shell: &Path, user: &str) -> Vec<PathBuf> {
    let kind = shell.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let interactive = matches!(kind, "bash" | "brush" | "zsh" | "fish");
    let ask = |interactive: bool| {
        let marker = format!("olo{:016x}", getrandom::u64().ok()?);
        let mut cmd = olo_armada_proto::fds::command(shell);
        cmd.env_clear()
            .current_dir(home)
            .env("HOME", home)
            .env("ZDOTDIR", home)
            .env("SHELL", shell)
            .env("USER", user)
            .env("LOGNAME", user)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env("HISTFILE", "/dev/null")
            .env("SAVEHIST", "0")
            .env("ZSH_DISABLE_COMPFIX", "true")
            .env("TERM", "dumb")
            .env("PATH", env::var_os("PATH").unwrap_or_else(|| SYSTEM.join(":").into()));
        if let Some(tmp) = env::var_os("TMPDIR") {
            cmd.env("TMPDIR", tmp);
        }
        // csh accepts -l only as its sole option. A leading dash in argv[0] also requests login.
        if matches!(kind, "csh" | "tcsh") {
            cmd.arg0(format!("-{kind}"));
        } else {
            cmd.arg("-l");
        }
        if interactive {
            cmd.arg("-i");
            if kind == "fish" {
                cmd.arg("-P");
            }
        }
        let print = match kind {
            "fish" => format!("printf '{marker}%s{marker}' (string join ':' $PATH)"),
            "csh" | "tcsh" => format!("echo \"{marker}${{PATH}}{marker}\""),
            _ => format!("printf '{marker}%s{marker}' \"$PATH\""),
        };
        // Bash and Brush login shells skip .bashrc unless a profile sources it. Also support an
        // account with just .bashrc and no login profile.
        let script = if interactive && matches!(kind, "bash" | "brush") && ![".bash_profile", ".bash_login", ".profile"].iter().any(|f| home.join(f).is_file()) {
            format!("[ ! -f \"$HOME/.bashrc\" ] || . \"$HOME/.bashrc\"\n{print}")
        } else {
            print
        };
        cmd.args(["-c", &script]);
        let mut output = vec![0; 128 * 1024];
        let timeout = Duration::from_secs(if interactive { 2 } else { 1 });
        let (status, len) = crate::probe::run(&mut cmd, &mut output, timeout, &Instant::now).ok()??;
        if !status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output[..len]);
        let (_, tail) = text.split_once(&marker)?;
        let (path, _) = tail.split_once(&marker)?;
        let dirs: Vec<_> = env::split_paths(path).filter(|p| p.is_absolute()).collect();
        (!dirs.is_empty()).then_some(dirs)
    };
    interactive.then(|| ask(true)).flatten().or_else(|| ask(false)).unwrap_or_default()
}
