//! The session's services as others see them, and what they may ask of
//! it (`olo_protocol::services`: Preferences ▸ Services, `olo-session
//! services`): the list, and Restart, Stop and Start of one.
//!
//! No thread: the socket and each connection to it raise SIGIO (O_ASYNC,
//! owned by this process), which the session waits for with its other
//! signals, and what's waiting is taken without blocking. Nothing is
//! asked of it while nobody asks; a watcher is written to only when the
//! list changes.

use std::{
    collections::VecDeque,
    fs::File,
    io::{ErrorKind, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            fs::FileExt,
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
};

use olo_protocol::services::{Ask, Said, Service};
use serde::{Deserialize, Serialize};

const MAX_LINE: usize = 64 * 1024;

/// What one connection has sent and is.
struct Client {
    stream: UnixStream,
    /// What has come of a line not yet ended.
    partial: Vec<u8>,
    /// Sent the list each time it changes.
    watching: bool,
    /// Answered at least once: one that only asks is let go then.
    answered: bool,
    /// It has gone (its read ended, a write failed, a line ran too long).
    gone: bool,
    /// The list as it was last sent this watcher.
    seen: Option<Vec<Service>>,
}

/// The socket and who is connected to it.
pub struct Control {
    listener: UnixListener,
    path: PathBuf,
    clients: Vec<Client>,
    pub pending: VecDeque<Request>,
}

/// SIGIO for this fd, to this process, and nothing it does blocks.
pub(super) fn signalled(fd: i32) -> bool {
    // SAFETY: fcntl on a descriptor this process owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags >= 0 && libc::fcntl(fd, libc::F_SETOWN, libc::getpid()) == 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK | libc::O_ASYNC) == 0
    }
}

/// A session from before the handoff ignores extra fields in Resume.
/// It would pass the socket on to every child it starts. Look for the
/// reader in the replacement only when we are about to exec it.
pub use olo_xdg::supports_reader as supports;

pub const LISTENER: &[u8] = b"olo-session/services-listener/1";

/// A listener-only build would leave the clients open in its children.
const CLIENTS: &[u8] = b"olo-session/services-clients/1";
const VERSION: u8 = 1;
const MAX_CLIENTS: usize = 64;
const MAX_BYTES: usize = 256 * 1024;

type Request = (usize, Result<Ask, String>);

/// Keep the descriptor list in Resume, separate from the record. Even
/// if the record is unreadable we know exactly which sockets to close.
#[derive(Debug, Serialize, Deserialize)]
pub struct Inherited {
    record: RawFd,
    bytes: usize,
    streams: Vec<RawFd>,
}

#[derive(Serialize, Deserialize)]
struct Conversation<B> {
    partial: B,
    watching: bool,
    answered: bool,
    gone: bool,
}

impl Control {
    /// Only for exec. If there is too much to pass on, the replacement
    /// still has its listener and clients can connect again as before.
    pub fn save(&self, program: &Path) -> Option<(Inherited, File)> {
        if self.clients.is_empty() || self.clients.len() > MAX_CLIENTS || !supports(program, CLIENTS) {
            return None;
        }
        let clients: Vec<_> = self.clients.iter().map(|c| Conversation { partial: &c.partial, watching: c.watching, answered: c.answered, gone: c.gone }).collect();
        let mut buf = vec![0; MAX_BYTES];
        let mut out = buf.as_mut_slice();
        serde_json::to_writer(&mut out, &(VERSION, clients, &self.pending)).ok()?;
        let bytes = MAX_BYTES - out.len();

        // SAFETY: a terminated name. We own the new file on success.
        let fd = unsafe { libc::memfd_create(c"olo-services".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: take ownership once and keep the file open until exec.
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(&buf[..bytes]).ok()?;
        let streams = self.clients.iter().map(|c| c.stream.as_raw_fd()).collect();
        Some((Inherited { record: fd, bytes, streams }, file))
    }

    /// Restore all the clients or none. A watch gets a fresh list once
    /// the server is up, so there is no need to carry its previous list.
    pub fn restore(&mut self, inherited: Inherited) {
        let Some((clients, pending)) = inherited.read(&self.path) else {
            eprintln!("olo-session: could not restore services connections");
            return;
        };
        self.clients = clients;
        self.pending = pending;
    }
}

impl Inherited {
    pub fn descriptors(&self) -> impl Iterator<Item = RawFd> + '_ {
        std::iter::once(self.record).chain(self.streams.iter().copied())
    }

    fn read(self, path: &Path) -> Option<(Vec<Client>, VecDeque<Request>)> {
        // Take ownership before checking the record so every error
        // closes the whole set. No fd number comes from the record.
        let adopt = |fd| {
            // SAFETY: Resume names our inherited descriptors. A missing
            // fd, one opened since exec or a duplicate is not ours to take.
            unsafe {
                if fd < 3 || libc::fcntl(fd, libc::F_GETFD) != 0 {
                    return None;
                }
                let owned = OwnedFd::from_raw_fd(fd);
                (libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == 0).then_some(owned)
            }
        };
        let file = adopt(self.record);
        let streams: Vec<_> = self.streams.iter().copied().filter_map(adopt).collect();
        let file = File::from(file?);
        if streams.len() != self.streams.len() || streams.len() > MAX_CLIENTS || self.bytes > MAX_BYTES || file.metadata().ok()?.len() != self.bytes as u64 {
            return None;
        }
        let mut buf = vec![0; self.bytes];
        file.read_exact_at(&mut buf, 0).ok()?;
        let (version, states, pending): (u8, Vec<Conversation<Vec<u8>>>, VecDeque<Request>) = serde_json::from_slice(&buf).ok()?;
        if version != VERSION || states.len() != streams.len() || pending.iter().any(|(i, _)| *i >= streams.len()) {
            return None;
        }
        let mut clients = Vec::with_capacity(streams.len());
        for (fd, state) in streams.into_iter().zip(states) {
            let stream = UnixStream::from(fd);
            if stream.local_addr().ok()?.as_pathname() != Some(path) || stream.peer_addr().is_err() || !signalled(stream.as_raw_fd()) {
                return None;
            }
            if state.partial.len() > MAX_LINE || state.partial.contains(&b'\n') {
                return None;
            }
            clients.push(Client { stream, partial: state.partial, watching: state.watching, answered: state.answered, gone: state.gone, seen: None });
        }
        Some((clients, pending))
    }
}

impl Control {
    pub fn fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    // Exec keeps the socket's open file description and its SIGIO owner
    // (our pid). Leaving the path alone keeps the accept queue, too.
    pub fn new(path: PathBuf, listener: UnixListener) -> Control {
        Control { listener, path, clients: Vec::new(), pending: VecDeque::new() }
    }

    /// Listening at `path` (one left from a session before is replaced).
    pub fn bind(path: &Path) -> Option<Control> {
        let _ = std::fs::remove_file(path);
        let listener = match UnixListener::bind(path) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("olo-session: can't listen for its services' requests at {}: {e}", path.display());
                return None;
            }
        };
        if !signalled(listener.as_raw_fd()) {
            eprintln!("olo-session: can't be signalled for its services' requests");
            return None;
        }
        Some(Self::new(path.to_owned(), listener))
    }

    /// What's been asked since last time, without waiting: each request
    /// with the connection to answer it on.
    pub fn receive(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if signalled(stream.as_raw_fd()) {
                        self.clients.push(Client { stream, partial: Vec::new(), watching: false, answered: false, gone: false, seen: None });
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let mut buf = [0u8; 4096];
        for (i, c) in self.clients.iter_mut().enumerate().filter(|(_, c)| !c.gone) {
            loop {
                match c.stream.read(&mut buf) {
                    Ok(0) => {
                        c.gone = true;
                        break;
                    }
                    Ok(n) => c.partial.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
                // (No request is anywhere near this long.)
                if c.partial.len() > MAX_LINE {
                    c.gone = true;
                    break;
                }
            }
            while let Some(end) = c.partial.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = c.partial.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line[..end]).trim().to_owned();
                if !line.is_empty() {
                    self.pending.push_back((i, serde_json::from_str::<Ask>(&line).map_err(|e| format!("not a request: {e}"))));
                }
            }
        }
    }

    /// `said` to connection `i`; a watcher keeps being sent the list.
    pub fn answer(&mut self, i: usize, said: &Said, watch: bool) {
        if let Some(c) = self.clients.get_mut(i) {
            c.watching |= watch;
            c.answered = true;
            if let Said::Services { services } = said {
                c.seen = Some(services.clone());
            }
            if !send(&mut c.stream, said) {
                c.gone = true;
            }
        }
    }

    /// Someone is watching the list (only then is it made, each turn).
    pub fn watched(&self) -> bool {
        self.clients.iter().any(|c| c.watching && !c.gone)
    }

    /// The connections that only asked, answered, let go (what was
    /// written is still read at the other end before it ends).
    pub fn done_with_askers(&mut self) {
        for c in self.clients.iter_mut().filter(|c| c.answered && !c.watching && !c.gone) {
            let _ = c.stream.shutdown(std::net::Shutdown::Both);
            c.gone = true;
        }
    }

    /// The list as it is now, to each watcher it isn't what it was last
    /// sent (`now`, when someone watches: [`Self::watched`]); then the
    /// connections that have gone are dropped.
    pub fn changed(&mut self, now: Option<&[Service]>) {
        if let Some(now) = now {
            let said = Said::Services { services: now.to_vec() };
            for c in self.clients.iter_mut().filter(|c| c.watching && !c.gone && c.seen.as_deref() != Some(now)) {
                c.seen = Some(now.to_vec());
                if !send(&mut c.stream, &said) {
                    c.gone = true;
                }
            }
        }
        self.clients.retain(|c| !c.gone);
    }

    pub fn remove(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// One line, all of it or nothing (a watcher that doesn't read is let
/// go rather than waited on: the session never blocks on it).
fn send(stream: &mut UnixStream, said: &Said) -> bool {
    let Ok(mut line) = serde_json::to_vec(said) else { return false };
    line.push(b'\n');
    let mut at = 0;
    let mut tries = 0;
    while at < line.len() {
        match stream.write(&line[at..]) {
            Ok(0) => return false,
            Ok(n) => at += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock && tries < 20 => {
                // (A list is a few kilobytes: a socket's buffer takes it
                // at once unless the other end has stopped reading.)
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => return false,
        }
    }
    true
}

/// `olo-session services|restart|stop|start`: asks the session of this
/// display, prints its answer (`--json`: as it came), and whether it
/// went (the exit status).
pub fn command(args: &[String]) -> i32 {
    let verb = args.first().map(String::as_str).unwrap_or("services");
    let json = args.iter().any(|a| a == "--json");
    let named = args.iter().skip(1).find(|a| !a.starts_with("--")).cloned();
    let ask = match (verb, named) {
        ("services", _) => Ask::List,
        ("restart", Some(program)) => Ask::Restart { program },
        ("stop", Some(program)) => Ask::Stop { program },
        ("start", Some(program)) => Ask::Start { program },
        _ => {
            eprintln!("usage: olo-session services [--json] | restart|stop|start PROGRAM");
            return 2;
        }
    };
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let path = olo_protocol::services::socket_path(&runtime, &olo_xdg::display_name());
    let said = (|| -> std::io::Result<Said> {
        let mut stream = UnixStream::connect(&path)?;
        stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
        let mut line = serde_json::to_vec(&ask).map_err(std::io::Error::other)?;
        line.push(b'\n');
        stream.write_all(&line)?;
        let mut reply = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(stream), &mut reply)?;
        serde_json::from_str(&reply).map_err(std::io::Error::other)
    })();
    match said {
        Err(e) => {
            eprintln!("olo-session: no answer from the session at {}: {e}", path.display());
            1
        }
        Ok(Said::Error { message }) => {
            eprintln!("olo-session: {message}");
            1
        }
        Ok(said @ Said::Services { .. }) => {
            if json {
                println!("{}", serde_json::to_string(&said).unwrap_or_default());
            } else if let Said::Services { services } = said {
                print!("{}", table(&services, crate::now_secs()));
            }
            0
        }
    }
}

/// The list as a person reads it in a terminal.
pub fn table(services: &[Service], now: u64) -> String {
    use olo_protocol::services::State;
    let mut out = String::new();
    for s in services {
        let (name, _) = olo_protocol::services::about(&s.program);
        let state = match s.state {
            State::Running if s.since > 0 => format!("running for {}", span(now.saturating_sub(s.since))),
            State::Running => "running".to_owned(),
            State::Stopped => "stopped".to_owned(),
            State::NotWanted => "turned off".to_owned(),
            State::GaveUp if s.retry_pending => "retry pending".to_owned(),
            State::GaveUp => "left stopped after ending too often".to_owned(),
        };
        let restarts = if s.restarts > 0 { format!(", started again {}×", s.restarts) } else { String::new() };
        let pid = if s.pid > 0 { format!(" (pid {})", s.pid) } else { String::new() };
        out.push_str(&format!("{name:<20} {:<16} {state}{restarts}{pid}\n", s.program));
    }
    out
}

/// How long, in the largest unit it has whole ("1 minute", "3 hours").
fn span(secs: u64) -> String {
    let (n, unit) = match secs {
        0..60 => (secs, "second"),
        60..3600 => (secs / 60, "minute"),
        3600..86400 => (secs / 3600, "hour"),
        _ => (secs / 86400, "day"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_protocol::services::State;

    fn service(program: &str, state: State, since: u64) -> Service {
        Service { program: program.into(), args: Vec::new(), pid: if state == State::Running { 7 } else { 0 }, since, restarts: 0, state, retry_pending: false, window_server: false }
    }

    #[test]
    fn asked_and_answered_over_the_socket() {
        // (The socket raises SIGIO, which the session blocks and waits for;
        // a test process would end of it.)
        // SAFETY: setting a signal's disposition.
        unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
        let dir = std::env::temp_dir().join(format!("olo-session-services-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("s.sock");
        let mut control = Control::bind(&path).expect("bound");
        let mut asker = UnixStream::connect(&path).unwrap();
        asker.write_all(b"{\"do\":\"list\"}\n{\"do\":\"stop\",\"program\":\"olo-pool\"}\nnonsense\n").unwrap();
        let mut asked = Vec::new();
        for _ in 0..50 {
            control.receive();
            asked.extend(control.pending.drain(..));
            if asked.len() >= 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert_eq!(asked[0].1, Ok(Ask::List));
        assert_eq!(asked[1].1, Ok(Ask::Stop { program: "olo-pool".into() }));
        assert!(asked[2].1.is_err());
        let list = vec![service("olo-pool", State::Running, 1)];
        control.answer(asked[0].0, &Said::Services { services: list.clone() }, true);
        let mut reader = std::io::BufReader::new(asker.try_clone().unwrap());
        let mut line = String::new();
        std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
        assert_eq!(serde_json::from_str::<Said>(&line).unwrap(), Said::Services { services: list.clone() });
        // A watcher is sent the list when it changes, and only then.
        // (Not again: it has this list.)
        control.changed(Some(&list));
        let changed = vec![service("olo-pool", State::Stopped, 0)];
        assert!(control.watched());
        control.changed(Some(&changed));
        control.changed(Some(&changed));
        line.clear();
        std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
        assert_eq!(serde_json::from_str::<Said>(&line).unwrap(), Said::Services { services: changed });
        asker.set_read_timeout(Some(std::time::Duration::from_millis(100))).unwrap();
        line.clear();
        assert!(std::io::BufRead::read_line(&mut reader, &mut line).is_err() || line.is_empty(), "sent again unchanged: {line}");
        control.remove();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_table_for_a_terminal() {
        let mut s = service("olo-pool", State::Running, 940);
        s.restarts = 2;
        let mut bar = service("olo-deskbar", State::GaveUp, 0);
        bar.retry_pending = true;
        let t = table(&[s, service("olo-passwords", State::NotWanted, 0), bar], 1000);
        assert!(t.contains("retry pending"), "{t}");
        assert!(t.starts_with("Token Pool           olo-pool         running for 1 minute, started again 2× (pid 7)\n"), "{t}");
        assert!(t.contains("SSH Agent            olo-passwords    turned off\n"), "{t}");
    }
}
