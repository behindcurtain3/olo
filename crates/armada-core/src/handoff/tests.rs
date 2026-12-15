use super::*;
use serde_json::{Value, json};
use std::io::Write;

const SAM: Account<'static> = Account { program: CliKind::Codex, id: "000000000000000a", generation: 4, sign_in: 2 };
const ANSWER: &str = "Handoff\nWork so far: Painted the garden gate.\nNext steps: Nothing remains.";
const NOW: i64 = 1_800_000_000_000;

fn held(db: &Db, program: CliKind) -> Result<bool> {
    program_held(&db.conn.lock().unwrap(), program)
}

fn run(name: &str, spawn: u64) -> Run {
    Run { tree: format!("project-{name}"), agent: name.into(), spawn, session: format!("fictional-{spawn}"), cwd: "/studio".into() }
}

fn pending(run: &Run) -> Start {
    Start { tree: run.tree.clone(), agent: run.agent.clone(), spawn: run.spawn }
}

fn caller(run: &Run) -> Principal {
    Principal::Agent { agent_id: run.agent.clone(), spawn: run.spawn }
}

fn append(path: &Path, event: Value) {
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", json!({"type":"event_msg","payload":event})).unwrap();
}

fn transcript(dir: &Path, run: &Run) -> std::path::PathBuf {
    let path = dir.join(&run.session);
    let header = json!({"type":"session_meta","payload":{"id":run.session,"cwd":run.cwd,"instructions":ANSWER}});
    std::fs::write(&path, format!("{header}\n")).unwrap();
    append(&path, json!({"type":"task_started","turn_id":"t1"}));
    path
}

fn response(path: &Path, item: Value) {
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", json!({"type":"response_item","payload":item})).unwrap();
}

fn accepted(path: &Path, text: &str) {
    response(path, json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]}));
    append(path, json!({"type":"item_completed","turn_id":"t1","thread_id":path.file_name().unwrap().to_str().unwrap(),
        "item":{"type":"UserMessage","content":[{"type":"text","text":text}]}}));
}

fn assistant_response(path: &Path, id: Option<&str>, text: &str, phase: Option<Value>) {
    let mut item = json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]});
    if let Some(id) = id {
        item["id"] = json!(id);
    }
    if let Some(phase) = phase {
        item["phase"] = phase;
    }
    response(path, item);
}

fn assistant(path: &Path, turn: &str, id: &str, text: &str, phase: Option<Value>) {
    let mut item = json!({"type":"AgentMessage","id":id,"content":[{"type":"Text","text":text}]});
    if let Some(phase) = phase {
        item["phase"] = phase;
    }
    append(path, json!({"type":"item_completed","turn_id":turn,"thread_id":path.file_name().unwrap().to_str().unwrap(),
        "item":item, "started_at_ms":NOW, "completed_at_ms":NOW+1}));
}

fn end(path: &Path, text: &str) {
    assistant(path, "t1", "msg_3_0", text, None);
    complete(path, text);
}

fn complete(path: &Path, text: &str) {
    append(path, json!({"type":"task_complete","turn_id":"t1","last_agent_message":text}));
}

#[test]
fn a_follow_up_needs_its_own_answer_even_if_the_transcript_arrives_late() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let sam = run("sam", 1);
    let path = transcript(dir.path(), &sam);
    let mut change = Change::begin(&db, SAM, vec![sam.clone()], vec![], NOW, Action::Pause).unwrap();
    let request = change.request(&db, &sam, &path, Some("t1")).unwrap().unwrap();
    assert_eq!(request.text.lines().last(), Some("Please write a handoff in this conversation, run `oa ack-drain`, and pause work."));
    assert!(!change.ack(&db, &caller(&run("sam", 9)), &request.id).unwrap());
    assert!(change.ack(&db, &caller(&sam), &request.id).unwrap());
    assert!(!change.ack(&db, &caller(&sam), &request.id).unwrap());
    // The watcher saw the turn end before the file notification arrived.
    change.observe(&db, &sam, &path).unwrap();
    assert_eq!(change.decision(&db, NOW + 120_000).unwrap(), Decision::Offer(1));
    accepted(&path, "Finish counting first.");
    response(&path, json!({"type":"function_call_output","output":"a".repeat(1_200_000)}));
    assert!(change.observe(&db, &sam, &path).unwrap());
    accepted(&path, &request.text);
    assistant_response(&path, None, ANSWER, Some(json!("final_answer")));
    assistant(&path, "t1", "msg_3_0", ANSWER, None);
    change.observe(&db, &sam, &path).unwrap();
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Wait);
    complete(&path, ANSWER);
    change.observe(&db, &sam, &path).unwrap();
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Stop);
}

#[test]
fn quotes_old_answers_and_other_turns_cannot_finish_a_handoff() {
    for case in ["quoted", "tool", "progress", "stale", "unaccepted", "later", "replaced", "wrong session", "no ack"] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let sam = run("sam", 1);
        let path = transcript(dir.path(), &sam);
        if case == "stale" {
            end(&path, ANSWER);
        }
        let mut change = Change::begin(&db, SAM, vec![sam.clone()], vec![], NOW, Action::Pause).unwrap();
        let request = change.request(&db, &sam, &path, None).unwrap().unwrap();
        if case != "no ack" {
            change.ack(&db, &caller(&sam), &request.id).unwrap();
        }
        if case == "replaced" {
            let other = dir.path().join("copy");
            std::fs::copy(&path, &other).unwrap();
            std::fs::rename(other, &path).unwrap();
        }
        if case == "wrong session" {
            let other = transcript(dir.path(), &run("kim", 4));
            std::fs::copy(other, &path).unwrap();
        }
        append(&path, json!({"type":"task_started","turn_id":"t1"}));
        if case != "unaccepted" {
            accepted(&path, &request.text);
        }
        match case {
            "stale" => (),
            "tool" => {
                response(&path, json!({"type":"function_call_output","output":ANSWER}));
                complete(&path, ANSWER);
            }
            "progress" => end(&path, "I am still painting."),
            "quoted" => end(&path, &format!("> {ANSWER}")),
            "later" => {
                end(&path, "Paused.");
                append(&path, json!({"type":"task_started","turn_id":"t2"}));
                append(&path, json!({"type":"task_complete","turn_id":"t2","last_agent_message":ANSWER}));
            }
            _ => end(&path, ANSWER),
        }
        change.observe(&db, &sam, &path).unwrap();
        assert_eq!(change.decision(&db, NOW + 600_000).unwrap(), Decision::Offer(1), "{case}");
        change.limit(&db, Action::Stop).unwrap();
        assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Stop, "{case}");
    }
}

#[test]
fn an_update_keeps_pending_starts_and_never_repeats_an_uncertain_write() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let db = Db::open(&state).unwrap();
    let sam = run("sam", 1);
    let kim = run("kim", 2);
    let path = transcript(dir.path(), &sam);
    assert!(!held(&db, CliKind::Codex).unwrap());
    assert!(!db.conn.lock().unwrap().prepare("SELECT 1 FROM sqlite_schema WHERE name = 'account_handoff_v1'").unwrap().exists([]).unwrap());
    let mut old = Change::begin(&db, SAM, vec![sam.clone()], vec![pending(&kim)], NOW, Action::Pause).unwrap();
    assert!(held(&db, CliKind::Codex).unwrap());
    assert!(!held(&db, CliKind::Claude).unwrap());
    let request = old.request(&db, &sam, &path, Some("t1")).unwrap().unwrap();
    old.unwritten(&db, &sam, &request).unwrap();
    let second = old.request(&db, &sam, &path, Some("t1")).unwrap().unwrap();
    assert_eq!(request.id, second.id);
    assert!(!old.unwritten(&db, &sam, &request).unwrap());
    drop(db);
    let db = Db::open(&state).unwrap();
    assert!(Change::adopt(&db, Account { generation: 5, ..SAM }, std::slice::from_ref(&sam), &[pending(&kim)]).is_err());
    assert!(Change::adopt(&db, SAM, &[run("sam", 5)], &[pending(&kim)]).is_err());
    assert!(Change::adopt(&db, Account { sign_in: 3, ..SAM }, std::slice::from_ref(&sam), &[pending(&kim)]).is_err());
    let mut change = Change::adopt(&db, SAM, std::slice::from_ref(&sam), &[pending(&kim)]).unwrap();
    assert_eq!(old.revision, change.revision);
    assert!(old.decision(&db, NOW).is_err());
    assert!(old.limit(&db, Action::Stop).is_err());
    assert!(change.request(&db, &sam, &path, Some("t1")).unwrap().is_none());
    accepted(&path, &second.text);
    end(&path, ANSWER);
    change.observe(&db, &sam, &path).unwrap();
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Wait);
    change.ack(&db, &caller(&sam), &second.id).unwrap();
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Wait);
    assert!(!change.settle(&db, &pending(&run("pat", 4)), Some(run("pat", 4))).unwrap());
    assert!(change.settle(&db, &pending(&kim), Some(kim.clone())).unwrap());
    assert_eq!(change.decision(&db, NOW + 120_000).unwrap(), Decision::Offer(1));
    change.manual_stop(&db, &kim).unwrap();
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Stop);
    drop(db);
    let db = Db::open(&state).unwrap();
    let change = Change::adopt(&db, SAM, &[sam], &[]).unwrap();
    assert!(change.manually_stopped(&kim));
    assert!(held(&db, CliKind::Codex).unwrap());
}

#[test]
fn a_replacement_run_cannot_inherit_a_start_or_a_pause() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let kim = run("kim", 2);
    let other = run("kim", 3);
    let mut change = Change::begin(&db, SAM, vec![], vec![pending(&kim)], NOW, Action::Pause).unwrap();
    assert!(!change.settle(&db, &pending(&kim), Some(other)).unwrap());
    assert!(change.settle(&db, &pending(&kim), Some(kim.clone())).unwrap());
    assert!(Change::adopt(&db, SAM, &[kim.clone(), run("pat", 4)], &[]).is_err());
    let path = transcript(dir.path(), &kim);
    let request = change.request(&db, &kim, &path, Some("t1")).unwrap().unwrap();
    accepted(&path, &request.text);
    end(&path, ANSWER);
    change.observe(&db, &kim, &path).unwrap();
    assert!(!change.unwritten(&db, &kim, &request).unwrap());
    assert!(!change.ack(&db, &Principal::Operator, &request.id).unwrap());
    assert!(!change.ack(&db, &caller(&kim), "other notice").unwrap());
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Wait);
}

#[test]
fn an_unknown_journal_cannot_reopen_admission_or_be_overwritten() {
    for case in ["malformed", "new column", "new table"] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let mut old = Change::begin(&db, SAM, vec![run("sam", 1)], vec![], NOW, Action::Pause).unwrap();
        let sql = match case {
            "malformed" => "UPDATE account_handoff_v1 SET record = '{'",
            "new column" => "UPDATE account_handoff_v1 SET record = json_set(record, '$.new_key', 1)",
            _ => "ALTER TABLE account_handoff_v1 RENAME TO account_handoff_v2",
        };
        db.conn.lock().unwrap().execute_batch(sql).unwrap();
        assert!(held(&db, SAM.program).unwrap(), "{case}");
        assert!(Change::adopt(&db, SAM, &[run("sam", 1)], &[]).is_err(), "{case}");
        assert!(old.limit(&db, Action::Stop).is_err(), "{case}");
        assert!(held(&db, SAM.program).unwrap());
    }
}

#[test]
fn a_pending_answer_cannot_overwrite_a_changed_source_at_the_same_revision() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let sam = run("sam", 1);
    let path = transcript(dir.path(), &sam);
    let mut first = Change::begin(&db, SAM, vec![sam.clone()], vec![], NOW, Action::Pause).unwrap();
    let request = first.request(&db, &sam, &path, Some("t1")).unwrap().unwrap();
    let mut old = caller::Admission::new(&db, SAM).adopt(std::slice::from_ref(&sam)).unwrap();
    // The source changed after the worker read the roster. Even the
    // change ID and revision match. Only the sign-in has changed.
    db.conn.lock().unwrap().execute_batch("UPDATE account_handoff_v1 SET record=json_set(record,'$.sign_in',3)").unwrap();
    assert!(old.ack(&db, &caller(&sam), &request.id).is_err());
    let successor = caller::Admission::new(&db, Account { sign_in: 3, ..SAM }).adopt(&[sam]).unwrap();
    assert_eq!(successor.decision(&db, NOW).unwrap(), Decision::Wait);
}

#[test]
fn parent_and_project_holds_survive_a_program_change() {
    use caller::{Admission, Cause, hold};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let sam = run("sam", 1);
    let kim = run("kim", 2);
    {
        let db = Db::open(&state).unwrap();
        let mut program = Admission::new(&db, SAM);
        assert!(program.reserve(&kim.tree, pending(&kim)).unwrap());
        let mut change = program.pause(vec![sam.clone()], NOW, Action::Pause).unwrap();
        hold(&db, &sam.tree, Cause::Project, "repair").unwrap();
        hold(&db, &kim.tree, Cause::Parent(&kim.agent), "lead").unwrap();
        assert!(!program.reserve("project-pat", pending(&run("pat", 4))).unwrap());
        assert!(program.settle(&mut change, &pending(&kim), Some(kim.clone())).unwrap());
        change.manual_stop(&db, &sam).unwrap();
        change.limit(&db, Action::Stop).unwrap();
    }
    let db = Db::open(&state).unwrap();
    let mut other = Admission::new(&db, Account { program: CliKind::Claude, ..SAM });
    let pat = Run { tree: sam.tree.clone(), ..run("pat", 4) };
    assert!(!other.reserve(&sam.tree, pending(&pat)).unwrap());
    assert!(!other.reserve(&kim.tree, pending(&kim)).unwrap());
    let sue = Run { tree: kim.tree.clone(), ..run("sue", 5) };
    assert!(other.reserve(&kim.tree, pending(&sue)).unwrap());
}

fn late_answer(case: &str) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let sam = run("sam", 1);
    let path = transcript(dir.path(), &sam);
    let mut change = Change::begin(&db, SAM, vec![sam.clone()], vec![], NOW, Action::Pause).unwrap();
    let request = change.request(&db, &sam, &path, Some("t1")).unwrap().unwrap();
    if case == "earlier" {
        assistant(&path, "t1", "msg_3_0", ANSWER, None);
    }
    accepted(&path, &request.text);
    change.ack(&db, &caller(&sam), &request.id).unwrap();
    match case {
        "earlier" => (),
        "commentary" => assistant(&path, "t1", "msg_3_0", ANSWER, Some(json!("commentary"))),
        "commentary role" => {
            assistant_response(&path, None, ANSWER, Some(json!("commentary")));
            assistant(&path, "t1", "msg_3_0", ANSWER, None);
        }
        "other turn" => assistant(&path, "t2", "msg_4_0", ANSWER, None),
        "different" => assistant(&path, "t1", "msg_3_0", "Still counting.", None),
        "steered" => {
            assistant(&path, "t1", "msg_3_0", ANSWER, Some(json!("final_answer")));
            accepted(&path, "Wait for my review.");
        }
        _ => unreachable!(),
    }
    complete(&path, ANSWER);
    change.observe(&db, &sam, &path).unwrap();
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Wait, "{case}");
    change.limit(&db, Action::Stop).unwrap();
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Stop);
}

#[test]
fn an_earlier_message_cannot_answer_a_later_notice() {
    late_answer("earlier");
    late_answer("steered");
}

#[test]
fn commentary_is_not_a_final_handoff() {
    for case in ["commentary", "commentary role", "other turn", "different"] {
        late_answer(case);
    }
}

#[test]
fn a_progress_phase_belongs_to_its_own_message() {
    let (first, rest) = ANSWER.split_at("Handoff".len());
    let split = json!([{"type":"output_text","text":first},{"type":"output_text","text":rest}]);
    for (item_phase, response_phase, extra, expected) in [
        (Some(json!("final_answer")), Some(json!("final_answer")), None, Decision::Stop),
        (None, Some(json!("final_answer")), None, Decision::Stop),
        (None, None, None, Decision::Stop),
        (Some(Value::Null), Some(Value::Null), None, Decision::Stop),
        (None, Some(json!("commentary")), None, Decision::Wait),
        (None, None, Some(json!({"id":"msg_3_0","content":split})), Decision::Wait),
        (None, None, Some(json!({"id":"msg_2_0","content":split})), Decision::Stop),
        (None, None, Some(json!({"content":[]})), Decision::Wait),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let sam = run("sam", 1);
        let path = transcript(dir.path(), &sam);
        let mut change = Change::begin(&db, SAM, vec![sam.clone()], vec![], NOW, Action::Pause).unwrap();
        let request = change.request(&db, &sam, &path, Some("t1")).unwrap().unwrap();
        accepted(&path, &request.text);
        change.ack(&db, &caller(&sam), &request.id).unwrap();
        // Codex 0.177.4 writes each completed item before its response.
        let paired = item_phase.as_ref().is_some_and(Value::is_string);
        assistant(&path, "t1", "msg_2_0", "Still counting.", paired.then(|| json!("commentary")));
        assistant_response(&path, paired.then_some("msg_2_0"), "Still counting.", Some(json!("commentary")));
        if paired {
            response(&path, json!({"type":"function_call_output","output":"Four cards."}));
        }
        change.observe(&db, &sam, &path).unwrap();
        assistant(&path, "t1", "msg_3_0", ANSWER, item_phase);
        change.observe(&db, &sam, &path).unwrap();
        if let Some(mut message) = extra {
            message["type"] = json!("message");
            message["role"] = json!("assistant");
            message["phase"] = json!("commentary");
            response(&path, message);
        } else {
            assistant_response(&path, paired.then_some("msg_3_0"), ANSWER, response_phase);
        }
        complete(&path, ANSWER);
        change.observe(&db, &sam, &path).unwrap();
        assert_eq!(change.decision(&db, NOW).unwrap(), expected);
    }
}

#[test]
fn a_failed_launch_after_update_settles_only_the_reserved_spawn() {
    use caller::Admission;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let kim = run("kim", 7);
    let source = {
        let db = Db::open(&state).unwrap();
        let mut program = Admission::new(&db, SAM);
        assert!(program.reserve(&kim.tree, pending(&kim)).unwrap());
        program.pause(vec![], NOW, Action::Pause).unwrap()
    };
    let db = Db::open(&state).unwrap();
    let (mut program, mut change) = Admission::recover(&db, SAM, source, vec![pending(&kim)], &[]).unwrap();
    assert!(!program.settle(&mut change, &pending(&run("kim", 6)), None).unwrap());
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Wait);
    assert!(program.settle(&mut change, &pending(&kim), None).unwrap());
    assert!(!program.settle(&mut change, &pending(&kim), None).unwrap());
    let current = program.adopt(&[]).unwrap();
    assert_eq!(current.decision(&db, NOW).unwrap(), Decision::Stop);
    assert!(!program.reserve(&kim.tree, pending(&kim)).unwrap());
}

#[test]
fn releasing_either_hold_preserves_the_other() {
    use caller::{Admission, Cause, hold, release};
    for project_first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let kim = run("kim", 7);
        let mut program = Admission::new(&db, SAM);
        let project = (Cause::Project, "repair");
        let parent = (Cause::Parent(&kim.agent), "parent");
        let [first, last] = if project_first { [project, parent] } else { [parent, project] };
        hold(&db, &kim.tree, first.0, first.1).unwrap();
        hold(&db, &kim.tree, last.0, last.1).unwrap();
        release(&db, &kim.tree, first.0, first.1).unwrap();
        assert!(!program.reserve(&kim.tree, pending(&kim)).unwrap());
        release(&db, &kim.tree, last.0, last.1).unwrap();
        assert!(program.reserve(&kim.tree, pending(&kim)).unwrap());
    }
}

#[test]
fn a_released_cause_cannot_hold_a_late_descendant_after_restart() {
    use caller::{Admission, Cause, hold, release};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let kim = run("kim", 7);
    let pat = Run { tree: kim.tree.clone(), ..run("pat", 8) };
    let sue = Run { tree: kim.tree.clone(), ..run("sue", 9) };
    let other = run("alex", 10);
    let source = "first";
    {
        let db = Db::open(&state).unwrap();
        hold(&db, &kim.tree, Cause::Parent(&kim.agent), source).unwrap();
        hold(&db, &kim.tree, Cause::Parent(&pat.agent), source).unwrap();
        hold(&db, &kim.tree, Cause::Project, source).unwrap();
        hold(&db, &other.tree, Cause::Parent(&other.agent), source).unwrap();
        release(&db, &kim.tree, Cause::Parent(&kim.agent), source).unwrap();
    }
    let db = Db::open(&state).unwrap();
    let allowed = |run: &Run| Admission::new(&db, SAM).reserve(&run.tree, pending(run)).unwrap();
    assert!(!allowed(&kim), "the project repair still applies");
    release(&db, &kim.tree, Cause::Project, source).unwrap();
    assert!(!allowed(&other), "the other project still has its parent hold");
    hold(&db, &kim.tree, Cause::Parent(&sue.agent), source).unwrap();
    assert!(allowed(&sue), "a late descendant joined a closed change");
    assert!(allowed(&pat), "another descendant kept the old hold");

    hold(&db, &kim.tree, Cause::Parent(&sue.agent), "second").unwrap();
    release(&db, &kim.tree, Cause::Parent(&kim.agent), source).unwrap();
    assert!(!allowed(&sue), "the new cause still applies");
    release(&db, &kim.tree, Cause::Parent(&sue.agent), "second").unwrap();
    assert!(allowed(&sue));
}

#[test]
fn release_before_the_first_hold_survives_restart() {
    use caller::{Admission, Cause, hold, release};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let kim = run("kim", 7);
    {
        let db = Db::open(&state).unwrap();
        release(&db, &kim.tree, Cause::Project, "repair").unwrap();
        release(&db, &kim.tree, Cause::Parent(&kim.agent), "lead").unwrap();
    }
    let db = Db::open(&state).unwrap();
    hold(&db, &kim.tree, Cause::Project, "repair").unwrap();
    assert!(Admission::new(&db, SAM).reserve(&kim.tree, pending(&kim)).unwrap());
    hold(&db, &kim.tree, Cause::Parent(&kim.agent), "lead").unwrap();
    assert!(Admission::new(&db, SAM).reserve(&kim.tree, pending(&kim)).unwrap());
}

#[test]
fn retired_holds_do_not_add_work_to_a_managed_launch() {
    use caller::{Admission, Cause, hold, release};
    use std::sync::{Arc, atomic::{AtomicU64, Ordering}};
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let kim = run("kim", 7);
    let parent = Cause::Parent(&kim.agent);
    let schema = || db.conn.lock().unwrap().query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0)).unwrap();
    let cold = schema();
    assert!(Admission::new(&db, SAM).reserve(&kim.tree, pending(&kim)).unwrap());
    assert_eq!(schema(), cold);
    release(&db, &kim.tree, parent, "ended").unwrap();
    let steps = Arc::new(AtomicU64::new(0));
    let count = steps.clone();
    db.conn.lock().unwrap().progress_handler(1, Some(move || {
        count.fetch_add(1, Ordering::Relaxed);
        false
    })).unwrap();
    let launch = |allowed| {
        steps.store(0, Ordering::Relaxed);
        assert_eq!(Admission::new(&db, SAM).reserve(&kim.tree, pending(&kim)).unwrap(), allowed);
        steps.load(Ordering::Relaxed)
    };
    let before = launch(true);
    db.conn.lock().unwrap().execute(
        "WITH RECURSIVE old(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM old WHERE n<8192)
         INSERT INTO account_hold_v1 SELECT ?1, CASE n%2 WHEN 0 THEN '' ELSE ?2 END, 'old-'||n, 1 FROM old",
        params![kim.tree, kim.agent],
    ).unwrap();
    for cause in [Cause::Project, parent] {
        hold(&db, &kim.tree, cause, "current").unwrap();
        let held = launch(false);
        release(&db, &kim.tree, cause, "current").unwrap();
        let open = launch(true);
        // Allow variation in preparing the statement. Even one step per
        // released row would exceed this margin.
        assert!(held.max(open) <= before * 2 + 1000, "baseline {before}, held {held}, open {open}");
    }
}

#[test]
fn adoption_restores_the_old_hold_lookup_without_releasing_anyone() {
    use caller::{Admission, Cause, hold, release};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let kim = run("kim", 7);
    let sue = Run { tree: kim.tree.clone(), ..run("sue", 8) };
    let other = Account { program: CliKind::Claude, ..SAM };
    let source = {
        let db = Db::open(&path).unwrap();
        hold(&db, &kim.tree, Cause::Parent(&kim.agent), "parent").unwrap();
        let source = Change::begin(&db, SAM, vec![], vec![], NOW, Action::Pause).unwrap();
        db.conn.lock().unwrap().execute_batch("DROP INDEX IF EXISTS account_hold_active_v1").unwrap();
        source
    };
    let db = Db::open(&path).unwrap();
    let allowed = |r: &Run| Admission::new(&db, other).reserve(&r.tree, pending(r));
    assert!(allowed(&sue).is_err(), "an ordinary launch used an unindexed table");
    Admission::recover(&db, SAM, source, vec![], &[]).unwrap();
    assert!(!allowed(&kim).unwrap());
    assert!(allowed(&sue).unwrap());
    release(&db, &kim.tree, Cause::Parent(&kim.agent), "parent").unwrap();
    assert!(allowed(&kim).unwrap());
}

#[test]
fn a_broken_hold_lookup_cannot_transfer_the_worker_or_release_a_hold() {
    use caller::{Admission, Cause, hold, release};
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let kim = run("kim", 7);
    hold(&db, &kim.tree, Cause::Project, "repair").unwrap();
    let prior = Change::begin(&db, SAM, vec![kim.clone()], vec![], NOW, Action::Pause).unwrap();
    db.conn.lock().unwrap().execute_batch(
        "DROP INDEX IF EXISTS account_hold_active_v1;
         CREATE INDEX account_hold_active_v1 ON account_hold_v1(source) WHERE released=1"
    ).unwrap();
    assert!(Admission::recover(&db, SAM, prior.clone(), vec![], std::slice::from_ref(&kim)).is_err());
    assert_eq!(prior.decision(&db, NOW).unwrap(), Decision::Wait);
    assert!(release(&db, &kim.tree, Cause::Project, "repair").is_err());
    let sue = run("sue", 8);
    let other = Account { program: CliKind::Claude, ..SAM };
    assert!(Admission::new(&db, other).reserve(&sue.tree, pending(&sue)).is_err());
    assert!(Admission::recover_idle(&db, other).is_err());
}

#[test]
fn recovery_without_a_handoff_preserves_released_and_live_project_holds() {
    use caller::{Admission, Cause, hold, release};
    let kim = run("kim", 7);
    for active in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        {
            let db = Db::open(&path).unwrap();
            Admission::recover_idle(&db, SAM).unwrap();
            assert!(!exists(&db.conn.lock().unwrap(), "account_hold_v1").unwrap());
            hold(&db, &kim.tree, Cause::Project, "repair").unwrap();
            if !active {
                release(&db, &kim.tree, Cause::Project, "repair").unwrap();
            }
            db.conn.lock().unwrap().execute_batch("DROP INDEX account_hold_active_v1").unwrap();
        }
        {
            let db = Db::open(&path).unwrap();
            assert!(Admission::new(&db, SAM).reserve(&kim.tree, pending(&kim)).is_err());
            Admission::recover_idle(&db, SAM).unwrap();
        }
        let db = Db::open(&path).unwrap();
        let allowed = || Admission::new(&db, SAM).reserve(&kim.tree, pending(&kim)).unwrap();
        assert_eq!(allowed(), !active);
        // A late raise cannot revive a released cause after the upgrade.
        hold(&db, &kim.tree, Cause::Project, "repair").unwrap();
        assert_eq!(allowed(), !active);
        release(&db, &kim.tree, Cause::Project, "repair").unwrap();
        assert!(allowed());
    }
}

#[test]
fn idle_recovery_cannot_bypass_a_handoff_or_an_unknown_journal() {
    use caller::Admission;
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let change = Change::begin(&db, SAM, vec![run("kim", 7)], vec![], NOW, Action::Pause).unwrap();
    assert!(Admission::recover_idle(&db, SAM).is_err());
    assert_eq!(change.decision(&db, NOW).unwrap(), Decision::Wait);
    db.conn.lock().unwrap().execute_batch("CREATE TABLE account_hold_v2(tree TEXT)").unwrap();
    assert!(Admission::recover_idle(&db, Account { program: CliKind::Claude, ..SAM }).is_err());
}

#[test]
fn idle_recovery_keeps_a_released_parent_closed_to_late_descendants() {
    use caller::{Admission, Cause, hold, release};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let kim = run("kim", 7);
    {
        let db = Db::open(&path).unwrap();
        release(&db, &kim.tree, Cause::Parent("sam"), "old").unwrap();
        db.conn.lock().unwrap().execute_batch("DROP INDEX account_hold_active_v1").unwrap();
    }
    {
        let db = Db::open(&path).unwrap();
        Admission::recover_idle(&db, SAM).unwrap();
    }
    let db = Db::open(&path).unwrap();
    let allowed = || Admission::new(&db, SAM).reserve(&kim.tree, pending(&kim)).unwrap();
    assert!(allowed());
    let descendant = Cause::Parent(&kim.agent);
    hold(&db, &kim.tree, descendant, "old").unwrap();
    assert!(allowed());
    hold(&db, &kim.tree, descendant, "fresh").unwrap();
    assert!(!allowed());
}

#[test]
fn only_the_exact_pause_and_settlement_can_confirm_a_lost_reply() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let sam = run("sam", 7);
    let kim = run("kim", 8);
    let intent = Change::prepare(SAM, vec![sam], vec![pending(&kim)], NOW, Action::Pause).unwrap();
    {
        let db = Db::open(&path).unwrap();
        intent.persist(&db).unwrap();
    }
    let db = Db::open(&path).unwrap();
    let mut different = intent.clone();
    different.members[0].notice = new_id();
    assert!(different.persist(&db).is_err());
    intent.persist(&db).unwrap();
    let update = intent.settlement(&pending(&kim), Some(kim)).unwrap().unwrap();
    let mut other = update.clone();
    other.before.worker = new_id();
    assert!(other.persist(&db).is_err());
    update.persist(&db).unwrap();
    drop(db);
    let db = Db::open(&path).unwrap();
    let mut different = update.clone();
    different.after.members[1].notice = new_id();
    assert!(different.persist(&db).is_err());
    update.persist(&db).unwrap();
    assert_eq!(update.after.decision(&db, NOW + 120_000).unwrap(), Decision::Offer(2));
}

#[test]
fn a_codex_answer_cannot_pause_a_different_program() {
    for program in [CliKind::Claude, CliKind::Antigravity] {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("state")).unwrap();
        let owner = Account { program, ..SAM };
        let kim = run("kim", 7);
        let path = transcript(dir.path(), &kim);
        let mut change = Change::begin(&db, owner, vec![kim.clone()], vec![], NOW, Action::Pause).unwrap();
        let notice = change.request(&db, &kim, &path, Some("t1")).unwrap().unwrap();
        assert!(change.ack(&db, &caller(&kim), &notice.id).unwrap());
        accepted(&path, &notice.text);
        end(&path, ANSWER);
        change.observe(&db, &kim, &path).unwrap();
        assert_eq!(change.decision(&db, NOW + 119_999).unwrap(), Decision::Wait);
        let mut taken = Change::adopt(&db, owner, &[kim], &[]).unwrap();
        assert_eq!(taken.decision(&db, NOW + 120_000).unwrap(), Decision::Offer(1));
        assert_eq!(taken.decision(&db, NOW + 600_000).unwrap(), Decision::Offer(1));
        taken.limit(&db, Action::Stop).unwrap();
        assert_eq!(taken.decision(&db, NOW + 600_001).unwrap(), Decision::Stop);
    }
}

#[test]
fn confirmation_and_the_last_retry_follow_the_exact_change_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let db = Db::open(&path).unwrap();
    let mut live = [run("sam", 1), run("kim", 2)];
    live[1].tree = "brook".into();
    let mut change = Change::begin(&db, SAM, live.to_vec(), vec![], NOW, Action::Pause).unwrap();
    let later = NOW + 120_000;
    assert!(change.offer(&db, later - 1).unwrap().is_none());
    let old = change.offer(&db, later).unwrap().unwrap();
    assert_eq!(old.missing, 2);
    change.manual_stop(&db, &live[1]).unwrap();
    assert!(!change.confirm(&db, later, &old).unwrap());
    let current = change.offer(&db, later).unwrap().unwrap();
    assert_eq!(current.missing, 1);
    assert!(!change.claim_stop(&db, &live[0], later).unwrap());
    assert!(change.confirm(&db, later, &current).unwrap());
    assert!(change.claim_stop(&db, &live[0], later).unwrap());
    assert!(change.synced(&db, &live[0], None).is_err());
    drop(db);
    let db = Db::open(&path).unwrap();
    let mut next = Change::adopt(&db, SAM, &live[..1], &[]).unwrap();
    assert!(change.claim_stop(&db, &live[0], later).is_err());
    assert!(next.claim_stop(&db, &live[0], later).unwrap());
    assert!(!next.claim_stop(&db, &live[0], later).unwrap());
    assert!(next.claim_stop(&db, &live[1], later).is_err());
    next.exited(&db, &live[0]).unwrap();
    assert!(next.synced(&db, &live[0], Some("transcript".into())).unwrap());
    assert!(next.manually_stopped(&live[1]));
}

#[test]
fn a_cold_database_keeps_holds_before_any_program_worker_starts() {
    use caller::{Cause, hold};
    for kind in ["project", "program", "future hold", "future program", "future repair"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let db = Db::open(&path).unwrap();
        let cli = if kind == "program" { CliKind::Codex } else { CliKind::Pi };
        let agent = db.upsert_agent(&olo_armada_proto::AgentManifest::minimal("site", "kim", cli, "/studio")).unwrap();
        assert!(!db.account_blocked(&agent));
        match kind {
            "project" => hold(&db, "site", Cause::Project, "repair").unwrap(),
            "program" => { Change::begin(&db, SAM, vec![], vec![], NOW, Action::Pause).unwrap(); }
            "future repair" => db.conn.lock().unwrap().execute_batch("CREATE TABLE account_repair_v2 (data)").unwrap(),
            "future hold" => db.conn.lock().unwrap().execute_batch("CREATE TABLE account_hold_v2 (data)").unwrap(),
            _ => db.conn.lock().unwrap().execute_batch("CREATE TABLE account_handoff_v2 (data)").unwrap(),
        }
        drop(db);
        let db = Db::open(&path).unwrap();
        assert!(db.account_blocked(&agent), "{kind}");
        assert!(db.command_blocked("site", "site/kim:7"), "{kind}");
    }
}

#[test]
fn the_confirmed_notice_and_the_turn_must_belong_to_the_same_run() {
    use olo_armada_proto::{AgentManifest, DeliveryRoad};
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let mut kim = run("kim", 7);
    let manifest = AgentManifest::minimal(&kim.tree, "kim", CliKind::Codex, &kim.cwd);
    kim.agent = db.upsert_agent(&manifest).unwrap().agent_id;
    let path = transcript(dir.path(), &kim);
    let mut pause = Change::begin(&db, SAM, vec![kim.clone()], vec![], NOW, Action::Pause).unwrap();
    let queue = |change: &mut Change| change.enqueue(&db, &kim, "kim", Some(&path), Some("t1")).unwrap();
    let notice = queue(&mut pause).unwrap();
    let take = || db.take_kept(&kim.tree, "kim", DeliveryRoad::Typed, |_| true).unwrap();
    let first = take();
    assert_eq!(first[0].id, notice.id);
    assert!(!pause.receipt(&db, &caller(&kim)).unwrap(), "the first delivery can still be returned");
    db.put_back(std::slice::from_ref(&notice.id)).unwrap();
    assert!(queue(&mut pause).is_none());
    let second = take();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].id, notice.id);
    db.confirm_given(std::slice::from_ref(&notice.id)).unwrap();
    let mut old = kim.clone();
    old.spawn -= 1;
    assert!(!pause.receipt(&db, &caller(&old)).unwrap());
    assert!(pause.receipt(&db, &caller(&kim)).unwrap());
    assert_eq!(pause.decision(&db, NOW).unwrap(), Decision::Wait);
    accepted(&path, &crate::engine::deliver::entry_text(&second[0]));
    end(&path, ANSWER);
    pause.observe(&db, &kim, &path).unwrap();
    assert_eq!(pause.decision(&db, NOW).unwrap(), Decision::Stop);
}

#[test]
fn a_saved_stop_can_be_recovered_without_inviting_a_second_stop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let db = Db::open(&path).unwrap();
    let sam = run("sam", 9);
    let mut change = Change::begin(&db, SAM, vec![sam.clone()], vec![], NOW, Action::Stop).unwrap();
    assert!(change.claim_stop(&db, &sam, NOW).unwrap());
    change.exited(&db, &sam).unwrap();
    assert!(Change::adopt(&db, SAM, &[], &[]).is_err(), "exit alone cannot attest the final save");
    change.synced(&db, &sam, Some("/studio/handoff.txt".into())).unwrap();
    drop(db);
    let db = Db::open(&path).unwrap();
    assert!(Change::adopt(&db, Account { sign_in: 3, ..SAM }, &[], &[]).is_err());
    let mut next = Change::adopt(&db, SAM, &[], &[]).unwrap();
    assert!(!next.claim_stop(&db, &sam, NOW + 1).unwrap());
    assert!(held(&db, SAM.program).unwrap());
    assert!(change.synced(&db, &sam, None).is_err());
}
