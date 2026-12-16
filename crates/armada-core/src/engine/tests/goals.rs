use super::*;

const PROGRAM: &str = r#"#!/usr/bin/python3
import os, sys, tty, select
from pathlib import Path
if "--version" in sys.argv:
    print("codex-cli 0.177.1")
    sys.exit()
tty.setraw(0)
keys = Path("keys").open("ab", buffering=0)
def draw(page):
    os.write(1, ("\033[2J\033[H" + page.replace("\n", "\r\n")).encode())
def prompt():
    draw(Path("prompt").read_text())
prompt()
line = b""
while True:
    if Path("redraw").exists():
        Path("redraw").unlink()
        prompt()
    if not select.select([0], [], [], 0.05)[0]:
        continue
    chunk = os.read(0, 4096)
    if not chunk:
        break
    keys.write(chunk)
    line += chunk
    if b"\r" in line:
        if line.startswith(b"/goal ") and Path("replacement").exists():
            draw(Path("replacement").read_text())
        else:
            prompt()
        line = b""
"#;

struct GoalPty {
    eng: Arc<ArmadaEngine>,
    dir: TestDir,
    lead: CallerContext,
}

impl GoalPty {
    fn new(cli: CliKind, prompt: &str) -> Self {
        let (eng, dir) = test_engine();
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("prompt"), prompt).unwrap();
        let fake = write_fake_script(&work, "fake", PROGRAM);
        eng.agy_auth.override_cli(cli, fake);
        let mut lead = AgentManifest::minimal("t", "lead", CliKind::Codex, work.to_string_lossy());
        lead.role = Some("lead".into());
        eng.db.upsert_agent(&lead).unwrap();
        let lead = agent_caller(&eng, "t", "lead");
        let mut manifest = AgentManifest::minimal("t", "child", cli, work.to_string_lossy());
        manifest.parent_handle = Some("lead".into());
        manifest.policy.allow_token_pool = false;
        let reply = ask(&eng, &CallerContext::operator(), Request::AgentUpsert { manifest, start_now: true });
        assert!(reply.ok, "{:?}", reply.error);
        until("child started", WATCH_HANG_GUARD_SECS, &|| work.join("keys").exists());
        Self { eng, dir, lead }
    }

    fn goal(&self, who: &CallerContext, action: serde_json::Value) -> RpcReply {
        let request = serde_json::json!({"method":"verb_goal", "params":{"tree_id":"t","handle":"child","action":action}});
        ask(&self.eng, who, serde_json::from_value(request).unwrap())
    }

    fn keys(&self) -> Vec<u8> {
        std::fs::read(self.dir.join("work/keys")).unwrap()
    }
}

const PROMPT: &str = "────────────────────────────────────────────────────\n› Ask Codex to do anything\n────────────────────────────────────────────────────\n  GPT-5.5 default · /work\n  ← for agents · ? for shortcuts";
const REPLACE: &str =
    "Replace goal?\nNew objective: Count pears\n› 1. Replace current goal  Set the new objective and start it now\n  2. Cancel                Keep the current goal\n  enter select · esc back";

#[test]
fn native_goal_update_waits_for_the_draft_and_checks_the_replacement() {
    let rig = GoalPty::new(CliKind::Codex, &PROMPT.replace("Ask Codex to do anything", "a draft"));
    let work = rig.dir.join("work");
    std::fs::write(work.join("replacement"), REPLACE).unwrap();
    let result = rig.goal(&rig.lead, serde_json::json!({"op":"update","text":"Count pears"}));
    assert!(result.ok, "{:?}", result.error);
    assert!(rig.goal(&rig.lead, serde_json::json!({"op":"show"})).ok);
    assert!(rig.keys().is_empty());
    std::fs::write(work.join("prompt"), PROMPT).unwrap();
    std::fs::write(work.join("redraw"), "").unwrap();
    until("Codex received the update and confirmation", WATCH_HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r\r"));
    assert_eq!(rig.keys(), b"/goal Count pears\r\r");
}

#[test]
fn native_goal_set_never_confirms_replacement_or_another_objective() {
    for (op, objective) in [("set", "Count pears"), ("update", "Something else")] {
        let rig = GoalPty::new(CliKind::Codex, PROMPT);
        std::fs::write(rig.dir.join("work/replacement"), REPLACE.replace("Count pears", objective)).unwrap();
        let result = rig.goal(&rig.lead, serde_json::json!({"op":op,"text":"Count pears"}));
        assert!(result.ok, "{:?}", result.error);
        until("replacement left to the person", WATCH_HANG_GUARD_SECS, &|| {
            let reply = rig.goal(&rig.lead, serde_json::json!({"op":"show"}));
            serde_json::to_value(reply.data).unwrap()["data"]["status"] == "needs_confirmation"
        });
        assert_eq!(rig.keys(), b"/goal Count pears\r");
    }
}

#[test]
fn native_goal_rejects_controls_and_non_leads_before_writing() {
    let rig = GoalPty::new(CliKind::Antigravity, "──────────\n>\n──────────\n? for shortcuts   auto · Gemini 4 Neon");
    let child = agent_caller(&rig.eng, "t", "child");
    assert!(!rig.goal(&child, serde_json::json!({"op":"show"})).ok);
    assert!(!rig.goal(&child, serde_json::json!({"op":"set","text":"Read a book"})).ok);
    assert!(!rig.goal(&rig.lead, serde_json::json!({"op":"clear"})).ok);
    for bad in ["", "  ", "clear", "Go\n/exit", "Go\r/exit", "\u{1b}[201~"] {
        assert!(!rig.goal(&rig.lead, serde_json::json!({"op":"set","text":bad})).ok);
    }
    let result = rig.goal(&rig.lead, serde_json::json!({"op":"update","text":"Count pears"}));
    assert!(result.ok, "{:?}", result.error);
    until("Antigravity got its goal", WATCH_HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r"));
    assert_eq!(rig.keys(), b"/goal Count pears\r");
}

#[test]
fn native_goal_pauses_a_nudge_without_swallowing_personal_mail() {
    let active = format!("{PROMPT}    Pursuing goal (3h 12m)");
    let rig = GoalPty::new(CliKind::Codex, &active);
    let show = || {
        let reply = rig.goal(&rig.lead, serde_json::json!({"op":"show"}));
        serde_json::to_value(reply.data).unwrap()["data"]["active"].as_bool().unwrap()
    };
    until("goal visible in footer", WATCH_HANG_GUARD_SECS, &show);
    let child = rig.eng.db.get_agent("t", "child").unwrap();
    rig.eng.keep_going(&child);
    let pending = || rig.eng.db.list_undelivered_inbox("t", "child").unwrap().iter().any(|i| i.kind == olo_armada_proto::InboxKind::KeepGoing);
    assert!(pending());
    let sent = ask(
        &rig.eng,
        &person("sam"),
        Request::Send {
            selector: TargetSelector { tree_id: "t".into(), handles: vec!["child".into()], ..Default::default() },
            text: "Check the pear count".into(),
            envelope: sam(),
            pin: false,
            place: None,
            about: None,
            files: Vec::new(),
        },
    );
    assert!(sent.ok, "{:?}", sent.error);
    until("person's message sent", WATCH_HANG_GUARD_SECS, &|| String::from_utf8_lossy(&rig.keys()).contains("Check the pear count"));
    assert!(pending());
    assert!(!String::from_utf8_lossy(&rig.keys()).contains(olo_armada_proto::KEEP_GOING_DEFAULT));
    let work = rig.dir.join("work");
    std::fs::write(work.join("prompt"), format!("• The old footer said Pursuing goal (3h 12m)\n{PROMPT}")).unwrap();
    std::fs::write(work.join("redraw"), "").unwrap();
    until("a quote is not an active goal", WATCH_HANG_GUARD_SECS, &|| !show());
}

#[test]
fn native_goal_clear_and_show_do_not_type_into_a_new_run() {
    let rig = GoalPty::new(CliKind::Claude, "─────────────────────────────────\n❯ \n─────────────────────────────────\n  ? for shortcuts");
    let person = CallerContext::operator();
    let reply = ask(&rig.eng, &person, Request::VerbGoal { tree_id: "t".into(), handle: "child".into(), expected_pty: Some("old".into()), action: olo_armada_proto::GoalAction::Clear });
    assert!(!reply.ok);
    assert!(rig.goal(&person, serde_json::json!({"op":"show"})).ok);
    assert!(rig.keys().is_empty());
    assert!(rig.goal(&person, serde_json::json!({"op":"clear"})).ok);
    until("Claude got clear", WATCH_HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r"));
    assert_eq!(rig.keys(), b"/goal clear\r");
}
