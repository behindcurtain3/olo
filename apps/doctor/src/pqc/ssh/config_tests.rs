//! Audit the system configuration with private OpenSSH stand-ins.
use super::*;
use crate::pqc::{audit, tests::test_roots};

const HYBRID: &str = "mlkem768x25519-sha256";
const FIRST: &str = "KexAlgorithms mlkem768x25519-sha256\n";
const CLASSICAL: &str = "KexAlgorithms curve25519-sha256\n";

fn fixture() -> tempfile::TempDir {
    let dir = crate::test_dir::new("ssh-site-");
    tests::stand_ins(dir.path());
    dir
}

fn expect(root: &Path, server: bool, protected: bool) {
    let result = audit(&test_roots(root, server, false));
    let (name, id) = if server { ("OpenSSH server", "pqc:openssh-server") } else { ("OpenSSH client", "pqc:openssh-client") };
    assert_eq!(result.os_protected.iter().any(|layer| layer.name == name), protected, "{name}");
    assert_eq!(result.os_upgrades.iter().any(|step| step.id == id), !protected, "{name}");
}

#[test]
fn client_scope_and_quoted_arguments() {
    let dir = fixture();
    let base = dir.path().join("etc/ssh");
    fs::write(base.join("site #1.conf"), format!("KexAlgorithms = \"^{HYBRID},curve25519-sha256\" # first\n")).unwrap();
    for (scope, protected) in [("Host * # everyone", true), ("Host \"*\"", true), ("Match 'all' # everyone", true), ("Host * !lab", false), ("Match host lab", false)] {
        fs::write(base.join("ssh_config"), format!("{scope}\nInclude \"site #1.conf\" # ignored\n")).unwrap();
        expect(dir.path(), false, protected);
    }
}

#[test]
fn server_only_counts_global_lists() {
    let dir = fixture();
    let base = dir.path().join("etc/ssh");
    fs::write(base.join("site.conf"), FIRST).unwrap();
    for (scope, protected) in [("", true), ("Match all\n", false), ("Match User guest\n", false)] {
        for setting in [FIRST, "Include site.conf\n"] {
            fs::write(base.join("sshd_config"), format!("{scope}{setting}")).unwrap();
            expect(dir.path(), true, protected);
        }
    }
}

#[test]
fn only_a_known_hybrid_at_the_front_counts() {
    let dir = fixture();
    let file = dir.path().join("etc/ssh/ssh_config");
    for (first, protected) in [
        ("mlkem-typo", false),
        ("mlkem768x25519-sha256-extra", false),
        ("^^mlkem768x25519-sha256", false),
        ("+mlkem768x25519-sha256", false),
        ("-mlkem768x25519-sha256", false),
        ("curve25519-sha256", false),
        ("^mlkem1024nistp384-sha384", true),
        ("mlkem768nistp256-sha256", true),
    ] {
        fs::write(&file, format!("KexAlgorithms {first},{HYBRID}\n{FIRST}")).unwrap();
        expect(dir.path(), false, protected);
    }
    fs::write(dir.path().join("kex"), format!("{HYBRID}\n")).unwrap();
    fs::write(file, "KexAlgorithms mlkem768nistp256-sha256\n").unwrap();
    expect(dir.path(), false, false);
}

#[test]
fn includes_keep_glob_order_and_resolve_from_the_system_directory() {
    let dir = fixture();
    let base = dir.path().join("etc/ssh");
    fs::write(base.join("ssh_config"), format!("Include missing ssh_config.d/*.conf\n{CLASSICAL}")).unwrap();
    fs::write(base.join("ssh_config.d/.hidden.conf"), CLASSICAL).unwrap();
    fs::write(base.join("ssh_config.d/05-last.conf"), CLASSICAL).unwrap();
    fs::write(base.join("ssh_config.d/020-site.conf"), "Include policy/[ab]?.conf\n").unwrap();
    fs::create_dir(base.join("policy")).unwrap();
    fs::write(base.join("policy/a1.conf"), FIRST).unwrap();
    expect(dir.path(), false, true);
    fs::write(base.join("ssh_config.d/010-first.conf"), CLASSICAL).unwrap();
    expect(dir.path(), false, false);
    fs::write(base.join("ssh_config"), "Include //etc/ssh/policy/*.conf\n").unwrap();
    expect(dir.path(), false, true);
    // Compare complete paths. The dot in policy.d comes before the slash in policy/.
    fs::create_dir(base.join("policy.d")).unwrap();
    fs::write(base.join("policy.d/site.conf"), CLASSICAL).unwrap();
    fs::write(base.join("ssh_config"), "Include policy*/*.conf\n").unwrap();
    expect(dir.path(), false, false);
}

#[test]
fn failed_include_before_a_list_stops_the_search() {
    let dir = fixture();
    let base = dir.path().join("etc/ssh");
    let site = base.join("site.conf");
    fs::write(&site, "Include site.conf\n").unwrap();
    fs::write(base.join("ssh_config"), format!("Include site.conf\n{FIRST}")).unwrap();
    expect(dir.path(), false, false);
    fs::write(&site, "Include ssh_config\n").unwrap();
    expect(dir.path(), false, false);
    fs::write(&site, [0xff]).unwrap();
    expect(dir.path(), false, false);
    fs::write(&site, "Include denied/first\n").unwrap();
    // TempDir needs access even when the assertion fails.
    struct Denied(PathBuf);
    impl Drop for Denied {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
        }
    }
    let denied = Denied(base.join("denied"));
    fs::create_dir(&denied.0).unwrap();
    fs::set_permissions(&denied.0, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&denied.0).is_err() {
        expect(dir.path(), false, false);
    }
    fs::write(base.join("ssh_config"), format!("{FIRST}Include site.conf\n")).unwrap();
    expect(dir.path(), false, true);
}

#[test]
fn repeated_includes_share_one_scan_budget() {
    let dir = fixture();
    let base = dir.path().join("etc/ssh");
    fs::write(base.join("empty"), "").unwrap();
    fs::write(base.join("page"), "#".repeat(65536)).unwrap();
    fs::write(base.join("ssh_config.d/no-match"), "").unwrap();
    fs::write(base.join("sshd_config"), format!("Include empty\n{FIRST}")).unwrap();
    let config = base.join("ssh_config");

    let counts = |server| {
        let mut scan = ConfigScan::default();
        let mut result = PqcAudit::default();
        check_with_config(&test_roots(dir.path(), server, false), &mut result, &mut scan);
        assert!(result.os_protected.is_empty());
        assert_eq!(result.os_upgrades.len(), if server { 2 } else { 1 });
        scan
    };
    // The server can use the last read, but cannot start a new budget.
    fs::write(&config, "Include empty\n".repeat(MAX_FILES - 3)).unwrap();
    expect(dir.path(), true, true);
    fs::write(&config, "Include empty\n".repeat(MAX_FILES - 2)).unwrap();
    assert_eq!(counts(true).files, MAX_FILES);

    fs::write(&config, format!("{}{FIRST}", "Include page\n".repeat(MAX_BYTES / OUTPUT_LIMIT))).unwrap();
    assert_eq!(counts(false).bytes, MAX_BYTES);
    fs::write(&config, format!("{FIRST}{}", "#".repeat(2 * OUTPUT_LIMIT))).unwrap();
    assert_eq!(counts(false).bytes, OUTPUT_LIMIT + 1);

    fs::write(&config, format!("Include {} \n{FIRST}", "absent ".repeat(MAX_INCLUDES + 1))).unwrap();
    assert_eq!(counts(false).includes, MAX_INCLUDES);

    for i in 0..128 {
        fs::write(base.join(format!("ssh_config.d/{i}")), "").unwrap();
    }
    fs::write(&config, format!("{}{FIRST}", "Include ssh_config.d/*.conf\n".repeat(32))).unwrap();
    fs::write(base.join("sshd_config"), format!("Include ssh_config.d/*.conf\n{FIRST}")).unwrap();
    assert_eq!(counts(true).entries, MAX_ENTRIES);
}
