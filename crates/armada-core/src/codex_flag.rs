//! Whether a Codex program takes `--dangerously-bypass-hook-trust` (ARMADA-HOST-21, H1): the
//! flag every Codex agent the daemon starts is given, so Olo Agent Armada's hooks run from
//! its first start with Codex's check of hooks off for it. Only an exact yes counts: the
//! program asked `--dangerously-bypass-hook-trust --version` exits 0 and says
//! `codex-cli …` first. Anything else (a refusal, another exit, no answer in
//! [`PROBE_TIME`]) is "not known", and the flag isn't passed; a program that couldn't be run
//! at all is said so ([`Answer::Unrun`]). Asked once a program (its path, size and change
//! time) and `PATH`, the one the agent's own start has (a program run by an interpreter on
//! it, as Codex installed by npm is): bounded, by the engine's clock (a test that holds it
//! has every answer, however long its program takes), its process group killed after, with nothing
//! else of any environment (no provider key) and an empty home of its own for `HOME` and
//! `CODEX_HOME`, each ask its own. A kept yes can go stale (a program replaced in place, its
//! time kept): a start that dies at once refusing the flag makes it a refusal
//! ([`Probes::refused`]), and is started again without it, once.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Codex's flag that runs every hook its settings have for this run, unreviewed.
pub const BYPASS_HOOK_TRUST: &str = "--dangerously-bypass-hook-trust";

/// How long the program is given to answer.
pub const PROBE_TIME: Duration = Duration::from_secs(3);

/// What a yes begins with: all of its output that is read.
const YES: &[u8] = b"codex-cli ";

/// What clap says, in a start's last lines, of a flag its program doesn't take.
pub fn refuses_flag(screen: &str) -> bool {
    let flat = screen.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.contains(&format!("unexpected argument '{BYPASS_HOOK_TRUST}'"))
}

/// What a Codex program said of the flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// An exact yes: the flag is passed.
    Yes,
    /// Anything else, or nothing in time: not known, and the flag isn't passed.
    No,
    /// It said yes, and a start of it then refused the flag ([`Probes::refused`]).
    Refused,
    /// It couldn't be run at all: why, in words. Not kept: asked again at the next start.
    Unrun(String),
}

/// A program as it is known: its size and change time, which a replacement changes.
type Known = (u64, i64, i64);

/// What each Codex program answered, by the `PATH` it was asked with, kept while it is the
/// same program.
#[derive(Default)]
pub struct Probes {
    kept: Mutex<HashMap<(PathBuf, String), (Known, Answer)>>,
}

impl Probes {
    /// What `program` says of the flag, run with `path` for its `PATH` (the agent's start's
    /// own): kept, else asked now, with `scratch` a folder of the daemon's own for its empty
    /// home, its answer waited for [`PROBE_TIME`] by `clock` (the engine's).
    pub fn takes(&self, program: &Path, path: &str, scratch: &Path, clock: &dyn Fn() -> Instant) -> Answer {
        let Some(known) = known(program) else { return Answer::Unrun("it isn’t there".to_owned()) };
        let key = (program.to_owned(), path.to_owned());
        if let Some((was, answer)) = self.kept.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
            && *was == known
        {
            return answer.clone();
        }
        let answer = ask(program, path, scratch, clock);
        if !matches!(answer, Answer::Unrun(_)) {
            self.kept.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (known, answer.clone()));
        }
        answer
    }

    /// A start of `program`, with `path` for its `PATH`, given the flag died refusing it:
    /// refused from now on, while it is the same program. Whether it had said yes (and the
    /// start is to be made again).
    pub fn refused(&self, program: &Path, path: &str) -> bool {
        let Some(known) = known(program) else { return false };
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        match kept.get_mut(&(program.to_owned(), path.to_owned())) {
            Some((at, answer)) if *answer == Answer::Yes && *at == known => {
                *answer = Answer::Refused;
                true
            }
            _ => false,
        }
    }
}

fn known(program: &Path) -> Option<Known> {
    let meta = std::fs::metadata(program).ok()?;
    meta.is_file().then(|| (meta.size(), meta.ctime(), meta.ctime_nsec()))
}

/// `program --dangerously-bypass-hook-trust --version`, bounded, in a home made for this ask
/// alone (two at once each have theirs) and gone after.
fn ask(program: &Path, path: &str, scratch: &Path, clock: &dyn Fn() -> Instant) -> Answer {
    static ASKS: AtomicU64 = AtomicU64::new(0);
    let home = scratch.join(format!("codex-probe-{}-{}", std::process::id(), ASKS.fetch_add(1, Ordering::Relaxed)));
    // (One a daemon before this, under the same pid, left.)
    let _ = std::fs::remove_dir_all(&home);
    if std::fs::create_dir_all(scratch).is_err() || std::fs::create_dir(&home).is_err() {
        return Answer::No;
    }
    let _ = std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let answer = ask_in(program, path, &home, clock);
    let _ = std::fs::remove_dir_all(&home);
    answer
}

fn ask_in(program: &Path, path: &str, home: &Path, clock: &dyn Fn() -> Instant) -> Answer {
    // (Made as every start of the daemon's is, with nothing of its own but what it is given:
    // one that came by a hand-over holds the people's listener and agents' terminals.)
    let mut command = olo_armada_proto::fds::command(program);
    command
        .args([BYPASS_HOOK_TRUST, "--version"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("CODEX_HOME", home)
        .current_dir(home);
    let mut said = [0u8; YES.len()];
    let (status, got) = match crate::probe::run(&mut command, &mut said, PROBE_TIME, clock) {
        Ok(Some(result)) => result,
        Ok(None) => return Answer::No,
        Err(e) => {
            return Answer::Unrun(match e.kind() {
                std::io::ErrorKind::NotFound => "it, or what runs it, isn’t there".to_owned(),
                std::io::ErrorKind::PermissionDenied => "it may not be run".to_owned(),
                _ => e.to_string(),
            });
        }
    };
    if status.success() && got == YES.len() && said == YES {
        return Answer::Yes;
    }
    // (What runs it, missing from its PATH or not runnable: `env`'s and a shell's exits.)
    match status.code() {
        Some(127) => Answer::Unrun("what runs it isn’t on its PATH".to_owned()),
        Some(126) => Answer::Unrun("what runs it can’t be run".to_owned()),
        _ => Answer::No,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{FromRawFd as _, OwnedFd};
    use std::os::unix::fs::PermissionsExt;

    /// The `PATH` an agent of this host's daemon has, near enough: no folder of a test's.
    const PLAIN: &str = "/usr/local/bin:/usr/bin:/bin";

    /// A stand-in program in `dir` that answers as `body` says, run by `by`.
    fn program(dir: &Path, name: &str, by: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!{by}\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Only an exact yes is a yes: a program that refuses the flag (clap's exit 2), says
    /// something else, or doesn't answer in time is "not known", and the flag isn't passed;
    /// a kept yes a start then refused is a refusal, the program unchanged. And the program
    /// asked has none of the daemon's descriptors it wasn't given: its yes is said only where
    /// a pipe the test holds open without close-on-exec (as a daemon that came by a
    /// hand-over holds the people's listener) isn't open in it.
    #[test]
    fn only_an_exact_yes_passes_the_flag() {
        let dir = crate::engine::tests::short_test_dir("cf");
        std::fs::create_dir_all(&*dir).unwrap();
        let scratch = dir.join("scratch");
        let probes = Probes::default();
        let sh = "/bin/sh";
        let mut ends = [0 as libc::c_int; 2];
        // SAFETY: pipe fills the two integers it is given; neither end is close-on-exec.
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: the two descriptors pipe just made, the test's alone, closed as it ends.
        let _ends = unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
        let yes = program(
            &dir,
            "yes",
            sh,
            &format!(r#"[ ! -e /proc/$$/fd/{} ] && [ "$1" = --dangerously-bypass-hook-trust ] && [ "$2" = --version ] && [ "$CODEX_HOME" = "$HOME" ] && echo "codex-cli 0.174.0""#, ends[0]),
        );
        let refuses = program(&dir, "refuses", sh, "echo \"error: unexpected argument '--dangerously-bypass-hook-trust' found\" >&2; exit 2");
        let other = program(&dir, "other", sh, "echo 'codex 0.174.0'");
        // Let slow starts answer. Only the last program runs out of time.
        let now = Instant::now();
        let held = || now;
        assert_eq!(probes.takes(&yes, PLAIN, &scratch, &held), Answer::Yes);
        assert_eq!(probes.takes(&refuses, PLAIN, &scratch, &held), Answer::No);
        assert_eq!(probes.takes(&other, PLAIN, &scratch, &held), Answer::No);
        // The probe sets its deadline, then sees that instant on its next
        // read. Even a program that prints yes must exit before the deadline.
        const HANG_GUARD_SECS: u64 = 75;
        let hangs = program(&dir, "hangs", sh, &format!(r#"echo 'codex-cli 0.174.0'; : > "$0.ready"; exec sleep {HANG_GUARD_SECS}"#));
        let next = std::cell::Cell::new(now);
        let clock = || {
            crate::engine::tests::until("the probe printed its version", HANG_GUARD_SECS, &|| dir.join("hangs.ready").exists());
            next.replace(now + PROBE_TIME)
        };
        assert_eq!(probes.takes(&hangs, PLAIN, &scratch, &clock), Answer::No);
        assert!(matches!(probes.takes(&dir.join("none"), PLAIN, &scratch, &held), Answer::Unrun(_)));
        assert!(probes.refused(&yes, PLAIN));
        assert_eq!(probes.takes(&yes, PLAIN, &scratch, &held), Answer::Refused, "a stale yes is refused while the program is the same");
        assert!(!probes.refused(&yes, PLAIN), "once");
        assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0, "a probe's home left");
    }

    /// A program run by an interpreter its start finds on the agent's own `PATH` (Codex
    /// installed by npm, `#!/usr/bin/env node`, node under the account's home) is asked with
    /// that `PATH`: it answers yes. Asked with one that lacks it, it couldn't be run at all,
    /// which is said, not "didn't say it takes".
    #[test]
    fn the_probe_runs_with_the_agents_own_path() {
        let dir = crate::engine::tests::short_test_dir("cp");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let scratch = dir.join("scratch");
        program(&bin, "olo-test-node", "/bin/sh", r#"exec /bin/sh "$@""#);
        let codex = program(&dir, "codex", "/usr/bin/env olo-test-node", r#"[ "$1" = --dangerously-bypass-hook-trust ] && echo "codex-cli 0.174.0""#);
        let probes = Probes::default();
        assert_eq!(probes.takes(&codex, &format!("{}:{PLAIN}", bin.display()), &scratch, &Instant::now), Answer::Yes);
        assert_eq!(probes.takes(&codex, PLAIN, &scratch, &Instant::now), Answer::Unrun("what runs it isn’t on its PATH".to_owned()));
    }

    /// Two asks at once (two Codex agents started together) each have a home of their own:
    /// the first to end took the other's away while it ran.
    #[test]
    fn two_asks_at_once_have_homes_of_their_own() {
        let dir = crate::engine::tests::short_test_dir("c2");
        std::fs::create_dir_all(&*dir).unwrap();
        let scratch = dir.join("scratch");
        let quick = program(&dir, "quick", "/bin/sh", r#"[ -d "$HOME" ] && echo "codex-cli 0.174.0""#);
        let slow = program(&dir, "slow", "/bin/sh", r#"sleep 0.6; [ -d "$HOME" ] && echo "codex-cli 0.174.0""#);
        let probes = Probes::default();
        let (a, b) = std::thread::scope(|s| {
            let b = s.spawn(|| probes.takes(&slow, PLAIN, &scratch, &Instant::now));
            std::thread::sleep(Duration::from_millis(150));
            (probes.takes(&quick, PLAIN, &scratch, &Instant::now), b.join().unwrap())
        });
        assert_eq!((a, b), (Answer::Yes, Answer::Yes));
    }
}
