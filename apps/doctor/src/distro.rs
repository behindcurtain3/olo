//! The system Olo Doctor runs on: Fedora, Arch Linux and the systems
//! made from it (CachyOS, EndeavourOS, Manjaro), or Debian and the
//! systems made from it (Ubuntu, Linux Mint). Each fix Doctor offers
//! on Fedora it offers on Arch too, made with Arch's own tools and
//! packages (2026-12-11: "we need to maintain feature parity with the
//! original"): the checks name packages by Fedora's names, and
//! [`package`] gives a package's name here.

use std::path::Path;

/// Which system's tools and packages a fix is made with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum System {
    Fedora,
    /// Arch Linux, or a system made from it.
    Arch,
    /// Debian, or a system made from it. Its packages come through
    /// PackageKit (apt's backend), as Fedora's do; the fixes that need
    /// more of its own tools (its start-up images, the kernel's command
    /// line, its PAM stacks, repositories) aren't made there yet:
    /// `checks::made_on`.
    Debian,
    /// Another: what only a system's own tools can do isn't offered.
    Other,
}

/// The system under `fs` ("/"; a test's folder), by `/etc/os-release`'s
/// ID and ID_LIKE.
pub fn of(fs: &Path) -> System {
    if olo_xdg::apps::is_fedora(fs) {
        System::Fedora
    } else if olo_xdg::apps::is_arch(fs) {
        System::Arch
    } else if olo_xdg::apps::is_debian(fs) {
        System::Debian
    } else {
        System::Other
    }
}

/// The running kernel's package on Arch ("linux-zen"), which Arch's
/// kernels write beside their modules (`pkgbase`): its headers are
/// `{pkgbase}-headers`, its start-up image `/boot/initramfs-{pkgbase}.img`.
pub fn kernel_package(fs: &Path) -> Option<String> {
    let release = std::fs::read_to_string(fs.join("proc/sys/kernel/osrelease")).ok()?;
    let name = std::fs::read_to_string(fs.join("usr/lib/modules").join(release.trim()).join("pkgbase")).ok()?;
    Some(name.trim().to_owned()).filter(|n| !n.is_empty())
}

/// The package Fedora names `fedora`, as it's named on the system under
/// `fs`; None where it has none (or needs none: SELinux's tools where
/// there's no SELinux).
pub fn package(fs: &Path, fedora: &str) -> Option<String> {
    match of(fs) {
        System::Arch => {}
        System::Debian => return debian_package(fs, fedora),
        System::Fedora | System::Other => return Some(fedora.to_owned()),
    }
    let same = |name: &str| Some(name.to_owned());
    match fedora {
        // The kernel's headers, for the kernel running.
        "kernel-devel-matched" | "kernel-devel" => kernel_package(fs).map(|k| format!("{k}-headers")),
        // NVIDIA's open modules: CachyOS builds them for each of its own
        // kernels (`linux-cachyos-nvidia-open`, made with the kernel and
        // updated with it); for any other, DKMS builds them (its headers
        // installed beside it: `packages`).
        "akmod-nvidia" => match kernel_package(fs) {
            Some(k) if k.starts_with("linux-cachyos") => Some(format!("{k}-nvidia-open")),
            _ => same("nvidia-open-dkms"),
        },
        // Plymouth's two-step plugin comes with Plymouth itself.
        "plymouth-plugin-two-step" => same("plymouth"),
        "policycoreutils-python-utils" => None,
        "kernel" | "kernel-core" => kernel_package(fs),
        "alsa-sof-firmware" => same("sof-firmware"),
        "google-noto-sans-cjk-vf-fonts" => same("noto-fonts-cjk"),
        "NetworkManager" => same("networkmanager"),
        // Fedora's own packages, with no counterpart to install.
        "kernel-modules" | "kernel-modules-core" | "kernel-modules-extra" | "linux-firmware-whence" | "PackageKit" => None,
        other => same(other),
    }
}

/// The package Fedora names `fedora`, by Debian's name (13 "trixie");
/// None where Debian has none, or needs none. (Those only in Debian's
/// non-free components, NVIDIA's and Intel's full media driver, name
/// what's there once those are enabled.)
fn debian_package(fs: &Path, fedora: &str) -> Option<String> {
    let same = |name: &str| Some(name.to_owned());
    match fedora {
        // The kernel's headers, for the kernel running.
        "kernel-devel-matched" | "kernel-devel" => {
            let release = std::fs::read_to_string(fs.join("proc/sys/kernel/osrelease")).ok()?;
            Some(format!("linux-headers-{}", release.trim()))
        }
        "kernel" | "kernel-core" => same("linux-image-amd64"),
        // (Debian 13's: NVIDIA's libraries and its DKMS module,
        // nvidia-kernel-dkms, as akmod-nvidia brings Fedora's; non-free.
        // Its open module's package came after it.)
        "akmod-nvidia" => same("nvidia-driver"),
        "intel-media-driver" => same("intel-media-va-driver-non-free"),
        "alsa-sof-firmware" => same("firmware-sof-signed"),
        "plymouth-plugin-two-step" => same("plymouth-themes"),
        "google-noto-sans-cjk-vf-fonts" => same("fonts-noto-cjk"),
        "NetworkManager" => same("network-manager"),
        "PackageKit" => same("packagekit"),
        "polkit" => same("polkitd"),
        "libwayland-server" => same("libwayland-server0"),
        "libwayland-client" => same("libwayland-client0"),
        "mesa-dri-drivers" => same("libgl1-mesa-dri"),
        "mesa-libEGL" => same("libegl-mesa0"),
        "mesa-libgbm" => same("libgbm1"),
        "vulkan-loader" => same("libvulkan1"),
        // No SELinux on Debian by default; Fedora's own packages, with
        // no counterpart to install.
        "policycoreutils-python-utils" | "kernel-modules" | "kernel-modules-core" | "kernel-modules-extra" | "linux-firmware-whence" => None,
        other => same(other),
    }
}

/// `names` (Fedora's) as they're named under `fs`, with what each needs
/// beside it there (NVIDIA's modules, the kernel's headers to build
/// with); those with none left out.
pub fn packages(fs: &Path, names: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let Some(here) = package(fs, name) else { continue };
        // (A module DKMS builds needs the running kernel's headers: a
        // -dkms package's, and Debian's nvidia-driver, which has one.)
        if (here.ends_with("-dkms") || here == "nvidia-driver")
            && let Some(headers) = package(fs, "kernel-devel-matched")
            && !out.contains(&headers)
        {
            out.push(headers);
        }
        if !out.contains(&here) {
            out.push(here);
        }
    }
    out
}

/// The steps that give Debian's own sources the `components` they lack
/// (`non-free`, `non-free-firmware`: NVIDIA's driver, Intel's full media
/// driver), then read the package lists again: each sources file under
/// `fs` with a line or stanza for this release (its VERSION_CODENAME, and
/// its -updates, -security and -backports) that has `main`, written
/// again with the components added, everything else as it was. Not on
/// Ubuntu and the others made from Debian, whose components are named
/// otherwise (restricted, multiverse). None when Debian's sources aren't
/// found (they're the person's to set); no steps when every one has them.
pub fn debian_components(fs: &Path, components: &[&str]) -> Option<Vec<crate::fix::Step>> {
    let release = std::fs::read_to_string(fs.join("etc/os-release")).or_else(|_| std::fs::read_to_string(fs.join("usr/lib/os-release"))).ok()?;
    let value = |key: &str| release.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_owned());
    if value("ID").as_deref() != Some("debian") {
        return None;
    }
    let codename = value("VERSION_CODENAME").filter(|c| !c.is_empty())?;
    let ours = |suite: &str| suite.trim_end_matches('/').split('-').next() == Some(codename.as_str());
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(fs.join("etc/apt/sources.list.d"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "sources" || x == "list"))
        .collect();
    files.sort();
    files.insert(0, fs.join("etc/apt/sources.list"));
    let mut found = false;
    let mut steps = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let deb822 = file.extension().is_some_and(|x| x == "sources");
        let (new, here) = if deb822 { with_components_822(&text, components, &ours) } else { with_components_list(&text, components, &ours) };
        found |= here;
        if new != text {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
            let path = Path::new("/").join(file.strip_prefix(fs).unwrap_or(&file));
            steps.push(crate::fix::Step::WriteFile { path, content: new, mode });
        }
    }
    if !found {
        return None;
    }
    if !steps.is_empty() {
        steps.push(crate::fix::Step::RefreshPackages);
    }
    Some(steps)
}

/// A deb822 sources file (stanzas apart by blank lines) with
/// `components` added to each stanza of Debian's own (`ours`: a suite of
/// this release, and `main`, not turned off with `Enabled: no`); and
/// whether it had one.
fn with_components_822(text: &str, components: &[&str], ours: &dyn Fn(&str) -> bool) -> (String, bool) {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = String::with_capacity(text.len() + 64);
    let mut found = false;
    let mut start = 0;
    while start < lines.len() {
        let end = (start..lines.len()).find(|&i| lines[i].trim().is_empty()).unwrap_or(lines.len());
        let stanza = &lines[start..end];
        let field = |name: &str| {
            stanza.iter().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                (!l.starts_with([' ', '\t', '#']) && k.trim().eq_ignore_ascii_case(name)).then(|| v.trim().to_owned())
            })
        };
        let enabled = field("Enabled").is_none_or(|v| !v.eq_ignore_ascii_case("no"));
        let suites = field("Suites").unwrap_or_default();
        let has = field("Components").unwrap_or_default();
        let debian = enabled && suites.split_whitespace().any(ours) && has.split_whitespace().any(|c| c == "main");
        found |= debian;
        for l in stanza {
            match l.split_once(':') {
                Some((k, v)) if debian && !l.starts_with([' ', '\t', '#']) && k.trim().eq_ignore_ascii_case("Components") => {
                    let mut all: Vec<&str> = v.split_whitespace().collect();
                    all.extend(components.iter().filter(|c| !v.split_whitespace().any(|h| h == **c)));
                    out.push_str(&format!("{k}: {}{}", all.join(" "), if l.ends_with('\n') { "\n" } else { "" }));
                }
                _ => out.push_str(l),
            }
        }
        // (The blank lines between, as they were.)
        let next = (end..lines.len()).find(|&i| !lines[i].trim().is_empty()).unwrap_or(lines.len());
        lines[end..next].iter().for_each(|l| out.push_str(l));
        start = next;
    }
    (out, found)
}

/// A one-line sources file (`deb [options] URI SUITE COMPONENT…`) with
/// `components` added to each line of Debian's own; and whether it had
/// one.
fn with_components_list(text: &str, components: &[&str], ours: &dyn Fn(&str) -> bool) -> (String, bool) {
    let mut found = false;
    let out: Vec<String> = text
        .split_inclusive('\n')
        .map(|l| {
            let body = l.trim_end_matches('\n');
            let (code, comment) = body.split_once('#').map_or((body, None), |(c, rest)| (c, Some(rest)));
            let mut words: Vec<&str> = code.split_whitespace().collect();
            if !matches!(words.first(), Some(&"deb" | &"deb-src")) {
                return l.to_owned();
            }
            // (Options in brackets, one word or several.)
            let mut at = 1;
            if words.get(1).is_some_and(|w| w.starts_with('[')) {
                at = words.iter().position(|w| w.ends_with(']')).map_or(words.len(), |i| i + 1);
            }
            let (Some(suite), comps) = (words.get(at + 1).copied(), words.get(at + 2..).unwrap_or_default().to_vec()) else { return l.to_owned() };
            if !ours(suite) || !comps.contains(&"main") {
                return l.to_owned();
            }
            found = true;
            for c in components {
                if !comps.contains(c) {
                    words.push(c);
                }
            }
            let comment = comment.map(|c| format!(" #{c}")).unwrap_or_default();
            format!("{}{comment}{}", words.join(" "), if l.ends_with('\n') { "\n" } else { "" })
        })
        .collect();
    (out.concat(), found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fix's packages by the names the system it runs on has: Fedora's
    /// as they are, Arch's own (the running kernel's headers, NVIDIA's
    /// DKMS modules with them), none for what Arch doesn't need.
    #[test]
    fn packages_are_named_as_the_system_names_them() {
        let tmp = crate::test_dir::new("olo-doctor-distro-");
        let fs = tmp.path().to_path_buf();
        let w = |p: &str, t: &str| {
            let p = fs.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        w("etc/os-release", "ID=fedora\n");
        assert_eq!(of(&fs), System::Fedora);
        assert_eq!(packages(&fs, &["akmod-nvidia", "kernel-devel-matched"]), ["akmod-nvidia", "kernel-devel-matched"]);
        w("etc/os-release", "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nID=debian\n");
        w("proc/sys/kernel/osrelease", "6.12.122+deb13-amd64\n");
        assert_eq!(of(&fs), System::Debian);
        assert_eq!(packages(&fs, &["kernel-devel-matched", "gcc", "make"]), ["linux-headers-6.12.122+deb13-amd64", "gcc", "make"]);
        assert_eq!(packages(&fs, &["plymouth-plugin-two-step", "policycoreutils-python-utils", "NetworkManager"]), ["plymouth-themes", "network-manager"]);
        // NVIDIA's driver, built by DKMS for this kernel: its headers too.
        assert_eq!(packages(&fs, &["akmod-nvidia"]), ["linux-headers-6.12.122+deb13-amd64", "nvidia-driver"]);
        w("etc/os-release", "ID=ubuntu\nID_LIKE=debian\n");
        assert_eq!(of(&fs), System::Debian);
        w("etc/os-release", "NAME=\"CachyOS Linux\"\nID=cachyos\nID_LIKE=arch\n");
        w("proc/sys/kernel/osrelease", "7.3.6-zen1-1-zen\n");
        w("usr/lib/modules/7.3.6-zen1-1-zen/pkgbase", "linux-zen\n");
        assert_eq!(of(&fs), System::Arch);
        assert_eq!(packages(&fs, &["kernel-devel-matched", "gcc", "make"]), ["linux-zen-headers", "gcc", "make"]);
        assert_eq!(packages(&fs, &["akmod-nvidia"]), ["linux-zen-headers", "nvidia-open-dkms"]);
        assert_eq!(packages(&fs, &["plymouth-plugin-two-step", "policycoreutils-python-utils", "intel-media-driver"]), ["plymouth", "intel-media-driver"]);
        // On CachyOS's own kernel, the modules CachyOS built for it: no
        // DKMS, no headers.
        w("proc/sys/kernel/osrelease", "7.3.8-1-cachyos\n");
        w("usr/lib/modules/7.3.8-1-cachyos/pkgbase", "linux-cachyos-lts\n");
        assert_eq!(packages(&fs, &["akmod-nvidia"]), ["linux-cachyos-lts-nvidia-open"]);
        w("etc/os-release", "ID=debian\n");
        assert_eq!(of(&fs), System::Debian);
        w("etc/os-release", "ID=opensuse-tumbleweed\nID_LIKE=\"opensuse suse\"\n");
        assert_eq!(of(&fs), System::Other);
    }

    /// Debian's own sources get `non-free` added (deb822 and one-line,
    /// the release's suites with `main`), others' are left; Ubuntu's
    /// aren't touched; none needed, no steps.
    #[test]
    fn debian_sources_get_the_components_they_lack() {
        // (Files made 0644, as a system's are, under Debian's umask 002 too:
        // Doctor writes a sources file again with its own mode.)
        // SAFETY: umask only sets the process's file-creation mask.
        unsafe { libc::umask(0o022) };
        use crate::fix::Step;
        let tmp = crate::test_dir::new("olo-doctor-sources-");
        let fs = tmp.path().to_path_buf();
        let w = |p: &str, t: &str| {
            let p = fs.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        w("etc/os-release", "ID=debian\nVERSION_CODENAME=trixie\n");
        w(
            "etc/apt/sources.list.d/debian.sources",
            "Types: deb deb-src\nURIs: mirror+file:///etc/apt/mirrors/debian.list\nSuites: trixie trixie-updates trixie-backports\nComponents: main\nSigned-By: /usr/share/keyrings/debian-archive-keyring.gpg\n\nTypes: deb\nURIs: mirror+file:///etc/apt/mirrors/debian-security.list\nSuites: trixie-security\nComponents: main contrib\n",
        );
        w("etc/apt/sources.list.d/docker.sources", "Types: deb\nURIs: https://download.docker.com/linux/debian\nSuites: trixie\nComponents: stable\n");
        w("etc/apt/sources.list", "# deb cdrom:[Debian]/ trixie main\ndeb [arch=amd64 signed-by=/k.gpg] http://deb.debian.org/debian trixie main # the mirror\ndeb http://example.com/x bookworm main\n");
        let steps = debian_components(&fs, &["non-free", "non-free-firmware"]).expect("Debian's sources found");
        assert_eq!(
            steps,
            [
                Step::WriteFile {
                    path: "/etc/apt/sources.list".into(),
                    content: "# deb cdrom:[Debian]/ trixie main\ndeb [arch=amd64 signed-by=/k.gpg] http://deb.debian.org/debian trixie main non-free non-free-firmware # the mirror\ndeb http://example.com/x bookworm main\n".into(),
                    mode: 0o644,
                },
                Step::WriteFile {
                    path: "/etc/apt/sources.list.d/debian.sources".into(),
                    content: "Types: deb deb-src\nURIs: mirror+file:///etc/apt/mirrors/debian.list\nSuites: trixie trixie-updates trixie-backports\nComponents: main non-free non-free-firmware\nSigned-By: /usr/share/keyrings/debian-archive-keyring.gpg\n\nTypes: deb\nURIs: mirror+file:///etc/apt/mirrors/debian-security.list\nSuites: trixie-security\nComponents: main contrib non-free non-free-firmware\n".into(),
                    mode: 0o644,
                },
                Step::RefreshPackages,
            ]
        );
        // Written so: nothing more to do.
        for s in &steps {
            if let Step::WriteFile { path, content, .. } = s {
                w(path.strip_prefix("/").unwrap().to_str().unwrap(), content);
            }
        }
        assert_eq!(debian_components(&fs, &["non-free"]), Some(vec![]));
        // A stanza turned off isn't Debian's source.
        w("etc/apt/sources.list", "");
        w("etc/apt/sources.list.d/debian.sources", "Enabled: no\nTypes: deb\nURIs: http://deb.debian.org/debian\nSuites: trixie\nComponents: main\n");
        assert_eq!(debian_components(&fs, &["non-free"]), None);
        // Ubuntu's components are its own.
        w("etc/os-release", "ID=ubuntu\nID_LIKE=debian\nVERSION_CODENAME=noble\n");
        assert_eq!(debian_components(&fs, &["non-free"]), None);
    }
}
