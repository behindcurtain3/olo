//! History reads public run metadata only while its page is open. Open
//! Job takes the same route as a request and checks access again there.
use super::*;
use olo_armada_proto::helm::{HISTORY_PAGE, HistoryPage, Run};
use olo_kit::words::{count, tr};
use std::sync::Weak;

type Cursor = (i64, i64);
const WORKERS: usize = 3;
const FIRST_PAGES: usize = 3;
const RECENT: usize = 3;

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
struct Scope {
    host: String,
    tree: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Id {
    scope: Scope,
    job: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Item {
    Group(Id),
    Run(Id),
    All(Id),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Position {
    first: Option<Item>,
    offset: f32,
    selected: Option<Item>,
    focused: bool,
    expanded: HashSet<Id>,
    all: HashSet<Id>,
    pages: Vec<(Scope, usize)>,
}

#[derive(Clone)]
pub(crate) enum Message {
    Loaded(u64, Option<Arc<HistoryPage>>),
    Select,
    Open(Item),
    Earlier,
    Retry,
}

fn msg(m: Message) -> Msg {
    Msg::Helm(super::Message::History(m))
}

struct ProjectRuns {
    connection: Weak<ArmadaConn>,
    epoch: String,
    revision: Option<u64>,
    legacy: Option<(usize, Option<u64>)>,
    project_name: String,
    host_label: String,
    location: String,
    runs: Vec<Arc<Run>>,
    pages: usize,
    wanted: usize,
    before: Option<Cursor>,
    failed: bool,
    reading: Option<u64>,
}

impl ProjectRuns {
    fn more(&self) -> bool {
        self.pages == 0 || self.before.is_some()
    }

    fn waiting(&self) -> bool {
        !self.failed && self.more() && self.pages < self.wanted
    }
}

fn page(request: impl FnOnce(Request) -> Result<ResponseData, String>, tree: &str, paged: bool, before: Option<Cursor>) -> Option<HistoryPage> {
    let tree_id = tree.to_owned();
    if !paged {
        let ResponseData::Jobs(jobs) = request(Request::JobList { tree_id, listed: olo_armada_proto::JobsListed::Both }).ok()? else { return None };
        let runs = jobs.into_iter().filter(|j| j.tree_id == tree).map(Run::from).collect();
        return Some(HistoryPage { runs, before: None });
    }
    let ResponseData::JobHistory(page) = request(Request::JobHistory { tree_id, before }).ok()? else { return None };
    if page.runs.len() > HISTORY_PAGE || page.before.is_some_and(|next| page.runs.is_empty() || before.is_some_and(|old| next >= old)) {
        return None;
    }
    Some(page)
}

pub(super) struct History {
    projects: HashMap<Scope, ProjectRuns>,
    next: u64,
    busy: HashMap<u64, Scope>,
    expanded: HashSet<Id>,
    all: HashSet<Id>,
    list: ListModel,
    restoring: Option<Position>,
    height: f32,
    rows: Rc<Rows>,
    dirty: bool,
    filter: (Option<String>, String),
}

impl Default for History {
    fn default() -> Self {
        Self {
            projects: HashMap::new(),
            next: 0,
            busy: HashMap::new(),
            expanded: HashSet::new(),
            all: HashSet::new(),
            list: ListModel::new(false),
            restoring: None,
            height: 1.,
            rows: Rc::default(),
            dirty: true,
            filter: Default::default(),
        }
    }
}

impl History {
    pub(super) fn save(&self, cx: &Cx<ArmadaApp>) -> Position {
        if let Some(saved) = &self.restoring {
            return saved.clone();
        }
        let y = (-f32::from(self.list.scroll().offset().y)).max(0.);
        Position {
            first: self.rows.lines.get((y / self.height) as usize).map(|r| r.item.clone()),
            offset: y % self.height,
            selected: self.selected().map(|r| r.item.clone()),
            focused: self.list.is_focused(cx),
            expanded: self.expanded.clone(),
            all: self.all.clone(),
            pages: self.projects.iter().filter(|(_, p)| p.wanted > FIRST_PAGES).map(|(s, p)| (s.clone(), p.wanted)).collect(),
        }
    }

    pub(super) fn restore(&mut self, pos: Position, cx: &mut Cx<ArmadaApp>) {
        if pos.focused {
            self.list.focus(cx);
        }
        self.expanded.clone_from(&pos.expanded);
        self.all.clone_from(&pos.all);
        self.restoring = Some(pos);
        self.dirty = true;
    }

    // A session can disappear between a press and its answer. A returning
    // host with the same label must never inherit that session's rows.
    pub(crate) fn prune(&mut self, connections: &connections::Connections) {
        if self.projects.is_empty() {
            return;
        }
        let mut trees = HashMap::new();
        let old = self.projects.len();
        self.projects.retain(|scope, p| {
            let Some((book, _)) = connections.helm(&scope.host) else { return false };
            if !book.live || book.epoch != p.epoch || !connections.route(&scope.host).is_some_and(|c| p.connection.ptr_eq(&Arc::downgrade(&c))) {
                return false;
            }
            trees.entry(scope.host.clone()).or_insert_with(|| book.projects.iter().map(|t| t.tree.as_str()).collect::<HashSet<_>>()).contains(scope.tree.as_str())
        });
        if self.projects.len() != old {
            self.rows = Rc::default();
            self.expanded.retain(|id| self.projects.contains_key(&id.scope));
            self.all.retain(|id| self.projects.contains_key(&id.scope));
            self.dirty = true;
        }
    }

    fn load(&mut self, scope: &Scope, conn: &Arc<ArmadaConn>, project: &Project, epoch: &str, label: &str, cx: &Cx<ArmadaApp>) {
        // An older listing has no job revision. A note changing on the
        // lead alone should never make us ask again for 400 job records.
        let legacy = project.history.is_none().then(|| (project.jobs, project.latest.as_ref().map(|m| m.seq)));
        let fresh = self.projects.get(scope).is_some_and(|p| p.revision == project.history && p.legacy == legacy);
        if !fresh {
            if self.restoring.is_none() && self.projects.contains_key(scope) {
                self.restoring = Some(self.save(cx));
            }
            let wanted = self
                .restoring
                .as_ref()
                .and_then(|pos| pos.pages.iter().find(|(s, _)| s == scope).map(|(_, n)| (*n).clamp(FIRST_PAGES, 32)))
                .or_else(|| self.projects.get(scope).map(|p| p.wanted))
                .unwrap_or(FIRST_PAGES);
            self.projects.insert(
                scope.clone(),
                ProjectRuns {
                    connection: Arc::downgrade(conn),
                    epoch: epoch.to_owned(),
                    revision: project.history,
                    legacy,
                    project_name: project.name.clone(),
                    host_label: label.to_owned(),
                    location: olo_kit::tr!("{} on {}", &project.name, label),
                    runs: Vec::new(),
                    pages: 0,
                    wanted,
                    before: None,
                    failed: false,
                    reading: None,
                },
            );
            self.dirty = true;
        }
        let p = self.projects.get_mut(scope).unwrap();
        // Renaming a project or editing the local host label leaves the job revision alone.
        if p.project_name != project.name || p.host_label != label {
            p.project_name.clone_from(&project.name);
            label.clone_into(&mut p.host_label);
            p.location = olo_kit::tr!("{} on {}", &project.name, label);
            self.dirty = true;
        }
        if !p.waiting() || p.reading.is_some() || self.busy.len() >= WORKERS || self.busy.values().any(|s| s.host == scope.host) {
            return;
        }
        self.next += 1;
        let ticket = self.next;
        let tree = scope.tree.clone();
        let route = conn.clone();
        let before = p.before;
        let paged = p.revision.is_some();
        let to = cx.messenger();
        let worker = std::thread::Builder::new().name("Job history".into()).spawn(move || {
            let result = page(|r| route.call(r), &tree, paged, before);
            to.send(msg(Message::Loaded(ticket, result.map(Arc::new))));
        });
        if worker.is_ok() {
            p.reading = Some(ticket);
            self.busy.insert(ticket, scope.clone());
        } else {
            p.failed = true;
        }
    }

    fn receive(&mut self, ticket: u64, page: Option<Arc<HistoryPage>>) {
        let Some(scope) = self.busy.remove(&ticket) else { return };
        let Some(p) = self.projects.get_mut(&scope).filter(|p| p.reading == Some(ticket)) else { return };
        p.reading = None;
        self.dirty = true;
        if let Some(page) = page {
            let page = Arc::unwrap_or_clone(page);
            p.runs.extend(page.runs.into_iter().map(Arc::new));
            p.before = page.before;
            p.pages += 1;
        } else {
            p.failed = true;
            p.runs.clear();
            p.before = None;
            p.pages = 0;
        }
    }

    fn selected(&self) -> Option<&Row> {
        self.list.state().single().and_then(|i| self.rows.lines.get(i))
    }
}

#[derive(Default)]
struct Rows {
    lines: Vec<Row>,
    total: usize,
    failed: usize,
    passed: usize,
}

struct Row {
    item: Item,
    location: Rc<str>,
    run: Arc<Run>,
    count: usize,
    expanded: bool,
    partial: bool,
}

impl Row {
    fn key(&self) -> Option<Key> {
        let (Item::Run(id) | Item::Group(id)) = &self.item else { return None };
        Some(Key { host: id.scope.host.clone(), tree: id.scope.tree.clone(), link: Link::Run(self.run.id.clone()) })
    }

    fn quantity(&self) -> String {
        if self.partial { olo_kit::tr!("{}+", self.count) } else { self.count.to_string() }
    }

    fn title(&self) -> String {
        match self.item {
            Item::Group(_) => self.run.name.clone(),
            Item::Run(_) if self.count == 1 => self.run.name.clone(),
            Item::Run(_) => {
                let start = self.run.id.char_indices().rev().nth(9).map_or(0, |(i, _)| i);
                olo_kit::tr!("Run {}", &self.run.id[start..])
            }
            Item::All(_) if self.partial => tr("Show available runs").into(),
            Item::All(_) => olo_kit::tr!("Show all {} runs…", self.count),
        }
    }
}

fn status(r: &Run) -> &'static str {
    if r.asking && r.status == JobStatus::Running { tr("May need input") } else { tr(jobs_view::status_said(r.status).1) }
}

fn detail(r: &Run) -> String {
    let reason = if r.start_failed {
        tr("Couldn’t start").to_owned()
    } else if r.unknown {
        tr("Unknown result").to_owned()
    } else if let Some(n) = r.signal {
        olo_kit::tr!("Signal {}", n)
    } else if let Some(n) = r.code {
        olo_kit::tr!("Exit {}", n)
    } else {
        String::new()
    };
    if !r.archived {
        return reason;
    }
    if reason.is_empty() { tr("Archived").into() } else { format!("{} · {}", reason, tr("Archived")) }
}

impl History {
    fn rebuild(&self) -> Rows {
        let (only, query) = &self.filter;
        let mut rows = Rows::default();
        let mut groups = Vec::new();
        for (scope, project) in &self.projects {
            if only.as_ref().is_some_and(|h| *h != scope.host) {
                continue;
            }
            let location = Rc::<str>::from(project.location.as_str());
            let whole = query.is_empty() || project.location.to_lowercase().contains(query);
            let mut by_result = HashMap::<_, Vec<_>>::new();
            for run in &project.runs {
                if !whole && ![run.name.as_str(), run.by.as_deref().unwrap_or_default(), &run.id, status(run), &detail(run)].iter().any(|s| s.to_lowercase().contains(query)) {
                    continue;
                }
                rows.total += 1;
                rows.failed += usize::from(run.status == JobStatus::Failed);
                rows.passed += usize::from(run.status == JobStatus::Succeeded);
                // Only an actual exit or start condition splits a result.
                // A new requester or an archive mark doesn't change it.
                // A name at the wire limit may only be a prefix.
                let separate = (run.name.len() >= 512 && run.name.chars().count() >= 512).then_some(&run.id);
                let result = (run.name.as_str(), separate, run.status as u8, run.code, run.signal, run.start_failed, run.unknown, run.asking);
                by_result.entry(result).or_default().push(run);
            }
            for mut runs in by_result.into_values() {
                runs.sort_unstable_by(|a, b| b.at.cmp(&a.at).then(b.id.cmp(&a.id)));
                groups.push((scope, location.clone(), runs, project.more() || project.revision.is_none()));
            }
        }
        groups.sort_unstable_by(|(a, _, x, _), (b, _, y, _)| y[0].at.cmp(&x[0].at).then(a.host.cmp(&b.host)).then(a.tree.cmp(&b.tree)).then(y[0].id.cmp(&x[0].id)));
        for (scope, location, runs, partial) in groups {
            let count = runs.len();
            let identify = |r: &Run| Id { scope: scope.clone(), job: r.id.clone() };
            let newest = runs[0];
            let mut id = identify(newest);
            if count > 1
                && !self.expanded.is_empty()
                && let Some(anchor) = runs.iter().find(|r| self.expanded.contains(&identify(r)))
            {
                id = identify(anchor);
            }
            let expanded = self.expanded.contains(&id);
            let line = |item, run| Row { item, run, location: location.clone(), count, expanded, partial };
            if count == 1 {
                rows.lines.push(line(Item::Run(id), newest.clone()));
                continue;
            }
            rows.lines.push(line(Item::Group(id.clone()), newest.clone()));
            if !expanded {
                continue;
            }
            let show = if self.all.contains(&id) { count } else { RECENT };
            for r in runs.into_iter().take(show) {
                rows.lines.push(line(Item::Run(identify(r)), r.clone()));
            }
            if count > show {
                rows.lines.push(line(Item::All(id), newest.clone()));
            }
        }
        rows
    }

    fn arrange(&mut self, height: f32, waiting: bool, cx: &mut Cx<ArmadaApp>) {
        if !self.dirty && self.height == height && (self.restoring.is_none() || waiting) {
            return;
        }
        let pos = self.save(cx);
        if self.dirty {
            self.rows = Rc::new(self.rebuild());
            self.dirty = false;
        }
        self.height = height;
        let find = |item: &Item| self.rows.lines.iter().position(|r| &r.item == item);
        let mut state = self.list.state_mut();
        state.selected.clear();
        state.cursor = None;
        state.anchor = None;
        if let Some(i) = pos.selected.as_ref().and_then(find) {
            state.select(i);
        }
        drop(state);
        if self.restoring.is_some() && waiting {
            return;
        }
        let top = pos.first.as_ref().and_then(find);
        if self.restoring.take().is_some() || top.is_some() {
            let offset = top.map_or(0., |i| i as f32 * height + pos.offset.min(height));
            self.list.scroll().set_offset_once_laid_out(cx, point(px(0.), px(-offset)));
        }
    }
}

impl ArmadaApp {
    pub(super) fn history_message(&mut self, message: Message, cx: &mut Cx<Self>) {
        let history = &mut self.helm.history;
        if let Message::Loaded(ticket, page) = message {
            history.prune(&self.connections);
            history.receive(ticket, page);
            if self.helm.active {
                cx.invalidate()
            }
            return;
        }
        if !self.helm.active {
            return;
        }
        history.restoring = None;
        match message {
            Message::Loaded(..) => unreachable!(),
            Message::Select => {}
            Message::Retry | Message::Earlier => {
                for (scope, p) in &mut history.projects {
                    if history.filter.0.as_ref().is_some_and(|h| h != &scope.host) {
                        continue;
                    }
                    if matches!(message, Message::Retry) {
                        p.failed = false;
                    } else if p.more() && !p.waiting() && !p.failed {
                        p.wanted = p.wanted.saturating_add(FIRST_PAGES);
                    }
                }
            }
            Message::Open(item) => {
                let Some(index) = history.rows.lines.iter().position(|r| r.item == item) else { return };
                history.list.state_mut().select(index);
                history.list.focus(cx);
                match item {
                    Item::Group(id) => {
                        if history.expanded.remove(&id) {
                            history.all.remove(&id);
                        } else {
                            history.expanded.insert(id);
                        }
                    }
                    Item::All(id) => {
                        history.all.insert(id);
                        // Down from the last recent run reaches the first extra one.
                        let mut pos = history.save(cx);
                        pos.selected = history.rows.lines.get(index.saturating_sub(1)).map(|r| r.item.clone());
                        history.restoring = Some(pos);
                    }
                    Item::Run(_) => {
                        if let Some(key) = history.rows.lines[index].key() {
                            return self.helm_message(super::Message::Open(key), cx);
                        }
                    }
                }
                history.dirty = true;
            }
        }
        cx.invalidate();
    }
}

#[derive(Clone, Copy, PartialEq, Hash)]
enum Field {
    Name,
    Agent,
    Result,
    Details,
    Runs,
    Updated,
}

fn columns(room: f32) -> (Vec<Field>, Vec<Column>) {
    use Field::*;
    let widest = [JobStatus::Running, JobStatus::Queued, JobStatus::Succeeded, JobStatus::Failed, JobStatus::Cancelled]
        .into_iter()
        .map(|s| jobs_view::status_said(s).1)
        .chain(["May need input"])
        .map(|label| f32::from(style::text_width(tr(label), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD))))
        .fold(0., f32::max);
    let result = (widest + 2. * m::CELL_INSET + 1.).ceil().max(94.);
    let mut left = room - olo_kit::widgets::SCROLL_BAR - 4.;
    let mut cols = Vec::new();
    for (field, title, min) in [(Name, "Job or run", 157.), (Result, "Result", result), (Runs, "Runs", 58.), (Updated, "Updated", 92.), (Agent, "Agent", 104.), (Details, "Details", 128.)] {
        let mut c = Column::new(title, min).no_sort().fits_title();
        if field != Name && c.width > left {
            continue;
        }
        if matches!(field, Runs | Updated) {
            c = c.right();
        }
        left -= c.width;
        cols.push((field, c));
    }
    cols.sort_by_key(|(field, _)| *field as u8);
    let weights = cols.iter().map(|(f, _)| matches!(f, Name | Details | Agent) as usize).sum::<usize>();
    let scale = olo_kit::scale_factor();
    let (mut at, mut prev) = (0., 0.);
    for (field, c) in &mut cols {
        let extra = if matches!(field, Name | Details | Agent) { left.max(0.) / weights as f32 } else { 0. };
        at += c.width + extra;
        let edge = (at * scale).round() / scale;
        c.width = edge - prev;
        prev = edge;
    }
    cols.into_iter().unzip()
}

fn age(r: &Run, now: i64) -> String {
    board::said_of_age(std::time::Duration::from_millis(now.saturating_sub(r.at).max(0) as u64))
}

fn draw(row: &Row, fields: &[Field], cell: &mut Cell, g: &mut Painter, now: i64) {
    use Field::*;
    let p = theme::palette();
    let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
    let normal = style::ui_font(FontWeight::NORMAL);
    let bold = style::ui_font(FontWeight::BOLD);
    let group = matches!(row.item, Item::Group(_));
    let more = matches!(row.item, Item::All(_));
    let run = &row.run;
    if group && !cell.selected {
        style::fill_rect(g, cell.bounds, style::c(olo_theme::mix(p.document_background, p.panel_background, 0.6)));
    }
    match fields[cell.column] {
        Name => {
            let b = cell.bounds;
            if group {
                let centre = point(b.left() + px(11.), b.center().y);
                style::latch(g, Bounds::centered_at(centre, size(px(10.), px(10.))), row.expanded, quiet);
            }
            let inset = if group || row.count == 1 { 16. } else { 28. };
            cell.bounds.origin.x += px(inset);
            cell.bounds.size.width -= px(inset);
            let two = (group || row.count == 1) && b.size.height >= px(m::LABEL_ROW * 2.);
            if two {
                cell.bounds.size.height = b.size.height / 2.;
            }
            let mut title = row.title();
            if group && !fields.contains(&Runs) {
                title = format!("{} · {title}", row.quantity());
            }
            let mut located = false;
            if group && !two {
                let full = format!("{title} · {}", row.location);
                if style::text_width(full.clone(), style::PLAIN_SIZE, bold.clone()) + px(2. * m::CELL_INSET) <= cell.bounds.size.width {
                    title = full;
                    located = true;
                }
            }
            let ink = if more && !cell.selected { style::c(olo_theme::readable(p.navigation_base, p.document_background, 4.5)) } else { cell.text_color };
            cell.text_with(g, title, if group || row.count == 1 { bold } else { normal.clone() }, ink);
            if two {
                cell.bounds.origin.y = b.center().y;
                let sub = if !fields.contains(&Result) { format!("{} · {}", status(run), row.location) } else { row.location.to_string() };
                cell.text_with(g, sub, normal, quiet);
            } else if !more {
                if !located {
                    cell.say(row.location.to_string());
                }
                if !fields.contains(&Result) {
                    cell.say(status(run))
                }
            }
            cell.bounds = b;
            if !more {
                cell.say(run.id.clone());
                if !fields.contains(&Agent) {
                    cell.say(run.by.clone().unwrap_or_default())
                }
                if !fields.contains(&Details) {
                    cell.say(detail(run))
                }
                if !fields.contains(&Updated) {
                    cell.say(age(run, now))
                }
            }
        }
        _ if more => {}
        Agent => cell.text_with(g, run.by.clone().unwrap_or_default(), normal, quiet),
        Result => {
            let ink = if !cell.selected && run.status == JobStatus::Failed { style::c(olo_theme::readable(p.failure, p.document_background, 4.5)) } else { cell.text_color };
            cell.text_with(g, status(run), if group { bold } else { normal }, ink)
        }
        Details => cell.text(g, detail(run)),
        Runs if group || row.count == 1 => cell.text_with(g, row.quantity(), bold, cell.text_color),
        Runs => {}
        Updated => cell.text_with(g, age(run, now), normal, quiet),
    }
}

impl History {
    fn table(&self, room: f32, header: bool, empty: &'static str, cx: &Cx<ArmadaApp>) -> Element {
        let (fields, cols) = columns(room);
        let rows = self.rows.clone();
        let keys = rows.clone();
        let open = rows.clone();
        let now = olo_armada_proto::now_ms();
        let looks = style::key((&fields, self.height.to_bits()));
        let mut table = ColumnListView::new(cx, "helm-history", &self.list, cols, rows.lines.len(), move |_, cell, g| {
            draw(&rows.lines[cell.row], &fields, cell, g, now);
        })
        .row_height(self.height)
        .row_key(move |_, i| {
            let r = &keys.lines[i];
            style::key((looks, &r.item, &r.location, &r.run.id, &r.run.name, &r.run.by, status(&r.run), detail(&r.run), r.count, r.expanded, r.partial, age(&r.run, now)))
        })
        .on_select(cx.msg(msg(Message::Select)))
        .on_press(cx.asks(move |app: &mut ArmadaApp, &(index, _): &(usize, olo_kit::Point<Pixels>), cx| {
            let Some(r) = open.lines.get(index) else { return true };
            if app.helm.history.rows.lines.get(index).is_none_or(|now| now.item != r.item) {
                return true;
            }
            if matches!(r.item, Item::Run(_)) {
                return false;
            }
            app.history_message(Message::Open(r.item.clone()), cx);
            true
        }))
        .empty_text(tr(empty));
        let keys = self.rows.clone();
        table = table.on_open(cx.msg_with(move |i: &usize| msg(Message::Open(keys.lines[*i].item.clone()))));
        if !header {
            table = table.no_header()
        }
        table.into_element()
    }
}

impl ArmadaApp {
    pub(super) fn history_page(&mut self, width: f32, height: f32, cx: &mut Cx<Self>) -> Element {
        let view = &self.helm.view;
        let h = &mut self.helm.history;
        h.prune(&self.connections);
        let filter = (view.host.clone(), view.query.trim().to_lowercase());
        if h.filter != filter {
            h.filter = filter;
            h.dirty = true;
        }
        let states = self.connections.states();
        let mut unavailable = false;
        let mut pending = false;
        for host in &self.config.hosts {
            if view.host.as_ref().is_some_and(|id| id != &host.id) {
                continue;
            }
            let Some((book, older)) = self.connections.helm(&host.id) else {
                unavailable = true;
                continue;
            };
            if !book.live {
                let failed = book.failed || older || matches!(states.get(&host.id), Some(host_dialog::HostState::Disconnected | host_dialog::HostState::Unreachable(_)));
                unavailable |= failed;
                pending |= !failed;
                continue;
            }
            let Some(conn) = self.connections.route(&host.id) else {
                unavailable = true;
                continue;
            };
            let label = host.shown_label();
            for project in &book.projects {
                let scope = Scope { host: host.id.clone(), tree: project.tree.clone() };
                h.load(&scope, &conn, project, &book.epoch, &label, cx);
            }
        }
        let (mut waiting, mut more, mut legacy, mut retry) = (false, false, false, false);
        for (s, p) in &h.projects {
            if view.host.as_ref().is_some_and(|id| id != &s.host) {
                continue;
            }
            waiting |= p.waiting();
            more |= p.more() && !p.failed;
            retry |= p.failed;
            legacy |= p.revision.is_none();
        }
        let edge = if width < 400. { m::SPACING } else { m::WINDOW_INSET };
        let room = width - 2. * edge;
        let short = height < 270.;
        let slot = if short { m::LIST_ROW } else { 2. * m::LABEL_ROW + 4. };
        h.arrange(slot, waiting || pending, cx);
        let rows = &h.rows;
        let empty = if unavailable || retry {
            "Some runs are unavailable."
        } else if waiting || pending {
            "Loading runs…"
        } else if !view.query.is_empty() {
            "No matching runs"
        } else {
            "No runs yet"
        };
        let run_count = if more || retry || unavailable || pending {
            count(rows.total as u64, "1 run loaded", "{n} runs loaded")
        } else if legacy {
            count(rows.total as u64, "1 recent run", "{n} recent runs")
        } else {
            count(rows.total as u64, "1 run", "{n} runs")
        };
        let note = if retry || unavailable {
            tr("Some runs are unavailable.")
        } else if waiting {
            tr("Loading runs…")
        } else if legacy {
            tr("Older hosts show up to 200 recent runs and 200 archived runs per project.")
        } else {
            tr("Grouped by job and result")
        };
        let mut heading = div()
            .flex()
            .items_center()
            .w_full()
            .flex_shrink_0()
            .gap(px(m::SPACING))
            .h(px(m::CONTROL_HEIGHT))
            .child(StringView::new(run_count).bold(true))
            .child(div().flex_1().min_w_0().child(StringView::new(note).dim(true).cut_words(true)));
        if retry {
            heading = heading.child(Button::new("Try Again").on_click(cx.msg(msg(Message::Retry))));
        }
        if more && !waiting {
            heading = heading.child(Button::new("Load earlier runs").on_click(cx.msg(msg(Message::Earlier))));
        } else if room > 540. && !legacy && !retry && !waiting && !unavailable {
            let totals = format!("{} · {}", olo_kit::tr!("{} failed", rows.failed), olo_kit::tr!("{} passed", rows.passed));
            heading = heading.child(StringView::new(totals).dim(true).right(true));
        }
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h_0()
            .min_w_0()
            .px(px(edge))
            .pt(px(if short { m::TIGHT } else { m::SPACING }))
            .pb(px(m::WINDOW_INSET))
            .gap(px(if short { m::TIGHT } else { m::SPACING }))
            .child(heading)
            .child(div().flex_1().min_h_0().w_full().child(h.table(room, height > 175., empty, cx)));
        let selected = h.selected().filter(|r| !matches!(r.item, Item::All(_)));
        if height > 355.
            && let Some(row) = selected
        {
            let run = &row.run;
            let date = olo_kit::when::ahead(run.at.div_euclid(1000), olo_kit::when::now(), olo_kit::when::twenty_four_hour());
            let summary = [run.name.as_str(), run.by.as_deref().unwrap_or_default(), &date].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .w_full()
                    .gap(px(m::TIGHT))
                    .child(StringView::new(summary).bold(true).cut_words(true).height(m::LABEL_ROW))
                    .child(StringView::new(olo_kit::tr!("Run {}", &run.id)).mono(true).cut(true).height(m::LABEL_ROW)),
            );
        }
        let foot = selected.map(|row| [row.location.as_ref(), status(&row.run), &detail(&row.run)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")).unwrap_or_default();
        let mut button = Button::new("Open Job").enabled(selected.is_some());
        if let Some(key) = selected.and_then(Row::key) {
            button = button.id(format!("helm-run-{}", style::key(&key))).on_click(cx.msg(Msg::Helm(super::Message::Open(key))));
        }
        body.child(
            div()
                .flex()
                .items_center()
                .gap(px(m::SPACING))
                .h(px(m::CONTROL_HEIGHT))
                .flex_shrink_0()
                .w_full()
                .child(div().flex_1().min_w_0().child(StringView::new(foot).cut_words(true)))
                .child(button),
        )
        .into_element()
    }
}
