//! CNSA 2.0 QUIC bridge (`olo-armadad bridge quic`) launched over SSH by
//! remote `olo-armada` clients (Linux Wayland, macOS ARM64, or Olo Desktop).
//!
//! Flow:
//! 1. Client connects via SSH (authenticated by `op://` SSH key or per-user key).
//! 2. Client starts `olo-armadad bridge quic` and says who its person is in the bridge's
//!    first line of input (`olo_armada_proto::bridge`), never on its command line; an
//!    older client, `olo-armadad quic-bridge --user HANDLE --email EMAIL [--key-fp FP]`.
//! 3. `quic-bridge` binds an ephemeral UDP port with an ephemeral FIPS 204 ML-DSA-87
//!    certificate & CNSA 2.0 `olo_pqc::tls::strict_server_config`, prints a single
//!    JSON handshake line `{ "port", "cert_sha384", "token", "auth_level" }` to stdout.
//! 4. Client dials UDP QUIC directly, sends the ephemeral token, and multiplexes
//!    RPC streams + a live `ServerPush` stream directly into the persistent
//!    local `olo-armadad` daemon (auto-starting it in-process if needed).

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use olo_armada_proto::{AuthLevel, QUIC_ALPN, RpcEnvelope, RpcReply, UserIdentity, new_id};
use tokio::io::{AsyncBufReadExt, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use crate::server::{unix_rpc_at, unix_subscribe_push};

/// Run the CNSA 2.0 QUIC bridge over stdout handshake -> UDP QUIC -> local `olo-armadad`.
///
/// Defaults to loopback (`127.0.0.1:0`) so hosts that forbid public-interface listeners
/// stay compliant out of the box; pass `--bind 0.0.0.0:0` or `OLO_ARMADA_QUIC_BIND`
/// when direct WAN UDP dialing is explicitly desired.
pub fn run_quic_bridge(sock_path: PathBuf, user_handle: String, user_email: String, display_name: String, key_fingerprint: Option<String>, bind_addr_opt: Option<String>) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(4).build().map_err(|e| e.to_string())?;

    let served = rt.block_on(async move {
        let cert = olo_pqc::tls::generate_mldsa87_self_signed("olo-armadad").map_err(|e| format!("ML-DSA-87 cert error: {e}"))?;
        let sha384_hex = cert.sha384_hex.clone();
        let server_cfg = build_quic_server_config(&cert)?;

        let bind_str = bind_addr_opt.or_else(|| std::env::var("OLO_ARMADA_QUIC_BIND").ok().filter(|s| !s.trim().is_empty())).unwrap_or_else(|| format!("{}:0", Ipv4Addr::LOCALHOST));
        let bind_addr: SocketAddr = bind_str.parse().map_err(|e| format!("invalid QUIC bind address `{bind_str}`: {e}"))?;
        // (A port the host fixed may still be held a moment by the bridge of a connection
        // just ended, which ends as its SSH channel closes: a reconnecting app found it
        // "already in use" and fell back to SSH.)
        let held_until = std::time::Instant::now() + Duration::from_secs(3);
        let endpoint = loop {
            match quinn::Endpoint::server(server_cfg.clone(), bind_addr) {
                Ok(endpoint) => break endpoint,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && bind_addr.port() != 0 && std::time::Instant::now() < held_until => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => return Err(format!("bind QUIC UDP socket on {bind_addr}: {e}")),
            }
        };
        let local_addr = endpoint.local_addr().map_err(|e| e.to_string())?;
        let port = local_addr.port();
        let token = format!("{}{}", new_id().replace('-', ""), new_id().replace('-', ""));

        // Determine verified vs claimed attribution based on SSH key fingerprint (set by sshd authorized_keys env).
        let env_fp = std::env::var("OLO_ARMADA_KEY_FP").ok().filter(|s| !s.is_empty());
        let auth_level = match key_fingerprint.or(env_fp) {
            Some(fp) => AuthLevel::VerifiedKey { fingerprint: fp },
            None => AuthLevel::ClaimedHandle { handle: user_handle.clone(), email: user_email.clone() },
        };
        let identity = UserIdentity { handle: user_handle, email: user_email, display_name, auth_level: auth_level.clone() };

        // Print 1-line JSON bootstrap to SSH stdout so the desktop client can connect over QUIC.
        let ready = serde_json::json!({
            "ready": true,
            "bind": local_addr.ip().to_string(),
            "port": port,
            "cert_sha384": sha384_hex,
            "token": token,
            "auth_level": auth_level,
        });
        println!("{ready}");

        // (Its SSH channel is the app's: closed, the app gone or given up on this way in,
        // the bridge ends with it at once and its port is free. It served on till QUIC
        // gave up, a minute, holding the port: a host whose QUIC port is fixed took no
        // other connection by QUIC meanwhile.)
        let channel_closed = async {
            let mut input = tokio::io::stdin();
            let mut buf = [0u8; 256];
            while tokio::io::AsyncReadExt::read(&mut input, &mut buf).await.is_ok_and(|n| n > 0) {}
        };
        tokio::select! {
            served = serve(endpoint, token, identity, sock_path) => served,
            () = channel_closed => Ok(()),
        }
    });
    // (Nothing left waited on: what a request it was answering does is the daemon's.)
    rt.shutdown_timeout(Duration::from_millis(500));
    served
}

/// The QUIC connection the app makes to `endpoint`, its requests passed to the daemon at
/// `sock_path` as `identity`'s, each stream opened with `token`.
async fn serve(endpoint: quinn::Endpoint, token: String, identity: UserIdentity, sock_path: PathBuf) -> Result<(), String> {
    let bridge_port = endpoint.local_addr().map_err(|e| e.to_string())?.port();
    {
        // Wait up to 30 seconds for the first client connection, then serve until disconnected.
        let incoming = tokio::time::timeout(Duration::from_secs(30), endpoint.accept())
            .await
            .map_err(|_| "timed out waiting for QUIC client connection".to_owned())?
            .ok_or_else(|| "QUIC endpoint closed".to_owned())?;
        let conn = incoming.await.map_err(|e| format!("QUIC handshake failed: {e}"))?;

        loop {
            let Ok((mut send, recv)) = conn.accept_bi().await else {
                break;
            };
            let expected_tok = token.clone();
            let sock = sock_path.clone();
            let ident = identity.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(recv);
                let mut header = String::new();
                // (Who is asking, said at once and in a line of a header's length: before the
                // token was checked, a line that never ended grew the bridge with what came.)
                if !matches!(tokio::time::timeout(AUTH_WAIT, bounded_line(&mut reader, MAX_HEADER, &mut header)).await, Ok(Some(()))) {
                    let _ = send.finish();
                    return;
                }
                let h = header.trim();
                if let Some(rest) = h.strip_prefix("AUTH ") {
                    let mut parts = rest.split_whitespace();
                    let tok = parts.next().unwrap_or("");
                    let mode = parts.next().unwrap_or("RPC");
                    if tok != expected_tok {
                        let _ = send.write_all(b"{\"ok\":false,\"error\":\"unauthorized\"}\n").await;
                        let _ = send.finish();
                        return;
                    }
                    // (The app run's keys channel: the daemon's lines out, its answers in.)
                    if mode == "KEYS" {
                        let writer = parts.next().unwrap_or("").to_owned();
                        if !olo_armada_proto::keys::writer_ok(&writer) {
                            let _ = send.finish();
                            return;
                        }
                        let Ok(mut daemon) = tokio::net::UnixStream::connect(&sock).await else {
                            let _ = send.finish();
                            return;
                        };
                        if daemon.write_all(format!("{} {writer}\n", olo_armada_proto::keys::KEYS_HEADER).as_bytes()).await.is_err() {
                            return;
                        }
                        let (mut from_daemon, mut to_daemon) = daemon.into_split();
                        let mut from_app = reader;
                        let inward = async {
                            let _ = tokio::io::copy(&mut from_app, &mut to_daemon).await;
                            let _ = to_daemon.shutdown().await;
                        };
                        let outward = async {
                            let _ = tokio::io::copy(&mut from_daemon, &mut send).await;
                            let _ = send.finish();
                        };
                        tokio::join!(inward, outward);
                        return;
                    }
                    // (A file's bytes, or a person's file manager over the host's home: its
                    // header on the next line, the person in it this bridge's, whatever the
                    // app said; then the bytes both ways.)
                    use olo_armada_proto::{account_login, files, folders, helm, ports};
                    let helm_stream = mode == helm::HEADER || mode == olo_armada_proto::helm_preview::HELM_PREVIEW_HEADER;
                    if mode == files::FILES_HEADER || mode == folders::FOLDERS_HEADER || mode == ports::HEADER || mode == account_login::HEADER || helm_stream {
                        let most = if mode == account_login::HEADER { account_login::MAX_HEADER } else if mode == files::FILES_HEADER { files::MAX_FILES_HEADER } else { folders::MAX_ASK };
                        let mut said = String::new();
                        if !matches!(tokio::time::timeout(AUTH_WAIT, bounded_line(&mut reader, most as u64, &mut said)).await, Ok(Some(()))) {
                            let _ = send.finish();
                            return;
                        }
                        let json = if helm_stream {
                            serde_json::to_string(&ident).ok()
                        } else if mode == files::FILES_HEADER {
                            serde_json::from_str::<files::FileHeader>(said.trim()).ok().and_then(|mut h| {
                                h.user = Some(ident.clone());
                                serde_json::to_string(&h).ok()
                            })
                        } else if mode == account_login::HEADER {
                            account_login::Open::forwarded(said.as_bytes(), &ident).and_then(|h| serde_json::to_string(&h).ok())
                        } else if mode == ports::HEADER {
                            serde_json::from_str::<ports::Open>(said.trim()).ok().and_then(|mut h| {
                                h.user = ident.clone();
                                serde_json::to_string(&h).ok()
                            })
                        } else {
                            serde_json::from_str::<folders::FolderHeader>(said.trim()).ok().and_then(|mut h| {
                                h.user = Some(ident.clone());
                                serde_json::to_string(&h).ok()
                            })
                        };
                        let (Ok(mut daemon), Some(json)) = (tokio::net::UnixStream::connect(&sock).await, json) else {
                            let _ = send.finish();
                            return;
                        };
                        if daemon.write_all(format!("{mode} {json}\n").as_bytes()).await.is_err() {
                            let _ = send.finish();
                            return;
                        }
                        let (mut from_daemon, mut to_daemon) = daemon.into_split();
                        let mut from_app = reader;
                        let inward = async {
                            let _ = tokio::io::copy(&mut from_app, &mut to_daemon).await;
                            let _ = to_daemon.shutdown().await;
                        };
                        let outward = async {
                            let _ = tokio::io::copy(&mut from_daemon, &mut send).await;
                            let _ = send.finish();
                        };
                        tokio::join!(inward, outward);
                        return;
                    }
                    // (A job's log, as `oa job log` has it on the host: its ask on the next
                    // line, then the log's first line and its bytes out.)
                    if mode == olo_armada_proto::job_log::JOB_LOG_HEADER {
                        use olo_armada_proto::job_log::{JOB_LOG_HEADER, JobLogAsk, MAX_ASK};
                        let mut said = String::new();
                        if !matches!(tokio::time::timeout(AUTH_WAIT, bounded_line(&mut reader, MAX_ASK as u64, &mut said)).await, Ok(Some(()))) {
                            let _ = send.finish();
                            return;
                        }
                        let ask = serde_json::from_str::<JobLogAsk>(said.trim()).ok().and_then(|ask| serde_json::to_string(&ask).ok());
                        let (Ok(mut daemon), Some(json)) = (tokio::net::UnixStream::connect(&sock).await, ask) else {
                            let _ = send.finish();
                            return;
                        };
                        if daemon.write_all(format!("{JOB_LOG_HEADER} {json}\n").as_bytes()).await.is_err() {
                            let _ = send.finish();
                            return;
                        }
                        let (mut from_daemon, mut to_daemon) = daemon.into_split();
                        let mut from_app = reader;
                        let inward = async {
                            let _ = tokio::io::copy(&mut from_app, &mut to_daemon).await;
                            let _ = to_daemon.shutdown().await;
                        };
                        let outward = async {
                            let _ = tokio::io::copy(&mut from_daemon, &mut send).await;
                            let _ = send.finish();
                        };
                        tokio::join!(inward, outward);
                        return;
                    }
                    // (A person's app's presence channel: its header on the next line, of
                    // which only the channel it replaces is the app's; who is present is this
                    // bridge's person, come by QUIC. Then pushes out, where it is in.)
                    if mode == olo_armada_proto::presence::PRESENT_HEADER {
                        use olo_armada_proto::presence::{PRESENT_HEADER, PresenceVia, Presenting};
                        let mut said = String::new();
                        if !matches!(tokio::time::timeout(AUTH_WAIT, bounded_line(&mut reader, MAX_HEADER, &mut said)).await, Ok(Some(()))) {
                            let _ = send.finish();
                            return;
                        }
                        let app: Presenting = serde_json::from_str(said.trim()).unwrap_or_default();
                        let header = Presenting {
                            ports: crate::stdio_bridge::support(app.ports.version, Some(bridge_port)),
                            quick: olo_armada_proto::quick::supported(app.quick),
                            wire: app.wire,
                            user: Some(ident.clone()),
                            via: Some(PresenceVia::Quic),
                            replaces: app.replaces,
                            draws: app.draws,
                            scoped_pty: app.scoped_pty,
                        };
                        let (Ok(mut daemon), Ok(json)) = (tokio::net::UnixStream::connect(&sock).await, serde_json::to_string(&header)) else {
                            let _ = send.finish();
                            return;
                        };
                        if daemon.write_all(format!("{PRESENT_HEADER} {json}\n").as_bytes()).await.is_err() {
                            let _ = send.finish();
                            return;
                        }
                        let (mut from_daemon, mut to_daemon) = daemon.into_split();
                        let mut from_app = reader;
                        let inward = async {
                            let _ = tokio::io::copy(&mut from_app, &mut to_daemon).await;
                            let _ = to_daemon.shutdown().await;
                        };
                        let outward = async {
                            let _ = tokio::io::copy(&mut from_daemon, &mut send).await;
                            let _ = send.finish();
                        };
                        tokio::join!(inward, outward);
                        return;
                    }
                    if mode == "PUSH" {
                        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(128);
                        std::thread::spawn(move || {
                            if let Ok(iter) = unix_subscribe_push(&sock) {
                                for push in iter {
                                    if let Ok(j) = serde_json::to_string(&push)
                                        && tx.try_send(j).is_err()
                                    {
                                        // Drop slow push client rather than growing memory unboundedly.
                                        break;
                                    }
                                }
                            }
                        });
                        while let Some(j) = rx.recv().await {
                            if send.write_all(format!("{j}\n").as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        let _ = send.finish();
                        return;
                    }
                } else {
                    let _ = send.finish();
                    return;
                }

                let mut line = String::new();
                while bounded_line(&mut reader, olo_armada_core::endpoints::MAX_REQUEST_LINE as u64, &mut line).await.is_some() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        let reply = match serde_json::from_str::<RpcEnvelope>(trimmed) {
                            Ok(mut env) => {
                                // Stamp daemon-verified user identity onto every RPC!
                                env.caller.user = Some(ident.clone());
                                let s = sock.clone();
                                // (The level of the wire the app reads, passed on as it said it.)
                                let wire = olo_armada_proto::wire_of(trimmed);
                                tokio::task::spawn_blocking(move || unix_rpc_at(&s, &env, wire)).await.unwrap_or_else(|e| Err(e.to_string())).unwrap_or_else(|e| RpcReply::err(0, "daemon_unreachable", e))
                            }
                            Err(e) => RpcReply::err(0, "invalid_json", e.to_string()),
                        };
                        if let Ok(out) = serde_json::to_string(&reply)
                            && send.write_all(format!("{out}\n").as_bytes()).await.is_err()
                        {
                            break;
                        }
                    }
                    line.clear();
                }
                let _ = send.finish();
            });
        }
        Ok(())
    }
}

/// The longest header a stream may begin with, and how long it has to say it.
const MAX_HEADER: u64 = 4096;
const AUTH_WAIT: Duration = Duration::from_secs(10);

/// The next line of `reader` into `out`, of at most `max` bytes with its end: None at the
/// end, on an error, or where it is longer.
async fn bounded_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R, max: u64, out: &mut String) -> Option<()> {
    out.clear();
    let n = (&mut *reader).take(max).read_line(out).await.ok()?;
    (n > 0 && (out.ends_with('\n') || (n as u64) < max)).then_some(())
}

fn build_quic_server_config(cert: &olo_pqc::tls::MlDsa87Cert) -> Result<quinn::ServerConfig, String> {
    let mut tls_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(olo_pqc::tls::strict_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS13 config error: {e}"))?
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.clone()], rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key.clone_key()))
        .map_err(|e| format!("ML-DSA-87 cert config error: {e}"))?;
    tls_cfg.alpn_protocols = vec![QUIC_ALPN.to_vec()];
    let quic_crypto = quinn::crypto::rustls::QuicServerConfig::with_initial(Arc::new(tls_cfg), olo_pqc::tls::quic_initial_suite()).map_err(|e| format!("QUIC crypto error: {e}"))?;
    let mut server_cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(Duration::from_secs(60).try_into().unwrap()));
    transport.keep_alive_interval(Some(Duration::from_secs(15)));
    server_cfg.transport_config(Arc::new(transport));
    Ok(server_cfg)
}
