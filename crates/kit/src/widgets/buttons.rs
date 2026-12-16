//! BeOS's push button, check box and radio button: bevels and gradients
//! on device pixels, the label's capitals centred, pushed in by a line
//! while held.

use std::rc::Rc;

use olo_interface::{Bounds, ClickEvent, Element, FontWeight, IntoElement, Painter, ParentElement as _, Pixels, SharedString, Styled as _, WindowCx, div, fill, point, px, size};
use olo_kit_base::metrics as m;

use super::control::{ControlState, control};
use crate::{style, theme};

// The radio's circular bevel is one point wider than a checkbox (its
// label starts where a check box's does all the same:
// `RadioButton::LABEL_INSET`).
const RADIO_WIDTH: f32 = 13.0;

fn described(mark: impl IntoElement, width: f32, text: impl Into<SharedString>) -> Element {
    described_at(mark, width + m::MARK_GAP, text)
}

fn described_at(mark: impl IntoElement, inset: f32, text: impl Into<SharedString>) -> Element {
    div().flex().flex_col().child(mark).child(div().pl(px(inset)).child(super::StringView::new(text).dim(true).wrap(true))).into_element()
}

/// As [`described`], in a note's small words: for a window whose notes
/// under its lines are so. Under a mark that can't be chosen
/// (`enabled` false) the note is as dim as its label is: left as it was,
/// it stood out over the label it explains (a reviewer's, of Rex's Host
/// window).
fn noted(mark: impl IntoElement, width: f32, text: impl Into<SharedString>, enabled: bool) -> Element {
    let mut note = super::StringView::new(text).size(style::SMALL_SIZE).dim(true).wrap(true);
    if !enabled {
        note = note.color(style::disabled_text(&theme::palette()));
    }
    div().flex().flex_col().child(mark).child(div().pl(px(width + m::MARK_GAP)).child(note)).into_element()
}

/// A small button's height (`Button::small`).
pub const SMALL_BUTTON_HEIGHT: f32 = m::SMALL_BUTTON_HEIGHT;

type Handler = Rc<dyn Fn(&ClickEvent, &mut WindowCx)>;

/// How far the default button's ring is drawn outside its face, each
/// side. A default button keeps that room beside it in its row (its
/// layout's margins), so it lines up by its ring: at a column's right
/// edge the ring is flush with the edge, not 3 points past it ("Place
/// the default button by its ring, not its face … fix it once in the
/// desktop's button": both looks at Preferences' alerts, 2026-11-24;
/// the Weather's Ask, Rex's Apply and Put Back, 2026-11-24 to 27). Above
/// and under it the ring reaches past the row, as a window's foot keeps
/// room for (`alert`'s).
pub const DEFAULT_RING: f32 = 3.0;

#[derive(Clone, Hash, PartialEq)]
enum ButtonMark {
    Check,
    Emoji(SharedString),
}

/// BButton: a bevelled push button. The default one sits in a recessed
/// ring (drawn outside its bounds, so a row of buttons stays aligned).
pub struct Button {
    mark: Option<ButtonMark>,
    id: SharedString,
    label: SharedString,
    default: bool,
    pushed: bool,
    small: bool,
    enabled: bool,
    min_width: f32,
    /// Working on what it started (`Button::working`): how far, if known.
    working: Option<Option<f32>>,
    /// It opens a menu (`Button::menu`).
    menu: bool,
    /// As tall as what it stands beside (`Button::height`).
    height: Option<f32>,
    /// What it does, said when the pointer rests on it (`Button::tip`).
    tip: Option<SharedString>,
    /// The size of the text beside it, whose baseline its label stands on (`Button::beside`).
    beside: Option<f32>,
    /// The widest it may be (`Button::max_width`).
    max_width: Option<f32>,
    on_click: Option<Handler>,
}

/// How much wider a button is that opens a menu: its triangle and the
/// room before it.
pub const MENU_MARK_ROOM: f32 = 14.0;

/// Whether a button that opens a menu is held down by the menu it opened,
/// kept with its element (its drawing and its click both read it).
#[derive(Default)]
struct MenuHeld(Rc<std::cell::Cell<bool>>);

impl Button {
    /// Where a push button's label stands, its baseline, below the button's top, at `scale`:
    /// for one [`m::CONTROL_HEIGHT`] tall with a label of the plain size, its top on a device
    /// pixel, as the layout puts every node. Its capitals centred, on the nearest device
    /// pixel, as it is drawn.
    pub fn label_line(scale: f32) -> f32 {
        ((m::CONTROL_HEIGHT / 2.0 + style::PLAIN_SIZE * style::CAP_HEIGHT / 2.0) * scale).round() / scale
    }

    /// How far below the top of a row of push buttons a paragraph of `size`-point words in
    /// `font` is set for its first line to stand on their labels' line ([`Button::label_line`];
    /// the paragraph's, [`style::paragraph_baseline`]), at `scale`: a whole number of device
    /// pixels, so the layout, which rounds every node's place to a device pixel, keeps it
    /// exactly whatever the row's top. (Lowered by points, the words' top was rounded on its
    /// own, and they stood a device pixel above the labels in any row whose top the rounding
    /// took down: at 1×, a row on a whole pixel, 2026-12-08.) None where the words' line is
    /// already lower: a grid's row in an Armada pin.
    pub fn words_drop(text_system: &olo_interface::WindowTextSystem, scale: f32, size: f32, font: olo_interface::Font) -> f32 {
        let line = f32::from(style::paragraph_baseline_with(text_system, scale, px(0.0), size * style::LINE_HEIGHT, size, font));
        ((Self::label_line(scale) - line) * scale).round().max(0.0) / scale
    }

    pub fn new(label: impl Into<SharedString>) -> Button {
        let label = crate::words::ellipsis(crate::words::of(label));
        Button {
            id: label.clone(),
            label,
            mark: None,
            default: false,
            pushed: false,
            small: false,
            enabled: true,
            min_width: m::BUTTON_MIN_WIDTH,
            working: None,
            menu: false,
            height: None,
            tip: None,
            beside: None,
            max_width: None,
            on_click: None,
        }
    }

    /// No wider than `w` points: a label longer than that leaves is cut to fit it, with an
    /// ellipsis, and said whole in its tip (where it has none of its own) and to agents.
    /// For a button whose label isn't the app's own words and whose room is fixed (a cell
    /// of an agent's pin), where a button as wide as its label would run out of it.
    pub fn max_width(mut self, w: f32) -> Self {
        self.max_width = Some(w);
        self
    }

    /// Its label on the baseline of the text of `size` points beside it in its row (centred
    /// in the same height), its box moved to put it there: by whole device pixels, two
    /// points at most for a small one beside plain text. A small button's words are raised
    /// over its middle (`small_lift`) and smaller than the plain text beside them, so in a
    /// line of text and controls, centred, they stood a pixel or two above that text's
    /// (Armada's one-line agent heading, its Stop beside the agent's facts: the layout
    /// review's "near-level"). Where the row has the room under it (a short window's
    /// heading has its card's).
    pub fn beside(mut self, size: f32) -> Self {
        self.beside = Some(size);
        self
    }

    /// A tip saying `text`, once the pointer has rested on it: what a
    /// button under a list does to the row chosen, where its two words
    /// can't say it all (Rex's Stop Screen: "Ends what runs on it. The
    /// screen is kept, stopped."). It shows whether the button can be
    /// pressed or not, as a check box's does.
    pub fn tip(mut self, text: impl Into<SharedString>) -> Self {
        self.tip = Some(crate::words::of(text));
        self
    }

    /// Its id, when two buttons share a label.
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    pub fn default(mut self, on: bool) -> Self {
        self.default = on;
        self
    }

    /// Drawn held down: the chosen one of a set of tool buttons.
    pub fn pushed(mut self, on: bool) -> Self {
        self.pushed = on;
        self
    }

    /// It opens a menu: a triangle pointing down after its label, as a
    /// pop-up's and the filter bar's have, so it doesn't look like it
    /// does what it says at once (Opus's look at Passwords' New for an SSH
    /// key, 2026-11-24: "Nobody will expect a menu from New"); the button
    /// `MENU_MARK_ROOM` wider for it, and held down while its menu is
    /// open where its click says so (`pushed`).
    pub fn menu(mut self) -> Self {
        self.menu = true;
        self
    }

    /// As tall as the thing it stands beside and acts on, where that
    /// isn't a control's height (a sunken well whose frame is in device
    /// pixels, so 24 to 26 points by the scale: Rex's error banner, whose
    /// Try Again at a control's height stood stepped against its
    /// detail's well, Gemini 4 Neon's look, 2026-11-26). Never shorter
    /// than a small button.
    pub fn height(mut self, h: f32) -> Self {
        self.height = Some(h.max(SMALL_BUTTON_HEIGHT));
        self
    }

    /// Smaller, in the small font, for actions inside something dense.
    pub fn small(mut self) -> Self {
        self.small = true;
        self.min_width = self.min_width.min(48.0);
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn min_width(mut self, w: f32) -> Self {
        self.min_width = w;
        self
    }

    /// Preview the mark chosen for a window on the button's own face.
    pub fn window_emoji(mut self, sequence: impl Into<SharedString>) -> Self {
        self.mark = Some(ButtonMark::Emoji(sequence.into()));
        self
    }

    /// A check before the label, as on the selected menu item.
    pub fn checked(mut self, checked: bool) -> Self {
        self.mark = checked.then_some(ButtonMark::Check);
        self
    }

    /// Width of the button with its whole label, including a menu mark.
    /// This excludes the default ring and ignores any cap from `max_width`.
    pub fn natural_width(&self) -> f32 {
        let mark = self.mark.as_ref().map_or(0., |_| crate::window_emoji::ADVANCE);
        measured_width(self.label.clone(), self.small, self.min_width - mark, self.menu) + mark
    }

    /// Working on the job it started, its progress shown on itself while
    /// it can't be pressed again: its face the status bar's sunken well,
    /// filled to `done` (0–1) as the job goes, its label over it (light on
    /// what's filled, dark on the rest); with `None` (how far isn't known)
    /// a band sweeping across it. Only for a job expected to take five
    /// seconds or more (an export, an install, a download), never a quick
    /// one: a flash of a meter says nothing. Agents read it as a button
    /// not enabled, its value how far ("42%", or "Working").
    pub fn working(mut self, done: Option<f32>) -> Self {
        self.working = Some(done);
        self.enabled = false;
        self
    }

    /// Takes a click. (Where the button is, for a menu to open under
    /// it: `WindowCx::listener_bounds`.)
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut WindowCx) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

/// A button's width for `label` (on the two-point grid), in the
/// language its button shows it in (`Button::new` looks a literal up: so
/// does this, or buttons sized to match were sized for their English).
pub fn button_width(label: &str, small: bool) -> f32 {
    button_width_shown(crate::words::of_text(label), small)
}

/// A button's width for words already in the language shown (a count's
/// sentence, a `tr!`'s): measured as `Button::new` shows words made at
/// run time, as they are, never looked up again as [`button_width`]
/// looks up its label.
pub fn button_width_of(words: impl Into<SharedString>, small: bool) -> f32 {
    button_width_shown(crate::words::ellipsis(words.into()), small)
}

fn button_width_shown(label: SharedString, small: bool) -> f32 {
    measured_width(label, small, if small { 48.0 } else { m::BUTTON_MIN_WIDTH }, false)
}

fn measured_width(label: SharedString, small: bool, min: f32, menu: bool) -> f32 {
    let size = if small { style::DETAIL_SIZE } else { style::PLAIN_SIZE };
    let pad = if small { m::CONTROL_PAD * 0.6 } else { m::CONTROL_PAD };
    let mark = if menu { MENU_MARK_ROOM } else { 0.0 };
    let tw = f32::from(style::text_width(label, size, style::ui_font(FontWeight::NORMAL)));
    (((tw + 2.0 * pad + mark).max(min)) / 2.0).ceil() * 2.0
}

/// A check box's width for `label`, its mark and its words on one line, in
/// the language its check box shows it in (`CheckBox::new` looks a literal
/// up: so does this): for a row of them that gives way where it doesn't
/// fit, measured as the box is drawn.
pub fn check_box_width(label: &str) -> f32 {
    check_box_width_of(crate::words::of_text(label), m::MARK_GAP)
}

fn check_box_width_of(label: SharedString, gap: f32) -> f32 {
    m::MARK_SIZE + gap + f32::from(style::text_width(label, style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil()
}

impl IntoElement for Button {
    fn into_element(self) -> Element {
        let font_size = if self.small { style::DETAIL_SIZE } else { style::PLAIN_SIZE };
        let pad = if self.small { m::CONTROL_PAD * 0.6 } else { m::CONTROL_PAD };
        let natural = self.natural_width();
        // (Held to its room on the two-point grid, its label cut where it then doesn't fit.)
        let w = self.max_width.map_or(natural, |most| natural.min(((most / 2.0).floor() * 2.0).max(2.0 * pad + 12.0)));
        let cut = w < natural && !self.menu;
        let h = self.height.unwrap_or(if self.small { SMALL_BUTTON_HEIGHT } else { m::CONTROL_HEIGHT });
        let (label, default, pushed, working, menu, beside) = (self.label.clone(), self.default, self.pushed, self.working, self.menu, self.beside);
        let mark = self.mark.clone();
        let mut c = control(self.id.clone(), w, h, move |g, r, s| {
            // (The box moved by the difference between two baselines on the pixels: whole
            // device pixels, so it is still on them, its label lifted as much there.)
            let r = match beside {
                Some(size) => {
                    let middle = r.center().y;
                    let lift = if font_size < style::PLAIN_SIZE { small_lift(g, middle, font_size) } else { px(0.0) };
                    let dy = style::baseline_at(g, middle, size) - (style::baseline_at(g, middle, font_size) - lift);
                    Bounds { origin: point(r.origin.x, r.origin.y + dy), size: r.size }
                }
                None => r,
            };
            match working {
                Some(done) => paint_working(g, r, &label, done, font_size),
                None => {
                    // (One that opens a menu is held down while the menu it
                    // opened is open: `menu::menu_button_clicked`.)
                    let held = menu && g.node_state::<MenuHeld>().0.get();
                    // (Cut, its label is fitted to the room inside its insets.)
                    let room = cut.then(|| r.size.width - px(2.0 * pad));
                    paint_button(g, r, ControlState { pressed: s.pressed || held, ..s }, &label, default, pushed, font_size, menu, room, mark.as_ref());
                }
            }
        })
        // (How far, to a thousandth: drawn again as it moves, not for
        // each tick of a job's count.)
        .look((&self.label, default, pushed, self.small, menu, working.map(|d| d.map(|f| (f.clamp(0.0, 1.0) * 1000.0).round() as u32)), beside.map(f32::to_bits), cut, &self.mark))
        .enabled(self.enabled)
        .focusable();
        // (Its meter says it can't be pressed now: not faded too. Dimmed in
        // a dark look, it dims itself, its frame kept: `paint_button`.)
        if working.is_some() || (!self.enabled && dims_itself()) {
            c = c.unfaded();
        }
        c = match working {
            Some(Some(f)) => c.agent_value("Button", self.label.clone(), format!("{:.0}%", f.clamp(0.0, 1.0) * 100.0)),
            Some(None) => c.agent_value("Button", self.label.clone(), "Working"),
            None => match &self.mark {
                Some(ButtonMark::Check) => c.agent("Button", self.label.clone(), Some(true)),
                Some(ButtonMark::Emoji(e)) => match emojis::get(e) {
                    Some(mark) => c.agent_value("Button", self.label.clone(), mark.name()),
                    None => c.agent("Button", self.label.clone(), None),
                },
                _ => c.agent("Button", self.label.clone(), None),
            },
        };
        if default {
            c = c.default_key();
        }
        if let Some(f) = self.on_click {
            c = c.on_click(move |event, cx| {
                if menu {
                    let held = cx.node_state::<MenuHeld>().0.clone();
                    crate::menu::menu_button_clicked(cx, held);
                }
                f(event, cx)
            });
        }
        // (Cut, it is said whole where the pointer rests.)
        let tip = self.tip.or_else(|| cut.then(|| self.label.clone()));
        let element = match tip {
            Some(text) if self.enabled => c.tip(text).into_element(),
            // (What isn't enabled hears nothing of the pointer: its tip
            // is its place's, around it, as a check box's.)
            Some(text) => crate::tip::on(div().flex_shrink_0().child(c.into_element()), format!("tip-{}", self.id), text),
            None => c.into_element(),
        };
        // (The default one by its ring: `DEFAULT_RING`.)
        if default { element.mx(px(DEFAULT_RING)) } else { element }
    }
}

/// A square push button with an arrow on it, back or on: for stepping
/// through what a window shows (Calendar's days, weeks and months), set
/// in a pair. It says what it does to agents and in its tip, having no
/// words on it.
pub struct ArrowButton {
    id: SharedString,
    name: SharedString,
    back: bool,
    enabled: bool,
    on_click: Option<Handler>,
}

impl ArrowButton {
    /// The one that goes back, named `name` ("Previous Week").
    pub fn back(name: impl Into<SharedString>) -> ArrowButton {
        let name = crate::words::of(name);
        ArrowButton { id: name.clone(), name, back: true, enabled: true, on_click: None }
    }

    /// The one that goes on ("Next Week").
    pub fn on(name: impl Into<SharedString>) -> ArrowButton {
        ArrowButton { back: false, ..ArrowButton::back(name) }
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut WindowCx) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl IntoElement for ArrowButton {
    fn into_element(self) -> Element {
        let back = self.back;
        let mut c = control(self.id.clone(), m::CONTROL_HEIGHT, m::CONTROL_HEIGHT, move |g, r, s| {
            paint_button(g, r, s, "", false, false, style::PLAIN_SIZE, false, None, None);
            let p = theme::palette();
            let off = if s.pressed { style::hairline(g) } else { px(0.0) };
            let at = Bounds { origin: point(r.left() + off, r.top() + off), size: r.size };
            style::arrow(g, at, back, if s.enabled { style::c(p.control_text) } else { style::disabled_text(&p) });
        })
        .look((&self.name, back))
        .enabled(self.enabled)
        .focusable()
        .agent("Button", self.name.clone(), None);
        if let Some(f) = self.on_click {
            c = c.on_click(move |event, cx| f(event, cx));
        }
        crate::tip::on(c.into_element(), self.id, self.name)
    }
}

/// Width of the small lock button. Both positions use the same frame.
pub const LOCK_BUTTON_WIDTH: f32 = 22.0;

/// A framed lock beside small buttons aligned with plain text. Give it the
/// action as its name and tip, and the current state as its accessible value.
pub fn lock_button(id: impl Into<olo_interface::ElementId>, locked: bool) -> super::Control {
    control(id, LOCK_BUTTON_WIDTH, SMALL_BUTTON_HEIGHT, move |g, mut r, state| {
        let mid = r.center().y;
        r.origin.y += style::baseline_at(g, mid, style::PLAIN_SIZE) - style::baseline_at(g, mid, style::DETAIL_SIZE) + small_lift(g, mid, style::DETAIL_SIZE);
        button_face(g, r, state);
        let p = theme::palette();
        let ink = if !state.enabled {
            style::disabled_text(&p)
        } else if locked {
            style::c(p.control_text)
        } else {
            style::c(olo_theme::readable(p.warning, p.control_background, 4.5))
        };
        // Measure in device pixels. The body and keyhole have matching
        // parity so the keyhole stays centred at fractional scales.
        let scale = g.scale_factor();
        let t = scale.round() as i32;
        let width = 2 * (4.0 * scale).round() as i32 + t;
        let arch = (5.0 * scale).round() as i32;
        let body = (7.0 * scale).round() as i32;
        let centre = r.center();
        let off = i32::from(state.pressed);
        let x = (f32::from(centre.x) * scale - width as f32 / 2.0).round() as i32 + off;
        let y = (f32::from(centre.y) * scale - (arch + body) as f32 / 2.0).round() as i32 + off;
        let unit = |v: i32| px(v as f32 / scale);
        let mut bar = |left, top, w, h, color| style::fill_rect(g, Bounds::new(point(unit(x + left), unit(y + top)), size(unit(w), unit(h))), color);
        let inset = (1.5 * scale).round() as i32;
        bar(inset, 0, width - 2 * inset, t, ink);
        bar(inset, t, t, arch - t, ink);
        let gap = if locked { 0 } else { (2.5 * scale).round() as i32 };
        bar(width - inset - t, t, t, arch - t - gap, ink);
        bar(0, arch, width, body, ink);
        let hole = (3.0 * scale).round() as i32;
        bar((width - t) / 2, arch + (body - hole) / 2, t, hole, style::c(p.control_background));
        if state.focused {
            style::frame_rect(g, style::snap(g, r), style::c(p.keyboard_navigation));
        }
    })
    .look(locked)
    .focusable()
}

/// What a [`GlyphButton`] has on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Glyph {
    /// Add one (a session to a host, a row to a list).
    Plus,
    /// Close, or take away, what it is set against.
    Close,
    /// Put what it is set against out of the way, kept (a floating
    /// pane made small): a line at the glyph's foot, level with a
    /// close ×'s beside it.
    Minimize,
    /// Split what it is set against, side by side.
    SplitRight,
    /// Split it, one above the other.
    SplitDown,
}

/// A glyph button's size: square, lower than a small button, for a
/// pane's header or a list's heading row (22 points); its mark is
/// eleven points across at most.
pub const GLYPH_BUTTON: (f32, f32) = (18.0, 18.0);

/// A glyph button's + across: the split mark's height.
const GLYPH_PLUS: f32 = 9.0;

/// A small button that is only its mark, for an action set right
/// against what it acts on in a dense row: a pane's header (split it,
/// close it), a heading in a list (add to it). At rest the mark alone,
/// quiet, as a tab's × and a tab strip's + are (one look for those in
/// Olo, the same marks); under the pointer a push button's face, and
/// pressed as one. It says what it does to agents and in its tip. Its
/// mark is drawn in whole device pixels at every scale
/// ([`style::plus_mark`], [`style::split_mark`], [`style::close_mark`]).
/// (Rex drew four of its own at fractions of a point, blurred at 1× and
/// 1.5×; framed at rest, a row of them in each pane's header was the
/// loudest thing in the window: Opus's review, 2026-11-22.)
pub struct GlyphButton {
    id: SharedString,
    name: SharedString,
    glyph: Glyph,
    enabled: bool,
    quiet: bool,
    /// Lined up by its mark at its left (`GlyphButton::flush`).
    flush: bool,
    on_click: Option<Handler>,
}

impl GlyphButton {
    /// `name`: what it does ("New Session", "Split Right"), for agents
    /// and its tip.
    pub fn new(name: impl Into<SharedString>, glyph: Glyph) -> GlyphButton {
        let name = crate::words::of(name);
        GlyphButton { id: name.clone(), name, glyph, enabled: true, quiet: false, flush: false, on_click: None }
    }

    /// Lined up by its mark, not its face: first in a row at a content
    /// edge, its mark on the edge and its face (under the pointer) over
    /// the margin, as a [`TextButton`]'s words are. At rest only the mark
    /// is seen, and a row of them stood the mark's inset (five points for
    /// the ×) in from the edge every block above it shares (Opus's look,
    /// 2026-11-29).
    pub fn flush(mut self) -> Self {
        self.flush = true;
        self
    }

    /// Its mark fainter at rest: on something that isn't the one in use
    /// (a pane without the keyboard, whose title is quieter too: thin
    /// lines in the same colour as dimmed words read louder than the
    /// words). Under the pointer it is as any.
    pub fn quiet(mut self, on: bool) -> Self {
        self.quiet = on;
        self
    }

    /// Its own id, where several in a window do the same to different
    /// things (a + for each host).
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut WindowCx) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl IntoElement for GlyphButton {
    fn into_element(self) -> Element {
        let (glyph, quiet) = (self.glyph, self.quiet);
        let mut c = control(self.id.clone(), GLYPH_BUTTON.0, GLYPH_BUTTON.1, move |g, r, s| {
            let p = theme::palette();
            let over = s.enabled && (s.hovered || s.pressed);
            if over {
                paint_button(g, r, s, "", false, false, style::DETAIL_SIZE, false, None, None);
            }
            let ink = match (s.enabled, over) {
                (false, _) => style::disabled_text(&p),
                (true, true) => style::c(p.control_text),
                (true, false) if quiet => style::secondary_text(&p).opacity(0.7),
                (true, false) => style::secondary_text(&p),
            };
            let off = if s.pressed { style::hairline(g) } else { px(0.0) };
            let center = point(r.center().x + off, r.center().y + off);
            match glyph {
                // (A point thick, as the split mark's lines and the ×'s
                // strokes are, and as tall as the split mark: a point and
                // a half, it was two pixels at 1× beside their one, the
                // loudest of a row of them: Opus's and Neon's looks,
                // 2026-11-28. A tab strip's +, alone at its end, keeps its
                // own: `strip`.)
                Glyph::Plus => style::plus_mark(g, center, GLYPH_PLUS, 1.0, ink),
                Glyph::Close => style::close_mark(g, center, 7.0, ink),
                Glyph::Minimize => style::minimize_mark(g, center, 8.0, ink),
                Glyph::SplitRight => style::split_mark(g, center, false, ink),
                Glyph::SplitDown => style::split_mark(g, center, true, ink),
            }
        })
        .look((&self.name, glyph, quiet))
        .enabled(self.enabled)
        .agent("Button", self.name.clone(), None);
        if let Some(f) = self.on_click {
            c = c.on_click(move |event, cx| f(event, cx));
        }
        if self.flush {
            c = c.agent_inset(glyph_inset(glyph), 0.0);
        }
        let element = crate::tip::on(c.into_element(), self.id, self.name);
        if self.flush { element.ml(px(-glyph_inset(glyph))) } else { element }
    }
}

/// A button that is only its words, in the small font and the link
/// colour, underlined under the pointer: a small action beside what it
/// acts on, in a line that has no room for a push button (a box's Reset,
/// in its top line: `BBox::action`). `LABEL_ROW` tall.
pub struct LinkButton {
    id: SharedString,
    label: SharedString,
    enabled: bool,
    beside: Option<f32>,
    /// The widest it may be: wider words wrap onto more lines.
    wrap: Option<f32>,
    /// Its words' size: the detail size unless said.
    size: f32,
    /// On a paragraph's line this tall ([`LinkButton::line`]).
    line: Option<f32>,
    /// Cut short to its room ([`LinkButton::cut`]).
    cut: bool,
    on_click: Option<Handler>,
}

impl LinkButton {
    pub fn new(label: impl Into<SharedString>) -> LinkButton {
        let label = crate::words::ellipsis(crate::words::of(label));
        LinkButton { id: label.clone(), label, enabled: true, beside: None, wrap: None, size: style::DETAIL_SIZE, line: None, cut: false, on_click: None }
    }

    /// Its words in `points`, not the detail size: a link that is a value
    /// among text of that size (an event's address in Calendar's preview).
    pub fn size(mut self, points: f32) -> Self {
        self.size = points;
        self
    }

    /// `points` tall, not `LABEL_ROW`, its words where a paragraph's line
    /// that tall has them (`style::paragraph_baseline`): a link among text
    /// set as a paragraph, on its line at every scale (Calendar's preview:
    /// `TextView::line_height`).
    pub fn line(mut self, points: f32) -> Self {
        self.line = Some(points);
        self
    }

    /// At most as wide as its room: words wider than that are cut short
    /// with an ellipsis, the whole of them in its tip and to agents (an
    /// address in a column: Calendar's preview).
    pub fn cut(mut self) -> Self {
        self.cut = true;
        self
    }

    /// At most `width` wide: words that don't fit go onto the next line,
    /// and it's as tall as its lines (a question offered in a narrow
    /// column: Weather's assistant). Still one control: focused, pressed
    /// and read by agents as one.
    pub fn wrap_at(mut self, width: f32) -> Self {
        self.wrap = Some(width);
        self
    }

    /// Its words on the baseline that text of `size` centred in the same
    /// row has (a push button's label beside it), not centred themselves:
    /// a row of buttons and links reads as one line (`chosen::choose`).
    pub fn beside(mut self, size: f32) -> Self {
        self.beside = Some(size);
        self
    }

    /// Its id, when two share a label (each box's Reset).
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut WindowCx) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

/// How far a glyph button's mark is in from its left: its face's width
/// less the mark's, halved (the mark is in the middle).
pub fn glyph_inset(glyph: Glyph) -> f32 {
    let mark = match glyph {
        Glyph::Plus => GLYPH_PLUS,
        Glyph::Close => 7.0,
        Glyph::Minimize => 8.0,
        Glyph::SplitRight | Glyph::SplitDown => 11.0,
    };
    ((GLYPH_BUTTON.0 - mark) / 2.0).floor()
}

/// How far a text button's face reaches past its words, each side.
pub const TEXT_BUTTON_PAD: f32 = m::TIGHT;

/// A button that is only its words, for an action beside what it acts on
/// where a push button would be too loud (a box's Reset, Select None
/// under a list): its words in the links' blue, a push button's label's
/// size, no underline; under the pointer a push button's face, as a
/// [`GlyphButton`]'s is (Haiku's flat button); held, a well a line deep,
/// its words a shade darker. It lines up by its words, its face reaching
/// [`TEXT_BUTTON_PAD`] past them into the margin, as a default button's
/// ring reaches past its face. Dimmed, its words in a greyed label's ink.
/// What takes you somewhere (a page, a place, an item) is a
/// [`LinkButton`]; what acts is this. (A row of actions as blue links was
/// the one idiom of the web left in the window: Opus's look, 2026-11-29.)
pub struct TextButton {
    id: SharedString,
    label: SharedString,
    enabled: bool,
    on_click: Option<Handler>,
}

impl TextButton {
    pub fn new(label: impl Into<SharedString>) -> TextButton {
        let label = crate::words::ellipsis(crate::words::of(label));
        TextButton { id: label.clone(), label, enabled: true, on_click: None }
    }

    /// Its id, when two in a window share a label.
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut WindowCx) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

/// A text button's width for `label`, as it takes room in a row: its
/// words' (its face reaches past them).
pub fn text_button_width(label: &str) -> f32 {
    link_width(&crate::words::of_text(label), style::PLAIN_SIZE)
}

impl IntoElement for TextButton {
    fn into_element(self) -> Element {
        let label = self.label.clone();
        let w = link_width(&label, style::PLAIN_SIZE) + 2.0 * TEXT_BUTTON_PAD;
        let mut c = control(self.id.clone(), w, SMALL_BUTTON_HEIGHT, move |g, r, s| {
            let p = theme::palette();
            // Its words in the links' blue (readable on the panel), so it
            // reads as something to press without a frame or an underline
            // (in the label colour it read as a label: Opus's look,
            // 2026-11-29); under the pointer a push button's face; held, a
            // well a line deep and its words a shade darker.
            let link = olo_theme::readable(p.hue(olo_theme::Hue::Blue), p.panel_background, 4.5);
            let dark = p.mode == olo_theme::ThemeMode::Dark;
            if s.enabled && s.pressed {
                // (By night the well a dark look's: darker than the panel,
                // its rim light all round, as a check box's; its edges a
                // shade darker than the panel were nothing on it.)
                if dark {
                    style::fill_rect(g, style::inset(g, r, 1.0), style::c(olo_theme::mix(p.panel_background, olo_theme::BLACK, 0.25)));
                    style::frame_rect(g, r, style::well_rim(&p, 1.3));
                } else {
                    style::fill_rect(g, style::inset(g, r, 1.0), style::shade(&p, p.panel_background, 1.06));
                    style::bevel(g, r, style::shade(&p, p.panel_background, 1.3), style::c(p.shine));
                }
            } else if s.enabled && s.hovered {
                paint_button(g, r, s, "", false, false, style::PLAIN_SIZE, false, None, None);
            }
            // (Held, a deeper tint: darker by day; by night brighter, the
            // blue a darker shade was hard to read in the dark well.)
            let ink = if !s.enabled {
                style::disabled_text(&p)
            } else if s.pressed && dark {
                style::c(olo_theme::mix(link, p.panel_text, 0.3))
            } else if s.pressed {
                style::shade(&p, link, 1.25)
            } else {
                style::c(link)
            };
            let off = if s.pressed { style::hairline(g) } else { px(0.0) };
            let font = style::ui_font(FontWeight::NORMAL);
            let text = style::label(g, r.left() + px(TEXT_BUTTON_PAD) + off, r.center().y + off, style::Align::Left, label.to_string(), style::PLAIN_SIZE, font, ink);
            if s.focused {
                focus_underline(g, text, &p);
            }
        })
        .look(&self.label)
        .enabled(self.enabled)
        .focusable()
        .agent("Button", self.label.clone(), None)
        .agent_inset(TEXT_BUTTON_PAD, TEXT_BUTTON_PAD);
        // (Not enabled, it's in a greyed label's ink already, as a
        // link's is: faded on top, it was twice dimmed.)
        if !self.enabled {
            c = c.unfaded();
        }
        if let Some(f) = self.on_click {
            c = c.on_click(move |event, cx| f(event, cx));
        }
        // (By its words: its face reaches past them.)
        c.into_element().mx(px(-TEXT_BUTTON_PAD))
    }
}

/// A link button's width for `label` (on the two-point grid).
pub fn link_button_width(label: &str) -> f32 {
    link_width(label, style::DETAIL_SIZE)
}

/// `label`'s width in `size` (on the two-point grid).
fn link_width(label: &str, size: f32) -> f32 {
    let tw = f32::from(style::text_width(label.to_string(), size, style::ui_font(FontWeight::NORMAL)));
    (tw / 2.0).ceil() * 2.0
}

/// `label`'s words in lines no wider than `width` in `size` (a word wider
/// than that alone on its line).
fn link_lines(label: &str, width: f32, size: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in label.split_whitespace() {
        match lines.last_mut() {
            Some(line) if link_width(&format!("{line} {word}"), size) <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

impl IntoElement for LinkButton {
    fn into_element(self) -> Element {
        // Wrapped: its lines, a row each (the first the usual row).
        let (size, line, cut) = (self.size, self.line, self.cut);
        let height = line.unwrap_or(m::LABEL_ROW);
        let lines: Option<Vec<String>> = self.wrap.filter(|w| link_width(&self.label, size) > *w).map(|w| link_lines(&self.label, w, size));
        if let Some(lines) = lines {
            let row = style::line_row(size);
            let w = lines.iter().map(|l| link_width(l, size)).fold(0.0, f32::max);
            let h = height + row * (lines.len() - 1) as f32;
            let first = (height - row) / 2.0;
            let mut c = control(self.id.clone(), w, h, move |g, r, s| {
                let p = theme::palette();
                let link = olo_theme::readable(p.hue(olo_theme::Hue::Blue), p.panel_background, 4.5);
                let color = if !s.enabled {
                    style::disabled_text(&p)
                } else if s.pressed {
                    style::shade(&p, link, 1.25)
                } else {
                    style::c(link)
                };
                let font = style::ui_font(FontWeight::NORMAL);
                for (i, line) in lines.iter().enumerate() {
                    let cy = r.top() + px(first + row * (i as f32 + 0.5));
                    let text = style::label(g, r.left(), cy, style::Align::Left, line.clone(), size, font.clone(), color);
                    if s.focused {
                        focus_underline(g, text, &p);
                    } else if s.hovered && s.enabled {
                        style::hline_above(g, text.left(), text.right(), text.bottom(), color);
                    }
                }
            })
            .look((&self.label, self.wrap.map(f32::to_bits), size.to_bits(), line.map(f32::to_bits)))
            .enabled(self.enabled)
            .focusable()
            .pointing()
            .agent("Button", self.label.clone(), None);
            // (Not enabled, it's in a greyed label's ink already: faded on
            // top, twice dimmed, it was the dimmest thing in the dark.)
            if !self.enabled {
                c = c.unfaded();
            }
            if let Some(f) = self.on_click {
                c = c.on_click(move |event, cx| f(event, cx));
            }
            return c.into_element();
        }
        let w = link_width(&self.label, size);
        let (label, beside) = (self.label.clone(), self.beside);
        let mut c = control(self.id.clone(), w, height, move |g, r, s| {
            let p = theme::palette();
            // (The blue of links, readable on the panel.)
            let link = olo_theme::readable(p.hue(olo_theme::Hue::Blue), p.panel_background, 4.5);
            let color = if !s.enabled {
                style::disabled_text(&p)
            } else if s.pressed {
                style::shade(&p, link, 1.25)
            } else {
                style::c(link)
            };
            let font = style::ui_font(FontWeight::NORMAL);
            // (On a paragraph's line, `line`; beside text of another size,
            // `beside`; else in the middle. Cut, what fits of it: `cut`.)
            let baseline = match (line, beside) {
                (Some(h), _) => Some(style::paragraph_baseline(g, r.top(), h, size, font.clone())),
                (None, Some(of)) => Some(style::baseline_at(g, r.center().y, of)),
                (None, None) => None,
            };
            let text = match (baseline, cut) {
                (Some(on), false) => style::label_on_baseline(g, r.left(), on, style::Align::Left, label.to_string(), size, font, color),
                (Some(on), true) => style::label_on_baseline_fit(g, r.left(), on, style::Align::Left, label.to_string(), size, font, color, r.size.width),
                (None, false) => style::label(g, r.left(), r.center().y, style::Align::Left, label.to_string(), size, font, color),
                (None, true) => style::label_fit(g, r.left(), r.center().y, style::Align::Left, label.to_string(), size, font, color, r.size.width),
            };
            if s.focused {
                focus_underline(g, text, &p);
            } else if s.hovered && s.enabled {
                style::hline_above(g, text.left(), text.right(), text.bottom(), color);
            }
        })
        .look((&self.label, self.beside.map(f32::to_bits), size.to_bits(), line.map(f32::to_bits), cut))
        .enabled(self.enabled)
        .focusable()
        .pointing()
        .agent("Button", self.label.clone(), None);
        // Not enabled: drawn in a greyed label's ink (`disabled_text`), as
        // a greyed button's label is, not faded on top of that (twice
        // dimmed, a disabled Select All was the dimmest thing in a dark
        // panel: Gemini's look at Backup, 2026-11-28).
        if !self.enabled {
            c = c.unfaded();
        }
        if cut {
            c = c.shrinks().tip(self.label.clone());
        }
        if let Some(f) = self.on_click {
            c = c.on_click(move |event, cx| f(event, cx));
        }
        c.into_element()
    }
}

#[allow(clippy::too_many_arguments)]
/// Whether a dimmed button draws its own dimness (a dark look), rather
/// than being faded as a whole: faded, its frame went halfway to the
/// panel, and over a dark one the button all but went (12,21,27 on
/// 24,43,54, where light's is 153,159,167 on 219,227,238: Opus's look at
/// About's Software Update).
pub(super) fn dims_itself() -> bool {
    theme::palette().mode == olo_theme::ThemeMode::Dark
}

/// A push button's face, with no label, as it stands in `s` (raised;
/// sunk while pressed): for a control of an app's own drawing that is a
/// button while the pointer is on it, as a [`GlyphButton`] is (Rex's
/// put-away floating pane). Never a flat tint of its own for that.
pub fn button_face(g: &mut Painter, r: Bounds<Pixels>, s: ControlState) {
    paint_button(g, r, s, "", false, false, style::DETAIL_SIZE, false, None, None);
}

#[allow(clippy::too_many_arguments)]
/// How far a small button's label is raised over `middle`, its button's
/// middle: whole device pixels, a point's worth at most, and no more than
/// keeps the label's capitals, as `style::label` puts them on the pixels,
/// within a point of `middle`.
fn small_lift(g: &Painter, middle: Pixels, font_size: f32) -> Pixels {
    let s = g.scale_factor();
    let half_caps = px(font_size * style::CAP_HEIGHT / 2.0);
    // Where the label falls unraised, against where it's asked to (device
    // pixels: the baseline goes to the nearest).
    let off = f32::from(style::snap_coord(g, middle + half_caps) - (middle + half_caps)) * s;
    px((s + off).floor().max(0.0) / s)
}

/// A disabled button or menu in a dark look has a flat face. Fading a
/// raised face leaves a bright bevel and makes the rest look sunken.
pub(super) fn disabled_face(g: &mut Painter, r: Bounds<Pixels>, p: &olo_theme::Palette, border: olo_theme::Rgba) {
    let bg = p.panel_background;
    let inner = style::inset(g, r, 1.0);
    let face = olo_theme::mix(bg, p.control_background, 0.5);
    style::fill_rect(g, inner, style::c(face));
    style::frame_rect(g, r, style::c(olo_theme::mix(bg, border, 0.5)));
    let lit = style::c(olo_theme::mix(face, p.shine, 0.35));
    style::hline(g, inner.left(), inner.right(), inner.top(), lit);
    style::vline(g, inner.left(), inner.top(), inner.bottom(), lit);
}

/// A button's face and its label (`room`: cut with "…" to that width, where it is held to
/// less than its label needs, `Button::max_width`).
#[allow(clippy::too_many_arguments)]
fn paint_button(g: &mut Painter, r: Bounds<Pixels>, s: ControlState, label: &str, default: bool, pushed: bool, font_size: f32, menu: bool, room: Option<Pixels>, mark: Option<&ButtonMark>) {
    let p = theme::palette();
    let bg = p.panel_background;
    // (Dimmed in a dark look: its face, groove and bevel as faded as a
    // control is, its frame whole, so it still reads as a button.)
    let own_dim = !s.enabled && dims_itself();
    let fade = |c: olo_interface::Hsla| if own_dim { c.opacity(olo_interface::DISABLED_OPACITY) } else { c };
    if default {
        // A recessed groove the button sits in. In a dark look its edge is
        // light all round (the well rim's light on top and left, the shine
        // under and right): a shade there is a near-black line on a
        // near-black window, and the default looked like the buttons
        // beside it ("draw the default ring … in the light-edge
        // (highlight) role in dark, so it is the highest-contrast edge in
        // the button row in both looks": Opus 5.5, 2026-11-24; Gemini 4
        // Neon on the Move window's, 2026-11-25).
        let ring = px(DEFAULT_RING);
        let outer = style::snap(g, Bounds::from_corners(point(r.left() - ring, r.top() - ring), point(r.right() + ring, r.bottom() + ring)));
        crate::review::frame(g, outer);
        style::fill_rect(g, outer, fade(style::shade(&p, bg, 1.06)));
        let near = if p.mode == olo_theme::ThemeMode::Dark { style::well_rim(&p, 1.3) } else { style::shade(&p, bg, 1.3) };
        style::bevel(g, outer, fade(near), fade(style::c(p.shine)));
    }
    let pressed = s.pressed || pushed;
    let colors = p.button_face(pressed, s.hovered);
    if own_dim {
        disabled_face(g, r, &p, colors.border);
    } else {
        let border = if s.enabled { style::c(colors.border) } else { style::shade(&p, bg, 1.3) };
        let inner = style::inset(g, r, 1.0);
        style::vgradient(g, inner, style::c(colors.gradient.0), style::c(colors.gradient.1));
        style::frame_rect(g, r, border);
        style::bevel(g, inner, style::c(colors.bevel.0), style::c(colors.bevel.1));
    }
    // Held by the pointer, the label gives a device pixel; one that
    // stays down (a chosen tool) keeps it level with its row, in semibold.
    let off = if s.pressed && !pushed { style::hairline(g) } else { px(0.0) };
    let color = if s.enabled { style::c(p.control_text) } else { style::disabled_text(&p) };
    let c = r.center();
    // (One that opens a menu: its label and the mark, the filter bar's
    // triangle, centred together, the mark 7 points after the label as
    // the bar has it: the room it was given went between the word and the
    // mark, which read as a stray mark. Opus's look, 2026-11-24.)
    const GAP: f32 = 7.0;
    const MARK: f32 = 8.0;
    let weight = if pushed { FontWeight::SEMIBOLD } else { FontWeight::NORMAL };
    let tw = if menu || mark.is_some() { style::text_width_app(label, font_size, &style::ui_font(weight)) } else { 0.0 };
    let unit_left = c.x - px((tw + GAP + MARK) / 2.0);
    let mut label_x = if menu { unit_left + px(tw / 2.0) } else { c.x };
    if let Some(mark) = mark.filter(|_| room.is_none() && !menu) {
        use crate::window_emoji::{ADVANCE, Drawn, SIDE, paint};
        let centre = point(c.x + off - px((tw + ADVANCE - SIDE) / 2.), c.y + off);
        let drawn = match mark {
            ButtonMark::Check => {
                crate::menu::menu_check(g, centre, color);
                true
            }
            ButtonMark::Emoji(e) => paint(g, centre, e, SIDE, colors.gradient.0) != Drawn::Missing,
        };
        if drawn {
            label_x += px(ADVANCE / 2.);
        }
    }
    // (A small one's words raised over its middle: centred in its 20
    // points, a "Copy"'s p and y sat a pixel or two off its bottom bevel.
    // By whole device pixels, as many as keep their capitals' middle
    // within a point of the button's, as the layout review holds a
    // label centred: a point at 1× and 2×; at 1.25× a whole point, put
    // on the pixels there, went a hair past it.)
    let lift = if font_size < style::PLAIN_SIZE { small_lift(g, c.y, font_size) } else { px(0.0) };
    let text = match room {
        Some(room) if !menu => style::label_fit(g, label_x + off, c.y - lift + off, style::Align::Center, label.to_string(), font_size, style::ui_font(weight), color, room),
        _ => style::label(g, label_x + off, c.y - lift + off, style::Align::Center, label.to_string(), font_size, style::ui_font(weight), color),
    };
    if menu {
        let ax = style::snap_coord(g, unit_left + px(tw + GAP + MARK / 2.0)) + off;
        let ay = px(f32::from(c.y - lift).round()) + off;
        let mut path = olo_interface::PathBuilder::fill();
        path.move_to(point(ax - px(4.0), ay - px(2.0)));
        path.line_to(point(ax + px(4.0), ay - px(2.0)));
        path.line_to(point(ax, ay + px(2.5)));
        path.close();
        if let Ok(path) = path.build() {
            g.paint_path(path, color);
        }
    }
    if s.focused {
        focus_underline_broken(g, text, style::baseline_at(g, c.y - lift + off, font_size), label, font_size, &style::ui_font(weight), &p);
    }
}

/// A working button's face (`Button::working`): the status bar's sunken
/// well, filled to `done` as `level_bar` fills it, or, how far not known,
/// a band of its fill sweeping across every 1.6 s (drawn again each frame
/// only then: a known fraction is drawn again only as it moves). The
/// label centred over it, in the control's text colour, and over what's
/// filled in white or black, whichever reads better over all of the fill
/// (its top and its darker bottom).
fn paint_working(g: &mut Painter, r: Bounds<Pixels>, label: &str, done: Option<f32>, font_size: f32) {
    let p = theme::palette();
    let filled = match done {
        Some(f) => super::status::level_bar(g, r, f, None, &p),
        None => {
            let inner = style::inset(g, r, 1.0);
            style::fill_rect(g, inner, style::c(p.document_background));
            // (By the kit's one clock: what moves in a window moves together.)
            let t = style::turned(g, 1.6);
            let band = inner.size.width * 0.3;
            let left = inner.left() - band + (inner.size.width + band) * t;
            let (x0, x1) = (style::snap_coord(g, left.max(inner.left())), style::snap_coord(g, (left + band).min(inner.right())));
            let swept = Bounds::from_corners(point(x0, inner.top()), point(x1.max(x0), inner.bottom()));
            if swept.size.width > px(0.0) {
                let rgb = olo_interface::Rgba::from(style::c(p.status_bar));
                let lower: olo_interface::Hsla = olo_interface::Rgba { r: rgb.r * 0.8, g: rgb.g * 0.8, b: rgb.b * 0.8, a: 1.0 }.into();
                style::vgradient(g, swept, style::c(p.status_bar), lower);
                style::hline(g, swept.left(), swept.right(), swept.top(), style::c(p.gloss));
            }
            style::bevel(g, r, style::shade(&p, p.panel_background, 1.45), style::c(p.shine));
            g.paint_again_within(0.0);
            swept
        }
    };
    let on_fill = ink_over_fill(p.status_bar);
    let c = r.center();
    let font = style::ui_font(FontWeight::NORMAL);
    let rest = [Bounds::from_corners(r.origin, point(filled.left(), r.bottom())), Bounds::from_corners(point(filled.right(), r.top()), r.bottom_right())];
    for part in rest.into_iter().filter(|b| b.size.width > px(0.0)) {
        g.with_content_mask(Some(olo_interface::ContentMask { bounds: part }), |g| {
            style::label(g, c.x, c.y, style::Align::Center, label.to_string(), font_size, font.clone(), style::c(p.control_text));
        });
    }
    if filled.size.width > px(0.0) {
        g.with_content_mask(Some(olo_interface::ContentMask { bounds: filled }), |g| {
            style::label(g, c.x, c.y, style::Align::Center, label.to_string(), font_size, font.clone(), style::c(on_fill));
        });
    }
}

/// White or black, whichever reads better over all of a working
/// button's fill of `fill`: it darkens to 0.8 of itself at the bottom
/// (`level_bar`). (Judged by its top alone, Platinum's purple took black,
/// 3:1 lower down: the study of its theme, 2026-11-19.)
fn ink_over_fill(fill: olo_theme::Rgba) -> olo_theme::Rgba {
    let c8 = |v: u8| (f32::from(v) * 0.8).round() as u8;
    let lower: olo_theme::Rgba = [c8(fill[0]), c8(fill[1]), c8(fill[2]), fill[3]];
    let worst = |ink| olo_theme::contrast(ink, fill).min(olo_theme::contrast(ink, lower));
    if worst(olo_theme::WHITE) >= worst(olo_theme::BLACK) { olo_theme::WHITE } else { olo_theme::BLACK }
}

/// BeOS marks the control with the keyboard by underlining its label in
/// the navigation colour.
/// The keyboard's line under a push button's words (`text`, set on
/// `baseline`): 2 points under the baseline, in whole device pixels, and
/// broken a point either side of each letter that runs below it, so it
/// stays a mark under the words, clear of the face's bottom bevel. (Under
/// the descenders, as a check box's and a radio button's words have it,
/// it ran on a 24-point button's bottom bevel, a blue piece of its edge:
/// Opus's look, 2026-11-29.)
pub(crate) fn focus_underline_broken(g: &mut Painter, text: Bounds<Pixels>, baseline: Pixels, label: &str, font_size: f32, font: &olo_interface::Font, p: &olo_theme::Palette) {
    let s = g.scale_factor();
    let y = px(((f32::from(baseline) + 2.0) * s).round() / s);
    let run = olo_interface::TextRun { len: label.len(), font: font.clone(), color: olo_interface::Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
    let line = g.text_system().shape_line(SharedString::from(label.to_owned()), px(font_size), &[run], None);
    let left = f32::from(text.left());
    let gaps: Vec<(f32, f32)> =
        label.char_indices().filter(|(_, ch)| descends(*ch)).map(|(i, ch)| (left + f32::from(line.x_for_index(i)), left + f32::from(line.x_for_index(i + ch.len_utf8())))).collect();
    let ink = style::c(p.keyboard_navigation);
    for (a, b) in underline_runs(left, f32::from(text.right()), &gaps, 1.0) {
        style::hline(g, px(a), px(b), y, ink);
    }
}

/// Whether `ch` runs below the baseline (its tail would cross a line drawn
/// close under the words).
fn descends(ch: char) -> bool {
    "gjpqyQ,;()[]{}|@ç".contains(ch)
}

/// The runs of a line from `from` to `to` with each of `gaps` (sorted by
/// where they start) left out, `room` either side of each.
fn underline_runs(from: f32, to: f32, gaps: &[(f32, f32)], room: f32) -> Vec<(f32, f32)> {
    let mut runs = Vec::new();
    let mut at = from;
    for &(a, b) in gaps {
        if a - room > at {
            runs.push((at, a - room));
        }
        at = at.max(b + room);
    }
    if to > at {
        runs.push((at, to));
    }
    runs
}

pub(crate) fn focus_underline(g: &mut Painter, text: Bounds<Pixels>, p: &olo_theme::Palette) {
    // (A point under the words' descent, in whole device pixels: on it,
    // the line ran against the tail of By hand's y: Neon's look,
    // 2026-11-29.)
    let s = g.scale_factor();
    let below = px(s.round().max(1.0) / s);
    style::hline(g, text.left(), text.right(), text.bottom() + below, style::c(p.keyboard_navigation));
}

/// The sunken well check boxes share.
fn mark_well(g: &mut Painter, r: Bounds<Pixels>, p: &olo_theme::Palette, pressed: bool, enabled: bool) {
    let fill = if pressed {
        style::shade(p, p.document_background, 1.12)
    } else if enabled {
        style::c(p.document_background)
    } else {
        style::c(p.panel_background)
    };
    style::fill_rect(g, r, fill);
    let ring = (!enabled && p.is_dark()).then(|| style::disabled_text(p));
    style::well(g, r, p.check_well(), ring);
}

/// BCheckBox.
pub struct CheckBox {
    id: SharedString,
    label: SharedString,
    checked: bool,
    mixed: bool,
    enabled: bool,
    mark_only: bool,
    label_gap: f32,
    /// Its label wrapped to the width it is given (`CheckBox::wrap`).
    wrap: bool,
    height: f32,
    tip: Option<SharedString>,
    on_toggle: Option<Rc<dyn Fn(&bool, &mut WindowCx)>>,
}

impl CheckBox {
    pub fn new(label: impl Into<SharedString>, checked: bool) -> CheckBox {
        let label = crate::words::of(label);
        CheckBox { id: label.clone(), label, checked, mixed: false, enabled: true, mark_only: false, label_gap: m::MARK_GAP, wrap: false, height: m::MARK_ROW, tip: None, on_toggle: None }
    }

    /// A tip saying `text`, once the pointer has rested on it: for a mark
    /// that isn't enabled, why not (Doctor's fix that is never done with
    /// the others keeps its mark, greyed, and says so here). It shows
    /// whether the mark is enabled or not.
    pub fn tip(mut self, text: impl Into<SharedString>) -> Self {
        self.tip = Some(text.into());
        self
    }

    /// Only its mark, beside what it chooses that names it already (an
    /// item's title in a list acted on by what's checked: `chosen`); its
    /// label is still its name for agents.
    pub fn mark_only(mut self) -> Self {
        self.mark_only = true;
        self
    }

    /// As tall as the controls beside it (`metrics::CONTROL_HEIGHT` beside
    /// a text field or button): placed alike, its label and theirs land
    /// on the same device pixels at every scale (a shorter box centred
    /// beside them rounds onto another at 1.25×).
    pub fn height(mut self, h: f32) -> Self {
        self.height = h;
        self
    }

    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    /// Align the words with a column beside other marks. Defaults to `metrics::MARK_GAP`.
    pub fn label_gap(mut self, gap: f32) -> Self {
        self.label_gap = gap.max(0.0);
        self
    }

    /// Its label wrapped onto as many lines as the width it is given
    /// needs, the mark beside the first: for a label that is a sentence,
    /// or one in a pane a person can make narrow (on one line, Olo Agent
    /// Armada's "Keep b-copy going when it stops with work left" ran out
    /// of its pane in Russian). Its words take a click as its mark does;
    /// on one line it is as tall as [`Self::height`] makes it, its words
    /// and mark where they stand unwrapped. The keyboard's line is under
    /// its mark, as a [`Self::mark_only`] one's.
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// A dash, not a check: on for some of what it stands for. A click
    /// turns it on.
    pub fn mixed(mut self, on: bool) -> Self {
        self.mixed = on;
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    /// Add a wrapped explanation directly beneath this mark's label.
    pub fn description(self, text: impl Into<SharedString>) -> Element {
        let inset = m::MARK_SIZE + self.label_gap;
        described_at(self, inset, text)
    }

    /// Gets the new value when clicked.
    pub fn on_toggle(mut self, f: impl Fn(&bool, &mut WindowCx) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(f));
        self
    }
}

/// A check box's mark, its well's left at `left`, beside a label whose
/// capitals' middle is `caps`, as it stands in `s`: its well's bounds.
fn check_mark_at(g: &mut Painter, left: Pixels, caps: Pixels, p: &olo_theme::Palette, s: ControlState, checked: bool, mixed: bool) -> Bounds<Pixels> {
    // Snap once, on the device grid. Rounding to whole points first
    // moved the square down another pixel at 2×.
    let top = style::snap_coord(g, caps + px(MARK_DROP - m::MARK_SIZE / 2.0));
    let well = Bounds { origin: point(style::snap_coord(g, left), top), size: size(px(m::MARK_SIZE), px(m::MARK_SIZE)) };
    mark_well(g, well, p, s.pressed, s.enabled);
    let ink = if s.enabled { style::c(p.control_mark) } else { style::disabled_text(p) };
    if mixed {
        let y = style::snap_coord(g, well.center().y - px(0.75));
        let h = style::snap_coord(g, px(1.5)).max(style::hairline(g));
        style::fill_rect(g, Bounds::from_corners(point(well.left() + px(3.5), y), point(well.right() - px(3.5), y + h)), ink);
    } else if checked {
        style::check_mark(g, check_in(well), ink);
    }
    well
}

impl CheckBox {
    /// [`Self::wrap`]'s: its words a paragraph that wraps, and over all of
    /// it the control, which draws the mark level with their first line
    /// (where the text system sets it, `style::paragraph_baseline`) and
    /// takes clicks, the keyboard and agents' reading for the whole.
    fn wrapped(self) -> Element {
        let p = theme::palette();
        let line = style::PLAIN_SIZE * style::LINE_HEIGHT;
        // (One line as tall as the box unwrapped, its words where they'd be.)
        let pad = ((self.height - line) / 2.0).max(0.0);
        let (checked, mixed, enabled) = (self.checked, self.mixed, self.enabled);
        // (As the control's own label is drawn: faded with it, or, in a dark
        // look that dims what can't be used itself, the disabled words' grey.)
        let ink = match (enabled, dims_itself()) {
            (true, _) => style::c(p.panel_text),
            (false, true) => style::disabled_text(&p),
            (false, false) => {
                let mut ink = style::c(p.panel_text);
                ink.a *= olo_interface::DISABLED_OPACITY;
                ink
            }
        };
        let words = super::StringView::new(self.label.clone()).wrap(true).unlabelled().color(ink);
        let mut c = control(self.id.clone(), m::MARK_SIZE, self.height, move |g, r, s| {
            let p = theme::palette();
            let first = style::paragraph_baseline(g, r.top() + px(pad), line, style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL)) - px(style::PLAIN_SIZE * style::CAP_HEIGHT / 2.0);
            let well = check_mark_at(g, r.left(), first, &p, s, checked, mixed);
            if s.focused {
                let under = Bounds { origin: point(well.left(), well.top()), size: size(well.size.width, well.size.height + px(2.0)) };
                focus_underline(g, under, &p);
            }
        })
        .fills()
        .look((&self.label, checked, mixed, "wrapped"))
        .enabled(enabled)
        .focusable()
        .agent("CheckBox", self.label.clone(), Some(checked && !mixed));
        if !enabled && dims_itself() {
            c = c.unfaded();
        }
        if let Some(f) = self.on_toggle {
            let next = mixed || !checked;
            c = c.on_click(move |_, cx| f(&next, cx));
        }
        let whole = div().relative().w_full().min_w_0().py(px(pad)).pl(px(m::MARK_SIZE + self.label_gap)).child(words).child(c);
        match self.tip {
            Some(text) => crate::tip::on(whole, format!("tip-{}", self.id), text),
            None => whole.into_element(),
        }
    }
}

impl IntoElement for CheckBox {
    fn into_element(self) -> Element {
        // Its id is its label unless given one: check boxes without a
        // label (a table's columns) shared the id "", and a click on one
        // was lost among them (Preferences ▸ Notifications' apps).
        debug_assert!(!self.id.is_empty(), "a CheckBox without a label needs an id of its own (CheckBox::id)");
        let mark_only = self.mark_only;
        let gap = self.label_gap;
        let w = if mark_only { m::MARK_SIZE } else { check_box_width_of(self.label.clone(), self.label_gap) };
        if self.wrap && !mark_only {
            return self.wrapped();
        }
        let (label, checked, mixed) = (self.label.clone(), self.checked, self.mixed);
        let mut c = control(self.id.clone(), w, self.height, move |g, r, s| {
            let p = theme::palette();
            let well = check_mark_at(g, r.left(), r.center().y, &p, s, checked, mixed);
            if mark_only {
                // (The keyboard's line under the mark, clear of its well.)
                if s.focused {
                    let under = Bounds { origin: point(well.left(), well.top()), size: size(well.size.width, well.size.height + px(2.0)) };
                    focus_underline(g, under, &p);
                }
                return;
            }
            let color = if s.enabled { style::c(p.panel_text) } else { style::disabled_text(&p) };
            let text = style::label(g, well.right() + px(gap), r.center().y, style::Align::Left, label.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), color);
            if s.focused {
                focus_underline(g, text, &p);
            }
        })
        .look((&self.label, checked, mixed, mark_only, gap.to_bits()))
        .enabled(self.enabled)
        .focusable()
        .agent("CheckBox", self.label.clone(), Some(checked && !mixed));
        // (Not enabled in a dark look, it draws its own dimness, its
        // frame, mark and label in the disabled words' grey, a step under
        // the secondary text's as a dimmed button's label is: faded whole,
        // its label stood level with the secondary notes beside it, "Match
        // the disabled checkbox text contrast to the window's disabled
        // button text", Gemini 4 Neon's look at Preferences, 2026-11-28.)
        if !self.enabled && dims_itself() {
            c = c.unfaded();
        }
        if let Some(f) = self.on_toggle {
            let next = mixed || !checked;
            c = c.on_click(move |_, cx| f(&next, cx));
        }
        match self.tip {
            Some(text) if self.enabled => c.tip(text).into_element(),
            // (What isn't enabled hears nothing of the pointer, its coming
            // and going neither: its tip is its place's, around it.)
            Some(text) => crate::tip::on(div().flex_shrink_0().child(c.into_element()), format!("tip-{}", self.id), text),
            None => c.into_element(),
        }
    }
}

/// BeOS's Installer's pane switch ("More Options"): a latch and, beside
/// it, what it opens. A click (Space, with the keyboard on it) turns it;
/// whoever shows it keeps whether it's open, says so in its label if it
/// likes ("Fewer Options"), and puts the pane under it. For a part of a
/// window most people leave alone, shown only when asked for, the window
/// growing to hold it (its window follows its content).
pub struct PaneSwitch {
    id: SharedString,
    label: SharedString,
    open: bool,
    enabled: bool,
    bold: bool,
    most: Option<f32>,
    on_toggle: Option<Rc<dyn Fn(&bool, &mut WindowCx)>>,
}

/// The room a pane switch's latch takes, before its label.
const LATCH: f32 = 12.0;

impl PaneSwitch {
    pub fn new(label: impl Into<SharedString>, open: bool) -> PaneSwitch {
        let label = crate::words::of(label);
        PaneSwitch { id: label.clone(), label, open, enabled: true, bold: false, most: None, on_toggle: None }
    }

    /// Its label in bold: a heading that folds what is under it (a section of Agent
    /// Armada's pins), as a box's label that folds it is.
    pub fn bold(mut self, on: bool) -> Self {
        self.bold = on;
        self
    }

    /// At most `w` wide, latch and all: a label too long for it is cut with "…", its whole
    /// in its tip and to agents. (Unbounded, it is as wide as its label.)
    pub fn max_width(mut self, w: f32) -> Self {
        self.most = Some(w);
        self
    }

    /// An id that stays while its label changes with what it shows
    /// ("More Options", "Fewer Options"): the keyboard stays on it.
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    /// Gets whether it's open now, when clicked.
    pub fn on_toggle(mut self, f: impl Fn(&bool, &mut WindowCx) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(f));
        self
    }
}

impl IntoElement for PaneSwitch {
    fn into_element(self) -> Element {
        let weight = if self.bold { FontWeight::BOLD } else { FontWeight::NORMAL };
        let tw = f32::from(style::text_width(self.label.clone(), style::PLAIN_SIZE, style::ui_font(weight))).ceil();
        let whole = LATCH + m::MARK_GAP + tw;
        let w = self.most.map_or(whole, |most| whole.min(most.floor()));
        let cut = w < whole;
        let (label, open) = (self.label.clone(), self.open);
        let mut c = control(self.id.clone(), w, m::MARK_ROW, move |g, r, s| {
            let p = theme::palette();
            let color = if s.enabled { style::c(p.panel_text) } else { style::disabled_text(&p) };
            // (Held down, the latch is the keyboard's colour: BeOS drew
            // its own darker while pressed.)
            let ink = if s.pressed && s.enabled { style::c(p.keyboard_navigation) } else { color };
            style::latch(g, Bounds::centered_at(point(r.left() + px(LATCH / 2.0), r.center().y), size(px(LATCH), px(LATCH))), open, ink);
            let x = r.left() + px(LATCH + m::MARK_GAP);
            let text = if cut {
                style::label_fit(g, x, r.center().y, style::Align::Left, label.clone(), style::PLAIN_SIZE, style::ui_font(weight), color, r.right() - x)
            } else {
                style::label(g, x, r.center().y, style::Align::Left, label.clone(), style::PLAIN_SIZE, style::ui_font(weight), color)
            };
            if s.focused {
                focus_underline(g, text, &p);
            }
        })
        .look((&self.label, open, self.bold, w.to_bits()))
        .enabled(self.enabled)
        .focusable()
        .agent("DisclosureTriangle", self.label.clone(), Some(open));
        if cut {
            c = c.tip(self.label.clone());
        }
        if let Some(f) = self.on_toggle {
            let next = !open;
            c = c.on_click(move |_, cx| f(&next, cx));
        }
        c.into_element()
    }
}

/// Centre both marks between the capitals and lowercase letters.
const MARK_DROP: f32 = 0.5;

/// Where a check box's mark goes in its `well`: as far from the right
/// inner line as from the left one (its stroke's top right end stood
/// a hair from the right bevel: Gemini 4 Neon, 2026-11-25).
fn check_in(well: Bounds<Pixels>) -> Bounds<Pixels> {
    let (side, top, foot) = CHECK_IN;
    Bounds::from_corners(point(well.left() + px(side), well.top() + px(top)), point(well.right() - px(side), well.bottom() - px(foot)))
}

/// How far in from a check box's well its check's corners are: from its
/// sides, its top, its foot. So each end of the check's stroke (1.6
/// points, its ends square and its corner mitred) is a point clear of the
/// well's lines (two points in): set a point and a half further in at its
/// foot than its top, where the mitre reaches down. (Its right end ran
/// into the well's top right corner and its foot onto the bottom line:
/// Neon's look, 2026-11-29.)
const CHECK_IN: (f32, f32, f32) = (3.6, 3.5, 4.25);

/// A check box's look alone, in `well` (`MARK_SIZE` square), checked or
/// not: what isn't a control but shows one (a document's task list).
pub fn check_box_look(g: &mut Painter, well: Bounds<Pixels>, p: &olo_theme::Palette, checked: bool) {
    mark_well(g, well, p, false, true);
    if checked {
        style::check_mark(g, check_in(well), style::c(p.control_mark));
    }
}

/// BRadioButton: chosen by a click; the caller keeps which of its group
/// is chosen.
pub struct RadioButton {
    id: SharedString,
    label: SharedString,
    selected: bool,
    enabled: bool,
    height: f32,
    on_select: Option<Rc<dyn Fn(&(), &mut WindowCx)>>,
}

impl RadioButton {
    /// How far in from its left edge its label begins (its mark and
    /// the gap): where a line of an app's own that goes with the
    /// choices lines up with their words.
    /// (A check box's: its ring a point wider than a check box's well,
    /// to look the same size, the gap after it a point less, so the
    /// labels of a box's marks start on one line: Neon's look,
    /// 2026-11-28, "Automatically" a point right of "Wrap lines".)
    pub const LABEL_INSET: f32 = m::MARK_SIZE + m::MARK_GAP;

    pub fn new(label: impl Into<SharedString>, selected: bool) -> RadioButton {
        let label = crate::words::of(label);
        RadioButton { id: label.clone(), label, selected, enabled: true, height: m::MARK_ROW, on_select: None }
    }

    /// Add a wrapped explanation directly beneath this mark's label.
    pub fn description(self, text: impl Into<SharedString>) -> Element {
        described(self, m::MARK_SIZE, text)
    }

    /// The same in a note's small dim words (`style::SMALL_SIZE`), where
    /// the window's other notes are so (Rex's Host window: what each
    /// choice means, under it).
    pub fn note(self, text: impl Into<SharedString>) -> Element {
        let enabled = self.enabled;
        noted(self, m::MARK_SIZE, text, enabled)
    }

    /// As tall as what's beside it, as [`CheckBox::height`]: beside a
    /// label or a button (`metrics::CONTROL_HEIGHT`), its text and theirs
    /// share a baseline at every scale (20 points tall, centred beside 24,
    /// it was a device pixel off at 1.25× and 1.75×).
    pub fn height(mut self, h: f32) -> Self {
        self.height = h;
        self
    }

    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn on_select(mut self, f: impl Fn(&(), &mut WindowCx) + 'static) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }
}

impl IntoElement for RadioButton {
    fn into_element(self) -> Element {
        // (As a CheckBox: without a label, an id of its own.)
        debug_assert!(!self.id.is_empty(), "a RadioButton without a label needs an id of its own (RadioButton::id)");
        let tw = f32::from(style::text_width(self.label.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil();
        let w = Self::LABEL_INSET + tw;
        let (label, selected) = (self.label.clone(), self.selected);
        let mut c = control(self.id.clone(), w, self.height, move |g, r, s| {
            let p = theme::palette();
            let bg = p.panel_background;
            let cx0 = r.left() + px(RADIO_WIDTH / 2.0);
            let cy0 = r.center().y + px(MARK_DROP);
            let circle = |g: &mut Painter, x: Pixels, y: Pixels, radius: f32, color: olo_interface::Hsla| {
                let b = Bounds { origin: point(x - px(radius), y - px(radius)), size: size(px(2.0 * radius), px(2.0 * radius)) };
                g.paint_quad(fill(b, color).corner_radii(px(radius)));
            };
            // Not enabled, it draws its own dimness, as a check box's: in a
            // dark look as a dark check box (its face the panel's, its rim,
            // dot and words the disabled words' grey); in a light one each
            // colour as far towards the panel as fading takes it. Faded
            // whole, its circles over each other showed through each
            // other, and its face was a grey heavier than an enabled one's
            // (Neon's look, 2026-11-29: "Give disabled radio wells the
            // same muted interior treatment as disabled checkboxes").
            let lit = s.enabled;
            let dark = dims_itself();
            let ground = olo_interface::Rgba::from(style::c(bg));
            let dim = |c: olo_interface::Hsla| -> olo_interface::Hsla {
                if lit {
                    return c;
                }
                let a = olo_interface::Rgba::from(c);
                let k = super::control::DISABLED_OPACITY;
                olo_interface::Rgba { r: ground.r + (a.r - ground.r) * k, g: ground.g + (a.g - ground.g) * k, b: ground.b + (a.b - ground.b) * k, a: 1.0 }.into()
            };
            let off = |c: olo_interface::Hsla| {
                if lit {
                    c
                } else if dark {
                    style::disabled_text(&p)
                } else {
                    dim(c)
                }
            };
            // The outer ring: dark upper left, light lower right.
            circle(g, cx0 + px(0.5), cy0 + px(0.5), 6.5, dim(style::c(p.shine)));
            circle(g, cx0 - px(0.3), cy0 - px(0.3), 6.5, dim(style::shade(&p, bg, 1.25)));
            let face = if s.pressed {
                style::shade(&p, p.document_background, 1.12)
            } else if lit {
                style::c(p.document_background)
            } else if dark {
                style::c(bg)
            } else {
                dim(style::c(p.document_background))
            };
            // The ring a point wide outside the face.
            circle(g, cx0, cy0, 6.5, off(style::well_rim(&p, 1.55)));
            circle(g, cx0, cy0, 5.5, face);
            if selected {
                circle(g, cx0, cy0, 3.0, off(style::c(p.control_mark)));
                // A small highlight keeps the dot from looking flat: the
                // mark's colour, half again as bright.
                if lit {
                    let ink = p.control_mark;
                    let shine = [ink[0], ink[1], ink[2]].map(|v| (f32::from(v) * 1.4).min(255.0) as u8);
                    circle(g, cx0 - px(1.0), cy0 - px(1.0), 0.9, style::c([shine[0], shine[1], shine[2], 255]));
                }
            }
            let color = off(style::c(p.panel_text));
            let text = style::label(g, r.left() + px(Self::LABEL_INSET), r.center().y, style::Align::Left, label.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), color);
            if s.focused {
                focus_underline(g, text, &p);
            }
        })
        .look((&self.label, selected))
        .enabled(self.enabled)
        .focusable()
        .agent("RadioButton", self.label.clone(), Some(selected));
        if !self.enabled {
            c = c.unfaded();
        }
        if let Some(f) = self.on_select {
            c = c.on_click(move |_, cx| f(&(), cx));
        }
        c.into_element()
    }
}

#[cfg(test)]
mod underline_tests {
    /// A push button's keyboard line is broken a point either side of a
    /// letter that runs below the baseline, whole where none does
    /// (Opus's look, 2026-11-29: "Open…"'s p).
    #[test]
    fn the_buttons_line_breaks_round_descenders() {
        assert!(super::descends('p') && super::descends('y') && !super::descends('O') && !super::descends('n'));
        assert_eq!(super::underline_runs(10.0, 60.0, &[], 1.0), [(10.0, 60.0)], "Cancel: whole");
        assert_eq!(super::underline_runs(10.0, 60.0, &[(18.0, 25.0)], 1.0), [(10.0, 17.0), (26.0, 60.0)], "Open…: round its p");
        assert_eq!(super::underline_runs(10.0, 60.0, &[(10.0, 16.0), (16.5, 20.0)], 1.0), [(21.0, 60.0)], "two together at its start");
        assert_eq!(super::underline_runs(10.0, 60.0, &[(55.0, 60.0)], 1.0), [(10.0, 54.0)], "at its end");
    }
}

#[cfg(test)]
mod check_tests {
    /// Each end of a check's stroke, and its mitred corner, keeps a point
    /// clear of the well's lines (two points in from its edge), within a
    /// tenth either way.
    #[test]
    fn the_check_keeps_clear_of_its_well() {
        let (side, top, foot) = super::CHECK_IN;
        let size = olo_kit_base::metrics::MARK_SIZE;
        let (l, t, r, b) = (side, top, size - side, size - foot);
        let (w, h) = (r - l, b - t);
        let half = 0.8;
        let unit = |x: f32, y: f32| {
            let n = (x * x + y * y).sqrt();
            (x / n, y / n)
        };
        let d1 = unit(0.38 * w, 0.5 * h);
        let d2 = unit(w - 0.38 * w, -h);
        // The ends, square: half the stroke across the line at each.
        let left = l - d1.1 * half;
        let right = r + (-d2.1) * half;
        let topmost = t - d2.0 * half;
        // The corner, mitred: half the stroke over the sine of half the
        // angle between the lines, down along the angle's bisector.
        let cos = -(d1.0 * d2.0 + d1.1 * d2.1);
        let half_angle = cos.clamp(-1.0, 1.0).acos() / 2.0;
        let bisector = unit(-d1.0 + d2.0, -d1.1 + d2.1);
        let lowest = b - bisector.1 * half / half_angle.sin();
        let inside = 2.0;
        for (what, clear) in [("left", left - inside), ("right", size - inside - right), ("top", topmost - inside), ("foot", size - inside - lowest)] {
            assert!((clear - 1.0).abs() <= 0.1, "{what}: {clear}");
        }
    }
}

#[cfg(test)]
mod ink_tests {
    /// A working button's label over its fill reads in the ink that's
    /// better over all of it, the darker bottom too: white on a purple
    /// as Platinum's, black on a bright blue.
    #[test]
    fn the_ink_over_a_fill() {
        assert_eq!(super::ink_over_fill([91, 91, 204, 255]), olo_theme::WHITE);
        assert_eq!(super::ink_over_fill([90, 170, 255, 255]), olo_theme::BLACK);
    }
}
