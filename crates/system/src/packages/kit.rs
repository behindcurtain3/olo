//! PackageKit's fuller answers, for OS Updates where PackageKit is how
//! packages change (Debian, through its apt backend): each update with
//! its kind (a security fix, a bug fix), a package's details, an
//! update's own (its changelog, the CVEs it fixes, whether it needs a
//! restart), what an update comes to before it's made (a simulation:
//! every package it updates, installs or removes), and the update made,
//! each package and download told as it goes.
//!
//! `super`'s calls (Doctor's, the Installer's) keep only what they need
//! of the same transactions.

use std::collections::HashMap;

use zvariant::{OwnedObjectPath, OwnedValue};

use super::{DEST, FILTER_INSTALLED, FILTER_NONE, IFACE, ONLY_TRUSTED, PATH, TRANSACTION, status};
use crate::{Result, bus};

/// Only worked out, nothing changed (`PkTransactionFlagEnum`).
const SIMULATE: u64 = 1 << 2;
/// `PkFilterEnum`: the newest of each.
const FILTER_NEWEST: u64 = super::FILTER_NEWEST;

/// `PkInfoEnum`: what a package is to a transaction (an update's kind,
/// or what's done to it).
pub mod info {
    pub const INSTALLED: u32 = 1;
    pub const AVAILABLE: u32 = 2;
    pub const LOW: u32 = 3;
    pub const ENHANCEMENT: u32 = 4;
    pub const NORMAL: u32 = 5;
    pub const BUGFIX: u32 = 6;
    pub const IMPORTANT: u32 = 7;
    pub const SECURITY: u32 = 8;
    pub const BLOCKED: u32 = 9;
    pub const DOWNLOADING: u32 = 10;
    pub const UPDATING: u32 = 11;
    pub const INSTALLING: u32 = 12;
    pub const REMOVING: u32 = 13;
    pub const CLEANUP: u32 = 14;
    pub const OBSOLETING: u32 = 15;
    pub const FINISHED: u32 = 18;
    pub const REINSTALLING: u32 = 19;
    pub const DOWNGRADING: u32 = 20;
    pub const PREPARING: u32 = 21;
    pub const DECOMPRESSING: u32 = 22;
    pub const UNTRUSTED: u32 = 23;
    pub const TRUSTED: u32 = 24;
    pub const CRITICAL: u32 = 26;
}

/// A package as a transaction tells of it: what it is to it (`info`), an
/// update's severity, its id ("name;version;arch;origin") and summary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Item {
    pub info: u32,
    /// An update's severity, a `PkInfoEnum` too (`SECURITY`, `CRITICAL`,
    /// `IMPORTANT`, `LOW`), or 0 where none is said.
    pub severity: u32,
    pub id: String,
    pub summary: String,
}

/// A Package signal's info as PackageKit (1.2.6 on) sends it: the kind in
/// the low 16 bits, the severity in the high ("524296": a security
/// update, severity security).
fn split(info: u32) -> (u32, u32) {
    (info & 0xffff, info >> 16)
}

impl Item {
    pub fn name(&self) -> &str {
        field(&self.id, 0)
    }
    pub fn version(&self) -> &str {
        field(&self.id, 1)
    }
    pub fn arch(&self) -> &str {
        field(&self.id, 2)
    }
    /// Where it's from, as the apt backend says it: the origin, suite
    /// and component of one available ("debian-stable-security-main"),
    /// "auto:" or "manual:" before it for one installed (how it came to
    /// be: as another's dependency, or asked for).
    pub fn origin(&self) -> &str {
        field(&self.id, 3)
    }
}

/// The `n`th of an id's fields.
pub fn field(id: &str, n: usize) -> &str {
    id.split(';').nth(n).unwrap_or_default()
}

/// What PackageKit says of a package (GetDetails).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details {
    pub id: String,
    pub summary: String,
    pub description: String,
    pub url: String,
    pub license: String,
    /// Installed, in bytes.
    pub size: u64,
    /// To download, in bytes (0 where it's had already).
    pub download_size: u64,
}

/// What PackageKit says of an update (GetUpdateDetail).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateDetail {
    pub id: String,
    /// The ids of what it updates.
    pub updates: Vec<String>,
    pub obsoletes: Vec<String>,
    pub vendor_urls: Vec<String>,
    pub bugzilla_urls: Vec<String>,
    pub cve_urls: Vec<String>,
    /// `PkRestartEnum`: none (1), an application (2), the session (3),
    /// the system (4); for a security fix, 5 and 6.
    pub restart: u32,
    pub update_text: String,
    pub changelog: String,
    /// `PkUpdateStateEnum`: stable (1), unstable (2), testing (3).
    pub state: u32,
    /// When it was issued and updated (ISO 8601, or empty).
    pub issued: String,
    pub updated: String,
}

/// What a running transaction says.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// A package: what's being done to it now (`info::DOWNLOADING`,
    /// `UPDATING`, `FINISHED`).
    Item(Item),
    /// A package's own progress: its id, status (`PkStatusEnum`), percent.
    ItemProgress { id: String, status: u32, percent: u32 },
    /// The whole transaction's, of 100.
    Percent(u32),
    /// What it's doing ("Downloading", "Installing").
    Status(&'static str),
}

/// What to do to packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Update,
    Install,
    Remove,
    Reinstall,
}

/// One transaction's `method`, run to its end: each signal it sends to
/// `heard` (with its member's name), or what went wrong (its ErrorCode's
/// words).
fn run<B>(method: &str, body: &B, heard: &mut dyn FnMut(&str, &zbus::Message)) -> Result<()>
where
    B: serde::Serialize + zvariant::DynamicType,
{
    let conn = bus::system()?;
    let path: OwnedObjectPath = bus::call(conn, DEST, PATH, IFACE, "CreateTransaction", &())?;
    let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(DEST)?.path(path.as_str())?.build();
    let signals = zbus::blocking::MessageIterator::for_match_rule(rule, conn, Some(4096))?;
    let _ = bus::call::<_, ()>(conn, DEST, path.as_str(), TRANSACTION, "SetHints", &(vec!["interactive=true".to_string()],));
    bus::call::<_, ()>(conn, DEST, path.as_str(), TRANSACTION, method, body)?;
    let mut error = None;
    for m in signals {
        let m = m?;
        let header = m.header();
        let Some(member) = header.member().map(|m| m.as_str().to_owned()) else { continue };
        match member.as_str() {
            "ErrorCode" => {
                if let Ok((_, details)) = m.body().deserialize::<(u32, String)>() {
                    error = Some(details);
                }
            }
            "Finished" | "Destroy" => break,
            _ => heard(&member, &m),
        }
    }
    match error {
        Some(e) => Err(zbus::Error::Failure(e)),
        None => Ok(()),
    }
}

/// `run`, keeping the packages it tells of, and saying how it goes to
/// `progress`.
fn items<B>(method: &str, body: &B, progress: &mut dyn FnMut(Heard)) -> Result<Vec<Item>>
where
    B: serde::Serialize + zvariant::DynamicType,
{
    let mut out = Vec::new();
    run(method, body, &mut |member, m| match member {
        "Package" => {
            if let Ok((info, id, summary)) = m.body().deserialize::<(u32, String, String)>() {
                let (info, severity) = split(info);
                let item = Item { info, severity, id, summary };
                progress(Heard::Item(item.clone()));
                out.push(item);
            }
        }
        "ItemProgress" => {
            if let Ok((id, status, percent)) = m.body().deserialize::<(String, u32, u32)>() {
                progress(Heard::ItemProgress { id, status, percent });
            }
        }
        "PropertiesChanged" => {
            if let Ok((_, changed, _)) = m.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>() {
                if let Some(p) = changed.get("Percentage").and_then(|v| u32::try_from(v.clone()).ok()).filter(|p| *p <= 100) {
                    progress(Heard::Percent(p));
                }
                if let Some(s) = changed.get("Status").and_then(|v| u32::try_from(v.clone()).ok()).and_then(status) {
                    progress(Heard::Status(s));
                }
            }
        }
        _ => {}
    })?;
    Ok(out)
}

/// The updates waiting, each with its kind (`info`: `SECURITY`,
/// `BUGFIX`, `NORMAL`, …).
pub fn updates() -> Result<Vec<Item>> {
    items("GetUpdates", &(FILTER_NONE,), &mut |_| {})
}

/// The installed packages of these names.
pub fn installed(names: &[String]) -> Result<Vec<Item>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    Ok(items("Resolve", &(FILTER_INSTALLED, names.to_vec()), &mut |_| {})?.into_iter().filter(|i| i.info == info::INSTALLED).collect())
}

/// The newest of these names the repositories have, installed or not.
pub fn newest(names: &[String]) -> Result<Vec<Item>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    items("Resolve", &(FILTER_NEWEST, names.to_vec()), &mut |_| {})
}

/// The lists read again from the repositories (`force`: even those just
/// read), as it goes.
pub fn refresh(force: bool, progress: &mut dyn FnMut(Heard)) -> Result<()> {
    items("RefreshCache", &(force,), progress).map(|_| ())
}

/// Each of these packages' details.
pub fn details(ids: &[String]) -> Result<Vec<Details>> {
    let mut out = Vec::new();
    for chunk in ids.chunks(200) {
        run("GetDetails", &(chunk.to_vec(),), &mut |member, m| {
            if member != "Details" {
                return;
            }
            let Ok(d) = m.body().deserialize::<HashMap<String, OwnedValue>>() else { return };
            let text = |k: &str| d.get(k).and_then(|v| String::try_from(v.clone()).ok()).unwrap_or_default();
            let number = |k: &str| d.get(k).and_then(|v| u64::try_from(v.clone()).ok()).unwrap_or(0);
            out.push(Details {
                id: text("package-id"),
                summary: text("summary"),
                description: text("description"),
                url: text("url"),
                license: text("license"),
                size: number("size"),
                download_size: number("download-size"),
            });
        })?;
    }
    Ok(out)
}

/// Each of these updates' own details: what it updates, its changelog,
/// what it fixes. (The apt backend fetches a changelog from Debian's
/// servers: slow for many, so asked for as one is looked at.)
pub fn update_details(ids: &[String]) -> Result<Vec<UpdateDetail>> {
    let mut out = Vec::new();
    run("GetUpdateDetail", &(ids.to_vec(),), &mut |member, m| {
        if member != "UpdateDetail" {
            return;
        }
        #[allow(clippy::type_complexity)]
        let Ok((id, updates, obsoletes, vendor_urls, bugzilla_urls, cve_urls, restart, update_text, changelog, state, issued, updated)) =
            m.body().deserialize::<(String, Vec<String>, Vec<String>, Vec<String>, Vec<String>, Vec<String>, u32, String, String, u32, String, String)>()
        else {
            return;
        };
        out.push(UpdateDetail { id, updates, obsoletes, vendor_urls, bugzilla_urls, cve_urls, restart, update_text, changelog, state, issued, updated });
    })?;
    Ok(out)
}

/// The method that makes `change`, and its transaction flags (`flags`
/// added): from trusted sources only; a reinstall allowed, and only that.
fn call(change: Change, flags: u64) -> (&'static str, u64) {
    const ALLOW_REINSTALL: u64 = 1 << 4;
    const JUST_REINSTALL: u64 = 1 << 5;
    match change {
        Change::Update => ("UpdatePackages", flags | ONLY_TRUSTED),
        Change::Install => ("InstallPackages", flags | ONLY_TRUSTED),
        Change::Reinstall => ("InstallPackages", flags | ONLY_TRUSTED | ALLOW_REINSTALL | JUST_REINSTALL),
        Change::Remove => ("RemovePackages", flags),
    }
}

/// What `change` to the packages with these ids comes to, worked out
/// and nothing changed: every package it touches, with what it does to
/// each (`info::UPDATING`, `INSTALLING`, `REMOVING`, …).
pub fn simulate(change: Change, ids: &[String]) -> Result<Vec<Item>> {
    make(change, ids, SIMULATE, &mut |_| {})
}

/// Make `change` to the packages with these ids, each package and its
/// download told to `progress` as it goes.
pub fn apply(change: Change, ids: &[String], progress: &mut dyn FnMut(Heard)) -> Result<Vec<Item>> {
    make(change, ids, 0, progress)
}

fn make(change: Change, ids: &[String], flags: u64, progress: &mut dyn FnMut(Heard)) -> Result<Vec<Item>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let (method, flags) = call(change, flags);
    if change == Change::Remove {
        // (What needs them goes too, as the review shows; what only they
        // needed goes with them.)
        items(method, &(flags, ids.to_vec(), true, true), progress)
    } else {
        items(method, &(flags, ids.to_vec()), progress)
    }
}

/// The ids PackageKit gives this computer's updates of `names` (as
/// [`updates`] lists them), for [`simulate`] and [`apply`].
pub fn update_ids(updates: &[Item], names: &[String]) -> Vec<String> {
    updates.iter().filter(|u| names.iter().any(|n| n == u.name())).map(|u| u.id.clone()).collect()
}

/// Whether PackageKit is the way packages change here: Debian, and the
/// systems made from it, not Fedora's dnf or Arch's pacman.
pub fn here() -> bool {
    super::debian_here() && !super::arch::here()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_items_id_says_its_parts() {
        let i = Item { info: info::SECURITY, id: "openssl;3.5.4-1~deb13u2;amd64;debian-stable-security-main".into(), ..Default::default() };
        assert_eq!((i.name(), i.version(), i.arch(), i.origin()), ("openssl", "3.5.4-1~deb13u2", "amd64", "debian-stable-security-main"));
        assert_eq!(field("x", 3), "");
        // (As PackageKit 1.3 sent a security update, 2026-12-17.)
        assert_eq!(split(524296), (info::SECURITY, info::SECURITY));
        assert_eq!(split(info::UPDATING), (info::UPDATING, 0));
    }

    #[test]
    fn an_update_is_found_by_its_name() {
        let ups = vec![
            Item { info: info::NORMAL, id: "a;2;amd64;debian-stable-main".into(), ..Default::default() },
            Item { info: info::SECURITY, id: "b;3;all;debian-stable-security-main".into(), ..Default::default() },
        ];
        assert_eq!(update_ids(&ups, &["b".into(), "c".into()]), ["b;3;all;debian-stable-security-main"]);
    }
}
