use super::*;
use crate::ownership::{Change, Mode, managed::{Run, Writer}};
use std::{fs, io::{ErrorKind, Write}, os::unix::{fs::{MetadataExt, PermissionsExt, symlink}, net::{UnixListener, UnixStream}}};

fn run(account: Target<'_>) -> Run {
    Run { provider: account.provider, generation: account.generation, id: account.id.into(), operation: "0123456789abcdef".into() }
}

fn replace(path: &Path, auth: &Value) {
    write_private(path, &serde_json::to_vec(auth).unwrap()).unwrap();
}

#[test]
#[ignore = "live: a writer interrupted before and after an isolated pool save"]
fn a_restart_recovers_the_last_rotation_without_replaying_it() {
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::a_restart_recovers_the_last_rotation_without_replaying_it", "default");
    }
    let pool = pool();
    SAM.save(&pool, "sam", None, codex(), None).unwrap();
    let writer = Writer::open(&pool, run(SAM)).unwrap();
    let change = Change { provider: SAM.provider, generation: 3, id: "back".into(), target: Mode::TokenPool };
    let root = writer.path();
    let auth = root.join("auth.json");
    let receipt = root.join(".revision");
    let first = fs::read(&receipt).unwrap();
    assert_eq!(fs::metadata(&root).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&auth).unwrap().mode() & 0o777, 0o600);
    assert!(matches!(Writer::open(&pool, run(SAM)), Err(Failure::Busy)));
    assert!(change.begin(&pool).is_err());
    let mut renewed = codex();
    renewed["tokens"]["refresh_token"] = "fictional renewal".into();
    replace(&auth, &renewed);
    drop(writer);
    assert!(change.begin(&pool).is_err(), "an interrupted writer lost its hold");
    let writer = Writer::open(&pool, run(SAM)).unwrap();
    assert!(SAM.read(&pool).unwrap().auth == renewed);
    drop(writer);
    // The store was saved, but the receipt rename did not reach disk.
    write_private(&receipt, &first).unwrap();
    let writer = Writer::open(&pool, run(SAM)).unwrap();
    assert_eq!(SAM.read(&pool).unwrap().revision, 2);
    write_private(&receipt, &first).unwrap();
    replace(&auth, &codex());
    assert_eq!(writer.finish(&pool), Err(Failure::Stale));
    assert!(SAM.read(&pool).unwrap().auth == renewed);
    replace(&auth, &renewed);
    writer.finish(&pool).unwrap();
    drop(writer);
    change.begin(&pool).unwrap();
}

#[test]
#[ignore = "live: an incomplete Claude pair and unsafe paths in a private folder"]
fn a_partial_or_linked_sign_in_holds_the_change() {
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::a_partial_or_linked_sign_in_holds_the_change", "default");
    }
    let pool = pool();
    let (mut creds, profile) = claude();
    ANA.save(&pool, "ana", None, creds.clone(), Some(profile.clone())).unwrap();
    let writer = Writer::open(&pool, run(ANA)).unwrap();
    let auth = writer.path().join(".credentials.json");
    let meta = writer.path().join(".claude.json");
    let personal = std::env::temp_dir().join("personal");
    replace(&personal, &creds);
    creds["claudeAiOauth"]["refreshToken"] = "fictional rotation".into();
    replace(&auth, &creds);
    fs::remove_file(&meta).unwrap();
    assert_eq!(writer.finish(&pool), Err(Failure::Invalid));
    let mut mixed = profile.clone();
    mixed["oauthAccount"]["organizationUuid"] = "other".into();
    replace(&meta, &mixed);
    assert_eq!(writer.finish(&pool), Err(Failure::Invalid));
    replace(&meta, &profile);
    fs::remove_file(&auth).unwrap();
    symlink(&personal, &auth).unwrap();
    assert_eq!(writer.finish(&pool), Err(Failure::Invalid));
    fs::remove_file(&auth).unwrap();
    fs::hard_link(&personal, &auth).unwrap();
    assert_eq!(writer.finish(&pool), Err(Failure::Invalid));
    replace(&auth, &creds);
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(writer.finish(&pool), Err(Failure::Invalid));
    assert_eq!(ANA.read(&pool).unwrap().revision, 1);
    assert!(fs::read(&personal).unwrap() == serde_json::to_vec(&claude().0).unwrap());
    replace(&auth, &creds);
    writer.finish(&pool).unwrap();
    assert!(ANA.read(&pool).unwrap().auth == creds);
}

#[test]
#[ignore = "live: a busy pool store and transient or permanent final save failures"]
fn a_final_save_has_one_retry_and_keeps_the_only_good_files() {
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::a_final_save_has_one_retry_and_keeps_the_only_good_files", "default");
    }
    let pool = pool();
    KIM.save(&pool, "kim", None, agy(), None).unwrap();
    let writer = Writer::open(&pool, run(KIM)).unwrap();
    let auth = writer.path().join(".gemini/antigravity-cli/antigravity-oauth-token");
    let mut next = agy();
    next["token"]["refresh_token"] = "fictional next".into();
    replace(&auth, &next);
    let folder = fs::File::open(olo_xdg::config_dir()).unwrap();
    folder.lock_shared().unwrap();
    assert_eq!(writer.finish(&pool), Err(Failure::Busy));
    drop(folder);
    let held = lock_at(&path().with_extension("lock")).unwrap();
    assert_eq!(writer.finish(&pool), Err(Failure::Busy));
    drop(held);
    let fail = |errors| crate::store::tests::WRITE_ERRORS.with(|v| *v.borrow_mut() = errors);
    fail(vec![ErrorKind::PermissionDenied]);
    assert_eq!(writer.finish(&pool), Err(Failure::Store));
    fail(vec![ErrorKind::Interrupted; 2]);
    assert_eq!(writer.finish(&pool), Err(Failure::Temporary));
    assert!(fs::read(&auth).unwrap() == serde_json::to_vec(&next).unwrap());
    assert_eq!(KIM.read(&pool).unwrap().revision, 1);
    fail(vec![ErrorKind::Interrupted]);
    writer.finish(&pool).unwrap();
    assert!(KIM.read(&pool).unwrap().auth == next);
}

#[test]
#[ignore = "live: only the local daemon can start a managed writer over its private socket"]
fn a_forwarded_request_cannot_install_a_sign_in() {
    let name = "native_tests::writer_tests::a_forwarded_request_cannot_install_a_sign_in";
    let Ok(case) = std::env::var("POOL_TEST_CASE") else {
        for case in ["default", "state", "socket"] {
            isolated(name, case);
        }
        return;
    };
    let root = std::env::temp_dir();
    let addr = root.join("pool.sock");
    let request = json!({"do":"manage","run":run(SAM)});
    let send = |request: &Value| {
        let mut socket = UnixStream::connect(&addr).unwrap();
        writeln!(socket, "{request}").unwrap();
        let line = crate::host::read_said(&socket, HANG_GUARD).unwrap();
        assert!(!line.contains("fictional") && !line.contains("example.invalid"));
        let state = &serde_json::from_str::<Value>(&line).unwrap()["managed"];
        if case == "forward" {
            assert!(state == "incomplete", "the pool did not check the local peer");
        }
        (state == "ok", socket)
    };
    if case == "forward" {
        assert!(!send(&request).0, "a forwarding client acquired a writer");
        assert!(!send(&json!({"do":"native_roster","provider":"codex"})).0, "a forwarding client read the account list");
        assert!(!send(&switch_request()).0, "a forwarding client started an account change");
        assert!(!send(&json!({"do":"check","run":run(SAM)})).0, "a forwarding client acquired a check");
        return;
    }
    let pool = pool();
    SAM.save(&pool, "sam", None, codex(), None).unwrap();
    let daemon = root.join(match case.as_str() {
        "socket" => "named.sock",
        "state" => "own/armadad.sock",
        _ => ".local/state/olo-armada/armadad.sock",
    });
    fs::create_dir_all(daemon.parent().unwrap()).unwrap();
    let _listener = UnixListener::bind(&daemon).unwrap();
    crate::host::serve_at(pool, addr.clone()).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", &format!("store::ownership_tests::{name}")]).env("POOL_TEST_CASE", "forward");
    run_child(&mut child, name);
    let mut extra = request.clone();
    extra["run"]["path"] = "personal".into();
    assert!(!send(&extra).0);
    extra["run"] = request["run"].clone();
    extra["run"]["id"] = "../personal".into();
    assert!(!send(&extra).0);
    assert!(!olo_xdg::config_dir().join("managed").exists());
    let (ok, mut socket) = send(&request);
    assert!(ok);
    socket.write_all(b"F").unwrap();
    assert_eq!(crate::host::read_said(&socket, HANG_GUARD).unwrap(), r#"{"managed":"ok"}"#);
}

#[test]
#[ignore = "live: an ordinary launch after a quota check"]
fn a_run_after_a_check_starts_with_the_renewed_sign_in() {
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::a_run_after_a_check_starts_with_the_renewed_sign_in", "socket");
    }
    let pool = pool();
    SAM.save(&pool, "sam", None, codex(), None).unwrap();
    let run_before = Writer::open(&pool, run(SAM)).unwrap();
    let root = run_before.path();
    run_before.finish(&pool).unwrap();
    drop(run_before);
    let _daemon = UnixListener::bind(std::env::var_os("OLO_ARMADA_SOCK").unwrap()).unwrap();
    let addr = std::env::temp_dir().join("pool.sock");
    crate::host::serve_at(pool.clone(), addr.clone()).unwrap();
    let mut check = UnixStream::connect(&addr).unwrap();
    writeln!(check, "{}", json!({"do":"check","run":run(SAM)})).unwrap();
    assert_eq!(crate::host::read_said(&check, HANG_GUARD).unwrap(), r#"{"managed":"ok"}"#);
    let mut renewal = codex();
    renewal["tokens"]["refresh_token"] = "fictional renewed codex".into();
    let stage = root.parent().unwrap().join(format!(".check-3-{}", SAM.id));
    replace(&stage.join("auth.json"), &renewal);
    check.write_all(b"F").unwrap();
    assert_eq!(crate::host::read_said(&check, HANG_GUARD).unwrap(), r#"{"managed":"ok"}"#);
    let run_after = Writer::open(&pool, run(SAM)).unwrap();
    assert!(fs::read(root.join("auth.json")).unwrap() == serde_json::to_vec(&renewal).unwrap());
    run_after.finish(&pool).unwrap();
    assert_eq!(SAM.active(&pool).unwrap().revision, 2);
}

#[test]
#[ignore = "live: isolated quota writer, crash recovery and next launch"]
fn a_private_check_leaves_the_next_writer_the_last_complete_save() {
    use std::io::Read;
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::a_private_check_leaves_the_next_writer_the_last_complete_save", "socket");
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let pool = pool_with_listener(&listener);
    let addr = std::env::temp_dir().join("pool.sock");
    let _daemon = UnixListener::bind(std::env::var_os("OLO_ARMADA_SOCK").unwrap()).unwrap();
    crate::host::serve_at(pool.clone(), addr.clone()).unwrap();
    let send = |request: Value| {
        let mut s = UnixStream::connect(&addr).unwrap();
        s.set_read_timeout(Some(HANG_GUARD)).unwrap();
        writeln!(s, "{request}").unwrap();
        s
    };
    let reply = |s: &UnixStream, state: &str| {
        let line = crate::host::read_said(s, HANG_GUARD).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert!(response == json!({"managed":state}), "expected {state}");
    };
    let check = |account, state| {
        let s = send(json!({"do":"check","run":run(account)}));
        reply(&s, state);
        s
    };
    let end = |mut s: UnixStream| {
        s.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(s.read(&mut [0]).unwrap(), 0);
    };
    let standby = Target { id: "0000000000000006", ..KIM };
    KIM.save(&pool, "kim", None, agy(), None).unwrap();
    let mut ana = agy();
    ana["id_token_email"] = "ana@example.invalid".into();
    ana["token"]["refresh_token"] = "fictional spare".into();
    standby.save(&pool, "ana", None, ana.clone(), None).unwrap();
    assert!(matches!(Writer::open(&pool, run(standby)), Err(Failure::Stale)));
    let active = Writer::open(&pool, run(KIM)).unwrap();
    let file = ".gemini/antigravity-cli/antigravity-oauth-token";
    let root = active.path();
    let folder = root.parent().unwrap();
    let stage = |account: Target<'_>| folder.join(format!(".check-3-{}", account.id));
    fs::write(root.join("conversation"), "fictional transcript").unwrap();
    end(check(standby, "busy"));
    active.finish(&pool).unwrap();
    drop(active);
    let login = || send(json!({"do":"login","provider":"agy","operation":"0000000000000007"}));
    let mut signing = login();
    signing.read_exact(&mut [0]).unwrap();
    end(check(KIM, "busy"));
    end(signing);
    let mut s = check(standby, "ok");
    assert!(matches!(Writer::open(&pool, run(KIM)), Err(Failure::Busy)));
    let mut blocked = login();
    let mut code = [0];
    blocked.read_exact(&mut code).unwrap();
    assert_eq!(code, [b'N']);
    end(blocked);
    ana["token"]["refresh_token"] = "fictional renewed spare".into();
    replace(&stage(standby).join(file), &ana);
    let busy = lock_at(&path().with_extension("lock")).unwrap();
    s.write_all(b"S").unwrap();
    reply(&s, "busy");
    drop(busy);
    s.write_all(b"S").unwrap();
    reply(&s, "ok");
    assert!(standby.read(&pool).unwrap().auth == ana);
    end(s);
    assert!(matches!(Writer::open(&pool, run(KIM)), Err(Failure::Stale)));
    let mut retry = check(standby, "recover");
    retry.write_all(b"F").unwrap();
    reply(&retry, "ok");
    end(retry);
    assert!(!stage(standby).exists());
    assert_eq!(standby.read(&pool).unwrap().revision, 2);
    assert!(standby.active(&pool).is_err());
    assert!(KIM.active(&pool).unwrap().auth == agy());
    let original = fs::read(root.join(file)).unwrap();
    let revision = fs::read(root.join(".revision")).unwrap();
    let mut s = check(KIM, "ok");
    assert!(!stage(KIM).join("conversation").exists());
    let mut renewed = agy();
    renewed["token"]["refresh_token"] = "fictional renewed active".into();
    replace(&stage(KIM).join(file), &renewed);
    s.write_all(b"S").unwrap();
    reply(&s, "ok");
    assert!(KIM.active(&pool).unwrap().auth == renewed);
    end(s);
    // An unrelated edit must survive an interrupted reconciliation.
    let mut edited = agy();
    edited["token"]["refresh_token"] = "fictional independent edit".into();
    replace(&root.join(file), &edited);
    let mut retry = check(KIM, "recover");
    retry.write_all(b"F").unwrap();
    let repair = |s: &UnixStream, kind: &str| {
        let line = crate::host::read_said(s, HANG_GUARD).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert!(response == json!({"managed":"conflict","id":KIM.id,"generation":3,"repair":kind}));
    };
    let copy = root.join(format!("{file}.before-check"));
    repair(&retry, "auth");
    assert!(fs::read(&copy).unwrap() == original);
    assert_eq!(fs::metadata(&copy).unwrap().mode() & 0o777, 0o600);
    end(retry);
    assert!(fs::read(root.join(file)).unwrap() == serde_json::to_vec(&edited).unwrap());
    // An ordinary launch can finish the abandoned check without starting
    // another one. The owner comes from the marker, even on a standby.
    let recover = || {
        let mut s = send(json!({"do":"manage","run":run(KIM)}));
        let line = crate::host::read_said(&s, HANG_GUARD).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert!(response == json!({"managed":"conflict","id":KIM.id,"generation":3,"recover":true}));
        s.write_all(b"F").unwrap();
        s
    };
    let retry = recover();
    repair(&retry, "auth");
    end(retry);
    fs::rename(copy, root.join(file)).unwrap();
    fs::write(root.join(".revision"), "independent edit").unwrap();
    let retry = recover();
    repair(&retry, "revision");
    end(retry);
    assert!(fs::read(root.join(".revision.before-check")).unwrap() == revision);
    fs::rename(root.join(".revision.before-check"), root.join(".revision")).unwrap();
    // Simulate a crash after the restored file but before its revision.
    replace(&root.join(file), &renewed);
    let mut retry = check(KIM, "recover");
    retry.write_all(b"F").unwrap();
    reply(&retry, "ok");
    end(retry);
    assert!(!stage(KIM).exists());
    let next = Writer::open(&pool, run(KIM)).unwrap();
    assert_eq!(KIM.active(&pool).unwrap().revision, 2);
    assert!(KIM.active(&pool).unwrap().auth == renewed);
    assert_eq!(fs::read_to_string(next.path().join("conversation")).unwrap(), "fictional transcript");
    next.finish(&pool).unwrap();
    listener.set_nonblocking(true).unwrap();
    assert!(matches!(listener.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
}

#[test]
#[ignore = "live: add and replace through the host's private daemon socket"]
fn adding_or_replacing_does_not_move_a_running_conversation() {
    use std::io::Read;
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::adding_or_replacing_does_not_move_a_running_conversation", "socket");
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let pool = pool_with_listener(&listener);
    let addr = std::env::temp_dir().join("pool.sock");
    let _daemon = UnixListener::bind(std::env::var_os("OLO_ARMADA_SOCK").unwrap()).unwrap();
    crate::host::serve_at(pool.clone(), addr.clone()).unwrap();
    let send = |request: Value| {
        let mut s = UnixStream::connect(&addr).unwrap();
        s.set_read_timeout(Some(HANG_GUARD)).unwrap();
        writeln!(s, "{request}").unwrap();
        s
    };
    let step = |s: &mut UnixStream, command: &[u8], answer: u8| {
        s.write_all(command).unwrap();
        let mut response = [0];
        s.read_exact(&mut response).unwrap();
        assert_eq!(response, [answer]);
    };
    let end = |mut s: UnixStream| {
        s.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(s.read(&mut [0]).unwrap(), 0);
    };
    let roster = || {
        let socket = send(json!({"do":"native_roster","provider":"agy"}));
        let line = crate::host::read_said(&socket, HANG_GUARD).unwrap();
        assert!(!line.contains("fictional") && !line.contains("example.invalid"));
        serde_json::from_str::<Value>(&line).unwrap()
    };
    assert!(roster() == json!({"managed":"ok","generation":3,"active":null,"accounts":[]}));
    let folder = olo_xdg::config_dir().join("managed/agy");
    let token = ".gemini/antigravity-cli/antigravity-oauth-token";
    let stage = |id: &str| folder.join(format!(".login-{id}"));
    let start = |id: &str| send(json!({"do":"login","provider":"agy","operation":id}));
    let login = |id: &str, auth: &Value| {
        let mut s = start(id);
        step(&mut s, b"", b'O');
        let path = stage(id).join(token);
        assert!(!path.exists());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for dir in [path.parent().unwrap(), path.parent().unwrap().parent().unwrap()] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        replace(&path, auth);
        s
    };
    let changing = fs::File::open(olo_xdg::config_dir()).unwrap();
    changing.try_lock().unwrap();
    let mut blocked = start(KIM.id);
    step(&mut blocked, b"", b'N');
    end(blocked);
    drop(changing);
    // A directory where the receipt belongs makes the rename fail.
    // Disconnect before Retry and inspect the home before the next open.
    let failed = "0000000000000010";
    let mut saving = login(failed, &agy());
    let receipt = folder.join(".pending-login");
    fs::create_dir(&receipt).unwrap();
    step(&mut saving, b"C", b'R');
    end(saving);
    let after_failure = stage(failed).exists();
    fs::remove_dir(&receipt).unwrap();
    let mut first = login(KIM.id, &agy());
    assert!(KIM.active(&pool).is_err());
    step(&mut first, b"C", b'A');
    // Drop the connection without acknowledging the save.
    end(first);
    // A crash can leave a second home with no receipt. Clean up only
    // that home, even when the next open needs a pending sign-in.
    let orphan = stage("0000000000000011");
    fs::create_dir_all(orphan.join(token).parent().unwrap()).unwrap();
    replace(&orphan.join(token), &agy());
    let mut lost = start("000000000000000e");
    step(&mut lost, b"", b'R');
    assert_eq!((after_failure, orphan.exists(), stage(KIM.id).join(token).exists()), (false, false, true),
        "folders after a failed receipt write, a crash and a pending save");
    step(&mut lost, b"R", b'A');
    lost.write_all(b"D").unwrap();
    end(lost);
    assert_eq!(KIM.active(&pool).unwrap().revision, 1);
    assert!(KIM.active(&pool).unwrap().auth == agy());
    let mut duplicate = login("0000000000000004", &agy());
    step(&mut duplicate, b"C", b'=');
    end(duplicate);
    let mut run_socket = send(json!({"do":"manage","run":run(KIM)}));
    let saved = |s: &UnixStream| assert_eq!(crate::host::read_said(s, HANG_GUARD).unwrap(), r#"{"managed":"ok"}"#);
    saved(&run_socket);
    let active = folder.join(format!("3-{}", KIM.id));
    let transcript = active.join("kim.txt");
    fs::write(&transcript, "Kim is still working").unwrap();
    let mut rotated = agy();
    rotated["token"]["refresh_token"] = "fictional rotation".into();
    replace(&active.join(token), &rotated);
    let mut live = login("0000000000000005", &agy());
    assert!(KIM.active(&pool).unwrap().auth == rotated);
    step(&mut live, b"C", b'B');
    end(live);
    // The newer account sorts first by ID. Equal quota must still favour the first one saved.
    let standby = Target { id: "0000000000000002", ..KIM };
    let mut ana = agy();
    ana["id_token_email"] = "ana@example.invalid".into();
    ana["token"]["refresh_token"] = "fictional spare".into();
    let mut add = login(standby.id, &ana);
    let held = lock_at(&path().with_extension("lock")).unwrap();
    step(&mut add, b"C", b'R');
    end(add);
    drop(held);
    assert!(standby.read(&pool).is_err());
    assert!(stage(standby.id).join(token).exists());
    let mut retry = start("0000000000000007");
    step(&mut retry, b"", b'R');
    step(&mut retry, b"R", b'A');
    retry.write_all(b"D").unwrap();
    end(retry);
    assert!(!stage(standby.id).exists());
    assert!(standby.active(&pool).is_err());
    assert_eq!(standby.read(&pool).unwrap().revision, 1);
    let disable = send(json!({"do":"native_availability", "revision":1, "provider":"agy",
        "generation":3, "account":{"id":standby.id, "sign_in":1, "revision":1}, "enabled":false}));
    let line = crate::host::read_said(&disable, HANG_GUARD).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["managed"], "ok");
    ana["token"]["refresh_token"] = "fictional replacement".into();
    let mut decline = login("0000000000000008", &ana);
    step(&mut decline, b"C", b'?');
    decline.write_all(b"X").unwrap();
    end(decline);
    let previous = standby.read(&pool).unwrap();
    assert_eq!(previous.revision, 1);
    let mut stale = login("0000000000000009", &ana);
    step(&mut stale, b"C", b'?');
    standby.save(&pool, "another save", Some(&previous), previous.auth.clone(), None).unwrap();
    step(&mut stale, b"Y", b'N');
    end(stale);
    assert!(standby.read(&pool).unwrap().auth == previous.auth);
    let mut changed = login("000000000000000c", &ana);
    step(&mut changed, b"C", b'?');
    replace(&stage("000000000000000c").join(token), &agy());
    step(&mut changed, b"Y", b'N');
    end(changed);
    assert!(standby.read(&pool).unwrap().auth == previous.auth);
    let mut confirm = login("000000000000000a", &ana);
    step(&mut confirm, b"C", b'?');
    step(&mut confirm, b"Y", b'A');
    confirm.write_all(b"D").unwrap();
    end(confirm);
    assert!(standby.read(&pool).unwrap().auth == ana);
    assert_eq!(standby.read(&pool).unwrap().revision, 3);
    let directory = send(json!({"do":"native_directory", "revision":1, "provider":"agy"}));
    let line = crate::host::read_said(&directory, HANG_GUARD).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["accounts"][1]["disabled"], true);
    // Kim renewed the same sign-in. Ana confirmed a different one after a renewal.
    assert!(roster() == json!({"managed":"ok","generation":3,"active":KIM.id,"accounts":[
        {"id":KIM.id,"sign_in":1,"revision":2},
        {"id":standby.id,"sign_in":3,"revision":3}
    ]}));
    assert!(KIM.active(&pool).unwrap().auth == rotated);
    assert_eq!(fs::read_to_string(transcript).unwrap(), "Kim is still working");
    run_socket.write_all(b"F").unwrap();
    saved(&run_socket);
    end(run_socket);
    let mut incomplete = start("000000000000000b");
    step(&mut incomplete, b"", b'O');
    step(&mut incomplete, b"C", b'N');
    end(incomplete);
    assert!(!stage("000000000000000b").exists());
    let operation = "000000000000000d";
    let mut claude_login = send(json!({"do":"login","provider":"claude","operation":operation}));
    step(&mut claude_login, b"", b'O');
    let claude_home = olo_xdg::config_dir().join("managed/claude").join(format!(".login-{operation}")).join(".claude");
    let (auth, mut info) = claude();
    info["oauthAccount"]["organizationUuid"] = "another".into();
    replace(&claude_home.join(".credentials.json"), &auth);
    replace(&claude_home.join(".claude.json"), &info);
    step(&mut claude_login, b"C", b'N');
    end(claude_login);
    assert!(Target { id: operation, ..ANA }.read(&pool).is_err());
    let mut codex_login = send(json!({"do":"login","provider":"codex","operation":operation}));
    step(&mut codex_login, b"", b'O');
    let codex_home = olo_xdg::config_dir().join("managed/codex").join(format!(".login-{operation}")).join(".codex");
    replace(&codex_home.join("auth.json"), &codex());
    step(&mut codex_login, b"C", b'A');
    codex_login.write_all(b"D").unwrap();
    end(codex_login);
    assert!(Target { id: operation, ..SAM }.active(&pool).unwrap().auth == codex());
    listener.set_nonblocking(true).unwrap();
    assert!(matches!(listener.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
}

const OTHER: Target = Target { id: "0000000000000009", ..KIM };

fn switch_request() -> Value {
    json!({"do":"native_switch","change":{
        "provider":"agy","operation":"000000000000000a","generation":3,
        "from":{"id":KIM.id,"sign_in":1,"revision":1},
        "to":{"id":OTHER.id,"sign_in":1,"revision":1}
    }})
}

fn two_accounts(pool: &Shared) -> Value {
    let mut ana = agy();
    ana["id_token_email"] = "ana@example.invalid".into();
    ana["token"]["refresh_token"] = "fictional spare".into();
    KIM.save(pool, "kim", None, agy(), None).unwrap();
    OTHER.save(pool, "ana", None, ana.clone(), None).unwrap();
    ana
}

#[test]
#[ignore = "live: private account change under the real writer lease"]
fn only_the_staged_generation_can_replace_the_active_account() {
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::only_the_staged_generation_can_replace_the_active_account", "socket");
    }
    let pool = pool();
    let ana = two_accounts(&pool);
    let writer = Writer::open(&pool, run(KIM)).unwrap();
    let old = writer.path();
    fs::write(old.join("history"), "Kim's earlier conversation").unwrap();
    let new = old.with_file_name(format!("4-{}", OTHER.id));
    let token = ".gemini/antigravity-cli/antigravity-oauth-token";
    let _daemon = UnixListener::bind(std::env::var_os("OLO_ARMADA_SOCK").unwrap()).unwrap();
    let addr = std::env::temp_dir().join("pool.sock");
    crate::host::serve_at(pool.clone(), addr.clone()).unwrap();
    let ask = |change: &Value, state: &str| {
        let mut stream = UnixStream::connect(&addr).unwrap();
        writeln!(stream, "{change}").unwrap();
        let reply = crate::host::read_said(&stream, HANG_GUARD).unwrap();
        assert!(!reply.contains("fictional") && !reply.contains("example.invalid"));
        assert!(serde_json::from_str::<Value>(&reply).unwrap()["managed"] == state, "expected {state}");
        stream
    };
    let change = switch_request();
    drop(ask(&change, "busy"));
    writer.finish(&pool).unwrap();
    drop(writer);
    for field in ["sign_in", "revision"] {
        for side in ["from", "to"] {
            let mut stale = change.clone();
            stale["change"][side][field] = 2.into();
            drop(ask(&stale, "conflict"));
        }
    }
    assert!(!new.exists());
    let mut installing = ask(&change, "staged");
    assert!(matches!(Writer::open(&pool, run(KIM)), Err(Failure::Busy)));
    assert!(ownership_bytes()["programs"]["agy"]["native"]["active"] == KIM.id);
    assert!(!new.join("history").exists());
    assert_eq!(fs::metadata(&new).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(new.join(token)).unwrap().mode() & 0o777, 0o600);
    assert!(fs::read(new.join(token)).unwrap() == serde_json::to_vec(&ana).unwrap());
    drop(ask(&change, "busy"));
    installing.write_all(b"P").unwrap();
    assert!(crate::host::read_said(&installing, HANG_GUARD).unwrap().contains("\"ok\""));
    drop(ask(&change, "ok"));
    assert!(!old.join(token).exists());
    assert_eq!(fs::read_to_string(old.join("history")).unwrap(), "Kim's earlier conversation");
    assert!(KIM.active(&pool).is_err());
    let next = Target { generation: 4, ..OTHER };
    assert!(next.active(&pool).unwrap().auth == ana);
    let next_writer = Writer::open(&pool, run(next)).unwrap();
    assert_eq!(next_writer.path(), new);
    next_writer.finish(&pool).unwrap();
}

#[test]
#[ignore = "live: reopen a private pool across each side of the active pointer write"]
fn a_restart_checks_the_pointer_before_retiring_the_old_files() {
    use crate::ownership::managed::Installation;
    let name = "native_tests::writer_tests::a_restart_checks_the_pointer_before_retiring_the_old_files";
    let Ok(case) = std::env::var("POOL_TEST_CASE") else { return isolated(name, "default") };
    let next = Target { generation: 4, ..OTHER };
    let install = || Installation::open(serde_json::from_value(switch_request()["change"].clone()).unwrap()).unwrap();
    let fail_write = || crate::store::tests::WRITE_ERRORS.with(|errors| errors.borrow_mut().push(ErrorKind::PermissionDenied));
    let restart = |case: &str| {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--ignored", "--exact", &format!("store::ownership_tests::{name}")]).env("POOL_TEST_CASE", case);
        run_child(&mut child, name);
    };
    let token = ".gemini/antigravity-cli/antigravity-oauth-token";
    let program = olo_xdg::config_dir().join("managed/agy");
    let old = program.join(format!("3-{}", KIM.id)).join(token);
    let new = program.join(format!("4-{}", OTHER.id)).join(token);
    if case == "default" {
        let pool = pool();
        two_accounts(&pool);
        let writer = Writer::open(&pool, run(KIM)).unwrap();
        writer.finish(&pool).unwrap();
        drop(writer);
        assert!(install().prepare(&pool).unwrap());
        assert!(old.exists() && new.exists());
        write_private(&new.with_file_name("settings.json"), b"{}").unwrap();
        drop(pool);
        return restart("unpublished");
    }
    let (store, saved) = Store::open().unwrap();
    let pool = open(store, saved);
    assert!(Writer::open(&pool, run(KIM)).is_err());
    assert!(Writer::open(&pool, run(next)).is_err());
    let step = install();
    match case.as_str() {
        "unpublished" => {
            assert!(step.prepare(&pool).unwrap());
            assert!(!new.with_file_name("settings.json").exists());
            let before = ownership_bytes();
            fail_write();
            assert!(matches!(step.publish(&pool), Err(Failure::Store)));
            assert!(ownership_bytes() == before && old.exists());
            step.publish(&pool).unwrap();
            assert!(ownership_bytes()["programs"]["agy"]["native"]["active"] == OTHER.id);
            assert!(old.exists());
            drop(step);
            drop(pool);
            restart("published");
        }
        "published" => {
            let original = fs::read(&new).unwrap();
            replace(&new, &agy());
            assert!(matches!(step.prepare(&pool), Err(Failure::Stale)));
            let row = &ownership_bytes()["programs"]["agy"];
            assert!(row["generation"] == 3 && row["native"]["active"] == KIM.id);
            assert!(old.exists() && fs::read(&new).unwrap() != original);
            assert!(step.prepare(&pool).is_err());
            write_private(&new, &original).unwrap();
            assert!(step.prepare(&pool).unwrap());
            step.publish(&pool).unwrap();
            step.verify(&pool).unwrap();
            fail_write();
            assert!(matches!(step.retire(&pool), Err(Failure::Store)));
            assert!(!old.exists() && new.exists());
            drop(step);
            drop(pool);
            restart("retired");
        }
        "retired" => {
            assert!(!step.prepare(&pool).unwrap());
            let done = ownership_bytes();
            assert!(!step.prepare(&pool).unwrap());
            assert!(done == ownership_bytes() && !old.exists());
            drop(step);
            let writer = Writer::open(&pool, run(next)).unwrap();
            writer.finish(&pool).unwrap();
        }
        _ => unreachable!(),
    }
}

#[test]
#[ignore = "live: an independent edit in a private managed folder"]
fn a_staged_change_cannot_publish_over_an_independent_edit() {
    use crate::ownership::managed::Installation;
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::a_staged_change_cannot_publish_over_an_independent_edit", "default");
    }
    let pool = pool();
    two_accounts(&pool);
    let writer = Writer::open(&pool, run(KIM)).unwrap();
    let old = writer.path();
    writer.finish(&pool).unwrap();
    drop(writer);
    let next = old.with_file_name(format!("4-{}", OTHER.id));
    let change = switch_request()["change"].clone();
    let install = Installation::open(serde_json::from_value(change.clone()).unwrap()).unwrap();
    let missing = old.with_extension("moved");
    fs::rename(&old, &missing).unwrap();
    assert!(install.prepare(&pool).is_err());
    assert!(!next.exists());
    fs::rename(&missing, &old).unwrap();
    assert!(install.prepare(&pool).unwrap());
    let staged = ownership_bytes();
    let settings = next.join(".gemini/antigravity-cli/settings.json");
    symlink(old.join(".revision"), &settings).unwrap();
    assert!(install.publish(&pool).is_err());
    fs::remove_file(&settings).unwrap();
    let moved = next.with_extension("elsewhere");
    fs::rename(&next, &moved).unwrap();
    fs::create_dir(&next).unwrap();
    fs::set_permissions(&next, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(install.publish(&pool), Err(Failure::Stale)));
    fs::remove_dir(&next).unwrap();
    fs::rename(&moved, &next).unwrap();
    let token = old.join(".gemini/antigravity-cli/antigravity-oauth-token");
    let mut rotated = agy();
    rotated["token"]["refresh_token"] = "fictional renewal".into();
    replace(&token, &rotated);
    assert!(matches!(install.publish(&pool), Err(Failure::Stale)));
    drop(install);
    let mut other = change;
    other["operation"] = "000000000000000e".into();
    let another = Installation::open(serde_json::from_value(other).unwrap()).unwrap();
    assert!(matches!(another.prepare(&pool), Err(Failure::Stale)));
    assert!(ownership_bytes() == staged);
    assert!(fs::read(token).unwrap() == serde_json::to_vec(&rotated).unwrap());
}

#[test]
#[ignore = "live: only the private daemon may transfer ownership of one program"]
fn only_the_same_change_can_finish_the_private_drain() {
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::only_the_same_change_can_finish_the_private_drain", "socket");
    }
    let store = fixture("default");
    let pool = open(store, Saved::default());
    let addr = std::env::temp_dir().join("pool.sock");
    crate::host::serve_at(pool.clone(), addr.clone()).unwrap();
    let peer = |step: &str, operation: &str, revision, generation, target: &str| {
        let mut stream = UnixStream::connect(&addr).unwrap();
        stream.set_read_timeout(Some(HANG_GUARD)).unwrap();
        let ask = json!({"do":"ownership","provider":"codex","step":step,"revision":revision,
            "generation":generation,"target":target,"operation":operation});
        writeln!(stream,"{ask}").unwrap();
        serde_json::from_str::<Value>(&crate::host::read_said(&stream, HANG_GUARD).unwrap()).unwrap()
    };
    let request = |step: &str, operation: &str| peer(step, operation, 1, 0, "account_pool");
    let first = "0000000000000001";
    let other = "0000000000000002";
    assert_ne!(request("begin", first)["managed"], "ok");
    let _daemon = UnixListener::bind(std::env::var_os("OLO_ARMADA_SOCK").unwrap()).unwrap();
    assert_ne!(peer("begin", first, 2, 0, "account_pool")["managed"], "ok");
    let stream = ownership::admit(Provider::Codex).unwrap();
    assert_eq!(request("inspect", first)["mode"], "token_pool");
    for _ in 0..2 {
        let held = request("begin", first);
        assert_eq!(held["generation"], 1);
        assert_eq!(held["pending"], first);
        assert!(ownership::admit(Provider::Codex).is_err());
        assert!(ownership::admit(Provider::Claude).is_ok());
    }
    assert_ne!(request("begin", other)["managed"], "ok");
    assert_eq!(request("finish", first)["managed"], "busy");
    drop(stream);
    assert_ne!(request("finish", other)["managed"], "ok");
    assert_eq!(request("drain", first)["busy"], false);
    let saved = request("finish", first);
    assert_eq!(saved["mode"], "account_pool");
    assert_eq!(saved["generation"], 1);
    assert!(saved["pending"].is_null());
    assert_eq!(saved, request("inspect", first));
    assert_ne!(request("begin", other)["managed"], "ok");
    assert!(ownership::admit(Provider::Codex).is_err());
    assert_ne!(peer("begin", other, 1, 1, "token_pool")["managed"], "ok");
    assert_eq!(saved, request("inspect", first), "a missing proxy sign-in stranded the reverse change");
}

#[test]
#[ignore = "live: redacted directory and standby eligibility on a private pool socket"]
fn a_disabled_standby_cannot_take_over_from_an_older_preview() {
    if std::env::var_os("POOL_TEST_CASE").is_none() {
        return isolated("native_tests::writer_tests::a_disabled_standby_cannot_take_over_from_an_older_preview", "socket");
    }
    let pool = pool();
    two_accounts(&pool);
    let writer = Writer::open(&pool, run(KIM)).unwrap();
    writer.finish(&pool).unwrap();
    drop(writer);
    SAM.save(&pool, "sam", None, codex(), None).unwrap();
    let (auth, profile) = claude();
    ANA.save(&pool, "claude-ana", None, auth, Some(profile)).unwrap();
    let addr = std::env::temp_dir().join("pool.sock");
    crate::host::serve_at(pool.clone(), addr.clone()).unwrap();
    let ask = |req: Value| {
        let mut stream = UnixStream::connect(&addr).unwrap();
        writeln!(stream, "{req}").unwrap();
        let line = crate::host::read_said(&stream, HANG_GUARD).unwrap();
        assert!(!["fictional", "tokens", "refresh_token", "metadata", "workspaceRole"].iter().any(|key| line.contains(key)));
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let list = |provider| ask(json!({"do":"native_directory","provider":provider,"revision":1}));
    assert_ne!(list("agy")["managed"], "ok");
    let _daemon = UnixListener::bind(std::env::var_os("OLO_ARMADA_SOCK").unwrap()).unwrap();
    let original = list("agy");
    assert_eq!(original["accounts"][1]["label"], "ana@example.invalid");
    assert_eq!(list("claude")["accounts"][0]["label"], "ana@example.invalid");
    assert_eq!(list("codex")["accounts"][0]["label"], "sam@example.invalid");
    let legacy = || ask(json!({"do":"native_roster","provider":"agy"}));
    let old = legacy();
    let toggle = |id, generation, sign_in, revision, enabled| ask(json!({"do":"native_availability",
        "provider":"agy","revision":1,"generation":generation,"enabled":enabled,
        "account":{"id":id,"sign_in":sign_in,"revision":revision}}));
    for (id, generation, sign_in, revision) in [(KIM.id,3,1,1),(OTHER.id,4,1,1),(OTHER.id,3,2,1),(OTHER.id,3,1,2)] {
        assert_ne!(toggle(id, generation, sign_in, revision, false)["managed"], "ok");
    }
    assert_eq!(list("agy"), original);
    assert_eq!(toggle(OTHER.id,3,1,1,false)["managed"], "ok");
    assert_eq!(list("agy")["accounts"][1]["disabled"], true);
    assert_eq!(legacy(), old);
    assert_eq!(ask(switch_request())["managed"], "conflict");
    assert_eq!(toggle(OTHER.id,3,1,1,true)["managed"], "ok");
    assert_eq!(list("agy"), original);
    assert_eq!(ask(switch_request())["managed"], "staged");
}
