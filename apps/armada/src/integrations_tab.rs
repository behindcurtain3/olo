//! Project and host installations. Only the view, filter and selected ids survive a reload.
use super::*;
use olo_armada_proto::integrations::{AgentSkill, Auth, Binding, Installed, Mcp, Origin, Reload, Scope, Server, Skill, Skills, Status, Support, Transport};
use olo_kit::{
    when,
    widgets::{Segment, SegmentedControl, TextView, button_width, inline_error, segmented_width, text_view},
    words::tr,
};
mod dialog;

const VIEWS: [&str; 2] = ["MCP Servers", "Skills"];
const CLIENTS: [CliKind; 4] = [CliKind::Claude, CliKind::Codex, CliKind::Antigravity, CliKind::Pi];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Place {
    host: String,
    tree: String,
    skills: bool,
    views: [Choice; 2],
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Choice {
    range: usize,
    filter: String,
    selected: Option<String>,
}

#[derive(Clone)]
pub(super) enum Action {
    View(bool),
    Range(usize),
    Filter,
    Select,
    Details,
    Back,
    Refresh,
    Listed(u64, Arc<Catalog>),
    Read(u64, String, Result<Arc<Skills>, String>),
    Open(Task),
    Changed(u64),
    Vault(u64),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Task {
    Add,
    Edit,
    Remove,
    Test,
    Login,
    Toggle(CliKind),
    Update,
    Reload,
    Inspect,
}

#[derive(Default)]
pub(super) struct Catalog {
    entries: Vec<Entry>,
    codex_login: bool,
    projects: Vec<String>,
    errors: Vec<String>,
}

#[derive(Clone)]
enum Entry {
    Managed(Server),
    Account(String),
    Skill(Installed),
}

impl Entry {
    fn scope(&self) -> Scope {
        match self {
            Self::Managed(s) => s.scope,
            Self::Account(_) => Scope::Host,
            Self::Skill(s) => s.scope,
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Managed(s) => format!("{:?}/mcp/{}", s.scope, s.id),
            Self::Account(name) => format!("host/agy/{name}"),
            Self::Skill(s) => format!("{:?}/skill/{}", s.scope, s.id),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Managed(s) => &s.name,
            Self::Account(name) => name,
            Self::Skill(s) => &s.name,
        }
    }

    fn writable(&self) -> bool {
        matches!(self, Self::Managed(_) | Self::Skill(Installed { origin: Origin::Imported { .. }, .. }))
    }

    fn state(&self, program: Option<CliKind>) -> &'static str {
        match self {
            Self::Account(_) => {
                if program.is_none() || program == Some(CliKind::Antigravity) {
                    "Read only"
                } else {
                    "·"
                }
            }
            Self::Managed(s) => {
                if let Some(cli) = program {
                    match cli {
                        CliKind::Pi => return "Unsupported",
                        CliKind::Antigravity => return "Host only",
                        _ if !s.harnesses.contains(&cli) => return "Off",
                        CliKind::Claude if oauth(s) => return "No sign-in",
                        _ => {}
                    }
                }
                if s.harnesses.is_empty() {
                    return "Off";
                }
                if oauth(s) && !s.harnesses.contains(&CliKind::Codex) {
                    return "No sign-in";
                }
                status_label(&s.status)
            }
            Self::Skill(s) => {
                let mut copies = s.copies.iter().filter(|c| program.is_none_or(|cli| c.harnesses.contains(&cli))).peekable();
                if copies.peek().is_none() {
                    return if program.is_none() { "Missing" } else { "Off" };
                }
                if copies.any(|c| c.conflict) {
                    return "Conflict";
                }
                match s.origin {
                    Origin::BuiltIn => "Built in",
                    Origin::Local => "Local",
                    Origin::Imported { .. } => "Installed",
                }
            }
        }
    }

    fn column(&self, title: &str, project: &str) -> String {
        match title {
            "Server" | "Skill" => self.name().to_owned(),
            "Scope" => if self.scope() == Scope::Host { tr("Host") } else { project }.to_owned(),
            "Revision" => match self {
                Self::Skill(s) => revision(s),
                _ => String::new(),
            },
            "Type" => match self {
                Self::Managed(s) => match s.transport {
                    Transport::Stdio { .. } => "stdio",
                    Transport::Http { .. } => "HTTP",
                },
                _ => "Antigravity",
            }
            .to_owned(),
            _ => tr(self.state(CLIENTS.into_iter().find(|cli| cli.display_name() == title))).into(),
        }
    }
}

fn revision(s: &Installed) -> String {
    s.revision.chars().take(9).collect()
}

fn oauth(s: &Server) -> bool {
    matches!(s.transport, Transport::Http { auth: Auth::OAuth, .. })
}

fn field_available<'a>(items: &'a [VaultItemSummary], tree: &str, binding: &Binding) -> Option<&'a VaultItemSummary> {
    items
        .iter()
        .find(|i| i.tree_id == tree && i.item_id == binding.item_id && i.share.allows(chrono::Utc::now().timestamp_millis()) && i.field_keys.contains(&binding.field) && !vault_tab::is_ssh_key(i))
}

fn request(tree: &str, scope: Scope, change: Mcp) -> Request {
    Request::Mcp { tree_id: if scope == Scope::Project { tree.into() } else { String::new() }, scope, change }
}

fn skill_request(tree: &str, scope: Scope, change: Skill) -> Request {
    Request::Skill { tree_id: if scope == Scope::Project { tree.into() } else { String::new() }, scope, change }
}

fn skill_data(reply: ResponseData) -> Result<Skills, String> {
    match reply {
        ResponseData::ManagedSkills(s) => Ok(s),
        _ => Err(tr("the daemon answered something else").into()),
    }
}

impl Catalog {
    fn read(conn: &ArmadaConn, tree: &str, skills: bool) -> Self {
        let mut result = Self::default();
        for scope in [Scope::Project, Scope::Host] {
            if scope == Scope::Project && tree.is_empty() {
                continue;
            }
            let call = if skills { skill_request(tree, scope, Skill::List) } else { request(tree, scope, Mcp::List) };
            match conn.call(call) {
                Ok(ResponseData::McpServers(data)) if !skills => {
                    result.codex_login |= matches!(data.support.get("codex"), Some(Support::Managed { browser_sign_in: true }));
                    if scope == Scope::Host {
                        result.projects = data.affected_projects;
                    }
                    result.entries.extend(data.managed.into_iter().filter(|s| s.scope == scope).map(Entry::Managed));
                    result.entries.extend(data.antigravity_read_only.into_iter().map(Entry::Account));
                }
                Ok(ResponseData::ManagedSkills(data)) if skills => result.entries.extend(data.skills.into_iter().filter(|s| s.scope == scope).map(Entry::Skill)),
                Err(e) => result.errors.push(format!("{} · {}", tr(if scope == Scope::Host { "Host" } else { "Project" }), e)),
                _ => result.errors.push(tr("the daemon answered something else").into()),
            }
        }
        result
    }
}

pub(super) struct Pane {
    pub(super) places: Vec<Place>,
    pub(super) start_skills: bool,
    pub(super) list: ListModel,
    pub(super) filter: Child<TextField>,
    pub(super) filter_drawn: bool,
    at: Option<usize>,
    from: std::sync::Weak<ArmadaConn>,
    ticket: u64,
    preview_id: u64,
    reading: bool,
    catalog: Arc<Catalog>,
    visible: Vec<usize>,
    details: bool,
    preview: Child<TextView>,
    copies: ListModel,
    programs: ListModel,
    dialog: Option<olo_kit::WindowHandle<dialog::Editor>>,
}

impl Pane {
    pub(super) fn new(places: Vec<Place>, cx: &mut Cx<ArmadaApp>) -> Self {
        let filter = cx.new_view(|_| TextField::new().name("Filter").hint("Filter…"));
        cx.subscribe(&filter, |this, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Changed | TextFieldEvent::Typed(_)) {
                this.message(Msg::Integrations(Action::Filter), cx);
            }
        });
        Self {
            places,
            filter,
            filter_drawn: false,
            at: None,
            from: Default::default(),
            start_skills: false,
            list: ListModel::new(false),
            ticket: 0,
            preview_id: 0,
            reading: false,
            catalog: Default::default(),
            visible: Vec::new(),
            details: false,
            preview: text_view(cx, |v| v.wrap(true).links(false)),
            copies: ListModel::new(false),
            programs: ListModel::new(false),
            dialog: None,
        }
    }

    pub(super) fn skills(&self) -> bool {
        self.at.is_some_and(|i| self.places[i].skills)
    }

    fn choice(&self) -> Option<&Choice> {
        self.at.map(|i| &self.places[i].views[self.skills() as usize])
    }

    fn picked(&self) -> Option<&Entry> {
        let key = self.choice()?.selected.as_deref()?;
        self.visible.iter().map(|&i| &self.catalog.entries[i]).find(|e| e.key() == key)
    }

    fn narrow(&mut self) {
        let Some(at) = self.at else { return };
        let which = self.skills() as usize;
        let choice = &mut self.places[at].views[which];
        let needle = choice.filter.trim().to_lowercase();
        self.visible = self
            .catalog
            .entries
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                let shown = match choice.range {
                    1 => item.scope() == Scope::Project,
                    2 => item.scope() == Scope::Host,
                    _ => true,
                };
                shown && (needle.is_empty() || item.name().to_lowercase().contains(&needle))
            })
            .map(|(i, _)| i)
            .collect();
        if !self.visible.iter().any(|&i| Some(self.catalog.entries[i].key()) == choice.selected) {
            choice.selected = self.visible.first().map(|&i| self.catalog.entries[i].key());
        }
        if self.visible.is_empty() {
            self.details = false;
        }
    }

    fn clear(&mut self) {
        self.ticket += 1;
        self.at = None;
        self.from = Default::default();
        self.visible.clear();
        self.catalog = Default::default();
        self.details = false;
        self.reading = false;
        if let Some(window) = self.dialog.take() {
            window.close();
        }
    }
}

impl ArmadaApp {
    pub(super) fn sync_integrations(&mut self, cx: &mut Cx<Self>) {
        let pane = &mut self.integrations;
        if self.tab != MainTab::Integrations || self.conn.is_none() {
            if pane.at.is_some() {
                pane.clear();
            }
            return;
        }
        let conn = self.conn.as_ref().unwrap();
        let tree = self.active_tree.as_deref().unwrap_or_default();
        if let Some(i) = pane.at
            && pane.from.as_ptr() == Arc::as_ptr(conn)
            && pane.places[i].tree == tree
        {
            return;
        }
        pane.clear();
        let host = self.host_key();
        let pane = &mut self.integrations;
        let index = pane.places.iter().position(|p| p.host == host && p.tree == tree).unwrap_or_else(|| {
            pane.places.push(Place { host, tree: tree.into(), ..Default::default() });
            pane.places.len() - 1
        });
        pane.at = Some(index);
        pane.from = Arc::downgrade(conn);
        if pane.start_skills {
            pane.places[index].skills = true;
            pane.start_skills = tree.is_empty();
        }
        self.read_integrations(cx);
    }

    fn read_integrations(&mut self, cx: &mut Cx<Self>) {
        let pane = &mut self.integrations;
        let (Some(at), Some(conn)) = (pane.at, pane.from.upgrade()) else { return };
        let tree = pane.places[at].tree.clone();
        let skills = pane.skills();
        let text = pane.places[at].views[skills as usize].filter.clone();
        if pane.filter.read(cx).text() != text {
            pane.filter.update(cx, |field, cx| field.set_text(text, cx));
        }
        pane.ticket += 1;
        pane.reading = true;
        pane.visible.clear();
        pane.catalog = Default::default();
        let ticket = pane.ticket;
        cx.work(move || Arc::new(Catalog::read(&conn, &tree, skills)), move |catalog| Msg::Integrations(Action::Listed(ticket, catalog)));
        cx.invalidate();
    }

    fn read_skill(&mut self, cx: &mut Cx<Self>) {
        let pane = &mut self.integrations;
        let (Some(Entry::Skill(s)), Some(conn)) = (pane.picked(), pane.from.upgrade()) else { return };
        let key = pane.picked().unwrap().key();
        let id = s.id.clone();
        let req = skill_request(self.active_tree.as_deref().unwrap_or_default(), s.scope, Skill::Show { name: s.name.clone() });
        pane.preview_id += 1;
        let ticket = pane.preview_id;
        pane.preview.update(cx, |view, cx| view.set_text(tr("Reading…"), None, cx));
        cx.work(
            move || {
                let data = conn.call(req).and_then(skill_data)?;
                // A host can have two local copies with the same name and different revisions.
                if data.skills.first().is_none_or(|s| s.id != id) {
                    return Err(tr("Conflict").into());
                }
                Ok(Arc::new(data))
            },
            move |data| Msg::Integrations(Action::Read(ticket, key, data)),
        );
    }

    pub(super) fn integrations_action(&mut self, action: Action, cx: &mut Cx<Self>) {
        if let Action::View(skills) = action
            && self.tab != MainTab::Integrations
        {
            self.integrations.start_skills = skills;
            self.message(Msg::SelectTab(MainTab::Integrations.index()), cx);
            return;
        }
        let pane = &mut self.integrations;
        let Some(at) = pane.at else { return };
        let which = pane.skills() as usize;
        match action {
            Action::Refresh => self.read_integrations(cx),
            Action::Changed(t) if t == pane.ticket => self.read_integrations(cx),
            Action::View(skills) if skills != pane.skills() => {
                pane.start_skills = false;
                pane.places[at].skills = skills;
                pane.details = false;
                pane.list.focus(cx);
                self.read_integrations(cx);
            }
            Action::Listed(t, data) if t == pane.ticket => {
                pane.catalog = data;
                pane.reading = false;
                pane.narrow();
                self.read_skill(cx);
            }
            Action::Read(t, key, data) if t == pane.preview_id && pane.picked().is_some_and(|e| e.key() == key) => {
                let words = match data {
                    Ok(data) => data.preview.clone().unwrap_or_else(|| tr("Conflict").into()),
                    Err(why) => why,
                };
                pane.preview.update(cx, |view, cx| view.set_text(words, None, cx));
            }
            Action::Filter | Action::Range(_) => {
                let choice = &mut pane.places[at].views[which];
                match action {
                    Action::Range(i) => choice.range = i,
                    _ => choice.filter = pane.filter.read(cx).text().to_owned(),
                }
                let old = choice.selected.clone();
                pane.narrow();
                if old != pane.choice().and_then(|c| c.selected.clone()) {
                    self.read_skill(cx);
                }
            }
            Action::Select => {
                let key = pane.list.selected_row().and_then(|i| pane.visible.get(i)).map(|&i| pane.catalog.entries[i].key());
                if pane.places[at].views[which].selected == key {
                    return;
                }
                pane.places[at].views[which].selected = key;
                self.read_skill(cx);
            }
            Action::Details => pane.details = true,
            Action::Back => {
                pane.details = false;
                pane.list.focus(cx);
            }
            Action::Vault(t) if t == pane.ticket => self.message(Msg::SelectTab(MainTab::Vault.index()), cx),
            Action::Open(task) => self.open_integration(task, cx),
            _ => return,
        }
        cx.invalidate();
    }
}

fn scope_name(scope: Scope, project: &str) -> String {
    match scope {
        Scope::Project => format!("{} · {project}", tr("Project")),
        Scope::Host => tr("Host").into(),
    }
}

fn width(text: &str) -> f32 {
    f32::from(style::text_width(text.to_owned(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))).ceil()
}

fn bar() -> Element {
    div().flex().flex_row().w_full().gap(px(m::SPACING)).items_center().flex_shrink_0().into_element()
}

fn summary(server: &Server) -> String {
    match &server.transport {
        Transport::Http { url, auth } => {
            let method = match auth {
                Auth::None => "",
                Auth::OAuth => "OAuth",
                Auth::VaultHeader { header, .. } => header,
            };
            if method.is_empty() { url.clone() } else { format!("{url} · {method}") }
        }
        Transport::Stdio { command, args, env_bindings } => {
            let args = args.join(" ");
            let keys = env_bindings.keys().cloned().collect::<Vec<_>>().join(", ");
            [command.as_str(), &args, &keys].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
        }
    }
}

fn status_label(status: &Status) -> &'static str {
    match status {
        Status::Untested => "Untested",
        Status::NeedsSignIn => "Needs Sign-In",
        Status::SignedIn { .. } => "Signed in",
        Status::Ready { .. } => "Ready",
        Status::Failed => "Failed",
        Status::TimedOut => "Timed out",
        Status::Unavailable => "Unavailable",
    }
}

fn test_result(server: &Server) -> String {
    let Some(at) = server.tested_at else { return tr("Untested").into() };
    let at = when::date_and_time(at / 1000, when::now(), when::twenty_four_hour());
    if let Status::Ready { tools } = server.status { format!("{at} · {} · {tools}", tr("Tools")) } else { at }
}

fn missing_binding(s: &Server, vault: &VaultSnapshot) -> bool {
    let missing = |b: &Binding| field_available(&vault.items, &vault.tree_id, b).is_none();
    match &s.transport {
        Transport::Stdio { env_bindings, .. } => env_bindings.values().any(missing),
        Transport::Http { auth: Auth::VaultHeader { binding, .. }, .. } => missing(binding),
        _ => false,
    }
}

fn status_mark(state: &str) -> Option<StatusMark> {
    match state {
        "Failed" | "Timed out" | "Unavailable" | "Conflict" | "Missing" => Some(StatusMark::Error),
        "Needs Sign-In" | "No sign-in" => Some(StatusMark::Warning),
        "Ready" | "Signed in" | "Installed" => Some(StatusMark::Healthy),
        _ => None,
    }
}

fn action(cx: &Cx<ArmadaApp>, label: &'static str, task: Task) -> Button {
    Button::new(label).on_click(cx.msg(Msg::Integrations(Action::Open(task))))
}

impl ArmadaApp {
    fn integration_table(&self, cx: &mut Cx<Self>, w: f32, project: &str) -> Element {
        let pane = &self.integrations;
        let skills = pane.skills();
        let id = if skills { "managed-skills" } else { "mcp-servers" };
        let first = if skills { "Skill" } else { "Server" };
        let kind = if skills { "Revision" } else { "Type" };
        let kind_width = if skills { 94.0 } else { width("Antigravity") + 2.0 * m::CELL_INSET };
        let room = w - olo_kit::widgets::SCROLL_BAR - 4.0;
        let status_width = |cli| {
            let longest = pane.visible.iter().map(|&i| pane.catalog.entries[i].state(cli)).collect::<BTreeSet<_>>().into_iter().map(|s| width(tr(s))).fold(0.0, f32::max);
            (longest + 28.0).max(86.0)
        };
        let mut extra = vec![("Scope", Column::new("Scope", width(tr("Host")).max(width(project).min(118.0)) + 18.0).fits_title()), (kind, Column::new(kind, kind_width).fits_title())];
        for cli in CLIENTS {
            extra.push((cli.display_name(), Column::new(cli.display_name(), status_width(Some(cli))).fits_title()));
        }
        let used = |cols: &[(&str, Column)]| cols.iter().map(|(_, col)| col.width).sum::<f32>();
        if used(&extra) + 138.0 > room {
            extra.truncate(2);
            extra.push(("Status", Column::new("Status", status_width(None)).fits_title()));
            if used(&extra) + 120.0 > room {
                extra.remove(1);
            }
            if used(&extra) + 88.0 > room {
                extra[0].1 = Column::new("Scope", width(tr("Host")).max(50.0) + 16.0).fits_title();
                extra[1].1.width = extra[1].1.width.min((room - extra[0].1.width - 80.0).max(65.0));
            }
        }
        let titles: Vec<_> = std::iter::once(first).chain(extra.iter().map(|c| c.0)).collect();
        let mut columns = vec![Column::new(first, (room - used(&extra)).max(60.0))];
        columns.extend(extra.into_iter().map(|(_, c)| c));
        let list = &pane.list;
        let rows = pane.visible.len();
        self.sorted(cx, id, list, &titles, rows, |row, title| sort_text(pane.catalog.entries[pane.visible[row]].column(title, project)));
        let picked = pane.choice().and_then(|c| c.selected.as_ref());
        if let Some(i) = pane.visible.iter().position(|&i| Some(&pane.catalog.entries[i].key()) == picked) {
            if list.selected_row() != Some(i) {
                list.select_row(i);
            }
        } else {
            list.state_mut().selected.clear();
        }
        let names = titles.clone();
        let project = project.to_owned();
        let table = ColumnListView::new(cx, id, list, columns, rows, move |app: &Self, cell: &mut Cell, g| {
            let pane = &app.integrations;
            let Some(&index) = pane.visible.get(pane.list.app_row(cell.row)) else { return };
            let item = &pane.catalog.entries[index];
            let title = names[cell.column];
            if title == "Status" || CLIENTS.iter().any(|c| c.display_name() == title) {
                let state = item.state(CLIENTS.into_iter().find(|cli| cli.display_name() == title));
                let mark = status_mark(state);
                if let Some(mark) = mark {
                    return board::paint_marked(cell, g, mark, tr(state), &theme::palette());
                }
            }
            cell.text(g, item.column(title, &project));
        })
        .row_height(30.0)
        .type_select(|app, row| {
            let pane = &app.integrations;
            pane.visible.get(pane.list.app_row(row)).map(|&i| pane.catalog.entries[i].name().to_owned()).unwrap_or_default().into()
        })
        .on_select(cx.msg(Msg::Integrations(Action::Select)))
        .on_open(cx.msg_with(|_: &usize| Msg::Integrations(Action::Details)))
        .empty_text(if pane.reading {
            "Reading…"
        } else if !pane.catalog.entries.is_empty() {
            "No matches"
        } else if skills {
            "No skills"
        } else {
            "No MCP servers"
        });
        sorts(table, cx, id, list, &titles).into_element()
    }

    pub(super) fn build_integrations_tab(&mut self, cx: &mut Cx<Self>, avail_w: f32, h: f32) -> Element {
        let w = avail_w - self.page_insets();
        let project = self.shown_project().map(|p| p.name.clone()).or_else(|| self.active_tree.clone()).unwrap_or_default();
        let back = self.back_in_page();
        let pane = &self.integrations;
        let skills = pane.skills();
        let item = pane.picked();
        let gap = if h < 210.0 { m::TIGHT } else { m::STACK };
        let mut page = div().size_full().flex().flex_col().gap(px(gap));
        let short = h < 476.0 || w < 510.0;
        if short && pane.details && item.is_some() {
            self.integrations.filter_drawn = false;
            return self.integration_details(cx, self.integrations.picked().unwrap(), &project, w, h, true);
        }
        let add = if skills { "Import Skill…" } else { "Add Server…" };
        let add_width = button_width(add, false);
        let switch = segmented_width(&VIEWS.map(Segment::new));
        let mut head = bar();
        if back {
            head = head.child(ArrowButton::back("Show Agents").on_click(cx.msg(Msg::ShowSidebar)));
        }
        let range =
            MenuField::new("mcp-scope", ["Project and Host", "Project", "Host"].map(SharedString::from).to_vec(), if project.is_empty() { 2 } else { pane.choice().map_or(0, |c| c.range.min(2)) })
                .enabled(!project.is_empty())
                .name("Scope")
                .on_change(cx.msg_with(|i: &usize| Msg::Integrations(Action::Range(*i))));
        let range_w = range.natural_width();
        let range = range.width(range_w);
        let switch_room = w - add_width - m::SPACING - if back { m::CONTROL_HEIGHT + m::SPACING } else { 0.0 };
        let choose = cx.msg_with(|i: &usize| Msg::Integrations(Action::View(*i == 1)));
        head = if switch <= switch_room {
            head.child(SegmentedControl::new("integration-view", VIEWS, skills as usize).on_choose(choose))
        } else {
            head.child(MenuField::new("integration-view", VIEWS.map(SharedString::from).to_vec(), skills as usize).name("MCPs & Skills").width(switch_room).on_change(choose))
        };
        let together = switch_room > switch + range_w + 160.0 + 2.0 * m::SPACING;
        let filter = div().flex_1().min_w_0().child(TextControl::new(cx, &pane.filter));
        let add = action(cx, add, Task::Add).enabled(!pane.reading && pane.at.is_some());
        if together {
            page = page.child(head.child(range).child(filter).child(add));
        } else {
            page = page.child(head.child(div().flex_1()).child(add)).child(bar().child(range).child(filter));
        }
        let errors = &pane.catalog.errors;
        if let Some(first) = errors.first() {
            page = page.child(StringView::new(first.clone()).small(true).color(style::c(theme::palette().failure)).cut(true).height(m::LABEL_ROW));
        }
        let remaining = h - (if together { 1.0 } else { 2.0 }) * (m::CONTROL_HEIGHT + gap) - if errors.is_empty() { 0.0 } else { m::LABEL_ROW + gap };
        let table = self.integration_table(cx, w, &project);
        page = page.child(div().w_full().flex_1().min_h_0().child(table));
        if let Some(row) = item.filter(|_| !short) {
            let detail_h = if matches!(row, Entry::Account(_)) { 118.0 } else { (remaining * 0.58).clamp(254.0, 356.0) };
            page = page.child(div().w_full().h(px(detail_h)).flex_shrink_0().child(self.integration_details(cx, row, &project, w, detail_h, false)));
        } else if remaining >= 104.0 {
            let mut foot = bar().child(
                div().flex_1().min_w_0().child(StringView::new(item.map(|r| r.name().to_owned()).unwrap_or_default()).small(true).beside(style::PLAIN_SIZE).height(m::LABEL_ROW).dim(true).cut(true)),
            );
            foot = foot.child(Button::new("Details…").enabled(item.is_some()).on_click(cx.msg(Msg::Integrations(Action::Details))));
            if let Some(Entry::Managed(s)) = item
                && oauth(s)
                && s.harnesses.contains(&CliKind::Codex)
                && pane.catalog.codex_login
            {
                foot = foot.child(action(cx, "Sign In…", Task::Login));
            } else {
                foot = foot.child(Button::new("Refresh").enabled(!pane.reading).on_click(cx.msg(Msg::Integrations(Action::Refresh))));
            }
            page = page.child(foot);
        }
        self.integrations.filter_drawn = true;
        page.into_element()
    }

    fn integration_details(&self, cx: &Cx<Self>, item: &Entry, project: &str, w: f32, h: f32, compact: bool) -> Element {
        let pane = &self.integrations;
        let mut page = div().size_full().flex().flex_col().gap(px(if h < 290.0 { m::TIGHT } else { m::STACK }));
        let mut header = bar();
        if compact {
            header = header.child(ArrowButton::back("Back").on_click(cx.msg(Msg::Integrations(Action::Back))));
        }
        header = header
            .child(div().flex_1().min_w_0().child(StringView::new(item.name().to_owned()).bold(true).cut(true)))
            .child(div().flex_1().min_w_0().child(StringView::new(scope_name(item.scope(), project)).small(true).dim(true).cut(true).right(true)));
        page = page.child(header);
        let mut footer = button_row().flex_wrap().w_full().flex_shrink_0();
        match item {
            Entry::Managed(server) => {
                let needs_field = missing_binding(server, &self.vault);
                let mut endpoint = bar().child(div().flex_1().min_w_0().child(StringView::new(summary(server)).cut(true)));
                if needs_field {
                    endpoint = endpoint.child(Button::new("Go to Vault").on_click(cx.msg(Msg::SelectTab(MainTab::Vault.index()))));
                }
                page = page.child(endpoint);
                let info = if needs_field {
                    tr("Choose a shared Vault field.").to_owned()
                } else if oauth(server) {
                    tr("Claude Code can’t sign in here. Test OAuth in the signed-in program.").to_owned()
                } else if server.tested_at.is_some() && w < 610.0 {
                    test_result(server)
                } else {
                    tr("Changes apply when agents next start.").into()
                };
                if h >= 196.0 || (h >= 122.0 && w >= 600.0) {
                    page = page.child(StringView::new(info).dim(!needs_field).small(true).lines(if h >= 196.0 { 2 } else { 1 }));
                }
                if (h >= 250.0 && w >= 450.0) || (h >= 340.0 && w >= 360.0) {
                    let program = Column::new("Program", 122.0).no_sort().fits_title();
                    let use_it = Column::new("Use", 58.0).no_sort().fits_title();
                    let left = w - program.width - use_it.width - olo_kit::widgets::SCROLL_BAR - 4.0;
                    let show_check = left >= 390.0 && server.tested_at.is_some() && !oauth(server);
                    let mut columns = vec![program, use_it, Column::new("Status", if show_check { 174.0 } else { left }).no_sort()];
                    if show_check {
                        columns.push(Column::new("Checked", left - 174.0).no_sort());
                    }
                    let row_h = if h >= 290.0 { 30.0 } else { m::LIST_ROW };
                    let mut table = ColumnListView::new(cx, "mcp-clients", &pane.programs, columns, CLIENTS.len(), |app: &Self, cell: &mut Cell, g| {
                        let Some(entry @ Entry::Managed(s)) = app.integrations.picked() else { return };
                        let cli = CLIENTS[cell.row];
                        match cell.column {
                            0 => cell.text(g, cli.display_name()),
                            2 => {
                                let state = entry.state(Some(cli));
                                if let Some(mark) = status_mark(state) {
                                    board::paint_marked(cell, g, mark, tr(state), &theme::palette());
                                } else {
                                    cell.text(g, tr(state));
                                }
                            }
                            3 if s.harnesses.contains(&cli) && !oauth(s) && s.tested_at.is_some() => cell.text(g, test_result(s)),
                            _ => {}
                        }
                    })
                    .row_height(row_h);
                    for (i, cli) in [CliKind::Claude, CliKind::Codex].into_iter().enumerate() {
                        let check = CheckBox::new(cli.display_name(), server.harnesses.contains(&cli))
                            .mark_only()
                            .tip(tr(item.state(Some(cli))))
                            .on_toggle(cx.msg_with(move |_: &bool| Msg::Integrations(Action::Open(Task::Toggle(cli)))));
                        table = table.over_cell(i, 1, div().size_full().flex().items_center().px(px(m::CELL_INSET)).child(check));
                    }
                    page = page.child(div().w_full().h(px(olo_kit::widgets::list_height(CLIENTS.len(), row_h, true))).flex_shrink_0().child(table));
                } else if h >= 170.0 {
                    let mut options = bar();
                    for cli in [CliKind::Claude, CliKind::Codex] {
                        options = options.child(
                            CheckBox::new(cli.display_name(), server.harnesses.contains(&cli))
                                .tip(tr(item.state(Some(cli))))
                                .on_toggle(cx.msg_with(move |_: &bool| Msg::Integrations(Action::Open(Task::Toggle(cli))))),
                        );
                    }
                    page = page.child(options);
                }
                if oauth(server) {
                    footer = footer.child(action(cx, "Sign In…", Task::Login).enabled(pane.catalog.codex_login && server.harnesses.contains(&CliKind::Codex)));
                } else {
                    footer = footer.child(action(cx, "Test Connection", Task::Test).enabled(!needs_field));
                }
                footer = footer.child(action(cx, "Edit…", Task::Edit));
            }
            Entry::Account(_) => {
                page = page.child(StringView::new("Antigravity · Read only").dim(true).cut(true));
            }
            Entry::Skill(s) => {
                let source = match &s.origin {
                    Origin::Imported { source } => source.clone(),
                    _ => tr(item.state(None)).to_string(),
                };
                if h >= 184.0 || (h >= 122.0 && w >= 600.0) {
                    page = page.child(StringView::new(source).small(true).dim(true).cut(true).height(m::LABEL_ROW));
                }
                if h >= 184.0 {
                    page = page.child(div().flex_1().min_h_0().w_full().child(pane.preview.element()));
                }
                if h >= 246.0 {
                    let state = width(tr("Conflict")).max(width(tr("Installed"))).max(width(tr("Status"))) + 20.0;
                    let readers = (w * 0.42).min(252.0);
                    let columns = vec![
                        Column::new("Folder", (w - state - readers - olo_kit::widgets::SCROLL_BAR - 4.0).max(60.0)).no_sort(),
                        Column::new("Programs", readers).no_sort(),
                        Column::new("Status", state).no_sort(),
                    ];
                    let copies = ColumnListView::new(cx, "skill-copies", &pane.copies, columns, s.copies.len(), |app: &Self, cell: &mut Cell, g| {
                        let Some(Entry::Skill(s)) = app.integrations.picked() else { return };
                        let Some(c) = s.copies.get(cell.row) else { return };
                        match cell.column {
                            0 => cell.text(g, c.folder.clone()),
                            1 => cell.text(g, c.harnesses.iter().map(|cli| cli.display_name()).collect::<Vec<_>>().join(", ")),
                            _ => cell.text(g, tr(if c.conflict { "Conflict" } else { "Installed" })),
                        }
                    })
                    .row_height(m::CONTROL_HEIGHT)
                    .empty_text("Missing");
                    page = page.child(div().w_full().h(px(82.0)).flex_shrink_0().child(copies));
                }
                footer = footer.child(action(cx, "Files…", Task::Inspect));
                if item.writable() {
                    footer = footer.child(action(cx, "Update…", Task::Update));
                }
                footer = footer.child(action(cx, "Reload…", Task::Reload));
            }
        }
        if item.writable() {
            footer = footer.child(action(cx, "Remove…", Task::Remove));
        }
        if w > 660.0 && !compact {
            footer = footer.child(Button::new("Refresh").on_click(cx.msg(Msg::Integrations(Action::Refresh))));
        }
        if !matches!(item, Entry::Skill(_)) || h < 184.0 {
            page = page.child(div().flex_1().min_h_0());
        }
        page.child(footer).into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_host::{WAIT, ask, comes_to_show, project, serve, status};
    use olo_armada_proto::integrations::Servers;

    #[test]
    fn a_host_test_cannot_reach_the_project_server_with_the_same_name() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("mcp");
        let sock = dir.join("d.sock");
        let asked = serve(&sock, |req| {
            let Request::Mcp { scope, .. } = req else { return Ok(ResponseData::Ok) };
            let id = if *scope == Scope::Project { "orchard" } else { "shared" };
            let s = Server {
                id: id.into(),
                name: "issues".into(),
                scope: *scope,
                revision: "1".into(),
                transport: Transport::Http { url: format!("https://{id}.example/mcp"), auth: Auth::None },
                harnesses: vec![CliKind::Codex],
                status: Status::Untested,
                tested_at: None,
            };
            Ok(ResponseData::McpServers(Servers { managed: vec![s], support: Default::default(), antigravity_read_only: vec![], affected_projects: vec![] }))
        });
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = open_window(WindowOptions::new("Olo Agent Armada", 1200.0, 720.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            app.connecting = false;
            app.conn = Some(conn);
            app.status = Some(status(true));
            app.trees = vec![project("t", "Orchard", 0)];
            app.active_tree = Some("t".into());
            app.message(Msg::SelectTab(MainTab::Integrations.index()), cx);
        });
        assert!(comes_to_show(&window, "https://orchard.example/mcp"));
        let editor = ask(&window, |app, cx| {
            app.message(Msg::Integrations(Action::Range(2)), cx);
            app.message(Msg::Integrations(Action::Open(Task::Test)), cx);
            app.message(Msg::Integrations(Action::Range(1)), cx);
            app.integrations.dialog.clone().unwrap()
        });
        assert!(comes_to_show(&editor, "https://shared.example/mcp"));
        editor.messenger().send(dialog::Event::Apply);
        let (tree_id, scope, name) = std::iter::from_fn(|| asked.recv_timeout(WAIT).ok())
            .find_map(|r| match r {
                Request::Mcp { tree_id, scope, change: Mcp::Test { name } } => Some((tree_id, scope, name)),
                _ => None,
            })
            .expect("the selected server was tested");
        assert_eq!((tree_id.as_str(), scope, name.as_str()), ("", Scope::Host, "issues"));
        editor.close();
        window.close();
    }
}
