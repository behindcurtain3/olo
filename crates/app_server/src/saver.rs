//! The screen saver: after `screen_saver.run_minutes` idle (or at once, from
//! Preferences' Test or the "Fade now" corner) app_server starts
//! `olo-screensaver` on a connection of its own; it covers every output
//! with an overlay layer surface and draws the chosen module. Any input
//! ends it (app_server disconnects it). If the screen locks while it runs
//! (`screen_saver.lock`), it keeps drawing over the lock screen until then;
//! one showing a picture of the desktop is started again without it first.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use olo_protocol::Corner;
use smithay::{
    input::pointer::CursorImageStatus,
    reexports::wayland_server::backend::{ClientId, DisconnectReason},
    utils::{Logical, Point},
};
use tracing::{info, warn};

use crate::state::{AnvilState, Backend};

/// Modules that show the desktop (olo-screensavers' `uses_desktop`):
/// app_server grabs a picture of it for them.
const DESKTOP_MODULES: &[&str] = &["Flip", "Lens"];

/// Input right after a deliberate start (Test, the corner) doesn't end it.
const GRACE: Duration = Duration::from_millis(1500);

/// How close to a corner counts, in points.
const CORNER: f64 = 3.0;

#[derive(Debug, Default)]
pub struct Saver {
    client: Option<(ClientId, Arc<AtomicBool>)>,
    grace_until: Option<Instant>,
    /// The pointer is in the "Fade now" corner (start on entering only).
    in_corner: bool,
    /// The picture of the unlocked desktop it was given (`DESKTOP_MODULES`),
    /// which must not stay in view over the lock screen, nor on disk.
    picture: Option<(std::path::PathBuf, crate::screenshot::Withdrawn)>,
    /// How many pictures were taken. Each has a file name of its own, so
    /// the save of one withdrawn never writes to the next saver's file.
    pictures: u64,
    /// Tests: savers started without a program (`use_test_launches`).
    #[cfg(all(test, feature = "udev"))]
    launches: Option<TestLaunches>,
}

/// The savers a test started: each one's arguments, and the other end of
/// its connection, kept open.
#[cfg(all(test, feature = "udev"))]
#[derive(Debug, Default)]
pub(crate) struct TestLaunches {
    pub args: Vec<Vec<String>>,
    ends: Vec<std::os::unix::net::UnixStream>,
}

impl Saver {
    #[cfg(all(test, feature = "udev"))]
    pub(crate) fn use_test_saver(&mut self, id: ClientId) {
        self.client = Some((id, Arc::new(AtomicBool::new(false))));
    }

    #[cfg(all(test, feature = "udev"))]
    pub(crate) fn use_test_launches(&mut self) {
        self.launches = Some(TestLaunches::default());
    }

    #[cfg(all(test, feature = "udev"))]
    pub(crate) fn test_launches(&self) -> &[Vec<String>] {
        self.launches.as_ref().map_or(&[], |l| &l.args)
    }

    pub fn running(&self) -> bool {
        self.client.as_ref().is_some_and(|(_, gone)| !gone.load(Ordering::SeqCst))
    }
}

/// Where the `n`th picture of the desktop goes.
fn desktop_picture(n: u64) -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    Some(std::path::PathBuf::from(dir).join(format!("olo-saver-desktop-{display}-{n}.png")))
}

/// The pointer as it is shown, for `status` (`AnvilState::cursor_status`):
/// hidden while the screen saver runs. (The saver hides it too, but only
/// once the pointer is on its surface, which takes a move, and a move
/// ends it.)
pub fn shown_cursor(saver: &Saver, status: &CursorImageStatus) -> CursorImageStatus {
    if saver.running() { CursorImageStatus::Hidden } else { status.clone() }
}

impl<B: Backend + 'static> AnvilState<B> {
    pub fn start_screen_saver(&mut self, deliberate: bool) {
        if self.saver.running() || self.power.display_asleep() {
            return;
        }
        let ss = self.settings.screen_saver.clone();
        let options = ss.options.get(&ss.module).cloned().unwrap_or_default();
        let mut args = vec!["--module".to_owned(), ss.module.clone(), "--options".to_owned(), serde_json::to_string(&options).unwrap()];
        // (A saver that went away by itself may not be noticed yet: its
        // picture goes first.)
        self.drop_desktop_picture();
        // (None over the lock screen, and none for a saver the password
        // lock follows at once: it would be started again without it.)
        let picture = (DESKTOP_MODULES.contains(&ss.module.as_str()) && !self.lock.locked() && !self.locks_as_saver_starts(deliberate)).then(|| desktop_picture(self.saver.pictures)).flatten();
        if let Some(path) = &picture {
            self.saver.pictures += 1;
            let _ = std::fs::remove_file(path);
            args.extend(["--desktop".to_owned(), path.display().to_string()]);
        }
        match self.launch_saver(&args) {
            Ok((id, gone)) => {
                info!(module = ss.module, "screen saver started");
                if let Some(path) = picture {
                    // Taken with the next frame, before the saver has drawn.
                    let withdrawn = crate::screenshot::Withdrawn::default();
                    let _ = self.request_screenshot(crate::screenshot::Shot { withdrawn: Some(withdrawn.clone()), ..crate::screenshot::Shot::screen(path.clone()) });
                    self.saver.picture = Some((path, withdrawn));
                }
                self.lock.over = Some(id.clone());
                self.saver.client = Some((id, gone));
                // (Windows programs watch are lost as it starts.)
                self.sight_tick();
                self.saver.grace_until = deliberate.then(|| Instant::now() + GRACE);
                self.power_changed();
            }
            Err(e) => warn!("cannot start the screen saver: {e}"),
        }
    }

    /// `olo-screensaver` started on a connection of its own (in tests, a
    /// connection the test keeps, and the arguments written down).
    fn launch_saver(&mut self, args: &[String]) -> std::io::Result<(ClientId, Arc<AtomicBool>)> {
        #[cfg(all(test, feature = "udev"))]
        if let Some(launches) = &mut self.saver.launches {
            let (server, client) = std::os::unix::net::UnixStream::pair()?;
            let gone = Arc::new(AtomicBool::new(false));
            let state = crate::state::ClientState { gone: Some(gone.clone()), ..Default::default() };
            let peer = self.display_handle.insert_client(server, Arc::new(state)).map_err(std::io::Error::other)?;
            launches.args.push(args.to_vec());
            launches.ends.push(client);
            return Ok((peer.id(), gone));
        }
        self.spawn_private("olo-screensaver", args)
    }

    pub fn stop_screen_saver(&mut self) {
        let Some((id, _)) = self.saver.client.take() else { return };
        info!("screen saver stopped");
        self.display_handle.backend_handle().kill_client(id, DisconnectReason::ConnectionClosed);
        self.lock.over = None;
        self.saver.grace_until = None;
        self.drop_desktop_picture();
        self.power_changed();
    }

    /// The password lock comes in the same tick as this start: an idle
    /// start, with the lock's time no later than the saver's.
    fn locks_as_saver_starts(&self, deliberate: bool) -> bool {
        let ss = &self.settings.screen_saver;
        !deliberate && ss.lock && ss.lock_minutes <= ss.run_minutes && self.settings.security.automatic_locking()
    }

    /// The screen is locking (`cover_screen`, before its first frame): a
    /// saver showing a picture of the desktop would keep the desktop in
    /// view over the lock screen. Disconnect it and start the currently
    /// selected module without the picture.
    pub(crate) fn saver_locking(&mut self) {
        if self.saver.picture.is_none() {
            return;
        }
        let running = self.saver.running();
        self.stop_screen_saver();
        if running {
            info!("the screen locked over a screen saver showing the desktop: started again without it");
            self.start_screen_saver(false);
        }
    }

    /// The desktop picture a saver was given gone: its capture called off
    /// if it is still waiting for a frame, withdrawn if it is being saved,
    /// and the file removed if it was saved.
    fn drop_desktop_picture(&mut self) {
        let Some((path, withdrawn)) = self.saver.picture.take() else { return };
        self.ipc.pending_screenshots.retain(|shot| shot.withdrawn.as_ref().is_none_or(|w| !Arc::ptr_eq(w, &withdrawn)));
        crate::screenshot::withdraw(&withdrawn, &path);
    }

    /// Input: end the saver (unless it was just started on purpose), and
    /// start it if the pointer has just reached the "Fade now" corner.
    pub fn saver_activity(&mut self) {
        if self.saver.client.is_some() && self.saver.grace_until.is_none_or(|t| Instant::now() >= t) {
            self.stop_screen_saver();
        }
        // Activity is noted before the event moves the pointer: look at the
        // corner once it has been handled.
        if self.settings.screen_saver.fade_now.is_some() {
            self.handle.insert_idle(|state| state.saver_corner());
        }
    }

    fn saver_corner(&mut self) {
        let ss = &self.settings.screen_saver;
        let in_corner = ss.enabled && ss.fade_now.is_some() && self.pointer_corner() == ss.fade_now;
        if in_corner && !self.saver.in_corner {
            self.start_screen_saver(true);
        }
        self.saver.in_corner = in_corner;
    }

    /// Every power tick: forget a saver that went away by itself.
    pub fn saver_tick(&mut self) {
        if self.saver.client.as_ref().is_some_and(|(_, gone)| gone.load(Ordering::SeqCst)) {
            self.saver.client = None;
            self.lock.over = None;
            self.drop_desktop_picture();
            self.power_changed();
        }
    }

    /// The screen corner the pointer is in, if any.
    pub fn pointer_corner(&self) -> Option<Corner> {
        let p: Point<f64, Logical> = self.pointer.current_location();
        self.space.outputs().find_map(|o| {
            let g = self.space.output_geometry(o)?.to_f64();
            let (left, top) = (p.x - g.loc.x <= CORNER, p.y - g.loc.y <= CORNER);
            let (right, bottom) = (g.loc.x + g.size.w - p.x <= CORNER + 1.0, g.loc.y + g.size.h - p.y <= CORNER + 1.0);
            if !g.contains(p) {
                return None;
            }
            match (left, right, top, bottom) {
                (true, _, true, _) => Some(Corner::TopLeft),
                (_, true, true, _) => Some(Corner::TopRight),
                (true, _, _, true) => Some(Corner::BottomLeft),
                (_, true, _, true) => Some(Corner::BottomRight),
                _ => None,
            }
        })
    }
}
