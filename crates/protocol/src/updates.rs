//! Software Update settings (`~/.config/olo/updates.json`, or
//! `OLO_UPDATE_SETTINGS` for tests): whether Olo monitors a GitHub fork
//! for releases instead of the official `benmyles/olo` repository.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// The official Olo repository on GitHub.
pub const OFFICIAL_REPO: &str = "benmyles/olo";

/// Why a fork repository entry was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoError {
    Empty,
    NotGitHub,
    Invalid,
}

impl RepoError {
    /// Plain English explanation (matches the UI catalog entries).
    pub fn message(self) -> &'static str {
        match self {
            RepoError::Empty => "Enter owner/name or a github.com/owner/name address.",
            RepoError::NotGitHub => "Only github.com repositories are supported.",
            RepoError::Invalid => "Enter owner/name or a github.com/owner/name address.",
        }
    }
}

impl fmt::Display for RepoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

/// Whether `owner` is a valid GitHub user or organization name: 1 to 39
/// ASCII letters, digits or hyphens, with no leading, trailing or double
/// hyphen.
fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner.len() <= 39
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--")
        && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Whether `name` is a valid GitHub repository name: 1 to 100 ASCII
/// letters, digits, dots, underscores or hyphens, and not `.` or `..`.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name != "."
        && name != ".."
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Parse a GitHub repository written as `owner/name` or a `github.com`
/// address (`https://github.com/owner/name`, `github.com/owner/name`,
/// optional trailing `/` or `.git`) into canonical `owner/name`.
///
/// Refuses non-GitHub hosts, non-HTTP(S) schemes, credentials, ports,
/// extra path segments, query strings, fragments and malformed names.
pub fn parse_repo(input: &str) -> Result<String, RepoError> {
    if input.chars().any(char::is_control) {
        return Err(RepoError::Invalid);
    }
    let s = input.trim();
    if s.is_empty() {
        return Err(RepoError::Empty);
    }
    if s.chars().any(char::is_whitespace) {
        return Err(RepoError::Invalid);
    }
    if s.contains(['?', '#', '\\']) {
        return Err(RepoError::Invalid);
    }
    let path = if let Some(at) = s.find("://") {
        let scheme = &s[..at];
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
            return Err(RepoError::NotGitHub);
        }
        let rest = &s[at + 3..];
        let (host, path) = rest.split_once('/').ok_or_else(|| {
            if rest.eq_ignore_ascii_case("github.com") || rest.eq_ignore_ascii_case("www.github.com") {
                RepoError::Invalid
            } else {
                RepoError::NotGitHub
            }
        })?;
        if host.contains(['@', ':']) {
            return Err(RepoError::NotGitHub);
        }
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
            return Err(RepoError::NotGitHub);
        }
        path
    } else if s.contains(':') {
        return Err(RepoError::Invalid);
    } else if let Some((first, rest)) = s.split_once('/') {
        if first == "." || first == ".." {
            return Err(RepoError::Invalid);
        }
        if first.contains('.') {
            if first.eq_ignore_ascii_case("github.com") || first.eq_ignore_ascii_case("www.github.com") {
                rest
            } else {
                return Err(RepoError::NotGitHub);
            }
        } else {
            s
        }
    } else {
        return Err(RepoError::Invalid);
    };

    let path = path.strip_suffix('/').unwrap_or(path);
    let (owner, raw_name) = path.split_once('/').ok_or(RepoError::Invalid)?;
    if raw_name.contains('/') {
        return Err(RepoError::Invalid);
    }
    let name = raw_name.strip_suffix(".git").unwrap_or(raw_name);
    if !valid_owner(owner) || !valid_name(name) {
        return Err(RepoError::Invalid);
    }
    Ok(format!("{owner}/{name}"))
}

/// Whether `repo` names the official Olo repository (`benmyles/olo`).
pub fn is_official_repo(repo: &str) -> bool {
    repo.eq_ignore_ascii_case(OFFICIAL_REPO)
}

/// The identity recorded when Olo was installed. Older records can lack
/// the tag or repository. A missing record is normal for a source build.
#[derive(Deserialize, Default)]
pub struct InstalledRelease {
    pub version: Option<String>,
    pub tag: Option<String>,
    pub repo: Option<String>,
}

/// Read one complete record. If the record exists but is unreadable,
/// callers must not silently switch to another publisher.
pub fn installed_release_in(prefix: &Path) -> std::io::Result<InstalledRelease> {
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::OpenOptionsExt as _;
    const LIMIT: u64 = 64 * 1024;
    let path = prefix.join("share/olo/release.json");
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(InstalledRelease::default()),
        opened => opened?,
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut release: InstalledRelease = serde_json::from_slice(&bytes)?;
    if let Some(repo) = release.repo.as_mut() {
        *repo = parse_repo(repo).map_err(|_| ErrorKind::InvalidData)?;
    }
    Ok(release)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Monitor `fork` for releases instead of the official repository.
    pub use_fork: bool,
    /// Canonical `owner/name` of the fork repository (remembered even when
    /// `use_fork` is turned off, so turning it back on needs no retyping).
    pub fork: String,
}

impl UpdateSettings {
    pub fn path() -> PathBuf {
        std::env::var_os("OLO_UPDATE_SETTINGS").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| olo_xdg::config_dir().join("updates.json"))
    }

    pub fn load() -> UpdateSettings {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> UpdateSettings {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.new");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, path)
    }

    /// The canonical `owner/name` fork repository when fork monitoring is
    /// turned on and valid, or `None` when using the official repository.
    pub fn active_fork(&self) -> Option<String> {
        if !self.use_fork {
            return None;
        }
        parse_repo(&self.fork).ok().filter(|r| !is_official_repo(r))
    }
}

/// Where the session running Olo's programs from `bin` takes upgrades
/// from. olo-session's upgrade watcher follows it, and About Olo reports
/// it, so the two always agree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    /// The build tree it installs newer programs from: `OLO_UPGRADE_FROM`,
    /// else what `<prefix>/share/olo/build-dir` names.
    pub build: Option<PathBuf>,
    /// Whether it asks GitHub for newer releases. A session installed from a
    /// build tree asks too. `OLO_UPGRADE_RELEASES=0` turns this off, for an
    /// install whose programs can't be replaced (a read-only Nix store).
    pub releases: bool,
}

/// The upgrade sources of the session running from `bin`. `real` is true for
/// the person's own session (`OLO_REAL_SESSION`), never for a test's. A
/// development session, run from its build tree, upgrades from neither.
pub fn sources(bin: &Path, real: bool) -> Sources {
    sources_with(bin, real, std::env::var_os("OLO_UPGRADE_FROM"), std::env::var_os("OLO_UPGRADE_RELEASES"))
}

fn sources_with(bin: &Path, real: bool, from: Option<std::ffi::OsString>, releases: Option<std::ffi::OsString>) -> Sources {
    let prefix = bin.parent();
    let build = from.map(PathBuf::from).or_else(|| {
        let file = prefix?.join("share/olo/build-dir");
        Some(PathBuf::from(std::fs::read_to_string(file).ok()?.trim()))
    });
    // A development session runs from the build tree itself (or from a copy
    // the tree's own tools put in a folder without Olo's data).
    let same_dir = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    if build.as_deref().is_some_and(|f| same_dir(f, bin)) || (build.is_none() && !prefix.is_some_and(|p| p.join("share/olo").is_dir())) {
        return Sources::default();
    }
    Sources { build, releases: real && releases.is_none_or(|v| v != "0") }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An install made from a build tree (`tools/install-session.sh`,
    /// NixOS's `olo-dev-install`) has no `share/olo/version`, and its
    /// session still asks GitHub for releases. About Olo once read the
    /// missing version file as "upgrades from the build only" and turned
    /// its release controls off while Deskbar offered the release.
    #[test]
    fn a_build_tree_install_takes_upgrades_from_its_tree_and_from_releases() {
        let scratch = crate::test_dir::new("sources-");
        let (tree, prefix) = (scratch.path().join("tree/target/release"), scratch.path().join("prefix"));
        let bin = prefix.join("bin");
        for dir in [&tree, &bin, &prefix.join("share/olo")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(prefix.join("share/olo/build-dir"), format!("{}\n", tree.display())).unwrap();
        let off = Some(std::ffi::OsString::from("0"));

        assert_eq!(sources_with(&bin, true, None, None), Sources { build: Some(tree.clone()), releases: true });
        assert_eq!(sources_with(&bin, true, None, off.clone()), Sources { build: Some(tree.clone()), releases: false }, "OLO_UPGRADE_RELEASES=0");
        assert_eq!(sources_with(&bin, false, None, None), Sources { build: Some(tree.clone()), releases: false }, "a test's session");
        assert_eq!(sources_with(&tree, true, Some(tree.clone().into()), None), Sources::default(), "run from the tree itself");

        // A release's install: no tree, releases only, unless they're off.
        std::fs::remove_file(prefix.join("share/olo/build-dir")).unwrap();
        assert_eq!(sources_with(&bin, true, None, None), Sources { build: None, releases: true });
        assert_eq!(sources_with(&bin, true, None, off), Sources::default());
    }

    #[test]
    fn repo_field_parses_each_valid_form_and_refuses_others() {
        for (input, want) in [
            ("dana/olo", "dana/olo"),
            ("  dana/olo  ", "dana/olo"),
            ("dana/olo.git", "dana/olo"),
            ("dana/olo/", "dana/olo"),
            ("https://github.com/dana/olo", "dana/olo"),
            ("https://github.com/dana/olo/", "dana/olo"),
            ("https://github.com/dana/olo.git", "dana/olo"),
            ("https://www.github.com/dana/olo", "dana/olo"),
            ("http://github.com/dana/olo", "dana/olo"),
            ("github.com/dana/olo", "dana/olo"),
            ("www.github.com/dana/olo/", "dana/olo"),
            ("https://GITHUB.COM/Dana-1/olo_fork.2", "Dana-1/olo_fork.2"),
            ("northwind-custom-desktop-builds/olo-desktop-experimental-fork", "northwind-custom-desktop-builds/olo-desktop-experimental-fork"),
        ] {
            assert_eq!(parse_repo(input), Ok(want.to_owned()), "input: {input:?}");
        }

        assert_eq!(parse_repo(""), Err(RepoError::Empty));
        assert_eq!(parse_repo("   "), Err(RepoError::Empty));

        for non_github in [
            "https://gitlab.com/dana/olo",
            "https://codeberg.org/dana/olo",
            "https://github.com.evil.example/dana/olo",
            "https://evil.example/github.com/dana/olo",
            "https://user@github.com/dana/olo",
            "https://github.com:8443/dana/olo",
            "ftp://github.com/dana/olo",
            "file:///etc/passwd",
            "ssh://git@github.com/dana/olo",
            "gitlab.com/dana/olo",
            "github.com.evil.example/dana/olo",
        ] {
            assert_eq!(parse_repo(non_github), Err(RepoError::NotGitHub), "input: {non_github:?}");
        }

        let long_owner = format!("{}/olo", "a".repeat(40));
        let long_name = format!("dana/{}", "a".repeat(101));
        for invalid in [
            "dana",
            "/olo",
            "dana/",
            "dana//olo",
            "dana/olo//",
            "dana/olo/releases",
            "https://github.com/dana/olo/releases",
            "https://github.com/dana/olo/tree/main",
            "https://github.com/dana",
            "https://github.com/",
            "dana/olo?tab=1",
            "dana/olo#readme",
            "git@github.com:dana/olo.git",
            "-dana/olo",
            "dana-/olo",
            "da--na/olo",
            "dana/.",
            "dana/..",
            "../olo",
            "./olo",
            "dana/o lo",
            "dana/olo\n",
            "dana/.git",
            long_owner.as_str(),
            long_name.as_str(),
        ] {
            assert_eq!(parse_repo(invalid), Err(RepoError::Invalid), "input: {invalid:?}");
        }
    }

    #[test]
    fn update_settings_round_trip_and_reject_bad_forks() {
        let dir = crate::test_dir::new("updates-");
        let file = dir.path().join("updates.json");
        assert_eq!(UpdateSettings::load_from(&file), UpdateSettings::default());
        assert_eq!(UpdateSettings::default().active_fork(), None);

        let on = UpdateSettings { use_fork: true, fork: "dana/olo".into() };
        on.save_to(&file).unwrap();
        let loaded = UpdateSettings::load_from(&file);
        assert_eq!(loaded, on);
        assert_eq!(loaded.active_fork().as_deref(), Some("dana/olo"));

        // Turning it off keeps the fork string remembered while switching back to official.
        let off = UpdateSettings { use_fork: false, fork: "dana/olo".into() };
        off.save_to(&file).unwrap();
        assert_eq!(UpdateSettings::load_from(&file).active_fork(), None);

        // Tampered non-GitHub fork or official repo is never treated as an active fork.
        let bad = UpdateSettings { use_fork: true, fork: "https://evil.example/dana/olo".into() };
        assert_eq!(bad.active_fork(), None);
        let official = UpdateSettings { use_fork: true, fork: "benmyles/olo".into() };
        assert_eq!(official.active_fork(), None);
    }
}
