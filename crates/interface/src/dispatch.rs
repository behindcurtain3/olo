//! Input: who gets the pointer and the keyboard.
//!
//! The pointer is over every node that holds it, topmost first, down to
//! the first that takes it all ([`crate::InteractiveElement::occlude`]).
//! Each of those hears what the pointer does, from the top, until one
//! says it goes no further. The keyboard belongs to one node (the
//! focus); a key goes down to it first (`capture_key_down`), then up
//! from it through what holds it.
//!
//! What follows the pointer keeps its state in its node: the pointer
//! coming over a control, or a press on it, draws that control again
//! and nothing else. No view's `body` runs for it.

use std::time::{Duration, Instant};

use smallvec::SmallVec;

use crate::{
    Bounds, ClickEvent, ImeInput, KeyDownEvent, KeyboardButton, KeyboardClickEvent, MouseButton, MouseClickEvent, MouseDownEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollWheelEvent,
    WindowCx,
    element::{Interactivity, Listener},
    tree::{NodeId, NodeKind},
    window::WindowCore,
};

impl WindowCore {
    /// What's under a point: every node that takes the pointer there,
    /// topmost first, down to the first that takes it all.
    fn nodes_at(&self, at: Point<Pixels>) -> Vec<NodeId> {
        let mut found = Vec::new();
        if let Some(root) = self.root {
            let window = Bounds { origin: Point::default(), size: self.size };
            // (What's raised is over the rest: gathered after it.)
            let mut raised = Vec::new();
            self.gather(root, at, window, &mut found, Some(&mut raised));
            for (id, at) in raised {
                self.gather(id, at, window, &mut found, None);
            }
        }
        // (Gathered in painting order: what's painted last is on top.)
        found.reverse();
        if let Some(stop) = found.iter().position(|id| self.nodes[*id].inter.as_ref().is_some_and(|i| i.occlude)) {
            found.truncate(stop + 1);
        }
        found
    }

    fn gather(&self, id: NodeId, at: Point<Pixels>, clip: Bounds<Pixels>, found: &mut Vec<NodeId>, mut raised: Option<&mut Vec<(NodeId, Point<Pixels>)>>) {
        let Some(node) = self.nodes.get(id) else { return };
        if node.style.visibility == crate::Visibility::Hidden || !node.reach.contains(&at) {
            return;
        }
        if node.inter.as_ref().is_some_and(|i| i.raised)
            && let Some(raised) = raised.as_deref_mut()
        {
            raised.push((id, at));
            return;
        }
        if node.bounds.contains(&at)
            && clip.contains(&at)
            && (node.style.mouse_cursor.is_some() || node.inter.as_ref().is_some_and(|i| i.takes_pointer()) || node.notes.as_ref().is_some_and(|n| !n.cursors.is_empty()))
            && !node.inter.as_ref().is_some_and(|i| i.disabled)
        {
            found.push(id);
        }
        if node.children.is_empty() {
            return;
        }
        let inner = match node.style.overflow_mask(node.bounds, self.gfx.rem_size, self.gfx.scale_factor) {
            Some(mask) => clip.intersect(&mask.bounds),
            None => clip,
        };
        if !inner.contains(&at) {
            // (Nothing it holds shows there.)
            return;
        }
        // What it holds is where it's laid out, shown from wherever
        // it's scrolled to: the pointer is over what's that far on.
        let (at, inner) = match &node.scroll {
            Some(handle) => {
                let shown = handle.0.shown.get();
                (crate::point(at.x - shown.x, at.y - shown.y), Bounds { origin: crate::point(crate::px(-1.0e7), crate::px(-1.0e7)), size: crate::size(crate::px(2.0e7), crate::px(2.0e7)) })
            }
            None => (at, inner),
        };
        for child in &node.children {
            self.gather(*child, at, inner, found, raised.as_deref_mut());
        }
    }

    /// A node's look follows how the pointer and keyboard stand to it:
    /// its style if it has one for that, its drawing if it draws by it.
    pub(crate) fn state_changed(&mut self, id: NodeId) {
        let Some(node) = self.nodes.get_mut(id) else { return };
        let Some(inter) = &node.inter else { return };
        let styled = inter.hover_style.is_some() || inter.active_style.is_some() || inter.focus_style.is_some();
        let by_state = inter.paints_by_state;
        if styled {
            let mut style = crate::Style::default();
            use crate::refineable::Refineable as _;
            style.refine(&node.refinement);
            if node.focused
                && let Some(s) = &inter.focus_style
            {
                style.refine(s);
            }
            if node.hovered
                && let Some(s) = &inter.hover_style
            {
                style.refine(s);
            }
            if node.pressed
                && node.hovered
                && let Some(s) = &inter.active_style
            {
                style.refine(s);
            }
            if style != node.style {
                let subtree = style.text != node.style.text || style.opacity != node.style.opacity;
                node.style = style;
                let layout = node.layout;
                let (rem, scale) = (self.gfx.rem_size, self.gfx.scale_factor);
                self.layout.set_style(layout, &self.nodes[id].style, rem, scale);
                if subtree {
                    self.mark_subtree(id, true);
                } else {
                    self.mark_paint(id);
                }
            }
        }
        if by_state {
            self.mark_paint(id);
        }
    }

    /// Everything Tab reaches under a node, in the order it's drawn.
    pub(crate) fn tab_stops(&self, id: NodeId, stops: &mut Vec<NodeId>) {
        let Some(node) = self.nodes.get(id) else { return };
        if node.style.visibility == crate::Visibility::Hidden {
            return;
        }
        if node.inter.as_ref().is_some_and(|i| i.tab_stop && !i.disabled) {
            stops.push(id);
        }
        for child in &node.children {
            self.tab_stops(*child, stops);
        }
    }

    /// Where keys go while nothing has the keyboard: the window's root
    /// and the element its first view shows (which takes the window's
    /// own keys: its menus').
    fn unfocused_path(&self) -> SmallVec<[NodeId; 16]> {
        let mut path: SmallVec<[NodeId; 16]> = SmallVec::new();
        if let Some(root) = self.root {
            path.push(root);
            if let Some(first) = self.nodes.get(root).and_then(|n| n.children.first().copied()) {
                path.push(first);
            }
        }
        path
    }

    /// The path from the window's root down to a node.
    fn path_to(&self, id: NodeId) -> SmallVec<[NodeId; 16]> {
        let mut path: SmallVec<[NodeId; 16]> = SmallVec::new();
        let mut at = Some(id);
        while let Some(id) = at {
            path.push(id);
            at = self.nodes.get(id).and_then(|n| n.parent);
        }
        path.reverse();
        path
    }
}

/// What a press on a guarded element (`InteractiveElement::guards_clicks`)
/// is checked against: when and where the last click was let go (or the
/// window opened under the pointer) and what was under the pointer then.
pub(crate) struct ClickGuard {
    pub(crate) at: Instant,
    pub(crate) position: Point<Pixels>,
    pub(crate) under: Vec<NodeId>,
}

/// How long after a click (or a window's opening) a guarded element that
/// wasn't under the pointer then isn't pressed where the click was.
pub(crate) const CLICK_GUARD: Duration = Duration::from_millis(500);

/// How far the pointer may have moved from the click and still be on its
/// way to the same place, in points.
const GUARD_REACH: f32 = 4.0;

impl ClickGuard {
    /// Whether a press at `at` on `id`, `now`, is let go by: it comes in
    /// the guard's half second, where the click was, on what wasn't under
    /// it.
    fn guards(&self, id: NodeId, at: Point<Pixels>, now: Instant) -> bool {
        now.saturating_duration_since(self.at) < CLICK_GUARD && self.near(at) && !self.under.contains(&id)
    }

    /// Whether `at` is still where the click was.
    fn near(&self, at: Point<Pixels>) -> bool {
        let (dx, dy) = (f32::from(at.x - self.position.x), f32::from(at.y - self.position.y));
        dx * dx + dy * dy <= GUARD_REACH * GUARD_REACH
    }
}

/// Whether clicks are guarded at all: from the person's input (`from`:
/// not 0, the looper's own `click_at`), on a display (not a headless
/// run's, which tests drive). Neither the looper's own clicks nor a
/// headless run's are ever let go by (Neon's review, 2026-11-29: a
/// second `click_at` where the first had put another button was).
pub(crate) fn guarding(from: u64, headless: bool) -> bool {
    !headless && from != 0
}

/// Whether the pointer's first coming into a window (`came`: it had come
/// before) arms its guard as new: in its first half second, clicks
/// guarded at all ([`guarding`]). Disarmed at once if app_server says the
/// pointer was brought there (`PlatformInput::PointerArrived`: a hand's
/// move, an agent's), so only a window that appeared under a still
/// pointer keeps it. (A window's first frame was the clock before, and an
/// agent's click 30 ms after it was let go by, while a still pointer
/// whose window was slow to come wasn't guarded: Astra's and Neon's
/// reviews, 2026-11-29.)
pub(crate) fn arms_on_entry(came: bool, opened: Instant, from: u64, headless: bool, now: Instant) -> bool {
    !came && guarding(from, headless) && now.saturating_duration_since(opened) < CLICK_GUARD
}

/// What a window's guard does as the pointer comes, is brought, moves,
/// leaves and presses (`dispatch_input`): its guard, and whether it was
/// armed by the pointer coming in.
#[derive(Default)]
pub(crate) struct Guarding {
    pub(crate) guard: Option<ClickGuard>,
    /// The guard was armed by the pointer's coming in: the pointer being
    /// brought there takes it away.
    pub(crate) by_entry: bool,
}

impl Guarding {
    /// The pointer came into the window at `at`: guarded as new if
    /// `arms` ([`arms_on_entry`]).
    pub(crate) fn came(&mut self, at: Point<Pixels>, arms: bool, now: Instant) {
        if arms {
            self.guard = Some(ClickGuard { at: now, position: at, under: Vec::new() });
            self.by_entry = true;
        }
    }

    /// app_server says the pointer was brought where it came in: not a
    /// window that appeared under it.
    pub(crate) fn arrived(&mut self) {
        if std::mem::take(&mut self.by_entry) {
            self.guard = None;
        }
    }

    /// The pointer is at `at`: gone from where the guard was, whatever it
    /// presses next it was brought to.
    pub(crate) fn moved(&mut self, at: Point<Pixels>) {
        if self.guard.as_ref().is_some_and(|g| !g.near(at)) {
            self.guard = None;
            self.by_entry = false;
        }
    }

    /// The pointer left the window: nothing in it is guarded when it
    /// comes back (it came back from elsewhere).
    pub(crate) fn left(&mut self) {
        self.guard = None;
        self.by_entry = false;
    }

    /// A click was let go at `at` with `under` under the pointer: a
    /// guarded element that comes there next is guarded.
    pub(crate) fn clicked(&mut self, at: Point<Pixels>, under: Vec<NodeId>, now: Instant) {
        self.guard = Some(ClickGuard { at: now, position: at, under });
        self.by_entry = false;
    }

    /// Whether a press at `at`, `now`, on a guarded element `id` is let
    /// go by.
    pub(crate) fn guards(&self, id: NodeId, at: Point<Pixels>, now: Instant) -> bool {
        self.guard.as_ref().is_some_and(|g| g.guards(id, at, now))
    }
}

impl WindowCx<'_> {
    pub(crate) fn dispatch_input(&mut self, input: PlatformInput) {
        self.core.propagate = true;
        self.core.default_prevented = false;
        // A window that appeared under a still pointer: nothing in it was
        // under the pointer before it came (`ClickGuard`). Armed as the
        // pointer first comes, in the window's first half second; taken
        // away when app_server says the pointer was brought there (a
        // person's move, an agent's onto a button: `PointerArrived`),
        // when it moves away, and when it leaves. Never for the looper's
        // own clicks (`click_at`) or a headless run's.
        let now = Instant::now();
        match &input {
            PlatformInput::MouseMove(crate::MouseMoveEvent { position, .. }) | PlatformInput::MouseDown(crate::MouseDownEvent { position, .. }) => {
                if !self.core.pointer_in {
                    let arms = arms_on_entry(self.core.pointer_came, self.core.opened_at, self.core.mouse_from, crate::display::display().headless, now);
                    self.core.guarding.came(*position, arms, now);
                }
                self.core.pointer_came = true;
                self.core.guarding.moved(*position);
            }
            PlatformInput::PointerArrived(crate::MouseMoveEvent { position, .. }) => {
                self.core.pointer_came = true;
                self.core.guarding.arrived();
                self.core.guarding.moved(*position);
            }
            PlatformInput::MouseExited(_) => self.core.guarding.left(),
            _ => {}
        }
        // Whether the pointer is over the window: what's laid out under
        // where it last was (or under the corner, before it ever came:
        // a new Deskbar's Olo tile was lit until the pointer first
        // moved over it) isn't under the pointer.
        match &input {
            PlatformInput::MouseMove(_) | PlatformInput::PointerArrived(_) | PlatformInput::MouseDown(_) | PlatformInput::MouseUp(_) | PlatformInput::ScrollWheel(_) => self.core.pointer_in = true,
            PlatformInput::FileDrop(
                crate::FileDropEvent::Offered { .. } | crate::FileDropEvent::Entered { .. } | crate::FileDropEvent::Pending { .. } | crate::FileDropEvent::Submit { .. },
            ) => self.core.pointer_in = true,
            PlatformInput::MouseExited(_) | PlatformInput::FileDrop(crate::FileDropEvent::Exited) => self.core.pointer_in = false,
            _ => {}
        }
        match input {
            PlatformInput::MouseMove(event) | PlatformInput::PointerArrived(event) => {
                self.core.mouse = event.position;
                self.core.modifiers = event.modifiers;
                self.update_hover();
                self.to_window_listeners(|i| &i.window_mouse_move, &event);
                self.to_hovered(|i| i.mouse_move.iter().cloned().collect(), &event);
            }
            PlatformInput::MouseDown(event) => self.mouse_down(event),
            PlatformInput::MouseUp(event) => self.mouse_up(event),
            // (A wheel the stage left alone: something under the
            // pointer takes it itself, or nothing there scrolls.)
            PlatformInput::ScrollWheel(event) => {
                self.core.mouse = event.position;
                self.core.modifiers = event.modifiers;
                self.update_hover();
                self.to_hovered(|i| i.scroll_wheel.iter().cloned().collect(), &event);
                if self.core.propagate && !self.core.default_prevented && !matches!(event.touch_phase, crate::TouchPhase::Ended) {
                    self.scroll_under_pointer(&event);
                }
            }
            PlatformInput::MouseExited(_) => self.pointer_left(),
            PlatformInput::KeyDown(event) => self.key_down(event),
            PlatformInput::KeyUp(event) => {
                self.core.modifiers = event.keystroke.modifiers;
                self.to_focus_path(|i| i.key_up.iter().cloned().collect(), &event);
            }
            PlatformInput::ModifiersChanged(event) => {
                self.core.modifiers = event.modifiers;
                self.to_focus_path(|i| i.modifiers_changed.iter().cloned().collect(), &event);
                // (A key held changes how a drag would be taken: ⌥ copies.)
                self.ask_drop();
            }
            PlatformInput::FileDrop(event) => self.file_drop(event),
            PlatformInput::Pinch(event) => {
                self.core.mouse = event.position;
                self.core.modifiers = event.modifiers;
                self.core.pointer_in = true;
                self.update_hover();
                self.to_hovered(|i| i.pinch.iter().cloned().collect(), &event);
            }
        }
    }

    /// Files dragged over the window from somewhere else: what's under
    /// them is hovered as under the pointer, and dropped, they go to
    /// the topmost thing there that takes drops (`on_drop`).
    fn file_drop(&mut self, event: crate::FileDropEvent) {
        use crate::FileDropEvent;
        match event {
            FileDropEvent::Entered { position, paths } => {
                self.core.dropping = Some(paths);
                self.core.mouse = position;
                self.update_hover();
                self.ask_drop();
            }
            FileDropEvent::Pending { position } => {
                self.core.mouse = position;
                self.update_hover();
                self.ask_drop();
            }
            FileDropEvent::Submit { position } => {
                self.core.mouse = position;
                self.update_hover();
                self.end_drop();
                let Some(paths) = self.core.dropping.take() else { return };
                self.hand_files(self.core.hovered.clone(), &paths);
            }
            // A file by its contents, dropped where the view didn't take
            // it: saved on a worker for what takes files there, and
            // handed to what takes them where it was dropped once it is
            // (`crate::dropped`). Nothing is saved for nobody.
            FileDropEvent::Contents { position, name, data } => {
                self.core.mouse = position;
                self.update_hover();
                self.end_drop();
                self.core.dropping = None;
                if self.file_taker(&self.core.hovered).is_none() {
                    return;
                }
                let (looper, window) = (self.looper.handle(), self.core.id);
                let saving = std::thread::Builder::new().name("olo-drop-save".into()).spawn(move || match crate::dropped::save(&name, &data) {
                    Ok(path) => {
                        let _ = looper.post(move |looper| {
                            crate::window::with_window(looper, window, |cx| cx.hand_files(cx.core.nodes_at(position), &[path].into_iter().collect()));
                        });
                    }
                    Err(err) => log::warn!("a file dropped by its contents, “{name}”, couldn't be saved: {err}"),
                });
                if let Err(err) = saving {
                    log::warn!("a file dropped by its contents couldn't be saved: {err}");
                }
            }
            FileDropEvent::Exited => {
                self.core.dropping = None;
                self.end_drop();
                self.pointer_left();
            }
            // What's dragged over it, whatever it is: the window's own
            // view says where it would take it (`View::drop_over`).
            FileDropEvent::Offered { offer, position } => {
                self.core.drop_offer = Some(offer);
                self.core.drop_accept_sent = None;
                self.core.mouse = position;
                self.update_hover();
                self.ask_drop();
            }
            // Dropped where the view took it, its data read.
            FileDropEvent::Dropped(dropped) => {
                self.end_drop();
                if let Some(view) = self.core.main_view.or(self.core.root_view) {
                    self.with_any_view(view, |v, id, cx| v.dropped(id, dropped, cx));
                }
            }
        }
    }

    /// The topmost of `under` that takes files (`on_drop`), if one does.
    fn file_taker(&self, under: &[NodeId]) -> Option<NodeId> {
        under.iter().copied().find(|id| self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).is_some_and(|i| !i.disabled && !i.file_drop.is_empty()))
    }

    /// `paths` handed to the topmost of `under` that takes files, and to
    /// nothing under it.
    fn hand_files(&mut self, under: Vec<NodeId>, paths: &crate::ExternalPaths) {
        let Some(id) = self.file_taker(&under) else { return };
        let listeners: SmallVec<[Listener<crate::ExternalPaths>; 1]> = self.core.nodes.get(id).and_then(|n| n.inter.as_ref()).map(|i| i.file_drop.clone()).unwrap_or_default();
        self.core.current = Some(id);
        for listener in listeners {
            listener(paths, self);
        }
        self.core.current = None;
    }

    /// Asks the window's own view where it would take what's dragged
    /// over it, and tells the display thread when that changes (what
    /// the pointer shows, and what the source is told).
    pub(crate) fn ask_drop(&mut self) {
        let Some(offer) = self.core.drop_offer.clone() else { return };
        let Some(view) = self.core.main_view.or(self.core.root_view) else { return };
        let at = self.core.mouse;
        let Some(accept) = self.with_any_view(view, |v, id, cx| v.takes_drops().then(|| v.drop_over(id, Some(&offer), at, cx))).flatten() else { return };
        if self.core.drop_accept_sent.as_ref() != Some(&accept) {
            self.core.drop_accept_sent = Some(accept.clone());
            self.on_display(move |window| window.set_drop_accept(accept));
        }
    }

    /// What's dragged over the window now, if anything.
    pub fn drop_offer(&self) -> Option<&crate::DropOffer> {
        self.core.drop_offer.as_ref()
    }

    /// Asks the window's own view again where it would take what's
    /// dragged over it: what's under the pointer changed with the
    /// pointer still (it scrolled, a folder sprang open).
    pub fn reconsider_drop(&mut self) {
        self.ask_drop();
    }

    /// The drag has left or been dropped: the view is told nothing is
    /// over it.
    fn end_drop(&mut self) {
        if self.core.drop_offer.take().is_none() {
            return;
        }
        self.core.drop_accept_sent = None;
        let at = self.core.mouse;
        if let Some(view) = self.core.main_view.or(self.core.root_view) {
            self.with_any_view(view, |v, id, cx| {
                if v.takes_drops() {
                    v.drop_over(id, None, at, cx);
                }
            });
        }
    }

    /// What took the wheel let it go on: the nearest thing round it
    /// that scrolls that way scrolls (stopping at its ends).
    fn scroll_under_pointer(&mut self, event: &ScrollWheelEvent) {
        let delta = event.delta.pixel_delta(crate::px(20.));
        let mut at = self.core.hovered.first().copied();
        while let Some(id) = at {
            let Some(node) = self.core.nodes.get(id) else { break };
            at = node.parent;
            let Some(handle) = node.scroll.clone() else { continue };
            let max = handle.max_offset();
            let by = crate::point(if max.width > crate::px(0.) { delta.x } else { crate::px(0.) }, if max.height > crate::px(0.) { delta.y } else { crate::px(0.) });
            if by != Point::default() {
                handle.scroll_by(self, by);
                break;
            }
        }
    }

    /// What an input method did goes to what takes typing where the
    /// keyboard is.
    pub(crate) fn dispatch_ime(&mut self, ime: ImeInput) {
        let event = match ime {
            ImeInput::InsertText(text) => crate::TextInputEvent::Insert(text),
            ImeInput::SetMarkedText(text) => crate::TextInputEvent::Mark(text),
            ImeInput::UnmarkText => crate::TextInputEvent::Unmark,
            ImeInput::DeleteText => crate::TextInputEvent::DeleteMarked,
            ImeInput::ReplaceSurrounding {
                before,
                after,
                text,
                #[cfg(target_os = "linux")]
                context,
            } => {
                // Focus or the caret can change while the edit waits for the looper.
                #[cfg(target_os = "linux")]
                if !self.core.ime_surrounding.as_ref().is_some_and(|c| context.as_ptr() == std::sync::Arc::as_ptr(c)) {
                    return;
                }
                crate::TextInputEvent::ReplaceSurrounding { before, after, text }
            }
        };
        self.to_text_input(&event);
    }

    /// What an input method did, sent as the display's input method
    /// sends it, to what takes typing where the keyboard is: for tests of
    /// what a field does with it, with no compositor.
    #[doc(hidden)]
    pub fn headless_text_input(&mut self, event: crate::TextInputEvent) {
        self.to_text_input(&event);
    }

    /// Hands typing to the nearest thing that takes it, from what has
    /// the keyboard up. Whether anything did.
    fn to_text_input(&mut self, event: &crate::TextInputEvent) -> bool {
        let Some(focus) = self.core.focus else { return false };
        let path = self.core.path_to(focus);
        for id in path.iter().rev() {
            let handler = self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).filter(|i| !i.disabled).and_then(|i| i.text_input.clone());
            if let Some(handler) = handler {
                self.core.current = Some(*id);
                handler(event, self);
                self.core.current = None;
                return true;
            }
        }
        false
    }

    /// Something moved or scrolled under a still pointer: what it's over
    /// is worked out again where it is now (the stage keeps moves that
    /// mattered nowhere from the looper, not where they went).
    pub(crate) fn hover_again(&mut self) {
        self.core.mouse = self.core.pointer_at();
        self.update_hover();
    }

    /// Works out what the pointer is over now, and tells what it came
    /// over or left.
    pub(crate) fn update_hover(&mut self) {
        // What the pointer was over and has gone: it left them.
        let outer = self.core.current.take();
        for listener in std::mem::take(&mut self.core.left_behind) {
            listener(&false, self);
        }
        self.core.current = outer;
        let now = if self.core.pointer_in { self.core.nodes_at(self.core.mouse) } else { Vec::new() };
        if now != self.core.hovered {
            let before = std::mem::replace(&mut self.core.hovered, now.clone());
            for id in before.iter().filter(|id| !now.contains(id)) {
                self.set_hovered(*id, false);
            }
            for id in now.iter().filter(|id| !before.contains(id)) {
                self.set_hovered(*id, true);
            }
        }
        // The pointer's shape: the topmost thing under it that says
        // one, for where in it the pointer is (its drawing may have
        // said: a table's column dividers) or for all of it.
        // (Of the window the pointer is in, only. A window works this
        // out as it first draws, before the pointer has come into it:
        // it "said" an arrow then, to nobody, and remembered the arrow
        // as shown. When the pointer then came in over plain ground,
        // an arrow again, it said nothing, and the shape stayed what
        // the program had last shown in another window, which the
        // display says again as the pointer enters: a window opened
        // under a still pointer kept the text cursor of the terminal
        // pane under it until the pointer left and came back. Ben,
        // 2026-11-26, of Rex's Host window; the protocol's own log
        // showed `set_shape(text)` at the enter and nothing after.)
        if !self.core.pointer_in {
            self.core.cursor = shape_said(false, self.core.cursor, crate::CursorStyle::Arrow).0;
            return;
        }
        let at = self.core.mouse;
        let cursor = now
            .iter()
            .find_map(|id| {
                let node = self.core.nodes.get(*id)?;
                let noted = node.notes.as_ref().filter(|n| !n.cursors.is_empty()).and_then(|notes| {
                    let shift = self.core.shift_at(*id);
                    let moved = crate::point(node.bounds.origin.x - node.painted_at.x + shift.x, node.bounds.origin.y - node.painted_at.y + shift.y);
                    let at = crate::point(at.x - moved.x, at.y - moved.y);
                    notes.cursors.iter().rev().find(|(b, _)| b.contains(&at)).map(|(_, style)| *style)
                });
                noted.or(node.style.mouse_cursor)
            })
            .unwrap_or(crate::CursorStyle::Arrow);
        self.set_cursor(cursor);
    }

    fn set_hovered(&mut self, id: NodeId, hovered: bool) {
        let Some(node) = self.core.nodes.get_mut(id) else { return };
        if node.hovered == hovered {
            return;
        }
        node.hovered = hovered;
        let listeners: SmallVec<[Listener<bool>; 1]> = node.inter.as_ref().map(|i| i.hover.clone()).unwrap_or_default();
        self.core.state_changed(id);
        // (It's the handlers' element: where it is, `listener_bounds`,
        // is where its tip goes. Within another's handler, as when a
        // click moves what's under the pointer, that one's again after.)
        let outer = self.core.current;
        for listener in listeners {
            self.core.current = Some(id);
            listener(&hovered, self);
        }
        self.core.current = outer;
    }

    /// The pointer left the window: it's over nothing.
    pub(crate) fn pointer_left(&mut self) {
        // (Its shape is said again as it comes back: meanwhile another
        // window's was shown.)
        self.core.cursor = None;
        for id in std::mem::take(&mut self.core.hovered) {
            self.set_hovered(id, false);
        }
    }

    /// The pointer's shape, as the display thread shows it.
    fn set_cursor(&mut self, cursor: crate::CursorStyle) {
        let (remembered, say) = shape_said(self.core.pointer_in, self.core.cursor, cursor);
        self.core.cursor = remembered;
        let Some(cursor) = say else { return };
        // (Only the window the pointer is in says its shape. The shape
        // is the whole program's on the display, and each window says
        // its own from its own thread: one the pointer had just left,
        // late with a move it had still to work through, said its
        // shape after the window the pointer had come into said its
        // own, and that one, believing its own shown, never said it
        // again. A window opened under a still pointer kept the shape
        // of what was under it before, until the pointer left and came
        // back: Ben, 2026-11-26, of Rex's Host window over a terminal
        // pane's text cursor.)
        let id = self.core.id;
        crate::display::display().post(move |on| {
            let here = on.stage(id).and_then(|stage| stage.with_window(|window| window.pointer_in())).unwrap_or(false);
            if here && let Some(client) = on.client.wayland() {
                crate::LinuxClient::set_cursor_style(client, cursor);
            }
        });
    }

    fn mouse_down(&mut self, event: MouseDownEvent) {
        self.core.mouse = event.position;
        self.core.modifiers = event.modifiers;
        self.update_hover();
        self.to_window_listeners(|i| &i.window_mouse_down, &event);
        let hovered = self.core.hovered.clone();
        // Come under a still pointer since a click there (`ClickGuard`): a
        // guarded element under it takes the press for itself and does
        // nothing with it, and nothing behind it gets it either (passed
        // over, the press went on to a card or a row under the button:
        // Neon's review, 2026-11-28).
        if event.button == MouseButton::Left && guarding(self.core.mouse_from, crate::display::display().headless) {
            let now = Instant::now();
            if hovered.iter().any(|id| self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).is_some_and(|i| i.guarded) && self.core.guarding.guards(*id, event.position, now)) {
                return;
            }
        }
        // What it went down on is held until it's let go: a click is
        // both on the same thing.
        let mut focus = None;
        let mut kept = false;
        for id in &hovered {
            let Some(node) = self.core.nodes.get_mut(*id) else { continue };
            let Some(inter) = &node.inter else { continue };
            // (What's in front decides: it keeps the keyboard where it
            // is, or takes it.)
            kept |= focus.is_none() && inter.keeps_focus;
            if focus.is_none() && !kept && inter.click_focus {
                focus = Some(*id);
            }
            if event.button == MouseButton::Left && (inter.paints_by_state || inter.active_style.is_some() || !inter.click.is_empty()) {
                node.pressed = true;
                self.core.pressed.push((*id, event.clone()));
                self.core.state_changed(*id);
            } else if !inter.click.is_empty() {
                self.core.pressed.push((*id, event.clone()));
            }
        }
        if let Some(focus) = focus {
            self.focus_node(Some(focus));
        }
        let button = event.button;
        self.to_hovered(|i| i.mouse_down.iter().filter(|(b, _)| b.is_none_or(|b| b == button)).map(|(_, l)| l.clone()).collect(), &event);
    }

    fn mouse_up(&mut self, event: MouseUpEvent) {
        self.core.mouse = event.position;
        self.core.modifiers = event.modifiers;
        self.update_hover();
        self.to_window_listeners(|i| &i.window_mouse_up, &event);
        let button = event.button;
        // A release anywhere but over them, for those that asked.
        let outside: Vec<Listener<MouseUpEvent>> = self
            .core
            .window_listeners
            .iter()
            .filter(|id| !self.core.hovered.contains(id))
            .filter_map(|id| self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()))
            .flat_map(|i| i.mouse_up_out.iter().filter(|(b, _)| b.is_none_or(|b| b == button)).map(|(_, l)| l.clone()))
            .collect();
        for listener in outside {
            listener(&event, self);
        }
        self.core.propagate = true;
        self.to_hovered(|i| i.mouse_up.iter().filter(|(b, _)| b.is_none_or(|b| b == button)).map(|(_, l)| l.clone()).collect(), &event);
        // Let go: what was held is no longer; pressed and released on
        // the same thing is a click.
        let held: Vec<(NodeId, MouseDownEvent)> = {
            let (held, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.core.pressed).into_iter().partition(|(_, down)| down.button == button);
            self.core.pressed = kept;
            held
        };
        self.core.propagate = true;
        for (id, down) in held {
            let Some(node) = self.core.nodes.get_mut(id) else { continue };
            if node.pressed {
                node.pressed = false;
                self.core.state_changed(id);
            }
            if !self.core.hovered.contains(&id) || !self.core.propagate {
                continue;
            }
            let listeners: SmallVec<[Listener<ClickEvent>; 1]> = self.core.nodes.get(id).and_then(|n| n.inter.as_ref()).map(|i| i.click.clone()).unwrap_or_default();
            let click = ClickEvent::Mouse(MouseClickEvent { down, up: event.clone() });
            self.core.current = Some(id);
            for listener in listeners {
                listener(&click, self);
            }
            self.core.current = None;
        }
        // (What a guarded element's next press is checked against: what's
        // under the pointer as this click is let go; for the person's
        // clicks, not the looper's own or a headless run's.)
        if button == MouseButton::Left && guarding(self.core.mouse_from, crate::display::display().headless) {
            let under = self.core.hovered.clone();
            self.core.guarding.clicked(event.position, under, Instant::now());
        }
    }

    fn key_down(&mut self, event: KeyDownEvent) {
        self.core.modifiers = event.keystroke.modifiers;
        let path = self.core.focus.map(|f| self.core.path_to(f)).unwrap_or_else(|| self.core.unfocused_path());
        // Down to what has the keyboard, for those that take keys first.
        for id in &path {
            let listeners: SmallVec<[Listener<KeyDownEvent>; 1]> = self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).map(|i| i.capture_key_down.clone()).unwrap_or_default();
            for listener in listeners {
                listener(&event, self);
                if !self.core.propagate {
                    return;
                }
            }
        }
        // What it types, if it types (`typed_by`).
        let typed = typed_by(&event.keystroke);
        // Then up from it.
        for id in path.iter().rev() {
            let listeners: SmallVec<[Listener<KeyDownEvent>; 1]> = self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).map(|i| i.key_down.clone()).unwrap_or_default();
            self.core.current = Some(*id);
            for listener in listeners {
                listener(&event, self);
                if !self.core.propagate {
                    self.core.current = None;
                    return;
                }
            }
            self.core.current = None;
            // Space clicks what has the keyboard, if it takes clicks.
            if Some(*id) == self.core.focus && event.keystroke.key == "space" && !event.keystroke.modifiers.modified() && self.keyboard_click(*id, KeyboardButton::Space) {
                return;
            }
            // A key that types, come up to the text the keyboard is in
            // (and not taken by it as a key, nor by anything in it): it
            // is typed there. What's above the text never sees it as a
            // key of its own, or a window whose view takes Space, F or P
            // took them out of what was being typed in its find field
            // (Quick Look closed at a space; Viewer went full screen at
            // an f: Ben, 2026-11-16). What must have a key before the
            // text does takes it on the way down (`capture_key_down`).
            if typed.is_some() && self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).is_some_and(|i| !i.disabled && i.text_input.is_some()) {
                break;
            }
        }
        if let Some(typed) = typed
            && self.to_text_input(&crate::TextInputEvent::Insert(typed))
        {
            return;
        }
        // Nothing with the keyboard took it: what answers for the whole
        // window may (a tab view's keys), if it shows (not in a tab view's
        // page that isn't chosen).
        let hearing: Vec<(NodeId, Listener<KeyDownEvent>)> = self
            .core
            .window_listeners
            .iter()
            .filter(|id| self.core.is_shown(**id))
            .filter_map(|id| Some((*id, self.core.nodes.get(*id)?.inter.as_ref()?)))
            .flat_map(|(id, i)| i.window_key_down.iter().cloned().map(move |l| (id, l)))
            .collect();
        for (id, listener) in hearing {
            self.core.current = Some(id);
            listener(&event, self);
            self.core.current = None;
            if !self.core.propagate {
                return;
            }
        }
        // Tab moves the keyboard on; Return clicks the window's default
        // button.
        let key = event.keystroke.key.as_str();
        let plain = !event.keystroke.modifiers.control && !event.keystroke.modifiers.alt && !event.keystroke.modifiers.platform;
        if key == "tab" && plain {
            self.focus_next(event.keystroke.modifiers.shift);
            return;
        } else if key == "enter" && !event.keystroke.modifiers.modified() {
            let default = self
                .core
                .window_listeners
                .iter()
                .copied()
                .find(|id| self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).is_some_and(|i| i.default_key && !i.disabled) && self.core.is_attached(*id));
            if let Some(default) = default {
                self.keyboard_click(default, KeyboardButton::Enter);
                return;
            }
        }
    }

    /// Hands something to what the pointer is over, topmost first,
    /// until one stops it.
    fn to_hovered<E>(&mut self, pick: impl Fn(&Interactivity) -> SmallVec<[Listener<E>; 2]>, event: &E) {
        let hovered = self.core.hovered.clone();
        for id in hovered {
            let listeners = self.core.nodes.get(id).and_then(|n| n.inter.as_ref()).map(|i| pick(i)).unwrap_or_default();
            self.core.current = Some(id);
            for listener in listeners {
                listener(event, self);
            }
            if !self.core.propagate {
                break;
            }
        }
        self.core.current = None;
    }

    /// Clicks a node as the keyboard does (Space on what has it, Return
    /// on the window's default button). Whether it took the click.
    fn keyboard_click(&mut self, id: NodeId, button: KeyboardButton) -> bool {
        let (clicks, bounds): (SmallVec<[Listener<ClickEvent>; 1]>, _) = match self.core.nodes.get(id) {
            Some(node) if !node.inter.as_ref().is_some_and(|i| i.disabled) => (node.inter.as_ref().map(|i| i.click.clone()).unwrap_or_default(), self.core.window_bounds(id)),
            _ => return false,
        };
        if clicks.is_empty() {
            return false;
        }
        let click = ClickEvent::Keyboard(KeyboardClickEvent { button, bounds });
        self.core.current = Some(id);
        for listener in clicks {
            listener(&click, self);
        }
        self.core.current = None;
        true
    }

    /// Moves the keyboard to the next thing Tab reaches (the one before
    /// with `back`), round and round, in the order things are drawn.
    pub fn focus_next(&mut self, back: bool) {
        let mut stops = Vec::new();
        if let Some(root) = self.core.root {
            self.core.tab_stops(root, &mut stops);
        }
        if stops.is_empty() {
            return;
        }
        let at = self.core.focus.and_then(|f| stops.iter().position(|s| *s == f));
        let next = match (at, back) {
            (Some(i), false) => (i + 1) % stops.len(),
            (Some(i), true) => (i + stops.len() - 1) % stops.len(),
            (None, false) => 0,
            (None, true) => stops.len() - 1,
        };
        self.focus_node(Some(stops[next]));
    }

    /// Hands something to every node that hears the pointer wherever it
    /// is in the window.
    fn to_window_listeners<E>(&mut self, pick: impl Fn(&Interactivity) -> &SmallVec<[Listener<E>; 1]>, event: &E) {
        let listeners: Vec<(NodeId, Listener<E>)> =
            self.core.window_listeners.iter().filter_map(|id| Some((*id, self.core.nodes.get(*id)?.inter.as_ref()?))).flat_map(|(id, i)| pick(i).iter().cloned().map(move |l| (id, l))).collect();
        for (id, listener) in listeners {
            self.core.current = Some(id);
            listener(event, self);
        }
        self.core.current = None;
    }

    /// Hands something up from what has the keyboard through what holds
    /// it.
    fn to_focus_path<E>(&mut self, pick: impl Fn(&Interactivity) -> SmallVec<[Listener<E>; 2]>, event: &E) {
        let path = self.core.focus.map(|f| self.core.path_to(f)).unwrap_or_else(|| self.core.unfocused_path());
        for id in path.iter().rev() {
            let listeners = self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).map(|i| pick(i)).unwrap_or_default();
            self.core.current = Some(*id);
            for listener in listeners {
                listener(event, self);
            }
            if !self.core.propagate {
                break;
            }
        }
        self.core.current = None;
    }

    /// Gives the keyboard to a node (or to none).
    pub(crate) fn focus_node(&mut self, to: Option<NodeId>) {
        let from = self.core.focus;
        // (Something has the keyboard now: what waited to take it once
        // shown, or turned on, doesn't take it away later.)
        if to.is_some() {
            self.core.pending_focus_handle = None;
            self.core.pending_focus = None;
        }
        if from == to {
            return;
        }
        self.core.ime_surrounding = None;
        self.core.focus = to;
        for (id, focused) in [(from, false), (to, true)] {
            let Some(id) = id else { continue };
            let Some(node) = self.core.nodes.get_mut(id) else { continue };
            node.focused = focused;
            let listeners: SmallVec<[Listener<bool>; 1]> = node.inter.as_ref().map(|i| i.focus_changed.clone()).unwrap_or_default();
            self.core.state_changed(id);
            // (Its listeners run as its own: `invalidate_owner` and
            // `listener_bounds` are this element's, not whatever was
            // being handled when the keyboard moved, or nothing at all:
            // a list given the keyboard as its window opened kept its
            // selection in the colour of one without it.)
            let outer = std::mem::replace(&mut self.core.current, Some(id));
            for listener in listeners {
                listener(&focused, self);
            }
            self.core.current = outer;
        }
        // What holds them and counts the keyboard as its own while it's
        // inside (`focus_within`).
        let old = from.map(|f| self.core.path_to(f)).unwrap_or_default();
        let new = self.core.focus.map(|f| self.core.path_to(f)).unwrap_or_default();
        for id in old.iter().chain(new.iter()) {
            let Some(node) = self.core.nodes.get_mut(*id) else { continue };
            if !node.inter.as_ref().is_some_and(|i| i.focus_within) {
                continue;
            }
            let within = new.contains(id);
            if node.focused != within {
                node.focused = within;
                self.core.state_changed(*id);
            }
        }
        // And what holds them and asked to hear of it: told when the
        // keyboard came into it or left it altogether (a search field's
        // ring, round the text field it holds, went on showing after a
        // click elsewhere took the keyboard).
        let crossed = old.iter().filter(|id| !new.contains(id) && Some(**id) != from).map(|id| (*id, false)).chain(new.iter().filter(|id| !old.contains(id) && Some(**id) != to).map(|id| (*id, true)));
        for (id, within) in crossed.collect::<Vec<_>>() {
            let listeners: SmallVec<[Listener<bool>; 1]> = self.core.nodes.get(id).and_then(|n| n.inter.as_ref()).map(|i| i.focus_changed.clone()).unwrap_or_default();
            if listeners.is_empty() {
                continue;
            }
            let outer = std::mem::replace(&mut self.core.current, Some(id));
            for listener in listeners {
                listener(&within, self);
            }
            self.core.current = outer;
        }
        self.tell_text_input();
    }

    /// What takes typing where the keyboard is, if anything does, and
    /// what for: the nearest thing up from what has the keyboard that
    /// takes it and is on, as typing goes (`to_text_input`).
    fn text_field(&self) -> Option<(crate::tree::NodeId, crate::TextPurpose)> {
        let focus = self.core.focus?;
        self.core.path_to(focus).iter().rev().find_map(|id| self.core.nodes.get(*id).and_then(|n| n.inter.as_ref()).filter(|i| !i.disabled && i.text_input.is_some()).map(|i| (*id, i.text_purpose)))
    }

    /// The platform told, when it changed, whether what has the keyboard
    /// takes typing and what for: its input method is turned on for a
    /// text field only, and knows a password's or a terminal's
    /// (app_server's accents stay out of them). Another field taking the
    /// keyboard is a change too, of the same purpose as well: the input
    /// method is turned on afresh for it, and forgets the text round the
    /// last one's caret.
    pub(crate) fn tell_text_input(&mut self) {
        let field = self.text_field();
        if self.core.text_input_told == Some(field) {
            return;
        }
        self.core.text_input_told = Some(field);
        let purpose = field.map(|(_, purpose)| purpose);
        // Focus listeners can already have supplied the new field's text.
        // Enabling its input method clears the previous field on the display.
        let around = self.core.ime_surrounding.clone();
        self.on_display(move |window| {
            window.set_text_input(purpose);
            if purpose == Some(crate::TextPurpose::Normal) && around.is_some() {
                window.update_ime_surrounding(around);
            }
        });
    }

    /// Takes the keyboard from whatever has it.
    pub fn blur(&mut self) {
        self.focus_node(None);
    }

    /// Whether a text of `kind` is what a node shows (for tests and the
    /// curious).
    #[allow(dead_code)]
    pub(crate) fn is_text(&self, id: NodeId) -> bool {
        matches!(self.core.nodes.get(id).map(|n| &n.kind), Some(NodeKind::Text(_)))
    }
}

/// What pressing `k` types, if it types: its character, with no modifier
/// but Shift held (⌘C types nothing; nor do Return, Tab, Escape, the
/// arrows or Backspace, which have no character of their own).
fn typed_by(k: &crate::Keystroke) -> Option<String> {
    if !k.modifiers.is_subset_of(&crate::Modifiers::shift()) {
        return None;
    }
    k.key_char.clone().filter(|c| !c.is_empty() && !c.chars().any(char::is_control))
}

/// What a window does about the pointer's shape once it has worked out
/// what the pointer is over and the shape that asks for (`wanted`), given
/// the shape it last said (`said`): what it remembers having said, and
/// what it says now, if anything. Only the window the pointer is in says
/// a shape, and one it isn't in remembers none: what it last said is no
/// longer what is shown, and when the pointer comes into it, it says its
/// shape whatever that is.
fn shape_said(pointer_in: bool, said: Option<crate::CursorStyle>, wanted: crate::CursorStyle) -> (Option<crate::CursorStyle>, Option<crate::CursorStyle>) {
    match (pointer_in, said) {
        (false, _) => (None, None),
        (true, Some(said)) if said == wanted => (Some(said), None),
        (true, _) => (Some(wanted), Some(wanted)),
    }
}

#[cfg(test)]
mod shape_tests {
    use super::shape_said;
    use crate::CursorStyle::{Arrow, IBeam};

    /// A window opened under a still pointer, as it went wrong: it works
    /// out the pointer's shape as it first draws, the pointer not yet in
    /// it; the pointer then comes in over plain ground. It must say its
    /// arrow then (it said nothing, having "said" one already, and the
    /// text cursor of the window under it stayed).
    #[test]
    fn a_window_says_the_pointers_shape_when_the_pointer_comes_into_it() {
        // As it first draws: nothing said, nothing remembered.
        let (remembered, say) = shape_said(false, None, Arrow);
        assert_eq!((remembered, say), (None, None));
        // The pointer comes in over plain ground: its arrow, said.
        let (remembered, say) = shape_said(true, remembered, Arrow);
        assert_eq!((remembered, say), (Some(Arrow), Some(Arrow)));
        // It moves on over plain ground: said already.
        assert_eq!(shape_said(true, remembered, Arrow), (Some(Arrow), None));
        // Over a text field: said; and back.
        assert_eq!(shape_said(true, remembered, IBeam), (Some(IBeam), Some(IBeam)));
        assert_eq!(shape_said(true, Some(IBeam), Arrow), (Some(Arrow), Some(Arrow)));
        // It leaves, and something moves in the window meanwhile: what it
        // said is forgotten, and nothing is said to a pointer elsewhere.
        assert_eq!(shape_said(false, Some(Arrow), IBeam), (None, None));
        // It comes back over the same plain ground: said again.
        assert_eq!(shape_said(true, None, Arrow), (Some(Arrow), Some(Arrow)));
    }
}

#[cfg(test)]
mod typed_tests {
    use super::typed_by;
    use crate::{Keystroke, Modifiers};

    #[test]
    fn a_key_types_its_character_unless_a_modifier_is_held() {
        let key = |key: &str, typed: Option<&str>, modifiers: Modifiers| Keystroke { modifiers, key: key.into(), key_char: typed.map(str::to_owned) };
        assert_eq!(typed_by(&key("f", Some("f"), Modifiers::none())).as_deref(), Some("f"));
        assert_eq!(typed_by(&key("f", Some("F"), Modifiers::shift())).as_deref(), Some("F"));
        assert_eq!(typed_by(&key("space", Some(" "), Modifiers::none())).as_deref(), Some(" "));
        // A shortcut, and keys with no character of their own.
        assert_eq!(typed_by(&key("c", Some("c"), Modifiers::command())), None);
        assert_eq!(typed_by(&key("f", Some("f"), Modifiers::control())), None);
        assert_eq!(typed_by(&key("enter", None, Modifiers::none())), None);
        assert_eq!(typed_by(&key("tab", Some("\t"), Modifiers::none())), None);
        assert_eq!(typed_by(&key("escape", None, Modifiers::none())), None);
    }
}

#[cfg(test)]
mod guard_tests {
    use std::time::{Duration, Instant};

    use super::{CLICK_GUARD, ClickGuard};
    use crate::{point, px, tree::NodeId};

    /// A guarded element's press is let go by only in the guard's half
    /// second, a few points from the click, and where it wasn't under
    /// the pointer then; anything there then, or reached from elsewhere,
    /// or after, is pressed. (The time is given, so a test thread put to
    /// sleep can't outlive its own guard.)
    #[test]
    fn a_press_on_what_came_under_a_still_pointer() {
        let mut ids: slotmap::SlotMap<NodeId, ()> = slotmap::SlotMap::with_key();
        let (was, came) = (ids.insert(()), ids.insert(()));
        let at = Instant::now();
        let guard = ClickGuard { at, position: point(px(100.0), px(50.0)), under: vec![was] };
        let soon = at + Duration::from_millis(100);
        assert!(guard.guards(came, point(px(102.0), px(51.0)), soon), "came under the click");
        assert!(!guard.guards(was, point(px(100.0), px(50.0)), soon), "under it then: a double-click's second press");
        assert!(!guard.guards(came, point(px(120.0), px(50.0)), soon), "reached from elsewhere");
        assert!(!guard.guards(came, point(px(100.0), px(50.0)), at + CLICK_GUARD + Duration::from_millis(1)), "after half a second");
    }

    /// The pointer's first coming into a window in its first half second
    /// arms its guard, from the person's input on a display: not as it
    /// comes back after leaving, not for the looper's own clicks
    /// (`click_at`, input 0), not headless, not after half a second.
    #[test]
    fn the_pointer_coming_in_arms_a_new_windows_guard() {
        let opened = Instant::now();
        let soon = opened + Duration::from_millis(30);
        assert!(super::arms_on_entry(false, opened, 7, false, soon), "a new window");
        assert!(!super::arms_on_entry(true, opened, 7, false, soon), "back after leaving");
        assert!(!super::arms_on_entry(false, opened, 0, false, soon), "the looper's own click");
        assert!(!super::arms_on_entry(false, opened, 7, true, soon), "headless");
        assert!(!super::arms_on_entry(false, opened, 7, false, opened + CLICK_GUARD), "after half a second");
        assert!(!super::guarding(0, false) && !super::guarding(7, true) && super::guarding(7, false));
    }

    /// Two windows the pointer comes into 30 ms after they opened, at the
    /// same place: one that appeared under the still pointer keeps its
    /// guard, and a guarded button's press there is let go by; one the
    /// pointer was brought to (app_server's `PointerArrived`: a hand's
    /// move, an agent's onto the button) has none, and the press goes
    /// through. Leaving takes a guard away, so coming back isn't guarded
    /// (Astra's review, 2026-11-29); so does moving off the place.
    #[test]
    fn a_window_that_appeared_under_the_pointer_is_guarded_and_one_it_was_brought_to_is_not() {
        let mut ids: slotmap::SlotMap<NodeId, ()> = slotmap::SlotMap::with_key();
        let button = ids.insert(());
        let at = point(px(100.0), px(50.0));
        let now = Instant::now();
        let press = now + Duration::from_millis(30);
        let mut appeared = super::Guarding::default();
        appeared.came(at, true, now);
        assert!(appeared.guards(button, at, press), "appeared under the pointer: its button's press let go by");
        let mut brought = super::Guarding::default();
        brought.came(at, true, now);
        brought.arrived();
        assert!(!brought.guards(button, at, press), "brought there: pressed");
        // (Left and come back: not guarded.)
        appeared.left();
        assert!(!appeared.guards(button, at, press), "left");
        // (Moved off the place it came in at: not guarded.)
        let mut moved = super::Guarding::default();
        moved.came(at, true, now);
        moved.moved(point(px(130.0), px(50.0)));
        assert!(!moved.guards(button, point(px(130.0), px(50.0)), press), "moved away");
        // (A click's guard isn't one the pointer's being brought takes away.)
        let mut clicked = super::Guarding::default();
        clicked.clicked(at, Vec::new(), now);
        clicked.arrived();
        assert!(clicked.guards(button, at, press), "a click's guard stays");
    }
}
