//! What the window does with the mail, without a window: a change shown
//! at once (and kept on every book read until the server's done), the
//! agents' names for places, a launch's message to show.

use super::*;

fn demo_book() -> Book {
    // (Wednesday, November 18, 2026, 10:30 UTC.)
    let now = 1_794_997_800;
    Book::new(olo_mail::demo::kept(now), &olo_mail::demo::snoozed(now), now)
}

/// A change made here shows at once: read, starred, archived (out of the
/// inbox, in All Mail), each conversation's sums and counts with it; the
/// same changes put on a book read afresh (what's kept not yet saying
/// so) give the same.
#[test]
fn a_change_shows_at_once() {
    let mut b = demo_book();
    let inboxes = Place::All { of: Gathered::Inboxes };
    assert_eq!(b.unread(&inboxes), 5);
    let review = olo_mail::store::key_of(olo_mail::demo::GMAIL_ID, "review-3@engine.example", "", 0, 0);
    let order = olo_mail::store::key_of(olo_mail::demo::GMAIL_ID, "order-48213@acme-books.example", "", 0, 0);
    let ops = vec![
        Op::Flags { letter: review.clone(), seen: Some(true), flagged: None },
        Op::Flags { letter: order.clone(), seen: None, flagged: Some(true) },
        Op::Move { letter: order.clone(), from: Some("INBOX".into()), to: Some("[Gmail]/All Mail".into()) },
    ];
    apply(&mut b, &ops);
    assert_eq!(b.unread(&inboxes), 3, "the review read, the order archived");
    let t = &b.threads[b.thread(&order).unwrap()];
    assert!(t.flagged && !b.shows(t, &inboxes) && b.shows(t, &Place::All { of: Gathered::Archive }));
    let mut again = demo_book();
    apply(&mut again, &ops);
    assert_eq!(again.list(&inboxes), b.list(&inboxes));
    // A change to what isn't there any more: nothing.
    apply(&mut again, &[Op::Move { letter: "nothing".into(), from: Some("INBOX".into()), to: None }]);
    assert_eq!(again.list(&inboxes), b.list(&inboxes));
}

#[test]
fn places_by_name_and_launches() {
    assert_eq!(place_of("unread"), Some(Place::All { of: Gathered::Unread }));
    assert_eq!(place_of("All Inboxes"), Some(Place::All { of: Gathered::Inboxes }));
    assert_eq!(place_of("ada@example.org/Receipts"), Some(Place::Folder { account: "ada@example.org".into(), folder: "Receipts".into() }));
    assert_eq!(place_of("nowhere"), None);
    assert_eq!(to_show(&["--show".into(), "abc".into()]), Some("abc".into()));
    assert_eq!(to_show(&["--show".into()]), None);
    // The search field's filters are the book's own words.
    let keys: Vec<String> = facets().iter().map(|f| f.key.clone()).collect();
    for k in &keys {
        let q = Query::parse(&format!("{k}:x"));
        assert!(q != Query::parse("x") || k == "in", "{k} is a filter the book reads");
    }
}

/// What the assistant proposes is only words until the person approves
/// it: an answer with a reply and an archive in it, read, changes
/// nothing on the server (no STORE, MOVE, COPY, APPEND or EXPUNGE) and
/// sends nothing; the reply's Approve (`assistant::send_reply`) sends
/// the card's words, once, quoting the message, and marks it answered.
/// On the demo's stand-ins (the only test here that reaches a server).
#[test]
fn nothing_is_done_until_approved() {
    use olo_mail::{demo, store::Store, sync};
    let now = now();
    let d = demo::start(now);
    let dir = crate::test_dir::new("mail-approve-");
    let store = Store::at(dir.path());
    let never = std::sync::atomic::AtomicBool::new(false);
    for a in demo::accounts() {
        sync::sync(&a, &store, &never, &mut |_| {}).unwrap();
    }
    let book = Book::new(store.load(&demo::accounts()), &[], now);
    let (_, index) = assistant::listing(&book);
    let n = |id: &str| {
        let key = olo_mail::store::key_of(demo::GMAIL_ID, id, "", 0, 0);
        let t = &book.threads[book.thread(&key).unwrap()];
        index.iter().position(|k| *k == t.key).unwrap() as u64 + 1
    };
    let answer = serde_json::json!({
        "answer": "I can reply to Charles, and archive the order.",
        "threads": [],
        "propose": [
            {"action": "reply", "thread": n("review-1@engine.example"), "text": "Dear Charles, by Wednesday evening. Ada", "until": "", "folder": ""},
            {"action": "archive", "thread": n("order-48213@acme-books.example"), "text": "", "until": "", "folder": ""}
        ]
    });
    let writes = || d.imap.said().iter().filter(|c| ["UID STORE", "UID MOVE", "UID COPY", "APPEND", "EXPUNGE", "UID EXPUNGE"].iter().any(|w| c.starts_with(w))).count();
    let before = (writes(), d.smtp.sent().len());
    let (_, _, proposals) = assistant::read(&answer, &index, &book, now, false);
    assert_eq!(proposals.len(), 2);
    assert!(proposals.iter().all(|p| p.state == assistant::State::Waiting));
    assert_eq!((writes(), d.smtp.sent().len()), before, "reading what's proposed writes and sends nothing");
    // Approved: the reply sent as the card fixed it (to whom it names,
    // answering what it names, from that message's account).
    let gmail = demo::accounts()[0].clone();
    let assistant::Kind::Reply(r) = &proposals[0].kind else { panic!("a reply") };
    assert_eq!((r.account.as_str(), r.to.iter().map(|p| p.address.as_str()).collect::<Vec<_>>()), (demo::GMAIL_ID, vec!["charles@engine.example"]));
    // (Mail came to it since: the reply still goes to the message the card
    // named, not the newest now.)
    d.imap.put_of(demo::GMAIL, "INBOX", now as u64, "From: Grace Hopper <grace@harbor.example>\r\nTo: ada@example.com\r\nSubject: Re: Design review on Thursday\r\nMessage-ID: <late@harbor.example>\r\nIn-Reply-To: <review-3@engine.example>\r\nReferences: <review-1@engine.example> <review-3@engine.example>\r\n\r\nMay I come too?\r\n", &[]);
    // (Its account no longer set up for mail when it's sent: refused,
    // nothing sent.)
    let refused = assistant::send_reply(&gmail, &store, r, now, false, |_| false);
    assert!(refused.as_ref().is_err_and(|e| e.contains("nothing was sent")), "{refused:?}");
    assert_eq!(d.smtp.sent().len(), before.1, "nothing sent for an account gone");
    let said = assistant::send_reply(&gmail, &store, r, now, false, |a| demo::accounts().iter().any(|b| b.is(&a.id()))).unwrap();
    assert_eq!(said, "Sent to Charles Babbage");
    let sent = d.smtp.sent();
    assert_eq!(sent.len(), before.1 + 1, "sent once");
    let last = sent.last().unwrap();
    assert_eq!(last.to, ["charles@engine.example"]);
    let m = olo_mail::mime::read(last.data.as_bytes());
    assert!(m.text.starts_with("Dear Charles, by Wednesday evening. Ada") && m.text.contains("wrote:\n> Wonderful."), "{}", m.text);
    assert_eq!((m.subject.as_str(), m.in_reply_to.as_str()), ("Re: Design review on Thursday", "review-3@engine.example"));
    assert!(d.imap.said().iter().any(|c| c.starts_with("UID STORE") && c.contains("\\Answered")), "what it answers, marked answered");
}

/// Undo's steps: several as one, taken back in turn.
#[test]
fn steps_together() {
    let a = What::Snooze { snooze: Snooze::default(), on: true };
    let b = What::Flag { account: "a".into(), flag: "\\Seen", on: true, targets: vec![], letters: vec![] };
    assert_eq!(What::batch(vec![a.clone()]), a);
    let both = What::batch(vec![a.clone(), b.clone()]);
    assert_eq!(both.steps(), vec![a, b]);
}

mod selection;

mod replacement;

mod resident;
