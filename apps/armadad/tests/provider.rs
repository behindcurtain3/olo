//! A private peer answers the test binary's wire requests. No provider runs.
use olo_armada_proto::{
    CliKind, Request, ResponseData, RpcEnvelope, RpcReply, ServerPush,
    account_login::{self as login, Kind},
    presence::{PRESENT_HEADER, Presenting},
    provider_accounts::{Command as Ask, REVISION, Snapshot},
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::{
        fd::AsRawFd,
        unix::net::{UnixListener, UnixStream},
    },
    process::{Command, Output},
    time::Duration,
};

#[path = "../src/test_dir.rs"]
mod test_dir;

fn fixture() -> Snapshot {
    serde_json::from_value(json!({"revision": REVISION, "programs":[{
        "cli":"codex","mode":"account_pool","phase":"blocked","generation":4,"change_id":"attempt4",
        "counts":{"projects":1,"runs":0,"jobs":0,"pending":0,"paused":1,"missing":0,"stopped":1,"saved":1},
        "next_account":"sam","wake":1800000060000_i64,"expected_reset":1800000000000_i64,
        "reason":"waiting_for_quota","fault":false,"actions":["add","change","retry"],
        "accounts":[{"id":"sam","label":"Sam","active":false,"disabled":false,"sign_in":3,"revision":4,
            "eligibility":"limited","reading":"last_session","windows":[{
                "bucket":"codex","period":"week","remaining":1.01,"source":"rollout","observed":1799999500000_i64,"reset":1800000000000_i64
            }]}]
    }]}))
    .unwrap()
}

fn run(args: &[&str], terminal: Option<File>, mut answer: impl FnMut(&str, UnixStream) + Send) -> Output {
    let dir = test_dir::TestDir::new("providers");
    let sock = dir.join("peer");
    let listener = UnixListener::bind(&sock).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oa"));
    cmd.env_clear()
        .env("HOME", &*dir)
        .env("TMPDIR", &*dir)
        .env("OLO_ARMADA_SOCK", &sock)
        .env("OLO_ARMADA_STATE_DIR", &*dir)
        .env("XDG_RUNTIME_DIR", &*dir)
        .env("USER", "sue")
        .arg("provider")
        .args(args);
    if let Some(tty) = terminal {
        cmd.stdin(tty.try_clone().unwrap()).stderr(tty);
    }
    std::thread::scope(|s| {
        let peer = s.spawn(move || {
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
                let mut line = String::new();
                // Read exactly the line. A login frame can already follow it.
                BufReader::with_capacity(1, &stream).read_line(&mut line).unwrap();
                if line.is_empty() {
                    break;
                }
                answer(line.trim_end(), stream);
            }
        });
        let out = cmd.output().unwrap();
        let _ = UnixStream::connect(sock);
        peer.join().unwrap();
        out
    })
}

fn rpc(line: &str, mut socket: UnixStream, answer: impl FnOnce(Request) -> RpcReply) {
    let env: RpcEnvelope = serde_json::from_str(line).unwrap();
    let mut reply = answer(env.request);
    reply.id = env.id;
    writeln!(socket, "{}", serde_json::to_string(&reply).unwrap()).unwrap();
}

#[test]
fn provider_list_keeps_pi_and_reports_the_account_wake_only_when_supported() {
    for supported in [true, false] {
        let result = run(&["list", "--json"], None, |line, socket| {
            rpc(line, socket, |req| match req {
                Request::ProviderList => RpcReply::ok(
                    1,
                    ResponseData::Providers(
                        serde_json::from_value(json!([{
                            "cli":"pi","display_name":"Pi","supports_pool":true,"use_token_pool":false,
                            "cli_available":true,"direct_signed_in":false
                        }]))
                        .unwrap(),
                    ),
                ),
                Request::ProviderAccounts(Ask::List { revision: REVISION }) if supported => RpcReply::ok(1, ResponseData::ProviderAccounts(fixture())),
                Request::ProviderAccounts(_) => RpcReply::err(1, "invalid_json", "older build"),
                _ => panic!("list asked to change something"),
            });
        });
        assert!(result.status.success());
        let value: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(value["data"]["data"][0]["cli"], "pi");
        if supported {
            let program = &value["account_pool"]["programs"][0];
            assert_eq!(program["wake"], 1800000060000_i64);
            assert_eq!(program["accounts"][0]["windows"][0]["remaining"], 1.01);
            assert_eq!(program["accounts"][0]["reading"], "last_session");
        } else {
            assert!(value.get("account_pool").is_none());
        }
    }
}

#[test]
fn a_preview_cannot_double_as_consent_or_retry_a_different_change() {
    for (args, action) in [
        (&["mode", "codex", "account_pool"][..], "mode"),
        (&["account", "change", "codex", "sam"], "change"),
        (&["account", "stop-now", "codex"], "stop_now"),
        (&["confirm", "codex", "shown"], "confirm"),
        (&["mode", "codex", "--clear-pin", "shown", "p/kim"], "clear_pin"),
        (&["account", "retry", "codex"], "retry"),
    ] {
        let mut requests = Vec::new();
        let out = run(args, None, |line, sock| {
            rpc(line, sock, |req| {
                let Request::ProviderAccounts(command) = req else { panic!("used a legacy command") };
                if matches!(command, Ask::List { .. }) {
                    return RpcReply::ok(1, ResponseData::ProviderAccounts(fixture()));
                }
                let request = serde_json::to_value(command).unwrap();
                requests.push(request.clone());
                if matches!(action, "mode" | "change" | "stop_now") {
                    RpcReply::ok(
                        1,
                        ResponseData::ProviderPreview(
                            serde_json::from_value(json!({
                                "revision":REVISION,"cli":"codex","action":action,"operation":"shown","generation":4,
                                "target":request["target"],"next_account":request["account"],"missing":2,
                                "affected":[{"tree":"p","handle":"kim","jobs":["build"],"running":true,"conflicts":[]}]
                            }))
                            .unwrap(),
                        ),
                    )
                } else {
                    RpcReply::ok(1, ResponseData::Ok)
                }
            })
        });
        assert!(out.status.success());
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["action"], action);
        let text = String::from_utf8(out.stdout).unwrap();
        match action {
            "retry" => assert_eq!(request["operation"], "attempt4"),
            "clear_pin" => assert_eq!((&request["operation"], &request["tree"], &request["handle"]), (&json!("shown"), &json!("p"), &json!("kim"))),
            "confirm" => assert!(request["operation"] == "shown" && request["consent"] == true),
            _ => {
                assert!(text.contains("p/kim") && text.contains("build") && text.contains("shown"));
                if action == "stop_now" {
                    assert!(text.contains("2 missing"))
                }
            }
        }
    }
    let stale = run(&["account", "change", "codex", "sam", "--json"], None, |line, sock| {
        rpc(line, sock, |_| {
            RpcReply::ok(
                1,
                ResponseData::ProviderPreview(
                    serde_json::from_value(json!({
                        "revision":REVISION,"cli":"codex","action":"change","operation":"other","generation":4,
                        "next_account":"kim","affected":[],"missing":0
                    }))
                    .unwrap(),
                ),
            )
        })
    });
    assert!(!stale.status.success(), "oa offered approval for a different account");
    assert!(!String::from_utf8(stale.stdout).unwrap().contains("other"));
    let denied = run(&["account", "change", "codex", "sam", "--json"], None, |line, sock| rpc(line, sock, |_| RpcReply::err(1, "denied", "private peer details")));
    assert!(!denied.status.success());
    let reply: Value = serde_json::from_slice(&denied.stdout).unwrap();
    assert_eq!(reply["error_code"], "denied");
    assert!(!reply.to_string().contains("private peer details"));
}

// Drive a private terminal by its prompts, independently of the JSON pipe.
fn answer_prompt(master: &mut File, prompt: &str, answer: &[u8]) {
    let mut seen = Vec::new();
    while !seen.ends_with(prompt.as_bytes()) {
        let mut fd = libc::pollfd { fd: master.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: fd is one live poll descriptor.
        assert_eq!(unsafe { libc::poll(&mut fd, 1, 30_000) }, 1, "missing prompt {prompt}");
        let mut byte = [0];
        master.read_exact(&mut byte).unwrap();
        seen.push(byte[0]);
        assert!(seen.len() < 4096);
    }
    assert!(!seen.windows(login::KEY_BYTES).any(|b| b == [b'K'; login::KEY_BYTES]));
    master.write_all(answer).unwrap();
}

#[test]
fn adding_an_account_keeps_the_terminal_out_of_json_and_reattaches_before_saving() {
    for cancel in [false, true] {
        let size = libc::winsize { ws_col: 80, ws_row: 24, ws_xpixel: 0, ws_ypixel: 0 };
        let (master, slave) = olo_pty::open(&size).unwrap();
        let mut master = File::from(master);
        let mut presence = None;
        let mut connections = 0;
        let out = run(&["account", "add", "codex", "--json"], Some(File::from(slave)), |line, mut sock| {
            if line.starts_with('{') {
                return rpc(line, sock, |req| {
                    assert!(matches!(req, Request::ProviderAccounts(Ask::List { revision: REVISION })));
                    RpcReply::ok(1, ResponseData::ProviderAccounts(fixture()))
                });
            }
            let (channel, header) = line.split_once(' ').unwrap();
            if channel == PRESENT_HEADER {
                let p: Presenting = serde_json::from_str(header).unwrap();
                assert!(p.scoped_pty && p.ports.version == olo_armada_proto::ports::VERSION);
                assert_eq!(p.user.unwrap().handle, "sue");
                let ticket = ServerPush::Ports { ticket: "fictional-ticket".into(), forwards: vec![] };
                writeln!(sock, "{}", serde_json::to_string(&ticket).unwrap()).unwrap();
                presence = Some(sock);
                return;
            }
            assert_eq!(channel, login::HEADER);
            let login: login::Open = serde_json::from_str(header).unwrap();
            assert!(presence.is_some() && login.ticket == "fictional-ticket" && login.user.handle == "sue" && login.program == CliKind::Codex);
            connections += 1;
            let (action, key) = Kind::read(&sock).unwrap();
            if connections == 1 {
                assert_eq!(action, Kind::Start);
            } else {
                assert_eq!(action, Kind::Attach);
                assert!(key[..] == [b'K'; login::KEY_BYTES]);
            }
            Kind::Key.send(&sock, &[b'K'; login::KEY_BYTES]).unwrap();
            assert_eq!(Kind::read(&sock).unwrap().0, Kind::Size);
            if cancel {
                Kind::Output.send(&sock, b"cancel here").unwrap();
                answer_prompt(&mut master, "cancel here", &[0x1d]);
                assert_eq!(Kind::read(&sock).unwrap().0, Kind::Cancel);
                Kind::NoAccount.send(&sock, &[]).unwrap();
                return;
            }
            if connections == 1 {
                drop(sock);
                answer_prompt(&mut master, "Reattach? [y/N] ", b"y");
                return;
            }
            Kind::Output.send(&sock, b"fictional output").unwrap();
            answer_prompt(&mut master, "fictional output", b"z");
            let (kind, bytes) = Kind::read(&sock).unwrap();
            assert!(kind == Kind::Input && bytes[..] == *b"z");
            for (kind, prompt, response) in [
                (Kind::Exited, "Close and save? [y/N] ", Kind::Close),
                (Kind::SaveFailed, "Retry save? [y/N] ", Kind::Retry),
                (Kind::Standby, "Replace the saved standby sign-in? [y/N] ", Kind::Confirm),
            ] {
                kind.send(&sock, &[]).unwrap();
                answer_prompt(&mut master, prompt, b"y");
                assert_eq!(Kind::read(&sock).unwrap().0, response);
            }
            Kind::Added.send(&sock, &[]).unwrap();
        });
        assert_eq!(out.status.success(), !cancel);
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        if cancel {
            assert_eq!(connections, 1);
            assert_eq!(result["error_code"], "cancelled");
        } else {
            assert_eq!(connections, 2);
            assert_eq!(result, json!({"ok":true,"result":"added"}));
        }
        assert!(out.stderr.is_empty());
    }
    let denied = run(&["account", "add", "codex", "--json"], None, |_, _| panic!("attempted login without a terminal"));
    assert!(!denied.status.success());
}
