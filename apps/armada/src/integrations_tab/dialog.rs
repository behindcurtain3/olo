//! Child windows keep the host, project and entry they opened on. Edits never use the
//! list's current position. The daemon checks each Vault field again when saving.
use super::*;
use olo_armada_proto::integrations::{Callback, Change, Selection, SignIn};
use olo_kit::widgets::{TextView, text_view};
use std::sync::atomic::{AtomicBool, Ordering};

struct Target {
    conn: Arc<ArmadaConn>,
    host: HostName,
    tree: String,
    project: String,
    projects: Vec<(String, String)>,
    scope: Scope,
    skills: bool,
    entry: Option<Entry>,
    items: Vec<VaultItemSummary>,
    on_done: Box<dyn Fn(bool) + Send>,
}

impl Pane {
    pub(crate) fn vault_changed(&self, vault: &VaultSnapshot) {
        if let Some(window) = self.dialog.as_ref().filter(|w| w.is_open()) {
            window.messenger().send(Event::Items(vault.tree_id.clone(), vault.items.clone()));
        }
    }
}

impl ArmadaApp {
    pub(super) fn open_integration(&mut self, task: Task, cx: &mut Cx<Self>) {
        let pane = &self.integrations;
        let Some(conn) = pane.from.upgrade() else { return };
        if pane.reading || pane.dialog.as_ref().is_some_and(|w| w.is_open()) {
            return;
        }
        let entry = if task == Task::Add {
            None
        } else {
            let Some(row) = pane.picked() else { return };
            if !row.writable() && !matches!(task, Task::Inspect | Task::Reload) {
                return;
            }
            Some(row.clone())
        };
        let tree = self.active_tree.clone().unwrap_or_default();
        let scope = entry.as_ref().map(Entry::scope).unwrap_or_else(|| if tree.is_empty() || pane.choice().is_some_and(|c| c.range == 2) { Scope::Host } else { Scope::Project });
        let ticket = pane.ticket;
        let main = cx.messenger();
        let target = Target {
            conn,
            host: self.connection_name(),
            project: self.shown_project().map(|p| p.name.clone()).unwrap_or_else(|| tree.clone()),
            projects: self.shown_projects().map(|t| (t.tree_id.clone(), t.name.clone())).collect(),
            scope,
            entry,
            skills: pane.skills(),
            items: if self.vault.tree_id == tree { self.vault.items.iter().filter(|i| !vault_tab::is_ssh_key(i)).cloned().collect() } else { vec![] },
            tree,
            on_done: Box::new(move |vault| {
                main.send(Msg::Integrations(if vault { Action::Vault(ticket) } else { Action::Changed(ticket) }));
            }),
        };
        let title = title(task, target.skills);
        let options = WindowOptions::new(title, 606.0, 1.0).dialog().child().fits_content();
        self.integrations.dialog = Some(open_window(options, move |cx| Editor::new(target, task, cx)));
    }
}

fn title(task: Task, skills: bool) -> &'static str {
    match task {
        Task::Add if skills => "Import Skill",
        Task::Add => "Add MCP Server",
        Task::Edit if skills => "Edit Skill",
        Task::Edit => "Edit MCP Server",
        Task::Login => "Sign In",
        Task::Test => "Test Connection",
        Task::Remove if skills => "Remove Skill",
        Task::Remove => "Remove Server",
        Task::Toggle(_) => "MCP Servers",
        Task::Inspect => "Installed Files",
        Task::Update => "Update Skill",
        Task::Reload => "Reload in Running Agents",
    }
}

// If a window disappears while Codex starts, the undelivered reply drops this guard too.
pub(super) struct Login {
    conn: Arc<ArmadaConn>,
    tree: String,
    server: Server,
    link: SignIn,
    submitted: AtomicBool,
}

impl Drop for Login {
    fn drop(&mut self) {
        if self.submitted.load(Ordering::Relaxed) || chrono::Utc::now().timestamp_millis() >= self.link.expires_at {
            return;
        }
        let (conn, tree, s) = (self.conn.clone(), self.tree.clone(), self.server.clone());
        olo_kit::app_kit::pool::run(move || {
            if current(&conn, &tree, &s).is_ok() {
                let _ = conn.call(scoped(&s, request(&tree, s.scope, Mcp::Cancel { name: s.name.clone() })));
            }
        })
        .detach();
    }
}

fn current(conn: &ArmadaConn, tree: &str, s: &Server) -> Result<(), String> {
    match conn.call(request(tree, s.scope, Mcp::Show { name: s.name.clone() }))? {
        ResponseData::McpServers(data) if data.managed.iter().any(|m| m.id == s.id && m.revision == s.revision && m.scope == s.scope) => Ok(()),
        _ => Err(tr("The server changed. Read it again.").into()),
    }
}

#[derive(Clone)]
pub(super) enum Event {
    Scope(usize),
    SelectProject(String, bool),
    VaultProject(usize),
    Transport(usize),
    Auth(usize),
    Client(usize, bool),
    Variable(usize),
    AddVariable,
    RemoveVariable,
    Item(usize),
    Field(usize),
    Vault,
    Items(String, Vec<VaultItemSummary>),
    Browse,
    Folder(String),
    Preview,
    Loaded(Result<Arc<Skills>, String>),
    Login(Result<Arc<Login>, String>),
    Browser,
    Expired,
    Apply,
    Done(Result<Arc<ResponseData>, String>),
    Back,
    Close,
}

pub(super) struct Editor {
    target: Target,
    task: Task,
    name: Child<TextField>,
    command: Child<TextField>,
    args: Child<TextField>,
    url: Child<TextField>,
    header: Child<TextField>,
    callback: Child<TextField>,
    http: bool,
    auth: usize,
    clients: [bool; 4],
    selected: Vec<String>,
    vault_tree: String,
    project_scroll: olo_kit::ScrollHandle,
    variables: Vec<(Child<TextField>, Binding)>,
    variable: usize,
    binding: Binding,
    preview: Option<Arc<Skills>>,
    report: Child<TextView>,
    login: Option<Arc<Login>>,
    busy: bool,
    error: Option<String>,
    result: Option<String>,
}

fn no_field() -> Binding {
    Binding { item_id: String::new(), field: String::new(), by_project: Default::default() }
}

fn edit(cx: &mut Cx<Editor>, label: &'static str, text: &str) -> Child<TextField> {
    cx.new_view(|_| TextField::new().name(label).with_text(text.to_owned()))
}

fn programs(clients: [bool; 4], skills: bool) -> Vec<CliKind> {
    CLIENTS.iter().copied().zip(clients).take(if skills { 4 } else { 2 }).filter_map(|(cli, on)| on.then_some(cli)).collect()
}

fn scoped(server: &Server, req: Request) -> Request {
    if server.projects.len() > 1 { Selection::Projects(server.projects.clone()).request(req) } else { req }
}

impl Editor {
    fn new(target: Target, task: Task, cx: &mut Cx<Self>) -> Self {
        let name = edit(cx, "Name", target.entry.as_ref().map_or("", Entry::name));
        let mut selected = target.entry.as_ref().map(|e| e.projects().to_vec()).unwrap_or_default();
        if selected.is_empty() && !target.tree.is_empty() {
            selected.push(target.tree.clone());
        }
        let mut this = Self {
            selected,
            vault_tree: target.tree.clone(),
            project_scroll: Default::default(),
            name,
            task,
            target,
            command: edit(cx, "Command", ""),
            args: edit(cx, "Arguments", "[]"),
            url: edit(cx, "URL", ""),
            header: edit(cx, "Header", "Authorization"),
            callback: cx.new_view(|_| TextField::new().name("Callback URL").password(true)),
            http: true,
            auth: 0,
            clients: [true; 4],
            variables: vec![],
            variable: 0,
            binding: no_field(),
            preview: None,
            report: text_view(cx, |v| v.wrap(true).links(false)),
            login: None,
            busy: false,
            error: None,
            result: None,
        };
        if let Some(Entry::Managed(s)) = &this.target.entry {
            this.clients = CLIENTS.map(|c| s.harnesses.contains(&c));
            match &s.transport {
                Transport::Http { url, auth } => {
                    this.url = edit(cx, "URL", url);
                    match auth {
                        Auth::OAuth => this.auth = 1,
                        Auth::None => {}
                        Auth::VaultHeader { header, binding } => {
                            this.auth = 2;
                            this.header = edit(cx, "Header", header);
                            this.binding = binding.clone();
                        }
                    }
                }
                Transport::Stdio { command, args, env_bindings } => {
                    this.http = false;
                    this.command = edit(cx, "Command", command);
                    this.args = edit(cx, "Arguments", &serde_json::to_string(args).unwrap_or_default());
                    this.variables = env_bindings.iter().map(|(key, b)| (edit(cx, "Variable", key), b.clone())).collect();
                }
            }
        }
        if let Some(Entry::Skill(row)) = &this.target.entry {
            this.clients = CLIENTS.map(|c| row.copies.iter().any(|r| r.harnesses.contains(&c)));
        }
        if task == Task::Edit && !this.target.skills {
            for id in this.selected.clone() {
                this.load_items(id, cx);
            }
        }
        match task {
            Task::Inspect | Task::Reload | Task::Update => this.preview(cx),
            Task::Login => this.sign_in(cx),
            _ => {}
        }
        this
    }

    fn sign_in(&mut self, cx: &mut Cx<Self>) {
        let Some(Entry::Managed(s)) = self.target.entry.clone() else { return };
        let (conn, tree) = (self.target.conn.clone(), self.target.tree.clone());
        self.busy = true;
        cx.work(
            move || {
                current(&conn, &tree, &s)?;
                match conn.call(scoped(&s, request(&tree, s.scope, Mcp::SignIn { name: s.name.clone(), harness: CliKind::Codex })))? {
                    ResponseData::McpSignIn(link) => Ok(Arc::new(Login { conn, tree, server: s, link, submitted: AtomicBool::new(false) })),
                    _ => Err(tr("the daemon answered something else").into()),
                }
            },
            Event::Login,
        );
    }

    fn skill(&self, preview: bool, cx: &Cx<Self>) -> Skill {
        let name = self.name.read(cx).text().trim().to_owned();
        match self.task {
            Task::Add => Skill::Import { name, source: self.command.read(cx).text().trim().to_owned(), harnesses: programs(self.clients, true), preview },
            Task::Edit => Skill::Assign { name, harnesses: programs(self.clients, true) },
            Task::Update => Skill::Update { name, preview },
            Task::Remove => Skill::Remove { name },
            Task::Reload => Skill::Reload { name },
            _ => Skill::Show { name },
        }
    }

    fn load_items(&self, tree: String, cx: &mut Cx<Self>) {
        if tree == self.target.tree {
            return;
        }
        let conn = self.target.conn.clone();
        let id = tree.clone();
        cx.work(
            move || match conn.call(Request::VaultList { tree_id: id, agent_handle: None, from_shell: false }) {
                Ok(ResponseData::VaultSnapshot(s)) => s.items,
                _ => vec![],
            },
            move |items| Event::Items(tree.clone(), items),
        );
    }

    fn destination(&self, req: Request) -> Request {
        let scope = self.target.scope;
        let old = self.target.entry.as_ref().map_or(scope, Entry::scope);
        let shared = self.target.entry.as_ref().is_some_and(|e| e.projects().len() > 1);
        if scope == old && !shared && (scope == Scope::Host || self.selected.as_slice() == [self.target.tree.as_str()]) && !self.target.skills {
            return req;
        }
        let selection = if scope == Scope::Host { Selection::Global } else { Selection::Projects(self.selected.clone()) };
        selection.request(req)
    }

    fn preview(&mut self, cx: &mut Cx<Self>) {
        let req = skill_request(&self.target.tree, self.target.scope, self.skill(true, cx));
        let req = if matches!(self.task, Task::Add | Task::Update) { self.destination(req) } else { req };
        let conn = self.target.conn.clone();
        self.busy = true;
        cx.work(move || conn.call(req).and_then(skill_data).map(Arc::new), Event::Loaded);
    }

    fn show_preview(&mut self, data: Arc<Skills>, cx: &mut Cx<Self>) {
        let Some(s) = data.skills.first() else {
            self.error = Some(tr("Missing").into());
            return;
        };
        let mut lines = vec![];
        if self.task == Task::Reload {
            for AgentSkill { tree_id, handle, harness, revision, applies } in &data.agents {
                let state = match applies {
                    Reload::NextStart => "Next start",
                    Reload::Missing => "Missing",
                    Reload::Conflict => "Conflict",
                };
                lines.push(format!("{tree_id}/{handle} · {} · {} · {}", harness.display_name(), revision.chars().take(9).collect::<String>(), tr(state)));
            }
            if lines.is_empty() {
                lines.push(tr("No agents").into());
            }
        } else {
            for s in &data.skills {
                lines.push(format!("{} · {}", s.name, revision(s)));
                for copy in &s.copies {
                    let readers = copy.harnesses.iter().map(|c| c.display_name()).collect::<Vec<_>>().join(", ");
                    let flag = if copy.conflict { format!(" · {}", tr("Conflict")) } else { String::new() };
                    lines.push(format!("{readers}{flag}"));
                }
                lines.extend(s.files.iter().cloned());
            }
            if let Some(md) = &data.preview {
                lines.push(String::new());
                lines.push(md.clone());
            }
        }
        self.report.update(cx, |view, cx| view.set_text(lines.join("\n"), None, cx));
        if s.copies.is_empty() {
            self.error = Some(tr("Missing").into());
        } else if s.copies.iter().any(|c| c.conflict) && matches!(self.task, Task::Add | Task::Update) {
            self.error = Some(tr("Armada won’t overwrite local changes. Check the marked folder.").into());
        }
        self.preview = Some(data);
    }

    fn for_project(&self, b: &Binding, tree: &str) -> Binding {
        if let Some((item, field)) = b.by_project.get(tree) {
            return Binding { item_id: item.clone(), field: field.clone(), by_project: Default::default() };
        }
        if tree == self.target.tree { b.clone() } else { no_field() }
    }

    fn available(&self, b: &Binding) -> bool {
        !self.selected.is_empty() && self.selected.iter().all(|t| field_available(&self.target.items, t, &self.for_project(b, t)).is_some())
    }

    fn transport(&self, cx: &Cx<Self>) -> Result<Transport, &'static str> {
        let check = |binding: &Binding| {
            if self.target.scope != Scope::Project || !self.available(binding) {
                return Err(tr("Choose a shared Vault field."));
            }
            if self.selected.len() == 1 {
                return Ok(self.for_project(binding, &self.selected[0]));
            }
            let mut result = no_field();
            for tree in &self.selected {
                let b = self.for_project(binding, tree);
                result.by_project.insert(tree.clone(), (b.item_id, b.field));
            }
            Ok(result)
        };
        if self.http {
            let auth = match self.auth {
                1 => Auth::OAuth,
                2 => Auth::VaultHeader { header: self.header.read(cx).text().trim().into(), binding: check(&self.binding)? },
                _ => Auth::None,
            };
            Ok(Transport::Http { url: self.url.read(cx).text().trim().into(), auth })
        } else {
            let mut env_bindings = BTreeMap::new();
            for (field, binding) in &self.variables {
                let key = field.read(cx).text().trim().to_owned();
                if key.is_empty() || env_bindings.insert(key, check(binding)?).is_some() {
                    return Err(tr("Give each variable a different name."));
                }
            }
            let text = self.args.read(cx).text().trim();
            let args = if text.is_empty() { vec![] } else { serde_json::from_str(text).map_err(|_| tr("Enter arguments as a JSON array of strings."))? };
            Ok(Transport::Stdio { command: self.command.read(cx).text().trim().into(), args, env_bindings })
        }
    }

    fn server_change(&self, cx: &Cx<Self>) -> Result<Mcp, &'static str> {
        let name = self.name.read(cx).text().trim().to_owned();
        let harnesses = programs(self.clients, false);
        Ok(match self.task {
            Task::Remove => Mcp::Remove { name },
            Task::Toggle(cli) => {
                let enable = !harnesses.contains(&cli);
                if enable { Mcp::Enable { name, harnesses: vec![cli] } } else { Mcp::Disable { name, harnesses: vec![cli] } }
            }
            Task::Test => Mcp::Test { name },
            Task::Edit => Mcp::Edit { name, transport: self.transport(cx)?, harnesses },
            Task::Add => Mcp::Add { name, transport: self.transport(cx)?, harnesses },
            Task::Login => {
                let callback = self.callback.read(cx).text().trim();
                if self.login.is_none() || callback.is_empty() || callback.len() > 8192 || callback.contains(['\r', '\n']) {
                    return Err(tr("Callback URL"));
                }
                Mcp::Finish { name, callback: Callback(callback.to_owned()) }
            }
            _ => return Err(tr("Unsupported")),
        })
    }

    fn apply(&mut self, cx: &mut Cx<Self>) {
        let target = &self.target;
        let lookup = target.entry.as_ref().map_or(target.scope, Entry::scope);
        let request = if target.skills {
            if !matches!(self.task, Task::Edit | Task::Remove) && self.preview.is_none() {
                return;
            }
            skill_request(&target.tree, lookup, self.skill(false, cx))
        } else {
            match self.server_change(cx) {
                Ok(change) => request(&target.tree, lookup, change),
                Err(why) => {
                    self.error = Some(why.into());
                    return;
                }
            }
        };
        let request = self.destination(request);
        let (conn, tree, prior) = (target.conn.clone(), target.tree.clone(), target.entry.clone());
        let checked = self.preview.clone();
        let login = self.login.take();
        self.callback.update(cx, |field, cx| field.clear_secret(cx));
        self.busy = true;
        cx.work(
            move || {
                if let Some(Entry::Managed(server)) = &prior {
                    current(&conn, &tree, server)?;
                }
                if let Some(Entry::Skill(s)) = &prior {
                    let info = conn.call(skill_request(&tree, s.scope, Skill::Show { name: s.name.clone() })).and_then(skill_data)?;
                    if !info.skills.iter().any(|row| {
                        row.id == s.id
                            && row.revision == s.revision
                            && row.projects == s.projects
                            && row.copies.iter().map(|c| &c.harnesses).eq(s.copies.iter().map(|c| &c.harnesses))
                            && matches!(row.origin, Origin::Imported { .. })
                    }) {
                        return Err(tr("Conflict").into());
                    }
                }
                if let Some(preview) = checked {
                    // The source may have changed while the person was reading it.
                    let mut reread = request.clone();
                    if let Request::Manage { change: Change::Skill(Skill::Import { preview, .. } | Skill::Update { preview, .. }), .. } = &mut reread {
                        *preview = true;
                    }
                    let mut now = conn.call(reread).and_then(skill_data)?;
                    // Each import preview generates a provisional id. Only the source,
                    // contents and destinations must match what the person reviewed.
                    if matches!(request, Request::Manage { change: Change::Skill(Skill::Import { .. }), .. })
                        && let ([new], [old]) = (now.skills.as_mut_slice(), preview.skills.as_slice())
                    {
                        new.id.clone_from(&old.id);
                    }
                    if now.skills.is_empty() || serde_json::to_value(&now.skills).ok() != serde_json::to_value(&preview.skills).ok() {
                        return Err(tr("Conflict").into());
                    }
                }
                if let Some(pending) = login {
                    pending.submitted.store(true, Ordering::Relaxed);
                }
                conn.call(request).map(Arc::new)
            },
            Event::Done,
        );
    }

    fn binding(&self) -> Option<&Binding> {
        if self.http { Some(&self.binding) } else { self.variables.get(self.variable).map(|v| &v.1) }
    }

    fn set_binding(&mut self, item: String, field: String) {
        let mut value = self.binding().cloned().unwrap_or_else(no_field);
        value.by_project.insert(self.vault_tree.clone(), (item, field));
        if self.http {
            self.binding = value;
        } else if let Some(v) = self.variables.get_mut(self.variable) {
            v.1 = value;
        }
    }
}

impl View for Editor {
    type Message = Event;

    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.callback.update(cx, |field, cx| field.clear_secret(cx));
        self.login.take();
    }

    fn message(&mut self, msg: Event, cx: &mut Cx<Self>) {
        match msg {
            Event::Loaded(result) => {
                self.busy = false;
                match result {
                    Ok(data) => self.show_preview(data, cx),
                    Err(e) => self.error = Some(e),
                }
            }
            Event::Login(result) => {
                self.busy = false;
                match result {
                    Ok(login) => {
                        let left = (login.link.expires_at - chrono::Utc::now().timestamp_millis()).max(0);
                        self.login = Some(login);
                        cx.after(std::time::Duration::from_millis(left as u64), Event::Expired);
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Event::Done(result) => {
                self.busy = false;
                match result {
                    Ok(reply) => {
                        (self.target.on_done)(false);
                        if self.task == Task::Test
                            && let ResponseData::McpServers(data) = reply.as_ref()
                            && let Some(s) = data.managed.first()
                        {
                            self.result = Some(format!("{} · {}", tr(status_label(&s.status)), test_result(s)));
                        } else {
                            cx.close_window();
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Event::Items(tree, items) => {
                self.target.items.retain(|v| v.tree_id != tree);
                self.target.items.extend(items.into_iter().filter(|i| i.tree_id == tree && !vault_tab::is_ssh_key(i)));
            }
            Event::Close => cx.close_window(),
            Event::Expired if self.login.is_some() => {
                self.login.take();
                self.callback.update(cx, |field, cx| field.clear_secret(cx));
                self.error = Some(tr("Sign-in expired.").into());
            }
            _ if self.busy => return,
            Event::SelectProject(id, on) => {
                self.selected.retain(|t| t != &id);
                if on {
                    self.selected.push(id.clone());
                    if !self.target.skills {
                        self.load_items(id, cx);
                    }
                }
                if !self.selected.contains(&self.vault_tree) {
                    self.vault_tree = self.selected.first().cloned().unwrap_or_default();
                }
            }
            Event::VaultProject(i) => {
                if let Some(t) = self.selected.get(i) {
                    self.vault_tree = t.clone();
                }
            }
            Event::Scope(i) if matches!(self.task, Task::Add | Task::Edit) => {
                self.target.scope = if i == 0 { Scope::Project } else { Scope::Host };
                if self.target.scope == Scope::Host {
                    if self.auth == 2 {
                        self.auth = 0;
                    }
                    self.binding = no_field();
                    self.variables.clear();
                    self.variable = 0;
                }
            }
            Event::Transport(i) => self.http = i == 1,
            Event::Auth(i) => self.auth = i,
            Event::Client(i, on) => self.clients[i] = on,
            Event::Variable(i) => self.variable = i,
            Event::AddVariable => {
                self.variables.push((edit(cx, "Variable", ""), no_field()));
                self.variable = self.variables.len() - 1;
            }
            Event::RemoveVariable if self.variable < self.variables.len() => {
                self.variables.remove(self.variable);
                self.variable = self.variable.saturating_sub(1);
            }
            Event::Item(i) => {
                let Some(item) = self.target.items.iter().filter(|v| v.tree_id == self.vault_tree).nth(i) else { return };
                self.set_binding(item.item_id.clone(), item.field_keys.first().cloned().unwrap_or_default());
            }
            Event::Field(i) => {
                let Some(b) = self.binding() else { return };
                let item = self.for_project(b, &self.vault_tree).item_id;
                let Some(field) = self.target.items.iter().find(|v| v.tree_id == self.vault_tree && v.item_id == item).and_then(|v| v.field_keys.get(i)) else { return };
                self.set_binding(item, field.clone());
            }
            Event::Vault => {
                (self.target.on_done)(true);
                cx.close_window();
            }
            Event::Browse => {
                let messenger = cx.messenger();
                RemoteFolderDialog::open(
                    self.target.conn.clone(),
                    self.target.host.clone(),
                    self.command.read(cx).text().into(),
                    Arc::new(move |path| {
                        messenger.send(Event::Folder(path));
                    }),
                );
            }
            Event::Folder(path) if self.preview.is_none() => {
                if self.name.read(cx).text().is_empty() {
                    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
                    self.name.update(cx, |field, cx| field.set_text(last, cx));
                }
                self.command.update(cx, |field, cx| field.set_text(path, cx));
            }
            Event::Preview => {
                self.error = None;
                self.preview(cx);
            }
            Event::Browser => {
                if let Some(login) = &self.login {
                    provider_login_dialog::open_url_in_browser(login.link.url.clone());
                }
            }
            Event::Apply => {
                self.error = None;
                self.apply(cx);
            }
            Event::Back => {
                self.error = None;
                self.preview = None;
            }
            _ => return,
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let target = &self.target;
        let scope = scope_name(target.scope, &target.project);
        let mut page = div().flex().flex_col().w_full().gap(px(m::SPACING)).p(px(m::WINDOW_INSET));
        let divider = divider_for(&["Name", "Scope", "Command", "URL", "Sign in with", "Header", "Variable", "Arguments", "Vault item", "Field", "Folder"]);
        if matches!(self.task, Task::Add | Task::Edit) && self.preview.is_none() && !self.busy {
            if self.task == Task::Add {
                page = page.child(TextControl::new(cx, &self.name).label("Name").divider(divider));
            } else {
                page = page.child(StringView::new(self.name.read(cx).text().to_string()).bold(true));
            }
            page = page.child(
                MenuField::new("destination", vec!["Projects".into(), "Global".into()], usize::from(target.scope == Scope::Host))
                    .label("Scope")
                    .divider(divider)
                    .width(564.0)
                    .enabled(!target.projects.is_empty())
                    .on_change(cx.msg_with(|i: &usize| Event::Scope(*i))),
            );
            if target.scope == Scope::Project && !target.projects.is_empty() {
                let mut checks = div().w_full().flex().flex_col().p(px(m::TIGHT));
                for (id, name) in &target.projects {
                    let label = if target.projects.iter().any(|(other, n)| other != id && n == name) { format!("{name} · {id}") } else { name.clone() };
                    let id = id.clone();
                    checks = checks.child(CheckBox::new(label, self.selected.contains(&id)).height(m::CONTROL_HEIGHT).on_toggle(cx.msg_with(move |on: &bool| Event::SelectProject(id.clone(), *on))));
                }
                page = page.child(
                    div()
                        .w_full()
                        .pl(px(divider))
                        .h(px(m::CONTROL_HEIGHT * target.projects.len().min(3) as f32 + 2. * m::TIGHT + 4.))
                        .child(olo_kit::widgets::ScrollView::new(&self.project_scroll).auto_hide(true).child(checks)),
                );
            }
        } else {
            let scope = if target.scope == Scope::Project {
                self.selected.iter().map(|id| target.projects.iter().find(|(t, _)| t == id).map_or(id, |(_, n)| n).as_str()).collect::<Vec<_>>().join(", ")
            } else {
                scope
            };
            page = page.child(StringView::new(format!("{} · {scope}", self.name.read(cx).text())).bold(true).wrap(true));
        }
        if target.scope == Scope::Host && matches!(self.task, Task::Edit | Task::Add | Task::Remove | Task::Update | Task::Toggle(_)) {
            page = page.child(StringView::new("All projects").small(true));
        }
        let mut buttons = button_row();
        let close = |label: &'static str| Button::new(label).on_click(cx.msg(Event::Close));
        if self.busy {
            page = page.child(bar().child(olo_kit::widgets::turning_of(READING_RING)).child(StringView::new("Waiting for the host…")));
            buttons = buttons.child(close("Close"));
        } else if let Some(result) = &self.result {
            page = page.child(StringView::new(result.clone()).wrap(true));
            buttons = buttons.child(close("Done"));
        } else if matches!(self.task, Task::Inspect | Task::Reload) || self.preview.is_some() || self.task == Task::Update {
            if let Some(data) = &self.preview {
                if self.task == Task::Update
                    && let Some(Entry::Skill(old)) = &target.entry
                {
                    page = page.child(StringView::new(format!("{} → {}", revision(old), revision(&data.skills[0]))));
                }
                page = page.child(div().w_full().h(px(298.0)).child(self.report.element()));
            }
            if self.task == Task::Reload {
                page = page.child(StringView::new("Running agents keep their current skills until they restart.").wrap(true));
            }
            if self.task == Task::Add {
                buttons = buttons.child(Button::new("Back").on_click(cx.msg(Event::Back)));
            }
            if matches!(self.task, Task::Add | Task::Update) && self.preview.is_some() {
                let apply = if self.task == Task::Add { "Import Skill" } else { "Update Skill" };
                buttons = buttons.child(close("Cancel")).child(Button::new(apply).default(true).enabled(self.error.is_none()).on_click(cx.msg(Event::Apply)));
            } else {
                buttons = buttons.child(close("Close"));
            }
        } else if self.task == Task::Login {
            if let Some(login) = &self.login {
                let site = url::Url::parse(&login.link.url).ok().map(|u| u.origin().ascii_serialization()).unwrap_or_default();
                page = page
                    .child(StringView::new(format!("Codex · {site}")).cut(true))
                    .child(StringView::new("Sign in to the server for Codex in your browser, then paste the return URL here.").wrap(true))
                    .child(Button::new("Open in Browser").on_click(cx.msg(Event::Browser)))
                    .child(TextControl::new(cx, &self.callback).label("Callback URL"));
                buttons = buttons.child(close("Cancel")).child(Button::new("Finish").default(true).on_click(cx.msg(Event::Apply)));
            } else {
                buttons = buttons.child(close("Close"));
            }
        } else if matches!(self.task, Task::Add | Task::Edit) {
            let skills = target.skills;
            if skills && self.task == Task::Add {
                page = page
                    .child(
                        bar().child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.command).label("Folder").divider(divider))).child(Button::new("Choose…").on_click(cx.msg(Event::Browse))),
                    )
                    .child(StringView::new("Choose the folder on the host that contains SKILL.md.").small(true).dim(true).wrap(true));
            } else if !skills {
                page = page.child(self.server_fields(cx, divider));
            }
            let mut checks = bar().flex_wrap();
            for (i, label) in CLIENTS.iter().take(if skills { 4 } else { 2 }).map(|cli| cli.display_name()).enumerate() {
                checks = checks.child(CheckBox::new(label.to_string(), self.clients[i]).on_toggle(cx.msg_with(move |on: &bool| Event::Client(i, *on))));
            }
            page = page.child(checks);
            if !skills {
                page = page.child(
                    StringView::new(if self.http && self.auth == 1 { "Claude Code can’t sign in here. Test OAuth in the signed-in program." } else { "Changes apply when agents next start." })
                        .dim(true)
                        .small(true)
                        .wrap(true),
                );
            }
            let label = if skills && self.task == Task::Add {
                "Preview"
            } else if self.task == Task::Add {
                "Add Server"
            } else {
                "Save"
            };
            let valid = if skills {
                self.clients.contains(&true)
            } else {
                let available = |b: &Binding| self.available(b);
                if self.http { self.auth != 2 || available(&self.binding) } else { self.variables.iter().all(|(_, b)| available(b)) }
            };
            buttons = buttons.child(close("Cancel")).child(
                Button::new(label)
                    .enabled(valid && (target.scope == Scope::Host || !self.selected.is_empty()) && (self.task == Task::Edit || self.clients[..2].contains(&true) || skills))
                    .default(true)
                    .on_click(cx.msg(if skills && self.task == Task::Add { Event::Preview } else { Event::Apply })),
            );
        } else {
            if let Some(Entry::Managed(s)) = &target.entry {
                page = page.child(StringView::new(summary(s)).wrap(true));
            }
            let (label, text) = match self.task {
                Task::Test => ("Test Connection", tr("Armada will ask for the tool list without running any tools.").to_owned()),
                Task::Toggle(cli) => {
                    let enabled = programs(self.clients, false).contains(&cli);
                    (if enabled { "Disable" } else { "Enable" }, format!("{} · {}", cli.display_name(), tr("Next start")))
                }
                _ if target.skills => ("Remove Skill", tr("Remove this skill from Armada and keep its source folder?").into()),
                _ => ("Remove Server", tr("Remove this server and keep its Vault item?").into()),
            };
            page = page.child(StringView::new(text).wrap(true));
            buttons = buttons.child(Button::new(label).on_click(cx.msg(Event::Apply))).child(close("Cancel").default(true));
        }
        if let Some(error) = &self.error {
            page = page.child(inline_error(error.clone()));
        }
        crate::dialog_csd_wrap(tr(title(self.task, target.skills)), "integration-border", page.child(buttons).into_element(), cx)
    }
}

impl Editor {
    fn server_fields(&self, cx: &Cx<Self>, divider: f32) -> Element {
        let project = self.target.scope == Scope::Project;
        let mut form = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .child(SegmentedControl::new("mcp-transport", ["stdio", "HTTP"], self.http as usize).on_choose(cx.msg_with(|i: &usize| Event::Transport(*i))));
        if self.http {
            let mut choices = vec![SharedString::from("None"), SharedString::from("OAuth")];
            if project {
                choices.push("Vault field".into());
            }
            form = form
                .child(TextControl::new(cx, &self.url).label("URL").divider(divider))
                .child(MenuField::new("auth-method", choices, self.auth).label("Sign in with").divider(divider).width(564.0).on_change(cx.msg_with(|i: &usize| Event::Auth(*i))));
            if self.auth != 2 {
                return form.into_element();
            }
            form = form.child(TextControl::new(cx, &self.header).label("Header").divider(divider));
        } else {
            form = form
                .child(TextControl::new(cx, &self.command).label("Command").divider(divider))
                .child(TextControl::new(cx, &self.args).label("Arguments").divider(divider))
                .child(StringView::new("Enter arguments as a JSON array of strings.").small(true).dim(true).wrap(true));
            if !project {
                return form.into_element();
            }
            let mut tools = bar();
            if !self.variables.is_empty() {
                let keys = self.variables.iter().enumerate().map(|(i, (key, _))| format!("{} · {}", i + 1, key.read(cx).text()).into()).collect();
                tools = tools
                    .child(MenuField::new("env-keys", keys, self.variable).name("Variable").width(170.0).on_change(cx.msg_with(|i: &usize| Event::Variable(*i))))
                    .child(Button::new("Remove").on_click(cx.msg(Event::RemoveVariable)));
            }
            tools = tools.child(Button::new("Add Variable").enabled(self.variables.len() < 32).on_click(cx.msg(Event::AddVariable)));
            form = form.child(tools);
            let Some((key, _)) = self.variables.get(self.variable) else { return form.into_element() };
            form = form.child(TextControl::new(cx, key).label("Variable").divider(divider));
        }
        if self.selected.len() > 1 {
            let labels = self.selected.iter().map(|id| self.target.projects.iter().find(|(t, _)| t == id).map_or(id, |(_, n)| n).clone().into()).collect();
            let pos = self.selected.iter().position(|t| t == &self.vault_tree).unwrap_or_default();
            form = form.child(MenuField::new("vault-project", labels, pos).label("Project").divider(divider).width(564.0).on_change(cx.msg_with(|i: &usize| Event::VaultProject(*i))));
        }
        let items = self.target.items.iter().filter(|i| i.tree_id == self.vault_tree).collect::<Vec<_>>();
        let binding = self.for_project(self.binding().unwrap(), &self.vault_tree);
        let selected = items.iter().position(|i| i.item_id == binding.item_id);
        let names = items
            .iter()
            .map(|i| {
                let title = if items.iter().any(|other| other.title == i.title && other.item_id != i.item_id) { format!("{} · {}", i.title, i.item_id) } else { i.title.clone() };
                if i.share.allows(chrono::Utc::now().timestamp_millis()) { title.into() } else { format!("{title} · {}", tr("Off")).into() }
            })
            .collect();
        let keys = selected.map(|i| items[i].field_keys.as_slice()).unwrap_or_default();
        let key = keys.iter().position(|key| key == &binding.field);
        let missing = field_available(&self.target.items, &self.vault_tree, &binding).is_none();
        form = form
            .child(
                MenuField::new("vault-item", names, selected.unwrap_or(usize::MAX))
                    .empty("Choose…")
                    .label("Vault item")
                    .divider(divider)
                    .width(564.0)
                    .on_change(cx.msg_with(|i: &usize| Event::Item(*i))),
            )
            .child(
                MenuField::new("vault-field", keys.iter().cloned().map(Into::into).collect(), key.unwrap_or(usize::MAX))
                    .label("Field")
                    .empty("Choose…")
                    .divider(divider)
                    .width(564.0)
                    .enabled(!keys.is_empty())
                    .on_change(cx.msg_with(|i: &usize| Event::Field(*i))),
            );
        if missing {
            form = form.child(
                bar()
                    .child(StringView::new("Choose a shared Vault field.").small(true).beside(style::PLAIN_SIZE).height(m::LABEL_ROW))
                    .child(Button::new("Go to Vault").on_click(cx.msg(Event::Vault))),
            );
        }
        form.into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_host::{WAIT, ask, comes_to_show, serve};
    use olo_armada_proto::integrations::CopyAt;
    use std::sync::atomic::AtomicUsize;

    fn target(sock: std::path::PathBuf, skills: bool) -> Target {
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        Target { conn, host: HostName::Here, tree: "t".into(), project: "Orchard".into(), projects: vec![], scope: Scope::Project, skills, entry: None, items: vec![], on_done: Box::new(|_| {}) }
    }

    #[test]
    fn closing_sign_in_cancels_only_that_project_login() {
        use olo_armada_proto::integrations::Servers;

        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("login");
        let sock = dir.join("d.sock");
        let server = Server {
            name: "issues".into(),
            id: "project-server".into(),
            scope: Scope::Project,
            projects: vec![],
            revision: "1".into(),
            transport: Transport::Http { url: "https://issues.example/mcp".into(), auth: Auth::OAuth },
            harnesses: vec![CliKind::Codex],
            status: Status::NeedsSignIn,
            tested_at: None,
            tested_project: None,
        };
        let mut target = target(sock.clone(), false);
        target.entry = Some(Entry::Managed(server.clone()));
        let asked = serve(&sock, move |request| {
            Ok(match request {
                Request::Mcp { change: Mcp::SignIn { .. }, .. } => ResponseData::McpSignIn(SignIn { url: "https://login.example/consent".into(), expires_at: 4102444800000 }),
                Request::Mcp { change: Mcp::Show { .. }, .. } => {
                    ResponseData::McpServers(Servers { managed: vec![server.clone()], support: Default::default(), antigravity_read_only: vec![], affected_projects: vec![] })
                }
                _ => ResponseData::Ok,
            })
        });
        let window = open_window(WindowOptions::new("Sign In", 606.0, 1.0).dialog().fits_content(), move |cx| Editor::new(target, Task::Login, cx));
        assert!(comes_to_show(&window, tr("Open in Browser")));
        window.messenger().send(Event::Close);
        let mut began = false;
        loop {
            let Request::Mcp { tree_id, scope: Scope::Project, change } = asked.recv_timeout(WAIT).unwrap() else { panic!("expected only the project server") };
            assert_eq!(tree_id, "t");
            match change {
                Mcp::Show { .. } => {}
                Mcp::SignIn { name, harness: CliKind::Codex } if !began && name == "issues" => began = true,
                Mcp::Cancel { name } if began && name == "issues" => break,
                _ => panic!("unexpected sign-in request"),
            }
        }
    }

    #[test]
    fn unsharing_a_field_while_editing_keeps_the_reference_out_of_the_request() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("binding");
        let sock = dir.join("d.sock");
        let asked = serve(&sock, |_| Ok(ResponseData::Ok));
        let mut target = target(sock, false);
        let mut item: VaultItemSummary = serde_json::from_value(serde_json::json!({
            "tree_id":"t", "item_id":"issue-id", "title":"Issues", "category":"login", "field_keys":["key"],
            "created_by":"dana","created_at":1,"updated_at":1
        }))
        .unwrap();
        target.items.push(item.clone());
        let window = open_window(WindowOptions::new("Add MCP Server", 606.0, 1.0).dialog().fits_content(), move |cx| Editor::new(target, Task::Add, cx));
        let shared = item.clone();
        ask(&window, move |editor, cx| {
            editor.name.update(cx, |f, cx| f.set_text("issues", cx));
            editor.url.update(cx, |f, cx| f.set_text("https://issues.example/mcp", cx));
            editor.message(Event::Auth(2), cx);
            editor.message(Event::Item(0), cx);
            item.share = VaultShare::Off;
            editor.message(Event::Items("t".into(), vec![item]), cx);
            editor.message(Event::Apply, cx);
        });
        assert!(comes_to_show(&window, tr("Go to Vault")));
        assert!(asked.try_recv().is_err());
        window.update(move |editor, cx| {
            editor.message(Event::Items("t".into(), vec![shared]), cx);
            editor.message(Event::Apply, cx);
        });
        let Request::Mcp { tree_id, scope: Scope::Project, change: Mcp::Add { transport: Transport::Http { auth: Auth::VaultHeader { binding, .. }, .. }, .. } } = asked.recv_timeout(WAIT).unwrap()
        else {
            panic!("expected a project Vault binding")
        };
        assert_eq!((tree_id.as_str(), binding.item_id.as_str(), binding.field.as_str()), ("t", "issue-id", "key"));
        window.close();
    }

    #[test]
    fn importing_checks_the_files_and_destination_but_ignores_a_provisional_id() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("skill");
        let sock = dir.join("d.sock");
        let reads = AtomicUsize::new(0);
        let asked = serve(&sock, move |req| {
            let Request::Manage { change: Change::Skill(Skill::Import { name, source, harnesses, preview: true }), .. } = req else { return Ok(ResponseData::Ok) };
            let i = reads.fetch_add(1, Ordering::Relaxed);
            let row = Installed {
                id: i.to_string(),
                name: name.clone(),
                scope: Scope::Project,
                projects: vec!["t".into(), "billing".into()],
                origin: Origin::Imported { source: source.clone() },
                revision: if i == 0 { "before" } else { "after" }.into(),
                copies: vec![CopyAt { folder: "state/skills/objects/before".into(), harnesses: harnesses.clone(), conflict: false }],
                files: vec!["SKILL.md".into()],
            };
            Ok(ResponseData::ManagedSkills(Skills { skills: vec![row], agents: vec![], preview: Some("Check ripeness".into()) }))
        });
        let mut target = target(sock, true);
        target.projects = vec![("t".into(), "Orchard".into()), ("billing".into(), "Billing".into())];
        let window = open_window(WindowOptions::new("Import Skill", 606.0, 1.0).dialog().fits_content(), move |cx| Editor::new(target, Task::Add, cx));
        ask(&window, |editor, cx| {
            editor.message(Event::SelectProject("billing".into(), true), cx);
            editor.name.update(cx, |f, cx| f.set_text("pear", cx));
            editor.command.update(cx, |f, cx| f.set_text("/demo/pear", cx));
            for i in 1..4 {
                editor.message(Event::Client(i, false), cx);
            }
            editor.message(Event::Preview, cx);
        });
        assert!(comes_to_show(&window, "Back"));
        window.messenger().send(Event::Apply);
        assert!(comes_to_show(&window, tr("Conflict")));
        ask(&window, |editor, cx| {
            editor.message(Event::Back, cx);
            editor.message(Event::Preview, cx);
        });
        assert!(comes_to_show(&window, "Back"));
        window.messenger().send(Event::Apply);
        for expected in [true, true, true, true, false] {
            let Request::Manage { tree_id, scope: Scope::Project, selection: Selection::Projects(ids), change: Change::Skill(Skill::Import { name, harnesses, preview, .. }), .. } =
                asked.recv_timeout(WAIT).unwrap()
            else {
                panic!("expected a project import")
            };
            assert_eq!(ids, ["t", "billing"]);
            assert_eq!((tree_id.as_str(), name.as_str(), harnesses, preview), ("t", "pear", vec![CliKind::Claude], expected));
        }
        window.close();
    }
}
