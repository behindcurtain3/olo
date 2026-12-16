//! One focus target per project. The grid owns scrolling and the window
//! owns its interests in the shared host streams.
use super::*;
use grid::{Body, Grid, Heading, Visible};
use olo_armada_proto::helm::State;
use olo_armada_proto::helm_preview::{LEGACY, Tile, VERSION, WHOLE};
use olo_kit::{
    FocusHandle, ScrollHandle,
    widgets::{SCROLL_BAR, ScrollView},
    words::tr,
};
use std::time::Instant;

pub(super) struct Card {
    pub key: Key,
    pub host: String,
    pub project: Arc<Project>,
    pub status: String,
    pub live: bool,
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
    wanted: Vec<Tile>,
    lease: Option<stream::Lease>,
}

#[derive(Default)]
pub(crate) struct Deck {
    scroll: ScrollHandle,
    size: (f32, f32),
    grid: Option<Grid>,
    keys: Vec<Key>,
    focus: HashMap<Key, FocusHandle>,
    restoring: Option<Position>,
    top: f32,
    interests: HashMap<String, Interest>,
    timer: Option<olo_kit::TimerId>,
    moved: bool,
}

impl Deck {
    pub(super) fn position(&self, cx: &Cx<ArmadaApp>) -> Position {
        if let Some(pos) = &self.restoring {
            return pos.clone();
        }
        Position { first: self.grid.and_then(|g| self.keys.get(g.visible(self.top).start)).cloned(), focused: self.keys.iter().find(|k| self.focus[*k].is_focused(cx)).cloned() }
    }

    pub(super) fn restore(&mut self, pos: Position) {
        self.restoring = Some(pos);
    }

    pub(crate) fn hide(&mut self, cx: &mut Cx<ArmadaApp>) {
        self.interests.clear();
        self.moved = false;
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
        for card in &cards[grid.visible(self.top)] {
            if let Some(tile) = card.tile(connections) {
                wanted.entry(card.key.host.clone()).or_default().push(tile);
            }
        }
        self.interests.retain(|id, _| wanted.contains_key(id) && connections.preview(id).is_some());
        let now = Instant::now();
        let moved = std::mem::take(&mut self.moved);
        for (id, tiles) in wanted {
            let Some((host, conn, epoch, generation, _)) = connections.preview(&id) else { continue };
            let watching = self.interests.entry(id).or_default();
            if watching.lease.as_ref().is_some_and(|l| !l.matches(epoch, generation)) {
                *watching = Interest::default();
            }
            if moved || watching.wanted != tiles {
                watching.wanted.clone_from(&tiles);
                watching.visible.replace(tiles, moved, now);
            } else {
                watching.visible.settle(now);
            }
            let visible = watching.visible.active();
            if let Some(lease) = &watching.lease {
                lease.replace(visible);
            } else if !visible.is_empty() {
                watching.lease = Some(stream::Lease::start(host, conn.clone(), epoch, generation, visible.to_vec(), cx.messenger()));
            }
        }
        if moved && let Some(timer) = self.timer.take() {
            cx.cancel(timer);
        }
        if self.timer.is_none()
            && let Some(next) = self.interests.values().filter_map(|i| i.visible.deadline).min()
        {
            self.timer = Some(cx.after_do(next.saturating_duration_since(now), |app, cx| {
                app.helm.deck.timer = None;
                cx.invalidate();
            }));
        }
    }

    fn reveal(&mut self, i: usize, cx: &mut Cx<ArmadaApp>) {
        let Some(grid) = self.grid else { return };
        let rect = grid.bounds(i);
        let top = self.top.min(f32::from(rect.top())).max(f32::from(rect.bottom()) - self.size.1);
        if top != self.top {
            self.top = top;
            self.scroll.set_offset_once_laid_out(cx, point(px(0.), px(-top)));
        }
        cx.invalidate();
    }

    fn arrange(&mut self, grid: Grid, cards: &[Card], complete: bool, cx: &mut Cx<ArmadaApp>) {
        let changed = self.grid.is_none_or(|g| g.columns != grid.columns || g.height != grid.height) || self.keys.iter().ne(cards.iter().map(|c| &c.key));
        if changed || (complete && self.restoring.is_some()) {
            let was = self.position(cx);
            let mut focus = std::mem::take(&mut self.focus);
            self.keys = cards.iter().map(|c| c.key.clone()).collect();
            self.focus = self.keys.iter().map(|k| (k.clone(), focus.remove(k).unwrap_or_default())).collect();
            self.grid = Some(grid);
            if complete || self.restoring.is_none() {
                self.restoring = None;
                self.top = was.first.as_ref().and_then(|k| grid.restore(&self.keys, k)).unwrap_or(0.);
                self.scroll.set_offset_once_laid_out(cx, point(px(0.), px(-self.top)));
                if let Some(key) = was.focused {
                    if let Some(i) = self.keys.iter().position(|k| *k == key) {
                        self.focus[&key].focus(cx);
                        self.reveal(i, cx);
                    } else {
                        cx.blur();
                    }
                }
            }
        }
        self.grid = Some(grid);
    }

    pub(super) fn body(
        &mut self,
        cards: Vec<Card>,
        connections: &connections::Connections,
        complete: bool,
        metrics: olo_rex_term::terminal_pane::Metrics,
        cx: &mut Cx<ArmadaApp>,
    ) -> (Element, String, Option<Key>) {
        let (width, height) = self.size;
        let grid = Grid::new((width - SCROLL_BAR).max(0.), height, cards.len());
        self.arrange(grid, &cards, complete && height > 0., cx);
        self.watches(&cards, grid, connections, cx);
        let visible = grid.visible(self.top);
        // Choose from the cards we are about to draw. A saved position can
        // still refer to a host that the current filter excludes.
        let mut selected = cards.get(visible.start).or_else(|| cards.first()).map(|c| c.key.clone());
        let range = if visible.is_empty() { String::new() } else { format!("{}…{} / {}", visible.start + 1, visible.end, cards.len()) };
        let mut content = div().relative().w_full().flex_shrink_0().h(px(grid.extent));
        for (i, card) in cards.into_iter().enumerate() {
            let key = card.key.clone();
            let focus = &self.focus[&key];
            let focused = focus.is_focused(cx);
            if focused {
                selected = Some(key.clone());
            }
            let rect = grid.bounds(i);
            let lead = card.project.lead.as_ref();
            let handle = lead.map_or_else(|| tr("No lead"), |l| l.handle.as_str());
            let action = if !card.live {
                "Disconnected"
            } else if lead.is_none() {
                "Status Board"
            } else {
                "Open Agent"
            };
            let label = format!("{} · {} · {} · {}", card.project.name, card.host, handle, tr(action));
            let onscreen = visible.contains(&i);
            let frame = onscreen.then(|| card.tile(connections)).flatten().and_then(|t| {
                let watching = self.interests.get(&card.key.host)?;
                if !watching.visible.active().contains(&t) {
                    return None;
                }
                Some(watching.lease.as_ref()?.screen(&t))
            });
            let partial = match &frame {
                Some(Ok(Some(f))) if !f.complete() => Some(format!("{} · {}", olo_kit::tr!("Cropped to {} × {}", f.cols, f.rows), tr("Update required"))),
                _ => None,
            };
            let mut value = format!("{} · {}", card.status, olo_kit::tr!("Needs You ({})", card.project.requests.len()));
            if let Some(hint) = &partial {
                value.push_str(" · ");
                value.push_str(hint);
            }
            let mut target = div()
                .absolute()
                .left(rect.left())
                .top(rect.top())
                .w(rect.size.width)
                .h(rect.size.height)
                .id(format!("helm-tile-{}", style::key(&key)))
                .track_focus(focus)
                .tab_stop()
                .agent("Button", label)
                .agent_value(value)
                .agent_clickable(card.live)
                .agent_selected(Some(focused))
                .disabled(!card.live)
                .unfaded()
                .on_focus_changed(cx.listener(move |app: &mut ArmadaApp, on: &bool, cx| {
                    if *on {
                        app.helm.deck.reveal(i, cx);
                    } else {
                        cx.invalidate();
                    }
                }))
                .on_click(cx.msg(Msg::Helm(Message::Open(key.clone()))))
                .on_key_down(cx.listener(move |app: &mut ArmadaApp, ev: &olo_kit::KeyDownEvent, cx| {
                    if ev.keystroke.modifiers.modified() {
                        return;
                    }
                    let deck = &mut app.helm.deck;
                    let delta = match ev.keystroke.key.as_str() {
                        "enter" | "space" => {
                            cx.stop_propagation();
                            app.helm_message(Message::Open(key.clone()), cx);
                            return;
                        }
                        "up" => -(grid.columns as isize),
                        "down" => grid.columns as isize,
                        "left" => -1,
                        "right" => 1,
                        _ => return,
                    };
                    cx.stop_propagation();
                    if let Some(j) = i.checked_add_signed(delta)
                        && let Some(k) = deck.keys.get(j)
                    {
                        let next = &deck.focus[k];
                        next.focus(cx);
                        // The focus listener cannot re-enter this view while
                        // it handles the arrow key.
                        if next.is_focused(cx) {
                            deck.reveal(j, cx);
                        }
                    }
                }));
            if onscreen || (i < visible.start && f32::from(rect.bottom()) > self.top) || (i >= visible.end && f32::from(rect.top()) < self.top + height) {
                let supported = connections.preview(&card.key.host).is_some();
                let metrics = metrics.clone();
                target = target.child(
                    canvas(move |g, b| {
                        let lead = card.project.lead.as_ref();
                        let dot = match lead.map(|l| l.state) {
                            Some(State::Blocked) => StatusMark::Warning,
                            Some(State::Working | State::Starting | State::Draining) => StatusMark::Doing,
                            _ => StatusMark::Off,
                        };
                        let heading = Heading {
                            project: &card.project.name,
                            host: &card.host,
                            requests: card.project.requests.len() as u32,
                            handle: lead.map_or("", |l| l.handle.as_str()),
                            status: &card.status,
                            dot,
                        };
                        let body = match lead {
                            _ if !card.live => Body::Disconnected(tr("Disconnected")),
                            None => Body::Stopped(tr("No lead")),
                            Some(l) if l.state == State::Stopped => Body::Stopped(if l.note.is_empty() { tr("Stopped") } else { &l.note }),
                            _ if !supported => Body::OlderHost(tr("Update required")),
                            Some(l) if l.run.is_none() || l.spawn.is_none() => Body::Stale(tr("Preview unavailable")),
                            _ => match &frame {
                                Some(Ok(Some(f))) => Body::Live(f, &metrics, partial.as_deref()),
                                Some(Err(())) => Body::Stale(tr("Preview unavailable")),
                                _ => Body::Waiting,
                            },
                        };
                        grid.paint(g, b, &heading, body, focused);
                    })
                    .size_full(),
                );
            }
            content = content.child(target);
        }
        let scroll = ScrollView::new(&self.scroll)
            .border(false)
            .on_scroll(cx.listener(|app: &mut ArmadaApp, at: &olo_kit::Point<Pixels>, cx| {
                let deck = &mut app.helm.deck;
                let top = (-f32::from(at.y)).max(0.);
                if (top - deck.top).abs() > 0.01 {
                    deck.moved = true;
                    deck.restoring = None;
                    deck.top = top;
                    cx.invalidate();
                }
            }))
            .child(content);
        let holder = div().size_full().id("helm-grid").on_bounds_changed(cx.listener(|app: &mut ArmadaApp, bounds: &Bounds<Pixels>, cx| {
            let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            if app.helm.deck.size != size {
                app.helm.deck.size = size;
                cx.invalidate();
            }
        }));
        let element = if self.keys.is_empty() { holder.child(StringView::new("No projects").dim(true)) } else { holder.child(scroll) };
        (element, range, selected)
    }
}
