//! Pure data aggregation, tab badges, and synthetic demo fixtures for the
//! Token Pool window: of the pool it shows, this computer's or (in Olo Rex
//! Client's window of it) a host's. Nothing here is of another machine.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
};

use olo_kit::{palette::Hue, widgets::Light};
use olo_token_pool::{
    activity::{Activity, Direct, DirectUse, Minute},
    gateway::{Open, Pool, Served},
    model::{Account, Outcome, Provider, RECENT, Request, ResetCredit, Usage, Window as QuotaWindow, now, today},
    running::{Connections, Daemon, Process, Running},
    schedule,
};

/// The three tabs of the unified Token Pool window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Accounts = 0,
    Activity = 1,
    /// The pool's service: how it stands, its switch and its restart, the
    /// clients that use it and what of theirs is running.
    Service = 2,
}

impl Tab {
    pub fn from_index(i: usize) -> Tab {
        match i {
            1 => Tab::Activity,
            2 => Tab::Service,
            _ => Tab::Accounts,
        }
    }

    pub fn parse_name(s: &str) -> Option<Tab> {
        match s.trim().to_ascii_lowercase().as_str() {
            "accounts" | "0" => Some(Tab::Accounts),
            "activity" | "clients" | "1" => Some(Tab::Activity),
            // ("machines", "hosts": the tab's names before each pool was its own.)
            "service" | "machines" | "hosts" | "2" => Some(Tab::Service),
            _ => None,
        }
    }
}

/// The names of the Rex hosts by their ids (Preferences ▸ Rex), for an
/// account whose sign-in a pool from before kept on one by its id
/// ([`keeper_name`]): set as the settings are read and as they change.
static KEEPERS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub fn set_keepers(names: HashMap<String, String>) {
    *KEEPERS.lock().unwrap() = Some(names);
}

/// The pool an account's sign-in was moved to (`Account::kept_on`), as the
/// person knows it: its name as Sync from Desktop marked it, or the name
/// of the host a pool from before knew by its id.
pub fn keeper_name(kept_on: &str) -> String {
    KEEPERS.lock().unwrap().as_ref().and_then(|names| names.get(kept_on).cloned()).unwrap_or_else(|| kept_on.to_owned())
}

/// Whether `account` is out of quota at time `t`, returning `Some(resets_at)`
/// when blocked. Handles shared-window accounts (`schedule::blocked_until`)
/// AND Antigravity accounts with only model-scoped windows: a reported family
/// is out of quota if ANY window covering it is exhausted (e.g. 5-hour 100%
/// while weekly is 30%), and the account is out of quota when every reported
/// family is blocked.
pub fn account_out_of_quota(a: &Account, t: i64) -> Option<Option<i64>> {
    if let Some(until) = schedule::blocked_until(a, "", t) {
        return Some(Some(until));
    }
    let non_overage: Vec<&QuotaWindow> = a.windows.iter().filter(|w| w.name != "overage" && w.name != "seven_day_overage_included").collect();
    if !non_overage.is_empty() && non_overage.iter().all(|w| !w.models.is_empty()) {
        let mut families: Vec<&str> = Vec::new();
        for w in &non_overage {
            for m in &w.models {
                if !families.contains(&m.as_str()) {
                    families.push(m.as_str());
                }
            }
        }
        if !families.is_empty() && families.iter().all(|fam| a.model_cooldowns.get(*fam).is_some_and(|&c| c > t) || non_overage.iter().any(|w| w.applies_to(fam) && w.exhausted(t))) {
            let earliest = non_overage.iter().filter(|w| w.exhausted(t)).filter_map(|w| w.resets_at.filter(|&r| r > t)).chain(a.model_cooldowns.values().copied().filter(|&c| c > t)).min();
            return Some(earliest);
        }
    }
    None
}

/// Whether `account` is currently serving from paid usage credits on either its
/// shared quota or any model-scoped bucket.
#[allow(dead_code)]
pub fn account_any_paid(a: &Account, t: i64) -> bool {
    account_paid_scope(a, t).is_some()
}

/// Active paid-usage-credits state for `account` at `t`: returns
/// `Some((optional_family_label, resets_at))` when either account-wide `paid`
/// or any model-scoped `model_paid` entry is active (even if another model
/// family on the same account still has plan allowance).
pub fn account_paid_scope(a: &Account, t: i64) -> Option<(Option<String>, i64)> {
    if let Some(until) = a.paid.as_ref().filter(|p| p.until > t).map(|p| p.until) {
        return Some((None, until));
    }
    a.model_paid.iter().filter(|(_, p)| p.until > t).min_by_key(|(_, p)| p.until).map(|(fam, p)| {
        let label = a.windows.iter().find(|w| w.applies_to(fam) && !w.label.is_empty()).map(|w| w.label.clone()).unwrap_or_else(|| crate::plan_name(fam));
        (Some(label), p.until)
    })
}

/// Whether account `a` is being answered from its usage credits now: a
/// request under way (`open`) sent so, for a model its usage-credit mark
/// covers (the account's own, or its model's). Never another's request on
/// the same account, free on a model with allowance left; and one sent so
/// before "Never Use Usage Credits" was set still is, till it's done
/// (Astra's second review, 2026-11-28, #45).
pub fn spending_now(open: &[olo_token_pool::gateway::Open], a: &Account, t: i64) -> bool {
    open.iter().filter(|o| o.account_id == a.id && o.paid).any(|o| {
        let family = olo_token_pool::model::request_family(o.provider, &o.model);
        a.paid.as_ref().is_some_and(|p| p.until > t) || a.model_paid.iter().any(|(scope, p)| p.until > t && olo_token_pool::model::family_matches(scope, &family))
    })
}

/// Returns accounts for `prov` sorted with problems first (signed out, then
/// exhausted/blocked, then enabled, then paused) so tab alert badges point at
/// visible rows without scrolling.
pub fn sorted_accounts(accounts: &[Account], prov: Provider, t: i64) -> Vec<&Account> {
    let mut out: Vec<&Account> = accounts.iter().filter(|a| a.provider == prov).collect();
    out.sort_by_key(|a| {
        if a.signed_out.is_some() {
            0u8
        } else if a.enabled && account_out_of_quota(a, t).is_some() {
            1u8
        } else if a.enabled {
            2u8
        } else {
            3u8
        }
    });
    out
}

/// A request under way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveReq {
    pub key: String,
    pub account: String,
    pub account_id: String,
    pub provider: Provider,
    pub model: String,
    pub client: String,
    pub started_ms: i64,
}

/// A finished request.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentReq {
    pub key: String,
    pub account: String,
    pub account_id: String,
    pub provider: Provider,
    pub request: Request,
}

/// One account row's day and its newest requests.
#[derive(Clone, Debug, Default)]
pub struct AccountRollup {
    pub total_today: Usage,
    /// Up to [`RECENT`] newest requests for this account, ordered **newest
    /// first** (leftmost tick = newest).
    pub recent: Vec<RecentReq>,
}

/// The requests under way, **newest first**.
pub fn live_requests(pool: &Pool) -> Vec<LiveReq> {
    // (A dormant account's — Antigravity's, an older build's — requests
    // aren't the pool's to show.)
    let mut out: Vec<LiveReq> = pool
        .open
        .iter()
        .filter(|o| o.provider.is_served())
        .map(|o| LiveReq {
            key: format!("local:{}", o.id),
            account: o.account.clone(),
            account_id: o.account_id.clone(),
            provider: o.provider,
            model: o.model.clone(),
            client: o.client.clone(),
            started_ms: o.started,
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.started_ms));
    out
}

/// The newest requests made at `since` (seconds) or later, `limit` at
/// most: the span chosen, as the chart's and as the table says it ("No
/// requests in the last hour"). (With no bound, a request two hours old
/// was listed under Last Hour: Astra's review, 2026-11-28.)
pub fn recent_requests(pool: &Pool, since: i64, limit: usize) -> Vec<RecentReq> {
    let mut out: Vec<RecentReq> = pool
        .served
        .iter()
        .enumerate()
        .filter(|(_, s)| s.provider.is_served() && s.request.at >= since)
        .map(|(idx, s)| RecentReq {
            key: format!("local:{}:{}:{idx}", s.request.at, s.account_id),
            account: s.account.clone(),
            account_id: s.account_id.clone(),
            provider: s.provider,
            request: s.request.clone(),
        })
        .collect();
    out.sort_by(|a, b| b.request.at.cmp(&a.request.at).then_with(|| b.key.cmp(&a.key)));
    out.truncate(limit);
    out
}

/// Each minute's [`Activity`] by client, one entry a minute and client
/// (one with no name: "Other").
pub fn merged_activity(local: &Activity) -> Activity {
    let mut buckets: BTreeMap<(i64, String), Minute> = BTreeMap::new();
    for m in &local.minutes {
        let client = if m.client.is_empty() { "Other".to_owned() } else { m.client.clone() };
        let entry = buckets.entry((m.minute, client.clone())).or_insert_with(|| Minute { minute: m.minute, client, ..Default::default() });
        entry.requests = entry.requests.saturating_add(m.requests);
        entry.failed = entry.failed.saturating_add(m.failed);
        entry.input_tokens = entry.input_tokens.saturating_add(m.input_tokens);
        entry.output_tokens = entry.output_tokens.saturating_add(m.output_tokens);
    }
    Activity { minutes: buckets.into_values().collect(), direct: local.direct.clone(), dirty: false }
}

/// One account's day and its recent requests (newest first).
pub fn account_rollup(account: &Account) -> AccountRollup {
    let total_today = if account.today.0 == today() { account.today.1.clone() } else { Usage::default() };
    let mut recent: Vec<RecentReq> = account
        .recent
        .iter()
        .enumerate()
        .map(|(i, r)| RecentReq {
            key: format!("acct:local:{}:{}:{i}", account.id, r.at),
            account: account.name.clone(),
            account_id: account.id.clone(),
            provider: account.provider,
            request: r.clone(),
        })
        .collect();
    // Newest first (leftmost tick = newest request).
    recent.sort_by_key(|a| std::cmp::Reverse(a.request.at));
    recent.truncate(RECENT);
    AccountRollup { total_today, recent }
}

/// Latest quota sync timestamp across all accounts.
pub fn last_synced_at(pool: &Pool) -> Option<i64> {
    pool.saved.accounts.iter().filter(|a| a.provider.is_served()).filter_map(|a| a.synced).max()
}

/// Computes the optional status badge lights for `[Accounts, Activity, Service]`.
/// Only genuine attention states get badges (no permanent green dot on
/// Activity). `service`: how the pool's service stands where that isn't
/// the pool's own to say (a host's that isn't running, or can't be
/// reached); `off`: turned off, its clients passed through.
pub fn tab_lights(pool: &Pool, running: Option<&Running>, uses: Option<[bool; 2]>, service: Option<Light>, off: bool) -> [Option<Light>; 3] {
    let t = now();
    let any_signed_out = pool.saved.accounts.iter().filter(|a| a.provider.is_served()).any(|a| a.signed_out.is_some());
    let any_provider_exhausted = crate::PROVIDERS.iter().any(|&prov| {
        let enabled: Vec<&Account> = pool.saved.accounts.iter().filter(|a| a.provider == prov && a.enabled && a.signed_out.is_none()).collect();
        !enabled.is_empty() && enabled.iter().all(|a| account_out_of_quota(a, t).is_some())
    });
    // (Accounts that can't be saved are the accounts' trouble, not the
    // listener's: `save_error`.)
    let accounts_light = if pool.error.is_some() || pool.save_error.is_some() || any_signed_out {
        Some(Light::Down)
    } else if any_provider_exhausted {
        Some(Light::Waiting)
    } else {
        None
    };

    let daemon_bad = running.and_then(|r| r.daemon.as_ref()).is_some_and(|d| {
        let codex_on = uses.is_some_and(|u| u[crate::client_index(Provider::Codex)]);
        d.stale || (codex_on && d.connections.direct > 0 && d.connections.pool == 0)
    });
    let service_light = if pool.error.is_some() || daemon_bad || service == Some(Light::Down) {
        Some(Light::Down)
    } else if off || service == Some(Light::Waiting) {
        Some(Light::Waiting)
    } else {
        None
    };

    [accounts_light, None, service_light]
}

/// "just now", "2 minutes ago", "3 hours ago", else the day and time.
pub fn ago(at: i64) -> String {
    match now() - at {
        s if s < 60 => olo_kit::words::tr("just now").to_string(),
        s if s < 120 => olo_kit::words::tr("a minute ago").to_string(),
        s if s < 3600 => olo_kit::tr!("{} minutes ago", s / 60).to_string(),
        s if s < 7200 => olo_kit::words::tr("an hour ago").to_string(),
        s if s < 86_400 => olo_kit::tr!("{} hours ago", s / 3600).to_string(),
        _ => crate::clock(at),
    }
}

/// Keeps provider sections in fixed canonical order (`Claude Code`, then `Codex`)
/// so fixing a broken account never swaps whole sections across the window;
/// problem accounts still float to the top *within* their own section (`sorted_accounts`).
pub fn sorted_providers(accounts: &[Account], _now_s: i64) -> Vec<Provider> {
    crate::PROVIDERS.into_iter().filter(|&p| accounts.iter().any(|a| a.provider == p)).collect()
}

/// "~/src/olo" for a folder under `$HOME`.
pub fn folder(p: &Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from).and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

/// Middle-truncates a path or string (`"/work…/olo"`) so directory tails stay visible.
pub fn middle_truncate(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars || max_chars < 5 {
        return s.to_owned();
    }
    let keep_tail = (max_chars / 2).max(4);
    let keep_head = max_chars.saturating_sub(keep_tail + 1);
    let head: String = chars[..keep_head].iter().collect();
    let tail: String = chars[chars.len() - keep_tail..].iter().collect();
    format!("{head}…{tail}")
}

/// Capitalizes the first character of `s`.
pub fn sentence(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Client colour for Activity graphs, live cells, swatches, and legends.
pub fn hue(client: &str) -> Hue {
    match client {
        "Claude Code" => Hue::Orange,
        "Codex" => Hue::Blue,
        "Antigravity" => Hue::Purple,
        _ => Hue::Gray,
    }
}

pub fn provider_hue(p: Provider) -> Hue {
    match p {
        Provider::Claude => Hue::Orange,
        Provider::Codex => Hue::Blue,
        Provider::Antigravity => Hue::Purple,
    }
}

// ---- Demo fixtures (`OLO_POOL_DEMO=1`) ----------

pub fn demo_enabled() -> bool {
    std::env::var_os("OLO_POOL_DEMO").is_some()
}

/// The demo shown as Olo Rex Client shows a host's pool
/// (`OLO_POOL_DEMO_HOST=build`: the host's name), for pictures of that
/// window: its words of the host, its Sync from Desktop….
pub fn demo_host() -> Option<String> {
    demo_enabled().then(|| std::env::var("OLO_POOL_DEMO_HOST").ok()).flatten().filter(|h| !h.is_empty())
}

/// The demo's pool turned off (`OLO_POOL_DEMO_OFF=1`), for pictures of it.
pub fn demo_off() -> bool {
    demo_enabled() && std::env::var("OLO_POOL_DEMO_OFF").as_deref() == Ok("1")
}

/// The demo's note in the footer (`OLO_POOL_DEMO_NOTE`; an error's, in
/// red, with `OLO_POOL_DEMO_NOTE_ERROR=1`), for pictures of one.
pub fn demo_note() -> Option<(String, bool)> {
    let note = demo_enabled().then(|| std::env::var("OLO_POOL_DEMO_NOTE").ok()).flatten().filter(|n| !n.is_empty())?;
    Some((note, std::env::var("OLO_POOL_DEMO_NOTE_ERROR").as_deref() == Ok("1")))
}

/// The demo's account just signed in separately (`OLO_POOL_DEMO_JOINED`,
/// its id; named `OLO_POOL_DEMO_JOINED_NAME` if that's given): shown,
/// with its note, for pictures of one.
pub fn demo_joined() -> Option<String> {
    demo_enabled().then(|| std::env::var("OLO_POOL_DEMO_JOINED").ok()).flatten().filter(|id| !id.is_empty())
}

/// The demo waiting for a separate sign-in (`OLO_POOL_DEMO_WAITING=1`),
/// for pictures of the wait.
pub fn demo_waiting() -> bool {
    demo_enabled() && std::env::var("OLO_POOL_DEMO_WAITING").as_deref() == Ok("1")
}

/// The demo with "Never use usage credits" on (`OLO_POOL_DEMO_NEVER_CREDITS=1`),
/// for pictures of it.
pub fn demo_never_credits() -> bool {
    demo_enabled() && std::env::var("OLO_POOL_DEMO_NEVER_CREDITS").as_deref() == Ok("1")
}

/// For pictures (`OLO_POOL_DEMO_SPENDING=1`): the demo's account its
/// provider answers from usage credits is answering now, on them.
pub fn demo_spending(id: &str) -> bool {
    demo_enabled() && std::env::var("OLO_POOL_DEMO_SPENDING").as_deref() == Ok("1") && demo_data().pool.account(id).is_some_and(|a| a.paid.is_some() || !a.model_paid.is_empty())
}

/// The demo reading this computer's Antigravity sign-in
/// (`OLO_POOL_DEMO_IMPORTING=1`), for pictures of it.
pub fn demo_importing() -> bool {
    demo_enabled() && std::env::var("OLO_POOL_DEMO_IMPORTING").as_deref() == Ok("1")
}

pub struct DemoData {
    pub pool: Pool,
    pub activity: Activity,
    pub running: Running,
    pub uses: [bool; 2],
}

pub fn demo_data() -> DemoData {
    let mode = std::env::var("OLO_POOL_DEMO").unwrap_or_default();
    if mode == "empty" {
        let mut pool = Pool::default();
        pool.loaded = true;
        return DemoData { pool, activity: Activity::default(), running: Running::default(), uses: [true, true] };
    }

    let t = now();
    let t_ms = crate::now_ms();
    let d_today = today();
    let min_now = t.div_euclid(60);

    let req = |ago_s: i64, model: &str, client: &str, outcome: Outcome, status: u16, ms: u64, inp: u64, out: u64| Request {
        at: t - ago_s,
        model: model.into(),
        client: client.into(),
        outcome,
        status,
        ms,
        usage: Usage { requests: 1, input_tokens: inp, output_tokens: out },
    };

    // Account 1: Claude Max, healthy, used a moment ago
    let mut claude_work = Account::new("acc-c1".into(), "Work Max".into(), Provider::Claude);
    claude_work.email = Some("alex@work.example".into());
    claude_work.plan = Some("max".into());
    claude_work.last_used = Some(t - 18);
    claude_work.synced = Some(t - 40);
    claude_work.today = (d_today.clone(), Usage { requests: 14, input_tokens: 184_000, output_tokens: 9_200 });
    claude_work.windows = vec![
        QuotaWindow { name: "five_hour".into(), label: "5-hour".into(), used: 42.0, resets_at: Some(t + 7_800), models: vec![] },
        QuotaWindow { name: "seven_day".into(), label: "Weekly".into(), used: 68.0, resets_at: Some(t + 262_800), models: vec![] },
    ];
    claude_work.credits = vec![ResetCredit { id: "rc-1".into(), expires_at: Some(t + 86_400 * 6), remaining: 1, usable: true, ..Default::default() }];
    claude_work.recent = VecDeque::from(vec![
        req(900, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 4_120, 42_000, 2_100),
        req(520, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 3_680, 61_500, 3_400),
        req(240, "claude-opus-5-5", "Claude Code", Outcome::RateLimited, 429, 320, 0, 0),
        req(65, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 5_100, 80_500, 3_700),
    ]);

    // Account 2: Claude Pro, near limit (86% -> warning amber!)
    let mut claude_personal = Account::new("acc-c2".into(), "Home Pro".into(), Provider::Claude);
    claude_personal.email = Some("alex@home.example".into());
    claude_personal.plan = Some("pro".into());
    claude_personal.last_used = Some(t - 420);
    claude_personal.synced = Some(t - 45);
    claude_personal.today = (d_today.clone(), Usage { requests: 7, input_tokens: 68_400, output_tokens: 3_150 });
    claude_personal.windows = vec![
        QuotaWindow { name: "five_hour".into(), label: "5-hour".into(), used: 86.0, resets_at: Some(t + 3_120), models: vec![] },
        QuotaWindow { name: "seven_day".into(), label: "Weekly".into(), used: 31.0, resets_at: Some(t + 410_000), models: vec![] },
    ];
    claude_personal.recent = VecDeque::from(vec![
        req(1_200, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 2_900, 24_000, 1_100),
        req(420, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 3_400, 44_400, 2_050),
    ]);
    // (`OLO_POOL_DEMO=credits`: its 5-hour allowance out, its provider
    // answering it from usage credits: the last the pool turns to.)
    if mode == "credits" {
        claude_personal.windows[0].used = 100.0;
        claude_personal.now_paid("", false, t + 3_120, "five_hour");
    }

    // Account 3: Codex Team (`OLO_POOL_DEMO=moved`: its sign-in synced to
    // the host `build`, whose pool keeps it now)
    let mut codex_team = Account::new("acc-x1".into(), "Team Plus".into(), Provider::Codex);
    codex_team.email = Some("dev@team.example".into());
    codex_team.plan = Some("team".into());
    if mode == "moved" {
        // (In a host's window, another host's: never the one shown.)
        codex_team.kept_on = Some(if demo_host().is_some() { "nas" } else { "build" }.into());
    }
    codex_team.last_used = Some(t - 95);
    codex_team.synced = Some(t - 30);
    codex_team.today = (d_today.clone(), Usage { requests: 11, input_tokens: 94_000, output_tokens: 5_400 });
    codex_team.windows = vec![
        QuotaWindow { name: "five_hour".into(), label: "5-hour".into(), used: 24.0, resets_at: Some(t + 12_600), models: vec![] },
        QuotaWindow { name: "seven_day".into(), label: "Weekly".into(), used: 52.0, resets_at: Some(t + 320_000), models: vec![] },
    ];
    codex_team.recent = VecDeque::from(vec![
        req(740, "gpt-5.4-codex", "Codex", Outcome::Completed, 200, 2_450, 32_000, 1_800),
        req(130, "gpt-5.4-codex", "Codex", Outcome::Failed, 502, 1_120, 0, 0),
        req(95, "gpt-5.4-codex", "Codex", Outcome::Completed, 200, 1_890, 62_000, 3_600),
    ]);

    // Account 4: Codex Sandbox, signed out (sorts to top of Codex + triggers alert badge!)
    let mut codex_old = Account::new("acc-x2".into(), "Sandbox".into(), Provider::Codex);
    codex_old.email = Some("sandbox@team.example".into());
    codex_old.plan = Some("plus".into());
    codex_old.signed_out = Some("Refresh token was revoked by the provider.".into());
    codex_old.today = (d_today.clone(), Usage::default());

    // Account 5: Antigravity Ultra, with banked quota resets (dormant: the
    // pool serves no Antigravity, and shows none of it)
    let mut agy_ultra = Account::new("acc-g1".into(), "Google One AI".into(), Provider::Antigravity);
    agy_ultra.email = Some("alex@gmail.example".into());
    agy_ultra.plan = Some("AI Ultra".into());
    agy_ultra.last_used = Some(t - 50);
    agy_ultra.synced = Some(t - 25);
    agy_ultra.today = (d_today.clone(), Usage { requests: 9, input_tokens: 112_000, output_tokens: 6_400 });
    agy_ultra.windows = vec![
        QuotaWindow { name: "bucket_5h".into(), label: "All models".into(), used: 54.0, resets_at: Some(t + 9_400), models: vec![] },
        QuotaWindow { name: "bucket_gemini_pro".into(), label: "Gemini Pro".into(), used: 84.0, resets_at: Some(t + 9_400), models: vec!["gemini-pro".into()] },
    ];
    agy_ultra.credits = vec![ResetCredit {
        id: "br-1".into(),
        expires_at: Some(t + 86_400 * 5),
        remaining: 2,
        usable: true,
        program: Some("banked_quota_reset".into()),
        label: Some("Banked Quota Reset".into()),
        kind: Some("banked_reset".into()),
        clears: vec!["bucket_5h".into(), "bucket_gemini_pro".into()],
        ..Default::default()
    }];
    agy_ultra.recent = VecDeque::from(vec![
        req(340, "gemini-4-neon-high", "Antigravity", Outcome::Completed, 200, 2_980, 48_000, 2_600),
        req(50, "gemini-4-neon-high", "Antigravity", Outcome::Completed, 200, 3_410, 64_000, 3_800),
    ]);

    // Account 6: Antigravity Pro, with a threshold-gated banked reset
    let mut agy_dev = Account::new("acc-g2".into(), "Workspace Dev".into(), Provider::Antigravity);
    agy_dev.email = Some("dev@work.example".into());
    agy_dev.plan = Some("Pro".into());
    agy_dev.last_used = Some(t - 610);
    agy_dev.synced = Some(t - 35);
    agy_dev.today = (d_today, Usage { requests: 6, input_tokens: 58_000, output_tokens: 3_100 });
    agy_dev.windows = vec![
        QuotaWindow { name: "bucket_5h".into(), label: "5-hour".into(), used: 19.0, resets_at: Some(t + 14_100), models: vec![] },
        QuotaWindow { name: "bucket_weekly".into(), label: "Weekly".into(), used: 37.0, resets_at: Some(t + 380_000), models: vec![] },
    ];
    agy_dev.credits = vec![ResetCredit {
        id: "br-2".into(),
        expires_at: Some(t + 86_400 * 10),
        remaining: 1,
        usable: false,
        needs_limit: true,
        unavailable_reason: Some("QUOTA_SUMMARY_BANKED_RESET_INELIGIBLE_REASON_USAGE_BELOW_THRESHOLD".into()),
        program: Some("banked_quota_reset".into()),
        label: Some("Banked Quota Reset".into()),
        kind: Some("banked_reset".into()),
        clears: vec!["bucket_5h".into()],
        ..Default::default()
    }];
    agy_dev.recent = VecDeque::from(vec![req(610, "gemini-3-flash", "Antigravity", Outcome::Completed, 200, 1_140, 28_000, 1_450)]);

    let mut pool = Pool::default();
    pool.loaded = true;
    pool.saved.accounts = vec![claude_work, claude_personal, codex_team, codex_old, agy_ultra, agy_dev];
    // (The account just signed in, under the name the pictures give it:
    // its row and its note say the same.)
    if let (Some(id), Ok(name)) = (demo_joined(), std::env::var("OLO_POOL_DEMO_JOINED_NAME"))
        && let Some(a) = pool.saved.accounts.iter_mut().find(|a| a.id == id)
    {
        a.name = name;
    }
    pool.in_flight.insert("acc-c2".into(), 1);
    pool.open = vec![Open {
        id: 101,
        account: "Home Pro".into(),
        account_id: "acc-c2".into(),
        provider: Provider::Claude,
        model: "claude-opus-5-5".into(),
        client: "Claude Code".into(),
        started: t_ms - 4_200,
        paid: false,
    }];
    pool.served = VecDeque::from(vec![
        Served {
            account: "Work Max".into(),
            account_id: "acc-c1".into(),
            provider: Provider::Claude,
            request: req(520, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 3_680, 61_500, 3_400),
        },
        Served {
            account: "Home Pro".into(),
            account_id: "acc-c2".into(),
            provider: Provider::Claude,
            request: req(420, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 3_400, 44_400, 2_050),
        },
        Served { account: "Team Plus".into(), account_id: "acc-x1".into(), provider: Provider::Codex, request: req(130, "gpt-5.4-codex", "Codex", Outcome::Failed, 502, 1_120, 0, 0) },
        Served { account: "Team Plus".into(), account_id: "acc-x1".into(), provider: Provider::Codex, request: req(95, "gpt-5.4-codex", "Codex", Outcome::Completed, 200, 1_890, 62_000, 3_600) },
        Served {
            account: "Work Max".into(),
            account_id: "acc-c1".into(),
            provider: Provider::Claude,
            request: req(65, "claude-opus-5-5", "Claude Code", Outcome::Completed, 200, 5_100, 80_500, 3_700),
        },
    ]);

    // Organic non-periodic 60 minutes of traffic (a quiet morning stretch,
    // one sharp burst, a long lull, trailing edits, the burst going on now)
    // whose last-hour totals stay within Today's and whose single failure is
    // Codex's 502.
    let local_c: [u32; 61] =
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 2, 1, 1];
    let local_x: [u32; 61] =
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0];
    let mut activity = Activity::default();
    for (idx, offset) in (0..=60).rev().enumerate() {
        let m = min_now - offset;
        let c_reqs = local_c[idx];
        activity.minutes.push_back(Minute { minute: m, client: "Claude Code".into(), requests: c_reqs, failed: 0, input_tokens: c_reqs as u64 * 11_000, output_tokens: c_reqs as u64 * 540 });
        let x_reqs = local_x[idx];
        activity.minutes.push_back(Minute {
            minute: m,
            client: "Codex".into(),
            requests: x_reqs,
            failed: u32::from(offset == 2),
            input_tokens: x_reqs as u64 * 9_500,
            output_tokens: x_reqs as u64 * 520,
        });
    }

    if mode == "direct" || mode == "1" {
        activity.direct = vec![
            DirectUse { at: t - 340, provider: Provider::Codex, reason: Direct::Elsewhere, keepers: vec!["build".into()] },
            DirectUse { at: t - 146, provider: Provider::Claude, reason: Direct::Empty, keepers: vec![] },
            DirectUse { at: t - 45, provider: Provider::Claude, reason: Direct::Paused, keepers: vec![] },
            DirectUse { at: t - 12, provider: Provider::Codex, reason: Direct::Off, keepers: vec![] },
        ];
    }

    // One Claude Code session running, as Activity's one request under way.
    let mut running = Running {
        claude: vec![Process { pid: 41208, started: t - 5_400, cwd: Some(PathBuf::from("/workspace/olo")), connections: Connections { pool: 2, direct: 0 } }],
        codex: vec![],
        daemon: Some(Daemon { pid: 38910, started: t - 14_200, version: Some("0.168.0".into()), stale: false, connections: Connections { pool: 0, direct: 0 }, threads: Ok(vec![]) }),
    };

    if mode == "stopped" {
        pool.error = Some("Could not bind 127.0.0.1:17892 (address already in use).".into());
        pool.open.clear();
        running.daemon = None;
    }

    DemoData { pool, activity, running, uses: [true, true] }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the window shows of the demo's pool agrees with itself: the
    /// rows in the order problems come first, the requests newest first
    /// and the pool's own (no dormant Antigravity account's), the hour's
    /// totals within the day's, and the tabs' lights where something wants
    /// seeing to.
    #[test]
    fn the_demo_pool_adds_up() {
        let d = demo_data();
        let c1 = d.pool.account("acc-c1").unwrap();
        let roll = account_rollup(c1);
        assert_eq!((roll.total_today.requests, roll.recent.len()), (14, 4));
        assert!(roll.recent.windows(2).all(|w| w[0].request.at >= w[1].request.at));

        assert_eq!(live_requests(&d.pool).len(), 1);
        let recent = recent_requests(&d.pool, i64::MIN, 50);
        assert_eq!(recent.len(), 5);
        assert!(recent.iter().all(|r| r.provider.is_served()), "{recent:?}");
        assert!(recent.windows(2).all(|w| w[0].request.at >= w[1].request.at));
        assert_eq!(recent_requests(&d.pool, now() - 100, 50).len(), 2, "one older than the span chosen listed in it");

        // The signed-out Codex account first in its section; the sections
        // in their own order.
        let codex = sorted_accounts(&d.pool.saved.accounts, Provider::Codex, now());
        assert_eq!(codex[0].name, "Sandbox");
        assert_eq!(sorted_providers(&d.pool.saved.accounts, now()), vec![Provider::Claude, Provider::Codex]);
        let act = merged_activity(&d.activity);
        let (c, x) = (act.totals("Claude Code", now() - 3600), act.totals("Codex", now() - 3600));
        assert_eq!((c.failed, x.failed), (0, 1));
        assert!(c.requests <= 21 && x.requests <= 11, "the hour's requests past the day's: {} and {}", c.requests, x.requests);
        // Activity has no light of its own; Accounts has the signed-out
        // account's; Service none while it runs, and one when it's off or
        // its host's isn't running.
        assert_eq!(tab_lights(&d.pool, Some(&d.running), Some(d.uses), None, false), [Some(Light::Down), None, None]);
        assert_eq!(tab_lights(&d.pool, Some(&d.running), Some(d.uses), None, true)[2], Some(Light::Waiting));
        assert_eq!(tab_lights(&d.pool, None, None, Some(Light::Down), false)[2], Some(Light::Down));
    }

    /// An account a pool from before kept on a host by its id is said to be
    /// on that host by its name; one synced since, by the name it was
    /// synced under.
    #[test]
    fn a_keeper_is_named_as_the_person_knows_it() {
        set_keepers(HashMap::from([("01hx".to_owned(), "build".to_owned())]));
        assert_eq!(keeper_name("01hx"), "build");
        assert_eq!(keeper_name("nas"), "nas");
        assert_eq!(middle_truncate("/workspace/very-long-directory/olo", 20), "/workspac…ectory/olo");
    }
}
