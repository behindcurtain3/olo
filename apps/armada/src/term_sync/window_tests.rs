//! The window's copy of an agent's terminal, or a job's, against a host whose attaches and
//! resizes are answered when the test says, in any order: what is shown is the host's screen.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use olo_armada_proto::{AgentState, AgentView, AuthLevel, CliKind, Request, ResponseData, RpcReply, ServerPush, UserIdentity};
use olo_kit::{MouseButton, View as _, WindowHandle, WindowOptions, point, px};
use olo_rex_vt::GhosttyTerminal;

use crate::transport::ArmadaConn;
use crate::{ArmadaApp, ClientConfig, Msg};

const WAIT: Duration = Duration::from_secs(10);

fn ask<R: Send + 'static>(window: &WindowHandle<ArmadaApp>, f: impl FnOnce(&mut ArmadaApp, &mut olo_kit::Cx<ArmadaApp>) -> R + Send + 'static) -> R {
    let (tx, rx) = mpsc::channel();
    window.update(move |app, cx| {
        let answer = f(app, cx);
        cx.after_flush(move |_| {
            let _ = tx.send(answer);
        });
    });
    rx.recv_timeout(WAIT).expect("the window's looper answers")
}

fn agent(handle: &str, state: AgentState) -> AgentView {
    serde_json::from_value(serde_json::json!({ "agent_id": handle, "handle": handle, "tree_id": "t", "cli": CliKind::Claude, "cwd": "/var/tmp", "state": state, "updated_at": 0 })).unwrap()
}

/// What a held ask is answered with: data, or a refusal's code.
type Held = Result<ResponseData, &'static str>;

/// The answers given, by kind and number ([`PtyHost::answer`]), and their bell.
type Answers = Arc<(Mutex<HashMap<(bool, usize), Held>>, Condvar)>;

/// A host answering each terminal attach and resize when the test says, by its number among
/// those of its kind (attaches `true`), in the order asked; anything else at once.
struct PtyHost {
    asked: mpsc::Receiver<Request>,
    seen: Vec<Request>,
    answers: Answers,
}

impl PtyHost {
    fn new(sock: &std::path::Path) -> PtyHost {
        use std::io::{BufRead, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let (tx, asked) = mpsc::channel();
        let answers: Answers = Arc::default();
        let counts: Arc<[AtomicUsize; 2]> = Arc::default();
        let held = answers.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, held, counts) = (tx.clone(), held.clone(), counts.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines() {
                        let Ok(env) = line.map_err(|e| e.to_string()).and_then(|l| serde_json::from_str::<olo_armada_proto::RpcEnvelope>(&l).map_err(|e| e.to_string())) else { return };
                        let kind = match &env.request {
                            Request::PtyAttach { .. } => Some(true),
                            Request::PtyResize { .. } => Some(false),
                            _ => None,
                        };
                        let k = kind.map(|attach| counts[usize::from(attach)].fetch_add(1, Ordering::SeqCst));
                        let _ = tx.send(env.request);
                        let reply = match kind.zip(k) {
                            None => RpcReply::ok(env.id, ResponseData::Ok),
                            Some(key) => {
                                let (lock, came) = &*held;
                                let until = Instant::now() + Duration::from_secs(30);
                                let mut answers = lock.lock().unwrap();
                                let answer = loop {
                                    if let Some(answer) = answers.remove(&key) {
                                        break answer;
                                    }
                                    let left = until.saturating_duration_since(Instant::now());
                                    if left.is_zero() {
                                        return;
                                    }
                                    answers = came.wait_timeout(answers, left).unwrap().0;
                                };
                                match answer {
                                    Ok(data) => RpcReply::ok(env.id, data),
                                    Err(code) => RpcReply::err(env.id, code, "its program is in the middle of writing a sequence"),
                                }
                            }
                        };
                        if out.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        PtyHost { asked, seen: Vec::new(), answers }
    }

    fn answer(&self, attach: bool, k: usize, answer: Held) {
        let (lock, came) = &*self.answers;
        lock.lock().unwrap().insert((attach, k), answer);
        came.notify_all();
    }

    /// Attach `k` answered with `screen` (what was written to a terminal of 140 × 50, a size
    /// no view of the window has) as the host's snapshot of terminal `pty`, holding its
    /// changes up to `seq`.
    fn snapshot(&self, k: usize, pty: &str, screen: &str, seq: u64) {
        let mut term = GhosttyTerminal::new(140, 50).unwrap();
        term.vt_write(screen.as_bytes());
        let snapshot = term.encode_snapshot().unwrap();
        self.answer(true, k, Ok(ResponseData::PtyAttached { pty_id: pty.into(), snapshot, cols: 140, rows: 50, seq: Some(seq) }));
    }

    /// What has been asked, waiting up to `wait` for `until` to hold of it.
    fn seen_until(&mut self, wait: Duration, until: impl Fn(&[Request]) -> bool) -> &[Request] {
        let end = Instant::now() + wait;
        while !until(&self.seen) {
            match self.asked.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(request) => self.seen.push(request),
                Err(_) => break,
            }
        }
        while let Ok(request) = self.asked.try_recv() {
            self.seen.push(request);
        }
        &self.seen
    }

    /// The attaches asked, once `n` are (or `WAIT` has passed).
    fn attaches(&mut self, n: usize) -> usize {
        self.attaches_in(n, WAIT)
    }

    /// The attaches asked, once `n` are or `wait` has passed: where fewer are to be asked,
    /// how many are by then.
    fn attaches_in(&mut self, n: usize, wait: Duration) -> usize {
        let count = |seen: &[Request]| seen.iter().filter(|r| matches!(r, Request::PtyAttach { .. })).count();
        count(self.seen_until(wait, |seen| count(seen) >= n))
    }

    /// The sizes asked of the host, once `n` are (or `wait` has passed).
    fn resizes(&mut self, n: usize, wait: Duration) -> Vec<(u16, u16)> {
        let sizes = |seen: &[Request]| seen.iter().filter_map(|r| if let Request::PtyResize { cols, rows, .. } = r { Some((*cols, *rows)) } else { None }).collect::<Vec<_>>();
        sizes(self.seen_until(wait, |seen| sizes(seen).len() >= n))
    }
}

/// The window, 1060 × 720, connected to a [`PtyHost`], its project `t` with `agents`.
fn window(name: &str, agents: &[&str]) -> (WindowHandle<ArmadaApp>, PtyHost, crate::test_dir::TestDir) {
    let dir = crate::test_dir::TestDir::new(name);
    let sock = dir.join("d.sock");
    let host = PtyHost::new(&sock);
    let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
    let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
    let me = crate::config::LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "dana".into() };
    let config = ClientConfig { hosts: Vec::new(), active_host_id: None, user: me, ..Default::default() };
    let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 720.0), move |cx| ArmadaApp::with_config(None, config, cx));
    let agents: Vec<AgentView> = agents.iter().map(|h| agent(h, AgentState::Idle)).collect();
    ask(&window, move |app, cx| {
        app.conn = Some(conn);
        app.active_tree = Some("t".into());
        app.agents = agents;
        cx.invalidate();
    });
    (window, host, dir)
}

fn show(window: &WindowHandle<ArmadaApp>, handle: &str) {
    let handle = handle.to_owned();
    ask(window, move |app, cx| {
        app.selected_agent = Some(handle);
        app.sync_terminal_for_selected(cx);
        cx.invalidate();
    });
}

fn push(window: &WindowHandle<ArmadaApp>, push: ServerPush) {
    ask(window, move |app, cx| app.message(Msg::Push(Box::new(push)), cx));
}

fn output(handle: &str, pty: &str, seq: u64, bytes: &[u8]) -> ServerPush {
    ServerPush::PtyOutput { tree_id: "t".into(), handle: handle.into(), bytes: bytes.to_vec(), pty_id: Some(pty.into()), seq: Some(seq) }
}

/// The copy's text (its lines' ends trimmed, blank ones left out) and size.
fn copy(window: &WindowHandle<ArmadaApp>) -> (String, (u16, u16)) {
    ask(window, |app, cx| {
        let t = app.terminal.read(cx);
        (t.copy_text().lines().map(str::trim_end).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n"), t.copy_size())
    })
}

/// The copy's text once it is `text`, or what it is after `WAIT`.
fn copy_comes_to(window: &WindowHandle<ArmadaApp>, text: &str) -> String {
    let end = Instant::now() + WAIT;
    loop {
        let (now, _) = copy(window);
        if now == text || Instant::now() > end {
            return now;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the pane says over its screen, as agents read it.
fn pane_says(window: &WindowHandle<ArmadaApp>) -> Vec<String> {
    ask(window, |_, _| ());
    let nodes = olo_kit::lint::nodes(window);
    let Some(term) = nodes.iter().find(|n| n.role == "Terminal") else { return Vec::new() };
    nodes.iter().filter(|n| n.role == "Label" && n.x >= term.x && n.y >= term.y && n.x + n.width <= term.x + term.width + 1.0 && n.y + n.height <= term.y + term.height + 1.0).filter_map(|n| n.name.clone()).collect()
}

/// Output the host wrote after its snapshot was taken can reach the app before the
/// snapshot does, and output already in it too: shown once each, in order. A size another
/// window gave the host is the copy's, said over the pane, and a press there takes this
/// window's back. A number missing asks for the snapshot again. (Unnumbered, the first was
/// lost and the second written twice, and the copy kept its own size with the host's
/// status line drawn rows above its foot, till a resize had the program draw everything,
/// request 56.)
#[test]
fn a_terminal_shown_is_its_hosts_whatever_reached_the_window_first() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-order", &["a"]);
    show(&window, "a");
    assert_eq!(host.attaches(1), 1);
    push(&window, output("a", "p1", 4, b"hello "));
    push(&window, output("a", "p1", 5, b"world"));
    assert_eq!(copy(&window).0, "", "what was pushed was written before the snapshot came");
    host.snapshot(0, "p1", "hello ", 4);
    assert_eq!(copy_comes_to(&window, "hello world"), "hello world");
    // (The snapshot's 140 × 50 made the view's, as the host tells it was.)
    let ours = host.resizes(1, WAIT);
    assert_eq!(ours.len(), 1, "the view's size never asked");
    let ours = ours[0];
    host.answer(false, 0, Ok(ResponseData::Ok));
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 6, cols: ours.0, rows: ours.1 });
    assert_eq!(copy(&window).1, ours);
    assert_eq!(pane_says(&window), Vec::<String>::new());

    // (Another window's size: the copy's, said, and taken back by a press in the pane.)
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 7, cols: 60, rows: 12 });
    assert_eq!(copy(&window).1, (60, 12), "the copy kept a size the host no longer had");
    assert_eq!(pane_says(&window), ["At another window’s size: click or type here to fit it"]);
    // (In a band the pane lends it: no row of the screen under it, its first row below.
    // It stood over the first rows in a narrow pane, for as long as the person read on.)
    let nodes = olo_kit::lint::nodes(&window);
    let term = nodes.iter().find(|n| n.role == "Terminal").expect("the terminal is drawn").clone();
    let said = nodes.iter().find(|n| n.role == "Label" && n.name.as_deref() == Some("At another window’s size: click or type here to fit it")).expect("the notice is read");
    let (first, _) = ask(&window, |app, cx| {
        let scale = cx.scale_factor();
        app.terminal.read(cx).row_grid(scale)
    });
    assert!(said.y + said.height <= term.y + first, "the notice stands over the screen's first row: its foot at {}, the row's top at {}", said.y + said.height - term.y, first);
    let at = point(px(term.x + term.width / 2.0), px(term.y + term.height / 2.0));
    ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
    ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
    assert_eq!(host.resizes(2, WAIT), [ours, ours], "a press in the pane didn't take its size back");

    // (Change 8 never came: asked again.)
    push(&window, output("a", "p1", 9, b"!"));
    assert_eq!(host.attaches(2), 2, "a number missing asked nothing");
    window.close();
}

/// An attach can name the terminal after its request is already on screen.
/// The button and the command belong to the same card.
#[test]
fn an_unread_request_keeps_its_command_when_the_terminal_arrives() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-card", &["sam"]);
    show(&window, "sam");
    assert_eq!(host.attaches(1), 1);
    let request = serde_json::from_value(serde_json::json!({
        "approval_id": "ap1", "tool": "Bash", "command": "make test", "summary": "Run the tests?",
        "raw_box": "", "raised_at": 0, "choices": [], "words_from": "hook", "unread": true
    })).unwrap();
    push(&window, ServerPush::AgentUpdated(agent("sam", AgentState::WaitingApproval(request))));
    let check = || {
        let nodes = olo_kit::lint::nodes(&window);
        assert!(nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Answer in Terminal")));
        assert!(nodes.iter().any(|n| n.role == "Document" && n.value.as_deref() == Some("$ make test")), "the card lost the command");
    };
    check();
    host.snapshot(0, "p1", "ready", 1);
    assert_eq!(copy_comes_to(&window, "ready"), "ready");
    check();
    window.close();
}

/// Rows changed quickly: another agent's screen never shows under this one's output, and an
/// answer asked before the last is never loaded over it, whatever order they come in.
/// (The copy was written over, and answers loaded as they came, an older last.)
#[test]
fn an_agent_shown_is_never_drawn_over_another_or_an_older_answer() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-cross", &["a", "b"]);
    show(&window, "a");
    host.attaches(1);
    show(&window, "b");
    assert_eq!(host.attaches(2), 2);
    push(&window, output("b", "pb", 2, b"-two"));
    assert_eq!(copy(&window).0, "", "b's output was written before its screen came");
    host.snapshot(1, "pb", "bee", 1);
    assert_eq!(copy_comes_to(&window, "bee-two"), "bee-two");
    host.snapshot(0, "pa", "aye", 1);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(copy(&window).0, "bee-two", "a's answer, come late, was shown in b's place");

    // (a, b and a again, each asked before the next is chosen (so the host numbers them in
    // that order: each is a connection of its own): the last asked is shown, the first
    // come last.)
    show(&window, "a");
    assert_eq!(host.attaches(3), 3);
    show(&window, "b");
    assert_eq!(host.attaches(4), 4);
    show(&window, "a");
    assert_eq!(host.attaches(5), 5);
    host.snapshot(4, "pa", "new", 1);
    assert_eq!(copy_comes_to(&window, "new"), "new");
    host.snapshot(3, "pb", "bee", 1);
    host.snapshot(2, "pa", "old", 0);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(copy(&window).0, "new", "an older answer was loaded over the newer");
    window.close();
}

/// A host that can't give a screen yet (its program in the middle of writing a sequence a
/// second and more) is asked again when the program next writes, and the pane says so
/// meanwhile, quietly, not in red on the status line. (It said "snapshot_err: invalid
/// value" in red for 20 s and showed the last agent's screen till a resize.)
#[test]
fn a_screen_not_given_yet_is_asked_again_when_its_program_writes() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-refused", &["a"]);
    show(&window, "a");
    host.attaches(1);
    host.answer(true, 0, Err("snapshot_err"));
    let end = Instant::now() + WAIT;
    while pane_says(&window).is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(pane_says(&window), ["a’s screen is shown when its program next writes."]);
    assert_eq!(ask(&window, |app, _| app.toast.clone()), None, "said on the status line");
    push(&window, output("a", "p1", 7, b" now"));
    assert_eq!(host.attaches(2), 2, "its program's next write asked nothing");
    host.snapshot(1, "p1", "shown", 6);
    assert_eq!(copy_comes_to(&window, "shown now"), "shown now");
    assert_eq!(pane_says(&window), Vec::<String>::new());
    window.close();
}

/// Once no attach waits for its answer (or `WAIT` has passed).
fn answered_all(window: &WindowHandle<ArmadaApp>) {
    let end = Instant::now() + WAIT;
    while ask(window, |app, _| app.term_sync.asked.is_some()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The same agent shown again while its copy is in step (a press on its row, Show Agent): what
/// its program wrote after the host took the new snapshot, come first, is on the screen once
/// the snapshot is in; and that ask refused leaves the screen as it is, with nothing said over
/// it. (The snapshot was loaded over it and nothing asked for it, a screen wrong till its
/// program wrote again, request 56; refused, the pane said its screen was still to come.)
#[test]
fn the_same_agent_shown_again_keeps_what_its_program_wrote_meanwhile() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-again", &["a"]);
    show(&window, "a");
    host.attaches(1);
    host.snapshot(0, "p1", "hello", 4);
    assert_eq!(copy_comes_to(&window, "hello"), "hello");
    show(&window, "a");
    assert_eq!(host.attaches(2), 2, "shown again, nothing was asked");
    push(&window, output("a", "p1", 5, b" world"));
    host.snapshot(1, "p1", "hello", 4);
    answered_all(&window);
    assert_eq!(copy(&window).0, "hello world", "what was written after the snapshot was lost");
    show(&window, "a");
    assert_eq!(host.attaches(3), 3);
    host.answer(true, 2, Err("snapshot_err"));
    answered_all(&window);
    assert_eq!(pane_says(&window), Vec::<String>::new(), "a screen in step was said to be still to come");
    push(&window, output("a", "p1", 6, b"!"));
    assert_eq!(copy(&window).0, "hello world!");
    window.close();
}

/// However much is pushed while the snapshot is asked for, one attach waits at a time: past
/// what is kept, it is asked again once, when the one waiting is answered, and not again once
/// a whole one is in. (A terminal flooding over a slow link must not ask in a loop.)
#[test]
fn one_attach_waits_at_a_time_whatever_is_pushed_meanwhile() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-flood", &["a"]);
    show(&window, "a");
    host.attaches(1);
    // (20 MiB, more than is kept, in 64 KiB writes after the snapshot that will come.)
    let chunk = vec![b'y'; 64 << 10];
    let last = (20 << 20) / chunk.len() as u64;
    for seq in 1..=last {
        let pushed = output("a", "p1", seq, &chunk);
        window.update(move |app, cx| app.message(Msg::Push(Box::new(pushed)), cx));
    }
    ask(&window, |_, _| ());
    assert_eq!(host.attaches_in(2, Duration::from_millis(500)), 1, "asked again while one waited");
    host.snapshot(0, "p1", "", 0);
    assert_eq!(host.attaches(2), 2, "what was let go of was never asked for again");
    // (Its program writing on while the snapshot is asked: what it wrote after it applied
    // from the kept, and nothing asked again for it.)
    push(&window, output("a", "p1", last + 1, b" then"));
    host.snapshot(1, "p1", "whole", last);
    assert_eq!(copy_comes_to(&window, "whole then"), "whole then");
    push(&window, output("a", "p1", last + 2, b"!"));
    assert_eq!(copy_comes_to(&window, "whole then!"), "whole then!");
    assert_eq!(host.attaches_in(3, Duration::from_millis(500)), 2, "asked again with the copy whole");
    window.close();
}

/// The host resizes before taking the snapshot. Even a resize corrected
/// as soon as the snapshot arrives makes the program reflow twice.
#[test]
fn switching_terminals_attaches_at_the_new_panes_size() {
    use crate::message_row::{MessageFrom::Agent, MessageMsg};

    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-switch", &["a", "b", "shell"]);
    ask(&window, |app, _| app.agents[2].cli = CliKind::Command);
    let grid = || ask(&window, |app, cx| app.terminal.read(cx).grid().unwrap());
    let draft = |text: &'static str| {
        ask(&window, move |app, cx| {
            app.agent_message.field.update(cx, |field, cx| field.set_text(text, cx));
            app.message(Msg::Message(MessageMsg::Typed(Agent)), cx);
        });
    };
    // Only the window resize while the shell is showing should need a resize RPC.
    host.answer(false, 0, Ok(ResponseData::Ok));
    let mut visit = |handle: &'static str, n| {
        ask(&window, move |app, cx| app.message(Msg::ShowAgent(handle.into()), cx));
        assert_eq!(host.attaches(n), n);
        let (who, cols, rows) = host.seen.iter().rev().find_map(|r| match r {
            Request::PtyAttach { handle, cols, rows, .. } => Some((handle, *cols, *rows)),
            _ => None,
        }).unwrap();
        assert_eq!(who, handle);
        let (w, h) = if (cols, rows) == (0, 0) { grid() } else { (cols, rows) };
        let snapshot = GhosttyTerminal::new(w, h).unwrap().encode_snapshot().unwrap();
        host.answer(true, n - 1, Ok(ResponseData::PtyAttached { pty_id: handle.into(), snapshot, cols: w, rows: h, seq: Some(1) }));
        answered_all(&window);
        (cols, rows)
    };

    visit("b", 1);
    let agent = grid();
    let peer = visit("a", 2);
    let shell = visit("shell", 3);
    let command = grid();
    assert!(command.1 > agent.1);
    let empty = visit("a", 4);
    draft("first\nsecond\nthird");
    visit("shell", 5);
    let multiline = visit("a", 6);
    assert!(grid().1 < agent.1, "the draft should borrow rows locally");

    visit("shell", 7);
    ask(&window, |_, cx| cx.resize_window(olo_kit::size(px(980.0), px(620.0))));
    let until = Instant::now() + WAIT;
    while grid() == command {
        assert!(Instant::now() < until, "the Command pane never resized");
    }
    let smaller_command = grid();
    let resized = visit("a", 8);
    draft("");
    let smaller = grid();
    assert!(smaller.0 < agent.0 && smaller.1 < agent.1);
    assert_eq!([peer, empty, multiline, resized], [agent, agent, agent, smaller]);
    assert_eq!(shell, command);
    assert_eq!(host.resizes(1, WAIT), [smaller_command]);
    assert_eq!(ask(&window, |app, _| app.resize_asks), 1);
    window.close();
}

#[test]
fn attaching_a_picture_to_a_draft_leaves_the_hosts_terminal_alone() {
    use crate::attachments::{AttachFor, AttachMsg};
    use crate::message_row::{MessageFrom::Agent, MessageMsg};
    use crate::transfers::Clipboard;

    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-chip", &["a"]);
    show(&window, "a");
    host.attaches(1);
    host.snapshot(0, "p1", "ready", 1);
    copy_comes_to(&window, "ready");
    let ours = host.resizes(1, WAIT);
    assert_eq!(ours.len(), 1);
    host.answer(false, 0, Ok(ResponseData::Ok));
    let (cols, rows) = ours[0];
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 2, cols, rows });
    let acknowledged = || {
        let until = Instant::now() + WAIT;
        while ask(&window, |app, _| app.resizing.is_some()) {
            assert!(Instant::now() < until, "the resize was never acknowledged");
        }
    };
    acknowledged();
    let before = ask(&window, |app, cx| {
        app.agent_message.field.update(cx, |f, cx| f.set_text("Check the picture", cx));
        app.message(Msg::Message(MessageMsg::Typed(Agent)), cx);
        let (key, _) = app.draft_owner_of(Agent).unwrap();
        let picture = Clipboard::Picture { mime: "image/png".into(), bytes: vec![0; 170_000] };
        app.message(Msg::Attach(AttachMsg::Pasted(AttachFor::Bar(Agent), key, picture)), cx);
        (app.resize_asks, app.term_sync.attachment())
    });
    let pane = ask(&window, |app, cx| app.terminal.read(cx).grid().unwrap());
    assert_eq!(pane.0, cols);
    assert!(pane.1 < rows, "the picture took no space in the pane");
    let requests = || ask(&window, |app, _| (app.resize_asks, app.term_sync.attachment()));
    assert_eq!(requests(), before, "adding the picture resized or reattached the terminal");
    push(&window, output("a", "p1", 3, b" now"));
    assert_eq!(copy_comes_to(&window, "ready now"), "ready now");
    ask(&window, |app, cx| {
        assert_eq!(app.agent_message.field.read(cx).text(), "Check the picture");
        assert_eq!(app.message_attached(Agent).files().len(), 1);
        assert!(app.terminal.read(cx).is_locked());
        assert!(!app.terminal.read(cx).at_other_size());
    });
    ask(&window, |app, cx| {
        app.agent_message.field.update(cx, |f, cx| f.set_text("Check the picture\nand the text", cx));
        app.message(Msg::Message(MessageMsg::Typed(Agent)), cx);
    });
    assert_eq!(ask(&window, |app, cx| app.terminal.read(cx).attach_grid()), (cols, rows));
    assert_eq!(requests(), before, "typing a second line changed the host's terminal");
    // A taller window at the same width must still be recognised.
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 4, cols, rows: rows + 10 });
    assert!(ask(&window, |app, cx| app.terminal.read(cx).at_other_size()), "the picture hid another viewer's size");
    let term = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Terminal").unwrap();
    let at = point(px(term.x + term.width / 2.0), px(term.y + term.height / 2.0));
    for down in [true, false] {
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, down)).recv_timeout(WAIT).unwrap();
    }
    assert_eq!(host.resizes(2, WAIT), [(cols, rows), (cols, rows)]);
    host.answer(false, 1, Ok(ResponseData::Ok));
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 5, cols, rows });
    acknowledged();

    // The window shrinks while the picture is attached. Remove the
    // picture and the second line before the host answers the resize.
    ask(&window, |_, cx| cx.resize_window(olo_kit::size(px(1060.0), px(620.0))));
    let asked = host.resizes(3, WAIT);
    assert_eq!(asked.len(), 3);
    let (width, height) = asked[2];
    assert_eq!(width, cols);
    assert!(height < rows);
    let before = requests();
    ask(&window, |app, cx| {
        app.message(Msg::Attach(AttachMsg::Remove(AttachFor::Bar(Agent), 0)), cx);
        app.agent_message.field.update(cx, |f, cx| f.set_text("Check the picture", cx));
        app.message(Msg::Message(MessageMsg::Typed(Agent)), cx);
    });
    assert_eq!(ask(&window, |app, cx| app.terminal.read(cx).grid()), Some((width, height)));
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 6, cols: width, rows: height });
    host.answer(false, 2, Ok(ResponseData::Ok));
    acknowledged();
    assert_eq!(requests(), before, "removing the picture changed the host's terminal");
    window.close();
}

/// A box raised over the terminal takes rows of its pane, none of the host's terminal: no
/// resize as it comes or goes (each was a repaint of its program, a box drawn whole cut,
/// and another size for every other window showing it); and one resize of the window's at
/// a time, its latest size asked when the last is answered.
#[test]
fn a_box_raised_resizes_nothing_and_one_resize_waits_at_a_time() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-lent", &["a"]);
    show(&window, "a");
    host.attaches(1);
    host.snapshot(0, "p1", "ready", 1);
    copy_comes_to(&window, "ready");
    // (The copy's 140 × 50 made the view's: answered, the copy is the host's.)
    let ours = host.resizes(1, WAIT);
    assert_eq!(ours.len(), 1);
    host.answer(false, 0, Ok(ResponseData::Ok));
    let (cols, rows) = ours[0];
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 2, cols, rows });
    let boxed: olo_armada_proto::ApprovalBox = serde_json::from_value(serde_json::json!({
        "approval_id": "ap1", "shown_whole": true, "tool": "Bash", "command": "make test", "summary": "Run make test", "raw_box": "", "raised_at": 0,
        "choices": [{ "index": 1, "label": "Yes", "changes_mode": false, "safe_once": true, "is_reject": false }, { "index": 2, "label": "No", "changes_mode": false, "safe_once": false, "is_reject": true }]
    }))
    .unwrap();
    let mut asking = agent("a", AgentState::WaitingApproval(boxed));
    asking.updated_at = 1;
    push(&window, ServerPush::AgentUpdated(asking));
    let end = Instant::now() + WAIT;
    while !olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Allow Once")) {
        assert!(Instant::now() < end, "no box drawn");
        std::thread::sleep(Duration::from_millis(20));
        ask(&window, |_, _| ());
    }
    let mut answered = agent("a", AgentState::Working);
    answered.updated_at = 2;
    push(&window, ServerPush::AgentUpdated(answered));
    assert_eq!(host.resizes(2, Duration::from_millis(500)), [(cols, rows)], "a box raised or gone resized the host's terminal");

    // (The window made smaller three times while the first resize waits: one asked, then
    // the latest.)
    for (w, h) in [(1000.0, 680.0), (960.0, 640.0), (900.0, 600.0)] {
        ask(&window, move |_, cx| cx.resize_window(olo_kit::size(px(w), px(h))));
        std::thread::sleep(Duration::from_millis(100));
    }
    let asked = host.resizes(3, Duration::from_millis(500));
    assert_eq!(asked.len(), 2, "a resize asked while one waited: {asked:?}");
    host.answer(false, 1, Ok(ResponseData::Ok));
    let asked = host.resizes(3, WAIT);
    assert_eq!(asked.len(), 3, "the latest size never asked: {asked:?}");
    let latest = ask(&window, |app, cx| app.terminal.read(cx).grid());
    assert_eq!(Some(asked[2]), latest, "the size asked last wasn't the window's latest");
    window.close();
}

/// How many of the copy's top rows the pane leaves out, once it is `n`, or what it is
/// after `WAIT`.
fn left_out_comes_to(window: &WindowHandle<ArmadaApp>, n: u16) -> u16 {
    let end = Instant::now() + WAIT;
    loop {
        let now = ask(window, |app, cx| app.terminal.read(cx).rows_left_out());
        if now == n || Instant::now() > end {
            return now;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A copy taller than its pane (another window's size, rows lent) shows its program's
/// first lines while it has written no further, and its foot, where a harness has its
/// input, once it has; and the row its cursor is on before what is under it, where the
/// pane can't hold both. (Drawn from its foot always, an agent just started showed only
/// the empty rows under its lines, an alert over it, ARMADA-HOST-4 C.)
#[test]
fn a_copy_taller_than_its_pane_shows_what_its_program_wrote() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-taller", &["a"]);
    show(&window, "a");
    host.attaches(1);
    host.snapshot(0, "p1", "ready", 1);
    copy_comes_to(&window, "ready");
    let ours = host.resizes(1, WAIT);
    host.answer(false, 0, Ok(ResponseData::Ok));
    let (cols, rows) = ours[0];
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 2, cols, rows });
    let (first, row) = ask(&window, |app, cx| {
        let scale = cx.scale_factor();
        app.terminal.read(cx).row_grid(scale)
    });
    // (Another window's size, 12 rows taller: drawn once it is said over the pane.)
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "a".into(), pty_id: "p1".into(), seq: 3, cols, rows: rows + 12 });
    let end = Instant::now() + WAIT;
    while pane_says(&window).is_empty() {
        assert!(Instant::now() < end, "the copy at another window's size was never drawn");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(ask(&window, |app, cx| app.terminal.read(cx).rows_left_out()), 0, "its program's first line was left out above the pane");
    // (The rows of the band the words take above the screen: as many fewer shown.)
    let (below_band, _) = ask(&window, |app, cx| {
        let scale = cx.scale_factor();
        app.terminal.read(cx).row_grid(scale)
    });
    let band = ((below_band - first) / row).round() as u16;
    // (Written on its last row: its foot in view.)
    push(&window, output("a", "p1", 4, format!("\x1b[{};1Hinput>", rows + 12).as_bytes()));
    assert_eq!(left_out_comes_to(&window, 12 + band), 12 + band, "its last row, where its input is, was under the pane");
    // (Its cursor gone up to its sixth row, its last row still written: the pane can't
    // hold both, and its cursor's row is kept.)
    push(&window, output("a", "p1", 5, b"\x1b[6;1H"));
    assert_eq!(left_out_comes_to(&window, 5), 5, "the row the person types on was left out for what is under it");
    window.close();
}

/// Change `seq` of job `j1`'s terminal (`pty`), what its program wrote.
fn job_output(pty: &str, seq: u64, bytes: &[u8]) -> ServerPush {
    ServerPush::PtyOutput { tree_id: "t".into(), handle: olo_armada_proto::job_handle("j1"), bytes: bytes.to_vec(), pty_id: Some(pty.into()), seq: Some(seq) }
}

/// The Jobs view's copy of the terminal shown live: its text and size, as [`copy`]'s.
fn job_copy(window: &WindowHandle<ArmadaApp>) -> (String, (u16, u16)) {
    ask(window, |app, cx| {
        let t = app.jobs_pane.output.read(cx);
        (t.copy_text().lines().map(str::trim_end).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n"), t.copy_size())
    })
}

fn job_copy_comes_to(window: &WindowHandle<ArmadaApp>, text: &str) -> String {
    let end = Instant::now() + WAIT;
    loop {
        let (now, _) = job_copy(window);
        if now == text || Instant::now() > end {
            return now;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A job's terminal shown live in the Jobs view is its host's as an agent's is: what its
/// program wrote after the host's snapshot, come first, and what is already in it, shown
/// once each in order; a size another window gave the host, the copy's; a number missing,
/// the snapshot asked again. (Written as it came, the first was lost under the snapshot and
/// the second written twice, and the copy kept its own size: ARMADA-HOST-8 B-2's found.)
#[test]
fn a_jobs_terminal_shown_live_is_its_hosts_whatever_reached_the_window_first() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-sync-job", &[]);
    let job: olo_armada_proto::JobRecord = serde_json::from_value(serde_json::json!({
        "job_id": "j1", "tree_id": "t", "requested_by": "@dana", "name": "migrate", "command": ["sh", "migrate"], "cwd": "/var/tmp", "status": "running", "created_at": 1, "tty": true
    }))
    .unwrap();
    ask(&window, move |app, cx| {
        app.people.present(7);
        app.jobs = vec![job];
        app.jobs_pane.chosen = Some("j1".into());
        app.command("tab.board", cx);
        app.board_pane.view = crate::board::BoardView::Jobs;
        cx.invalidate();
    });
    assert_eq!(host.attaches(1), 1, "the job's terminal was never asked for");
    push(&window, job_output("p1", 4, b"hello "));
    push(&window, job_output("p1", 5, b"world"));
    assert_eq!(job_copy(&window).0, "", "what was pushed was written before the snapshot came");
    host.snapshot(0, "p1", "hello ", 4);
    assert_eq!(job_copy_comes_to(&window, "hello world"), "hello world");
    // (The snapshot's 140 × 50 made the view's, as the host tells it was.)
    let ours = host.resizes(1, WAIT);
    assert_eq!(ours.len(), 1, "the view's size never asked");
    let ours = ours[0];
    host.answer(false, 0, Ok(ResponseData::Ok));
    let resized = |seq, (cols, rows)| ServerPush::PtyResized { tree_id: "t".into(), handle: olo_armada_proto::job_handle("j1"), pty_id: "p1".into(), seq, cols, rows };
    push(&window, resized(6, ours));
    assert_eq!(job_copy(&window).1, ours);
    push(&window, resized(7, (60, 12)));
    assert_eq!(job_copy(&window).1, (60, 12), "the copy kept a size the host no longer had");
    // (Change 8 never came: asked again.)
    push(&window, job_output("p1", 9, b"!"));
    assert_eq!(host.attaches(2), 2, "a number missing asked nothing");
    window.close();
}

fn painted(window: &WindowHandle<ArmadaApp>) -> String {
    ask(window, |app, cx| app.terminal.read(cx).painted_line())
}

/// The writer can pause indefinitely between writes. Advance the
/// synchronized output deadline only when the test asks for it.
fn hold_redraw(window: &WindowHandle<ArmadaApp>) {
    ask(window, |app, cx| app.terminal.update(cx, |t, _| t.redraw_time = Some(Instant::now())));
}

/// A second attach can arrive after the program has begun erasing its screen.
/// Its answer and the writes following it must leave a whole frame on screen.
#[test]
fn a_refresh_during_a_redraw_keeps_the_last_complete_screen() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-redraw", &["ana"]);
    show(&window, "ana");
    host.snapshot(0, "p1", "ready", 4);
    assert_eq!(host.resizes(1, WAIT).len(), 1);
    host.answer(false, 0, Ok(ResponseData::Ok));
    assert_eq!(painted(&window), "ready");
    hold_redraw(&window);
    show(&window, "ana");
    assert_eq!(host.attaches(2), 2);
    push(&window, output("ana", "p1", 5, b"\x1b[?2026h\x1b[2J\x1b[Hpart"));
    assert_eq!(painted(&window), "ready");
    host.snapshot(1, "p1", "ready", 4);
    answered_all(&window);
    assert!(ask(&window, |app, _| app.term_sync.asked.is_none()));
    assert_eq!(painted(&window), "ready", "another attach blanked the pane during synchronized output");
    push(&window, output("ana", "p1", 6, b" two\x1b[?2026l"));
    assert_eq!(painted(&window), "part two");

    // A repeat answer from before a resize must leave the new grid
    // and the scrollback the person is reading intact.
    show(&window, "ana");
    assert_eq!(host.attaches(3), 3);
    push(&window, output("ana", "p1", 7, " history\r\n".repeat(80).as_bytes()));
    push(&window, ServerPush::PtyResized { tree_id: "t".into(), handle: "ana".into(), pty_id: "p1".into(), seq: 8, cols: 80, rows: 24 });
    let before = copy(&window);
    assert!(before.0.starts_with("part two") && before.1 == (80, 24));
    host.snapshot(2, "p1", "part two", 6);
    answered_all(&window);
    assert!(ask(&window, |app, _| app.term_sync.asked.is_none()));
    assert_eq!(copy(&window), before);
    window.close();
}

/// A slow display can get the end of one frame and the start of another
/// together. It must show the completed one even if the writer pauses there.
#[test]
fn a_refresh_between_two_updates_shows_the_completed_one() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-between", &["ana"]);
    hold_redraw(&window);
    show(&window, "ana");
    host.snapshot(0, "p1", "ready", 4);
    assert_eq!(host.resizes(1, WAIT).len(), 1);
    host.answer(false, 0, Ok(ResponseData::Ok));
    assert_eq!(painted(&window), "ready");
    // A program can print an example of the escape, or put it in
    // its title. Only a real mode change starts another update.
    let mut seen = Vec::new();
    let mut seq = 5;
    push(&window, output("ana", "p1", seq, b"\x1b[?2026h\x1b[2J\x1b[Hfirst\x1b[?20"));
    assert_eq!(painted(&window), "ready");
    for bytes in [
        &b"26l\x1b[?2026h\x1b[2J\x1b[Hsecond ?2026h"[..],
        b"\x1b[?2026l\x1b[?2026h\x1b[2J\x1b[Hthird ?2026l",
        b"\x1b[?2026l\x1b[?2026h\x1b[2J\x1b[Hfourth\x1b]2;sample ?2026h\x07",
        b"\x1b[?2026l\x1b[?25;02026h\x1b[2J\x1b[Hfifth",
        b"\x1b[?2026l\x1b[?2026h\x1b[2J\x1b[?2026h\x1b[Hsixth",
    ] {
        seq += 1;
        push(&window, output("ana", "p1", seq, bytes));
        seen.push(painted(&window));
    }
    assert_eq!(seen, ["first", "second ?2026h", "third ?2026l", "fourth", "fifth"]);
    push(&window, output("ana", "p1", seq + 1, b"\x1b[?2026l"));
    assert_eq!(painted(&window), "sixth");
    push(&window, output("ana", "p1", seq + 2, b"\x1b[?20"));
    push(&window, output("ana", "p1", seq + 3, b"26h\x1b[H\x1b[2Jno end"));
    assert_eq!(painted(&window), "sixth");
    ask(&window, |app, cx| app.terminal.update(cx, |t, cx| {
        t.redraw_time = Some(t.redraw_time.unwrap() + Duration::from_secs(2));
        t.message(crate::terminal_view::TermMsg::Wake, cx);
    }));
    assert_eq!(painted(&window), "no end", "a missing end mark froze the pane");
    window.close();
}

#[test]
fn a_refresh_cannot_publish_a_broken_snapshot_or_rewind_a_new_run() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-run", &["ana"]);
    show(&window, "ana");
    host.snapshot(0, "p1", "ready", 4);
    assert_eq!(host.resizes(1, WAIT).len(), 1);
    host.answer(false, 0, Ok(ResponseData::Ok));
    show(&window, "ana");
    assert_eq!(host.attaches(2), 2);
    let old = ask(&window, |app, _| app.term_sync.attachment());
    let mut view = agent("ana", AgentState::Idle);
    view.pty_id = Some("p2".into());
    view.updated_at = 10;
    push(&window, ServerPush::AgentUpdated(view));
    assert_eq!(painted(&window), "", "the previous run was visible under the new one");
    ask(&window, move |app, cx| {
        let late = crate::AttachAnswer::Snapshot { pty_id: "p1".into(), seq: Some(5), bytes: b"old".to_vec() };
        app.message(Msg::Attached(Arc::downgrade(app.conn.as_ref().unwrap()), old, "t".into(), "ana".into(), late), cx);
        assert_eq!(app.current_agent_ref().unwrap().pty_id.as_deref(), Some("p2"));
    });
    host.snapshot(1, "p1", "old", 5);
    assert_eq!(host.attaches(3), 3);
    host.answer(true, 2, Ok(ResponseData::PtyAttached { pty_id: "p2".into(), snapshot: b"GHOSTSNP\x01\0".to_vec(), cols: 140, rows: 50, seq: Some(7) }));
    answered_all(&window);
    assert!(ask(&window, |app, _| app.term_sync.refused() && !app.term_sync.attached_to("p2")));
    assert_eq!(painted(&window), "");
    push(&window, output("ana", "p2", 8, b"!"));
    host.snapshot(3, "p2", "new", 7);
    assert_eq!(host.resizes(2, WAIT).len(), 2);
    host.answer(false, 1, Ok(ResponseData::Ok));
    assert_eq!(painted(&window), "new!");
    window.close();
}

/// A new connection can deliver a snapshot from the middle of an update.
/// The pane keeps the old frame only for the same host, agent and PTY.
#[test]
fn a_refresh_reconnecting_in_a_redraw_keeps_only_this_runs_screen() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-reconnect", &["ana"]);
    hold_redraw(&window);
    show(&window, "ana");
    host.snapshot(0, "p1", "ready", 4);
    assert_eq!(host.resizes(1, WAIT).len(), 1);
    host.answer(false, 0, Ok(ResponseData::Ok));
    ask(&window, |app, cx| {
        app.term_sync.connected_again();
        app.sync_terminal_for_selected(cx);
    });
    host.snapshot(1, "p1", "\x1b[?2026h\x1b[?1049h\x1b[Hstage", 8);
    assert_eq!(host.resizes(2, WAIT).len(), 2);
    host.answer(false, 1, Ok(ResponseData::Ok));
    assert_eq!(painted(&window), "ready");
    push(&window, output("ana", "p1", 9, b" one\x1b[?2026l"));
    assert_eq!(painted(&window), "stage one");
    push(&window, output("ana", "p1", 10, b"\x1b[?2026h\x1b[2J"));
    assert_eq!(painted(&window), "stage one");
    push(&window, output("ana", "p1", 11, b"\x1bc"));
    assert_eq!(painted(&window), "", "a real reset was hidden");
    push(&window, output("ana", "p1", 12, b"again"));
    assert_eq!(painted(&window), "again");
    ask(&window, |app, cx| {
        app.agents[0].agent_id = "another".into();
        app.sync_terminal_for_selected(cx);
    });
    assert_eq!(painted(&window), "");
    host.snapshot(2, "p2", "hello", 1);
    assert_eq!(host.resizes(3, WAIT).len(), 3);
    host.answer(false, 2, Ok(ResponseData::Ok));
    assert_eq!(painted(&window), "hello");

    // The same PTY ID does not authorize another viewer to see a frame.
    ask(&window, |app, cx| {
        let Some(ArmadaConn::LocalUnix { sock_path, user, wait, .. }) = app.conn.as_deref() else { unreachable!() };
        let mut other = user.clone();
        other.handle = "jo".into();
        app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: sock_path.clone(), user: other, next_id: Arc::default(), wait: *wait }));
        app.term_sync.connected_again();
        app.sync_terminal_for_selected(cx);
    });
    assert_eq!(painted(&window), "");
    host.answer(true, 3, Err("forbidden"));
    answered_all(&window);
    assert_eq!(painted(&window), "");
    window.close();
}

/// Older hosts send ANSI and no sequence numbers. Once a numbered
/// snapshot arrives, stray legacy output must not enter the new run.
#[test]
fn a_refresh_from_an_older_host_keeps_ansi_but_never_mixes_the_streams() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-legacy", &["ana"]);
    let old = || ServerPush::PtyOutput { tree_id: "t".into(), handle: "ana".into(), bytes: b"!".to_vec(), pty_id: None, seq: None };
    show(&window, "ana");
    host.answer(true, 0, Err("snapshot_err"));
    answered_all(&window);
    assert!(ask(&window, |app, _| app.term_sync.refused()));
    push(&window, old());
    assert_eq!(host.attaches(2), 2);
    host.answer(true, 1, Ok(ResponseData::PtyAttached { pty_id: "p1".into(), snapshot: b"\x1b[32mhello".to_vec(), cols: 80, rows: 25, seq: None }));
    answered_all(&window);
    push(&window, old());
    assert_eq!(painted(&window), "hello!");
    ask(&window, |app, cx| {
        app.term_sync.connected_again();
        app.sync_terminal_for_selected(cx);
    });
    host.snapshot(2, "p2", "ready", 1);
    answered_all(&window);
    push(&window, old());
    assert_eq!(painted(&window), "ready");
    push(&window, output("ana", "p2", 3, b"!"));
    host.answer(true, 3, Ok(ResponseData::PtyAttached { pty_id: "p1".into(), snapshot: b"old".to_vec(), cols: 80, rows: 25, seq: None }));
    answered_all(&window);
    assert!(ask(&window, |app, _| app.term_sync.refused() && app.current_agent_ref().unwrap().pty_id.as_deref() == Some("p2")));
    assert_eq!(painted(&window), "ready");
    push(&window, output("ana", "p2", 4, b"?"));
    host.snapshot(4, "p2", "new", 2);
    answered_all(&window);
    assert_eq!(painted(&window), "new!?");
    window.close();
}

/// Permission can change while a window is open. Neither a held frame
/// nor messages queued behind the denial can bring that terminal back.
#[test]
fn a_refresh_denied_by_the_host_revokes_the_open_terminal() {
    let _lint = olo_kit::lint::Lint::new();
    let (window, mut host, _dir) = window("term-denied", &["ana"]);
    hold_redraw(&window);
    show(&window, "ana");
    host.snapshot(0, "p1", "ready", 1);
    assert_eq!(host.resizes(1, WAIT).len(), 1);
    host.answer(false, 0, Ok(ResponseData::Ok));
    push(&window, output("ana", "p1", 2, b"\x1b[?2026h\x1b[2J"));
    assert_eq!(painted(&window), "ready");
    show(&window, "ana");
    host.answer(true, 1, Err("forbidden"));
    answered_all(&window);
    assert_eq!(painted(&window), "", "the last complete frame survived loss of access");
    push(&window, output("ana", "p1", 3, b"hidden\x1b[?2026l"));
    ask(&window, |app, cx| {
        let (tx, rx) = mpsc::channel();
        app.pty_tx = tx;
        let asks = app.resize_asks;
        app.message(Msg::PtyBytes(b"queued".to_vec(), 1), cx);
        app.message(Msg::PtyResized(80, 24), cx);
        assert!(rx.try_recv().is_err());
        assert_eq!(app.resize_asks, asks);
        assert!(!app.shows_terminal("t", "ana", "p1"));
        assert!(!app.term_sync.attached_to("p1"));
        assert_eq!(app.term_sync.attachment(), 2);
        assert!(matches!(app.terminal.read(cx).lock(), crate::terminal_view::Lock::Ended { .. }));
    });
    assert_eq!(painted(&window), "");
    assert_eq!(copy(&window).0, "");
    show(&window, "ana");
    host.snapshot(2, "p1", "allowed again", 4);
    assert_eq!(copy_comes_to(&window, "allowed again"), "allowed again");
    window.close();
}
