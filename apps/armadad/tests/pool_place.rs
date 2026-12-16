//! The account's own daemon, one test of it (`olo_armada_core::account_own_daemon`): its
//! state in the account's default folder, however that is written. It asks the account's
//! Token Pool, gives its agents temporary folders in the account's `~/tmp`, and puts Olo's
//! skills where each agent's harness reads them (ARMADA-HOST-1 A). A daemon whose state
//! folder is elsewhere (a test's, a lint's, a live run's) does none of it: no pool asked, not
//! at its start, not for a status, not at an agent's start, and every pool request answered
//! in words; no skill written at a start, and a person's Install Skills refused in words. An
//! agent it starts that the pool is allowed for starts all the same, given none of the
//! pool's settings the daemon has, and its start says so.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use olo_armada_proto::{AgentManifest, AuthLevel, CallerContext, CliKind, EventKind, Request, ResponseData, RpcEnvelope, RpcReply, SkillsStand, UserIdentity};

#[path = "../src/test_dir.rs"]
mod test_dir;

/// A Token Pool's control socket where the account's would be: each connection counted,
/// each line asked kept, a status and a view answered (it serves Claude Code).
struct Pool {
    connected: Arc<AtomicUsize>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Pool {
    fn at(path: &Path) -> Pool {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(path).unwrap();
        let (connected, asked) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (count, keep) = (connected.clone(), asked.clone());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                let mut line = String::new();
                let _ = BufReader::new(&stream).read_line(&mut line);
                let answer = if line.contains("\"view\"") {
                    r#"{"off":false,"clients":[["claude",true],["codex",false]],"proxy_port":0}"#
                } else if line.contains("\"status\"") {
                    r#"{"off":false,"accounts":[]}"#
                } else {
                    r#"{"error":"not asked of this pool"}"#
                };
                keep.lock().unwrap().push(line.trim().to_owned());
                let _ = stream.write_all(format!("{answer}\n").as_bytes());
            }
        });
        Pool { connected, asked }
    }
}

struct Daemon {
    child: Child,
    sock: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Daemon {
    /// A daemon of home `home` whose state folder is `state` as written (its socket in it),
    /// with the pool's settings in its own environment, working in the test's folder (the
    /// one its agents work in: what a path not whole would name, the daemon's or theirs).
    fn start(home: &Path, state: &str, runtime: &Path) -> Daemon {
        use std::os::unix::fs::DirBuilderExt as _;
        let sock = Path::new(state).join("armadad.sock");
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(runtime).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
            .arg("daemon")
            .current_dir(home.parent().unwrap())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .env("USER", "olo-test")
            .env("OLO_ARMADA_STATE_DIR", state)
            .env("OLO_ARMADA_SOCK", &sock)
            .env("XDG_RUNTIME_DIR", runtime)
            .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("OLO_POOL_URL", "http://127.0.0.1:9/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let daemon = Daemon { child, sock };
        let by = Instant::now() + Duration::from_secs(30);
        while daemon.ask(Request::DaemonStatus).is_none_or(|r| !r.ok) {
            assert!(Instant::now() < by, "the daemon never answered");
            std::thread::sleep(Duration::from_millis(50));
        }
        daemon
    }

    /// `request` asked on the people's socket, as `oa` asks it.
    fn ask(&self, request: Request) -> Option<RpcReply> {
        let user = UserIdentity { handle: "olo-test".into(), email: String::new(), display_name: "olo-test".into(), auth_level: AuthLevel::LocalPeer { uid: unsafe { libc::getuid() } } };
        olo_armadad::server::unix_rpc(&self.sock, &RpcEnvelope { id: 1, caller: CallerContext { user: Some(user), ..Default::default() }, request }).ok()
    }

    /// Whether Claude Code's requests go through the pool, as the Providers tab is told.
    fn claude_pooled(&self) -> bool {
        let Some(ResponseData::Providers(list)) = self.ask(Request::ProviderList).and_then(|r| r.data) else { panic!("no providers") };
        list.iter().find(|p| p.cli == CliKind::Claude).expect("Claude Code is listed").use_token_pool
    }
}

/// The account's Claude Code and Codex where the daemon finds them, in home `home`: stand-ins
/// saying what each was given, in `NAME.env` in `out`.
fn stand_ins(home: &Path, out: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    for name in ["claude", "codex"] {
        let program = home.join(".local/bin").join(name);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        let given = out.join(format!("{name}.env"));
        std::fs::write(&program, format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 1.2.3; exit; fi\nenv > {0}.part; echo end >> {0}.part; mv {0}.part {0}\nexec sleep 600\n", given.display())).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// What the stand-in for `name` was given at the start just asked for (`out`'s), taken.
fn given_at_start(out: &Path, name: &str) -> String {
    let given = out.join(format!("{name}.env"));
    let by = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(env) = std::fs::read_to_string(&given) {
            std::fs::remove_file(&given).unwrap();
            return env;
        }
        assert!(Instant::now() < by, "{name}'s agent never started");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How Olo's skills stand for harness `cli`, as the Providers tab is told.
fn skills_of(list: &[olo_armada_proto::ProviderConfigInfo], cli: CliKind) -> Option<SkillsStand> {
    list.iter().find(|p| p.cli == cli).expect("the harness is listed").skills
}

#[test]
fn only_the_accounts_own_daemon_asks_its_pool_uses_its_tmp_and_writes_its_skills() {
    let scratch = test_dir::TestDir::new("pool-place");
    let d = scratch.to_path_buf();
    let home = d.join("home");
    let pool = Pool::at(&home.join(".local/state/olo/pool-host.sock"));
    stand_ins(&home, &d);

    // A daemon of a state folder of its own: nothing asked of the pool's socket, at its start,
    // for a status, the pool's requests, the providers, or an agent's start.
    let elsewhere = Daemon::start(&home, d.join("state").to_str().unwrap(), &d.join("rt"));
    let status = elsewhere.ask(Request::PoolStatus).expect("the daemon answers");
    assert!(!status.ok && status.error_code.as_deref() == Some("pool_error"), "a pool status from a daemon with none: {status:?}");
    assert!(status.error.as_deref().is_some_and(|e| e.contains("isn’t the account’s own")), "{:?}", status.error);
    for request in [
        Request::PoolAccountSetEnabled { account_id: "a1".into(), enabled: false },
        Request::PoolAccountRemove { account_id: "a1".into() },
        Request::ProviderSetPoolEnabled { cli: CliKind::Claude, enabled: false },
    ] {
        let said = elsewhere.ask(request).expect("the daemon answers");
        assert_eq!((said.ok, said.error_code.as_deref()), (false, Some("pool_error")), "{said:?}");
    }
    assert!(!elsewhere.claude_pooled(), "Claude Code is told it goes through a pool this daemon hasn't");
    // (In a project: every agent is in one.)
    let project = elsewhere.ask(Request::ProjectCreate { name: "t".into(), root_cwd: d.to_string_lossy().into_owned(), make_folder: false }).expect("the daemon answers");
    assert!(project.ok, "{:?}", project.error);
    let b = AgentManifest::minimal("t", "b", CliKind::Claude, d.to_str().unwrap());
    assert!(b.policy.allow_token_pool, "the pool isn't allowed by default");
    let made = elsewhere.ask(Request::AgentUpsert { manifest: b, start_now: true }).expect("the daemon answers");
    assert!(made.ok, "an agent the pool is allowed for was refused: {:?}", made.error);
    let env = given_at_start(&d, "claude");
    for setting in ["ANTHROPIC_BASE_URL=", "HTTPS_PROXY=", "OLO_POOL_URL="] {
        assert!(!env.lines().any(|l| l.starts_with(setting)), "the agent was given the daemon's {setting}…");
    }
    // (Nor a skill written into the home it runs in, at a start or asked: how they stand is
    // said all the same.)
    assert!(!home.join(".claude/skills").exists(), "a daemon not the account's wrote Claude Code's skills at a start");
    let refused = elsewhere.ask(Request::ProviderSkillsInstall { cli: CliKind::Codex }).expect("the daemon answers");
    assert_eq!((refused.ok, refused.error_code.as_deref()), (false, Some("not_the_accounts")), "{refused:?}");
    assert!(!home.join(".agents").exists(), "a daemon not the account's wrote the shared skills folder");
    let Some(ResponseData::Providers(list)) = elsewhere.ask(Request::ProviderList).and_then(|r| r.data) else { panic!("no providers") };
    assert_eq!(skills_of(&list, CliKind::Claude), Some(SkillsStand::NotInstalled));
    let watched = elsewhere.ask(Request::Watch { tree_id: "t".into(), since: Some(0), role_cursor: None, kinds: vec![EventKind::AgentStarted], timeout_secs: 0, limit: 50, ack_seq: None, auto_ack: false, handles: Vec::new(), full: false });
    let Some(ResponseData::Events { events, .. }) = watched.and_then(|r| r.data) else { panic!("no events") };
    assert!(events.iter().any(|e| e.summary.contains("no Token Pool for this daemon")), "its start doesn't say it has no pool: {:?}", events.iter().map(|e| &e.summary).collect::<Vec<_>>());
    assert_eq!((pool.connected.load(Ordering::SeqCst), pool.asked.lock().unwrap().clone()), (0, Vec::<String>::new()), "a daemon not the account's asked the account's pool");
    drop(elsewhere);

    // The account's own daemon, its state folder written by a link to the default one and a
    // trailing slash: the account's pool is its own.
    let accounts = home.join(".local/state/olo-armada");
    std::fs::create_dir_all(&accounts).unwrap();
    std::os::unix::fs::symlink(&accounts, d.join("link")).unwrap();
    let own = Daemon::start(&home, &format!("{}/", d.join("link").display()), &d.join("rt-own"));
    let status = own.ask(Request::PoolStatus).expect("the daemon answers");
    assert!(status.ok, "the account's own daemon didn't ask its pool: {status:?}");
    assert!(own.claude_pooled(), "the account's pool serves Claude Code, and its daemon says it doesn't");
    let asked = pool.asked.lock().unwrap().clone();
    assert!(asked.iter().any(|l| l.contains("\"status\"")) && asked.iter().any(|l| l.contains("\"view\"")), "{asked:?}");

    // A person's Install Skills on a host with no project yet (it needs a host, never a
    // project): the folder Codex, Antigravity and Pi share, said of each.
    let armada = include_str!("../../../.claude/skills/olo-agent-armada/SKILL.md");
    let Some(ResponseData::Trees(projects)) = own.ask(Request::TreeList).and_then(|r| r.data) else { panic!("no projects listed") };
    assert!(projects.is_empty(), "the account's own daemon began with a project: {:?}", projects.iter().map(|p| &p.tree_id).collect::<Vec<_>>());
    let Some(ResponseData::Providers(list)) = own.ask(Request::ProviderSkillsInstall { cli: CliKind::Pi }).and_then(|r| r.data) else { panic!("Install Skills wasn't answered with the providers") };
    assert_eq!([CliKind::Codex, CliKind::Antigravity, CliKind::Pi].map(|cli| skills_of(&list, cli)), [Some(SkillsStand::Current); 3]);
    assert_eq!(std::fs::read_to_string(home.join(".agents/skills/olo-agent-armada/SKILL.md")).ok().as_deref(), Some(armada));

    // Its agents' starts, in a project as every agent is: Olo's skills where each one's
    // harness reads them, Agent Screens' not (they aren't set up here), and a temporary
    // folder in the account's `~/tmp`, its state reached through a link as it is (before the
    // one test, in the state folder's).
    assert!(own.ask(Request::ProjectCreate { name: "t".into(), root_cwd: d.to_string_lossy().into_owned(), make_folder: false }).is_some_and(|r| r.ok), "project t wasn't made");
    let c = AgentManifest::minimal("t", "c", CliKind::Claude, d.to_str().unwrap());
    assert!(own.ask(Request::AgentUpsert { manifest: c, start_now: true }).is_some_and(|r| r.ok));
    let env = given_at_start(&d, "claude");
    assert_eq!(std::fs::read_to_string(home.join(".claude/skills/olo-agent-armada/SKILL.md")).ok().as_deref(), Some(armada), "Claude Code's skill at its start");
    assert!(!home.join(".claude/skills/olo-screens").exists(), "Agent Screens' skill where they aren't set up");
    let tmp = env.lines().find_map(|l| l.strip_prefix("TMPDIR=")).expect("a TMPDIR given");
    assert!(Path::new(tmp).starts_with(home.join("tmp")), "its TMPDIR isn't in the account's ~/tmp: {tmp}");
    // (One given a Claude Code folder of its own: its skills there.)
    let mut e = AgentManifest::minimal("t", "e", CliKind::Claude, d.to_str().unwrap());
    e.env.insert("CLAUDE_CONFIG_DIR".into(), d.join("e-claude").to_string_lossy().into_owned());
    assert!(own.ask(Request::AgentUpsert { manifest: e, start_now: true }).is_some_and(|r| r.ok));
    given_at_start(&d, "claude");
    assert_eq!(std::fs::read_to_string(d.join("e-claude/skills/olo-agent-armada/SKILL.md")).ok().as_deref(), Some(armada), "an agent's own Claude Code folder");
    // (One whose manifest names a HOME: it is started with the daemon's, so its skills are
    // put there, and nothing is made under the HOME it named.)
    std::fs::remove_dir_all(home.join(".claude/skills/olo-agent-armada")).unwrap();
    let mut h = AgentManifest::minimal("t", "h", CliKind::Claude, d.to_str().unwrap());
    h.env.insert("HOME".into(), d.join("h-home").to_string_lossy().into_owned());
    assert!(own.ask(Request::AgentUpsert { manifest: h, start_now: true }).is_some_and(|r| r.ok));
    let env = given_at_start(&d, "claude");
    assert!(env.lines().any(|l| l == format!("HOME={}", home.display())), "h isn't started with the daemon's HOME");
    assert_eq!(std::fs::read_to_string(home.join(".claude/skills/olo-agent-armada/SKILL.md")).ok().as_deref(), Some(armada), "the skill of one whose manifest names a HOME, in the home it reads");
    assert!(!d.join("h-home").exists(), "skills put under a HOME the agent is never given");
    // (One given a Claude Code folder that isn't a whole path, read under its own working
    // folder: nothing is put for it, there or in the daemon's, and its start says so once.)
    let mut r = AgentManifest::minimal("t", "r", CliKind::Claude, d.to_str().unwrap());
    r.env.insert("CLAUDE_CONFIG_DIR".into(), "r-claude".into());
    assert!(own.ask(Request::AgentUpsert { manifest: r, start_now: true }).is_some_and(|r| r.ok));
    given_at_start(&d, "claude");
    assert!(!d.join("r-claude").exists(), "skills put for a CLAUDE_CONFIG_DIR that isn't a whole path");
    let watched = own.ask(Request::Watch { tree_id: "t".into(), since: Some(0), role_cursor: None, kinds: vec![EventKind::DaemonNotice], timeout_secs: 0, limit: 200, ack_seq: None, auto_ack: false, handles: Vec::new(), full: false });
    let Some(ResponseData::Events { events, .. }) = watched.and_then(|r| r.data) else { panic!("no events") };
    let said: Vec<&str> = events.iter().map(|e| e.summary.as_str()).filter(|s| s.starts_with("r starts without Olo’s skills")).collect();
    assert!(said.len() == 1 && said[0].contains("CLAUDE_CONFIG_DIR “r-claude” isn’t a whole path"), "r's start says what was skipped once: {said:?}");
    // (A Codex agent given a home of its own: its skills there as well.)
    let mut x = AgentManifest::minimal("t", "x", CliKind::Codex, d.to_str().unwrap());
    x.env.insert("CODEX_HOME".into(), d.join("x-codex").to_string_lossy().into_owned());
    assert!(own.ask(Request::AgentUpsert { manifest: x, start_now: true }).is_some_and(|r| r.ok));
    given_at_start(&d, "codex");
    assert_eq!(std::fs::read_to_string(d.join("x-codex/skills/olo-agent-armada/SKILL.md")).ok().as_deref(), Some(armada), "a Codex agent's own home");
}
