//! app_server side of the Olo IPC (see the olo-protocol crate):
//! newline-delimited JSON over a Unix socket, one reply per request, plus
//! events for subscribed connections.

use std::{
    cell::RefCell,
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    rc::Rc,
};

use olo_protocol::{Event, EventKind, Reply, Request};
use smithay::reexports::calloop::{
    Interest, LoopHandle, Mode, PostAction,
    generic::{Generic, NoIoDrop},
};
use smithay::utils::IsAlive;
use tracing::{debug, info, warn};

use crate::state::{AnvilState, Backend};

pub(crate) use olo_protocol::passwords_link::sibling;

/// One client connection. Writes are blocking; replies are small.
pub struct Conn {
    stream: UnixStream,
    dead: RefCell<bool>,
    tabs: RefCell<Option<Box<crate::shell::bundles::Offer>>>,
    launch: RefCell<Option<crate::state::LaunchReceipt>>,
    /// A test's stand-in for the peer's process and whether it is Olo's
    /// own program (`Some(None)`: no pid could be told).
    #[cfg(test)]
    peer: std::cell::Cell<Option<Option<i32>>>,
    #[cfg(test)]
    ours: std::cell::Cell<Option<bool>>,
}

impl Conn {
    #[cfg(test)]
    pub(crate) fn test_pair() -> (Rc<Self>, UnixStream) {
        let (stream, peer) = UnixStream::pair().unwrap();
        let conn = Rc::new(Self { stream, dead: RefCell::new(false), tabs: RefCell::default(), launch: RefCell::default(), peer: std::cell::Cell::new(None), ours: std::cell::Cell::new(None) });
        (conn, peer)
    }

    /// What `peer_pid` and `peer_is_ours` are told in a test.
    #[cfg(test)]
    pub(crate) fn test_peer(&self, pid: Option<i32>, ours: bool) {
        self.peer.set(Some(pid));
        self.ours.set(Some(ours));
    }

    pub fn send(&self, reply: &Reply) {
        if *self.dead.borrow() {
            return;
        }
        let mut line = serde_json::to_vec(reply).expect("serialize reply");
        line.push(b'\n');
        self.send_line(&line);
    }

    /// A reply already written out, newline and all (an event going to
    /// many connections is written out once).
    fn send_line(&self, line: &[u8]) {
        if *self.dead.borrow() {
            return;
        }
        let mut s = &self.stream;
        if let Err(err) = s.write_all(line) {
            debug!(?err, "ipc client went away");
            *self.dead.borrow_mut() = true;
        }
    }

    pub fn is_dead(&self) -> bool {
        *self.dead.borrow()
    }

    /// The peer can close its end before the event loop reports it.
    /// Check again before answering a password prompt on its behalf.
    pub(crate) fn still_waiting(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut fd = libc::pollfd { fd: self.stream.as_raw_fd(), events: libc::POLLRDHUP, revents: 0 };
        // SAFETY: one initialized pollfd for a live descriptor. Never wait.
        !self.is_dead() && unsafe { libc::poll(&mut fd, 1, 0) == 0 }
    }

    /// Whether the process at the other end is ours, running Olo's
    /// program `name` from beside app_server (the same user, by
    /// `SO_PEERCRED`, and its executable).
    pub fn peer_is_ours(&self, name: &str) -> bool {
        self.peer_is_one_of(&[name])
    }

    fn peer_is_one_of(&self, names: &[&str]) -> bool {
        #[cfg(test)]
        if let Some(ours) = self.ours.get() {
            return ours;
        }
        use std::os::fd::AsRawFd;
        // SAFETY: as in `peer`.
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let got = unsafe { libc::getsockopt(self.stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
        // SAFETY: getuid can't fail.
        if got != 0 || cred.uid != unsafe { libc::getuid() } {
            return false;
        }
        sibling(cred.pid, names)
    }

    /// The process at the other end, as "name (pid)", for the log.
    pub fn peer(&self) -> String {
        let Some(pid) = self.peer_pid() else { return "unknown".into() };
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        format!("{} ({pid})", name.trim())
    }

    /// The process at the other end (`SO_PEERCRED`).
    pub fn peer_pid(&self) -> Option<i32> {
        #[cfg(test)]
        if let Some(pid) = self.peer.get() {
            return pid;
        }
        use std::os::fd::AsRawFd;
        // SAFETY: an all-zero ucred is valid, and getsockopt writes at
        // most `len` bytes into it.
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let got = unsafe { libc::getsockopt(self.stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
        (got == 0).then_some(cred.pid)
    }

    /// Whether the peer has already closed its end, though the event loop
    /// may not have processed that connection's end yet (an app that
    /// re-executed on the same process id, connecting again at once).
    pub fn peer_closed(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut byte = 0u8;
        // SAFETY: a peek at our own socket; the kernel writes nothing.
        let n = unsafe { libc::recv(self.stream.as_raw_fd(), (&raw mut byte).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        n == 0
    }
}

/// A synthetic press not yet let go ([`IpcState::owned_input`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldInput {
    Key(u32),
    Keysym(u32),
    Button(u32),
    /// A touchpad swipe's fingers (`SwipeBegin`): when its owner goes,
    /// the swipe is called off, and a workspace it held half switched
    /// goes back. Another's begin takes it from the owner, the touchpad's
    /// too (`on_gesture_swipe_begin`), so an owner going never calls off
    /// a swipe it didn't begin. Only the owner's own lift lets it go, as
    /// only the hand that began a swipe ends it (`swipe::Hand`).
    Swipe,
}

/// The most one connection is kept as holding (a keyboard has fewer
/// keys): past it nothing more is kept for it.
pub const OWNED_MOST: usize = 256;

impl HeldInput {
    /// What a synthetic event presses or lets go: which, and whether it
    /// goes down (true) or up.
    pub fn of(event: &olo_protocol::SyntheticEvent) -> Option<(Self, bool)> {
        use olo_protocol::SyntheticEvent as S;
        match event {
            S::Key { key, pressed } => Some((Self::Key(*key), *pressed)),
            S::Keysym { keysym, pressed } => Some((Self::Keysym(*keysym), *pressed)),
            S::Button { button, pressed } | S::ButtonOn { button, pressed, .. } => Some((Self::Button(*button), *pressed)),
            S::SwipeBegin { .. } => Some((Self::Swipe, true)),
            S::SwipeEnd { .. } => Some((Self::Swipe, false)),
            // (Not a finger on a touch screen: lifting one for a
            // connection that has gone can press and let go the button
            // under the pointer, wherever that is by then, and a finger
            // put down twice is two to the client. Left as it was, down:
            // TODO.)
            _ => None,
        }
    }

    /// The event that lets it go.
    pub fn release(self) -> olo_protocol::SyntheticEvent {
        use olo_protocol::SyntheticEvent as S;
        match self {
            Self::Key(key) => S::Key { key, pressed: false },
            Self::Keysym(keysym) => S::Keysym { keysym, pressed: false },
            Self::Button(button) => S::Button { button, pressed: false },
            Self::Swipe => S::SwipeEnd { cancelled: true, ms: None },
        }
    }
}

/// What one synthetic event makes of what the connections that own
/// their input hold (`owners`), sent by one of them (`sender`, its
/// place there) or by a connection that owns nothing. A letting go
/// takes the thing from whoever had it, but a swipe's lift only from
/// its sender: from any other it ends nothing (`swipe_end`), and the
/// owner that has the swipe must still call it off as it goes. A press:
/// the sender's own
/// where it is this press that puts it down, or where another owner had
/// it (whoever pressed last has it: two owners that both pressed Shift
/// left it down for good, the second having found it down and the
/// first having lost it to the second. The confirming review); not
/// where it was down already by a hand that owns nothing (`seat_down`,
/// asked only then: the person's own key held on a keyboard, a plain
/// sender's). And another's press takes it from an owner that had it.
///
/// False where the event must not be applied: an owner's press of one
/// thing more than it may hold ([`OWNED_MOST`]); pressed all the same,
/// it was down with nobody to let it go.
pub fn owners_after<T>(owners: &mut [(T, Vec<HeldInput>)], sender: Option<usize>, event: &olo_protocol::SyntheticEvent, seat_down: impl FnOnce() -> bool) -> bool {
    let Some((what, down)) = HeldInput::of(event) else { return true };
    if !down {
        match sender {
            Some(at) if what == HeldInput::Swipe => owners[at].1.retain(|h| *h != what),
            _ if what == HeldInput::Swipe => {}
            _ => owners.iter_mut().for_each(|(_, held)| held.retain(|h| *h != what)),
        }
        return true;
    }
    if let Some(at) = sender
        && !owners[at].1.contains(&what)
    {
        let anothers = owners.iter().enumerate().any(|(i, (_, held))| i != at && held.contains(&what));
        if anothers || !seat_down() {
            if owners[at].1.len() >= OWNED_MOST {
                return false;
            }
            owners[at].1.push(what);
        }
    }
    owners.iter_mut().enumerate().filter(|(i, _)| Some(*i) != sender).for_each(|(_, (_, held))| held.retain(|h| *h != what));
    true
}

/// What a placement of an arrangement puts somewhere: a window's frame,
/// or a group's (each of its tabs).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Frameish {
    Window(u64),
    Group(u64),
}

/// The first two windows (in the order asked) of `asked` (each with the
/// frame it is in) that would put one frame in two places: the same
/// window twice, or two tabs of one group.
pub fn asked_twice(asked: &[(Frameish, u64)]) -> Option<(u64, u64)> {
    let mut seen = std::collections::HashMap::new();
    asked.iter().find_map(|&(frame, id)| seen.insert(frame, id).map(|first| (first, id)))
}

/// Something a synthetic event puts down and a later one lets go: a key,
/// a keysym, a button (named for a window, `ButtonOn`, or not), a finger
/// on the touch screen (its slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Down {
    Key(u32),
    Keysym(u32),
    Button(u32),
    ButtonOn(olo_protocol::WindowId, u32),
    Touch(u32),
}

impl Down {
    /// What `event` puts down or lets go (true: down), if anything.
    pub fn of(event: &olo_protocol::SyntheticEvent) -> Option<(Self, bool)> {
        use olo_protocol::{SyntheticEvent as S, TouchPhase as P};
        match event {
            S::Key { key, pressed } => Some((Self::Key(*key), *pressed)),
            S::Keysym { keysym, pressed } => Some((Self::Keysym(*keysym), *pressed)),
            S::Button { button, pressed } => Some((Self::Button(*button), *pressed)),
            S::ButtonOn { window, button, pressed } => Some((Self::ButtonOn(*window, *button), *pressed)),
            S::Touch { slot, phase: P::Down, .. } => Some((Self::Touch(*slot), true)),
            S::Touch { slot, phase: P::Up, .. } => Some((Self::Touch(*slot), false)),
            _ => None,
        }
    }

    /// Whether `self` and `other` are the same thing on the seat: the same
    /// key, keysym or finger, or the same button however named (a button
    /// named for a window presses and lets go the seat's one button).
    pub fn same_input(self, other: Down) -> bool {
        match (self, other) {
            (Self::Button(a) | Self::ButtonOn(_, a), Self::Button(b) | Self::ButtonOn(_, b)) => a == b,
            (a, b) => a == b,
        }
    }

    /// Whether letting go of `self` lets go of `held`, put down before: the
    /// same key, keysym or finger; a button let go unnamed, the same button
    /// however it was pressed; one named for a window, the same button
    /// pressed unnamed or for that window (not for another: that is the
    /// letting go of another press). What a sender may let go of after a
    /// press of its was refused (`Sift`); what's retired once it's let go
    /// is every record of the same input (`PutDown::made`).
    pub fn lets_go(self, held: Down) -> bool {
        match (self, held) {
            (Self::Button(b), Self::Button(h) | Self::ButtonOn(_, h)) => b == h,
            (Self::ButtonOn(w, b), Self::ButtonOn(hw, h)) => w == hw && b == h,
            (Self::ButtonOn(_, b), Self::Button(h)) => b == h,
            (a, h) => a == h,
        }
    }
}

/// What each connection's synthetic events have put down and not yet let
/// go, kept from one request of its to the next while it's connected:
/// after a press of its is refused, it may let go of these and nothing
/// else (`Sift`). One connection at a time holds a thing on the seat: a
/// press takes it from whoever had it (two that both pressed Shift had
/// it on both lists, and the first, once refused, let go of the second's:
/// Astra's review, 2026-11-29). Letting it go, however it's named (a
/// button named for another window lets go of the seat's one button),
/// takes it off every list: it's up now, whoever let it go (`tsession
/// down` and `up` are two connections).
#[derive(Default)]
pub struct PutDown {
    by: Vec<(Rc<Conn>, Vec<Down>)>,
}

impl PutDown {
    /// What `conn` has down.
    pub fn of(&self, conn: &Rc<Conn>) -> &[Down] {
        self.by.iter().find(|(who, _)| Rc::ptr_eq(who, conn)).map_or(&[], |(_, held)| held.as_slice())
    }

    /// `event`, sent by `conn`, was made: a press is `conn`'s now and no
    /// one else's; a letting go retires every record of the thing.
    pub fn made(&mut self, conn: &Rc<Conn>, event: &olo_protocol::SyntheticEvent) {
        let Some((what, down)) = Down::of(event) else { return };
        for (_, held) in &mut self.by {
            held.retain(|h| !what.same_input(*h));
        }
        if down {
            let held = match self.by.iter().position(|(who, _)| Rc::ptr_eq(who, conn)) {
                Some(at) => &mut self.by[at].1,
                None => {
                    self.by.push((conn.clone(), Vec::new()));
                    &mut self.by.last_mut().expect("just put there").1
                }
            };
            // (Room asked for before it was made: `room_for`.)
            if held.len() < OWNED_MOST {
                held.push(what);
            }
        }
        self.by.retain(|(_, held)| !held.is_empty());
    }

    /// Whether `event`, from `conn`, can be kept if it's made: anything but
    /// a press of something new to it once it holds [`OWNED_MOST`]. Asked
    /// before it's made: made and not kept, a press was down with nobody to
    /// let it go after a refusal (Astra's review, 2026-11-29).
    pub fn room_for(&self, conn: &Rc<Conn>, event: &olo_protocol::SyntheticEvent) -> bool {
        match Down::of(event) {
            Some((what, true)) => {
                let held = self.of(conn);
                held.len() < OWNED_MOST || held.iter().any(|h| what.same_input(*h))
            }
            _ => true,
        }
    }

    /// `conn` ended: what it had down stays down (`tsession down` ends
    /// before its `up`), no longer its own to let go.
    pub fn closed(&mut self, conn: &Rc<Conn>) {
        self.by.retain(|(who, _)| !Rc::ptr_eq(who, conn));
    }
}

/// What of a synthetic batch goes through, as it goes: a named press
/// (`ButtonOn`) where its window isn't the pointer's (`misses` says what
/// is) is refused, and with it what comes after it in the batch but the
/// letting go of what this connection put down (`PutDown`: in this batch
/// or an earlier one), never left down. Before a refusal, everything is
/// made as asked, a press named for a window only where the pointer is
/// over it (its letting go always: wherever the pointer has gone since,
/// or the button stayed down). After one, a key, a button or a finger
/// is let go only if it's one this connection put down: the letting go
/// of a press it skipped, or of what someone else holds (a person's
/// Ctrl, another connection's Shift, a drag in another window), is not
/// made (Neon's and Astra's reviews, 2026-11-28 and 29).
#[derive(Default)]
pub struct Sift {
    /// Why the batch stopped short, for its answer.
    pub missed: Option<String>,
}

impl Sift {
    /// Whether `e` is made, `held` being what its sender has down.
    pub fn admit(&mut self, e: &olo_protocol::SyntheticEvent, held: &[Down], mut misses: impl FnMut(olo_protocol::WindowId) -> Option<String>) -> bool {
        use olo_protocol::SyntheticEvent as S;
        match Down::of(e) {
            Some((what, false)) => self.missed.is_none() || held.iter().any(|h| what.lets_go(*h)),
            Some((_, true)) if self.missed.is_some() => false,
            Some((_, true)) => match e {
                S::ButtonOn { window, button, .. } => match misses(*window) {
                    Some(there) => {
                        self.missed = Some(format!("button {button} not pressed: the pointer is over {there}, not window {window}"));
                        false
                    }
                    None => true,
                },
                _ => true,
            },
            None => self.missed.is_none(),
        }
    }
}

#[derive(Default)]
pub struct IpcState {
    pub path: PathBuf,
    /// The socket file, when we made it (not olo-session).
    _file: Option<crate::sockfile::Owned>,
    subscribers: Vec<Subscriber>,
    pub(crate) saving_pagers: bool,
    pub(crate) maps: Vec<crate::desktop::pager::Map>,
    pub(crate) map_revision: u64,
    /// Keys other programs took (`GrabKeys`, grabs.rs): who, the id they
    /// gave, the chord.
    pub key_grabs: Vec<(Rc<Conn>, String, olo_protocol::shortcuts::Chord)>,
    /// The applications that announced themselves (`Request::Announce`,
    /// roster.rs), by connection.
    pub roster: crate::roster::Roster,
    /// Connections whose synthetic input is their own
    /// (`Request::OwnInput`), each with what of it is down now: let go
    /// when the connection ends (`input_closed`). Empty but while
    /// somebody holds input so: nothing is kept for any other
    /// connection's synthetic input.
    pub owned_input: Vec<(Rc<Conn>, Vec<HeldInput>)>,
    /// What each connection's synthetic events put down and haven't let
    /// go: after a press of its is refused, all it may let go (`Sift`).
    pub put_down: PutDown,
    /// Pictures to take with the next frame (see screenshot.rs).
    pub pending_screenshots: Vec<crate::screenshot::Shot>,
    /// Frames being recorded (`Request::Record`, headless).
    pub recording: Option<crate::screenshot::Recording>,
    /// Screenshots being written on threads, by number, and who to tell.
    saving: std::collections::HashMap<u64, Rc<Conn>>,
    next_save: u64,
    saved: Option<smithay::reexports::calloop::channel::Sender<(u64, Result<(), String>)>>,
}

impl std::fmt::Debug for IpcState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcState").field("path", &self.path).finish_non_exhaustive()
    }
}

/// A connection taking events: which kinds (all, for `Subscribe`), and
/// for the windows' narrower kinds, what it was last sent.
struct Subscriber {
    conn: Rc<Conn>,
    kinds: Option<Vec<EventKind>>,
    /// Its process, for `OwnWindows`.
    pid: Option<i32>,
    /// What `OwnWindows` and `Focus` last sent it (as a hash).
    sent: Option<u64>,
}

impl Subscriber {
    fn wants(&self, kind: EventKind) -> bool {
        match &self.kinds {
            Some(k) => k.contains(&kind),
            // (Frames only by name: they come as often as frames do.)
            None => !matches!(kind, EventKind::Painted | EventKind::TouchContacts | EventKind::PowerButton | EventKind::Chord | EventKind::UsableAreas | EventKind::Apps | EventKind::Accents | EventKind::WorkspaceMap),
        }
    }
}

impl IpcState {
    pub fn subscribe(&mut self, conn: &Rc<Conn>, kinds: Option<Vec<EventKind>>) {
        self.subscribers.retain(|s| !Rc::ptr_eq(&s.conn, conn));
        let pid = conn.peer_pid();
        self.subscribers.push(Subscriber { conn: conn.clone(), kinds, pid, sent: None });
    }

    /// Whether anyone takes `kind` (to skip making an event no one reads).
    pub fn wanted(&mut self, kind: EventKind) -> bool {
        self.subscribers.retain(|s| !s.conn.is_dead());
        self.subscribers.iter().any(|s| s.wants(kind))
    }

    /// Send `event` to the connections that want it, written out once.
    /// Of the windows, those asking for their own or the focused one get
    /// just those, and only when what they asked about changed.
    pub fn broadcast(&mut self, event: Event) {
        use std::hash::{Hash, Hasher};
        self.subscribers.retain(|s| !s.conn.is_dead());
        let Some(kind) = event.kind() else { return };
        let mut line: Option<Vec<u8>> = None;
        for s in &mut self.subscribers {
            if s.wants(kind) {
                // Only Deskbar needs the reason. Other subscribers see
                // the usual change from approving to asking.
                if let Event::PowerChanged { status } = &event
                    && status.auto_approve_rejected
                    && !s.conn.peer_is_ours("olo-deskbar")
                {
                    let mut status = status.clone();
                    status.auto_approve_rejected = false;
                    s.conn.send(&Reply::Event { event: Event::PowerChanged { status } });
                    continue;
                }
                let line = line.get_or_insert_with(|| {
                    let mut l = serde_json::to_vec(&Reply::Event { event: event.clone() }).expect("serialize event");
                    l.push(b'\n');
                    l
                });
                s.conn.send_line(line);
                continue;
            }
            let Event::WindowsChanged { windows } = &event else { continue };
            let (own, focus) = (s.wants(EventKind::OwnWindows), s.wants(EventKind::Focus));
            if !own && !focus {
                continue;
            }
            let mut hash = std::hash::DefaultHasher::new();
            let picked: Vec<_> = windows
                .iter()
                .filter(|w| (own && w.pid.is_some() && w.pid == s.pid) || (focus && w.focused))
                .inspect(|w| {
                    (w.id, w.pid, w.focused && focus).hash(&mut hash);
                    if own && w.pid == s.pid {
                        (w.surface, w.workspace, &w.output, w.minimized, w.behind).hash(&mut hash);
                    }
                })
                .cloned()
                .collect();
            let hash = hash.finish();
            if s.sent != Some(hash) {
                s.sent = Some(hash);
                s.conn.send(&Reply::Event { event: Event::WindowsChanged { windows: picked } });
            }
        }
    }
}

/// Open the socket and register it with the event loop. Sets
/// `$OLO_SOCKET` for every process app_server starts afterwards.
pub fn init<B: Backend + 'static>(handle: &LoopHandle<'static, AnvilState<B>>, wayland_socket: &str) -> std::io::Result<IpcState> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let mut path = dir.join(format!("olo-{wayland_socket}.sock"));
    // olo-session may own the socket (so it survives our restarts), under
    // its old name if the session started on a build from before the
    // rename (Tabula).
    let (listener, owned) = match inherited_ipc_socket() {
        Some(l) => {
            path = olo_xdg::legacy::runtime_file(&dir, &format!("olo-{wayland_socket}.sock"));
            (l, false)
        }
        None => {
            let _ = std::fs::remove_file(&path);
            let l = UnixListener::bind(&path)?;
            (l, true)
        }
    };
    listener.set_nonblocking(true)?;
    // SAFETY: single-threaded; nothing else reads the environment concurrently.
    unsafe { std::env::set_var(olo_protocol::SOCKET_ENV, &path) };
    info!(path = %path.display(), "IPC listening");

    let mut reserve = olo_system::fds::Reserve::default();
    handle
        .insert_source(Generic::new(listener, Interest::READ, Mode::Level), move |_, listener, state| {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => accept(state, stream),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if reserve.refuse(&e, || listener.accept()) => {}
                    Err(e) => {
                        warn!(?e, "IPC accept failed");
                        break;
                    }
                }
            }
            Ok(PostAction::Continue)
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    // An inherited socket's file belongs to olo-session: don't remove it.
    let file = owned.then(|| crate::sockfile::Owned::new(&path));
    let path = if owned { path } else { PathBuf::new() };
    let (saved, done) = smithay::reexports::calloop::channel::channel::<(u64, Result<(), String>)>();
    handle
        .insert_source(done, |event, _, state| {
            if let smithay::reexports::calloop::channel::Event::Msg((id, res)) = event
                && let Some(conn) = state.ipc.saving.remove(&id)
            {
                conn.send(&match res {
                    Ok(()) => Reply::Ok,
                    Err(message) => Reply::Error { message },
                });
            }
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(IpcState {
        path,
        _file: file,
        subscribers: Vec::new(),
        saving_pagers: false,
        maps: Vec::new(),
        map_revision: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_micros() as u64,
        key_grabs: Vec::new(),
        roster: Default::default(),
        owned_input: Vec::new(),
        put_down: PutDown::default(),
        pending_screenshots: Vec::new(),
        recording: None,
        saving: Default::default(),
        next_save: 0,
        saved: Some(saved),
    })
}

impl IpcState {
    /// Number a screenshot being saved, remembering who to answer; the
    /// saver sends `(number, result)` down the channel returned.
    #[allow(clippy::type_complexity)]
    pub fn saving(&mut self, conn: Option<Rc<Conn>>) -> (u64, Option<smithay::reexports::calloop::channel::Sender<(u64, Result<(), String>)>>) {
        let id = self.next_save;
        self.next_save += 1;
        if let Some(conn) = conn {
            self.saving.insert(id, conn);
        }
        (id, self.saved.clone())
    }
}

fn accept<B: Backend + 'static>(state: &mut AnvilState<B>, stream: UnixStream) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let _ = read_half.set_nonblocking(true);
    let conn = Rc::new(Conn {
        stream,
        dead: RefCell::new(false),
        tabs: RefCell::default(),
        launch: RefCell::default(),
        #[cfg(test)]
        peer: std::cell::Cell::new(None),
        #[cfg(test)]
        ours: std::cell::Cell::new(None),
    });
    let mut buf = Vec::<u8>::new();
    let res = state.handle.insert_source(Generic::new(read_half, Interest::READ, Mode::Level), move |_, stream: &mut NoIoDrop<UnixStream>, state| {
        let mut chunk = [0u8; 4096];
        // (Its end, read here: what it wrote whole before that is still
        // taken, below, in its order. A last line written and the socket
        // closed at once was dropped unread: a tool's final letting go
        // of a key, lost. A code review, 2026-11-27.)
        let mut ended = false;
        loop {
            // SAFETY: we only read; the fd stays registered until we return Remove.
            let s = unsafe { stream.get_mut() };
            match s.read(&mut chunk) {
                Ok(0) => {
                    ended = true;
                    break;
                }
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    ended = true;
                    break;
                }
            }
        }
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<Request>(line) {
                // (Of what it wrote before its end, only its input: an
                // answer has nobody to go to, and what is asked for
                // and then kept or made for it, a subscription, a
                // screen kept awake, a screenshot saved, would be the
                // compositor's to carry for nobody. The confirming
                // review: "The shared IPC reader can accept a
                // screenshot, save it, and discard its reply.")
                Ok(req) if ended && !matches!(req, Request::Synthetic { .. }) => {}
                Ok(req) => {
                    let start = std::time::Instant::now();
                    if let Some(reply) = state.handle_ipc(req, &conn) {
                        conn.send(&reply);
                    }
                    state
                        .timings
                        .handled(|| format!("request {}", serde_json::from_str::<serde_json::Value>(line).ok().and_then(|v| v["type"].as_str().map(str::to_owned)).unwrap_or_default()), start);
                }
                Err(_) if ended => {}
                Err(e) => conn.send(&Reply::Error { message: format!("bad request: {e}") }),
            }
        }
        // One way out for a connection that has ended, however it was
        // found to have (its end read; an answer that couldn't be
        // written): what it kept is let go of (`ipc_closed`: what it
        // kept awake, the keys it took, the input it owned). A
        // connection found dead by a failed answer was dropped here
        // with none of that: a viewer killed before its answer came
        // left its key down for good. A code review, 2026-11-27.
        if ended || conn.is_dead() {
            *conn.dead.borrow_mut() = true;
            state.ipc_closed(&conn);
            return Ok(PostAction::Remove);
        }
        Ok(PostAction::Continue)
    });
    if let Err(e) = res {
        warn!(?e, "could not register IPC client");
    }
}

impl<B: Backend + 'static> AnvilState<B> {
    /// Handle one request. `None` means the reply is sent later (screenshots or command shortcuts).
    pub fn handle_ipc(&mut self, req: Request, conn: &Rc<Conn>) -> Option<Reply> {
        // Several requests can arrive in one read, with no desktop tick
        // between them. Even a window list or a shortcut can use the tree.
        if self.auto.dirty {
            self.auto_tick();
        }
        let not_found = || Reply::Error { message: "no such window".into() };
        // A request may change what shows (or want a screenshot); one only
        // asking doesn't.
        let asks = matches!(
            req,
            Request::Ping
                | Request::OwnInput
                | Request::ListWindows
                | Request::Announce { .. }
                | Request::ListApps
                | Request::QuitApp { .. }
                | Request::Overview { show: None, .. }
                | Request::PaletteContext
                | Request::LayerClients
                | Request::Subscribe
                | Request::SubscribeTo { .. }
                | Request::GetSettings
                | Request::CommandKeys
                | Request::Commands
                | Request::Workspaces
                | Request::Outputs
                | Request::UsableAreas
                | Request::PointerDisplay
                | Request::PowerStatus
                | Request::Accents
                | Request::ApproveOnePasswordUnlock { .. }
                | Request::ActivationToken
                | Request::DesktopActivationToken { .. }
                | Request::DesktopChild { .. }
                | Request::ConfirmDesktopChild
                | Request::LaunchActivationToken { .. }
                | Request::Timings { .. }
                | Request::HoldLoop { .. }
                | Request::Frames
                | Request::PointerTrace { .. }
                | Request::CaptureDrops { .. }
                // (Input wakes the displays it changes: `synthetic_input`.)
                | Request::Synthetic { .. }
                | Request::InsertText { .. }
                | Request::ScreenFillBegin { .. }
                | Request::ScreenFillReady { .. }
                | Request::ScreenFillChunk { .. }
                | Request::ScreenFillEnd { .. }
                | Request::PressKeys { .. }
        );
        if !asks {
            self.backend_data.wake(None);
        }
        Some(match req {
            Request::Ping => Reply::Pong { version: env!("CARGO_PKG_VERSION").into() },
            Request::Subscribe => {
                self.ipc.subscribe(conn, None);
                Reply::Ok
            }
            Request::SubscribeTo { events } => {
                let usable = events.contains(&EventKind::UsableAreas);
                let map = events.contains(&EventKind::WorkspaceMap);
                self.ipc.subscribe(conn, Some(events));
                // Where windows go now, right after the answer, to one
                // that asks to be told as it changes: one told only of
                // changes missed a fold between its question and its
                // subscription (Astra's review, 2026-11-28).
                if usable || map {
                    conn.send(&Reply::Ok);
                    if usable {
                        conn.send(&Reply::Event { event: Event::UsableAreasChanged { areas: self.usable_areas() } });
                    }
                    if map {
                        for map in &self.ipc.maps {
                            conn.send(&Reply::Event { event: map.event() });
                        }
                    }
                    return None;
                }
                Reply::Ok
            }
            Request::ListWindows => Reply::Windows { windows: self.window_infos_with_frames() },
            Request::Announce { app_id } => self.announce_app(conn, app_id),
            Request::ListApps => Reply::Apps { apps: self.ipc.roster.list() },
            Request::QuitApp { pid } => self.quit_app(pid),
            Request::PaletteContext => Reply::PaletteContext { windows: self.window_infos_with_frames(), output: self.active_output().map(|o| o.name()) },
            Request::LayerClients => {
                use smithay::reexports::wayland_server::Resource;
                let dh = self.display_handle.clone();
                let of = |l: &smithay::desktop::LayerSurface| {
                    let pid = l.wl_surface().client().and_then(|c| crate::state::client_pid(&c, &dh))?;
                    Some((pid, l.namespace().to_owned()))
                };
                let mut clients: Vec<(i32, String)> = self.space.outputs().flat_map(|o| smithay::desktop::layer_map_for_output(o).layers().filter_map(of).collect::<Vec<_>>()).collect();
                clients.extend(self.homeless_layers.iter().filter_map(of));
                Reply::LayerClients { clients }
            }
            Request::ArrangementUndo => {
                let (undo, redo) = self.arrangement_names();
                Reply::ArrangementUndo { undo, redo }
            }
            Request::ActivationToken => Reply::ActivationToken { token: self.issue_activation_token(None) },
            Request::DesktopActivationToken { app } => {
                // Only a launcher we know can identify a child. Keep the
                // receipt on the connection that asked for this token.
                let launcher = conn.peer_is_one_of(&["olo-deskbar", "olo-palette", "olo-tracker", "olo-open"]);
                let entry = launcher.then(|| app.id.clone());
                let token = self.issue_activation_token(Some((app, launcher)));
                *conn.launch.borrow_mut() = entry.map(crate::state::LaunchReceipt::new);
                Reply::ActivationToken { token }
            }
            Request::DesktopChild { pid } => {
                if conn.launch.borrow_mut().as_mut().is_some_and(|receipt| receipt.pin(pid)) {
                    Reply::Ok
                } else {
                    Reply::Error { message: "No desktop child to register.".into() }
                }
            }
            Request::ConfirmDesktopChild => {
                if let Some(receipt) = conn.launch.take() {
                    self.confirm_child(receipt);
                }
                Reply::Ok
            }
            Request::LaunchActivationToken { pid } => match self.issue_launch_token(pid) {
                Some((token, display)) => Reply::LaunchActivationToken { token, display },
                None => Reply::Error { message: "This display cannot issue a launch location.".into() },
            },
            Request::Activate { id } => match self.window_by_id(id) {
                Some(w) => {
                    self.restore_window(&w);
                    Reply::Ok
                }
                None => not_found(),
            },
            Request::ActivateAll { ids } => {
                let windows: Vec<_> = ids.into_iter().filter_map(|id| self.window_by_id(id)).collect();
                if self.activate_app(&windows) { Reply::Ok } else { not_found() }
            }
            Request::Minimize { id } => match self.window_by_id(id) {
                Some(w) => {
                    self.minimize_window(&w);
                    Reply::Ok
                }
                None => not_found(),
            },
            Request::Close { id } => match self.window_by_id(id) {
                Some(w) => {
                    // Apps may ask before closing; this says who wanted it.
                    info!(id, app_id = w.app_id(), by = %conn.peer(), "asked to close a window");
                    self.close_window(&w);
                    Reply::Ok
                }
                None => not_found(),
            },
            Request::RenameWindow { id, name, emoji } => match self.window_by_id(id).filter(|w| w.alive()) {
                Some(w) => match w.rename(name, emoji) {
                    Ok(()) => {
                        self.check_window_names();
                        self.tab_tip_hide();
                        self.backend_data.wake(None);
                        Reply::Ok
                    }
                    Err(reason) => Reply::Error { message: reason.into() },
                },
                None => not_found(),
            },
            Request::ToggleZoom { id } => match self.window_by_id(id) {
                Some(w) => {
                    self.front_of_group(&w);
                    self.toggle_zoom(&w);
                    Reply::Ok
                }
                None => not_found(),
            },
            Request::SharedWindows { ids } => {
                if self.shared_windows != ids {
                    self.shared_windows = ids;
                    self.bundles.changed();
                    self.backend_data.wake(None);
                }
                Reply::Ok
            }
            Request::SetWindowUnread { pid, surface, app_id, unread, clear_on_focus } => {
                if self.set_window_unread(pid, surface, app_id.as_deref(), unread, clear_on_focus) == 0 && unread {
                    // (Nothing of that program or app on screen: nothing to mark.)
                }
                Reply::Ok
            }
            Request::SetOnTop { id, on } => match self.window_by_id(id) {
                Some(w) => {
                    self.set_on_top(&w, on);
                    Reply::Ok
                }
                None => not_found(),
            },
            Request::SendToBack { id } => match self.window_by_id(id) {
                Some(w) => {
                    self.send_to_back(&w);
                    Reply::Ok
                }
                None => not_found(),
            },
            Request::TabMenu { id, show, ticket } => {
                conn.tabs.take();
                if !conn.peer_is_ours("olo-palette") {
                    return Some(Reply::Error { message: "Only the window menu can ask about tabs.".into() });
                }
                let Some(w) = self.window_by_id(id) else { return Some(not_found()) };
                let offered = match ticket {
                    Some(ticket) => self.claim_bundle_menu(&w, ticket),
                    None => self.offer_tabs(&w, show),
                };
                let menu = match offered {
                    Ok((offer, menu)) => {
                        conn.tabs.replace(Some(Box::new(offer)));
                        menu
                    }
                    Err(reason) => olo_protocol::TabMenu::Blocked(reason),
                };
                Reply::TabMenu { menu }
            }
            Request::ChooseTabs { choice } => {
                let Some(offer) = conn.tabs.take() else { return Some(Reply::Error { message: "No tab menu on this connection.".into() }) };
                match self.choose_tabs(*offer, choice, conn.peer_pid()) {
                    Ok(()) => Reply::Ok,
                    Err(reason) => Reply::TabMenu { menu: olo_protocol::TabMenu::Blocked(reason) },
                }
            }
            Request::GroupWindow { id, with, index } => match (self.window_by_id(id), self.window_by_id(with)) {
                (Some(w), Some(t)) if self.space.element_location(&w).is_some() && self.space.element_location(&t).is_some() => {
                    if self.put_in_group(&w, &t, index.map(|i| i as usize)) {
                        self.focus_window(&w);
                        Reply::Ok
                    } else {
                        Reply::Error { message: format!("window {id} can't be grouped with {with} (one is a dialog, a fixed-size panel or fullscreen, or they are the same window)") }
                    }
                }
                (Some(_), Some(_)) => Reply::Error { message: "both windows must be showing".into() },
                _ => not_found(),
            },
            Request::UngroupWindow { id } => match self.window_by_id(id) {
                Some(w) if self.ungroup_window(&w) => Reply::Ok,
                Some(_) => Reply::Error { message: format!("window {id} isn't in a group") },
                None => not_found(),
            },
            Request::GroupApp { app_id, grouped } => {
                if self.group_app(&app_id, grouped) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("{app_id} has no windows") }
                }
            }
            Request::MoveTab { id, index } => match self.window_by_id(id) {
                Some(w) if self.move_tab(&w, index as usize) => Reply::Ok,
                Some(_) => Reply::Error { message: format!("window {id} isn't in a group") },
                None => not_found(),
            },
            Request::Arrangement => match self.arrangement() {
                Some((output, area, windows)) => {
                    let infos = self.window_infos_with_frames();
                    let windows = windows.iter().filter_map(|w| infos.iter().find(|i| i.id == w.meta().id).cloned()).collect();
                    let area = olo_protocol::Frame { x: area.loc.x, y: area.loc.y, width: area.size.w, height: area.size.h };
                    Reply::Arrangement { output: output.name(), area, windows }
                }
                None => Reply::Error { message: "no display to arrange".into() },
            },
            Request::UsableAreas => Reply::UsableAreas { areas: self.usable_areas() },
            Request::Arrange { windows } => {
                // (Each frame once: a window asked for twice was settled
                // against its own copy, at a cost that grew with the copies,
                // and counted as two placed (Astra's review, 2026-11-28);
                // two tabs of one group are one frame, which went where the
                // last of them said, both "placed".)
                // (Each window's group looked up once, from one list of the
                // windows: by id each, the whole list was made again for
                // every placement asked: Astra's review, 2026-11-29.)
                let group_of: std::collections::HashMap<u64, u64> = self.all_windows().iter().filter_map(|w| Some((w.id(), self.groups.number_of(w)?))).collect();
                let frames: Vec<(Frameish, u64)> = windows
                    .iter()
                    .map(|p| match group_of.get(&p.id) {
                        Some(&group) => (Frameish::Group(group), p.id),
                        None => (Frameish::Window(p.id), p.id),
                    })
                    .collect();
                if let Some((first, again)) = asked_twice(&frames) {
                    let message = if first == again {
                        format!("window {again} is asked for more than once: nothing was moved")
                    } else {
                        format!("windows {first} and {again} are tabs of one group, which has one place: nothing was moved")
                    };
                    return Some(Reply::Error { message });
                }
                // (Worked out first: refused, nothing is done for it, Focus
                // left as it is with its windows; review, 2026-11-28.)
                let plan = self.plan_arrangement(&windows);
                match crate::shell::tiling::arrangement_refused(plan.placed.len(), plan.floating, plan.conflict) {
                    Some(why) => Reply::Error { message: why.into() },
                    None => {
                        self.arranging(None);
                        self.arrange(plan);
                        self.readopt_active();
                        Reply::Ok
                    }
                }
            }
            Request::TileApp { app_id } => {
                self.arranging(None);
                if self.tile_app(&app_id) {
                    self.readopt_active();
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("no windows of {app_id} to tile") }
                }
            }
            Request::Place { id, frame } => match self.window_by_id(id) {
                Some(w) if self.space.element_location(&w).is_some() => {
                    w.meta().moved_by_hand();
                    // (No smaller than its app can draw it: its least, with
                    // the tab and border.)
                    let least = crate::shell::groups::least_frame(&w);
                    let size = (frame.width.max(least.w).max(1), frame.height.max(least.h).max(1));
                    // As if moved and sized by hand: its own place now,
                    // where it can be taken hold of again.
                    let to = self.reachable(smithay::utils::Rectangle::new((frame.x, frame.y).into(), size.into()));
                    self.front_of_group(&w);
                    // Auto-tiled: it floats where it is put.
                    if self.auto_tiled(&w) {
                        self.set_floating(&w, Some(true));
                    }
                    self.forget_tile(&w);
                    self.forget_own_frame(&w);
                    self.set_frame(&w, to, false);
                    // Put on an auto-tiled display from another: it floats
                    // there too (its group with it), where it was put.
                    if self.window_output(&w).is_some_and(|o| self.auto_on(&o, self.showing(&o))) && !self.floats(&w) {
                        for m in self.groups.mates(&w).iter().chain(std::iter::once(&w)) {
                            Self::restore_float_override(m, Some(true));
                        }
                        self.auto.dirty = true;
                    }
                    // Its group goes with it, though it hasn't drawn at
                    // the group's size since coming to the front.
                    self.groups.lead(&w);
                    Reply::Ok
                }
                Some(_) => Reply::Error { message: format!("window {id} isn't showing") },
                None => not_found(),
            },
            Request::WindowingMode { workspace } => Reply::WindowingMode { workspace: workspace.unwrap_or_else(|| self.workspace()), displays: self.windowing_mode_infos(workspace) },
            Request::SetWindowingMode { mode, workspace, output } => {
                let o = match output {
                    Some(name) => match self.space.outputs().find(|o| o.name() == name).cloned() {
                        Some(o) => Some(o),
                        None => return Some(Reply::Error { message: format!("no display {name:?}") }),
                    },
                    None => None,
                };
                let ws = workspace.or_else(|| o.clone().or_else(|| self.active_output()).map(|o| self.showing(&o))).unwrap_or(0);
                self.set_windowing_mode(mode, workspace, o);
                // This reply itself names the main window on each display.
                if self.auto.dirty {
                    self.auto_tick();
                }
                Reply::WindowingMode { workspace: ws, displays: self.windowing_mode_infos(workspace) }
            }
            Request::SetTilingLayout { layout, workspace, output } => {
                let o = match output {
                    Some(name) => match self.space.outputs().find(|o| o.name() == name).cloned() {
                        Some(o) => Some(o),
                        None => return Some(Reply::Error { message: format!("no display {name:?}") }),
                    },
                    None => None,
                };
                if self.set_tiling_layout(layout, workspace, o) { Reply::Ok } else { Reply::Error { message: "no display to lay out".into() } }
            }
            Request::SetMainCount { count, workspace, output } => {
                let o = match output {
                    Some(name) => match self.space.outputs().find(|o| o.name() == name).cloned() {
                        Some(o) => Some(o),
                        None => return Some(Reply::Error { message: format!("no display {name:?}") }),
                    },
                    None => None,
                };
                // (The same number again is no error: nothing to change.)
                self.set_main_count(count, workspace, o);
                Reply::Ok
            }
            Request::SetMainPlace { place, workspace, output } => {
                let o = match output {
                    Some(name) => match self.space.outputs().find(|o| o.name() == name).cloned() {
                        Some(o) => Some(o),
                        None => return Some(Reply::Error { message: format!("no display {name:?}") }),
                    },
                    None => None,
                };
                if self.set_main_place(place, workspace, o) { Reply::Ok } else { Reply::Error { message: format!("the main window can't go in a {place:?}") } }
            }
            Request::MakeMain { id } => match self.window_by_id(id) {
                Some(w) if self.make_main(&w) => Reply::Ok,
                Some(_) => Reply::Error { message: "not a tile of Main and Stack's (auto-tiling, its layout Main and Stack)".into() },
                None => Reply::Error { message: "no such window".into() },
            },
            Request::PinMain { id, on } => match self.window_by_id(id) {
                Some(w) if self.pin_main(&w, on) => Reply::Ok,
                Some(_) => Reply::Error { message: "not a tile of Main and Stack's (auto-tiling, its layout Main and Stack)".into() },
                None => Reply::Error { message: "no such window".into() },
            },
            Request::LockSlot { id, tile } => match self.window_by_id(id) {
                Some(w) if self.lock_slot(&w, tile) => Reply::Ok,
                Some(_) => Reply::Error { message: "not an auto-tiled window (or not locked)".into() },
                None => Reply::Error { message: "no such window".into() },
            },
            Request::SwapMain { output } => {
                let o = match output {
                    Some(name) => match self.space.outputs().find(|o| o.name() == name).cloned() {
                        Some(o) => Some(o),
                        None => return Some(Reply::Error { message: format!("no display {name:?}") }),
                    },
                    None => None,
                };
                if self.swap_main(o) { Reply::Ok } else { Reply::Error { message: "no main window before this one there".into() } }
            }
            Request::AutoTiling { workspace } => Reply::AutoTiling { workspace: workspace.unwrap_or_else(|| self.workspace()), displays: self.auto_tiling_infos(workspace) },
            Request::SetAutoTiling { on, workspace, output } => {
                let o = match output {
                    Some(name) => match self.space.outputs().find(|o| o.name() == name).cloned() {
                        Some(o) => Some(o),
                        None => return Some(Reply::Error { message: format!("no display {name:?}") }),
                    },
                    None => None,
                };
                let ws = workspace.or_else(|| o.clone().or_else(|| self.active_output()).map(|o| self.showing(&o))).unwrap_or(0);
                self.set_auto_tiling(on, workspace, o);
                Reply::AutoTiling { workspace: ws, displays: self.auto_tiling_infos(workspace) }
            }
            Request::SetFloating { id, floating, alone } => match self.window_by_id(id) {
                Some(w) => {
                    self.float_window(&w, floating, alone);
                    Reply::Ok
                }
                None => not_found(),
            },
            Request::SetAppFloating { app_id, floating } => {
                self.set_app_floating(&app_id, floating);
                Reply::Ok
            }
            Request::SetAppWorkspace { app_id, workspace } => {
                if app_id.is_empty() {
                    return Some(Reply::Error { message: "no app".into() });
                }
                let last = self.settings.workspace_count.max(1) - 1;
                self.settings.tiling.set_app_workspace(&app_id, workspace.map(|w| w.min(last)));
                self.settings_changed();
                tracing::info!(app = app_id, ?workspace, "an app's own workspace");
                Reply::Ok
            }
            Request::SetAppPin { app_id, pin, window } => {
                if app_id.is_empty() {
                    return Some(Reply::Error { message: "no app".into() });
                }
                let was = self.settings.tiling.app_pin(&app_id);
                self.settings.tiling.set_app_pin(&app_id, pin);
                self.settings_changed();
                tracing::info!(app = app_id, ?pin, "an app's pin");
                // (Main: the window it was chosen on is pinned now, or
                // let go.)
                use olo_protocol::Pin;
                if let Some(w) = window.and_then(|id| self.window_by_id(id)) {
                    match (was, pin) {
                        (_, Some(Pin::Main)) => {
                            self.pin_main(&w, Some(true));
                        }
                        (Some(Pin::Main), _) => {
                            self.pin_main(&w, Some(false));
                        }
                        _ => {}
                    }
                }
                Reply::Ok
            }
            Request::Workspaces => Reply::Workspaces { current: self.workspace(), count: self.settings.workspace_count, displays: self.display_workspaces() },
            Request::PagerAction { widget, output, revision, index, window } => {
                if self.pager_action(widget, &output, revision, index, window) {
                    Reply::Ok
                } else {
                    Reply::Error { message: "workspace map changed".into() }
                }
            }
            Request::SwitchWorkspace { index, output: None } => {
                self.switch_workspace(index);
                Reply::Ok
            }
            Request::SwitchWorkspace { index, output: Some(name) } => {
                let output = self.space.outputs().find(|o| o.name() == name).cloned();
                match output {
                    Some(o) => {
                        self.switch_workspace_on(&o, index);
                        Reply::Ok
                    }
                    None => Reply::Error { message: format!("no display {name:?}") },
                }
            }
            Request::MoveWorkspace { output, index, to, to_index } => {
                let find = |name: &str| self.space.outputs().find(|o| o.name() == name).cloned();
                match (find(&output), find(&to)) {
                    (Some(from), Some(to)) => {
                        // (Every window there moved: one step to undo.)
                        let to_index = to_index.unwrap_or(index);
                        let windows: Vec<crate::shell::WindowElement> =
                            self.all_windows().into_iter().filter(|w| self.display_of(w).as_ref() == Some(&from) && self.workspace_of(w) == index).collect();
                        if !windows.is_empty() && (from != to || index != to_index) {
                            self.remember_moves(&windows, &if from != to { "Move to Display".to_owned() } else { format!("Move to Workspace {}", to_index + 1) });
                        }
                        self.move_workspace(&from, index, &to, to_index);
                        Reply::Ok
                    }
                    (None, _) => Reply::Error { message: format!("no display {output:?}") },
                    (_, None) => Reply::Error { message: format!("no display {to:?}") },
                }
            }
            Request::MoveToWorkspace { id, index, output } => match (self.window_by_id(id), output) {
                (Some(w), None) => {
                    w.meta().moved_by_hand();
                    if self.workspace_of(&w) != index {
                        self.remember_moves(std::slice::from_ref(&w), &format!("Move to Workspace {}", index + 1));
                    }
                    self.move_to_workspace(&w, index);
                    Reply::Ok
                }
                (Some(w), Some(name)) => {
                    let to = self.space.outputs().find(|o| o.name() == name).cloned();
                    match to {
                        Some(to) => {
                            w.meta().moved_by_hand();
                            let other = self.display_of(&w).as_ref() != Some(&to);
                            if other || self.workspace_of(&w) != index {
                                self.remember_moves(std::slice::from_ref(&w), &if other { "Move to Display".to_owned() } else { format!("Move to Workspace {}", index + 1) });
                            }
                            self.move_to_display_workspace(&w, &to, index);
                            Reply::Ok
                        }
                        None => Reply::Error { message: format!("no display {name:?}") },
                    }
                }
                (None, _) => not_found(),
            },
            Request::Outputs => Reply::Outputs { outputs: self.output_infos() },
            Request::FocusDisplay { output } => {
                let o = self.space.outputs().find(|o| o.name() == output).cloned();
                match o {
                    Some(o) => {
                        self.focus_display(&o);
                        Reply::Ok
                    }
                    None => Reply::Error { message: format!("no display {output:?}") },
                }
            }
            Request::InputDevices => Reply::InputDevices { devices: self.backend_data.input_devices() },
            Request::Keyboards => {
                let all = self.backend_data.keyboards();
                Reply::Keyboards {
                    asus_display_key: self.asus_rows.has_asus(),
                    fn_row: all.iter().filter(|(_, row)| *row).map(|(n, _)| n.clone()).collect(),
                    names: all.into_iter().map(|(n, _)| n).collect(),
                }
            }
            Request::Gpus => {
                let now = self.backend_data.render_node();
                let priorities = self.backend_data.queue_priorities();
                let gpus = olo_system::gpus::list_cached()
                    .into_iter()
                    .map(|g| olo_protocol::GpuInfo {
                        rendering: now.is_some() && (g.render == now || g.card == now),
                        queue_priority: priorities.iter().find(|(card, _)| Some(card) == g.card.as_ref()).map(|(_, highest)| *highest),
                        scanout_only: g.scanout_only,
                        pci: g.pci,
                        name: g.name,
                        driver: g.driver,
                        boot: g.boot,
                        connectors: g.connectors,
                    })
                    .collect();
                Reply::Gpus { gpus }
            }
            Request::PowerStatus => Reply::Power { status: self.power_status() },
            Request::HeldModifiers => {
                let m = self.seat.get_keyboard().map(|k| k.modifier_state()).unwrap_or_default();
                Reply::HeldModifiers { ctrl: m.ctrl, alt: m.alt, shift: m.shift, logo: m.logo }
            }
            Request::Lock => {
                self.lock_screen();
                Reply::Ok
            }
            Request::SetShowing { clicks, keys, pointer_size, smooth_pointer, zoom } => {
                crate::showing::set(clicks, keys);
                crate::showing::set_pointer(pointer_size, smooth_pointer);
                crate::zoom::set_follow(Some(zoom));
                // (Captures draw the pointer anew.)
                self.backend_data.wake(None);
                Reply::Ok
            }
            Request::ZoomTo { rect, display } => {
                let at = self.pointer.current_location();
                let output = match display {
                    Some(name) => self.space.outputs().find(|o| o.name() == name).cloned(),
                    None => self.space.output_under(at).next().or_else(|| self.space.outputs().next()).cloned(),
                };
                match output.and_then(|o| self.space.output_geometry(&o).map(|g| (o, g))) {
                    Some((o, g)) => {
                        crate::zoom::to(&o.name(), rect, g.size.to_f64());
                        self.backend_data.wake(None);
                        Reply::Ok
                    }
                    None => Reply::Error { message: "no such display".into() },
                }
            }
            Request::Caption { text, seconds } => {
                // The displays look again as it fades and when it ends.
                if let Some(after) = crate::showing::caption(text, seconds) {
                    use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
                    let _ = self.handle.insert_source(Timer::from_duration(after), |_, _, state| {
                        state.backend_data.wake(None);
                        TimeoutAction::Drop
                    });
                }
                self.backend_data.wake(None);
                Reply::Ok
            }
            Request::PointerDisplay => {
                let at = self.pointer.current_location();
                Reply::Display { name: self.space.output_under(at).next().or_else(|| self.space.outputs().next()).map(|o| o.name()) }
            }
            Request::Countdown { n } => {
                let at = self.pointer.current_location();
                if let Some(o) = self.space.output_under(at).next().or_else(|| self.space.outputs().next()).cloned() {
                    crate::showing::countdown(&o, n);
                }
                self.backend_data.wake(None);
                Reply::Ok
            }
            Request::Rescue { on } => {
                if on {
                    self.enter_rescue();
                } else {
                    self.leave_rescue();
                }
                Reply::Ok
            }
            Request::KeepAwake { why } => {
                self.keep_awake(conn, why);
                Reply::Ok
            }
            Request::GrabKeys { keys } => self.grab_keys(conn, keys),
            Request::SetRecordingOptions { options } => {
                let mut settings = self.rescue.as_ref().map_or(&self.settings, |r| &r.real).clone();
                settings.screen_recording = options;
                self.set_settings(settings);
                Reply::Ok
            }
            Request::SetVideoOptions { options } => {
                let mut settings = self.rescue.as_ref().map_or(&self.settings, |r| &r.real).clone();
                settings.video = options;
                self.set_settings(settings);
                Reply::Ok
            }
            Request::SetChromeChoice { use_installed } => match self.set_chrome_choice(use_installed) {
                Ok(()) => Reply::Ok,
                Err(e) => {
                    tracing::warn!("could not save Chrome choice: {e}");
                    Reply::Error { message: "Could not save the Chrome choice.".into() }
                }
            },
            Request::SetPowerMode { mode } => match self.select_power_mode(mode) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::SetCaffeinated { on, minutes, lid } => {
                self.set_caffeinated(on, minutes, lid);
                Reply::Ok
            }
            Request::SetAutoApprove { minutes, password } => match self.set_auto_approve(minutes, password, conn.clone()) {
                Some(reply) => reply,
                None => return None,
            },
            Request::ApproveOnePasswordUnlock { cookie } => return self.approve_unlock(conn, &cookie.0),
            Request::AutoApproveSecret => self.auto_approve_secret(&conn),
            Request::RemoteControl { session, devices } => match conn.peer_pid().filter(|_| conn.peer_is_ours("olo-portal")) {
                Some(pid) => {
                    self.remote_grant(pid, session, devices);
                    Reply::Ok
                }
                None => {
                    warn!(by = %conn.peer(), "asked to let a program control the computer: refused");
                    Reply::Error { message: "Only Olo's portal can let a program control the computer.".into() }
                }
            },
            Request::RemoteControlEnd { session } => {
                if conn.peer_is_ours("olo-portal") {
                    self.remote_end(&session);
                }
                Reply::Ok
            }
            Request::SetBrightness { level } => {
                self.set_brightness(level);
                Reply::Ok
            }
            Request::SetKeyboardBacklight { level } => {
                self.set_keyboard_backlight(level);
                Reply::Ok
            }
            Request::PlugDisplay { name, plugged } => match self.plug_display(&name, plugged) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::IdentifyOutputs => {
                for info in self.output_infos() {
                    if let Some(o) = self.space.outputs().find(|o| o.name() == info.name) {
                        let detail = match &info.current_mode {
                            Some(m) => format!("{} · {} × {}", info.name, m.width, m.height),
                            None => info.name.clone(),
                        };
                        crate::identify::show(o, &info.display_name(), &detail);
                    }
                }
                Reply::Ok
            }
            Request::ConfigureOutput { name, config } => match self.configure_output(&name, config) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::TileWith { id, with } => match (self.window_by_id(id), self.window_by_id(with)) {
                (Some(w), Some(other)) if id != with => {
                    self.tile_with(&w, &other);
                    Reply::Ok
                }
                (Some(_), Some(_)) => Reply::Error { message: "a window can't be tiled with itself".into() },
                _ => Reply::Error { message: "no such window".into() },
            },
            Request::RunShortcut { id, window, output } => match olo_protocol::shortcuts::by_id(&id) {
                Some(info) => {
                    if let Some(name) = output.filter(|_| window.is_none() && info.uses_opening_output()) {
                        // Closing the Palette can restore focus on another display.
                        // If the original display went away, leave that one alone.
                        let output = self.space.outputs().find(|o| o.name() == name).cloned();
                        if let Some(output) = output {
                            self.run_shortcut_at(info.action, None, Some(output));
                        }
                    } else {
                        match window.map(|w| self.window_by_id(w).filter(smithay::utils::IsAlive::alive)) {
                            // The Palette names its original window even for global
                            // actions like Lock. Refuse a stale ID only if the action
                            // would use a different window or display in its place.
                            Some(None)
                                if info.acts_on_window()
                                    || info.uses_opening_output()
                                    || matches!(info.action, olo_protocol::Shortcut::ScreenshotWindow | olo_protocol::Shortcut::CascadeOthers | olo_protocol::Shortcut::FanOutOthers) =>
                            {
                                return Some(not_found());
                            }
                            target => self.run_shortcut(info.action, target.flatten()),
                        }
                    }
                    Reply::Ok
                }
                None => Reply::Error { message: format!("no shortcut {id:?}") },
            },
            Request::RecordShortcut { on } => {
                self.record_shortcut(on);
                Reply::Ok
            }
            Request::SetOutputBrightness { name, level } => match self.set_output_brightness(&name, level) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::GetSettings => Reply::Settings { settings: self.told_settings() },
            Request::CommandKeys => Reply::CommandKeys { keys: self.keymap.command_keys().map(|(keys, i)| (self.commands[i].name.clone(), keys.to_string())).collect() },
            Request::Commands => Reply::Commands { commands: self.commands.clone() },
            Request::SetCommands { commands } => match self.set_commands(commands, conn.clone()) {
                Ok(()) => return None,
                Err(message) => Reply::Error { message },
            },
            Request::Looks => Reply::Looks {
                themes: olo_protocol::LookInfo::all(&self.settings.appearance),
                icon_sets: olo_protocol::IconSetInfo::all(),
                roles: olo_protocol::RoleInfo::all(),
                palette: (*crate::theme::palette()).clone(),
            },
            Request::Palette { theme, mode } => {
                let a = &self.settings.appearance;
                Reply::Palette { palette: a.palette_of(theme.as_deref().unwrap_or(&a.look), mode.unwrap_or(a.effective_theme)) }
            }
            Request::Hints => Reply::Hints { hints: self.hints.infos() },
            Request::Accents => Reply::Accents { accents: self.accents_info() },
            Request::Overview { show, app } => {
                match show {
                    Some(true) => match app {
                        Some(app) => self.open_app_overview(app),
                        None => self.open_overview(),
                    },
                    Some(false) => self.close_overview(None),
                    None => {}
                }
                Reply::Overview { overview: self.overview_info() }
            }
            Request::Snap => Reply::Snap { snap: self.snap_info() },
            Request::Chord { first } => Reply::Chord { chord: self.chord_info(first.as_deref()) },
            Request::SetSettings { settings } => return self.save_pager_edit(settings, conn),
            Request::Synthetic { events } => {
                // (What a connection that owns its input has down after
                // this: `Request::OwnInput`. Nothing is looked up or
                // kept while nobody does, and the seat is asked only
                // for an owner's own press of something new to it.)
                let mut refused = false;
                // (A press for one window where another is: what's there.
                // What came after it in the batch went with it, but for
                // letting go of what's down: a key or a button pressed
                // before it, never left down.)
                let mut sift = Sift::default();
                let mut full = false;
                for e in events {
                    let held = self.ipc.put_down.of(conn).to_vec();
                    if !sift.admit(&e, &held, |window| self.pointer_misses(window)) {
                        continue;
                    }
                    // (A press it couldn't be kept as holding isn't made.)
                    if !self.ipc.put_down.room_for(conn, &e) {
                        full = true;
                        continue;
                    }
                    if !self.ipc.owned_input.is_empty() {
                        let sender = self.ipc.owned_input.iter().position(|(who, _)| Rc::ptr_eq(who, conn));
                        let seat = &self.seat;
                        let seat_down = || match &e {
                            olo_protocol::SyntheticEvent::Key { key, pressed: true } => {
                                key.checked_add(8).is_some_and(|code| seat.get_keyboard().is_some_and(|k| k.pressed_keys().iter().any(|c| c.raw() == code)))
                            }
                            _ => false,
                        };
                        if !owners_after(&mut self.ipc.owned_input, sender, &e, seat_down) {
                            refused = true;
                            continue;
                        }
                    }
                    // (Kept as made only once it was: a finger put down by a
                    // window that has gone wasn't, and kept, it was down on
                    // the list with nothing down on the seat.)
                    let what = e.clone();
                    let hand = self.hand_of(conn);
                    if self.synthetic_input_by(e, hand) {
                        self.ipc.put_down.made(conn, &what);
                    }
                }
                if let Some(message) = sift.missed {
                    Reply::Error { message }
                } else if full {
                    Reply::Error { message: format!("a connection holds no more than {OWNED_MOST} keys, buttons and fingers at once: not pressed") }
                } else if refused {
                    Reply::Error { message: format!("a connection that owns its input holds no more than {OWNED_MOST} keys and buttons at once: not pressed") }
                } else {
                    Reply::Ok
                }
            }
            Request::OwnInput => {
                if !self.ipc.owned_input.iter().any(|(who, _)| Rc::ptr_eq(who, conn)) {
                    self.ipc.owned_input.push((conn.clone(), Vec::new()));
                }
                Reply::Ok
            }
            Request::InsertText { text } => return self.insert_text(text, conn),
            Request::ScreenFillBegin { window } => self.screen_fill_begin(window),
            Request::ScreenFillReady { guard } => self.screen_fill_ready(&guard),
            Request::ScreenFillChunk { guard, mut text } => self.screen_fill_chunk(&guard, &mut text),
            Request::ScreenFillEnd { guard } => self.screen_fill_end(&guard),
            Request::PressKeys { keys } => return self.press_keys(keys, conn),
            Request::StartScreenSaver => {
                self.start_screen_saver(true);
                Reply::Ok
            }
            Request::Screenshot { path, output, window, border, pointer, format, as_shown } => {
                let shot = crate::screenshot::Shot { path: PathBuf::from(path), conn: Some(conn.clone()), output, window, border, pointer, format, as_shown, withdrawn: None };
                match self.request_screenshot(shot) {
                    Ok(()) => return None,
                    Err(message) => Reply::Error { message },
                }
            }
            Request::Record { path, frames, output } => {
                self.ipc.recording = Some(crate::screenshot::Recording::start(PathBuf::from(path), frames, output));
                Reply::Ok
            }
            Request::Timings { quiet } => {
                let mut timings = self.take_timings(quiet);
                let us = |d: std::time::Duration| d.as_micros() as u64;
                timings.felt = self
                    .felt
                    .kept()
                    .map(|t| olo_protocol::FeltTaken {
                        what: match t.what {
                            crate::felt::What::Key => "key".into(),
                            crate::felt::What::Click => "click".into(),
                        },
                        app: t.app.clone(),
                        to_here_us: t.to_here.map(us),
                        to_draw_us: us(t.to_draw),
                        to_show_us: us(t.to_show),
                    })
                    .collect();
                Reply::Timings { timings }
            }
            Request::HoldLoop { ms } => {
                if std::env::var_os("OLO_TEST_SEAT").is_none() {
                    Reply::Error { message: "only a test app_server (OLO_TEST_SEAT) holds its loop".into() }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(ms.min(2000) as u64));
                    Reply::Ok
                }
            }
            Request::Frames => {
                let mut touch = self.backend_data.touch_health();
                crate::touch_health::scheduling(&mut touch);
                let kind = crate::touch_filter::kind_among(&self.backend_data.input_devices());
                if touch.model {
                    let model = kind.and_then(|k| crate::touch_filter::model_in_use(&self.settings.touchpad.filter, k));
                    touch.model = model.is_some();
                    if let Some(m) = model {
                        (touch.trained, touch.contacts, touch.palms_caught, touch.fingers_lost) = (m.trained, m.contacts, m.palms_caught, m.fingers_lost);
                    }
                }
                Reply::Frames {
                    displays: self.backend_data.frames(),
                    capture: crate::frames::capture(),
                    pointer: self.pointer_track.health(),
                    touch,
                    inputs: self.input_counts.activity(std::time::Instant::now()),
                    wheel: self.last_wheel.as_ref().map(|(n, at)| olo_protocol::WheelNotch { ago_ms: at.elapsed().as_millis() as u64, ..n.clone() }),
                }
            }
            Request::PointerTrace { output } => Reply::PointerTrace { frames: self.backend_data.pointer_trace(&output) },
            Request::CaptureDrops { on } => {
                crate::frames::set_capture(on);
                if on {
                    // (What held the loop goes in each drop's record.)
                    self.timings.watch_quietly();
                }
                tracing::info!(on, "capturing dropped frames");
                Reply::Ok
            }
            Request::SetResting { on } => {
                crate::render::set_rests(on);
                info!(?on, "displays resting");
                Reply::Ok
            }
            Request::Quit => {
                self.running.store(false, std::sync::atomic::Ordering::SeqCst);
                Reply::Ok
            }
        })
    }
}

fn inherited_ipc_socket() -> Option<UnixListener> {
    use std::os::fd::FromRawFd;
    let fd: i32 = std::env::var("OLO_IPC_FD").ok()?.parse().ok()?;
    // SAFETY: olo-session passes this fd to us alone.
    let listener = unsafe { UnixListener::from_raw_fd(fd) };
    crate::set_cloexec(fd);
    // SAFETY: called during single-threaded start-up.
    unsafe { std::env::remove_var("OLO_IPC_FD") };
    Some(listener)
}

#[cfg(test)]
mod sift_tests {
    use std::rc::Rc;

    use olo_protocol::SyntheticEvent as S;

    use super::{Conn, Down, PutDown, Sift};

    /// One frame, one place: a window named twice, or two tabs of one
    /// group, is refused; windows apart are not.
    #[test]
    fn one_frame_is_given_one_place() {
        use super::{Frameish::*, asked_twice};
        assert_eq!(asked_twice(&[(Window(1), 1), (Window(2), 2)]), None);
        assert_eq!(asked_twice(&[(Window(1), 1), (Window(1), 1)]), Some((1, 1)), "a window twice");
        assert_eq!(asked_twice(&[(Group(7), 3), (Window(1), 1), (Group(7), 4)]), Some((3, 4)), "two tabs of one group");
        assert_eq!(asked_twice(&[(Group(7), 3), (Group(8), 4)]), None, "two groups");
    }

    /// A batch as the request makes it: each event sifted against what its
    /// sender has down, with room to keep it, the made ones kept
    /// (`PutDown`). What was made.
    fn run(put_down: &mut PutDown, conn: &Rc<Conn>, events: &[S], over: u64) -> (Vec<S>, Option<String>) {
        let mut sift = Sift::default();
        let mut made = Vec::new();
        for e in events {
            let held = put_down.of(conn).to_vec();
            if sift.admit(e, &held, |window| (window != over).then(|| format!("window {over}"))) && put_down.room_for(conn, e) {
                put_down.made(conn, e);
                made.push(e.clone());
            }
        }
        (made, sift.missed)
    }

    /// One sender holds a thing at a time: a second's press of Shift takes
    /// it from the first, which, once refused, can't let go of it; a button
    /// let go named for another window retires its press (the seat has one
    /// button); and a sender holding the most it may can't press one thing
    /// more, though it may press again what it holds and let anything go
    /// (Astra's review, 2026-11-29).
    #[test]
    fn one_sender_holds_a_thing_and_its_letting_go_retires_it() {
        let mut put_down = PutDown::default();
        let (one, two) = (conn(), conn());
        run(&mut put_down, &one, &[S::Key { key: 42, pressed: true }], 5);
        run(&mut put_down, &two, &[S::Key { key: 42, pressed: true }], 5);
        assert!(put_down.of(&one).is_empty(), "taken by the second: {:?}", put_down.of(&one));
        assert_eq!(put_down.of(&two), [Down::Key(42)]);
        let (made, missed) = run(&mut put_down, &one, &[S::ButtonOn { window: 6, button: 272, pressed: true }, S::Key { key: 42, pressed: false }], 5);
        assert!(missed.is_some() && made.is_empty(), "refused, and its Shift let go of nothing: {made:?}");
        assert_eq!(put_down.of(&two), [Down::Key(42)], "still the second's");
        run(&mut put_down, &one, &[S::ButtonOn { window: 5, button: 272, pressed: true }], 5);
        run(&mut put_down, &one, &[S::ButtonOn { window: 6, button: 272, pressed: false }], 5);
        assert!(put_down.of(&one).is_empty(), "the button up, its press retired: {:?}", put_down.of(&one));
        let mut full = PutDown::default();
        for k in 0..super::OWNED_MOST as u32 {
            full.made(&one, &S::Key { key: 1000 + k, pressed: true });
        }
        assert!(!full.room_for(&one, &S::Key { key: 9, pressed: true }), "one thing more: no room, so not made");
        assert!(full.room_for(&one, &S::Key { key: 1000, pressed: true }), "one it holds: as before");
        assert!(full.room_for(&one, &S::Key { key: 9, pressed: false }), "letting go: always");
        assert!(full.room_for(&two, &S::Key { key: 9, pressed: true }), "another sender: its own room");
    }

    fn conn() -> Rc<Conn> {
        Conn::test_pair().0
    }

    /// A named press where its window is: made, and its letting go, even
    /// with the pointer gone elsewhere since (it was dropped, and the
    /// button stayed down). A named press where another window is:
    /// refused, and after it only the letting go of what this sender put
    /// down: a key it pressed before, a finger it put down, an earlier
    /// press named for the window it was over (not the refused press's
    /// own letting go, not a key whose press was skipped).
    #[test]
    fn a_named_press_and_what_comes_after_it() {
        let mut put_down = PutDown::default();
        let a = conn();
        let (made, missed) = run(&mut put_down, &a, &[S::ButtonOn { window: 5, button: 272, pressed: true }], 5);
        assert_eq!((made.len(), missed), (1, None));
        // (Its letting go where the pointer is over window 6 now.)
        let (made, _) = run(&mut put_down, &a, &[S::ButtonOn { window: 5, button: 272, pressed: false }], 6);
        assert_eq!(made.len(), 1, "its letting go");
        assert!(put_down.of(&a).is_empty());

        let finger = S::Touch { slot: 0, phase: olo_protocol::TouchPhase::Down, x: 1.0, y: 1.0, window: None };
        let lift = S::Touch { slot: 0, phase: olo_protocol::TouchPhase::Up, x: 1.0, y: 1.0, window: None };
        let events = [
            S::Key { key: 29, pressed: true },
            finger.clone(),
            S::ButtonOn { window: 5, button: 272, pressed: true },
            S::ButtonOn { window: 7, button: 272, pressed: true },
            S::ButtonOn { window: 7, button: 272, pressed: false },
            S::Key { key: 30, pressed: true },
            S::Key { key: 30, pressed: false },
            S::ButtonOn { window: 5, button: 272, pressed: false },
            lift.clone(),
            S::Key { key: 29, pressed: false },
        ];
        let (made, missed) = run(&mut put_down, &a, &events, 5);
        assert!(missed.as_deref().is_some_and(|m| m.contains("window 5")), "{missed:?}");
        assert_eq!(
            made,
            vec![
                S::Key { key: 29, pressed: true },
                finger,
                S::ButtonOn { window: 5, button: 272, pressed: true },
                S::ButtonOn { window: 5, button: 272, pressed: false },
                lift,
                S::Key { key: 29, pressed: false }
            ],
            "after the refusal: the letting go of its own press on window 5, its finger and its key, nothing else"
        );
        assert!(put_down.of(&a).is_empty(), "all let go");
    }

    /// After a refusal, a connection doesn't let go of what another holds
    /// (its Shift, a drag's button), in this request or a later one; it
    /// may let go of what it put down itself in an earlier request.
    #[test]
    fn a_refused_press_lets_go_only_of_its_senders_own() {
        let mut put_down = PutDown::default();
        let (one, two) = (conn(), conn());
        // (One holds Shift and a button; two's press is refused, then it
        // asks for Shift and the button to be let go.)
        run(&mut put_down, &one, &[S::Key { key: 42, pressed: true }, S::Button { button: 272, pressed: true }], 5);
        let (made, missed) = run(
            &mut put_down,
            &two,
            &[S::ButtonOn { window: 5, button: 273, pressed: true }, S::Key { key: 42, pressed: true }, S::Key { key: 42, pressed: false }, S::Button { button: 272, pressed: false }],
            6,
        );
        assert!(missed.is_some() && made.is_empty(), "nothing of one's let go by two: {made:?}");
        assert_eq!(put_down.of(&one), [Down::Key(42), Down::Button(272)]);
        // (One, refused in a later request, lets go of its own.)
        let (made, _) = run(&mut put_down, &one, &[S::ButtonOn { window: 5, button: 273, pressed: true }, S::Key { key: 42, pressed: false }, S::Button { button: 272, pressed: false }], 6);
        assert_eq!(made, vec![S::Key { key: 42, pressed: false }, S::Button { button: 272, pressed: false }]);
        assert!(put_down.of(&one).is_empty());
        // (Two letting go of a press of one's, with nothing refused, is
        // made, and it's up for both: `tsession down` and `up` are two
        // connections.)
        run(&mut put_down, &one, &[S::Button { button: 272, pressed: true }], 5);
        let (made, _) = run(&mut put_down, &two, &[S::Button { button: 272, pressed: false }], 5);
        assert_eq!(made.len(), 1);
        assert!(put_down.of(&one).is_empty(), "let go, it's no longer one's");
        // (A connection that ends leaves what it put down where it is.)
        run(&mut put_down, &one, &[S::Key { key: 56, pressed: true }], 5);
        put_down.closed(&one);
        assert!(put_down.of(&one).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_protocol::WindowInfo;
    use std::io::{BufRead, BufReader};

    fn window(id: u64, pid: i32, title: &str, workspace: u32, focused: bool) -> WindowInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "app_id": "a", "title": title, "pid": pid, "workspace": workspace, "minimized": false, "focused": focused,
        }))
        .unwrap()
    }

    #[test]
    fn another_power_subscriber_sees_approval_end_without_the_reason() {
        let mut ipc = IpcState::default();
        let (conn, peer) = Conn::test_pair();
        peer.set_nonblocking(true).unwrap();
        ipc.subscribe(&conn, Some(vec![EventKind::Power]));
        let status = olo_protocol::PowerStatus { auto_approve_rejected: true, ..Default::default() };
        ipc.broadcast(Event::PowerChanged { status });
        let mut line = String::new();
        BufReader::new(peer).read_line(&mut line).unwrap();
        let Reply::Event { event: Event::PowerChanged { status } } = serde_json::from_str(&line).unwrap() else { panic!("missing power change") };
        assert!(status.auto_approve_until.is_none() && !status.auto_approve_rejected);
    }

    /// What each kind of subscriber is sent as windows change: everything
    /// for `Windows`, our own only when they move for `OwnWindows`, the
    /// focused one only when the focus moves for `Focus`.
    #[test]
    fn subscribers_get_only_what_they_asked_for() {
        let me = std::process::id() as i32;
        let mut ipc = IpcState::default();
        let mut readers = Vec::new();
        for kinds in [None, Some(vec![EventKind::OwnWindows]), Some(vec![EventKind::Focus]), Some(vec![EventKind::Settings])] {
            let (ours, theirs) = UnixStream::pair().unwrap();
            theirs.set_nonblocking(true).unwrap();
            ipc.subscribe(
                &Rc::new(Conn {
                    stream: ours,
                    dead: RefCell::new(false),
                    tabs: RefCell::default(),
                    launch: RefCell::default(),
                    #[cfg(test)]
                    peer: std::cell::Cell::new(None),
                    #[cfg(test)]
                    ours: std::cell::Cell::new(None),
                }),
                kinds,
            );
            readers.push(BufReader::new(theirs));
        }
        let mut sent = |ipc: &mut IpcState, windows: Vec<WindowInfo>| -> Vec<Option<Vec<u64>>> {
            ipc.broadcast(Event::WindowsChanged { windows });
            readers
                .iter_mut()
                .map(|r| {
                    let mut line = String::new();
                    r.read_line(&mut line).ok().filter(|n| *n > 0)?;
                    match serde_json::from_str(&line).unwrap() {
                        Reply::Event { event: Event::WindowsChanged { windows } } => Some(windows.iter().map(|w| w.id).collect()),
                        other => panic!("{other:?}"),
                    }
                })
                .collect()
        };
        let all = |a: &str, ws: u32, f: u64| vec![window(1, me, a, ws, f == 1), window(2, me + 1, "theirs", 0, f == 2)];
        assert_eq!(sent(&mut ipc, all("a", 0, 2)), [Some(vec![1, 2]), Some(vec![1]), Some(vec![2]), None]);
        // A title changes: only the subscriber to everything hears.
        assert_eq!(sent(&mut ipc, all("b", 0, 2)), [Some(vec![1, 2]), None, None, None]);
        // Ours moves to another workspace.
        assert_eq!(sent(&mut ipc, all("b", 1, 2)), [Some(vec![1, 2]), Some(vec![1]), None, None]);
        // The focus moves to ours.
        assert_eq!(sent(&mut ipc, all("b", 1, 1)), [Some(vec![1, 2]), None, Some(vec![1]), None]);
    }
}

#[cfg(test)]
mod owned_input_tests {
    use super::{HeldInput, OWNED_MOST, owners_after};
    use olo_protocol::{SyntheticEvent as S, TouchPhase};

    /// What the connections that own their input have down after each
    /// event, and what lets each go (`Request::OwnInput`).
    #[test]
    fn what_an_owner_holds() {
        // Two owners, `0` and `1`; `None` is a connection that owns nothing. The seat says no key is down
        // unless the case says so.
        let mut owners = vec![((), Vec::new()), ((), Vec::new())];
        let send = |owners: &mut Vec<((), Vec<HeldInput>)>, who: Option<usize>, events: &[S]| events.iter().all(|e| owners_after(owners, who, e, || false));
        send(&mut owners, Some(0), &[S::Key { key: 42, pressed: true }, S::Key { key: 30, pressed: true }, S::Key { key: 30, pressed: false }, S::Move { x: 1.0, y: 2.0 }]);
        assert_eq!(owners[0].1, [HeldInput::Key(42)]);
        // Let go and pressed again: down. Pressed twice: held once.
        send(&mut owners, Some(0), &[S::Key { key: 42, pressed: false }, S::Key { key: 42, pressed: true }, S::Key { key: 42, pressed: true }]);
        assert_eq!(owners[0].1, [HeldInput::Key(42)]);
        send(&mut owners, Some(0), &[S::Button { button: 0x110, pressed: true }, S::Keysym { keysym: 0xffe1, pressed: true }, S::Wheel { dx: 0, dy: 1 }]);
        assert_eq!(owners[0].1, [HeldInput::Key(42), HeldInput::Button(0x110), HeldInput::Keysym(0xffe1)]);
        // A finger on a touch screen is not kept (lifting it for a connection that has gone can click).
        send(&mut owners, Some(0), &[S::Touch { slot: 2, phase: TouchPhase::Down, x: 5.0, y: 5.0, window: None }]);
        assert_eq!(owners[0].1.len(), 3);
        // A key that was down already by a hand that owns nothing when it pressed it (the person's own
        // Shift, held on the keyboard) is not its own. One it holds already stays its own, the seat not asked.
        assert!(owners_after(&mut owners, Some(0), &S::Key { key: 29, pressed: true }, || true));
        assert!(!owners[0].1.contains(&HeldInput::Key(29)));
        assert!(owners_after(&mut owners, Some(0), &S::Key { key: 42, pressed: true }, || panic!("asked of a key it holds")));
        assert!(owners[0].1.contains(&HeldInput::Key(42)));
        // Another owner's press of what the first holds: the second has it now (and the seat, which would
        // say it is down, is not what decides), so that it is let go when the second ends, whichever ends
        // first. Both lost it, and it stayed down for good (the confirming review).
        assert!(owners_after(&mut owners, Some(1), &S::Key { key: 42, pressed: true }, || panic!("asked of a key an owner holds")));
        assert!(!owners[0].1.contains(&HeldInput::Key(42)) && owners[1].1 == [HeldInput::Key(42)]);
        // A connection that owns nothing: its letting go, or its press, takes the thing from whoever had it,
        // and nothing of it is kept or asked.
        assert!(owners_after(&mut owners, None, &S::Key { key: 42, pressed: false }, || panic!("asked for a plain sender")));
        assert!(owners_after(&mut owners, None, &S::Button { button: 0x110, pressed: true }, || panic!("asked for a plain sender")));
        assert_eq!((&owners[0].1[..], owners[1].1.len()), (&[HeldInput::Keysym(0xffe1)][..], 0));
        // Each is let go by its own event.
        let let_go: Vec<S> = owners[0].1.iter().rev().map(|h| h.release()).collect();
        send(&mut owners, Some(0), &let_go);
        assert!(owners[0].1.is_empty(), "{owners:?}");
        // No more than a keyboard's worth is kept, and one more is not pressed: pressed and not kept, it
        // was down with nobody to let it go.
        assert!((0..OWNED_MOST as u32).all(|key| owners_after(&mut owners, Some(0), &S::Key { key, pressed: true }, || false)));
        assert!(!owners_after(&mut owners, Some(0), &S::Key { key: 5000, pressed: true }, || false));
        assert_eq!(owners[0].1.len(), OWNED_MOST);
        // (Not one another owner holds, taken over, either; nor is the other's claim lost by the refusal.)
        send(&mut owners, Some(1), &[S::Key { key: 6000, pressed: true }]);
        assert!(!owners_after(&mut owners, Some(0), &S::Key { key: 6000, pressed: true }, || true));
        assert_eq!(owners[1].1, [HeldInput::Key(6000)]);
        // (One it holds already, and one down by another hand, are still taken: nothing more to keep.)
        assert!(owners_after(&mut owners, Some(0), &S::Key { key: 7, pressed: true }, || false));
        assert!(owners_after(&mut owners, Some(0), &S::Key { key: 7000, pressed: true }, || true));
    }
}
