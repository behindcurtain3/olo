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

/// The repository that published the release of Olo installed for this
/// account (`~/.local`, where Setup and Software Update install it): see
/// [`installed_repo_in`].
pub fn installed_repo() -> Option<String> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    installed_repo_in(&PathBuf::from(home).join(".local"))
}

/// The repository that published the release of Olo installed under
/// `prefix`, as `olo-release` records it in `share/olo/release.json`, in
/// canonical `owner/name` form (the official repository included). None
/// for an install from before the repository was recorded, a build from
/// source, or a record that can't be read. Only a regular file is read,
/// and no more than 64 KiB of it.
pub fn installed_repo_in(prefix: &Path) -> Option<String> {
    use std::io::Read as _;
    let path = prefix.join("share/olo/release.json");
    if !std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path).ok()?.take(64 * 1024).read_to_end(&mut bytes).ok()?;
    let record: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    parse_repo(record["repo"].as_str()?).ok()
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

#[cfg(test)]
mod tests {
    use super::*;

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
