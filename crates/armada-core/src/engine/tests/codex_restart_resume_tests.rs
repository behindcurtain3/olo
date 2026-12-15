use super::*;
use crate::engine::codex_filter_handover::{Episode, Phase};
use olo_armada_proto::harness_change::{HarnessChoice, HarnessEffort};
use std::path::PathBuf;

const HANG_GUARD_SECS: u64 = 75;

const RULED_PROMPT: &str = "\
────────────────────────────────────────────────────────────────────────────────
› Ask Codex to do anything
────────────────────────────────────────────────────────────────────────────────
  GPT-5.5 default · /made-up/work
  ← for agents · ? for shortcuts";

const INTERRUPTED_NOTICE: &str = "■ Conversation interrupted - use /feedback if something went wrong";

const FAKE_CODEX_RESTART: &str = r#"#!/usr/bin/python3
import json, os, select, signal, sys, tty
from pathlib import Path

if "--version" in sys.argv:
    print("codex-cli 0.177.1")
    sys.exit(0)

work = Path.cwd()
run_file = work / "run-count"
run_num = int(run_file.read_text()) + 1 if run_file.exists() else 1
run_file.write_text(str(run_num))
(work / f"argv-{run_num}.json").write_text(json.dumps({"argv": sys.argv[1:]}))

resuming = "resume" in sys.argv
cid = None
if resuming:
    idx = sys.argv.index("resume")
    if idx + 1 < len(sys.argv):
        cid = sys.argv[idx + 1]

rollout_fd = None
if cid and os.environ.get("CODEX_HOME"):
    sdir = Path(os.environ["CODEX_HOME"]) / "sessions" / "2026" / "12" / "14"
    sdir.mkdir(parents=True, exist_ok=True)
    rpath = sdir / f"rollout-2026-12-14T21-00-00-{cid}.jsonl"
    if not rpath.exists():
        rpath.write_text(json.dumps({"type": "session_meta", "payload": {"id": cid, "cwd": str(work)}}) + "\n")
    rollout_fd = open(rpath, "a", buffering=1)

open_turn = None
turn_seq = 0

def write_rollout(obj):
    if rollout_fd is not None:
        rollout_fd.write(json.dumps(obj) + "\n")
        rollout_fd.flush()

def on_term(_signum, _frame):
    if open_turn is not None:
        write_rollout({"type": "event_msg", "payload": {"type": "turn_aborted", "turn_id": open_turn}})
        (work / f"aborted-{run_num}").write_text(open_turn)
    sys.exit(0)

signal.signal(signal.SIGTERM, on_term)

tty.setraw(0)
os.write(1, b"\x1b[?2004h")
prompt_box = (work / "prompt.txt").read_text()

def draw(screen):
    os.write(1, ("\x1b[2J\x1b[H" + "\r\n".join(screen.splitlines())).encode())

def read_cmd():
    cmd_path = work / f"cmd-{run_num}"
    if cmd_path.exists():
        cmd = cmd_path.read_text().strip()
        cmd_path.unlink()
        if cmd:
            return cmd
    return None

def show(mode):
    global open_turn, turn_seq
    if mode == "prompt":
        draw("• Ready.\n\n" + prompt_box)
    elif mode == "starting":
        draw("Loading Codex session...")
    elif mode == "draft":
        draw("• Ready.\n\n" + prompt_box.replace("› Ask Codex to do anything", "› Unsent user task before restart."))
    elif mode == "interrupted":
        draw("› implement feature\n\n" + (work / "interrupted.txt").read_text() + "\n\n" + prompt_box)
    elif mode == "working":
        turn_seq += 1
        open_turn = f"t-{run_num}-{turn_seq}"
        write_rollout({"type": "event_msg", "payload": {"type": "task_started", "turn_id": open_turn}})
        draw("› implement feature\n\n• Working (3s • esc to interrupt)\n\n" + prompt_box)
    elif mode == "approval":
        draw("Would you like to run the following command?\n$ git status\n› 1. Yes, proceed (y)\n  2. No\n  Press enter to confirm or esc to cancel")
    elif mode == "clean-done":
        tid = open_turn or f"t-{run_num}-{turn_seq + 1}"
        open_turn = None
        write_rollout({"type": "event_msg", "payload": {"type": "task_complete", "turn_id": tid, "last_agent_message": "Finished cleanly."}})
        draw("› continuing\n\n• Finished cleanly.\n  Worked for 2s • 21:05\n\n" + prompt_box)

init_path = work / f"init-{run_num}"
mode = init_path.read_text().strip() if init_path.exists() else ("interrupted" if resuming else "prompt")
show(mode)

buf = bytearray()
sub_count = 0
while True:
    cmd = read_cmd()
    if cmd is not None:
        if cmd == "quit":
            sys.exit(0)
        show(cmd)
    if not select.select([0], [], [], 0.01)[0]:
        continue
    chunk = os.read(0, 4096)
    if not chunk:
        sys.exit(0)
    if b"\x03" in chunk and open_turn is not None:
        write_rollout({"type": "event_msg", "payload": {"type": "turn_aborted", "turn_id": open_turn}})
        (work / f"aborted-{run_num}").write_text(open_turn)
        open_turn = None
        show("interrupted")
        continue
    buf.extend(chunk)
    if b"\r" not in buf:
        if b"\x1b[201~" in buf:
            preview = bytes(buf).replace(b"\x1b[200~", b"").replace(b"\x1b[201~", b"").decode("utf-8", "replace").splitlines()[0]
            draw(prompt_box.replace("› Ask Codex to do anything", "› " + preview))
        continue
    raw = bytes(buf)
    buf.clear()
    cleaned = raw.replace(b"\x1b[200~", b"").replace(b"\x1b[201~", b"").decode("utf-8", "replace").strip()
    if not cleaned:
        continue
    sub_count += 1
    (work / f"submitted-{run_num}-{sub_count}.txt").write_text(cleaned)
    turn_seq += 1
    open_turn = f"t-{run_num}-{turn_seq}"
    write_rollout({"type": "event_msg", "payload": {"type": "user_message", "message": cleaned}})
    write_rollout({"type": "event_msg", "payload": {"type": "task_started", "turn_id": open_turn}})
    draw("› " + cleaned.splitlines()[0] + "\n\n• Working (1s • esc to interrupt)\n\n" + prompt_box)
"#;

struct RestartRig {
    eng: Arc<ArmadaEngine>,
    _dir: Option<TestDir>,
    work: PathBuf,
    codex_home: PathBuf,
    conv_id: String,
    rollout: PathBuf,
}

impl RestartRig {
    fn new() -> Self {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        let codex_home = dir.join("codex-home");
        Self::in_folder(eng, Some(dir), work, codex_home)
    }

    fn in_folder(eng: Arc<ArmadaEngine>, dir: Option<TestDir>, work: PathBuf, codex_home: PathBuf) -> Self {
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(work.join("prompt.txt"), RULED_PROMPT).unwrap();
        std::fs::write(work.join("interrupted.txt"), INTERRUPTED_NOTICE).unwrap();
        let fake_codex = write_fake_script(&work, "fake-codex-restart", FAKE_CODEX_RESTART);
        eng.agy_auth.override_cli(CliKind::Codex, fake_codex);
        project(&eng, "site");
        let conv_id = "019b0000-0000-7000-8000-000000000777".to_owned();
        let sdir = codex_home.join("sessions/2026/12/14");
        std::fs::create_dir_all(&sdir).unwrap();
        let rollout = sdir.join(format!("rollout-2026-12-14T21-00-00-{conv_id}.jsonl"));
        std::fs::write(
            &rollout,
            format!("{}\n", serde_json::json!({"type": "session_meta", "payload": {"id": conv_id, "cwd": work.to_string_lossy()}})),
        )
        .unwrap();
        Self { eng, _dir: dir, work, codex_home, conv_id, rollout }
    }

    fn manifest(&self) -> AgentManifest {
        let mut m = AgentManifest::minimal("site", "coder", CliKind::Codex, self.work.to_string_lossy());
        m.model = Some("gpt-6.2-sol".into());
        m.conversation_id = Some(self.conv_id.clone());
        if !self.eng.managed_launch(CliKind::Codex) {
            m.env.insert("CODEX_HOME".into(), self.codex_home.to_string_lossy().into_owned());
        }
        m.policy.allow_token_pool = false;
        m.policy.keep_going = false;
        m
    }

    fn start_coder(&self, m: AgentManifest) {
        let reply = ask(&self.eng, &CallerContext::operator(), Request::AgentUpsert { manifest: m, start_now: true });
        assert!(reply.ok, "start_coder failed: {:?}", reply.error);
        until("coder PTY alive", HANG_GUARD_SECS, &|| self.eng.ptys.get("site", "coder").is_some_and(|s| s.is_alive()));
    }

    fn send_cmd(&self, run: usize, cmd: &str) {
        let tmp = self.work.join(format!(".cmd-{run}.tmp"));
        let dst = self.work.join(format!("cmd-{run}"));
        std::fs::write(&tmp, cmd).unwrap();
        std::fs::rename(&tmp, &dst).unwrap();
    }

    fn restart_with(&self, model: &str, effort: HarnessEffort) -> olo_armada_proto::RpcReply {
        let choice = HarnessChoice { cli: CliKind::Codex, model: Some(model.into()), effort };
        let prev = ask(
            &self.eng,
            &CallerContext::operator(),
            Request::AgentHarnessPreview { tree_id: "site".into(), handle: "coder".into(), choice: choice.clone() },
        );
        assert!(prev.ok, "preview failed: {:?}", prev.error);
        let Some(ResponseData::HarnessPreview(confirmed)) = prev.data else {
            panic!("expected HarnessPreview: {prev:?}");
        };
        assert!(confirmed.restart_now, "expected restart_now preview");
        ask(
            &self.eng,
            &CallerContext::operator(),
            Request::AgentHarnessChange {
                tree_id: "site".into(),
                handle: "coder".into(),
                choice,
                confirmed,
                restart_now: true,
            },
        )
    }
}

#[test]
fn working_codex_restart_now_resumes_past_interrupted_notice_with_neutral_continuation() {
    restart_working(RestartRig::new());
}

#[test]
#[ignore = "live: a stand-in Codex with a private account writer"]
fn a_managed_restart_saves_the_old_writer_and_continues_the_turn() {
    let Some(root) = isolated_pool("codex_restart_resume_tests::a_managed_restart_saves_the_old_writer_and_continues_the_turn", &["private"]) else { return };
    let (eng, managed, saves) = managed_engine(&root, CliKind::Codex);
    let rig = RestartRig::in_folder(eng.clone(), None, root.join("work"), managed);
    restart_working(rig);
    let current = eng.ptys.get("site", "coder").unwrap();
    let mut last = 0;
    for _ in 0..2 {
        let receipt = saves.recv_timeout(Duration::from_secs(HANG_GUARD_SECS)).unwrap();
        let number = u64::from_str_radix(receipt["operation"].as_str().unwrap(), 16).unwrap();
        assert!(last < number && number < current.run);
        last = number;
    }
    assert!(saves.try_recv().is_err());
    assert!(!root.join("home/.codex/sessions").exists());
    let stop = Request::AgentStop { tree_id: "site".into(), handle: "coder".into(), tree_subtree: false };
    assert!(ask(&eng, &CallerContext::operator(), stop).ok);
    assert_eq!(saves.recv_timeout(Duration::from_secs(HANG_GUARD_SECS)).unwrap()["operation"], format!("{:016x}", current.run));
}

fn restart_working(rig: RestartRig) {
    std::fs::write(rig.work.join("init-1"), "working").unwrap();
    std::fs::write(rig.work.join("init-2"), "interrupted").unwrap();
    rig.start_coder(rig.manifest());

    until("run 1 is Working", HANG_GUARD_SECS, &|| {
        matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Working)
    });

    let reply = rig.restart_with("gpt-6.3-astra", HarnessEffort::Set(Effort::XHigh));
    assert!(reply.ok, "restart_now failed: {:?}", reply.error);

    until("run 2 spawned and received neutral continuation prompt", HANG_GUARD_SECS, &|| {
        rig.work.join("argv-2.json").exists() && rig.work.join("submitted-2-1.txt").exists()
    });
    let argv2: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(rig.work.join("argv-2.json")).unwrap()).unwrap();
    let args: Vec<&str> = argv2["argv"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
    assert!(args.windows(2).any(|w| w == ["resume", rig.conv_id.as_str()]), "expected codex resume: {args:?}");
    assert!(args.windows(2).any(|w| w == ["-m", "gpt-6.3-astra"]), "expected new model: {args:?}");
    assert!(args.iter().any(|a| a.contains("model_reasoning_effort=\"xhigh\"")), "expected xhigh effort: {args:?}");

    let prompt = std::fs::read_to_string(rig.work.join("submitted-2-1.txt")).unwrap();
    assert!(prompt.contains("gpt-6.3-astra") && prompt.contains("xhigh"), "continuation should name new settings: {prompt}");
    assert!(prompt.to_ascii_lowercase().contains("continue"), "continuation should ask Codex to continue: {prompt}");
    for forbidden in ["daybreak", "cybersecurity", "safety", "filter", "blocked", "content can't be shown"] {
        assert!(!prompt.to_ascii_lowercase().contains(forbidden), "continuation must stay neutral (found {forbidden}): {prompt}");
    }

    until("run 2 actively Working on resumed turn", HANG_GUARD_SECS, &|| {
        matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Working)
    });
    rig.send_cmd(2, "clean-done");
    until("run 2 finishes cleanly", HANG_GUARD_SECS, &|| {
        matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Idle)
    });

    // Must never trip codex_filter_handover.
    let ag = rig.eng.db.get_agent("site", "coder").unwrap();
    assert!(rig.eng.codex_filter_episode("site", "coder", &ag.agent_id).is_none());
    assert!(
        events_of(&rig.eng, EventKind::DaemonNotice).into_iter().all(|e| e.payload.get("codex_filter_handover").is_none()),
        "restart continuation must never emit codex_filter_handover notices"
    );

    // Explicit restart_now on an agent with an open codex_filter_handover episode clears it
    // cleanly and sends no spurious "turn was in progress" continuation when stopped on ContentFiltered.
    rig.eng
        .db
        .set_meta(
            "codex_filter_handover/site/coder",
            Some(
                &serde_json::to_string(&Episode {
                    agent_id: ag.agent_id.clone(),
                    phase: Phase::StoppedForHuman,
                    claimed_at_ms: 1,
                    source_conversation_id: Some(rig.conv_id.clone()),
                    handover_msg_id: None,
                    handover_turn_completed: false,
                    independent_msg_id: None,
                    saw_human_intervention: false,
                    detail: Some("test".into()),
                    stop_notice_emitted: true,
                })
                .unwrap(),
            ),
        )
        .unwrap();
    rig.eng.db.update_agent("site", "coder", |a| a.state = AgentState::ContentFiltered { detail: "test".into() }).unwrap();
    std::fs::write(rig.work.join("init-3"), "prompt").unwrap();
    let r3 = rig.restart_with("gpt-6.2-sol", HarnessEffort::Default);
    assert!(r3.ok, "explicit restart from ContentFiltered failed: {:?}", r3.error);
    until("run 3 reached Idle", HANG_GUARD_SECS, &|| {
        rig.work.join("argv-3.json").exists() && matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Idle)
    });
    assert!(rig.eng.codex_filter_episode("site", "coder", &ag.agent_id).is_none(), "explicit restart_now must clear open codex_filter_handover episode");
    assert!(!rig.work.join("submitted-3-1.txt").exists(), "ContentFiltered restart must not send mid-turn continuation");
}

#[test]
fn starting_codex_with_pending_return_gets_continuation_and_unsent_draft_is_put_back() {
    // Sub-case A: AgentState::Starting with a pending Codex FirstReturn waiting for acceptance
    // counts as was_working so a just-submitted turn is not stranded.
    {
        let rig = RestartRig::new();
        std::fs::write(rig.work.join("init-1"), "starting").unwrap();
        std::fs::write(rig.work.join("init-2"), "interrupted").unwrap();
        rig.start_coder(rig.manifest());
        until("run 1 splash drawn in Starting", HANG_GUARD_SECS, &|| {
            rig.eng.ptys.get("site", "coder").is_some_and(|s| s.active_bottom_text(u16::MAX).contains("Loading Codex"))
                && matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Starting)
        });
        let pending_return: deliver::FirstReturn = serde_json::from_value(serde_json::json!({
            "ids": ["just-submitted-id"],
            "input": vec![1u8; 32],
            "after": 1_700_000_000_000_i64,
            "tail": vec![2u8; 32],
            "old_tool": false,
            "completed": 0,
            "rate_limit_keeps": 0,
            "banner_before": false
        }))
        .unwrap();
        rig.eng.with_run(&("site".into(), "coder".into()), |m| m.codex_return = Some(pending_return));

        let reply = rig.restart_with("gpt-6.3-astra", HarnessEffort::Set(Effort::High));
        assert!(reply.ok, "{:?}", reply.error);
        until("run 2 receives continuation for interrupted pending-return turn", HANG_GUARD_SECS, &|| {
            rig.work.join("submitted-2-1.txt").exists()
        });
        let prompt = std::fs::read_to_string(rig.work.join("submitted-2-1.txt")).unwrap();
        assert!(prompt.contains("gpt-6.3-astra") && prompt.to_ascii_lowercase().contains("continue"), "{prompt}");
    }

    // Sub-case B: An unsubmitted Drafted paste in m.typed is put back into inbox before stop
    // so the resumed run delivers the original unsent message instead of dropping it.
    {
        let rig = RestartRig::new();
        std::fs::write(rig.work.join("init-1"), "draft").unwrap();
        std::fs::write(rig.work.join("init-2"), "prompt").unwrap();
        rig.start_coder(rig.manifest());
        until("run 1 Idle with draft drawn", HANG_GUARD_SECS, &|| {
            rig.eng.ptys.get("site", "coder").is_some_and(|s| s.active_bottom_text(u16::MAX).contains("Unsent user task before restart."))
                && matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Idle)
        });
        // Seed an inbox item and mark it as claimed-but-Drafted (not yet submitted).
        let env = MessageEnvelope::Human {
            user: UserIdentity { handle: "dana".into(), display_name: "Dana".into(), email: String::new(), auth_level: AuthLevel::LocalPeer { uid: 1000 } },
            place: None,
        };
        let item = rig.eng.db.add_entry_of("site", "coder", "Unsent user task before restart.", &env, false, InboxKind::Message, None, &crate::db::EntryOf::default()).unwrap();
        let taken = rig.eng.db.take_kept("site", "coder", olo_armada_proto::DeliveryRoad::Typed, |_| true).unwrap();
        assert_eq!(taken.len(), 1);
        assert!(rig.eng.db.list_undelivered_inbox("site", "coder").unwrap().is_empty());
        let draft = deliver::CodexSubmission::Draft {
            ids: vec![item.id.clone()],
            field: [3u8; 32],
            input: [4u8; 32],
            supervised: false,
            rules: false,
        };
        let adopted = deliver::Typed::adopt(draft, 0, rig.eng.clock_at());
        rig.eng.with_run(&("site".into(), "coder".into()), |m| m.typed = Some(adopted));
        assert!(rig.eng.with_run(&("site".into(), "coder".into()), |m| m.typed.is_some()));

        let reply = rig.restart_with("gpt-6.3-astra", HarnessEffort::Set(Effort::High));
        assert!(reply.ok, "{:?}", reply.error);
        until("run 2 receives the put-back unsent user task", HANG_GUARD_SECS, &|| {
            rig.work.join("submitted-2-1.txt").exists()
        });
        let prompt = std::fs::read_to_string(rig.work.join("submitted-2-1.txt")).unwrap();
        assert!(prompt.contains("Unsent user task before restart."), "unsent draft must be put back and delivered: {prompt}");
        assert!(!prompt.contains("while a turn was in progress"), "unsent draft must not emit bogus interrupted-turn notice: {prompt}");
    }
}

#[test]
fn working_codex_restart_now_survives_shared_server_delay() {
    let rig = RestartRig::new();
    rig.eng.hold_clock();
    rig.eng.codex_server_hold_ms.store(60_000, std::sync::atomic::Ordering::Relaxed);
    std::fs::write(rig.work.join("init-1"), "working").unwrap();
    std::fs::write(rig.work.join("init-2"), "interrupted").unwrap();
    rig.start_coder(rig.manifest());

    until("run 1 Working", HANG_GUARD_SECS, &|| {
        matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Working)
    });
    // Mark run 1 as having used Codex's shared background server so start_held defers via start_after_shared_server.
    rig.eng
        .db
        .update_agent("site", "coder", |a| {
            if let Some(with) = a.lineage.started_with.as_mut() {
                with.own_server = false;
            }
        })
        .unwrap();

    let reply = rig.restart_with("gpt-6.3-astra", HarnessEffort::Set(Effort::XHigh));
    assert!(reply.ok, "{:?}", reply.error);
    let Some(ResponseData::Agent(view)) = reply.data else { panic!("expected Agent view: {reply:?}") };
    assert!(view.start_waits.is_some(), "expected delayed start_waits for shared server");
    assert!(!rig.work.join("argv-2.json").exists(), "run 2 should wait for shared server");

    // Continuation must already be durable in SQLite inbox while waiting.
    let kept = rig.eng.db.list_undelivered_inbox("site", "coder").unwrap();
    assert_eq!(kept.len(), 1, "expected 1 queued continuation while waiting: {kept:?}");
    assert!(kept[0].body.contains("gpt-6.3-astra") && kept[0].body.to_ascii_lowercase().contains("continue"));

    // Advance engine clock past the 60s shared-server hold so the delayed start spawns and delivers.
    until("shared-server timer armed", HANG_GUARD_SECS, &|| rig.eng.clock_waits("codex_shared_server") >= 1);
    rig.eng.turn_clock(65_000);
    until("delayed run 2 spawns and receives queued continuation", HANG_GUARD_SECS, &|| {
        rig.work.join("argv-2.json").exists() && rig.work.join("submitted-2-1.txt").exists()
    });
    let prompt = std::fs::read_to_string(rig.work.join("submitted-2-1.txt")).unwrap();
    assert!(prompt.contains("gpt-6.3-astra") && prompt.to_ascii_lowercase().contains("continue"), "{prompt}");
}

#[test]
fn idle_on_box_and_failed_restart_now_send_no_spurious_continuation() {
    // Sub-case A: Idle Codex + restart_now sends zero continuation messages.
    {
        let rig = RestartRig::new();
        std::fs::write(rig.work.join("init-1"), "prompt").unwrap();
        std::fs::write(rig.work.join("init-2"), "prompt").unwrap();
        rig.start_coder(rig.manifest());
        until("run 1 Idle", HANG_GUARD_SECS, &|| {
            matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Idle)
        });
        let reply = rig.restart_with("gpt-6.3-astra", HarnessEffort::Set(Effort::High));
        assert!(reply.ok, "{:?}", reply.error);
        until("run 2 Idle", HANG_GUARD_SECS, &|| {
            rig.work.join("argv-2.json").exists() && matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Idle)
        });
        assert!(rig.eng.db.list_undelivered_inbox("site", "coder").unwrap().is_empty());
        assert!(!rig.work.join("submitted-2-1.txt").exists(), "Idle restart must not send continuation");
    }

    // Sub-case B: WaitingApproval (on_box) Codex + restart_now sends zero continuation messages.
    {
        let rig = RestartRig::new();
        std::fs::write(rig.work.join("init-1"), "approval").unwrap();
        std::fs::write(rig.work.join("init-2"), "interrupted").unwrap();
        rig.start_coder(rig.manifest());
        until("run 1 WaitingApproval", HANG_GUARD_SECS, &|| {
            rig.eng.db.get_agent("site", "coder").unwrap().state.on_box()
        });
        let reply = rig.restart_with("gpt-6.3-astra", HarnessEffort::Set(Effort::High));
        assert!(reply.ok, "{:?}", reply.error);
        until("run 2 Idle", HANG_GUARD_SECS, &|| {
            rig.work.join("argv-2.json").exists() && matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Idle)
        });
        assert!(rig.eng.db.list_undelivered_inbox("site", "coder").unwrap().is_empty());
        assert!(!rig.work.join("submitted-2-1.txt").exists(), "on_box restart must not send continuation");
    }

    // Sub-case C: Working Codex + restart_now where start_held fails leaves zero stray continuation messages.
    {
        let rig = RestartRig::new();
        std::fs::write(rig.work.join("init-1"), "working").unwrap();
        rig.start_coder(rig.manifest());
        until("run 1 Working", HANG_GUARD_SECS, &|| {
            matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Working)
        });
        let choice = HarnessChoice { cli: CliKind::Codex, model: Some("gpt-6.3-astra".into()), effort: HarnessEffort::Set(Effort::High) };
        let prev = ask(&rig.eng, &CallerContext::operator(), Request::AgentHarnessPreview { tree_id: "site".into(), handle: "coder".into(), choice: choice.clone() });
        let Some(ResponseData::HarnessPreview(confirmed)) = prev.data else { panic!("{prev:?}") };
        // Point Codex override at a non-executable directory so PTY spawn fails inside start_held.
        rig.eng.agy_auth.override_cli(CliKind::Codex, rig.work.clone());
        let reply = ask(
            &rig.eng,
            &CallerContext::operator(),
            Request::AgentHarnessChange { tree_id: "site".into(), handle: "coder".into(), choice, confirmed, restart_now: true },
        );
        assert!(!reply.ok, "expected start failure");
        assert!(
            rig.eng.db.list_undelivered_inbox("site", "coder").unwrap().is_empty(),
            "failed restart_now must not leave a stray continuation message in inbox"
        );
    }
}

#[test]
fn rolling_restart_rechecks_working_under_run_hold_and_defers() {
    let rig = RestartRig::new();
    std::fs::write(rig.work.join("init-1"), "prompt").unwrap();
    std::fs::write(rig.work.join("init-2"), "prompt").unwrap();
    rig.start_coder(rig.manifest());
    until("run 1 Idle", HANG_GUARD_SECS, &|| {
        matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Idle)
    });
    let run1_pty = rig.eng.ptys.get("site", "coder").unwrap().pty_id.clone();

    // Hold the run while scheduling spawn_rolling_restart, transition coder to Working before
    // releasing the hold, and prove spawn_rolling_restart re-defers instead of killing mid-turn.
    let held = rig.eng.hold_run("site", "coder", RunWork::Start);
    rig.eng.spawn_rolling_restart(vec![("site".into(), "coder".into())], "permissions updated".into(), CallerContext::operator());
    rig.send_cmd(1, "working");
    until("run 1 Working while hold is active", HANG_GUARD_SECS, &|| {
        matches!(rig.eng.db.get_agent("site", "coder").unwrap().state, AgentState::Working)
    });
    drop(held);

    // Wait until spawn_rolling_restart acquires the hold, observes Working, and re-defers into pending_restarts.
    until("rolling restart re-deferred into pending_restarts", HANG_GUARD_SECS, &|| {
        rig.eng.pending_restarts.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&("site".into(), "coder".into()))
    });
    assert_eq!(rig.eng.ptys.get("site", "coder").unwrap().pty_id, run1_pty, "rolling restart must never kill a Working run mid-turn");
    assert!(!rig.work.join("argv-2.json").exists(), "run 2 must not spawn while run 1 is Working");

    // Once the turn finishes cleanly, the deferred rolling restart runs and resumes cleanly.
    rig.send_cmd(1, "clean-done");
    until("deferred rolling restart completed after clean turn end", HANG_GUARD_SECS, &|| {
        rig.work.join("argv-2.json").exists()
            && rig.eng.ptys.get("site", "coder").is_some_and(|s| s.pty_id != run1_pty && s.is_alive())
    });
    let _ = &rig.rollout;
}
