//! A made-up Arch for tests: installed packages under a root, and a
//! repository of real package files beside them (`file://`, unsigned), for
//! libalpm to update against.

use std::path::Path;

fn write(root: &Path, p: &str, text: &str) {
    let p = root.join(p);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A package's relations to others, from the third field of
/// [`repository`]'s tuples: a bare name is what it replaces, and lines
/// such as `conflicts geocode-glib-2<=3.26.4-5.1` name each relation
/// (`replaces`, `conflicts`, `provides`, `depends`). Each relation is
/// given as `.PKGINFO`'s key and as the list's section.
fn relations(said: &str) -> Vec<(&'static str, &'static str, String)> {
    let mut out = Vec::new();
    for line in said.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (kind, value) = line.split_once(' ').unwrap_or(("replaces", line));
        let (key, section) = match kind {
            "replaces" => ("replaces", "%REPLACES%"),
            "conflicts" => ("conflict", "%CONFLICTS%"),
            "provides" => ("provides", "%PROVIDES%"),
            "depends" => ("depend", "%DEPENDS%"),
            other => panic!("not a relation: {other}"),
        };
        out.push((key, section, value.trim().to_owned()));
    }
    out
}

/// A package file for `name` `version` holding `files` (each a one-line
/// program), in `dir`: its name and size, for the repository's list.
/// What it says of itself must match the list, or libalpm refuses it.
fn package(dir: &Path, name: &str, version: &str, related: &str, files: &[&str]) -> (String, u64) {
    let file = format!("{name}-{version}-x86_64.pkg.tar");
    let mut t = tar::Builder::new(std::fs::File::create(dir.join(&file)).unwrap());
    let mut add = |path: &str, body: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o755);
        h.set_mtime(1_700_000_000);
        h.set_cksum();
        t.append_data(&mut h, path, body).unwrap();
    };
    let info: String = relations(related).iter().map(|(key, _, value)| format!("{key} = {value}\n")).collect();
    add(".PKGINFO", format!("pkgname = {name}\npkgbase = {name}\npkgver = {version}\npkgdesc = {name}\nbuilddate = 1700000000\npackager = Olo\nsize = 100\narch = x86_64\n{info}").as_bytes());
    for f in files {
        add(f, format!("#!/bin/sh\necho {name} {version}\n").as_bytes());
    }
    t.finish().unwrap();
    drop(t);
    let size = std::fs::metadata(dir.join(&file)).unwrap().len();
    (file, size)
}

/// The repository `[core]` at `root/repo`, listing each package
/// (name, version, its relations to others as [`relations`] reads them,
/// its files).
pub fn repository(root: &Path, packages: &[(&str, &str, &str, &[&str])]) {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut list = tar::Builder::new(Vec::new());
    for (name, version, related, files) in packages {
        let (file, size) = package(&repo, name, version, related, files);
        let mut sections = std::collections::BTreeMap::<&str, Vec<String>>::new();
        for (_, section, value) in relations(related) {
            sections.entry(section).or_default().push(value);
        }
        let related: String = sections.iter().map(|(section, values)| format!("{section}\n{}\n\n", values.join("\n"))).collect();
        let desc = format!("%FILENAME%\n{file}\n\n%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%CSIZE%\n{size}\n\n%ISIZE%\n100\n\n%ARCH%\nx86_64\n\n{related}");
        let mut h = tar::Header::new_gnu();
        h.set_size(desc.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        list.append_data(&mut h, format!("{name}-{version}/desc"), desc.as_bytes()).unwrap();
    }
    let db = repo.join("core.db");
    // (Newer than the list written before, as a mirror's would be.)
    let before = std::fs::metadata(&db).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::now());
    std::fs::write(&db, list.into_inner().unwrap()).unwrap();
    let later = before + std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(&db).unwrap().set_modified(later).unwrap();
}

/// An Arch under `root` with `installed` (name, version, its files).
pub fn installed(root: &Path, installed: &[(&str, &str, &[&str])]) {
    write(root, "etc/pacman.conf", &format!("[options]\nArchitecture = x86_64\nSigLevel = Never\n\n[core]\nServer = file://{}/repo\n", root.display()));
    write(root, "var/lib/pacman/local/ALPM_DB_VERSION", "9\n");
    std::fs::create_dir_all(root.join("var/log")).unwrap();
    for (name, version, files) in installed {
        let dir = format!("var/lib/pacman/local/{name}-{version}");
        write(root, &format!("{dir}/desc"), &format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n\n%ARCH%\nx86_64\n\n%SIZE%\n100\n\n%REASON%\n0\n\n"));
        write(root, &format!("{dir}/files"), &format!("%FILES%\n{}\n\n", files.join("\n")));
        for f in *files {
            write(root, f, "old\n");
        }
    }
}

/// What the installed `name` `version` (written by [`installed`]) needs.
pub fn depends(root: &Path, name: &str, version: &str, needs: &[&str]) {
    let desc = root.join(format!("var/lib/pacman/local/{name}-{version}/desc"));
    let mut text = std::fs::read_to_string(&desc).unwrap();
    text.push_str(&format!("%DEPENDS%\n{}\n\n", needs.join("\n")));
    std::fs::write(desc, text).unwrap();
}
