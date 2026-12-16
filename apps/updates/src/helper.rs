//! What needs root and has no daemon to ask. On Fedora: a .repo file
//! written into /etc/yum.repos.d, or one taken away (DNF's daemon has no
//! call for it). On Arch: the system updated, packages removed or put back
//! from pacman's cache, by libalpm (`olo_pacman::alpm`), and old packages
//! taken out of the cache.
//!
//! As root: OS Updates' own program run again through pkexec
//! (`olo-updates --helper`; polkit asks for the password with Olo's
//! agent), handed one request as a JSON line on its input. A .repo
//! request is answered with one line. A change to the packages is one
//! libalpm transaction, held from the review to the commit: the helper
//! takes pacman's lock, works the change out and sends the plan (`Plan`),
//! and waits. The person reviews it; `Go` on its input commits that same
//! transaction, which sends each step and the bytes downloaded as it goes,
//! then how it ended. Each question libalpm asks, from the lists fetched
//! to the commit, is sent as it's asked, and libalpm waits for its answer
//! (a line of its own, `Answer`). Its input closed before `Go` drops the
//! transaction; once committing, it runs to its end.
//!
//! What it says to OS Updates goes on its own channel: the output it was
//! started with, which nothing else is let write to. What else writes to
//! its output (libalpm, a program a hook runs) goes to its error output
//! instead, which OS Updates doesn't read.
//!
//! It checks what it's handed itself: a .repo file's name is a plain name
//! ending .repo, its text a .repo file's (every repository saying where
//! it's from), an existing file never written over; a file taken away is
//! a .repo file directly in the folder, not a link; a cached file is a
//! package's (or its signature) directly in one of pacman.conf's cache
//! folders, or an incomplete package there. The helper holds pacman's
//! lock while it checks and removes files. It skips fresh partial downloads
//! and refuses links. libalpm works on `/` with pacman.conf's settings.
//!
//! Only from the person's own session at the computer, as Olo Doctor's
//! helper. `OLO_UPDATES_HELPER=direct` does it as this user instead: in
//! the folder `OLO_UPDATES_REPOS_DIR` names (tests: `dnf-fake --repos`
//! reads it), and with libalpm in this process on the made-up Arch
//! `OLO_PACMAN_ROOT`; `=off` never.

use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, mpsc},
};

use olo_pacman::alpm::{self, Heard, Planned};
use serde::{Deserialize, Serialize};

pub const REPOS_DIR: &str = "/etc/yum.repos.d";

#[derive(Debug, Serialize, Deserialize)]
enum Request {
    Write { name: String, text: String },
    Remove { path: String },
    Pacman(Pacman),
}

/// A change to pacman's packages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Pacman {
    /// Update everything but these (`pacman -Syu --ignore`).
    Upgrade { held: Vec<String> },
    /// Remove these, and what only they needed (`pacman -Rns`).
    Remove { names: Vec<String> },
    /// Take these files out of pacman's cache.
    Clean { files: Vec<String> },
    /// Install these files of pacman's cache (`pacman -U`): older
    /// versions put back (Undo), the installed one again (Reinstall).
    Install { files: Vec<String> },
}

#[derive(Debug, Serialize, Deserialize)]
enum Reply {
    /// What the change comes to: `Go` (`Down`) commits it.
    Plan(Planned),
    /// A step, the bytes downloaded, or a question (its answer is sent
    /// down: `Down::Answer`).
    Heard(Heard),
    Done(String),
    Failed(String),
    PackageFailure(alpm::Failure),
}

/// What's sent to the helper after its request.
#[derive(Debug, Serialize, Deserialize)]
enum Down {
    /// The plan, reviewed: commit it.
    Go,
    /// The answer to the question asked last (`alpm::Question`'s).
    Answer(i32),
}

/// What the helper says of a change to the packages.
pub enum Said {
    /// What it comes to: the answer, whether to commit it ([`alpm::YES`]).
    Plan(Planned),
    /// A step, or a question: the answer, a question's.
    Heard(Heard),
}

/// Stops a change to the packages from another thread, before the
/// review's Go: the change is dropped, with nothing changed. A commit
/// isn't stopped.
#[derive(Clone, Default)]
pub struct Stop(Arc<std::sync::Mutex<StopState>>);

#[derive(Default)]
struct StopState {
    asked: bool,
    then: Option<Box<dyn FnMut() + Send>>,
}

impl Stop {
    pub fn stop(&self) {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        st.asked = true;
        if let Some(f) = st.then.as_mut() {
            f();
        }
    }

    pub fn asked(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).asked
    }

    /// What stopping does, from now (at once if it was asked already).
    fn then(&self, mut f: impl FnMut() + Send + 'static) {
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if st.asked {
            f();
        }
        st.then = Some(Box::new(f));
    }
}

/// How a pacman request ended: the services still running a library it
/// replaced (to restart), or the bytes it freed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ended {
    pub services: Vec<String>,
    pub freed: u64,
}

enum Way {
    Pkexec,
    Direct(Option<PathBuf>),
    Off(String),
}

fn way() -> Way {
    match std::env::var("OLO_UPDATES_HELPER").as_deref() {
        Ok("direct") => Way::Direct(std::env::var("OLO_UPDATES_REPOS_DIR").ok().filter(|d| !d.is_empty()).map(PathBuf::from)),
        Ok("off") => Way::Off("Changing the system is turned off here (OLO_UPDATES_HELPER).".into()),
        _ if olo_system::dnf::real() && std::env::var_os("OLO_PACMAN_ROOT").is_none() && olo_system::env::at_the_computer() => Way::Pkexec,
        _ => Way::Off("The system is changed only from the session at the computer.".into()),
    }
}

/// The folder repository files are written to and taken from: the
/// system's, or a test's (`OLO_UPDATES_HELPER=direct`).
pub fn repos_dir() -> PathBuf {
    match way() {
        Way::Direct(Some(dir)) => dir,
        _ => PathBuf::from(REPOS_DIR),
    }
}

/// Write `/etc/yum.repos.d/NAME` with `text`; where it went.
pub fn write_repo(name: &str, text: &str) -> Result<String, String> {
    ask(Request::Write { name: name.to_owned(), text: text.to_owned() })
}

/// Take away the .repo file at `path`.
pub fn remove_repo(path: &str) -> Result<(), String> {
    ask(Request::Remove { path: path.to_owned() }).map(|_| ())
}

fn ask(request: Request) -> Result<String, String> {
    ask_hearing(request, &mut |_| alpm::NO, &Stop::default())
}

/// Change the packages, as root: the plan, each step and each question to
/// `hear`, which answers whether to commit the plan and each question;
/// `stop` drops it before it's committed. How it ended.
pub fn pacman(what: Pacman, hear: &mut dyn FnMut(Said) -> i32, stop: &Stop) -> Result<Ended, String> {
    let r = ask_hearing(Request::Pacman(what), hear, stop)?;
    serde_json::from_str(&r).map_err(|e| format!("The helper’s answer couldn’t be read: {e}"))
}

/// `request` carried out as root (or as a test has it), what's said and
/// asked on the way to `hear`; `stop` closes the helper's input, which it
/// takes as Stop.
fn ask_hearing(request: Request, hear: &mut dyn FnMut(Said) -> i32, stop: &Stop) -> Result<String, String> {
    match way() {
        Way::Off(why) => Err(why),
        Way::Direct(dir) => match request {
            Request::Pacman(what) => {
                let root = PathBuf::from(std::env::var_os("OLO_PACMAN_ROOT").unwrap_or_else(|| "/".into()));
                carry_out_pacman(&root, what, hear, stop).map_err(crate::review::failure_words)
            }
            r => match dir {
                Some(dir) => carry_out(&dir, r),
                None => Err("OLO_UPDATES_HELPER=direct needs OLO_UPDATES_REPOS_DIR.".into()),
            },
        },
        Way::Pkexec => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            // An upgrade replaced the program under us: its new self is at
            // the same path.
            let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
            let mut child = Command::new("pkexec")
                .arg("--disable-internal-agent")
                .arg(&exe)
                .arg("--helper")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("pkexec couldn’t be started: {e}"))?;
            let mut line = serde_json::to_string(&request).map_err(|e| e.to_string())?;
            line.push('\n');
            let mut first = child.stdin.take();
            if let Some(i) = first.as_mut() {
                i.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
            }
            // (Stop closes it, from whichever thread.)
            let input = Arc::new(std::sync::Mutex::new(first));
            let closing = input.clone();
            stop.then(move || drop(closing.lock().unwrap_or_else(|e| e.into_inner()).take()));
            let down = |d: Down| {
                if let Some(i) = input.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    let mut l = serde_json::to_string(&d).unwrap_or_default();
                    l.push('\n');
                    let _ = i.write_all(l.as_bytes()).and_then(|()| i.flush());
                }
            };
            let (tx, rx) = mpsc::channel::<String>();
            let reader = child.stdout.take().map(|out| {
                std::thread::spawn(move || {
                    for l in std::io::BufReader::new(out).lines() {
                        let Ok(l) = l else { break };
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                })
            });
            let mut answer = None;
            for l in rx {
                match serde_json::from_str::<Reply>(l.trim()) {
                    Ok(Reply::Plan(p)) => {
                        // (Stopping: no, without asking.)
                        if !stop.asked() && hear(Said::Plan(p)) == alpm::YES {
                            down(Down::Go);
                        } else {
                            stop.stop();
                        }
                    }
                    Ok(Reply::Heard(Heard::Asked(q))) => {
                        let answer = hear(Said::Heard(Heard::Asked(q)));
                        down(Down::Answer(answer));
                    }
                    Ok(Reply::Heard(h)) => {
                        hear(Said::Heard(h));
                    }
                    Ok(end) => answer = Some(end),
                    Err(_) => {}
                }
            }
            drop(input.lock().unwrap_or_else(|e| e.into_inner()).take());
            if let Some(r) = reader {
                let _ = r.join();
            }
            let status = child.wait().map_err(|e| e.to_string())?;
            match answer {
                Some(Reply::Done(s)) => Ok(s),
                Some(Reply::Failed(e)) => Err(e),
                Some(Reply::PackageFailure(f)) => Err(crate::review::failure_words(f)),
                // pkexec: 126 refused, 127 not authorized or cancelled.
                _ if matches!(status.code(), Some(126 | 127)) => Err("Not allowed (authentication was refused or cancelled).".into()),
                _ => Err("The helper didn’t answer.".into()),
            }
        }
    }
}

/// Change the packages under `root` (`/`: this computer), as root: one
/// libalpm transaction, its plan to `hear` (which says whether to commit
/// it), and each step and question; `stop`, asked before then, drops it.
fn carry_out_pacman(root: &Path, what: Pacman, hear: &mut dyn FnMut(Said) -> i32, stop: &Stop) -> Result<String, alpm::Failure> {
    let config = olo_pacman::Config::read(root).map_err(|e| format!("pacman.conf: {e}"))?;
    if let Pacman::Clean { files } = &what {
        let _lock = CacheLock::take(&config.db_path)?;
        let mut freed = 0;
        for f in files {
            let p = Path::new(f);
            let size = if olo_pacman::care::package_part(p) && p.parent().is_some_and(|d| config.cache_dirs.contains(&d.to_path_buf())) {
                match olo_pacman::care::stale_part(p, std::time::SystemTime::now()) {
                    Ok(Some(size)) => size,
                    Ok(None) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(format!("{f}: {e}").into()),
                }
            } else {
                if !in_cache(&config.cache_dirs, f)? {
                    continue;
                }
                p.symlink_metadata().map_err(|e| format!("{f}: {e}"))?.len()
            };
            std::fs::remove_file(p).map_err(|e| format!("{f}: {e}"))?;
            freed += size;
        }
        return serde_json::to_string(&Ended { services: Vec::new(), freed }).map_err(|e| e.to_string().into());
    }
    if let Pacman::Install { files } = &what {
        if files.is_empty() {
            return Err("Nothing to install.".to_owned().into());
        }
        for f in files {
            // (A package, not its signature; there to install.)
            if f.ends_with(".sig") || !in_cache(&config.cache_dirs, f)? {
                return Err(format!("{f} isn’t a package in pacman’s cache.").into());
            }
        }
    }
    // The services running what was replaced before it runs, so those it
    // leaves stale are told apart from an earlier update's (this
    // computer's only: a test's made-up Arch has no services).
    let proc = Path::new("/proc");
    let here = root == Path::new("/");
    let before = if here { olo_pacman::care::stale_mappings(proc) } else { Default::default() };
    let mut t = alpm::Transaction::open(root, &config)?;
    let planned = match what {
        Pacman::Upgrade { held } => {
            t.sync(&mut |h| hear(Said::Heard(h)))?;
            t.upgrade(&held, &mut |h| hear(Said::Heard(h)))?
        }
        Pacman::Remove { names } => {
            if names.is_empty() {
                return Err("Nothing to remove.".to_owned().into());
            }
            t.remove(&names, &mut |h| hear(Said::Heard(h)))?
        }
        Pacman::Install { files } => t.install(&files.iter().map(PathBuf::from).collect::<Vec<_>>(), &mut |h| hear(Said::Heard(h)))?,
        Pacman::Clean { .. } => unreachable!(),
    };
    let can = planned.ok && !planned.changes.is_empty();
    let problems = if planned.problems.is_empty() && !can { "Nothing to change.".to_owned() } else { planned.problems.join("\n") };
    // The plan reviewed; dropped (and pacman's lock let go) unless it's to
    // be carried out.
    if hear(Said::Plan(planned)) != alpm::YES || !can || stop.asked() {
        return Err(if can { alpm::STOPPED.to_owned() } else { problems }.into());
    }
    t.commit_update(&mut |h| hear(Said::Heard(h)))?;
    drop(t);
    let services = if here { olo_pacman::care::stale_since(&before, proc) } else { Vec::new() };
    serde_json::to_string(&Ended { services, freed: 0 }).map_err(|e| e.to_string().into())
}

/// pacman and libalpm take the database lock by creating this file
/// exclusively. Keep it until the last removal, including on early returns.
struct CacheLock {
    path: PathBuf,
    file: std::fs::File,
}

impl CacheLock {
    fn take(db: &Path) -> Result<Self, String> {
        let path = db.join("db.lck");
        let file = std::fs::File::create_new(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => alpm::LOCKED.to_owned(),
            _ => format!("{}: {e}", path.display()),
        })?;
        Ok(Self { path, file })
    }
}

impl Drop for CacheLock {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(held), Ok(here)) = (self.file.metadata(), self.path.symlink_metadata())
            && (held.dev(), held.ino()) == (here.dev(), here.ino())
            && let Err(e) = std::fs::remove_file(&self.path)
        {
            tracing::warn!("could not release {}: {e}", self.path.display());
        }
    }
}

/// Whether `f` is a package's file (or its signature) directly in one of
/// pacman's cache folders, a plain file there (never a link followed);
/// false where it's gone. Anything else is refused.
fn in_cache(cache_dirs: &[PathBuf], f: &str) -> Result<bool, String> {
    let p = Path::new(f);
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let package = olo_pacman::care::package_file(name.strip_suffix(".sig").unwrap_or(name)).is_some();
    if !package || !p.parent().is_some_and(|d| cache_dirs.iter().any(|c| c == d)) {
        return Err(format!("{f} isn’t a package in pacman’s cache."));
    }
    let meta = match p.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{f}: {e}")),
    };
    if !meta.file_type().is_file() {
        return Err(format!("{f} isn’t a plain file."));
    }
    Ok(true)
}

/// Whether `name` is a plain .repo file's name.
fn good_name(name: &str) -> bool {
    name.ends_with(".repo") && name.len() <= 200 && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._:+-@".contains(c))
}

/// Do what's asked, in `dir`.
fn carry_out(dir: &Path, request: Request) -> Result<String, String> {
    match request {
        Request::Pacman(_) => Err("Not a repository’s request.".into()),
        Request::Write { name, text } => {
            if !good_name(&name) {
                return Err(format!("“{name}” isn’t a .repo file’s name."));
            }
            crate::repos::parse_repo_file(&text)?;
            let path = dir.join(&name);
            if path.symlink_metadata().is_ok() {
                return Err(format!("{} is there already.", path.display()));
            }
            let tmp = dir.join(format!(".{name}.olo-new"));
            {
                use std::os::unix::fs::OpenOptionsExt;
                let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
                f.write_all(text.as_bytes()).and_then(|()| f.sync_all()).map_err(|e| {
                    let _ = std::fs::remove_file(&tmp);
                    format!("{}: {e}", tmp.display())
                })?;
            }
            std::fs::rename(&tmp, &path).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("{}: {e}", path.display())
            })?;
            Ok(path.display().to_string())
        }
        Request::Remove { path } => {
            let p = Path::new(&path);
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if p.parent() != Some(dir) || !good_name(name) {
                return Err(format!("{path} isn’t a .repo file in {}.", dir.display()));
            }
            let meta = p.symlink_metadata().map_err(|e| format!("{path}: {e}"))?;
            if !meta.file_type().is_file() {
                return Err(format!("{path} isn’t a plain file."));
            }
            std::fs::remove_file(p).map_err(|e| format!("{path}: {e}"))?;
            Ok(path)
        }
    }
}

/// `olo-updates --helper`: one request on its input, as root, answered
/// (a change to the packages step by step, `Go` and its questions'
/// answers read from its input; its input closing is Stop).
pub fn serve() -> std::process::ExitCode {
    let mut line = String::new();
    let mut input = std::io::BufReader::new(std::io::stdin());
    if input.read_line(&mut line).is_err() {
        return std::process::ExitCode::FAILURE;
    }
    // Its own channel to OS Updates: the output it was started with, kept
    // apart (and from the programs it starts); its output from now on is
    // its error output, where whatever else is written there goes.
    // SAFETY: descriptors of this process's own; the copy is owned below.
    let channel = unsafe { libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3) };
    // SAFETY: as above.
    if channel < 0 || unsafe { libc::dup2(2, 1) } < 0 {
        return std::process::ExitCode::FAILURE;
    }
    // SAFETY: the copy just made, which nothing else holds.
    let channel = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(channel) };
    let send = |r: &Reply| {
        let mut out = &channel;
        let _ = writeln!(out, "{}", serde_json::to_string(r).unwrap_or_default());
    };
    let result = match serde_json::from_str::<Request>(line.trim()) {
        Ok(Request::Pacman(what)) => {
            let stop = Stop::default();
            let s = stop.clone();
            let (downs, down) = mpsc::channel::<Down>();
            std::thread::spawn(move || {
                let mut line = String::new();
                while matches!(input.read_line(&mut line), Ok(n) if n > 0) {
                    if let Ok(d) = serde_json::from_str(line.trim())
                        && downs.send(d).is_err()
                    {
                        break;
                    }
                    line.clear();
                }
                // (Closed: Stop, which drops it before Go; none to anything
                // asked.)
                drop(downs);
                s.stop();
            });
            carry_out_pacman(
                Path::new("/"),
                what,
                &mut |said| match said {
                    Said::Plan(p) => {
                        send(&Reply::Plan(p));
                        if matches!(down.recv(), Ok(Down::Go)) { alpm::YES } else { alpm::NO }
                    }
                    // (Its input closed: none, to anything asked.)
                    Said::Heard(Heard::Asked(q)) => {
                        send(&Reply::Heard(Heard::Asked(q)));
                        match down.recv() {
                            Ok(Down::Answer(a)) => a,
                            _ => -1,
                        }
                    }
                    Said::Heard(h) => {
                        send(&Reply::Heard(h));
                        alpm::NO
                    }
                },
                &stop,
            )
            .map_err(Reply::PackageFailure)
        }
        Ok(r) => carry_out(Path::new(REPOS_DIR), r).map_err(Reply::Failed),
        Err(e) => Err(Reply::Failed(format!("Not a request: {e}"))),
    };
    send(&match result {
        Ok(s) => Reply::Done(s),
        Err(reply) => reply,
    });
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(what: &str) -> tempfile::TempDir {
        crate::test_dir::new(&format!("olo-updates-{what}-"))
    }

    #[test]
    fn only_repo_files_in_their_folder() {
        let tmp = scratch("helper");
        let dir = tmp.path().to_path_buf();
        let text = "[olo]\nname=Olo\nbaseurl=https://example.org/\n";
        let path = carry_out(&dir, Request::Write { name: "olo.repo".into(), text: text.into() }).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(carry_out(&dir, Request::Write { name: "olo.repo".into(), text: text.into() }).is_err(), "never written over");
        assert!(carry_out(&dir, Request::Write { name: "../passwd.repo".into(), text: text.into() }).is_err());
        assert!(carry_out(&dir, Request::Write { name: "x.conf".into(), text: text.into() }).is_err());
        assert!(carry_out(&dir, Request::Write { name: "bad.repo".into(), text: "<html>".into() }).is_err());
        assert!(carry_out(&dir, Request::Remove { path: "/etc/passwd".into() }).is_err());
        carry_out(&dir, Request::Remove { path }).unwrap();
    }

    /// A change to the packages as the helper makes it, on a made-up Arch:
    /// nothing changes until the plan is reviewed and Go said, a plan
    /// turned down lets pacman's lock go, and Go carries out that plan.
    /// Undo puts back a package of pacman's cache the same way: previewed
    /// as the person, turned down at the review, then carried out.
    #[test]
    #[ignore = "live: needs libalpm (Arch guest)"]
    fn changes_wait_for_the_review() {
        let tmp = scratch("pacman");
        let root = tmp.path().to_path_buf();
        olo_pacman::fake::installed(&root, &[("nano", "8.6-1", &["usr/bin/nano"])]);
        olo_pacman::fake::repository(&root, &[("nano", "8.6-1", "", &["usr/bin/nano"])]);
        olo_pacman::fake::repository(&root, &[("nano", "8.7-1", "", &["usr/bin/nano"])]);
        let installed = || olo_pacman::local(&root.join("var/lib/pacman")).unwrap().into_iter().map(|p| p.version).collect::<Vec<_>>();
        let run = |what: Pacman, go: bool| {
            let mut plans = Vec::new();
            let r = carry_out_pacman(
                &root,
                what,
                &mut |said| match said {
                    Said::Plan(p) => {
                        plans.push(p.changes.iter().map(|c| format!("{} {}", c.name, c.version)).collect::<Vec<_>>());
                        if go { alpm::YES } else { alpm::NO }
                    }
                    Said::Heard(_) => alpm::NO,
                },
                &Stop::default(),
            );
            (r.map_err(|e| e.message), plans)
        };
        let cache = root.join("var/cache/pacman/pkg");
        std::fs::create_dir_all(&cache).unwrap();
        let path = |n: &str| cache.join(n).display().to_string();
        let (r, plans) = run(Pacman::Upgrade { held: Vec::new() }, false);
        assert_eq!(r, Err(alpm::STOPPED.to_owned()));
        assert_eq!(plans, [["nano 8.7-1"]]);
        assert_eq!(installed(), ["8.6-1"]);
        assert!(!root.join("var/lib/pacman/db.lck").exists());
        let (r, _) = run(Pacman::Upgrade { held: Vec::new() }, true);
        assert_eq!(serde_json::from_str::<Ended>(&r.unwrap()).unwrap(), Ended::default());
        assert_eq!(installed(), ["8.7-1"]);
        let (r, plans) = run(Pacman::Upgrade { held: Vec::new() }, true);
        assert_eq!(plans, [Vec::<String>::new()]);
        assert_eq!(r, Err("Nothing to change.".to_owned()));
        // Undo: the older one, from the cache.
        std::fs::copy(root.join("repo/nano-8.6-1-x86_64.pkg.tar"), cache.join("nano-8.6-1-x86_64.pkg.tar")).unwrap();
        let file = path("nano-8.6-1-x86_64.pkg.tar");
        let preview = crate::arch::preview_under(&root, &[], &[], &[PathBuf::from(&file)], &mut |_| alpm::NO).unwrap();
        assert_eq!(preview.items.iter().map(|i| (i.action.as_str(), i.package.name.as_str())).collect::<Vec<_>>(), [("Replaced", "nano"), ("Downgrade", "nano")]);
        let (r, plans) = run(Pacman::Install { files: vec![file.clone()] }, false);
        assert_eq!((r, plans), (Err(alpm::STOPPED.to_owned()), vec![vec!["nano 8.6-1".to_owned()]]));
        assert_eq!(installed(), ["8.7-1"]);
        run(Pacman::Install { files: vec![file] }, true).0.unwrap();
        assert_eq!(installed(), ["8.6-1"]);
    }

    #[test]
    fn only_packages_in_the_cache_can_be_installed_or_cleaned() {
        let tmp = scratch("cache");
        let root = tmp.path();
        std::fs::create_dir_all(root.join("etc")).unwrap();
        // The database cannot open. A bad file must still get its own refusal.
        std::fs::write(root.join("etc/pacman.conf"), "[options]\nDBPath = /etc/pacman.conf\n").unwrap();
        let cache = root.join("var/cache/pacman/pkg");
        std::fs::create_dir_all(&cache).unwrap();
        let path = |n: &str| cache.join(n).display().to_string();
        let run = |what| carry_out_pacman(root, what, &mut |_| panic!("unexpected transaction"), &Stop::default()).map_err(|e| e.message);
        // The cache: a package's file in it goes; anything else is refused.
        let elsewhere = root.join("etc/pacman.conf");
        std::fs::write(cache.join("bash-5.2-1-x86_64.pkg.tar.zst"), "12345").unwrap();
        std::fs::write(cache.join("notes.txt"), "keep").unwrap();
        std::os::unix::fs::symlink(&elsewhere, cache.join("evil-1-1-x86_64.pkg.tar.zst")).unwrap();
        std::fs::write(cache.join("bash-5.2-1-x86_64.pkg.tar.zst.sig"), "sig").unwrap();
        // Installing from the cache (Undo, Reinstall): only its packages,
        // never a file elsewhere, a link or a signature.
        for f in [elsewhere.display().to_string(), path("evil-1-1-x86_64.pkg.tar.zst"), path("bash-5.2-1-x86_64.pkg.tar.zst.sig"), path("gone-1-1-x86_64.pkg.tar.zst")] {
            let r = run(Pacman::Install { files: vec![f.clone()] });
            let why = if f == path("evil-1-1-x86_64.pkg.tar.zst") { "isn’t a plain file." } else { "isn’t a package in pacman’s cache." };
            assert_eq!(r, Err(format!("{f} {why}")));
        }
        assert_eq!(run(Pacman::Install { files: vec![] }), Err("Nothing to install.".into()));
        // A database path that isn't a directory cannot be locked.
        let clean = || run(Pacman::Clean { files: vec![path("bash-5.2-1-x86_64.pkg.tar.zst")] });
        assert!(clean().is_err());
        std::fs::write(root.join("etc/pacman.conf"), "[options]\nDBPath = /var/lib/pacman\n").unwrap();
        let lock = root.join("var/lib/pacman/db.lck");
        std::fs::create_dir_all(root.join("var/lib/pacman/sync")).unwrap();
        assert!(run(Pacman::Clean { files: vec![path("notes.txt")] }).is_err());
        assert!(run(Pacman::Clean { files: vec![elsewhere.display().to_string()] }).is_err());
        assert!(run(Pacman::Clean { files: vec![path("evil-1-1-x86_64.pkg.tar.zst")] }).is_err(), "a link");
        assert!(elsewhere.exists());
        assert_eq!(serde_json::from_str::<Ended>(&clean().unwrap()).unwrap().freed, 5);
        assert!(!cache.join("bash-5.2-1-x86_64.pkg.tar.zst").exists() && cache.join("notes.txt").exists());
        let download = cache.join("download-Xa2Akl");
        std::fs::create_dir_all(&download).unwrap();
        std::fs::write(download.join("firefox-162.0.1-1-x86_64.pkg.tar.zst.part"), "123").unwrap();
        std::fs::write(cache.join("cursor-bin-3.33.23-1-x86_64.pkg.tar.zst.part"), "1234").unwrap();
        let kept = root.join("etc/kept");
        std::fs::create_dir_all(&kept).unwrap();
        std::os::unix::fs::symlink(&kept, cache.join("download-lnk123")).unwrap();
        std::fs::write(root.join("etc/x-1-1-any.pkg.tar.zst.part"), "1").unwrap();
        for f in [path("download-lnk123"), download.display().to_string(), root.join("etc/x-1-1-any.pkg.tar.zst.part").display().to_string()] {
            assert!(run(Pacman::Clean { files: vec![f] }).is_err());
        }
        assert!(download.exists() && kept.exists() && !lock.exists());
        let part = cache.join("cursor-bin-3.33.23-1-x86_64.pkg.tar.zst.part");
        let old = std::time::SystemTime::now() - olo_pacman::care::LEFTOVER_AGE * 2;
        let age = || std::fs::File::open(&part).unwrap().set_modified(old).unwrap();
        let remove = || run(Pacman::Clean { files: vec![part.display().to_string()] });
        age();
        std::fs::write(&lock, "taken").unwrap();
        assert!(remove().is_err());
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "taken");
        std::fs::remove_file(&lock).unwrap();
        // The download resumed after Maintenance showed it.
        std::fs::write(&part, "resumed").unwrap();
        assert_eq!(serde_json::from_str::<Ended>(&remove().unwrap()).unwrap().freed, 0);
        assert!(part.exists() && !lock.exists());
        age();
        assert_eq!(serde_json::from_str::<Ended>(&remove().unwrap()).unwrap().freed, 7);
        assert!(!part.exists() && !lock.exists());
    }
}
