//! One private run. The daemon names a generation and waits for writers.
//! Only the pool reads or writes the sign-in files.
use super::{CliKind, PoolAt, WITHIN};
use crate::{conversations::Store, skills};
use olo_armada_pty::{Inherit, PtySpawnConfig, pty::{PROVIDER_KEYS, TOKEN_POOL_ENV_VARS}};
use serde_json::json;
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::{fd::{AsRawFd, FromRawFd, OwnedFd}, unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream}},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};
use zeroize::Zeroizing;

#[path = "managed_status.rs"]
pub(crate) mod settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Waiting,
    Busy,
    Retry,
    Incomplete,
    Conflict,
    Repair(olo_armada_proto::CheckRepair),
    Reconciled,
    Released,
    SettingsChanged,
    Override,
    Uncertain,
    Saved,
    Cancelled,
}

use State::{Busy, Conflict, Incomplete, Override, Retry, Saved, Uncertain, Waiting};
type Result<T> = std::result::Result<T, State>;

#[derive(Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Version {
    pub id: String,
    pub sign_in: u64,
    pub revision: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Roster {
    managed: String,
    pub generation: u64,
    pub active: Option<String>,
    pub accounts: Vec<Version>,
}

impl Roster {
    pub(crate) fn active(&self) -> Result<&Version> {
        self.accounts.iter().find(|a| Some(&a.id) == self.active.as_ref()).ok_or(Incomplete)
    }
}

impl PoolAt {
    // Always ask the host that grants the writer. A desktop fallback
    // cannot vouch for the generation a worker is about to use.
    pub(crate) fn roster(&self, cli: CliKind) -> Result<Roster> {
        if !super::PROGRAMS.contains(&cli) {
            return Err(Override);
        }
        let request = json!({"do":"native_roster","provider":cli.as_str()});
        let answer = Self::Named(self.host().ok_or(Retry)?).reply(&request).map_err(|_| Retry)?;
        if answer["managed"] != "ok" {
            return Err(refusal(&answer));
        }
        let roster: Roster = serde_json::from_value(answer).map_err(|_| Conflict)?;
        let mut ids = std::collections::HashSet::new();
        for a in &roster.accounts {
            if !valid_id(&a.id) || !(1..=a.revision).contains(&a.sign_in) || !ids.insert(&a.id) {
                return Err(Conflict);
            }
        }
        if roster.managed != "ok" || roster.generation == 0 || roster.active.as_ref().map_or(!ids.is_empty(), |active| !ids.contains(active)) {
            return Err(Conflict);
        }
        Ok(roster)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Directory {
    managed: String,
    revision: u32,
    provider: String,
    pub generation: u64,
    pub active: Option<String>,
    pub accounts: Vec<Entry>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub id: String,
    pub sign_in: u64,
    pub revision: u64,
    pub label: Option<String>,
    pub disabled: bool,
}

impl Entry {
    pub fn version(&self) -> Version {
        Version { id: self.id.clone(), sign_in: self.sign_in, revision: self.revision }
    }
}

impl Directory {
    pub fn eligible(&self) -> Roster {
        Roster {
            managed: self.managed.clone(),
            generation: self.generation,
            active: self.active.clone(),
            accounts: self.accounts.iter().filter(|entry| !entry.disabled).map(Entry::version).collect(),
        }
    }
}

impl PoolAt {
    // A legacy roster cannot tell us which standby accounts the operator
    // disabled on this host. Never use it as a fallback for selection.
    pub(crate) fn directory(&self, cli: CliKind) -> Result<Directory> {
        if !super::PROGRAMS.contains(&cli) {
            return Err(Override);
        }
        let request = json!({"do":"native_directory","provider":cli.as_str(),"revision":olo_armada_proto::ACCOUNT_POOL_REVISION});
        let answer = Self::Named(self.host().ok_or(Retry)?).reply(&request).map_err(|_| Retry)?;
        if answer["managed"] != "ok" {
            return Err(refusal(&answer));
        }
        let directory: Directory = serde_json::from_value(answer).map_err(|_| Conflict)?;
        if directory.revision != olo_armada_proto::ACCOUNT_POOL_REVISION || directory.provider != cli.as_str() || directory.generation == 0
            || directory.active.as_ref().map_or(!directory.accounts.is_empty(), |id| {
                !directory.accounts.iter().any(|a| &a.id == id && !a.disabled)
            })
        {
            return Err(Conflict);
        }
        let mut ids = std::collections::HashSet::new();
        for a in &directory.accounts {
            if !valid_id(&a.id) || !(1..=a.revision).contains(&a.sign_in) || !ids.insert(&a.id)
                || a.label.as_ref().is_some_and(|s| s.len() > 254 || !s.contains('@')
                    || s.chars().any(|c| c.is_control() || c.is_whitespace()))
            {
                return Err(Conflict);
            }
        }
        Ok(directory)
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The only inputs to the host request. Neither side accepts a path.
pub(crate) struct Selection<'a> {
    pub cli: CliKind,
    pub generation: u64,
    pub id: &'a str,
    pub operation: &'a str,
}

impl Selection<'_> {
    pub(crate) fn root(&self, pool: &PoolAt, home: &Path) -> Result<PathBuf> {
        if !super::PROGRAMS.contains(&self.cli) || self.generation == 0 || !valid_id(self.id) || !valid_id(self.operation) {
            return Err(Conflict);
        }
        Ok(pool.folder(home).ok_or(Retry)?.join("managed").join(self.cli.as_str()).join(format!("{}-{}", self.generation, self.id)))
    }

    pub(crate) fn open(
        &self, pool: &PoolAt, home: &Path, stop: &Cancel, candidates: &impl Fn() -> Result<Vec<i32>>, report: &impl Fn(State),
    ) -> Result<UnixStream> {
        let result = self.acquire(pool, home, stop, candidates, false);
        match result {
            Ok(_) => report(State::Reconciled),
            Err(why @ State::Repair(_)) => report(why),
            _ => {}
        }
        result.map(|lease| lease.stream)
    }

    // A lost final reply leaves the pool as the only authority on
    // whether this generation still has a writer to finish.
    pub(crate) fn finish_pending(&self, pool: &PoolAt, home: &Path) -> Result<()> {
        let stop = Cancel::new().map_err(|_| Retry)?;
        let candidates = || {
            #[cfg(test)]
            { Ok(Vec::new()) }
            #[cfg(not(test))]
            {
                let stream = UnixStream::connect(pool.host().ok_or(Retry)?).map_err(|_| Retry)?;
                let (host, _) = crate::endpoints::peer_cred(&stream).ok_or(Uncertain)?;
                let mut pids = processes(&[])?;
                pids.retain(|&pid| pid != host as i32);
                Ok(pids)
            }
        };
        let lease = self.acquire(pool, home, &stop, &candidates, false)?;
        wait_for_writers(&lease.root, self.cli, &stop, &candidates, &|_| {})?;
        lease.finish()?;
        let roster = pool.roster(self.cli)?;
        if roster.generation != self.generation || roster.active()?.id != self.id { return Err(Conflict) }
        Ok(())
    }

    fn acquire(&self, pool: &PoolAt, home: &Path, stop: &Cancel, candidates: &impl Fn() -> Result<Vec<i32>>, check: bool) -> Result<CheckLease> {
        let ordinary = self.root(pool, home)?;
        let check_dir = |id: &str| ordinary.with_file_name(format!(".check-{}-{id}", self.generation));
        let wait = |path: &Path| {
            if path.try_exists().map_err(|_| Uncertain)? {
                wait_for_writers(path, self.cli, stop, candidates, &|_| {})?;
            }
            stop.wait(None)
        };
        for attempt in 0..2 {
            let root = check_dir(self.id);
            if check {
                wait(&ordinary)?;
                wait(&root)?;
            }
            stop.wait(None)?;
            let stream = self.connect(pool, if check { "check" } else { "manage" })?;
            let reply = read_reply(&stream)?;
            let mut lease = CheckLease { stream, root, generation: self.generation, account: self.id.to_owned() };
            match reply["managed"].as_str() {
                Some("ok") => return Ok(lease),
                Some("recover") if check => {}
                Some("conflict") if reply["recover"] == true && reply["generation"] == self.generation => {
                    // A standby's unfinished check can block the active account.
                    // It gets F only, after both of its folders are idle.
                    let id = reply["id"].as_str().filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or(Conflict)?;
                    lease.account = id.to_owned();
                    wait(&ordinary.with_file_name(format!("{}-{id}", self.generation)))?;
                    wait(&check_dir(id))?;
                }
                _ => return Err(refusal(&reply)),
            }
            if attempt != 0 { return Err(Conflict) }
            lease.finish()?;
        }
        Err(Conflict)
    }

    fn connect(&self, pool: &PoolAt, action: &str) -> Result<UnixStream> {
        let request = json!({"do":action,"run":{
            "provider":self.cli.as_str(), "generation":self.generation, "id":self.id, "operation":self.operation
        }});
        let mut socket = UnixStream::connect(pool.host().ok_or(Retry)?).map_err(|_| Retry)?;
        socket.set_read_timeout(Some(WITHIN)).map_err(|_| Retry)?;
        socket.set_write_timeout(Some(WITHIN)).map_err(|_| Retry)?;
        writeln!(socket, "{request}").map_err(|_| Retry)?;
        Ok(socket)
    }
}

/// The run queue and the sign-in deadline can wake a worker that is
/// waiting for a personal process. Nothing is ever sent to that process.
#[derive(Clone)]
pub(crate) struct Cancel(Arc<(UnixStream, UnixStream)>);

impl Cancel {
    pub(crate) fn new() -> io::Result<Self> {
        UnixStream::pair().map(|pair| Self(Arc::new(pair)))
    }

    pub(crate) fn event(&self) -> &UnixStream {
        &self.0.1
    }

    pub(crate) fn cancel(&self) {
        let _ = self.0.0.shutdown(std::net::Shutdown::Write);
    }

    pub(crate) fn wait(&self, writer: Option<&OwnedFd>) -> Result<()> {
        let event = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut events = [event(self.0.1.as_raw_fd()), event(writer.map_or(-1, AsRawFd::as_raw_fd))];
        loop {
            // SAFETY: both descriptors live through poll. A negative fd is ignored.
            let n = unsafe { libc::poll(events.as_mut_ptr(), 2, if writer.is_some() { -1 } else { 0 }) };
            if n < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(Uncertain);
            }
            if events[0].revents != 0 {
                return Err(State::Cancelled);
            }
            return if n == 0 || events[1].revents & (libc::POLLIN | libc::POLLHUP) != 0 { Ok(()) } else { Err(Uncertain) };
        }
    }
}

fn read_reply(socket: &UnixStream) -> Result<serde_json::Value> {
    let mut bytes = Vec::new();
    BufReader::new(socket.take(256)).read_until(b'\n', &mut bytes).map_err(|_| Retry)?;
    if bytes.last() != Some(&b'\n') {
        return Err(Retry);
    }
    serde_json::from_slice(&bytes).map_err(|_| Retry)
}

fn refusal(reply: &serde_json::Value) -> State {
    match reply["managed"].as_str() {
        Some("incomplete") => Incomplete,
        Some("conflict" | "recover") => Conflict,
        Some("busy") => Busy,
        _ => Retry,
    }
}

fn response(socket: &UnixStream) -> Result<()> {
    let reply = read_reply(socket)?;
    if reply["managed"] == "ok" { Ok(()) } else { Err(refusal(&reply)) }
}

pub(crate) struct CheckLease {
    stream: UnixStream,
    generation: u64,
    account: String,
    pub root: PathBuf,
}

impl CheckLease {
    pub fn open(selection: &Selection<'_>, pool: &PoolAt, home: &Path, stop: &Cancel, candidates: &impl Fn() -> Result<Vec<i32>>) -> Result<Self> {
        selection.acquire(pool, home, stop, candidates, true)
    }

    fn send(&mut self, command: u8) -> Result<()> {
        for attempt in 0..2 {
            self.stream.write_all(&[command]).map_err(|_| Retry)?;
            let reply = read_reply(&self.stream)?;
            if reply["managed"] == "ok" { return Ok(()) }
            if reply["managed"] == "conflict" && command == b'F'
                && reply["generation"] == self.generation && reply["id"] == self.account
                && let Ok(file) = serde_json::from_value(reply["repair"].clone())
            {
                let account = u64::from_str_radix(&self.account, 16).map_err(|_| Conflict)?;
                return Err(State::Repair(olo_armada_proto::CheckRepair { account, file }));
            }
            let reason = refusal(&reply);
            if reason != Busy || attempt != 0 { return Err(reason) }
        }
        Err(Busy)
    }

    pub fn save(&mut self) -> Result<()> {
        self.send(b'S')
    }

    pub fn finish(mut self) -> Result<()> {
        self.send(b'F')
    }
}

// A personal terminal can use the managed root without holding a file
// open between rotations. Pin the process before checking its environment.
// Never signal it. The worker wakes on exit and checks the whole set again.
pub(crate) fn process(pid: i32) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_open takes a process number and flags, returning a new descriptor.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful syscall returned a descriptor owned by us.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

fn using(pid: i32, root: &Path, key: &str) -> io::Result<Option<OwnedFd>> {
    let dir = PathBuf::from(format!("/proc/{pid}"));
    // SAFETY: geteuid has no preconditions.
    if fs::metadata(&dir)?.uid() != unsafe { libc::geteuid() } {
        return Ok(None);
    }
    let fd = process(pid)?;
    // Reserve the whole bounded read so reallocating cannot leave a
    // previous allocation with environment bytes in it.
    const CAP: usize = 2 << 20;
    let mut bytes = Zeroizing::new(Vec::with_capacity(CAP + 1));
    fs::File::open(dir.join("environ"))?.take(CAP as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > CAP {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let prefix = format!("{key}=");
    for field in bytes.split(|&b| b == 0) {
        if let Some(value) = field.strip_prefix(prefix.as_bytes()) {
            let path = Path::new(std::ffi::OsStr::from_bytes(value));
            if !path.as_os_str().is_empty() && crate::same_place(&dir.join("cwd").join(path), root) {
                return Ok(Some(fd));
            }
        }
    }
    drop(bytes);
    for entry in fs::read_dir(dir.join("fd"))? {
        match fs::read_link(entry?.path()) {
            // A pool worker pins the directory itself. Only a file
            // below it can be a pending credential write.
            Ok(target) if target.starts_with(root) && target != root && !target.is_dir() => return Ok(Some(fd)),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(None)
}

fn variable(cli: CliKind) -> &'static str {
    match cli {
        CliKind::Codex => "CODEX_HOME",
        CliKind::Claude => "CLAUDE_CONFIG_DIR",
        _ => "HOME",
    }
}

pub(crate) fn wait_for_writers(root: &Path, cli: CliKind, stop: &Cancel, candidates: &impl Fn() -> Result<Vec<i32>>, report: &impl Fn(State)) -> Result<()> {
    'scan: loop {
        stop.wait(None)?;
        for pid in candidates()? {
            stop.wait(None)?;
            if pid == std::process::id() as i32 {
                continue;
            }
            let fd = match using(pid, root, variable(cli)) {
                Ok(None) => continue,
                Ok(Some(fd)) => fd,
                Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) => continue,
                Err(_) => return Err(Uncertain),
            };
            report(Waiting);
            stop.wait(Some(&fd))?;
            continue 'scan;
        }
        return Ok(());
    }
}

fn override_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    TOKEN_POOL_ENV_VARS.contains(&key.as_str()) || PROVIDER_KEYS.contains(&key.as_str())
        || matches!(key.as_str(), "CODEX_HOME" | "CLAUDE_CONFIG_DIR" | "ANTHROPIC_AUTH_TOKEN" | "CLAUDE_CODE_OAUTH_TOKEN"
            | "SSL_CERT_FILE" | "SSL_CERT_DIR" | "REQUESTS_CA_BUNDLE" | "CURL_CA_BUNDLE" | "GOOGLE_APPLICATION_CREDENTIALS"
            | "CODEX_ACCESS_TOKEN" | "CODEX_API_KEY" | "OPENAI_ORG_ID" | "OPENAI_PROJECT_ID" | "DBUS_SESSION_BUS_ADDRESS")
        || key.starts_with("CLAUDE_CODE_USE_") || key.starts_with("OLO_POOL_")
}

pub(crate) fn check_settings(cli: CliKind, args: &[String], workspace: Option<&Path>) -> Result<()> {
    settings::check(cli, args, workspace)
}

fn check_flags(cli: CliKind, args: &[String], mut resume: Option<&str>) -> Result<()> {
    let mut args = args.iter().skip(1);
    while let Some(arg) = args.next() {
        let flag = arg.split('=').next().unwrap();
        if arg == if cli == CliKind::Codex { "resume" } else { "--resume" } {
            let expected = resume.take().ok_or(Override)?;
            if expected.is_empty() || args.next().map(String::as_str) != Some(expected) {
                return Err(Override);
            }
            continue;
        }
        if (cli != CliKind::Codex && flag == "-c") || (flag.starts_with("-p") && !flag.starts_with("--"))
            || matches!(flag, "resume" | "fork" | "-r" | "--fork-session" | "--resume" | "--continue" | "--remote" | "--remote-auth-token-env" | "--cloud" | "--oss"
            | "--local-provider" | "--profile" | "-p" | "--api-key" | "--auth" | "--config-dir") {
            return Err(Override);
        }
        let config = if arg == "-c" || arg == "--config" {
            Some(args.next().ok_or(Override)?.as_str())
        } else {
            arg.strip_prefix("--config=").or_else(|| arg.strip_prefix("-c").map(|s| s.trim_start_matches('=')))
        };
        if let Some(pair) = config {
            let key = pair.split('=').next().unwrap().trim().trim_matches(['"', '\'']);
            if matches!(key.split('.').next().unwrap(), "cli_auth_credentials_store" | "model_provider" | "model_providers"
                | "forced_chatgpt_workspace_id" | "forced_login_method" | "chatgpt_base_url" | "openai_base_url" | "profile") {
                return Err(Override);
            }
        }
    }
    if resume.is_some() { Err(Override) } else { Ok(()) }
}

pub(crate) fn bind(cli: CliKind, root: &Path, cfg: &mut PtySpawnConfig, personal_home: &Path, bucket: Option<&str>, resume: Option<&str>) -> Result<()> {
    if cfg.env.keys().any(|k| override_key(k)) || cfg.personal || cfg.inherit == Inherit::Whole
        || cfg.env.get("HOME").is_none_or(|home| Path::new(home) != personal_home)
    {
        return Err(Override);
    }
    check_flags(cli, &cfg.argv, resume)?;
    if cli == CliKind::Codex {
        let at = cfg.argv.iter().position(|arg| arg == "--").unwrap_or(cfg.argv.len());
        if !cfg.argv[..at].iter().any(|arg| arg == "--no-daemon") {
            return Err(Override);
        }
        cfg.argv.splice(at..at, ["-c".into(), r#"cli_auth_credentials_store="file""#.into()]);
    }
    cfg.allow_token_pool = false;
    let mut env = cfg.environment();
    env.retain(|k, _| !override_key(k));
    env.insert(variable(cli).into(), root.to_str().ok_or(Override)?.to_owned());
    const BUCKET: &str = "OLO_ARMADA_QUOTA_BUCKET";
    env.remove(BUCKET);
    if cli == CliKind::Antigravity {
        if let Some(name) = bucket.filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)) {
            env.insert(BUCKET.into(), name.into());
        }
        for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
            env.remove(key);
        }
        // An empty address lets the client look for a real keyring.
        env.insert("DBUS_SESSION_BUS_ADDRESS".into(), "unix:path=/dev/null".into());
    }
    cfg.inherit = Inherit::Nothing;
    cfg.env = env;
    Ok(())
}

pub(crate) fn skill_folder(cli: CliKind, root: &Path) -> PathBuf {
    if cli == CliKind::Antigravity { root.join(".agents/skills") } else { root.join("skills") }
}

fn configure(cli: CliKind, root: &Path, cfg: &mut PtySpawnConfig, store: &mut Store, carried: &[skills::Skill], bucket: Option<&str>) -> Result<()> {
    bind(cli, root, cfg, &store.home, bucket, None)?;
    if !super::PROGRAMS.contains(&cli) {
        return Err(Override);
    }
    let folder = skill_folder(cli, root);
    let parents = [folder.parent().ok_or(Override)?.to_owned(), folder.clone()];
    for path in parents.into_iter().chain(carried.iter().map(|skill| folder.join(skill.name))) {
        match fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Override),
        }
    }
    skills::install(&folder, carried).map_err(|_| Retry)?;
    store.managed(cli, root);
    Ok(())
}

// A parked writer keeps the original socket and its file watch until
// exec. If exec fails, dropping the copy wakes the original writer.
pub(crate) struct Parked {
    stream: UnixStream,
    _resume: mpsc::Sender<()>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriterFile {
    fd: i32,
    device: u64,
    inode: u64,
    host: u32,
    uid: u32,
}

fn file_id(stream: &UnixStream) -> Result<(u64, u64)> {
    let fd = OwnedFd::from(stream.try_clone().map_err(|_| Uncertain)?);
    let meta = fs::File::from(fd).metadata().map_err(|_| Uncertain)?;
    Ok((meta.dev(), meta.ino()))
}

impl Parked {
    pub(crate) fn lend(&self) -> Result<WriterFile> {
        let (device, inode) = file_id(&self.stream)?;
        let (host, uid) = crate::endpoints::peer_cred(&self.stream).ok_or(Uncertain)?;
        let fd = self.stream.as_raw_fd();
        Ok(WriterFile { fd, device, inode, host, uid })
    }

    // A parked stream is a private duplicate. Drop it if exec fails.
    pub(crate) fn inherit(&self) -> io::Result<()> {
        let fd = self.stream.as_raw_fd();
        // SAFETY: the parked writer owns this descriptor until exec.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl WriterFile {
    // Check a duplicate first. A damaged handoff must never take or
    // close an unrelated descriptor in the new process.
    // SAFETY: the authenticated update must own the original descriptor,
    // which this method consumes on success.
    unsafe fn take(self, host: &UnixStream) -> Result<UnixStream> {
        if self.fd < 3 || crate::endpoints::peer_cred(host) != Some((self.host, self.uid)) {
            return Err(Uncertain);
        }
        // SAFETY: the kernel rejects a missing fd. Success creates one owned copy.
        let copy = unsafe { libc::fcntl(self.fd, libc::F_DUPFD_CLOEXEC, 3) };
        if copy < 0 {
            return Err(Uncertain);
        }
        // SAFETY: copy is the new descriptor above, owned only here.
        let check = unsafe { UnixStream::from_raw_fd(copy) };
        if file_id(&check)? != (self.device, self.inode)
            || crate::endpoints::peer_cred(&check) != Some((self.host, self.uid))
            || check.peer_addr().ok().and_then(|a| a.as_pathname().map(Path::to_owned))
                != host.peer_addr().ok().and_then(|a| a.as_pathname().map(Path::to_owned))
        {
            return Err(Uncertain);
        }
        // SAFETY: the original and copy name the same inherited socket.
        // The daemon consumes its handoff once, before serving requests.
        unsafe { libc::close(self.fd) };
        Ok(check)
    }
}

impl Session {
    /// # Safety
    /// The caller owns the writer descriptor named in the authenticated plan.
    pub(crate) unsafe fn adopt(engine: &Arc<crate::ArmadaEngine>, pool: &PoolAt, home: &Path, selection: Selection<'_>, writer: WriterFile) -> Result<Self> {
        let cli = selection.cli;
        let root = selection.root(pool, home)?;
        let host = UnixStream::connect(pool.host().ok_or(Retry)?).map_err(|_| Retry)?;
        // SAFETY: the caller has supplied its inherited descriptor.
        let mut stream = unsafe { writer.take(&host)? };
        stream.write_all(b"S").map_err(|_| Retry)?;
        response(&stream)?;
        let daemon = Arc::downgrade(engine);
        Session::observe(stream, cli, root, Cancel::new().map_err(|_| Retry)?, move |state| {
            if let Some(engine) = daemon.upgrade() {
                engine.writer_outcome(cli, state);
            }
        }, || {
            #[cfg(not(test))]
            { processes(&[]) }
            #[cfg(test)]
            { Ok(Vec::new()) }
        })
    }

    pub(crate) fn park(&self) -> Result<Parked> {
        let (reply, receive) = mpsc::channel();
        self.events.try_send(Event::Park(reply)).map_err(|_| Busy)?;
        receive.recv_timeout(WITHIN).map_err(|_| Uncertain)?
    }
}

enum Event {
    Files,
    Park(mpsc::Sender<Result<Parked>>),
    Finish,
}

#[must_use]
pub(crate) struct Session {
    watch: olo_watch::Watch,
    events: mpsc::SyncSender<Event>,
    worker: thread::JoinHandle<Result<()>>,
}

impl Session {
    // Called on a worker after the supervised program and its children
    // have exited. Only an explicit finish may release this generation.
    // A lost session closes the socket, leaving the pool's marker intact.
    pub fn finish(self) -> Result<()> {
        drop(self.watch);
        self.events.send(Event::Finish).map_err(|_| Retry)?;
        self.worker.join().unwrap_or(Err(Uncertain))
    }
}

#[cfg(not(test))]
pub(crate) fn processes(roots: &[i32]) -> Result<Vec<i32>> {
    // These roots are the runs Armada started in this generation.
    // Other shells and wrappers can inherit its path as well.
    let mut pids = Vec::new();
    for &pid in roots {
        pids.push(pid);
        pids.extend(olo_armada_pty::tree::descendants(pid).into_iter().map(|(child, _)| child));
    }
    let known = pids.iter().copied().collect::<std::collections::HashSet<_>>();
    for entry in fs::read_dir("/proc").map_err(|_| Uncertain)? {
        if let Ok(pid) = entry.map_err(|_| Uncertain)?.file_name().to_string_lossy().parse::<i32>() && !known.contains(&pid) {
            pids.push(pid);
        }
    }
    Ok(pids)
}

pub(crate) struct Launch<'a> {
    pub selection: Selection<'a>,
    pub pool: &'a PoolAt,
    pub home: &'a Path,
    pub carried: &'a [skills::Skill],
    // Only the trustedWorkspaces file Armada made for this run.
    pub workspace: Option<&'a Path>,
    pub bucket: Option<&'a str>,
}

impl Launch<'_> {
    pub fn prepare(
        &self,
        engine: Arc<crate::ArmadaEngine>,
        mut cfg: PtySpawnConfig,
        mut store: Store,
        roots: Vec<i32>,
        stop: Cancel,
        report: impl Fn(State) + Send + 'static,
    ) -> io::Result<thread::JoinHandle<Result<(PtySpawnConfig, Store, Session)>>> {
        let Selection { cli, generation, id, operation } = self.selection;
        let (id, operation) = (id.to_owned(), operation.to_owned());
        let (pool, home, carried) = (self.pool.clone(), self.home.to_owned(), self.carried.to_vec());
        let workspace = self.workspace.map(Path::to_owned);
        let bucket = self.bucket.map(str::to_owned);
        thread::Builder::new().name("prepare-account".into()).spawn(move || {
            let selection = Selection { cli, generation, id: &id, operation: &operation };
            let launch = Launch { selection, pool: &pool, home: &home, carried: &carried, workspace: workspace.as_deref(), bucket: bucket.as_deref() };
            let socket = pool.host().ok_or(Retry)?;
            let install = |root: &Path, program: &Path| engine.install_status(cli, root, program);
            let daemon = Arc::downgrade(&engine);
            let outcome = move |state| {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.writer_outcome(cli, state);
                }
                report(state);
            };
            let session = launch.prepare_with(&mut cfg, &mut store, stop.clone(), outcome, install, move || {
                let host = UnixStream::connect(&socket).map_err(|_| Retry)?;
                let (pid, _) = crate::endpoints::peer_cred(&host).ok_or(Uncertain)?;
                #[cfg(not(test))]
                let mut pids = processes(&roots)?;
                #[cfg(test)]
                let mut pids = roots.clone();
                pids.retain(|&p| p != pid as i32);
                Ok(pids)
            })?;
            Ok((cfg, store, session))
        })
    }

    fn prepare_with(
        &self,
        cfg: &mut PtySpawnConfig,
        store: &mut Store,
        stop: Cancel,
        report: impl Fn(State) + Send + 'static,
        install: impl FnOnce(&Path, &Path) -> Result<()>,
        candidates: impl Fn() -> Result<Vec<i32>> + Send + 'static,
    ) -> Result<Session> {
        let cli = self.selection.cli;
        settings::check(cli, &cfg.argv, self.workspace)?;
        let root = self.selection.root(self.pool, self.home)?;
        if root.try_exists().map_err(|_| Uncertain)? {
            wait_for_writers(&root, cli, &stop, &candidates, &report)?;
        }
        stop.wait(None)?;
        let stream = self.selection.open(self.pool, self.home, &stop, &candidates, &report)?;
        configure(cli, &root, cfg, store, self.carried, self.bucket)?;
        install(&root, cfg.init.as_deref().ok_or(Override)?)?;
        Session::observe(stream, cli, root, Cancel::new().map_err(|_| Retry)?, report, candidates)
    }
}

impl Session {
    fn observe(
        mut stream: UnixStream,
        cli: CliKind,
        root: PathBuf,
        stop: Cancel,
        report: impl Fn(State) + Send + 'static,
        candidates: impl Fn() -> Result<Vec<i32>> + Send + 'static,
    ) -> Result<Self> {
        let (host, _) = crate::endpoints::peer_cred(&stream).ok_or(Uncertain)?;
        let dir = if cli == CliKind::Antigravity { root.join(".gemini/antigravity-cli") } else { root.clone() };
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        // One queued read covers every change up to the start of that
        // read. Keep the other place free for the daemon's update.
        let (tx, rx) = mpsc::sync_channel(2);
        let events = tx.clone();
        let dirty = Arc::new(AtomicBool::new(true));
        let pending = dirty.clone();
        let watch = olo_watch::watch_dir_entries([dir], &["auth.json", ".credentials.json", ".claude.json", "antigravity-oauth-token"], move |_| {
            if !pending.swap(true, SeqCst) {
                let _ = tx.try_send(Event::Files);
            }
        }).ok_or(Uncertain)?;
        // Cover the gap before the watch was installed.
        events.try_send(Event::Files).map_err(|_| Uncertain)?;

        let worker = thread::Builder::new().name("managed-writer".into()).spawn(move || {
            let send = |stream: &mut UnixStream, command| {
                stream.write_all(&[command]).map_err(|_| Retry)?;
                response(stream)
            };
            loop {
                match rx.recv().map_err(|_| Uncertain)? {
                    Event::Files => {
                        dirty.store(false, SeqCst);
                        stop.wait(None)?;
                        report(send(&mut stream, b'S').err().unwrap_or(Saved));
                    }
                    Event::Park(reply) => {
                        let (resume, wake) = mpsc::channel();
                        let parked = stop.wait(None).and_then(|()| send(&mut stream, b'S')).and_then(|()| {
                            Ok(Parked { stream: stream.try_clone().map_err(|_| Uncertain)?, _resume: resume })
                        });
                        if let Err(state) = &parked {
                            report(*state);
                        }
                        let _ = reply.send(parked);
                        // On exec the next daemon watches and reads again.
                        // On abort, continue with any queued file event.
                        let _ = wake.recv();
                    }
                    Event::Finish => break,
                }
            }
            // The pool pins this directory until F. Its descriptor does
            // not belong to a personal terminal.
            let others = || candidates().map(|mut pids| {
                pids.retain(|&pid| pid != host as i32);
                pids
            });
            let result = wait_for_writers(&root, cli, &stop, &others, &report).and_then(|()| stop.wait(None)).and_then(|()| send(&mut stream, b'F'));
            report(result.err().unwrap_or(State::Released));
            result
        }).map_err(|_| Uncertain)?;
        Ok(Session { watch, events, worker })
    }
}

#[cfg(test)]
#[path = "managed_tests.rs"]
mod tests;

impl PoolAt {
    // The host alone creates the staging folder. A disconnected client
    // cannot publish it. A lost final reply is reconciled by reopening the
    // same operation, including both sign-in revisions.
    pub(crate) fn switch_native(
        &self, cli: CliKind, generation: u64, change: &crate::db::handoff::change::Switch,
        home: &Path, verify: impl FnOnce(&Path) -> Result<()>, publish: impl FnOnce(&mut UnixStream) -> Result<()>,
    ) -> Result<()> {
        let target = Selection { cli, generation: generation.checked_add(1).ok_or(Conflict)?, id: &change.to.id, operation: &change.operation };
        let root = target.root(self, home)?;
        if !valid_id(&change.from.id) || change.from.id == change.to.id || generation == 0 { return Err(Conflict) }
        let request = json!({"do":"native_switch", "change":{
            "provider":cli.as_str(), "generation":generation, "operation":change.operation, "from":change.from, "to":change.to
        }});
        let mut socket = UnixStream::connect(self.host().ok_or(Retry)?).map_err(|_| Retry)?;
        socket.set_read_timeout(Some(WITHIN)).map_err(|_| Retry)?;
        socket.set_write_timeout(Some(WITHIN)).map_err(|_| Retry)?;
        writeln!(socket, "{request}").map_err(|_| Retry)?;
        let mut answer = read_reply(&socket)?;
        if answer["managed"] == "staged" {
            verify(&root)?;
            publish(&mut socket)?;
            answer = read_reply(&socket)?;
        }
        if answer["managed"] != "ok" { return Err(refusal(&answer)) }
        let current = self.roster(cli)?;
        if current.generation != target.generation || current.active()? != &change.to { return Err(Conflict) }
        Ok(())
    }
}

// Some agy builds reopen the latest conversation without a resume flag.
// A fresh assignment must never reach an old conversation.
pub(crate) fn empty_conversations(root: &Path) -> Result<()> {
    let mut base = root.to_owned();
    for name in [".gemini","antigravity-cli"] {
        base.push(name);
        match base.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            _ => return Err(Override),
        }
    }
    for name in ["brain","conversations"] {
        let path = base.join(name);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() && path.read_dir().map_err(|_| Override)?.next().is_none() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Override),
        }
    }
    Ok(())
}

pub(crate) fn can_move(m: &olo_armada_proto::AgentManifest) -> bool {
    let args = crate::harness::build_spawn_argv(m, None);
    !m.env.keys().chain(&m.env_strip).any(|k| override_key(k) || k.eq_ignore_ascii_case("HOME"))
        && check_flags(m.cli, &args, None).is_ok() && check_settings(m.cli, &args, None).is_ok()
}

// Linux hides exe for processes that disallow dumps. Only the first
// argument names the program. Its other arguments may name any client.
fn matches_client(dir: &Path, cli: CliKind, program: &fs::Metadata, executable: io::Result<fs::Metadata>) -> io::Result<bool> {
    match executable {
        Ok(exe) => Ok((program.dev(), program.ino()) == (exe.dev(), exe.ino())),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let mut name = Vec::new();
            BufReader::new(fs::File::open(dir.join("cmdline"))?).read_until(0, &mut name)?;
            let first = name.strip_suffix(&[0]).unwrap_or(&name);
            Ok(first.rsplit(|b| *b == b'/').next() == Some(cli.as_str().as_bytes()))
        }
        Err(e) => Err(e),
    }
}

// A personal client can be between requests when the proxy is drained.
// Wait on its process descriptor even when the pool reports no traffic.
#[cfg(not(test))]
pub(crate) fn other_clients(bin: &Path, cli: CliKind, owned: &std::collections::HashSet<i32>) -> Result<Vec<i32>> {
    let mut clients = Vec::new();
    let program = fs::metadata(bin).map_err(|_| Incomplete)?;
    // SAFETY: geteuid has no preconditions.
    let user = unsafe { libc::geteuid() };
    for pid in processes(&[])? {
        if owned.contains(&pid) || pid == std::process::id() as i32 { continue }
        let dir = PathBuf::from(format!("/proc/{pid}"));
        let inspect = || -> io::Result<bool> {
            if dir.metadata()?.uid() != user { return Ok(false) }
            if fs::read_to_string(dir.join("comm"))?.trim() == cli.as_str() { return Ok(true) }
            matches_client(&dir, cli, &program, fs::metadata(dir.join("exe")))
        };
        match inspect() {
            Ok(true) => clients.push(pid),
            Ok(false) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) => {}
            Err(_) => return Err(Uncertain),
        }
    }
    Ok(clients)
}
