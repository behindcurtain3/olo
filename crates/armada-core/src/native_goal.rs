//! One native goal request per running terminal. Mail, hooks and future runs never inherit it.

use super::{ArmadaEngine, RunMarks, RunWork, StoredAgent, persons_terminal};
use olo_armada_proto::{AgentState, CallerContext, CliKind, GoalAction, GoalReceipt, GoalStatus, Request, ResponseData};
use olo_armada_pty::PtySession;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub(super) struct Goal {
    caller: CallerContext,
    pty: String,
    receipt: GoalReceipt,
    // Only the first redraw after our Return can authorize a second key.
    awaiting: Option<(u64, Instant)>,
}

impl RunMarks {
    pub(super) fn goal_pending(&self) -> bool {
        self.goal.as_ref().is_some_and(|g| g.receipt.status == GoalStatus::Queued || g.awaiting.is_some())
    }
}

pub(super) fn active(cli: CliKind, screen: &str) -> bool {
    let indicator = match cli {
        CliKind::Codex => "Pursuing goal (",
        CliKind::Claude => "/goal active",
        CliKind::Antigravity => "Active Goal",
        _ => return false,
    };
    if !screen.contains(indicator) {
        return false;
    }
    let Some(agent) = crate::harness::screen_agent(cli) else { return false };
    let Some((_, end)) = olo_agent_screen::field_span(agent, screen) else { return false };
    screen.lines().skip(end + 1).any(|line| line.contains(indicator))
}

impl ArmadaEngine {
    pub(super) fn native_goal(&self, caller: &CallerContext, tree: String, handle: String, expected_pty: Option<String>, action: GoalAction) -> Result<ResponseData, (String, String)> {
        let _held = self.hold_run_queued(&tree, &handle, RunWork::Goal);
        let stored = self.db.get_agent(&tree, &handle).map_err(|e| e.refusal())?;
        let cli = stored.manifest.cli;
        if persons_terminal(&stored) || stored.lineage.read_only_fork || !GoalAction::supports(cli) || (action == GoalAction::Clear && !GoalAction::can_clear(cli)) {
            return Err(("unsupported_goal".into(), format!("This {} session does not support that goal command.", cli.display_name())));
        }
        if action.text().is_some_and(|s| !GoalAction::valid_text(s)) {
            return Err(("invalid_goal".into(), "Give one line of up to 512 bytes. A goal cannot be a control command.".into()));
        }
        let session = self.ptys.get(&tree, &handle).filter(|s| s.is_alive());
        if expected_pty.is_some_and(|id| session.as_ref().is_none_or(|s| s.pty_id != id)) {
            return Err(("agent_changed".into(), "The agent’s terminal changed. Open the goal dialog again.".into()));
        }
        let key = (tree.clone(), handle.clone());
        let mut receipt = GoalReceipt { cli, request: None, status: GoalStatus::Unknown, active: false };
        if action == GoalAction::Show {
            if let Some(sess) = session {
                if let Some(last) = self.with_run(&key, |m| m.goal.as_ref().filter(|g| g.pty == sess.pty_id).map(|g| g.receipt.clone())) {
                    receipt = last;
                }
                receipt.active = active(cli, &sess.active_bottom_text(u16::MAX));
            }
            return Ok(ResponseData::Goal(receipt));
        }
        let Some(sess) = session else {
            return Err(("not_running".into(), "Start the agent before changing its goal.".into()));
        };
        receipt.request = Some(action);
        receipt.status = GoalStatus::Queued;
        let queued = self.with_run(&key, |m| {
            if m.goal_pending() {
                return false;
            }
            // A concurrent inbox drain that read an empty slot must look again.
            m.typings += 1;
            m.goal = Some(Box::new(Goal { caller: caller.clone(), pty: sess.pty_id.to_owned(), receipt: receipt.clone(), awaiting: None }));
            true
        });
        if !queued {
            return Err(("goal_pending".into(), "A goal command is still pending.".into()));
        }
        let _ = self.db.record_audit(caller.user.as_ref(), "goal", &format!("{tree}/{handle}"), serde_json::json!({"cli":cli}));
        Ok(ResponseData::Goal(receipt))
    }

    /// Called by the existing screen watcher. Leave mail in place while the command owns the prompt.
    pub(super) fn goal_look(&self, key: &(String, String), stored: &StoredAgent, sess: &PtySession, state: &AgentState, screen: &str, survey: bool) -> bool {
        let (mut goal, writer, human_input, default_keys) = {
            let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
            let Some(run) = runs.get(key).filter(|m| m.goal_pending()) else { return false };
            let Some(goal) = run.goal.as_ref().filter(|g| g.pty == sess.pty_id) else { return false };
            (goal.clone(), run.codex_send.clone(), run.person_input, run.codex_wait.default_keys)
        };
        let Some(action) = goal.receipt.request.clone() else { return false };
        let waiting = goal.awaiting.is_some();
        if !waiting
            && (survey
                || *state != AgentState::Idle
                || stored.state.on_box()
                || matches!(stored.state, AgentState::Paused { .. } | AgentState::Draining { .. })
                || self.codex_wait_holds(stored, screen)
                || self.codex_filter_in_flight(key)
                || self.pending_briefs.lock().unwrap_or_else(|e| e.into_inner()).contains_key(key)
                || self.with_run(key, |m| m.typed.is_some() || self.person_typing(m.person_typed_at)))
        {
            return true;
        }
        let Ok(_turn) = writer.try_lock() else { return true };
        let cli = stored.manifest.cli;
        let mut request = Request::VerbGoal { tree_id: key.0.clone(), handle: key.1.clone(), expected_pty: Some(goal.pty.clone()), action: action.clone() };
        let allowed = cli == goal.receipt.cli && !stored.lineage.read_only_fork && !persons_terminal(stored) && self.who(&goal.caller).and_then(|who| self.authorize(&who, &mut request)).is_ok();
        if let Some((before, sent)) = goal.awaiting.take() {
            let (draw, _, fresh) = sess.screen_since_typed(u16::MAX);
            if !fresh && sent.elapsed() < Duration::from_secs(5) && sess.human_input() == before {
                return true;
            }
            if fresh && cli == CliKind::Codex && draw.lines().any(|row| row.trim() == "Replace goal?") && draw.contains("Replace current goal") {
                goal.receipt.status = GoalStatus::NeedsConfirmation;
                if let GoalAction::Update { text } = action
                    && allowed
                    && !survey
                    && !self.codex_wait_holds(stored, &draw)
                    && sent.elapsed() < Duration::from_secs(5)
                    && default_keys != Some(false)
                    && crate::harness::codex_has_default_picker_keys(&stored.manifest, &self.store_of(&stored.manifest).codex, None)
                    && let Some(current) = sess.input_screen()
                    && current.stamp.human_input == before
                    && current.text == draw
                    && replacement(&draw, text.trim())
                    && sess.write_seen_key(&super::codex_wait::key("enter", ""), current.stamp).unwrap_or(false)
                {
                    goal.receipt.status = GoalStatus::Confirmed;
                }
            }
        } else if !allowed {
            goal.receipt.status = GoalStatus::Refused;
        } else {
            let Some(status) = self.write_goal(stored, sess, &action, human_input) else { return true };
            goal.receipt.status = status;
            if status == GoalStatus::Sent {
                goal.awaiting = Some((human_input, Instant::now()));
            }
        }
        self.with_run(key, |m| {
            if m.goal.as_ref().is_some_and(|current| current.pty == goal.pty) {
                m.goal = Some(goal);
            }
        });
        true
    }
}

// Reject a clipped, wrapped or differently selected objective. A person can still answer it.
fn replacement(screen: &str, text: &str) -> bool {
    let mut rows = screen.lines().rev().map(str::trim).filter(|s| !s.is_empty() && *s != "│");
    let Some(footer) = rows.next() else { return false };
    let compact = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    matches!(footer, "Press enter to confirm or esc to cancel" | "enter select · esc back")
        && rows.next().is_some_and(|s| compact(s) == "2. Cancel Keep the current goal")
        && rows.next().is_some_and(|s| compact(s) == "› 1. Replace current goal Set the new objective and start it now")
        && rows.next().and_then(|s| s.strip_prefix("New objective: ")) == Some(text)
        && rows.next() == Some("Replace goal?")
}
