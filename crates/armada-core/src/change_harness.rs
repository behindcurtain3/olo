//! Change a coding agent's launch settings on behalf of a person or the project's lead.

use std::path::{Path, PathBuf};

use olo_armada_proto::harness_change::{HarnessChoice, HarnessEffort, HarnessPreview, HarnessSettings, RemovedLaunch, supports_effort};
use olo_armada_proto::{AgentState, CallerContext, CliKind, ConversationChange, InboxItem, InboxKind, MessageEnvelope, Request, ResponseData, UserIdentity, now_ms};
use serde_json::json;

use super::{ArmadaEngine, RunHeld, RunWork, persons_terminal, settle_model};
use crate::db::StoredAgent;

type Refusal = (String, String);

fn refused(code: &str, why: impl Into<String>) -> Refusal {
    (code.to_owned(), why.into())
}

fn source_env(key: &str) -> bool {
    olo_armada_pty::pty::PROVIDER_KEYS.contains(&key)
        || ["ANTHROPIC_", "CLAUDE_", "OPENAI_", "CODEX_", "GEMINI_", "ANTIGRAVITY_", "PI_CODING_AGENT_"].iter().any(|prefix| key.starts_with(prefix))
}

/// Keep only the option name. A short flag can carry its value in the
/// same argument, and everything after a bare `--` is positional.
fn flag_names(flags: &[String]) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    for arg in flags {
        if arg == "--" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or_default();
            if !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
                names.insert(format!("--{name}"));
            }
        } else if let Some(short) = arg.strip_prefix('-').and_then(|s| s.chars().next()).filter(char::is_ascii_alphabetic) {
            names.insert(format!("-{short}"));
        }
    }
    names.into_iter().collect()
}

/// Codex's own `resume --help` documents `--model` on that subcommand. A model
/// option on the main command alone does not say which model wins when resuming.
fn resume_with_model(cli: CliKind) -> bool {
    cli == CliKind::Codex
}

impl ArmadaEngine {
    pub(super) fn harness_request(&self, caller: &CallerContext, request: Request) -> Result<ResponseData, Refusal> {
        match request {
            Request::AgentHarnessPreview { tree_id, handle, choice } => {
                let agent = self.db.get_agent(&tree_id, &handle).map_err(|e| e.refusal())?;
                self.harness_preview(&agent, choice).map(ResponseData::HarnessPreview)
            }
            Request::AgentHarnessChange { tree_id, handle, choice, confirmed, restart_now } => {
                let mut held = self.hold_run_queued(&tree_id, &handle, RunWork::ChangeHarness);
                // A queued request may have outlived its run or a change of lead.
                let me = self.resolve_caller_agent(caller)?;
                if let Some(lead) = &me {
                    self.require_project_owner(lead, &tree_id)?;
                }
                let actor = self.actor_of(caller, me.as_ref());
                let mut agent = self.db.get_agent(&tree_id, &handle).map_err(|e| e.refusal())?;
                let preview = self.harness_preview(&agent, choice)?;
                if preview != confirmed {
                    return Err(refused("harness_preview_changed", "The agent or its settings changed. Review the change again."));
                }
                if preview.changes_harness() {
                    return self.take_over(caller, &actor, agent, &preview, &mut held);
                }
                let mut continuation = None;
                if restart_now {
                    if !preview.restart_now {
                        return Err(refused("harness_next_start", "This agent can take the model at its next start. Restart Now is unavailable."));
                    }
                    if let Some(why) = self.start_asks(&mut agent) {
                        return Err(why);
                    }
                    let id = agent.lineage.conversation_id.as_deref().or(agent.manifest.conversation_id.as_deref())
                        .ok_or_else(|| refused("harness_next_start", "This agent has no conversation to resume."))?;
                    self.its_conversation(&agent, &self.store_of(&agent.manifest), id)?;
                    if self.managed_launch(agent.manifest.cli) {
                        held.outside_run(|| self.before_restart(&agent)).map_err(|why| ("account_hold".to_owned(), why))?;
                    }
                    let (was_working, unsent_ids) = self.codex_mid_turn_before_restart(&agent);
                    if was_working {
                        let envelope = self.caller_envelope(caller)?;
                        continuation = Some((restart_continuation_words(&preview.target), envelope));
                    }
                    if let Some(ids) = unsent_ids {
                        let _ = self.db.put_back(&ids);
                        self.mark_kept(&tree_id, &handle);
                    }
                    self.withdraw_start(&mut held);
                    self.stop_run_held(&tree_id, &handle, agent.manifest.cli, &agent.state);
                }
                let agent = self
                    .db
                    .update_agent(&tree_id, &handle, |agent| {
                        agent.manifest.model.clone_from(&preview.target.model);
                        agent.manifest.effort = preview.target.effort;
                        if restart_now {
                            agent.state = AgentState::Stopped;
                        }
                    })
                    .map_err(|e| e.refusal())?;
                if restart_now {
                    // An explicit model/effort restart by a person or lead begins a fresh
                    // operator-initiated resume, clearing any open content-filter episode.
                    self.clear_codex_filter_episode(&tree_id, &handle);
                }
                self.told(&agent);
                self.harness_changed(caller, &actor, &agent, &preview);
                if restart_now {
                    let view = self.start_held(&tree_id, &handle, caller, &held, &actor).map_err(|(code, why)| (code, format!("The new settings were saved. {handle} is stopped: {why}")))?;
                    if !matches!(view.state, AgentState::ResumeMismatch { .. })
                        && let Some((body, envelope)) = continuation
                    {
                        let _ = self.keep_entry(&tree_id, &handle, &body, &envelope, InboxKind::Message, &crate::db::EntryOf::default());
                    }
                    return Ok(ResponseData::Agent(view));
                }
                Ok(ResponseData::Agent(self.view_of(&agent)))
            }
            _ => unreachable!("only harness changes are dispatched here"),
        }
    }

    fn harness_preview(&self, agent: &StoredAgent, mut choice: HarnessChoice) -> Result<HarnessPreview, Refusal> {
        let manifest = &agent.manifest;
        let cli = manifest.cli;
        let different = cli != choice.cli;
        if cli == CliKind::Command || choice.cli == CliKind::Command {
            return Err(refused("not_a_harness", "Choose a coding harness for an agent. A command or terminal cannot change harness."));
        }
        if agent.lineage.read_only_fork {
            return Err(refused("fork_read_only", "A read-only fork cannot change its harness or model."));
        }
        if self.agy_auth.find_cli_binary(choice.cli).is_none() {
            return Err(refused("cli_missing", format!("{} is not installed on this host.", choice.cli.display_name())));
        }
        settle_model(&mut choice.model)?;
        let effort = match choice.effort {
            HarnessEffort::Keep => manifest.effort.filter(|effort| supports_effort(choice.cli, choice.model.as_deref(), *effort)),
            HarnessEffort::Default => None,
            HarnessEffort::Set(effort) if supports_effort(choice.cli, choice.model.as_deref(), effort) => Some(effort),
            HarnessEffort::Set(effort) => return Err(refused("effort_unavailable", format!("{} does not take {} effort. Choose an available effort or its default.", choice.model.as_deref().unwrap_or(choice.cli.display_name()), effort.as_str()))),
        };
        let policy = &manifest.policy;
        if different {
            if !policy.deny_tools.is_empty() || !policy.deny_commands.is_empty() || policy.sandbox.is_some() || crate::harness::flags_name_a_mode(cli, &manifest.flags) {
                return Err(refused("launch_restriction", "The old entry names explicit tool or permission restrictions. Review them before changing to a harness that may be unable to enforce them."));
            }
        } else if manifest.flags.iter().any(|flag| {
            let name = flag.split('=').next().unwrap_or(flag);
            matches!(name, "--model" | "-m" | "--effort" | "--thinking") || flag.contains("model_reasoning_effort=") || flag.starts_with("model=")
        }) {
            return Err(refused("launch_model_flag", "This entry sets its model or effort in custom flags. Remove that flag with oa agent set before choosing a new model or effort."));
        }
        let running = self.ptys.get(&manifest.tree_id, &manifest.handle).is_some_and(|s| s.is_alive());
        let waiting = self.start_waits.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&(manifest.tree_id.clone(), manifest.handle.clone()));
        let restart_now = !different && resume_with_model(cli) && choice.model.is_some() && agent.lineage.unsure.is_none()
            && (agent.lineage.conversation_id.is_some() || manifest.conversation_id.is_some());
        let live_model = if running && cli == CliKind::Codex {
            self.with_run(&(manifest.tree_id.clone(), manifest.handle.clone()), |run| run.codex_wait.footer.as_ref().map(|footer| footer.0.clone()))
        } else {
            None
        };
        Ok(HarnessPreview {
            agent_id: agent.agent_id.clone(),
            source: HarnessSettings { cli, model: manifest.model.clone(), effort: manifest.effort },
            source_reported_model: live_model.or_else(|| agent.lineage.started_with.as_ref().and_then(|start| start.reported_model.clone())),
            target: HarnessSettings { cli: choice.cli, model: choice.model, effort },
            running: running || waiting,
            restart_now,
            auto_approve_off: different && policy.auto_approve && !choice.cli.auto_approve_answers(),
            token_pool_off: different && policy.allow_token_pool && crate::pool::provider_of(choice.cli).is_none(),
            account_connectors_off: different && policy.account_mcp && choice.cli == CliKind::Pi,
            account_connectors_always: different && !crate::harness::account_mcp_switch(choice.cli),
            removed: if different {
                RemovedLaunch {
                    flags: (!manifest.flags.is_empty()).then(|| flag_names(&manifest.flags)),
                    env: manifest.env.keys().filter(|key| source_env(key)).cloned().collect(),
                    provider_account: manifest.provider_account.is_some(),
                    allow_rules: if choice.cli.auto_approve_answers() { 0 } else { policy.auto_allow.len() },
                }
            } else {
                RemovedLaunch::default()
            },
        })
    }

    fn take_over(
        &self, caller: &CallerContext, actor: &super::activity::Actor, mut old: StoredAgent, preview: &HarnessPreview, held: &mut RunHeld<'_>,
    ) -> Result<ResponseData, Refusal> {
        let (tree, handle) = (old.manifest.tree_id.clone(), old.manifest.handle.clone());
        let dbe = |e: crate::db::DbError| e.refusal();
        if self.db.handover_pending(&tree, &handle).map_err(dbe)? {
            return Err(refused("handover_waiting", "The previous handover is still waiting. Start the agent and let it receive that message first."));
        }
        if let Some(refusal) = self.start_asks(&mut old) {
            return Err(refusal);
        }
        self.handover_source(&old)?;
        // A lead may replace itself. Verify the sender while its socket
        // still belongs to the run that confirmed the change.
        let envelope = self.caller_envelope(caller)?;
        let (new, _handover) = self.commit_fresh_handover(old, &envelope, ConversationChange::Harness, held, |new| {
            let manifest = &mut new.manifest;
            manifest.cli = preview.target.cli;
            manifest.model.clone_from(&preview.target.model);
            manifest.effort = preview.target.effort;
            manifest.flags.clear();
            manifest.env.retain(|key, _| !source_env(key));
            manifest.provider_account = None;
            if preview.auto_approve_off {
                manifest.policy.auto_approve = false;
            }
            if preview.removed.allow_rules > 0 {
                manifest.policy.auto_allow.clear();
            }
            if preview.token_pool_off {
                manifest.policy.allow_token_pool = false;
            }
            if preview.account_connectors_off {
                manifest.policy.account_mcp = false;
            }
        })?;
        // A manual harness change by a person or lead begins an explicit new run,
        // clearing any open Codex content-filter handover episode.
        self.clear_codex_filter_episode(&tree, &handle);
        self.harness_changed(caller, actor, &new, preview);
        self.start_held(&tree, &handle, caller, held, actor).map(ResponseData::Agent).map_err(|(code, why)| {
            (code, format!("{handle}'s harness was changed. The handover is kept for its next start. {why}"))
        })
    }

    /// Stop an active agent run and commit a same-harness fresh session with a
    /// neutral transcript handover while keeping all harness settings intact
    /// (`cli`, `model`, `effort`, `flags`, `env`, `provider_account`, and `policy`).
    ///
    /// Used by `codex_filter_handover` to give a Codex agent one clean retry in an
    /// unmodified fresh session after a frequent false positive on legitimate work,
    /// without attempting to bypass genuine security blocks (which flag again in the
    /// fresh session and stop for a person).
    pub(super) fn fresh_same_harness_handover(
        &self, old: StoredAgent, envelope: &MessageEnvelope, held: &mut RunHeld<'_>,
    ) -> Result<(StoredAgent, olo_armada_proto::InboxItem), Refusal> {
        self.commit_fresh_handover(old, envelope, ConversationChange::New, held, |_| {})
    }

    /// Shared stop, transcript snapshot, handover commit, and lineage reset used by
    /// both cross-harness replacement (`take_over`) and same-harness fresh-session
    /// handover (`fresh_same_harness_handover`).
    fn commit_fresh_handover(
        &self, old: StoredAgent, envelope: &MessageEnvelope, change: ConversationChange, held: &mut RunHeld<'_>,
        mutate_manifest: impl FnOnce(&mut StoredAgent),
    ) -> Result<(StoredAgent, olo_armada_proto::InboxItem), Refusal> {
        let (tree, handle) = (old.manifest.tree_id.clone(), old.manifest.handle.clone());
        let dbe = |e: crate::db::DbError| e.refusal();
        self.withdraw_start(held);
        self.stop_run_held(&tree, &handle, old.manifest.cli, &old.state);
        let at = now_ms();
        self.pending_briefs.lock().unwrap_or_else(|e| e.into_inner()).remove(&(tree.clone(), handle.clone()));
        let mut old = self.db.update_agent(&tree, &handle, |ag| ag.state = AgentState::Stopped).map_err(dbe)?;
        self.told(&old);

        let stopped = |(code, words): Refusal| (code, format!("{handle} is stopped. {words}"));
        let record = self.handover_source(&old).map_err(stopped)?;
        let copy = record.as_ref().map(|(_, path)| super::files::write_handover_copy(self, &old.agent_id, old.manifest.cli, path))
            .transpose().map_err(|e| stopped(refused("handover_copy", format!("Couldn’t write the readable transcript: {e}."))))?;
        // Older lineages often have only an ID. Recover their exact paths while
        // the source's store and working folder are still known.
        let store = self.store_of(&old.manifest);
        let paths: Vec<_> = old.lineage.left.iter().map(|left| {
            left.transcript_path.clone().or_else(|| {
                if left.cli.is_some_and(|cli| cli != old.manifest.cli) {
                    return None;
                }
                self.its_conversation(&old, &store, &left.id).ok().map(|p| p.to_string_lossy().into_owned())
            })
        }).collect();
        for (left, path) in old.lineage.left.iter_mut().zip(&paths) {
            left.transcript_path.clone_from(path);
        }
        let body = handover_words(&old, at, record.as_ref().map(|(_, path)| path), copy.as_ref());
        let (new, handover) = self.db.commit_handover(&old, envelope, |reminders| with_reminders(body, reminders), |new| {
            let cli = new.manifest.cli;
            let mut lineage = std::mem::take(&mut new.lineage);
            for (left, path) in lineage.left.iter_mut().zip(paths) {
                left.cli.get_or_insert(cli);
                left.transcript_path = path;
            }
            lineage.conversation_id = record.as_ref().map(|(id, _)| id.clone());
            lineage.transcript_path = record.as_ref().map(|(_, path)| path.to_string_lossy().into_owned());
            lineage.begin_afresh(change, at, cli);
            if let (Some(last), Some((path, _))) = (lineage.left.last_mut(), &copy) {
                last.plain_copy = Some(path.to_string_lossy().into_owned());
            }
            new.lineage.left = lineage.left;
            new.lineage.prior_session_ids = lineage.prior_session_ids;
            new.lineage.opened_by_person = lineage.opened_by_person;
            new.manifest.conversation_id = None;
            mutate_manifest(new);
            new.usage = Default::default();
            new.resources = Default::default();
        }).map_err(dbe).map_err(stopped)?;
        self.keep_long_text(&tree, &handle, &handover);
        self.mark_kept(&tree, &handle);
        self.told(&new);
        Ok((new, handover))
    }

    pub(super) fn handover_source(&self, old: &StoredAgent) -> Result<Option<(String, PathBuf)>, Refusal> {
        let cli = old.manifest.cli;
        let id = old.lineage.conversation_id.as_ref().or(old.manifest.conversation_id.as_ref());
        let store = self.store_of(&old.manifest);
        if let Some(id) = id {
            if old.lineage.conversation_cli.is_some_and(|owner| owner != cli) {
                return Err(refused("foreign_conversation", "The recorded conversation belongs to another harness. Choose this agent’s current conversation first."));
            }
            if old.lineage.fresh_unconfirmed && !crate::harness::probe_conversation(cli, &store, &old.manifest.cwd, id).found {
                return Ok(None);
            }
            let path = self.its_conversation(old, &store, id)?;
            if !path.extension().is_some_and(|ext| ext == "jsonl") {
                return Err(refused("handover_transcript", "This conversation’s readable native transcript is unavailable. Keep the old harness until it is available."));
            }
            return Ok(Some((id.clone(), path)));
        }
        if old.last_message.is_some() || old.lineage.step_count > 0 || matches!(old.state, AgentState::Working) {
            return Err(refused("handover_transcript", "The daemon could not identify the agent’s current conversation. Choose it with oa session use or Advanced… ▸ Conversation before changing its harness."));
        }
        Ok(None)
    }

    fn caller_envelope(&self, caller: &CallerContext) -> Result<MessageEnvelope, Refusal> {
        let claim = MessageEnvelope::Human {
            user: caller.user.clone().unwrap_or_else(|| UserIdentity {
                handle: "operator".into(), display_name: "Operator".into(), email: String::new(),
                auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: caller.peer_uid.unwrap_or(0) },
            }),
            place: None,
        };
        self.verified_envelope(caller, &claim, None)
    }

    /// Inspect a live Codex run right before `AgentHarnessChange { restart_now: true }`
    /// stops its PTY. Returns `(was_working, unsent_ids)`:
    /// - `was_working`: true when a turn is actively running or just submitted (including
    ///   `Starting` with a pending Codex Return waiting for acceptance), so stopping the
    ///   PTY will abort the turn and leave `codex resume` stranded at "Conversation
    ///   interrupted" unless a neutral continuation prompt is queued.
    /// - `unsent_ids`: unconfirmed inbox IDs from a pasted-but-not-yet-submitted draft
    ///   that must be put back into inbox before stopping so the resumed run delivers them.
    fn codex_mid_turn_before_restart(&self, agent: &StoredAgent) -> (bool, Option<Vec<String>>) {
        if agent.manifest.cli != CliKind::Codex
            || agent.lineage.read_only_fork
            || persons_terminal(agent)
            || agent.state.on_box()
            || matches!(
                agent.state,
                AgentState::Paused { .. }
                    | AgentState::Draining { .. }
                    | AgentState::Stopped
                    | AgentState::Exited { .. }
                    | AgentState::QuotaExhausted { .. }
                    | AgentState::AuthExpired { .. }
                    | AgentState::ContentFiltered { .. }
            )
        {
            return (false, None);
        }
        let (tree, handle) = (&agent.manifest.tree_id, &agent.manifest.handle);
        let Some(sess) = self.ptys.get(tree, handle).filter(|s| s.is_alive() && !s.personal) else {
            return (false, None);
        };
        let key = (tree.clone(), handle.clone());
        let (bottom, record, submitted, unsent, return_waiting) = {
            // Wait for any in-flight key write to finish so m.typed and m.codex_return are settled.
            let send = self.with_run(&key, |m| m.codex_send.clone());
            let _writer = send.lock().unwrap_or_else(|e| e.into_inner());
            let bottom = sess.active_bottom_text(u16::MAX);
            let (record, submitted, unsent, return_waiting) = self.with_run(&key, |m| {
                let record = m.turn_record.as_ref().map(|(_, r)| std::sync::Arc::clone(r));
                let submitted = m.typed.as_ref().is_some_and(|t| t.is_submitted());
                let unsent = m.typed.as_ref().and_then(|t| t.unsent_ids());
                let return_waiting = m.codex_return.as_ref().is_some_and(|first| first.waiting_for_acceptance(&bottom, agent));
                (record, submitted, unsent, return_waiting)
            });
            (bottom, record, submitted, unsent, return_waiting)
        };
        // Lock TurnRecord outside `self.runs` and `codex_send` to match the watch loop's lock order.
        let rollout_busy = record.is_some_and(|r| r.lock().unwrap_or_else(|e| e.into_inner()).under_way_now());
        let screen_working = olo_agent_screen::classify(olo_agent_screen::Agent::Codex, &bottom) == olo_agent_screen::State::Working;
        // When an unsubmitted draft is present, `type_kept` sets a synthetic Working state
        // before pressing Return; only treat it as an active turn if Codex itself is working.
        let was_working = if unsent.is_some() {
            rollout_busy || screen_working || return_waiting
        } else {
            matches!(agent.state, AgentState::Working) || rollout_busy || screen_working || submitted || return_waiting
        };
        (was_working, unsent)
    }

    fn harness_changed(&self, caller: &CallerContext, actor: &super::activity::Actor, agent: &StoredAgent, preview: &HarnessPreview) {
        let tree = &agent.manifest.tree_id;
        let handle = &agent.manifest.handle;
        let from_model = preview.source_reported_model.as_deref().map(str::to_owned).unwrap_or_else(|| format!("entry model {}", preview.source.model.as_deref().unwrap_or("CLI default")));
        let to_model = preview.target.model.as_deref().unwrap_or("CLI default");
        let detail = json!({ "did": "changed_harness_or_model", "from": preview.source, "reported_model": preview.source_reported_model, "to": preview.target, "removed": preview.removed, "by_agent": actor.handle });
        self.person_acted(tree, handle, actor, None,
            &format!("changed {handle} from {} ({from_model}) to {} ({to_model})", preview.source.cli.display_name(), preview.target.cli.display_name()), detail.clone());
        let _ = self.db.record_audit(caller.user.as_ref(), "agent_harness_change", &format!("{tree}/{handle}"), detail);
    }
}

fn restart_continuation_words(target: &HarnessSettings) -> String {
    let model = target.model.as_deref().unwrap_or("its default model");
    let effort = target.effort.map_or_else(|| "default effort".to_owned(), |e| format!("{} effort", e.as_str()));
    format!("Armada restarted this Codex session with {model} ({effort}) while a turn was in progress. Review the interrupted turn above and continue your work.")
}

fn handover_words(
    old: &StoredAgent, at: i64, native: Option<&PathBuf>, copy: Option<&(PathBuf, u64)>,
) -> String {
    use std::fmt::Write as _;

    let manifest = &old.manifest;
    let handle = &manifest.handle;
    let cli = manifest.cli.display_name();
    let model = native.and_then(|path| crate::harness::reported_model(manifest.cli, path))
        .or_else(|| old.lineage.started_with.as_ref().and_then(|start| start.reported_model.clone()))
        .map(|model| format!(" ({model})"))
        .unwrap_or_else(|| manifest.model.as_deref().map(|model| format!(" (entry model {model})")).unwrap_or_default());
    let time = jiff::Timestamp::from_millisecond(at).map(|ts| ts.strftime("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_else(|_| at.to_string());
    let mut text = format!("You are taking over as {handle} from its {cli} run{model}, which ended by {time}.\n");
    if let (Some(native), Some((copy, bytes))) = (native, copy) {
        let _ = writeln!(text, "Native transcript ({bytes} bytes): {}", native.display());
        let _ = writeln!(text, "Plain-text copy: {}", copy.display());
        text.push_str("Read the transcript in full, in parts if needed. Get up to speed and continue the work.\n");
    } else {
        text.push_str("The previous run left no transcript. Review the project and continue the work.\n");
    }
    let older: Vec<_> = old.lineage.left.iter().filter_map(|left| left.transcript_path.as_deref()).collect();
    if !older.is_empty() {
        let _ = writeln!(text, "Earlier transcripts: {}", older.join(", "));
    }
    text
}

fn with_reminders(mut text: String, reminders: &[&InboxItem]) -> String {
    use std::fmt::Write as _;

    if !reminders.is_empty() {
        text.push_str("\nStanding reminders\n");
        for reminder in reminders {
            let _ = writeln!(text, "\nFrom {}\n{}", super::deliver::sender_words(&reminder.envelope), reminder.body);
        }
    }
    text
}

impl ArmadaEngine {
    // The terminal was stopped and the native and readable copies were
    // verified by the outgoing worker. Never reopen the incoming store
    // to find a conversation from the other account.
    pub(super) fn account_handover(&self, old: &StoredAgent, previous: &str, copy: &str) -> Result<String, Refusal> {
        let m = &old.manifest;
        let tree = &m.tree_id;
        let handle = &m.handle;
        let path = Path::new(copy);
        let valid = |p: &Path| p.symlink_metadata().is_ok_and(|s| s.is_file() && s.len() != 0);
        if !path.is_absolute() || !valid(path) || !valid(&path.with_extension("jsonl")) || previous.is_empty() {
            return Err(refused("account_copy", "The saved handoff needs repair."));
        }
        let body = format!("You are taking over as {handle}. Read the previous session’s transcript at {copy}, including the handoff if present. Check the work on disk and continue where the previous session stopped.");
        if old.lineage.conversation_id.is_none() && old.lineage.left.last().is_some_and(|l| l.id == previous && l.plain_copy.as_deref() == Some(copy)) {
            let items = self.db.list_inbox(tree, handle, false).map_err(|e| e.refusal())?;
            return items.into_iter().find(|item| item.kind == olo_armada_proto::InboxKind::HarnessHandover && item.body.starts_with(&body))
                .map(|item| item.id).ok_or_else(|| refused("account_copy", "Check the first message before retrying."));
        }
        if old.lineage.conversation_id.as_deref() != Some(previous) || !matches!(old.state, AgentState::Stopped) {
            return Err(refused("account_copy", "The stopped conversation changed."));
        }
        let at = self.clock_ms();
        let (next, item) = self.db.commit_handover(old, &crate::db::unknown_sender(), |reminders| with_reminders(body, reminders), |new| {
            let lineage = &mut new.lineage;
            lineage.transcript_path = Some(path.with_extension("jsonl").to_string_lossy().into_owned());
            lineage.begin_afresh(ConversationChange::New, at, m.cli);
            if let Some(left) = lineage.left.last_mut() {
                left.plain_copy = Some(copy.into());
            }
            new.manifest.conversation_id = None;
            new.usage = Default::default();
            new.resources = Default::default();
        }).map_err(|e| e.refusal())?;
        self.keep_long_text(tree, handle, &item);
        self.mark_kept(tree, handle);
        self.told(&next);
        Ok(item.id)
    }
}
