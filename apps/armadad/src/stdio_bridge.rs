//! SSH stdio bridge (`olo-armadad bridge MODE`, and `stdio-bridge --mode MODE` with the
//! person in its flags, which an older app starts) used as an automatic
//! firewall-friendly fallback when direct UDP QUIC cannot reach the host
//! (e.g. hosts behind TCP-22-only cloud security groups or loopback-only
//! `quic-bridge` policies). `bridge` is told its person in its first line of input
//! ([`read_hello`]), never on its command line.
//!
//! Runs over an already-authenticated SSH exec channel with these modes:
//! - `--mode rpc`: reads newline-delimited `RpcEnvelope` JSON from stdin,
//!   stamps the SSH-authenticated `UserIdentity`, forwards to the local
//!   `olo-armadad` Unix socket, and writes newline-delimited `RpcReply` JSON
//!   to stdout.
//! - `--mode push`: subscribes to the local daemon's live `ServerPush` stream
//!   and writes newline-delimited `ServerPush` JSON to stdout until EOF.
//! - `--mode present`: a person's app's presence channel (a push stream that
//!   makes them present, `olo_armada_proto::presence`), as this bridge's person.
//! - `--mode keys`, `--mode files`, `--mode folders`: the app run's keys channel, a file's
//!   stream, a person's file manager over the host's home; each header's person this
//!   bridge's, whatever the app said.

use std::io::{self, Write};
use std::path::PathBuf;

use olo_armada_proto::{AuthLevel, RpcEnvelope, RpcReply, UserIdentity};

use crate::server::{unix_rpc_at, unix_subscribe_push};

/// The app run's keys channel (`--mode keys --writer ID`): the daemon's lines out, the
/// app's answers in, till either ends.
fn keys_channel(sock_path: &std::path::Path, writer: &str) -> Result<(), String> {
    if !olo_armada_proto::keys::writer_ok(writer) {
        return Err("no writer id for the keys channel".into());
    }
    let mut daemon = std::os::unix::net::UnixStream::connect(sock_path).map_err(|e| format!("cannot reach the daemon at {}: {e}", sock_path.display()))?;
    daemon.write_all(format!("{} {writer}\n", olo_armada_proto::keys::KEYS_HEADER).as_bytes()).map_err(|e| e.to_string())?;
    relay(daemon)
}

/// `olo-armadad screen-relay [--once] RUN HELPER-ID ARGS...`: a command of Olo's helper on
/// an agent's screens, run in its run by the daemon, its input and output this one's;
/// `once`, run to its end, ending as it ended (its exit code; what it said on its output
/// and errors, on this one's), as a command run on the host itself would. The exit code.
pub fn screen_relay(sock_path: &std::path::Path, run: &str, helper: &str, args: &[String], once: bool) -> Result<i32, String> {
    use olo_armada_core::endpoints::{SCREEN_HEADER, SCREEN_ONCE_HEADER};
    let mut daemon = std::os::unix::net::UnixStream::connect(sock_path).map_err(|e| format!("cannot reach the daemon at {}: {e}", sock_path.display()))?;
    let args = serde_json::to_string(args).map_err(|e| e.to_string())?;
    let header = if once { SCREEN_ONCE_HEADER } else { SCREEN_HEADER };
    // (Asking and being answered within the time too: the daemon's exchange with the
    // run's helper is bounded, and a relay waited on its first line with no end.)
    let _ = daemon.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    let _ = daemon.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    daemon.write_all(format!("{header} {run} {helper} {args}\n").as_bytes()).map_err(|e| e.to_string())?;
    // (Its answer read a byte at a time: what comes after it is the helper's.)
    let mut answer = Vec::new();
    let mut byte = [0u8; 1];
    while answer.len() < 4096 {
        match std::io::Read::read(&mut daemon, &mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => answer.push(byte[0]),
            _ => return Err("the daemon didn’t answer".into()),
        }
    }
    let answer = String::from_utf8_lossy(&answer).into_owned();
    if answer != "OK" {
        return Err(answer.strip_prefix("ERR ").unwrap_or(&answer).to_owned());
    }
    if !once {
        // (A stream as long as its screen is followed: no time on it.)
        let _ = daemon.set_read_timeout(None);
        let _ = daemon.set_write_timeout(None);
        return relay(daemon).map(|()| 0);
    }
    // (One line, how it went: the supervisor keeps 4 MiB of each of what it says, so it is
    // no longer than that, escaped; and within the two minutes the command is given, with
    // room for its answer to come, never waited on past that.)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(135);
    let mut said = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    while !said.contains(&b'\n') && said.len() < 32 * 1024 * 1024 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || daemon.set_read_timeout(Some(left)).is_err() {
            return Err("the agent’s run didn’t say in time how the command ended".into());
        }
        match std::io::Read::read(&mut daemon, &mut buf) {
            Ok(0) => break,
            Ok(n) => said.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Err("the agent’s run didn’t say in time how the command ended".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
    let line = said.split(|b| *b == b'\n').next().unwrap_or_default();
    let ended: olo_armada_pty::SuperviseAnswer = serde_json::from_slice(line).map_err(|_| "the agent’s run didn’t say how the command ended".to_owned())?;
    let _ = io::stdout().lock().write_all(ended.stdout.as_bytes());
    let _ = io::stderr().lock().write_all(ended.stderr.as_bytes());
    // (-1: it couldn't be run, or ran out of time; what it said says which.)
    Ok(if (0..=255).contains(&ended.code) { ended.code } else { 1 })
}

/// This program's input to `daemon`, and what it says to this program's output, till
/// either ends.
fn relay(mut daemon: std::os::unix::net::UnixStream) -> Result<(), String> {
    use std::io::Read as _;
    let mut to_daemon = daemon.try_clone().map_err(|e| e.to_string())?;
    let answers = std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = input.read(&mut buf) {
            if n == 0 || to_daemon.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        // (Only what goes to it ends: what the helper says after its input ends, as a
        // command given none says all it says then, still comes.)
        let _ = to_daemon.shutdown(std::net::Shutdown::Write);
    });
    let mut out = io::stdout().lock();
    let mut buf = [0u8; 16 * 1024];
    while let Ok(n) = daemon.read(&mut buf) {
        if n == 0 || out.write_all(&buf[..n]).is_err() || out.flush().is_err() {
            break;
        }
    }
    let _ = daemon.shutdown(std::net::Shutdown::Both);
    drop(answers);
    Ok(())
}

/// The modes of a stdio bridge.
pub const MODES: [&str; 11] = ["helm", "helm-preview", "login", "port", "rpc", "push", "present", "keys", "files", "folders", "joblog"];

pub(crate) fn support(version: u8, bridge: Option<u16>) -> olo_armada_proto::ports::Support {
    let ssh = std::env::var("SSH_CONNECTION").ok().and_then(|value| value.split_whitespace().nth(3)?.parse().ok());
    olo_armada_proto::ports::Support { version, ssh, bridge }
}

/// The hello line `olo-armadad bridge` is told its person in ([`olo_armada_proto::bridge`]),
/// read from its standard input a byte at a time, so that what follows it is there still
/// for its mode, read as the bridges before it read it: within `BRIDGE_HELLO_WAIT`, of
/// `MAX_BRIDGE_HELLO` bytes at most. Why not, where there is none.
pub fn read_hello() -> Result<olo_armada_proto::bridge::BridgeHello, String> {
    use olo_armada_proto::bridge::{BRIDGE_HELLO_WAIT, BridgeHello, MAX_BRIDGE_HELLO};
    let deadline = std::time::Instant::now() + BRIDGE_HELLO_WAIT;
    let mut line = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(format!("no hello line within {} s", BRIDGE_HELLO_WAIT.as_secs()));
        }
        let mut ready = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd of ours, for the time left (at least a millisecond).
        let polled = unsafe { libc::poll(&mut ready, 1, left.as_millis().clamp(1, i32::MAX as u128) as i32) };
        if polled < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("its input can’t be read: {e}"));
        }
        if polled == 0 {
            continue;
        }
        let mut byte = 0u8;
        // SAFETY: a byte of ours, read from this process's standard input.
        let read = unsafe { libc::read(0, (&raw mut byte).cast(), 1) };
        if read < 0 {
            let e = io::Error::last_os_error();
            if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) {
                continue;
            }
            return Err(format!("its input can’t be read: {e}"));
        }
        if read == 0 {
            return Err("its input ended before a hello line".into());
        }
        if byte == b'\n' {
            return BridgeHello::read(&line);
        }
        line.push(byte);
        if line.len() >= MAX_BRIDGE_HELLO {
            return Err(format!("its first line is longer than a hello’s {MAX_BRIDGE_HELLO} bytes"));
        }
    }
}

/// The header line this program reads first, of at most `most` bytes; none where it
/// isn't one.
fn header_line(most: usize) -> Result<Vec<u8>, String> {
    use std::io::{BufRead as _, Read as _};
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    input.by_ref().take(most as u64 + 1).read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
    if line.len() > most || !line.ends_with(b"\n") {
        return Err("no header".into());
    }
    Ok(line)
}

/// `header` said to the daemon after `word`, then the bytes both ways.
fn stream_to_daemon(sock_path: &std::path::Path, word: &str, header: &impl serde::Serialize) -> Result<(), String> {
    let mut daemon = std::os::unix::net::UnixStream::connect(sock_path).map_err(|e| format!("{}: {e}", sock_path.display()))?;
    let json = serde_json::to_string(header).map_err(|e| e.to_string())?;
    daemon.write_all(format!("{word} {json}\n").as_bytes()).map_err(|e| e.to_string())?;
    relay(daemon)
}

/// A file's bytes (`--mode files`, [`olo_armada_proto::files`]): the header this program
/// reads first, the person in it the one this bridge was started as, whatever the app
/// said; then the bytes both ways.
fn files_channel(sock_path: &std::path::Path, identity: UserIdentity) -> Result<(), String> {
    let said = header_line(olo_armada_proto::files::MAX_FILES_HEADER).map_err(|_| "no file's header".to_owned())?;
    let mut header: olo_armada_proto::files::FileHeader = serde_json::from_slice(&said).map_err(|e| format!("not a file's header: {e}"))?;
    header.user = Some(identity);
    stream_to_daemon(sock_path, olo_armada_proto::files::FILES_HEADER, &header)
}

/// A person's file manager over the host's home (`--mode folders`,
/// [`olo_armada_proto::folders`]): as a file's stream, its header's person this bridge's.
fn folders_channel(sock_path: &std::path::Path, identity: UserIdentity) -> Result<(), String> {
    use olo_armada_proto::folders::{FOLDERS_HEADER, FolderHeader, MAX_ASK};
    let said = header_line(MAX_ASK).map_err(|_| "no folders stream's header".to_owned())?;
    let mut header: FolderHeader = serde_json::from_slice(&said).map_err(|e| format!("not a folders stream's header: {e}"))?;
    header.user = Some(identity);
    stream_to_daemon(sock_path, FOLDERS_HEADER, &header)
}

/// A job's log (`--mode joblog`, [`olo_armada_proto::job_log`]): the ask this program reads
/// first, then the log's first line and bytes out, as `oa job log` has them on the host.
fn job_log_channel(sock_path: &std::path::Path) -> Result<(), String> {
    use olo_armada_proto::job_log::{JOB_LOG_HEADER, JobLogAsk, MAX_ASK};
    let said = header_line(MAX_ASK).map_err(|_| "no job log's ask".to_owned())?;
    let ask: JobLogAsk = serde_json::from_slice(&said).map_err(|e| format!("not a job log's ask: {e}"))?;
    stream_to_daemon(sock_path, JOB_LOG_HEADER, &ask)
}

/// A person's app's presence channel (`--mode present`, [`olo_armada_proto::presence`]):
/// the header this program reads first, as the app wrote it, of which only the channel it
/// replaces is the app's to say; who is present is the person this bridge was started as,
/// come by SSH, whatever the app said. Then pushes out and where it is in, till either ends.
fn present_channel(sock_path: &std::path::Path, identity: UserIdentity) -> Result<(), String> {
    use olo_armada_proto::presence::{PRESENT_HEADER, PresenceVia, Presenting};
    let said = olo_armada_core::endpoints::read_line_bounded(&mut io::stdin().lock(), 4096).ok_or("no presence header")?;
    let app: Presenting = serde_json::from_slice(&said).unwrap_or_default();
    let header = Presenting {
        ports: crate::stdio_bridge::support(app.ports.version, None),
        quick: olo_armada_proto::quick::supported(app.quick),
        wire: app.wire,
        user: Some(identity),
        via: Some(PresenceVia::Ssh),
        replaces: app.replaces,
        draws: app.draws,
        scoped_pty: app.scoped_pty,
    };
    let json = serde_json::to_string(&header).map_err(|e| e.to_string())?;
    let mut daemon = std::os::unix::net::UnixStream::connect(sock_path).map_err(|e| format!("cannot reach the daemon at {}: {e}", sock_path.display()))?;
    daemon.write_all(format!("{PRESENT_HEADER} {json}\n").as_bytes()).map_err(|e| e.to_string())?;
    relay(daemon)
}

pub fn run_stdio_bridge(sock_path: PathBuf, mode: &str, user_handle: String, user_email: String, display_name: String, key_fingerprint: Option<String>, writer: Option<String>) -> Result<(), String> {
    let env_fp = std::env::var("OLO_ARMADA_KEY_FP").ok().filter(|s| !s.is_empty());
    let auth_level = match key_fingerprint.or(env_fp) {
        Some(fp) => AuthLevel::VerifiedKey { fingerprint: fp },
        None => AuthLevel::ClaimedHandle { handle: user_handle.clone(), email: user_email.clone() },
    };
    let identity = UserIdentity { handle: user_handle, email: user_email, display_name, auth_level };

    match mode {
        "push" => {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            let iter = unix_subscribe_push(&sock_path)?;
            for push in iter {
                if let Ok(line) = serde_json::to_string(&push)
                    && (writeln!(out, "{line}").is_err() || out.flush().is_err())
                {
                    break;
                }
            }
            Ok(())
        }
        "rpc" => {
            let stdin = io::stdin();
            let stdout = io::stdout();
            let mut out = stdout.lock();
            let mut input = stdin.lock();
            // (Each request as long as the daemon takes, and no longer: read whole, one with no
            // end grew this bridge with whatever was sent.)
            while let Some(line) = olo_armada_core::endpoints::read_line_bounded(&mut input, olo_armada_core::endpoints::MAX_REQUEST_LINE) {
                let line = String::from_utf8_lossy(&line);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let reply = match serde_json::from_str::<RpcEnvelope>(trimmed) {
                    Ok(mut env) => {
                        env.caller.user = Some(identity.clone());
                        // (The level of the wire the app reads, passed on as it said it.)
                        unix_rpc_at(&sock_path, &env, olo_armada_proto::wire_of(trimmed)).unwrap_or_else(|e| RpcReply::err(env.id, "daemon_unreachable", e))
                    }
                    Err(e) => RpcReply::err(0, "invalid_json", e.to_string()),
                };
                if let Ok(resp) = serde_json::to_string(&reply)
                    && (writeln!(out, "{resp}").is_err() || out.flush().is_err())
                {
                    break;
                }
            }
            Ok(())
        }
        "keys" => keys_channel(&sock_path, writer.as_deref().unwrap_or_default()),
        "files" => files_channel(&sock_path, identity),
        "present" => present_channel(&sock_path, identity),
        "login" => {
            use olo_armada_proto::account_login::{HEADER, MAX_HEADER, Open};
            let line = header_line(MAX_HEADER).map_err(|_| "No login header.")?;
            let header = Open::forwarded(&line, &identity).ok_or("Invalid login header.")?;
            stream_to_daemon(&sock_path, HEADER, &header)
        }
        "helm-preview" => {
            let _ = header_line(4096).map_err(|_| "No Helm preview header.")?;
            stream_to_daemon(&sock_path, olo_armada_proto::helm_preview::HELM_PREVIEW_HEADER, &identity)
        }
        "helm" => {
            let _ = header_line(4096).map_err(|_| "No Helm header.")?;
            stream_to_daemon(&sock_path, olo_armada_proto::helm::HEADER, &identity)
        }
        "port" => {
            use olo_armada_proto::ports::{HEADER, Open};
            let line = header_line(4096).map_err(|_| "No PORT header.")?;
            let mut header: Open = serde_json::from_slice(&line).map_err(|_| "Invalid PORT header.")?;
            header.user = identity;
            stream_to_daemon(&sock_path, HEADER, &header)
        }
        "folders" => folders_channel(&sock_path, identity),
        "joblog" => job_log_channel(&sock_path),
        other => Err(format!("unknown stdio-bridge mode `{other}` (expected `rpc`, `push`, `present`, `keys`, `files`, `folders`, `port`, `login`, `helm`, `helm-preview` or `joblog`)")),
    }
}
