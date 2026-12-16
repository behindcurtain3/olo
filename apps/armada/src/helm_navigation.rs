//! Resolve a Helm row as one visit. A new lead with the same handle or
//! another request in the same terminal must never inherit the click.
use super::*;
use crate::helm::{Key, Link, ViewState};
use olo_armada_proto::helm::{Reason, Target};

impl ArmadaApp {
    pub(crate) fn switch_helm(&mut self, on: bool, cx: &mut Cx<Self>) {
        if self.navigation_blocked() || on == self.helm.active {
            return;
        }
        self.note_place(cx, true);
        self.navigation.cancel_visit();
        if on {
            let view = self.navigation.other_mode.as_ref().filter(|p| self.available(p)).and_then(|p| p.helm.clone()).unwrap_or_else(|| self.helm.saved(cx));
            self.enter_helm(view, cx);
            self.remember_helm(cx, true);
        } else {
            // Choosing Project is a new visit. Keep Back pointing at Helm.
            if let Some(mut h) = self.navigation.visits.clone()
                && let Some(project) = self.navigation.other_mode.iter().chain(h.places().0[..h.places().1].iter().rev()).find(|p| p.helm.is_none() && self.available(p)).cloned()
            {
                h.visit(project);
                self.prepare(Pending { visits: h, by: 0 }, cx);
            } else {
                self.navigation.leaving_mode(true);
                self.helm.active = false;
                if let Some(id) = self.config.active_host_id.clone() {
                    self.connect_host(&id, cx);
                }
                cx.invalidate();
            }
        }
    }

    pub(super) fn enter_helm(&mut self, view: ViewState, cx: &mut Cx<Self>) {
        self.navigation.leaving_mode(false);
        self.close_picker(cx);
        self.selected_files = None;
        self.navigation.restoring = false;
        self.leave_host(cx);
        self.elevation_timer(None, cx);
        self.helm.restore(view, &self.config.hosts, cx);
    }

    pub(crate) fn restore_helm(&mut self, cx: &mut Cx<Self>) {
        if self.navigation.restoring
            && let Some(p) = self.navigation.visits.as_ref().map(History::here)
            && p.to.account == self.config.user.handle
            && let Some(view) = p.helm.clone()
        {
            self.navigation.restoring = false;
            self.helm.restore(view, &self.config.hosts, cx);
        }
    }

    pub(super) fn remember_helm(&mut self, cx: &Cx<Self>, leaving: bool) {
        let same = self.navigation.visits.as_ref().is_some_and(|v| v.here().helm.is_some() && v.here().to.account == self.config.user.handle);
        if same && !leaving {
            return;
        }
        let mut p = self.here(
            Destination {
                host: String::new(),
                address: String::new(),
                socket: None,
                account: self.config.user.handle.clone(),
                tree: None,
                agent: None,
                tab: MainTab::Agent,
                status: None,
                pin: None,
                job: None,
                activity: None,
            },
            cx,
        );
        p.helm = Some(self.helm.saved(cx));
        match &mut self.navigation.visits {
            Some(h) if same => h.update(p),
            Some(h) => h.visit(p),
            None => self.navigation.visits = Some(History::new(p)),
        }
    }

    pub(crate) fn jump_from_helm(&mut self, key: Key, cx: &mut Cx<Self>) {
        if self.navigation_blocked() || !self.still_in_helm(&key) {
            return;
        }
        self.note_place(cx, true);
        let Some(mut visits) = self.navigation.visits.clone() else { return };
        let Some(host) = self.config.hosts.iter().find(|h| h.id == key.host) else { return };
        let mut d = Destination {
            host: key.host.clone(),
            address: host.address.clone(),
            socket: host.socket_path.clone(),
            account: self.config.user.handle.clone(),
            tree: Some(key.tree.clone()),
            agent: None,
            tab: MainTab::Agent,
            status: None,
            pin: None,
            job: None,
            activity: None,
        };
        let mut entries = Vec::new();
        match &key.link {
            Link::Project(Some(id)) => d.agent = Some(id.clone()),
            Link::Project(None) => {
                d.tab = MainTab::Board;
                d.status = Some(BoardView::List.index());
            }
            Link::Run(id) => {
                d.tab = MainTab::Board;
                d.status = Some(BoardView::Jobs.index());
                d.job = Some(id.clone());
            }
            Link::Request(target) => match target {
                Target::Agent { id, reason, .. } => {
                    d.agent = Some(id.clone());
                    if matches!(reason, Reason::SignIn) {
                        d.tab = MainTab::TokenPool;
                    }
                }
                Target::Pin { name, created } => {
                    d.tab = MainTab::Pins;
                    d.pin = Some((name.clone(), *created));
                }
                Target::Decision { id } => {
                    d.tab = MainTab::Board;
                    d.status = Some(BoardView::List.index());
                    entries.push(id.clone());
                }
                Target::Job { id, .. } => {
                    d.tab = MainTab::Board;
                    d.status = Some(BoardView::Jobs.index());
                    d.job = Some(id.clone());
                }
                Target::Activity { seq } => {
                    d.tab = MainTab::Activity;
                    d.activity = Some(*seq);
                }
            },
            _ => return,
        }
        visits.visit(Place {
            to: d,
            source: Some(key),
            helm: None,
            search: String::new(),
            stopped: true,
            folds: Vec::new(),
            entries,
            job_filter: String::new(),
            activity_filter: Filter::All,
            screen_filter: String::new(),
            focus: Focus::Page,
            anchor: None,
            pin_offset: None,
        });
        self.prepare(Pending { visits, by: 0 }, cx);
    }

    pub(super) fn confirm_jump(&self, key: &Key, snap: Option<&FullSnapshot>, job: Option<&JobRecord>) -> bool {
        let Some(s) = snap.filter(|_| self.still_in_helm(key)) else { return false };
        match &key.link {
            Link::Project(id) => {
                let Some(tree) = s.trees.iter().find(|t| t.tree_id == key.tree) else { return false };
                match (&tree.lead, id) {
                    (Some(handle), Some(id)) => s.agents.iter().any(|a| a.agent_id == *id && a.handle == *handle),
                    (None, None) => true,
                    _ => false,
                }
            }
            Link::Run(id) => job.is_some_and(|j| j.job_id == *id && j.tree_id == key.tree),
            Link::Request(t) => match t {
                Target::Decision { id } => s.board.iter().any(|e| e.id == *id && e.section == BoardSection::DecisionsForOwner),
                Target::Pin { name, created } => s.pins.iter().any(|p| p.name == *name && p.created_at == *created && p.wants_person()),
                Target::Activity { .. } => true, // visit_page found the exact sequence.
                Target::Job { id, failed } => job.is_some_and(|j| j.job_id == *id && if *failed { j.status == JobStatus::Failed } else { j.status == JobStatus::Running && j.asking }),
                Target::Agent { id, run, reason } => s.agents.iter().any(|a| {
                    if a.agent_id != *id || a.pty_id != *run {
                        return false;
                    }
                    match (reason, &a.state) {
                        (Reason::Exit(code), AgentState::Exited { code: now }) => code == now,
                        (Reason::CutOff, _) => a.cut_off.is_some(),
                        _ if !a.needs_someone() => false,
                        (Reason::Approval(id), AgentState::WaitingApproval(b)) => id == &b.approval_id,
                        (Reason::Question(id), AgentState::WaitingQuestion(q) | AgentState::QueuedQuestion(q)) => id == &q.question_id,
                        (Reason::SignIn, AgentState::AuthExpired { .. })
                        | (Reason::Filter, AgentState::ContentFiltered { .. })
                        | (Reason::Conversation, AgentState::ResumeMismatch { .. })
                        | (Reason::Choice, AgentState::SlowResponseMenu { .. })
                        | (Reason::Quota(_), AgentState::QuotaExhausted { .. }) => true,
                        _ => false,
                    }
                }),
            },
            _ => false,
        }
    }
}
