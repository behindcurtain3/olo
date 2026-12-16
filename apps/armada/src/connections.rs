//! A host keeps its subscription while another host is in front.
//! Only the selected host owns a view, terminal input and keyboard focus.
use super::*;
use host_dialog::HostState;
use std::time::{Duration, Instant};

const MAX_DIALS: usize = 4;

#[derive(Default)]
pub(super) struct Connections {
    hosts: HashMap<String, Host>,
    next: u64,
    dialing: usize,
}

struct Host {
    entry: HostEntry,
    book: helm::Book,
    helm_only: bool,
    user: LocalUserConfig,
    generation: u64,
    sign_in: Arc<transport::SignIn>,
    project: Option<String>,
    replaces: Option<u64>,
    attempts: u32,
    moved: bool,
    state: State,
}

enum State {
    Queued,
    Dialing,
    Live(Box<Live>),
    Waiting(Option<olo_kit::TimerId>, String),
    Failed(String),
    Disconnected,
}

struct Live {
    payload: ConnectedPayload,
    helm: Option<helm::Watch>,
    out: Option<transport::PresenceOut>,
    present: Option<u64>,
    ready: Option<olo_armada_proto::quick::Notice>,
    ports: Option<Box<ServerPush>>,
    dirty: bool,
    unread: bool,
}

impl Connections {
    pub(super) fn listing(&self, id: &str) -> Option<&FullSnapshot> {
        let State::Live(live) = &self.hosts.get(id)?.state else { return None };
        Some(&live.payload.snapshot)
    }

    pub(super) fn route(&self, id: &str) -> Option<Arc<ArmadaConn>> {
        let State::Live(live) = &self.hosts.get(id)?.state else { return None };
        Some(live.payload.conn.clone())
    }

    #[cfg(test)]
    pub(super) fn generation(&self, id: &str) -> Option<u64> {
        self.hosts.get(id).map(|h| h.generation)
    }

    pub(super) fn unreachable(&self, id: &str) -> bool {
        self.hosts.get(id).is_some_and(|h| matches!(h.state, State::Disconnected | State::Waiting(..) | State::Failed(_)))
    }

    pub(super) fn paused(&self, id: &str) -> bool {
        self.hosts.get(id).is_some_and(|h| matches!(h.state, State::Disconnected))
    }

    pub(super) fn helm(&self, id: &str) -> Option<(&helm::Book, bool)> {
        let host = self.hosts.get(id)?;
        Some((&host.book, matches!(&host.state, State::Live(live) if live.helm.is_none())))
    }

    pub(super) fn preview(&self, id: &str) -> Option<(&HostEntry, &Arc<ArmadaConn>, &str, u64, u8)> {
        let host = self.hosts.get(id)?;
        let State::Live(live) = &host.state else { return None };
        let version = live.payload.status.helm_preview;
        (host.book.live && version > 0).then_some((&host.entry, &live.payload.conn, &host.book.epoch, host.generation, version))
    }

    pub(super) fn helm_only(&self, id: &str) -> bool {
        self.hosts.get(id).is_some_and(|h| h.helm_only)
    }

    // A jump has already read the first full listing. Give that listing to
    // show_connected so it never brings up a different project on the way.
    pub(super) fn first_listing(&mut self, id: &str, listing: &mut Option<FullSnapshot>) {
        if let Some(host) = self.hosts.get_mut(id).filter(|h| h.helm_only)
            && let State::Live(live) = &mut host.state
            && let Some(snapshot) = listing.take()
        {
            live.payload.snapshot = snapshot;
            host.helm_only = false;
        }
    }

    pub(super) fn take_helm(&mut self, id: &str, generation: u64) -> bool {
        let Some(host) = self.hosts.get_mut(id).filter(|h| h.generation == generation) else { return false };
        let State::Live(live) = &host.state else { return false };
        let Some(watch) = &live.helm else { return false };
        watch.take(&mut host.book);
        true
    }

    pub(super) fn states(&self) -> HashMap<String, HostState> {
        self.hosts
            .iter()
            .map(|(id, host)| {
                let state = match &host.state {
                    State::Live(_) => HostState::Connected,
                    State::Queued | State::Dialing => HostState::Connecting,
                    State::Waiting(_, error) | State::Failed(error) => HostState::Unreachable(error.clone()),
                    State::Disconnected => HostState::Disconnected,
                };
                (id.clone(), state)
            })
            .collect()
    }
}

impl Host {
    fn matches(&self, h: &HostEntry, user: &LocalUserConfig) -> bool {
        self.entry.address == h.address && self.entry.socket_path == h.socket_path && self.entry.effective_ssh_auth() == h.effective_ssh_auth() && self.user == *user
    }

    fn stop(&mut self, cx: &mut Cx<ArmadaApp>) {
        self.book.clear_private();
        match std::mem::replace(&mut self.state, State::Disconnected) {
            State::Waiting(Some(timer), _) => cx.cancel(timer),
            State::Dialing => self.sign_in.cancel(),
            State::Live(live) => self.replaces = live.present,
            _ => {}
        }
    }
}

impl Live {
    fn remember(&mut self, push: &ServerPush) {
        match push {
            ServerPush::Ports { .. } => self.ports = Some(Box::new(push.clone())),
            ServerPush::Present { conn } => self.present = Some(*conn),
            ServerPush::Quick(notice @ olo_armada_proto::quick::Notice::Ready { .. }) => self.ready = Some(notice.clone()),
            _ => {}
        }
    }

    // Keep the latest listing, never a backlog of terminal bytes or events.
    // Activity reads its own unread counts when the project comes forward.
    fn background(&mut self, push: ServerPush) {
        let snap = &mut self.payload.snapshot;
        let ours = |tree: &str| snap.active_tree.as_deref() == Some(tree);
        match push {
            ServerPush::AgentUpdated(view) if ours(&view.tree_id) => {
                if let Some(old) = snap.agents.iter_mut().find(|a| a.agent_id == view.agent_id) {
                    if !self.payload.status.ordered_views || !view.older_than(old) {
                        *old = view;
                    }
                } else {
                    snap.agents.push(view);
                }
            }
            ServerPush::AgentRemoved { tree_id, agent_id, .. } if ours(&tree_id) => snap.agents.retain(|a| a.agent_id != agent_id),
            ServerPush::TreesUpdated(trees) => {
                snap.trees = trees;
                self.dirty = true;
            }
            ServerPush::BoardUpdated { tree_id, entries } if ours(&tree_id) => snap.board = entries,
            ServerPush::PinsUpdated { tree_id, pins } if ours(&tree_id) => snap.pins = pins,
            ServerPush::VaultUpdated(vault) if ours(&vault.tree_id) => snap.vault = vault,
            ServerPush::PoolUpdated(pool) => snap.pool = pool,
            ServerPush::ProvidersUpdated(providers) => snap.providers = providers,
            ServerPush::ScreensUpdated(screens) => snap.screens = screens,
            ServerPush::PresenceUpdated(people) => snap.presence = people,
            ServerPush::HostPiecesUpdated(hp) => {
                self.payload.status.host_pieces = Some(hp.clone());
                if let Some(status) = &mut snap.status {
                    status.host_pieces = Some(hp);
                }
            }
            ServerPush::SlotsChanged | ServerPush::RemindersChanged { .. } => self.dirty = true,
            ServerPush::ActivityRead { read, of } if read >= of => self.unread = true,
            ServerPush::Notification(_) | ServerPush::Event(_) | ServerPush::PinNews { .. } | ServerPush::DeliveriesUpdated { .. } => {
                self.unread = true;
            }
            _ => {}
        }
    }
}

fn dial(host: HostEntry, user: LocalUserConfig, sign_in: &transport::SignIn, active_tree: Option<String>, replaces: Option<u64>, helm_only: bool) -> Result<Box<ConnectedPayload>, String> {
    let deadline = Instant::now() + transport::CONNECT_WAIT;
    let conn = Arc::new(ArmadaConn::connect_until(&host, &user, sign_in, deadline)?);
    // Hello drains this person's queued notifications. A background dial
    // only reads the protocol version and the authenticated user's profile.
    let (status, profile) = if helm_only || sign_in.background.load(std::sync::atomic::Ordering::Acquire) {
        let ResponseData::DaemonStatus(status) = conn.read_until(Request::DaemonStatus, sign_in, deadline)? else { return Err("expected daemon status".into()) };
        if status.protocol_version != olo_armada_proto::PROTOCOL_VERSION {
            return Err(format!("expected protocol {}, got {}", olo_armada_proto::PROTOCOL_VERSION, status.protocol_version));
        }
        let handle = conn.user().handle.clone();
        let ResponseData::Profile(profile) = conn.read_until(Request::ProfileGet { handle }, sign_in, deadline)? else { return Err("expected user profile".into()) };
        (status, profile)
    } else {
        let ResponseData::Hello { status, profile, .. } = conn.hello(sign_in, deadline)? else { return Err("unexpected Hello response from olo-armadad".into()) };
        (status, profile)
    };
    // Listen first so changes during the listing arrive on top of it.
    let hearing = conn.hear_until(status.presence_channel, replaces, transport::remaining(deadline)?, sign_in)?;
    let requested = active_tree.or(profile.active_tree.clone());
    let snapshot = if helm_only {
        // Back needs the tree IDs. The project, Vault and providers can
        // wait until someone visits this host in Project.
        let ResponseData::Trees(trees) = conn.read_until(Request::TreeList, sign_in, deadline)? else { return Err("expected project list".into()) };
        FullSnapshot { trees, status: Some(status.clone()), asked_for: requested, ..Default::default() }
    } else {
        fetch_snapshot_until(&conn, requested, None, deadline, Some(sign_in))?
    };
    let daemon_behind = crate::host_setup::daemon_is_behind(&status);
    Ok(Box::new(ConnectedPayload { host_id: host.id.clone(), host, conn, status, daemon_behind, profile, snapshot, hearing }))
}

impl ArmadaApp {
    pub(super) fn reconcile_hosts(&mut self, cx: &mut Cx<Self>) {
        self.helm.check_host(&self.config.hosts);
        let changed: Vec<_> =
            self.connections.hosts.iter().filter(|(id, slot)| !self.config.hosts.iter().any(|h| h.id == **id && slot.matches(h, &self.config.user))).map(|(id, _)| id.clone()).collect();
        for id in changed {
            self.disconnect_host(&id, cx);
            self.connections.hosts.remove(&id);
        }
        for entry in &self.config.hosts {
            let slot = self.connections.hosts.entry(entry.id.clone()).or_insert_with(|| Host {
                entry: entry.clone(),
                book: Default::default(),
                helm_only: false,
                user: self.config.user.clone(),
                project: None,
                replaces: None,
                generation: 0,
                attempts: 0,
                moved: false,
                sign_in: Arc::default(),
                state: State::Queued,
            });
            slot.entry = entry.clone();
        }
        self.pump(cx);
    }

    fn pump(&mut self, cx: &mut Cx<Self>) {
        while self.connections.dialing < MAX_DIALS {
            let chosen = self.config.active_host_id.as_deref();
            let next = self
                .config
                .hosts
                .iter()
                .filter(|host| (host.is_local() || self.online) && self.connections.hosts.get(&host.id).is_some_and(|s| matches!(s.state, State::Queued)))
                .min_by_key(|host| (Some(host.id.as_str()) != chosen, !host.is_local()));
            let Some(host) = next.cloned() else { break };
            #[cfg(test)]
            transport::test_roads::may_connect(&host, "a window's connection");
            let id = host.id.clone();
            let slot = self.connections.hosts.get_mut(&id).unwrap();
            self.connections.next += 1;
            let generation = self.connections.next;
            slot.generation = generation;
            slot.state = State::Dialing;
            slot.moved = false;
            slot.sign_in = Arc::new(slot.sign_in.next(&host));
            let helm_only = self.helm.active;
            slot.helm_only = helm_only;
            slot.sign_in.background.store(helm_only || chosen != Some(id.as_str()), std::sync::atomic::Ordering::Release);
            let sign_in = slot.sign_in.clone();
            let user = slot.user.clone();
            let replaces = slot.replaces;
            let project = if self.connected_host_id.as_ref().or(self.restored_host.as_ref()) == Some(&id) { self.active_tree.clone() } else { slot.project.clone() };
            self.connections.dialing += 1;
            cx.work(move || dial(host, user, &sign_in, project, replaces, helm_only), move |done| Msg::Connected(id, generation, done));
        }
    }

    pub(super) fn dialed(&mut self, id: String, generation: u64, result: Result<Box<ConnectedPayload>, String>, cx: &mut Cx<Self>) {
        self.connections.dialing -= 1;
        self.pump(cx);
        let Some(slot) = self.connections.hosts.get_mut(&id).filter(|s| s.generation == generation && matches!(s.state, State::Dialing)) else { return };
        let active = !self.helm.active && self.config.active_host_id.as_ref() == Some(&id);
        match result {
            Ok(payload) => {
                let to = cx.messenger();
                let end = cx.messenger();
                let source = id.clone();
                let lost = id.clone();
                let heard = payload.hearing.take(
                    move |push| {
                        to.send(Msg::HostPush(source.clone(), generation, Box::new(push)));
                    },
                    move || {
                        end.send(Msg::HostLost(lost, generation));
                    },
                );
                let out = payload.hearing.take_out();
                let helm = helm::Watch::start(id.clone(), generation, payload.conn.clone(), payload.status.helm, cx.messenger());
                let mut live = Box::new(Live { helm, payload: *payload, out, present: None, ready: None, ports: None, dirty: false, unread: false });
                crate::file_manager::connected(&id, live.payload.conn.clone());
                let home = live.payload.status.home.clone();
                let probe = slot.moved;
                slot.attempts = 0;
                slot.replaces = None;
                if active {
                    for push in &heard {
                        live.remember(push);
                    }
                    slot.state = State::Live(live);
                    self.foreground(&id, Some(heard), cx);
                } else {
                    slot.state = State::Live(live);
                    for push in heard {
                        self.host_push(&id, generation, Box::new(push), cx);
                    }
                }
                if self.helm.active { cx.invalidate(); }
                self.file_managers_reached(&id, &home, cx);
                self.visit_connected(&id, cx);
                if probe {
                    self.probe_host(&id, cx);
                }
            }
            Err(why) => self.host_failed(&id, why, cx),
        }
    }

    pub(super) fn host_push(&mut self, id: &str, generation: u64, push: Box<ServerPush>, cx: &mut Cx<Self>) {
        let Some(slot) = self.connections.hosts.get_mut(id).filter(|s| s.generation == generation) else { return };
        let State::Live(live) = &mut slot.state else { return };
        live.remember(&push);
        if self.connected_host_id.as_deref() == Some(id)
            && let Some(conn) = &self.conn
        {
            self.message(Msg::Heard(Arc::downgrade(conn), push), cx);
        } else if let ServerPush::PinDraw { ask, pin } = *push {
            let owner = live.payload.snapshot.agents.iter().find(|a| a.tree_id == pin.tree_id && a.handle == pin.owner).map(|a| (a.cli, a.state.is_live()));
            let conn = live.payload.conn.clone();
            self.pin_draw_on(conn, ask, pin, owner, cx);
        } else {
            live.background(*push);
        }
    }

    fn foreground(&mut self, id: &str, first: Option<Vec<ServerPush>>, cx: &mut Cx<Self>) {
        let slot = self.connections.hosts.get_mut(id).unwrap();
        self.reconnect_try = slot.attempts;
        self.connecting = matches!(slot.state, State::Queued | State::Dialing) || (matches!(slot.state, State::Waiting(..)) && self.connected_host_id.is_some());
        self.connection_error = match &slot.state {
            State::Failed(why) | State::Waiting(_, why) => Some(why.clone()),
            _ => None,
        };
        let State::Live(live) = &mut slot.state else {
            cx.invalidate();
            return;
        };
        let heard =
            first.unwrap_or_else(|| live.present.map(|conn| ServerPush::Present { conn }).into_iter().chain(live.ready.clone().map(ServerPush::Quick)).chain(live.ports.as_deref().cloned()).collect());
        let first = std::mem::take(&mut slot.helm_only);
        let refresh = first | std::mem::take(&mut live.dirty) | std::mem::take(&mut live.unread);
        self.presence_out = live.out.clone();
        let mut snapshot = std::mem::take(&mut live.payload.snapshot);
        if first {
            // Switching to Project without a history destination, including
            // switching while the initial connection is still opening.
            snapshot.active_tree = snapshot.asked_for.take().filter(|tree| projects::is_shown(&snapshot.trees, tree, live.payload.status.projects));
        }
        let mut payload = live.payload.clone();
        payload.snapshot = snapshot;
        payload.host = slot.entry.clone();
        // A distinct weak identity for each visit rejects delayed A/B/A replies.
        // All visits share the underlying transport, runtime and RPC sequence.
        payload.conn = Arc::new((*payload.conn).clone());
        self.show_connected(payload, heard, cx);
        if refresh {
            self.refresh_live(cx);
        }
    }

    pub(super) fn leave_host(&mut self, cx: &mut Cx<Self>) {
        if let Some(slot) = self.config.active_host_id.as_ref().and_then(|id| self.connections.hosts.get(id)) {
            slot.sign_in.background.store(true, std::sync::atomic::Ordering::Release);
        }
        self.stopped_typing(cx);
        self.jobs_pane.let_go();
        self.detach_agent_pty();
        if let Some(id) = &self.connected_host_id
            && let Some(host) = self.connections.hosts.get_mut(id)
        {
            host.project = self.active_tree.clone();
            if let State::Live(live) = &mut host.state {
                live.payload.snapshot = FullSnapshot {
                    active_tree: host.project.clone(),
                    trees: std::mem::take(&mut self.trees),
                    agents: self.agents.clone(),
                    board: self.board.clone(),
                    jobs: self.jobs.clone(),
                    slots: std::mem::take(&mut self.slots),
                    locks: std::mem::take(&mut self.locks),
                    pool: std::mem::take(&mut self.pool),
                    providers: std::mem::take(&mut self.providers),
                    agy_auth: std::mem::take(&mut self.agy_auth),
                    vault: self.vault.clone(),
                    screens: std::mem::take(&mut self.screens),
                    pins: self.pins.clone(),
                    presence: std::mem::take(&mut self.presence),
                    status: self.status.take(),
                    ..Default::default()
                };
                if let Some(profile) = self.profile.take() {
                    live.payload.profile = profile;
                }
            }
        }
        self.set_active_tree(None, cx);
        // Withdraw the numbered visit before changing the connection that owns it.
        self.say_where(cx);
        self.presence_out = None;
        self.conn = None;
        self.quick_visit();
        self.place_said = None;
        self.people = Default::default();
        self.pushed = Default::default();
        self.forget_accounts(cx);
        self.ports = Default::default();
        self.typing_through_conn();
        self.close_fill_sheet();
        self.connected_host_id = None;
        self.connected_host = None;
        self.status = None;
        self.profile = None;
        self.trees.clear();
        self.other_live.clear();
        self.call_trouble = None;
        self.connection_error = None;
        self.retry_host_sync_after_connect = false;
        self.connect_generation += 1;
        self.reconnect_try = 0;
        self.connecting = false;
        self.actions_out = 0;
        self.waiting_said = false;
        if let Some(timer) = self.waiting_timer.take() {
            cx.cancel(timer);
        }
    }

    pub(super) fn select_host(&mut self, id: &str, cx: &mut Cx<Self>) -> bool {
        if self.config.active_host_id.as_deref() == Some(id) {
            return false;
        }
        self.leave_host(cx);
        self.config.active_host_id = Some(id.to_owned());
        if let Some(slot) = self.connections.hosts.get(id) {
            slot.sign_in.background.store(false, std::sync::atomic::Ordering::Release);
        }
        true
    }

    pub(super) fn connect_host(&mut self, id: &str, cx: &mut Cx<Self>) {
        if !self.config.hosts.iter().any(|h| h.id == id) {
            return;
        }
        if self.helm.active {
            self.config.active_host_id = Some(id.to_owned());
            self.reconcile_hosts(cx);
            return;
        }
        if self.new_project_host.as_deref() != Some(id) {
            self.new_project_host = None;
        }
        let switching = self.select_host(id, cx);
        if let Some(slot) = self.connections.hosts.get(id) {
            slot.sign_in.background.store(false, std::sync::atomic::Ordering::Release);
        }
        if switching {
            self.keep_settings(cx);
        }
        if !self.connections.hosts.contains_key(id) {
            self.reconcile_hosts(cx);
        }
        let slot = self.connections.hosts.get_mut(id).unwrap();
        if !switching && self.conn.is_some() && matches!(slot.state, State::Live(_)) {
            return;
        }
        self.connect_gives_keyboard = true;
        self.foreground(id, None, cx);
    }

    pub(super) fn reconnect_host(&mut self, id: &str, cx: &mut Cx<Self>) {
        if self.config.active_host_id.as_deref() == Some(id) && self.conn.is_some() {
            self.disconnect_host(id, cx);
        }
        self.queue_again(id, cx);
        self.connect_host(id, cx);
        self.pump(cx);
    }

    pub(super) fn retry_helm(&mut self, id: &str, cx: &mut Cx<Self>) {
        if let Some(host) = self.connections.hosts.get_mut(id)
            && let State::Live(live) = &mut host.state
        {
            live.helm = helm::Watch::start(id.to_owned(), host.generation, live.payload.conn.clone(), live.payload.status.helm, cx.messenger());
            host.book.failed = false;
            return;
        }
        self.retry_for_visit(id, cx);
    }

    pub(super) fn retry_for_visit(&mut self, id: &str, cx: &mut Cx<Self>) {
        self.queue_again(id, cx);
        self.pump(cx);
    }

    fn queue_again(&mut self, id: &str, cx: &mut Cx<Self>) {
        if let Some(slot) = self.connections.hosts.get_mut(id)
            && matches!(slot.state, State::Waiting(..) | State::Failed(_) | State::Disconnected)
        {
            slot.stop(cx);
            slot.attempts = 0;
            slot.state = State::Queued;
        }
    }

    pub(super) fn disconnect_host(&mut self, id: &str, cx: &mut Cx<Self>) {
        if self.config.active_host_id.as_deref() == Some(id) || self.connected_host_id.as_deref() == Some(id) {
            self.leave_host(cx);
        }
        if let Some(slot) = self.connections.hosts.get_mut(id) {
            slot.stop(cx);
            slot.sign_in = Arc::default();
            slot.attempts = 0;
            let key = format!("{}\n{}", id, slot.entry.address);
            self.left_projects.retain(|(h, _), _| h != &key);
        }
        self.helm.prune(&self.connections);
        self.file_managers_disconnected(id, cx);
        cx.invalidate();
    }

    pub(super) fn close_hosts(&mut self, cx: &mut Cx<Self>) {
        self.detach_agent_pty();
        self.jobs_pane.let_go();
        self.presence_out = None;
        self.conn = None;
        self.typing_through_conn();
        self.forget_accounts(cx);
        self.ports = Default::default();
        for (id, mut host) in self.connections.hosts.drain() {
            host.stop(cx);
            crate::file_manager::disconnected(&id);
        }
    }

    pub(super) fn lost(&mut self, id: &str, generation: u64, cx: &mut Cx<Self>) {
        if !self.connections.hosts.get(id).is_some_and(|s| s.generation == generation && matches!(s.state, State::Live(_))) {
            return;
        }
        self.host_failed(id, String::new(), cx);
        self.helm.prune(&self.connections);
    }

    fn host_failed(&mut self, id: &str, why: String, cx: &mut Cx<Self>) {
        self.visit_failed(id, cx);
        if self.helm.active { cx.invalidate(); }
        let slot = self.connections.hosts.get_mut(id).unwrap();
        let active = !self.helm.active && self.config.active_host_id.as_deref() == Some(id);
        let live = matches!(slot.state, State::Live(_));
        slot.stop(cx);
        if !live && slot.sign_in.needs_person() {
            slot.state = State::Failed(why.clone());
            if active {
                self.leave_host(cx);
                self.connection_error = Some(why);
                cx.invalidate();
            }
            self.file_managers_disconnected(id, cx);
            return;
        }
        slot.attempts = slot.attempts.saturating_add(1);
        let tries = slot.attempts;
        let generation = slot.generation;
        let timer = (self.online || slot.entry.is_local()).then(|| {
            let delay = match tries {
                1 => 300,
                n => (1000 << (n - 2).min(4)).min(15_000),
            };
            let id = id.to_owned();
            cx.after_do(Duration::from_millis(if cfg!(test) { 20 } else { delay }), move |app, cx| {
                app.message(Msg::AutoReconnect(id, generation), cx);
            })
        });
        slot.state = State::Waiting(timer, why.clone());
        if live {
            self.file_managers_reconnecting(id, cx);
        }
        if active {
            self.connection_gone(tries, Some(why), cx);
        }
    }

    pub(super) fn connection_gone(&mut self, tries: u32, why: Option<String>, cx: &mut Cx<Self>) {
        if self.conn.take().is_some() {
            self.connect_generation += 1;
            self.forget_accounts(cx);
            self.ports = Default::default();
            self.presence_out = None;
            self.place_said = None;
            self.attached_agent = None;
            self.people.gone();
            self.people_changed();
            self.typing_through_conn();
        }
        self.quick_visit();
        self.actions_out = 0;
        self.waiting_said = false;
        self.connecting = self.connected_host_id.is_some() && tries < 4;
        self.reconnect_try = tries;
        self.connection_error = why;
        cx.invalidate();
    }

    pub(super) fn retry_host(&mut self, id: &str, generation: u64, cx: &mut Cx<Self>) {
        if let Some(host) = self.connections.hosts.get_mut(id)
            && host.generation == generation
            && matches!(host.state, State::Waiting(..))
        {
            host.stop(cx);
            host.state = State::Queued;
            self.pump(cx);
        }
    }

    fn probe_host(&self, id: &str, cx: &mut Cx<Self>) {
        let host = &self.connections.hosts[id];
        let State::Live(live) = &host.state else { return };
        let (conn, id, generation, to) = (live.payload.conn.clone(), id.to_owned(), host.generation, cx.messenger());
        olo_kit::app_kit::pool::run(move || {
            if !conn.probe() {
                to.send(Msg::HostLost(id, generation));
            }
        })
        .detach();
    }

    pub(super) fn network_changed(&mut self, online: bool, cx: &mut Cx<Self>) {
        self.online = online;
        for host in self.connections.hosts.values_mut() {
            if host.entry.is_local() {
                continue;
            }
            match &mut host.state {
                State::Waiting(timer, _) => {
                    if let Some(timer) = timer.take() {
                        cx.cancel(timer);
                    }
                    if online {
                        host.state = State::Queued;
                    }
                }
                State::Dialing => host.moved = true,
                _ => {}
            }
        }
        if online {
            for host in &self.config.hosts {
                if !host.is_local() && self.connections.hosts.contains_key(&host.id) {
                    self.probe_host(&host.id, cx);
                }
            }
            self.pump(cx);
        }
    }
}
