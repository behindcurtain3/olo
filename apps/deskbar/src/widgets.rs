//! Deskbar's live widgets (`olo_protocol::deskbar`, Preferences ▸
//! Deskbar), as BeOS's Pulse and ProcessController put their bars in its
//! tray: each one measures something (`meters::Reader`), on a worker
//! that reads each as often as it asks and only while one is shown (no
//! widgets, no thread; the displays asleep or the screen locked,
//! nothing read), and keeps what it read for its graph. What a widget
//! draws is worked out once a reading (`Shown`), not each frame. Drawn
//! in the tray (an icon's place), in rows under it (each on its own, or
//! side by side, small), or at the Deskbar's foot.
//!
//! They move smoothly, as Activity Monitor's graphs do: a graph scrolls
//! a device pixel at a time, an interval behind its latest reading so
//! its line reaches the edge (still once readings stop), and bars,
//! meters and heatmaps ease to each reading. They're drawn on a layer
//! over the bar (`Layer`), so as they move only they are drawn again,
//! not the bar's applications, tray and words; a reading draws the
//! layer alone too.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::Arc,
    sync::{OnceLock, mpsc},
    time::Instant,
};

use olo_kit::card::{Card, CardPaint, Part, Row};
use olo_kit::palette::Rgba;
use olo_kit::{
    Bounds, Cx, Element, FontWeight, Hsla, Painter, Pixels, SharedString, Styled as _, View, agent, canvas, metrics as m,
    palette::Palette,
    point, px,
    style::{self, Align, c},
    theme,
    widgets::charts,
};
use olo_protocol::deskbar::{Look, MAX_SPAN_S, Measure, Size, Widget};
use olo_system::{
    meters::{self, Reader, Reading, Unit},
    procs::{Rank, Sampler},
};

/// Seconds since Deskbar started: when each reading was made, and the
/// time a drawing shows.
pub fn clock() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// How long bars, meters and heatmaps take to reach a new reading: the
/// time between readings (so one read every second is always on its
/// way, as its graph is), but no more than this.
const MOVE_S: f64 = 1.0;

/// How far along its way a level is, `u` of the way through its time:
/// still at either end, so one reading's move runs into the next's
/// without a jolt.
fn ease(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// What a widget shows now, made once a reading: each series' levels
/// over its history (0 to 1, oldest first, with when each was read),
/// each one's level now, and its value in words.
#[derive(Clone)]
pub struct Shown {
    pub widget: Widget,
    series: Vec<Vec<(f64, f32)>>,
    /// Each series' level at the latest reading, and as drawn when it
    /// came: drawn moving from one to the other.
    now: Vec<f32>,
    was: Vec<f32>,
    /// When the latest reading was made (`clock`); None, nothing read.
    at: Option<f64>,
    pub value: String,
    /// Shorter, each shorter than the one before, for a row whose
    /// value and label don't both fit: "↓4.1K ↑674"; a Token Pool
    /// widget's of several quotas "24% · 46%", then the least "24%".
    shorter: Vec<String>,
    short: String,
    latest: Option<Reading>,
}

impl Shown {
    fn of(w: &Widget, readings: &VecDeque<(f64, Reading)>, was: Vec<f32>) -> Shown {
        let (at, latest) = readings.back().map_or((None, None), |(t, r)| (Some(*t), Some(r.clone())));
        // A rate's top: the highest any series has been in the history.
        let top = readings.iter().flat_map(|(_, r)| r.values.iter().copied()).filter(|v| v.is_finite()).fold(0.0, f64::max);
        let mean = |r: &Reading| r.values.iter().sum::<f64>() / r.values.len().max(1) as f64;
        let cores = matches!(w.measure, Measure::Cpu { cores: true });
        // (A processor's cores in a graph: one line, their mean.)
        let n = if cores { 1 } else { latest.as_ref().map_or(0, |r| r.values.len()) };
        let series = (0..n).map(|i| readings.iter().map(|(t, r)| (*t, (if cores { Some(mean(r)) } else { r.values.get(i).copied() }).map_or(f32::NAN, |v| r.level(v, top)))).collect()).collect();
        let now = latest.as_ref().map(|r| r.values.iter().map(|v| r.level(*v, top)).collect()).unwrap_or_default();
        let value = latest.as_ref().map_or_else(|| "–".into(), |r| meters::value_text(&w.measure, r));
        // (A quota's: what's left of it all, or used, in figures.)
        let pool = match (&w.measure, latest.as_ref().and_then(|r| r.left)) {
            (Measure::Pool { used, .. }, Some(left)) => Some(if *used { 100.0 - left * 100.0 } else { left * 100.0 }),
            _ => None,
        };
        let short = match pool {
            Some(v) => format!("{v:.0}"),
            None => latest.as_ref().map_or_else(|| "–".into(), |r| short_value(r, if cores { Some(mean(r)) } else { r.values.first().copied() })),
        };
        let shorter = match (&w.measure, latest.as_ref()) {
            (_, Some(r)) if pool.is_some() => {
                let least = format!("{:.0}%", pool.unwrap_or(0.0));
                // (Several quotas' words, "24% · 46% left": their figures.)
                let each = r.words.as_deref().filter(|w| w.contains(" · ")).map(|w| w.trim_end_matches(" left").trim_end_matches(" used").to_owned());
                each.into_iter().chain([least]).collect()
            }
            (Measure::Network { .. }, Some(r)) if r.values.len() == 2 => vec![format!("↓{} ↑{}", short_value(r, Some(r.values[0])), short_value(r, Some(r.values[1])))],
            (Measure::Disk { .. }, Some(r)) if r.values.len() == 2 => vec![format!("R{} W{}", short_value(r, Some(r.values[0])), short_value(r, Some(r.values[1])))],
            _ => Vec::new(),
        };
        Shown { widget: w.clone(), series, now, was, at, value, shorter, short, latest }
    }

    /// Seconds between its readings.
    fn every(&self) -> f64 {
        self.widget.every().as_secs_f64()
    }

    fn move_time(&self) -> f64 {
        MOVE_S.min(self.every())
    }

    /// Its levels as drawn at `t`: on their way from what was drawn to
    /// the latest reading's.
    fn levels_at(&self, t: f64) -> Vec<f32> {
        let k = self.at.map_or(1.0, |at| ease((t - at) / self.move_time())) as f32;
        self.now
            .iter()
            .enumerate()
            .map(|(i, v)| match self.was.get(i) {
                Some(w) if w.is_finite() && v.is_finite() => w + (v - w) * k,
                _ => *v,
            })
            .collect()
    }

    /// How long until the next frame for its levels moving `extent`
    /// device pixels from nothing to all (a bar's height): when they've
    /// moved another pixel (no sooner than a 60th of a second), and one
    /// last as they arrive; None once they're there.
    fn next_frame(&self, t: f64, extent: f32) -> Option<f64> {
        let time = self.move_time();
        let u = (t - self.at?) / time;
        if !(0.0..1.0).contains(&u) {
            return None;
        }
        let most = self.now.iter().zip(&self.was).map(|(a, b)| (a - b).abs()).filter(|d| d.is_finite()).fold(0.0, f32::max) as f64 * extent as f64;
        if most < 0.5 {
            return None;
        }
        // Where it's a pixel on, found by halving.
        let goal = ease(u) + 1.0 / most;
        if goal >= 1.0 {
            return Some(((1.0 - u) * time).max(1.0 / 240.0));
        }
        let (mut lo, mut hi) = (u, 1.0);
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if ease(mid) < goal { lo = mid } else { hi = mid }
        }
        Some(((hi - u) * time).max(1.0 / 60.0))
    }

    /// The time its graph shows at its right edge at `t`: an interval
    /// behind the latest reading, so its line reaches the edge and
    /// scrolls into it rather than jump a step a reading (Activity
    /// Monitor's `now`), and stands still once no reading comes.
    fn graph_now(&self, t: f64) -> f64 {
        let every = self.every();
        self.at.map_or(t, |at| at + (t - at).min(every) - every)
    }

    /// Its tip and what agents read: what it measures in full, then each
    /// series' value ("Network: every interface\nDown: 1.2 MB/s"), then
    /// the processes using most of it, once they're known (`top`, while
    /// the pointer is on it).
    pub fn tip(&self, sources: &meters::Sources, top: Option<&[(String, f64)]>) -> String {
        let mut out = self.reading_tip(sources);
        if let Some(top) = top.filter(|t| !t.is_empty()) {
            let cores = sources.cores.max(1) as f64;
            out.push_str("\n\nUsing the most:");
            for (name, v) in top {
                let v = match self.widget.measure {
                    // (Of the whole processor, as the widget's.)
                    Measure::Cpu { .. } => percent(v / cores),
                    Measure::Gpu { .. } => percent(*v),
                    Measure::Memory { .. } => bytes_text(*v),
                    _ => meters::rate_text(*v),
                };
                out.push_str(&format!("\n{name}: {v}"));
            }
        }
        out
    }

    /// Its tip as a card (`olo_kit::card`, Ben, 2026-11-14: "improve the
    /// popovers so that they can have rich widgets/designs inside of them
    /// … so that all their popovers are nicely designed and visually show
    /// the data better"): what it measures and its value at the top; the
    /// last of its span as a graph (each core's bars too, a volume's
    /// meter instead); each series' value against its colour; what the
    /// reading notes; then the processes using most, as bars (`top`,
    /// while the pointer is on it; `looked`: it is, so they're coming).
    /// A Token Pool widget's: its summary, then each account (or quota)
    /// with what's left as a bar, green to red, the one answering now in
    /// bold. Made as a reading comes and as the pointer comes, not as
    /// it's drawn; its drawings are painted live, as the widget's own.
    /// `range`: the lowest and highest it was in its span, in words, for
    /// agents (what the graph shows).
    pub fn card(self: &Arc<Self>, sources: &meters::Sources, top: Option<&[(String, f64)]>, looked: bool, range: Option<String>) -> Card {
        let p = theme::palette();
        let w = &self.widget;
        let (first, second) = colors(self, &p);
        let described = meters::describe(&w.measure, sources);
        let (title, rest) = match described.split_once(": ") {
            Some((t, rest)) => (t.to_owned(), rest.to_owned()),
            // (By what it measures: its own name, if any, goes above.)
            None => (w.default_label(), described.clone()),
        };
        // ("CPU, each core": "Each core" under "CPU".)
        let rest = rest.strip_prefix(&format!("{title}, ")).map(str::to_owned).or_else(|| (rest != title).then_some(rest)).unwrap_or_default();
        let mut caption: String = rest.chars().take(1).flat_map(char::to_uppercase).chain(rest.chars().skip(1)).collect();
        let pool = matches!(w.measure, Measure::Pool { .. });
        // (Over its span, for what it draws as a graph.)
        let span = match w.span_s.clamp(1, MAX_SPAN_S) {
            s if s % 3600 == 0 => olo_kit::words::count(u64::from(s / 3600), "the last hour", "the last {n} hours"),
            s if s % 60 == 0 => olo_kit::words::count(u64::from(s / 60), "the last minute", "the last {n} minutes"),
            s => olo_kit::words::count(u64::from(s), "the last second", "the last {n} seconds"),
        };
        if !pool && !matches!(w.measure, Measure::Space { .. }) {
            caption = if caption.is_empty() { format!("Over {span}") } else { format!("{caption} · over {span}") };
        }
        // A Token Pool widget's: the provider, what's left, and which
        // accounts and quotas, in Token Pool ("Claude", "38% left",
        // "Token Pool · each account · 5-hour and Weekly").
        let mut value = self.value.clone();
        let mut title = title;
        if let Measure::Pool { provider, quotas, view, .. } = &w.measure {
            title = olo_protocol::pool::provider_name(provider);
            let accounts = match view {
                olo_protocol::deskbar::PoolView::Together => "every account together",
                olo_protocol::deskbar::PoolView::Each => "each account",
                olo_protocol::deskbar::PoolView::Serving => "the account answering now",
            };
            let which = match quotas.as_slice() {
                [] => olo_kit::words::tr("what holds it back").to_owned(),
                [q] => q.clone(),
                [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            };
            caption = olo_kit::tr!("Token Pool · {} · {}", accounts, which);
            if *view == olo_protocol::deskbar::PoolView::Together {
                caption = format!("{caption} · over {span}");
            }
            // (The account answering is said under it: "12% left", not
            // "Work Max: 12% left".)
            if *view == olo_protocol::deskbar::PoolView::Serving
                && let Some((_, v)) = value.split_once(": ")
            {
                value = v.to_owned();
            }
        }
        // (What's left in the colour of how much: green, to orange, to
        // red.)
        let value_colour = match (&w.measure, self.latest.as_ref().and_then(|r| r.left)) {
            (Measure::Pool { .. }, Some(left)) => Some(c(charts::usage_colour(&p, 1.0 - left as f32))),
            _ => None,
        };
        // Its own name as the title, what it measures leading what's
        // under it ("Build box", "CPU · Each core · over the last minute").
        if let Some(name) = w.own_name() {
            // (Read on from it: "CPU · over the last minute"; Token Pool's
            // name kept as it is.)
            let rest: String = if pool { caption.clone() } else { caption.chars().take(1).flat_map(char::to_lowercase).chain(caption.chars().skip(1)).collect() };
            caption = if rest.is_empty() { title } else { format!("{title} · {rest}") };
            title = name.to_owned();
        }
        let mut card = Card::new(title).value(value, value_colour);
        if !caption.is_empty() {
            card = card.caption(caption);
        }
        let Some(r) = &self.latest else { return card.part(Part::Notes(vec![olo_kit::words::tr("Nothing read yet").into()])) };
        let drawing = |look: Look, height: f32, heading: Option<&'static str>, text: String| {
            let s = Arc::new(Shown { widget: Widget { look, ..w.clone() }, ..(**self).clone() });
            let paint: CardPaint = Rc::new(move |g: &mut Painter, b: Bounds<Pixels>| paint_drawing(g, b, &s, &theme::palette(), clock()));
            Part::Drawing { heading: heading.map(SharedString::from), height, paint, text: text.into() }
        };
        if let Measure::Pool { used, view, .. } = &w.measure {
            // (All the accounts as one: what's been left over its span.)
            if *view == olo_protocol::deskbar::PoolView::Together {
                card = card.part(drawing(Look::Graph, 48.0, None, range.clone().unwrap_or_default()));
            }
            if !r.summary.is_empty() {
                card = card.part(Part::Notes(r.summary.iter().map(|l| SharedString::from(l.clone())).collect()));
            }
            if !r.rows.is_empty() {
                let rows = r
                    .rows
                    .iter()
                    .map(|d| {
                        let mut row = Row::new(d.name.clone(), d.value.clone()).strong(d.live);
                        if let Some(level) = d.level {
                            let use_of = if *used { level } else { 1.0 - level };
                            row = row.level(level as f32, Some(c(charts::usage_colour(&p, use_of as f32))));
                        }
                        let note = match (&d.note, d.live) {
                            (Some(n), true) => Some(olo_kit::tr!("Answering now · {}", n)),
                            (None, true) => Some(olo_kit::words::tr("Answering now").into()),
                            (n, false) => n.clone(),
                        };
                        if let Some(n) = note {
                            row = row.note(n);
                        }
                        row
                    })
                    .collect();
                let heading = if *view == olo_protocol::deskbar::PoolView::Serving { "Quotas" } else { "Accounts" };
                card = card.part(Part::Rows { heading: Some(heading.into()), rows });
            }
            if let Some(note) = &r.note {
                card = card.part(Part::Notes(vec![note.clone().into()]));
            }
            return card;
        }
        // Its history, larger (a volume's fullness: a meter).
        if matches!(w.measure, Measure::Space { .. }) {
            card = card.part(drawing(Look::Meter, 14.0, None, self.value.clone()));
        } else {
            card = card.part(drawing(Look::Graph, 64.0, None, range.unwrap_or_default()));
        }
        let cores = matches!(w.measure, Measure::Cpu { cores: true });
        if cores && r.values.len() > 1 {
            let each = r.values.iter().map(|v| percent(*v)).collect::<Vec<_>>().join(", ");
            card = card.part(drawing(Look::Bars, 32.0, Some("Each core now"), each));
        }
        // Each series against its colour (down and up, reads and writes).
        if r.values.len() > 1 && !cores {
            let rows = r.names.iter().zip(&r.values).enumerate().map(|(i, (name, v))| Row::new(name.clone(), meters::unit_text(r.unit, *v)).swatch(if i == 0 { first } else { second })).collect();
            card = card.part(Part::Rows { heading: None, rows });
        }
        if let Some(note) = r.note.as_ref().filter(|_| !r.values.is_empty()) {
            card = card.part(Part::Notes(vec![note.clone().into()]));
        }
        // The processes using most of it, each a bar: of the whole for
        // the processor and a GPU, against the first for the rest.
        if rank(w).is_some() {
            let cores_n = sources.cores.max(1) as f64;
            match top {
                Some(top) if !top.is_empty() => {
                    let most = top.iter().map(|(_, v)| *v).fold(0.0, f64::max).max(f64::MIN_POSITIVE);
                    let rows = top
                        .iter()
                        .map(|(name, v)| {
                            let (value, level) = match w.measure {
                                Measure::Cpu { .. } => (percent(v / cores_n), v / cores_n / 100.0),
                                Measure::Gpu { .. } => (percent(*v), v / 100.0),
                                Measure::Memory { .. } => (bytes_text(*v), v / most),
                                _ => (meters::rate_text(*v), v / most),
                            };
                            Row::new(name.clone(), value).level(level as f32, Some(first))
                        })
                        .collect();
                    card = card.part(Part::Rows { heading: Some(olo_kit::words::tr("Using the most").into()), rows });
                }
                Some(_) => card = card.part(Part::Notes(vec![olo_kit::words::tr("No process uses much of it now").into()])),
                None if looked => card = card.part(Part::Notes(vec![olo_kit::words::tr("Looking at which processes use it…").into()])),
                None => {}
            }
        }
        card
    }

    fn reading_tip(&self, sources: &meters::Sources) -> String {
        let w = &self.widget;
        // (Its own name first: "Work: CPU, all cores: 12%".)
        let mut out = match w.own_name() {
            Some(name) => format!("{name}: {}", meters::describe(&w.measure, sources)),
            None => meters::describe(&w.measure, sources),
        };
        let Some(r) = &self.latest else { return out };
        // (Said in full by what read it: a quota's accounts.)
        if !r.detail.is_empty() {
            for line in &r.detail {
                out.push('\n');
                out.push_str(line);
            }
            return out;
        }
        if r.values.len() > 1 && !matches!(w.measure, Measure::Cpu { cores: true }) {
            for (name, v) in r.names.iter().zip(&r.values) {
                out.push_str(&format!("\n{name}: {}", meters::unit_text(r.unit, *v)));
            }
        } else {
            out.push_str(&format!(": {}", self.value));
        }
        if let Some(note) = r.note.as_ref().filter(|_| !r.values.is_empty()) {
            out.push_str(&format!(" ({note})"));
        }
        out
    }
}

/// The widgets shown, what each has read, and the worker reading them.
pub struct Live {
    pub widgets: Vec<Widget>,
    /// What each has read, newest last, with when, and as what (another
    /// measure or rate starts again).
    readings: HashMap<u32, (VecDeque<(f64, Reading)>, (Measure, u32))>,
    shown: HashMap<u32, Arc<Shown>>,
    worker: Option<mpsc::Sender<Tell>>,
    paused: bool,
    /// The widget the pointer is on, and the processes using most of
    /// what it measures (None until known).
    hovered: Option<u32>,
    top: Option<Vec<(String, f64)>>,
    /// The pointer is on that widget (not only on its card, which keeps
    /// it looked at while it shows).
    pub pointer_on: bool,
    /// Token Pool's meters followed while a widget shows them: the
    /// worker reads those widgets again as the pool writes.
    pool_watch: Option<olo_kit::watch::Watch>,
    /// Each Token Pool widget's quota: out on every account as last read
    /// (for a notification as that changes).
    out: HashMap<u32, bool>,
}

impl Live {
    pub fn new() -> Live {
        Live { widgets: Vec::new(), readings: HashMap::new(), shown: HashMap::new(), worker: None, paused: false, hovered: None, top: None, pointer_on: false, pool_watch: None, out: HashMap::new() }
    }

    /// What widget `w` shows (nothing read yet: nothing).
    pub fn shown(&self, w: &Widget) -> Arc<Shown> {
        self.shown.get(&w.id).filter(|s| s.widget == *w).cloned().unwrap_or_else(|| Arc::new(Shown::of(w, &VecDeque::new(), Vec::new())))
    }

    /// The widgets as the settings now say: what each read kept if it
    /// measures the same at the same rate.
    pub fn set(&mut self, widgets: Vec<Widget>, proxy: &olo_kit::Proxy) {
        if widgets == self.widgets {
            return;
        }
        self.readings.retain(|id, (_, of)| widgets.iter().any(|w| w.id == *id && *of == (w.measure.clone(), w.every_ms)));
        self.shown.clear();
        for w in &widgets {
            if let Some((r, _)) = self.readings.get_mut(&w.id) {
                while r.len() > kept(w) {
                    r.pop_front();
                }
                self.shown.insert(w.id, Arc::new(Shown::of(w, r, Vec::new())));
            }
        }
        self.widgets = widgets;
        self.tell(proxy);
    }

    /// Nothing read while the displays are asleep or the screen locked.
    pub fn pause(&mut self, on: bool, proxy: &olo_kit::Proxy) {
        if self.paused != on {
            self.paused = on;
            self.tell(proxy);
        }
    }

    fn tell(&mut self, proxy: &olo_kit::Proxy) {
        // (An app's widgets aren't read: what the app gives is drawn,
        // `crate::glances`.)
        let wanted: Vec<Widget> =
            if self.paused { Vec::new() } else { self.widgets.iter().filter(|w| !matches!(w.measure, Measure::App { .. } | Measure::Divider { .. } | Measure::WorkspacePager)).cloned().collect() };
        if !wanted.iter().any(|w| matches!(w.measure, Measure::Pool { .. })) {
            self.pool_watch = None;
        }
        if wanted.is_empty() {
            // (Its sender gone, the worker ends.)
            self.worker = None;
            return;
        }
        let worker = self.worker.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let proxy = proxy.clone();
            if let Err(e) = std::thread::Builder::new().name("deskbar-widgets".into()).spawn(move || read_widgets(rx, proxy)) {
                tracing::warn!("Deskbar's widgets can't be read: {e}");
            }
            tx
        });
        if self.pool_watch.is_none() && wanted.iter().any(|w| matches!(w.measure, Measure::Pool { .. })) {
            let tx = std::sync::Mutex::new(worker.clone());
            self.pool_watch = olo_kit::watch::watch([olo_protocol::pool::PoolMeters::path()], move |_| {
                let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Tell::Pool);
            });
        }
        let _ = worker.send(Tell::Widgets(wanted));
    }

    /// The pointer is on widget `id` (None: on none): while it is, the
    /// worker looks at which processes use most of what it measures.
    pub fn hover(&mut self, id: Option<u32>) {
        if self.hovered == id {
            return;
        }
        self.hovered = id;
        self.top = None;
        let rank = id.and_then(|id| self.widgets.iter().find(|w| w.id == id)).and_then(rank);
        if let Some(worker) = &self.worker {
            let _ = worker.send(Tell::Hover(rank.map(|r| (id.unwrap_or(0), r))));
        }
    }

    /// The processes using most of what widget `id` measures, as looked.
    pub fn set_top(&mut self, id: u32, top: Option<Vec<(String, f64)>>) {
        if self.hovered == Some(id) && top.is_some() {
            self.top = top;
        }
    }

    /// Widget `w`'s tip as a card now (`Shown::card`).
    pub fn card(&self, w: &Widget, sources: &meters::Sources) -> Card {
        let looked = self.hovered == Some(w.id);
        let top = self.top.as_deref().filter(|_| looked);
        // (Its span's lowest and highest: of the cores, their mean.)
        let range = self.readings.get(&w.id).and_then(|(readings, _)| {
            let (_, last) = readings.back()?;
            let one = |r: &Reading| {
                if matches!(w.measure, Measure::Cpu { cores: true }) { r.values.iter().sum::<f64>() / r.values.len().max(1) as f64 } else { r.values.first().copied().unwrap_or(f64::NAN) }
            };
            let vs = readings.iter().map(|(_, r)| one(r)).filter(|v| v.is_finite());
            let (lo, hi) = vs.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
            lo.is_finite().then(|| olo_kit::tr!("From {} to {}", meters::unit_text(last.unit, lo), meters::unit_text(last.unit, hi)))
        });
        self.shown(w).card(sources, top, looked, range)
    }

    /// Widget `w`'s tip now.
    pub fn tip(&self, w: &Widget, sources: &meters::Sources) -> String {
        let top = self.top.as_deref().filter(|_| self.hovered == Some(w.id));
        self.shown(w).tip(sources, top)
    }

    pub fn hovered(&self) -> Option<u32> {
        self.hovered
    }

    /// Readings come in, each with when it was made: each widget's
    /// drawing made again, moving on from where it's drawn now. What to
    /// tell the person: a Token Pool widget's quota (one asking to say
    /// so) out on every account, or back.
    pub fn add(&mut self, batch: Vec<(u32, f64, Reading)>) -> Vec<PoolNews> {
        let t = clock();
        let mut news = Vec::new();
        for (id, at, r) in batch {
            let Some(w) = self.widgets.iter().find(|w| w.id == id) else { continue };
            if let Measure::Pool { notify: true, .. } = &w.measure
                && let Some(left) = r.left
            {
                let out = left <= 0.0005;
                // (Not as it's first read: only a change.)
                if self.out.insert(id, out).is_some_and(|was| was != out) {
                    news.push(PoolNews { measure: w.measure.clone(), out, back: r.note.clone() });
                }
            }
            let was = self.shown.get(&id).filter(|s| s.widget == *w).map(|s| s.levels_at(t)).unwrap_or_default();
            let (readings, _) = self.readings.entry(id).or_insert_with(|| (VecDeque::new(), (w.measure.clone(), w.every_ms)));
            readings.push_back((at, r));
            while readings.len() > kept(w) {
                readings.pop_front();
            }
            self.shown.insert(id, Arc::new(Shown::of(w, readings, was)));
        }
        news
    }
}

/// A Token Pool quota out on every account, or back: told as a
/// notification (`Measure::Pool`'s `notify`).
pub struct PoolNews {
    pub measure: Measure,
    pub out: bool,
    /// When the first account comes back ("Work back in 2 h").
    pub back: Option<String>,
}

impl PoolNews {
    /// Its notification's words: summary and body.
    pub fn said(&self) -> (String, String) {
        let Measure::Pool { provider, quotas, .. } = &self.measure else { return (String::new(), String::new()) };
        let name = olo_protocol::pool::provider_name(provider);
        let what = match quotas.as_slice() {
            [q] => olo_kit::tr!("{}'s {} quota", name, q),
            [] => olo_kit::tr!("{}'s quota", name),
            _ => olo_kit::tr!("One of {}'s quotas", name),
        };
        if self.out {
            (
                olo_kit::tr!("{} is used up on every account", what),
                match &self.back {
                    Some(b) => olo_kit::tr!("{}. Until then Token Pool asks {} to wait.", b, olo_protocol::pool::client_name(provider)),
                    None => olo_kit::tr!("Token Pool asks {} to wait until one resets.", olo_protocol::pool::client_name(provider)),
                },
            )
        } else {
            (olo_kit::tr!("{} is back", what), olo_kit::words::tr("An account can answer again.").into())
        }
    }
}

/// "0.4%", "12%".
fn percent(v: f64) -> String {
    if v < 9.95 { format!("{v:.1}%") } else { format!("{v:.0}%") }
}

/// "840 MB", "1.2 GB".
fn bytes_text(v: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut i) = (v.max(0.0), 0);
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 || v >= 100.0 { format!("{v:.0} {}", UNITS[i]) } else { format!("{v:.1} {}", UNITS[i]) }
}

/// What a widget's tip ranks processes by: the processor's, memory's,
/// a GPU's, the network's and the disks' (not a volume's fullness, a
/// temperature or the battery's power, which no process has a share of).
pub fn rank(w: &Widget) -> Option<Rank> {
    match &w.measure {
        Measure::Cpu { .. } => Some(Rank::Cpu),
        Measure::Memory { .. } => Some(Rank::Memory),
        Measure::Gpu { pci } => Some(Rank::Gpu(pci.clone())),
        Measure::Network { .. } => Some(Rank::Network),
        Measure::Disk { .. } => Some(Rank::Disk),
        _ => None,
    }
}

/// What the worker is told: the widgets to read, or the one the pointer
/// is on, whose tip lists the processes using most.
pub enum Tell {
    Widgets(Vec<Widget>),
    Hover(Option<(u32, Rank)>),
    /// Token Pool wrote its meters: its widgets are read again now.
    Pool,
}

/// How many processes a tip lists.
const TOP: usize = 5;
/// A tip's processes: looked at again this often while it shows, the
/// first two this far apart (a rate needs a look before it), so they're
/// there as the tip shows (`tip`'s pause is 500 ms).
const TOP_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
const TOP_FIRST: std::time::Duration = std::time::Duration::from_millis(350);

/// How many readings a widget keeps: its graph's span, and the one
/// before it and the next (its right edge an interval behind).
fn kept(w: &Widget) -> usize {
    w.history() + 2
}

/// The worker: each widget read when it's due, the readings sent
/// together; waits for the next due (or a new list) and does nothing
/// else.
fn read_widgets(rx: mpsc::Receiver<Tell>, proxy: olo_kit::Proxy) {
    let mut widgets: Vec<Widget> = Vec::new();
    let mut readers: HashMap<u32, (Measure, Reader)> = HashMap::new();
    // When each is next read, and what it was set to read then.
    let mut due: HashMap<u32, ((Measure, u32), Instant)> = HashMap::new();
    // The widget whose tip lists processes, what by, its sampler (none
    // while no tip does: its memory of every process goes) and when it
    // next looks.
    let mut hover: Option<(u32, Rank, Sampler, Instant)> = None;
    loop {
        let next = due.values().map(|(_, at)| *at).chain(hover.as_ref().map(|h| h.3)).min();
        let got = match next {
            None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        match got {
            Ok(Tell::Hover(on)) => {
                hover = on.map(|(id, rank)| (id, rank, Sampler::new(), Instant::now()));
                continue;
            }
            Ok(Tell::Pool) => {
                let now = Instant::now();
                for w in widgets.iter().filter(|w| matches!(w.measure, Measure::Pool { .. })) {
                    if let Some((_, at)) = due.get_mut(&w.id) {
                        *at = now;
                    }
                }
                continue;
            }
            Ok(Tell::Widgets(list)) => {
                widgets = list;
                readers.retain(|id, (m, _)| widgets.iter().any(|w| w.id == *id && w.measure == *m));
                // (One measuring something else, or as often, starts
                // again: read at once.)
                due.retain(|id, (of, _)| widgets.iter().any(|w| w.id == *id && *of == (w.measure.clone(), w.every_ms)));
                let now = Instant::now();
                for w in &widgets {
                    due.entry(w.id).or_insert(((w.measure.clone(), w.every_ms), now));
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        let mut batch = Vec::new();
        for w in &widgets {
            let Some((_, at)) = due.get_mut(&w.id) else { continue };
            if *at > now {
                continue;
            }
            let (_, reader) = readers.entry(w.id).or_insert_with(|| (w.measure.clone(), Reader::new()));
            if let Some(r) = reader.read(&w.measure) {
                batch.push((w.id, clock(), r));
            }
            // A whole period on (late, from now: they don't bunch up).
            *at += w.every();
            if *at <= now {
                *at = now + w.every();
            }
        }
        if !batch.is_empty() {
            proxy.send(crate::Msg::Meters(batch));
        }
        if let Some((id, rank, sampler, at)) = hover.as_mut()
            && *at <= Instant::now()
        {
            let top = sampler.top(rank, TOP);
            // (The first look of a rate: the next soon, to have one.)
            *at = Instant::now() + if top.is_none() { TOP_FIRST } else { TOP_EVERY };
            proxy.send(crate::Msg::Top(*id, top));
        }
    }
}

/// A place's widgets in rows: each on its own, or beside the one before
/// it (`Widget::beside`).
pub fn rows(widgets: &[Widget]) -> Vec<Vec<Widget>> {
    let mut rows: Vec<Vec<Widget>> = Vec::new();
    for w in widgets {
        match rows.last_mut() {
            // (A divider is a row of its own, and nothing is beside one.)
            Some(row)
                if w.beside
                    && !w.measure.is_divider()
                    && !matches!(w.measure, Measure::WorkspacePager)
                    && !row.last().is_some_and(|l| l.measure.is_divider() || matches!(l.measure, Measure::WorkspacePager)) =>
            {
                row.push(w.clone())
            }
            _ => rows.push(vec![w.clone()]),
        }
    }
    rows
}

/// A row's height: a widget on its own by its size (one with only words
/// is shorter; an app's, `app`, as tall as what it shows); side by side,
/// the tallest's (each its label over its drawing).
pub fn row_height(row: &[Widget], app: &dyn Fn(&Widget) -> f32) -> f32 {
    if let [w] = row {
        if matches!(w.measure, Measure::WorkspacePager) {
            return 86.0;
        }
        if matches!(w.measure, Measure::App { .. }) {
            return app(w);
        }
        if w.measure.is_divider() {
            return divider_height(w);
        }
        return match (w.size, w.look == Look::Number) {
            (Size::Small, _) => 24.0,
            (Size::Medium, true) => 28.0,
            (Size::Large, true) => 36.0,
            (Size::Medium, false) => 40.0,
            (Size::Large, false) => 56.0,
        };
    }
    row.iter()
        .map(|w| match w.size {
            Size::Small => 32.0,
            Size::Medium => 40.0,
            Size::Large => 52.0,
        })
        .fold(0.0, f32::max)
}

/// A divider's row: as tall as its size says (room, mostly), and tall
/// enough for its heading if it has one.
fn divider_height(w: &Widget) -> f32 {
    let room: f32 = match w.size {
        Size::Small => 7.0,
        Size::Medium => 13.0,
        Size::Large => 25.0,
    };
    if w.own_name().is_some() { room.max(DIVIDER_HEADING) } else { room }
}

/// A divider's row with a heading in it.
const DIVIDER_HEADING: f32 = 19.0;

/// A divider in row `r`: its line across as far as it reaches (in the
/// widget's hue, or the look's own line), after its heading if it's
/// named (the name, small, at the left, the line going on from it).
pub fn paint_divider(g: &mut Painter, r: Bounds<Pixels>, w: &Widget, p: &Palette, inset: f32) {
    use olo_kit::style::{Align, Rule};
    use olo_protocol::deskbar::{DividerLine, DividerReach};
    let Measure::Divider { line, reach } = &w.measure else { return };
    let (mut x0, mut x1) = match reach {
        DividerReach::Full => (r.left(), r.right()),
        DividerReach::Inset => (r.left() + px(inset), r.right() - px(inset)),
        DividerReach::Short => (r.left() + r.size.width / 3.0, r.right() - r.size.width / 3.0),
    };
    let y = r.center().y;
    // The look's own line: cut into the panel where it's etched (the
    // panel's shade over its shine, as its other separators); otherwise
    // the words' grey, half there, which shows on a dark panel as on a
    // light one (the shade is near black there: dots of it were lost).
    let own = || {
        if *line == DividerLine::Etched {
            return olo_kit::style::shade(p, p.panel_background, 1.3);
        }
        let mut grey = olo_kit::style::secondary_text(p);
        grey.a *= 0.55;
        grey
    };
    let color = w.hue.map_or_else(own, |h| olo_kit::style::c(p.hue(h)));
    let mut said = String::new();
    if let Some(name) = w.own_name() {
        // (Its words where the widgets' own are, whatever the line's reach.)
        let left = r.left() + px(inset);
        let ink = w.hue.map_or_else(|| olo_kit::style::secondary_text(p), |h| olo_kit::style::c(p.hue(h)));
        let b = olo_kit::style::label_fit(g, left, y, Align::Left, name.to_owned(), olo_kit::style::DETAIL_SIZE, olo_kit::style::ui_font(olo_kit::FontWeight::BOLD), ink, r.right() - px(inset) - left);
        said = name.to_owned();
        x0 = x0.max(b.right() + px(m::TIGHT));
        if *reach == DividerReach::Short {
            // (A short line beside a heading: what's left of the row, to its inset.)
            x1 = r.right() - px(inset);
        }
    }
    let how = match line {
        DividerLine::None => None,
        DividerLine::Hairline => Some(Rule::Hairline),
        DividerLine::Etched => Some(Rule::Etched),
        DividerLine::Bold => Some(Rule::Bold),
        DividerLine::Dotted => Some(Rule::Dotted),
        DividerLine::Dots => Some(Rule::Dots),
    };
    if let Some(how) = how {
        olo_kit::style::rule(g, x0, x1, y, how, color, p);
    }
    // For agents: a separator, its heading if it has one.
    agent::record(g, agent::Node { role: "Separator", name: (!said.is_empty()).then(|| said.into()), bounds: r, enabled: true, ..Default::default() });
}

/// The cells of a row of `n` widgets side by side across `r`, inset
/// `inset` at each end.
pub fn cells(r: Bounds<Pixels>, n: usize, inset: f32) -> Vec<Bounds<Pixels>> {
    let n = n.max(1);
    let left = f32::from(r.left()) + inset;
    let w = (f32::from(r.size.width) - 2.0 * inset - m::TIGHT * (n - 1) as f32) / n as f32;
    (0..n).map(|i| Bounds::from_corners(point(px(left + i as f32 * (w + m::TIGHT)), r.top()), point(px(left + i as f32 * (w + m::TIGHT) + w), r.bottom()))).collect()
}

/// A widget's colours: its hue (the accent with none; a quota running
/// low, orange under a quarter left and red under a tenth, if it
/// warns), and a second series' (up after down, writes after reads,
/// swap after memory).
fn colors(s: &Shown, p: &Palette) -> (Hsla, Hsla) {
    use olo_kit::palette::Hue;
    let w = &s.widget;
    let second = match w.hue {
        Some(Hue::Orange) => p.hue(Hue::Purple),
        _ => p.hue(Hue::Orange),
    };
    (c(base(s, p)), c(second))
}

/// What a quota left under is drawn in, as it runs low.
const LOW: f64 = 0.25;
const VERY_LOW: f64 = 0.10;

/// A widget's own colour as it is now (see `colors`).
fn base(s: &Shown, p: &Palette) -> Rgba {
    use olo_kit::palette::Hue;
    let w = &s.widget;
    if let Measure::Pool { warn: true, .. } = w.measure
        && let Some(left) = s.latest.as_ref().and_then(|r| r.left)
    {
        if left < VERY_LOW {
            return p.hue(Hue::Red);
        }
        if left < LOW {
            return p.hue(Hue::Orange);
        }
    }
    w.hue.map_or(p.control_highlight, |h| p.hue(h))
}

/// Its label in a row ("CPU", "Network", "Claude 5-hour"), its own
/// name if it has one.
pub fn label(w: &Widget) -> String {
    w.label()
}

/// Its label where there's less room, beside others: "Mem", "Net",
/// "Claude 5h".
fn short_label(w: &Widget) -> String {
    w.short_label()
}

/// A value for the tray, an icon's width: "23", "2M", "63°".
fn short_value(r: &Reading, v: Option<f64>) -> String {
    let Some(v) = v else { return r.note.clone().map_or_else(|| "–".into(), |n| n.chars().take(3).collect()) };
    match r.unit {
        Unit::Percent | Unit::Watts => format!("{v:.0}"),
        Unit::Celsius => format!("{v:.0}°"),
        Unit::BytesPerSecond => {
            let (v, s) = if v >= 1e9 {
                (v / 1e9, "G")
            } else if v >= 1e6 {
                (v / 1e6, "M")
            } else if v >= 1e3 {
                (v / 1e3, "K")
            } else {
                (v, "")
            };
            format!("{v:.0}{s}")
        }
    }
}

/// Paint `s`'s drawing (not its words) in `r` as it is at `t`: a graph,
/// bars, a heatmap or a meter in a sunken well; and, while it moves, ask
/// for the frame where it has moved a device pixel (the window's one
/// clock, `charts::tick_within`), none once it's still.
fn paint_drawing(g: &mut Painter, r: Bounds<Pixels>, s: &Shown, p: &Palette, t: f64) {
    let inner = charts::paint_well(g, r, p);
    let w = &s.widget;
    let (first, second) = colors(s, p);
    let scale = g.scale_factor();
    let (wide, tall) = (f32::from(inner.size.width) * scale, f32::from(inner.size.height) * scale);
    // How far its levels move from nothing to all: device pixels (a
    // heatmap's cells, steps of colour).
    let extent = match w.look {
        Look::Graph => {
            let (now, span) = (s.graph_now(t), w.span_s.clamp(1, MAX_SPAN_S) as f64);
            // (The second under the first: up under down.)
            for (i, points) in s.series.iter().enumerate().rev() {
                charts::paint_trace(g, inner, points, now, span, if i == 0 { first } else { second }, i == 0);
            }
            if s.at.is_some_and(|at| t - at < s.every()) {
                g.paint_again_within(span / wide.max(1.0) as f64);
            }
            return;
        }
        Look::Bars => {
            charts::paint_bars(g, inner, &s.levels_at(t), first);
            tall
        }
        // (Idle, the well's own ground; busy, the widget's hue. A Token
        // Pool widget's quotas each by how used it is: green to red; Ben,
        // 2026-11-13: "show each selected quota type as a different color
        // with the color representing usage where red is 100% used and
        // green is 0% used".)
        Look::Heatmap => {
            match w.measure {
                Measure::Pool { used, .. } => {
                    let ground = p.document_background;
                    charts::paint_heatmap_by(g, inner, &s.levels_at(t), |v| if v.is_finite() { charts::usage_colour(p, if used { v } else { 1.0 - v }) } else { ground });
                }
                _ => charts::paint_heatmap(g, inner, &s.levels_at(t), p.document_background, base(s, p)),
            }
            16.0
        }
        Look::Meter => {
            charts::paint_meter(g, inner, &s.levels_at(t), first);
            wide
        }
        Look::Number => return,
    };
    if let Some(next) = s.next_frame(t, extent) {
        g.paint_again_within(next);
    }
}

/// Paint `s` in a tray slot `r` (an icon's square): its drawing, or its
/// value in small figures.
fn paint_tray(g: &mut Painter, r: Bounds<Pixels>, s: &Shown, p: &Palette, t: f64) {
    if s.widget.look == Look::Number {
        let (first, _) = colors(s, p);
        style::label(g, r.center().x, r.center().y, Align::Center, s.short.clone(), 9.0, style::ui_font(FontWeight::BOLD), first);
        return;
    }
    paint_drawing(g, r, s, p, t);
}

/// Paint `s`'s row `r`: its label at the left, its value at the right,
/// and its drawing: between them in a small row, under them in a medium
/// or large one, the whole row's with neither.
fn paint_row(g: &mut Painter, r: Bounds<Pixels>, s: &Shown, p: &Palette, inset: f32, t: f64) {
    let w = &s.widget;
    let left = r.left() + px(inset);
    let right = r.right() - px(inset);
    let words = w.label || w.value;
    let number = w.look == Look::Number;
    let size = match (number, w.size) {
        (true, Size::Large) => 16.0,
        (true, Size::Medium) => 14.0,
        _ => style::PLAIN_SIZE,
    };
    // (Words over the drawing: the top line of a medium or large row.)
    let text_y = if number || w.size == Size::Small || !words { r.center().y } else { r.top() + px(4.0 + m::LABEL_ROW / 2.0) };
    let (bold, plain) = (style::ui_font(FontWeight::BOLD), style::ui_font(FontWeight::NORMAL));
    // Its value in full if it fits beside its label (a small row's
    // drawing between them too), else shorter; then beside its short
    // label ("Claude 5h/Wk"), longest first; else the shortest without.
    let room = f32::from(right - left) - if w.size == Size::Small && !number { 24.0 } else { 0.0 };
    let values: Vec<&String> = std::iter::once(&s.value).chain(&s.shorter).collect();
    let shown_w = |value: &str| if w.value || number { style::text_width_app(value, size, &plain) + m::SPACING } else { 0.0 };
    let fits = |value: &str, name: &str| shown_w(value) + style::text_width_app(name, style::PLAIN_SIZE, &bold) <= room;
    let names = if w.label { vec![label(w), short_label(w)] } else { Vec::new() };
    let chosen = names.iter().find_map(|name| values.iter().find(|v| fits(v, name)).map(|v| ((*v).clone(), Some(name.clone()))));
    // (A name of its own that doesn't fit even beside the shortest value
    // is cut with "…", not left out: the person gave it to tell this one
    // from the others. Its card says it whole.)
    let cut = chosen.is_none() && w.label && w.own_name().is_some();
    let (value, name) = chosen.unwrap_or_else(|| {
        let shortest = if w.label { values.last() } else { values.first() };
        (shortest.map_or_else(String::new, |v| (*v).clone()), cut.then(|| label(w)))
    });
    let show_label = name.is_some();
    let mut label_w = px(0.0);
    if let Some(name) = name {
        label_w = if cut {
            style::label_fit(g, left, text_y, Align::Left, name, style::PLAIN_SIZE, bold, c(p.panel_text), px((room - shown_w(&value)).max(0.0))).size.width
        } else {
            style::label(g, left, text_y, Align::Left, name, style::PLAIN_SIZE, bold, c(p.panel_text)).size.width
        };
    }
    let mut value_w = px(0.0);
    if w.value || number {
        value_w = style::label(g, right, text_y, Align::Right, value, size, plain, c(p.panel_text)).size.width;
    }
    if number {
        return;
    }
    let drawing = if !words {
        Bounds::from_corners(point(left, r.top() + px(4.0)), point(right, r.bottom() - px(4.0)))
    } else if w.size == Size::Small {
        let a = left + label_w + if show_label { px(m::TIGHT) } else { px(0.0) };
        let b = right - value_w - if w.value { px(m::TIGHT) } else { px(0.0) };
        Bounds::from_corners(point(a, r.top() + px(5.0)), point(b.max(a + px(8.0)), r.bottom() - px(5.0)))
    } else {
        Bounds::from_corners(point(left, r.top() + px(8.0 + m::LABEL_ROW)), point(right, r.bottom() - px(4.0)))
    };
    paint_drawing(g, drawing, s, p, t);
}

/// The line a cell's words are on, from its top.
const CELL_WORDS: f32 = 14.0;

/// Paint `s` in cell `r` of a row it shares, small: its label over its
/// drawing, its value at the label's right if both fit (else in its
/// tip); a number's value under its label.
fn paint_cell(g: &mut Painter, r: Bounds<Pixels>, s: &Shown, p: &Palette, t: f64) {
    let w = &s.widget;
    let number = w.look == Look::Number;
    let (bold, plain) = (style::ui_font(FontWeight::BOLD), style::ui_font(FontWeight::NORMAL));
    let size = style::SMALL_SIZE;
    let room = f32::from(r.size.width);
    let text_y = r.top() + px(4.0 + CELL_WORDS / 2.0);
    let width = |text: &str, font| style::text_width_app(text, size, font);
    let name = [label(w), short_label(w)].into_iter().find(|l| width(l, &bold) <= room).unwrap_or_else(|| short_label(w));
    let name_w = if w.label { width(&name, &bold) + m::TIGHT } else { 0.0 };
    // (In the words' line unless it's a number, whose value is under;
    // never the tray's figures without their unit, "3" for 3%.)
    let value = (w.value && !number).then(|| std::iter::once(&s.value).chain(&s.shorter).find(|v| width(v, &plain) + name_w <= room).cloned()).flatten();
    g.with_content_mask(Some(olo_kit::ContentMask { bounds: r }), |g| {
        // (Its short label cut with "…" if even that's wider: its card
        // says it whole.)
        if w.label {
            style::label_fit(g, r.left(), text_y, Align::Left, name, size, bold.clone(), c(p.panel_text), px(room));
        }
        if let Some(value) = value {
            let (x, align) = if w.label { (r.right(), Align::Right) } else { (r.left(), Align::Left) };
            style::label(g, x, text_y, align, value, size, plain.clone(), c(p.panel_text));
        }
    });
    let body = Bounds::from_corners(point(r.left(), r.top() + px(6.0 + CELL_WORDS)), point(r.right(), r.bottom() - px(4.0)));
    if number {
        let (first, _) = colors(s, p);
        let big = match w.size {
            Size::Small => style::PLAIN_SIZE,
            Size::Medium => 14.0,
            Size::Large => 16.0,
        };
        let text = if width(&s.value, &bold) * big / size <= room { s.value.clone() } else { s.short.clone() };
        g.with_content_mask(Some(olo_kit::ContentMask { bounds: r }), |g| {
            style::label(g, body.left(), body.center().y, Align::Left, text, big, bold, first);
        });
        return;
    }
    paint_drawing(g, body, s, p, t);
}

/// Where on the bar a widget is drawn.
#[derive(Clone, PartialEq)]
pub enum Spot {
    /// An icon's place in the tray.
    Tray(Bounds<Pixels>),
    /// A row of its own, its words inset as the tray's.
    Row(Bounds<Pixels>),
    /// A cell of a row it shares.
    Cell(Bounds<Pixels>),
}

#[derive(Clone, PartialEq)]
pub struct Placed {
    pub widget: Widget,
    pub spot: Spot,
}

/// Where the bar put its widgets as it was last laid out: it fills it,
/// the layer draws from it.
#[derive(Clone, Default)]
pub struct Shelf(Rc<RefCell<Vec<Placed>>>);

impl Shelf {
    pub fn set(&self, placed: Vec<Placed>) {
        let mut shelf = self.0.borrow_mut();
        if *shelf != placed {
            *shelf = placed;
        }
    }
}

/// A bar's widgets, drawn over it as a view of their own: drawn again
/// when the bar says a reading came (or lays them out anew: the bar's
/// `body` runs first), and as they move (each asks for its next frame),
/// without the bar under them being drawn.
pub struct Layer {
    shelf: Shelf,
    model: crate::Model,
}

impl Layer {
    pub fn new(shelf: Shelf, model: crate::Model) -> Layer {
        Layer { shelf, model }
    }
}

impl View for Layer {
    type Message = ();

    fn body(&mut self, _: &mut Cx<Self>) -> Element {
        use crate::ModelExt as _;
        let (shelf, model) = (self.shelf.clone(), self.model.clone());
        canvas(move |g, _| {
            // (What the bar put there as it was last laid out.)
            let placed = shelf.0.borrow().clone();
            let (t, p) = (clock(), theme::palette());
            for Placed { widget, spot } in placed {
                // An app's: what it gives, drawn by the kit.
                if matches!(widget.measure, Measure::App { .. }) {
                    let m = model.read();
                    let Some(gl) = m.glances.shown(widget.id) else { continue };
                    let gl = &*gl;
                    let r = match spot {
                        Spot::Tray(r) => {
                            olo_kit::glance::paint_tray(g, r, gl);
                            r
                        }
                        Spot::Row(r) => {
                            olo_kit::glance::paint(g, r, gl, widget.size, crate::TRAY_TEXT, m.glances.inbox_shown(widget.id));
                            r
                        }
                        Spot::Cell(r) => {
                            olo_kit::glance::paint_cell(g, r, gl);
                            r
                        }
                    };
                    agent::record(
                        g,
                        agent::Node { role: "Meter", name: Some(label(&widget).into()), value: Some(gl.tip.clone().into()), bounds: r, enabled: true, clickable: true, ..Default::default() },
                    );
                    continue;
                }
                // A divider: its line and heading, nothing read.
                if widget.measure.is_divider() {
                    if let Spot::Row(r) = spot {
                        paint_divider(g, r, &widget, &p, crate::TRAY_TEXT);
                    }
                    continue;
                }
                let s = model.read().live.shown(&widget);
                let r = match spot {
                    Spot::Tray(r) => {
                        paint_tray(g, r, &s, &p, t);
                        r
                    }
                    Spot::Row(r) => {
                        paint_row(g, r, &s, &p, crate::TRAY_TEXT, t);
                        r
                    }
                    Spot::Cell(r) => {
                        paint_cell(g, r, &s, &p, t);
                        r
                    }
                };
                let name = label(&s.widget);
                agent::record(g, agent::Node { role: "Meter", name: Some(name.into()), value: Some(s.value.clone().into()), bounds: r, enabled: true, clickable: true, ..Default::default() });
            }
        })
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moving(was: f32, now: f32, every_ms: u32) -> Shown {
        let mut widget = Widget::new(1, Measure::Cpu { cores: true });
        widget.every_ms = every_ms;
        Shown { widget, series: Vec::new(), now: vec![now], was: vec![was], at: Some(10.0), value: String::new(), shorter: Vec::new(), short: String::new(), latest: None }
    }

    /// A divider is a row of its own whatever is said to be beside what,
    /// as tall as its size says (room, mostly), and tall enough for its
    /// heading when it has one.
    #[test]
    fn a_divider_is_a_row_of_its_own() {
        use olo_protocol::deskbar::{DividerLine, DividerReach};
        let divider = |id: u32| Widget::new(id, Measure::Divider { line: DividerLine::Etched, reach: DividerReach::Inset });
        let beside = |mut w: Widget| {
            w.beside = true;
            w
        };
        let list = [Widget::new(1, Measure::Cpu { cores: false }), beside(divider(2)), beside(Widget::new(3, Measure::Memory { swap: false })), beside(Widget::new(4, Measure::Cpu { cores: true }))];
        let got: Vec<Vec<u32>> = rows(&list).iter().map(|r| r.iter().map(|w| w.id).collect()).collect();
        assert_eq!(got, vec![vec![1], vec![2], vec![3, 4]], "nothing beside a divider, a divider beside nothing");
        let height = |w: &Widget| row_height(std::slice::from_ref(w), &|_| 0.0);
        let mut d = divider(5);
        let sizes: Vec<f32> = [Size::Small, Size::Medium, Size::Large]
            .into_iter()
            .map(|size| {
                d.size = size;
                height(&d)
            })
            .collect();
        assert_eq!(sizes, vec![7.0, 13.0, 25.0]);
        assert!(sizes[2] < height(&Widget::new(6, Measure::Cpu { cores: false })), "less than a meter's row");
        d.size = Size::Small;
        d.name = Some("Network".into());
        assert_eq!(height(&d), DIVIDER_HEADING, "room for its heading");
    }

    /// Read every second, a level is on its way all that second: from
    /// where it was, still at each end, there as the next comes.
    #[test]
    fn levels_move_the_whole_interval() {
        let s = moving(0.2, 0.6, 1000);
        assert_eq!(s.levels_at(10.0), vec![0.2]);
        assert!((s.levels_at(10.5)[0] - 0.4).abs() < 1e-6);
        assert!(s.levels_at(10.1)[0] < 0.25, "slow away");
        assert_eq!(s.levels_at(11.0), vec![0.6]);
        assert_eq!(s.levels_at(30.0), vec![0.6]);
        // Read every ten seconds, it gets there in one.
        assert_eq!(moving(0.0, 1.0, 10_000).levels_at(11.0), vec![1.0]);
    }

    /// A frame each device pixel it moves, none once it's there, and
    /// none for a move under half a pixel.
    #[test]
    fn frames_follow_the_pixels() {
        let s = moving(0.0, 1.0, 1000);
        let mid = s.next_frame(10.5, 100.0).unwrap();
        // (A pixel of 100 at its fastest, 1.5 the mean pace: 1/150 s, held
        // to 1/60.)
        assert!((mid - 1.0 / 60.0).abs() < 1e-9, "{mid}");
        let slow = s.next_frame(10.5, 10.0).unwrap();
        assert!((0.05..0.08).contains(&slow), "{slow}");
        // (The last, as it arrives: no sooner than a 240th.)
        assert!(s.next_frame(10.999, 10.0).unwrap() <= 1.0 / 240.0 + 1e-9);
        assert_eq!(s.next_frame(11.0, 100.0), None);
        assert_eq!(moving(0.5, 0.502, 1000).next_frame(10.2, 100.0), None);
    }
}
