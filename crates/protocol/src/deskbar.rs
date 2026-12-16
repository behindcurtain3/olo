//! Deskbar's live widgets (Preferences ▸ Deskbar; Ben, 2026-11-07: "add
//! a preferences app for the deskbar and in it support configuring/adding
//! live performance widgets into it e.g. cpu, gpu, disk, network monitors
//! etc. -- it should all be very customizable in terms of where they
//! appear on the deskbar, how they look, how often they update, exactly
//! what to show and so on"). As BeOS's Pulse and ProcessController put
//! their bars in the Deskbar's tray: each widget measures one thing
//! (`Measure`), is drawn one way (`Look`), somewhere (`Place`), read as
//! often as it says. Kept in app_server's settings, so Deskbar follows a
//! change at once and agents read and set them (`SetSettings`).

use olo_theme::Hue;
use serde::{Deserialize, Serialize};

use crate::OmittedFlag;

/// The fastest and slowest a widget is read.
pub const MIN_EVERY_MS: u32 = 250;
pub const MAX_EVERY_MS: u32 = 60_000;
/// The longest a graph looks back, in seconds.
pub const MAX_SPAN_S: u32 = 3600;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(from = "Wire", into = "Wire")]
pub struct DeskbarSettings {
    /// Its widgets, in order: each place shows its own in this order.
    pub widgets: Vec<Widget>,
    /// An older settings writer or a server without map support.
    #[doc(hidden)]
    pub pagers_omitted: OmittedFlag,
    /// A red dot beside an application with something unread or waiting
    /// in it (what it says of itself: `com.canonical.Unity.LauncherEntry`'s
    /// count, or that it wants attention), left of the blue dot of its
    /// notifications. On unless turned off.
    pub unread_dots: bool,
    /// Folded away to the screen's right edge: only the little button
    /// that unfolds it shows, and the windows have its room (Ben,
    /// 2026-11-18: "add a little icon button to the top right of the
    /// deskbar to be able to collapse it (collapses to the right) and
    /// expand it and when it collapses and expands the windows on the
    /// screen should expand/collapse to fill the space too").
    pub folded: bool,
    /// Every workspace but the one each display shows begins collapsed
    /// in the Deskbars, on that display or another: its heading, with how
    /// many applications it has and an arrow that shows them under it
    /// (down) and puts them away again (up). Off unless turned on (Ben,
    /// 2026-11-18: "add an option in deskbar prefs (disabled by default)
    /// to default to showing other display's apps collapsed in the
    /// deskbar with an icon button to expand them (down) and collapse
    /// them again (up)"; 2026-11-19: "change this existing option to
    /// Other workspaces' applications start collapsed and it should apply
    /// to every other workspace when checked regardless of what display
    /// they are on (same or other) so that only the active workspace for
    /// a given display is the one expanded by default"). Its key is the
    /// one the other displays' rows had: a box ticked stays ticked.
    pub others_collapsed: bool,
    /// The optional Background Applications widget. Keep the Running
    /// choice on the wire so an existing opt-in enables one widget and
    /// neither an absent key nor an explicit false enables it.
    pub running_group: bool,
    /// True when a client that predates `running_group` sent the whole
    /// settings without it: app_server keeps its current choice then,
    /// while an explicit false is kept.
    #[doc(hidden)]
    #[serde(skip)]
    pub running_group_omitted: OmittedFlag,
    /// Where it is on each display ([`Spot`]); `None` from a client
    /// built before it could move (app_server keeps the place it has),
    /// and read as the top right.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Spot>,
}

impl Default for DeskbarSettings {
    fn default() -> Self {
        DeskbarSettings {
            widgets: Vec::new(),
            pagers_omitted: OmittedFlag(false),
            unread_dots: true,
            folded: false,
            others_collapsed: false,
            running_group: false,
            running_group_omitted: OmittedFlag(false),
            place: Some(Spot::TopRight),
        }
    }
}

/// Only the original measures go into the list older builds read.
/// A missing companion means the sender predates pagers. An empty one
/// means the person removed the last pager.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Wire {
    widgets: Vec<Widget>,
    unread_dots: bool,
    folded: bool,
    others_collapsed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    running_group: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<Spot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pagers: Option<Pagers>,
}

impl Default for Wire {
    fn default() -> Self {
        Self { widgets: Vec::new(), unread_dots: true, folded: false, others_collapsed: false, running_group: None, place: None, pagers: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pagers {
    pub version: u32,
    pub entries: Vec<Anchor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    id: u32,
    place: Place,
    #[serde(default)]
    after: Option<u32>,
    #[serde(default)]
    before: Option<u32>,
}

impl DeskbarSettings {
    pub fn pagers(&self) -> Option<Pagers> {
        if self.pagers_omitted.0 {
            return None;
        }
        let mut entries = Vec::new();
        let mut after = None;
        let mut pending = 0;
        for w in &self.widgets {
            if w.is_pager() {
                entries.push(Anchor { id: w.id, place: w.place, after, before: None });
            } else {
                for entry in &mut entries[pending..] {
                    entry.before = Some(w.id);
                }
                pending = entries.len();
                after = Some(w.id);
            }
        }
        Some(Pagers { version: 1, entries })
    }

    /// An older editor can reorder ordinary widgets or reuse an ID it
    /// never saw. Follow the previous neighbour first, then the next.
    pub fn put_pagers(&mut self, layout: Option<Pagers>) {
        self.widgets.retain(|w| !w.is_pager());
        self.pagers_omitted = OmittedFlag(true);
        let Some(layout) = layout.filter(|l| l.version == 1) else { return };
        self.pagers_omitted = OmittedFlag(false);
        if layout.entries.is_empty() {
            return;
        }
        let mut slots = vec![Vec::new(); self.widgets.len() + 1];
        let index: std::collections::HashMap<_, _> = self.widgets.iter().enumerate().map(|(i, w)| (w.id, i)).collect();
        let mut used: std::collections::HashSet<_> = index.keys().copied().collect();
        let mut free = 1;
        for entry in layout.entries {
            let at = entry.after.and_then(|id| index.get(&id).map(|i| i + 1)).or_else(|| entry.before.and_then(|id| index.get(&id).copied())).unwrap_or(self.widgets.len());
            let id = if used.insert(entry.id) {
                entry.id
            } else {
                while !used.insert(free) {
                    free += 1;
                }
                free
            };
            let mut w = Widget::new(id, Measure::WorkspacePager);
            w.place = if entry.place == Place::Foot { Place::Foot } else { Place::Top };
            slots[at].push(w);
        }
        let mut ordinary = std::mem::take(&mut self.widgets).into_iter();
        for mut slot in slots {
            self.widgets.append(&mut slot);
            self.widgets.extend(ordinary.next());
        }
    }
}

impl From<DeskbarSettings> for Wire {
    fn from(s: DeskbarSettings) -> Self {
        let pagers = s.pagers();
        Self {
            widgets: s.widgets.into_iter().filter(|w| !w.is_pager()).collect(),
            unread_dots: s.unread_dots,
            folded: s.folded,
            others_collapsed: s.others_collapsed,
            running_group: (!s.running_group_omitted.0).then_some(s.running_group),
            place: s.place,
            pagers,
        }
    }
}

impl From<Wire> for DeskbarSettings {
    fn from(w: Wire) -> Self {
        let mut s = Self {
            widgets: w.widgets,
            unread_dots: w.unread_dots,
            folded: w.folded,
            others_collapsed: w.others_collapsed,
            running_group: w.running_group.unwrap_or(false),
            running_group_omitted: OmittedFlag(w.running_group.is_none()),
            place: w.place,
            pagers_omitted: OmittedFlag(true),
        };
        s.put_pagers(w.pagers);
        s
    }
}

/// Where Deskbar is on a display (Preferences ▸ Deskbar), as BeOS's
/// could be put: a column in any corner, or a row along the top or the
/// bottom edge. A column keeps no edge from the windows, which stop
/// beside it; a row keeps its edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Spot {
    #[default]
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
    /// A row along the top edge.
    Top,
    /// A row along the bottom edge.
    Bottom,
}

impl Spot {
    pub const ALL: [Spot; 6] = [Spot::TopRight, Spot::TopLeft, Spot::BottomRight, Spot::BottomLeft, Spot::Top, Spot::Bottom];

    /// Its name where it's chosen.
    pub fn name(self) -> &'static str {
        match self {
            Spot::TopRight => "Top Right",
            Spot::TopLeft => "Top Left",
            Spot::BottomRight => "Bottom Right",
            Spot::BottomLeft => "Bottom Left",
            Spot::Top => "Along the Top",
            Spot::Bottom => "Along the Bottom",
        }
    }

    /// A row along an edge, not a column in a corner.
    pub fn is_row(self) -> bool {
        matches!(self, Spot::Top | Spot::Bottom)
    }

    /// At the bottom of the display.
    pub fn is_bottom(self) -> bool {
        matches!(self, Spot::BottomRight | Spot::BottomLeft | Spot::Bottom)
    }

    /// A column on the left of the display.
    pub fn is_left(self) -> bool {
        matches!(self, Spot::TopLeft | Spot::BottomLeft)
    }

    /// Whether Deskbar can fold away at this spot: only at the top right,
    /// where its folded button sits in the tab row's empty end and covers
    /// no window.
    pub fn can_fold(self) -> bool {
        self == Spot::TopRight
    }

    /// The edges its layer surface is anchored to: top, bottom, left,
    /// right (a row both left and right, as wide as the display).
    pub fn anchor(self) -> (bool, bool, bool, bool) {
        match self {
            Spot::TopRight => (true, false, false, true),
            Spot::TopLeft => (true, false, true, false),
            Spot::BottomRight => (false, true, false, true),
            Spot::BottomLeft => (false, true, true, false),
            Spot::Top => (true, false, true, true),
            Spot::Bottom => (false, true, true, true),
        }
    }
}

impl DeskbarSettings {
    /// Deserializing a `Settings` JSON that omitted the `deskbar` field
    /// altogether leaves `place` as `None` so app_server preserves its current
    /// placement.
    pub(crate) fn deserialized_omitted() -> Self {
        Self { place: None, pagers_omitted: OmittedFlag(true), running_group_omitted: OmittedFlag(true), ..Self::default() }
    }

    /// Where it is: [`Self::place`], the top right if unsaid.
    pub fn spot(&self) -> Spot {
        self.place.unwrap_or_default()
    }

    /// Whether Deskbar is folded: `false` everywhere except [`Spot::TopRight`].
    pub fn is_folded(&self) -> bool {
        self.folded && self.spot().can_fold()
    }

    /// Clears `folded` whenever Deskbar is not at [`Spot::TopRight`], so
    /// saved and loaded settings never keep `folded = true` where folding is off.
    pub fn normalize_folded(&mut self) {
        if !self.spot().can_fold() {
            self.folded = false;
        }
    }

    /// The pager needs a row, not a tray icon.
    pub fn normalize_widgets(&mut self) {
        for widget in &mut self.widgets {
            if matches!(widget.measure, Measure::WorkspacePager) && widget.place == Place::Tray {
                widget.place = Place::Top;
            }
        }
    }

    /// An id no widget has.
    pub fn next_id(&self) -> u32 {
        let max = self.widgets.iter().map(|w| w.id).max().unwrap_or(0);
        max.checked_add(1).unwrap_or_else(|| (1..).find(|id| self.get(*id).is_none()).expect("free widget ID"))
    }

    pub fn get(&self, id: u32) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.id == id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Widget> {
        self.widgets.iter_mut().find(|w| w.id == id)
    }
}

/// One live widget.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Widget {
    /// The same as it's edited and moved (Preferences' selection, agents).
    pub id: u32,
    pub measure: Measure,
    pub place: Place,
    pub look: Look,
    /// A row's height (a tray widget is an icon's).
    pub size: Size,
    /// In a row, its label ("CPU") and its value ("23%"); a tray widget
    /// says both in its tip.
    pub label: bool,
    pub value: bool,
    /// How often it's read, in milliseconds (`MIN_EVERY_MS`..`MAX_EVERY_MS`).
    pub every_ms: u32,
    /// How far back a graph looks, in seconds.
    pub span_s: u32,
    /// Its colour: one of the look's hues, or None for the selection's
    /// accent.
    pub hue: Option<Hue>,
    /// In the row of the widget before it (in the same place), side by
    /// side, each drawn small: its label over its drawing, as iStat
    /// Menus' are. Ignored in the tray and for a place's first.
    pub beside: bool,
    /// Its own name, given in Preferences (Ben, 2026-11-14: "let me
    /// provide a custom name for the widget if i want to
    /// override/customize the name"): its label in a row, beside others,
    /// its card's title and its name for agents. None (or blank): named
    /// by what it measures ([`Widget::default_label`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Default for Widget {
    fn default() -> Self {
        Widget::new(0, Measure::Cpu { cores: false })
    }
}

impl Widget {
    pub fn is_pager(&self) -> bool {
        matches!(self.measure, Measure::WorkspacePager)
    }

    pub fn takes_row(&self) -> bool {
        self.is_pager() || self.measure.is_divider()
    }

    /// A new widget measuring `measure`, as it comes: in a row under the
    /// tray, a graph of the last minute read every second, with its label
    /// and value, in the hue `measure` has.
    pub fn new(id: u32, measure: Measure) -> Widget {
        let look = match measure {
            Measure::Cpu { cores: true } => Look::Bars,
            Measure::Space { .. } | Measure::Memory { .. } | Measure::Pool { .. } => Look::Meter,
            _ => Look::Graph,
        };
        // (A quota moves over minutes and hours: read each minute, as
        // well as whenever the pool says it changed, its graph an hour.)
        let (every_ms, span_s) = if matches!(measure, Measure::Pool { .. }) { (60_000, 3600) } else { (1000, 60) };
        // (A divider in the look's own line, unless given a hue.)
        let hue = (!measure.is_divider()).then(|| measure.hue());
        Widget { id, hue, measure, place: Place::Top, look, size: Size::Medium, label: true, value: true, every_ms, span_s, beside: false, name: None }
    }

    /// The name the person gave it, if any (not blank).
    pub fn own_name(&self) -> Option<&str> {
        self.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
    }

    /// Its label in a row ("CPU", "Network", "Claude 5-hour"): its own
    /// name, else what it measures.
    pub fn label(&self) -> String {
        self.own_name().map_or_else(|| self.default_label(), str::to_owned)
    }

    /// Its label by what it measures, as it is with no name of its own
    /// (Preferences' hint).
    pub fn default_label(&self) -> String {
        match &self.measure {
            Measure::Temperature { .. } => "Temp".into(),
            Measure::Pool { provider, quotas, .. } if quotas.is_empty() => crate::pool::provider_name(provider),
            Measure::Pool { provider, quotas, .. } => format!("{} {}", crate::pool::provider_name(provider), quotas.join(", ")),
            Measure::App { app, .. } => crate::glance::provider(app).map_or_else(|| app.clone(), |p| p.name.to_owned()),
            // (A divider says nothing unless it's named: a heading.)
            Measure::Divider { .. } => String::new(),
            m => m.kind_name().into(),
        }
    }

    /// Its label where there's less room, beside others: "Mem", "Net",
    /// "Claude 5h". Its own name as it is (cut short where it must be).
    pub fn short_label(&self) -> String {
        if let Some(name) = self.own_name() {
            return name.to_owned();
        }
        match &self.measure {
            Measure::Cpu { .. } => "CPU".into(),
            Measure::Memory { .. } => "Mem".into(),
            Measure::Gpu { .. } => "GPU".into(),
            Measure::Disk { .. } => "I/O".into(),
            Measure::Space { .. } => "Disk".into(),
            Measure::Network { .. } => "Net".into(),
            Measure::Temperature { .. } => "Temp".into(),
            Measure::Power => "Pwr".into(),
            Measure::Pool { provider, quotas, .. } => {
                let name = crate::pool::provider_name(provider);
                if quotas.is_empty() { name } else { format!("{name} {}", quotas.iter().map(|q| short_quota(q)).collect::<Vec<_>>().join("/")) }
            }
            Measure::App { .. } | Measure::Divider { .. } | Measure::WorkspacePager => self.default_label(),
        }
    }

    /// `every_ms` within what's allowed.
    pub fn every(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.every_ms.clamp(MIN_EVERY_MS, MAX_EVERY_MS) as u64)
    }

    /// How many readings its graph keeps (at least two).
    pub fn history(&self) -> usize {
        ((self.span_s.clamp(1, MAX_SPAN_S) as u64 * 1000) / self.every().as_millis().max(1) as u64).clamp(2, 4096) as usize
    }
}

/// A quota said short: "5h", "Wk", "Wk Fable".
fn short_quota(q: &str) -> String {
    let q = q.replace("-hour", "h").replace(" hour", "h").replace("-day", "d");
    match q.strip_prefix("Weekly") {
        Some(rest) => format!("Wk{rest}"),
        None => q,
    }
}

/// What a widget measures.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Measure {
    /// A map of the windows on each workspace of the display.
    WorkspacePager,
    /// The processors: all together, or each core.
    Cpu { cores: bool },
    /// Memory in use (and swap's, a second series).
    Memory { swap: bool },
    /// A GPU's work (its PCI address, "0000:00:02.0"; None: the one the
    /// computer started on).
    Gpu { pci: Option<String> },
    /// A disk's reads and writes, per second (its block device,
    /// "nvme0n1"; None: every disk).
    Disk { device: Option<String>, read: bool, write: bool },
    /// How full a volume is (its mount point).
    Space { mount: String },
    /// A network interface's traffic, per second ("wlp0s20f3"; None:
    /// every interface but loopback).
    Network { interface: Option<String>, down: bool, up: bool },
    /// A temperature ("coretemp/Package id 0": a hwmon chip's name and
    /// its sensor's label; None: the processor's).
    Temperature { sensor: Option<String> },
    /// What the computer draws from its battery, in watts.
    Power,
    /// Token Pool's quotas (`crate::pool`): what's left of a provider's
    /// quotas across its accounts.
    Pool {
        /// "claude" or "codex".
        provider: String,
        /// The quotas as the pool calls them ("5-hour", "Weekly", "Weekly
        /// Fable"), each a series of its own (Ben, 2026-11-13: "make the
        /// quota type a multi-select"); none: whichever leaves each
        /// account least of those for every request (what holds it back
        /// now). (Read from a single `quota` too, as first written.)
        #[serde(default, alias = "quota", deserialize_with = "one_or_more")]
        quotas: Vec<String>,
        /// All the accounts together, each one, or the one answering now.
        #[serde(default)]
        view: PoolView,
        /// What's used, rather than what's left.
        #[serde(default)]
        used: bool,
        /// Accounts turned off or signed out counted in the whole (as
        /// having none left).
        #[serde(default)]
        count_off: bool,
        /// Drawn orange, then red, as what's left runs low.
        #[serde(default = "yes")]
        warn: bool,
        /// A notification when it's out on every account, and when it's
        /// back.
        #[serde(default)]
        notify: bool,
    },
    /// What an app shows (`crate::glance`): app `app`'s widget `glance`
    /// (one of its kinds) with its options; drawn from what the app gives,
    /// not read.
    App {
        app: String,
        glance: String,
        #[serde(default)]
        options: std::collections::BTreeMap<String, String>,
    },
    /// Nothing of the computer: room, a line, or a heading (the widget's
    /// own name), to set groups of widgets apart (Ben, 2026-11-17: "a
    /// spacing/divider widget (with plenty of visual customization
    /// options) for the deskbar widget section for when the user wants
    /// to break stuff up"). A row of its own, as tall as the widget's
    /// size says, in the widget's hue (none: the look's own line).
    Divider {
        #[serde(default)]
        line: DividerLine,
        #[serde(default)]
        reach: DividerReach,
    },
}

/// What a divider draws across its row.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DividerLine {
    /// Room only.
    None,
    /// A line a device pixel thick.
    Hairline,
    /// A dark line over a light one, cut into the panel (BeOS's
    /// separators).
    #[default]
    Etched,
    /// The same, twice as strong: two points.
    Bold,
    /// A line of dots a device pixel each.
    Dotted,
    /// A row of round dots.
    Dots,
}

impl DividerLine {
    pub const ALL: [DividerLine; 6] = [DividerLine::None, DividerLine::Hairline, DividerLine::Etched, DividerLine::Bold, DividerLine::Dotted, DividerLine::Dots];

    pub fn name(self) -> &'static str {
        match self {
            DividerLine::None => "Space only",
            DividerLine::Hairline => "A thin line",
            DividerLine::Etched => "An etched line",
            DividerLine::Bold => "A thick line",
            DividerLine::Dotted => "A dotted line",
            DividerLine::Dots => "A row of dots",
        }
    }
}

/// How far across its row a divider's line goes.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DividerReach {
    /// Edge to edge.
    Full,
    /// As far as the widgets' own words and drawings.
    #[default]
    Inset,
    /// The middle third.
    Short,
}

impl DividerReach {
    pub const ALL: [DividerReach; 3] = [DividerReach::Full, DividerReach::Inset, DividerReach::Short];

    pub fn name(self) -> &'static str {
        match self {
            DividerReach::Full => "Edge to edge",
            DividerReach::Inset => "As wide as the widgets",
            DividerReach::Short => "Short, in the middle",
        }
    }
}

fn yes() -> bool {
    true
}

/// A list, or one (a string), or none (null).
fn one_or_more<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        One(Option<String>),
        More(Vec<String>),
    }
    Ok(match Either::deserialize(d)? {
        Either::One(one) => one.into_iter().collect(),
        Either::More(more) => more,
    })
}

/// What a Token Pool widget shows of its quota.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PoolView {
    /// What's left across every account, as one.
    #[default]
    Together,
    /// Each account's own (a bar or a cell each).
    Each,
    /// The account answering now: each of its quotas.
    Serving,
}

impl PoolView {
    pub const ALL: [PoolView; 3] = [PoolView::Together, PoolView::Each, PoolView::Serving];

    pub fn name(self) -> &'static str {
        match self {
            PoolView::Together => "All accounts together",
            PoolView::Each => "Each account",
            PoolView::Serving => "The account answering now",
        }
    }
}

impl Measure {
    /// A Token Pool widget for `provider`'s `quotas`, as it comes.
    pub fn pool(provider: &str, quotas: &[&str]) -> Measure {
        Measure::Pool { provider: provider.to_owned(), quotas: quotas.iter().map(|q| q.to_string()).collect(), view: PoolView::Together, used: false, count_off: false, warn: true, notify: false }
    }

    /// App `app`'s widget `glance`, its options as they come.
    pub fn app(app: &str, glance: &str) -> Measure {
        let options = crate::glance::kind(app, glance).map(|k| k.defaults()).unwrap_or_default();
        Measure::App { app: app.to_owned(), glance: glance.to_owned(), options }
    }

    /// The same kind as `other` (an app's widgets each a kind of its own).
    pub fn same_kind(&self, other: &Measure) -> bool {
        match (self, other) {
            (Measure::App { app: a, glance: g, .. }, Measure::App { app: b, glance: h, .. }) => a == b && g == h,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }

    /// Its kind's name ("CPU"), for menus and labels.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Measure::Cpu { .. } => "CPU",
            Measure::Memory { .. } => "Memory",
            Measure::Gpu { .. } => "GPU",
            Measure::Disk { .. } => "Disk",
            Measure::Space { .. } => "Disk Space",
            Measure::Network { .. } => "Network",
            Measure::Temperature { .. } => "Temperature",
            Measure::Power => "Power",
            Measure::WorkspacePager => "Workspace Pager",
            Measure::Pool { .. } => "Token Pool",
            Measure::App { app, glance, .. } => crate::glance::kind(app, glance).map_or("App", |k| k.menu),
            Measure::Divider { .. } => "Divider",
        }
    }

    /// Whether it shows nothing of the computer: a divider.
    pub fn is_divider(&self) -> bool {
        matches!(self, Measure::Divider { .. })
    }

    /// The hue a new widget of it gets.
    pub fn hue(&self) -> Hue {
        match self {
            Measure::Cpu { .. } => Hue::Blue,
            Measure::Memory { .. } => Hue::Green,
            Measure::Gpu { .. } => Hue::Purple,
            Measure::Disk { .. } => Hue::Orange,
            Measure::Space { .. } => Hue::Brown,
            Measure::Network { .. } => Hue::Teal,
            Measure::Temperature { .. } => Hue::Red,
            Measure::Power => Hue::Yellow,
            Measure::Pool { provider, .. } if provider == "codex" => Hue::Teal,
            Measure::Pool { .. } => Hue::Brown,
            Measure::App { .. } | Measure::Divider { .. } | Measure::WorkspacePager => Hue::Blue,
        }
    }

    /// One of each kind, as Preferences' Add menu offers them.
    pub fn kinds() -> Vec<Measure> {
        vec![
            Measure::Cpu { cores: false },
            Measure::Memory { swap: false },
            Measure::Gpu { pci: None },
            Measure::Disk { device: None, read: true, write: true },
            Measure::Space { mount: "/".into() },
            Measure::Network { interface: None, down: true, up: true },
            Measure::Temperature { sensor: None },
            Measure::Power,
            Measure::WorkspacePager,
            Measure::pool("claude", &[]),
        ]
        .into_iter()
        .chain(crate::glance::PROVIDERS.iter().flat_map(|p| p.kinds.iter().map(|k| Measure::app(p.app, k.id))))
        .chain([Measure::Divider { line: DividerLine::default(), reach: DividerReach::default() }])
        .collect()
    }
}

/// Where on the Deskbar a widget is.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// An icon's place in the tray, beside the status icons (as BeOS's
    /// ProcessController and Pulse were).
    Tray,
    /// A row of its own under the tray.
    #[default]
    Top,
    /// A row of its own at the Deskbar's foot, under the applications.
    Foot,
}

impl Place {
    pub const ALL: [Place; 3] = [Place::Tray, Place::Top, Place::Foot];

    pub fn name(self) -> &'static str {
        match self {
            Place::Tray => "In the Tray",
            Place::Top => "Under the Tray",
            Place::Foot => "At the Bottom",
        }
    }
}

/// How a widget draws what it measures.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    /// The readings over time, filled under a line (each series its own
    /// line).
    #[default]
    Graph,
    /// A bar for each series, as Pulse's were for each processor.
    Bars,
    /// One level, across.
    Meter,
    /// The value alone, in words.
    Number,
    /// A cell for each series (each core), lit by its level: a heatmap.
    Heatmap,
}

impl Look {
    pub const ALL: [Look; 5] = [Look::Graph, Look::Bars, Look::Heatmap, Look::Meter, Look::Number];

    pub fn name(self) -> &'static str {
        match self {
            Look::Graph => "Graph",
            Look::Bars => "Bars",
            Look::Meter => "Meter",
            Look::Number => "Number",
            Look::Heatmap => "Heatmap",
        }
    }
}

/// How tall a widget's row is.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    /// Its words and its drawing on one line.
    Small,
    /// Its words over its drawing.
    #[default]
    Medium,
    /// The same, its drawing taller.
    Large,
}

impl Size {
    pub const ALL: [Size; 3] = [Size::Small, Size::Medium, Size::Large];

    pub fn name(self) -> &'static str {
        match self {
            Size::Small => "Small",
            Size::Medium => "Medium",
            Size::Large => "Large",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The reader in the last release understood only ordinary measures.
    // Decode and write the fields used by this older desktop fixture.
    #[test]
    fn pager_keeps_the_old_widget_list_readable() {
        #[derive(Serialize, Deserialize)]
        struct OldBar {
            widgets: Vec<OldWidget>,
            running_group: bool,
        }
        #[derive(Serialize, Deserialize)]
        struct OldWidget {
            id: u32,
            measure: OldMeasure,
        }
        #[derive(Serialize, Deserialize)]
        #[serde(rename_all = "snake_case", tag = "kind")]
        enum OldMeasure {
            Cpu { cores: bool },
            Power,
        }
        let deskbar = DeskbarSettings {
            widgets: vec![Widget::new(3, Measure::Power), Widget::new(7, Measure::WorkspacePager), Widget::new(5, Measure::Cpu { cores: true })],
            running_group: true,
            ..Default::default()
        };
        let wire = serde_json::to_string(&deskbar).unwrap();
        let old: OldBar = serde_json::from_str(&wire).expect("the previous Deskbar must still load its settings");
        assert!(old.running_group);
        assert_eq!(old.widgets.iter().map(|w| w.id).collect::<Vec<_>>(), [3, 5]);
        assert_eq!(serde_json::from_str::<DeskbarSettings>(&wire).unwrap(), deskbar);
    }

    /// A divider shows nothing of the computer: a kind like the others in
    /// the list, read with whatever is left out (an etched line as wide
    /// as the widgets), with no words and no colour of its own until
    /// it's given them.
    #[test]
    fn a_divider_is_a_widget_of_its_own_kind() {
        let w: Widget = serde_json::from_str(r#"{"id": 9, "measure": {"kind": "divider"}}"#).unwrap();
        assert_eq!(w.measure, Measure::Divider { line: DividerLine::Etched, reach: DividerReach::Inset });
        assert!(w.measure.is_divider() && !Measure::Cpu { cores: false }.is_divider());
        assert_eq!((w.measure.kind_name(), w.label().as_str()), ("Divider", ""));
        let all = Measure::kinds();
        assert_eq!(all.iter().filter(|k| k.is_divider()).count(), 1, "offered once");
        let made = Widget::new(4, all.iter().find(|k| k.is_divider()).unwrap().clone());
        assert_eq!(made.hue, None, "the look's own line");
        assert!(Widget::new(5, Measure::Cpu { cores: false }).hue.is_some());
        // Every line and reach has its words, and comes back as it was written.
        for line in DividerLine::ALL {
            for reach in DividerReach::ALL {
                let m = Measure::Divider { line, reach };
                let json = serde_json::to_string(&m).unwrap();
                assert_eq!(serde_json::from_str::<Measure>(&json).unwrap(), m, "{json}");
                assert!(!line.name().is_empty() && !reach.name().is_empty());
            }
        }
        // Named, it is a heading.
        let named = Widget { name: Some("Network".into()), ..made };
        assert_eq!(named.label(), "Network");
    }

    /// Settings from before widgets, or from an agent naming only what it
    /// wants, read whole.
    #[test]
    fn widgets_read_whatever_is_left_out() {
        let s: DeskbarSettings = serde_json::from_str("{}").unwrap();
        assert!(s.widgets.is_empty());
        // (Deskbar shows unless it's said to be folded away.)
        assert!(!s.folded && s.unread_dots);
        assert!(serde_json::from_str::<DeskbarSettings>(r#"{"folded": true}"#).unwrap().folded);
        let w: Widget = serde_json::from_str(r#"{"id": 3, "measure": {"kind": "network", "interface": null, "down": true, "up": false}, "place": "tray"}"#).unwrap();
        assert_eq!((w.id, w.place, w.every_ms, w.look), (3, Place::Tray, 1000, Look::Graph));
        assert_eq!(w.measure, Measure::Network { interface: None, down: true, up: false });
        let s = DeskbarSettings { widgets: vec![w.clone(), Widget::new(7, Measure::Power)], ..Default::default() };
        assert_eq!(s.next_id(), 8);
        assert_eq!(serde_json::from_str::<DeskbarSettings>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
    }

    /// A Token Pool widget written with only what it's for reads the
    /// rest as it comes: warning as it runs low, nothing else.
    #[test]
    fn a_pool_widget_read_whole() {
        let w: Widget = serde_json::from_str(r#"{"id": 2, "measure": {"kind": "pool", "provider": "codex", "quota": "Weekly"}}"#).unwrap();
        assert_eq!(w.measure, Measure::pool("codex", &["Weekly"]));
        // Several, as chosen now; none.
        let w: Widget = serde_json::from_str(r#"{"id": 2, "measure": {"kind": "pool", "provider": "claude", "quotas": ["5-hour", "Weekly"], "view": "each"}}"#).unwrap();
        assert!(matches!(&w.measure, Measure::Pool { quotas, view: PoolView::Each, .. } if quotas == &["5-hour", "Weekly"]));
        let w: Widget = serde_json::from_str(r#"{"id": 2, "measure": {"kind": "pool", "provider": "claude", "quota": null}}"#).unwrap();
        assert_eq!(w.measure, Measure::pool("claude", &[]));
        let made = Widget::new(3, Measure::pool("claude", &["5-hour"]));
        assert_eq!((made.look, made.every_ms, made.span_s, made.hue), (Look::Meter, 60_000, 3600, Some(Hue::Brown)));
        assert_eq!(serde_json::from_str::<Widget>(&serde_json::to_string(&made).unwrap()).unwrap(), made);
    }

    /// A widget's own name is its label everywhere, short too; blank or
    /// none, it's named by what it measures. Settings without one read
    /// as before, and none is written.
    #[test]
    fn a_widget_named_by_the_person() {
        let mut w = Widget::new(1, Measure::pool("claude", &["5-hour", "Weekly"]));
        assert_eq!((w.label(), w.short_label()), ("Claude 5-hour, Weekly".to_owned(), "Claude 5h/Wk".to_owned()));
        assert!(!serde_json::to_string(&w).unwrap().contains("name"));
        w.name = Some("  Work quota ".into());
        assert_eq!((w.label(), w.short_label(), w.default_label()), ("Work quota".to_owned(), "Work quota".to_owned(), "Claude 5-hour, Weekly".to_owned()));
        assert_eq!(serde_json::from_str::<Widget>(&serde_json::to_string(&w).unwrap()).unwrap(), w);
        w.name = Some("   ".into());
        assert_eq!(w.label(), "Claude 5-hour, Weekly");
        let named: Widget = serde_json::from_str(r#"{"id": 4, "measure": {"kind": "memory", "swap": false}, "name": "RAM"}"#).unwrap();
        assert_eq!((named.label(), named.short_label()), ("RAM".to_owned(), "RAM".to_owned()));
    }

    /// A graph keeps as many readings as its span holds at its rate.
    #[test]
    fn a_graphs_history() {
        let mut w = Widget::new(1, Measure::Cpu { cores: false });
        assert_eq!(w.history(), 60);
        w.every_ms = 500;
        w.span_s = 30;
        assert_eq!(w.history(), 60);
        w.every_ms = 10;
        assert_eq!(w.every().as_millis(), MIN_EVERY_MS as u128);
    }
}
