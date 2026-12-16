//! BAlert: a darker stripe down the left with the icon straddling it,
//! the content in a column beside it, and the buttons along the bottom
//! right (the last the default). For alerts with fields (a password),
//! [`Conversation`] keeps PAM's side of it and [`ConversationField`]
//! shows it.
//!
//! An alert a window opens ([`open_alert`]) is on that window's looper:
//! its answer is handed to the window at once (`cx.msg_with(..)` makes
//! the handler), and it closes with it. One the program opens with no
//! window of its own to ask from ([`open_app_alert`]) is on a looper of
//! its own, and answers from there.

use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use olo_interface::{
    Bounds, Child, Cx, Element, FocusHandle, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, LocalWindow, ParentElement, SharedString, Styled as _, View, WindowCx, WindowHandle,
    WindowId, canvas, div, point, px, size,
};
use olo_kit_base::metrics as m;
use smallvec::SmallVec;

use super::{StringView, TextControl, TextField};
use crate::{icons, style, theme};

/// Width of a BAlert window, and of its tinted stripe down the left.
pub const ALERT_WIDTH: f32 = 380.0;
const ALERT_STRIPE: f32 = 30.0;
/// The size of an alert's icon.
pub const ALERT_ICON: f32 = 32.0;
/// The text column: from the stripe's edge, past the icon over it.
pub const ALERT_TEXT_X: f32 = ALERT_STRIPE + ALERT_ICON / 2.0 + m::WINDOW_INSET;

/// The backdrop of an alert: the stripe with `icon` straddling it, what
/// it holds in the column beside it (top down, within the window's
/// margins).
pub struct AlertFrame {
    icon: SharedString,
    children: SmallVec<[Element; 8]>,
    lower: f32,
}

impl AlertFrame {
    pub fn new(icon: impl Into<SharedString>) -> AlertFrame {
        AlertFrame { icon: icon.into(), children: SmallVec::new(), lower: 0.0 }
    }

    /// Its icon and what it holds begun `points` lower than an alert's
    /// own margin; the stripe still runs from its top. For an alert
    /// that is a page of something (a tab's panel) whose other pages
    /// begin lower than a window's margin: its first line where theirs
    /// is, so nothing jumps as the page becomes a question and back
    /// (Rex's Host window's Tweaks, Opus's look, 2026-11-27).
    pub fn lower(mut self, points: f32) -> Self {
        self.lower = points;
        self
    }
}

impl ParentElement for AlertFrame {
    fn extend(&mut self, elements: impl IntoIterator<Item = Element>) {
        self.children.extend(elements);
    }
}

impl IntoElement for AlertFrame {
    fn into_element(self) -> Element {
        let icon = self.icon.clone();
        let lower = self.lower;
        let backdrop = canvas(move |g, b| {
            let p = theme::palette();
            let stripe = Bounds::from_corners(b.origin, point(b.left() + px(ALERT_STRIPE), b.bottom()));
            style::fill_rect(g, stripe, style::c(stripe_ground(&p)));
            if !icon.is_empty() {
                // (Its art's top level with the first line's capitals, a
                // margin down: the icon's picture has room above its art,
                // and set by its box it stood that much lower than the
                // title's capitals, `icons::headroom`.)
                let s = g.scale_factor();
                let room = icons::headroom(&icon, (ALERT_ICON * s).round() as u32).map_or(0.0, |rows| rows as f32 / s);
                let top = style::snap_coord(g, b.top() + px(m::WINDOW_INSET + lower - room));
                let at = Bounds { origin: point(b.left() + px(ALERT_STRIPE - ALERT_ICON / 2.0), top), size: size(px(ALERT_ICON), px(ALERT_ICON)) };
                icons::paint(g, at, &icon);
            }
        })
        .paint_key(style::key((&self.icon, lower.to_bits())))
        .absolute()
        .inset_0();
        // (What it holds is laid out in the frame, not over it, so the
        // frame is as tall as it needs: a window that follows what it
        // shows, `WindowOptions::fits_content`, grows with a form's
        // fields. In a taller window it fills it.)
        // (Its margins are boxes of their own, not padding: taffy counts
        // a flex item's padding twice in the least it may be.)
        let gap = |w: f32, h: f32| div().w(px(w)).h(px(h)).flex_shrink_0();
        let column = div().flex_1().min_w_0().flex().flex_col().child(gap(0.0, m::WINDOW_INSET + lower)).children(self.children).child(gap(0.0, m::WINDOW_INSET));
        div().relative().size_full().flex().child(backdrop).child(gap(ALERT_TEXT_X, 0.0)).child(column).child(gap(m::WINDOW_INSET, 0.0))
    }
}

/// The stripe down an alert's left: a step darker than the panel, in a
/// dark look towards the well of an empty bar and as far from the panel
/// by contrast as the light look's step (1.25 to 1 each). (A step
/// darker by the light look's shade was 1.1 to 1 by night, "a shadow you
/// have to look for": Opus 5.5's look at Preferences' alerts,
/// 2026-11-24; lifted a step instead, lighter than the alert, the icon
/// over its edge lost its footing, the stripe "only a couple of percent"
/// from the panel: Opus's look, 2026-11-29.)
fn stripe_ground(p: &olo_theme::Palette) -> olo_theme::Rgba {
    if p.mode == olo_theme::ThemeMode::Dark { olo_theme::mix(p.panel_background, olo_theme::BLACK, 0.45) } else { p.shade(p.panel_background, 1.1) }
}

/// Buttons along the bottom right, in reading order (the default last),
/// as BeOS sets them.
pub fn button_row() -> Element {
    div().flex().flex_row().justify_end().items_center().gap(px(m::SPACING + 2.0))
}

/// An alert's title: one line, bold.
pub fn alert_title(text: impl Into<SharedString>) -> super::StringView {
    super::StringView::new(text).bold(true).height(m::LABEL_ROW)
}

/// What a password alert can be answered with besides typing, said under
/// its field (sudo's window, the polkit agent): a finger on the
/// fingerprint sensor (PAM listening for it), a touch of a security key
/// set up, and whether the password can be typed now or only once the
/// sensor gives up. None: only typing.
pub fn ways_in(finger: bool, key: bool, typing: bool) -> Option<&'static str> {
    Some(match (finger, key, typing) {
        (true, true, true) => WAYS_IN[0],
        (true, true, false) => WAYS_IN[1],
        (true, false, true) => WAYS_IN[2],
        (true, false, false) => WAYS_IN[3],
        (false, true, _) => WAYS_IN[4],
        (false, false, _) => return None,
    })
}

/// Every note [`ways_in`] gives, to tell its own from PAM's messages.
pub const WAYS_IN: [&str; 5] = [
    "Touch the fingerprint sensor or your security key, or type your password.",
    "Touch the fingerprint sensor or your security key, or wait to type your password.",
    "Touch the fingerprint sensor, or type your password.",
    "Touch the fingerprint sensor, or wait to type your password.",
    // (olo_fido::TOUCH_OR_TYPE, as Passwords says it.)
    "Touch your security key, or type your password.",
];

/// Where a password alert's conversation with PAM is (polkit's helper,
/// sudo): what it asks and what it last said. The answer is typed in a
/// [`TextField`] (a password one) beside it.
#[derive(Default)]
pub struct Conversation {
    /// PAM is waiting for an answer: (prompt, echo).
    pub prompt: Option<(String, bool)>,
    /// The latest message from PAM ("Place your finger on the reader").
    pub info: String,
    pub error: String,
    /// An answer is with PAM.
    pub checking: bool,
}

impl Conversation {
    /// An answer can be typed.
    pub fn ready(&self) -> bool {
        self.prompt.is_some() && !self.checking
    }

    /// PAM asks (again).
    pub fn ask(&mut self, prompt: String, echo: bool) {
        self.checking = false;
        self.prompt = Some((prompt, echo));
    }

    /// The answer has gone to PAM: Checking… until it says.
    pub fn sent(&mut self) {
        self.prompt = None;
        self.checking = true;
        self.error.clear();
        self.info.clear();
    }

    /// The field's label: PAM's prompt, ending in a colon.
    pub fn label(&self) -> String {
        self.prompt.as_ref().map_or("Password:".to_owned(), |(t, _)| {
            let t = t.trim();
            if t.ends_with(':') { t.to_owned() } else { format!("{t}:") }
        })
    }

    /// What shows under the field: Checking…, an error, or PAM's message,
    /// and whether it's an error.
    pub fn note(&self) -> Option<(String, bool)> {
        if self.checking {
            Some(("Checking…".to_owned(), false))
        } else if !self.error.is_empty() {
            Some((self.error.clone(), true))
        } else if !self.info.is_empty() {
            Some((self.info.clone(), false))
        } else {
            None
        }
    }
}

/// A password alert's answer field. A prompt that outgrows the label
/// column wraps above the field. Notes and errors wrap below it.
pub struct ConversationField {
    field: TextControl,
    prompt_above: Option<StringView>,
    note: Option<(String, bool)>,
}

impl ConversationField {
    /// The answer typed in `field`; keep `field` enabled only while
    /// `conv.ready()` and a password unless PAM's prompt echoes.
    pub fn new(cx: &WindowCx, conv: &Conversation, field: &Child<TextField>, divider: f32) -> ConversationField {
        let prompt = conv.label();
        let answer = TextControl::new(cx, field);
        let (answer, prompt_above) = if TextControl::label_room(&prompt) <= divider {
            (answer.label(prompt).divider(divider), None)
        } else {
            let prompt = StringView::new(prompt).wrap(true).dim(!field.read(cx).enabled());
            (answer, Some(prompt))
        };
        Self { field: answer, prompt_above, note: conv.note() }
    }

    /// A note of the alert's own instead (the passwords don't match).
    pub fn note(mut self, note: Option<(String, bool)>) -> Self {
        if note.is_some() {
            self.note = note;
        }
        self
    }
}

impl IntoElement for ConversationField {
    fn into_element(self) -> Element {
        let p = theme::palette();
        let mut col = div().w_full().flex().flex_col().gap(px(m::SPACING));
        if let Some(prompt) = self.prompt_above {
            col = col.child(prompt);
        }
        col = col.child(self.field);
        if let Some((note, error)) = self.note {
            let color = if error { style::c(p.failure) } else { style::disabled_text(&p) };
            col = col.child(StringView::new(note).wrap(true).color(color));
        }
        col
    }
}

/// A paragraph wrapped to the width it's given, in the plain font (an
/// alert's message, a description). (Agents read it as a label: text
/// says what it is.)
pub fn paragraph(text: impl Into<SharedString>) -> Element {
    div().relative().w_full().line_height(olo_interface::relative(style::LINE_HEIGHT)).child(crate::words::of(text))
}

/// How far an alert's explanation is under its question ([`message`]), and its parts apart
/// where it lists ([`explanation`]).
const QUESTION_GAP: f32 = 8.0;

/// A line of an alert's explanation that is an item of a list: what it begins with (its
/// indent and its mark, "• " or "– ") and its text.
fn list_item(line: &str) -> Option<(&str, &str)> {
    let text = line.trim_start_matches(' ');
    let mark = ["• ", "– "].into_iter().find(|mark| text.starts_with(mark))?;
    Some(line.split_at(line.len() - text.len() + mark.len()))
}

/// Whether `text` lists ([`list_item`]).
fn lists(text: &str) -> bool {
    text.split('\n').any(|line| list_item(line).is_some())
}

/// How wide an item's indent and mark are: its text begins there.
fn lead_width(lead: &str) -> f32 {
    style::text_width_app(lead, style::PLAIN_SIZE, &style::ui_font(FontWeight::NORMAL)).ceil()
}

/// An alert's explanation: a [`paragraph`]; where it lists (a line beginning "• " or "– ",
/// indented or not: a prune's parts, the files a removal takes), each item's text wraps under
/// itself, not under its mark, and an empty line is [`QUESTION_GAP`] between its parts.
fn explanation(text: &str) -> Element {
    if !lists(text) {
        return paragraph(text.to_owned());
    }
    let line = || div().relative().line_height(olo_interface::relative(style::LINE_HEIGHT));
    let mut column = div().w_full().flex().flex_col();
    for each in text.split('\n') {
        column = column.child(match list_item(each) {
            Some((lead, item)) => div()
                .w_full()
                .flex()
                .flex_row()
                .child(line().w(px(lead_width(lead))).flex_shrink_0().whitespace_nowrap().child(lead.to_owned()))
                .child(line().flex_1().min_w_0().child(item.to_owned()))
                .into_element(),
            None if each.is_empty() => div().h(px(QUESTION_GAP)).flex_shrink_0().into_element(),
            None => paragraph(each.to_owned()),
        });
    }
    column.into_element()
}

/// The height of [`explanation`] wrapped to `width`.
fn explanation_height(text: &str, width: f32) -> f32 {
    if !lists(text) {
        return paragraph_height(text, width);
    }
    let (mut lines, mut gaps) = (0, 0);
    for each in text.split('\n') {
        match list_item(each) {
            Some((lead, item)) => lines += lines_of(item, width - lead_width(lead)),
            None if each.is_empty() => gaps += 1,
            None => lines += lines_of(each, width),
        }
    }
    (lines as f32 * style::PLAIN_SIZE * style::LINE_HEIGHT + gaps as f32 * QUESTION_GAP).ceil()
}

/// An alert's message: where it is a question and what it means, a blank
/// line between ("Restart the Window Server?\n\nThe screen goes blank
/// …"), the question in bold and the rest under it, [`QUESTION_GAP`]
/// apart, as a person reads the question first; otherwise a
/// [`paragraph`]. (Both at one size, the question read as the first line
/// of a paragraph: Opus's look at About's Software Update. Only the
/// alert's: a paragraph's text elsewhere, an answer in the palette, has
/// paragraphs of its own.)
pub fn message(text: impl Into<SharedString>) -> Element {
    let text: SharedString = crate::words::of(text);
    match text.split_once("\n\n") {
        Some((question, rest)) => div()
            .w_full()
            .flex()
            .flex_col()
            .child(div().relative().w_full().line_height(olo_interface::relative(style::LINE_HEIGHT)).font_weight(FontWeight::BOLD).child(question.to_owned()))
            .child(div().h(px(QUESTION_GAP)).flex_shrink_0())
            .child(explanation(rest))
            .into_element(),
        None => explanation(&text),
    }
}

/// The height of [`message`] wrapped to `width`.
pub fn message_height(text: &str, width: f32) -> f32 {
    match text.split_once("\n\n") {
        Some((question, rest)) => {
            let mut wrapper = olo_interface::text_system().line_wrapper(style::ui_font(FontWeight::BOLD), px(style::PLAIN_SIZE));
            let lines: usize = question.split('\n').map(|line| 1 + wrapper.wrap_line(&[olo_interface::LineFragment::text(line)], px(width)).count()).sum();
            (lines as f32 * style::PLAIN_SIZE * style::LINE_HEIGHT).ceil() + QUESTION_GAP + explanation_height(rest, width)
        }
        None => explanation_height(text, width),
    }
}

/// The height of `text` wrapped to `width` in the plain font, for sizing
/// a window before it opens.
pub fn paragraph_height(text: &str, width: f32) -> f32 {
    (lines_of(text, width) as f32 * style::PLAIN_SIZE * style::LINE_HEIGHT).ceil()
}

/// How many lines `text` takes wrapped to `width` in the plain font.
fn lines_of(text: &str, width: f32) -> usize {
    let font = style::ui_font(FontWeight::NORMAL);
    let mut wrapper = olo_interface::text_system().line_wrapper(font, px(style::PLAIN_SIZE));
    text.split('\n').map(|line| 1 + wrapper.wrap_line(&[olo_interface::LineFragment::text(line)], px(width)).count()).sum()
}

/// How wide an alert with `buttons` side by side must be (at least
/// [`ALERT_WIDTH`]): long labels widen it rather than run off its left.
pub fn alert_width(buttons: &[&str]) -> f32 {
    let font = style::ui_font(FontWeight::NORMAL);
    let each = |label: &str| ((style::text_width_app(label, style::PLAIN_SIZE, &font) + 2.0 * m::CONTROL_PAD).max(m::BUTTON_MIN_WIDTH) / 2.0).ceil() * 2.0;
    row_width(buttons.iter().map(|b| each(b)))
}

/// How wide an alert whose buttons are `widths` side by side must be.
fn row_width(widths: impl ExactSizeIterator<Item = f32>) -> f32 {
    let gaps = (m::SPACING + 2.0) * widths.len().saturating_sub(1) as f32;
    // (The default one, the last, with its ring's room either side.)
    let row = widths.sum::<f32>() + gaps + 2.0 * super::DEFAULT_RING;
    ((ALERT_TEXT_X + row + m::WINDOW_INSET).ceil()).max(ALERT_WIDTH)
}

/// How wide each of the kit's alert's buttons is: as wide as the widest,
/// as BeOS's BAlert could set them (`B_WIDTH_FROM_WIDEST`): Cancel, Don't
/// Save and Save were 80, 83 and 80 points, a row of near misses (Opus's
/// look, 2026-11-28).
fn alert_button_width(buttons: &[&str]) -> f32 {
    buttons.iter().map(|b| super::button_width(b, false)).fold(0.0, f32::max)
}

/// An alert's buttons in a row: right-aligned in reading order, the last
/// the default; with three or more, the first (Cancel, Don’t Save, Deny)
/// set apart at the text's left edge and the room between it and the
/// rest, as Haiku's BAlert and a Mac's alerts set a third button ("Align
/// Deny's left edge exactly with the text's left edge. Keep [the others]
/// as a right-aligned pair … and let the free space fall between Deny
/// and that pair": Opus 5.5's look at Passwords' approvals, 2026-11-24).
fn alert_buttons(buttons: impl IntoIterator<Item = Element>) -> Element {
    let mut buttons: Vec<Element> = buttons.into_iter().collect();
    if buttons.len() < 3 {
        return button_row().children(buttons);
    }
    let rest = buttons.split_off(1);
    let first = buttons.pop().expect("three or more");
    div().flex().flex_row().items_center().child(first).child(div().flex_1().min_w(px(m::SPACING + 2.0))).child(button_row().children(rest))
}

/// How far an alert's message is raised into its top margin, so its
/// first line's capitals stand a margin below the alert's top, level
/// with its icon's top: a line of text has that much above its capitals
/// (measured 3 pt at 1×, 1.5× and 2× in the plain size), and the margin
/// measured to the line's box left the question 19 pt down against 16
/// under the buttons (Opus 5.5, 2026-11-24: "the margin above the
/// question is 20 pt but the margin below the buttons is 15 pt. Make
/// both 16 pt").
const MESSAGE_RISE: f32 = 3.0;
/// How far the default button's ring reaches past its row: the room
/// kept under the row for it, so the ring, the lowest thing drawn,
/// stands a margin above the alert's foot (it stood 13 pt above).
const DEFAULT_RING: f32 = 3.0;

/// Which of an alert's buttons Escape takes: the one that cancels
/// ("Cancel", as the app names it, before it is said in the person's
/// language), wherever it stands; the first where none does.
fn escape_of(buttons: &[&str]) -> usize {
    buttons.iter().position(|b| *b == "Cancel").unwrap_or(0)
}

/// How tall an alert of `width` with `message` must be.
pub fn alert_height(message: &str, width: f32) -> f32 {
    let text = message_height(message, width - ALERT_TEXT_X - m::WINDOW_INSET);
    // (The message raised by what its row's ring takes below: the same height as before.)
    (m::WINDOW_INSET + (text - MESSAGE_RISE).max(ALERT_ICON) + m::WINDOW_INSET + m::CONTROL_HEIGHT + DEFAULT_RING + m::WINDOW_INSET).ceil()
}

/// Who an alert's answer goes to.
#[derive(Clone)]
enum Chosen {
    /// The window that opened it (on this looper), handed as its
    /// handlers are.
    Owner(WindowId, Rc<dyn Fn(&Option<usize>, &mut WindowCx)>),
    /// The program (from the alert's own looper).
    App(Arc<dyn Fn(Option<usize>) + Send + Sync>),
}

/// An alert that answers itself unless answered in time
/// ([`open_timed_alert`]): new display settings, put back unless kept.
#[derive(Clone)]
pub struct Timeout {
    /// When it answers itself. Set it later to give more time (what it
    /// asks about changed again while it asked).
    pub at: Rc<std::cell::Cell<Instant>>,
    /// The button it answers with then.
    pub choice: usize,
    /// The line under the message, given the seconds left (whole, rounded
    /// up): "Reverting in 12 seconds."
    pub says: Rc<dyn Fn(u64) -> String>,
}

impl Timeout {
    /// The seconds left now, rounded up (0: time's up).
    fn left(&self) -> u64 {
        let left = self.at.get().saturating_duration_since(Instant::now());
        left.as_millis().div_ceil(1000) as u64
    }
}

/// An alert's window: its message and buttons.
pub struct Alert {
    icon: SharedString,
    message: SharedString,
    buttons: Vec<SharedString>,
    on_choose: Chosen,
    /// The alert has the keyboard (its keys: Escape, and Return for its
    /// default button).
    focus: FocusHandle,
    /// Answered (or closed): later clicks and keys do nothing.
    done: bool,
    /// It answers itself in time, and a wake for its next second is set.
    timeout: Option<Timeout>,
    ticking: bool,
    /// The button Escape takes (the first, usually Cancel; where the
    /// default is the safe answer, as Deny beside Delete, that one).
    escape: usize,
}

/// What an alert is told.
#[derive(Clone)]
pub enum AlertMessage {
    /// A button was chosen.
    Choose(usize),
    /// A second of its countdown is up.
    Tick,
}

impl Alert {
    fn choose(&mut self, choice: Option<usize>, cx: &mut Cx<Self>) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        self.answer(choice, cx);
        cx.close_window();
    }

    /// Says what was chosen to whoever asked (the window that opened it
    /// once this is done with: it may open another).
    fn answer(&self, choice: Option<usize>, cx: &mut Cx<Self>) {
        match self.on_choose.clone() {
            Chosen::Owner(owner, f) => cx.looper().defer(move |looper| {
                olo_interface::with_window_on(looper, owner, |cx| f(&choice, cx));
            }),
            Chosen::App(f) => f(choice),
        }
    }

    /// A timed alert's line counting down, with a wake set for when it
    /// next changes (once a second while it's open, nothing between):
    /// time up, it answers itself.
    fn countdown(&mut self, cx: &mut Cx<Self>) -> Option<Element> {
        let t = self.timeout.clone()?;
        let left = t.left();
        if !self.ticking && !self.done {
            self.ticking = true;
            // Until the seconds left go down by one (or at once, time up).
            let wait = t.at.get().saturating_duration_since(Instant::now()).saturating_sub(Duration::from_secs(left.saturating_sub(1)));
            cx.after(wait, AlertMessage::Tick);
        }
        Some(div().pt(px(m::SPACING)).child(paragraph((t.says)(left.max(1)))))
    }
}

impl View for Alert {
    type Message = AlertMessage;

    fn message(&mut self, message: AlertMessage, cx: &mut Cx<Self>) {
        match message {
            AlertMessage::Choose(i) => self.choose(Some(i), cx),
            AlertMessage::Tick => {
                self.ticking = false;
                match &self.timeout {
                    Some(t) if t.left() == 0 => {
                        let choice = t.choice;
                        self.choose(Some(choice), cx)
                    }
                    _ => cx.invalidate(),
                }
            }
        }
    }

    /// Closed from its tab: answered with nothing.
    fn close_requested(&mut self, cx: &mut Cx<Self>) -> bool {
        if !std::mem::replace(&mut self.done, true) {
            self.answer(None, cx);
        }
        true
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let n = self.buttons.len();
        let labels: Vec<&str> = self.buttons.iter().map(|b| b.as_ref()).collect();
        let each = alert_button_width(&labels);
        // (Return takes the last: the window's default button.)
        let row = alert_buttons(
            self.buttons.iter().enumerate().map(|(i, label)| super::Button::new(label.clone()).min_width(each).default(i + 1 == n).on_click(cx.msg(AlertMessage::Choose(i))).into_element()),
        );
        let countdown = self.countdown(cx);
        div()
            .size_full()
            .track_focus(&self.focus)
            // Escape takes Cancel where there is one, else the first, when
            // there's more than one (`alert`).
            .on_key_down(cx.listener(move |alert: &mut Self, e: &KeyDownEvent, cx| {
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() && n > 1 {
                    alert.choose(Some(alert.escape.min(n - 1)), cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                AlertFrame::new(self.icon.clone())
                    // (Its capitals a margin below the top, its default
                    // button's ring a margin above the foot: `MESSAGE_RISE`,
                    // `DEFAULT_RING`.)
                    .child(div().w_full().mt(px(-MESSAGE_RISE)).child(message(self.message.clone())))
                    .children(countdown)
                    .child(div().flex_1())
                    .child(row)
                    .child(div().h(px(DEFAULT_RING)).flex_shrink_0()),
            )
    }
}

/// The alert's window as asked for, and the view in it.
fn alert(title: &str, icon: &str, message: &str, buttons: &[&str], timeout: Option<Timeout>, on_choose: Chosen) -> (crate::WindowOptions, Alert) {
    // (In the person's language, where these are the app's own words:
    // they come as plain text, so they're found by what they say.)
    let (title, message) = (crate::words::of_text(title), crate::words::of_text(message));
    let (title, message): (&str, &str) = (&title, &message);
    // Escape takes Cancel, wherever it stands; the first button where
    // none says so. (It took the first whatever it said: in an alert
    // whose Cancel is last, the default, Escape did the very thing being
    // asked about. Rex's "Stop 2 subagents?" stopped them on Escape,
    // 2026-11-26, found when a test's Escape sent a real stop.)
    let escape = escape_of(buttons);
    let said: Vec<SharedString> = buttons.iter().map(|b| crate::words::of_text(b)).collect();
    let labels: Vec<&str> = said.iter().map(|b| b.as_ref()).collect();
    let buttons: &[&str] = &labels;
    let each = alert_button_width(buttons);
    let width = row_width(buttons.iter().map(|_| each));
    // The countdown's line under the message, as long as it gets.
    let shown = match &timeout {
        Some(t) => format!("{message}\n{}", (t.says)(t.left().max(1))),
        None => message.to_owned(),
    };
    let height = alert_height(&shown, width) + if timeout.is_some() { m::SPACING } else { 0.0 };
    let alert = Alert {
        icon: SharedString::from(icon.to_owned()),
        message: SharedString::from(message.to_owned()),
        buttons: buttons.iter().map(|b| SharedString::from(b.to_string())).collect(),
        on_choose,
        focus: FocusHandle::new(),
        done: false,
        timeout,
        ticking: false,
        escape,
    };
    (crate::WindowOptions::alert(title.to_owned(), width, height), alert)
}

/// Opens a BAlert over this window: `message` beside `icon`, `buttons`
/// along the bottom (the last the default, Return; Escape the first when
/// there's more than one); `on_choose` (handed this window, as its
/// handlers are: `cx.msg_with(|choice: &Option<usize>| ..)`) gets the one
/// chosen, or None if it was closed from its tab.
pub fn open_alert(cx: &mut WindowCx, title: &str, icon: &str, message: &str, buttons: &[&str], on_choose: impl Fn(&Option<usize>, &mut WindowCx) + 'static) -> Option<LocalWindow<Alert>> {
    open(cx, title, icon, message, buttons, None, Rc::new(on_choose))
}

/// Opens a BAlert as [`open_alert`] does that answers itself with
/// `timeout.choice` when its time is up, the seconds left counting down
/// under the message ("Reverting in 12 seconds."): a change that may
/// have left the person unable to answer (a display gone dark), undone
/// unless they keep it. `on_choose` gets the choice either way.
pub fn open_timed_alert(
    cx: &mut WindowCx,
    title: &str,
    icon: &str,
    message: &str,
    buttons: &[&str],
    timeout: Timeout,
    on_choose: impl Fn(&Option<usize>, &mut WindowCx) + 'static,
) -> Option<LocalWindow<Alert>> {
    open(cx, title, icon, message, buttons, Some(timeout), Rc::new(on_choose))
}

fn open(cx: &mut WindowCx, title: &str, icon: &str, message: &str, buttons: &[&str], timeout: Option<Timeout>, on_choose: Rc<dyn Fn(&Option<usize>, &mut WindowCx)>) -> Option<LocalWindow<Alert>> {
    let (options, alert) = alert(title, icon, message, buttons, timeout, Chosen::Owner(cx.window_id(), on_choose));
    crate::open_window_here(cx, options, move |cx| {
        cx.activate_window();
        alert.focus.focus(cx);
        alert
    })
}

/// Opens a BAlert for the program, from any thread (a service with no
/// window to ask from): on a looper of its own; `on_choose` is called
/// there with the button chosen, or None if it was closed from its tab.
pub fn open_app_alert(title: &str, icon: &str, message: &str, buttons: &[&str], on_choose: impl Fn(Option<usize>) + Send + Sync + 'static) -> WindowHandle<Alert> {
    let (title, icon, message) = (title.to_owned(), icon.to_owned(), message.to_owned());
    let buttons: Vec<String> = buttons.iter().map(|b| b.to_string()).collect();
    let on_choose: Arc<dyn Fn(Option<usize>) + Send + Sync> = Arc::new(on_choose);
    // (Sized here: text is measured on any thread.)
    let labels: Vec<&str> = buttons.iter().map(String::as_str).collect();
    let (options, _) = alert(&title, &icon, &message, &labels, None, Chosen::App(on_choose.clone()));
    crate::open_window(options, move |cx| {
        cx.activate_window();
        let labels: Vec<&str> = buttons.iter().map(String::as_str).collect();
        let alert = alert(&title, &icon, &message, &labels, None, Chosen::App(on_choose)).1;
        alert.focus.focus(cx);
        alert
    })
}

/// [`open_app_alert`] whose Escape takes button `escape` rather than the
/// first: an alert whose default (the last, Return) is the safe answer
/// to something that can't be taken back ("Delete", then "Deny": both
/// keys deny, the click deletes).
pub fn open_app_alert_escaping(title: &str, icon: &str, message: &str, buttons: &[&str], escape: usize, on_choose: impl Fn(Option<usize>) + Send + Sync + 'static) -> WindowHandle<Alert> {
    let (title, icon, message) = (title.to_owned(), icon.to_owned(), message.to_owned());
    let buttons: Vec<String> = buttons.iter().map(|b| b.to_string()).collect();
    let on_choose: Arc<dyn Fn(Option<usize>) + Send + Sync> = Arc::new(on_choose);
    let labels: Vec<&str> = buttons.iter().map(String::as_str).collect();
    let (options, _) = alert(&title, &icon, &message, &labels, None, Chosen::App(on_choose.clone()));
    crate::open_window(options, move |cx| {
        cx.activate_window();
        let labels: Vec<&str> = buttons.iter().map(String::as_str).collect();
        let mut alert = alert(&title, &icon, &message, &labels, None, Chosen::App(on_choose)).1;
        alert.escape = escape;
        alert.focus.focus(cx);
        alert
    })
}

/// What's to become of changes not saved yet, as [`ask_to_save`] was
/// answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsaved {
    Save,
    DontSave,
}

/// Asks whether to save the changes to `name` before `doing` ("closing",
/// "reverting", "moving on"): the same question with the same buttons in
/// every app, Cancel, Don’t Save and Save (the default), as BeOS's
/// StyledEdit asked it. `then` hears Save or Don’t Save, or None for
/// Cancel, Escape or the alert closed (carry on as if nothing was
/// asked). The alert's window, for an app that brings it forward when
/// asked again.
pub fn ask_to_save(cx: &mut WindowCx, app: &str, name: &str, doing: &str, then: impl Fn(&Option<Unsaved>, &mut WindowCx) + 'static) -> Option<LocalWindow<Alert>> {
    // (The question in bold over what it means, as every alert of the
    // kit's says it: the question alone, in the body's weight, read as
    // a weaker, other kind of alert beside Erase's: Opus's look,
    // 2026-11-28.)
    let message = format!("Save changes to “{name}” before {doing}?\n\nYour changes will be lost if you don’t save them.");
    open_alert(cx, app, "warning", &message, &["Cancel", "Don’t Save", "Save"], move |choice, cx| {
        then(
            &match choice {
                Some(1) => Some(Unsaved::DontSave),
                Some(2) => Some(Unsaved::Save),
                _ => None,
            },
            cx,
        )
    })
}

#[cfg(test)]
mod tests {
    /// The stripe is darker than the panel in both looks, by about as
    /// much contrast in each (Opus's look, 2026-11-29: by night it was
    /// lighter, and nearly gone).
    #[test]
    fn the_stripe_steps_down_alike_by_day_and_night() {
        let (light, dark) = (olo_theme::Palette::light(), olo_theme::Palette::dark());
        let step = |p: &olo_theme::Palette| {
            let s = super::stripe_ground(p);
            assert!(olo_theme::luminance(s) < olo_theme::luminance(p.panel_background), "{:?}: darker than the panel", p.mode);
            olo_theme::contrast(s, p.panel_background)
        };
        let (by_day, by_night) = (step(&light), step(&dark));
        assert!(by_night >= 1.18 && (by_night - by_day).abs() <= 0.08, "{by_day} by day, {by_night} by night");
    }

    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use super::{Timeout, escape_of};

    /// Escape never does the thing asked about: it takes Cancel wherever
    /// Cancel stands, and the first button where there is none.
    #[test]
    fn escape_takes_cancel_wherever_it_stands() {
        assert_eq!(escape_of(&["Cancel", "Delete"]), 0);
        assert_eq!(escape_of(&["Stop All", "Cancel"]), 1, "Cancel last, the default: Escape is not Stop All");
        assert_eq!(escape_of(&["Turn On", "Cancel"]), 1);
        assert_eq!(escape_of(&["Cancel", "Keep Both", "Replace"]), 0);
        assert_eq!(escape_of(&["Deny", "Allow"]), 0);
        assert_eq!(escape_of(&["OK"]), 0);
    }

    fn timeout(left: Duration) -> Timeout {
        Timeout { at: Rc::new(Cell::new(Instant::now() + left)), choice: 0, says: Rc::new(|n| format!("{n}")) }
    }

    #[test]
    fn the_seconds_left_round_up_and_end_at_nought() {
        assert_eq!(timeout(Duration::from_millis(14_200)).left(), 15);
        assert_eq!(timeout(Duration::from_millis(900)).left(), 1);
        assert_eq!(timeout(Duration::ZERO).left(), 0);
        // More time given while it asks.
        let t = timeout(Duration::from_millis(2_500));
        t.at.set(Instant::now() + Duration::from_secs(10) + Duration::from_millis(500));
        assert_eq!(t.left(), 11);
    }
}
