//! Arch Linux's packages, read natively (OS Updates on Arch and the
//! systems made from it, CachyOS's included), and changed through libalpm,
//! pacman's own library, opened when it's needed (Olo's releases are built
//! on Fedora, which has none, so nothing links it).
//!
//! - [`Config`]: `/etc/pacman.conf` and the files it includes (the
//!   mirror lists), its repositories in their order, each one's servers
//!   with `$repo` and `$arch` filled in (CachyOS's `$arch_v4` too).
//! - [`local`] and [`sync`]: the installed packages (pacman's local
//!   database, a folder a package) and a repository's list (a tar,
//!   gzip's or zstd's, of the same `desc` files).
//! - [`vercmp`]: two versions compared as pacman compares them
//!   (`alpm_pkg_vercmp`: epoch, then version and release by rpmvercmp's
//!   rules).
//! - [`updates`]: each installed package a repository has newer, from
//!   the first repository that has it, as `pacman -Qu` says.
//! - [`refresh`]: the lists fetched afresh from the mirrors into a
//!   folder of Olo's own (as `checkupdates`), never pacman's: checking
//!   doesn't leave the system's lists newer than its packages, which
//!   would make a later install a partial upgrade.
//! - [`history`]: what pacman did, from its log.
//! - [`alpm`]: a change to the packages in one libalpm transaction, its
//!   plan reviewed and then carried out as it was planned.
//! - [`care`]: what follows an update (CachyOS's updater's tasks): Arch's
//!   news, `.pacnew` files, orphans, the package cache, programs still
//!   running old libraries.

pub mod alpm;
pub mod care;
pub mod changes;
#[doc(hidden)]
#[cfg(any(test, feature = "fixtures"))]
pub mod fake;
pub mod history;
pub mod refresh;
pub mod security;

use std::{
    cmp::Ordering,
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
};

pub use refresh::refresh;

/// Whether this computer's packages are pacman's: it's there, and no
/// dnf is (a Fedora with pacman installed for building is still Fedora).
pub fn here() -> bool {
    Path::new("/usr/bin/pacman").exists() && !["/usr/bin/dnf5", "/usr/bin/dnf"].iter().any(|p| Path::new(p).exists())
}

/// pacman's settings: `/etc/pacman.conf` and what it includes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    /// Where pacman keeps its databases (`/var/lib/pacman`).
    pub db_path: PathBuf,
    /// Where it keeps the packages it downloads.
    pub cache_dirs: Vec<PathBuf>,
    pub log_file: PathBuf,
    /// The architectures it takes: the processor's (`auto`) and, on
    /// CachyOS, its levels; the first is `$arch` in a server's address.
    pub architectures: Vec<String>,
    /// Packages never updated (`IgnorePkg`; `*` and `?` as a shell's).
    pub ignore: Vec<String>,
    /// Never removed (`HoldPkg`).
    pub hold: Vec<String>,
    /// The repositories, in the order pacman looks in them.
    pub repos: Vec<Repo>,
    /// Groups never updated (`IgnoreGroup`).
    pub ignore_groups: Vec<String>,
    /// Files an update leaves as they are, its own written beside them as
    /// `.pacnew` (`NoUpgrade`), and files never written (`NoExtract`).
    pub no_upgrade: Vec<String>,
    pub no_extract: Vec<String>,
    /// Where pacman's hooks are, besides libalpm's own (`HookDir`).
    pub hook_dirs: Vec<PathBuf>,
    /// pacman's keyring (`GPGDir`).
    pub gpg_dir: PathBuf,
    /// `SigLevel`, `LocalFileSigLevel` and `RemoteFileSigLevel`, as words.
    pub sig_level: Vec<String>,
    pub local_file_sig_level: Vec<String>,
    pub remote_file_sig_level: Vec<String>,
    /// Packages downloaded at once (`ParallelDownloads`).
    pub parallel_downloads: u32,
    /// The user that downloads (`DownloadUser`), and what of its sandbox
    /// is turned off (`DisableSandboxFilesystem`, `…Syscalls`,
    /// `…Network`; `DisableSandbox` covers only files and syscalls).
    pub download_user: Option<String>,
    pub disable_sandbox_filesystem: bool,
    pub disable_sandbox_syscalls: bool,
    pub disable_sandbox_network: bool,
    pub use_syslog: bool,
    pub check_space: bool,
    pub disable_download_timeout: bool,
}

/// A repository pacman.conf names.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Repo {
    pub name: String,
    /// Where its packages and list are, in the order tried.
    pub servers: Vec<String>,
    /// The file its servers are said in (a mirror list, or pacman.conf).
    pub file: PathBuf,
    /// Its own `SigLevel` and `Usage`, as words.
    pub sig_level: Vec<String>,
    pub usage: Vec<String>,
}

impl Config {
    /// pacman.conf under `root` ("/" for this computer's), with every
    /// file it includes.
    pub fn read(root: &Path) -> std::io::Result<Config> {
        let at = |p: &str| root.join(p.trim_start_matches('/'));
        let conf = at("/etc/pacman.conf");
        let mut c = Config { db_path: at("/var/lib/pacman"), log_file: at("/var/log/pacman.log"), gpg_dir: at("/etc/pacman.d/gnupg"), parallel_downloads: 1, ..Default::default() };
        let mut arch = vec!["auto".to_owned()];
        let mut section = String::new();
        let mut lines = Vec::new();
        include(&conf, root, &mut lines, 0)?;
        let mut servers: HashMap<String, (Vec<String>, PathBuf)> = HashMap::new();
        for (file, line) in lines {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_owned();
                if section != "options" && !c.repos.iter().any(|r| r.name == section) {
                    c.repos.push(Repo { name: section.clone(), ..Default::default() });
                }
                continue;
            }
            let (key, value) = line.split_once('=').map_or((line, ""), |(k, v)| (k.trim(), v.trim()));
            if section == "options" {
                let words = || value.split_whitespace().map(str::to_owned);
                match key {
                    "DBPath" => c.db_path = at(value),
                    "CacheDir" => c.cache_dirs.push(at(value)),
                    "LogFile" => c.log_file = at(value),
                    "Architecture" => arch = words().collect(),
                    "IgnorePkg" => c.ignore.extend(words()),
                    "HoldPkg" => c.hold.extend(words()),
                    "IgnoreGroup" => c.ignore_groups.extend(words()),
                    "NoUpgrade" => c.no_upgrade.extend(words()),
                    "NoExtract" => c.no_extract.extend(words()),
                    "HookDir" => c.hook_dirs.push(at(value)),
                    "GPGDir" => c.gpg_dir = at(value),
                    "SigLevel" => c.sig_level.extend(words()),
                    "LocalFileSigLevel" => c.local_file_sig_level.extend(words()),
                    "RemoteFileSigLevel" => c.remote_file_sig_level.extend(words()),
                    "ParallelDownloads" => c.parallel_downloads = value.parse().unwrap_or(1).max(1),
                    "DownloadUser" if !value.is_empty() => c.download_user = Some(value.to_owned()),
                    "DisableSandbox" => (c.disable_sandbox_filesystem, c.disable_sandbox_syscalls) = (true, true),
                    "DisableSandboxFilesystem" => c.disable_sandbox_filesystem = true,
                    "DisableSandboxSyscalls" => c.disable_sandbox_syscalls = true,
                    "DisableSandboxNetwork" => c.disable_sandbox_network = true,
                    "UseSyslog" => c.use_syslog = true,
                    "CheckSpace" => c.check_space = true,
                    "DisableDownloadTimeout" => c.disable_download_timeout = true,
                    _ => {}
                }
            } else if (key == "SigLevel" || key == "Usage") && !section.is_empty() {
                if let Some(r) = c.repos.iter_mut().find(|r| r.name == section) {
                    let words = value.split_whitespace().map(str::to_owned);
                    if key == "SigLevel" { r.sig_level.extend(words) } else { r.usage.extend(words) }
                }
            } else if key == "Server" && !section.is_empty() {
                let entry = servers.entry(section.clone()).or_default();
                entry.0.push(value.to_owned());
                if entry.1.as_os_str().is_empty() {
                    entry.1 = file;
                }
            }
        }
        if c.cache_dirs.is_empty() {
            c.cache_dirs.push(at("/var/cache/pacman/pkg"));
        }
        if c.hook_dirs.is_empty() {
            c.hook_dirs.push(at("/etc/pacman.d/hooks"));
        }
        c.architectures = architectures(&arch);
        let first = c.architectures.first().cloned().unwrap_or_default();
        for r in &mut c.repos {
            if let Some((list, file)) = servers.remove(&r.name) {
                r.servers = list.iter().map(|s| s.replace("$repo", &r.name).replace("$arch", &first).trim_end_matches('/').to_owned()).collect();
                r.file = file;
            }
        }
        Ok(c)
    }

    /// The repositories' lists pacman has (`sync/NAME.db`), or those in
    /// `db_path` (Olo's copy).
    pub fn list_path(db_path: &Path, repo: &str) -> PathBuf {
        db_path.join("sync").join(format!("{repo}.db"))
    }

    /// Whether `name` is one pacman.conf leaves out of updates.
    pub fn ignores(&self, name: &str) -> bool {
        self.ignore.iter().any(|p| glob(p, name))
    }
}

/// `path`'s lines, with those of every file it includes (`Include =`,
/// a glob's matches in order) in their place, each with the file it's in.
fn include(path: &Path, root: &Path, out: &mut Vec<(PathBuf, String)>, depth: u32) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path)?;
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Include").map(str::trim_start).and_then(|r| r.strip_prefix('=')) {
            if depth < 8 {
                for file in expand(&root.join(v.trim().trim_start_matches('/'))) {
                    // (A file that's gone is pacman's warning, not a stop.)
                    let _ = include(&file, root, out, depth + 1);
                }
            }
            continue;
        }
        out.push((path.to_owned(), line.to_owned()));
    }
    Ok(())
}

/// A path whose last part may hold `*` (`/etc/pacman.d/*.conf`): the
/// files it names, in order.
fn expand(path: &Path) -> Vec<PathBuf> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![path.to_owned()];
    }
    let Some(dir) = path.parent() else { return Vec::new() };
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| glob(&name, &n.to_string_lossy()))).collect();
    found.sort();
    found
}

/// Whether `name` fits the shell pattern `pattern` (`*`, `?`).
pub fn glob(pattern: &str, name: &str) -> bool {
    fn at(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => at(&p[1..], n) || (!n.is_empty() && at(p, &n[1..])),
            (Some(b'?'), Some(_)) => at(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a == b => at(&p[1..], &n[1..]),
            _ => false,
        }
    }
    at(pattern.as_bytes(), name.as_bytes())
}

/// The architectures `Architecture` says: `auto` is the processor's,
/// and on CachyOS's pacman also the levels it runs (x86_64_v3, _v4),
/// as `/proc/cpuinfo`'s flags show them.
fn architectures(said: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for a in said {
        if a == "auto" {
            let machine = machine();
            out.push(machine.clone());
            if machine == "x86_64" {
                let flags = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
                let flags: Vec<&str> = flags.lines().find(|l| l.starts_with("flags")).map(|l| l.split_whitespace().collect()).unwrap_or_default();
                let has = |f: &[&str]| f.iter().all(|x| flags.contains(x));
                let v3 = has(&["avx", "avx2", "bmi1", "bmi2", "f16c", "fma", "movbe", "xsave"]);
                if v3 {
                    out.push("x86_64_v3".into());
                    if has(&["avx512f", "avx512bw", "avx512cd", "avx512dq", "avx512vl"]) {
                        out.push("x86_64_v4".into());
                    }
                }
            }
        } else if !out.contains(a) {
            out.push(a.clone());
        }
    }
    out
}

/// The processor's architecture, as `uname -m` says it.
fn machine() -> String {
    // SAFETY: uname fills the struct it's given.
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) == 0 {
            return std::ffi::CStr::from_ptr(u.machine.as_ptr()).to_string_lossy().into_owned();
        }
    }
    std::env::consts::ARCH.to_owned()
}

/// A package: installed (from pacman's local database) or in a
/// repository's list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Package {
    pub name: String,
    /// "1:2.3-4": epoch (when there is one), version, release.
    pub version: String,
    pub desc: String,
    pub url: String,
    pub arch: String,
    /// The package it's built from, with others (`%BASE%`).
    pub base: String,
    pub build_date: i64,
    /// Installed: when.
    pub install_date: i64,
    pub packager: String,
    /// Bytes installed, and (in a repository) to download.
    pub isize: u64,
    pub csize: u64,
    /// Installed only as another package's dependency (`%REASON%` 1).
    pub dependency: bool,
    pub licenses: Vec<String>,
    pub depends: Vec<String>,
    pub optdepends: Vec<String>,
    pub provides: Vec<String>,
    pub conflicts: Vec<String>,
    pub replaces: Vec<String>,
    /// In a repository: its file's name there.
    pub filename: String,
    /// The repository it's in ("" installed).
    pub repo: String,
}

impl Package {
    /// One package from a `desc` file's text (and `repo`, its list's).
    pub fn parse(text: &str, repo: &str) -> Package {
        let mut p = Package { repo: repo.to_owned(), ..Default::default() };
        let mut key = "";
        for line in text.lines() {
            if line.len() > 2 && line.starts_with('%') && line.ends_with('%') {
                key = line;
                continue;
            }
            if line.is_empty() {
                continue;
            }
            let num = || line.trim().parse().unwrap_or(0);
            match key {
                "%NAME%" => p.name = line.to_owned(),
                "%VERSION%" => p.version = line.to_owned(),
                "%DESC%" => p.desc = line.to_owned(),
                "%URL%" => p.url = line.to_owned(),
                "%ARCH%" => p.arch = line.to_owned(),
                "%BASE%" => p.base = line.to_owned(),
                "%BUILDDATE%" => p.build_date = num() as i64,
                "%INSTALLDATE%" => p.install_date = num() as i64,
                "%PACKAGER%" => p.packager = line.to_owned(),
                "%SIZE%" | "%ISIZE%" => p.isize = num(),
                "%CSIZE%" => p.csize = num(),
                "%REASON%" => p.dependency = line.trim() == "1",
                "%LICENSE%" => p.licenses.push(line.to_owned()),
                "%DEPENDS%" => p.depends.push(line.to_owned()),
                "%OPTDEPENDS%" => p.optdepends.push(line.to_owned()),
                "%PROVIDES%" => p.provides.push(line.to_owned()),
                "%CONFLICTS%" => p.conflicts.push(line.to_owned()),
                "%REPLACES%" => p.replaces.push(line.to_owned()),
                "%FILENAME%" => p.filename = line.to_owned(),
                _ => {}
            }
        }
        p
    }

    /// "name-version", as pacman names it in its database and log.
    pub fn id(&self) -> String {
        format!("{}-{}", self.name, self.version)
    }
}

/// A dependency's name, without the version it asks for or what it's
/// for ("glibc>=2.40" → "glibc"; "python: for the script" → "python").
pub fn dep_name(dep: &str) -> &str {
    let dep = dep.split(':').next().unwrap_or(dep);
    dep.split(['<', '>', '=']).next().unwrap_or(dep).trim()
}

/// The installed packages, from pacman's local database under
/// `db_path`, by name.
pub fn local(db_path: &Path) -> std::io::Result<Vec<Package>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(db_path.join("local"))?.flatten() {
        if let Ok(text) = std::fs::read_to_string(e.path().join("desc")) {
            let p = Package::parse(&text, "");
            if !p.name.is_empty() {
                out.push(p);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// A repository's packages, from its list at `path` (a tar, gzip's,
/// zstd's or neither), each marked as `repo`'s.
pub fn sync(path: &Path, repo: &str) -> std::io::Result<Vec<Package>> {
    let mut out = Vec::new();
    let mut archive = tar::Archive::new(unpacked(path)?);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.path().is_ok_and(|p| p.file_name().is_some_and(|n| n == "desc")) {
            continue;
        }
        let mut text = String::new();
        entry.read_to_string(&mut text)?;
        let p = Package::parse(&text, repo);
        if !p.name.is_empty() {
            out.push(p);
        }
    }
    Ok(out)
}

/// A tar at `path` as it reads unpacked: gzip's, zstd's, or as it is.
fn unpacked(path: &Path) -> std::io::Result<Box<dyn Read>> {
    let mut f = std::fs::File::open(path)?;
    let mut magic = [0u8; 4];
    let n = f.read(&mut magic)?;
    drop(f);
    let file = std::fs::File::open(path)?;
    Ok(match &magic[..n] {
        [0x1f, 0x8b, ..] => Box::new(flate2::read::GzDecoder::new(file)),
        [0x28, 0xb5, 0x2f, 0xfd] => Box::new(zstd::stream::read::Decoder::new(file)?),
        _ => Box::new(file),
    })
}

/// A package file's own description (its `.PKGINFO`, which pacman puts
/// first): name, version, architecture, description, installed size.
/// Only as much of the file is unpacked as comes before it.
pub fn package_info(path: &Path) -> std::io::Result<Package> {
    let mut archive = tar::Archive::new(unpacked(path)?);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.path().is_ok_and(|p| p.as_os_str() == ".PKGINFO") {
            continue;
        }
        let mut text = String::new();
        entry.read_to_string(&mut text)?;
        let mut p = Package::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once(" = ") else { continue };
            match k {
                "pkgname" => p.name = v.to_owned(),
                "pkgbase" => p.base = v.to_owned(),
                "pkgver" => p.version = v.to_owned(),
                "pkgdesc" => p.desc = v.to_owned(),
                "arch" => p.arch = v.to_owned(),
                "size" => p.isize = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        return Ok(p);
    }
    Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "no .PKGINFO"))
}

/// Every repository's packages, in pacman.conf's order, from the lists
/// under `db_path` (pacman's, or Olo's copy); a list that can't be read
/// is left out, and said.
pub fn repos(config: &Config, db_path: &Path) -> (Vec<(String, Vec<Package>)>, Vec<String>) {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for r in &config.repos {
        match sync(&Config::list_path(db_path, &r.name), &r.name) {
            Ok(ps) => out.push((r.name.clone(), ps)),
            Err(e) => problems.push(format!("{}: {e}", r.name)),
        }
    }
    (out, problems)
}

/// An installed package, and the newer one a repository has.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub installed: Package,
    pub new: Package,
}

/// Each installed package that the first repository having it has newer
/// (and pacman.conf doesn't ignore), as `pacman -Qu` says; a package no
/// repository has (built by hand, from the AUR) has none.
pub fn updates(config: &Config, installed: &[Package], repos: &[(String, Vec<Package>)]) -> Vec<Update> {
    let index: Vec<HashMap<&str, &Package>> = repos.iter().map(|(_, ps)| ps.iter().map(|p| (p.name.as_str(), p)).collect()).collect();
    let mut out = Vec::new();
    for p in installed {
        if config.ignores(&p.name) {
            continue;
        }
        if let Some(new) = index.iter().find_map(|i| i.get(p.name.as_str()))
            && vercmp(&new.version, &p.version) == Ordering::Greater
        {
            out.push(Update { installed: p.clone(), new: (*new).clone() });
        }
    }
    out
}

/// Two versions ("1:2.3.1-4") compared as pacman compares them
/// (`alpm_pkg_vercmp`): the epoch, then the version, then the release
/// where both have one, each by rpmvercmp's rules.
pub fn vercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (e1, v1, r1) = evr(a);
    let (e2, v2, r2) = evr(b);
    rpmvercmp(e1, e2).then_with(|| rpmvercmp(v1, v2)).then_with(|| match (r1, r2) {
        (Some(r1), Some(r2)) => rpmvercmp(r1, r2),
        _ => Ordering::Equal,
    })
}

/// "1:2.3-4" → ("1", "2.3", Some("4")); no epoch is "0".
pub(crate) fn evr(s: &str) -> (&str, &str, Option<&str>) {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let (epoch, rest) = if s.as_bytes().get(digits) == Some(&b':') { (if digits == 0 { "0" } else { &s[..digits] }, &s[digits + 1..]) } else { ("0", s) };
    match rest.rfind('-') {
        Some(i) => (epoch, &rest[..i], Some(&rest[i + 1..])),
        None => (epoch, rest, None),
    }
}

/// rpmvercmp, as libalpm has it: runs of digits compared as numbers,
/// runs of letters as text, separators' lengths compared; what's left
/// over decides (a letter left loses, "1.0a" being older than "1.0").
fn rpmvercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (si, sj) = (i, j);
        while i < a.len() && !a[i].is_ascii_alphanumeric() {
            i += 1;
        }
        while j < b.len() && !b[j].is_ascii_alphanumeric() {
            j += 1;
        }
        if i >= a.len() || j >= b.len() {
            break;
        }
        if i - si != j - sj {
            return (i - si).cmp(&(j - sj));
        }
        let (pi, pj) = (i, j);
        let num = a[i].is_ascii_digit();
        let run = |s: &[u8], k: &mut usize| {
            while *k < s.len() && if num { s[*k].is_ascii_digit() } else { s[*k].is_ascii_alphabetic() } {
                *k += 1;
            }
        };
        run(a, &mut i);
        run(b, &mut j);
        if pj == j {
            return if num { Ordering::Greater } else { Ordering::Less };
        }
        let (mut x, mut y) = (&a[pi..i], &b[pj..j]);
        if num {
            while x.first() == Some(&b'0') {
                x = &x[1..];
            }
            while y.first() == Some(&b'0') {
                y = &y[1..];
            }
            if x.len() != y.len() {
                return x.len().cmp(&y.len());
            }
        }
        match x.cmp(y) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    let (ea, eb) = (i >= a.len(), j >= b.len());
    if ea && eb {
        Ordering::Equal
    } else if (ea && !b[j].is_ascii_alphabetic()) || (!ea && a[i].is_ascii_alphabetic()) {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn scratch(what: &str) -> tempfile::TempDir {
        crate::test_dir::new(&format!("olo-pacman-{what}-"))
    }

    pub fn write(root: &Path, p: &str, text: &str) {
        let p = root.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// Each answer as pacman's own `vercmp` gives it (cases from its test
    /// suite, and versions met on CachyOS): a wrong one is an update
    /// missed, or one offered over and over.
    #[test]
    fn versions_compare_as_pacman_compares_them() {
        use Ordering::*;
        let cases = [
            ("1.5.0", "1.5.0", Equal),
            ("1.5.1", "1.5.0", Greater),
            ("1.5.1", "1.5", Greater),
            ("1.5.0-1", "1.5.0-1", Equal),
            ("1.5.0-1", "1.5.0-2", Less),
            ("1.5.0-1", "1.5.1-1", Less),
            ("1.5.0-2", "1.5.1-1", Less),
            ("1.5-1", "1.5", Equal),
            ("1.5a", "1.5", Less),
            ("1.5b", "1.5a", Greater),
            ("1.5", "1.5.1", Less),
            ("1.1beta", "1.1", Less),
            ("1.1.alpha", "1.1", Greater),
            ("1.1", "1.1.p1", Less),
            ("1.1a", "1.1.1", Less),
            ("1.0", "1.0.a", Less),
            ("1:1.0", "1.0", Greater),
            ("1:1.0", "2.0", Greater),
            ("2:1.0", "1:2.0", Greater),
            ("1.0", "1:1.0", Less),
            ("0:1.0", "1.0", Equal),
            ("1.0", "1_0", Equal),
            ("1.0", "1..0", Less),
            ("1.0", "1.0.0", Less),
            ("1.001", "1.1", Equal),
            ("1.10", "1.9", Greater),
            ("7.3.8-1", "7.3.10-1", Less),
            ("46.2-4", "46.2-3", Greater),
            ("1.59.0-1.1", "1.59.0-1", Greater),
        ];
        for (a, b, want) in cases {
            assert_eq!(vercmp(a, b), want, "{a} vs {b}");
            assert_eq!(vercmp(b, a), want.reverse(), "{b} vs {a}");
        }
    }

    #[test]
    fn disabling_the_sandbox_leaves_network_isolation_alone() {
        let root = scratch("sandbox");
        for (option, flags) in [("DisableSandbox", (true, true, false)), ("DisableSandboxNetwork", (false, false, true))] {
            write(root.path(), "etc/pacman.conf", &format!("[options]\n{option}\n"));
            let c = Config::read(root.path()).unwrap();
            assert_eq!((c.disable_sandbox_filesystem, c.disable_sandbox_syscalls, c.disable_sandbox_network), flags);
        }
    }

    /// pacman.conf as CachyOS writes it: repositories in order, each
    /// one's servers from its mirror list with `$repo` and `$arch`
    /// (`$arch_v4` too) filled in, IgnorePkg's patterns, and a list
    /// read from its tar (zstd's or gzip's); then the updates, as
    /// pacman says them: the first repository's version, not a later
    /// one's, ignored packages and packages no repository has left out.
    #[test]
    fn updates_as_pacman_finds_them() {
        let tmp = scratch("conf");
        let root = tmp.path().to_path_buf();
        write(
            &root,
            "etc/pacman.conf",
            "[options]\nArchitecture = x86_64\nIgnorePkg = linux* held\nHoldPkg = pacman glibc\n#CacheDir = /nope\n\n[cachyos-znver4]\nInclude = /etc/pacman.d/cachyos-v4-mirrorlist\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n\n[own]\nServer = file:///srv/own/\n",
        );
        write(&root, "etc/pacman.d/cachyos-v4-mirrorlist", "Server = https://cdn.cachyos.org/repo/$arch_v4/$repo\n");
        write(&root, "etc/pacman.d/mirrorlist", "## a comment\nServer = https://geo.mirror.pkgbuild.com/$repo/os/$arch\n#Server = https://not.this/\n");
        let c = Config::read(&root).unwrap();
        assert_eq!(c.repos.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["cachyos-znver4", "core", "extra", "own"]);
        assert_eq!(c.repos[0].servers, ["https://cdn.cachyos.org/repo/x86_64_v4/cachyos-znver4"]);
        assert_eq!(c.repos[2].servers, ["https://geo.mirror.pkgbuild.com/extra/os/x86_64"]);
        assert_eq!(c.repos[2].file, root.join("etc/pacman.d/mirrorlist"));
        assert_eq!((c.ignores("linux-zen"), c.ignores("held"), c.ignores("bash")), (true, true, false));
        assert_eq!(c.hold, ["pacman", "glibc"]);
        assert_eq!(c.cache_dirs, [root.join("var/cache/pacman/pkg")]);

        let desc = |name: &str, version: &str| {
            format!(
                "%FILENAME%\n{name}-{version}-x86_64.pkg.tar.zst\n\n%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%DESC%\nThe {name} package\n\n%CSIZE%\n1000\n\n%ISIZE%\n4000\n\n%DEPENDS%\nglibc>=2.40\nzlib\n\n"
            )
        };
        let list = |path: &str, packages: &[(&str, &str)], zstd: bool| {
            let mut tar = tar::Builder::new(Vec::new());
            for (n, v) in packages {
                let text = desc(n, v);
                let mut h = tar::Header::new_gnu();
                h.set_size(text.len() as u64);
                h.set_mode(0o644);
                h.set_cksum();
                tar.append_data(&mut h, format!("{n}-{v}/desc"), text.as_bytes()).unwrap();
            }
            let raw = tar.into_inner().unwrap();
            let bytes = if zstd {
                zstd::encode_all(&raw[..], 3).unwrap()
            } else {
                let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                std::io::Write::write_all(&mut e, &raw).unwrap();
                e.finish().unwrap()
            };
            std::fs::create_dir_all(root.join("var/lib/pacman/sync")).unwrap();
            std::fs::write(root.join(path), bytes).unwrap();
        };
        list("var/lib/pacman/sync/cachyos-znver4.db", &[("bash", "5.3.20-3"), ("just", "1.59.0-1.1")], true);
        list("var/lib/pacman/sync/core.db", &[("bash", "5.3.21-1"), ("linux-zen", "7.4-1"), ("zlib", "1:1.3.1-2")], false);
        list("var/lib/pacman/sync/extra.db", &[("just", "1.59.0-1"), ("held", "2-1")], false);
        for (n, v, dep) in [("bash", "5.3.20-2", "0"), ("just", "1.58.0-1", "0"), ("zlib", "1:1.3.1-2", "1"), ("linux-zen", "7.3-1", "0"), ("held", "1-1", "0"), ("from-aur", "1-1", "0")] {
            write(&root, &format!("var/lib/pacman/local/{n}-{v}/desc"), &format!("%NAME%\n{n}\n\n%VERSION%\n{v}\n\n%REASON%\n{dep}\n\n"));
        }
        let installed = local(&c.db_path).unwrap();
        assert!(installed.iter().find(|p| p.name == "zlib").unwrap().dependency);
        let (lists, problems) = repos(&c, &c.db_path);
        assert_eq!(problems.len(), 1, "own's list isn't there: {problems:?}");
        let just = lists[0].1.iter().find(|p| p.name == "just").unwrap();
        assert_eq!((just.csize, just.isize, just.depends.as_slice(), just.repo.as_str()), (1000, 4000, &["glibc>=2.40".to_owned(), "zlib".to_owned()][..], "cachyos-znver4"));
        let found: Vec<(String, String, String)> = updates(&c, &installed, &lists).into_iter().map(|u| (u.new.name, u.new.version, u.new.repo)).collect();
        // bash: CachyOS's 5.3.20-3 (its first repository), not core's
        // newer 5.3.21-1, as pacman takes it.
        assert_eq!(found, [("bash".to_owned(), "5.3.20-3".to_owned(), "cachyos-znver4".to_owned()), ("just".to_owned(), "1.59.0-1.1".to_owned(), "cachyos-znver4".to_owned()),]);
        assert_eq!(dep_name("python-gobject: for the tray"), "python-gobject");
    }

    /// A package file's own description, as makepkg writes it, is read
    /// from its start: what a reinstall or an undo from the cache shows.
    #[test]
    fn a_package_file_says_what_it_is() {
        let tmp = scratch("pkginfo");
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let info = "# Generated by makepkg 7.0.0\npkgname = vulkan-swrast\npkgbase = mesa\npkgver = 3:26.3.1-5\npkgdesc = Vulkan software rasteriser\nurl = https://www.mesa3d.org/\nbuilddate = 1796000000\nsize = 17932288\narch = x86_64_v4\ndepend = libdrm\n";
        let mut tar = tar::Builder::new(Vec::new());
        for (name, text) in [(".PKGINFO", info), (".MTREE", "binary"), ("usr/lib/libvulkan_lvp.so", "elf")] {
            let mut h = tar::Header::new_gnu();
            h.set_size(text.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, name, text.as_bytes()).unwrap();
        }
        let file = dir.join("vulkan-swrast-3:26.3.1-5-x86_64_v4.pkg.tar.zst");
        std::fs::write(&file, zstd::encode_all(&tar.into_inner().unwrap()[..], 3).unwrap()).unwrap();
        let p = package_info(&file).unwrap();
        assert_eq!((p.name.as_str(), p.base.as_str(), p.version.as_str(), p.arch.as_str(), p.isize), ("vulkan-swrast", "mesa", "3:26.3.1-5", "x86_64_v4", 17_932_288));
        std::fs::write(&file, b"not a package").unwrap();
        assert!(package_info(&file).is_err());
    }
}

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;
