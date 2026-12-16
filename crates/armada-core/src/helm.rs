//! The operator socket serves Helm separately from presence and terminal pushes.
//! Subscribe first. While SQLite or the network is busy, remember only what to reread.
use super::*;
use olo_armada_proto::{
    BoardSection, JobStatus, Principal, UserIdentity,
    activity::{ActivityKind, ActivityState, ActivityTarget, activity_of},
    helm::{Frame, Host, Lead, Milestone, Need, Project, Reason, State, Target},
};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

#[derive(Default)]
struct Dirty {
    all: bool,
    host: bool,
    projects: BTreeMap<String, Parts>,
}

#[derive(Default)]
struct Parts {
    changed: std::collections::BTreeSet<String>,
    agents: bool,
    board: bool,
    jobs: bool,
    pins: bool,
    activity: bool,
}

const ALL: Parts = Parts { changed: std::collections::BTreeSet::new(), agents: true, board: true, jobs: true, pins: true, activity: true };

pub(crate) struct Watch {
    dirty: Arc<Mutex<Dirty>>,
    wake: mpsc::SyncSender<()>,
}

impl Watch {
    fn change(&self, change: impl FnOnce(&mut Dirty)) {
        change(&mut self.dirty.lock().unwrap_or_else(|e| e.into_inner()));
        // One wake covers every change made before the worker takes the set.
        let _ = self.wake.try_send(());
    }

    pub(super) fn pushed(&self, push: &ServerPush) {
        match push {
            ServerPush::HostPiecesUpdated(_) | ServerPush::SlotsChanged => self.change(|d| d.host = true),
            ServerPush::TreesUpdated(_) => self.change(|d| d.all = true),
            ServerPush::ActivityRead { read, of } => self.change(|d| {
                d.host = true;
                d.all |= read >= of;
            }),
            ServerPush::AgentUpdated(a) => self.change(|d| {
                // A late push can predate the listing. Take only its ID and
                // have the worker read the current view, in database order.
                d.projects.entry(a.tree_id.clone()).or_default().changed.insert(a.agent_id.clone());
            }),
            ServerPush::AgentRemoved { tree_id, .. } => self.change(|d| {
                let p = d.projects.entry(tree_id.clone()).or_default();
                p.agents = true;
                p.jobs = true;
                p.activity = true;
            }),
            ServerPush::BoardUpdated { tree_id, .. } => self.change(|d| d.projects.entry(tree_id.clone()).or_default().board = true),
            ServerPush::PinsUpdated { tree_id, .. } | ServerPush::PinNews { tree_id, .. } => self.change(|d| d.projects.entry(tree_id.clone()).or_default().pins = true),
            ServerPush::Event(e) => {
                let jobs = matches!(e.kind, EventKind::JobStarted | EventKind::JobFinished | EventKind::JobAsking | EventKind::JobArchived);
                let activity = e.kind == EventKind::JobArchived || activity_of(e.kind, e.handle.as_deref(), &e.payload).is_some();
                if jobs || activity {
                    self.change(|d| {
                        let p = d.projects.entry(e.tree_id.clone()).or_default();
                        p.jobs |= jobs;
                        p.activity |= activity;
                    });
                }
            }
            _ => {}
        }
    }
}

impl ArmadaEngine {
    // A mark made in another window changes what this person still needs to see.
    // Never put marks, hold reasons or the person's identity in a public push.
    pub(super) fn helm_changed(&self, tree: Option<&str>) {
        for sub in self.push_subs.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if let PushSink::Helm(watch) = &sub.tx {
                watch.change(|d| match tree {
                    Some(tree) => d.projects.entry(tree.to_owned()).or_default().activity = true,
                    None => d.host = true,
                });
            }
        }
    }

    pub(crate) fn preview_socket(self: &Arc<Self>, user: UserIdentity, reader: std::io::BufReader<UnixStream>) {
        struct Subscription<'a>(&'a ArmadaEngine, u64);
        impl Drop for Subscription<'_> {
            fn drop(&mut self) {
                self.0.unsubscribe_push(self.1);
            }
        }
        let caller = CallerContext { user: Some(user), ..CallerContext::operator() };
        let _ = self.serve_helm_preview(caller, reader, |wake| {
            let id = push_sub_id();
            let sub = PushSub { id, tx: PushSink::Preview(wake), present: None, scoped_pty: true, on_full: None };
            self.push_subs.lock().unwrap_or_else(|e| e.into_inner()).push(sub);
            Ok(Subscription(self, id))
        });
    }

    pub(crate) fn serve_helm(&self, header: &str, mut out: UnixStream) {
        let Ok(user) = serde_json::from_str::<UserIdentity>(header) else { return };
        if !user.handle.is_empty() && !olo_armada_proto::presence::presents(&user.handle) {
            return;
        }
        let caller = CallerContext { user: Some(user), principal: Principal::Operator, ..Default::default() };
        let Ok(mut peer) = out.try_clone() else { return };
        let id = push_sub_id();
        let dirty = Arc::new(Mutex::new(Dirty { all: true, ..Default::default() }));
        let (wake, rx) = mpsc::sync_channel(1);
        let watch = Watch { dirty: dirty.clone(), wake };
        self.push_subs.lock().unwrap_or_else(|e| e.into_inner()).push(PushSub { id, tx: PushSink::Helm(watch), present: None, scoped_pty: true, on_full: None });
        let subs = self.push_subs.clone();
        // EOF or any input after the header closes this read-only stream, even at rest.
        let reader = std::thread::Builder::new().name("helm-peer".into()).spawn(move || {
            let _ = peer.read(&mut [0]);
            let _ = peer.shutdown(std::net::Shutdown::Both);
            subs.lock().unwrap_or_else(|e| e.into_inner()).retain(|sub| sub.id != id);
        });
        let mut listing = Listing::default();
        if reader.is_ok() {
            loop {
                let change = std::mem::take(&mut *dirty.lock().unwrap_or_else(|e| e.into_inner()));
                let Ok(frame) = listing.update(self, &caller, change) else { break };
                if let Some(frame) = frame {
                    let Ok(mut bytes) = serde_json::to_vec(&frame) else { break };
                    bytes.push(b'\n');
                    if bytes.len() > olo_armada_proto::helm::MAX_FRAME || out.write_all(&bytes).is_err() {
                        break;
                    }
                }
                if rx.recv().is_err() {
                    break;
                }
            }
        }
        let _ = out.shutdown(std::net::Shutdown::Both);
        if let Ok(handle) = reader {
            let _ = handle.join();
        }
        self.unsubscribe_push(id);
    }
}

#[derive(Default)]
struct Listing {
    next: u64,
    host: Option<Host>,
    projects: BTreeMap<String, Row>,
}

#[derive(Default)]
struct Row {
    project: Project,
    members: BTreeMap<String, Member>,
    board: Vec<Need>,
    pins: Vec<Need>,
    jobs: Vec<Need>,
    activity: Vec<Need>,
}

impl Listing {
    fn update(&mut self, engine: &ArmadaEngine, caller: &CallerContext, mut dirty: Dirty) -> Result<Option<Frame>, ()> {
        let mut frame = Frame { epoch: engine.helm_epoch.clone(), cursor: self.next, host: None, projects: Vec::new(), removed: Vec::new() };
        if dirty.host || dirty.all {
            let pieces = engine.host_sync.snapshot().unwrap_or_default();
            let host = Host {
                build: engine.jobs.list_slots().into_iter().find(|s| s.name == "build").map(|s| (s.held_by.len(), s.capacity)),
                release: pieces.daemon_release,
                pending: pieces.pending_updates.iter().map(|p| p.name.clone()).collect(),
                blocked: pieces.pending_updates.iter().filter(|p| p.failed || p.needs_app || !p.held_by.is_empty()).map(|p| p.name.clone()).collect(),
                hold_until: engine.db.get_meta("upgrade_hold_until").map_err(|_| ())?.and_then(|s| s.parse().ok()),
                hold_reason: engine.db.get_meta("upgrade_hold_reason").map_err(|_| ())?.map(|s| excerpt(&s)),
                reading: engine.db.activity_filling().is_some(),
            };
            if self.host.as_ref() != Some(&host) {
                self.host = Some(host.clone());
                frame.host = Some(host);
            }
        }
        if dirty.all {
            let trees = engine.db.list_trees().map_err(|_| ())?;
            dirty.projects = trees.into_iter().map(|t| (t.tree_id, ALL)).collect();
            self.projects.retain(|tree, _| {
                if dirty.projects.contains_key(tree) {
                    return true;
                }
                frame.removed.push(tree.clone());
                false
            });
        }
        for (tree, parts) in dirty.projects {
            if !dirty.all && !self.projects.contains_key(&tree) {
                continue;
            }
            let row = self.projects.entry(tree.clone()).or_default();
            let old = row.project.clone();
            row.refresh(engine, caller, &tree, parts)?;
            if row.project != old {
                frame.projects.push(row.project.clone());
            }
        }
        if frame.host.is_none() && frame.projects.is_empty() && frame.removed.is_empty() {
            return Ok(None);
        }
        self.next += 1;
        Ok(Some(frame))
    }
}

fn excerpt(text: &str) -> String {
    redact_text(text, false).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(180).collect()
}

impl Row {
    fn refresh(&mut self, e: &ArmadaEngine, caller: &CallerContext, tree: &str, parts: Parts) -> Result<(), ()> {
        let row = &mut self.project;
        let mut full = parts.agents;
        if !full {
            for id in &parts.changed {
                let Some(member) = self.members.get_mut(id) else {
                    full = true;
                    break;
                };
                let Ok(agent) = e.db.get_agent_by_id(id) else {
                    full = true;
                    break;
                };
                let current = e.view_of(&agent);
                if current.handle != member.lead.handle || current.tree_id != tree {
                    full = true;
                    break;
                }
                *member = Member::from_view(&current, member.need.as_ref());
            }
        }
        if full {
            let manifest = e.db.get_tree(tree).map_err(|_| ())?;
            let agents = e.db.list_stored_agents(Some(tree)).map_err(|_| ())?;
            let lead = access::lead_of(&manifest, &agents);
            row.tree = tree.to_owned();
            row.name = manifest.name;
            row.handles = agents.iter().map(|a| a.manifest.handle.clone()).collect();
            self.members = agents
                .iter()
                .map(|a| {
                    let previous = self.members.get(&a.agent_id).and_then(|m| m.need.as_ref());
                    (a.agent_id.clone(), Member::from_view(&e.view_of(a), previous))
                })
                .collect();
            row.lead = lead.and_then(|l| self.members.get(&l.agent_id)).map(|m| m.lead.clone());
        }
        if full || !parts.changed.is_empty() {
            if let Some(lead) = &mut row.lead {
                lead.clone_from(&self.members[&lead.id].lead);
                lead.spawn = e.ptys.get(tree, &lead.handle).filter(|pty| pty.is_alive() && !pty.personal && pty.job.is_none() && lead.run.as_ref() == Some(&pty.pty_id)).map(|pty| pty.run);
            }
            (row.working, row.idle, row.blocked, row.stopped) = (0, 0, 0, 0);
            for member in self.members.values() {
                match member.lead.state {
                    State::Blocked => row.blocked += 1,
                    State::Idle | State::Paused => row.idle += 1,
                    State::Stopped => row.stopped += 1,
                    _ => row.working += 1,
                }
            }
        }
        if parts.board {
            let entries = e.db.list_board(tree).map_err(|_| ())?;
            row.highlight = entries.iter().find(|b| b.section == BoardSection::Doing).or_else(|| entries.first()).map(|b| excerpt(&b.text)).unwrap_or_default();
            self.board = entries
                .into_iter()
                .filter(|b| b.section == BoardSection::DecisionsForOwner)
                .map(|b| Need { at: b.updated_at, by: b.owner, text: excerpt(&b.text), target: Target::Decision { id: b.id } })
                .collect();
        }
        if parts.pins {
            self.pins =
                e.db.list_pins(tree)
                    .map_err(|_| ())?
                    .into_iter()
                    .filter(|p| p.wants_person())
                    .map(|p| {
                        let why = p.attention.as_ref().map(|a| a.why.as_str()).or_else(|| p.waits.as_ref()?.asked.as_deref()).unwrap_or(&p.title);
                        Need {
                            at: p.attention.as_ref().map(|a| a.since).or(p.asked_at).unwrap_or(p.created_at),
                            by: Some(p.owner),
                            text: excerpt(why),
                            target: Target::Pin { name: p.name, created: p.created_at },
                        }
                    })
                    .collect();
        }
        if parts.jobs {
            // A fresh subscription can replace one on the same connection
            // in a single window update. Even its first page must be new.
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            row.history = Some(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
            let jobs = e.db.list_jobs(tree, olo_armada_proto::JobsListed::NotArchived).map_err(|_| ())?;
            row.jobs = jobs.iter().filter(|j| j.status == JobStatus::Running).count();
            self.jobs = jobs
                .into_iter()
                .filter(|j| j.status == JobStatus::Running && j.asking)
                .map(|j| Need { at: j.started_at.unwrap_or(j.created_at), by: j.requested_by, text: excerpt(&j.name), target: Target::Job { id: j.job_id, failed: false } })
                .collect();
        }
        if parts.activity || full {
            self.read_activity(e, caller, tree)?;
        }
        let row = &mut self.project;
        row.requests.clear();
        row.requests.extend(self.members.values().filter_map(|m| m.need.clone()));
        for part in [&self.jobs, &self.board, &self.pins, &self.activity] {
            row.requests.extend_from_slice(part);
        }
        Ok(())
    }

    fn read_activity(&mut self, e: &ArmadaEngine, caller: &CallerContext, tree: &str) -> Result<(), ()> {
        use olo_armada_proto::activity::ActivityWording as W;
        self.activity.clear();
        self.project.latest = None;
        let mut before = None;
        loop {
            // Ask the same reader as Activity, with this person's marks. Never
            // acknowledge an item, and never forward a detail or an event payload.
            let page = Request::ActivityList {
                tree_id: tree.to_owned(),
                kinds: if before.is_none() { vec![] } else { vec![ActivityKind::WantsYou, ActivityKind::Job] },
                archived: false,
                before_seq: before,
                limit: 100,
                news_after: None,
                sort: None,
                skip: 0,
            };
            let Ok(ResponseData::Activity(page)) = activity::request(e, &access::Who::Person, caller, page) else { return Err(()) };
            let Some(last) = page.items.last() else { break };
            if before.is_some_and(|old| old <= last.seq) {
                return Err(());
            }
            before = Some(last.seq);
            for item in page.items {
                let words = item.wording.as_deref();
                // Exclude private messages, account details and terminal excerpts.
                // Use the milestone's own time, never an agent's last sample.
                if self.project.latest.is_none() {
                    use olo_armada_proto::helm::What;
                    let milestone = match words {
                        Some(W::PinAdded { title } | W::PinTransferred { title, .. }) => Some((What::Pinned, title)),
                        Some(W::PinRemoved { title }) => Some((What::Unpinned, title)),
                        Some(W::DecisionAsked { text }) => Some((What::Decision, text)),
                        Some(W::Board { text, .. }) => Some((What::Board, text)),
                        Some(W::Started { handle }) => Some((What::Started, handle)),
                        Some(W::Stopped { handle }) => Some((What::Stopped, handle)),
                        Some(W::Resumed { handle }) => Some((What::Resumed, handle)),
                        Some(W::MadeLead { handle, .. }) => Some((What::Lead, handle)),
                        Some(W::RenamedProject { to, .. }) => Some((What::Renamed, to)),
                        Some(W::JobResult { name, status, .. }) => Some((
                            match status {
                                JobStatus::Succeeded => What::Passed,
                                JobStatus::Cancelled => What::Cancelled,
                                _ => What::Failed,
                            },
                            name,
                        )),
                        Some(W::HostUpdated { target, .. }) => Some((What::Updated, target)),
                        Some(W::FileSent { name, .. }) => Some((What::Sent, name)),
                        _ => None,
                    };
                    let detail = milestone.map(|(what, object)| (what, excerpt(object))).or_else(|| match words {
                        Some(W::Exited { code }) => Some((What::Exited, code.to_string())),
                        _ => None,
                    });
                    if let Some((what, text)) = detail {
                        self.project.latest = Some(Milestone { seq: item.seq, at: item.at_ms, what, by: item.by.clone().unwrap_or_default(), text });
                    }
                }
                if item.seen || item.archived || item.state != ActivityState::Open {
                    continue;
                }
                // Approvals, questions, decisions and pins come from current state
                // above. A historical request cannot revive a cancelled prompt.
                let (target, text) = match (&item.target, words) {
                    (ActivityTarget::Job { job_id }, Some(W::JobResult { status: JobStatus::Failed, name, .. })) => (Target::Job { id: job_id.clone(), failed: true }, excerpt(name)),
                    (ActivityTarget::Approval { .. } | ActivityTarget::Question { .. } | ActivityTarget::Decision { .. } | ActivityTarget::Pin { .. }, _) => continue,
                    (ActivityTarget::HostUpdate, _) => continue,
                    (ActivityTarget::Conversation { handle }, _) if item.kind == ActivityKind::WantsYou => {
                        if self.members.values().any(|m| m.lead.handle == *handle && matches!(m.need.as_ref().map(|n| &n.target), Some(Target::Agent { reason: Reason::Conversation, .. }))) {
                            continue;
                        }
                        (Target::Activity { seq: item.seq }, excerpt(handle))
                    }
                    (ActivityTarget::Agent { handle }, _) if self.members.values().any(|m| m.need.is_some() && m.lead.handle == *handle) => continue,
                    _ if item.kind == ActivityKind::WantsYou => (Target::Activity { seq: item.seq }, String::new()),
                    _ => continue,
                };
                self.activity.push(Need { at: item.at_ms, by: item.by, text, target });
            }
            if !page.more || page.unseen_here == 0 {
                break;
            }
        }
        Ok(())
    }
}

// Keep only the fields that can reach a project row. In particular,
// a watch never keeps a copy of an agent's last message or account.
struct Member {
    lead: Lead,
    need: Option<Need>,
}

impl Member {
    fn from_view(view: &AgentView, previous: Option<&Need>) -> Self {
        let mut need = need_from_agent(view);
        let state = if let Some(n) = &mut need {
            if let Some(same) = previous.filter(|was| was.target == n.target) {
                n.at = same.at;
            }
            State::Blocked
        } else {
            match view.state {
                AgentState::Starting => State::Starting,
                AgentState::Draining { .. } => State::Draining,
                AgentState::Idle => State::Idle,
                AgentState::Paused { .. } => State::Paused,
                AgentState::Unknown { .. } => State::Unknown,
                _ if !view.state.is_live() => State::Stopped,
                _ => State::Working,
            }
        };
        let lead = Lead { id: view.agent_id.clone(), handle: view.handle.clone(), run: view.pty_id.clone(), spawn: None, state, note: view.status_note.as_deref().map(excerpt).unwrap_or_default() };
        Self { lead, need }
    }
}

fn need_from_agent(view: &AgentView) -> Option<Need> {
    use AgentState::*;
    let mut at = view.updated_at;
    let mut text = String::new();
    let reason = if view.cut_off.is_some() {
        Reason::CutOff
    } else {
        match &view.state {
            Exited { code } if !matches!(code, 0 | 130 | 143) && view.cli != CliKind::Command => Reason::Exit(*code),
            _ if !view.needs_someone() => return None,
            WaitingApproval(b) => {
                at = b.raised_at;
                text = excerpt(b.tool.as_deref().unwrap_or(&b.summary));
                Reason::Approval(b.approval_id.clone())
            }
            WaitingQuestion(q) | QueuedQuestion(q) => {
                at = q.raised_at;
                text = excerpt(&q.prompt);
                Reason::Question(q.question_id.clone())
            }
            SlowResponseMenu { raised_at, .. } => {
                at = *raised_at;
                Reason::Choice
            }
            AuthExpired { .. } => Reason::SignIn,
            QuotaExhausted { reset_at, .. } => Reason::Quota(*reset_at),
            ContentFiltered { .. } => Reason::Filter,
            ResumeMismatch { .. } => Reason::Conversation,
            _ => return None,
        }
    };
    Some(Need { at, by: Some(view.handle.clone()), text, target: Target::Agent { id: view.agent_id.clone(), run: view.pty_id.clone(), reason } })
}
