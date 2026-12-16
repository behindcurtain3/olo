//! Two independent lists. Their keys name the destination the person saw
//! when pressing a row. Their positions are relative to the top visible ID.
use super::*;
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
        // Host headings appear before the projects. The headings may all
        // fit, so applying the saved offset now would clamp it to zero.
        if self.restoring.is_some() && !complete {
            drop(state);
            self.model.scroll().set_offset(cx, point(px(0.), px(0.)));
            return;
        }
        if let Some(index) = was.selected.as_ref().and_then(find) {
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
    Good,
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
    expanded: bool,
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
            expanded: false,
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
struct Rows {
    requests: Vec<Row>,
    cards: Vec<tiles::Card>,
    projects: Vec<Row>,
    shown: usize,
    waiting: bool,
    incomplete: bool,
    totals: [usize; 5],
    unfiltered: usize,
}

impl ArmadaApp {
    fn helm_rows(&self, now: i64) -> Rows {
        let view = &self.helm.view;
        let query = view.query.to_lowercase();
        let mut rows = Rows::default();
        let states = self.connections.states();
        let mut keys = HashSet::new();
        for host in &self.config.hosts {
            let id = &host.id;
            if view.host.as_ref().is_some_and(|only| only != id) {
                continue;
            }
            let name = host.shown_label();
            let blank = Book::default();
            let (book, older) = self.connections.helm(id).unwrap_or((&blank, false));
            let failed = book.failed || matches!(states.get(id), Some(host_dialog::HostState::Disconnected | host_dialog::HostState::Unreachable(_)));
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
                rows.requests.push(r);
            }
            let start = rows.projects.len();
            let mut group = Row::new(host_key(Link::Group), name.clone());
            group.main = tr(if older {
                "Update required"
            } else if failed {
                "Disconnected"
            } else if waiting {
                "Connecting…"
            } else {
                "Connected"
            })
            .into();
            group.tone = if older || failed {
                Tone::Error
            } else if waiting {
                Tone::Quiet
            } else {
                Tone::Good
            };
            if let Some((using, all)) = book.host.build {
                group.sub = olo_kit::tr!("Build slots: {} of {} in use", using, all);
            }
            if !book.host.pending.is_empty() {
                group.detail = olo_kit::tr!("Update: {}", book.host.pending.join(", "));
            }
            let expanded = !view.groups.contains(id);
            group.expanded = expanded;
            let mut matches = 0;
            for p in &book.projects {
                let asks = book.live && !p.requests.is_empty();
                if view.needs && !asks {
                    continue;
                }
                if view.active_only && !asks && p.working + p.idle + p.blocked + p.jobs == 0 {
                    continue;
                }
                let hit = |s: &str| s.to_lowercase().contains(&query);
                if !query.is_empty() && !hit(&p.name) && !hit(&name) && !p.handles.iter().any(|h| hit(h)) && !p.requests.iter().any(|r| hit(&r.text) || r.by.as_deref().is_some_and(hit)) {
                    rows.unfiltered += p.requests.len();
                    continue;
                }
                matches += 1;
                rows.shown += 1;
                let project = Row::project(id, p, book.live);
                if let Some([_, a, b, c, d, e]) = project.counts {
                    for (sum, count) in rows.totals.iter_mut().zip([a, b, c, d, e]) {
                        *sum += count;
                    }
                }
                if view.tiles {
                    rows.cards.push(tiles::Card {
                        key: project.key,
                        host: name.clone(),
                        project: p.clone(),
                        status: project.main,
                        live: book.live,
                    });
                } else if expanded {
                    rows.projects.push(project);
                }
                for need in &p.requests {
                    let row = Row::request(id, &name, p, need);
                    if keys.insert(row.key.clone()) {
                        rows.requests.push(row);
                    }
                }
            }
            if !view.tiles && (matches != 0 || (query.is_empty() && !view.needs && !view.active_only)) {
                group.second = if matches == 0 && book.live { tr("No projects").into() } else { String::new() };
                rows.projects.insert(start, group);
            }
        }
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
    Action,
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

fn columns(needs: bool, width: f32) -> (Vec<Field>, Vec<Column>) {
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
        add(Reason, "Reason", 164., 0.);
        add(Name, "Project / Host", 119., 0.);
        if add(Detail, "Request", 138., 0.) && add(Action, "Action", 124., 0.) {
            add(Age, "Age", age_width().max(87.), 0.);
            add(By, "Agent", 106., 0.);
        }
    } else {
        add(Name, "Project / Lead", 112., 0.);
        add(State, "Lead status and focus", 172., 0.);
        for (i, title) in ["Needs You", "Working", "Idle", "Blocked", "Stopped", "Jobs"].into_iter().enumerate() {
            if !add(Count(i), title, 48., 0.) {
                break;
            }
        }
        if add(Latest, "Latest activity / Status Board", 212., 0.) {
            add(Age, "Age", age_width().max(86.), 0.);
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
        Action => 12,
    };
    cols.sort_by_key(|(field, _)| order(*field));
    let weight = |f| match f {
        Name => 1.,
        State => 2.,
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
    let group = row.key.link == Link::Group;
    if group && !cell.selected {
        style::fill_rect(g, cell.bounds, style::c(olo_theme::mix(p.document_background, p.panel_background, 0.65)));
    }
    let field = fields[cell.column];
    let mark = match row.tone {
        Tone::Normal => None,
        Tone::Quiet => Some(StatusMark::Off),
        Tone::Good => Some(StatusMark::Healthy),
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
            // Both lines share the row evenly, including any pixel
            // added to centre the action button at a fractional scale.
            cell.bounds.size.height = bounds.size.height / 2.;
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
            let original = cell.bounds;
            if group {
                let centre = point(original.origin.x + px(10.), original.center().y);
                style::latch(g, Bounds::centered_at(centre, size(px(10.), px(10.))), row.expanded, quiet);
                cell.bounds.origin.x += px(15.);
                cell.bounds.size.width -= px(15.);
            }
            line(cell, g, &row.title, &row.second, false, true);
            cell.bounds = original;
        }
        State => line(cell, g, &row.main, &row.sub, true, false),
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
        Latest => line(cell, g, &row.detail, &row.highlight, false, false),
        Age => cell.text_with(g, age(row.at, now), regular.clone(), quiet),
        Action => cell.say(tr(row.action)),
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
        if needs && !fields.contains(&Action) {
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
        let (fields, cols) = columns(needs, room);
        let which = if needs { "helm-needs" } else { "helm-projects" };
        let rows = Rc::new(rows);
        let action = fields.iter().position(|f| *f == Field::Action);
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
        .on_select(cx.listener(|app, _, _| app.helm.table.cancel_restore()))
        .on_press(cx.asks(move |app: &mut ArmadaApp, &(i, _): &(usize, olo_kit::Point<Pixels>), cx| {
            let Some(key) = keys.get(i) else { return true };
            let table = &app.helm.table;
            let list = if needs { &table.requests } else { &table.projects };
            if key.link != Link::Unavailable && list.keys.get(i) == Some(key) {
                list.model.state_mut().select(i);
                list.model.focus(cx);
                app.helm_message(Message::Open(key.clone()), cx);
            }
            true
        }))
        .on_open(cx.msg_with(move |i: &usize| Msg::Helm(Message::Open(open[*i].clone()))))
        .empty_text(tr("No matching projects"));
        if !header {
            list = list.no_header();
        }
        if let Some(column) = action {
            for (i, row) in rows.iter().enumerate() {
                // Two buttons can say the same thing. A new arrival between
                // press and release must not inherit the pressed button.
                let button = Button::new(row.action).id(format!("helm-request-{}", style::key(&row.key))).min_width(104.).on_click(cx.msg(Msg::Helm(Message::Open(row.key.clone()))));
                list = list.over_cell(i, column, div().size_full().flex().items_center().justify_center().child(button));
            }
        }
        list.into_element()
    }
}

impl ArmadaApp {
    fn helm_controls(&self, width: f32, cx: &mut Cx<Self>) -> Element {
        let view = &self.helm.view;
        let labels = std::iter::once(tr("All Hosts").into()).chain(self.config.hosts.iter().map(|h| SharedString::from(h.shown_label()))).collect();
        let ids: Vec<_> = self.config.hosts.iter().map(|h| h.id.clone()).collect();
        let selected = ids.iter().position(|h| Some(h) == view.host.as_ref()).map_or(0, |i| i + 1);
        let navigation = 2. * m::CONTROL_HEIGHT + switch_width();
        let picker = MenuField::new("helm-hosts", labels, selected).name("Host");
        let picker_width = if width < 520. { picker.natural_width().clamp(100., 148.).min((width - navigation - m::TIGHT).max(0.)) } else { 148. };
        let picker = picker.width(picker_width).on_change(cx.msg_with(move |i: &usize| Msg::Helm(Message::Host(i.checked_sub(1).and_then(|n| ids.get(n)).cloned()))));
        let hosts = Button::new("Hosts…").on_click(cx.msg(Msg::OpenManageHosts));
        let needs = CheckBox::new("Needs You Only", view.needs).height(m::CONTROL_HEIGHT).on_toggle(cx.msg_with(|v: &bool| Msg::Helm(Message::Needs(*v))));
        let active = CheckBox::new("Active Only", view.active_only).height(m::CONTROL_HEIGHT).on_toggle(cx.msg_with(|v: &bool| Msg::Helm(Message::Active(*v))));
        let field = div().flex_1().min_w_0().child(&self.helm.search);
        // Round the whole row's gaps up to device pixels so the checkboxes
        // keep their spacing when the labels snap to different edges.
        let scale = olo_kit::scale_factor();
        let gap = (m::TIGHT * scale).ceil() / scale;
        let bar = || div().flex().flex_row().items_center().flex_shrink_0().w_full().gap(px(gap)).h(px(m::CONTROL_HEIGHT));
        let mut first = bar().child(self.arrows(cx)).child(picker);
        let controls = olo_kit::widgets::check_box_width("Needs You Only") + olo_kit::widgets::check_box_width("Active Only");
        let buttons = navigation + 148. + hosts.natural_width() + 6. * gap;
        if width > buttons {
            first = first.child(hosts);
        }
        let one_line = width > buttons + controls + 142.;
        let combined = width < controls + 205.;
        let search_room = if one_line { 220f32.min(width - buttons - controls) } else { width - if combined { 152. } else { controls + 2. * gap } };
        let hint = "Filter projects or agents…";
        let full = f32::from(style::text_width(tr(hint), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) + 40.;
        self.helm.search.update(cx, |search, cx| {
            search.field().update(cx, |f, cx| f.set_hint(if search_room < full { "Filter…" } else { hint }, cx));
        });
        if one_line {
            return first.child(div().flex_1()).child(needs).child(active).child(div().w(px(search_room)).child(&self.helm.search)).into_element();
        }
        let second = if combined {
            let choices = vec![tr("All projects").into(), tr("Needs You Only").into(), tr("Active Only").into()];
            let mode = if view.needs {
                1
            } else if view.active_only {
                2
            } else {
                0
            };
            let filter = MenuField::new("helm-filter", choices, mode).name("Filter").width(146.).on_change(cx.listener(|app, i: &usize, cx| {
                app.navigation.cancel_visit();
                app.helm.table.cancel_restore();
                app.helm.view.needs = *i == 1;
                app.helm.view.active_only = *i == 2;
                cx.invalidate();
            }));
            bar().child(filter).child(field)
        } else {
            bar().child(needs).child(active).child(field)
        };
        div().w_full().flex().flex_col().gap(px(m::TIGHT)).flex_shrink_0().child(first).child(second).into_element()
    }

    pub(crate) fn helm_body(&mut self, cx: &mut Cx<Self>) -> Element {
        let now = olo_armada_proto::now_ms();
        let rows = self.helm_rows(now);
        let tall = f32::from(cx.viewport_size().height) - if self.standalone_csd { CSD_BAR_HEIGHT } else { 0. } - olo_kit::menu::BAR_HEIGHT;
        let width = f32::from(cx.viewport_size().width);
        let edge = m::WINDOW_INSET;
        let room = width - 2. * edge;
        let short = tall < 345.;
        let gap = m::TIGHT;
        // In a horizontal third keep the count headings and put the
        // lead's note beside the state so a project fits below its host.
        let compact = tall <= 265.;
        let slot = if compact { m::CONTROL_HEIGHT + 4. } else { 2. * m::LABEL_ROW + 4. };
        let project_height = if compact { m::LABEL_ROW + m::TIGHT } else { slot };
        // Keep the action button and its neighbours on the same baseline.
        // At 1.25x a 36 pt row leaves 7.5 pixels on each side of the button.
        let scale = olo_kit::scale_factor();
        let inset = ((slot - m::CONTROL_HEIGHT) * scale / 2.).round();
        let slot = m::CONTROL_HEIGHT + 2. * inset / scale;
        let tiles = self.helm.view.tiles;
        let folded = self.helm.view.folded || (tiles && compact);
        let count = rows.requests.len();
        self.helm.table.projects.arrange(&rows.projects, project_height, !rows.waiting, cx);
        self.helm.table.requests.arrange(&rows.requests, slot, !rows.waiting, cx);
        let header = |title: Element, note: String| {
            div()
                .flex()
                .flex_row()
                .gap(px(m::SPACING))
                .items_center()
                .flex_shrink_0()
                .h(px(20.))
                .w_full()
                .child(title)
                .child(div().flex_1().min_w_0().child(StringView::new(note).dim(true).cut_words(true).right(true).height(m::LABEL_ROW)))
        };
        let mut body =
            div().flex().flex_col().flex_1().min_h_0().pt(px(m::SPACING)).pb(px(if compact { m::TIGHT } else { m::SPACING })).px(px(edge)).w_full().gap(px(gap)).child(self.helm_controls(room, cx));
        if count == 0 {
            let all = self.helm.view.host.is_none() && !self.config.hosts.is_empty();
            let line = if self.config.hosts.is_empty() {
                "Add a host to see its projects in Helm."
            } else if rows.incomplete {
                "Checking hosts…"
            } else if !all || rows.unfiltered != 0 {
                "No matching requests"
            } else {
                "Nothing needs you"
            };
            body = body.child(StringView::new(line).dim(true).height(m::LABEL_ROW));
        } else {
            let toggle = PaneSwitch::new(olo_kit::tr!("Needs You ({})", count), !folded).id("helm-fold").bold(true).on_toggle(cx.msg_with(|_: &bool| Msg::Helm(Message::Fold)));
            body = body.child(header(toggle.into_element(), tr("Most urgent first").to_owned()));
            if !folded {
                let head = !short && (!tiles || tall > 420.);
                // Keep complete rows on screen, including the buttons.
                let frame = olo_kit::widgets::list_height(0, slot, head);
                let visible = ((tall * 0.4 - 48. - frame) / slot).floor().max(1.) as usize;
                let visible = if tiles {
                    if tall < 420. { 2 } else if width < 800. { 3 } else { visible.min(5) }
                } else { visible };
                let height = olo_kit::widgets::list_height(count.min(visible), slot, head);
                body = body.child(div().w_full().flex_shrink_0().h(px(height)).child(self.helm.table.requests.element(rows.requests, room, now, true, head, cx)));
            }
        }
        let title = StringView::new(olo_kit::tr!("Projects ({})", rows.shown)).bold(true).height(m::LABEL_ROW);
        let switch = SegmentedControl::new("helm-layout", ["Table", "Tiles"], usize::from(tiles)).on_choose(cx.msg_with(|i: &usize| Msg::Helm(Message::Tiles(*i == 1))));
        let mut heading = div().flex().w_full().h(px(m::CONTROL_HEIGHT)).flex_shrink_0().items_center().gap(px(m::SPACING)).child(title);
        let projects = if tiles {
            let metrics = olo_rex_term::terminal_pane::Metrics::from_settings(scale, &self.config.terminal);
            let (element, range) = self.helm.deck.body(rows.cards, &self.connections, !rows.waiting, metrics, cx);
            heading = heading.child(switch).child(div().flex_1().min_w_0().child(StringView::new(range).dim(true).right(true).cut_words(true)));
            element
        } else {
            self.helm.deck.hide(cx);
            heading = heading.child(switch).child(div().flex_1().min_w_0().child(StringView::new("Open a row to go to its lead").dim(true).right(true).cut_words(true)));
            self.helm.table.projects.element(rows.projects, room, now, false, true, cx)
        };
        body = body.child(heading).child(div().min_h_0().w_full().flex_1().child(projects));
        if !short && width >= 640. {
            let [work, idle, blocked, stopped, jobs] = rows.totals;
            let line = olo_kit::tr!("{} working · {} idle · {} blocked · {} stopped · {} jobs running", work, idle, blocked, stopped, jobs);
            body = body.child(StringView::new(line).small(true).dim(true).height(m::LABEL_ROW).cut_words(true));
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
        let menus = self.menus(cx);
        root.child(MenuBar::said(cx, menus, Self::menus, olo_kit::menu::on_command, true))
            .child(body)
            .track_focus(&self.navigation.fallback)
            .capture_key_down(cx.listener(Self::capture_navigation))
            .on_mouse_down(MouseButton::Navigate(olo_kit::NavigationDirection::Back), cx.listener(Self::navigate_mouse))
            .on_mouse_down(MouseButton::Navigate(olo_kit::NavigationDirection::Forward), cx.listener(Self::navigate_mouse))
            .into_element()
    }
}
