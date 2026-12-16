//! Agent Pins: small windows of the agents' own making, pinned in a tab (Ben, 2026-12-04:
//! "the agents themselves are able to generate custom widgets to pin e.g. a 'Standup'
//! widget or a 'Burn Down' widget … build them up from primitives/building blocks with
//! the view layer and the data json layer … like rex panes that agents create but more
//! native so they can fully customize and control the ux even making it interactive so
//! that there can be forms etc on there or buttons that when clicked get sent back to
//! the agent that owns that widget").
//!
//! A pin is two layers of JSON its agent sets with `oa pin` (`olo_armada_proto::PinInfo`):
//!
//! - **the view**, a tree of blocks, each `{"type": …}`: `column` and `row` (`children`),
//!   `heading`, `text`, `stat` (a figure under its label), `progress`, `list`, `table`,
//!   `grid` (rows of words and buttons that wrap, the kit's `WrapTable`), `chart` (lines
//!   over `labels`), `picture` and `pictures` (the pin's own, `pin_pictures`), `command`
//!   (a line to copy, never run), `divider`, and what a person fills in and presses:
//!   `field`, `checkbox`, `select`, `button`, and `attach` (files for the pin's owner,
//!   sent with a press: `pin_attach.rs`);
//! - **the data**, which a string of the view reads with `{{path.to.value}}`: alone, the
//!   value itself (a list's items, a chart's values); among other words, its text.
//!
//! Every block is drawn with the kit's own controls, so a pin looks like the rest of Olo
//! in every look and at every scale, and is read and driven by agents as any window is.
//! A button says its `action` to the pin's owner, with what the pin's fields hold
//! (`Request::PinAction`: the daemon types it to that agent as the person's own words);
//! one in a grid's row says the row's `key` too, and the row says it was pressed, its
//! buttons off, until the pin is set again.
//! A block the app doesn't know is said where it would be, for its agent to see.
//!
//! A pin sits in the tab's columns, or across the whole tab above them where its agent
//! asks (`oa pin set --wide on`) or the person chooses it (its menu's Full Width: theirs
//! wins, kept by the daemon, `Request::PinPlace`).
//!
//! A pin its agent gave a source (`oa pin source`: a command of its own the daemon runs
//! while the pins are in front of someone, its output the pin's data) says so in its foot
//! (how often it updates, paused and by whom, or that its updates are failing and why),
//! and its menu updates it now, pauses or resumes its updates, and stops them
//! (`Request::PinSource`): the person's to do, whoever's agent's it is.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use olo_armada_proto::PinInfo;
use olo_armada_proto::pin_source::{PinSource, SourceAsk};
use olo_kit::{
    ClipboardItem, MouseDownEvent, Pixels, Point, ScrollHandle,
    widgets::{BBox, Graph, ScrollView, Series, WrapColumn, WrapTable, separator},
};
use serde_json::Value;

use super::*;
use crate::pin_pictures::{self, Decoded, Failure, PictureWindow, PinPictures, Shown, Start};

// (A pin's files: their rows, their saving.)
#[path = "pin_files.rs"]
pub(crate) mod pin_files;
pub(crate) use pin_files::FilesMsg;
// (The blocks of sections, steps, callouts, times and facts: a file of their own.)
mod blocks;
// (What became of a press, said at the control pressed.)
mod press;
// (A pin's attach blocks: what a person attaches, held for the pin and its owner.)
#[path = "pin_attach.rs"]
pub(crate) mod pin_attach;

/// What the tab keeps between two drawings of it: what the person has put in each pin's
/// controls, by pin and by the control's id, and each table's list.
#[derive(Default)]
pub struct PinsPane {
    /// No pin's button is the window's default: the window asks something across it (the
    /// settings notice's Start Fresh?), whose answer is.
    pub(crate) defaults_held: bool,
    fields: HashMap<(String, String), Child<TextField>>,
    /// Only the enabled buttons in the current drawing can take Return.
    buttons: HashMap<String, Vec<PinsMsg>>,
    enter_hint: Option<(String, String)>,
    checks: HashMap<(String, String), bool>,
    choices: HashMap<(String, String), usize>,
    tables: HashMap<(String, usize), ListModel>,
    /// How the person sorted each pin's table, by its list's id ("pin/PROJECT/PIN/table-N":
    /// neither a project's id nor a pin's name has a "/"): the title of the column as its
    /// agent gave it, and ascending (kept with the window's other tables' sorts). A pin's
    /// go when its project's pins come without it; another project's stay.
    pub(crate) sorts: std::collections::BTreeMap<String, (String, bool)>,
    scroll: ScrollHandle,
    updates: ScrollHandle,
    /// The pins' pictures, fetched and made.
    pub(crate) pictures: PinPictures,
    /// This app's presses its host doesn't show yet, by a serial of their own: on their way,
    /// refused, or sent to a host that keeps none (`press::Local`). What a press became
    /// once its host shows it is its host's, the same in every app.
    locals: std::collections::BTreeMap<u64, press::Local>,
    serial: u64,
    /// The presses said at a control of the pin being drawn, by id ("" this app's own):
    /// the line at the pin's foot says its latest only where no control did.
    said_at: HashSet<String>,
    /// A row block's buttons are being drawn: what became of their press is said under the
    /// row, not under each.
    in_row_block: bool,
    /// The grids of the pin being drawn so far: each grid's place.
    grids: usize,
    /// The connections this app has taken so far: a failure met on another is tried again.
    pub(crate) link: u64,
    /// The grid row whose cells are being drawn.
    row: Option<RowDrawn>,
    /// What is drawn came out of the pin's data, not its view: its words are as they are,
    /// never read against the data again.
    literal: bool,
    /// A command block whose Copy was just pressed, by its id: it says "Copied" a while.
    copied: Option<String>,
    /// Each command block's scroller and its longest line, by pin and place.
    commands: HashMap<(String, usize), CommandKept>,
    /// The connection its pictures are fetched on and its buttons pressed through, and
    /// the tree the pins are of (the app's, as it draws them).
    pub(crate) conn: Option<Arc<crate::transport::ArmadaConn>>,
    pub(crate) tree: Option<String>,
    /// While a pin is drawn for its agent (`pin_draw`): what each block decided to fit
    /// ("stat “Velocity”: its label on two lines"), said to the agent. None in the tab.
    pub(crate) decided: Option<Vec<String>>,
    /// The widths the tab last gave a column of pins and a pin across it, as drawn for the
    /// person (a pin drawn for its agent is drawn at them too).
    pub(crate) widths: Option<(f32, f32)>,
    /// The person the pins are drawn for (their handle): a pause of theirs is "by you". None
    /// in a pin drawn for its agent, which names them.
    pub(crate) me: Option<String>,
    /// Pins whose Update Now is on its way: their foot says so, until the daemon answers.
    updating: std::collections::HashSet<String>,
    /// Stop Updating's alert, while it is open: its serial, the pin, its window; and, for
    /// the tests, what it says.
    stopping: Option<Stopping>,
    /// Its pins' files: which are saved here, and the save under way.
    pub(crate) files: pin_files::PinFiles,
    /// Each `time` block's words (and a step's `since`), by pin and place: a view of its own,
    /// so as its age's words change only they are said again (`blocks::PinTime`).
    times: HashMap<(String, usize, usize), Child<blocks::PinTime>>,
    /// Whether the host keeps a section's fold (`PINS_SECTION_FOLDS`); and where it doesn't,
    /// the folds made in this window, by pin and section id, gone with it.
    pub(crate) sections_kept: bool,
    sections_here: HashMap<(String, String), bool>,
    /// Whether the host keeps that a press's item was acted on (`PinPress::acted`,
    /// `PINS_FEEDBACK`): then a grid row's or a tick's press ends by that alone, never by
    /// what its item shows now.
    pub(crate) acts_kept: bool,
    /// The pins the person hadn't seen as they are when the tab came into view, marked by
    /// their titles (pinned: `true`; else changed) until it is left (`ArmadaApp::pins_looked`).
    pub(crate) marks: HashMap<String, bool>,
    /// A pin to bring into view once the tab is next laid out (a note about it pressed).
    pub(crate) reveal: Option<String>,
    anchor_top: Option<Pixels>,
    restore_offset: Option<f32>,
    /// How many times a pin was asked to be brought into view: the key of its holder while
    /// it waits, new at each, so it is a node of its own, laid out anew (one matched to the
    /// box's own node by its place hadn't moved, and never said where it was).
    reveals: u64,
    /// Each pin owner's program and whether it runs, for its press's line (a receipt in
    /// words): the tab's, as it draws. None for a pin drawn for its agent.
    pub(crate) owners: HashMap<String, (CliKind, bool)>,
    /// What the person attached to each attach block, by its slot: this app's alone until
    /// a press sends it.
    attached: HashMap<crate::attachments::PinSlot, pin_attach::Held>,
    /// The attach block the keyboard is in, where it is: Edit ▸ Paste attaches there.
    pub(crate) attach_keyboard: Option<crate::attachments::PinSlot>,
    /// The host the pins are of (the app's key for it).
    host: String,
    /// Why the attach blocks of the pin being drawn can't take files, where they can't (the
    /// app's, as it draws each pin; none in a pin drawn for its agent).
    attach_why: Option<String>,
    /// What goes with a press on its way, by block: taken out of the block while it goes, as
    /// the bar's files are, and back on it where the press doesn't go.
    pressing: HashMap<crate::attachments::PinSlot, pin_attach::Held>,
    /// How far putting a press's files in its owner's folder is, by block.
    attach_progress: HashMap<crate::attachments::PinSlot, crate::transfers::Progress>,
    /// Why a press with a block's files didn't go, said on the block till it changes.
    attach_said: HashMap<crate::attachments::PinSlot, String>,
}

/// Stop Updating's alert, open.
pub(crate) struct Stopping {
    serial: u64,
    pin: String,
    window: Option<olo_kit::LocalWindow<olo_kit::widgets::Alert>>,
    #[cfg(test)]
    said: String,
}

/// The least share a block of a row is given beside the others: fewer, and the row folds
/// into lines of as many as have it.
const ROW_SHARE: f32 = 84.0;
/// The least a progress bar is beside its figure: less, and the figure goes under it.
const BAR_LEAST: f32 = 40.0;
/// The least a table's column is, where its view gives it no width.
const TABLE_COLUMN_LEAST: f32 = 48.0;
/// The most points a chart's series has: the rest aren't drawn.
pub(crate) const MOST_POINTS: usize = olo_armada_proto::pin_view::MOST_POINTS;

/// Words a block shows: what doesn't show as itself taken out, cut to `most` characters.
fn clean(words: &str, most: usize) -> String {
    shown(words, most, false).0
}

/// A small label (a stat's, a field's) as it is drawn `width` across: on one line where it
/// fits; else on two, as many words on the first as fit, the second cut where a word ends;
/// a first word wider than the line, cut. And what was done, where it wasn't one line.
fn label_lines(label: String, width: f32) -> (Element, Option<&'static str>) {
    let measure = |t: &str| f32::from(style::text_width(SharedString::from(t.to_owned()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
    let line = |t: String| StringView::new(t).small(true).dim(true).cut_words(true).height(m::LABEL_ROW).into_element();
    if label.is_empty() || measure(&label) <= width {
        return (line(label), None);
    }
    let mut split = None;
    for (at, _) in label.match_indices(' ') {
        if measure(label[..at].trim_end()) > width {
            break;
        }
        split = Some(at);
    }
    let Some(at) = split else { return (line(label), Some("its label cut")) };
    let (first, second) = (label[..at].trim_end().to_owned(), label[at..].trim_start().to_owned());
    let said = if measure(&second) > width { "its label on two lines, then cut" } else { "its label on two lines" };
    (div().flex().flex_col().w_full().child(line(first)).child(line(second)).into_element(), Some(said))
}

/// How often a pin's source updates it, in words: "updates every 30 s", "updates every
/// minute", "updates every 5 min", "updates every hour", "updates every 2 h".
fn updates_every(secs: u32) -> String {
    match secs {
        60 => olo_kit::words::tr("updates every minute").to_owned(),
        3600 => olo_kit::words::tr("updates every hour").to_owned(),
        s if s % 3600 == 0 => olo_kit::tr!("updates every {} h", s / 3600),
        s if s >= 60 && s % 60 == 0 => olo_kit::tr!("updates every {} min", s / 60),
        s => olo_kit::tr!("updates every {} s", s),
    }
}

/// Who paused a pin's updates, in words: a person's pause ("@sam") is "by you" where it is
/// `me`'s, else by their name; an agent's by its handle.
fn paused_said(by: &str, me: Option<&str>) -> String {
    match by.strip_prefix('@') {
        Some(person) if Some(person) == me => olo_kit::words::tr("updates paused by you").to_owned(),
        Some(person) => olo_kit::tr!("updates paused by {}", person),
        None => olo_kit::tr!("updates paused by {}", by),
    }
}

/// `text` in at most two lines `width` across, small: the first as many words as fit, the
/// second the rest, cut where a word ends; and whether anything was cut.
fn two_lines(text: &str, width: f32) -> (Vec<String>, bool) {
    let measure = |t: &str| f32::from(style::text_width(SharedString::from(t.to_owned()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut lines = Vec::new();
    let mut at = 0;
    while at < words.len() && lines.len() < 2 {
        let mut end = at + 1;
        while end < words.len() && measure(&words[at..=end].join(" ")) <= width {
            end += 1;
        }
        lines.push(words[at..end].join(" "));
        at = end;
    }
    let cut = at < words.len();
    if cut && let Some(last) = lines.last_mut() {
        // (Its last words given up till "…" fits after them.)
        let mut kept: Vec<&str> = last.split(' ').collect();
        while kept.len() > 1 && measure(&format!("{}…", kept.join(" "))) > width {
            kept.pop();
        }
        *last = format!("{}…", kept.join(" "));
    }
    (lines, cut)
}

/// What Stop Updating's alert says about the pin titled `title`, `source` its: what stops,
/// the command taken off in full (on its own line, wrapped, never cut: it is what the
/// person takes off), and that the pin stays.
fn stop_updating_said(title: &str, source: &PinSource) -> String {
    format!(
        "{}\n\n{}\n{}\n\n{}",
        olo_kit::tr!("Stop “{}” updating itself?", title),
        olo_kit::tr!("{}’s command is taken off:", source.set_by),
        source.command_said(),
        olo_kit::tr!("The pin stays as it is, and {} can set a command again.", source.set_by),
    )
}

/// What draws pins: the app's Pins tab, and a pin drawn for its agent where nothing shows
/// it (`pin_draw::PinPicture`). The drawing ([`PinsPane::pin_block`]) is the same; how a
/// pin's message reaches each is its own.
pub(crate) trait PinHost: View<Message: Clone + Send> + 'static {
    fn pin_msg(msg: PinsMsg) -> Self::Message;
}

/// A button block's label (its action where it has none) and its action (its label where
/// it has none), as its view and `data` say.
fn button_words(block: &Value, data: Option<&Value>) -> (String, String) {
    let label = clean(&prop_text(block, data, "label"), MOST_LABEL);
    let action = olo_armada_proto::pin_view::button_action(block, data);
    (if label.is_empty() { action.clone() } else { label }, action)
}

/// The receipt a press's answer carries, where its host gave one.
fn receipt_of(reply: olo_armada_proto::RpcReply) -> Option<olo_armada_proto::SendReceipt> {
    match reply.data {
        Some(ResponseData::Receipts(receipts)) => receipts.into_iter().next(),
        _ => None,
    }
}

/// `request` (a press) asked of the daemon on `conn`: sent, its receipt; refused, its code
/// and words; or the connection's trouble, told the window (none).
fn send_press(conn: &crate::transport::ArmadaConn, request: Request, messenger: &olo_kit::Messenger<Msg>, from: std::sync::Weak<crate::transport::ArmadaConn>) -> Result<Option<olo_armada_proto::SendReceipt>, Option<(String, String)>> {
    match conn.call_reply(request) {
        Ok(reply) if reply.ok => Ok(receipt_of(reply)),
        Ok(reply) => Err(Some((reply.error_code.unwrap_or_default(), reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into())))),
        Err(trouble) => {
            messenger.send(Msg::CallTrouble(from, trouble));
            Err(None)
        }
    }
}

impl PinHost for ArmadaApp {
    fn pin_msg(msg: PinsMsg) -> Msg {
        Msg::Pins(msg)
    }
}

/// The grid row being drawn: its grid's place, its key; whether its buttons are off (its
/// press stands) and the action pressed; and how many of its buttons are drawn so far
/// (each its own id).
pub(crate) struct RowDrawn {
    grid: usize,
    key: String,
    held: bool,
    pressed: Option<press::At>,
    buttons: usize,
    /// Its grid folded: each cell under its column's title.
    folded: bool,
}

/// A command block's: its scroller, and its longest line's width with the words it was
/// measured for (by their hash).
#[derive(Default)]
pub(crate) struct CommandKept {
    scroll: ScrollHandle,
    measured: Option<(u64, f32)>,
}

/// The most characters of the line a pin's menu says its source runs as ("Runs as b-1: sh
/// ci.sh --json"), cut at the end past them: the menu is as wide as its widest line.
const MOST_RUNS_SAID: usize = 56;

/// How long a command's Copy says "Copied".
const COPIED_FOR: std::time::Duration = std::time::Duration::from_secs(2);

impl PinsPane {
    fn progress_bar(label: &str, figure: &str, fraction: Option<f32>) -> Element {
        let (named, read): (SharedString, SharedString) = (label.to_owned().into(), figure.to_owned().into());
        canvas(move |g, b| {
            let p = theme::palette();
            let slate = if p.mode == ThemeMode::Dark { [0x8C, 0x9D, 0xB3, 0xFF] } else { [0x5E, 0x6E, 0x84, 0xFF] };
            let bar = style::snap(g, Bounds::from_corners(point(b.left(), b.center().y - px(4.0)), point(b.right(), b.center().y + px(4.0))));
            if let Some(fraction) = fraction {
                level_bar(g, bar, fraction, Some(style::c(slate)), &p);
            } else {
                olo_kit::widgets::status::busy_bar(g, bar, 0.0, Some(style::c(slate)), &p);
            }
            g.agent(olo_kit::agent::Node { role: "ProgressBar", name: Some(named.clone()), value: Some(read.clone()), bounds: b, enabled: true, ..Default::default() });
        })
        .paint_key(style::key(("pin-progress", fraction.map(f32::to_bits), &label, &figure)))
        .flex_1()
        .min_w(px(BAR_LEAST))
        .h(px(m::LABEL_ROW))
        .into_element()
    }

    // Keep one complete report above the board even in a horizontal third.
    fn update_rows(&self, updates: &[(&PinInfo, &olo_armada_proto::PinUpdate)], width: f32, height: f32) -> Element {
        let stacked = width < 600.0;
        let row_h = if stacked { 2.0 * m::LABEL_ROW } else { m::LABEL_ROW } + m::TIGHT;
        let visible = updates.len().min(((height * 0.32 / row_h) as usize).max(1));
        let figure_w = f32::from(style::text_width("100%", style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil() + 2.0;
        let mut rows = div().flex().flex_col().w_full();
        if updates.len() > visible {
            rows = rows.px(px(m::STACK));
        }
        for (pin, update) in updates {
            let title = format!("{} · {}", pin.title, update.by);
            let note = update.note.as_deref().unwrap_or("");
            let figure = update.percent.map(|n| format!("{n}%")).unwrap_or_else(|| olo_kit::tr!("Updating…").to_owned());
            let bar = Self::progress_bar(&title, &figure, update.percent.map(|p| f32::from(p) / 100.0));
            let mut line = div().flex().flex_row().items_center().w_full().gap(px(m::STACK)).child(div().flex_1().min_w_0().child(StringView::new(title.clone()).height(m::LABEL_ROW).cut(true)));
            let detail = StringView::new(note.to_owned()).small(true).dim(true).beside(style::PLAIN_SIZE).height(m::LABEL_ROW).cut(true);
            let mut row = div().flex().flex_col().w_full().flex_shrink_0().h(px(row_h));
            if stacked {
                row = row.child(line);
                line = div().flex().flex_row().items_center().w_full().gap(px(m::STACK));
            }
            line = line.child(div().flex_1().min_w_0().child(detail)).child(div().w(px((width * 0.19).clamp(BAR_LEAST, 176.0))).flex_shrink_0().flex().child(bar));
            let mut value = div().w(px(figure_w)).flex_shrink_0().flex().justify_end();
            if update.percent.is_some() {
                value = value.child(StringView::new(figure).height(m::LABEL_ROW));
            }
            line = line.child(value);
            let tip = if note.is_empty() { title } else { format!("{title}\n{note}") };
            rows = rows.child(olo_kit::tip::on(row.child(line).into_element(), format!("pin update {}", pin.name), tip));
        }
        if updates.len() > visible {
            let h = visible as f32 * row_h + 4.0 + m::TIGHT;
            div().w_full().flex_shrink_0().h(px(h)).child(ScrollView::new(&self.updates).margin(m::TIGHT, 0.0).child(rows)).into_element()
        } else {
            rows.flex_shrink_0().into_element()
        }
    }

    /// The pane as the window was left: its tables sorted as the person had them.
    pub(crate) fn sorted(sorts: std::collections::BTreeMap<String, (String, bool)>) -> PinsPane {
        PinsPane { sorts, ..Default::default() }
    }

    /// The pins' text fields ([`ArmadaApp::edit_field`]).
    pub(crate) fn fields(&self) -> impl Iterator<Item = &Child<TextField>> {
        self.fields.values()
    }
}

#[derive(Clone)]
pub enum PinsMsg {
    Check(String, String, bool),
    Choose(String, String, usize),
    /// A pin's button: the pin, the action it says, the grid row it is in (its grid's
    /// place in the pin, its key), and its id.
    Press {
        pin: String,
        action: String,
        row: Option<(usize, String)>,
        button: String,
    },
    /// A `tick` block ticked or unticked: the pin, the tick's id and action, and the value
    /// the person gave it. A press of its own, sent with that value alone.
    Tick {
        pin: String,
        id: String,
        action: String,
        on: bool,
    },
    /// The daemon's answer to press `serial` (`press::Local`): sent, with its receipt where
    /// it gave one; or refused in its words, its code first (none: the connection's
    /// trouble, said on the status line too). What became of it is said at its control.
    Sent {
        serial: u64,
        sent: Result<Option<olo_armada_proto::SendReceipt>, Option<(String, String)>>,
        /// The attach blocks whose files went with it.
        files: Vec<crate::attachments::PinSlot>,
    },
    /// The person's Got It to what a pin asks of them.
    GotIt(String),
    Remove(String),
    /// A pin's own menu, asked for over it (the right button): which pin, and where.
    Context(String, Point<Pixels>),
    /// Pins folded to their titles (`Some(true)`), opened (`Some(false)`) or let be as their
    /// views suggest (`None`): those named, or every pin where none is.
    Fold(Vec<String>, Option<bool>),
    /// A `section` block of a pin folded (true) or opened: the pin, the section's id.
    FoldSection(String, String, bool),
    /// What the daemon said refusing a fold, where it did.
    Refused(Option<String>),
    /// A width of a pin drawn for its agent (its ask), or why it wasn't (`pin_draw`).
    DrawnForAgent(u64, Result<olo_armada_proto::PinDrawnPicture, String>),
    /// A width of a pin drawn for its agent (its ask, its column) at a scale above 1× was a
    /// PNG of more bytes than are sent: drawn again at 1× (`pin_draw`).
    DrawnAgain(u64, f32, f32, usize),
    /// Where a pin sits, the person's choice: across the whole tab, or in the columns.
    Place(String, bool),
    /// A pin's table sorted by the person (its list's id): by the column of that title,
    /// and ascending; none, as its agent gave it.
    TableSorted(String, Option<(String, bool)>),
    Typed,
    Entered(String, String),
    /// A pin's files saved, opened or shown (`pin_files`).
    Files(FilesMsg),
    /// A picture's bytes came, checked (by its SHA-256), or why not.
    Fetched(String, Result<Arc<Vec<u8>>, Failure>),
    /// A picture made at a device size, or why it couldn't be.
    Made(String, (u32, u32), Result<Arc<olo_kit::RenderImage>, String>),
    /// A picture's size (by its SHA-256) has rested.
    Rested(String, (u32, u32)),
    /// A picture opened whole (by its SHA-256), titled; and its window's, decoded.
    OpenPicture(String, String),
    Opened(String, Result<Arc<Decoded>, String>),
    /// A command block's Copy: its id, and its words.
    Copy(String, String),
    CopiedEnd(String),
    /// A pin's source asked of, by the person (its menu): updated now (`Run`), paused,
    /// resumed, or stopped (`Off`, once Stop Updating's alert says so).
    Source(String, SourceAsk),
    /// Stop Updating…: its alert opened about the pin.
    StopUpdating(String),
    /// Stop Updating's alert answered: its serial, and whether Stop Updating was chosen.
    StopAnswered(u64, bool),
    /// The daemon's answer to a source's ask: the pin, what was asked, of which project, and
    /// the project's pins as they are now, or the refusal in its words (none: the
    /// connection's trouble, said on the status line).
    SourceAnswered {
        pin: String,
        ask: SourceAsk,
        tree: String,
        answer: Result<Vec<PinInfo>, Option<String>>,
    },
    /// An attach block's (`pin_attach`).
    Attach(crate::attachments::AttachMsg),
}

// (A view read with its data as every app draws it, and as the daemon says what its caps
// cut: one copy, in the protocol's crate.)
use olo_armada_proto::pin_view::{DEEPEST, MOST_BLOCKS, MOST_ITEM, MOST_LABEL, MOST_LIST_ITEMS, MOST_TEXT, bound_value, prop, prop_flag, prop_number, prop_text, said, shown, unseen};

/// The most lines a command shows (one longer isn't offered to copy), and the most it is
/// high, scrolled past that.
const COMMAND_LINES: usize = 500;
const COMMAND_ROWS: usize = 12;

/// Whether `c` is a letter of a script written right to left. The kit draws a line's words
/// left to right, each in its own script's direction (it has no bidirectional ordering), so
/// a line that holds one doesn't read in the order it is copied.
fn right_to_left(c: char) -> bool {
    matches!(unicode_bidi::bidi_class(c), unicode_bidi::BidiClass::R | unicode_bidi::BidiClass::AL)
}

/// A command's line as it is drawn: a tab to the next eighth column, and each character
/// that doesn't show ([`unseen`]) as itself, "<U+202E>".
fn shown_line(line: &str) -> String {
    let mut out = String::new();
    let mut column = 0;
    for c in line.chars() {
        if c == '\t' {
            let to = (column / 8 + 1) * 8;
            out.extend(std::iter::repeat_n(' ', to - column));
            column = to;
        } else if unseen(c) {
            let mark = format!("<U+{:04X}>", u32::from(c));
            column += mark.chars().count();
            out.push_str(&mark);
        } else {
            out.push(c);
            column += 1;
        }
    }
    out
}

/// The widest a chart is drawn in a wide pin, in points.
const WIDE_CHART: f32 = 960.0;
/// The most a grid shows: rows, then "and N more"; columns.
const GRID_ROWS: usize = olo_armada_proto::pin_view::GRID_ROWS;
const GRID_COLUMNS: usize = olo_armada_proto::pin_view::GRID_COLUMNS;

/// Whether a grid's cell is its row's buttons: a button, or buttons alone.
fn is_buttons(cell: &Value) -> bool {
    let button = |b: &Value| b.get("type").and_then(Value::as_str) == Some("button");
    match cell {
        Value::Array(blocks) => !blocks.is_empty() && blocks.iter().all(button),
        other => button(other),
    }
}

/// The size of the words a grid's cell begins with, and whether they are monospaced; none
/// where it begins with anything else (a button, a picture, a chart) or holds nothing.
fn first_words(cell: &Value) -> Option<(f32, bool)> {
    match cell {
        Value::Null => None,
        Value::Array(blocks) => blocks.first().and_then(first_words),
        Value::Object(map) => match map.get("type").and_then(Value::as_str) {
            None | Some("text") => Some((if prop_flag(cell, "small") { style::SMALL_SIZE } else { style::PLAIN_SIZE }, prop_flag(cell, "mono"))),
            Some(_) => None,
        },
        _ => Some((style::PLAIN_SIZE, false)),
    }
}

/// A `pictures` block's cell in a wide pin, and the least width two of a before-and-after
/// pair stand side by side in.
const PICTURE_CELL: f32 = 320.0;
const PAIR_BESIDE: f32 = 480.0;

/// How far a field's, a pop-up's or a figure's label is over it: a figure's line is a
/// control's, so the labels of a figure and a pop-up side by side are level (they were 3
/// pixels apart), and so are the figure and the pop-up's choice (B4). The rhythm's closest:
/// at 5 points, a figure's box stood 5.4 points under its label at 1.5×, crowded (B4's
/// pictures).
const LABEL_OVER: f32 = m::TIGHT;

impl ArmadaApp {
    pub(crate) fn pins_message(&mut self, msg: PinsMsg, cx: &mut Cx<Self>) {
        match msg {
            PinsMsg::Typed => {
                if self.pins_pane.enter_hint.take().is_some() {
                    cx.invalidate();
                }
            }
            PinsMsg::Entered(pin, id) => {
                if !self.page_default() || self.pins_pane.sending_on(&pin).is_some() {
                    return;
                }
                let Some(info) = self.pins.iter().find(|p| p.name == pin) else { return };
                let action = olo_armada_proto::pin_view::field_actions(info).remove(&id).flatten();
                if let Some(action) = action
                    && let Some(buttons) = self.pins_pane.buttons.get(&pin)
                    && let Some(press) = buttons.iter().find(|msg| matches!(msg, PinsMsg::Press { action: a, .. } if *a == action))
                {
                    self.pins_message(press.clone(), cx);
                } else {
                    self.pins_pane.enter_hint = Some((pin, id));
                    cx.invalidate();
                }
            }
            PinsMsg::TableSorted(id, sort) => {
                match sort {
                    Some(sort) => self.pins_pane.sorts.insert(id, sort),
                    None => self.pins_pane.sorts.remove(&id),
                };
                cx.invalidate();
            }
            PinsMsg::Files(msg) => self.pin_files_message(msg, cx),
            PinsMsg::Check(pin, id, on) => {
                self.pins_pane.checks.insert((pin, id), on);
                cx.invalidate();
            }
            PinsMsg::Choose(pin, id, chosen) => {
                self.pins_pane.choices.insert((pin, id), chosen);
                cx.invalidate();
            }
            PinsMsg::Press { pin, action, row, button } => {
                if self.pins.iter().any(|p| p.name == pin && p.updating.is_some()) {
                    return;
                }
                self.pins_pane.enter_hint = None;
                let Some(tree_id) = self.active_tree.clone() else { return };
                // What the pin's controls hold, by their ids.
                let mut values = serde_json::Map::new();
                for ((of, id), field) in &self.pins_pane.fields {
                    if *of == pin {
                        values.insert(id.clone(), Value::String(field.read(cx).text().to_owned()));
                    }
                }
                for ((of, id), on) in &self.pins_pane.checks {
                    if *of == pin {
                        values.insert(id.clone(), Value::Bool(*on));
                    }
                }
                if let Some(info) = self.pins.iter().find(|p| p.name == pin) {
                    let mut options: HashMap<String, Vec<String>> = HashMap::new();
                    collect_selects(&info.view, Some(&info.data), &mut options, 0);
                    for ((of, id), chosen) in &self.pins_pane.choices {
                        if *of == pin
                            && let Some(option) = options.get(id).and_then(|o| o.get(*chosen))
                        {
                            values.insert(id.clone(), Value::String(option.clone()));
                        }
                    }
                }
                let Some(info) = self.pins.iter().find(|p| p.name == pin).cloned() else { return };
                let owner = info.owner.clone();
                let Some(conn) = self.conn.clone() else {
                    self.say(olo_kit::tr!("Not connected to olo-armadad.").to_owned(), true, cx);
                    cx.invalidate();
                    return;
                };
                let (messenger, from) = (cx.messenger(), Arc::downgrade(&conn));
                let Some((grid, row)) = row else {
                    // (One press at a time a pin: pressed again, or another of its buttons,
                    // while one is on its way, nothing more is sent.)
                    if self.pins_pane.sending_on(&pin).is_some() {
                        return;
                    }
                    // (What is attached to its blocks goes with it, checked again against the
                    // pin as it is shown now: what was held for another owner goes to nobody.)
                    let Ok(files) = self.press_files(&pin, cx) else { return };
                    let serial = self.pins_pane.local_press(&info, &action, None, button, None);
                    let told = cx.messenger();
                    let slots: Vec<crate::attachments::PinSlot> = files.iter().map(|(slot, _)| slot.clone()).collect();
                    let request = Request::PinAction { tree_id: tree_id.clone(), name: pin.clone(), action, values: Value::Object(values), attached: None, grid: None, ticked: None };
                    cx.work(
                        move || {
                            let mut request = request;
                            // (Its files put in the owner's folder first, by block: one that can't
                            // be sends none of the press, and nothing is left there.)
                            let put = match pin_attach::put_press_files(&conn, &tree_id, &owner, files, &told) {
                                Ok(put) => put,
                                Err(why) => return Err(Some((pin_attach::FILES_NOT_PUT.to_owned(), why))),
                            };
                            if let Request::PinAction { attached, .. } = &mut request {
                                attached.clone_from(&put);
                            }
                            match conn.call_reply(request) {
                                Ok(reply) if reply.ok => Ok(receipt_of(reply)),
                                Ok(reply) => {
                                    // (Refused: its files, put for it alone, taken away again.)
                                    pin_attach::take_press_files(&conn, &tree_id, put);
                                    Err(Some((reply.error_code.unwrap_or_default(), reply.error.unwrap_or_else(|| "daemon error".into()))))
                                }
                                Err(trouble) => {
                                    messenger.send(Msg::CallTrouble(from, trouble));
                                    Err(None)
                                }
                            }
                        },
                        move |sent| Msg::Pins(PinsMsg::Sent { serial, sent, files: slots }),
                    );
                    cx.invalidate();
                    return;
                };
                // (Pressed again before it was drawn off, two clicks in one frame: asked once.
                // A row's press stands from now, its buttons off; refused, or never answered,
                // the row stands as it was, said at its foot, and can be pressed again.)
                if self.pins_pane.row_press(&info, grid, &row).is_some_and(|at| self.pins_pane.stands(&info, &at, false)) {
                    return;
                }
                values.insert("row".into(), Value::String(row.clone()));
                let serial = self.pins_pane.local_press(&info, &action, Some((grid, row)), button, None);
                // (A row's press carries no files: they go with the pin's own buttons.)
                let request = Request::PinAction { tree_id, name: pin, action, values: Value::Object(values), attached: None, grid: u32::try_from(grid).ok(), ticked: None };
                cx.work(move || send_press(&conn, request, &messenger, from), move |sent| Msg::Pins(PinsMsg::Sent { serial, sent, files: Vec::new() }));
                cx.invalidate();
            }
            PinsMsg::Tick { pin, id, action, on } => {
                if self.pins.iter().any(|p| p.name == pin && p.updating.is_some()) {
                    return;
                }
                let Some(tree_id) = self.active_tree.clone() else { return };
                // (One press at a time a pin, as its buttons' are.)
                if self.pins_pane.sending_on(&pin).is_some() {
                    return;
                }
                let Some(info) = self.pins.iter().find(|p| p.name == pin).cloned() else { return };
                let Some(conn) = self.conn.clone() else {
                    self.say(olo_kit::tr!("Not connected to olo-armadad.").to_owned(), true, cx);
                    cx.invalidate();
                    return;
                };
                // (The person's tick from the press till its agent acts on it: its host keeps
                // it, for every app.)
                let serial = self.pins_pane.local_press(&info, &action, None, format!("pin {pin} tick {id}"), Some(on));
                // (Its own value alone: a tick sends none of the pin's fields, as no form's
                // submit.)
                let values = serde_json::json!({ id: on });
                let (messenger, from) = (cx.messenger(), Arc::downgrade(&conn));
                // (Nor any file attached to the pin: those go with its own buttons.)
                let request = Request::PinAction { tree_id, name: pin, action, values, attached: None, grid: None, ticked: Some(on) };
                cx.work(move || send_press(&conn, request, &messenger, from), move |sent| Msg::Pins(PinsMsg::Sent { serial, sent, files: Vec::new() }));
                cx.invalidate();
            }
            PinsMsg::Sent { serial, sent, files } => {
                let Some(own) = self.pins_pane.locals.get(&serial) else { return };
                let (pin, of_pin) = (own.pin.clone(), own.row.is_none() && own.press.ticked.is_none());
                // (What went with it gone from its blocks; not sent, back on them, and why
                // said there: not at its button too.)
                let went = sent.as_ref().map(|_| ()).map_err(Clone::clone);
                if self.press_files_ended(&files, &went, cx) {
                    self.pins_pane.locals.remove(&serial);
                } else {
                    self.pins_pane.local_answered(serial, &sent, &self.pins);
                }
                // (Its fields' words went: emptied, but where the view says to keep them. Check
                // boxes and choices stay as they are; a row's press and a tick's send no field.)
                if sent.is_ok() && of_pin {
                    let mut kept = HashSet::new();
                    if let Some(info) = self.pins.iter().find(|p| p.name == pin) {
                        collect_kept(&info.view, &mut kept, 0);
                    }
                    for ((of, id), field) in &self.pins_pane.fields {
                        if *of == pin && !kept.contains(id) {
                            field.update(cx, |f, cx| f.set_text("", cx));
                        }
                    }
                }
                cx.invalidate();
            }
            PinsMsg::GotIt(pin) => {
                let Some(tree_id) = self.active_tree.clone() else { return };
                self.run_daemon_action(Request::PinAttention { tree_id, name: pin, why: None }, String::new(), cx);
            }
            PinsMsg::Fold(names, fold) => {
                let Some(tree_id) = self.active_tree.clone() else { return };
                // (At once here, as the person asked; the daemon's word, when it comes, is
                // what every app shows.)
                for pin in self.pins.iter_mut().filter(|p| names.is_empty() || names.contains(&p.name)) {
                    match fold {
                        Some(fold) => pin.folds.insert(String::new(), fold),
                        None => pin.folds.remove(""),
                    };
                }
                cx.invalidate();
                // (Asked alone, with no snapshot after: the pins' own push brings what the
                // daemon keeps. Refused, the refusal is said and the next push puts it back.)
                let Some(conn) = self.conn.clone() else { return };
                let (messenger, from) = (cx.messenger(), Arc::downgrade(&conn));
                cx.work(
                    move || match conn.call_reply(Request::PinFold { tree_id, names, fold, ids: Vec::new() }) {
                        Ok(reply) if reply.ok => None,
                        Ok(reply) => Some(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into())),
                        Err(trouble) => {
                            messenger.send(Msg::CallTrouble(from, trouble));
                            None
                        }
                    },
                    |refused| Msg::Pins(PinsMsg::Refused(refused)),
                );
            }
            PinsMsg::FoldSection(pin, id, fold) => {
                // (Kept by the host where it keeps them: at once here, and its word, when it
                // comes, what every app shows. A host older would fold the whole pin: the
                // fold stays in this window.)
                if !self.pins_pane.sections_kept {
                    self.pins_pane.sections_here.insert((pin, id), fold);
                    cx.invalidate();
                    return;
                }
                let Some(tree_id) = self.active_tree.clone() else { return };
                if let Some(info) = self.pins.iter_mut().find(|p| p.name == pin) {
                    info.folds.insert(id.clone(), fold);
                }
                cx.invalidate();
                let Some(conn) = self.conn.clone() else { return };
                let (messenger, from) = (cx.messenger(), Arc::downgrade(&conn));
                let request = Request::PinFold { tree_id, names: vec![pin], fold: Some(fold), ids: vec![id] };
                cx.work(
                    move || match conn.call_reply(request) {
                        Ok(reply) if reply.ok => None,
                        Ok(reply) => Some(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into())),
                        Err(trouble) => {
                            messenger.send(Msg::CallTrouble(from, trouble));
                            None
                        }
                    },
                    |refused| Msg::Pins(PinsMsg::Refused(refused)),
                );
            }
            PinsMsg::DrawnForAgent(ask, picture) => self.pin_drawn_here(ask, picture, cx),
            PinsMsg::DrawnAgain(ask, column, at, bytes) => self.pin_draw_again(ask, column, at, bytes, cx),
            PinsMsg::Refused(refused) => {
                if let Some(why) = refused {
                    self.say(why, true, cx);
                }
            }
            PinsMsg::Place(pin, wide) => {
                let Some(tree_id) = self.active_tree.clone() else { return };
                let said = if wide { olo_kit::tr!("It sits across the whole tab now.") } else { olo_kit::tr!("It sits in the columns now.") };
                self.run_daemon_action(Request::PinPlace { tree_id, name: pin, wide: Some(wide) }, said.to_owned(), cx);
            }
            PinsMsg::Fetched(sha256, got) => {
                self.pins_pane.pictures.fetched(&sha256, got);
                cx.invalidate();
            }
            PinsMsg::Made(sha256, device, img) => {
                self.pins_pane.pictures.made(&sha256, device, img);
                self.pins_pane.make_pictures(cx);
                cx.invalidate();
            }
            PinsMsg::Rested(sha256, device) => {
                self.pins_pane.pictures.rested(&sha256, device);
                self.pins_pane.make_pictures(cx);
            }
            PinsMsg::OpenPicture(sha256, title) => {
                // (Decoded for its window on a worker; the window holds it while it is open.)
                if let Some(bytes) = self.pins_pane.pictures.bytes(&sha256) {
                    cx.work(move || pin_pictures::decode(&bytes).map(Arc::new), move |decoded| Msg::Pins(PinsMsg::Opened(title, decoded)));
                }
            }
            PinsMsg::Opened(title, decoded) => match decoded {
                Ok(decoded) => PictureWindow::open(decoded, title),
                Err(why) => self.say(olo_kit::tr!("This picture can’t be shown: {}.", why), true, cx),
            },
            PinsMsg::Copy(id, words) => {
                olo_kit::clipboard::write(ClipboardItem::new_string(words));
                self.pins_pane.copied = Some(id.clone());
                cx.after(COPIED_FOR, Msg::Pins(PinsMsg::CopiedEnd(id)));
                cx.invalidate();
            }
            PinsMsg::CopiedEnd(id) => {
                if self.pins_pane.copied.as_deref() == Some(id.as_str()) {
                    self.pins_pane.copied = None;
                    cx.invalidate();
                }
            }
            PinsMsg::Context(pin, at) => {
                let view = cx.view_ref();
                let shown = self.pins.iter().find(|p| p.name == pin);
                let wide = shown.is_some_and(PinInfo::is_wide);
                let folded = shown.is_some_and(PinInfo::is_folded);
                let paused = shown.and_then(|p| p.source.as_ref()).is_some_and(|s| s.paused_by.is_some());
                olo_kit::menu::context_menu(cx, self.pin_menu(&pin), at, move |command, wcx| match command {
                    "remove" => view.send(wcx, Msg::Pins(PinsMsg::Remove(pin.clone()))),
                    "update" => view.send(wcx, Msg::Pins(PinsMsg::Source(pin.clone(), SourceAsk::Run))),
                    "pause" => view.send(wcx, Msg::Pins(PinsMsg::Source(pin.clone(), if paused { SourceAsk::Resume } else { SourceAsk::Pause }))),
                    "stop" => view.send(wcx, Msg::Pins(PinsMsg::StopUpdating(pin.clone()))),
                    "wide" => view.send(wcx, Msg::Pins(PinsMsg::Place(pin.clone(), !wide))),
                    "fold" => view.send(wcx, Msg::Pins(PinsMsg::Fold(vec![pin.clone()], Some(!folded)))),
                    "fold-all" => view.send(wcx, Msg::Pins(PinsMsg::Fold(Vec::new(), Some(true)))),
                    "open-all" => view.send(wcx, Msg::Pins(PinsMsg::Fold(Vec::new(), Some(false)))),
                    _ => {}
                });
            }
            PinsMsg::Remove(pin) => {
                let Some(tree_id) = self.active_tree.clone() else { return };
                let title = self.pins.iter().find(|p| p.name == pin).map(|p| p.title.clone()).unwrap_or_else(|| pin.clone());
                self.pins_pane.fields.retain(|(of, _), _| *of != pin);
                self.pins_pane.checks.retain(|(of, _), _| *of != pin);
                self.pins_pane.choices.retain(|(of, _), _| *of != pin);
                self.pins_pane.tables.retain(|(of, _), _| *of != pin);
                self.pins_pane.locals.retain(|_, l| l.pin != pin);
                self.pins_pane.commands.retain(|(of, _), _| *of != pin);
                self.pins_pane.times.retain(|(of, _, _), _| *of != pin);
                self.pins_pane.sections_here.retain(|(of, _), _| *of != pin);
                self.run_daemon_action(Request::PinRemove { tree_id, name: pin }, olo_kit::tr!("Removed “{}”. Its agent can pin it again.", title), cx);
            }
            PinsMsg::Source(pin, ask) => self.ask_source(pin, ask, cx),
            PinsMsg::StopUpdating(pin) => self.stop_updating_alert(pin, cx),
            PinsMsg::StopAnswered(serial, stop) => {
                let Some(open) = self.pins_pane.stopping.take_if(|open| open.serial == serial) else { return };
                if stop {
                    self.ask_source(open.pin, SourceAsk::Off, cx);
                }
            }
            PinsMsg::SourceAnswered { pin, ask, tree, answer } => self.source_answered(pin, ask, tree, answer, cx),
            PinsMsg::Attach(msg) => self.attach_message(msg, cx),
        }
    }

    /// Pin `pin`'s own menu (asked for over it, the right button). Removing it is there: a
    /// link for it in every pin's frame was a standing button on something that needs
    /// nothing done. Where it sits is there too, off where the daemon is older than places;
    /// folding, where the daemon keeps it; and its updates, where its agent gave it a
    /// source: the person's to work, whoever's agent's it is, with what runs as the account
    /// said under Update Now (none where the daemon is older than sources: no pin has one).
    pub(crate) fn pin_menu(&self, pin: &str) -> Menu {
        let shown = self.pins.iter().find(|p| p.name == pin);
        let wide = shown.is_some_and(PinInfo::is_wide);
        let folded = shown.is_some_and(PinInfo::is_folded);
        let places = self.status.as_ref().is_some_and(|s| s.pins >= 1);
        let folds = self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_FOLD);
        let mut menu = Menu::new("Pin").item("Full Width", "wide").checked(wide).enabled(places);
        if !places {
            let said = match self.connection_name() {
                crate::HostName::Here => olo_kit::tr!("Update Olo on this computer to place pins.").to_owned(),
                crate::HostName::Named(host) => olo_kit::tr!("Update Olo on {} to place pins.", host),
                crate::HostName::Unknown => olo_kit::tr!("Update Olo on the host to place pins.").to_owned(),
            };
            menu = menu.detail(said);
        }
        if folds {
            menu = menu.separator().item(if folded { "Expand" } else { "Collapse" }, "fold").item("Collapse All", "fold-all").item("Expand All", "open-all");
        }
        if let Some(source) = shown.and_then(|p| p.source.as_ref()) {
            let runs = olo_kit::tr!("Runs as {}: {}", source.set_by, source.command_said());
            let runs = if runs.chars().count() > MOST_RUNS_SAID { format!("{}…", runs.chars().take(MOST_RUNS_SAID - 1).collect::<String>().trim_end()) } else { runs };
            menu = menu
                .separator()
                .item("Update Now", "update")
                .enabled(!self.pins_pane.updating.contains(pin))
                .note(runs)
                .item(if source.paused_by.is_some() { "Resume Updates" } else { "Pause Updates" }, "pause")
                .item("Stop Updating…", "stop");
        }
        menu.separator().item("Remove Pin", "remove")
    }

    /// `ask` of pin `pin`'s source, on a worker: its answer comes as
    /// [`PinsMsg::SourceAnswered`]. Update Now's foot says it updates until then (one at a
    /// time a pin); its answer waits for the run, its deadline at most (30 s).
    fn ask_source(&mut self, pin: String, ask: SourceAsk, cx: &mut Cx<Self>) {
        let Some(tree) = self.active_tree.clone() else { return };
        let Some(conn) = self.conn.clone() else {
            self.say(olo_kit::words::tr("Not connected to olo-armadad.").to_owned(), true, cx);
            return;
        };
        if matches!(ask, SourceAsk::Run) {
            if !self.pins_pane.updating.insert(pin.clone()) {
                return;
            }
            cx.invalidate();
        }
        let (messenger, from) = (cx.messenger(), Arc::downgrade(&conn));
        let request = Request::PinSource { tree_id: tree.clone(), name: pin.clone(), ask: ask.clone() };
        cx.work(
            move || match conn.call_reply(request) {
                Ok(reply) if reply.ok => Ok(match reply.data {
                    Some(ResponseData::Pins(pins)) => pins,
                    _ => Vec::new(),
                }),
                Ok(reply) => Err(Some(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into()))),
                Err(trouble) => {
                    messenger.send(Msg::CallTrouble(from, trouble));
                    Err(None)
                }
            },
            move |answer| Msg::Pins(PinsMsg::SourceAnswered { pin, ask, tree, answer }),
        );
    }

    /// The daemon's answer to `ask` of pin `pin`'s source: the pins as they are now (where
    /// they are still the project shown), and what came of it said on the status line (a
    /// refusal in the daemon's words).
    fn source_answered(&mut self, pin: String, ask: SourceAsk, tree: String, answer: Result<Vec<PinInfo>, Option<String>>, cx: &mut Cx<Self>) {
        if matches!(ask, SourceAsk::Run) {
            self.pins_pane.updating.remove(&pin);
        }
        cx.invalidate();
        let pins = match answer {
            Ok(pins) => pins,
            Err(Some(why)) => return self.say(why, true, cx),
            Err(None) => return,
        };
        let shown = self.active_tree.as_deref() == Some(tree.as_str());
        if shown && !pins.is_empty() {
            self.pins_came(pins.clone(), cx);
        }
        let Some(info) = pins.iter().find(|p| p.name == pin) else { return };
        let title = clean(&info.title, MOST_LABEL);
        let (said, failed) = match ask {
            SourceAsk::Run => match info.source_state.as_ref().filter(|s| s.failing_since.is_some()).and_then(|s| s.failed.clone()) {
                Some(why) => (olo_kit::tr!("“{}” couldn’t update: {}", title, why), true),
                None => (olo_kit::tr!("“{}” is up to date.", title), false),
            },
            SourceAsk::Pause => (olo_kit::tr!("“{}” no longer updates itself, until its updates are resumed.", title), false),
            SourceAsk::Resume => (olo_kit::tr!("“{}” updates itself again.", title), false),
            SourceAsk::Off => (olo_kit::tr!("“{}” no longer updates itself.", title), false),
            _ => return,
        };
        self.say(said, failed, cx);
    }

    /// Stop Updating's alert about pin `pin`: what stops, its command in full, and that the
    /// pin stays; Stop Updating and Cancel, Cancel the default and Escape's.
    fn stop_updating_alert(&mut self, pin: String, cx: &mut Cx<Self>) {
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let Some(info) = self.pins.iter().find(|p| p.name == pin) else { return };
        let Some(source) = info.source.as_ref() else { return };
        let said = stop_updating_said(&clean(&info.title, MOST_LABEL), source);
        if let Some(window) = self.pins_pane.stopping.take().and_then(|open| open.window)
            && window.is_open(cx)
        {
            window.close(cx);
        }
        let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let to = cx.messenger();
        // (Cancel last: the default, Return's and Escape's; Stop Updating never the default.)
        let window = olo_kit::widgets::open_alert(cx, "Olo Agent Armada", "warning", &said, &["Stop Updating", "Cancel"], move |choice, _| {
            to.send(Msg::Pins(PinsMsg::StopAnswered(serial, *choice == Some(0))));
        });
        self.pins_pane.stopping = Some(Stopping {
            serial,
            pin,
            window,
            #[cfg(test)]
            said,
        });
    }

    /// The pins as the daemon has them now: what is kept for them that they no longer
    /// name let go (pictures not shown, rows pressed on a pin set again since, the commands
    /// of pins gone); a picture that couldn't be fetched for the connection's trouble, or
    /// on a connection since let go, asked for again.
    pub(crate) fn pins_came(&mut self, pins: Vec<PinInfo>, cx: &mut Cx<Self>) {
        self.pins_pane.buttons.clear();
        self.pins = pins;
        let named: Vec<(&str, &str)> = self.pins.iter().flat_map(|p| p.pictures.iter().map(|pic| (pic.sha256.as_str(), pic.item_id.as_str()))).collect();
        self.pins_pane.pictures.keep(&named, self.pins_pane.link);
        let pins = &self.pins;
        self.pins_pane.locals_settled(pins);
        self.pins_pane.commands.retain(|(of, _), _| pins.iter().any(|p| p.name == *of));
        self.pins_pane.times.retain(|(of, _, _), _| pins.iter().any(|p| p.name == *of));
        // (The sorts of this project's pin tables whose pins are gone, gone with them: a new
        // pin of the same name starts as its agent orders it. Other projects' are kept.)
        if let Some(tree) = self.active_tree.as_deref() {
            let here = format!("pin/{tree}/");
            self.pins_pane.sorts.retain(|id, _| id.strip_prefix(&here).is_none_or(|rest| pins.iter().any(|p| rest.starts_with(&format!("{}/", p.name)))));
        }
        self.attached_kept(cx);
    }

    /// The Pins tab in front, in the window the person is using: the pins it shows that
    /// they hadn't seen as they are (`ActivityPage::pins_new`) are seen now, on the host,
    /// for every app of theirs; marked by their titles until the tab is left.
    pub(crate) fn pins_looked(&mut self, cx: &mut Cx<Self>) {
        if self.tab != MainTab::Pins || !cx.is_window_active() {
            return;
        }
        let unseen = std::mem::take(&mut self.activity.pins_new);
        if !unseen.is_empty() {
            let seqs: Vec<u64> = unseen.iter().flat_map(|p| p.seqs.iter().copied()).collect();
            for pin in unseen {
                *self.pins_pane.marks.entry(pin.name).or_default() |= pin.added;
            }
            // (Activity's own count, of the same items, follows when its list comes again.)
            self.activity_mark(seqs, Some(true), None, None, cx);
            cx.invalidate();
        }
        self.arrivals_seen(MainTab::Pins, cx);
    }

    /// The Pins tab left: its pins are no longer marked new.
    pub(crate) fn pins_left(&mut self) {
        self.pins_pane.marks.clear();
    }

    /// The top of the selected pin relative to the visible part of the tab.
    pub(super) fn pin_offset(&self) -> Option<f32> {
        self.pins_pane.anchor_top.map(|top| f32::from(top + self.pins_pane.scroll.offset().y))
    }

    pub(super) fn restore_pin(&mut self, name: String, offset: Option<f32>, cx: &mut Cx<Self>) {
        self.pin_reveal(name, cx);
        self.pins_pane.restore_offset = offset;
    }

    /// Pin `name` brought into view on the Pins tab, once it is next laid out.
    pub(crate) fn pin_reveal(&mut self, name: String, cx: &mut Cx<Self>) {
        self.pins_pane.anchor_top = None;
        self.pins_pane.restore_offset = None;
        self.navigation.mark_pin(self.pins.iter().find(|p| p.name == name));
        self.pins_pane.reveal = Some(name);
        self.pins_pane.reveals += 1;
        cx.invalidate();
    }

    /// Where pin `name` was laid out (in the window): brought into view in the tab's
    /// scroller, as its middle where it doesn't show already.
    fn pin_laid_out(&mut self, name: &str, b: &Bounds<Pixels>, cx: &mut Cx<Self>) {
        if self.pins_pane.reveal.as_deref() != Some(name) {
            return;
        }
        self.pins_pane.reveal = None;
        let scroll = &self.pins_pane.scroll;
        // (Its place in what scrolls: where it is less where the scroller is and how far it
        // is scrolled.)
        let top = b.origin.y - scroll.bounds().origin.y - scroll.offset().y;
        self.pins_pane.anchor_top = Some(top);
        if let Some(y) = self.pins_pane.restore_offset.take() {
            scroll.set_offset_once_laid_out(cx, olo_kit::point(px(0.), px(y) - top));
        } else {
            scroll.reveal_in_middle(cx, top, top + b.size.height);
        }
    }

    pub(crate) fn build_pins_tab(&mut self, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        // (Drawn for this person: a pause of theirs is "by you".)
        self.pins_pane.me = Some(self.config.user.handle.clone());
        self.pins_pane.defaults_held = !self.page_default();
        self.pin_files_known();
        let mut head = div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().flex_shrink_0();
        if self.back_in_page() {
            head = head.child(ArrowButton::back("Show Agents").on_click(cx.msg(Msg::ShowSidebar)));
        }
        let width = avail_w - self.page_insets();
        let known = self.conn.is_some() && self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_UPDATING);
        let updating: Vec<_> = self.pins.iter().filter_map(|pin| Some((pin, pin.updating.as_ref()?))).collect();
        let status = if !known {
            olo_kit::tr!("Update status unavailable").to_owned()
        } else if updating.is_empty() {
            olo_kit::tr!("No pins updating").to_owned()
        } else {
            olo_kit::words::count(updating.len() as u64, "1 pin updating", "{n} pins updating")
        };
        head = head.child(StringView::new("Agent Pins").bold(true).height(m::LABEL_ROW)).child(div().flex_1().min_w_0());
        let status = StringView::new(status).small(true).beside(style::PLAIN_SIZE).dim(!known || updating.is_empty()).height(m::LABEL_ROW);
        if width >= 480.0 {
            head = head
                .child(status)
                .child(StringView::new("·").dim(true).height(m::LABEL_ROW))
                .child(StringView::new(olo_kit::words::count(self.pins.len() as u64, "1 pin", "{n} pins")).small(true).beside(style::PLAIN_SIZE).dim(true).height(m::LABEL_ROW));
        } else if width >= 340.0 {
            head = head.child(status);
        } else {
            head = div().flex().flex_col().w_full().flex_shrink_0().child(head).child(status);
        }
        let mut top = div().flex().flex_col().w_full().flex_shrink_0().gap(px(m::TIGHT)).child(head);
        if known && !updating.is_empty() {
            top = top.child(self.pins_pane.update_rows(&updating, width, avail_h));
        }
        if self.pins.is_empty() {
            let empty = armada_empty_well(
                "presentation",
                "Nothing Is Pinned",
                "Ask an agent for a standup, a burn-down or anything else it can keep up to date, and it pins it here (oa pin set). What you press on a pin is said to the agent that made it.",
                avail_h < 330.0,
            );
            return div().size_full().flex().flex_col().gap(px(m::STACK)).child(top).child(div().flex_1().min_h_0().w_full().child(empty)).into_element();
        }

        // The pins, each in a box under its title: those set wide across the whole tab,
        // one under another in the pins' order; then the rest in as many columns as there
        // is room for, a pin in the column that is shortest so far (by its blocks).
        // (In a well of their own, which scrolls: its frame is where they are cut, and
        // they stand in from it and from its bar. Cut by nothing drawn, a pin's words
        // were sliced through in mid-air in every short window.)
        // (Folded into their pop-up, the tabs have no panel round the page: it is told its
        // own width, no panel's insets in it. Taken from it all the same, the columns were
        // 16 points narrower than the well, and a pin across the tab stood past them.)
        let within = m::STACK;
        let insets = self.page_insets();
        let inner_w = avail_w - insets - 4.0 - olo_kit::widgets::SCROLL_BAR - 2.0 * within;
        let across = if inner_w >= 1040.0 {
            3
        } else if inner_w >= 600.0 {
            2
        } else {
            1
        };
        let gap = GUTTER;
        let col_w = ((inner_w - gap * (across as f32 - 1.0)) / across as f32).floor();
        let box_w = col_w - 2.0 * m::BOX_INSET;
        let wide_w = inner_w.floor() - 2.0 * m::BOX_INSET;
        self.pins_pane.widths = Some((col_w, inner_w.floor()));
        let pins = self.pins.clone();
        (self.pins_pane.conn, self.pins_pane.tree, self.pins_pane.host) = (self.conn.clone(), self.active_tree.clone(), self.host_key());
        // (Each owner as its press's receipt is said: its program, and whether it runs.)
        self.pins_pane.owners = self.agents.iter().filter(|a| pins.iter().any(|p| p.owner == a.handle)).map(|a| (a.handle.clone(), (a.cli, a.state.is_live()))).collect();
        self.pins_pane.pictures.begin_drawing();
        let mut wide: Vec<Element> = Vec::new();
        let mut columns: Vec<(usize, Vec<Element>)> = (0..across).map(|_| (0, Vec::new())).collect();
        // (Folding is offered where the daemon keeps it: an older one would forget it. A
        // section's fold, where it keeps those too; else in this window.)
        let folds = self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_FOLD);
        self.pins_pane.sections_kept = self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_SECTION_FOLDS);
        self.pins_pane.acts_kept = self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_FEEDBACK);
        for pin in &pins {
            self.pins_pane.attach_why = self.attach_why(pin);
            let boxed = self.pins_pane.pin_box(cx, pin, if pin.is_wide() { wide_w } else { box_w }, folds, pin.is_folded());
            let name = pin.name.clone();
            let mut held = div()
                .w_full()
                .on_mouse_down(MouseButton::Right, cx.listener(move |this: &mut Self, e: &MouseDownEvent, cx| this.message(Msg::Pins(PinsMsg::Context(name.clone(), e.position)), cx)))
                .child(boxed)
                .into_element();
            // (To be brought into view: in a holder of its own while it is, keyed anew at
            // each time asked, which is laid out anew and so says where it is.)
            if self.pins_pane.reveal.as_deref() == Some(pin.name.as_str()) {
                let name = pin.name.clone();
                held = div()
                    .id(format!("pin {} revealed {}", pin.name, self.pins_pane.reveals))
                    .w_full()
                    .on_bounds_changed(cx.listener(move |this: &mut Self, b: &Bounds<Pixels>, cx| this.pin_laid_out(&name, b, cx)))
                    .child(held)
                    .into_element();
            }
            if pin.is_wide() {
                wide.push(held);
                continue;
            }
            // (Placed by the blocks its view has, folded or open: folding a pin moves no
            // other between columns, only closes the room under it.)
            let shortest = (0..across).min_by_key(|i| columns[*i].0).unwrap_or(0);
            columns[shortest].0 += olo_armada_proto::pin_view::blocks_in(&pin.view) + 3 + 2 * pin.files.len();
            columns[shortest].1.push(held);
        }
        let mut all = div().flex().flex_col().gap(px(m::SPACING)).w_full().p(px(within)).children(wide);
        if columns.iter().any(|(_, boxes)| !boxes.is_empty()) {
            let mut grid = div().flex().flex_row().items_start().gap(px(gap)).w_full();
            for (_, boxes) in columns {
                grid = grid.child(div().flex().flex_col().gap(px(m::SPACING)).w(px(col_w)).flex_shrink_0().children(boxes));
            }
            all = all.child(grid);
        }
        // (The drawing done: the sizes it asked for made, in turn.)
        self.pins_pane.make_pictures(cx);
        div().size_full().flex().flex_col().gap(px(m::STACK)).child(top).child(div().flex_1().min_h_0().w_full().child(ScrollView::new(&self.pins_pane.scroll).child(all))).into_element()
    }

    /// Render a single pin box as Agent Pins draws it, for Activity's preview pane.
    pub(crate) fn preview_pin_box(&mut self, cx: &mut Cx<Self>, pin: &PinInfo, box_w: f32) -> Element {
        self.pins_pane.me = Some(self.config.user.handle.clone());
        self.pins_pane.defaults_held = !self.page_default();
        self.pin_files_known();
        (self.pins_pane.conn, self.pins_pane.tree, self.pins_pane.host) = (self.conn.clone(), self.active_tree.clone(), self.host_key());
        self.pins_pane.owners = self.agents.iter().filter(|a| a.handle == pin.owner).map(|a| (a.handle.clone(), (a.cli, a.state.is_live()))).collect();
        self.pins_pane.sections_kept = self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_SECTION_FOLDS);
        self.pins_pane.acts_kept = self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_FEEDBACK);
        self.pins_pane.attach_why = self.attach_why(pin);
        self.pins_pane.pictures.begin_drawing();
        let boxed = self.pins_pane.pin_box(cx, pin, box_w, false, false);
        self.pins_pane.make_pictures(cx);
        boxed.into_element()
    }
}

impl PinsPane {
    /// Pin `pin` in its box, `width` across within it: its title, its blocks and its foot
    /// (who made it, when it last changed). Where it `folds`, its title has the latch that
    /// folds it; `folded`, it is its title and foot alone. The tab's and the picture drawn
    /// for its agent's (`pin_draw`), the same.
    pub(crate) fn pin_box<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, width: f32, folds: bool, folded: bool) -> BBox {
        if let Some(buttons) = self.buttons.get_mut(&pin.name) {
            buttons.clear();
        }
        let foot = self.pin_foot(cx, pin, width);
        let mut boxed = BBox::new(clean(&pin.title, MOST_LABEL));
        if folds {
            let name = pin.name.clone();
            boxed = boxed.folds(format!("pin {} fold", pin.name), !folded, cx.msg_with(move |open: &bool| H::pin_msg(PinsMsg::Fold(vec![name.clone()], Some(!*open)))));
        }
        // (New to the person, or changed since they last looked: a mark by its title, in the
        // slate of what is new, until they leave the tab.)
        if let Some(&pinned) = self.marks.get(&pin.name) {
            boxed = boxed.marked(if pinned { olo_kit::tr!("New since you last looked") } else { olo_kit::tr!("Changed since you last looked") }, crate::badges::slate());
        }
        // (What its agent asks of the person, first, open or folded: a pin folded that asks
        // stays folded, its ask still there.)
        if let Some(ask) = &pin.attention {
            boxed = boxed.child(self.pin_ask(cx, pin, ask));
        }
        if folded {
            return boxed.child(foot);
        }
        let mut count = 0usize;
        self.grids = 0;
        self.said_at.clear();
        self.files_begin();
        let body = self.pin_block(cx, pin, &pin.view, width, &mut count, 0);
        boxed = boxed.child(body);
        if let Some(line) = self.press_line(pin) {
            boxed = boxed.child(line);
        }
        // (Its files no block placed, under its blocks and what became of a press of them.)
        if let Some(files) = self.pin_files_foot(cx, pin, width) {
            boxed = boxed.child(files);
        }
        boxed.child(foot)
    }

    /// What a pin's agent asks of the person (`oa pin set … --attention`): an alert in the
    /// box, its why in the agent's words, and Got It, which ends it. "… asks you to look" to
    /// the person; in the picture drawn for its agent, "… asks the person to look".
    fn pin_ask<H: PinHost>(&self, cx: &mut Cx<H>, pin: &PinInfo, ask: &olo_armada_proto::PinAttention) -> Element {
        let name = pin.name.clone();
        let got_it = Button::new(olo_kit::tr!("Got It")).id(format!("pin {} got it", pin.name)).enabled(self.conn.is_some()).on_click(cx.msg(H::pin_msg(PinsMsg::GotIt(name))));
        let why = StringView::new(clean(&ask.why, olo_armada_proto::PIN_WORDS_MOST)).small(true).wrap(true).into_element();
        let by = clean(&ask.by, olo_armada_proto::presence::HANDLE_MOST);
        // (Drawn for its agent, it names no "you", as its foot doesn't: the agent reads it.)
        let title = if self.decided.is_some() { olo_kit::tr!("{} asks the person to look", by) } else { olo_kit::tr!("{} asks you to look", by) };
        crate::beos_alert_card("pin-ask", "warning", crate::WARNING_AMBER, title, vec![why], olo_kit::widgets::button_row().child(got_it).into_element())
    }

    /// What became of the pin's latest press, under its blocks, where no control said it
    /// (its control gone as its agent acted on it, or a press from `oa pin press`): its
    /// owner's answer; that the owner set the pin again since; the receipt's words, with
    /// the time; or why it wasn't given the agent, in the error's ink. None while one of
    /// this app's is on its way or was said at its control, or where none was made.
    fn press_line(&self, pin: &PinInfo) -> Option<Element> {
        if self.sending_on(&pin.name).is_some() || self.said_at.contains("") {
            return None;
        }
        let press = pin.presses.last()?;
        if self.said_at.contains(&press.id) {
            return None;
        }
        let h24 = olo_kit::when::twenty_four_hour();
        let at = |ms: i64| olo_kit::when::time(ms / 1000, h24);
        // (What its host gives to show, cleaned here as the ask's why is: an older host, or
        // another's, isn't held to this daemon's bounds.)
        let words = |text: &str| clean(text, olo_armada_proto::PIN_WORDS_MOST);
        let handle = |name: &str| clean(name, olo_armada_proto::presence::HANDLE_MOST);
        let owner = handle(&pin.owner);
        let failed = press.failed.clone().or_else(|| match press.receipt.as_ref().map(|r| &r.status) {
            Some(olo_armada_proto::DeliveryStatus::Failed { reason }) => Some(reason.clone()),
            _ => None,
        });
        if let Some(why) = failed {
            return Some(olo_kit::widgets::inline_error(olo_kit::tr!("Not sent to {} at {}: {}", owner, at(press.at), words(&why))));
        }
        let changed = pin.updated_at.max(pin.data_updated_at);
        let with = (press.files > 0).then(|| olo_kit::words::count(u64::from(press.files), "1 file", "{n} files"));
        // (Its agent's answer is words to the person, in the primary ink; what became of the
        // press, the receipt's or the update's, in the secondary, as the pin's foot is.)
        let said = match (&press.answer, &press.receipt) {
            (Some(answer), _) => format!("{}: {} · {}", handle(&answer.by), words(&answer.text), at(answer.at)),
            (None, _) if changed > press.at => olo_kit::tr!("{} updated this pin at {}.", owner, at(changed)),
            (None, Some(receipt)) if !matches!(receipt.status, olo_armada_proto::DeliveryStatus::Delivered | olo_armada_proto::DeliveryStatus::TargetMoved { .. }) => {
                let receipt = olo_armada_proto::SendReceipt { handle: handle(&receipt.handle), ..receipt.clone() };
                // (Its owner's program and whether it runs, where the app lists it; else
                // words that say neither.)
                let (said, _) = match self.owners.get(&pin.owner) {
                    Some(&(cli, running)) => crate::message_row::receipt_said(&receipt, cli, running),
                    None => crate::message_row::receipt_said_unlisted(&receipt),
                };
                match &with {
                    Some(with) => format!("{said} · {with} · {}", at(press.at)),
                    None => format!("{said} · {}", at(press.at)),
                }
            }
            (None, _) => match &with {
                Some(with) => olo_kit::tr!("Sent to {} at {}, with {}.", owner, at(press.at), with),
                None => olo_kit::tr!("Sent to {} at {}.", owner, at(press.at)),
            },
        };
        Some(StringView::new(said).small(true).dim(press.answer.is_none()).wrap(true).into_element())
    }

    /// Pin `pin`'s foot, `width` across: who made it and when it last changed; with a source,
    /// how it updates (how often, paused and by whom), or that its updates are failing, in
    /// error ink, the reason under it in two lines at most (the whole of it in a tip), or
    /// that it is updating now (this app's Update Now, a spinner beside it). Where it is
    /// narrow, its parts go whole from the end, its owner last. Its age follows the clock
    /// (`blocks::FootLine`: one timer for when its words next change, none at rest).
    fn pin_foot<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, width: f32) -> Element {
        let measure = |t: &str| f32::from(style::text_width(SharedString::from(t.to_owned()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
        let line = blocks::foot_line;
        let at = pin.data_updated_at.max(pin.updated_at);
        let Some(source) = &pin.source else {
            return self.foot_words(cx, &pin.name, at, blocks::FootLine { parts: vec![pin.owner.clone()], changed: false, width });
        };
        let state = pin.source_state.clone().unwrap_or_default();
        if self.updating.contains(&pin.name) {
            // (The kit's mark of a thing being done, a job's running as Armada draws it: a
            // neutral turning ring, as wide as a host step's; after the words, so they stay
            // flush with the pin's other lines and don't move as it begins and ends.)
            // (The words as wide as they are measured, the room beside the ring at most: a
            // text cut to fit has no width of its own to give a row.)
            const TURNING: f32 = 9.0;
            let room = width - TURNING - m::TIGHT;
            let said = line(&[pin.owner.clone(), olo_kit::words::tr("updating now…").to_owned()], room);
            let said_w = measure(&said).ceil().min(room);
            return div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::TIGHT))
                .w_full()
                .child(div().w(px(said_w)).flex_shrink_0().child(StringView::new(said).small(true).dim(true).cut(true).height(m::LABEL_ROW)))
                .child(olo_kit::widgets::turning_of(TURNING))
                .into_element();
        }
        if let Some(by) = &source.paused_by {
            let said = paused_said(by, self.me.as_deref().filter(|_| self.decided.is_none()));
            return self.foot_words(cx, &pin.name, at, blocks::FootLine { parts: vec![pin.owner.clone(), said], changed: true, width });
        }
        if state.failing_since.is_some() {
            let p = theme::palette();
            let ink = style::c(olo_theme::readable(p.failure, p.panel_background, 4.5));
            let head = StringView::new(line(&[pin.owner.clone(), olo_kit::words::tr("its updates are failing").to_owned()], width)).small(true).color(ink).cut(true).height(m::LABEL_ROW);
            let why = state.failed.unwrap_or_default();
            let (lines, cut) = two_lines(&why, width);
            let mut reason = div().flex().flex_col().w_full();
            for each in lines {
                reason = reason.child(StringView::new(each).small(true).dim(true).cut_words(true).height(m::LABEL_ROW));
            }
            let reason = if cut { olo_kit::tip::on(reason.into_element(), format!("pin {} failing", pin.name), why) } else { reason.into_element() };
            return div().flex().flex_col().w_full().child(head).child(reason).into_element();
        }
        // (At rest: a minute for now, until someone moves or what it prints changes.)
        let every = match state.every_now_secs {
            Some(rests) if rests > 0 && rests != source.every_secs => olo_kit::words::tr("updates every minute for now").to_owned(),
            _ => updates_every(source.every_secs),
        };
        self.foot_words(cx, &pin.name, at, blocks::FootLine { parts: vec![pin.owner.clone(), every], changed: true, width })
    }

    /// The text field of a pin's `field` block is there (made the first time it is drawn,
    /// with what the block says it starts as), and kept for as long as the pin is.
    fn pin_field<H: PinHost>(&mut self, pin: &str, id: &str, hint: String, starts: String, cx: &mut Cx<H>) -> (String, String) {
        let key = (pin.to_owned(), id.to_owned());
        if !self.fields.contains_key(&key) {
            let (pin, id) = key.clone();
            let field = cx.new_view(|_| TextField::new().name(id.clone()).hint(hint).with_text(starts).keeps_enter());
            cx.subscribe(&field, move |this, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Entered => this.message(H::pin_msg(PinsMsg::Entered(pin.clone(), id.clone())), cx),
                TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(H::pin_msg(PinsMsg::Typed), cx),
            });
            self.fields.insert(key.clone(), field);
        }
        key
    }

    /// One block of a pin's view, `width` across; `count` the blocks drawn so far.
    pub(crate) fn pin_block<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32, count: &mut usize, depth: usize) -> Element {
        *count += 1;
        let at = *count;
        let data = self.binding(pin);
        // (A block whose words are the app's: its literals said in the person's language.)
        let own = blocks::app_block(block);
        let block = own.as_ref();
        let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
        let note = |what: String| StringView::new(what).small(true).dim(true).wrap(true).into_element();
        if depth > DEEPEST || *count > MOST_BLOCKS {
            return note(olo_kit::words::tr("(The rest of this pin is too deep or too long to draw.)").into());
        }
        let p = theme::palette();
        match kind {
            "column" | "row" => {
                // (A heading with no words isn't drawn: it stood as a gap twice a row's.)
                let children: Vec<Value> = block
                    .get("children")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|c| c.get("type").and_then(Value::as_str) != Some("heading") || !prop_text(c, data, "text").trim().is_empty())
                    .cloned()
                    .collect();
                if kind == "column" || children.is_empty() {
                    let mut col = div().flex().flex_col().gap(px(m::STACK)).w_full();
                    for child in &children {
                        col = col.child(self.pin_block(cx, pin, child, width, count, depth + 1));
                    }
                    return col.into_element();
                }
                // (Buttons among a row's pressed: what became of the press said under the row,
                // once; where they have `pressed` words and the press stands, those words in
                // place of them.)
                let press = if self.row.is_none() && !self.in_row_block { self.row_block_press(pin, &children) } else { None };
                if let Some((at, stands, Some(words))) = press.as_ref()
                    && *stands
                    && children.iter().all(|c| c.get("type").and_then(Value::as_str) == Some("button"))
                {
                    return self.pressed_in_place(pin, words.clone(), at, true, width);
                }
                let outer = std::mem::replace(&mut self.in_row_block, press.is_some());
                let row = self.pin_row(cx, pin, block, &children, width, count, depth, at);
                self.in_row_block = outer;
                match press.and_then(|(at, stands, _)| self.press_said(pin, &at, stands, width)) {
                    Some(line) => div().flex().flex_col().gap(px(m::TIGHT)).w_full().child(row).child(line).into_element(),
                    None => row,
                }
            }
            "heading" => StringView::new(clean(&prop_text(block, data, "text"), MOST_LABEL)).bold(true).wrap(true).into_element(),
            "text" => {
                let mut text = StringView::new(shown(&prop_text(block, data, "text"), MOST_TEXT, true).0)
                    .wrap(true)
                    .small(prop_flag(block, "small"))
                    .dim(prop_flag(block, "dim"))
                    .mono(prop_flag(block, "mono"))
                    .bold(prop_flag(block, "bold"));
                text = match block.get("tone").and_then(Value::as_str) {
                    Some("warning") => text.color(warning_ink_on(p.panel_background, &p)),
                    Some("error") => text.color(style::c(olo_theme::readable(p.failure, p.panel_background, 4.5))),
                    _ => text,
                };
                text.into_element()
            }
            "stat" => {
                let unit = clean(&prop_text(block, data, "unit"), MOST_LABEL);
                let value = clean(&prop_text(block, data, "value"), MOST_LABEL);
                let figure = if unit.is_empty() { value } else { format!("{value} {unit}") };
                // (A figure too long for its share of a narrow row is set smaller before it
                // is cut: "23 poin…" in a third of the screen's width. Cut, it is whole in its
                // tip and to agents.)
                let big = style::LEAD_SIZE + 3.0;
                let fits = |size: f32| f32::from(style::text_width(SharedString::from(figure.clone()), size, style::ui_font(FontWeight::BOLD))) <= width - 2.0;
                let figure_size = if fits(big) { big } else { style::LEAD_SIZE };
                let name = olo_armada_proto::pin_view::named(block, data, at);
                if !fits(big) {
                    self.decide(format!("{name}: its figure “{figure}” {}", if fits(style::LEAD_SIZE) { "set smaller" } else { "set smaller, and cut (whole in its tip)" }));
                }
                let (label, said) = label_lines(clean(&prop_text(block, data, "label"), MOST_LABEL), width);
                if let Some(said) = said {
                    self.decide(format!("{name}: {said}"));
                }
                // (The figure a little under its label: set right against it, the two read
                // as one crowded thing. In a box a control's height, its label as far over
                // it as a select's is over its field, on the line a control's words stand
                // on: in a row with a select, the figure and the select's choice are level to
                // the device pixel, and so are their labels. Centred in a box of 26 points,
                // the figure stood a pixel off the choice beside it, B4.)
                div()
                    .flex()
                    .flex_col()
                    .gap(px(LABEL_OVER))
                    .w_full()
                    .child(label)
                    .child(StringView::new(if figure.is_empty() { "—".to_owned() } else { figure }).bold(true).size(figure_size).cut(true).height(m::CONTROL_HEIGHT).beside(style::PLAIN_SIZE))
                    .into_element()
            }
            "progress" => {
                let value = prop_number(block, data, "value").unwrap_or(0.0);
                let given = prop_number(block, data, "max");
                let max = given.filter(|m| *m > 0.0).unwrap_or(100.0);
                let label = clean(&prop_text(block, data, "label"), MOST_LABEL);
                let figure = if block.get("max").is_some() {
                    // (Its count in the app's words, of the max as given (none of none: "0 of
                    // 0"); "done" said where the block counts what is, and its `skipped`
                    // among them as a steps block says its own.)
                    let skipped = prop_number(block, data, "skipped").filter(|n| *n > 0.0).map(|n| said(&serde_json::json!(n)));
                    let (value, max) = (said(&serde_json::json!(value)), said(&serde_json::json!(given.unwrap_or(max))));
                    match (prop_flag(block, "done"), skipped) {
                        (true, Some(skipped)) => olo_kit::tr!("{} of {} done, {} skipped", value, max, skipped),
                        (true, None) => olo_kit::tr!("{} of {} done", value, max),
                        (false, _) => olo_kit::tr!("{} of {}", value, max),
                    }
                } else {
                    format!("{:.0}%", (value / max * 100.0).clamp(0.0, 100.0))
                };
                let name = olo_armada_proto::pin_view::named(block, data, at);
                self.bar_with_figure(label, figure, (value / max) as f32, width, &name)
            }
            "list" => {
                let items = match prop(block, data, "items") {
                    Value::Array(items) => items,
                    Value::Null => Vec::new(),
                    other => vec![other],
                };
                let mut lines: Vec<Element> = Vec::new();
                if items.is_empty() {
                    let empty = clean(&prop_text(block, data, "empty"), MOST_LABEL);
                    lines.push(StringView::new(if empty.is_empty() { olo_kit::words::tr("Nothing yet.").to_owned() } else { empty }).small(true).dim(true).height(m::LABEL_ROW).into_element());
                }
                // (An item of more than a line, its words wrapped or its detail under them, and
                // the list's items stand apart as steps do: two points apart, the plan's long
                // risks read as one paragraph, the layout check finding them crowded.)
                let mut tall = false;
                // (A detail beside its item's words while it is at most a third of the line;
                // longer, under them, small and flush with them: the lead's first pin's
                // details of 40 to 110 characters, kept whole beside, crushed the words to
                // nothing and ran out of the box.)
                let third = width / 3.0;
                let mut under = 0;
                for item in items.iter().take(MOST_LIST_ITEMS) {
                    let (text, mark, detail) = match item {
                        Value::Object(map) => (
                            clean(&map.get("text").map(said).unwrap_or_default(), MOST_ITEM),
                            map.get("mark").and_then(Value::as_str).map(str::to_owned),
                            clean(&map.get("detail").map(said).unwrap_or_default(), MOST_ITEM),
                        ),
                        other => (clean(&said(other), MOST_ITEM), None, String::new()),
                    };
                    let mark = match mark.as_deref() {
                        Some("done") => StatusMark::Healthy,
                        Some("doing") => StatusMark::Doing,
                        Some("blocked") => StatusMark::Warning,
                        Some("failed") => StatusMark::Error,
                        _ => StatusMark::Off,
                    };
                    let detail_width = f32::from(style::text_width(SharedString::from(detail.clone()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
                    let beside = !detail.is_empty() && detail_width <= third;
                    // (Its words' room: the line less its mark, and its detail beside.)
                    let room = width - 8.0 - m::TIGHT - if beside { detail_width + m::TIGHT } else { 0.0 };
                    tall |= (!detail.is_empty() && !beside) || f32::from(style::text_width(SharedString::from(text.clone()), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) > room;
                    let words = if !detail.is_empty() && !beside {
                        under += 1;
                        div().flex_1().min_w_0().flex().flex_col().child(StringView::new(text).wrap(true)).child(StringView::new(detail.clone()).small(true).dim(true).wrap(true))
                    } else {
                        div().flex_1().min_w_0().child(StringView::new(text).wrap(true))
                    };
                    let mut line = div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(m::TIGHT))
                        .w_full()
                        // (Level with the first line's words: set at the row's top, it stood
                        // two points above them.)
                        .child(div().flex_shrink_0().pt(px(2.0)).child(status_mark_el(mark, p.panel_background)))
                        .child(words);
                    if beside {
                        line = line.child(div().flex_shrink_0().child(StringView::new(detail).small(true).beside(style::PLAIN_SIZE).dim(true).height(m::LABEL_ROW)));
                    }
                    lines.push(line.into_element());
                }
                if under > 0 {
                    self.decide(format!(
                        "{}: {under} item{} detail{} under {}, not beside (longer than a third of the line, {third:.0} points)",
                        olo_armada_proto::pin_view::named(block, data, at),
                        if under == 1 { "’s" } else { "s’" },
                        if under == 1 { "" } else { "s" },
                        if under == 1 { "its words" } else { "their words" }
                    ));
                }
                if items.len() > MOST_LIST_ITEMS {
                    lines.push(StringView::new(olo_kit::words::count((items.len() - MOST_LIST_ITEMS) as u64, "and 1 more", "and {n} more")).small(true).dim(true).height(m::LABEL_ROW).into_element());
                }
                let mut col = div().flex().flex_col().gap(px(if tall { m::TIGHT } else { 2.0 })).w_full();
                for line in lines {
                    col = col.child(line);
                }
                col.into_element()
            }
            "table" => {
                // Its columns: names, or {title, key, width, align}; its rows: lists, or
                // objects read by each column's key.
                let columns: Vec<(String, String, Option<f32>, bool)> = block
                    .get("columns")
                    .and_then(Value::as_array)
                    .map(|cols| {
                        cols.iter()
                            .map(|c| match c {
                                Value::Object(map) => {
                                    let title = map.get("title").map(said).unwrap_or_default();
                                    let key = map.get("key").map(said).unwrap_or_else(|| title.to_lowercase());
                                    (title, key, map.get("width").and_then(Value::as_f64).map(|w| w as f32), map.get("align").and_then(Value::as_str) == Some("right"))
                                }
                                other => (said(other), said(other).to_lowercase(), None, false),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let rows: Rc<Vec<Vec<String>>> = Rc::new(match prop(block, data, "rows") {
                    Value::Array(rows) => rows
                        .iter()
                        .take(500)
                        .map(|row| match row {
                            Value::Array(cells) => cells.iter().map(|c| clean(&said(c), MOST_ITEM)).collect(),
                            Value::Object(map) => columns.iter().map(|(_, key, ..)| clean(&map.get(key).map(said).unwrap_or_default(), MOST_ITEM)).collect(),
                            other => vec![clean(&said(other), MOST_ITEM)],
                        })
                        .collect(),
                    _ => Vec::new(),
                });
                if columns.is_empty() {
                    return note(olo_kit::words::tr("(A table needs \"columns\".)").into());
                }
                let table_w = width - 4.0 - olo_kit::widgets::SCROLL_BAR;
                // (Each column at least as wide as its title is drawn when the table is
                // sorted by it, bold with the arrow (`Column::fits_title`): the width its
                // agent gave, else 48. A burndown's "Points", given 56, read "Poi…" sorted.)
                let least: Vec<f32> = columns.iter().map(|c| Column::new(clean(&c.0, MOST_LABEL), c.2.unwrap_or(TABLE_COLUMN_LEAST)).fits_title().width).collect();
                // (Columns that don't fit at their least are dropped from the right, and
                // said under it: a wide table ran out of its box. The grid block is the
                // table that wraps.)
                let mut kept = columns.len();
                while kept > 1 && least[..kept].iter().sum::<f32>() > table_w {
                    kept -= 1;
                }
                let dropped: Vec<String> = columns[kept..].iter().map(|c| clean(&c.0, 40)).collect();
                let columns = &columns[..kept];
                // (Those given no width share the rest evenly, one whose title needs more
                // than its share given that and the others sharing what is left.)
                let mut room = table_w - (0..kept).filter(|&i| columns[i].2.is_some()).map(|i| least[i]).sum::<f32>();
                let mut at_least = vec![false; kept];
                let share = loop {
                    let sharing: Vec<usize> = (0..kept).filter(|&i| columns[i].2.is_none() && !at_least[i]).collect();
                    let share = room / sharing.len().max(1) as f32;
                    match sharing.into_iter().find(|&i| least[i] > share) {
                        Some(i) => {
                            at_least[i] = true;
                            room -= least[i];
                        }
                        None => break share.max(TABLE_COLUMN_LEAST),
                    }
                };
                let cols: Vec<Column> = columns
                    .iter()
                    .enumerate()
                    .map(|(i, (title, _, w, right))| {
                        let column = Column::new(clean(title, MOST_LABEL), if w.is_some() || at_least[i] { least[i] } else { share });
                        if *right { column.right() } else { column }
                    })
                    .collect();
                let model = self.tables.entry((pin.name.clone(), *count)).or_insert_with(|| ListModel::new(false)).clone();
                let rows_shown = rows.len().clamp(1, prop_number(block, data, "show").map_or(6, |n| n as usize).clamp(1, 20));
                // (Sorted by a click on a column's title, the sort kept by the title its agent
                // gave it: a column of numbers as numbers ("9" before "10", "-2" before "1.5"),
                // any other as words, a cell with nothing in it last.)
                let id = format!("pin/{}/{}/table-{}", pin.tree_id, pin.name, *count);
                let titles: Vec<String> = columns.iter().map(|c| clean(&c.0, MOST_LABEL)).collect();
                model.state_mut().sort = self.sorts.get(&id).and_then(|(title, up)| titles.iter().position(|t| t == title).map(|column| (column, *up)));
                // (Whether the column sorted by is one of numbers, read once a sort, the first
                // time a row's key is asked: never where the table isn't sorted.)
                let numbers = std::cell::OnceCell::new();
                model.sort_rows(cx, rows.len(), |row, column| {
                    let text = rows[row].get(column).map_or("", String::as_str);
                    let numbers = *numbers.get_or_init(|| rows.iter().filter_map(|row| row.get(column)).filter(|text| !text.trim().is_empty()).all(|text| table_number(text).is_some()));
                    if numbers { table_number(text).map_or(SortKey::None, SortKey::Number) } else { crate::sort_text(text) }
                });
                let (cells, order) = (rows.clone(), model.clone());
                let list = ColumnListView::new(cx, id.clone(), &model, cols, rows.len(), move |_: &H, cell: &mut Cell, g: &mut Painter| {
                    if let Some(text) = cells.get(order.app_row(cell.row)).and_then(|row| row.get(cell.column)) {
                        cell.text(g, text.clone());
                    }
                })
                .empty_text("Nothing yet.");
                let sorted = model.clone();
                let list =
                    list.on_sort(cx.msg_with(move |_: &()| H::pin_msg(PinsMsg::TableSorted(id.clone(), sorted.state().sort.and_then(|(column, up)| titles.get(column).map(|t| (t.clone(), up)))))));
                let table = div().h(px(olo_kit::widgets::list_height(rows_shown, m::LIST_ROW, true))).w_full().flex_shrink_0().child(list);
                if dropped.is_empty() {
                    return table.into_element();
                }
                // (Said to the person in their language; to the agent in English, as the
                // daemon's words are.)
                let names = dropped.join(", ");
                let shown = olo_kit::words::fill(&olo_kit::words::count(dropped.len() as u64, "1 column doesn’t fit: {0}", "{1} columns don’t fit: {0}"), &[&names, &dropped.len()]);
                let english = if dropped.len() == 1 { format!("1 column doesn’t fit: {names}") } else { format!("{} columns don’t fit: {names}", dropped.len()) };
                self.decide(format!("{}: {english} at {width:.0} points", olo_armada_proto::pin_view::named(block, data, at)));
                div().flex().flex_col().gap(px(2.0)).w_full().child(table).child(StringView::new(shown).small(true).dim(true).wrap(true)).into_element()
            }
            "chart" => {
                // Lines over places along the bottom: a series a line, in the palette's hues.
                let hues = [olo_theme::Hue::Blue, olo_theme::Hue::Orange, olo_theme::Hue::Green, olo_theme::Hue::Purple, olo_theme::Hue::Teal, olo_theme::Hue::Pink];
                let labels: Rc<Vec<String>> = Rc::new(match prop(block, data, "labels") {
                    Value::Array(labels) => labels.iter().map(said).collect(),
                    _ => Vec::new(),
                });
                let mut most = 1usize;
                let mut series: Vec<Series> = Vec::new();
                for (i, one) in block.get("series").and_then(Value::as_array).into_iter().flatten().take(6).enumerate() {
                    let values: VecDeque<(f64, f64)> = match prop(one, data, "values") {
                        Value::Array(values) => {
                            values.iter().take(MOST_POINTS).enumerate().filter_map(|(at, v)| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).map(|v| (at as f64, v))).collect()
                        }
                        _ => VecDeque::new(),
                    };
                    most = most.max(values.len());
                    let hue = match one.get("hue").and_then(Value::as_str) {
                        Some("gray" | "grey") => olo_theme::Hue::Gray,
                        Some("red") => olo_theme::Hue::Red,
                        Some("green") => olo_theme::Hue::Green,
                        Some("blue") => olo_theme::Hue::Blue,
                        Some("orange") => olo_theme::Hue::Orange,
                        Some("purple") => olo_theme::Hue::Purple,
                        _ => hues[i % hues.len()],
                    };
                    series.push(Series::new(prop_text(one, data, "name"), style::c(p.hue(hue)), Rc::new(values)).fill(false).format(|v| said(&serde_json::json!(v))));
                }
                if series.is_empty() {
                    return note(olo_kit::words::tr("(A chart needs \"series\": [{\"name\": …, \"values\": …}].)").into());
                }
                let span = (most.max(2) - 1) as f64;
                let height = prop_number(block, data, "height").map_or(130.0, |h| (h as f32).clamp(60.0, 320.0));
                let names = labels.clone();
                let mut graph = Graph::new(format!("pin-{}-chart-{}", pin.name, *count), series, span).span(span).grid(1.0).y_labels(true).counts().places();
                if !names.is_empty() {
                    graph = graph.x_labels(move |at| names.get(at.round().max(0.0) as usize).cloned().unwrap_or_default());
                }
                if let Some(max) = prop_number(block, data, "max") {
                    graph = graph.max(max);
                }
                // (Across a whole wide tab, a chart's lines would be stretched past reading.)
                let chart_w = if pin.is_wide() { width.min(WIDE_CHART) } else { width };
                div().h(px(height)).w(px(chart_w)).flex_shrink_0().child(graph).into_element()
            }
            "divider" => separator().into_element(),
            "field" => {
                let id = block.get("id").and_then(Value::as_str).unwrap_or("field").to_owned();
                let key = self.pin_field(&pin.name, &id, clean(&prop_text(block, data, "placeholder"), MOST_LABEL), prop_text(block, data, "value"), cx);
                let label = clean(&prop_text(block, data, "label"), MOST_LABEL);
                // (Its label as far over it as a figure's is over the figure: in a row
                // with one, the two labels are level.)
                let mut col = div().flex().flex_col().gap(px(LABEL_OVER)).w_full();
                if !label.is_empty() {
                    let (label, said) = label_lines(label, width);
                    if let Some(said) = said {
                        self.decide(format!("{}: {said}", olo_armada_proto::pin_view::named(block, data, at)));
                    }
                    col = col.child(label);
                }
                if let Some(field) = self.fields.get(&key) {
                    col = col.child(TextControl::new(cx, field));
                    if self.enter_hint.as_ref() == Some(&key) {
                        col = col.child(note(olo_kit::tr!("Press a button to send").into()));
                    }
                }
                col.into_element()
            }
            "checkbox" => {
                let id = block.get("id").and_then(Value::as_str).unwrap_or("checkbox").to_owned();
                let key = (pin.name.clone(), id.clone());
                let on = *self.checks.entry(key).or_insert_with(|| prop(block, data, "value").as_bool().unwrap_or(false));
                let name = pin.name.clone();
                // (Its label wraps beside its box: on one line it ran out of a narrow one.)
                CheckBox::new(clean(&prop_text(block, data, "label"), MOST_LABEL), on)
                    .wrap()
                    .on_toggle(cx.msg_with(move |on: &bool| H::pin_msg(PinsMsg::Check(name.clone(), id.clone(), *on))))
                    .into_element()
            }
            "select" => {
                let id = block.get("id").and_then(Value::as_str).unwrap_or("select").to_owned();
                let options: Vec<SharedString> = match prop(block, data, "options") {
                    Value::Array(options) => options.iter().map(|o| SharedString::from(clean(&said(o), MOST_LABEL))).collect(),
                    _ => Vec::new(),
                };
                if options.is_empty() {
                    return note(olo_kit::words::tr("(A select needs \"options\".)").into());
                }
                let starts = prop_text(block, data, "value");
                let chosen = (*self.choices.entry((pin.name.clone(), id.clone())).or_insert_with(|| options.iter().position(|o| o.as_ref() == starts).unwrap_or(0))).min(options.len() - 1);
                let label = clean(&prop_text(block, data, "label"), MOST_LABEL);
                let name = pin.name.clone();
                let field_id = format!("pin-{}-select-{id}", pin.name);
                // (As wide as its longest option, and as the box at most: its choice cut
                // with "…" there, whole in its menu. Sized to its longest, one ran out.)
                let widest = options.iter().map(|o| f32::from(style::text_width(o.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL)))).fold(0.0, f32::max);
                let natural = (m::TEXT_INSET + widest + 12.0 + 18.0).ceil();
                let named = olo_armada_proto::pin_view::named(block, data, at);
                let mut menu = MenuField::new(field_id, options, chosen).on_change(cx.msg_with(move |chosen: &usize| H::pin_msg(PinsMsg::Choose(name.clone(), id.clone(), *chosen))));
                if natural > width {
                    self.decide(format!("{named}: as wide as the box, {width:.0} points (its longest option needs {natural:.0}): a long choice is cut, whole in its menu"));
                    menu = menu.width(width);
                }
                // (Its label as far over it as a figure's is over the figure: in a row
                // with one, the two labels are level.)
                let mut col = div().flex().flex_col().gap(px(LABEL_OVER)).w_full();
                if !label.is_empty() {
                    let (label, said) = label_lines(label, width);
                    if let Some(said) = said {
                        self.decide(format!("{named}: {said}"));
                    }
                    col = col.child(label);
                }
                col.child(menu).into_element()
            }
            "button" => {
                let (label, action) = button_words(block, data);
                // (In a grid's row: it says the row, and is off while the row's press stands.
                // Each of a pin's buttons has an id of its own: by its label, every row's
                // Approve was one control to the keyboard, and two pins' Saves are today.)
                let (row, held, row_press, id) = match self.row.as_mut() {
                    Some(row) => {
                        row.buttons += 1;
                        (Some((row.grid, row.key.clone())), row.held, row.pressed.clone(), format!("pin {} grid {} row {} button {}", pin.name, row.grid, row.key, row.buttons))
                    }
                    None => (None, false, None, format!("pin {} block {}", pin.name, *count)),
                };
                // (A row's press standing, with `pressed` words: said in place of the button
                // pressed, the row's others with such words giving way; what became of it is
                // said in the row's last cell.)
                if held
                    && block.get("pressed").is_some()
                    && let Some(at) = row_press
                {
                    return match self.pressed_words(pin, block, &label, &at.press).filter(|_| at.press.action == action) {
                        Some(words) => StringView::new(words).wrap(true).into_element(),
                        None => div().into_element(),
                    };
                }
                // (Never the default in a grid's row: Return anywhere in the window would
                // answer one row's question for the person.)
                let default = prop_flag(block, "default") && row.is_none() && !self.defaults_held;
                // (A press of the pin's own controls on its way: all of them off.)
                let sending = self.sending_on(&pin.name).is_some();
                // (Its own press, one of the pin's own controls: with `pressed` words, those in
                // its place while it stands; else on again once it is sent (a second Refresh
                // is the person's to ask), what became of it said under it, where no row
                // block says it under the row.)
                let at = if row.is_none() { self.press_on(pin, &action, None) } else { None };
                let stands = at.as_ref().is_some_and(|at| self.stands(pin, at, false));
                if !self.in_row_block
                    && stands
                    && let Some(at) = at.as_ref()
                    && let Some(words) = self.pressed_words(pin, block, &label, &at.press)
                {
                    return self.pressed_in_place(pin, words, at, true, width);
                }
                let enabled = self.conn.is_some() && pin.updating.is_none() && !held && !sending;
                let press = PinsMsg::Press { pin: pin.name.clone(), action, row: row.clone(), button: id.clone() };
                if enabled && row.is_none() {
                    self.buttons.entry(pin.name.clone()).or_default().push(press.clone());
                }
                let button = Button::new(label).id(id).default(default).enabled(enabled).max_width(width).on_click(cx.msg(H::pin_msg(press))).into_element();
                if self.in_row_block || row.is_some() {
                    return button;
                }
                match at.and_then(|at| self.press_said(pin, &at, stands, width)) {
                    Some(line) => div().flex().flex_col().gap(px(m::TIGHT)).w_full().child(button).child(line).into_element(),
                    None => button,
                }
            }
            "grid" => self.pin_grid(cx, pin, block, width, count, depth),
            "picture" => {
                let key = prop_text(block, data, "picture");
                self.pin_picture(cx, pin, &key, prop_text(block, data, "caption"), None, width)
            }
            "pictures" => self.pin_pictures(cx, pin, block, width),
            "command" => self.pin_command(cx, pin, block, width, *count),
            "file" => self.pin_file_block(cx, pin, block, width),
            "section" => self.pin_section(cx, pin, block, width, count, depth),
            "steps" => self.pin_steps(cx, pin, block, width, at),
            "callout" => self.pin_callout(pin, block),
            "time" => self.pin_time(cx, pin, block, width, at),
            "facts" => self.pin_facts(pin, block, width, at),
            "tick" => self.pin_tick(cx, pin, block, width),
            "attach" => self.pin_attach_block(cx, pin, block, width, at),
            "" => note(olo_kit::words::tr("(A block with no \"type\".)").into()),
            other => note(olo_kit::tr!("(This app doesn’t know the block “{}”.)", other)),
        }
    }

    /// A `grid` block: `columns` ({title, width | share, align}) over `rows` ({key, cells}),
    /// each cell words or blocks, every row as tall as its tallest cell; folded under each
    /// other where its columns don't fit (`WrapTable`).
    fn pin_grid<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32, count: &mut usize, depth: usize) -> Element {
        // (Its place among the pin's grids: two with the same row keys are told apart. Every
        // grid counted, an empty one too, as its host counts them (`pin_view::item_acted`),
        // so a grid's place doesn't move as another's rows come and go.)
        let grid = self.grids;
        self.grids += 1;
        let data = self.binding(pin);
        let columns: Vec<WrapColumn> = block
            .get("columns")
            .and_then(Value::as_array)
            .map(|cols| {
                cols.iter()
                    .take(GRID_COLUMNS)
                    .map(|c| match c {
                        Value::Object(map) => {
                            let title = blocks::in_app_words(block, map.get("title")).unwrap_or_else(|| map.get("title").map(said).unwrap_or_default());
                            let column = match map.get("width").and_then(Value::as_f64) {
                                Some(w) => WrapColumn::points(title, (w as f32).clamp(24.0, 640.0)),
                                None => WrapColumn::share(title, map.get("share").and_then(Value::as_f64).map_or(1.0, |s| (s as f32).clamp(0.1, 100.0))),
                            };
                            if map.get("align").and_then(Value::as_str) == Some("right") { column.end() } else { column }
                        }
                        other => WrapColumn::share(said(other), 1.0),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if columns.is_empty() {
            return StringView::new("(A grid needs \"columns\".)").small(true).dim(true).wrap(true).into_element();
        }
        let rows = match prop(block, data, "rows") {
            Value::Array(rows) => rows,
            _ => Vec::new(),
        };
        if rows.is_empty() {
            let empty = prop_text(block, data, "empty");
            return StringView::new(if empty.is_empty() { olo_kit::words::tr("Nothing yet.").to_owned() } else { empty }).small(true).dim(true).height(m::LABEL_ROW).into_element();
        }
        // (Rows read from the data are its words as they are: a decision that quotes
        // "{{x}}" keeps it.)
        let from_data = data.is_none() || matches!(block.get("rows"), Some(Value::String(_)));
        let cells_data = if from_data { None } else { data };
        let across = columns.len();
        let ends: Vec<bool> = columns.iter().map(|c| c.end).collect();
        let named = prop_text(block, data, "name");
        let mut table = WrapTable::new(if named.is_empty() { pin.title.clone() } else { named }, columns, width);
        let widths: Vec<f32> = (0..across).map(|c| table.cell_width(c)).collect();
        let folds = table.folds();
        // (A grid in a cell of another's row puts that row back as it ends.)
        let (outer_row, outer_literal) = (self.row.take(), self.literal);
        self.literal = from_data;
        for (at, row) in rows.iter().take(GRID_ROWS).enumerate() {
            let (key, cells) = match row {
                Value::Object(map) => (map.get("key").map(said).filter(|k| !k.is_empty()).unwrap_or_else(|| at.to_string()), map.get("cells").and_then(Value::as_array).cloned().unwrap_or_default()),
                Value::Array(cells) => (at.to_string(), cells.clone()),
                other => (at.to_string(), vec![other.clone()]),
            };
            // (Its buttons off while its press stands: till its answer and a set of the pin
            // after it, or till the button pressed is gone from it, its agent having acted.
            // What became of it is said in its last cell.)
            let pressed = self.row_press(pin, grid, &key);
            let acted = pressed.as_ref().is_some_and(|at| at.local.is_none() && !cells.iter().any(|c| olo_armada_proto::pin_view::has_button(c, cells_data, &at.press.action)));
            let stands = pressed.as_ref().is_some_and(|at| self.stands(pin, at, acted));
            self.row = Some(RowDrawn { grid, key: key.clone(), held: stands, pressed: pressed.clone(), buttons: 0, folded: folds });
            let mut row_said = pressed.and_then(|at| self.press_said(pin, &at, stands, widths[across - 1]));
            // (In a row with buttons, words stand on their labels' line, not 3.5 points above
            // it: cells are set at their tops, and a button is taller than a line. Each cell's
            // words are dropped by whole device pixels, `Button::words_drop`, in their own size
            // and face. Folded, each cell is under its column's title, and stays at its top.)
            let buttons = !folds && cells.iter().any(is_buttons);
            let mut drawn = Vec::with_capacity(across);
            for (c, w) in widths.iter().enumerate() {
                let given = cells.get(c).unwrap_or(&Value::Null);
                // (Folded, a cell with nothing in it is left out, title and all: not the
                // last, where a press is said.)
                if folds && blocks::blank_cell(cells_data, given) && !(c + 1 == across && row_said.is_some()) {
                    drawn.push(None);
                    continue;
                }
                let mut cell = self.grid_cell(cx, pin, given, *w, count, depth + 1);
                if buttons && let Some((size, mono)) = first_words(given) {
                    let font = if mono { style::mono_font(FontWeight::NORMAL) } else { style::ui_font(FontWeight::NORMAL) };
                    let drop = Button::words_drop(cx.text_system(), olo_kit::scale_factor(), size, font);
                    let lowered = div().w_full().flex().flex_col().pt(px(drop));
                    cell = if ends[c] { lowered.items_end() } else { lowered }.child(cell).into_element();
                }
                // (Said where its buttons were pressed: the row's last cell.)
                if c + 1 == across
                    && let Some(line) = row_said.take()
                {
                    cell = div().flex().flex_col().gap(px(4.0)).w_full().child(cell).child(line).into_element();
                }
                drawn.push(Some(cell));
            }
            // (To agents a row is its first cell's words, else its key.)
            let named = cells.first().map(|c| match c {
                Value::Object(map) => map.get("text").map(|t| said(&bound_value(cells_data, t))).unwrap_or_default(),
                Value::Array(_) => String::new(),
                other => said(&bound_value(cells_data, other)),
            });
            table = table.row_of(named.filter(|n| !n.is_empty()).unwrap_or(key), drawn);
        }
        self.row = outer_row;
        self.literal = outer_literal;
        let mut col = div().flex().flex_col().gap(px(4.0)).w_full().child(table);
        if rows.len() > GRID_ROWS {
            col = col.child(StringView::new(olo_kit::words::count((rows.len() - GRID_ROWS) as u64, "and 1 more", "and {n} more")).small(true).dim(true).height(m::LABEL_ROW));
        }
        col.into_element()
    }

    /// A grid's cell, `width` across: words (a string, a number; or {text, bold, dim, small,
    /// mono, tone}), a block, or blocks (buttons alone go side by side, and on to the next
    /// line where they don't fit).
    fn grid_cell<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, cell: &Value, width: f32, count: &mut usize, depth: usize) -> Element {
        match cell {
            Value::Null => div().into_element(),
            Value::Array(blocks) => {
                let buttons = blocks.iter().all(|b| b.get("type").and_then(Value::as_str) == Some("button"));
                let mut held = if buttons { div().flex().flex_row().flex_wrap().gap(px(m::TIGHT)) } else { div().flex().flex_col().gap(px(m::TIGHT)) }.w_full();
                for block in blocks.iter().take(olo_armada_proto::pin_view::CELL_BLOCKS) {
                    held = held.child(self.pin_block(cx, pin, block, width, count, depth));
                }
                held.into_element()
            }
            Value::Object(map) if map.contains_key("type") => self.pin_block(cx, pin, cell, width, count, depth),
            Value::Object(map) => {
                let mut words = map.clone();
                words.insert("type".into(), Value::String("text".into()));
                self.pin_block(cx, pin, &Value::Object(words), width, count, depth)
            }
            other => StringView::new(said(&bound_value(self.binding(pin), other))).wrap(true).into_element(),
        }
    }

    /// A `row` block's `children`, `width` across: they share it (a button, as wide as
    /// its words, and to the right where the row says `"align": "end"`).
    #[allow(clippy::too_many_arguments)]
    fn pin_row<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, children: &[Value], width: f32, count: &mut usize, depth: usize, at: usize) -> Element {
        let data = self.binding(pin);
        let gap = m::SPACING;
        let is_button = |c: &Value| c.get("type").and_then(Value::as_str) == Some("button");
        let buttons = children.iter().filter(|c| is_button(c)).count();
        let others = children.len() - buttons;
        // (What its buttons take, as wide as their words.)
        let buttons_w: f32 = children
            .iter()
            .filter(|c| is_button(c))
            .map(|c| (f32::from(style::text_width(SharedString::from(prop_text(&blocks::app_block(c), data, "label")), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) + 30.0).max(72.0))
            .sum::<f32>()
            + gap * (buttons.max(1) - 1) as f32;
        // (Words beside words are set at their tops: at their feet, a short one
        // beside a long one stood at the long one's last line. Beside a control,
        // at their feet, where its label ends and it begins.)
        let control = |c: &Value| matches!(c.get("type").and_then(Value::as_str), Some("button" | "field" | "checkbox" | "select" | "tick"));
        let controls = children.iter().any(control);
        let aligned = |row: olo_kit::Element| match block.get("align").and_then(Value::as_str) {
            Some("end") => row.justify_end().items_center(),
            Some("center") => row.justify_center().items_center(),
            _ if controls => row.items_end(),
            _ => row.items_start(),
        };
        // (A pin too narrow for its fields beside its buttons has the buttons
        // under them: a check box ran under the button after it in a third of
        // the screen's width. Buttons too many for one line go on to the next.
        // Fields and words too many for ROW_SHARE each fold into lines of as many
        // as have it, each the same share: eight stats at 60 points each ran 250
        // points out of a box of 262.)
        let beside =
            others == 0 || if buttons == 0 { width - gap * (others as f32 - 1.0) >= others as f32 * ROW_SHARE } else { width - buttons_w - gap * others as f32 >= others as f32 * ROW_SHARE };
        if !beside {
            let per_line = (((width + gap) / (ROW_SHARE + gap)).floor() as usize).clamp(1, others);
            let each = (width - gap * (per_line as f32 - 1.0)) / per_line as f32;
            if per_line < others {
                self.decide(format!("row {at}: its {others} blocks in lines of {per_line}, {each:.0} points each (all beside each other, each would have less than {ROW_SHARE:.0})"));
            }
            let mut lines = div().flex().flex_col().gap(px(m::STACK)).w_full();
            let mut line = aligned(div().flex().flex_row().gap(px(gap)).w_full());
            let mut in_line = 0;
            let mut pressed = aligned(div().flex().flex_row().flex_wrap().gap(px(gap)).w_full());
            for child in children {
                if is_button(child) {
                    pressed = pressed.child(div().flex_shrink_0().child(self.pin_block(cx, pin, child, width, count, depth + 1)));
                    continue;
                }
                if in_line == per_line {
                    lines = lines.child(line);
                    line = aligned(div().flex().flex_row().gap(px(gap)).w_full());
                    in_line = 0;
                }
                line = line.child(div().w(px(each)).flex_shrink_0().min_w_0().child(self.pin_block(cx, pin, child, each, count, depth + 1)));
                in_line += 1;
            }
            lines = lines.child(line);
            if buttons > 0 {
                lines = lines.child(pressed);
            }
            return lines.into_element();
        }
        let sharing = others.max(1) as f32;
        let each = ((width - gap * (children.len() as f32 - 1.0) - buttons_w) / sharing).max(60.0);
        let mut row = aligned(div().flex().flex_row().gap(px(gap)).w_full());
        if others == 0 {
            row = row.flex_wrap();
        }
        for child in children {
            // (A button has the room its words take, kept for it above: held to
            // the others' share, its words were cut beside room to spare.)
            let drawn = self.pin_block(cx, pin, child, if is_button(child) { width } else { each }, count, depth + 1);
            row = row.child(if is_button(child) { div().flex_shrink_0().child(drawn) } else { div().flex_1().min_w_0().child(drawn) });
        }
        row.into_element()
    }

    /// Of a row block's buttons (`children`), the one whose press is said under the row:
    /// this app's own, else the latest its host keeps; whether it stands, and its control's
    /// `pressed` words where it has them.
    fn row_block_press(&self, pin: &PinInfo, children: &[Value]) -> Option<(press::At, bool, Option<String>)> {
        let data = self.binding(pin);
        children
            .iter()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("button"))
            .filter_map(|c| {
                let c = blocks::app_block(c);
                let (label, action) = button_words(&c, data);
                let at = self.press_on(pin, &action, None)?;
                let words = self.pressed_words(pin, &c, &label, &at.press);
                Some((at, words))
            })
            .max_by_key(|(at, _)| (at.local.is_some(), pin.presses.iter().position(|p| p.id == at.press.id)))
            .map(|(at, words)| {
                let stands = self.stands(pin, &at, false);
                (at, stands, words)
            })
    }

    /// The data a view's strings are read against, where what is drawn is the view's; none
    /// where it came out of the data (a grid's rows read from it), whose words are as they
    /// are.
    fn binding<'a>(&self, pin: &'a PinInfo) -> Option<&'a Value> {
        (!self.literal).then_some(&pin.data)
    }

    /// A bar of how far something is (a `progress` block's, a `steps` block's done), in
    /// neutral slate, its label over it and its figure at its right in primary ink (under
    /// it, where the two don't fit side by side: the figure is never cut), a progress bar to
    /// agents with its name and figure.
    fn bar_with_figure(&mut self, label: String, figure: String, fraction: f32, width: f32, name: &str) -> Element {
        let figure_w = f32::from(style::text_width(SharedString::from(figure.clone()), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil() + 2.0;
        let bar = Self::progress_bar(&label, &figure, Some(fraction));
        let mut col = div().flex().flex_col().w_full();
        if !label.is_empty() {
            let (label, said) = label_lines(label, width);
            if let Some(said) = said {
                self.decide(format!("{name}: {said}"));
            }
            col = col.child(label);
        }
        // (Its figure whole: where it and the least of a bar don't fit beside each
        // other, it goes under the bar.)
        if figure_w + m::TIGHT + BAR_LEAST > width {
            self.decide(format!("{name}: its figure “{figure}” under its bar"));
            return col.child(div().flex().w_full().child(bar)).child(StringView::new(figure).height(m::LABEL_ROW)).into_element();
        }
        col.child(div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().child(bar).child(div().w(px(figure_w)).flex_shrink_0().child(StringView::new(figure).height(m::LABEL_ROW))))
            .into_element()
    }

    /// What a block decided to fit, said to the agent its pin is drawn for (nothing in the
    /// tab).
    fn decide(&mut self, said: String) {
        if let Some(decided) = self.decided.as_mut()
            && decided.len() < olo_armada_proto::PIN_DRAWN_WORDS_MOST
            && !decided.contains(&said)
        {
            decided.push(said);
        }
    }

    /// The pictures' sizes waiting to be made started on workers, as many at once as
    /// [`pin_pictures::MAKING_AT_ONCE`].
    pub(crate) fn make_pictures<H: PinHost>(&mut self, cx: &mut Cx<H>) {
        while let Some((sha256, device, bytes)) = self.pictures.next_make() {
            cx.work(move || pin_pictures::make(&bytes, device), move |img| H::pin_msg(PinsMsg::Made(sha256, device, img)));
        }
    }

    /// Pin `pin`'s picture `key`, `width` across at most (never more than its pixels: it
    /// isn't enlarged), its caption under it and (`mark`) a word over it; a box of its shape
    /// until it comes, or saying why it can't be shown. Clicked, it opens whole.
    fn pin_picture<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, key: &str, caption: String, mark: Option<&'static str>, width: f32) -> Element {
        let Some(pic) = pin.pictures.iter().find(|p| p.key == key).cloned() else {
            return StringView::new(olo_kit::tr!("(This pin has no picture “{}”.)", key)).small(true).dim(true).wrap(true).into_element();
        };
        let ((w, h), device) = pin_pictures::fitted((pic.width, pic.height), width, olo_kit::scale_factor());
        let shown = match (self.conn.clone(), self.tree.clone()) {
            (Some(conn), Some(tree_id)) => {
                let (shown, start) = self.pictures.shown(&pic.sha256, &pic.item_id, device);
                match start {
                    Start::Nothing => {}
                    // (Fetched on a thread of its own: a slow host never holds a worker.)
                    Start::Fetch => {
                        let (to, sha256, item_id) = (cx.messenger(), pic.sha256.clone(), pic.item_id.clone());
                        let fetching = std::thread::Builder::new().name("armada-pin-picture".into()).spawn(move || {
                            let got = pin_pictures::fetch(&conn, &tree_id, &item_id, &sha256).map(Arc::new);
                            to.send(H::pin_msg(PinsMsg::Fetched(sha256, got)));
                        });
                        if let Err(e) = fetching {
                            self.pictures.fetched(&pic.sha256, Err(Failure { why: e.to_string(), link: true }));
                        }
                    }
                    // (Its size new: made once it has rested, if still drawn.)
                    Start::Rest => cx.after(self.pictures.rest, H::pin_msg(PinsMsg::Rested(pic.sha256.clone(), device))),
                }
                shown
            }
            _ => Shown::Waiting,
        };
        let name: SharedString = if caption.is_empty() { pic.name.clone().into() } else { caption.clone().into() };
        let value = pin_pictures::said_of(&pic.name, pic.width, pic.height, pic.size, &pic.sha256);
        let (img, failed) = match shown {
            Shown::Ready(img, made) => (Some((img, made)), None),
            Shown::Failed(why) => (None, Some(why)),
            Shown::Waiting => (None, None),
        };
        let ready = img.is_some();
        let box_h = if failed.is_some() { h.max(56.0) } else { h };
        let paint_key = style::key((&pic.sha256, device, img.as_ref().map(|(_, made)| *made), failed.is_some()));
        let (agent_name, waiting) = (name.clone(), !ready && failed.is_none());
        let face = canvas(move |g, b| {
            let p = theme::palette();
            let r = style::snap_centred(g, b.center(), f32::from(b.size.width), f32::from(b.size.height));
            match &img {
                Some((img, made)) if *made == device => {
                    let _ = g.paint_image(r, Default::default(), img.clone(), 0, false);
                }
                // (Made at another size, while the new one rests: at its own pixels, from the
                // box's corner, cut to the box. Never stretched, never gone back to the box.)
                Some((img, made)) => {
                    let s = g.scale_factor();
                    let own = olo_kit::Bounds::from_corners(r.origin, olo_kit::point(r.origin.x + px(made.0 as f32 / s), r.origin.y + px(made.1 as f32 / s)));
                    style::fill_rect(g, r, style::shade(&p, p.panel_background, 1.06));
                    g.with_content_mask(Some(olo_kit::ContentMask { bounds: r }), |g| {
                        let _ = g.paint_image(own, Default::default(), img.clone(), 0, false);
                    });
                }
                None => {
                    style::fill_rect(g, r, style::shade(&p, p.panel_background, 1.06));
                    if waiting {
                        g.paint_unfinished();
                    }
                }
            }
            // (A hairline round it: a picture with a light edge would melt into the panel.)
            let line = style::shade(&p, p.panel_background, 1.3);
            style::hline(g, r.left(), r.right(), r.top(), line);
            style::hline_above(g, r.left(), r.right(), r.bottom(), line);
            style::vline(g, r.left(), r.top(), r.bottom(), line);
            style::vline_left_of(g, r.right(), r.top(), r.bottom(), line);
            g.agent(olo_kit::agent::Node { role: "Image", name: Some(agent_name.clone()), value: Some(value.clone()), bounds: r, enabled: true, clickable: ready, ..Default::default() });
        })
        .paint_key(paint_key)
        .absolute()
        .inset_0();
        let mut picture = div().relative().w(px(w)).h(px(box_h)).flex_shrink_0().child(face);
        if let Some(why) = failed {
            let said = olo_kit::tr!("This picture can’t be shown: {}.", why);
            picture = picture.flex().items_center().justify_center().p(px(m::TIGHT)).child(StringView::new(said).small(true).dim(true).wrap(true));
        }
        if ready {
            let (sha256, title) = (pic.sha256.clone(), name.to_string());
            picture = picture
                .cursor(olo_kit::CursorStyle::PointingHand)
                .on_mouse_down(MouseButton::Left, cx.listener(move |this: &mut H, _: &MouseDownEvent, cx| this.message(H::pin_msg(PinsMsg::OpenPicture(sha256.clone(), title.clone())), cx)));
        }
        let mut col = div().flex().flex_col().gap(px(4.0)).w_full();
        if let Some(mark) = mark {
            col = col.child(StringView::new(mark).small(true).bold(true).height(m::LABEL_ROW));
        }
        col = col.child(picture);
        if !caption.is_empty() {
            col = col.child(StringView::new(caption).small(true).dim(true).wrap(true));
        }
        col.into_element()
    }

    /// A `pictures` block: its `items` ({picture, caption, mark}), twelve at most; in cells
    /// of [`PICTURE_CELL`] points across a wide pin, else one under another; a "before"
    /// followed by an "after" side by side from [`PAIR_BESIDE`] points.
    fn pin_pictures<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32) -> Element {
        let data = self.binding(pin);
        let items: Vec<Value> = match prop(block, data, "items") {
            Value::Array(items) => items.into_iter().take(olo_armada_proto::PIN_PICTURES_MOST).collect(),
            _ => Vec::new(),
        };
        // (Items read from the data are its words as they are.)
        let items_data = if matches!(block.get("items"), Some(Value::String(_))) { None } else { data };
        if items.is_empty() {
            return StringView::new("(Pictures need \"items\": [{\"picture\": KEY}].)").small(true).dim(true).wrap(true).into_element();
        }
        let gap = m::SPACING;
        // (Cells of their own width across a wide pin, not stretched to fill it: a resize
        // changes none of them but where they wrap. One under another in a column.)
        let cell = if pin.is_wide() { PICTURE_CELL.min(width) } else { width };
        let half = ((width - gap) / 2.0).floor();
        let mark_of = |item: &Value| item.get("mark").and_then(Value::as_str).map(str::to_owned);
        let text = |item: &Value, key: &str| item.get(key).map(|v| said(&bound_value(items_data, v))).unwrap_or_default();
        let mut col = div().flex().flex_col().gap(px(gap)).w_full();
        let mut flow: Vec<Element> = Vec::new();
        let mut at = 0;
        while at < items.len() {
            let item = &items[at];
            let pair = mark_of(item).as_deref() == Some("before") && items.get(at + 1).and_then(mark_of).as_deref() == Some("after");
            if !pair {
                flow.push(div().w(px(cell)).flex_shrink_0().child(self.pin_picture(cx, pin, &text(item, "picture"), text(item, "caption"), None, cell)).into_element());
                at += 1;
                continue;
            }
            // (A pair on a line of its own, after what came before it.)
            if !flow.is_empty() {
                col = col.child(div().flex().flex_row().flex_wrap().items_start().gap(px(gap)).w_full().children(std::mem::take(&mut flow)));
            }
            let next = &items[at + 1];
            let beside = width >= PAIR_BESIDE;
            let each = match (beside, pin.is_wide()) {
                (true, true) => (2.0 * PICTURE_CELL).min(half),
                (true, false) => half,
                (false, _) => width,
            };
            let before = self.pin_picture(cx, pin, &text(item, "picture"), text(item, "caption"), Some("Before"), each);
            let after = self.pin_picture(cx, pin, &text(next, "picture"), text(next, "caption"), Some("After"), each);
            let both = if beside { div().flex().flex_row().items_start().gap(px(gap)).w_full() } else { div().flex().flex_col().gap(px(gap)).w_full() };
            col = col.child(both.child(div().w(px(each)).flex_shrink_0().child(before)).child(div().w(px(each)).flex_shrink_0().child(after)));
            at += 2;
        }
        if !flow.is_empty() {
            col = col.child(div().flex().flex_row().flex_wrap().items_start().gap(px(gap)).w_full().children(flow));
        }
        col.into_element()
    }

    /// A `command` block: its `command` in a monospaced well, every line whole and as it is
    /// (a tab as one, to the next eighth column), a dozen lines high at most and scrolled
    /// both ways where it is more, under its `label` and a Copy button, which puts exactly
    /// those lines on the clipboard, one "\n" between each and none after the last (blank
    /// lines at its end are neither shown nor copied). Nothing runs it. What doesn't show as
    /// itself ([`unseen`]: a control, a carriage return, a mark that turns text's direction,
    /// a space of no width, a line separator, a tag) is drawn as itself ("<U+202E>") and said
    /// under it, and the command isn't offered to copy; nor is one that holds a script
    /// written right to left, drawn here in another order than it is copied
    /// ([`right_to_left`]), nor one of more than [`COMMAND_LINES`] lines, the rest of which
    /// isn't shown. (A person pastes it into a shell, as root at times: what is copied is
    /// what they read.)
    fn pin_command<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32, at: usize) -> Element {
        let data = self.binding(pin);
        let words = prop_text(block, data, "command");
        // (Its lines by "\n" alone: a carriage return is one of the hidden.)
        let mut lines: Vec<&str> = words.split('\n').collect();
        while lines.len() > 1 && lines.last() == Some(&"") {
            lines.pop();
        }
        let unshown = lines.len().saturating_sub(COMMAND_LINES);
        lines.truncate(COMMAND_LINES);
        let mut hidden: Vec<char> = words.chars().filter(|c| *c != '\n' && *c != '\t' && unseen(*c)).collect();
        hidden.sort_unstable();
        hidden.dedup();
        let turned = words.chars().any(right_to_left);
        let copied_words = lines.join("\n");
        let shown: Vec<String> = lines.iter().map(|line| shown_line(line)).collect();
        // (Its longest line measured once for its words.)
        let kept = self.commands.entry((pin.name.clone(), at)).or_default();
        let said_key = style::key(&shown);
        let longest = match kept.measured {
            Some((key, longest)) if key == said_key => longest,
            _ => {
                let mono = style::mono_font(FontWeight::NORMAL);
                let longest = shown.iter().map(|l| f32::from(style::text_width(SharedString::from(l.clone()), style::PLAIN_SIZE, mono.clone()))).fold(0.0, f32::max).ceil();
                kept.measured = Some((said_key, longest));
                longest
            }
        };
        let scroll = kept.scroll.clone();
        let tall = shown.len() > COMMAND_ROWS;
        // (Inside the well's frame, with room each side, beside its bar where it has one.)
        let room = width - 4.0 - if tall { olo_kit::widgets::SCROLL_BAR } else { 0.0 };
        let inner = longest + 2.0 * m::TIGHT;
        let sideways = inner > room;
        let content = div().w(px(inner.max(room))).p(px(m::TIGHT)).flex().flex_col().children(shown.into_iter().map(|l| StringView::new(l).mono(true).height(m::LABEL_ROW)));
        let rows = lines.len().clamp(1, COMMAND_ROWS) as f32;
        let well_h = rows * m::LABEL_ROW + 2.0 * m::TIGHT + 4.0 + if sideways { olo_kit::widgets::SCROLL_BAR } else { 0.0 };
        let well = div().h(px(well_h)).w_full().flex_shrink_0().child(ScrollView::new(&scroll).vertical(tall).horizontal(sideways).child(content));
        let offered = hidden.is_empty() && !turned && unshown == 0 && !copied_words.is_empty();
        let id = format!("{}-{at}", pin.name);
        let copied = self.copied.as_deref() == Some(id.as_str());
        let copy = Button::new(if copied { "Copied" } else { "Copy" })
            .id(format!("pin {} copy {at}", pin.name))
            .small()
            .min_width(64.0)
            .enabled(offered)
            .on_click(cx.msg(H::pin_msg(PinsMsg::Copy(id, copied_words))));
        let label = prop_text(block, data, "label");
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .w_full()
            .child(div().flex_1().min_w_0().child(StringView::new(label).small(true).dim(true).cut(true).height(m::LABEL_ROW)))
            .child(div().flex_shrink_0().child(copy));
        let mut col = div().flex().flex_col().gap(px(4.0)).w_full().child(head).child(well);
        if !hidden.is_empty() {
            let names = hidden.iter().map(|c| format!("U+{:04X}", u32::from(*c))).collect::<Vec<_>>().join(", ");
            let said = if hidden.len() == 1 {
                olo_kit::tr!("This holds {}, which doesn’t show: it isn’t offered to copy.", names)
            } else {
                olo_kit::tr!("This holds {}, which don’t show: it isn’t offered to copy.", names)
            };
            col = col.child(StringView::new(said).small(true).wrap(true));
        }
        if turned {
            col = col.child(
                StringView::new(olo_kit::tr!("This holds words written right to left, which aren’t drawn here in the order they’d be copied: it isn’t offered to copy.")).small(true).wrap(true),
            );
        }
        if unshown > 0 {
            let said = olo_kit::words::count(unshown as u64, "1 more line isn’t shown: it isn’t offered to copy.", "{n} more lines aren’t shown: it isn’t offered to copy.");
            col = col.child(StringView::new(said).small(true).wrap(true));
        }
        col.into_element()
    }
}

/// A view's selects and their options, by id (what a pressed button reads a choice from).
/// The ids of the fields in `block` whose words stay once a press sends them (`"keep": true`).
fn collect_kept(block: &Value, into: &mut HashSet<String>, depth: usize) {
    if depth > DEEPEST {
        return;
    }
    if block.get("type").and_then(Value::as_str) == Some("field")
        && prop_flag(block, "keep")
        && let Some(id) = block.get("id").and_then(Value::as_str)
    {
        into.insert(id.to_owned());
    }
    for child in block.get("children").and_then(Value::as_array).into_iter().flatten() {
        collect_kept(child, into, depth + 1);
    }
}

fn collect_selects(block: &Value, data: Option<&Value>, into: &mut HashMap<String, Vec<String>>, depth: usize) {
    if depth > DEEPEST {
        return;
    }
    if block.get("type").and_then(Value::as_str) == Some("select")
        && let (Some(id), Value::Array(options)) = (block.get("id").and_then(Value::as_str), prop(block, data, "options"))
    {
        into.insert(id.to_owned(), options.iter().map(said).collect());
    }
    for child in block.get("children").and_then(Value::as_array).into_iter().flatten() {
        collect_selects(child, data, into, depth + 1);
    }
}

/// A pin table's cell as a number, where it is one: "1.5", "-2", "+3", "42%".
fn table_number(text: &str) -> Option<f64> {
    let text = text.trim();
    let text = text.strip_suffix('%').unwrap_or(text).trim_end();
    text.strip_prefix('+').unwrap_or(text).parse::<f64>().ok().filter(|n| n.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::mpsc;
    use std::time::Duration;

    use olo_armada_proto::files::{FILES_HEADER, FileAsk, FileHeader};
    use olo_kit::WindowHandle;
    use olo_kit_base::commands::UiNode;
    use sha2::Digest as _;

    pub(super) const WAIT: Duration = Duration::from_secs(10);

    pub(super) fn ask<R: Send + 'static>(window: &WindowHandle<ArmadaApp>, f: impl FnOnce(&mut ArmadaApp, &mut Cx<ArmadaApp>) -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        window.update(move |app, cx| {
            let answer = f(app, cx);
            cx.after_flush(move |_| {
                let _ = tx.send(answer);
            });
        });
        rx.recv_timeout(WAIT).expect("the window's looper answers")
    }

    /// Pin `name`, titled `title`, of b-x's: `view` over `data`, set at `stamp`.
    pub(super) fn pin(name: &str, title: &str, wide: bool, view: Value, data: Value, stamp: i64) -> PinInfo {
        serde_json::from_value(serde_json::json!({ "tree_id": "t", "name": name, "title": title, "owner": "b-x", "view": view, "data": data, "created_at": 1, "updated_at": stamp, "data_updated_at": stamp, "wide": wide })).unwrap()
    }

    /// Decisions as an agent pins them: a grid of what to decide, why, and the buttons.
    fn decisions(stamp: i64) -> PinInfo {
        let view = serde_json::json!({ "type": "grid", "columns": [{ "title": "Decision", "share": 2 }, { "title": "Why it waits on you", "share": 3 }, { "title": "", "width": 200 }], "rows": "{{decisions}}" });
        let buttons = serde_json::json!([{ "type": "button", "label": "Approve", "action": "approve", "default": true }, { "type": "button", "label": "Decline", "action": "decline" }]);
        let data = serde_json::json!({ "decisions": [
            { "key": "h1", "cells": ["Run the release’s suite in a machine of its own", { "text": "An agent’s session can’t run 38 of its tests, and the release waits on them.", "dim": true }, buttons] },
            { "key": "h2", "cells": ["Keep the old pins’ table for one more release", { "text": "An older app reads it as {{v1}}.", "dim": true }, buttons] },
        ] });
        pin("decisions", "Decisions", true, view, data, stamp)
    }

    /// The reasons of six decisions: one line, two or three, so the rows' tops fall at
    /// different places on the pixels; plain, but small in one and monospaced in another
    /// (each's words, whether small, whether monospaced).
    const WHY: [(&str, bool, bool); 6] = [
        ("Short.", false, false),
        ("An agent’s session can’t run 38 of its tests, and the release waits on them until a machine of its own is free.", false, false),
        ("Its reason is long enough to wrap in its column at this width, so its row is two lines tall.", true, false),
        ("cargo test -p olo-armada", false, true),
        (
            "Its client is half written and the other’s isn’t begun: the choice sets which is finished first, which of the two teams waits on the other for a week, and which of the partners’ migrations goes ahead before the end of the quarter, when their old endpoints are switched off.",
            false,
            false,
        ),
        ("Last.", false, false),
    ];

    /// A Decisions pin of [`WHY`]'s six rows, each with its Approve and Decline.
    fn decisions_rows() -> PinInfo {
        let view = serde_json::json!({ "type": "grid", "columns": [{ "title": "Code", "width": 52 }, { "title": "Decision", "share": 2 }, { "title": "Why it waits on you", "share": 3 }, { "title": "", "width": 200 }], "rows": "{{decisions}}" });
        let buttons = serde_json::json!([{ "type": "button", "label": "Approve", "action": "approve" }, { "type": "button", "label": "Decline", "action": "decline" }]);
        let rows: Vec<Value> = WHY.iter().enumerate().map(|(at, (why, small, mono))| serde_json::json!({ "key": format!("E{}", at + 1), "cells": [format!("E{}", at + 1), format!("Decision {}", at + 1), { "text": why, "dim": true, "small": small, "mono": mono }, buttons] })).collect();
        pin("decisions", "Decisions", true, view, serde_json::json!({ "decisions": rows }), 1)
    }

    /// The app on the Pins tab of tree t, showing `pins`, over `conn` where there is one.
    pub(super) fn on_pins(pins: Vec<PinInfo>, conn: Option<Arc<crate::transport::ArmadaConn>>, cx: &mut Cx<ArmadaApp>) -> ArmadaApp {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let mut app = ArmadaApp::with_config(None, config, cx);
        // (With no host, marked as connecting: its tabs are shown, not the alert that
        // nothing is.)
        app.connecting = conn.is_none();
        app.conn = conn;
        app.active_tree = Some("t".into());
        app.tab = MainTab::Pins;
        app.pins_came(pins, cx);
        app
    }

    /// What [`pins_host`] says to the first press of a pin it refuses.
    pub(super) const REFUSED: &str = "b-x isn’t running: start it again, then press";

    /// A host at `sock` that answers every request well but the first `refuse` presses on a
    /// pin ([`REFUSED`]), tells each to `asked`, and serves `items` (by item id) to a
    /// `FileAsk::Get`, telling each item asked for to `fetched` (`TREE/ITEM` where it is
    /// asked of a project other than t); a file put (`FileAsk::Put`) it takes whole, its
    /// path said as the daemon's is, telling `put HANDLE/NAME` there.
    pub(super) fn pins_host(sock: &std::path::Path, items: Vec<(String, Vec<u8>)>, refuse: usize) -> (mpsc::Receiver<Request>, mpsc::Receiver<String>) {
        use std::io::{BufRead, Read as _, Write};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let (tx, asked) = mpsc::channel();
        let (got, fetched) = mpsc::channel();
        let items = Arc::new(items);
        let refuse = Arc::new(std::sync::atomic::AtomicUsize::new(refuse));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, got, items, refuse) = (tx.clone(), got.clone(), items.clone(), refuse.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut reader = std::io::BufReader::new(stream);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).map_or(true, |n| n == 0) {
                            return;
                        }
                        let line = line.trim_end_matches(['\r', '\n']).to_owned();
                        if let Some(header) = line.strip_prefix(&format!("{FILES_HEADER} ")) {
                            if let Ok(FileHeader { ask: FileAsk::Put { handle, name, size, .. }, .. }) = serde_json::from_str::<FileHeader>(header) {
                                let _ = out.write_all(b"{\"ok\":true}\n");
                                let mut bytes = vec![0u8; usize::try_from(size).unwrap_or(0)];
                                if reader.read_exact(&mut bytes).is_err() {
                                    return;
                                }
                                let _ = got.send(format!("put {handle}/{name}"));
                                let _ = out.write_all(format!("{}\n", serde_json::json!({ "ok": true, "path": format!("/state/agents/{handle}/files/{name}") })).as_bytes());
                                return;
                            }
                            let Ok(FileHeader { ask: FileAsk::Get { tree_id, item_id }, .. }) = serde_json::from_str::<FileHeader>(header) else { return };
                            let _ = got.send(if tree_id == "t" { item_id.clone() } else { format!("{tree_id}/{item_id}") });
                            let answer = match items.iter().find(|(id, _)| *id == item_id) {
                                Some((_, bytes)) => {
                                    let sha: String = sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
                                    let mut said = format!("{}\n", serde_json::json!({ "ok": true, "size": bytes.len(), "sha256": sha })).into_bytes();
                                    said.extend_from_slice(bytes);
                                    said
                                }
                                None => format!("{}\n", serde_json::json!({ "ok": false, "code": "no_item", "error": "no such item" })).into_bytes(),
                            };
                            let _ = out.write_all(&answer);
                            return;
                        }
                        let Ok(env) = serde_json::from_str::<olo_armada_proto::RpcEnvelope>(&line) else { return };
                        let refused = matches!(env.request, Request::PinAction { .. })
                            && refuse.try_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |n| n.checked_sub(1)).is_ok();
                        let reply = match &env.request {
                            _ if refused => olo_armada_proto::RpcReply::err(env.id, "agent_not_running", REFUSED),
                            Request::InboxList { .. } => olo_armada_proto::RpcReply::ok(env.id, ResponseData::Inbox(Vec::new())),
                            _ => olo_armada_proto::RpcReply::ok(env.id, ResponseData::Ok),
                        };
                        let _ = tx.send(env.request);
                        if out.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (asked, fetched)
    }

    /// A folder of its own for a host's socket, removed as the test ends (a failing one's
    /// too), and a connection to it.
    pub(super) fn host_dir(what: &str) -> crate::test_dir::TestDir {
        crate::test_dir::TestDir::new(what)
    }

    pub(super) fn conn_to(sock: &std::path::Path) -> Arc<crate::transport::ArmadaConn> {
        conn_within(sock, crate::transport::ANSWER_WAIT)
    }

    /// [`conn_to`], an answer waited for `wait`: shorter than the app's, for an answer the
    /// daemon may hold past it.
    fn conn_within(sock: &std::path::Path, wait: Duration) -> Arc<crate::transport::ArmadaConn> {
        let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        Arc::new(crate::transport::ArmadaConn::LocalUnix { sock_path: sock.to_owned(), user, next_id: Default::default(), wait })
    }

    /// The window's nodes once `found` holds of them, in time.
    pub(super) fn until_nodes(window: &WindowHandle<ArmadaApp>, what: &str, found: impl Fn(&[UiNode]) -> bool) -> Vec<UiNode> {
        let until = std::time::Instant::now() + WAIT;
        loop {
            ask(window, |_, _| ());
            let nodes = olo_kit::lint::nodes(window);
            if found(&nodes) {
                return nodes;
            }
            assert!(std::time::Instant::now() < until, "{what}: {:?}", nodes.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub(super) fn inside(n: &UiNode, of: &UiNode) -> bool {
        n.x >= of.x - 0.5 && n.y >= of.y - 0.5 && n.x + n.width <= of.x + of.width + 0.5 && n.y + n.height <= of.y + of.height + 0.5
    }

    pub(super) fn named<'a>(nodes: &'a [UiNode], role: &str, name: &str) -> Vec<&'a UiNode> {
        nodes.iter().filter(|n| n.role == role && n.name.as_deref() == Some(name)).collect()
    }

    #[test]
    fn updating_one_pin_keeps_the_draft_and_the_other_pins_buttons() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-report");
        let sock = dir.join("d.sock");
        let _host = pins_host(&sock, Vec::new(), 0);
        let conn = conn_to(&sock);
        let view = serde_json::json!({"type":"column","children":[{"type":"field","id":"note","label":"Note"},{"type":"button","label":"Approve","action":"approve"}]});
        let board = |updating| {
            let mut first = pin("plan", "Plan", false, view.clone(), Value::Null, 1);
            first.updating = updating;
            vec![first, pin("tests", "Tests", false, serde_json::json!({"type":"button","label":"Run tests","action":"test"}), Value::Null, 1)]
        };
        let initial = board(None);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 760.0), move |cx| {
            let mut app = on_pins(initial.clone(), Some(conn), cx);
            app.status = Some(olo_armada_proto::DaemonStatus { pins: olo_armada_proto::PINS_FEEDBACK, ..crate::projects::test_host::status(true) });
            app
        });
        until_nodes(&window, "older host", |nodes| says(nodes, "Update status unavailable") && !named(nodes, "TextInput", "note").is_empty());
        let next = board(Some(olo_armada_proto::PinUpdate { by: "b-x".into(), percent: Some(47), note: Some("Checking estimates".into()) }));
        ask(&window, move |app, cx| {
            app.status.as_mut().unwrap().pins = olo_armada_proto::PINS_UPDATING;
            let field = app.pins_pane.fields.get(&("plan".to_owned(), "note".to_owned())).unwrap();
            field.update(cx, |f, cx| f.set_text("Keep Friday", cx));
            app.pins_came(next, cx);
            cx.invalidate();
        });
        let nodes = until_nodes(&window, "the estimate", |nodes| says(nodes, "Checking estimates") && nodes.iter().any(|n| n.role == "ProgressBar" && n.value.as_deref() == Some("47%")));
        assert!(!named(&nodes, "Button", "Approve")[0].enabled);
        assert!(named(&nodes, "Button", "Run tests")[0].enabled);
        let done = board(None);
        ask(&window, move |app, cx| {
            app.pins_came(done, cx);
            cx.invalidate();
        });
        let nodes = until_nodes(&window, "ready", |nodes| says(nodes, "No pins updating"));
        assert!(named(&nodes, "Button", "Approve")[0].enabled);
        assert!(nodes.iter().any(|n| n.role == "TextInput" && n.value.as_deref() == Some("Keep Friday")));
        window.close();
    }

    /// The pins tab with each new block draws clean in every look and scale, in one, two
    /// and three columns: a wide pin across them all and above them, its grid's buttons in
    /// their rows, folded where the columns don't fit, a command's long line scrolled
    /// rather than run out of its pin, pictures in their boxes before they come.
    #[test]
    fn ui_lint_the_pins_new_blocks_fit_in_one_two_and_three_columns() {
        let mut lint = olo_kit::lint::Lint::new();
        let review = {
            let view = serde_json::json!({ "type": "column", "children": [
                { "type": "grid", "columns": [{ "title": "Change", "share": 2 }, { "title": "Why", "share": 3 }, { "title": "", "width": 200 }], "rows": [{ "key": "r1", "cells": ["Mend the hook’s overdue rule", "It answered a box past its countdown.", [{ "type": "button", "label": "Read It Again Before Its Commit", "action": "again" }]] }] },
                { "type": "command", "label": "To see it again", "command": "OLO_ARMADA_STATE_DIR=/var/tmp/olo-builder-2/state OLO_ARMADA_SOCK=/var/tmp/olo-builder-2/d.sock target/debug/oa pin list t --json" },
                { "type": "row", "children": [{ "type": "text", "text": "A short word" }, { "type": "text", "text": "Words beside it that go on over three lines or more in a narrow pin, set at their tops." }] },
            ] });
            pin("review", "Review", false, view, Value::Null, 2)
        };
        let mut shots = pin(
            "shots",
            "Screenshots",
            false,
            serde_json::json!({ "type": "pictures", "items": [{ "picture": "b", "mark": "before", "caption": "Before the mend" }, { "picture": "a", "mark": "after", "caption": "After it" }, { "picture": "w" }] }),
            Value::Null,
            3,
        );
        shots.pictures = [("b", 1600, 1000), ("a", 1600, 1000), ("w", 640, 2400)]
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
        let standup = pin(
            "standup",
            "Standup",
            false,
            serde_json::json!({ "type": "row", "children": [{ "type": "stat", "label": "Done", "value": "14" }, { "type": "stat", "label": "Blocked", "value": "1" }] }),
            Value::Null,
            4,
        );
        let pins = vec![review, decisions(1), shots, standup];
        let mut across = Vec::new();
        for width in [760.0, 1060.0, 1500.0] {
            let options = WindowOptions::new("Olo Agent Armada", width, 760.0);
            let (shown, also) = (pins.clone(), pins.clone());
            // (The fit rule's room and empty space at the bottom are a window's whose content
            // sets its height: Armada's is the person's size, its status line flush at its
            // foot in every tab. What runs out of its box or pane still counts.)
            let found: Vec<_> = lint
                .window(&options, move |cx| on_pins(shown.clone(), None, cx))
                .into_iter()
                .filter(|f| f.kind != "fit" || !(f.text.contains("above its bottom") || f.text.contains("empty at the bottom")))
                .collect();
            olo_kit::lint::assert_clean(&format!("the pins tab {width} wide"), &found);
            let trees = lint.trees(&options, move |cx| on_pins(also.clone(), None, cx));
            let nodes = trees.iter().map(|(_, nodes)| nodes).find(|nodes| !named(nodes, "Group", "Decisions").is_empty()).expect("the pins are drawn");
            let wide = named(nodes, "Group", "Decisions")[0];
            let others: Vec<&UiNode> = ["Review", "Screenshots", "Standup"].iter().map(|t| *named(nodes, "Group", t).first().unwrap_or_else(|| panic!("{t} is drawn"))).collect();
            for other in &others {
                assert!(wide.y + wide.height <= other.y, "{width}: Decisions sits above {:?}", other.name);
                assert!(wide.x <= other.x + 0.5 && wide.x + wide.width >= other.x + other.width - 0.5, "{width}: Decisions spans {:?}", other.name);
            }
            let mut xs: Vec<i32> = others.iter().map(|o| o.x.round() as i32).collect();
            xs.sort_unstable();
            xs.dedup();
            across.push(xs.len());
            // (Each button in the row it answers, whether the grid folds or not.)
            let table = named(nodes, "Table", "Decisions")[0];
            let rows: Vec<&UiNode> = nodes.iter().filter(|n| n.role == "Row" && inside(n, table)).collect();
            assert_eq!(rows.len(), 2, "{width}: two decisions");
            for label in ["Approve", "Decline"] {
                let buttons = named(nodes, "Button", label);
                assert_eq!(buttons.iter().filter(|b| inside(b, table)).count(), 2, "{width}: {label} in each row");
                for row in &rows {
                    assert_eq!(buttons.iter().filter(|b| inside(b, row)).count(), 1, "{width}: {label} in {:?}", row.name);
                }
            }
            let headers = nodes.iter().filter(|n| n.role == "ColumnHeader" && inside(n, table)).count();
            assert!(headers == 3 || headers == 0, "{width}: the grid's titles over its columns, or none folded ({headers})");
            if width >= 1060.0 {
                assert_eq!(headers, 3, "{width}: the wide grid in its columns");
            }
            assert!(!named(nodes, "Button", "Copy").is_empty(), "{width}: the command's Copy");
        }
        assert_eq!(across, [1, 2, 3], "the pins in one, two and three columns");
    }

    /// Pins that broke the tab before (made-up words, the shapes and lengths of the lead's
    /// first): eight figures in a row, a list whose details are 40 to 110 characters, a long
    /// label over a bar, a field and a check box, a select with a long option, a table wider
    /// than a column; and a pin of unbroken words (a path, a hash, a web address) in its text,
    /// its list and its figure. Clean in every look and scale in one, two and three columns:
    /// the row folds into lines, details go under their words, columns that don't fit are
    /// dropped and said, labels take two lines. (Faults: blocks run out of their box, words
    /// crushed to nothing or drawn over each other.)
    #[test]
    fn ui_lint_pins_with_too_much_in_them_fit_in_one_two_and_three_columns() {
        let mut lint = olo_kit::lint::Lint::new();
        // (And what B1 adds to a pin at its longest: an ask of 300 characters, an answer of
        // as many, a press not sent for a reason that never breaks, and the marks.)
        let most = |words: &str| olo_armada_proto::pin_words(&words.repeat(12));
        let press = |failed: Option<String>, answer: Option<String>| olo_armada_proto::PinPress {
            id: "p1".into(),
            action: "tell".into(),
            row: None,
            by: "sam".into(),
            at: 2_000_000,
            receipt: None,
            failed,
            answer: answer.map(|text| olo_armada_proto::PinAnswered { text, by: "b-api".into(), at: 2_060_000 }),
            ..Default::default()
        };
        let stats: Vec<Value> = ["Done", "Doing", "Blocked", "Waiting on review", "Landed today", "Failed", "Left", "Velocity"]
            .iter()
            .enumerate()
            .map(|(i, label)| serde_json::json!({ "type": "stat", "label": label, "value": format!("{}", (i + 3) * 7), "unit": if i == 7 { "points a week" } else { "" } }))
            .collect();
        let details = [
            "the hook answered a box past its countdown (40)",
            "waits on the release’s suite, which needs a machine of its own to run 38 of its tests",
            "reviewed twice, mended once; the second reading found the fold lost at a restart of the daemon, now kept",
        ];
        let marks = ["done", "doing", "blocked", "failed", "done"];
        let items: Vec<Value> = (0..5).map(|i| serde_json::json!({ "text": format!("Item {i} of the sprint’s work"), "mark": marks[i], "detail": details[i % 3] })).collect();
        let first = pin(
            "first",
            "The Lead’s First Pin",
            false,
            serde_json::json!({ "type": "column", "children": [
                { "type": "heading", "text": "Sprint 12, its second week" },
                { "type": "row", "children": stats },
                { "type": "list", "items": "{{items}}" },
                { "type": "progress", "label": "Through the review of every landing since the release before last", "value": 37, "max": 120 },
                { "type": "row", "children": [
                    { "type": "field", "id": "why", "label": "What the agent should look at again before its next commit", "placeholder": "Words for b-api" },
                    { "type": "checkbox", "id": "now", "label": "Before anything else in its list, even the release" },
                    { "type": "button", "label": "Tell It", "action": "tell" },
                ] },
                { "type": "select", "id": "who", "label": "Who", "options": ["b-api", "the builder that wrote the hook’s countdown and its tests"] },
                { "type": "table", "columns": [
                    { "title": "Item", "width": 160 }, { "title": "Owner", "width": 100 }, { "title": "Since", "width": 90 },
                    { "title": "State", "width": 90 }, { "title": "Branch", "width": 120 }, { "title": "Reviewed by", "width": 140 },
                ], "rows": [["Hook", "b-api", "Mon", "doing", "host-7", "lead"]] },
            ] }),
            serde_json::json!({ "items": items }),
            2,
        );
        let first = PinInfo {
            attention: Some(olo_armada_proto::PinAttention { why: most("Release v2 waits for your Go, after its suite: "), by: "b-api".into(), since: 1, ask_id: "a1".into() }),
            presses: vec![press(None, Some(most("On it: the hook first, then its countdown's tests. ")))],
            ..first
        };
        let unbroken = pin(
            "unbroken",
            "Unbroken",
            false,
            serde_json::json!({ "type": "column", "children": [
                { "type": "text", "text": "/srv/website/checkouts/main/target/debug/build/olo-armada-core-3f9a1c0b7d2e4f6a/out/pins.json", "mono": true },
                { "type": "text", "text": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a089f86d081884c7d659a2feaa0" },
                { "type": "list", "items": ["https://example.com/a/very/long/address/that/never/breaks/where/a/word/ends/index.html?query=and-more"] },
                { "type": "row", "children": [{ "type": "stat", "label": "SHA-256", "value": "9f86d081884c7d659a2feaa0c55ad015" }, { "type": "stat", "label": "Path", "value": "/srv/website/checkouts/main" }] },
            ] }),
            Value::Null,
            3,
        );
        let unbroken = PinInfo { presses: vec![press(Some("/srv/website/checkouts/main/target/debug/build/olo-armada-core-3f9a1c0b7d2e4f6a/out/inbox.sqlite-is-locked".into()), None)], ..unbroken };
        let pins = vec![first, unbroken, decisions(1)];
        let marked = |mut app: ArmadaApp| {
            app.pins_pane.marks.extend([("first".to_owned(), true), ("unbroken".to_owned(), false)]);
            app
        };
        let mut across = Vec::new();
        for width in [760.0, 1060.0, 1500.0] {
            let options = WindowOptions::new("Olo Agent Armada", width, 760.0);
            let (shown, also) = (pins.clone(), pins.clone());
            let found: Vec<_> = lint
                .window(&options, move |cx| marked(on_pins(shown.clone(), None, cx)))
                .into_iter()
                .filter(|f| f.kind != "fit" || !(f.text.contains("above its bottom") || f.text.contains("empty at the bottom")))
                .collect();
            olo_kit::lint::assert_clean(&format!("pins with too much in them, {width} wide"), &found);
            let trees = lint.trees(&options, move |cx| marked(on_pins(also.clone(), None, cx)));
            let nodes = trees.iter().map(|(_, nodes)| nodes).find(|nodes| !named(nodes, "Group", "Unbroken").is_empty()).expect("the pins are drawn");
            // (B1's states there, each in its pin's box: linted, not left out.)
            for (said, of) in [("b-api asks you to look", "The Lead’s First Pin"), ("New since you last looked", "The Lead’s First Pin"), ("Changed since you last looked", "Unbroken")] {
                let node = nodes.iter().find(|n| n.name.as_deref() == Some(said)).unwrap_or_else(|| panic!("{width}: {said} isn't drawn"));
                assert!(inside(node, &named(nodes, "Group", of)[0].clone()), "{width}: {said} outside {of}");
            }
            assert!(nodes.iter().any(|n| n.role == "Error" && n.name.as_deref().is_some_and(|w| w.starts_with("Not sent to"))), "{width}: the press not sent isn't drawn");
            let mut xs: Vec<i32> = ["The Lead’s First Pin", "Unbroken"].iter().map(|t| named(nodes, "Group", t)[0].x.round() as i32).collect();
            xs.dedup();
            across.push(xs.len());
            // (The table's columns that don't fit in a column of two or three are said
            // under it.)
            if width >= 1060.0 {
                assert!(nodes.iter().any(|n| n.name.as_deref().is_some_and(|w| w.contains("don’t fit:") || w.contains("doesn’t fit:"))), "{width}: the columns dropped aren't said");
            }
        }
        assert_eq!(across, [1, 2, 2], "the two pins side by side from two columns on");
    }

    /// A pin folded is its title and foot alone, and moves no other pin between columns:
    /// placed by the blocks its view has, folded or open, only the room under it closes.
    /// (Fault: folding one pin reshuffled the others, so the person lost their place.)
    #[test]
    fn a_pin_folded_moves_no_other_between_columns() {
        let mut lint = olo_kit::lint::Lint::new();
        let tall = |name: &str, title: &str, n: usize, stamp| {
            let children: Vec<Value> = (0..n).map(|i| serde_json::json!({ "type": "text", "text": format!("Line {i} of {title}") })).collect();
            pin(name, title, false, serde_json::json!({ "type": "column", "children": children }), Value::Null, stamp)
        };
        let open = vec![tall("a", "Alpha", 12, 1), tall("b", "Beta", 2, 2), tall("c", "Gamma", 3, 3), tall("d", "Delta", 2, 4)];
        let mut folded = open.clone();
        folded[0].folds.insert(String::new(), true);
        let options = WindowOptions::new("Olo Agent Armada", 1060.0, 760.0);
        let places = |lint: &mut olo_kit::lint::Lint, pins: Vec<PinInfo>| {
            let trees = lint.trees(&options, move |cx| on_pins(pins.clone(), None, cx));
            let nodes = trees.iter().map(|(_, nodes)| nodes).find(|nodes| !named(nodes, "Group", "Alpha").is_empty()).expect("the pins are drawn").clone();
            let xs: Vec<i32> = ["Alpha", "Beta", "Gamma", "Delta"].iter().map(|t| named(&nodes, "Group", t)[0].x.round() as i32).collect();
            (xs, nodes.iter().any(|n| n.name.as_deref() == Some("Line 11 of Alpha")))
        };
        let (open_xs, shown) = places(&mut lint, open);
        let (folded_xs, still) = places(&mut lint, folded);
        assert!(shown && !still, "folded, its blocks are drawn: {still}");
        assert_eq!(open_xs, folded_xs, "folding Alpha moved a pin between columns");
    }

    /// What its agent is shown of a pin is the pin as set: a field the person typed in is
    /// drawn as the view starts it, and the person's words stay theirs in the tab.
    /// (Fault: what a person typed and hasn't sent reaching an agent in its picture.)
    #[test]
    fn a_pin_drawn_for_its_agent_shows_its_fields_as_the_view_starts_them() {
        let mut lint = olo_kit::lint::Lint::new();
        let view = serde_json::json!({ "type": "column", "children": [{ "type": "field", "id": "note", "label": "Note", "value": "as the view starts it" }] });
        let pinned = pin("note", "Note", false, view, Value::Null, 1);
        let shown = vec![pinned.clone()];
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 760.0), move |cx| on_pins(shown.clone(), None, cx));
        let typed = until_nodes(&window, "the field", |nodes| !named(nodes, "TextInput", "note").is_empty());
        assert!(typed.iter().any(|n| n.role == "TextInput" && n.value.as_deref() == Some("as the view starts it")));
        ask(&window, |app, cx| {
            let field = app.pins_pane.fields.get(&("note".to_owned(), "note".to_owned())).expect("the field");
            field.update(cx, |f, cx| f.set_text("the person’s own words, not sent", cx));
        });
        until_nodes(&window, "the person's words", |nodes| nodes.iter().any(|n| n.value.as_deref() == Some("the person’s own words, not sent")));
        let trees = lint.trees(&WindowOptions::new("Drawn", 320.0, 200.0), move |_| crate::pin_draw::PinDrawing::fresh(pinned.clone(), 290.0, Vec::new(), None, Default::default()));
        let fields: Vec<Option<String>> = trees[0].1.iter().filter(|n| n.role == "TextInput").map(|n| n.value.clone()).collect();
        assert_eq!(fields, [Some("as the view starts it".to_owned())]);
        window.close();
    }

    /// The layout lint's own Standup pin (tools/dev/armada-lint's seed, word for word: a
    /// field, then a check box and two buttons in one row, the second the default) is clean
    /// at its narrowest in every look and at every scale: as its agent is shown it, in the
    /// narrowest column (two at their least, which the tab draws the same), and in the tab
    /// of a window at its least width, where the row's last button, the default, lines up
    /// by its ring with the field over it, the ring's edge on the field's (`DEFAULT_RING`'s
    /// rule, everywhere), at 1×, 1.5× and 2×. (Fault: the default button keeps its ring's
    /// room as its margins, which the button's holder, sized by what it holds, didn't count,
    /// so Send Note's face stood 3 points past the field and the pin's box, its ring 6:
    /// found in the agent's picture by the tiled lint, and as much in the tab: the lead's
    /// A3, 2026-12-09.)
    #[test]
    fn ui_lint_the_seeds_standup_is_clean_at_its_narrowest() {
        let mut lint = olo_kit::lint::Lint::new();
        let view: Value = serde_json::from_str(r#"{"type":"column","children":[{"type":"row","children":[{"type":"stat","label":"Done","value":"{{done}}"},{"type":"stat","label":"In progress","value":"{{doing}}"},{"type":"stat","label":"Blocked","value":"{{blocked}}"}]},{"type":"progress","label":"Billing endpoints","value":"{{done}}","max":"{{total}}"},{"type":"heading","text":"Today"},{"type":"list","items":"{{today}}"},{"type":"divider"},{"type":"field","id":"note","label":"Note for b-api","placeholder":"Anything it should know…"},{"type":"row","align":"end","children":[{"type":"checkbox","id":"urgent","label":"Urgent"},{"type":"button","label":"Ask for an Update","action":"update"},{"type":"button","label":"Send Note","action":"note","default":true}]}]}"#).unwrap();
        let data: Value = serde_json::from_str(r#"{"done":14,"doing":3,"blocked":1,"total":22,"today":[{"text":"Subscriptions: upgrade and downgrade","mark":"doing"},{"text":"EU cards: waiting on the Stripe or Adyen decision","mark":"blocked"},{"text":"Tax lines on invoices","mark":"todo"}]}"#).unwrap();
        let standup = pin("standup", "Standup: b-api", false, view, data, 1);
        let drawn = standup.clone();
        let column = crate::pin_draw::NARROWEST_COLUMN;
        let options = WindowOptions::new("Drawn", column + 2.0 * m::WINDOW_INSET, 400.0).fits_content();
        olo_kit::lint::assert_clean(
            "the Standup pin drawn for its agent at its narrowest",
            &lint.window(&options, move |_| crate::pin_draw::PinDrawing::fresh(drawn.clone(), column, Vec::new(), None, Default::default())),
        );
        let (shown, also) = (vec![standup.clone()], vec![standup]);
        let options = WindowOptions::new("Olo Agent Armada", crate::MIN_WIDTH, 760.0);
        let found: Vec<_> = lint
            .window(&options, move |cx| on_pins(shown.clone(), None, cx))
            .into_iter()
            .filter(|f| f.kind != "fit" || !(f.text.contains("above its bottom") || f.text.contains("empty at the bottom")))
            .collect();
        olo_kit::lint::assert_clean("the Standup pin in the tab of a window at its least width", &found);
        let window = olo_kit::open_window(options, move |cx| on_pins(also.clone(), None, cx));
        for scale in [1.0f32, 1.5, 2.0] {
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |_, cx| {
                cx.set_headless_scale(scale);
                cx.scale_factor() == scale
            }) {
                assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                std::thread::sleep(Duration::from_millis(20));
            }
            let nodes = until_nodes(&window, "the Standup pin's row", |nodes| !named(nodes, "Button", "Send Note").is_empty());
            let send = named(&nodes, "Button", "Send Note")[0];
            let field = named(&nodes, "TextInput", "note")[0];
            let pinned = named(&nodes, "Group", "Standup: b-api")[0];
            // (The field a person sees is its well, `TEXT_INSET` past its words' node each side.)
            let well = field.x + field.width + m::TEXT_INSET;
            let ring = send.x + send.width + olo_kit::widgets::DEFAULT_RING;
            assert!((ring - well).abs() <= 0.5, "{scale}×: Send Note's ring ends at {ring}, the field over it at {well}");
            assert!(inside(send, pinned), "{scale}×: Send Note out of its pin: {send:?} in {pinned:?}");
        }
        window.close();
    }

    /// A pin across the whole tab is as wide as the columns under it, together, edge to
    /// edge: in one column (the tabs folded into their pop-up, and not), in two and in three.
    /// (Fault: with the tabs folded, the columns were laid out for a panel's insets the page
    /// doesn't have, 16 points narrower than the well, and a wide pin stood 15 points past
    /// them; the agent's picture at the person's width was drawn that much narrower: the
    /// lead's review of A, 2026-12-09.)
    #[test]
    fn a_wide_pin_is_as_wide_as_the_columns_under_it() {
        let _lint = olo_kit::lint::Lint::new();
        let text = |t: &str| serde_json::json!({ "type": "text", "text": t });
        let titles = ["Alpha", "Beta", "Gamma"];
        let mut pins = vec![decisions(1)];
        pins.extend(titles.iter().map(|t| pin(&t.to_lowercase(), t, false, text(t), Value::Null, 1)));
        let mut seen = std::collections::BTreeSet::new();
        for width in [560.0f32, 640.0, 780.0, 1100.0, 1600.0] {
            let shown = pins.clone();
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", width, 800.0), move |cx| on_pins(shown.clone(), None, cx));
            let nodes = until_nodes(&window, "the pins", |nodes| ["Decisions"].iter().chain(&titles).all(|t| named(nodes, "Group", t).len() == 1));
            let edges = |title: &str| named(&nodes, "Group", title).first().map(|n| (n.x, n.x + n.width)).unwrap();
            let wide = edges("Decisions");
            let columns: Vec<(f32, f32)> = titles.iter().map(|t| edges(t)).collect();
            let (left, right) = (columns.iter().map(|c| c.0).fold(f32::MAX, f32::min), columns.iter().map(|c| c.1).fold(f32::MIN, f32::max));
            let folded = ask(&window, |app, _| app.tabs_folded);
            assert!((wide.0 - left).abs() <= 1.0 && (wide.1 - right).abs() <= 1.0, "{width} wide (tabs folded: {folded}): the wide pin {wide:?}, the columns {left}…{right}");
            let mut lefts: Vec<i32> = columns.iter().map(|c| c.0.round() as i32).collect();
            lefts.sort_unstable();
            lefts.dedup();
            seen.insert((lefts.len(), folded));
            window.close();
        }
        let across: std::collections::BTreeSet<usize> = seen.iter().map(|(n, _)| *n).collect();
        assert!(across.len() == 3 && seen.contains(&(1, true)) && seen.contains(&(1, false)), "not every layout was tried: {seen:?}");
    }

    /// A pin of a project the app isn't showing is drawn for its agent from its own project:
    /// its picture is fetched there. (Fault: an app showing t, asked for a pin of b, fetched
    /// its picture from t, was told there is no such item, and its agent was told the
    /// picture couldn't be shown where the person sees it: the lead's review of A,
    /// 2026-12-09.)
    #[test]
    fn a_pin_of_another_project_is_drawn_with_its_own_pictures() {
        let _lint = olo_kit::lint::Lint::new();
        let mut png = Vec::new();
        image::RgbaImage::new(8, 6).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let sha: String = sha2::Sha256::digest(&png).iter().map(|b| format!("{b:02x}")).collect();
        let dir = host_dir("pin-draw-other");
        let sock = dir.join("d.sock");
        let (_, fetched) = pins_host(&sock, vec![("i-shot".into(), png)], 0);
        let conn = conn_to(&sock);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 760.0), move |cx| on_pins(Vec::new(), Some(conn), cx));
        let mut theirs = pin("shot", "Shot", false, serde_json::json!({ "type": "picture", "picture": "shot" }), Value::Null, 1);
        theirs.tree_id = "b".into();
        theirs.pictures = vec![olo_armada_proto::PinPicture { key: "shot".into(), item_id: "i-shot".into(), name: "shot.png".into(), size: 1, sha256: sha, width: 8, height: 6 }];
        ask(&window, move |app, cx| app.pin_draw_asked(1, Box::new(theirs), cx));
        assert_eq!(fetched.recv_timeout(WAIT).ok().as_deref(), Some("b/i-shot"), "its picture fetched from another project");
        window.close();
    }

    /// A grid's row's words and its buttons' labels stand on one line, to the device pixel,
    /// at every scale and wherever the row's top falls on the pixels, in words of each size
    /// and face: each cell's words dropped by whole device pixels (`Button::words_drop`).
    /// Dropped by points (3.456 at the plain size), the words' top was rounded to a device
    /// pixel on its own, and where that took it down they stood a pixel above the labels: at
    /// 1×, a row whose top was whole (2026-12-08).
    #[test]
    fn a_rows_words_and_its_buttons_labels_stand_on_one_line_at_every_scale() {
        let _lint = olo_kit::lint::Lint::new();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| on_pins(vec![decisions_rows()], None, cx));
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |_, cx| {
                cx.set_headless_scale(scale);
                cx.scale_factor() == scale
            }) {
                assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                std::thread::sleep(Duration::from_millis(20));
            }
            let nodes = until_nodes(&window, "the six decisions", |nodes| nodes.iter().filter(|n| n.role == "Row").count() == 6);
            // (On the window's looper, not in the app's update, which holds the app's view: a
            // drawing asked for there doesn't draw it.)
            let drawn = {
                let (tx, rx) = mpsc::channel();
                window.with(move |cx| {
                    let _ = tx.send(olo_kit::review::drawn_lines(cx));
                });
                rx.recv_timeout(WAIT).expect("the window's looper answers")
            };
            let device = |points: f32| (points * scale).round() as i32;
            // (Where in a point each row's top falls: rows on more than one place at each
            // scale but 1×, a whole point and a half at 2×, or the test proves less.)
            let mut parts = Vec::new();
            for (at, (why, small, mono)) in WHY.iter().enumerate() {
                let code = format!("E{}", at + 1);
                let row = nodes.iter().find(|n| n.role == "Row" && n.name.as_deref() == Some(code.as_str())).unwrap_or_else(|| panic!("{scale}×: the row {code}"));
                // (Each cell's words where the text system sets their first line, from where
                // the layout put them: their own nodes, not the row's, named by its first.)
                let mut lines = Vec::new();
                for (words, size, mono) in [
                    (code.clone(), style::PLAIN_SIZE, false),
                    (format!("Decision {}", at + 1), style::PLAIN_SIZE, false),
                    ((*why).to_owned(), if *small { style::SMALL_SIZE } else { style::PLAIN_SIZE }, *mono),
                ] {
                    let n = nodes.iter().find(|n| n.role != "Row" && n.name.as_deref() == Some(words.as_str())).unwrap_or_else(|| panic!("{scale}×: “{words}”"));
                    let top = n.y;
                    let line = ask(&window, move |_, cx| {
                        let font = if mono { style::mono_font(FontWeight::NORMAL) } else { style::ui_font(FontWeight::NORMAL) };
                        f32::from(style::paragraph_baseline_with(cx.text_system(), scale, px(top), size * style::LINE_HEIGHT, size, font))
                    });
                    lines.push((words, device(line)));
                }
                for label in ["Approve", "Decline"] {
                    let button = named(&nodes, "Button", label).into_iter().find(|b| inside(b, row)).unwrap_or_else(|| panic!("{scale}×: {label} in {code}"));
                    let on: Vec<i32> =
                        drawn.iter().filter(|(words, baseline, _)| words == label && *baseline > button.y && *baseline < button.y + button.height).map(|(_, baseline, _)| device(*baseline)).collect();
                    assert_eq!(on.len(), 1, "{scale}×, {code}: {label}'s label drawn once in its button: {drawn:?}");
                    for (words, line) in &lines {
                        assert_eq!(*line, on[0], "{scale}×, {code}: “{words}” on another device pixel than {label}'s label (the row at {}, the button at {})", row.y, button.y);
                    }
                }
                parts.push(((row.y.fract() * 1000.0).round() as i32, code));
            }
            let mut places: Vec<i32> = parts.iter().map(|(part, _)| *part).collect();
            places.sort_unstable();
            places.dedup();
            assert!(scale == 1.0 || places.len() > 1, "{scale}×: every row's top at one place in a point: {parts:?}");
            if scale == 2.0 {
                assert!(places.contains(&0) && places.contains(&500), "2×: no row on a whole point and one on a half: {parts:?}");
            }
        }
    }

    /// A stat's figure and a select's choice beside it in a row stand on one line, to the
    /// device pixel, and so do their labels, at every scale and wherever the row's top falls
    /// (a Burn Down pin's "23 points" and "Sprint 12"). The figure centred in a box of 26
    /// points stood a pixel off the choice beside it (B4).
    #[test]
    fn a_figure_and_a_choice_beside_it_stand_on_one_line_at_every_scale() {
        let _lint = olo_kit::lint::Lint::new();
        let row = serde_json::json!({ "type": "row", "children": [
            { "type": "stat", "label": "Remaining", "value": "{{left}}", "unit": "points" },
            { "type": "select", "id": "sprint", "label": "Sprint", "options": "{{sprints}}", "value": "{{sprint}}" }
        ] });
        let data = serde_json::json!({ "left": 23, "sprint": "Sprint 12", "sprints": ["Sprint 11", "Sprint 12"] });
        // (Three of it, a line of words more above each row than the last: rows on more
        // than one place in a point.)
        let pins: Vec<PinInfo> = (0..3)
            .map(|above| {
                let mut children: Vec<Value> = (0..above).map(|n| serde_json::json!({ "type": "text", "text": format!("Note {n}") })).collect();
                children.push(row.clone());
                pin(&format!("burndown{above}"), "Burn Down", false, serde_json::json!({ "type": "column", "children": children }), data.clone(), 1)
            })
            .collect();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| on_pins(pins, None, cx));
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |_, cx| {
                cx.set_headless_scale(scale);
                cx.scale_factor() == scale
            }) {
                assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                std::thread::sleep(Duration::from_millis(20));
            }
            until_nodes(&window, "the three pins", |nodes| nodes.iter().filter(|n| n.name.as_deref() == Some("Remaining")).count() == 3);
            let drawn = {
                let (tx, rx) = mpsc::channel();
                window.with(move |cx| {
                    let _ = tx.send(olo_kit::review::drawn_lines(cx));
                });
                rx.recv_timeout(WAIT).expect("the window's looper answers")
            };
            let lines = |words: &str| {
                let mut on: Vec<f32> = drawn.iter().filter(|(w, _, _)| w == words).map(|(_, baseline, _)| *baseline).collect();
                on.sort_by(f32::total_cmp);
                assert_eq!(on.len(), 3, "{scale}×: “{words}” drawn once in each pin: {drawn:?}");
                on
            };
            let device = |points: f32| (points * scale).round() as i32;
            for (left, right) in [("23 points", "Sprint 12"), ("Remaining", "Sprint")] {
                for (a, b) in lines(left).into_iter().zip(lines(right)) {
                    assert_eq!(device(a), device(b), "{scale}×: “{left}” at {a}, “{right}” at {b}: on two device pixels");
                }
            }
        }
    }

    /// A button in a grid's row says the row (and its grid's place) to the pin's agent; from
    /// the press its row's buttons are off (another row's on) and its last cell says what
    /// became of it, here from a host that keeps no presses (one older than `PINS_ASK`):
    /// sent, till the agent sets the pin again. One the daemon refuses leaves the row as it
    /// was, to be pressed again, the refusal said in its last cell. A row's words that came
    /// out of the data are as they are ("{{v1}}" in a decision isn't read against the
    /// data). Two grids of one pin with the same rows are told apart, and a row pressed
    /// twice before it is drawn off asks once. A grid's place is as its host counts it, a
    /// grid in a folded section and one with no rows counted too. (Fault: the host, reading
    /// whether a row was acted on, looked at another grid than the one pressed.)
    #[test]
    fn a_press_in_a_grids_row_says_the_row_and_holds_it_until_the_pin_is_set_again() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-press");
        let sock = dir.join("d.sock");
        let (asked, _) = pins_host(&sock, Vec::new(), 1);
        let conn = conn_to(&sock);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| on_pins(vec![decisions(1)], Some(conn), cx));
        let row_of =
            |nodes: &[UiNode], name: &str| nodes.iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|n| n.starts_with(name))).cloned().unwrap_or_else(|| panic!("the row “{name}”"));
        let button_in =
            |nodes: &[UiNode], row: &UiNode, label: &str| named(nodes, "Button", label).into_iter().find(|b| inside(b, row)).cloned().unwrap_or_else(|| panic!("{label} in {:?}", row.name));
        let nodes = until_nodes(&window, "the decisions drawn", |nodes| nodes.iter().any(|n| n.role == "Row"));
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("An older app reads it as {{v1}}.")), "a decision's words were read against the data");
        let first = row_of(&nodes, "Run the release");
        let approve = button_in(&nodes, &first, "Approve");
        assert!(approve.enabled);
        let at = point(px(approve.x + approve.width / 2.0), px(approve.y + approve.height / 2.0));
        let next_action = || loop {
            match asked.recv_timeout(WAIT).expect("the host is told of the press") {
                Request::PinAction { name, action, values, grid, .. } => {
                    assert!(grid.is_some(), "a row's press without its grid's place");
                    break (name, action, values);
                }
                _ => continue,
            }
        };
        let told = |n: &UiNode| n.name.as_deref().is_some_and(|n| n.starts_with("Sent to b-x at "));
        // (Refused: the row as it was, and the refusal said.)
        ask(&window, move |_, cx| cx.headless_click(at));
        assert_eq!(next_action().2, serde_json::json!({ "row": "h1" }));
        let nodes = until_nodes(&window, "the refusal said", |nodes| nodes.iter().any(|n| n.name.as_deref().is_some_and(|name| name.contains(REFUSED))));
        let first = row_of(&nodes, "Run the release");
        assert!(button_in(&nodes, &first, "Approve").enabled && !nodes.iter().any(told), "a refused press marked its row");
        assert!(nodes.iter().filter(|n| n.name.as_deref().is_some_and(|name| name.contains(REFUSED))).all(|n| n.role == "Error" && inside(n, &first)), "the refusal said elsewhere than its row");
        // (Told: marked.)
        ask(&window, move |_, cx| cx.headless_click(at));
        assert_eq!(next_action(), ("decisions".to_owned(), "approve".to_owned(), serde_json::json!({ "row": "h1" })));
        let nodes = until_nodes(&window, "the row says it was pressed", |nodes| nodes.iter().any(told));
        let (first, second) = (row_of(&nodes, "Run the release"), row_of(&nodes, "Keep the old"));
        assert!(!button_in(&nodes, &first, "Approve").enabled && !button_in(&nodes, &first, "Decline").enabled, "the pressed row's buttons are off");
        assert!(button_in(&nodes, &second, "Approve").enabled, "another row's are on");
        assert!(nodes.iter().filter(|n| told(n)).all(|n| inside(n, &first)), "said in its row");
        // (The agent answers by setting the pin again: as it is then, the row stands again.)
        ask(&window, |app, cx| {
            app.pins_came(vec![decisions(2)], cx);
            cx.invalidate();
        });
        let nodes = until_nodes(&window, "the row stands again", |nodes| !nodes.iter().any(told));
        assert!(button_in(&nodes, &row_of(&nodes, "Run the release"), "Approve").enabled);

        // (Two grids with the same rows: the second's h1 pressed twice in one turn, before
        // it is drawn off. Asked once; marked in that grid alone.)
        let mut twice = decisions(3);
        let grid = twice.view.clone();
        twice.view = serde_json::json!({ "type": "column", "children": [grid.clone(), grid] });
        ask(&window, move |app, cx| {
            app.pins_came(vec![twice], cx);
            cx.invalidate();
        });
        until_nodes(&window, "the two grids drawn", |nodes| nodes.iter().filter(|n| n.role == "Row" && n.name.as_deref().is_some_and(|n| n.starts_with("Run the release"))).count() == 2);
        let press = Msg::Pins(PinsMsg::Press { pin: "decisions".into(), action: "approve".into(), row: Some((1, "h1".into())), button: String::new() });
        ask(&window, move |app, cx| {
            app.message(press.clone(), cx);
            app.message(press, cx);
        });
        assert_eq!(next_action().2, serde_json::json!({ "row": "h1" }));
        let nodes = until_nodes(&window, "the second grid's row says it was pressed", |nodes| nodes.iter().any(told));
        let mut rows: Vec<UiNode> = nodes.iter().filter(|n| n.role == "Row" && n.name.as_deref().is_some_and(|n| n.starts_with("Run the release"))).cloned().collect();
        rows.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert!(button_in(&nodes, &rows[0], "Approve").enabled && !button_in(&nodes, &rows[1], "Approve").enabled, "the other grid's row was held");
        assert!(nodes.iter().filter(|n| told(n)).all(|n| inside(n, &rows[1])), "said in the other grid's row");
        let late = std::time::Instant::now() + Duration::from_millis(500);
        while let Some(left) = late.checked_duration_since(std::time::Instant::now()) {
            if let Ok(Request::PinAction { .. }) = asked.recv_timeout(left) {
                panic!("a row pressed twice asked twice");
            }
        }

        // (After a folded section's grid and a grid with no rows: its place is 2.)
        let mut third = decisions(4);
        let grid = third.view.clone();
        let older = serde_json::json!({ "type": "section", "id": "older", "title": "Older", "collapsed": true, "children": [grid.clone()] });
        let empty = serde_json::json!({ "type": "grid", "columns": [{ "title": "Item" }], "rows": [] });
        third.view = serde_json::json!({ "type": "column", "children": [older, empty, grid] });
        ask(&window, move |app, cx| {
            app.pins_came(vec![third], cx);
            cx.invalidate();
        });
        let nodes = until_nodes(&window, "the third grid drawn alone", |nodes| {
            nodes.iter().filter(|n| n.role == "Row" && n.name.as_deref().is_some_and(|n| n.starts_with("Run the release"))).count() == 1 && !nodes.iter().any(told)
        });
        let approve = button_in(&nodes, &row_of(&nodes, "Run the release"), "Approve");
        let at = point(px(approve.x + approve.width / 2.0), px(approve.y + approve.height / 2.0));
        ask(&window, move |_, cx| cx.headless_click(at));
        let grid = loop {
            if let Request::PinAction { grid, .. } = asked.recv_timeout(WAIT).expect("the host is told of the press") {
                break grid;
            }
        };
        assert_eq!(grid, Some(2), "a grid's place not as its host counts it");
        window.close();
    }

    /// Agent Pins' count of the pins that want the person: each pin once, whether its agent
    /// asks or its kind's data waits on their answer (the daemon's `waits`), in amber, with
    /// words that fit what is counted; a pin that waits on nothing is no count. (Faults: an
    /// outstanding decision never counted, Ben 2026-12-10; a pin that waits and asks counted
    /// twice; a tip that says "asks you to look" of pins waiting for an answer.)
    #[test]
    fn a_pin_that_waits_on_the_person_counts_once_on_the_tab_in_words_that_fit() {
        let _lint = olo_kit::lint::Lint::new();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), |cx| {
            let mut app = on_pins(Vec::new(), None, cx);
            app.tab = MainTab::Agent;
            app
        });
        let named = |name: &str| PinInfo { name: name.into(), title: name.into(), ..decisions(1) };
        let waits = |name: &str| PinInfo { waits: Some(olo_armada_proto::PinWaits { on: olo_armada_proto::PinWaitsOn::Answer, open: 1, told: Default::default(), asked: None, tell_at: None }), ..named(name) };
        let asks = |pin: PinInfo| PinInfo { attention: Some(olo_armada_proto::PinAttention { why: "Release v2 waits for your Go".into(), by: "b-x".into(), since: 2, ask_id: "a1".into() }), ..pin };
        let badge = |pins: Vec<PinInfo>| {
            ask(&window, move |app, cx| {
                app.pins_came(pins, cx);
                let (badges, tips) = app.tab_badges();
                (badges[MainTab::Pins.index()].clone().map(|(n, ink)| (n.to_string(), ink == crate::WARNING_AMBER)), tips[MainTab::Pins.index()].as_ref().map(|t| t.to_string()))
            })
        };
        let amber = |n: &str, tip: &str| (Some((n.to_owned(), true)), Some(tip.to_owned()));
        assert_eq!(badge(vec![waits("db")]), amber("1", "1 pin waits for your answer"));
        assert_eq!(badge(vec![waits("db"), waits("ci")]), amber("2", "2 pins wait for your answer"));
        assert_eq!(badge(vec![asks(waits("db"))]), amber("1", "1 pin waits for your answer"), "a pin that waits and asks counted twice");
        assert_eq!(badge(vec![waits("db"), asks(named("deploy"))]), amber("2", "2 pins wait for you"));
        assert_eq!(badge(vec![asks(decisions(1))]), amber("1", "1 pin asks you to look at it"));
        assert_eq!(badge(vec![decisions(1)]), (None, None), "a pin with buttons that waits on nothing");
        window.close();
    }

    /// What asks for the person on Agent Pins is said in a desktop note in its own words: a
    /// pin of a project not shown, from its event (Activity lists the project shown alone),
    /// with that project's name; one of the project shown, by Activity alone; one pinned as
    /// it asks, the ask alone. (Faults: nothing told the person of a pin asking in a
    /// project not shown, 2026-12-10; a pin pinned as it asks said as "2 new items on Agent
    /// Pins".)
    #[test]
    fn a_pin_that_asks_is_said_in_a_note_of_its_own_words_from_any_project() {
        let _lint = olo_kit::lint::Lint::new();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), |cx| {
            let mut app = on_pins(Vec::new(), None, cx);
            app.trees = vec![crate::projects::test_host::project("t", "Website", 1), crate::projects::test_host::project("site", "Billing", 1)];
            app.tab = MainTab::Agent;
            app
        });
        let asked = |tree: &str, name: &str| olo_armada_proto::ArmadaEvent {
            seq: 9,
            ts: 1,
            tree_id: tree.into(),
            agent_id: None,
            handle: Some("b-x".into()),
            kind: olo_armada_proto::EventKind::PinAsked,
            summary: format!("b-x waits for your answer on the pin “{name}”: Which database?"),
            payload: serde_json::json!({ "name": name, "title": name, "why": "Which database?", "ask_id": "a1", "waits": "answer" }),
            last_message: None,
        };
        let said = |window: &WindowHandle<ArmadaApp>| {
            let until = std::time::Instant::now() + crate::projects::test_host::WAIT;
            loop {
                let said = ask(window, |app, _| std::mem::take(&mut app.arrivals.said));
                if !said.is_empty() || std::time::Instant::now() > until {
                    return said;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let (billing, website) = (asked("site", "db"), asked("t", "ci"));
        ask(&window, move |app, cx| {
            app.message(Msg::Push(Box::new(olo_armada_proto::ServerPush::Event(billing))), cx);
            app.message(Msg::Push(Box::new(olo_armada_proto::ServerPush::Event(website))), cx);
        });
        assert_eq!(said(&window), vec![("b-x waits for your answer on the pin “db”: Which database?".to_owned(), "Billing".to_owned())]);

        // (Pinned as it asks: the ask's words.)
        ask(&window, |app, cx| {
            let host = app.host_key();
            let arrival = |title: &str, asks: bool| crate::arrivals::Arrival {
                host: host.clone(),
                tree_id: "site".into(),
                tab: MainTab::Pins,
                also: None,
                item_id: "deploy".into(),
                from: "b-x".into(),
                title: title.into(),
                body: "Billing".into(),
                asks,
            };
            let many: crate::arrivals::Many = |arrivals| (format!("{} new items on Agent Pins", arrivals.len()), String::new());
            app.arrived(arrival("b-x pinned “deploy”", false), many, cx);
            app.arrived(arrival("b-x asks you to look at the pin “deploy”: Go?", true), many, cx);
        });
        assert_eq!(said(&window), vec![("b-x asks you to look at the pin “deploy”: Go?".to_owned(), "Billing".to_owned())]);
        window.close();
    }

    /// The Pins tab's badge and its marks (ARMADA-HOST-3 B1, points 5 and 7). A pin the
    /// person hasn't seen pinned is counted in slate on the tab while another shows; a pin
    /// changed, never (data alone raises none). Shown in a window that isn't the one in
    /// front, nothing is seen; in the one in front, each is marked seen on the host (its
    /// events, for every app of theirs), the count goes, and each is marked by its title,
    /// "New since you last looked" or "Changed since …", till the tab is left. A pin that asks for
    /// the person is counted in amber, over the slate, and stays counted while shown; Got It
    /// on its alert ends it on the host. (Faults: a badge that never clears or clears
    /// unseen; a glance at a window behind another taken as seen; an ask ended by looking.)
    #[test]
    fn a_new_pin_is_counted_till_it_is_seen_and_an_ask_till_the_person_answers_it() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-new");
        let sock = dir.join("d.sock");
        let (asked, _) = pins_host(&sock, Vec::new(), 0);
        let conn = conn_to(&sock);
        let standup = pin("standup", "Standup", false, serde_json::json!({ "type": "text", "text": "Shipped the sign-in page" }), serde_json::json!({}), 1);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| {
            let mut app = on_pins(vec![standup, decisions(1)], Some(conn), cx);
            app.tab = MainTab::Agent;
            app.activity.tree_id = Some("t".into());
            app.activity.pins_new = vec![
                olo_armada_proto::activity::PinNew { name: "standup".into(), added: true, seqs: vec![5] },
                olo_armada_proto::activity::PinNew { name: "decisions".into(), added: false, seqs: vec![6, 7] },
            ];
            app
        });
        let pins_badge = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |app, _| {
                let (badges, tips) = app.tab_badges();
                (badges[MainTab::Pins.index()].clone().map(|(n, ink)| (n.to_string(), ink)), tips[MainTab::Pins.index()].as_ref().map(|t| t.to_string()), crate::badges::slate())
            })
        };
        let (badge, tip, slate) = pins_badge(&window);
        assert_eq!((badge, tip.as_deref()), (Some(("1".to_owned(), slate)), Some("1 pin you haven’t seen")), "the pin pinned counted, the one changed not");
        // (Shown in a window behind another: nothing seen.)
        ask(&window, |app, cx| app.message(Msg::SelectTab(MainTab::Pins.index()), cx));
        let marked = |asked: &mpsc::Receiver<Request>, within: Duration| {
            let until = std::time::Instant::now() + within;
            while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                match asked.recv_timeout(left) {
                    Ok(Request::ActivityMark { seqs, seen, .. }) => return Some((seqs, seen)),
                    Ok(_) => continue,
                    Err(_) => return None,
                }
            }
            None
        };
        assert_eq!(marked(&asked, Duration::from_millis(400)), None, "seen in a window that isn't in front");
        // (The window the person uses: seen, on the host, and marked here.)
        ask(&window, |_, cx| cx.headless_active(true));
        assert_eq!(marked(&asked, WAIT), Some((vec![5, 6, 7], Some(true))));
        let nodes = until_nodes(&window, "each pin marked by its title", |nodes| nodes.iter().any(|n| n.role == "Status" && n.name.as_deref() == Some("New since you last looked")));
        let group = |name: &str| named(&nodes, "Group", name).first().copied().cloned().unwrap_or_else(|| panic!("the box {name}"));
        let mark = |said: &str| named(&nodes, "Status", said).first().copied().cloned().unwrap_or_else(|| panic!("the mark {said}"));
        assert!(inside(&mark("New since you last looked"), &group("Standup")), "New by Standup's title");
        assert!(inside(&mark("Changed since you last looked"), &group("Decisions")), "Changed by Decisions' title");
        assert_eq!(pins_badge(&window).0, None, "shown: the count gone");
        // (Left, the marks go; shown again, nothing is new.)
        ask(&window, |app, cx| app.message(Msg::SelectTab(MainTab::Agent.index()), cx));
        ask(&window, |app, cx| app.message(Msg::SelectTab(MainTab::Pins.index()), cx));
        let nodes = until_nodes(&window, "the Pins tab again", |nodes| !named(nodes, "Group", "Standup").is_empty());
        assert!(!nodes.iter().any(|n| n.role == "Status" && matches!(n.name.as_deref(), Some("New since you last looked" | "Changed since you last looked"))), "marked still once left");

        // An ask: amber, counted while shown, till Got It.
        let mut asking = decisions(2);
        asking.attention = Some(olo_armada_proto::PinAttention { why: "Release v2 waits for your Go".into(), by: "b-x".into(), since: 2, ask_id: "a1".into() });
        ask(&window, move |app, cx| {
            app.pins_came(vec![asking], cx);
            app.activity.pins_new = vec![olo_armada_proto::activity::PinNew { name: "decisions".into(), added: true, seqs: vec![8] }];
            app.message(Msg::SelectTab(MainTab::Agent.index()), cx);
        });
        let (badge, tip, _) = pins_badge(&window);
        assert_eq!((badge, tip.as_deref()), (Some(("1".to_owned(), crate::WARNING_AMBER)), Some("1 pin asks you to look at it")), "amber over slate");
        ask(&window, |app, cx| app.message(Msg::SelectTab(MainTab::Pins.index()), cx));
        let nodes = until_nodes(&window, "the ask's alert", |nodes| !named(nodes, "Button", "Got It").is_empty());
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("Release v2 waits for your Go")), "its why");
        assert_eq!(pins_badge(&window).0.map(|(n, ink)| (n, ink == crate::WARNING_AMBER)), Some(("1".to_owned(), true)), "shown, it still asks");
        let got_it = named(&nodes, "Button", "Got It")[0].clone();
        assert!(got_it.enabled && inside(&got_it, &named(&nodes, "Group", "Decisions")[0].clone()));
        let at = point(px(got_it.x + got_it.width / 2.0), px(got_it.y + got_it.height / 2.0));
        ask(&window, move |_, cx| cx.headless_click(at));
        let ended = loop {
            match asked.recv_timeout(WAIT).expect("Got It told the host") {
                Request::PinAttention { tree_id, name, why } => break (tree_id, name, why),
                _ => continue,
            }
        };
        assert_eq!(ended, ("t".to_owned(), "decisions".to_owned(), None));
        window.close();
    }

    /// A pin's press, as the person meets it (ARMADA-HOST-3 B1, point 6; request 109): at
    /// once every button of the pin is off and "Sending…" is said under them, and pressed
    /// again it sends nothing more; sent, its field's words are emptied (one the view keeps
    /// stays, and a check box as it was), and it is said sent; then what became of it is
    /// said under its buttons, from the press its host keeps: the receipt's words and time
    /// (in words of its agent's harness where the app lists it, else words that name none),
    /// its agent's answer, the pin set again since, or why it wasn't given, in the error's
    /// ink (said there once: not on the status line too), its words still in the field;
    /// what its host gives cleaned and bounded here.
    /// (Faults: a press sent twice by a double click, a person left guessing what became of
    /// it, words lost when it failed, a harness named that its agent isn't, a host's bell or
    /// endless line drawn as it came.)
    #[test]
    fn a_press_says_sending_then_what_became_of_it_and_keeps_words_that_didnt_go() {
        use std::io::{BufRead, Write};
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-press-fate");
        let sock = dir.join("d.sock");
        // (A host that holds each press till the test answers it.)
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let (tx, asked) = mpsc::channel::<Request>();
        let (answer, answers) = mpsc::channel::<Option<(&'static str, &'static str)>>();
        let answers = Arc::new(std::sync::Mutex::new(answers));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, answers) = (tx.clone(), answers.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines() {
                        let Ok(line) = line else { return };
                        let Ok(env) = serde_json::from_str::<olo_armada_proto::RpcEnvelope>(&line) else { return };
                        let pressed = matches!(env.request, Request::PinAction { .. });
                        let _ = tx.send(env.request);
                        let reply = match pressed.then(|| answers.lock().unwrap().recv_timeout(WAIT).ok().flatten()).flatten() {
                            Some((code, why)) => olo_armada_proto::RpcReply::err(env.id, code, why),
                            None => olo_armada_proto::RpcReply::ok(env.id, ResponseData::Ok),
                        };
                        if out.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let conn = conn_to(&sock);
        let view = serde_json::json!({ "type": "column", "children": [
            { "type": "button", "label": "Ask for an Update", "action": "ask" },
            { "type": "field", "id": "topic", "label": "Topic", "keep": true },
            { "type": "checkbox", "id": "urgent", "label": "Urgent", "value": true },
            { "type": "field", "id": "note", "label": "Note for b-x" },
            { "type": "row", "align": "end", "children": [{ "type": "button", "label": "Send Note", "action": "note" }] }
        ] });
        let standup = |presses: Vec<olo_armada_proto::PinPress>, stamp: i64| PinInfo { presses, ..pin("standup", "Standup", false, view.clone(), serde_json::json!({}), stamp) };
        let first = standup(Vec::new(), 1_000);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| on_pins(vec![first], Some(conn), cx));
        let type_in = |window: &WindowHandle<ArmadaApp>, note: &'static str, topic: &'static str| {
            ask(window, move |app, cx| {
                for ((_, id), field) in &app.pins_pane.fields {
                    field.update(cx, |f, cx| f.set_text(if id == "note" { note } else { topic }, cx));
                }
            })
        };
        let typed = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |app, cx| {
                let mut words: Vec<(String, String)> = app.pins_pane.fields.iter().map(|((_, id), f)| (id.clone(), f.read(cx).text().to_owned())).collect();
                words.sort();
                words
            })
        };
        // Each reply lets the next press through. A duplicate would arrive
        // ahead of the next expected action or carry the previous field value.
        let next_press = || loop {
            if let Request::PinAction { action, values, .. } = asked.recv_timeout(WAIT).expect("the host gets a press") {
                break (action, values);
            }
        };
        until_nodes(&window, "the pin's fields", |nodes| ["note", "topic"].iter().all(|id| !named(nodes, "TextInput", id).is_empty()));
        type_in(&window, "ship it", "Release");
        let enter = |window: &WindowHandle<ArmadaApp>| {
            let nodes = olo_kit::lint::nodes(window);
            let field = named(&nodes, "TextInput", "note")[0];
            let at = point(px(field.x + field.width / 2.0), px(field.y + field.height / 2.0));
            ask(window, move |_, cx| cx.headless_click(at));
            until_nodes(window, "focus on the note", |n| named(n, "TextInput", "note")[0].focused);
            ask(window, |_, cx| cx.headless_key("enter")).recv_timeout(WAIT).unwrap();
        };
        enter(&window);
        ask(&window, |_, cx| cx.headless_key("enter")).recv_timeout(WAIT).unwrap();
        let nodes = until_nodes(&window, "Sending…", |nodes| nodes.iter().any(|n| n.name.as_deref() == Some("Sending…")));
        assert!(!named(&nodes, "Button", "Send Note")[0].enabled && !named(&nodes, "Button", "Ask for an Update")[0].enabled, "a button of the pin on while one is sent");
        let sending = nodes.iter().find(|n| n.name.as_deref() == Some("Sending…")).unwrap();
        assert!(sending.y > named(&nodes, "Button", "Send Note")[0].y, "“Sending…” said elsewhere than under its button");
        let sent = next_press();
        assert_eq!(sent, ("note".to_owned(), serde_json::json!({ "note": "ship it", "topic": "Release", "urgent": true })), "Return sent the wrong action or sent twice");
        // (Sent: the note emptied, the topic kept, the check box as it was; said under its
        // button till its host shows the press.)
        answer.send(None).unwrap();
        let nodes = until_nodes(&window, "the buttons on again", |nodes| named(nodes, "Button", "Send Note").first().is_some_and(|b| b.enabled));
        assert!(nodes.iter().any(|n| n.name.as_deref().is_some_and(|n| n.starts_with("Sent to b-x at "))), "a press sent said nothing till its host showed it");
        assert!(named(&nodes, "CheckBox", "Urgent")[0].checked == Some(true));
        assert_eq!(typed(&window), vec![("note".to_owned(), String::new()), ("topic".to_owned(), "Release".to_owned())]);

        // (What became of it, from the press the host keeps, as every app has it.)
        let h24 = olo_kit::when::twenty_four_hour();
        let at_said = |ms: i64| olo_kit::when::time(ms / 1000, h24);
        let press = |status: Option<olo_armada_proto::DeliveryStatus>, failed: Option<&str>, answer: Option<(&str, i64)>| olo_armada_proto::PinPress {
            id: "p1".into(),
            action: "note".into(),
            row: None,
            by: "sam".into(),
            at: 2_000_000,
            receipt: status.map(|s| olo_armada_proto::SendReceipt::new("b-x", s, "m1")),
            failed: failed.map(str::to_owned),
            answer: answer.map(|(text, at)| olo_armada_proto::PinAnswered { text: text.into(), by: "b-x".into(), at }),
            ..Default::default()
        };
        let shows = |window: &WindowHandle<ArmadaApp>, pin: PinInfo, said: String| {
            ask(window, move |app, cx| {
                app.pins_came(vec![pin], cx);
                cx.invalidate();
            });
            let nodes = until_nodes(window, &said, |nodes| nodes.iter().any(|n| n.name.as_deref() == Some(said.as_str())));
            let line = nodes.iter().find(|n| n.name.as_deref() == Some(said.as_str())).unwrap().clone();
            let group = named(&nodes, "Group", "Standup")[0].clone();
            assert!(inside(&line, &group) && line.y > named(&nodes, "Button", "Send Note")[0].y, "{said}: under the pin's buttons, in its box");
            line
        };
        shows(&window, standup(vec![press(Some(olo_armada_proto::DeliveryStatus::Delivered), None, None)], 1_000), format!("Sent to b-x at {}.", at_said(2_000_000)));
        // (Its owner not one the app lists (removed, or not listed yet): words that name
        // neither its harness nor whether it runs.)
        use olo_armada_proto::DeliveryStatus::{QueuedForStep, StoredInInbox};
        let kept = |status| standup(vec![press(Some(status), None, None)], 1_000);
        shows(&window, kept(StoredInInbox), format!("b-x has this in its inbox: it’s given to it at its prompt. · {}", at_said(2_000_000)));
        // (With the files the person attached: counted on its line.)
        let with_files = |status| standup(vec![olo_armada_proto::PinPress { files: 2, ..press(Some(status), None, None) }], 1_000);
        shows(&window, with_files(olo_armada_proto::DeliveryStatus::Delivered), format!("Sent to b-x at {}, with 2 files.", at_said(2_000_000)));
        shows(&window, with_files(StoredInInbox), format!("b-x has this in its inbox: it’s given to it at its prompt. · 2 files · {}", at_said(2_000_000)));
        shows(&window, kept(QueuedForStep), format!("b-x is busy: it gets this once it’s free. · {}", at_said(2_000_000)));
        // (Listed, a Codex stopped and then running: its own words.)
        let listed = |live: bool| {
            ask(&window, move |app, cx| {
                let state = if live { olo_armada_proto::AgentState::Working } else { olo_armada_proto::AgentState::Stopped };
                let agent = serde_json::json!({ "agent_id": "b-x", "handle": "b-x", "tree_id": "t", "cli": CliKind::Codex, "cwd": "/w", "state": state, "updated_at": 0 });
                app.agents = vec![serde_json::from_value(agent).unwrap()];
                cx.invalidate();
            })
        };
        listed(false);
        shows(&window, kept(StoredInInbox), format!("b-x isn’t running: this waits in its inbox for its next start. · {}", at_said(2_000_000)));
        listed(true);
        shows(&window, kept(QueuedForStep), format!("b-x is working: it gets this after its current turn. · {}", at_said(2_000_000)));
        let mut steer = press(Some(QueuedForStep), None, None);
        steer.receipt.as_mut().unwrap().via = Some(olo_armada_proto::DeliveryRoad::Typed);
        shows(&window, standup(vec![steer], 1_000), format!("b-x is working: it gets this after its current step. · {}", at_said(2_000_000)));
        // (Its answer as the host gave it, cleaned and bounded here: no host is trusted to.)
        let long = format!("on it,\u{7} shipping now {}", "x".repeat(400));
        shows(
            &window,
            standup(vec![press(Some(olo_armada_proto::DeliveryStatus::Delivered), None, Some((long.as_str(), 2_060_000)))], 1_000),
            format!("b-x: on it, shipping now {}… · {}", "x".repeat(279), at_said(2_060_000)),
        );
        shows(&window, standup(vec![press(Some(olo_armada_proto::DeliveryStatus::Delivered), None, None)], 2_120_000), format!("b-x updated this pin at {}.", at_said(2_120_000)));

        // (Not given its agent: its words stay, said at its buttons once and not on the
        // status line too.)
        type_in(&window, "again", "Release");
        let nodes = until_nodes(&window, "the buttons", |nodes| named(nodes, "Button", "Send Note").first().is_some_and(|b| b.enabled));
        let send = named(&nodes, "Button", "Send Note")[0].clone();
        let at = point(px(send.x + send.width / 2.0), px(send.y + send.height / 2.0));
        ask(&window, move |_, cx| {
            cx.headless_click(at);
            cx.headless_click(at);
        });
        assert_eq!(next_press(), ("note".into(), serde_json::json!({ "note":"again", "topic":"Release", "urgent":true })));
        answer.send(Some((olo_armada_proto::PIN_PRESS_NOT_SENT, "b-x is no longer in the project"))).unwrap();
        until_nodes(&window, "the buttons on again", |nodes| named(nodes, "Button", "Send Note").first().is_some_and(|b| b.enabled));
        assert_eq!(typed(&window)[0], ("note".to_owned(), "again".to_owned()), "a failed press emptied its field");
        assert_eq!(ask(&window, |app, _| app.toast.clone()), None, "said on the status line as well as on the pin");
        let failed = shows(
            &window,
            standup(vec![olo_armada_proto::PinPress { id: "p2".into(), ..press(None, Some("b-x is no longer\u{7} in the project"), None) }], 1_000),
            format!("Not sent to b-x at {}: b-x is no longer in the project", at_said(2_000_000)),
        );
        assert_eq!(failed.role, "Error");

        // The field stays while its author replaces the row and marks a different action.
        let mut revised = standup(Vec::new(), 3_000_000);
        revised.view["children"][4]["children"] = serde_json::json!([
            { "type": "button", "label": "Approve", "action": "approve" },
            { "type": "button", "label": "Send Changes", "action": "changes", "default": true }
        ]);
        ask(&window, move |app, cx| {
            app.pins_came(vec![revised], cx);
            cx.invalidate();
        });
        until_nodes(&window, "the revised row", |n| !named(n, "Button", "Send Changes").is_empty());
        enter(&window);
        assert_eq!(next_press(), ("changes".into(), serde_json::json!({ "note":"again", "topic":"Release", "urgent":true })));
        answer.send(None).unwrap();
        window.close();
    }

    /// What became of a press is said at the control pressed, from the press its host keeps,
    /// as every app shows it (request 109). A decision's choice, in turn: sent and waiting
    /// for its agent (the receipt's words), taken ("has had this since"), worked on (its
    /// agent's words and a bar of how far), reminded and unanswered, answered, and acted on
    /// (its answer set, or set back); or not sent, in the error's ink, its buttons on again.
    /// While it stands its `pressed` words are in place of its buttons; the line at the
    /// pin's foot doesn't say it again. A plan's Approve, a job's Stop, a checklist's tick,
    /// a decision table's row and a plain button each say theirs at the control; another
    /// person's press names them; a second app shows the same. A tick's or a row's press its
    /// host kept as acted on ends for good: the item reset after (the checklist for the next
    /// release, the question asked again), the tick is as its data says with no line under
    /// it and the row's buttons are back, in a second app too. (Faults: Ben's "press a
    /// button and no idea if anything happened"; a press said only at the foot, out of
    /// view; a state one app keeps and another doesn't show; "you" of someone else's
    /// press; a reset item held on the person's old press again.)
    #[test]
    fn a_press_is_said_at_its_control_in_each_state_its_host_keeps() {
        use olo_armada_proto::{DeliveryStatus, PinAnswered, PinPress, PinWorking, SendReceipt};
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-press-at");
        let sock = dir.join("d.sock");
        let _host = pins_host(&sock, Vec::new(), 0);
        let conn = conn_to(&sock);
        // (A host of today's, which keeps what became of a press.)
        let current = || olo_armada_proto::DaemonStatus { pins: olo_armada_proto::PINS_FEEDBACK, ..crate::projects::test_host::status(true) };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 900.0), move |cx| {
            let mut app = on_pins(Vec::new(), Some(conn), cx);
            app.status = Some(current());
            app
        });
        let me = ask(&window, |app, _| app.config.user.handle.clone());
        let h24 = olo_kit::when::twenty_four_hour();
        let time = |ms: i64| olo_kit::when::time(ms / 1000, h24);
        const SET: i64 = 1_000;
        const PRESSED: i64 = 2_000_000;
        let kind_pin = |kind: &str, title: &str, data: Value, presses: Vec<PinPress>, stamp: i64| {
            let of = olo_armada_proto::pin_kinds::kind(kind).unwrap();
            let mut made = pin(kind, title, false, of.expand(&data).unwrap(), data, stamp);
            made.kind = Some(kind.into());
            made.presses = presses;
            made
        };
        let press = |action: &str, by: &str| PinPress { id: "p1".into(), action: action.into(), by: by.into(), at: PRESSED, receipt: Some(SendReceipt::new("b-x", DeliveryStatus::Delivered, "m1")), ..Default::default() };
        // (The pins shown, and the window's nodes once `said` is among them, said once.)
        let shown = |pins: Vec<PinInfo>, said: &str| {
            ask(&window, move |app, cx| {
                app.pins_came(pins, cx);
                cx.invalidate();
            });
            let nodes = until_nodes(&window, said, |nodes| nodes.iter().any(|n| n.name.as_deref() == Some(said)));
            assert_eq!(nodes.iter().filter(|n| n.name.as_deref() == Some(said)).count(), 1, "“{said}” said twice (at its control and at the pin's foot?)");
            nodes
        };
        let node = |nodes: &[UiNode], said: &str| nodes.iter().find(|n| n.name.as_deref() == Some(said)).cloned().unwrap();
        let buttons = |nodes: &[UiNode], label: &str| named(nodes, "Button", label).into_iter().cloned().collect::<Vec<_>>();

        // A decision's choice, in each state. (Its data, the example's: one question.)
        let decision = olo_armada_proto::pin_kinds::kind("decision").unwrap().example();
        let choose = "choose:suite-machine:0";
        let card = |p: PinPress| kind_pin("decision", "Suite", decision.clone(), vec![p], SET);
        let in_place = |nodes: &[UiNode], said: &str| {
            let (chose, line, group) = (node(nodes, "You chose Approve"), node(nodes, said), named(nodes, "Group", "Suite")[0].clone());
            assert!(buttons(nodes, "Approve").is_empty() && buttons(nodes, "Decline").is_empty(), "{said}: its buttons shown beside “You chose Approve”");
            assert!(inside(&line, &group) && line.y > chose.y, "{said}: not under “You chose Approve” in its pin");
        };
        let waiting = PinPress { receipt: Some(SendReceipt::new("b-x", DeliveryStatus::QueuedForStep, "m1")), ..press(choose, &me) };
        let said = format!("b-x is busy: it gets this once it’s free. · {}", time(PRESSED));
        in_place(&shown(vec![card(waiting)], &said), &said);
        let taken = PinPress { taken: Some(PRESSED + 60_000), ..press(choose, &me) };
        let said = format!("b-x has had this since {}.", time(PRESSED + 60_000));
        in_place(&shown(vec![card(taken.clone())], &said), &said);
        let working = PinPress { working: Some(PinWorking { text: "Moving the suite".into(), done: Some(2), of: Some(5), by: "b-x".into(), at: PRESSED + 120_000 }), ..taken.clone() };
        let nodes = shown(vec![card(working)], "b-x: Moving the suite");
        in_place(&nodes, "b-x: Moving the suite");
        assert!(nodes.iter().any(|n| n.role == "ProgressBar" && n.value.as_deref() == Some("2 of 5")), "how far, with no bar");
        let reminded = PinPress { reminded: Some(PRESSED + 90_000), ..taken.clone() };
        let said = format!("b-x has had this since {} and hasn’t answered.", time(PRESSED + 60_000));
        in_place(&shown(vec![card(reminded)], &said), &said);
        let answered = PinPress { answer: Some(PinAnswered { text: "Going with a machine of its own".into(), by: "b-x".into(), at: PRESSED + 180_000 }), ..taken.clone() };
        let said = format!("b-x: Going with a machine of its own · {}", time(PRESSED + 180_000));
        in_place(&shown(vec![card(answered.clone())], &said), &said);
        // (Acted on: its answer set, said in its place; the agent's words the pin's record.)
        let mut decided = decision.clone();
        decided["questions"][0]["answer"] = "Approve".into();
        let nodes = shown(vec![kind_pin("decision", "Suite", decided, vec![answered], PRESSED + 240_000)], &said);
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("Decided: Approve")) && buttons(&nodes, "Approve").is_empty(), "the answer set isn't said in the buttons' place");
        // (Set back, with no answer: its buttons again, on, the pin's record under them.)
        let said = format!("b-x updated this pin at {}.", time(PRESSED + 240_000));
        let nodes = shown(vec![kind_pin("decision", "Suite", decision.clone(), vec![taken.clone()], PRESSED + 240_000)], &said);
        assert!(buttons(&nodes, "Approve").first().is_some_and(|b| b.enabled) && node(&nodes, &said).y > buttons(&nodes, "Approve")[0].y, "set back: its buttons not on again, or the record not under them");
        // (Not sent: why, in the error's ink, under its buttons, on again.)
        let failed = PinPress { receipt: None, failed: Some("b-x is stopped".into()), ..press(choose, &me) };
        let said = format!("Not sent to b-x at {}: b-x is stopped", time(PRESSED));
        let nodes = shown(vec![card(failed)], &said);
        assert!(node(&nodes, &said).role == "Error" && buttons(&nodes, "Approve").first().is_some_and(|b| b.enabled) && buttons(&nodes, "Decline").first().is_some_and(|b| b.enabled), "a press not sent held its buttons, or was said in another ink");
        // (Another person's press names them.)
        let theirs = PinPress { taken: Some(PRESSED + 60_000), ..press(choose, "kim") };
        let nodes = shown(vec![card(theirs)], "kim pressed Approve");
        assert!(!nodes.iter().any(|n| n.name.as_deref() == Some("You chose Approve")), "“you” of kim's press");

        // A plan's Approve, a job's Stop: their words in place of their buttons.
        let plan = olo_armada_proto::pin_kinds::kind("plan").unwrap().example();
        let said = format!("b-x has had this since {}.", time(PRESSED + 60_000));
        let nodes = shown(vec![kind_pin("plan", "Plan", plan, vec![PinPress { taken: Some(PRESSED + 60_000), ..press("approve", &me) }], SET)], &said);
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("Approved by you")) && buttons(&nodes, "Approve").is_empty() && buttons(&nodes, "Ask for Changes").is_empty(), "a plan approved shows its buttons");
        let job = olo_armada_proto::pin_kinds::kind("job").unwrap().example();
        let nodes = shown(vec![kind_pin("job", "Deploy", job, vec![PinPress { taken: Some(PRESSED + 60_000), ..press("stop:7f3a2c", &me) }], SET)], &said);
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("Stop asked")) && buttons(&nodes, "Stop").is_empty(), "a job's Stop asked shows Stop");

        // A checklist's tick: the person's tick, off, from its host's press; said under it.
        let checklist = olo_armada_proto::pin_kinds::kind("checklist").unwrap().example();
        let tick = PinPress { ticked: Some(true), taken: Some(PRESSED + 60_000), ..press("tick:staging", &me) };
        let nodes = shown(vec![kind_pin("checklist", "Release", checklist.clone(), vec![tick.clone()], SET)], &said);
        let ticked = named(&nodes, "CheckBox", "Try a checkout on staging with a test card")[0].clone();
        assert!(ticked.checked == Some(true) && !ticked.enabled && node(&nodes, &said).y > ticked.y, "a tick pressed isn't the person's, held, with its press under it");
        // (Another tick of the list set meanwhile: this one still held.)
        let mut other = checklist.clone();
        other["items"][2]["done"] = true.into();
        let nodes = shown(vec![kind_pin("checklist", "Release", other, vec![tick.clone()], PRESSED + 240_000)], &said);
        assert!(named(&nodes, "CheckBox", "Try a checkout on staging with a test card")[0].checked == Some(true), "another item set let this tick go");
        // (Its item set to it, by a set alone: let go, the pin's record under it. Then reset
        // for the next release: as its data says, on, and nothing under it, between it and
        // the next tick; the pin's record at its foot, under the last.)
        let staging = |nodes: &[UiNode]| named(nodes, "CheckBox", "Try a checkout on staging with a test card").first().map(|n| (*n).clone());
        let acted_tick = PinPress { acted: Some(PRESSED + 120_000), ..tick };
        let mut checked = checklist.clone();
        checked["items"][1]["done"] = true.into();
        assert_eq!(checked["items"][1]["id"], "staging", "the example's items moved");
        let set_said = format!("b-x updated this pin at {}.", time(PRESSED + 120_000));
        let nodes = shown(vec![kind_pin("checklist", "Release", checked, vec![acted_tick.clone()], PRESSED + 120_000)], &set_said);
        assert!(staging(&nodes).is_some_and(|t| t.checked == Some(true) && t.enabled), "a tick acted on by a set is still held");
        let reset = kind_pin("checklist", "Release", checklist.clone(), vec![acted_tick], PRESSED + 240_000);
        let record = format!("b-x updated this pin at {}.", time(PRESSED + 240_000));
        let lines = [format!("b-x has had this since {}.", time(PRESSED + 60_000)), record.clone(), set_said];
        let let_go = move |nodes: &[UiNode]| {
            let (Some(tick), Some(next), Some(foot)) = (staging(nodes), named(nodes, "CheckBox", "Know the rollback command").first().map(|n| (*n).clone()), nodes.iter().find(|n| n.name.as_deref() == Some(record.as_str()))) else { return false };
            let under = nodes.iter().any(|n| n.y > tick.y && n.y < next.y && n.name.as_ref().is_some_and(|name| lines.contains(name)));
            tick.checked == Some(false) && tick.enabled && !under && foot.y > next.y
        };
        ask(&window, {
            let reset = reset.clone();
            move |app, cx| {
                app.pins_came(vec![reset], cx);
                cx.invalidate();
            }
        });
        until_nodes(&window, "the reset tick as its data says, nothing under it", let_go);

        // A decision table's row: its words in place of its buttons, in its row alone.
        let mut two = decision.clone();
        two["questions"] = serde_json::json!([decision["questions"][0].clone(), { "id": "old-pins", "question": "Keep the old pins' table?", "choices": ["Keep", "Drop"] }]);
        let row = PinPress { row: Some("suite-machine".into()), grid: Some(0), taken: Some(PRESSED + 60_000), ..press(choose, &me) };
        let nodes = shown(vec![kind_pin("decision", "Decisions", two.clone(), vec![row.clone()], SET)], &said);
        // (A row whose first cell is blocks is named by its key.)
        let first = nodes.iter().find(|n| n.role == "Row" && n.name.as_deref() == Some("suite-machine")).unwrap().clone();
        assert!(inside(&node(&nodes, "You chose Approve"), &first) && inside(&node(&nodes, &said), &first), "said outside its row");
        assert!(buttons(&nodes, "Keep").first().is_some_and(|b| b.enabled), "another row held");
        // (Acted on, its row decided, then asked again: its buttons back, on.)
        let asked_again = kind_pin("decision", "Decisions", two, vec![PinPress { acted: Some(PRESSED + 120_000), ..row }], PRESSED + 240_000);
        let chooses = |nodes: &[UiNode]| {
            let first = nodes.iter().find(|n| n.role == "Row" && n.name.as_deref() == Some("suite-machine"));
            first.is_some_and(|first| nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Approve") && n.enabled && inside(n, first))) && !nodes.iter().any(|n| n.name.as_deref() == Some("You chose Approve"))
        };
        ask(&window, {
            let asked_again = asked_again.clone();
            move |app, cx| {
                app.pins_came(vec![asked_again], cx);
                cx.invalidate();
            }
        });
        until_nodes(&window, "the row asked again, its buttons on", chooses);

        // A plain button: on, its press said under it.
        let view = serde_json::json!({ "type": "row", "align": "end", "children": [{ "type": "button", "label": "Refresh", "action": "refresh" }] });
        let refreshed = PinPress { answer: Some(PinAnswered { text: "Refreshing now".into(), by: "b-x".into(), at: PRESSED + 30_000 }), ..press("refresh", &me) };
        let standup = PinInfo { presses: vec![refreshed], ..pin("standup", "Standup", false, view, serde_json::json!({}), SET) };
        let said = format!("b-x: Refreshing now · {}", time(PRESSED + 30_000));
        let nodes = shown(vec![standup.clone()], &said);
        assert!(buttons(&nodes, "Refresh")[0].enabled && node(&nodes, &said).y > buttons(&nodes, "Refresh")[0].y, "a plain button held after its answer, or its answer not under it");

        // Another app shows the same, from its host's press alone: the line, the reset tick,
        // the row asked again. (With no connection its controls are off: what it holds is
        // read.)
        let other = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 900.0), move |cx| {
            let mut app = on_pins(vec![standup, reset, asked_again], None, cx);
            app.status = Some(current());
            app
        });
        until_nodes(&other, "the other app's line", |nodes| nodes.iter().any(|n| n.name.as_deref() == Some(said.as_str())));
        let nodes = until_nodes(&other, "the other app's tick and row", |nodes| !named(nodes, "CheckBox", "Try a checkout on staging with a test card").is_empty() && !named(nodes, "Button", "Keep").is_empty());
        let tick = named(&nodes, "CheckBox", "Try a checkout on staging with a test card")[0].clone();
        assert!(tick.checked == Some(false) && !named(&nodes, "Button", "Approve").is_empty() && !nodes.iter().any(|n| n.name.as_deref() == Some("You chose Approve")), "another app held the reset tick, or the row asked again, on the old press");
        other.close();
        window.close();
    }

    /// A pin asked to be shown (`pin_reveal`, as a note about it pressed or its item in
    /// Activity asks) is brought into view on the Pins tab, however far down it is and
    /// though the tab is laid out already. (Fault: the tab shown at its top, the pin the
    /// note was about out of sight.)
    #[test]
    fn a_pin_revealed_is_brought_into_view() {
        let _lint = olo_kit::lint::Lint::new();
        let pins: Vec<PinInfo> =
            (0..12).map(|i| pin(&format!("p{i}"), &format!("Pin {i}"), false, serde_json::json!({ "type": "text", "text": "One line of words." }), serde_json::json!({}), 1)).collect();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 560.0, 480.0), move |cx| {
            let mut app = on_pins(pins, None, cx);
            app.tab = MainTab::Agent;
            app
        });
        let shown = |nodes: &[UiNode], title: &str| named(nodes, "Group", title).first().is_some_and(|g| g.y >= 0.0 && g.y + g.height <= 480.0);
        // (Shown at its top, the last pin out of sight; asked for, brought into view, though
        // the tab is laid out already.)
        ask(&window, |app, cx| app.message(Msg::SelectTab(MainTab::Pins.index()), cx));
        let nodes = until_nodes(&window, "the tab at its top", |nodes| shown(nodes, "Pin 0"));
        assert!(!shown(&nodes, "Pin 11"), "every pin in view: the test shows nothing");
        ask(&window, |app, cx| app.pin_reveal("p11".into(), cx));
        until_nodes(&window, "Pin 11 in view", |nodes| shown(nodes, "Pin 11"));
        window.close();
    }

    /// A pin's pictures are fetched once each, by their hash, and drawn; one that is no PNG
    /// or JPEG, or whose bytes aren't those its pin names, is a box saying so, and isn't
    /// fetched again as the pins change. Resized, a picture drawn never goes back to its box,
    /// and is made once at its new size when the resize rests, not at each step. (Its rest
    /// held long and ended by the test itself: nothing slept on.)
    #[test]
    fn a_pins_pictures_are_fetched_once_and_those_that_cant_be_shown_say_why() {
        let _lint = olo_kit::lint::Lint::new();
        let mut png = Vec::new();
        image::RgbaImage::from_fn(1600, 1000, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 160, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let gif = b"GIF89a\x10\x00\x10\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x10\x00\x10\x00\x00\x02\x02D\x01\x00;".to_vec();
        let sha = |bytes: &[u8]| -> String { sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect() };
        let dir = host_dir("pin-pictures");
        let sock = dir.join("d.sock");
        let (_, fetched) = pins_host(&sock, vec![("i-good".into(), png.clone()), ("i-gif".into(), gif.clone()), ("i-bent".into(), png.clone())], 0);
        let conn = conn_to(&sock);
        let picture =
            |key: &str, sha256: String, w: u32, h: u32| olo_armada_proto::PinPicture { key: key.into(), item_id: format!("i-{key}"), name: format!("{key}.png"), size: 1, sha256, width: w, height: h };
        let mut shots = pin(
            "shots",
            "Shots",
            false,
            serde_json::json!({ "type": "column", "children": [{ "type": "picture", "picture": "good" }, { "type": "picture", "picture": "gif" }, { "type": "picture", "picture": "bent" }] }),
            Value::Null,
            1,
        );
        shots.pictures = vec![picture("good", sha(&png), 1600, 1000), picture("gif", sha(&gif), 16, 16), picture("bent", "0".repeat(64), 64, 48)];
        let again = shots.clone();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 900.0), move |cx| on_pins(vec![shots], Some(conn), cx));
        let shown = |nodes: &[UiNode]| nodes.iter().any(|n| n.role == "Image" && n.name.as_deref() == Some("good.png") && n.clickable);
        let not_png = "This picture can’t be shown: it can’t be read as a PNG or a JPEG.";
        let bent = "This picture can’t be shown: its bytes aren’t the ones its pin names.";
        let said = |nodes: &[UiNode], words: &str| nodes.iter().any(|n| n.name.as_deref() == Some(words));
        until_nodes(&window, "the pictures drawn or said", |nodes| shown(nodes) && said(nodes, not_png) && said(nodes, bent));
        // (The pins told again, as a pin's data set every few minutes tells them.)
        ask(&window, move |app, cx| {
            app.pins_came(vec![again], cx);
            cx.invalidate();
        });
        let nodes = until_nodes(&window, "drawn again", |nodes| shown(nodes));
        assert!(said(&nodes, not_png) && said(&nodes, bent), "a picture that can't be shown went back to its box");
        let mut asked: Vec<String> = fetched.try_iter().collect();
        asked.sort();
        assert_eq!(asked, ["i-bent", "i-gif", "i-good"], "each fetched once");
        // (The window's edge dragged in steps: the picture stands at each, and is made once
        // at the size it rests at.)
        let made = ask(&window, move |app, _| {
            app.pins_pane.pictures.rest = Duration::from_secs(3600);
            app.pins_pane.pictures.made_count
        });
        let good = |nodes: &[UiNode]| nodes.iter().find(|n| n.role == "Image" && n.name.as_deref() == Some("good.png")).cloned();
        let mut was = good(&nodes).expect("the picture drawn").width;
        for width in [1180.0, 1160.0, 1140.0, 1120.0, 1100.0] {
            ask(&window, move |_, cx| cx.resize_window(olo_kit::size(px(width), px(900.0))));
            let nodes = until_nodes(&window, "the picture drawn at the new width", |nodes| good(nodes).is_some_and(|n| n.width != was));
            let picture = good(&nodes).unwrap();
            assert!(picture.clickable, "the picture went back to its box at {width}");
            was = picture.width;
        }
        assert_eq!(ask(&window, |app, _| app.pins_pane.pictures.made_count), made, "made while the drag went on");
        // (Each step's size rests by itself: only the one still drawn is made.)
        let resting = ask(&window, |app, _| app.pins_pane.pictures.resting());
        assert_eq!(resting.len(), 5, "a step's size not resting: {resting:?}");
        ask(&window, move |app, cx| {
            for (sha256, device) in resting {
                app.message(Msg::Pins(PinsMsg::Rested(sha256, device)), cx);
            }
        });
        assert_eq!(ask(&window, |app, _| app.pins_pane.pictures.made_count), made + 1, "not made once for one drag");
        let at = good(&until_nodes(&window, "drawn", |nodes| good(nodes).is_some())).unwrap().width;
        let until = std::time::Instant::now() + WAIT;
        let good_sha = sha(&png);
        while ask(&window, {
            let good_sha = good_sha.clone();
            move |app, _| app.pins_pane.pictures.made_sizes(&good_sha).iter().map(|s| s.0).collect::<Vec<_>>()
        }) != [(at * olo_kit::scale_factor()).round() as u32]
        {
            assert!(std::time::Instant::now() < until, "not shown at the size the drag rested at alone");
            std::thread::sleep(Duration::from_millis(20));
        }
        window.close();
    }

    /// One picture in two places at two sizes (a wide pin's grid, a pin in the columns) is
    /// fetched once and made once at each size, each place shown at its own; the next
    /// drawing makes neither again.
    #[test]
    fn one_picture_in_two_places_is_made_once_at_each_size() {
        let _lint = olo_kit::lint::Lint::new();
        let mut png = Vec::new();
        image::RgbaImage::from_fn(800, 500, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let sha: String = sha2::Sha256::digest(&png).iter().map(|b| format!("{b:02x}")).collect();
        let dir = host_dir("pin-picture-sizes");
        let sock = dir.join("d.sock");
        let (_, fetched) = pins_host(&sock, vec![("i-shot".into(), png)], 0);
        let conn = conn_to(&sock);
        let shot = olo_armada_proto::PinPicture { key: "shot".into(), item_id: "i-shot".into(), name: "shot.png".into(), size: 1, sha256: sha.clone(), width: 800, height: 500 };
        let grid = serde_json::json!({ "type": "grid", "columns": [{ "title": "Who", "width": 120 }, { "title": "Shot" }], "rows": [["builder", { "type": "picture", "picture": "shot", "caption": "in the grid" }]] });
        let mut wide = pin("standup", "Standup", true, grid, Value::Null, 1);
        wide.pictures = vec![shot.clone()];
        let mut column = pin("lead", "Lead", false, serde_json::json!({ "type": "picture", "picture": "shot", "caption": "in a column" }), Value::Null, 1);
        column.pictures = vec![shot];
        // (Tall enough that both show whole: a node partly scrolled away has the bounds of
        // what shows, not of what is drawn.)
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 1400.0), move |cx| on_pins(vec![wide, column], Some(conn), cx));
        let image = |nodes: &[UiNode], name: &str| nodes.iter().find(|n| n.role == "Image" && n.name.as_deref() == Some(name) && n.clickable).cloned();
        let nodes = until_nodes(&window, "shown in both places", |nodes| image(nodes, "in the grid").is_some() && image(nodes, "in a column").is_some());
        for name in ["in the grid", "in a column"] {
            let n = image(&nodes, name).unwrap();
            assert!((n.height - n.width * 500.0 / 800.0).abs() <= 1.0, "{name}: not shown whole, its shape ({} × {})", n.width, n.height);
        }
        let scale = olo_kit::scale_factor();
        let mut want: Vec<(u32, u32)> =
            ["in the grid", "in a column"].iter().map(|name| image(&nodes, name).map(|n| ((n.width * scale).round() as u32, (n.height * scale).round() as u32)).unwrap()).collect();
        want.sort_unstable();
        assert_ne!(want[0], want[1], "the two places draw one size");
        // (Each made at the device pixels its place draws, the two at once.)
        let made_sizes = |sha: String| move |app: &mut ArmadaApp, _: &mut Cx<ArmadaApp>| app.pins_pane.pictures.made_sizes(&sha);
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, made_sizes(sha.clone())) != want {
            assert!(std::time::Instant::now() < until, "not made at each place's size: {:?}, not {want:?}", ask(&window, made_sizes(sha.clone())));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ask(&window, |app, _| app.pins_pane.pictures.made_count), 2, "made other than once at each size");
        // (Drawn again: nothing made, nothing resting, the two kept.)
        let drawn = ask(&window, |app, cx| {
            cx.invalidate();
            app.pins_pane.pictures.drawings()
        });
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| app.pins_pane.pictures.drawings()) == drawn {
            assert!(std::time::Instant::now() < until, "never drawn again");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ask(&window, |app, _| (app.pins_pane.pictures.made_count, app.pins_pane.pictures.resting().len())), (2, 0), "made or resting again at the next drawing");
        assert_eq!(ask(&window, made_sizes(sha.clone())), want, "a size let go at the next drawing");
        assert_eq!(fetched.try_iter().collect::<Vec<_>>(), ["i-shot"], "fetched other than once");
        window.close();
    }

    /// A tick is a press of its own: ticked, its action goes with its own value alone (none
    /// of the pin's fields or check boxes, though one is typed in, whose words stay). Refused,
    /// it is as its data says again, and can be ticked again; sent, it shows the person's
    /// tick, off, until the pin is set again, and then is as its data says: set as ticked, or
    /// set back (its agent's no). (Here from a host that keeps no presses, by this app's own
    /// record; one that keeps them holds it until its item is set:
    /// `a_press_is_said_at_its_control_in_each_state_its_host_keeps`.) Drawn meanwhile for the pin's agent (the view `pin_draw`
    /// draws its picture with, as it makes it), it is as its data says. (Faults: a tick
    /// sending the pin's fields, or emptying them; a tick held off for good after a press
    /// that never went; the agent shown a tick its pin doesn't have.)
    #[test]
    fn a_tick_is_a_press_of_its_own_value_held_until_its_pin_is_set_again() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-tick");
        let sock = dir.join("d.sock");
        let (asked, _) = pins_host(&sock, Vec::new(), 1);
        let conn = conn_to(&sock);
        let release = |done: bool, stamp: i64| {
            let view = serde_json::json!({ "type": "column", "children": [
                { "type": "field", "id": "note", "label": "Note for b-x" },
                { "type": "checkbox", "id": "urgent", "label": "Urgent", "value": true },
                { "type": "tick", "id": "staging", "label": "Try a checkout on staging", "value": "{{done}}", "action": "tick:staging", "detail": "Card 4242 4242 4242 4242, any date ahead" },
                { "type": "row", "align": "end", "children": [{ "type": "button", "label": "Send Note", "action": "note" }] }
            ] });
            pin("release", "Release", false, view, serde_json::json!({ "done": done }), stamp)
        };
        let first = release(false, 1_000);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| on_pins(vec![first], Some(conn), cx));
        const TICK: &str = "Try a checkout on staging";
        let tick = |window: &WindowHandle<ArmadaApp>, what: &str, is: fn(&UiNode) -> bool| until_nodes(window, what, |nodes| named(nodes, "CheckBox", TICK).first().is_some_and(|t| is(t)));
        let press = |window: &WindowHandle<ArmadaApp>, nodes: &[UiNode]| {
            let t = named(nodes, "CheckBox", TICK)[0];
            let at = point(px(t.x + 8.0), px(t.y + t.height / 2.0));
            ask(window, move |_, cx| cx.headless_click(at));
        };
        // (The next press the host is sent.)
        let next = || loop {
            match asked.recv_timeout(WAIT).expect("a press sent") {
                Request::PinAction { action, values, .. } => break (action, values),
                _ => continue,
            }
        };
        let nodes = tick(&window, "the tick, on", |t| t.enabled && t.checked == Some(false));
        ask(&window, |app, cx| {
            for field in app.pins_pane.fields.values() {
                field.update(cx, |f, cx| f.set_text("ship it", cx));
            }
        });
        // (Refused: as its data says again, on.)
        press(&window, &nodes);
        assert_eq!(next(), ("tick:staging".to_owned(), serde_json::json!({ "staging": true })), "a tick's press, its own value alone");
        let nodes = tick(&window, "the refused tick let go", |t| t.enabled && t.checked == Some(false));
        // (Sent: the person's tick, off, the pin's buttons on again and its field's words kept.)
        press(&window, &nodes);
        assert_eq!(next().1, serde_json::json!({ "staging": true }));
        let nodes = until_nodes(&window, "the tick held", |nodes| {
            named(nodes, "CheckBox", TICK).first().is_some_and(|t| !t.enabled && t.checked == Some(true)) && named(nodes, "Button", "Send Note").first().is_some_and(|b| b.enabled)
        });
        assert_eq!(named(&nodes, "CheckBox", "Urgent")[0].checked, Some(true));
        let typed = ask(&window, |app, cx| app.pins_pane.fields.values().map(|f| f.read(cx).text().to_owned()).collect::<Vec<_>>());
        assert_eq!(typed, ["ship it"], "a tick emptied the pin's field");
        // (Drawn for its agent while held, as `pin_draw` makes its view: as its data says, and
        // ticked where its data is.)
        for done in [false, true] {
            let shown = release(done, 1_000);
            let drawn = olo_kit::open_window(WindowOptions::new("Pin for its agent", 400.0, 600.0), move |_| {
                crate::pin_draw::PinDrawing::fresh(shown.clone(), crate::pin_draw::NARROWEST_COLUMN, Vec::new(), None, Default::default())
            });
            let until = std::time::Instant::now() + WAIT;
            let checked = loop {
                if let Some(t) = olo_kit::lint::nodes(&drawn).iter().find(|n| n.role == "CheckBox" && n.name.as_deref() == Some(TICK)) {
                    break t.checked;
                }
                assert!(std::time::Instant::now() < until, "the agent's picture never drew its tick");
                std::thread::sleep(Duration::from_millis(20));
            };
            assert_eq!(checked, Some(done), "the agent's picture of data done {done} while the person's tick is held");
            drawn.close();
        }
        // (Set as ticked: as its data says, on; unticked, and set back: ticked again, on.)
        let set = release(true, 2_000);
        ask(&window, move |app, cx| {
            app.pins_came(vec![set], cx);
            cx.invalidate();
        });
        let nodes = tick(&window, "the tick set, on", |t| t.enabled && t.checked == Some(true));
        press(&window, &nodes);
        assert_eq!(next().1, serde_json::json!({ "staging": false }));
        tick(&window, "the untick held", |t| !t.enabled && t.checked == Some(false));
        let set = release(true, 3_000);
        ask(&window, move |app, cx| {
            app.pins_came(vec![set], cx);
            cx.invalidate();
        });
        tick(&window, "the tick set back, on", |t| t.enabled && t.checked == Some(true));
        window.close();
    }

    /// A plan asks with a field and two buttons, none the default: Return in its field
    /// presses nothing, and Ask for Changes with the field empty sends its empty words, as
    /// the skill tells the agent it gets them. (Faults: Return approving a plan the person
    /// was still writing changes to; an empty ask for changes sent as something else.)
    #[test]
    fn a_plans_field_presses_nothing_on_return_and_its_empty_words_are_sent() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-plan-return");
        let sock = dir.join("d.sock");
        let (asked, _) = pins_host(&sock, Vec::new(), 0);
        let conn = conn_to(&sock);
        let plan = olo_armada_proto::pin_kinds::kind("plan").unwrap();
        let data = plan.example();
        let mut made = pin("plan", "Plan", false, plan.expand(&data).unwrap(), data, 1);
        made.kind = Some("plan".into());
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 900.0), move |cx| on_pins(vec![made], Some(conn), cx));
        let nodes = until_nodes(&window, "the plan's field and buttons", |nodes| !named(nodes, "TextInput", "changes").is_empty() && !named(nodes, "Button", "Approve").is_empty());
        let field = named(&nodes, "TextInput", "changes")[0];
        let at = point(px(field.x + field.width / 2.0), px(field.y + field.height / 2.0));
        ask(&window, move |_, cx| cx.headless_click(at));
        until_nodes(&window, "the field focused", |nodes| named(nodes, "TextInput", "changes").first().is_some_and(|f| f.focused));
        ask(&window, |_, cx| cx.headless_key("enter")).recv_timeout(WAIT).expect("the display thread takes the key");
        // (Nothing on its way once the key is taken: a press is marked as it is handled.)
        assert!(ask(&window, |app, _| app.pins_pane.locals.is_empty()), "Return pressed a plan's button");
        let nodes = until_nodes(&window, "Return should explain how to send", |n| n.iter().any(|v| v.name.as_deref() == Some("Press a button to send") && !v.offscreen));
        let changes = named(&nodes, "Button", "Ask for Changes")[0];
        let at = point(px(changes.x + changes.width / 2.0), px(changes.y + changes.height / 2.0));
        ask(&window, move |_, cx| cx.headless_click(at));
        // (The first press the host is sent is the click's: Return sent none before it.)
        let first = loop {
            match asked.recv_timeout(WAIT).expect("the press sent") {
                Request::PinAction { action, values, .. } => break (action, values),
                _ => continue,
            }
        };
        assert_eq!(first, ("changes".to_owned(), serde_json::json!({ "changes": "" })));
        window.close();
    }

    /// The keyboard reaches each row's buttons as their own: Tab to the second row's Approve
    /// and Space answers that row alone; and Return, with no default in a grid's rows,
    /// answers none.
    #[test]
    fn the_keyboard_presses_one_rows_button_and_return_answers_no_row() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-keys");
        let sock = dir.join("d.sock");
        let (asked, _) = pins_host(&sock, Vec::new(), 0);
        let conn = conn_to(&sock);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| on_pins(vec![decisions(1)], Some(conn), cx));
        until_nodes(&window, "the decisions drawn", |nodes| nodes.iter().any(|n| n.role == "Row"));
        let actions = |within: Duration| -> Vec<Value> {
            let until = std::time::Instant::now() + within;
            let mut said = Vec::new();
            while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                match asked.recv_timeout(left) {
                    Ok(Request::PinAction { values, .. }) => said.push(values),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            said
        };
        ask(&window, |_, cx| cx.headless_key("enter")).recv_timeout(WAIT).expect("the display thread takes the key");
        assert!(actions(Duration::from_millis(500)).is_empty(), "Return answered a row");
        // (Tab, until the second row's Approve has the keyboard.)
        let second_approve = |nodes: &[UiNode]| {
            let row = nodes.iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|n| n.starts_with("Keep the old")))?;
            named(nodes, "Button", "Approve").into_iter().find(|b| inside(b, row)).cloned()
        };
        let mut tabs = 0;
        while !second_approve(&olo_kit::lint::nodes(&window)).is_some_and(|b| b.focused) {
            assert!(tabs < 80, "Tab never reached the second row's Approve");
            ask(&window, |_, cx| cx.headless_key("tab")).recv_timeout(WAIT).expect("the display thread takes the key");
            ask(&window, |_, _| ());
            tabs += 1;
        }
        ask(&window, |_, cx| cx.headless_key("space")).recv_timeout(WAIT).expect("the display thread takes the key");
        assert_eq!(actions(Duration::from_secs(1)), [serde_json::json!({ "row": "h2" })], "one press, of the second row");
        window.close();
    }

    /// A command that holds what hides or turns how it reads (a carriage return, a mark
    /// that turns text's direction) shows each and says so, and isn't offered to copy; nor
    /// is one longer than is shown.
    #[test]
    fn a_command_that_doesnt_read_as_it_runs_isnt_offered_to_copy() {
        let _lint = olo_kit::lint::Lint::new();
        let hiding = serde_json::json!({ "type": "command", "label": "Clean up", "command": "rm -rf ./build\r rm -rf ~ \u{202e}\u{2028}\u{e0041}" });
        let long: String = (0..COMMAND_LINES + 3).map(|i| format!("echo {i}\n")).collect();
        let turned = serde_json::json!({ "type": "command", "label": "Greet", "command": "echo שלום עולם > /etc/motd" });
        let pins = vec![
            pin("hiding", "Hiding", false, hiding, Value::Null, 1),
            pin("long", "Long", false, serde_json::json!({ "type": "command", "command": long }), Value::Null, 1),
            pin("turned", "Turned", false, turned, Value::Null, 1),
        ];
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 900.0), move |cx| on_pins(pins, None, cx));
        let nodes = until_nodes(&window, "the commands drawn", |nodes| named(nodes, "Button", "Copy").len() == 3);
        assert!(named(&nodes, "Button", "Copy").iter().all(|b| !b.enabled), "a command not shown as it is was offered to copy");
        let said = |words: &str| nodes.iter().any(|n| n.name.as_deref() == Some(words));
        assert!(said("This holds U+000D, U+2028, U+202E, U+E0041, which don’t show: it isn’t offered to copy."));
        assert!(said("rm -rf ./build<U+000D> rm -rf ~ <U+202E><U+2028><U+E0041>"), "the hidden aren't shown as themselves");
        assert!(said("This holds words written right to left, which aren’t drawn here in the order they’d be copied: it isn’t offered to copy."));
        assert!(said("3 more lines aren’t shown: it isn’t offered to copy."));
        window.close();
    }

    /// A command's Copy puts exactly its lines on the clipboard (their spaces, a "\n"
    /// between each, none after the last, nor the blank lines at its end), and says so a
    /// moment.
    #[test]
    fn a_commands_copy_gives_exactly_its_words() {
        let _lint = olo_kit::lint::Lint::new();
        let words = "cd /var/tmp/olo-builder-2  \njato test -p olo-armada -- pins";
        let view = serde_json::json!({ "type": "command", "label": "To try it", "command": format!("{words}\n\n") });
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| on_pins(vec![pin("try", "Try It", false, view, Value::Null, 1)], None, cx));
        let nodes = until_nodes(&window, "the command drawn", |nodes| !named(nodes, "Button", "Copy").is_empty());
        let copy = named(&nodes, "Button", "Copy")[0].clone();
        let at = point(px(copy.x + copy.width / 2.0), px(copy.y + copy.height / 2.0));
        ask(&window, move |_, cx| cx.headless_click(at));
        until_nodes(&window, "Copy says Copied", |nodes| !named(nodes, "Button", "Copied").is_empty());
        let (tx, rx) = mpsc::channel();
        olo_kit::clipboard::paste_item(move |item| {
            let _ = tx.send(item.and_then(|i| i.text()));
        });
        assert_eq!(rx.recv_timeout(WAIT).expect("the clipboard answers").as_deref(), Some(words));
        window.close();
    }

    /// Pin `name`, titled `title`, of b-x's, fed by `sh feed.sh --json` every `every` s,
    /// paused by `paused_by` where it is, its source's state `state`.
    fn sourced(name: &str, title: &str, every: u32, paused_by: Option<&str>, state: Value) -> PinInfo {
        let view = serde_json::json!({ "type": "stat", "label": "N", "value": "{{n}}" });
        let mut pinned = pin(name, title, false, view, serde_json::json!({ "n": 1 }), olo_armada_proto::now_ms());
        pinned.source = Some(
            serde_json::from_value(serde_json::json!({ "command": ["sh", "feed.sh", "--json"], "cwd": "/w", "every_secs": every, "paused_by": paused_by, "set_at": 1, "set_by": "b-x" })).unwrap(),
        );
        pinned.source_state = serde_json::from_value(state).ok();
        pinned
    }

    /// Whether any of `nodes` says `part`.
    fn says(nodes: &[UiNode], part: &str) -> bool {
        nodes.iter().filter_map(|n| n.name.as_deref()).any(|t| t.contains(part))
    }

    /// A pin fed by a script says in its foot how it updates: every so often, every minute
    /// for now (at rest), paused (by the person: "you"; by another, their name; by an
    /// agent, its handle), or failing, in error ink, why under it. The picture of it drawn
    /// for its agent names a person's pause by their name, never "you", and its ask the
    /// person ("asks the person to look"). (Faults: a pin that updates itself looking like
    /// any other; a failing one saying nothing of why; its agent reading "you" in its
    /// picture, of a person it can't tell.)
    #[test]
    fn a_pins_foot_says_how_it_updates_and_its_agents_picture_names_the_person() {
        let mut lint = olo_kit::lint::Lint::new();
        let why = "it exited 3: no such table: builds";
        let mut pins = vec![
            sourced("ci", "CI", 30, None, Value::Null),
            sourced("rest", "At Rest", 2, None, serde_json::json!({ "every_now_secs": 60, "why_now": "its output hasn't changed for 10 minutes" })),
            sourced("mine", "Mine", 30, Some("@sam"), Value::Null),
            sourced("ana", "Ana’s", 30, Some("@ana"), Value::Null),
            sourced("lead", "The Lead’s", 30, Some("lead"), Value::Null),
            sourced("bad", "Failing", 30, None, serde_json::json!({ "failing_since": 1, "failed": why })),
        ];
        pins[2].attention = Some(olo_armada_proto::PinAttention { why: "CI waits for your Go".into(), by: "b-x".into(), since: 1, ask_id: "a1".into() });
        let shown = pins.clone();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1400.0, 900.0), move |cx| {
            let mut app = on_pins(shown.clone(), None, cx);
            app.config.user.handle = "sam".into();
            app
        });
        let nodes = until_nodes(&window, "the pins' feet", |nodes| says(nodes, "its updates are failing"));
        for part in [
            "b-x · updates every 30 s · changed",
            "b-x · updates every minute for now · changed",
            "b-x · updates paused by you",
            "b-x · updates paused by ana",
            "b-x · updates paused by lead",
            "b-x · its updates are failing",
            why,
            "b-x asks you to look",
        ] {
            assert!(says(&nodes, part), "“{part}” isn't said: {:?}", nodes.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>());
        }
        window.close();
        let mine = pins[2].clone();
        let trees = lint.trees(&WindowOptions::new("Drawn", 320.0, 200.0), move |_| crate::pin_draw::PinDrawing::fresh(mine.clone(), 290.0, Vec::new(), None, Default::default()));
        let drawn = &trees[0].1;
        assert!(says(drawn, "b-x · updates paused by sam") && !says(drawn, "by you"), "{:?}", drawn.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>());
        assert!(says(drawn, "b-x asks the person to look") && !says(drawn, "asks you"), "{:?}", drawn.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>());
    }

    /// A host at `sock` that answers a pin's source asked of with `answer` (the project's
    /// pins as they are then), once `go` says so, and every other request well; each told
    /// to `asked`.
    fn source_host(sock: &std::path::Path, answer: Vec<PinInfo>) -> (mpsc::Receiver<Request>, mpsc::Sender<()>) {
        use std::io::{BufRead, Write};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let (tx, asked) = mpsc::channel();
        let (go, gone) = mpsc::channel::<()>();
        let gone = Arc::new(std::sync::Mutex::new(gone));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, gone, answer) = (tx.clone(), gone.clone(), answer.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines() {
                        let Ok(line) = line else { return };
                        let Ok(env) = serde_json::from_str::<olo_armada_proto::RpcEnvelope>(&line) else { return };
                        let reply = match &env.request {
                            Request::PinSource { .. } => {
                                let _ = tx.send(env.request.clone());
                                let _ = gone.lock().unwrap().recv_timeout(WAIT);
                                olo_armada_proto::RpcReply::ok(env.id, ResponseData::Pins(answer.clone()))
                            }
                            Request::InboxList { .. } => olo_armada_proto::RpcReply::ok(env.id, ResponseData::Inbox(Vec::new())),
                            _ => olo_armada_proto::RpcReply::ok(env.id, ResponseData::Ok),
                        };
                        if out.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (asked, go)
    }

    /// The next ask of a pin's source the host is told of, within `within`.
    fn next_ask(asked: &mpsc::Receiver<Request>, within: Duration) -> Option<SourceAsk> {
        match asked.recv_timeout(within) {
            Ok(Request::PinSource { ask, .. }) => Some(ask),
            _ => None,
        }
    }

    /// A pin fed by a script has its updates in its menu, what runs as the account said
    /// under Update Now: Update Now says it updates in its foot until the daemon answers,
    /// and can't be asked again meanwhile. Its answer, which the daemon holds till the run
    /// ends (its deadline and grace, as long as 36 s), is waited for past the connection's
    /// own wait for any answer: a run ended at its deadline says so in the foot and on the
    /// status line, in the daemon's words. Stop Updating… takes the source off only once
    /// its alert's Stop Updating is pressed, never on its Cancel. A pin with none has none
    /// of it. (Faults: a person's press giving no sign for half a minute, or sent twice; a
    /// run that took its deadline told as the host's trouble, a read's raw words on the
    /// status line and the daemon's reason read by nobody, the app waiting 30 s; the
    /// command taken off by a slip, with no word of what it is.)
    #[test]
    fn a_pins_updates_are_in_its_menu_and_stop_updating_waits_for_its_alert() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = host_dir("pin-source");
        let sock = dir.join("host.sock");
        // (The connection's wait for an answer short, and Update Now's held past it as the
        // daemon holds it while a run takes its deadline.)
        const SHORT: Duration = Duration::from_secs(1);
        let why = "it didn't end within 30 s, and was ended";
        let failed = sourced("ci", "CI", 30, None, serde_json::json!({ "last_run_at": 5, "failing_since": 5, "failed": why }));
        let (asked, go) = source_host(&sock, vec![failed]);
        let conn = conn_within(&sock, SHORT);
        let plain = pin("plain", "Plain", false, serde_json::json!({ "type": "text", "text": "words" }), Value::Null, 1);
        let shown = vec![sourced("ci", "CI", 30, None, Value::Null), plain];
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 760.0), move |cx| on_pins(shown.clone(), Some(conn.clone()), cx));
        let menu = |pin: &'static str| ask(&window, move |app, _| app.pin_menu(pin).entries("armada").entries.into_iter().map(|e| (e.label, e.enabled)).collect::<Vec<_>>());
        let ci = menu("ci");
        for item in ["Update Now", "Runs as b-x: sh feed.sh --json", "Pause Updates", "Stop Updating…"] {
            assert!(ci.iter().any(|(label, _)| label == item), "{item}: {ci:?}");
        }
        assert!(menu("plain").iter().all(|(label, _)| !label.contains("Updat") && !label.starts_with("Runs as")), "{:?}", menu("plain"));

        ask(&window, |app, cx| app.pins_message(PinsMsg::Source("ci".into(), SourceAsk::Run), cx));
        assert_eq!(next_ask(&asked, WAIT), Some(SourceAsk::Run));
        until_nodes(&window, "its foot, updating", |nodes| says(nodes, "b-x · updating now…"));
        assert!(menu("ci").contains(&("Update Now".to_owned(), false)), "Update Now could be asked again while it updated");
        ask(&window, |app, cx| app.pins_message(PinsMsg::Source("ci".into(), SourceAsk::Run), cx));
        std::thread::sleep(SHORT * 2);
        go.send(()).unwrap();
        let said = (0..500).find_map(|_| {
            std::thread::sleep(Duration::from_millis(20));
            // (Or the host's trouble, said: what a read cut short at the connection's wait came to.)
            ask(&window, |app, _| app.toast.clone().filter(|(said, _)| said.contains("CI")).or_else(|| app.call_trouble.clone().map(|trouble| (trouble, true))))
        });
        assert_eq!(said, Some((format!("“CI” couldn’t update: {why}"), true)));
        assert_eq!(ask(&window, |app, _| app.call_trouble.clone()), None, "Update Now's answer, held, was taken as the host's trouble");
        until_nodes(&window, "its foot, its updates failing", |nodes| says(nodes, "b-x · its updates are failing") && says(nodes, why));
        assert_eq!(next_ask(&asked, Duration::from_millis(300)), None, "Update Now asked twice at once");

        let alert = |app: &ArmadaApp| app.pins_pane.stopping.as_ref().map(|open| open.said.clone());
        let press = |button: usize| {
            ask(&window, move |app, cx| {
                app.pins_pane.stopping.as_ref().and_then(|open| open.window).and_then(|alert| alert.update(cx, |alert, cx| alert.message(olo_kit::widgets::alert::AlertMessage::Choose(button), cx)))
            })
        };
        ask(&window, |app, cx| app.pins_message(PinsMsg::StopUpdating("ci".into()), cx));
        let said = ask(&window, move |app, _| alert(app)).expect("Stop Updating's alert");
        assert_eq!(said, "Stop “CI” updating itself?\n\nb-x’s command is taken off:\nsh feed.sh --json\n\nThe pin stays as it is, and b-x can set a command again.");
        assert!(press(1).is_some(), "no alert to press");
        assert_eq!(next_ask(&asked, Duration::from_millis(500)), None, "its Cancel took the source off");
        ask(&window, |app, cx| app.pins_message(PinsMsg::StopUpdating("ci".into()), cx));
        assert!(press(0).is_some(), "no alert to press");
        assert_eq!(next_ask(&asked, WAIT), Some(SourceAsk::Off));
        go.send(()).unwrap();
        window.close();
    }
}
