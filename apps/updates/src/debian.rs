//! OS Updates on Debian and the systems made from it: the packages
//! through PackageKit (its apt backend: `olo_system::packages::kit`),
//! into the same updates, repositories and history the sections show on
//! Fedora.
//!
//! - Checking reads the lists again (PackageKit's RefreshCache: apt's
//!   own `apt update`), at most once an hour unless asked.
//! - Updates are PackageKit's, each with its kind: a security update
//!   (Debian's security archive) or another. An update's changelog and
//!   the CVEs it fixes are asked for as it's looked at (the apt backend
//!   fetches the changelog from Debian's servers).
//! - The review is PackageKit's simulation of the change: every package
//!   it updates, installs or removes. Install Now makes it through
//!   PackageKit, which asks polkit (an administrator's password) as it
//!   starts, and tells each download and package as it goes.
//! - Repositories are apt's sources (/etc/apt/sources.list and
//!   sources.list.d), shown as they are: Olo doesn't change them (Olo
//!   Doctor adds Debian's non-free components where a driver needs them).
//! - History is apt's log (/var/log/apt/history.log: this month's; older
//!   months are compressed), PackageKit's changes among apt's own.
//!
//! No release upgrade yet (Debian's is a change of its sources, then a
//! full upgrade).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
    time::Duration,
};

use olo_kit::{
    ClickEvent, Cx, Element, IntoElement as _, ParentElement as _, Styled as _, div, metrics as m, px, style, theme,
    widgets::{Button, Column, ColumnListView, ScrollView, StringView},
};
use olo_pacman::alpm;
use olo_system::{
    dnf,
    packages::kit::{self, info},
};

use crate::{
    OsUpdates,
    updates::{field, heading, link, text},
};

/// How long the lists are taken as they are before they're read again.
const LISTS_KEPT: Duration = Duration::from_secs(3600);
/// apt's log of what it (and PackageKit through it) did.
const HISTORY: &str = "var/log/apt/history.log";

/// Whether this computer's packages change through PackageKit: Debian's
/// (not a test's dnf or Arch).
pub fn active() -> bool {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    *ACTIVE.get_or_init(|| dnf::real() && std::env::var_os("OLO_PACMAN_ROOT").is_none() && kit::here())
}

/// Whether this program may change packages: only from the person's own
/// session at the computer (PackageKit asks polkit, which asks them).
pub fn may_change() -> bool {
    olo_system::env::at_the_computer()
}

/// The system's name, as /etc/os-release says it ("Debian GNU/Linux").
pub fn system_name() -> String {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let value = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(|v| v.trim_matches('"').to_owned()).filter(|n| !n.is_empty());
    value("NAME").unwrap_or_else(|| "Debian".into())
}

/// What a load read, kept for the details and the review.
pub struct Debian {
    /// Each update as PackageKit gave it, by name (its id is what's
    /// updated).
    pub updates: HashMap<String, kit::Item>,
    /// The new versions' details, by name.
    pub details: HashMap<String, kit::Details>,
}

/// Read everything (the lists read again when `fresh`, or once they're
/// an hour old): the updates, repositories, history.
pub fn load(fresh: bool, progress: &mut dyn FnMut(String, Option<f32>)) -> Result<(dnf::Updates, Vec<dnf::Repo>, Vec<dnf::Transaction>, Debian), String> {
    if fresh || lists_old() {
        progress(olo_kit::words::tr("Reading the package lists…").into(), None);
        if let Err(e) = kit::refresh(false, &mut |h| {
            if let kit::Heard::Percent(p) = h {
                progress(olo_kit::words::tr("Reading the package lists…").into(), Some(p as f32 / 100.0));
            }
        }) {
            tracing::warn!("the package lists couldn't be read again: {e}");
        }
    }
    progress(olo_kit::words::tr("Reading the updates…").into(), None);
    let (updates, debian) = read()?;
    let repos = repos(Path::new("/"));
    let history = std::fs::read_to_string(Path::new("/").join(HISTORY)).map(|t| history(&t)).unwrap_or_default();
    Ok((updates, repos, history, debian))
}

/// The updates waiting (the check in the background: nothing else read).
pub fn waiting() -> Result<dnf::Updates, String> {
    if lists_old() {
        let _ = kit::refresh(false, &mut |_| {});
    }
    read().map(|(u, _)| u)
}

/// Whether apt's lists were read over an hour ago (by the time apt
/// marks a successful update, else its lists' folder).
fn lists_old() -> bool {
    let when = ["var/lib/apt/periodic/update-success-stamp", "var/lib/apt/lists"].iter().filter_map(|p| std::fs::metadata(Path::new("/").join(p)).and_then(|m| m.modified()).ok()).max();
    when.and_then(|t| t.elapsed().ok()).is_none_or(|age| age > LISTS_KEPT)
}

/// The updates PackageKit has, each with what's installed of it and both
/// versions' details.
fn read() -> Result<(dnf::Updates, Debian), String> {
    let said = |e: olo_system::Error| olo_kit::tr!("PackageKit couldn’t say what’s waiting: {}", crate::plainly(&e));
    let ups = kit::updates().map_err(said)?;
    let names: Vec<String> = ups.iter().map(|u| u.name().to_owned()).collect();
    let installed: HashMap<String, kit::Item> = kit::installed(&names).map_err(said)?.into_iter().map(|i| (i.name().to_owned(), i)).collect();
    let ids: Vec<String> = ups.iter().map(|u| u.id.clone()).chain(installed.values().map(|i| i.id.clone())).collect();
    let details: HashMap<String, kit::Details> = kit::details(&ids).unwrap_or_default().into_iter().map(|d| (d.id.clone(), d)).collect();
    let mut out = dnf::Updates::default();
    let mut new_details = HashMap::new();
    for u in &ups {
        let name = u.name().to_owned();
        let old = installed.get(&name);
        let new = package(u, details.get(&u.id), false);
        let was = old.map_or_else(|| dnf::Package { name: name.clone(), arch: new.arch.clone(), is_installed: true, ..Default::default() }, |o| package(o, details.get(&o.id), true));
        let mut advisories = Vec::new();
        if let Some(a) = advisory(u) {
            advisories.push(a.id.clone());
            out.advisories.insert(a.id.clone(), a);
        }
        out.updates.push(dnf::Update { installed: was, new, advisories });
        if let Some(d) = details.get(&u.id) {
            new_details.insert(name, d.clone());
        }
    }
    out.updates.sort_by(|a, b| a.new.name.cmp(&b.new.name));
    let updates = ups.into_iter().map(|u| (u.name().to_owned(), u)).collect();
    Ok((out, Debian { updates, details: new_details }))
}

/// An update's kind, as an advisory of its own: a security update (from
/// Debian's security archive, or said to be by PackageKit), a bug fix or
/// an enhancement; None for another.
fn advisory(u: &kit::Item) -> Option<dnf::Advisory> {
    let security = u.info == info::SECURITY || u.severity == info::SECURITY || u.origin().contains("-security");
    let kind = if security {
        "security"
    } else {
        match u.info {
            info::BUGFIX => "bugfix",
            info::ENHANCEMENT => "enhancement",
            _ => return None,
        }
    };
    let severity = match u.severity.max(if u.info == info::CRITICAL || u.info == info::IMPORTANT { u.info } else { 0 }) {
        info::CRITICAL => "Critical",
        info::IMPORTANT => "Important",
        info::LOW => "Low",
        _ => "",
    };
    let title = match kind {
        "security" => olo_kit::tr!("Security update for {}", u.name()),
        "bugfix" => olo_kit::tr!("Bug fix for {}", u.name()),
        _ => olo_kit::tr!("Enhancement of {}", u.name()),
    };
    Some(dnf::Advisory {
        id: format!("{} {}", u.name(), u.version()),
        title,
        kind: kind.into(),
        severity: severity.into(),
        description: String::new(),
        packages: vec![u.name().to_owned()],
        ..Default::default()
    })
}

/// A package as the sections show one: Debian's version (`2:1.2-3+b1`:
/// its epoch, upstream version and Debian revision), where it's from.
fn package(p: &kit::Item, d: Option<&kit::Details>, installed: bool) -> dnf::Package {
    let full = p.version();
    let (epoch, rest) = match full.split_once(':') {
        Some((e, r)) if !e.is_empty() && e.chars().all(|c| c.is_ascii_digit()) => (e.to_owned(), r),
        _ => (String::new(), full),
    };
    let (version, release) = rest.rsplit_once('-').map_or((rest.to_owned(), String::new()), |(v, r)| (v.to_owned(), r.to_owned()));
    let origin = p.origin();
    let (reason, repo) = match origin.split_once(':') {
        Some(("auto", from)) => ("Dependency", from),
        Some(("manual", from)) => ("User", from),
        _ => ("", origin),
    };
    let d = d.cloned().unwrap_or_default();
    dnf::Package {
        name: p.name().to_owned(),
        epoch,
        version,
        release,
        arch: p.arch().to_owned(),
        repo_id: if installed { "@System".into() } else { repo.to_owned() },
        from_repo_id: if installed { repo.to_owned() } else { String::new() },
        is_installed: installed,
        install_size: d.size,
        download_size: if installed { 0 } else { d.download_size },
        summary: if d.summary.is_empty() { p.summary.clone() } else { d.summary.clone() },
        description: d.description,
        url: d.url,
        license: if d.license == "unknown" { String::new() } else { d.license },
        evr: full.to_owned(),
        nevra: format!("{}-{}.{}", p.name(), full, p.arch()),
        full_nevra: format!("{}-{}.{}", p.name(), full, p.arch()),
        reason: if installed { reason.into() } else { String::new() },
        ..Default::default()
    }
}

/// A package's version as Debian writes it: `1:2.47.3-0+deb13u1`.
pub fn version(p: &dnf::Package) -> String {
    let base = if p.release.is_empty() { p.version.clone() } else { format!("{}-{}", p.version, p.release) };
    if p.epoch.is_empty() || p.epoch == "0" { base } else { format!("{}:{base}", p.epoch) }
}

impl Debian {
    /// What an update's details add of the new version's own.
    pub fn details(&self, name: &str) -> dnf::Details {
        let Some(d) = self.details.get(name) else { return dnf::Details::default() };
        dnf::Details { description: d.description.clone(), url: d.url.clone(), license: if d.license == "unknown" { String::new() } else { d.license.clone() }, ..Default::default() }
    }
}

/// What an update changed since what's installed (its changelog's
/// entries, newest first, as Debian's changelog has them) and the
/// security problems it fixes, from PackageKit (which fetches the
/// changelog from Debian's servers): for the update whose id is `id`.
pub fn update_detail(id: &str) -> Result<(Vec<dnf::Change>, Vec<dnf::Reference>), String> {
    let d = kit::update_details(&[id.to_owned()]).map_err(|e| crate::plainly(&e))?;
    let Some(d) = d.into_iter().next() else { return Ok((Vec::new(), Vec::new())) };
    let changes = changelog(&d.changelog);
    let mut refs: Vec<dnf::Reference> =
        d.cve_urls.iter().map(|u| dnf::Reference { kind: "cve".into(), id: u.rsplit(['=', '/']).next().unwrap_or(u).to_owned(), title: String::new(), url: u.clone() }).collect();
    refs.extend(d.bugzilla_urls.iter().map(|u| dnf::Reference { kind: "bugzilla".into(), id: u.rsplit(['=', '/']).next().unwrap_or(u).to_owned(), title: String::new(), url: u.clone() }));
    Ok((changes, refs))
}

/// A Debian changelog's entries ("pkg (version) suite; urgency=…", its
/// lines, then " -- Name <mail>  Day, DD Mon YYYY HH:MM:SS +ZZZZ"), each
/// as the version and its lines, by whom and when.
pub fn changelog(text: &str) -> Vec<dnf::Change> {
    let mut out = Vec::new();
    let mut head: Option<String> = None;
    let mut body: Vec<String> = Vec::new();
    for line in text.lines() {
        let t = line.trim_end();
        if let Some(sig) = t.trim_start().strip_prefix("-- ")
            && head.is_some()
        {
            let (who, when) = sig.split_once("  ").map_or((sig, ""), |(w, d)| (w, d));
            let mut lines = vec![head.take().unwrap_or_default()];
            // (The entry's lines, without the blank ones around them.)
            while body.first().is_some_and(|l| l.is_empty()) {
                body.remove(0);
            }
            while body.last().is_some_and(|l| l.is_empty()) {
                body.pop();
            }
            // (Its lines' common indent taken off, theirs within kept: a
            // CVE under its patch.)
            let indent = body.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start_matches(' ').len()).min().unwrap_or(0);
            lines.extend(body.drain(..).map(|l| l.get(indent..).unwrap_or("").to_owned()));
            out.push(dnf::Change { when: rfc2822(when).unwrap_or(0), author: who.trim().to_owned(), text: lines.join("\n") });
            continue;
        }
        if head.is_none() {
            if !t.is_empty() && !t.starts_with(' ') && t.contains(" (") {
                head = Some(t.split(';').next().unwrap_or(t).trim().to_owned());
                body.clear();
            }
            continue;
        }
        body.push(t.to_owned());
    }
    out
}

/// "Tue, 08 Dec 2026 04:56:17 +0100" as Unix time.
fn rfc2822(s: &str) -> Option<i64> {
    let s = s.split_once(", ").map_or(s, |(_, r)| r);
    let mut w = s.split_whitespace();
    let day: i64 = w.next()?.parse().ok()?;
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| Some(*m) == w.clone().next())? as i64 + 1;
    w.next();
    let year: i64 = w.next()?.parse().ok()?;
    let mut hms = w.next()?.split(':').map(|n| n.parse::<i64>().ok());
    let (h, mi, sec) = (hms.next()??, hms.next()??, hms.next().flatten().unwrap_or(0));
    let zone = w.next().unwrap_or("+0000");
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    let z: i64 = zone.trim_start_matches(['+', '-']).parse().ok()?;
    let offset = sign * ((z / 100) * 3600 + (z % 100) * 60);
    Some(days_from_civil(year, month, day) * 86400 + h * 3600 + mi * 60 + sec - offset)
}

/// Days since 1970-01-01 of a date (Howard Hinnant's).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// "2026-12-17  03:22:58" (apt's log's, the computer's local time) as
/// Unix time.
fn local_time(s: &str) -> Option<i64> {
    let (date, time) = s.trim().split_once(char::is_whitespace)?;
    let mut d = date.split('-').map(|n| n.parse::<i32>().ok());
    let mut t = time.trim().split(':').map(|n| n.parse::<i32>().ok());
    // SAFETY: a zeroed tm is valid input to mktime, which fills it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = d.next()?? - 1900;
    tm.tm_mon = d.next()?? - 1;
    tm.tm_mday = d.next()??;
    tm.tm_hour = t.next()??;
    tm.tm_min = t.next()??;
    tm.tm_sec = t.next().flatten().unwrap_or(0);
    tm.tm_isdst = -1;
    // SAFETY: tm is initialised above; mktime reads and normalises it.
    let at = unsafe { libc::mktime(&mut tm) };
    (at != -1).then_some(at)
}

/// apt's log as the History section's transactions, newest first: each
/// entry's packages by what was done to them.
pub fn history(text: &str) -> Vec<dnf::Transaction> {
    let mut out = Vec::new();
    for (n, entry) in text.split("\n\n").filter(|e| e.contains("Start-Date:")).enumerate() {
        let mut t = dnf::Transaction { id: n as i64 + 1, user_id: -1, status: "Ok".into(), ..Default::default() };
        for line in entry.lines() {
            let Some((key, value)) = line.split_once(": ") else { continue };
            match key {
                "Start-Date" => t.start = local_time(value).unwrap_or(0),
                "End-Date" => t.end = local_time(value).unwrap_or(0),
                "Commandline" => t.description = commandline(value),
                "Requested-By" => {
                    t.user_id = value.rsplit_once('(').and_then(|(_, u)| u.trim_end_matches(')').parse().ok()).unwrap_or(-1);
                }
                "Error" => {
                    t.status = "Failed".into();
                    t.comment = value.to_owned();
                }
                "Install" | "Upgrade" | "Downgrade" | "Remove" | "Purge" | "Reinstall" => {
                    for (name, arch, from, to, automatic) in changes(value) {
                        let action = match key {
                            "Install" => "installed",
                            "Upgrade" => "upgraded",
                            "Downgrade" => "downgraded",
                            "Reinstall" => "reinstalled",
                            _ => "removed",
                        };
                        let change =
                            dnf::Change2 { name, arch, evr: to, original_evr: from, action: action.into(), reason: if automatic { "Dependency".into() } else { "User".into() }, ..Default::default() };
                        match key {
                            "Install" => t.installed.push(change),
                            "Upgrade" => t.upgraded.push(change),
                            "Downgrade" => t.downgraded.push(change),
                            "Reinstall" => t.reinstalled.push(change),
                            _ => t.removed.push(change),
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(t);
    }
    out.reverse();
    out
}

/// What a log entry's command was, said plainly: PackageKit's role
/// ("packagekit role='update-packages'"), else apt's command line.
fn commandline(value: &str) -> String {
    match value.strip_prefix("packagekit role='").and_then(|r| r.strip_suffix('\'')) {
        Some(role) => olo_kit::tr!("PackageKit: {}", role.replace('-', " ")),
        None => value.to_owned(),
    }
}

/// A log line's packages: "name:arch (from, to), name:arch (version,
/// automatic)", each as (name, arch, from, to, automatic). One version
/// is what was installed or removed (`to`).
fn changes(value: &str) -> Vec<(String, String, String, String, bool)> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(open) = rest.find(" (") {
        let who = rest[..open].trim_start_matches([',', ' ']);
        let Some(close) = rest[open..].find(')') else { break };
        let inside = &rest[open + 2..open + close];
        rest = &rest[open + close + 1..];
        let (name, arch) = who.split_once(':').map_or((who, ""), |(n, a)| (n, a));
        let parts: Vec<&str> = inside.split(", ").collect();
        let automatic = parts.contains(&"automatic");
        let versions: Vec<&str> = parts.into_iter().filter(|p| *p != "automatic").collect();
        let (from, to) = match versions.as_slice() {
            [from, to, ..] => (from.to_string(), to.to_string()),
            [one] => (String::new(), one.to_string()),
            [] => (String::new(), String::new()),
        };
        out.push((name.to_owned(), arch.to_owned(), from, to, automatic));
    }
    out
}

/// apt's sources under `root`, each source (a line of sources.list, a
/// stanza of a .sources file, one for each suite) as a repository, in the
/// order apt reads them.
pub fn repos(root: &Path) -> Vec<dnf::Repo> {
    let mut files = vec![root.join("etc/apt/sources.list")];
    let mut more: Vec<PathBuf> =
        std::fs::read_dir(root.join("etc/apt/sources.list.d")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "sources" || x == "list")).collect();
    more.sort();
    files.extend(more);
    let mut out = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let shown = Path::new("/").join(file.strip_prefix(root).unwrap_or(&file)).display().to_string();
        let sources = if file.extension().is_some_and(|x| x == "sources") { deb822(&text) } else { one_line(&text) };
        for s in sources {
            for suite in &s.suites {
                let n = out.len() as i64 + 1;
                let id = format!("{} {suite}", s.uris.first().cloned().unwrap_or_default());
                out.push(dnf::Repo {
                    id: format!("{n}: {id}"),
                    name: format!("{suite} ({})", s.components.join(" ")),
                    enabled: s.enabled,
                    priority: n,
                    baseurl: s.uris.clone(),
                    gpgkey: s.signed_by.clone().into_iter().collect(),
                    gpgcheck: true,
                    repofile: shown.clone(),
                    content_tags: s.components.clone(),
                    distro_tags: s.types.clone(),
                    kind: "available".into(),
                    ..Default::default()
                });
            }
        }
    }
    out
}

/// A source: its kinds (deb, deb-src), addresses, suites, components,
/// key, and whether it's on.
#[derive(Debug, Default, PartialEq)]
struct Source {
    types: Vec<String>,
    uris: Vec<String>,
    suites: Vec<String>,
    components: Vec<String>,
    signed_by: Option<String>,
    enabled: bool,
}

/// A deb822 .sources file's stanzas.
fn deb822(text: &str) -> Vec<Source> {
    text.split("\n\n")
        .filter_map(|stanza| {
            let mut s = Source { enabled: true, ..Default::default() };
            let mut any = false;
            let mut last = "";
            for l in stanza.lines() {
                if l.starts_with('#') {
                    continue;
                }
                // (A continued field: Signed-By's key, written out.)
                if l.starts_with([' ', '\t']) {
                    if last == "signed-by" && s.signed_by.as_deref().is_some_and(str::is_empty) {
                        s.signed_by = Some(olo_kit::words::tr("a key in the file").into());
                    }
                    continue;
                }
                let Some((k, v)) = l.split_once(':') else { continue };
                let words = || v.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
                last = "";
                match k.trim().to_ascii_lowercase().as_str() {
                    "types" => s.types = words(),
                    "uris" => {
                        s.uris = words();
                        any = true;
                    }
                    "suites" => s.suites = words(),
                    "components" => s.components = words(),
                    "signed-by" => {
                        s.signed_by = Some(v.trim().to_owned());
                        last = "signed-by";
                    }
                    "enabled" => s.enabled = !v.trim().eq_ignore_ascii_case("no"),
                    _ => {}
                }
            }
            (any && !s.suites.is_empty()).then_some(s)
        })
        .collect()
}

/// A one-line sources.list's sources ("deb [options] URI SUITE
/// COMPONENT…"), a commented one as off.
fn one_line(text: &str) -> Vec<Source> {
    text.lines()
        .filter_map(|l| {
            let (enabled, l) = match l.trim_start().strip_prefix('#') {
                Some(rest) => (false, rest.trim_start()),
                None => (true, l.trim_start()),
            };
            let l = l.split('#').next().unwrap_or(l);
            let mut w: Vec<&str> = l.split_whitespace().collect();
            let kind = *w.first()?;
            if kind != "deb" && kind != "deb-src" {
                return None;
            }
            w.remove(0);
            let mut signed_by = None;
            if w.first().is_some_and(|o| o.starts_with('[')) {
                let end = w.iter().position(|o| o.ends_with(']'))?;
                for o in &w[..=end] {
                    if let Some(k) = o.trim_matches(['[', ']']).strip_prefix("signed-by=") {
                        signed_by = Some(k.to_owned());
                    }
                }
                w.drain(..=end);
            }
            let uri = (*w.first()?).to_owned();
            // (The installer's disc, left commented out: no source.)
            if uri.starts_with("cdrom:") {
                return None;
            }
            let suite = (*w.get(1)?).to_owned();
            Some(Source { types: vec![kind.into()], uris: vec![uri], suites: vec![suite], components: w[2..].iter().map(|c| (*c).to_owned()).collect(), signed_by, enabled })
        })
        .collect()
}

// The review: PackageKit's simulation, then the change made.

/// What to do, in PackageKit's terms, for a plan's operation.
pub fn change_of(op: crate::review::Op) -> Option<kit::Change> {
    use crate::review::Op;
    Some(match op {
        Op::Upgrade => kit::Change::Update,
        Op::Install => kit::Change::Install,
        Op::Remove => kit::Change::Remove,
        Op::Reinstall => kit::Change::Reinstall,
        Op::Downgrade | Op::SystemUpgrade => return None,
    })
}

/// The PackageKit ids to change for `names`: an update's id (from the
/// last load) to update; else the installed package's (to reinstall or
/// remove), else the newest's (to install).
pub fn ids(change: kit::Change, names: &[String], d: Option<&Debian>) -> Result<Vec<String>, String> {
    let said = |e: olo_system::Error| crate::plainly(&e);
    Ok(match change {
        kit::Change::Update => {
            let known: Vec<String> = names.iter().filter_map(|n| d.and_then(|d| d.updates.get(n)).map(|u| u.id.clone())).collect();
            if known.len() == names.len() { known } else { kit::update_ids(&kit::updates().map_err(said)?, names) }
        }
        kit::Change::Remove | kit::Change::Reinstall => kit::installed(names).map_err(said)?.into_iter().map(|i| i.id).collect(),
        kit::Change::Install => kit::newest(names).map_err(said)?.into_iter().filter(|i| i.info != info::INSTALLED).map(|i| i.id).collect(),
    })
}

/// A plan's review on Debian: its one change by name, worked out by
/// PackageKit; the change and its ids, to make it.
pub fn review(plan: &crate::review::Plan) -> Result<(dnf::Resolved, kit::Change, Vec<String>), String> {
    let [(op, names)] = plan.ops.as_slice() else { return Err(olo_kit::words::tr("OS Updates can’t do this on Debian yet.").into()) };
    let Some(change) = change_of(*op) else { return Err(olo_kit::words::tr("OS Updates can’t do this on Debian yet.").into()) };
    let ids = ids(change, names, None)?;
    if ids.is_empty() {
        return Err(olo_kit::words::tr("There’s nothing to change: PackageKit has none of these packages to change.").into());
    }
    let resolved = simulate(change, &ids, names)?;
    Ok((resolved, change, ids))
}

/// What `change` to `ids` comes to, as the review's items: each package
/// PackageKit would update, install, reinstall or remove, the version
/// it replaces beside it.
pub fn simulate(change: kit::Change, ids: &[String], asked: &[String]) -> Result<dnf::Resolved, String> {
    let items = kit::simulate(change, ids).map_err(|e| crate::plainly(&e))?;
    let names: Vec<String> = items.iter().map(|i| i.name().to_owned()).collect();
    let installed: HashMap<String, kit::Item> = kit::installed(&names).unwrap_or_default().into_iter().map(|i| (i.name().to_owned(), i)).collect();
    let ids: Vec<String> = items.iter().map(|i| i.id.clone()).chain(installed.values().map(|i| i.id.clone())).collect();
    let details: HashMap<String, kit::Details> = kit::details(&ids).unwrap_or_default().into_iter().map(|d| (d.id.clone(), d)).collect();
    Ok(reviewed(&items, &installed, &details, asked))
}

/// PackageKit's simulation as the review's items.
fn reviewed(items: &[kit::Item], installed: &HashMap<String, kit::Item>, details: &HashMap<String, kit::Details>, asked: &[String]) -> dnf::Resolved {
    let mut out = Vec::new();
    for i in items {
        let action = match i.info {
            info::UPDATING => "Upgrade",
            info::INSTALLING => "Install",
            info::REMOVING | info::OBSOLETING => "Remove",
            info::REINSTALLING => "Reinstall",
            info::DOWNGRADING => "Downgrade",
            _ => continue,
        };
        let name = i.name().to_owned();
        let reason = if asked.contains(&name) { "User" } else { "Dependency" };
        let removing = action == "Remove";
        if !removing
            && action != "Install"
            && let Some(old) = installed.get(&name)
        {
            out.push(dnf::Item { object: "Package".into(), action: "Replaced".into(), reason: String::new(), package: package(old, details.get(&old.id), true), group: None, replaces: Vec::new() });
        }
        out.push(dnf::Item { object: "Package".into(), action: action.into(), reason: reason.into(), package: package(i, details.get(&i.id), removing), group: None, replaces: Vec::new() });
    }
    dnf::Resolved { items: out, result: 0, problems: Vec::new() }
}

/// Make `change` to `ids`, each package told to `step` as it's
/// downloaded and made, the whole download's progress to `downloaded`
/// (of 100).
pub fn apply(change: kit::Change, ids: &[String], step: &mut dyn FnMut(alpm::Step), downloaded: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    // (apt's backend tells a package being updated as installing, twice:
    // unpacked, then set up. Each is told once, as what's being done.)
    let doing = match change {
        kit::Change::Update => alpm::Action::Upgrade,
        kit::Change::Install => alpm::Action::Install,
        kit::Change::Remove => alpm::Action::Remove,
        kit::Change::Reinstall => alpm::Action::Reinstall,
    };
    let mut committing = false;
    let mut told: std::collections::HashSet<String> = std::collections::HashSet::new();
    kit::apply(change, ids, &mut |h| match h {
        kit::Heard::Item(i) => match i.info {
            info::DOWNLOADING => step(alpm::Step::Downloading(i.name().to_owned())),
            info::UPDATING | info::INSTALLING | info::REMOVING | info::REINSTALLING | info::DOWNGRADING | info::OBSOLETING => {
                if !committing {
                    committing = true;
                    step(alpm::Step::Committing);
                }
                if !told.insert(i.name().to_owned()) {
                    return;
                }
                let action = match i.info {
                    info::REMOVING | info::OBSOLETING => alpm::Action::Remove,
                    info::DOWNGRADING => alpm::Action::Downgrade,
                    _ => doing,
                };
                step(alpm::Step::Package { action, name: i.name().to_owned() });
            }
            _ => {}
        },
        kit::Heard::Status("Checking signatures" | "Testing the changes") => step(alpm::Step::Checking),
        kit::Heard::Percent(p) if !committing && p <= 100 => downloaded(u64::from(p), 100),
        _ => {}
    })
    .map(|_| ())
    .map_err(|e| crate::plainly(&e))
}

/// Packages that need the computer started again: the kernel, its
/// firmware and drivers, the C library, systemd, D-Bus, microcode.
pub fn needs_restart(name: &str) -> bool {
    name.starts_with("linux-image")
        || name.starts_with("firmware-")
        || name.starts_with("nvidia")
        || name.ends_with("-microcode")
        || matches!(name, "libc6" | "systemd" | "libsystemd0" | "dbus" | "dbus-daemon" | "dbus-broker" | "libgl1-mesa-dri" | "mesa-libgallium")
}

// The Repositories section: apt's sources, read-only.

/// Open the selected source's file (or sources.list.d) in Tracker.
pub fn show_file(app: &OsUpdates) {
    let file = app.ar.selected.as_ref().and_then(|id| app.repos.iter().find(|r| r.id == *id)).map_or_else(|| PathBuf::from("/etc/apt/sources.list.d"), |r| PathBuf::from(&r.repofile));
    if let Err(e) = olo_kit::tracker::open(&file) {
        tracing::warn!("open {} in Tracker: {e}", file.display());
    }
}

pub fn repos_body(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) -> Element {
    let head = StringView::new(if app.read() { olo_kit::tr!("{} sources apt reads packages from, as /etc/apt/sources.list and sources.list.d say them.", app.repos.len()) } else { String::new() })
        .dim(true)
        .wrap(true);
    let columns: Rc<[Column]> = Rc::from(vec![Column::new("Suite", 170.0), Column::new("Components", 160.0), Column::new("Address", 250.0), Column::new("On", 40.0)]);
    let n = app.repos.len();
    let list = ColumnListView::new(cx, "repos-list", app.ar.list(), columns, n, |v: &OsUpdates, cell, g| {
        let Some(r) = v.repos.get(cell.row) else { return };
        let s = match cell.column {
            0 => r.name.split(" (").next().unwrap_or_default().to_owned(),
            1 => r.content_tags.join(" "),
            2 => r.baseurl.first().cloned().unwrap_or_default(),
            _ => {
                if r.enabled {
                    "✓".into()
                } else {
                    String::new()
                }
            }
        };
        cell.text(g, s);
    })
    .empty_text("apt has no sources.")
    .on_select(cx.listener(|v: &mut OsUpdates, _: &(), cx| {
        crate::arch::message(v, crate::arch::Msg::Selected, cx);
        cx.invalidate();
    }))
    .into_element();
    let foot = div()
        .flex()
        .items_center()
        .gap(px(m::SPACING))
        .child(Button::new("Show File in Tracker").id("repo-file").on_click(cx.listener(|v: &mut OsUpdates, _: &ClickEvent, _| show_file(v))))
        .child(div().flex_1().min_w_0().child(app.status(cx)));
    let at = app.details_at(cx);
    div().size_full().flex().flex_col().gap(px(m::SPACING)).child(head).child(crate::list_and_details(at, list, || repo_details(app, cx))).child(foot).into_element()
}

fn repo_details(app: &mut OsUpdates, cx: &mut Cx<OsUpdates>) -> Element {
    let p = theme::palette();
    let content: Element = match app.ar.selected.as_ref().and_then(|id| app.repos.iter().find(|r| r.id == *id)).cloned() {
        None => StringView::new("Select a source to see where its packages come from.").dim(true).wrap(true).into_element(),
        Some(r) => {
            let mut col = div().flex().flex_col().gap(px(m::TIGHT));
            col = col.child(StringView::new(r.name.clone()).bold(true).size(style::TITLE_SIZE).height(style::line_row(style::TITLE_SIZE)).wrap(true));
            col = col.child(field("Kinds", text(r.distro_tags.join(", "))));
            col = col.child(field("Components", text(r.content_tags.join(" "))));
            col = col.child(field("On", text(if r.enabled { olo_kit::words::tr("Yes") } else { olo_kit::words::tr("No (commented out, or Enabled: no)") })));
            col = col.child(heading(if r.baseurl.len() == 1 { "Address" } else { "Addresses" }));
            for u in &r.baseurl {
                col = col.child(if u.starts_with("http") { link(u.clone(), u.clone()) } else { text(u.clone()) });
            }
            if let Some(k) = r.gpgkey.first() {
                col = col.child(field("Signed by", text(k.clone())));
            }
            col = col.child(heading("Said In"));
            col = col.child(field("Settings", text(r.repofile.clone())));
            col.into_element()
        }
    };
    let inner = div().w_full().p(px(m::SPACING)).child(content);
    crate::well(cx, p.document_background, ScrollView::new(app.ar.scroll()).border(false).auto_hide(true).background(p.document_background).child(inner))
}

/// `olo-updates --list` on Debian: the updates PackageKit has, with no
/// reading of the lists.
pub fn list() -> std::process::ExitCode {
    match read() {
        Ok((u, _)) => {
            println!("{}", serde_json::to_string_pretty(&crate::listed(&u)).unwrap_or_default());
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("olo-updates: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A changelog as PackageKit's apt backend gives it: each entry's
    /// version and lines, by whom, when.
    #[test]
    fn a_debian_changelog_is_read_entry_by_entry() {
        let text = "gst-plugins-base1.0 (1.26.2-1+deb13u3) trixie-security; urgency=medium\n\n * Non-maintainer upload by the LTS Team.\n * Cherry-pick upstream security patches\n   - CVE-2026-119729\n\n -- Andreas Henriksson <andreas@fatal.se>  Tue, 08 Dec 2026 04:56:17 +0100\n\ngst-plugins-base1.0 (1.26.2-1+deb13u2) trixie; urgency=medium\n\n  * Fix a crash.\n\n -- Someone <s@x.org>  Mon, 01 Jun 2026 10:00:00 +0000\n";
        let c = changelog(text);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].text, "gst-plugins-base1.0 (1.26.2-1+deb13u3) trixie-security\n* Non-maintainer upload by the LTS Team.\n* Cherry-pick upstream security patches\n  - CVE-2026-119729");
        assert_eq!(c[0].author, "Andreas Henriksson <andreas@fatal.se>");
        assert_eq!(c[0].when, rfc2822("Tue, 08 Dec 2026 03:56:17 +0000").unwrap());
        assert_eq!(c[1].when, rfc2822("Mon, 01 Jun 2026 10:00:00 +0000").unwrap());
        assert_eq!(rfc2822("Thu, 01 Jan 1970 00:00:00 +0000"), Some(0));
        assert_eq!(rfc2822("Sat, 01 Jan 2000 00:00:00 +0000"), Some(946_684_800));
        assert_eq!(rfc2822("Thu, 01 Jan 1970 01:00:00 +0100"), Some(0));
    }

    /// apt's log: each entry's packages by what was done to them, newest
    /// first; PackageKit's said as PackageKit's.
    #[test]
    fn apts_log_is_the_history() {
        let log = "\nStart-Date: 2026-12-17  03:23:57\nCommandline: apt-get install -y git\nRequested-By: olo (1000)\nInstall: perl:amd64 (5.40.1-6+deb13u1, automatic), git:amd64 (1:2.47.3-0+deb13u1)\nUpgrade: passwd:amd64 (1:4.17.4-2+deb13u1, 1:4.17.5-0+deb13u1)\nEnd-Date: 2026-12-17  03:24:09\n\nStart-Date: 2026-12-17  05:26:54\nCommandline: packagekit role='update-packages'\nRemove: nano:amd64 (8.4-1)\nEnd-Date: 2026-12-17  05:27:05\n";
        let h = history(log);
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].description.as_str(), h[0].removed[0].name.as_str(), h[0].removed[0].evr.as_str()), ("PackageKit: update packages", "nano", "8.4-1"));
        let git = &h[1];
        assert_eq!((git.user_id, git.installed.len(), git.end - git.start), (1000, 2, 12));
        assert_eq!((git.installed[0].name.as_str(), git.installed[0].reason.as_str(), git.installed[1].reason.as_str()), ("perl", "Dependency", "User"));
        assert_eq!((git.upgraded[0].original_evr.as_str(), git.upgraded[0].evr.as_str(), git.upgraded[0].arch.as_str()), ("1:4.17.4-2+deb13u1", "1:4.17.5-0+deb13u1", "amd64"));
    }

    /// apt's sources, both ways of writing them: each suite a source.
    #[test]
    fn apts_sources_are_the_repositories() {
        let tmp = crate::test_dir::new("olo-updates-sources-");
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join("etc/apt/sources.list.d")).unwrap();
        std::fs::write(
            root.join("etc/apt/sources.list"),
            "# deb cdrom:[Debian]/ trixie main\ndeb [signed-by=/k.gpg] http://deb.debian.org/debian trixie main contrib\n# deb http://deb.debian.org/debian trixie-backports main\n",
        )
        .unwrap();
        std::fs::write(
            root.join("etc/apt/sources.list.d/debian.sources"),
            "Types: deb deb-src\nURIs: mirror+file:///etc/apt/mirrors/debian.list\nSuites: trixie trixie-updates\nComponents: main\nSigned-By: /usr/share/keyrings/debian-archive-keyring.gpg\n\nEnabled: no\nTypes: deb\nURIs: http://x.org/d\nSuites: sid\nComponents: main\n",
        )
        .unwrap();
        let r = repos(&root);
        let shown: Vec<(&str, bool, &str)> = r.iter().map(|r| (r.name.as_str(), r.enabled, r.repofile.as_str())).collect();
        assert_eq!(
            shown,
            [
                ("trixie (main contrib)", true, "/etc/apt/sources.list"),
                ("trixie-backports (main)", false, "/etc/apt/sources.list"),
                ("trixie (main)", true, "/etc/apt/sources.list.d/debian.sources"),
                ("trixie-updates (main)", true, "/etc/apt/sources.list.d/debian.sources"),
                ("sid (main)", false, "/etc/apt/sources.list.d/debian.sources"),
            ]
        );
        assert_eq!((r[0].gpgkey.as_slice(), r[2].distro_tags.as_slice()), (&["/k.gpg".to_owned()][..], &["deb".to_owned(), "deb-src".to_owned()][..]));
    }

    /// PackageKit's simulation: each package by what's done to it, what
    /// an update replaces beside it, asked-for and needed told apart.
    #[test]
    fn a_simulation_is_the_review() {
        let item = |info, id: &str| kit::Item { info, id: id.into(), ..Default::default() };
        let items = vec![
            item(info::UPDATING, "libkrb5-3;1.21.3-5+deb13u2;amd64;debian-stable-security-main"),
            item(info::INSTALLING, "newdep;1.0-1;amd64;debian-stable-main"),
            item(info::FINISHED, "x;1;all;y"),
        ];
        let installed = HashMap::from([("libkrb5-3".to_owned(), item(info::INSTALLED, "libkrb5-3;1.21.3-5;amd64;auto:debian-stable-main"))]);
        let r = reviewed(&items, &installed, &HashMap::new(), &["libkrb5-3".into()]);
        let shown: Vec<(&str, &str, &str, &str)> = r.items.iter().map(|i| (i.action.as_str(), i.package.name.as_str(), i.package.evr.as_str(), i.reason.as_str())).collect();
        assert_eq!(shown, [("Replaced", "libkrb5-3", "1.21.3-5", ""), ("Upgrade", "libkrb5-3", "1.21.3-5+deb13u2", "User"), ("Install", "newdep", "1.0-1", "Dependency")]);
        assert!(r.ok());
        assert_eq!(r.items[1].package.repo_id, "debian-stable-security-main");
        assert_eq!(r.items[0].package.reason, "Dependency");
    }

    /// Debian's versions: epoch, upstream, revision; back again.
    #[test]
    fn debian_versions_are_split_and_joined() {
        let p = package(&kit::Item { info: info::INSTALLED, id: "git;1:2.47.3-0+deb13u1;amd64;manual:debian-stable-main".into(), ..Default::default() }, None, true);
        assert_eq!((p.epoch.as_str(), p.version.as_str(), p.release.as_str(), p.reason.as_str(), p.from_repo_id.as_str()), ("1", "2.47.3", "0+deb13u1", "User", "debian-stable-main"));
        assert_eq!(version(&p), "1:2.47.3-0+deb13u1");
        let native = package(&kit::Item { info: info::INSTALLED, id: "tmux;3.5a;amd64;auto:debian-stable-main".into(), ..Default::default() }, None, true);
        assert_eq!((native.version.as_str(), native.release.as_str(), version(&native).as_str()), ("3.5a", "", "3.5a"));
    }

    /// A security update is said to be one; a plain update has no
    /// advisory.
    #[test]
    fn updates_are_of_their_kind() {
        let sec = kit::Item { info: info::SECURITY, severity: info::SECURITY, id: "openssl;3.5.4-1~deb13u2;amd64;debian-stable-security-main".into(), ..Default::default() };
        let a = advisory(&sec).unwrap();
        assert_eq!((a.kind.as_str(), a.id.as_str(), a.packages.as_slice()), ("security", "openssl 3.5.4-1~deb13u2", &["openssl".to_owned()][..]));
        let plain = kit::Item { info: info::NORMAL, id: "tzdata;2026a-0+deb13u1;all;debian-stable-updates-main".into(), ..Default::default() };
        assert!(advisory(&plain).is_none());
    }
}
