//! One history for the window. The host subscription belongs to Connections.
//! A visit keeps identities and view settings only, even across an upgrade.
use super::*;
use crate::{activity_tab::Filter, board::BoardView, sidebar_filter::RowKey};
use olo_kit::history::History;
#[path = "helm_navigation.rs"]
mod helm_navigation;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Destination {
    host: String,
    address: String,
    socket: Option<String>,
    account: String,
    tree: Option<String>,
    agent: Option<String>,
    tab: MainTab,
    status: Option<usize>,
    pin: Option<(String, i64)>,
    job: Option<String>,
    activity: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Focus {
    Agents,
    Search,
    JobSearch,
    JobOutput,
    ScreensSearch,
    Page,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Place {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    helm: Option<helm::ViewState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<helm::Key>,
    to: Destination,
    search: String,
    stopped: bool,
    folds: Vec<String>,
    entries: Vec<String>,
    job_filter: String,
    activity_filter: Filter,
    screen_filter: String,
    focus: Focus,
    anchor: Option<String>,
    pin_offset: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Saved {
    version: u8,
    places: Vec<Place>,
    at: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    other_mode: Option<Place>,
}

#[derive(Default)]
pub(super) struct Navigation {
    pub(super) fallback: olo_kit::FocusHandle,
    // Back can leave the last project ahead of us. A new visit drops
    // forward history, but the mode switch should still resume it.
    other_mode: Option<Place>,
    visits: Option<History<Place>>,
    restoring: bool,
    installing: Option<Destination>,
    reconnecting: bool,
    held: Option<String>,
    pin: Option<(String, i64)>,
    anchor: Option<String>,
    pending: Option<Pending>,
    serial: u64,
}

struct Pending {
    visits: History<Place>,
    by: isize,
}

impl Navigation {
    pub(super) fn new(saved: Option<Saved>) -> Self {
        let Some(saved) = saved.filter(|s| s.version == 1 && s.at < s.places.len() && s.places.len() <= olo_kit::history::MOST) else { return Self::default() };
        // Older windows only saved the visit list.
        let in_helm = saved.places[saved.at].helm.is_some();
        let other_mode = saved.other_mode.or_else(|| {
            saved.places[..saved.at].iter().rev().chain(&saved.places[saved.at + 1..]).find(|p| p.helm.is_some() != in_helm).cloned()
        });
        let visits = History::with_places(saved.places, saved.at);
        Self { restoring: visits.is_some(), visits, other_mode, ..Default::default() }
    }

    pub(super) fn leaving_mode(&mut self, helm: bool) {
        if let Some(place) = self.visits.as_ref().map(History::here).filter(|p| p.helm.is_some() == helm) {
            self.other_mode = Some(place.clone());
        }
    }

    #[cfg(test)]
    pub(super) fn waiting_for_test(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn cancel_visit(&mut self) {
        self.pending = None;
        self.reconnecting = false;
    }

    pub(super) fn saved(&self) -> Option<Saved> {
        let (places, at) = self.visits.as_ref()?.places();
        Some(Saved { version: 1, places: places.to_vec(), at, other_mode: self.other_mode.clone() })
    }

    pub(super) fn mark_pin(&mut self, pin: Option<&olo_armada_proto::PinInfo>) {
        self.pin = pin.map(|p| (p.name.clone(), p.created_at));
    }
}

// Resolve even a disabled command. A bound key at the end of history
// still belongs to the window, including in a job's terminal.
pub(super) fn chord(k: &olo_kit::Keystroke) -> Option<isize> {
    if k.is_ime_in_progress() {
        return None;
    }
    [("back", -1), ("forward", 1)].into_iter().find_map(|(name, by)| {
        let key = olo_kit_base::keys::known(name, true)?.keys?.0?;
        if key.command && olo_kit_base::keys::command_key() && !olo_kit::right_control_held() {
            return None;
        }
        olo_kit::keys::pressed(&key, k).then_some(by)
    })
}

impl Destination {
    fn matches(&self, host: &HostEntry, account: &str) -> bool {
        host.id == self.host && self.address == host.address && self.socket == host.socket_path && self.account == account
    }

    fn exists(&self, agents: &[AgentView], pins: &[olo_armada_proto::PinInfo]) -> bool {
        self.agent.as_ref().is_none_or(|id| agents.iter().any(|a| a.agent_id == *id && Some(&a.tree_id) == self.tree.as_ref()))
            && self.pin.as_ref().is_none_or(|(name, made)| pins.iter().any(|p| p.name == *name && p.created_at == *made && Some(&p.tree_id) == self.tree.as_ref()))
    }
}

impl ArmadaApp {
    pub(super) fn navigation_blocked(&self) -> bool {
        self.settings_unread.is_some() || self.asking_in_page() || self.starting_project.is_some() || self.removing.is_some() || self.review.is_some() || self.activity.confirm.is_some()
    }

    pub(super) fn capture_navigation(&mut self, event: &olo_kit::KeyDownEvent, cx: &mut Cx<Self>) {
        let k = &event.keystroke;
        if self.picker_key(k, cx) {
            return;
        }
        if self.helm.active && self.helm.sidebar && k.key == "escape" && !k.is_ime_in_progress() {
            self.helm_message(helm::Message::Sidebar(false), cx);
            cx.stop_propagation();
            return;
        }
        if self.navigation_blocked() || k.is_ime_in_progress() {
            return;
        }
        if !event.is_held {
            self.navigation.held = None;
        } else if self.navigation.held.as_deref() == Some(&k.key) {
            cx.stop_propagation();
            return;
        }
        if let Some(by) = chord(k) {
            cx.stop_propagation();
            if !event.is_held {
                self.navigation.held = Some(k.key.clone());
                self.message(Msg::Go(by), cx);
            }
        }
    }

    pub(super) fn navigate_mouse(&mut self, event: &olo_kit::MouseDownEvent, cx: &mut Cx<Self>) {
        let MouseButton::Navigate(dir) = event.button else { return };
        if self.navigation_blocked() {
            return;
        }
        cx.stop_propagation();
        self.message(Msg::Go(if dir == olo_kit::NavigationDirection::Back { -1 } else { 1 }), cx);
    }

    fn remember_destination(&self, leaving: bool) -> Option<Destination> {
        let host = self.connected_host.as_ref()?;
        if self.reading_project || self.conn.is_none() || self.config.active_host_id.as_ref() != Some(&host.id) {
            return None;
        }
        let status = (self.tab == MainTab::Board).then(|| self.board_pane.view.index());
        let job = (status == Some(BoardView::Jobs.index())).then(|| self.chosen_job()).flatten().map(|j| &j.job_id);
        let activity = if self.tab == MainTab::Activity { self.activity.want.or_else(|| (self.activity.selected.len() == 1).then(|| *self.activity.selected.first().unwrap())) } else { None };
        let pin = (self.tab == MainTab::Pins).then_some(self.navigation.pin.as_ref()).flatten();
        // Files hides the agent from menu commands. Keep its ID so
        // closing the file manager after a reload returns to that agent.
        let agent = self.selected_agent.as_ref().and_then(|handle| self.agents.iter().find(|a| a.handle == *handle)).map(|a| &a.agent_id);
        // A terminal can redraw on every frame. Allocate a place only
        // when the destination changes or we need its view settings.
        if !leaving && let Some(h) = &self.navigation.visits {
            let d = &h.here().to;
            if d.matches(host, &self.config.user.handle)
                && d.tree == self.active_tree
                && d.tab == self.tab
                && d.agent.as_ref() == agent
                && d.status == status
                && d.pin.as_ref() == pin
                && d.job.as_ref() == job
                && d.activity == activity
            {
                return None;
            }
        }
        Some(Destination {
            host: host.id.clone(),
            address: host.address.clone(),
            socket: host.socket_path.clone(),
            account: self.config.user.handle.clone(),
            tree: self.active_tree.clone(),
            agent: agent.cloned(),
            tab: self.tab,
            status,
            job: job.cloned(),
            pin: pin.cloned(),
            activity,
        })
    }

    fn here(&self, to: Destination, cx: &Cx<Self>) -> Place {
        let folds = self.sidebar_folds.get(&self.active_fold_key()).into_iter().flatten().filter_map(|key| key.as_agent().map(str::to_owned)).collect();
        let bounds = self.agent_list.rows_bounds();
        let anchor = self
            .agent_list
            .row_under(point(bounds.left() + px(1.), bounds.top() + px(1.)))
            .flatten()
            .and_then(|i| self.side_rows.get(i)?.key.as_agent())
            .and_then(|handle| self.agents.iter().find(|a| a.handle == handle))
            .map(|a| a.agent_id.clone());
        Place {
            helm: None,
            source: None,
            to,
            search: self.sidebar_query.clone(),
            stopped: self.sidebar_show_stopped,
            folds,
            entries: self.selected_board_entries.clone(),
            job_filter: self.jobs_pane.query.clone(),
            activity_filter: self.activity.filter,
            screen_filter: self.screens_pane.query().to_owned(),
            focus: if self.agent_list.is_focused(cx) {
                Focus::Agents
            } else if self.sidebar_search.read(cx).is_focused(cx) {
                Focus::Search
            } else if self.jobs_pane.search_focused(cx) {
                Focus::JobSearch
            } else if self.jobs_pane.output.is_focused(cx) {
                Focus::JobOutput
            } else if self.screens_pane.search_focused(cx) {
                Focus::ScreensSearch
            } else {
                Focus::Page
            },
            anchor,
            pin_offset: self.pin_offset(),
        }
    }

    // A redraw can complete a visit begun by a click, an arrival or a
    // connection. Keep scroll and filter changes on the current entry.
    pub(super) fn note_place(&mut self, cx: &Cx<Self>, leaving: bool) {
        if self.settings_unread.is_some() || self.navigation.restoring || self.navigation.installing.is_some() {
            return;
        }
        if self.helm.active {
            self.remember_helm(cx, leaving);
            return;
        }
        if self.tab != MainTab::Pins {
            self.navigation.pin = None;
        }
        let Some(to) = self.remember_destination(leaving) else { return };
        let same = self.navigation.visits.as_ref().is_some_and(|v| v.here().to == to);
        // A command can change the selected agent and then select its
        // tab. Only the completed view belongs in history.
        if leaving && !same && self.navigation.visits.is_some() {
            return;
        }
        let place = self.here(to, cx);
        match &mut self.navigation.visits {
            None => self.navigation.visits = Some(History::new(place)),
            Some(h) if same => h.update(Place { source: h.here().source.clone(), ..place }),
            Some(h)
                if h.here().to.tab == MainTab::Activity
                    && place.to.tab == MainTab::Activity
                    && h.here().to.host == place.to.host
                    && h.here().to.tree == place.to.tree
                    && place.to.activity.is_none() =>
            {
                h.update(place)
            }
            Some(h) => {
                self.navigation.pending = None;
                h.visit(place);
            }
        }
    }

    fn available(&self, p: &Place) -> bool {
        if p.helm.is_some() { return p.to.account == self.config.user.handle }
        if let Some(key) = &p.source && self.connections.helm(&key.host).is_some_and(|(book,_)| book.live) && !self.still_in_helm(key) {
            return false;
        }
        let d = &p.to;
        if !self.config.hosts.iter().any(|h| d.matches(h, &self.config.user.handle)) {
            return false;
        }
        // Helm can know about a new project or pin before the background
        // listing does. The fresh project reply checks the destination.
        if p.source.is_some() {
            return true;
        }
        let (trees, tree, agents, pins) = if self.connected_host_id.as_ref() == Some(&d.host) && self.conn.is_some() {
            (&self.trees, &self.active_tree, &self.agents, &self.pins)
        } else if let Some(s) = self.connections.listing(&d.host) {
            (&s.trees, &s.active_tree, &s.agents, &s.pins)
        } else {
            return true; // Offer Reconnect.
        };
        d.tree.as_ref().map_or(tree.is_none(), |id| trees.iter().any(|t| t.tree_id == *id)) && (tree != &d.tree || d.exists(agents, pins))
    }

    pub(super) fn can_go(&self, by: isize) -> bool {
        !self.navigation_blocked() && self.navigation.visits.as_ref().is_some_and(|v| v.can_step(by, |p| self.available(p)))
    }

    pub(super) fn last_project_label(&self) -> Option<String> {
        let id = self.config.active_host_id.as_ref()?;
        let (places, at) = self.navigation.visits.as_ref()?.places();
        let tree = places[..=at].iter().rev().find(|p| p.helm.is_none() && &p.to.host == id)?.to.tree.as_ref()?;
        let (book, _) = self.connections.helm(id)?;
        Some(book.projects.iter().find(|p| &p.tree == tree)?.name.clone())
    }

    pub(super) fn arrows(&self, cx: &Cx<Self>) -> Element {
        let arrow = |by, label: &'static str| {
            let next = self.navigation.visits.as_ref().and_then(|h| {
                let (places, at) = h.places();
                if by < 0 { places[..at].iter().rev().find(|p| self.available(p)) } else { places[at + 1..].iter().find(|p| self.available(p)) }
            });
            let name = olo_kit::words::tr(label);
            let tip = next
                .and_then(|p| {
                    if p.helm.is_some() {
                        return Some(format!("{} · {}", name, olo_kit::words::tr("Helm")));
                    }
                    let host = self.config.hosts.iter().find(|h| h.id == p.to.host)?;
                    Some(format!("{} · {} · {}", name, host.shown_label(), olo_kit::words::tr(LONG_TABS[p.to.tab.index()])))
                })
                .unwrap_or_else(|| name.to_string());
            let button = if by < 0 { ArrowButton::back(tip) } else { ArrowButton::on(tip) };
            button.enabled(next.is_some() && !self.navigation_blocked()).on_click(cx.msg(Msg::Go(by)))
        };
        div().flex().flex_row().items_center().flex_shrink_0().child(arrow(-1, "Back")).child(arrow(1, "Forward")).into_element()
    }

    pub(super) fn restore_anchor(&mut self, cx: &mut Cx<Self>) {
        if let Some(id) = self.navigation.anchor.take()
            && let Some(a) = self.agents.iter().find(|a| a.agent_id == id)
            && let Some(row) = self.side_rows.iter().position(|r| r.key.as_agent() == Some(&a.handle))
        {
            self.agent_list.reveal(cx, row);
        }
    }
}

// A different project may need a listing. Its reply is valid only for
// this attempt, on this subscription, with the starting place unchanged.
#[derive(Clone, Default)]
pub(super) struct Loaded {
    project: Option<FullSnapshot>,
    activity: Option<olo_armada_proto::activity::ActivityPage>,
    job: Option<JobRecord>,
}

impl ArmadaApp {
    pub(super) fn go(&mut self, by: isize, cx: &mut Cx<Self>) {
        if self.navigation_blocked() {
            return;
        }
        self.note_place(cx, true);
        self.navigation.pending = None;
        let Some(h) = self.navigation.visits.clone() else { return };
        self.try_step(h, by, cx);
    }

    fn try_step(&mut self, mut visits: History<Place>, by: isize, cx: &mut Cx<Self>) {
        if by == 0 || visits.step(by, |p| self.available(p)).is_none() {
            return;
        }
        self.prepare(Pending { visits, by }, cx);
    }

    fn prepare(&mut self, pending: Pending, cx: &mut Cx<Self>) {
        let p = pending.visits.here();
        let d = &p.to;
        self.navigation.reconnecting = false;
        self.navigation.serial += 1;
        let serial = self.navigation.serial;
        if let Some(view) = p.helm.clone() {
            self.enter_helm(view, cx);
            self.navigation.visits = Some(pending.visits);
            return;
        }
        let Some(conn) = self.connections.route(&d.host) else {
            let Some(host) = self.config.hosts.iter().find(|h| h.id == d.host) else { return };
            let text = format!("{} · {}", host.shown_label(), olo_kit::words::tr("Disconnected"));
            let to = cx.messenger();
            if olo_kit::widgets::open_alert(cx, "Olo Agent Armada", "warning", &text, &["Reconnect", "Cancel"], move |choice, _| {
                to.send(Msg::ResumeVisit(serial, *choice == Some(0)));
            })
            .is_some()
            {
                self.navigation.pending = Some(pending);
            }
            return;
        };
        let front = self.connected_host_id.as_ref() == Some(&d.host);
        let listed = if front { self.active_tree.as_ref() } else { self.connections.listing(&d.host).and_then(|s| s.active_tree.as_ref()) };
        let tree = d.tree.as_ref().filter(|tree| p.source.is_some() || Some(*tree) != listed).cloned();
        let activity = d.activity.filter(|seq| !front || tree.is_some() || self.activity.filter != p.activity_filter || !self.activity.items.iter().any(|i| i.seq == *seq || i.seqs.contains(seq)));
        let job = d.job.clone().filter(|id| !self.listed_jobs(&d.host).iter().any(|j| j.job_id == *id) || tree.is_some());
        if tree.is_none() && activity.is_none() && job.is_none() {
            self.arrive(pending, Loaded::default(), cx);
            return;
        }
        let filter = p.activity_filter;
        let order = self.activity_order();
        let project = d.tree.clone();
        let check_lead = matches!(p.source.as_ref().map(|s| &s.link), Some(helm::Link::Project(_)));
        let first = self.connections.helm_only(&d.host);
        let from = Arc::downgrade(&conn);
        self.navigation.pending = Some(pending);
        cx.work(
            move || {
                let mut loaded = Loaded::default();
                if let Some(tree) = tree {
                    let mut project = if first { fetch_snapshot(&conn, Some(tree), None) } else { fetch_project(&conn, tree, None) }.map_err(|_| ())?;
                    if check_lead {
                        let reply = conn.call_reply(Request::TreeList).map_err(|_| ())?;
                        let Some(ResponseData::Trees(trees)) = reply.data else { return Err(()) };
                        project.trees = trees;
                    }
                    loaded.project = Some(project);
                }
                if let Some(job_id) = job {
                    let reply = conn.call_reply(Request::JobShow { job_id }).map_err(|_| ())?;
                    match reply.data {
                        Some(ResponseData::Job(job)) if reply.ok => loaded.job = Some(job),
                        _ if reply.error_code.as_deref() == Some("no_job") => return Ok(None),
                        _ => return Err(()),
                    }
                }
                if let Some(seq) = activity {
                    let page = crate::activity_tab::visit_page(&conn, project.ok_or(())?, filter, order, seq)?;
                    let Some(page) = page else { return Ok(None) };
                    loaded.activity = Some(page);
                }
                Ok(Some(Box::new(loaded)))
            },
            move |reply| Msg::VisitReady(serial, from, reply),
        );
    }

    pub(super) fn resume_visit(&mut self, serial: u64, reconnect: bool, cx: &mut Cx<Self>) {
        if serial != self.navigation.serial {
            return;
        }
        let Some(pending) = self.navigation.pending.take() else { return };
        let host = &pending.visits.here().to.host;
        if !reconnect || self.navigation_blocked() || !self.available(pending.visits.here()) {
            return;
        }
        if self.connections.route(host).is_some() {
            self.prepare(pending, cx);
        } else {
            self.navigation.reconnecting = true;
            self.retry_for_visit(host, cx);
            self.navigation.pending = Some(pending);
        }
    }

    pub(super) fn visit_failed(&mut self, host: &str, cx: &mut Cx<Self>) {
        if self.navigation.pending.as_ref().is_some_and(|p| p.visits.here().to.host == host) {
            self.navigation.cancel_visit();
            self.toast = Some((olo_kit::words::tr("Unreachable").to_owned(), true));
            cx.invalidate();
        }
    }

    pub(super) fn visit_connected(&mut self, host: &str, cx: &mut Cx<Self>) {
        if self.navigation.reconnecting && self.navigation.pending.as_ref().is_some_and(|p| p.visits.here().to.host == host) {
            self.navigation.reconnecting = false;
            self.resume_visit(self.navigation.serial, true, cx);
        }
    }

    pub(super) fn visit_ready(&mut self, serial: u64, from: std::sync::Weak<ArmadaConn>, result: Result<Option<Box<Loaded>>, ()>, cx: &mut Cx<Self>) {
        if serial != self.navigation.serial {
            return;
        }
        let Some(pending) = self.navigation.pending.take() else { return };
        let p = pending.visits.here();
        if self.navigation_blocked() || self.connections.route(&p.to.host).is_none_or(|c| !from.ptr_eq(&Arc::downgrade(&c))) {
            return;
        }
        match result {
            Ok(Some(loaded)) => self.arrive(pending, *loaded, cx),
            Ok(None) => self.try_step(pending.visits, pending.by, cx),
            Err(()) => {
                self.toast = Some((olo_kit::words::tr("Unreachable").to_owned(), true));
                cx.invalidate();
            }
        }
    }

    fn listed_jobs(&self, host: &str) -> &[JobRecord] {
        if self.connected_host_id.as_deref() == Some(host) { &self.jobs } else { self.connections.listing(host).map_or(&[], |s| &s.jobs) }
    }

    fn arrive(&mut self, pending: Pending, mut loaded: Loaded, cx: &mut Cx<Self>) {
        let p = pending.visits.here();
        let d = &p.to;
        if !self.available(p) || loaded.project.as_ref().is_some_and(|s| s.active_tree != d.tree || !d.exists(&s.agents, &s.pins)) {
            self.try_step(pending.visits, pending.by, cx);
            return;
        }
        if loaded.project.is_none() {
            let listed = if self.connected_host_id.as_ref() == Some(&d.host) { self.active_tree.as_ref() } else { self.connections.listing(&d.host).and_then(|s| s.active_tree.as_ref()) };
            if listed != d.tree.as_ref() {
                return;
            }
        }
        if let Some(job) = &loaded.job
            && (Some(&job.job_id) != d.job.as_ref() || Some(&job.tree_id) != d.tree.as_ref())
        {
            return;
        }
        if let Some(key) = &p.source
            && !self.confirm_jump(key, loaded.project.as_ref(), loaded.job.as_ref()) {
            self.try_step(pending.visits, pending.by, cx);
            return;
        }
        if self.helm.active {
            self.navigation.leaving_mode(true);
            self.tab = MainTab::Agent;
            self.helm.active = false;
        }
        let host = d.host.clone();
        self.selected_files = None;
        self.navigation.installing = Some(d.clone());
        let changed_host = self.connected_host_id.as_ref() != Some(&host);
        let listed = loaded.project.is_some();
        if changed_host {
            self.connections.first_listing(&host, &mut loaded.project);
            self.connect_host(&host, cx);
        }
        if let Some(snap) = loaded.project {
            self.apply_snapshot(snap, false, cx);
        }
        if listed {
            self.persist_profile();
        }
        self.navigation.installing = None;
        if self.landed(d) {
            self.restore_visit(p.clone(), loaded.activity, loaded.job, cx);
            self.navigation.visits = Some(pending.visits);
        }
    }

    pub(super) fn restore_saved_visit(&mut self, cx: &mut Cx<Self>) {
        if std::mem::take(&mut self.navigation.restoring)
            && let Some(p) = self.navigation.visits.as_ref().map(History::here)
            && self.landed(&p.to)
        {
            self.restore_visit(p.clone(), None, None, cx);
        }
    }

    // A handle from the previous listing can now belong to another
    // agent. Match the saved ID before attaching a terminal.
    pub(super) fn restoring_agent(&mut self) -> bool {
        let d = if let Some(d) = &self.navigation.installing {
            d
        } else if self.navigation.restoring
            && let Some(h) = &self.navigation.visits
        {
            &h.here().to
        } else {
            return false;
        };
        self.selected_agent = self
            .agents
            .iter()
            .find(|a| Some(&a.agent_id) == d.agent.as_ref() && Some(&a.tree_id) == d.tree.as_ref() && self.connected_host.as_ref().is_some_and(|h| d.matches(h, &self.config.user.handle)))
            .map(|a| a.handle.clone());
        true
    }

    pub(super) fn bringing_activity(&self) -> bool {
        self.navigation.installing.as_ref().is_some_and(|d| d.activity.is_some())
    }

    fn landed(&self, d: &Destination) -> bool {
        self.conn.is_some() && self.connected_host.as_ref().is_some_and(|h| d.matches(h, &self.config.user.handle)) && self.active_tree == d.tree && d.exists(&self.agents, &self.pins)
    }

    fn restore_visit(&mut self, p: Place, page: Option<olo_armada_proto::activity::ActivityPage>, job: Option<JobRecord>, cx: &mut Cx<Self>) {
        let d = p.to;
        self.sidebar_query = p.search.clone();
        self.sidebar_search.update(cx, |s, cx| s.set_text(p.search, cx));
        self.sidebar_show_stopped = p.stopped;
        self.sidebar_folds.insert(self.active_fold_key(), p.folds.into_iter().map(RowKey::Agent).collect());
        self.navigation.anchor = p.anchor;
        self.selected_agent = self.agents.iter().find(|a| Some(&a.agent_id) == d.agent.as_ref()).map(|a| a.handle.clone());
        self.sync_terminal_for_selected(cx);
        self.side_pane.show_rest();
        if let Some(view) = d.status {
            self.board_pane.view = BoardView::from_index(view);
            self.selected_board_entries = p.entries.into_iter().filter(|id| self.board.iter().any(|e| e.id == *id)).collect();
            if self.board_pane.view == BoardView::Jobs {
                self.jobs_pane.visit(d.job, p.job_filter, job, cx);
            }
        }
        self.navigation.pin = None;
        self.handle(Msg::SelectTab(d.tab.index()), cx);
        if let Some((name, _)) = d.pin {
            self.restore_pin(name, p.pin_offset, cx);
        }
        if d.tab == MainTab::Activity {
            if let Some(page) = page {
                self.activity.filter = p.activity_filter;
                self.activity_took(page, false, cx);
            } else {
                self.activity_message(crate::activity_tab::ActivityMsg::Filter(p.activity_filter as usize), cx);
            }
            self.activity.want = None;
            self.activity.selected.clear();
            self.activity_sync_rows();
            if let Some(seq) = d.activity {
                self.activity_select(seq, cx);
            }
        }
        if d.tab == MainTab::Screens {
            self.screens_pane.search_view().update(cx, |s, cx| s.set_text(p.screen_filter, cx));
        }
        match p.focus {
            Focus::Agents if self.side_pane.showing() => self.agent_list.focus(cx),
            Focus::Search if self.side_pane.showing() => self.sidebar_search.update(cx, |s, cx| s.focus(cx)),
            Focus::JobSearch if d.status == Some(BoardView::Jobs.index()) => self.jobs_pane.focus_search(cx),
            Focus::JobOutput if d.status == Some(BoardView::Jobs.index()) => self.jobs_pane.output.focus(cx),
            Focus::ScreensSearch if d.tab == MainTab::Screens => self.screens_pane.focus_search(cx),
            _ => (),
        }
        cx.invalidate();
    }
}
