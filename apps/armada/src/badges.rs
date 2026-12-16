//! What the tabs' badges count. One rule for every tab (HACKING, "Olo Agent Armada",
//! "A tab's badge"): an **amber** count is of faults that stand (each one stops an agent
//! from starting, signing in or being served); it stays while they stand (showing the tab
//! clears nothing), and the tab says each one in words with what mends it, the row at
//! fault first and its sentence under its table while it is selected; a **slate** count
//! is of what the person hasn't seen yet, and goes when the tab is shown. Never both on
//! one tab. Every badge's tip says what it counts, and agents read that as the tab's value.
//!
//! Providers: a program counts when an agent of the tree is set to run it and it can't
//! sign in, or when it is set to sign in with the Token Pool and the pool has no account
//! of its kind (a way chosen that can't work); a program just installed that nobody signed
//! in and no agent runs is "Not signed in", plainly, and no fault. A pool account counts
//! when it is signed out, or out of quota with no other account of its kind to serve in
//! its place; one with little quota left is said in its row (amber), and is no fault: it
//! still serves. (Ben, 2026-12-07, of a "(1)" stuck on the Providers tab: it counted the
//! pool's ChatGPT account, serving with 15% of its quota left, as a fault, and nothing on
//! the tab said so.)

use olo_armada_proto::{AgentView, PoolStatus, ProviderConfigInfo};

use super::*;

/// What is at fault, and where it is on its tab.
#[derive(Clone, Debug, PartialEq)]
pub enum FaultOf {
    Program(CliKind),
    /// A Token Pool account, by its id.
    Account(String),
}

/// What kind of fault: what the tab's heading and the badge's tip count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// A program an agent uses isn't on the host.
    NotInstalled,
    /// A program an agent uses has no way to sign in.
    CantSignIn,
    /// A Token Pool account can't serve, and none of its kind can in its place.
    CantServe,
    /// A managed program needs the operator to repair a fault.
    AccountPool,
}

/// A fault the Providers tab counts: where, what kind, and what is wrong with what mends
/// it, naming the tab's controls as the tab shows them.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub of: FaultOf,
    pub kind: FaultKind,
    pub said: String,
}

/// A tab's badge: its count and its colour.
pub type Badge = Option<(SharedString, olo_theme::Rgba)>;

/// The kind of account a program needs in the pool, as the pool's accounts name it.
pub(crate) fn pool_provider(cli: CliKind) -> Option<(&'static str, &'static str)> {
    match cli {
        CliKind::Claude => Some(("claude", "Claude")),
        CliKind::Codex => Some(("codex", "ChatGPT")),
        _ => None,
    }
}

/// What the Providers tab counts, in its order: the programs, then the pool's accounts.
/// `pool_button` is the pool's button as the tab names it ("Open Token Pool" for the
/// desktop's own, "Manage Token Pool…" for a host's): the sentences name what is there.
fn provider_faults(providers: &[ProviderConfigInfo], agents: &[AgentView], pool: &PoolStatus, pool_button: &'static str, managed: impl Fn(CliKind) -> bool) -> Vec<Fault> {
    // (Named as the button says it, in the person's language.)
    let pool_button = olo_kit::words::tr(pool_button);
    let mut faults = Vec::new();
    // (Who uses it: one, or the first and how many more. "It’s used by": a verb that
    // agrees with one and with several.)
    let runs = |cli: CliKind| -> Option<String> {
        let runs: Vec<&str> = agents.iter().filter(|a| a.cli == cli).map(|a| a.handle.as_str()).collect();
        match runs.len() {
            0 => None,
            1 => Some(runs[0].to_owned()),
            n => Some(olo_kit::tr!("{} and {} more", runs[0], n - 1)),
        }
    };
    let program_fault = |cli: CliKind, kind: FaultKind, said: String| Fault { of: FaultOf::Program(cli), kind, said };
    // (Not installed, and an agent uses it: it can't start. Pi's too: it has no sign-in
    // here, but it has to be there.)
    for program in providers.iter().filter(|p| !p.cli_available) {
        if let Some(who) = runs(program.cli) {
            let said = olo_kit::tr!("{} isn’t installed on this host, and it’s used by {}, which can’t start without it: install it there.", program.display_name.as_str(), who);
            faults.push(program_fault(program.cli, FaultKind::NotInstalled, said));
        }
    }
    for program in providers.iter().filter(|p| p.cli_available && p.cli != CliKind::Pi && !managed(p.cli)) {
        let name = program.display_name.as_str();
        let serving = |provider: &str| pool.accounts.iter().any(|a| a.enabled && a.provider == provider);
        if program.use_token_pool
            && let Some((provider, kind)) = pool_provider(program.cli)
            && !serving(provider)
        {
            let said = if pool.accounts.iter().any(|a| a.provider == provider) {
                olo_kit::tr!("{} signs in with the Token Pool, whose {} accounts are all paused: turn one on ({}) or choose Its own sign-in.", name, kind, pool_button)
            } else {
                olo_kit::tr!("{} signs in with the Token Pool, which has no {} account: add one ({}) or choose Its own sign-in.", name, kind, pool_button)
            };
            faults.push(program_fault(program.cli, FaultKind::CantSignIn, said));
            continue;
        }
        if !program.use_token_pool
            && !program.direct_signed_in
            && let Some(who) = runs(program.cli)
        {
            faults.push(program_fault(program.cli, FaultKind::CantSignIn, olo_kit::tr!("{} isn’t signed in, and it’s used by {}: choose Sign In… under the list.", name, who)));
        }
    }
    for account in pool.accounts.iter().filter(|a| a.enabled) {
        let others_serve = || pool.accounts.iter().any(|b| b.id != account.id && b.enabled && b.provider == account.provider && b.status == "healthy");
        let said = match account.status.as_str() {
            "signed out" => olo_kit::tr!("{} is signed out of the Token Pool: sign in to it again ({}).", account.label, pool_button),
            "limited" if !others_serve() => olo_kit::tr!("{} is out of quota, and the Token Pool has no other account of its kind to serve with: add one ({}).", account.label, pool_button),
            _ => continue,
        };
        faults.push(Fault { of: FaultOf::Account(account.id.clone()), kind: FaultKind::CantServe, said });
    }
    faults
}

/// How many faults of each kind, in words: for the programs' heading (`programs`: "1
/// not installed · 1 can’t sign in") or for the badge's tip, which counts the pool's
/// accounts too and says what each count is of.
pub fn faults_counted(faults: &[Fault], programs: bool) -> Option<String> {
    let of = |kind: FaultKind| faults.iter().filter(|f| f.kind == kind).count() as u64;
    let mut parts = Vec::new();
    let (missing, unsigned, unserved) = (of(FaultKind::NotInstalled), of(FaultKind::CantSignIn), of(FaultKind::CantServe));
    if missing > 0 {
        parts.push(if programs {
            olo_kit::words::count(missing, "1 not installed", "{n} not installed")
        } else {
            olo_kit::words::count(missing, "1 program isn’t installed", "{n} programs aren’t installed")
        });
    }
    if unsigned > 0 {
        parts.push(if programs {
            olo_kit::words::count(unsigned, "1 can’t sign in", "{n} can’t sign in")
        } else {
            olo_kit::words::count(unsigned, "1 program can’t sign in", "{n} programs can’t sign in")
        });
    }
    let managed = of(FaultKind::AccountPool);
    if managed > 0 {
        parts.push(olo_kit::words::count(managed, "1 Account Pool fault", "{n} Account Pool faults"));
    }
    if unserved > 0 && !programs {
        parts.push(olo_kit::words::count(unserved, "1 Token Pool account can’t serve", "{n} Token Pool accounts can’t serve"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// A badge's tip: what it counts, in a line; a fault alone, its sentence.
fn providers_tip(faults: &[Fault]) -> Option<SharedString> {
    if let [one] = faults {
        return Some(one.said.clone().into());
    }
    faults_counted(faults, false).map(SharedString::from)
}

/// The slate of what is new to the person (a tab's count of it, a pin's mark): a neutral,
/// no status's colour.
pub(crate) fn slate() -> olo_theme::Rgba {
    if theme::palette().mode == olo_theme::ThemeMode::Dark { [0x8C, 0x9D, 0xB3, 0xFF] } else { [0x5E, 0x6E, 0x84, 0xFF] }
}

impl ArmadaApp {
    /// The Providers tab's faults now.
    pub(crate) fn provider_faults(&self) -> Vec<Fault> {
        let mut faults = provider_faults(&self.providers, &self.agents, &self.pool, self.pool_button(), |cli| self.uses_account_page(cli));
        if self.account_capable() {
            // A scheduled quota check needs no action. The host marks faults that still need repair.
            for cli in crate::providers::PROGRAMS {
                let Some(row) = self.account_program(cli).filter(|p| p.fault) else { continue };
                if faults.iter().any(|f| f.of == FaultOf::Program(cli)) { continue }
                let why = crate::provider_accounts::why(row).unwrap_or_else(|| crate::provider_accounts::phase(row));
                let said = format!("{} · {why}", cli.display_name());
                let at = faults.partition_point(|f| matches!(f.of, FaultOf::Program(_)));
                faults.insert(at, Fault { of: FaultOf::Program(cli), kind: FaultKind::AccountPool, said });
            }
        }
        faults
    }

    /// The Providers tab was shown: the row of its first fault is selected (and scrolled
    /// to), so what the badge counted is the first thing there.
    pub(crate) fn show_first_fault(&mut self, cx: &mut Cx<Self>) {
        let Some(first) = self.provider_faults().into_iter().next() else { return };
        if let FaultOf::Program(cli) = first.of {
            self.select_account_program(Some(cli));
        }
        let (list, row) = match &first.of {
            FaultOf::Program(cli) => (&self.program_list, crate::providers::PROGRAMS.iter().position(|c| c == cli)),
            FaultOf::Account(id) => (&self.pool_account_list, self.pool.accounts.iter().position(|a| &a.id == id)),
        };
        if let Some(row) = row {
            list.select_row(row);
            if let Some(shown) = list.shown_row(row) {
                list.reveal(cx, shown);
            }
            cx.invalidate();
        }
    }

    /// Each tab's badge, and its tip: the Agent tab's agents that need the person, Status's
    /// decisions that wait on the person (Decisions for Owner: each stands until it is
    /// decided, as a fault does), Agent Pins' asks (else its pins not seen), the Providers
    /// tab's faults.
    pub(crate) fn tab_badges(&self) -> (Vec<Badge>, Vec<Option<SharedString>>) {
        let needing = self.agents.iter().filter(|a| a.needs_someone()).count() as u64;
        let deciding = self.board.iter().filter(|e| e.section == BoardSection::DecisionsForOwner).count() as u64;
        let faults = self.provider_faults();
        let amber = |n: u64| (n > 0).then(|| (SharedString::from(n.to_string()), WARNING_AMBER));
        // (Activity's: what the person hasn't seen, in slate; gone when the tab is shown.)
        let unseen = u64::from(self.activity_unseen());
        let new = (unseen > 0 && self.tab != MainTab::Activity).then(|| (SharedString::from(unseen.to_string()), slate()));
        // (Agent Pins: in amber, the pins that want the person, each once: its agent asks
        // (`--attention`) till they deal with it, or it waits on their answer by its kind's
        // data (a decision's question, a plan to approve) till its agent sets the answer;
        // else in slate, those pinned that they haven't seen, gone once shown.)
        let wanting = self.pins.iter().filter(|p| p.wants_person()).count() as u64;
        let waiting = self.pins.iter().filter(|p| p.waits.is_some()).count() as u64;
        let pinned = if self.tab == MainTab::Pins { 0 } else { self.activity.pins_new.iter().filter(|p| p.added).count() as u64 };
        let (pins, pins_tip) = if wanting > 0 {
            let tip = match waiting {
                0 => olo_kit::words::count(wanting, "1 pin asks you to look at it", "{n} pins ask you to look at them"),
                w if w == wanting => olo_kit::words::count(wanting, "1 pin waits for your answer", "{n} pins wait for your answer"),
                _ => olo_kit::words::count(wanting, "1 pin waits for you", "{n} pins wait for you"),
            };
            (amber(wanting), Some(tip.into()))
        } else if pinned > 0 {
            (Some((SharedString::from(pinned.to_string()), slate())), Some(olo_kit::words::count(pinned, "1 pin you haven’t seen", "{n} pins you haven’t seen").into()))
        } else {
            (None, None)
        };
        let badges = vec![amber(needing), amber(deciding), pins, None, None, amber(faults.len() as u64), None, new.clone()];
        let tips = vec![
            (needing > 0).then(|| olo_kit::words::count(needing, "1 agent needs you: an approval, a question or a sign-in", "{n} agents need you: an approval, a question or a sign-in").into()),
            (deciding > 0).then(|| olo_kit::words::count(deciding, "1 decision for you", "{n} decisions for you").into()),
            pins_tip,
            None,
            None,
            providers_tip(&faults),
            None,
            new.map(|_| olo_kit::words::count(unseen, "1 item in Activity you haven’t seen", "{n} items in Activity you haven’t seen").into()),
        ];
        (badges, tips)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(cli: CliKind, signed_in: bool, pool: bool) -> ProviderConfigInfo {
        ProviderConfigInfo {
            cli,
            display_name: cli.display_name().to_owned(),
            supports_pool: pool_provider(cli).is_some(),
            use_token_pool: pool,
            cli_available: true,
            direct_signed_in: signed_in,
            direct_email: None,
            direct_detail: None,
            program: None,
            quota_issue: None,
            skills: None,
        }
    }

    fn agent(handle: &str, cli: CliKind) -> AgentView {
        serde_json::from_value(serde_json::json!({ "agent_id": handle, "handle": handle, "tree_id": "t", "cli": cli, "cwd": "/var/tmp", "state": AgentState::Idle, "updated_at": 0 })).unwrap()
    }

    #[test]
    fn account_pool_counts_one_failed_save_until_it_recovers() {
        use crate::projects::test_host::{ask, status};
        use olo_armada_proto::provider_accounts::REVISION;
        let _lint = olo_kit::lint::Lint::new();
        let window = open_window(WindowOptions::new("Olo Agent Armada", 900., 680.), |cx| {
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            ArmadaApp::with_config(None, config, cx)
        });
        ask(&window, |app, cx| {
            app.status = Some(status(true));
            app.status.as_mut().unwrap().account_pool_revision = Some(REVISION);
            app.providers = vec![program(CliKind::Codex, false, false)];
            app.agents = vec![agent("kim", CliKind::Codex)];
            let index = MainTab::TokenPool.index();
            for (phase, reason, fault, wake, waiting) in [
                ("blocked", "waiting_for_quota", false, true, false),
                ("blocked", "save_failed", true, true, false),
                ("blocked", "save_failed", true, false, true),
                ("ready", "", false, false, false),
            ] {
                let waiting = waiting.then_some(serde_json::json!({"tree":"tools","handle":"kim"}));
                let snapshot = serde_json::from_value(serde_json::json!({"revision":REVISION,"programs":[{
                    "cli":"codex","mode":"account_pool","phase":phase,"reason":(!reason.is_empty()).then_some(reason),
                    "wake":wake.then_some(2200000000000i64),
                    "waiting":waiting.as_slice(),
                    "counts":olo_armada_proto::provider_accounts::Counts::default(),"actions":[],"fault":fault,"accounts":[]
                }]})).unwrap();
                app.account_event(crate::provider_accounts::Event::Listed(app.connect_generation, std::time::Instant::now(), Some(snapshot)), cx);
                let (badges, tips) = app.tab_badges();
                if fault {
                    assert_eq!(badges[index], Some(("1".into(), WARNING_AMBER)));
                    let tip = tips[index].as_deref().unwrap();
                    assert!(tip.contains("Codex") && tip.contains("Retry"), "{tip:?}");
                } else {
                    assert!(badges[index].is_none(), "{phase} {reason} needs no intervention");
                }
            }
        });
        window.close();
    }

    /// Ben's stuck "(1)": a program just installed that no agent runs and nobody signed
    /// in is no fault; one an agent runs is, said with who runs it and what mends it;
    /// signed in (mended), it goes, whatever tab is shown. A pool account with a fifth of
    /// its quota left still serves: no fault. A program not installed is a fault only
    /// where an agent runs it (b-copy, a Pi agent, said nothing while it couldn't start).
    #[test]
    fn the_providers_badge_counts_only_what_is_wrong_and_says_it() {
        let claude = program(CliKind::Claude, true, true);
        let mut pool = PoolStatus::default();
        pool.accounts.push(
            serde_json::from_value(serde_json::json!({ "id": "a1", "provider": "claude", "label": "Work", "enabled": true, "priority": 0, "status": "healthy", "quota_remaining_pct": 20.0 })).unwrap(),
        );
        let codex = program(CliKind::Codex, false, false);
        let open = "Open Token Pool";
        let quiet = provider_faults(&[claude.clone(), codex.clone()], &[agent("lead", CliKind::Claude)], &pool, open, |_| false);
        assert!(quiet.is_empty(), "installed, unused, not signed in; a low quota: {quiet:?}");

        let runs_it = provider_faults(&[claude.clone(), codex.clone()], &[agent("lead", CliKind::Claude), agent("b-1", CliKind::Codex)], &pool, open, |_| false);
        assert_eq!(
            runs_it,
            vec![Fault { of: FaultOf::Program(CliKind::Codex), kind: FaultKind::CantSignIn, said: "Codex isn’t signed in, and it’s used by b-1: choose Sign In… under the list.".into() }]
        );
        assert_eq!(providers_tip(&runs_it).map(|tip| tip.to_string()), Some(runs_it[0].said.clone()), "the badge's tip says the fault");

        let signed_in = program(CliKind::Codex, true, false);
        assert!(provider_faults(&[claude.clone(), signed_in], &[agent("b-1", CliKind::Codex)], &pool, open, |_| false).is_empty());

        // Not installed: no fault while no agent runs it; one that does can't start.
        let pi = ProviderConfigInfo { cli_available: false, ..program(CliKind::Pi, false, false) };
        assert!(provider_faults(&[claude.clone(), pi.clone()], &[agent("lead", CliKind::Claude)], &pool, open, |_| false).is_empty(), "not installed, unused");
        let missing = provider_faults(&[claude.clone(), pi.clone()], &[agent("b-copy", CliKind::Pi)], &pool, open, |_| false);
        assert_eq!(
            missing,
            vec![Fault {
                of: FaultOf::Program(CliKind::Pi),
                kind: FaultKind::NotInstalled,
                said: "Pi isn’t installed on this host, and it’s used by b-copy, which can’t start without it: install it there.".into()
            }]
        );

        // Counted by kind, its words true of each: Pi needs no sign-in, it is missing.
        let both = provider_faults(&[claude, codex, pi], &[agent("b-copy", CliKind::Pi), agent("b-1", CliKind::Codex), agent("b-2", CliKind::Codex)], &pool, "Manage Token Pool…", |_| false);
        assert_eq!(faults_counted(&both, true).as_deref(), Some("1 not installed · 1 can’t sign in"));
        assert_eq!(providers_tip(&both).map(|tip| tip.to_string()).as_deref(), Some("1 program isn’t installed · 1 program can’t sign in"));
        assert!(both[1].said.contains("it’s used by b-1 and 1 more:"), "{}", both[1].said);
        // And a pool account's names the pool's button as the tab shows it.
        pool.accounts.push(serde_json::from_value(serde_json::json!({ "id": "a2", "provider": "codex", "label": "Home", "enabled": true, "priority": 0, "status": "signed out" })).unwrap());
        let out = provider_faults(&[], &[], &pool, "Manage Token Pool…", |_| false);
        assert_eq!(out.iter().map(|f| f.said.as_str()).collect::<Vec<_>>(), vec!["Home is signed out of the Token Pool: sign in to it again (Manage Token Pool…)."]);
    }
}
