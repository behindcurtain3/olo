use super::*;
use crate::db::handoff::Decision;
use olo_armada_proto::CliKind;

const OWNER: Account<'static> = Account { program: CliKind::Codex, id: "000000000000000a", generation: 4, sign_in: 2 };
const OLD: u64 = 1 << 60;

fn freeze(paused: &mut Paused<'_>) -> Frozen {
    paused.freeze(paused.transfer().unwrap()).unwrap()
}

fn verified(start: &Start) -> Run {
    Run { tree: start.tree.clone(), agent: start.agent.clone(), spawn: start.spawn, session: "fictional-session".into(), cwd: "/studio".into() }
}

#[test]
fn a_reservation_without_an_endpoint_keeps_its_number_across_adoption() {
    for smaller in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let live = if smaller { vec![verified(&Start { tree: "studio".into(), agent: "sam-id".into(), spawn: OLD })] } else { vec![] };
        let (start, transfer) = {
            let db = Db::open(&path).unwrap();
            let before = Endpoints::new(&dir.path().join("old"), dir.path());
            before.include_spawn(OLD);
            let mut launches = Launches::new(&db, OWNER, &before);
            let ticket = launches.reserve("studio", "kim-id").unwrap().unwrap();
            for run in &live {
                launches.live.insert(run.agent.clone(), run.clone());
            }
            let mut paused = launches.pause(10).unwrap_or_else(|(error, _)| panic!("{error}"));
            (ticket.start, freeze(&mut paused))
        };
        let db = Db::open(&path).unwrap();
        let after = Endpoints::new(&dir.path().join("new"), dir.path());
        for ep in &live {
            after.include_spawn(ep.spawn);
        }
        let (mut paused, tickets) = Paused::adopt(&db, OWNER, &after, Some(&transfer), &live).unwrap();
        assert!(after.next_spawn() > start.spawn, "a successor can reuse the pending number, smaller endpoint present = {smaller}");
        let ticket = &tickets[0];
        assert_eq!(paused.change.decision(&db, 11).unwrap(), Decision::Wait);
        assert!(paused.report(ticket, &Outcome::Reply(ticket.attempt(), Reply::Cancelled)).unwrap());
        assert!(!paused.report(ticket, &Outcome::Reply(ticket.attempt(), Reply::Cancelled)).unwrap());
        assert_eq!(paused.change.decision(&db, 11).unwrap(), if smaller { Decision::Wait } else { Decision::Stop });
    }
}

#[test]
fn a_late_receipt_cannot_follow_a_reused_handle() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut launches = Launches::new(&db, OWNER, &endpoints);
    let old = launches.reserve("studio", "kim-id").unwrap().unwrap();
    assert!(old.claim());
    let mut prior = launches.pause(10).unwrap_or_else(|(error, _)| panic!("{error}"));
    let start = &old.start;
    let (mut current, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&freeze(&mut prior)), &[]).unwrap();
    let ticket = &tickets[0];
    let answer = |ep: &Start, pty| Outcome::Observed(ticket.attempt(), Child { endpoint: ep.clone(), pty, verified: verified(start) });
    assert!(prior.report(&old, &answer(start, start.spawn)).is_err());
    let mut sockets = std::collections::HashMap::from([("kim", start.clone())]);
    for replacement in [Start { agent: "new-kim-id".into(), ..start.clone() }, Start { spawn: start.spawn + 1, ..start.clone() }] {
        sockets.insert("kim", replacement);
        assert!(!current.report(ticket, &answer(&sockets["kim"], start.spawn)).unwrap());
    }
    assert!(!current.report(&old, &answer(start, start.spawn)).unwrap());
    assert!(!current.report(ticket, &answer(start, start.spawn + 1)).unwrap());
    let mut unknown = verified(start);
    unknown.session.clear();
    assert!(!current.report(ticket, &Outcome::Observed(ticket.attempt(), Child { endpoint: start.clone(), pty: start.spawn, verified: unknown })).unwrap());
    assert!(current.report(ticket, &answer(start, start.spawn)).unwrap());
    assert!(Paused::adopt(&db, OWNER, &endpoints, Some(&freeze(&mut current)), &[verified(start)]).is_ok());
}

#[test]
fn a_missing_receipt_leaves_the_start_pending() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut launches = Launches::new(&db, OWNER, &endpoints);
    let ticket = launches.reserve("studio", "kim-id").unwrap().unwrap();
    let mut paused = launches.pause(10).unwrap_or_else(|(error, _)| panic!("{error}"));
    let previous = Start { spawn: ticket.start.spawn - 1, ..ticket.start.clone() };
    assert!(!paused.report(&ticket, &Outcome::Reply(Attempt { start: previous, ..ticket.attempt() }, Reply::Cancelled)).unwrap());
    assert!(!paused.report(&ticket, &Outcome::Reply(ticket.attempt(), Reply::Missing)).unwrap());
    assert!(Paused::adopt(&db, OWNER, &endpoints, None, &[]).is_err());
    let (current, _) = Paused::adopt(&db, OWNER, &endpoints, Some(&freeze(&mut paused)), &[]).unwrap();
    assert_eq!(current.change.decision(&db, 11).unwrap(), Decision::Wait);
}

fn started(ticket: &Ticket) -> Outcome {
    Outcome::Started(ticket.attempt(), child(ticket))
}

fn child(ticket: &Ticket) -> Child {
    Child { endpoint: ticket.start.clone(), pty: ticket.start.spawn, verified: verified(&ticket.start) }
}

fn observed(ticket: &Ticket) -> Outcome {
    Outcome::Observed(ticket.attempt(), child(ticket))
}

#[test]
fn a_failed_pause_closes_both_dispatches_before_the_write() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut launches = Launches::new(&db, OWNER, &endpoints);
    let kim = launches.reserve("studio", "kim").unwrap().unwrap();
    let sam = launches.reserve("studio", "sam").unwrap().unwrap();
    sql.execute_batch("CREATE TABLE account_handoff_v2(program TEXT)").unwrap();
    let (_, mut closed) = launches.pause(10).err().unwrap();
    assert_eq!((kim.claim(), sam.claim()), (false, false));
    sql.execute_batch("DROP TABLE account_handoff_v2").unwrap();
    assert!(closed.reserve("studio", "sue").unwrap().is_none());
    let original = serde_json::to_string(closed.intent.as_ref().unwrap()).unwrap();
    let mut paused = closed.pause(20).unwrap_or_else(|(error, _)| panic!("{error}"));
    assert_eq!(serde_json::to_string(&paused.change).unwrap(), original);
    sql.execute_batch("CREATE TRIGGER refuse BEFORE UPDATE ON account_handoff_v1 BEGIN SELECT RAISE(ABORT, 'fictional failure'); END").unwrap();
    assert!(paused.report(&kim, &Outcome::Reply(kim.attempt(), Reply::Cancelled)).is_err());
    assert_eq!((kim.claim(), sam.claim()), (false, false));
    assert_eq!(paused.launches.admission.reservations().len(), 2);
    assert!(paused.transfer().is_none());
    sql.execute_batch("DROP TRIGGER refuse").unwrap();
    assert!(paused.report(&kim, &Outcome::Reply(kim.attempt(), Reply::Cancelled)).unwrap());
    assert_eq!(paused.change.decision(&db, 21).unwrap(), Decision::Wait);
}

#[test]
fn the_successor_accounts_for_claims_on_both_sides_of_a_pause() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut launches = Launches::new(&db, OWNER, &endpoints);
    let kim = launches.reserve("studio", "kim").unwrap().unwrap();
    let sam = launches.reserve("studio", "sam").unwrap().unwrap();
    let sue = launches.reserve("studio", "sue").unwrap().unwrap();
    assert!(kim.claim() && sam.claim());
    assert!(!kim.claim());
    assert!(!launches.report(&kim, Outcome::Reply(kim.attempt(), Reply::Missing)));
    assert!(launches.report(&kim, started(&kim)));
    assert!(!launches.report(&kim, started(&kim)));
    let mut paused = launches.pause(10).unwrap_or_else(|(error, _)| panic!("{error}"));
    assert!(!sue.claim());
    assert!(!paused.report(&sue, &started(&sue)).unwrap());
    assert!(!paused.manual(&verified(&sue.start)));
    assert!(paused.report(&sue, &Outcome::Reply(sue.attempt(), Reply::Cancelled)).unwrap());
    let live = [verified(&kim.start)];
    let mut transfer = freeze(&mut paused);
    let adopt = |snapshot: Option<&Frozen>, live: &[Run]| Paused::adopt(&db, OWNER, &endpoints, snapshot, live);
    assert!(adopt(None, &live).is_err());
    let pending = std::mem::take(&mut transfer.pending);
    assert!(adopt(Some(&transfer), &live).is_err());
    transfer.pending = pending;
    assert!(adopt(Some(&transfer), &[]).is_err());
    let changed = Account { generation: OWNER.generation + 1, ..OWNER };
    assert!(Paused::adopt(&db, changed, &endpoints, Some(&transfer), &live).is_err());
    let (mut successor, tickets) = adopt(Some(&transfer), &live).unwrap();
    assert!(!sue.claim());
    assert!(tickets.iter().all(|t| !t.claim()));
    assert!(paused.report(&sam, &started(&sam)).is_err());
    assert!(!successor.report(&sam, &started(&sam)).unwrap());
    assert_eq!(successor.change.decision(&db, 120_010).unwrap(), Decision::Offer(2));
    let current = tickets.iter().find(|t| t.start == sam.start).unwrap();
    assert!(successor.report(current, &observed(current)).unwrap());
    let live = [verified(&kim.start), verified(&sam.start)];
    assert!(adopt(Some(&freeze(&mut successor)), &live).is_ok());
}

#[test]
fn adoption_cannot_claim_another_workers_identical_roster() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut launches = Launches::new(&db, OWNER, &endpoints);
    let ticket = launches.reserve("studio", "kim").unwrap().unwrap();
    let mut paused = launches.pause(10).unwrap_or_else(|(error, _)| panic!("{error}"));
    let transfer = freeze(&mut paused);
    let adopt = |snapshot| Paused::adopt(&db, OWNER, &endpoints, Some(snapshot), &[]);
    let (mut current, _) = adopt(&transfer).unwrap();
    assert!(adopt(&transfer).is_err(), "the roster matches but the worker has changed");
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    sql.execute_batch("UPDATE account_handoff_v1 SET record=json_set(record,'$.generation',5)").unwrap();
    let replacement = Account { generation: 5, ..OWNER };
    assert!(Paused::adopt(&db, replacement, &endpoints, Some(&freeze(&mut current)), &[]).is_err());
    assert!(!ticket.claim());
}

fn reject_updates(db: &Db) -> rusqlite::Connection {
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    sql.execute_batch("CREATE TRIGGER refuse BEFORE UPDATE ON account_handoff_v1 BEGIN SELECT RAISE(ABORT, 'fictional failure'); END").unwrap();
    sql
}

#[test]
fn a_draft_cannot_overtake_a_refused_settlement() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sam = starts.reserve("studio", "sam").unwrap().unwrap();
    assert!(sam.claim());
    let mut old = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let draft = old.transfer().unwrap();
    let sql = reject_updates(&db);
    assert!(old.report(&sam, &started(&sam)).is_err());
    sql.execute_batch("DROP TRIGGER refuse").unwrap();
    assert!(old.freeze(draft.clone()).is_none());
    old.retry().unwrap();
    assert!(old.freeze(draft).is_none());
    let frozen = freeze(&mut old);
    let live = [verified(&sam.start)];
    assert!(Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &live).is_ok());
}

#[test]
fn freeze_returns_late_evidence_and_abort_checks_the_original_worker() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sam = starts.reserve("studio", "sam").unwrap().unwrap();
    assert!(sam.claim());
    let mut old = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let frozen = freeze(&mut old);
    let answer = started(&sam);
    assert!(old.report(&sam, &answer).is_err());
    let wrong = Account { generation: 9, ..OWNER };
    assert!(Paused::adopt(&db, wrong, &endpoints, Some(&frozen), &[]).is_err());
    old.abort(frozen).unwrap();
    let frozen = freeze(&mut old);
    let (mut current, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[]).unwrap();
    assert!(old.abort(frozen).is_err());
    assert!(!current.report(&tickets[0], &Outcome::Reply(tickets[0].attempt(), Reply::Missing)).unwrap());
    assert_eq!(current.change.decision(&db, 11).unwrap(), Decision::Wait);
    assert!(!current.report(&tickets[0], &answer).unwrap());
    assert!(current.report(&tickets[0], &observed(&tickets[0])).unwrap());
    assert!(!current.report(&tickets[0], &answer).unwrap());
    let frozen = freeze(&mut current);
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    sql.execute_batch("UPDATE account_handoff_v1 SET record=json_set(record,'$.worker','replacement')").unwrap();
    assert!(Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[verified(&sam.start)]).is_err());
    assert!(current.abort(frozen).is_err());
    assert!(current.transfer().is_none());
}

#[test]
fn a_success_during_a_failed_pause_follows_the_original_write_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sam = starts.reserve("studio", "sam").unwrap().unwrap();
    assert!(sam.claim());
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    sql.execute_batch("CREATE TABLE account_handoff_v2(program TEXT)").unwrap();
    let (_, mut closed) = starts.pause(10).err().unwrap();
    assert!(closed.report(&sam, started(&sam)));
    assert!(!closed.report(&sam, started(&sam)));
    assert!(!closed.report(&sam, Outcome::Reply(sam.attempt(), Reply::Rejected)));
    let original = serde_json::to_string(closed.intent.as_ref().unwrap()).unwrap();
    sql.execute_batch("DROP TABLE account_handoff_v2").unwrap();
    let mut paused = closed.pause(20).unwrap_or_else(|(e, _)| panic!("{e}"));
    assert_eq!(serde_json::to_string(&paused.change).unwrap(), original);
    assert!(paused.transfer().is_none());
    paused.retry().unwrap();
    paused.retry().unwrap();
    assert!(!paused.report(&sam, &started(&sam)).unwrap());
    let frozen = freeze(&mut paused);
    assert!(Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[verified(&sam.start)]).is_ok());
}

#[test]
fn manual_exit_and_another_success_survive_a_failed_write_in_either_order() {
    for exit_first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let kim = starts.reserve("studio", "kim").unwrap().unwrap();
        let sam = starts.reserve("studio", "sam").unwrap().unwrap();
        assert!(kim.claim() && sam.claim());
        let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        let sql = reject_updates(&db);
        assert!(paused.report(&kim, &started(&kim)).is_err());
        let run = verified(&sam.start);
        if exit_first {
            assert!(paused.manual(&run));
            assert!(!paused.report(&sam, &Outcome::Reply(sam.attempt(), Reply::Rejected)).unwrap());
        }
        assert!(paused.report(&sam, &started(&sam)).is_err());
        if !exit_first {
            assert!(paused.manual(&run));
        }
        assert!(!paused.manual(&run));
        assert!(paused.transfer().is_none());
        sql.execute_batch("DROP TRIGGER refuse").unwrap();
        paused.retry().unwrap();
        assert!(paused.change.manually_stopped(&run));
        let frozen = freeze(&mut paused);
        let (current, _) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[verified(&kim.start)]).unwrap();
        assert!(current.change.manually_stopped(&run));
        assert_eq!(current.change.decision(&db, 120_010).unwrap(), Decision::Offer(1));
    }
}

#[test]
fn a_lost_exit_receipt_cannot_hold_the_following_start() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let kim = starts.reserve("studio", "kim").unwrap().unwrap();
    let sam = starts.reserve("studio", "sam").unwrap().unwrap();
    assert!(kim.claim() && sam.claim());
    assert!(starts.report(&kim, started(&kim)));
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let run = verified(&kim.start);
    assert!(paused.manual(&run));
    // Commit the exact exit, losing the reply before the worker advances.
    paused.change.clone().manual_stop(&db, &run).unwrap();
    assert!(paused.report(&sam, &started(&sam)).unwrap());
    let frozen = freeze(&mut paused);
    let (current, _) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[verified(&sam.start)]).unwrap();
    assert!(current.change.manually_stopped(&run));
}

#[test]
fn a_ticket_taken_before_closure_can_still_lose_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sue = starts.reserve("studio", "sue").unwrap().unwrap();
    let claim = sue.take().unwrap();
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    assert!(!claim.finish());
    assert!(!paused.manual(&verified(&sue.start)));
    assert!(!paused.report(&sue, &started(&sue)).unwrap());
    let frozen = freeze(&mut paused);
    let (mut next, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[]).unwrap();
    let ticket = &tickets[0];
    assert!(!next.report(ticket, &started(ticket)).unwrap());
    assert!(!next.manual(&verified(&ticket.start)));
    assert!(next.report(ticket, &Outcome::Reply(ticket.attempt(), Reply::Cancelled)).unwrap());
    assert_eq!(next.change.decision(&db, 11).unwrap(), Decision::Stop);
}

#[test]
fn adoption_cannot_invent_a_winner_for_an_unclaimed_start() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sue = starts.reserve("studio", "sue").unwrap().unwrap();
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let mut frozen = freeze(&mut paused);
    let wrong = Start { agent: "other".into(), ..sue.start.clone() };
    frozen.winners.push(wrong);
    assert!(Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[]).is_err());
    frozen.winners.clear();
    let (mut next, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[]).unwrap();
    let ticket = &tickets[0];
    assert!(!ticket.claim());
    assert!(!next.report(ticket, &started(ticket)).unwrap());
    assert!(!next.manual(&verified(&sue.start)));
    assert!(next.report(ticket, &Outcome::Reply(ticket.attempt(), Reply::Cancelled)).unwrap());
    assert_eq!(next.change.decision(&db, 11).unwrap(), Decision::Stop);
}

#[test]
fn only_a_matching_rejection_or_cancellation_can_clear_a_start() {
    for won in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let sam = starts.reserve("studio", "sam").unwrap().unwrap();
        let claim = sam.take().unwrap();
        let mut paused = if won {
            assert!(claim.finish());
            starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"))
        } else {
            let paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
            assert!(!claim.finish());
            paused
        };
        let reply = if won { Reply::Rejected } else { Reply::Cancelled };
        let mut other = sam.attempt();
        other.worker = Arc::new(Mutex::new(Gate::default()));
        assert!(!paused.report(&sam, &Outcome::Reply(other, reply)).unwrap());
        let mut stale = sam.attempt();
        stale.sign_in += 1;
        assert!(!paused.report(&sam, &Outcome::Reply(stale, reply)).unwrap());
        let mut previous = sam.attempt();
        previous.start.spawn += 1;
        assert!(!paused.report(&sam, &Outcome::Reply(previous, reply)).unwrap());
        let wrong = if won { Reply::Cancelled } else { Reply::Rejected };
        assert!(!paused.report(&sam, &Outcome::Reply(sam.attempt(), wrong)).unwrap());
        let proof = Outcome::Reply(sam.attempt(), reply);
        assert!(paused.report(&sam, &proof).unwrap());
        assert!(!paused.report(&sam, &proof).unwrap());
        assert_eq!(paused.change.decision(&db, 11).unwrap(), Decision::Stop);
    }
}

#[test]
fn a_lost_fork_reply_stays_pending_across_adoption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let (frozen, old) = {
        let db = Db::open(&path).unwrap();
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let sam = starts.reserve("studio", "sam").unwrap().unwrap();
        assert!(sam.claim());
        let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        assert!(!paused.report(&sam, &Outcome::Reply(sam.attempt(), Reply::Missing)).unwrap());
        let late = Outcome::Reply(sam.attempt(), Reply::Rejected);
        assert!(!paused.report(&sam, &late).unwrap());
        (freeze(&mut paused), late)
    };
    let db = Db::open(&path).unwrap();
    let (mut current, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[]).unwrap();
    let ticket = &tickets[0];
    assert!(!current.report(ticket, &old).unwrap());
    assert!(!current.report(ticket, &Outcome::Reply(ticket.attempt(), Reply::Rejected)).unwrap());
    assert_eq!(current.change.decision(&db, 11).unwrap(), Decision::Wait);
    assert!(current.report(ticket, &observed(ticket)).unwrap());
}

#[test]
fn an_exit_survives_two_failed_pause_writes_and_an_unrelated_result() {
    for exit_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let (frozen, kim, sue, sam) = {
            let db = Db::open(&path).unwrap();
            let mut starts = Launches::new(&db, OWNER, &endpoints);
            let kim = starts.reserve("studio", "kim").unwrap().unwrap();
            let sue = starts.reserve("studio", "sue").unwrap().unwrap();
            let sam = starts.reserve("studio", "sam").unwrap().unwrap();
            assert!(kim.claim() && sue.claim() && sam.claim());
            let run = verified(&kim.start);
            let sql = rusqlite::Connection::open(&path).unwrap();
            // Block both attempts until all the evidence has arrived.
            sql.execute_batch("CREATE TABLE account_handoff_v2(program TEXT)").unwrap();
            let (_, mut closed) = starts.pause(10).err().unwrap();
            if exit_first {
                assert!(closed.manual(&run));
                assert!(!closed.report(&kim, Outcome::Reply(kim.attempt(), Reply::Rejected)));
            } else {
                assert!(closed.report(&kim, started(&kim)));
            }
            assert!(closed.report(&sue, started(&sue)));
            let (_, mut closed) = closed.pause(20).err().unwrap();
            if exit_first {
                assert!(closed.report(&kim, started(&kim)));
            } else {
                assert!(closed.manual(&run));
            }
            sql.execute_batch("DROP TABLE account_handoff_v2").unwrap();
            let mut paused = closed.pause(30).unwrap_or_else(|(e, _)| panic!("{e}"));
            assert!(paused.transfer().is_none());
            paused.retry().unwrap();
            (freeze(&mut paused), run, verified(&sue.start), sam.start)
        };
        let db = Db::open(&path).unwrap();
        let (current, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[sue]).unwrap();
        assert!(current.change.manually_stopped(&kim));
        assert_eq!(tickets.len(), 1);
        assert!(tickets[0].start == sam);
        assert_eq!(current.change.decision(&db, 120_010).unwrap(), Decision::Offer(2));
    }
}

#[test]
fn a_successor_needs_its_own_observation_of_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sam = starts.reserve("studio", "sam").unwrap().unwrap();
    assert!(sam.claim());
    let answer = started(&sam);
    let mut wrong = sam.attempt();
    wrong.sign_in += 1;
    assert!(!starts.report(&sam, Outcome::Started(wrong, child(&sam))));
    let mut other = sam.attempt();
    other.start.spawn += 1;
    assert!(!starts.report(&sam, Outcome::Started(other, child(&sam))));
    let mut first = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let (mut next, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&freeze(&mut first)), &[]).unwrap();
    let inherited = &tickets[0];
    assert!(!next.report(inherited, &answer).unwrap(), "old launch reply accepted with the new ticket");
    assert!(!next.report(inherited, &started(inherited)).unwrap());
    let prior = observed(inherited);
    // Ownership changes after verification but before the observer returns.
    let (mut last, tickets) = Paused::adopt(&db, OWNER, &endpoints, Some(&freeze(&mut next)), &[]).unwrap();
    let ticket = &tickets[0];
    assert!(!last.report(ticket, &prior).unwrap());
    let mut other = ticket.attempt();
    other.generation += 1;
    assert!(!last.report(ticket, &Outcome::Observed(other, child(ticket))).unwrap());
    assert_eq!(last.change.decision(&db, 11).unwrap(), Decision::Wait);
    assert!(last.report(ticket, &observed(ticket)).unwrap());
    let live = [verified(&sam.start)];
    assert!(Paused::adopt(&db, OWNER, &endpoints, Some(&freeze(&mut last)), &live).is_ok());
}

#[test]
fn a_lost_settlement_reply_cannot_change_the_accepted_result() {
    for (rejected, next_first) in [(false, false), (false, true), (true, false), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let (frozen, live) = {
            let db = Db::open(&path).unwrap();
            let mut starts = Launches::new(&db, OWNER, &endpoints);
            let sam = starts.reserve("studio", "sam").unwrap().unwrap();
            let kim = starts.reserve("studio", "kim").unwrap().unwrap();
            assert!(kim.claim());
            let reply = if rejected {
                assert!(sam.claim());
                Reply::Rejected
            } else {
                Reply::Cancelled
            };
            let mut writer = Admission::new(&db, OWNER);
            assert!(writer.reserve("studio", sam.start.clone()).unwrap());
            let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
            assert!(!sam.claim());
            let proof = Outcome::Reply(sam.attempt(), reply);
            let sql = reject_updates(&db);
            assert!(paused.report(&sam, &proof).is_err());
            sql.execute_batch("DROP TRIGGER refuse").unwrap();
            // Commit the exact queued write without advancing the waiting caller.
            assert!(writer.settle(&mut paused.change.clone(), &sam.start, None).unwrap());
            assert!(!paused.report(&sam, &Outcome::Reply(sam.attempt(), Reply::Missing)).unwrap());
            assert!(!paused.report(&sam, &started(&sam)).unwrap());
            assert!(paused.transfer().is_none());
            let wrong = Attempt { sign_in: OWNER.sign_in + 1, ..sam.attempt() };
            assert!(!paused.report(&sam, &Outcome::Reply(wrong, reply)).unwrap());
            assert!(paused.transfer().is_none());
            if !next_first {
                assert!(paused.report(&sam, &proof).unwrap(), "lost the queued result, rejected = {rejected}");
            }
            assert!(paused.report(&kim, &started(&kim)).unwrap());
            assert!(!paused.report(&sam, &proof).unwrap());
            assert!(!paused.report(&kim, &started(&kim)).unwrap());
            (freeze(&mut paused), verified(&kim.start))
        };
        let db = Db::open(&path).unwrap();
        let (_, pending) = Paused::adopt(&db, OWNER, &endpoints, Some(&frozen), &[live]).unwrap();
        assert!(pending.is_empty());
    }
}

#[test]
fn a_failed_settlement_wakes_once_without_another_launch() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::atomic::AtomicUsize;

    enum Barrier { LostReply, StillBlocked, Replaced, Delayed, Full }
    for barrier in [Barrier::LostReply, Barrier::StillBlocked, Barrier::Replaced, Barrier::Delayed, Barrier::Full] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let db = Db::open(&path).unwrap();
        let other = Db::open(&path).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let sam = starts.reserve("studio", "sam").unwrap().unwrap();
        let kim = starts.reserve("studio", "kim").unwrap().unwrap();
        assert!(sam.claim() && kim.claim());
        let mut writer = Admission::new(&other, OWNER);
        assert!(writer.reserve("studio", sam.start.clone()).unwrap());
        let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        let (sender, wakes) = std::sync::mpsc::sync_channel(1);
        paused.wake = Some(sender);
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = attempts.clone();
        let blocked = matches!(barrier, Barrier::StillBlocked);
        let two = matches!(barrier, Barrier::Delayed | Barrier::Full);
        db.with_conn(|c| c.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(ctx.action, AuthAction::Update { table_name: "account_handoff_v1", column_name: "record" }) {
                let attempt = count.fetch_add(1, SeqCst);
                if attempt == 0 || blocked || (two && attempt == 2) {
                    return Authorization::Deny;
                }
            }
            Authorization::Allow
        }))).unwrap();

        let rejection = Outcome::Reply(sam.attempt(), Reply::Rejected);
        assert!(paused.report(&sam, &rejection).is_err());
        assert_eq!(attempts.load(SeqCst), 1);
        if two {
            // Sam settles before his wake is handled. The worker may
            // already hold that wake, or it may still occupy the slot.
            let old = matches!(barrier, Barrier::Delayed).then(|| wakes.try_recv().unwrap());
            paused.retry().unwrap();
            let observation = observed(&kim);
            assert!(paused.report(&kim, &observation).is_err());
            assert_eq!(attempts.load(SeqCst), 3);
            paused.on_retry(old.unwrap_or_else(|| wakes.try_recv().unwrap())).unwrap();
            assert_eq!(attempts.load(SeqCst), 3);
            paused.on_retry(wakes.try_recv().expect("Kim needs her own wake")).unwrap();
            assert_eq!(attempts.load(SeqCst), 4);
            assert!(wakes.try_recv().is_err());
            let frozen = freeze(&mut paused);
            let reopened = Db::open(&path).unwrap();
            let (_, pending) = Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &[verified(&kim.start)]).unwrap();
            assert!(pending.is_empty());
            continue;
        }
        let wake = wakes.try_recv().expect("the failed write must wake its worker");
        if blocked {
            assert!(paused.on_retry(wake).is_err());
            assert_eq!(attempts.load(SeqCst), 2);
            assert!(wakes.try_recv().is_err() && paused.transfer().is_none());
            assert!(Change::adopt(&other, OWNER, &[], &[sam.start, kim.start]).is_ok());
            continue;
        }

        // Sam's write reached disk. The sender still owns Kim's observation
        // when the source check sees the newer row.
        assert!(writer.settle(&mut paused.change.clone(), &sam.start, None).unwrap());
        let observation = observed(&kim);
        assert!(paused.report(&kim, &observation).is_err());
        assert_eq!(attempts.load(SeqCst), 1);
        if matches!(barrier, Barrier::Replaced) {
            let pending = std::slice::from_ref(&kim.start);
            Change::adopt(&other, OWNER, &[], pending).unwrap();
            assert!(paused.on_retry(wake).is_err());
            assert!(paused.report(&kim, &observation).is_err());
            assert_eq!(attempts.load(SeqCst), 2);
            assert!(wakes.try_recv().is_err() && paused.transfer().is_none());
            assert!(Change::adopt(&other, OWNER, &[], pending).is_ok());
            continue;
        }
        paused.on_retry(wake).unwrap();
        assert_eq!(attempts.load(SeqCst), 2);
        assert!(paused.report(&kim, &observation).unwrap());
        assert_eq!(attempts.load(SeqCst), 3);
        assert!(wakes.try_recv().is_err());
        let frozen = freeze(&mut paused);
        let reopened = Db::open(&path).unwrap();
        let (_, pending) = Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &[verified(&kim.start)]).unwrap();
        assert!(pending.is_empty());
    }
}

fn registered(start: &Start) -> Registration {
    Registration { endpoint: start.clone(), pty: start.spawn, pty_id: format!("managed-{}", start.spawn), cwd: "/studio".into() }
}

fn launch(recorder: issuance::Recorder<'_>) -> Result<Registration, LaunchFailure> {
    Ok(manager::register(recorder, "valid", |_, _| {}))
}

#[test]
fn a_withdrawn_waiter_cannot_lose_a_reserved_start_or_a_reply() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let withdrawn = starts.issue("studio", "sam", "/studio").unwrap().unwrap();
    let first = withdrawn.start().spawn;
    drop(withdrawn);
    assert!(starts.collect(first));
    assert!(!starts.collect(first));
    let next = starts.issue("studio", "sam", "/studio").unwrap().unwrap();
    let run = verified(next.start());
    let lost = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let last = lost.start().spawn;
    let (send, waiter) = std::sync::mpsc::channel();
    let mut paused = None;
    let answer = next.submit(|slot| {
        drop(waiter);
        paused = Some(starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}")));
        launch(slot)
    });
    assert!(send.send(answer).is_err());
    let mut paused = paused.unwrap();
    assert!(lost.submit(|_| panic!("the pause won")).is_none());
    assert!(paused.collect(last).unwrap());
    assert!(!paused.collect(last).unwrap());
    let slot = &paused.launches.deferred.issued[&run.spawn];
    assert!(slot.inspect(|| (registered(&slot.ticket.start), vec![("fictional-session".into(), "/studio".into())])));
    assert!(paused.collect(run.spawn).unwrap());
    assert!(!paused.collect(run.spawn).unwrap());
    let frozen = freeze(&mut paused);
    let reopened = Db::open(db.path()).unwrap();
    let (_, pending) = Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &[run]).unwrap();
    assert!(pending.is_empty());
}

#[test]
fn only_a_confirmed_refusal_clears_a_collision() {
    use olo_armada_pty::PtyError;
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    for (agent, failure, definite) in [
        ("sam", LaunchFailure::NoFork(PtyError::Running(42)), true),
        ("kim", LaunchFailure::Unknown(PtyError::Running(42)), false),
        ("sue", LaunchFailure::Unknown(PtyError::Io(std::io::Error::from_raw_os_error(libc::EPIPE))), false),
    ] {
        let producer = starts.issue("studio", agent, "/studio").unwrap().unwrap();
        let spawn = producer.start().spawn;
        let Some(Err(WaitFailure::Launcher(error))) = producer.submit(|_| Err(failure)) else { panic!("lost the launcher error") };
        match (agent, error) {
            ("sam", LaunchFailure::NoFork(PtyError::Running(42))) | ("kim", LaunchFailure::Unknown(PtyError::Running(42))) => {}
            ("sue", LaunchFailure::Unknown(PtyError::Io(e))) => assert_eq!(e.raw_os_error(), Some(libc::EPIPE)),
            _ => panic!("changed the launcher error for {agent}"),
        }
        assert_eq!(starts.collect(spawn), definite, "{agent}");
    }
    let reused = starts.issue("studio", "sam", "/studio").unwrap().unwrap();
    let sam = reused.start().spawn;
    let (send, waiter) = std::sync::mpsc::channel();
    let reply = reused.submit(|recorder| {
        let mut other = registered(recorder.start());
        other.pty += 1;
        Ok(other)
    });
    send.send(reply).unwrap();
    assert!(matches!(waiter.try_recv(), Ok(Some(Err(WaitFailure::Uncertain)))), "the waiter received a different run");
    assert!(!starts.collect(sam));
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let frozen = freeze(&mut paused);
    let reopened = Db::open(db.path()).unwrap();
    let (mut next, tickets) = Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &[]).unwrap();
    assert_eq!(tickets.len(), 3);
    for ticket in tickets {
        assert!(!ticket.claim());
        assert!(!next.report(&ticket, &started(&ticket)).unwrap());
        assert!(next.report(&ticket, &observed(&ticket)).unwrap());
    }
}

#[test]
fn an_update_waits_for_the_producer_and_its_uncollected_result() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let live = [verified(kim.start())];
    let expected = registered(kim.start());
    let (send, waiter) = std::sync::mpsc::channel();
    send.send(kim.submit(launch)).unwrap();
    assert!(matches!(waiter.try_recv(), Ok(Some(Ok(child))) if child == expected));
    let slot = &starts.deferred.issued[&live[0].spawn];
    assert!(slot.inspect(|| (expected, vec![("fictional-session".into(), "/studio".into())])));
    assert!(starts.collect(live[0].spawn));
    let sam = starts.issue("studio", "sam", "/studio").unwrap().unwrap();
    let reservation = sam.start().clone();
    let mut writer = Admission::new(&db, OWNER);
    assert!(writer.reserve("studio", reservation.clone()).unwrap());
    let mut paused = None;
    drop(sam.submit(|recorder| {
        let start = recorder.start();
        let mut old = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        assert!(old.transfer().is_none(), "the launcher has not returned");
        assert!(!old.collect(start.spawn).unwrap());
        paused = Some(old);
        Err(LaunchFailure::NoFork(olo_armada_pty::PtyError::Running(42)))
    }));
    let mut old = paused.unwrap();
    assert!(old.transfer().is_none(), "nobody has collected the reply");
    let sql = reject_updates(&db);
    assert!(old.collect(reservation.spawn).is_err());
    assert!(old.transfer().is_none());
    sql.execute_batch("DROP TRIGGER refuse").unwrap();
    // A refusal creates no notice ID. The second writer can commit the
    // exact same row while the first still waits for acknowledgement.
    assert!(writer.settle(&mut old.change.clone(), &reservation, None).unwrap());
    old.retry().unwrap();
    assert!(!old.collect(reservation.spawn).unwrap());
    let frozen = freeze(&mut old);
    let reopened = Db::open(db.path()).unwrap();
    assert!(Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &[]).is_err());
    old.abort(frozen).unwrap();
    let frozen = freeze(&mut old);
    sql.execute_batch("UPDATE account_handoff_v1 SET record=json_set(record,'$.worker','replacement')").unwrap();
    assert!(Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &live).is_err());
    assert!(old.abort(frozen).is_err());
    assert!(old.transfer().is_none());
}

#[cfg(panic = "unwind")]
#[test]
fn an_unwinding_launcher_leaves_its_winner_pending_for_observation() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sam = starts.issue("studio", "sam", "/studio").unwrap().unwrap();
    let reserved = sam.start().clone();
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || sam.submit(|_| panic!("fictional launcher lost its reply"))));
    assert!(unwind.is_err());
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    assert!(paused.transfer().is_none());
    assert!(!paused.collect(reserved.spawn).unwrap());
    let frozen = freeze(&mut paused);
    let reopened = Db::open(db.path()).unwrap();
    let (mut next, tickets) = Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &[]).unwrap();
    assert_eq!(tickets.len(), 1);
    let ticket = &tickets[0];
    assert!(ticket.start == reserved && !ticket.claim());
    assert!(next.report(ticket, &observed(ticket)).unwrap());
}

#[test]
fn registration_can_return_before_the_first_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let sam = starts.issue("studio", "sam", "/studio").unwrap().unwrap();
    let start = sam.start().clone();
    let slot = starts.deferred.issued[&start.spawn].clone();
    let answer = sam.submit(|issued| {
        assert!(!slot.inspect(|| panic!("no terminal yet")));
        launch(issued)
    });
    assert!(matches!(answer, Some(Ok(receipt)) if receipt == registered(&start)), "the waiter cannot send the first prompt");
    assert!(!slot.inspect(|| (registered(&start), vec![])));
    assert!(!starts.collect(start.spawn));
    assert!(starts.issue("studio", "sam", "/studio").unwrap().is_none());
}

#[test]
fn a_registered_terminal_needs_its_own_conversation_before_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let start = kim.start().clone();
    drop(kim.submit(launch));
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    assert!(!paused.collect(start.spawn).unwrap());
    assert_eq!(paused.change.decision(&db, 11).unwrap(), Decision::Wait);
    assert!(paused.transfer().is_none(), "an update would forget which terminal registered");

    let slot = paused.launches.deferred.issued[&start.spawn].clone();
    let terminal = registered(&start);
    let session = ("story".to_string(), "/studio".to_string());
    for (current, records) in [
        (terminal.clone(), vec![]),
        (terminal.clone(), vec![(String::new(), "/studio".into())]),
        (terminal.clone(), vec![("story".into(), "/elsewhere".into())]),
        (terminal.clone(), vec![session.clone(), ("draft".into(), "/studio".into())]),
        (Registration { pty: 0, ..terminal.clone() }, vec![session.clone()]),
    ] {
        assert!(!slot.inspect(|| (current, records)));
    }
    assert!(!paused.report(&slot.ticket, &observed(&slot.ticket)).unwrap());
    assert!(!paused.report(&slot.ticket, &Outcome::Reply(slot.ticket.attempt(), Reply::Missing)).unwrap());
    assert!(slot.inspect(|| (terminal, vec![session])));
    assert!(!slot.read(|| panic!("no event requested another read")));
    assert!(paused.transfer().is_none());
    assert!(paused.collect(start.spawn).unwrap());
    assert!(!paused.collect(start.spawn).unwrap());
    let reopened = Db::open(db.path()).unwrap();
    let run = Run { session: "story".into(), ..verified(&start) };
    let (_, pending) = Paused::adopt(&reopened, OWNER, &endpoints, Some(&freeze(&mut paused)), &[run]).unwrap();
    assert!(pending.is_empty());
}

#[test]
fn a_registered_terminal_cannot_publish_after_ownership_changes() {
    for replace_source in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
        let start = kim.start().clone();
        drop(kim.submit(launch));
        let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        let slot = &paused.launches.deferred.issued[&start.spawn];
        assert!(slot.inspect(|| (registered(&start), vec![("story".into(), "/studio".into())])));
        let pending = std::slice::from_ref(&start);
        let other = Db::open(db.path()).unwrap();
        if replace_source {
            Change::adopt(&other, OWNER, &[], pending).unwrap();
            assert!(paused.collect(start.spawn).is_err());
        } else {
            paused.launches.worker.lock().unwrap().generation += 1;
            assert!(!paused.collect(start.spawn).unwrap());
        }
        assert!(paused.transfer().is_none());
        let reopened = Db::open(db.path()).unwrap();
        Change::adopt(&reopened, OWNER, &[], pending).unwrap();
    }
}

fn registered_start<'a>(db: &'a Db, endpoints: &'a Endpoints) -> (Paused<'a>, Arc<Issued>, Registration) {
    let mut starts = Launches::new(db, OWNER, endpoints);
    let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let terminal = registered(kim.start());
    drop(kim.submit(launch));
    let slot = starts.deferred.issued[&terminal.pty].clone();
    (starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}")), slot, terminal)
}

fn story() -> Vec<(String, String)> {
    vec![("story".into(), "/studio".into())]
}

#[test]
fn replacement_before_collection_preserves_the_pending_start() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let (mut paused, slot, a) = registered_start(&db, &endpoints);
    let b = Registration { pty_id: "terminal-2".into(), ..a.clone() };
    assert!(slot.inspect(|| (a.clone(), story())));
    let stale = slot.evidence().unwrap();
    slot.inspect(|| (b, story()));
    assert!(!paused.report(&slot.ticket, &stale).unwrap());
    assert!(!slot.inspect(|| (a.clone(), story())));
    let settled = paused.collect(a.pty).unwrap();
    let reopened = Db::open(db.path()).unwrap();
    Change::adopt(&reopened, OWNER, &[], &[a.endpoint]).expect("replacement left a stale member in the journal");
    assert!(!settled && paused.transfer().is_none());
}

#[test]
fn replacement_during_inspection_discards_the_late_read() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let (mut paused, slot, a) = registered_start(&db, &endpoints);
    let b = Registration { pty_id: "terminal-2".into(), ..a.clone() };
    slot.inspect(|| {
        slot.inspect(|| (b, story()));
        (a.clone(), story())
    });
    assert!(!slot.inspect(|| (a.clone(), story())));
    let settled = paused.collect(a.pty).unwrap();
    let reopened = Db::open(db.path()).unwrap();
    Change::adopt(&reopened, OWNER, &[], &[a.endpoint]).expect("late read replaced the reservation");
    assert!(!settled && paused.transfer().is_none());
}

#[test]
fn a_miss_invalidates_an_older_read_but_allows_a_fresh_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let (mut paused, slot, a) = registered_start(&db, &endpoints);
    slot.inspect(|| {
        slot.inspect(|| (a.clone(), vec![]));
        (a.clone(), story())
    });
    assert!(!paused.collect(a.pty).unwrap(), "the earlier read outlived the miss");
    assert!(slot.inspect(|| (a.clone(), vec![("fresh".into(), "/studio".into())])));
    assert!(paused.collect(a.pty).unwrap());
    assert!(!paused.collect(a.pty).unwrap());
    let run = Run { session: "fresh".into(), ..verified(&a.endpoint) };
    let reopened = Db::open(db.path()).unwrap();
    Change::adopt(&reopened, OWNER, &[run], &[]).unwrap();
}

#[test]
fn a_replacement_cannot_rewrite_an_accepted_launch() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let (mut paused, slot, a) = registered_start(&db, &endpoints);
    let run = Run { session: "story".into(), ..verified(&a.endpoint) };
    assert!(slot.inspect(|| (a.clone(), story())));
    let stale = slot.evidence().unwrap();
    assert!(slot.inspect(|| (a.clone(), story())));
    assert!(!paused.report(&slot.ticket, &stale).unwrap());
    let sql = reject_updates(&db);
    assert!(paused.collect(a.pty).is_err());
    assert!(!paused.report(&slot.ticket, &stale).unwrap());
    let b = Registration { pty_id: "terminal-2".into(), ..a.clone() };
    slot.event(Event::Replaced);
    assert!(!slot.inspect(|| (b, vec![("other".into(), "/studio".into())])));
    assert!(paused.manual(&run));
    assert!(paused.transfer().is_none());
    // Publish the exact proposed row but give the outer UPDATE no
    // affected row. Reconciliation must recognize the original notice.
    sql.execute_batch("DROP TRIGGER refuse;
        CREATE TABLE written (revision INTEGER PRIMARY KEY);
        CREATE TRIGGER lost BEFORE UPDATE ON account_handoff_v1 WHEN OLD.revision=0 AND NOT EXISTS(SELECT 1 FROM written)
        BEGIN
            INSERT INTO written VALUES(NEW.revision);
            UPDATE account_handoff_v1 SET revision=NEW.revision,record=NEW.record WHERE program=OLD.program;
            SELECT RAISE(IGNORE);
        END;").unwrap();
    paused.retry().unwrap();
    assert!(!paused.collect(a.pty).unwrap());
    assert_eq!(sql.query_row("SELECT revision FROM written", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    let reopened = Db::open(db.path()).unwrap();
    let adopted = Change::adopt(&reopened, OWNER, &[], &[]).unwrap();
    assert!(adopted.manually_stopped(&run));
}

#[test]
fn only_a_file_witnessed_before_exit_can_confirm_the_conversation() {
    for (witnessed, reader_lost) in [(false, false), (true, false), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let (mut paused, slot, a) = registered_start(&db, &endpoints);
        let file = Arc::new(());
        if witnessed {
            slot.event(Event::Changed);
            slot.read(|| Snapshot::Live(a.clone(), Some(file.clone()), vec![]));
        }
        let other = Registration { pty_id: "terminal-2".into(), ..a.clone() };
        assert!(!slot.event(Event::Exited(&other)));
        if reader_lost {
            slot.event(Event::ReaderLost(&a));
        } else {
            assert_eq!(slot.event(Event::Exited(&a)), witnessed);
        }
        slot.read(|| Snapshot::Late(Arc::new(()), story()));
        assert!(!paused.collect(a.pty).unwrap(), "another file at the same name confirmed a launch");
        assert!(paused.transfer().is_none());
        slot.event(Event::Changed);
        slot.read(|| Snapshot::Late(file, story()));
        let settled = paused.collect(a.pty).unwrap();
        let reopened = Db::open(db.path()).unwrap();
        if witnessed && !reader_lost {
            assert!(settled);
            let run = Run { session: "story".into(), ..verified(&a.endpoint) };
            Change::adopt(&reopened, OWNER, &[run], &[]).unwrap();
        } else {
            assert!(!settled);
            let mut pending = Change::adopt(&reopened, OWNER, &[], &[a.endpoint]).unwrap();
            pending.limit(&reopened, crate::db::quota::Action::Stop).unwrap();
            assert_eq!(pending.decision(&reopened, 11).unwrap(), Decision::Stop);
        }
    }
}

#[test]
fn a_burst_during_inspection_needs_only_one_more_read() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let (mut paused, slot, a) = registered_start(&db, &endpoints);
    let mut reads = 0;
    let mut wakes = 0;
    slot.read(|| {
        reads += 1;
        for _ in 0..12 {
            wakes += usize::from(slot.event(Event::Changed));
        }
        Snapshot::Live(a.clone(), None, story())
    });
    assert!(!paused.collect(a.pty).unwrap());
    for _ in 0..12 {
        slot.read(|| {
            reads += 1;
            Snapshot::Live(a.clone(), None, vec![])
        });
    }
    assert_eq!((wakes, reads), (1, 2));
    assert!(!paused.collect(a.pty).unwrap());
}

#[test]
fn a_terminal_lost_during_registration_cannot_confirm_a_start() {
    let mut failures = Vec::new();
    for point in [None, Some(Publication::BeforeSet), Some(Publication::AfterSet)] {
        for loss in ["exit", "replacement", "reader error"] {
            let dir = tempfile::tempdir().unwrap();
            let db = Db::open(dir.path().join("state")).unwrap();
            let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
            let mut starts = Launches::new(&db, OWNER, &endpoints);
            let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
            let a = registered(kim.start());
            let slot = starts.deferred.issued[&a.pty].clone();
            let interrupt = |here| {
                if point == here {
                    slot.event(match loss {
                        "exit" => Event::Exited(&a),
                        "replacement" => Event::Replaced,
                        _ => Event::ReaderLost(&a), // The reader never sends Exited.
                    });
                }
            };
            let reply = kim.submit_at(|recorder| {
                Ok(manager::register(recorder, "valid", |_, _| interrupt(None)))
            }, |at| interrupt(Some(at)));
            let uncertain = matches!(reply, Some(Err(WaitFailure::Uncertain)));
            drop(reply);
            let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
            let b = Registration { pty_id: "terminal-2".into(), ..a.clone() };
            let mut settled = false;
            for terminal in [a.clone(), b] {
                slot.inspect(|| (terminal, story()));
                settled |= paused.collect(a.pty).unwrap();
            }
            let reopened = Db::open(db.path()).unwrap();
            let pending = Change::adopt(&reopened, OWNER, &[], &[a.endpoint]).is_ok();
            if !pending || !uncertain || settled || paused.transfer().is_some() {
                failures.push((point, loss, pending, uncertain, settled));
            }
        }
    }
    assert!(failures.is_empty(), "point, loss, pending, uncertain, settled: {failures:?}");
}

#[test]
fn the_waiter_cannot_receive_a_different_terminal_for_the_same_run() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let a = registered(kim.start());
    let b = Registration { pty_id: "terminal-2".into(), ..a.clone() };
    let slot = starts.deferred.issued[&a.pty].clone();
    let (send, waiter) = std::sync::mpsc::channel();
    send.send(kim.submit(|recorder| {
        manager::register(recorder, "valid", |_, actual| assert!(actual == &a));
        Ok(b.clone())
    })).unwrap();
    let rejected = matches!(waiter.try_recv(), Ok(Some(Err(WaitFailure::Uncertain))));
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    let mut settled = false;
    for _ in 0..2 {
        slot.inspect(|| (b.clone(), story()));
        settled |= paused.collect(a.pty).unwrap();
    }
    let pending = Change::adopt(&Db::open(db.path()).unwrap(), OWNER, &[], &[a.endpoint]).is_ok();
    assert_eq!((rejected, settled, pending, paused.transfer().is_some()), (true, false, true, false));
}

#[test]
fn only_the_published_terminal_can_request_the_first_read() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let retired = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let old = starts.deferred.issued[&retired.start().spawn].clone();
    old.event(Event::Replaced);
    assert!(retired.submit(|_| panic!("replaced before dispatch")).is_none());
    assert!(starts.collect(old.ticket.start.spawn));
    assert!(!starts.collect(old.ticket.start.spawn));

    let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let a = registered(kim.start());
    let other = Registration { pty_id: "terminal-2".into(), ..a.clone() };
    let slot = starts.deferred.issued[&a.pty].clone();
    let reply = kim.submit_at(|recorder| {
        Ok(manager::register(recorder, "valid", |reader, _| {
            old.event(Event::Replaced);
            reader.event(Event::Exited(&other));
            reader.event(Event::ReaderLost(&other));
        }))
    }, |_| {
        for _ in 0..3 {
            assert!(!slot.event(Event::Changed), "asked for a read before publication");
        }
        slot.read(|| panic!("read before publication"));
    });
    assert!(matches!(reply, Some(Ok(terminal)) if terminal == a));
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    assert!(slot.read(|| Snapshot::Live(a.clone(), None, story())));
    slot.read(|| panic!("duplicate initial read"));
    assert!(paused.collect(a.pty).unwrap());
    assert!(!paused.collect(a.pty).unwrap());
    let run = Run { session: "story".into(), ..verified(&a.endpoint) };
    Change::adopt(&Db::open(db.path()).unwrap(), OWNER, &[run], &[]).unwrap();
}

#[test]
fn a_launcher_error_cannot_disown_a_terminal_it_identified() {
    use olo_armada_pty::PtyError;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[derive(Clone, Copy, Debug)]
    enum End {
        NoFork,
        Missing,
        Unwind,
        Receipt,
    }

    let mut failures = Vec::new();
    for (first, end) in [
        ("absent", End::NoFork),
        ("valid", End::NoFork), ("valid", End::Missing),
        ("wrong start", End::NoFork), ("wrong start", End::Missing),
        ("wrong start", End::Unwind), ("wrong start", End::Receipt),
        ("empty ID", End::NoFork), ("empty ID", End::Missing),
        ("empty ID", End::Unwind), ("empty ID", End::Receipt),
        ("wrong directory", End::NoFork), ("wrong directory", End::Receipt),
    ] {
        if matches!(end, End::Unwind) && !cfg!(panic = "unwind") {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
        let slot = starts.deferred.issued[&kim.start().spawn].clone();
        let ticket = &slot.ticket;
        let stale = observed(ticket);
        let reply = catch_unwind(AssertUnwindSafe(|| kim.submit(|recorder| {
            if first != "absent" {
                manager::register(recorder, first, |_, _| {});
            }
            let error = || PtyError::Io(std::io::Error::from_raw_os_error(libc::EPIPE));
            match end {
                End::NoFork => Err(LaunchFailure::NoFork(error())),
                End::Missing => Err(LaunchFailure::Unknown(error())),
                End::Unwind => panic!("lost launch reply"),
                End::Receipt if first == "wrong directory" => Ok(Registration { cwd: "/other".into(), ..registered(&ticket.start) }),
                End::Receipt => Ok(registered(&ticket.start)),
            }
        })));
        let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        if first == "absent" {
            assert!(matches!(reply,
                Ok(Some(Err(WaitFailure::Launcher(LaunchFailure::NoFork(PtyError::Io(e))))))
                    if e.raw_os_error() == Some(libc::EPIPE)));
            assert!(paused.collect(ticket.start.spawn).unwrap());
            assert!(!paused.collect(ticket.start.spawn).unwrap());
            assert!(paused.transfer().is_some());
            Change::adopt(&Db::open(db.path()).unwrap(), OWNER, &[], &[]).unwrap();
            continue;
        }
        let uncertain = match end {
            End::Unwind => reply.is_err(),
            End::Receipt => matches!(reply, Ok(Some(Err(WaitFailure::Uncertain)))),
            _ => matches!(reply,
                Ok(Some(Err(WaitFailure::Launcher(LaunchFailure::Unknown(PtyError::Io(e))))))
                    if e.raw_os_error() == Some(libc::EPIPE)),
        };
        let settled = paused.collect(ticket.start.spawn).unwrap();
        let can_freeze = paused.transfer().is_some();
        let mut accepted = paused.report(ticket, &stale).unwrap();
        for reply in [Reply::Missing, Reply::Rejected, Reply::Cancelled] {
            accepted |= paused.report(ticket, &Outcome::Reply(ticket.attempt(), reply)).unwrap();
        }
        let reopened = Db::open(db.path()).unwrap();
        let pending = Change::adopt(&reopened, OWNER, &[], std::slice::from_ref(&ticket.start)).is_ok();
        if !uncertain || settled || can_freeze || accepted || !pending || paused.transfer().is_some() {
            failures.push((first, end, uncertain, settled, can_freeze, accepted, pending));
        }
    }
    assert!(failures.is_empty(), "identity, end, uncertain, settled, transferable, generic accepted, pending: {failures:?}");
}

#[cfg(panic = "unwind")]
#[test]
fn an_interrupted_registration_cannot_transfer_an_anonymous_winner() {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    for loss in ["none", "exit", "reader", "replacement", "before set"] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
        let a = registered(kim.start());
        let interrupted = catch_unwind(AssertUnwindSafe(|| kim.submit_at(|recorder| {
            let receipt = manager::register(recorder, "valid", |reader, terminal| {
                match loss {
                    "exit" => { reader.event(Event::Exited(terminal)); }
                    "reader" => { reader.event(Event::ReaderLost(terminal)); }
                    "replacement" => { reader.event(Event::Replaced); }
                    _ => {}
                }
            });
            if loss == "before set" {
                return Ok(receipt);
            }
            panic!("lost launch reply")
        }, |point| {
            if point == Publication::BeforeSet {
                panic!("lost publication");
            }
        })));
        assert!(interrupted.is_err());
        let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        assert!(!paused.collect(a.pty).unwrap());
        let reopened = Db::open(db.path()).unwrap();
        Change::adopt(&reopened, OWNER, &[], &[a.endpoint]).unwrap();
        assert!(paused.transfer().is_none(), "update would forget A after {loss}");
    }
}

#[test]
fn a_lost_queued_answer_cannot_identify_a_terminal_after_the_producer_drops() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
    let slot = starts.deferred.issued[&kim.start().spawn].clone();
    let (answer, receiver) = std::sync::mpsc::channel::<Registration>();
    let a = registered(kim.start());
    // The fork queue owns only the answer channel and the synthetic result.
    let late: Box<dyn FnOnce() + Send> = Box::new(move || assert!(answer.send(a).is_err()));
    let reply = kim.submit(|_| {
        drop(receiver);
        Err(LaunchFailure::Unknown(olo_armada_pty::PtyError::Running(42)))
    });
    assert!(matches!(reply, Some(Err(WaitFailure::Launcher(LaunchFailure::Unknown(_))))));
    let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
    assert!(!paused.collect(slot.ticket.start.spawn).unwrap());
    let draft = paused.transfer().expect("unidentified start is transferable");
    late();
    let frozen = paused.freeze(draft).expect("a lost answer blocked transfer");
    let reopened = Db::open(db.path()).unwrap();
    let (mut next, tickets) = Paused::adopt(&reopened, OWNER, &endpoints, Some(&frozen), &[]).unwrap();
    let [ticket] = tickets.as_slice() else { panic!("lost the reservation") };
    assert!(ticket.start == slot.ticket.start && !ticket.claim());
    assert!(next.report(ticket, &observed(ticket)).unwrap());
}

#[test]
fn a_waiter_can_leave_while_the_manager_still_owes_an_identity() {
    use std::sync::mpsc::channel;
    use std::time::Duration;
    let guard = Duration::from_secs(20);
    for unwind in [false, true] {
        if unwind && !cfg!(panic = "unwind") {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let endpoints = Endpoints::new(&dir.path().join("run"), dir.path());
        let mut starts = Launches::new(&db, OWNER, &endpoints);
        let kim = starts.issue("studio", "kim", "/studio").unwrap().unwrap();
        let a = registered(kim.start());
        let slot = starts.deferred.issued[&a.pty].clone();
        let (send, waiter) = channel();
        let (arrived, held) = channel();
        let (release, resume) = channel();
        let (done, finished) = channel();
        let handle = std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| kim.submit(|recorder| {
                arrived.send(()).unwrap();
                resume.recv_timeout(guard).unwrap();
                let terminal = manager::register(recorder, "valid", |_, _| {});
                if unwind {
                    panic!("lost reply after identification");
                }
                Ok(terminal)
            })));
            done.send(match result {
                Ok(reply) => send.send(reply).is_err() && !unwind,
                Err(_) => unwind,
            }).unwrap();
        });
        held.recv_timeout(guard).unwrap();
        drop(waiter);
        let mut paused = starts.pause(10).unwrap_or_else(|(e, _)| panic!("{e}"));
        assert!(!paused.collect(a.pty).unwrap());
        assert!(paused.transfer().is_none());
        release.send(()).unwrap();
        assert!(finished.recv_timeout(guard).unwrap());
        handle.join().unwrap();
        assert!(paused.transfer().is_none());
        slot.inspect(|| (a.clone(), story()));
        assert_eq!(paused.collect(a.pty).unwrap(), !unwind);
        let reopened = Db::open(db.path()).unwrap();
        if unwind {
            assert!(paused.transfer().is_none());
            Change::adopt(&reopened, OWNER, &[], &[a.endpoint]).unwrap();
        } else {
            let live = Run { session: "story".into(), ..verified(&a.endpoint) };
            assert!(!paused.collect(a.pty).unwrap());
            assert!(paused.transfer().is_some());
            Change::adopt(&reopened, OWNER, &[live], &[]).unwrap();
        }
    }
}

#[test]
#[ignore = "live: terminal registration in a private home with a stand-in"]
fn a_registered_terminal_cannot_settle_a_different_run() {
    use olo_armada_pty::{Inherit, PtyManager, PtySpawnConfig, session::TerminalEnd};
    use std::{sync::mpsc, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let endpoints = Endpoints::new(&dir.path().join("sockets"), dir.path());
    let mut starts = Launches::new(&db, OWNER, &endpoints);
    let cwd = dir.path().to_str().unwrap();
    let manager = PtyManager::new();
    let make = || PtySpawnConfig {
        argv: vec!["/bin/sh".into(), "-c".into(), "read answer".into()],
        cwd: dir.path().into(), cols: 80, rows: 24, env: [("HOME".into(), cwd.into())].into(),
        env_strip: vec![], allow_token_pool: false, init: None, supervise: None,
        run: 0, personal: false, inherit: Inherit::Nothing, job: None, gate: None,
    };
    let (tx, _events) = mpsc::channel();
    let wrong = starts.issue("studio", "kim", cwd).unwrap().unwrap();
    let spawn = wrong.start().spawn;
    assert!(manager::launch(wrong, &manager, "kim", &make(), tx.clone(), |_| {}).is_err());
    assert!(starts.collect(spawn));
    assert!(manager.get("studio", "kim").is_none());

    let kim = starts.issue("studio", "kim", cwd).unwrap().unwrap();
    let number = kim.start().spawn;
    let slot = starts.deferred.issued[&number].clone();
    let (ended, rx) = mpsc::channel();
    let session = manager::launch(kim, &manager, "kim", &PtySpawnConfig { run: number, ..make() }, tx, move |reason| {
        let _ = ended.send(reason);
    }).ok().unwrap();
    let receipt = slot.registered().unwrap().1.clone();
    assert_eq!(session.pty_id, receipt.pty_id);
    assert_eq!(number, session.run);
    assert!(!starts.collect(number));
    session.write_input(b"done\n".to_vec()).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(75)).unwrap(), TerminalEnd::Exited);
    assert!(!slot.inspect(|| (receipt, vec![("late".into(), cwd.to_owned())])));
    assert!(!starts.collect(number));
    assert!(starts.admission.contains(&slot.ticket.start));
}

#[test]
fn a_restored_reservation_precedes_the_next_ordinary_endpoint() {
    let dir = crate::engine::tests::short_test_dir("ap");
    let run = dir.join("run");
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&run).unwrap();
    let engine = crate::ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), run).unwrap();
    let endpoints = &engine.endpoints;
    let restored = endpoints.open_numbered(&engine, "studio", "kim", "kim-id", false, Some(OLD)).unwrap();
    assert_eq!(restored.spawn, OLD);
    let next = endpoints.open(&engine, "studio", "sam", "sam-id", false).unwrap();
    assert!(next.spawn > restored.spawn);
    endpoints.retire("studio", "kim");
    endpoints.retire("studio", "sam");
}

#[test]
fn an_update_cannot_pass_a_reserved_or_unconfirmed_start() {
    use account_pool::{Source, Worker};
    let dir = crate::engine::tests::short_test_dir("aw");
    let run = dir.join("run");
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&run).unwrap();
    let engine = crate::ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), run).unwrap();
    assert!(engine.ownership.programs.get().is_none());
    let worker = Worker::start(&engine, Source::from(OWNER)).unwrap();
    let first = worker.reserve("studio", "kim-id", "/studio").unwrap();
    assert!(worker.freeze().is_err());
    let number = first.number();
    drop(first);
    assert!(worker.freeze().unwrap().is_empty());
    assert!(worker.reserve("elsewhere", "sue-id", "/elsewhere").is_err());
    worker.thaw();
    let mut kim = worker.reserve("studio", "kim-id", "/studio").unwrap();
    assert!(kim.number() > number);
    assert!(kim.producer.take().unwrap().submit(launch).unwrap().is_ok());
    drop(kim);
    // A registered terminal has no conversation yet.
    assert!(worker.freeze().is_err());
    assert!(worker.reserve("studio", "kim-id", "/studio").is_err());
}

#[test]
fn losing_ownership_withdraws_a_dispatch_already_issued() {
    use account_pool::{Source, Worker};
    let dir = crate::engine::tests::short_test_dir("ao");
    let run = dir.join("run");
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&run).unwrap();
    let engine = crate::ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), run).unwrap();
    let worker = Worker::start(&engine, Source::from(OWNER)).unwrap();
    let mut kim = worker.reserve("studio", "kim-id", "/studio").unwrap();
    worker.retire();
    assert!(kim.producer.take().unwrap().submit(|_| panic!("started after ownership changed")).is_none());
    drop(kim);
    assert!(worker.freeze().is_err());
    assert!(worker.reserve("elsewhere", "sue-id", "/elsewhere").is_err());
}

#[test]
fn only_the_adopted_terminal_can_finish_its_writer() {
    for paused in [false, true] { adopted_exit(paused); }
}

fn adopted_exit(paused: bool) {
    use account_pool::{Source, Worker};
    use std::{io::{Read, Write}, os::unix::net::UnixStream, time::Duration};

    let dir = crate::engine::tests::short_test_dir("ax");
    let sockets = dir.join("run");
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&sockets).unwrap();
    let engine = crate::ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), sockets).unwrap();
    let (stream, mut host) = UnixStream::pair().unwrap();
    let guard = Duration::from_secs(75);
    stream.set_read_timeout(Some(guard)).unwrap();
    host.set_read_timeout(Some(guard)).unwrap();
    let peer = std::thread::spawn(move || {
        let mut command = [0];
        // Initial save, park the unchanged roster, then finish once.
        for &expected in b"SSF" {
            host.read_exact(&mut command).unwrap();
            assert_eq!(command, [expected]);
            writeln!(host, r#"{{"managed":"ok"}}"#).unwrap();
        }
        assert_eq!(host.read(&mut command).unwrap(), 0);
    });
    let run = verified(&Start { tree: "studio".into(), agent: "kim-id".into(), spawn: OLD });
    let session = crate::pool::managed::Session::for_update_test(stream, &dir.join("run"));
    let change = paused.then(|| Change::begin(&engine.db, OWNER, vec![run.clone()], vec![], 40, crate::db::quota::Action::Pause).unwrap());
    let worker = Worker::resume(&engine, Source::from(OWNER), Some((run, "kim-pty".into(), session, change))).unwrap();
    worker.reported_exit(OLD, "kim-pty", -1);
    worker.reported_exit(OLD - 1, "kim-pty", 0);
    worker.reported_exit(OLD, "other-pty", 0);
    let parked = worker.freeze().unwrap();
    assert_eq!(parked.len(), 1);
    drop(parked);
    worker.thaw();
    // After a forced stop, the next start can arrive before Exited.
    worker.ending(OLD, "kim-pty");
    worker.forwarded("other-pty", 0);
    let wait = worker.saving().unwrap().expect("restart passed a pending exit");
    assert!(worker.freeze().is_err());
    let stop = crate::pool::managed::Cancel::new().unwrap();
    stop.cancel();
    assert!(stop.wait(Some(&wait)).is_err());
    worker.forwarded("kim-pty", 0);
    worker.reported_exit(OLD, "kim-pty", 0);
    let mut done = UnixStream::from(wait.try_clone().unwrap());
    done.set_read_timeout(Some(guard)).unwrap();
    assert_eq!(done.read(&mut [0]).unwrap(), 0);
    assert!(worker.saving().unwrap().is_none());
    if paused {
        assert!(worker.reserve("studio", "sam", "/studio").is_err());
    }
    drop(worker);
    peer.join().unwrap();
}
