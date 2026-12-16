//! What follows an update on Arch, as CachyOS's updater (arch-update)
//! does it, read natively: Arch's news, configuration files a package
//! left beside the person's own (`.pacnew`), packages nothing needs any
//! more (orphans), old packages in pacman's cache and what interrupted
//! downloads left there, a kernel that's been
//! replaced (restart to use the new one), and services still running
//! libraries an update replaced.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

use crate::{Package, dep_name, vercmp};

/// An item of Arch's news.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct News {
    pub title: String,
    pub link: String,
    /// When, as the feed says it ("Fri, 05 Dec 2026 14:03:11 +0000").
    pub date: String,
}

impl News {
    /// When, as a Unix time.
    pub fn time(&self) -> Option<i64> {
        rfc2822(self.date.trim())
    }
}

/// Arch's news feed.
pub const NEWS_FEED: &str = "https://archlinux.org/feeds/news/";

/// The items of an RSS feed's text, as it has them (newest first).
pub fn parse_news(xml: &str) -> Vec<News> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(xml);
    let mut out = Vec::new();
    let mut item: Option<News> = None;
    let mut field = String::new();
    loop {
        let text = match r.read_event() {
            Ok(Event::Start(e)) => {
                field = e.local_name().as_ref().to_owned();
                if field == "item" {
                    item = Some(News::default());
                }
                continue;
            }
            Ok(Event::End(e)) => {
                if e.local_name().as_ref() == "item"
                    && let Some(n) = item.take()
                    && !n.title.is_empty()
                {
                    out.push(n);
                }
                field.clear();
                continue;
            }
            Ok(Event::Text(t)) => t.xml10_content().into_owned(),
            Ok(Event::CData(t)) => AsRef::<str>::as_ref(&t).to_owned(),
            Ok(Event::GeneralRef(g)) => match g.resolve_char_ref() {
                Ok(Some(c)) => c.to_string(),
                _ => match g.xml10_content().as_ref() {
                    "amp" => "&".into(),
                    "lt" => "<".into(),
                    "gt" => ">".into(),
                    "quot" => "\"".into(),
                    "apos" => "'".into(),
                    _ => String::new(),
                },
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => continue,
        };
        if let Some(n) = item.as_mut() {
            match field.as_str() {
                "title" => n.title.push_str(&text),
                "link" => n.link.push_str(text.trim()),
                "pubDate" => n.date.push_str(&text),
                _ => {}
            }
        }
    }
    for n in &mut out {
        n.title = n.title.trim().to_owned();
    }
    out
}

/// "Sat, 05 Dec 2026 14:03:11 +0000" as a Unix time.
fn rfc2822(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let s = s.split_once(", ").map_or(s, |(_, r)| r);
    let w: Vec<&str> = s.split_whitespace().collect();
    let [d, m, y, hms, ..] = w[..] else { return None };
    let (d, y): (i64, i64) = (d.parse().ok()?, y.parse().ok()?);
    let m = MONTHS.iter().position(|x| *x == m)? as i64 + 1;
    let mut t = hms.split(':').map(|v| v.parse::<i64>().ok());
    let (h, mi, se) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    let off = w.get(4).and_then(|o| {
        let sign = if o.starts_with('-') { -1 } else { 1 };
        let o = o.trim_start_matches(['+', '-']);
        Some(sign * (o.get(0..2)?.parse::<i64>().ok()? * 3600 + o.get(2..4)?.parse::<i64>().ok()? * 60))
    });
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86400 + h * 3600 + mi * 60 + se - off.unwrap_or(0))
}

/// A configuration file a package brought that the person's own is kept
/// over (`/etc/x.pacnew`), or that replaced theirs, kept aside
/// (`.pacsave`).
#[derive(Debug, Clone, PartialEq)]
pub struct Pacnew {
    /// The file in use.
    pub path: PathBuf,
    /// The package's (`.pacnew`) or the person's old one (`.pacsave`).
    pub other: PathBuf,
    pub package: String,
}

/// Each `.pacnew` and `.pacsave` beside a file an installed package backs
/// up (its `%BACKUP%`), under `root`, from pacman's local database at
/// `db_path`.
pub fn pacnew(root: &Path, db_path: &Path) -> Vec<Pacnew> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(db_path.join("local")) else { return out };
    for e in dirs.flatten() {
        let Ok(files) = std::fs::read_to_string(e.path().join("files")) else { continue };
        let mut backup = false;
        let mut name = None;
        for line in files.lines() {
            if line.starts_with('%') {
                backup = line == "%BACKUP%";
                continue;
            }
            if !backup || line.is_empty() {
                continue;
            }
            let file = line.split('\t').next().unwrap_or(line);
            let path = root.join(file);
            for suffix in ["pacnew", "pacsave"] {
                let other = PathBuf::from(format!("{}.{suffix}", path.display()));
                if other.symlink_metadata().is_ok() {
                    let package = name.get_or_insert_with(|| std::fs::read_to_string(e.path().join("desc")).map(|d| Package::parse(&d, "").name).unwrap_or_default()).clone();
                    out.push(Pacnew { path: path.clone(), other, package });
                }
            }
        }
    }
    out.sort_by(|a, b| a.other.cmp(&b.other));
    out
}

/// Packages installed only for others that nothing installed needs now
/// (`pacman -Qdtq`, as CachyOS's updater lists them): none of the others
/// depends on them or on what they provide, or names them as optional.
/// Removing one can orphan more; `pacman -Rns` takes those too.
pub fn orphans(installed: &[Package]) -> Vec<Package> {
    let mut needed: HashSet<&str> = HashSet::new();
    for p in installed {
        for d in p.depends.iter().chain(&p.optdepends) {
            needed.insert(dep_name(d));
        }
    }
    installed.iter().filter(|p| p.dependency && !needed.contains(p.name.as_str()) && !p.provides.iter().any(|v| needed.contains(dep_name(v)))).cloned().collect()
}

/// A package file in pacman's cache.
#[derive(Debug, Clone, PartialEq)]
pub struct Cached {
    pub path: PathBuf,
    pub name: String,
    pub version: String,
    /// Bytes, with its signature's.
    pub size: u64,
}

/// What can go from pacman's cache, as `paccache -rk KEEP` and `paccache
/// -ruk 0` choose it: of each installed package, every version but its
/// newest `keep`; of a package no longer installed, every one.
pub fn cache_to_clean(cache_dirs: &[PathBuf], installed: &[Package], keep: usize) -> Vec<Cached> {
    let installed: HashSet<&str> = installed.iter().map(|p| p.name.as_str()).collect();
    let mut by_name: HashMap<String, Vec<Cached>> = HashMap::new();
    for dir in cache_dirs {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            let Some((name, version)) = package_file(&file) else { continue };
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let sig = std::fs::metadata(format!("{}.sig", e.path().display())).map_or(0, |m| m.len());
            by_name.entry(name.to_owned()).or_default().push(Cached { path: e.path(), name: name.to_owned(), version: version.to_owned(), size: meta.len() + sig });
        }
    }
    let mut out = Vec::new();
    for (name, mut versions) in by_name {
        versions.sort_by(|a, b| vercmp(&b.version, &a.version));
        let keep = if installed.contains(name.as_str()) { keep } else { 0 };
        out.extend(versions.into_iter().skip(keep));
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// "name-1:2.3-4-x86_64.pkg.tar.zst" → ("name", "1:2.3-4"); None for
/// what isn't a package's file (a signature, a part downloaded).
pub fn package_file(file: &str) -> Option<(&str, &str)> {
    let i = file.find(".pkg.tar")?;
    let rest = &file[i + ".pkg.tar".len()..];
    if !(rest.is_empty() || matches!(rest, ".zst" | ".xz" | ".gz" | ".bz2" | ".lz4" | ".lzo" | ".lrz" | ".Z")) {
        return None;
    }
    let stem = &file[..i];
    let (stem, _arch) = stem.rsplit_once('-')?;
    let (stem, rel) = stem.rsplit_once('-')?;
    let (name, ver) = stem.rsplit_once('-')?;
    (!name.is_empty()).then(|| (name, &file[name.len() + 1..name.len() + 1 + ver.len() + 1 + rel.len()]))
}

/// What an interrupted download leaves, untouched for this long, can go:
/// a download still going writes to its files far more often.
pub const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(3600);

/// Whether `name`, directly in one of pacman's cache folders or in its
/// lists' folder (`sync`), is what a download left: a package's part file
/// (`….pkg.tar.zst.part`), or a folder libalpm's download user works in
/// (`download-` and six letters or digits).
pub fn leftover_name(name: &str, is_dir: bool) -> bool {
    if is_dir {
        name.strip_prefix("download-").is_some_and(|rest| rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
    } else {
        name.strip_suffix(".part").is_some_and(|stem| package_file(stem).is_some())
    }
}

/// What interrupted downloads left in pacman's cache folders and lists'
/// folder (`db_path/sync`), untouched for [`LEFTOVER_AGE`] at `now`: each
/// path, with its size as far as this user can read it (a download
/// folder is the download user's own, so it counts nothing). Links are
/// never followed.
pub fn leftovers(cache_dirs: &[PathBuf], db_path: &Path, now: std::time::SystemTime) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    for dir in cache_dirs.iter().cloned().chain(std::iter::once(db_path.join("sync"))) {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(meta) = e.path().symlink_metadata() else { continue };
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            let old = meta.modified().is_ok_and(|m| now.duration_since(m).is_ok_and(|age| age >= LEFTOVER_AGE));
            if !old || meta.file_type().is_symlink() || !leftover_name(name, meta.is_dir()) || (!meta.is_dir() && !cache_dirs.contains(&dir)) {
                continue;
            }
            let size = if meta.is_dir() { std::fs::read_dir(e.path()).into_iter().flatten().flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum() } else { meta.len() };
            out.push((e.path(), size));
        }
    }
    out.sort();
    out
}

/// The packages kept in pacman's cache folders: each file by its
/// package's name and version (`1:6.8.4-1.1`), to install again (an older
/// version put back, one reinstalled). Signatures aren't packages.
pub fn cached(cache_dirs: &[PathBuf]) -> HashMap<(String, String), PathBuf> {
    let mut kept = HashMap::new();
    for dir in cache_dirs {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name();
            let Some(file) = file.to_str() else { continue };
            if let Some((name, version)) = package_file(file)
                && e.file_type().is_ok_and(|t| t.is_file())
            {
                kept.entry((name.to_owned(), version.to_owned())).or_insert_with(|| e.path());
            }
        }
    }
    kept
}

/// Watch the running kernel's image if we saw it before the update.
/// If OS Updates opened later, a kernel that supports modules still
/// needs its modules folder. A custom kernel may keep its image elsewhere.
pub struct RunningKernel(Option<PathBuf>);

impl RunningKernel {
    pub fn observe(root: &Path) -> Self {
        let release = std::fs::read_to_string(root.join("proc/sys/kernel/osrelease")).unwrap_or_default();
        let release = release.trim();
        if release.is_empty() {
            return Self(None);
        }
        let modules = root.join("usr/lib/modules").join(release);
        let image = modules.join("vmlinuz");
        if image.is_file() {
            Self(Some(image))
        } else {
            Self(root.join("proc/modules").is_file().then_some(modules))
        }
    }

    pub fn replaced(&self) -> bool {
        self.0.as_ref().is_some_and(|path| matches!(path.try_exists(), Ok(false)))
    }
}

/// Each system service whose processes still run a program or library
/// that's been replaced (an executable mapping of a deleted file), with
/// those files (device, inode and path, as `maps` says them), as
/// `checkservices` finds them, read from `proc` ("/proc"); login managers
/// are left out (restarting one ends the session). Needs root to read
/// other users' processes.
pub fn stale_mappings(proc: &Path) -> BTreeMap<String, BTreeSet<String>> {
    const NEVER: [&str; 11] =
        ["gdm.service", "sddm.service", "lightdm.service", "lxdm.service", "slim.service", "xdm.service", "greetd.service", "nodm.service", "ly.service", "lemurs.service", "plasmalogin.service"];
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in std::fs::read_dir(proc).into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == 1 {
            continue;
        }
        let Ok(cgroup) = std::fs::read_to_string(e.path().join("cgroup")) else { continue };
        let Some(service) = system_service(&cgroup) else { continue };
        if NEVER.contains(&service.as_str()) || service.starts_with("olo") {
            continue;
        }
        let Ok(maps) = std::fs::read_to_string(e.path().join("maps")) else { continue };
        let deleted = deleted_mappings(&maps);
        if !deleted.is_empty() {
            out.entry(service).or_default().extend(deleted);
        }
    }
    out
}

/// The services an update made stale: those running a program or library
/// it replaced, by what [`stale_mappings`] said `before` it. A service
/// still running only what an earlier update replaced isn't this one's
/// to restart.
pub fn stale_since(before: &BTreeMap<String, BTreeSet<String>>, proc: &Path) -> Vec<String> {
    stale_mappings(proc).into_iter().filter(|(service, files)| before.get(service).is_none_or(|b| !files.is_subset(b))).map(|(service, _)| service).collect()
}

/// The system service a process's cgroup ("0::/system.slice/sshd.service")
/// puts it in; None for a user's or the session's.
fn system_service(cgroup: &str) -> Option<String> {
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    let mut parts = path.trim_start_matches('/').split('/');
    if !parts.next()?.ends_with(".slice") {
        return None;
    }
    let unit = parts.find(|p| !p.ends_with(".slice"))?;
    (unit.ends_with(".service") && !unit.contains('@') && !path.contains("user.slice")).then(|| unit.to_owned())
}

/// A process's executable mappings of files that have been deleted
/// (memfd's and the like left out), each its device, inode and path.
fn deleted_mappings(maps: &str) -> BTreeSet<String> {
    maps.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let path = l.splitn(6, char::is_whitespace).filter(|s| !s.is_empty()).nth(5).unwrap_or("").trim();
            let executable = f.get(1).and_then(|p| p.as_bytes().get(2)) == Some(&b'x');
            (executable && path.starts_with('/') && path.ends_with(" (deleted)") && !path.starts_with("/memfd:") && !path.starts_with("/dev/") && !path.starts_with("/SYSV"))
                .then(|| format!("{} {} {path}", f.get(3).unwrap_or(&""), f.get(4).unwrap_or(&"")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{scratch, write};

    #[test]
    fn a_restart_follows_the_loss_of_a_previously_installed_image() {
        let tmp = scratch("kernel");
        let root = tmp.path();
        write(root, "proc/sys/kernel/osrelease", "custom\n");
        let custom = RunningKernel::observe(root);
        assert!(!custom.replaced());
        write(root, "usr/lib/modules/custom/vmlinuz", "kernel");
        let packaged = RunningKernel::observe(root);
        assert!(!packaged.replaced());
        std::fs::remove_file(root.join("usr/lib/modules/custom/vmlinuz")).unwrap();
        assert!(packaged.replaced());
        assert!(!custom.replaced());
    }

    #[test]
    fn reopening_updates_after_the_running_kernels_modules_were_removed() {
        let tmp = scratch("kernel");
        let root = tmp.path();
        write(root, "proc/sys/kernel/osrelease", "old\n");
        write(root, "proc/modules", "");
        write(root, "usr/lib/modules/new/vmlinuz", "kernel");
        assert!(RunningKernel::observe(root).replaced());
    }

    #[test]
    fn a_custom_kernel_can_keep_its_image_outside_the_modules_folder() {
        let tmp = scratch("kernel");
        let root = tmp.path();
        write(root, "proc/sys/kernel/osrelease", "custom\n");
        write(root, "proc/modules", "");
        write(root, "usr/lib/modules/custom/modules.dep", "");
        assert!(!RunningKernel::observe(root).replaced());
    }

    #[test]
    fn a_kernel_built_without_modules_needs_no_modules_folder() {
        let tmp = scratch("kernel");
        let root = tmp.path();
        write(root, "proc/sys/kernel/osrelease", "builtin\n");
        assert!(!RunningKernel::observe(root).replaced());
    }

    /// The Maintenance section's lists: Arch's news read from its feed
    /// (titles unescaped, dates as times); `.pacnew` and `.pacsave` files
    /// beside what a package backs up, with that package; orphans as
    /// `pacman -Qdt` finds them (a dependency that's provided, or named as
    /// optional, counts as needed); what paccache would clean (all but the newest versions of
    /// an installed package, every version of one that's gone, never a
    /// signature on its own).
    #[test]
    fn what_follows_an_update() {
        let feed = r#"<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0"><channel><title>Arch Linux: Recent news updates</title>
<item><title>Valkey &amp; Redis: manual step</title><link>https://archlinux.org/news/valkey/</link><description>&lt;p&gt;text&lt;/p&gt;</description><pubDate>Sat, 05 Dec 2026 14:03:11 +0000</pubDate></item>
<item><title><![CDATA[NVIDIA 590 drops Pascal]]></title><link>https://archlinux.org/news/nvidia/</link><pubDate>Tue, 01 Dec 2026 08:00:00 +0100</pubDate></item>
</channel></rss>"#;
        let news = parse_news(feed);
        assert_eq!(news.len(), 2);
        assert_eq!((news[0].title.as_str(), news[0].link.as_str(), news[0].time()), ("Valkey & Redis: manual step", "https://archlinux.org/news/valkey/", Some(1_796_479_391)));
        assert_eq!((news[1].title.as_str(), news[1].time()), ("NVIDIA 590 drops Pascal", Some(1_796_108_400)));

        let tmp = scratch("care");
        let root = tmp.path().to_path_buf();
        let db = root.join("var/lib/pacman");
        write(&db, "local/pacman-7.0-1/desc", "%NAME%\npacman\n\n%VERSION%\n7.0-1\n\n%DEPENDS%\nlibalpm.so=15\nbash\n\n%OPTDEPENDS%\nperl-locale-gettext: translations\n\n");
        write(&db, "local/pacman-7.0-1/files", "%FILES%\netc/\netc/pacman.conf\n\n%BACKUP%\netc/pacman.conf\t0123abcd\netc/makepkg.conf\t4567\n\n");
        write(&db, "local/bash-5.3-1/desc", "%NAME%\nbash\n\n%VERSION%\n5.3-1\n\n%REASON%\n1\n\n");
        write(&db, "local/libalpm-provider-1-1/desc", "%NAME%\nlibalpm-provider\n\n%VERSION%\n1-1\n\n%REASON%\n1\n\n%PROVIDES%\nlibalpm.so=15\n\n");
        write(&db, "local/leftover-2-1/desc", "%NAME%\nleftover\n\n%VERSION%\n2-1\n\n%REASON%\n1\n\n");
        write(&db, "local/perl-locale-gettext-1-1/desc", "%NAME%\nperl-locale-gettext\n\n%VERSION%\n1-1\n\n%REASON%\n1\n\n");
        write(&root, "etc/pacman.conf.pacnew", "new");
        write(&root, "etc/makepkg.conf.pacsave", "old");
        let found = pacnew(&root, &db);
        assert_eq!(
            found.iter().map(|p| (p.other.strip_prefix(&root).unwrap().to_str().unwrap(), p.package.as_str())).collect::<Vec<_>>(),
            [("etc/makepkg.conf.pacsave", "pacman"), ("etc/pacman.conf.pacnew", "pacman")]
        );
        let installed = crate::local(&db).unwrap();
        assert_eq!(orphans(&installed).iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["leftover"]);

        let cache = root.join("cache");
        for f in [
            "bash-5.3-1-x86_64.pkg.tar.zst",
            "bash-5.2.37-1-x86_64.pkg.tar.zst",
            "bash-5.10-1-x86_64.pkg.tar.zst",
            "bash-5.2-1-x86_64_v3.pkg.tar.zst",
            "gone-1:1.0-1-any.pkg.tar.xz",
            "pacman-7.0-1-x86_64.pkg.tar.zst.sig",
            "pacman-7.0-1-x86_64.pkg.tar.zst.part",
            "download-abc123",
        ] {
            write(&cache, f, "12345");
        }
        write(&cache, "bash-5.2-1-x86_64_v3.pkg.tar.zst.sig", "12");
        let clean: Vec<(String, String, u64)> = cache_to_clean(std::slice::from_ref(&cache), &installed, 2).into_iter().map(|c| (c.name, c.version, c.size)).collect();
        // bash keeps 5.10-1 and 5.3-1 (by pacman's order, 5.10 > 5.3).
        assert_eq!(clean, [("bash".into(), "5.2-1".into(), 7), ("bash".into(), "5.2.37-1".into(), 5), ("gone".into(), "1:1.0-1".into(), 5)]);
        // What interrupted downloads left: a package's part file, and the
        // download user's folders, in the cache and the lists' folder;
        // never a file merely named like a folder, nor anything recent.
        std::fs::create_dir_all(cache.join("download-Xa2Akl")).unwrap();
        write(&cache, "download-Xa2Akl/firefox-162.0.1-1-x86_64.pkg.tar.zst.part", "123");
        std::fs::create_dir_all(db.join("sync/download-n3rieB")).unwrap();
        let later = std::time::SystemTime::now() + LEFTOVER_AGE;
        let left: Vec<(String, u64)> = leftovers(std::slice::from_ref(&cache), &db, later).into_iter().map(|(p, n)| (p.strip_prefix(&root).unwrap().display().to_string(), n)).collect();
        assert_eq!(left, [("cache/download-Xa2Akl".into(), 3), ("cache/pacman-7.0-1-x86_64.pkg.tar.zst.part".into(), 5), ("var/lib/pacman/sync/download-n3rieB".into(), 0)]);
        assert!(leftovers(std::slice::from_ref(&cache), &db, std::time::SystemTime::now()).is_empty(), "a download still going");
    }

    /// Services to restart after an update, read from processes as
    /// `checkservices` reads them: a system service's executable mapping
    /// of a deleted file, not a deleted data file, a memfd or a user's own
    /// service; and only what this update replaced, not a service still
    /// running a library an earlier update replaced.
    #[test]
    fn services_on_replaced_libraries() {
        let tmp = scratch("services");
        let root = tmp.path().to_path_buf();
        let process = |pid: u32, cgroup: &str, maps: &str| {
            write(&root, &format!("{pid}/cgroup"), cgroup);
            write(&root, &format!("{pid}/maps"), maps);
        };
        let ssl = "7f00-7f10 r-xp 00000000 103:02 123 /usr/lib/libssl.so.3 (deleted)\n";
        process(10, "0::/system.slice/sshd.service\n", ssl);
        process(11, "0::/system.slice/cups.service\n", "7f00-7f10 r--p 00000000 103:02 5 /usr/share/icons/x.cache (deleted)\n");
        process(12, "0::/system.slice/jit.service\n", "7f00-7f10 r-xp 00000000 00:01 9 /memfd:jit (deleted)\n");
        process(13, "0::/system.slice/system-getty.slice/getty@tty1.service\n", ssl);
        process(14, "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.service\n", ssl);
        process(15, "0::/system.slice/sddm.service\n", ssl);
        process(16, "0::/system.slice/upowerd.service\n", "7f00-7f10 r-xp 00000000 103:02 77 /usr/lib/libupower.so.3\n");
        let before = stale_mappings(&root);
        assert_eq!(before.keys().collect::<Vec<_>>(), ["sshd.service"]);
        // The update replaces upower's library and glib, which sshd runs
        // too: both are this update's; sshd's libssl alone was an
        // earlier one's, and isn't.
        assert!(stale_since(&before, &root).is_empty(), "nothing replaced since");
        process(16, "0::/system.slice/upowerd.service\n", "7f00-7f10 r-xp 00000000 103:02 77 /usr/lib/libupower.so.3 (deleted)\n");
        assert_eq!(stale_since(&before, &root), ["upowerd.service"]);
        process(10, "0::/system.slice/sshd.service\n", &format!("{ssl}7f20-7f30 r-xp 00000000 103:02 88 /usr/lib/libglib-2.0.so.0 (deleted)\n"));
        assert_eq!(stale_since(&before, &root), ["sshd.service", "upowerd.service"]);
        assert_eq!(package_file("lib32-glibc-2.42+r3-1-x86_64.pkg.tar.zst"), Some(("lib32-glibc", "2.42+r3-1")));
    }
}
