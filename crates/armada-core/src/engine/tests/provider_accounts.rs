use super::*;
use serde_json::json;

#[test]
#[ignore = "live: operator account list with a private peer and clock"]
fn the_account_list_distinguishes_a_previous_session_and_refuses_agent_access() {
    use crate::db::quota::{Account, Clock, Period, Sample, Source};
    let Some(root) = isolated_pool("provider_accounts::the_account_list_distinguishes_a_previous_session_and_refuses_agent_access", &["directory"]) else { return };
    let cli = CliKind::Codex;
    let (eng, _, _) = managed_engine(&root, cli);
    eng.hold_clock();
    let list_request = |revision: u32| {
        serde_json::from_value::<Request>(json!({"method":"provider_accounts",
        "params":{"revision":revision,"action":"list"}}))
        .expect("operator list request")
    };
    let request = || list_request(1);
    let operator = person("ana");
    assert!(!ask(&eng, &operator, request()).ok);
    eng.ownership.fixture.set(()).unwrap();
    assert!(!ask(&eng, &operator, list_request(2)).ok);
    let mut guest = operator.clone();
    guest.user.as_mut().unwrap().auth_level = AuthLevel::ClaimedHandle { handle: "ana".into(), email: "".into() };
    assert!(!ask(&eng, &guest, request()).ok);
    eng.db.upsert_agent(&AgentManifest::minimal("t", "kim", cli, root.to_string_lossy())).unwrap();
    assert!(!ask(&eng, &agent_caller(&eng, "t", "kim"), request()).ok);
    let now = eng.clock_ms();
    let owner = Account { program: cli, id: "000000000000000b", generation: 4, sign_in: 2 };
    owner
        .observe(
            &eng.db,
            Clock { now, since: now - 60_000 },
            &["codex"],
            vec![Sample { period: Period::Week, remaining: 5.01, source: Source::Rollout, observed: now, bucket: "codex".into(), spawn: 1, reset: Some(now + 10_000) }],
            false,
        )
        .unwrap();
    for (id, remaining) in [("000000000000000c", 0.), ("000000000000000d", 80.)] {
        Account { id, ..owner }
            .observe(
                &eng.db,
                Clock { now, since: now - 60_000 },
                &["codex"],
                vec![Sample { period: Period::Week, remaining, source: Source::Native, observed: now, bucket: "codex".into(), spawn: 0, reset: Some(now + 10_000) }],
                false,
            )
            .unwrap();
    }
    let list = || {
        let reply = ask(&eng, &operator, request());
        assert!(reply.ok, "{:?}", reply.error);
        let data = serde_json::to_value(reply.data).unwrap();
        data["data"]["programs"].as_array().unwrap().iter().find(|p| p["cli"] == "codex").unwrap().clone()
    };
    let row = list();
    assert_eq!(row["generation"], 4);
    assert_eq!(row["accounts"][0]["active"], true);
    let spare = &row["accounts"][1];
    assert_eq!(spare["disabled"], true);
    assert_eq!(spare["reading"], "last_session");
    assert_eq!(spare["windows"][0]["remaining"], 5.01);
    assert_eq!(spare["windows"][0]["observed"], now);
    assert_eq!(spare["windows"][0]["reset"], now + 10_000);
    assert_eq!(spare["windows"][0]["source"], "rollout");
    assert_eq!(row["accounts"][2]["eligibility"], "limited");
    assert_eq!(row["accounts"][3]["eligibility"], "ready");
    eng.turn_clock(10_000);
    assert_eq!(list()["accounts"][1]["reading"], "unavailable");

    use crate::db::handoff::{Change, Run};
    let run = Run { tree: "t".into(), agent: eng.db.get_agent("t", "kim").unwrap().agent_id, spawn: 9, session: "private-conversation".into(), cwd: root.to_string_lossy().into_owned() };
    let change = Change::begin(&eng.db, Account { id: "000000000000000a", ..owner }, vec![run], vec![], eng.clock_ms(), crate::db::quota::Action::Pause).unwrap();
    eng.turn_clock(119_999);
    let before = list();
    assert_eq!(before["phase"], "pausing");
    assert_eq!(before["change_id"], change.id());
    assert_eq!(before["counts"]["missing"], 1);
    assert_eq!(before["actions"], json!([]));
    eng.turn_clock(1);
    let after = list();
    assert_eq!(after["actions"], json!(["stop_now"]));
    assert!(!after.to_string().contains("private-conversation"));
    assert_eq!(list(), after);
}

#[test]
#[ignore = "live: a private pool publishes before the daemon records its reply"]
fn a_published_directory_waits_for_the_exact_switch_receipt() {
    use crate::{
        db::{
            handoff::Change,
            quota::{Account, Action},
        },
        pool::managed::Version,
    };
    let Some(root) = isolated_pool("provider_accounts::a_published_directory_waits_for_the_exact_switch_receipt", &["published"]) else { return };
    let cli = CliKind::Codex;
    let (eng, _, _) = managed_engine(&root, cli);
    eng.ownership.fixture.set(()).unwrap();
    let owner = Account { program: cli, id: "000000000000000a", generation: 4, sign_in: 2 };
    let mut change = Change::begin(&eng.db, owner, vec![], vec![], eng.clock_ms(), Action::Stop).unwrap();
    let from = Version { id: owner.id.into(), sign_in: 2, revision: 2 };
    let to = Version { id: "000000000000000b".into(), sign_in: 2, revision: 3 };
    change.stage(&eng.db, from, to.clone()).unwrap();
    let row = || {
        let request = serde_json::from_value::<Request>(json!({"method":"provider_accounts","params":{"revision":1,"action":"list"}})).unwrap();
        let reply = ask(&eng, &person("ana"), request);
        let data = serde_json::to_value(reply.data).unwrap();
        data["data"]["programs"].as_array().unwrap().iter().find(|p| p["cli"] == "codex").unwrap().clone()
    };
    let before = row();
    assert_eq!(before["phase"], "switching");
    assert_eq!(before["fault"], false);
    assert_eq!(before["generation"], 4);
    assert_eq!(before["next_account"], to.id);
    assert_eq!(before["actions"], json!([]));
    change.accept_switch(&eng.db, Account { id: &to.id, generation: 5, ..owner }).unwrap();
    let after = row();
    assert_eq!(after["phase"], "starting");
    assert_eq!(after["generation"], 5);
    assert_eq!(after["accounts"][1]["active"], true);
}

fn operator_request(eng: &Arc<ArmadaEngine>, params: serde_json::Value) -> RpcReply {
    let request = serde_json::from_value(json!({"method":"provider_accounts", "params":params})).expect("provider command");
    ask(eng, &person("ana"), request)
}

#[test]
#[ignore = "live: an idle change with a private pool, stale preview and repeated confirmation"]
fn approval_cannot_change_a_different_account_or_publish_twice() {
    let Some(root) = isolated_pool("provider_accounts::approval_cannot_change_a_different_account_or_publish_twice", &["switch"]) else { return };
    let cli = CliKind::Claude;
    let (eng, _, _) = managed_engine(&root, cli);
    eng.ownership.fixture.set(()).unwrap();
    let change = |id| operator_request(&eng, json!({"revision":1,"action":"change","cli":"claude","account":id}));
    let confirm = |id: &str, consent| operator_request(&eng, json!({"revision":1,"action":"confirm","cli":"claude","operation":id,"consent":consent}));
    let target = "000000000000000b";
    assert!(!change("000000000000000a").ok);
    let preview = || {
        let reply = change(target);
        assert!(reply.ok, "{:?}", reply.error);
        let body = serde_json::to_value(reply.data).unwrap();
        assert_eq!(body["data"]["generation"], 4);
        assert_eq!(body["data"]["next_account"], target);
        body["data"]["operation"].as_str().unwrap().to_owned()
    };
    let first = preview();
    assert!(!confirm(&first, false).ok);
    let second = preview();
    let wrong = serde_json::from_value(json!({"method":"provider_accounts","params":{
        "revision":1,"action":"confirm","cli":"claude","operation":second,"consent":true}}))
    .unwrap();
    assert!(!ask(&eng, &person("kim"), wrong).ok);
    assert!(!confirm(&first, true).ok);
    assert_eq!(eng.pool.roster(cli).unwrap().generation, 4);
    let accepted = confirm(&second, true);
    assert!(accepted.ok, "{:?}", accepted.error);
    until("publication and receipt", 30, &|| {
        eng.pool.roster(cli).is_ok_and(|r| r.generation == 5 && r.active.as_deref() == Some(target)) && crate::db::handoff::Change::snapshot(&eng.db, cli).is_ok_and(|c| c.is_none())
    });
    assert!(!confirm(&second, true).ok);
    assert_eq!(eng.pool.roster(cli).unwrap().generation, 5);
}
