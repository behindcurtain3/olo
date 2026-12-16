//! Power: turning the displays off and sleeping when idle, caffeinated
//! mode, apps that ask to stay awake (zwp_idle_inhibit), the displays'
//! brightness (the built-in one's backlight; an external one's own kernel
//! backlight, as Apple silicon gives a Studio Display, or its USB control,
//! olo_system::hid_monitor) and the brightness / volume keys.
//! Each display starts at the brightness kept for it, or full.
//!
//! Hardware is only touched when app_server is the real session
//! (`Backend::IS_SESSION`); elsewhere (headless tests, nested) the backlight
//! is simulated and sleep is only logged. Everything that talks to the
//! system runs on a worker thread, never the compositor's.

use std::{
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use olo_protocol::{Event, PowerStatus};
use olo_system::backlight::{Backlight, Backlights};
use smithay::reexports::{
    calloop,
    wayland_server::{Resource, protocol::wl_surface::WlSurface},
};
use tracing::{info, warn};

use crate::state::{AnvilState, Backend};

/// How often idleness is checked.
pub const TICK: Duration = Duration::from_secs(5);
/// Looking away this long, the built-in display dims (to [`DIM_TO`] of
/// its brightness): a glance aside doesn't.
const DIM_AFTER: Duration = Duration::from_secs(8);
const DIM_TO: f32 = 0.3;
/// One press of a brightness or volume key.
const STEP: f32 = 1.0 / 16.0;
/// After the displays change, how long to keep looking for their USB
/// brightness controls (USB can show up after the picture).
const LOOK_FOR: Duration = Duration::from_secs(30);

/// evdev codes of the keys handled here.
pub mod keys {
    pub const MUTE: u32 = 113;
    pub const VOLUME_DOWN: u32 = 114;
    pub const VOLUME_UP: u32 = 115;
    pub const BRIGHTNESS_DOWN: u32 = 224;
    pub const BRIGHTNESS_UP: u32 = 225;
    pub const KBD_TOGGLE: u32 = 228;
    pub const KBD_DOWN: u32 = 229;
    pub const KBD_UP: u32 = 230;
    /// A laptop's microphone key (a ThinkPad's F4).
    pub const MIC_MUTE: u32 = 248;
    /// The display key (a ThinkPad's F7): Preferences ▸ Display.
    pub const SWITCH_VIDEO_MODE: u32 = 227;
    /// The airplane key (a ThinkPad's F8, through Intel's HID events):
    /// every radio off, or back on.
    pub const RFKILL: u32 = 247;
    /// The notification centre key (a ThinkPad's F9): the notifications'
    /// history.
    pub const NOTIFICATION_CENTER: u32 = 444;
    /// Mission Control (an Apple keyboard's F3): the overview. A ThinkPad
    /// T460s's F11, the key with a window grid on it, sends it too.
    pub const SCALE: u32 = 120;
    /// Spotlight (an Apple keyboard's F4): the command palette. A ThinkPad
    /// T460s's F10, the magnifier key, sends it too.
    pub const SEARCH: u32 = 217;
    /// The settings key (a ThinkPad T460s's F9, the gear key):
    /// Preferences.
    pub const CONFIG: u32 = 171;
    /// The file manager key (a ThinkPad T460s's F12): Tracker's home
    /// folder.
    pub const FILE: u32 = 144;
    /// A sleep key (logind's to act on but for Olo's inhibitor, held so
    /// the Do Not Disturb key of Apple's row (a Magic Keyboard's, a
    /// MacBook's own), which sends it, doesn't suspend the computer):
    /// asleep, as logind would.
    pub const SLEEP: u32 = 142;
    /// The emoji key (an ASUS ProArt PX13's F8): the emoji picker.
    pub const EMOJI_PICKER: u32 = 585;
    /// The camera key as HID's usage tables have it (Linux's
    /// KEY_CAMERA_ACCESS_TOGGLE; 587 and 588 are its enable and disable,
    /// which Olo doesn't take). Olo's root service switches the cameras
    /// (apps/camera-key); app_server takes the key and shows what came of
    /// it. An ASUS laptop's sends KEY_CAMERA instead (asus_keys.rs).
    pub const CAMERA_ACCESS_TOGGLE: u32 = 589;
}

/// The login screen's layer surfaces' namespace (apps/greeter's windows).
pub(crate) const LOGIN_LAYER: &str = "login";
/// The Palette's namespace (apps/palette), and the emoji picker's
/// (apps/emoji-picker): each takes every key while it shows.
pub(crate) const PALETTE_LAYER: &str = "palette";
pub(crate) const EMOJI_PICKER_LAYER: &str = "emoji-picker";

/// How old a camera outcome may be and still be this press's, when the
/// service is followed only from this press on (`watch_camera`).
const CAMERA_RECENT: std::time::Duration = std::time::Duration::from_secs(2);

enum Job {
    /// Hold an inhibitor (also against the lid switch with `lid`), or
    /// none.
    Caffeinate {
        on: bool,
        lid: bool,
    },
    /// Hold or release logind's lid switch for a connected external display,
    /// renewing it when logind has come back.
    LidSwitch {
        hold: bool,
        renew: bool,
    },
    Brightness(Arc<Backlight>, u32),
    Monitor(Arc<olo_system::hid_monitor::HidMonitor>, f32),
    KeyboardBacklight(u32),
    Suspend,
    Volume(f32),
    ToggleMute,
    /// The microphone key: mute the microphone in use, or unmute it.
    ToggleMicMute,
    /// The airplane key: every radio off, or back on.
    ToggleAirplane,
    /// The camera key pressed where Olo's service isn't installed: said,
    /// with the cameras as they are.
    CameraUnserved,
    /// Look for brightness controls for these connectors.
    FindDisplays(Vec<String>),
}

/// A display with its own brightness control, separate from the default.
#[derive(PartialEq)]
struct DisplayLevel {
    output: String,
    level: f32,
    control: Control,
}

/// Both the DRM scan and mapped outputs supply full names such as "DP-1".
/// Virtual outputs and writeback buffers can stay connected after unplug.
pub(crate) fn is_outside_connector(connector: &str) -> bool {
    !is_internal(connector) && !matches!(connector.split('-').next(), Some("Virtual" | "Writeback"))
}

/// Whether a connector is the built-in panel.
pub fn is_internal(connector: &str) -> bool {
    #[cfg(feature = "udev")]
    if crate::headless::INTERNAL_OUTPUT.get().is_some_and(|name| name.split(',').any(|panel| panel == connector)) {
        return true;
    }
    ["eDP", "LVDS", "DSI"].iter().any(|p| connector.starts_with(p))
}

/// The bottom of the built-in display's brightness is off (Ben,
/// 2026-11-12: "putting the screen on min brightness should turn the
/// screen off: right now it just gets dim but not off"), as a
/// MacBook's: the last step down switches the panel off, and it stays
/// off until its brightness is raised again (the key, a slider, an
/// agent), or until the displays have slept for idleness and someone
/// touches the computer again (`panel_back_on`). It isn't the display
/// asleep: nothing locks, its windows stay where they are, other
/// displays are untouched.
pub fn off_at(level: f32) -> bool {
    level <= 0.0
}

/// A display in HDR shows light as it's sent, and a panel's backlight
/// does nothing there (the ThinkPad's OLED ignored it): its brightness is
/// where SDR's white is, everything that isn't HDR, on even steps of
/// light (a log scale from `MIN_SDR_NITS`, level 0, to `MAX_SDR_NITS`,
/// level 1). The keys, a slider and an agent all move that, and it is
/// what the display's brightness is said to be (Ben, 2026-11-17: "the
/// brightness settings on my builtin monitor are broken i can't turn
/// them up or down ... i change it and then it just goes back to what
/// it was": in HDR Preferences' slider moved the backlight, which did
/// nothing, and then showed the level it had before).
pub fn sdr_level(nits: f32) -> f32 {
    use olo_protocol::color::{MAX_SDR_NITS, MIN_SDR_NITS};
    let (lo, hi) = (MIN_SDR_NITS.ln(), MAX_SDR_NITS.ln());
    ((nits.clamp(MIN_SDR_NITS, MAX_SDR_NITS).ln() - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// [`sdr_level`] the other way: SDR's white at brightness `level`, in
/// whole cd/m².
pub fn sdr_nits_at(level: f32) -> f32 {
    use olo_protocol::color::{MAX_SDR_NITS, MIN_SDR_NITS};
    let (lo, hi) = (MIN_SDR_NITS.ln(), MAX_SDR_NITS.ln());
    (lo + (hi - lo) * level.clamp(0.0, 1.0)).exp().round()
}

/// Whether `output` is drawn in HDR now.
pub fn in_hdr(output: &smithay::output::Output) -> bool {
    matches!(crate::color::drawing(output), crate::color::Drawing::Hdr { .. })
}

/// A brightness kept as off isn't how a session starts: nobody should
/// sit down to a dark screen and not know why. The first step instead.
pub fn starting_level(kept: f32) -> f32 {
    if off_at(kept) { STEP } else { kept }
}

pub struct Power {
    pub policy: olo_protocol::power_mode::State,
    pub policy_tx: Option<Sender<crate::power_modes::Change>>,
    panel_before_saver: Option<smithay::output::Mode>,
    interactive_boost: bool,
    /// Dimmed by the power mode's dimming at rest (not by looking away):
    /// what leaving such a mode undoes.
    dimmed_at_rest: bool,
    last_activity: Instant,
    caffeinated: bool,
    /// When a timed caffeinated stretch ends.
    caffeinated_until: Option<SystemTime>,
    caffeinated_lid: bool,
    display_asleep: bool,
    /// The built-in display is switched off, its brightness at the
    /// bottom (`off_at`).
    panel_off: bool,
    /// The laptop's lid is closed; logind handles sleep when no outside
    /// display holds the lid switch.
    lid_closed: bool,
    /// Whether an external display was connected at the last lid-switch job.
    lid_external: bool,
    /// Whether the worker's last lid-switch job held logind's inhibitor.
    lid_ok: Arc<std::sync::atomic::AtomicBool>,
    /// Sleep was asked for in this idle stretch (don't ask again).
    slept: bool,
    inhibitors: Vec<WlSurface>,
    /// IPC connections keeping the screens awake while they stay open
    /// (`Request::KeepAwake`), and why.
    pub keep_awake: Vec<(std::rc::Rc<crate::ipc::Conn>, String)>,
    /// A local rule can name the default brightness target. This does
    /// not change which screens are physically built in.
    primary: Option<String>,
    backlight: Option<Control>,
    /// Perceived brightness, 0–1 (simulated when there is no backlight to drive).
    pub brightness: Option<f32>,
    /// The keyboard's backlight, and its level (simulated likewise).
    keyboard: Option<olo_system::backlight::Backlight>,
    keyboard_level: Option<f32>,
    /// The level before a toggle turned it off.
    keyboard_was: f32,
    /// The keyboard light's levels as its hardware changes them by itself
    /// (`Backlight::watch_hw_changed`: an ASUS laptop's light key, which
    /// the kernel handles); taken by state set-up.
    pub keyboard_changed: Option<calloop::channel::Channel<u32>>,
    /// Simulated volume and mute (not the session), for the indicator.
    volume: Option<(f32, bool)>,
    /// The volume after a key, from the worker (session only); taken by
    /// state set-up.
    pub volume_feedback: Option<calloop::channel::Channel<crate::osd::Indicator>>,
    /// The microphone key's muting, pretended (headless: no sound server).
    pub mic_muted: bool,
    /// Airplane mode as simulated without a session (tests).
    pub airplane: bool,
    /// The cameras off, as simulated without a session (tests).
    pub camera_off: bool,
    /// Whether the camera service's outcomes are followed
    /// (`watch_camera`).
    camera_watched: bool,
    /// The presence sensor: the channel its watcher tells the loop on
    /// (the session's), the watcher's stop while it watches (only while
    /// a setting wants it), what it said last, and since when the person
    /// is away.
    pub presence_tx: Option<calloop::channel::Sender<olo_system::presence::Presence>>,
    pub presence_rx: Option<calloop::channel::Channel<olo_system::presence::Presence>>,
    presence_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub present: Option<olo_system::presence::Presence>,
    away_lock: Option<(u32, calloop::RegistrationToken)>,
    /// Since when the person in front looks away, and whether the built-in
    /// display is dimmed for it (`dim_when_looking_away`).
    looked_away_since: Option<Instant>,
    pub(crate) dimmed: bool,
    jobs: Option<Sender<Job>>,
    pub(crate) displays_found: Option<calloop::channel::Channel<Displays>>,
    others: Vec<DisplayLevel>,
    /// The connectors when we last looked, and since when they are so.
    looked: (Vec<String>, Instant),
    /// A brightness changed and is yet to be saved.
    unsaved: bool,
}

impl std::fmt::Debug for Power {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Power").field("status", &self.status()).finish()
    }
}

impl Power {
    pub fn new(is_session: bool) -> Power {
        let (presence_tx, presence_rx) = if is_session {
            let (tx, rx) = calloop::channel::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let (keyboard, keyboard_level, keyboard_changed) = if is_session {
            let k = olo_system::backlight::keyboard();
            // Armed before the level is read: a change between the two
            // reaches the channel, and nothing is lost to the gap.
            let changed = k.as_ref().and_then(|k| {
                let (tx, rx) = calloop::channel::channel();
                k.watch_hw_changed(move |raw| tx.send(raw).is_ok()).map(|()| rx)
            });
            let level = k.as_ref().and_then(|k| k.level());
            (k, level, changed)
        } else {
            (None, Some(0.5), None)
        };
        let lid_ok = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (jobs, volume, volume_feedback, displays_found) = if is_session {
            let (tx, rx) = channel();
            let (feedback, feedback_rx) = calloop::channel::channel();
            let (found, found_rx) = calloop::channel::channel();
            let lid_ok = lid_ok.clone();
            std::thread::Builder::new().name("power".into()).spawn(move || worker(rx, feedback, found, LID_INHIBIT_RETRY, olo_system::power::LidSwitch::default(), lid_ok)).expect("thread");
            (Some(tx), None, Some(feedback_rx), Some(found_rx))
        } else {
            (None, Some((0.5, false)), None, None)
        };
        Power {
            policy: if is_session { Default::default() } else { crate::power_modes::simulated() },
            policy_tx: None,
            panel_before_saver: None,
            interactive_boost: false,
            dimmed_at_rest: false,
            last_activity: Instant::now(),
            caffeinated: false,
            caffeinated_until: None,
            caffeinated_lid: false,
            display_asleep: false,
            panel_off: false,
            lid_closed: false,
            lid_external: false,
            lid_ok,
            looked_away_since: None,
            dimmed: false,
            slept: false,
            inhibitors: Vec::new(),
            keep_awake: Vec::new(),
            primary: None,
            backlight: (!is_session).then_some(Control::Simulated),
            brightness: (!is_session).then_some(1.0),
            keyboard,
            keyboard_level,
            keyboard_was: 0.5,
            keyboard_changed,
            volume,
            volume_feedback,
            mic_muted: false,
            airplane: false,
            camera_off: false,
            camera_watched: false,
            presence_tx,
            presence_rx,
            presence_stop: None,
            present: None,
            away_lock: None,
            jobs,
            displays_found,
            others: Vec::new(),
            looked: (Vec::new(), Instant::now()),
            unsaved: false,
        }
    }

    /// Whether the displays are lit: not asleep, not dimmed, and the
    /// built-in one not switched off at the bottom of its brightness.
    pub fn lit(&self) -> bool {
        self.brightness.is_some() && self.awake() && !self.dimmed
    }

    /// Whether the displays are awake: not asleep, and the built-in one
    /// not switched off (dimmed is still awake).
    pub fn awake(&self) -> bool {
        !self.display_asleep && !self.panel_off && !self.lid_closed
    }

    pub(crate) fn save_brightness_later(&mut self) {
        self.unsaved = true
    }

    pub(crate) fn default_panel(&self, connector: &str) -> bool {
        self.primary.as_deref().map_or_else(|| is_internal(connector), |name| name == connector)
    }

    pub(crate) fn brightness_for(&self, connector: &str) -> Option<f32> {
        if self.default_panel(connector) { self.brightness } else { self.display_brightness(connector) }
    }

    /// The level of an independently controlled screen.
    pub fn display_brightness(&self, connector: &str) -> Option<f32> {
        self.others.iter().find(|e| e.output == connector).map(|e| e.level)
    }

    fn send(&self, job: Job) {
        if let Some(tx) = &self.jobs {
            let _ = tx.send(job);
        }
    }

    fn apply_brightness(&self, level: f32) {
        if let Some(b) = &self.backlight {
            b.set_level(self, level);
        }
    }

    fn apply_keyboard(&self, level: f32) {
        if let Some(k) = &self.keyboard {
            self.send(Job::KeyboardBacklight(olo_system::backlight::to_raw(level, k.max)));
        }
    }

    /// For the app_server after this one (`handover`): caffeinated, until
    /// when (seconds since the epoch), and with the lid closed too.
    pub fn caffeine_handover(&self) -> (bool, Option<u64>, bool) {
        (self.caffeinated, self.caffeinated_until.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()), self.caffeinated_lid)
    }

    pub fn caffeinated(&self) -> bool {
        self.caffeinated
    }

    pub fn status(&self) -> PowerStatus {
        PowerStatus {
            policy: self.policy.clone(),
            caffeinated: self.caffeinated,
            idle_seconds: self.last_activity.elapsed().as_secs(),
            display_asleep: self.display_asleep,
            dimmed: self.dimmed,
            app_inhibitors: (self.inhibitors.len() + self.keep_awake.len()) as u32,
            brightness: self.brightness,
            panel_off: self.panel_off,
            screen_saver: false,
            caffeinated_until: self.caffeinated_until.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
            caffeinated_lid: self.caffeinated_lid,
            keyboard_backlight: self.keyboard_level,
            locked: false,
            rescue: false,
            auto_approve_until: None,
            auto_approve_rejected: false,
        }
    }

    pub fn display_asleep(&self) -> bool {
        self.display_asleep
    }
}

/// The lid-switch inhibitor the power worker drives: logind's on this
/// host, a scripted one in tests.
trait LidInhibitor {
    fn held(&self) -> bool;
    fn sync(&mut self, wanted: bool, renew: bool) -> Result<(), String>;
}

impl LidInhibitor for olo_system::power::LidSwitch {
    fn held(&self) -> bool {
        olo_system::power::LidSwitch::held(self)
    }

    fn sync(&mut self, wanted: bool, renew: bool) -> Result<(), String> {
        olo_system::power::LidSwitch::sync(self, wanted, renew).map_err(|e| e.to_string())
    }
}

/// What the worker keeps between jobs.
struct Worker<L> {
    inhibitor: Option<olo_system::power::Inhibitor>,
    lid_switch: L,
    /// Whether logind's lid switch is to be held for an external display.
    lid_wanted: bool,
    /// Whether a held lid switch still needs to be replaced after logind returned.
    lid_renew: bool,
    /// How many retries of the lid switch have been scheduled.
    lid_retries: u8,
    lid_ok: Arc<std::sync::atomic::AtomicBool>,
    feedback: calloop::channel::Sender<crate::osd::Indicator>,
    found: calloop::channel::Sender<Displays>,
    /// Displays we could not read (said once).
    warned: std::collections::HashSet<std::path::PathBuf>,
}

fn worker<L: LidInhibitor>(
    rx: Receiver<Job>,
    feedback: calloop::channel::Sender<crate::osd::Indicator>,
    found: calloop::channel::Sender<Displays>,
    retry_delay: Duration,
    lid_switch: L,
    lid_ok: Arc<std::sync::atomic::AtomicBool>,
) {
    // The sleep key is Olo's (power.rs `keys::SLEEP`): the Do Not Disturb
    // key of Apple's row (a Magic Keyboard's, a MacBook's own) sends it,
    // and logind would suspend on it. Held for the session (let go if
    // app_server goes).
    let _sleep_key = olo_system::power::inhibit("handle-suspend-key", "Olo", "Olo handles the sleep key (an Apple keyboard's Do Not Disturb sends it)", true)
        .map_err(|e| warn!("can't take the sleep key from logind: {e}"))
        .ok();
    // The power button too: logind shut down on a press; Olo does what
    // Preferences ▸ Keyboard says (power_button.rs). Held for the session.
    let _power_key =
        olo_system::power::inhibit("handle-power-key", "Olo", "Olo handles the power button (Preferences ▸ Keyboard)", true).map_err(|e| warn!("can't take the power button from logind: {e}")).ok();
    let mut w = Worker { inhibitor: None, lid_switch, lid_wanted: false, lid_renew: false, lid_retries: 0, lid_ok, feedback, found, warned: Default::default() };
    let mut retry: Option<Instant> = None;
    loop {
        let job = match retry {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(job) => Some(job),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    retry = None;
                    None
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(job) => Some(job),
                Err(_) => break,
            },
        };
        if let Some(mut job) = job {
            // Only the newest brightness matters (a held key repeats).
            loop {
                let same = |a: &Job, b: &Job| match (a, b) {
                    (Job::Brightness(x, _), Job::Brightness(y, _)) => x == y,
                    (Job::Monitor(x, _), Job::Monitor(y, _)) => x == y,
                    _ => false,
                };
                if !matches!(job, Job::Brightness(..) | Job::Monitor(..)) {
                    break;
                }
                match rx.try_recv() {
                    Ok(next) if same(&job, &next) => job = next,
                    Ok(next) => {
                        run(job, &mut w);
                        job = next;
                    }
                    Err(_) => break,
                }
            }
            run(job, &mut w);
        } else {
            let result = w.lid_switch.sync(w.lid_wanted, w.lid_renew);
            w.lid_ok.store(result.is_ok(), std::sync::atomic::Ordering::Relaxed);
            if let Err(e) = result {
                warn!("power: {e}");
            } else {
                w.lid_renew = false;
                w.lid_retries = 0;
            }
        }
        if w.lid_wanted && (!w.lid_switch.held() || w.lid_renew) && w.lid_retries < LID_INHIBIT_RETRIES {
            if retry.is_none() {
                let wait = retry_delay.saturating_mul(1u32 << w.lid_retries.min(4)).min(LID_INHIBIT_MAX_WAIT);
                retry = Some(Instant::now() + wait);
                w.lid_retries += 1;
            }
        } else {
            retry = None;
        }
    }
}

/// A write carries the device that supplied its range. A late udev
/// record cannot redirect an already queued slider change.
#[derive(Clone, PartialEq)]
enum Control {
    Backlight(Arc<Backlight>),
    Hid(Arc<olo_system::hid_monitor::HidMonitor>),
    Simulated,
}

impl Control {
    fn set_level(&self, power: &Power, level: f32) {
        match self {
            Self::Backlight(b) => power.send(Job::Brightness(b.clone(), olo_system::backlight::to_raw(level, b.max))),
            Self::Hid(m) => power.send(Job::Monitor(m.clone(), level)),
            Self::Simulated => {}
        }
    }
}

/// The worker supplies the default panel and the independent controls
/// together. Only the power worker opens devices.
pub(crate) struct Displays {
    connectors: Vec<String>,
    primary: Option<String>,
    backlight: Option<Control>,
    others: Vec<DisplayLevel>,
}

impl Displays {
    fn backlights(connectors: Vec<String>, lights: Backlights) -> Self {
        let primary = lights.primary_connector().map(str::to_owned);
        let present = primary.as_ref().map_or_else(|| connectors.iter().any(|name| is_internal(name)), |main| connectors.contains(main));
        let backlight = lights.internal().filter(|b| present && b.level().is_some()).map(|b| Control::Backlight(Arc::new(b.clone())));
        let mut others = Vec::new();
        for name in &connectors {
            if is_internal(name) && primary.as_ref().is_none_or(|main| main == name) {
                continue;
            }
            if let Some(b) = lights.for_connector(name)
                && let Some(level) = b.level()
            {
                others.push(DisplayLevel { output: name.clone(), level, control: Control::Backlight(Arc::new(b.clone())) });
            }
        }
        Self { connectors, primary, backlight, others }
    }

    /// Prefer a connector's kernel backlight. On Apple silicon the
    /// Studio Display accepts USB writes without changing the picture.
    fn add_monitors(&mut self, warned: &mut std::collections::HashSet<std::path::PathBuf>) {
        let mut monitors: Option<Vec<olo_system::hid_monitor::HidMonitor>> = None;
        for name in &self.connectors {
            if is_internal(name) || self.others.iter().any(|e| &e.output == name) {
                continue;
            }
            let Some(maker) = olo_system::edid::for_connector(name).map(|e| e.maker) else { continue };
            let monitors = monitors.get_or_insert_with(olo_system::hid_monitor::all);
            let Some(i) = monitors.iter().position(|m| m.edid_vendor() == Some(maker.as_str())) else { continue };
            let m = monitors.remove(i);
            match m.level() {
                Ok(level) => self.others.push(DisplayLevel { output: name.clone(), level, control: Control::Hid(Arc::new(m)) }),
                Err(e) if warned.insert(m.path.clone()) => {
                    warn!(path = %m.path.display(), "can't read the display's brightness: {e} (is data/udev/70-olo-displays.rules installed?)");
                }
                Err(_) => {}
            }
        }
    }
}

/// How long the worker waits before taking logind's lid switch again
/// after logind refused it (a service restarting, a bus not up yet).
const LID_INHIBIT_RETRY: Duration = Duration::from_secs(5);
/// How many retries the worker makes before waiting for the next display
/// or wake report.
const LID_INHIBIT_RETRIES: u8 = 5;
const LID_INHIBIT_MAX_WAIT: Duration = Duration::from_secs(60);

fn run<L: LidInhibitor>(job: Job, w: &mut Worker<L>) {
    use olo_system::{audio, backlight, power};
    let Worker { inhibitor, lid_switch, lid_wanted, lid_renew, lid_retries, lid_ok, feedback, found, warned } = w;
    let volume_key = matches!(job, Job::Volume(_) | Job::ToggleMute);
    let r: Result<(), String> = match job {
        Job::Caffeinate { on: true, lid } => {
            *inhibitor = None;
            let what = if lid { "sleep:idle:handle-lid-switch" } else { "sleep:idle" };
            power::inhibit(what, "Olo", "Caffeinated", true).map(|i| *inhibitor = Some(i)).map_err(|e| e.to_string())
        }
        Job::Caffeinate { on: false, .. } => {
            *inhibitor = None;
            Ok(())
        }
        Job::LidSwitch { hold, renew } => {
            *lid_wanted = hold;
            *lid_retries = 0;
            if !hold {
                *lid_renew = false;
            } else if renew {
                *lid_renew = true;
            }
            let result = lid_switch.sync(*lid_wanted, *lid_renew);
            lid_ok.store(result.is_ok(), std::sync::atomic::Ordering::Relaxed);
            if result.is_ok() {
                *lid_renew = false;
            }
            result
        }
        Job::Brightness(b, raw) => b.set_raw(raw).map_err(|e| e.to_string()),
        Job::Monitor(m, level) => m.set_level(level).map_err(|e| e.to_string()),
        Job::KeyboardBacklight(raw) => match backlight::keyboard() {
            Some(b) => b.set_raw(raw).map_err(|e| e.to_string()),
            None => Ok(()),
        },
        Job::Suspend => power::suspend().map_err(|e| e.to_string()),
        Job::Volume(delta) => audio::volume()
            .and_then(|v| {
                audio::set_volume((v.level + delta).clamp(0.0, 1.0))?;
                if v.muted { audio::set_muted(false) } else { Ok(()) }
            })
            .map_err(|e| e.to_string()),
        Job::ToggleMute => audio::toggle_mute().map_err(|e| e.to_string()),
        Job::ToggleMicMute => audio::toggle_input_mute().map(|muted| _ = feedback.send(crate::osd::Indicator::Microphone { muted })).map_err(|e| e.to_string()),
        Job::ToggleAirplane => olo_system::rfkill::toggle_airplane().map(|on| _ = feedback.send(crate::osd::Indicator::Airplane { on })).map_err(|e| e.to_string()),
        Job::CameraUnserved => {
            warn!("camera key: Olo's camera service isn't installed (Olo Doctor installs it)");
            let key = crate::osd::CameraKey::unserved(std::path::Path::new("/sys"), std::path::Path::new(olo_system::camera::RUN));
            let _ = feedback.send(crate::osd::Indicator::Camera(key));
            Ok(())
        }
        Job::FindDisplays(connectors) => {
            let mut result = Displays::backlights(connectors, Backlights::discover());
            result.add_monitors(warned);
            let _ = found.send(result);
            Ok(())
        }
    };
    if let Err(e) = r {
        warn!("power: {e}");
    }
    if volume_key && let Ok(v) = audio::volume() {
        let _ = feedback.send(crate::osd::Indicator::Volume { level: v.level, muted: v.muted });
    }
}

/// A screen nobody sits at (an agent's: `OLO_SCREEN`) is never idle: no
/// saver, no blanking, no sleep and no lock, whatever its settings say.
/// olo-screen writes them so, but the "agent" screen started its saver
/// five minutes after an in-place restart, then locked itself with the
/// person's lock screen, and stayed locked through every restart after
/// (2026-11-07). Its lock comes only when asked for (`Request::Lock`).
pub(crate) fn unattended() -> bool {
    static UNATTENDED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *UNATTENDED.get_or_init(|| std::env::var_os("OLO_SCREEN").is_some_and(|s| !s.is_empty()))
}

impl<B: Backend> AnvilState<B> {
    pub fn select_power_mode(&mut self, mode: olo_protocol::power_mode::Mode) -> Result<(), String> {
        if !self.power.policy.modes.as_ref().is_some_and(|m| m.available.contains(&mode)) {
            return Err("This power mode is unavailable".into());
        }
        if let Some(tx) = &self.power.policy_tx {
            return tx.send(crate::power_modes::Change::Select(mode)).map_err(|_| "The power service has stopped".into());
        }
        let mut policy = self.power.policy.clone();
        if let Some(m) = &mut policy.modes {
            m.active = mode;
        }
        self.apply_power_policy(policy);
        Ok(())
    }

    pub fn apply_power_policy(&mut self, policy: olo_protocol::power_mode::State) {
        self.power.policy = policy;
        self.apply_mode_choices();
        self.power_changed();
    }

    /// The power mode in use, if it is known.
    fn mode(&self) -> Option<olo_protocol::power_mode::Mode> {
        self.power.policy.modes.as_ref().map(|m| m.active)
    }

    /// Whether the mode in use keeps the built-in display to 60 Hz, dims
    /// it at rest, and favours the app in front after input: as the mode
    /// comes, or as the person chose for it (`PowerSettings::modes`).
    fn limits_refresh(&self) -> bool {
        self.mode().is_some_and(|m| self.settings.power.limits_refresh(m))
    }

    fn dims_at_rest(&self) -> bool {
        self.mode().is_some_and(|m| self.settings.power.dims_at_rest(m))
    }

    fn boosts_after_input(&self) -> bool {
        self.mode().is_some_and(|m| self.settings.power.boosts_after_input(m))
    }

    /// What the mode in use does in the session, put in force: after the
    /// mode changed, and after the person changed what a mode does.
    pub fn apply_mode_choices(&mut self) {
        if self.power.interactive_boost && !self.boosts_after_input() {
            self.power.interactive_boost = false;
            crate::realtime::burst(false);
        }
        // (It does nothing where the display is already as wanted.)
        self.apply_saver_refresh();
        if self.power.dimmed_at_rest && !self.dims_at_rest() {
            self.power.dimmed_at_rest = false;
            if self.power.dimmed {
                self.undim("the power mode no longer dims at rest");
            }
        }
    }

    /// Cap only the panel's refresh, at the chosen resolution. Its saved
    /// display mode always describes what the person wants after Saver.
    pub fn apply_saver_refresh(&mut self) {
        let Some(panel) = self.connected_outputs().find(|o| is_internal(&o.name())).cloned() else {
            self.power.panel_before_saver = None;
            return;
        };
        let Some(now) = panel.current_mode() else { return };
        let want = if self.limits_refresh() {
            if now.refresh <= 60_000 {
                return;
            }
            let Some(capped) = panel.modes().into_iter().filter(|m| m.size == now.size && m.refresh <= 60_000).max_by_key(|m| m.refresh) else { return };
            self.power.panel_before_saver = Some(now);
            capped
        } else {
            let Some(previous) = self.power.panel_before_saver.take() else { return };
            if !panel.modes().contains(&previous) {
                return;
            }
            previous
        };
        if let Err(e) = self.backend_data.set_mode(&panel, want) {
            warn!(?e, "could not apply panel refresh policy");
        } else {
            self.backend_data.reset_buffers(&panel);
            self.ipc.broadcast(Event::OutputsChanged { outputs: self.output_infos() });
        }
    }

    pub fn panel_mode_chosen(&mut self, mode: smithay::output::Mode) {
        self.power.panel_before_saver = self.limits_refresh().then_some(mode);
    }

    /// Watch the presence sensor while a setting wants it (locking when
    /// the person walks away, waking when they come back), not otherwise:
    /// the watcher waits on the sensor's buffer, which says only changes.
    pub fn presence_settings(&mut self) {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        self.update_away_lock();
        let s = &self.settings.power;
        let want = self.away_delay() > 0 || s.wake_on_return || s.dim_when_looking_away;
        let p = &mut self.power;
        match (want, p.presence_stop.is_some()) {
            (true, false) => {
                let Some(tx) = p.presence_tx.clone() else { return };
                let stop = Arc::new(AtomicBool::new(false));
                let stopped = stop.clone();
                if olo_system::presence::watch(move |now| !stopped.load(Ordering::Relaxed) && tx.send(now).is_ok()).is_some() {
                    info!("watching the presence sensor");
                    p.presence_stop = Some(stop);
                } else {
                    info!("no presence sensor to watch (or Olo's rule isn't installed)");
                }
            }
            (false, true) => {
                if let Some(stop) = p.presence_stop.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                (p.present, p.looked_away_since) = (None, None);
                if p.dimmed {
                    self.undim("dimming when looking away was turned off");
                }
            }
            _ => {}
        }
    }

    /// The sensor said where the person looks: the built-in display dimmed
    /// once they've looked away for [`DIM_AFTER`], back as they look again.
    fn attention_changed(&mut self, now: olo_system::presence::Presence) {
        let on = self.settings.power.dim_when_looking_away;
        if !(on && now.present && now.attentive == Some(false)) {
            self.power.looked_away_since = None;
            // (Gone, they come back to it dimmed; looking, it's back.)
            if self.power.dimmed && (now.attentive == Some(true) || !on) {
                self.undim("the person looks at the screen again");
            }
            return;
        }
        if self.power.looked_away_since.is_some() {
            return;
        }
        self.power.looked_away_since = Some(Instant::now());
        let _ = self.handle.insert_source(calloop::timer::Timer::from_duration(DIM_AFTER), move |_, _, state| {
            let p = &state.power;
            if p.looked_away_since.is_some_and(|t| t.elapsed() >= DIM_AFTER) && state.settings.power.dim_when_looking_away && !p.display_asleep && !p.dimmed {
                state.dim();
            }
            calloop::timer::TimeoutAction::Drop
        });
    }

    fn dim(&mut self) {
        let p = &mut self.power;
        p.dimmed = true;
        if let Some(level) = p.brightness {
            p.apply_brightness(level * DIM_TO);
        }
        self.dim_hdr_panel();
        info!("the person looks away: the display dimmed");
        self.power_changed();
    }

    fn dim_hdr_panel(&mut self) {
        let panel = self.connected_outputs().find(|o| self.power.default_panel(&o.name()) && in_hdr(o)).cloned();
        if let Some(panel) = panel {
            if let Err(e) = self.apply_color(&panel) {
                warn!(?e, "could not adjust panel white");
            }
            self.backend_data.wake(Some(std::slice::from_ref(&panel)));
        }
    }

    fn undim(&mut self, why: &str) {
        let p = &mut self.power;
        p.dimmed = false;
        p.looked_away_since = None;
        if let Some(level) = p.brightness
            && !p.display_asleep
        {
            p.apply_brightness(level);
        }
        self.dim_hdr_panel();
        info!("{why}: the display's brightness back");
        self.power_changed();
    }

    /// The presence sensor said something new.
    pub fn presence_changed(&mut self, now: olo_system::presence::Presence) {
        let s = self.settings.power.clone();
        self.power.present = Some(now);
        self.attention_changed(now);
        self.update_away_lock();
        if now.present && s.wake_on_return && self.power.display_asleep {
            info!("the person came back: displays awake");
            self.power_activity();
        }
    }

    fn away_delay(&self) -> u32 {
        if self.settings.security.automatic_locking() { self.settings.power.lock_when_away_seconds } else { 0 }
    }

    /// Changing the delay or resuming automatic locks starts a fresh wait.
    /// An unrelated settings save must not postpone an existing deadline.
    fn update_away_lock(&mut self) {
        let delay = self.away_delay();
        let away = self.power.present.is_some_and(|p| !p.present);
        if let Some((seconds, timer)) = self.power.away_lock {
            if away && seconds == delay {
                return;
            }
            self.handle.remove(timer);
            self.power.away_lock = None;
        }
        if !away || delay == 0 || self.lock.locked() {
            return;
        }
        let timer = calloop::timer::Timer::from_duration(Duration::from_secs(delay.into()));
        if let Ok(token) = self.handle.insert_source(timer, |_, _, state| {
            state.away_timeout();
            calloop::timer::TimeoutAction::Drop
        }) {
            self.power.away_lock = Some((delay, token));
        }
    }

    fn away_timeout(&mut self) {
        if self.power.away_lock.take().is_some() && self.away_delay() > 0 && !self.lock.locked() {
            info!("the person walked away");
            self.lock_screen();
        }
    }

    pub fn power_status(&self) -> olo_protocol::PowerStatus {
        // (The built-in display in HDR: its brightness is SDR's white.)
        let hdr = self.connected_outputs().find(|o| self.power.default_panel(&o.name()) && in_hdr(o)).map(|o| sdr_level(crate::color::applied(o).sdr_nits));
        olo_protocol::PowerStatus {
            brightness: hdr.or(self.power.brightness),
            screen_saver: self.saver.running(),
            locked: self.lock.locked(),
            rescue: self.rescue.is_some(),
            auto_approve_until: self.auto_approve_until(),
            ..self.power.status()
        }
    }

    pub fn power_changed(&mut self) {
        self.follow_sensors();
        self.send_power_change(self.power_status());
    }

    pub(crate) fn send_power_change(&mut self, status: PowerStatus) {
        self.backend_data.wake(None);
        self.ipc.broadcast(Event::PowerChanged { status });
    }

    /// One timer per interaction, with no per-input IPC. Move the deadline
    /// forward using the activity timestamp the idle policy already keeps.
    fn boost_interaction(&mut self) {
        if !B::IS_SESSION || self.power.interactive_boost || !self.boosts_after_input() {
            return;
        }
        const TAIL: Duration = Duration::from_millis(200);
        self.power.interactive_boost = true;
        crate::realtime::burst(true);
        let _ = self.handle.insert_source(calloop::timer::Timer::from_duration(TAIL), |_, _, state| {
            if !state.power.interactive_boost {
                return calloop::timer::TimeoutAction::Drop;
            }
            let elapsed = state.power.last_activity.elapsed();
            if elapsed < TAIL {
                return calloop::timer::TimeoutAction::ToDuration(TAIL - elapsed);
            }
            state.power.interactive_boost = false;
            crate::realtime::burst(false);
            calloop::timer::TimeoutAction::Drop
        });
    }

    /// Any input: the user is here.
    pub fn power_activity(&mut self) {
        self.boost_interaction();
        let seat = self.seat.clone();
        self.idle_notifier_state.notify_activity(&seat);
        let p = &mut self.power;
        p.last_activity = Instant::now();
        // (Whoever touches it now may not be who left it: below.)
        let came_back = p.display_asleep || p.slept;
        p.slept = false;
        // (Touching anything is looking: dimmed, it's back.)
        if p.dimmed {
            p.dimmed = false;
            p.looked_away_since = None;
            if let Some(level) = p.brightness
                && !p.display_asleep
            {
                p.apply_brightness(level);
            }
            self.dim_hdr_panel();
            info!("input: the display's brightness back");
            self.power_changed();
        }
        let p = &mut self.power;
        if p.display_asleep {
            p.display_asleep = false;
            if let Some(level) = p.brightness {
                p.apply_brightness(level);
            }
            if let Some(level) = p.keyboard_level {
                p.apply_keyboard(level);
            }
            info!("displays awake");
            self.backend_data.set_displays_on(true);
            self.power_changed();
        }
        if came_back {
            self.panel_back_on();
        }
        self.saver_activity();
    }

    /// The built-in display, switched off at the bottom of its
    /// brightness, back on at the first step. Off lasts while whoever
    /// chose it is there: once the displays have slept for idleness (or
    /// the computer was put to sleep for it: `slept`), the first touch
    /// brings the panel back with them, so nobody comes back to a dark
    /// screen and can't tell why. (A sleep the person asked for, the lid
    /// or the power button, isn't known here: it comes back as it was.)
    fn panel_back_on(&mut self) {
        if !self.power.panel_off {
            return;
        }
        let internal = self.connected_outputs().find(|o| self.power.default_panel(&o.name())).cloned();
        match internal {
            Some(o) if in_hdr(&o) => self.step_sdr_white(&o, STEP),
            _ => self.set_brightness(STEP),
        }
    }

    /// Every [`TICK`]: turn displays off or sleep if idle long enough.
    pub fn power_tick(&mut self) {
        self.ensure_locker();
        self.power_displays_tick();
        self.saver_tick();
        let saver = self.settings.screen_saver.clone();
        if saver.never_fade.is_some() && self.pointer_corner() == saver.never_fade {
            self.power.last_activity = Instant::now();
        }
        let before = self.power.inhibitors.len() + self.power.keep_awake.len();
        self.power.inhibitors.retain(|s| s.is_alive());
        self.power.keep_awake.retain(|(c, _)| !c.is_dead());
        let pruned = self.power.inhibitors.len() + self.power.keep_awake.len() != before;
        self.auto_approve_tick();
        if self.power.caffeinated_until.is_some_and(|t| SystemTime::now() >= t) {
            info!("caffeinated time is up");
            self.set_caffeinated(false, None, false);
        }
        let settings = self.settings.power.clone();
        let dims_at_rest = self.dims_at_rest();
        let p = &mut self.power;
        let awake = p.caffeinated || !p.inhibitors.is_empty() || !p.keep_awake.is_empty() || unattended();
        if awake {
            p.last_activity = Instant::now();
        }
        // Programs watching for idle (ext-idle-notify) aren't told while
        // something keeps the machine awake.
        self.idle_notifier_state.set_is_inhibited(awake);
        let p = &mut self.power;
        let idle = p.last_activity.elapsed();
        let mut changed = pruned;
        let mut lock = false;
        let mut went_dark = false;
        let minutes = |m: u32| Duration::from_secs(m as u64 * 60);
        // On the lock screen nobody is working, so the displays go off a
        // minute after the last input. While the screen saver draws over
        // the lock screen, Power's own time applies instead: the saver locks
        // after more than a minute idle, so the lock screen's minute would
        // turn the displays off on the next tick, five seconds into the saver.
        let (display_off, sleep) = settings.idle_minutes(p.policy.on_battery);
        let display_off = if self.lock.locked() && !self.saver.running() { 1 } else { display_off };
        let saver_dim = dims_at_rest && !awake && !p.dimmed && !p.display_asleep && !p.panel_off && idle >= Duration::from_secs(30);
        if saver_dim {
            p.dimmed_at_rest = true;
            p.dimmed = true;
            if let Some(level) = p.brightness {
                p.apply_brightness(level * DIM_TO);
            }
            changed = true;
        }
        if display_off > 0 && idle >= minutes(display_off) && !p.display_asleep {
            p.display_asleep = true;
            p.apply_brightness(0.0);
            if p.keyboard.is_some() {
                p.send(Job::KeyboardBacklight(0));
            }
            info!(?idle, "displays asleep");
            changed = true;
            went_dark = true;
            lock = settings.lock_on_display_off;
        }
        let display_asleep = p.display_asleep;
        if sleep > 0 && idle >= minutes(sleep) && !p.slept {
            p.slept = true;
            if p.jobs.is_some() {
                info!(?idle, "sleeping");
                p.send(Job::Suspend);
            } else {
                info!(?idle, "would sleep now (not the session)");
            }
        }
        // (A window programs watch is lost as the displays fall asleep:
        // input could wake them before the next tick.)
        if went_dark {
            self.sight_tick();
        }
        if display_asleep {
            self.stop_screen_saver();
        } else if saver.enabled && saver.run_minutes > 0 && idle >= minutes(saver.run_minutes) {
            self.start_screen_saver(false);
        }
        if self.saver.running() && saver.lock && idle >= minutes(saver.lock_minutes.max(saver.run_minutes)) {
            lock = true;
        }
        if lock && self.settings.security.automatic_locking() && !self.lock.locked() {
            self.lock_screen();
        }
        if saver_dim {
            self.dim_hdr_panel();
        }
        if went_dark {
            self.backend_data.set_displays_on(false);
        }
        if changed {
            self.power_changed();
        }
    }

    /// Caffeinated mode on (until turned off, or for `minutes`; through
    /// lid closes with `lid`) or off.
    pub fn set_caffeinated(&mut self, on: bool, minutes: Option<u32>, lid: bool) {
        let until = minutes.filter(|_| on).map(|m| SystemTime::now() + Duration::from_secs(m as u64 * 60));
        let lid = on && lid;
        let p = &mut self.power;
        if p.caffeinated == on && p.caffeinated_lid == lid && until.is_none() && p.caffeinated_until.is_none() {
            return;
        }
        if p.caffeinated != on || p.caffeinated_lid != lid {
            p.send(Job::Caffeinate { on, lid });
        }
        p.caffeinated = on;
        p.caffeinated_lid = lid;
        p.caffeinated_until = until;
        info!(on, ?minutes, lid, "caffeinated");
        self.power_activity();
        self.power_changed();
    }

    /// `output`'s brightness as it shows: in HDR, SDR's white
    /// ([`sdr_level`]), else its backlight's or its own control's.
    pub fn level_of(&self, output: &smithay::output::Output) -> Option<f32> {
        if in_hdr(output) {
            return Some(sdr_level(crate::color::applied(output).sdr_nits));
        }
        self.power.brightness_for(&output.name())
    }

    /// The built-in display's brightness (kept for it), as the person
    /// sets it.
    pub fn set_brightness(&mut self, level: f32) {
        self.set_brightness_by(level, true);
    }

    /// The built-in display's brightness, set by the person (`chosen`: the
    /// keys, the slider) or by the room's light (sensors.rs).
    pub fn set_brightness_by(&mut self, level: f32, chosen: bool) {
        let level = level.clamp(0.0, 1.0);
        let internal = self.connected_outputs().find(|o| self.power.default_panel(&o.name())).cloned();
        if chosen && let Some(o) = &internal {
            self.brightness_chosen(&o.name(), level);
        }
        // In HDR its backlight does nothing: SDR's white, as the keys
        // move ([`sdr_level`]).
        if let Some(o) = internal.as_ref().filter(|o| in_hdr(o)) {
            self.set_sdr_level(&o.clone(), level);
            return;
        }
        let Some(_) = self.power.brightness else { return };
        self.power.brightness = Some(level);
        if !self.power.display_asleep {
            self.power.apply_brightness(level);
        }
        if let Some(o) = internal {
            self.keep_brightness(&o, level);
        }
        self.set_panel_off(off_at(level));
        self.power_changed();
        // A display's brightness is part of what's said of the displays
        // (`OutputInfo::brightness`): whoever shows it is told. (Untold,
        // Preferences' slider went back to the level it had before.)
        self.ipc.broadcast(Event::OutputsChanged { outputs: self.output_infos() });
    }

    /// SDR's white at `level` as the person set it (the keys, the slider):
    /// on the sensors' panel, while it follows the light, a fade under way
    /// ends and their bias from the light is kept, as without HDR
    /// (`brightness_chosen`). Without this, a key in HDR was undone by
    /// the next change of the light.
    fn set_sdr_level_chosen(&mut self, output: &smithay::output::Output, level: f32) {
        self.brightness_chosen(&output.name(), level.clamp(0.0, 1.0));
        self.set_sdr_level(output, level);
    }

    /// The brightness of a display in HDR: SDR's white at `level`
    /// ([`sdr_nits_at`]), kept for the display; the built-in panel's
    /// bottom is off here too (in HDR its backlight isn't what's moved,
    /// and the least of SDR's white is still light).
    fn set_sdr_level(&mut self, output: &smithay::output::Output, level: f32) {
        let key = crate::desktop::display_key(output);
        self.settings.display.config_mut(&key, &output.name()).sdr_nits = Some(sdr_nits_at(level));
        if let Err(e) = self.apply_color(output) {
            warn!("SDR's white on {}: {e}", output.name());
        }
        // Saved on the next tick (keys repeat, a slider is dragged).
        self.power.save_brightness_later();
        if self.power.default_panel(&output.name()) {
            self.set_panel_off(off_at(level));
            self.power_changed();
        }
        self.ipc.broadcast(Event::OutputsChanged { outputs: self.output_infos() });
        self.remote_displays_changed();
    }

    /// The built-in display switched off (its brightness at the bottom),
    /// or back on.
    fn set_panel_off(&mut self, off: bool) {
        if self.power.panel_off == off {
            return;
        }
        self.power.panel_off = off;
        // (A monitor set to Off lights while this panel is dark, if no
        // other screen is lit: `apply_mirroring`. It also syncs the panel.)
        self.apply_mirroring();
        self.sync_lid_panel();
        // (Locked: the keyboard to the password box, which moved.)
        self.lock_guard_focus();
    }

    /// Whether `output` is dark whatever it is set to: the built-in
    /// panel the brightness slider has put at the bottom. Such a screen
    /// isn't counted as lit. (Not one under the closed lid: with every
    /// monitor set to Off, closing it leaves no screen the person chose,
    /// and the computer sleeps as logind has it, no monitor lit.)
    pub(crate) fn dark_anyway(&self, output: &smithay::output::Output) -> bool {
        let name = output.name();
        is_internal(&name) && self.power.panel_off && self.power.default_panel(&name)
    }

    /// Backlights still belong to their connectors while the lid hides them.
    fn connected_outputs(&self) -> impl Iterator<Item = &smithay::output::Output> {
        self.space.outputs().chain(self.mirrors.iter()).chain(self.lid_hidden.iter())
    }

    /// Turning off the last active monitor can make logind suspend a
    /// laptop whose lid is already closed. Keep the inhibitor until unplug.
    pub(crate) fn sync_lid_inhibit(&mut self) {
        self.set_lid_inhibit(false);
    }

    /// Take logind's lid switch again: logind dropped the old lock when
    /// it restarted, and the switch has to be held before the next lid press.
    pub(crate) fn reassert_lid_inhibit(&mut self) {
        self.set_lid_inhibit(true);
    }

    /// Feed logind's lid reports and wake/return refreshes into the
    /// compositor's event loop.
    pub(crate) fn watch_lid_events(&mut self, lid_rx: smithay::reexports::calloop::channel::Channel<bool>, again_rx: smithay::reexports::calloop::channel::Channel<()>) {
        if let Err(e) = self.handle.insert_source(lid_rx, |event, _, state| {
            if let smithay::reexports::calloop::channel::Event::Msg(closed) = event {
                state.lid_changed(closed);
            }
        }) {
            warn!("can't receive lid changes: {e}");
        }
        if let Err(e) = self.handle.insert_source(again_rx, |event, _, state| {
            if let smithay::reexports::calloop::channel::Event::Msg(()) = event {
                state.reassert_lid_inhibit();
            }
        }) {
            warn!("can't receive logind returns: {e}");
        }
    }

    fn set_lid_inhibit(&mut self, renew: bool) {
        let external = self.backend_data.external_connector_connected() || self.connected_outputs().any(|o| is_outside_connector(&o.name()));
        let confirmed = self.power.lid_ok.load(std::sync::atomic::Ordering::Relaxed);
        if renew || self.power.lid_external != external || !confirmed {
            self.power.lid_external = external;
            self.power.send(Job::LidSwitch { hold: external, renew });
        }
    }

    pub fn lid_changed(&mut self, closed: bool) {
        if self.power.lid_closed != closed {
            self.power.lid_closed = closed;
            self.displays_changed();
            // (Which screen stays lit with every monitor Off depends on
            // the lid too: `remap_mirrors`.)
            self.apply_mirroring();
        }
    }

    pub fn sync_lid_panel(&mut self) {
        // One lid covers every panel. The brightness slider controls only
        // the default one, even before discovery has named its connector.
        let panels: Vec<_> = self.connected_outputs().filter(|o| is_internal(&o.name())).cloned().collect();
        let default = panels.iter().find(|o| self.power.default_panel(&o.name()));
        for output in &panels {
            // (Dark, too, while switched off in Preferences ▸ Display:
            // neither the lid opening nor the brightness brings it back.)
            let dark = self.power.lid_closed || (self.power.panel_off && Some(output) == default) || self.displays_off.contains(output);
            self.set_output_on(output, !dark);
        }
    }

    /// `output` switched on or off. Switched off, a window shown on it
    /// that programs watch is lost at once (`sight_tick`): on again
    /// before the next tick, it would have been missed.
    /// Whether it was: a display whose picture can't be cleared stays
    /// on (`Backend::set_output_on`).
    pub fn set_output_on(&mut self, output: &smithay::output::Output, on: bool) -> bool {
        let done = self.backend_data.set_output_on(output, on);
        if !on && done {
            self.sight_tick();
        }
        done
    }

    pub fn lid_closed(&self) -> bool {
        self.power.lid_closed
    }

    /// SDR's white was set for `output` in cd/m² (Preferences'
    /// "Everything else's brightness"): in HDR that is its brightness, so
    /// the built-in panel, switched off at the bottom of it, is back on
    /// with any light above the least, and the power status says the
    /// level.
    pub fn sdr_white_set(&mut self, output: &smithay::output::Output) {
        if !self.power.default_panel(&output.name()) || !in_hdr(output) {
            return;
        }
        if !off_at(sdr_level(crate::color::applied(output).sdr_nits)) {
            self.set_panel_off(false);
        }
        self.power_changed();
    }

    /// Any display's brightness, by connector (kept for it).
    pub fn set_output_brightness(&mut self, connector: &str, level: f32) -> Result<(), String> {
        self.set_output_brightness_by(connector, level, true)
    }

    /// `connector`'s brightness, set by the person (`chosen`: the keys,
    /// the slider) or by the room's light (sensors.rs).
    pub fn set_output_brightness_by(&mut self, connector: &str, level: f32, chosen: bool) -> Result<(), String> {
        let level = level.clamp(0.0, 1.0);
        // In HDR, any display's is SDR's white: what the keys move.
        let hdr = self.connected_outputs().find(|o| o.name() == connector && in_hdr(o)).cloned();
        if let Some(o) = hdr {
            if chosen {
                self.set_sdr_level_chosen(&o, level);
            } else {
                self.set_sdr_level(&o, level);
            }
            return Ok(());
        }
        if self.power.default_panel(connector) && self.power.brightness.is_some() {
            self.set_brightness_by(level, chosen);
            return Ok(());
        }
        if chosen {
            self.brightness_chosen(connector, level);
        }
        let Some(e) = self.power.others.iter_mut().find(|e| e.output == connector) else {
            return Err(format!("{connector}'s brightness can't be set from here"));
        };
        e.level = level;
        let control = e.control.clone();
        control.set_level(&self.power, level);
        let output = self.connected_outputs().find(|o| o.name() == connector).cloned();
        if let Some(o) = output {
            self.keep_brightness(&o, level);
        }
        self.ipc.broadcast(Event::OutputsChanged { outputs: self.output_infos() });
        self.remote_displays_changed();
        Ok(())
    }

    fn keep_brightness(&mut self, o: &smithay::output::Output, level: f32) {
        let key = crate::desktop::display_key(o);
        let name = o.name();
        self.settings.display.config_mut(&key, &name).brightness = Some(level);
        if let Some(r) = &mut self.rescue {
            // GetSettings reads the person's own settings even while Rescue is open.
            r.real.display.config_mut(&key, &name).brightness = Some(level);
        }
        self.power.save_brightness_later();
    }

    /// Start discovery when a display arrives, then retry on the existing
    /// power ticks while USB devices and udev records catch up.
    pub(crate) fn discover_brightness(&mut self) {
        let mut names: Vec<String> = self.connected_outputs().map(|o| o.name()).collect();
        names.sort();
        if names == self.power.looked.0 {
            return;
        }
        self.power.others.retain(|e| names.contains(&e.output));
        self.power.looked = (names, Instant::now());
        self.apply_saver_refresh();
        self.find_brightness();
    }

    fn find_brightness(&mut self) {
        let connectors = self.power.looked.0.clone();
        if self.power.jobs.is_some() {
            self.power.send(Job::FindDisplays(connectors));
        } else {
            // Name the simulated panel too, so discovery restores its
            // saved level when a headless session reloads.
            let primary = connectors.iter().find(|name| is_internal(name)).cloned();
            let others = connectors.iter().filter(|name| Some(*name) != primary.as_ref()).map(|name| DisplayLevel { output: name.clone(), level: 1.0, control: Control::Simulated }).collect();
            self.displays_found(Displays { connectors, primary, backlight: Some(Control::Simulated), others });
        }
    }

    fn power_displays_tick(&mut self) {
        if self.power.jobs.is_some() && !self.power.looked.0.is_empty() && self.power.looked.1.elapsed() <= LOOK_FOR + TICK {
            self.find_brightness();
        }
        self.save_pending_brightness();
    }

    /// Batch slider drags and repeated key presses until the next power tick or a clean exit.
    pub(crate) fn save_pending_brightness(&mut self) {
        if std::mem::take(&mut self.power.unsaved) {
            crate::desktop::save_settings(self.rescue.as_ref().map_or(&self.settings, |r| &r.real));
        }
    }

    /// Keep a level changed by the user during discovery. Restore saved
    /// levels only for new controls or a changed panel assignment.
    pub(crate) fn displays_found(&mut self, found: Displays) {
        if found.connectors != self.power.looked.0 {
            return;
        }
        let mut changed = false;
        if found.primary != self.power.primary || found.backlight != self.power.backlight {
            self.set_panel_off(false);
            self.power.primary = found.primary;
            self.power.backlight = found.backlight;
            self.power.brightness = None;
            if self.power.backlight.is_some() {
                let output = self.connected_outputs().find(|o| self.power.default_panel(&o.name()));
                let level = output.map(|o| starting_level(self.settings.display.brightness_for(&crate::desktop::display_key(o), &o.name())));
                self.power.brightness = level;
                if let Some(level) = level
                    && !self.power.display_asleep
                {
                    self.power.apply_brightness(if self.power.dimmed { level * DIM_TO } else { level });
                }
            }
            self.power_changed();
            changed = true;
        }
        let mut others = found.others;
        for e in &mut others {
            if let Some(old) = self.power.others.iter().find(|old| old.output == e.output && old.control == e.control) {
                e.level = old.level;
                continue;
            }
            let Some(o) = self.connected_outputs().find(|o| o.name() == e.output) else { continue };
            let kept = self.settings.display.brightness_for(&crate::desktop::display_key(o), &e.output);
            let level = if is_internal(&e.output) { starting_level(kept) } else { kept };
            if (level - e.level).abs() > 0.005 {
                e.control.set_level(&self.power, level);
            }
            e.level = level;
        }
        if others != self.power.others {
            self.power.others = others;
            changed = true;
        }
        if changed {
            self.ipc.broadcast(Event::OutputsChanged { outputs: self.output_infos() });
            self.remote_displays_changed();
        }
    }

    /// Keep the screens awake while `conn` stays open (`KeepAwake`).
    pub fn keep_awake(&mut self, conn: &std::rc::Rc<crate::ipc::Conn>, why: String) {
        info!(why, "kept awake by a program");
        self.power.keep_awake.push((conn.clone(), why));
        self.power_activity();
        self.power_changed();
    }

    /// An IPC connection closed: what it kept awake isn't.
    pub fn ipc_closed(&mut self, conn: &std::rc::Rc<crate::ipc::Conn>) {
        if self.approving.as_ref().is_some_and(|check| std::rc::Rc::ptr_eq(&check.conn, conn)) {
            self.approving = None;
        }
        if let Some(a) = self.auto_approve.as_mut() {
            a.cancel_unlock(conn);
        }
        self.grabs_closed(conn);
        self.roster_closed(conn);
        self.input_closed(conn);
        self.ipc.put_down.closed(conn);
        let before = self.power.keep_awake.len();
        self.power.keep_awake.retain(|(c, _)| !std::rc::Rc::ptr_eq(c, conn));
        if self.power.keep_awake.len() != before {
            self.power_changed();
        }
    }

    /// A connection that owned its synthetic input ended
    /// (`Request::OwnInput`): what it still had down is let go, the last
    /// pressed first, as its own letting go would have been taken.
    pub fn input_closed(&mut self, conn: &std::rc::Rc<crate::ipc::Conn>) {
        let Some(at) = self.ipc.owned_input.iter().position(|(who, _)| std::rc::Rc::ptr_eq(who, conn)) else { return };
        let (_, held) = self.ipc.owned_input.swap_remove(at);
        if !held.is_empty() {
            info!(held = held.len(), "a connection that owned its input ended with it down: let go");
        }
        for what in held.into_iter().rev() {
            self.synthetic_input_by(what.release(), crate::swipe::Hand::Owner(std::rc::Rc::downgrade(conn)));
        }
    }

    pub fn idle_inhibit(&mut self, surface: WlSurface, on: bool) {
        self.power.inhibitors.retain(|s| *s != surface && s.is_alive());
        if on {
            self.power.inhibitors.push(surface);
        }
        self.power_activity();
        self.power_changed();
    }

    /// Brightness and volume keys. True if `key` was one (then it is not
    /// passed to clients; both press and release are taken).
    pub fn media_key(&mut self, key: u32, pressed: bool) -> bool {
        let action: fn(&mut Self) = match key {
            keys::BRIGHTNESS_UP => |s| s.step_brightness(STEP),
            keys::BRIGHTNESS_DOWN => |s| s.step_brightness(-STEP),
            keys::VOLUME_UP => |s| s.volume_key(Job::Volume(STEP)),
            keys::VOLUME_DOWN => |s| s.volume_key(Job::Volume(-STEP)),
            keys::MUTE => |s| s.volume_key(Job::ToggleMute),
            keys::MIC_MUTE => |s| s.volume_key(Job::ToggleMicMute),
            keys::RFKILL => |s| s.volume_key(Job::ToggleAirplane),
            keys::CAMERA_ACCESS_TOGGLE => |s| s.camera_key(),
            keys::SWITCH_VIDEO_MODE => |s| s.spawn_program("olo-preferences", &["display"]),
            keys::EMOJI_PICKER => |s| s.spawn_program("olo-emoji-picker", &["--toggle"]),
            keys::NOTIFICATION_CENTER => |s| s.spawn_program("olo-notifications", &["--history"]),
            keys::SCALE => |s| s.toggle_overview(),
            keys::SEARCH => |s| s.spawn_program("olo-palette", &["--toggle"]),
            keys::CONFIG => |s| s.spawn_program("olo-preferences", &[]),
            keys::FILE => |s| s.spawn_program("olo-tracker", &[]),
            keys::SLEEP => |s| {
                if s.power.jobs.is_some() {
                    s.power.send(Job::Suspend);
                } else {
                    info!("sleep key (simulated: not the session)");
                }
            },
            keys::KBD_UP => |s| s.step_keyboard(STEP),
            keys::KBD_DOWN => |s| s.step_keyboard(-STEP),
            keys::KBD_TOGGLE => |s| {
                let Some(level) = s.power.keyboard_level else { return };
                let next = if level > 0.0 {
                    s.power.keyboard_was = level;
                    0.0
                } else {
                    s.power.keyboard_was.max(STEP)
                };
                s.set_keyboard_backlight(next);
                s.show_indicator(crate::osd::Indicator::KeyboardBacklight(next));
            },
            _ => return false,
        };
        // The keys that open a program (or the overview) open nothing where
        // programs mustn't open (`program_key_live`). The others,
        // brightness and volume, are as useful there.
        let opens_a_program = matches!(key, keys::SWITCH_VIDEO_MODE | keys::EMOJI_PICKER | keys::NOTIFICATION_CENTER | keys::SCALE | keys::SEARCH | keys::CONFIG | keys::FILE);
        if pressed && opens_a_program {
            // (A group of shortcuts waiting for its second key waits no
            // more: the key was no part of it.)
            self.chord_let_go();
        }
        if pressed && (!opens_a_program || self.program_key_live(key)) {
            action(self);
        }
        true
    }

    /// Whether `key` may open its program or the overview. Not where
    /// command shortcuts can't start (`keyboard_free_for`): over the lock
    /// screen, in the login screen's session or in Olo Rescue, nor while
    /// a layer, a menu or a window that inhibits shortcuts has the
    /// keyboard. The Palette's and the emoji picker's own keys still put
    /// them away. Nor while a login layer shows, whether or not the
    /// session says it is the login screen's.
    fn program_key_live(&self, key: u32) -> bool {
        let own = match key {
            keys::SEARCH => Some(PALETTE_LAYER),
            keys::EMOJI_PICKER => Some(EMOJI_PICKER_LAYER),
            _ => None,
        };
        self.keyboard_free_for(own) && !self.space.outputs().any(|o| smithay::desktop::layer_map_for_output(o).layers().any(|l| l.namespace() == LOGIN_LAYER))
    }

    /// The camera key. Olo's root service read the same press from the
    /// keyboard and switches the cameras (apps/camera-key): app_server
    /// only shows what came of it, as the service records it. Where the
    /// service isn't followed yet (installed since Olo started), it's
    /// followed from now, this press's outcome included; where it isn't
    /// installed, that's said. Pretended without a session.
    pub fn camera_key(&mut self) {
        if self.power.jobs.is_none() {
            self.power.camera_off = !self.power.camera_off;
            info!(off = self.power.camera_off, "camera key (simulated)");
            let outcome = if self.power.camera_off { olo_system::camera::Outcome::Off } else { olo_system::camera::Outcome::On };
            self.show_indicator(crate::osd::Indicator::Camera(crate::osd::CameraKey::Did(outcome)));
            return;
        }
        if self.power.camera_watched || self.watch_camera(true) {
            return;
        }
        self.power.send(Job::CameraUnserved);
    }

    /// At start: the camera service's outcomes followed, where it's
    /// installed (the session's only).
    pub fn follow_camera_service(&mut self) {
        if self.power.jobs.is_some() {
            self.watch_camera(false);
        }
    }

    /// Follows the camera service's outcomes (`camera::watch`), each shown
    /// as the indicator; `recent` shows one written in the last moments
    /// too (a press the service took before this began). False where the
    /// service isn't installed.
    pub fn watch_camera(&mut self, recent: bool) -> bool {
        let (tx, rx) = calloop::channel::channel();
        let run = std::path::Path::new(olo_system::camera::RUN);
        if let Err(e) = olo_system::camera::watch(run, recent.then_some(CAMERA_RECENT), move |press, outcome| tx.send((press, outcome)).is_ok()) {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!("the camera service's outcomes can't be followed ({e})");
            }
            return false;
        }
        let inserted = self.handle.insert_source(rx, |event, _, state| {
            if let calloop::channel::Event::Msg((press, outcome)) = event {
                info!(press, ?outcome, "camera key");
                state.show_indicator(crate::osd::Indicator::Camera(crate::osd::CameraKey::Did(outcome)));
            }
        });
        self.power.camera_watched = inserted.is_ok();
        self.power.camera_watched
    }

    /// Do Not Disturb on or off (the key of Apple's row), as Deskbar's
    /// menu does it: in the notifications' settings, which
    /// olo-notifications follows; written off the loop.
    pub fn toggle_do_not_disturb(&mut self) {
        use olo_protocol::notifications::NotificationSettings;
        let mut n = NotificationSettings::load();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        // (By hand, as Deskbar's menu: a schedule's quiet hours stay.)
        let on = !(n.dnd && n.dnd_until.is_none_or(|t| now < t));
        n.dnd = on;
        n.dnd_until = None;
        std::thread::spawn(move || {
            if let Err(e) = n.save() {
                warn!("can't keep Do Not Disturb: {e}");
            }
        });
        self.show_indicator(crate::osd::Indicator::DoNotDisturb { on });
    }

    /// The brightness keys: the display under the pointer if we can set
    /// its brightness, else the built-in one. A display in HDR has its
    /// SDR white moved instead (`step_sdr_white`).
    fn step_brightness(&mut self, delta: f32) {
        // Snap to the step grid so up then down returns exactly.
        let step = |level: f32| (((level + delta) / STEP).round() * STEP).clamp(0.0, 1.0);
        let pointer = self.pointer.current_location();
        let under_output = self.space.output_under(pointer).next().cloned();
        let internal = self.connected_outputs().find(|o| self.power.default_panel(&o.name())).cloned();
        let hdr = in_hdr;
        if let Some(o) = under_output.as_ref().filter(|o| hdr(o)) {
            return self.step_sdr_white(&o.clone(), delta);
        }
        let under = under_output.map(|o| o.name());
        if under.as_deref().is_none_or(|n| self.power.display_brightness(n).is_none())
            && let Some(o) = internal.filter(|o| hdr(o))
        {
            return self.step_sdr_white(&o, delta);
        }
        if let Some(name) = under
            && let Some(level) = self.power.display_brightness(&name)
        {
            let level = step(level);
            let _ = self.set_output_brightness(&name, level);
            self.show_indicator(crate::osd::Indicator::Brightness(level));
        } else if let Some(level) = self.power.brightness {
            let level = step(level);
            self.set_brightness(level);
            self.show_indicator(crate::osd::Indicator::Brightness(level));
        }
    }

    /// In HDR a display shows light as it's sent, and the built-in
    /// panel's backlight does nothing (the ThinkPad's OLED ignored it):
    /// the brightness keys move SDR's white instead, everything that isn't
    /// HDR, as Preferences' "Everything else's brightness" does, by even
    /// steps of light (a log scale from `MIN_SDR_NITS` to `MAX_SDR_NITS`),
    /// shown on the brightness indicator and kept for the display.
    fn step_sdr_white(&mut self, output: &smithay::output::Output, delta: f32) {
        let level = sdr_level(crate::color::applied(output).sdr_nits);
        let level = (((level + delta) / STEP).round() * STEP).clamp(0.0, 1.0);
        self.set_sdr_level_chosen(output, level);
        self.show_indicator(crate::osd::Indicator::Brightness(level));
    }

    /// A keyboard-light key: a step of the light's own where it has few
    /// (`backlight::step`), else a sixteenth.
    fn step_keyboard(&mut self, delta: f32) {
        if let Some(level) = self.power.keyboard_level {
            let max = self.power.keyboard.as_ref().map_or(0, |k| k.max);
            let level = olo_system::backlight::step(level, delta > 0.0, max, STEP);
            self.set_keyboard_backlight(level);
            self.show_indicator(crate::osd::Indicator::KeyboardBacklight(level));
        }
    }

    pub(crate) fn listen_to_keyboard_light(&mut self) {
        if let Some(changed) = self.power.keyboard_changed.take() {
            let _ = self.handle.insert_source(changed, |event, _, state| {
                if let calloop::channel::Event::Msg(raw) = event {
                    state.keyboard_changed_by_hardware(raw);
                }
            });
        }
    }

    /// The keyboard's light changed by its hardware (`raw`, of its own
    /// levels): kept as the level, so waking the displays doesn't put the
    /// one before back, and shown as the light keys show theirs.
    pub fn keyboard_changed_by_hardware(&mut self, raw: u32) {
        let Some(k) = &self.power.keyboard else { return };
        // (Without a level, the first read failed: this one is the first
        // Olo knows.)
        let before = self.power.keyboard_level;
        // (Olo's own writes come back as the same raw level: nothing new.)
        if before.is_some_and(|before| olo_system::backlight::to_raw(before, k.max) == raw) {
            return;
        }
        let level = olo_system::backlight::to_level(raw, k.max);
        info!(raw, "the keyboard's light changed by its hardware");
        if let Some(before) = before.filter(|before| *before > 0.0) {
            self.power.keyboard_was = before;
        }
        self.power.keyboard_level = Some(level);
        self.show_indicator(crate::osd::Indicator::KeyboardBacklight(level));
        self.power_changed();
    }

    pub fn set_keyboard_backlight(&mut self, level: f32) {
        let Some(_) = self.power.keyboard_level else { return };
        let level = level.clamp(0.0, 1.0);
        self.power.keyboard_level = Some(level);
        if !self.power.display_asleep {
            self.power.apply_keyboard(level);
        }
        self.power_changed();
    }

    fn volume_key(&mut self, job: Job) {
        if self.power.jobs.is_some() {
            self.power.send(job);
        } else if matches!(job, Job::ToggleMicMute) {
            // Not the session: pretend.
            self.power.mic_muted = !self.power.mic_muted;
            info!(muted = self.power.mic_muted, "microphone key (simulated)");
            self.show_indicator(crate::osd::Indicator::Microphone { muted: self.power.mic_muted });
        } else if matches!(job, Job::ToggleAirplane) {
            // Not the session: the radios are left alone; pretend.
            self.power.airplane = !self.power.airplane;
            info!(on = self.power.airplane, "airplane key (simulated)");
            self.show_indicator(crate::osd::Indicator::Airplane { on: self.power.airplane });
        } else if let Some((level, muted)) = self.power.volume {
            // Not the session: the sound server is left alone; pretend.
            let v = match job {
                Job::Volume(d) => (((level + d) / STEP).round() * STEP).clamp(0.0, 1.0),
                _ => level,
            };
            // A volume key unmutes, as the sound server does.
            let muted = match job {
                Job::ToggleMute => !muted,
                _ => false,
            };
            self.power.volume = Some((v, muted));
            info!(level = v, muted, "volume key (simulated)");
            self.show_indicator(crate::osd::Indicator::Volume { level: v, muted });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A closed lid stays ignored by logind while an external display is
    /// connected, including after the displays sleep for idleness or one
    /// is switched off in Preferences; only the last external display
    /// unplugged releases it.
    #[cfg(feature = "udev")]
    #[test]
    fn an_external_display_holds_the_lid_switch_through_display_sleep_and_unplug() {
        use crate::test_panels::{Rig, isolated};
        use smithay::reexports::drm::control::connector::Interface;
        isolated("power::tests::an_external_display_holds_the_lid_switch_through_display_sleep_and_unplug", || {
            let mut rig = Rig::start();
            let (tx, rx) = channel();
            rig.state.power.jobs = Some(tx);
            rig.state.displays_changed();
            let holds = |rx: &Receiver<Job>| {
                rx.try_iter()
                    .filter_map(|job| match job {
                        Job::LidSwitch { hold, renew } => Some((hold, renew)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert!(holds(&rx).is_empty(), "no external display at first");
            for interface in [Interface::Virtual, Interface::Writeback] {
                let name = format!("{}-1", interface.as_str());
                rig.attach(&name);
                assert!(holds(&rx).is_empty(), "{name} has no external display to keep awake");
            }
            rig.state.backend_data.extra_external_connector = true;
            rig.state.displays_changed();
            assert_eq!(holds(&rx), [(true, false)], "a connectionless outside connector holds the lid switch");
            rig.state.backend_data.extra_external_connector = false;
            rig.state.displays_changed();
            assert_eq!(holds(&rx), [(false, false)], "the connectionless connector gone releases it");
            rig.attach("DP-1");
            rig.attach("DP-2");
            assert_eq!(holds(&rx), [(true, false)], "external displays hold the lid switch");
            rig.state.power.lid_ok.store(false, std::sync::atomic::Ordering::Relaxed);
            rig.state.displays_changed();
            assert_eq!(holds(&rx), [(true, false)], "a failed inhibitor is retried on the next display report");
            rig.state.power.lid_ok.store(true, std::sync::atomic::Ordering::Relaxed);
            for name in ["DP-1", "DP-2"] {
                rig.state.configure_output(name, olo_protocol::OutputConfig { enabled: Some(false), mirror: Some(String::new()), ..Default::default() }).unwrap();
                assert!(holds(&rx).is_empty(), "switching {name} off sends no release");
            }
            rig.state.displays_changed();
            assert!(holds(&rx).is_empty(), "external displays switched off still hold it");
            rig.state.reassert_lid_inhibit();
            assert_eq!(holds(&rx), [(true, true)], "logind returning renews the held switch");
            rig.state.lid_changed(true);
            assert!(holds(&rx).is_empty(), "an ordinary lid change does not renew it");
            rig.state.settings.power.display_off_minutes = 1;
            rig.state.settings.power.battery_display_off_minutes = None;
            rig.state.settings.power.lock_on_display_off = false;
            rig.state.power.last_activity = Instant::now() - Duration::from_secs(120);
            rig.state.power_tick();
            assert!(rig.state.power.display_asleep);
            assert!(holds(&rx).is_empty(), "turning the displays off sends no release");
            rig.state.plug_display("DP-2", false).unwrap();
            assert!(holds(&rx).is_empty(), "the other external display still holds it");
            rig.state.plug_display("DP-1", false).unwrap();
            assert_eq!(holds(&rx), [(false, false)]);
        });
    }

    struct ScriptedLidSwitch {
        held: bool,
        outcomes: std::collections::VecDeque<bool>,
        events: std::sync::mpsc::Sender<(bool, bool, bool)>,
    }

    impl LidInhibitor for ScriptedLidSwitch {
        fn held(&self) -> bool {
            self.held
        }

        fn sync(&mut self, wanted: bool, renew: bool) -> Result<(), String> {
            if !wanted {
                if self.held {
                    self.held = false;
                    self.events.send((false, false, false)).unwrap();
                }
                return Ok(());
            }
            if self.held && !renew {
                return Ok(());
            }
            let fail = self.outcomes.pop_front().unwrap_or(false);
            self.events.send((true, renew, fail)).unwrap();
            if fail {
                return Err("logind is busy".into());
            }
            self.held = true;
            Ok(())
        }
    }

    /// Lid reports and logind-return refreshes reach the compositor's
    /// handlers through the channels state registers.
    #[cfg(feature = "udev")]
    #[test]
    fn lid_channel_events_reach_the_power_jobs() {
        use crate::test_panels::{HANG_GUARD, Rig, isolated};
        isolated("power::tests::lid_channel_events_reach_the_power_jobs", || {
            let mut rig = Rig::start();
            let (tx, rx) = channel();
            rig.state.power.jobs = Some(tx);
            rig.attach("DP-1");
            let holds = |rx: &Receiver<Job>| {
                rx.try_iter()
                    .filter_map(|job| match job {
                        Job::LidSwitch { hold, renew } => Some((hold, renew)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(holds(&rx), [(true, false)]);
            let (lid_tx, lid_rx) = calloop::channel::channel();
            let (again_tx, again_rx) = calloop::channel::channel();
            rig.state.watch_lid_events(lid_rx, again_rx);
            let deadline = Instant::now() + HANG_GUARD;
            lid_tx.send(true).unwrap();
            while !rig.state.lid_closed() {
                assert!(Instant::now() < deadline, "the lid report did not reach the compositor");
                rig.step();
            }
            assert!(holds(&rx).is_empty(), "an ordinary lid change does not renew the inhibitor");
            again_tx.send(()).unwrap();
            let mut got = Vec::new();
            while got.is_empty() {
                assert!(Instant::now() < deadline, "the logind return did not reach the compositor");
                rig.step();
                got.extend(holds(&rx));
            }
            assert_eq!(got, [(true, true)], "the logind return renews the inhibitor");
        });
    }

    /// The power worker retries a failed lid-switch inhibitor, renews it
    /// after logind returns, clears the renewal flag, and drops the lock
    /// when the last external display leaves.
    #[cfg(feature = "udev")]
    #[test]
    fn the_worker_retries_and_releases_the_lid_switch_inhibitor() {
        use crate::test_panels::{HANG_GUARD, isolated};
        isolated("power::tests::the_worker_retries_and_releases_the_lid_switch_inhibitor", || {
            let (tx, rx) = channel();
            let (events_tx, events_rx) = std::sync::mpsc::channel();
            let (feedback, _feedback_rx) = calloop::channel::channel();
            let (found, _found_rx) = calloop::channel::channel();
            let lid = ScriptedLidSwitch { held: false, outcomes: [true, false, true, false].into(), events: events_tx };
            let worker_thread = std::thread::spawn(move || worker(rx, feedback, found, Duration::from_millis(5), lid, Arc::new(std::sync::atomic::AtomicBool::new(true))));
            let next = |what: &str| events_rx.recv_timeout(HANG_GUARD).unwrap_or_else(|_| panic!("timed out waiting for {what}"));

            tx.send(Job::LidSwitch { hold: true, renew: false }).unwrap();
            assert_eq!(next("the failed first take"), (true, false, true));
            assert_eq!(next("the retried first take"), (true, false, false));

            tx.send(Job::LidSwitch { hold: true, renew: true }).unwrap();
            assert_eq!(next("the failed renewal"), (true, true, true));
            assert_eq!(next("the retried renewal"), (true, true, false));

            // Holding without renewing after a successful renewal must not ask
            // logind again: it proves the renewal flag was cleared.
            tx.send(Job::LidSwitch { hold: true, renew: false }).unwrap();
            tx.send(Job::LidSwitch { hold: false, renew: false }).unwrap();
            assert_eq!(next("the release"), (false, false, false), "no extra logind call came after renewal");

            drop(tx);
            worker_thread.join().unwrap();
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn never_pauses_idle_locks_but_the_displays_and_saver_still_work() {
        use crate::test_panels::{Rig, isolated};
        isolated("power::tests::never_pauses_idle_locks_but_the_displays_and_saver_still_work", || {
            for (never, blank) in [(true, true), (true, false), (false, true), (false, false)] {
                let mut rig = Rig::start();
                let _locker = rig.locker();
                let state = &mut rig.state;
                let (server, _saver) = std::os::unix::net::UnixStream::pair().unwrap();
                let peer = state.display_handle.insert_client(server, Arc::new(crate::state::ClientState::default())).unwrap();
                if !blank {
                    state.saver.use_test_saver(peer.id());
                }
                state.settings.security.never_lock_by_itself = Some(never);
                state.settings.power.display_off_minutes = if blank { 1 } else { 0 };
                state.settings.power.battery_display_off_minutes = None;
                state.settings.power.lock_on_display_off = true;
                let saver = &mut state.settings.screen_saver;
                saver.enabled = !blank;
                saver.run_minutes = 1;
                saver.lock = true;
                saver.lock_minutes = 2;
                state.power.last_activity = Instant::now() - Duration::from_secs(180);
                state.power_tick();
                assert_eq!(state.lock.locked(), !never);
                assert_eq!(state.power.display_asleep, blank);
                assert_eq!(state.saver.running(), !blank);
            }
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn the_dont_fade_corner_keeps_both_displays_awake_at_the_seam() {
        use crate::test_panels::{Rig, WIDTH, isolated};
        isolated("power::tests::the_dont_fade_corner_keeps_both_displays_awake_at_the_seam", || {
            let mut rig = Rig::start();
            let state = &mut rig.state;
            state.settings.screen_saver.enabled = false;
            state.settings.screen_saver.never_fade = Some(olo_protocol::Corner::TopRight);
            state.settings.power.display_off_minutes = 1;
            state.settings.power.battery_display_off_minutes = None;
            state.settings.power.lock_on_display_off = false;
            for (x, asleep) in [(WIDTH - 1, false), (WIDTH / 2, true)] {
                state.warp_pointer((f64::from(x), 0.0).into());
                state.power.last_activity = Instant::now() - Duration::from_secs(180);
                state.power_tick();
                assert_eq!(state.power.display_asleep, asleep);
            }
        });
    }

    /// The saver keeps drawing after its password lock until Power's time
    /// turns the displays off. Once someone is back on the lock screen, the
    /// lock screen's minute applies.
    #[cfg(feature = "udev")]
    #[test]
    fn the_saver_draws_over_its_lock_until_the_displays_turn_off() {
        use crate::test_panels::{Rig, isolated};
        isolated("power::tests::the_saver_draws_over_its_lock_until_the_displays_turn_off", || {
            let mut rig = Rig::start();
            let _locker = rig.locker();
            let state = &mut rig.state;
            let (server, _saver) = std::os::unix::net::UnixStream::pair().unwrap();
            let peer = state.display_handle.insert_client(server, Arc::new(crate::state::ClientState::default())).unwrap();
            state.saver.use_test_saver(peer.id());
            state.settings.security.never_lock_by_itself = Some(false);
            state.settings.power.display_off_minutes = 5;
            state.settings.power.battery_display_off_minutes = None;
            let saver = &mut state.settings.screen_saver;
            saver.enabled = true;
            saver.run_minutes = 2;
            saver.lock = true;
            saver.lock_minutes = 1;
            state.power.last_activity = Instant::now() - Duration::from_secs(120);
            state.power_tick();
            assert!(state.lock.locked());
            // The next tick, five seconds on.
            state.power_tick();
            assert!(state.saver.running(), "the saver ended a tick after it locked");
            assert!(!state.power.display_asleep);
            state.power.last_activity = Instant::now() - Duration::from_secs(300);
            state.power_tick();
            assert!(state.power.display_asleep);
            assert!(!state.saver.running());
            state.power_activity();
            assert!(!state.power.display_asleep);
            state.power.last_activity = Instant::now() - Duration::from_secs(61);
            state.power_tick();
            assert!(state.power.display_asleep, "the lock screen keeps its minute");
        });
    }

    /// Lens and Flip draw a picture of the desktop taken as they start.
    /// Kept over the lock screen, that picture would show the unlocked
    /// desktop until the displays turn off. The saver is started again
    /// without it before the lock screen's first frame, and a picture not
    /// taken yet is called off. When the password lock comes as the saver
    /// starts, no picture is taken at all.
    #[cfg(feature = "udev")]
    #[test]
    fn a_saver_showing_the_desktop_starts_again_without_it_as_the_screen_locks() {
        use crate::test_panels::{Rig, isolated_with_env};
        use smithay::wayland::session_lock::SessionLockHandler;
        let case = "power::tests::a_saver_showing_the_desktop_starts_again_without_it_as_the_screen_locks";
        isolated_with_env(case, &[("WAYLAND_DISPLAY", "wayland-test")], || {
            let mut rig = Rig::start();
            let _locker = rig.locker();
            let state = &mut rig.state;
            state.saver.use_test_launches();
            // The picture the last saver started was given, if any.
            let picture = |state: &AnvilState<_>| {
                let args = state.saver.test_launches().last().unwrap();
                args.iter().position(|a| a == "--desktop").map(|at| std::path::PathBuf::from(&args[at + 1]))
            };
            let shots = |state: &AnvilState<_>| state.ipc.pending_screenshots.iter().filter(|s| s.withdrawn.is_some()).count();
            state.settings.security.never_lock_by_itself = Some(false);
            state.settings.power.display_off_minutes = 20;
            state.settings.power.battery_display_off_minutes = None;
            let saver = &mut state.settings.screen_saver;
            saver.enabled = true;
            saver.module = "Lens".into();
            saver.run_minutes = 2;
            saver.lock = true;
            saver.lock_minutes = 1;
            // The password lock as the saver starts.
            state.power.last_activity = Instant::now() - Duration::from_secs(120);
            state.power_tick();
            assert!(state.lock.locked() && state.saver.running());
            assert_eq!(picture(state), None);
            assert_eq!(shots(state), 0);
            SessionLockHandler::unlock(state);
            state.stop_screen_saver();
            // The lock three minutes after the saver: it starts with the
            // picture, and Ctrl+⌘Q locks before a frame has taken it.
            state.settings.screen_saver.lock_minutes = 5;
            state.power.last_activity = Instant::now() - Duration::from_secs(120);
            state.power_tick();
            assert!(!state.lock.locked() && state.saver.running());
            let taken = picture(state).expect("Lens started without a picture");
            assert_eq!(shots(state), 1);
            // (A picture an earlier frame saved goes too.)
            std::fs::write(&taken, b"the desktop").unwrap();
            let shown = state.lock.over.clone();
            state.lock_screen();
            assert!(state.lock.locked() && state.saver.running());
            assert_ne!(state.lock.over, shown, "the saver with the picture still drew over the lock screen");
            assert_eq!(state.saver.test_launches().len(), 3);
            assert_eq!(picture(state), None);
            assert_eq!(shots(state), 0);
            assert!(!taken.exists());
            // The saver without it draws on over the lock screen.
            state.power.last_activity = Instant::now() - Duration::from_secs(150);
            state.power_tick();
            assert!(state.saver.running() && !state.power.display_asleep);
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn never_cancels_a_pending_away_lock_and_resume_uses_the_current_reading() {
        use crate::test_panels::{Rig, isolated};
        use olo_system::presence::Presence;
        isolated("power::tests::never_cancels_a_pending_away_lock_and_resume_uses_the_current_reading", || {
            let mut rig = Rig::start();
            let _locker = rig.locker();
            let state = &mut rig.state;
            state.settings.power.lock_when_away_seconds = 60;
            state.settings.power.wake_on_return = true;
            state.presence_changed(Presence::default());
            assert!(state.power.away_lock.is_some());
            state.settings.security.never_lock_by_itself = Some(true);
            state.presence_settings();
            assert!(state.power.away_lock.is_none());
            state.away_timeout();
            assert!(!state.lock.locked());
            state.power.display_asleep = true;
            state.presence_changed(Presence { present: true, attentive: None });
            assert!(!state.power.display_asleep);
            state.presence_changed(Presence::default());
            assert!(state.power.away_lock.is_none());
            state.settings.security.never_lock_by_itself = Some(false);
            state.presence_settings();
            assert_eq!(state.power.away_lock.map(|(seconds, _)| seconds), Some(60));
            state.away_timeout();
            assert!(state.lock.locked());
        });
    }

    #[test]
    fn headless_simulates_a_backlight() {
        let p = Power::new(false);
        assert!(p.jobs.is_none() && matches!(&p.backlight, Some(Control::Simulated)));
        // Full, like every display with no level kept.
        assert_eq!(p.status().brightness, Some(1.0));
        assert!(!p.status().caffeinated);
        assert!(!p.status().panel_off);
    }

    #[test]
    fn the_bottom_of_the_brightness_is_off_and_a_session_never_starts_there() {
        assert!(off_at(0.0));
        assert!(!off_at(STEP));
        // (Sixteen steps down from full land on it exactly.)
        let mut level = 1.0_f32;
        for _ in 0..16 {
            level = (((level - STEP) / STEP).round() * STEP).clamp(0.0, 1.0);
        }
        assert!(off_at(level));
        assert_eq!(starting_level(0.0), STEP);
        assert_eq!(starting_level(0.5), 0.5);
        assert_eq!(starting_level(STEP), STEP);
    }

    /// In HDR a display's brightness is SDR's white, on even steps of
    /// light: the bottom its least, the top its most, and a level and
    /// its light say each other.
    #[test]
    fn brightness_in_hdr_is_sdrs_white() {
        use olo_protocol::color::{MAX_SDR_NITS, MIN_SDR_NITS};
        assert_eq!((sdr_nits_at(0.0), sdr_nits_at(1.0)), (MIN_SDR_NITS, MAX_SDR_NITS));
        assert_eq!((sdr_level(MIN_SDR_NITS), sdr_level(MAX_SDR_NITS)), (0.0, 1.0));
        assert_eq!((sdr_level(1.0), sdr_level(5000.0)), (0.0, 1.0));
        // Each of the keys' sixteen steps is its own light, more than the
        // last by the same share, and comes back as the step it was.
        let mut last = 0.0;
        for k in 0..=16 {
            let level = k as f32 * STEP;
            let nits = sdr_nits_at(level);
            assert!(nits > last, "step {k}: {nits} after {last}");
            assert!((sdr_level(nits) - level).abs() < 0.004, "step {k}: {nits} cd/m² is {}", sdr_level(nits));
            last = nits;
        }
        // A slider's 64 steps come back within half a step (cd/m² are whole).
        for k in 0..=64 {
            let level = k as f32 / 64.0;
            assert!((sdr_level(sdr_nits_at(level)) - level).abs() < 0.008, "{level}");
        }
        assert!(off_at(sdr_level(MIN_SDR_NITS)) && !off_at(sdr_level(sdr_nits_at(STEP))));
    }

    #[cfg(feature = "udev")]
    #[test]
    fn brightness_survives_a_reload_before_the_power_tick() {
        use crate::test_panels::{Rig, isolated_with_env};
        use olo_protocol::{Reply, Request};

        isolated_with_env("power::tests::brightness_survives_a_reload_before_the_power_tick", &[("WAYLAND_DISPLAY", "panels")], || {
            let mut rig = Rig::start();
            let state = &mut rig.state;
            state.discover_brightness();
            let (conn, _peer) = crate::ipc::Conn::test_pair();
            let levels = [0.5, 0.625];
            for (panel, level) in rig.panels.iter().zip(levels) {
                assert!(matches!(state.handle_ipc(Request::SetOutputBrightness { name: panel.name(), level }, &conn), Some(Reply::Ok)));
            }
            let Some(Reply::Settings { settings }) = state.handle_ipc(Request::GetSettings, &conn) else { panic!("missing settings") };
            let read = rig.panels.each_ref().map(|o| settings.display.brightness_for(&crate::desktop::display_key(o), &o.name()));
            assert_eq!(read, levels);

            // A reload can end the event loop before the next power tick.
            state.save_layout();
            state.save_handover();
            drop(rig);
            let mut next = Rig::start();
            next.state.discover_brightness();
            let restored = next.panels.each_ref().map(|panel| next.state.power.brightness_for(&panel.name()));
            assert_eq!(restored, levels.map(Some), "levels after reload, GetSettings before reload gave {read:?}");
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn rescue_reports_brightness_before_the_power_tick() {
        use crate::test_panels::{Rig, isolated};
        use olo_protocol::{Reply, Request};

        isolated("power::tests::rescue_reports_brightness_before_the_power_tick", || {
            let mut rig = Rig::start();
            let state = &mut rig.state;
            state.discover_brightness();
            let (conn, _peer) = crate::ipc::Conn::test_pair();
            let levels = |settings: &olo_protocol::Settings| rig.panels.each_ref().map(|panel| settings.display.brightness_for(&crate::desktop::display_key(panel), &panel.name()));
            state.set_brightness(0.5);
            state.power_displays_tick();

            // Rescue uses a safe display layout. Clients still edit their own settings.
            let real = state.settings.clone();
            state.settings.display.main = Some(crate::desktop::display_key(&rig.panels[0]));
            state.rescue = Some(crate::rescue::Rescue { real, workspace: 1, before: Default::default(), since: Instant::now() });
            state.set_brightness(0.25);
            state.set_output_brightness("DSI-2", 0.625).unwrap();
            let Some(Reply::Settings { settings }) = state.handle_ipc(Request::GetSettings, &conn) else { panic!("missing settings") };
            assert_eq!(levels(&settings), [0.25, 0.625]);
            assert_eq!(levels(&crate::desktop::load_settings()), [0.5, 1.0], "slider changes should still be batched");
            state.power_displays_tick();
            let saved = crate::desktop::load_settings();
            assert_eq!(levels(&saved), [0.25, 0.625]);
            assert_eq!(saved.display.main, None, "Rescue's main panel leaked into the saved layout");
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn each_slider_and_key_reaches_its_own_backlight() {
        use crate::test_panels::{Rig, WIDTH, isolated};
        use std::fs;

        isolated("power::tests::each_slider_and_key_reaches_its_own_backlight", || {
            let mut rig = Rig::start();
            let state = &mut rig.state;
            // Record the jobs instead of starting a worker with access to logind.
            let (tx, rx) = channel();
            state.power.jobs = Some(tx);
            let root = tempfile::tempdir().unwrap();
            let class = root.path().join("backlight");
            let data = root.path().join("data");
            fs::create_dir(&data).unwrap();
            for (panel, name, max, level) in [(&rig.panels[0], "bottom", "4095", 0.25), (&rig.panels[1], "top", "2047", 0.5)] {
                let dir = class.join(name);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("max_brightness"), max).unwrap();
                fs::write(dir.join("brightness"), "1").unwrap();
                state.settings.display.config_mut(&crate::desktop::display_key(panel), &panel.name()).brightness = Some(level);
            }
            fs::write(data.join("+backlight:bottom"), "E:OLO_CONNECTOR=DSI-1\n").unwrap();
            state.discover_brightness();
            let Job::FindDisplays(names) = rx.try_recv().unwrap() else { panic!("expected display discovery") };
            let scan = || Displays::backlights(names.clone(), Backlights::read_from(&class, &data));
            let writes = || {
                rx.try_iter()
                    .map(|job| match job {
                        Job::Brightness(b, raw) => (b.name.clone(), raw),
                        _ => panic!("unexpected power job"),
                    })
                    .collect::<Vec<_>>()
            };

            // Only one udev record has arrived. Neither saved level can
            // safely be applied to a default backlight yet.
            state.displays_found(scan());
            assert!(state.set_output_brightness("DSI-2", 0.5).is_err());
            assert!(writes().is_empty());
            fs::write(data.join("+backlight:top"), "E:OLO_CONNECTOR=DSI-2\nE:OLO_INTERNAL=1\n").unwrap();
            state.displays_found(scan());
            let mut restored = writes();
            restored.sort();
            assert_eq!(restored, [("bottom".into(), 256), ("top".into(), 512)]);

            state.set_output_brightness("DSI-1", 0.5).unwrap();
            state.set_output_brightness("DSI-2", 0.75).unwrap();
            assert_eq!(writes(), [("bottom".into(), 1024), ("top".into(), 1151)]);
            state.pointer.set_location((10.0, 20.0).into());
            assert!(state.media_key(keys::BRIGHTNESS_UP, true));
            state.pointer.set_location((f64::from(WIDTH + 10), 20.0).into());
            assert!(state.media_key(keys::BRIGHTNESS_DOWN, true));
            assert_eq!(writes(), [("bottom".into(), 1296), ("top".into(), 968)]);

            state.displays_found(scan());
            assert!(writes().is_empty(), "discovery reset a slider");
            assert_eq!(state.power_status().brightness, Some(0.6875));
            let outputs = state.output_infos();
            for (name, level) in [("DSI-1", 0.5625), ("DSI-2", 0.6875)] {
                let output = outputs.iter().find(|o| o.name == name).unwrap();
                assert!(is_internal(name));
                assert_eq!(output.brightness, Some(level));
                assert_eq!(state.settings.display.brightness_for(&output.key, name), level);
            }
        });
    }

    /// DRM sets the panel colour before the worker can report a backlight.
    /// Each panel's SDR white should start at its own saved brightness.
    #[cfg(feature = "udev")]
    #[test]
    fn hdr_uses_each_panels_saved_level_before_backlights_arrive() {
        use crate::test_panels::{Rig, isolated};
        use olo_protocol::color::DisplayColor;

        isolated("power::tests::hdr_uses_each_panels_saved_level_before_backlights_arrive", || {
            let mut rig = Rig::start();
            let state = &mut rig.state;
            state.power.brightness = None;
            for (panel, level) in [(&rig.panels[0], 0.25), (&rig.panels[1], 0.75)] {
                let config = state.settings.display.config_mut(&crate::desktop::display_key(panel), &panel.name());
                config.brightness = Some(level);
                config.hdr = Some(true);
                crate::color::init(panel, DisplayColor { full_nits: Some(480.0), pq: true, ..Default::default() }, true);
                state.apply_color(panel).unwrap();
                let output = state.output_infos().into_iter().find(|o| o.name == panel.name()).unwrap();
                assert_eq!(output.sdr_nits, level * 480.0, "SDR white on {}", panel.name());
            }
        });
    }

    #[test]
    fn built_in_panels() {
        let check = || {
            assert!(is_internal("eDP-1") && is_internal("LVDS-1") && is_internal("DSI-1"));
            assert!(!is_internal("DP-1") && !is_internal("HDMI-A-1") && !is_internal("HEADLESS-1"));
        };
        // A setting inherited from a headless test must not turn an
        // external monitor into the built-in panel on another backend.
        #[cfg(feature = "udev")]
        crate::test_panels::isolated_with_env("power::tests::built_in_panels", &[("OLO_INTERNAL_OUTPUT", "DP-1")], check);
        #[cfg(not(feature = "udev"))]
        check();
    }

    #[cfg(feature = "udev")]
    #[test]
    fn wake_restores_the_keyboard_light_set_by_hardware_during_startup() {
        crate::test_panels::isolated("power::tests::wake_restores_the_keyboard_light_set_by_hardware_during_startup", || {
            let root = std::env::temp_dir();
            let device = root.join("leds/asus::kbd_backlight");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("max_brightness"), "3").unwrap();
            let lights = Backlights::read_from(&root.join("leds"), &root);
            let light = lights.internal().unwrap();

            // The first read failed. The watch has a level waiting
            // before app_server registers its receiver.
            let mut rig = crate::test_panels::Rig::start();
            let (tx, rx) = calloop::channel::channel();
            let (jobs, writes) = channel();
            rig.state.power.jobs = Some(jobs);
            rig.state.power.keyboard = Some(light.clone());
            rig.state.power.keyboard_level = light.level();
            assert_eq!(rig.state.power_status().keyboard_backlight, None);
            tx.send(2).unwrap();
            rig.state.power.keyboard_changed = Some(rx);
            rig.state.listen_to_keyboard_light();
            rig.step();
            assert_eq!(rig.state.power_status().keyboard_backlight, Some(olo_system::backlight::to_level(2, 3)));

            rig.state.backend_data.woken.clear();
            tx.send(2).unwrap();
            rig.step();
            assert!(rig.state.backend_data.woken.is_empty(), "a duplicate woke the display");
            assert!(writes.try_recv().is_err(), "a report wrote back to the keyboard");

            rig.state.power.display_asleep = true;
            rig.state.power_activity();
            assert!(matches!(writes.try_recv(), Ok(Job::KeyboardBacklight(2))));
        });
    }

    #[cfg(feature = "udev")]
    fn convertible() -> crate::test_panels::Rig {
        let mut rig = crate::test_panels::Rig::start();
        rig.state.plug_display("DSI-2", false).unwrap();
        // The child has its own empty TMPDIR. The test supplies each
        // reading by writing the corresponding IIO file there.
        rig.state.sensors.tilt = Some(std::env::temp_dir());
        rig.state.sensors.light = Some(std::env::temp_dir());
        rig.state.listen_to_sensors();
        rig
    }

    #[cfg(feature = "udev")]
    #[test]
    fn unfolding_during_sleep_restores_the_saved_rotation() {
        crate::test_panels::isolated("power::tests::unfolding_during_sleep_restores_the_saved_rotation", || {
            let mut rig = convertible();
            for (axis, value) in [("x", "-9"), ("y", "0"), ("z", "0")] {
                std::fs::write(std::env::temp_dir().join(format!("in_accel_{axis}_raw")), value).unwrap();
            }
            let panel = rig.panels[0].clone();
            let normal = panel.current_transform();
            rig.state.tablet_mode(true);
            while panel.current_transform() == normal {
                rig.step();
            }
            let portrait = crate::desktop::rotation_transform(90);
            assert_eq!(panel.current_transform(), portrait);
            rig.state.power.display_asleep = true;
            rig.state.power_changed();
            assert_eq!(panel.current_transform(), portrait);
            rig.state.tablet_mode(false);
            rig.state.power.display_asleep = false;
            rig.state.power_changed();
            assert_eq!(panel.current_transform(), normal);
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn manual_rotation_wins_before_the_first_tilt() {
        crate::test_panels::isolated("power::tests::manual_rotation_wins_before_the_first_tilt", || {
            let mut rig = convertible();
            rig.state.tablet_mode(true);
            let config = olo_protocol::OutputConfig { rotation: Some(270), ..Default::default() };
            rig.state.configure_output("DSI-1", config).unwrap();
            assert_eq!(rig.panels[0].current_transform(), crate::desktop::rotation_transform(270));
            assert_eq!(rig.state.output_infos()[0].auto_rotate, Some(false));
        });
    }

    #[cfg(feature = "udev")]
    #[test]
    fn the_first_light_reading_saves_only_a_current_choice() {
        crate::test_panels::isolated("power::tests::the_first_light_reading_saves_only_a_current_choice", || {
            let mut rig = convertible();
            let key = crate::desktop::display_key(&rig.panels[0]);
            let light = |on| olo_protocol::OutputConfig { auto_brightness: Some(on), ..Default::default() };
            rig.state.configure_output("DSI-1", light(true)).unwrap();
            rig.state.set_brightness(0.8);
            rig.state.configure_output("DSI-1", light(false)).unwrap();
            rig.state.set_brightness(0.5);
            rig.state.configure_output("DSI-1", light(true)).unwrap();
            let raw = std::env::temp_dir().join("in_illuminance_raw");
            std::fs::write(&raw, "0").unwrap();
            while rig.state.sensors.lux.is_none() {
                rig.step();
            }
            assert_eq!(rig.state.settings.display.auto_brightness_for(&key, "DSI-1"), (true, 0.0));

            rig.state.configure_output("DSI-1", light(false)).unwrap();
            std::fs::remove_file(&raw).unwrap();
            rig.state.configure_output("DSI-1", light(true)).unwrap();
            rig.state.set_brightness(0.6);
            // The slider's own save has already happened before the sample.
            rig.state.power_displays_tick();
            std::fs::write(&raw, "0").unwrap();
            while rig.state.sensors.lux.is_none() {
                rig.step();
            }
            rig.state.power_displays_tick();
            let (_, bias) = crate::desktop::load_settings().display.auto_brightness_for(&key, "DSI-1");
            assert!((bias - 0.4).abs() < 0.01, "saved bias was {bias}");
            rig.state.configure_output("DSI-1", light(false)).unwrap();
        });
    }
}
