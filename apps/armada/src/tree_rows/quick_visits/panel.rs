use super::*;

fn attached() -> (Desktop, u64, u64) {
    let d = show();
    ask(&d.window, |app, _| app.quick.panel.separate_controls = false);
    d.ready();
    let seq = d.snapshot(Some(82));
    let visit = d.visible(seq);
    (d, visit, seq)
}

fn button(d: &Desktop, name: &str) -> Option<Bounds<Pixels>> {
    let name = name.to_owned();
    ask(&d.window, move |_, cx| cx.agent_nodes().iter().find(|n| n.role == "Button" && n.enabled && n.name.as_ref().map(|s| s.as_str()) == Some(name.as_str())).map(|n| n.bounds))
}

fn click(d: &Desktop, name: &str) {
    press(&d.window, name);
}

fn press<V: View>(window: &WindowHandle<V>, name: &str) {
    let name = name.to_owned();
    let at = ask(window, move |_, cx| {
        let nodes = cx.agent_nodes();
        nodes
            .iter()
            .find(|n| n.name.as_ref().map(|s| s.as_str()) == Some(name.as_str()) && n.enabled && n.clickable)
            .unwrap_or_else(|| panic!("missing {name} among {:?}", nodes.iter().filter(|n| n.enabled && n.clickable).map(|n| n.name.as_ref().map(|s| s.as_str())).collect::<Vec<_>>()))
            .bounds
            .center()
    });
    ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).unwrap();
    for down in [true, false] {
        ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, down)).recv_timeout(WAIT).unwrap();
    }
    ask(window, |_, _| ());
}

type Review = crate::quick_answers::panel::Review;

fn review(d: &Desktop) -> WindowHandle<Review> {
    ask(&d.window, |app, _| app.quick.panel.review.clone().unwrap())
}

fn fill(w: &WindowHandle<Review>, text: String, allowed: bool) {
    ask(w, move |view, cx| {
        view.field.update(cx, |f, cx| f.set_text(text, cx));
        cx.invalidate();
    });
    assert_eq!(ask(w, |_, cx| cx.agent_nodes().iter().find(|n| n.name.as_ref().map(|s| s.as_str()) == Some("Review")).unwrap().enabled), allowed);
}

#[test]
fn one_click_answers_only_the_visible_question_above_chat() {
    let _lint = olo_kit::lint::Lint::new();
    let (d, visit, seq) = attached();
    d.draft();
    let grid = d.check_draft();
    let send = button(&d, "Send");
    d.offer(visit, seq, "first");
    assert_eq!(d.check_draft(), grid);
    assert_eq!(button(&d, "Send"), send);
    d.check_requests(&[]);
    assert!(button(&d, "Write…").is_none());
    click(&d, "Later");
    assert!(button(&d, "Monday").is_none());
    click(&d, "Answer…");
    click(&d, "Monday");
    let (a, reply) = d.replies.recv_timeout(WAIT).expect("Monday was sent");
    assert_eq!(a.choice, Choice::Pick { option: [1; 32] });
    assert!(button(&d, "Other").is_none());
    d.finish(reply, Status::Pending);
    d.result(&a, Status::Confirmed);
    d.offer(visit, seq, "second");
    assert!(button(&d, "Monday").is_none());
    click(&d, "Next");
    click(&d, "Other");
    let (b, reply) = d.replies.recv_timeout(WAIT).expect("the printed Other was sent");
    assert_eq!(b.choice, Choice::Pick { option: [2; 32] });
    d.finish(reply, Status::Refused);
    d.check_requests(&[a.number, b.number]);
    assert_eq!(d.check_draft(), grid);
}

#[test]
fn a_written_answer_needs_review_even_when_it_matches_a_printed_choice() {
    let _lint = olo_kit::lint::Lint::new();
    let (d, visit, seq) = attached();
    d.push(Notice::Current {
        visit,
        showing: Showing { view_seq: seq, pty_id: "one".into(), question_id: "week".into() },
        offer: Some(Offer { token: "write".into(), title: "Which day?".into(), write_cells: Some(70), choices: vec![([1; 32], "Monday".into()), ([2; 32], "Other".into())] }),
    });
    click(&d, "Write…");
    let w = review(&d);
    fill(&w, "a".repeat(69) + "👨‍👩‍👧‍👦", false);
    fill(&w, "a".repeat(68) + "👨‍👩‍👧‍👦", true);
    fill(&w, "a".repeat(69) + "e\u{301}", true);
    let accents = "\u{301}".repeat(2047);
    fill(&w, format!("ab{accents}"), true);
    fill(&w, format!("abc{accents}"), false);
    fill(&w, "2".into(), true);
    press(&w, "Review");
    press(&w, "Back");
    fill(&w, "Other".into(), true);
    press(&w, "Review");
    d.check_requests(&[]);
    press(&w, "Send Answer");
    let (a, reply) = d.replies.recv_timeout(WAIT).expect("reviewed answer");
    assert_eq!(a.choice, Choice::Write { line: "Other".into() });
    d.finish(reply, Status::Refused);
    ask(&w, |_, _| ());
    press(&w, "Close");
    press(&w, "Keep Open");
    assert!(ask(&w, |_, cx| cx.agent_nodes().iter().any(|n| n.name.as_ref().map(|s| s.as_str()) == Some("Other") && n.bounds.size.height > px(0.0))));
    // Lint runs without a display. Only this process can read its copy.
    press(&w, "Copy Text");
    let (tx, rx) = mpsc::channel();
    olo_kit::clipboard::paste_item(move |item| {
        let _ = tx.send(item.and_then(|i| i.text()));
    });
    assert_eq!(rx.recv_timeout(WAIT).unwrap().as_deref(), Some("Other"));
    d.check_requests(&[a.number]);
    w.close();
}

#[test]
fn long_choices_never_send_on_the_first_press() {
    let _lint = olo_kit::lint::Lint::new();
    let (d, visit, seq) = attached();
    d.push(Notice::Current {
        visit,
        showing: Showing { view_seq: seq, pty_id: "one".into(), question_id: "week".into() },
        offer: Some(Offer {
            token: "long".into(),
            title: "Which day?".into(),
            write_cells: None,
            choices: vec![([1; 32], "Monday, the first working day after the school holidays have ended".into()), ([2; 32], "Other".into())],
        }),
    });
    click(&d, "Answer…");
    let w = review(&d);
    // The parent can return the handle before the dialog draws its buttons.
    ask(&w, |_, _| ());
    assert!(!ask(&w, |_, cx| cx.agent_nodes().iter().find(|n| n.name.as_ref().map(|s| s.as_str()) == Some("Review")).unwrap().enabled));
    crate::projects::test_host::press_key(&w, "down");
    press(&w, "Review");
    assert!(ask(&w, |_, cx| cx.agent_nodes().iter().any(|n| n.name.as_ref().map(|s| s.as_str()) == Some("Monday, the first working day after the school holidays have ended"))));
    press(&w, "Back");
    press(&w, "Choice 2");
    press(&w, "Review");
    d.check_requests(&[]);
    press(&w, "Send Answer");
    let (a, reply) = d.replies.recv_timeout(WAIT).expect("reviewed choice");
    assert_eq!(a.choice, Choice::Pick { option: [2; 32] });
    d.finish(reply, Status::Confirmed);
    d.check_requests(&[a.number]);
}

#[test]
fn quick_an_earlier_note_cannot_confirm_a_question_on_return() {
    let _lint = olo_kit::lint::Lint::new();
    for leave_ana in [None, Some(Status::Confirmed), Some(Status::Refused), Some(Status::Pending), Some(Status::Uncertain)] {
        let (d, first, seq) = attached();
        d.offer(first, seq, "sam-a");
        // The private fixture sends the older offer without a write limit.
        let (sam, reply) = d.pick_once("sam-a");
        d.finish(reply, Status::Pending);
        let mut submitted = vec![sam.number];
        ask(&d.window, |app, _| {
            let mut second = app.current_agent().unwrap();
            second.handle = "ana".into();
            second.agent_id = "ana".into();
            app.agents.push(second);
        });

        // Keep the presence, question and PTY IDs identical. The second
        // agent must still get a new visit on the same connection.
        let switch = |name: &'static str, expect_note| {
            ask(&d.window, move |app, cx| app.message(Msg::ShowAgent(name.into()), cx));
            let view = d.snapshot(Some(82));
            let visits = d.visits();
            let active: Vec<_> = visits.into_iter().filter_map(|(n, s)| Some((n, s?))).collect();
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].1.view_seq, view);
            ask(&d.window, move |app, cx| {
                assert_eq!(app.agent_in_front(), Some(name));
                assert!(app.terminal.read(cx).is_locked());
                assert_eq!(app.unconfirmed_here(), expect_note);
                assert!(app.quick.status().is_none());
                assert!(app.quick.action(1).is_none());
            });
            (active[0].0, view)
        };
        let (visit, seq) = switch("ana", false);
        let mut ana = None;
        if let Some(value) = leave_ana {
            d.offer(visit, seq, "ana-a");
            click(&d, "Next");
            let (a, reply) = d.pick_once("ana-a");
            d.finish(reply, value);
            submitted.push(a.number);
            ana = Some(a);
        }
        let replaced = matches!(leave_ana, Some(Status::Pending | Status::Uncertain));
        let (back, seq) = switch("sam", !replaced);
        d.result(&sam, Status::Confirmed);
        assert_eq!(d.status(), None);
        d.check_requests(&submitted);
        // Sam's earlier offer cannot reappear by itself. Even a fresh
        // offer for identical words needs another gesture.
        d.offer(back, seq, "sam-b");
        ask(&d.window, |app, _| {
            assert!(app.quick.next().is_some());
            assert!(app.quick.action(1).is_none());
        });
        let (again, seq) = switch("ana", replaced);
        assert!(again > back && back > visit && visit > first);
        if let Some(old) = ana {
            d.result(&old, Status::Confirmed);
        }
        assert_eq!(d.status(), None);
        d.offer(again, seq, "ana-b");
        ask(&d.window, move |app, _| {
            assert_eq!(app.unconfirmed_here(), replaced);
            assert!(app.quick.next().is_some());
            assert!(app.quick.action(1).is_none());
        });
        d.check_requests(&[]);
    }
}
