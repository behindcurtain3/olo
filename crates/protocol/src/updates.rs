//! Installation receipts and per-installation choices for Software Update.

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
        let (host, path) =
            rest.split_once('/').ok_or_else(|| if rest.eq_ignore_ascii_case("github.com") || rest.eq_ignore_ascii_case("www.github.com") { RepoError::Invalid } else { RepoError::NotGitHub })?;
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
    pub folder: Option<PathBuf>,
    #[serde(default)]
    pub recorded: bool,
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
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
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
    /// Whether the person may choose a repository for releases.
    /// `OLO_UPGRADE_RELEASES=0` turns this off, for an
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
        let share = prefix?.join("share/olo");
        if share.join("version").is_file() {
            return None;
        }
        if let Ok(r) = installed_release_in(prefix?) {
            if r.version.is_some() || r.repo.is_some() {
                return None;
            }
            if r.folder.is_some() {
                return r.folder;
            }
        }
        let file = prefix?.join("share/olo/build-dir");
        Some(PathBuf::from(std::fs::read_to_string(file).ok()?.trim_end_matches('\n'))).filter(|p| p.is_absolute())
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

/// A repository always includes its owner, even for official releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Repository(String),
    Folder(PathBuf),
}

impl Source {
    pub fn official() -> Self {
        Self::Repository(OFFICIAL_REPO.into())
    }

    pub fn repository(&self) -> Option<&str> {
        match self {
            Self::Repository(name) => Some(name),
            Self::Folder(_) => None,
        }
    }

    pub fn folder(&self) -> Option<&Path> {
        match self {
            Self::Folder(path) => Some(path),
            Self::Repository(_) => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Repository(repo) => repo,
            Self::Folder(path) => path.to_str().unwrap_or_default(),
        }
    }
}

/// The running session publishes this alongside its offer. Only that
/// session decides which sources its installation and launch flags allow.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceState {
    pub installation: String,
    pub installed: Option<Source>,
    pub version: Option<String>,
    pub selected: Option<Source>,
    pub repositories: bool,
    pub folders: bool,
    pub generation: String,
    pub build: Option<String>,
    pub checked: Option<u64>,
    #[serde(default)]
    pub checking: bool,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub generation: String,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Use(Source),
    Build(String),
    Release { tag: String, version: String, checksum: Option<String> },
}

#[derive(Serialize, Deserialize)]
struct Selection {
    installation: String,
    source: Source,
}

#[derive(Default, Serialize, Deserialize)]
struct Choices {
    #[serde(flatten)]
    legacy: UpdateSettings,
    #[serde(default)]
    choices: std::collections::BTreeMap<PathBuf, Selection>,
    #[serde(flatten)]
    other: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Choices {
    fn read(path: &Path) -> std::io::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
}

/// Replacing a receipt counts as a new install even if the tag is the same.
/// Older installers wrote only version or build-dir.
fn installation(share: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    for name in ["release.json", "version", "build-dir"] {
        if let Ok(m) = std::fs::metadata(share.join(name)) {
            return format!("{name}:{}.{}.{}.{}", m.dev(), m.ino(), m.mtime(), m.mtime_nsec());
        }
    }
    String::new()
}

impl Sources {
    pub fn resolve(&self, bin: &Path, path: &Path, real: bool) -> SourceState {
        let prefix = bin.parent().unwrap_or(bin);
        let share = prefix.join("share/olo");
        let receipt = installed_release_in(prefix);
        let version = std::fs::read_to_string(share.join("version")).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let installed = match &receipt {
            Ok(r) if r.folder.is_some() && version.is_none() => r.folder.clone().map(Source::Folder),
            Ok(r) if r.version.is_some() || version.is_some() || r.repo.is_some() => {
                r.repo.clone().filter(|_| version.is_none() || r.version.is_none() || version == r.version).map(Source::Repository)
            }
            Ok(_) => self.build.clone().map(Source::Folder),
            Err(_) => None,
        };
        let version = version.or_else(|| receipt.as_ref().ok()?.version.clone());
        let mut state =
            SourceState { installation: installation(&share), installed, version, repositories: self.releases, folders: real && (self.releases || self.build.is_some()), ..Default::default() };
        let saved = real.then(|| Choices::read(path)).transpose();
        let selected = match saved {
            Ok(Some(settings)) if settings.choices.contains_key(prefix) => {
                let choice = &settings.choices[prefix];
                (choice.installation == state.installation).then(|| choice.source.clone())
            }
            Ok(Some(settings)) if receipt.as_ref().is_ok_and(|r| !r.recorded) => settings.legacy.active_fork().map(Source::Repository),
            Err(_) => {
                state.problem = Some("save".to_owned());
                None
            }
            _ => None,
        };
        let forced = std::env::var_os("OLO_UPGRADE_FROM").is_some() || !real;
        if forced {
            state.folders = false;
            state.repositories = false;
            state.selected = self.build.clone().map(Source::Folder);
        } else {
            if state.problem.is_some() {
                return state;
            }
            state.selected = selected.or_else(|| state.installed.clone()).or_else(|| (receipt.is_ok() && state.version.is_some()).then(Source::official)).filter(|s| state.allows(s, bin));
        }
        state
    }
}

impl SourceState {
    pub fn allows(&self, source: &Source, bin: &Path) -> bool {
        match source {
            Source::Repository(name) => self.repositories && parse_repo(name).as_ref() == Ok(name),
            Source::Folder(path) => self.folders && path.is_absolute() && path != bin && path.to_str().is_some_and(|s| !s.chars().any(char::is_control)),
        }
    }

    pub fn still_installed(&self, bin: &Path) -> bool {
        bin.parent().is_some_and(|p| self.installation == installation(&p.join("share/olo")))
    }

    pub fn remember(&self, bin: &Path, settings: &Path, source: Source) -> std::io::Result<()> {
        if !self.allows(&source, bin) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let prefix = bin.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        let mut saved = Choices::read(settings)?;
        if !self.still_installed(bin) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        saved.choices.insert(prefix.into(), Selection { installation: self.installation.clone(), source });
        write_atomic(settings, &serde_json::to_vec_pretty(&saved)?)
    }
}

/// Publish a completed file, leaving the last one intact if a write fails.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension(format!("new.{}.{}", std::process::id(), nonce()));
    let mut file = std::fs::File::create_new(&temp)?;
    let result = file.write_all(bytes).and_then(|_| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

pub fn nonce() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
}

/// Inspect a native Olo build without starting any of its programs.
pub fn check_folder(dir: &Path, bin: &Path) -> std::io::Result<()> {
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let bad = || std::io::Error::from(ErrorKind::InvalidData);
    if !dir.is_absolute() || dir.canonicalize()? == bin.canonicalize()? {
        return Err(bad());
    }
    let mut programs = vec!["olo-session", "olo-deskbar", "olo-app-server", "olo-preferences", "olo-release"];
    for file in std::fs::read_dir(dir)? {
        let file = file?;
        let name = file.file_name();
        let Some(name) = name.to_str().filter(|name| name.starts_with("olo-") && !name.contains('.')) else { continue };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
            continue;
        }
        let mut header = [0u8; 64];
        let mut program = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(file.path())?;
        program.read_exact(&mut header)?;
        let machine = match std::env::consts::ARCH {
            "x86_64" => 62,
            "aarch64" => 183,
            "riscv64" => 243,
            _ => return Err(bad()),
        };
        if &header[..7] != b"\x7fELF\x02\x01\x01" || !matches!(u16::from_le_bytes([header[16], header[17]]), 2 | 3) || u16::from_le_bytes([header[18], header[19]]) != machine {
            return Err(bad());
        }
        programs.retain(|p| *p != name);
    }
    let data = dir.ancestors().skip(1).take(4).map(|p| p.join("data")).find(|p| p.join("words/en.txt").is_file()).ok_or_else(bad)?;
    if !programs.is_empty()
        || !["words/en.txt", "brand/olo-wordmark.png", "fonts/NotoSans[wght].ttf"].iter().all(|p| data.join(p).is_file())
        || !std::fs::read_dir(data.join("icons/svg"))?.flatten().any(|f| f.path().extension().is_some_and(|e| e == "svg") && f.path().is_file())
    {
        return Err(bad());
    }
    Ok(())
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

    /// Each copy of Olo follows its own installation until the person
    /// chooses something else. The next install supersedes that choice.
    #[test]
    fn source_choices_survive_reopening_but_not_an_install_or_rollback() {
        let scratch = crate::test_dir::new("sources-");
        let root = scratch.path();
        let bin = root.join("bin");
        let share = root.join("share/olo");
        let path = root.join("updates.json");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let folder = Source::Folder(root.join("Garden plans/target/release"));
        let fork = Source::Repository("studio/olo".into());
        let official = Source::official();
        let read = || sources_with(&bin, true, None, None).resolve(&bin, &path, true);
        assert_eq!(read().selected, None);
        std::fs::write(share.join("version"), "1").unwrap();
        assert_eq!(read().installed, None);
        assert_eq!(read().selected, Some(official.clone()));
        UpdateSettings { use_fork: true, fork: fork.name().into() }.save_to(&path).unwrap();
        std::fs::write(share.join("build-dir"), folder.name()).unwrap();
        assert_eq!(read().selected.as_ref(), Some(&fork));
        assert!(sources_with(&bin, true, None, Some("0".into())).resolve(&bin, &path, true).selected.is_none());

        let all = [&official, &fork, &folder];
        for installed in all {
            let version = installed.repository().map(|_| "10");
            write_atomic(&share.join("version"), version.unwrap_or("").as_bytes()).unwrap();
            let receipt = serde_json::json!({"recorded": true, "repo": installed.repository(), "version": version, "folder": installed.folder()});
            write_atomic(&share.join("release.json"), receipt.to_string().as_bytes()).unwrap();
            assert_eq!(read().selected.as_ref(), Some(installed));
            for next in all {
                read().remember(&bin, &path, next.clone()).unwrap();
                let opened = read();
                assert_eq!(opened.installed.as_ref(), Some(installed));
                assert_eq!(opened.selected.as_ref(), Some(next));
                assert!(opened.remember(&bin, &path.join("unwritable"), official.clone()).is_err());
                assert_eq!(read().selected.as_ref(), Some(next));
                write_atomic(&share.join("release.json"), receipt.to_string().as_bytes()).unwrap();
                assert_eq!(read().selected.as_ref(), Some(installed));
            }
        }
    }
}
