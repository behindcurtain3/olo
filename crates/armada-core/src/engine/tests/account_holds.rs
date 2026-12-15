use super::*;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::os::unix::net::UnixListener;

#[test]
#[ignore = "live: ownership holds through the daemon with a private pool socket"]
fn ownership_holds_reach_status_activity_and_each_agent() {
    let Some(root) = isolated_pool("account_holds::ownership_holds_reach_status_activity_and_each_agent", &["holds"]) else { return };
    let (state, home, run) = (root.join("state"), root.join("home"), root.join("run"));
    std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&run).unwrap();
    let socket = root.join("pool.sock");
    let temp = crate::temp::AccountTemp::find(&home, &state, None);
    std::fs::write(root.join("pool-clients.json"), r#"{"accounts_required":true}"#).unwrap();
    let eng = ArmadaEngine::open_with(state, root.join("daemon.sock"), home.clone(), "sam".into(), run.clone(), run.join("olo-armada"), temp, crate::pool::PoolAt::Named(socket.clone())).unwrap();
    let ana = person("ana");
    let made = ask(&eng, &ana, Request::ProjectCreate { name: "Site".into(), root_cwd: home.to_string_lossy().into_owned(), make_folder: false });
    assert!(made.ok, "{:?}", made.error);
    let activity = || {
        let list = Request::ActivityList { tree_id: "site".into(), kinds: vec![], archived: false, before_seq: None, limit: 0, news_after: None, sort: None, skip: 0 };
        let Some(ResponseData::Activity(page)) = ask(&eng, &ana, list).data else { panic!("no Activity") };
        page.items
    };
    let fake = write_fake_script(&root, "stand-in", "#!/bin/sh\nexit 1\n");
    let programs = [CliKind::Claude, CliKind::Codex, CliKind::Antigravity, CliKind::Pi];
    for cli in programs {
        eng.agy_auth.override_cli(cli, fake.clone());
        let manifest = AgentManifest::minimal("site", cli.as_str(), cli, root.to_string_lossy());
        assert!(ask(&eng, &ana, Request::AgentUpsert { manifest, start_now: false }).ok);
    }
    let status = || match ask(&eng, &ana, Request::DaemonStatus).data {
        Some(ResponseData::DaemonStatus(status)) => status.account_holds,
        _ => panic!("no daemon status"),
    };
    let offline = status()[0].line();
    assert!(offline.contains("Restart the pool host"));
    assert_eq!(activity().iter().filter(|i| i.line == offline).count(), 1, "a new project missed an existing hold");
    let host = UnixListener::bind(&socket).unwrap();
    let answer = Arc::new(Mutex::new(json!({})));
    let shown = answer.clone();
    let restored = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fixed = restored.clone();
    std::thread::spawn(move || {
        let mut watches = Vec::new();
        let mut pending = true;
        for mut stream in host.incoming().flatten() {
            let mut line = String::new();
            if std::io::BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            if request["do"] == "manage" {
                use std::io::Read;
                assert_eq!(request["run"]["id"], "0000000000000001");
                if pending {
                    writeln!(stream, "{}", json!({"managed":"conflict","recover":true,"id":"0000000000000006","generation":3})).unwrap();
                    let mut command = [0];
                    stream.set_read_timeout(Some(std::time::Duration::from_secs(75))).unwrap();
                    if stream.read_exact(&mut command).is_err() { continue }
                    assert_eq!(command, [b'F']);
                    pending = !fixed.load(std::sync::atomic::Ordering::Acquire);
                }
                let result = if pending {
                    json!({"managed":"conflict","repair":"auth","id":"0000000000000006","generation":3})
                } else { json!({"managed":"ok"}) };
                writeln!(stream, "{result}").unwrap();
                continue;
            }
            assert_ne!(request["do"], "check");
            let _ = writeln!(stream, "{}", shown.lock().unwrap());
            if request["do"] == "watch" {
                watches.push(stream);
            }
        }
    });
    let row = |held: Value| json!({"version":3, "account_pool_revision":1, "account_pool":{"revision":1, "held":held}});
    let mut unreadable = row(json!({"claude":"unreadable"}));
    unreadable["error"] = json!("vault unreadable");
    let view = |cli: CliKind| eng.view_of(&eng.db.get_agent("site", cli.as_str()).unwrap());
    let notices = || events_of(&eng, EventKind::DaemonNotice).into_iter().filter(|e| e.payload.get("account_hold").is_some()).count();
    for (reply, why, repair, all) in [
        (json!({"version":3}), "cannot report", "Update", true),
        (json!({"version":3, "account_pool_revision":1, "account_pool":{"revision":2}}), "cannot report", "Update", true),
        (row(json!({"claude":"missing","codex":"missing","agy":"missing"})), "missing", "Restore", true),
        (unreadable, "cannot read", "Restore", false),
        (row(json!({"another":"managed"})), "does not recognize", "Install", true),
        (row(json!({"claude":"other"})), "does not recognize", "Install", false),
        (row(json!({"claude":"unfinished"})), "unfinished", "Resume", false),
    ] {
        *answer.lock().unwrap() = reply;
        let holds = status();
        let line = holds[0].line();
        assert!(line.contains(why) && line.contains(repair) && line.contains("Claude Code"), "{line}");
        assert_eq!(line.contains("Codex"), all);
        assert_eq!(line.contains("Antigravity"), all);
        let count = notices();
        for cli in programs {
            let held = cli == CliKind::Claude || (all && cli != CliKind::Pi);
            assert_eq!(view(cli).account_hold.as_ref(), held.then_some(&holds[0]), "{cli:?} {line}");
        }
        for action in [
            Request::AgentStart { tree_id: "site".into(), handle: "claude".into() },
            Request::ProviderLoginStart { cli: CliKind::Claude },
            Request::ProviderSetPoolEnabled { cli: CliKind::Claude, enabled: true },
        ] {
            let refusal = ask(&eng, &ana, action);
            assert_eq!(refusal.error.as_deref(), Some(line.as_str()), "{:?}", refusal.error);
        }
        assert!(eng.ptys.get("site", "claude").is_none());
        assert_eq!(notices(), count, "duplicate holds");
        assert!(activity().iter().any(|i| i.line == line && i.wording.is_some()), "missing Activity row for {line}");
    }
    let before = notices();
    *answer.lock().unwrap() = row(json!({"claude":"managed"}));
    assert!(status().is_empty(), "managed ownership is not a launch fault");
    assert!(view(CliKind::Claude).account_hold.is_none());
    assert_eq!(notices(), before);
    assert!(eng.managed_launch(CliKind::Claude));
    for action in [
        Request::ProviderLoginStart { cli: CliKind::Claude },
        Request::ProviderSetPoolEnabled { cli: CliKind::Claude, enabled: true },
    ] {
        assert!(!ask(&eng, &ana, action).ok);
    }
    // The pool groups managed programs. Only the one whose keys changed
    // needs repair, even across repeated reads of the pool's answer.
    *answer.lock().unwrap() = row(json!({"claude":"managed","codex":"managed","agy":"managed"}));
    for edit in [
        Request::PoolAccountSetEnabled { account_id: "old".into(), enabled: true },
        Request::PoolAccountRemove { account_id: "old".into() },
    ] {
        let reply = ask(&eng, &ana, edit);
        assert!(!reply.ok);
        assert!(!reply.error.unwrap().contains("cannot launch"));
    }
    let daemon = root.join("oa");
    for (cli, file, changed, advice) in [
        (CliKind::Codex, "config.toml", "[tui]\nstatus_line = ['model']\n", "Restore the previous tui.status_line list with five-hour-limit and weekly-limit first."),
        (CliKind::Claude, "settings.json", r#"{"statusLine":{"command":"studio"}}"#, "Restore statusLine.type and statusLine.command to the values Armada set."),
        (CliKind::Antigravity, ".gemini/antigravity-cli/settings.json", r#"{"usageIndicators":["quota"]}"#, "Restore statusLine.command and usageIndicators to the values Armada set."),
    ] {
        let dir = root.join("managed").join(cli.as_str());
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, changed).unwrap();
        let install = || eng.install_status(cli, &dir, &daemon);
        install().unwrap();
        let installed = std::fs::read(&path).unwrap();
        std::fs::write(&path, changed).unwrap();
        let expected = format!("{} cannot start. Armada’s settings in {file} changed. {advice}", cli.display_name());
        for _ in 0..2 {
            assert!(install().is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
            let holds = status();
            let hold = holds.iter().find(|h| h.programs.contains(&cli)).unwrap();
            assert_eq!(hold.line(), expected);
            assert_eq!(view(cli).account_hold.as_ref(), Some(hold));
            assert_eq!(holds.len(), 1);
            assert_eq!(activity().iter().filter(|i| i.line == expected && i.wording.is_some()).count(), 1);
        }
        std::fs::write(&path, installed).unwrap();
        install().unwrap();
        assert!(status().is_empty());
        assert!(view(cli).account_hold.is_none());
    }
    // The active run must report the standby whose interrupted check
    // blocks it. Asking for status again must not repeat the notice.
    let agy = CliKind::Antigravity;
    let open = || {
        let selection = crate::pool::managed::Selection { cli: agy, generation: 3, id: "0000000000000001", operation: "abcdef0123456789" };
        selection.open(&eng.pool, &home, &crate::pool::managed::Cancel::new().unwrap(), &|| Ok(vec![]), &|s| eng.writer_outcome(agy, s))
    };
    for _ in 0..2 {
        assert!(open().is_err());
        let holds = status();
        let hold = holds.iter().find(|h| h.programs.contains(&agy)).unwrap();
        let line = hold.line();
        assert!(line.contains("Antigravity") && line.contains("0000000000000006") && line.contains("antigravity-oauth-token.before-check"), "{line}");
        assert_eq!(view(agy).account_hold.as_ref(), Some(hold));
        assert_eq!(activity().iter().filter(|i| i.line == line && i.wording.is_some()).count(), 1);
    }
    restored.store(true, std::sync::atomic::Ordering::Release);
    drop(open().unwrap());
    assert!(status().is_empty());
    // An old sign-in can be waiting at its prompt, or its program
    // can finish by itself while the notification is still on the way.
    let agy = CliKind::Antigravity;
    let waiting = write_fake_script(&root, "waiting", "#!/bin/sh\necho https://sam.invalid/sign-in\nexec /bin/cat\n");
    eng.agy_auth.override_cli(agy, waiting);
    let original = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
    std::fs::create_dir_all(original.parent().unwrap()).unwrap();
    std::fs::write(&original, "sam").unwrap();
    for submit in [false, true] {
        *answer.lock().unwrap() = row(json!({"claude":"managed"}));
        let login = eng.agy_auth.start_login_for(agy).unwrap();
        let id = &login.login_id;
        const HANG_GUARD_SECS: u64 = 75;
        let state = || eng.agy_auth.poll_login(id).unwrap().state;
        until("the stand-in asked for a code", HANG_GUARD_SECS, &|| state() == AgyLoginState::AwaitingCode);
        *answer.lock().unwrap() = row(json!({"agy":"unfinished"}));
        if submit {
            assert!(eng.agy_auth.submit_code(id, "fake").is_err());
        } else {
            let staging = root.join(format!("state/provider-signin-agy-{id}")).join(".gemini/antigravity-cli");
            std::fs::create_dir_all(&staging).unwrap();
            std::fs::write(staging.join("antigravity-oauth-token"), r#"{"token":{"access_token":"fake"}}"#).unwrap();
        }
        until("the old sign-in ended", HANG_GUARD_SECS, &|| matches!(state(), AgyLoginState::Cancelled | AgyLoginState::Failed | AgyLoginState::Completed));
        assert!(std::fs::read_to_string(&original).unwrap() == "sam", "a late sign-in replaced the host account");
        assert_ne!(state(), AgyLoginState::Completed);
    }
    *answer.lock().unwrap() = json!({"version":3, "account_pool_revision":1});
    std::fs::write(root.join("pool-clients.json"), "{}").unwrap();
    assert!(status().is_empty());
    assert!(view(CliKind::Claude).account_hold.is_none());
}

#[test]
#[ignore = "live: a stop wakes a managed start without stopping the personal writer"]
fn stop_wakes_a_managed_start() {
    use crate::pool::managed::{State, wait_for_writers};
    use std::{process::Stdio, sync::mpsc};
    const HANG_GUARD: Duration = Duration::from_secs(75);
    let Some(root) = isolated_pool("account_holds::stop_wakes_a_managed_start", &["stop"]) else { return };
    let (eng, _dir) = test_engine();
    let person = person("ana");
    let manifest = AgentManifest::minimal("t", "sam", CliKind::Codex, root.to_string_lossy());
    assert!(ask(&eng, &person, Request::AgentUpsert { manifest, start_now: false }).ok);
    let mut terminal = olo_armada_proto::fds::command("/bin/sh").args(["-c", "read line"])
        .env("CODEX_HOME", &root).stdin(Stdio::piped()).spawn().unwrap();
    let pid = terminal.id() as i32;
    let (tx, rx) = mpsc::channel();
    let start = eng.clone();
    let worker = std::thread::spawn(move || {
        let held = start.hold_run("t", "sam", RunWork::Start);
        let stop = held.writer_cancel().unwrap();
        let result = wait_for_writers(&root, CliKind::Codex, &stop, &|| Ok(vec![pid]), &|s| tx.send(s).unwrap());
        tx.send(result.err().unwrap_or(State::Saved)).unwrap();
    });
    assert_eq!(rx.recv_timeout(HANG_GUARD).unwrap(), State::Waiting);
    assert!(ask(&eng, &person, Request::DaemonStatus).ok);
    let stop = std::thread::spawn(move || ask(&eng, &person, Request::AgentStop { tree_id: "t".into(), handle: "sam".into(), tree_subtree: false }));
    let result = rx.recv_timeout(HANG_GUARD);
    let alive = terminal.try_wait().unwrap().is_none();
    drop(terminal.stdin.take());
    terminal.wait().unwrap();
    worker.join().unwrap();
    assert!(stop.join().unwrap().ok);
    assert!(alive);
    assert_eq!(result.unwrap(), State::Cancelled);
}

#[test]
#[ignore = "live: private ownership peer with a stale plan and a lost finish reply"]
fn mode_changes_verify_each_project_and_reopen_the_committed_generation() {
    use super::super::account_mode::{Mode, Problem};
    use crate::pool::managed::Cancel;
    let Some(root) = isolated_pool("account_holds::mode_changes_verify_each_project_and_reopen_the_committed_generation", &["private", "ack", "codex", "legacy", "operator"]) else { return };
    let (state, home, run) = (root.join("state"), root.join("home"), root.join("run"));
    std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&run).unwrap();
    let socket = root.join("pool.sock");
    let temp = crate::temp::AccountTemp::find(&home, &state, None);
    let eng = ArmadaEngine::open_with(state, root.join("daemon.sock"), home.clone(), "sam".into(), run.clone(), run.join("olo-armada"), temp, crate::pool::PoolAt::Named(socket.clone())).unwrap();
    eng.ownership.no_other_clients.set(()).unwrap();
    let case = std::env::var("OLO_TEST_POOL_HOST").unwrap();
    let cli = if case == "codex" { CliKind::Codex } else { CliKind::Claude };
    eng.agy_auth.override_cli(cli, write_fake_script(&root, "claude", "#!/bin/sh\nexit 1\n"));
    for tree in ["site", "studio"] {
        project(&eng, tree);
        let mut agent = AgentManifest::minimal(tree, "api", cli, root.to_string_lossy());
        agent.provider_account = Some(format!("old-{tree}"));
        eng.db.upsert_agent(&agent).unwrap();
    }
    let listener = UnixListener::bind(socket).unwrap();
    let (steps, received) = std::sync::mpsc::channel();
    let path = root.join("pool.accounts");
    std::thread::spawn(move || {
        let mut pending = Value::Null;
        let mut generation = 0;
        let mut mode = "token_pool";
        let mut watches = Vec::new();
        for mut peer in listener.incoming().flatten() {
            let mut line = String::new();
            if std::io::BufReader::new(&peer).read_line(&mut line).unwrap() == 0 { continue }
            let req: Value = serde_json::from_str(&line).unwrap();
            match req["do"].as_str().unwrap() {
                "watch" => { watches.push(peer); continue }
                "view" => {
                    if generation == 0 {
                        writeln!(peer, "{}", json!({"version":3,"account_pool_revision":1})).unwrap();
                        continue;
                    }
                    let hold = if pending.is_null() { "managed" } else { "unfinished" };
                    writeln!(peer, "{}", json!({"version":3,"account_pool_revision":1,"account_pool":{"revision":1,"held":{(cli.as_str()):hold}}})).unwrap();
                    continue;
                }
                "client" => { writeln!(peer, "{}", json!({"ok":true})).unwrap(); continue }
                "ownership" => {}
                _ => continue,
            }
            let step = req["step"].as_str().unwrap();
            if step != "inspect" {
                steps.send((step.to_string(), req["operation"].clone())).unwrap();
                match step {
                    "begin" => {
                        std::fs::write(&path,b"private").unwrap();
                        generation = 1;
                        pending = req["operation"].clone();
                        continue;
                    }
                    "drain" => assert_eq!(req["operation"], pending),
                    "finish" => {
                        assert_eq!(req["operation"], pending);
                        mode = "account_pool";
                        pending = Value::Null;
                        continue; // The store committed. Lose only the reply.
                    }
                    _ => panic!("unexpected step"),
                }
            }
            writeln!(peer, "{}", json!({"managed":"ok","provider":cli.as_str(),"revision":1,"mode":mode,
                "target":(!pending.is_null()).then_some("account_pool"),"generation":generation,"pending":pending,
                "proxy_ready":false,"busy":false})).unwrap();
        }
    });
    let toggle = |cli| ask(&eng, &CallerContext::operator(), Request::ProviderSetPoolEnabled { cli, enabled: true }).ok;
    assert!(toggle(cli));
    let preview = || eng.mode_plan(cli, Mode::AccountPool, 1).unwrap();
    let stop = Cancel::new().unwrap();
    let apply = |plan: &super::super::account_mode::Plan, consent| eng.apply_mode(plan, consent, &stop, &|| Ok(vec![]));
    let pins = preview();
    assert_eq!(pins.affected.len(), 2);
    assert!(apply(&pins, true).is_err());
    let action = |params| {
        let req = serde_json::from_value(json!({"method":"provider_accounts","params":params})).unwrap();
        ask(&eng, &person("ana"), req)
    };
    let shown = action(json!({"action":"mode","revision":1,"cli":cli,"target":"account_pool"}));
    assert!(shown.ok, "{:?}", shown.error);
    let shown = serde_json::to_value(shown.data).unwrap();
    assert!(!shown.to_string().contains("old-site"));
    assert_eq!(shown["data"]["affected"].as_array().unwrap().len(),2);
    let clear = || action(json!({"action":"clear_pin","revision":1,"cli":cli,
        "operation":shown["data"]["operation"],"tree":"site","handle":"api"}));
    assert!(clear().ok);
    assert!(!clear().ok);
    assert_eq!(eng.db.get_agent("studio", "api").unwrap().manifest.provider_account.as_deref(), Some("old-studio"));
    assert!(eng.clear_mode_pin(&pins, "site", "api").is_err());
    eng.clear_mode_pin(&preview(), "studio", "api").unwrap();
    let ready = preview();
    assert!(apply(&ready, false).is_err());
    let change = |enabled| eng.db.update_agent("site","api", |a| a.manifest.policy.allow_token_pool = enabled).unwrap();
    change(false);
    assert!(apply(&ready, true).is_err());
    assert!(preview().affected.iter().any(|a| a.problems.contains(&Problem::OptOut)));
    change(true);
    eng.db.update_agent("site","api", |a| { a.manifest.env.insert("ANTHROPIC_API_KEY".into(),"fictional".into()); }).unwrap();
    assert!(apply(&preview(), true).is_err());
    eng.db.update_agent("site","api", |a| a.manifest.env.clear()).unwrap();
    eng.with_busy_login(cli, person("ana").user.unwrap(), |_| assert!(apply(&preview(), true).is_err()));
    let plan = preview();
    assert!(eng.apply_mode(&plan, true, &stop, &|| {
        change(false);
        Ok(vec![])
    }).is_err());
    change(true);
    assert!(received.try_recv().is_err());
    // Start the stand-in on the test thread. It owns the child until
    // the verified stop below, including every simulated clock tick.
    eng.hold_clock();
    *eng.agent_init.lock().unwrap() = Some(write_fake_script(&root, "init", "#!/bin/sh\nwhile test \"$1\" != --; do shift; done\nshift\nexec \"$@\"\n"));
    eng.agy_auth.override_cli(cli, write_fake_script(&root, "claude", "#!/bin/sh\nexec /bin/cat\n"));
    if cli == CliKind::Codex { fake_codex(&eng, &root, "yes", false); }
    let manifest = eng.db.get_agent("site", "api").unwrap().manifest;
    let launched = ask(&eng, &CallerContext::operator(), Request::AgentUpsert { manifest, start_now: true });
    assert!(launched.ok, "{:?}", launched.error);
    let pty = eng.ptys.get("site","api").unwrap();
    let id = olo_armada_proto::new_id();
    let path = if cli == CliKind::Codex {
        home.join(".codex/sessions").join(format!("rollout-{id}.jsonl"))
    } else {
        home.join(".claude/projects").join(crate::harness::claude_project_key(root.to_str().unwrap())).join(format!("{id}.jsonl"))
    };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let line = if cli == CliKind::Codex {
        json!({"type":"session_meta","payload":{"id":id,"cwd":root}})
    } else {
        json!({"type":"user","sessionId":id,"cwd":root,"message":{"role":"user","content":"Paint the gate."}})
    };
    std::fs::write(&path, format!("{line}\n")).unwrap();
    eng.db.update_agent("site","api", |a| {
        a.lineage.conversation_id = Some(id.clone());
        a.lineage.transcript_path = Some(path.to_string_lossy().into_owned());
        a.lineage.fresh_unconfirmed = false;
    }).unwrap();
    if case == "legacy" {
        let old = olo_armada_proto::new_id();
        let mut line = line.clone();
        line["sessionId"] = json!(old);
        std::fs::write(path.with_file_name(format!("{old}.jsonl")), format!("{line}\n")).unwrap();
        eng.db.update_agent("studio", "api", |a| a.manifest.conversation_id = Some(old)).unwrap();
    }
    if case == "operator" {
        let preview = action(json!({"action":"mode","revision":1,"cli":cli,"target":"account_pool"}));
        let Some(ResponseData::ProviderPreview(plan)) = preview.data else { panic!("no mode preview") };
        let confirm = |operation:&str| action(json!({"action":"confirm","revision":1,"cli":cli,"operation":operation,"consent":true}));
        assert!(confirm(&plan.operation).ok);
        assert!(!confirm(&plan.operation).ok);
        let transitions = |tree| eng.db.list_events_since(tree,0,&[EventKind::DaemonNotice],1000).unwrap().into_iter()
            .filter(|e| e.payload["account_operation"] == plan.operation).count();
        until("delivery before the deadline", 15, &|| transitions("site") == 1);
        let stop = || action(json!({"action":"stop_now","revision":1,"cli":cli}));
        eng.turn_clock(119_999);
        assert!(!stop().ok);
        eng.turn_clock(1);
        let Some(ResponseData::ProviderPreview(offer)) = stop().data else { panic!("no timed offer") };
        assert_eq!(offer.missing,1);
        assert!(pty.is_alive());
        assert!(confirm(&offer.operation).ok);
        assert!(!confirm(&offer.operation).ok);
        until("first reply lost",15,&|| transitions("site") == 2);
        assert!(!pty.is_alive());
        let retry = |id:&str| action(json!({"action":"retry","revision":1,"cli":cli,"operation":id}));
        assert!(!retry(&offer.operation).ok);
        assert!(retry(&plan.operation).ok);
        until("the reopened owner releases both projects",15,&|| transitions("site") == 3 && transitions("studio") == 3);
        assert!(!retry(&plan.operation).ok);
        let request = Request::ActivityList { tree_id: "site".into(), kinds: vec![], archived: false, before_seq: None, limit: 0, news_after: None, sort: None, skip: 0 };
        let Some(ResponseData::Activity(page)) = ask(&eng,&person("ana"),request).data else { panic!("no Activity") };
        let lines:Vec<_> = page.items.iter().filter(|i|i.line.contains("provider mode")).collect();
        assert_eq!(lines.len(),1);
        assert!(!serde_json::to_string(&lines).unwrap().contains(&id));
    } else {
        let plan = preview();
        assert_eq!(apply(&plan,true), Err(crate::pool::managed::State::Waiting));
        assert!(eng.admit_program(cli).is_err());
        assert!(received.try_recv().is_err());
        assert!(!toggle(cli));
        assert!(toggle(if cli == CliKind::Claude { CliKind::Codex } else { CliKind::Claude }));
        if case == "private" {
            assert!(eng.choose_account(cli).is_none(), "an outstanding handoff must prevent automatic selection");
        }
        if case == "ack" || case == "codex" {
            let notice = eng.db.list_inbox("site","api", false).unwrap().into_iter().find(|i| i.id.starts_with("account-mode-")).unwrap();
            let principal = eng.endpoints.get("site","api").unwrap().principal();
            if notice.delivered_at.is_none() {
                eng.db.take_kept("site","api", olo_armada_proto::DeliveryRoad::Typed, |_| true).unwrap();
                eng.account_ack("site","api",&principal);
                assert_eq!(apply(&plan,true), Err(crate::pool::managed::State::Waiting));
            }
            eng.db.confirm_given(std::slice::from_ref(&notice.id)).unwrap();
            eng.account_ack("site","api",&principal);
            if cli == CliKind::Codex {
                assert_eq!(apply(&plan,true), Err(crate::pool::managed::State::Waiting));
                let request = format!("[Olo Agent Armada; id {}]\n{}", notice.id, notice.body);
                let answer = "Handoff\nWork so far: I painted the gate.\nNext steps: Check the latch.";
                let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
                writeln!(file, "{}", json!({"type":"response_item","payload":{"type":"message",
                    "role":"user","content":[{"type":"input_text","text":"Paint the gate."}]}})).unwrap();
                for payload in [
                    json!({"type":"task_started","turn_id":"one"}),
                    json!({"type":"item_completed","turn_id":"one","thread_id":id,
                        "item":{"type":"UserMessage","content":[{"type":"text","text":request}]}}),
                    json!({"type":"item_completed","turn_id":"one","thread_id":id,
                        "item":{"type":"AgentMessage","id":"msg-one","content":[{"type":"Text","text":answer}]}}),
                    json!({"type":"task_complete","turn_id":"one","last_agent_message":answer}),
                ] { writeln!(file, "{}", json!({"type":"event_msg","payload":payload})).unwrap(); }
            }
        } else {
            eng.turn_clock(119_999);
            assert!(eng.mode_stop_offer(&plan).unwrap().is_none());
            eng.turn_clock(1);
            let offer = eng.mode_stop_offer(&plan).unwrap().unwrap();
            assert!(pty.is_alive());
            assert_eq!(offer.missing.len(), 1);
            eng.confirm_mode_stop(&plan,&offer).unwrap();
            assert!(eng.confirm_mode_stop(&plan,&offer).is_err());
        }
        if case == "private" {
            // The copy and its first message survive a missing progress write.
            let sql = rusqlite::Connection::open(eng.db.path()).unwrap();
            sql.execute_batch("CREATE TRIGGER lose_progress BEFORE UPDATE ON daemon_meta
                WHEN NEW.key = 'account-mode-claude' AND json_extract(NEW.value, '$.stopped') = 1
                BEGIN SELECT RAISE(ABORT, 'lost progress'); END;").unwrap();
            assert_eq!(apply(&preview(),true), Err(crate::pool::managed::State::Uncertain));
            assert!(!pty.is_alive());
            assert!(received.try_recv().is_err());
            assert!(eng.admit_program(cli).is_err());
            sql.execute_batch("DROP TRIGGER lose_progress").unwrap();
        }
        // The first begin changed the owner and lost its reply. The next
        // preview must name that exact operation and reuse the handover.
        assert_eq!(apply(&preview(),true), Err(crate::pool::managed::State::Retry), "only the begin reply was lost");
        assert!(!pty.is_alive());
        assert!(eng.admit_program(cli).is_err());
        apply(&preview(),true).unwrap();
    }
    let inbox = eng.db.list_inbox("site","api", false).unwrap();
    assert_eq!(inbox.iter().filter(|i| i.kind == olo_armada_proto::InboxKind::HarnessHandover).count(), 1);
    assert_eq!(inbox.iter().filter(|i| i.id.starts_with("account-mode-")).count(), 1);
    let sent: Vec<_> = received.try_iter().collect();
    assert_eq!(sent.iter().map(|(s,_)|s.as_str()).collect::<Vec<_>>(), ["begin","drain","finish"]);
    assert!(sent.iter().all(|(_,id)| *id == sent[0].1));
    assert!(eng.managed_launch(cli));
    assert!(eng.choose_account(cli).is_some());
    assert!(!toggle(cli));
    let studio = eng.db.get_agent("studio","api").unwrap();
    assert!(studio.lineage.conversation_id.is_none() && studio.manifest.conversation_id.is_none());
    if case == "legacy" { assert!(studio.lineage.left.last().unwrap().plain_copy.is_some()); }
    let back = eng.mode_plan(cli, Mode::TokenPool, 1).unwrap();
    assert!(apply(&back,true).is_err());
    assert!(received.try_recv().is_err());
}
