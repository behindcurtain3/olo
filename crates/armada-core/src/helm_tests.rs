use super::*;
use olo_armada_proto::{AuthLevel, BoardSection, Principal, UserIdentity};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

#[test]
fn helm_reports_a_decision_once_and_never_visits_the_project() {
    const HANG_GUARD: Duration = Duration::from_secs(75);
    let (engine, _dir) = tests::test_engine();
    let sam = UserIdentity { handle: "sam".into(), display_name: "Sam".into(), email: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
    let open = |principal, people| {
        let (mut client, server) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let eng = engine.clone();
        let serving = std::thread::spawn(move || crate::endpoints::serve_rpc(&eng, server, principal, people));
        writeln!(client, "HELM {}", serde_json::to_string(&sam).unwrap()).unwrap();
        (BufReader::new(client), serving)
    };
    let (mut input, serving) = open(Principal::Operator, true);
    let mut next = || {
        let mut line = String::new();
        input.read_line(&mut line).expect("waiting for a Helm update");
        assert!(!line.contains("secret terminal output"));
        serde_json::from_str::<serde_json::Value>(&line).expect("a Helm frame")
    };
    let first = next();
    assert_eq!(first["projects"][0]["tree"], "t", "the host did not send an initial Helm listing");
    assert_eq!(first["cursor"], 0);
    engine.broadcast(ServerPush::PtyOutput { tree_id: "t".into(), handle: "lead".into(), bytes: b"secret terminal output".to_vec(), pty_id: None, seq: None });
    let request = Request::BoardAdd { tree_id: "t".into(), section: BoardSection::DecisionsForOwner, text: "Release today?".into(), owner: None };
    assert!(engine.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request }).ok);
    let delta = next();
    assert_eq!(delta["epoch"], first["epoch"]);
    assert_eq!(delta["cursor"], 1);
    let asks = delta["projects"][0]["requests"].as_array().unwrap();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0]["text"], "Release today?");
    assert!(engine.people.entries().is_empty());
    drop(input);
    serving.join().unwrap();
    let (mut agent, serving) = open(Principal::Agent { agent_id: "fake".into(), spawn: 1 }, false);
    let mut line = String::new();
    agent.read_line(&mut line).unwrap();
    assert!(!line.contains("projects"));
    drop(agent);
    serving.join().unwrap();
}

#[test]
fn helm_withdraws_a_request_when_a_running_job_resumes() {
    use olo_armada_proto::helm::{Frame, Target};
    const HANG_GUARD: Duration = Duration::from_secs(75);
    let (engine, _dir) = tests::test_engine();
    let job = serde_json::from_value(serde_json::json!({
        "job_id": "review", "tree_id": "t", "name": "Review the build", "command": ["private command"],
        "cwd": "/home/sam", "status": "running", "created_at": 1, "started_at": 2, "asking": true
    }))
    .unwrap();
    engine.db.save_job(&job).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(HANG_GUARD)).unwrap();
    let eng = engine.clone();
    let serving = std::thread::spawn(move || crate::endpoints::serve_rpc(&eng, server, Principal::Operator, true));
    let user = UserIdentity { handle: "ana".into(), display_name: "Ana".into(), email: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
    writeln!(client, "HELM {}", serde_json::to_string(&user).unwrap()).unwrap();
    let mut lines = BufReader::new(client).lines();
    let mut read = || {
        let line = lines.next().unwrap().unwrap();
        assert!(!line.contains("private"));
        let frame: Frame = serde_json::from_str(&line).unwrap();
        let project = &frame.projects[0];
        assert_eq!(project.jobs, 1);
        project.requests.iter().any(|n| matches!(&n.target, Target::Job { id, failed: false } if id == "review"))
    };
    assert!(read());
    let resumed = engine.db.set_job_asking("review", false).unwrap().unwrap();
    let event = engine.db.append_event("t", None, None, EventKind::JobAsking, "Writing again", serde_json::to_value(resumed).unwrap(), None).unwrap();
    engine.broadcast(ServerPush::Event(event));
    assert!(!read(), "the running job no longer needs input");
    drop(lines);
    serving.join().unwrap();
}

#[test]
fn helm_follows_the_readers_marks_without_acknowledging_a_failure() {
    use olo_armada_proto::helm::{Frame, Target};
    const HANG_GUARD: Duration = Duration::from_secs(75);
    let (engine, _dir) = tests::test_engine();
    let event = engine
        .db
        .append_event(
            "t",
            None,
            None,
            EventKind::JobFinished,
            "private log",
            serde_json::json!({
                "job_id":"build", "tree_id":"t", "name":"Package", "command":["private command"],"cwd":"/home/sam",
                "status":"failed","created_at":1,"exit_code":3
            }),
            Some("private log".to_owned()),
        )
        .unwrap();
    let user = |who: &str| UserIdentity { handle: who.to_owned(), display_name: who.to_owned(), email: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
    let watch = |who: &str| {
        let (mut client, server) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let eng = engine.clone();
        std::thread::spawn(move || crate::endpoints::serve_rpc(&eng, server, Principal::Operator, true));
        writeln!(client, "HELM {}", serde_json::to_string(&user(who)).unwrap()).unwrap();
        let mut lines = BufReader::new(client).lines();
        move || {
            let line = lines.next().unwrap().unwrap();
            assert!(!line.contains("private"), "the watch disclosed the log or command");
            let frame: Frame = serde_json::from_str(&line).unwrap();
            frame.projects[0].requests.iter().any(|n| matches!(&n.target,Target::Job{id,failed:true} if id=="build"))
        }
    };
    let mut kim = watch("kim");
    assert!(kim());
    assert!(watch("kim")(), "opening Helm marked a job read");
    let request = Request::ActivityMark { tree_id: "t".into(), seqs: vec![event.seq], seen: Some(true), archived: None };
    let caller = CallerContext { user: Some(user("kim")), ..CallerContext::operator() };
    assert!(engine.handle(RpcEnvelope { id: 1, caller, request }).ok);
    assert!(!kim(), "the other window read the item");
    assert!(watch("ana")(), "someone else's mark hid this job");
}

#[test]
fn job_history_reaches_old_runs_across_an_insertion_without_exposing_the_log() {
    use olo_armada_proto::{AgentManifest, CliKind, JobRecord, helm::HISTORY_PAGE};
    let (engine, dir) = tests::test_engine();
    tests::project(&engine, "other");
    let ask = |tree: &str, caller, before| engine.handle(RpcEnvelope { id: 1, caller, request: Request::JobHistory { tree_id: tree.into(), before } });
    let agent = AgentManifest::minimal("t", "builder", CliKind::Command, dir.to_str().unwrap());
    assert!(tests::ask(&engine, &CallerContext::operator(), Request::AgentUpsert { manifest: agent, start_now: false }).ok);
    let caller = tests::agent_caller(&engine, "t", "builder");
    assert!(!ask("other", caller, None).ok);
    let mut job: JobRecord = serde_json::from_value(serde_json::json!({
        "job_id": "oldest", "tree_id":"t", "name":"Build", "command":["private command"], "cwd":"/private",
        "output_path":"private path", "summary":"private log", "status":"failed", "created_at":1, "exit_code":3
    }))
    .unwrap();
    engine.db.save_job(&job).unwrap();
    for n in 1..290 {
        job.job_id = n.to_string();
        engine.db.save_job(&job).unwrap();
    }
    let mut before = None;
    let mut ids = std::collections::HashSet::new();
    loop {
        let reply = ask("t", CallerContext::operator(), before);
        let Some(ResponseData::JobHistory(page)) = reply.data else { panic!("missing page") };
        assert!(page.runs.len() <= HISTORY_PAGE);
        assert!(!serde_json::to_string(&page).unwrap().contains("private"));
        for run in page.runs {
            assert_eq!(run.code, Some(3));
            if run.id == "oldest" {
                assert!(run.archived);
            }
            assert!(ids.insert(run.id));
        }
        if before.is_none() {
            job.job_id = "new".into();
            engine.db.save_job(&job).unwrap();
            engine.db.archive_jobs(&["oldest".to_string()], Some((7, "@sam"))).unwrap().unwrap();
        }
        before = page.before;
        if before.is_none() {
            break;
        }
    }
    assert!(ids.contains("oldest") && !ids.contains("new"));
    assert_eq!(ids.len(), 290);
}
