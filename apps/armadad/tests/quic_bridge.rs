//! The bridges an app starts over SSH: each is told its person in its first line of input,
//! never on its command line, and serves nothing without it; the QUIC bridge ends with that
//! SSH channel, and the largest reply a person's app is sent crosses it whole; a person's
//! presence channel is the SSH account's person whatever the app says.

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../src/test_dir.rs"]
mod test_dir;

/// The hello an app writes first to a bridge it starts (`olo_armada_proto::bridge`).
fn hello(handle: &str, email: &str, name: &str, key_fp: Option<&str>) -> String {
    olo_armada_proto::bridge::BridgeHello { handle: handle.into(), email: email.into(), name: name.into(), key_fp: key_fp.map(str::to_owned), writer: None }.line()
}

/// `olo-armadad bridge rpc` is told its person in its first line of input, as the flags of
/// `stdio-bridge` told it and nothing more: a request is passed on as theirs, known by the
/// key's fingerprint it says (as `--key-fp`), whatever the hello claims of how they are
/// known and whoever the request says it is from; a second hello is a request it reads as
/// none, never a new person. Without a hello it serves nothing and ends, exit 2, in words:
/// its input ended, a first line that isn't one, one longer than a hello's 4 KiB, or none
/// within 10 s (each would otherwise have served no one, or held a process on the host
/// for good).
#[test]
fn a_bridge_is_told_its_person_in_its_first_line_and_serves_nothing_without_it() {
    use std::os::unix::net::UnixListener;
    let dir = test_dir::TestDir::new("hello");
    let sock = dir.join("d.sock");
    let daemon = UnixListener::bind(&sock).unwrap();
    let bridge = |input: Option<&[u8]>| {
        let mut started = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
            .args(["bridge", "rpc", "--sock"])
            .arg(&sock)
            .env("HOME", &*dir)
            .env_remove("OLO_ARMADA_KEY_FP")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(bytes) = input {
            let mut app = started.stdin.take().unwrap();
            app.write_all(bytes).unwrap();
        }
        started
    };
    // (Those refused first, all at once: the one given nothing, its input held open,
    // takes the 10 s.)
    let mut silent = bridge(None);
    let held_open = silent.stdin.take();
    let refused = [
        ("its input ended", "its input ended", bridge(Some(b""))),
        ("a first line that isn't a hello", "isn’t", bridge(Some(b"{\"id\":1}\n"))),
        ("a first line past 4 KiB", "longer than", bridge(Some(format!("OLO-ARMADA-BRIDGE {{\"handle\":\"{}\"}}\n", "s".repeat(4096)).as_bytes()))),
        ("no line within 10 s", "within 10 s", silent),
    ];
    for (what, words, child) in refused {
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{what}: {said}");
        assert!(said.contains(words) && said.contains("nothing served") && out.stdout.is_empty(), "{what}: {said}");
    }
    drop(held_open);
    daemon.set_nonblocking(true).unwrap();
    assert!(daemon.accept().is_err(), "a bridge with no hello reached the daemon");
    daemon.set_nonblocking(false).unwrap();

    use olo_armada_proto::{AuthLevel, CallerContext, Request, RpcEnvelope, UserIdentity};
    let ana = UserIdentity { handle: "ana".into(), email: "ana@example.com".into(), display_name: "Ana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
    let envelope = |id: u64| RpcEnvelope { id, caller: CallerContext { user: Some(ana.clone()), ..Default::default() }, request: Request::TreeList }.line().unwrap();
    let claims = r#"OLO-ARMADA-BRIDGE {"handle":"sam","email":"sam@example.com","name":"Sam","key_fp":"SHA256:samfp","auth_level":{"kind":"local_peer","uid":0},"verified":true}"#;
    let second = hello("eve", "eve@example.com", "Eve", None);
    let mut child = bridge(Some(format!("{claims}\n{}\n{second}{}\n", envelope(1), envelope(2)).as_bytes()));
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut answered = Vec::new();
    // (Each request passed on within 10 s, or the test fails saying so: it waited for good
    // where the bridge refused what it was given.)
    daemon.set_nonblocking(true).unwrap();
    for id in [1, 2] {
        let until = Instant::now() + Duration::from_secs(10);
        let held = loop {
            match daemon.accept() {
                Ok((held, _)) => break held,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => panic!("request {id} never reached the daemon (10 s): {e}"),
            }
        };
        held.set_nonblocking(false).unwrap();
        held.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut asked = String::new();
        BufReader::new(held.try_clone().unwrap()).read_line(&mut asked).unwrap();
        let asked: RpcEnvelope = serde_json::from_str(&asked).unwrap_or_else(|e| panic!("request {id} passed on isn't an envelope ({e}): {asked}"));
        assert_eq!(asked.id, id);
        let user = asked.caller.user.as_ref().map(|u| (u.handle.as_str(), u.display_name.as_str(), &u.auth_level));
        assert_eq!(
            user,
            Some(("sam", "Sam", &AuthLevel::VerifiedKey { fingerprint: "SHA256:samfp".into() })),
            "request {id} isn't the hello's person, known as its flags would know them: {:?}",
            asked.caller
        );
        writeln!(&held, "{}", serde_json::json!({ "id": id, "ok": true })).unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        answered.push(line);
        if id == 1 {
            // (The second hello, between them: read as a request, and none.)
            let mut refused = String::new();
            out.read_line(&mut refused).unwrap();
            assert!(refused.contains("invalid_json"), "a second hello was taken for something: {refused}");
        }
    }
    assert!(answered.iter().all(|a| a.contains("\"ok\":true")), "{answered:?}");
    drop(child.stdin.take());
    let _ = child.kill();
    let _ = child.wait();
}

/// Once its SSH channel closes (the app gone, or the app giving up on QUIC), the bridge
/// ends at once and frees its port. It served on for a minute, till QUIC gave up, holding
/// a port the host had fixed: an app reconnecting meanwhile found it "already in use" and
/// fell back to SSH.
#[test]
fn the_quic_bridge_ends_when_its_ssh_channel_closes() {
    let dir = test_dir::TestDir::new("quic-bridge");
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
        .args(["bridge", "quic"])
        .env("HOME", &*dir)
        .env("OLO_ARMADA_QUIC_BIND", "127.0.0.1:0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    bridge.stdin.as_mut().unwrap().write_all(hello("sam", "sam@example.com", "Sam", None).as_bytes()).unwrap();
    let mut ready = String::new();
    BufReader::new(bridge.stdout.take().unwrap()).read_line(&mut ready).unwrap();
    assert!(ready.contains("\"ready\":true"), "the bridge didn't say it was ready: {ready}");

    drop(bridge.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    let ended = loop {
        if let Some(status) = bridge.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if ended.is_none() {
        let _ = bridge.kill();
        let _ = bridge.wait();
    }
    assert!(ended.is_some(), "the bridge still served 5 s after its SSH channel closed");
}

/// The most a terminal's copy can be (`PTY_COPY_MOST`, 8 MiB: 11,184,812 bytes of base64
/// in its reply) reaches a person's app whole, and in time, by both roads to a daemon: its
/// unix socket, and QUIC through this bridge as an app on another computer has it. No
/// reader on either road may bound a reply line below that, or stall it. (ARMADA-HOST-1 B:
/// the bound was chosen as what one reply carries; each road's time is printed.)
#[test]
#[ignore = "live: a daemon with a terminal, and the QUIC bridge to it"]
fn the_largest_copy_a_terminal_keeps_reaches_an_app_over_the_socket_and_quic() {
    let dir = test_dir::TestDir::new("copy");
    std::fs::create_dir_all(dir.join("home")).unwrap();
    // (A runtime folder of its own: a daemon of this account takes its agents' sockets'
    // folder from it, and removes the run folders there that aren't its own.)
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(dir.join("run")).unwrap();
    let sock = dir.join("state/armadad.sock");
    let ours = |c: &mut Command| {
        c.env("HOME", dir.join("home")).env("OLO_ARMADA_STATE_DIR", dir.join("state")).env("OLO_ARMADA_SOCK", &sock).env("XDG_RUNTIME_DIR", dir.join("run"));
        for k in ["OLO_ARMADA_AGENT", "OLO_ARMADA_TREE", "OLO_ARMADA_SESSION", "XDG_STATE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
            c.env_remove(k);
        }
    };
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_olo-armadad"));
    ours(daemon.arg("daemon").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()));
    let mut daemon = daemon.spawn().unwrap();
    let mut bridge: Option<std::process::Child> = None;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let began = Instant::now();
        while !sock.exists() {
            assert!(began.elapsed() < Duration::from_secs(10), "the daemon didn't start");
            std::thread::sleep(Duration::from_millis(50));
        }
        // (Its offer says the copy's terminal and number, as an app hears it.)
        let mut pushes = std::os::unix::net::UnixStream::connect(&sock).unwrap();
        pushes.write_all(b"SUBSCRIBE_PUSH\n").unwrap();
        pushes.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut pushes = BufReader::new(pushes);
        // A program that copies 8 MiB of "x" by kitty's clipboard protocol (OSC 52's whole
        // escape is bounded below that by libghostty), 128 KiB to a piece with a pause
        // between: its 11 MB of escapes all at once are pushed to every reader as its
        // output faster than the daemon writes them, and a reader 128 pushes behind is
        // dropped, this one before the offer came (ARMADA-HOST-1 B, told the lead).
        let program = r#"printf '\033]5522;type=write\033\\'; i=0; while [ $i -lt 64 ]; do printf '\033]5522;type=wdata:mime=dGV4dC9wbGFpbg==;'; head -c 131072 /dev/zero | tr '\0' x | base64 -w0; printf '\033\\'; sleep 0.05; i=$((i + 1)); done; printf '\033]5522;type=wdata\033\\'; exec sleep 600"#;
        // (Its project first: every agent is in one, ARMADA-HOST-12.)
        let mut made = Command::new(env!("CARGO_BIN_EXE_oa"));
        ours(made.args(["project", "create", "site", "--folder"]).arg(&*dir));
        let made = made.output().unwrap();
        assert!(made.status.success(), "oa project create: {}", String::from_utf8_lossy(&made.stderr));
        let mut add = Command::new(env!("CARGO_BIN_EXE_oa"));
        ours(add.args(["agent", "add", "site", "copier", "--cli", "command", "--cwd"]).arg(&*dir).args(["--start", "--", "/bin/sh", "-c", program]));
        let added = add.output().unwrap();
        assert!(added.status.success(), "oa agent add: {}", String::from_utf8_lossy(&added.stderr));
        // (The program's 11 MB of escapes come first, as its output pushed to every reader: a
        // reader that parses each falls 128 pushes behind and is dropped. Only the offer is
        // read.)
        let offer = loop {
            let mut line = String::new();
            assert!(pushes.read_line(&mut line).unwrap_or(0) > 0, "the push stream ended before the program's copy was offered (a reader 128 pushes behind is dropped)");
            if !line.starts_with(r#"{"push":"pty_copied""#) {
                continue;
            }
            let push: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
            if push["push"] == "pty_copied" && push["data"]["handle"] == "copier" {
                break push["data"].clone();
            }
        };
        drop(pushes);
        assert_eq!(offer["bytes"], 8 << 20, "the offer's size: {offer}");

        let rpc = |method: &str, params: serde_json::Value| -> serde_json::Value {
            let caller = serde_json::json!({ "user": { "handle": "zoe", "email": "zoe@example.com", "display_name": "Zoe", "auth_level": { "kind": "local_peer", "uid": 1000 } } });
            let mut s = std::os::unix::net::UnixStream::connect(&sock).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            writeln!(s, "{}", serde_json::json!({ "id": 1, "caller": caller, "request": { "method": method, "params": params } })).unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let take = serde_json::json!({ "tree_id": "site", "handle": "copier", "pty_id": offer["pty_id"], "id": offer["id"] });
        let whole = |reply: &serde_json::Value| {
            let text = reply["data"]["data"]["text"].as_str().unwrap_or_default();
            // (8 MiB of "x": "eHh4" again and again, its last two bytes "eHg=".)
            text.len() == 11_184_812 && text.as_bytes()[..text.len() - 4].chunks(4).all(|c| c == b"eHh4") && text.ends_with("eHg=")
        };
        let at = Instant::now();
        let by_socket = rpc("pty_copy_take", take.clone());
        let socket_took = at.elapsed();
        assert!(by_socket["ok"] == true && whole(&by_socket), "the copy didn't come whole by the socket: {}", by_socket["error"]);

        let mut started = Command::new(env!("CARGO_BIN_EXE_olo-armadad"));
        ours(started.args(["bridge", "quic"]).env("OLO_ARMADA_QUIC_BIND", "127.0.0.1:0").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()));
        let child = bridge.insert(started.spawn().unwrap());
        child.stdin.as_mut().unwrap().write_all(hello("kim", "kim@example.com", "Kim", None).as_bytes()).unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut ready).unwrap();
        let ready: serde_json::Value = serde_json::from_str(&ready).expect("the bridge's handshake");
        let (port, pin, token) = (ready["port"].as_u64().unwrap() as u16, ready["cert_sha384"].as_str().unwrap().to_owned(), ready["token"].as_str().unwrap().to_owned());
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let (by_quic, quic_took) = rt.block_on(async {
            use tokio::io::AsyncBufReadExt as _;
            let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(olo_pqc::tls::strict_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(Pinned(pin)))
                .with_no_client_auth();
            tls.alpn_protocols = vec![olo_armada_proto::QUIC_ALPN.to_vec()];
            let crypto = quinn::crypto::rustls::QuicClientConfig::with_initial(Arc::new(tls), olo_pqc::tls::quic_initial_suite()).unwrap();
            let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
            endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
            let conn = endpoint.connect(([127, 0, 0, 1], port).into(), "olo-armadad").unwrap().await.expect("the QUIC handshake");
            let at = Instant::now();
            let (mut send, recv) = conn.open_bi().await.unwrap();
            let envelope = serde_json::json!({ "id": 2, "caller": {}, "request": { "method": "pty_copy_take", "params": take } });
            send.write_all(format!("AUTH {token} RPC\n{envelope}\n").as_bytes()).await.unwrap();
            let _ = send.finish();
            let mut line = String::new();
            tokio::io::BufReader::new(recv).read_line(&mut line).await.unwrap();
            let took = at.elapsed();
            (serde_json::from_str::<serde_json::Value>(&line).unwrap(), took)
        });
        assert!(by_quic["ok"] == true && whole(&by_quic), "the copy didn't come whole by QUIC: {}", by_quic["error"]);
        eprintln!("an 8 MiB copy's reply (11,184,812 bytes of base64): {socket_took:?} by the unix socket, {quic_took:?} by QUIC on loopback");
        assert!(socket_took < Duration::from_secs(5) && quic_took < Duration::from_secs(10), "the largest reply took {socket_took:?} by the socket, {quic_took:?} by QUIC");
        let _ = rpc("agent_stop", serde_json::json!({ "tree_id": "site", "handle": "copier" }));
    }));
    if let Some(mut child) = bridge {
        drop(child.stdin.take());
        let _ = child.kill();
        let _ = child.wait();
    }
    // (Its program too, by this test's own hand, however it ended: a `sleep 600` left
    // where it failed before `agent_stop`.)
    for pid in descendants(daemon.id()) {
        // SAFETY: a signal to a process of this test's own daemon, by its PID.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }
    let _ = daemon.kill();
    let _ = daemon.wait();
    if let Err(e) = outcome {
        std::panic::resume_unwind(e);
    }
}

/// Every process under `pid`, its children's and theirs, as /proc has them.
fn descendants(pid: u32) -> Vec<u32> {
    let (mut found, mut todo) = (Vec::new(), vec![pid]);
    while let Some(p) = todo.pop() {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{p}/task")) else { continue };
        for task in tasks.flatten() {
            for kid in std::fs::read_to_string(task.path().join("children")).unwrap_or_default().split_whitespace().filter_map(|k| k.parse().ok()) {
                found.push(kid);
                todo.push(kid);
            }
        }
    }
    found
}

/// The bridge's own certificate, known by the digest its handshake line gave (as the app
/// pins it).
#[derive(Debug)]
struct Pinned(String);

impl rustls::client::danger::ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        match olo_pqc::tls::sha384_hex(end_entity.as_ref()) == self.0 {
            true => Ok(rustls::client::danger::ServerCertVerified::assertion()),
            false => Err(rustls::Error::General("not the bridge's certificate".into())),
        }
    }

    fn verify_tls12_signature(&self, _m: &[u8], _c: &rustls::pki_types::CertificateDer<'_>, _d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("no TLS 1.2".into()))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &olo_pqc::tls::strict_provider().signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        olo_pqc::tls::strict_provider().signature_verification_algorithms.supported_schemes()
    }
}

/// A person's app's presence channel over SSH (`bridge present`) makes
/// present the person the bridge was started as, by SSH, whatever the app's header says
/// of who it is and how it came; of that header only the channel it replaces passes. Then
/// the daemon's pushes reach the app, and where the app says it is reaches the daemon.
#[test]
fn a_presence_channel_over_ssh_is_the_bridges_person() {
    use olo_armada_proto::presence::{PresenceVia, Presenting};
    let dir = test_dir::TestDir::new("present");
    let sock = dir.join("d.sock");
    let daemon = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
        .args(["bridge", "present"])
        .arg("--sock")
        .arg(&sock)
        .env("HOME", &*dir)
        .env_remove("OLO_ARMADA_KEY_FP")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut app = bridge.stdin.take().unwrap();
    app.write_all(hello("sam", "sam@example.com", "Sam", None).as_bytes()).unwrap();
    let zoe = olo_armada_proto::UserIdentity { handle: "zoe".into(), email: "zoe@example.com".into(), display_name: "Zoe".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
    let claimed = Presenting { quick: 1, ports: Default::default(), wire: olo_armada_proto::WIRE_LEVEL, user: Some(zoe), via: Some(PresenceVia::Local), replaces: Some(9), draws: Vec::new(), scoped_pty: true };
    writeln!(app, "{}", serde_json::to_string(&claimed).unwrap()).unwrap();
    let (mut held, _) = daemon.accept().unwrap();
    held.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut from_bridge = BufReader::new(held.try_clone().unwrap());
    let mut first = String::new();
    from_bridge.read_line(&mut first).unwrap();
    let said: Presenting = serde_json::from_str(first.strip_prefix("PRESENT ").expect("a presence header")).unwrap();
    assert_eq!(said.quick, 1);
    let user = said.user.expect("who is present");
    assert_eq!((user.handle.as_str(), user.display_name.as_str(), said.via, said.replaces, said.scoped_pty), ("sam", "Sam", Some(PresenceVia::Ssh), Some(9), true), "{first}");

    writeln!(held, "{{\"push\":\"present\",\"data\":{{\"conn\":4}}}}").unwrap();
    let mut out = BufReader::new(bridge.stdout.take().unwrap());
    let mut pushed = String::new();
    out.read_line(&mut pushed).unwrap();
    assert!(pushed.contains("\"conn\":4"), "the daemon's push didn't reach the app: {pushed}");
    writeln!(app, "{{\"says\":\"place\",\"place\":{{\"tree_id\":\"site\"}}}}").unwrap();
    let mut place = String::new();
    from_bridge.read_line(&mut place).unwrap();
    assert!(place.contains("\"site\""), "where the app is didn't reach the daemon: {place}");

    drop(app);
    let _ = bridge.kill();
    let _ = bridge.wait();
}

/// A job's log reaches an app on another computer by both of its roads as the socket gives
/// it: over SSH (`stdio-bridge --mode joblog`) and over QUIC (its `OLO-JOBLOG` stream), the
/// app's ask handed on as the daemon reads one, and the daemon's first line and bytes back
/// whole, its escapes and its last unended line too. (ARMADA-HOST-8 B-1: Status ▸ Jobs
/// reads a remote host's job's output so; neither bridge knew the road.)
#[test]
fn a_jobs_log_crosses_both_bridges_whole() {
    use olo_armada_proto::job_log::{JOB_LOG_HEADER, JobLogAsk};
    let dir = test_dir::TestDir::new("joblog-bridge");
    let sock = dir.join("d.sock");
    let daemon = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let ask = JobLogAsk { job_id: "job-1".into(), tail_lines: Some(10), follow: false, resume: None };
    let asked = format!("{JOB_LOG_HEADER} {}\n", serde_json::to_string(&ask).unwrap());
    const ANSWER: &[u8] = b"{\"job\":null,\"from\":7}\n\x1b[31mred\x1b[0m\r\nprogress 50%\rprogress 100%\nlast";
    // (The daemon: each road's connection, its first line, and the log answered.)
    let served = std::thread::spawn(move || {
        (0..2)
            .map(|_| {
                let (conn, _) = daemon.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut line = String::new();
                BufReader::new(&conn).read_line(&mut line).unwrap();
                (&conn).write_all(ANSWER).unwrap();
                line
            })
            .collect::<Vec<_>>()
    });

    let mut ssh = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
        .args(["stdio-bridge", "--mode", "joblog", "--user", "sam", "--email", "sam@example.com", "--name", "Sam", "--sock"])
        .arg(&sock)
        .env("HOME", &*dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(ssh.stdin.take().unwrap(), "{}", serde_json::to_string(&ask).unwrap()).unwrap();
    let mut by_ssh = Vec::new();
    std::io::Read::read_to_end(&mut ssh.stdout.take().unwrap(), &mut by_ssh).unwrap();
    let _ = ssh.wait();
    assert_eq!(by_ssh, ANSWER, "over SSH: {:?}", String::from_utf8_lossy(&by_ssh));

    let mut quic = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
        .args(["quic-bridge", "--user", "sam", "--email", "sam@example.com", "--name", "Sam"])
        .env("HOME", &*dir)
        .env("OLO_ARMADA_SOCK", &sock)
        .env("OLO_ARMADA_QUIC_BIND", "127.0.0.1:0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(quic.stdout.take().unwrap()).read_line(&mut ready).unwrap();
    let ready: serde_json::Value = serde_json::from_str(&ready).expect("the bridge's handshake");
    let (port, pin, token) = (ready["port"].as_u64().unwrap() as u16, ready["cert_sha384"].as_str().unwrap().to_owned(), ready["token"].as_str().unwrap().to_owned());
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let by_quic = rt.block_on(async {
        let (_endpoint, conn) = connected(port, pin).await;
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        send.write_all(format!("AUTH {token} {JOB_LOG_HEADER}\n{}\n", serde_json::to_string(&ask).unwrap()).as_bytes()).await.unwrap();
        let _ = send.finish();
        tokio::time::timeout(Duration::from_secs(10), recv.read_to_end(1 << 20)).await.expect("the log in time").unwrap()
    });
    drop(quic.stdin.take());
    let _ = quic.kill();
    let _ = quic.wait();
    assert_eq!(by_quic, ANSWER, "over QUIC: {:?}", String::from_utf8_lossy(&by_quic));
    assert_eq!(served.join().unwrap(), [asked.clone(), asked], "the daemon wasn't asked as its socket is");
}

async fn connected(port: u16, pin: String) -> (quinn::Endpoint, quinn::Connection) {
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(olo_pqc::tls::strict_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(pin)))
        .with_no_client_auth();
    tls.alpn_protocols = vec![olo_armada_proto::QUIC_ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::with_initial(Arc::new(tls), olo_pqc::tls::quic_initial_suite()).unwrap();
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
    let conn = endpoint.connect(([127, 0, 0, 1], port).into(), "olo-armadad").unwrap().await.expect("the QUIC handshake");
    (endpoint, conn)
}

#[test]
fn port_forward_bytes_and_identity_cross_both_bridges() {
    use olo_armada_proto::ports::{Open, READY, VERSION};
    use std::io::Read;
    const HANG_GUARD: Duration = Duration::from_secs(75);
    let dir = test_dir::TestDir::within("ports", 107 - "/d.sock".len());
    let sock = dir.join("d.sock");
    let daemon = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let open = Open {
        version: VERSION,
        ticket: "app".into(),
        id: "demo".into(),
        revision: 2,
        user: olo_armada_proto::UserIdentity { handle: "ana".into(), email: String::new(), display_name: "Ana".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } },
    };
    const REQUEST: &[u8] = b"\0\xfeGET /\nAuthorization: demo\r\n\r\n";
    const RESPONSE: &[u8] = b"Set-Cookie: demo=1\r\n\r\n\0\xff";
    let served = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut conn, _) = daemon.accept().unwrap();
            conn.set_read_timeout(Some(HANG_GUARD)).unwrap();
            let mut reader = BufReader::new(&conn);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let opened: Open = serde_json::from_str(line.strip_prefix("PORT ").unwrap()).unwrap();
            assert_eq!((opened.user.handle.as_str(), opened.revision, opened.version), ("sam", 2, VERSION));
            (&conn).write_all(READY).unwrap();
            let mut bytes = vec![];
            reader.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, REQUEST);
            conn.write_all(RESPONSE).unwrap();
        }
    });
    let bridge = |mode| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
            .args(["bridge", mode, "--sock"])
            .arg(&sock)
            .env("HOME", &*dir)
            .env("OLO_ARMADA_STATE_DIR", &*dir)
            .env("OLO_ARMADA_SOCK", &sock)
            .env("XDG_RUNTIME_DIR", &*dir)
            .env("OLO_ARMADA_QUIC_BIND", "127.0.0.1:0")
            .env_remove("OLO_ARMADA_KEY_FP")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(hello("sam", "sam@example.org", "Sam", None).as_bytes()).unwrap();
        child
    };
    let json = serde_json::to_string(&open).unwrap();
    let mut ssh = bridge("port");
    let mut input = ssh.stdin.take().unwrap();
    writeln!(input, "{json}").unwrap();
    input.write_all(REQUEST).unwrap();
    drop(input);
    let reply = ssh.wait_with_output().unwrap();
    assert!(reply.status.success());
    assert_eq!(reply.stdout, [READY, RESPONSE].concat());
    let mut quic = bridge("quic");
    let mut line = String::new();
    BufReader::new(quic.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let hello: serde_json::Value = serde_json::from_str(&line).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let (_endpoint, conn) = connected(hello["port"].as_u64().unwrap() as u16, hello["cert_sha384"].as_str().unwrap().to_owned()).await;
        let token = hello["token"].as_str().unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        send.write_all(format!("AUTH {token} PORT\n{json}\n").as_bytes()).await.unwrap();
        send.write_all(REQUEST).await.unwrap();
        send.finish().unwrap();
        let bytes = tokio::time::timeout(HANG_GUARD, recv.read_to_end(4096)).await.unwrap().unwrap();
        assert_eq!(bytes, [READY, RESPONSE].concat());
    });
    drop(quic.stdin.take());
    let _ = quic.wait();
    served.join().unwrap();
}

/// The bridge forwards only a version it understands. Its authenticated
/// person replaces the app's claim on both the channel and the answer.
#[test]
fn quick_answers_cross_the_quic_bridge_as_its_person() {
    use olo_armada_proto::{CallerContext, Request, RpcEnvelope, presence::Presenting, quick};
    let dir = test_dir::TestDir::within("quick", 107 - "/d.sock".len());
    let sock = dir.join("d.sock");
    let daemon = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
        .args(["bridge", "quic", "--sock"])
        .arg(&sock)
        .env("HOME", &*dir)
        .env("OLO_ARMADA_STATE_DIR", &*dir)
        .env("OLO_ARMADA_SOCK", &sock)
        .env("XDG_RUNTIME_DIR", &*dir)
        .env("OLO_ARMADA_QUIC_BIND", "127.0.0.1:0")
        .env_remove("OLO_ARMADA_KEY_FP")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    bridge.stdin.as_mut().unwrap().write_all(hello("sam", "sam@example.org", "Sam", None).as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(bridge.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let hello: serde_json::Value = serde_json::from_str(&line).unwrap();
    let served = std::thread::spawn(move || {
        for version in [Some(1), Some(0), Some(0), None] {
            let (mut conn, _) = daemon.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(75))).unwrap();
            let mut line = String::new();
            BufReader::new(&conn).read_line(&mut line).unwrap();
            if let Some(version) = version {
                let header: Presenting = serde_json::from_str(line.strip_prefix("PRESENT ").unwrap()).unwrap();
                assert_eq!(header.quick, version);
                assert_eq!(header.user.unwrap().handle, "sam");
                writeln!(conn, "{{\"push\":\"present\",\"data\":{{\"conn\":4}}}}").unwrap();
            } else {
                let rpc: RpcEnvelope = serde_json::from_str(&line).unwrap();
                assert_eq!(rpc.caller.user.unwrap().handle, "sam");
                assert!(matches!(rpc.request, Request::AnswerCurrent(quick::Answer { number: 8, .. })));
                writeln!(conn, "{}", serde_json::to_string(&olo_armada_proto::RpcReply::ok(rpc.id, olo_armada_proto::ResponseData::CurrentAnswer(quick::Status::Pending))).unwrap()).unwrap();
            }
        }
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let (_endpoint, conn) = connected(hello["port"].as_u64().unwrap() as u16, hello["cert_sha384"].as_str().unwrap().to_owned()).await;
        let token = hello["token"].as_str().unwrap();
        let user = olo_armada_proto::UserIdentity { handle: "ana".into(), email: String::new(), display_name: "Ana".into(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        for quick in [1, 0, 2] {
            let line = serde_json::to_string(&Presenting { quick, user: Some(user.clone()), scoped_pty: true, ..Default::default() }).unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(format!("AUTH {token} PRESENT\n{line}\n").as_bytes()).await.unwrap();
            let reply = tokio::time::timeout(Duration::from_secs(75), recv.read_to_end(4096)).await.unwrap().unwrap();
            assert!(matches!(serde_json::from_slice(&reply), Ok(olo_armada_proto::ServerPush::Present { conn: 4 })));
            drop(send);
        }
        let request = Request::AnswerCurrent(quick::Answer {
            version: quick::VERSION,
            conn: 4,
            ticket: [0; 32],
            visit: 1,
            view_seq: 2,
            token: "offer".into(),
            number: 8,
            choice: quick::Choice::Pick { option: [1; 32] },
        });
        let line = RpcEnvelope { id: 7, caller: CallerContext { user: Some(user), ..Default::default() }, request }.line().unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        send.write_all(format!("AUTH {token} RPC\n{line}\n").as_bytes()).await.unwrap();
        send.finish().unwrap();
        let bytes = tokio::time::timeout(Duration::from_secs(75), recv.read_to_end(4096)).await.unwrap().unwrap();
        assert!(matches!(serde_json::from_slice::<olo_armada_proto::RpcReply>(&bytes).unwrap().data, Some(olo_armada_proto::ResponseData::CurrentAnswer(quick::Status::Pending))));
    });
    drop(bridge.stdin.take());
    let _ = bridge.wait();
    served.join().unwrap();
}

#[test]
fn helm_preview_bridges_stamp_the_operator_and_preserve_the_watch() {
    use olo_armada_proto::helm_preview::{HELM_PREVIEW_HEADER, Reply, Request};
    const GUARD: Duration = Duration::from_secs(30);
    let dir = test_dir::TestDir::within("preview", 107 - "/d.sock".len());
    let sock = dir.join("d.sock");
    let daemon = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let served = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut socket, _) = daemon.accept().unwrap();
            socket.set_read_timeout(Some(GUARD)).unwrap();
            let mut input = BufReader::new(&socket).lines();
            let header = input.next().unwrap().unwrap();
            let user: olo_armada_proto::UserIdentity =
                serde_json::from_str(header.strip_prefix("HELM_PREVIEW ").unwrap()).unwrap();
            assert_eq!(user.handle, "sam");
            let watch: Request = serde_json::from_str(&input.next().unwrap().unwrap()).unwrap();
            assert!(matches!(watch, Request::Watch { watch: 9, tiles } if tiles.is_empty()));
            socket
                .write_all(&Reply::Watching { watch: 9 }.encode().unwrap())
                .unwrap();
        }
    });
    let start = |mode| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_olo-armadad"))
            .args(["bridge", mode, "--sock"])
            .arg(&sock)
            .env("HOME", &*dir)
            .env("XDG_RUNTIME_DIR", &*dir)
            .env("OLO_ARMADA_STATE_DIR", &*dir)
            .env("OLO_ARMADA_SOCK", &sock)
            .env("OLO_ARMADA_QUIC_BIND", "127.0.0.1:0")
            .env_remove("OLO_ARMADA_KEY_FP")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(hello("sam", "sam@example.org", "Sam", None).as_bytes())
            .unwrap();
        child
    };
    let request = serde_json::to_string(&Request::Watch {
        watch: 9,
        tiles: vec![],
    })
    .unwrap();
    let body = format!("{{\"handle\":\"other\"}}\n{request}\n");
    let expected = Reply::Watching { watch: 9 }.encode().unwrap();
    let mut ssh = start("helm-preview");
    ssh.stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    assert_eq!(ssh.wait_with_output().unwrap().stdout, expected);
    let mut quic = start("quic");
    let ready: serde_json::Value = serde_json::from_str(
        &BufReader::new(quic.stdout.take().unwrap())
            .lines()
            .next()
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (_endpoint, conn) = connected(
                ready["port"].as_u64().unwrap() as u16,
                ready["cert_sha384"].as_str().unwrap().to_owned(),
            )
            .await;
            let token = ready["token"].as_str().unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(format!("AUTH {token} {HELM_PREVIEW_HEADER}\n{body}").as_bytes())
                .await
                .unwrap();
            send.finish().unwrap();
            assert_eq!(
                tokio::time::timeout(GUARD, recv.read_to_end(4096))
                    .await
                    .unwrap()
                    .unwrap(),
                expected
            );
        });
    drop(quic.stdin.take());
    quic.wait().unwrap();
    served.join().unwrap();
}
