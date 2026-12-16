//! An agent's or a terminal's terminal on the host, as Olo Agent Armada shows it: Olo's
//! own terminal pane (`olo-rex-term`, what Olo Rex Client draws a pane with; Ben,
//! 2026-12-04: "terminals on the remote host with Rex's low-latency code shared and all
//! terminal themes").
//!
//! What comes from the host (a `GHOSTSNP` snapshot on attach, then `PtyOutput`'s bytes)
//! is written to an in-process `GhosttyTerminal`, and drawn by the shared renderer: rows
//! cached between frames, box drawing on device pixels, Kitty pictures, smooth
//! scrolling through its history, in whichever of Olo's terminal themes the person
//! chose. What is typed goes to the host through the app's one writer; a letter typed
//! is drawn at once where the host's echo is slow to come back (`predict`: checked
//! against the echo when it comes, never shown where nothing echoes, as at a password).
//! Text is selected by dragging (a word by two clicks, a line by three), copied with the
//! Copy key and pasted with Paste; the wheel scrolls the history, or goes to the program
//! where it asked for the mouse or for arrows.
//!
//! **An agent's or a job's terminal is locked** ([`Lock`], ARMADA-HOST-4 B): read,
//! scrolled, selected and copied as ever, but nothing typed, pasted, pressed or dragged
//! in it reaches the program. Its input box is the program's own, and a message arriving
//! as a person types there lands in the middle of what they wrote; the place's own field
//! (the Agent tab's message bar) can't be disturbed so, and what is typed in a locked
//! terminal goes there ([`TerminalEvent::Redirected`]). The wheel still reaches a program
//! that asked for it (Codex and Antigravity draw their own history): as reports, or as
//! the arrows the view sends for it on an alternate screen. Unlocked after a question
//! (Cancel the default), it is written in as any terminal is, until locked again. The
//! lock is the view's, for every place alike: the place gives its words ([`LockSay`]),
//! puts its button ([`TerminalView::lock_button`]) and menu item where it has them, and
//! hears what it is told.
//!
//! **Keys, copies, links and the scroll bar** (ARMADA-HOST-1 B): a key the kitty keyboard
//! protocol says more of than xterm (Ctrl+Enter, Shift+Enter, Escape, a modifier with an
//! arrow) goes to the host with its name beside its legacy bytes ([`OnKey`]), for the
//! host's terminal, which knows the flags its program pushed as they stand, to put as the
//! program asked; a paste goes as libghostty encodes it (`olo_rex_vt::encode_paste`, as
//! Olo Rex Client's); what a program copies reaches the clipboard of the person at the
//! terminal alone ([`copied`]); Super+click opens a link on the person's own computer
//! ([`links`]); and the kit's slim bar scrolls its history ([`scroll_bar`]).

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use olo_kit::{
    Bounds, Cx, Element, FocusHandle, InteractiveElement as _, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, RenderImage,
    ScrollWheelEvent, Styled as _, TextInput, View, WindowCx, agent, div, px, style, term_keys, theme,
};
use olo_rex_term::{
    frame::Frame,
    mouse::{self, Wheel},
    predict::{self, Overlay, Predictor},
    settings::{PADDING, TermLook},
    terminal_pane::{self, Metrics, PanePaintArgs, PaneVisualState},
    themes,
};
use olo_rex_vt::{
    GhosttyTerminal, RenderState, ScreenKind, TerminalTheme,
    input::{MouseAction, MouseButton as VtButton, MouseEncoder},
    try_decode_snapshot_prefix,
};

mod copied;
mod links;
pub use links::{FoundPath, PathAsk, PathLook};
mod scroll_bar;
#[cfg(test)]
mod window_tests;

/// The well's own border, inside which the pane is drawn.
const BORDER_INSET: f32 = 2.0;

/// Every flag of the kitty keyboard protocol: which keys it could say more of than xterm,
/// whatever a program has pushed ([`term_keys::kitty_encodes`]).
const KITTY_ANY: u8 = 0x1f;

/// What was typed, and its number among what is typed here ([`TerminalView::typing_went`]
/// and [`TerminalView::typing_answered`] are told of it by that number).
pub type OnInput = Rc<dyn Fn(Vec<u8>, u64, &mut WindowCx)>;
/// A key pressed: xterm's bytes for it, the key itself (for the host's terminal to put as
/// its program asked to be told it: `olo_armada_proto::PtyKey`, its span the whole of the
/// bytes), and its number among what is typed here, as [`OnInput`]'s.
pub type OnKey = Rc<dyn Fn(Vec<u8>, olo_armada_proto::PtyKey, u64, &mut WindowCx)>;
/// What opens a link the person clicked with Super: a test's own; none, the kit's opener.
pub type Opener = Rc<dyn Fn(&str, &mut WindowCx)>;
pub type OnResize = Rc<dyn Fn(u16, u16, &mut WindowCx)>;
/// The colours the terminal is drawn in, for the host's terminal to answer with.
pub type OnColors = Rc<dyn Fn(&TerminalTheme, &mut WindowCx)>;
/// Files for the terminal's program: dropped on it (their paths), or offered by the
/// clipboard to a paste (none: the window reads it), which the window puts on the host.
pub type OnFiles = Rc<dyn Fn(Option<Vec<std::path::PathBuf>>, &mut WindowCx)>;

/// Who may write in a terminal.
#[derive(Clone, Debug, PartialEq)]
pub enum Lock {
    /// Anyone: a person's own terminal (a shell), never locked.
    Open,
    /// Nobody here: a read-only fork's pane, whose way out is its owner's (Take Control).
    Fork,
    /// The person, once they unlock it: an agent's or a job's.
    Locked(LockSay),
    /// Unlocked by the person: written in as an open one is, until locked again.
    Unlocked(LockSay),
    /// Nobody: nothing reads what is typed (a job that has ended, or runs with no
    /// terminal), and why (`why`), said for a key pressed, and on its greyed button where it
    /// had one (`was_live`: the job's terminal was shown live, and its job ended as it was).
    /// An agent's terminal never has it.
    Ended { why: String, was_live: bool },
}

impl Lock {
    /// The menu's item that unlocks a terminal so locked or locks it again (`command`),
    /// where it has a lock.
    pub fn menu_item(&self, menu: olo_kit::Menu, command: &'static str) -> olo_kit::Menu {
        match self {
            Lock::Locked(_) => menu.item("Unlock Terminal…", command),
            Lock::Unlocked(_) => menu.item("Lock Terminal", command),
            Lock::Ended { was_live: true, .. } => menu.item("Unlock Terminal…", command).enabled(false),
            Lock::Open | Lock::Fork | Lock::Ended { was_live: false, .. } => menu,
        }
    }
}

/// What a locked terminal says, in its place's words.
#[derive(Clone, Debug, PartialEq)]
pub struct LockSay {
    /// The window the question is asked over ("Olo Agent Armada").
    pub title: String,
    /// The question ("Unlock builder's terminal?") and what unlocking means, under it.
    pub ask: String,
    pub means: String,
    /// The question's button that unlocks ("Unlock Terminal"), beside Cancel, the default.
    pub unlock: String,
    /// Said in the terminal when a key is refused ("Locked: write in the message bar below,
    /// or Unlock Terminal").
    pub notice: String,
    /// Said instead for Escape and Ctrl+C, a key that stops a program: the way to do that
    /// without unlocking, where the place has one ("Locked: Agent ▸ Interrupt (⌘.) stops
    /// builder's turn").
    pub interrupt: Option<String>,
    /// Where refused typing goes.
    pub redirect: Redirect,
}

impl LockSay {
    pub fn confirm(&self, cx: &mut WindowCx, answer: impl Fn(&Option<usize>, &mut WindowCx) + 'static) -> Option<olo_kit::LocalWindow<olo_kit::widgets::Alert>> {
        // Cancel stays last so Return and Escape both cancel.
        let message = format!("{}\n\n{}", self.ask, self.means);
        olo_kit::widgets::open_alert(cx, &self.title, "warning", &message, &[self.unlock.as_str(), "Cancel"], answer)
    }
}

/// Where what is typed in a locked terminal goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redirect {
    /// To the place's own field, by [`TerminalEvent::Redirected`].
    Bar,
    /// Nowhere: the notice says so.
    None,
}

/// What the view tells the place it is in.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    /// Text typed or pasted while locked, for the place's own field ([`Redirect::Bar`]).
    Redirected(String),
    /// A key pressed (or text pasted) that the lock refused: what a key in the terminal
    /// stops is stopped all the same (Olo Agent Armada's Auto Approve countdown, as Rex
    /// Terminal's), the key itself kept from the program.
    Refused,
    /// The Agent window owns the confirmation for the selected run.
    AskUnlock,
    /// Unlocked (`false`) or locked again (`true`) by the person.
    LockChanged { locked: bool },
    /// Where its rows lie changed ([`TerminalView::row_grid`]: its text's size, a new
    /// scale): what is set over its screen on its rows (Auto Approve's countdown) is placed
    /// again. (Placed before the view knew its rows, the countdown stood at a guess, cutting
    /// its first row, till something else had the window drawn again.)
    RowsChanged,
    /// A path its text names, under the pointer with the key that opens links held (or
    /// clicked, or chosen in its menu): is it on the host? Answered by
    /// [`TerminalView::path_looked`].
    LookPath(PathAsk),
    /// A path the host has, clicked or chosen in the menu by the person: to be shown in a
    /// file manager.
    OpenPath(FoundPath),
}

/// What goes to the program, as the lock lets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    /// Keys and pastes.
    Typed,
    /// Presses, drags and motion, where it asked for the mouse.
    Mouse,
    /// The wheel, where it asked to have it reported (a report, not a key: arrows on an
    /// alternate screen that asked for none are keys, [`Sent::Typed`]).
    Wheel,
}

/// How long the notice of a refused key stays.
const NOTICE_FOR: Duration = Duration::from_secs(4);

/// The terminal and what is drawn of it: borrowed by a paint, which the renderer needs
/// the terminal for (its history's place, as it scrolls).
struct Drawn {
    term: GhosttyTerminal,
    render: RenderState,
    frame: Frame,
    /// What tells a program that asked for the mouse of it, and the button held.
    mouse: Option<MouseEncoder>,
    mouse_held: Option<VtButton>,
}

#[derive(Clone)]
pub enum TermMsg {
    /// The view was laid out here.
    Laid(Bounds<Pixels>),
    /// The predictions wait on time, which has come.
    Wake,
    /// What the clipboard held, to paste.
    Paste(String),
    /// A Kitty picture decoded, for the frame it was missing from.
    Picture(u64, (u32, u64), Option<Arc<RenderImage>>),
    /// A command of the terminal's own menu.
    Command(String),
    /// The scroll bar dragged or paged to this row of the history.
    ScrollTo(f32),
    /// A link the person opened: why the computer couldn't, if it couldn't.
    Opened(Option<String>),
}

/// Interactive terminal widget: Olo's shared terminal pane over a `GhosttyTerminal`.
pub struct TerminalView {
    drawn: RefCell<Drawn>,
    visual: PaneVisualState,
    /// What is typed here and drawn ahead of the host's echo, and what it draws now.
    predict: Predictor,
    overlay: Option<Overlay>,
    /// When the predictions next wait on time, and the timer that says so.
    wake: Option<(Instant, olo_kit::TimerId)>,
    /// The person's choices (the text's size, the theme), and the colours they give.
    look: TermLook,
    theme: Option<TerminalTheme>,
    metrics: Option<Metrics>,
    focus: FocusHandle,
    cols: u16,
    rows: u16,
    /// Where the view was last laid out, and the grid that fits it; none until it has been.
    laid: Option<Bounds<Pixels>>,
    view_grid: Option<(u16, u16)>,
    /// Since when the program has been in the middle of an update of its screen
    /// (synchronized output): the last whole frame is shown meanwhile, for a second at most.
    updating_since: Option<Instant>,
    #[cfg(test)]
    pub(crate) redraw_time: Option<Instant>,
    /// Only a snapshot of this same run may keep the old frame on screen.
    run: Option<String>,
    held_from_previous: bool,
    /// A complete screen in the render state, awaiting its first paint.
    staged: bool,
    lock: Lock,
    /// Its lock, said as it changes, for the window's menus
    /// ([`TerminalView::lock_flag`]), which never read this view.
    lock_said: Rc<RefCell<Lock>>,
    /// Whether its program's cursor is drawn: not where it means nothing (a job's kept
    /// output, nothing typed into it).
    cursor_shown: bool,
    /// What a refused key says, until its time is up or typing goes elsewhere.
    notice: Option<(String, olo_kit::TimerId)>,
    on_input: Option<OnInput>,
    on_resize: Option<OnResize>,
    on_colors: Option<OnColors>,
    on_files: Option<OnFiles>,
    /// Whether something is selected, said as it changes, for the window's Edit menu
    /// ([`TerminalView::selection_flag`]): its Copy is on by it, read while this view is
    /// in use (a key's shortcut looked up from here).
    selected: Rc<Cell<bool>>,
    /// The key of the command key's chord last pressed here and left to the menu bar: its
    /// repeats are the chord's still, never the program's.
    command_chord: Option<String>,
    /// Where a key pressed goes with its name, for the host to put ([`OnKey`]); without it,
    /// its bytes go as typing does.
    on_key: Option<OnKey>,
    /// Whether the host is this computer: an address of its own opens here then
    /// ([`links`]).
    host_here: bool,
    /// What opens a link (a test's); none: the kit's opener, on a worker.
    opener: Option<Opener>,
    /// The paths its text names, as its host said of them ([`TerminalView::finds_paths`]).
    paths: links::Paths,
    /// The copy's size is the host's ([`TerminalView::load_host`]: a daemon that numbers
    /// its screen's changes): the view tells the host the size it wants and sizes the copy
    /// only as the host tells it was sized ([`TerminalView::resize_copy`]), in its place
    /// among what the program wrote. (Sized here at once, the copy was reflowed before the
    /// host's was, and what was written between went into one and not the other; and a
    /// size another window set was never the copy's.)
    follows_host: bool,
    /// An alert can cover part of the pane until the person answers it.
    lent: bool,
    /// Extra height of the message bar, in points. The terminal draws
    /// in the remaining space but asks for the grid of a one-line draft.
    draft_height: f32,
    wanted_grid: Option<(u16, u16)>,
    /// The size last asked of the host, and whether its answer is still awaited.
    told: Option<(u16, u16)>,
    awaiting: bool,
    /// How many of the copy's rows were left out above the pane at its history's foot, as
    /// last drawn ([`TerminalView::copy_rect`]): no more are while it is scrolled back.
    foot_left_out: Cell<u16>,
    /// Nothing shown, a copy awaited ([`TerminalView::empty`]): the pane's size is told
    /// to nobody, as the copy, when it comes, asks what it needs. (Laid out meanwhile, a
    /// window's first layout among them, the view told its own size, the copy asked it
    /// again when it came at another, and the host was resized twice to one size.)
    blank: bool,
    /// Words standing over the screen while what they say lasts, from the place (a screen
    /// not shown yet: [`TerminalView::set_waiting`]).
    waiting: Option<String>,
    /// The height of the band its standing words had when it was last prepared, in points
    /// ([`TerminalView::band`]): where it changes, its rows have moved.
    band_was: f32,
    allow_debug_dump: bool,
    /// How many times its text was measured ([`Self::metrics_at`]).
    #[cfg(test)]
    measured: Cell<u32>,
}

impl TerminalView {
    pub fn new(on_input: Option<OnInput>, on_resize: Option<OnResize>) -> Self {
        let (cols, rows) = (100, 30);
        let term = GhosttyTerminal::new(cols, rows).expect("create GhosttyTerminal");
        let render = RenderState::new().expect("create RenderState");
        Self {
            drawn: RefCell::new(Drawn { term, render, frame: Frame::new(), mouse: None, mouse_held: None }),
            visual: PaneVisualState::default(),
            predict: Predictor::new(true),
            overlay: None,
            wake: None,
            look: TermLook::default(),
            theme: None,
            metrics: None,
            focus: FocusHandle::new(),
            cols,
            rows,
            laid: None,
            view_grid: None,
            updating_since: None,
            #[cfg(test)]
            redraw_time: None,
            run: None,
            held_from_previous: false,
            staged: false,
            lock: Lock::Open,
            lock_said: Rc::new(RefCell::new(Lock::Open)),
            cursor_shown: true,
            notice: None,
            on_input,
            on_resize,
            on_colors: None,
            on_files: None,
            selected: Rc::new(Cell::new(false)),
            command_chord: None,
            on_key: None,
            host_here: false,
            opener: None,
            paths: links::Paths::default(),
            follows_host: false,
            lent: false,
            draft_height: 0.0,
            wanted_grid: None,
            told: None,
            awaiting: false,
            foot_left_out: Cell::new(0),
            blank: false,
            waiting: None,
            band_was: 0.0,
            allow_debug_dump: true,
            #[cfg(test)]
            measured: Cell::new(0),
        }
    }

    /// Sign-in screens must stay private even during a terminal check.
    pub fn without_debug_dump(mut self) -> Self {
        self.allow_debug_dump = false;
        self
    }

    /// Where a key pressed goes with its name ([`OnKey`]).
    pub fn on_key(&mut self, told: OnKey) {
        self.on_key = Some(told);
    }

    /// Whether the host this terminal is on is this computer (its own addresses open here).
    pub fn set_host_here(&mut self, here: bool) {
        self.host_here = here;
    }

    /// Whether an address of its host's own opens here ([`Self::set_host_here`]).
    #[cfg(test)]
    pub fn opens_hosts_own(&self) -> bool {
        self.host_here
    }

    /// What opens a link, in place of the kit's opener (a test's record of what opened).
    #[cfg(test)]
    pub fn set_opener(&mut self, open: Opener) {
        self.opener = Some(open);
    }

    /// A press of the person's at cell (`col`, `row`) as the terminal is drawn, the key
    /// that opens links held or not (a test's click).
    #[cfg(test)]
    pub(crate) fn press_cell(&mut self, col: u16, row: u16, link_key: bool, cx: &mut Cx<Self>) {
        let at = window_tests::cell(self, col, row);
        self.mouse_down(&window_tests::press(at, link_key), cx);
    }

    /// What is told the colours the terminal is drawn in: when another terminal is
    /// shown, and when they change.
    pub fn on_colors(&mut self, told: OnColors) {
        self.on_colors = Some(told);
    }

    /// What files pasted or dropped here are handed to (without it, only text pastes).
    pub fn on_files(&mut self, told: OnFiles) {
        self.on_files = Some(told);
    }

    /// Whether a paste here takes what the clipboard holds now: its text, or files or a
    /// picture where they are taken.
    fn can_paste(&self) -> bool {
        !matches!(self.lock, Lock::Fork | Lock::Ended { .. }) && (olo_kit::clipboard::has_text() || (self.on_files.is_some() && crate::transfers::offers_files()))
    }

    /// The person's choices for their terminals (the text's size, which of Olo's themes).
    pub fn set_look(&mut self, look: TermLook, cx: &mut Cx<Self>) {
        if self.look != look {
            self.look = look;
            cx.invalidate();
        }
    }

    /// Locked from its start, in its place's words (a job's: `Redirect::None`).
    #[allow(dead_code, reason = "a job's terminal's, in the Jobs pane built beside this (ARMADA-HOST-3)")]
    pub fn lockable(mut self, say: LockSay) -> Self {
        self.put_lock(Lock::Locked(say));
        self
    }

    /// Who may write in it is `lock` now, and its flag says so.
    fn put_lock(&mut self, lock: Lock) {
        *self.lock_said.borrow_mut() = lock.clone();
        self.lock = lock;
    }

    /// Who may write in it, kept as it changes: for the window's menus, which read it here
    /// and never ask this view, which may be in use as they're said.
    pub fn lock_flag(&self) -> Rc<RefCell<Lock>> {
        self.lock_said.clone()
    }

    /// Who may write in it now: as the terminal shown changes (an agent's, a person's, a
    /// fork's), or as kept for it.
    pub fn set_lock(&mut self, lock: Lock, cx: &mut Cx<Self>) {
        if self.lock != lock {
            self.put_lock(lock);
            self.clear_notice(cx);
            cx.invalidate();
        }
    }

    /// Whether its program's cursor is drawn. A job's kept output has none (its
    /// writer never had a terminal, and nobody types into it): a box after its last
    /// words said nothing.
    pub fn set_cursor_shown(&mut self, shown: bool) {
        self.cursor_shown = shown;
    }

    pub fn lock(&self) -> &Lock {
        &self.lock
    }

    /// Whether it is locked now (a fork's is not: it is another's to write in).
    pub fn is_locked(&self) -> bool {
        matches!(self.lock, Lock::Locked(_))
    }

    /// The button for the place's head that unlocks it (asking first) or locks it again;
    /// none for a terminal that has no lock. The place gives it its click
    /// ([`TerminalView::toggle_lock`]).
    pub fn lock_button(&self) -> Option<olo_kit::widgets::Button> {
        match &self.lock {
            Lock::Locked(_) => Some(olo_kit::widgets::Button::new("Unlock Terminal…").small()),
            Lock::Unlocked(_) => Some(olo_kit::widgets::Button::new("Lock Terminal").small()),
            Lock::Ended { why, was_live: true } => Some(olo_kit::widgets::Button::new("Unlock Terminal…").small().enabled(false).tip(why.clone())),
            Lock::Open | Lock::Fork | Lock::Ended { was_live: false, .. } => None,
        }
    }

    /// The menu's item that unlocks it or locks it again (`command`), where it has a lock.
    pub fn lock_menu_item(&self, menu: olo_kit::Menu, command: &'static str) -> olo_kit::Menu {
        self.lock.menu_item(menu, command)
    }

    /// Locked, asks to unlock it; unlocked, locks it again (which asks nothing).
    pub fn toggle_lock(&mut self, cx: &mut Cx<Self>) {
        match self.lock.clone() {
            Lock::Locked(say) if say.redirect == Redirect::Bar => cx.emit(TerminalEvent::AskUnlock),
            Lock::Locked(say) => {
                let view = cx.view_ref();
                let _ = say.confirm(cx, move |choice, wcx| {
                    if *choice == Some(0) {
                        view.send(wcx, TermMsg::Command("unlocked".into()));
                    }
                });
            }
            Lock::Unlocked(say) => {
                self.put_lock(Lock::Locked(say));
                cx.emit(TerminalEvent::LockChanged { locked: true });
                cx.invalidate();
            }
            Lock::Open | Lock::Fork | Lock::Ended { .. } => {}
        }
    }

    pub(super) fn unlock(&mut self, cx: &mut Cx<Self>) {
        if let Lock::Locked(say) = self.lock.clone() {
            self.put_lock(Lock::Unlocked(say));
            self.clear_notice(cx);
            self.focus.focus(cx);
            cx.emit(TerminalEvent::LockChanged { locked: false });
            cx.invalidate();
        }
    }

    /// Whether `sent` reaches the program, as the lock stands.
    fn may_send(&self, sent: Sent) -> bool {
        match self.lock {
            Lock::Open | Lock::Unlocked(_) => true,
            Lock::Fork | Lock::Ended { .. } => false,
            Lock::Locked(_) => sent == Sent::Wheel,
        }
    }

    /// Text typed or pasted that the lock refused: to the place's field where it takes it,
    /// else said.
    fn refused_text(&mut self, text: String, cx: &mut Cx<Self>) {
        if let Lock::Ended { why, .. } = &self.lock {
            return self.show_notice(why.clone(), cx);
        }
        let Lock::Locked(say) = &self.lock else { return };
        cx.emit(TerminalEvent::Refused);
        match say.redirect {
            Redirect::Bar => {
                self.clear_notice(cx);
                cx.emit(TerminalEvent::Redirected(text));
            }
            Redirect::None => self.show_notice(say.notice.clone(), cx),
        }
    }

    /// A key the lock refused that types nothing (an arrow, Return, Escape): said, with the
    /// way to stop the program without unlocking for a key that stops one.
    fn refused_key(&mut self, stops: bool, cx: &mut Cx<Self>) {
        if let Lock::Ended { why, .. } = &self.lock {
            return self.show_notice(why.clone(), cx);
        }
        let Lock::Locked(say) = &self.lock else { return };
        cx.emit(TerminalEvent::Refused);
        let said = match (&say.interrupt, stops) {
            (Some(interrupt), true) => interrupt.clone(),
            _ => say.notice.clone(),
        };
        self.show_notice(said, cx);
    }

    fn show_notice(&mut self, said: String, cx: &mut Cx<Self>) {
        if let Some((_, timer)) = self.notice.take() {
            cx.cancel(timer);
        }
        let timer = cx.after_do(NOTICE_FOR, |this: &mut Self, cx| {
            this.notice = None;
            cx.invalidate();
        });
        self.notice = Some((said, timer));
        cx.invalidate();
    }

    fn clear_notice(&mut self, cx: &mut Cx<Self>) {
        if let Some((_, timer)) = self.notice.take() {
            cx.cancel(timer);
            cx.invalidate();
        }
    }

    /// Replace terminal contents with either a `GHOSTSNP` binary snapshot or fresh VT text,
    /// made the view's size (a daemon's that doesn't number its screen's changes, or the
    /// place's own words).
    pub fn load_content(&mut self, data: &[u8], cx: &mut Cx<Self>) {
        self.load(data, false, cx);
    }

    /// Replace terminal contents with a `GHOSTSNP` snapshot of the host's terminal, at the
    /// host's size, followed from here ([`Self::follows_host`]): the view's own size is
    /// asked of the host where it differs (as the attach that brought it asked it).
    pub fn load_host(&mut self, data: &[u8], cx: &mut Cx<Self>) {
        self.load(data, true, cx);
    }

    /// The worker decoded the snapshot, including its history. An attach
    /// in the middle of synchronized output has no complete frame yet.
    /// Keep the last one only for the same numbered run in this view.
    pub fn install_agent(&mut self, term: GhosttyTerminal, run: Option<&str>, cx: &mut Cx<Self>) {
        let keep = run.is_some() && self.run.as_deref() == run && term.dec_mode(2026);
        let previous = keep.then(|| (std::mem::take(&mut self.drawn.get_mut().frame), self.updating_since));
        self.paths.forget();
        self.install(term, run.is_some(), cx);
        self.run = run.map(str::to_owned);
        if let Some((frame, since)) = previous {
            self.drawn.get_mut().frame = frame;
            self.held_from_previous = true;
            self.updating_since = since;
        }
    }

    /// Nothing shown: another terminal's copy is being asked for. (Kept meanwhile, its
    /// output was written over the last one's screen.)
    pub fn empty(&mut self, cx: &mut Cx<Self>) {
        self.paths.forget();
        let (cols, rows) = self.view_grid.unwrap_or((self.cols, self.rows));
        let Ok(mut term) = GhosttyTerminal::new(cols.max(8), rows.max(1)) else { return };
        term.vt_write(b"\x1b[?25l");
        self.follows_host = false;
        (self.told, self.awaiting, self.blank) = (None, false, true);
        self.replace(term);
        cx.invalidate();
    }

    /// The host's terminal was made `cols` × `rows` (pushed in its order with what was
    /// written there): the copy is made the same.
    pub fn resize_copy(&mut self, cols: u16, rows: u16, cx: &mut Cx<Self>) {
        if self.told == Some((cols, rows)) {
            self.awaiting = false;
        }
        if (cols, rows) != (self.cols, self.rows) {
            let (cw, ch) = self.cell_px();
            if self.drawn.borrow_mut().term.resize(cols, rows, u32::from(cw), u32::from(ch)).is_ok() {
                (self.cols, self.rows) = (cols, rows);
            }
        }
        cx.invalidate();
    }

    /// The size last asked of the host wasn't set (refused, or no answer): a size other
    /// than the view's is another window's from here.
    pub fn resize_answered(&mut self, cx: &mut Cx<Self>) {
        if std::mem::take(&mut self.awaiting) {
            cx.invalidate();
        }
    }

    pub fn set_lent(&mut self, alert: bool, draft_height: f32) {
        self.lent = alert;
        self.draft_height = draft_height;
    }

    /// Words over the screen while it is not shown yet, quietly (its program in the middle
    /// of drawing past the host's wait: shown when it next writes); none once it is.
    pub fn set_waiting(&mut self, said: Option<String>, cx: &mut Cx<Self>) {
        if self.waiting != said {
            self.waiting = said;
            cx.invalidate();
        }
    }

    /// The size this view wants of the host: its grid, and where rows are lent, no fewer
    /// rows than the host has.
    fn want(&self) -> Option<(u16, u16)> {
        let (cols, rows) = self.wanted_grid?;
        // (No smaller than the host makes a terminal, 20 × 5: a pane narrower asked for
        // what it would never be told it had, and waited for it for good.)
        let (cols, rows) = (cols.max(20), rows.max(5));
        Some(if self.lent && self.follows_host { (cols, rows.max(self.rows)) } else { (cols, rows) })
    }

    /// The size to attach at ([`olo_armada_proto::Request::PtyAttach`]): its grid, or none
    /// (`0 × 0`, the host's left as it is) where rows are lent or before its first layout.
    pub fn attach_grid(&self) -> (u16, u16) {
        match self.wanted_grid {
            Some(grid) if !self.lent => grid,
            _ => (0, 0),
        }
    }

    /// Whether the copy is drawn at a size another window set: none of this view's own is
    /// awaited, and the host's isn't the one it wants.
    pub fn at_other_size(&self) -> bool {
        self.follows_host && !self.awaiting && self.want().is_some_and(|want| want != (self.cols, self.rows))
    }

    /// The view's size asked of the host, where the copy's isn't it.
    fn tell_size(&mut self, cx: &mut Cx<Self>) {
        let Some(want) = self.want().filter(|want| *want != (self.cols, self.rows)) else { return };
        // (Told and not yet come back: not told again. Each layout while it waited told it
        // once more, and the host was asked the same size twice.)
        if self.awaiting && self.told == Some(want) {
            return;
        }
        (self.told, self.awaiting) = (Some(want), true);
        if let Some(cb) = self.on_resize.clone() {
            cb(want.0, want.1, cx);
        }
        cx.invalidate();
    }

    /// A person's own act in the pane (a press, a key): a copy at another window's size is
    /// made this one's again, as selecting it or resizing the window does.
    fn take_size_back(&mut self, cx: &mut Cx<Self>) {
        if self.at_other_size() {
            self.tell_size(cx);
        }
    }

    fn load(&mut self, data: &[u8], follows: bool, cx: &mut Cx<Self>) {
        // (Another's text, or another folder's: what its host said of paths let go.)
        self.paths.forget();
        let fresh = if data.starts_with(b"GHOSTSNP")
            && let Ok(Some(decoded)) = try_decode_snapshot_prefix(data, true, None)
        {
            let mut term = decoded.terminal;
            if decoded.consumed < data.len() {
                term.vt_write(&data[decoded.consumed..]);
            }
            Some(term)
        } else {
            GhosttyTerminal::new(self.cols.max(8), self.rows.max(1)).ok().map(|mut term| {
                term.vt_write(data);
                term
            })
        };
        let Some(term) = fresh else { return };
        self.install(term, follows, cx);
    }

    /// A terminal made elsewhere shown in place of this one's: a job's kept output, written
    /// into one on a worker (tens of megabytes would hold the window), at this view's grid
    /// ([`Self::grid`]), so nothing is laid out again here.
    pub fn show_built(&mut self, term: GhosttyTerminal, cx: &mut Cx<Self>) {
        self.install(term, false, cx);
    }

    /// `term` shown in place of the terminal shown: at the host's size where the copy
    /// follows the host (`follows`), otherwise at the view's (the host told where they
    /// differ).
    fn install(&mut self, mut term: GhosttyTerminal, follows: bool, cx: &mut Cx<Self>) {
        // The grid is the view's, not the one the snapshot was made at: where they
        // differ the host's terminal is told, so the program draws for what is shown.
        // (It kept the snapshot's size: a 30-row terminal in a 27-row view showed its
        // last rows, and a shell's first prompt, on row one, not at all.) Following the
        // host, the copy keeps the host's size, and is made the view's as the host is.
        let (c, r) = term.size();
        let mut told = None;
        self.follows_host = follows;
        (self.told, self.awaiting, self.blank) = (None, false, false);
        match self.view_grid {
            _ if follows => (self.cols, self.rows) = (c, r),
            Some((vc, vr)) if (vc, vr) != (c, r) => {
                let (cw, ch) = self.cell_px();
                let _ = term.resize(vc, vr, u32::from(cw), u32::from(ch));
                (self.cols, self.rows) = (vc, vr);
                told = Some((vc, vr));
            }
            _ if c > 0 && r > 0 => (self.cols, self.rows) = (c, r),
            _ => {}
        }
        self.replace(term);
        if follows {
            self.tell_size(cx);
        } else if let (Some((cols, rows)), Some(cb)) = (told, self.on_resize.clone()) {
            cb(cols, rows, cx);
        }
        if let (Some(theme), Some(cb)) = (self.theme.clone(), self.on_colors.clone()) {
            cb(&theme, cx);
        }
        cx.invalidate();
    }

    /// `term` in place of the copy shown: another terminal, nothing typed into the last one
    /// waited for here, its colours this app's, and nothing kept of how the last was drawn.
    fn replace(&mut self, mut term: GhosttyTerminal) {
        self.predict = Predictor::new(true);
        self.overlay = None;
        self.updating_since = None;
        self.run = None;
        self.staged = false;
        self.held_from_previous = false;
        if let Some(theme) = &self.theme {
            let _ = term.apply_theme(theme);
        }
        (self.cols, self.rows) = term.size();
        {
            let mut drawn = self.drawn.borrow_mut();
            drawn.term = term;
            drawn.frame = Frame::new();
            drawn.mouse_held = None;
        }
        self.selection_changed();
        // (And what is kept between frames of a terminal is this one's from here: where
        // its history stands as it scrolls, its rows as drawn. Kept from the terminal
        // shown before, a new shell's first prompt was drawn at the foot of the pane, the
        // last one's scroll under it.)
        self.visual = PaneVisualState::default();
    }

    /// Where the copy is drawn in the pane's `inner` bounds. Where it has more rows than
    /// the pane (the host's terminal taller than this view, another window's size or rows
    /// lent), its rows above the pane's are left out, as few as keep its cursor's row and
    /// its last row with anything on it in view, and never past its cursor's row: its
    /// foot, where every harness has its input, for a screen written to its end; its top
    /// for a program's first lines.
    /// Scrolled back through its history, its top reaches the oldest line. Wider, it is
    /// cut at the right. What is drawn outside `inner` is cut; and with rows of it under
    /// the pane's last whole one, how far down from `inner`'s top its rows are whole.
    fn copy_rect(&self, inner: Bounds<Pixels>, m: &Metrics) -> (Bounds<Pixels>, Option<f32>) {
        // (Under the band its standing words take, as many rows fewer.)
        let band = self.band(m);
        let inner = Bounds { origin: olo_kit::point(inner.origin.x, inner.origin.y + px(band)), size: olo_kit::size(inner.size.width, inner.size.height - px(band)) };
        let Some((_, pane_rows)) = self.view_grid.filter(|_| self.follows_host) else { return (inner, None) };
        let (cw, ch) = m.cell;
        let pane_rows = pane_rows.saturating_sub((band / ch).round() as u16);
        let excess = self.rows.saturating_sub(pane_rows);
        let left_out = if excess == 0 {
            self.foot_left_out.set(0);
            0
        } else {
            let drawn = self.drawn.borrow();
            if drawn.term.is_viewport_at_bottom() {
                // (Drawn from its foot always, a program's six lines at the top of a taller
                // terminal were above the pane, its empty rows shown: an agent just started,
                // an alert over it, showed nothing.)
                // (Never past the cursor's row where the pane can't hold it and what is
                // written under it: where the person types before a hint or a status line.
                // In a third at 2×, "? for shortcuts" was in view and Claude Code's field
                // was not.)
                let (cursor, lowest) = rows_in_use(&drawn.frame);
                let out = excess.min(lowest.map_or(0, |row| (row + 1).saturating_sub(pane_rows)));
                let out = cursor.map_or(out, |cursor| out.min(cursor));
                self.foot_left_out.set(out);
                out
            } else {
                // (Looking back through its history, no more rows above the pane than there
                // are lines of it above what is shown: at its top, its oldest line is the
                // pane's first. Left out as at its foot, the wheel never reached the oldest
                // lines while rows were lent, the lead's reading.)
                self.foot_left_out.get().min(u16::try_from(drawn.term.scrollbar().offset).unwrap_or(u16::MAX))
            }
        };
        let above = f32::from(left_out) * ch;
        let wide = (2.0 * PADDING.0 + f32::from(self.cols) * cw).max(f32::from(inner.size.width));
        let whole = (self.rows > left_out.saturating_add(pane_rows)).then(|| PADDING.1 + f32::from(pane_rows) * ch);
        (Bounds { origin: olo_kit::point(inner.origin.x, inner.origin.y - px(above)), size: olo_kit::size(px(wide), inner.size.height + px(above)) }, whole)
    }

    /// What the pane says over its screen for a moment: a refused key's notice while it
    /// lasts.
    fn said(&self) -> Option<String> {
        self.notice.as_ref().map(|(said, _)| said.clone())
    }

    /// What stands said in the pane, in a band of its own above the screen
    /// ([`Self::band`]): that it is at another window's size, else what the place says of a
    /// screen not shown yet.
    fn standing(&self) -> Option<String> {
        if self.at_other_size() {
            return Some(olo_kit::tr!("At another window’s size: click or type here to fit it").to_owned());
        }
        self.waiting.clone()
    }

    /// The band the standing words take at the top of the pane, in points: as few of the
    /// terminal's rows as hold a line of them, so its rows below lie where rows lie
    /// ([`Self::row_grid`]); none with nothing standing. Lent by the pane: the view's grid,
    /// and the size asked of the host, are as they were. (Over the screen, the words stood
    /// on its first rows for as long as the person read on there in a narrow pane.)
    fn band(&self, m: &Metrics) -> f32 {
        if self.standing().is_none() {
            return 0.0;
        }
        let row = m.cell.1;
        ((olo_kit::metrics::CONTROL_HEIGHT + 2.0 * olo_kit::metrics::TIGHT) / row).ceil() * row
    }

    /// A debug build's copy as it is drawn, its size and its text, in the file
    /// `OLO_ARMADA_TERM_DUMP` names, each time it is drawn: `tools/dev/armada-term-check`
    /// sets it beside the host's screen. Nothing without that, and compiled out of a
    /// release build.
    #[cfg(debug_assertions)]
    fn dump(&self) {
        static TO: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        let Some(to) = TO.get_or_init(|| std::env::var_os("OLO_ARMADA_TERM_DUMP").map(Into::into)) else { return };
        let text = self.drawn.borrow().term.format(olo_rex_vt::FormatKind::Plain, false, true).unwrap_or_default();
        let body = serde_json::json!({ "cols": self.cols, "rows": self.rows, "text": text }).to_string();
        let part = to.with_extension("part");
        if std::fs::write(&part, body).is_ok() {
            let _ = std::fs::rename(&part, to);
        }
    }

    #[cfg(not(debug_assertions))]
    fn dump(&self) {}

    /// The first row handed to the painter. The emulator may already
    /// contain part of the next frame.
    #[cfg(test)]
    pub(crate) fn painted_line(&self) -> String {
        let drawn = self.drawn.borrow();
        let frame = &drawn.frame;
        let Some(id) = frame.order.first() else { return String::new() };
        frame.rows[id].row.cells.iter().map(|c| char::from_u32(c.codepoint).unwrap_or(' ')).collect::<String>().trim_end_matches([' ', '\0']).to_owned()
    }

    /// The copy's text, its history's too, as plain text.
    #[cfg(test)]
    pub(crate) fn copy_text(&self) -> String {
        self.drawn.borrow().term.format(olo_rex_vt::FormatKind::Plain, false, true).unwrap_or_default()
    }

    /// How many of the copy's top rows the last paint left out above the pane, at its
    /// history's foot.
    #[cfg(test)]
    pub(crate) fn rows_left_out(&self) -> u16 {
        self.foot_left_out.get()
    }

    /// The copy's columns and rows.
    pub(crate) fn copy_size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// The grid that fits the view as it is laid out: what the host's terminal is asked to
    /// be, and what a job's kept output is written at ([`Self::show_built`]); none until
    /// the view has been laid out.
    pub fn grid(&self) -> Option<(u16, u16)> {
        self.view_grid
    }

    /// Where its rows lie in a frame at `scale`, in points from the view's top: the first
    /// row's top (under the band of its standing words, if any), and a row's height
    /// (snapped to the display's pixels, as each is drawn), at its text's size as it is
    /// now. For what is set over its screen to cover whole rows, never part of one (Auto
    /// Approve's countdown), laid out before this view in the same frame: its first, and
    /// the one after the text's size or the scale changes.
    pub fn row_grid(&self, scale: f32) -> (f32, f32) {
        let m = self.metrics_at(scale);
        (BORDER_INSET + self.band(&m) + PADDING.1, m.cell.1)
    }

    /// Its text measured at `scale`, at the size it is now: as measured last while that
    /// is still both, else measured now. The one measuring its frames and
    /// [`row_grid`](Self::row_grid) both go through, so what is set over its rows and the
    /// rows drawn are never measured two ways.
    fn metrics_at(&self, scale: f32) -> Cow<'_, Metrics> {
        match &self.metrics {
            Some(m) if m.scale == scale && m.size == self.look.font_size => Cow::Borrowed(m),
            _ => {
                #[cfg(test)]
                self.measured.set(self.measured.get() + 1);
                Cow::Owned(Metrics::from_settings(scale, &self.look))
            }
        }
    }

    /// A cell's width and height in pixels, as it is drawn, for the host's terminal (what
    /// a program that draws pictures sizes them by).
    pub fn cell_px(&self) -> (u16, u16) {
        match &self.metrics {
            Some(m) => {
                let (w, h) = m.device_cell();
                (w.clamp(1, u32::from(u16::MAX)) as u16, h.clamp(1, u32::from(u16::MAX)) as u16)
            }
            None => (8, 16),
        }
    }

    /// Append live VT bytes from `ServerPush::PtyOutput`.
    pub fn write_vt(&mut self, bytes: &[u8], cx: &mut Cx<Self>) {
        if bytes.is_empty() {
            return;
        }
        // A read can finish a redraw and start the next. Looking at
        // mode 2026 only at paint time misses the completed screen.
        // Split at most once, and let Ghostty decide whether the byte
        // actually sets the mode (it could be text in a control string).
        let mut started = false;
        if let Some(i) = sync_start(bytes) {
            let term = &mut self.drawn.get_mut().term;
            term.vt_write(&bytes[..i]);
            let held = term.dec_mode(2026);
            term.vt_write(&bytes[i..=i]);
            if !held && term.dec_mode(2026) {
                // The render state owns its packed cells. Save them now,
                // before more output arrives, but expand only what we paint.
                let Drawn { term, render, .. } = self.drawn.get_mut();
                let images = render.image_placements_generation();
                self.staged = render.update(term).is_ok();
                if self.staged && images != render.image_placements_generation() {
                    // A later write can delete a Kitty image from the VT.
                    self.capture(true, cx);
                }
                self.updating_since = Some(self.redraw_now());
                started = true;
            }
            self.drawn.get_mut().term.vt_write(&bytes[i + 1..]);
        } else {
            self.drawn.get_mut().term.vt_write(bytes);
        }
        if self.selected.get() {
            self.selection_changed();
        }
        if let Some(since) = self.updating_since {
            if !self.drawn.get_mut().term.dec_mode(2026) {
                self.updating_since = None;
            } else if !started && self.redraw_now().saturating_duration_since(since) < UPDATE_LIMIT {
                // The first write already asked for a paint and a deadline.
                return;
            }
        }
        cx.invalidate_at_frame();
    }

    /// The caret's row of the frame as last captured, for predictions: none while the
    /// pane looks back at what scrolled away (nothing typed is seen go in there).
    fn caret_screen(&self) -> Option<predict::Screen> {
        let drawn = self.drawn.borrow();
        if !drawn.term.is_viewport_at_bottom() {
            return None;
        }
        predict::screen_of(&drawn.frame, drawn.term.active_screen() == ScreenKind::Alternate)
    }

    /// What is typed, to the host: told to the predictions first (a letter that can be
    /// drawn at once is), then sent, with its number.
    fn send_bytes(&mut self, bytes: Vec<u8>, cx: &mut Cx<Self>) {
        self.send_typed(bytes, None, cx);
    }

    /// [`Self::send_bytes`], with the key the bytes are for, if they are a key's.
    fn send_typed(&mut self, bytes: Vec<u8>, key: Option<olo_armada_proto::PtyKey>, cx: &mut Cx<Self>) {
        if bytes.is_empty() || !self.may_send(Sent::Typed) {
            return;
        }
        // (Typing is at the live end: the view goes back to it.)
        {
            let mut drawn = self.drawn.borrow_mut();
            if !drawn.term.is_viewport_at_bottom() {
                let _ = drawn.term.scroll_to_bottom();
            }
        }
        let screen = self.caret_screen();
        let (seq, changed) = self.predict.typed(&bytes, screen.as_ref(), Instant::now());
        if changed {
            cx.invalidate();
        }
        match (key, self.on_key.clone(), self.on_input.clone()) {
            (Some(key), Some(cb), _) => cb(bytes, key, seq, cx),
            (_, _, Some(cb)) => cb(bytes, seq, cx),
            _ => {}
        }
    }

    /// What was typed up to `seq` leaves for the host now (an echo can't be back sooner
    /// than a round trip from this).
    pub fn typing_went(&mut self, seq: u64, cx: &mut Cx<Self>) {
        let now = Instant::now();
        self.predict.went(seq, now);
        self.wake_at(self.predict.stall_changes(now), cx);
    }

    /// The host has taken what was typed up to `seq`: what it then doesn't echo in time
    /// is given up.
    pub fn typing_answered(&mut self, seq: u64, cx: &mut Cx<Self>) {
        let now = Instant::now();
        let seen = self.predict.answered(seq, now);
        let (next, changed) = self.predict.tick(now);
        self.wake_at(next, cx);
        if seen || changed {
            cx.invalidate();
        }
    }

    /// The predictions are looked at again at `at` (the earlier, where one is waited for).
    fn wake_at(&mut self, at: Option<Instant>, cx: &mut Cx<Self>) {
        let Some(at) = at else { return };
        if let Some((due, timer)) = self.wake {
            if due <= at && due > Instant::now() {
                return;
            }
            cx.cancel(timer);
        }
        let timer = cx.after_do(at.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)), |this: &mut Self, cx| {
            this.wake = None;
            this.message(TermMsg::Wake, cx);
        });
        self.wake = Some((at, timer));
    }

    /// A key pressed in the terminal: whose it is, as in Olo Terminal and Olo Rex Client
    /// (by the keyboard profile: Olo Agent Armada is one of Olo's terminals to the
    /// keyboard, `app_keys::OLO_TERMINALS`, so app_server brings the command key's chords
    /// here with a Shift, ⌘C as Ctrl+Shift+C, and a Control pressed as itself is the
    /// program's):
    /// 1. the command key with a key of the window's menus (Copy, Paste, New Terminal,
    ///    Close): the app's, left to the menu bar, by the menus as they are this instant,
    ///    so ⌘C with nothing selected goes on to the program, as an interrupt;
    /// 2. Shift with Page Up, Page Down, Home and End: the history;
    /// 3. the program's: the command key's as Control's (⌘R searches a shell's history
    ///    as Ctrl+R does), without the Shift the command key brings.
    ///
    /// (The terminal took ⌘C and ⌘V by the Super key, which reaches an app as the
    /// command key's Control, and Ctrl+Shift+C and V, which no profile's Copy and Paste
    /// are on a Mac: ⌘C went to the program as Ctrl+C. Ben,
    /// 2026-12-05, "super+c and super+v must work properly to copy/paste all the kb
    /// shortcuts should work the same as they do in the rex terminal and the olo
    /// terminal".)
    /// The keyboard to the terminal (once it is shown, if it isn't yet).
    pub fn take_keyboard(&self, cx: &mut Cx<Self>) {
        self.focus.focus(cx);
    }

    /// The keyboard to the terminal if nothing in the window has it (nor has asked for
    /// it) by the time it is shown: at a connection, and once a sheet is put away.
    pub fn take_keyboard_if_none(&self, cx: &mut Cx<Self>) {
        self.focus.focus_if_none(cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Cx<Self>) {
        let keys = &event.keystroke;
        // A key kept down after the command key's chord it began was let go (⌘V, then V
        // held): its repeats are the chord's still, and nothing for the program.
        if event.is_held && self.command_chord.as_deref() == Some(keys.key.as_str()) {
            cx.stop_propagation();
            return;
        }
        if !event.is_held {
            self.command_chord = None;
        }
        // The command key: with a Mac's keys the right Ctrl, as app_server sends ⌘; with
        // others Ctrl itself.
        let command = keys.modifiers.control && (olo_kit::right_control_held() || !olo_kit_base::keys::command_key());
        if command && olo_kit::menu::shortcut_command(cx, keys).is_some() {
            self.command_chord = Some(keys.key.clone());
            return;
        }
        // The window captures these first. A focused terminal must
        // also leave them to the window when the menu item is disabled.
        if crate::navigation::chord(keys).is_some() {
            self.command_chord = Some(keys.key.clone());
            return;
        }
        self.take_size_back(cx);
        // The window's tab keys (Ctrl+Tab, Ctrl+Page Up/Down) are the window's, to go to
        // another tab; Tab alone is the program's. (Sent to the program, Ctrl+Tab never
        // reached the tabs from the terminal.)
        if olo_kit::tab_step(keys) != 0 {
            return;
        }
        if keys.modifiers.shift && !keys.modifiers.control && !keys.modifiers.alt && !keys.modifiers.platform {
            let rows = self.rows.max(1) as isize;
            let scrolled = {
                let term = &mut self.drawn.borrow_mut().term;
                match keys.key.as_str() {
                    "pageup" => Some(term.scroll_delta(-rows)),
                    "pagedown" => Some(term.scroll_delta(rows)),
                    "home" => Some(term.scroll_to_top()),
                    "end" => Some(term.scroll_to_bottom()),
                    _ => None,
                }
            };
            if scrolled.is_some() {
                cx.invalidate();
                cx.stop_propagation();
                return;
            }
        }
        let mut key = term_keys::Key::of(keys);
        if command {
            key.shift = false;
        }
        // (The cursor keys as the program asked for them: DECCKM, which vim, less and the
        // like set. Left off, their arrows were another program's.)
        let modes = {
            let drawn = self.drawn.borrow();
            term_keys::Modes { app_cursor: drawn.term.dec_mode(1), kitty: drawn.term.kitty_keyboard_flags() != 0 }
        };
        if let Some(bytes) = term_keys::bytes(key, modes) {
            if self.may_send(Sent::Typed) {
                // (A key the kitty keyboard protocol says more of than these bytes, under any
                // flags a program may push: named beside them, for the host's terminal to
                // put as its program asked, by the flags as they stand there.)
                let named = term_keys::kitty_encodes(key, KITTY_ANY).then(|| olo_armada_proto::PtyKey {
                    at: 0,
                    len: bytes.len() as u32,
                    key: key.name.to_owned(),
                    shift: key.shift,
                    ctrl: key.ctrl,
                    alt: key.alt,
                    repeat: event.is_held,
                    text: keys.key_char.clone().filter(|t| t.len() <= olo_armada_proto::PTY_KEY_TEXT_MOST && !t.chars().any(char::is_control)).unwrap_or_default(),
                });
                self.send_typed(bytes, named, cx);
            } else {
                // (Escape, and Ctrl+C as the program's: what stops a program's turn.)
                let stops = keys.key == "escape" || (key.ctrl && !command && keys.key == "c");
                self.refused_key(stops, cx);
            }
            cx.stop_propagation();
        }
    }

    /// What is selected, to the clipboard.
    pub fn copy(&mut self, _cx: &mut Cx<Self>) {
        let text = self.drawn.borrow().term.selection_text().ok().flatten();
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(text));
        }
    }

    /// The clipboard's text, typed in (as the program asked a paste to be told: between
    /// its marks, mode 2004, so that a shell doesn't run what was pasted line by line).
    pub fn paste(&mut self, cx: &mut Cx<Self>) {
        // (Files copied, or a picture: the window's, put on the host and their paths typed.)
        if let Some(files) = self.on_files.clone().filter(|_| crate::transfers::offers_files()) {
            files(None, cx);
            return;
        }
        let to = cx.messenger();
        olo_kit::clipboard::paste_item(move |item| {
            if let Some(text) = item.and_then(|i| i.text()).filter(|t| !t.is_empty()) {
                to.send(TermMsg::Paste(text));
            }
        });
    }

    /// `text` typed in as a paste is (the paths of files put on the host).
    pub fn paste_text(&mut self, text: String, cx: &mut Cx<Self>) {
        self.message(TermMsg::Paste(text), cx);
    }

    pub fn has_selection(&self) -> bool {
        self.drawn.borrow().term.has_selection()
    }

    /// Whether something is selected, kept as it changes: for the window's menus, which
    /// can't ask this view while it is in use.
    pub fn selection_flag(&self) -> Rc<Cell<bool>> {
        self.selected.clone()
    }

    /// The selection may have changed: the flag says it as it is.
    fn selection_changed(&self) {
        self.selected.set(self.has_selection());
    }

    pub fn select_all(&mut self, cx: &mut Cx<Self>) {
        let _ = self.drawn.borrow_mut().term.select_all();
        self.selection_changed();
        cx.invalidate();
    }

    /// The cell under `at`, as the pane was last drawn.
    fn cell_at(&self, at: olo_kit::Point<Pixels>) -> Option<(u16, u16)> {
        let metrics = self.metrics.as_ref()?;
        Some(metrics.cell_at(self.visual.bounds.get(), PADDING, at, self.visual.shift.get()))
    }

    /// A press, a release or a move of the mouse told to the program, where it asked for
    /// the mouse (`sent`: the wheel's or the buttons'): the bytes sent, or false.
    fn report(&mut self, action: MouseAction, button: Option<VtButton>, mods: &olo_kit::Modifiers, cell: (u16, u16), sent: Sent, cx: &mut Cx<Self>) -> bool {
        let bytes = {
            let mut drawn = self.drawn.borrow_mut();
            let Drawn { term, mouse, mouse_held, .. } = &mut *drawn;
            let bytes = mouse::report(mouse, mouse_held, term, action, button, mouse::key_mods(mods), cell);
            // (A press that is the program's lets go of what was selected: what it shows
            // may move under it.)
            if bytes.is_some() && action == MouseAction::Press && term.has_selection() {
                let _ = term.clear_selection();
            }
            bytes
        };
        self.selection_changed();
        match bytes {
            Some(bytes) => {
                if let Some(cb) = self.on_input.clone().filter(|_| self.may_send(sent)) {
                    // (Not typing: nothing of it is predicted, and it has no number.)
                    cb(bytes, 0, cx);
                }
                cx.invalidate();
                true
            }
            None => false,
        }
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, cx: &mut Cx<Self>) {
        self.focus.focus(cx);
        // (On the band of its standing words: no cell of the screen is there.)
        let on_band = self.laid.zip(self.metrics.as_ref()).is_some_and(|(b, m)| f32::from(e.position.y - b.top()) < BORDER_INSET + self.band(m));
        self.take_size_back(cx);
        if on_band {
            cx.stop_propagation();
            return;
        }
        // (With the key that opens links, a click on one opens it, and is nobody else's.)
        if olo_kit::keys::opens_links(&e.modifiers) && self.click_link(e.position, cx) {
            cx.stop_propagation();
            return;
        }
        let Some((col, row)) = self.cell_at(e.position) else { return };
        // (Locked, or a fork's, a press is never the program's: it selects, as with Shift.)
        if !e.modifiers.shift && self.may_send(Sent::Mouse) && self.report(MouseAction::Press, Some(VtButton::Left), &e.modifiers, (col, row), Sent::Mouse, cx) {
            self.visual.drag_anchor.set(None);
            self.visual.reported_at.set(Some((col, row)));
            return;
        }
        {
            let mut drawn = self.drawn.borrow_mut();
            if e.click_count == 2 {
                let _ = drawn.term.select_word_at_viewport(col, u32::from(row));
                self.visual.drag_anchor.set(None);
            } else if e.click_count >= 3 {
                let _ = drawn.term.select_line_at_viewport(col, u32::from(row));
                self.visual.drag_anchor.set(None);
            } else {
                let _ = drawn.term.clear_selection();
                self.visual.drag_anchor.set(Some((col, row)));
            }
        }
        self.selection_changed();
        cx.invalidate();
    }

    /// The terminal's own menu, where the secondary button was pressed.
    fn context(&mut self, e: &MouseDownEvent, cx: &mut Cx<Self>) {
        self.focus.focus(cx);
        // (Locked, a paste goes where typing does: the place's field.)
        let pastes = self.may_send(Sent::Typed) || matches!(&self.lock, Lock::Locked(say) if say.redirect == Redirect::Bar);
        // (On a path its text names: shown in a file manager, without the key that opens
        // links.)
        let menu = match self.menu_path(e.position) {
            true => olo_kit::Menu::new("Terminal").item("Show in File Manager", "show-path").separator(),
            false => olo_kit::Menu::new("Terminal"),
        };
        let menu = menu.item("Copy", "copy").enabled(self.has_selection()).item("Paste", "paste").enabled(pastes && self.can_paste()).separator().item("Select All", "select-all");
        let menu = match self.lock {
            Lock::Locked(_) | Lock::Unlocked(_) | Lock::Ended { was_live: true, .. } => self.lock_menu_item(menu.separator(), "toggle-lock"),
            Lock::Open | Lock::Fork | Lock::Ended { was_live: false, .. } => menu,
        };
        let view = cx.view_ref();
        olo_kit::menu::context_menu(cx, menu, e.position, move |command, wcx| view.send(wcx, TermMsg::Command(command.to_owned())));
        cx.stop_propagation();
    }

    fn drag_move(&mut self, e: &MouseMoveEvent, cx: &mut Cx<Self>) {
        let Some(cell) = self.cell_at(e.position) else { return };
        let held = self.drawn.borrow().mouse_held;
        if held.is_some() {
            if self.visual.reported_at.get() != Some(cell) && self.report(MouseAction::Motion, held, &e.modifiers, cell, Sent::Mouse, cx) {
                self.visual.reported_at.set(Some(cell));
            }
            return;
        }
        if e.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some((from_col, from_row)) = self.visual.drag_anchor.get() else { return };
        let _ = self.drawn.borrow_mut().term.set_viewport_selection((from_col, u32::from(from_row)), (cell.0, u32::from(cell.1)), e.modifiers.alt);
        self.selection_changed();
        cx.invalidate();
    }

    fn mouse_up(&mut self, e: &MouseUpEvent, cx: &mut Cx<Self>) {
        let held = self.drawn.borrow().mouse_held;
        if held.is_some()
            && let Some(cell) = self.cell_at(e.position)
        {
            self.report(MouseAction::Release, held, &e.modifiers, cell, Sent::Mouse, cx);
        }
        self.visual.drag_anchor.set(None);
    }

    fn wheel(&mut self, e: &ScrollWheelEvent, cx: &mut Cx<Self>) {
        let Some(metrics) = self.metrics.clone() else { return };
        let ch = metrics.cell.1;
        let delta = f32::from(e.delta.pixel_delta(px(ch)).y);
        // Where a local terminal sends it: the history; the program that has the mouse;
        // arrows for a pager or an editor on the alternate screen that asked for them.
        let (goes, app_cursor) = {
            let drawn = self.drawn.borrow();
            let alternate = drawn.term.active_screen() == ScreenKind::Alternate;
            (mouse::wheel_goes(drawn.term.mouse_tracking(), e.modifiers.shift, alternate, drawn.term.dec_mode(1007)), drawn.term.dec_mode(1))
        };
        if goes == Wheel::Scrollback {
            self.visual.scroll_smooth(delta, ch, &mut self.drawn.borrow_mut().term);
            cx.invalidate();
            cx.stop_propagation();
            return;
        }
        let lines = self.visual.wheel_lines(delta, ch);
        if lines == 0 {
            return;
        }
        match goes {
            Wheel::Report => {
                let Some(cell) = self.cell_at(e.position) else { return };
                let button = if lines > 0 { VtButton::Four } else { VtButton::Five };
                for _ in 0..lines.unsigned_abs() {
                    self.report(MouseAction::Press, Some(button), &e.modifiers, cell, Sent::Wheel, cx);
                }
            }
            // (Keys: recalled history into an input, moved a chooser's mark, in a terminal
            // that said it was locked.)
            Wheel::Arrows => {
                if let Some(cb) = self.on_input.clone().filter(|_| self.may_send(Sent::Typed)) {
                    cb(mouse::arrows(lines > 0, lines.unsigned_abs(), app_cursor), 0, cx);
                }
            }
            Wheel::Scrollback | Wheel::Nothing => {}
        }
        cx.stop_propagation();
    }

    /// The grid that fits where the view is laid out, at the text's size: the terminal
    /// here is made that, and the host's told.
    fn fit(&mut self, cx: &mut Cx<Self>) {
        let (Some(bounds), Some(metrics)) = (self.laid, self.metrics.clone()) else { return };
        let (w, h) = (f32::from(bounds.size.width) - 2.0 * BORDER_INSET, f32::from(bounds.size.height) - 2.0 * BORDER_INSET);
        if w < 24.0 || h < 16.0 {
            return;
        }
        let (cols, rows) = metrics.grid_size(w, h, PADDING);
        self.view_grid = Some((cols, rows));
        // Measure before rounding to whole rows. Using the current PTY
        // height would mistake a taller window's grid for our own.
        self.wanted_grid = if self.draft_height > 0.0 { Some(metrics.grid_size(w, h + self.draft_height, PADDING)) } else { self.view_grid };
        // (Following the host, its size is asked, and the copy made it as the host is.)
        if self.follows_host {
            self.tell_size(cx);
            return;
        }
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        (self.cols, self.rows) = (cols, rows);
        let (cw, ch) = metrics.device_cell();
        let _ = self.drawn.borrow_mut().term.resize(cols, rows, cw, ch);
        cx.invalidate();
        if let Some(cb) = self.on_resize.clone().filter(|_| !self.blank) {
            cb(cols, rows, cx);
        }
    }

    fn redraw_now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.redraw_time {
            return now;
        }
        Instant::now()
    }

    /// Before a paint: the colours and the text's size as they are now, the frame
    /// captured, and what the predictions draw over it.
    fn prepare(&mut self, cx: &mut Cx<Self>) {
        // The colours: the person's choice of Olo's themes, for the look as it is now.
        let theme = themes::resolve_theme(&self.look, &theme::palette());
        if self.theme.as_ref() != Some(&theme) {
            let _ = self.drawn.borrow_mut().term.apply_theme(&theme);
            if let Some(cb) = self.on_colors.clone() {
                cb(&theme, cx);
            }
            self.theme = Some(theme);
        }
        // The text's size, at this screen's scale; the grid follows it.
        if let Cow::Owned(measured) = self.metrics_at(cx.scale_factor()) {
            self.metrics = Some(measured);
            self.fit(cx);
            cx.emit(TerminalEvent::RowsChanged);
        }
        // (The band of its standing words come, gone or of another height: its rows moved.)
        let band = self.metrics.as_ref().map_or(0.0, |m| self.band(m));
        if band != self.band_was {
            self.band_was = band;
            cx.emit(TerminalEvent::RowsChanged);
        }
        // In the middle of a program's update of its screen (synchronized output, DEC
        // mode 2026) what the terminal holds is a piece of a frame: the last whole one
        // goes on being shown, for a second at most.
        let now = self.redraw_now();
        let held = if self.drawn.borrow().term.dec_mode(2026) {
            let since = *self.updating_since.get_or_insert(now);
            UPDATE_LIMIT.checked_sub(now.saturating_duration_since(since)).filter(|left| !left.is_zero())
        } else {
            self.updating_since = None;
            None
        };
        if held.is_none() || self.staged {
            self.capture(held.is_some(), cx);
        }
        let mut wake = held.map(|left| now + left);
        #[cfg(test)]
        if self.redraw_time.is_some() {
            // The test delivers the wake when it advances the clock.
            wake = None;
        }
        // What was typed here and is drawn ahead of the host's echo: shown this frame.
        self.overlay = if self.predict.wants_frames() {
            if held.is_none() {
                let screen = self.caret_screen();
                self.predict.frame(screen.as_ref(), now);
            }
            let (next, _) = self.predict.tick(now);
            let next = next.into_iter().chain(self.predict.stall_changes(now)).min();
            wake = wake.into_iter().chain(next).min();
            self.predict.overlay()
        } else {
            None
        };
        if self.wake.is_some_and(|(due, _)| Some(due) != wake)
            && let Some((_, timer)) = self.wake.take()
        {
            cx.cancel(timer);
        }
        self.wake_at(wake, cx);
    }

    fn capture(&mut self, held: bool, cx: &mut Cx<Self>) {
        let Drawn { term, render, frame, .. } = self.drawn.get_mut();
        let mut read = |frame: &mut Frame| {
            if !self.staged {
                return frame.capture(render, term);
            }
            if !held {
                // The update finished before the next paint.
                render.update(term)?;
            }
            frame.capture_updated(render)
        };
        // A new terminal owns new rows and image IDs. Publish them together
        // only after the first successful capture of the replacement.
        let missing = if self.held_from_previous {
            let mut fresh = Frame::new();
            let Ok(missing) = read(&mut fresh) else { return };
            *frame = fresh;
            self.held_from_previous = false;
            missing
        } else {
            let Ok(missing) = read(frame) else { return };
            missing
        };
        self.staged = false;
        let owner = frame.owner;
        for key in missing {
            let Some(decoded) = term.kitty_image_rgba(key.0).filter(|d| d.generation == key.1) else { continue };
            cx.work(move || terminal_pane::rgba_to_render_image(&decoded.rgba, decoded.width, decoded.height), move |image| TermMsg::Picture(owner, key, image));
        }
    }
}

const UPDATE_LIMIT: Duration = Duration::from_secs(1);

/// Find a possible final DECSET 2026, including a parameter list split
/// across reads. This is only a hint for where to split the write. The
/// terminal interprets every byte, including incomplete UTF-8 and escapes.
fn sync_start(bytes: &[u8]) -> Option<usize> {
    let suffix = matches!(bytes.first(), Some(b'h' | b'0'..=b'9' | b';'));
    if !bytes.contains(&b'h') || (!suffix && !bytes.contains(&b'?')) {
        return None;
    }
    let mut start = None;
    for (i, &byte) in bytes.iter().enumerate().rev() {
        if !matches!(byte, b'h' | b'l') {
            continue;
        }
        let from = bytes[..i].iter().rposition(|b| !b.is_ascii_digit() && *b != b';');
        if let Some(j) = from {
            // A printed "?2026h" in text or a title is ordinary data.
            // Accept a partial CSI prefix only at the start of a read.
            if bytes[j] != b'?' || !b"\x1b[".ends_with(&bytes[j.saturating_sub(2)..j]) {
                continue;
            }
            if j < 2 && start.is_some() {
                break;
            }
            let mut params = bytes[j + 1..i].split(|&b| b == b';');
            if !params.any(|p| p.strip_suffix(b"2026").is_some_and(|zeros| zeros.iter().all(|&b| b == b'0'))) {
                continue;
            }
        } else if start.is_some() {
            // A bare suffix could finish a split command. Never let
            // that guess displace a complete prefix later in the read.
            break;
        }
        if byte == b'l' {
            break;
        }
        // Repeating DECSET while held does not begin another frame.
        start = Some(i);
    }
    start
}

/// The rows of the frame's screen in use: its cursor's (none out of view), and the lowest
/// of it and the last with anything written on it (a character, or a colour behind it);
/// none for a blank screen with its cursor out of view. (From the foot up: a screen
/// written to its end is known by its last row.)
fn rows_in_use(frame: &Frame) -> (Option<u16>, Option<u16>) {
    let cursor = frame.header.as_ref().and_then(|(_, c)| c.viewport_pos).map(|(_, y)| y);
    let written = frame
        .order
        .iter()
        .rev()
        .filter_map(|id| frame.rows.get(id))
        .find(|r| r.row.cells.iter().any(|c| !matches!(c.codepoint, 0 | 0x20) || c.bg.is_some()))
        .and_then(|r| u16::try_from(r.row.viewport_y).ok());
    (cursor, cursor.max(written))
}

impl TextInput for TerminalView {
    fn insert_text(&mut self, text: &str, cx: &mut Cx<Self>) {
        if self.may_send(Sent::Typed) {
            self.send_bytes(text.as_bytes().to_vec(), cx);
        } else {
            self.refused_text(text.to_owned(), cx);
        }
    }

    fn set_marked_text(&mut self, _text: &str, _cx: &mut Cx<Self>) {}
    fn unmark_text(&mut self, _cx: &mut Cx<Self>) {}
    fn delete_marked_text(&mut self, _cx: &mut Cx<Self>) {}
}

impl View for TerminalView {
    type Message = TermMsg;

    fn message(&mut self, msg: TermMsg, cx: &mut Cx<Self>) {
        match msg {
            TermMsg::Laid(bounds) => {
                self.laid = Some(bounds);
                self.fit(cx);
            }
            TermMsg::Wake => {
                let (next, changed) = self.predict.tick(Instant::now());
                self.wake_at(next, cx);
                // (Drawn again all the same where a frame was being held back.)
                if changed || self.updating_since.is_some() {
                    cx.invalidate();
                }
            }
            // (Locked, to the place's field as typing goes: dropped, ⌘V did nothing.)
            TermMsg::Paste(text) if !self.may_send(Sent::Typed) => self.refused_text(text, cx),
            // (As libghostty puts a paste, Olo Rex Client's too: between the program's marks
            // where it asked for them, with nothing in it that could end them early or be
            // taken for keys, its lines as Returns otherwise.)
            TermMsg::Paste(text) => {
                let bracketed = self.drawn.borrow().term.bracketed_paste_mode();
                match olo_rex_vt::encode_paste(&text, bracketed) {
                    Ok(bytes) => self.send_bytes(bytes, cx),
                    Err(_) => self.show_notice(olo_kit::tr!("Not pasted: it’s more than a terminal takes at once ({}).", olo_kit_base::files::format_size(text.len() as u64)), cx),
                }
            }
            TermMsg::Command(command) => match command.as_str() {
                "copy" => self.copy(cx),
                "paste" => self.paste(cx),
                "select-all" => self.select_all(cx),
                "show-path" => self.show_menu_path(cx),
                "toggle-lock" => self.toggle_lock(cx),
                "unlocked" if matches!(&self.lock, Lock::Locked(say) if say.redirect == Redirect::None) => self.unlock(cx),
                _ => {}
            },
            TermMsg::ScrollTo(to) => self.scroll_to(to, cx),
            TermMsg::Opened(None) => {}
            TermMsg::Opened(Some(why)) => self.link_not_opened(why, cx),
            TermMsg::Picture(owner, key, image) => {
                let mut drawn = self.drawn.borrow_mut();
                if drawn.frame.owner == owner
                    && let Some(slot) = drawn.frame.textures.get_mut(&key)
                {
                    *slot = image;
                    drop(drawn);
                    cx.invalidate();
                }
            }
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        self.prepare(cx);
        let focus = self.focus.clone();
        let focused = self.focus.is_focused(cx);
        let laid = cx.msg_with(|b: &Bounds<Pixels>| TermMsg::Laid(*b));
        let bar = self.scroll_bar(cx);
        div()
            .id("armada-terminal")
            .track_focus(&focus)
            .size_full()
            .relative()
            .on_mouse_move(cx.listener(Self::pointer_moved))
            .on_modifiers_changed(cx.listener(Self::link_key))
            .on_hover(cx.listener(Self::pointer_left))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::context))
            .on_drag_move(cx.listener(Self::drag_move))
            .on_window_mouse_up(cx.listener(Self::mouse_up))
            .on_scroll_wheel(cx.listener(Self::wheel))
            .on_key_down(cx.listener(Self::key_down))
            .on_text_input(cx.text_input())
            // (Keys repeat in a terminal, and no accents show: `TextPurpose`.)
            .text_purpose(olo_kit::TextPurpose::Terminal)
            .on_drop(cx.listener(|this: &mut Self, paths: &olo_kit::ExternalPaths, cx| {
                if let Some(files) = this.on_files.clone() {
                    files(Some(paths.paths().to_vec()), cx);
                }
            }))
            .child(
                cx.canvas(move |this, g, b| {
                    if this.allow_debug_dump {
                        this.dump();
                    }
                    let (Some(theme), Some(metrics)) = (&this.theme, &this.metrics) else { return };
                    let inner = style::inset(g, b, BORDER_INSET);
                    let (copy, whole) = this.copy_rect(inner, metrics);
                    let band = this.band(metrics);
                    // (The screen's place: the pane under the band of its standing words.)
                    let screen = Bounds { origin: olo_kit::point(inner.origin.x, inner.origin.y + px(band)), size: olo_kit::size(inner.size.width, inner.size.height - px(band)) };
                    g.with_content_mask(Some(olo_kit::ContentMask { bounds: screen }), |g| {
                        let hover = this.visual.hover.borrow().clone();
                        let mut drawn = this.drawn.borrow_mut();
                        let Drawn { term, frame, .. } = &mut *drawn;
                        if !this.cursor_shown
                            && let Some((_, cursor)) = &mut frame.header
                        {
                            cursor.visible = false;
                        }
                        terminal_pane::paint_pane(
                            g,
                            copy,
                            PanePaintArgs {
                                term,
                                frame,
                                theme,
                                metrics,
                                focused,
                                window_active: true,
                                copy_mode: None,
                                search_matches: &[],
                                hover_link: hover.as_ref(),
                                preedit: None,
                                predicted: this.overlay.as_ref(),
                            },
                            &this.visual,
                        );
                        // (Rows of the copy beyond the pane's, above it or under it: the padding
                        // painted again in the colour the pane gave it, so no row shows a part
                        // of itself there. A row cut along the pane's top showed over a box in
                        // a third, and along its foot scrolled back, ARMADA-HOST-4 C.)
                        let bg = || themes::hsla(frame.header.as_ref().map_or(theme.background, |(colors, _)| colors.background));
                        if copy.top() < screen.top() {
                            g.paint_quad(olo_kit::fill(Bounds { origin: screen.origin, size: olo_kit::size(screen.size.width, px(PADDING.1)) }, bg()));
                        }
                        if let Some(whole) = whole.map(|w| screen.top() + px(w)).filter(|w| *w < screen.bottom()) {
                            g.paint_quad(olo_kit::fill(Bounds { origin: olo_kit::point(screen.left(), whole), size: olo_kit::size(screen.size.width, screen.bottom() - whole) }, bg()));
                        }
                    });
                    // (An I-beam, or a hand over a link while the key that opens it is held.)
                    this.paint_link(g, inner);
                    // (In a sunken well, as every list and field of the window is.)
                    style::sunken(g, b, &theme::palette(), focused);
                    let standing = this.standing().map(|words| (paint_band(g, inner, band, &words), words));
                    let said = this.said();
                    if let Some(said) = &said {
                        paint_notice(g, screen, said);
                    }
                    // (Agents read whether it is locked as people see it: its name says so.)
                    let name = match this.lock {
                        Lock::Locked(_) => "Terminal (locked)",
                        Lock::Ended { .. } => "Terminal (nothing reads what is typed)",
                        _ => "Terminal",
                    };
                    g.agent(agent::Node { role: "Terminal", name: Some(name.into()), bounds: b, focused, enabled: true, clickable: false, ..Default::default() });
                    if let Some((bounds, words)) = standing {
                        g.agent(agent::Node { role: "Label", name: Some(words.into()), bounds, enabled: true, ..Default::default() });
                    }
                    if let Some(said) = said {
                        g.agent(agent::Node { role: "Label", name: Some(said.into()), bounds: screen, enabled: true, ..Default::default() });
                    }
                })
                .on_bounds_changed(laid)
                .size_full(),
            )
            .child(bar)
    }
}

/// The standing words, in the band of rows the pane lends them at its top (`height`): the
/// window's own panel across its width, a line under it, as the head of a list is: its
/// bounds, for agents to read. (A tip's colour across the pane was a khaki strip in dark.)
fn paint_band(g: &mut olo_kit::Painter, inner: Bounds<Pixels>, height: f32, words: &str) -> Bounds<Pixels> {
    let p = theme::palette();
    let font = style::ui_font(olo_kit::FontWeight::NORMAL);
    // (Its words start where the screen's first column does.)
    let pad = PADDING.0;
    let r = style::snap(g, Bounds { origin: inner.origin, size: olo_kit::size(inner.size.width, px(height)) });
    style::fill_rect(g, r, style::c(p.panel_background));
    style::hline_above(g, r.left(), r.right(), r.bottom(), style::shade(&p, p.panel_background, 1.3));
    style::label_fit(g, r.left() + px(pad), r.center().y, style::Align::Left, words.to_owned(), style::PLAIN_SIZE, font, style::c(p.panel_text), r.size.width - px(2.0 * pad));
    r
}

/// A refused key's notice, as a tip is drawn, in the terminal's top right corner (its last
/// rows are where a program's input box is).
fn paint_notice(g: &mut olo_kit::Painter, inner: Bounds<Pixels>, said: &str) {
    let p = theme::palette();
    let font = style::ui_font(olo_kit::FontWeight::NORMAL);
    let pad = olo_kit::metrics::TIGHT + 2.0;
    let most = (f32::from(inner.size.width) - 2.0 * olo_kit::metrics::TIGHT).max(40.0);
    // (Measured as `label_fit` measures it, at the painter's scale: measured at none, it was
    // a few pixels short at 1.5×, and the words were cut. A point more than it needs, as the
    // box is snapped to device pixels, which took up to one off it, and cut them again.)
    let run = olo_kit::TextRun { len: said.len(), font: font.clone(), color: olo_kit::Hsla::default(), background_color: None, underline: None, strikethrough: None, size: None };
    let tw = f32::from(g.text_system().shape_line(said.to_owned().into(), px(style::PLAIN_SIZE), &[run], None).width);
    let w = ((tw + 2.0 * pad).ceil() + 1.0).min(most);
    let h = olo_kit::metrics::CONTROL_HEIGHT;
    let at = olo_kit::point(inner.right() - px(olo_kit::metrics::TIGHT + w), inner.top() + px(olo_kit::metrics::TIGHT));
    let r = style::snap(g, Bounds { origin: at, size: olo_kit::size(px(w), px(h)) });
    style::fill_rect(g, r, style::c(p.tooltip_background));
    style::frame_rect(g, r, style::shade(&p, p.tooltip_background, 1.4));
    style::label_fit(g, r.left() + px(pad), r.center().y, style::Align::Left, said.to_owned(), style::PLAIN_SIZE, font, style::c(p.tooltip_text), r.size.width - px(2.0 * pad));
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_kit::{Child, Keystroke, WindowHandle, WindowOptions};
    use std::sync::{Mutex, mpsc};

    const WAIT: Duration = Duration::from_secs(10);

    /// A place for the terminal, as the app's Agent tab is: what it redirects is kept.
    struct Place {
        term: Child<TerminalView>,
    }

    impl View for Place {
        type Message = ();
        fn body(&mut self, _cx: &mut Cx<Self>) -> Element {
            div().size_full().child(&self.term)
        }
    }

    fn ask<R: Send + 'static>(window: &WindowHandle<Place>, f: impl FnOnce(&mut TerminalView, &mut Cx<TerminalView>) -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        window.update(move |place, cx| {
            let answer = place.term.update(cx, f);
            cx.after_flush(move |_| {
                let _ = tx.send(answer);
            });
        });
        rx.recv_timeout(WAIT).expect("the window's looper answers")
    }

    fn say() -> LockSay {
        LockSay {
            title: "Olo Agent Armada".into(),
            ask: "Unlock builder’s terminal?".into(),
            means: String::new(),
            unlock: "Unlock Terminal".into(),
            notice: "Locked".into(),
            interrupt: Some("Locked: Agent ▸ Interrupt".into()),
            redirect: Redirect::Bar,
        }
    }

    /// Locked, an agent's terminal gives its program nothing typed, pasted or pressed in
    /// it (what is typed or pasted goes to the place's own field instead), but still the
    /// wheel where the program asked to have it reported: a person reads back through a
    /// harness's own view without unlocking. Never the wheel as arrows on an alternate
    /// screen that asked for no reports: arrows are keys. Unlocked, typing reaches it
    /// again, and the wheel's arrows.
    #[test]
    fn a_locked_terminal_gives_its_program_the_wheel_alone() {
        let _lint = olo_kit::lint::Lint::new();
        let sent: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let redirected: Arc<Mutex<Vec<String>>> = Arc::default();
        let (to_program, to_field) = (sent.clone(), redirected.clone());
        let window = olo_kit::open_window(WindowOptions::new("Locked", 640.0, 400.0), move |cx| {
            let on_input: OnInput = Rc::new(move |bytes, _, _| to_program.lock().unwrap().push(bytes));
            let term = cx.new_view(|_| TerminalView::new(Some(on_input), None).lockable(say()));
            cx.subscribe(&term, move |_, ev: &TerminalEvent, _| {
                if let TerminalEvent::Redirected(text) = ev {
                    to_field.lock().unwrap().push(text.clone());
                }
            });
            Place { term }
        });
        let taken = || std::mem::take(&mut *sent.lock().unwrap());
        // (The program asks for the mouse, its reports in SGR's form.)
        let at = ask(&window, |t, cx| {
            t.load_content(b"\x1b[?1000h\x1b[?1006h", cx);
            t.visual.bounds.get().center()
        });
        ask(&window, |_, _| ());

        let key =
            |name: &str, control: bool| KeyDownEvent { keystroke: Keystroke { key: name.into(), modifiers: olo_kit::Modifiers { control, ..Default::default() }, key_char: None }, is_held: false };
        let (enter, interrupt) = (key("enter", false), key("c", true));
        ask(&window, move |t, cx| {
            t.insert_text("ls -la", cx);
            t.key_down(&enter, cx);
            t.key_down(&interrupt, cx);
            t.message(TermMsg::Paste("rm -rf build".into()), cx);
            t.mouse_down(&MouseDownEvent { button: MouseButton::Left, position: at, click_count: 1, ..Default::default() }, cx);
        });
        assert_eq!(taken(), Vec::<Vec<u8>>::new(), "a key, a paste or a press reached the program while locked");
        assert_eq!(*redirected.lock().unwrap(), ["ls -la", "rm -rf build"]);

        let wheel = move |lines: f32| ScrollWheelEvent { position: at, delta: olo_kit::ScrollDelta::Lines(olo_kit::point(0.0, lines)), ..Default::default() };
        ask(&window, move |t, cx| t.wheel(&wheel(-3.0), cx));
        let reported = taken().concat();
        assert!(reported.starts_with(b"\x1b[<65;"), "the wheel wasn't reported to the program that asked for it: {:?}", String::from_utf8_lossy(&reported));

        // (A pager's or an editor's alternate screen, the mouse not asked for: the wheel
        // would be arrows, which are keys.)
        ask(&window, |t, cx| t.load_content(b"\x1b[?1049h\x1b[?1007h", cx));
        ask(&window, |_, _| ());
        ask(&window, move |t, cx| t.wheel(&wheel(3.0), cx));
        let arrows = String::from_utf8_lossy(&taken().concat()).into_owned();
        assert!(arrows.is_empty(), "the wheel was arrows, keys, while locked: {arrows:?}");

        ask(&window, |t, cx| {
            t.set_lock(Lock::Unlocked(say()), cx);
            t.insert_text("y", cx);
        });
        assert_eq!(taken(), [b"y".to_vec()], "unlocked, typing didn't reach it");
        ask(&window, move |t, cx| t.wheel(&wheel(3.0), cx));
        let arrows = String::from_utf8_lossy(&taken().concat()).into_owned();
        assert!(arrows.starts_with('\x1b') && (arrows.ends_with('A') || arrows.ends_with('B')), "unlocked, the wheel gave no arrows: {arrows:?}");
        window.close();
    }

    /// A text size Armada's settings keep that Bigger and Smaller Text don't give (written by
    /// hand, or by a build with other bounds) is read as the nearest they give, and the
    /// terminal measures its text once for it, not again at every frame it draws; one that
    /// isn't a number is the default size, and the rest of the file is read, its hosts too.
    /// (Past their bounds, it was drawn at the bound but kept as written, so the measuring
    /// never matched it and was done again at each frame; not a number, the whole file was
    /// unread, the person's hosts gone from Armada, and its next connection wrote them out.)
    #[test]
    fn a_kept_text_size_none_gives_is_read_as_the_nearest_and_measured_once() {
        use olo_rex_term::settings::{SchemeChoice, TEXT_SIZE};
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("text-size-test");
        let kept = dir.join("hosts.json");
        let hosts = r#"[{"id":"build","label":"Sam's build box","address":"sam@build.example"},{"id":"lab","label":"Lab","address":"dana@lab.example"}]"#;
        let (mut got, mut want) = (Vec::new(), Vec::new());
        for (size, read) in [("2", 8.0), ("40", 32.0), ("1e39", 32.0), ("-3", 8.0), ("15", 15.0), ("\"big\"", TEXT_SIZE), ("null", TEXT_SIZE)] {
            std::fs::write(&kept, format!(r#"{{"hosts":{hosts},"active_host_id":"lab","terminal":{{"font_size":{size},"scheme_choice":"Dark"}}}}"#)).unwrap();
            let config = crate::config::load_config_at(&kept);
            let look = config.terminal.clone();
            let window = olo_kit::open_window(WindowOptions::new("Sizes", 640.0, 400.0), move |cx| {
                let term = cx.new_view(move |cx| {
                    let mut term = TerminalView::new(None, None);
                    term.set_look(look, cx);
                    term
                });
                Place { term }
            });
            // (Its first frame drawn; then again and again, nothing changed.)
            ask(&window, |_, _| ());
            let first = ask(&window, |t, _| t.measured.get());
            for _ in 0..5 {
                ask(&window, |_, cx| cx.invalidate());
            }
            let drawn = ask(&window, |t, _| (t.measured.get(), t.metrics.as_ref().map(|m| m.size)));
            window.close();
            let read_as = (config.terminal.font_size, config.terminal.scheme_choice, config.hosts.iter().map(|h| h.label.clone()).collect::<Vec<_>>(), config.active_host_id.clone());
            got.push((size, read_as, (first, drawn)));
            want.push((size, (read, SchemeChoice::Dark, vec!["Sam's build box".to_owned(), "Lab".to_owned()], Some("lab".to_owned())), (1, (1, Some(read)))));
        }
        assert_eq!(
            got, want,
            "each size kept: the size read, the look's scheme, the file's hosts and the one in use; the times its text was measured once drawn, and after five more frames, and the size drawn"
        );
    }
}
