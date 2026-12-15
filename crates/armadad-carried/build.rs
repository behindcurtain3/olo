//! Olo Agent Armada's daemon for hosts (`apps/armadad`) is carried in the
//! app that puts it there, built here for each kind of host, statically
//! (musl: it runs on any Linux of its machine, whatever is installed
//! there), whatever computer the app itself is built for. As Olo's helper
//! for hosts is (`crates/rex-link-carried`, whose way this follows).
//!
//! Each is one `cargo build` of that package for its target, in a folder
//! of its own under the target folder (shared by every profile: the
//! daemon is the same for a dev build of the app and a release one),
//! linked by the toolchain's own linker; the two are built side by side.
//! `oa`, the same program by its command's name, is built with it for a
//! release to publish (`tools/release.sh`); a host has it as a link.
//!
//! The daemon's C (TLS's ciphers, SQLite) is compiled for the host's
//! machine by zig (`zig cc`, through a wrapper written here for each
//! target), and its terminal library is one built for that target
//! (`vendor/ghostty-vt/lib/*-linux-musl`, `tools/build-ghostty-vt.sh`).
//! Without zig the app sets a host up with its own build or the release's.
//! A failed build for either target stops the app's build.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../../tools/carried.rs"]
mod carried;

/// The daemon's word of what it takes across an update, read by the daemon itself in the
/// build it hands over to: the same reading, of the daemon built here.
#[allow(dead_code)]
#[path = "../armada-proto/src/handover.rs"]
mod handover;

/// The hosts the daemon is built for: the target, and the name its build
/// is carried under (`src/lib.rs`).
const HOSTS: [(&str, &str); 2] = [("x86_64-unknown-linux-musl", "x86_64"), ("aarch64-unknown-linux-musl", "aarch64")];

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap().to_owned();
    // (The daemon's own code and that of every crate of this tree it is
    // made of, and the terminal library it links.)
    for changed in [
        "apps/armadad/src",
        "apps/armadad/Cargo.toml",
        "crates/armada-core/src",
        "crates/armada-core/Cargo.toml",
        "crates/armada-proto/src",
        "crates/armada-proto/Cargo.toml",
        // (Texts compiled into it from outside those folders: the skills it gives a host's
        // agents and the pin kinds. Unlisted, a skill's change left the daemons built with
        // the text before it.)
        ".claude/skills/olo-agent-armada/SKILL.md",
        "apps/screen/SKILL.md",
        "crates/armada-proto/kinds",
        "crates/armada-pty/src",
        "crates/armada-pty/Cargo.toml",
        "crates/agent-screen/src",
        "crates/agent-screen/Cargo.toml",
        "crates/crash/src",
        "crates/crash/Cargo.toml",
        "crates/pqc/src",
        "crates/pqc/Cargo.toml",
        "crates/sync/src",
        "crates/sync/Cargo.toml",
        "crates/rex-vt/src",
        "crates/rex-vt/build.rs",
        "crates/rex-vt/Cargo.toml",
        "crates/ssh-sign/src",
        "crates/ssh-sign/Cargo.toml",
        "vendor/ghostty-vt/include",
        "vendor/ghostty-vt/lib/x86_64-linux-musl/libghostty-vt.a",
        "vendor/ghostty-vt/lib/aarch64-linux-musl/libghostty-vt.a",
        "Cargo.lock",
        "rust-toolchain.toml",
    ] {
        println!("cargo:rerun-if-changed={}", root.join(changed).display());
    }
    println!("cargo:rerun-if-env-changed=OLO_ARMADAD_SKIP");
    println!("cargo:rerun-if-env-changed=OLO_RELEASE_TAG");
    println!("cargo:rerun-if-env-changed=OLO_RELEASE_VERSION");
    println!("cargo:rerun-if-env-changed=OLO_RELEASE_REPO");
    // (OUT_DIR is under TARGET/PROFILE/build, however cargo lays that
    // folder out: the daemon's own folder is beside the profiles'.)
    let profile = out.ancestors().find(|dir| dir.file_name().is_some_and(|name| name == "build")).and_then(Path::parent).unwrap_or(&out);
    let target = profile.parent().unwrap_or(profile).join("armadad");
    // (`OLO_ARMADAD_SKIP`: built without the daemons, for a build that
    // only checks the app.)
    let skip = std::env::var_os("OLO_ARMADAD_SKIP").is_some();
    let zig = !skip && Command::new("zig").arg("version").output().is_ok_and(|o| o.status.success());
    if !zig && !skip {
        println!("cargo:warning=zig isn't installed (`dnf install zig`): Olo Agent Armada is built without its daemon for hosts, and sets a host up with this computer's own");
    }
    // (Both at once, each in a folder of its own: one waits on nothing
    // of the other's.)
    let builds = std::thread::scope(|scope| {
        let (root, target) = (&root, &target);
        let workers = HOSTS.map(|(triple, _)| scope.spawn(move || if zig { build(root, &target.join(triple), triple) } else { Vec::new() }));
        workers.map(|worker| worker.join().unwrap())
    });
    let mut id = 0xcbf29ce484222325u64;
    for ((triple, name), bytes) in HOSTS.iter().zip(builds) {
        let daemon = target.join(triple).join(triple).join("release/olo-armadad");
        // (Built without its word, stripped of it or its section gone at the link, a host's
        // daemon updated to this one would never be handed the people's socket, and one
        // updated from it, if the word were read elsewhere, would be handed it by mistake:
        // no app carries one.)
        if !bytes.is_empty() && !std::fs::File::open(&daemon).is_ok_and(|file| handover::takes_peoples_socket(&file)) {
            panic!("the daemon built for {name} hosts ({}) doesn't say it takes the people's socket: its section {} isn't in it whole", daemon.display(), handover::SECTION);
        }
        for byte in &bytes {
            id = (id ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
        }
        let carried = out.join(format!("olo-armadad-{name}"));
        carried::publish(&carried, "OLO_ARMADAD", name, &bytes);
    }
    // The build's name: the same for the same daemons.
    println!("cargo:rustc-env=OLO_ARMADAD_ID={id:016x}");
}

/// zig as the C compiler and the archiver for the host's machine: cc's
/// own `--target=` is dropped (zig doesn't take the target as Rust names
/// it), and zig's checks for undefined behaviour are left out (their
/// handlers aren't linked: `__ubsan_handle_*` undefined otherwise).
///
/// They are kept in `dir`, the folder of the build they are for, and not in this
/// script's own: the script is run once for a build and once for a check (`cargo
/// clippy`), each with a folder of its own, and the compiler's path is part of what
/// cargo makes the C again for. Named by this script's folder, the C and everything
/// over it were built again each time a check followed a build or a build a check, and
/// what one run carried was not what the other left on disk.
fn wrappers(dir: &Path, triple: &str) -> std::io::Result<(PathBuf, PathBuf)> {
    use std::os::unix::fs::PermissionsExt;
    let zig_target = triple.replace("-unknown", "");
    let (cc, ar) = (dir.join(format!("zcc-{zig_target}")), dir.join(format!("zar-{zig_target}")));
    let script = format!("#!/bin/sh\nfor a in \"$@\"; do shift; case \"$a\" in --target=*) ;; *) set -- \"$@\" \"$a\";; esac; done\nexec zig cc -target {zig_target} -fno-sanitize=undefined \"$@\"\n");
    std::fs::create_dir_all(dir)?;
    for (file, text) in [(&cc, script.as_str()), (&ar, "#!/bin/sh\nexec zig ar \"$@\"\n")] {
        // (Left alone where it is there: another run of this script may be using it.)
        if std::fs::read_to_string(file).is_ok_and(|there| there == text) {
            continue;
        }
        let new = file.with_extension(format!("{}.new", std::process::id()));
        std::fs::write(&new, text)?;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&new, file)?;
    }
    Ok((cc, ar))
}

fn build(root: &Path, target: &Path, triple: &str) -> Vec<u8> {
    let mut cargo = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cargo.current_dir(root).args(["build", "--release", "--locked", "-p", "olo-armadad", "--bin", "olo-armadad", "--bin", "oa", "--target", triple, "--target-dir"]).arg(target);
    // (What this build was told is not for that one: its flags, its
    // target folder, the profile it is built in.)
    for (name, _) in std::env::vars() {
        if name == "RUSTFLAGS"
            || name == "CARGO_TARGET_DIR"
            || name == "CC"
            || name == "CFLAGS"
            || name == "AR"
            || name == "CARGO_BUILD_TARGET"
            // (Nor what `cargo clippy` runs the compiler through: under it this was
            // another build of the same sources.)
            || name == "RUSTC_WORKSPACE_WRAPPER"
            || name == "CLIPPY_ARGS"
            || name == "CLIPPY_CONF_DIR"
            || name.starts_with("CARGO_PROFILE_")
            || name.starts_with("CARGO_CFG_")
            || name.starts_with("CARGO_FEATURE_")
        {
            cargo.env_remove(name);
        }
    }
    // (No path of this computer goes to a host, or into a release, in it:
    // the folders its sources are read from are named as anybody's would
    // be, which also makes the same daemon of the same sources wherever
    // they are checked out.)
    let mut flags = vec!["-Clinker=rust-lld".to_owned(), format!("--remap-path-prefix={}=/olo", root.display())];
    for (var, named) in [("HOME", "/home"), ("CARGO_HOME", "/cargo"), ("RUSTUP_HOME", "/rustup")] {
        if let Some(dir) = std::env::var_os(var).filter(|dir| !dir.is_empty()) {
            flags.push(format!("--remap-path-prefix={}={named}", Path::new(&dir).display()));
        }
    }
    let (cc, ar) = wrappers(target, triple).unwrap_or_else(|e| panic!("couldn't prepare Zig for olo-armadad on {triple}: {e}"));
    let under = triple.replace('-', "_");
    cargo
        // (And no path of this computer in what the C compiler writes.)
        .env(format!("CC_{under}"), cc)
        .env(format!("AR_{under}"), ar)
        .env(format!("CFLAGS_{under}"), format!("-ffile-prefix-map={}=/olo", root.display()))
        // (This workspace unifies features across all its packages: the
        // daemon takes only its own.)
        .env("CARGO_RESOLVER_FEATURE_UNIFICATION", "selected")
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\x1f"))
        // (With no debug info, its symbol table kept: a crash report on a
        // host names each frame's function, as a release's programs' do
        // (tools/release.sh). The line tables would be 80 MB more a file
        // to send to a host, the symbols are 6.5 to 8.4 (2026-12-10). It
        // unwinds, as this computer's own does: what watches the agents
        // outlives a panic in one look at them.)
        .env("CARGO_PROFILE_RELEASE_DEBUG", "0")
        .env("CARGO_PROFILE_RELEASE_STRIP", "debuginfo");
    carried::build(&mut cargo, "olo-armadad", triple, &target.join(triple).join("release/olo-armadad"))
}
