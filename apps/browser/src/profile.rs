//! A profile owns its Hub. Window loopers can move tabs between one
//! another without giving a page access to another profile's process.

use crate::{Msg, next_id, session::Store};
use olo_browser_engine::{Action, Change, Command, Engine, Event, Frame, Identity, Launch, Viewport};
use olo_kit::{ExternalBuffer, ExternalFrame, ExternalMemory, ExternalPlane, Messenger};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

struct Running {
    generation: u64,
    engine: Engine,
}

#[derive(Default)]
struct Routes {
    windows: HashMap<u64, Messenger<Msg>>,
    leaving: HashSet<u64>,
    players: HashMap<u64, Messenger<Msg>>,
    active: Option<u64>,
}

/// A screen has its own history, engine data and permission decisions.
/// Keep the directory chosen at launch even if the window later moves.
pub struct Home {
    pub root: PathBuf,
    pub agent: bool,
}

impl Home {
    pub fn current() -> io::Result<Self> {
        let Some(name) = std::env::var_os("OLO_SCREEN").filter(|n| !n.is_empty()) else {
            return Ok(Self { root: olo_xdg::data_dir().join("Browser"), agent: false });
        };
        let valid = name.to_str().is_some_and(|s| s.len() <= 40 && s.as_bytes()[0].is_ascii_alphanumeric() && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')));
        if !valid {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid Agent Screen name"));
        }
        let screen = olo_xdg::screens_state_dir().join(name);
        let root = screen.join("browser");
        for dir in [&screen, &root, &root.join("Profile")] {
            match dir.symlink_metadata() {
                Ok(m) if !m.is_dir() => return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid Agent Screen folder")),
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(Self { root, agent: true })
    }
}

pub struct Profile {
    directory: PathBuf,
    pub number: u64,
    pub watch: Arc<crate::watchdog::Watch>,
    pub private: bool,
    pub store: Option<Store>,
    pub recent: crate::passwords::Recent,
    pub hub: AtomicU32,
    pub gpu: AtomicBool,
    pub high_resolution: AtomicBool,
    pub agent: bool,
    #[cfg(any(debug_assertions, feature = "development"))]
    pub trace: crate::trace::Trace,
    pub transfers: crate::downloads::Transfers,
    engine: Mutex<Option<Running>>,
    routes: Mutex<Routes>,
}

pub struct Presentation {
    pub viewport: Viewport,
    pub frame: ExternalFrame,
    #[cfg(any(debug_assertions, feature = "development"))]
    pub ticket: Option<crate::trace::Ticket>,
}

static INSTALLED: OnceLock<PathBuf> = OnceLock::new();

/// Hold the version directory even before the first tab needs a worker.
/// Each worker also takes its own lock and verifies all signed files.
pub fn pin_engine() -> Option<File> {
    let root = olo_browser_engine::package::running_version()?;
    let directory = INSTALLED.get_or_init(|| root);
    let reader = File::open(directory).ok()?;
    reader.try_lock_shared().ok()?;
    Some(reader)
}

pub fn engine_directory() -> PathBuf {
    if let Some(installed) = INSTALLED.get() {
        return installed.clone();
    }
    std::env::var_os("OLO_BROWSER_ENGINE").map(PathBuf::from).unwrap_or_else(|| olo_xdg::data_dir().join("Browser/Engine/Current"))
}

impl Profile {
    pub fn new(private: bool, home: &Home, store: Option<Store>, watch: Arc<crate::watchdog::Watch>) -> Arc<Self> {
        assert!(!private || store.is_none());
        Arc::new(Self {
            number: next_id(),
            watch,
            private,
            agent: home.agent,
            #[cfg(any(debug_assertions, feature = "development"))]
            trace: crate::trace::Trace::open(private, home.agent),
            directory: if private { olo_xdg::runtime_dir() } else { home.root.join("Profile") },
            store,
            recent: Default::default(),
            transfers: Default::default(),
            hub: AtomicU32::new(0),
            gpu: AtomicBool::new(false),
            high_resolution: AtomicBool::new(false),
            engine: Mutex::default(),
            routes: Mutex::default(),
        })
    }

    pub fn register(&self, window: u64, target: Messenger<Msg>) {
        let mut routes = self.routes.lock().unwrap();
        routes.windows.insert(window, target);
        routes.active = Some(window);
    }

    pub fn register_player(&self, window: u64, target: Messenger<Msg>) {
        self.routes.lock().unwrap().players.insert(window, target);
    }

    pub fn unregister_player(&self, window: u64) {
        self.routes.lock().unwrap().players.remove(&window);
    }

    pub fn pending_downloads(&self) -> Vec<u64> {
        self.transfers.snapshot().values().filter(|item| item.status <= 1).map(|item| item.download).collect()
    }

    // Two window loopers can finish their page checks together. Count a
    // window as gone as soon as it agrees to leave. Only the last one
    // can stop the profile's downloads, and only those shown at approval.
    pub fn finish_window(&self, window: u64, approved: &[u64]) -> Result<(), Vec<u64>> {
        let mut routes = self.routes.lock().unwrap();
        let last = routes.windows.keys().all(|id| *id == window || routes.leaving.contains(id));
        let pending = if last { self.pending_downloads() } else { Vec::new() };
        if pending.iter().any(|id| approved.binary_search(id).is_err()) {
            return Err(pending);
        }
        routes.leaving.insert(window);
        drop(routes);
        for download in pending {
            let _ = self.send(None, 0, next_id(), Action::Cancel { download });
        }
        Ok(())
    }

    pub fn unregister(&self, window: u64) {
        let mut routes = self.routes.lock().unwrap();
        routes.windows.remove(&window);
        routes.leaving.remove(&window);
        if routes.active == Some(window) {
            routes.active = routes.windows.keys().next().copied();
        }
        if routes.windows.is_empty() {
            drop(routes);
            self.engine.lock().unwrap().take();
            self.transfers.disconnected();
            self.hub.store(0, Ordering::Release);
        }
    }

    pub fn activate(&self, window: u64) {
        self.routes.lock().unwrap().active = Some(window);
    }

    pub fn start(self: &Arc<Self>, dark: bool, check: Option<olo_browser_engine::Verification>) -> io::Result<()> {
        let mut running = self.engine.lock().unwrap();
        if running.is_some() {
            return Ok(());
        }
        let root = engine_directory();
        let profile = self.directory.clone();
        let modifiers = olo_kit::external_modifiers(u32::from_le_bytes(*b"XR24"));
        let options = Launch {
            root,
            profile,
            memory_limit_mib: 0,
            private: self.private,
            agent: self.agent,
            spelling: !self.private && !self.agent,
            dark,
            language: olo_kit::words::current().code.to_owned(),
            modifiers: modifiers.clone(),
        };
        let generation = next_id();
        let mut receiver = Receiver {
            locations: Default::default(),
            notices: Default::default(),
            spelling: Default::default(),
            owner: Arc::downgrade(self),
            generation,
            buffers: HashMap::new(),
            members: Vec::new(),
            modifiers,
        };
        let watch = self.watch.clone();
        let engine = Engine::start(options, check, move |pid| watch.attach(pid), move |event| receiver.receive(event))?;
        *running = Some(Running { generation, engine });
        Ok(())
    }

    pub fn send(&self, id: Option<Identity>, view: u64, request: u64, action: Action) -> io::Result<()> {
        if id.is_some_and(|i| i.profile != self.number) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let engine = self.engine.lock().unwrap();
        engine.as_ref().ok_or(io::ErrorKind::NotConnected)?.engine.send(Command { id, view, request, action })
    }

    pub fn reply(&self, generation: u64, action: Action) {
        let running = self.engine.lock().unwrap();
        if let Some(running) = running.as_ref().filter(|r| r.generation == generation) {
            let _ = running.engine.send(Command { id: None, view: 0, request: next_id(), action });
        }
    }

    pub fn high_resolution(&self, active: bool) {
        if self.high_resolution.swap(active, Ordering::AcqRel) != active {
            self.broadcast(|| Msg::VideoBudget);
        }
    }

    fn broadcast(&self, msg: impl Fn() -> Msg) {
        let routes = self.routes.lock().unwrap();
        for target in routes.windows.values().chain(routes.players.values()) {
            target.send(msg());
        }
    }
}

struct Receiver {
    locations: crate::location::Locations,
    notices: crate::notices::Notices,
    spelling: crate::spelling::Spelling,
    owner: Weak<Profile>,
    generation: u64,
    members: Vec<olo_browser_engine::Member>,
    modifiers: Vec<u64>,
    buffers: HashMap<(u64, i32), u64>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.video(crate::media::Event::Disconnected);
    }
}

impl Receiver {
    fn video(&self, event: crate::media::Event) -> bool {
        crate::app(crate::AppEvent::Video(self.owner.clone(), self.generation, event));
        true
    }

    fn receive(&mut self, event: Event) -> bool {
        let Some(owner) = self.owner.upgrade() else { return false };
        {
            let mut running = owner.engine.lock().unwrap();
            if running.as_ref().is_none_or(|r| r.generation != self.generation) {
                return false;
            }
            if let Change::Lost(error) = event.change {
                running.take();
                drop(running);
                owner.hub.store(0, Ordering::Release);
                owner.transfers.disconnected();
                owner.broadcast(|| Msg::DownloadsChanged(true));
                owner.broadcast(|| Msg::Lost(error.clone()));
                return false;
            }
        }
        let Event { id, view, change } = event;
        let change = match change {
            Change::GeolocationRequestPosition { item_id } | Change::GeolocationStartWatching { item_id } => {
                self.locations.start(&owner, self.generation, item_id, matches!(change, Change::GeolocationStartWatching { .. }));
                return true;
            }
            Change::GeolocationCancelPositionRequest { item_id } | Change::GeolocationStopWatching { item_id } => {
                self.locations.cancel(item_id);
                return true;
            }
            Change::NotificationShow { notification, replaces, origin, title, body, sticky } => {
                self.notices.submit(&owner, self.generation, crate::notices::Request::Show { id: notification, replaces, origin, title, body, sticky });
                return true;
            }
            Change::NotificationClose { item_id } => {
                self.notices.submit(&owner, self.generation, crate::notices::Request::Close(item_id));
                return true;
            }
            Change::SpellCheckerCheck { request_id, text } => return self.spelling.submit(self.owner.clone(), self.generation, crate::spelling::Query::Check { ticket: request_id, text }),
            Change::SpellCheckerGuesses { request_id, word } => return self.spelling.submit(self.owner.clone(), self.generation, crate::spelling::Query::Guesses { ticket: request_id, word }),
            Change::AppVideoDemand { server, sink, priority, large } => return self.video(crate::media::Event::Demand { server, sink, priority, large }),
            Change::AppVideoRetired { server, sink, token } => return self.video(crate::media::Event::Retired { server, sink, token }),
            Change::AppMediaClosed { server } => return self.video(crate::media::Event::Closed { server }),
            Change::AppMemoryActivity => {
                owner.watch.activity();
                return true;
            }
            Change::Processes { members, more } => {
                if self.members.len() + members.len() > 65536 {
                    return false;
                }
                self.members.extend(members);
                if !more {
                    owner.watch.processes(owner.number, std::mem::take(&mut self.members));
                }
                return true;
            }
            Change::Checking(percent) => {
                owner.broadcast(|| Msg::Checking(percent));
                return true;
            }
            Change::Ready { hub, gpu } => {
                owner.hub.store(hub, Ordering::Release);
                owner.gpu.store(gpu, Ordering::Release);
                owner.broadcast(|| Msg::Ready);
                return true;
            }
            Change::Download(download) => {
                let changed = owner.transfers.update(download, !owner.private && !owner.agent);
                owner.broadcast(|| Msg::DownloadsChanged(changed));
                return true;
            }
            other => other,
        };
        let route = {
            let routes = owner.routes.lock().unwrap();
            let window = match id {
                Some(id) if id.profile == owner.number => Some(id.window),
                Some(_) => return false,
                None => routes.active,
            };
            window.and_then(|w| routes.windows.get(&w).or_else(|| routes.players.get(&w))).cloned()
        };
        let Some(route) = route else {
            if let Change::PipOpen { player, .. } = change {
                let _ = owner.send(id, player, next_id(), Action::PipEnd { keep_playing: true });
            }
            if let Change::Related { token, .. } = change {
                let _ = owner.send(None, 0, next_id(), Action::ForgetRelated { token });
            }
            return true;
        };
        if let Change::ViewInspectorEvent { session, space, serial, channel, resource, payload } = change {
            if let Some(id) = id.filter(|_| !owner.private && !owner.agent) {
                let event = crate::inspector::Event::read((space, serial), &channel, resource, payload);
                route.send(Msg::Inspect(id, session, Box::new(event)));
            }
            return true;
        }
        if let Change::ViewDocumentReply { request, space, serial, frame_space, frame_serial, parent_space, parent_serial, accepted, result } = change {
            if let Some(id) = id {
                let part = crate::semantics::Part::read(request, (space, serial), (frame_space, frame_serial), (parent_space, parent_serial), accepted, result);
                route.send(Msg::DocumentReply(id, Box::new(part)));
            }
            return true;
        }
        if let (Some(id), Change::Frame(frame)) = (id, &change) {
            let memory = if frame.fourcc.is_some() { ExternalMemory::DmaBuf } else { ExternalMemory::Bitmap };
            let Change::Frame(frame) = change else { unreachable!() };
            let viewport = Viewport { width: frame.width, height: frame.height, scale: frame.scale };
            match self.frame(frame, memory, id, view, route.clone()) {
                Ok(frame) => {
                    route.send(Msg::Present(id, view, frame));
                }
                Err(_) => {
                    route.send(Msg::Rejected(id, view, memory, viewport));
                }
            }
        } else {
            route.send(Msg::Event(Box::new(Event { id, view, change })));
        }
        true
    }

    fn frame(&mut self, mut frame: Frame, memory: ExternalMemory, id: Identity, view: u64, route: Messenger<Msg>) -> io::Result<Presentation> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let viewport = Viewport { width: frame.width, height: frame.height, scale: frame.scale };
        if !(0.25..=8.).contains(&frame.scale) || frame.page == 0 || frame.installation == 0 {
            return Err(invalid());
        }
        let (fourcc, modifier) = match memory {
            ExternalMemory::Bitmap if frame.bgra == Some(true) => (u32::from_le_bytes(*b"XR24"), 0),
            ExternalMemory::DmaBuf => {
                let format = frame.fourcc.ok_or_else(invalid)?.to_le_bytes();
                let modifier = frame.modifier.ok_or_else(invalid)?;
                if !matches!(&format, b"XR24" | b"AR24") || !self.modifiers.contains(&modifier) {
                    return Err(invalid());
                }
                (u32::from_le_bytes(*b"XR24"), modifier)
            }
            _ => return Err(invalid()),
        };
        if self.buffers.len() >= 256 {
            self.buffers.retain(|(installation, _), _| *installation == frame.installation);
        }
        let key = *self.buffers.entry((frame.installation, frame.bitmap)).or_insert_with(next_id);
        #[cfg(any(debug_assertions, feature = "development"))]
        let ticket = self.owner.upgrade().and_then(|owner| owner.trace.frame(key, &frame));
        let planes = frame.planes.into_iter().zip(frame.files).map(|(plane, file)| ExternalPlane { fd: Arc::new(file), offset: plane.offset, stride: plane.stride }).collect();
        let credit = Mutex::new(frame.credit.take());
        let buffer = ExternalBuffer {
            id: key,
            width: frame.storage_width,
            height: frame.storage_height,
            fourcc,
            modifier,
            planes,
            released: Arc::new(move |_| {
                #[cfg(any(debug_assertions, feature = "development"))]
                if let Some(ticket) = ticket {
                    ticket.mark("released");
                }
                credit.lock().unwrap().take();
            }),
        };
        let reject = Arc::new(move |_| {
            #[cfg(any(debug_assertions, feature = "development"))]
            if let Some(ticket) = ticket {
                ticket.mark("rejected");
            }
            route.send(Msg::Rejected(id, view, memory, viewport));
        });
        let frame = ExternalFrame::checked(buffer, memory, [frame.width, frame.height], frame.damage, reject)?;
        #[cfg(any(debug_assertions, feature = "development"))]
        let frame = match ticket {
            Some(ticket) => frame.on_submit(move |_| ticket.mark("submitted")).on_presentation(move |outcome| ticket.presentation(outcome)),
            None => frame,
        };
        Ok(Presentation {
            viewport,
            frame,
            #[cfg(any(debug_assertions, feature = "development"))]
            ticket,
        })
    }
}
