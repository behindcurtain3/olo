//! Helm shows only the summaries a host has sent. Project owns terminal
//! input, Activity marks and the foreground visit.
use super::*;
use olo_armada_proto::helm::{Project, Reason, Target};
use olo_kit::widgets::SegmentedControl;

#[path = "helm_watch.rs"]
mod watch;
pub(super) use watch::{Book, Watch};
#[path = "helm_tiles_view.rs"]
mod grid;
#[path = "helm_leads.rs"]
mod leads;
#[path = "helm_stream.rs"]
mod stream;
#[path = "helm_table.rs"]
mod table;
#[path = "helm_tiles.rs"]
mod tiles;
pub(crate) use leads::Picks;

#[path = "helm_history.rs"]
mod history;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Page {
    #[default]
    Overview,
    Needs,
    History,
}

#[derive(Clone)]
pub(super) enum Message {
    Page(Page),
    Sidebar(bool),
    NewProject,
    History(history::Message),
    Switch(bool),
    Tiles(bool),
    Leads(leads::Choice),
    ClearFilters,
    Frames(u64),
    Received(String, u64),
    Search,
    Host(Option<String>),
    Needs(bool),
    Active(bool),
    Fold,
    Open(Key),
}

// What the person pressed, without any of the text a project sent.
#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Key {
    pub host: String,
    pub tree: String,
    pub link: Link,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Link {
    Project(Option<String>),
    Request(Target),
    Run(String),
    Reconnect,
    Update,
    // v16 could save a host heading as a table position or navigation source.
    #[serde(alias = "Group")]
    Unavailable,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct ViewState {
    host: Option<String>,
    query: String,
    needs: bool,
    active_only: bool,
    folded: bool,
    #[serde(default)]
    page: Page,
    #[serde(default)]
    history: history::Position,
    projects: table::Position,
    requests: table::Position,
    search_focus: bool,
    #[serde(default)]
    tiles: bool,
    #[serde(default)]
    position: tiles::Position,
}

pub(super) struct Helm {
    pub active: bool,
    pub search: Child<olo_kit::search::SearchField>,
    view: ViewState,
    table: table::Table,
    pub(super) sidebar: bool,
    history: history::History,
    pub(super) deck: tiles::Deck,
    picker: leads::Picker,
}

impl Helm {
    pub fn new(tiles: bool, active_only: bool, cx: &mut Cx<ArmadaApp>) -> Self {
        let search = olo_kit::search::search_field(cx, "Filter projects or agents…");
        cx.subscribe(&search, |app, ev: &olo_kit::search::SearchEvent, cx| {
            if let olo_kit::search::SearchEvent::Changed = ev {
                app.helm_message(Message::Search, cx);
            } else if matches!(ev, olo_kit::search::SearchEvent::Entered) {
                app.helm_message(Message::Sidebar(false), cx);
            }
        });
        Self {
            active: false,
            search,
            history: Default::default(),
            sidebar: false,
            table: Default::default(),
            deck: Default::default(),
            picker: Default::default(),
            view: ViewState { tiles, active_only, ..Default::default() },
        }
    }

    pub fn check_host(&mut self, hosts: &[HostEntry]) {
        self.view.host = self.view.host.take().filter(|id| hosts.iter().any(|h| h.id == *id));
    }

    pub fn scoped_host(&self) -> Option<&String> {
        self.view.host.as_ref().filter(|_| self.active)
    }

    pub fn prune(&mut self, connections: &connections::Connections) {
        self.history.prune(connections);
    }

    pub fn saved(&self, cx: &Cx<ArmadaApp>) -> ViewState {
        let mut state = self.view.clone();
        self.table.save(&mut state, cx);
        state.history = self.history.save(cx);
        state.position = self.deck.position(cx);
        state.search_focus = self.search.read(cx).is_focused(cx);
        state
    }

    pub fn restore(&mut self, state: ViewState, hosts: &[HostEntry], cx: &mut Cx<ArmadaApp>) {
        self.active = true;
        self.picker.close();
        self.search.update(cx, |f, cx| {
            f.set_text(state.query.clone(), cx);
            if state.search_focus {
                f.focus(cx);
            }
        });
        self.table.restore(&state, cx);
        self.sidebar = false;
        self.history.restore(state.history.clone(), cx);
        self.deck.restore(state.position.clone());
        self.view = state;
        self.check_host(hosts);
        cx.invalidate();
    }
}

impl ArmadaApp {
    pub(super) fn helm_message(&mut self, msg: Message, cx: &mut Cx<Self>) {
        if let Message::Frames(id) = msg {
            if self.active_tiles() && self.helm.deck.received(id) {
                cx.invalidate();
            }
            return;
        }
        if !matches!(msg, Message::Received(..) | Message::Switch(_) | Message::History(_)) {
            self.helm.table.cancel_restore();
        }
        match msg {
            Message::History(message) => return self.history_message(message, cx),
            Message::Received(id, generation) => {
                if self.connections.take_helm(&id, generation) {
                    self.helm.prune(&self.connections);
                    if let Some((book, _)) = self.connections.helm(&id)
                        && book.live
                        && !book.host.reading
                        && self.config.helm_leads.prune(&id, &book.projects)
                    {
                        self.keep_settings(cx);
                    }
                    cx.invalidate();
                }
                return;
            }
            Message::Switch(on) => return self.switch_helm(on, cx),
            _ if !self.helm.active => return,
            Message::Frames(_) => return,
            Message::Leads(choice) => return self.choose_leads(choice, cx),
            Message::ClearFilters => {
                self.helm.search.update(cx, |s, cx| s.set_text(String::new(), cx));
                self.helm.view.query.clear();
                self.helm.view.needs = false;
                self.helm.view.active_only = false;
                self.config.helm_active_only = false;
                self.keep_settings(cx);
            }
            Message::Sidebar(on) => self.helm.sidebar = on,
            Message::NewProject => return self.new_project_here(cx),
            Message::Page(page) => {
                self.helm.sidebar = false;
                self.helm.view.page = page;
                if !self.active_tiles() {
                    self.helm.deck.hide(cx);
                }
            }
            Message::Tiles(tiles) => {
                self.helm.view.tiles = tiles;
                self.config.helm_tiles = tiles;
                self.keep_settings(cx);
                if !tiles {
                    self.helm.deck.hide(cx);
                }
            }
            Message::Fold => self.helm.view.folded = !self.helm.view.folded,
            Message::Search => self.helm.view.query = self.helm.search.read(cx).text(cx).to_owned(),
            Message::Needs(on) => self.helm.view.needs = on,
            Message::Active(on) => {
                self.helm.view.active_only = on;
                self.config.helm_active_only = on;
                self.keep_settings(cx);
            }
            Message::Host(id) => {
                self.helm.view.host = id;
                self.helm.check_host(&self.config.hosts);
                self.helm.sidebar = false;
            }
            Message::Open(key) => {
                self.navigation.cancel_visit();
                match &key.link {
                    Link::Reconnect => self.retry_helm(&key.host, cx),
                    Link::Update => {
                        let Some(host) = self.config.hosts.iter().find(|h| h.id == key.host).cloned() else { return };
                        let to = cx.messenger();
                        HostSetupWizard::open_for(
                            host,
                            self.config.user.clone(),
                            self.settings_unread.is_some(),
                            Arc::new(move |h, u| {
                                to.send(Msg::HostSaved(h, u));
                            }),
                        );
                    }
                    Link::Unavailable => return,
                    _ => return self.jump_from_helm(key, cx),
                }
            }
        }
        self.navigation.cancel_visit();
        cx.invalidate();
    }

    fn active_tiles(&self) -> bool {
        self.helm.active && self.helm.view.page == Page::Overview && self.helm.view.tiles
    }

    pub(super) fn still_in_helm(&self, key: &Key) -> bool {
        let Some((book, _)) = self.connections.helm(&key.host) else { return false };
        let Some(row) = book.projects.iter().find(|p| p.tree == key.tree && book.live) else { return false };
        match &key.link {
            Link::Project(lead) => row.lead.as_ref().map(|l| &l.id) == lead.as_ref(),
            Link::Run(_) => true,
            Link::Request(target) => row.requests.iter().any(|r| &r.target == target),
            _ => false,
        }
    }
}

impl ArmadaApp {
    pub(super) fn helm_menus(&self) -> Vec<Menu> {
        vec![
            Menu::new("Armada").app_items(None).item("Manage Hosts…", "host.manage").item("Set Up New Host…", "host.setup").close_quit(),
            Menu::new("Edit")
                .item("Copy", "terminal.copy")
                .key("c")
                .item("Paste", "terminal.paste")
                .key("v")
                .item("Select All", "terminal.select_all")
                .key("a")
                .separator()
                .item("Find…", "edit.find")
                .key("f"),
            olo_kit::history::go_items(Menu::new("Go"), self.can_go(-1), self.can_go(1)).separator().item("Project", "project"),
        ]
    }
}
