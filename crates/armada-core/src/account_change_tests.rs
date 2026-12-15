use super::*;
use crate::db::quota::{Period, Source};

const NOW: i64 = 1_800_000_000_000;
const HOUR: i64 = 3_600_000;
const OWNER: Account<'static> = Account { program: CliKind::Codex, generation: 4, id: "000000000000000a", sign_in: 2 };
const SAM: &str = "000000000000000b";
const ANA: &str = "000000000000000c";

fn roster() -> Vec<Version> {
    [OWNER.id, SAM, ANA].map(|id| Version { id: id.into(), revision: 2, sign_in: 2 }).into()
}

fn clock(now: i64) -> Clock {
    Clock { now, since: now - 60_000 }
}

fn record(db: &Db, id: &str, now: i64, limits: [(f64, Option<i64>); 2]) {
    let samples = [Period::FiveHours, Period::Week].into_iter().zip(limits).map(|(period, (remaining, reset))|
        Sample { period, remaining, reset, bucket: "account".into(), spawn: 0, observed: now, source: Source::Native }
    ).collect();
    Account { id, ..OWNER }.observe(db, clock(now), &["account"], samples, false).unwrap();
}

#[test]
fn the_first_usable_account_resets_at_three_not_two_or_seven() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let db = Db::open(&path).unwrap();
    let mut change = Change::begin(&db, OWNER, vec![], vec![], NOW, Action::Stop).unwrap();
    let required = ["account".into()];
    let three = NOW + 3 * HOUR;
    record(&db, SAM, NOW, [(0., Some(NOW + 2 * HOUR)), (5., Some(NOW + 7 * HOUR))]);
    record(&db, ANA, NOW, [(1., Some(three)), (68., None)]);
    assert_eq!(change.choose(&db, &roster(), &required, clock(NOW)).unwrap(), Step::Wait(Some(three)));
    let deadline = change.deadline(&db, NOW).unwrap();
    drop(db);
    let db = Db::open(&path).unwrap();
    let mut change = Change::adopt(&db, OWNER, &[], &[]).unwrap();
    assert_eq!(change.deadline(&db, NOW + 599_000).unwrap(), deadline);
    assert_eq!(deadline, NOW + 600_000);
    assert_eq!(change.choose(&db, &roster(), &required, clock(three)).unwrap(), Step::Try(ANA.into()));
    record(&db, ANA, three, [(0., None), (68., None)]);
    assert_eq!(change.choose(&db, &roster(), &required, clock(three)).unwrap(), Step::Wait(Some(three + 60_000)));
    assert_eq!(change.choose(&db, &roster(), &required, clock(three + 60_000)).unwrap(), Step::Try(ANA.into()));
    record(&db, ANA, three + 60_000, [(0., None), (68., None)]);
    assert_eq!(change.choose(&db, &roster(), &required, clock(three + 60_000)).unwrap(), Step::Wait(Some(three + 360_000)));
    assert_eq!(change.choose(&db, &roster()[..2], &required, clock(three + 360_000)).unwrap(), Step::Wait(Some(NOW + 7 * HOUR)));
}

#[test]
fn a_change_uses_the_best_floor_then_the_saved_order() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let required = ["account".into()];
    let mut change = Change::begin(&db, OWNER, vec![], vec![], NOW, Action::Stop).unwrap();
    for (id, floor, peak) in [(OWNER.id, 99., 99.), (SAM, 5.01, 97.), (ANA, 5.02, 6.)] {
        record(&db, id, NOW, [(floor, None), (peak, None)]);
    }
    assert_eq!(change.choose(&db, &roster(), &required, clock(NOW)).unwrap(), Step::Try(ANA.into()));
    record(&db, SAM, NOW + 1, [(5.02, None), (70., None)]);
    assert_eq!(change.choose(&db, &roster(), &required, clock(NOW + 1)).unwrap(), Step::Try(SAM.into()));
}

#[test]
fn a_waiting_parent_holds_new_descendants_without_blocking_their_current_work() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let add = |tree: &str, name: &str, parent: Option<&str>, cli| {
        let mut m = olo_armada_proto::AgentManifest::minimal(tree, name, cli, "/studio");
        m.parent_handle = parent.map(str::to_owned);
        db.upsert_agent(&m).unwrap()
    };
    for tree in ["first", "second"] {
        db.upsert_tree(&serde_json::from_value(serde_json::json!({
            "tree_id": tree, "name": tree, "root_cwd": "/studio", "owner_role_handle": "lead"
        })).unwrap()).unwrap();
    }
    let lead = add("first", "lead", None, CliKind::Codex);
    let child = add("first", "api", Some("lead"), CliKind::Claude);
    let other = add("second", "api", Some("lead"), CliKind::Pi);
    let run = Run { tree: "first".into(), agent: lead.agent_id, spawn: 1, session: "old".into(), cwd: "/studio".into() };
    let mut change = Change::begin(&db, OWNER, vec![run], vec![], NOW, Action::Pause).unwrap();
    assert!(db.start_blocked(&child));
    assert!(!db.account_blocked(&child));
    let late = add("first", "test", Some("api"), CliKind::Pi);
    assert!(db.start_blocked(&late));
    assert!(!db.start_blocked(&other));
    let delivered = change.drain_children(&db, NOW, |_, name| match name {
        "api" => Some((10,"p1".into())), "test" => Some((11,"p2".into())), _ => None,
    }).unwrap();
    assert_eq!(delivered.len(), 2);
    assert!(delivered.iter().all(|m| m.tree_id == "first" && m.body == WRAP));
    assert_eq!(change.stop_due(), Some(NOW + 600_000));
    drop(db);
    let db = Db::open(dir.path().join("state")).unwrap();
    let mut change = Change::adopt(&db, OWNER, &[change.members[0].run.clone()], &[]).unwrap();
    assert!(change.drain_children(&db, NOW + 599_999, |_,_| panic!("the deadline moved")).unwrap().is_empty());
    assert_eq!(change.stop_due(), Some(NOW + 600_000));
    assert!(db.account_blocked(&child));
    assert!(db.account_blocked(&late));
    assert!(!db.account_blocked(&other));

    // The parent comes back while its child is under an independent limit.
    let own = Account { program: CliKind::Claude, ..OWNER };
    let api = Run { tree: "first".into(), agent: child.agent_id.clone(), spawn: 10, session: "api".into(), cwd: "/studio".into() };
    Change::begin(&db, own, vec![api], vec![], NOW + 599_000, Action::Stop).unwrap();
    let lead = change.members[0].run.clone();
    let offer = change.offer(&db, NOW + 599_000).unwrap().unwrap();
    assert!(change.confirm(&db, NOW + 599_000, &offer).unwrap());
    change.claim_stop(&db, &lead, NOW + 599_000).unwrap();
    change.exited(&db, &lead).unwrap();
    change.synced(&db, &lead, Some("lead.txt".into())).unwrap();
    change.recovered(&db).unwrap();
    change.update_return(&db, &lead.agent, |r| r.done = true).unwrap();
    assert!(!db.start_blocked(&db.get_agent("first", "lead").unwrap()));
    assert!(db.start_blocked(&child));
    assert!(db.start_blocked(&late));
    assert!(!db.start_blocked(&other));
}

#[test]
fn a_rejection_follows_the_sign_in_and_an_outage_backs_off() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let mut change = Change::begin(&db, OWNER, vec![], vec![], NOW, Action::Stop).unwrap();
    let mut accounts = roster();
    let required = ["account".into()];
    change.mark(&db, &accounts[1], Reason::Rejected, &required, clock(NOW)).unwrap();
    let mut now = NOW;
    for minutes in [5, 15, 30, 60, 60] {
        assert_eq!(change.choose(&db, &accounts, &required, clock(now)).unwrap(), Step::Try(ANA.into()));
        change.mark(&db, &accounts[2], Reason::Outage, &required, clock(now)).unwrap();
        let wake = now + minutes * 60_000;
        assert_eq!(change.choose(&db, &accounts, &required, clock(now)).unwrap(), Step::Wait(Some(wake)));
        now = wake;
    }
    accounts[1].revision += 1;
    assert_eq!(change.choose(&db, &accounts, &required, clock(now)).unwrap(), Step::Try(ANA.into()));
    accounts[1].sign_in += 1;
    assert_eq!(change.choose(&db, &accounts, &required, clock(now)).unwrap(), Step::Try(SAM.into()));
}

#[test]
fn a_change_keeps_the_first_handoff_until_the_new_session_is_verified() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let agent = Run { tree: "site".into(), agent: "kim".into(), spawn: 1, session: "old".into(), cwd: "/studio".into() };
    let mut change = Change::begin(&db, OWNER, vec![agent.clone()], vec![], NOW, Action::Stop).unwrap();
    let versions = roster();
    assert!(change.stage(&db, versions[0].clone(), versions[1].clone()).is_err());
    change.claim_stop(&db, &agent, NOW).unwrap();
    change.exited(&db, &agent).unwrap();
    change.synced(&db, &agent, Some("/studio/kim.txt".into())).unwrap();
    change.stage(&db, versions[0].clone(), versions[1].clone()).unwrap();
    let operation = change.progress().unwrap().switch.as_ref().unwrap().operation.clone();
    let mut next = Change::adopt(&db, OWNER, &[], &[]).unwrap();
    assert_eq!(next.progress().unwrap().switch.as_ref().unwrap().operation, operation);
    let selected = Account { id: SAM, generation: 5, ..OWNER };
    assert!(change.accept_switch(&db, selected).is_err());
    assert!(next.accept_switch(&db, Account { sign_in: 3, ..selected }).is_err());
    next.accept_switch(&db, selected).unwrap();
    assert!(next.finish_rollout(&db).is_err());
    assert!(!next.permits("kim"));
    next.update_return(&db, "kim", |r| { r.prompt = Some("copy".into()); r.attempts = 1; }).unwrap();
    assert!(next.permits("kim"));
    assert!(!next.permits("sue"));
    assert!(next.finish_rollout(&db).is_err());
}

#[test]
fn the_current_sign_in_can_recover_without_switching_to_itself() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let mut change = Change::begin(&db, OWNER, vec![], vec![], NOW, Action::Stop).unwrap();
    let required = ["account".into()];
    let at = NOW + HOUR;
    let accounts = roster();
    record(&db, OWNER.id, NOW, [(0., Some(at)), (55., None)]);
    record(&db, SAM, NOW, [(3., Some(at + HOUR)), (0., None)]);
    assert_eq!(change.choose(&db, &accounts[..2], &required, clock(NOW)).unwrap(), Step::Wait(Some(at)));
    record(&db, OWNER.id, at, [(5.01, None), (31., None)]);
    assert_eq!(change.choose(&db, &accounts[..2], &required, clock(at)).unwrap(), Step::Try(OWNER.id.into()));
    assert!(change.stage(&db, accounts[0].clone(), accounts[0].clone()).is_err());
}

#[test]
fn an_incomplete_or_past_reset_never_spins_or_outruns_a_known_limit() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let mut change = Change::begin(&db, OWNER, vec![], vec![], NOW, Action::Stop).unwrap();
    let required = ["account".into()];
    record(&db, SAM, NOW, [(3., Some(NOW + HOUR)), (0., None)]);
    assert_eq!(change.choose(&db, &roster()[1..2], &required, clock(NOW)).unwrap(), Step::Wait(Some(NOW + HOUR)));
    let at = NOW + HOUR;
    record(&db, ANA, at, [(3., Some(at - 1)), (50., None)]);
    assert_eq!(change.choose(&db, &roster()[2..], &required, clock(at)).unwrap(), Step::Wait(Some(at + 300_000)));
}

#[test]
fn a_second_limit_keeps_the_undelivered_assignment_and_its_copy() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let run = Run { tree:"site".into(), agent:"kim".into(), spawn:1, session:"one".into(), cwd:"/studio".into() };
    let mut first = Change::begin(&db, OWNER, vec![run.clone()], vec![], NOW, Action::Stop).unwrap();
    first.claim_stop(&db, &run, NOW).unwrap();
    first.exited(&db, &run).unwrap();
    first.synced(&db, &run, Some("/studio/one.txt".into())).unwrap();
    let versions = roster();
    first.stage(&db, versions[0].clone(), versions[1].clone()).unwrap();
    let selected = Account { id: SAM, generation: 5, ..OWNER };
    first.accept_switch(&db, selected).unwrap();
    let admission = caller::Admission::new(&db, selected);
    let second = admission.save_limit(&mut None, &BTreeMap::new(), NOW + 1, Action::Pause).unwrap();
    assert_ne!(second.id(), first.id());
    let recovered = Change::adopt(&db, selected, &[], &[]).unwrap();
    assert!(recovered.interrupted().any(|(r, copy)| r == &run && copy == Some("/studio/one.txt")));
    assert!(first.finish_rollout(&db).is_err());
}

#[test]
fn a_damaged_copy_holds_only_its_project_after_the_other_returns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let db = Db::open(&path).unwrap();
    let run = |tree:&str| Run {tree:tree.into(),agent:tree.into(),spawn:if tree=="first" {1} else {2},session:"old".into(),cwd:"/studio".into()};
    let mut change = Change::begin(&db,OWNER,vec![run("first"),run("second")],vec![],NOW,Action::Stop).unwrap();
    for tree in ["first","second"] {
        let target = run(tree);
        change.claim_stop(&db,&target,NOW).unwrap();
        change.exited(&db,&target).unwrap();
        let path = (tree=="second").then(|| "/studio/second.txt".to_owned());
        if path.is_none() { caller::hold(&db,tree,caller::Cause::Project,change.id()).unwrap() }
        change.synced(&db,&target,path).unwrap();
    }
    change.stage(&db,roster()[0].clone(),roster()[1].clone()).unwrap();
    let owner = Account {id:SAM,generation:5,..OWNER};
    change.accept_switch(&db,owner).unwrap();
    assert!(!change.permits("first"));
    change.save_children(&db, vec![Child {
        tree: "first".into(), parent: "first".into(), agent: "build".into(),
        handle: "api".into(), cli: CliKind::Claude, run: Some((4, "p4".into())),
        stopped: Some(NOW), released: false,
    }]).unwrap();
    assert!(!change.ready_to_release(&db).unwrap());
    change.update_return(&db,"second",|r|r.done=true).unwrap();
    change.finish_rollout(&db).unwrap();
    drop(db);
    let db = Db::open(path).unwrap();
    let reserve = |tree:&str,owner| caller::Admission::new(&db,owner).reserve(tree,Start{tree:tree.into(),agent:"other".into(),spawn:9}).unwrap();
    assert!(reserve("second",owner));
    assert!(!reserve("first",owner));
    assert!(!reserve("first",Account{program:CliKind::Claude,..owner}));
}

#[test]
fn a_confirmed_choice_survives_recovery_without_following_a_replaced_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let required = ["account".into()];
    let mut change = Change::begin(&db, OWNER, vec![], vec![], NOW, Action::Stop).unwrap();
    let mut versions = roster();
    let target = versions[2].clone();
    record(&db, SAM, NOW, [(80., None), (90., None)]);
    record(&db, ANA, NOW, [(30., None), (40., None)]);
    change.request_target(&db, target.clone(), "1234567890abcdef".into()).unwrap();
    let mut change = Change::adopt(&db, OWNER, &[], &[]).unwrap();
    versions[2].sign_in += 1;
    assert!(change.choose(&db, &versions, &required, clock(NOW)).is_err());
    assert!(change.choose(&db, &versions[..2], &required, clock(NOW)).is_err());
    assert_eq!(change.choose(&db, &roster(), &required, clock(NOW)).unwrap(), Step::Try(ANA.into()));
    assert!(change.stage(&db, versions[0].clone(), versions[1].clone()).is_err());
    change.stage(&db, versions[0].clone(), target).unwrap();
    assert_eq!(change.progress().unwrap().switch.as_ref().unwrap().operation,"1234567890abcdef");
}
