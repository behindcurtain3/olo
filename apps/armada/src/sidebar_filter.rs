//! Project sidebar search, filters, stopped-row hiding, and tree folding (requests
//! 104, 110, 120, and 136).
//!
//! - Filtering, stopped-row hiding, ancestor keeping, and fold summaries operate over
//!   [`RowKind`] and [`TreeRowInput`] rather than `AgentView` alone, so later row kinds
//!   (such as an agent's Agent Screens in request 143) join the same filter and Show
//!   Stopped choice without a second code path.
//! - [`agent_matches_words`] and [`agent_matches_query`] are public within the crate so
//!   request 105's command palette can reuse the exact same matching rules.
//! - [`filter_row`] is the one shared compact search + Filter menu control used in both
//!   the project sidebar and the Agent Screens tab.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use olo_armada_proto::{AgentState, AgentView, CliKind, TERMINAL_ROLE};
use olo_kit::search::{Facet, FacetValue, Needle, Query, SearchField, keys as facet_keys, set_filter};
use olo_kit::widgets::control;
use olo_kit::{
    Bounds, Child, ClickEvent, Corner, Element, InteractiveElement as _, IntoElement, KeyDownEvent, Menu, ParentElement as _, PathBuilder, Pixels, SharedString, Styled as _, WindowCx, div, menu,
    metrics as m, point, px, style, theme,
};
use olo_rex_link::screen_wire::{HostScreen, HostScreenState};

use crate::{agent_line_in, agent_state_word, cli_short, program_word, state_word};

/// Filter keys recognised by the sidebar's query language.
pub(crate) const SIDEBAR_KEYS: &[&str] = &["state", "harness", "tag"];

/// Width reserved for the disclosure latch at the start of rows that have children.
pub(crate) const LATCH_W: f32 = 14.0;

/// Width of the compact Filter menu button beside the search field.
const FILTER_BTN_W: f32 = 32.0;

/// What kind of item a sidebar tree row represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowKind {
    Agent,
    Terminal,
    Screen,
    FileManager,
}

/// Stable identity for any row in the project tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum RowKey {
    Agent(String),
    Screen(String),
    Files(u64),
}

impl RowKey {
    pub(crate) fn as_agent(&self) -> Option<&str> {
        match self {
            RowKey::Agent(h) => Some(h.as_str()),
            RowKey::Files(_) | RowKey::Screen(_) => None,
        }
    }
}

/// Attention severity hoisted onto folded parent rows so nothing needing the person
/// goes unseen inside a collapsed subtree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AttentionSeverity {
    #[default]
    None,
    Warning,
    Error,
}

/// Canonical stopped definition for agents and terminals (request 120; shared with
/// Fleet and later row kinds): `Stopped`, `Exited { .. }` (including failure exits),
/// and `Done` are not running; `Idle`, `Working`, `Starting`, `Draining`, `Paused`,
/// `Unknown`, and all attention/quota/auth states count as running.
pub(crate) fn agent_is_stopped(agent: &AgentView) -> bool {
    !agent.state.is_live()
}

/// Canonical stopped definition for Agent Screens (request 136): any screen that is not
/// `Running` and not being controlled by a person counts as stopped.
pub(crate) fn screen_is_stopped(screen: &HostScreen) -> bool {
    screen.state != HostScreenState::Running && !screen.controlled
}

/// Attention severity of a single agent/terminal row (used for both row styling and
/// hoisting onto a folded parent).
pub(crate) fn agent_attention_severity(agent: &AgentView) -> AttentionSeverity {
    if matches!(agent.state, AgentState::AuthExpired { .. } | AgentState::ResumeMismatch { .. })
        || (agent.cut_off.is_some() && agent.state.is_live())
        || matches!(agent.state, AgentState::Exited { code } if code != 0)
    {
        return AttentionSeverity::Error;
    }
    if matches!(
        agent.state,
        AgentState::WaitingApproval(_)
            | AgentState::WaitingQuestion(_)
            | AgentState::QueuedQuestion(_)
            | AgentState::SlowResponseMenu { .. }
            | AgentState::ProviderCapacity { .. }
            | AgentState::QuotaExhausted { .. }
    ) {
        return AttentionSeverity::Warning;
    }
    AttentionSeverity::None
}

/// Whether `query` positively asks for stopped/exited states (e.g. `state:stopped` or
/// `state:exited`), so typing that filter reveals matching stopped rows without mutating
/// the persisted `Show Stopped` preference.
pub(crate) fn query_wants_stopped(query: &Query) -> bool {
    query.values("state").iter().any(|n| n.is("stopped") || n.is("exited") || n.is("done"))
}

// ---- Matching (reusable by request 105) ------------------------------------

/// Whether `agent`'s text fields match a single `needle`.
fn agent_text_has(agent: &AgentView, needle: &Needle) -> bool {
    if needle.in_text(&agent.handle) {
        return true;
    }
    if needle.in_text(program_word(agent)) || needle.in_text(cli_short(agent.cli)) || needle.in_text(agent.cli.display_name()) {
        return true;
    }
    if needle.in_text(agent.state.short_label()) || needle.in_text(state_word(&agent.state)) || needle.in_text(agent_state_word(agent)) {
        return true;
    }
    let (line, _) = agent_line_in(agent, None);
    if needle.in_text(&line) {
        return true;
    }
    if agent.status_note.as_deref().is_some_and(|n| needle.in_text(n)) {
        return true;
    }
    if agent.tags.iter().any(|t| needle.in_text(t)) {
        return true;
    }
    false
}

/// Whether `agent` matches a `state:` facet value.
pub(crate) fn agent_matches_state(agent: &AgentView, value: &Needle) -> bool {
    if value.is("working") {
        matches!(agent.state, AgentState::Working | AgentState::Starting)
    } else if value.is("waiting") {
        agent.needs_someone()
    } else if value.is("idle") {
        matches!(agent.state, AgentState::Idle | AgentState::Paused { .. } | AgentState::Draining { .. })
    } else if value.is("quota") {
        matches!(agent.state, AgentState::QuotaExhausted { .. } | AgentState::ProviderCapacity { .. })
    } else if value.is("stopped") {
        matches!(agent.state, AgentState::Stopped | AgentState::Done)
    } else if value.is("exited") {
        matches!(agent.state, AgentState::Exited { .. })
    } else {
        value.is(agent.state.short_label()) || value.is(state_word(&agent.state)) || value.is(agent_state_word(agent))
    }
}

/// Whether `agent` matches a `harness:` facet value.
pub(crate) fn agent_matches_harness(agent: &AgentView, value: &Needle) -> bool {
    value.is(program_word(agent)) || value.is(cli_short(agent.cli)) || value.is(agent.cli.display_name())
}

/// Match one agent against plain search words (all words must match).
/// Public within the crate for request 105's command palette.
#[allow(dead_code)]
pub(crate) fn agent_matches_words(agent: &AgentView, words: &[Needle]) -> bool {
    words.iter().all(|w| agent_text_has(agent, w))
}

/// Match one agent against a full parsed [`Query`] (free words, `-exclusions`,
/// `"quoted phrases"`, and `state:`, `harness:`, `tag:` facets).
/// Public within the crate for request 105's command palette.
pub(crate) fn agent_matches_query(agent: &AgentView, query: &Query) -> bool {
    query.matches(|key, needle| match key {
        None => agent_text_has(agent, needle),
        Some("state") => agent_matches_state(agent, needle),
        Some("harness") => agent_matches_harness(agent, needle),
        Some("tag") => agent.tags.iter().any(|t| needle.is(t)),
        Some(_) => false,
    })
}

/// Match one file manager row against a sidebar [`Query`].
/// Free words match folder name, path, or "files"/"file manager"; agent-only facets do not match.
pub(crate) fn file_manager_matches_query(name: &str, place: &str, query: &Query) -> bool {
    let label = olo_kit::words::tr("File manager");
    query.matches(|key, needle| match key {
        None => needle.in_text(name) || needle.in_text(place) || needle.in_text("files") || needle.in_text(label),
        Some(_) => false,
    })
}

fn screen_matches_state(screen: &HostScreen, needle: &Needle) -> bool {
    let state = if screen_is_stopped(screen) { "stopped" } else { "running" };
    needle.is(state) || needle.is(olo_kit::words::tr(state))
}

/// Match an Agent Screen's name, title, owner, or state.
pub(crate) fn screen_matches_query(screen: &HostScreen, assigned_agent: Option<&str>, query: &Query) -> bool {
    query.matches(|key, needle| match key {
        None => needle.in_text(&screen.name) || screen.title.as_deref().is_some_and(|t| needle.in_text(t)) || assigned_agent.is_some_and(|a| needle.in_text(a)) || screen_matches_state(screen, needle),
        Some("state") => screen_matches_state(screen, needle),
        Some(_) => false,
    })
}

// ---- Facets ----------------------------------------------------------------

/// Build sidebar filter facets (`state`, `harness`, and `tag` if any agent has tags)
/// with live counts over the project's agents.
pub(crate) fn sidebar_facets(agents: &[AgentView], screens: &[&HostScreen]) -> Rc<Vec<Facet>> {
    let count_state = |v: &str| {
        let n = Needle::new(v);
        agents.iter().filter(|a| agent_matches_state(a, &n)).count() + screens.iter().filter(|s| screen_matches_state(s, &n)).count()
    };
    let mut state_values = vec![
        ("working", olo_kit::words::tr("Working")),
        ("waiting", olo_kit::words::tr("Waiting on you")),
        ("idle", olo_kit::words::tr("Idle")),
        ("quota", olo_kit::words::tr("Out of quota")),
        ("stopped", olo_kit::words::tr("Stopped")),
        ("exited", olo_kit::words::tr("Exited")),
    ];
    if !screens.is_empty() {
        state_values.insert(0, ("running", olo_kit::words::tr("Running")));
    }
    let state_values = state_values.into_iter().map(|(value, label)| FacetValue { value: value.to_owned(), label: label.to_owned(), count: Some(count_state(value)) }).collect();
    let mut facets = vec![Facet { key: "state".into(), label: olo_kit::words::tr("State").into(), any: olo_kit::words::tr("Any").into(), values: state_values, multiple: true, bar: true }];

    // Harness facet: every program present in the project, in stable order.
    let mut harness_counts: BTreeMap<&'static str, (&'static str, usize)> = BTreeMap::new();
    for a in agents {
        let key = program_word(a);
        let label = if a.role.as_deref() == Some(TERMINAL_ROLE) {
            olo_kit::words::tr("Terminal")
        } else {
            match a.cli {
                CliKind::Claude => "Claude Code",
                CliKind::Codex => "Codex",
                CliKind::Antigravity => "Antigravity",
                CliKind::Pi => "Pi",
                CliKind::Command => olo_kit::words::tr("Command"),
            }
        };
        harness_counts.entry(key).and_modify(|(_, c)| *c += 1).or_insert((label, 1));
    }
    if !harness_counts.is_empty() {
        let values = harness_counts.into_iter().map(|(k, (label, c))| FacetValue { value: k.to_owned(), label: label.to_owned(), count: Some(c) }).collect();
        facets.push(Facet { key: "harness".into(), label: olo_kit::words::tr("Harness").into(), any: olo_kit::words::tr("Any").into(), values, multiple: true, bar: true });
    }

    // Tag facet: offered only when the tree has agents with tags.
    let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
    for a in agents {
        for tag in &a.tags {
            if !tag.is_empty() {
                *tag_counts.entry(tag.clone()).or_insert(0) += 1;
            }
        }
    }
    if !tag_counts.is_empty() {
        let values = tag_counts.into_iter().map(|(t, c)| FacetValue { value: t.clone(), label: t, count: Some(c) }).collect();
        facets.push(Facet { key: "tag".into(), label: olo_kit::words::tr("Tag").into(), any: olo_kit::words::tr("Any").into(), values, multiple: true, bar: true });
    }

    Rc::new(facets)
}

// ---- Unified Row-Kind Tree Engine ------------------------------------------

/// One input node in the project tree (agent, terminal, file manager, or future screen).
#[derive(Clone, Debug)]
pub(crate) struct TreeRowInput {
    pub key: RowKey,
    pub parent: Option<RowKey>,
    pub kind: RowKind,
    pub is_stopped: bool,
    pub is_working: bool,
    pub needs_attention: bool,
    pub attention_severity: AttentionSeverity,
    pub matches_query: bool,
    pub group: u8,
    pub priority: u8,
    pub sort_name: String,
}

/// Summary of descendants hidden inside a folded node.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FoldSummary {
    pub total: usize,
    pub agents: usize,
    pub terminals: usize,
    pub screens: usize,
    pub working: usize,
    pub needing: usize,
    pub attention: AttentionSeverity,
    pub stopped_hidden: usize,
}

/// One row laid out for the sidebar list after stopped-hiding, filtering, and folding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VisibleRow {
    pub key: RowKey,
    pub parent: Option<RowKey>,
    pub kind: RowKind,
    pub depth: usize,
    pub has_children: bool,
    pub folded: bool,
    pub fold_summary: Option<FoldSummary>,
}

/// Result of projecting the project's tree through stopped-hiding, search, and folding.
#[derive(Clone, Debug, Default)]
pub(crate) struct TreeView {
    pub rows: Vec<VisibleRow>,
    /// Total stopped items hidden across the project because `Show Stopped` is off.
    pub hidden_stopped: usize,
    /// Stopped items hidden by `Show Stopped` that would match the current search query.
    pub hidden_stopped_matching: usize,
    /// Number of foldable rows currently open (for `View ▸ Collapse All`).
    pub foldable_open: usize,
    /// Number of foldable rows currently folded (for `View ▸ Expand All`).
    pub foldable_closed: usize,
}

/// Build the visible sidebar rows from unified [`TreeRowInput`]s.
pub(crate) fn build_tree_view(
    inputs: &[TreeRowInput],
    query_active: bool,
    show_stopped: bool,
    query_wants_stopped: bool,
    kept_stopped: Option<&RowKey>,
    folded: &BTreeSet<RowKey>,
) -> TreeView {
    let n = inputs.len();
    if n == 0 {
        return TreeView::default();
    }
    let idx_by_key: HashMap<&RowKey, usize> = inputs.iter().enumerate().map(|(i, r)| (&r.key, i)).collect();

    // Resolve valid parent indices (guarding against cycles or missing parents).
    let mut parent_of: Vec<Option<usize>> = vec![None; n];
    for (i, r) in inputs.iter().enumerate() {
        if let Some(p) = r.parent.as_ref().and_then(|pk| idx_by_key.get(pk).copied())
            && p != i
        {
            parent_of[i] = Some(p);
        }
    }
    // Break any cycle conservatively so DFS always terminates.
    for i in 0..n {
        let mut cur = parent_of[i];
        let mut hops = 0;
        while let Some(p) = cur {
            if p == i || hops > n {
                parent_of[i] = None;
                break;
            }
            cur = parent_of[p];
            hops += 1;
        }
    }

    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots: Vec<usize> = Vec::new();
    for (i, p) in parent_of.iter().enumerate() {
        match p {
            Some(pi) => children_of[*pi].push(i),
            None => roots.push(i),
        }
    }

    let sort_siblings = |list: &mut Vec<usize>| {
        list.sort_by(|&a, &b| {
            let (ra, rb) = (&inputs[a], &inputs[b]);
            ra.group
                .cmp(&rb.group)
                .then_with(|| ra.priority.cmp(&rb.priority))
                .then_with(|| olo_kit_base::files::natural_cmp(&ra.sort_name, &rb.sort_name))
        });
    };
    sort_siblings(&mut roots);
    for list in &mut children_of {
        sort_siblings(list);
    }

    // Post-order list so bottom-up aggregation is iterative and exact.
    let mut post_order: Vec<usize> = Vec::with_capacity(n);
    {
        let mut stack: Vec<(usize, bool)> = roots.iter().rev().map(|&r| (r, false)).collect();
        while let Some((u, expanded)) = stack.pop() {
            if expanded {
                post_order.push(u);
            } else {
                stack.push((u, true));
                for &c in children_of[u].iter().rev() {
                    stack.push((c, false));
                }
            }
        }
    }

    let include_stopped = show_stopped || query_wants_stopped;

    // 1. Stopped-row hiding: keep live rows, kept_stopped, and ancestors of kept live rows.
    let mut survives_stopped = vec![false; n];
    for &u in &post_order {
        let r = &inputs[u];
        let direct = !r.is_stopped || include_stopped || kept_stopped == Some(&r.key);
        let child_live = children_of[u].iter().any(|&c| survives_stopped[c]);
        survives_stopped[u] = direct || child_live;
    }

    let mut hidden_stopped = 0;
    let mut hidden_stopped_matching = 0;
    for (i, r) in inputs.iter().enumerate() {
        if r.is_stopped && !survives_stopped[i] {
            hidden_stopped += 1;
            if query_active && r.matches_query {
                hidden_stopped_matching += 1;
            }
        }
    }

    // 2. Search filtering: keep matching rows and all ancestors above them.
    let mut has_matching_desc = vec![false; n];
    let mut survives_query = vec![false; n];
    for &u in &post_order {
        if !survives_stopped[u] {
            continue;
        }
        if query_active {
            let child_matches = children_of[u].iter().any(|&c| survives_query[c]);
            has_matching_desc[u] = child_matches;
            survives_query[u] = inputs[u].matches_query || child_matches;
        } else {
            survives_query[u] = true;
        }
    }

    // 3. Pre-order DFS emitting visible rows and computing fold summaries.
    #[allow(clippy::too_many_arguments)]
    fn collect_summary(
        u: usize,
        inputs: &[TreeRowInput],
        children_of: &[Vec<usize>],
        survives_stopped: &[bool],
        survives_query: &[bool],
        out: &mut FoldSummary,
    ) {
        for &c in &children_of[u] {
            let r = &inputs[c];
            if survives_query[c] {
                out.total += 1;
                match r.kind {
                    RowKind::Agent => out.agents += 1,
                    RowKind::Terminal => out.terminals += 1,
                    RowKind::Screen => out.screens += 1,
                    RowKind::FileManager => {}
                }
                if r.is_working {
                    out.working += 1;
                }
                if r.needs_attention {
                    out.needing += 1;
                }
                if r.attention_severity > out.attention {
                    out.attention = r.attention_severity;
                }
            } else if r.is_stopped && !survives_stopped[c] {
                out.stopped_hidden += 1;
            }
            collect_summary(c, inputs, children_of, survives_stopped, survives_query, out);
        }
    }

    let mut view = TreeView { rows: Vec::with_capacity(n), hidden_stopped, hidden_stopped_matching, foldable_open: 0, foldable_closed: 0 };

    #[allow(clippy::too_many_arguments)]
    fn emit(
        u: usize,
        depth: usize,
        inputs: &[TreeRowInput],
        parent_of: &[Option<usize>],
        children_of: &[Vec<usize>],
        survives_stopped: &[bool],
        survives_query: &[bool],
        has_matching_desc: &[bool],
        query_active: bool,
        folded: &BTreeSet<RowKey>,
        view: &mut TreeView,
    ) {
        if !survives_query[u] {
            return;
        }
        let visible_children: Vec<usize> = children_of[u].iter().copied().filter(|&c| survives_query[c]).collect();
        let has_children = !visible_children.is_empty();
        // While a search is active, any folded node containing a matching descendant opens
        // temporarily without mutating the person's stored `folded` set.
        let is_folded = if !has_children || (query_active && has_matching_desc[u]) { false } else { folded.contains(&inputs[u].key) };
        if has_children {
            if is_folded {
                view.foldable_closed += 1;
            } else {
                view.foldable_open += 1;
            }
        }
        let fold_summary = is_folded.then(|| {
            let mut s = FoldSummary::default();
            collect_summary(u, inputs, children_of, survives_stopped, survives_query, &mut s);
            s
        });
        view.rows.push(VisibleRow {
            key: inputs[u].key.clone(),
            parent: parent_of[u].map(|p| inputs[p].key.clone()),
            kind: inputs[u].kind,
            depth,
            has_children,
            folded: is_folded,
            fold_summary,
        });
        if !is_folded {
            for c in visible_children {
                emit(c, depth + 1, inputs, parent_of, children_of, survives_stopped, survives_query, has_matching_desc, query_active, folded, view);
            }
        }
    }

    for &r in &roots {
        emit(r, 0, inputs, &parent_of, &children_of, &survives_stopped, &survives_query, &has_matching_desc, query_active, folded, &mut view);
    }

    view
}

/// Resolve which visible row should be lit for `selected`:
/// - Direct match if `selected` is visible;
/// - Nearest visible folded ancestor if `selected` was hidden by a fold (not by a search);
/// - `None` if a search filter hid `selected`.
pub(crate) fn resolve_selected_row(view: &TreeView, inputs: &[TreeRowInput], selected: Option<&RowKey>, query_active: bool) -> Option<usize> {
    let sel = selected?;
    if let Some(pos) = view.rows.iter().position(|r| &r.key == sel) {
        return Some(pos);
    }
    if query_active {
        return None;
    }
    let parent_by_key: HashMap<&RowKey, Option<&RowKey>> = inputs.iter().map(|r| (&r.key, r.parent.as_ref())).collect();
    let mut cur = parent_by_key.get(sel).copied().flatten();
    let mut hops = 0;
    while let Some(p) = cur {
        if hops > inputs.len() {
            break;
        }
        if let Some(pos) = view.rows.iter().position(|r| &r.key == p && r.folded) {
            return Some(pos);
        }
        cur = parent_by_key.get(p).copied().flatten();
        hops += 1;
    }
    None
}

/// All ancestors of `key` in the input tree (nearest parent first), for unfolding when an
/// agent inside a folded branch is jumped to from Activity, Fleet, Show Lead, or palette.
pub(crate) fn ancestors_of(inputs: &[TreeRowInput], key: &RowKey) -> Vec<RowKey> {
    let parent_by_key: HashMap<&RowKey, Option<&RowKey>> = inputs.iter().map(|r| (&r.key, r.parent.as_ref())).collect();
    let mut out = Vec::new();
    let mut cur = parent_by_key.get(key).copied().flatten();
    while let Some(p) = cur {
        if out.len() > inputs.len() || out.contains(p) {
            break;
        }
        out.push(p.clone());
        cur = parent_by_key.get(p).copied().flatten();
    }
    out
}

/// `root` plus every descendant of `root` that itself has children (for Option-click
/// recursive fold/expand).
pub(crate) fn foldable_subtree(inputs: &[TreeRowInput], root: &RowKey) -> Vec<RowKey> {
    let mut children: HashMap<&RowKey, Vec<&RowKey>> = HashMap::new();
    for r in inputs {
        if let Some(p) = &r.parent
            && p != &r.key
        {
            children.entry(p).or_default().push(&r.key);
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut seen: BTreeSet<&RowKey> = BTreeSet::new();
    while let Some(k) = stack.pop() {
        if !seen.insert(k) {
            continue;
        }
        if let Some(kids) = children.get(k)
            && !kids.is_empty()
        {
            out.push(k.clone());
            for &kid in kids {
                stack.push(kid);
            }
        }
    }
    out
}

/// Every key in `inputs` that has at least one child (for `View ▸ Collapse All`).
pub(crate) fn all_foldable_keys(inputs: &[TreeRowInput]) -> Vec<RowKey> {
    let present: BTreeSet<&RowKey> = inputs.iter().map(|r| &r.key).collect();
    let mut parents: BTreeSet<RowKey> = BTreeSet::new();
    for r in inputs {
        if let Some(p) = &r.parent
            && p != &r.key
            && present.contains(p)
        {
            parents.insert(p.clone());
        }
    }
    parents.into_iter().collect()
}

fn fold_summary_head(summary: &FoldSummary) -> String {
    if summary.screens == summary.total && summary.screens > 0 {
        olo_kit::words::count(summary.screens as u64, "1 screen", "{n} screens")
    } else if summary.agents == summary.total && summary.agents > 0 {
        olo_kit::words::count(summary.agents as u64, "1 agent", "{n} agents")
    } else if summary.terminals == summary.total && summary.terminals > 0 {
        olo_kit::words::count(summary.terminals as u64, "1 terminal", "{n} terminals")
    } else {
        olo_kit::words::count(summary.total as u64, "1 item", "{n} items")
    }
}

/// Human-readable summary line for a folded parent row (localized via `olo_kit::words`).
pub(crate) fn fold_summary_line(summary: &FoldSummary) -> String {
    let mut parts = vec![fold_summary_head(summary)];
    if summary.screens > 0 && summary.screens != summary.total {
        parts.push(olo_kit::words::count(summary.screens as u64, "1 screen", "{n} screens"));
    }
    if summary.working > 0 {
        parts.push(olo_kit::words::count(summary.working as u64, "1 working", "{n} working"));
    }
    if summary.needing > 0 {
        parts.push(olo_kit::words::count(summary.needing as u64, "1 needs you", "{n} need you"));
    }
    let mut out = parts.join(", ");
    if summary.stopped_hidden > 0 {
        let hidden = olo_kit::words::count(summary.stopped_hidden as u64, "1 stopped, hidden", "{n} stopped, hidden");
        out = format!("{out} · {hidden}");
    }
    out
}

/// Choose the richest whole-segment folded summary that fits within `max_w` without cutting
/// mid-phrase (dropping trailing segments whole, and keeping attention counts ahead of
/// working counts when narrow). Agents still receive the full [`fold_summary_line`].
pub(crate) fn fold_summary_fit(summary: &FoldSummary, max_w: Pixels) -> String {
    let head = fold_summary_head(summary);
    let working = (summary.working > 0).then(|| olo_kit::words::count(summary.working as u64, "1 working", "{n} working"));
    let needing = (summary.needing > 0).then(|| olo_kit::words::count(summary.needing as u64, "1 needs you", "{n} need you"));

    let mut candidates: Vec<String> = Vec::with_capacity(5);
    candidates.push(fold_summary_line(summary));
    if summary.stopped_hidden > 0 {
        let mut live_parts = vec![head.clone()];
        if let Some(w) = &working {
            live_parts.push(w.clone());
        }
        if let Some(n) = &needing {
            live_parts.push(n.clone());
        }
        candidates.push(live_parts.join(", "));
    }
    if let (Some(_), Some(n)) = (&working, &needing) {
        candidates.push(format!("{head}, {n}"));
    }
    if let Some(n) = &needing {
        candidates.push(n.clone());
    } else if let Some(w) = &working {
        candidates.push(format!("{head}, {w}"));
    }
    candidates.push(head);

    let font = style::ui_font(olo_kit::FontWeight::NORMAL);
    for c in &candidates {
        if style::text_width(c.clone(), style::SMALL_SIZE, font.clone()) <= max_w {
            return c.clone();
        }
    }
    candidates.pop().unwrap_or_default()
}

// ---- Shared Filter Control (used by Sidebar and Agent Screens) -------------

/// Format an integer count with thousands separators for menu key columns.
fn count_label(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn chosen_facet_values(f: &Facet, q: &Query) -> Vec<String> {
    q.values(&f.key)
        .iter()
        .map(|n| f.values.iter().find(|v| n.is(&v.value)).map_or_else(|| n.as_str().to_owned(), |v| v.value.clone()))
        .collect()
}

/// Build the Filter popup menu for both Sidebar (with facets) and Agent Screens (no facets).
pub(crate) fn build_filter_menu(query_text: &str, facets: &[Facet], show_stopped: bool, stopped_count: usize) -> Menu {
    let mut popup = Menu::new("Filter").item("Show Stopped", "toggle:stopped").checked(show_stopped);
    if stopped_count > 0 {
        popup = popup.keys(count_label(stopped_count));
    }

    if !facets.is_empty() {
        let keys = facet_keys(facets);
        let q = Query::parse(query_text, &keys);

        // Put State items directly in the menu for one-click access.
        if let Some(state_facet) = facets.iter().find(|f| f.key == "state") {
            let chosen = chosen_facet_values(state_facet, &q);
            popup = popup.separator();
            for v in &state_facet.values {
                popup = popup.item(v.label.clone(), format!("facet:state:{}", v.value)).checked(chosen.iter().any(|c| c.eq_ignore_ascii_case(&v.value)));
                if let Some(n) = v.count
                    && n > 0
                {
                    popup = popup.keys(count_label(n));
                }
            }
        }

        // Remaining facets (Harness, Tag) sit cleanly in submenus right below.
        let rest: Vec<&Facet> = facets.iter().filter(|f| f.key != "state").collect();
        if !rest.is_empty() {
            popup = popup.separator();
            for f in rest {
                let chosen = chosen_facet_values(f, &q);
                let mut sub = Menu::new(f.label.clone()).item(f.any.clone(), format!("any:{}", f.key)).checked(chosen.is_empty()).separator();
                for v in &f.values {
                    sub = sub.item(v.label.clone(), format!("facet:{}:{}", f.key, v.value)).checked(chosen.iter().any(|c| c.eq_ignore_ascii_case(&v.value)));
                    if let Some(n) = v.count
                        && n > 0
                    {
                        sub = sub.keys(count_label(n));
                    }
                }
                popup = popup.submenu(sub);
            }
        }
    }

    if !query_text.trim().is_empty() {
        popup = popup.separator().item("Clear Filter", "clear");
    }
    popup
}

/// Apply a command chosen from [`build_filter_menu`], returning either a toggle of
/// `show_stopped` or a new query string for the `SearchField`.
pub(crate) enum FilterChoice {
    ToggleStopped,
    SetQuery(String),
}

pub(crate) fn apply_filter_menu_command(cmd: &str, query_text: &str, facets: &[Facet]) -> Option<FilterChoice> {
    if cmd == "toggle:stopped" {
        return Some(FilterChoice::ToggleStopped);
    }
    if cmd == "clear" {
        return Some(FilterChoice::SetQuery(String::new()));
    }
    let keys = facet_keys(facets);
    if let Some(key) = cmd.strip_prefix("any:") {
        let mut next = query_text.to_owned();
        set_filter(&mut next, &keys, key, &[]);
        return Some(FilterChoice::SetQuery(next));
    }
    if let Some(rest) = cmd.strip_prefix("facet:")
        && let Some((key, val)) = rest.split_once(':')
        && let Some(facet) = facets.iter().find(|f| f.key == key)
    {
        let q = Query::parse(query_text, &keys);
        let mut chosen = chosen_facet_values(facet, &q);
        match chosen.iter().position(|c| c.eq_ignore_ascii_case(val)) {
            Some(i) if facet.multiple => {
                chosen.remove(i);
            }
            Some(_) => {}
            None if facet.multiple => chosen.push(val.to_owned()),
            None => chosen = vec![val.to_owned()],
        }
        let refs: Vec<&str> = chosen.iter().map(String::as_str).collect();
        let mut next = query_text.to_owned();
        set_filter(&mut next, &keys, key, &refs);
        return Some(FilterChoice::SetQuery(next));
    }
    None
}

/// Shared compact `[SearchField] [Filter ▾]` row used in both the project sidebar and
/// Agent Screens.
///
/// - Fits in a single `CONTROL_HEIGHT` (24 pt) row down to `SIDEBAR_MIN` (204 pt) in all
///   13 languages.
/// - `Down` in the `SearchField` (when suggestions are not open) calls `on_down` to move
///   focus into the list below.
/// - Clicking the Filter button opens [`build_filter_menu`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn filter_row(
    id: &'static str,
    search: &Child<SearchField>,
    query_text: String,
    facets: Rc<Vec<Facet>>,
    show_stopped: bool,
    stopped_count: usize,
    on_toggle_stopped: impl Fn(&mut WindowCx) + 'static,
    on_set_query: impl Fn(String, &mut WindowCx) + 'static,
    on_down: impl Fn(&mut WindowCx) + 'static,
) -> Element {
    let keys = facet_keys(&facets);
    let q = Query::parse(&query_text, &keys);
    let has_facet_filter = facets.iter().any(|f| !q.values(&f.key).is_empty() || !q.left_out(&f.key).is_empty());
    let active = show_stopped || has_facet_filter;

    let mut summary_parts: Vec<String> = Vec::new();
    if show_stopped {
        summary_parts.push(olo_kit::words::tr("Show Stopped").to_owned());
    }
    for f in facets.iter() {
        let vals = chosen_facet_values(f, &q);
        if !vals.is_empty() {
            let joined = vals.iter().map(|v| f.label_of(v)).collect::<Vec<_>>().join(", ");
            summary_parts.push(format!("{}: {}", f.label, joined));
        }
    }
    let summary: SharedString = if summary_parts.is_empty() { olo_kit::words::tr("Running only").into() } else { summary_parts.join(" · ").into() };
    let tip: SharedString = if summary_parts.is_empty() {
        olo_kit::words::tr("Filter").into()
    } else {
        format!("{}: {}", olo_kit::words::tr("Filter"), summary).into()
    };

    let on_toggle_stopped = Rc::new(on_toggle_stopped);
    let on_set_query = Rc::new(on_set_query);
    let query_click = query_text.clone();
    let facets_click = facets.clone();

    let btn = control(SharedString::from(format!("{id}-filter")), FILTER_BTN_W, m::CONTROL_HEIGHT, move |g, r, s| {
        let p = theme::palette();
        let base = if active { olo_theme::mix(p.keyboard_navigation, p.menu_background, 0.82) } else { p.menu_background };
        let inner = style::inset(g, r, 1.0);
        style::vgradient(g, inner, style::tint(base, 0.82), style::shade(&p, base, 1.05));
        style::frame_rect(g, r, style::shade(&p, p.panel_background, 1.55));
        style::bevel(g, inner, style::c(p.shine), style::shade(&p, base, 1.2));

        let ink = style::c(p.control_text);
        let cy = style::snap_coord(g, r.center().y);
        // Pixel-snapped BeOS funnel glyph at the left of the button.
        let fx = style::snap_coord(g, r.left() + px(11.0));
        let top = style::snap_coord(g, cy - px(4.0));
        let neck = style::snap_coord(g, cy + px(0.5));
        let bot = style::snap_coord(g, cy + px(4.5));
        let mut funnel = PathBuilder::fill();
        funnel.move_to(point(fx - px(5.0), top));
        funnel.line_to(point(fx + px(5.0), top));
        funnel.line_to(point(fx + px(1.5), neck));
        funnel.line_to(point(fx + px(1.5), bot));
        funnel.line_to(point(fx - px(1.5), bot - px(1.0)));
        funnel.line_to(point(fx - px(1.5), neck));
        funnel.close();
        if let Ok(path) = funnel.build() {
            g.paint_path(path, ink);
        }

        // Standard dropdown triangle on the right of the button.
        let ax = style::snap_coord(g, r.right() - px(7.5));
        let ay = style::snap_coord(g, r.center().y);
        let mut arrow = PathBuilder::fill();
        arrow.move_to(point(ax - px(3.0), ay - px(1.5)));
        arrow.line_to(point(ax + px(3.0), ay - px(1.5)));
        arrow.line_to(point(ax, ay + px(2.0)));
        arrow.close();
        if let Ok(path) = arrow.build() {
            g.paint_path(path, ink);
        }

        if s.focused {
            let line = Bounds::new(point(r.left() + px(4.0), r.bottom() - px(4.0)), olo_kit::size(r.size.width - px(8.0), px(1.0)));
            style::fill_rect(g, line, style::c(p.keyboard_navigation));
        }
    })
    .look((active, summary.clone()))
    .focusable()
    .pointing()
    .tip(tip)
    .agent_value("ComboBox", "Filter", summary)
    .on_click(move |_, cx| {
        let anchor = cx.listener_bounds();
        let popup = build_filter_menu(&query_click, &facets_click, show_stopped, stopped_count);
        let query_cmd = query_click.clone();
        let facets_cmd = facets_click.clone();
        let on_toggle = on_toggle_stopped.clone();
        let on_query = on_set_query.clone();
        menu::popup(cx, popup, anchor, Corner::BottomLeft, move |cmd, wcx| {
            if let Some(choice) = apply_filter_menu_command(cmd, &query_cmd, &facets_cmd) {
                match choice {
                    FilterChoice::ToggleStopped => on_toggle(wcx),
                    FilterChoice::SetQuery(next) => on_query(next, wcx),
                }
            }
        });
    });

    // `SearchField` intercepts `down` in `capture_key_down` while its suggestion list is open;
    // any `down` that bubbles here means no suggestions are showing, so move focus into the list.
    let field_wrap = div()
        .flex_1()
        .min_w(px(60.0))
        .on_key_down(move |e: &KeyDownEvent, wcx| {
            if e.keystroke.key == "down" && !e.keystroke.modifiers.modified() {
                on_down(wcx);
                wcx.stop_propagation();
            }
        })
        .child(search);

    div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().flex_shrink_0().child(field_wrap).child(btn).into_element()
}

/// The footer under the agent list. Keep both boxes as tall as Dismiss Item.
/// At 1.25× the top of a small button rounds half a pixel away when centred.
pub(crate) fn stopped_hidden_strip(hidden_stopped: usize, on_show: impl Fn(&ClickEvent, &mut WindowCx) + 'static) -> Element {
    let text = olo_kit::words::count(hidden_stopped as u64, "1 stopped, hidden", "{n} stopped, hidden");
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(m::TIGHT))
        .w_full()
        .flex_shrink_0()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pl(px(m::WINDOW_INSET - m::SPACING))
                .child(olo_kit::widgets::StringView::new(text).small(true).dim(true).cut(true).beside(style::PLAIN_SIZE).height(m::CONTROL_HEIGHT)),
        )
        .child(olo_kit::widgets::Button::new("Show").min_width(0.0).id("sidebar-show-stopped").on_click(on_show))
        .into_element()
}

/// Whether `click_x` (relative to the list's left edge) falls in the disclosure latch hit
/// zone for a row at `depth`.
pub(crate) fn in_latch_hit_zone(row_left: Pixels, click_x: Pixels, depth: usize) -> bool {
    let indent = (depth as f32) * 14.0;
    let x0 = f32::from(row_left) + m::CELL_INSET + indent;
    let cx = f32::from(click_x);
    cx >= x0 - 4.0 && cx <= x0 + LATCH_W + 2.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use olo_kit::{MouseButton, WindowHandle};
    use std::{sync::mpsc, time::Duration};

    const WAIT: Duration = Duration::from_secs(10);

    fn ask<V: View, R: Send + 'static>(window: &WindowHandle<V>, f: impl FnOnce(&mut V, &mut Cx<V>) -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        window.update(move |app, cx| {
            let answer = f(app, cx);
            cx.after_flush(move |_| {
                let _ = tx.send(answer);
            });
        });
        rx.recv_timeout(WAIT).expect("window looper answers")
    }

    fn make_agent(handle: &str, parent: Option<&str>, cli: CliKind, state: AgentState) -> AgentView {
        serde_json::from_value(serde_json::json!({
            "agent_id": handle,
            "handle": handle,
            "tree_id": "t",
            "parent_handle": parent,
            "cli": cli,
            "cwd": "/var/tmp",
            "state": state,
            "updated_at": 0
        }))
        .unwrap()
    }

    fn make_terminal(handle: &str, state: AgentState) -> AgentView {
        let mut a = make_agent(handle, None, CliKind::Command, state);
        a.role = Some(TERMINAL_ROLE.into());
        a
    }

    fn open_with_agents(agents: Vec<AgentView>, saved: Option<SavedWindowState>) -> WindowHandle<ArmadaApp> {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(saved, config, cx);
            let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.status = Some(crate::projects::test_host::status(true));
            app.ever_connected = true;
            app.active_tree = Some("t".into());
            app.trees = vec![
                TreeSummary {
                    tree_id: "t".into(),
                    name: "Website".into(),
                    root_cwd: "/var/tmp".into(),
                    owner_role_handle: None,
                    lead: Some("lead".into()),
                    total_agents: agents.len(),
                    live_agents: agents.iter().filter(|a| a.state.is_live()).count(),
                    attention_count: 0,
                    pins_wanting: 0,
                },
                TreeSummary {
                    tree_id: "p2".into(),
                    name: "Billing".into(),
                    root_cwd: "/var/tmp".into(),
                    owner_role_handle: None,
                    lead: Some("billing-lead".into()),
                    total_agents: 2,
                    live_agents: 1,
                    attention_count: 0,
                    pins_wanting: 0,
                },
            ];
            app.agents = agents;
            app
        })
    }

    fn tree_row_handles(window: &WindowHandle<ArmadaApp>) -> Vec<String> {
        ask(window, |_, _| ());
        ask(window, |app, _| {
            app.side_rows
                .iter()
                .map(|r| match &r.key {
                    RowKey::Agent(h) => h.clone(),
                    RowKey::Files(id) => format!("files:{id}"),
                    RowKey::Screen(id) => format!("screen:{id}"),
                })
                .collect()
        })
    }

    /// Fault-first test: typing in the sidebar's filter field narrows the tree's rows and
    /// keeps matching rows' ancestors. Failed on e57f5b58f before the field existed.
    #[test]
    fn sidebar_search_field_types_and_narrows_tree_rows() {
        let _lint = olo_kit::lint::Lint::new();
        let window = open_with_agents(
            vec![
                make_agent("lead", None, CliKind::Claude, AgentState::Idle),
                make_agent("b-api", Some("lead"), CliKind::Codex, AgentState::Working),
                make_agent("b-web", Some("lead"), CliKind::Claude, AgentState::Idle),
            ],
            None,
        );
        ask(&window, |app, cx| {
            app.selected_agent = Some("lead".into());
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        let nodes = olo_kit::lint::nodes(&window);
        let field = nodes
            .iter()
            .find(|n| n.role == "TextInput" && n.name.as_deref().is_some_and(|name| name.contains("Filter")))
            .expect("sidebar must draw a Filter search TextInput above the tree");
        let at = point(px(field.x + 20.0), px(field.y + field.height / 2.0));
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).unwrap();
        assert!(ask(&window, |app, cx| app.sidebar_search.read(cx).is_focused(cx)), "clicking Filter search field focuses it");
        for ch in ["a->a", "p->p", "i->i"] {
            ask(&window, move |_, cx| cx.headless_key(ch)).recv_timeout(WAIT).unwrap();
        }
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-api"], "typing api must keep matching row and its ancestor");

        // Escape clears the query and restores all running rows.
        ask(&window, |_, cx| cx.headless_key("escape")).recv_timeout(WAIT).unwrap();
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-api", "b-web"]);
        // Second Escape blurs the empty search field.
        ask(&window, |_, cx| cx.headless_key("escape")).recv_timeout(WAIT).unwrap();
        assert!(!ask(&window, |app, cx| app.sidebar_search.read(cx).is_focused(cx)), "second Escape blurs empty search field");
        window.close();
    }

    #[test]
    fn stopped_hidden_by_default_idle_shown_parent_and_shown_kept_and_persisted() {
        let _lint = olo_kit::lint::Lint::new();
        let mut a_stopped_parent = make_agent("b-parent", Some("lead"), CliKind::Claude, AgentState::Stopped);
        a_stopped_parent.status_note = Some("paused parent".into());
        let window = open_with_agents(
            vec![
                make_agent("lead", None, CliKind::Claude, AgentState::Idle),
                make_agent("b-work", Some("lead"), CliKind::Codex, AgentState::Working),
                make_agent("b-idle", Some("lead"), CliKind::Pi, AgentState::Idle),
                make_agent("b-stopped", Some("lead"), CliKind::Claude, AgentState::Stopped),
                make_agent("b-exited", Some("lead"), CliKind::Claude, AgentState::Exited { code: 1 }),
                make_agent("b-done", Some("lead"), CliKind::Claude, AgentState::Done),
                make_terminal("term-live", AgentState::Idle),
                make_terminal("term-dead", AgentState::Exited { code: 0 }),
                a_stopped_parent,
                make_agent("b-child-live", Some("b-parent"), CliKind::Antigravity, AgentState::Working),
            ],
            None,
        );
        ask(&window, |app, cx| {
            app.selected_agent = Some("b-work".into());
            cx.invalidate();
        });
        let rows = tree_row_handles(&window);
        // Running + idle + stopped parent of a running child are shown; stopped/exited/done leaves hidden.
        assert!(rows.contains(&"lead".into()));
        assert!(rows.contains(&"b-work".into()));
        assert!(rows.contains(&"b-idle".into()), "idle must be shown by default");
        assert!(rows.contains(&"term-live".into()), "running terminal must be shown");
        assert!(rows.contains(&"b-parent".into()), "stopped parent of running child must be kept");
        assert!(rows.contains(&"b-child-live".into()));
        assert!(!rows.contains(&"b-stopped".into()), "stopped agent must be hidden by default");
        assert!(!rows.contains(&"b-exited".into()), "failed/exited agent must be hidden by default");
        assert!(!rows.contains(&"b-done".into()), "done agent must be hidden by default");
        assert!(!rows.contains(&"term-dead".into()), "ended terminal must be hidden by default");

        // Hidden count strip names the 4 hidden stopped items.
        let nodes = olo_kit::lint::nodes(&window);
        assert!(nodes.iter().any(|n| n.name.as_deref() == Some("4 stopped, hidden")), "must show hidden stopped count strip");

        // Stopping the currently shown agent keeps its row visible until another is chosen.
        ask(&window, |app, cx| {
            if let Some(a) = app.agents.iter_mut().find(|a| a.handle == "b-work") {
                a.state = AgentState::Stopped;
            }
            cx.invalidate();
        });
        assert!(tree_row_handles(&window).contains(&"b-work".into()), "shown agent stays visible when it stops");
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()), Some("b-work".into()));

        // Selecting another agent hides the stopped b-work.
        ask(&window, |app, cx| {
            app.choose_agent("b-idle".into());
            cx.invalidate();
        });
        assert!(!tree_row_handles(&window).contains(&"b-work".into()), "stopped agent hides once another is selected");

        // Turning on Show Stopped brings all stopped rows back and survives project switch + save_state.
        ask(&window, |app, cx| app.message(Msg::SidebarShowStopped(true), cx));
        let all = tree_row_handles(&window);
        for expected in ["b-stopped", "b-exited", "b-done", "b-work", "term-dead"] {
            assert!(all.contains(&expected.into()), "{expected} must appear when Show Stopped is on");
        }
        // Selecting a shown stopped agent offers Start / Resume in its menu.
        ask(&window, |app, cx| {
            app.choose_agent("b-stopped".into());
            cx.invalidate();
        });
        let can_start = ask(&window, |app, _| {
            let menu = app.agent_menu();
            menu.items.iter().any(|item| matches!(item, olo_kit::MenuItem::Action(a) if a.command == "agent.start" && a.enabled))
        });
        assert!(can_start, "shown stopped row must offer Start / Resume in its menu");
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered("b-stopped".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-stopped"]);

        // Switching project resets search query to empty, keeps Show Stopped on.
        ask(&window, |app, cx| app.set_active_tree(Some("p2".into()), cx));
        assert!(ask(&window, |app, _| app.sidebar_show_stopped), "Show Stopped survives project switch");
        assert_eq!(ask(&window, |app, _| app.sidebar_query.clone()), "", "search query starts empty on project switch");

        // SavedWindowState preserves Show Stopped across restart.
        let saved: SavedWindowState = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        assert!(saved.sidebar_show_stopped);
        window.close();

        let restored = open_with_agents(vec![make_agent("lead", None, CliKind::Claude, AgentState::Stopped)], Some(saved));
        assert!(ask(&restored, |app, _| app.sidebar_show_stopped), "Show Stopped survives restart");
        assert_eq!(tree_row_handles(&restored), vec!["lead"]);
        restored.close();
    }

    #[test]
    fn filters_keep_ancestors_keep_shown_agent_and_keep_tab_badges_whole() {
        let _lint = olo_kit::lint::Lint::new();
        let mut b_api = make_agent("b-api", Some("lead"), CliKind::Codex, AgentState::Working);
        b_api.tags = vec!["backend".into()];
        b_api.status_note = Some("migrating billing".into());
        let b_ask = make_agent(
            "b-ask",
            Some("lead"),
            CliKind::Claude,
            AgentState::WaitingQuestion(olo_armada_proto::QuestionBox {
                question_id: "q1".into(),
                prompt: "Proceed?".into(),
                options: vec!["Yes".into()],
                queued: false,
                raised_at: 0,
                dialog: None,
            }),
        );
        let b_stopped = make_agent("b-old", Some("lead"), CliKind::Pi, AgentState::Stopped);
        let window = open_with_agents(
            vec![make_agent("lead", None, CliKind::Claude, AgentState::Idle), b_api, b_ask, b_stopped],
            None,
        );
        ask(&window, |app, cx| {
            app.choose_agent("b-ask".into());
            cx.invalidate();
        });
        assert_eq!(ask(&window, |app, _| app.tab_badges().0[0].as_ref().map(|(c, _)| c.to_string())), Some("1".into()));

        // Filter by tag + harness + status note: hides b-ask from sidebar, keeps b-ask shown in Agent tab and keeps badge at 1.
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered("harness:codex tag:backend billing".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-api"]);
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()), Some("b-ask".into()), "shown agent stays shown when filtered out");
        assert_eq!(
            ask(&window, |app, _| app.tab_badges().0[0].as_ref().map(|(c, _)| c.to_string())),
            Some("1".into()),
            "tab badge must count whole project, never filtered rows"
        );

        // Positive state:stopped query reveals stopped rows even while Show Stopped is off.
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered("state:stopped".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-old"]);
        assert!(!ask(&window, |app, _| app.sidebar_show_stopped), "state:stopped query must not mutate Show Stopped");

        // Clearing filter restores b-ask lit in the tree.
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered(String::new()), cx));
        let sel_row = ask(&window, |app, _| app.agent_list.state().single().and_then(|i| app.side_rows.get(i)).and_then(|r| r.key.as_agent().map(str::to_owned)));
        assert_eq!(sel_row, Some("b-ask".into()), "shown agent's row comes back lit when filter clears");

        // SavedWindowState keeps active sidebar query across reload.
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered("state:waiting".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-ask"]);
        let saved: SavedWindowState = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        assert_eq!(saved.sidebar_query, "state:waiting");
        window.close();
    }

    #[test]
    fn tree_folding_keys_summaries_hoisted_attention_search_restore_and_persistence() {
        let _lint = olo_kit::lint::Lint::new();
        let deep_ask = make_agent(
            "b-leaf",
            Some("b-mid"),
            CliKind::Claude,
            AgentState::WaitingApproval(serde_json::from_value(serde_json::json!({
                "approval_id": "ap1",
                "tool": "bash",
                "summary": "Run tests?",
                "choices": [],
                "raw_box": "",
                "raised_at": 0
            }))
            .unwrap()),
        );
        let window = open_with_agents(
            vec![
                make_agent("lead", None, CliKind::Claude, AgentState::Idle),
                make_agent("b-mid", Some("lead"), CliKind::Codex, AgentState::Idle),
                make_agent("b-work", Some("b-mid"), CliKind::Antigravity, AgentState::Working),
                deep_ask,
                make_agent("b-old", Some("b-mid"), CliKind::Pi, AgentState::Stopped),
            ],
            None,
        );
        ask(&window, |app, cx| {
            app.choose_agent("b-leaf".into());
            cx.invalidate();
        });
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid", "b-leaf", "b-work"]);

        // Fold b-mid: hides b-leaf and b-work, shows summary + hoisted attention, and lights b-mid while keeping b-leaf shown.
        ask(&window, |app, cx| app.message(Msg::ToggleFold(RowKey::Agent("b-mid".into()), false), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid"]);
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()), Some("b-leaf".into()));
        let lit = ask(&window, |app, _| app.agent_list.state().single().and_then(|i| app.side_rows.get(i)).and_then(|r| r.key.as_agent().map(str::to_owned)));
        assert_eq!(lit, Some("b-mid".into()), "folded parent must be lit in place of selected descendant");
        let summary = ask(&window, |app, _| app.side_rows.iter().find(|r| r.key.as_agent() == Some("b-mid")).and_then(|r| r.fold_summary.clone())).unwrap();
        assert_eq!(summary.total, 2);
        assert_eq!(summary.working, 1);
        assert_eq!(summary.needing, 1);
        assert_eq!(summary.stopped_hidden, 1);
        assert_eq!(summary.attention, AttentionSeverity::Warning);
        assert_eq!(fold_summary_line(&summary), "2 agents, 1 working, 1 needs you · 1 stopped, hidden");

        // Search opens folded b-mid to show matching b-work, then clearing restores the fold.
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered("b-work".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid", "b-work"]);
        let waiting = || olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Waiting on you"));
        let shortcut = waiting().expect("the filter hid a pending approval");
        assert_eq!(shortcut.value.as_deref(), Some("1"));
        let at = point(px(shortcut.x + 12.), px(shortcut.y + shortcut.height / 2.));
        let sent = ask(&window, move |_, cx| {
            cx.headless_click(at);
            cx.headless_move(at, None, Default::default())
        });
        sent.recv_timeout(WAIT).expect("the display thread sent the click");
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid", "b-leaf"]);
        assert!(waiting().is_none(), "the waiting child already shows");
        let saved = ask(&window, |app, cx| {
            let leaf = app.agents.iter_mut().find(|a| a.handle == "b-leaf").unwrap();
            let old = std::mem::replace(&mut leaf.state, AgentState::Idle);
            cx.invalidate();
            old
        });
        assert!(tree_row_handles(&window).is_empty());
        assert!(waiting().is_none());
        ask(&window, move |app, cx| {
            app.agents.iter_mut().find(|a| a.handle == "b-leaf").unwrap().state = saved;
            cx.invalidate();
        });
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid", "b-leaf"]);
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered(String::new()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid"], "clearing search restores saved fold");

        // Option-click recursive fold on lead folds both lead and b-mid; View Expand All opens all.
        ask(&window, |app, cx| app.message(Msg::ToggleFold(RowKey::Agent("lead".into()), true), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead"]);
        ask(&window, |app, cx| app.message(Msg::RunCommand("tree.open-all".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid", "b-leaf", "b-work"]);

        // View Collapse All folds lead and b-mid; choosing b-leaf via ShowAgent unfolds ancestors.
        ask(&window, |app, cx| app.message(Msg::RunCommand("tree.fold-all".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead"]);
        ask(&window, |app, cx| app.message(Msg::ShowAgent("b-leaf".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid", "b-leaf", "b-work"]);

        // Keyboard Left folds open parent, Left on folded child moves to parent, Right opens.
        ask(&window, |app, cx| {
            app.choose_agent("b-mid".into());
            app.agent_list.focus(cx);
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        ask(&window, |_, cx| cx.headless_key("left")).recv_timeout(WAIT).unwrap();
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid"], "Left folds open parent");
        ask(&window, |_, cx| cx.headless_key("left")).recv_timeout(WAIT).unwrap();
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()), Some("lead".into()), "Left on folded child moves to parent");
        ask(&window, |_, cx| cx.headless_key("down")).recv_timeout(WAIT).unwrap();
        ask(&window, |_, cx| cx.headless_key("right")).recv_timeout(WAIT).unwrap();
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid", "b-leaf", "b-work"], "Right opens folded parent");

        // Clicking a parent's disclosure latch toggles folding without moving selection or stealing terminal focus.
        ask(&window, |app, cx| {
            app.choose_agent("b-leaf".into());
            app.tab = MainTab::Agent;
            app.terminal.update(cx, |t, cx| t.take_keyboard(cx));
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        let b_mid_row = olo_kit::lint::nodes(&window)
            .into_iter()
            .find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|s| s.starts_with("b-mid")))
            .expect("b-mid row must be drawn");
        let latch_x = b_mid_row.x + m::CELL_INSET + 14.0 + 5.0;
        let latch_y = b_mid_row.y + 13.0;
        let at = point(px(latch_x), px(latch_y));
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).unwrap();
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid"], "clicking b-mid latch must fold it");
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()), Some("b-leaf".into()), "clicking latch must not move selection");
        assert!(!ask(&window, |app, cx| app.agent_list.is_focused(cx)), "clicking latch must not leave keyboard on the sidebar list");

        // Folds survive project switch and SavedWindowState restart.
        ask(&window, |app, cx| app.set_active_tree(Some("p2".into()), cx));
        ask(&window, |app, cx| app.set_active_tree(Some("t".into()), cx));
        assert_eq!(tree_row_handles(&window), vec!["lead", "b-mid"], "fold kept across project switch");
        let saved: SavedWindowState = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        window.close();

        let restored = open_with_agents(
            vec![
                make_agent("lead", None, CliKind::Claude, AgentState::Idle),
                make_agent("b-mid", Some("lead"), CliKind::Codex, AgentState::Idle),
                make_agent("b-work", Some("b-mid"), CliKind::Antigravity, AgentState::Working),
            ],
            Some(saved),
        );
        assert_eq!(tree_row_handles(&restored), vec!["lead", "b-mid"], "fold kept across restart");
        restored.close();
    }

    #[test]
    fn edit_find_reaches_active_tabs_search_or_sidebar() {
        let _lint = olo_kit::lint::Lint::new();
        let window = open_with_agents(vec![make_agent("lead", None, CliKind::Claude, AgentState::Idle)], None);
        ask(&window, |app, cx| {
            app.tab = MainTab::Agent;
            app.message(Msg::RunCommand("edit.find".into()), cx);
        });
        assert!(ask(&window, |app, cx| app.sidebar_search.read(cx).is_focused(cx)), "Find on Agent tab focuses sidebar search");

        // Status -> Jobs with no jobs (empty state, no Jobs search mounted): falls back to sidebar search.
        ask(&window, |app, cx| {
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        ask(&window, |app, cx| app.message(Msg::RunCommand("edit.find".into()), cx));
        assert!(ask(&window, |app, cx| app.sidebar_search.read(cx).is_focused(cx)), "Find on empty Jobs falls back to sidebar search");

        // Status -> Jobs with jobs: Find focuses Jobs' search field.
        let job: JobRecord = serde_json::from_value(serde_json::json!({
            "job_id": "lint",
            "tree_id": "t",
            "requested_by": "lead",
            "name": "lint",
            "command": ["make", "lint"],
            "cwd": "/var/tmp",
            "status": "succeeded",
            "created_at": 1,
            "started_at": 1,
            "finished_at": 2
        }))
        .unwrap();
        ask(&window, move |app, cx| {
            app.jobs = vec![job];
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        ask(&window, |app, cx| app.message(Msg::RunCommand("edit.find".into()), cx));
        assert!(ask(&window, |app, cx| app.jobs_pane.search_focused(cx)), "Find on Status -> Jobs focuses Jobs search");

        // Status -> List (no search field of its own): Find focuses sidebar search.
        ask(&window, |app, cx| {
            app.board_pane.view = crate::board::BoardView::List;
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        ask(&window, |app, cx| app.message(Msg::RunCommand("edit.find".into()), cx));
        assert!(ask(&window, |app, cx| app.sidebar_search.read(cx).is_focused(cx)), "Find on Status -> List falls back to sidebar search");

        // Agent Screens (when ready with screens): Find focuses Screens search.
        ask(&window, |app, cx| {
            app.tab = MainTab::Screens;
            app.screens_pane.seed_ready_for_test(vec![olo_rex_link::screen_wire::HostScreen {
                name: "web".into(),
                title: Some("web".into()),
                state: HostScreenState::Running,
                width: 1280,
                height: 800,
                scale: 1.0,
                sound: false,
                pid: None,
                started: Some(1),
                last_used: None,
                actions: None,
                controlled: false,
                owner: None,
                started_by: None,
            }]);
            app.screens_listed(cx);
        });
        ask(&window, |_, _| ());
        ask(&window, |app, cx| app.message(Msg::RunCommand("edit.find".into()), cx));
        assert!(ask(&window, |app, cx| app.screens_pane.search_focused(cx)), "Find on Agent Screens focuses Screens search");

        // Down from sidebar search moves focus into the agent tree.
        ask(&window, |app, cx| {
            app.tab = MainTab::Agent;
            app.message(Msg::RunCommand("edit.find".into()), cx);
        });
        ask(&window, |_, _| ());
        ask(&window, |_, cx| cx.headless_key("down")).recv_timeout(WAIT).unwrap();
        assert!(ask(&window, |app, cx| app.agent_list.is_focused(cx)), "Down from sidebar search moves focus into tree");
        window.close();
    }

    #[test]
    fn single_agent_matcher_for_palette_matches_words_facets_and_negations() {
        let mut a = make_agent("b-billing", Some("lead"), CliKind::Codex, AgentState::Working);
        a.tags = vec!["payments".into(), "urgent".into()];
        a.status_note = Some("fixing invoice totals".into());

        assert!(agent_matches_words(&a, &[Needle::new("billing"), Needle::new("invoice")]));
        assert!(agent_matches_words(&a, &[Needle::new("codex"), Needle::new("payments")]));
        assert!(!agent_matches_words(&a, &[Needle::new("billing"), Needle::new("frontend")]));

        let q = Query::parse("state:working harness:codex tag:payments -frontend", SIDEBAR_KEYS);
        assert!(agent_matches_query(&a, &q));
        let q_excl = Query::parse("state:working -tag:urgent", SIDEBAR_KEYS);
        assert!(!agent_matches_query(&a, &q_excl));

        // Filter menu builds Show Stopped + inline State + Harness/Tag submenus and applies commands.
        let facets = sidebar_facets(&[a.clone(), make_agent("b-old", None, CliKind::Claude, AgentState::Stopped)], &[]);
        let menu = build_filter_menu("state:working", &facets, false, 1);
        assert!(menu.items.iter().any(|i| matches!(i, olo_kit::MenuItem::Action(act) if act.command == "toggle:stopped")));
        assert!(menu.items.iter().any(|i| matches!(i, olo_kit::MenuItem::Action(act) if act.command == "facet:state:working" && act.checked)));
        assert!(menu.items.iter().any(|i| matches!(i, olo_kit::MenuItem::Submenu(sub) if sub.title == "Harness")));
        assert!(menu.items.iter().any(|i| matches!(i, olo_kit::MenuItem::Submenu(sub) if sub.title == "Tag")));
        assert!(menu.items.iter().any(|i| matches!(i, olo_kit::MenuItem::Action(act) if act.command == "clear")));
        assert!(matches!(apply_filter_menu_command("toggle:stopped", "", &facets), Some(FilterChoice::ToggleStopped)));
        match apply_filter_menu_command("facet:harness:codex", "state:working", &facets) {
            Some(FilterChoice::SetQuery(next)) => assert!(next.contains("harness:codex") && next.contains("state:working")),
            _ => panic!("expected updated query with harness:codex"),
        }
        match apply_filter_menu_command("clear", "state:working", &facets) {
            Some(FilterChoice::SetQuery(next)) => assert!(next.is_empty()),
            _ => panic!("expected empty query on clear"),
        }
    }
}
