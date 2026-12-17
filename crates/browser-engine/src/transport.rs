use crate::{Action, Change, Command, Event, Launch, package, private::Private, wire};
use rustix::net::{self, Shutdown};
use std::{
    collections::VecDeque,
    io,
    os::fd::{AsFd as _, OwnedFd},
    process::{Command as Process, Stdio},
    sync::{Arc, Condvar, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// Releasing displayed frames must still work after a burst of input.
const CAPACITY: usize = 256;
const RESERVED: usize = 32;

#[derive(Default)]
struct Pending {
    queue: VecDeque<Command>,
    closed: bool,
}

#[derive(Default)]
struct Outbox {
    state: Mutex<Pending>,
    available: Condvar,
}

impl Outbox {
    fn put(&self, command: Command) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        // If Open is still waiting on package verification, the page
        // has no renderer. Don't fetch its URL after the tab has gone.
        if matches!(command.action, Action::Destroy)
            && command.view == 0
            && command.id.is_some()
            && state.queue.iter().any(|item| item.id == command.id && matches!(item.action, Action::Open { related: None, .. }))
        {
            state.queue.retain(|item| item.id != command.id);
            return Ok(());
        }
        if let Some(last) = state.queue.back_mut()
            && last.id == command.id
            && last.view == command.view
            && match (&last.action, &command.action) {
                (Action::Pointer(a), Action::Pointer(b)) => a.kind == 2 && b.kind == 2 && a.buttons == b.buttons && a.modifiers == b.modifiers,
                (Action::Resize(_), Action::Resize(_)) => true,
                _ => false,
            }
        {
            *last = command;
            return Ok(());
        }
        let limit = if matches!(command.action, Action::Release { .. } | Action::VideoGrant { .. }) { CAPACITY + RESERVED } else { CAPACITY };
        if state.queue.len() >= limit {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        state.queue.push_back(command);
        self.available.notify_one();
        Ok(())
    }

    fn take(&self) -> Option<Command> {
        let state = self.state.lock().unwrap();
        let mut state = self.available.wait_while(state, |s| s.queue.is_empty() && !s.closed).unwrap();
        state.queue.pop_front()
    }

    fn finish(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        self.available.notify_all();
    }
}

/// One credit per accepted page frame. The compositor can reuse its storage
/// only once Stage has let it go and another frame has taken its place.
pub struct Lease {
    outbox: Weak<Outbox>,
    number: u64,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(outbox) = self.outbox.upgrade()
            && outbox.put(Command { id: None, view: 0, request: 0, action: Action::Release { lease: self.number } }).is_err()
        {
            outbox.finish();
        }
    }
}

/// The first launch can check a signed package while the kit connects to
/// the display. Only the window that requested the check can use it.
pub struct Verification {
    root: std::path::PathBuf,
    events: std::sync::mpsc::Receiver<Check>,
}

type Marker = thread::JoinHandle<io::Result<package::ProfileMarker>>;

enum Check {
    Progress(u64, u64),
    Finished(io::Result<package::Installation>, Option<Marker>),
}

impl Verification {
    /// Pass the ordinary profile for an explicit URL. Private tabs only
    /// acquire a directory after the worker has reserved their resources.
    pub fn begin(root: std::path::PathBuf, mut profile: Option<std::path::PathBuf>) -> io::Result<Self> {
        let (report, events) = std::sync::mpsc::channel();
        let path = root.clone();
        thread::Builder::new().name("Browser package".into()).spawn(move || {
            let mut reported = None;
            let mut marker = None;
            let result = package::Installation::for_browser(&path, |done, total| {
                // The first update follows signature and version checks.
                // Overlap the first file sync with reading the signed files.
                if let Some(profile) = profile.take()
                    && package::ProfileMarker::missing(&profile).unwrap_or(false)
                {
                    marker = thread::Builder::new().name("Browser profile".into()).spawn(move || package::ProfileMarker::stage(&profile)).ok();
                }
                // At most one event per percent. Closing the tab disconnects
                // the receiver and stops the read even before the first draw.
                let percent = done.saturating_mul(100) / total.max(1);
                reported.replace(percent) == Some(percent) || report.send(Check::Progress(done, total)).is_ok()
            });
            let _ = report.send(Check::Finished(result, marker));
        })?;
        Ok(Self { root, events })
    }

    fn finish(self, launch: &Launch, mut progress: impl FnMut(u64, u64) -> bool) -> io::Result<package::Installation> {
        loop {
            match self.events.recv() {
                Ok(Check::Finished(result, marker)) => {
                    let installation = result?;
                    if let Some(task) = marker
                        && !launch.private
                    {
                        let file = task.join().map_err(|_| io::Error::other("Browser profile setup stopped"))??;
                        file.publish(&launch.profile)?;
                    }
                    return Ok(installation);
                }
                Ok(Check::Progress(done, total)) => {
                    if !progress(done, total) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                }
                Err(_) => return Err(io::Error::other("Browser package check stopped")),
            }
        }
    }
}

/// One of these per profile. Dropping the owner closes the worker's socket,
/// including when an upgrade replaces the kit process.
pub struct Engine {
    outbox: Arc<Outbox>,
}

impl Engine {
    pub fn start(
        options: Launch,
        check: Option<Verification>,
        attach: impl FnOnce(u32) -> io::Result<u64> + Send + 'static,
        mut deliver: impl FnMut(Event) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let outbox = Arc::new(Outbox::default());
        let pending = outbox.clone();
        thread::Builder::new().name("Browser events".into()).spawn(move || {
            let result = run(options, check, attach, &pending, &mut deliver);
            pending.finish();
            if let Err(error) = result {
                deliver(Event { id: None, view: 0, change: Change::Lost(error.to_string()) });
            }
        })?;
        Ok(Self { outbox })
    }

    pub fn send(&self, command: Command) -> io::Result<()> {
        let invalid = match &command.action {
            Action::Open { url, .. } | Action::Navigate { url } | Action::Print { url, .. } => url.len() > crate::MAX_ADDRESS,
            Action::ReplaceSpelling { guess } => guess.len() > crate::MAX_SPELLING_GUESS,
            Action::ClearSiteData { origin } | Action::SetShield { origin, .. } | Action::ResetPermissions { origin } => origin.is_empty() || origin.len() > 270,
            Action::RevokePermission { origin, name } | Action::BlockPermission { origin, name } => origin.is_empty() || origin.len() > 270 || name.len() > 128,
            _ => false,
        };
        if invalid {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let grant = matches!(command.action, Action::VideoGrant { .. });
        let result = self.outbox.put(command);
        if grant && result.is_err() {
            // A dropped revocation would strand the decoder and its grant.
            self.outbox.finish();
        }
        result
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.outbox.finish();
    }
}

fn download_folder() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::DirBuilderExt as _;
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    let folder = olo_xdg::user_dir("DOWNLOAD").unwrap_or_else(|| home.join("Downloads"));
    if !folder.is_absolute() {
        return None;
    }
    // A read-only home must still be able to browse. Hub reports an
    // inaccessible destination to the window when a save is attempted.
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&folder);
    Some(folder)
}

fn run(mut launch: Launch, check: Option<Verification>, attach: impl FnOnce(u32) -> io::Result<u64>, outbox: &Arc<Outbox>, deliver: &mut dyn FnMut(Event) -> bool) -> io::Result<()> {
    let mut last = Instant::now();
    let mut shown = None;
    let progress = |done: u64, total: u64| {
        if outbox.state.lock().unwrap().closed {
            return false;
        }
        let percent = (done.saturating_mul(100) / total.max(1)).min(100) as u8;
        if shown != Some(percent) && last.elapsed() >= Duration::from_millis(150) {
            last = Instant::now();
            shown = Some(percent);
            return deliver(Event { id: None, view: 0, change: Change::Checking(percent) });
        }
        true
    };
    let set = match check {
        Some(check) if check.root == launch.root => check.finish(&launch, progress)?,
        _ => package::Installation::for_browser(&launch.root, progress)?,
    };
    if shown.is_some_and(|p| p < 100) && !deliver(Event { id: None, view: 0, change: Change::Checking(100) }) {
        return Ok(());
    }
    launch.root.clone_from(&set.root);
    let private = Private::prepare(launch.private)?;
    if let Some(dir) = &private {
        launch.profile = dir.path().join("Profile");
    }
    let (parent, child_socket) = wire::pair()?;
    let mut process = Process::new(set.root.join(package::WORKER));
    // Hub's children select the subset each service needs. Keep app control
    // sockets, agents, desktop sign-ins and build settings out of Hub too.
    process.env_clear();
    if launch.agent {
        process.env("OLO_BROWSER_MASK_FIELDS", "1");
    }
    // Every site can have a separate renderer. Bound its long-lived helper
    // threads as well as the decoder pool. Both counts include the caller.
    let cores = thread::available_parallelism().map_or(1, usize::from);
    process.env("LIBGC_MARKER_THREADS", cores.min(2).to_string());
    process.env("LIBWEB_STYLE_THREADS", (cores * 3 / 4).clamp(1, 3).to_string());
    // The private test desktop can exercise Ladybird's file broker. Its
    // diagnostics include paths, so keep them out of the desktop log.
    #[cfg(debug_assertions)]
    if private.is_none()
        && std::env::var_os("OLO_SCREEN").is_none()
        && std::env::var("OLO_TEST_DESKTOP").as_deref() == Ok("br")
        && std::env::var_os("OLO_TEST_DESKTOP_ID").is_some_and(|id| !id.is_empty())
        && std::env::var("OLO_BROWSER_TEST_FILES").as_deref() == Ok("broker")
    {
        process.env("LADYBIRD_SANDBOX_DEBUG", "1").stderr(Stdio::null()).stdout(Stdio::null());
    }
    #[cfg(any(debug_assertions, feature = "development"))]
    if private.is_none() {
        for name in ["OLO_BROWSER_MEDIA_TRACE", "LIBGC_LOG_LEVEL", "OLO_BROWSER_SYNTHETIC_INPUTS"] {
            if let Some(value) = std::env::var_os(name) {
                process.env(name, value);
            }
        }
    }
    for name in [
        "PATH",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TZ",
        "HOME",
        "XDG_RUNTIME_DIR",
        "XDG_DATA_DIRS",
        "XDG_CONFIG_DIRS",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "TMPDIR",
        "PULSE_SERVER",
        "PIPEWIRE_REMOTE",
        "FONTCONFIG_FILE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    // An explicit save in a private window must survive the temporary profile.
    // Resolve the user's folder before replacing HOME for Hub.
    if let Some(folder) = download_folder() {
        process.env("XDG_DOWNLOAD_DIR", folder);
    }
    if let Some(dir) = &private {
        process.env("XDG_RUNTIME_DIR", olo_xdg::runtime_dir()).stderr(Stdio::null());
        for name in ["HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "TMPDIR"] {
            process.env(name, dir.path());
        }
    }
    if outbox.state.lock().unwrap().closed {
        return Ok(());
    }
    let mut child = process.stdin(Stdio::from(child_socket)).stdout(Stdio::null()).spawn()?;
    drop(process);
    let result = attach(child.id()).and_then(|limit| {
        // Give Hub a limit for a runaway renderer as well as the family
        // limit. Leave space for the UI and the other services.
        launch.memory_limit_mib = ((limit / (1024 * 1024)).saturating_sub(160) * 3 / 4).clamp(96, 768) as u32;
        let lease = private.as_ref().map(Private::lease);
        wire::send(&parent, &serde_json::to_vec(&launch)?, lease.as_slice())?;
        exchange(&parent, outbox, deliver)
    });
    let _ = net::shutdown(&parent, Shutdown::Both);
    outbox.finish();
    let exit = child.wait()?;
    if !exit.success() {
        return Err(io::Error::other(format!("Ladybird stopped ({exit})")));
    }
    result
}

fn exchange(parent: &OwnedFd, outbox: &Arc<Outbox>, deliver: &mut dyn FnMut(Event) -> bool) -> io::Result<()> {
    let sender = parent.try_clone()?;
    let pending = outbox.clone();
    thread::Builder::new().name("Browser input".into()).spawn(move || {
        while let Some(command) = pending.take() {
            let Ok(bytes) = serde_json::to_vec(&command) else { break };
            let descriptors = match &command.action {
                Action::Print { output, .. } => vec![output.as_fd()],
                Action::ChooseDisplay { remote, .. } => vec![remote.as_fd()],
                Action::Files { handles, .. } => handles.iter().map(|f| f.as_fd()).collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            // JSON escaping can put a single request over the packet
            // limit. No bytes were sent, so the next tab can still write.
            if let Err(error) = wire::send(&sender, &Zeroizing::new(bytes), &descriptors)
                && error.kind() != io::ErrorKind::InvalidInput
            {
                break;
            }
        }
        let _ = net::shutdown(&sender, Shutdown::Write);
    })?;
    let mut buffer = Zeroizing::new(vec![0; wire::LIMIT]);
    loop {
        let (mut event, files) = wire::event(parent, &mut buffer)?;
        if let Change::Frame(frame) = &mut event.change {
            if frame.planes.len() != files.len() || files.is_empty() || frame.lease == 0 || event.id.is_none() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            frame.files = files;
            frame.credit = Some(Lease { outbox: Arc::downgrade(outbox), number: frame.lease });
        } else if !files.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !matches!(event.change, Change::Other) && !deliver(event) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_request_leaves_the_next_tab_connected() {
        let (local, peer) = wire::pair().unwrap();
        let engine = Engine { outbox: Arc::default() };
        let send = |view, action| engine.send(Command { id: None, view, request: 1, action });
        let error = send(1, Action::Navigate { url: "x".repeat(wire::LIMIT) }).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        // Each record separator needs six bytes in JSON.
        send(1, Action::Clipboard { text: "\u{1e}".repeat(wire::LIMIT / 6) }).unwrap();
        send(2, Action::Back).unwrap();
        engine.outbox.finish();
        let worker = thread::spawn(move || exchange(&local, &engine.outbox, &mut |_| true));
        let mut data = vec![0; wire::LIMIT];
        let (packet, _) = wire::receive(&peer, &mut data).unwrap();
        let message: serde_json::Value = serde_json::from_slice(packet).unwrap();
        assert_eq!(message["view"], 2);
        assert_eq!(message["type"], "back");
        drop(peer);
        worker.join().unwrap().unwrap_err();
    }
}
