//! One focus target per project. The grid owns scrolling and the window
//! owns its interests in the shared host streams.
use super::*;
use grid::{Grid, Heading, Visible};
use olo_armada_proto::helm::State;
use olo_armada_proto::helm_preview::Frame;
use olo_armada_proto::helm_preview::{LEGACY, Tile, VERSION, WHOLE};
use olo_kit::{
    FocusHandle, ScrollHandle,
    widgets::{SCROLL_BAR, ScrollBar},
    words::tr,
};
use olo_rex_term::terminal_pane::Metrics;

pub(super) struct Card {
    pub key: Key,
    pub host: String,
    pub project: Arc<Project>,
    pub status: String,
    pub live: bool,
    pub filtered: bool,
}

impl Card {
    fn tile(&self, connections: &connections::Connections) -> Option<Tile> {
        let lead = self.project.lead.as_ref()?;
        if !self.live || lead.state == State::Stopped {
            return None;
        }
        let (_, _, _, _, version) = connections.preview(&self.key.host)?;
        let (max_cols, max_rows) = if version >= VERSION { WHOLE } else { LEGACY };
        let tile = Tile { tree_id: self.key.tree.clone(), lead_id: lead.id.clone(), run: lead.spawn?, pty_id: lead.run.clone()?, max_cols, max_rows };
        tile.valid().then_some(tile)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Position {
    pub(super) first: Option<Key>,
    pub(super) focused: Option<Key>,
}

#[derive(Default)]
struct Interest {
    visible: Visible,
    lease: Option<stream::Lease>,
}

#[derive(Default)]
struct Reader {
    tile: Option<Tile>,
    view: Option<grid::View>,
    paused: bool,
}

impl Reader {
    fn update(&mut self, tile: Tile, frame: Arc<Frame>, cols: usize, rows: usize) -> grid::View {
        if self.tile.as_ref() != Some(&tile) {
            *self = Self { tile: Some(tile), ..Default::default() };
        }
        let v = self.view.get_or_insert_with(|| grid::View { screen: Arc::new(grid::Screen::new(frame.clone(), cols)), top: 0, left: 0, rows, reading: None });
        let source = if self.paused { v.screen.frame.clone() } else { frame };
        if v.screen.columns != cols || !Arc::ptr_eq(&v.screen.frame, &source) {
            v.screen = Arc::new(grid::Screen::new(source, cols));
        }
        v.rows = rows;
        // Leaving a full screen program restores the prompt at the left edge.
        v.left = if v.screen.fixed { v.left.min((v.screen.frame.cols as usize).saturating_sub(cols)) } else { 0 };
        let last = v.screen.rows().saturating_sub(rows);
        v.top = if self.paused { v.top.min(last) } else { last };
        v.reading = v.reading.map(|at| at.clamp(v.top, (v.top + rows).min(v.screen.rows()) - 1));
        v.clone()
    }

    fn navigate(&mut self, key: &str, shift: bool) -> bool {
        let Some(v) = &mut self.view else { return false };
        match key {
            "left" | "right" if shift && v.screen.fixed => {
                let step = (v.screen.columns / 2).max(1);
                let last = (v.screen.frame.cols as usize).saturating_sub(v.screen.columns);
                v.left = if key == "left" { v.left.saturating_sub(step) } else { (v.left + step).min(last) };
            }
            "up" | "down" => {
                let last = v.screen.rows() - 1;
                let at = v.reading.map_or((v.top + v.rows - 1).min(last), |y| if key == "up" { y.saturating_sub(1) } else { (y + 1).min(last) });
                v.reading = Some(at);
                v.top = v.top.min(at).max((at + 1).saturating_sub(v.rows));
                self.paused = true;
            }
            "pageup" | "pagedown" => {
                let n = v.rows.saturating_sub(1).max(1) as isize;
                self.scroll(if key == "pageup" { -n } else { n });
            }
            _ => return false,
        }
        true
    }

    fn scroll(&mut self, lines: isize) {
        if let Some(v) = &mut self.view {
            v.top = v.top.saturating_add_signed(lines).min(v.screen.rows().saturating_sub(v.rows));
            v.reading = None;
            self.paused = true;
        }
    }
}

type Empty = (&'static str, &'static str, Option<(&'static str, Message)>);

pub(super) struct Strip {
    pub cards: Vec<Card>,
    pub complete: bool,
    pub requests: usize,
    pub empty: Empty,
}

#[derive(Default)]
pub(crate) struct Deck {
    scroll: ScrollHandle,
    bounds: Bounds<Pixels>,
    readers: HashMap<Key, Reader>,
    grid: Option<Grid>,
    keys: Vec<Key>,
    focus: HashMap<Key, FocusHandle>,
    restoring: Option<Position>,
    left: f32,
    pan_start: f32,
    interests: HashMap<String, Interest>,
    timer: Option<olo_kit::TimerId>,
}

impl Deck {
    pub(super) fn position(&self, cx: &Cx<ArmadaApp>) -> Position {
        if let Some(pos) = &self.restoring {
            return pos.clone();
        }
        Position { first: self.grid.and_then(|g| self.keys.get(g.visible(self.left).start)).cloned(), focused: self.keys.iter().find(|k| self.focus[*k].is_focused(cx)).cloned() }
    }

    pub(super) fn restore(&mut self, pos: Position) {
        self.restoring = Some(pos);
    }

    pub(crate) fn hide(&mut self, cx: &mut Cx<ArmadaApp>) {
        self.interests.clear();
        self.readers.clear();
        if let Some(timer) = self.timer.take() {
            cx.cancel(timer);
        }
    }

    pub(super) fn received(&self, id: u64) -> bool {
        self.interests.values().any(|p| p.lease.as_ref().is_some_and(|lease| lease.received(id)))
    }

    fn watches(&mut self, cards: &[Card], grid: Grid, connections: &connections::Connections, cx: &mut Cx<ArmadaApp>) {
        if !cx.is_window_shown() {
            self.hide(cx);
            return;
        }
        let mut wanted = HashMap::<String, Vec<Tile>>::new();
        for card in &cards[grid.visible(self.left)] {
            if let Some(tile) = card.tile(connections) {
                wanted.entry(card.key.host.clone()).or_default().push(tile);
            }
        }
        self.interests.retain(|id, _| wanted.contains_key(id) && connections.preview(id).is_some());
        for (id, tiles) in wanted {
            let Some((host, conn, epoch, generation, _)) = connections.preview(&id) else { continue };
            let watching = self.interests.entry(id).or_default();
            if watching.lease.as_ref().is_some_and(|l| !l.matches(epoch, generation)) {
                *watching = Interest::default();
            }
            watching.visible.replace(tiles, self.timer.is_some());
            let visible = watching.visible.active();
            if let Some(lease) = &watching.lease {
                lease.replace(visible);
            } else if !visible.is_empty() {
                watching.lease = Some(stream::Lease::start(host, conn.clone(), epoch, generation, visible.to_vec(), cx.messenger()));
            }
        }
    }

    fn jump(&mut self, index: usize, cx: &mut Cx<ArmadaApp>) {
        let Some(g) = self.grid else { return };
        let Some(key) = self.keys.get(index) else { return };
        self.focus[key].focus(cx);
        let start = (self.left / g.pitch).round() as usize;
        let first = start.min(index).max((index + 1).saturating_sub(g.columns));
        self.left = (first as f32 * g.pitch).min(g.extent);
        self.restoring = None;
        cx.invalidate();
    }

    fn pan(&mut self, left: f32, cx: &mut Cx<ArmadaApp>) {
        let Some(g) = self.grid else { return };
        let x = left.clamp(0., g.extent);
        if (x - self.left).abs() < 0.01 {
            return;
        }
        if self.timer.is_none() {
            self.pan_start = self.left;
        }
        self.left = x;
        self.restoring = None;
        if let Some(t) = self.timer.take() {
            cx.cancel(t);
        }
        self.timer = Some(cx.after_do(grid::PAUSE, |app, cx| {
            let deck = &mut app.helm.deck;
            deck.timer = None;
            if let Some(grid) = deck.grid {
                // A single scroll bar arrow press moves less than half a
                // column. Once the next lead appears, let it settle in view.
                let delta = deck.left - deck.pan_start;
                let mut first = (deck.left / grid.pitch).round() as usize;
                if first == (deck.pan_start / grid.pitch).round() as usize && delta.abs() > grid::GAP {
                    first = first.saturating_add_signed(delta.signum() as isize).min(deck.keys.len().saturating_sub(grid.columns));
                }
                deck.left = (first as f32 * grid.pitch).min(grid.extent);
                if let Some(i) = deck.keys.iter().position(|k| deck.focus[k].is_focused(cx)) {
                    deck.jump(i.clamp(first, first + grid.columns - 1), cx);
                }
            }
            cx.invalidate();
        }));
        cx.invalidate();
    }

    fn arrange(&mut self, grid: Grid, cards: &[Card], complete: bool, cx: &mut Cx<ArmadaApp>) {
        if self.grid == Some(grid) && self.keys.iter().eq(cards.iter().map(|c| &c.key)) && !(complete && self.restoring.is_some()) {
            return;
        }
        let was = self.position(cx);
        let mut focus = std::mem::take(&mut self.focus);
        self.keys = cards.iter().map(|c| c.key.clone()).collect();
        self.focus = self.keys.iter().map(|k| (k.clone(), focus.remove(k).unwrap_or_default())).collect();
        self.grid = Some(grid);
        let find = |key: &Key| self.keys.iter().position(|k| k.host == key.host && k.tree == key.tree);
        self.left = (was.first.as_ref().and_then(find).unwrap_or(0) as f32 * grid.pitch).min(grid.extent);
        if complete || self.restoring.is_none() {
            self.restoring = None;
            if let Some(i) = was.focused.as_ref().and_then(find) {
                self.jump(i, cx);
            }
        }
    }

    fn keyboard(&mut self, i: usize, ev: &olo_kit::KeyDownEvent, cx: &mut Cx<ArmadaApp>) {
        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;
        if mods.control || mods.platform || mods.alt {
            return;
        }
        let Some(id) = self.keys.get(i) else { return };
        if self.readers.get_mut(id).is_some_and(|r| r.navigate(key, mods.shift)) {
            cx.invalidate();
        } else {
            let next = match key {
                "home" => 0,
                "end" => self.keys.len() - 1,
                "left" => i.saturating_sub(1),
                "right" => (i + 1).min(self.keys.len() - 1),
                _ => return,
            };
            self.jump(next, cx);
        }
        cx.stop_propagation();
    }

    fn wheel(&mut self, i: usize, ev: &olo_kit::ScrollWheelEvent, ch: f32, cx: &mut Cx<ArmadaApp>) {
        use olo_kit::ScrollDelta;
        let Some(g) = self.grid else { return };
        let (x, y) = match ev.delta {
            ScrollDelta::Lines(p) => (p.x, p.y),
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
        };
        if ev.modifiers.shift || x.abs() > y.abs() {
            let delta = if x.abs() > y.abs() { x } else { y };
            let distance = if matches!(ev.delta, ScrollDelta::Lines(_)) { g.pitch * delta.signum() } else { delta };
            self.pan(self.left - distance, cx);
        } else if y != 0.
            && let Some(reader) = self.keys.get(i).and_then(|key| self.readers.get_mut(key))
        {
            let lines = if matches!(ev.delta, ScrollDelta::Lines(_)) { y * 3. } else { y / ch };
            reader.scroll(-(lines.abs().round().max(1.) * lines.signum()) as isize);
            cx.invalidate();
        }
        cx.stop_propagation();
    }

    fn column(&mut self, i: usize, card: Card, connections: &connections::Connections, metrics: Metrics, cx: &mut Cx<ArmadaApp>) -> Element {
        let grid = self.grid.unwrap();
        let key = card.key.clone();
        let focus = &self.focus[&key];
        let focused = focus.is_focused(cx);
        let lead = card.project.lead.as_ref();
        let handle = lead.map_or(tr("No lead"), |l| l.handle.as_str());
        let label = format!("{} · {} · {} · {}", card.project.name, card.host, handle, card.status);
        let mut value = olo_kit::tr!("Needs You ({})", card.project.requests.len());
        let tile = card.tile(connections);
        let frame = tile.as_ref().and_then(|t| {
            let w = self.interests.get(&key.host)?;
            if !w.visible.active().contains(t) {
                return None;
            }
            Some(w.lease.as_ref()?.screen(t))
        });
        let (cw, ch) = metrics.cell;
        let cols = (((grid.width - 4. * m::TIGHT) / cw).floor() as usize).max(2);
        let rows = (((f32::from(self.bounds.size.height) - grid::HEADER - 2. * m::TIGHT) / ch).floor() as usize).max(1);
        let mut fixed = false;
        let mut paused = false;
        let stopped = lead.is_some_and(|l| l.state == State::Stopped);
        let body = if let (Some(tile), Some(Ok(Some(f)))) = (tile, &frame) {
            let reader = self.readers.entry(key.clone()).or_default();
            let view = reader.update(tile, f.clone(), cols, rows);
            fixed = view.screen.fixed;
            paused = reader.paused;
            if fixed {
                value.push_str(&format!(" · {}", tr("Fixed grid")));
            }
            if !f.complete() {
                value.push_str(&format!(" · {} · {}", olo_kit::tr!("Cropped to {} × {}", f.cols, f.rows), tr("Update required")));
            }
            if let Some(row) = view.reading {
                value.push_str(&format!(" · {}", view.screen.read(row)));
            }
            canvas(move |g, b| view.paint(g, b, &metrics, focused)).size_full().into_element()
        } else {
            self.readers.remove(&key);
            let (text, action) = if !card.live {
                (tr("Disconnected").to_owned(), Some(("Reconnect", Message::Open(Key { host: key.host.clone(), tree: String::new(), link: Link::Reconnect }))))
            } else if stopped {
                (olo_kit::tr!("{} is stopped", card.project.name), Some(("Open Project", Message::Open(key.clone()))))
            } else if connections.preview(&key.host).is_none() {
                (tr("Update required").to_owned(), None)
            } else if lead.is_none_or(|l| l.run.is_none() || l.spawn.is_none()) || matches!(frame, Some(Err(()))) {
                (tr("Preview unavailable").to_owned(), None)
            } else {
                (String::new(), None)
            };
            let info = div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(m::SPACING))
                .size_full()
                .children((stopped && card.live && rows > 10).then(|| {
                    canvas(|g, r| {
                        let p = theme::palette();
                        g.paint_quad(olo_kit::fill(r, style::c(p.panel_background)).corner_radii(px(22.)));
                        style::fill_rect(g, style::snap_centred(g, r.center(), 16., 16.), style::c(p.panel_text));
                    })
                    .w(px(44.))
                    .h(px(44.))
                }))
                .child(StringView::new(text).bold(true).cut(true).centred(true))
                .children((stopped && card.live && rows > 8).then(|| StringView::new("Open the project to start its lead.").dim(true)))
                .children(action.map(|(label, msg)| Button::new(label).on_click(cx.msg(Msg::Helm(msg)))));
            div()
                .relative()
                .size_full()
                .child(
                    canvas(move |g, b| {
                        let p = theme::palette();
                        style::fill_rect(g, b, style::c(p.document_background));
                        style::sunken(g, b, &p, focused);
                    })
                    .absolute()
                    .inset_0(),
                )
                .child(info)
                .into_element()
        };
        let host = if fixed { tr("Fixed grid").to_owned() } else { card.host.clone() };
        let live = card.live;
        let heading = canvas(move |g, b| {
            let lead = card.project.lead.as_ref();
            let dot = match lead.map(|l| l.state) {
                Some(State::Blocked) => StatusMark::Warning,
                Some(State::Working | State::Starting | State::Draining) => StatusMark::Doing,
                _ => StatusMark::Off,
            };
            Heading { project: &card.project.name, host: &host, requests: card.project.requests.len() as u32, handle: lead.map_or("", |l| l.handle.as_str()), fixed, status: &card.status, dot }
                .paint(g, b);
        })
        .h_full()
        .flex_1()
        .min_w_0();
        let mut head = div()
            .flex()
            .relative()
            .items_center()
            .h(px(grid::HEADER))
            .w_full()
            .flex_shrink_0()
            .pr(px(m::TIGHT))
            .child(
                canvas(|g, r| {
                    let p = theme::palette();
                    style::fill_rect(g, r, style::c(p.panel_background));
                    style::raised(g, r, &p);
                })
                .absolute()
                .inset_0(),
            )
            .child(heading);
        if paused {
            let k = key.clone();
            head = head
                .child(Button::new("Go Live").id(format!("resume-{}", style::key(&key))).on_click(cx.listener(move |app: &mut ArmadaApp, _, cx| {
                    app.helm.deck.readers.remove(&k);
                    cx.invalidate();
                })))
                .child(div().w(px(m::TIGHT)));
        }
        if live && !stopped {
            let k = key.clone();
            head = head.child(Button::new("Open").id(format!("open-{}", style::key(&key))).on_click(cx.listener(move |app: &mut ArmadaApp, _, cx| {
                app.helm.deck.jump(i, cx);
                app.helm_message(Message::Open(k.clone()), cx);
            })));
        }
        let target = div()
            .absolute()
            .left(px(i as f32 * grid.pitch - self.left))
            .top(px(0.))
            .w(px(grid.width))
            .h_full()
            .flex()
            .flex_col()
            .id(format!("helm-tile-{}", style::key(&key)))
            .track_focus(focus)
            .on_focus_changed(cx.listener(|_: &mut ArmadaApp, _: &bool, cx| cx.invalidate()))
            .tab_stop()
            .agent("Button", label.clone())
            .agent_value(value)
            .agent_clickable(true)
            .agent_selected(Some(focused))
            .on_click(cx.listener(move |app: &mut ArmadaApp, _, cx| app.helm.deck.jump(i, cx)))
            .on_scroll_wheel(cx.listener(move |app: &mut ArmadaApp, ev, cx| app.helm.deck.wheel(i, ev, ch, cx)))
            .on_key_down(cx.listener(move |app: &mut ArmadaApp, ev: &olo_kit::KeyDownEvent, cx| {
                if !app.helm.deck.focus.get(&key).is_some_and(|f| f.is_focused(cx)) {
                    return;
                }
                if live && !ev.keystroke.modifiers.modified() && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    app.helm_message(Message::Open(key.clone()), cx);
                } else {
                    app.helm.deck.keyboard(i, ev, cx);
                }
            }))
            .child(head)
            .child(div().w_full().min_h_0().flex_1().child(body));
        olo_kit::tip::on(target.into_element(), format!("lead-tip-{i}"), label)
    }

    pub(super) fn body(&mut self, strip: Strip, connections: &connections::Connections, metrics: Metrics, width: f32, cx: &mut Cx<ArmadaApp>) -> Element {
        let Strip { cards, complete, requests: count, empty } = strip;
        let grid = Grid::new(width, cards.len(), metrics.cell.0);
        self.arrange(grid, &cards, complete, cx);
        self.watches(&cards, grid, connections, cx);
        let visible = grid.visible(self.left);
        self.readers.retain(|k, _| self.keys[visible.clone()].contains(k));
        let overflow = grid.extent > 0.;
        let narrow = width < 510.;
        let mut head = div().flex().w_full().items_center().flex_shrink_0().gap(px(m::SPACING)).h(px(m::CONTROL_HEIGHT)).child(StringView::new("Lead terminals").bold(true));
        if !narrow {
            head = head.child(StringView::new("Read only").dim(true));
        }
        if count > 0 {
            head = head.child(olo_kit::widgets::LinkButton::new(olo_kit::tr!("Needs You ({})", count)).on_click(cx.msg(Msg::Helm(Message::Page(Page::Needs)))));
        }
        head = head.child(div().flex_1());
        let start = visible.start;
        let end = visible.end;
        let range = StringView::new(if end == start + 1 { olo_kit::tr!("{} of {}", end, cards.len()) } else { olo_kit::tr!("{} to {} of {}", start + 1, end, cards.len()) }).small(true).dim(true);
        let mut bar = div().flex().items_center().gap(px(m::TIGHT)).w_full().h(px(SCROLL_BAR)).flex_shrink_0().child(div().flex_1().min_w_0().h_full().child(ScrollBar::horizontal(&self.scroll)));
        if overflow {
            if narrow {
                bar = bar.child(range);
            } else {
                head = head.child(range);
            }
            let arrows = div()
                .flex()
                .child(ArrowButton::back("Previous lead").enabled(start > 0).on_click(cx.listener(move |app: &mut ArmadaApp, _, cx| app.helm.deck.jump(start.saturating_sub(1), cx))))
                .child(ArrowButton::on("Next lead").enabled(end < cards.len()).on_click(cx.listener(move |app: &mut ArmadaApp, _, cx| app.helm.deck.jump(end, cx))));
            head = head.child(arrows);
        }
        let mut strip = div()
            .relative()
            .overflow_hidden()
            .flex_1()
            .min_h_0()
            .w_full()
            .id("helm-grid")
            .on_bounds_changed(cx.listener(|app: &mut ArmadaApp, b: &Bounds<Pixels>, cx| {
                if app.helm.deck.bounds != *b {
                    app.helm.deck.bounds = *b;
                    cx.invalidate();
                }
            }))
            .on_scroll_of(&self.scroll, cx.listener(|app: &mut ArmadaApp, at: &olo_kit::Point<Pixels>, cx| app.helm.deck.pan(-f32::from(at.x), cx)));
        self.scroll.set_extent(cx, self.bounds, size(px(grid.extent), px(0.)), point(px(-self.left), px(0.)));
        if cards.is_empty() {
            let (title, detail, action) = empty;
            strip = strip
                .child(
                    canvas(|g, r| {
                        let p = theme::palette();
                        style::fill_rect(g, r, style::c(p.document_background));
                        style::sunken(g, r, &p, false);
                    })
                    .absolute()
                    .inset_0(),
                )
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(m::SPACING))
                .children((f32::from(self.bounds.size.height) > 190.).then(|| {
                    canvas(|g, r| {
                        let p = theme::palette();
                        for i in 0..3 {
                            let x = r.left() + px(i as f32 * 16.);
                            let b = Bounds { origin: point(x, r.top()), size: size(px(14.), r.size.height) };
                            style::fill_rect(g, b, style::c(p.panel_background));
                            style::sunken(g, b, &p, false);
                            style::hline(g, x, b.right(), r.top() + px(8.), style::c(p.panel_text));
                        }
                    })
                    .w(px(46.))
                    .h(px(36.))
                }))
                .child(StringView::new(title).bold(true))
                .children((!detail.is_empty()).then(|| StringView::new(detail).dim(true)))
                .children(action.map(|(text, msg)| Button::new(text).on_click(cx.msg(Msg::Helm(msg)))));
        } else {
            for (i, card) in cards.into_iter().enumerate().take(visible.end).skip(visible.start) {
                strip = strip.child(self.column(i, card, connections, metrics.clone(), cx));
            }
        }
        div().size_full().flex().flex_col().gap(px(m::TIGHT)).child(head).child(strip).children(overflow.then_some(bar)).into_element()
    }
}
