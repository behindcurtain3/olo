//! Codex 0.177.1 changes effort in the current session. The manifest controls the next one.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use olo_agent_screen::{Agent, State, classify, codex_model_now, field_text};
use olo_armada_proto::{AgentManifest, AgentState, CliKind, Effort, PtyKey, ResponseData, VerbResult};
use olo_armada_pty::{InputScreen, PtyEvent, PtySession};

use super::codex_wait::{key, may_paste};
use super::{ArmadaEngine, RunWork, StoredAgent};

pub(super) fn validate(manifest: &AgentManifest, effort: Option<Effort>) -> Result<(), (String, String)> {
    if let Some(level) = effort
        && !Effort::choices(manifest.cli, manifest.model.as_deref()).contains(&level)
    {
        return Err(("invalid_effort".into(), format!("This agent cannot use {} effort. Persistent and Ultra require Codex with gpt-6.3-astra.", level.as_str())));
    }
    Ok(())
}

impl ArmadaEngine {
    pub(super) fn set_codex_effort(&self, before: &StoredAgent, effort: Effort) -> Result<ResponseData, (String, String)> {
        let (tree, handle) = (&before.manifest.tree_id, &before.manifest.handle);
        let _held = self.hold_run_queued(tree, handle, RunWork::Effort);
        let mut conflict = false;
        let mut on_box = false;
        let saved = self
            .db
            .update_agent(tree, handle, |now| {
                conflict = now.agent_id != before.agent_id || now.manifest.cli != CliKind::Codex || now.manifest.model != before.manifest.model || now.lineage.read_only_fork;
                on_box = now.state.on_box();
                if !conflict && !on_box {
                    now.manifest.effort = Some(effort);
                }
            })
            .map_err(|e| e.refusal())?;
        if conflict {
            return Err(("agent_changed".into(), format!("Cannot change effort on `{handle}`. Check its model and whether it is read-only.")));
        }

        if on_box {
            return Err(("busy_or_on_box".into(), format!("Codex is waiting for an answer. Use `oa assist {tree} {handle} --effort {}` for its next start.", effort.as_str())));
        }

        let id = (tree.clone(), handle.clone());
        let mut observed = None;
        let mut wait_for_prompt = false;
        if matches!(saved.state, AgentState::Idle)
            && let Some(session) = self.ptys.get(tree, handle).filter(|s| s.is_alive())
            && crate::harness::codex_has_default_picker_keys(&saved.manifest, &self.store_of(&saved.manifest).codex, None)
            && self.with_run(&id, |run| {
                if run.typed.is_some() || run.goal_pending() || run.codex_wait.default_keys == Some(false) || run.codex_wait.holds_input() {
                    return false;
                }
                run.codex_wait.setting_effort = true;
                true
            })
        {
            observed = change(&session, saved.manifest.model.as_deref(), effort, &mut wait_for_prompt);
            self.with_run(&id, |run| {
                run.codex_wait.setting_effort = false;
                run.codex_wait.wait_for_prompt = wait_for_prompt;
                if let Some((model, level)) = &observed {
                    run.codex_wait.footer = Some(Box::new((model.clone(), level.as_str().into())));
                }
            });
        }
        let view = self.told(&saved);
        let applied = observed.is_some_and(|(_, level)| level == effort);
        let name = effort.as_str();
        let message = if applied {
            format!("Codex shows {name} effort on `{handle}`. Saved for the next start")
        } else if wait_for_prompt {
            format!("Saved {name} effort for the next start of `{handle}`. Check the Codex terminal. Messages will wait for an empty prompt")
        } else if view.has_pty && view.state.is_live() {
            format!("Saved {name} effort for the next start of `{handle}`. Armada could not confirm a live change")
        } else {
            format!("Saved {name} effort for the next start of `{handle}`")
        };
        let message = if view.restart_pending { format!("{message} (restart_pending)") } else { message };
        let effective_effort = if view.has_pty && view.state.is_live() { view.live_codex_footer().and_then(|(_, e)| Effort::parse(e)) } else { None };
        Ok(ResponseData::Verb(VerbResult { supported: true, applied, message, effective_effort, context_before: None, context_after: None }))
    }
}

struct Picker<'a> {
    session: &'a PtySession,
    redraws: mpsc::Receiver<PtyEvent>,
    deadline: Instant,
    screen: InputScreen,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Slash,
    Model,
    Reasoning,
    Advanced,
}

fn step(text: &str) -> Option<Step> {
    let footer = text.trim_end();
    let title = |name| text.lines().any(|l| l.trim() == name);
    if footer.ends_with("enter select · esc back") && title("Select Model and Effort") {
        Some(Step::Model)
    } else if footer.ends_with("s session · esc back") && title("Select Reasoning Level for GPT-6.3-Astra") {
        Some(Step::Reasoning)
    } else if footer.ends_with("s session · esc back") && title("Advanced Reasoning") {
        Some(Step::Advanced)
    } else if field_text(Agent::Codex, text).as_deref() == Some("/model") && codex_model_now(text).is_some() {
        Some(Step::Slash)
    } else {
        None
    }
}

impl Picker<'_> {
    /// Wait for the expected redraw. Codex can first repaint the *old* effort.
    /// A timeout only abandons the attempt. It never confirms a selection.
    fn after(&mut self, pressed: Option<PtyKey>, ready: impl Fn(&str) -> bool) -> Option<()> {
        let before = self.screen.stamp;
        let written = match pressed {
            Some(key) => self.session.write_seen_key(&key, before),
            None => self.session.paste_seen("/model", before),
        };
        if !written.ok()? {
            return None;
        }
        loop {
            let left = self.deadline.checked_duration_since(Instant::now())?;
            if !matches!(self.redraws.recv_timeout(left).ok()?, PtyEvent::Output { .. }) {
                return None;
            }
            let drawn = self.session.input_screen()?;
            if drawn.stamp.human_input != before.human_input {
                return None;
            }
            if drawn.stamp != before && ready(&drawn.text) {
                let again = self.session.input_screen()?;
                if again.stamp == drawn.stamp {
                    self.screen = again;
                    return Some(());
                }
            }
        }
    }

    /// Shift-Up stops at Max. In the advanced picker, Enter can change the
    /// account default. Only the explicitly advertised session key is safe.
    fn ultra(&mut self) -> Option<()> {
        self.after(None, |text| step(text) == Some(Step::Slash) && text.lines().any(|l| l.trim() == "› /model  choose what model and reasoning effort to use"))?;
        self.after(Some(key("enter", "")), |text| step(text) == Some(Step::Model))?;
        self.screen.text.lines().find(|l| l.starts_with("› 1. GPT-6.3-Astra (current)"))?;
        self.after(Some(key("enter", "")), |text| step(text) == Some(Step::Reasoning))?;
        self.screen.text.lines().find(|l| l.trim_start_matches([' ', '›']).starts_with("6. More reasoning…"))?;
        let advanced = |text: &str| step(text) == Some(Step::Advanced);
        let selected = |text: &str| advanced(text) && text.lines().any(|l| l.starts_with("› 2. Ultra "));
        self.after(Some(key("6", "6")), |text| selected(text) || (advanced(text) && text.lines().any(|l| l.starts_with("› 1. Max ")) && text.lines().any(|l| l.starts_with("  2. Ultra "))))?;
        if !selected(&self.screen.text) {
            self.after(Some(key("down", "")), selected)?;
        }
        self.after(Some(key("s", "s")), |text| current(text).is_some_and(|(model, level)| model == "gpt-6.3-astra" && level == Effort::Ultra))
    }

    /// Only back out of our own picker. If a person took the keyboard,
    /// leave their selection or draft alone and hold delivery instead.
    fn back_to_prompt(&mut self) -> Option<()> {
        let latest = self.session.input_screen()?;
        if latest.stamp.human_input != self.screen.stamp.human_input {
            return None;
        }
        self.screen = latest;
        self.deadline = Instant::now() + Duration::from_secs(3);
        // At most three menus and the command we typed.
        for _ in 0..4 {
            if current(&self.screen.text).is_some() {
                return Some(());
            }
            let here = step(&self.screen.text)?;
            let back = if here == Step::Slash {
                let mut clear = key("u", "");
                clear.ctrl = true;
                clear
            } else {
                key("escape", "")
            };
            self.after(Some(back), |text| current(text).is_some() || step(text).is_some_and(|next| next != here))?;
        }
        current(&self.screen.text).map(|_| ())
    }
}

fn current(screen: &str) -> Option<(String, Effort)> {
    if screen.contains("Plan mode (shift+tab to cycle)") || !may_paste(screen, screen) || classify(Agent::Codex, screen) != State::Idle {
        return None;
    }
    let (model, level) = codex_model_now(screen)?;
    Some((model, Effort::parse(&level)?))
}

fn change(session: &PtySession, configured: Option<&str>, target: Effort, wait_for_prompt: &mut bool) -> Option<(String, Effort)> {
    let (tx, redraws) = mpsc::channel();
    session.subscribe(tx);
    let mut picker = Picker { session, redraws, deadline: Instant::now() + Duration::from_secs(5), screen: session.input_screen()? };
    let (model, level) = current(&picker.screen.text)?;
    if configured.is_some_and(|name| !model.eq_ignore_ascii_case(name)) {
        return None;
    }
    if target == Effort::Ultra && level != target {
        if picker.ultra().is_none() && picker.back_to_prompt().is_none() {
            *wait_for_prompt = true;
            return None;
        }
    } else {
        let levels = Effort::choices(CliKind::Codex, Some(&model));
        let mut at = levels.iter().position(|e| *e == level)?;
        let to = levels.iter().position(|e| *e == target)?;
        while at != to {
            let mut step = key(if at < to { "up" } else { "down" }, "");
            step.shift = true;
            at = if at < to { at + 1 } else { at - 1 };
            picker.after(Some(step), |text| current(text).is_some_and(|(m, e)| m == model && e == levels[at]))?;
        }
    }
    current(&picker.screen.text)
}
