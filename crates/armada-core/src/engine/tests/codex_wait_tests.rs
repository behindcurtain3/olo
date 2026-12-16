#[path = "codex_last_tests.rs"]
mod codex_last_tests;

use super::*;
use olo_armada_proto::KeptBecause;
use std::io::Write as _;

const HANG_GUARD_SECS: u64 = 75;
const SNAPSHOT: &str = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-faster-model.snap");
// Codex rust-v0.177.1, tui/src/chatwidget/snapshots, rate_limit_switch_prompt_popup
// and safety_buffering_retry_prompt. The Astra menus below came from the live TUI.
const WRAPPED_LIMIT: &str = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-rate-limit-switch.snap");
const LIMIT: &str = include_str!("../../../../agent-screen/tests/fixtures/codex-0.174.0-rate-limit-switch.txt");
const LIMIT_NO_FOOTER: &str =
    "  Approaching rate limits\n  Switch to gpt-6-luna for lower credit usage?\n› 1. Switch to gpt-6-luna\n  2. Keep current model\n  3. Keep current model (never show again)\n";
const PROMPT: &str = include_str!("../../../../agent-screen/tests/fixtures/codex-0.174.0-at-prompt.txt");
const CLAUDE_PROMPT: &str = include_str!("../../../../agent-screen/tests/fixtures/claude-2.1.339-at-work-under-a-draft.txt");
const REMAP_ACCEPT: &str = "[tui.keymap.list]\naccept = [\"2\"]\n";
const FAKE_CODEX: &str = r#"#!/usr/bin/python3
import os, select, socket, sys, tty
from pathlib import Path

if "--version" in sys.argv:
    print("codex-cli 0.177.1")
    sys.exit(0)
assert Path(os.environ["HOME"]).resolve() == Path.cwd().parent / "home"
assert Path(os.environ["CODEX_HOME"]).resolve() == Path.cwd().parent / "codex"
Path("start-effort").write_text(next((arg for arg in sys.argv if arg.startswith("model_reasoning_effort=")), "default"))
quiet = [k for k in ("DISABLE_AUTOUPDATER", "CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY") if os.getenv(k) == "1"]
Path("suppressed").write_text(" ".join(quiet))
tty.setraw(0)
mode = "prompt"
draft = bytearray()
keys = Path("keys").open("ab", buffering=0)

def draw(screen, cursor=""):
    os.write(1, ("\x1b[2J\x1b[H" + "\r\n".join(screen.splitlines()) + cursor).encode())

def composer():
    return "\n".join(Path("prompt").read_text().splitlines()[-5:])

def prompt():
    if draft:
        draw("─" * 50 + "\n› " + draft.decode("ascii") + "\n" + "─" * 50 +
             "\n  GPT-5.5 default · /made-up/work", "\x1b[2;%dH" % (3 + len(draft)))
    else:
        draw(Path("prompt").read_text())
    # The tests wait for the barrier after the redraw before reading this file.
    Path("composer").write_bytes(draft)

if Path("opening").exists():
    mode = "menu"
    draw(Path("menu").read_text())
else:
    prompt()
while True:
    if Path("next").exists():
        command = Path("next").read_text()
        Path("next").unlink()
        if command == "barrier":
            while select.select([0], [], [], 0)[0]:
                keys.write(os.read(0, 4096))
            Path("barrier").touch()
            continue
        mode = command
        # Toggle bracketed paste without repainting the editor.
        if mode == "paste-off":
            os.write(1, b"\x1b[?2004l")
            continue
        if mode == "paste-on":
            os.write(1, b"\x1b[?2004h")
            mode = "choice"
            continue
        if mode in ("text", "replaced", "folded", "gone", "opened", "other", "unanswered", "choice"):
            os.write(1, b"\x1b[?2004h")
        if mode == "quit":
            sys.exit(0)
        if mode == "effort":
            effort = "xhigh"
            draw(Path("astra").read_text())
        elif mode == "prompt":
            prompt()
        elif mode in ("text", "replaced"):
            draw(Path("menu").read_text(), "\x1b[6;3H")
        elif mode in ("cover", "brief-cover"):
            os.write(1, b"\x1b[?2004h")
            draw(("  Ready" if mode == "brief-cover" else "• Working (1s • esc to interrupt)") + "\n" + composer())
        elif mode == "old-tool":
            draw("› Sort the pears\n\n    ▸ Ran ls\n\n• Working (3s • esc to interrupt)\n" + composer())
        elif mode == "restore":
            words = draft.decode().replace("\x1b[200~", "").replace("\x1b[201~", "")
            if "; id " in words:
                cut = words.index("; id ") + 14
                words = words[:cut] + "\n" + words[cut:]
            previous = "› Sort the pears\n\n    ▸ Ran ls\n\n• Working (2s • esc to interrupt)\n" if words == "Sort the pears" else ""
            draw(previous + "─" * 50 + "\n› " + words.replace("\n", "\n  ") + "\n" + "─" * 50 + "\n  GPT-5.5 default · /made-up/work")
        elif mode in ("startup", "active", "pending", "done", "rejected", "cancel", "blank", "tool", "redraw"):
            os.write(1, b"\x1b[?2004h")
            if mode == "startup":
                draw("  Setting up\n" + composer())
            else:
                echo = Path("first").read_text().replace("  ↳ ", "› ") if Path("first").exists() else ""
                state = {"tool":"• Ran ls\n• Working (2s • esc to interrupt)", "redraw":"• An unrelated bullet.\n⚠ Check the warning.",
                         "active":"• Working (1s • esc to interrupt)", "pending":"• Starting MCP servers (1s • esc to interrupt)",
                         "done":"• Sorted.\n  Worked for <1s", "rejected":"■ Message too long", "cancel":"■ Conversation interrupted", "blank":""}[mode]
                draw(echo + "\n\n" + state + "\n\n" + composer())
        elif mode == "working":
            draw("• Working (1s • esc to interrupt)\n" + composer())
        elif mode == "quote":
            draw(Path("menu").read_text() + "\n" + composer())
        elif mode == "drawing":
            draw(Path("menu").read_text().split("No action is required.")[0])
        elif mode == "rate-drawing":
            menu = Path("menu").read_text()
            draw(menu[:menu.index("  3.")])
        else:
            draw(Path("menu").read_text())
    if not select.select([0], [], [], .01)[0]:
        continue
    if mode in ("race", "race-held"):
        # A reply closes the picker before Codex reads its shortcut.
        # Let the watcher see the empty composer while the key is queued.
        if mode == "race-held":
            # A program can deny the watcher a fresh descriptor for its PTY.
            import fcntl, termios
            fcntl.ioctl(0, termios.TIOCEXCL)
        with socket.socket(socket.AF_UNIX) as gate:
            gate.bind("read-key")
            gate.listen()
            prompt()
            gate.accept()[0].close()
        mode = "prompt" if mode == "race" else "hold-draft"
    key = os.read(0, 1 if mode == "prompt" and not draft else 4096)
    if not key:
        sys.exit(0)
    if mode == "hold-draft" and key == b"2":
        fcntl.ioctl(0, termios.TIOCNXCL)
    keys.write(key)
    # Buffer both escape sequences even when read(2) splits the paste.
    if mode == "choice" and Path("echo.cells").exists():
        if not draft and key in (b"1", b"3", b"\r"):
            continue
        draft.extend(key)
        if draft.endswith(b"\x1b[201~"):
            assert draft.startswith(b"\x1b[200~")
            text = draft[6:-6].decode()
            draft.clear()
            if Path("alter-echo").exists():
                text = "X" + text[1:]
            page = Path("menu").read_text().replace("› 1.", "  1.", 1)
            page = page.replace("  4. Other (write an answer)", "› 4. " + text, 1)
            col = 8 + int(Path("echo.cells").read_text())
            row = page[:page.index("› 4. ")].count("\n") + 1
            draw(page, "\x1b[%d;%dH" % (row, col))
        continue
    if mode == "quote" and b"\r" in key:
        # Acknowledge Return with a fresh frame. The Working line in
        # the quoted transcript predates the message.
        draw("• Working (1s • esc to interrupt)\n" + composer())
        continue
    if mode in ("folded", "gone") and key == b"\x1b[1;2D":
        if mode == "folded":
            draw(Path("open").read_text())
        else:
            prompt()
        continue
    if mode in ("text", "replaced") and key.startswith(b"\x1b[200~"):
        if mode == "text":
            draw(Path("menu").read_text().replace("Type your answer", "src"), "\x1b[6;6H")
        else:
            prompt()
        continue
    if mode == "clipped" and key == b"2":
        draw(Path("menu").read_text().rsplit("  enter submit", 1)[0] + "  Scroll to read the entire option")
        continue
    if mode == "pair" and key == b"2":
        draw(Path("second").read_text())
        continue
    if mode == "choice" and key == b"\x1b[200~42\x1b[201~":
        echo = "4" if Path("partial").exists() else "42"
        draw(Path("menu").read_text().replace("› 1.", "  1.").replace("  4. Other (write an answer)", "› 4. " + echo), "\x1b[8;%dH" % (8 + len(echo)))
        continue
    if mode == "other" and key == b"\x1b[200~Purple\x1b[201~":
        page = Path("menu").read_text().replace("› 1.", "  1.").replace("  3. Other", "› 3. Purple")
        draw(page, "\x1b[%d;14H" % (page[:page.index("› 3. Purple")].count("\n") + 1))
        continue
    if (mode in ("opened", "folded") and key == b"2") or (mode in ("text", "other") and key == b"\r"):
        mode = "prompt"
        prompt()
        continue
    if mode == "approval":
        mode = "prompt"
        prompt()
        continue
    if mode in ("confirm", "replace") and key == b"\x1b[B":
        menu = Path("menu").read_text().replace("› 1.", "  1.").replace("  2.", "› 2.")
        draw(menu if mode == "confirm" else menu.replace("Fullscreen", "Something else"))
        continue
    if mode == "offer" and key == b"\x1b":
        mode = "prompt"
        prompt()
        continue
    if mode == "effort":
        if key == b"\x1b" and effort == "models":
            mode = "prompt"
            draw(Path("back").read_text())
            continue
        if key == b"\x1b[1;2A":
            draw(Path("astra").read_text())
            effort = "persistent"
        elif key == b"\x1b[1;2B":
            effort = "max"
        else:
            next_screen = {
                ("persistent", b"/model"): "slash-model",
                ("xhigh", b"/model"): "slash-model",
                ("efforts", b"\x1b"): "models",
                ("slash-model", b"\r"): "models",
                ("models", b"\r"): "efforts",
                ("efforts", b"6"): "more",
                ("more", b"\x1b[B"): "select-ultra",
                ("select-ultra", b"s"): "ultra",
            }
            effort = next_screen.get((effort, key), "unexpected")
        if effort in ("persistent", "max"):
            draw(Path("astra").read_text().replace("xhigh", effort))
        else:
            draw(Path(effort).read_text())
        continue
    if mode == "hold-draft":
        if key == b"2":
            draft.extend(key)
        continue
    if mode in ("cover", "brief-cover"):
        draft.extend(key)
        continue
    if mode == "restore":
        if key == b"\r":
            draft.clear()
            draw("  Ready\n" + composer())
        continue
    if mode in ("startup", "active", "done", "rejected", "cancel", "blank", "tool"):
        draft.extend(key)
        if b"\r" not in draft:
            continue
        import re
        if b"/status" in draft:
            draft.clear()
            draw("  Status report\n" + composer())
            continue
        Path("submitted").write_bytes(draft.split(b"\x1b[200~")[-1].split(b"\x1b[201~")[0].rstrip(b"\r"))
        mid = re.search(rb"; id ([a-f0-9-]+)\]", draft).group(1).decode()
        draft.clear()
        row = "  ↳ [Message from the agent site/lead, through Olo Agent Armada; id " + mid + "]"
        if mode == "startup":
            Path("first").write_text(row)
            draw("• Queued follow-up inputs\n" + row + "\n    shift+← edit last queued message\n\n" + composer())
        else:
            draw("• Working (1s • esc to interrupt)\n\n• Messages to be submitted after next tool call\n" +
                 row + "\n\n• Queued follow-up inputs\n  ↳ Save the seeds\n    shift+← edit last queued message\n\n" + composer())
        continue
    if mode != "prompt":
        continue
    if key == b"\x7f":
        del draft[-1:]
        prompt()
    elif key == b"2" and not draft:
        draft.extend(key)
        prompt()
    elif b"\r" in key:
        draft.clear()
        prompt()
"#;

struct CodexWaitPty {
    eng: Arc<ArmadaEngine>,
    dir: TestDir,
}

enum Opening {
    Prompt,
    WithRule,
    Menu,
}

struct HeldDelivery<'a>(&'a deliver::AgentHold);
impl Drop for HeldDelivery<'_> {
    fn drop(&mut self) {
        self.0.let_go();
    }
}

impl CodexWaitPty {
    fn new(cli: CliKind, auto_approve: bool, menu: &str, custom_keys: bool) -> Self {
        Self::launch(cli, auto_approve, menu, custom_keys, Opening::Prompt)
    }

    fn launch(cli: CliKind, auto_approve: bool, menu: &str, custom_keys: bool, opening: Opening) -> Self {
        let dir = short_test_dir("ow");
        let work = dir.join("work");
        let home = dir.join("home");
        let run = dir.join("run");
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&run).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let prompt = if cli == CliKind::Claude { CLAUDE_PROMPT.lines().skip(4).collect::<Vec<_>>().join("\n").replace("half typed words, theirs", "") } else { PROMPT.trim().into() };
        std::fs::write(work.join("prompt"), prompt).unwrap();
        std::fs::write(work.join("menu"), menu).unwrap();
        if matches!(opening, Opening::Menu) {
            std::fs::write(work.join("opening"), "").unwrap();
        }
        let eng = ArmadaEngine::open_in(dir.join("state"), dir.join("daemon"), home, "dana".into(), run).unwrap();
        eng.db.upsert_tree(&serde_json::from_value(serde_json::json!({"tree_id": "site", "name": "Site", "root_cwd": work, "owner_role_handle": "lead"})).unwrap()).unwrap();
        let fake = write_fake_script(&work, "fake", FAKE_CODEX);
        eng.agy_auth.override_cli(cli, fake);
        let mut lead = AgentManifest::minimal("site", "lead", CliKind::Codex, work.to_string_lossy());
        lead.role = Some("lead".into());
        eng.db.upsert_agent(&lead).unwrap();
        let mut manifest = AgentManifest::minimal("site", "builder", cli, work.to_string_lossy());
        manifest.parent_handle = Some("lead".into());
        if cli == CliKind::Codex {
            manifest.model = Some("gpt-6.3-astra".into());
            manifest.effort = Some(Effort::XHigh);
        }
        manifest.policy.allow_token_pool = false;
        if matches!(opening, Opening::WithRule) {
            manifest.policy.auto_allow.push(olo_armada_proto::AllowRule { command_prefix: Some("make ".into()), ..Default::default() });
        }
        manifest.policy.auto_approve = auto_approve;
        manifest.policy.auto_approve_after_secs = 1;
        let codex_home = dir.join("codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        if custom_keys {
            std::fs::write(codex_home.join("config.toml"), REMAP_ACCEPT).unwrap();
        }
        manifest.env.insert("CODEX_HOME".into(), codex_home.to_string_lossy().into_owned());
        let rig = Self { eng, dir };
        let reply = ask(&rig.eng, &CallerContext::operator(), Request::AgentUpsert { manifest, start_now: true });
        assert!(reply.ok, "{:?}", reply.error);
        rig
    }

    fn draw(&self, mode: &str) {
        // Publish a whole command to the foreground program.
        let work = self.dir.join("work");
        let mut file = std::fs::File::create(work.join("command")).unwrap();
        file.write_all(mode.as_bytes()).unwrap();
        std::fs::rename(work.join("command"), work.join("next")).unwrap();
    }

    fn state(&self) -> AgentState {
        self.eng.db.get_agent("site", "builder").unwrap().state
    }

    fn agent_view(&self) -> olo_armada_proto::AgentView {
        let reply = ask(&self.eng, &CallerContext::operator(), Request::AgentList { tree_id: Some("site".into()), tag: None, include_screens: false });
        let Some(ResponseData::Agents(agents)) = reply.data else { panic!("expected the agent: {:?}", reply.error) };
        agents.into_iter().find(|agent| agent.handle == "builder").unwrap()
    }

    fn question(&self, mode: &str) -> String {
        self.draw(mode);
        until("Codex asked its question", HANG_GUARD_SECS, &|| matches!(self.state(), AgentState::WaitingQuestion(_) | AgentState::QueuedQuestion(_)));
        match self.state() {
            AgentState::WaitingQuestion(q) | AgentState::QueuedQuestion(q) => q.question_id,
            state => panic!("{state:?}"),
        }
    }

    fn answer(&self, question_id: &str, answer: &str) -> RpcReply {
        ask(&self.eng, &agent_caller(&self.eng, "site", "lead"), Request::AnswerQuestion {
            tree_id: "site".into(), handle: "builder".into(), question_id: question_id.into(), answer: answer.into(),
        })
    }

    fn count(&self) -> u64 {
        self.agent_view().codex_wait_menu_dismissals
    }

    fn rate_limit_count(&self) -> u64 {
        // Read the same field as `oa agent show --json`, including older daemons.
        serde_json::to_value(self.agent_view()).unwrap()["codex_rate_limit_keeps"].as_u64().unwrap_or(0)
    }

    fn keys(&self) -> Vec<u8> {
        std::fs::read(self.dir.join("work/keys")).unwrap_or_default()
    }

    fn all_queued_bytes(&self) -> Vec<u8> {
        let barrier = self.dir.join("work/barrier");
        if barrier.exists() {
            std::fs::remove_file(&barrier).unwrap();
        }
        self.draw("barrier");
        until("the foreground program acknowledged all queued bytes", HANG_GUARD_SECS, &|| barrier.exists());
        self.keys()
    }

    fn visible(&self, expected: impl Fn(&str) -> bool) -> bool {
        self.eng.ptys.get("site", "builder").is_some_and(|pty| expected(&pty.active_bottom_text(u16::MAX)))
    }

    fn wait_for_redraw_check(&self) {
        for _ in 0..2 {
            let at = self.eng.monitor_heartbeat_ms.load(Ordering::Relaxed);
            until("the watcher checked the redrawn menu", HANG_GUARD_SECS, &|| self.eng.monitor_heartbeat_ms.load(Ordering::Relaxed) != at);
        }
    }

    fn type_choice(&self, writer: Option<&str>, seq: u64, bytes: &[u8]) -> RpcReply {
        let keys = vec![super::super::codex_wait::key("2", "2")];
        let request = Request::PtyInput { tree_id: "site".into(), handle: "builder".into(), bytes: bytes.to_vec(), writer: writer.map(str::to_owned), seq, typed: true, pty_id: None, keys };
        ask(&self.eng, &person("dana"), request)
    }

    // When the test checks a synchronous receipt, let the sender
    // claim the inbox before the watcher can drain it.
    fn hold_watcher(&self) -> impl Drop + '_ {
        let hold = &self.eng.look_hold;
        hold.hold(("site".into(), "builder".into()));
        let watch = HeldDelivery(hold);
        assert!(hold.reached(HANG_GUARD_SECS));
        watch
    }

    fn send(&self, text: &str) -> SendReceipt {
        let reply = ask(
            &self.eng,
            &person("dana"),
            Request::Send {
                selector: TargetSelector { tree_id: "site".into(), handles: vec!["builder".into()], ..Default::default() },
                envelope: from_lead(),
                text: text.into(),
                pin: false,
                place: None,
                about: None,
                files: Vec::new(),
            },
        );
        let Some(ResponseData::Receipts(mut receipts)) = reply.data else { panic!("expected a receipt: {:?}", reply.error) };
        receipts.remove(0)
    }

    fn close_picker_before_reading_key(&self, mode: &str) {
        let gate = self.dir.join("work/read-key");
        self.draw(mode);
        until("the picker closed before the shortcut was read", HANG_GUARD_SECS, &|| gate.exists() && self.visible(|screen| screen.contains("Ask Codex to do anything")));
        self.wait_for_redraw_check();
        assert_eq!(self.count(), 0, "the watcher counted a shortcut Codex hasn't read");
        std::os::unix::net::UnixStream::connect(gate).unwrap();
    }

    fn rate_limit_notices(&self, outcome: &str) -> usize {
        events_of(&self.eng, EventKind::DaemonNotice).iter().filter(|event| event.payload["codex_rate_limit_menu"] == outcome).count()
    }

    fn check_persons_rate_limit_question(&self, outcome: &str, expected_keys: &[u8]) {
        until("Armada left the menu to a person", HANG_GUARD_SECS, &|| self.rate_limit_notices(outcome) > 0);
        self.wait_for_redraw_check();
        let agent = self.agent_view();
        let AgentState::WaitingQuestion(question) = agent.state else { panic!("{outcome} should be a terminal question, got {:?}", agent.state) };
        assert_eq!(question.dialog.as_deref(), Some(olo_armada_proto::CODEX_RATE_LIMIT_SWITCH_DIALOG));
        assert!(question.options.is_empty());
        let lead = agent_caller(&self.eng, "site", "lead");
        let asked = ask(
            &self.eng,
            &lead,
            Request::Wait { tree_id: "site".into(), handles: vec!["builder".into()], waits_for: vec![olo_armada_proto::WaitFor::Asking], timeout_secs: 0, peek: true },
        );
        let Some(ResponseData::Waited(waited)) = asked.data else { panic!("expected a wait result: {:?}", asked.error) };
        assert_eq!(waited.happenings.len(), 1);
        assert_eq!(waited.happenings[0].question.as_ref(), Some(&question));

        for request in [
            Request::SendKey { tree_id: "site".into(), handle: "builder".into(), key: "enter".into() },
            Request::AnswerQuestion { tree_id: "site".into(), handle: "builder".into(), question_id: question.question_id.clone(), answer: "1".into() },
        ] {
            let reply = ask(&self.eng, &lead, request);
            assert_eq!(reply.error_code.as_deref(), Some("persons_dialog"), "{:?}", reply.error);
        }

        self.draw("rate-drawing");
        self.eng.turn_clock(2_000);
        self.wait_for_redraw_check();
        self.draw("menu");
        self.wait_for_redraw_check();
        let agent = self.agent_view();
        assert!(agent.auto_approve && agent.auto_answer.is_none());
        assert_eq!(agent.state, AgentState::WaitingQuestion(question));
        assert_eq!(events_of(&self.eng, EventKind::QuestionNeeded).len(), 1);
        assert_eq!(self.rate_limit_notices(outcome), 1);
        assert_eq!(self.all_queued_bytes(), expected_keys);
    }
}

impl Drop for CodexWaitPty {
    fn drop(&mut self) {
        let _ = ask(&self.eng, &CallerContext::operator(), Request::AgentStop { tree_id: "site".into(), handle: "builder".into(), tree_subtree: false });
    }
}

fn faster_model_snapshot() -> &'static str {
    SNAPSHOT.split_once("\n---\n").unwrap().1
}

fn astra_at_prompt() -> CodexWaitPty {
    let rig = CodexWaitPty::new(CliKind::Codex, false, LIMIT, false);
    until("the original composer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
    for name in ["astra", "back", "slash-model", "models", "efforts", "more", "select-ultra", "ultra"] {
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../agent-screen/tests/fixtures/codex-0.177.1-{name}.txt"));
        std::fs::copy(source, rig.dir.join("work").join(name)).unwrap();
    }
    rig.draw("effort");
    until("the Astra footer", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("GPT-6.3-Astra xhigh")));
    rig
}

#[test]
fn an_incomplete_ultra_picker_returns_to_the_prompt_before_the_next_message() {
    let rig = astra_at_prompt();
    // The first two screens match, but this account has no More reasoning entry.
    let path = rig.dir.join("work/efforts");
    let menu = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, menu.lines().filter(|l| !l.contains("More reasoning")).collect::<Vec<_>>().join("\n")).unwrap();
    let r = ask(&rig.eng, &CallerContext::operator(), Request::VerbSetEffort { tree_id: "site".into(), handle: "builder".into(), effort: Effort::Ultra });
    assert!(matches!(r.data, Some(ResponseData::Verb(ref result)) if !result.applied));
    assert_eq!(rig.agent_view().effort, Some(Effort::Ultra));
    assert_eq!(rig.keys(), b"/model\r\r\x1b\x1b");
    assert!(rig.visible(|s| super::super::codex_wait::may_paste(s, s)));
    rig.send("Check the totals.");
    until("the next message reached the empty composer", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r") && kept_ids(&rig.eng, "builder").is_empty());
    assert!(String::from_utf8_lossy(&rig.keys()).contains("Check the totals."));
}

#[test]
fn codex_changes_effort_only_at_an_empty_prompt_and_keeps_it_for_restart() {
    let rig = astra_at_prompt();
    let set = |effort| {
        let r = ask(&rig.eng, &CallerContext::operator(), Request::VerbSetEffort { tree_id: "site".into(), handle: "builder".into(), effort });
        let Some(ResponseData::Verb(result)) = r.data else { panic!("{:?}", r.error) };
        assert!(result.supported);
        assert_eq!(rig.agent_view().effort, Some(effort));
        result
    };
    for level in [Effort::Persistent, Effort::Ultra, Effort::Max] {
        let result = set(level);
        assert!(result.applied, "{result:?} {:?}", rig.keys());
        assert_eq!(result.effective_effort, Some(level));
        assert_eq!(rig.agent_view().shown_effort(), Some(level));
        assert!(!rig.agent_view().restart_pending);
    }
    let sent = rig.keys();
    assert_eq!(sent, b"\x1b[1;2A/model\r\r6\x1b[Bs\x1b[1;2B");
    rig.draw("working");
    until("the agent is busy", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
    let result = set(Effort::High);
    assert!(!result.applied && rig.agent_view().restart_pending);
    assert_eq!(rig.all_queued_bytes(), sent);
}

#[test]
fn codex_takes_the_effort_saved_while_busy_or_stopped_on_its_next_start() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, LIMIT, false);
    let lead = agent_caller(&rig.eng, "site", "lead");
    let args = rig.dir.join("work/start-effort");
    let stop = || {
        let reply = ask(&rig.eng, &lead, Request::AgentStop { tree_id: "site".into(), handle: "builder".into(), tree_subtree: false });
        assert!(reply.ok, "{:?}", reply.error);
        std::fs::remove_file(&args).unwrap();
    };
    let start = |expected: &str| {
        let reply = ask(&rig.eng, &lead, Request::AgentStart { tree_id: "site".into(), handle: "builder".into() });
        assert!(reply.ok, "{:?}", reply.error);
        until("Codex started with the saved entry", HANG_GUARD_SECS, &|| args.exists() && matches!(rig.state(), AgentState::Idle));
        assert_eq!(std::fs::read_to_string(&args).unwrap(), expected);
    };
    let set = |effort| {
        let r = ask(&rig.eng, &lead, Request::VerbSetEffort { tree_id: "site".into(), handle: "builder".into(), effort });
        let Some(ResponseData::Verb(result)) = r.data else { panic!("{:?}", r.error) };
        assert!(result.supported && !result.applied);
        assert_eq!(rig.agent_view().effort, Some(effort));
    };
    let assist = |handle: &str, effort: &str| {
        ask(
            &rig.eng,
            &lead,
            Request::AgentSetAdvanced {
                tree_id: "site".into(),
                handle: handle.into(),
                keep_going_message: None,
                model: Some("gpt-6.3-astra".into()),
                effort: Some(effort.into()),
                allow_token_pool: None,
                keep_going_after_minutes: None,
                keep_going_in_a_row: None,
                auto_approve_after_secs: None,
                kept_prompt: None,
            },
        )
    };
    until("Codex at rest", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
    rig.draw("working");
    until("Codex at work", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
    set(Effort::Medium);
    assert!(rig.agent_view().restart_pending);
    assert!(rig.all_queued_bytes().is_empty());
    stop();
    start("model_reasoning_effort=\"medium\"");
    stop();
    set(Effort::Ultra);
    start("model_reasoning_effort=\"ultra\"");
    assert!(assist("lead", "low").ok);
    assert!(!assist("builder", "made-up").ok);
    assert!(assist("builder", "persistent").ok);
    assert!(rig.agent_view().restart_pending);
    stop();
    start("model_reasoning_effort=\"persistent\"");
    assert!(assist("builder", "default").ok);
    assert!(rig.agent_view().restart_pending);
    stop();
    start("default");
}

// Codex 0.177.4 on a local model. The queue can appear before the rollout
// exists. During a tool call the interrupt hint can outlast the spinner.
#[test]
fn codex_early_idle_queue_and_progress_do_not_finish_the_turn() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, "", false);
    until("Codex at its first prompt", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
    rig.draw("working");
    until("Codex working", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
    let before = events_of(&rig.eng, EventKind::AgentIdle).len();
    let queue = "• Working (1s • esc to interrupt)\n\n• Queued follow-up inputs\n  ↳ Count the cards for Sam.\n    shift+← edit last queued message\n";
    std::fs::write(rig.dir.join("work/menu"), queue).unwrap();
    rig.draw("quote");
    until("the queue above the composer", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("edit last queued message")));
    rig.wait_for_redraw_check();

    let busy = PROMPT.trim().replace("? for shortcuts", "esc to interrupt");
    std::fs::write(rig.dir.join("work/menu"), busy).unwrap();
    rig.draw("progress");
    until("only the interrupt hint remains", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("← for agents · esc to interrupt") && !s.contains("Queued follow-up")));
    rig.wait_for_redraw_check();
    assert_eq!(events_of(&rig.eng, EventKind::AgentIdle).len(), before, "the queue or the interrupt footer woke a wait");
    check_codex_turn_end(&rig);
}

#[test]
fn codex_early_idle_a_late_record_still_holds_the_open_turn() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, "", false);
    until("Codex at its first prompt", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
    // A screen end was already reported before Codex named its record.
    rig.draw("working");
    until("Codex working", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
    rig.draw("prompt");
    until("a screen end", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
    check_codex_turn_end(&rig);
}

fn check_codex_turn_end(rig: &CodexWaitPty) {
    let eng = &rig.eng;
    rig.draw("working");
    until("the spinner", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Working (1s")) && matches!(rig.state(), AgentState::Working));
    let before = events_of(eng, EventKind::AgentIdle).len();
    let id = "0193a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e";
    let path = rig.dir.join(format!("codex/sessions/2026/12/13/rollout-2026-12-13T12-00-00-{id}.jsonl"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(file, "{}", serde_json::json!({"type":"session_meta","payload":{"id":id,"cwd":rig.dir.join("work")}})).unwrap();
    writeln!(file, "{}", serde_json::json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"cards"}})).unwrap();
    let report = serde_json::json!({"hook_event_name":"SessionStart","source":"startup","session_id":id,"transcript_path":path});
    let hook = ask(eng, &agent_caller(eng, "site", "builder"), Request::AgentHook { harness: CliKind::Codex, report });
    assert!(hook.ok, "{:?}", hook.error);
    until("Codex named the rollout", HANG_GUARD_SECS, &|| eng.db.get_agent("site", "builder").unwrap().lineage.conversation_id.as_deref() == Some(id));

    let answer = "There are four cards.";
    for (phase, text) in [("commentary", "I will count the cards."), ("final_answer", answer)] {
        let item = serde_json::json!({"type":"message","role":"assistant","phase":phase,"content":[{"type":"output_text","text":text}]});
        writeln!(file, "{}", serde_json::json!({"type":"response_item","payload":item})).unwrap();
        rig.draw("prompt");
        until("the composer without the spinner", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("? for shortcuts") && !s.contains("Working (1s")));
        rig.wait_for_redraw_check();
        assert_eq!(events_of(eng, EventKind::AgentIdle).len(), before, "{phase} woke a wait before task_complete");
        rig.draw("working");
        until("the spinner again", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Working (1s")));
    }
    writeln!(file, "{}", serde_json::json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"cards","last_agent_message":answer}})).unwrap();
    rig.draw("prompt");
    until("one completed turn", HANG_GUARD_SECS, &|| events_of(eng, EventKind::AgentIdle).len() > before);
    rig.wait_for_redraw_check();
    let ends = events_of(eng, EventKind::AgentIdle);
    assert_eq!(ends.len(), before + 1);
    assert_eq!(ends[before].last_message.as_deref(), Some(answer));
}

const SLOW_MENU: &str = "Taking longer than expected...
  1. Switch to a faster model
› 2. Keep waiting";

#[test]
fn codex_slow_menu_words_in_a_reply_do_not_hold_a_message() {
    let reply = "• The API rebuild is taking longer than expected.

◦ Working (12s • esc to interrupt) · 1 background terminal running";
    let rig = CodexWaitPty::new(CliKind::Codex, false, reply, false);
    rig.draw("quote");
    until("the reply above the composer", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("background terminal") && s.contains("Ask Codex to do anything")));
    rig.wait_for_redraw_check();
    let state = rig.state();
    let message = "Check the rebuild for Sam.";
    let receipt = rig.send(message);
    assert_eq!(state, AgentState::Working, "{receipt:?}");
    assert_ne!(receipt.status, DeliveryStatus::HeldWaitingApproval);
    until("the message reached Codex", HANG_GUARD_SECS, &|| String::from_utf8_lossy(&rig.keys()).contains(message));
}

#[test]
fn codex_slow_menu_uses_only_the_choices_under_its_heading() {
    let screen = format!("• Kim asked about the slow menu.\n  1. Keep waiting\n  2. Switch to a faster model\n\n{SLOW_MENU}");
    let rig = CodexWaitPty::new(CliKind::Codex, false, &screen, false);
    rig.draw("menu");
    until("the slow menu", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::SlowResponseMenu { .. }));
    let action = Request::SlowMenuAction { tree_id: "site".into(), handle: "builder".into(), keep_waiting: true };
    let reply = ask(&rig.eng, &agent_caller(&rig.eng, "site", "lead"), action);
    assert!(reply.ok, "{reply:?}");
    assert_eq!(rig.all_queued_bytes(), b"2\r");
}

#[test]
fn codex_slow_menu_action_cannot_type_into_the_returned_composer() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, SLOW_MENU, false);
    rig.draw("menu");
    until("the slow menu", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::SlowResponseMenu { .. }));
    // Hold the watch on the old menu while the PTY redraws.
    let watch = rig.hold_watcher();
    let switch = || {
        let action = Request::SlowMenuAction { tree_id: "site".into(), handle: "builder".into(), keep_waiting: false };
        ask(&rig.eng, &agent_caller(&rig.eng, "site", "lead"), action)
    };
    std::fs::write(rig.dir.join("work/menu"), "Taking longer than expected...\n1. Keep waiting\n2. Switch to a faster model").unwrap();
    rig.draw("menu");
    until("the choices traded places", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("1. Keep waiting")));
    assert_eq!(switch().error_code.as_deref(), Some("no_slow_menu"));
    assert!(rig.all_queued_bytes().is_empty());
    rig.draw("prompt");
    until("the composer replaced the menu", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Ask Codex to do anything") && !s.contains("Keep waiting")));
    let reply = switch();
    let bytes = rig.all_queued_bytes();
    assert_eq!(reply.error_code.as_deref(), Some("no_slow_menu"), "typed {bytes:?}");
    assert!(bytes.is_empty());
    assert!(matches!(rig.state(), AgentState::SlowResponseMenu { .. }));
    drop(watch);
    rig.wait_for_redraw_check();
    assert!(!matches!(rig.state(), AgentState::SlowResponseMenu { .. }));
}

#[test]
fn codex_faster_model_keeps_messages_until_the_picker_closes() {
    for auto_approve in [false, true] {
        let rig = CodexWaitPty::new(CliKind::Codex, auto_approve, faster_model_snapshot(), false);
        until("Codex at its composer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
        rig.draw("drawing");
        until("the watcher saw the picker before its footer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working | AgentState::WaitingQuestion(_)));
        assert!(matches!(rig.state(), AgentState::Working));
        assert_eq!(rig.all_queued_bytes(), b"");
        rig.draw("menu");
        until("Codex read its shortcut", HANG_GUARD_SECS, &|| !rig.keys().is_empty() && matches!(rig.state(), AgentState::Working));
        assert_eq!(rig.keys(), b"2");
        assert!(matches!(rig.state(), AgentState::Working));
        let receipt = rig.send("Continue the report.");
        assert_eq!(receipt.kept_because, Some(KeptBecause::CodexWaitMenu));
        assert!(kept_ids(&rig.eng, "builder").contains(&receipt.msg_id));
        let queued = rig.eng.db.list_undelivered_inbox("site", "builder").unwrap();
        assert_eq!(queued[0].kept_because, Some(KeptBecause::CodexWaitMenu));
        assert_eq!(rig.keys(), b"2");

        rig.draw("prompt");
        until("the kept message reaches the composer", HANG_GUARD_SECS, &|| rig.keys().contains(&b'\r'));
        let keys = rig.keys();
        assert!(keys.starts_with(b"2") && keys.ends_with(b"\r"), "{keys:?}");
        assert_eq!(keys.iter().filter(|&&key| key == b'\r').count(), 1, "{keys:?}");
        assert!(String::from_utf8_lossy(&keys).contains("Continue the report."));
        assert!(!keys.contains(&0x1b));
        until("dismissal in the agent list", HANG_GUARD_SECS, &|| rig.count() == 1);
        rig.draw("menu");
        until("shortcut for the next picker", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r2"));
        rig.draw("prompt");
        until("the second dismissal in the agent list", HANG_GUARD_SECS, &|| rig.count() == 2);
        for kind in [EventKind::QuestionNeeded, EventKind::ApprovalNeeded] {
            assert!(events_of(&rig.eng, kind).is_empty(), "{kind:?}");
        }
        let notices = events_of(&rig.eng, EventKind::DaemonNotice);
        assert!(notices.iter().all(|event| event.payload["conversation_unsure"] == true), "{notices:?}");
    }
}

#[test]
fn codex_faster_model_changed_words_get_no_key() {
    let changed = faster_model_snapshot().replace("handling", "solving");
    let rig = CodexWaitPty::new(CliKind::Codex, true, &changed, false);
    rig.draw("menu");
    until("changed menu left as a question", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::WaitingQuestion(_)) || !rig.keys().is_empty());
    assert_eq!(rig.all_queued_bytes(), b"");
    assert_eq!(rig.count(), 0);
}

#[test]
fn quiet_start_disables_updates_and_surveys_for_claude_only() {
    let mut switches = Vec::new();
    for cli in [CliKind::Claude, CliKind::Pi, CliKind::Antigravity, CliKind::Codex] {
        let rig = CodexWaitPty::new(cli, false, "", false);
        until("the stand-in drew its first prompt", HANG_GUARD_SECS, &|| rig.visible(|s| !s.trim().is_empty()));
        switches.push(std::fs::read_to_string(rig.dir.join("work/suppressed")).unwrap());
    }
    assert_eq!(switches, ["DISABLE_AUTOUPDATER CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY", "", "", ""]);
}

// Handwritten from the Codex 0.177.1 picker. No installer command.
const OFFER: &str = "  Update available · 0.177.1 → 0.177.3\n\n› 1. Update now\n  2. Skip\n  3. Skip until next version\n\n  enter continue · esc skip";

#[test]
fn quiet_start_skips_the_codex_picker_once_with_escape() {
    let changed = OFFER.replace("2. Skip", "2. Skip and restart");
    let rig = CodexWaitPty::launch(CliKind::Codex, true, &changed, false, Opening::Menu);
    until("the changed offer", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Skip and restart")));
    rig.wait_for_redraw_check();
    assert_eq!(rig.all_queued_bytes(), b"");
    let short = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-update-short.txt");
    std::fs::write(rig.dir.join("work/menu"), short).unwrap();
    rig.draw("menu");
    until("the clipped picker", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("esc skip") && !s.contains("2. Skip")));
    rig.wait_for_redraw_check();
    assert_eq!(rig.all_queued_bytes(), b"");
    std::fs::write(rig.dir.join("work/menu"), OFFER).unwrap();
    rig.draw("menu");
    until("the complete picker", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("esc skip") && s.contains("2. Skip")));
    rig.wait_for_redraw_check();
    assert_eq!(rig.all_queued_bytes(), b"\x1b");
    let receipt = rig.send("Check the totals.");
    assert_eq!(receipt.kept_because, Some(KeptBecause::PersonsDialog));
    let narrow = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-update-narrow.txt");
    std::fs::write(rig.dir.join("work/menu"), narrow).unwrap();
    rig.draw("menu");
    until("the redrawn picker", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("› 3.")));
    rig.wait_for_redraw_check();
    assert_eq!(rig.all_queued_bytes(), b"\x1b");
    rig.draw("prompt");
    until("delivery after the picker closed", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r") && kept_ids(&rig.eng, "builder").is_empty());
    let sent = rig.all_queued_bytes();
    assert_eq!(String::from_utf8_lossy(&sent).matches("Check the totals.").count(), 1);
}

/// Codex ignores a pasted answer here. The Return after it would accept
/// the highlighted “Update now” for everyone using this installation.
#[test]
fn after_the_first_prompt_only_a_person_can_answer_codexs_update_offer() {
    let menu = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-update.txt");
    let narrow = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-update-narrow.txt");
    let short = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-update-short.txt");
    let rig = CodexWaitPty::new(CliKind::Codex, true, menu, false);
    let eng = &rig.eng;
    eng.hold_clock();
    let lead = agent_caller(eng, "site", "lead");
    let dana = person("dana");
    let assist = ask(eng, &lead, Request::AgentSetAssist {
        tree_id: "site".into(), handle: "builder".into(), keep_going: Some(true), auto_approve: None,
        full_permissions: None, keep_going_message: None, account_mcp: None,
    });
    assert!(assist.ok, "{:?}", assist.error);
    until("the first prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Ask Codex to do anything")));
    rig.wait_for_redraw_check();
    rig.draw("offer");
    until("the update picker", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Update available")));
    rig.wait_for_redraw_check();
    let AgentState::WaitingQuestion(q) = rig.state() else { panic!("expected the update offer, got {:?}", rig.state()) };
    let answer = || Request::AnswerQuestion { tree_id: "site".into(), handle: "builder".into(), question_id: q.question_id.clone(), answer: "2".into() };
    let esc = || Request::SendKey { tree_id: "site".into(), handle: "builder".into(), key: "esc".into() };
    for request in [
        answer(),
        esc(),
        Request::Approve { tree_id: "site".into(), handle: "builder".into(), approval_id: "old".into(), choice_index: 1, allow_mode_change: false, reason: None },
        Request::SlowMenuAction { tree_id: "site".into(), handle: "builder".into(), keep_waiting: true },
        Request::VerbCompact { tree_id: "site".into(), handle: "builder".into() },
        Request::VerbSetEffort { tree_id: "site".into(), handle: "builder".into(), effort: Effort::High },
    ] {
        let reply = ask(eng, &lead, request);
        assert_eq!(reply.error_code.as_deref(), Some("persons_dialog"), "{reply:?}");
    }
    let refused = ask(eng, &dana, answer());
    assert_eq!(refused.error_code.as_deref(), Some("persons_dialog"), "{refused:?}");
    assert_eq!(q.dialog.as_deref(), Some("codex_update_offer"));
    assert!(q.options.is_empty());
    let receipt = rig.send("Check the totals.");
    assert_eq!(receipt.kept_because, Some(KeptBecause::PersonsDialog));
    for picker in [narrow, short] {
        std::fs::write(rig.dir.join("work/menu"), picker).unwrap();
        rig.draw("offer");
        until("the resized picker", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("esc skip") && s.contains("› 3.") == (picker == narrow)));
        eng.turn_clock(10_000);
        rig.wait_for_redraw_check();
        assert_eq!(rig.state(), AgentState::WaitingQuestion(q.clone()));
    }
    let view = rig.agent_view();
    assert!(view.auto_approve && view.keep_going && view.auto_answer.is_none());
    assert_eq!(view.state, AgentState::WaitingQuestion(q));
    assert_eq!(events_of(eng, EventKind::QuestionNeeded).len(), 1);
    assert_eq!(rig.all_queued_bytes(), b"");

    let skipped = ask(eng, &dana, esc());
    assert!(skipped.ok, "{:?}", skipped.error);
    eng.turn_clock(deliver::PERSON_TYPING.as_millis() as i64);
    until("the kept message reached the prompt", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r") && kept_ids(eng, "builder").is_empty());
    let keys = rig.all_queued_bytes();
    assert!(keys.starts_with(b"\x1b"), "{keys:?}");
    assert_eq!(String::from_utf8_lossy(&keys).matches("Check the totals.").count(), 1);
    rig.draw("quote");
    until("the quoted offer over a prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Update available") && s.contains("Ask Codex to do anything")));
    rig.wait_for_redraw_check();
    assert_eq!(rig.state(), AgentState::Idle);
    assert_eq!(events_of(eng, EventKind::QuestionNeeded).len(), 1);
}

#[test]
fn codex_rate_limit_keeps_the_model_and_delivers_the_waiting_message() {
    for (auto_approve, menu) in [(false, LIMIT), (true, LIMIT_NO_FOOTER), (false, WRAPPED_LIMIT.split_once("\n---\n").unwrap().1)] {
        let rig = CodexWaitPty::new(CliKind::Codex, auto_approve, menu, false);
        // This fixture leaves menus open until told to close them.
        rig.eng.hold_clock();
        until("Codex at its composer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
        rig.draw("rate-drawing");
        until("the watcher saw the rate-limit menu before choice 3", HANG_GUARD_SECS, &|| !matches!(rig.state(), AgentState::Idle));
        assert!(matches!(rig.state(), AgentState::Working), "{:?}", rig.state());
        let first = rig.send("Continue the report.");
        assert_eq!(first.kept_because, Some(KeptBecause::CodexWaitMenu));
        assert_eq!(rig.all_queued_bytes(), b"");

        for answers in 1..=2 {
            rig.draw("menu");
            until("the rate-limit shortcut reached Codex", HANG_GUARD_SECS, &|| rig.keys().last() == Some(&b'2'));
            if answers == 1 {
                assert_eq!(rig.keys(), b"2");
            }
            let receipt = rig.send("Check the totals too.");
            assert_eq!(receipt.kept_because, Some(KeptBecause::CodexWaitMenu));
            assert_eq!(rig.all_queued_bytes().last(), Some(&b'2'));
            rig.draw("prompt");
            until("the rate-limit choice was recorded in Activity", HANG_GUARD_SECS, &|| rig.rate_limit_notices("kept_model") == answers);
            until("the held messages reached the composer", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r") && kept_ids(&rig.eng, "builder").is_empty());
            turned_until(&rig.eng, "the watcher confirmed delivery of the held messages", &|| {
                events_of(&rig.eng, EventKind::MessageGiven)
                    .iter()
                    .filter_map(|event| event.payload["msg_ids"].as_array())
                    .any(|ids| ids.iter().any(|id| id.as_str() == Some(&receipt.msg_id)) && (answers == 2 || ids.iter().any(|id| id.as_str() == Some(&first.msg_id))))
            });
        }
        let keys = rig.keys();
        let written = String::from_utf8_lossy(&keys);
        assert!(written.starts_with('2') && written.contains("\r2"), "{written:?}");
        assert_eq!(written.matches("Continue the report.").count(), 1, "{written:?}");
        assert_eq!(written.matches("Check the totals too.").count(), 2, "{written:?}");
        assert_eq!(keys.iter().filter(|&&key| key == b'\r').count(), 2, "{keys:?}");
        assert!(events_of(&rig.eng, EventKind::QuestionNeeded).is_empty());
        assert_eq!(rig.count(), 0);
        assert_eq!(rig.rate_limit_count(), 2);
        let reply = ask(
            &rig.eng,
            &person("dana"),
            Request::ActivityList {
                tree_id: "site".into(),
                kinds: vec![olo_armada_proto::activity::ActivityKind::Agent],
                archived: false,
                before_seq: None,
                limit: 0,
                news_after: None,
                sort: None,
                skip: 0,
            },
        );
        let Some(ResponseData::Activity(page)) = reply.data else { panic!("expected Activity: {:?}", reply.error) };
        let notices = events_of(&rig.eng, EventKind::DaemonNotice);
        let confirmed = notices.iter().filter(|event| event.payload["codex_rate_limit_menu"] == "kept_model");
        assert_eq!(confirmed.filter(|event| page.items.iter().any(|item| item.seq == event.seq)).count(), 2);
    }
}

#[test]
fn a_rate_limit_menu_quoted_in_codex_output_is_neither_answered_nor_raised() {
    let diff = format!("• Ran git diff\n  └ diff --git a/menu.txt b/menu.txt\n    +{}", LIMIT_NO_FOOTER.trim().replace('\n', "\n    +"));
    for quote in [diff, format!("• The test printed this menu:\n{LIMIT_NO_FOOTER}")] {
        let rig = CodexWaitPty::new(CliKind::Codex, true, &quote, false);
        rig.draw("working");
        until("Codex at work before its output", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
        rig.draw("quote");
        until("the watcher read the output and composer", HANG_GUARD_SECS, &|| !matches!(rig.state(), AgentState::Working) || !rig.keys().is_empty());
        assert!(rig.visible(|screen| screen.contains("Approaching rate limits") && screen.contains("Ask Codex to do anything")));
        assert_eq!(rig.state(), AgentState::Idle);
        assert_eq!(rig.all_queued_bytes(), b"");
        assert!(events_of(&rig.eng, EventKind::QuestionNeeded).is_empty());
        assert_eq!(rig.rate_limit_count(), 0);
    }
}

#[test]
fn codex_rate_limit_changed_choice_waits_for_terminal_input() {
    let changed = LIMIT.replace("2. Keep current model", "2. Keep current model and hide future reminders");
    let rig = CodexWaitPty::new(CliKind::Codex, true, &changed, false);
    rig.eng.hold_clock();
    rig.draw("menu");
    rig.check_persons_rate_limit_question("changed", b"");
    assert_eq!(rig.send("Continue when ready.").kept_because, Some(KeptBecause::CodexWaitMenu));
    assert_eq!(rig.all_queued_bytes(), b"");
    let writer = Some("test-writer");
    let person_key = rig.type_choice(writer, 1, b"2");
    assert!(person_key.ok, "{:?}", person_key.error);
    assert_eq!(rig.all_queued_bytes(), b"2");
    rig.draw("working");
    until("the question cleared when Codex resumed work", HANG_GUARD_SECS, &|| rig.state() == AgentState::Working);
    assert_eq!(rig.all_queued_bytes(), b"2");

    // Let the watcher see the empty field before the pause ends.
    rig.eng.turn_clock(1_999);
    // A retry and keys without their bytes queue nothing. Neither
    // starts another pause, with or without a numbered writer.
    assert!(rig.type_choice(writer, 1, b"2").ok);
    assert!(rig.type_choice(writer, 2, b"").ok);
    assert!(rig.type_choice(None, 0, b"").ok);
    rig.wait_for_redraw_check();
    assert_eq!(rig.all_queued_bytes(), b"2");
    rig.eng.turn_clock(1);
    rig.wait_for_redraw_check();
    let sent = String::from_utf8(rig.all_queued_bytes()).unwrap();
    assert!(sent.starts_with("2[Message from dana, a person,"), "delivery after the original pause: {sent:?}");
    assert!(sent.ends_with("Continue when ready.\r"));
    assert_eq!(sent.matches("Continue when ready.").count(), 1);
}

/// The menu can disappear before the person's choice reaches the writer.
/// Stop the watcher on each side of the paste and type into the terminal.
#[test]
fn codex_delivery_yields_to_a_key_before_the_paste_or_before_return() {
    for after_paste in [true, false] {
        let changed = LIMIT.replace("2. Keep current model", "2. Keep current model and hide future reminders");
        let rig = CodexWaitPty::new(CliKind::Codex, true, &changed, false);
        rig.eng.hold_clock();
        rig.question("menu");
        let receipt = rig.send("Continue when ready.");
        assert_eq!(receipt.kept_because, Some(KeptBecause::CodexWaitMenu));

        let hold = if after_paste { &rig.eng.submit_hold } else { &rig.eng.typing_hold };
        hold.hold(("site".into(), "builder".into()));
        rig.draw("working");
        let reached = hold.reached(HANG_GUARD_SECS);
        let key = rig.type_choice(None, 0, b"2");
        hold.let_go();
        assert!(reached, "the watcher never tried to deliver the held message");
        assert!(key.ok, "{:?}", key.error);
        rig.wait_for_redraw_check();
        let bytes = rig.all_queued_bytes();
        if after_paste {
            let draft = String::from_utf8(bytes.clone()).unwrap();
            assert!(draft.ends_with("Continue when ready.2"), "{draft:?}");
            assert!(!draft.contains('\r'));
            rig.eng.turn_clock(10_000);
            rig.wait_for_redraw_check();
            assert_eq!(rig.all_queued_bytes(), bytes, "Armada changed the person's draft");
            assert!(events_of(&rig.eng, EventKind::DaemonNotice).iter().any(|e| e.payload["not_taken"] == true && e.payload["msg_ids"][0] == receipt.msg_id));
        } else {
            assert_eq!(bytes, b"2");
            assert_eq!(kept_ids(&rig.eng, "builder"), [receipt.msg_id]);
            rig.eng.turn_clock(2_000);
            until("the next open prompt received the message", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r"));
            let sent = String::from_utf8(rig.all_queued_bytes()).unwrap();
            assert_eq!(sent.matches("Continue when ready.").count(), 1, "{sent:?}");
        }
    }
}

#[test]
fn codex_rate_limit_unverified_shortcut_waits_for_terminal_input() {
    let rig = CodexWaitPty::new(CliKind::Codex, true, LIMIT, true);
    rig.eng.hold_clock();
    rig.draw("menu");
    rig.check_persons_rate_limit_question("unverified_keys", b"");
    rig.draw("prompt");
    until("the question cleared when Codex returned to its prompt", HANG_GUARD_SECS, &|| rig.state() == AgentState::Idle);
}

#[test]
fn codex_rate_limit_menu_that_stays_or_redraws_gets_one_key() {
    let rig = CodexWaitPty::new(CliKind::Codex, true, LIMIT, false);
    rig.eng.hold_clock();
    rig.draw("menu");
    until("the watcher answered the rate-limit menu", HANG_GUARD_SECS, &|| !rig.keys().is_empty() || matches!(rig.state(), AgentState::WaitingQuestion(_)));
    assert_eq!(rig.keys(), b"2");
    // Draw the same menu with the selection moved, as a redraw would.
    let redrawn = LIMIT.replace("› 1.", "  1.").replace("  2.", "› 2.");
    std::fs::write(rig.dir.join("work/menu"), redrawn).unwrap();
    rig.draw("menu");
    until("the rate-limit menu was redrawn", HANG_GUARD_SECS, &|| rig.visible(|screen| screen.contains("› 2. Keep current model")));
    turned_until(&rig.eng, "the menu stayed open after the shortcut", &|| rig.rate_limit_notices("still_open") > 0);
    rig.check_persons_rate_limit_question("still_open", b"2");
    rig.draw("prompt");
    until("the question cleared when Codex took the shortcut late", HANG_GUARD_SECS, &|| rig.state() == AgentState::Idle);
    assert_eq!(rig.all_queued_bytes(), b"2");
    assert_eq!(rig.rate_limit_notices("kept_model"), 0);
}

#[test]
fn codex_faster_model_menu_on_another_harness_gets_no_key() {
    for codex_menu in [faster_model_snapshot(), LIMIT] {
        let menu = format!("· Simmering… (0s · ↓ 23 tokens · thinking)\n\n{codex_menu}");
        let rig = CodexWaitPty::new(CliKind::Claude, true, &menu, false);
        until("Claude at its own composer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
        rig.draw("menu");
        until("the watcher read Claude's menu words", HANG_GUARD_SECS, &|| !matches!(rig.state(), AgentState::Idle));
        assert_eq!(rig.all_queued_bytes(), b"");
        assert_eq!(rig.count(), 0);
        assert_eq!(rig.rate_limit_notices("kept_model"), 0);
    }
}

#[test]
fn codex_faster_model_custom_keys_stay_with_the_person() {
    for custom_at_start in [true, false] {
        let rig = CodexWaitPty::new(CliKind::Codex, true, faster_model_snapshot(), custom_at_start);
        until("Codex at its composer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
        if !custom_at_start {
            std::fs::write(rig.dir.join("codex/config.toml"), REMAP_ACCEPT).unwrap();
        }
        rig.draw("menu");
        until("the picker holds input with custom keys", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
        assert_eq!(rig.send("Wait at this picker.").kept_because, Some(KeptBecause::CodexWaitMenu));
        assert_eq!(rig.all_queued_bytes(), b"");
    }
}

#[test]
fn codex_faster_model_one_stray_digit_is_erased_if_the_picker_closed() {
    let rig = CodexWaitPty::new(CliKind::Codex, true, faster_model_snapshot(), false);
    until("Codex at its empty composer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
    rig.close_picker_before_reading_key("race");
    until("Codex processed Backspace and redrew its empty composer", HANG_GUARD_SECS, &|| {
        rig.keys().len() >= 2 && rig.visible(|screen| screen.contains("Ask Codex to do anything"))
    });
    assert_eq!(rig.all_queued_bytes(), b"2\x7f");
    assert!(std::fs::read(rig.dir.join("work/composer")).unwrap().is_empty());
    assert_eq!(rig.count(), 0);
}

#[test]
fn codex_faster_model_leaves_the_composer_after_a_persons_key() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, faster_model_snapshot(), false);
    until("Codex at its empty composer", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle));
    rig.close_picker_before_reading_key("race-held");
    until("Codex read its shortcut", HANG_GUARD_SECS, &|| rig.keys() == b"2");
    // The queue has drained, but the empty frame still predates the read.
    rig.wait_for_redraw_check();
    assert_eq!(rig.count(), 0);
    // Right at the end of a draft leaves its cells and cursor unchanged.
    let right = b"\x1b[C";
    let pressed = ask(
        &rig.eng,
        &person("dana"),
        Request::PtyInput { tree_id: "site".into(), handle: "builder".into(), bytes: right.to_vec(), writer: Some("test-writer".into()), seq: 1, typed: true, pty_id: None, keys: Vec::new() },
    );
    assert!(pressed.ok, "{:?}", pressed.error);
    until("Codex received Dana's key", HANG_GUARD_SECS, &|| rig.keys().len() > right.len());
    rig.draw("prompt");
    until("watcher saw the composer with a draft", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Idle) && rig.visible(|screen| screen.contains("› 2")));
    assert_eq!(rig.all_queued_bytes(), b"2\x1b[C");
    assert_eq!(std::fs::read(rig.dir.join("work/composer")).unwrap(), b"2");
    assert_eq!(rig.count(), 0);
}

// Codex 0.177.1, tui/src/chatwidget/skills.rs and tui_mode_picker.rs.
const ABOVE: &str = "› What comes next?\n\n• Plan\n  1. Compile\n  2. Test\n  Background task 12s\n\n";
const SKILLS: &str = "  Skills\n  Choose an action\n\n› 1. List skills\n  2. Enable/Disable Skills\n\n  enter select · esc back";
const MODE: &str = "  TUI mode for next launch\n\n› 1. Scrollback (current)\n  2. Fullscreen\n\n  Restart to apply. Launch overrides still apply.\n  enter select · esc back";

#[test]
fn a_lead_answers_the_visible_codex_list_and_leaves_the_next_one_alone() {
    let screen = format!("{ABOVE}{SKILLS}");
    assert!(olo_agent_screen::question_above(olo_agent_screen::Agent::Codex, &screen));
    let rig = CodexWaitPty::new(CliKind::Codex, false, &screen, false);
    let id = rig.question("menu");
    assert!(!rig.answer(&id, "3").ok);
    std::fs::write(rig.dir.join("work/menu"), screen.replace("12s", "13s")).unwrap();
    rig.draw("menu");
    until("a redraw above the menu", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("13s")));
    rig.wait_for_redraw_check();
    assert!(matches!(rig.state(), AgentState::WaitingQuestion(q) if q.question_id == id));
    std::fs::write(rig.dir.join("work/menu"), screen.replace("Enable/Disable Skills", "Other skills")).unwrap();
    rig.draw("menu");
    until("the second list", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Other skills")));
    assert!(!rig.answer(&id, "2").ok);
    rig.wait_for_redraw_check();
    let AgentState::WaitingQuestion(next) = rig.state() else { panic!("{:?}", rig.state()) };
    assert_ne!(next.question_id, id);
    let result = rig.answer(&next.question_id, "2");
    assert!(result.ok, "{result:?}");
    assert_eq!(rig.all_queued_bytes(), b"2");
}

#[test]
fn a_codex_confirmation_needs_the_mark_on_the_same_choice_after_the_move() {
    for (mode, keys) in [("confirm", &b"\x1b[B\r"[..]), ("replace", &b"\x1b[B"[..])] {
        let rig = CodexWaitPty::new(CliKind::Codex, false, &format!("{ABOVE}{MODE}"), false);
        let id = rig.question(mode);
        let result = rig.answer(&id, "Fullscreen");
        assert_eq!(result.ok, mode == "confirm", "{result:?}");
        assert_eq!(rig.all_queued_bytes(), keys);
    }
}

#[test]
fn an_unclear_codex_list_or_a_number_that_names_two_rows_gets_no_key() {
    for menu in ["  Still in the conversation\n› 1. First\n  2. Next\n\n  enter select · esc back", "› Tell me more\n\n  Still in the conversation\n› 1. First\n  2. Next\n\n  enter select · esc back", &SKILLS.replace("List skills", "2")] {
        let rig = CodexWaitPty::new(CliKind::Codex, false, menu, false);
        let id = rig.question("menu");
        let refused = rig.answer(&id, "2");
        assert!(!refused.ok && refused.error.is_some(), "{refused:?}");
        assert!(rig.all_queued_bytes().is_empty());
    }
}

#[test]
fn codex_declines_an_unproved_shortcut_even_if_the_keymap_file_was_removed() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, SKILLS, true);
    let id = rig.question("menu");
    std::fs::remove_file(rig.dir.join("codex/config.toml")).unwrap();
    let result = rig.answer(&id, "2");
    assert!(!result.ok && result.error.is_some(), "{result:?}");
    assert!(matches!(rig.state(), AgentState::WaitingQuestion(q) if q.question_id == id));
    assert!(rig.all_queued_bytes().is_empty());
}

#[test]
fn a_codex_run_from_before_the_key_check_uses_its_current_settings() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, SKILLS, false);
    rig.eng.db.update_agent("site", "builder", |a| a.lineage.started_with.as_mut().unwrap().codex_default_keys = None).unwrap();
    let id = rig.question("menu");
    let keys = rig.dir.join("codex/config.toml");
    std::fs::write(&keys, REMAP_ACCEPT).unwrap();
    let result = rig.answer(&id, "2");
    assert!(!result.ok && result.error.is_some(), "{result:?}");
    assert!(rig.all_queued_bytes().is_empty());
    std::fs::remove_file(keys).unwrap();
    let result = rig.answer(&id, "2");
    assert!(result.ok, "{result:?}");
    assert_eq!(rig.all_queued_bytes(), b"2");
}

#[test]
fn a_codex_approval_sends_only_its_shortcut_and_never_a_reason_into_the_next_prompt() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, &codex_box("make check"), false);
    rig.draw("approval");
    until("a command approval", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::WaitingApproval(_)));
    let AgentState::WaitingApproval(b) = rig.state() else { unreachable!() };
    let approve = |reason| ask(&rig.eng, &person("dana"), Request::Approve {
        tree_id: "site".into(), handle: "builder".into(), approval_id: b.approval_id.clone(),
        choice_index: 3, reason, allow_mode_change: false,
    });
    let refused = approve(Some("Use the local copy.".into()));
    assert!(!refused.ok && refused.error.is_some(), "{refused:?}");
    assert!(matches!(rig.state(), AgentState::WaitingApproval(_)));
    assert!(rig.all_queued_bytes().is_empty());
    let result = approve(None);
    assert!(result.ok, "{result:?}");
    assert_eq!(rig.all_queued_bytes(), b"3");
}

#[test]
fn codex_auto_approve_and_allow_rules_leave_an_unverified_choice_for_a_person_once() {
    for auto in [true, false] {
        for rebound in [true, false] {
            let rig = CodexWaitPty::launch(CliKind::Codex, auto, &codex_box("make check"), rebound, if auto { Opening::Prompt } else { Opening::WithRule });
            let eng = &rig.eng;
            if auto {
                eng.db.update_agent("site", "builder", |a| a.lineage.started_with.as_mut().unwrap().codex_default_keys = None).unwrap();
            }
            eng.hold_clock();
            let hook = ask(eng, &agent_caller(eng, "site", "builder"), Request::AgentHook {
                harness: CliKind::Codex,
                report: serde_json::json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "make check"}}),
            });
            assert!(hook.ok, "{hook:?}");
            rig.draw("approval");
            let raised = || events_of(eng, EventKind::ApprovalNeeded).len();
            until("the approval was answered or raised", HANG_GUARD_SECS, &|| {
                eng.turn_clock(250);
                raised() != 0 || !rig.keys().is_empty()
            });
            rig.wait_for_redraw_check();
            let keys = rig.all_queued_bytes();
            if rebound {
                assert!(keys.is_empty(), "auto {auto}, keys {keys:?}");
                assert_eq!(raised(), 1);
                let AgentState::WaitingApproval(b) = rig.state() else { panic!("{:?}", rig.state()) };
                let manual = ask(eng, &person("dana"), Request::Approve {
                    tree_id: "site".into(), handle: "builder".into(), approval_id: b.approval_id,
                    choice_index: 1, reason: None, allow_mode_change: false,
                });
                assert!(!manual.ok && manual.error.is_some(), "{manual:?}");
                assert!(rig.all_queued_bytes().is_empty());
                assert_eq!(raised(), 1);
                for _ in 0..3 {
                    eng.turn_clock(1_000);
                    rig.wait_for_redraw_check();
                }
                let left = if auto { "auto_approve_left" } else { "allow_rule_left" };
                let notices = events_of(eng, EventKind::DaemonNotice).into_iter().filter(|e| e.payload[left] == true).count();
                assert_eq!((notices, raised()), (1, 1), "auto {auto}");
                assert!(events_of(eng, EventKind::ApprovalResolved).is_empty());
            } else {
                assert_eq!(keys, b"1", "auto {auto}");
                assert_eq!(events_of(eng, EventKind::ApprovalResolved).len(), 1);
            }
        }
    }
}

const QUEUED: &str = "• Working (12s • esc to interrupt)\n\n• Queued follow-up inputs\n  ? 1 question\n    shift+← to answer\n\n› Ask Codex to do anything\n\n  gpt-6.3-astra high · 62% left";
const OPEN: &str = "• Queued follow-up inputs\n  ↳ Check the heading • Queued follow-up inputs first.\n    1. Read\n    2. Print\n\n  1 of 1\n  Which task?\n\n  › 1. Check\n    2. Test\n    3. Other\n\n  enter submit   ⌃] skip   ⇧→ main prompt";
const TEXT: &str = "• Queued follow-up inputs\n\n  1 of 1\n  Which folder?\n\n  Type your answer\n\n  enter submit   ⌃] skip   ⇧→ main prompt";

#[test]
fn a_codex_queue_opens_only_once_and_takes_the_digit_in_the_open_question() {
    for (mode, screen, keys) in [("folded", QUEUED, &b"\x1b[1;2D2"[..]), ("opened", OPEN, &b"2"[..]), ("gone", QUEUED, &b"\x1b[1;2D"[..])] {
        let rig = CodexWaitPty::new(CliKind::Codex, false, screen, false);
        std::fs::write(rig.dir.join("work/open"), OPEN).unwrap();
        let id = rig.question(mode);
        if mode == "opened" {
            let AgentState::QueuedQuestion(q) = rig.state() else { panic!("the editor is open") };
            assert_eq!(q.options, ["Check", "Test", "Other"]);
            assert!(!rig.answer(&id, "3").ok, "Other opens a field");
            assert!(rig.all_queued_bytes().is_empty());
        }
        let result = rig.answer(&id, "2");
        assert_eq!(result.ok, mode != "gone", "{result:?}");
        if mode == "gone" {
            assert!(result.error.unwrap().contains("no longer"));
        }
        assert_eq!(rig.all_queued_bytes(), keys);
    }
}

#[test]
fn codex_submits_text_only_where_its_question_shows_the_reply() {
    for mode in ["text", "replaced"] {
        let rig = CodexWaitPty::new(CliKind::Codex, false, TEXT, false);
        let id = rig.question(mode);
        let result = rig.answer(&id, "src");
        assert_eq!(result.ok, mode == "text", "{result:?}");
        let mut expected = b"\x1b[200~src\x1b[201~".to_vec();
        if mode == "text" {
            expected.push(b'\r');
        } else {
            let why = result.error.as_deref().unwrap();
            assert!(why.contains("draft") && why.contains("terminal"), "{why}");
        }
        assert_eq!(rig.all_queued_bytes(), expected);
    }
}

#[test]
fn a_codex_answer_that_would_wrap_never_reaches_the_field() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, TEXT, false);
    rig.eng.ptys.get("site", "builder").unwrap().resize(64, 20, 0, 0).unwrap();
    let id = rig.question("replaced");
    // Thirty wide characters fill the row between Codex's two margins.
    // That would move the cursor down a line.
    let result = rig.answer(&id, &"界".repeat(30));
    assert!(!result.ok, "{result:?}");
    assert!(rig.all_queued_bytes().is_empty(), "Codex received a paste");
    assert!(result.error.as_deref().unwrap().contains("terminal"), "{result:?}");
}

#[test]
fn only_a_person_in_the_terminal_can_change_the_shared_codex_daemon() {
    for menu in [
        "  Daemon\n  Running daemon: v0.177.1\n\n› 1. Install latest public stable\n  2. Use this CLI build\n  3. Restart background server\n\n  enter select · esc back",
        "  Restart background server?\n  Active or queued work in other chats may be interrupted.\n  Codex will reconnect automatically.\n\n    › 1. Cancel\n      2. Restart\n\n    enter select · esc back\n\n    │\n  Service v0.153.0 < Codex CLI v0.154.0 · /daemon",
        "  Update daemon and exit Codex?\n  Codex exits to update in this terminal. Relaunch it afterward.\n\n› 1. Cancel\n  2. Update and exit\n\n  enter select · esc back",
    ] {
        let rig = CodexWaitPty::new(CliKind::Codex, true, menu, false);
        let id = rig.question("offer");
        let lead = agent_caller(&rig.eng, "site", "lead");
        let dana = person("dana");
        let answer = || Request::AnswerQuestion { tree_id: "site".into(), handle: "builder".into(), question_id: id.clone(), answer: "2".into() };
        let escape = || Request::SendKey { tree_id: "site".into(), handle: "builder".into(), key: "esc".into() };
        for request in [answer(), escape(), Request::Approve {
            tree_id: "site".into(), handle: "builder".into(), approval_id: "old".into(), choice_index: 2, allow_mode_change: true, reason: None,
        }] {
            let reply = ask(&rig.eng, &lead, request);
            assert_eq!(reply.error_code.as_deref(), Some("persons_dialog"), "{reply:?}");
        }
        assert_eq!(ask(&rig.eng, &dana, answer()).error_code.as_deref(), Some("persons_dialog"));
        assert_eq!(rig.send("Check the totals.").kept_because, Some(KeptBecause::PersonsDialog));
        let reply = ask(&rig.eng, &lead, Request::Wait { tree_id: "site".into(), handles: vec!["builder".into()], waits_for: vec![olo_armada_proto::WaitFor::Asking], timeout_secs: 0, peek: true });
        let Some(ResponseData::Waited(waited)) = reply.data else { panic!("{reply:?}") };
        assert_eq!(waited.happenings[0].question.as_ref().unwrap().dialog.as_deref(), Some("codex_daemon_menu"));
        rig.wait_for_redraw_check();
        assert_eq!(events_of(&rig.eng, EventKind::QuestionNeeded).len(), 1);
        assert!(rig.all_queued_bytes().is_empty());
        assert!(ask(&rig.eng, &dana, escape()).ok);
        until("the terminal took Escape", HANG_GUARD_SECS, &|| rig.keys().starts_with(b"\x1b"));
    }
}

#[test]
fn a_numbered_message_in_codexs_queue_or_echo_is_never_a_question() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, "", false);
    let steps = "Index the books.\n    1. Sort\n    2. Count\n    3. Check\n    4. Print\n    5. Read\n    6. Compare";
    for (kind, sample) in [
        ("queue", format!("• Working (12s • esc to interrupt)\n\n• Queued follow-up inputs\n  ↳ {steps}\n    shift+← edit last queued message\n\n› Ask Codex to do anything")),
        ("echo", format!("› {steps}\n    The heading was Queued follow-up inputs.\n\n• Working (13s • esc to interrupt)\n\n› Ask Codex to do anything")),
    ] {
        std::fs::write(rig.dir.join("work/menu"), &sample).unwrap();
        rig.draw("menu");
        until(kind, HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(if kind == "queue" { "edit last" } else { "heading was" })));
        rig.wait_for_redraw_check();
        assert!(events_of(&rig.eng, EventKind::QuestionNeeded).is_empty(), "{kind} {:?}", rig.state());
        assert!(!matches!(rig.state(), AgentState::WaitingQuestion(_) | AgentState::QueuedQuestion(_)));
    }
}

#[test]
fn a_codex_turn_with_a_tip_and_goal_takes_messages_while_it_works() {
    let sample = format!(
        "› [Message from the agent orchard/lea, through Olo Agent Armada]
  Can we use yesterday's packing slip?
  The example showed this question and prompt.

{QUEUED}

  Count the pears too.

• Ran wc -l slips
  └ 54 slips
• Edited crates.txt (+2 -0)
    21 +six boxes
    22 +five baskets
  + Show details

◦ Working (7h 32m 19s • esc to interrupt) · 2 background terminals running · /ps to view · /stop to close
  Tip: Try /voice to dictate a message.
──────────────────────────────────────────────────
› Ask Codex to do anything
──────────────────────────────────────────────────
  GPT-6.3-Astra high · ~/orchard · Count the boxes
  ← for agents · ? for shortcuts               Pursuing goal (12h 16m)   ⚠ 2 warnings · f2 to view"
    );
    let rig = CodexWaitPty::new(CliKind::Codex, false, &sample, false);
    let resize = Request::PtyResize { tree_id: "site".into(), handle: "builder".into(), cols: 120, rows: 40, cell_w: 9, cell_h: 18 };
    assert!(ask(&rig.eng, &CallerContext::operator(), resize).ok);
    rig.draw("menu");
    until("Codex drew the quote and goal", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("shift+← to answer") && s.contains("f2 to view")));
    rig.wait_for_redraw_check();
    let state = rig.agent_view().state;
    let message = "Check the count for Friday.";
    let receipt = rig.send(message);
    assert_eq!(state, AgentState::Working, "{receipt:?}");
    assert_ne!(receipt.status, DeliveryStatus::HeldWaitingApproval);
    assert!(events_of(&rig.eng, EventKind::QuestionNeeded).is_empty());
    until("the message reached Codex", HANG_GUARD_SECS, &|| String::from_utf8_lossy(&rig.keys()).contains(message));
}

#[test]
fn codex_keeps_the_next_message_until_the_first_turn_starts() {
    let menu = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-models.txt");
    let rig = CodexWaitPty::new(CliKind::Codex, false, menu, false);
    rig.draw("startup");
    until("the startup prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Setting up")));
    let watch = rig.hold_watcher();
    let first = rig.send("Sort the pears");
    until("the first entry in the queue", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&first.msg_id)));
    let next = rig.send("Keep the seeds");
    assert_eq!(next.status, DeliveryStatus::StoredInInbox, "{next:?}");
    assert_eq!(first.status, DeliveryStatus::QueuedForTurn, "{first:?}");
    let record = rig.dir.join("codex/old.jsonl");
    std::fs::write(
        &record,
        r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"old"}}
"#,
    )
    .unwrap();
    let saved = rig.eng.db.update_agent("site", "builder", |a| {
        a.lineage.conversation_id = Some("old".into());
        a.lineage.transcript_path = Some(record.to_string_lossy().into());
    });
    drop(watch);
    saved.unwrap();
    rig.draw("blank");
    until("the optimistic echo before the clock", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&first.msg_id) && !s.contains("Queued follow-up inputs")));
    rig.wait_for_redraw_check();
    assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
    rig.draw("redraw");
    until("the warning on the redrawn prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("unrelated bullet")));
    rig.wait_for_redraw_check();
    assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
    rig.draw("pending");
    until("the optimistic echo", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Starting MCP servers")));
    rig.wait_for_redraw_check();
    assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
    rig.draw("active");
    until("the first clock", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("• Working")));
    rig.wait_for_redraw_check();
    assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
    let mut file = std::fs::OpenOptions::new().append(true).open(&record).unwrap();
    let text = std::fs::read_to_string(rig.dir.join("work/submitted")).unwrap();
    writeln!(file, "{}", serde_json::json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"current"}})).unwrap();
    let input = |at: &str, turn: &str, words: &str| serde_json::json!({"timestamp":at,"type":"event_msg","payload":{"type":"item_completed","turn_id":turn,"item":{"type":"UserMessage","content":[{"type":"text","text":words}]}}});
    let now = "2099-01-01T12:00:00Z";
    for stale in [input(now, "old", &text), input(now, "current", "Other work"), input("2001-01-01T12:00:00Z", "current", &text)] {
        writeln!(file, "{stale}").unwrap();
    }
    rig.wait_for_redraw_check();
    assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
    // A picker holds the peer while the watcher reads two inputs at
    // once. The second input must not hide acceptance of the first.
    rig.draw("menu");
    until("the picker covering the prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Select Model and Effort")));
    rig.wait_for_redraw_check();
    writeln!(file, "{}\n{}", input(now, "current", &text), input(now, "current", "Another basket")).unwrap();
    rig.wait_for_redraw_check();

    // Recreate the database boundary between Return and its receipt.
    // The adopted transcript will start beyond both inputs.
    let key = ("site".to_string(), "builder".to_string());
    rig.eng.db.put_back(std::slice::from_ref(&first.msg_id)).unwrap();
    let taken = rig.eng.db.take_kept_of("site", "builder", olo_armada_proto::DeliveryRoad::Typed, |m| m.id == first.msg_id, |_| true).unwrap();
    assert_eq!(taken.len(), 1);
    let plan = rig.eng.codex_submissions();
    assert!(matches!(plan.values().next(), Some((_, _, deliver::CodexSubmission::Confirm(_)))), "{plan:?}");
    rig.eng.with_run(&key, |m| m.codex_return = None);
    rig.eng.take_up_submissions(plan);
    rig.eng.reconcile_after_adopt();
    assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
    rig.draw("active");
    until("the follow-up steered", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&next.msg_id)));
    let keys = rig.all_queued_bytes();
    let typed = String::from_utf8_lossy(&keys);
    assert_eq!(typed.matches("Sort the pears").count(), 1);
    assert_eq!(typed.matches("Keep the seeds").count(), 1);
    assert_eq!(typed.matches('\r').count(), 2);
}

#[test]
fn codex_releases_the_inbox_even_if_no_running_clock_was_drawn() {
    for outcome in ["done", "rejected", "cancel", "command", "tool"] {
        let rig = CodexWaitPty::new(CliKind::Codex, false, "", false);
        rig.draw("startup");
        until("a fresh prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Setting up")));
        let watch = rig.hold_watcher();
        let first = rig.send(if outcome == "command" { "/status" } else { "Sort the pears" });
        if outcome == "command" {
            assert!(first.as_command);
            until("status without a turn", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Status report")));
            assert_eq!(rig.send("Keep the seeds").status, DeliveryStatus::QueuedForTurn);
        } else {
            let next = rig.send("Keep the seeds");
            assert_eq!(next.status, DeliveryStatus::StoredInInbox);
            drop(watch);
            rig.draw(outcome);
            until("the next submission after a short turn", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&next.msg_id)));
        }
        assert_eq!(String::from_utf8_lossy(&rig.all_queued_bytes()).matches("Keep the seeds").count(), 1);
    }
}

#[test]
fn the_watcher_drains_codexs_inbox_when_both_senders_found_the_writer_busy() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, "", false);
    rig.draw("startup");
    until("the startup prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Setting up")));
    // Codex takes /status on its own line even when both entries
    // are waiting. Hold the writer on a different thread from Send.
    let writer = rig.eng.with_run(&("site".into(), "builder".into()), |m| m.codex_send.clone());
    let (command, next) = std::thread::scope(|scope| {
        let _busy = writer.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let rig = &rig;
        scope.spawn(move || {
            let both = (rig.send("/status"), rig.send("Keep the seeds"));
            assert!(rig.all_queued_bytes().is_empty());
            tx.send(both).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(HANG_GUARD_SECS)).expect("both sends return while the writer is busy")
    });
    for receipt in [&command, &next] {
        assert_eq!(receipt.kept_because, Some(KeptBecause::BehindKept), "{receipt:?}");
    }
    until("the watcher delivered both entries", HANG_GUARD_SECS, &|| rig.eng.given_at(&command.msg_id).is_some() && rig.eng.given_at(&next.msg_id).is_some());
    // take_kept_of stamps each message before Return. Wait for the
    // foreground program to show the second ID before counting keys.
    until("the terminal took the second message", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&next.msg_id)));
    let keys = rig.all_queued_bytes();
    let typed = String::from_utf8_lossy(&keys);
    assert_eq!(typed.matches("/status").count(), 1);
    assert_eq!(typed.matches("Keep the seeds").count(), 1);
    assert!(typed.find("/status") < typed.find("Keep the seeds"));
    assert_eq!(typed.matches('\r').count(), 2);
}

#[test]
fn a_codex_picker_between_paste_and_return_keeps_the_brief_or_message_first() {
    for brief in [true, false] {
        let menu = include_str!("../../../../agent-screen/tests/fixtures/codex-0.177.1-models.txt");
        let rig = CodexWaitPty::new(CliKind::Codex, false, menu, false);
        let key = ("site".to_owned(), "builder".to_owned());
        let words = "Sort the pears";
        let (mode, prompt) = if brief { ("brief-cover", "  Ready") } else { ("cover", "• Working") };
        rig.draw(mode);
        until("the initial prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(prompt)));

        // Make the picker appear between the paste and the writer's
        // check for Return, even if the program is slow to read the paste.
        let writer = rig.eng.with_run(&key, |m| m.codex_send.clone());
        std::thread::scope(|scope| {
            let hold = &rig.eng.submit_hold;
            hold.hold(key.clone());
            let _held = HeldDelivery(hold);
            if brief {
                rig.eng.pending_briefs.lock().unwrap().insert(key.clone(), words.to_string());
            } else {
                scope.spawn(|| rig.send(words));
            }
            assert!(hold.reached(HANG_GUARD_SECS), "the writer never pasted the first input");
            until("the program read the paste", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\x1b[201~"));
            rig.draw("menu");
            until("the picker covered the paste", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Select Model and Effort")));
        });
        until("the first writer finished", HANG_GUARD_SECS, &|| writer.try_lock().is_ok());
        let next = rig.send("Keep the seeds");
        assert_eq!(next.status, DeliveryStatus::StoredInInbox);
        assert!(!rig.all_queued_bytes().contains(&b'\r'));
        // Update with the paste hidden. The new daemon may only
        // finish that paste when it sees those same words again.
        let plan = rig.eng.codex_submissions();
        assert!(matches!(plan.values().next(), Some((_, _, deliver::CodexSubmission::Draft { .. }))), "{plan:?}");
        assert!(!serde_json::to_string(&plan).unwrap().contains(words));
        rig.eng.with_run(&key, |m| m.typed = None);
        rig.eng.take_up_submissions(plan);
        rig.eng.reconcile_after_adopt();
        assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
        rig.draw("restore");
        until("the paste reappeared", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(words) || s.contains("  Ready")));
        until("Return for the restored paste", HANG_GUARD_SECS, &|| rig.keys().ends_with(b"\r") && rig.visible(|s| s.contains("  Ready")));
        if brief {
            // The same brief and tool were on screen before Return.
            // A new clock on that old echo cannot release the peer.
            rig.draw("old-tool");
            until("the old tool redrawn", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("3s • esc")));
        }
        rig.wait_for_redraw_check();
        let keys = rig.all_queued_bytes();
        assert_eq!(String::from_utf8_lossy(&keys).matches(words).count(), 1);
        assert_eq!(keys.iter().filter(|&&b| b == b'\r').count(), 1);
        assert_eq!(kept_ids(&rig.eng, "builder"), std::slice::from_ref(&next.msg_id));
        rig.draw("done");
        until("the next message after the first turn", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&next.msg_id)));
    }
}

#[test]
fn only_returns_on_the_adopted_codex_terminal_survive_an_update() {
    use olo_armada_proto::{DeliveryRoad, InboxKind};
    let rig = CodexWaitPty::new(CliKind::Codex, false, "", false);
    rig.draw("startup");
    until("the startup prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("Setting up")));
    let _watch = rig.hold_watcher();
    let sent = rig.send("Sort the pears");
    until("the first entry", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&sent.msg_id)));
    let plan = rig.eng.codex_submissions();
    assert_eq!(plan.len(), 1);
    assert!(!serde_json::to_string(&plan).unwrap().contains("pears"));
    let given = || events_of(&rig.eng, EventKind::MessageGiven).len();
    let count = given();
    rig.eng.take_up_submissions(plan.clone());
    assert_eq!(given(), count);
    let add = |text| rig.eng.db.add_inbox_entry("site", "builder", text, &from_lead(), false, InboxKind::Message, None).unwrap().id;
    let in_flight = add("Keep the seeds");
    let other = add("Wait your turn");
    rig.eng.db.take_kept("site", "builder", DeliveryRoad::Typed, |_| true).unwrap();
    let untouched = add("Still waiting");
    let mut update = plan;
    let deliver::CodexSubmission::Waiting(first) = &mut update.values_mut().next().unwrap().2 else { panic!("missing reservation") };
    first.ids = vec![in_flight.clone()];
    for bad in ["agent", "run", "terminal", "unknown", "untouched"] {
        let mut stale = update.clone();
        let (agent, run, deliver::CodexSubmission::Waiting(first)) = stale.values_mut().next().unwrap() else { unreachable!() };
        match bad {
            "agent" => agent.push('x'),
            "run" => *run += 1,
            "terminal" => stale = stale.into_values().map(|item| ("other".into(), item)).collect(),
            "unknown" => first.ids.push("no such entry".into()),
            _ => first.ids.push(untouched.clone()),
        }
        rig.eng.take_up_submissions(stale);
        assert_eq!(given(), count, "{bad}");
    }
    rig.eng.take_up_submissions(update);
    assert_eq!(given(), count + 1);
    rig.eng.db.put_back_unconfirmed().unwrap();
    assert_eq!(kept_ids(&rig.eng, "builder"), [other, untouched]);
}

#[test]
fn codex_reports_the_steer_beside_a_persons_tab_queue() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, "", false);
    rig.draw("active");
    until("the working turn", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
    let _watch = rig.hold_watcher();
    let receipt = rig.send("Keep the seeds");
    assert_eq!(receipt.status, DeliveryStatus::QueuedForStep, "{receipt:?}");
    assert_eq!(receipt.via, Some(olo_armada_proto::DeliveryRoad::Typed));
    // No transcript. Codex has consumed the steer by the next call.
    rig.draw("active");
    until("the preview has gone", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("• Working") && !s.contains(&receipt.msg_id)));
    let next = rig.send("Label the jars");
    assert_eq!(next.status, DeliveryStatus::QueuedForStep, "{next:?}");
}

const FOLDED_FRUIT: &str = "◦ Working (5s • esc to interrupt)
• Queued follow-up inputs
  ? 1 question · 17s
    shift+← to answer
────────────────────
› Ask Codex to do anything
────────────────────
  GPT-6.3-Astra high · ~/orchard
  ← for agents · ? for shortcuts";
const OPEN_FRUIT: &str = "• Queued follow-up inputs

  Which crates?

  › 1. Blue
    2. Green
    3. Other

  enter submit   ⌃] skip   ⇧→ main prompt";

impl CodexWaitPty {
    fn ask_about_crates(&self, parent: Option<&str>) {
        let record = self.dir.join("codex/orchard.jsonl");
        let title = "Which crates?";
        let mut item = serde_json::json!({
            "type":"agent_message", "delivery":"async", "message":"Which crates?\n- Blue\n- Green",
            "questions":[{"title":title, "options":["Blue","Green"]}]
        });
        if parent.is_none() {
            item["type"] = "AgentMessage".into();
            item = serde_json::json!({"type":"item_completed","turn_id":"picking","item":item});
        }
        let start = r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"picking"}}"#;
        let event = serde_json::json!({"type":"event_msg","payload":item});
        std::fs::write(&record, format!("{start}\n{event}\n")).unwrap();
        self.install_record(&record, parent);
    }

    fn install_record(&self, record: &std::path::Path, parent: Option<&str>) {
        // Install the transcript between looks. A look already under way
        // can save the old conversation over the one we installed.
        let _watch = self.hold_watcher();
        let saved = self.eng.db.update_agent("site", "builder", |a| {
            a.lineage.conversation_id = Some("orchard".into());
            a.lineage.transcript_path = Some(record.to_string_lossy().into());
            a.manifest.parent_handle = parent.map(str::to_owned);
        });
        saved.unwrap();
        std::fs::write(self.dir.join("work/open"), OPEN_FRUIT).unwrap();
    }
}

#[test]
fn a_lead_can_read_the_folded_question_in_a_wait() {
    let rig = CodexWaitPty::new(CliKind::Codex, true, FOLDED_FRUIT, false);
    rig.ask_about_crates(Some("lead"));
    let id = rig.question("folded");
    rig.wait_for_redraw_check();
    let reply = ask(
        &rig.eng,
        &agent_caller(&rig.eng, "site", "lead"),
        Request::Wait { tree_id: "site".into(), handles: vec!["builder".into()], waits_for: vec![olo_armada_proto::WaitFor::Asking], timeout_secs: 0, peek: true },
    );
    let Some(ResponseData::Waited(waited)) = reply.data else { panic!("{reply:?}") };
    let q = waited.happenings[0].question.as_ref().unwrap();
    assert_eq!(q.question_id, id);
    let event = &events_of(&rig.eng, EventKind::QuestionNeeded)[0];
    let AgentState::QueuedQuestion(first) = serde_json::from_value(event.payload.clone()).unwrap() else { panic!("no queued question") };
    assert_eq!(&first, q);
    assert!(q.prompt.contains("Which crates?") && q.prompt.contains("17s"), "{q:?}");
    assert!(q.options.starts_with(&["Blue".to_owned(), "Green".to_owned()]));
    assert!(rig.all_queued_bytes().is_empty());
}

#[test]
fn a_lead_gets_one_question_even_when_not_waiting() {
    for parent in [None, Some("lead")] {
        let rig = CodexWaitPty::new(CliKind::Codex, true, FOLDED_FRUIT, false);
        rig.ask_about_crates(parent);
        let id = rig.question("folded");
        rig.wait_for_redraw_check();
        let inbox = || rig.eng.db.list_inbox("site", "lead", false).unwrap();
        assert_eq!(inbox().len(), 1);
        let first = &inbox()[0];
        assert_eq!(first.kind, olo_armada_proto::InboxKind::AgentQuestion);
        let note = &first.body;
        for part in ["Which crates?", "Blue", "Green", "17s", &id] {
            assert!(note.contains(part), "{note}");
        }
        // The stand-in's clock drives redraws. Codex hides the timer
        // at zero and keeps the entry until someone deals with it.
        for (elapsed, next) in [(16_000, FOLDED_FRUIT.replace("17s", "1s")), (1_000, FOLDED_FRUIT.replace(" · 17s", "")), (0, OPEN_FRUIT.into())] {
            rig.eng.turn_clock(elapsed);
            std::fs::write(rig.dir.join("work/menu"), &next).unwrap();
            rig.draw("opened");
            until("the question changed on screen", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(&next)));
            rig.wait_for_redraw_check();
            let AgentState::QueuedQuestion(q) = rig.state() else { panic!("the question disappeared") };
            assert_eq!(q.question_id, id);
            assert_eq!(q.prompt.contains("1s"), elapsed == 16_000);
            assert!(!q.prompt.contains("17s"));
        }
        assert_eq!(inbox().len(), 1);
        assert_eq!(events_of(&rig.eng, EventKind::QuestionNeeded).len(), 1);
        // A person answered at the terminal before the lead replied.
        rig.draw("prompt");
        until("a person settled the question", HANG_GUARD_SECS, &|| !rig.state().on_box());
        let late = rig.answer(&id, "2");
        assert_eq!(late.error_code.as_deref(), Some("stale_question_id"));
        assert!(rig.all_queued_bytes().is_empty());
    }
}

#[test]
fn a_written_digit_does_not_mean_codex_took_the_answer() {
    for mode in ["unanswered", "clipped"] {
        let rig = CodexWaitPty::new(CliKind::Codex, false, OPEN_FRUIT, false);
        let id = rig.question(mode);
        let response = rig.answer(&id, "2");
        assert_eq!(rig.all_queued_bytes(), b"2");
        assert!(!response.ok, "the chosen row is still waiting");
        if mode == "clipped" {
            rig.wait_for_redraw_check();
            assert!(matches!(rig.state(), AgentState::QueuedQuestion(q) if q.question_id == id));
            assert!(response.error.unwrap().contains("scroll"));
        }
    }
}

#[test]
fn a_lead_can_type_another_answer_among_suggestions() {
    let rig = CodexWaitPty::new(CliKind::Codex, true, OPEN_FRUIT, false);
    let id = rig.question("other");
    let result = rig.answer(&id, "Purple");
    assert!(result.ok, "{result:?}");
    assert_eq!(rig.all_queued_bytes(), b"\x1b[200~Purple\x1b[201~\r");
}

#[test]
fn a_folded_answer_is_not_for_a_replacement_with_the_same_count() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, FOLDED_FRUIT, false);
    rig.ask_about_crates(Some("lead"));
    std::fs::write(rig.dir.join("work/open"), OPEN_FRUIT.replace("Which crates?", "Which labels?")).unwrap();
    let id = rig.question("folded");
    until("the lead got the first question", HANG_GUARD_SECS, &|| !rig.eng.db.list_inbox("site", "lead", false).unwrap().is_empty());
    let first = &rig.eng.db.list_inbox("site", "lead", false).unwrap()[0];
    assert!(first.body.contains("Which crates?") && first.body.contains(&id), "{}", first.body);
    let reply = rig.answer(&id, "2");
    assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D");
    assert!(!reply.ok);
    assert!(rig.visible(|s| s.contains("Which labels?")));
    until("the lead got the replacement", HANG_GUARD_SECS, &|| rig.eng.db.list_inbox("site", "lead", false).unwrap().iter().any(|i| i.body.contains("Which labels?") && i.body.contains("Green")));
}

#[test]
fn an_answer_never_takes_or_replaces_a_persons_draft() {
    for (mode, screen) in [("folded", FOLDED_FRUIT.replace("Ask Codex to do anything", "My unfinished note")), ("opened", OPEN_FRUIT.replace("Other", "My unfinished note"))] {
        let rig = CodexWaitPty::new(CliKind::Codex, true, &screen, false);
        std::fs::write(rig.dir.join("work/open"), OPEN_FRUIT).unwrap();
        let id = rig.question(mode);
        let AgentState::QueuedQuestion(q) = rig.state() else { panic!("expected a queued question") };
        assert!(!q.options.iter().any(|o| o.contains("unfinished")));
        assert!(!rig.answer(&id, "2").ok);
        assert!(rig.all_queued_bytes().is_empty());
    }
}

#[test]
fn answering_one_question_leaves_the_next_for_the_lead() {
    let pair = OPEN_FRUIT.replace("  Which crates?", "  1 of 2\n  Which crates?").replace("main prompt", "main prompt   ⇧← next question");
    let rig = CodexWaitPty::new(CliKind::Codex, true, &pair, false);
    std::fs::write(rig.dir.join("work/second"), OPEN_FRUIT.replace("Which crates?", "Which labels?")).unwrap();
    let id = rig.question("pair");
    let result = rig.answer(&id, "2");
    assert!(result.ok, "{result:?}");
    until("the lead got the second question", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::QueuedQuestion(q) if q.prompt.contains("Which labels?") && q.question_id != id));
    rig.wait_for_redraw_check();
    assert_eq!(events_of(&rig.eng, EventKind::QuestionNeeded).len(), 2);
    let notices = rig.eng.db.list_inbox("site", "lead", false).unwrap();
    assert_eq!(notices.len(), 2);
    assert!(notices.iter().any(|note| note.body.contains("Which labels?")));
    assert!(!rig.answer(&id, "1").ok);
    assert_eq!(rig.all_queued_bytes(), b"2");
}

#[test]
fn a_lead_gets_all_the_words_above_an_open_answer() {
    let screen = "• Queued follow-up inputs

  First pick a colour.

  Which crates should go out
  to the orchard?

  › 1. Blue crates with
       white handles
    2. Green
    3. Other

  enter submit   ⌃] skip
  ⇧→ main prompt";
    let rig = CodexWaitPty::new(CliKind::Codex, true, screen, false);
    let id = rig.question("opened");
    let AgentState::QueuedQuestion(q) = rig.state() else { panic!("expected Codex's editor") };
    assert!(q.prompt.contains("First pick a colour. Which crates should go out to the orchard?"), "{q:?}");
    assert_eq!(q.options, ["Blue crates with white handles", "Green", "Other"]);
    assert!(rig.answer(&id, "2").ok);
    assert_eq!(rig.all_queued_bytes(), b"2");
}

#[test]
fn a_parent_below_the_lead_can_answer_only_its_childs_queued_question() {
    let rig = CodexWaitPty::new(CliKind::Codex, true, FOLDED_FRUIT, false);
    for (name, parent) in [("senior", "lead"), ("foreman", "senior"), ("peer", "senior")] {
        let mut agent = AgentManifest::minimal("site", name, CliKind::Codex, rig.dir.join("work").to_string_lossy());
        agent.parent_handle = Some(parent.into());
        rig.eng.db.upsert_agent(&agent).unwrap();
    }
    rig.ask_about_crates(Some("foreman"));
    let reply =
        |who, id: &str| ask(&rig.eng, &agent_caller(&rig.eng, "site", who), Request::AnswerQuestion { tree_id: "site".into(), handle: "builder".into(), question_id: id.into(), answer: "2".into() });
    let id = rig.question("folded");
    rig.wait_for_redraw_check();
    let notes = rig.eng.db.list_inbox("site", "foreman", false).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].body.contains(&id));
    assert!(rig.eng.db.list_inbox("site", "lead", false).unwrap().is_empty());
    for other in ["senior", "peer"] {
        assert!(!reply(other, &id).ok);
    }
    assert!(rig.all_queued_bytes().is_empty());
    let result = reply("foreman", &id);
    assert!(result.ok, "{result:?}");
    assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D2");
    until("the watcher saw the answer", HANG_GUARD_SECS, &|| !rig.state().on_box());
    std::fs::write(rig.dir.join("work/menu"), SKILLS).unwrap();
    let ordinary = rig.question("menu");
    assert!(!reply("foreman", &ordinary).ok);
    assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D2");
}

#[test]
fn a_missing_transcript_leaves_the_question_folded_until_an_answer() {
    let rig = CodexWaitPty::new(CliKind::Codex, true, FOLDED_FRUIT, false);
    std::fs::write(rig.dir.join("work/open"), OPEN_FRUIT).unwrap();
    let id = rig.question("folded");
    rig.wait_for_redraw_check();
    let events = events_of(&rig.eng, EventKind::QuestionNeeded);
    let AgentState::QueuedQuestion(q) = serde_json::from_value(events[0].payload.clone()).unwrap() else { panic!("missing question") };
    assert!(q.prompt.contains("unavailable") && q.prompt.contains("17s"), "{q:?}");
    assert!(rig.eng.db.list_inbox("site", "lead", false).unwrap()[0].body.contains("unavailable"));
    assert!(rig.all_queued_bytes().is_empty());
    assert!(rig.answer(&id, "2").ok);
    assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D2");
}

#[test]
fn a_codex_dialog_quoted_in_a_reply_never_holds_a_message() {
    let screen = format!(
        "• The guide shows three examples.
  🔒 This conversation is open in another app
     Close it there and press R to continue here.
  r retry   f fork   ←/esc command center   ^c/q exit
  Hooks need review
  2 hooks are new or changed.
  Hooks can run outside the sandbox after you trust them.
› 1. Review hooks
  2. Trust all and continue
  3. Continue without trusting (hooks won't run)
  enter confirm · esc skip
{}
◦ Working (12s • esc to interrupt)",
        codex_box("make pears")
    );
    let rig = CodexWaitPty::new(CliKind::Codex, true, &screen, false);
    let resize = Request::PtyResize { tree_id: "site".into(), handle: "builder".into(), cols: 120, rows: 40, cell_w: 9, cell_h: 18 };
    assert!(ask(&rig.eng, &CallerContext::operator(), resize).ok);
    rig.eng.hold_clock();
    rig.draw("quote");
    until("the transcript and prompt", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("make pears") && s.contains("Ask Codex to do anything")));
    rig.wait_for_redraw_check();
    rig.eng.turn_clock(2_000);
    rig.wait_for_redraw_check();
    assert_eq!(rig.state(), AgentState::Working);
    assert!(rig.all_queued_bytes().is_empty());
    for kind in [EventKind::QuestionNeeded, EventKind::ApprovalNeeded] {
        assert!(events_of(&rig.eng, kind).is_empty());
    }
    let message = "Count the pears again.";
    let receipt = rig.send(message);
    assert_ne!(receipt.status, DeliveryStatus::HeldWaitingApproval);
    until("the message reached Codex", HANG_GUARD_SECS, &|| String::from_utf8_lossy(&rig.keys()).contains(message));
}

// Codex 0.177.4 can show the same prompt and choices twice in one call.
#[test]
fn codex_rejects_a_delayed_digit_on_the_next_identical_page() {
    let first = OPEN_FRUIT.replace("  Which crates?", "  1 of 2\n  Which crates?") + "   ⇧← next question";
    let second = first.replace("1 of 2", "2 of 2").replace("main prompt   ⇧← next question", "prev question");
    let rig = CodexWaitPty::new(CliKind::Codex, false, &first, false);
    let id = rig.question("opened");
    for (menu, page) in [(&second, "2 of 2"), (&first, "1 of 2")] {
        std::fs::write(rig.dir.join("work/menu"), menu).unwrap();
        rig.draw("opened");
        until("the selected page appeared", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains(page)));
        rig.wait_for_redraw_check();
        let reply = ask(&rig.eng, &person("sam"), Request::AnswerQuestion {
            tree_id: "site".into(), handle: "builder".into(), question_id: id.clone(), answer: "2".into(),
        });
        assert_eq!(rig.all_queued_bytes(), b"", "a reply to page one reached {page}");
        assert!(!reply.ok);
    }
    let AgentState::QueuedQuestion(current) = rig.state() else { panic!("missing first page") };
    assert!(rig.answer(&current.question_id, "2").ok);
    assert_eq!(rig.all_queued_bytes(), b"2");
}

#[test]
fn codex_rejects_a_delayed_digit_after_an_identical_folded_replacement() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, FOLDED_FRUIT, false);
    rig.ask_about_crates(None);
    let id = rig.question("folded");
    rig.wait_for_redraw_check();
    // Hold the watcher between its two bounded reads. The first still
    // has the old question. The second contains its replacement.
    let held = rig.hold_watcher();
    let reader = rig.eng.with_run(&("site".into(), "builder".into()), |run| run.turn_record.as_ref().unwrap().1.clone());
    let mut file = std::fs::OpenOptions::new().append(true).open(rig.dir.join("codex/orchard.jsonl")).unwrap();
    let bound = crate::harness::RECORD_LOOK_BYTES;
    writeln!(file, "{}", " ".repeat(bound as usize - 1)).unwrap();
    writeln!(file, "{}", serde_json::json!({"type":"event_msg","payload":{
        "type":"item_completed", "turn_id":"picking", "item":{
            "type":"AgentMessage", "id":"call_again", "delivery":"async",
            "questions":[{"title":"Which crates?", "options":["Blue","Green"]}]
        }
    }})).unwrap();
    {
        let mut record = reader.lock().unwrap();
        assert_eq!(record.read_on(), bound);
        assert!(record.catching_up());
    }
    let late = rig.answer(&id, "2");
    assert_eq!(rig.all_queued_bytes(), b"", "the old ID opened a queue while its record was behind");
    assert!(!late.ok);
    drop(held);
    rig.wait_for_redraw_check();
    assert!(!rig.answer(&id, "2").ok);
    assert_eq!(rig.all_queued_bytes(), b"", "the replacement was opened");
    let AgentState::QueuedQuestion(current) = rig.state() else { panic!("missing replacement") };
    assert!(rig.answer(&current.question_id, "2").ok);
    assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D2");
}

#[test]
fn codex_same_page_keeps_its_choice_through_a_redraw() {
    let rig = CodexWaitPty::new(CliKind::Codex, false, OPEN_FRUIT, false);
    let id = rig.question("opened");
    let resize = Request::PtyResize { tree_id: "site".into(), handle: "builder".into(), cols: 120, rows: 40, cell_w: 9, cell_h: 18 };
    assert!(ask(&rig.eng, &CallerContext::operator(), resize).ok);
    std::fs::write(rig.dir.join("work/menu"), format!("• Working (4s • esc to interrupt)\n\n{OPEN_FRUIT}")).unwrap();
    rig.draw("opened");
    until("the progress row changed", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("4s • esc")));
    rig.wait_for_redraw_check();
    assert!(rig.answer(&id, "2").ok);
    assert_eq!(rig.all_queued_bytes(), b"2");
}

#[test]
fn codex_never_sends_return_on_a_different_page_after_pasting() {
    let first = OPEN_FRUIT.replace("  Which crates?", "  1 of 2\n  Which crates?") + "   ⇧← next question";
    let rig = CodexWaitPty::new(CliKind::Codex, false, &first, false);
    let id = rig.question("other");
    // The foreground program reads this page when the paste arrives.
    std::fs::write(rig.dir.join("work/menu"), first.replace("1 of 2", "2 of 2")).unwrap();
    let response = rig.answer(&id, "Purple");
    assert!(!response.ok);
    assert_eq!(rig.all_queued_bytes(), b"\x1b[200~Purple\x1b[201~");
    assert!(rig.visible(|s| s.contains("2 of 2") && s.contains("3. Purple")));
}

#[test]
fn codex_rejects_a_delayed_digit_during_the_first_record_line() {
    for first in [None, Some(""), Some(r#"{"type":"event_msg","payload":{"type":"task_star"#)] {
        let rig = CodexWaitPty::new(CliKind::Codex, false, FOLDED_FRUIT, false);
        let record = rig.dir.join("codex/orchard.jsonl");
        if let Some(text) = first {
            std::fs::write(&record, text).unwrap();
        }
        rig.install_record(&record, None);
        let id = rig.question("folded");
        let _watch = rig.hold_watcher();
        let reply = rig.answer(&id, "2");
        if first.is_some_and(|s| !s.is_empty()) {
            assert_eq!(rig.all_queued_bytes(), b"", "the first line was still being written");
            assert!(!reply.ok);
        } else {
            assert!(reply.ok, "{:?}", reply.error);
            assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D2");
        }
    }
}

mod quick {
    use super::*;
    use crate::engine::codex_choice::quick_answer::{Gesture, Offer};
    use serde_json::{Value, json};
    use crate::harness::quick_record::Status;

    const LABELS: &str = "• Queued follow-up inputs

  Which plot?

  › 1. 2
    2. 1
    3. Other
    4. Other (write an answer)

  enter submit   ^] skip   shift+→ main prompt";
    const FOLDED: &str = "? Which plot?

  • 2
  • 1
  • Other

• Working (4s • esc to interrupt)

• Queued follow-up inputs
  ? 1 question
    shift+← to answer
────────────────────
› Ask Codex to do anything
────────────────────
  GPT-6.3-Astra high · ~/orchard
  ← for agents · ? for shortcuts";

    fn event(payload: Value) -> String {
        format!("{}\n", json!({"type":"event_msg", "payload":payload}))
    }

    fn question(id: &str, labels: &[&str]) -> String {
        let questions = json!([{"title":"Which plot?", "options":labels}]);
        let call = json!({"type":"response_item","payload":{"type":"function_call","namespace":"functions",
            "name":"request_user_input_async","call_id":id,"arguments":json!({"questions":questions}).to_string(),
            "status":"completed","internal_chat_message_metadata_passthrough":{"turn_id":"plots"}}});
        let question = event(json!({"type":"item_completed","turn_id":"plots",
            "item":{"type":"AgentMessage","delivery":"async","id":id,"questions":questions}}));
        format!("{call}\n{question}")
    }

    fn message(text: &str) -> String {
        event(json!({"type":"item_completed","turn_id":"plots","item":{"type":"UserMessage","content":[{"type":"text","text":text}]}}))
    }

    fn receipt(call: &str, answer: &str) -> String {
        let id = json!(["request_user_input_async", call, 0]).to_string();
        let reply = json!([{"answer":answer,"question":"Which plot?","questionItemId":id}]);
        message(&format!("<send_user_message_question_reply>\n{reply}\n</send_user_message_question_reply>"))
    }

    fn show(menu: &str, batch: &str) -> CodexWaitPty {
        let rig = CodexWaitPty::new(CliKind::Codex, false, menu, false);
        let record = rig.dir.join("codex/orchard.jsonl");
        std::fs::write(&record, event(json!({"type":"task_started","turn_id":"plots"})) + batch).unwrap();
        rig.install_record(&record, None);
        std::fs::write(rig.dir.join("work/open"), LABELS).unwrap();
        rig.question(if menu == FOLDED { "folded" } else { "choice" });
        rig.wait_for_redraw_check();
        rig
    }

    fn append(rig: &CodexWaitPty, text: &str) {
        let mut file = std::fs::OpenOptions::new().append(true).open(rig.dir.join("codex/orchard.jsonl")).unwrap();
        // The watcher sees one complete append here. Exercise the
        // intermediate stamp separately, even on a fast filesystem.
        let reader = rig.eng.with_run(&("site".into(), "builder".into()), |r| r.turn_record.as_ref().unwrap().1.clone());
        {
            let _held = reader.lock().unwrap();
            file.write_all(text.as_bytes()).unwrap();
        }
        rig.wait_for_redraw_check();
    }

    fn offer(rig: &CodexWaitPty) -> Option<Offer> {
        rig.eng.offer(&person("sam"), "site", "builder", 7)
    }

    #[test]
    fn quick_answers_bind_the_visible_choice_until_its_receipt() {
        let rig = show(FOLDED, &question("days", &["2", "1", "Other"]));
        let q = offer(&rig).expect("one complete question");
        let sam = person("sam");
        let lead = agent_caller(&rig.eng, "site", "lead");
        let pick = || Gesture::Pick(&q.choices[2]);
        assert!(rig.eng.offer(&lead, "site", "builder", 7).is_none());
        assert!(rig.eng.send_choice(&lead, || 7, &q, pick()).is_err());
        assert!(rig.eng.send_choice(&person("kim"), || 7, &q, pick()).is_err());
        // A reattach can show exactly the same terminal.
        assert!(rig.eng.send_choice(&sam, || 8, &q, pick()).is_err());
        assert!(rig.eng.send_choice(&sam, || 7, &q, Gesture::Pick(&[3; 32])).is_err());
        assert!(rig.all_queued_bytes().is_empty());
        let pending = rig.eng.send_choice(&sam, || 7, &q, pick()).unwrap();
        assert!(rig.eng.send_choice(&sam, || 7, &q, pick()).is_err());
        assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D3");
        assert_eq!(pending.status(), Status::Pending);
        append(&rig, &(receipt("elsewhere", "Other") + &message("Keep the beds apart.")));
        assert_eq!(pending.status(), Status::Pending);
        // Both completed messages arrive in one read. Steer delivery
        // must still see them in that order.
        rig.draw("active");
        until("the turn resumed while the reply was pending", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
        let held = rig.hold_watcher();
        let steer = rig.send("Keep the seeds.");
        assert_eq!(steer.status, DeliveryStatus::QueuedForStep, "{steer:?}");
        let text = std::fs::read_to_string(rig.dir.join("work/submitted")).unwrap();
        assert!(text.contains(&steer.msg_id));
        let reader = rig.eng.with_run(&("site".into(), "builder".into()), |r| r.turn_record.as_ref().unwrap().1.clone());
        let mut file = std::fs::OpenOptions::new().append(true).open(rig.dir.join("codex/orchard.jsonl")).unwrap();
        let answer = receipt("days", "Other");
        let item: Value = serde_json::from_str(&answer).unwrap();
        let reply = item["payload"]["item"]["content"][0]["text"].as_str().unwrap();
        file.write_all((answer + &message(&text)).as_bytes()).unwrap();
        {
            use crate::harness::TurnRecord;
            let mut r = reader.lock().unwrap();
            r.read_on();
            assert_eq!(r.accepted, [(TurnRecord::input_id(reply), 0), (TurnRecord::input_id(&text), 0)]);
        }
        drop(held);
        assert_eq!(pending.status(), Status::Confirmed);
        assert!(offer(&rig).is_none());
        let keys = rig.all_queued_bytes();
        assert!(keys.starts_with(b"\x1b[1;2D3"));
        assert_eq!(String::from_utf8_lossy(&keys).matches("Keep the seeds.").count(), 1);
    }

    #[test]
    fn quick_answers_do_not_turn_written_numbers_into_shortcuts() {
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let q = offer(&rig).unwrap();
        assert!(rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Write("")).is_err());
        let pending = rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Write("42")).unwrap();
        assert_eq!(rig.all_queued_bytes(), b"\x1b[200~42\x1b[201~\r");
        assert_eq!(pending.status(), Status::Pending);
        append(&rig, &receipt("plots", "42"));
        assert_eq!(pending.status(), Status::Confirmed);

        // A refusal before Return cannot undo a paste that was sent.
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let q = offer(&rig).unwrap();
        let mut pasted = false;
        let result = rig.eng.send_choice_with(
            &person("sam"),
            || 7,
            &q,
            Gesture::Write("42"),
            |send| {
                if pasted {
                    return Err("the tab changed before Return");
                }
                pasted = true;
                send()
            },
        );
        assert_eq!(result.unwrap().status(), Status::Uncertain);
        assert_eq!(rig.all_queued_bytes(), b"\x1b[200~42\x1b[201~");
        let id = redraw_after_gap(&rig);
        assert!(offer(&rig).is_none());
        assert!(!rig.answer(&id, "1").ok);
        assert_eq!(rig.all_queued_bytes(), b"\x1b[200~42\x1b[201~");

        // The editor echoed only part of a write-in. Leave it without
        // Return and never retry the paste when the page comes back.
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        std::fs::write(rig.dir.join("work/partial"), "").unwrap();
        let q = offer(&rig).unwrap();
        assert!(rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Write("42")).is_err());
        let before = rig.all_queued_bytes();
        assert!(before.ends_with(b"\x1b[201~") && !before.contains(&b'\r'));
        assert!(rig.visible(|s| s.contains("› 4. 4") && !s.contains("› 4. 42")));
        let id = redraw_after_gap(&rig);
        assert!(offer(&rig).is_none(), "the partial draft became a new offer");
        assert!(!rig.answer(&id, "3").ok);
        assert!(rig.all_queued_bytes() == before);
    }

    #[test]
    fn quick_answers_do_not_retry_or_follow_a_repeated_question() {
        let first = question("first", &["2", "1", "Other"]);
        let rig = show(LABELS, &first);
        let q = offer(&rig).unwrap();
        let sam = person("sam");
        std::fs::write(rig.dir.join("work/menu"), format!("• Working (7s • esc to interrupt)\n\n{LABELS}")).unwrap();
        rig.draw("choice");
        until("the fresh progress row", HANG_GUARD_SECS, &|| rig.visible(|s| s.contains("7s • esc")));
        rig.wait_for_redraw_check();
        assert_eq!(offer(&rig).as_ref(), Some(&q));
        append(&rig, &(message("Keep the seeds.") + &question("next", &["2", "1", "Other"])));
        let next = offer(&rig).unwrap();
        assert_ne!(q, next);
        assert!(rig.eng.send_choice(&sam, || 7, &q, Gesture::Pick(&q.choices[0])).is_err());
        assert!(rig.eng.send_choice(&sam, || 7, &next, Gesture::Pick(&q.choices[0])).is_err());
        assert_eq!(rig.all_queued_bytes(), b"");
        let sent = rig.eng.send_choice(&sam, || 7, &next, Gesture::Pick(&next.choices[0])).unwrap();
        assert_eq!(sent.status(), Status::Pending);
        assert!(offer(&rig).is_none());
        let AgentState::QueuedQuestion(current) = rig.state() else { panic!("missing pending question") };
        assert!(!rig.answer(&current.question_id, "3").ok);
        assert_eq!(rig.all_queued_bytes(), b"1");
        append(&rig, &event(json!({"type":"task_complete","turn_id":"plots"})));
        assert_eq!(sent.status(), Status::Uncertain);
    }

    #[test]
    fn quick_answers_need_fresh_input_and_a_new_call_after_a_rewrite() {
        let labels = ["2", "1", "Other"];
        for case in ["new", "late reply only", "spent call", "missing first"] {
            let rig = show(LABELS, &question("first", &labels));
            let sam = person("sam");
            let old = offer(&rig).unwrap();
            let click = || rig.eng.send_choice(&sam, || 7, &old, Gesture::Pick(&old.choices[0]));
            let sent = click().unwrap();
            let path = rig.dir.join("codex/orchard.jsonl");
            if case == "missing first" {
                let saved = path.with_extension("saved");
                std::fs::rename(&path, &saved).unwrap();
                rig.wait_for_redraw_check();
                std::fs::rename(saved, &path).unwrap();
            }
            // Same inode, length and contents. Even an exact late
            // reply can no longer confirm the first digit.
            let bytes = std::fs::read(&path).unwrap();
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().write_all(&bytes).unwrap();
            rig.wait_for_redraw_check();
            assert_eq!(sent.status(), Status::Uncertain);
            assert!(offer(&rig).is_none());
            let mut lines = receipt("first", "2");
            if case != "late reply only" {
                lines += &message("Keep the seeds.");
            }
            lines += &question(if case == "spent call" { "first" } else { "next" }, &labels);
            append(&rig, &lines);
            assert_eq!(sent.status(), Status::Uncertain);
            assert!(click().is_err());
            if case == "new" {
                let next = offer(&rig).expect("the fresh call should be answerable");
                assert_ne!(old.question, next.question);
                assert!(rig.eng.send_choice(&sam, || 7, &next, Gesture::Pick(&next.choices[1])).is_ok());
                assert_eq!(rig.all_queued_bytes(), b"12");
            } else {
                assert!(offer(&rig).is_none(), "{case}");
                assert_eq!(rig.all_queued_bytes(), b"1");
            }
        }
    }

    #[test]
    fn quick_answers_require_a_record_even_when_the_old_command_can_answer() {
        let labels = LABELS.replace("1. 2", "1. North").replace("2. 1", "2. South");
        let rig = CodexWaitPty::new(CliKind::Codex, false, &labels, false);
        let id = rig.question("opened");
        rig.wait_for_redraw_check();
        assert!(offer(&rig).is_none());
        assert!(rig.all_queued_bytes().is_empty());
        assert!(rig.answer(&id, "2").ok);
        assert_eq!(rig.all_queued_bytes(), b"2");
    }

    #[test]
    fn quick_answers_leave_partial_hidden_and_ambiguous_questions_alone() {
        let batch = question("first", &["2", "1", "Other"]);
        for (screen, rollout) in [
            (LABELS, String::new()),
            (LABELS, batch.split_once('\n').unwrap().1.to_owned()),
            (LABELS, batch.replace("functions", "lookalike")),
            (LABELS, question("other", &["2", "South", "Other"])),
            (LABELS, question("duplicate", &["2", "2", "Other"])),
            (LABELS, question("missing", &[])),
            (FOLDED_FRUIT, batch.clone()),
            (FOLDED, batch.clone() + &question("second", &["2", "1", "Other"])),
            (LABELS, batch.clone() + "{\"type\":"),
            (LABELS, batch.clone() + "{\"type\":\"compacted\"}\n"),
            (LABELS, question("long", &["2", &"a".repeat(544), "1", "Other"])),
        ] {
            let rig = show(screen, &rollout);
            assert!(offer(&rig).is_none(), "{rollout}");
            assert!(rig.all_queued_bytes().is_empty());
        }
    }

    #[test]
    fn quick_answers_reject_a_replaced_rollout_and_a_delayed_reattach() {
        let rig = show(LABELS, &question("a", &["2", "1", "Other"]));
        let q = offer(&rig).unwrap();
        let sam = person("sam");
        let click = || Gesture::Pick(&q.choices[0]);
        let file = rig.dir.join("codex/orchard.jsonl");
        let copy = file.with_extension("copy");
        std::fs::copy(&file, &copy).unwrap();
        std::fs::rename(&copy, &file).unwrap();
        assert!(rig.eng.send_choice(&sam, || 7, &q, click()).is_err());
        rig.wait_for_redraw_check();
        assert!(offer(&rig).is_none());
        assert_eq!(rig.all_queued_bytes(), b"");

        let rig = show(FOLDED, &question("b", &["2", "1", "Other"]));
        let q = offer(&rig).unwrap();
        // A person's tab has changed by the time the editor opens.
        let attachment = || if rig.visible(|s| s.contains("1. 2")) { 9 } else { 7 };
        assert!(rig.eng.send_choice(&sam, attachment, &q, Gesture::Pick(&q.choices[0])).is_err());
        assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D");
    }

    fn hand_over_reader(rig: &CodexWaitPty) {
        let held = rig.hold_watcher();
        let (turns, agy) = rig.eng.open_turns();
        let pty = rig.eng.ptys.get("site", "builder").unwrap();
        assert!(turns.contains_key(&pty.pty_id));
        // Hand over only the turn reader. The same test PTY keeps
        // displaying the original page throughout.
        let entry = serde_json::from_value(json!({
            "tree_id":"site","handle":"builder","pty_id":pty.pty_id,
            "pid":pty.pid,"cols":80,"rows":24,"master_fd":-1
        }))
        .unwrap();
        rig.eng.take_up_turns(&[entry], turns, agy);
        drop(held);
        rig.wait_for_redraw_check();
        assert!(rig.visible(|s| s.contains("Which plot?")));
    }

    #[test]
    fn quick_answers_do_not_survive_daemon_adoption_on_the_same_terminal() {
        for sent in [false, true] {
            let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
            let old = offer(&rig).unwrap();
            let click = || rig.eng.send_choice(&person("sam"), || 7, &old, Gesture::Pick(&old.choices[0]));
            let pending = sent.then(|| click().unwrap());
            hand_over_reader(&rig);
            assert!(offer(&rig).is_none());
            assert!(click().is_err());
            if let Some(receipt_before_handoff) = pending {
                append(&rig, &receipt("plots", "2"));
                assert_eq!(receipt_before_handoff.status(), Status::Uncertain);
                assert_eq!(rig.all_queued_bytes(), b"1");
            } else {
                assert!(rig.all_queued_bytes().is_empty());
            }
        }
    }

    #[test]
    fn quick_answers_need_all_the_rows_and_the_original_shortcuts() {
        let batch = question("plots", &["2", "1", "Other"]);
        let rig = show(LABELS, &batch);
        let q = offer(&rig).unwrap();
        let held = rig.hold_watcher();
        // Interrupt the draw before the footer and then replace a label.
        // The watcher still has the old page throughout both frames.
        for (menu, end) in [
            (LABELS.split_once("    3.").unwrap().0.to_owned(), "2. 1"),
            (LABELS.replace("2. 1", "2. South"), "main prompt"),
            (LABELS.replace("  enter submit   ^] skip   shift+→ main prompt", "  Scroll to read the entire option"), "entire option"),
        ] {
            std::fs::write(rig.dir.join("work/menu"), menu).unwrap();
            rig.draw("choice");
            until("the partial or changed editor", HANG_GUARD_SECS, &|| rig.visible(|s| s.trim_end().ends_with(end)));
            assert!(offer(&rig).is_none());
            assert!(rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Pick(&q.choices[1])).is_err());
        }
        assert!(rig.all_queued_bytes().is_empty());
        drop(held);

        let rig = show(FOLDED, &batch);
        std::fs::write(rig.dir.join("work/open"), LABELS.replace("2. 1", "2. South")).unwrap();
        let folded = offer(&rig).unwrap();
        assert!(rig.eng.send_choice(&person("sam"), || 7, &folded, Gesture::Pick(&folded.choices[1])).is_err());
        assert_eq!(rig.all_queued_bytes(), b"\x1b[1;2D");
    }

    #[test]
    fn quick_answers_retire_a_click_after_input_even_if_the_editor_still_shows() {
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let old = offer(&rig).unwrap();
        assert!(rig.type_choice(None, 0, b"2").ok);
        assert_eq!(rig.all_queued_bytes(), b"2");
        assert!(rig.visible(|s| s.contains("1. 2")));
        assert!(rig.eng.send_choice(&person("sam"), || 7, &old, Gesture::Pick(&old.choices[0])).is_err());
        rig.wait_for_redraw_check();
        if let Some(fresh) = offer(&rig) {
            let _ = rig.eng.send_choice(&person("sam"), || 7, &fresh, Gesture::Pick(&fresh.choices[1]));
        }
        assert_eq!(rig.all_queued_bytes(), b"2");
        assert!(offer(&rig).is_none());
        let AgentState::QueuedQuestion(current) = rig.state() else { panic!("expected the unchanged editor") };
        assert!(!rig.answer(&current.question_id, "3").ok);
        assert_eq!(rig.all_queued_bytes(), b"2");
    }

    #[test]
    fn quick_answers_do_not_resend_after_a_lost_write_result() {
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let sam = person("sam");
        let q = offer(&rig).unwrap();
        let click = || Gesture::Pick(&q.choices[2]);
        // Losing the attachment before the write leaves the question free.
        let checks = std::cell::Cell::new(0);
        let attachment = || {
            checks.set(checks.get() + 1);
            if checks.get() == 1 { 7 } else { 8 }
        };
        assert!(rig.eng.send_choice(&sam, attachment, &q, click()).is_err());
        assert!(rig.all_queued_bytes().is_empty());
        assert_eq!(offer(&rig).as_ref(), Some(&q));

        // The channel can close at the last check, after the claim
        // but before the writer sees a byte. There is no receipt.
        let refused = rig.eng.send_choice_with(&sam, || 7, &q, click(), |_| Err("channel closed"));
        assert!(refused.is_err());
        assert!(rig.all_queued_bytes().is_empty());
        assert_eq!(offer(&rig).as_ref(), Some(&q));

        // Let the actual checked PTY write succeed. Lose only its result.
        let sent = rig.eng.send_choice_with(
            &sam,
            || 7,
            &q,
            click(),
            |send| {
                send()?;
                Err("lost the writer's answer")
            },
        );
        assert_eq!(rig.all_queued_bytes(), b"3");
        rig.wait_for_redraw_check();
        assert!(rig.visible(|s| s.contains("1. 2")));
        let retry = rig.eng.send_choice(&sam, || 7, &q, click());
        assert_eq!(rig.all_queued_bytes(), b"3", "the repeated click reached the editor");
        assert!(retry.is_err());
        let AgentState::QueuedQuestion(current) = rig.state() else { panic!("expected the unchanged editor") };
        assert!(!rig.answer(&current.question_id, "3").ok);
        assert!(offer(&rig).is_none());
        let result = sent.unwrap();
        assert_eq!(result.status(), Status::Uncertain);
        append(&rig, &receipt("plots", "Other"));
        assert_eq!(result.status(), Status::Uncertain);
        assert_eq!(rig.all_queued_bytes(), b"3");
    }

    #[test]
    fn quick_answers_never_confirm_after_a_conflicting_reply() {
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let q = offer(&rig).unwrap();
        let sent = rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Pick(&q.choices[0])).unwrap();
        assert_eq!(sent.status(), Status::Pending);
        append(&rig, &receipt("plots", "1"));
        append(&rig, &receipt("plots", "2"));
        assert_eq!(sent.status(), Status::Uncertain);
        assert!(offer(&rig).is_none());
        assert_eq!(rig.all_queued_bytes(), b"1");
    }

    #[test]
    fn quick_answers_never_follow_a_replaced_reader_while_pending() {
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let q = offer(&rig).unwrap();
        let sam = person("sam");
        let click = || Gesture::Pick(&q.choices[0]);
        let result = rig.eng.send_choice(&sam, || 7, &q, click()).unwrap();
        assert_eq!(result.status(), Status::Pending);
        assert!(rig.eng.offer(&sam, "site", "builder", 8).is_none());
        assert!(rig.eng.send_choice(&sam, || 8, &q, click()).is_err());
        let old = rig.dir.join("codex/orchard.jsonl");
        let replacement = old.with_extension("copy");
        std::fs::copy(&old, &replacement).unwrap();
        std::fs::rename(&replacement, &old).unwrap();
        append(&rig, &receipt("plots", "2"));
        assert_eq!(result.status(), Status::Uncertain);
        assert_eq!(rig.all_queued_bytes(), b"1");
    }

    fn redraw_after_gap(rig: &CodexWaitPty) -> String {
        rig.draw("active");
        until("the watcher saw the editor disappear", HANG_GUARD_SECS, &|| matches!(rig.state(), AgentState::Working));
        rig.question("opened");
        rig.wait_for_redraw_check();
        let AgentState::QueuedQuestion(current) = rig.state() else { panic!("missing redrawn question") };
        current.question_id
    }

    #[test]
    fn quick_answers_do_not_reopen_a_spent_question_after_a_gap() {
        let sam = person("sam");
        let labels = LABELS.replace("1. 2", "1. North").replace("2. 1", "2. South");
        let batch = |id| question(id, &["North", "South", "Other"]);
        let mut doubles = Vec::new();
        for case in ["pending", "lost", "person"] {
            let rig = show(&labels, &batch("first"));
            let AgentState::QueuedQuestion(first) = rig.state() else { panic!("missing first question") };
            let original = offer(&rig).unwrap();
            let pick = Gesture::Pick(&original.choices[1]);
            match case {
                "pending" => assert_eq!(rig.eng.send_choice(&sam, || 7, &original, pick).unwrap().status(), Status::Pending),
                "lost" => {
                    let lost = rig.eng.send_choice_with(&sam, || 7, &original, pick, |write| {
                        write()?;
                        Err("missing acknowledgement")
                    });
                    assert_eq!(lost.unwrap().status(), Status::Uncertain);
                }
                _ => assert!(rig.type_choice(None, 0, b"2").ok),
            }
            assert_eq!(rig.all_queued_bytes().len(), 1);
            let id = redraw_after_gap(&rig);
            assert_ne!(id, first.question_id);
            let fresh = offer(&rig).is_some();
            let legacy = rig.answer(&id, "2").ok;
            let count = rig.all_queued_bytes().len();
            if fresh || legacy || count != 1 {
                doubles.push((case, fresh, legacy, count));
                continue;
            }
            if case == "person" {
                // One watcher pass sees the queue but has no batch ID.
                // The rest of the transcript contains no new question.
                let held = rig.hold_watcher();
                let bound = crate::harness::RECORD_LOOK_BYTES;
                let mut file = std::fs::OpenOptions::new().append(true).open(rig.dir.join("codex/orchard.jsonl")).unwrap();
                writeln!(file, "{}\n{{}}", " ".repeat(bound as usize - 1)).unwrap();
                let reader = rig.eng.with_run(&("site".into(), "builder".into()), |run| run.turn_record.as_ref().unwrap().1.clone());
                assert_eq!(reader.lock().unwrap().read_on(), bound);
                assert!(reader.lock().unwrap().catching_up());
                let pty = rig.eng.ptys.get("site", "builder").unwrap();
                let previous = rig.state();
                let mut state = previous.clone();
                rig.eng.observe_codex_question(&pty, &pty.active_bottom_text(u16::MAX), &mut state, &previous);
                let AgentState::QueuedQuestion(ref between) = state else { panic!("missing queue") };
                assert_ne!(between.question_id, id);
                rig.eng.db.update_agent_if("site", "builder", |ag| {
                    ag.state = state.clone();
                    true
                }).unwrap();
                assert!(offer(&rig).is_none());
                assert!(!rig.answer(&between.question_id, "2").ok);
                drop(held);
                rig.wait_for_redraw_check();
                assert!(!reader.lock().unwrap().catching_up());
                let AgentState::QueuedQuestion(current) = rig.state() else { panic!("missing queue after catch-up") };
                assert_ne!(current.question_id, between.question_id);
                assert!(offer(&rig).is_none());
                assert!(!rig.answer(&current.question_id, "2").ok);
                assert_eq!(rig.all_queued_bytes().len(), 1);
            }
            // A second call with the same words needs a fresh gesture.
            append(&rig, &(receipt("first", "South") + &batch("second")));
            let second = offer(&rig).expect("the next call should have its own choice");
            assert!(rig.eng.send_choice(&sam, || 7, &original, Gesture::Pick(&original.choices[1])).is_err());
            assert!(rig.eng.send_choice(&sam, || 7, &second, Gesture::Pick(&second.choices[1])).is_ok());
            assert_eq!(rig.all_queued_bytes().len(), 2);
        }
        assert!(doubles.is_empty(), "source, fresh offer, legacy accepted, byte count = {doubles:?}");
    }

    fn next_quick(app: &mut Present) -> olo_armada_proto::quick::Notice {
        loop {
            match next_push(&mut app.reader) {
                Some(ServerPush::Quick(notice)) => return notice,
                Some(ServerPush::Present { .. }) => panic!("no private update before the barrier"),
                Some(_) => {}
                None => panic!("missing private question push"),
            }
        }
    }

    struct Release<'a>(&'a deliver::AgentHold);

    impl Drop for Release<'_> {
        fn drop(&mut self) {
            self.0.let_go();
        }
    }

    #[test]
    fn quick_answers_follow_one_visit_and_take_one_gesture() {
        use olo_armada_proto::{
            presence::{PlaceTab, PresenceSays, TypingInto},
            quick::{Answer, Choice, Notice, Showing, Status as Delivery, VERSION},
        };
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let sam = person("sam");
        let user = sam.user.as_ref().unwrap();
        let open = |version| Present::open_version(&rig.eng, user, None, None, vec![], true, version);
        let mut app = open(VERSION);
        let Notice::Ready { conn, ticket, version } = next_quick(&mut app) else { panic!("no handshake") };
        assert_eq!((conn, version), (app.conn, VERSION));
        let mut other = open(VERSION);
        let Notice::Ready { ticket: other_ticket, .. } = next_quick(&mut other) else { panic!("no second channel") };
        let attach = |seq| ask(&rig.eng, &sam, Request::PtyAttach { tree_id: "site".into(), handle: "builder".into(), cols: 0, rows: 0, present: Some(conn), view_seq: Some(seq) });
        let Some(ResponseData::PtyAttached { pty_id, seq: Some(_), .. }) = attach(3).data else { panic!("no numbered terminal") };
        let AgentState::QueuedQuestion(q) = rig.state() else { panic!("missing editor") };
        let showing = Showing { view_seq: 3, pty_id, question_id: q.question_id };
        let here = at("site", PlaceTab::Agent, Some("builder"));
        let visit = |app: &mut Present, visit, showing| {
            let view = PresenceSays::Viewing { place: here.clone(), visit, showing };
            writeln!(app.stream, "{}", serde_json::to_string(&view).unwrap()).unwrap();
        };
        let offer_at = |app: &mut Present, expected| {
            let Notice::Current { visit, offer: Some(offer), .. } = next_quick(app) else { panic!("no offer") };
            assert_eq!(visit, expected);
            assert_eq!(offer.choices.len(), 3);
            Answer { version, conn, ticket, visit, view_seq: 3, token: offer.token, number: 1, choice: Choice::Pick { option: offer.choices[0].0 } }
        };
        let submit = |who: &CallerContext, answer: &Answer| ask(&rig.eng, who, Request::AnswerCurrent(answer.clone()));
        visit(&mut app, 1, Some(showing.clone()));
        let old = offer_at(&mut app, 1);
        // Same place before and after a typing update and a tab switch.
        let mut typing = here.clone();
        typing.typing = Some(TypingInto::Bar);
        app.says(typing);
        visit(&mut app, 2, None);
        app.says(here.clone());
        visit(&mut app, 3, Some(showing.clone()));
        let current = offer_at(&mut app, 3);
        assert!(!submit(&sam, &old).ok);
        assert!(attach(2).ok);
        let mut mixed = sam.clone();
        mixed.user.as_mut().unwrap().auth_level = olo_armada_proto::AuthLevel::VerifiedKey { fingerprint: "different".into() };
        let mut agent = agent_caller(&rig.eng, "site", "lead");
        agent.user = sam.user.clone();
        for caller in [
            agent,
            mixed,
            person("kim"),
            CallerContext::operator(),
            CallerContext { agent_hint: Some("lead".into()), ..sam.clone() },
            CallerContext { tree_hint: Some("site".into()), ..sam.clone() },
            CallerContext { harness_session_id: Some("session".into()), ..sam.clone() },
            CallerContext { screen_token: Some("screen".into()), ..sam.clone() },
        ] {
            assert!(!submit(&caller, &current).ok);
        }
        for wrong in [
            Answer { conn: other.conn, ..current.clone() },
            Answer { ticket: other_ticket, ..current.clone() },
            Answer { version: VERSION + 1, ..current.clone() },
            Answer { view_seq: 2, ..current.clone() },
            Answer { visit: 1, ..current.clone() },
        ] {
            assert!(!submit(&sam, &wrong).ok);
        }
        assert!(rig.all_queued_bytes().is_empty());
        let channel = rig.eng.people.quick(conn).unwrap();
        channel.writing.hold(("site".into(), "builder".into()));
        let first = std::thread::scope(|scope| {
            let worker = scope.spawn(|| submit(&sam, &current));
            let release = Release(&channel.writing);
            assert!(channel.writing.reached(HANG_GUARD_SECS));
            assert!(matches!(submit(&sam, &current).data, Some(ResponseData::CurrentAnswer(Delivery::Sending))));
            assert!(!submit(&sam, &Answer { token: old.token, ..current.clone() }).ok);
            assert!(!submit(&sam, &Answer { choice: Choice::Write { line: "South".into() }, ..current.clone() }).ok);
            assert!(!submit(&sam, &Answer { number: 2, ..current.clone() }).ok);
            drop(release);
            worker.join().unwrap()
        });
        assert!(matches!(first.data, Some(ResponseData::CurrentAnswer(Delivery::Pending))));
        assert!(matches!(submit(&sam, &current).data, Some(ResponseData::CurrentAnswer(Delivery::Pending))));
        assert!(!submit(&sam, &Answer { number: 2, ..current.clone() }).ok);
        append(&rig, &receipt("plots", "2"));
        assert!(matches!(next_quick(&mut app), Notice::Result { visit: 3, number: 1, status: Delivery::Confirmed, .. }));
        assert!(matches!(submit(&sam, &current).data, Some(ResponseData::CurrentAnswer(Delivery::Confirmed))));
        assert_eq!(rig.all_queued_bytes().len(), 1);
        // A later presence update is a barrier for every previous push.
        quiet_through_board(&mut other);
        other.close();
        app.close();
        assert!(!submit(&sam, &current).ok);
        for version in [0, VERSION + 1] {
            let mut old = open(version);
            assert!(ask(&rig.eng, &sam, Request::PtyAttach { tree_id: "site".into(), handle: "builder".into(), cols: 0, rows: 0, present: Some(old.conn), view_seq: Some(1) }).ok);
            quiet_through_board(&mut old);
            old.close();
        }
    }

    fn quiet_through_board(app: &mut Present) {
        let board = at("site", olo_armada_proto::presence::PlaceTab::Board, None);
        app.says(board.clone());
        loop {
            match next_push(&mut app.reader) {
                Some(ServerPush::Quick(_)) => panic!("a channel without this attachment saw a private push"),
                Some(ServerPush::PresenceUpdated(list)) if list.iter().flat_map(|p| &p.places).any(|p| p.conn == app.conn && p.place == board) => break,
                Some(_) => {}
                None => panic!("missing presence barrier"),
            }
        }
    }

    #[test]
    fn quick_answers_need_a_live_numbered_attach_even_after_a_legacy_detach() {
        use olo_armada_proto::{
            presence::{PlaceTab, PresenceSays},
            quick::{Answer, Choice, Notice, Showing, VERSION},
        };
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let sam = person("sam");
        let AgentState::QueuedQuestion(q) = rig.state() else { panic!("missing editor") };
        for case in ["closed", "evicted", "unnumbered", "unnumbered attach", "different key"] {
            let mut app = Present::open_version(&rig.eng, sam.user.as_ref().unwrap(), None, None, vec![], true, VERSION);
            let Notice::Ready { conn, ticket, version } = next_quick(&mut app) else { panic!("no handshake") };
            let attach = |view_seq| ask(&rig.eng, &sam, Request::PtyAttach { tree_id: "site".into(), handle: "builder".into(), cols: 0, rows: 0, present: Some(conn), view_seq });
            let Some(ResponseData::PtyAttached { pty_id, .. }) = attach(Some(3)).data else { panic!("no terminal") };
            let view = |app: &mut Present, visit, view_seq| {
                let showing = Showing { view_seq, pty_id: pty_id.clone(), question_id: q.question_id.clone() };
                let place = at("site", PlaceTab::Agent, Some("builder"));
                let line = PresenceSays::Viewing { place, visit, showing: Some(showing) };
                writeln!(app.stream, "{}", serde_json::to_string(&line).unwrap()).unwrap();
            };
            view(&mut app, 1, 3);
            let Notice::Current { offer: Some(offer), .. } = next_quick(&mut app) else { panic!("no offer") };
            let request = Request::AnswerCurrent(Answer { version, conn, ticket, visit: 1, view_seq: 3, token: offer.token, number: 1, choice: Choice::Pick { option: offer.choices[0].0 } });
            match case {
                "closed" => app.close(),
                "evicted" => {
                    rig.eng.people.evict(&[conn]);
                    assert!(!ask(&rig.eng, &sam, request.clone()).ok);
                    app.close();
                }
                _ => {
                    let legacy = case == "unnumbered";
                    if case == "unnumbered attach" {
                        assert!(attach(None).ok);
                    } else {
                        assert!(
                            ask(
                                &rig.eng,
                                &sam,
                                Request::PtyDetach { tree_id: "site".into(), handle: if legacy { "builder" } else { "lead" }.into(), present: conn, view_seq: if legacy { None } else { Some(4) } }
                            )
                            .ok
                        );
                    }
                    assert!(!ask(&rig.eng, &sam, request.clone()).ok, "{case}");
                    assert!(attach(Some(2)).ok);
                    view(&mut app, 2, if case == "different key" { 4 } else { 3 });
                    quiet_through_board(&mut app);
                    assert!(attach(Some(5)).ok);
                    view(&mut app, 3, 5);
                    assert!(matches!(next_quick(&mut app), Notice::Current { offer: Some(_), visit: 3, .. }));
                    app.close();
                }
            }
            assert!(!ask(&rig.eng, &sam, request).ok);
            assert!(rig.all_queued_bytes().is_empty());
        }
    }

    #[test]
    fn quick_answers_report_a_missing_record_while_pending() {
        use olo_armada_proto::{
            presence::{PlaceTab, PresenceSays},
            quick::{Answer, Choice, Notice, Showing, VERSION},
        };
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let sam = person("sam");
        let AgentState::QueuedQuestion(q) = rig.state() else { panic!("missing editor") };
        let mut app = Present::open_version(&rig.eng, sam.user.as_ref().unwrap(), None, None, vec![], true, VERSION);
        let Notice::Ready { conn, ticket, version } = next_quick(&mut app) else { panic!("no handshake") };
        let attach = |view_seq| ask(&rig.eng, &sam, Request::PtyAttach { tree_id: "site".into(), handle: "builder".into(), cols: 0, rows: 0, present: Some(conn), view_seq });
        let Some(ResponseData::PtyAttached { pty_id, .. }) = attach(Some(3)).data else { panic!("no terminal") };
        let view = |app: &mut Present, visit, view_seq| {
            let showing = Showing { view_seq, pty_id: pty_id.clone(), question_id: q.question_id.clone() };
            let place = at("site", PlaceTab::Agent, Some("builder"));
            let line = PresenceSays::Viewing { place, visit, showing: Some(showing) };
            writeln!(app.stream, "{}", serde_json::to_string(&line).unwrap()).unwrap();
        };
        view(&mut app, 1, 3);
        let Notice::Current { offer: Some(offer), .. } = next_quick(&mut app) else { panic!("no offer") };
        let request = Request::AnswerCurrent(Answer { version, conn, ticket, visit: 1, view_seq: 3, token: offer.token, number: 1, choice: Choice::Pick { option: offer.choices[0].0 } });
        // The socket supplies the principal. Even a perfect copy
        // of the person's request must fail on an agent socket.
        let send = |principal, people| {
            let (mut client, server) = std::os::unix::net::UnixStream::pair().unwrap();
            let serving = Serving::start(&rig.eng, server, principal, people);
            client.set_read_timeout(Some(Duration::from_secs(HANG_GUARD_SECS))).unwrap();
            let line = RpcEnvelope { id: 8, caller: sam.clone(), request: request.clone() }.line().unwrap();
            writeln!(client, "{line}").unwrap();
            let mut reply = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(client), &mut reply).unwrap();
            serving.ended("the answer");
            serde_json::from_str::<RpcReply>(&reply).unwrap()
        };
        assert!(!send(agent_caller(&rig.eng, "site", "lead").principal, false).ok);
        assert!(matches!(send(sam.principal.clone(), true).data, Some(ResponseData::CurrentAnswer(olo_armada_proto::quick::Status::Pending))));
        std::fs::remove_file(rig.dir.join("codex/orchard.jsonl")).unwrap();
        rig.wait_for_redraw_check();
        assert!(rig.eng.people.send_to(conn, ServerPush::Present { conn }));
        assert!(matches!(next_quick(&mut app), Notice::Result { status: olo_armada_proto::quick::Status::Uncertain, .. }));
        assert!(matches!(ask(&rig.eng, &sam, request.clone()).data, Some(ResponseData::CurrentAnswer(olo_armada_proto::quick::Status::Uncertain))));
        app.close();
        assert_eq!(rig.all_queued_bytes(), b"1");
    }

    #[test]
    fn quick_answers_reoffer_on_a_new_visit_then_withdraw_when_the_record_goes() {
        switch_during_write(false);
    }

    #[test]
    fn quick_answers_keep_the_choice_when_a_visit_ends_at_the_last_check() {
        switch_during_write(true);
    }

    fn switch_during_write(at_last_check: bool) {
        use olo_armada_proto::{
            presence::{PlaceTab, PresenceSays, TypingInto},
            quick::{Answer, Choice, Notice, Showing, VERSION},
        };
        let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
        let sam = person("sam");
        let mut app = Present::open_version(&rig.eng, sam.user.as_ref().unwrap(), None, None, vec![], true, VERSION);
        let Notice::Ready { conn, ticket, version } = next_quick(&mut app) else { panic!("no handshake") };
        let attach = Request::PtyAttach { tree_id: "site".into(), handle: "builder".into(), cols: 0, rows: 0, present: Some(conn), view_seq: Some(6) };
        let Some(ResponseData::PtyAttached { pty_id, .. }) = ask(&rig.eng, &sam, attach).data else { panic!("no terminal") };
        let AgentState::QueuedQuestion(q) = rig.state() else { panic!("no question") };
        let showing = Showing { view_seq: 6, pty_id, question_id: q.question_id };
        let place = at("site", PlaceTab::Agent, Some("builder"));
        let view = |app: &mut Present, visit, showing| {
            let line = PresenceSays::Viewing { place: place.clone(), visit, showing };
            writeln!(app.stream, "{}", serde_json::to_string(&line).unwrap()).unwrap();
        };
        view(&mut app, 1, Some(showing.clone()));
        let Notice::Current { offer: Some(old), .. } = next_quick(&mut app) else { panic!("no offer") };
        let first = Answer { version, conn, ticket, visit: 1, view_seq: 6, token: old.token, number: 1, choice: Choice::Pick { option: old.choices[0].0 } };
        let channel = rig.eng.people.quick(conn).unwrap();
        let barrier = if at_last_check { &channel.before_send } else { &channel.writing };
        barrier.hold(("site".into(), "builder".into()));
        let still = rig.hold_watcher();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| ask(&rig.eng, &sam, Request::AnswerCurrent(first.clone())));
            let release = Release(barrier);
            assert!(barrier.reached(HANG_GUARD_SECS));
            view(&mut app, 2, None);
            view(&mut app, 3, Some(showing));
            // A typing update on the same stream follows the refresh.
            let mut typing = place.clone();
            typing.typing = Some(TypingInto::Bar);
            app.says(typing.clone());
            app.until("the next visit", |list| list.iter().flat_map(|p| &p.places).any(|p| p.conn == conn && p.place == typing));
            drop(release);
            assert!(!worker.join().unwrap().ok);
        });
        assert!(rig.all_queued_bytes().is_empty());
        assert!(rig.eng.people.send_to(conn, ServerPush::Present { conn }));
        let Notice::Current { offer: Some(new), visit: 3, .. } = next_quick(&mut app) else { panic!("the new visit lost its offer") };
        assert_ne!(new.token, first.token);
        // Consume the barrier after the offer.
        loop {
            match next_push(&mut app.reader).expect("the barrier") {
                ServerPush::Quick(_) => panic!("the old visit sent a private result"),
                ServerPush::Present { .. } => break,
                _ => {}
            }
        }
        drop(still);
        if at_last_check {
            let fresh = Answer { visit: 3, token: new.token, number: 2, choice: Choice::Pick { option: new.choices[0].0 }, ..first };
            let answer = || ask(&rig.eng, &sam, Request::AnswerCurrent(fresh.clone()));
            assert!(matches!(answer().data, Some(ResponseData::CurrentAnswer(olo_armada_proto::quick::Status::Pending))));
            append(&rig, &receipt("plots", "2"));
            assert!(matches!(next_quick(&mut app), Notice::Result { visit: 3, number: 2, status: olo_armada_proto::quick::Status::Confirmed, .. }));
            assert!(matches!(answer().data, Some(ResponseData::CurrentAnswer(olo_armada_proto::quick::Status::Confirmed))));
            assert_eq!(rig.all_queued_bytes(), b"1");
            app.close();
            return;
        }
        std::fs::remove_file(rig.dir.join("codex/orchard.jsonl")).unwrap();
        rig.wait_for_redraw_check();
        assert!(rig.eng.people.send_to(conn, ServerPush::Present { conn }));
        assert!(matches!(next_quick(&mut app), Notice::Current { offer: None, visit: 3, .. }));
        let expired = Answer { visit: 3, token: new.token, number: 2, choice: Choice::Pick { option: new.choices[0].0 }, ..first };
        assert!(!ask(&rig.eng, &sam, Request::AnswerCurrent(expired)).ok);
        assert!(rig.all_queued_bytes().is_empty());
        app.close();
    }

    mod write {
        use super::*;
        use olo_armada_proto::quick::{Answer as Submission, Choice as GestureOnWire, Notice as Update, Status as Delivery};

        fn writer_fixture() -> CodexWaitPty {
            let rig = show(LABELS, &question("plots", &["2", "1", "Other"]));
            let sess = rig.eng.ptys.get("site", "builder").unwrap();
            sess.resize(80, 24, 0, 0).unwrap();
            rig.wait_for_redraw_check();
            rig
        }

        fn echo_cells(rig: &CodexWaitPty, width: usize) {
            std::fs::write(rig.dir.join("work/echo.cells"), width.to_string()).unwrap();
        }

        #[test]
        fn quick_write_and_pick_do_not_infer_an_action_from_the_label() {
            for (index, label, shortcut) in [(2, "Other", b'3'), (0, "2", b'1')] {
                for pick in [true, false] {
                    let rig = writer_fixture();
                    let q = offer(&rig).unwrap();
                    echo_cells(&rig, label.len());
                    let gesture = if pick { Gesture::Pick(&q.choices[index]) } else { Gesture::Write(label) };
                    let sent = rig.eng.send_choice(&person("sam"), || 7, &q, gesture).unwrap();
                    let expected = if pick { vec![shortcut] } else { format!("\x1b[200~{label}\x1b[201~\r").into_bytes() };
                    assert!(rig.all_queued_bytes() == expected);
                    assert_eq!(sent.status(), Status::Pending);
                    append(&rig, &receipt("plots", label));
                    assert_eq!(sent.status(), Status::Confirmed);
                }
            }
        }

        #[test]
        fn quick_write_requires_the_exact_echo_and_caret() {
            for (alter, width) in [(true, 5), (false, 4)] {
                let rig = writer_fixture();
                let q = offer(&rig).unwrap();
                if alter {
                    std::fs::write(rig.dir.join("work/alter-echo"), "").unwrap();
                }
                echo_cells(&rig, width);
                let answer = || rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Write("Other"));
                assert!(answer().is_err());
                assert!(answer().is_err());
                assert!(rig.all_queued_bytes() == b"\x1b[200~Other\x1b[201~");
                assert!(offer(&rig).is_none());
            }
        }

        #[test]
        fn quick_write_rechecks_the_caret_boundary_after_resize() {
            for (suffix, cells) in [("a", 1), ("e\u{301}", 1), ("👨‍👩‍👧‍👦", 2)] {
                let rig = writer_fixture();
                let sess = rig.eng.ptys.get("site", "builder").unwrap();
                let old = offer(&rig).unwrap();
                echo_cells(&rig, 70);
                let fits = "x".repeat(70 - cells) + suffix;
                let answer = |q: &Offer, text: &str| rig.eng.send_choice(&person("sam"), || 7, q, Gesture::Write(text));
                assert!(answer(&old, &(fits.clone() + "x")).is_err());
                sess.resize(79, 24, 0, 0).unwrap();
                rig.wait_for_redraw_check();
                let smaller = offer(&rig).unwrap();
                assert!(answer(&old, &fits).is_err());
                assert!(answer(&smaller, &fits).is_err());
                assert!(rig.all_queued_bytes().is_empty());
                sess.resize(80, 24, 0, 0).unwrap();
                rig.wait_for_redraw_check();
                let fresh = offer(&rig).unwrap();
                let result = answer(&fresh, &fits);
                check_echo(&rig, &fits, 70, result.map(|s| s.status()).ok());
            }
        }

        // In the default terminal a joined family can occupy separate
        // wide cells. Only the exact one-row echo warrants Return.
        fn check_echo(rig: &CodexWaitPty, line: &str, width: u16, status: Option<Status>) {
            let screen = rig.eng.ptys.get("site", "builder").unwrap().input_screen().unwrap();
            assert_eq!(screen.cursor, Some((7 + width, 7)));
            let mut rows = screen.text.lines().skip(7);
            let echoed = rows.next().unwrap().strip_prefix("  › 4. ").unwrap();
            let paste = format!("\x1b[200~{line}\x1b[201~");
            let bytes = rig.all_queued_bytes();
            if echoed == line {
                assert_eq!(status, Some(Status::Pending));
                assert!(bytes == format!("{paste}\r").as_bytes());
            } else {
                assert!(line.ends_with("👨‍👩‍👧‍👦"));
                let next = rows.next().unwrap();
                let expected = line.replace('\u{200d}', "\u{200d} ");
                let observed = if next.is_empty() { echoed.to_owned() } else { format!("{echoed} {next}") };
                eprintln!("FAMILY width={width} echoed={} following={} spacer_match={} return={}", echoed.len(), next.len(), observed == expected, bytes.ends_with(b"\r"));
                assert!(observed == expected);
                assert_eq!(status, None);
                assert!(bytes == paste.as_bytes());
                assert!(offer(rig).is_none());
            }
        }

        #[test]
        fn quick_write_does_not_submit_a_split_grapheme_even_with_the_right_caret() {
            let rig = writer_fixture();
            echo_cells(&rig, 9);
            let q = offer(&rig).unwrap();
            let line = "xxxxxxx👨‍👩‍👧‍👦";
            let result = rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Write(line));
            check_echo(&rig, line, 9, result.map(|s| s.status()).ok());
        }

        #[test]
        fn quick_write_cannot_fall_back_to_raw_bytes_when_paste_turns_off() {
            let rig = writer_fixture();
            let sess = rig.eng.ptys.get("site", "builder").unwrap();
            let old = offer(&rig).unwrap();
            assert!(sess.input_modes().2);
            let mut entered = false;
            let result = rig.eng.send_choice_with(&person("sam"), || 7, &old, Gesture::Write("2"), |send| {
                // The host already checked the mode. Only the PTY reader needs
                // to run here. Waiting for the watcher would deadlock the record.
                assert!(!entered);
                entered = true;
                rig.draw("paste-off");
                until("the PTY processed the mode change", HANG_GUARD_SECS, &|| !sess.input_modes().2);
                send()
            });
            assert!(entered);
            assert!(rig.all_queued_bytes().is_empty());
            assert_eq!(result.unwrap().status(), Status::Uncertain);
        }

        #[test]
        fn quick_write_losing_acknowledgement_keeps_the_paste_claimed() {
            for lose_return in [false, true] {
                let rig = writer_fixture();
                let q = offer(&rig).unwrap();
                echo_cells(&rig, 1);
                let mut writes = 0;
                let result = rig.eng.send_choice_with(&person("sam"), || 7, &q, Gesture::Write("2"), |send| {
                    send()?;
                    writes += 1;
                    if writes == 1 && lose_return { Ok(()) } else { Err("lost acknowledgement") }
                });
                assert_eq!(writes, if lose_return { 2 } else { 1 });
                assert_eq!(result.unwrap().status(), Status::Uncertain);
                assert!(rig.eng.send_choice(&person("sam"), || 7, &q, Gesture::Write("2")).is_err());
                let id = redraw_after_gap(&rig);
                assert!(offer(&rig).is_none());
                assert!(!rig.answer(&id, "1").ok);
                let expected: &[u8] = if lose_return { b"\x1b[200~2\x1b[201~\r" } else { b"\x1b[200~2\x1b[201~" };
                assert!(rig.all_queued_bytes() == expected);
            }
        }

        fn visit_for_write(rig: &CodexWaitPty) -> (Present, Submission, Option<u64>) {
            use olo_armada_proto::{
                presence::{PlaceTab, PresenceSays},
                quick::{Showing, VERSION},
            };
            let sam = person("sam");
            let AgentState::QueuedQuestion(q) = rig.state() else { panic!("missing question") };
            let mut app = Present::open_version(&rig.eng, sam.user.as_ref().unwrap(), None, None, vec![], true, VERSION);
            let Update::Ready { conn, ticket, version } = next_quick(&mut app) else { panic!("missing ticket") };
            let attach = Request::PtyAttach { tree_id: "site".into(), handle: "builder".into(), cols: 0, rows: 0, present: Some(conn), view_seq: Some(3) };
            let Some(ResponseData::PtyAttached { pty_id, seq: Some(_), .. }) = ask(&rig.eng, &sam, attach).data else { panic!("missing terminal") };
            let showing = Showing { view_seq: 3, pty_id, question_id: q.question_id };
            let place = at("site", PlaceTab::Agent, Some("builder"));
            let line = PresenceSays::Viewing { place, visit: 1, showing: Some(showing) };
            writeln!(app.stream, "{}", serde_json::to_string(&line).unwrap()).unwrap();
            let Update::Current { offer: Some(o), visit: 1, .. } = next_quick(&mut app) else { panic!("missing offer") };
            let cells = serde_json::to_value(&o).unwrap().get("write_cells").and_then(Value::as_u64);
            let a = Submission { version, conn, ticket, visit: 1, view_seq: 3, token: o.token, number: 1, choice: GestureOnWire::Write { line: "2".into() } };
            (app, a, cells)
        }

        fn submit_write(rig: &CodexWaitPty, a: &Submission) -> Option<Delivery> {
            match ask(&rig.eng, &person("sam"), Request::AnswerCurrent(a.clone())).data {
                Some(ResponseData::CurrentAnswer(status)) => Some(status),
                _ => None,
            }
        }

        #[test]
        fn quick_write_rejects_a_missing_capability_before_the_writer() {
            check_unavailable(true);
        }

        #[test]
        fn quick_write_requires_paste_but_pick_still_works() {
            check_unavailable(false);
        }

        fn check_unavailable(folded: bool) {
            let rig = show(if folded { FOLDED } else { LABELS }, &question("plots", &["2", "1", "Other"]));
            if !folded {
                let sess = rig.eng.ptys.get("site", "builder").unwrap();
                rig.draw("paste-off");
                until("paste mode off", HANG_GUARD_SECS, &|| !sess.input_modes().2);
            }
            let (app, a, cells) = visit_for_write(&rig);
            assert_eq!(cells, None);
            let result = submit_write(&rig, &a);
            assert_eq!(result, Some(Delivery::Refused));
            assert_eq!(submit_write(&rig, &a), result);
            assert!(rig.all_queued_bytes().is_empty());
            app.close();
            let fresh = offer(&rig).unwrap();
            let sent = rig.eng.send_choice(&person("sam"), || 7, &fresh, Gesture::Pick(&fresh.choices[2])).unwrap();
            assert_eq!(sent.status(), Status::Pending);
            let expected: &[u8] = if folded { b"\x1b[1;2D3" } else { b"3" };
            assert!(rig.all_queued_bytes() == expected);
        }

        #[test]
        fn quick_write_leaves_a_marked_or_edited_last_row_alone() {
            let marked = LABELS.replace("› 1.", "  1.").replace("  4. Other (write an answer)", "› 4. Other (write an answer)");
            for body in [marked, LABELS.replace("Other (write an answer)", "keep this draft")] {
                let rig = show(&body, &question("plots", &["2", "1", "Other"]));
                assert!(offer(&rig).is_none());
                assert!(rig.all_queued_bytes().is_empty());
            }
        }

        #[test]
        fn quick_write_caps_utf8_even_when_every_mark_fits() {
            let rig = writer_fixture();
            let (app, mut a, _) = visit_for_write(&rig);
            let line = format!("ab{}", "\u{301}".repeat(2047));
            assert_eq!(line.len(), 4096);
            a.choice = GestureOnWire::Write { line: format!("{line}x") };
            let too_big = ask(&rig.eng, &person("sam"), Request::AnswerCurrent(a.clone()));
            assert!(!too_big.ok);
            assert!(rig.all_queued_bytes().is_empty());
            // Deliberately echo a different first character. Even a terminal
            // that preserves 2047 marks must never receive Return here.
            echo_cells(&rig, 2);
            std::fs::write(rig.dir.join("work/alter-echo"), "").unwrap();
            a.choice = GestureOnWire::Write { line: line.clone() };
            let result = submit_write(&rig, &a);
            assert_eq!(result, Some(Delivery::Uncertain));
            assert_eq!(submit_write(&rig, &a), result);
            assert!(rig.all_queued_bytes() == format!("\x1b[200~{line}\x1b[201~").as_bytes());
            app.close();
        }

        #[test]
        fn quick_write_keeps_a_valid_token_across_an_ordinary_paint() {
            let rig = writer_fixture();
            let (app, a, _) = visit_for_write(&rig);
            let sess = rig.eng.ptys.get("site", "builder").unwrap();
            echo_cells(&rig, 1);
            let before = sess.input_screen().unwrap().stamp;
            std::fs::write(rig.dir.join("work/menu"), format!("• Working (7s • esc to interrupt)\n\n{LABELS}")).unwrap();
            rig.draw("choice");
            until("updated clock above the question", HANG_GUARD_SECS, &|| {
                sess.input_screen().is_some_and(|now| now.stamp != before && now.text.contains("7s • esc") && now.text.contains("shift+→ main prompt"))
            });
            rig.wait_for_redraw_check();
            assert_eq!(submit_write(&rig, &a), Some(Delivery::Pending));
            assert!(rig.all_queued_bytes() == b"\x1b[200~2\x1b[201~\r");
            app.close();
        }

        #[test]
        fn quick_write_retires_the_old_channel_token_after_a_resize_round_trip() {
            change_and_return(false);
        }

        #[test]
        fn quick_write_retires_the_old_channel_token_after_a_mode_round_trip() {
            change_and_return(true);
        }

        fn change_and_return(mode_only: bool) {
            let rig = writer_fixture();
            let (mut app, mut a, original) = visit_for_write(&rig);
            let sess = rig.eng.ptys.get("site", "builder").unwrap();
            echo_cells(&rig, 1);
            let mut changes = Vec::new();
            for back in [false, true] {
                if mode_only {
                    rig.draw(if back { "paste-on" } else { "paste-off" });
                    until("the paste mode changed", HANG_GUARD_SECS, &|| sess.input_modes().2 == back);
                } else {
                    let width = if back { 80 } else { 79 };
                    sess.resize(width, 24, 0, 0).unwrap();
                    assert_eq!(sess.input_screen().unwrap().cols, width);
                }
                // Let the watcher see each intermediate state. The presence
                // marker bounds the pushes even if the old host sends none.
                rig.wait_for_redraw_check();
                assert!(rig.eng.people.send_to(a.conn, ServerPush::Present { conn: a.conn }));
                let mut change = None;
                loop {
                    match next_push(&mut app.reader) {
                        Some(ServerPush::Present { .. }) => break,
                        Some(ServerPush::Quick(Update::Current { visit: 1, offer: Some(o), .. })) => {
                            assert!(change.is_none());
                            let cells = serde_json::to_value(&o).unwrap().get("write_cells").and_then(Value::as_u64);
                            change = Some((o.token, cells));
                        }
                        Some(ServerPush::Quick(_)) | None => panic!("unexpected update during a width or paste change"),
                        _ => {}
                    }
                }
                changes.push(change);
            }
            // The same one-cell text still fits. Its original gesture expired.
            let stale = submit_write(&rig, &a);
            let wrote = !rig.all_queued_bytes().is_empty();
            assert!(stale.is_none() && !wrote, "old token returned {stale:?}, wrote bytes = {wrote}");
            let [Some((first, limit)), Some((last, restored))] = &changes[..] else { panic!("missing capability update") };
            assert!(first != last && first != &a.token && last != &a.token);
            assert_eq!((original, *limit, *restored), (Some(70), (!mode_only).then_some(69), Some(70)));
            a.token = last.clone();
            a.number += 1;
            assert_eq!(submit_write(&rig, &a), Some(Delivery::Pending));
            assert!(rig.all_queued_bytes() == b"\x1b[200~2\x1b[201~\r");
            app.close();
        }
    }
}
