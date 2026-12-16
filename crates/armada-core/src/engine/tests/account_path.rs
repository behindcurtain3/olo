use super::*;
use std::{fs, path::Path};

// Give this test a chosen login shell and the service PATH. The test runner and its other
// threads keep their environment, including any installed tools.
fn service(shell: &str) -> bool {
    if std::env::var_os("OLO_ARMADA_TEST_SHELL").is_some() {
        return true;
    }
    let result = olo_armada_proto::fds::command(std::env::current_exe().unwrap())
        .env("PATH", "/usr/bin:/bin")
        .env("OLO_ARMADA_TEST_SHELL", shell)
        .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success() && out.contains("1 passed"), "{out}{}", String::from_utf8_lossy(&result.stderr));
    false
}

fn program(home: &Path, name: &str, body: &str) -> PathBuf {
    let path = home.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_fake_script(home, name, body)
}

fn run_pi(eng: &Arc<ArmadaEngine>, expected: &Path) {
    assert_eq!(eng.agy_auth.find_cli_binary(CliKind::Pi).as_deref(), Some(expected));
    let mut manifest = AgentManifest::minimal("t", "lead", CliKind::Pi, eng.home_dir.to_string_lossy());
    manifest.policy.allow_token_pool = false;
    let reply = ask(eng, &CallerContext::operator(), Request::AgentUpsert { manifest, start_now: true });
    assert!(reply.ok, "{:?}", reply.error);
    let state = || eng.db.get_agent("t", "lead").unwrap().state;
    until("Pi exited", 15, &|| matches!(state(), AgentState::Exited { .. }));
    assert_eq!(state(), AgentState::Exited { code: 0 });
    assert_eq!(fs::read_to_string(eng.home_dir.join("ran")).unwrap().trim(), expected.to_str().unwrap());
}

const NODE: &str = "#!/bin/sh\nprintf '%s\\n' \"$1\" > \"$HOME/ran\"\n";
const PI: &str = "#!/usr/bin/env node\n";

#[test]
fn pi_and_jobs_can_use_the_interactive_shells_node() {
    if !service("/bin/bash") {
        return;
    }
    let (eng, _dir) = test_engine();
    let home = &eng.home_dir;
    let pi = program(home, ".npm-global/bin/pi", PI);
    program(home, "custom-node/bin/node", NODE);
    fs::write(home.join(".bashrc"), "case $- in *i*) ;; *) return;; esac\necho 'Welcome:/not-a-path: pick a project'\nexport PATH=\"$HOME/custom-node/bin:$PATH\"\n").unwrap();
    run_pi(&eng, &pi);
    let mut agent = eng.db.get_agent("t", "lead").unwrap();
    let path = eng.job_env(&agent).remove("PATH").unwrap();
    assert!(std::env::split_paths(&path).any(|p| p == home.join("custom-node/bin")));
    assert!(!path.contains("not-a-path"));
    agent.manifest.env.insert("PATH".into(), "/chosen".into());
    assert_eq!(eng.job_env(&agent)["PATH"], "/chosen");
}

#[test]
fn brush_finds_both_programs_from_its_interactive_startup() {
    if !Path::new("/usr/local/bin/brush").is_file() {
        return;
    }
    // Check TMPDIR on entry. A system login profile can change it before .bashrc.
    let dir = short_test_dir("br");
    let shell = program(
        &dir,
        "brush",
        r#"#!/bin/sh
printf '%s' "$TMPDIR" > "$HOME/scratch"
exec /usr/local/bin/brush "$@"
"#,
    );
    if !service(shell.to_str().unwrap()) {
        return;
    }
    let (eng, _dir) = test_engine();
    let home = &eng.home_dir;
    let pi = program(home, "custom-node/bin/pi", PI);
    program(home, "custom-node/bin/node", NODE);
    fs::write(
        home.join(".bashrc"),
        r#"
case $- in *i*) ;; *) return;; esac
export PATH="$HOME/custom-node/bin:$PATH"
"#,
    )
    .unwrap();
    run_pi(&eng, &pi);
    assert_eq!(fs::read(home.join("scratch")).unwrap(), std::env::var_os("TMPDIR").unwrap_or_default().as_encoded_bytes());
}

#[test]
fn a_host_can_find_pi_in_a_shim_directory() {
    if !service("/bin/bash") {
        return;
    }
    let (eng, _dir) = test_engine();
    let pi = program(&eng.home_dir, ".local/share/mise/shims/pi", PI);
    assert_eq!(eng.agy_auth.find_cli_binary(CliKind::Pi), Some(pi));
}

#[test]
fn a_linked_pi_uses_the_node_from_its_installation() {
    if !service("/bin/bash") {
        return;
    }
    for target in ["v22/lib/node_modules/pi/cli.js", "v22/bin/pi"] {
        let (eng, _dir) = test_engine();
        let home = &eng.home_dir;
        let target = program(home, target, PI);
        program(home, "v22/bin/node", NODE);
        fs::write(home.join(".bashrc"), "[ -t 0 ] || return\n").unwrap();
        let pi = home.join(".local/bin/pi");
        fs::create_dir_all(pi.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, &pi).unwrap();
        run_pi(&eng, &pi);
    }
}

#[test]
fn a_blocked_profile_does_not_keep_a_child_or_hide_the_login_path() {
    if !service("/bin/bash") {
        return;
    }
    let dir = short_test_dir("pa");
    let pi = program(&dir, "other/pi", PI);
    fs::write(
        dir.join(".bash_profile"),
        r#"
case $- in
    *i*) /bin/sleep 30 & echo "$!" > "$HOME/child"; wait; exit 1 ;;
esac
echo login >> "$HOME/read"
export PATH=".:$HOME/other::relative:$PATH"
"#,
    )
    .unwrap();
    let find = || crate::agy_auth::find_program(&dir, CliKind::Pi);
    assert_eq!(find(), Some(pi.clone()));
    let pid: i32 = fs::read_to_string(dir.join("child")).unwrap().trim().parse().unwrap();
    until("the probe's child exited", 5, &|| !Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(find(), Some(pi));
    let path = crate::account_path::path(&dir, None, None);
    assert!(std::env::split_paths(&path).all(|p| p.is_absolute()));
    assert_eq!(fs::read_to_string(dir.join("read")).unwrap(), "login\n");
}

#[test]
fn providers_distinguish_a_broken_program_from_a_working_copy() {
    let (eng, _dir) = test_engine();
    let pi = program(&eng.home_dir, "custom/pi", "#!/bin/sh\nexit 127\n");
    eng.agy_auth.override_cli(CliKind::Pi, pi);
    let info = eng.program_status_info(CliKind::Pi).unwrap();
    let result = ask(&eng, &person("ana"), Request::AgentProgram(Box::new(olo_armada_proto::programs::Request { target: info.target, action: olo_armada_proto::programs::Action::Read })));
    assert!(result.ok, "{:?}", result.error);
    let row = eng.provider_configs().into_iter().find(|r| r.cli == CliKind::Pi).unwrap();
    assert!(!row.cli_available, "a file alone does not prove that Pi runs");
}
