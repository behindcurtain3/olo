//! The probe and the private run bridge use the same transports. A probe
//! never returns server text. Even a tool's name can echo a credential.
use super::{Secrets, Server, Status, Transport};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Child, Stdio},
    time::{Duration, Instant},
};

const MAX: usize = 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(8);
const VERSION: &str = "2025-03-26";

pub(super) struct Process(pub Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn pipe(cmd: &mut std::process::Command) -> io::Result<(Process, BufReader<UnixStream>)> {
    let (ours, theirs) = UnixStream::pair()?;
    let input = OwnedFd::from(theirs.try_clone()?);
    let output = OwnedFd::from(theirs);
    let child = cmd.stdin(input).stdout(output).stderr(Stdio::null()).spawn()?;
    Ok((Process(child), BufReader::new(ours)))
}

fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn remaining(end: Instant) -> io::Result<Duration> {
    end.checked_duration_since(Instant::now()).filter(|t| !t.is_zero()).ok_or(io::ErrorKind::TimedOut.into())
}

pub(super) fn line(from: &mut BufReader<UnixStream>, end: Instant) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        from.get_ref().set_read_timeout(Some(remaining(end)?))?;
        let chunk = from.fill_buf()?;
        if chunk.is_empty() {
            return Err(bad());
        }
        let stop = chunk.iter().position(|&c| c == b'\n');
        let n = stop.unwrap_or(chunk.len());
        if bytes.len() + n > MAX {
            return Err(bad());
        }
        bytes.extend_from_slice(&chunk[..n]);
        from.consume(n + usize::from(stop.is_some()));
        if stop.is_some() {
            return Ok(bytes);
        }
    }
}

struct Http {
    agent: ureq::Agent,
    session: Option<String>,
    protocol: Option<String>,
}

impl Http {
    fn new() -> Self {
        olo_pqc::tls::install_default();
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        let agent = ureq::Agent::config_builder().tls_config(tls).proxy(None).max_redirects(0).http_status_as_error(false).build().into();
        Self { agent, session: None, protocol: None }
    }

    fn post(&mut self, url: &str, secrets: &Secrets, data: &[u8], end: Instant) -> io::Result<Option<Value>> {
        let mut post = self.agent.post(url).header("Content-Type", "application/json").header("Accept", "application/json, text/event-stream");
        for (name, value) in secrets {
            post = post.header(name.as_str(), value.as_str());
        }
        if let Some(id) = &self.session {
            post = post.header("Mcp-Session-Id", id.as_str());
        }
        if let Some(v) = &self.protocol {
            post = post.header("MCP-Protocol-Version", v.as_str());
        }
        let mut response =
            post.config().timeout_global(Some(remaining(end)?)).build().send(data).map_err(|e| if matches!(e, ureq::Error::Timeout(_)) { io::ErrorKind::TimedOut.into() } else { bad() })?;
        if !response.status().is_success() {
            return Err(bad());
        }
        if let Some(id) = response.headers().get("Mcp-Session-Id") {
            self.session = Some(id.to_str().map_err(|_| bad())?.to_owned());
        }
        if matches!(response.status().as_u16(), 202 | 204) {
            return Ok(None);
        }
        let stream = response.headers().get("Content-Type").and_then(|h| h.to_str().ok()).is_some_and(|s| s.starts_with("text/event-stream"));
        let body = response.body_mut().as_reader().take(MAX as u64 + 1);
        let result: Value = if stream {
            let mut answer = None;
            for line in BufReader::new(body).lines() {
                if let Some(data) = line?.strip_prefix("data:") {
                    let value: Value = serde_json::from_str(data).map_err(|_| bad())?;
                    if value.get("id").is_some() {
                        answer = Some(value);
                        break;
                    }
                }
            }
            answer.ok_or_else(bad)?
        } else {
            serde_json::from_reader(body).map_err(|_| bad())?
        };
        if let Some(version) = result["result"]["protocolVersion"].as_str() {
            self.protocol = Some(version.to_owned());
        }
        Ok(Some(result))
    }
}

enum Channel<'a> {
    Pipe(Process, BufReader<UnixStream>),
    Http(Http, &'a str),
}

impl<'a> Channel<'a> {
    fn open(row: &'a Server, values: &Secrets, cwd: &Path) -> io::Result<Self> {
        match &row.transport {
            Transport::Http { url, .. } => Ok(Self::Http(Http::new(), url)),
            Transport::Stdio { command, args, .. } => {
                let mut cmd = olo_armada_proto::fds::command(command);
                cmd.env_clear().env("PATH", "/usr/local/bin:/usr/bin:/bin").current_dir(cwd).args(args);
                for (key, value) in values {
                    cmd.env(key, value.as_str());
                }
                let (child, sock) = pipe(&mut cmd)?;
                Ok(Self::Pipe(child, sock))
            }
        }
    }

    fn send(&mut self, request: &Value, values: &Secrets, end: Instant) -> io::Result<Option<Value>> {
        let mut data = serde_json::to_vec(request).map_err(|_| bad())?;
        match self {
            Self::Http(client, url) => client.post(url, values, &data, end),
            Self::Pipe(_child, socket) => {
                data.push(b'\n');
                socket.get_ref().set_write_timeout(Some(remaining(end)?))?;
                socket.get_ref().write_all(&data)?;
                if request.get("id").is_none() {
                    return Ok(None);
                }
                for _ in 0..32 {
                    let value: Value = serde_json::from_slice(&line(socket, end)?).map_err(|_| bad())?;
                    if value.get("id").is_some() {
                        return Ok(Some(value));
                    }
                }
                Err(bad())
            }
        }
    }
}

fn probe(row: &Server, values: &Secrets, cwd: &Path, end: Instant) -> io::Result<usize> {
    remaining(end)?;
    let mut channel = Channel::open(row, values, cwd)?;
    let mut call = |id: u8, method: &str, params: Value| -> io::Result<Value> {
        let mut req = json!({"jsonrpc":"2.0","method":method,"params":params});
        if id != 0 {
            req["id"] = json!(id);
        }
        let reply = channel.send(&req, values, end)?;
        if id == 0 {
            return Ok(Value::Null);
        }
        let mut reply = reply.ok_or_else(bad)?;
        if reply["jsonrpc"] != "2.0" || reply["id"] != id || !reply["result"].is_object() || reply.get("error").is_some() {
            return Err(bad());
        }
        Ok(reply["result"].take())
    };
    let hello = call(1, "initialize", json!({"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"Olo Agent Armada","version":env!("CARGO_PKG_VERSION")}}))?;
    if !hello["protocolVersion"].is_string() || !hello["capabilities"].is_object() {
        return Err(bad());
    }
    call(0, "notifications/initialized", json!({}))?;
    let reply = call(2, "tools/list", json!({}))?;
    let tools = reply["tools"].as_array().ok_or_else(bad)?;
    if tools.iter().any(|t| !t["name"].is_string()) {
        return Err(bad());
    }
    Ok(tools.len())
}

pub(super) fn test(row: &Server, values: &Secrets, cwd: &Path) -> Status {
    test_until(row, values, cwd, Instant::now() + LIMIT)
}

fn test_until(row: &Server, values: &Secrets, cwd: &Path, end: Instant) -> Status {
    match probe(row, values, cwd, end) {
        Ok(tools) => Status::Ready { tools },
        Err(e) if Instant::now() >= end || matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => Status::TimedOut,
        Err(_) => Status::Failed,
    }
}

pub(super) fn relay(row: &Server, bindings: impl Fn() -> super::Result<Secrets>, cwd: &Path, mut input: BufReader<UnixStream>, mut output: UnixStream) -> io::Result<()> {
    // A stdio child gets its environment once. An HTTP session keeps its
    // protocol and session ID, but each POST needs a current share.
    let read = || bindings().map_err(|_| io::ErrorKind::PermissionDenied);
    let initial = if matches!(row.transport, Transport::Stdio { .. }) { read()? } else { Secrets::new() };
    let mut channel = Channel::open(row, &initial, cwd)?;
    output.set_write_timeout(Some(LIMIT))?;
    while let Some(data) = crate::endpoints::read_line_bounded(&mut input, MAX) {
        let request: Value = serde_json::from_slice(&data).map_err(|_| bad())?;
        let fresh;
        let values = match &channel {
            Channel::Http(..) => {
                fresh = read()?;
                &fresh
            }
            Channel::Pipe(..) => &initial,
        };
        if let Some(result) = channel.send(&request, values, Instant::now() + Duration::from_secs(120))? {
            let line = serde_json::to_string(&result).map_err(|_| bad())?;
            if values.values().any(|v| {
                let escaped = serde_json::to_string(v.as_str()).unwrap();
                line.contains(&escaped[1..escaped.len() - 1])
            }) {
                return Err(bad());
            }
            writeln!(output, "{line}")?;
        }
    }
    Ok(())
}

#[test]
fn managed_integration_expired_connection_test_never_starts_the_program() {
    let dir = crate::engine::tests::short_test_dir("probe");
    let row = Server {
        id: "demo".into(),
        name: "demo".into(),
        revision: "first".into(),
        scope: olo_armada_proto::integrations::Scope::Project,
        projects: vec!["demo".into()],
        transport: Transport::Stdio { command: "/bin/sh".into(), args: vec!["-c".into(), "echo ran > marker".into()], env_bindings: Default::default() },
        harnesses: vec![olo_armada_proto::CliKind::Codex],
        status: Status::Untested,
        tested_at: None,
        tested_project: None,
    };
    assert!(matches!(test_until(&row, &Secrets::new(), &dir, Instant::now()), Status::TimedOut));
    assert!(!dir.join("marker").exists());
}
