use super::{
    reader::{Run, Transcript},
    *,
};
use serde_json::json;
use std::{fs, io::Write, path::Path};

const NOW: i64 = 1_800_000_000_000;
const CODEX: Account<'_> = Account { program: CliKind::Codex, id: "000000000000000a", generation: 2, sign_in: 1 };

fn clock(now: i64) -> Clock {
    Clock { now, since: now - 60_000 }
}

fn run(program: CliKind) -> Run<'static> {
    Run { program, session: "sam", bucket: "standard", cwd: Path::new("/studio"), started: NOW - 60_000 }
}

fn rollout(at: i64, used: f64) -> String {
    json!({"timestamp": jiff::Timestamp::from_millisecond(at).unwrap().to_string(),
        "type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"standard",
        "primary":{"window_minutes":300,"used_percent":used,"resets_at":NOW/1000+30},
        "secondary":{"window_minutes":10080,"used_percent":10.5,"resets_at":NOW/1000+500}}}})
    .to_string()
}

const HEADER: &str = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"sam\",\"cwd\":\"/studio\"}}\n";

#[test]
fn a_rollout_changes_only_on_complete_new_records_of_this_session() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let file = dir.path().join("rollout-sam.jsonl");
    let mut tail = Transcript::default();
    let run = run(CliKind::Codex);
    let read = |tail: &mut Transcript, now| {
        let (samples, more) = tail.appended(&run, &file).unwrap();
        assert!(!more);
        CODEX.observe(&db, clock(now), &["standard"], samples, false).unwrap()
    };
    let quote = rollout(NOW, 100.).replace("event_msg", "response_item");
    let other = rollout(NOW, 100.).replace("standard", "unrelated");
    fs::write(&file, format!("{HEADER}{quote}\n{other}\n{}", rollout(NOW, 94.99))).unwrap();
    assert!(read(&mut tail, NOW).lowest.is_none());
    let append = |s: &str| fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(s.as_bytes()).unwrap();
    append("\n");
    let result = read(&mut tail, NOW);
    assert_eq!(result.action, Action::None);
    assert!((result.lowest.unwrap().remaining - 5.01).abs() < 1e-9);
    append(&format!("{}\n{}\n", rollout(NOW + 1, 94.99), rollout(NOW - 1, 100.)));
    assert_eq!(read(&mut tail, NOW + 1).lowest.unwrap().observed, NOW);
    // Rewrite the same inode and grow beyond the old offset.
    fs::write(&file, format!("{HEADER}{}\n{}\n", "x".repeat(300_000), rollout(NOW + 2, 95.))).unwrap();
    assert_eq!(read(&mut tail, NOW + 2).action, Action::Pause);
    for (i, (used, expected)) in [(98.99, Action::Pause), (99., Action::Stop), (100., Action::Stop)].into_iter().enumerate() {
        let at = NOW + 3 + i as i64;
        let new = dir.path().join("replacement");
        fs::write(&new, format!("{HEADER}{}\n", rollout(at, used))).unwrap();
        fs::rename(new, &file).unwrap();
        assert_eq!(read(&mut tail, at).action, expected);
    }
    let after = read(&mut tail, NOW + 30_000);
    assert_eq!((after.action, after.lowest.unwrap().remaining), (Action::None, 89.5));
    assert!(read(&mut tail, NOW + 70_000).lowest.is_none());
    for bad in [HEADER.replace("sam", "ana"), HEADER.replace("studio", "other")] {
        fs::write(&file, format!("{bad}{}\n", rollout(NOW, 100.))).unwrap();
        assert!(tail.appended(&run, &file).is_err());
    }
}

#[test]
fn a_large_session_header_still_identifies_the_rollout() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rollout-sam.jsonl");
    let run = run(CliKind::Codex);
    let mut tail = Transcript::default();
    let replace = |tail: &mut Transcript, id: &str, size| {
        let header = json!({"type":"session_meta","payload":{"base_instructions":{"text":"x".repeat(size)},"id":id,"cwd":"/studio"}});
        let new = dir.path().join("replacement");
        fs::write(&new, header.to_string()).unwrap();
        fs::rename(new, &file).unwrap();
        assert!(tail.appended(&run, &file).unwrap().0.is_empty());
        let mut writer = fs::OpenOptions::new().append(true).open(&file).unwrap();
        writeln!(writer, "\n{}", rollout(NOW, 99.1)).unwrap();
    };
    replace(&mut tail, "sam", 4 << 20);
    assert!(tail.appended(&run, &file).unwrap().0.is_empty());
    replace(&mut tail, "sam", 1 << 20);
    let (samples, more) = tail.appended(&run, &file).unwrap();
    assert_eq!(samples.len(), 2);
    assert!(!more);
    assert!(tail.appended(&run, &file).unwrap().0.is_empty());
    replace(&mut tail, "ana", 1 << 20);
    assert!(tail.appended(&run, &file).is_err());
}

fn footer(five: u8, week: u8) -> String {
    format!("─────────────\n› Ask anything\n─────────────\n  5h {five}% · Weekly {week}% · ~/studio\n  ← for agents · ? for shortcuts")
}

#[test]
fn a_status_report_cannot_cancel_a_pause_or_a_stop() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let run = run(CliKind::Codex);
    let mut account = CODEX;
    for (source, left, action) in [(Source::Native, 5., Action::Pause), (Source::Footer, 4., Action::Pause), (Source::Native, 1., Action::Stop), (Source::Footer, 5., Action::None)] {
        let reading = run.sample(Period::FiveHours, source, left, NOW, None).unwrap();
        let high = run.sample(Period::FiveHours, Source::Status, 80., NOW + 1, None).unwrap();
        for first in [false, true] {
            account.generation += 1;
            let observe = |s| account.observe(&db, clock(NOW + 1), &["standard"], vec![s], false).unwrap();
            let (a, b) = if first { (high.clone(), reading.clone()) } else { (reading.clone(), high.clone()) };
            let before = observe(a);
            let after = observe(b);
            assert_eq!(after.action, action);
            assert_eq!(after.lowest.as_ref(), Some(&reading));
            assert!(after.conflicts.is_empty());
            assert_ne!(before.recheck, after.recheck, "expected one check");
            assert!(!observe(high.clone()).recheck);
        }
    }
}

#[test]
fn a_rounded_footer_cannot_overrule_the_rollout_or_repeat_a_recheck() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let run = run(CliKind::Codex);
    let screen = footer(1, 80);
    for bad in ["5h 0% · Weekly 0%", &screen.replace("Weekly 80%", "Week"), &format!("{screen}\n› draft"), &screen.replace("5h", "context"),
        &screen.replace("Weekly", "Wöchentlich"), &screen.replace("Weekly 80%", "Weekly 80,5%")] {
        assert!(run.screen(bad, NOW).is_empty());
    }
    let decide = |samples, paused| CODEX.observe(&db, clock(NOW + 4), &["standard"], samples, paused).unwrap();
    let reading = decide(run.screen(&screen, NOW), false);
    assert_eq!((reading.action, reading.recheck), (Action::Pause, true));
    let precise = |left, observed, source| run.sample(Period::FiveHours, source, left, observed, None).unwrap();
    let resolved = decide(vec![precise(1.01, NOW + 1, Source::Rollout)], false);
    assert_eq!((resolved.action, resolved.lowest.unwrap().remaining, resolved.recheck), (Action::Pause, 1.01, false));
    let conflict = decide(run.screen(&footer(40, 80), NOW + 2), true);
    assert_eq!((conflict.action, conflict.recheck, conflict.conflicts.len()), (Action::Pause, true, 2));
    let still = decide(vec![], true);
    assert!(!still.recheck && !still.conflicts.is_empty());
    let stop = decide(vec![precise(1., NOW + 3, Source::Rollout)], false);
    assert_eq!(stop.action, Action::Stop);
    let settled = decide(vec![precise(42., NOW + 4, Source::Native)], true);
    assert!(settled.conflicts.is_empty() && !settled.recheck);
    assert_eq!((settled.action, settled.lowest.unwrap().remaining), (Action::Pause, 42.));
    let limit = include_str!("../../../agent-screen/tests/fixtures/codex-0.174.0-usage-limit.txt");
    assert_eq!(decide(run.screen(limit, NOW + 4), false).action, Action::Stop);

    // After a native check settles the disagreement, its reset must
    // not bring back the old low reading that had no reset of its own.
    let ana = Account { id: "000000000000000b", ..CODEX };
    let read = |now, samples| ana.observe(&db, clock(now), &["standard"], samples, false).unwrap();
    let old = precise(0., NOW, Source::Rollout);
    assert_eq!(read(NOW, vec![old.clone()]).action, Action::Stop);
    let mut answer = precise(20., NOW + 1, Source::Native);
    answer.reset = Some(NOW + 2);
    assert_eq!(read(NOW + 1, vec![answer]).action, Action::None);
    assert!(read(NOW + 2, vec![old]).lowest.is_none());
    // The footer has no reset of its own. Expire both copies together.
    let mut limited = precise(0., NOW + 3, Source::Rollout);
    limited.reset = Some(NOW + 5);
    assert_eq!(read(NOW + 3, vec![limited]).action, Action::Stop);
    assert_eq!(read(NOW + 4, run.screen(&footer(0, 80), NOW + 4)).action, Action::Stop);
    assert_eq!(read(NOW + 5, vec![]).lowest.unwrap().period, Period::Week);

    // The screen can reach the worker before the event that drew it.
    let kim = Account { id: "000000000000000c", ..CODEX };
    let late = |samples| kim.observe(&db, clock(NOW + 1), &["standard"], samples, false).unwrap();
    assert_eq!(late(run.screen(&screen, NOW + 1)).action, Action::Pause);
    let event = precise(0.9, NOW, Source::Rollout);
    let decision = late(vec![event.clone()]);
    assert_eq!(decision.lowest, Some(event));
    assert_eq!((decision.action, decision.recheck), (Action::Stop, false));
}

#[test]
fn claude_needs_an_account_limit_and_ignores_cost_and_context() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let run = run(CliKind::Claude);
    let account = Account { program: run.program, ..CODEX };
    let observe = |samples| account.observe(&db, clock(NOW), &["standard"], samples, false).unwrap();
    let status = json!({"rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":NOW/1000+300},
        "seven_day":{"used_percentage":99},"extra_usage":{"used_percentage":100}},
        "cost":{"total_cost_usd":100},"context_window":{"used_percentage":100}});
    let result = observe(run.status(status.to_string().as_bytes(), NOW));
    assert_eq!((result.action, result.recheck, result.lowest.unwrap().remaining), (Action::None, true, 1.));
    let message = "You've hit your weekly limit";
    let report = |kind, text| json!({"hook_event_name":"StopFailure","error":kind,"error_details":text,"session_id":"sam"});
    assert!(run.stop_failure(&report("rate_limit", "429 Too Many Requests"), NOW).is_none());
    assert!(run.stop_failure(&report("capacity", message), NOW).is_none());
    let file = dir.path().join("sam.jsonl");
    let mut transcript = Transcript::default();
    let error = json!({"type":"assistant","isApiErrorMessage":true,"sessionId":"sam","cwd":"/studio","error":"rate_limit",
        "timestamp": jiff::Timestamp::from_millisecond(NOW).unwrap().to_string(),
        "message":{"content":[{"type":"text","text":message}]}})
    .to_string();
    fs::write(&file, format!("{}\n{}\n", error.replace("true", "false"), error.replace("sam", "kim"))).unwrap();
    assert!(transcript.appended(&run, &file).unwrap().0.is_empty());
    fs::write(&file, format!("{error}\n")).unwrap();
    let samples = transcript.appended(&run, &file).unwrap().0;
    assert_eq!(observe(samples).action, Action::Stop);
    assert_eq!(run.stop_failure(&report("rate_limit", message), NOW).unwrap().remaining, 0.);
}

#[test]
fn agy_checks_the_models_in_use_across_projects() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let mut run = run(CliKind::Antigravity);
    let account = Account { program: run.program, ..CODEX };
    let observe = |required: &[&str], samples| account.observe(&db, clock(NOW), required, samples, false).unwrap();
    for invalid in [json!({"remaining_amount":0}), json!({"disabled":true,"remaining_fraction":0}), json!({"remaining_fraction":1.01})] {
        assert!(run.status(json!({"quota":{"standard":invalid}}).to_string().as_bytes(), NOW).is_empty());
    }
    let data = json!({"quota":{"standard":{"remaining_fraction":0.812,"reset_in_seconds":70},
        "studio":{"remaining_fraction":0.0501,"reset_time":"2027-01-16T09:00:00Z"},"unused":{"remaining_fraction":0}}})
    .to_string();
    let first = observe(&["standard"], run.status(data.as_bytes(), NOW)).lowest.unwrap();
    assert_eq!(first.reset, Some(NOW + 70_000));
    let repeat = account.observe(&db, clock(NOW + 1000), &["standard"], run.status(data.as_bytes(), NOW + 1000), false).unwrap();
    assert_eq!(repeat.lowest.unwrap(), first);
    run.bucket = "studio";
    let both = ["standard", "studio"];
    let lowest = observe(&both, run.status(data.as_bytes(), NOW)).lowest.unwrap();
    assert!((lowest.remaining - 5.01).abs() < 1e-9);
    let warning = include_str!("../../../agent-screen/tests/fixtures/agy-1.5.26-quota-reached.txt");
    assert!(run.screen("Please explain Individual quota reached.", NOW).is_empty());
    assert_eq!(observe(&both, run.screen(warning, NOW)).action, Action::Stop);
    assert_eq!(observe(&["standard"], vec![]).action, Action::None);
}

#[test]
fn restart_and_rollback_keep_quota_with_the_sign_in_that_reported_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let db = Db::open(&path).unwrap();
    let table = |db: &Db| db.conn.lock().unwrap().query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='account_quota_v1')", [], |row| row.get::<_, bool>(0)).unwrap();
    db.set_meta("ordinary", Some("before")).unwrap();
    assert!(!table(&db));
    let read = |db: &Db, account: Account<'_>, samples| account.observe(db, clock(NOW), &["standard"], samples, false);
    let sample = || run(CliKind::Codex).screen(&footer(0, 35), NOW);
    assert_eq!(read(&db, CODEX, sample()).unwrap().action, Action::Stop);
    drop(db);
    let db = Db::open(&path).unwrap();
    db.set_meta("ordinary", Some("after")).unwrap();
    assert_eq!(read(&db, CODEX, vec![]).unwrap().action, Action::Stop);
    let replaced = Account { sign_in: 2, ..CODEX };
    assert!(read(&db, replaced, vec![]).unwrap().lowest.is_none());
    assert!(read(&db, CODEX, sample()).is_err());
    assert_eq!(read(&db, replaced, sample()).unwrap().action, Action::Stop);
    let next = Account { generation: 3, ..CODEX };
    assert_eq!(read(&db, next, vec![]).unwrap().action, Action::None);
    assert!(read(&db, replaced, sample()).is_err());
    assert_eq!(db.get_meta("ordinary").unwrap().as_deref(), Some("after"));
}

#[test]
fn usage_must_cover_each_model_in_use_exactly_once() {
    let ids = ["studio".to_owned(), "review".to_owned()];
    let read = |buckets: serde_json::Value| {
        let output = json!({"groups":[{"name":"Example", "buckets":buckets}]});
        reader::usage(&serde_json::to_vec(&output).unwrap(), &ids, NOW)
    };
    let studio = json!({"id":"studio","remaining_fraction":0.4821});
    let review = json!({"id":"review","remaining_fraction":0.049,"reset_time":"2031-01-01T00:00:00Z"});
    assert_eq!(read(json!([studio])), Err(reader::UsageError::Missing));
    assert_eq!(read(json!([studio,review,review])), Err(reader::UsageError::Missing));
    for bad in [
        json!({"name":"review","remaining_fraction":0.0}),
        json!({"id":"review","remaining_amount":0}),
        json!({"id":"review","remaining_fraction":0.0,"disabled":true}),
        json!({"id":"review","remaining_fraction":-0.1}),
        json!({"id":"review","remaining_fraction":0.0,"reset_time":"2020-01-01T00:00:00Z"}),
        json!({"id":"review","remaining_fraction":0.0,"reset_time":"tomorrow"}),
    ] {
        assert_eq!(read(json!([studio,bad])), Err(reader::UsageError::Missing));
    }
    let samples = read(json!([studio,review,{"id":"unused","remaining_fraction":0}])).unwrap();
    assert_eq!(samples.len(), 2);
    let sample = samples.iter().find(|s| s.bucket == "review").unwrap();
    assert_eq!(sample.source, Source::Native);
    assert_eq!(sample.observed, NOW);
    assert!((sample.remaining - 4.9).abs() < 1e-10);
    assert_eq!(sample.reset, Some(1_924_992_000_000));
    assert_eq!(reader::usage(br#"{"quota":{"review":{"remaining_fraction":0}}}"#, &ids, NOW), Err(reader::UsageError::Shape));
}

#[test]
fn conflicting_sources_show_the_lowest_precise_reading() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("state")).unwrap();
    let run = run(CliKind::Codex);
    let mut first = run.sample(Period::FiveHours, Source::Rollout, 0.96, NOW, Some(NOW + 120_000)).unwrap();
    first.spawn = 1;
    let mut later = run.sample(Period::FiveHours, Source::Rollout, 55., NOW + 1, None).unwrap();
    later.spawn = 2;
    let measure = |at, active: &[u64], batch| CODEX.measure(&db, clock(at), &["standard"], batch, false, Some(active)).unwrap();
    assert_eq!(CODEX.display(&db, clock(NOW), None).unwrap(), Display::Unavailable);
    assert!(!db.conn.lock().unwrap().table_exists(None, "account_quota_v1").unwrap());
    let decision = measure(NOW + 1, &[1,2], vec![first.clone(), later.clone()]);
    assert_eq!(decision.action, Action::Stop);
    assert_eq!(decision.lowest.as_ref(), Some(&first));
    assert!(decision.recheck);
    assert!(matches!(CODEX.display(&db, clock(NOW + 1), Some(&["standard"])).unwrap(), Display::Conflict(values) if values.len() == 2));
    assert!(!measure(NOW + 1, &[1,2], vec![]).recheck);
    assert_eq!(decision.expires, Some(NOW + 60_001));
    let old = measure(NOW + 60_001, &[1,2], vec![]);
    assert_eq!(old.lowest, Some(later.clone()));
    assert_eq!(old.resets, Some(NOW + 120_000));
    assert_eq!(measure(NOW + 120_000, &[1,2], vec![]).resets, None);
    assert_eq!(CODEX.display(&db, clock(NOW + 120_000), Some(&["standard"])).unwrap(), Display::Unavailable);
    assert_eq!(CODEX.display(&db, clock(NOW + 120_000), None).unwrap(), Display::LastSession(later));
    let other = Account { sign_in: 2, ..CODEX };
    assert_eq!(other.display(&db, clock(NOW + 120_000), None).unwrap(), Display::Unavailable);
    first.observed += 120_000;
    first.reset = None;
    assert_eq!(measure(first.observed, &[2], vec![first]).action, Action::None);
}
