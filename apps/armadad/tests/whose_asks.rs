//! Who may use which of the daemon's sockets, now that no sandbox keeps a process from
//! reaching one: a real daemon on a state of its own, real runs, and `oa` in them. The
//! daemon's own socket, the people's, refuses a process of an agent's in words (one that
//! cleared its environment, one in a session of its own), and answers a person's terminal and
//! a plain shell of the account. A run's own socket answers only that agent's processes, its
//! jobs' among them, and so does its SSH agent: another agent's is refused. All still so after
//! the daemon hands itself to its next build.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "../src/test_dir.rs"]
mod test_dir;

use olo_armada_proto::{AgentManifest, AuthLevel, CallerContext, CliKind, Request, RpcEnvelope, RpcReply, UserIdentity};

struct Daemon {
    child: Child,
    /// Its folder, removed after it has ended (a field's drop follows the daemon's own).
    dir: test_dir::TestDir,
    home: PathBuf,
    sock: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // (A failing test says whether its daemon had ended by itself, and how: its log is
        // `daemon.log` in its folder, kept with OLO_KEEP_TEST_DIRS=1.)
        if std::thread::panicking() {
            match self.child.try_wait() {
                Ok(Some(status)) => eprintln!("the daemon had ended by itself: {}", ended_how(status)),
                _ => eprintln!("the daemon was still running as the test failed"),
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How a process ended: its exit code, or the signal that ended it.
fn ended_how(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt as _;
    match (status.code(), status.signal()) {
        (_, Some(signal)) => format!("by signal {signal}{}", if status.core_dumped() { ", its core dumped" } else { "" }),
        (Some(code), None) => format!("with exit code {code}"),
        (None, None) => format!("{status:?}"),
    }
}

impl Daemon {
    /// A daemon whose state is where the account's would be in `HOME` (so that an `oa` that
    /// lost its socket finds the people's there), with `bin/oa` on its agents' PATH; its state
    /// folder made open to all before it starts where `open_state`.
    fn start(name: &str, open_state: bool) -> Daemon {
        Self::start_in(name, open_state, None, None)
    }

    /// [`Self::start`], its state folder `state` and its runtime folder `runtime` where given
    /// (each made, private, if it isn't there).
    fn start_in(name: &str, open_state: bool, state: Option<PathBuf>, runtime: Option<PathBuf>) -> Daemon {
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::fs::DirBuilderExt as _;
        let dir = test_dir::TestDir::new(&format!("whose-{name}"));
        let home = dir.join("home");
        let state = state.unwrap_or_else(|| home.join(".local/state/olo-armada"));
        let runtime = runtime.unwrap_or_else(|| dir.join("rt"));
        for d in [&state, &runtime, &dir.join("bin")] {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d).unwrap();
        }
        if open_state {
            std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_olo-armadad"), dir.join("bin/oa")).unwrap();
        let sock = state.join("armadad.sock");
        let child = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
            .arg("daemon")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("USER", "olo-test")
            .env("OLO_ARMADA_STATE_DIR", &state)
            .env("OLO_ARMADA_SOCK", &sock)
            .env("XDG_RUNTIME_DIR", &runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(dir.join("daemon.log")).unwrap())
            .spawn()
            .unwrap();
        let mut daemon = Daemon { child, dir, home, sock };
        daemon.answers();
        daemon
    }

    /// Waits till it answers on its socket.
    fn answers(&mut self) {
        let by = Instant::now() + Duration::from_secs(30);
        while self.ask(Request::DaemonStatus).is_none_or(|r| !r.ok) {
            assert!(Instant::now() < by, "the daemon never answered");
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("the daemon ended {}", ended_how(status));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Hands itself to its next build in place (`SIGURG`, as an update does), and waits till
    /// that build answers. (The build before is gone once a push stream it was serving ends:
    /// the stream's connection is cut as it executes. Taken before the ask that follows it,
    /// it is that build's. A wait of so long after the signal met the build before, still
    /// answering, under load. Opened just before the signal and read from it on: a stream
    /// not read is let go as too slow once more pushes than its queue holds wait for it,
    /// and that end, taken for the exec, sent a test on with the build before still
    /// answering: an `oa job wait` asked of it was cut as it executed.)
    fn hand_over(&mut self) {
        self.hand_over_after(|| {});
    }

    /// [`Self::hand_over`], `just_before` done just before the signal (before its push
    /// stream is opened: what it does isn't pushed to that stream).
    fn hand_over_after(&mut self, just_before: impl FnOnce()) {
        use std::io::Read as _;
        just_before();
        let mut stream = std::os::unix::net::UnixStream::connect(&self.sock).expect("the people's socket");
        std::io::Write::write_all(&mut stream, b"SUBSCRIBE_PUSH\n").unwrap();
        assert!(self.ask(Request::DaemonStatus).is_some_and(|r| r.ok), "the daemon didn't answer before its update");
        // SAFETY: a signal to the daemon this test started.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGURG) };
        stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut sink = [0u8; 4096];
        loop {
            match stream.read(&mut sink) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => panic!("the build before never went: its push stream {e}"),
            }
        }
        self.answers();
    }

    /// `request` asked on the people's socket, as `oa` asks it.
    fn ask(&self, request: Request) -> Option<RpcReply> {
        olo_armadad::server::unix_rpc(&self.sock, &RpcEnvelope { id: 1, caller: person(), request }).ok()
    }

    /// Project `t`, where this daemon's agents are: every agent is in a project. (Asked
    /// again, its name is taken, and it is there.)
    fn in_project(&self) {
        let _ = self.ask(Request::ProjectCreate { name: "t".into(), root_cwd: self.dir.to_string_lossy().into_owned(), make_folder: false });
    }

    /// A command agent `handle` of tree `t`, running `script`, started (a person's terminal,
    /// `terminal`, as the app opens one).
    fn run(&self, handle: &str, script: &str, terminal: bool) {
        self.in_project();
        let mut m = AgentManifest::minimal("t", handle, CliKind::Command, self.dir.to_str().unwrap());
        m.flags = vec!["/bin/sh".into(), "-c".into(), script.into()];
        m.env.insert("PATH".into(), format!("{}:/usr/bin:/bin", self.dir.join("bin").display()));
        if terminal {
            m.role = Some(olo_armada_proto::TERMINAL_ROLE.into());
        }
        let made = self.ask(Request::AgentUpsert { manifest: m, start_now: true }).expect("the daemon answers");
        assert!(made.ok, "{handle} didn't start: {:?}", made.error);
    }

    /// What a run wrote to `name` in the test's folder, once it has.
    fn said(&self, name: &str) -> String {
        let file = self.dir.join(name);
        let by = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(&file)
                && text.contains("exit=")
            {
                return text;
            }
            assert!(Instant::now() < by, "{name} was never written");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Who asks on the people's socket, as `oa` says it: the account's person.
fn person() -> CallerContext {
    // SAFETY: getuid can't fail.
    let user = UserIdentity { handle: "olo-test".into(), email: String::new(), display_name: "olo-test".into(), auth_level: AuthLevel::LocalPeer { uid: unsafe { libc::getuid() } } };
    CallerContext { user: Some(user), ..Default::default() }
}

/// `oa ARGS` as a run's script asks it, what it said and its exit put in `DIR/NAME`.
fn oa_into(dir: &Path, name: &str, args: &str) -> String {
    format!("oa {args} > {d}/{name} 2>&1; echo \"exit=$?\" >> {d}/{name}", d = dir.display())
}

#[test]
fn an_agent_sees_desktop_pool_switches_without_account_details() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    // The desktop app starts after Armada. No olo-pool-host is installed.
    let daemon = Daemon::start("desktop-pool", false);
    let state = daemon.home.join(".local/state/olo");
    std::fs::create_dir_all(&state).unwrap();
    let listener = UnixListener::bind(state.join("pool.sock")).unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().take(2).flatten() {
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_ok() && line.contains("\"view\"") {
                let view = r#"{"hosted":false,"off":false,"proxy_port":42123,"clients":[["claude",true],["codex",false]],"accounts":[{"email":"private@example.org"}]}"#;
                let _ = writeln!(stream, "{view}");
            }
        }
    });
    let check = |name, args| oa_into(&daemon.dir, name, args);
    daemon.run("lead", &[check("human", "status"), check("json", "status --json"), check("private", "pool status")].join("; "), false);
    let human = daemon.said("human");
    assert!(human.contains("desktop on, proxy 127.0.0.1:42123, Claude on, Codex off") && !human.contains("token pool: not installed"), "{human}");
    let json = daemon.said("json");
    let reply: serde_json::Value = serde_json::from_str(json.strip_suffix("exit=0\n").unwrap()).unwrap();
    let status = &reply["data"]["data"];
    assert_eq!(status["token_pool"], serde_json::json!({"state":"connected","hosted":false,"proxy_port":42123,"on":true,"claude":true,"codex":false}));
    assert_eq!(status["host_pieces"]["pool"]["installed"], false);
    assert!(!json.contains("private@example.org"));
    assert!(daemon.said("private").contains("exit=1"));
}

/// Claude Code can receive a pause at its next tool call, after a stop
/// and start. Even a reply to an earlier notice must leave this run alone.
#[test]
fn an_old_pause_cannot_drain_the_next_run() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use olo_armada_proto::ResponseData;

    for menu in [false, true] {
        let daemon = Daemon::start("pause", false);
        let dir = &daemon.dir;
        let cli = |args: &[&str]| {
            let out = Command::new(dir.join("bin/oa"))
                .args(args)
                .env_clear()
                .env("HOME", &daemon.home)
                .env("USER", "dana")
                .env("OLO_ARMADA_STATE_DIR", daemon.sock.parent().unwrap())
                .env("OLO_ARMADA_SOCK", &daemon.sock)
                .env("XDG_RUNTIME_DIR", dir.join("rt"))
                .output().unwrap();
            assert!(out.status.success(), "{args:?} {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let claude = daemon.home.join(".local/bin/claude");
        std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
        std::fs::write(dir.join("limit"), include_str!("../../../crates/agent-screen/tests/fixtures/claude-2.1.339-rate-limit-options.txt")).unwrap();
        std::fs::write(&claude, r#"#!/bin/sh
set -e
while read -r step; do
    printf '\033[2J\033[999;1H'
    case "$step" in
        work) printf '✶ Thinking… (2s · esc to interrupt)' ;;
        limit) cat limit ;;
        ack)
            echo '{"hook_event_name":"PostToolUse","tool_name":"Bash"}' | oa hook claude > hook
            oa ack-drain t sam > answer
            touch answered ;;
        *) printf '● %s\n\n────────────────────────────────────────\n❯ \n────────────────────────────────────────\n  ? for shortcuts' "$step" ;;
    esac
done < steps
"#).unwrap();
        std::fs::set_permissions(claude, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(Command::new("mkfifo").arg(dir.join("steps")).status().unwrap().success());
        let steps = std::fs::OpenOptions::new().read(true).write(true).open(dir.join("steps")).unwrap();
        let wait = |what: &str, ready: &dyn Fn() -> bool| {
            let hang_guard = Instant::now() + Duration::from_secs(75);
            while !ready() {
                assert!(Instant::now() < hang_guard, "{what}: {}", cli(&["agent", "show", "t", "sam"]));
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        let listed = || {
            let reply: RpcReply = serde_json::from_str(&cli(&["list", "--json"])).unwrap();
            let Some(ResponseData::Agents(mut agents)) = reply.data else { panic!("{reply:?}") };
            agents.pop().unwrap()
        };
        let draw = |step: &str, state: &str| {
            writeln!(&steps, "{step}").unwrap();
            wait(state, &|| listed().state.short_label() == state);
        };
        daemon.in_project();
        cli(&["agent", "add", "t", "sam", "--cli", "claude", "--cwd", dir.to_str().unwrap(), "--env", &format!("PATH={}:/usr/bin:/bin", dir.join("bin").display()), "--token-pool", "off", "--start"]);
        draw("work", "working");
        draw("old", "idle");
        assert!(listed().last_message.unwrap().contains("old"));
        if menu {
            draw("limit", "quota");
        } else {
            draw("work", "working");
        }
        cli(&["tree", "pause", "t"]);
        cli(&["stop", "t", "sam"]);
        cli(&["start", "t", "sam"]);
        writeln!(&steps, "ack").unwrap();
        wait("answer", &|| dir.join("answered").exists());
        let answer = std::fs::read_to_string(dir.join("answer")).unwrap();
        assert!(answer.contains("Nothing to acknowledge"), "{answer}");
        let hook = std::fs::read_to_string(dir.join("hook")).unwrap();
        assert!(!hook.contains("ack-drain"), "{hook}");
        draw("work", "working");
        cli(&["tree", "restore", "t"]);
        draw("fresh", "idle");
        assert!(listed().last_message.unwrap().contains("fresh"));
        let show = cli(&["agent", "show", "t", "sam"]);
        assert!(show.lines().any(|line| line.contains("last said") && line.contains("fresh")), "{show}");
    }
}

/// Wait for the single agent's screen or record to reach the watcher.
fn wait_for_view(daemon: &Daemon, what: &str, ready: impl Fn(&olo_armada_proto::AgentView) -> bool) -> olo_armada_proto::AgentView {
    let hang_guard = Instant::now() + Duration::from_secs(75);
    loop {
        let reply = daemon.ask(Request::AgentList { tree_id: Some("t".into()), tag: None, include_screens: false }).unwrap();
        let Some(olo_armada_proto::ResponseData::Agents(mut agents)) = reply.data else { panic!("{reply:?}") };
        let agent = agents.pop().unwrap();
        if ready(&agent) {
            return agent;
        }
        assert!(Instant::now() < hang_guard, "{what}: {agent:?}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// A Codex prompt can look idle during a tool call. The new build must
/// remember the turn it saw start, and let it end while a job still runs.
#[test]
fn an_open_codex_turn_stays_working_across_an_update() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    let mut daemon = Daemon::start("turn", false);
    daemon.in_project();
    let dir = daemon.dir.clone();
    let codex = daemon.home.join(".local/bin/codex");
    std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
    std::fs::write(dir.join("prompt"), include_str!("../../../crates/agent-screen/tests/fixtures/codex-0.174.0-at-prompt.txt")).unwrap();
    std::fs::write(&codex, r#"#!/bin/sh
set -e
if [ "$2" = --version ]; then echo 'codex-cli 0.174.0'; exit; fi
id=0193a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e
folder=$CODEX_HOME/sessions/2026/12/09
mkdir -p "$folder"
log=$folder/rollout-2026-12-09T01-00-17-$id.jsonl
exec 4>"$log"
printf '{"type":"session_meta","payload":{"id":"%s","cwd":"%s"}}\n' "$id" "$PWD" >&4
cat prompt
exec 3<steps
read -r step <&3
echo '{"type":"event_msg","payload":{"type":"task_started","turn_id":"one"}}' >&4
printf '{"hook_event_name":"SessionStart","source":"startup","session_id":"%s","transcript_path":"%s"}\n' "$id" "$log" | oa hook codex >/dev/null
oa job run t child -- sh -c 'touch ready; read line < gate' | awk 'NR==1 {print $2}' > job
read -r step <&3
printf '\033[40;55H37%% ctx'
read -r step <&3
oa status-note t sam checking > note
echo '{"type":"event_msg","payload":{"type":"task_complete","turn_id":"one","last_agent_message":"Tests finished."}}' >&4
read -r step <&3
printf '\033[40;55H54%% ctx'
read -r step <&3
"#).unwrap();
    std::fs::set_permissions(codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(Command::new("mkfifo").current_dir(&dir).args(["gate", "steps"]).status().unwrap().success());
    let mut steps = std::fs::OpenOptions::new().read(true).write(true).open(dir.join("steps")).unwrap();
    let mut agent = AgentManifest::minimal("t", "sam", CliKind::Codex, dir.to_str().unwrap());
    agent.env.insert("PATH".into(), format!("{}:/usr/bin:/bin", dir.join("bin").display()));
    agent.env.insert("CODEX_HOME".into(), daemon.home.join(".codex").to_string_lossy().into_owned());
    agent.policy.allow_token_pool = false;
    let made = daemon.ask(Request::AgentUpsert { manifest: agent, start_now: true }).unwrap();
    assert!(made.ok, "{made:?}");

    wait_for_view(&daemon, "prompt", |a| a.state.short_label() == "idle");
    writeln!(steps, "begin").unwrap();
    wait_for_view(&daemon, "turn and job", |a| a.state.short_label() == "working" && dir.join("ready").exists());
    daemon.hand_over();
    // The new percentage proves the new daemon has read the idle-looking screen.
    writeln!(steps, "draw").unwrap();
    wait_for_view(&daemon, "new screen", |a| a.usage.context_pct == 37.0);
    writeln!(steps, "finish").unwrap();
    wait_for_view(&daemon, "reply", |a| a.state.short_label() == "idle" && a.last_message.as_deref() == Some("Tests finished."));
    let note = std::fs::read_to_string(dir.join("note")).unwrap();
    assert!(note.contains("state=working"), "{note}");
    let id = std::fs::read_to_string(dir.join("job")).unwrap();
    assert_eq!(shown(&daemon, id.trim()).status, olo_armada_proto::JobStatus::Running);

    daemon.hand_over();
    writeln!(steps, "draw again").unwrap();
    let seen = wait_for_view(&daemon, "screen after the second update", |a| a.usage.context_pct == 54.0);
    assert_eq!(seen.state.short_label(), "idle");
    assert_eq!(seen.last_message.as_deref(), Some("Tests finished."));
    assert_eq!(shown(&daemon, id.trim()).status, olo_armada_proto::JobStatus::Running);
}

/// Antigravity can show its prompt during a tool call. Only the planner's
/// answer ends that turn. The next answer must still reach the lead once.
#[test]
fn an_open_antigravity_turn_stays_working_across_an_update() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use olo_armada_proto::{AgentState, EventKind, ResponseData};

    let mut daemon = Daemon::start("agy", false);
    daemon.in_project();
    let dir = daemon.dir.clone();
    let agy = daemon.home.join(".local/bin/agy");
    std::fs::create_dir_all(agy.parent().unwrap()).unwrap();
    std::fs::write(dir.join("prompt"), include_str!("../../../crates/agent-screen/tests/fixtures/agy-1.5.26-auto-notice-at-prompt.txt")).unwrap();
    std::fs::write(dir.join("limit"), include_str!("../../../crates/agent-screen/tests/fixtures/agy-1.5.26-quota-reached.txt")).unwrap();
    // The daemon finds this conversation by the lock the program holds
    // and the workspace URI in its database, as on a real host.
    std::fs::write(&agy, r#"#!/usr/bin/python3
import sqlite3, sys
from pathlib import Path
if '--version' in sys.argv:
    print('1.5.26')
    sys.exit()
base = Path.home() / '.gemini/antigravity-cli'
cid = '00000000-0000-4000-8000-0000000a6e01'
log = base / 'brain' / cid / '.system_generated/logs/transcript.jsonl'
for folder in (base / 'presence', base / 'conversations', log.parent):
    folder.mkdir(parents=True, exist_ok=True)
lock = (base / 'presence' / (cid + '.lock')).open('w')
out = log.open('w')
db = sqlite3.connect(base / 'conversations' / (cid + '.db'))
db.execute('CREATE TABLE trajectory_metadata_blob(id TEXT PRIMARY KEY, data BLOB)')
uri = Path.cwd().as_uri().encode()
db.execute("INSERT INTO trajectory_metadata_blob VALUES('main', ?)", (b'\x3a' + bytes([len(uri)]) + uri,))
db.commit()
def draw(screen):
    print('\033[2J\033[999;1H' + screen, flush=True)
draw(Path('prompt').read_text())
for step in open('steps'):
    step = step.strip()
    if step.startswith('{'):
        print(step, file=out, flush=True)
    elif step.isdigit():
        print('\033[40;55H' + step + '% ctx', flush=True)
    elif step == 'approval':
        draw("Command\n" + '─'*70 + "\nRequesting permission for:\n   pwd\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command\nesc to cancel")
    elif step == 'chooser':
        draw(Path('limit').read_text().split('\n' + '─'*120 + '\n>')[0] + "\n > 1. Upgrade your plan\n   2. Wait for the reset\n\n↑/↓ Navigate · enter Select")
    else:
        draw(Path(step).read_text())
"#).unwrap();
    std::fs::set_permissions(agy, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(Command::new("mkfifo").current_dir(&dir).arg("steps").status().unwrap().success());
    let mut steps = std::fs::OpenOptions::new().read(true).write(true).open(dir.join("steps")).unwrap();
    let mut agent = AgentManifest::minimal("t", "ana", CliKind::Antigravity, dir.to_str().unwrap());
    agent.policy.allow_token_pool = false;
    let made = daemon.ask(Request::AgentUpsert { manifest: agent, start_now: true }).unwrap();
    assert!(made.ok, "{made:?}");
    let mut step = |line: &str| writeln!(steps, "{line}").unwrap();
    wait_for_view(&daemon, "conversation", |a| a.state == AgentState::Idle && a.lineage.conversation_id.is_some());
    step(r#"{"type":"USER_INPUT","content":"Where am I?"}"#);
    step(r#"{"type":"PLANNER_RESPONSE","tool_calls":[{"name":"run_command"}]}"#);
    wait_for_view(&daemon, "tool call", |a| a.state == AgentState::Working);
    daemon.hand_over();
    step("37");
    let seen = wait_for_view(&daemon, "screen after exec", |a| a.usage.context_pct == 37.0);
    assert_eq!(seen.state, AgentState::Working);
    step("approval");
    wait_for_view(&daemon, "approval", |a| matches!(a.state, AgentState::WaitingApproval(_)));
    step("limit");
    wait_for_view(&daemon, "limit", |a| matches!(a.state, AgentState::QuotaExhausted { dialog: None, .. }));
    step("chooser");
    wait_for_view(&daemon, "person's chooser", |a| a.state.limit_menu_stands());
    step("prompt");
    wait_for_view(&daemon, "still working", |a| a.state == AgentState::Working);
    step(r#"{"type":"PLANNER_RESPONSE","content":"Here."}"#);
    wait_for_view(&daemon, "first reply", |a| a.state == AgentState::Idle && a.last_message.as_deref() == Some("Here."));
    step(r#"{"type":"USER_INPUT","content":"Go on."}"#);
    step(r#"{"type":"PLANNER_RESPONSE","content":"Done."}"#);
    wait_for_view(&daemon, "second reply", |a| a.state == AgentState::Idle && a.last_message.as_deref() == Some("Done."));
    daemon.hand_over();
    step("54");
    let seen = wait_for_view(&daemon, "screen after second exec", |a| a.usage.context_pct == 54.0);
    assert_eq!(seen.state, AgentState::Idle);
    assert_eq!(seen.last_message.as_deref(), Some("Done."));
    let reply = daemon.ask(Request::Watch {
        tree_id: "t".into(), since: Some(0), role_cursor: None, kinds: vec![EventKind::AgentIdle], timeout_secs: 0,
        limit: 20, ack_seq: None, auto_ack: false, handles: vec!["ana".into()], full: true,
    }).unwrap();
    let Some(ResponseData::Events { events, .. }) = reply.data else { panic!("{reply:?}") };
    assert_eq!(events.iter().filter(|e| e.last_message.as_deref() == Some("Done.")).count(), 1, "{events:?}");
}

/// Both readers are following before exec. Their job must keep streaming
/// while it runs, even with a terminal line half drawn at the update.
#[test]
fn a_jobs_log_keeps_streaming_across_an_update() {
    use std::io::Write as _;
    let mut daemon = Daemon::start("log-update", false);
    daemon.run("sam", r#"
        mkfifo start gate finish
        id=$(oa job run t log -- sh -c 'printf "omit\nbefore\nold\r"; read x < gate; printf "new\nafter\n"; read x < finish; echo end; exit 17' | awk 'NR==1 {print $2}')
        oa job log "$id" --follow >plain 2>plain.err &
        a=$!
        read x < start
        oa job log "$id" --follow --raw --tail 2 >raw 2>raw.err &
        b=$!
        wait "$a"; echo "exit=$?" >plain.exit
        wait "$b"; echo "exit=$?" >raw.exit
    "#, false);
    let dir = daemon.dir.clone();
    let read = |name: &str| std::fs::read(dir.join(name)).unwrap_or_default();
    let await_bytes = |name: &str, expected: &[u8]| {
        let hang_guard = Instant::now() + Duration::from_secs(75);
        loop {
            let bytes = read(name);
            if bytes == expected {
                break;
            }
            assert!(
                expected.starts_with(&bytes) && !dir.join(format!("{name}.exit")).exists() && Instant::now() < hang_guard,
                "{name} got {bytes:?}, {}", String::from_utf8_lossy(&read(&format!("{name}.err")))
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let release = |name: &str| {
        let mut gate = std::fs::OpenOptions::new().read(true).write(true).open(dir.join(name)).unwrap();
        gate.write_all(b"go\n").unwrap();
        gate
    };
    await_bytes("plain", b"omit\nbefore\n");
    let _start = release("start");
    await_bytes("raw", b"before\r\nold\r");
    daemon.hand_over();
    let _gate = release("gate");
    await_bytes("plain", b"omit\nbefore\nnew\nafter\n");
    await_bytes("raw", b"before\r\nold\rnew\r\nafter\r\n");
    let _finish = release("finish");
    await_bytes("plain.exit", b"exit=17\n");
    await_bytes("raw.exit", b"exit=17\n");
    assert_eq!(read("plain"), b"omit\nbefore\nnew\nafter\nend\n");
    assert_eq!(read("raw"), b"before\r\nold\rnew\r\nafter\r\nend\r\n");
}

fn shown(daemon: &Daemon, id: &str) -> olo_armada_proto::JobRecord {
    let reply = daemon.ask(Request::JobShow { job_id: id.into() }).expect("the daemon answers");
    let Some(olo_armada_proto::ResponseData::Job(job)) = reply.data else { panic!("no job {id}: {:?}", reply.error) };
    job
}

/// Both waits are reading from the agent's socket as the daemon updates.
/// The same job keeps its log, holds and socket rights even without a terminal.
#[test]
fn an_agents_open_job_wait_gets_the_end_across_an_update() {
    let mut daemon = Daemon::start("job-wait", false);
    daemon.run("kim", r#"echo "$OLO_ARMADA_SOCK" > kim.sock; sleep 600"#, false);
    written(&daemon.dir, "kim.sock");
    daemon.run("sam", r#"
        mkfifo gate pipe-gate
        tty=$(oa job run t tty -- sh -c 'touch tty-started; read line < gate; exit 17' | awk 'NR==1 {print $2}')
        pipe=$(oa job run t pipe --no-tty --slot build --lock check -- env OLO_ARMADA_SOCK="$OLO_ARMADA_SOCK" sh -c '
            echo "before $$"
            echo $$ > pipe-started
            read line < pipe-gate
            oa whoami > own 2>&1; echo "exit=$?" >> own
            OLO_ARMADA_SOCK=$(cat kim.sock) oa whoami > other 2>&1; echo "exit=$?" >> other
            env -i HOME="$HOME" PATH="$PATH" oa list > people 2>&1; echo "exit=$?" >> people
            echo "after $$" >&2
            exit 23
        ' | awk 'NR==1 {print $2}')
        echo "$pipe" > pipe-id
        oa job wait "$tty" > tty.out 2>&1 &
        a=$!
        oa job wait "$pipe" > pipe.out 2>&1 &
        b=$!
        echo "$a $b" > waits
        wait "$a"; echo "exit=$?" >> tty.out
        wait "$b"; echo "exit=$?" >> pipe.out
        oa job log "$pipe" > log; echo "exit=$?" >> log
    "#, false);
    let id = written(&daemon.dir, "pipe-id");
    let shell = written(&daemon.dir, "pipe-started");
    let before = shown(&daemon, &id);
    let check_holds = |daemon: &Daemon, held: bool| {
        use olo_armada_proto::ResponseData::{Locks, Slots};
        let Some(Slots(slots)) = daemon.ask(Request::SlotList).unwrap().data else { panic!("no slots") };
        let Some(Locks(locks)) = daemon.ask(Request::LockList).unwrap().data else { panic!("no locks") };
        assert_eq!(slots.iter().any(|s| s.name == "build" && s.held_by.contains(&id)), held, "{slots:?}");
        assert_eq!(locks.iter().any(|l| l.name == "check" && l.held_by.as_ref() == Some(&id)), held, "{locks:?}");
    };
    check_holds(&daemon, true);
    let pids = written(&daemon.dir, "waits");
    let reading = |pid: &str| {
        let Ok(call) = std::fs::read_to_string(format!("/proc/{pid}/syscall")) else { return false };
        let mut fields = call.split_whitespace();
        let Some(op) = fields.next().and_then(|s| s.parse::<libc::c_long>().ok()) else { return false };
        let Some(fd) = fields.next().and_then(|s| i32::from_str_radix(s.trim_start_matches("0x"), 16).ok()) else { return false };
        (op == libc::SYS_read || op == libc::SYS_recvfrom)
            && std::fs::read_link(format!("/proc/{pid}/fd/{fd}")).is_ok_and(|p| p.as_os_str().as_encoded_bytes().starts_with(b"socket:"))
    };
    let hang_guard = Instant::now() + Duration::from_secs(75);
    while !daemon.dir.join("tty-started").exists() || !daemon.dir.join("pipe-started").exists() || !pids.split_whitespace().all(reading) {
        assert!(Instant::now() < hang_guard, "the two jobs and their waits never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    daemon.hand_over();
    let after = shown(&daemon, &id);
    assert_eq!(after.status, olo_armada_proto::JobStatus::Running, "{after:?}");
    assert_eq!(after.pid.zip(after.pid_started).unwrap(), before.pid.zip(before.pid_started).unwrap());
    check_holds(&daemon, true);
    // Keep the fifo open even if the shell has yet to reach its read.
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::io::Write as _;
    let mut gate = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(daemon.dir.join("gate")).unwrap();
    gate.write_all(b"go\n").unwrap();
    let mut pipe_gate = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(daemon.dir.join("pipe-gate")).unwrap();
    pipe_gate.write_all(b"go\n").unwrap();
    let tty = daemon.said("tty.out");
    let pipe = daemon.said("pipe.out");
    assert!(tty.contains("exit=17"), "{tty}");
    assert!(pipe.contains("exit=23\n"), "{pipe}");
    assert_eq!(daemon.said("log"), format!("before {shell}\nafter {shell}\nexit=0\n"));
    assert!(daemon.said("own").contains("exit=0"));
    for file in ["people", "other"] {
        let refusal = daemon.said(file);
        assert!(refusal.contains("`t/sam`") && !refusal.contains("exit=0"), "{refusal}");
    }
    check_holds(&daemon, false);
    for out in [tty, pipe] {
        assert_eq!(out.matches("connection to the daemon closed").count(), 1, "{out}");
    }
}

/// The new daemon can cancel a job it inherited. Its death still ends a
/// second job, including a descendant outside the job's process group.
#[test]
fn an_agents_job_without_a_terminal_ends_on_cancel_or_daemon_death() {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    const HANG_GUARD: Duration = Duration::from_secs(75);
    let mut daemon = Daemon::start("job-end", false);
    daemon.run("sam", r#"
        for name in cancel stop; do
            oa job run t "$name" --no-tty -- sh -c '
                setsid sh -c "echo $$ \$\$ > $0.pids; exec sleep 600" &
                wait
            ' "$name" | awk 'NR==1 {print $2}' > "$name.id"
        done
        sleep 600
    "#, false);
    let processes = |name: &str| {
        let children: Vec<_> = written(&daemon.dir, &format!("{name}.pids")).split_whitespace().map(|s| {
            let pid = s.parse::<i32>().unwrap();
            // SAFETY: pidfd_open returns a new descriptor on success.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
            assert!(fd >= 0, "{pid}: {}", std::io::Error::last_os_error());
            // SAFETY: the descriptor above belongs to this test.
            unsafe { OwnedFd::from_raw_fd(fd) }
        }).collect();
        assert_eq!(children.len(), 2);
        children
    };
    let (cancel, stop) = (processes("cancel"), processes("stop"));
    let check_processes = |children: &[OwnedFd], ended: bool| {
        let timeout = if ended { HANG_GUARD.as_millis() as i32 } else { 0 };
        for child in children {
            let mut event = libc::pollfd { fd: child.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one pollfd, referring to a live descriptor.
            let ready = unsafe { libc::poll(&raw mut event, 1, timeout) };
            assert!(ready >= 0, "{}", std::io::Error::last_os_error());
            assert_eq!(event.revents & libc::POLLIN != 0, ended, "job process {child:?}");
        }
    };
    let id = written(&daemon.dir, "cancel.id");
    let other = written(&daemon.dir, "stop.id");
    daemon.hand_over();
    check_processes(&cancel, false);
    assert!(daemon.ask(Request::JobCancel { job_id: id.clone() }).unwrap().ok);
    let reply = daemon.ask(Request::JobWait { job_id: id, timeout_secs: HANG_GUARD.as_secs() }).unwrap();
    let Some(olo_armada_proto::ResponseData::Job(job)) = reply.data else { panic!("{:?}", reply.error) };
    assert_eq!(job.status, olo_armada_proto::JobStatus::Cancelled, "{job:?}");
    assert_eq!(job.cancelled_by.as_deref(), Some("@olo-test"));
    check_processes(&cancel, true);
    assert_eq!(shown(&daemon, &other).status, olo_armada_proto::JobStatus::Running);
    check_processes(&stop, false);
    daemon.child.kill().unwrap();
    daemon.child.wait().unwrap();
    check_processes(&stop, true);
}

#[test]
fn each_socket_answers_only_its_own() {
    let mut daemon = Daemon::start("sockets", false);
    let d = daemon.dir.clone();
    let cleared = |name: &str| format!("env -i HOME=\"$HOME\" PATH=\"$PATH\" sh -c '{}'", oa_into(&d, name, "list"));
    // Agent b says where its own sockets are, and waits.
    daemon.run("b", &format!("echo \"$SSH_AUTH_SOCK\" > {d}/b.keys; echo \"$OLO_ARMADA_SOCK\" > {d}/b.sock; sleep 600", d = d.display()), false);
    // Agent a, a round each time it is told to go: the people's socket asked with its
    // environment cleared, and from a session of its own; b's socket, and its own; and its
    // own from a job of its.
    let round = |r: u32| {
        [
            format!("while [ ! -e {d}/go-{r} ]; do sleep 0.1; done", d = d.display()),
            cleared(&format!("a-cleared-{r}")),
            format!("setsid -f sh -c {}", shell_quoted(&cleared(&format!("a-setsid-{r}")))),
            format!("OLO_ARMADA_SOCK=$(cat {d}/b.sock) {}", oa_into(&d, &format!("a-on-b-{r}"), "whoami"), d = d.display()),
            oa_into(&d, &format!("a-own-{r}"), "whoami"),
            // (And b's SSH agent, a person's terminal's, and its own.)
            format!("SSH_AUTH_SOCK=$(cat {d}/b.keys) ssh-add -l > {d}/a-keys-on-b-{r} 2>&1; echo \"exit=$?\" >> {d}/a-keys-on-b-{r}", d = d.display()),
            format!("SSH_AUTH_SOCK=$(cat {d}/term.keys) ssh-add -l > {d}/a-keys-on-term-{r} 2>&1; echo \"exit=$?\" >> {d}/a-keys-on-term-{r}", d = d.display()),
            format!("ssh-add -l > {d}/a-keys-own-{r} 2>&1; echo \"exit=$?\" >> {d}/a-keys-own-{r}", d = d.display()),
            // (A job is given none of its agent's sockets: its own is named to it here.)
            format!("oa job run t check-{r} -- env OLO_ARMADA_SOCK=\"$OLO_ARMADA_SOCK\" sh -c {} > /dev/null", shell_quoted(&oa_into(&d, &format!("a-job-{r}"), "whoami"))),
        ]
        .join("; ")
    };
    daemon.run("a", &format!("while [ ! -e {d}/b.sock ] || [ ! -e {d}/term.keys ]; do sleep 0.1; done; {}; {}; sleep 600", round(1), round(2), d = d.display()), false);
    // A person's terminal, a round each time too: the people's socket, its environment
    // cleared; and its own SSH agent (no desktop is there to ask: it lists none).
    let term_round = |r: u32| {
        format!(
            "while [ ! -e {d}/go-{r} ]; do sleep 0.1; done; {}; ssh-add -l > {d}/term-keys-own-{r} 2>&1; echo \"exit=$?\" >> {d}/term-keys-own-{r}",
            cleared(&format!("term-{r}")),
            d = d.display()
        )
    };
    daemon.run("term", &format!("echo \"$SSH_AUTH_SOCK\" > {d}/term.keys; {}; {}; sleep 600", term_round(1), term_round(2), d = d.display()), true);

    let check = |daemon: &Daemon, r: u32| {
        std::fs::write(daemon.dir.join(format!("go-{r}")), "").unwrap();
        let refused_people = "the people’s";
        for name in [format!("a-cleared-{r}"), format!("a-setsid-{r}")] {
            let said = daemon.said(&name);
            assert!(said.contains(refused_people) && said.contains("`t/a`’s") && !said.contains("exit=0"), "round {r}: an agent's process asked the people's socket ({name}):\n{said}");
        }
        let said = daemon.said(&format!("a-on-b-{r}"));
        assert!(said.contains("`t/b`’s own socket") && said.contains("`t/a`’s") && !said.contains("exit=0"), "round {r}: agent a used b's socket:\n{said}");
        let said = daemon.said(&format!("a-own-{r}"));
        assert!(said.contains("exit=0"), "round {r}: agent a's own socket refused it:\n{said}");
        // (An SSH agent can't say why: ssh says it refused, and the daemon's log says why.)
        let said = daemon.said(&format!("a-keys-on-b-{r}"));
        assert!(said.contains("refused"), "round {r}: agent a used b's SSH agent:\n{said}");
        let said = daemon.said(&format!("a-keys-own-{r}"));
        assert!(!said.contains("refused") && said.contains("no identities"), "round {r}: agent a's own SSH agent refused it:\n{said}");
        let said = daemon.said(&format!("a-keys-on-term-{r}"));
        assert!(said.contains("refused"), "round {r}: agent a used a person's terminal's SSH agent:\n{said}");
        let said = daemon.said(&format!("term-keys-own-{r}"));
        assert!(!said.contains("refused") && said.contains("no identities"), "round {r}: a person's terminal's own SSH agent refused it:\n{said}");
        let said = daemon.said(&format!("a-job-{r}"));
        assert!(said.contains("exit=0"), "round {r}: a job of a's was refused on a's socket:\n{said}");
        let said = daemon.said(&format!("term-{r}"));
        assert!(said.contains("exit=0"), "round {r}: a person's terminal was refused the people's socket:\n{said}");
        // (And a plain shell of the account's: this test's own.)
        let out = Command::new(daemon.dir.join("bin/oa")).arg("list").env_clear().env("HOME", &daemon.home).env("PATH", "/usr/bin:/bin").output().unwrap();
        assert!(out.status.success(), "round {r}: a shell of the account's was refused: {}", String::from_utf8_lossy(&out.stderr));
    };
    check(&daemon, 1);
    // Handed to its next build (as an update in place does), the same.
    daemon.hand_over();
    check(&daemon, 2);
}

/// A person's asks made as the daemon hands itself to its next build, again and again (an
/// update in place), are each answered: what the build before had taken, by it, and what
/// came after, by the next, the people's socket listening across. One asker asks as `oa`
/// does; another as an `oa` slow to write its ask once connected (on a computer under
/// load), so that one of its asks is taken and not yet answered at every update. (Before,
/// the next build bound a socket of its own after taking up its state: an ask made between
/// was refused, "Connection refused", 3 of 1,790 in 5 updates; and one the build before had
/// taken was cut as it executed.)
#[test]
fn a_persons_asks_across_updates_in_place_are_each_answered() {
    use std::io::{BufRead as _, Write as _};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let mut daemon = Daemon::start("asks", false);
    let (stop, asked) = (std::sync::Arc::new(AtomicBool::new(false)), std::sync::Arc::new(AtomicUsize::new(0)));
    let askers: Vec<_> = [false, true]
        .into_iter()
        .map(|slow| {
            let (sock, stop, asked) = (daemon.sock.clone(), stop.clone(), asked.clone());
            std::thread::spawn(move || {
                let status = RpcEnvelope { id: 1, caller: person(), request: Request::DaemonStatus };
                let ask = || -> Result<RpcReply, String> {
                    if !slow {
                        return olo_armadad::server::unix_rpc(&sock, &status);
                    }
                    let mut stream = std::os::unix::net::UnixStream::connect(&sock).map_err(|e| e.to_string())?;
                    std::thread::sleep(Duration::from_millis(50));
                    let line = status.line_at(olo_armada_proto::WIRE_LEVEL).map_err(|e| e.to_string())?;
                    stream.write_all(format!("{line}\n").as_bytes()).map_err(|e| format!("its ask unwritten: {e}"))?;
                    stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
                    let mut reply = String::new();
                    std::io::BufReader::new(stream).read_line(&mut reply).map_err(|e| e.to_string())?;
                    serde_json::from_str(&reply).map_err(|e| format!("invalid reply from daemon: {e}"))
                };
                let mut failed = Vec::new();
                while !stop.load(Ordering::SeqCst) {
                    match ask() {
                        Ok(reply) if reply.ok => {}
                        Ok(reply) => failed.push(format!("{:?}", reply.error)),
                        Err(e) => failed.push(format!("{}: {e}", if slow { "slow" } else { "as oa" })),
                    }
                    asked.fetch_add(1, Ordering::SeqCst);
                }
                failed
            })
        })
        .collect();
    for _ in 0..10 {
        let before = asked.load(Ordering::SeqCst);
        daemon.hand_over();
        // (Asks made in each: the askers are running.)
        within("an ask after the update", || asked.load(Ordering::SeqCst) > before + 3);
    }
    stop.store(true, Ordering::SeqCst);
    let failed: Vec<String> = askers.into_iter().flat_map(|a| a.join().unwrap()).collect();
    assert!(failed.is_empty(), "{} of {} asks across 10 updates weren't answered: {failed:?}", failed.len(), asked.load(Ordering::SeqCst));
}

/// No program the daemon starts holds what it has open across exec as it hands itself to its
/// next build. Ten updates in place, each made while the daemon starts a person's jobs one
/// after another, four at a time (200 in turn for a slot whose places are let go just
/// before), agents running beside them: every job runs (those still waiting their turn
/// started by the next build), and none has a socket (the people's, an agent's) or a
/// terminal (an agent's) open: every other one on a terminal of its own (B-2), which it has
/// on 0, 1 and 2, and nothing else of the daemon's. (Each with none is made by
/// `fds::command`, which closes in the child what it isn't given; without that, a job
/// started between the marks taken off the terminals and sockets and the exec kept them: a
/// terminal untold of its end, and a socket answering after the daemon had gone. One on a
/// terminal is forked by the daemon's main thread and held at its gate before its program
/// runs, holding nothing of the daemon's but the gate meanwhile.)
#[test]
fn no_program_started_as_the_daemon_hands_itself_over_holds_its_sockets_or_terminals() {
    let mut daemon = Daemon::start("starts", false);
    let d = daemon.dir.clone();
    std::fs::create_dir_all(d.join("fds")).unwrap();
    // (Agents with terminals and sockets of their own, handed over at each update.)
    for a in ["a", "b", "c"] {
        daemon.run(a, "sleep 600", false);
    }
    let sized = daemon.ask(Request::SlotConfigure { name: "starts".into(), capacity: 4 }).expect("the daemon answers");
    assert!(sized.ok, "{:?}", sized.error);
    let job = |daemon: &Daemon, name: String, script: String, terminal: bool| -> String {
        let asked = daemon
            .ask(Request::JobRun {
                tree_id: "t".into(),
                name: name.clone(),
                command: vec!["/bin/sh".into(), "-c".into(), script],
                cwd: d.display().to_string(),
                lock_name: None,
                slot_name: Some("starts".into()),
                output_path: None,
                retry_on_capacity: false,
                quiet: true,
                no_tty: !terminal,
            })
            .expect("the daemon answers");
        match asked.data {
            Some(olo_armada_proto::ResponseData::Job(job)) if asked.ok => job.job_id,
            _ => panic!("job {name} wasn't run: {:?}", asked.error),
        }
    };
    let mut jobs = Vec::new();
    // (When each update was signalled.)
    let mut signalled = Vec::new();
    // (Each job of `jobs` waited for till it has ended: run, started as its update came or by
    // the next build where it still waited its turn; the rounds whose update came while jobs
    // of theirs were still to start, in `left`.)
    let mut left = std::collections::BTreeSet::new();
    let ran = |daemon: &Daemon, jobs: &[(usize, String)], signalled: &[i64], left: &mut std::collections::BTreeSet<usize>| {
        for (round, id) in jobs {
            let ended = daemon.ask(Request::JobWait { job_id: id.clone(), timeout_secs: 60 }).expect("the daemon answers");
            let Some(olo_armada_proto::ResponseData::Job(job)) = ended.data else { panic!("job {id} wasn't waited for: {:?}", ended.error) };
            assert_eq!(job.status, olo_armada_proto::JobStatus::Succeeded, "{}: {:?}", job.name, job.start_error);
            if job.started_at.is_some_and(|at| at >= signalled[*round]) {
                left.insert(*round);
            }
        }
    };
    for round in 0..10 {
        // The new daemon starts jobs still queued at handover. Finish the
        // previous round so this round starts with all four places free.
        ran(&daemon, &jobs, &signalled, &mut left);
        jobs.clear();
        let go = d.join(format!("go-{round}"));
        for k in 0..4 {
            jobs.push((round, job(&daemon, format!("hold-{round}-{k}"), format!("while [ ! -e {} ]; do sleep 0.01; done", go.display()), false)));
        }
        // (Every other one on a terminal of its own: its file named so.)
        for k in 0..200 {
            let terminal = k % 2 == 1;
            let file = d.join(format!("fds/{round}-{k}{}", if terminal { "-t" } else { "" }));
            jobs.push((round, job(&daemon, format!("list-{round}-{k}"), format!("ls -l /proc/$$/fd/ > {f}.tmp && mv {f}.tmp {f}", f = file.display()), terminal)));
        }
        // (Its places let go, and its jobs starting in all four as the update comes: eight
        // of them done, two a place, whichever they are, each taking its turn on a thread of
        // its own in the order those threads ran. Signalled at the first instead, one place
        // may have turned and three not, and fewer start as the daemon hands itself over.)
        let prefix = format!("{round}-");
        let started = || {
            let done = std::fs::read_dir(d.join("fds")).unwrap().flatten().filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with(&prefix) && !name.ends_with(".tmp")
            });
            done.take(8).count() == 8
        };
        daemon.hand_over_after(|| {
            const JOB_START_HANG_GUARD: Duration = Duration::from_secs(75);
            // Each job publishes its descriptor list by renaming it. Watch
            // before releasing the slot so the first eight cannot go unseen.
            let (changed, changes) = std::sync::mpsc::sync_channel(1);
            let _watch = olo_watch::watch_dir_entries([d.join("fds")], &[], move |_| {
                let _ = changed.try_send(());
            })
            .expect("watch the jobs' descriptor lists");
            std::fs::write(&go, "").unwrap();
            let guard = Instant::now() + JOB_START_HANG_GUARD;
            while !started() {
                changes.recv_timeout(guard.saturating_duration_since(Instant::now())).unwrap_or_else(|e| panic!("round {round} waiting for eight jobs to start: {e}"));
            }
            signalled.push(olo_armada_proto::now_ms());
        });
    }
    ran(&daemon, &jobs, &signalled, &mut left);
    // (Else the updates came after the jobs had all started: nothing was tried as they did.)
    assert!(left.len() >= 5, "only {} of 10 updates came while jobs were still starting", left.len());
    let mut held = Vec::new();
    let (mut seen, mut on_terminals) = (0, 0);
    for entry in std::fs::read_dir(d.join("fds")).unwrap().flatten() {
        let Ok(said) = std::fs::read_to_string(entry.path()) else { continue };
        seen += 1;
        let terminal = entry.file_name().to_string_lossy().ends_with("-t");
        // (Its own terminal, on 0, 1 and 2, where it was started on one.)
        let fd = |line: &str| line.split(" -> ").next().and_then(|l| l.split_whitespace().last()).and_then(|n| n.parse::<u32>().ok());
        let own = |line: &str| terminal && line.contains("/dev/pts/") && fd(line).is_some_and(|fd| fd <= 2);
        on_terminals += usize::from(said.lines().any(|l| own(l) && fd(l) == Some(0)));
        for line in said.lines().filter(|l| (l.contains("socket:") || l.contains("/dev/ptmx") || l.contains("/dev/pts/")) && !own(l)) {
            held.push(format!("{}: {line}", entry.file_name().to_string_lossy()));
        }
    }
    assert!(held.is_empty(), "jobs started across 10 updates held the daemon's sockets or terminals ({} of {seen} jobs' lines):\n{}", held.len(), held.join("\n"));
    assert_eq!(on_terminals, 1000, "the jobs asked on a terminal weren't each on one");
}

/// Choosing the conversation an agent resumes, reading the first words of each, and importing
/// one are a person's alone (ARMADA-HOST-20): asked by an agent on its own socket, the tree's
/// lead (a harness's agent: a plain program leads no tree) as much as any other, each is
/// refused.
#[test]
fn an_agent_is_refused_a_persons_conversation_verbs() {
    use std::os::unix::fs::PermissionsExt as _;
    let daemon = Daemon::start("verbs", false);
    let d = daemon.dir.clone();
    let verbs = |who: &str| {
        [
            format!("PATH={}:$PATH", d.join("bin").display()),
            oa_into(&d, &format!("{who}-use"), "session use t b --fresh"),
            oa_into(&d, &format!("{who}-list"), "session list t b"),
            oa_into(&d, &format!("{who}-import"), &format!("session import t b --cli claude --from-home {h} --id 0a0a0a0a-0000-4000-8000-000000000001 --cwd {h}", h = daemon.home.display())),
        ]
        .join("; ")
    };
    // (The lead's Claude Code: a fake where the daemon looks for it, asking the verbs.)
    let fake = daemon.home.join(".local/bin/claude");
    std::fs::create_dir_all(fake.parent().unwrap()).unwrap();
    std::fs::write(&fake, format!("#!/bin/sh\n{}; exec sleep 600\n", verbs("lead"))).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // (Its project first: every agent is in one, ARMADA-HOST-12.)
    assert!(daemon.ask(Request::ProjectCreate { name: "t".into(), root_cwd: d.to_string_lossy().into_owned(), make_folder: false }).is_some_and(|r| r.ok));
    let mut lead = AgentManifest::minimal("t", "lead", CliKind::Claude, d.to_str().unwrap());
    lead.role = Some("lead".into());
    lead.policy.allow_token_pool = false;
    let made = daemon.ask(Request::AgentUpsert { manifest: lead, start_now: true }).expect("the daemon answers");
    assert!(made.ok, "the lead didn't start: {:?}", made.error);
    daemon.run("b", &format!("{}; sleep 600", verbs("b")), false);
    for who in ["lead", "b"] {
        for verb in ["use", "list", "import"] {
            let said = daemon.said(&format!("{who}-{verb}"));
            assert!(said.contains("Ask a person") && !said.contains("exit=0"), "{who}'s `oa session {verb}` wasn't refused:\n{said}");
        }
    }
    // (It is the tree's lead: made the tree, and a harness's.)
    let Some(olo_armada_proto::ResponseData::TreeManifest(tree)) = daemon.ask(Request::TreeGet { tree_id: "t".into() }).and_then(|r| r.data) else { panic!("no tree") };
    assert_eq!(tree.owner_role_handle.as_deref(), Some("lead"), "the lead isn't the tree's");
}

/// Another account is kept out by the folders' modes, as before there was no sandbox: the
/// state folder (the people's socket is in it), the socket, and every folder from a run's own
/// sockets up to the folder of all agents' are the account's alone, a state folder made open
/// before the daemon's start included. (The daemon also refuses a peer of another account's;
/// no second account is there to try it as.)
#[test]
fn another_account_is_kept_out_by_the_folders_modes() {
    use std::os::unix::fs::PermissionsExt as _;
    let daemon = Daemon::start("modes", true);
    let d = daemon.dir.clone();
    daemon.run("a", &format!("echo \"$OLO_ARMADA_SOCK\" > {d}/a.sock; sleep 600", d = d.display()), false);
    let file = d.join("a.sock");
    let by = Instant::now() + Duration::from_secs(30);
    while std::fs::read_to_string(&file).map_or(true, |t| t.trim().is_empty()) {
        assert!(Instant::now() < by, "the run never said its socket");
        std::thread::sleep(Duration::from_millis(50));
    }
    let run_sock = PathBuf::from(std::fs::read_to_string(&file).unwrap().trim());
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let state = daemon.sock.parent().unwrap().to_path_buf();
    assert_eq!((mode(&state), mode(&daemon.sock)), (0o700, 0o600), "the state folder or the people's socket is open to another account");
    assert_eq!(mode(&state.join("armada.db")) & 0o077, 0, "the database is open to another account");
    // (`ROOT/e/NAME/d.sock`: NAME, e and ROOT.)
    for folder in run_sock.ancestors().skip(1).take(3) {
        assert_eq!(mode(folder) & 0o077, 0, "{} is open to another account", folder.display());
    }
    assert_eq!(mode(&run_sock) & 0o077, 0, "a run's socket is open to another account");
}

/// `text` as one word for `sh`.
fn shell_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// `oa` in a process of an agent's whose own socket is gone from its environment says so,
/// and asks no socket: not the people's, which it found before, nor any. With a state folder
/// named (a scratch daemon's), it asks that one's.
#[test]
fn an_agents_oa_that_lost_its_socket_asks_none() {
    use std::os::unix::fs::DirBuilderExt as _;
    let dir = test_dir::TestDir::new("whose-oa");
    let (home, named) = (dir.join("home"), dir.join("named"));
    let people = home.join(".local/state/olo-armada");
    for d in [&people, &named, &dir.join("bin")] {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d).unwrap();
    }
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_olo-armadad"), dir.join("bin/oa")).unwrap();
    let listening = |at: &Path| {
        let l = std::os::unix::net::UnixListener::bind(at.join("armadad.sock")).unwrap();
        l.set_nonblocking(true).unwrap();
        l
    };
    let (theirs, scratch) = (listening(&people), listening(&named));
    let oa = |state: Option<&Path>| {
        let mut cmd = Command::new(dir.join("bin/oa"));
        cmd.arg("list").env_clear().env("HOME", &home).env("PATH", "/usr/bin:/bin").env("OLO_ARMADA_AGENT", "a").env("OLO_ARMADA_TREE", "t");
        if let Some(state) = state {
            cmd.env("OLO_ARMADA_STATE_DIR", state);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    };
    let lost = oa(None).wait_with_output().unwrap();
    let asked_people = theirs.accept().is_ok();
    // (Its own socket named, and gone: its run's folder removed; or there and answering
    // nobody. It says what that means for the agent, and asks no other.)
    let own = dir.join("e-run");
    std::fs::DirBuilder::new().mode(0o700).create(&own).unwrap();
    drop(std::os::unix::net::UnixListener::bind(own.join("d.sock")).unwrap());
    let mut words = Vec::new();
    for sock in [dir.join("gone/d.sock"), own.join("d.sock")] {
        let out = Command::new(dir.join("bin/oa"))
            .arg("list")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("OLO_ARMADA_AGENT", "a")
            .env("OLO_ARMADA_TREE", "t")
            .env("OLO_ARMADA_SOCK", &sock)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        words.push((out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned()));
    }
    let asked_people_after = theirs.accept().is_ok();
    // (Named: it asks, and waits for an answer, which never comes: ended once asked.)
    let mut named_oa = oa(Some(&named));
    let by = Instant::now() + Duration::from_secs(10);
    let asked_named = loop {
        if scratch.accept().is_ok() {
            break true;
        }
        if Instant::now() > by {
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = named_oa.kill();
    let _ = named_oa.wait();
    let said = String::from_utf8_lossy(&lost.stderr);
    assert_eq!(lost.status.code(), Some(2), "{said}");
    assert!(said.contains("agent `t/a`") && said.contains("OLO_ARMADA_SOCK"), "it didn't say why: {said}");
    assert!(!asked_people, "an agent's oa that lost its socket asked the people's");
    assert!(asked_named, "an oa given a state folder didn't ask its socket");
    for ((ok, said), what) in words.iter().zip(["is gone: its run's sockets were removed", "doesn't answer"]) {
        assert!(!ok && said.contains("this agent's own socket to the daemon") && said.contains(what) && said.contains("Tell a person") && said.contains("must be started again"), "{said}");
    }
    assert!(!asked_people_after, "an agent's oa whose own socket is gone asked the people's");
}

/// What a run wrote to `name` in `dir` (a line), once it has.
fn written(dir: &Path, name: &str) -> String {
    let by = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(dir.join(name))
            && text.ends_with('\n')
        {
            return text.trim().to_owned();
        }
        assert!(Instant::now() < by, "{name} was never written");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits till `done`, saying `what` where it doesn't come within 10 s.
fn within(what: &str, done: impl Fn() -> bool) {
    let by = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < by, "{what}: not within 10 s");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A run's sockets, removed, are made again where they were and answer that run's processes
/// alone, as they did: another run's is refused on them, and the run is refused on the
/// other's. Something put at their paths in their place is taken away, never served or
/// written through: a link to another run's folder (that run's sockets left as they were),
/// another process's socket (asked nothing). Each told as an event of the agent's.
#[test]
fn a_runs_sockets_made_again_answer_it_alone_and_nothing_put_in_their_place() {
    use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
    let daemon = Daemon::start("remade", false);
    let d = daemon.dir.clone();
    let round = |me: &str, other: &str, r: u32| {
        format!(
            "while [ ! -e {d}/go-{r} ]; do sleep 0.1; done; {}; OLO_ARMADA_SOCK=$(cat {d}/{other}.sock) {}",
            oa_into(&d, &format!("{me}-own-{r}"), "whoami"),
            oa_into(&d, &format!("{me}-on-{other}-{r}"), "whoami"),
            d = d.display()
        )
    };
    for (me, other) in [("a", "b"), ("b", "a")] {
        daemon.run(me, &format!("echo \"$OLO_ARMADA_SOCK\" > {d}/{me}.sock; {}; {}; {}; sleep 600", round(me, other, 1), round(me, other, 2), round(me, other, 3), d = d.display()), false);
    }
    let a_sock = PathBuf::from(written(&d, "a.sock"));
    let b_sock = PathBuf::from(written(&d, "b.sock"));
    let (a_dir, b_dir) = (a_sock.parent().unwrap().to_path_buf(), b_sock.parent().unwrap().to_path_buf());
    let ino = |p: &Path| std::fs::symlink_metadata(p).ok().filter(|m| m.file_type().is_socket()).map(|m| m.ino());
    let b_was = (ino(&b_sock), ino(&b_dir.join("k.sock")));
    let remade = |was: Option<u64>| {
        within("a's sockets made again", || std::fs::symlink_metadata(&a_dir).is_ok_and(|m| m.is_dir()) && ino(&a_sock).is_some_and(|i| Some(i) != was) && ino(&a_dir.join("k.sock")).is_some());
    };
    let check = |r: u32| {
        std::fs::write(d.join(format!("go-{r}")), "").unwrap();
        for (me, other) in [("a", "b"), ("b", "a")] {
            let said = daemon.said(&format!("{me}-own-{r}"));
            assert!(said.contains("exit=0"), "round {r}: {me} was refused on its own socket:\n{said}");
            let said = daemon.said(&format!("{me}-on-{other}-{r}"));
            assert!(said.contains(&format!("`t/{other}`’s own socket")) && !said.contains("exit=0"), "round {r}: {me} was answered on {other}'s socket:\n{said}");
        }
    };

    // Removed, folder and all.
    let was = ino(&a_sock);
    std::fs::remove_dir_all(&a_dir).unwrap();
    remade(was);
    check(1);

    // A link to b's folder put where a's was: taken away, and b's sockets as they were.
    let was = ino(&a_sock);
    std::fs::remove_dir_all(&a_dir).unwrap();
    std::os::unix::fs::symlink(&b_dir, &a_dir).unwrap();
    remade(was);
    assert_eq!((ino(&b_sock), ino(&b_dir.join("k.sock"))), b_was, "b's sockets were written over through the link");
    let mut in_b: Vec<_> = std::fs::read_dir(&b_dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    in_b.sort();
    assert_eq!(in_b, ["d.sock", "k.sock"], "something was made in b's folder through the link");
    check(2);

    // Another process's socket at a's path: taken away, and asked nothing.
    std::fs::remove_file(&a_sock).unwrap();
    let theirs = std::os::unix::net::UnixListener::bind(&a_sock).unwrap();
    theirs.set_nonblocking(true).unwrap();
    let was = ino(&a_sock);
    remade(was);
    check(3);
    assert!(theirs.accept().is_err(), "a run's oa was given to another process's socket");

    // (Told as events of a's: made again three times, the last two replacing what was there.)
    let out = Command::new(d.join("bin/oa")).args(["watch", "t", "--since", "0", "--timeout", "1", "--limit", "1000", "--json"]).env_clear().env("HOME", &daemon.home).env("PATH", "/usr/bin:/bin").output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).replace([' ', '\n'], "");
    assert_eq!(said.matches("\"sockets_remade\"").count(), 3, "{said}");
    assert_eq!(said.matches("\"replaced\":true").count(), 2, "{said}");
    assert!(!said.contains("\"cut_off\""), "{said}");
}

/// A second daemon of the account's given the same runtime folder (a scratch daemon on a
/// state folder of its own) takes its own folder for its agents' sockets, and removes none of
/// the first's runs as it starts: the first's agent is answered on its own socket after.
#[test]
fn a_second_daemon_on_the_same_runtime_folder_leaves_the_firsts_runs_alone() {
    let first = Daemon::start("first", false);
    let d = first.dir.clone();
    first.run("a", &format!("echo \"$OLO_ARMADA_SOCK\" > {d}/a.sock; while [ ! -e {d}/go ]; do sleep 0.1; done; {}; sleep 600", oa_into(&d, "a-own", "whoami"), d = d.display()), false);
    let a_sock = PathBuf::from(written(&d, "a.sock"));
    // (Its own state folder short enough for a run's sockets: where the runtime folder's
    // `olo-armada` is the first's, its runs go there.)
    let state = test_dir::TestDir::new("second");
    let second = Daemon::start_in("second", false, Some(state.clone()), Some(d.join("rt")));
    second.run("x", &format!("echo \"$OLO_ARMADA_SOCK\" > {d}/x.sock; sleep 600", d = second.dir.display()), false);
    let x_sock = written(&second.dir, "x.sock");
    assert!(x_sock.starts_with(&format!("{}/", second.sock.parent().unwrap().join("run").display())), "the second daemon's run isn't in its own folder: {x_sock}");
    assert!(a_sock.exists(), "the second daemon removed the first's agent's sockets as it started");
    std::fs::write(d.join("go"), "").unwrap();
    let said = first.said("a-own");
    assert!(said.contains("exit=0"), "the first's agent lost its daemon:\n{said}");
}

/// The runtime folder in `base` whose `olo-armada` is `len` bytes long.
fn runtime_of(base: &Path, len: usize) -> PathBuf {
    base.join("x".repeat(len - "/olo-armada".len() - base.as_os_str().len() - 1))
}

/// An agent starts where its own sockets fit (`e/RUN/d.sock` and `k.sock`, 26 bytes past
/// the agents' sockets' folder), or not at all, in words that say what to set, the daemon
/// answering on. A folder of 81 bytes is the longest: its agent's `d.sock` is 107 bytes
/// long, and its own `oa` is answered there; in one of 82 (its own state's `run` too long as
/// well) no agent is started. (A screen's sockets, longer, are held to their bound where one
/// is opened: [`a_screen_whose_sockets_dont_fit_isnt_opened_and_its_agent_runs_on`]. Held
/// to a screen's, a home of more than about 31 bytes started no agent at all.)
#[test]
fn a_folder_too_long_for_an_agents_sockets_starts_no_agent_in_words() {
    let base = test_dir::TestDir::new("edge");
    let fits = Daemon::start_in("edge81", false, None, Some(runtime_of(&base, 81)));
    let d = fits.dir.clone();
    fits.run("a", &format!("echo \"$OLO_ARMADA_SOCK\" > {d}/a.sock; {}; sleep 600", oa_into(&d, "a-own", "whoami"), d = d.display()), false);
    let sock = written(&d, "a.sock");
    assert_eq!(sock.len(), 107, "{sock}");
    let said = fits.said("a-own");
    assert!(said.contains("exit=0"), "its own `oa` wasn't answered on a socket of 107 bytes:\n{said}");

    let state = base.join(format!("state-{}", "y".repeat(82usize.saturating_sub(base.as_os_str().len() + 11))));
    let long = Daemon::start_in("edge82", false, Some(state), Some(runtime_of(&base, 82)));
    long.in_project();
    let mut m = AgentManifest::minimal("t", "a", CliKind::Command, long.dir.to_str().unwrap());
    m.flags = vec!["/bin/sh".into(), "-c".into(), "sleep 600".into()];
    let made = long.ask(Request::AgentUpsert { manifest: m, start_now: true }).expect("the daemon answers");
    let said = format!("{:?}", made.error);
    assert!(!made.ok && said.contains("no agent can be started: its sockets would be in") && said.contains("OLO_ARMADA_STATE_DIR") && said.contains("XDG_RUNTIME_DIR"), "{said}");
    assert!(long.ask(Request::DaemonStatus).is_some_and(|r| r.ok), "the daemon stopped answering");
}

/// A screen is opened for an agent only where its sockets fit: its session's
/// (`r/RUN/olo-session-wayland-256.sock`, 48 bytes past the agents' sockets' folder) and
/// its own bus's (`r/RUN/olo-screens/NAME.bus`, shorter for a short name). Where the folder
/// is 60 bytes long, an agent starts there and its screen is refused, in words that say
/// why and what to set, the agent running on; where it is 59, the screen isn't refused for
/// its sockets (whatever else this test's host lacks to show one).
#[test]
fn a_screen_whose_sockets_dont_fit_isnt_opened_and_its_agent_runs_on() {
    let base = test_dir::TestDir::within("screen", 59 - "/x/olo-armada".len());
    for (len, fits) in [(59, true), (60, false)] {
        let daemon = Daemon::start_in(&format!("screen{len}"), false, None, Some(runtime_of(&base, len)));
        daemon.in_project();
        let mut m = AgentManifest::minimal("t", "a", CliKind::Command, daemon.dir.to_str().unwrap());
        m.flags = vec!["/bin/sh".into(), "-c".into(), "sleep 600".into()];
        m.policy.max_screens = 1;
        let made = daemon.ask(Request::AgentUpsert { manifest: m, start_now: true }).expect("the daemon answers");
        assert!(made.ok, "{len}: {:?}", made.error);
        let asked = daemon
            .ask(Request::ScreenCreate { name: "s".into(), width: 800, height: 600, assign_agent: Some("t/a".into()), initial_command: None })
            .expect("the daemon answers");
        let said = format!("{:?}", asked.error);
        let refused = said.contains("the screen `s` can't be opened: the longest of its sockets would be");
        assert_eq!(refused, !fits, "a folder of {len} bytes: {said}");
        if !fits {
            assert!(said.contains("Its agent runs on") && said.contains("OLO_ARMADA_STATE_DIR") && said.contains("XDG_RUNTIME_DIR"), "{said}");
        }
        let got = daemon.ask(Request::AgentList { tree_id: Some("t".into()), tag: None, include_screens: false }).and_then(|r| r.data);
        assert!(
            matches!(&got, Some(olo_armada_proto::ResponseData::Agents(agents)) if agents.iter().any(|a| a.handle == "a" && a.state.is_live())),
            "a folder of {len} bytes: its agent isn't running on: {got:?}"
        );
    }
}
