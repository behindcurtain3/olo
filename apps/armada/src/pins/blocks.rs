//! A pin's blocks of sections, steps, callouts, times and facts (ARMADA-HOST-3, the pins'
//! new blocks): what a standup, a release's checklist or a deploy's state is made of, each
//! drawn with the kit's own controls and read by agents as any window is.
//!
//! - `section`: a heading that folds what is under it (`children`), its `title` in bold
//!   with the kit's latch, a `count` at its right in primary ink. Folded by its `id` (the
//!   host keeps it where it can: `PinInfo::folds`, `PINS_SECTION_FOLDS`); `collapsed` is
//!   how it starts where nobody chose. A section with no id has no latch: always open.
//! - `steps`: items each `{text, state, who, since, detail}`, `state` one of todo, doing,
//!   done, blocked, skipped and failed, each with the app's status mark and, to agents,
//!   its word; over them a bar of how many are done (skipped ones count, and are said).
//! - `callout`: the kit's banner among the blocks (`Banner::inline`), its `level` a note,
//!   a warning, a failure or done; its text wrapped whole.
//! - `time`: when something was (`at`: ms or seconds since 1970, or ISO 8601), said as
//!   people say it ("3 min ago", "yesterday at 14:02"), the exact time in its tip and to
//!   agents. Said again only as its words change, by itself ([`PinTime`]).
//! - `facts`: keys and values (`rows`: a list of `{key, value}`, or an object), the keys
//!   right-set in a column of their own, a key over its value where the pin is narrow.

use std::time::Duration;

use olo_armada_proto::pin_view::{MOST_FACTS, MOST_ITEM, MOST_LABEL, MOST_LIST_ITEMS, MOST_TEXT, facts_of, is_id, items_of, prop, prop_text, said, shown};
use olo_kit::widgets::{Banner, PaneSwitch, Tone};

use super::*;

/// A step's state, as its agent says it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Todo,
    Doing,
    Done,
    Blocked,
    Skipped,
    Failed,
}

impl Step {
    fn of(state: &str) -> Step {
        match state.trim().to_ascii_lowercase().as_str() {
            "doing" | "running" | "in_progress" | "in-progress" => Step::Doing,
            "done" | "passed" | "ok" => Step::Done,
            "blocked" | "waiting" => Step::Blocked,
            "skipped" => Step::Skipped,
            "failed" | "error" => Step::Failed,
            _ => Step::Todo,
        }
    }

    /// Its word, as agents read it (and people, where it is said beside its step).
    fn word(self) -> &'static str {
        match self {
            Step::Todo => "To do",
            Step::Doing => "Doing",
            Step::Done => "Done",
            Step::Blocked => "Blocked",
            Step::Skipped => "Skipped",
            Step::Failed => "Failed",
        }
    }

    /// Its mark: work its agent says it is doing is the still three quarters, never the
    /// turning ring (nothing here sees it happen, and the ring would draw at rest), and
    /// never green.
    fn mark(self) -> StatusMark {
        match self {
            Step::Done => StatusMark::Healthy,
            Step::Doing => StatusMark::Doing,
            Step::Blocked => StatusMark::Warning,
            Step::Failed => StatusMark::Error,
            Step::Todo | Step::Skipped => StatusMark::Off,
        }
    }

    /// Whether its word is said beside it, to people: what asks for a look (failed,
    /// blocked) or isn't what its mark says alone (skipped, an "off" mark as a to-do's).
    fn said(self) -> bool {
        matches!(self, Step::Blocked | Step::Skipped | Step::Failed)
    }
}

/// A step's mark, `across` points, level with its first line, and its word to agents.
fn step_mark(step: Step, bg: Rgba) -> Element {
    let word: SharedString = olo_kit::words::tr(step.word()).into();
    canvas(move |g, b| {
        crate::paint_status_mark(g, b.center(), 8.0, step.mark(), bg);
        g.agent(olo_kit::agent::Node { role: "Status", name: Some(word.clone()), bounds: b, enabled: true, ..Default::default() });
    })
    .paint_key(style::key(("pin-step-mark", step.mark(), bg)))
    .w(px(STEP_MARK))
    .h(px(STEP_MARK))
    .flex_shrink_0()
    .into_element()
}

/// A step's mark, across.
const STEP_MARK: f32 = 8.0;
/// A step's words' line, as their paragraph sets it: who and when beside them are as tall,
/// so a detail under the step is as near them as it is to the words.
const STEP_LINE: f32 = style::PLAIN_SIZE * style::LINE_HEIGHT;

/// `drawn` (a part of who and when beside a step's words) named to agents across its line,
/// `line`: the box the step's words' line is.
fn on_its_line(drawn: Bounds<Pixels>, line: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(point(drawn.left(), line.top()), point(drawn.right(), line.bottom()))
}

/// A step's word ("Blocked") and who beside its words where it has no time: as a time's
/// are beside them ([`TimeAs::Beside`]), set right in a box their line tall, on the
/// baseline a label's row at its top has, each part named where it is drawn, on its line.
fn beside_words(word: Option<(String, Step)>, who: String) -> Element {
    let font = style::ui_font(FontWeight::NORMAL);
    let measure = |t: &str| f32::from(style::text_width(SharedString::from(t.to_owned()), style::SMALL_SIZE, font.clone())).ceil();
    let word = word.map(|(w, step)| (SharedString::from(if who.is_empty() { w } else { format!("{w} ·") }), step));
    let who = SharedString::from(who);
    let width = word.as_ref().map_or(0.0, |(w, _)| measure(w)) + if who.is_empty() { 0.0 } else { measure(&who) } + if word.is_some() && !who.is_empty() { META_GAP } else { 0.0 };
    let key = style::key(("pin-step-beside", word.as_ref().map(|(w, s)| (w.clone(), s.mark())), &who));
    canvas(move |g, b| {
        let p = theme::palette();
        let baseline = style::baseline_at(g, b.top() + px(m::LABEL_ROW / 2.0), style::PLAIN_SIZE);
        let mut right = b.right();
        if !who.is_empty() {
            let drawn = style::label_on_baseline(g, right, baseline, style::Align::Right, who.clone(), style::SMALL_SIZE, font.clone(), style::secondary_text(&p));
            g.agent(olo_kit::agent::Node { role: "Label", name: Some(who.clone()), bounds: on_its_line(drawn, b), enabled: true, ..Default::default() });
            right = drawn.left() - px(META_GAP);
        }
        if let Some((word, step)) = &word {
            let drawn = style::label_on_baseline(g, right, baseline, style::Align::Right, word.clone(), style::SMALL_SIZE, font.clone(), step_word_ink(*step, &p));
            g.agent(olo_kit::agent::Node { role: "Label", name: Some(word.clone()), bounds: on_its_line(drawn, b), enabled: true, ..Default::default() });
        }
    })
    .paint_key(key)
    .w(px(width))
    .h(px(STEP_LINE))
    .flex_shrink_0()
    .into_element()
}
/// Between the parts of a step's who and when ("Blocked ·", "qa · 4 min ago").
const META_GAP: f32 = 4.0;

/// When `value` was, in ms since 1970: a number (of ms; one too small to be, of seconds),
/// or words in ISO 8601 ("2026-12-09T14:02:00Z").
fn time_of(value: &Value) -> Option<i64> {
    let number = |n: f64| if n.abs() < 1e11 { (n * 1000.0) as i64 } else { n as i64 };
    match value {
        Value::Number(n) => n.as_f64().map(number),
        Value::String(text) => {
            let text = text.trim();
            if let Ok(n) = text.parse::<f64>() {
                return Some(number(n));
            }
            chrono::DateTime::parse_from_rfc3339(text)
                .map(|t| t.timestamp_millis())
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S").map(|t| t.and_utc().timestamp_millis()))
                .ok()
        }
        _ => None,
    }
}

/// Whether a block's words are the app's (`"words": "app"`, as a kind writes it): its
/// literal keys and titles said in the person's language.
pub(crate) fn app_words(block: &Value) -> bool {
    block.get("words").and_then(Value::as_str) == Some("app")
}

/// A key or title of `block`, as its view writes it (`raw`), in the person's language:
/// only where the block's words are the app's ([`app_words`]) and `raw` is a literal (no
/// binding, no `{}`) the app's catalog has whole. Else None: it is said as it is (a text
/// bound to data never is, and agents read the literal).
pub(crate) fn in_app_words(block: &Value, raw: Option<&Value>) -> Option<String> {
    let raw = raw?.as_str()?;
    if !app_words(block) || raw.trim().is_empty() || raw.contains("{{") || raw.contains("{}") {
        return None;
    }
    olo_kit::words::lookup(raw).map(str::to_owned)
}

/// `block` with its own words said in the person's language where they are the app's
/// ([`app_words`]): a text's or heading's words, a control's, time's or command's label, a
/// field's placeholder and a list's items' words, each a literal the catalog has whole
/// ([`in_app_words`]); else `block` as it is. A button pressed is told to the pin's agent
/// as its view writes it: where it has no action, its label as written is its action.
pub(crate) fn app_block(block: &Value) -> std::borrow::Cow<'_, Value> {
    use std::borrow::Cow;
    if !app_words(block) || !block.is_object() {
        return Cow::Borrowed(block);
    }
    let mut own = block.clone();
    let map = own.as_object_mut().expect("an object");
    let kind = map.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    if kind == "button"
        && !map.contains_key("action")
        && let Some(label) = map.get("label").cloned()
    {
        map.insert("action".into(), label);
    }
    for key in ["text", "label", "placeholder"] {
        if let Some(said) = in_app_words(block, map.get(key)) {
            map.insert(key.into(), Value::String(said));
        }
    }
    if kind == "list"
        && let Some(Value::Array(items)) = map.get_mut("items")
    {
        for item in items {
            let said = in_app_words(block, if item.is_string() { Some(&*item) } else { item.get("text") });
            match (item, said) {
                (Value::Object(item), Some(said)) => _ = item.insert("text".into(), Value::String(said)),
                (item, Some(said)) => *item = Value::String(said),
                _ => {}
            }
        }
    }
    Cow::Owned(own)
}

/// Whether a grid's cell has nothing in it, bound to `data`: null, words that come to
/// nothing, a cell of words (`{"text": …}`, no `type`) without them, or a list of such.
/// Folded, the grid leaves it out with its column's title ([`olo_kit::widgets::WrapTable::row_of`]).
pub(crate) fn blank_cell(data: Option<&Value>, cell: &Value) -> bool {
    match cell {
        Value::Null => true,
        Value::String(_) => said(&olo_armada_proto::pin_view::bound_value(data, cell)).trim().is_empty(),
        Value::Array(cells) => cells.iter().all(|c| blank_cell(data, c)),
        Value::Object(map) if !map.contains_key("type") => map.get("text").is_none_or(|text| blank_cell(data, text)),
        _ => false,
    }
}

/// A step's word's ink where it is said beside it: a failure's and a block's in their own
/// readable inks, the rest secondary.
fn step_word_ink(step: Step, p: &olo_theme::Palette) -> Hsla {
    match step {
        Step::Failed => style::c(olo_theme::readable(p.failure, p.panel_background, 4.5)),
        Step::Blocked => warning_ink_on(p.panel_background, p),
        _ => style::secondary_text(p),
    }
}

/// An age in a pin's words: "just now" under a minute, then minutes and hours, then the
/// day and time it was ("yesterday at 14:02"). (No seconds: a time said by the second
/// would be said again each second for a minute.)
fn age_words(at_ms: i64, age: Duration, h24: bool) -> String {
    let s = age.as_secs();
    match s {
        0..60 => olo_kit::words::tr("just now").into(),
        60..3600 => olo_kit::tr!("{} min ago", s / 60),
        3600..86_400 => olo_kit::tr!("{} h ago", s / 3600),
        _ => olo_kit::when::day_at(at_ms.div_euclid(1000), at_ms.div_euclid(1000) + s as i64, h24),
    }
}

/// How wide (by `measure`) the widest words an age said as `age_words` says can come to
/// within a day, in any of its units ("just now", "59 min ago", "23 h ago"; an age of a day
/// or more, its day's words as they are). A time's box is that wide, and a step's who and
/// when is set beside its words or under them by it: neither a minute's nor an hour's turn
/// lays anything out again or moves a step. (Its box as wide as its words, each turn laid
/// the window out again: 8.3 ms of 15.9 at 1× on a dev build, every minute, for 80 steps;
/// by its unit's widest, a step at 59 minutes moved beside its words at the hour.)
fn widest_words_w(at_ms: i64, age: Duration, h24: bool, measure: impl Fn(&str) -> f32) -> f32 {
    if age.as_secs() >= 86_400 {
        return measure(&age_words(at_ms, age, h24));
    }
    [0, 59 * 60, 23 * 3600].into_iter().map(|secs| measure(&age_words(at_ms, Duration::from_secs(secs), h24))).fold(0.0, f32::max)
}

/// A time a pin shows, in words that follow the clock: a view of its own, so that as its
/// words change (`olo_kit::ago`, one timer for when they next do, none where they won't)
/// they alone are said again, not the tab. Its exact time in its tip and to agents.
pub(crate) struct PinTime {
    at_ms: i64,
    /// Who it is said of ("b-api", set before it: "b-api · 5 min ago"), and how.
    who: String,
    said: TimeAs,
    tip: String,
    /// A pin's foot in place of a time's own words: its age is the last of its parts.
    foot: Option<FootLine>,
}

/// How a [`PinTime`] is said: a `time` block's own, plain; a step's, small and dim, under
/// its words (set left) or beside them.
#[derive(Clone, PartialEq)]
enum TimeAs {
    Own,
    Under,
    /// Beside a step's words: set right in its box, ending where the step's line ends, its
    /// step's word ("Blocked ·") before who, on the left of the same box: the room the
    /// words don't take as they turn is at the box's left, never between the word and who.
    Beside(Option<(String, Step)>),
}

/// A pin's foot as [`PinTime`] says it: the parts before its age (its owner, how its source
/// updates), whether its age is said as "changed …", and the line's width.
#[derive(Clone, PartialEq)]
pub(crate) struct FootLine {
    pub(crate) parts: Vec<String>,
    pub(crate) changed: bool,
    pub(crate) width: f32,
}

/// A pin's foot's parts as one line `width` across, small: where they don't fit, they go
/// whole from the end, its owner last.
pub(crate) fn foot_line(parts: &[String], width: f32) -> String {
    let measure = |t: &str| f32::from(style::text_width(SharedString::from(t.to_owned()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
    let mut kept = parts.len();
    while kept > 1 && measure(&parts[..kept].join(" · ")) > width {
        kept -= 1;
    }
    parts[..kept].join(" · ")
}

impl View for PinTime {
    type Message = ();

    fn body(&mut self, _cx: &mut Cx<Self>) -> Element {
        let h24 = olo_kit::when::twenty_four_hour();
        let at = self.at_ms;
        if let Some(foot) = &self.foot {
            // (In the board's words, as it was said once: "b-x · 4 min ago". A cut line is a
            // box of its own size whatever it says, so its age turning lays nothing out.)
            let age = olo_kit::ago::ago_ms(at.max(0) as u64, crate::board::said_of_age);
            let mut parts = foot.parts.clone();
            parts.push(if foot.changed { olo_kit::tr!("changed {}", age) } else { age });
            return StringView::new(foot_line(&parts, foot.width)).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element();
        }
        let words = olo_kit::ago::ago_ms(at.max(0) as u64, move |age| age_words(at, age, h24));
        let now = olo_kit::when::now();
        let exact = olo_kit::when::day_at(at.div_euclid(1000), now, h24);
        let small = self.said != TimeAs::Own;
        let size = if small { style::SMALL_SIZE } else { style::PLAIN_SIZE };
        let font = style::ui_font(FontWeight::NORMAL);
        let measure = |t: &str| f32::from(style::text_width(SharedString::from(t.to_owned()), size, font.clone())).ceil();
        // (Its words' room the widest they come to within a day: a minute's or an hour's
        // turn draws them again and lays nothing out again.)
        let words_w = measure(&words).max(widest_words_w(at, Duration::from_millis((now * 1000 - at).max(0) as u64), h24, measure)) + 1.0;
        let (who, sep) = (self.who.clone(), " · ");
        let who_w = if who.is_empty() { 0.0 } else { measure(&format!("{who}{sep}")) };
        let right = matches!(self.said, TimeAs::Beside(_));
        let word = match &self.said {
            TimeAs::Beside(Some((word, step))) => Some((SharedString::from(format!("{word} ·")), *step)),
            _ => None,
        };
        let word_w = word.as_ref().map_or(0.0, |(word, _)| measure(word) + META_GAP);
        let word_key = word.as_ref().map(|(word, _)| word.clone());
        let whole: SharedString = if who.is_empty() { words.clone().into() } else { format!("{who}{sep}{words}").into() };
        let value: SharedString = exact.clone().into();
        let (shown, sep_w) = (whole.clone(), if who.is_empty() { 0.0 } else { measure(sep) });
        let el = canvas(move |g, b| {
            let p = theme::palette();
            let ink = if small { style::secondary_text(&p) } else { style::c(p.panel_text) };
            // (Narrower than who and when, as under a step's words in a narrow column: who is
            // cut short, never when; whole in the tip and to agents.)
            let text = if who.is_empty() || b.size.width >= px(who_w + words_w - 0.5) {
                shown.clone()
            } else {
                let room = (b.size.width - px(words_w + sep_w)).max(px(0.0));
                format!("{}{sep}{words}", style::fit(g, who.clone().into(), size, &font, room)).into()
            };
            // (On the line of plain words beside it, as a list's detail is: beside a step's
            // words, in a box their line's height, where a label's row at its top has it.)
            let baseline = if right { style::baseline_at(g, b.top() + px(m::LABEL_ROW / 2.0), style::PLAIN_SIZE) } else { style::baseline_at(g, b.center().y, style::PLAIN_SIZE) };
            if !right {
                style::label_on_baseline(g, b.left(), baseline, style::Align::Left, text, size, font.clone(), ink);
                g.agent(olo_kit::agent::Node { role: "Label", name: Some(shown.clone()), value: Some(value.clone()), bounds: b, enabled: true, ..Default::default() });
                return;
            }
            // (Set right, and each part named where it is drawn, on its line: the step's word
            // before it.)
            let drawn = style::label_on_baseline(g, b.right(), baseline, style::Align::Right, text, size, font.clone(), ink);
            g.agent(olo_kit::agent::Node { role: "Label", name: Some(shown.clone()), value: Some(value.clone()), bounds: on_its_line(drawn, b), enabled: true, ..Default::default() });
            if let Some((word, step)) = &word {
                let said = style::label_on_baseline(g, drawn.left() - px(META_GAP), baseline, style::Align::Right, word.clone(), size, font.clone(), step_word_ink(*step, &p));
                g.agent(olo_kit::agent::Node { role: "Label", name: Some(word.clone()), bounds: on_its_line(said, b), enabled: true, ..Default::default() });
            }
        })
        .paint_key(style::key(("pin-time", &whole, &exact, small, right, word_key)))
        .w(px(word_w + who_w + words_w))
        .min_w(px(word_w + words_w))
        .flex_shrink()
        .h(px(if matches!(self.said, TimeAs::Beside(_)) { STEP_LINE } else { m::LABEL_ROW }))
        .into_element();
        let tip = if self.who.is_empty() { exact } else { format!("{} · {exact}", self.who) };
        olo_kit::tip::on(el, self.tip.clone(), tip)
    }
}

impl PinsPane {
    /// The words of a time (`at_ms`) at `place` among pin `pin`'s blocks, said of `who`:
    /// its own view, made the first time it is drawn and told when what it says changes.
    fn time_words<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &str, place: (usize, usize), at_ms: i64, who: String, said: TimeAs) -> Element {
        let key = (pin.to_owned(), place.0, place.1);
        match self.times.get(&key) {
            Some(time) => time.update(cx, move |t, cx| {
                if (t.at_ms, &t.who, &t.said) != (at_ms, &who, &said) {
                    (t.at_ms, t.who, t.said) = (at_ms, who, said);
                    cx.invalidate();
                }
            }),
            None => {
                let tip = format!("pin {pin} time {} {}", place.0, place.1);
                let time = cx.new_view(move |_| PinTime { at_ms, who, said, tip, foot: None });
                self.times.insert(key.clone(), time);
            }
        }
        self.times[&key].element()
    }

    /// Pin `pin`'s foot, its age (`at_ms`) following the clock as a time's words do: its own
    /// view, made the first time the pin is drawn.
    pub(crate) fn foot_words<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &str, at_ms: i64, foot: FootLine) -> Element {
        // (Place (0, 0): no block's, whose places count from 1.)
        let key = (pin.to_owned(), 0, 0);
        match self.times.get(&key) {
            Some(time) => time.update(cx, move |t, cx| {
                if t.at_ms != at_ms || t.foot.as_ref() != Some(&foot) {
                    (t.at_ms, t.foot) = (at_ms, Some(foot));
                    cx.invalidate();
                }
            }),
            None => {
                let tip = format!("pin {pin} foot");
                let time = cx.new_view(move |_| PinTime { at_ms, who: String::new(), said: TimeAs::Under, tip, foot: Some(foot) });
                self.times.insert(key.clone(), time);
            }
        }
        self.times[&key].element()
    }

    /// A `section` block: its heading (the latch, its title, its count) and, open, its
    /// children under it, flush with its title.
    pub(super) fn pin_section<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32, count: &mut usize, depth: usize) -> Element {
        let at = *count;
        let data = self.binding(pin);
        let id = block.get("id").and_then(Value::as_str).filter(|id| is_id(id)).map(str::to_owned);
        let mut title = clean(&in_app_words(block, block.get("title")).unwrap_or_else(|| prop_text(block, data, "title")), MOST_LABEL);
        if title.trim().is_empty() {
            title = id.clone().unwrap_or_default();
        }
        let tally = clean(&prop_text(block, data, "count"), MOST_LABEL);
        // (Folded as the host keeps it; where it can't, as this window left it.)
        let folded = match &id {
            Some(id) if !self.sections_kept => self.sections_here.get(&(pin.name.clone(), id.clone())).copied().unwrap_or_else(|| pin.is_section_folded(block)),
            Some(_) => pin.is_section_folded(block),
            None => false,
        };
        let tally_w = if tally.is_empty() { 0.0 } else { f32::from(style::text_width(SharedString::from(tally.clone()), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil() + 1.0 };
        let indent = LATCH_ROOM;
        let title_w = f32::from(style::text_width(SharedString::from(title.clone()), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD))).ceil() + indent;
        // (Its count beside its title while the title keeps half the line, cut or whole;
        // else on a line of its own under it, flush with what is in it: beside, a long
        // count left a long title "Th…".)
        let beside = tally_w == 0.0 || title_w + m::SPACING + tally_w <= width || width - tally_w - m::SPACING >= width / 2.0;
        let most = if beside { (width - if tally_w > 0.0 { tally_w + m::SPACING } else { 0.0 }).max(40.0) } else { width };
        let name = olo_armada_proto::pin_view::named(block, data, at);
        if !beside {
            self.decide(format!("{name}: its count under its title (beside it, the title would have less than half the line)"));
        }
        if title_w > most {
            self.decide(format!("{name}: its title cut (whole in its tip)"));
        }
        // (What is in it, flush with its title's words, past the latch; with no latch, with
        // the heading.)
        let inset = if id.is_some() { indent } else { 0.0 };
        let heading = match &id {
            Some(id) => {
                let (name, id) = (pin.name.clone(), id.clone());
                PaneSwitch::new(title.clone(), !folded)
                    .id(format!("pin {} section {id}", pin.name))
                    .bold(true)
                    .max_width(most)
                    .on_toggle(cx.msg_with(move |open: &bool| H::pin_msg(PinsMsg::FoldSection(name.clone(), id.clone(), !*open))))
                    .into_element()
            }
            None => StringView::new(title).bold(true).cut(true).height(m::MARK_ROW).into_element(),
        };
        let mut row = div().flex().flex_row().items_center().gap(px(m::SPACING)).w_full().child(div().flex_1().min_w_0().child(heading));
        let mut head = div().flex().flex_col().gap(px(m::TIGHT)).w_full();
        if tally_w > 0.0 && beside {
            row = row.child(div().flex_shrink_0().child(StringView::new(tally).height(m::MARK_ROW)));
            head = head.child(row);
        } else if tally_w > 0.0 {
            head = head.child(row).child(div().w_full().pl(px(inset)).child(StringView::new(tally).wrap(true)));
        } else {
            head = head.child(row);
        }
        let col = div().flex().flex_col().gap(px(m::STACK)).w_full().child(head);
        if folded {
            // (Its grids counted though not drawn: a grid's place is the same folded or open,
            // as its host counts it.)
            self.grids += olo_armada_proto::pin_view::grids_in(block, data, depth);
            return col.into_element();
        }
        let inner = width - inset;
        let mut under = div().flex().flex_col().gap(px(m::STACK)).w_full().pl(px(inset));
        let children = block.get("children").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        // (Open with nothing in it, its heading alone: no empty column, whose gap stood a
        // hole between it and the next.)
        if children.is_empty() {
            return col.into_element();
        }
        for child in children {
            under = under.child(self.pin_block(cx, pin, child, inner, count, depth + 1));
        }
        col.child(under).into_element()
    }

    /// A `steps` block: the bar of how many are done, then each step, its mark, its words,
    /// who and since when, and what it says of itself under them.
    pub(super) fn pin_steps<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32, at: usize) -> Element {
        let data = self.binding(pin);
        let p = theme::palette();
        let items = items_of(block, data, "items");
        // (A step's words may wrap: steps a line's gap apart, never closer.)
        let mut col = div().flex().flex_col().gap(px(m::TIGHT)).w_full();
        if items.is_empty() {
            let empty = clean(&prop_text(block, data, "empty"), MOST_LABEL);
            return col.child(StringView::new(if empty.is_empty() { olo_kit::words::tr("Nothing yet.").to_owned() } else { empty }).small(true).dim(true).height(m::LABEL_ROW)).into_element();
        }
        let field = |item: &Value, key: &str| match item {
            Value::Object(map) => map.get(key).map(said).unwrap_or_default(),
            other if key == "text" => said(other),
            _ => String::new(),
        };
        let steps: Vec<Step> = items.iter().map(|item| Step::of(&field(item, "state"))).collect();
        let (done, skipped) = (steps.iter().filter(|s| matches!(s, Step::Done | Step::Skipped)).count(), steps.iter().filter(|s| **s == Step::Skipped).count());
        let name = olo_armada_proto::pin_view::named(block, data, at);
        if !matches!(block.get("bar"), Some(Value::Bool(false))) {
            let figure = if skipped > 0 { olo_kit::tr!("{} of {} done, {} skipped", done, items.len(), skipped) } else { olo_kit::tr!("{} of {} done", done, items.len()) };
            let label = clean(&prop_text(block, data, "label"), MOST_LABEL);
            col = col.child(self.bar_with_figure(label, figure, done as f32 / items.len() as f32, width, &name));
        }
        let h24 = olo_kit::when::twenty_four_hour();
        let now_ms = olo_kit::when::now() * 1000;
        let font = style::ui_font(FontWeight::NORMAL);
        let measure = |t: &str, size: f32| f32::from(style::text_width(SharedString::from(t.to_owned()), size, font.clone())).ceil();
        // (A step's line: its mark and a gap, then its words; who and when beside them after
        // another gap.)
        let line_w = width - STEP_MARK - m::TIGHT;
        let mut under = 0;
        for (place, (item, step)) in items.iter().zip(&steps).take(MOST_LIST_ITEMS).enumerate() {
            let text = clean(&field(item, "text"), MOST_ITEM);
            let detail = clean(&field(item, "detail"), MOST_ITEM);
            let who = clean(&field(item, "who"), MOST_LABEL);
            let since = match item {
                Value::Object(map) => map.get("since").and_then(time_of),
                _ => None,
            };
            // (What is said at its right: its word where it asks for a look, then who and
            // since when. Beside its words where both fit the one line, never wrapping the
            // words to make room; else under them, small and flush with them. Measured as
            // they are laid out, its time at the widest its words come to within a day: the
            // clock never moves a step.)
            let word = step.said().then(|| olo_kit::words::tr(step.word()).to_owned());
            let mut parts: Vec<f32> = Vec::with_capacity(2);
            if let Some(word) = &word {
                parts.push(measure(&if who.is_empty() && since.is_none() { word.clone() } else { format!("{word} ·") }, style::SMALL_SIZE));
            }
            match since {
                Some(ms) => {
                    let who_w = if who.is_empty() { 0.0 } else { measure(&format!("{who} · "), style::SMALL_SIZE) };
                    parts.push(who_w + widest_words_w(ms, Duration::from_millis((now_ms - ms).max(0) as u64), h24, |t| measure(t, style::SMALL_SIZE)) + 1.0);
                }
                None if !who.is_empty() => parts.push(measure(&who, style::SMALL_SIZE)),
                None => {}
            }
            let meta_w = parts.iter().sum::<f32>() + META_GAP * parts.len().saturating_sub(1) as f32;
            let beside = measure(&text, style::PLAIN_SIZE) + m::TIGHT + meta_w <= line_w;
            // (Under the words, in their column's width: who is cut short there, not the line.)
            let mut meta = div().flex().flex_row().items_center().gap(px(META_GAP));
            meta = if beside { meta.flex_shrink_0() } else { meta.w_full().min_w_0() };
            let has_meta = word.is_some() || !who.is_empty() || since.is_some();
            match (since, word) {
                // (Beside, who and when are set right, ending where the line does, as a word
                // alone does: the word with them, in their box.)
                (Some(ms), word) if beside => meta = meta.child(self.time_words(cx, &pin.name, (at, place + 1), ms, who, TimeAs::Beside(word.map(|w| (w, *step))))),
                (None, word) if beside => meta = meta.child(beside_words(word.map(|w| (w, *step)), who)),
                (since, word) => {
                    if let Some(word) = word {
                        let tail = if who.is_empty() && since.is_none() { word } else { format!("{word} ·") };
                        meta = meta.child(StringView::new(tail).small(true).beside(style::PLAIN_SIZE).color(step_word_ink(*step, &p)).height(m::LABEL_ROW));
                    }
                    match since {
                        Some(ms) => meta = meta.child(self.time_words(cx, &pin.name, (at, place + 1), ms, who, TimeAs::Under)),
                        None if !who.is_empty() => meta = meta.child(StringView::new(who).small(true).beside(style::PLAIN_SIZE).dim(true).cut(!beside).height(m::LABEL_ROW)),
                        None => {}
                    }
                }
            }
            // (Its words and who and when on one row; its detail under both, the step's whole
            // line wide: beside a short step's words, who and when left its detail the
            // width of those words, wrapped four lines deep under a line mostly empty.)
            let mut top = div().flex().flex_row().items_start().gap(px(m::TIGHT)).w_full().child(div().flex_1().min_w_0().child(StringView::new(text).wrap(true).dim(*step == Step::Skipped)));
            let mut meta = has_meta.then_some(meta);
            if beside && let Some(meta) = meta.take() {
                top = top.child(meta);
            }
            let mut body = div().flex_1().min_w_0().flex().flex_col().child(top);
            if !detail.is_empty() {
                body = body.child(StringView::new(detail).small(true).dim(true).wrap(true));
            }
            if let Some(meta) = meta {
                under += 1;
                // (A line's gap under the words over it, as at the right it is beside them:
                // set at its row's height, it stood 4.5 points under a detail at 1.5×.)
                body = body.child(div().pt(px(2.0)).child(meta));
            }
            let line = div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(m::TIGHT))
                .w_full()
                // (Level with the first line's words, as a list's mark is.)
                .child(div().flex_shrink_0().pt(px(5.0)).child(step_mark(*step, p.panel_background)))
                .child(body);
            col = col.child(line);
        }
        if under > 0 {
            self.decide(format!(
                "{name}: who and when of {under} step{} under {}, not beside (words and who and when, at its widest within a day, don't fit one line of {line_w:.0} points together)",
                if under == 1 { "" } else { "s" },
                if under == 1 { "its words" } else { "their words" }
            ));
        }
        if items.len() > MOST_LIST_ITEMS {
            col = col.child(StringView::new(olo_kit::words::count((items.len() - MOST_LIST_ITEMS) as u64, "and 1 more", "and {n} more")).small(true).dim(true).height(m::LABEL_ROW));
        }
        col.into_element()
    }

    /// A `callout` block: the kit's banner among the blocks, of its level's tone.
    pub(super) fn pin_callout(&mut self, pin: &PinInfo, block: &Value) -> Element {
        let data = self.binding(pin);
        let tone = match prop_text(block, data, "level").trim() {
            "warning" => Tone::Warning,
            "failure" | "error" | "failed" => Tone::Failure,
            "done" | "success" => Tone::Success,
            _ => Tone::Note,
        };
        let title = clean(&prop_text(block, data, "title"), MOST_LABEL);
        let text = shown(&prop_text(block, data, "text"), MOST_TEXT, true).0;
        Banner::inline(tone, title, text).into_element()
    }

    /// A `time` block: its label over when it was, in words that follow the clock.
    pub(super) fn pin_time<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32, at: usize) -> Element {
        let data = self.binding(pin);
        let label = clean(&prop_text(block, data, "label"), MOST_LABEL);
        let mut col = div().flex().flex_col().gap(px(LABEL_OVER)).w_full();
        if !label.is_empty() {
            let (label, said) = label_lines(label, width);
            if let Some(said) = said {
                self.decide(format!("{}: {said}", olo_armada_proto::pin_view::named(block, data, at)));
            }
            col = col.child(label);
        }
        let value = prop(block, data, "at");
        let Some(ms) = time_of(&value) else {
            let given = shown(&said(&value), 40, false).0;
            self.decide(format!("{}: its time “{given}” isn’t one (ms since 1970, or ISO 8601)", olo_armada_proto::pin_view::named(block, data, at)));
            return col.child(StringView::new(if given.is_empty() { "—".to_owned() } else { given }).dim(true).cut(true).height(m::LABEL_ROW)).into_element();
        };
        col.child(self.time_words(cx, &pin.name, (at, 0), ms, String::new(), TimeAs::Own)).into_element()
    }

    /// A `facts` block: each key right-set in a column of the longest's width (a third of
    /// the line at most), its value beside it; where the line is too narrow for both, each
    /// key over its value. Each pair a row to agents.
    /// A `tick` block: an item the person ticks, a press of its own (its `action`, with its
    /// own value alone: `{ID: true|false}`), its detail flush under its words, what became
    /// of its press under that. From its press it shows the person's tick and is off, in
    /// every app (its host keeps the value given), till its agent acts on it: sets the item
    /// as ticked, or answers and sets the pin after (set back, saying why). Ended so, it is
    /// ended for good (`PinPress::acted`): reset later, the tick is as its data says. A press
    /// not given its agent lets it go, the tick as its data says. A press its host keeps
    /// without the value (an older app's) holds it till the pin is set again. Drawn for its
    /// agent, it is as its data says.
    pub(super) fn pin_tick<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32) -> Element {
        let data = self.binding(pin);
        let id = block.get("id").and_then(Value::as_str).unwrap_or("tick").to_owned();
        let action = olo_armada_proto::pin_view::tick_action(block);
        let label = clean(&prop_text(block, data, "label"), MOST_ITEM);
        let detail = clean(&prop_text(block, data, "detail"), MOST_ITEM);
        let as_data = prop(block, data, "value").as_bool().unwrap_or(false);
        let at = self.press_on(pin, &action, None);
        let given = at.as_ref().and_then(|at| at.press.ticked);
        let stands = at.as_ref().is_some_and(|at| self.stands(pin, at, given == Some(as_data)));
        let on = if stands { given.unwrap_or(!as_data) } else { as_data };
        let enabled = self.conn.is_some() && pin.updating.is_none() && !stands && self.sending_on(&pin.name).is_none();
        let (name, control) = (pin.name.clone(), format!("pin {} tick {id}", pin.name));
        let tick = CheckBox::new(label, on)
            .wrap()
            .id(control)
            .enabled(enabled)
            .on_toggle(cx.msg_with(move |on: &bool| H::pin_msg(PinsMsg::Tick { pin: name.clone(), id: id.clone(), action: action.clone(), on: *on })));
        let tick = if detail.is_empty() { tick.into_element() } else { tick.description(detail) };
        match at.and_then(|at| self.press_said(pin, &at, stands, width)) {
            Some(line) => div().flex().flex_col().gap(px(m::TIGHT)).w_full().child(tick).child(line).into_element(),
            None => tick,
        }
    }

    pub(super) fn pin_facts(&mut self, pin: &PinInfo, block: &Value, width: f32, at: usize) -> Element {
        let data = self.binding(pin);
        let rows = facts_of(block, data);
        // (A kind's keys, written as the app's words: in the person's language. Rows
        // bound whole are data, never looked up.)
        let rows: Vec<(String, String)> = match block.get("rows") {
            Some(Value::Array(raw)) if app_words(block) => rows.into_iter().zip(raw).map(|((key, value), row)| (in_app_words(block, row.get("key").or_else(|| row.get(0))).unwrap_or(key), value)).collect(),
            _ => rows,
        };
        // (A value may wrap: rows a line's gap apart, never closer.)
        let mut col = div().flex().flex_col().gap(px(m::TIGHT)).w_full();
        if rows.is_empty() {
            let empty = clean(&prop_text(block, data, "empty"), MOST_LABEL);
            return col.child(StringView::new(if empty.is_empty() { olo_kit::words::tr("Nothing yet.").to_owned() } else { empty }).small(true).dim(true).height(m::LABEL_ROW)).into_element();
        }
        let shown_rows: Vec<(String, String)> = rows.iter().take(MOST_FACTS).map(|(k, v)| (clean(k, MOST_LABEL), clean(v, MOST_ITEM))).collect();
        // (The keys' column as wide as the widest, rounded up to the device's pixels: set right
        // in it, that one starts where the pin's other blocks start, on the pixel a right-set
        // label begins on. A point more, or a whole point's rounding, set it a pixel or two in
        // from them.)
        let s = olo_kit::scale_factor();
        let widest = shown_rows.iter().map(|(k, _)| (f32::from(style::text_width(SharedString::from(k.clone()), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) * s).ceil() / s).fold(0.0, f32::max);
        let key_w = widest.min((width / 3.0).floor());
        // (In a folded grid's cell, as its cells are: each under its title.)
        let in_folded = self.row.as_ref().is_some_and(|row| row.folded);
        let stacked = in_folded || width - key_w - m::SPACING < FACT_VALUE_LEAST;
        let name = olo_armada_proto::pin_view::named(block, data, at);
        if in_folded {
            self.decide(format!("{name}: each key over its value, as the cells of the grid it is in"));
        } else if stacked {
            self.decide(format!("{name}: each key over its value (beside it, a value would have less than {FACT_VALUE_LEAST:.0} points)"));
        } else if widest > key_w {
            self.decide(format!("{name}: keys wider than a third of the line ({key_w:.0} points) cut (whole in their tips)"));
        }
        for (key, value) in shown_rows {
            let pair: SharedString = format!("{key}: {value}").into();
            let row_node = canvas(move |g, b| g.agent(olo_kit::agent::Node { role: "Row", name: Some(pair.clone()), bounds: b, enabled: true, ..Default::default() })).absolute().inset_0();
            let row = if stacked {
                div().relative().flex().flex_col().w_full().child(row_node).child(StringView::new(key).small(true).dim(true).cut(true).height(m::LABEL_ROW)).child(StringView::new(value).wrap(true))
            } else {
                div()
                    .relative()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(m::SPACING))
                    .w_full()
                    .child(row_node)
                    .child(div().w(px(key_w)).flex_shrink_0().child(StringView::new(key).dim(true).cut(true).right(true).height(style::line_row(style::PLAIN_SIZE))))
                    .child(div().flex_1().min_w_0().child(StringView::new(value).wrap(true)))
            };
            col = col.child(row);
        }
        if rows.len() > MOST_FACTS {
            col = col.child(StringView::new(olo_kit::words::count((rows.len() - MOST_FACTS) as u64, "and 1 more", "and {n} more")).small(true).dim(true).height(m::LABEL_ROW));
        }
        col.into_element()
    }
}

/// The room a section's latch takes before its title: the kit's latch and its gap.
const LATCH_ROOM: f32 = 12.0 + m::MARK_GAP;
/// The least a fact's value has beside its key: less, and each key goes over its value.
const FACT_VALUE_LEAST: f32 = 120.0;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use olo_kit_base::commands::UiNode;

    use super::super::tests::{ask, conn_to, host_dir, inside, named, on_pins, pin, pins_host, until_nodes};
    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// A fixture's "@ago 5m" (s, m, h or d) made the time that long before now, in ms; and
    /// every other value as it is: what `tools/dev/armada-pin-gallery` does to them too.
    fn made_now(value: Value, now_ms: i64) -> Value {
        match value {
            Value::String(text) => match text.strip_prefix("@ago ").and_then(|t| Some((t[..t.len() - 1].parse::<i64>().ok()?, t.chars().last()?))) {
                Some((n, unit)) => Value::from(now_ms - n * match unit { 's' => 1, 'm' => 60, 'h' => 3600, _ => 86_400 } * 1000),
                None => Value::String(text),
            },
            Value::Array(items) => Value::Array(items.into_iter().map(|v| made_now(v, now_ms)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, made_now(v, now_ms))).collect()),
            other => other,
        }
    }

    /// The gallery's fixtures (`apps/armada/pin-gallery/BLOCK/CASE.json`), each a pin named
    /// `BLOCK-CASE`, by block; their pictures and files said as a host says them (none
    /// fetched). A kind's (`kind-KIND/`) is its kind's view of its data, as the daemon makes
    /// it: data its kind refuses, or folds of no section of its view, fail here, named.
    fn gallery() -> Vec<(String, Vec<PinInfo>)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("pin-gallery");
        let now_ms = olo_kit::when::now() * 1000;
        let mut blocks: Vec<_> = std::fs::read_dir(&root).expect("the gallery's fixtures").flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect();
        blocks.sort();
        let mut stamp = 0;
        blocks
            .into_iter()
            .map(|dir| {
                let block = dir.file_name().unwrap().to_string_lossy().into_owned();
                let mut cases: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
                cases.sort();
                let pins = cases
                    .into_iter()
                    .map(|case| {
                        let fixture: Value = serde_json::from_slice(&std::fs::read(&case).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", case.display()));
                        let fixture = made_now(fixture, now_ms);
                        let name = format!("{block}-{}", case.file_stem().unwrap().to_string_lossy());
                        stamp += 1;
                        let title = fixture["title"].as_str().unwrap_or(&name).to_owned();
                        let data = fixture.get("data").cloned().unwrap_or(Value::Null);
                        let kind = fixture.get("kind").and_then(Value::as_str).map(|kind| olo_armada_proto::pin_kinds::kind(kind).unwrap_or_else(|| panic!("{}: no kind “{kind}”", case.display())));
                        let view = match kind {
                            Some(kind) => kind.expand(&data).unwrap_or_else(|why| panic!("{}: its kind refuses its data: {why}", case.display())),
                            None => fixture["view"].clone(),
                        };
                        let mut pinned = pin(&name, &title, fixture["wide"].as_bool().unwrap_or(false), view, data, stamp);
                        (pinned.kind, pinned.kind_version) = (kind.map(|k| k.name.to_owned()), kind.map(|k| k.version()));
                        // (What happened to it once set, as the gallery's run makes it: its agent's
                        // ask, the person's press kept in its agent's inbox, its agent's answer.)
                        let owner = fixture.get("owner").and_then(Value::as_str).unwrap_or("gallery-pins").to_owned();
                        pinned.owner = owner.clone();
                        pinned.attention = fixture.get("attention").and_then(Value::as_str).map(|why| olo_armada_proto::PinAttention { why: why.into(), by: owner.clone(), since: now_ms - 60_000, ask_id: "a1".into() });
                        pinned.presses = fixture
                            .get("press")
                            .map(|press| olo_armada_proto::PinPress {
                                id: "p1".into(),
                                action: press.as_str().or_else(|| press.get("action").and_then(Value::as_str)).unwrap_or_default().into(),
                                row: None,
                                by: "dana".into(),
                                at: now_ms - 120_000,
                                receipt: Some(olo_armada_proto::SendReceipt::new(&owner, olo_armada_proto::DeliveryStatus::StoredInInbox, "m1")),
                                failed: None,
                                answer: fixture.get("answer").and_then(Value::as_str).map(|text| olo_armada_proto::PinAnswered { text: text.into(), by: owner.clone(), at: now_ms - 60_000 }),
                                ..Default::default()
                            })
                            .into_iter()
                            .collect();
                        if let Some(folds) = fixture.get("folds").and_then(Value::as_object) {
                            let ids = olo_armada_proto::pin_view::section_ids(&pinned.view);
                            pinned.folds = folds.iter().filter_map(|(id, f)| Some((id.clone(), f.as_bool()?))).collect();
                            assert!(pinned.folds.keys().all(|id| ids.contains(id)), "{}: folds of no section of its view: {:?}", case.display(), pinned.folds);
                        }
                        pinned.files = fixture
                            .get("files")
                            .and_then(Value::as_object)
                            .into_iter()
                            .flatten()
                            .map(|(file, text)| olo_armada_proto::PinFile {
                                key: olo_armada_proto::pin_file_key(file),
                                item_id: format!("f-{file}"),
                                name: file.clone(),
                                size: text.as_str().map_or(0, |t| t.len() as u64),
                                sha256: format!("{:0>64}", file.len()),
                                note: String::new(),
                                at_ms: now_ms - 60_000,
                                by: "gallery-pins".into(),
                            })
                            .collect();
                        pinned.pictures = [("wide", 1600, 1000), ("wide2", 1600, 1000), ("tall", 640, 2400)]
                            .iter()
                            .map(|(key, w, h)| olo_armada_proto::PinPicture {
                                key: (*key).into(),
                                item_id: format!("i-{key}"),
                                name: format!("{key}.png"),
                                size: 120_000,
                                sha256: format!("{key:0>64}"),
                                width: *w,
                                height: *h,
                            })
                            .collect();
                        pinned
                    })
                    .collect();
                (block, pins)
            })
            .collect()
    }

    /// Every fixture of the gallery is clean in every look and scale in one, two and three
    /// columns: the new blocks' each in a window of their own (a typical case, none, long
    /// words, too many), the blocks there were together; and a kind's draws no block's
    /// complaint. A fixture added is tested with no code. (Faults: a block run out of its
    /// pin, words crushed or drawn over each other, a cut not said, in a shape or at a width
    /// nobody tried by hand; a report's table and chart said as missing, bound where their
    /// blocks read only what the view holds.)
    #[test]
    fn ui_lint_every_pin_of_the_gallery_fits_in_one_two_and_three_columns() {
        let mut lint = olo_kit::lint::Lint::new();
        let mut groups: Vec<(String, Vec<PinInfo>)> = Vec::new();
        let mut before = Vec::new();
        for (block, pins) in gallery() {
            match block.as_str() {
                "section" | "steps" | "callout" | "time" | "facts" | "tick" | "attach" => groups.push((block, pins)),
                kind if kind.starts_with("kind-") => groups.push((block, pins)),
                _ => before.extend(pins),
            }
        }
        // (The new blocks' and each kind's: a kind with no fixtures is no kind drawn.)
        let mut want: Vec<String> = ["section", "steps", "callout", "time", "facts", "tick", "attach"].map(String::from).into_iter().chain(olo_armada_proto::pin_kinds::all().map(|k| format!("kind-{}", k.name))).collect();
        want.sort();
        assert_eq!(groups.iter().map(|(b, _)| b.clone()).collect::<Vec<_>>(), want, "each new block and kind has its fixtures");
        groups.push(("the blocks there were".into(), before));
        // (And where a column is narrowest: the window at its least, and two columns at
        // their least, which `oa pin look` draws first. At 760 a column was 47 points wider,
        // and a step's long who ran past its line only below that.)
        let two = narrowest_two_columns();
        for (what, pins) in groups {
            // (A kind's pin draws none of a block's complaints, "(A table needs …)": its view
            // is the kind's, made right of every fixture's data.)
            if what.starts_with("kind-") {
                let shown = pins.clone();
                let trees = lint.trees(&WindowOptions::new("Olo Agent Armada", 1500.0, 1400.0), move |cx| on_pins(shown.clone(), None, cx));
                let complaints: Vec<&str> = trees.iter().flat_map(|(_, nodes)| nodes).filter_map(|n| n.name.as_deref()).filter(|n| n.starts_with("(A ") && n.contains(" needs ")).collect();
                assert!(complaints.is_empty(), "the gallery's {what}: {complaints:?}");
            }
            for width in [crate::MIN_WIDTH, two, 760.0, 1060.0, 1500.0] {
                let options = WindowOptions::new("Olo Agent Armada", width, 760.0);
                let shown = pins.clone();
                let found: Vec<_> = lint
                    .window(&options, move |cx| on_pins(shown.clone(), None, cx))
                    .into_iter()
                    .filter(|f| f.kind != "fit" || !(f.text.contains("above its bottom") || f.text.contains("empty at the bottom")))
                    .collect();
                olo_kit::lint::assert_clean(&format!("the gallery's {what}, {width} wide"), &found);
            }
        }
    }

    /// The window's width where its pins stand two to a row at their narrowest (each column
    /// `NARROWEST_COLUMN` or a point more): read from the tab's own sums, narrowing it as a
    /// person would, 16 points at a time and then one.
    fn narrowest_two_columns() -> f32 {
        let inner = |width: f32| {
            // (A pin: with none, the tab says so and lays out no columns.)
            let one = pin("one", "One", false, serde_json::json!({ "type": "text", "text": "One" }), Value::Null, 1);
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", width, 760.0), move |cx| on_pins(vec![one.clone()], None, cx));
            until_nodes(&window, "the pins tab", |nodes| !named(nodes, "Group", "One").is_empty());
            let widths = ask(&window, |app, _| app.pins_pane.widths);
            window.close();
            widths.expect("the pins tab's widths").1
        };
        let mut width = 1000.0;
        while inner(width) >= 600.0 {
            width -= 16.0;
        }
        while inner(width) < 600.0 {
            width += 1.0;
        }
        width
    }

    /// A kind's own words, marked as the app's (`"words": "app"`), are said in the person's
    /// language: in German a decision's "Recommended" and "Decided" and its table's titles,
    /// the tracker's count ("N of M done"), a team's states, a plan's Approve and Ask for
    /// Changes, a job's state and its Stop; words that are data never are, though the catalog
    /// has them (a question "Recommended", a why "Decided", facts bound whole, a member named
    /// "Working", a plan's summary "Approve" and its step "Running"), nor a grid's titles that
    /// aren't marked. A press of a German button reaches the pin's agent as its view writes
    /// it: the plan's "approve", and a hand-made button's label "Approve", which has no
    /// action. An answered question has its answer in place of its buttons. Run again alone,
    /// in a process of its own: the language is the process's. (Faults: a kind's words in
    /// English in German; an agent's data "translated"; an agent told "Genehmigen" was
    /// pressed.)
    #[test]
    fn a_kinds_own_words_are_the_persons_language_and_its_data_never_is() {
        const CASE: &str = "OLO_ARMADA_TEST_KIND_WORDS_IN_GERMAN";
        if std::env::var_os(CASE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "pins::blocks::tests::a_kinds_own_words_are_the_persons_language_and_its_data_never_is", "--nocapture", "--test-threads", "1"])
                .env(CASE, "1")
                .env("OLO_LANGUAGE", "de")
                .output()
                .unwrap();
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("1 passed"), "in German: {said}");
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        let de = |en: &'static str| {
            let de = olo_kit::words::tr(en);
            assert_ne!(de, en, "no German for “{en}”: no German catalog in Olo's data?");
            de
        };
        let made = |title: &str, kind: &str, data: Value| {
            let k = olo_armada_proto::pin_kinds::kind(kind).unwrap();
            let mut pinned = pin(title, title, true, k.expand(&data).unwrap(), data, 1);
            pinned.kind = Some(kind.into());
            pinned
        };
        let pins = vec![
            made("One", "decision", serde_json::json!({ "questions": [{ "question": "Recommended", "choices": ["Stripe", "Adyen"], "recommended": "Stripe" }] })),
            made("Several", "decision", serde_json::json!({ "questions": [
                { "id": "eu-cards", "question": "Stripe or Adyen?", "choices": ["Stripe", "Adyen"], "answer": "Adyen" },
                { "question": "Ship it?", "why": "Decided", "choices": ["Yes", "No"] },
            ] })),
            made("Plan", "tracker", serde_json::json!({ "groups": [{ "title": "Week", "items": [{ "text": "A", "state": "done" }, { "text": "B" }, { "text": "C", "state": "skipped" }] }] })),
            made("Team", "team", serde_json::json!({ "blocked": [{ "name": "kim" }], "working": [{ "name": "Working", "role": "Done" }] })),
            made("Rollout", "plan", serde_json::json!({ "summary": "Approve", "steps": [{ "text": "Running" }] })),
            made("Deploy", "job", serde_json::json!({ "id": "7f3a2c", "name": "deploy-eu", "state": "running" })),
            pin("Press", "Press", false, serde_json::json!({ "type": "button", "label": "Approve", "words": "app" }), Value::Null, 1),
            pin(
                "Hand",
                "Hand",
                true,
                serde_json::json!({ "type": "column", "children": [
                    { "type": "facts", "words": "app", "rows": "{{rows}}" },
                    { "type": "grid", "columns": [{ "title": "Question" }], "rows": [{ "cells": ["x"] }] },
                ] }),
                serde_json::json!({ "rows": [{ "key": "Recommended", "value": "data" }] }),
                1,
            ),
        ];
        let dir = host_dir("pin-words-de");
        let sock = dir.join("d.sock");
        let (asked, _) = pins_host(&sock, Vec::new(), 0);
        let conn = conn_to(&sock);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1500.0, 3600.0), move |cx| on_pins(pins.clone(), Some(conn.clone()), cx));
        let nodes = until_nodes(&window, "the pins drawn", |nodes| ["One", "Several", "Plan", "Hand", "Team", "Rollout", "Deploy", "Press"].iter().all(|t| !named(nodes, "Group", t).is_empty()));
        let has = |role: &str, name: &str| !named(&nodes, role, name).is_empty();
        let said = |name: &str| nodes.iter().any(|n| n.name.as_deref() == Some(name));
        // (The kinds' own words, in German.)
        let (recommended, decided) = (de("Recommended"), de("Decided"));
        assert!(has("Row", &format!("{recommended}: Stripe")), "one question's recommendation");
        assert!(has("Row", &format!("{decided}: Adyen")), "an answered question's answer");
        for title in [de("Question"), de("Why"), recommended] {
            assert!(has("ColumnHeader", title), "the table's title “{title}”");
        }
        // (Done and skipped of all, and the skipped said, as its steps' own bar counts.)
        let count = olo_kit::tr!("{} of {} done, {} skipped", 2, 3, 1);
        let bars: Vec<_> = nodes.iter().filter(|n| n.role == "ProgressBar").filter_map(|n| n.value.clone()).collect();
        assert!(count != "2 of 3 done, 1 skipped" && bars.iter().filter(|b| **b == count).count() == 2, "the tracker's bar and its steps', alike in German: {bars:?}");
        // (Data, never: though the catalog has it.)
        assert!(said("Recommended") && said("Decided"), "a question or a why the catalog has, said as the agent wrote it");
        assert!(has("Row", "Recommended: data"), "facts bound whole");
        assert!(has("ColumnHeader", "Question"), "an unmarked grid's title");
        // (A team's states, its sections' titles; a member named as a state, and a role,
        // said as written.)
        for title in [de("Blocked"), de("Working")] {
            assert!(has("DisclosureTriangle", title), "the team's section “{title}”");
        }
        assert!(nodes.iter().any(|n| n.role != "DisclosureTriangle" && n.name.as_deref() == Some("Working")) && said("Done"), "a member's name and role as the lead wrote them");
        // (Answered: its buttons gone; the other's there.)
        assert_eq!((named(&nodes, "Button", "Adyen").len(), named(&nodes, "Button", "Yes").len()), (1, 1), "the answered question's buttons");
        // (A plan's and a job's own words, in German; their data as written.)
        let in_pin = |title: &str, role: &str, name: &str| {
            let group = named(&nodes, "Group", title)[0];
            named(&nodes, role, name).into_iter().find(|n| inside(n, group)).cloned()
        };
        assert!(in_pin("Rollout", "Button", de("Ask for Changes")).is_some() && in_pin("Deploy", "Button", de("Stop")).is_some(), "a plan's or a job's button in English");
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some(de("Running")) && inside(n, named(&nodes, "Group", "Deploy")[0])), "the job's state in English");
        let rollout = named(&nodes, "Group", "Rollout")[0];
        assert!(["Approve", "Running"].iter().all(|w| nodes.iter().any(|n| n.name.as_deref() == Some(*w) && inside(n, rollout))), "a plan's summary or step, data, translated");
        // (Pressed in German: told as the view writes it.)
        for title in ["Rollout", "Press"] {
            let button = in_pin(title, "Button", de("Approve")).unwrap_or_else(|| panic!("{title}'s Approve in German"));
            let at = point(px(button.x + button.width / 2.0), px(button.y + button.height / 2.0));
            ask(&window, move |_, cx| cx.headless_click(at));
        }
        let mut told = Vec::new();
        while told.len() < 2 {
            match asked.recv_timeout(WAIT).expect("both presses sent") {
                Request::PinAction { name, action, .. } => told.push((name, action)),
                _ => continue,
            }
        }
        told.sort();
        assert_eq!(told, [("Press".to_owned(), "Approve".to_owned()), ("Rollout".to_owned(), "approve".to_owned())], "a press told in the person's words");
        window.close();
    }

    /// A narrow pin says only what it has under its titles, and keeps its titles read: a
    /// decision's table, folded, titles a question's why and recommendation only where it
    /// has them and says its answer key over value, as its cells are; a section's long
    /// count goes under its long title, a short one stays beside. (Faults: "Why" and
    /// "Recommended" over nothing; "Decided" beside its value, set off from the cells'
    /// titles; a long count leaving a long title "Th…".)
    #[test]
    fn a_narrow_pin_titles_only_what_it_has_and_keeps_its_titles_read() {
        let _lint = olo_kit::lint::Lint::new();
        let made = |title: &str, kind: &str, data: Value| {
            let k = olo_armada_proto::pin_kinds::kind(kind).unwrap();
            let mut pinned = pin(title, title, true, k.expand(&data).unwrap(), data, 1);
            pinned.kind = Some(kind.into());
            pinned
        };
        const LONG: &str = "The ledgers of every region in Europe, the Middle East and Africa";
        let pins = vec![
            made("Choices", "decision", serde_json::json!({ "questions": [
                { "question": "Stripe or Adyen?", "why": "b-api waits on it.", "choices": ["Stripe", "Adyen"], "recommended": "Stripe" },
                { "question": "What should the plan be called?", "choices": ["Team", "Pro"], "answer": "Team" },
            ] })),
            made("Ledgers", "tracker", serde_json::json!({ "groups": [
                { "id": "emea", "title": LONG, "count": "12 open, 3 waiting on the processor", "items": [{ "text": "Compare" }] },
                { "id": "us", "title": "US", "count": "2 open", "items": [{ "text": "Reconcile" }] },
            ] })),
        ];
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", crate::MIN_WIDTH, 1200.0), move |cx| on_pins(pins.clone(), None, cx));
        let nodes = until_nodes(&window, "the pins", |nodes| !named(nodes, "Row", "Decided: Team").is_empty() && !named(nodes, "Label", "2 open").is_empty());
        assert!(named(&nodes, "ColumnHeader", "Why").is_empty(), "the decisions' table isn't folded at {}", crate::MIN_WIDTH);
        assert_eq!((named(&nodes, "Label", "Why").len(), named(&nodes, "Label", "Recommended").len()), (1, 1), "a title over nothing");
        let (decided, team) = (named(&nodes, "Label", "Decided")[0], named(&nodes, "Label", "Team")[0]);
        assert!(decided.y + decided.height <= team.y + 0.5 && (decided.x - team.x).abs() < 0.5, "the answer beside “Decided”: {decided:?} {team:?}");
        let under = |title: &str, count: &str| {
            let (heading, count) = (named(&nodes, "DisclosureTriangle", title)[0], named(&nodes, "Label", count)[0]);
            count.y >= heading.y + heading.height - 0.5
        };
        assert!(under(LONG, "12 open, 3 waiting on the processor"), "a long count beside a long title");
        assert!(!under("US", "2 open"), "a short count under its title");
        window.close();
    }

    /// A facts block's widest key, set right in the keys' column, starts where the text above
    /// it starts, whole, at 1×, 1.5× and 2×: within a device pixel of it, as a key cut short
    /// starts further in. (Faults: every facts block's keys a point in from the pin's other
    /// blocks; the widest cut at a hair where its column lost that point.)
    /// A list whose items are longer than a line keeps them apart, as steps do: each wraps,
    /// and the next stands apart from it, never run on as one paragraph; in every look and
    /// scale. (Fault: a plan's long risks two points apart, the app's layout check finding
    /// them crowded at every width the gallery drew them.)
    #[test]
    fn a_lists_long_items_stand_apart() {
        let mut lint = olo_kit::lint::Lint::new();
        let long = |what: &str| format!("{what}: a risk long enough to wrap onto a second line in a pin of a column's width");
        let view = serde_json::json!({ "type": "column", "children": [{ "type": "list", "items": [long("One"), long("Two"), long("Three")] }] });
        let pins = vec![pin("risks", "Risks", false, view, Value::Null, 1)];
        let found = lint.window(&WindowOptions::new("Olo Agent Armada", 760.0, 760.0), move |cx| on_pins(pins.clone(), None, cx));
        let crowded: Vec<String> = found.iter().filter(|f| f.kind == "crowded").map(|f| f.to_string()).collect();
        assert!(crowded.is_empty(), "{crowded:#?}");
    }

    #[test]
    fn a_facts_widest_key_starts_where_the_pins_blocks_start_and_is_whole() {
        let _lint = olo_kit::lint::Lint::new();
        let view = serde_json::json!({ "type": "column", "children": [
            { "type": "text", "text": "What shipped" },
            { "type": "facts", "rows": [{ "key": "Region", "value": "EU" }, { "key": "Last deployed by", "value": "kim" }, { "key": "Rollback", "value": "One command" }] }] });
        let pinned = pin("deploy", "Deploy", false, view, Value::Null, 1);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 760.0, 600.0), move |cx| on_pins(vec![pinned.clone()], None, cx));
        for scale in [1.0f32, 1.5, 2.0] {
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |_, cx| {
                cx.set_headless_scale(scale);
                cx.scale_factor() == scale
            }) {
                assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                std::thread::sleep(Duration::from_millis(20));
            }
            let nodes = until_nodes(&window, "the facts", |nodes| !named(nodes, "Label", "Last deployed by").is_empty());
            let (above, key) = (named(&nodes, "Label", "What shipped")[0], named(&nodes, "Label", "Last deployed by")[0]);
            assert!((key.x - above.x).abs() < 0.99 / scale, "{scale}×: the widest key starts at {}, the text above at {}", key.x, above.x);
        }
        window.close();
    }

    /// What an agent reads of the new blocks, as `olo ui` gives it: a step's state by its
    /// word (never a colour), the bar's count, a section's title and whether it is open, a
    /// callout's words, a time's exact moment and each fact as a pair. (Faults: an agent
    /// that can't tell a failed step from a done one, or reads half a fact.)
    #[test]
    fn an_agent_reads_each_new_block_in_words() {
        let _lint = olo_kit::lint::Lint::new();
        let pins: Vec<PinInfo> = gallery().into_iter().filter(|(b, _)| ["section", "steps", "callout", "time", "facts"].contains(&b.as_str())).flat_map(|(_, p)| p).filter(|p| p.name.ends_with("-typical")).collect();
        assert_eq!(pins.len(), 5);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1500.0, 2400.0), move |cx| on_pins(pins.clone(), None, cx));
        let nodes = until_nodes(&window, "the pins drawn", |nodes| !named(nodes, "Group", "Deploy").is_empty());
        let status = |word: &str| nodes.iter().filter(|n| n.role == "Status" && n.name.as_deref() == Some(word)).count();
        // (Release 0.9's seven steps, and Standup's two under its open section.)
        assert_eq!((status("Done"), status("Doing"), status("Blocked"), status("To do"), status("Skipped"), status("Failed")), (2, 2, 2, 1, 1, 1));
        let bar = nodes.iter().find(|n| n.role == "ProgressBar" && n.name.as_deref() == Some("Release checklist")).expect("the steps' bar");
        assert_eq!(bar.value.as_deref(), Some("3 of 7 done, 1 skipped"));
        let latch = |title: &str| named(&nodes, "DisclosureTriangle", title).first().map(|n| n.checked).unwrap_or_else(|| panic!("the section {title}"));
        // (Its fold kept as the person left it over how it starts; nested sections too.)
        assert_eq!((latch("Done since yesterday"), latch("Doing"), latch("Notes"), latch("Later")), (Some(true), Some(true), Some(false), Some(false)));
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("Checkout page behind a flag")), "an open section's children");
        assert!(!nodes.iter().any(|n| n.name.as_deref() == Some("Refund findings")), "a folded section's children aren't drawn");
        assert!(nodes.iter().any(|n| n.role == "Row" && n.name.as_deref() == Some("Rollback: One command: oa job run rollback")), "a fact as its pair");
        assert!(named(&nodes, "Status", "Build failed").iter().any(|n| n.value.as_deref().is_some_and(|w| w.contains("ran out of disk"))), "a callout's title and words");
        let backup = nodes.iter().find(|n| n.role == "Label" && n.name.as_deref() == Some("5 h ago")).expect("a time in words");
        assert!(backup.value.as_deref().is_some_and(|v| v.chars().any(|c| c.is_ascii_digit()) && v.contains(':')), "its exact time to agents: {:?}", backup.value);
        let deploy = named(&nodes, "Group", "Deploy")[0];
        assert!(nodes.iter().filter(|n| n.role == "Row" && inside(n, deploy)).count() == 8, "each fact a row");
        window.close();
    }

    /// A section a person folds goes to a host that keeps a section's fold, by its id and
    /// nothing else; on an older host (which would fold the whole pin) it is kept in the
    /// window, and nothing is sent. (Faults: the whole Standup pin folded on an older host,
    /// and every app's fold of a section lost.)
    #[test]
    fn a_sections_fold_goes_to_a_host_that_keeps_it_and_stays_in_the_window_where_it_cant() {
        let _lint = olo_kit::lint::Lint::new();
        let standup = gallery().into_iter().find(|(b, _)| b == "section").unwrap().1.into_iter().find(|p| p.name == "section-typical").unwrap();
        for level in [olo_armada_proto::PINS_SECTION_FOLDS, olo_armada_proto::PINS_FOLD] {
            let dir = host_dir("pin-section-fold");
            let sock = dir.join("d.sock");
            let (asked, _) = pins_host(&sock, Vec::new(), 0);
            let conn = conn_to(&sock);
            let shown = vec![standup.clone()];
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 760.0), move |cx| {
                let mut app = on_pins(shown.clone(), Some(conn.clone()), cx);
                let mut status = crate::projects::test_host::status(true);
                status.pins = level;
                app.status = Some(status);
                app
            });
            let doing = |nodes: &[UiNode]| named(nodes, "DisclosureTriangle", "Doing").first().map(|n| (*n).clone());
            let nodes = until_nodes(&window, "Standup drawn", |nodes| doing(nodes).is_some_and(|n| n.checked == Some(true)));
            let latch = doing(&nodes).unwrap();
            let at = point(px(latch.x + latch.width / 2.0), px(latch.y + latch.height / 2.0));
            ask(&window, move |_, cx| cx.headless_click(at));
            let nodes = until_nodes(&window, "Doing folded", |nodes| doing(nodes).is_some_and(|n| n.checked == Some(false)));
            assert!(!nodes.iter().any(|n| n.name.as_deref() == Some("Billing endpoints")), "{level}: a folded section's steps drawn");
            assert!(named(&nodes, "DisclosureTriangle", "Done since yesterday").first().is_some_and(|n| n.checked == Some(true)), "{level}: another section folded with it");
            let folds: Vec<Request> = std::iter::from_fn(|| asked.recv_timeout(Duration::from_millis(if level == olo_armada_proto::PINS_FOLD { 600 } else { WAIT.as_millis() as u64 })).ok())
                .filter(|r| matches!(r, Request::PinFold { .. }))
                .take(1)
                .collect();
            if level == olo_armada_proto::PINS_FOLD {
                assert!(folds.is_empty(), "an older host was sent a fold: {folds:?}");
            } else {
                assert!(
                    matches!(&folds[..], [Request::PinFold { names, fold: Some(true), ids, .. }] if *names == ["section-typical"] && *ids == ["doing"]),
                    "the host is told the section by its id: {folds:?}"
                );
            }
            window.close();
        }
    }

    /// The pin `pinned(at)` makes shown first at a time far off and waited for (`drawn` said),
    /// then given again as a host's push gives it, its time read on the window's own looper
    /// as 50 seconds ago: `now` said, then `later` ten seconds on, with nothing else drawn
    /// again. (Nothing in it waits on how fast a window opens: at 55 seconds old from the
    /// test's own clock, a window slower than five seconds to draw never said "just now".)
    fn follows_the_clock(pinned: impl Fn(i64) -> PinInfo + Send + Sync + 'static, drawn: &str, now: &str, later: &str) {
        let pinned = std::sync::Arc::new(pinned);
        let first = pinned(olo_kit::when::now() * 1000 - 5 * 3600 * 1000);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 760.0), move |cx| on_pins(vec![first.clone()], None, cx));
        let said = |nodes: &[UiNode], words: &str| nodes.iter().any(|n| n.role == "Label" && n.name.as_deref() == Some(words));
        until_nodes(&window, drawn, |nodes| said(nodes, drawn));
        let again = pinned.clone();
        ask(&window, move |app, cx| {
            app.pins_came(vec![again(olo_kit::when::now() * 1000 - 50_000)], cx);
            cx.invalidate();
        });
        until_nodes(&window, now, |nodes| said(nodes, now));
        // (Its turn comes ten seconds on: waited for longer than that, with room.)
        let until = std::time::Instant::now() + Duration::from_secs(40);
        loop {
            ask(&window, |_, _| ());
            let nodes = olo_kit::lint::nodes(&window);
            if said(&nodes, later) {
                break;
            }
            assert!(std::time::Instant::now() < until, "{later}: {:?}", nodes.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(50));
        }
        window.close();
    }

    /// A time's words follow the clock by themselves: "just now", then "1 min ago" with
    /// nothing else drawn again. (Fault: a time in a pin that stays "just now" until
    /// something else redraws the tab, as Agent Screens' did before `olo_kit::ago`.)
    #[test]
    fn a_times_words_follow_the_clock_by_themselves() {
        let _lint = olo_kit::lint::Lint::new();
        follows_the_clock(|at| pin("deploy", "Deploy", false, serde_json::json!({ "type": "time", "label": "Last deploy", "at": at }), Value::Null, 1), "5 h ago", "just now", "1 min ago");
    }

    /// A pin's foot says its age as the clock moves, by itself: "b-x · just now", then a
    /// minute on "b-x · 1 min ago". (Fault: a foot said once, as the tab was drawn, that
    /// read "4 min ago" for as long as nothing else drew the tab.)
    #[test]
    fn a_pins_foot_follows_the_clock_by_itself() {
        let _lint = olo_kit::lint::Lint::new();
        follows_the_clock(|at| pin("deploy", "Deploy", false, serde_json::json!({ "type": "text", "text": "Shipped to staging" }), Value::Null, at), "b-x · 5 h ago", "b-x · just now", "b-x · 1 min ago");
    }

    /// A step's words are never wrapped to make room for who and when, its detail is never
    /// narrowed by them, and the clock never moves a step: in the narrowest column and wider,
    /// at 1×, 1.5× and 2×, words that fit their line alone keep it (who and when under them
    /// where both don't fit); where who and when stand beside, a detail that fits the step's
    /// line is one line, under both; and two steps alike, half an hour and two hours old,
    /// have one shape. (Faults: "Run the upgrade on the test desktop" wrapped in two beside
    /// "qa · 4 min ago"; "Short" with a long handle beside it, its detail wrapped four and
    /// five lines deep in the width the handle left under it; a step whose who and when
    /// moved from under its words to beside them as its minutes became hours.)
    #[test]
    fn a_steps_words_keep_their_line_and_the_clock_never_moves_a_step() {
        let _lint = olo_kit::lint::Lint::new();
        let now = olo_kit::when::now() * 1000;
        // (Ages nowhere near a unit's turn, and their labels found by who and unit: whatever
        // minute it is by the time each window is drawn.)
        let (half_hour, two_hours) = (now - 30 * 60 * 1000, now - 2 * 3600 * 1000);
        let whos = ["qa", "b-api", "b-research", "deploy-watch", "release-bot-7"];
        let (long_who, detail) = ("a-very-long-handle-for-an-agent-that-says-who-it-is", "Waits for the person who owns the old store to say it can go");
        let mut items = vec![
            serde_json::json!({ "text": "Tests", "state": "done" }),
            serde_json::json!({ "text": "Run the upgrade on the desktop", "state": "doing", "who": "qa", "since": now - 4 * 60 * 1000 }),
            serde_json::json!({ "text": "Short", "state": "blocked", "who": long_who, "detail": detail }),
        ];
        for who in whos {
            for since in [half_hour, two_hours] {
                items.push(serde_json::json!({ "text": "Build the release in a container", "state": "doing", "who": who, "since": since }));
            }
        }
        let view = serde_json::json!({ "type": "steps", "bar": false, "items": items });
        let detail_w = f32::from(style::text_width(SharedString::from(detail), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
        // (How often, at each scale, who and when stood beside "Short" with room for its
        // detail on the step's line: the case this test is for, met at every scale.)
        let mut detail_met = [0usize; 3];
        for width in [crate::MIN_WIDTH, 560.0, 760.0, 1060.0] {
            let pinned = pin("release", "Release", false, view.clone(), Value::Null, now);
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", width, 1600.0), move |cx| on_pins(vec![pinned.clone()], None, cx));
            for (at_scale, scale) in [1.0f32, 1.5, 2.0].into_iter().enumerate() {
                let until = std::time::Instant::now() + WAIT;
                while !ask(&window, move |_, cx| {
                    cx.set_headless_scale(scale);
                    cx.scale_factor() == scale
                }) {
                    assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                    std::thread::sleep(Duration::from_millis(20));
                }
                let nodes = until_nodes(&window, "the steps", |nodes| nodes.iter().filter(|n| n.name.as_deref() == Some("Build the release in a container")).count() == 2 * whos.len());
                let words = |text: &str| nodes.iter().filter(|n| n.role != "Group" && n.name.as_deref() == Some(text)).collect::<Vec<_>>();
                let labelled = |who: &str, unit: &str| {
                    nodes
                        .iter()
                        .find(|n| n.role == "Label" && n.name.as_deref().is_some_and(|t| t.starts_with(&format!("{who} · ")) && t.ends_with(unit)))
                        .unwrap_or_else(|| panic!("{width}, {scale}×: “{who} · …{unit}”"))
                };
                let one_line = words("Tests")[0].height;
                // (Beside: on its words' first line, at their right; else under them.)
                let beside = |w: &UiNode, meta: &UiNode| meta.y < w.y + one_line / 2.0 && meta.x >= w.x + w.width - 0.5;
                // (In lines: a node's height is where its edges fall on the device's pixels,
                // a point more or less as it stands lower or higher; and a line with
                // descenders, "upgrade", a point taller.)
                let lines = |n: &UiNode| (n.height / one_line).round();
                let upgrade = words("Run the upgrade on the desktop")[0];
                assert_eq!(lines(upgrade), 1.0, "{width}, {scale}×: the upgrade's words wrapped ({} tall, a line {one_line})", upgrade.height);
                let qa = labelled("qa", " min ago");
                assert!(beside(upgrade, qa) || qa.y >= upgrade.y + upgrade.height - 0.5, "{width}, {scale}×: qa's who and when neither beside the words nor under them");
                let (short, handle) = (words("Short")[0], words(long_who)[0]);
                if beside(short, handle) && detail_w <= handle.x + handle.width - short.x - 1.0 {
                    detail_met[at_scale] += 1;
                    let under = words(detail)[0];
                    assert_eq!(lines(under), 1.0, "{width}, {scale}×: Short's detail wrapped beside its who and when ({} tall, a line {one_line})", under.height);
                }
                let builds = words("Build the release in a container");
                for (i, who) in whos.iter().enumerate() {
                    let (a, b) = (builds[2 * i], builds[2 * i + 1]);
                    let (ma, mb) = (labelled(who, " min ago"), labelled(who, " h ago"));
                    assert_eq!(beside(a, ma), beside(b, mb), "{width}, {scale}×: {who}'s steps at half an hour and two hours have two shapes");
                    assert_eq!(lines(a), lines(b), "{width}, {scale}×: {who}'s words {} and {} tall", a.height, b.height);
                }
            }
            window.close();
        }
        assert!(detail_met.iter().all(|n| *n > 0), "who and when beside “Short” with room for its detail, at 1×, 1.5× and 2×: {detail_met:?}");
    }
}
