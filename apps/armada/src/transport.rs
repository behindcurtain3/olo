//! Client transport & native Rust SSH runner for `Olo Agent Armada`:
//!
//! - Local host (`address == "local"`): connects directly to `olo-armadad`'s
//!   Unix socket (`~/.local/state/olo-armada/armadad.sock`).
//! - Remote host: authenticates via native Rust SSH (`russh`) using SSH Agent
//!   (`SSH_AUTH_SOCK`, Olo Passwords' SSH agent, or 1Password agent), an `op://`
//!   in-memory key reference, or a local SSH private key file (`~/.ssh/id_ed25519`),
//!   then launches `olo-armadad quic-bridge` and opens a post-quantum
//!   **CNSA 2.0 QUIC** session (ML-DSA-87 SHA-384 pinned). If direct UDP is
//!   firewalled or the host enforces loopback-only QUIC, it falls back
//!   automatically to multiplexed SSH channels (`olo-armadad stdio-bridge`).

use std::io::{BufRead, BufReader, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use olo_armada_proto::{AuthLevel, CallerContext, ENV_SOCK, PROTOCOL_VERSION, QUIC_ALPN, Request, ResponseData, RpcEnvelope, RpcReply, SOCKET_NAME, ServerPush, UserIdentity, op_cli};
use russh::keys::HashAlg;
#[cfg(unix)]
use russh::keys::agent::{AgentIdentity, client::AgentClient};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};

use crate::config::{HostEntry, LocalUserConfig, SshAuth};

/// Information about the SSH key that succeeded during authentication.
#[derive(Clone, Debug)]
pub struct AuthenticatedKeyInfo {
    /// OpenSSH `authorized_keys` public key line (`ssh-ed25519 AAAA...`), when available.
    pub openssh_pubkey: Option<String>,
    /// SHA-256 fingerprint (`SHA256:...`).
    pub fingerprint: String,
}

/// Output captured from a remote SSH command execution.
#[derive(Clone, Debug)]
pub struct ExecOutput {
    pub exit_code: u32,
    pub stdout: String,
    pub stderr: String,
}

/// How long the app waits for the daemon's answer on this computer, beyond what the
/// daemon may hold it (`Request::held_before_answer`, a pin's run asked for now).
pub(crate) const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// How long a request's answer over SSH is waited for, its channel and the bridge on the
/// host started, beyond what the daemon may hold it.
const SSH_ANSWER_WAIT: Duration = Duration::from_secs(35);

/// The dial, Hello, presence and initial listing share this deadline.
pub(crate) const CONNECT_WAIT: Duration = Duration::from_secs(75);

pub(crate) fn remaining(deadline: Instant) -> Result<Duration, String> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or_else(|| olo_kit::en!("the host didn't answer").to_owned())
}

async fn until<T>(deadline: Option<Instant>, work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    match deadline {
        Some(end) => tokio::time::timeout_at(end.into(), work).await.map_err(|_| olo_kit::en!("the host didn't answer").to_owned())?,
        None => work.await,
    }
}

/// A dial can reuse the key already unlocked for this host choice. A late
/// reply from another dial must never change whether this one can retry.
#[derive(Default)]
pub(crate) struct SignIn {
    target: Option<(String, String, SshAuth)>,
    key: std::sync::OnceLock<Arc<russh::keys::PrivateKey>>,
    needs_person: AtomicBool,
    pub(super) background: AtomicBool,
    cancelled: AtomicBool,
    wake: tokio::sync::Notify,
    socket: std::sync::Mutex<Option<std::os::unix::net::UnixStream>>,
    opening: std::sync::OnceLock<std::sync::Weak<Heard>>,
}

impl SignIn {
    pub(crate) fn matches(&self, host: &HostEntry) -> bool {
        self.target.as_ref().is_some_and(|(id, address, auth)| *id == host.id && *address == host.address && *auth == host.effective_ssh_auth())
    }

    pub(crate) fn next(&self, host: &HostEntry) -> Self {
        Self { target: Some((host.id.clone(), host.address.clone(), host.effective_ssh_auth())), key: if self.matches(host) { self.key.clone() } else { Default::default() }, ..Self::default() }
    }

    // Each dial has one worker. Wake the part it is waiting for, without
    // waiting for that worker on the window thread.
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.wake.notify_one();
        if let Some(stream) = self.socket.lock().unwrap().take() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(heard) = self.opening.get().and_then(std::sync::Weak::upgrade) {
            heard.end();
        }
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) { Err(String::new()) } else { Ok(()) }
    }

    fn watch(&self, stream: &std::os::unix::net::UnixStream) -> Result<Watching<'_>, String> {
        let watched = stream.try_clone().map_err(|e| e.to_string())?;
        let mut socket = self.socket.lock().unwrap();
        self.check()?;
        *socket = Some(watched);
        Ok(Watching(self))
    }

    pub(crate) fn needs_person(&self) -> bool {
        self.needs_person.load(Ordering::Acquire)
    }
}

struct Watching<'a>(&'a SignIn);

impl Drop for Watching<'_> {
    fn drop(&mut self) {
        self.0.socket.lock().unwrap().take();
    }
}

async fn during_dial<T>(dial: Option<&SignIn>, work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    let Some(dial) = dial else { return work.await };
    dial.check()?;
    tokio::select! {
        _ = dial.wake.notified() => Err(String::new()),
        result = work => result,
    }
}

/// Live connection handle usable from the client's worker thread.
#[derive(Clone)]
pub enum ArmadaConn {
    #[cfg(unix)]
    LocalUnix {
        sock_path: PathBuf,
        user: UserIdentity,
        next_id: Arc<AtomicU64>,
        /// [`ANSWER_WAIT`]; a test's own, shorter.
        wait: Duration,
    },
    RemoteQuic {
        rt: Arc<tokio::runtime::Runtime>,
        conn: quinn::Connection,
        /// The SSH connection the bridge was started over: commands run as the account
        /// there go down it too ([`HostShell`]).
        ssh: Arc<russh::client::Handle<SshClientHandler>>,
        token: String,
        user: UserIdentity,
        next_id: Arc<AtomicU64>,
        /// Its bridge was started with the person in its flags, the host's daemon older
        /// than `bridge` ([`ArmadaConn::person_on_command_line`]).
        older: bool,
    },
    RemoteSshStdio {
        rt: Arc<tokio::runtime::Runtime>,
        ssh: Arc<russh::client::Handle<SshClientHandler>>,
        user: UserIdentity,
        key_fp: Option<String>,
        next_id: Arc<AtomicU64>,
        /// The host's daemon is older than `bridge`, as the first bridge started found:
        /// its bridges are started with the person in their flags.
        older: Arc<AtomicBool>,
        /// TCP connect round trip measured when opening the SSH session.
        rtt: Duration,
    },
}

/// Parse `[ssh://][user@]host[:port]` into `(user, host, port)`.
pub fn parse_ssh_address(addr: &str) -> (String, String, u16) {
    let trimmed = addr.trim();
    let without_scheme = trimmed.strip_prefix("ssh://").unwrap_or(trimmed).trim_end_matches('/');
    let (user, host_port) = match without_scheme.split_once('@') {
        Some((u, hp)) if !u.trim().is_empty() => (u.trim().to_owned(), hp.trim()),
        _ => (olo_armada_proto::DEFAULT_HOST_USER.to_owned(), without_scheme),
    };
    if let Some(rest) = host_port.strip_prefix('[')
        && let Some((v6, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()).unwrap_or(22);
        return (user, v6.to_owned(), port);
    }
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_owned(), p.parse().unwrap_or(22)),
        _ => (host_port.to_owned(), 22),
    };
    (user, host, port)
}

/// Derive a clean short display label from an SSH address (e.g. `sam@build.example:22` -> `build`).
pub fn default_host_label(address: &str) -> String {
    let trimmed = address.trim();
    if trimmed.eq_ignore_ascii_case("local") {
        return crate::config::THIS_COMPUTER.into();
    }
    let (_, host, _) = parse_ssh_address(trimmed);
    if host.is_empty() {
        return trimmed.to_owned();
    }
    let is_numeric = host.contains(':') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if is_numeric { host } else { host.split('.').next().unwrap_or(&host).to_owned() }
}

/// Expand leading `~/` against `$HOME`.
pub fn expand_tilde(path: &str) -> PathBuf {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(trimmed)
}

/// Candidate SSH agent socket paths in priority order:
/// `SSH_AUTH_SOCK` -> Olo Passwords' SSH agent -> 1Password Linux/macOS agent sockets.
#[cfg(unix)]
pub fn discover_agent_sockets() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if p.exists() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Ok(env_sock) = std::env::var("SSH_AUTH_SOCK")
        && !env_sock.is_empty()
    {
        push_unique(PathBuf::from(env_sock));
    }
    push_unique(olo_xdg::ssh_agent_socket());
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        let h = PathBuf::from(&home);
        push_unique(h.join(".1password/agent.sock"));
        push_unique(h.join("Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock"));
    }
    out
}

/// Default local SSH identity files tried in `SshAuth::Auto` mode.
pub fn default_identity_files() -> Vec<PathBuf> {
    let Ok(home) = std::env::var("HOME") else { return Vec::new() };
    if home.is_empty() {
        return Vec::new();
    }
    let ssh_dir = PathBuf::from(home).join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"].into_iter().map(|n| ssh_dir.join(n)).filter(|p| p.is_file()).collect()
}

/// Format an `ssh_key::PublicKey` as a single-line OpenSSH `authorized_keys` entry.
fn pubkey_openssh_line(pk: &russh::keys::PublicKey) -> Option<String> {
    pk.to_openssh().ok()
}

impl ArmadaConn {
    /// Human label for the active transport (`Local Socket`, `CNSA 2.0 QUIC`, `SSH Tunnel`).
    pub fn transport_label(&self) -> &'static str {
        match self {
            #[cfg(unix)]
            Self::LocalUnix { .. } => "Local Socket",
            Self::RemoteQuic { .. } => "CNSA 2.0 QUIC",
            Self::RemoteSshStdio { .. } => "SSH Tunnel",
        }
    }

    /// Connect to either `"local"` Unix socket or a remote SSH -> CNSA 2.0 QUIC (or SSH fallback) host.
    pub fn connect(host: &HostEntry, local_user: &LocalUserConfig) -> Result<(Self, ResponseData), String> {
        let sign_in = SignIn::default();
        let deadline = Instant::now() + CONNECT_WAIT;
        let conn = Self::connect_until(host, local_user, &sign_in, deadline)?;
        let hello = conn.hello(&sign_in, deadline)?;
        Ok((conn, hello))
    }

    pub(super) fn hello(&self, dial: &SignIn, deadline: Instant) -> Result<ResponseData, String> {
        let request = Request::Hello { protocol_version: PROTOCOL_VERSION, client_name: "olo-armada".into(), user: self.user().clone() };
        self.read_until(request, dial, deadline)
    }

    pub(super) fn read_until(&self, request: Request, dial: &SignIn, deadline: Instant) -> Result<ResponseData, String> {
        let reply = self.call_reply_until(request, Some(deadline), Some(dial))?;
        if !reply.ok {
            return Err(reply.error.unwrap_or_else(|| olo_kit::en!("daemon error").into()));
        }
        Ok(reply.data.unwrap_or(ResponseData::Ok))
    }

    pub(super) fn connect_until(host: &HostEntry, local_user: &LocalUserConfig, sign_in: &SignIn, deadline: Instant) -> Result<Self, String> {
        #[cfg(test)]
        test_roads::may_connect(host, "ArmadaConn::connect");
        sign_in.check()?;
        if host.is_local() {
            #[cfg(unix)]
            {
                let sock_path = match &host.socket_path {
                    Some(sock) => PathBuf::from(sock),
                    // (The account's daemon: a test's host names a socket of its own, never
                    // this, whatever its environment names.)
                    None => crate::config::account_file(std::env::var(ENV_SOCK).ok().filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
                        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
                        PathBuf::from(home).join(".local/state/olo-armada").join(SOCKET_NAME)
                    })),
                };
                let user =
                    UserIdentity { handle: local_user.handle.clone(), email: local_user.email.clone(), display_name: local_user.display_name.clone(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
                return Ok(Self::LocalUnix { sock_path, user, next_id: Arc::new(AtomicU64::new(1)), wait: ANSWER_WAIT });
            }
            #[cfg(not(unix))]
            return Err("local unix socket not supported on this OS".into());
        }

        let (ssh_user, ssh_host, ssh_port) = parse_ssh_address(&host.address);
        let auth = host.effective_ssh_auth();

        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().map_err(|e| e.to_string())?;

        enum Connected {
            Quic { conn: quinn::Connection, ssh: Arc<russh::client::Handle<SshClientHandler>>, token: String, user: UserIdentity },
            SshStdio { ssh: Arc<russh::client::Handle<SshClientHandler>>, user: UserIdentity, key_fp: Option<String>, rtt: Duration },
        }
        // (Whether the host's daemon is older than `bridge`: found by the first bridge
        // started, QUIC's or the SSH fallback's, and kept for this connection alone.)
        let older = AtomicBool::new(false);

        // (The person's SSH keys reach the host's terminals by the keys channel, not by an
        // agent forwarded: `keys_channel.rs`.)
        let connected = rt.block_on(during_dial(
            Some(sign_in),
            until(Some(deadline), async {
                let (handle, key_info, rtt, peer) = connect_and_auth_ssh_timed(&ssh_user, &ssh_host, ssh_port, &auth, None, sign_in).await?;
                let ssh = Arc::new(handle);
                // Try primary CNSA 2.0 QUIC bridge first; if UDP is firewalled or bound loopback-only
                // on a remote host, fall back transparently to SSH-multiplexed `stdio-bridge`.
                // (A host QUIC didn't reach a little while ago isn't tried again each time:
                // four seconds of every connection, and of each try at connecting again, went
                // on waiting for UDP that a firewall drops.)
                let place = format!("{ssh_host}:{ssh_port}");
                let tried = if quic_lately_failed(&place) { Err("it didn’t pass a little while ago".to_owned()) } else { try_bootstrap_quic(ssh.clone(), peer, local_user, &key_info, &older).await };
                match tried {
                    Ok((conn, token, user)) => Ok::<Connected, String>(Connected::Quic { conn, ssh, token, user }),
                    Err(quic_err) => {
                        quic_failed(&place, &quic_err);
                        tracing::info!("QUIC bootstrap unavailable ({quic_err}); falling back to the SSH bridge");
                        let auth_level = AuthLevel::VerifiedKey { fingerprint: key_info.fingerprint.clone() };
                        let user = UserIdentity { handle: local_user.handle.clone(), email: local_user.email.clone(), display_name: local_user.display_name.clone(), auth_level };
                        Ok(Connected::SshStdio { ssh, user, key_fp: Some(key_info.fingerprint), rtt })
                    }
                }
            }),
        ));
        let connected = match connected {
            Ok(connected) => connected,
            Err(why) => {
                // The system resolver can still be finishing a lookup after its timeout.
                rt.shutdown_background();
                return Err(why);
            }
        };

        Ok(match connected {
            Connected::Quic { conn, ssh, token, user } => Self::RemoteQuic { rt: Arc::new(rt), conn, ssh, token, user, next_id: Arc::new(AtomicU64::new(1)), older: older.into_inner() },
            Connected::SshStdio { ssh, user, key_fp, rtt } => Self::RemoteSshStdio { rt: Arc::new(rt), ssh, user, key_fp, next_id: Arc::new(AtomicU64::new(1)), older: Arc::new(older), rtt },
        })
    }

    /// A route change can leave QUIC working while SSH, which keeps the bridge
    /// open and carries shell commands, still uses the old address.
    pub(crate) fn probe(self: &Arc<Self>) -> bool {
        const WAIT: Duration = Duration::from_secs(5);
        let (rt, ssh) = match &**self {
            Self::RemoteQuic { rt, ssh, .. } | Self::RemoteSshStdio { rt, ssh, .. } => (rt, ssh),
            #[cfg(unix)]
            Self::LocalUnix { .. } => return true,
        };
        // Even sending the ping can stall on the old route. Reconnect this
        // window without closing the handle under a transfer still using it.
        matches!(rt.block_on(ssh.probe_alive(WAIT)), russh::client::PingProbe::Alive) && self.ordered().call_reply(Request::DaemonStatus, WAIT).is_ok()
    }

    /// How commands are run as the host's account: here for this computer's own, over
    /// the connection's SSH for a far one. (Under test, this computer's answers what the
    /// test gave: `test_roads::shell`.)
    #[cfg_attr(test, track_caller)]
    pub fn shell(&self) -> HostShell {
        match self {
            #[cfg(all(unix, not(test)))]
            Self::LocalUnix { .. } => HostShell::Local,
            #[cfg(all(unix, test))]
            Self::LocalUnix { sock_path, .. } => test_roads::shell(sock_path),
            Self::RemoteQuic { ssh, .. } | Self::RemoteSshStdio { ssh, .. } => HostShell::Ssh(ssh.clone()),
        }
    }

    /// Whether this connection's bridges on the host were started with the person's name,
    /// email and key fingerprint on their command lines, where every account there reads
    /// them: its daemon is older than `bridge`, which is told them in its first line of
    /// input. Said in the sidebar, with its Update….
    pub fn person_on_command_line(&self) -> bool {
        match self {
            #[cfg(unix)]
            Self::LocalUnix { .. } => false,
            Self::RemoteQuic { older, .. } => *older,
            Self::RemoteSshStdio { older, .. } => older.load(Ordering::Relaxed),
        }
    }

    /// Execute one synchronous RPC call against the connected `olo-armadad`.
    pub fn call(&self, request: Request) -> Result<ResponseData, String> {
        let reply = self.call_reply(request)?;
        if !reply.ok {
            return Err(reply.error.unwrap_or_else(|| olo_kit::en!("daemon error").into()));
        }
        Ok(reply.data.unwrap_or(ResponseData::Ok))
    }

    /// A request and the daemon's answer to it, whether it did what was asked or refused
    /// (`ok` false, with its words and code). `Err` is for an answer that never came: the
    /// connection, the bridge on the host, the daemon not there to ask.
    pub fn call_reply(&self, request: Request) -> Result<RpcReply, String> {
        self.call_reply_until(request, None, None)
    }

    fn call_reply_until(&self, request: Request, deadline: Option<Instant>, dial: Option<&SignIn>) -> Result<RpcReply, String> {
        // (Waited past what the daemon may hold it, on every road: a pin's run asked for now
        // is answered once it ends, at its deadline. Over QUIC no bound is the app's: the
        // host's server waits `Request::answered_within`, which holds it too.)
        let held = request.held_before_answer();
        match self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, user, next_id, wait } => {
                use std::os::unix::net::UnixStream;
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let env = RpcEnvelope { id, caller: CallerContext { user: Some(user.clone()), ..Default::default() }, request };
                #[cfg(test)]
                test_roads::socket(sock_path, "a call to the daemon");
                let mut stream = UnixStream::connect(sock_path).map_err(|e| olo_kit::en!("cannot connect to {}: {}", sock_path.display(), e))?;
                let _watch = dial.map(|d| d.watch(&stream)).transpose()?;
                let _ = stream.set_read_timeout(Some(*wait + held));
                let line = env.line().map_err(|e| e.to_string())?;
                stream.write_all(format!("{line}\n").as_bytes()).map_err(|e| e.to_string())?;
                stream.flush().map_err(|e| e.to_string())?;
                let mut reader = BufReader::new(stream);
                let mut resp_line = String::new();
                reader.read_line(&mut resp_line).map_err(|e| e.to_string())?;
                let reply: RpcReply = serde_json::from_str(&resp_line).map_err(|e| e.to_string())?;
                Ok(reply)
            }
            Self::RemoteQuic { rt, conn, token, user, next_id, .. } => {
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let env = RpcEnvelope { id, caller: CallerContext { user: Some(user.clone()), ..Default::default() }, request };
                rt.block_on(during_dial(
                    dial,
                    until(deadline, async {
                        use tokio::io::{AsyncBufReadExt as _, BufReader as TokioBufReader};
                        let (mut send, recv) = conn.open_bi().await.map_err(|e| format!("QUIC open_bi: {e}"))?;
                        let body = env.line().map_err(|e| e.to_string())?;
                        send.write_all(format!("AUTH {token} RPC\n{body}\n").as_bytes()).await.map_err(|e| format!("QUIC write: {e}"))?;
                        let _ = send.finish();
                        let mut reader = TokioBufReader::new(recv);
                        let mut line = String::new();
                        reader.read_line(&mut line).await.map_err(|e| format!("QUIC read: {e}"))?;
                        let reply: RpcReply = serde_json::from_str(&line).map_err(|e| format!("decode reply: {e}"))?;
                        Ok(reply)
                    }),
                ))
            }
            Self::RemoteSshStdio { rt, ssh, user, key_fp, next_id, older, .. } => {
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let env = RpcEnvelope { id, caller: CallerContext { user: Some(user.clone()), ..Default::default() }, request };
                let body = env.line().map_err(|e| e.to_string())?;
                let out = loop {
                    let flags = older.load(Ordering::Relaxed);
                    let (cmd, mut input) = bridge_start("rpc", user, key_fp.as_deref(), None, flags);
                    input.extend_from_slice(format!("{body}\n").as_bytes());
                    let out = rt.block_on(during_dial(dial, until(deadline, ssh_exec(ssh, "Asking the host's daemon", &cmd, LinePath::Account, Some(&input), SSH_ANSWER_WAIT + held, |_| {}))))?;
                    // (A daemon older than `bridge` refuses it before it reads anything: asked
                    // again with the flags, as every bridge of this connection is from now.)
                    if !flags && olo_armada_proto::bridge::refused_by_older(Some(out.exit_code), &out.stdout, &out.stderr) {
                        older.store(true, Ordering::Relaxed);
                        continue;
                    }
                    break out;
                };
                let line = out.stdout.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                if line.is_empty() {
                    let detail = out.stderr.trim();
                    return Err(if detail.is_empty() {
                        olo_kit::en!("the host’s bridge returned no reply (is olo-armadad installed and running on this host?)").into()
                    } else {
                        olo_kit::en!("the host’s bridge: {}", detail)
                    });
                }
                let reply: RpcReply = serde_json::from_str(line).map_err(|e| format!("decode reply `{line}`: {e}"))?;
                Ok(reply)
            }
        }
    }

    /// Estimated link round trip for this connection: QUIC's live RTT, SSH's TCP connect
    /// round trip, or 5 ms on this computer.
    pub fn round_trip(&self) -> Duration {
        match self {
            #[cfg(unix)]
            Self::LocalUnix { .. } => Duration::from_millis(5),
            Self::RemoteQuic { conn, .. } => conn.rtt(),
            Self::RemoteSshStdio { rtt, .. } => *rtt,
        }
    }

    /// Whether opening a fresh RPC stream on this connection has to start a remote SSH bridge
    /// process (and so needs a wider setup budget before the first reply arrives).
    pub fn opens_remote_bridge(&self) -> bool {
        matches!(self, Self::RemoteSshStdio { .. })
    }

    /// A line to the daemon for requests that are made one after another by one thread
    /// (snapshots, host checks). Keeps one persistent stream over both SSH and QUIC and
    /// enforces `wait` on all three transports.
    pub fn ordered(self: &Arc<Self>) -> OrderedLink {
        OrderedLink { conn: self.clone(), channel: None, quic: None, pending: ReplyLines::default() }
    }

    /// Opens one full-duplex, ordered JSON-lines RPC pipe for pipelined terminal input
    /// ([`RpcPipe`]): each key goes straight onto the wire without waiting for earlier answers,
    /// while replies and stream breaks come back through `on_event`.
    pub fn open_rpc_pipe(self: &Arc<Self>, open_wait: Duration, on_event: impl Fn(PipeEvent) + Send + Sync + 'static) -> Result<RpcPipe, String> {
        let on_event = Arc::new(on_event);
        match &**self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, .. } => {
                use std::os::unix::net::UnixStream;
                #[cfg(test)]
                test_roads::socket(sock_path, "pipelined terminal input");
                let stream = UnixStream::connect(sock_path).map_err(|e| olo_kit::en!("cannot connect to {}: {}", sock_path.display(), e))?;
                let read_stream = stream.try_clone().map_err(|e| e.to_string())?;
                let shut_w = Arc::new(stream.try_clone().map_err(|e| e.to_string())?);
                let shut_drop = shut_w.clone();
                let (tx, rx) = std::sync::mpsc::channel::<String>();
                std::thread::Builder::new()
                    .name("armada-pty-pipe-w".into())
                    .spawn(move || {
                        let mut stream = stream;
                        while let Ok(line) = rx.recv() {
                            if stream.write_all(line.as_bytes()).is_err() || stream.flush().is_err() {
                                let _ = shut_w.shutdown(std::net::Shutdown::Both);
                                break;
                            }
                        }
                    })
                    .map_err(|e| e.to_string())?;
                std::thread::Builder::new()
                    .name("armada-pty-pipe-r".into())
                    .spawn(move || {
                        let mut reader = BufReader::new(read_stream);
                        let mut line = String::new();
                        loop {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) => {
                                    on_event(PipeEvent::Broken("local socket closed".into()));
                                    break;
                                }
                                Ok(_) => {
                                    let trimmed = line.trim();
                                    if trimmed.is_empty() {
                                        continue;
                                    }
                                    match serde_json::from_str::<RpcReply>(trimmed) {
                                        Ok(reply) => on_event(PipeEvent::Reply(Box::new(reply))),
                                        Err(e) => {
                                            on_event(PipeEvent::Broken(format!("decode reply: {e}")));
                                            break;
                                        }
                                    }
                                }
                                Err(e) => {
                                    on_event(PipeEvent::Broken(e.to_string()));
                                    break;
                                }
                            }
                        }
                    })
                    .map_err(|e| e.to_string())?;
                Ok(RpcPipe {
                    conn: self.clone(),
                    tx: RpcPipeTx::Sync(tx),
                    close: Some(Box::new(move || {
                        let _ = shut_drop.shutdown(std::net::Shutdown::Both);
                    })),
                })
            }
            Self::RemoteQuic { rt, conn, token, .. } => {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
                let conn = conn.clone();
                let auth = format!("AUTH {token} RPC\n");
                rt.spawn(async move {
                    let opened = tokio::select! {
                        _ = &mut stop_rx => return,
                        res = tokio::time::timeout(open_wait, async {
                            let (mut send, recv) = conn.open_bi().await.map_err(|e| format!("QUIC open_bi: {e}"))?;
                            send.write_all(auth.as_bytes()).await.map_err(|e| format!("QUIC auth write: {e}"))?;
                            Ok::<_, String>((send, recv))
                        }) => res,
                    };
                    let (mut send, mut recv) = match opened {
                        Ok(Ok(pair)) => pair,
                        Ok(Err(why)) => {
                            on_event(PipeEvent::Broken(why));
                            return;
                        }
                        Err(_) => {
                            on_event(PipeEvent::Broken("QUIC RPC stream open timed out".into()));
                            return;
                        }
                    };
                    let mut pending = ReplyLines::default();
                    let mut buf = [0u8; 8192];
                    let mut broken: Option<String> = None;
                    loop {
                        tokio::select! {
                            _ = &mut stop_rx => break,
                            maybe = rx.recv() => match maybe {
                                Some(body) => {
                                    if let Err(e) = send.write_all(body.as_bytes()).await {
                                        broken = Some(format!("QUIC write: {e}"));
                                        break;
                                    }
                                }
                                None => break,
                            },
                            read = recv.read(&mut buf) => match read {
                                Ok(Some(n)) => {
                                    pending.receive(&buf[..n]);
                                    while let Some(line) = pending.next_line() {
                                        let trimmed = line.trim_ascii();
                                        if trimmed.is_empty() {
                                            continue;
                                        }
                                        match serde_json::from_slice::<RpcReply>(trimmed) {
                                            Ok(reply) => on_event(PipeEvent::Reply(Box::new(reply))),
                                            Err(e) => {
                                                broken = Some(format!("decode reply: {e}"));
                                                break;
                                            }
                                        }
                                    }
                                    if broken.is_some() {
                                        break;
                                    }
                                }
                                Ok(None) => {
                                    broken = Some("QUIC RPC stream closed".into());
                                    break;
                                }
                                Err(e) => {
                                    broken = Some(format!("QUIC read: {e}"));
                                    break;
                                }
                            },
                        }
                    }
                    let _ = send.finish();
                    let _ = recv.stop(0u32.into());
                    if let Some(why) = broken {
                        on_event(PipeEvent::Broken(why));
                    }
                });
                Ok(RpcPipe {
                    conn: self.clone(),
                    tx: RpcPipeTx::Async(tx),
                    close: Some(Box::new(move || {
                        let _ = stop_tx.send(());
                    })),
                })
            }
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
                let ssh = ssh.clone();
                let (cmd, hello) = bridge_start("rpc", user, key_fp.as_deref(), None, older.load(Ordering::Relaxed));
                rt.spawn(async move {
                    let opened = tokio::select! {
                        _ = &mut stop_rx => return,
                        res = tokio::time::timeout(open_wait, async {
                            let ch = ssh.channel_open_session().await.map_err(|e| format!("SSH open channel: {e}"))?;
                            exec_line(&ch, "Asking the host's daemon", &cmd, LinePath::Account).await?;
                            if !hello.is_empty() {
                                ch.data(&hello[..]).await.map_err(|e| format!("SSH write: {e}"))?;
                            }
                            Ok::<_, String>(ch)
                        }) => res,
                    };
                    let mut channel = match opened {
                        Ok(Ok(ch)) => ch,
                        Ok(Err(why)) => {
                            on_event(PipeEvent::Broken(why));
                            return;
                        }
                        Err(_) => {
                            on_event(PipeEvent::Broken("SSH RPC channel open timed out".into()));
                            return;
                        }
                    };
                    let mut pending = ReplyLines::default();
                    let mut broken: Option<String> = None;
                    loop {
                        tokio::select! {
                            _ = &mut stop_rx => break,
                            maybe = rx.recv() => match maybe {
                                Some(body) => {
                                    if let Err(e) = channel.data(body.as_bytes()).await {
                                        broken = Some(format!("SSH write: {e}"));
                                        break;
                                    }
                                }
                                None => break,
                            },
                            said = channel.wait() => match said {
                                Some(russh::ChannelMsg::Data { data }) => {
                                    pending.receive(&data);
                                    while let Some(line) = pending.next_line() {
                                        let trimmed = line.trim_ascii();
                                        if trimmed.is_empty() {
                                            continue;
                                        }
                                        match serde_json::from_slice::<RpcReply>(trimmed) {
                                            Ok(reply) => on_event(PipeEvent::Reply(Box::new(reply))),
                                            Err(e) => {
                                                broken = Some(format!("decode reply: {e}"));
                                                break;
                                            }
                                        }
                                    }
                                    if broken.is_some() {
                                        break;
                                    }
                                }
                                Some(russh::ChannelMsg::Eof | russh::ChannelMsg::Close | russh::ChannelMsg::ExitStatus { .. }) | None => {
                                    broken = Some(olo_kit::en!("the bridge on the host ended").to_owned());
                                    break;
                                }
                                Some(_) => {}
                            },
                        }
                    }
                    let _ = channel.eof().await;
                    let _ = channel.close().await;
                    if let Some(why) = broken {
                        on_event(PipeEvent::Broken(why));
                    }
                });
                Ok(RpcPipe {
                    conn: self.clone(),
                    tx: RpcPipeTx::Async(tx),
                    close: Some(Box::new(move || {
                        let _ = stop_tx.send(());
                    })),
                })
            }
        }
    }

    /// A keys channel opened for `writer` (`olo_armada_proto::keys`): this app's end of
    /// it, a socket that reads the daemon's lines and takes the answers. Shut down, the
    /// channel closes on the host too.
    pub fn open_keys(&self, writer: &str) -> Result<std::os::unix::net::UnixStream, String> {
        let keys = olo_armada_proto::keys::KEYS_HEADER;
        match self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{keys} {writer}\n")),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {keys} {writer}\n")),
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => {
                let (cmd, first) = bridge_start("keys", user, key_fp.as_deref(), Some(writer), older.load(Ordering::Relaxed));
                ssh_stream(rt, ssh, "The host's keys", cmd, first, false)
            }
        }
    }

    /// A file's stream (`olo_armada_proto::files`), asking `ask`: this app's end of it,
    /// where the daemon's answers are read and the bytes go. Let go, it ends on the host
    /// too (a file being put is taken away there).
    pub fn open_files(&self, ask: olo_armada_proto::files::FileAsk) -> Result<std::os::unix::net::UnixStream, String> {
        use olo_armada_proto::files::{FILES_HEADER, FileHeader};
        let user = match self {
            #[cfg(unix)]
            Self::LocalUnix { user, .. } => user,
            Self::RemoteQuic { user, .. } | Self::RemoteSshStdio { user, .. } => user,
        };
        let header = serde_json::to_string(&FileHeader { ask, user: Some(user.clone()) }).map_err(|e| e.to_string())?;
        match self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{FILES_HEADER} {header}\n")),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {FILES_HEADER}\n{header}\n")),
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => bridge_stream(rt, ssh, "files", user, key_fp.as_deref(), older, format!("{header}\n").as_bytes()),
        }
    }

    /// A job's log (`olo_armada_proto::job_log`), asking `ask`: this app's end of it, where
    /// the daemon's first line is read and then the log's bytes, as `oa job log` has them on
    /// the host. Let go, it ends on the host too (a log followed stops being read).
    pub fn open_job_log(&self, ask: &olo_armada_proto::job_log::JobLogAsk) -> Result<std::os::unix::net::UnixStream, String> {
        use olo_armada_proto::job_log::JOB_LOG_HEADER;
        let json = serde_json::to_string(ask).map_err(|e| e.to_string())?;
        match self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{JOB_LOG_HEADER} {json}\n")),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {JOB_LOG_HEADER}\n{json}\n")),
            Self::RemoteSshStdio { rt, ssh, .. } => ssh_stream(rt, ssh, "The host's job log", job_log_command(), format!("{json}\n").into_bytes(), false),
        }
    }

    /// This app's presence channel ([`olo_armada_proto::presence`]), where the daemon has one
    /// (`DaemonStatus::presence_channel`; an older one's push stream is
    /// [`ArmadaConn::spawn_push_listener`]): the host's pushes passed to `on_push` on a
    /// thread of its own, and `on_end` called once when they stop, as that one's are; and
    /// what this app has in front of it said through what it gives back, while it is held.
    /// Let go, the channel closes and the person's place here goes with it. `replaces`: this
    /// app's channel on its last connection (`ServerPush::Present`), let go at once by the
    /// daemon where its network still held it.
    ///
    /// Not opened, `on_end` is called at once, as a push stream that ends.
    pub fn spawn_presence(&self, replaces: Option<u64>, on_push: impl Fn(ServerPush) + Send + 'static, on_end: impl FnOnce() + Send + 'static) -> Option<PresenceOut> {
        self.spawn_presence_version(replaces, olo_armada_proto::quick::VERSION, on_push, on_end)
    }

    pub(super) fn spawn_presence_version(&self, replaces: Option<u64>, quick: u8, on_push: impl Fn(ServerPush) + Send + 'static, on_end: impl FnOnce() + Send + 'static) -> Option<PresenceOut> {
        let ended = Ended(Some(on_end));
        let (stream, reader) = match self.open_presence(replaces, quick) {
            Ok(both) => both,
            Err(e) => {
                tracing::debug!("presence channel not opened: {e}");
                return None;
            }
        };
        let read = std::thread::Builder::new().name("armada-present".into()).spawn(move || {
            let _ended = ended;
            for line in BufReader::new(reader).lines().map_while(Result::ok) {
                if let Ok(push) = serde_json::from_str::<ServerPush>(&line) {
                    on_push(push);
                }
            }
        });
        let (tx, rx) = std::sync::mpsc::channel::<olo_armada_proto::presence::PresenceSays>();
        let write = std::thread::Builder::new().name("armada-present-out".into()).spawn(move || say_places(stream, &rx));
        (read.is_ok() && write.is_ok()).then_some(PresenceOut { tx, quick })
    }

    /// The host's pushes on this connection, to `on_push` till they stop (`on_end`): on
    /// the presence channel where the daemon has one (`presence`, its status's
    /// `presence_channel`), which makes this app's person present and gives back where the
    /// app says what it has in front of it; else on an older daemon's push stream, as
    /// before, whose apps are listed by nobody, held by what it gives back. Either, let
    /// go, ends, on the host too, and the thread that reads it with it.
    #[must_use = "let go, the presence channel closes and the push stream ends"]
    pub fn listen(&self, presence: bool, replaces: Option<u64>, on_push: impl Fn(ServerPush) + Send + 'static, on_end: impl FnOnce() + Send + 'static) -> (Option<PresenceOut>, Option<PushStream>) {
        if presence {
            return (self.spawn_presence(replaces, on_push, on_end), None);
        }
        (None, self.spawn_push_listener(on_push, on_end))
    }

    /// The host's pushes on this connection heard from now ([`ArmadaConn::listen`]), kept
    /// till its window has the listing and takes them ([`Hearing::take`]): asked before the
    /// listing, so that nothing pushed after it is lost. On a presence channel that makes
    /// its person present (`presence`, and a handle the daemon says), once the daemon says
    /// it is open: what is pushed from then comes to it. (An older daemon's push stream is
    /// asked for first too, but says nothing as it opens: what it pushes is heard from when
    /// the daemon has read the ask, which nothing tells.)
    pub(super) fn hear_until(&self, presence: bool, replaces: Option<u64>, wait: Duration, dial: &SignIn) -> Result<Hearing, String> {
        dial.check()?;
        let heard = Arc::new(Heard::default());
        let _ = dial.opening.set(Arc::downgrade(&heard));
        dial.check()?;
        let (pushed, ended) = (heard.clone(), heard.clone());
        let (out, stream) = self.listen(presence, replaces, move |push| pushed.hear(push), move || ended.end());
        let hearing = Hearing(Arc::new(Held { heard, out: std::sync::Mutex::new(out), _stream: stream }));
        if presence && olo_armada_proto::presence::presents(&self.user().handle) {
            hearing.0.heard.wait_open(wait.min(ANSWER_WAIT))?;
        }
        Ok(hearing)
    }

    pub(super) fn user(&self) -> &UserIdentity {
        match self {
            #[cfg(unix)]
            Self::LocalUnix { user, .. } => user,
            Self::RemoteQuic { user, .. } | Self::RemoteSshStdio { user, .. } => user,
        }
    }

    /// [`ArmadaConn::spawn_presence`]'s channel, opened: its two ends, to write and to read.
    fn open_presence(&self, replaces: Option<u64>, quick: u8) -> Result<(std::os::unix::net::UnixStream, std::os::unix::net::UnixStream), String> {
        use olo_armada_proto::presence::{PRESENT_HEADER, Presenting};
        let user = match self {
            #[cfg(unix)]
            Self::LocalUnix { user, .. } => user,
            Self::RemoteQuic { user, .. } | Self::RemoteSshStdio { user, .. } => user,
        };
        // (Who is present is the bridge's word, over QUIC and SSH: the app says only which
        // channel of its own this one replaces.)
        // (It draws a pin for its agent, asked: `pin_draw`.)
        let draws = vec![olo_armada_proto::presence::DRAWS_PIN.to_owned()];
        let header = serde_json::to_string(&Presenting {
            quick,
            ports: olo_armada_proto::ports::Support { version: olo_armada_proto::ports::VERSION, ..Default::default() },
            wire: olo_armada_proto::WIRE_LEVEL,
            user: Some(user.clone()),
            via: None,
            replaces,
            draws,
            scoped_pty: true,
        })
        .map_err(|e| e.to_string())?;
        let stream = match self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{PRESENT_HEADER} {header}\n"))?,
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {PRESENT_HEADER}\n{header}\n"))?,
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => bridge_stream(rt, ssh, "present", user, key_fp.as_deref(), older, format!("{header}\n").as_bytes())?,
        };
        let reader = stream.try_clone().map_err(|e| e.to_string())?;
        Ok((stream, reader))
    }

    pub(super) fn open_helm(&self) -> Result<std::os::unix::net::UnixStream, String> {
        self.helm_stream(olo_armada_proto::helm::HEADER, "helm")
    }

    pub(super) fn open_helm_preview(&self) -> Result<std::os::unix::net::UnixStream, String> {
        self.helm_stream(olo_armada_proto::helm_preview::HELM_PREVIEW_HEADER, "helm-preview")
    }

    fn helm_stream(&self, word: &str, mode: &str) -> Result<std::os::unix::net::UnixStream, String> {
        let header = serde_json::to_string(self.user()).map_err(|e| e.to_string())?;
        match self {
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{word} {header}\n")),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {word}\n{header}\n")),
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => bridge_stream(rt, ssh, mode, user, key_fp.as_deref(), older, format!("{header}\n").as_bytes()),
        }
    }

    pub fn open_port(&self, ticket: String, id: String, revision: u64) -> Result<std::os::unix::net::UnixStream, String> {
        use olo_armada_proto::ports::{HEADER, Open, VERSION};
        let header = serde_json::to_string(&Open { version: VERSION, ticket, user: self.user().clone(), id, revision }).map_err(|e| e.to_string())?;
        match self {
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{HEADER} {header}\n")),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {HEADER}\n{header}\n")),
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => bridge_stream(rt, ssh, "port", user, key_fp.as_deref(), older, format!("{header}\n").as_bytes()),
        }
    }

    pub fn open_login(&self, ticket: String, program: olo_armada_proto::CliKind) -> Result<std::os::unix::net::UnixStream, String> {
        use olo_armada_proto::account_login::{HEADER, Open, VERSION};
        let open = Open { version: VERSION, ticket, program, user: self.user().clone() };
        let header = serde_json::to_string(&open).map_err(|e| e.to_string())?;
        match self {
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{HEADER} {header}\n")),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {HEADER}\n{header}\n")),
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => bridge_stream(rt, ssh, "login", user, key_fp.as_deref(), older, format!("{header}\n").as_bytes()),
        }
    }

    /// A file manager's stream over the host's home (`olo_armada_proto::folders`): this
    /// app's end of it, where its asks go and the daemon's lines are read. Let go, it ends
    /// on the host too, and what it followed there with it.
    pub fn open_folders(&self) -> Result<std::os::unix::net::UnixStream, String> {
        use olo_armada_proto::folders::{FOLDERS_HEADER, FolderHeader};
        let user = match self {
            #[cfg(unix)]
            Self::LocalUnix { user, .. } => user,
            Self::RemoteQuic { user, .. } | Self::RemoteSshStdio { user, .. } => user,
        };
        let header = serde_json::to_string(&FolderHeader { user: Some(user.clone()) }).map_err(|e| e.to_string())?;
        match self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, format!("{FOLDERS_HEADER} {header}\n")),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} {FOLDERS_HEADER}\n{header}\n")),
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => bridge_stream(rt, ssh, "folders", user, key_fp.as_deref(), older, format!("{header}\n").as_bytes()),
        }
    }

    /// Start streaming [`ServerPush`] messages to `on_push` on a background thread.
    /// What the host tells of as it happens (a terminal's output, an agent's state) is
    /// passed to `on_push`, on a thread of its own, until the host stops telling: its daemon
    /// was restarted or updated in place, the network went, or it let go a client that
    /// fell behind. `on_end` is called then, once: nothing more comes on this connection,
    /// and the caller connects again to hear on. (It ended in silence: after the daemon's
    /// update the app's terminals stood still while its requests went on working.) Or till
    /// the app lets go what this gives back: the stream ends, on the host too, and the
    /// thread with it. (Read on for as long as the host sent, a host left was heard, each
    /// push parsed and thrown away, 2026-12-09.) Over QUIC and SSH it is the bridge the
    /// presence channel's is ([`quic_stream`], [`ssh_stream`]). Not opened, `on_end` is
    /// called at once.
    #[must_use = "let go, the push stream ends"]
    pub fn spawn_push_listener(&self, on_push: impl Fn(ServerPush) + Send + 'static, on_end: impl FnOnce() + Send + 'static) -> Option<PushStream> {
        let ended = Ended(Some(on_end));
        let opened = match self {
            #[cfg(unix)]
            Self::LocalUnix { sock_path, .. } => local_stream(sock_path, "SUBSCRIBE_PUSH\n".into()),
            Self::RemoteQuic { rt, conn, token, .. } => quic_stream(rt, conn, format!("AUTH {token} PUSH\n")),
            Self::RemoteSshStdio { rt, ssh, user, key_fp, older, .. } => bridge_stream(rt, ssh, "push", user, key_fp.as_deref(), older, &[]),
        };
        let (stream, reader) = match opened.and_then(|stream| stream.try_clone().map(|reader| (stream, reader)).map_err(|e| e.to_string())) {
            Ok(both) => both,
            Err(e) => {
                tracing::debug!("push stream not opened: {e}");
                return None;
            }
        };
        let read = std::thread::Builder::new().name("armada-push".into()).spawn(move || {
            let _ended = ended;
            for line in BufReader::new(reader).lines().map_while(Result::ok) {
                if let Ok(push) = serde_json::from_str::<ServerPush>(&line) {
                    on_push(push);
                }
            }
        });
        read.is_ok().then_some(PushStream(stream))
    }
}

/// An older daemon's push stream, as the app holds it ([`ArmadaConn::spawn_push_listener`]):
/// let go, it ends, on the host too, and the thread that reads it with it.
#[must_use = "let go, the stream ends"]
pub struct PushStream(std::os::unix::net::UnixStream);

impl Drop for PushStream {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

/// Calls what it holds when it is dropped (a listener's thread ended, however it ended,
/// or was never started).
struct Ended<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Ended<F> {
    fn drop(&mut self) {
        if let Some(end) = self.0.take() {
            end();
        }
    }
}

/// Where this app says what it has in front of it, on its presence channel
/// ([`ArmadaConn::spawn_presence`]). Let go, the channel closes.
#[derive(Clone)]
pub struct PresenceOut {
    pub(super) quick: u8,
    tx: std::sync::mpsc::Sender<olo_armada_proto::presence::PresenceSays>,
}

#[cfg(test)]
impl PresenceOut {
    pub(super) fn finish_places(&self) {
        self.tx.send(olo_armada_proto::presence::PresenceSays::Unknown).unwrap();
    }
}

impl PresenceOut {
    /// Says `place`, at most one every [`olo_armada_proto::presence::PLACES_PUSHED_EVERY_MS`]:
    /// what comes between, the latest. Never waits.
    pub fn say(&self, place: olo_armada_proto::presence::Place) {
        let _ = self.tx.send(olo_armada_proto::presence::PresenceSays::Place { place });
    }

    /// Only a scoped channel with a positive handshake may announce a visit.
    pub(super) fn visit(&self, version: u8, place: olo_armada_proto::presence::Place, visit: u64, showing: Option<olo_armada_proto::quick::Showing>) {
        if version == olo_armada_proto::quick::VERSION {
            let _ = self.tx.send(olo_armada_proto::presence::PresenceSays::Viewing { place, visit, showing });
        } else {
            self.say(place);
        }
    }

    /// One whose places go to the receiver given with it: what a test reads the app saying
    /// on its presence channel.
    #[cfg(test)]
    pub fn heard() -> (PresenceOut, std::sync::mpsc::Receiver<olo_armada_proto::presence::PresenceSays>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (PresenceOut { tx, quick: 0 }, rx)
    }
}

/// A connection's pushes, heard from before its window lists the host ([`ArmadaConn::hear_until`]):
/// kept, in the order the host sent them, till the window has the listing and takes them
/// ([`Hearing::take`]), and from then each passed on as it comes. (Heard only once the
/// listing was back, a change pushed between the two was never shown: an agent refused a
/// second after its start stood "starting" with no card, 2026-12-09.) Let go
/// ([`Hearing`] dropped: the connection given up, or replaced by another), what comes
/// after is dropped: a host left behind tells this window nothing more.
#[derive(Default)]
struct Heard {
    state: std::sync::Mutex<HeardState>,
    came: std::sync::Condvar,
}

#[derive(Default)]
enum HeardState {
    #[default]
    Keeping,
    Kept {
        pushes: Vec<ServerPush>,
        ended: bool,
    },
    Passing {
        on_push: Box<dyn Fn(ServerPush) + Send>,
        on_end: Option<Box<dyn FnOnce() + Send>>,
    },
    LetGo,
}

impl Heard {
    fn lock(&self) -> std::sync::MutexGuard<'_, HeardState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn hear(&self, push: ServerPush) {
        let mut state = self.lock();
        match &mut *state {
            HeardState::Keeping => *state = HeardState::Kept { pushes: vec![push], ended: false },
            HeardState::Kept { pushes, .. } => pushes.push(push),
            // (Under the lock: one heard as the window takes the rest comes after them.)
            HeardState::Passing { on_push, .. } => on_push(push),
            HeardState::LetGo => {}
        }
        self.came.notify_all();
    }

    fn end(&self) {
        let mut state = self.lock();
        match &mut *state {
            HeardState::Keeping => *state = HeardState::Kept { pushes: Vec::new(), ended: true },
            HeardState::Kept { ended, .. } => *ended = true,
            HeardState::Passing { on_end, .. } => {
                if let Some(end) = on_end.take() {
                    end();
                }
            }
            HeardState::LetGo => {}
        }
        self.came.notify_all();
    }

    /// Waits for the channel's first word, the daemon's `Present`, which it writes once
    /// the host's pushes come to the channel: a listing asked after it misses nothing
    /// pushed. As long as a request's answer is waited for, at most; an end first is the
    /// connection's.
    fn wait_open(&self, most: Duration) -> Result<(), String> {
        let until = std::time::Instant::now() + most;
        let mut state = self.lock();
        loop {
            match &*state {
                HeardState::Kept { pushes, .. } if !pushes.is_empty() => return Ok(()),
                HeardState::Kept { .. } | HeardState::LetGo => return Err(olo_kit::en!("The host closed the line it tells this app what happens on.").into()),
                HeardState::Keeping | HeardState::Passing { .. } => {}
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(olo_kit::en!("The host didn’t open the line it tells this app what happens on.").into());
            }
            state = self.came.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    fn take(&self, on_push: impl Fn(ServerPush) + Send + 'static, on_end: impl FnOnce() + Send + 'static) -> Vec<ServerPush> {
        let mut state = self.lock();
        match std::mem::take(&mut *state) {
            HeardState::Kept { pushes, ended: true } => {
                *state = HeardState::Passing { on_push: Box::new(on_push), on_end: None };
                drop(state);
                on_end();
                pushes
            }
            HeardState::Kept { pushes, ended: false } => {
                *state = HeardState::Passing { on_push: Box::new(on_push), on_end: Some(Box::new(on_end)) };
                pushes
            }
            HeardState::Keeping => {
                *state = HeardState::Passing { on_push: Box::new(on_push), on_end: Some(Box::new(on_end)) };
                Vec::new()
            }
            // (Taken twice, or let go: nothing more comes.)
            other => {
                *state = other;
                Vec::new()
            }
        }
    }
}

/// A connection's pushes as its window holds them ([`ArmadaConn::hear_until`]): let go when the
/// last of its clones is, and its presence channel closed, or an older daemon's push
/// stream ended.
#[derive(Clone)]
pub struct Hearing(Arc<Held>);

struct Held {
    heard: Arc<Heard>,
    out: std::sync::Mutex<Option<PresenceOut>>,
    /// An older daemon's push stream: ended with this.
    _stream: Option<PushStream>,
}

impl Drop for Held {
    fn drop(&mut self) {
        *self.heard.lock() = HeardState::LetGo;
    }
}

impl Hearing {
    /// What was heard till now, in the host's order, for the window to apply after the
    /// listing; from now each push goes to `on_push` as it comes, and the end to `on_end`
    /// (at once, where it has ended already).
    pub fn take(&self, on_push: impl Fn(ServerPush) + Send + 'static, on_end: impl FnOnce() + Send + 'static) -> Vec<ServerPush> {
        self.0.heard.take(on_push, on_end)
    }

    /// Where the window says what it has in front of it, on a daemon with a presence
    /// channel: given once.
    pub fn take_out(&self) -> Option<PresenceOut> {
        self.0.out.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// One that hears nothing: a window given a connection made elsewhere (a test's).
    #[cfg(test)]
    pub fn none() -> Hearing {
        Hearing(Arc::new(Held { heard: Arc::default(), out: std::sync::Mutex::new(None), _stream: None }))
    }
}

/// Writes each place `rx` gives on `stream`, the latest of those within the least time
/// between two; at rest, waits on `rx` alone. Ends when the app lets go, closing the
/// channel (its reader ends with it), or when the host does.
fn say_places(mut stream: std::os::unix::net::UnixStream, rx: &std::sync::mpsc::Receiver<olo_armada_proto::presence::PresenceSays>) {
    use olo_armada_proto::presence::{PLACES_PUSHED_EVERY_MS, PresenceSays};
    let every = Duration::from_millis(PLACES_PUSHED_EVERY_MS);
    let mut last: Option<std::time::Instant> = None;
    while let Ok(mut line) = rx.recv() {
        // (Within the least time of the last: what else comes till then, the latest.)
        if matches!(line, PresenceSays::Place { .. }) && let Some(due) = last.map(|at| at + every) {
            loop {
                let left = due.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                match rx.recv_timeout(left) {
                    Ok(newer) => {
                        line = newer;
                        // A visit supersedes any typing update. A later one
                        // must never replace this visit in the queue.
                        if !matches!(line, PresenceSays::Place { .. }) {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        return;
                    }
                }
            }
        }
        let Ok(line) = serde_json::to_string(&line) else { continue };
        if stream.write_all(format!("{line}\n").as_bytes()).is_err() {
            break;
        }
        last = Some(std::time::Instant::now());
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// How long a host that QUIC didn't reach is connected to without trying it again.
const QUIC_RETRY_AFTER: Duration = Duration::from_secs(600);

/// When QUIC last failed to reach each place (`host:port`), and why, while the app runs.
type QuicFailures = std::collections::HashMap<String, (std::time::Instant, String)>;

fn quic_failures() -> &'static std::sync::Mutex<QuicFailures> {
    static FAILED: std::sync::OnceLock<std::sync::Mutex<QuicFailures>> = std::sync::OnceLock::new();
    FAILED.get_or_init(Default::default)
}

fn quic_lately_failed(place: &str) -> bool {
    quic_failures().lock().unwrap_or_else(|e| e.into_inner()).get(place).is_some_and(|(at, _)| at.elapsed() < QUIC_RETRY_AFTER)
}

/// (Not counted again where it was skipped: the time is of the last real try.)
pub(crate) fn quic_failed(place: &str, why: &str) {
    let mut failures = quic_failures().lock().unwrap_or_else(|e| e.into_inner());
    failures.retain(|_, (at, _)| at.elapsed() < QUIC_RETRY_AFTER);
    failures.entry(place.to_owned()).or_insert_with(|| (std::time::Instant::now(), why.to_owned()));
}

/// QUIC tried again at `place` on the next connection, as after [`QUIC_RETRY_AFTER`].
#[cfg(test)]
pub(crate) fn quic_forgotten(place: &str) {
    quic_failures().lock().unwrap_or_else(|e| e.into_inner()).remove(place);
}

/// Why QUIC last didn't reach `place`, while that is remembered.
#[cfg(test)]
pub(crate) fn why_quic_failed(place: &str) -> Option<String> {
    quic_failures().lock().unwrap_or_else(|e| e.into_inner()).get(place).map(|(_, why)| why.clone())
}

/// A stream to the daemon's socket that says `first` before anything else.
#[cfg(unix)]
fn local_stream(sock_path: &std::path::Path, first: String) -> Result<std::os::unix::net::UnixStream, String> {
    #[cfg(test)]
    test_roads::socket(sock_path, "a stream from the daemon");
    let mut stream = std::os::unix::net::UnixStream::connect(sock_path).map_err(|e| format!("{}: {e}", sock_path.display()))?;
    stream.write_all(first.as_bytes()).map_err(|e| e.to_string())?;
    Ok(stream)
}

/// A stream of the QUIC connection that says `header` first, as this app's end of a
/// socket. TCP must keep the reply direction open after the request ends.
fn quic_stream(rt: &tokio::runtime::Runtime, conn: &quinn::Connection, header: String) -> Result<std::os::unix::net::UnixStream, String> {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    theirs.set_nonblocking(true).map_err(|e| e.to_string())?;
    let conn = conn.clone();
    rt.spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        let Ok(theirs) = tokio::net::UnixStream::from_std(theirs) else { return };
        let Ok((mut send, mut recv)) = conn.open_bi().await else { return };
        if send.write_all(header.as_bytes()).await.is_err() {
            return;
        }
        let (mut from_app, mut to_app) = theirs.into_split();
        if header.split_whitespace().nth(2) == Some(olo_armada_proto::ports::HEADER) {
            tokio::join!(
                async {
                    let _ = tokio::io::copy(&mut recv, &mut to_app).await;
                    let _ = to_app.shutdown().await;
                },
                async {
                    let _ = tokio::io::copy(&mut from_app, &mut send).await;
                    let _ = send.finish();
                }
            );
            return;
        }
        tokio::select! {
            _ = tokio::io::copy(&mut recv, &mut to_app) => {}
            _ = tokio::io::copy(&mut from_app, &mut send) => {}
        }
        let _ = send.finish();
        let _ = to_app.shutdown().await;
    });
    Ok(ours)
}

/// `cmd` run on the host over SSH, `first` its first input, as this app's end of a socket.
fn ssh_stream(rt: &tokio::runtime::Runtime, ssh: &Arc<russh::client::Handle<SshClientHandler>>, what: &str, cmd: String, first: Vec<u8>, port: bool) -> Result<std::os::unix::net::UnixStream, String> {
    let line = carried(what, &cmd, LinePath::Account)?;
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    theirs.set_nonblocking(true).map_err(|e| e.to_string())?;
    let ssh = ssh.clone();
    rt.spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let Ok(theirs) = tokio::net::UnixStream::from_std(theirs) else { return };
        let Ok(mut channel) = ssh.channel_open_session().await else { return };
        if channel.exec(true, line).await.is_err() {
            return;
        }
        if !first.is_empty() && channel.data(&first[..]).await.is_err() {
            return;
        }
        let (mut from_app, mut to_app) = theirs.into_split();
        let mut buf = vec![0u8; 16 << 10];
        let mut sent_eof = false;
        loop {
            tokio::select! {
                said = channel.wait() => match said {
                    Some(russh::ChannelMsg::Data { data }) => {
                        if to_app.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    Some(russh::ChannelMsg::Eof | russh::ChannelMsg::Close) | None => break,
                    Some(_) => {}
                },
                read = from_app.read(&mut buf), if !sent_eof => match read {
                    Ok(0) if port => {
                        if channel.eof().await.is_err() { break; }
                        sent_eof = true;
                    }
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if channel.data(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                },
            }
        }
        let _ = channel.eof().await;
        let _ = channel.close().await;
        let _ = to_app.shutdown().await;
    });
    Ok(ours)
}

/// What a pipelined RPC stream ([`RpcPipe`]) delivers back to its caller.
pub enum PipeEvent {
    /// One reply read from the ordered stream, in the host's order.
    Reply(Box<RpcReply>),
    /// The stream closed, timed out opening, or hit an I/O error.
    Broken(String),
}

enum RpcPipeTx {
    #[cfg(unix)]
    Sync(std::sync::mpsc::Sender<String>),
    Async(tokio::sync::mpsc::UnboundedSender<String>),
}

/// One open, ordered, full-duplex JSON-lines RPC pipe ([`ArmadaConn::open_rpc_pipe`]).
pub struct RpcPipe {
    conn: Arc<ArmadaConn>,
    tx: RpcPipeTx,
    close: Option<Box<dyn FnOnce() + Send>>,
}

impl RpcPipe {
    /// The connection this pipe runs over.
    pub fn conn(&self) -> &Arc<ArmadaConn> {
        &self.conn
    }

    /// Enqueues `request` on the ordered pipe without waiting for earlier answers. Returns
    /// the envelope's `id` so the caller matches replies in order.
    pub fn send(&self, request: Request) -> Result<u64, String> {
        let (user, next_id) = match &*self.conn {
            #[cfg(unix)]
            ArmadaConn::LocalUnix { user, next_id, .. } => (user, next_id),
            ArmadaConn::RemoteQuic { user, next_id, .. } | ArmadaConn::RemoteSshStdio { user, next_id, .. } => (user, next_id),
        };
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        let env = RpcEnvelope { id, caller: CallerContext { user: Some(user.clone()), ..Default::default() }, request };
        let mut body = env.line().map_err(|e| e.to_string())?;
        body.push('\n');
        let ok = match &self.tx {
            #[cfg(unix)]
            RpcPipeTx::Sync(tx) => tx.send(body).is_ok(),
            RpcPipeTx::Async(tx) => tx.send(body).is_ok(),
        };
        if ok { Ok(id) } else { Err("RPC pipe closed".to_owned()) }
    }
}

impl Drop for RpcPipe {
    fn drop(&mut self) {
        if let Some(close) = self.close.take() {
            close();
        }
    }
}

/// A snapshot can span thousands of packets. Search each byte once and
/// keep a split UTF-8 character intact until the line is complete.
#[derive(Default)]
struct ReplyLines {
    bytes: Vec<u8>,
    start: usize,
    scanned: usize,
}

impl ReplyLines {
    // A persistent pipe forgets earlier replies. A one-shot SSH command
    // returns its entire output, so it appends directly to the same buffer.
    fn receive(&mut self, data: &[u8]) {
        self.bytes.drain(..self.start);
        self.scanned -= self.start;
        self.start = 0;
        self.bytes.extend_from_slice(data);
    }

    fn next_line(&mut self) -> Option<&[u8]> {
        let Some(at) = self.bytes[self.scanned..].iter().position(|b| *b == b'\n') else {
            self.scanned = self.bytes.len();
            return None;
        };
        self.scanned += at + 1;
        let start = self.start;
        self.start = self.scanned;
        Some(&self.bytes[start..self.start - 1])
    }

    fn report(&mut self, data: &[u8], on_line: &mut impl FnMut(&str)) {
        self.bytes.extend_from_slice(data);
        while let Some(bytes) = self.next_line() {
            let line = String::from_utf8_lossy(bytes);
            if !line.trim().is_empty() {
                on_line(line.trim());
            }
        }
    }

    fn finish(self, on_line: &mut impl FnMut(&str)) -> String {
        let last = String::from_utf8_lossy(&self.bytes[self.start..]);
        if !last.trim().is_empty() {
            on_line(last.trim());
        }
        String::from_utf8(self.bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }
}

/// [`ArmadaConn::ordered`].
pub struct OrderedLink {
    conn: Arc<ArmadaConn>,
    /// The SSH fallback's open channel to a bridge on the host, once there is one.
    channel: Option<russh::Channel<russh::client::Msg>>,
    /// Persistent bidirectional QUIC RPC stream, once there is one.
    quic: Option<(quinn::SendStream, tokio::io::BufReader<quinn::RecvStream>)>,
    /// What the bridge has said that isn't a whole line yet.
    pending: ReplyLines,
}

impl OrderedLink {
    /// As [`ArmadaConn::call_reply`], enforcing `wait` on all three transports and keeping
    /// one persistent stream open over both SSH and QUIC. An answer that doesn't come within
    /// `wait` is an error, and the stream is given up so the next request opens another.
    pub fn call_reply(&mut self, request: Request, wait: Duration) -> Result<RpcReply, String> {
        self.ask(request, wait, None)
    }

    pub(super) fn ask(&mut self, request: Request, wait: Duration, dial: Option<&SignIn>) -> Result<RpcReply, String> {
        if let Some(dial) = dial {
            dial.check()?;
        }
        match &*self.conn {
            #[cfg(unix)]
            ArmadaConn::LocalUnix { sock_path, user, next_id, .. } => {
                use std::os::unix::net::UnixStream;
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let env = RpcEnvelope { id, caller: CallerContext { user: Some(user.clone()), ..Default::default() }, request };
                #[cfg(test)]
                test_roads::socket(sock_path, "an ordered call to the daemon");
                let mut stream = UnixStream::connect(sock_path).map_err(|e| olo_kit::en!("cannot connect to {}: {}", sock_path.display(), e))?;
                let _watch = dial.map(|d| d.watch(&stream)).transpose()?;
                let _ = stream.set_read_timeout(Some(wait));
                let _ = stream.set_write_timeout(Some(wait));
                let line = env.line().map_err(|e| e.to_string())?;
                stream.write_all(format!("{line}\n").as_bytes()).map_err(|e| e.to_string())?;
                stream.flush().map_err(|e| e.to_string())?;
                let mut reader = BufReader::new(stream);
                let mut resp_line = String::new();
                reader.read_line(&mut resp_line).map_err(|e| e.to_string())?;
                serde_json::from_str::<RpcReply>(&resp_line).map_err(|e| e.to_string())
            }
            ArmadaConn::RemoteQuic { rt, conn, token, user, next_id, .. } => {
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let env = RpcEnvelope { id, caller: CallerContext { user: Some(user.clone()), ..Default::default() }, request };
                let body = env.line().map_err(|e| e.to_string())?;
                let quic = &mut self.quic;
                let asked = rt.block_on(during_dial(dial, async {
                    use tokio::io::AsyncBufReadExt as _;
                    let deadline = tokio::time::Instant::now() + wait;
                    tokio::time::timeout_at(deadline, async {
                        if quic.is_none() {
                            let (mut send, recv) = conn.open_bi().await.map_err(|e| format!("QUIC open_bi: {e}"))?;
                            send.write_all(format!("AUTH {token} RPC\n").as_bytes()).await.map_err(|e| format!("QUIC auth write: {e}"))?;
                            *quic = Some((send, tokio::io::BufReader::new(recv)));
                        }
                        let Some((send, reader)) = quic.as_mut() else { return Err("no QUIC stream".to_owned()) };
                        send.write_all(format!("{body}\n").as_bytes()).await.map_err(|e| format!("QUIC write: {e}"))?;
                        let mut line = String::new();
                        loop {
                            line.clear();
                            let n = reader.read_line(&mut line).await.map_err(|e| format!("QUIC read: {e}"))?;
                            if n == 0 {
                                return Err(olo_kit::en!("the bridge on the host ended").to_owned());
                            }
                            if line.trim().is_empty() {
                                continue;
                            }
                            return serde_json::from_str::<RpcReply>(line.trim()).map_err(|e| format!("decode reply: {e}"));
                        }
                    })
                    .await
                    .map_err(|_| olo_kit::en!("the host didn't answer").to_owned())?
                }));
                if asked.is_err() {
                    self.let_go();
                }
                asked
            }
            ArmadaConn::RemoteSshStdio { rt, ssh, user, key_fp, next_id, older, .. } => {
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let env = RpcEnvelope { id, caller: CallerContext { user: Some(user.clone()), ..Default::default() }, request };
                let body = env.line().map_err(|e| e.to_string())?;
                let (channel, pending) = (&mut self.channel, &mut self.pending);
                let asked = rt.block_on(during_dial(dial, async {
                    let deadline = tokio::time::Instant::now() + wait;
                    tokio::time::timeout_at(deadline, async {
                        if channel.is_none() {
                            let opened = ssh.channel_open_session().await.map_err(|e| format!("SSH open channel: {e}"))?;
                            let (cmd, hello) = bridge_start("rpc", user, key_fp.as_deref(), None, older.load(Ordering::Relaxed));
                            exec_line(&opened, "Asking the host's daemon", &cmd, LinePath::Account).await?;
                            if !hello.is_empty() {
                                opened.data(&hello[..]).await.map_err(|e| format!("SSH write: {e}"))?;
                            }
                            *pending = ReplyLines::default();
                            *channel = Some(opened);
                        }
                        let Some(open) = channel.as_mut() else { return Err("no channel".to_owned()) };
                        open.data(format!("{body}\n").as_bytes()).await.map_err(|e| format!("SSH write: {e}"))?;
                        loop {
                            if let Some(line) = pending.next_line() {
                                if line.trim_ascii().is_empty() {
                                    continue;
                                }
                                return serde_json::from_slice::<RpcReply>(line).map_err(|e| format!("decode reply: {e}"));
                            }
                            match open.wait().await {
                                Some(russh::ChannelMsg::Data { data }) => pending.receive(&data),
                                Some(russh::ChannelMsg::Eof | russh::ChannelMsg::Close | russh::ChannelMsg::ExitStatus { .. }) | None => {
                                    return Err(olo_kit::en!("the bridge on the host ended").to_owned());
                                }
                                Some(_) => {}
                            }
                        }
                    })
                    .await
                    .map_err(|_| olo_kit::en!("the host didn't answer").to_owned())?
                }));
                if asked.is_err() {
                    self.let_go();
                }
                asked
            }
        }
    }

    /// The persistent SSH channel or QUIC stream let go cleanly so the bridge on the host
    /// ends and releases its session slot (`sshd` `MaxSessions`).
    fn let_go(&mut self) {
        if let (Some(channel), ArmadaConn::RemoteSshStdio { rt, .. }) = (self.channel.take(), &*self.conn) {
            rt.spawn(async move {
                let _ = channel.eof().await;
                let _ = channel.close().await;
            });
        }
        if let (Some((mut send, recv)), ArmadaConn::RemoteQuic { rt, .. }) = (self.quic.take(), &*self.conn) {
            rt.spawn(async move {
                let _ = send.finish();
                let _ = recv.into_inner().stop(0u32.into());
            });
        }
        self.pending = ReplyLines::default();
    }
}

impl Drop for OrderedLink {
    fn drop(&mut self) {
        self.let_go();
    }
}

/// A host whose key this computer has never seen: said to the person with its
/// fingerprint, and remembered once they trust it ([`HostKey::trust`]). It travels in the
/// connection's error (errors here are words), marked so the window that shows the error
/// can offer to trust it ([`HostKey::in_error`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKey {
    pub host: String,
    pub port: u16,
    /// "ED25519", "RSA"…
    pub kind: String,
    /// "SHA256:…"
    pub fingerprint: String,
    /// The key itself, as an `authorized_keys` line has it.
    pub openssh: String,
}

const HOST_KEY_MARK: &str = "\u{1}unknown-host-key\t";

impl HostKey {
    pub(crate) fn to_error(&self) -> String {
        format!("{HOST_KEY_MARK}{}\t{}\t{}\t{}\t{}", self.host, self.port, self.kind, self.fingerprint, self.openssh)
    }

    /// The unknown key an error is about, if it is one.
    pub fn in_error(error: &str) -> Option<HostKey> {
        let rest = &error[error.find(HOST_KEY_MARK)? + HOST_KEY_MARK.len()..];
        let mut parts = rest.lines().next()?.splitn(5, '\t');
        Some(HostKey { host: parts.next()?.to_owned(), port: parts.next()?.parse().ok()?, kind: parts.next()?.to_owned(), fingerprint: parts.next()?.to_owned(), openssh: parts.next()?.to_owned() })
    }

    /// The key remembered for its host, in the person's own `~/.ssh/known_hosts` (what
    /// `ssh` and Olo Rex Client go by too): the next connection finds it known.
    pub fn trust(&self) -> Result<(), String> {
        let key = russh::keys::PublicKey::from_openssh(&self.openssh).map_err(|e| olo_kit::en!("the host’s key couldn’t be read: {}", e))?;
        let file = known_hosts_file();
        if let Some(dir) = file.parent() {
            use std::os::unix::fs::DirBuilderExt as _;
            let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
        }
        russh::keys::known_hosts::learn_known_hosts_path(&self.host, self.port, &key, &file).map_err(|e| olo_kit::en!("{} couldn’t be written: {}", file.display(), e))
    }
}

/// Where host keys are known: the person's own `~/.ssh/known_hosts`.
fn known_hosts_file() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_KNOWN_HOSTS.lock().unwrap().upgrade() {
        return dir.join("known_hosts");
    }
    crate::config::account_file(PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".ssh/known_hosts"))
}

/// A known-hosts file of the tests' own: a test never writes in the person's.
#[cfg(test)]
pub(crate) static TEST_KNOWN_HOSTS: std::sync::Mutex<std::sync::Weak<crate::test_dir::TestDir>> = std::sync::Mutex::new(std::sync::Weak::new());

/// Where a test of the app may connect: a daemon's socket in a test's own folder (a fake
/// daemon's, in a [`crate::test_dir::TestDir`]), and a host over SSH or QUIC only where the
/// test started it itself on this computer ([`test_roads::host_started`]: a container or a
/// VM of the live tests). Any other road panics before it is taken, saying which road and
/// what the test did wrong, and nothing of where it led (no address, no path of the
/// account's, nothing of the environment): no test reaches the account's daemon, a host it
/// names, the person's SSH keys, or the network. (A test window given an SSH host dialled
/// it as it opened; one given `local` dialled `$OLO_ARMADA_SOCK`, the live daemon of the
/// agent running the tests, which refused it at Hello: found-6, found-9.) Nor does a test
/// run a command on this computer as its account: the shell of a host on this computer
/// answers what its test gave ([`test_roads::shell_answers`]), and a test that gave none
/// fails where it asked for it. (A window connecting to a made-up host on this computer
/// asked the account's own Token Pool how it stood, through `/bin/sh`, wherever `olo-pool`
/// wasn't on PATH, and its answer listed the host again under the test's asserts.)
#[cfg(test)]
pub(crate) mod test_roads {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    /// What a test answers for a command asked of its host's account: whether it
    /// succeeded, and what it printed.
    pub(crate) type Answers = Arc<dyn Fn(&str) -> (bool, String) + Send + Sync>;

    /// The answers of each test that gave them, by its host's socket.
    static SHELLS: Mutex<Vec<(PathBuf, Answers)>> = Mutex::new(Vec::new());

    // Each test host forwards SSH on 127.0.0.1. Only the VMs forward QUIC.
    static STARTED: Mutex<BTreeMap<u16, Option<u16>>> = Mutex::new(BTreeMap::new());

    #[must_use]
    pub(crate) struct Started(u16);

    pub(crate) fn host_started(ssh: u16, quic: Option<u16>) -> Started {
        STARTED.lock().unwrap_or_else(|e| e.into_inner()).insert(ssh, quic);
        Started(ssh)
    }

    impl Drop for Started {
        fn drop(&mut self) {
            STARTED.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
        }
    }

    /// `host` connected to by `road`: its socket a test's own, or a host the test started.
    pub(crate) fn may_connect(host: &crate::config::HostEntry, road: &str) {
        if host.is_local() {
            match host.socket_path.as_deref() {
                Some(sock) => socket(Path::new(sock), road),
                None => panic!("a test's host named no socket of its own, so {road} would dial the account's own daemon: give the host a socket in a TestDir"),
            }
        } else {
            let (_, name, port) = super::parse_ssh_address(&host.address);
            self::host(&name, port, road);
        }
    }

    /// The daemon's socket at `path`, reached by `road`.
    pub(crate) fn socket(path: &Path, road: &str) {
        assert!(crate::test_dir::is_a_tests(path), "a test reached a daemon's socket outside a folder of its own, by {road}: give its host a socket in a TestDir (with a fake daemon there to answer)");
    }

    /// A host at `name`:`port`, reached by `road`.
    pub(crate) fn host(name: &str, port: u16, road: &str) {
        let started = name == "127.0.0.1" && STARTED.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&port);
        assert!(started, "a test reached a host it didn't start, by {road}: no test of the app reaches a host over the network; a live test starts its own (TestHost)");
    }

    /// Whether QUIC may go to `addr`: a port forwarded to a host the test started.
    pub(crate) fn quic(addr: std::net::SocketAddr) -> bool {
        addr.ip() == std::net::Ipv4Addr::LOCALHOST && STARTED.lock().unwrap_or_else(|e| e.into_inner()).values().any(|&port| port == Some(addr.port()))
    }

    /// The desktop asked for the person's SSH keys, for a host.
    pub(crate) fn desktop_keys() {
        panic!("a test's host asked this desktop for the person's SSH keys (Olo Passwords, or the desktop's SSH agent): answer it with an agent of the test's own");
    }

    /// Commands asked of the account of the host at `sock`, a test's own socket, answered
    /// by `answer` and never run. Its pool is then the host's, not the desktop's (asked
    /// through that shell, as a far host's is).
    pub(crate) fn shell_answers(sock: &Path, answer: impl Fn(&str) -> (bool, String) + Send + Sync + 'static) {
        socket(sock, "a test's answers for its host's commands");
        SHELLS.lock().unwrap_or_else(|e| e.into_inner()).push((sock.to_owned(), Arc::new(answer)));
    }

    fn answers(sock: &Path) -> Option<Answers> {
        SHELLS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(at, _)| at == sock).map(|(_, answer)| answer.clone())
    }

    /// Whether the test of `host`, one on this computer, answers for its account's commands.
    pub(crate) fn answers_shell(host: &crate::config::HostEntry) -> bool {
        host.socket_path.as_deref().is_some_and(|sock| answers(Path::new(sock)).is_some())
    }

    /// The shell of the host at `sock`, on this computer: the answers its test gave. A test
    /// that gave none fails here, saying where in the app it asked.
    #[track_caller]
    pub(crate) fn shell(sock: &Path) -> super::HostShell {
        match answers(sock) {
            Some(answer) => super::HostShell::Test(answer),
            None => refused("a command on this computer, as its account"),
        }
    }

    /// A program of the desktop's, `what`, about to be opened on this computer: the test
    /// fails here, saying where in the app it was asked.
    #[track_caller]
    pub(crate) fn program(what: &str) -> Option<PathBuf> {
        refused(what)
    }

    /// `what` was about to be run on this computer, which no test does: the test fails,
    /// saying where in the app it was asked.
    #[track_caller]
    fn refused(what: &str) -> ! {
        // (The file's name alone: a build may name its sources by their whole path.)
        let at = std::panic::Location::caller();
        let file = Path::new(at.file()).file_name().map_or_else(|| at.file().into(), |name| name.to_string_lossy());
        panic!("a test would have run {what} ({file}:{}): give its host answers of its own (test_roads::shell_answers)", at.line());
    }
}

/// What a connection's host key turned out to be, where it wasn't one known for the host.
#[derive(Clone, Debug)]
enum Unverified {
    Unknown(HostKey),
    /// Another key than the one known for the host: its fingerprint, and the line of the
    /// known-hosts file that has the old one.
    Changed(String, usize),
    Unreadable(String),
}

/// Adaptive SSH channel window bounds matching Rex (`crates/rex/src/ssh.rs`): keeps a flood
/// on one channel (an older daemon's pushes, or one loud terminal) from filling 2 MiB of TCP
/// buffer ahead of interactive `PtyInput` replies on the shared SSH connection.
pub(crate) const WINDOW_LEAST: u32 = 16 * 1024;
pub(crate) const WINDOW_MOST: u32 = 2 * 1024 * 1024;
pub(crate) const WINDOW_FAR: u32 = 64 * 1024;
/// TCP connect round trip above which a host counts as far (starts with `WINDOW_FAR` and
/// enables SSH zlib compression, as in Rex).
const SSH_FAR: Duration = Duration::from_millis(20);

/// Computes the next SSH channel receive window from the measured link receive `rate`
/// (bytes/sec) and `round_trip`: holds at most max(250 ms, 3 * round_trip) of traffic on the
/// wire, clamped to `[WINDOW_LEAST, WINDOW_MOST]` and `[window / 2, window * 4]` per step.
pub(crate) fn next_window(window: u32, rate: f64, round_trip: Duration) -> u32 {
    let held = Duration::from_millis(250).max(round_trip * 3).as_secs_f64();
    let wanted = (rate * held).clamp(f64::from(window) / 2.0, f64::from(window) * 4.0);
    (wanted as u32).clamp(WINDOW_LEAST, WINDOW_MOST)
}

/// The SSH connection's own callbacks: the host's key is checked against the keys this
/// computer knows (`~/.ssh/known_hosts`) before anything is sent to it. One never seen
/// is refused and said with its fingerprint, for the person to trust; one that changed
/// is refused. (It answered `true` to any key: a sudo password typed in the wizard, and
/// the daemon uploaded, went to whoever answered.) Also adapts the SSH receive window to
/// the link's measured rate and round trip ([`next_window`]).
pub struct SshClientHandler {
    host: String,
    port: u16,
    unverified: Arc<std::sync::Mutex<Option<Unverified>>>,
    round_trip: Option<Duration>,
    came: (std::time::Instant, u64),
    /// In-process test server's ephemeral host key fingerprint (`test_rpc`), never touching `~/.ssh`.
    #[cfg(test)]
    accept_fingerprint: Option<String>,
}

impl russh::client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let key = match key {
            russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            russh::keys::PublicKeyOrCertificate::Certificate(cert) => russh::keys::PublicKey::from(cert.public_key().clone()),
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        #[cfg(test)]
        if self.accept_fingerprint.as_deref() == Some(fingerprint.as_str()) {
            return Ok(true);
        }
        let found = match russh::keys::known_hosts::check_known_hosts_path(&self.host, self.port, &key, known_hosts_file()) {
            Ok(true) => return Ok(true),
            Ok(false) => match pubkey_openssh_line(&key) {
                Some(openssh) => {
                    Unverified::Unknown(HostKey { host: self.host.clone(), port: self.port, kind: key.algorithm().to_string().trim_start_matches("ssh-").to_uppercase(), fingerprint, openssh })
                }
                None => Unverified::Unreadable(olo_kit::en!("its key couldn’t be read").into()),
            },
            Err(russh::keys::Error::KeyChanged { line }) => Unverified::Changed(fingerprint, line),
            Err(e) => Unverified::Unreadable(e.to_string()),
        };
        *self.unverified.lock().unwrap_or_else(|e| e.into_inner()) = Some(found);
        Ok(false)
    }

    fn adjust_window(&mut self, _channel: russh::ChannelId, window: u32) -> u32 {
        let now = std::time::Instant::now();
        let round_trip = self.round_trip.unwrap_or(Duration::from_millis(100));
        let over = now.duration_since(self.came.0);
        if over < Duration::from_millis(200).max(round_trip * 2) {
            return window;
        }
        let came = std::mem::replace(&mut self.came, (now, 0)).1;
        if over > Duration::from_secs(2) {
            return window;
        }
        next_window(window, came as f64 / over.as_secs_f64(), round_trip)
    }

    async fn data(&mut self, _channel: russh::ChannelId, data: &[u8], _session: &mut russh::client::Session) -> Result<(), Self::Error> {
        self.came.1 += data.len() as u64;
        Ok(())
    }
}

/// Connect over native Rust SSH and authenticate using the configured [`SshAuth`].
pub async fn connect_and_auth_ssh(
    ssh_user: &str,
    ssh_host: &str,
    ssh_port: u16,
    auth: &SshAuth,
    key_passphrase: Option<&str>,
) -> Result<(russh::client::Handle<SshClientHandler>, AuthenticatedKeyInfo), String> {
    let (handle, info, _, _) = connect_and_auth_ssh_timed(ssh_user, ssh_host, ssh_port, auth, key_passphrase, &SignIn::default()).await?;
    Ok((handle, info))
}

/// [`connect_and_auth_ssh`], also returning the TCP connect round trip measured before SSH
/// key exchange (used for initial link RTT and far-host window/compression choices).
async fn connect_and_auth_ssh_timed(
    ssh_user: &str,
    ssh_host: &str,
    ssh_port: u16,
    auth: &SshAuth,
    key_passphrase: Option<&str>,
    sign_in: &SignIn,
) -> Result<(russh::client::Handle<SshClientHandler>, AuthenticatedKeyInfo, Duration, IpAddr), String> {
    #[cfg(test)]
    test_roads::host(ssh_host, ssh_port, "SSH");
    let unverified = Arc::new(std::sync::Mutex::new(None));
    let connect_op = async {
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((ssh_host, ssh_port)).await.map_err(|e| olo_kit::en!("SSH connect {}:{}: {}", ssh_host, ssh_port, e))?.collect();
        let began = std::time::Instant::now();
        let stream = tokio::net::TcpStream::connect(&addrs[..]).await.map_err(|e| olo_kit::en!("SSH connect {}:{}: {}", ssh_host, ssh_port, e))?;
        let opened_in = began.elapsed();
        let peer = stream.peer_addr().map_err(|e| e.to_string())?.ip();
        let _ = stream.set_nodelay(true);
        let mut ssh_cfg = russh::client::Config {
            inactivity_timeout: Some(Duration::from_secs(120)),
            keepalive_interval: Some(Duration::from_secs(20)),
            nodelay: true,
            ..Default::default()
        };
        if opened_in >= SSH_FAR {
            ssh_cfg.window_size = WINDOW_FAR;
            ssh_cfg.preferred.compression = std::borrow::Cow::Borrowed(&[russh::compression::ZLIB_LEGACY, russh::compression::ZLIB, russh::compression::NONE]);
        }
        let handler = SshClientHandler {
            host: ssh_host.to_owned(),
            port: ssh_port,
            unverified: unverified.clone(),
            round_trip: Some(opened_in),
            came: (std::time::Instant::now(), 0),
            #[cfg(test)]
            accept_fingerprint: None,
        };
        let handle = russh::client::connect_stream(Arc::new(ssh_cfg), stream, handler).await.map_err(|e| {
            let refused = unverified.lock().unwrap_or_else(|e| e.into_inner()).take();
            if refused.is_some() {
                sign_in.needs_person.store(true, Ordering::Release);
            }
            match refused {
                Some(Unverified::Unknown(key)) => key.to_error(),
                Some(Unverified::Changed(fingerprint, line)) => olo_kit::en!(
                    "{} answered with another key than the one this computer knows for it (now {}; the one known is on line {} of {}). Someone may be between you and the host, or the host was reinstalled. Nothing was sent to it. If it was reinstalled, forget the old key with: ssh-keygen -R {}",
                    ssh_host,
                    fingerprint,
                    line,
                    known_hosts_file().display(),
                    if ssh_port == 22 { ssh_host.to_owned() } else { format!("'[{ssh_host}]:{ssh_port}'") }
                ),
                Some(Unverified::Unreadable(why)) => olo_kit::en!("{}’s identity couldn’t be checked ({}). Nothing was sent to it.", ssh_host, why),
                None => olo_kit::en!("SSH connect {}:{}: {}", ssh_host, ssh_port, e),
            }
        })?;
        Ok::<_, String>((handle, opened_in, peer))
    };
    let (mut handle, opened_in, peer) = tokio::time::timeout(Duration::from_secs(15), connect_op).await.map_err(|_| olo_kit::en!("timed out connecting to SSH at {}:{}", ssh_host, ssh_port))??;

    let rsa_hash = handle.best_supported_rsa_hash().await.ok().flatten().flatten();

    // An agent can ask the person to sign. After one attempt, wait for the
    // whole connection to succeed before asking that agent again.
    let mut used_agent = false;
    let info = match auth {
        SshAuth::OpRef { reference } => {
            let key = if let Some(key) = sign_in.key.get() {
                key.clone()
            } else {
                sign_in.needs_person.store(true, Ordering::Release);
                let reference = reference.clone();
                let read = tokio::task::spawn_blocking(move || {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
                    op_cli::read_ssh_private_key_with(&reference, |cmd| {
                        tokio::runtime::Handle::current().block_on(async {
                            let mut op = tokio::process::Command::from(cmd);
                            tokio::time::timeout_at(deadline, op.kill_on_drop(true).output()).await.map_err(std::io::Error::other)?
                        })
                    })
                });
                let pem = zeroize::Zeroizing::new(read.await.map_err(|e| e.to_string())?.map_err(|e| olo_kit::en!("op:// key lookup failed: {}", e))?);
                let key = Arc::new(russh::keys::decode_secret_key(&pem, key_passphrase).map_err(|e| olo_kit::en!("invalid SSH private key from op://: {}", e))?);
                sign_in.key.get_or_init(|| key).clone()
            };
            sign_in.needs_person.store(false, Ordering::Release);
            let pubkey = key.public_key();
            let fp = pubkey.fingerprint(HashAlg::Sha256).to_string();
            let openssh = pubkey_openssh_line(pubkey);
            let hash = if key.algorithm().is_rsa() { rsa_hash } else { None };
            let key_with_alg = russh::keys::PrivateKeyWithHashAlg::new(key, hash);
            let res = handle.authenticate_publickey(ssh_user, key_with_alg).await.map_err(|e| olo_kit::en!("SSH public-key auth failed for {}@{}: {}", ssh_user, ssh_host, e))?;
            if !res.success() {
                // russh also returns Failure when its reply channel closes.
                if handle.is_closed() {
                    return Err(olo_kit::en!("the host didn't answer").into());
                }
                sign_in.needs_person.store(true, Ordering::Release);
                return Err(olo_kit::en!("SSH server rejected op:// key for {}@{}", ssh_user, ssh_host));
            }
            AuthenticatedKeyInfo { openssh_pubkey: openssh, fingerprint: fp }
        }
        SshAuth::KeyFile { path } => try_auth_key_file(&mut handle, ssh_user, &expand_tilde(path), rsa_hash, key_passphrase, sign_in).await?,
        SshAuth::Agent { .. } | SshAuth::Auto => {
            let only_fp = if let SshAuth::Agent { key_fingerprint } = auth { key_fingerprint.as_deref() } else { None };
            sign_in.needs_person.store(true, Ordering::Release);
            let mut reasons = Vec::new();
            let mut found = None;
            match try_auth_agent(&mut handle, ssh_user, rsa_hash, only_fp).await {
                Ok(info) => {
                    used_agent = true;
                    found = Some(info);
                }
                // The route can disappear while the agent is signing. A key
                // file can't help on that connection either.
                Err(_) if handle.is_closed() => {
                    sign_in.needs_person.store(false, Ordering::Release);
                    return Err(olo_kit::en!("the host didn't answer").into());
                }
                Err(e) if matches!(auth, SshAuth::Agent { .. }) => return Err(e),
                Err(e) => reasons.push(format!("SSH agent: {e}")),
            }
            if found.is_none() {
                for key_path in tokio::task::spawn_blocking(default_identity_files).await.map_err(|e| e.to_string())? {
                    match try_auth_key_file(&mut handle, ssh_user, &key_path, rsa_hash, key_passphrase, sign_in).await {
                        Ok(info) => {
                            found = Some(info);
                            break;
                        }
                        Err(e) if !sign_in.needs_person() => return Err(e),
                        Err(e) => reasons.push(format!("{}: {e}", key_path.display())),
                    }
                }
            }
            match found {
                Some(info) => info,
                None => return Err(olo_kit::en!("SSH key authentication failed for {}@{} ({})", ssh_user, ssh_host, reasons.join("; "))),
            }
        }
    };
    sign_in.needs_person.store(used_agent, Ordering::Release);
    Ok((handle, info, opened_in, peer))
}

async fn try_auth_key_file(
    handle: &mut russh::client::Handle<SshClientHandler>,
    ssh_user: &str,
    path: &Path,
    rsa_hash: Option<HashAlg>,
    passphrase: Option<&str>,
    sign_in: &SignIn,
) -> Result<AuthenticatedKeyInfo, String> {
    sign_in.needs_person.store(true, Ordering::Release);
    // A home directory can itself be on the network. Keep the dial's timer
    // running while the file system answers.
    let file = path.to_owned();
    let passphrase = passphrase.map(|s| zeroize::Zeroizing::new(s.to_owned()));
    let key = tokio::task::spawn_blocking(move || {
        if !file.is_file() {
            return Err(olo_kit::en!("key file not found at {}", file.display()));
        }
        russh::keys::load_secret_key(&file, passphrase.as_ref().map(|s| s.as_str())).map_err(|e| olo_kit::en!("could not load {}: {}", file.display(), e))
    })
    .await
    .map_err(|e| e.to_string())??;
    let pubkey = key.public_key();
    let fp = pubkey.fingerprint(HashAlg::Sha256).to_string();
    let openssh = pubkey_openssh_line(pubkey);
    let hash = if key.algorithm().is_rsa() { rsa_hash } else { None };
    let key_with_alg = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    // A transport failure while sending the key is not a refusal.
    sign_in.needs_person.store(false, Ordering::Release);
    let res = handle.authenticate_publickey(ssh_user, key_with_alg).await.map_err(|e| olo_kit::en!("SSH key auth error: {}", e))?;
    if !res.success() {
        if handle.is_closed() {
            return Err(olo_kit::en!("the host didn't answer").into());
        }
        sign_in.needs_person.store(true, Ordering::Release);
        return Err(olo_kit::en!("server rejected key {}", path.display()));
    }
    Ok(AuthenticatedKeyInfo { openssh_pubkey: openssh, fingerprint: fp })
}

/// Public fingerprints only, using the same sockets as Set Up's SSH sign-in.
pub(crate) fn elevation_agent_keys() -> Result<Vec<String>, String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    Ok(runtime.block_on(async {
        let mut found = Vec::new();
        for socket in discover_agent_sockets() {
            let Ok(mut agent) = AgentClient::connect_uds(&socket).await else { continue };
            let Ok(identities) = agent.request_identities().await else { continue };
            for identity in identities {
                let fingerprint = match identity {
                    AgentIdentity::PublicKey { key, .. } => key.fingerprint(HashAlg::Sha256),
                    AgentIdentity::Certificate { certificate, .. } => russh::keys::PublicKey::from(certificate.public_key().clone()).fingerprint(HashAlg::Sha256),
                }
                .to_string();
                if !found.contains(&fingerprint) {
                    found.push(fingerprint);
                }
            }
        }
        found
    }))
}

#[cfg(unix)]
async fn try_auth_agent(handle: &mut russh::client::Handle<SshClientHandler>, ssh_user: &str, rsa_hash: Option<HashAlg>, only_fp: Option<&str>) -> Result<AuthenticatedKeyInfo, String> {
    let sockets = tokio::task::spawn_blocking(discover_agent_sockets).await.map_err(|e| e.to_string())?;
    if sockets.is_empty() {
        return Err(olo_kit::en!("no SSH agent socket found (start Olo Passwords, 1Password SSH agent, or ssh-agent)").into());
    }
    let mut tried = 0usize;
    for sock in sockets {
        let Ok(mut agent) = AgentClient::connect_uds(&sock).await else { continue };
        let Ok(identities) = agent.request_identities().await else { continue };
        for ident in identities {
            let (pk, fp) = match &ident {
                AgentIdentity::PublicKey { key, .. } => (key.clone(), key.fingerprint(HashAlg::Sha256).to_string()),
                AgentIdentity::Certificate { certificate, .. } => {
                    let pk = russh::keys::PublicKey::from(certificate.public_key().clone());
                    let fp = pk.fingerprint(HashAlg::Sha256).to_string();
                    (pk, fp)
                }
            };
            if let Some(want) = only_fp
                && want != fp
            {
                continue;
            }
            tried += 1;
            let ok = match ident {
                AgentIdentity::PublicKey { key, .. } => {
                    let hash = if key.algorithm().is_rsa() { rsa_hash } else { None };
                    handle.authenticate_publickey_with(ssh_user, key, hash, &mut agent).await.map(|r| r.success()).unwrap_or(false)
                }
                AgentIdentity::Certificate { certificate, .. } => {
                    let hash = if certificate.algorithm().is_rsa() { rsa_hash } else { None };
                    handle.authenticate_certificate_with(ssh_user, certificate, hash, &mut agent).await.map(|r| r.success()).unwrap_or(false)
                }
            };
            if ok {
                return Ok(AuthenticatedKeyInfo { openssh_pubkey: pubkey_openssh_line(&pk), fingerprint: fp });
            }
        }
    }
    if tried == 0 { Err(olo_kit::en!("SSH agent has no matching keys loaded").into()) } else { Err(olo_kit::en!("server rejected all {} key(s) offered by SSH agent", tried)) }
}

#[cfg(not(unix))]
async fn try_auth_agent(_handle: &mut russh::client::Handle<SshClientHandler>, _ssh_user: &str, _rsa_hash: Option<HashAlg>, _only_fp: Option<&str>) -> Result<AuthenticatedKeyInfo, String> {
    Err("SSH agent is only supported on Unix platforms".into())
}

/// Execute a command on an open `russh` session, optionally piping `stdin_bytes`
/// and streaming stdout/stderr lines to `on_line`.
pub async fn ssh_exec(handle: &russh::client::Handle<SshClientHandler>, what: &str, command: &str, path: LinePath, stdin_bytes: Option<&[u8]>, timeout: Duration, mut on_line: impl FnMut(&str)) -> Result<ExecOutput, String> {
    let mut channel = handle.channel_open_session().await.map_err(|e| format!("SSH open channel: {e}"))?;
    exec_line(&channel, what, command, path).await?;

    if let Some(bytes) = stdin_bytes {
        // Chunk writes so large uploads (e.g. olo-armadad binary) respect SSH windowing.
        for chunk in bytes.chunks(32 * 1024) {
            channel.data(chunk).await.map_err(|e| format!("SSH stdin write: {e}"))?;
        }
        channel.eof().await.map_err(|e| format!("SSH stdin eof: {e}"))?;
    }

    let mut stdout = ReplyLines::default();
    let mut stderr = ReplyLines::default();
    let mut exit_code: Option<u32> = None;

    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            let _ = channel.close().await;
            return Err(olo_kit::en!("remote command timed out after {}s", timeout.as_secs()));
        }
        match tokio::time::timeout(deadline - now, channel.wait()).await {
            Ok(Some(russh::ChannelMsg::Data { data })) => stdout.report(&data, &mut on_line),
            Ok(Some(russh::ChannelMsg::ExtendedData { data, .. })) => stderr.report(&data, &mut on_line),
            Ok(Some(russh::ChannelMsg::ExitStatus { exit_status })) => {
                exit_code = Some(exit_status);
            }
            Ok(None) => break,
            Ok(_) => {}
            Err(_) => {
                let _ = channel.close().await;
                return Err(olo_kit::en!("remote command timed out after {}s", timeout.as_secs()));
            }
        }
    }
    let stdout = stdout.finish(&mut on_line);
    let stderr = stderr.finish(&mut on_line);
    Ok(ExecOutput { exit_code: exit_code.unwrap_or(0), stdout, stderr })
}

async fn try_bootstrap_quic(
    handle: Arc<russh::client::Handle<SshClientHandler>>,
    peer: IpAddr,
    local_user: &LocalUserConfig,
    key_info: &AuthenticatedKeyInfo,
    older: &AtomicBool,
) -> Result<(quinn::Connection, String, UserIdentity), String> {
    /// Why the bridge didn't start: a daemon older than `bridge`, or anything else.
    enum Unstarted {
        Older,
        Failed(String),
    }
    impl From<String> for Unstarted {
        fn from(why: String) -> Self {
            Unstarted::Failed(why)
        }
    }
    impl From<&str> for Unstarted {
        fn from(why: &str) -> Self {
            Unstarted::Failed(why.to_owned())
        }
    }
    let person = UserIdentity {
        handle: local_user.handle.clone(),
        email: local_user.email.clone(),
        display_name: local_user.display_name.clone(),
        auth_level: AuthLevel::VerifiedKey { fingerprint: key_info.fingerprint.clone() },
    };
    let (channel, established) = loop {
        let flags = older.load(Ordering::Relaxed);
        let mut channel = handle.channel_open_session().await.map_err(|e| format!("SSH open channel: {e}"))?;
        let (cmd, hello) = bridge_start("quic", &person, Some(&key_info.fingerprint), None, flags);
        exec_line(&channel, "Starting QUIC's bridge on the host", &cmd, LinePath::Account).await.map_err(|e| format!("the QUIC bridge: {e}"))?;
        if !hello.is_empty() {
            channel.data(&hello[..]).await.map_err(|e| format!("SSH write to the QUIC bridge: {e}"))?;
        }
        // (Given up on, the bridge's channel is closed: the bridge ends with it at once, and
        // the port it bound is free for the next. Left open, it held it a minute.)
        let established = async {
            let mut stdout_buf = String::new();
            let mut stderr_buf = String::new();
            let mut exit = None;
            let ready: serde_json::Value = loop {
                match tokio::time::timeout(Duration::from_secs(10), channel.wait()).await {
                    Ok(Some(russh::ChannelMsg::Data { data })) => {
                        stdout_buf.push_str(&String::from_utf8_lossy(&data));
                        if let Some(nl) = stdout_buf.find('\n') {
                            let line = stdout_buf[..nl].trim();
                            break serde_json::from_str(line).map_err(|e| format!("invalid QUIC bridge handshake `{line}`: {e}"))?;
                        }
                    }
                    Ok(Some(russh::ChannelMsg::ExtendedData { data, .. })) => {
                        stderr_buf.push_str(&String::from_utf8_lossy(&data));
                    }
                    Ok(Some(russh::ChannelMsg::ExitStatus { exit_status })) => exit = Some(exit_status),
                    // (A daemon older than `bridge` refuses it in its own words, having
                    // read nothing: started again with the flags, below. Any other end is
                    // said as it was.)
                    Ok(None) if !flags && olo_armada_proto::bridge::refused_by_older(exit, &stdout_buf, &stderr_buf) => return Err(Unstarted::Older),
                    Ok(None) => return Err(Unstarted::Failed(format!("the host's QUIC bridge closed early: {}", stderr_buf.trim()))),
                    Err(_) => return Err("timed out waiting for the host's QUIC bridge's handshake".into()),
                    _ => {}
                }
            };

            let port = ready["port"].as_u64().ok_or("missing port in the QUIC bridge’s handshake")? as u16;
            let bound_ip = ready["bind"].as_str().unwrap_or("");
            let cert_sha384 = ready["cert_sha384"].as_str().ok_or("missing cert_sha384")?.to_owned();
            let token = ready["token"].as_str().ok_or("missing token")?.to_owned();
            let auth_level: AuthLevel = serde_json::from_value(ready["auth_level"].clone()).unwrap_or(AuthLevel::VerifiedKey { fingerprint: key_info.fingerprint.clone() });

            let is_local_ssh = peer.is_loopback();
            if (bound_ip == "127.0.0.1" || bound_ip == "::1") && !is_local_ssh {
                return Err(format!("the host's QUIC bridge bound loopback {bound_ip} only").into());
            }

            let mut tls_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(olo_pqc::tls::strict_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .map_err(|e| format!("TLS13 client config: {e}"))?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(Sha384PinVerifier { expected_hex: cert_sha384 }))
                .with_no_client_auth();
            tls_cfg.alpn_protocols = vec![QUIC_ALPN.to_vec()];

            let quic_crypto = quinn::crypto::rustls::QuicClientConfig::with_initial(Arc::new(tls_cfg), olo_pqc::tls::quic_initial_suite()).map_err(|e| format!("QUIC client crypto: {e}"))?;
            let mut client_cfg = quinn::ClientConfig::new(Arc::new(quic_crypto));
            let mut transport = quinn::TransportConfig::default();
            transport.keep_alive_interval(Some(Duration::from_secs(10)));
            client_cfg.transport_config(Arc::new(transport));

            // Use the address that actually answered SSH, even on a host with several.
            let addr = std::net::SocketAddr::new(peer, port);
            #[cfg(test)]
            if !test_roads::quic(addr) {
                return Err("under test, QUIC goes only to a port of a host the test started".into());
            }
            let bind_addr: std::net::SocketAddr = if addr.is_ipv6() { "[::]:0".parse().unwrap() } else { "0.0.0.0:0".parse().unwrap() };
            let mut endpoint = quinn::Endpoint::client(bind_addr).map_err(|e| format!("QUIC client bind: {e}"))?;
            endpoint.set_default_client_config(client_cfg);
            // Use a fast 4s UDP handshake timeout so firewalled hosts fail over smoothly to the SSH bridge.
            let connecting = endpoint.connect(addr, "olo-armadad").map_err(|e| format!("QUIC connect: {e}"))?;
            let quic_conn = tokio::time::timeout(Duration::from_secs(4), connecting).await.map_err(|_| format!("QUIC UDP handshake timed out to {addr}"))?.map_err(|e| format!("QUIC handshake: {e}"))?;

            Ok((quic_conn, token, auth_level))
        }
        .await;
        match established {
            Err(Unstarted::Older) => {
                let _ = channel.close().await;
                older.store(true, Ordering::Relaxed);
            }
            established => break (channel, established),
        }
    };
    let (quic_conn, token, auth_level) = match established {
        Ok(done) => done,
        Err(why) => {
            let _ = channel.close().await;
            return Err(match why {
                Unstarted::Older => "the host's daemon refused its QUIC bridge".to_owned(),
                Unstarted::Failed(why) => why,
            });
        }
    };
    // Keep SSH handle & bridge channel alive for the duration of the QUIC connection.
    tokio::spawn(async move {
        let _keep = (handle, channel);
        futures_util_keep().await;
    });

    let user = UserIdentity { handle: local_user.handle.clone(), email: local_user.email.clone(), display_name: local_user.display_name.clone(), auth_level };
    Ok((quic_conn, token, user))
}

/// How the app starts the host's bridge for `mode` (`quic`, or a stdio bridge's: `rpc`,
/// `push`, `present`, `keys`, `files`, `folders`): its command, and what it is given first.
/// Who the person is (and the keys channel's `writer`) goes in that first line
/// (`olo_armada_proto::bridge`), never on the command line, where every account on the
/// host reads it (`ps`), nor in the bridge's environment. To a daemon `older` than
/// `bridge`, which knows only the flags, in them, as before: said in the sidebar
/// ([`ArmadaConn::person_on_command_line`]).
fn bridge_start(mode: &str, user: &UserIdentity, key_fp: Option<&str>, writer: Option<&str>, older: bool) -> (String, Vec<u8>) {
    if older {
        let fp_flag = key_fp.map(|f| format!(" --key-fp '{}'", sh_escape(f))).unwrap_or_default();
        let person = format!(" --user '{}' --email '{}' --name '{}'{fp_flag}", sh_escape(&user.handle), sh_escape(&user.email), sh_escape(&user.display_name));
        let args = match mode {
            "quic" => format!("quic-bridge{person}"),
            "keys" => format!("stdio-bridge --mode keys --writer '{}'", sh_escape(writer.unwrap_or_default())),
            _ => format!("stdio-bridge --mode {}{person}", sh_escape(mode)),
        };
        return (armadad_cmd(&args), Vec::new());
    }
    let hello = olo_armada_proto::bridge::BridgeHello {
        handle: user.handle.clone(),
        email: user.email.clone(),
        name: user.display_name.clone(),
        key_fp: key_fp.map(str::to_owned),
        writer: writer.map(str::to_owned),
    };
    (armadad_cmd(&format!("bridge '{}'", sh_escape(mode))), hello.line().into_bytes())
}

/// A stdio bridge for `mode` started on the host over SSH ([`bridge_start`]), `header` its
/// first input after the hello, as this app's end of a socket ([`ssh_stream`]).
fn bridge_stream(
    rt: &tokio::runtime::Runtime,
    ssh: &Arc<russh::client::Handle<SshClientHandler>>,
    mode: &str,
    user: &UserIdentity,
    key_fp: Option<&str>,
    older: &AtomicBool,
    header: &[u8],
) -> Result<std::os::unix::net::UnixStream, String> {
    let (cmd, mut first) = bridge_start(mode, user, key_fp, None, older.load(Ordering::Relaxed));
    first.extend_from_slice(header);
    // (The road by its name, where a line too long for a shell is refused: [`one_argument`].)
    let what = match mode {
        "files" => "The host's files",
        "present" => "Presence on the host",
        "folders" => "The host's folders",
        "port" => "Port forwarding",
        "push" => "The host's notices",
        _ => "A bridge on the host",
    };
    ssh_stream(rt, ssh, what, cmd, first, mode == "port")
}

/// A job's log's bridge, over SSH ([`ArmadaConn::open_job_log`]): nothing of the person on
/// its command line, its ask on its input; the channel serves whoever the host's account is.
fn job_log_command() -> String {
    armadad_cmd("stdio-bridge --mode joblog")
}

/// `olo-armadad ARGS` (already quoted for a shell) as the host's shell runs it: the
/// account's own, else the host's.
pub fn armadad_cmd(args: &str) -> String {
    format!(
        "if [ -x \"$HOME/.local/bin/olo-armadad\" ]; then exec \"$HOME/.local/bin/olo-armadad\" {args}; \
         elif [ -x /usr/local/bin/olo-armadad ]; then exec /usr/local/bin/olo-armadad {args}; \
         else exec olo-armadad {args}; fi"
    )
}

async fn futures_util_keep() {
    tokio::time::sleep(Duration::from_secs(86400 * 365)).await;
}

pub fn sh_escape(s: &str) -> String {
    s.replace('\'', "'\\''")
}

/// The folders a system keeps its programs in: first on the PATH of every probe and step Set Up
/// and Deprovision run, here and over SSH ([`LinePath::SystemFirst`]), before whatever the
/// account's own start files made of it (Fedora's `~/.bashrc` puts `~/.local/bin` first).
/// So a `sudo`, `podman` or `base64` a tool left in the account's home isn't the one run by
/// accident. It is no wall: whatever runs as the account can still stand in for any of them (a
/// function named `sudo` in its `~/.bashrc`, another login shell), and in login mode the agents
/// are that account ([`crate::host_setup::LOGIN_MODE_AGENTS_ARE_YOU`]). `/run/wrappers/bin` is
/// NixOS's, where its sudo is and no other; a host without it finds nothing there.
pub(crate) const SYSTEM_PATH: &str = "/run/wrappers/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The longest line the app starts a shell with, here or on a host: Linux takes one argument
/// of 128 KiB at most, its NUL counted (`MAX_ARG_STRLEN`), and a line is one, to `sh -c` here
/// and to the account's shell over SSH ([`by_sh`]'s, whose quoted word is one again to
/// `/bin/sh`). The longest any gives today is Set Up's probe, 16,835 bytes as carried
/// (ARMADA-HOST-9 S-3).
pub(crate) const LINE_MOST: usize = 128 * 1024 - 1;

/// `line` where a shell can be given it in one argument ([`LINE_MOST`]); else why not, in
/// words naming `what` it is for and never its words, before anything is sent or started.
pub(crate) fn one_argument(what: &str, line: String) -> Result<String, String> {
    if line.len() > LINE_MOST {
        return Err(olo_kit::en!("{}: its command is {} bytes, more than a shell takes in one piece ({} at most), so nothing was run.", what, line.len(), LINE_MOST));
    }
    Ok(line)
}

/// The PATH [`by_sh`]'s `/bin/sh` runs a line with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinePath {
    /// The account's own, as its shell made it: every road of the app's, so a line finds the
    /// `olo-armadad` (or `sh`, or the Token Pool's program) it found before it was carried.
    Account,
    /// The system's folders first ([`SYSTEM_PATH`]), the account's after them, `base64` too:
    /// Set Up's and Deprovision's, and no other's.
    SystemFirst,
}

/// The line SSH hands the account's own shell for `cmd`, which every shell reads alike (sh,
/// bash, zsh, fish, tcsh: one word in single quotes, with no quote, backslash, `!` or line in
/// it): `/bin/sh` with `path`'s PATH, then `cmd`, carried in base64 so that no shell but sh
/// reads a character of it. Where the base64 can't be read back (a host without the program),
/// nothing runs, and the exit is 127. Else what `cmd` writes, its exit and what it is given on
/// its input are its own: the shells between add nothing.
pub(crate) fn by_sh(cmd: &str, path: LinePath) -> String {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(cmd);
    let first = match path {
        LinePath::Account => String::new(),
        LinePath::SystemFirst => format!("PATH={SYSTEM_PATH}${{PATH:+:$PATH}}; export PATH; "),
    };
    format!("exec /bin/sh -c '{first}olo_armada_cmd=$(printf %s {b64} | base64 -d) || exit 127; eval \"$olo_armada_cmd\"'")
}

/// The one road of every line the app gives a host over SSH (its bridges, QUIC's start, its
/// helpers', the Token Pool's, Set Up's and Deprovision's): [`by_sh`]'s, so it is read by sh
/// whatever shell the account signs in to (ARMADA-HOST-9 S-3: under fish or tcsh none of them
/// was, and the app reached no daemon there). One too long for a shell is refused here, by
/// the name of the road (`what`), never its words: an older daemon's bridge is started with the
/// person's name and email on its line ([`bridge_start`]'s flags).
pub(crate) async fn exec_line(channel: &russh::Channel<russh::client::Msg>, what: &str, line: &str, path: LinePath) -> Result<(), String> {
    channel.exec(true, carried(what, line, path)?).await.map_err(|e| format!("SSH exec: {e}"))
}

/// [`by_sh`]'s line for `line`, where a shell takes it ([`one_argument`]).
fn carried(what: &str, line: &str, path: LinePath) -> Result<String, String> {
    one_argument(what, by_sh(line, path))
}

#[derive(Debug)]
struct Sha384PinVerifier {
    expected_hex: String,
}

impl ServerCertVerifier for Sha384PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = olo_pqc::tls::sha384_hex(end_entity.as_ref());
        if actual == self.expected_hex {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(format!("ML-DSA-87 cert pin mismatch: expected {}, got {actual}", self.expected_hex)))
        }
    }

    fn verify_tls12_signature(&self, _m: &[u8], _c: &CertificateDer<'_>, _d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 forbidden under CNSA 2.0".into()))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &olo_pqc::tls::strict_provider().signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        olo_pqc::tls::strict_provider().signature_verification_algorithms.supported_schemes()
    }
}

/// How commands are run as a host's account, outside the daemon: what puts the Token
/// Pool's own program there and asks it (`olo_pool_ui::remote`, as Olo Rex Client does
/// over its SSH connections).
#[derive(Clone)]
pub enum HostShell {
    /// This computer's own account. (Never under test, where `ArmadaConn::shell` gives a
    /// test's answers instead.)
    #[cfg_attr(test, allow(dead_code))]
    Local,
    /// A far host's, over the connection's SSH.
    Ssh(Arc<russh::client::Handle<SshClientHandler>>),
    /// A test's host on this computer: what its test answers, nothing run.
    #[cfg(test)]
    Test(test_roads::Answers),
}

/// The runtime the work done through a [`HostShell`] runs on: one for the app, asleep
/// while nothing is asked.
pub fn shell_runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).thread_name("armada-host-shell").build().expect("a runtime for host commands"))
}

impl olo_pool_ui::remote::Reach for HostShell {
    async fn command(&self, command: &str, input: Option<&[u8]>) -> Result<(bool, String), String> {
        // (As long as a command may take: a program's worth of bytes sent included.)
        let within = Duration::from_secs(120 + input.map_or(0, <[u8]>::len) as u64 / 20_000);
        match self {
            HostShell::Local => {
                use tokio::io::AsyncWriteExt as _;
                // (Both its outputs as one, in the order it wrote them.)
                let mut child = tokio::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg(one_argument("A command here", format!("exec 2>&1; {command}"))?)
                    .stdin(if input.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() })
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| format!("sh: {e}"))?;
                if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
                    // (A command that reads none of it has closed its end: not a failure of ours.)
                    let _ = stdin.write_all(bytes).await;
                }
                let out = tokio::time::timeout(within, child.wait_with_output()).await.map_err(|_| olo_kit::en!("the command didn’t end in {} s", within.as_secs()))?.map_err(|e| e.to_string())?;
                Ok((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()))
            }
            HostShell::Ssh(ssh) => {
                let mut channel = ssh.channel_open_session().await.map_err(|e| format!("SSH open channel: {e}"))?;
                exec_line(&channel, "A command on the host", command, LinePath::Account).await?;
                if let Some(bytes) = input {
                    for chunk in bytes.chunks(32 * 1024) {
                        channel.data(chunk).await.map_err(|e| format!("SSH stdin write: {e}"))?;
                    }
                }
                channel.eof().await.map_err(|e| format!("SSH stdin eof: {e}"))?;
                let (mut said, mut status) = (Vec::new(), None);
                let ended = tokio::time::timeout(within, async {
                    while let Some(msg) = channel.wait().await {
                        match msg {
                            russh::ChannelMsg::Data { data } | russh::ChannelMsg::ExtendedData { data, .. } => said.extend_from_slice(&data),
                            russh::ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                            _ => {}
                        }
                    }
                })
                .await;
                if ended.is_err() {
                    let _ = channel.close().await;
                    return Err(olo_kit::en!("the command didn’t end in {} s", within.as_secs()));
                }
                // (No status: it ended by a signal, or the connection did.)
                Ok((status == Some(0), String::from_utf8_lossy(&said).into_owned()))
            }
            #[cfg(test)]
            HostShell::Test(answer) => Ok(answer(command)),
        }
    }

    async fn follow(&self, command: &str, chunk: &mut (dyn FnMut(&[u8]) -> bool + Send)) -> olo_pool_ui::remote::Followed {
        use olo_pool_ui::remote::Followed;
        match self {
            HostShell::Local => {
                use tokio::io::AsyncReadExt as _;
                let Ok(command) = one_argument("A command here", command.to_owned()) else { return Followed::NotBegun };
                let spawned = tokio::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg(command)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .spawn();
                let Ok(mut child) = spawned else { return Followed::NotBegun };
                let Some(mut out) = child.stdout.take() else { return Followed::NotBegun };
                let mut buf = vec![0u8; 64 << 10];
                loop {
                    match out.read(&mut buf).await {
                        Ok(0) => return Followed::Ended,
                        Ok(n) => {
                            if !chunk(&buf[..n]) {
                                return Followed::Ended;
                            }
                        }
                        Err(_) => return Followed::Broke,
                    }
                }
            }
            HostShell::Ssh(ssh) => {
                let Ok(mut channel) = ssh.channel_open_session().await else { return Followed::NotBegun };
                if exec_line(&channel, "A command on the host", command, LinePath::Account).await.is_err() {
                    return Followed::NotBegun;
                }
                let _ = channel.eof().await;
                // (Dropped with whoever follows it: the channel closes, and the program
                // there, its output gone, ends.)
                while let Some(msg) = channel.wait().await {
                    if let russh::ChannelMsg::Data { data } = msg
                        && !chunk(&data)
                    {
                        let _ = channel.close().await;
                        break;
                    }
                }
                Followed::Ended
            }
            #[cfg(test)]
            HostShell::Test(answer) => {
                let (_, said) = answer(command);
                chunk(said.as_bytes());
                Followed::Ended
            }
        }
    }
}

/// Whether a call that failed (`said`: the transport's words for it) met a host that
/// didn't answer in time, rather than a connection that went: for the status line's
/// words, which say which in a person’s ("build-box didn’t answer"), the transport’s
/// own in its tip. (A local socket's read that waited its 30 s is "Resource temporarily
/// unavailable (os error 11)"; QUIC's idle end, an SSH command's, a bridge's handshake
/// each say "timed out" or "didn't answer"; anything else is the connection gone.)
pub fn unanswered(said: &str) -> bool {
    ["os error 11", "timed out", "didn't answer", "didn’t answer", "didn’t end in"].iter().any(|w| said.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Under test the app takes no road out but to a test's own: a host that names no
    /// socket (the account's own daemon), a socket outside a test's folder, a call on a
    /// connection made to one, an SSH host the test didn't start, the desktop's SSH keys
    /// asked for a host, and a command on this computer for a host whose test gave no
    /// answers each panic before anything is reached, saying the road and the fault and
    /// nothing of where it led. A listener of the test's own stands behind each road, a
    /// socket spelled from outside its folder and a port on loopback, and nothing reaches
    /// it. A test that gave answers gets them, and nothing is run. (Without the guard a test
    /// window given a host dialled it as it opened, and one given `local` dialled the live
    /// daemon of the agent running the tests: found-9. A window connecting to a test's host
    /// on this computer asked the account's Token Pool how it stood, through `/bin/sh`,
    /// wherever `olo-pool` wasn't on PATH: heard-left-test.)
    #[test]
    fn a_test_reaches_nothing_but_its_own() {
        use std::os::unix::net::UnixListener;
        let dir = crate::test_dir::TestDir::new("roads-test");
        let unix = UnixListener::bind(dir.join("d.sock")).unwrap();
        unix.set_nonblocking(true).unwrap();
        // A later listener can get the same port. Bind it again here
        // instead of waiting for the kernel to pick it a second time.
        // Try a fresh pair if another test takes a port as we release it.
        let (tcp, udp) = (0..3)
            .find_map(|_| {
                let ssh = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                let addr = ssh.local_addr().unwrap();
                let quic = udp.local_addr().unwrap();
                let host = test_roads::host_started(addr.port(), Some(quic.port()));
                test_roads::host("127.0.0.1", addr.port(), "SSH");
                assert!(test_roads::quic(quic));
                drop((host, ssh, udp));
                Some((std::net::TcpListener::bind(addr).ok()?, std::net::UdpSocket::bind(quic).ok()?))
            })
            .expect("could not bind the test host's ports again");
        assert!(!test_roads::quic(udp.local_addr().unwrap()), "another listener inherited the test host's QUIC port");
        tcp.set_nonblocking(true).unwrap();
        let port = tcp.local_addr().unwrap().port();
        // (The test's own socket, by a path from outside its folder.)
        let outside = format!("/proc/self/root{}", dir.join("d.sock").display());
        let user = LocalUserConfig { handle: "sam".into(), email: String::new(), display_name: "Sam".into() };
        let host = |address: &str, socket_path: Option<String>| crate::config::HostEntry {
            id: "box".into(),
            label: "box".into(),
            address: address.into(),
            ssh_key_op_ref: None,
            ssh_auth: crate::config::SshAuth::Auto,
            socket_path,
            admin_address: None,
            setup_mode: None,
            ssh_keys: true,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        };
        let refused = |road: &str, said: &[&str], go: &dyn Fn()| {
            let why = std::panic::catch_unwind(std::panic::AssertUnwindSafe(go)).expect_err(road);
            let why = why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default();
            assert!(said.iter().all(|words| why.contains(words)), "{road}: {why}");
            let home = std::env::var("HOME").unwrap_or_default();
            for place in [outside.as_str(), &dir.display().to_string(), "127.0.0.1", &port.to_string(), "build-02.example.net", "/run/user", &home].into_iter().filter(|p| !p.is_empty()) {
                assert!(!why.contains(place), "{road} says where it led ({place}): {why}");
            }
        };
        refused("the account's daemon", &["named no socket", "ArmadaConn::connect"], &|| drop(ArmadaConn::connect(&host("local", None), &user)));
        refused("a socket outside a test's folder", &["outside a folder of its own", "ArmadaConn::connect"], &|| drop(ArmadaConn::connect(&host("local", Some(outside.clone())), &user)));
        let made = ArmadaConn::LocalUnix {
            sock_path: outside.clone().into(),
            user: UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } },
            next_id: Default::default(),
            wait: ANSWER_WAIT,
        };
        refused("a call on a connection made to one", &["outside a folder of its own", "a call to the daemon"], &|| drop(made.call(Request::TreeList)));
        refused("an SSH host", &["a host it didn't start", "ArmadaConn::connect"], &|| drop(ArmadaConn::connect(&host(&format!("sam@127.0.0.1:{port}"), None), &user)));
        refused("SSH itself", &["a host it didn't start", "SSH"], &|| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            drop(rt.block_on(connect_and_auth_ssh("sam", "127.0.0.1", port, &SshAuth::Auto, None)));
        });
        let answer = crate::keys_channel::desktop_answerer("box".into(), "sam@build-02.example.net".into());
        refused("the desktop's SSH keys", &["the person's SSH keys"], &|| drop(answer("box/sam#1", &[11])));
        let mine = ArmadaConn::LocalUnix {
            sock_path: dir.join("d.sock"),
            user: UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } },
            next_id: Default::default(),
            wait: ANSWER_WAIT,
        };
        refused("a command on this computer", &["a command on this computer", "transport.rs:"], &|| drop(mine.shell()));
        test_roads::shell_answers(&dir.join("d.sock"), |command| (true, format!("asked: {command}")));
        let ran = dir.join("ran");
        let said = shell_runtime().block_on(olo_pool_ui::remote::Reach::command(&mine.shell(), &format!("touch {}", ran.display()), None));
        assert_eq!(said, Ok((true, format!("asked: touch {}", ran.display()))), "a test's own answers weren't given");
        assert!(!ran.exists(), "a test's command was run on this computer");
        assert!(matches!(unix.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "a road reached the test's socket");
        assert!(matches!(tcp.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "a road reached the test's port");
    }

    #[test]
    fn parses_ssh_addresses_with_or_without_scheme_user_and_port() {
        assert_eq!(parse_ssh_address("sam@203.0.113.7"), ("sam".into(), "203.0.113.7".into(), 22));
        assert_eq!(parse_ssh_address("ssh://ubuntu@build.example:2222"), ("ubuntu".into(), "build.example".into(), 2222));
        assert_eq!(parse_ssh_address("ssh://sam@[2001:db8::1]:2200"), ("sam".into(), "2001:db8::1".into(), 2200));
        assert_eq!(default_host_label("ssh://sam@build.example:2222"), "build");
        assert_eq!(default_host_label("sam@203.0.113.7"), "203.0.113.7");
        assert_eq!(default_host_label("local"), "This Computer");
    }

    /// Nothing of the person is on a command line the app starts on a host, where every
    /// account there reads it (`ps`): neither their handle, email or name, their key's
    /// fingerprint, nor their keys channel's writer. The bridges of every mode, QUIC's and
    /// the SSH fallback's, are told them in their first line of input; the screens' relay,
    /// a job's log's and the Token Pool's commands are given none of them. (Only a daemon older than
    /// `bridge` is started with the flags, as `person_on_command_line` says, in the
    /// sidebar.) Set Up's step that writes the person's key is builder-4's (9 S), and is
    /// left to it.
    #[test]
    fn nothing_of_the_person_is_on_a_command_line_the_app_starts_on_a_host() {
        use olo_armada_proto::bridge::BridgeHello;
        let person = UserIdentity {
            handle: "zoe-quill".into(),
            email: "zoe.quill@example.org".into(),
            display_name: "Zoe Quill".into(),
            auth_level: AuthLevel::VerifiedKey { fingerprint: "SHA256:zq0fpQ".into() },
        };
        let (fp, writer) = ("SHA256:zq0fpQ", "zq-writer-42");
        let theirs = ["zoe-quill", "zoe.quill", "Zoe", "Quill", "zq0fpQ", "zq-writer-42"];
        let mut commands = Vec::new();
        for mode in ["quic", "rpc", "push", "present", "keys", "files", "folders", "port"] {
            let (command, first) = bridge_start(mode, &person, Some(fp), (mode == "keys").then_some(writer), false);
            assert!(command.contains(&format!("bridge '{mode}'")), "{mode}: {command}");
            let hello = BridgeHello::read(&first).unwrap_or_else(|e| panic!("{mode}: {e}"));
            assert_eq!(
                (hello.handle.as_str(), hello.email.as_str(), hello.name.as_str(), hello.key_fp.as_deref(), hello.writer.as_deref()),
                ("zoe-quill", "zoe.quill@example.org", "Zoe Quill", Some(fp), (mode == "keys").then_some(writer)),
                "{mode}: not told it whole in its first line"
            );
            commands.push(command);
        }
        commands.push(crate::screens_host::relay_command("run-1", &["list"], true));
        commands.push(job_log_command());
        // (The Token Pool's, as it runs them on the host: every command it asks.)
        #[derive(Clone, Default)]
        struct Recorded(Arc<std::sync::Mutex<Vec<String>>>);
        impl olo_pool_ui::remote::Reach for Recorded {
            fn command(&self, command: &str, _: Option<&[u8]>) -> impl std::future::Future<Output = Result<(bool, String), String>> + Send {
                self.0.lock().unwrap().push(command.to_owned());
                async { Ok((true, String::new())) }
            }
            fn follow(&self, command: &str, _: &mut (dyn FnMut(&[u8]) -> bool + Send)) -> impl std::future::Future<Output = olo_pool_ui::remote::Followed> + Send {
                self.0.lock().unwrap().push(command.to_owned());
                async { olo_pool_ui::remote::Followed::Ended }
            }
        }
        let pool = Recorded::default();
        shell_runtime().block_on(async {
            let _ = olo_pool_ui::remote::probe(&pool).await;
            let _ = olo_pool_ui::remote::ask(&pool, &olo_token_pool::host::Ask::Status).await;
            let _ = olo_pool_ui::remote::remove(&pool).await;
        });
        let asked = pool.0.lock().unwrap().clone();
        assert!(asked.len() >= 3, "the pool's commands weren't asked: {asked:?}");
        commands.extend(asked);
        for command in &commands {
            for word in theirs {
                assert!(!command.contains(word), "“{word}” is on a command line the app starts on a host: {command}");
            }
        }
    }

    // The previous daemon reads the header, and each previous bridge
    // rebuilds it from the fields it knows. None can send Ready.
    #[test]
    fn quick_answers_leave_the_terminal_on_an_old_connection() {
        use olo_armada_proto::{
            presence::{Place, PresenceSays, Presenting},
            quick,
        };
        #[derive(serde::Serialize, serde::Deserialize)]
        struct Before {
            user: Option<UserIdentity>,
            wire: u32,
            ports: olo_armada_proto::ports::Support,
            draws: Vec<String>,
            replaces: Option<u64>,
            scoped_pty: bool,
            via: Option<olo_armada_proto::presence::PresenceVia>,
        }
        let dir = crate::test_dir::TestDir::new("older");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let user = UserIdentity { handle: "sam".into(), email: String::new(), display_name: "Sam".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: ANSWER_WAIT };
        let (write, read) = conn.open_presence(Some(9), quick::VERSION).unwrap();
        let (mut daemon, _) = listener.accept().unwrap();
        daemon.set_read_timeout(Some(Duration::from_secs(75))).unwrap();
        read.set_read_timeout(Some(Duration::from_secs(75))).unwrap();
        let mut reader = BufReader::new(read);
        let mut lines = BufReader::new(daemon.try_clone().unwrap()).lines();
        let first = lines.next().unwrap().unwrap();
        let header = first.strip_prefix("PRESENT ").unwrap();
        assert_eq!(serde_json::from_str::<Presenting>(header).unwrap().quick, quick::VERSION);
        let old: Before = serde_json::from_str(header).unwrap();
        assert_eq!(old.replaces, Some(9));
        assert!(old.scoped_pty);
        let rebuilt: Presenting = serde_json::from_value(serde_json::to_value(old).unwrap()).unwrap();
        assert_eq!(rebuilt.quick, 0);
        assert!(rebuilt.scoped_pty);
        writeln!(daemon, "{}", serde_json::to_string(&ServerPush::Present { conn: 10 }).unwrap()).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(matches!(serde_json::from_str(&line), Ok(ServerPush::Present { conn: 10 })));
        let (out, rx) = PresenceOut::heard();
        out.visit(rebuilt.quick, Place::default(), 1, None);
        drop(out);
        say_places(write, &rx);
        assert!(matches!(serde_json::from_str(&lines.next().unwrap().unwrap()), Ok(PresenceSays::Place { .. })));
    }

    #[test]
    fn quick_answers_keep_visits_in_order_when_typing_is_coalesced() {
        use olo_armada_proto::presence::{Place, PlaceTab, PresenceSays, TypingInto};
        let (out, rx) = PresenceOut::heard();
        let (writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        reader.set_read_timeout(Some(Duration::from_secs(75))).unwrap();
        let here = Place { tree_id: Some("site".into()), agent: Some("ana".into()), tab: Some(PlaceTab::Agent), ..Default::default() };
        let showing = olo_armada_proto::quick::Showing { view_seq: 4, question_id: "one".into(), pty_id: "term".into() };
        for version in [0, 2] {
            out.visit(version, here.clone(), 1, Some(showing.clone()));
            assert!(matches!(rx.try_recv(), Ok(PresenceSays::Place { .. })));
        }
        out.visit(1, here.clone(), 1, Some(showing.clone()));
        out.say(Place { typing: Some(TypingInto::Bar), ..here.clone() });
        out.say(here.clone());
        out.visit(1, here.clone(), 2, None);
        out.visit(1, here, 3, Some(showing));
        drop(out);
        say_places(writer, &rx);
        let visits: Vec<_> = BufReader::new(reader)
            .lines()
            .map(|line| serde_json::from_str::<PresenceSays>(&line.unwrap()).unwrap())
            .filter_map(|line| match line {
                PresenceSays::Viewing { visit, showing, .. } => Some((visit, showing.is_some())),
                _ => None,
            })
            .collect();
        assert_eq!(visits, [(1, true), (2, false), (3, true)]);
    }

    /// The app speaks to each daemon in what it knows: to one with a presence channel,
    /// that channel, saying which of its own it replaces and then where it is; to an older
    /// one, its push stream (which reads "PRESENT" as no request at all: the app heard
    /// nothing from it again). Either way the host's pushes reach the app, and its end is
    /// told when the host closes it.
    #[test]
    fn the_app_hears_an_older_daemon_and_a_newer_one() {
        use olo_armada_proto::presence::{Place, PresenceSays, Presenting};
        let dir = crate::test_dir::TestDir::new("presence-test");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let user = UserIdentity { handle: "jo".into(), email: String::new(), display_name: "Jo".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: ANSWER_WAIT };
        for presence in [false, true] {
            let (tx, rx) = std::sync::mpsc::channel();
            let ended = tx.clone();
            // (`_stream`: an older daemon's, held till the end, as a window's hearing holds it.)
            let (out, _stream) = conn.listen(
                presence,
                Some(7),
                move |push| {
                    let _ = tx.send(Some(push));
                },
                move || {
                    let _ = ended.send(None);
                },
            );
            let (mut daemon, _) = listener.accept().unwrap();
            daemon.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut said = BufReader::new(daemon.try_clone().unwrap());
            let mut first = String::new();
            said.read_line(&mut first).unwrap();
            if presence {
                let header: Presenting = serde_json::from_str(first.strip_prefix("PRESENT ").expect("a presence channel")).unwrap();
                assert_eq!((header.user.map(|u| u.handle), header.replaces), (Some("jo".into()), Some(7)));
                let here = Place { tree_id: Some("site".into()), ..Default::default() };
                out.as_ref().expect("where the app is said").say(here.clone());
                let mut line = String::new();
                said.read_line(&mut line).unwrap();
                assert_eq!(serde_json::from_str::<PresenceSays>(&line).unwrap(), PresenceSays::Place { place: here });
            } else {
                assert_eq!(first, "SUBSCRIBE_PUSH\n", "an older daemon asked for what it hasn't");
                assert!(out.is_none());
            }
            let push = serde_json::to_string(&ServerPush::PresenceUpdated(Vec::new())).unwrap();
            daemon.write_all(format!("{push}\n").as_bytes()).unwrap();
            assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Some(ServerPush::PresenceUpdated(_)))), "a push lost");
            drop(said);
            daemon.shutdown(std::net::Shutdown::Both).unwrap();
            assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(None)), "its end untold");
        }
    }

    /// An older daemon's push stream, let go with the window's hearing (the window chose
    /// another host, or connected again), ends on the host, which reads its end: so does
    /// the app's thread reading it, from the same socket. (Read on for as long as the host
    /// sent, each push parsed and thrown away, by a window that had left that host.)
    #[test]
    fn a_push_stream_let_go_ends_on_the_host() {
        let dir = crate::test_dir::TestDir::new("push-let-go-test");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let user = UserIdentity { handle: "jo".into(), email: String::new(), display_name: "Jo".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: ANSWER_WAIT };
        let hearing = conn.hear_until(false, None, ANSWER_WAIT, &SignIn::default()).unwrap();
        let (daemon, _) = listener.accept().unwrap();
        daemon.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut said = BufReader::new(daemon);
        let mut first = String::new();
        said.read_line(&mut first).unwrap();
        assert_eq!(first, "SUBSCRIBE_PUSH\n");
        drop(hearing);
        let mut more = String::new();
        let read = said.read_line(&mut more).map_err(|e| e.kind());
        assert_eq!(read, Ok(0), "an older daemon's push stream let go wasn't ended: {more:?}");
    }

    /// Carrying a line to a host ([`by_sh`]) changes which shell reads it, and nothing else
    /// (ARMADA-HOST-9 S-3): what it is given arrives byte for byte; what it writes and its exit
    /// are its own (an older daemon is known by "exit 2 and nothing written"); the app's roads
    /// keep the account's PATH, where Set Up's alone put the system's folders first; the Token
    /// Pool's `sh -c '…'` lines give their `sh` the very words, and write the very same, as
    /// they do uncarried; and a line too long for a shell is refused by the road's name, its
    /// words (a person's name, on an older daemon's bridge's) never said. found-1's two ways
    /// through it hold carried: a bridge's hello, on its input, reaches the daemon unchanged
    /// (`nothing_of_the_person_is_on_a_command_line_the_app_starts_on_a_host`), and an older
    /// daemon's refusal of `bridge` is still exactly that, and nothing else is
    /// (`only_an_older_daemons_refusal_takes_the_flags`). `/bin/sh` stands in here for the
    /// account's shell (the machine test has fish and tcsh), its PATH the test's folder alone:
    /// a `sh` that says what it was given, the pool's program as a fake, and this computer's
    /// `cat` and `base64`, which change nothing.
    #[test]
    fn a_line_carried_to_a_host_is_the_lines_own() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_dir::TestDir::new("carried");
        let (bin, home) = (dir.join("bin"), dir.join("home"));
        let pool = home.join(".local/share/olo/pool");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&pool).unwrap();
        for program in ["cat", "base64"] {
            std::os::unix::fs::symlink(format!("/usr/bin/{program}"), bin.join(program)).unwrap();
        }
        let fake = |at: std::path::PathBuf, body: &str| {
            std::fs::write(&at, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        fake(bin.join("sh"), "for a in \"$@\"; do printf '<%s>\\n' \"$a\"; done\nexec /bin/sh \"$@\"");
        fake(pool.join("olo-pool-host"), "printf '[%s]' \"$@\"; echo; cat; echo");
        let path = bin.display().to_string();
        let run = |line: &str, input: &[u8]| -> (Option<i32>, Vec<u8>, Vec<u8>) {
            let mut child = Command::new("/bin/sh")
                .arg("-c")
                .arg(line)
                .env_clear()
                .env("PATH", &path)
                .env("HOME", &home)
                .env("XDG_RUNTIME_DIR", dir.join("run"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            let input = input.to_vec();
            // (A program that ends without reading what it is given, as an older daemon's
            // refusal does, closes its input: a write then is a broken pipe, and whether the
            // write or its end comes first is the scheduler's. What it read is judged by its
            // output and exit below, so a broken pipe is that and passes; any other error
            // fails.)
            let fed = std::thread::spawn(move || match stdin.write_all(&input) {
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
                fed => fed,
            });
            let out = child.wait_with_output().unwrap();
            fed.join().unwrap().unwrap();
            (out.status.code(), out.stdout, out.stderr)
        };
        let through = |line: &str, path: LinePath, input: &[u8]| run(&by_sh(line, path), input);

        let every_byte: Vec<u8> = (0..1000).flat_map(|_| 0..=255u8).collect();
        assert_eq!(through("cat", LinePath::Account, &every_byte), (Some(0), every_byte.clone(), Vec::new()), "what a carried line is given isn't what it reads");
        for line in ["printf 'out\\n'; printf 'err\\n' >&2; exit 3", "exit 2"] {
            assert_eq!(through(line, LinePath::Account, b""), run(line, b""), "carried, {line:?} writes or ends otherwise");
        }
        assert_eq!(through("exit 2", LinePath::Account, b""), (Some(2), Vec::new(), Vec::new()));
        let path_of = |path: LinePath| String::from_utf8(through("printf %s \"$PATH\"", path, b"").1).unwrap();
        assert_eq!(path_of(LinePath::Account), path, "an app's road changed the account's PATH");
        assert_eq!(path_of(LinePath::SystemFirst), format!("{SYSTEM_PATH}:{path}"), "Set Up's road doesn't put the system's folders first");

        #[derive(Clone, Default)]
        struct Given(Arc<std::sync::Mutex<Vec<String>>>);
        impl olo_pool_ui::remote::Reach for Given {
            async fn command(&self, command: &str, _input: Option<&[u8]>) -> Result<(bool, String), String> {
                self.0.lock().unwrap().push(command.to_owned());
                Ok((true, String::new()))
            }
            async fn follow(&self, command: &str, _chunk: &mut (dyn FnMut(&[u8]) -> bool + Send)) -> olo_pool_ui::remote::Followed {
                self.0.lock().unwrap().push(command.to_owned());
                olo_pool_ui::remote::Followed::NotBegun
            }
        }
        let given = Given::default();
        let _ = shell_runtime().block_on(olo_pool_ui::remote::probe(&given));
        let _ = shell_runtime().block_on(olo_pool_ui::remote::remove(&given));
        let lines = given.0.lock().unwrap().clone();
        assert!(lines.len() == 2 && lines.iter().all(|line| line.starts_with("sh -c '")), "the pool's lines: {lines:?}");
        for line in &lines {
            let plain = run(line, b"");
            assert!(String::from_utf8_lossy(&plain.1).starts_with("<-c>\n<"), "the pool's {line:?} reached no sh: {plain:?}");
            assert_eq!(through(line, LinePath::Account, b""), plain, "the pool's {line:?} reads otherwise carried");
        }

        // (found-1's bridge, on the account's own daemon of the test's: a hello arrives whole,
        // and it is started with the person's words on its input alone; a daemon older than
        // `bridge` is known by its refusal carried as plain, its own bridge's refusal not.)
        let person = UserIdentity {
            handle: "dana".into(),
            email: "dana@example.org".into(),
            display_name: "Dana Made-Up".into(),
            auth_level: AuthLevel::VerifiedKey { fingerprint: "SHA256:dmu0fp".into() },
        };
        let (bridge, hello) = bridge_start("rpc", &person, Some("SHA256:dmu0fp"), None, false);
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        let daemon = home.join(".local/bin/olo-armadad");
        fake(daemon.clone(), "printf '%s|' \"$@\" > \"$HOME/args\"; cat");
        assert_eq!(through(&bridge, LinePath::Account, &hello), (Some(0), hello.clone(), Vec::new()), "the hello isn't what the bridge reads");
        assert_eq!(std::fs::read_to_string(home.join("args")).unwrap(), "bridge|rpc|");
        let older = "error: unknown command `bridge` (run `oa --help`)\n";
        for (refusal, is_older) in [(older, true), ("olo-armadad bridge: its input ended before a hello line: nothing served\n", false)] {
            fake(daemon.clone(), &format!("printf '%s' '{refusal}' >&2; exit 2"));
            let (code, out, err) = through(&bridge, LinePath::Account, &hello);
            assert_eq!((code, out.as_slice(), err.as_slice()), (Some(2), &b""[..], refusal.as_bytes()), "carried, the refusal reads otherwise");
            assert_eq!(olo_armada_proto::bridge::refused_by_older(code.map(|c| c as u32), &String::from_utf8_lossy(&out), &String::from_utf8_lossy(&err)), is_older, "{refusal}");
            assert_eq!(run(&bridge, &hello), (code, out, err), "plain, the refusal reads otherwise");
        }

        let name = "Dana Made-Up";
        let long = format!("exec olo-armadad stdio-bridge --name '{name}' --pad '{}'", "x".repeat(LINE_MOST));
        let refused = carried("Asking the host's daemon", &long, LinePath::Account).unwrap_err();
        assert!(refused.starts_with("Asking the host's daemon: ") && refused.contains("so nothing was run") && !refused.contains(name), "{refused}");
        assert!(carried("Asking the host's daemon", &"x".repeat(LINE_MOST / 2), LinePath::Account).is_ok());
    }

    /// Adaptive SSH window ([`next_window`]): shrinks to `WINDOW_LEAST` on a slow link so a
    /// flood never buffers seconds of traffic behind interactive typing, settles near
    /// `rate * max(250 ms, 3 * rtt)` on mid-speed links, and ramps up to `WINDOW_MOST` on fast links.
    #[test]
    fn next_window_adapts_to_link_rate_and_round_trip() {
        let settled = |rate: f64, trip: Duration| {
            let mut window = WINDOW_FAR;
            for _ in 0..8 {
                window = next_window(window, rate, trip);
            }
            window
        };
        assert_eq!(settled(30_000.0, Duration::from_millis(100)), WINDOW_LEAST);
        assert_eq!(settled(300_000.0, Duration::from_millis(100)), 90_000);
        assert_eq!(settled(10_000_000.0, Duration::from_millis(100)), WINDOW_MOST);
        assert_eq!(settled(20_000.0, Duration::from_millis(600)), 36_000);
    }
}

/// In-process RPC test servers across all three transports (local Unix socket, in-process
/// `russh::server` SSH, and in-process `quinn` CNSA 2.0 QUIC) with deterministic count-based
/// pipelining, mid-stream break, and blackhole controls. Never uses `/usr/bin/sshd` or `~/.ssh`.
#[cfg(test)]
pub(crate) mod test_rpc {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::AtomicUsize;

    #[derive(Clone, Debug)]
    pub(crate) struct ReceivedReq {
        pub(crate) stream_no: usize,
        pub(crate) seq: u64,
        pub(crate) bytes: Vec<u8>,
    }

    #[derive(Default)]
    pub(crate) struct MockRpcController {
        pub(crate) streams_opened: AtomicUsize,
        stdout: std::sync::Mutex<Option<Vec<Vec<u8>>>>,
        pub(crate) requests: std::sync::Mutex<Vec<ReceivedReq>>,
        pub(crate) pty_written: std::sync::Mutex<Vec<u8>>,
        seen_seqs: std::sync::Mutex<HashSet<(String, u64)>>,
        hold_replies: AtomicBool,
        break_after_answers: AtomicUsize,
        blackhole_after_answers: AtomicUsize,
        changed_mu: std::sync::Mutex<()>,
        changed_cv: std::sync::Condvar,
        release_notify: tokio::sync::Notify,
    }

    impl MockRpcController {
        pub(crate) fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        pub(crate) fn set_hold_replies(&self, hold: bool) {
            self.hold_replies.store(hold, Ordering::SeqCst);
            if !hold {
                self.release_notify.notify_waiters();
                let _g = self.changed_mu.lock().unwrap_or_else(|e| e.into_inner());
                self.changed_cv.notify_all();
            }
        }

        pub(crate) fn set_break_after_answers(&self, k: usize) {
            self.break_after_answers.store(k, Ordering::SeqCst);
        }

        pub(crate) fn set_blackhole_after_answers(&self, k: usize) {
            self.blackhole_after_answers.store(k, Ordering::SeqCst);
        }

        pub(crate) fn record_envelope(&self, stream_no: usize, env: RpcEnvelope) -> RpcReply {
            if let Request::PtyInput { bytes, writer, seq, .. } = env.request {
                self.requests.lock().unwrap_or_else(|e| e.into_inner()).push(ReceivedReq { stream_no, seq, bytes: bytes.clone() });
                let key = (writer.unwrap_or_default(), seq);
                let first_time = seq == 0 || self.seen_seqs.lock().unwrap_or_else(|e| e.into_inner()).insert(key);
                if first_time {
                    self.pty_written.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&bytes);
                }
                let _g = self.changed_mu.lock().unwrap_or_else(|e| e.into_inner());
                self.changed_cv.notify_all();
            }
            RpcReply::ok(env.id, ResponseData::Ok)
        }

        pub(crate) fn wait_until(&self, what: &str, timeout: Duration, pred: impl Fn(&Self) -> bool) {
            let deadline = std::time::Instant::now() + timeout;
            let mut g = self.changed_mu.lock().unwrap_or_else(|e| e.into_inner());
            while !pred(self) {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!left.is_zero(), "timed out waiting for {what}; streams={}, reqs={:?}", self.streams_opened.load(Ordering::SeqCst), self.requests.lock().unwrap());
                g = self.changed_cv.wait_timeout(g, left.min(Duration::from_millis(50))).unwrap_or_else(|e| e.into_inner()).0;
            }
        }

        pub(crate) fn bytes_on_stream(&self, stream_no: usize) -> Vec<u8> {
            self.requests.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|r| r.stream_no == stream_no).flat_map(|r| r.bytes.iter().copied()).collect()
        }

        pub(crate) fn seqs_on_stream(&self, stream_no: usize) -> Vec<u64> {
            self.requests.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|r| r.stream_no == stream_no).map(|r| r.seq).collect()
        }

        pub(crate) fn pty_bytes(&self) -> Vec<u8> {
            self.pty_written.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        fn wait_released_blocking(&self) {
            let mut g = self.changed_mu.lock().unwrap_or_else(|e| e.into_inner());
            while self.hold_replies.load(Ordering::SeqCst) {
                g = self.changed_cv.wait_timeout(g, Duration::from_millis(20)).unwrap_or_else(|e| e.into_inner()).0;
            }
        }

        async fn wait_released_async(&self) {
            while self.hold_replies.load(Ordering::SeqCst) {
                let notified = self.release_notify.notified();
                if !self.hold_replies.load(Ordering::SeqCst) {
                    break;
                }
                let _ = tokio::time::timeout(Duration::from_millis(20), notified).await;
            }
        }
    }

    fn dana_user() -> UserIdentity {
        UserIdentity { handle: "dana".into(), email: "dana@example.org".into(), display_name: "Dana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } }
    }

    /// Starts an in-process local Unix socket mock RPC daemon driven by `ctrl`.
    pub(crate) fn local_conn(dir: &crate::test_dir::TestDir, ctrl: Arc<MockRpcController>) -> Arc<ArmadaConn> {
        let sock = dir.join("mock-rpc.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let ctrl_accept = ctrl.clone();
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                let Ok(stream) = incoming else { break };
                let stream_no = ctrl_accept.streams_opened.fetch_add(1, Ordering::SeqCst) + 1;
                let ctrl = ctrl_accept.clone();
                std::thread::spawn(move || {
                    let Ok(mut out) = stream.try_clone() else { return };
                    let Ok(shut) = stream.try_clone() else { return };
                    let (rep_tx, rep_rx) = std::sync::mpsc::channel::<RpcReply>();
                    let ctrl_rep = ctrl.clone();
                    std::thread::spawn(move || {
                        let mut sent = 0usize;
                        while let Ok(reply) = rep_rx.recv() {
                            ctrl_rep.wait_released_blocking();
                            let brk = ctrl_rep.break_after_answers.load(Ordering::SeqCst);
                            if stream_no == 1 && brk > 0 && sent >= brk {
                                let _ = shut.shutdown(std::net::Shutdown::Both);
                                break;
                            }
                            let bh = ctrl_rep.blackhole_after_answers.load(Ordering::SeqCst);
                            if stream_no == 1 && bh > 0 && sent >= bh {
                                // Drop reply without closing socket so the client's RTT overdue rule triggers.
                                continue;
                            }
                            let line = serde_json::to_string(&reply).unwrap();
                            if out.write_all(format!("{line}\n").as_bytes()).is_err() || out.flush().is_err() {
                                break;
                            }
                            sent += 1;
                        }
                    });
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Ok(env) = serde_json::from_str::<RpcEnvelope>(trimmed) {
                                    let reply = ctrl.record_envelope(stream_no, env);
                                    if rep_tx.send(reply).is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });
        Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user: dana_user(), next_id: Arc::new(AtomicU64::new(1)), wait: ANSWER_WAIT })
    }

    #[test]
    fn ssh_keeps_a_split_character_and_the_last_unterminated_line() {
        let ctrl = MockRpcController::new();
        let out = "  {\"name\":\"René\"}\r\n\nnext\nlast";
        let split = out.find('é').unwrap() + 1;
        *ctrl.stdout.lock().unwrap() = Some(vec![out.as_bytes()[..split].to_vec(), out.as_bytes()[split..].to_vec()]);
        let conn = ssh_conn(ctrl);
        let ArmadaConn::RemoteSshStdio { rt, ssh, .. } = &*conn else { unreachable!() };
        let mut lines = Vec::new();
        let got = rt.block_on(ssh_exec(ssh, "Reading the reply", "demo", LinePath::Account, None, SSH_ANSWER_WAIT, |line| lines.push(line.to_owned()))).unwrap();
        assert_eq!(got.stdout, out);
        assert_eq!(lines, ["{\"name\":\"René\"}", "next", "last"]);
    }

    /// Starts an in-process `russh::server` SSH mock bridge driven by `ctrl` and returns an
    /// authenticated `ArmadaConn::RemoteSshStdio`. Uses ephemeral in-memory keys (no `/usr/bin/sshd`, no `~/.ssh`).
    pub(crate) fn ssh_conn(ctrl: Arc<MockRpcController>) -> Arc<ArmadaConn> {
        use russh::server::Server as _;

        struct MockSshServer {
            ctrl: Arc<MockRpcController>,
        }
        struct MockSshChannel {
            stream_no: usize,
            got_hello: bool,
            buf: String,
            rep_tx: tokio::sync::mpsc::UnboundedSender<RpcReply>,
        }
        struct MockSshHandler {
            ctrl: Arc<MockRpcController>,
            channels: HashMap<russh::ChannelId, MockSshChannel>,
        }

        impl russh::server::Server for MockSshServer {
            type Handler = MockSshHandler;
            fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self::Handler {
                MockSshHandler { ctrl: self.ctrl.clone(), channels: HashMap::new() }
            }
        }

        impl russh::server::Handler for MockSshHandler {
            type Error = russh::Error;

            async fn auth_none(&mut self, _user: &str) -> Result<russh::server::Auth, Self::Error> {
                Ok(russh::server::Auth::Accept)
            }

            async fn channel_open_session(
                &mut self,
                _channel: russh::Channel<russh::server::Msg>,
                reply: russh::server::ChannelOpenHandle,
                _session: &mut russh::server::Session,
            ) -> Result<(), Self::Error> {
                reply.accept().await;
                Ok(())
            }

            async fn exec_request(&mut self, channel: russh::ChannelId, _data: &[u8], session: &mut russh::server::Session) -> Result<(), Self::Error> {
                session.channel_success(channel)?;
                let stream_no = self.ctrl.streams_opened.fetch_add(1, Ordering::SeqCst) + 1;
                let (rep_tx, mut rep_rx) = tokio::sync::mpsc::unbounded_channel::<RpcReply>();
                self.channels.insert(channel, MockSshChannel { stream_no, got_hello: false, buf: String::new(), rep_tx });
                let handle = session.handle();
                let ctrl = self.ctrl.clone();
                tokio::spawn(async move {
                    let stdout = ctrl.stdout.lock().unwrap().take();
                    if let Some(chunks) = stdout {
                        for piece in chunks {
                            handle.data(channel, piece).await.unwrap();
                        }
                        let _ = handle.eof(channel).await;
                        let _ = handle.close(channel).await;
                        return;
                    }
                    let mut sent = 0usize;
                    while let Some(reply) = rep_rx.recv().await {
                        ctrl.wait_released_async().await;
                        let brk = ctrl.break_after_answers.load(Ordering::SeqCst);
                        if stream_no == 1 && brk > 0 && sent >= brk {
                            let _ = handle.eof(channel).await;
                            let _ = handle.close(channel).await;
                            break;
                        }
                        let bh = ctrl.blackhole_after_answers.load(Ordering::SeqCst);
                        if stream_no == 1 && bh > 0 && sent >= bh {
                            continue;
                        }
                        let line = serde_json::to_string(&reply).unwrap();
                        if handle.data(channel, format!("{line}\n").into_bytes()).await.is_err() {
                            break;
                        }
                        sent += 1;
                    }
                });
                Ok(())
            }

            async fn data(&mut self, channel: russh::ChannelId, data: &[u8], _session: &mut russh::server::Session) -> Result<(), Self::Error> {
                let Some(ch) = self.channels.get_mut(&channel) else { return Ok(()) };
                ch.buf.push_str(&String::from_utf8_lossy(data));
                while let Some(end) = ch.buf.find('\n') {
                    let line: String = ch.buf.drain(..=end).collect();
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if !ch.got_hello {
                        ch.got_hello = true;
                        // Skip the `BridgeHello` first line sent by `bridge 'rpc'`.
                        if trimmed.starts_with(olo_armada_proto::bridge::BRIDGE_HELLO) {
                            continue;
                        }
                    }
                    if let Ok(env) = serde_json::from_str::<RpcEnvelope>(trimmed) {
                        let reply = self.ctrl.record_envelope(ch.stream_no, env);
                        let _ = ch.rep_tx.send(reply);
                    }
                }
                Ok(())
            }

            async fn channel_close(&mut self, channel: russh::ChannelId, _session: &mut russh::server::Session) -> Result<(), Self::Error> {
                self.channels.remove(&channel);
                Ok(())
            }
        }

        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().unwrap();
        let (ssh, rtt) = rt.block_on(async {
            let mut seed = [0u8; 32];
            seed[0] = 0x51;
            seed[1] = 0x46;
            let host_key = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed));
            let host_fp = host_key.public_key().fingerprint(HashAlg::Sha256).to_string();
            let mut srv_cfg = russh::server::Config::default();
            srv_cfg.keys.push(host_key);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let mut srv = MockSshServer { ctrl };
                let _ = srv.run_on_socket(Arc::new(srv_cfg), &listener).await;
            });

            let began = std::time::Instant::now();
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let rtt = began.elapsed();
            let _ = stream.set_nodelay(true);
            let client_cfg = russh::client::Config { nodelay: true, ..Default::default() };
            let handler = SshClientHandler {
                host: "127.0.0.1".into(),
                port: addr.port(),
                unverified: Arc::new(std::sync::Mutex::new(None)),
                round_trip: Some(rtt),
                came: (std::time::Instant::now(), 0),
                accept_fingerprint: Some(host_fp),
            };
            let mut handle = russh::client::connect_stream(Arc::new(client_cfg), stream, handler).await.unwrap();
            assert!(handle.authenticate_none("dana").await.unwrap().success());
            (Arc::new(handle), rtt)
        });
        Arc::new(ArmadaConn::RemoteSshStdio { rt: Arc::new(rt), ssh, user: dana_user(), key_fp: None, next_id: Arc::new(AtomicU64::new(1)), older: Arc::default(), rtt })
    }

    /// Starts an in-process CNSA 2.0 `quinn` QUIC server driven by `ctrl` (matching
    /// `apps/armadad/src/quic_server.rs` `AUTH {token} RPC\n` persistent-stream framing) and
    /// returns an authenticated `ArmadaConn::RemoteQuic`.
    pub(crate) fn quic_conn(ctrl: Arc<MockRpcController>) -> Arc<ArmadaConn> {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().unwrap();
        let (quic, ssh, token) = rt.block_on(async {
            // Dummy SSH handle for the `RemoteQuic.ssh` field (never dialed for RPCs).
            let mut seed = [0u8; 32];
            seed[0] = 0x52;
            seed[1] = 0x47;
            let host_key = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed));
            let host_fp = host_key.public_key().fingerprint(HashAlg::Sha256).to_string();
            let mut ssh_srv_cfg = russh::server::Config::default();
            ssh_srv_cfg.keys.push(host_key);
            struct DummySsh;
            impl russh::server::Server for DummySsh {
                type Handler = DummySsh;
                fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self::Handler {
                    DummySsh
                }
            }
            impl russh::server::Handler for DummySsh {
                type Error = russh::Error;
                async fn auth_none(&mut self, _user: &str) -> Result<russh::server::Auth, Self::Error> {
                    Ok(russh::server::Auth::Accept)
                }
            }
            use russh::server::Server as _;
            let ssh_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let ssh_addr = ssh_listener.local_addr().unwrap();
            tokio::spawn(async move {
                let mut srv = DummySsh;
                let _ = srv.run_on_socket(Arc::new(ssh_srv_cfg), &ssh_listener).await;
            });
            let tcp = tokio::net::TcpStream::connect(ssh_addr).await.unwrap();
            let ssh_handler = SshClientHandler {
                host: "127.0.0.1".into(),
                port: ssh_addr.port(),
                unverified: Arc::new(std::sync::Mutex::new(None)),
                round_trip: Some(Duration::from_millis(5)),
                came: (std::time::Instant::now(), 0),
                accept_fingerprint: Some(host_fp),
            };
            let mut ssh = russh::client::connect_stream(Arc::new(russh::client::Config::default()), tcp, ssh_handler).await.unwrap();
            assert!(ssh.authenticate_none("dana").await.unwrap().success());

            // In-process CNSA 2.0 QUIC server.
            let cert = olo_pqc::tls::generate_mldsa87_self_signed("olo-armadad").unwrap();
            let sha384 = cert.sha384_hex.clone();
            let mut srv_tls = rustls::ServerConfig::builder_with_provider(Arc::new(olo_pqc::tls::strict_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.cert.clone()], rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key.clone_key()))
                .unwrap();
            srv_tls.alpn_protocols = vec![QUIC_ALPN.to_vec()];
            let srv_crypto = quinn::crypto::rustls::QuicServerConfig::with_initial(Arc::new(srv_tls), olo_pqc::tls::quic_initial_suite()).unwrap();
            let srv_cfg = quinn::ServerConfig::with_crypto(Arc::new(srv_crypto));
            let srv_ep = quinn::Endpoint::server(srv_cfg, "127.0.0.1:0".parse().unwrap()).unwrap();
            let quic_addr = srv_ep.local_addr().unwrap();
            let token = "test-quic-token".to_owned();
            let expected_auth = format!("AUTH {token} RPC");

            tokio::spawn(async move {
                while let Some(incoming) = srv_ep.accept().await {
                    let ctrl = ctrl.clone();
                    let expected_auth = expected_auth.clone();
                    tokio::spawn(async move {
                        let Ok(conn) = incoming.await else { return };
                        while let Ok((mut send, recv)) = conn.accept_bi().await {
                            let ctrl = ctrl.clone();
                            let expected_auth = expected_auth.clone();
                            tokio::spawn(async move {
                                use tokio::io::AsyncBufReadExt as _;
                                let mut reader = tokio::io::BufReader::new(recv);
                                let mut first = String::new();
                                if reader.read_line(&mut first).await.unwrap_or(0) == 0 || first.trim() != expected_auth {
                                    let _ = send.finish();
                                    return;
                                }
                                let stream_no = ctrl.streams_opened.fetch_add(1, Ordering::SeqCst) + 1;
                                let (rep_tx, mut rep_rx) = tokio::sync::mpsc::unbounded_channel::<RpcReply>();
                                let ctrl_rep = ctrl.clone();
                                tokio::spawn(async move {
                                    let mut sent = 0usize;
                                    while let Some(reply) = rep_rx.recv().await {
                                        ctrl_rep.wait_released_async().await;
                                        let brk = ctrl_rep.break_after_answers.load(Ordering::SeqCst);
                                        if stream_no == 1 && brk > 0 && sent >= brk {
                                            let _ = send.finish();
                                            break;
                                        }
                                        let bh = ctrl_rep.blackhole_after_answers.load(Ordering::SeqCst);
                                        if stream_no == 1 && bh > 0 && sent >= bh {
                                            continue;
                                        }
                                        let line = serde_json::to_string(&reply).unwrap();
                                        if send.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                                            break;
                                        }
                                        sent += 1;
                                    }
                                });
                                let mut line = String::new();
                                loop {
                                    line.clear();
                                    match reader.read_line(&mut line).await {
                                        Ok(0) | Err(_) => break,
                                        Ok(_) => {
                                            let trimmed = line.trim();
                                            if trimmed.is_empty() {
                                                continue;
                                            }
                                            if let Ok(env) = serde_json::from_str::<RpcEnvelope>(trimmed) {
                                                let reply = ctrl.record_envelope(stream_no, env);
                                                if rep_tx.send(reply).is_err() {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                            });
                        }
                    });
                }
            });

            // Real client side using `Sha384PinVerifier` + `strict_provider` + `QUIC_ALPN`.
            let mut cli_tls = rustls::ClientConfig::builder_with_provider(Arc::new(olo_pqc::tls::strict_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(Sha384PinVerifier { expected_hex: sha384 }))
                .with_no_client_auth();
            cli_tls.alpn_protocols = vec![QUIC_ALPN.to_vec()];
            let cli_crypto = quinn::crypto::rustls::QuicClientConfig::with_initial(Arc::new(cli_tls), olo_pqc::tls::quic_initial_suite()).unwrap();
            let cli_cfg = quinn::ClientConfig::new(Arc::new(cli_crypto));
            let mut cli_ep = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
            cli_ep.set_default_client_config(cli_cfg);
            let quic = cli_ep.connect(quic_addr, "olo-armadad").unwrap().await.unwrap();
            (quic, Arc::new(ssh), token)
        });
        Arc::new(ArmadaConn::RemoteQuic { rt: Arc::new(rt), conn: quic, ssh, token, user: dana_user(), next_id: Arc::new(AtomicU64::new(1)), older: false })
    }
}
