//! Doctor owns only the exact OpenSSH files it generates. The scan and
//! privileged apply both check what the installed programs accept.

use super::{OsUpgrade, PqcAudit, ProtectedLayer, SSH_CLIENT_PQC_CONF, SSH_CLIENT_PQC_PATH, SSH_SERVER_PQC_CONF, SSH_SERVER_PQC_PATH, system_openssh_prefers_pq};
use crate::{
    checks::{Fix, Roots, Severity},
    fix::Step,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{
            fs::{OpenOptionsExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const SSH_CHECK_GUARD: Duration = Duration::from_secs(5);
const OUTPUT_LIMIT: usize = 64 * 1024;
const CONFIG_LIMIT: usize = 4096;
const CLIENT: &str = "usr/bin/ssh";
const SERVER: &str = "usr/sbin/sshd";
const SERVICES: [&str; 2] = ["ssh.service", "sshd.service"];

/// Drain both streams without waiting for EOF from a stalled child.
fn drain(stream: &mut UnixStream, bytes: &mut Vec<u8>) -> io::Result<()> {
    let room = OUTPUT_LIMIT + 1 - bytes.len();
    match stream.take(room as u64).read_to_end(bytes) {
        Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
        _ => {}
    }
    if bytes.len() > OUTPUT_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn query(program: &Path, args: &[&str], input: &str) -> io::Result<String> {
    if (cfg!(test) && program.starts_with("/usr")) || !program.is_absolute() || input.len() > CONFIG_LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (mut stdout, out) = UnixStream::pair()?;
    let (mut stderr, err) = UnixStream::pair()?;
    stdout.set_nonblocking(true)?;
    stderr.set_nonblocking(true)?;
    let mut child = Command::new(program).args(args).env_clear().stdin(Stdio::piped()).stdout(OwnedFd::from(out)).stderr(OwnedFd::from(err)).spawn()?;
    let result = (|| {
        // The input fits in a single Linux pipe buffer, even before the
        // child starts reading. Close it so sshd sees the end of the file.
        child.stdin.take().unwrap().write_all(input.as_bytes())?;
        let deadline = Instant::now() + SSH_CHECK_GUARD;
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        loop {
            let status = child.try_wait()?;
            drain(&mut stdout, &mut output)?;
            drain(&mut stderr, &mut errors)?;
            if let Some(status) = status {
                if !status.success() || (!errors.is_empty() && args.first() == Some(&"-Q")) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return String::from_utf8(output).map_err(|_| io::ErrorKind::InvalidData.into());
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

const LISTS: [(&str, &str); 3] = [("KexAlgorithms", "kex"), ("Ciphers", "cipher"), ("MACs", "mac")];

/// Preserve Doctor's order. Never put a name supplied by the process into a file.
fn fitted(root: &Path) -> Option<String> {
    let mut body = String::new();
    for (key, category) in LISTS {
        let answer = query(&root.join(CLIENT), &["-Q", category], "").ok()?;
        let names = answer.strip_suffix('\n')?.split('\n').collect::<Vec<_>>();
        if names.iter().any(|name| name.is_empty() || name.len() > 128 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))) {
            return None;
        }
        let list = SSH_CLIENT_PQC_CONF.lines().find_map(|l| l.strip_prefix(key))?.trim();
        let kept = list.split(',').filter(|name| names.contains(name)).collect::<Vec<_>>().join(",");
        if kept.is_empty() || (category == "kex" && !kept.starts_with("mlkem")) {
            return None;
        }
        body.push_str(&format!("{key} {kept}\n"));
    }
    Some(body)
}

fn template(server: bool) -> &'static str {
    if server { SSH_SERVER_PQC_CONF } else { SSH_CLIENT_PQC_CONF }
}

fn location(root: &Path, server: bool) -> PathBuf {
    root.join(if server { SSH_SERVER_PQC_PATH } else { SSH_CLIENT_PQC_PATH }.trim_start_matches('/'))
}

fn header(server: bool) -> &'static str {
    template(server).split_once("KexAlgorithms ").unwrap().0
}

// Even a single name removed from a list may be a local policy decision.
// Only the two historical files and the exact current output belong to Doctor.
fn original(server: bool, text: &str) -> bool {
    text == template(server) || text == legacy(server)
}

const LEGACY_CLIENT: &str = "\
# Managed by Olo Doctor: CNSA 2.0 / Post-Quantum OpenSSH client preferences.
# Prefers FIPS 203 ML-KEM hybrid key exchange and 256-bit ciphers, with
# Curve25519 fallback only for older servers that do not support ML-KEM yet.
KexAlgorithms mlkem768x25519-sha256,mlkem1024nistp384-sha384,mlkem768nistp256-sha256,sntrup761x25519-sha512,curve25519-sha256,curve25519-sha256@libssh.org
Ciphers chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes256-ctr
MACs hmac-sha2-512-etm@openssh.com,hmac-sha2-256-etm@openssh.com
RequiredRSASize 3072
";
const LEGACY_SERVER: &str = "\
# Managed by Olo Doctor: CNSA 2.0 / Post-Quantum OpenSSH server preferences.
KexAlgorithms mlkem768x25519-sha256,mlkem1024nistp384-sha384,mlkem768nistp256-sha256,sntrup761x25519-sha512,curve25519-sha256,curve25519-sha256@libssh.org
Ciphers chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes256-ctr
MACs hmac-sha2-512-etm@openssh.com,hmac-sha2-256-etm@openssh.com
RequiredRSASize 3072
";

pub(super) fn legacy(server: bool) -> &'static str {
    if server { LEGACY_SERVER } else { LEGACY_CLIENT }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    let file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.mode() & 0o022 != 0 || (!cfg!(test) && meta.uid() != 0) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    file.take(CONFIG_LIMIT as u64 + 1).read_to_string(&mut text)?;
    if text.len() > CONFIG_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(text))
}

fn accepts(root: &Path, candidate: &str) -> bool {
    // Parse only this candidate. Host keys and the system configuration
    // are checked by the privileged helper when the person applies it.
    query(&root.join(SERVER), &["-G", "-f", "/dev/stdin"], candidate).is_ok()
}

/// The key exchange this computer's own OpenSSH configuration sets for
/// everyone. OpenSSH keeps the first `KexAlgorithms` it reads, so a file
/// read ahead of Doctor's (`020-…` sorts before `05-…`) decides, and
/// Doctor's would change nothing (Inferno, 2026-12-13: a site's drop-in led
/// with ML-KEM and Doctor went on offering its own). Read as OpenSSH reads
/// it: each `Include` in place, its matches in order; what a `Match` block
/// or a `Host` other than `*` sets isn't everyone's. `None` where nothing
/// sets one, or a file can't be read: then nothing is known and the scan
/// goes on as before.
fn configured(root: &Path, server: bool) -> Option<String> {
    first_kex(root, &root.join(if server { "etc/ssh/sshd_config" } else { "etc/ssh/ssh_config" }), server, 0).ok().flatten()
}

fn first_kex(root: &Path, file: &Path, server: bool, depth: u8) -> Result<Option<String>, ()> {
    let meta = fs::metadata(file).map_err(drop)?;
    if depth > 8 || !meta.is_file() || meta.len() > OUTPUT_LIMIT as u64 {
        return Err(());
    }
    let text = fs::read_to_string(file).map_err(drop)?;
    let mut everyone = true;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let separator = |c: char| c.is_whitespace() || c == '=';
        let (key, rest) = line.split_once(separator).unwrap_or((line, ""));
        let rest = rest.trim_matches(separator);
        match key.to_ascii_lowercase().as_str() {
            "host" if !server => everyone = rest == "*",
            "match" => everyone = rest.eq_ignore_ascii_case("all"),
            "include" if everyone => {
                for pattern in rest.split_whitespace() {
                    for path in included(root, pattern.trim_matches('"'))? {
                        if let Some(list) = first_kex(root, &path, server, depth + 1)? {
                            return Ok(Some(list));
                        }
                    }
                }
            }
            "kexalgorithms" if everyone => return Ok(Some(rest.trim_matches('"').to_owned())),
            _ => {}
        }
    }
    Ok(None)
}

/// The files an `Include` names, in OpenSSH's order: a name that isn't
/// absolute is under /etc/ssh, and `*` and `?` are taken in the last part.
fn included(root: &Path, pattern: &str) -> Result<Vec<PathBuf>, ()> {
    let path = pattern.strip_prefix('/').map_or_else(|| root.join("etc/ssh").join(pattern), |p| root.join(p));
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return Err(()) };
    if !name.contains(['*', '?']) {
        return Ok(if path.exists() { vec![path] } else { Vec::new() });
    }
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(()),
    };
    let mut found = entries.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| wildcard(name.as_bytes(), n.as_bytes()))).collect::<Vec<_>>();
    found.sort();
    Ok(found)
}

fn wildcard(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.split_first(), name.split_first()) {
        (None, None) => true,
        (Some((b'*', rest)), _) => wildcard(rest, name) || (!name.is_empty() && wildcard(pattern, &name[1..])),
        (Some((b'?', rest)), Some((_, left))) => wildcard(rest, left),
        (Some((p, rest)), Some((n, left))) => p == n && wildcard(rest, left),
        _ => false,
    }
}

pub(super) const ADMIN: &str = "Doctor needs administrator rights to read /etc/ssh/sshd_config.d. It can’t tell whether its file is there. Ask an administrator to check the folder.";
const UNKNOWN: &str = "Doctor couldn’t verify ML-KEM support. Check the OpenSSH settings manually.";
const EDITED: &str = "Doctor left the file unchanged because it contains local edits.";
const PREFER: &str = "Prefer ML-KEM for SSH connections.";
pub(super) const REPAIR: &str = "Replace the old settings with algorithms this computer supports.";
const REMOVE: &str = "Remove the old settings so OpenSSH uses the system policy.";
const CHECK: &str = "Check the OpenSSH settings again before applying this change.";
const REJECTED: &str = "OpenSSH rejected the settings. Doctor restored the previous configuration.";
const RESTORE_FAILED: &str = "Doctor couldn’t restore the OpenSSH settings. Check the file before restarting SSH.";

pub(super) fn check(roots: &Roots, out: &mut PqcAudit) {
    let root = &roots.fs;
    if cfg!(test) && root == Path::new("/") {
        return;
    }
    let supported = std::cell::OnceCell::new();
    for server in [false, true] {
        let path = location(root, server);
        if !path.parent().unwrap().is_dir() {
            continue;
        }
        if server && !SERVICES.into_iter().chain(["ssh.socket", "sshd.socket"]).any(|unit| (roots.units)(unit).is_ok_and(|u| u.active || u.enabled)) {
            continue;
        }
        let name = if server { "OpenSSH server" } else { "OpenSSH client" };
        let kind = if server { "server" } else { "client" };
        let mut manual = |why: &str| out.ssh_manual.push(super::SshReview { id: format!("pqc:openssh-{kind}-review"), name: name.into(), detail: why.into() });
        let before = match read(&path) {
            Ok(contents) => contents,
            Err(e) => {
                manual(if server && e.kind() == io::ErrorKind::PermissionDenied && fs::read_dir(path.parent().unwrap()).is_err() { ADMIN } else { CHECK });
                continue;
            }
        };
        let Some(body) = supported.get_or_init(|| fitted(root)) else {
            manual(UNKNOWN);
            continue;
        };
        let candidate = format!("{}{body}", header(server));
        if before.as_deref().is_some_and(|s| s != candidate && !original(server, s)) {
            manual(EDITED);
            continue;
        }
        if server && !accepts(root, &candidate) {
            manual(UNKNOWN);
            continue;
        }
        let policy = system_openssh_prefers_pq(roots, server);
        if before.as_ref() == Some(&candidate) || (before.is_none() && policy) {
            out.os_protected.push(ProtectedLayer { name: name.into(), detail: "OpenSSH prefers ML-KEM.".into() });
            continue;
        }
        // `^` puts its names ahead of the defaults; `+` and `-` lead with nothing.
        if before.is_none() && configured(root, server).is_some_and(|list| list.trim_start_matches('^').starts_with("mlkem")) {
            out.os_protected.push(ProtectedLayer { name: name.into(), detail: "This computer’s own OpenSSH settings already prefer ML-KEM.".into() });
            continue;
        }
        let (suffix, severity, detail, label) = match before.as_deref() {
            None => ("", Severity::Advice, PREFER, "Apply"),
            Some(old) => {
                let suffix = if old == legacy(server) { "-strict" } else { "-unsupported" };
                if policy { (suffix, Severity::Problem, REMOVE, "Remove") } else { (suffix, Severity::Problem, REPAIR, "Update") }
            }
        };
        let after = (!policy).then_some(candidate);
        out.os_upgrades.push(OsUpgrade {
            id: format!("pqc:openssh-{kind}{suffix}"),
            severity,
            title: name.into(),
            summary: detail.into(),
            detail: detail.into(),
            fix: Fix { label: label.into(), root: true, steps: vec![Step::OpenSsh { server, before, after }] },
        });
    }
}

pub(crate) fn validate_server(root: &Path) -> Result<(), String> {
    query(&root.join(SERVER), &["-t"], "").map(|_| ()).map_err(|_| REJECTED.to_string())
}

const RECOVERED: &str = "SSH failed to restart. Doctor restored the previous settings and started the server again.";
const STOPPED: &str = "The SSH server is stopped. Doctor restored the previous settings but couldn’t start the server. Ask an administrator to start it.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Service {
    Active,
    TryRestart,
    Start,
}

fn systemd(name: &str, action: Service) -> bool {
    let active = || olo_system::systemd::running(name);
    match action {
        Service::Active => active(),
        Service::TryRestart => olo_system::systemd::try_restart(name).is_ok() && active(),
        Service::Start => olo_system::systemd::start_afresh(name, Duration::from_secs(10)).is_ok() && active(),
    }
}

// Remember the exact unit that was running. A failed restart can leave
// it inactive, so a second TryRestartUnit would do nothing.
fn restart(service: &mut impl FnMut(&'static str, Service) -> bool) -> Result<(), &'static str> {
    for name in SERVICES {
        if service(name, Service::Active) {
            return if service(name, Service::TryRestart) { Ok(()) } else { Err(name) };
        }
    }
    Ok(())
}

pub(crate) fn apply(server: bool, before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    if cfg!(test) {
        return Err(CHECK.into());
    }
    change(Path::new("/"), server, before, after, systemd)
}

fn change(root: &Path, server: bool, before: Option<&str>, after: Option<&str>, mut service: impl FnMut(&'static str, Service) -> bool) -> Result<(), String> {
    let path = location(root, server);
    let dir = path.parent().unwrap();
    let candidate = format!("{}{}", header(server), fitted(root).ok_or(CHECK)?);
    if before == after || before.is_some_and(|s| s != candidate && !original(server, s)) || after.is_some_and(|s| s != candidate) || (server && !accepts(root, &candidate)) {
        return Err(CHECK.into());
    }
    // Only one Doctor change in this folder can be in flight. Check the
    // exact file the person saw while holding the lock through validation.
    use std::os::unix::fs::MetadataExt;
    let io_err = |e: io::Error| e.to_string();
    for parent in [root.join("etc"), root.join("etc/ssh"), dir.to_owned()] {
        let meta = fs::symlink_metadata(parent).map_err(io_err)?;
        if !meta.is_dir() || meta.mode() & 0o022 != 0 || (!cfg!(test) && meta.uid() != 0) {
            return Err(CHECK.into());
        }
    }
    let folder = File::open(dir).map_err(io_err)?;
    folder.try_lock().map_err(|_| CHECK)?;
    if read(&path).map_err(io_err)?.as_deref() != before {
        return Err(CHECK.into());
    }
    // A private hard link keeps the old inode, permissions and label for
    // rollback. Neither the backup nor the stage matches an Include *.conf.
    let backup = tempfile::Builder::new().prefix(".olo-").tempdir_in(dir).map_err(io_err)?;
    let old = backup.path().join("old");
    if before.is_some() {
        fs::hard_link(&path, &old).map_err(io_err)?;
    }
    if let Some(text) = after {
        let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(io_err)?;
        staged.write_all(text.as_bytes()).map_err(io_err)?;
        if let Some(label) = crate::fix::selinux_label(&path) {
            crate::fix::set_selinux_label(staged.path(), &label);
        }
        staged.as_file().set_permissions(fs::Permissions::from_mode(0o644)).map_err(io_err)?;
        staged.persist(&path).map_err(|e| e.error.to_string())?;
    } else {
        fs::remove_file(&path).map_err(io_err)?;
    }
    if !server {
        return Ok(());
    }
    let failed_unit = match validate_server(root) {
        Err(_) => None,
        Ok(()) => match restart(&mut service) {
            Ok(()) => return Ok(()),
            Err(unit) => Some(unit),
        },
    };
    let restored = if before.is_some() { fs::rename(old, &path) } else { fs::remove_file(&path) };
    if restored.is_err() {
        let _ = backup.keep();
        return Err(RESTORE_FAILED.into());
    }
    match failed_unit {
        None => Err(REJECTED.into()),
        Some(unit) if service(unit, Service::Start) => Err(RECOVERED.into()),
        Some(_) => Err(STOPPED.into()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::pqc::{audit, tests::test_roots};

    fn program(path: &Path, script: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    pub(crate) fn stand_ins(root: &Path) {
        for server in [false, true] {
            fs::create_dir_all(location(root, server).parent().unwrap()).unwrap();
        }
        for (key, what) in LISTS {
            let list = SSH_CLIENT_PQC_CONF.lines().find_map(|l| l.strip_prefix(key)).unwrap().trim();
            fs::write(root.join(what), list.replace(',', "\n") + "\n").unwrap();
        }
        program(
            &root.join(CLIENT),
            r#"
[ "$1" = -Q ] && [ "$#" = 2 ] && [ -z "${HOME-}" ] || exit 1
cd "${0%/*}/../.."
echo "$2" >> calls
while read -r name; do echo "$name"; done < "$2""#,
        );
        program(
            &root.join(SERVER),
            r#"
cd "${0%/*}/../.."
case "$1" in
-G)
    [ "$2" = -f ] && [ "$3" = /dev/stdin ] || exit 1
    while read -r line; do
        case "$line" in KexAlgorithms*) echo "$line" >> parsed ;; esac
    done
    [ ! -f reject ]
    ;;
-t) echo checked >> validated; [ ! -f invalid ] ;;
*) exit 1 ;;
esac"#,
        );
    }

    fn fixture() -> tempfile::TempDir {
        let dir = crate::test_dir::new("doctor-ssh-");
        stand_ins(dir.path());
        dir
    }

    fn scan(root: &Path, running: bool) -> PqcAudit {
        let mut out = PqcAudit::default();
        check(&test_roots(root, running, false), &mut out);
        out
    }

    #[test]
    fn settings_already_in_force_are_not_offered_again() {
        let dir = fixture();
        let root = dir.path();
        let offered = || scan(root, true).os_upgrades.iter().map(|u| u.id.clone()).collect::<Vec<_>>();
        let site = |server: bool, text: &str| fs::write(location(root, server).with_file_name("020-site.conf"), text).unwrap();
        let pq = "KexAlgorithms mlkem768x25519-sha256,sntrup761x25519-sha512\n";
        fs::write(root.join("etc/ssh/ssh_config"), "Include /etc/ssh/ssh_config.d/*.conf\nHost *\n    SendEnv LANG\n").unwrap();
        fs::write(root.join("etc/ssh/sshd_config"), "Include sshd_config.d/*.conf\nKexAlgorithms curve25519-sha256\n").unwrap();
        assert_eq!(offered(), ["pqc:openssh-client", "pqc:openssh-server"]);

        site(false, &format!("Host *\n  {pq}"));
        site(true, pq);
        let all = scan(root, true);
        assert!(all.os_upgrades.is_empty(), "{:?}", all.os_upgrades);
        assert_eq!(all.os_protected.len(), 2);

        // One host's or one Match block's isn't everyone's, and the first
        // list read wins: a classical one ahead of it decides.
        site(false, &format!("Host example.org\n  {pq}"));
        site(true, &format!("Match User git\n  {pq}"));
        assert_eq!(offered(), ["pqc:openssh-client", "pqc:openssh-server"]);
        site(false, &format!("Host *\n  {pq}"));
        site(true, pq);
        fs::write(location(root, true).with_file_name("010-first.conf"), "KexAlgorithms curve25519-sha256\n").unwrap();
        assert_eq!(offered(), ["pqc:openssh-server"]);
    }

    #[test]
    fn ssh_dropins_name_only_what_this_openssh_has() {
        let dir = fixture();
        let root = dir.path();
        let without = |s: &str| s.replace("mlkem1024nistp384-sha384,mlkem768nistp256-sha256,", "");
        let full = scan(root, true);
        assert_eq!(fs::read_to_string(root.join("calls")).unwrap(), "kex\ncipher\nmac\n");
        for server in [false, true] {
            assert!(matches!(&full.os_upgrades[server as usize].fix.steps[..], [Step::OpenSsh { after: Some(text), .. }] if text == template(server)));
        }
        let kex = root.join("kex");
        let names = fs::read_to_string(&kex).unwrap();
        fs::write(kex, names.replace("mlkem1024nistp384-sha384\nmlkem768nistp256-sha256\n", "")).unwrap();
        let roots = test_roots(root, true, false);
        for repair in [false, true] {
            let report = audit(&roots);
            for server in [false, true] {
                let kind = if server { "server" } else { "client" };
                let id = format!("pqc:openssh-{kind}{}", if repair { "-unsupported" } else { "" });
                let item = report.os_upgrades.iter().find(|u| u.id == id).unwrap();
                let [Step::OpenSsh { before, after: Some(text), .. }] = item.fix.steps.as_slice() else { panic!("{id}") };
                assert_eq!(text, &without(template(server)));
                if repair {
                    assert_eq!(item.severity, Severity::Problem);
                    change(root, server, before.as_deref(), Some(text), |_, _| true).unwrap();
                } else {
                    fs::write(location(root, server), template(server)).unwrap();
                }
            }
        }
        let clean = scan(root, true);
        assert!(clean.os_upgrades.is_empty() && clean.ssh_manual.is_empty());
        assert_eq!(clean.os_protected.len(), 2);
        assert_eq!(fs::read_to_string(root.join("validated")).unwrap(), "checked\n");
    }

    #[test]
    fn incomplete_or_unusable_answers_never_offer_or_claim_mlkem() {
        let dir = fixture();
        let root = dir.path();
        let check_none = || {
            let report = scan(root, true);
            assert!(report.os_upgrades.is_empty() && report.os_protected.is_empty());
            assert_eq!(report.ssh_manual.len(), 2);
        };
        for answer in ["", "mlkem768x25519-sha256\nbad name\n", "sntrup761x25519-sha512\necdh-sha2-nistp256\n", "aes128-ctr\n"] {
            fs::write(root.join("kex"), answer).unwrap();
            check_none();
        }
        stand_ins(root);
        fs::write(root.join("mac"), "aes128-ctr\n").unwrap();
        check_none();
        fs::remove_file(root.join(CLIENT)).unwrap();
        fs::write(location(root, false), SSH_CLIENT_PQC_CONF).unwrap();
        check_none();
        for script in ["exit 2", "echo mlkem768x25519-sha256; echo warning >&2", "while :; do echo flooding >&2; done", "while :; do echo flooding; done", "kill -STOP $$"] {
            program(&root.join(CLIENT), script);
            check_none();
        }
    }

    #[test]
    fn a_stopped_server_checks_its_own_candidate_and_restores_the_file_on_failure() {
        let dir = fixture();
        let root = dir.path();
        let path = location(root, true);
        let mut roots = test_roots(root, false, false);
        roots.units = Box::new(|name| Ok(crate::fix::UnitState { active: name == "ssh.socket", ..Default::default() }));
        assert!(audit(&roots).os_upgrades.iter().any(|u| u.id == "pqc:openssh-server"));
        fs::write(&path, LEGACY_SERVER).unwrap();
        let folder = path.parent().unwrap();
        roots.units = Box::new(|name| Ok(crate::fix::UnitState { enabled: name == "sshd.service", ..Default::default() }));
        fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
        let off = scan(root, false);
        let enabled = audit(&roots);
        let restricted = fs::read_dir(folder).is_err();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(off.ssh_manual.is_empty());
        assert!(!off.os_upgrades.iter().any(|u| u.id.contains("server")));
        if restricted {
            assert_eq!(enabled.ssh_manual[0].detail, ADMIN);
            assert!(!enabled.os_upgrades.iter().any(|u| u.id.contains("server")));
        }

        fs::write(root.join("reject"), "").unwrap();
        let no = audit(&roots);
        assert_eq!(no.ssh_manual.len(), 1);
        assert!(!no.os_upgrades.iter().any(|u| u.id.contains("server")));
        assert!(root.join("parsed").exists());
        fs::remove_file(root.join("reject")).unwrap();
        let yes = audit(&roots);
        assert!(yes.os_upgrades.iter().any(|u| u.id == "pqc:openssh-server-strict"));
        fs::write(root.join("invalid"), "").unwrap();
        for (previous, proposed) in [(Some(LEGACY_SERVER), Some(SSH_SERVER_PQC_CONF)), (Some(LEGACY_SERVER), None), (None, Some(SSH_SERVER_PQC_CONF))] {
            if previous.is_none() {
                fs::remove_file(&path).unwrap();
            }
            assert!(change(root, true, previous, proposed, |_, _| panic!("invalid configuration restarted")).is_err());
            assert_eq!(read(&path).unwrap().as_deref(), previous);
        }
        assert_eq!(fs::read_to_string(root.join("validated")).unwrap().lines().count(), 3);
    }

    #[test]
    fn a_failed_restart_starts_only_the_previous_server_after_restoring_its_file() {
        let dir = fixture();
        let root = dir.path();
        let path = location(root, true);
        for (running, recovers) in [(Some("sshd.service"), true), (Some("ssh.service"), false), (None, false)] {
            fs::write(&path, LEGACY_SERVER).unwrap();
            let mut actions = Vec::new();
            let result = change(root, true, Some(LEGACY_SERVER), Some(SSH_SERVER_PQC_CONF), |unit, action| {
                if action == Service::Active {
                    return Some(unit) == running;
                }
                actions.push((unit, action));
                if action == Service::TryRestart {
                    assert_eq!(fs::read_to_string(&path).unwrap(), SSH_SERVER_PQC_CONF);
                    return false;
                }
                assert_eq!(fs::read_to_string(&path).unwrap(), LEGACY_SERVER);
                recovers
            });
            if let Some(unit) = running {
                assert_eq!(actions, [(unit, Service::TryRestart), (unit, Service::Start)]);
                assert_eq!(result.unwrap_err(), if recovers { RECOVERED } else { STOPPED });
                assert_eq!(fs::read_to_string(&path).unwrap(), LEGACY_SERVER);
            } else {
                result.unwrap();
                assert!(actions.is_empty());
                assert_eq!(fs::read_to_string(&path).unwrap(), SSH_SERVER_PQC_CONF);
            }
        }
    }

    #[test]
    fn a_local_edit_before_or_after_the_scan_stays_on_disk() {
        let dir = fixture();
        let root = dir.path();
        let path = location(root, false);
        let shortened = SSH_CLIENT_PQC_CONF.replace(",aes128-ctr", "");
        fs::write(&path, &shortened).unwrap();
        assert!(scan(root, false).os_upgrades.is_empty());
        assert!(change(root, false, Some(&shortened), Some(SSH_CLIENT_PQC_CONF), |_, _| unreachable!()).is_err());
        let local = format!("{SSH_CLIENT_PQC_CONF}Host *\n  ConnectTimeout 20\n");
        fs::write(&path, &local).unwrap();
        let report = scan(root, false);
        assert!(report.os_upgrades.is_empty());
        assert_eq!(report.ssh_manual.len(), 1);
        assert!(change(root, false, Some(SSH_CLIENT_PQC_CONF), None, |_, _| unreachable!()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), local);
        let outside = root.join("outside");
        fs::rename(&path, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(scan(root, false).os_upgrades.is_empty());
        assert_eq!(fs::read_to_string(outside).unwrap(), local);
    }
}
