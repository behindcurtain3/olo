//! Who may do what. The daemon knows who asks by the socket the request came in on
//! ([`Principal`], stamped by its listener): a person (the daemon's own socket, which refuses
//! a process of an agent's: [`crate::endpoints::Whose`]), or one run of one agent (its own
//! socket, which answers only that agent's processes). Nothing a request says of who sent it
//! is believed. (Checks against mistakes, not walls: with no sandbox, an agent can do
//! whatever the host account can.)
//!
//! A person may do anything. An agent may do only what is listed here for it, in its own
//! tree, and nothing else: a request not named is refused. The tree's lead (its owner) may
//! run the tree; any other agent may act for itself and the agents below it.

use olo_armada_proto::{CallerContext, CliKind, MessageEnvelope, Principal, Request, ResponseData};

use crate::db::StoredAgent;
use crate::endpoints::Endpoint;
use crate::engine::ArmadaEngine;
use std::sync::Arc;

type Refusal = (String, String);

/// A manifest that names folders to keep an agent from or to (`policy.path_acl`), refused in
/// words: no build since ARMADA-HOST-15 (2026-12-08) keeps them, and one taken without a word
/// would be believed kept. `whose`: the manifest's, as the refusal names it.
pub(crate) fn refuse_path_limits(acl: &olo_armada_proto::PathAcl, whose: &str) -> Result<(), Refusal> {
    if !acl.names_any() {
        return Ok(());
    }
    Err((
        "path_limits_unkept".into(),
        format!(
            "{whose} names folders to keep it from or to (`policy.path_acl`), which Olo Agent Armada no longer keeps: it doesn’t sandbox agents, and an agent can do whatever the host account can. Take `path_acl` out of it; for agents kept apart, use an account of their own"
        ),
    ))
}

/// `manifest`, of an agent that agent `me` makes or changes, given no more than `me` has
/// itself: no full permissions it hasn't, and every tool it is denied denied too. Done again
/// once the tree's template for its kind is applied, which may give a whole policy. Token Pool
/// eligibility follows each agent's own manifest and the host's provider setting, not `me`'s.
pub(crate) fn narrow_to_maker(manifest: &mut olo_armada_proto::AgentManifest, me: &StoredAgent) {
    manifest.policy.full_permissions &= me.manifest.policy.full_permissions;
    for tool in &me.manifest.policy.deny_tools {
        if !manifest.policy.deny_tools.contains(tool) {
            manifest.policy.deny_tools.push(tool.clone());
        }
    }
    // (Read by the daemon: a person's to name.)
    manifest.brief_path = None;
}

/// An agent's flags for another agent's harness (`flags`, a `cli` agent's), held to what
/// `me` has: one that names a permission mode or sets it aside
/// ([`crate::harness::flags_name_a_mode`]) is a person's, or a maker's with Full Permissions,
/// unless they are the flags the entry has already (`existing`'s). They stand as given, the
/// daemon's auto mode not given with them: `--dangerously-skip-permissions` from an agent
/// without Full Permissions gave another what it hadn't.
fn flags_held_to(me: &StoredAgent, existing: Option<&StoredAgent>, cli: CliKind, flags: &[String]) -> Result<(), Refusal> {
    if me.manifest.policy.full_permissions || !crate::harness::flags_name_a_mode(cli, flags) || existing.is_some_and(|e| e.manifest.flags == flags) {
        return Ok(());
    }
    Err(refuse(format!(
        "flags that name a permission mode ({}) are a person’s to give, or an agent’s with Full Permissions: `{}` has none",
        flags.join(" "),
        me.manifest.handle
    )))
}

fn refuse(why: impl Into<String>) -> Refusal {
    ("forbidden".into(), why.into())
}

/// An agent's request that would give Codex agent `handle` a sandbox, change the one it has
/// (`had`) or set it aside, refused: a person's choice (codex-no-sandbox).
fn a_persons_sandbox(handle: &str, had: Option<&str>) -> Refusal {
    refuse(format!(
        "A Codex agent’s sandbox is a person’s choice: an agent can’t give `{handle}` one, change it or take it away ({}). Ask a person",
        had.map_or_else(|| "it has none".to_owned(), |s| format!("it has `{s}`"))
    ))
}

/// Whether `principal` may browse the home of the host's account (the folders stream, a
/// file of home read: [`olo_armada_proto::folders`]), on the daemon's own socket where
/// `people`: a person's alone; refused in words for an agent, which reads and writes the
/// host's files as itself, with its own tools.
pub(crate) fn may_use_home_files(engine: &ArmadaEngine, principal: &Principal, people: bool) -> Result<(), Refusal> {
    match principal {
        Principal::Operator if people => Ok(()),
        Principal::Agent { agent_id, .. } => {
            let handle = engine.db.get_agent_by_id(agent_id).map(|a| a.manifest.handle).unwrap_or_else(|_| "this".into());
            Err(refuse(format!("`{handle}` is an agent, and a host’s files are a person’s to browse here: an agent reads and writes them as itself, with its own tools")))
        }
        _ => Err(refuse("a host’s files are a person’s to browse, by the daemon’s own socket")),
    }
}

/// Who asks, as the daemon knows it.
pub enum Who {
    Person,
    Agent(Box<StoredAgent>),
}

/// Of `agents`, project `tree`'s, the one its record names as its lead, where that one can
/// lead: a harness agent, not a read-only fork (a fork made the lead too, whatever its
/// parent). The daemon's first word on who leads a project ([`ArmadaEngine::tree_owner`],
/// and one lead a project's).
pub(crate) fn named_lead<'a>(tree: &olo_armada_proto::TreeManifest, agents: &'a [crate::db::StoredAgent]) -> Option<&'a crate::db::StoredAgent> {
    let owner = tree.owner_role_handle.as_deref()?;
    agents.iter().find(|a| a.manifest.handle == owner && a.manifest.cli != CliKind::Command && !a.lineage.read_only_fork)
}

/// Of `agents`, project `tree`'s, its lead ([`ArmadaEngine::tree_owner`]): the one it names
/// ([`named_lead`]), else the one parentless harness agent that isn't a fork, where there is
/// exactly one; else none.
pub(crate) fn lead_of<'a>(tree: &olo_armada_proto::TreeManifest, agents: &'a [crate::db::StoredAgent]) -> Option<&'a crate::db::StoredAgent> {
    if let Some(owner) = named_lead(tree, agents) {
        return Some(owner);
    }
    let mut leads = agents.iter().filter(|a| a.manifest.parent_handle.is_none() && a.manifest.cli != CliKind::Command && !a.lineage.is_fork);
    let lead = leads.next()?;
    leads.next().is_none().then_some(lead)
}

impl ArmadaEngine {
    /// Who `caller` is: a person, or the agent whose socket it came in on (if that agent is
    /// still kept, and that run is its current one and still open). Nobody (a request no
    /// listener stamped) is refused everything.
    pub(crate) fn who(&self, caller: &CallerContext) -> Result<Who, Refusal> {
        match &caller.principal {
            Principal::Operator => Ok(Who::Person),
            Principal::Agent { agent_id, spawn } => {
                // (Its current run, still open, and no other: a request that comes in as its
                // run ends, or after, asks nothing. Only one replaced was refused, and one
                // whose run had ended was taken as the agent's still.)
                if self.endpoints.of_principal(agent_id, *spawn).is_none() {
                    return Err(refuse("this run of the agent has ended"));
                }
                self.db.get_agent_by_id(agent_id).map(|a| Who::Agent(Box::new(a))).map_err(|_| refuse("the agent asking is no longer kept"))
            }
            Principal::Nobody => Err(refuse("who is asking isn’t known")),
        }
    }

    /// The tree's owner, its lead: the agent the tree names, while it is one that can be
    /// (kept, a harness agent and not a read-only fork); else the one parentless harness
    /// agent that isn't a fork, where there is exactly one; else none.
    pub(crate) fn tree_owner(&self, tree_id: &str) -> Option<String> {
        let tree = self.db.get_tree(tree_id).ok()?;
        let agents = self.db.list_stored_agents(Some(tree_id)).ok()?;
        lead_of(&tree, &agents).map(|lead| lead.manifest.handle.clone())
    }

    /// `manifest` with its tree's template for its kind applied (once applied, again changes
    /// nothing).
    pub(crate) fn with_kind(&self, manifest: &mut olo_armada_proto::AgentManifest) {
        if let Ok(tree) = self.db.get_tree(&manifest.tree_id)
            && let Some(kind_name) = manifest.kind.clone()
            && let Some(tpl) = tree.templates.iter().find(|t| t.name == kind_name)
        {
            let takes_policy = manifest.policy == olo_armada_proto::AgentPolicy::default();
            manifest.apply_template(tpl);
            // (A kind stored before ARMADA-HOST-15 (2026-12-08) may name folders to keep its
            // agents from or to: kept by no build since, so given to none; `oa status` names
            // the kind till its tree is saved without them.)
            if takes_policy {
                manifest.policy.path_acl = Default::default();
            }
        }
    }

    /// Whether `handle` is below `ancestor` in `tree_id` (a child, a child's child…).
    pub(crate) fn is_below(&self, tree_id: &str, handle: &str, ancestor: &str) -> bool {
        let mut at = handle.to_owned();
        for _ in 0..64 {
            let Ok(agent) = self.db.get_agent(tree_id, &at) else { return false };
            match agent.manifest.parent_handle {
                Some(parent) if parent == ancestor => return true,
                Some(parent) => at = parent,
                None => return false,
            }
        }
        false
    }

    /// Whether agent `me` may act on `handle` of its tree: itself; never a person's terminal,
    /// wherever it is in the tree; one below it, or any where it is the lead.
    pub(crate) fn may_act_on(&self, me: &StoredAgent, handle: &str) -> bool {
        let tree = &me.manifest.tree_id;
        // (One of its tree's, kept: a lead passed for a handle its tree has none of, as
        // "OTHER/HANDLE" is, which the screens' requests read as another tree's agent.)
        if self.db.get_agent(tree, handle).is_err() {
            return false;
        }
        if handle == me.manifest.handle {
            return true;
        }
        // (Asked before what is below: a person may open one under an agent, `oa`'s
        // `--parent`, and its lead read it and stopped it.)
        if self.is_persons_terminal(tree, handle) {
            return false;
        }
        self.is_below(tree, handle, &me.manifest.handle) || self.tree_owner(tree).as_deref() == Some(me.manifest.handle.as_str())
    }

    /// A terminal a person opened: its keys are the person's, and no agent writes in it,
    /// reads it or changes it.
    pub(crate) fn is_persons_terminal(&self, tree_id: &str, handle: &str) -> bool {
        // (Marked as it was made, and kept whatever its manifest becomes: see `AgentUpsert`.
        // And the shell running now, if it started as one, whatever its record says since:
        // a harness's session taken up onto a terminal's record, its shell still running,
        // left the shell unmarked. Ended too, while its session is kept: its screen is still
        // the person's.)
        self.db.get_agent(tree_id, handle).is_ok_and(|a| a.lineage.opened_by_person) || self.ptys.get(tree_id, handle).is_some_and(|p| p.personal)
    }

    /// Whether `who` may read job `job`'s command, folder and log: a person; the agent that
    /// asked for it, one above that agent, or its tree's lead (as an agent's screen is).
    pub(crate) fn may_read_job(&self, who: &Who, job: &olo_armada_proto::JobRecord) -> bool {
        let Who::Agent(me) = who else { return true };
        let handle = &me.manifest.handle;
        me.manifest.tree_id == job.tree_id
            && (self.tree_owner(&job.tree_id).as_deref() == Some(handle.as_str())
                || job.requested_by.as_deref().is_some_and(|by| by == handle || self.is_below(&job.tree_id, by, handle)))
    }

    /// Whether `who` may read what a hold of `owner`'s runs (`oa slot exec`, `oa lock exec`;
    /// `owner` `TREE/HANDLE`, or `@NAME`), by a job's command's rule ([`Self::may_read_job`]):
    /// a person; the agent itself, one above it, or its tree's lead. A person's hold is a
    /// person's to read alone.
    pub(crate) fn may_read_hold(&self, who: &Who, owner: &str) -> bool {
        let Who::Agent(me) = who else { return true };
        let Some((tree, handle)) = owner.split_once('/') else { return false };
        let mine = &me.manifest.handle;
        me.manifest.tree_id == tree && (handle == mine || self.is_below(tree, handle, mine) || self.tree_owner(tree).as_deref() == Some(mine.as_str()))
    }

    /// Whether agent `me` may message `to` of project `to_tree`, another project than its
    /// own, sending `envelope`: lead to lead alone (Ben, 2026-12-10: "any lead agent can
    /// message any other lead agent"), as itself. A person's words it passes on come from the
    /// person, never across. Each refusal says what is allowed; one that isn't a lead is told
    /// nothing of the other project, as its project list shows it none.
    pub(crate) fn may_tell_across(&self, me: &StoredAgent, to_tree: &str, to: &str, envelope: &MessageEnvelope) -> Result<(), Refusal> {
        const RULE: &str = "only a project’s lead may message another project, and only its lead";
        let (tree, handle) = (me.manifest.tree_id.as_str(), me.manifest.handle.as_str());
        if self.is_persons_terminal(tree, handle) {
            return Err(refuse(format!(
                "`{handle}` is a terminal inside Olo Agent Armada, and what runs in it asks as that terminal, not as you: {RULE}. A person writes to another project from the Olo Agent Armada app, or with `oa` in a terminal outside Armada"
            )));
        }
        match self.tree_owner(tree) {
            Some(lead) if lead == handle => {}
            Some(lead) => return Err(refuse(format!("{RULE}: `{handle}` isn’t `{tree}`’s lead. Ask yours, `{lead}`, to write there"))),
            None => return Err(refuse(format!("{RULE}: `{handle}` isn’t `{tree}`’s lead, and `{tree}` has none now"))),
        }
        if matches!(envelope, MessageEnvelope::Relayed { .. }) {
            return Err(refuse(format!("a person’s words reach another project from the person: `--relayed-from` stays inside `{tree}`. Write to `{to_tree}` as yourself")));
        }
        if matches!(self.db.get_tree(to_tree), Err(crate::db::DbError::NotFound(_))) {
            return Err(refuse(format!("there’s no project `{to_tree}` on this host: `oa project list` names each project and its lead")));
        }
        match self.tree_owner(to_tree) {
            None => Err(refuse(format!("{RULE}, and `{to_tree}` has none now"))),
            Some(lead) if lead != to => Err(refuse(format!("{RULE}: `{to_tree}/{to}` isn’t `{to_tree}`’s lead. Write to `{to_tree}/{lead}`"))),
            // (A lead is a harness's agent, never a terminal; asked again as it is found.)
            Some(_) if self.is_persons_terminal(to_tree, to) => Err(refuse(format!("`{to}` is a person’s terminal: no agent types in it"))),
            Some(_) => Ok(()),
        }
    }

    pub(crate) fn is_project_owner(&self, me: &StoredAgent) -> bool {
        me.manifest.cli != CliKind::Command
            && !me.lineage.is_fork
            && !me.lineage.read_only_fork
            && self.db.get_tree(&me.manifest.tree_id).is_ok_and(|tree| tree.owner_role_handle.as_ref() == Some(&me.manifest.handle))
    }

    pub(crate) fn require_project_owner(&self, me: &StoredAgent, tree: &str) -> Result<(), Refusal> {
        if tree == me.manifest.tree_id && self.is_project_owner(me) {
            return Ok(());
        }
        Err(refuse(format!("Only the named lead of `{tree}` or a person can edit that project. Ask a person to create a project or choose its lead.")))
    }

    /// Check kinds even if the manifest has no agents using them yet.
    pub(crate) fn check_lead_kind(&self, me: &StoredAgent, kind: &olo_armada_proto::KindTemplate, old: Option<&olo_armada_proto::KindTemplate>) -> Result<(), Refusal> {
        let expanded = |kind: &olo_armada_proto::KindTemplate| {
            let mut entry = olo_armada_proto::AgentManifest::minimal("", "", CliKind::Codex, "");
            entry.apply_template(kind);
            entry
        };
        let next = expanded(kind);
        let prior = old.map(expanded).unwrap_or_else(|| olo_armada_proto::AgentManifest::minimal("", "", CliKind::Codex, ""));
        if next.policy.account_mcp && !prior.policy.account_mcp
            || (next.policy.kept_prompt == olo_armada_proto::KeptPrompt::Yes && prior.policy.kept_prompt != next.policy.kept_prompt)
            || next.policy.sandbox != prior.policy.sandbox
            || crate::harness::codex_sandbox_named(&next) != crate::harness::codex_sandbox_named(&prior)
            || crate::harness::codex_sandbox_of(&next) != crate::harness::codex_sandbox_of(&prior)
        {
            return Err(refuse("Ask a person to change a kind’s sandbox, turn on account connectors or choose Yes for a reserved prompt."));
        }
        if next.policy.full_permissions && !me.manifest.policy.full_permissions && !prior.policy.full_permissions {
            return Err(refuse("Ask a person to give this kind Full Permissions."));
        }
        if next.flags != prior.flags {
            for cli in [CliKind::Claude, CliKind::Codex, CliKind::Antigravity, CliKind::Pi] {
                flags_held_to(me, None, cli, &next.flags)?;
            }
        }
        if let Some(why) = kind.env.keys().find_map(|name| crate::harness::env_name_refused(name)) {
            return Err(refuse(why));
        }
        Ok(())
    }

    /// Check the effective entry after applying its kind. A new agent can inherit
    /// the sandbox a person chose for the kind, but its maker cannot choose one.
    pub(crate) fn check_agent_entry(&self, me: &StoredAgent, manifest: &mut olo_armada_proto::AgentManifest, named_sandbox: bool, from_tree: bool) -> Result<(), Refusal> {
        let tree = &me.manifest.tree_id;
        let handle = &me.manifest.handle;
        let existing = match self.db.get_agent(tree, &manifest.handle) {
            Ok(agent) => Some(agent),
            Err(crate::db::DbError::NotFound(_)) => None,
            Err(error) => return Err(error.refusal()),
        };
        let before = existing.as_ref().map(|agent| &agent.manifest);
        if existing.is_some() && self.is_persons_terminal(tree, &manifest.handle) {
            return Err(refuse(format!("`{}` is a person’s terminal. Ask that person to change it.", manifest.handle)));
        }
        if let Some(old) = before {
            crate::db::check_harness_change(old, manifest).map_err(|error| refuse(error.to_string()))?;
        }
        if manifest.handle == *handle {
            self.require_project_owner(me, tree)?;
            if manifest.cli == CliKind::Command || manifest.parent_handle != me.manifest.parent_handle {
                return Err(refuse("Ask a person to change who leads the project. Keep the lead’s parent and agent role."));
            }
        } else {
            if existing.is_some() && !self.may_act_on(me, &manifest.handle) {
                return Err(refuse(format!("`{handle}` may not change `{}`. Ask a person.", manifest.handle)));
            }
            let lead = self.tree_owner(tree).as_ref() == Some(handle);
            match &manifest.parent_handle {
                Some(parent) if parent == handle || (lead && self.db.get_agent(tree, parent).is_ok()) || self.is_below(tree, parent, handle) => {}
                None if lead && before.is_some_and(|old| old.parent_handle.is_none()) => {}
                _ => return Err(refuse(format!("`{handle}` may make agents only below itself. Give the agent a parent in this project."))),
            }
        }
        if let Some(why) = manifest.env.keys().find_map(|name| crate::harness::env_name_refused(name)) {
            return Err(refuse(why));
        }
        flags_held_to(me, existing.as_ref(), manifest.cli, &manifest.flags)?;
        if manifest.conversation_id.is_some() && manifest.conversation_id != before.and_then(|old| old.conversation_id.clone()) {
            return Err(refuse("Ask a person to choose or import a conversation."));
        }
        if manifest.policy.allow_token_pool && before.is_some_and(|old| !old.policy.allow_token_pool) {
            if from_tree {
                return Err(refuse("Ask a person to turn on the Token Pool. You can turn it off."));
            }
            manifest.policy.allow_token_pool = false;
        }
        if manifest.policy.trust_project && !before.is_some_and(|old| old.policy.trust_project) {
            return Err(refuse("Only a person can approve Pi project files."));
        }
        if manifest.policy.account_mcp && !before.is_some_and(|old| old.policy.account_mcp) {
            if from_tree {
                return Err(refuse("Ask a person to turn on account connectors. You can leave them off."));
            }
            manifest.policy.account_mcp = false;
        }
        if manifest.policy.kept_prompt == olo_armada_proto::KeptPrompt::Yes {
            if from_tree && !before.is_some_and(|old| old.policy.kept_prompt == olo_armada_proto::KeptPrompt::Yes) {
                return Err(refuse("Ask a person to choose Yes for a command Claude Code reserves for them. You can set No or Leave."));
            }
            manifest.policy.kept_prompt = before.map_or_else(Default::default, |old| old.policy.kept_prompt);
        }
        narrow_to_maker(manifest, me);
        let changed = match before {
            None => named_sandbox,
            Some(old) => crate::harness::codex_sandbox_named(manifest) != crate::harness::codex_sandbox_named(old)
                || (crate::harness::codex_sandbox_of(old).is_some() && crate::harness::codex_sandbox_of(manifest).is_none()),
        };
        if changed {
            return Err(a_persons_sandbox(&manifest.handle, before.and_then(crate::harness::codex_sandbox_named).as_deref()));
        }
        Ok(())
    }

    /// Whether `who` may make request `req`; what it asks may be narrowed to what it may
    /// see (a cursor is its own).
    pub(crate) fn authorize(&self, who: &Who, req: &mut Request) -> Result<(), Refusal> {
        let Who::Agent(me) = who else { return Ok(()) };
        let tree = me.manifest.tree_id.clone();
        let handle = me.manifest.handle.clone();
        let lead = self.tree_owner(&tree).as_deref() == Some(handle.as_str());
        let own = |t: &str| if t == tree { Ok(()) } else { Err(refuse(format!("`{handle}` may act only in its own project, `{tree}`"))) };
        let lead_only = |what: &str| if lead { Ok(()) } else { Err(refuse(format!("only the project’s lead may {what}"))) };
        let on = |h: &str| if self.may_act_on(me, h) { Ok(()) } else { Err(refuse(format!("`{handle}` may not act on `{h}`"))) };
        // (Its own prompts are a person's, or its lead's, to answer.)
        let on_other = |h: &str| if h == handle { Err(refuse("an agent can’t answer its own prompts")) } else { on(h) };
        let no_terminal = |t: &str, h: &str| if self.is_persons_terminal(t, h) { Err(refuse(format!("`{h}` is a person’s terminal: no agent types in it"))) } else { Ok(()) };
        // (A reminder is a standing instruction, given again at every compaction: set by
        // those who direct the agent, a person, the agent itself or one above it. A peer's,
        // or one below's set on its lead, was its lead's orders from then on.)
        let remind = |h: &str| {
            if self.may_act_on(me, h) { Ok(()) } else { Err(refuse(format!("`{handle}` may set a reminder only on itself or an agent below it: send `{h}` a message instead"))) }
        };
        match req {
            Request::ElevationPrepare { .. } | Request::ElevationFinish { .. } | Request::ElevationEnd { .. } => Err(("elevate_is_a_persons".into(), "Only a person can change an agent’s elevation.".into())),
            Request::DaemonStatus | Request::TempUsage | Request::WhoAmI { .. } | Request::SlotList | Request::LockList | Request::TreeList | Request::ScreenList | Request::PinKinds => Ok(()),
            // (Of itself alone: it names no agent, and is taken as the asker's.)
            Request::AgentHook { .. } | Request::AgentHookWait { .. } => Ok(()),
            Request::DaemonHold { .. } => lead_only("hold the daemon’s updates"),

            Request::TreeGet { tree_id } | Request::TreeExport { tree_id } => own(tree_id),
            Request::TreeUp { tree_id, .. } => own(tree_id).and(lead_only("start the whole project")),
            Request::TreeDrain { selector, .. } | Request::TreeRestore { selector, .. } => own(&selector.tree_id).and(lead_only("drain or restore the project")),

            Request::Manage { tree_id, scope, selection, change } => {
                use olo_armada_proto::integrations::{Change, Mcp, Scope, Selection};
                self.require_project_owner(me, tree_id)?;
                if *scope != Scope::Project || !matches!(selection, Selection::Projects(ids) if ids.as_slice() == [tree_id.as_str()])
                    || matches!(change, Change::Server(Mcp::SignIn { .. } | Mcp::Finish { .. } | Mcp::Cancel { .. })) {
                    return Err(refuse("Only a person can manage shared entries or sign in."));
                }
                Ok(())
            }
            Request::Mcp { scope, tree_id, change } => {
                use olo_armada_proto::integrations::{Mcp, Scope};
                self.require_project_owner(me, tree_id)?;
                if *scope == Scope::Host || matches!(change, Mcp::SignIn { .. } | Mcp::Finish { .. } | Mcp::Cancel { .. }) {
                    return Err(refuse("Only a person can manage host servers or sign in."));
                }
                Ok(())
            }
            Request::Skill { scope, tree_id, .. } => {
                self.require_project_owner(me, tree_id)?;
                if *scope == olo_armada_proto::integrations::Scope::Host {
                    return Err(refuse("Only a person can manage host skills."));
                }
                Ok(())
            }
            Request::AgentHarnessPreview { tree_id, .. } | Request::AgentHarnessChange { tree_id, .. } => self.require_project_owner(me, tree_id),
            Request::AgentList { tree_id, .. } => {
                if tree_id.is_none() {
                    *tree_id = Some(tree.clone());
                }
                own(tree_id.as_deref().unwrap_or_default())
            }
            Request::TreeCreate { manifest } => self.require_project_owner(me, &manifest.tree_id),
            Request::ProjectEdit { tree_id, .. } => self.require_project_owner(me, tree_id),
            Request::AgentUpsert { manifest, .. } => {
                own(&manifest.tree_id)?;
                let sandbox = crate::harness::codex_sandbox_named(manifest);
                // A lead can read its own entry. Never copy a kind’s private environment into it.
                let own_env = (manifest.handle == handle).then(|| manifest.env.clone());
                self.with_kind(manifest);
                if let Some(env) = own_env {
                    manifest.env = env;
                }
                self.check_agent_entry(me, manifest, sandbox.is_some(), false)
            }
            Request::AgentStart { tree_id, handle: h } | Request::AgentFork { tree_id, handle: h, .. } | Request::AgentRead { tree_id, handle: h, .. } => own(tree_id).and(on(h)),
            Request::AgentStop { tree_id, handle: h, .. } => own(tree_id).and(on(h)),
            // (What a prune would remove: asked by who may prune, and nobody else.)
            Request::AgentPrune { tree_id, handle: h, .. } | Request::AgentPruneWhat { tree_id, handle: h } => own(tree_id).and(lead_only("prune an agent")).and(on(h)),
            Request::AgentAckDrain { tree_id, handle: h } | Request::AgentSetWaitState { tree_id, handle: h, .. } | Request::AgentSetStatusNote { tree_id, handle: h, .. } => own(tree_id).and(on(h)),
            Request::AgentSetAssist { tree_id, handle: h, full_permissions, account_mcp, .. } => {
                own(tree_id).and(on(h))?;
                if *h == handle && !self.is_project_owner(me) {
                    return Err(refuse("an agent can’t change its own assistance"));
                }
                // (Switching them on widens what an agent can do as the account, its Slack and
                // its calendar among it: a person's to choose, never an agent's, its lead's
                // included. Off is anyone's above it.)
                if *account_mcp == Some(true) {
                    return Err(refuse(format!(
                        "Ask a person to switch on the account’s MCP connectors for `{h}`. You can switch them off with `--account-mcp off`."
                    )));
                }
                if full_permissions.is_some_and(|v| v && !me.manifest.policy.full_permissions) {
                    return Err(refuse("an agent can’t give more than it has"));
                }
                // (Full Permissions sets a Codex agent's sandbox aside: one a person gave it is
                // theirs to set aside, never an agent's, a lead's included.)
                if *full_permissions == Some(true)
                    && let Ok(agent) = self.db.get_agent(tree_id, h)
                    && let Some(sandbox) = crate::harness::codex_sandbox_of(&agent.manifest)
                {
                    return Err(a_persons_sandbox(h, Some(&sandbox)));
                }
                Ok(())
            }

            Request::AgentSetAdvanced { tree_id, handle: h, allow_token_pool, kept_prompt, .. } => {
                own(tree_id).and(on(h))?;
                if *h == handle && !self.is_project_owner(me) {
                    return Err(refuse("an agent can’t change its own settings"));
                }
                // (Turned off by whoever may change it; on, by a person alone.)
                if *allow_token_pool == Some(true) {
                    return Err(refuse("Ask a person to turn on the Token Pool. You can turn it off."));
                }
                // (It lets through the one check Claude Code keeps in every mode, and the
                // command can delete from `/`: a person's, as `--account-mcp on` is.)
                if *kept_prompt == Some(olo_armada_proto::KeptPrompt::Yes) {
                    return Err(refuse("Ask a person to choose Yes for a command Claude Code reserves for them. You can set No or Leave."));
                }
                Ok(())
            }
            // The named lead can edit its own entry. Denied tools stay denied.
            Request::AgentSetEntry { tree_id, handle: h, allow_tools, flags, .. } => {
                own(tree_id).and(on(h))?;
                if *h == handle && !self.is_project_owner(me) {
                    return Err(refuse("an agent can’t change its own entry"));
                }
                if let Some(tool) = allow_tools.iter().find(|t| me.manifest.policy.deny_tools.contains(t)) {
                    return Err(refuse(format!("`{handle}` is denied `{tool}` itself, so it can’t give it to `{h}`: a person can")));
                }
                match (flags, self.db.get_agent(tree_id, h)) {
                    (Some(flags), Ok(existing)) => {
                        flags_held_to(me, Some(&existing), existing.manifest.cli, flags)?;
                        let mut next = existing.manifest.clone();
                        next.flags.clone_from(flags);
                        let named = crate::harness::codex_sandbox_named(&existing.manifest);
                        if crate::harness::codex_sandbox_named(&next) != named
                            || (crate::harness::codex_sandbox_of(&existing.manifest).is_some() && crate::harness::codex_sandbox_of(&next).is_none())
                        {
                            return Err(a_persons_sandbox(h, named.as_deref()));
                        }
                        Ok(())
                    }
                    _ => Ok(()),
                }
            }
            // (Holding Auto Approve back from a box is a person's: an agent may answer a box of
            // one below it, never keep it from being answered.)
            Request::AgentAutoAnswerHold { .. } => Err(refuse("stopping Auto Approve’s countdown is a person’s to do, not an agent’s")),

            Request::Send { selector, pin, .. } => {
                own(&selector.tree_id)?;
                for target in self.select_agents(selector)? {
                    no_terminal(&target.manifest.tree_id, &target.manifest.handle)?;
                    // (Kept as a reminder: a reminder's rule.)
                    if *pin {
                        remind(&target.manifest.handle)?;
                    }
                }
                Ok(())
            }
            // (Within its project, any agent but a person's terminal; to another, lead to lead
            // alone. Nothing else of another project's is any agent's: only this arm looks
            // past its own.)
            Request::Tell { target_tree, target_handle, envelope, .. } => {
                if *target_tree == tree {
                    no_terminal(target_tree, target_handle)
                } else {
                    self.may_tell_across(me, target_tree, target_handle, envelope)
                }
            }
            Request::InboxList { tree_id, handle: h, .. } | Request::InboxUnpin { tree_id, handle: h, .. } => own(tree_id).and(on(h)),
            // (Its own entries alone: the daemon answers any other as never there.)
            Request::InboxGet { tree_id, .. } => own(tree_id),
            // (Who is connected, and what each has in front of them in its own tree: any agent
            // of the tree may ask, Ben's word of 2026-12-08; what it is given is narrowed.)
            Request::PeopleHere { tree_id } => own(tree_id),
            // (A reminder set by those who direct its agent, as `Send { pin }` sets one;
            // changed or removed by whoever set it, or one above its agent, never a
            // person's but by a person: the engine's `may_change_reminder`; given again as
            // `VerbCompact` gives every one.)
            Request::ReminderAdd { tree_id, handle: h, .. } => own(tree_id).and(no_terminal(tree_id, h)).and(remind(h)),
            Request::ReminderEdit { tree_id, handle: h, .. } | Request::ReminderRemove { tree_id, handle: h, .. } => own(tree_id).and(on(h)),
            Request::ReminderGive { tree_id, handle: h, .. } => own(tree_id).and(on(h)).and(no_terminal(tree_id, h)),
            Request::Approve { tree_id, handle: h, .. }
            | Request::AnswerQuestion { tree_id, handle: h, .. }
            | Request::SlowMenuAction { tree_id, handle: h, .. }
            | Request::SendKey { tree_id, handle: h, .. } => own(tree_id).and(on_other(h)).and(no_terminal(tree_id, h)),
            Request::VerbGoal { tree_id, handle: h, .. } => {
                own(tree_id)?;
                lead_only("manage goals")?;
                if me.lineage.is_fork || h == &handle {
                    return Err(refuse("Only the project lead can set goals for other agents."));
                }
                no_terminal(tree_id, h)
            }
            Request::VerbCompact { tree_id, handle: h } | Request::VerbSetEffort { tree_id, handle: h, .. } | Request::VerbContext { tree_id, handle: h } => {
                own(tree_id).and(on(h)).and(no_terminal(tree_id, h))
            }

            // (Whom it may read, as `AgentRead`: below it, or any where it is the lead; never a
            // person's terminal; never itself, which waits for nothing of its own.)
            Request::Wait { tree_id, handles, .. } => {
                own(tree_id)?;
                for h in handles.iter() {
                    if *h == handle {
                        return Err(refuse("an agent can’t wait for itself"));
                    }
                    on(h)?;
                }
                Ok(())
            }
            Request::Last { tree_id, handle: h } => own(tree_id).and(on(h)),
            Request::Watch { tree_id, role_cursor, .. } => {
                own(tree_id)?;
                // (A cursor is its own: another's is never moved.)
                if role_cursor.is_some() {
                    *role_cursor = Some(handle.clone());
                }
                Ok(())
            }

            Request::JobRun { tree_id, output_path, .. } => {
                own(tree_id)?;
                if let Some(path) = output_path.as_deref().filter(|p| p.contains('/') || p.starts_with('.')) {
                    // (Said with where a name of it lands: its own folder's `jobs`.)
                    let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).filter(|n| !n.starts_with('.')).unwrap_or("NAME");
                    let dir = self.agent_dir(&me.agent_id, "jobs").map(|d| d.display().to_string()).unwrap_or_else(|_| "its own folder's `jobs`".into());
                    return Err(refuse(format!("an agent’s job log is named by a file name alone, kept in its own folder: `--out {name}` writes {dir}/{name} (`{path}` is a path)")));
                }
                Ok(())
            }
            Request::Port { tree_id, .. } => {
                own(tree_id)?;
                lead_only("manage port forwards")
            }
            Request::AppPort { .. } => Err(refuse("Only a connected app can report a local port.")),
            Request::JobList { tree_id, .. } | Request::JobHistory { tree_id, .. } => own(tree_id),
            // (Archived and put back by cancel's rule: its own jobs, those of the agents below
            // it, and, the lead, any of its project's. All or none: one not its own refuses
            // the lot.)
            Request::JobArchive { job_ids, archived } => {
                for id in job_ids.iter() {
                    let job = self.db.get_job(id).ok().flatten().ok_or_else(|| refuse(format!("no job `{id}`")))?;
                    own(&job.tree_id)?;
                    if !lead && !job.requested_by.as_deref().is_some_and(|by| by == handle || self.is_below(&tree, by, &handle)) {
                        let whose = job.requested_by.as_deref().map_or_else(|| "nobody's".to_owned(), |by| format!("{by}'s"));
                        let verb = if *archived { "archive" } else { "put back" };
                        return Err(refuse(format!("an agent may {verb} its own jobs and those of the agents below it: job `{}` is {whose}. Nothing was {}", job.name, if *archived { "archived" } else { "put back" })));
                    }
                }
                Ok(())
            }
            // (Those it may archive, the engine's to choose: `may_read_job`.)
            Request::JobArchiveEnded { tree_id } => own(tree_id),
            // (Run Again is a person's: what an agent runs it asks for itself.)
            Request::JobRerun { .. } => Err(refuse("Run Again is a person’s: an agent runs a job again by asking for it, with `oa job run`")),
            // (Tree-wide, as `job list` is: its command, folder and log are for those who may
            // read it alone, the engine's `job_as_seen`.)
            Request::JobShow { job_id } => {
                let job = self.db.get_job(job_id).ok().flatten().ok_or_else(|| refuse(format!("no job `{job_id}`")))?;
                own(&job.tree_id)
            }
            // (A tree's own slot rations its agents alone: any of them sets it, as a host's
            // slot is any agent's, told in that tree alone, `slot_size`; another tree's, not.)
            Request::SlotConfigureTree { tree_id, .. } => own(tree_id),
            // (Typed at a job's terminal: its asker's, one above it, or the project's lead, as
            // Cancel is; never a sibling's. A person types at it in the app.)
            Request::JobInput { job_id, .. } => {
                let job = self.db.get_job(job_id).ok().flatten().ok_or_else(|| refuse(format!("no job `{job_id}`")))?;
                own(&job.tree_id)?;
                if !lead && !job.requested_by.as_deref().is_some_and(|by| by == handle || self.is_below(&tree, by, &handle)) {
                    return Err(refuse("an agent types at its own jobs’ terminals and those of the agents below it"));
                }
                Ok(())
            }
            Request::JobCancel { job_id } | Request::JobWait { job_id, .. } => {
                let job = self.db.get_job(job_id).map_err(|e| e.refusal())?.ok_or_else(|| refuse(crate::jobs::no_job(job_id)))?;
                own(&job.tree_id)?;
                let mine = job.requested_by.as_deref().is_some_and(|by| by == handle || self.is_below(&tree, by, &handle));
                if matches!(req, Request::JobCancel { .. }) && !lead && !mine {
                    return Err(refuse("an agent may cancel its own jobs and those of the agents below it"));
                }
                Ok(())
            }
            Request::SlotAcquire { holder, .. } | Request::SlotRelease { holder, .. } => {
                if !holder.starts_with(&format!("{handle}:")) {
                    *holder = format!("{handle}:{holder}");
                }
                Ok(())
            }
            // (A slot's size is any agent's to set, and a person's terminal's: told in every
            // tree, `slot_size`. Ben, 2026-12-08: "make it so that agents can change the
            // slots we're not trying to "lock it down" we trust agents for stuff like that".)
            Request::SlotConfigure { .. } => Ok(()),

            Request::PinList { tree_id }
            | Request::PinSet { tree_id, .. }
            | Request::PinPlace { tree_id, .. }
            | Request::PinUpdating { tree_id, .. }
            | Request::PinData { tree_id, .. }
            | Request::PinRemove { tree_id, .. }
            | Request::PinFold { tree_id, .. }
            | Request::PinLook { tree_id, .. }
            // (Its own pin's or, the lead, any: the engine says which. An agent's ask taken
            // back is its own; a person's Got It is theirs, never an agent's.)
            | Request::PinAnswer { tree_id, .. }
            | Request::PinAttention { tree_id, .. }
            | Request::PinAction { tree_id, .. }
            | Request::PinSource { tree_id, .. }
            | Request::PinFileRemove { tree_id, .. } => own(tree_id),
            // (Its lead every item; another agent what it sent: `files::request`.)
            Request::DeliveryList { tree_id } | Request::DeliveryRemove { tree_id, .. } => own(tree_id),
            Request::ActivityList { tree_id, .. } | Request::ActivityMark { tree_id, .. } | Request::ActivityDetail { tree_id, .. } => own(tree_id),
            Request::BoardGet { tree_id } | Request::BoardAdd { tree_id, .. } | Request::BoardRemove { tree_id, .. } | Request::BoardMove { tree_id, .. } => own(tree_id),

            Request::ScreenCreate { assign_agent, .. } => {
                let whose = assign_agent.get_or_insert_with(|| handle.clone()).clone();
                // (Its tree's agents by name alone: "TREE/HANDLE" is read as another's when the
                // screen is made, whatever was checked here.)
                if whose.contains('/') {
                    return Err(refuse("an agent names a screen’s agent by its handle alone"));
                }
                on(&whose)
            }
            Request::ScreenStop { screen_id } | Request::ScreenVaultList { screen_id } | Request::ScreenVaultFill { screen_id, .. } => self.screen_is_for(me, screen_id),
            Request::ScreenGuardedVaultFill { screen_id, destination: olo_armada_proto::ScreenFillDestination::Find(_), .. } => self.screen_is_for(me, screen_id),
            Request::ScreenFillTarget { .. } | Request::ScreenGuardedVaultFill { .. } | Request::ScreenGuardedPasteSecret { .. } => {
                Err(refuse("an agent must name the field on its own screen and fill it from its project’s Vault"))
            }
            Request::ScreenAssign { .. } => Err(refuse("a screen is its agent’s from when it starts: start one for the agent instead")),
            // (A reference is read with the account's own `op`, which reaches whatever the
            // account may: a person's to ask. An agent's screen is filled from its project's
            // Vault.)
            Request::ScreenPasteSecret { secret_value: None, .. } => {
                Err(refuse("an agent’s screen is filled from its project’s Vault: a password reference is read for a person alone"))
            }
            Request::ScreenPasteSecret { tree_id, handle: h, screen_id, .. } => own(tree_id).and(on(h)).and(self.screen_is_for(me, screen_id)),

            // (A project's Vault is every agent's of it: any of them lists it, adds to it and
            // reads it; what one may remove, and what it may say an item came from, the
            // engine says. A share, an older sender's, is answered there in words.)
            Request::VaultList { tree_id, .. }
            | Request::VaultSign { tree_id, .. }
            | Request::VaultImport { tree_id, .. }
            | Request::VaultRemove { tree_id, .. }
            | Request::VaultGrant { tree_id, .. }
            | Request::VaultRevoke { tree_id, .. } => own(tree_id),
            Request::VaultRead { tree_id, screen_id, .. } => {
                own(tree_id)?;
                // (A screen's program asks through its agent's socket: as that agent.)
                *screen_id = None;
                Ok(())
            }
            Request::VaultShare { .. } => Err(("vault_share_is_a_persons".into(), "Only people can change Vault sharing.".into())),

            // A person's alone: signing in, the pool, the skills, profiles and presence, the host's
            // folders, terminals' input, colours and what their programs copied, making trees
            // and handing them over, importing sessions from anywhere on the host, choosing the
            // conversation an agent resumes and reading the first words of each
            // (ARMADA-HOST-20), what people pasted into agents.
            Request::ProjectCreate { .. } => Err(refuse("Ask a person to create a project. The named lead can rename or move its own project.")),
            Request::TreeAdopt { .. } => Err(refuse("Ask a person to choose a different project lead.")),
            Request::SessionList { .. } | Request::SessionUse { .. } | Request::SessionImport { .. } => Err(refuse("Ask a person to choose or import a conversation. Updating an agent’s entry keeps its conversation.")),
            Request::Hello { .. }
            | Request::PastedList { .. }
            | Request::PastedRemove { .. }
            | Request::FsList { .. }
            | Request::PathLimitsRemove
            | Request::HostSyncRetry
            | Request::VaultAllowSsh { .. }
            | Request::VaultSigningGrant { .. }
            | Request::VaultPublicKey { .. }
            | Request::VaultReserve { .. }
            | Request::VaultActivate
            | Request::VaultImportPrivate(_)
            | Request::VaultRemoveMany { .. }
            | Request::TempClean { .. }
            | Request::MessageHistory { .. }
            | Request::ProfileGet { .. }
            | Request::ProfileSave { .. }
            | Request::PresenceUpdate { .. }
            | Request::PresenceList
            // (A pin drawn for its agent is the person's app's answer: an agent's would be a
            // picture of its own making shown as the person's.)
            | Request::PinDrawn { .. }
            | Request::NotificationsDrain { .. }
            | Request::AnswerCurrent(_)
            | Request::PtyAttach { .. }
            | Request::PtyInput { .. }
            | Request::PtyCopyTake { .. }
            | Request::PtyResize { .. }
            | Request::PtyColors { .. }
            | Request::PtyDetach { .. }
            | Request::PoolStatus
            | Request::PoolAccountUpsert { .. }
            | Request::PoolAccountSetEnabled { .. }
            | Request::PoolAccountRemove { .. }
            | Request::AgentProgram(_)
            | Request::ProviderList
            | Request::ProviderAccounts(_)
            | Request::ProviderSetPoolEnabled { .. }
            | Request::ProviderLoginStart { .. }
            | Request::ProviderSkillsInstall { .. }
            | Request::AgyAuthStatus
            | Request::AgyLoginStart
            | Request::AgyLoginPoll { .. }
            | Request::AgyLoginSubmitCode { .. }
            | Request::AgyLoginCancel { .. } => Err(refuse(if self.is_persons_terminal(&tree, &handle) {
                // (Ben ran `oa` in his terminal in the app and was told it was an agent.)
                format!(
                    "`{handle}` is a terminal inside Olo Agent Armada, and what runs in it asks as that terminal, not as you: this is a person’s to do, in the Olo Agent Armada app or with `oa` in a terminal outside Armada (your own login, or ssh to this host)"
                )
            } else {
                format!("`{handle}` is an agent, and this is a person’s to do")
            })),
        }
    }

    /// Whether screen `screen_id` is one `me` may use: its own or one below it (any of its
    /// tree's, for the lead).
    fn screen_is_for(&self, me: &StoredAgent, screen_id: &str) -> Result<(), Refusal> {
        match self.screen_owner(screen_id) {
            Some((tree, h)) if tree == me.manifest.tree_id && self.may_act_on(me, &h) => Ok(()),
            _ => Err(refuse(format!("screen `{screen_id}` isn’t one that `{}` may act on", me.manifest.handle))),
        }
    }

    /// A job's event as `who` sees it: where it may not read the job ([`Self::may_read_job`]),
    /// its payload as `oa job show` gives it ([`crate::jobs::job_as_seen`]) and its line
    /// without its log's path (an older build's too: its payload is the job, or names it).
    /// One that says no job is said as no one's.
    fn job_event_as_seen(&self, who: &Who, e: &mut olo_armada_proto::ArmadaEvent) {
        use olo_armada_proto::{EventKind, JobRecord};
        if !matches!(e.kind, EventKind::JobStarted | EventKind::JobFinished) {
            return;
        }
        let job = serde_json::from_value::<JobRecord>(e.payload.clone())
            .ok()
            .or_else(|| e.payload.get("job_id").and_then(|v| v.as_str()).and_then(|id| self.db.get_job(id).ok().flatten()));
        let Some(job) = job else {
            e.payload = serde_json::Value::Null;
            e.summary = "a job's event".into();
            return;
        };
        if self.may_read_job(who, &job) {
            return;
        }
        let seen = crate::jobs::job_as_seen(job, false);
        e.summary = match (e.kind, seen.status) {
            (EventKind::JobStarted, _) => format!("job `{}` started", seen.name),
            (_, olo_armada_proto::JobStatus::Queued | olo_armada_proto::JobStatus::Running) => format!("job `{}` ended", seen.name),
            _ => format!("job `{}` {}", seen.name, crate::jobs::how_it_ended(&seen)),
        };
        e.payload = serde_json::to_value(&seen).unwrap_or_default();
    }

    /// Whether agent `me` may read the screen tail and held message words of an unknown-screen
    /// stall belonging to `handle` in its own tree: the tree's lead or an agent strictly above
    /// `handle` alone, never the stalled agent itself or siblings.
    fn may_read_unknown_screen_tail(&self, me: &StoredAgent, handle: Option<&str>) -> bool {
        let tree = &me.manifest.tree_id;
        let mine = me.manifest.handle.as_str();
        self.tree_owner(tree).as_deref() == Some(mine) || handle.is_some_and(|h| self.is_below(tree, h, mine))
    }

    /// An unknown-screen stall event as agent `me` sees it: the screen's last lines (which
    /// may show an account header or prompt context) and the held message's words are for the
    /// stalled agent's lead (or a person) alone, never for siblings or other subagents.
    pub(super) fn unknown_screen_event_as_seen(&self, me: &StoredAgent, e: &mut olo_armada_proto::ArmadaEvent) {
        if e.kind != olo_armada_proto::EventKind::DaemonNotice || e.payload.get("unknown_screen_hold").and_then(|v| v.as_bool()) != Some(true) {
            return;
        }
        if !self.may_read_unknown_screen_tail(me, e.handle.as_deref()) {
            let count = e.payload.get("messages_kept").and_then(|v| v.as_u64()).unwrap_or(1);
            if let Some(map) = e.payload.as_object_mut() {
                map.remove("screen_tail");
                map.remove("first_words");
                map.remove("oldest_sender");
            }
            if let Some(handle) = e.handle.as_deref() {
                let kept_said = if count == 1 { "1 message".to_owned() } else { format!("{count} messages") };
                e.summary = format!("{handle}: {kept_said} kept behind an unknown screen");
            }
        }
    }

    /// What an agent is answered, narrowed to what it may see: its own tree alone, and no
    /// other agent's environment.
    pub(crate) fn narrow(&self, who: &Who, data: &mut ResponseData) {
        // (A person, to anyone, is who and how the host knows them: never their email or
        // their key's fingerprint, in what an older daemon kept whole too. The audit log keeps
        // them; a person's own profile their email, `ProfileGet`.)
        match data {
            ResponseData::Events { events, .. } => events.iter_mut().for_each(|e| olo_armada_proto::people_as_told(&mut e.payload)),
            ResponseData::Inbox(items) => items.iter_mut().for_each(|i| i.envelope = i.envelope.as_told()),
            ResponseData::InboxEntry(item) | ResponseData::Reminder { item, .. } => item.envelope = item.envelope.as_told(),
            _ => {}
        }
        let Who::Agent(me) = who else { return };
        let tree = me.manifest.tree_id.as_str();
        match data {
            // (Its own project; to its lead, every other too with the lead it may write to, its
            // name and how many run there, never its folder or what needs a person there.)
            ResponseData::Trees(trees) | ResponseData::Project { trees, .. } => {
                let leads = trees.iter().any(|t| t.tree_id == tree && t.lead.as_deref() == Some(me.manifest.handle.as_str()));
                trees.retain(|t| t.tree_id == tree || leads);
                for other in trees.iter_mut().filter(|t| t.tree_id != tree) {
                    other.root_cwd.clear();
                    other.owner_role_handle = None;
                    other.attention_count = 0;
                    other.pins_wanting = 0;
                }
            }
            ResponseData::TreeManifest(manifest) => {
                // (Another's environment and brief are theirs, and a kind's environment may
                // hold a provider's key: the daemon gives each what it is to have as it
                // starts. A lead’s writeback restores the omitted fields.)
                for agent in &mut manifest.agents {
                    if agent.handle != me.manifest.handle {
                        agent.env.clear();
                        agent.brief_path = None;
                        agent.brief_text = None;
                    }
                }
                for template in &mut manifest.templates {
                    template.env.clear();
                }
            }
            ResponseData::Agents(agents) => agents.retain(|a| a.tree_id == tree),
            ResponseData::Screens(screens) => screens.retain(|s| self.screen_is_for(me, &s.screen_id).is_ok()),
            // (An event as the agent may read it: a job's command, folder and log blanked where
            // the job isn't its own, above it, or its tree's lead's; who did what without how
            // the host knew them, a person's to read, as in its Activity below. One arm for
            // both: a second for the same answer is never reached. A person in it is narrowed
            // for anyone, above.)
            ResponseData::Events { events, .. } => {
                for event in events {
                    self.job_event_as_seen(who, event);
                    self.unknown_screen_event_as_seen(me, event);
                    if let Some(map) = event.payload.as_object_mut() {
                        map.remove("by_known");
                    }
                }
            }
            // (The host's slots and its own tree's; a holder of its own tree by its handle, of
            // another by its tree and handle, a person's and a job's as they are.)
            ResponseData::Slots(slots) => {
                let own = format!("{tree}/");
                slots.retain(|s| !s.name.contains('/') || s.name.starts_with(&own));
                for slot in slots {
                    slot.held_by.iter_mut().chain(slot.queued.iter_mut()).for_each(|h| holder_as_seen(tree, h));
                }
            }
            ResponseData::Locks(locks) => {
                for lock in locks {
                    lock.held_by.iter_mut().chain(lock.queued.iter_mut()).for_each(|h| holder_as_seen(tree, h));
                }
            }
            // (A wait's happenings are typed from an event, never its payload: who ended, its
            // words, its box or refused call, its state. Nothing of them is a person's; a field
            // that could hold one is narrowed here.)
            ResponseData::Waited(_) | ResponseData::Last(_) => {}
            // (Who is connected, to an agent: who, and what they have in front of them in its
            // own tree (`presence::People::here` gives no other's). How the host knows them,
            // since when and by which way in are a person's to read. Presence, profiles and
            // the push stream are refused to it; it is told nothing as people come and go.)
            ResponseData::PeopleHere(people) => {
                for person in people {
                    person.known_by = None;
                    person.connected_at = None;
                    person.ways_in.clear();
                }
            }
            // (Who did what in its Activity, to an agent: who, as who is here is; how the host
            // knew them is a person's to read, in the list and in the events alike.)
            ResponseData::Activity(page) => {
                for item in page.items.iter_mut().chain(page.news.iter_mut()) {
                    item.known_by = None;
                    if let Some(answered) = item.answered_by.as_mut() {
                        answered.known_by = None;
                    }
                }
            }
            ResponseData::ActivityDetail(detail) => {
                if let Some(olo_armada_proto::activity::DetailAnsweredBy::Person { known_by, .. }) = detail.answered_by.as_mut() {
                    *known_by = None;
                }
                if let Some(stalled) = detail.unknown_screen.as_mut() {
                    let handle = (!stalled.handle.is_empty()).then_some(stalled.handle.as_str());
                    if !self.may_read_unknown_screen_tail(me, handle) {
                        stalled.screen_tail.clear();
                        stalled.screen_blank = false;
                        stalled.first_words.clear();
                    }
                }
            }
            _ => {}
        }
    }
}

/// A slot's or a lock's holder (`TREE/HANDLE:PID`, `@NAME:PID`, a job's id) as an agent of
/// `tree` sees it: one of its own tree's by its handle alone.
fn holder_as_seen(tree: &str, holder: &mut String) {
    if let Some(rest) = holder.strip_prefix(tree).and_then(|r| r.strip_prefix('/')) {
        *holder = rest.to_owned();
    }
}

/// Keep the caller and destination of a stop together. A new run under the
/// same handle must never inherit a pending request.
pub(super) struct ScreenStop<'a> {
    caller: &'a CallerContext,
    sender: Option<Arc<Endpoint>>,
    target: Option<Arc<Endpoint>>,
    id: String,
}

impl<'a> ScreenStop<'a> {
    pub(super) fn prepare(engine: &ArmadaEngine, caller: &'a CallerContext, who: &Who, mut id: String) -> Result<Self, Refusal> {
        let invalid = || refuse("Use the screen name in your current run or the exact screen ID from oa screen list.");
        let sender = match (&caller.principal, who) {
            (Principal::Operator, Who::Person) => None,
            (Principal::Agent { agent_id, spawn }, Who::Agent(me)) => {
                let ep = engine
                    .endpoints
                    .of_principal(agent_id, *spawn)
                    .filter(|ep| ep.agent_id == me.agent_id && ep.tree_id == me.manifest.tree_id && ep.handle == me.manifest.handle)
                    .ok_or_else(|| refuse("this run of the agent has ended"))?;
                Some(ep)
            }
            _ => return Err(refuse("who is asking isn’t known")),
        };

        let target = if let Some((name, run)) = id.split_once('@') {
            // Older helpers accepted leading underscores and hyphens. Let
            // the installed helper validate the name in an exact ID.
            if name.trim().is_empty() || run.is_empty() || run.contains('@') {
                return Err(invalid());
            }
            engine.endpoints.of_run(run)
        } else if let Some(ep) = &sender {
            // Match olo-screen's valid_name for the new shorthand. screen_name
            // would change case and turn spaces into hyphens.
            if id.len() > 40 || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric) || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
                return Err(invalid());
            }
            let run = ep.run.file_name().and_then(|n| n.to_str()).ok_or_else(invalid)?;
            id.push('@');
            id.push_str(run);
            Some(ep.clone())
        } else {
            None
        };

        // An agent gets the same refusal for an absent run as for one it cannot use.
        let mut request = Request::ScreenStop { screen_id: id };
        engine.authorize(who, &mut request)?;
        let Request::ScreenStop { screen_id: id } = request else { unreachable!() };
        if target.is_none() && id.contains('@') {
            return Err(("not_found".into(), format!("screen `{id}` not found")));
        }
        Ok(Self { caller, sender, target, id })
    }

    pub(super) fn dispatch<T>(self, engine: &ArmadaEngine, stop: impl FnOnce(Option<&Endpoint>, &str, &str) -> Result<T, Refusal>) -> Result<T, Refusal> {
        let unavailable = || refuse("This screen ID is unavailable.");
        engine.check_fork_write_guard(self.caller, &Request::ScreenStop { screen_id: self.id.clone() })?;
        let who = engine.who(self.caller)?;
        let current = |ep: &Arc<Endpoint>| {
            engine.db.get_agent(&ep.tree_id, &ep.handle).is_ok_and(|owner| owner.agent_id == ep.agent_id)
                && engine.endpoints.get(&ep.tree_id, &ep.handle).is_some_and(|now| Arc::ptr_eq(ep, &now) && !now.is_closed())
        };
        if let Who::Agent(me) = &who {
            let sender = self.sender.as_ref().ok_or_else(unavailable)?;
            let target = self.target.as_ref().ok_or_else(unavailable)?;
            if sender.tree_id != me.manifest.tree_id
                || sender.handle != me.manifest.handle
                || target.tree_id != sender.tree_id
                || !engine.may_act_on(me, &target.handle)
                || (!Arc::ptr_eq(sender, target) && !current(sender))
            {
                return Err(unavailable());
            }
        }
        match (&self.target, self.id.split_once('@')) {
            (Some(ep), Some((name, run))) if ep.run.file_name().and_then(|n| n.to_str()) == Some(run) && current(ep) => stop(Some(ep), name, &self.id),
            (None, None) if matches!(who, Who::Person) => stop(None, &self.id, &self.id),
            _ => Err(unavailable()),
        }
    }
}

#[cfg(test)]
mod screen_stop_tests {
    use super::*;
    use crate::engine::tests::{agent_caller, project, test_engine};
    use olo_armada_proto::AgentManifest;

    fn prepare<'a>(engine: &ArmadaEngine, caller: &'a CallerContext, name: &str) -> Result<ScreenStop<'a>, Refusal> {
        let who = engine.who(caller)?;
        engine.check_fork_write_guard(caller, &Request::ScreenStop { screen_id: name.into() })?;
        ScreenStop::prepare(engine, caller, &who, name.into())
    }

    fn listed(engine: &ArmadaEngine, tree: &str, handle: &str) -> String {
        let ep = engine.endpoints.get(tree, handle).unwrap();
        format!("amber@{}", ep.run.file_name().unwrap().to_str().unwrap())
    }

    #[test]
    fn screen_stop_short_name_stays_in_the_callers_run() {
        let (engine, dir) = test_engine();
        for handle in ["fern", "iris"] {
            engine.db.upsert_agent(&AgentManifest::minimal("t", handle, CliKind::Command, dir.to_str().unwrap())).unwrap();
        }
        let fern = agent_caller(&engine, "t", "fern");
        let iris = agent_caller(&engine, "t", "iris");
        let first = listed(&engine, "t", "fern");
        let second = listed(&engine, "t", "iris");
        assert_ne!(first, second);
        let resolve = |caller: &CallerContext, name: &str| {
            prepare(&engine, caller, name)?.dispatch(&engine, |ep, base, id| {
                assert_eq!(base, "amber");
                assert_eq!(ep.map(Endpoint::principal).unwrap_or(Principal::Operator), caller.principal);
                Ok(id.to_owned())
            })
        };
        assert_eq!(resolve(&CallerContext::operator(), "amber").unwrap(), "amber");
        assert_eq!(resolve(&fern, &first).unwrap(), first);
        assert_eq!(resolve(&fern, "amber").unwrap(), first);
        assert_eq!(resolve(&iris, "amber").unwrap(), second);
        let (_, reason) = resolve(&fern, &second).unwrap_err();
        assert!(!reason.contains("iris"));
        let (_, missing) = resolve(&fern, "amber@missing").unwrap_err();
        assert_eq!(reason.replace(&second, "ID"), missing.replace("amber@missing", "ID"));

        for why in ["No running screen named amber in this run.", "A person controls this screen."] {
            let result: Result<(), _> = prepare(&engine, &fern, "amber").unwrap().dispatch(&engine, |ep, name, id| {
                assert_eq!(ep.unwrap().principal(), fern.principal);
                assert_eq!((name, id), ("amber", first.as_str()));
                Err(("screen_error".to_owned(), why.to_owned()))
            });
            assert_eq!(result.unwrap_err(), ("screen_error".to_owned(), why.to_owned()));
        }
    }

    #[test]
    fn screen_stop_rejects_bad_ids_and_preserves_owner_checks() {
        let (engine, dir) = test_engine();
        project(&engine, "other");
        let add = |tree: &str, handle: &str, parent: Option<&str>| {
            let mut agent = AgentManifest::minimal(tree, handle, CliKind::Command, dir.to_str().unwrap());
            agent.parent_handle = parent.map(str::to_owned);
            engine.db.upsert_agent(&agent).unwrap();
            agent_caller(&engine, tree, handle)
        };
        let fern = add("t", "fern", None);
        let leaf = add("t", "leaf", Some("fern"));
        let _other = add("other", "fern", None);
        let leaf_id = listed(&engine, "t", "leaf");
        let foreign_id = listed(&engine, "other", "fern");
        let run = leaf_id.split_once('@').unwrap().1;
        for bad in ["", " ", " amber", "Amber lake", "-h", "_x", "a/b", "amber@", "@", "amber@missing", &"a".repeat(41), &format!("@{run}"), &format!("amber@old@{run}")] {
            assert!(prepare(&engine, &fern, bad).is_err(), "{bad:?}");
        }
        // The old handler looked up the owner after the last @ and sent the name before the first.
        let reply = engine.handle(olo_armada_proto::RpcEnvelope {
            id: 7,
            caller: fern.clone(),
            request: Request::ScreenStop { screen_id: format!("amber@@{run}") },
        });
        assert_eq!(reply.error_code.as_deref(), Some("forbidden"));
        let Err((code, why)) = prepare(&engine, &fern, &foreign_id) else { panic!("cross-project stop") };
        assert_eq!(code, "forbidden");
        assert!(!why.contains("other"));
        for name in ["amber", "_older", "-older"] {
            let exact = format!("{name}@{run}");
            prepare(&engine, &fern, &exact).unwrap().dispatch(&engine, |ep, base, id| {
                assert_eq!(ep.unwrap().principal(), leaf.principal);
                assert_eq!((base, id), (name, exact.as_str()));
                Ok(())
            }).unwrap();
        }

        let pending = prepare(&engine, &fern, &leaf_id).unwrap();
        engine.db.update_agent("t", "leaf", |a| a.manifest.parent_handle = None).unwrap();
        assert!(pending.dispatch(&engine, never).is_err());
        engine.db.update_agent("t", "leaf", |a| a.manifest.parent_handle = Some("fern".into())).unwrap();
        let pending = prepare(&engine, &fern, &leaf_id).unwrap();
        let missing = prepare(&engine, &fern, &leaf_id).unwrap();
        let own = prepare(&engine, &leaf, "amber").unwrap();
        assert!(engine.db.prune_agent("t", "leaf").unwrap());
        assert!(prepare(&engine, &fern, &leaf_id).is_err());
        assert!(own.dispatch(&engine, never).is_err());
        assert!(missing.dispatch(&engine, never).is_err());
        // Reuse the handle and parent while the old endpoint is still registered.
        let mut replacement = AgentManifest::minimal("t", "leaf", CliKind::Command, dir.to_str().unwrap());
        replacement.parent_handle = Some("fern".into());
        engine.db.upsert_agent(&replacement).unwrap();
        assert_ne!(engine.db.get_agent("t", "leaf").unwrap().agent_id, engine.endpoints.get("t", "leaf").unwrap().agent_id);
        assert!(pending.dispatch(&engine, never).is_err());
        assert!(prepare(&engine, &leaf, "amber").is_err());

        let pending = prepare(&engine, &fern, "amber").unwrap();
        engine.db.update_agent("t", "fern", |a| {
            a.lineage.is_fork = true;
            a.lineage.read_only_fork = true;
        }).unwrap();
        assert!(matches!(pending.dispatch(&engine, never), Err((code, _)) if code == "fork_read_only"));
        assert!(matches!(prepare(&engine, &fern, "amber"), Err((code, _)) if code == "fork_read_only"));
    }

    fn never(_: Option<&Endpoint>, _: &str, _: &str) -> Result<(), Refusal> {
        panic!("a refused stop reached the screen helper")
    }

    #[test]
    fn screen_stop_never_follows_a_replacement_run() {
        let (engine, dir) = test_engine();
        engine.db.upsert_agent(&AgentManifest::minimal("t", "fern", CliKind::Command, dir.to_str().unwrap())).unwrap();
        let old = agent_caller(&engine, "t", "fern");
        let operator = CallerContext::operator();
        let first = listed(&engine, "t", "fern");
        let pending = prepare(&engine, &old, "amber").unwrap();
        let explicit = prepare(&engine, &operator, &first).unwrap();
        engine.endpoints.retire("t", "fern");
        let new = agent_caller(&engine, "t", "fern");
        assert_ne!(listed(&engine, "t", "fern"), first);
        assert!(pending.dispatch(&engine, never).is_err());
        assert!(explicit.dispatch(&engine, never).is_err());
        assert!(prepare(&engine, &new, &first).is_err());
        assert!(prepare(&engine, &old, "amber").is_err());
    }
}
