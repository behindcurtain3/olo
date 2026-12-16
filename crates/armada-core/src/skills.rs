//! Olo's skills for the agents a host runs (ARMADA-HOST-1, Ben's requests 1 and 2: "shouldn't
//! agent armada come with claude/codex/agy skills explaining how to use it?"). The daemon
//! carries them: Armada's own (`olo-agent-armada`, the repository's
//! `.claude/skills/olo-agent-armada/SKILL.md`) and, where Agent Screens are set up on the
//! host, theirs (`olo-screens`, `apps/screen/SKILL.md`, which Armada's sends agents to).
//!
//! - **Where.** Claude Code reads `CLAUDE_CONFIG_DIR/skills`, else `~/.claude/skills`;
//!   Codex, Antigravity and Pi read `~/.agents/skills`, one folder for the three (AGENT-NOTES,
//!   "Where each coding agent reads a skill"), so they stand and change together. The home
//!   is the one the agent is started with, the daemon's: the start gives every agent that
//!   `HOME`, whatever its manifest says. A `CLAUDE_CONFIG_DIR` or `CODEX_HOME` its manifest
//!   gives reaches it as given, and its folder is used where it is a whole path (one that
//!   isn't is read under the agent's own working folder, not the daemon's: skipped, and said
//!   in the start's notice). A Codex agent given a `CODEX_HOME` of its own has them in its
//!   `skills` too: Codex reads that folder (its strings: the `codex-home-skills` root,
//!   "discoverable skills in `$CODEX_HOME/skills`"), and whether its `.agents/skills` is the
//!   home's then isn't known.
//! - **Whose.** Each carries Olo's marker line ([`MARKER`], the words an Olo session's skills
//!   carry): a `SKILL.md` without it is the person's own and left alone, and so is one that
//!   is a link, a pipe or anything but a file. A deleted folder comes back at the next start.
//! - **Who writes them.** The account's own daemon ([`crate::account_own_daemon`]) at each
//!   agent's start where its harness's are missing or older, and for a person's Install
//!   Skills (`Request::ProviderSkillsInstall`); `oa skill install` as whoever runs it. The
//!   daemon writes them itself: there is no sandbox (every agent runs as the account), so a
//!   link an agent puts in a skills folder wins it nothing it couldn't write itself. What is
//!   kept of the care: a new name made with `create_new` and `O_NOFOLLOW`, renamed over; only
//!   a missing file or one of ours replaced; reads bounded ([`crate::agy_auth`]'s).
//! - **Two writers of `olo-screens`.** On an Olo desktop that is also a host, its session
//!   writes it too (`crates/session/src/skills.rs`). Each writes only where the text differs
//!   from its own: of one release, neither writes; across an upgrade, the session at its own
//!   start and the daemon at an agent's start, at most once a start each, never a loop.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use olo_armada_proto::{CliKind, SkillsStand};

/// In every skill Olo writes, after its front matter: without it, the file is the person's
/// (an Olo session's skills carry the same words).
pub const MARKER: &str = "<!-- Kept up to date by Olo;";

/// The most of a `SKILL.md` read to tell whose it is: Olo's are tens of kilobytes.
const MOST: u64 = 1 << 20;

/// A skill Olo carries: its folder's name and its `SKILL.md`.
#[derive(Clone, Copy, Debug)]
pub struct Skill {
    pub name: &'static str,
    pub text: &'static str,
}

/// Armada's own: how an agent uses `oa`.
pub const ARMADA: Skill = Skill { name: "olo-agent-armada", text: include_str!("../../../.claude/skills/olo-agent-armada/SKILL.md") };

/// Agent Screens': how an agent drives a screen of its own (`olo-screen`).
pub const SCREENS: Skill = Skill { name: "olo-screens", text: include_str!("../../../apps/screen/SKILL.md") };

/// The skills a host's agents are given: Armada's, and Agent Screens' where they are set up
/// on the host (`screens`).
pub fn carried(screens: bool) -> Vec<Skill> {
    if screens { vec![ARMADA, SCREENS] } else { vec![ARMADA] }
}

/// [`carried`] for the account of home `home`, Agent Screens' where they are set up for it
/// ([`crate::screens::set_up`]): what `oa skill` gives with no daemon.
pub fn carried_for(home: &Path) -> Vec<Skill> {
    carried(crate::screens::set_up(home))
}

/// The folder harness `cli` reads its skills from in the account's home `home`, as the tab
/// and `oa skill list` show it: Claude Code's by `CLAUDE_CONFIG_DIR` where one is given
/// (`claude_config`). None for a command.
pub fn folder(cli: CliKind, home: &Path, claude_config: Option<&Path>) -> Option<PathBuf> {
    match cli {
        CliKind::Claude => Some(claude_config.map(Path::to_path_buf).unwrap_or_else(|| home.join(".claude")).join("skills")),
        CliKind::Codex | CliKind::Antigravity | CliKind::Pi => Some(home.join(".agents/skills")),
        CliKind::Command => None,
    }
}

/// Every folder an agent of `cli` reads skills from, for the home it is started with (`home`:
/// the daemon's) and the variables its manifest gives it (`given`: its `CLAUDE_CONFIG_DIR`,
/// its `CODEX_HOME`): [`folder`]'s, and a Codex agent's own `CODEX_HOME/skills` where that
/// isn't the account's `~/.codex`. And the variables skipped: one that isn't a whole path
/// names a folder under the agent's own working folder, not the writer's, so none is put for
/// it (and a Claude Code agent then has no folder at all: it reads that one alone).
pub fn folders(cli: CliKind, home: &Path, given: impl Fn(&str) -> Option<PathBuf>) -> (Vec<PathBuf>, Vec<&'static str>) {
    let mut skipped = Vec::new();
    let mut all = Vec::new();
    match given("CLAUDE_CONFIG_DIR") {
        Some(own) if cli == CliKind::Claude && !own.is_absolute() => skipped.push("CLAUDE_CONFIG_DIR"),
        own => all.extend(folder(cli, home, own.as_deref())),
    }
    if cli == CliKind::Codex
        && let Some(own) = given("CODEX_HOME")
    {
        if !own.is_absolute() {
            skipped.push("CODEX_HOME");
        } else if !crate::same_place(&own, &home.join(".codex")) {
            all.push(own.join("skills"));
        }
    }
    (all, skipped)
}

/// How one skill stands in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum One {
    Missing,
    Ours { current: bool },
    Own,
}

fn one(folder: &Path, skill: Skill) -> One {
    let directory = folder.join(skill.name);
    // Only inspect .agents (or its equivalent), skills and the named skill.
    // The system may mount the account itself through a link.
    if directory.ancestors().take(3).any(Path::is_symlink) {
        return One::Own;
    }
    let path = directory.join("SKILL.md");
    match std::fs::symlink_metadata(&path) {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return One::Missing,
        Err(_) => return One::Own,
        Ok(_) => {}
    }
    // (A link, a pipe, a huge file, one that can't be read: not ours to replace.)
    match crate::agy_auth::read_regular_bounded(&path, MOST) {
        Some(bytes) if contains(&bytes, MARKER.as_bytes()) => One::Ours { current: bytes == skill.text.as_bytes() },
        _ => One::Own,
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// How `skills` stand in `folder`.
pub fn stand(folder: &Path, skills: &[Skill]) -> SkillsStand {
    let each: Vec<One> = skills.iter().map(|s| one(folder, *s)).collect();
    if each.iter().all(|o| *o == One::Missing) {
        SkillsStand::NotInstalled
    } else if each.iter().any(|o| matches!(o, One::Missing | One::Ours { current: false })) {
        SkillsStand::Older
    } else if each.contains(&One::Own) {
        SkillsStand::Own
    } else {
        SkillsStand::Current
    }
}

/// Whether `skills` in `folder` need writing: missing, or ours and older.
pub fn due(folder: &Path, skills: &[Skill]) -> bool {
    matches!(stand(folder, skills), SkillsStand::NotInstalled | SkillsStand::Older)
}

/// `skills` written into `folder` where missing or ours and older, the person's own left
/// alone: the names written. Each through a new name of its own, never through a link,
/// renamed over: a reader sees the old whole or the new whole.
pub fn install(folder: &Path, skills: &[Skill]) -> Result<Vec<&'static str>, String> {
    let mut written = Vec::new();
    for skill in skills {
        if !matches!(one(folder, *skill), One::Missing | One::Ours { current: false }) {
            continue;
        }
        let dir = folder.join(skill.name);
        std::fs::DirBuilder::new().recursive(true).mode(0o755).create(&dir).map_err(|e| format!("{} couldn’t be made: {e}", dir.display()))?;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let tmp = dir.join(format!(".SKILL.md.olo.{}.{nanos}", std::process::id()));
        let put = || -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(libc::O_NOFOLLOW).mode(0o644).open(&tmp)?;
            f.write_all(skill.text.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, dir.join("SKILL.md"))
        };
        if let Err(e) = put() {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{} couldn’t be written in {}: {e}", skill.name, dir.display()));
        }
        written.push(skill.name);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::FileTypeExt as _;

    /// The carried skills are written where missing and where ours are older; the person's own
    /// (its marker deleted, a link of theirs) is left as it is, and a pipe where the file
    /// goes is neither waited on nor written through; a skills folder that is a link of the
    /// person's (their dotfiles) is written through, as theirs.
    #[test]
    fn ours_are_written_and_the_persons_left_alone() {
        let dir = crate::engine::tests::short_test_dir("skills");
        let root = dir.to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let skills = carried(true);
        assert!(skills.iter().all(|s| s.text.contains(MARKER)), "a carried skill lacks Olo's marker");

        // (None there: installed, then current.)
        let fresh = root.join("fresh/skills");
        assert_eq!(stand(&fresh, &skills), SkillsStand::NotInstalled);
        assert_eq!(install(&fresh, &skills).unwrap(), ["olo-agent-armada", "olo-screens"]);
        assert_eq!(std::fs::read_to_string(fresh.join("olo-agent-armada/SKILL.md")).unwrap(), ARMADA.text);
        assert_eq!(stand(&fresh, &skills), SkillsStand::Current);
        assert!(install(&fresh, &skills).unwrap().is_empty());

        // (An older one of ours, the other missing: both written.)
        let older = root.join("older/skills");
        std::fs::create_dir_all(older.join("olo-agent-armada")).unwrap();
        std::fs::write(older.join("olo-agent-armada/SKILL.md"), format!("---\nname: olo-agent-armada\n---\n{MARKER} … -->\nolder words\n")).unwrap();
        assert_eq!(stand(&older, &skills), SkillsStand::Older);
        assert_eq!(install(&older, &skills).unwrap(), ["olo-agent-armada", "olo-screens"]);
        assert_eq!(stand(&older, &skills), SkillsStand::Current);

        // (The person's own: its marker deleted; and a link of theirs. Neither touched.)
        let own = root.join("own/skills");
        std::fs::create_dir_all(own.join("olo-agent-armada")).unwrap();
        std::fs::write(own.join("olo-agent-armada/SKILL.md"), "---\nname: olo-agent-armada\n---\nmy own words\n").unwrap();
        std::fs::create_dir_all(own.join("olo-screens")).unwrap();
        std::fs::write(root.join("mine.md"), "mine").unwrap();
        std::os::unix::fs::symlink(root.join("mine.md"), own.join("olo-screens/SKILL.md")).unwrap();
        assert_eq!(stand(&own, &skills), SkillsStand::Own);
        assert!(install(&own, &skills).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(own.join("olo-agent-armada/SKILL.md")).unwrap(), "---\nname: olo-agent-armada\n---\nmy own words\n");
        assert_eq!(std::fs::read_to_string(root.join("mine.md")).unwrap(), "mine");

        // Keep a reader so the bytes stay queued after the writer closes. Both
        // calls must return without another writer and leave every byte for us.
        const PIPE_HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(75);
        let piped = root.join("piped/skills");
        std::fs::create_dir_all(piped.join("olo-agent-armada")).unwrap();
        let path = piped.join("olo-agent-armada/SKILL.md");
        let fifo = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a path of the test's own.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        let reader = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&path).unwrap();
        std::fs::write(&path, "for the reader").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let folder = piped.clone();
        std::thread::spawn(move || {
            let _ = tx.send((stand(&folder, &[ARMADA]), install(&folder, &[ARMADA])));
        });
        let (stood, done) = rx.recv_timeout(PIPE_HANG_GUARD).expect("waiting for the skills check and install on a pipe without a writer");
        assert_eq!(stood, SkillsStand::Own);
        assert!(done.unwrap().is_empty());
        assert_eq!(std::io::read_to_string(reader).unwrap(), "for the reader");

        // Installing the missing skill beside the pipe can wait for disk sync.
        assert_eq!(stand(&piped, &skills), SkillsStand::Older);
        assert_eq!(install(&piped, &skills).unwrap(), ["olo-screens"]);
        assert!(std::fs::symlink_metadata(path).unwrap().file_type().is_fifo());

        // The service must not write into a linked dotfiles checkout.
        std::fs::create_dir_all(root.join("dotfiles/skills")).unwrap();
        std::fs::create_dir_all(root.join("linked")).unwrap();
        std::os::unix::fs::symlink(root.join("dotfiles/skills"), root.join("linked/skills")).unwrap();
        install(&root.join("linked/skills"), &skills).unwrap();
        assert!(!root.join("dotfiles/skills/olo-agent-armada").exists());
    }
}

#[cfg(test)]
#[test]
fn a_linked_personal_skill_folder_stays_untouched() {
    let home = tempfile::tempdir().unwrap();
    let skills = home.path().join("skills");
    let own = home.path().join("personal");
    std::fs::create_dir(&skills).unwrap();
    std::fs::create_dir(&own).unwrap();
    std::os::unix::fs::symlink(&own, skills.join("olo-agent-armada")).unwrap();
    install(&skills, &carried(false)).unwrap();
    assert!(!own.join("SKILL.md").exists());

    // The system may expose /var/home as /home.
    let mount = home.path().join("home");
    std::os::unix::fs::symlink(&own, &mount).unwrap();
    let account = mount.join("dana/.agents/skills");
    assert_eq!(install(&account, &carried(false)).unwrap(), ["olo-agent-armada"]);
    assert!(own.join("dana/.agents/skills/olo-agent-armada/SKILL.md").is_file());
}
