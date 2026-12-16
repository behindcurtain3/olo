//! Two independent lists. Their keys name the destination the person saw
//! when pressing a row. Their positions are relative to the top visible ID.
use super::*;
use crate::shell;
use olo_armada_proto::helm::{Need, State};
use olo_kit::{widgets::PaneSwitch, words::tr};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Position {
    first: Option<Key>,
    offset: f32,
    selected: Option<Key>,
    focused: bool,
}

struct List {
    model: ListModel,
    keys: Rc<Vec<Key>>,
    height: f32,
    restoring: Option<Position>,
}

impl Default for List {
    fn default() -> Self {
        Self { model: ListModel::new(false), keys: Rc::default(), height: 1.0, restoring: None }
    }
}

impl List {
    fn position(&self, cx: &Cx<ArmadaApp>) -> Position {
        if let Some(p) = &self.restoring {
            return p.clone();
        }
        let y = (-f32::from(self.model.scroll().offset().y)).max(0.0);
        Position {
            first: self.keys.get((y / self.height) as usize).cloned(),
            offset: y % self.height,
            selected: self.model.state().single().and_then(|i| self.keys.get(i)).cloned(),
            focused: self.model.is_focused(cx),
        }
    }

    fn arrange(&mut self, rows: &[Row], height: f32, complete: bool, cx: &mut Cx<ArmadaApp>) {
        if self.height == height && self.restoring.is_none() && self.keys.iter().eq(rows.iter().map(|r| &r.key)) {
            return;
        }
        let was = self.position(cx);
        self.keys = Rc::new(rows.iter().map(|r| r.key.clone()).collect());
        self.height = height;
        let find = |key: &Key| self.keys.iter().position(|k| k == key);
        let mut state = self.model.state_mut();
        state.selected.clear();
        state.anchor = None;
        state.cursor = None;
        // Wait for all hosts before restoring a scroll offset.
        if self.restoring.is_some() && !complete {
            drop(state);
            self.model.scroll().set_offset(cx, point(px(0.), px(0.)));
            return;
        }
        if let Some(index) = was.selected.as_ref().and_then(find).or_else(|| rows.iter().position(|r| r.key.link != Link::Unavailable)) {
            state.select(index)
        }
        drop(state);
        let top = was.first.as_ref().and_then(find);
        if self.restoring.take().is_some() || top.is_some() {
            let offset = top.map_or(0.0, |i| i as f32 * height + was.offset.min(height));
            self.model.scroll().set_offset_once_laid_out(cx, point(px(0.), px(-offset)));
        }
    }
}

#[derive(Default)]
pub(super) struct Table {
    requests: List,
    projects: List,
}

impl Table {
    pub fn cancel_restore(&mut self) {
        self.projects.restoring = None;
        self.requests.restoring = None;
    }

    pub fn save(&self, state: &mut ViewState, cx: &Cx<ArmadaApp>) {
        state.projects = self.projects.position(cx);
        state.requests = self.requests.position(cx);
    }

    pub fn restore(&mut self, view: &ViewState, cx: &mut Cx<ArmadaApp>) {
        self.projects.restoring = Some(view.projects.clone());
        self.requests.restoring = Some(view.requests.clone());
        if view.projects.focused {
            self.projects.model.focus(cx);
        }
        if view.requests.focused {
            self.requests.model.focus(cx);
        }
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Tone {
    Normal,

    Quiet,
    Alert,
    Error,
    Work,
}

#[derive(Hash)]
struct Row {
    key: Key,
    title: String,
    second: String,
    main: String,
    sub: String,
    agent: String,
    detail: String,
    highlight: String,
    tone: Tone,
    counts: Option<[usize; 6]>,
    at: i64,
    action: &'static str,
    priority: u8,
}

impl Row {
    fn new(key: Key, title: String) -> Self {
        Self {
            key,
            title,
            second: String::new(),
            main: String::new(),
            sub: String::new(),
            agent: String::new(),
            detail: String::new(),
            highlight: String::new(),
            tone: Tone::Normal,
            counts: None,
            at: 0,
            action: "",
            priority: 0,
        }
    }

    fn project(host: &str, p: &Project, live: bool) -> Self {
        let link = if live { Link::Project(p.lead.as_ref().map(|l| l.id.clone())) } else { Link::Unavailable };
        let mut row = Self::new(Key { host: host.into(), tree: p.tree.clone(), link }, p.name.clone());
        if !live {
            row.main = tr("Unavailable").into();
            row.tone = Tone::Quiet;
            return row;
        }
        row.counts = Some([p.requests.len(), p.working, p.idle, p.blocked, p.stopped, p.jobs]);
        if let Some(lead) = &p.lead {
            row.second.clone_from(&lead.handle);
            let (word, tone) = match lead.state {
                State::Starting => ("Starting", Tone::Work),
                State::Working => ("Working", Tone::Work),
                State::Draining => ("Draining", Tone::Work),
                State::Idle => ("Idle", Tone::Quiet),
                State::Paused => ("Paused", Tone::Quiet),
                State::Blocked => ("Blocked", Tone::Alert),
                State::Stopped => ("Stopped", Tone::Quiet),
                State::Unknown => ("Unknown", Tone::Quiet),
            };
            row.tone = tone;
            row.main = tr(word).into();
            row.sub.clone_from(&lead.note);
        } else {
            row.main = tr("No lead").into();
            row.tone = Tone::Quiet;
        }
        row.highlight.clone_from(&p.highlight);
        if let Some(m) = &p.latest {
            use olo_armada_proto::helm::What;
            let (who, object) = (&m.by, &m.text);
            row.detail = match m.what {
                What::Pinned => olo_kit::tr!("{} pinned “{}”", who, object),
                What::Unpinned => olo_kit::tr!("{} removed the pin “{}”", who, object),
                What::Decision => olo_kit::tr!("{} asks you to decide: {}", who, object),
                What::Started => olo_kit::tr!("{} started {}", who, object),
                What::Stopped => olo_kit::tr!("{} stopped {}", who, object),
                What::Resumed => olo_kit::tr!("{} resumed {}", who, object),
                What::Lead => olo_kit::tr!("{} made {} the project’s lead", who, object),
                What::Exited => olo_kit::tr!("{} stopped: it exited with code {}", who, object),
                What::Board => format!("{} · {}", tr("Status Board"), object),
                What::Sent => format!("{} · {}", tr("File sent"), object),
                What::Updated => format!("{} · {}", tr("Updated"), object),
                What::Renamed => format!("{} · {}", tr("Renamed"), object),
                What::Passed => olo_kit::tr!("Job {} passed", object),
                What::Cancelled => olo_kit::tr!("Job {} was cancelled", object),
                What::Failed => format!("{} · {}", tr("Job failed"), object),
            };
            row.at = m.at;
        }
        row
    }

    fn request(host: &str, label: &str, p: &Project, n: &Need) -> Self {
        let key = Key { host: host.into(), tree: p.tree.clone(), link: Link::Request(n.target.clone()) };
        let mut row = Self::new(key, p.name.clone());
        row.second = label.into();
        row.agent = n.by.clone().unwrap_or_default();
        row.sub.clone_from(&n.text);
        row.at = n.at;
        let (priority, word, action) = match &n.target {
            Target::Agent { reason, .. } => match reason {
                Reason::Approval(_) => (2, "Approval", "Review…"),
                Reason::Question(_) => (2, "Question", "Open Agent"),
                Reason::Choice => (2, "Choose a response", "Open Agent"),
                Reason::Conversation => (2, "Choose a conversation", "Open Agent"),
                Reason::Quota(reset) => {
                    if let Some(time) = reset {
                        row.sub = olo_kit::tr!("Resets at {}", clock(*time));
                    }
                    (1, "Quota reached", "Open Agent")
                }
                Reason::Exit(code) => {
                    row.sub = olo_kit::tr!("Exited with code {}", code);
                    (1, "Agent stopped", "Open Agent")
                }
                Reason::CutOff => (1, "Cut off", "Open Agent"),
                Reason::Filter => (1, "Content filter", "Open Agent"),
                Reason::SignIn => {
                    row.sub = tr("Sign in again to continue.").into();
                    (1, "Sign-in expired", "Providers")
                }
            },
            Target::Decision { .. } => (3, "Decision", "Open Status"),
            Target::Job { failed: true, .. } => (2, "Job failed", "Open Job"),
            Target::Job { .. } => {
                row.sub = olo_kit::tr!("{} may be waiting for input", n.text);
                (2, "Job input", "Open Job")
            }
            Target::Pin { .. } => (3, "Pin review", "Open Pin"),
            Target::Activity { .. } => {
                if !row.sub.is_empty() {
                    row.sub = format!("{} · {}", tr("Choose a conversation"), row.sub);
                }
                (4, "Needs you", "Open Activity")
            }
        };
        row.priority = priority;
        row.tone = match priority {
            1 => Tone::Error,
            4 => Tone::Normal,
            _ => Tone::Alert,
        };
        row.main = tr(word).into();
        row.action = action;
        row
    }
}

fn clock(at: i64) -> String {
    olo_kit::when::ahead(at.div_euclid(1000), olo_kit::when::now(), olo_kit::when::twenty_four_hour())
}

fn age(at: i64, now: i64) -> String {
    if at <= 0 {
        return String::new();
    }
    board::said_of_age(Duration::from_millis(now.saturating_sub(at).max(0) as u64))
}

#[derive(Default)]
pub(super) struct Rows {
    requests: Vec<Row>,
    pub(super) cards: Vec<tiles::Card>,
    projects: Vec<Row>,
    shown: usize,
    waiting: bool,
    incomplete: bool,
    totals: [usize; 5],
    unfiltered: usize,
    problems: Vec<Key>,
}

impl ArmadaApp {
    pub(super) fn helm_rows(&self, now: i64) -> Rows {
        let view = &self.helm.view;
        let query = view.query.to_lowercase();
        let tiles = self.active_tiles();
        let mut rows = Rows::default();
        let mut keys = HashSet::new();
        for host in &self.config.hosts {
            let id = &host.id;
            if view.host.as_ref().is_some_and(|only| only != id) {
                continue;
            }
            let name = host.shown_label();
            let blank = Book::default();
            let (book, older) = self.connections.helm(id).unwrap_or((&blank, false));
            let failed = book.failed || self.connections.unreachable(id);
            let held = book.host.hold_until.is_some_and(|until| until > now);
            let issue = if older {
                Some((Link::Update, "Update required", tr("Update this host to see its projects in Helm.").to_owned(), "Update…"))
            } else if failed {
                let last = if book.last > 0 { olo_kit::tr!("Last connected {}", age(book.last, now)) } else { tr("Disconnected").to_owned() };
                Some((Link::Reconnect, "Host unreachable", last, "Reconnect"))
            } else if held || !book.host.blocked.is_empty() {
                let reason = if held { book.host.hold_reason.clone().unwrap_or_else(|| tr("Update on hold").to_owned()) } else { book.host.blocked.join(", ") };
                Some((Link::Update, "Update on hold", reason, "Update…"))
            } else {
                None
            };
            let host_key = |link| Key { host: id.clone(), tree: String::new(), link };
            let waiting = !older && !failed && (!book.live || book.host.reading);
            rows.waiting |= waiting;
            rows.incomplete |= !book.live || book.host.reading;
            if let Some((link, why, detail, action)) = issue {
                let mut r = Row::new(host_key(link), name.clone());
                r.main = tr(why).into();
                r.sub = detail;
                r.action = action;
                r.at = book.last;
                r.tone = Tone::Error;
                r.priority = 1;
                rows.problems.push(r.key.clone());
                rows.requests.push(r);
            }
            for p in &book.projects {
                let hit = |s: &str| s.to_lowercase().contains(&query);
                let matches = query.is_empty() || hit(&p.name) || hit(&name) || p.handles.iter().any(|h| hit(h)) || p.requests.iter().any(|r| hit(&r.text) || r.by.as_deref().is_some_and(hit));
                let excluded = view.page == Page::Overview && ((view.needs && (!book.live || p.requests.is_empty())) || (view.active_only && p.working + p.idle + p.blocked + p.jobs == 0));
                if tiles && (p.lead.is_some() || !book.live) {
                    let row = Row::project(id, p, book.live);
                    rows.cards.push(tiles::Card { key: row.key, host: name.clone(), project: p.clone(), status: row.main, live: book.live, filtered: excluded || !matches });
                }
                if excluded {
                    continue;
                }
                if !matches {
                    rows.unfiltered += p.requests.len();
                    continue;
                }

                rows.shown += 1;
                if !tiles {
                    let mut project = Row::project(id, p, book.live);
                    project.agent = std::mem::replace(&mut project.second, name.clone());
                    if let Some([_, a, b, c, d, e]) = project.counts {
                        for (sum, count) in rows.totals.iter_mut().zip([a, b, c, d, e]) {
                            *sum += count;
                        }
                    }
                    rows.projects.push(project);
                }
                for need in &p.requests {
                    let row = Row::request(id, &name, p, need);
                    if keys.insert(row.key.clone()) {
                        rows.requests.push(row);
                    }
                }
            }
        }
        rows.cards.sort_by(|a, b| (&a.host, &a.key.host, &a.project.name).cmp(&(&b.host, &b.key.host, &b.project.name)));
        rows.requests.sort_by_key(|r| (r.priority, r.at));
        rows
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Field {
    Name,
    State,
    Count(usize),
    Latest,
    Age,
    Reason,
    By,
    Detail,
}

// Measure each age format in the window's language. Using the ages in
// the current rows would move the columns when a host sends an update.
fn age_width() -> f32 {
    let font = style::ui_font(FontWeight::NORMAL);
    let widest = [0, 58 * 60, 23 * 3600, 8888 * 86_400]
        .into_iter()
        .map(|seconds| board::said_of_age(Duration::from_secs(seconds)))
        .map(|label| f32::from(style::text_width(label, style::PLAIN_SIZE, font.clone())))
        .fold(0., f32::max);
    widest.ceil() + 2. * m::CELL_INSET + 1.
}

fn columns(needs: bool, width: f32, dated: bool) -> (Vec<Field>, Vec<Column>) {
    use Field::*;
    let room = width - olo_kit::widgets::SCROLL_BAR - 4.;
    let mut cols = Vec::new();
    let mut left = room;
    let mut add = |field, label: &'static str, min: f32, reserve: f32| {
        let mut c = Column::new(label, min).no_sort().fits_title();
        if matches!(field, Count(_) | Age) {
            c = c.right();
        }
        if left < c.width + reserve {
            return false;
        }
        left -= c.width;
        cols.push((field, c));
        true
    };
    if needs {
        add(Reason, "Request", 135., 0.);
        add(Name, "Project", 110., 0.);
        if add(Detail, "Details", 140., 0.) {
            add(By, "Agent", 106., 0.);
            add(Age, "Requested", age_width().max(87.), 0.);
        }
    } else {
        add(Name, "Project", 112., 0.);
        add(State, "Lead", 150., 0.);
        for (i, title) in ["Working", "Idle", "Blocked", "Stopped", "Jobs"].into_iter().enumerate() {
            if !add(Count(i + 1), title, 64., 0.) {
                break;
            }
        }
        if add(Latest, "Latest activity", 166., 0.) && dated {
            add(Age, "Updated", age_width().max(86.), 0.);
        }
    }
    let order = |f| match f {
        Reason => 0,
        Name => 1,
        By => 2,
        State | Detail => 3,
        Count(i) => 4 + i,
        Latest => 10,
        Age => 11,
    };
    cols.sort_by_key(|(field, _)| order(*field));
    let weight = |f| match f {
        Name => 1.,
        State => 1.,
        Latest => 3.,
        Detail => 6.,
        Reason => 0.6,
        _ => 0.,
    };
    let weights = cols.iter().map(|(f, _)| weight(*f)).sum::<f32>();
    // A group paints right up to its neighbour. Round shared edges
    // once, so two cells cannot miss a device pixel between them.
    let scale = olo_kit::scale_factor();
    let (mut end, mut start) = (0., 0.);
    for (field, c) in &mut cols {
        end += c.width + left.max(0.) * weight(*field) / weights;
        let edge = (end * scale).round() / scale;
        c.width = edge - start;
        start = edge;
    }
    cols.into_iter().unzip()
}

fn draw(row: &Row, fields: &[Field], cell: &mut Cell, g: &mut Painter, now: i64, needs: bool) {
    use Field::*;
    let palette = theme::palette();
    let p = &palette;
    let quiet = if cell.selected { cell.text_color } else { style::secondary_text(p) };
    let bold = style::ui_font(FontWeight::BOLD);
    let regular = style::ui_font(FontWeight::NORMAL);
    let field = fields[cell.column];
    let mark = match row.tone {
        Tone::Normal => None,
        Tone::Quiet => Some(StatusMark::Off),

        Tone::Work => Some(StatusMark::Doing),
        Tone::Error => Some(StatusMark::Error),
        Tone::Alert => Some(StatusMark::Warning),
    };
    let line = |cell: &mut Cell, g: &mut Painter, top: &str, bottom: &str, marked: bool, strong: bool| {
        let bounds = cell.bounds;
        let inline = !bottom.is_empty() && bounds.size.height < px(2. * m::LABEL_ROW);
        let both;
        let (top, bottom) = if inline {
            both = format!("{top} · {bottom}");
            (both.as_str(), "")
        } else {
            (top, bottom)
        };
        if !bottom.is_empty() {
            let pitch = px(m::LIST_ROW).min(bounds.size.height / 2.);
            cell.bounds.origin.y = bounds.center().y - pitch;
            cell.bounds.size.height = pitch;
        }
        if marked && let Some(mark) = mark {
            board::paint_marked(cell, g, mark, top, p);
        } else {
            cell.text_with(g, top.to_owned(), if strong { bold.clone() } else { regular.clone() }, cell.text_color);
        }
        if !bottom.is_empty() {
            cell.bounds.origin.y = bounds.center().y;
            if marked {
                cell.bounds.origin.x += px(12.);
                cell.bounds.size.width -= px(12.);
            }
            cell.text_with(g, bottom.to_owned(), regular.clone(), quiet);
        }
        cell.bounds = bounds;
    };
    match field {
        Name => {
            if needs && !row.second.is_empty() {
                let place = olo_kit::tr!("{} on {}", row.title, row.second);
                if style::text_width(place.clone(), style::PLAIN_SIZE, regular.clone()) + px(2. * m::CELL_INSET) <= cell.bounds.size.width {
                    cell.text(g, place);
                } else {
                    line(cell, g, &row.title, &row.second, false, false);
                }
            } else {
                line(cell, g, &row.title, &row.second, false, !needs);
            }
        }
        State => {
            let status = if row.agent.is_empty() { &row.main } else { &row.agent };
            line(cell, g, status, if row.agent.is_empty() { "" } else { &row.main }, true, false);
            if !fields.contains(&Latest) {
                cell.say(row.sub.clone());
            }
        }
        Reason => {
            let below = if fields.contains(&Detail) {
                ""
            } else if !row.sub.is_empty() {
                &row.sub
            } else {
                &row.agent
            };
            line(cell, g, &row.main, below, true, false);
        }
        By => cell.text(g, row.agent.clone()),
        Detail => line(cell, g, &row.sub, if fields.contains(&By) { "" } else { &row.agent }, false, false),
        Latest => {
            if row.sub.is_empty() {
                line(cell, g, &row.detail, &row.highlight, false, false)
            } else {
                line(cell, g, &row.sub, &row.detail, false, false);
                cell.say(row.highlight.clone());
            }
        }
        Age => cell.text_with(g, age(row.at, now), regular.clone(), quiet),

        Count(i) => {
            if let Some(counts) = row.counts {
                let n = counts[i];
                let accent = n > 0 && (i == 0 || i == 3);
                let ink = if accent && !cell.selected {
                    warning_ink_on(p.document_background, p)
                } else if n == 0 {
                    quiet
                } else {
                    cell.text_color
                };
                cell.text_with(g, n.to_string(), if accent { bold.clone() } else { regular.clone() }, ink);
            }
        }
    }
    if cell.column == 0 {
        if needs && !fields.contains(&Detail) && !row.sub.is_empty() {
            cell.say(row.agent.clone());
        }
        if needs {
            cell.say(tr(row.action));
        }
        if !needs && !fields.contains(&Latest) {
            cell.say(row.detail.clone());
            cell.say(row.highlight.clone());
        }
        if !fields.contains(&Age) {
            cell.say(age(row.at, now));
        }
    }
}

impl List {
    fn element(&self, rows: Vec<Row>, room: f32, now: i64, needs: bool, header: bool, cx: &Cx<ArmadaApp>) -> Element {
        let (fields, cols) = columns(needs, room, rows.iter().any(|r| r.at > 0));
        let which = if needs { "helm-needs" } else { "helm-projects" };
        let rows = Rc::new(rows);

        let paint = rows.clone();
        let hashes = rows.clone();
        let looks = style::key((&fields, self.height.to_bits()));
        let keys = self.keys.clone();
        let open = self.keys.clone();
        let mut list = ColumnListView::new(cx, which, &self.model, cols, rows.len(), move |_, cell, g| {
            draw(&paint[cell.row], &fields, cell, g, now, needs);
        })
        .row_key(move |_, i| {
            let r = &hashes[i];
            style::key((looks, r, age(r.at, now)))
        })
        .row_height(self.height)
        .on_select(cx.listener(|app, _, cx| {
            app.helm.table.cancel_restore();
            cx.invalidate();
        }))
        .on_press(cx.asks(move |app: &mut ArmadaApp, &(i, _): &(usize, olo_kit::Point<Pixels>), cx| {
            let Some(key) = keys.get(i) else { return true };
            let table = &app.helm.table;
            let list = if needs { &table.requests } else { &table.projects };
            if key.link != Link::Unavailable && list.keys.get(i) == Some(key) {
                list.model.state_mut().select(i);
                list.model.focus(cx);
                if needs {
                    app.helm.table.cancel_restore();
                    if app.helm.view.page != Page::Needs {
                        app.helm_message(Message::Page(Page::Needs), cx);
                    }
                    cx.invalidate();
                } else {
                    app.helm_message(Message::Open(key.clone()), cx);
                }
            }
            true
        }))
        .on_open(cx.msg_with(move |i: &usize| Msg::Helm(Message::Open(open[*i].clone()))))
        .empty_text(tr(if needs { "No matching requests" } else { "No matching projects" }));
        if !header {
            list = list.no_header();
        }
        list.into_element()
    }
}

impl ArmadaApp {
    fn request_count(&self) -> usize {
        let now = olo_armada_proto::now_ms();
        self.config
            .hosts
            .iter()
            .filter_map(|h| {
                let (book, older) = self.connections.helm(&h.id)?;
                let issue = older || book.failed || self.connections.unreachable(&h.id) || book.host.hold_until.is_some_and(|until| until > now) || !book.host.blocked.is_empty();
                Some(usize::from(issue) + book.projects.iter().map(|p| p.requests.len()).sum::<usize>())
            })
            .sum()
    }

    fn helm_sections(&self, w: f32, compact: bool, cx: &Cx<Self>) -> Element {
        let pages = [("Overview", "helm", Page::Overview), ("Needs You", "requests", Page::Needs), ("Job History", "history", Page::History)];
        let page = self.helm.view.page;
        let requests = self.request_count();
        if compact {
            let selected = pages.iter().position(|(_, _, p)| *p == page).unwrap_or(0);
            let labels = pages.iter().map(|(t, _, p)| {
                if *p == Page::Needs && requests != 0 { olo_kit::tr!("Needs You ({})", requests).into() } else { tr(t).into() }
            }).collect();
            let mut menu = MenuField::new("helm-sections", labels, selected).width(w).name("Section");
            if requests != 0 && page != Page::Needs {
                menu = menu.mark(requests.to_string(), WARNING_AMBER, olo_kit::tr!("Needs You ({})", requests));
            }
            return menu.on_change(cx.msg_with(move |i: &usize| Msg::Helm(Message::Page(pages[*i].2)))).into_element();
        }
        let mut group = div().flex().flex_col().w_full().flex_shrink_0();
        for (title, icon, target) in pages {
            let badge = if target == Page::Needs { shell::amber(requests) } else { None };
            let row = shell::Destination { title, icon, badge, tip: None, selected: Some(page == target), action: Msg::Helm(Message::Page(target)) };
            group = group.child(row.row(w, cx));
        }
        group.into_element()
    }

    fn helm_sidebar(&mut self, width: f32, height: f32, alone: bool, cx: &mut Cx<Self>) -> Element {
        use olo_kit::widgets::{Sidebar, sidebar};
        let slim = height < 460.;
        const LIST_MIN: f32 = 360.;
        let tiny = height < LIST_MIN;
        let w = width - 2. * m::SPACING;
        let view = &self.helm.view;
        let ids: Vec<_> = self.config.hosts.iter().map(|h| h.id.clone()).collect();
        let chosen = ids.iter().position(|id| Some(id) == view.host.as_ref()).map_or(0, |i| i + 1);
        let mut total = 0;
        let mut hosts = vec![sidebar::Row::new("", tr("All Hosts"))];
        for host in &self.config.hosts {
            let status = self.connections.helm(&host.id);
            total += status.map_or(0, |(book, _)| book.projects.len());
            let (value, dot) = match status {
                Some((_, true)) => (tr("Update required").to_owned(), olo_theme::Hue::Orange),
                Some((book, _)) if book.live => {
                    (olo_kit::words::count(book.projects.len() as u64, "1 project", "{n} projects"), olo_theme::Hue::Green)
                }
                Some((book, _)) if book.failed || self.connections.unreachable(&host.id) => (tr("Disconnected").to_owned(), olo_theme::Hue::Red),
                _ => (tr("Connecting…").to_owned(), olo_theme::Hue::Gray),
            };
            hosts.push(sidebar::Row::new("", host.shown_label()).dot(dot).value(value));
        }
        if ids.len() > 1 {
            hosts[0] = hosts[0].clone().value(olo_kit::words::count(total as u64, "1 project", "{n} projects"));
        }
        let host_changed = move |i: &usize| Msg::Helm(Message::Host(i.checked_sub(1).and_then(|n| ids.get(n).cloned())));
        let host_list = if tiny {
            let labels = hosts.into_iter().map(|r| r.label).collect();
            MenuField::new("helm-hosts", labels, chosen).width(w).name("Host").on_change(cx.msg_with(host_changed)).into_element()
        } else {
            let filters = if view.page == Page::Overview { 2. * shell::ROW } else { 0. };
            let list = Sidebar::new("helm-hosts", hosts, chosen).bare().checked_scope(px(filters)).on_choose(cx.msg_with(host_changed));
            div().flex_1().min_h_0().w_full().child(list.build(cx)).into_element()
        };
        let header = shell::header_height(height);
        let bottom = if tiny { m::WINDOW_INSET } else { (shell::FOOTER - shell::ROW) / 2. };
        let mut side = div()
            .relative()
            .flex()
            .flex_col()
            .px(px(m::SPACING))
            .pb(px(bottom))
            .w(px(width))
            .flex_shrink_0()
            .h_full()
            .bg(shell::ground())
            .child(shell::backdrop(header));
        side = side.child(self.mode_header(width, header, alone, cx));
        if tiny {
            side = side.child(div().h(px(shell::picker_gap(header))).flex_shrink_0());
        }
        side = side.child(self.helm_sections(w, tiny, cx));
        // Give the last two host rows their full height before adding space around the rules.
        let gap = (m::TIGHT + height - LIST_MIN).min(m::SPACING);
        let pad = ((height - LIST_MIN - (gap - m::TIGHT)) / 3.).clamp(0., m::TIGHT);
        let short_rule = || div().w_full().flex_shrink_0().pt(px(pad)).child(shell::separator());
        let heading = |label| {
            div()
                .pt(px(m::SPACING))
                .w_full()
                .flex_shrink_0()
                .child(shell::separator())
                .child(div().pl(px(shell::INSET - m::SPACING)).pt(px(m::TIGHT)).child(StringView::new(label).bold(true).height(shell::ROW)))
        };
        if !slim {
            side = side.child(heading("Filter"));
        } else if !tiny {
            side = side.child(short_rule());
        }
        let hint = if view.page == Page::History { "Job or run" } else { "Filter projects or agents…" };
        let room = f32::from(style::text_width(tr(hint), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) + 40.;
        self.helm.search.update(cx, |s, cx| s.field().update(cx, |f, cx| f.set_hint(if w < room { "Filter…" } else { hint }, cx)));
        // The search field includes a 27 point inset for its magnifier.
        side = side.child(div().w_full().px(px(1.)).py(px(m::TIGHT)).child(&self.helm.search));
        if view.page == Page::Overview {
            let mark = if tiny { m::SPACING } else { m::WINDOW_INSET };
            // Leave the bottom inset below New Project and Hosts even at the minimum height.
            let fields = header + shell::picker_gap(header) + 3. * (m::CONTROL_HEIGHT + m::TIGHT) + m::SMALL_BUTTON_HEIGHT;
            let pitch = if tiny && height < fields + 2. * shell::ROW + bottom { m::MARK_ROW } else { shell::ROW };
            let toggle = |label, checked, message: fn(bool) -> Message| {
                CheckBox::new(label, checked).height(pitch).label_gap(shell::LABEL_X - mark - m::MARK_SIZE).on_toggle(cx.msg_with(move |v: &bool| Msg::Helm(message(*v))))
            };
            side = side.child(
                div()
                    .flex().flex_col().flex_shrink_0()
                    .pl(px(mark - m::SPACING))
                    .child(toggle("Active projects only", view.active_only, Message::Active))
                    .child(toggle("With open requests", view.needs, Message::Needs)),
            );
        }
        if !slim {
            side = side.child(heading("Hosts"));
        } else if !tiny {
            side = side.child(short_rule().pb(px(pad)));
        }
        side = side.child(host_list);
        if tiny {
            side = side.child(
                div()
                    .flex()
                    .w_full()
                    .justify_between()
                    .pt(px(m::TIGHT))
                    .child(Button::new("New Project…").small().on_click(cx.listener(|app: &mut Self, _, cx| app.new_project_here(cx))))
                    .child(Button::new("Hosts…").small().on_click(cx.msg(Msg::OpenManageHosts))),
            );
        } else {
            // Leave two whole host rows when the list first replaces the menu.
            side = side
                .child(shell::separator())
                .child(div().h(px(gap)).flex_shrink_0())
                .child(shell::Destination { title: "New Project…", icon: "new-project", badge: None, tip: None, selected: None, action: Msg::Helm(Message::NewProject) }.row(w, cx))
                .child(shell::Destination { title: "Manage Hosts…", icon: "hosts", badge: None, tip: None, selected: None, action: Msg::OpenManageHosts }.row(w, cx));
        }
        side.into_element()
    }

    fn helm_content(&mut self, mut rows: Rows, width: f32, height: f32, now: i64, cx: &mut Cx<Self>) -> Element {
        let edge = if width < 400. { m::SPACING } else { m::WINDOW_INSET };
        let room = width - 2. * edge;
        let short = height < 430.;
        let compact = height < 255.;
        let footer = shell::FOOTER;
        let gap = if short { m::TIGHT } else { m::SPACING };
        let queue = self.helm.view.page == Page::Needs;
        let count = rows.requests.len();
        let folded = self.helm.view.folded || short;
        if self.active_tiles() {
            let total = rows.cards.len();
            let chosen = &self.config.helm_leads;
            rows.cards.retain(|c| chosen.includes(&c.key));
            let picked = rows.cards.len();
            rows.cards.retain(|c| !c.filtered);
            let empty = if rows.waiting {
                ("Checking hosts…", "", None)
            } else if let Some(k) = rows.problems.iter().find(|k| k.link == Link::Reconnect) {
                ("Disconnected", "", Some(("Reconnect", Message::Open(k.clone()))))
            } else if total == 0 {
                ("No leads", "", Some(("Table", Message::Tiles(false))))
            } else if picked == 0 {
                ("No leads selected", "Choose the projects you want to follow here.", Some(("Choose Leads…", Message::Leads(leads::Choice::Open))))
            } else {
                ("Filters hide the selected leads", "", Some(("Clear Filters", Message::ClearFilters)))
            };
            let metrics = olo_rex_term::terminal_pane::Metrics::new(olo_kit::scale_factor(), None, (self.config.terminal.font_size - 2.).max(10.), 1., 0.);
            let strip = tiles::Strip { cards: rows.cards, complete: !rows.waiting, requests: count, empty };
            let content = self.helm.deck.body(strip, &self.connections, metrics, room, cx);
            return div().size_full().px(px(edge)).pt(px(gap)).pb(px(edge)).child(content).into_element();
        }
        let slot = if short {
            32.
        } else if queue {
            46.
        } else {
            40.
        };
        let show = if queue {
            count
        } else if folded {
            0
        } else {
            count.min(3).min(((height - 275.) / slot).floor().max(1.) as usize)
        };
        let projects = if short { 40. } else { 52. };
        let table = &mut self.helm.table;
        if !queue {
            table.projects.arrange(&rows.projects, projects, !rows.waiting, cx);
        }
        if show > 0 || queue {
            table.requests.arrange(&rows.requests[..show], slot, !rows.waiting, cx);
            if !queue && !table.requests.model.is_focused(cx) {
                table.requests.model.state_mut().selected.clear();
            } else if queue && table.requests.model.selected_row().is_none() && show > 0 {
                table.requests.model.state_mut().select(0);
            }
        }
        let title = |s| StringView::new(s).bold(true).height(m::LABEL_ROW);
        let heading = || div().flex().items_center().gap(px(m::SPACING)).h(px(m::CONTROL_HEIGHT)).w_full().flex_shrink_0();
        let quiet = |s: String| div().flex_1().min_w_0().child(StringView::new(s).dim(true).right(true).cut_words(true));
        let mut body = div().flex().flex_col().h_full().w_full().px(px(edge)).pt(px(gap)).gap(px(gap));
        let mut selected = None;
        let mut label = String::new();
        let mut note = String::new();
        let mut action = "Open Project";
        if count == 0 && (queue || self.config.hosts.is_empty() || (rows.incomplete && rows.shown == 0)) {
            let empty = if self.config.hosts.is_empty() {
                "Add a host to see its projects in Helm."
            } else if rows.incomplete {
                "Checking hosts…"
            } else if rows.unfiltered > 0 || self.helm.view.host.is_some() {
                "No matching requests"
            } else {
                "Nothing needs you"
            };
            body = body.child(StringView::new(empty).dim(true).height(m::LABEL_ROW));
        } else if count > 0 && !queue {
            let toggle = PaneSwitch::new(olo_kit::tr!("Needs You ({})", count), !folded)
                .id("helm-fold")
                .bold(true)
                .on_toggle(cx.msg_with(move |_: &bool| Msg::Helm(if short { Message::Page(Page::Needs) } else { Message::Fold })));
            body = body.child(heading().child(toggle).child(div().flex_1()).child(olo_kit::widgets::LinkButton::new("Review Requests").on_click(cx.msg(Msg::Helm(Message::Page(Page::Needs))))));
        }
        if show > 0 {
            let details = queue && height > 300.;
            let head = !compact;
            let h = olo_kit::widgets::list_height(show, slot, head);
            if queue {
                if !short {
                    body = body.child(
                        heading()
                            .child(title("Requests"))
                            .child(quiet(self.config.hosts.iter().find(|h| Some(&h.id) == self.helm.view.host.as_ref()).map(|h| h.shown_label()).unwrap_or_else(|| tr("All Hosts").to_owned()))),
                    );
                }
                let row = table.requests.model.selected_row().and_then(|i| rows.requests.get(i));
                if let Some(r) = row {
                    selected = Some(r.key.clone());
                    action = r.action;
                    label = r.title.clone();
                    note = if r.second.is_empty() { r.main.clone() } else { format!("{} · {}", r.second, r.main) };
                }
            }
            let list_h = if queue { h.min(if details { height * 0.48 } else { height - footer - 3. * gap }) } else { h };
            let info = if details {
                table.requests.model.selected_row().and_then(|i| rows.requests.get(i)).map(|r| {
                    let by = [r.agent.clone(), age(r.at, now)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(gap))
                        .w_full()
                        .child(heading().child(StringView::new(r.main.clone()).bold(true)).child(quiet(by)))
                        .child(shell::rule())
                        .child(StringView::new(r.sub.clone()).wrap(true).lines(if short { 2 } else { 4 }))
                })
            } else {
                None
            };
            rows.requests.truncate(show);
            body = body.child(div().flex_shrink_0().h(px(list_h)).w_full().child(table.requests.element(rows.requests, room, now, true, head, cx))).children(info);
        }
        if queue {
            body = body.child(div().flex_1().min_h_0());
        } else {
            let (panel, key) = {
                let [work, idle, blocked, stopped, jobs] = rows.totals;
                let summary = if jobs == 1 {
                    olo_kit::tr!("{} working · {} idle · {} blocked · {} stopped · 1 job running", work, idle, blocked, stopped)
                } else {
                    olo_kit::tr!("{} working · {} idle · {} blocked · {} stopped · {} jobs running", work, idle, blocked, stopped, jobs)
                };
                body = body.child(heading().child(StringView::new(olo_kit::tr!("Projects ({})", rows.shown)).bold(true)).child(quiet(summary)));
                let key = table.projects.model.selected_row().and_then(|i| table.projects.keys.get(i)).cloned();
                (table.projects.element(rows.projects, room, now, false, !compact, cx), key)
            };
            if let Some(k) = key
                && let Link::Project(_) = &k.link
                && let Some((book, _)) = self.connections.helm(&k.host)
                && let Some(p) = book.projects.iter().find(|p| p.tree == k.tree && book.live)
            {
                let host = self.config.hosts.iter().find(|h| h.id == k.host).map(|h| h.shown_label()).unwrap_or_default();
                label = olo_kit::tr!("{} on {}", p.name, host);
                let agents = olo_kit::words::count(p.handles.len() as u64, "1 agent", "{n} agents");
                note = if let Some(lead) = &p.lead { format!("{} · {} {}", agents, tr("Lead"), lead.handle) } else { format!("{} · {}", agents, tr("No lead")) };
                selected = Some(k);
            }
            body = body.child(div().flex_1().min_h_0().w_full().child(panel));
        }
        let mut button = Button::new(action).min_width(116.).enabled(selected.is_some());
        if let Some(key) = selected {
            button = button.id(format!("helm-open-{}", style::key(&key))).on_click(cx.msg(Msg::Helm(Message::Open(key))));
        }
        let mut end = div().flex().items_center().gap(px(m::SPACING)).h(px(footer)).flex_shrink_0().w_full();
        if room > 500. {
            let w = f32::from(style::text_width(label.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD))).ceil().min(room * 0.45);
            end = end.child(div().w(px(w)).child(StringView::new(label.clone()).bold(true).cut(true)));
        } else {
            note = label;
        }
        body.child(end.child(div().flex_1().min_w_0().child(StringView::new(note).dim(true).cut_words(true))).child(button)).into_element()
    }
    pub(crate) fn helm_body(&mut self, cx: &mut Cx<Self>) -> Element {
        let now = olo_armada_proto::now_ms();
        let width = f32::from(cx.viewport_size().width);
        let tall = f32::from(cx.viewport_size().height) - if self.standalone_csd { CSD_BAR_HEIGHT } else { 0. } - olo_kit::menu::BAR_HEIGHT;
        let narrow = width < 850.;
        let side_only = narrow && self.helm.sidebar;
        let sidebar = if narrow { 0. } else { SIDEBAR_DEFAULT };
        let pane = width - sidebar;
        let head_h = shell::header_height(tall);
        let mut body = div().flex().w_full().flex_1().min_h_0();
        let mut popup = None;
        if side_only {
            self.helm.deck.hide(cx);
            body = body.child(self.helm_sidebar(width, tall, true, cx));
        } else {
            if !narrow {
                body = body.child(self.helm_sidebar(sidebar, tall, false, cx));
            }
            let page = self.helm.view.page;
            let heading = match page {
                Page::Overview => "Helm",
                Page::Needs => "Needs You",
                Page::History => "Job History",
            };
            let mut head = div().flex().items_center().w_full().h(px(head_h)).px(px(if pane < 400. { m::SPACING } else { m::WINDOW_INSET })).gap(px(m::SPACING)).flex_shrink_0();
            if narrow {
                head = head.child(ArrowButton::back("Show Sidebar").on_click(cx.msg(Msg::Helm(Message::Sidebar(true)))));
            }
            head = head.child(StringView::new(heading).bold(true));
            let rows = self.helm_rows(now);
            let hint = match page {
                Page::Overview => olo_kit::words::count(rows.shown as u64, "1 project", "{n} projects"),
                Page::Needs => olo_kit::words::count(rows.requests.len() as u64, "1 request", "{n} requests"),
                Page::History => String::new(),
            };
            let scope = self.config.hosts.iter().find(|h| Some(&h.id) == self.helm.scoped_host()).map(|h| h.shown_label()).unwrap_or_else(|| tr("All Hosts").to_owned());
            let hint = if hint.is_empty() { scope } else { format!("{scope} · {hint}") };
            if self.active_tiles() && pane < 620. {
                head = head.child(div().flex_1().min_w_0());
            } else {
                head = head.child(div().flex_1().min_w_0().child(StringView::new(hint).dim(true).cut_words(true)));
            }
            if page == Page::Overview {
                if let Some(k) = rows.problems.first().filter(|_| pane > if self.active_tiles() { 730. } else { 565. })
                    && (!self.active_tiles() || k.link != Link::Reconnect || rows.waiting || rows.cards.iter().any(|c| !c.filtered && self.config.helm_leads.includes(&c.key)))
                {
                    let label = if k.link == Link::Update { "Update…" } else { "Reconnect" };
                    head = head.child(Button::new(label).on_click(cx.msg(Msg::Helm(Message::Open(k.clone())))));
                }
                head = head.child(SegmentedControl::new("helm-layout", ["Table", "Tiles"], usize::from(self.helm.view.tiles)).on_choose(cx.msg_with(|i: &usize| Msg::Helm(Message::Tiles(*i == 1)))));
                if self.active_tiles() {
                    head = head.child(self.leads_field(&rows.cards, pane, cx));
                    let top = f32::from(cx.viewport_size().height) - tall + (head_h + m::CONTROL_HEIGHT) / 2.;
                    popup = self.leads_popup(&rows.cards, top, cx);
                }
            }
            let height = tall - head_h - 1.;
            if !self.active_tiles() {
                self.helm.deck.hide(cx);
            }
            let content = if page == Page::History { self.history_page(pane, height, cx) } else { self.helm_content(rows, pane, height, now, cx) };
            body = body.child(div().flex_1().min_w_0().h_full().flex().flex_col().child(head).child(shell::rule()).child(div().flex_1().w_full().min_h_0().child(content)));
        }
        let mut root = div().relative().flex().flex_col().size_full();
        // If the person scrolls a partial listing, keep that place when
        // the remaining hosts answer. The wheel runs on the display thread.
        for list in [&self.helm.table.projects, &self.helm.table.requests] {
            if list.restoring.is_some() {
                root = root.on_scroll_of(
                    &list.model.scroll(),
                    cx.listener(|app, at: &olo_kit::Point<Pixels>, _| {
                        if at.y != px(0.) {
                            app.helm.table.cancel_restore();
                        }
                    }),
                );
            }
        }
        if self.standalone_csd {
            root = root.child(build_standalone_csd_bar_titled("Olo Agent Armada", cx));
        }
        if !self.active_tiles() || side_only {
            self.helm.picker.close();
        }
        let menus = self.menus(cx);
        root.child(MenuBar::said(cx, menus, Self::menus, olo_kit::menu::on_command, true))
            .child(body)
            .children(popup)
            .track_focus(&self.navigation.fallback)
            .capture_key_down(cx.listener(|app: &mut Self, ev: &olo_kit::KeyDownEvent, cx| {
                if !app.leads_key(&ev.keystroke, cx) {
                    app.capture_navigation(ev, cx);
                }
            }))
            .on_mouse_down(MouseButton::Navigate(olo_kit::NavigationDirection::Back), cx.listener(Self::navigate_mouse))
            .on_mouse_down(MouseButton::Navigate(olo_kit::NavigationDirection::Forward), cx.listener(Self::navigate_mouse))
            .into_element()
    }
}
