//! Doctor and the Installer use libalpm on Arch and PackageKit on
//! Fedora and Debian (its apt backend). Each call waits for one transaction off the UI thread and
//! reports progress as it goes.

pub mod arch;
pub mod kit;

use std::{collections::HashMap, path::Path};

use zvariant::{DynamicType, OwnedObjectPath, OwnedValue};

use crate::{Result, bus};

const DEST: &str = "org.freedesktop.PackageKit";
const PATH: &str = "/org/freedesktop/PackageKit";
const IFACE: &str = "org.freedesktop.PackageKit";
const TRANSACTION: &str = "org.freedesktop.PackageKit.Transaction";

/// Filters (a bit for each of PackageKit's `PkFilterEnum`).
const FILTER_NONE: u64 = 1 << 1;
const FILTER_INSTALLED: u64 = 1 << 2;
const FILTER_NOT_INSTALLED: u64 = 1 << 3;
const FILTER_NEWEST: u64 = 1 << 16;
/// Only packages from trusted (signed) sources.
const ONLY_TRUSTED: u64 = 1 << 1;
/// `PkInfoEnum`: installed.
const INFO_INSTALLED: u32 = 1;

/// The session and `olo-updates --check` can start without a connection
/// to app_server. Read only their switch, once a check is due.
pub fn automatic_checks() -> bool {
    #[derive(serde::Deserialize)]
    struct Choice {
        check_for_system_updates: Option<bool>,
    }
    let path = std::env::var_os("OLO_APP_SERVER_SETTINGS").map(std::path::PathBuf::from).unwrap_or_else(|| olo_xdg::config_dir().join("app_server.json"));
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Choice>(&b).ok()?.check_for_system_updates).unwrap_or(true)
}

/// A package: PackageKit's id ("name;version;arch;repository").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub id: String,
    pub installed: bool,
    pub summary: String,
}

impl Package {
    pub fn name(&self) -> &str {
        self.id.split(';').next().unwrap_or_default()
    }

    pub fn version(&self) -> &str {
        self.id.split(';').nth(1).unwrap_or_default()
    }
}

/// How a transaction is going.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// Done so far, of 100.
    Percent(u32),
    /// What it's doing ("Downloading", "Installing").
    Status(&'static str),
    /// The package it's on.
    Package(String),
}

/// PackageKit's `PkStatusEnum`, said plainly (those worth saying).
fn status(n: u32) -> Option<&'static str> {
    Some(match n {
        2 => "Waiting",
        3 => "Setting up",
        5 => "Removing",
        6 => "Refreshing the package lists",
        8 => "Downloading",
        9 => "Installing",
        10 => "Updating",
        11 => "Cleaning up",
        13 => "Resolving dependencies",
        14 => "Checking signatures",
        16 => "Testing the changes",
        17 => "Committing the changes",
        24 => "Waiting for another package job",
        25 => "Waiting for the package manager",
        30 => "Loading the package lists",
        _ => return None,
    })
}

/// Run `method` on a new transaction and wait for it to finish: the
/// packages it told of, or what went wrong.
fn transaction<B>(method: &str, body: &B, progress: &mut dyn FnMut(Progress)) -> Result<Vec<Package>>
where
    B: serde::Serialize + DynamicType,
{
    let conn = bus::system()?;
    let path: OwnedObjectPath = bus::call(conn, DEST, PATH, IFACE, "CreateTransaction", &())?;
    // (Listening before it starts: its signals are only for its path.)
    let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(DEST)?.path(path.as_str())?.build();
    let signals = zbus::blocking::MessageIterator::for_match_rule(rule, conn, Some(1024))?;
    // A person may be asked (polkit) for an untrusted package.
    let _ = bus::call::<_, ()>(conn, DEST, path.as_str(), TRANSACTION, "SetHints", &(vec!["interactive=true".to_string()],));
    bus::call::<_, ()>(conn, DEST, path.as_str(), TRANSACTION, method, body)?;
    let mut packages = Vec::new();
    let mut error = None;
    for m in signals {
        let m = m?;
        let header = m.header();
        let Some(member) = header.member() else { continue };
        match member.as_str() {
            "Package" => {
                if let Ok((info, id, summary)) = m.body().deserialize::<(u32, String, String)>() {
                    progress(Progress::Package(id.split(';').next().unwrap_or_default().to_owned()));
                    packages.push(Package { id, installed: info == INFO_INSTALLED, summary });
                }
            }
            "ErrorCode" => {
                if let Ok((_, details)) = m.body().deserialize::<(u32, String)>() {
                    error = Some(details);
                }
            }
            "PropertiesChanged" => {
                if let Ok((_, changed, _)) = m.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>() {
                    if let Some(p) = changed.get("Percentage").and_then(|v| u32::try_from(v.clone()).ok()).filter(|p| *p <= 100) {
                        progress(Progress::Percent(p));
                    }
                    if let Some(s) = changed.get("Status").and_then(|v| u32::try_from(v.clone()).ok()).and_then(status) {
                        progress(Progress::Status(s));
                    }
                }
            }
            "Finished" | "Destroy" => break,
            _ => {}
        }
    }
    match error {
        Some(e) => Err(zbus::Error::Failure(e)),
        None => Ok(packages),
    }
}

/// Whether a package is for this computer (its architecture, or none):
/// by Fedora's names (x86_64, noarch) or Debian's (amd64, arm64, all).
fn native(p: &Package) -> bool {
    let arch = p.id.split(';').nth(2).unwrap_or("");
    let debian = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    arch == std::env::consts::ARCH || arch == "noarch" || arch == debian || arch == "all"
}

/// Whether this is Debian or a system made from it (not Fedora): its
/// packages come through PackageKit's apt backend, and PackageKit itself
/// from apt.
fn debian_here() -> bool {
    let root = Path::new("/");
    olo_xdg::apps::is_debian(root) && !olo_xdg::apps::is_fedora(root)
}

/// Packages of which every Linux system has at least one installed:
/// asked of PackageKit only when a resolve or updates query returns
/// nothing at all, to tell a genuine empty answer from PackageKit's
/// DNF5 backend sitting with an unloaded sack after a failed start
/// (Fedora's `libpk_backend_dnf5` catches `load_repos()`'s error in
/// `pk_backend_initialize`, skips connecting `updates-changed`, and
/// answers every later query with success and zero packages).
const SACK_PROBES: &[&str] = &["glibc", "libc6", "bash", "coreutils", "systemd", "filesystem", "base-files"];

const EMPTY_SACK_MESSAGE: &str = "PackageKit's package list isn't loaded (restarting packagekit.service clears it)";

fn empty_sack() -> zbus::Error {
    zbus::Error::Failure(EMPTY_SACK_MESSAGE.into())
}

/// PackageKit operations at the D-Bus boundary, so empty-sack detection
/// and refresh-and-retry are tested without touching the host's daemon.
trait Client {
    fn resolve(&mut self, filter: u64, names: Vec<String>) -> Result<Vec<Package>>;
    fn refresh(&mut self, progress: &mut dyn FnMut(Progress)) -> Result<()>;
    fn install_packages(&mut self, ids: Vec<String>, progress: &mut dyn FnMut(Progress)) -> Result<()>;
    fn remove_packages(&mut self, ids: Vec<String>, progress: &mut dyn FnMut(Progress)) -> Result<()>;
    fn get_updates(&mut self) -> Result<Vec<Package>>;
}

struct SystemClient;

impl Client for SystemClient {
    fn resolve(&mut self, filter: u64, names: Vec<String>) -> Result<Vec<Package>> {
        transaction("Resolve", &(filter, names), &mut |_| {})
    }

    fn refresh(&mut self, progress: &mut dyn FnMut(Progress)) -> Result<()> {
        transaction("RefreshCache", &(false,), progress).map(|_| ())
    }

    fn install_packages(&mut self, ids: Vec<String>, progress: &mut dyn FnMut(Progress)) -> Result<()> {
        transaction("InstallPackages", &(ONLY_TRUSTED, ids), progress).map(|_| ())
    }

    fn remove_packages(&mut self, ids: Vec<String>, progress: &mut dyn FnMut(Progress)) -> Result<()> {
        // (No transaction flags; not what depends on them; what only they
        // needed goes too.)
        transaction("RemovePackages", &(0u64, ids, false, true), progress).map(|_| ())
    }

    fn get_updates(&mut self) -> Result<Vec<Package>> {
        transaction("GetUpdates", &(FILTER_NONE,), &mut |_| {})
    }
}

#[derive(Debug)]
enum ResolveError {
    EmptySack,
    Dbus(zbus::Error),
}

impl ResolveError {
    fn into_dbus(self) -> zbus::Error {
        match self {
            ResolveError::EmptySack => empty_sack(),
            ResolveError::Dbus(e) => e,
        }
    }
}

/// Whether PackageKit has loaded the installed-packages sack at all.
/// Called only on empty results so healthy lookups pay zero extra calls.
fn sack_loaded(pk: &mut impl Client) -> Result<bool> {
    let probes: Vec<String> = SACK_PROBES.iter().map(|n| (*n).to_owned()).collect();
    Ok(!pk.resolve(FILTER_INSTALLED, probes)?.is_empty())
}

fn resolve_with(pk: &mut impl Client, names: &[&str]) -> std::result::Result<Vec<Package>, ResolveError> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    let mut out: Vec<Package> = pk.resolve(FILTER_INSTALLED, names.clone()).map_err(ResolveError::Dbus)?.into_iter().filter(native).collect();
    let rest: Vec<String> = names.into_iter().filter(|n| !out.iter().any(|p| p.name() == n)).collect();
    if !rest.is_empty() {
        for p in pk.resolve(FILTER_NEWEST | FILTER_NOT_INSTALLED, rest).map_err(ResolveError::Dbus)?.into_iter().filter(native) {
            if !out.iter().any(|q| q.name() == p.name()) {
                out.push(p);
            }
        }
    }
    if out.is_empty() && !sack_loaded(pk).map_err(ResolveError::Dbus)? {
        return Err(ResolveError::EmptySack);
    }
    Ok(out)
}

fn install_with(pk: &mut impl Client, names: &[&str], progress: &mut dyn FnMut(Progress)) -> Result<()> {
    let found = match resolve_with(pk, names) {
        Ok(found) => found,
        Err(ResolveError::EmptySack) => {
            // PackageKit's DNF5 backend can sit with an unloaded sack after
            // a mid-transaction start; RefreshCache(false) re-runs
            // dnf5_setup_base and reloads it without expiring metadata.
            pk.refresh(progress)?;
            resolve_with(pk, names).map_err(ResolveError::into_dbus)?
        }
        Err(ResolveError::Dbus(e)) => return Err(e),
    };
    let missing: Vec<&str> = names.iter().copied().filter(|n| !found.iter().any(|p| p.name() == *n)).collect();
    if !missing.is_empty() {
        return Err(zbus::Error::Failure(format!("not in any repository: {}", missing.join(", "))));
    }
    let ids: Vec<String> = found.into_iter().filter(|p| !p.installed).map(|p| p.id).collect();
    if ids.is_empty() {
        return Ok(());
    }
    pk.install_packages(ids, progress)
}

fn remove_with<C: Client>(pk: &mut C, names: &[&str], progress: &mut dyn FnMut(Progress)) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let wanted: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    let installed_ids = |pk: &mut C| -> Result<Vec<String>> { Ok(pk.resolve(FILTER_INSTALLED, wanted.clone())?.into_iter().filter(native).filter(|p| p.installed).map(|p| p.id).collect()) };
    let mut ids = installed_ids(pk)?;
    if ids.is_empty() && !sack_loaded(pk)? {
        pk.refresh(progress)?;
        ids = installed_ids(pk)?;
        if ids.is_empty() && !sack_loaded(pk)? {
            return Err(empty_sack());
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    pk.remove_packages(ids, progress)
}

fn updates_with(pk: &mut impl Client) -> Result<Vec<Package>> {
    let out = pk.get_updates()?;
    if out.is_empty() && !sack_loaded(pk)? {
        return Err(empty_sack());
    }
    Ok(out)
}

/// Each package called one of `names`, for this computer's
/// architecture: the one installed if there is one, else the newest the
/// repositories have. (Asked for the newest alone, PackageKit gave an
/// update waiting as not installed, and other architectures' builds:
/// installing what was missing became updating, which asked for a
/// password, Olo Setup 2026-11-07.)
pub fn resolve(names: &[&str]) -> Result<Vec<Package>> {
    if arch::here() {
        return arch::resolve(Path::new("/"), names).map_err(zbus::Error::Failure);
    }
    resolve_with(&mut SystemClient, names).map_err(ResolveError::into_dbus)
}

/// Read the package lists again (a repository just added).
pub fn refresh(progress: &mut dyn FnMut(Progress)) -> Result<()> {
    if arch::here() {
        return Err(zbus::Error::Failure("On Arch, manage repositories in pacman.conf and update the system in OS Updates.".into()));
    }
    SystemClient.refresh(progress)
}

/// Install the packages called `names` (and what they need), from
/// trusted sources. Those already installed are left; none there: an
/// error naming them.
pub fn install(names: &[&str], progress: &mut dyn FnMut(Progress)) -> Result<()> {
    if arch::here() {
        return arch::change(arch::Operation::Install, names, progress, &|| false).map(|_| ()).map_err(zbus::Error::Failure);
    }
    install_with(&mut SystemClient, names, progress)
}

/// Remove the installed packages called `names`, and what was installed
/// only for them (those not installed are passed over). Nothing else
/// that needs them is taken with them: PackageKit refuses then, and the
/// error says what would go.
pub fn remove(names: &[&str], progress: &mut dyn FnMut(Progress)) -> Result<()> {
    if arch::here() {
        return arch::change(arch::Operation::Remove, names, progress, &|| false).map(|_| ()).map_err(zbus::Error::Failure);
    }
    remove_with(&mut SystemClient, names, progress)
}

/// Install a package file (`path`, readable by PackageKit): a
/// repository's release package, which isn't signed by a key the system
/// trusts yet.
pub fn install_file(path: &std::path::Path, progress: &mut dyn FnMut(Progress)) -> Result<()> {
    if arch::here() {
        return Err(zbus::Error::Failure("On Arch, manage repositories in pacman.conf and update the system in OS Updates.".into()));
    }
    transaction("InstallFiles", &(0u64, vec![path.to_string_lossy().into_owned()]), progress).map(|_| ())
}

/// The updates waiting.
pub fn updates() -> Result<Vec<Package>> {
    if arch::here() {
        return arch::updates(Path::new("/")).map_err(zbus::Error::Failure);
    }
    updates_with(&mut SystemClient)
}

/// Update the packages with these ids (from [`updates`]).
pub fn update(ids: Vec<String>, progress: &mut dyn FnMut(Progress)) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    // (Never some packages alone on Arch: a partial upgrade, which Arch
    // doesn't support. Its updates are the whole system's, OS Updates'.)
    if arch::here() {
        return Err(zbus::Error::Failure("on Arch, packages are updated with the whole system: update it in OS Updates".into()));
    }
    transaction("UpdatePackages", &(ONLY_TRUSTED, ids), progress).map(|_| ())
}

/// The services Olo installs and updates software through: PackageKit
/// (Olo Setup, Doctor) and dnf's own (OS Updates, `crate::dnf`), each by
/// its package and its name on the system bus.
pub const SERVICES: &[(&str, &str)] = &[("PackageKit", DEST), ("dnf5daemon-server", "org.rpm.dnf.v0")];

/// Whether `name` can be asked on the system bus: running, or started
/// when asked (its activation file there).
fn on_the_bus(name: &str) -> bool {
    let Ok(conn) = bus::system() else { return false };
    let has = |method: &str| -> Vec<String> { bus::call(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", method, &()).unwrap_or_default() };
    has("ListActivatableNames").iter().chain(has("ListNames").iter()).any(|n| n == name)
}

/// Whether Fedora can install the services with dnf.
pub fn dnf_installed() -> bool {
    ["/usr/bin/dnf5", "/usr/bin/dnf"].iter().any(|p| std::path::Path::new(p).exists())
}

/// The services of [`SERVICES`] that aren't here, by package.
pub fn missing_services() -> Vec<&'static str> {
    if arch::here() {
        return Vec::new();
    }
    // (Debian's PackageKit is the package `packagekit`; OS Updates there
    // goes through PackageKit too, so it's the only service.)
    if debian_here() {
        return if on_the_bus(DEST) { Vec::new() } else { vec!["packagekit"] };
    }
    let dnf = dnf_installed();
    SERVICES.iter().filter(|(package, _)| dnf || *package == "PackageKit").filter(|(_, name)| !on_the_bus(name)).map(|(package, _)| *package).collect()
}

/// Install the missing services with dnf and wait for their bus names.
pub fn bootstrap(progress: &mut dyn FnMut(Progress)) -> Result<()> {
    let missing = missing_services();
    if missing.is_empty() {
        return Ok(());
    }
    let (manager, args): (&str, &[&str]) = if debian_here() {
        ("/usr/bin/apt-get", &["install", "-y", "--no-install-recommends"])
    } else {
        let dnf = ["/usr/bin/dnf5", "/usr/bin/dnf"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
            .ok_or_else(|| zbus::Error::Failure("neither PackageKit nor dnf is installed: nothing here can install software".into()))?;
        (dnf, &["install", "-y", "--setopt=install_weak_deps=False"])
    };
    progress(Progress::Status("Installing the software service"));
    let mut child = std::process::Command::new(manager)
        .env("DEBIAN_FRONTEND", "noninteractive")
        .args(args)
        .args(&missing)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| zbus::Error::Failure(format!("{manager} couldn't start: {e}")))?;
    // (Its errors kept to say; what it does said as it goes.)
    let err = child.stderr.take().map(|e| std::thread::spawn(move || std::io::read_to_string(e).unwrap_or_default()));
    if let Some(out) = child.stdout.take() {
        use std::io::BufRead as _;
        for line in std::io::BufReader::new(out).lines().map_while(std::result::Result::ok) {
            let line = line.trim();
            if !line.is_empty() {
                progress(Progress::Package(line.to_owned()));
            }
        }
    }
    let status = child.wait().map_err(|e| zbus::Error::Failure(e.to_string()))?;
    let said = err.and_then(|t| t.join().ok()).unwrap_or_default();
    if !status.success() {
        let last = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it stopped").trim().to_owned();
        return Err(zbus::Error::Failure(format!("installing {} didn't work: {last}", missing.join(" and "))));
    }
    if let Ok(conn) = bus::system() {
        let _ = bus::call::<_, ()>(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ReloadConfig", &());
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !missing_services().is_empty() {
        if std::time::Instant::now() >= until {
            return Err(zbus::Error::Failure(format!("{} installed, but not yet on the system bus", missing.join(" and "))));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Ok(())
}

/// Whether this system already has the package.
pub fn installed(name: &str) -> Option<bool> {
    resolve(&[name]).ok().map(|ps| ps.iter().any(|p| p.name() == name && p.installed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        let p = Package { id: "akmod-nvidia;3:580.95-1.fc45;x86_64;rpmfusion-nonfree".into(), installed: false, summary: String::new() };
        assert_eq!((p.name(), p.version()), ("akmod-nvidia", "3:580.95-1.fc45"));
        assert_eq!(status(8), Some("Downloading"));
    }

    struct FakePk {
        loaded: bool,
        refresh_heals: bool,
        packages: Vec<Package>,
        refreshes: usize,
        installed: Vec<Vec<String>>,
        removed: Vec<Vec<String>>,
    }

    impl FakePk {
        fn pkg(name: &str, installed: bool) -> Package {
            let repo = if installed { "installed:fedora" } else { "fedora" };
            Package { id: format!("{name};1.0-1.fc45;{};{repo}", std::env::consts::ARCH), installed, summary: String::new() }
        }
    }

    impl Client for FakePk {
        fn resolve(&mut self, filter: u64, names: Vec<String>) -> Result<Vec<Package>> {
            if !self.loaded {
                return Ok(Vec::new());
            }
            let want_installed = filter & FILTER_INSTALLED != 0;
            let want_not_installed = filter & FILTER_NOT_INSTALLED != 0;
            Ok(self.packages.iter().filter(|p| names.iter().any(|n| n == p.name())).filter(|p| (!want_installed || p.installed) && (!want_not_installed || !p.installed)).cloned().collect())
        }

        fn refresh(&mut self, _progress: &mut dyn FnMut(Progress)) -> Result<()> {
            self.refreshes += 1;
            if self.refresh_heals {
                self.loaded = true;
            }
            Ok(())
        }

        fn install_packages(&mut self, ids: Vec<String>, _progress: &mut dyn FnMut(Progress)) -> Result<()> {
            self.installed.push(ids);
            Ok(())
        }

        fn remove_packages(&mut self, ids: Vec<String>, _progress: &mut dyn FnMut(Progress)) -> Result<()> {
            self.removed.push(ids);
            Ok(())
        }

        fn get_updates(&mut self) -> Result<Vec<Package>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn empty_sack_is_reported_and_retried_on_install_and_remove() {
        let pkgs = vec![FakePk::pkg("glibc", true), FakePk::pkg("libwayland-server", true)];

        // Wedged daemon that heals when RefreshCache re-runs dnf5_setup_base.
        let mut pk = FakePk { loaded: false, refresh_heals: true, packages: pkgs.clone(), refreshes: 0, installed: vec![], removed: vec![] };
        assert!(matches!(resolve_with(&mut pk, &["libwayland-server"]), Err(ResolveError::EmptySack)));
        assert_eq!(updates_with(&mut pk).unwrap_err().to_string(), EMPTY_SACK_MESSAGE);

        install_with(&mut pk, &["libwayland-server"], &mut |_| {}).expect("refresh reloads sack and sees package is installed");
        assert_eq!(pk.refreshes, 1);
        assert!(pk.installed.is_empty());

        pk.loaded = false;
        remove_with(&mut pk, &["libwayland-server"], &mut |_| {}).expect("refresh reloads sack before removing");
        assert_eq!(pk.refreshes, 2);
        assert_eq!(pk.removed.len(), 1);

        // Wedged daemon that stays unloaded even after RefreshCache.
        let mut stuck = FakePk { loaded: false, refresh_heals: false, packages: pkgs, refreshes: 0, installed: vec![], removed: vec![] };
        assert_eq!(install_with(&mut stuck, &["libwayland-server"], &mut |_| {}).unwrap_err().to_string(), EMPTY_SACK_MESSAGE);
        assert_eq!(remove_with(&mut stuck, &["libwayland-server"], &mut |_| {}).unwrap_err().to_string(), EMPTY_SACK_MESSAGE);
        assert_eq!(stuck.refreshes, 2);
    }

    #[test]
    fn healthy_empty_resolve_stays_empty() {
        let mut pk = FakePk { loaded: true, refresh_heals: false, packages: vec![FakePk::pkg("glibc", true)], refreshes: 0, installed: vec![], removed: vec![] };
        assert_eq!(resolve_with(&mut pk, &["akmod-nvidia"]).unwrap(), Vec::new());
        assert_eq!(updates_with(&mut pk).unwrap(), Vec::new());
        assert_eq!(install_with(&mut pk, &["akmod-nvidia"], &mut |_| {}).unwrap_err().to_string(), "not in any repository: akmod-nvidia");
        remove_with(&mut pk, &["akmod-nvidia"], &mut |_| {}).unwrap();
        assert_eq!(pk.refreshes, 0);
        assert!(pk.removed.is_empty());
    }

    /// This machine’s package lists.
    #[test]
    #[ignore]
    fn live() {
        eprintln!("{:?}", resolve(&["kernel", "linux-firmware", "akmod-nvidia"]));
        eprintln!("{:?}", updates().map(|u| u.into_iter().map(|p| p.id).collect::<Vec<_>>()));
    }
}
