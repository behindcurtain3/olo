//! Only the operator can ask for the host's account list. The daemon
//! reads the pool's directory and saved measurements without starting
//! a check or sending a notice to a project.
use super::{
    ArmadaEngine,
    account_admission::account_pool::{FRESH, bucket},
};
use crate::{
    db::{
        StoredAgent,
        handoff::{Change, Decision},
        quota::{self, Clock, Display},
    },
    pool::{PROGRAMS, managed::Directory},
};
use olo_armada_proto::{AccountReason, AuthLevel, CallerContext, CliKind, JobRecord, Principal, ResponseData, provider_accounts::*};
use std::collections::HashSet;

impl ArmadaEngine {
    pub(super) fn provider_accounts(&self, caller: &CallerContext, command: Command) -> Result<ResponseData, (String, String)> {
        if caller.principal != Principal::Operator || !caller.user.as_ref().is_some_and(|u| matches!(u.auth_level, AuthLevel::VerifiedKey { .. } | AuthLevel::LocalPeer { .. })) {
            return Err(("denied".into(), "Only a verified operator can manage accounts.".into()));
        }
        let revision = command.revision();
        if revision != REVISION || !self.takes_account_runs() {
            return Err(("unsupported".into(), "This daemon does not support this Account Pool request.".into()));
        }
        if !matches!(command, Command::List { .. }) {
            let engine = self.self_weak.lock().unwrap_or_else(|e| e.into_inner()).upgrade().ok_or_else(unavailable)?;
            return engine.operator_command(caller.user.as_ref().unwrap(), command).map_err(refusal);
        }
        let unavailable = |_| ("unavailable".into(), "Armada could not count the affected work.".into());
        let agents = self.db.list_stored_agents(None).map_err(unavailable)?;
        let jobs = self.db.list_unfinished_jobs().map_err(unavailable)?;
        let holds = self.provider_holds();
        let now = self.clock_ms();
        let clock = Clock { now, since: now.saturating_sub(FRESH) };
        let programs = PROGRAMS
            .into_iter()
            .map(|cli| {
                let reason = holds.iter().find(|h| h.programs.contains(&cli)).map(|h| h.reason);
                self.program_status(cli, reason, &agents, &jobs, clock)
            })
            .collect();
        Ok(ResponseData::ProviderAccounts(Snapshot { revision, programs }))
    }

    fn program_status(&self, cli: CliKind, hold: Option<AccountReason>, agents: &[StoredAgent], jobs: &[JobRecord], clock: Clock) -> Program {
        let mut counts = Counts::default();
        let mut projects = HashSet::new();
        let mut buckets = Vec::new();
        for agent in agents.iter().filter(|a| a.manifest.cli == cli) {
            let m = &agent.manifest;
            projects.insert(&m.tree_id);
            counts.jobs += jobs.iter().filter(|j| j.tree_id == m.tree_id && j.requested_by.as_ref() == Some(&m.handle)).count();
            if self.ptys.get(&m.tree_id, &m.handle).is_some_and(|p| p.is_alive() && !p.personal) {
                counts.runs += 1;
                if let Some(name) = bucket(agent)
                    && !buckets.contains(&name)
                {
                    buckets.push(name);
                }
            }
        }
        counts.projects = projects.len();
        let live = counts.runs > 0;
        let mut row = Program {
            cli,
            counts,
            waiting: Vec::new(),
            refresh_after_ms: None,
            mode: None,
            phase: Phase::Ready,
            generation: None,
            change_id: None,
            next_account: None,
            wake: None,
            expected_reset: None,
            reason: None,
            fault: false,
            actions: vec![],
            accounts: vec![],
        };
        if self.changing_mode(cli) {
            row.phase = Phase::Switching;
            row.reason = Some(Reason::ModeChange);
            let Ok(plan) = self.pending_mode(cli) else { return blocked(row, Reason::Unverified) };
            row.change_id = Some(plan.operation.clone());
            row.generation = Some(plan.generation);
            let Ok(wait) = self.mode_wait(&plan) else { return blocked(row, Reason::Unverified) };
            if let Some((offer, at)) = wait {
                let Ok(names) = mode_names(&plan, &offer) else { return blocked(row, Reason::Unverified) };
                row.waiting = names;
                row.counts.runs = plan.affected.iter().filter(|r| r.terminal.is_some()).count();
                row.counts.missing = row.waiting.len();
                row.counts.paused = row.counts.runs.saturating_sub(row.counts.missing);
                row.phase = Phase::Pausing;
                if at <= clock.now {
                    row.actions.push(Action::StopNow);
                } else {
                    refresh_at(&mut row, clock, at);
                }
            }
            row.actions.push(Action::Retry);
            return row;
        }
        // The worker can still be waiting for a personal client to close
        // before it is safe to write the mode intent.
        if self.ownership.controls.modes.lock().unwrap().contains_key(&cli) {
            row.phase = Phase::Switching;
            row.reason = Some(Reason::ModeChange);
            return row;
        }
        match hold {
            None => {
                row.mode = Some(if self.pool.serves(cli) { Mode::TokenPool } else { Mode::Direct });
                row.actions.push(Action::Mode);
                return row;
            }
            Some(AccountReason::Managed) => row.mode = Some(Mode::AccountPool),
            Some(reason) => return blocked(row, Reason::Ownership(reason)),
        }
        let Ok(change) = Change::snapshot(&self.db, cli) else { return blocked(row, Reason::Unverified) };
        if let Some(change) = &change {
            row.change_id = Some(change.id().to_owned());
            row.generation = Some(change.owner().generation);
            row.wake = change.progress().and_then(|p| p.wake);
            row.expected_reset = change.expected_reset();
            if change.counts(&mut row.counts) {
                return blocked(row, Reason::Repair);
            }
            if self.account_save_failed(cli) {
                return blocked(row, Reason::SaveFailed);
            }
            let Ok(decision) = change.decision(&self.db, clock.now) else { return blocked(row, Reason::Unverified) };
            row.phase = match decision {
                _ if change.installed() => Phase::Starting,
                _ if change.settled() && change.progress().is_some_and(|p| p.switch.is_some()) => Phase::Switching,
                _ if change.settled() => {
                    row.reason = Some(Reason::WaitingForQuota);
                    row.actions.extend([Action::Add, Action::Change]);
                    Phase::Blocked
                }
                Decision::Wait | Decision::Offer(_) => {
                    for (tree, id) in change.missing_agents() {
                        let Some(agent) = agents.iter().find(|a| a.agent_id == id && a.manifest.tree_id == tree && a.manifest.cli == cli) else {
                            return blocked(row, Reason::Unverified);
                        };
                        row.waiting.push(Waiting { tree: tree.into(), handle: agent.manifest.handle.clone() });
                    }
                    if matches!(decision, Decision::Offer(_)) {
                        row.actions.push(Action::StopNow);
                    } else {
                        refresh_at(&mut row, clock, change.offer_at());
                    }
                    Phase::Pausing
                }
                Decision::Stop if row.counts.stopped > row.counts.saved => Phase::Syncing,
                Decision::Stop => Phase::Stopping,
            };
        } else {
            row.actions.extend([Action::Mode, Action::Add, Action::Change]);
        }
        let signing_in = self.sign_ins.active(cli);
        if signing_in {
            row.phase = Phase::SigningIn;
            row.actions = vec![Action::Add];
        }
        let Ok(directory) = self.pool.directory(cli) else {
            // During publication the pool deliberately refuses directory reads.
            if matches!(row.phase, Phase::Switching) {
                return row;
            }
            return blocked(row, Reason::Unverified);
        };
        let active =
            directory.accounts.iter().find(|a| Some(&a.id) == directory.active.as_ref()).map(|a| quota::Account { program: cli, id: &a.id, generation: directory.generation, sign_in: a.sign_in });
        if !self.account_worker_matches(cli, change.as_ref().map(Change::owner).or(active), change.is_some()) {
            return blocked(row, Reason::Unverified);
        }
        if let Some(change) = &change {
            let owner = change.owner();
            if active.is_none_or(|a| a.id != owner.id || a.generation != owner.generation || a.sign_in != owner.sign_in) {
                // The pool can finish before the daemon saves its receipt.
                // Keep the recorded generation until the worker reconciles it.
                if matches!(row.phase, Phase::Switching)
                    && let Some(switch) = change.progress().and_then(|p| p.switch.as_ref())
                    && owner.generation.checked_add(1) == Some(directory.generation)
                    && owner.id == switch.from.id
                    && owner.sign_in == switch.from.sign_in
                    && directory.active.as_ref() == Some(&switch.to.id)
                    && [&switch.from, &switch.to].into_iter().all(|v| directory.accounts.iter().any(|a| &a.version() == v))
                {
                    row.next_account = Some(switch.to.id.clone());
                    return row;
                }
                return blocked(row, Reason::Unverified);
            }
        }
        row.generation = Some(directory.generation);
        if directory.accounts.is_empty() && !signing_in {
            row.phase = Phase::Blocked;
            row.reason = Some(Reason::NoAccount);
            row.actions = vec![Action::Add, Action::Mode];
        }
        if let Some(change) = &change {
            row.next_account = next_account(change, &directory);
            if let Some(at) = row.wake {
                refresh_at(&mut row, clock, at);
            }
        }
        let active = live.then_some(buckets.as_slice());
        let mut required = buckets.clone();
        if let Some(change) = &change {
            for (run, _) in change.interrupted() {
                if let Some(name) = agents.iter().find(|a| a.agent_id == run.agent).and_then(bucket)
                    && !required.contains(&name)
                {
                    required.push(name);
                }
            }
        }
        if required.is_empty() {
            match cli {
                CliKind::Codex => required.push("codex"),
                CliKind::Claude => required.push("account"),
                _ => {}
            }
        }
        for entry in directory.accounts {
            let current = directory.active.as_ref() == Some(&entry.id);
            let version = entry.version();
            let owner = quota::Account { program: cli, id: &entry.id, generation: directory.generation, sign_in: entry.sign_in };
            let Ok(view) = owner.readings(&self.db, clock, if current { active } else { None }, &required) else {
                return blocked(row, Reason::Unverified);
            };
            let reading = match view.display {
                Display::Unavailable => Reading::Unavailable,
                Display::Conflict(_) => Reading::Conflict,
                Display::LastSession(_) => Reading::LastSession,
                Display::Current(_) => Reading::Current,
            };
            let eligibility = if entry.disabled {
                Eligibility::Disabled
            } else if change.as_ref().is_some_and(|c| c.rejected(&version)) {
                Eligibility::Rejected
            } else if current {
                Eligibility::Active
            } else if change.as_ref().and_then(|c| c.due_for(&version)).is_some_and(|at| at > clock.now) || view.candidates.iter().any(|s| s.remaining <= 5.) {
                Eligibility::Limited
            } else if !required.is_empty() && required.iter().all(|&b| view.candidates.iter().any(|s| s.bucket == b)) {
                Eligibility::Ready
            } else {
                Eligibility::Check
            };
            // A standby keeps its last reading, but the candidate it
            // qualified on can expire before that window resets.
            for sample in view.windows.iter().chain(&view.candidates) {
                if let Some(at) = sample.reset {
                    refresh_at(&mut row, clock, at);
                }
            }
            for sample in view.candidates.iter().chain(view.windows.iter().filter(|_| current && live)) {
                refresh_at(&mut row, clock, sample.observed.saturating_add(FRESH + 1));
            }
            row.accounts.push(Account {
                id: entry.id,
                label: entry.label,
                active: current,
                disabled: entry.disabled,
                sign_in: entry.sign_in,
                revision: entry.revision,
                eligibility,
                reading,
                windows: view.windows.into_iter().map(window).collect(),
            });
        }
        row
    }
}

fn refresh_at(row: &mut Program, clock: Clock, at: i64) {
    if at > clock.now {
        let delay = at.abs_diff(clock.now);
        row.refresh_after_ms = Some(row.refresh_after_ms.map_or(delay, |earlier| earlier.min(delay)));
    }
}

fn mode_names(plan: &Plan, offer: &ModeStop) -> Attempt<Vec<Waiting>> {
    offer.missing.iter().map(|id| {
        let row = plan.affected.iter().find(|r| r.agent == *id && r.terminal.is_some()).ok_or(State::Conflict)?;
        Ok(Waiting { tree: row.tree.clone(), handle: row.handle.clone() })
    }).collect()
}

fn next_account(change: &Change, directory: &Directory) -> Option<String> {
    let progress = change.progress()?;
    if change.installed() {
        return None;
    }
    if let Some(switch) = &progress.switch {
        return Some(switch.to.id.clone());
    }
    if let Some((v, _)) = &progress.requested {
        return Some(v.id.clone());
    }
    let wake = progress.wake?;
    directory.accounts.iter().find(|a| !a.disabled && !change.rejected(&a.version()) && change.due_for(&a.version()) == Some(wake)).map(|a| a.id.clone())
}

fn blocked(mut row: Program, reason: Reason) -> Program {
    row.fault = true;
    row.phase = Phase::Blocked;
    row.reason = Some(reason);
    row.accounts.clear();
    row.actions = vec![Action::Retry];
    row
}

fn window(sample: quota::Sample) -> Window {
    let source = match sample.source {
        quota::Source::Rollout => Source::Rollout,
        quota::Source::Footer => Source::Footer,
        quota::Source::Status => Source::Status,
        quota::Source::Transcript => Source::Transcript,
        quota::Source::StopFailure => Source::StopFailure,
        quota::Source::Screen => Source::Screen,
        quota::Source::Native => Source::Native,
    };
    let period = match sample.period {
        quota::Period::FiveHours => Period::FiveHours,
        quota::Period::Week => Period::Week,
        quota::Period::Model => Period::Model,
        quota::Period::Account => Period::Account,
    };
    Window { source, period, bucket: sample.bucket, remaining: sample.remaining, observed: sample.observed, reset: sample.reset }
}

use super::account_mode::{self, ModeStop, Plan};
use crate::{
    db::handoff::{Offer, Run},
    pool::managed::{Cancel, State, Version},
};
use olo_armada_proto::{UserIdentity, activity::AccountStep};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender},
    },
};

type Attempt<T> = Result<T, State>;

fn unavailable() -> (String, String) {
    ("unavailable".into(), "Armada is shutting down.".into())
}

fn refusal(state: State) -> (String, String) {
    let (code, text) = match state {
        State::Busy | State::Waiting => ("busy", "Another operation still owns this program. Check its progress before retrying."),
        State::Incomplete | State::Override => ("incomplete", "Resolve the listed conflicts and check the required sign-ins before continuing."),
        State::Retry => ("retry", "Armada could not verify the pool reply. Refresh the account list before retrying."),
        _ => ("changed", "Armada could not verify this operation. Preview the change again."),
    };
    (code.into(), text.into())
}

// Only the displayed work list crosses the wire. Keep one approval per
// program and consume it before any operation can change the host.
#[derive(Default)]
pub(super) struct Controls {
    pending: Mutex<HashMap<CliKind, (UserIdentity, String, Pending)>>,
    modes: Mutex<HashMap<CliKind, Arc<SyncSender<()>>>>,
}

enum Pending {
    Mode(Plan),
    Change(Manual),
    Stop(Offer, Vec<account_mode::Affected>),
    StopMode(Plan, ModeStop),
}

#[derive(PartialEq, Eq)]
pub(super) struct Manual {
    pub cli: CliKind,
    pub generation: u64,
    pub from: Version,
    pub to: Version,
    pub operation: String,
    pub prior: Option<String>,
    affected: Vec<account_mode::Affected>,
}

impl Manual {
    pub fn current(&self, engine: &ArmadaEngine) -> bool {
        engine.manual_plan(self.cli, &self.to.id, self.operation.clone()).is_ok_and(|p| p == *self)
    }

    pub fn running(&self) -> bool {
        self.affected.iter().any(|r| r.terminal.is_some())
    }

    pub fn matches_runs(&self, live: &BTreeMap<String, Run>, terminals: &BTreeMap<u64, String>) -> bool {
        let mut seen = 0;
        for row in &self.affected {
            let Some((spawn, id)) = &row.terminal else { continue };
            if terminals.get(spawn) != Some(id) || !live.get(&row.agent).is_some_and(|run| run.spawn == *spawn && run.tree == row.tree && row.session.as_ref() == Some(&run.session)) {
                return false;
            }
            seen += 1;
        }
        seen == live.len() && seen == terminals.len()
    }

    pub fn announce(&self, engine: &ArmadaEngine) {
        engine.operator_news(&self.affected, self.cli, &self.operation, AccountStep::ChangeRequested, "Armada started the account change.");
    }
}

impl Controls {
    fn take(&self, cli: CliKind, user: &UserIdentity, id: &str) -> Attempt<Pending> {
        let mut pending = self.pending.lock().unwrap();
        if !pending.get(&cli).is_some_and(|(owner, token, _)| user == owner && token == id) {
            return Err(State::Conflict);
        }
        Ok(pending.remove(&cli).unwrap().2)
    }

    pub(super) fn wake(&self, cli: CliKind) {
        if let Some(tx) = self.modes.lock().unwrap().get(&cli) {
            let _ = tx.try_send(());
        }
    }
}

impl ArmadaEngine {
    fn manual_plan(&self, cli: CliKind, account: &str, operation: String) -> Attempt<Manual> {
        let holds = self.provider_holds();
        let reason = holds.iter().find(|h| h.programs.contains(&cli)).map(|h| h.reason);
        let agents = self.db.list_stored_agents(None).map_err(|_| State::Uncertain)?;
        let now = self.clock_ms();
        let row = self.program_status(cli, reason, &agents, &[], Clock { now, since: now.saturating_sub(FRESH) });
        if !row.actions.iter().any(|a| matches!(a, Action::Change)) {
            return Err(State::Busy);
        }
        let version = |v: &Account| Version { id: v.id.clone(), sign_in: v.sign_in, revision: v.revision };
        let from = row.accounts.iter().find(|a| a.active).ok_or(State::Conflict)?;
        let to = row.accounts.iter().find(|a| a.id == account && matches!(a.eligibility, Eligibility::Ready | Eligibility::Check)).ok_or(State::Conflict)?;
        let affected = self.affected(cli)?;
        if affected.iter().any(|r| !r.problems.is_empty()) {
            return Err(State::Incomplete);
        }
        Ok(Manual { cli, generation: row.generation.ok_or(State::Conflict)?, from: version(from), to: version(to), prior: row.change_id, operation, affected })
    }

    fn operator_command(self: &Arc<Self>, user: &UserIdentity, command: Command) -> Attempt<ResponseData> {
        let cli = match &command {
            Command::List { .. } => return Err(State::Conflict),
            Command::Mode { cli, .. } | Command::Change { cli, .. } | Command::StopNow { cli, .. } | Command::ClearPin { cli, .. } | Command::Confirm { cli, .. } | Command::Retry { cli, .. } => *cli,
        };
        if !PROGRAMS.contains(&cli) {
            return Err(State::Conflict);
        }
        let controls = &self.ownership.controls;
        let token = || getrandom::u64().map(|v| format!("{v:016x}")).map_err(|_| State::Retry);
        let pending = match command {
            Command::Mode { target, .. } => Pending::Mode(self.mode_plan(cli, target, REVISION)?),
            Command::Change { account, .. } => Pending::Change(self.manual_plan(cli, &account, token()?)?),
            Command::StopNow { .. } if self.changing_mode(cli) => {
                let plan = self.pending_mode(cli)?;
                let offer = self.mode_stop_offer(&plan)?.ok_or(State::Conflict)?;
                Pending::StopMode(plan, offer)
            }
            Command::StopNow { .. } => Pending::Stop(self.account_stop_offer(cli).ok_or(State::Conflict)?, self.affected(cli)?),
            Command::ClearPin { operation, tree, handle, .. } => {
                let Pending::Mode(plan) = controls.take(cli, user, &operation)? else { return Err(State::Conflict) };
                self.clear_mode_pin(&plan, &tree, &handle)?;
                return Ok(ResponseData::Ok);
            }
            Command::Confirm { operation, consent: true, .. } => {
                match controls.take(cli, user, &operation)? {
                    Pending::Mode(plan) => self.run_mode(plan)?,
                    Pending::Change(plan) => {
                        if !self.change_account(plan) {
                            return Err(State::Conflict);
                        }
                    }
                    Pending::Stop(offer, shown) => {
                        if self.affected(cli)? != shown || !self.confirm_account_stop(cli, offer) {
                            return Err(State::Conflict);
                        }
                    }
                    Pending::StopMode(plan, offer) => {
                        self.confirm_mode_stop(&plan, &offer)?;
                        self.run_mode(plan)?;
                    }
                }
                return Ok(ResponseData::Ok);
            }
            Command::Retry { operation, .. } => {
                if self.changing_mode(cli) {
                    let plan = self.pending_mode(cli)?;
                    if plan.operation != operation {
                        return Err(State::Conflict);
                    }
                    self.run_mode(plan)?;
                } else if !self.retry_account(cli, operation) {
                    return Err(State::Conflict);
                }
                return Ok(ResponseData::Ok);
            }
            _ => return Err(State::Conflict),
        };
        let mut waiting = Vec::new();
        let (operation, action, generation, target, next_account, rows, missing) = match &pending {
            Pending::Mode(p) => (p.operation.clone(), Action::Mode, p.generation, Some(p.target), None, &p.affected, 0),
            Pending::Change(p) => (p.operation.clone(), Action::Change, p.generation, None, Some(p.to.id.clone()), &p.affected, 0),
            Pending::StopMode(p, o) => {
                waiting = mode_names(p, o)?;
                (token()?, Action::StopNow, p.generation, Some(p.target), None, &p.affected, o.missing.len())
            }
            Pending::Stop(o, rows) => {
                let change = Change::snapshot(&self.db, cli).map_err(|_| State::Uncertain)?.filter(|c| c.id() == o.change).ok_or(State::Conflict)?;
                if change.offer(&self.db, self.clock_ms()).map_err(|_| State::Conflict)?.as_ref() != Some(o) {
                    return Err(State::Conflict);
                }
                for (tree, id) in change.missing_agents() {
                    let row = rows.iter().find(|r| r.tree == tree && r.agent == id).ok_or(State::Conflict)?;
                    waiting.push(Waiting { tree: tree.into(), handle: row.handle.clone() });
                }
                (token()?, Action::StopNow, change.owner().generation, None, None, rows, o.missing)
            }
        };
        let affected = rows
            .iter()
            .map(|r| Affected {
                tree: r.tree.clone(),
                handle: r.handle.clone(),
                running: r.terminal.is_some(),
                jobs: r.jobs.clone(),
                conflicts: r
                    .problems
                    .iter()
                    .map(|problem| match problem {
                        account_mode::Problem::Pin => Conflict::Pin,
                        account_mode::Problem::OptOut => Conflict::OptOut,
                        account_mode::Problem::Override => Conflict::Override,
                        account_mode::Problem::Unconfirmed => Conflict::Unconfirmed,
                    })
                    .collect(),
            })
            .collect();
        controls.pending.lock().unwrap().insert(cli, (user.clone(), operation.clone(), pending));
        Ok(ResponseData::ProviderPreview(Preview { revision: REVISION, cli, operation, action, generation, target, next_account, affected, missing, waiting }))
    }
}

impl ArmadaEngine {
    pub(super) fn account_news(&self, cli: CliKind, operation: &str, step: AccountStep, words: &str) {
        // A broken session can itself be the reason for the notice.
        // Routing news must not depend on passing change preflight.
        if let Ok(agents) = self.db.list_stored_agents(None) {
            let projects = agents.iter().filter(|a| a.manifest.cli == cli).map(|a| a.manifest.tree_id.as_str());
            self.project_news(projects, cli, operation, step, words);
        }
    }

    pub(super) fn operator_news(&self, rows: &[account_mode::Affected], cli: CliKind, operation: &str, step: AccountStep, words: &str) {
        self.project_news(rows.iter().map(|r| r.tree.as_str()), cli, operation, step, words);
    }

    fn project_news<'a>(&self, trees: impl Iterator<Item = &'a str>, cli: CliKind, operation: &str, step: AccountStep, words: &str) {
        let mut projects = HashSet::new();
        for tree in trees {
            if projects.insert(tree) {
                let _ = self.emit(
                    tree,
                    None,
                    None,
                    olo_armada_proto::EventKind::DaemonNotice,
                    format!("{} · {words}", cli.as_str()),
                    serde_json::json!({"account_operation":operation,"program":cli,"account_step":step}),
                    None,
                );
            }
        }
    }

    fn run_mode(self: &Arc<Self>, plan: Plan) -> Attempt<()> {
        if plan.affected.iter().any(|r| !r.problems.is_empty()) {
            return Err(State::Incomplete);
        }
        let cli = plan.cli;
        let mut modes = self.ownership.controls.modes.lock().unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        if let Some(wake) = modes.get(&cli) {
            if self.pending_mode(cli)? != plan {
                return Err(State::Conflict);
            }
            return match wake.try_send(()) {
                Ok(()) | Err(mpsc::TrySendError::Full(())) => Ok(()),
                Err(_) => Err(State::Retry),
            };
        }
        let stop = Cancel::new().map_err(|_| State::Retry)?;
        let weak = Arc::downgrade(self);
        let tx = Arc::new(tx);
        modes.insert(cli, tx.clone());
        let tx = Arc::downgrade(&tx);
        let worker = std::thread::Builder::new().name("account-mode".into()).spawn(move || {
            // Subscribe before reading the first handoff. Acknowledgement
            // and the last Codex transcript record can arrive in either order.
            let Some(engine) = weak.upgrade() else { return };
            let paths: Vec<_> = plan
                .affected
                .iter()
                .filter(|r| cli == CliKind::Codex && r.terminal.is_some())
                .filter_map(|r| engine.db.get_agent_by_id(&r.agent).ok())
                .filter_map(|a| engine.handover_source(&a).ok().flatten().map(|(_, path)| path))
                .collect();
            let watch = if paths.is_empty() {
                None
            } else {
                Some(olo_watch::watch(paths, move |_| {
                    if let Some(tx) = tx.upgrade() {
                        let _ = tx.try_send(());
                    }
                }))
            };
            let mut engine = engine;
            engine.account_view_changed();
            let mut waiting = None;
            loop {
                let outcome = if matches!(watch, Some(None)) { Err(State::Uncertain) } else { engine.apply_mode(&plan, true, &stop, &|| engine.mode_clients(&plan)) };
                if outcome == Err(State::Waiting) && engine.changing_mode(cli) {
                    let missing = engine.mode_wait(&plan).ok().flatten();
                    if waiting.is_none() {
                        engine.operator_news(&plan.affected, cli, &plan.operation, AccountStep::WaitingForHandoffs, "Armada is waiting for handoffs.");
                    }
                    if waiting.as_ref() != Some(&missing) {
                        engine.account_view_changed();
                        waiting = Some(missing);
                    }
                    drop(engine);
                    if rx.recv().is_err() {
                        return;
                    }
                    let Some(owner) = weak.upgrade() else { return };
                    engine = owner;
                    continue;
                }
                engine.ownership.controls.modes.lock().unwrap().remove(&cli);
                let (step, words) = match outcome {
                    Ok(()) => (AccountStep::ModeChanged { mode: plan.target }, "Armada changed the provider mode."),
                    Err(_) => (AccountStep::ModeBlocked, "Armada could not finish the mode change. Check Providers."),
                };
                engine.operator_news(&plan.affected, cli, &plan.operation, step, words);
                engine.account_view_changed();
                return;
            }
        });
        if worker.is_err() {
            modes.remove(&cli);
            return Err(State::Retry);
        }
        Ok(())
    }
}
