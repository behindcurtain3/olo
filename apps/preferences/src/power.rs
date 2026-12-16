//! Three immediate power policies. Driver readback is collected on demand,
//! off the window thread, and follows the follower while its pane is open.
use crate::{
    Msg, PanelView,
    form::{Ui, divider_for},
    server::Server,
};
use olo_kit::{
    Cx, Element, FontWeight, IntoElement as _, ParentElement as _, SharedString, Styled as _, TextRun, WindowCx, div, metrics as m, px, relative, styled_text,
    widgets::{Button, CheckBox, MenuField, PaneSwitch, RadioButton, StringView, TabView},
};
use olo_protocol::{
    PowerStatus, Settings,
    power_mode::{Mode, Modes},
};
use olo_sync::Mutex;
use olo_system::{
    battery::{self, Battery, State as Charge},
    fans, gpu_tuning,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{SyncSender, sync_channel},
    },
    time::Duration,
};

const WIDTH: f32 = 532.0;
const PAGE: f32 = crate::windows::page_width(WIDTH);

pub const TABS: [&str; 3] = ["Power Mode", "Tuning", "Battery & Idle"];
// Saved windows and older builds use 1 for Battery & Idle.
const PAGE_IDS: [usize; 3] = [0, 2, 1];

pub fn show_tab(st: &mut State, name: &str) {
    st.tab = TABS.iter().position(|t| t.eq_ignore_ascii_case(name)).map_or(0, |i| PAGE_IDS[i]);
    if name.eq_ignore_ascii_case("Graphics") {
        st.set_details(true);
    }
}

#[derive(Default, Clone)]
struct Facts {
    battery: Option<Battery>,
    limit: Option<battery::ChargeLimit>,
    presence: Option<bool>,
    charge_writable: bool,
    hardware: Vec<(String, String)>,
    issue: Option<String>,
    /// What each mode is set to do, as the computer keeps it (root's
    /// file), and what there is here for a mode to set: the GPUs (their
    /// PCI address, maker, whether NVIDIA's), the drives (serial, model)
    /// and whether the fans can be set.
    plan: gpu_tuning::Plan,
    gpus: Vec<(String, String, bool)>,
    drives: Vec<(String, String)>,
    fans: bool,
    /// How NVIDIA's card's powering down while idle stands, as its
    /// driver says; none: no card its driver has.
    nvidia_idle: Option<gpu_tuning::NvidiaIdle>,
}

/// How a change to what the modes do is going (it is root's to keep:
/// asked for on a thread of its own, an administrator's password first).
#[derive(Debug, Clone, PartialEq, Default)]
enum Applying {
    #[default]
    No,
    Now,
    Done,
    Failed(String),
}

/// The top speeds a mode can hold the processors and a GPU to, in
/// percent of their fastest (Ben: "100% default but i can tune it down in
/// 10% increments to a min of 50%").
const TOPS: [u8; 6] = [100, 90, 80, 70, 60, 50];
/// A mode's column: how wide a preset's menu is, the "up to" between it
/// and its top speed, and the top speed's menu.
const PRESET: f32 = 130.0;
const UP_TO: f32 = 48.0;
const TOP: f32 = 80.0;
/// UPower's Capacity documentation suggests replacing the battery below
/// 75% of its original capacity. It provides no threshold to query.
const SERVICE_BELOW: u32 = 75;

pub fn presence_sensor() -> Option<bool> {
    olo_system::presence::sensor().map(|s| olo_system::presence::readable(&s))
}

pub fn demo() -> bool {
    cfg!(test) || std::env::var_os("OLO_POWER_DEMO").is_some()
}

impl Facts {
    /// What each mode is set to do as the computer keeps it, and what
    /// there is here for a mode to set (the GPUs, the drives, the fans).
    fn read_what_modes_set(&mut self) {
        self.plan = gpu_tuning::Tuning::load().plan;
        self.gpus = olo_system::gpus::list().into_iter().filter(|g| matches!(g.driver.as_str(), "xe" | "nvidia")).map(|g| (g.pci.clone(), g.maker().to_owned(), g.vendor == 0x10de)).collect();
        self.drives = olo_system::nvme_power::drives().into_iter().map(|d| (d.serial, d.model)).collect();
        let places = fans::Places::here();
        self.fans = places.available() && fans::look(&places).is_some_and(|f| f.installed);
        self.nvidia_idle = gpu_tuning::NvidiaIdle::read();
    }

    /// The demo's NVIDIA card, for pictures of its check box in each
    /// state (`OLO_POWER_DEMO_NVIDIA`): a driver that leaves it awake (as
    /// it comes); `restart`: told to sleep it, not started since; `on`:
    /// told and doing it; `cant`: told, and its driver says it can't;
    /// `off`: no longer told, not started since; `own`: a driver that
    /// sleeps it by itself (no check box).
    fn demo_nvidia(&mut self) {
        let state = std::env::var("OLO_POWER_DEMO_NVIDIA").unwrap_or_default();
        let (said, told, chosen) = match state.as_str() {
            "restart" => ("Disabled by default", false, true),
            "on" => ("Enabled (fine-grained)", true, true),
            "cant" => ("Not supported", true, true),
            "off" => ("Enabled (fine-grained)", true, false),
            "own" => ("Enabled (fine-grained)", false, false),
            _ => ("Disabled by default", false, false),
        };
        self.nvidia_idle = Some(gpu_tuning::NvidiaIdle { said: said.into(), told });
        self.plan.set_nvidia_sleeps(chosen);
    }

    fn read(details: bool) -> Self {
        if demo() {
            // The Power demo can show a partial change, lost readings or
            // batteries with different thresholds. State supplies the error.
            let limit = std::env::var("OLO_POWER_DEMO_LIMIT").unwrap_or_default();
            let different = limit == "different";
            let health = match std::env::var("OLO_POWER_DEMO_HEALTH").as_deref() {
                Ok("none") => None,
                Ok(v) => v.parse().ok(),
                Err(_) => Some(82),
            };
            let mut demo = Self {
                battery: (limit != "gone").then_some(Battery {
                    percent: 79,
                    state: Charge::NotCharging,
                    time_to_empty: None,
                    time_to_full: None,
                    cycle_count: None,
                    health,
                    charge_limit: None,
                    power_watts: None,
                }),
                limit: (!matches!(limit.as_str(), "unread" | "gone")).then_some(battery::ChargeLimit {
                    enabled: limit.is_empty() || different,
                    mixed: matches!(limit.as_str(), "mixed" | "partial"),
                    different,
                    start: (!different).then_some(75),
                    end: (!different).then_some(80),
                }),
                charge_writable: true,
                presence: Some(true),
                hardware: vec![
                    ("CPU".into(), format!("{}, {}", olo_kit::tr!("Turbo on"), olo_kit::tr!("{}–{}% performance range", 8, 100))),
                    ("Intel".into(), olo_kit::tr!("driving {}", olo_kit::tr!("the built-in display"))),
                    ("NVIDIA".into(), olo_kit::tr!("asleep").into()),
                    ("Cooling".into(), olo_kit::tr!("Fan level {}", 3)),
                ],
                gpus: vec![("0000:00:02.0".into(), "Intel".into(), false), ("0000:01:00.0".into(), "NVIDIA".into(), true)],
                drives: vec![("S7HDNJ0X123456".into(), "Samsung SSD 990 PRO 2TB".into())],
                fans: true,
                ..Self::default()
            };
            demo.demo_nvidia();
            return demo;
        }
        let mut f = Self { battery: battery::battery(), limit: battery::charge_limit(), charge_writable: olo_xdg::session::real(), presence: presence_sensor(), ..Default::default() };
        if let Some(followed) = gpu_tuning::Followed::load(Path::new("/")) {
            if followed.version < gpu_tuning::FOLLOWER_VERSION {
                f.issue = Some("Update the power service in Olo Doctor to use these policies.".into());
            } else if !followed.failed.is_empty() {
                f.issue = Some("The power service reported a problem applying this mode. Olo Doctor has the details.".into());
            }
        } else {
            f.issue = Some("Olo Doctor can set up the hardware power service.".into());
        }
        // What a mode can be set to do here, whether or not the hardware's
        // state is asked for (read only with that pane open, the mode's
        // box showed the processors alone, as the mode comes: Ben,
        // 2026-11-21, "why no intel or nvidia").
        f.read_what_modes_set();
        if !details {
            return f;
        }
        if let Some(c) = olo_system::cpu_tuning::caps() {
            let mut parts = vec![olo_kit::words::tr(if c.turbo { "Turbo on" } else { "Turbo off" }).to_owned()];
            match (c.floor, c.top) {
                (Some(lo), Some(hi)) if lo == hi => parts.push(olo_kit::tr!("minimum and maximum both {}%", hi)),
                (Some(lo), Some(hi)) => parts.push(olo_kit::tr!("{}–{}% performance range", lo, hi)),
                (_, Some(hi)) => parts.push(olo_kit::tr!("ceiling {}%", hi)),
                _ => {}
            }
            // The energy preference, as the kernel names it; where there is
            // none (an Apple silicon Mac's apple-cpufreq), the governor,
            // which then tells the modes apart.
            if !c.preference.is_empty() {
                parts.push(c.preference.replace('_', " "));
            } else if !c.governor.is_empty() {
                parts.push(c.governor.clone());
            }
            f.hardware.push(("CPU".into(), parts.join(", ")));
        }
        for gpu in olo_system::gpus::list() {
            let ports: Vec<_> = gpu
                .connectors
                .iter()
                .filter(|port| {
                    gpu.card
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .is_some_and(|card| std::fs::read_to_string(format!("/sys/class/drm/{}-{port}/enabled", card.to_string_lossy())).is_ok_and(|s| s.trim() == "enabled"))
                })
                .cloned()
                .collect();
            let status = if gpu_tuning::asleep(&gpu) {
                olo_kit::tr!("asleep").to_owned()
            } else if !ports.is_empty() {
                olo_kit::tr!(
                    "driving {}",
                    ports.iter().map(|p| if p.starts_with("eDP") || p.starts_with("LVDS") { olo_kit::words::tr("the built-in display").to_owned() } else { p.clone() }).collect::<Vec<_>>().join(", ")
                )
            } else if gpu_tuning::kept_awake_by_driver(&gpu) {
                // (Why it's awake with nothing on it: its driver's own
                // word, read from /proc, never asked of the card.)
                olo_kit::words::tr("awake: its driver doesn’t power it down when idle").to_owned()
            } else {
                olo_kit::tr!("awake").into()
            };
            // (A display controller, with no GPU of its own, by what it is:
            // an Apple silicon Mac's beside its GPU, both Apple's.)
            f.hardware.push((if gpu.scanout_only { "Display".into() } else { gpu.maker().into() }, status));
        }
        let cooling = fans::look(&fans::Places::here())
            .and_then(|f| {
                f.level().map(|(l, w)| {
                    let fault = fans::CurveFault::parse(w);
                    if l == fans::STUCK && !f.running {
                        olo_kit::tr!("{} · the fan service is stopped", warning(w))
                    } else if l == fans::STUCK {
                        warning(w)
                    } else if l == "curve" {
                        olo_kit::words::tr("Olo’s fan curve").to_owned()
                    } else if let (Some(fault), "auto") = (&fault, l) {
                        olo_kit::tr!("Firmware curve · {}", curve_fault(fault))
                    } else if l == "auto" {
                        olo_kit::words::tr("Firmware curve").to_owned()
                    } else if w.is_empty() {
                        olo_kit::tr!("Fan level {}", l)
                    } else {
                        olo_kit::tr!("Fan level {} · {}", l, w)
                    }
                })
            })
            .unwrap_or_else(|| olo_kit::words::tr("Firmware curve").to_owned());
        let pressure = std::fs::read_to_string(fans::Places::here().running().join("pressure")).unwrap_or_default();
        let cooling = match pressure.trim() {
            "background" => olo_kit::tr!("{} · easing background work", cooling),
            "hot" => olo_kit::tr!("{} · limiting sustained power", cooling),
            _ => cooling,
        };
        f.hardware.push(("Cooling".into(), cooling));
        f
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Saved {
    tab: usize,
    hardware: bool,
    // Older builds expect this field when restoring the Power window.
    idle_options: bool,
}

pub struct State {
    pub tab: usize,
    pub details: bool,
    facts: Arc<Mutex<Option<Facts>>>,
    refresh: SyncSender<()>,
    expanded: Arc<std::sync::atomic::AtomicBool>,
    watch: Option<olo_kit::watch::Watch>,
    observed: Option<(Option<Mode>, Option<u32>, bool)>,
    /// What the modes do as changed here and not yet applied (None: as
    /// the computer keeps it).
    edited: Option<gpu_tuning::Plan>,
    applying: Arc<Mutex<Applying>>,
    /// Why the charge limit last turned on or off here didn't change
    /// every battery (`limit_failure`), until the next change.
    limit_failed: Arc<Mutex<Option<String>>>,
    /// A change to the charge limit under way: its box waits for it.
    limit_busy: Arc<std::sync::atomic::AtomicBool>,
}

impl State {
    pub fn saved(&self) -> Saved {
        Saved { tab: self.tab, hardware: self.details, idle_options: false }
    }
    pub fn restore(&mut self, saved: Saved) {
        self.tab = saved.tab.min(2);
        self.set_details(saved.hardware);
    }
    pub fn new(_cx: &mut Cx<PanelView>) -> Self {
        let facts = Arc::new(Mutex::new(demo().then(|| Facts::read(false))));
        let (refresh, jobs) = sync_channel(1);
        let expanded = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // A refresh from the demo fixture would undo the last click.
        if !demo() {
            let (out, details, proxy) = (facts.clone(), expanded.clone(), olo_kit::proxy());
            std::thread::spawn(move || {
                while jobs.recv().is_ok() {
                    *out.lock().unwrap() = Some(Facts::read(details.load(std::sync::atomic::Ordering::Relaxed)));
                    proxy.send(Msg::Redraw);
                }
            });
            let _ = refresh.try_send(());
        }
        // (The demo's failed changes, `OLO_POWER_DEMO_LIMIT` in `Facts::read`,
        // as polkit's refusal words them.)
        let why = olo_kit::words::tr("Not authorized");
        let failed = match std::env::var("OLO_POWER_DEMO_LIMIT").ok().filter(|_| demo()).as_deref() {
            Some("refused") => Some(olo_kit::tr!("Not changed. {}", why)),
            Some("partial" | "unread" | "gone") => Some(olo_kit::tr!("Only some batteries may have changed. {}", why)),
            _ => None,
        };
        Self {
            tab: 0,
            details: false,
            facts,
            refresh,
            expanded,
            watch: None,
            observed: None,
            edited: None,
            applying: Arc::default(),
            limit_failed: Arc::new(Mutex::new(failed)),
            limit_busy: Arc::default(),
        }
    }
    pub fn set_details(&mut self, open: bool) {
        self.details = open;
        self.expanded.store(open, std::sync::atomic::Ordering::Relaxed);
        self.watch = if open && !demo() {
            let tx = self.refresh.clone();
            let p = fans::Places::here();
            olo_kit::watch::watch([PathBuf::from("/run/olo-gpu-follow.json"), p.status(), p.running().join("pressure"), p.pid(), p.marker()], move |_| {
                let _ = tx.try_send(());
            })
        } else {
            None
        };
        if open {
            let _ = self.refresh.try_send(());
        }
    }
}

pub fn minutes_text(m: u32) -> String {
    match m {
        0 => olo_kit::tr!("Never").into(),
        m if m % 60 == 0 => olo_kit::words::count((m / 60).into(), "1 hour", "{n} hours"),
        m => olo_kit::words::count(m.into(), "1 minute", "{n} minutes"),
    }
}

pub fn duration_text(d: Duration) -> String {
    let m = d.as_secs().div_ceil(60);
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => olo_kit::tr!("{} h {} min", h, m),
    }
}

/// "87% — 2 h 10 min remaining" and friends.
pub fn summary(b: &Battery) -> String {
    let detail = match b.state {
        Charge::Full => olo_kit::words::tr("fully charged").to_owned(),
        Charge::Charging => match b.time_to_full {
            Some(t) => olo_kit::tr!("charging, full in {}", duration_text(t)),
            // (Two batteries together have no estimate: battery.rs.)
            None => olo_kit::words::tr("charging").to_owned(),
        },
        Charge::Discharging => match b.time_to_empty {
            Some(t) => olo_kit::tr!("{} remaining", duration_text(t)),
            None => olo_kit::words::tr("on battery").to_owned(),
        },
        Charge::NotCharging => match b.charge_limit {
            Some(l) if l < 100 && b.percent + 2 >= l => olo_kit::tr!("plugged in, charge limit {}%", l),
            _ => olo_kit::words::tr("plugged in, not charging").to_owned(),
        },
        Charge::Unknown => String::new(),
    };
    if detail.is_empty() { format!("{}%", b.percent) } else { format!("{}% — {detail}", b.percent) }
}

/// What the charge limit's box says when a change to it didn't go
/// through: "Not changed" only where every battery was read back as it
/// was.
fn limit_failure(e: &battery::LimitError) -> String {
    // (The system's own words, UPower's refusal, not the error's name.)
    let words = |e: &olo_system::Error| match e {
        olo_system::Error::MethodError(_, Some(detail), _) => detail.clone(),
        e => e.to_string(),
    };
    match e {
        battery::LimitError::Unavailable => olo_kit::words::tr("The charge limit is no longer available.").to_owned(),
        battery::LimitError::Unchanged(e) => olo_kit::tr!("Not changed. {}", words(e)),
        battery::LimitError::Partial(Some(e)) => olo_kit::tr!("Only some batteries may have changed. {}", words(e)),
        battery::LimitError::Partial(None) => olo_kit::words::tr("Only some batteries may have changed.").to_owned(),
    }
}

/// A pop-up menu of `choices` (minutes; 0 is never) setting `value`.
pub fn minutes_menu(ui: &mut Ui, id: &str, label: &str, divider: f32, choices: &'static [u32], value: u32, set: impl Fn(&mut Settings, u32) + 'static) {
    let mut names: Vec<SharedString> = choices.iter().map(|&m| minutes_text(m).into()).collect();
    let i = match choices.iter().position(|&m| m == value) {
        Some(i) => i,
        None => {
            names.push(minutes_text(value).into());
            names.len() - 1
        }
    };
    let label = olo_kit::words::of_text(label);
    ui.menu(
        id,
        names,
        i,
        |f| f.label(label).divider(divider),
        move |s, i| {
            if let Some(&m) = choices.get(i) {
                set(s, m);
            }
        },
    );
}

pub fn ui(ui: &mut Ui, power: Option<&PowerStatus>, server: &Server, st: &mut State) {
    let facts = st.facts.lock().unwrap().clone();
    // (Applied, and read again: what was edited is what the computer
    // keeps now.)
    if *st.applying.lock().unwrap() == Applying::Done && facts.as_ref().is_some_and(|f| Some(&f.plan) == st.edited.as_ref()) {
        st.edited = None;
        *st.applying.lock().unwrap() = Applying::No;
    }
    if let Some(p) = power {
        let key = (p.policy.modes.as_ref().map(|m| m.active), p.policy.percent, p.policy.on_battery);
        if st.observed.replace(key) != Some(key) {
            let _ = st.refresh.try_send(());
        }
    }
    let items = ui.collect(|ui| match st.tab {
        1 => idle_ui(ui, facts.as_ref(), st),
        _ => modes_ui(ui, power, facts.as_ref(), server, st),
    });
    let pick = ui.on_view(|v, i: &usize, cx| {
        if let crate::panel::State::Power(st) = &mut v.state {
            st.tab = PAGE_IDS[*i];
        }
        cx.notify();
    });
    let selected = PAGE_IDS.iter().position(|id| *id == st.tab).unwrap_or(0);
    let tabs = TabView::new("power-tabs", TABS.into_iter().map(SharedString::from).collect::<Vec<_>>(), selected).grows().on_select(pick);
    crate::windows::tabbed(ui, tabs, items, WIDTH);
}

/// A change to what the modes do, from a control: what is shown,
/// changed by `set`, and kept as edited unless that is what the computer
/// keeps already.
fn plan_change(ui: &Ui, shown: &gpu_tuning::Plan, kept: &gpu_tuning::Plan, set: Box<dyn Fn(&mut gpu_tuning::Plan, usize)>) -> Box<dyn Fn(&usize, &mut WindowCx)> {
    let (shown, kept) = (shown.clone(), kept.clone());
    Box::new(ui.on_view(move |v, i: &usize, cx| {
        if let crate::panel::State::Power(st) = &mut v.state {
            let mut p = st.edited.clone().unwrap_or_else(|| shown.clone());
            set(&mut p, *i);
            st.edited = (p != kept).then_some(p);
            *st.applying.lock().unwrap() = Applying::No;
        }
        cx.notify();
    }))
}

/// Hardware changes stay in the plan until Apply. The plan can contain
/// edits for several modes and one NVIDIA choice for the whole computer.
fn mode_box(ui: &mut Ui, mode: Mode, on_battery: bool, facts: &Facts, st: &State) {
    use fans::Profile;
    use gpu_tuning::{Plan, Preset, When};
    use olo_system::{cpu_tuning::CpuPreset, nvme_power::NvmePreset};
    const PRESETS: [Preset; 3] = [Preset::Cooler, Preset::Balanced, Preset::Fastest];
    let kept = facts.plan.clone();
    let plan = st.edited.clone().unwrap_or_else(|| kept.clone());
    let applying = st.applying.lock().unwrap().clone();
    let enabled = applying != Applying::Now;
    // Keep each preset aligned with the fan and drive menus.
    let row = |ui: &mut Ui, label: SharedString, fields: Vec<olo_kit::Element>| {
        ui.add(
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(div().flex_1().min_w_0().pr(px(m::SPACING)).child(StringView::new(label).wrap(true)))
                .child(div().flex().flex_row().items_center().flex_shrink_0().children(fields)),
        );
    };
    let field = |ui: &Ui, id: String, names: Vec<SharedString>, at: usize, width: f32, set: Box<dyn Fn(&mut Plan, usize)>| {
        MenuField::new(id, names, at).width(width).enabled(enabled).on_change(plan_change(ui, &plan, &kept, set)).into_element()
    };
    // A preset and, beside it, how fast at the most: "Balanced up to 100%".
    let font = olo_kit::style::ui_font(olo_kit::FontWeight::NORMAL);
    let preset_width = CpuPreset::ALL
        .iter()
        .map(|p| p.name())
        .chain(PRESETS.iter().map(|p| p.name()))
        .chain(Profile::ALL.iter().map(|p| p.label()))
        .chain(NvmePreset::ALL.iter().map(|p| p.name()))
        .map(|name| f32::from(olo_kit::style::text_width(olo_kit::words::tr(name), olo_kit::style::PLAIN_SIZE, font.clone())))
        .fold(0.0f32, f32::max);
    let preset_width = PRESET.max((preset_width + m::TEXT_INSET + 30.0).ceil());
    let limit = olo_kit::words::tr("up to");
    let limit_text = olo_kit::style::text_width(limit, olo_kit::style::PLAIN_SIZE, font);
    let limit_width = UP_TO.max(f32::from(limit_text).ceil() + 2.0 * m::SPACING);
    let up_to = || div().w(px(limit_width)).flex_shrink_0().flex().justify_center().child(StringView::new(limit)).into_element();
    let tops = || TOPS.iter().map(|t| SharedString::from(format!("{t}%"))).collect::<Vec<_>>();
    let top_at = |pct: u8| TOPS.iter().position(|t| *t <= pct).unwrap_or(0);
    let items = ui.collect(|ui| {
        let cpu = plan.mode_cpu(mode);
        let fields = vec![
            field(
                ui,
                "power-mode-cpu".into(),
                CpuPreset::ALL.iter().map(|p| olo_kit::words::tr(p.name()).into()).collect(),
                CpuPreset::ALL.iter().position(|p| *p == cpu).unwrap_or(0),
                preset_width,
                Box::new(move |p, i| p.set_mode(mode, "cpu", (CpuPreset::ALL[i] != gpu_tuning::cpu_for_mode(mode)).then(|| CpuPreset::ALL[i].id().into()))),
            ),
            up_to(),
            field(ui, "power-mode-cpu-top".into(), tops(), top_at(plan.mode_cpu_top(mode)), TOP, Box::new(move |p, i| p.set_mode(mode, "cpu-top", (TOPS[i] != 100).then(|| TOPS[i].to_string())))),
        ];
        row(ui, olo_kit::words::tr("Processors:").into(), fields);
        for (pci, maker, nvidia) in &facts.gpus {
            let (now, nvidia) = (plan.mode_gpu(mode, pci, *nvidia, on_battery), *nvidia);
            let (key, top_key) = (pci.clone(), format!("{pci}:top"));
            let fields = vec![
                field(
                    ui,
                    format!("power-mode-gpu-{pci}"),
                    PRESETS.iter().map(|p| olo_kit::words::tr(p.name()).into()).collect(),
                    PRESETS.iter().position(|p| *p == now).unwrap_or(1),
                    preset_width,
                    Box::new(move |p, i| p.set_mode(mode, &key, (PRESETS[i] != Plan::gpu_as_it_comes(mode, nvidia, on_battery)).then(|| PRESETS[i].id().into()))),
                ),
                up_to(),
                field(
                    ui,
                    format!("power-mode-gpu-top-{pci}"),
                    tops(),
                    top_at(plan.mode_gpu_top(mode, pci)),
                    TOP,
                    Box::new(move |p, i| p.set_mode(mode, &top_key, (TOPS[i] != 100).then(|| TOPS[i].to_string()))),
                ),
            ];
            row(ui, olo_kit::tr!("{} graphics:", maker).into(), fields);
        }
        if facts.fans || !facts.drives.is_empty() {
            ui.space(2.0);
        }
        if facts.fans {
            let now = plan.mode_fans(mode);
            let fields = vec![field(
                ui,
                "power-mode-fans".into(),
                Profile::ALL.iter().map(|p| olo_kit::words::tr(p.label()).into()).collect(),
                Profile::ALL.iter().position(|p| *p == now).unwrap_or(0),
                preset_width + limit_width + TOP,
                Box::new(move |p, i| p.set_mode(mode, "fans", (Profile::ALL[i] != gpu_tuning::fans_for_mode(mode)).then(|| Profile::ALL[i].word().into()))),
            )];
            row(ui, olo_kit::words::tr("Fans:").into(), fields);
        }
        for (n, (serial, _model)) in facts.drives.iter().enumerate() {
            let now = plan.nvme(When::Mode(mode), serial).unwrap_or_default();
            let key = serial.clone();
            let fields = vec![field(
                ui,
                format!("power-mode-drive-{serial}"),
                NvmePreset::ALL.iter().map(|p| olo_kit::words::tr(p.name()).into()).collect(),
                NvmePreset::ALL.iter().position(|p| *p == now).unwrap_or(0),
                preset_width + limit_width + TOP,
                Box::new(move |p, i| p.set_nvme(When::Mode(mode), &key, Some(NvmePreset::ALL[i]))),
            )];
            // (Its model is long, and set the whole column's width: the
            // drives by number where there is more than one.)
            row(ui, if facts.drives.len() == 1 { olo_kit::words::tr("Drive:").into() } else { olo_kit::tr!("Drive {}:", n + 1).into() }, fields);
        }
        if !facts.gpus.is_empty() {
            let ready = plan.mode_gpu_ready(mode);
            let on = plan_change(ui, &plan, &kept, Box::new(move |p, _| p.set_mode(mode, "gpu-ready", (!ready != (mode == Mode::Performance)).then(|| if ready { "off" } else { "on" }.into()))));
            ui.add_mark(CheckBox::new(olo_kit::words::of_text("Keep graphics ready between tasks"), ready).id("power-mode-gpu-ready").enabled(enabled).on_toggle(move |_, cx| on(&0, cx)));
        }
        // NVIDIA's driver told to power its card down while nothing uses
        // it (Ben, 2026-12-01). The driver's own option, so the computer's
        // in every mode and from the next start: its note says so, and
        // then what the driver made of it. Not offered where the driver
        // does it by itself, as it comes.
        if let Some(idle) = facts.nvidia_idle.as_ref().filter(|idle| !idle.sleeps() || idle.told || kept.nvidia_sleeps() || plan.nvidia_sleeps()) {
            let (wants, keeps) = (plan.nvidia_sleeps(), kept.nvidia_sleeps());
            let on = plan_change(ui, &plan, &kept, Box::new(move |p, _| p.set_nvidia_sleeps(!wants)));
            ui.add_mark(CheckBox::new(olo_kit::words::of_text("Power down NVIDIA graphics when idle"), wants).id("power-nvidia-idle").enabled(enabled).on_toggle(move |_, cx| on(&0, cx)));
            match (wants == keeps, keeps, idle.told) {
                // (Changed here, not applied yet; or as it comes.)
                (false, ..) | (true, false, false) => ui.note(olo_kit::words::tr("In every mode, from the next restart.")),
                (true, true, false) => ui.note(olo_kit::words::tr("In every mode. Restart the computer to turn it on.")),
                (true, false, true) => ui.note(olo_kit::words::tr("In every mode. Restart the computer to turn it off.")),
                (true, true, true) if idle.sleeps() => ui.note(olo_kit::words::tr("In every mode.")),
                // (Told, and it doesn't: the driver's own word for why.)
                (true, true, true) => ui.problem_note(olo_kit::tr!("NVIDIA’s driver says it can’t on this computer ({}).", idle.said)),
            }
        }
        ui.add(olo_kit::widgets::separator());
        // How it stands, and the way back.
        let customized = plan.customized(mode) || ui.s.power.modes.contains_key(mode.id());
        let waiting = st.edited.is_some();
        let says: SharedString = match &applying {
            Applying::Now => olo_kit::words::tr("Applying…").into(),
            Applying::Failed(why) => why.clone().into(),
            _ if waiting => olo_kit::words::tr("Not applied yet.").into(),
            _ if customized => olo_kit::words::tr("Customized.").into(),
            _ => olo_kit::words::tr("Defaults for this mode.").into(),
        };
        let defaults = {
            let (shown, kept) = (plan.clone(), kept.clone());
            ui.on_view(move |v, _: &(), cx| {
                if let crate::panel::State::Power(st) = &mut v.state {
                    let mut p = st.edited.clone().unwrap_or_else(|| shown.clone());
                    p.revert(mode);
                    st.edited = (p != kept).then_some(p);
                    *st.applying.lock().unwrap() = Applying::No;
                }
                crate::prefs().edit_as("", olo_kit::words::tr("Restore Defaults"), |s| {
                    s.power.modes.remove(mode.id());
                });
                cx.notify();
            })
        };
        let apply = {
            let (state, refresh, proxy, edited) = (st.applying.clone(), st.refresh.clone(), olo_kit::proxy(), st.edited.clone());
            move |_: &olo_kit::ClickEvent, _: &mut WindowCx| {
                let Some(plan) = edited.clone() else { return };
                *state.lock().unwrap() = Applying::Now;
                let (state, refresh, proxy) = (state.clone(), refresh.clone(), proxy.clone());
                // (Root's to keep: asked for off the window's thread; the
                // administrator's password is polkit's to ask.)
                std::thread::spawn(move || {
                    let mut tuning = gpu_tuning::Tuning::load();
                    tuning.plan = plan;
                    *state.lock().unwrap() = match crate::backup::restore_tuning(&tuning) {
                        Ok(_) => Applying::Done,
                        Err(why) => Applying::Failed(why),
                    };
                    let _ = refresh.try_send(());
                    proxy.send(Msg::Redraw);
                });
            }
        };
        let discard = ui.on_click_view(|v, cx| {
            if let crate::panel::State::Power(st) = &mut v.state {
                st.edited = None;
                *st.applying.lock().unwrap() = Applying::No;
            }
            cx.notify();
        });
        ui.add(StringView::new(says).dim(true).wrap(true));
        ui.add(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::SPACING))
                .child(Button::new("Restore Mode Defaults").enabled(enabled && (customized || waiting)).on_click(move |_, cx| defaults(&(), cx)))
                .child(div().flex_1())
                .child(Button::new("Revert").enabled(enabled && waiting).on_click(discard))
                .child(Button::new("Apply…").enabled(enabled && waiting).on_click(apply)),
        );
    });
    crate::windows::section(ui, mode.label(), items);
}

fn modes_ui(ui: &mut Ui, power: Option<&PowerStatus>, facts: Option<&Facts>, server: &Server, st: &State) {
    let example = Modes { active: Mode::Balanced, available: Mode::ALL.to_vec(), degraded: None, drivers: vec![] };
    let modes = power.and_then(|p| p.policy.modes.as_ref()).or_else(|| demo().then_some(&example));
    if st.tab == 2 {
        match (modes, facts) {
            (Some(modes), Some(facts)) => mode_box(ui, modes.active, power.is_some_and(|p| p.policy.on_battery), facts, st),
            (None, _) if power.is_some() => ui.label("The system power profiles service is unavailable."),
            _ => ui.label("Reading power modes…"),
        }
    } else {
        mode_choices(ui, power, facts, modes, server, st);
    }
}

fn mode_choices(ui: &mut Ui, power: Option<&PowerStatus>, facts: Option<&Facts>, modes: Option<&Modes>, server: &Server, st: &State) {
    let choices = ui.collect(|ui| {
        for mode in Mode::ALL {
            let enabled = modes.is_some_and(|m| m.available.contains(&mode));
            let server = server.clone();
            let description = if !enabled && modes.is_some() { "Unavailable with this computer's power driver." } else { mode.about() };
            ui.add(
                // (A mode the person changed says so, whichever is in use.)
                RadioButton::new(
                    if facts.is_some_and(|f| st.edited.as_ref().unwrap_or(&f.plan).customized(mode)) || ui.s.power.modes.contains_key(mode.id()) {
                        SharedString::from(olo_kit::tr!("{} — Customized", olo_kit::words::tr(mode.label())))
                    } else {
                        olo_kit::words::of_text(mode.label())
                    },
                    modes.is_some_and(|m| m.active == mode),
                )
                .id(format!("power-{}", mode.id()))
                .enabled(enabled)
                .on_select(move |_, _| server.set_mode(mode))
                .description(description),
            );
        }
        if modes.is_none() {
            ui.label(if power.is_some() { "The system power profiles service is unavailable." } else { "Reading power modes…" });
        }
        if let Some(note) = modes.and_then(Modes::degraded_text) {
            ui.label(note);
        }
        if let Some(error) = power.and_then(|p| p.policy.error.as_deref()) {
            ui.add(StringView::new(error.to_owned()).wrap(true));
        }
    });
    crate::windows::section(ui, "Power Mode", choices);
    if facts.is_some_and(|f| f.battery.is_some()) || power.is_some_and(|p| p.policy.percent.is_some()) {
        ui.choose(
            "automatic-saver",
            &[(0, "Off"), (10, "At 10%"), (15, "At 15%"), (20, "At 20%")],
            &ui.s.power.saver_percent,
            |f| f.label("Switch to Battery Saver:").width(PAGE),
            |s, v| s.power.saver_percent = v,
        );
        if let Some(p) = power
            && let Some(mode) = p.policy.resume_on_ac
        {
            ui.label(olo_kit::tr!("Battery Saver at {}% · {} resumes on AC", p.policy.percent.unwrap_or_default(), olo_kit::words::tr(mode.label())));
        }
    }
    if let Some(issue) = facts.and_then(|f| f.issue.as_ref()) {
        ui.add(StringView::new(olo_kit::words::of_text(issue)).wrap(true));
        ui.button("Open Olo Doctor", |_, _| {
            std::thread::spawn(|| {
                let _ = olo_xdg::open::spawn(&["olo-doctor".into()]);
            });
        });
    }
    if let Some(mode) = modes.map(|m| m.active) {
        let power = ui.s.power.clone();
        let at_once = ui.collect(|ui| {
            ui.check("Limit the built-in display to 60 Hz", power.limits_refresh(mode), move |s, v| s.power.choose(mode, |c| c.limit_refresh = Some(v)));
            ui.check("Dim the built-in display when idle", power.dims_at_rest(mode), move |s, v| s.power.choose(mode, |c| c.dim_at_rest = Some(v)));
            ui.check_wrapped("Favour the front app as you type and click", power.boosts_after_input(mode), move |s, v| s.power.choose(mode, |c| c.boost_after_input = Some(v)));
        });
        crate::windows::section(ui, "Apply immediately", at_once);
    }
    let toggle = ui.on_view(|v, open: &bool, cx| {
        if let crate::panel::State::Power(st) = &mut v.state {
            st.set_details(*open);
        }
        cx.notify();
    });
    ui.add(PaneSwitch::new("Current hardware state", st.details).id("power-hardware").on_toggle(toggle));
    if st.details {
        let rows = ui.collect(|ui| match facts {
            Some(f) if !f.hardware.is_empty() => {
                for (name, value) in &f.hardware {
                    ui.add(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(m::SPACING))
                            .child(div().w(px(76.0)).flex_shrink_0().child(StringView::new(olo_kit::words::of_text(name)).dim(true).wrap(true)))
                            .child(div().flex_1().min_w_0().child(StringView::new(value.clone()).wrap(true))),
                    );
                }

                let tx = st.refresh.clone();
                ui.button("Refresh", move |_, _| {
                    let _ = tx.try_send(());
                });
            }
            _ => ui.label("Reading hardware…"),
        });
        ui.add(div().pl(px(m::MARK_SIZE + m::MARK_GAP)).flex().flex_col().gap(px(m::TIGHT)).children(rows));
    }
}

fn idle_ui(ui: &mut Ui, facts: Option<&Facts>, st: &State) {
    let battery_items = ui.collect(|ui| match facts {
        None => ui.label("Reading battery…"),
        Some(f) => {
            let failure = st.limit_failed.lock().unwrap().clone();
            let limit = f.limit.as_ref().filter(|_| f.battery.is_some());
            if let Some(b) = &f.battery {
                if b.state == Charge::NotCharging && limit.is_some_and(|l| l.enabled && l.end.is_some_and(|end| b.percent + 2 >= end)) {
                    ui.label(format!("{}% · {}", b.percent, olo_kit::words::tr("Plugged in")));
                } else {
                    ui.label(summary(b));
                }
                if let Some(health) = b.health.filter(|&percent| percent > 0) {
                    let worn = health < SERVICE_BELOW;
                    let label_w = (divider_for(&["Battery health", "Capacity"]) - m::LABEL_GAP).max(76.0);
                    let fact = |label: &'static str, value: Element| {
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(m::SPACING))
                            .child(div().w(px(label_w)).flex_shrink_0().child(StringView::new(label).dim(true).wrap(true)))
                            .child(div().flex_1().min_w_0().child(value))
                    };
                    let palette = olo_kit::theme::palette();
                    let condition: Element = if worn {
                        StringView::new("Service recommended").color(olo_kit::style::c(palette.warning)).bold(true).wrap(true).into_element()
                    } else {
                        StringView::new("Normal").wrap(true).into_element()
                    };
                    let capacity = olo_kit::tr!("{}% of original capacity", health);
                    let percent = capacity.find('%').map_or(capacity.len(), |i| i + 1);
                    let split = capacity[percent..].char_indices().find(|(_, c)| !c.is_whitespace()).map_or(capacity.len(), |(i, _)| percent + i);
                    let font = olo_kit::style::ui_font(FontWeight::NORMAL);
                    let runs = vec![
                        TextRun { len: split, font: font.clone(), color: olo_kit::style::c(palette.panel_text), background_color: None, underline: None, strikethrough: None, size: None },
                        TextRun { len: capacity.len() - split, font, color: olo_kit::style::secondary_text(&palette), background_color: None, underline: None, strikethrough: None, size: None },
                    ];
                    let capacity = div().w_full().line_height(relative(olo_kit::style::LINE_HEIGHT)).text_size(px(olo_kit::style::PLAIN_SIZE)).child(styled_text(capacity, runs));
                    let mut facts = div().flex().flex_col().gap(px(m::TIGHT)).child(fact("Battery health", condition)).child(fact("Capacity", capacity.into_element()));
                    if worn {
                        facts = facts.child(StringView::new("The battery lasts less time than when new.").dim(true).wrap(true));
                    }
                    ui.add(facts);
                }
            } else if failure.is_none() {
                ui.label("This computer has no battery.");
            }
            if let Some(l) = limit {
                let (tx, facts, failed, busy) = (st.refresh.clone(), st.facts.clone(), st.limit_failed.clone(), st.limit_busy.clone());
                let label = l.end.map_or_else(|| olo_kit::words::tr("Limit charging").to_owned(), |end| olo_kit::tr!("Limit charging to {}%", end));
                let resume = if l.mixed {
                    Some(olo_kit::words::tr("Only some of the batteries are limited. Turn on to limit them all.").to_owned())
                } else if !l.enabled {
                    Some(olo_kit::words::tr("Turn on for a laptop usually plugged in.").to_owned())
                } else if l.different {
                    Some(olo_kit::words::tr("Each battery uses its own charge settings.").to_owned())
                } else {
                    l.start.map(|start| olo_kit::tr!("Charging resumes below {}%.", start))
                };
                let check = CheckBox::new(label, l.enabled)
                    .mixed(l.mixed)
                    .id("charge-limit")
                    // (One change at a time: the box waits for the one
                    // under way.)
                    .enabled(f.charge_writable && !st.limit_busy.load(std::sync::atomic::Ordering::SeqCst))
                    .on_toggle(move |on, cx: &mut WindowCx| {
                        if demo() {
                            if let Some(l) = facts.lock().unwrap().as_mut().and_then(|f| f.limit.as_mut()) {
                                l.enabled = *on;
                                l.mixed = false;
                                *failed.lock().unwrap() = None;
                            }
                            cx.invalidate_owner();
                            return;
                        }
                        if busy.swap(true, std::sync::atomic::Ordering::SeqCst) {
                            return;
                        }
                        let (on, tx, failed, busy) = (*on, tx.clone(), failed.clone(), busy.clone());
                        std::thread::spawn(move || {
                            let result = battery::set_charge_limit(on);
                            if let Err(e) = &result {
                                tracing::warn!(?e, "charge limit");
                            }
                            *failed.lock().unwrap() = result.err().map(|e| limit_failure(&e));
                            busy.store(false, std::sync::atomic::Ordering::SeqCst);
                            // (Read again: what each battery has now.)
                            let _ = tx.try_send(());
                        });
                        olo_kit::proxy().send(Msg::Redraw);
                    });
                if let Some(text) = resume {
                    ui.add(check.description(text));
                } else {
                    ui.add(check);
                }
            }
            // (Said where the box is gone too, its batteries not read back;
            // under the box's words where it shows.)
            if let Some(why) = failure {
                let indent = if limit.is_some() { m::MARK_SIZE + m::MARK_GAP } else { 0.0 };
                ui.add(div().pl(px(indent)).child(StringView::new(why).wrap(true).color(olo_kit::style::c(olo_kit::theme::palette().failure))));
            }
        }
    });
    crate::windows::section(ui, "Battery", battery_items);
    let battery = facts.is_some_and(|f| f.battery.is_some());
    let idle = ui.collect(|ui| {
        let values = ui.s.power.clone();
        let label_w = divider_for(&["Turn off displays", "Sleep"]);
        let timer_width = if battery { (PAGE - label_w - 2.0 * m::SPACING) / 2.0 } else { PAGE - label_w - m::SPACING };
        let mut head = div().flex().flex_row().gap(px(m::SPACING)).child(div().w(px(label_w)));
        for (dc, label) in [(true, "On battery"), (false, "Plugged in")] {
            if !dc || battery {
                head = head.child(div().flex_1().child(StringView::new(label).dim(true)));
            }
        }
        let mut rows = div().flex().flex_col().gap(px(m::STACK));
        for (sleep, label) in [(false, "Turn off displays"), (true, "Sleep")] {
            let mut row = div().flex().flex_row().items_center().gap(px(m::SPACING)).child(div().w(px(label_w)).child(StringView::new(label)));
            for (dc, source) in [(true, "on battery"), (false, "plugged in")] {
                if dc && !battery {
                    continue;
                }
                let (off, suspend) = values.idle_minutes(dc);
                let current = if sleep { suspend } else { off };
                let mut choices = vec![5, 15, 30, 60, 0];
                if !choices.contains(&current) {
                    choices.insert(0, current);
                }
                let index = choices.iter().position(|&t| t == current).unwrap_or(0);
                let name = format!("{label} {source}");
                let items = ui.collect(|ui| {
                    ui.menu(
                        &format!("idle-{sleep}-{dc}"),
                        choices.iter().map(|m| minutes_text(*m).into()).collect(),
                        index,
                        |f| f.name(name).width(timer_width),
                        move |s, i| {
                            if let Some(&m) = choices.get(i) {
                                s.power.set_idle_minutes(dc, sleep, m);
                            }
                        },
                    )
                });
                row = row.child(div().flex_1().min_w_0().children(items));
            }
            rows = rows.child(row);
        }
        ui.add(div().flex().flex_col().child(head).child(rows));
        let open = ui.collect(crate::security::open_lock_settings);
        ui.add(div().flex().flex_row().items_center().gap(px(m::SPACING)).child(div().flex_1().child(StringView::new("Choose when to require a password.").dim(true).wrap(true))).children(open));
    });
    crate::windows::section(ui, "When Idle", idle);
    presence_box(ui, facts.and_then(|f| f.presence));
}

/// Seconds after the person walks away before the screen locks.
const AWAY: &[u32] = &[0, 10, 30, 60, 120, 300];

fn away_text(seconds: u32) -> String {
    // (In the language chosen, its forms for the number.)
    match seconds {
        0 => olo_kit::words::tr("Never").to_owned(),
        s if s < 60 => olo_kit::words::count(u64::from(s), "After 1 second", "After {n} seconds"),
        60 => olo_kit::words::tr("After a minute").to_owned(),
        s => olo_kit::words::count(u64::from(s / 60), "After 1 minute", "After {n} minutes"),
    }
}

pub fn away_menu(ui: &mut Ui) {
    let p = &ui.s.power;
    const LOCK: &str = "Lock when you walk away:";
    let divider = divider_for(&[LOCK]);
    let mut choices: Vec<u32> = AWAY.to_vec();
    if !choices.contains(&p.lock_when_away_seconds) {
        choices.push(p.lock_when_away_seconds);
    }
    let names: Vec<SharedString> = choices.iter().map(|&s| away_text(s).into()).collect();
    let selected = choices.iter().position(|&s| s == p.lock_when_away_seconds).unwrap_or(0);
    ui.menu("lock-away", names, selected, |f| f.label(SharedString::from(LOCK)).divider(divider), move |s, i| s.power.lock_when_away_seconds = choices.get(i).copied().unwrap_or(0));
}

fn presence_box(ui: &mut Ui, sensor: Option<bool>) {
    let Some(readable) = sensor else { return };
    let p = ui.s.power.clone();
    let presence = ui.collect(|ui| {
        ui.check("Wake the display when you come back", p.wake_on_return, |s, v| s.power.wake_on_return = v);
        ui.check("Dim the display while you look away", p.dim_when_looking_away, |s, v| s.power.dim_when_looking_away = v);
        ui.note(if readable { "This computer's sensor sees when someone is in front of it." } else { "Olo can't read the sensor yet: Olo Doctor installs what it needs." });
    });
    crate::windows::section(ui, "Presence", presence);
}

/// A failed reset may outlive the service and even the driver.
fn warning(why: &str) -> String {
    use olo_system::fans::CurveFault;
    match CurveFault::parse(why) {
        Some(CurveFault::Others) => olo_kit::words::tr("Another program set the fans’ curves").to_owned(),
        fault => curve_fault(&fault.unwrap_or(CurveFault::Unknown)),
    }
}

fn curve_fault(fault: &olo_system::fans::CurveFault) -> String {
    use olo_system::fans::CurveFault;
    let list = |fans: &[u8]| fans.iter().map(u8::to_string).collect::<Vec<_>>().join(", ");
    match fault {
        CurveFault::Others => olo_kit::words::tr("another program set the fans’ curves").to_owned(),
        CurveFault::Kernel => olo_kit::words::tr("this kernel can’t give the fans back to the firmware").to_owned(),
        CurveFault::Failed(f) if f.len() == 1 => olo_kit::tr!("fan {} refused Olo’s curve", list(f)),
        CurveFault::Failed(f) => olo_kit::tr!("fans {} refused Olo’s curve", list(f)),
        CurveFault::NotBack(f) => olo_kit::tr!("Fan reset pending ({})", list(f)),
        CurveFault::Deferred(f) => olo_kit::tr!("Fan reset paused to protect other curves ({})", list(f)),
        CurveFault::Record => olo_kit::words::tr("Olo can’t verify the fan record").to_owned(),
        CurveFault::Unknown => olo_kit::words::tr("Fan control unknown").to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "live: rendering, headless windows"]
    fn ui_lint_power_restores_the_old_idle_tab_and_the_new_tuning_tab() {
        let mut lint = olo_kit::lint::Lint::new();
        let panel = crate::Panel::Power;
        let (w, h) = panel.design();
        let options = olo_kit::WindowOptions::new(panel.window_title(), w, h).fits_content();
        for (tab, control) in [(1, "Screen Lock…"), (2, "Restore Mode Defaults")] {
            crate::set_for_tests(crate::lint::fresh_prefs());
            let nodes = lint.tree_after(
                &options,
                move |cx| PanelView::new(panel, Settings::default(), cx),
                move |view, cx| {
                    let crate::panel::State::Power(st) = &mut view.state else { unreachable!() };
                    let saved = serde_json::json!({"tab":tab,"hardware":false,"idle_options":false});
                    st.restore(serde_json::from_value(saved).unwrap());
                    cx.notify();
                },
            );
            assert!(nodes.iter().any(|n| n.name.as_deref() == Some(olo_kit::words::tr(control))), "saved Power tab {tab} lost {control}");
        }
    }

    /// On this computer: what a mode can be set to do is read without the
    /// hardware pane open (`cargo test -p olo-preferences
    /// reads_what_modes_set -- --ignored --nocapture`).
    #[test]
    #[ignore = "reads this computer's own hardware"]
    fn reads_what_modes_set_here() {
        let mut f = Facts::default();
        f.read_what_modes_set();
        println!("graphics: {:?}; drives: {}; fans: {}; chosen for modes: {:?}", f.gpus.iter().map(|g| &g.1).collect::<Vec<_>>(), f.drives.len(), f.fans, f.plan.chosen.keys().collect::<Vec<_>>());
        assert!(!f.gpus.is_empty());
    }

    #[test]
    #[ignore = "live: rendering, headless windows"]
    fn charge_limit_failure_survives_missing_battery_readings() {
        let mut lint = olo_kit::lint::Lint::new();
        crate::set_for_tests(crate::lint::fresh_prefs());
        let panel = crate::Panel::Power;
        let (w, h) = panel.design();
        let options = olo_kit::WindowOptions::new(panel.window_title(), w, h).fits_content();
        let nodes = lint.tree_after(
            &options,
            move |cx| PanelView::new(panel, Settings::default(), cx),
            |view, cx| {
                let crate::panel::State::Power(st) = &mut view.state else { unreachable!() };
                st.tab = 1;
                st.facts = Arc::new(Mutex::new(Some(Facts::default())));
                *st.limit_failed.lock().unwrap() = Some("Battery refused".into());
                cx.notify();
            },
        );
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("Battery refused")), "lost the charge limit error");
    }

    #[test]
    #[ignore = "live: rendering, headless windows"]
    fn charge_limit_without_a_start_threshold_does_not_imply_two_batteries() {
        let mut lint = olo_kit::lint::Lint::new();
        crate::set_for_tests(crate::lint::fresh_prefs());
        let panel = crate::Panel::Power;
        let (w, h) = panel.design();
        let options = olo_kit::WindowOptions::new(panel.window_title(), w, h).fits_content();
        let nodes = lint.tree_after(
            &options,
            move |cx| PanelView::new(panel, Settings::default(), cx),
            |view, cx| {
                let crate::panel::State::Power(st) = &mut view.state else { unreachable!() };
                st.tab = 1;
                let mut facts = Facts::read(false);
                facts.limit.as_mut().unwrap().start = None;
                st.facts = Arc::new(Mutex::new(Some(facts)));
                cx.notify();
            },
        );
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some(&olo_kit::tr!("Limit charging to {}%", 80)) && n.checked == Some(true)));
        assert!(!nodes.iter().any(|n| n.name.as_deref() == Some(olo_kit::words::tr("Each battery uses its own charge settings."))), "an unknown start threshold does not mean batteries disagree");
    }

    #[test]
    #[ignore = "live: rendering, headless windows"]
    fn charge_limit_click_clears_the_partial_change() {
        let mut lint = olo_kit::lint::Lint::new();
        crate::set_for_tests(crate::lint::fresh_prefs());
        let panel = crate::Panel::Power;
        let (w, h) = panel.design();
        let options = olo_kit::WindowOptions::new(panel.window_title(), w, h).fits_content();
        let label = olo_kit::tr!("Limit charging to {}%", 80);
        let name = label.clone();
        let nodes = lint.tree_after(
            &options,
            move |cx| {
                let mut view = PanelView::new(panel, Settings::default(), cx);
                let crate::panel::State::Power(st) = &mut view.state else { unreachable!() };
                st.tab = 1;
                let mut facts = Facts::read(false);
                let limit = facts.limit.as_mut().unwrap();
                limit.enabled = false;
                limit.mixed = true;
                st.facts = Arc::new(Mutex::new(Some(facts)));
                *st.limit_failed.lock().unwrap() = Some("Battery refused".into());
                view
            },
            move |_, cx| {
                let limit = cx.agent_nodes().into_iter().find(|n| n.role == "CheckBox" && n.name.as_ref().is_some_and(|s| s.as_ref() == name)).expect("charge limit");
                assert_eq!(limit.checked, Some(false));
                cx.click_at(limit.bounds.center());
            },
        );
        let limit = nodes.iter().find(|n| n.name.as_deref() == Some(label.as_str())).unwrap();
        assert_eq!(limit.checked, Some(true), "the batteries still appear mixed");
        assert!(!nodes.iter().any(|n| n.name.as_deref() == Some("Battery refused")));
    }

    fn b(percent: u32, state: Charge) -> Battery {
        Battery { percent, state, time_to_empty: None, time_to_full: None, cycle_count: None, health: None, charge_limit: None, power_watts: None }
    }

    fn power_panel_with_health(health: Option<u32>) -> Vec<olo_kit::commands::UiNode> {
        let mut lint = olo_kit::lint::Lint::new();
        crate::set_for_tests(crate::lint::fresh_prefs());
        let panel = crate::Panel::Power;
        let (w, h) = panel.design();
        let options = olo_kit::WindowOptions::new(panel.window_title(), w, h).fits_content();
        lint.tree_after(
            &options,
            move |cx| PanelView::new(panel, Settings::default(), cx),
            move |view, cx| {
                let crate::panel::State::Power(st) = &mut view.state else { unreachable!() };
                st.tab = 1;
                let mut facts = Facts::read(false);
                facts.battery.as_mut().expect("demo battery").health = health;
                st.facts = Arc::new(Mutex::new(Some(facts)));
                cx.notify();
            },
        )
    }

    #[test]
    #[ignore = "live: rendering, headless windows"]
    fn battery_health_warns_below_75_percent() {
        let nodes = power_panel_with_health(Some(74));
        let names: Vec<_> = nodes.iter().filter_map(|n| n.name.as_deref()).collect();
        for want in ["Battery health", "Capacity", "Service recommended", "74% of original capacity", "The battery lasts less time than when new."] {
            assert!(names.contains(&want), "missing {want:?}");
        }
        assert!(!names.contains(&"Normal"));

        let nodes = power_panel_with_health(Some(75));
        let names: Vec<_> = nodes.iter().filter_map(|n| n.name.as_deref()).collect();
        for want in ["Battery health", "Capacity", "Normal", "75% of original capacity"] {
            assert!(names.contains(&want), "missing {want:?}");
        }
        assert!(!names.contains(&"Service recommended"));
        assert!(!names.contains(&"The battery lasts less time than when new."));
    }

    #[test]
    #[ignore = "live: rendering, headless windows"]
    fn battery_health_rows_are_hidden_without_a_reading() {
        for health in [None, Some(0)] {
            let nodes = power_panel_with_health(health);
            let names: Vec<_> = nodes.iter().filter_map(|n| n.name.as_deref()).collect();
            assert!(!names.contains(&"Battery health"));
            assert!(!names.contains(&"Capacity"));
            assert!(!names.contains(&"Normal"));
            assert!(!names.contains(&"Service recommended"));
            let limit = olo_kit::tr!("Limit charging to {}%", 80);
            assert!(names.contains(&limit.as_str()), "the rest of the battery box still shows");
        }
    }

    #[test]
    fn summaries() {
        assert_eq!(summary(&b(100, Charge::Full)), "100% — fully charged");
        let mut d = b(57, Charge::Discharging);
        d.time_to_empty = Some(Duration::from_secs(2 * 3600 + 600));
        assert_eq!(summary(&d), "57% — 2 h 10 min remaining");
        let mut l = b(80, Charge::NotCharging);
        l.charge_limit = Some(80);
        assert_eq!(summary(&l), "80% — plugged in, charge limit 80%");
        assert_eq!(minutes_text(120), "2 hours");
        assert_eq!(minutes_text(0), "Never");
    }
}
