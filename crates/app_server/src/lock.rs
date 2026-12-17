//! The lock screen (ext-session-lock-v1), with app_server as the security
//! boundary:
//!
//! * Locking takes effect here first: from `lock_screen` on, outputs show
//!   only lock surfaces over an opaque background and no other client gets
//!   input, whether or not the lock screen has drawn anything yet.
//! * The lock screen (`olo-lock`) is started by app_server on a socket
//!   it creates, so app_server knows its client; the lock global is offered
//!   to that client only, so nothing else can lock or unlock.
//! * Only that client unlocking ends the lock. If it dies, the screen stays
//!   locked and it is started again.

use olo_sync::Mutex;
use std::{
    os::{fd::AsRawFd, unix::process::CommandExt},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use smithay::{
    backend::renderer::{
        ImportAll, Renderer,
        element::{Kind, surface::render_elements_from_surface_tree},
    },
    input::keyboard::KeyboardHandle,
    output::Output,
    reexports::wayland_server::{
        Client, DisplayHandle,
        backend::ClientId,
        protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    },
    utils::{Logical, Point, SERIAL_COUNTER, Size},
    wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
};
use tracing::{info, warn};

use crate::{
    focus::KeyboardFocusTarget,
    render::CustomRenderElements,
    state::{AnvilState, Backend, ClientState},
};

/// Background while locked, behind (or instead of) the lock screen.
pub const BACKGROUND: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

const SLEEP_POLL: Duration = Duration::from_millis(50);
/// Longest we hold a suspend for the lock screen (logind's own limit is 5 s).
const SLEEP_WAIT: Duration = Duration::from_secs(3);

/// Present while the screen is locked, so an app_server that crashed or
/// reloaded in place comes back locked (see `relock`). The runtime dir is
/// the user's alone and goes away at logout.
/// Who the marker belongs to: olo-session outlives in-place reloads, so
/// its pid names the session (empty outside one: nothing to reload into).
fn session_id() -> String {
    std::env::var("OLO_SESSION_PID").unwrap_or_default()
}

fn marker() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    Some(olo_xdg::legacy::runtime_file(std::path::Path::new(&dir), &format!("olo-locked-{display}")))
}

#[derive(Debug)]
pub struct Lock {
    state: SessionLockManagerState,
    /// The one client allowed to lock and unlock.
    allowed: Arc<Mutex<Option<ClientId>>>,
    locked: bool,
    surfaces: Vec<(LockSurface, Output)>,
    /// The running lock screen: its client and whether it has gone away.
    locker: Option<(ClientId, Arc<AtomicBool>)>,
    last_spawn: Option<Instant>,
    /// Keyboard focus to give back on unlock.
    focus_before: Option<KeyboardFocusTarget>,
    /// The screen saver's client, drawn over the lock screen while it runs
    /// (it was started before the lock and ends at the first input).
    pub over: Option<ClientId>,
    /// Holding off a suspend until the lock screen is up (see `watch_login`).
    sleep_guard: Option<(olo_system::power::Inhibitor, Instant)>,
}

impl Lock {
    pub fn new<B: Backend + 'static>(dh: &DisplayHandle) -> Lock {
        let allowed: Arc<Mutex<Option<ClientId>>> = Default::default();
        let filter = allowed.clone();
        let state = SessionLockManagerState::new::<AnvilState<B>, _>(dh, move |client: &Client| filter.lock().unwrap().as_ref() == Some(&client.id()));
        Lock { state, allowed, locked: false, surfaces: Vec::new(), locker: None, last_spawn: None, focus_before: None, over: None, sleep_guard: None }
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    #[cfg(all(test, feature = "udev"))]
    pub(crate) fn use_test_locker(&mut self, id: ClientId) {
        *self.allowed.lock().unwrap() = Some(id.clone());
        self.locker = Some((id, Arc::new(AtomicBool::new(false))));
    }

    /// The lock surface for `output`, if the lock screen has made one.
    pub fn surface_for(&self, output: &Output) -> Option<&WlSurface> {
        self.surfaces.iter().find(|(s, o)| o == output && s.alive()).map(|(s, _)| s.wl_surface())
    }

    pub fn surfaces(&self) -> impl Iterator<Item = &WlSurface> {
        self.surfaces.iter().filter(|(s, _)| s.alive()).map(|(s, _)| s.wl_surface())
    }
}

/// The lock surface for `output` as render elements (empty if none yet).
pub fn elements<R>(lock: &Lock, renderer: &mut R, output: &Output) -> Vec<CustomRenderElements<R>>
where
    R: Renderer + ImportAll + smithay::backend::renderer::ImportMem,
    R::TextureId: Clone + 'static,
{
    let scale = output.current_scale().fractional_scale();
    let mut out = Vec::new();
    // The screen saver first (topmost), then the lock screen under it.
    if let Some(saver) = &lock.over {
        let map = smithay::desktop::layer_map_for_output(output);
        for layer in map.layers() {
            if smithay::reexports::wayland_server::Resource::client(layer.wl_surface()).is_some_and(|c| c.id() == *saver)
                && let Some(geo) = crate::shell::layer_frame(output, &map, layer)
            {
                let at = geo.rect.loc.to_physical(scale).to_i32_round();
                out.extend(render_elements_from_surface_tree(renderer, layer.wl_surface(), at, scale, 1.0, Kind::Unspecified));
            }
        }
    }
    if let Some(surface) = lock.surface_for(output) {
        out.extend(render_elements_from_surface_tree(renderer, surface, (0, 0), scale, 1.0, Kind::Unspecified));
    }
    out
}

impl<B: Backend + 'static> AnvilState<B> {
    /// The screen locked, by Olo's lock screen or a lock client
    /// (`ext_session_lock_v1`): the swipe going on is called off first, so
    /// nothing switches or opens behind the cover as its fingers lift.
    pub(crate) fn cover_screen(&mut self) {
        self.lock.locked = true;
        self.saver_locking();
        self.swipe_interrupted();
        // A group of shortcuts waiting for its second key: let go of, so
        // the first key typed into the password box starts nothing.
        self.chord_let_go();
        // A held letter's accents put away, and the keys they took let
        // go of (`accents`).
        self.accents_reset();
        // Cancel the drag immediately. During the normal Overview fade,
        // releasing the button could still move the window.
        if self.overview.take().is_some() {
            self.sight_changed = true;
        }
        self.hints.close_for_lock();
        // (Windows programs watch are lost as it locks, `sight_tick`.)
        self.sight_tick();
        self.end_auto_approve("the screen locked");
        self.passwords_changed();
    }

    /// Lock now (Ctrl+⌘Q, idle, before sleep, logind's Lock). The screen is
    /// covered at once; the lock screen is started to offer unlocking.
    /// Never at the login screen: nobody is logged in to lock out, and the
    /// login screen's programs don't include olo-lock, so a lock there
    /// would leave the screen covered with nothing to uncover it.
    pub fn lock_screen(&mut self) {
        if crate::desktop::greeter_session() {
            return;
        }
        self.backend_data.wake(None);
        if !self.lock.locked {
            info!("locking");
            self.cover_screen();
            self.screen_fill_cancel();
            self.twitch = None;
            self.twitcher.forget();
            crate::spotlight::end(false);
            let keyboard = self.seat.get_keyboard().unwrap();
            self.lock.focus_before = keyboard.current_focus();
            keyboard.set_focus(self, None::<KeyboardFocusTarget>, SERIAL_COUNTER.next_serial());
            if let Some(p) = marker() {
                let _ = std::fs::write(p, session_id());
            }
            self.power_changed();
        }
        self.ensure_locker();
    }

    /// An unlocked session can let sleep proceed immediately under Never.
    /// A lock already in progress must still cover every output first.
    pub(crate) fn prepare_sleep<G>(&mut self, guard: Option<G>) -> Option<G> {
        if self.lock.locked() || !self.settings.security.automatic_locking() || crate::desktop::greeter_session() {
            self.end_auto_approve("going to sleep");
            if !self.lock.locked() {
                return None;
            }
        } else {
            self.lock_screen();
        }
        guard
    }

    /// Lock again at startup if the previous app_server was locked.
    pub fn relock(&mut self) {
        // Only this session's lock: a marker left by another session that
        // once had the same display name doesn't count.
        let session = session_id();
        if !session.is_empty() && marker().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|s| s == session) {
            info!("the screen was locked before the restart");
            self.lock_screen();
        }
    }

    /// Respond to sleep and explicit lock requests from logind.
    pub fn watch_login(&mut self) {
        use olo_system::power::LoginEvent;
        use smithay::reexports::calloop::{
            channel::{self, Event as ChannelEvent},
            timer::{TimeoutAction, Timer},
        };
        let (tx, rx) = channel::channel();
        if let Err(e) = olo_system::power::watch_login(move |e| {
            let _ = tx.send(e);
        }) {
            warn!("not watching logind: {e}");
            return;
        }
        let _ = self.handle.insert_source(rx, |event, _, state| {
            let ChannelEvent::Msg(event) = event else { return };
            match event {
                LoginEvent::Sleeping(guard) => {
                    info!("going to sleep");
                    if let Some(guard) = state.prepare_sleep(guard) {
                        state.lock.sleep_guard = Some((guard, Instant::now()));
                        // Let the sleep go once every screen is covered.
                        let _ = state.handle.insert_source(Timer::from_duration(SLEEP_POLL), |_, _, state| {
                            if state.lock_covers_outputs() || state.lock.sleep_guard.as_ref().is_none_or(|(_, t)| t.elapsed() > SLEEP_WAIT) {
                                state.lock.sleep_guard = None;
                                return TimeoutAction::Drop;
                            }
                            TimeoutAction::ToDuration(SLEEP_POLL)
                        });
                    }
                }
                LoginEvent::Woke => {
                    info!("woke");
                    state.power_activity();
                }
                LoginEvent::Lock => state.lock_screen(),
            }
        });
    }

    /// A lock surface on every output.
    fn lock_covers_outputs(&self) -> bool {
        self.space.outputs().all(|o| self.lock.surface_for(o).is_some_and(|s| smithay::backend::renderer::utils::with_renderer_surface_state(s, |st| st.buffer().is_some()).unwrap_or(false)))
    }

    /// Keep a lock screen running while locked (start it, or again after a
    /// crash, at most every two seconds).
    pub fn ensure_locker(&mut self) {
        // (Never in this crate's own tests, whose app_server is in the test
        // binary: `find_program` looks beside it before PATH.)
        if cfg!(test) || !self.lock.locked {
            return;
        }
        if let Some((_, gone)) = &self.lock.locker {
            if !gone.load(Ordering::SeqCst) {
                return;
            }
            warn!("the lock screen went away while locked; starting it again");
            self.lock.locker = None;
            self.lock.surfaces.clear();
        }
        if self.lock.last_spawn.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        self.lock.last_spawn = Some(Instant::now());
        match self.spawn_locker() {
            Ok((id, gone)) => {
                *self.lock.allowed.lock().unwrap() = Some(id.clone());
                self.lock.locker = Some((id, gone));
            }
            Err(e) => warn!("cannot start the lock screen: {e}"),
        }
    }

    fn spawn_locker(&mut self) -> std::io::Result<(ClientId, Arc<AtomicBool>)> {
        let (id, gone) = self.spawn_private("olo-lock", &[])?;
        info!(client = ?id, "lock screen started");
        Ok((id, gone))
    }

    /// Start one of our own programs on a connection of its own
    /// (WAYLAND_SOCKET), so we know which client it is. Returns the client
    /// and a flag set when it disconnects.
    pub fn spawn_private(&mut self, name: &str, args: &[String]) -> std::io::Result<(ClientId, Arc<AtomicBool>)> {
        let program = olo_xdg::find_program(name).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("{name} is not installed")))?;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        let gone = Arc::new(AtomicBool::new(false));
        let client_state = ClientState { gone: Some(gone.clone()), ..ClientState::default() };
        let client = self.display_handle.insert_client(ours, Arc::new(client_state)).map_err(|e| std::io::Error::other(e.to_string()))?;
        let fd = theirs.as_raw_fd();
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).env("WAYLAND_SOCKET", fd.to_string()).env_remove("WAYLAND_DISPLAY");
        crate::realtime::start_off_kept(&mut cmd);
        // SAFETY: only async-signal-safe fcntl calls between fork and exec,
        // to let the child inherit its end of the socket.
        unsafe {
            cmd.pre_exec(move || {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = if name == "olo-lock" {
            let (child, link) = olo_protocol::passwords_link::Link::spawn(cmd)?;
            if let Ok(witness) = olo_system::caps::passwords::offer(&link) {
                if let Some(mut witness) = witness {
                    std::thread::spawn(move || {
                        let _ = witness.wait();
                    });
                }
                self.locker_started(link);
            }
            child
        } else {
            cmd.spawn()?
        };
        drop(theirs);
        // Reap it whenever it exits.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok((client.id(), gone))
    }

    /// While locked, keyboard input may only reach a lock surface: the
    /// one the lock screen asks for the password on (`lock_target`).
    pub fn lock_guard_focus(&mut self) {
        if !self.lock.locked {
            return;
        }
        let keyboard: KeyboardHandle<Self> = self.seat.get_keyboard().unwrap();
        let wanted = self.lock_target();
        let ok = keyboard.current_focus().is_some_and(|f| match &f {
            KeyboardFocusTarget::Surface(s) => self.lock.surfaces().any(|l| l == s) && wanted.as_ref().is_none_or(|w| w == s),
            _ => false,
        });
        if !ok {
            keyboard.set_focus(self, wanted.map(KeyboardFocusTarget::Surface), SERIAL_COUNTER.next_serial());
        }
    }

    /// The lock surface that takes the keyboard: the one the lock screen
    /// puts its password box on, in `olo_protocol::password_displays`'
    /// order (the main display as clients are told it, then the rest in
    /// `output_infos`' order, every display that can be seen before any
    /// that is dark). A built-in panel turned down to dark had the
    /// keyboard while the box was on the monitor (found on a laptop with
    /// a monitor, 2026-12-14). None until a display has a lock surface.
    pub fn lock_target(&self) -> Option<WlSurface> {
        let main = self.told_main_output();
        // (`min_by_key` keeps the first of equals: the space's order.)
        self.space
            .outputs()
            .filter(|o| self.lock.surface_for(o).is_some())
            .min_by_key(|o| (self.dark_anyway(o), main.as_ref() != Some(*o)))
            .and_then(|o| self.lock.surface_for(o))
            .cloned()
    }

    /// The lock surface under `pos`, for the pointer.
    pub fn lock_surface_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let output = self.space.output_under(pos).next()?;
        let geo = self.space.output_geometry(output)?;
        Some((self.lock.surface_for(output)?.clone(), geo.loc.to_f64()))
    }

    fn lock_configure(&self, surface: &LockSurface, output: &Output) {
        let size = self.space.output_geometry(output).map(|g| g.size).unwrap_or_else(|| Size::from((1280, 800)));
        // Its output's scale, as windows are told it (else a lock screen
        // drew at 1× and was stretched): the surface is on that output,
        // at that fractional scale, buffers at the scale rounded up.
        let scale = output.current_scale();
        output.enter(surface.wl_surface());
        smithay::wayland::compositor::with_states(surface.wl_surface(), |states| {
            smithay::wayland::fractional_scale::with_fractional_scale(states, |f| f.set_preferred_scale(scale.fractional_scale()));
            smithay::wayland::compositor::send_surface_state(surface.wl_surface(), states, scale.integer_scale(), output.current_transform());
        });
        surface.with_pending_state(|s| s.size = Some(Size::from((size.w as u32, size.h as u32))));
        surface.send_configure();
    }

    /// Outputs changed size or scale: tell the lock surfaces.
    pub fn lock_outputs_changed(&mut self) {
        for (surface, output) in self.lock.surfaces.clone() {
            if self.space.output_geometry(&output).is_some() && surface.alive() {
                self.lock_configure(&surface, &output);
            }
        }
        // Make Main moves the password box even if both displays stay
        // connected. Give it focus before the first key arrives.
        self.lock_guard_focus();
    }
}

impl<B: Backend + 'static> SessionLockHandler for AnvilState<B> {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.lock.state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        self.screen_fill_cancel();
        // Our own lock screen asking (it is the only client that can): the
        // screen is already covered (see `lock_screen`), so confirm now.
        if !self.lock.locked {
            self.cover_screen();
            let keyboard = self.seat.get_keyboard().unwrap();
            self.lock.focus_before = keyboard.current_focus();
            keyboard.set_focus(self, None::<KeyboardFocusTarget>, SERIAL_COUNTER.next_serial());
            self.power_changed();
        }
        confirmation.lock();
    }

    fn unlock(&mut self) {
        info!("unlocked");
        self.lock.locked = false;
        self.screen_opened();
        self.lock.surfaces.clear();
        // (Its lock screen leaves now: the next lock starts another,
        // without taking this one's leaving for a crash.)
        self.lock.locker = None;
        let focus = self.lock.focus_before.take().filter(smithay::utils::IsAlive::alive);
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
        self.power_activity();
        if let Some(p) = marker() {
            let _ = std::fs::remove_file(p);
        }
        self.power_changed();
        // Rescue asked for while locked: its window now.
        if self.rescue.is_some() {
            self.start_rescue_app();
        }
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(output) = Output::from_resource(&output) else { return };
        self.lock_configure(&surface, &output);
        self.lock.surfaces.retain(|(s, o)| s.alive() && *o != output);
        self.lock.surfaces.push((surface, output));
        self.lock_guard_focus();
    }
}

#[cfg(all(test, feature = "udev"))]
#[test]
fn never_keeps_manual_locks_and_their_sleep_guard_across_reload() {
    use crate::test_panels::{Rig, isolated_with_env};
    use olo_protocol::{Reply, Request};

    isolated_with_env("lock::never_keeps_manual_locks_and_their_sleep_guard_across_reload", &[("WAYLAND_DISPLAY", "sample"), ("OLO_SESSION_PID", "sample")], || {
        let mut rig = Rig::start();
        let _locker = rig.locker();
        let (conn, _peer) = crate::ipc::Conn::test_pair();
        rig.state.settings.security.never_lock_by_itself = Some(true);
        assert!(matches!(rig.state.handle_ipc(Request::Lock, &conn), Some(Reply::Ok)));
        assert!(rig.state.lock.locked());
        assert!(!rig.state.lock_covers_outputs());
        assert!(rig.state.prepare_sleep(Some(())).is_some(), "sleep cut ahead of the manual lock");
        drop(rig);
        let mut next = Rig::start();
        let _locker = next.locker();
        next.state.settings.security.never_lock_by_itself = Some(true);
        next.state.relock();
        assert!(next.state.lock.locked(), "Never opened a locked desktop on reload");
    });
}

#[cfg(all(test, feature = "udev"))]
#[test]
fn only_the_locker_that_opened_the_screen_can_deliver_one_key() {
    use crate::test_panels::{Rig, isolated};
    use olo_protocol::passwords_link::{Link, Message, Method};
    use zeroize::Zeroizing;

    use crate::passwords::next;

    isolated("lock::only_the_locker_that_opened_the_screen_can_deliver_one_key", || {
        let mut rig = Rig::start();
        let (server, peer) = Link::local_pair().unwrap();
        rig.state.attach_passwords(server);
        peer.send(Message::Ready).unwrap();
        assert!(matches!(next(&mut rig, &peer), Message::State(_, p) if !p.locked));
        let begin = |rig: &mut Rig| {
            rig.state.cover_screen();
            let Message::State(cycle, p) = next(rig, &peer) else { panic!("no lock") };
            assert!(p.locked);
            let (end, locker) = Link::local_pair().unwrap();
            rig.state.locker_started(end);
            assert!(matches!(locker.receive(), Ok(Message::State(id, _)) if id == cycle));
            (locker, cycle)
        };
        let open = |rig: &mut Rig| {
            rig.state.unlock();
            assert!(matches!(next(rig, &peer), Message::State(_, p) if !p.locked));
        };
        let key = |id| Message::Screen(id, Method::Password(Zeroizing::new([1; 49])));
        let (replaced, _) = begin(&mut rig);
        let (end, locker) = Link::local_pair().unwrap();
        rig.state.locker_started(end);
        let Ok(Message::State(cycle, _)) = locker.receive() else { panic!("no replacement") };
        assert!(replaced.send(key(cycle)).is_err());
        open(&mut rig);
        locker.send(key(cycle)).unwrap();
        locker.send(key(cycle)).unwrap();
        assert!(matches!(next(&mut rig, &peer), Message::Screen(id, Method::Password(k)) if id == cycle && *k == [1; 49]));
        let (slow, id) = begin(&mut rig);
        open(&mut rig);
        let (disabled, later) = begin(&mut rig);
        assert!(slow.send(key(id)).is_err(), "a relock kept the first locker");
        open(&mut rig);
        rig.state.settings.security.passwords.unlock_with_screen = false;
        rig.state.passwords_changed();
        assert!(matches!(next(&mut rig, &peer), Message::State(_, p) if !p.unlock_with_screen));
        assert!(disabled.send(key(later)).is_err(), "switching off kept an unfinished derivation");
        peer.send(Message::Check(7)).unwrap();
        assert!(matches!(next(&mut rig, &peer), Message::Decision { request: 7, until: 0, .. }));
    });
}
