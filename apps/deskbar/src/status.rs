//! The tray's view of the machine: clock, battery, Wi-Fi, Ethernet, volume and
//! agent screens, followed on background threads (as the services say
//! they change: nothing polled while nothing changes), and the small
//! vector glyphs that show them.

use olo_kit::widgets::month::Day;
use olo_sync::Mutex;
use std::{
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        mpsc::{Sender, channel},
    },
    time::Duration,
};

use olo_protocol::NotificationState;
use olo_system::audio;

use olo_kit::{
    BorderStyle, Bounds, FontWeight, Hsla, Painter, PathBuilder, Pixels, Point,
    palette::{Hue, Palette},
    point, px, quad, size,
    style::{self, c},
    transparent_black,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Battery {
    pub percent: u32,
    /// On power from the wall (the bolt), charging or not.
    pub plugged: bool,
    pub charging: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Wifi {
    pub ssid: Option<String>,
    /// How strong its signal is, as the glyph shows it: one to three
    /// arcs (`wifi_bars`). The figure itself is in the link's menu, read
    /// as it opens: it wavers by a few points every few seconds, and
    /// kept here it had every bar drawn again each time (8 times in
    /// 90 s, 2026-11-20).
    pub bars: u8,
}

/// How many of the Wi-Fi glyph's three arcs a signal of `strength`
/// (0–100) lights: a third each. One that was showing `was` keeps it
/// until the signal is clearly past the mark (`WIFI_HOLD` points), so a
/// signal wavering at a mark doesn't flicker the glyph, nor draw the
/// bar again each time.
pub fn wifi_bars(strength: u32, was: Option<u8>) -> u8 {
    let level = |two: u32, three: u32| {
        if strength >= three {
            3
        } else if strength >= two {
            2
        } else {
            1
        }
    };
    match was {
        // (The least it can be said to be, and the most.)
        Some(was) => was.clamp(level(34 + WIFI_HOLD, 67 + WIFI_HOLD), level(34 - WIFI_HOLD, 67 - WIFI_HOLD)),
        None => level(34, 67),
    }
}
const WIFI_HOLD: u32 = 4;

/// A wired link connected.
#[derive(Debug, Clone, PartialEq)]
pub struct Wired {
    /// Mb/s, when known.
    pub speed: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    pub level: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub battery: Option<Battery>,
    pub wifi: Option<Wifi>,
    pub wired: Option<Wired>,
    /// What carries the default route, of the links.
    pub primary: Option<olo_system::network::Kind>,
    /// A network that wants its sign-in page first (a captive portal).
    pub portal: Option<olo_system::network::Portal>,
    pub volume: Option<Volume>,
    /// Every output and input, for the speaker's menu.
    pub sound: Option<audio::Devices>,
    /// Programs a newer build would replace (olo-session's offer).
    pub upgrade: Vec<String>,
    /// Upgrading was asked for while a build was running: olo-session
    /// upgrades once it has finished.
    pub upgrade_waiting: bool,
    /// The rest of olo-session's offer: a newer release of Olo, and how
    /// installing one goes.
    pub upgrade_offer: UpgradeOffer,
    /// Unread notifications and Do Not Disturb (None: no notification
    /// service).
    pub notifications: Option<NotificationState>,
    /// Agent screens running (other than the one this Deskbar is on):
    /// the tray's monitor, and the menus' Move to Agent Screen.
    pub agent_screens: Vec<olo_kit::moving::RunningScreen>,
    /// Screens apps are sharing (olo-portal's).
    pub sharing: Vec<olo_protocol::sharing::Share>,
    /// A recording of this display going (olo-screenshot's recorder).
    pub recording: Option<olo_protocol::recording::Going>,
    /// Films playing on AirPlay receivers, and screens shown live on
    /// them (`olo-airplay play`'s and `show`'s).
    pub airplay: Vec<olo_protocol::airplay::Playing>,
    /// The AirPlay receivers paired with: the menus' Show on AirPlay.
    pub airplay_paired: Vec<olo_protocol::airplay::Paired>,
    /// The supervisor (Preferences ▸ Performance), if it is installed.
    pub supervisor: Option<Supervisor>,
    /// AirPods connected (olo-airpods' state).
    pub airpods: Option<olo_protocol::airpods::AirPods>,
    /// The phone (olo-phone's state), while there's something of it to
    /// show: it's connected, has messages unread, or a one-time code has
    /// just come.
    pub phone: Option<olo_protocol::phone::PhoneState>,
    /// Voice processing's settings (olo-voice's), for the speaker's menu.
    pub voice: olo_protocol::voice::Settings,
    /// What Olo Doctor last found: its bag in the tray while there is
    /// something to fix.
    pub doctor: olo_protocol::doctor::DoctorFound,
    /// DiskBackup, once it's set up (and shown in Deskbar).
    pub backup: Option<Backup>,
}

/// DiskBackup as its tray item shows it: only what the glyph and the tip
/// say (its progress, changing every 2 s while it runs, is read when its
/// menu opens: Deskbar isn't drawn again for it).
#[derive(Debug, Clone, PartialEq)]
pub struct Backup {
    /// Backing up, tidying or restoring ("Backing up").
    pub busy: Option<&'static str>,
    /// Not backing up, and why (turned off, on battery, the service not
    /// running).
    pub off: Option<String>,
    /// Something to see: the last didn't finish, or nothing finished for
    /// days.
    pub trouble: Option<String>,
    /// When it last finished whole, seconds since 1970.
    pub last_ok: Option<i64>,
}

/// DiskBackup's tray item, if it's set up and shown.
pub fn backup() -> Option<Backup> {
    use olo_protocol::diskbackup::{Doing, Settings, State};
    let s = Settings::load();
    if !backup_shown_by(&s) {
        return None;
    }
    let st = State::load();
    // (Said in a sentence, in the person's language: "DiskBackup:
    // backing up.")
    let busy = match st.doing {
        Doing::BackingUp => Some(olo_kit::words::tr("backing up")),
        Doing::Pruning => Some(olo_kit::words::tr("tidying")),
        Doing::Restoring => Some(olo_kit::words::tr("restoring")),
        Doing::Erasing => Some(olo_kit::words::tr("erasing")),
        Doing::Validating => Some(olo_kit::words::tr("validating")),
        Doing::Deleting { .. } => Some(olo_kit::words::tr("deleting")),
        _ => None,
    };
    let off = if st.pid == 0 {
        Some(olo_kit::words::tr("the DiskBackup service isn’t running").to_owned())
    } else if let Doing::Waiting { why } = &st.doing {
        // (The service's reason, in English: in the person's language.)
        Some(olo_kit::words::of_said(why))
    } else {
        None
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    // Days without a whole backup (at least three, or three of its own
    // intervals): said, if it isn't backing up now.
    let overdue = (3 * 86_400).max(3 * 60 * s.every_minutes as i64);
    let trouble = match (&st.last, st.last_ok) {
        (Some(l), _) if l.error.is_some() && !l.stopped() => Some(olo_kit::tr!("the last backup didn’t finish ({})", olo_kit::words::of_said(l.error.as_deref().unwrap_or_default()))),
        (_, Some(ok)) if now - ok > overdue => Some(olo_kit::words::count(((now - ok) / 86_400) as u64, "nothing backed up for a day", "nothing backed up for {n} days")),
        _ => None,
    }
    .filter(|_| busy.is_none() && s.enabled);
    Some(Backup { busy, off, trouble, last_ok: st.last_ok })
}

/// Whether DiskBackup shows here (`backup`) by its settings `s`: set up
/// (somewhere to back up to), and wanted in Deskbar.
fn backup_shown_by(s: &olo_protocol::diskbackup::Settings) -> bool {
    s.target != olo_protocol::diskbackup::Target::None && s.in_deskbar
}

/// DiskBackup's state file followed by `watch` only while DiskBackup
/// shows here (`following`: whether it is now).
fn follow_backup_state(watch: &olo_kit::watch::Watch, following: &Mutex<bool>) {
    follow_while(watch, following, || backup_shown_by(&olo_protocol::diskbackup::Settings::load()), &olo_protocol::diskbackup::State::path());
}

/// `path` followed by `watch` while `wanted` says so, `following` whether
/// it is: read and changed under `following`'s lock, so the watch's own
/// call and the one made once it's kept can't leave the two disagreeing
/// (they had been separate steps: both reviews of 2026-11-29).
fn follow_while(watch: &olo_kit::watch::Watch, following: &Mutex<bool>, wanted: impl FnOnce() -> bool, path: &std::path::Path) {
    let mut is = following.lock().unwrap_or_else(|e| e.into_inner());
    let want = wanted();
    if *is != want {
        if want {
            watch.add([path.to_path_buf()])
        } else {
            watch.remove([path.to_path_buf()])
        }
        *is = want;
    }
}

/// Whether `path` is to be followed for what's said in it. One that
/// isn't there is waited for in the folder above it, and for those in
/// the runtime folder itself (`runtime`) that is every program's state
/// going by (Token Pool's meters, rewritten as requests come and go):
/// two wakeups for each write there, for nothing (130 in 20 s at rest:
/// the investigation of 2026-11-29). So one of those is followed only
/// where it's there already or what writes it runs (`writer`); those in
/// folders of Olo's own (its runtime state's, its settings', its
/// state's: quiet at rest) always.
fn worth_following(path: &std::path::Path, runtime: &std::path::Path, writer: bool) -> bool {
    writer || path.parent() != Some(runtime) || std::fs::symlink_metadata(path).is_ok()
}

/// The supervisor (Preferences ▸ Performance) as its tray item shows
/// it: only what the glyph and the tip say. What it found and how many
/// processes it lowered are read when its menu opens (`supervisor_menu`).
/// Everything else it writes (which processes it lowered, as builds
/// start and end theirs; its log; the memory's figures; a finding's
/// evidence) changes every few seconds, and a status that changed is
/// every bar drawn again: each Deskbar drew itself anew for figures it
/// doesn't show, 39 times in 90 s while something was building
/// (2026-11-20: on an agent's screen sitting still that, and the Wi-Fi's
/// signal, were all that still drew).
#[derive(Debug, Clone, PartialEq)]
pub struct Supervisor {
    /// Turned on (its settings: at once, before it has answered).
    pub on: bool,
    /// How many things it has found, and how many of them are urgent.
    pub findings: usize,
    pub urgent: usize,
}

impl Supervisor {
    pub fn shown(on: bool, state: &olo_protocol::performance::SupervisorState) -> Supervisor {
        Supervisor { on, findings: state.findings.len(), urgent: state.urgent() }
    }
}

/// What olo-session offers to upgrade (see its upgrade.rs).
fn upgrade_path() -> PathBuf {
    // (The session's `upgrade::state_path`.)
    olo_xdg::state_runtime_dir().join(format!("upgrade-{}.json", olo_xdg::display_name()))
}

/// A release of Olo on offer (olo-session's `ReleaseOffer`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReleaseOffer {
    pub version: String,
    /// "Olo 2026.11.17".
    pub title: String,
    /// When what it holds was made, in seconds since the epoch.
    pub made: u64,
    pub download_bytes: u64,
    /// Concise summary from the release notes, if any.
    pub summary: Option<String>,
    /// Fork repository (`owner/name`), or None for official releases.
    pub repo: Option<String>,
}

/// What olo-session offers besides a build's programs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpgradeOffer {
    pub source: Option<olo_protocol::updates::Source>,
    /// When the build on offer was made (its newest program).
    pub build_made: Option<u64>,
    pub release: Option<ReleaseOffer>,
    /// A release being installed: its version, at what ("downloading",
    /// "unpacking", "installing"), and how far (0–1).
    pub installing: Option<(String, String, f32)>,
    /// Why the last release's install didn't go through.
    pub failed: Option<String>,
}

impl UpgradeOffer {
    fn read(v: &serde_json::Value) -> UpgradeOffer {
        let r = &v["release"];
        let i = &v["installing"];
        UpgradeOffer {
            source: serde_json::from_value(v["selected"].clone()).ok(),
            build_made: v["build_made"].as_u64(),
            release: r.is_object().then(|| ReleaseOffer {
                version: r["version"].as_str().unwrap_or_default().to_owned(),
                title: r["title"].as_str().filter(|t| !t.is_empty()).or(r["version"].as_str()).unwrap_or("a new release").to_owned(),
                made: r["made"].as_u64().unwrap_or(0),
                download_bytes: r["download_bytes"].as_u64().unwrap_or(0),
                summary: r["summary"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
                repo: r["repo"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
            }),
            installing: i
                .is_object()
                .then(|| (i["version"].as_str().unwrap_or_default().to_owned(), i["doing"].as_str().unwrap_or("downloading").to_owned(), i["fraction"].as_f64().unwrap_or(0.0) as f32)),
            failed: v["failed"].as_str().map(str::to_owned),
        }
    }
}

/// What's on offer, and whether olo-session waits for a build to finish
/// to upgrade.
fn upgrade() -> (Vec<String>, bool, UpgradeOffer) {
    let Ok(text) = std::fs::read_to_string(upgrade_path()) else { return (Vec::new(), false, UpgradeOffer::default()) };
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let programs = v["programs"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    (programs, v["waiting"].as_bool().unwrap_or(false), UpgradeOffer::read(&v))
}

/// Whether there's anything to upgrade to, or one under way.
pub fn upgrade_shown(s: &Status) -> bool {
    !s.upgrade.is_empty() || s.upgrade_waiting || s.upgrade_offer.release.is_some() || s.upgrade_offer.installing.is_some()
}

/// The agent screens running: those `olo-screen` lists in
/// `$XDG_RUNTIME_DIR/olo-screens` whose session is still alive (as its
/// `Screen::alive` judges), leaving out the screen this Deskbar is on.
fn screens_dir() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    olo_xdg::legacy::runtime_file(&dir, "olo-screens")
}

/// A screen's own file in the screens' folder (not a viewer's frame).
fn screen_file(p: &std::path::Path) -> bool {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.ends_with(".json") && !name.ends_with("-settings.json")
}

fn agent_screens() -> Vec<olo_kit::moving::RunningScreen> {
    olo_kit::moving::screens()
}

enum AudioRequest {
    ToggleMute,
    Set(f32),
}

/// Volume changes go to a worker thread (the sound server can be slow to
/// answer), newest slider position winning.
fn audio_worker() -> &'static Mutex<Sender<AudioRequest>> {
    static TX: OnceLock<Mutex<Sender<AudioRequest>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = channel::<AudioRequest>();
        std::thread::Builder::new()
            .name("deskbar-audio".into())
            .spawn(move || {
                while let Ok(mut req) = rx.recv() {
                    // Skip slider positions already overtaken by newer ones.
                    while let Ok(next) = rx.try_recv() {
                        if let (AudioRequest::Set(_), AudioRequest::Set(_)) = (&req, &next) {
                            req = next;
                        } else {
                            run_audio(req);
                            req = next;
                        }
                    }
                    run_audio(req);
                }
            })
            .expect("thread");
        Mutex::new(tx)
    })
}

fn run_audio(req: AudioRequest) {
    let r = match req {
        AudioRequest::ToggleMute => audio::toggle_mute(),
        AudioRequest::Set(level) => audio::set_volume(level),
    };
    if let Err(e) = r {
        tracing::warn!("sound server: {e}");
    }
}

/// Make `name` where sound goes or comes from (off the UI thread).
pub fn set_default_device(kind: audio::Kind, name: String) {
    std::thread::spawn(move || {
        let set = if kind == audio::Kind::Output && name == audio::NO_OUTPUT { audio::set_no_output() } else { audio::set_default(kind, &name) };
        if let Err(e) = set {
            tracing::warn!("sound server: {e}");
        }
    });
}

pub fn toggle_mute() {
    let _ = audio_worker().lock().unwrap().send(AudioRequest::ToggleMute);
}

pub fn set_volume(level: f32) {
    let _ = audio_worker().lock().unwrap().send(AudioRequest::Set(level));
}

type Shared<F> = Mutex<(Status, Option<Status>, F)>;

/// The links as NetworkManager last said, with their addresses and rates,
/// for their menus: kept out of [`Status`], since a Wi-Fi rate changes
/// every few seconds and the tray doesn't draw it.
fn links_cell() -> &'static Mutex<olo_system::network::Links> {
    static LINKS: OnceLock<Mutex<olo_system::network::Links>> = OnceLock::new();
    LINKS.get_or_init(Default::default)
}

pub fn links() -> olo_system::network::Links {
    links_cell().lock().unwrap().clone()
}

/// Apply `update` to the current status and send it if it changed
/// (which parts did is logged at debug level, by name: a status sent is
/// the bar drawn again, so what changes often is worth knowing).
fn publish<F: Fn(Status)>(shared: &Shared<F>, update: impl FnOnce(&mut Status)) {
    let mut g = shared.lock().unwrap();
    let (current, last, send) = &mut *g;
    update(current);
    if last.as_ref() != Some(current) {
        if let Some(last) = last.as_ref()
            && tracing::enabled!(tracing::Level::DEBUG)
        {
            tracing::debug!(changed = ?current.differs(last), "status");
        }
        send(current.clone());
        *last = Some(current.clone());
    }
}

impl Status {
    /// The names of the parts that differ from `other`'s.
    fn differs(&self, other: &Status) -> Vec<&'static str> {
        macro_rules! parts {
            ($($part:ident),* $(,)?) => {{
                // (Every part: one added to `Status` and not here doesn't compile.)
                let Status { $($part: _),* } = self;
                [$((stringify!($part), self.$part != other.$part)),*].into_iter().filter(|(_, differs)| *differs).map(|(name, _)| name).collect()
            }};
        }
        parts!(
            battery,
            wifi,
            wired,
            primary,
            portal,
            volume,
            sound,
            upgrade,
            upgrade_waiting,
            upgrade_offer,
            notifications,
            agent_screens,
            sharing,
            recording,
            airplay,
            airplay_paired,
            supervisor,
            airpods,
            phone,
            voice,
            doctor,
            backup,
        )
    }
}

/// Watch the machine; `send` is called whenever something changed.
/// What other programs write to files (the bell's count, the agent
/// screens, a new build to upgrade to) follows those files as they change
/// (`olo_kit::watch`); battery and Wi-Fi as UPower and NetworkManager
/// say they change;
/// volume changes arrive as events from the sound server.
pub fn spawn(send: impl Fn(Status) + Send + 'static) {
    let shared = Arc::new(Mutex::new((Status::default(), None::<Status>, send)));
    // The battery and Wi-Fi as UPower and NetworkManager say they
    // change (nothing polled).
    let on_battery = shared.clone();
    // None as the sound output, as chosen before: the sound server forgot
    // its silent output when the last session ended, so it's made again.
    if olo_protocol::sound::SoundChoice::load().no_output {
        std::thread::spawn(|| {
            if let Err(e) = audio::set_no_output() {
                tracing::warn!("sound server: no output: {e}");
            }
        });
    }
    olo_system::battery::watch(move |b| {
        // (Plugged in shows so even when it isn't charging: full, or held
        // at a charge limit.)
        let battery = b.map(|b| Battery { percent: b.percent, plugged: b.plugged_in(), charging: b.state == olo_system::battery::State::Charging });
        publish(&on_battery, |s| s.battery = battery);
    });
    let on_links = shared.clone();
    if let Err(e) = olo_system::network::watch_links(move |l| {
        let wifi = l.wifi.as_ref().map(|w| (w.ssid.clone(), w.strength));
        let wired = l.wired.as_ref().map(|d| Wired { speed: d.speed });
        let (primary, portal) = (l.primary, l.portal.clone());
        *links_cell().lock().unwrap() = l;
        publish(&on_links, |s| {
            s.wifi = wifi.map(|(ssid, strength)| {
                // (Of the same network: another's starts afresh.)
                let was = s.wifi.as_ref().filter(|w| w.ssid == ssid).map(|w| w.bars);
                Wifi { bars: wifi_bars(strength, was), ssid }
            });
            s.wired = wired;
            s.primary = primary;
            s.portal = portal;
        });
    }) {
        tracing::debug!("NetworkManager: {e}");
    }
    let (notes, screens, upgrades, sharing) = (NotificationState::path(), screens_dir(), upgrade_path(), olo_protocol::SharingState::path());
    use olo_protocol::performance::{PerformanceSettings, SupervisorState};
    let (perf, supervising) = (PerformanceSettings::path(), SupervisorState::path());
    let pods = olo_protocol::airpods::AirPodsState::path();
    let phone = olo_protocol::phone::PhoneState::path();
    let voice = olo_protocol::voice::Settings::path();
    let doctor = olo_protocol::doctor::DoctorFound::path();
    let (backup_state, backup_settings) = (olo_protocol::diskbackup::State::path(), olo_protocol::diskbackup::Settings::path());
    let display = olo_protocol::recording::this_display();
    let recording = olo_protocol::recording::path_for(&display);
    let airplay = olo_protocol::airplay::dir();
    let paired = olo_protocol::airplay::pairings_path();
    let installed = olo_xdg::find_program("olo-supervisor").is_some();
    let read = {
        let (notes, screens, upgrades, sharing, shared) = (notes.clone(), screens.clone(), upgrades.clone(), sharing.clone(), shared.clone());
        let (perf, supervising, pods, voice, doctor) = (perf.clone(), supervising.clone(), pods.clone(), voice.clone(), doctor.clone());
        let phone = phone.clone();
        let (recording, display, airplay, paired) = (recording.clone(), display.clone(), airplay.clone(), paired.clone());
        let (backup_state, backup_settings) = (backup_state.clone(), backup_settings.clone());
        move |changed: &[PathBuf]| {
            let all = changed.is_empty();
            // The screens' folder also has viewers' frames going through
            // it, several a second: only a screen's own file counts.
            let in_screens: Vec<&PathBuf> = changed.iter().filter(|p| p.parent() == Some(screens.as_path())).collect();
            let screens_changed = in_screens.iter().any(|p| screen_file(p)) || (in_screens.is_empty() && changed.contains(&screens));
            let (state, n, up) = ((all || changed.contains(&notes)).then(NotificationState::load), (all || screens_changed).then(agent_screens), (all || changed.contains(&upgrades)).then(upgrade));
            let shares = (all || changed.contains(&sharing)).then(|| olo_protocol::SharingState::load().shares);
            let airpods = (all || changed.contains(&pods)).then(|| olo_protocol::airpods::AirPodsState::load().connected().cloned());
            let the_phone = (all || changed.contains(&phone)).then(|| Some(olo_protocol::phone::PhoneState::load()).filter(phone_shown));
            let voice_settings = (all || changed.contains(&voice)).then(olo_protocol::voice::Settings::load);
            let found = (all || changed.contains(&doctor)).then(olo_protocol::doctor::DoctorFound::load);
            let recorded = (all || changed.contains(&recording)).then(|| olo_protocol::recording::going_on(&display));
            // (Each play says how it goes in a file of its own in the folder.)
            let plays = (all || changed.iter().any(|p| p.starts_with(&airplay))).then(olo_protocol::airplay::all);
            let receivers = (all || changed.contains(&paired)).then(olo_protocol::airplay::paired);
            let backed_up = (all || changed.contains(&backup_state) || changed.contains(&backup_settings)).then(backup);
            let supervisor =
                (installed && (all || changed.contains(&perf) || changed.contains(&supervising))).then(|| Supervisor::shown(PerformanceSettings::load().enabled, &SupervisorState::load()));
            publish(&shared, |s| {
                if let Some(r) = recorded {
                    s.recording = r;
                }
                if let Some(p) = plays {
                    s.airplay = p;
                }
                if let Some(r) = receivers {
                    s.airplay_paired = r;
                }
                if let Some(b) = backed_up {
                    s.backup = b;
                }
                if let Some(a) = airpods {
                    s.airpods = a;
                }
                if let Some(p) = the_phone {
                    s.phone = p;
                }
                if let Some(v) = voice_settings {
                    s.voice = v;
                }
                if let Some(f) = found {
                    s.doctor = f;
                }
                if supervisor.is_some() {
                    s.supervisor = supervisor;
                }
                if let Some(shares) = shares {
                    s.sharing = shares;
                }
                if let Some(state) = state {
                    s.notifications = state;
                }
                if let Some(n) = n {
                    s.agent_screens = n;
                }
                if let Some((up, waiting, offer)) = up {
                    s.upgrade = up;
                    s.upgrade_waiting = waiting;
                    s.upgrade_offer = offer;
                }
            });
        }
    };
    read(&[]);
    let read = Arc::new(read);
    let on_change = read.clone();
    // Those in the runtime folder itself only while what writes them runs
    // (`worth_following`): the supervisor's, Olo Doctor's, the AirPods'
    // and the phone's services run in the person's real session alone,
    // and write there for every session of theirs (agent screens' too);
    // DiskBackup's state only while it shows here (`follow_backup_state`,
    // looked at again as its settings change). The Agent Screens' folder
    // always: a screen is started at any time, by any agent, and the first
    // makes it (no setting says one will).
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let services = olo_xdg::session::real_display().is_some();
    let mut followed = vec![notes, screens, upgrades, sharing, perf, voice, recording, backup_settings.clone(), airplay, paired];
    followed.extend([(supervising, installed), (pods, true), (phone, true), (doctor, true)].into_iter().filter(|(p, shown)| *shown && worth_following(p, &runtime, services)).map(|(p, _)| p));
    let backup_following = Arc::new(Mutex::new(backup_shown_by(&olo_protocol::diskbackup::Settings::load())));
    let backup_followed = *backup_following.lock().unwrap_or_else(|e| e.into_inner());
    followed.extend(backup_followed.then_some(backup_state));
    let kept: Arc<OnceLock<olo_kit::watch::Watch>> = Arc::new(OnceLock::new());
    let (again, following) = (kept.clone(), backup_following.clone());
    let watch = olo_kit::watch::watch(followed, move |changed| {
        if changed.contains(&backup_settings)
            && let Some(w) = again.get()
        {
            follow_backup_state(w, &following);
        }
        on_change(changed)
    });
    // Deskbar's for as long as it runs. (Shown or not since it was looked
    // at, before the watch was kept here: caught up with.)
    if let Some(w) = watch {
        let _ = kept.set(w);
    }
    if let Some(w) = kept.get() {
        follow_backup_state(w, &backup_following);
    }
    std::mem::forget(kept);
    // (And what changed before the watch was kept, read again: the first
    // reading was made before it, Astra's review, 2026-11-29.)
    read(&[]);
    // A screen whose session ended without a word (killed) leaves its
    // file behind: looked at now and then while there are any.
    let counted = shared.clone();
    std::thread::Builder::new()
        .name("deskbar-screens".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(30));
                // (Likewise a share whose portal died.) The lock let go
                // before reading: `read` takes it again to publish.
                let again = {
                    let g = counted.lock().unwrap();
                    !g.0.agent_screens.is_empty() || !g.0.sharing.is_empty() || g.0.recording.is_some() || !g.0.airplay.is_empty()
                };
                if again {
                    read(&[]);
                }
            }
        })
        .expect("thread");
    std::thread::Builder::new()
        .name("deskbar-volume".into())
        .spawn(move || {
            // The devices (the speaker's menu) and the default output's
            // volume, from one change feed.
            audio::watch_devices(|d| {
                let volume = d.as_ref().and_then(|d| d.default_device(audio::Kind::Output)).map(|o| Volume { level: o.volume.level, muted: o.volume.muted });
                publish(&shared, |s| {
                    s.volume = volume;
                    s.sound = d;
                });
            })
        })
        .expect("thread");
}

// ---- clock --------------------------------------------------------------------

unsafe extern "C" {
    fn tzset();
}

fn local_now() -> libc::tm {
    // SAFETY: localtime_r writes into the zeroed struct we own.
    unsafe {
        // Pick up a time zone changed since the last tick.
        tzset();
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    }
}

/// `unix` seconds as a time of day, in the Deskbar clock's style (without
/// seconds).
/// The local day `unix` is in, as a number (days since 1970 here): two
/// times on the same day the same, the next day one more.
pub fn local_day(unix: i64) -> i64 {
    // SAFETY: localtime_r writes into the zeroed struct we own.
    let off = unsafe {
        tzset();
        let t = unix as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_gmtoff as i64
    };
    (unix + off).div_euclid(86_400)
}

/// The day `unix` is in here, in full: "Wednesday, November 18, 2026",
/// or without the year.
pub fn long_date(unix: i64, year: bool) -> String {
    // SAFETY: localtime_r writes into the zeroed struct we own.
    let tm = unsafe {
        tzset();
        let t = unix as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    day(&tm).named(false, year)
}

pub fn time_of_day(unix: u64, clock: &olo_protocol::ClockSettings) -> String {
    // SAFETY: localtime_r writes into the zeroed struct we own.
    let tm = unsafe {
        tzset();
        let t = unix as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    let clock = olo_protocol::ClockSettings { show_seconds: false, show_day: false, ..clock.clone() };
    format_clock(&tm, &clock)
}

/// Keep the day so the tray can fit the date beside a long clock.
pub fn clock_text(clock: &olo_protocol::ClockSettings) -> (Day, String) {
    let tm = local_now();
    let clock = olo_protocol::ClockSettings { show_day: false, ..clock.clone() };
    (day(&tm), format_clock(&tm, &clock))
}

fn day(tm: &libc::tm) -> Day {
    Day::new(tm.tm_year + 1900, (tm.tm_mon + 1) as u8, tm.tm_mday as u8)
}

fn format_clock(tm: &libc::tm, clock: &olo_protocol::ClockSettings) -> String {
    let time = olo_kit::when::civil_time(tm.tm_hour as u32, tm.tm_min as u32, clock.show_seconds.then_some(tm.tm_sec as u32), clock.twenty_four_hour);
    if clock.show_day { olo_kit::clock::with_weekday(day(tm).weekday(), &time, true) } else { time }
}

/// Until the clock next changes: the next second, or the next minute.
/// Seconds from now until `minute` (after midnight, local time) comes
/// next.
pub fn seconds_until(minute: u32) -> u32 {
    let tm = local_now();
    let now = tm.tm_hour as u32 * 3600 + tm.tm_min as u32 * 60 + tm.tm_sec as u32;
    let at = minute * 60;
    if at > now { at - now } else { at + 86_400 - now }
}

pub fn until_next_tick(seconds: bool) -> Duration {
    if seconds {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        return Duration::from_nanos(1_000_000_000 - now.subsec_nanos() as u64) + Duration::from_millis(10);
    }
    let tm = local_now();
    Duration::from_secs((60 - tm.tm_sec.clamp(0, 59)) as u64) + Duration::from_millis(50)
}

// ---- glyphs -------------------------------------------------------------------
//
// Each is drawn in a 16-point square `r`: lines that run straight are on
// device pixels at every scale (`style`'s lines and snapped boxes), the
// rest exact-coverage paths (`PathBuilder`) and the GPU's discs, rings
// and arcs (`paint_sector`).

fn ink(p: &Palette) -> Hsla {
    c(p.panel_text)
}

/// Ink for an off or empty part: halfway to the background, so it reads in
/// light and dark alike (a darker shade vanishes on a dark tray).
fn dim(p: &Palette) -> Hsla {
    c(olo_kit::palette::mix(p.panel_text, p.panel_background, 0.6))
}

/// `v` points as whole device pixels.
fn whole(g: &Painter, v: f32) -> f32 {
    let s = g.scale_factor();
    (v * s).round() / s
}

fn pt(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds { origin: pt(x, y), size: size(px(w), px(h)) }
}

fn corners(min: (f32, f32), max: (f32, f32)) -> Bounds<Pixels> {
    Bounds::from_corners(pt(min.0, min.1), pt(max.0, max.1))
}

/// `pts` filled.
fn polygon(g: &mut Painter, pts: &[(f32, f32)], color: Hsla) {
    let mut path = PathBuilder::fill();
    path.move_to(pt(pts[0].0, pts[0].1));
    for &(x, y) in &pts[1..] {
        path.line_to(pt(x, y));
    }
    path.close();
    if let Ok(path) = path.build() {
        g.paint_path(path, color);
    }
}

/// A line through `pts`, `width` wide (closed back to the first).
fn polyline(g: &mut Painter, pts: &[(f32, f32)], width: f32, closed: bool, color: Hsla) {
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(pt(pts[0].0, pts[0].1));
    for &(x, y) in &pts[1..] {
        path.line_to(pt(x, y));
    }
    if closed {
        path.close();
    }
    if let Ok(path) = path.build() {
        g.paint_path(path, color);
    }
}

fn disc(g: &mut Painter, c: (f32, f32), r: f32, color: Hsla) {
    g.paint_sector(pt(c.0, c.1), px(0.0), px(r), 0.0, std::f32::consts::TAU, color);
}

/// A line `width` wide round `c` at `radius`, from `start` radians
/// clockwise from 12 o'clock, `sweep` round.
fn arc(g: &mut Painter, c: (f32, f32), radius: f32, width: f32, start: f32, sweep: f32, color: Hsla) {
    g.paint_sector(pt(c.0, c.1), px(radius - width / 2.0), px(radius + width / 2.0), start, sweep, color);
}

/// `b` filled, its corners rounded `radius`.
fn round_rect(g: &mut Painter, b: Bounds<Pixels>, radius: f32, color: Hsla) {
    g.paint_quad(quad(b, px(radius), color, px(0.0), transparent_black(), BorderStyle::Solid));
}

/// `b`'s outline, a hairline inside it, its corners rounded `radius`
/// (and filled `fill`).
fn round_frame(g: &mut Painter, b: Bounds<Pixels>, radius: f32, fill: Hsla, line: Hsla) {
    g.paint_quad(quad(b, px(radius), fill, style::hairline(g), line, BorderStyle::Solid));
}

fn left_top(r: Bounds<Pixels>) -> (f32, f32) {
    (f32::from(r.left()), f32::from(r.top()))
}

pub fn draw_battery(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, percent: u32, charging: bool) {
    // On device pixels at any scale: the body's outline a hairline, the
    // nub as far from its top as its bottom, the charge a line inside.
    let (l, t) = left_top(r);
    let body = style::snap(g, rect(l, t + 3.0, 14.0, 10.0));
    round_frame(g, body, 1.5, transparent_black(), ink(p));
    let gap = whole(g, 3.0);
    let (bl, bt, br, bb) = (f32::from(body.left()), f32::from(body.top()), f32::from(body.right()), f32::from(body.bottom()));
    round_rect(g, corners((br, bt + gap), (br + whole(g, 1.5), bb - gap)), 0.5, ink(p));
    let fill = if charging {
        c(p.success)
    } else if percent <= 10 {
        c(p.failure)
    } else if percent <= 20 {
        c(p.warning)
    } else {
        ink(p)
    };
    let inner = style::inset(g, body, 2.0);
    let level = (percent.min(100) as f32) / 100.0;
    let w = whole(g, f32::from(inner.size.width) * level).max(f32::from(style::hairline(g)));
    round_rect(g, Bounds { origin: inner.origin, size: size(px(w), inner.size.height) }, 0.5, fill);
    if charging {
        let (cx, cy) = ((bl + br) / 2.0, (bt + bb) / 2.0);
        let bolt = [(cx + 1.0, cy - 5.0), (cx - 2.5, cy + 0.5), (cx - 0.2, cy + 0.5), (cx - 1.0, cy + 5.0), (cx + 2.5, cy - 0.5), (cx + 0.2, cy - 0.5)];
        polygon(g, &bolt, c(p.hue(Hue::Yellow)));
        polyline(g, &bolt, 0.8, true, ink(p));
    }
}

/// Wi-Fi: a dot and three arcs, as many lit as the signal is strong
/// (`wifi_bars`); all dim while it isn't connected (`bars` None).
pub fn draw_wifi(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, bars: Option<u8>) {
    let origin = (f32::from(r.center().x), f32::from(r.bottom()) - 2.5);
    let (joined, bars) = (bars.is_some(), bars.unwrap_or(0));
    disc(g, origin, 1.4, if joined { ink(p) } else { dim(p) });
    // A quarter turn each, centred on straight up.
    let pi = std::f32::consts::PI;
    for i in 1..=3 {
        let color = if i <= bars { ink(p) } else { dim(p) };
        arc(g, origin, 3.5 * i as f32, 1.5, 1.75 * pi, 0.5 * pi, color);
    }
}

/// An Ethernet port, as on the machine's side: its opening in a hairline
/// with the latch's notch at the bottom, and its contacts along the top,
/// all on device pixels.
pub fn draw_ethernet(g: &mut Painter, r: Bounds<Pixels>, p: &Palette) {
    let (l, t) = left_top(r);
    let s = g.scale_factor();
    let hair = f32::from(style::hairline(g));
    let body = style::snap(g, rect(l + 1.0, t + 2.0, 14.0, 10.0));
    let (bl, bt, br, bb) = (f32::from(body.left()), f32::from(body.top()), f32::from(body.right()), f32::from(body.bottom()));
    // In device pixels: what's centred leaves as many on each side, so a
    // width the body's odd or even as it is.
    let width = ((br - bl) * s).round();
    let even = |w: f32| if (width - w) % 2.0 == 0.0 { w } else { w + 1.0 };
    let (dhair, pitch) = ((hair * s).round(), {
        let p = (2.5 * s).round();
        if (width - (3.0 * p + (hair * s).round())) % 2.0 == 0.0 { p } else { p + 1.0 }
    });
    // The notch.
    let notch = even((6.0 * s).round());
    let nl = bl + (width - notch) / 2.0 / s;
    let (nr, nb) = (nl + notch / s, whole(g, bb + 2.5));
    style::hline(g, px(bl), px(br), px(bt), ink(p));
    style::vline(g, px(bl), px(bt), px(bb), ink(p));
    style::vline_left_of(g, px(br), px(bt), px(bb), ink(p));
    style::hline_above(g, px(bl), px(nl + hair), px(bb), ink(p));
    style::hline_above(g, px(nr - hair), px(br), px(bb), ink(p));
    style::vline(g, px(nl), px(bb - hair), px(nb), ink(p));
    style::vline_left_of(g, px(nr), px(bb - hair), px(nb), ink(p));
    style::hline_above(g, px(nl), px(nr), px(nb), ink(p));
    // Four contacts, as far apart as each other, under the top.
    let span = 3.0 * pitch + dhair;
    let first = bl + (width - span) / 2.0 / s;
    let (top, bottom) = (bt + whole(g, 2.0), bt + whole(g, 5.0));
    for i in 0..4 {
        style::vline(g, px(first + i as f32 * pitch / s), px(top), px(bottom), ink(p));
    }
}

pub fn draw_volume(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, level: f32, muted: bool) {
    let x = f32::from(r.left()) + 1.0;
    let cy = f32::from(r.center().y);
    polygon(g, &[(x, cy - 2.5), (x + 3.0, cy - 2.5), (x + 7.0, cy - 6.0), (x + 7.0, cy + 6.0), (x + 3.0, cy + 2.5), (x, cy + 2.5)], ink(p));
    if muted {
        let red = c(p.failure);
        g.paint_segment(pt(x + 9.5, cy - 3.0), pt(x + 14.5, cy + 3.0), px(1.4), false, red);
        g.paint_segment(pt(x + 9.5, cy + 3.0), pt(x + 14.5, cy - 3.0), px(1.4), false, red);
        return;
    }
    let waves = if level <= 0.01 {
        0
    } else if level < 0.34 {
        1
    } else if level < 0.67 {
        2
    } else {
        3
    };
    // Round 3 o'clock, 0.8 radians each way.
    let half_turn = std::f32::consts::FRAC_PI_2;
    for i in 1..=3 {
        let color = if i <= waves { ink(p) } else { dim(p) };
        arc(g, (x + 6.0, cy), 2.5 + 2.6 * i as f32, 1.3, half_turn - 0.8, 1.6, color);
    }
}

/// A newer build is ready: a green arrow rising out of a tray.
pub fn draw_upgrade(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, done: Option<f32>) {
    let cx = f32::from(r.center().x);
    let (rt, rb) = (f32::from(r.top()), f32::from(r.bottom()));
    // The arrow, filled, then its outline.
    let (top, neck, foot) = (rt + 1.5, rt + 7.5, rb - 4.5);
    let edge = [(cx, top), (cx + 5.5, neck), (cx + 2.5, neck), (cx + 2.5, foot), (cx - 2.5, foot), (cx - 2.5, neck), (cx - 5.5, neck)];
    polygon(g, &edge, c(p.success));
    polyline(g, &edge, 1.0, true, ink(p));
    // The tray it rises from.
    let (l, right, b) = (whole(g, f32::from(r.left()) + 1.0), whole(g, f32::from(r.right()) - 1.0), whole(g, rb - 1.0));
    let post = b - whole(g, 4.0);
    style::hline_above(g, px(l), px(right), px(b), ink(p));
    style::vline(g, px(l), px(post), px(b), ink(p));
    style::vline_left_of(g, px(right), px(post), px(b), ink(p));
    // A release being installed: the tray fills from the left as it goes.
    if let Some(done) = done {
        let fill_to = whole(g, l + 1.0 + (right - l - 2.0) * done.clamp(0.0, 1.0));
        let top = whole(g, b - 3.0);
        style::fill_rect(g, Bounds::from_corners(point(px(l + 1.0), px(top)), point(px(fill_to), px(b - 1.0))), c(p.success));
    }
}

/// A bell, with a count of unread notifications (in `badge_hue`, or the
/// look's red); struck through and dim while Do Not Disturb is on.
pub fn draw_bell(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, unread: u32, quiet: bool, badge_hue: Option<olo_kit::palette::Hue>) {
    let color = if quiet { dim(p) } else { ink(p) };
    let cx = f32::from(r.center().x) - 0.5;
    // The body: a dome widening to a lip.
    let top = f32::from(r.top()) + 2.5;
    let lip = f32::from(r.bottom()) - 4.0;
    let mut outline: Vec<(f32, f32)> = (0..=12)
        .map(|k| {
            let a = std::f32::consts::PI * (1.0 + k as f32 / 12.0);
            (cx + a.cos() * 3.6, top + 3.6 + a.sin() * 3.6)
        })
        .collect();
    outline.extend([(cx + 4.4, lip - 1.5), (cx - 4.4, lip - 1.5)]);
    polygon(g, &outline, color);
    let base = style::snap(g, corners((cx - 6.0, lip - 2.0), (cx + 6.0, lip)));
    round_rect(g, base, 1.0, color);
    // The clapper.
    disc(g, (cx, lip + 1.6), 1.6, color);
    if quiet {
        let (a, b) = (pt(cx - 6.0, top - 0.5), pt(cx + 6.0, lip + 3.0));
        g.paint_segment(a, b, px(3.0), false, c(p.panel_background));
        g.paint_segment(a, b, px(1.4), false, ink(p));
    }
    if unread > 0 {
        // (In the colour of what it counts: unread notifications, blue as
        // their dots are. Red is what waits in an app.)
        badge(g, r, p, unread as usize, badge_hue.map_or(p.notice, |h| p.hue(h)));
    }
}

/// A count in a pill on a glyph's top-right corner.
fn badge(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, n: usize, fill: olo_kit::palette::Rgba) {
    let text = if n > 99 { "99+".to_string() } else { n.to_string() };
    let font = style::ui_font(FontWeight::BOLD);
    let w = (f32::from(style::text_width(text.clone(), 8.5, font.clone())) + 4.0).max(10.0);
    let b = style::snap(g, rect(f32::from(r.right()) + 3.0 - w, f32::from(r.top()) - 1.5, w, 10.0));
    // Ringed in the panel's colour, a line wide (whole device pixels).
    let ring = style::hairline(g);
    let outer = Bounds::from_corners(point(b.left() - ring, b.top() - ring), point(b.right() + ring, b.bottom() + ring));
    round_rect(g, outer, 5.0 + f32::from(ring), c(p.panel_background));
    round_rect(g, b, 5.0, c(fill));
    // White, as ever; near black only where white would be lost on the
    // fill (a hue a person may choose for the bell's count: yellow above
    // all, and the lighter greens and oranges of a dark look).
    let on = if olo_kit::palette::contrast(fill, [255, 255, 255, 255]) < 2.6 { olo_kit::black().opacity(0.85) } else { olo_kit::white() };
    style::label(g, b.center().x, b.center().y, style::Align::Center, text, 8.5, font, on);
}

/// A monitor: its screen (`fill` behind a hairline), on a stand on
/// device pixels; the screen an odd number of points wide, so the stand
/// stands in the middle. Its screen.
fn monitor(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, fill: Hsla) -> Bounds<Pixels> {
    let hair = f32::from(style::hairline(g));
    let (l, t) = left_top(r);
    let screen = style::snap(g, rect(l + 0.5, t + 2.0, 15.0, 10.0));
    round_frame(g, screen, 1.5, fill, ink(p));
    let cx = f32::from(screen.center().x);
    let stand = whole(g, cx - hair / 2.0);
    let foot = whole(g, f32::from(r.bottom()) - 1.0);
    style::vline(g, px(stand), screen.bottom(), px(foot), ink(p));
    style::hline_above(g, px(whole(g, cx - 4.0)), px(whole(g, cx + 4.0)), px(foot), ink(p));
    screen
}

/// Agent screens are running: a monitor with a pointer on it, and their
/// count when there is more than one.
pub fn draw_screens(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, count: usize) {
    let screen = monitor(g, r, p, c(p.keyboard_navigation).opacity(0.35));
    // The agent's pointer, in the middle of the screen.
    let (x, y) = (f32::from(screen.center().x) - 2.5, f32::from(screen.top()) + 1.5);
    polygon(g, &[(x, y), (x, y + 5.5), (x + 4.2, y + 4.2)], ink(p));
    g.paint_segment(pt(x + 1.8, y + 4.0), pt(x + 3.4, y + 6.6), px(1.3), false, ink(p));
    if count > 1 {
        badge(g, r, p, count, p.keyboard_navigation);
    }
}

/// The supervisor (Preferences ▸ Performance): a speedometer, a dial open
/// at the bottom with its needle up at speed (the dial tinted) while it's
/// on, resting low and dim while off; what it found as a count, red if
/// any is urgent.
pub fn draw_gauge(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, on: bool, findings: usize, urgent: bool) {
    let line = if on { ink(p) } else { dim(p) };
    let centre = style::snap_centred(g, pt(f32::from(r.center().x), f32::from(r.top()) + 8.5), 1.0, 1.0).center();
    let centre = (f32::from(centre.x), f32::from(centre.y));
    let radius = 6.6;
    let pi = std::f32::consts::PI;
    // From the lower left over the top to the lower right.
    if on {
        let rim: Vec<(f32, f32)> = (0..=24).map(|i| 1.25 * pi - 1.5 * pi * i as f32 / 24.0).map(|a| (centre.0 + radius * a.cos(), centre.1 - radius * a.sin())).collect();
        polygon(g, &rim, c(p.keyboard_navigation).opacity(0.3));
    }
    arc(g, centre, radius, 1.3, 1.25 * pi, 1.5 * pi, line);
    // (Straight up, clear of the count beside it.)
    let a = if on { pi * 0.5 } else { pi * 1.1 };
    let tip = (centre.0 + a.cos() * (radius - 1.6), centre.1 - a.sin() * (radius - 1.6));
    g.paint_segment(pt(centre.0, centre.1), pt(tip.0, tip.1), px(1.4), false, line);
    disc(g, centre, 1.4, line);
    if on && findings > 0 {
        badge(g, r, p, findings, if urgent { p.failure } else { p.warning });
    }
}

/// This Deskbar's display, of several: a monitor with the display's
/// number in it ("D1" in its workspaces' names).
pub fn draw_display(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, number: i32) {
    let screen = monitor(g, r, p, c(p.panel_background));
    style::label(g, screen.center().x, screen.center().y, style::Align::Center, olo_protocol::display_number_text(number), 8.0, style::ui_font(FontWeight::BOLD), ink(p));
}

/// A screen being shared: the screen, with the red dot of a recording
/// in its corner (it is being seen elsewhere: never easy to miss).
pub fn draw_sharing(g: &mut Painter, r: Bounds<Pixels>, p: &Palette) {
    let screen = monitor(g, r, p, c(p.failure).opacity(0.18));
    // The dot, ringed in the panel's colour so it stands off the frame.
    let at = style::snap_centred(g, pt(f32::from(screen.right()) - 1.0, f32::from(screen.top()) + 1.0), 5.0, 5.0).center();
    let at = (f32::from(at.x), f32::from(at.y));
    disc(g, at, 3.4, c(p.panel_background));
    disc(g, at, 2.5, c(p.failure));
}

/// A film playing on an AirPlay receiver: a screen with the mark of
/// what it's doing on it (playing, or paused), and how many when there
/// is more than one.
pub fn draw_airplay(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, paused: bool, count: usize) {
    let screen = monitor(g, r, p, c(p.success).opacity(0.22));
    // The mark is placed in device pixels inside the screen's frame, so it
    // sits in the middle at every scale: as many pixels above as below,
    // left as right.
    let s = g.scale_factor();
    let hair = (f32::from(style::hairline(g)) * s).round();
    let (left, top) = ((f32::from(screen.left()) * s).round() + hair, (f32::from(screen.top()) * s).round() + hair);
    let (wide, tall) = ((f32::from(screen.size.width) * s).round() - 2.0 * hair, (f32::from(screen.size.height) * s).round() - 2.0 * hair);
    let above = (tall / 6.0).round().max(1.0);
    let high = tall - 2.0 * above;
    let at = |x: f32, y: f32| ((left + x) / s, (top + y) / s);
    if paused {
        // Two bars; the gap between them a pixel wider where the middle
        // would otherwise fall off-centre.
        let bar = (2.0 * s).round();
        let mut gap = s.round().max(1.0);
        if (wide - 2.0 * bar - gap) % 2.0 != 0.0 {
            gap += 1.0;
        }
        let side = (wide - 2.0 * bar - gap) / 2.0;
        for x in [side, side + bar + gap] {
            let (x, y) = at(x, above);
            style::fill_rect(g, rect(x, y, bar / s, high / s), ink(p));
        }
    } else {
        // (A pixel wider where that puts as much room on its left as on
        // its right.)
        let mut across = (high * 0.85).round();
        if (wide - across) % 2.0 != 0.0 {
            across += 1.0;
        }
        let side = (wide - across) / 2.0;
        polygon(g, &[at(side, above), at(side, above + high), at(side + across, above + high / 2.0)], ink(p));
    }
    if count > 1 {
        badge(g, r, p, count, p.success);
    }
}

/// DiskBackup (its app icon's hard disk and arrow, in ink): a drive in a
/// circular arrow going round it; the drive's light and the arrow green
/// (the icon's) while it's busy (backing up, tidying, restoring: green,
/// not the selection's blue, so it shows with its menu open); all dim while
/// it isn't backing up (turned off, on battery); a dot (`trouble`'s
/// colour) when there's something to see.
pub fn draw_backup(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, busy: bool, off: bool, trouble: Option<Hsla>) {
    let line = if off { dim(p) } else { ink(p) };
    let centre = style::snap_centred(g, r.center(), 1.0, 1.0).center();
    let centre = (f32::from(centre.x), f32::from(centre.y));
    // The drive, an odd number of points wide so it sits in the middle.
    let body = style::snap(g, rect(centre.0 - 3.5, centre.1 - 2.5, 7.0, 5.0));
    round_frame(g, body, 1.0, transparent_black(), line);
    // (A pixel clear of the frame at 1×.)
    let led = (f32::from(body.right()) - 2.5, f32::from(body.center().y));
    disc(g, led, 0.8, if busy { c(p.success) } else { line });
    // The arrow: round from just past 12 o'clock, clockwise, to its head
    // short of 12 again.
    let arrow = if busy { c(p.success) } else { line };
    let pi = std::f32::consts::PI;
    // (Its tail starting later beside a dot, clear of it.)
    let tail = if trouble.is_some() { 0.3 } else { 0.12 };
    let (radius, start, sweep) = (6.6, tail * pi, (1.74 - tail) * pi);
    arc(g, centre, radius, 1.3, start, sweep, arrow);
    let a = start + sweep;
    let (radial, along) = ((a.sin(), -a.cos()), (a.cos(), a.sin()));
    let end = (centre.0 + radius * radial.0, centre.1 + radius * radial.1);
    let head = [
        (end.0 + along.0 * 2.6, end.1 + along.1 * 2.6),
        (end.0 + radial.0 * 2.3 - along.0 * 0.4, end.1 + radial.1 * 2.3 - along.1 * 0.4),
        (end.0 - radial.0 * 2.3 - along.0 * 0.4, end.1 - radial.1 * 2.3 - along.1 * 0.4),
    ];
    polygon(g, &head, arrow);
    if let Some(color) = trouble {
        // Ringed in the panel's colour, so it stands off the arrow.
        let at = (f32::from(r.right()) - 2.0, f32::from(r.top()) + 2.0);
        disc(g, at, 3.4, c(p.panel_background));
        disc(g, at, 2.5, color);
    }
}

/// A recording going: the kit's record light (`style::recording_light`).
pub fn draw_recording(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, paused: bool) {
    style::recording_light(g, r, p, paused);
}

/// A box's outline in hairlines on device pixels (its edges inside it).
fn outline(g: &mut Painter, b: Bounds<Pixels>, color: Hsla) {
    style::hline(g, b.left(), b.right(), b.top(), color);
    style::hline_above(g, b.left(), b.right(), b.bottom(), color);
    style::vline(g, b.left(), b.top(), b.bottom(), color);
    style::vline_left_of(g, b.right(), b.top(), b.bottom(), color);
}

/// The windowing mode: Standard, two windows one over the other, in
/// outline; Auto-Tiling, a screen in tiles (a half beside two quarters);
/// Focus, one window in a viewfinder's corners. The tiles are filled in the
/// status-bar blue (the mode isn't Standard).
/// `over`: the ink of the row it's on, when that row is chosen (its
/// selection's text): the mark drawn in it, as the row's words are, not
/// dark on the selection (the reviews' leftovers, 2026-11-20).
pub fn draw_mode(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, mode: olo_protocol::WindowingMode, over: Option<olo_kit::Hsla>) {
    use olo_protocol::WindowingMode as M;
    let on = mode != M::Standard;
    let line = over.unwrap_or(if on { ink(p) } else { dim(p) });
    let (l, t) = left_top(r);
    let (l, t) = (l + 1.0, t + 2.0);
    let at = |x0: f32, y0: f32, x1: f32, y1: f32| corners((l + x0, t + y0), (l + x1, t + y1));
    let tiles = match mode {
        M::Standard => {
            // The window behind, as far as the one in front lets it show.
            let (back, front) = (style::snap(g, at(0.0, 0.0, 9.0, 8.0)), style::snap(g, at(5.0, 4.0, 14.0, 12.0)));
            style::hline(g, back.left(), back.right(), back.top(), line);
            style::vline(g, back.left(), back.top(), back.bottom(), line);
            style::vline_left_of(g, back.right(), back.top(), front.top(), line);
            style::hline_above(g, back.left(), front.left(), back.bottom(), line);
            vec![front]
        }
        M::AutoTiling => vec![at(0.0, 0.0, 6.0, 12.0), at(7.0, 0.0, 14.0, 5.5), at(7.0, 6.5, 14.0, 12.0)],
        M::Focus => {
            let f = style::snap(g, at(0.0, 0.0, 14.0, 12.0));
            let (ax, ay) = (px(whole(g, 4.0)), px(whole(g, 3.0)));
            style::hline(g, f.left(), f.left() + ax, f.top(), line);
            style::vline(g, f.left(), f.top(), f.top() + ay, line);
            style::hline(g, f.right() - ax, f.right(), f.top(), line);
            style::vline_left_of(g, f.right(), f.top(), f.top() + ay, line);
            style::hline_above(g, f.left(), f.left() + ax, f.bottom(), line);
            style::vline(g, f.left(), f.bottom() - ay, f.bottom(), line);
            style::hline_above(g, f.right() - ax, f.right(), f.bottom(), line);
            style::vline_left_of(g, f.right(), f.bottom() - ay, f.bottom(), line);
            vec![at(3.0, 3.0, 11.0, 9.0)]
        }
    };
    for tile in tiles {
        let tile = style::snap(g, tile);
        if on && over.is_none() {
            style::fill_rect(g, tile, c(p.status_bar));
        }
        outline(g, tile, line);
    }
}

/// A coffee cup; full and steaming when `on` (caffeinated). Its lines are
/// hairlines, the cup's sides on device pixels.
pub fn draw_cup(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, on: bool) {
    let color = if on { ink(p) } else { dim(p) };
    let hair = f32::from(style::hairline(g));
    let (l, t) = left_top(r);
    let cup = style::snap(g, rect(l + 1.0, t + 6.0, 10.0, 9.0));
    // A bowl: square at the top, round at the bottom.
    let bowl = olo_kit::Corners { top_left: px(0.0), top_right: px(0.0), bottom_left: px(3.0), bottom_right: px(3.0) };
    if on {
        let coffee = Bounds::from_corners(point(cup.left(), cup.top() + px(whole(g, 2.0))), cup.bottom_right());
        g.paint_quad(quad(coffee, bowl, c(p.hue(Hue::Brown)), px(0.0), transparent_black(), BorderStyle::Solid));
    }
    g.paint_quad(quad(cup, bowl, transparent_black(), px(hair), color, BorderStyle::Solid));
    // The handle, from the middle of the cup's side.
    let c0 = (f32::from(cup.right()) - hair / 2.0, f32::from(cup.top()) + 4.0);
    let handle: Vec<(f32, f32)> = (0..=8)
        .map(|k| {
            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * k as f32 / 8.0;
            (c0.0 + a.cos() * 2.8, c0.1 + a.sin() * 2.3)
        })
        .collect();
    polyline(g, &handle, hair, false, color);
    if on {
        for dx in [3.5, 6.5] {
            let x = f32::from(cup.left()) + dx;
            let steam: Vec<(f32, f32)> = (0..=6)
                .map(|k| {
                    let t = k as f32 / 6.0;
                    (x + (t * std::f32::consts::TAU).sin() * 0.9, f32::from(cup.top()) - 1.5 - t * 4.5)
                })
                .collect();
            polyline(g, &steam, hair, false, color);
        }
    }
}

/// A key, its bow gold while requests are approved without asking. Its
/// lines are hairlines, the shaft and teeth on device pixels.
pub fn draw_key(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, on: bool) {
    let color = if on { ink(p) } else { dim(p) };
    let hair = f32::from(style::hairline(g));
    let y = whole(g, f32::from(r.center().y));
    let bow = (f32::from(r.left()) + 4.5, y + hair / 2.0);
    if on {
        disc(g, bow, 3.8, c(p.hue(Hue::Yellow)));
    }
    g.paint_sector(pt(bow.0, bow.1), px(3.8 - hair), px(3.8), 0.0, std::f32::consts::TAU, color);
    disc(g, bow, 1.1, color);
    // The shaft from the bow, its teeth hanging from the end.
    let end = whole(g, f32::from(r.right()) - 0.5);
    style::hline(g, px(whole(g, bow.0 + 3.8)), px(end), px(y), color);
    style::vline(g, px(end - hair), px(y), px(y + whole(g, 4.0)), color);
    style::vline(g, px(end - whole(g, 3.0)), px(y), px(y + whole(g, 3.0)), color);
}

/// A pair of AirPods: two buds, their heads round and their stems down
/// and in, amber when one is low and red when it's nearly empty.
pub fn draw_airpods(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, lowest: Option<u8>) {
    let color = match lowest {
        Some(l) if l <= 10 => c(p.failure),
        Some(l) if l <= 20 => c(p.warning),
        _ => ink(p),
    };
    let (l, t) = left_top(r);
    let stem = 2.0;
    // Heads 6 points across, 2 apart, on whole points (crisp at 1×); the
    // stems flush with their inner sides.
    for (head_x, stem_x) in [(l + 4.0, l + 5.0), (l + 12.0, l + 9.0)] {
        let s = style::snap(g, rect(stem_x, t + 4.0, stem, 11.0));
        round_rect(g, s, stem / 2.0, color);
        disc(g, (head_x, t + 4.0), 3.0, color);
    }
}

/// Whether the phone has something to show in the tray: connected, or
/// messages unread, or a one-time code still good.
pub fn phone_shown(p: &olo_protocol::phone::PhoneState) -> bool {
    p.paired() && (p.link.connected() || p.unread > 0 || p.code_at.is_some())
}

/// A phone: a tall rounded slab with its screen, dim while it's out of
/// reach, amber when its battery is low and red when it's nearly empty;
/// a dot at its top right while messages are unread.
pub fn draw_phone(g: &mut Painter, r: Bounds<Pixels>, p: &Palette, phone: &olo_protocol::phone::PhoneState) {
    let color = match phone.battery {
        _ if !phone.link.connected() => dim(p),
        Some(b) if b <= 10 => c(p.failure),
        Some(b) if b <= 20 => c(p.warning),
        _ => ink(p),
    };
    let (l, t) = left_top(r);
    // 8 points across and 14 tall in the middle of its 16-point cell, on
    // whole points, as tall as the gauge beside it and no taller (it was
    // 10 by 16, two points below its cell and to its right: Ben, "the
    // tray phone icon dimensions are too high"); its screen the tray's
    // own colour, a point in from the sides and two from the ends.
    let body = style::snap(g, rect(l + 4.0, t + 1.0, 8.0, 14.0));
    round_rect(g, body, 2.0, color);
    let screen = style::snap(g, rect(l + 5.0, t + 3.0, 6.0, 9.0));
    g.paint_quad(olo_kit::fill(screen, c(p.panel_background)));
    if phone.unread > 0 {
        // (Ringed in the tray's colour, so it reads against the slab.)
        disc(g, (l + 12.0, t + 3.0), 4.0, c(p.panel_background));
        disc(g, (l + 12.0, t + 3.0), 3.0, c(p.keyboard_navigation));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_language;
    use olo_protocol::ClockSettings;

    /// A path in the runtime folder itself is followed only where it's
    /// there already or what writes it runs (else the whole runtime
    /// folder is watched for it); one in a folder of Olo's own always.
    #[test]
    fn a_runtime_path_is_followed_only_with_its_writer() {
        let scratch = crate::test_dir::new("deskbar-follow-");
        let root = scratch.path();
        std::fs::create_dir(root.join("olo-state")).unwrap();
        let phone = root.join("olo-phone.json");
        assert!(!worth_following(&phone, root, false), "not there, nothing to write it");
        assert!(worth_following(&phone, root, true), "its writer runs");
        std::fs::write(&phone, b"{}").unwrap();
        assert!(worth_following(&phone, root, false), "there already");
        assert!(worth_following(&root.join("olo-state/sharing-wayland-1.json"), root, false), "a folder of Olo's own");
    }

    /// DiskBackup's state is followed while it shows here and not
    /// otherwise: added as it comes to show, taken away as it stops, the
    /// flag saying so each time (a write to it heard, or not).
    #[test]
    fn diskbackups_state_is_followed_only_while_it_shows() {
        use std::{io::Write as _, sync::mpsc};
        const MARKER_HANG_GUARD: Duration = Duration::from_secs(75);
        let scratch = crate::test_dir::new("deskbar-backup-");
        let root = scratch.path();
        let (settings, state) = (root.join("settings.json"), root.join("state.json"));
        let mut marker = std::fs::File::create(&settings).unwrap();
        marker.write_all(b"{}").unwrap();
        std::fs::write(&state, b"{}").unwrap();
        let (tx, heard) = mpsc::channel::<Vec<PathBuf>>();
        let watch = olo_kit::watch::watch([settings.clone()], move |paths| {
            let _ = tx.send(paths.to_vec());
        })
        .expect("a watch");
        // Both files share one inotify queue. The state write must come
        // before the settings write or in the same batch. Keep settings
        // open so a late close can't mark the next batch.
        let mut written_and_heard = || {
            std::fs::write(&state, b"{}").unwrap();
            marker.write_all(b" ").unwrap();
            let mut saw_state = false;
            loop {
                let paths = heard.recv_timeout(MARKER_HANG_GUARD).expect("the watch missed the settings write");
                saw_state |= paths.contains(&state);
                if paths.contains(&settings) {
                    return saw_state;
                }
            }
        };
        let following = Mutex::new(false);
        assert!(!written_and_heard(), "followed before it showed");
        follow_while(&watch, &following, || true, &state);
        assert!(*following.lock().unwrap());
        assert!(written_and_heard(), "not followed once it shows");
        follow_while(&watch, &following, || false, &state);
        assert!(!*following.lock().unwrap());
        assert!(!written_and_heard(), "still followed once it doesn't show");
    }

    /// What the supervisor writes every few seconds and the bar doesn't
    /// show leaves the status as it was (nothing is drawn again for
    /// it); what the bar shows changes it.
    #[test]
    fn only_what_the_bar_shows_of_the_supervisor_changes_the_status() {
        use olo_protocol::performance::{Finding, FindingKind, Lowered, SupervisorState};
        let finding = |confidence: f32, evidence: &str| Finding {
            pid: 42,
            name: "busy".into(),
            command: "busy --forever".into(),
            kind: FindingKind::Spin,
            confidence,
            urgent: false,
            summary: format!("At {evidence} of a processor"),
            evidence: vec![evidence.into()],
            since: 1_795_000_000,
        };
        let one = SupervisorState { running: true, pid: 7, findings: vec![finding(0.5, "92%")], memory_available: 41.0, memory_stall: 0.2, ..Default::default() };
        // Another look: surer of its finding, another program in front,
        // the memory's figures moved, a build's process lowered.
        let mut next = SupervisorState { findings: vec![finding(0.7, "97%")], favoured: Some((9, "olo-terminal".into())), memory_available: 40.2, memory_stall: 1.5, ..one.clone() };
        next.lowered.push(Lowered { pid: 77, name: "rustc".into(), why: "a build".into(), nice_before: 0, nice: 10, policy: "batch".into(), io: "idle".into(), unit: None });
        assert_ne!(one, next);
        assert_eq!(Supervisor::shown(true, &one), Supervisor::shown(true, &next));
        // What the bar shows: on or off, a finding more, one urgent.
        assert_ne!(Supervisor::shown(false, &one), Supervisor::shown(true, &one));
        let mut urgent = one.clone();
        urgent.findings[0].urgent = true;
        assert_ne!(Supervisor::shown(true, &urgent), Supervisor::shown(true, &one));
        let mut more = one.clone();
        more.findings.push(finding(0.5, "92%"));
        assert_ne!(Supervisor::shown(true, &more), Supervisor::shown(true, &one));
    }

    /// The Wi-Fi glyph's arcs: a third of the signal each, and one
    /// showing stays until the signal is clearly past a mark.
    #[test]
    fn a_wavering_signal_keeps_its_arcs() {
        assert_eq!([0, 33, 34, 66, 67, 100].map(|s| wifi_bars(s, None)), [1, 1, 2, 2, 3, 3]);
        // At the mark between two and three (67): wavering a few points
        // either way changes nothing; clearly past it does.
        for was in [2, 3] {
            for s in 64..=70 {
                assert_eq!(wifi_bars(s, Some(was)), was, "{s} from {was}");
            }
        }
        assert_eq!((wifi_bars(71, Some(2)), wifi_bars(62, Some(3))), (3, 2));
        // Far from where it was, it goes straight there.
        assert_eq!((wifi_bars(10, Some(3)), wifi_bars(95, Some(1))), (1, 3));
        // And every signal settles where a fresh look would put it, or
        // within the hold of it.
        for s in 0..=100u32 {
            for was in 1..=3 {
                let b = wifi_bars(s, Some(was));
                assert!(b == wifi_bars(s.saturating_sub(WIFI_HOLD), None) || b == wifi_bars((s + WIFI_HOLD).min(100), None) || b == wifi_bars(s, None), "{s} from {was}: {b}");
            }
        }
    }

    #[test]
    fn dates_one_road_deskbar_uses_the_desktop_language() {
        test_language::in_language("de", || {
            // Sunday, December 13, 2026 at 15:21:09 UTC.
            let at = 1_797_175_269;
            // SAFETY: all fields of tm accept zero.
            let mut tm: libc::tm = unsafe { std::mem::zeroed() };
            (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_wday, tm.tm_mon, tm.tm_mday) = (15, 21, 9, 0, 11, 13);
            tm.tm_year = 126;
            let clock = ClockSettings { twenty_four_hour: true, show_day: true, show_seconds: true };
            assert_eq!(day(&tm).named(true, false), "So. 13. Dez.");
            assert_eq!(format_clock(&tm, &clock), "So. 15:21:09");
            assert_eq!(long_date(at, true), "Sonntag, 13. Dezember 2026");
            assert_eq!(time_of_day(at as u64, &clock), "15:21");
        });
    }

    #[test]
    fn formats() {
        test_language::in_language("en", || {
            // SAFETY: an all-zero tm is a valid value.
            let mut tm: libc::tm = unsafe { std::mem::zeroed() };
            (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_wday, tm.tm_mon, tm.tm_mday) = (13, 5, 9, 1, 9, 26);
            tm.tm_year = 126;
            let mut c = ClockSettings::default();
            assert_eq!(format_clock(&tm, &c), "1:05 PM");
            assert_eq!(day(&tm).named(true, false), "Mon Oct 26");
            c.twenty_four_hour = true;
            c.show_seconds = true;
            assert_eq!(format_clock(&tm, &c), "13:05:09");
            c.show_day = true;
            tm.tm_hour = 0;
            assert_eq!(format_clock(&tm, &c), "Mon 00:05:09");
            c.twenty_four_hour = false;
            assert_eq!(format_clock(&tm, &c), "Mon 12:05:09 AM");
        });
    }
}
