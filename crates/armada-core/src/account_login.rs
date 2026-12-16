//! One private sign-in per program. The terminal has no agent, transcript,
//! subscription or handover entry. Only its worker can ask the pool to save.
use super::ArmadaEngine;
use olo_armada_proto::activity::AccountStep;
use olo_armada_proto::{AccountReason, CliKind, UserIdentity, account_login::{self as wire, Kind, Open}};
use olo_armada_pty::SpawnedPty;
use std::{
    collections::{HashMap, HashSet},
    io::{self, BufReader, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}, mpsc::{self, SyncSender}},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const DEADLINE: Duration = Duration::from_secs(600);
const SCREEN: usize = 8 * wire::MAX_BYTES;
type Bytes = Zeroizing<Vec<u8>>;

#[derive(Default)]
pub(super) struct Sessions(Mutex<Book>);

#[derive(Default)]
struct Book {
    live: HashMap<CliKind, Arc<Session>>,
    choosing: HashSet<CliKind>,
    pending: bool,
    replacing: bool,
}

struct Session {
    owner: UserIdentity,
    key: Zeroizing<[u8; wire::KEY_BYTES]>,
    events: SyncSender<Event>,
    stop: AtomicBool,
    pool: Mutex<Option<UnixStream>>,
    attached: AtomicBool,
    recheck: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

enum Event {
    Connect(UnixStream),
    Disconnect,
    Command(Kind, Bytes),
    Output(Bytes),
    Eof,
    Exit,
    Stop,
    #[cfg(test)]
    Time(Instant),
}

// A choice includes publishing the selected generation and reopening it.
// The worker can lend this permit across I/O without holding the book lock.
pub(super) struct Choice(std::sync::Weak<ArmadaEngine>, CliKind);

impl Drop for Choice {
    fn drop(&mut self) {
        if let Some(engine) = self.0.upgrade() {
            let mut book = engine.sign_ins.0.lock().unwrap();
            book.choosing.remove(&self.1);
            if book.pending && book.live.is_empty() && book.choosing.is_empty() {
                engine.ptys.wake_forker();
            }
        }
    }
}

impl Sessions {
    pub(super) fn active(&self, cli: CliKind) -> bool {
        self.0.lock().unwrap().live.contains_key(&cli)
    }
}

struct Lease {
    engine: Arc<ArmadaEngine>,
    program: CliKind,
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Keep the program reserved until the staging peer has closed.
        // Reopen even on cancel. A reset may have arrived in the meantime.
        let roster = self.engine.pool.roster(self.program);
        let mut book = self.engine.sign_ins.0.lock().unwrap();
        let session = book.live.remove(&self.program);
        if book.pending && book.live.is_empty() && book.choosing.is_empty() {
            self.engine.ptys.wake_forker();
        }
        self.engine.login_finished(self.program, roster.ok());
        drop(book);
        self.engine.account_view_changed();
        if let Some(s) = session && let Some(recheck) = s.recheck.lock().unwrap().take() {
            recheck();
        } else {
            self.engine.quota_writer_released(self.program);
        }
    }
}

pub struct Replacing<'a>(&'a Sessions);

impl Drop for Replacing<'_> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().replacing = false;
    }
}

impl ArmadaEngine {
    pub(super) fn choose_account(self: &Arc<Self>, cli: CliKind) -> Option<Choice> {
        // The mode worker drops its permit while it waits for handoffs.
        // Check its saved intent after taking the same permit.
        let permit = self.mode_permit(cli)?;
        (!self.changing_mode(cli)).then_some(permit)
    }

    pub(super) fn mode_permit(self: &Arc<Self>, cli: CliKind) -> Option<Choice> {
        let mut book = self.sign_ins.0.lock().unwrap();
        if book.live.contains_key(&cli) || book.replacing || !book.choosing.insert(cli) {
            return None;
        }
        Some(Choice(Arc::downgrade(self), cli))
    }

    /// Leave the fork loop available to the daemon while sign-in finishes.
    /// The last worker wakes it. Hold this permit through exec.
    pub fn replace_after_login(&self, requested: bool) -> Option<Replacing<'_>> {
        let mut book = self.sign_ins.0.lock().unwrap();
        book.pending |= requested;
        if !book.pending || !book.live.is_empty() || !book.choosing.is_empty() || book.replacing {
            return None;
        }
        book.pending = false;
        book.replacing = true;
        Some(Replacing(&self.sign_ins))
    }

    /// The scheduler records a new reading immediately. If signing in,
    /// defer its wake until the final outcome. Later readings coalesce.
    pub fn after_private_login(&self, program: CliKind, recheck: impl FnOnce() + Send + 'static) {
        let book = self.sign_ins.0.lock().unwrap();
        if let Some(s) = book.live.get(&program) {
            *s.recheck.lock().unwrap() = Some(Box::new(recheck));
        } else {
            drop(book);
            recheck();
        }
    }

    /// The scheduler's hard stop takes priority even with a full input queue.
    pub fn stop_private_login(&self, program: CliKind) {
        if let Some(s) = self.sign_ins.0.lock().unwrap().live.get(&program) {
            s.stop.store(true, Ordering::Release);
            if let Some(socket) = s.pool.lock().unwrap().as_ref() {
                let _ = socket.shutdown(Shutdown::Both);
            }
            let _ = s.events.try_send(Event::Stop);
        }
    }

    pub(crate) fn private_login(self: &Arc<Self>, line: &str, mut reader: BufReader<UnixStream>, out: UnixStream) {
        if line.len() > wire::MAX_HEADER { return }
        let Ok(open) = serde_json::from_str::<Open>(line) else { return };
        if open.version != wire::VERSION || !self.login_person(&open) || !crate::pool::PROGRAMS.contains(&open.program) { return }
        let within = Some(Duration::from_secs(5));
        if out.set_read_timeout(within).is_err() || out.set_write_timeout(within).is_err() { return }
        let Ok((action, bytes)) = Kind::read(&mut reader) else { return };
        if out.set_read_timeout(None).is_err() || !self.login_person(&open) { return }
        let session = match action {
            Kind::Start => self.begin_login(&open),
            Kind::Attach => self.sign_ins.0.lock().unwrap().live.get(&open.program)
                .filter(|s| s.owner == open.user && bytes[..] == s.key[..]).cloned(),
            _ => None,
        };
        let Some(s) = session else { return };
        drop(bytes);
        if s.attached.swap(true, Ordering::AcqRel) { return }
        if s.events.send(Event::Connect(out)).is_err() { return }
        while let Ok((kind, data)) = Kind::read(&mut reader) {
            if !self.login_person(&open) || s.events.send(Event::Command(kind, data)).is_err() { break }
        }
        let _ = s.events.send(Event::Disconnect);
        s.attached.store(false, Ordering::Release);
    }

    fn begin_login(self: &Arc<Self>, open: &Open) -> Option<Arc<Session>> {
        let program = open.program;
        if !self.account_holds().iter().any(|h| h.reason == AccountReason::Managed && h.programs.contains(&program)) { return None }
        let bin = self.agy_auth.find_cli_binary(program)?;
        let mut key = Zeroizing::new([0; wire::KEY_BYTES]);
        getrandom::fill(&mut *key).ok()?;
        let (tx, rx) = mpsc::sync_channel(16);
        let session = Arc::new(Session { owner: open.user.clone(), key, stop: false.into(), pool: Mutex::default(), attached: false.into(), recheck: Mutex::default(), events: tx });
        {
            let mut book = self.sign_ins.0.lock().unwrap();
            if book.pending || book.replacing || book.choosing.contains(&program) || book.live.contains_key(&program) { return None }
            book.live.insert(program, session.clone());
        }
        let lease = Lease { engine: self.clone(), program };
        if self.changing_mode(program) { return None }
        let s = session.clone();
        thread::Builder::new().name("private-sign-in".into()).spawn(move || {
            lease.engine.account_view_changed();
            let mut terminal = Terminal::new();
            let result = terminal.run(&lease, &s, bin, rx).unwrap_or(Kind::NoAccount);
            s.pool.lock().unwrap().take();
            terminal.dispose(result);
            let (step, words) = if matches!(result, Kind::Added) {
                (AccountStep::Added, "Account added.")
            } else {
                (AccountStep::NotAdded, "No account added.")
            };
            lease.engine.account_news(program, &olo_armada_proto::new_id(), step, words);
        }).ok()?;
        Some(session)
    }
}

struct Child(SpawnedPty, SyncSender<Bytes>);
impl Drop for Child {
    fn drop(&mut self) {
        // The exit watcher uses WNOWAIT. Only this worker reaps the child.
        if self.0.ended().is_none() {
            self.0.signal(libc::SIGKILL);
        }
        olo_armada_pty::ended_unwaited(self.0.pid, true);
        self.0.try_wait();
    }
}

struct Terminal {
    app: Option<UnixStream>,
    screen: Bytes,
    state: Option<Kind>,
    child: Option<Child>,
}

impl Terminal {
    fn new() -> Self {
        Self { app: None, screen: Zeroizing::new(Vec::with_capacity(SCREEN)), state: None, child: None }
    }

    fn detach(&mut self) {
        if let Some(app) = self.app.take() { let _ = app.shutdown(Shutdown::Both); }
    }

    fn dispose(&mut self, result: Kind) {
        self.child.take();
        self.send(result, &[]);
        self.detach();
    }

    fn send(&mut self, kind: Kind, data: &[u8]) {
        if let Some(app) = &mut self.app && kind.send(app, data).is_err() {
            self.detach();
        }
    }

    fn connect(&mut self, mut app: UnixStream, session: &Session) {
        let mut replay = || -> io::Result<()> {
            app.set_write_timeout(Some(Duration::from_secs(1)))?;
            Kind::Key.send(&mut app, &session.key[..])?;
            for chunk in self.screen.chunks(wire::MAX_BYTES) {
                Kind::Output.send(&mut app, chunk)?;
            }
            if let Some(kind) = self.state { kind.send(&mut app, &[])?; }
            Ok(())
        };
        if replay().is_ok() {
            self.app = Some(app);
        } else {
            let _ = app.shutdown(Shutdown::Both);
        }
    }

    fn launch(&mut self, lease: &Lease, bin: PathBuf, root: PathBuf, tx: SyncSender<Event>) -> io::Result<()> {
        let path = crate::account_path::path(&lease.engine.home_dir, Some(&bin), None);
        let cfg = crate::agy_auth::private_config(lease.program, bin, root, path);
        let (input, pending) = mpsc::sync_channel::<Bytes>(4);
        let child = Child(SpawnedPty::spawn(&cfg).map_err(|_| io::ErrorKind::Other)?, input);
        let mut write = std::fs::File::from(child.0.master.try_clone()?);
        thread::Builder::new().name("login-input".into()).spawn(move || {
            while let Ok(data) = pending.recv() {
                if write.write_all(&data).is_err() { break }
            }
        })?;
        let pid = child.0.pid;
        let mut read = std::fs::File::from(child.0.master.try_clone()?);
        let exit = tx.clone();
        thread::Builder::new().name("login-exit".into()).spawn(move || {
            olo_armada_pty::ended_unwaited(pid, true);
            let _ = exit.send(Event::Exit);
        })?;
        thread::Builder::new().name("login-output".into()).spawn(move || {
            let mut buffer = Zeroizing::new([0; wire::MAX_BYTES]);
            loop {
                match read.read(&mut buffer[..]) {
                    Ok(0) => break,
                    Ok(n) => if tx.send(Event::Output(Zeroizing::new(buffer[..n].to_vec()))).is_err() { return },
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = tx.send(Event::Eof);
        })?;
        self.child = Some(child);
        Ok(())
    }

    fn run(&mut self, lease: &Lease, session: &Session, bin: PathBuf, rx: mpsc::Receiver<Event>) -> io::Result<Kind> {
        use Kind::*;
        let deadline = Instant::now() + DEADLINE;
        let Ok(Event::Connect(app)) = rx.recv_timeout(DEADLINE) else { return Ok(NoAccount) };
        self.connect(app, session);
        if !lease.engine.login_owner(lease.program) { return Ok(NoAccount) }
        let (mut stage, root) = Stage::open(lease, deadline, session)?;
        let stopped = || Instant::now() >= deadline || session.stop.load(Ordering::Acquire);
        if stopped() { return Ok(NoAccount) }
        let retry = root.is_none();
        if let Some(root) = root {
            self.launch(lease, bin, root, session.events.clone())?;
        } else {
            self.state = Some(SaveFailed);
            self.send(SaveFailed, &[]);
        }
        let (mut closed, mut exited, mut eof) = (retry, retry, retry);
        loop {
            let Ok(event) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) else { return Ok(NoAccount) };
            #[cfg(test)]
            if let Event::Time(time) = event && time >= deadline { return Ok(NoAccount) }
            if stopped() { return Ok(NoAccount) }
            let command = match event {
                Event::Connect(app) => { self.connect(app, session); continue }
                Event::Disconnect => { self.detach(); continue }
                Event::Output(data) => {
                    let excess = (self.screen.len() + data.len()).saturating_sub(SCREEN);
                    self.screen.drain(..excess);
                    self.screen.extend_from_slice(&data);
                    self.send(Output, &data);
                    continue;
                }
                Event::Eof => { eof = true; None }
                Event::Exit => { exited = true; None }
                Event::Command(Input, data) if !closed && !exited => {
                    self.child.as_ref().unwrap().1.try_send(data).map_err(|_| io::ErrorKind::WouldBlock)?;
                    continue;
                }
                Event::Command(Size, data) if !exited => {
                    let size = |i| u16::from_be_bytes([data[i], data[i + 1]]).clamp(1, 500);
                    self.child.as_ref().unwrap().0.resize(size(0), size(2), 0, 0)?;
                    continue;
                }
                Event::Command(Close, _) if !closed => { closed = true; None }
                Event::Command(Confirm, _) if self.state == Some(Standby) => Some(b'Y'),
                Event::Command(Retry, _) if self.state == Some(SaveFailed) => Some(b'R'),
                Event::Command(Decline | Cancel, _) => {
                    stage.0.write_all(b"X")?;
                    return Ok(NoAccount);
                }
                Event::Stop => return Ok(NoAccount),
                _ => continue,
            };
            if !(exited && eof) { continue }
            if self.child.take().is_some() {
                self.state = Some(Exited);
                self.send(Exited, &[]);
            }
            if !closed { continue }
            if stopped() { return Ok(NoAccount) }
            zeroize::Zeroize::zeroize(&mut *self.screen);
            let outcome = stage.capture(command.unwrap_or(b'C'), deadline)?;
            if !matches!(outcome, Standby | SaveFailed) { return Ok(outcome) }
            self.state = Some(outcome);
            self.send(outcome, &[]);
        }
    }
}

// This socket owns the clean folder. Losing it never means "capture".
struct Stage(UnixStream);
impl Stage {
    fn open(lease: &Lease, deadline: Instant, session: &Session) -> io::Result<(Self, Option<PathBuf>)> {
        let pool = &lease.engine.pool;
        let mut id = [0; 8];
        getrandom::fill(&mut id).map_err(|_| io::ErrorKind::Other)?;
        let id = format!("{:016x}", u64::from_le_bytes(id));
        let program = lease.program.as_str();
        let root = pool.folder(&lease.engine.home_dir).ok_or(io::ErrorKind::NotFound)?.join("managed").join(program).join(format!(".login-{id}"));
        let mut stream = UnixStream::connect(pool.host().ok_or(io::ErrorKind::NotFound)?)?;
        *session.pool.lock().unwrap() = Some(stream.try_clone()?);
        if session.stop.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err(io::ErrorKind::Interrupted.into());
        }
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let request = serde_json::json!({"do":"login","provider":program,"operation":id});
        writeln!(stream, "{request}")?;
        let mut stage = Self(stream);
        match stage.reply(deadline)? {
            b'O' => Ok((stage, Some(root))),
            b'R' => Ok((stage, None)),
            _ => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }

    fn reply(&mut self, deadline: Instant) -> io::Result<u8> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        self.0.set_read_timeout(Some(remaining.min(Duration::from_secs(20))))?;
        let mut reply = [0];
        self.0.read_exact(&mut reply)?;
        Ok(reply[0])
    }

    fn capture(&mut self, command: u8, deadline: Instant) -> io::Result<Kind> {
        self.0.write_all(&[command])?;
        Ok(match self.reply(deadline)? {
            b'A' => {
                let _ = self.0.write_all(b"D");
                Kind::Added
            },
            b'?' => Kind::Standby,
            b'R' => Kind::SaveFailed,
            b'B' => Kind::InUse,
            b'=' => Kind::AlreadyActive,
            _ => Kind::NoAccount,
        })
    }
}

#[cfg(test)]
impl Sessions {
    pub(super) fn expire(&self, cli: CliKind) {
        let events = self.0.lock().unwrap().live[&cli].events.clone();
        events.send(Event::Time(Instant::now() + DEADLINE)).unwrap();
    }
    pub(super) fn detached(&self, cli: CliKind) -> bool {
        self.0.lock().unwrap().live.get(&cli).is_some_and(|s| !s.attached.load(Ordering::Acquire))
    }
}

#[cfg(test)]
impl ArmadaEngine {
    // Hold the terminal worker at a full command queue. The peer sees
    // shutdown even when the worker cannot take another command.
    pub(super) fn with_busy_login(self: &Arc<Self>, program: CliKind, user: UserIdentity, run: impl FnOnce(UnixStream)) {
        let (pool, peer) = UnixStream::pair().unwrap();
        let (events, _rx) = mpsc::sync_channel(1);
        events.send(Event::Disconnect).unwrap();
        let session = Arc::new(Session {
            owner: user, key: Zeroizing::new([0; wire::KEY_BYTES]), events,
            stop: false.into(), pool: Mutex::new(Some(pool)), attached: false.into(), recheck: Mutex::default(),
        });
        assert!(self.sign_ins.0.lock().unwrap().live.insert(program, session).is_none());
        let _lease = Lease { engine: self.clone(), program };
        run(peer);
    }
}
