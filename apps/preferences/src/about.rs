//! About Olo: the BeOS "About This System" window — version, machine,
//! processor, memory, kernel and uptime. Facts are read from /proc and
//! /sys on a thread; uptime then ticks on locally. And Software Update:
//! the release installed, a newer local build (when running beside a
//! build tree), whether a newer one is out (Check Now asks the session
//! to ask GitHub at once, Upgrade & Reload to install it, with its 1-3
//! sentence release summary), Olo's other releases, an older one to go
//! back to among them (Ben, 2026-11-24: "add something in about olo
//! desktop like a button to check for new releases and also the ability
//! to install an older release too when available"), and an option to
//! follow a GitHub fork instead of the official repository (Ben,
//! 2026-12-10). The session does the asking and the installing
//! (crates/session's upgrade.rs, told by a choice and a signal); this
//! pane follows its two files, by inotify.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use olo_kit::{
    Bounds, Child, Cx, IntoElement as _, ParentElement as _, Styled as _, brand, canvas, div, icons, metrics as m, point, px, size, style, theme,
    widgets::{BBox, Button, CheckBox, MenuField, StatusBar, StringView, TextControl, TextField, TextFieldEvent, heading, inline_error, separator},
};
use olo_protocol::updates::{OFFICIAL_REPO, UpdateSettings, is_official_repo, parse_repo};
use olo_sync::Mutex;

use crate::{Msg, PanelView, form::Ui, panel};

#[derive(Default, Clone)]
struct Facts {
    machine: String,
    processor: String,
    memory: String,
    kernel: String,
    /// Uptime when read, and when that was.
    uptime: Option<(Duration, Instant)>,
}

/// Test data: a machine as long-winded as they come.
fn test_facts() -> Facts {
    Facts {
        machine: "Lenovo ThinkPad P1 Gen 9 (21KV-CTO1WW) Mobile Workstation".into(),
        processor: "Intel Core Ultra 7 356H (16 cores: 4 performance, 8 efficient, 4 low-power), 5.1 GHz".into(),
        memory: "64 GB LPDDR5X-8533".into(),
        kernel: "Linux 7.3.0-2.fc44.aurora.aarch64 (Fedora Linux 44, Workstation Edition)".into(),
        uptime: Some((Duration::from_secs(3 * 86_400 + 7 * 3600 + 42 * 60), Instant::now())),
    }
}

/// Software Update, as the session and GitHub say it.
#[derive(Default, Clone)]
struct Update {
    /// What is installed under `prefix` (version, committed/published times, repo).
    installed: olo_release::Installed,
    /// Whether the session asks GitHub for releases (`olo_protocol::updates::sources`,
    /// the session's own rule). A session installed from a build tree asks too.
    takes_releases: bool,
    /// What the session last heard from GitHub (`upgrade-releases-DISPLAY.json`).
    heard: serde_json::Value,
    /// What it offers and is doing (`upgrade-DISPLAY.json`: Deskbar's).
    available: serde_json::Value,
    /// Olo's releases from the active repository, the newest first, once asked for (or why not).
    releases: Option<Result<Vec<olo_release::Listed>, String>>,
    /// Non-Olo apps that would close if a local build restarts app_server.
    closing: Vec<String>,
    /// Active persisted update settings (official vs fork).
    settings: UpdateSettings,
    /// Monotonic counter so stale fork-probe / release-list results are dropped.
    probe_gen: u64,
    /// Fork repository currently being probed before switching to it.
    fork_checking: Option<String>,
    /// Inline error for the fork repository field (syntax or probe failure).
    fork_error: Option<String>,
    /// Turning the fork off failed to save: put the check box back on.
    fork_restore_checked: bool,
}

pub struct State {
    facts: Arc<Mutex<Option<Facts>>>,
    update: Arc<Mutex<Update>>,
    /// The release chosen in Release chooser (its tag).
    chosen: Option<String>,
    /// Whether "Get releases from a fork" is checked in the UI.
    fork_checked: bool,
    /// Repository text field (`owner/name` or `github.com/owner/name`).
    fork_field: Child<TextField>,
    /// Demo / lint state: controls stay enabled without a running olo-session.
    demo: bool,
    /// The session's two files followed (kept alive with the pane).
    _watch: Option<olo_kit::watch::Watch>,
    /// When Reload Olo was last clicked, or why it failed.
    restarted: Option<Instant>,
    error: Option<String>,
    /// A frame is due at the next second (uptime counts them).
    ticking: bool,
}

impl State {
    pub fn new(cx: &mut Cx<PanelView>) -> State {
        let facts = Arc::new(Mutex::new(None));
        let update = Arc::new(Mutex::new(Update::default()));
        let fork_field = olo_kit::widgets::text_field(cx, |f| f.hint("owner/name").name("Repository").may_shorten());
        cx.subscribe(&fork_field, |v: &mut PanelView, e: &TextFieldEvent, cx| {
            let Some(st) = state_of(v) else { return };
            match e {
                TextFieldEvent::Changed => {
                    st.update.lock().unwrap().fork_error = None;
                    cx.notify();
                }
                TextFieldEvent::Entered => {
                    apply_fork(st, cx);
                }
                _ => {}
            }
        });

        // (Tests, the layout lint: a machine described at length, not
        // this one.)
        if cfg!(test) {
            *facts.lock().unwrap() = Some(test_facts());
            let (u, checked, text) = demo_update("newer");
            *update.lock().unwrap() = u;
            fork_field.update(cx, |f, cx| {
                f.set_text(text, cx);
                f.set_enabled(checked, cx);
            });
            return State { facts, update, chosen: None, fork_checked: checked, fork_field, demo: true, _watch: None, restarted: None, error: None, ticking: false };
        }
        // (Pictures of the update's states: `OLO_PREFS_DEMO_UPDATE=newer`,
        // `current`, `newer-no-summary`, `installing`, `build`, `both`,
        // `fork`, `fork-bad`, `fork-empty`, `fork-long`, `first`, `source`,
        // `source-only`; the test machine's facts, never the host's own.)
        if let Ok(demo) = std::env::var("OLO_PREFS_DEMO_UPDATE") {
            let (u, checked, text) = demo_update(&demo);
            *facts.lock().unwrap() = Some(test_facts());
            *update.lock().unwrap() = u;
            fork_field.update(cx, |f, cx| {
                f.set_text(text, cx);
                f.set_enabled(checked, cx);
            });
            return State { facts, update, chosen: None, fork_checked: checked, fork_field, demo: true, _watch: None, restarted: None, error: None, ticking: false };
        }

        let settings = UpdateSettings::load();
        let fork_checked = settings.active_fork().is_some();
        let initial_fork = settings.fork.clone();
        fork_field.update(cx, |f, cx| {
            if !initial_fork.is_empty() {
                f.set_text(initial_fork, cx);
            }
            f.set_enabled(fork_checked, cx);
        });
        update.lock().unwrap().settings = settings.clone();

        if std::env::var("OLO_PREFS_DEMO_FACTS").ok().is_some_and(|v| !v.is_empty()) {
            *facts.lock().unwrap() = Some(test_facts());
        } else {
            let (out, proxy) = (facts.clone(), olo_kit::proxy());
            std::thread::spawn(move || {
                *out.lock().unwrap() = Some(gather());
                proxy.send(Msg::Redraw);
            });
        }

        // What's installed and what the session says, now and as it
        // changes; and the active repository's releases, asked for once on a thread.
        let (out, proxy) = (update.clone(), olo_kit::proxy());
        let active_fork = settings.active_fork();
        std::thread::spawn(move || {
            let seq;
            let reloads;
            {
                let mut u = out.lock().unwrap();
                u.installed = prefix().map(|p| olo_release::installed_in(&p)).unwrap_or_default();
                let real = std::env::var_os("OLO_REAL_SESSION").is_some();
                u.takes_releases = std::env::current_exe().ok().and_then(|exe| Some(olo_protocol::updates::sources(exe.parent()?, real).releases)).unwrap_or(false);
                reread(&mut u);
                reloads = available_build_reloads(&u.available);
                seq = u.probe_gen;
            }
            proxy.send(Msg::Redraw);
            if reloads {
                let closing = query_closing_on_reload();
                out.lock().unwrap().closing = closing;
                proxy.send(Msg::Redraw);
            }
            let releases = olo_release::list_repo(active_fork.as_deref());
            {
                let mut u = out.lock().unwrap();
                if u.probe_gen == seq {
                    u.releases = Some(releases);
                }
            }
            proxy.send(Msg::Redraw);
        });

        let (out, proxy) = (update.clone(), olo_kit::proxy());
        let names = [heard_path(), available_path()].map(|p| p.file_name().map(|n| n.to_owned()));
        let watch = olo_kit::watch::watch([olo_xdg::state_runtime_dir()], move |changed| {
            if changed.iter().any(|c| names.iter().flatten().any(|n| c.file_name() == Some(n.as_os_str()))) {
                let reloads = {
                    let mut u = out.lock().unwrap();
                    reread(&mut u);
                    let reloads = available_build_reloads(&u.available);
                    if !reloads {
                        u.closing.clear();
                    }
                    reloads
                };
                proxy.send(Msg::Redraw);
                if reloads {
                    let (out2, proxy2) = (out.clone(), proxy.clone());
                    std::thread::spawn(move || {
                        let closing = query_closing_on_reload();
                        out2.lock().unwrap().closing = closing;
                        proxy2.send(Msg::Redraw);
                    });
                }
            }
        });
        State { facts, update, chosen: None, fork_checked, fork_field, demo: false, _watch: watch, restarted: None, error: None, ticking: false }
    }

    /// Re-read the session's state and refresh closing-on-reload apps when
    /// Deskbar re-raises an already-open About Olo window.
    pub fn refresh(&mut self) {
        if self.demo {
            return;
        }
        let (out, proxy) = (self.update.clone(), olo_kit::proxy());
        std::thread::spawn(move || {
            let reloads = {
                let mut u = out.lock().unwrap();
                reread(&mut u);
                let reloads = available_build_reloads(&u.available);
                if !reloads {
                    u.closing.clear();
                }
                reloads
            };
            if reloads {
                let closing = query_closing_on_reload();
                out.lock().unwrap().closing = closing;
            }
            proxy.send(Msg::Redraw);
        });
    }
}

/// Set a specific Software Update state for the headless layout lint.
#[cfg(test)]
pub fn for_lint(st: &mut State, cx: &mut Cx<PanelView>, kind: &str) {
    let (u, checked, text) = demo_update(kind);
    *st.update.lock().unwrap() = u;
    st.fork_checked = checked;
    st.chosen = None;
    st.demo = true;
    st.fork_field.update(cx, |f, cx| {
        f.set_text(text, cx);
        f.set_enabled(checked, cx);
    });
}

#[cfg(test)]
pub fn lint_states() -> &'static [&'static str] {
    &["current", "newer", "newer-no-summary", "installing", "build", "both", "fork", "fork-bad", "fork-empty", "fork-long", "source", "source-only"]
}

/// Where Olo is installed (its programs' folder's parent: `~/.local`).
fn prefix() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent()?.parent().map(PathBuf::from)
}

/// The session's files (`crates/session`'s `heard_path` and `state_path`).
fn heard_path() -> PathBuf {
    olo_xdg::state_runtime_dir().join(format!("upgrade-releases-{}.json", olo_xdg::display_name()))
}

fn available_path() -> PathBuf {
    olo_xdg::state_runtime_dir().join(format!("upgrade-{}.json", olo_xdg::display_name()))
}

fn reread(u: &mut Update) {
    let read = |p: PathBuf| std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(serde_json::Value::Null);
    u.heard = read(heard_path());
    u.available = read(available_path());
}

fn available_programs(available: &serde_json::Value) -> Vec<String> {
    available["programs"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn available_build_reloads(available: &serde_json::Value) -> bool {
    available_programs(available).iter().any(|p| p == "olo-app-server")
}

/// Non-Olo apps that would close if `app_server` reloads (queried off the UI thread).
fn query_closing_on_reload() -> Vec<String> {
    let Ok(mut client) = olo_protocol::Client::connect() else { return Vec::new() };
    let Ok(olo_protocol::Reply::Windows { windows }) = client.request(&olo_protocol::Request::ListWindows) else { return Vec::new() };
    let entries = olo_xdg::desktop_entry::all_cached();
    let mut names = Vec::new();
    for w in windows {
        if w.kept || olo_xdg::apps::our_app(&w.app_id).is_some() {
            continue;
        }
        let name = olo_xdg::desktop_entry::find_among(&entries, &w.app_id)
            .map(|e| e.name.clone())
            .or_else(|| (!w.app_id.is_empty()).then(|| w.app_id.clone()))
            .unwrap_or_else(|| w.title.clone());
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Tell the session (`olo-session upgrade CHOICE`): a choice written where
/// it reads it, then SIGUSR2. "build", "check", "release", "release:TAG".
fn tell_session(pid: i32, choice: &str) -> Result<(), String> {
    let path = olo_xdg::state_runtime_dir().join(format!("upgrade-choice-{}", olo_xdg::display_name()));
    std::fs::write(&path, choice).map_err(|e| e.to_string())?;
    // SAFETY: sending a signal.
    if unsafe { libc::kill(pid, libc::SIGUSR2) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) }
}

/// The programs' names as the person knows them ("Terminal", "the window server").
fn upgrade_names(programs: &[String]) -> Vec<String> {
    programs
        .iter()
        .map(|bin| match olo_xdg::apps::OUR_APPS.iter().find(|(b, _, _)| b == bin) {
            Some((_, name, _)) => (*name).to_string(),
            None => match bin.as_str() {
                "olo-deskbar" => "Deskbar".into(),
                "olo-app-server" => olo_kit::words::tr("the window server").into(),
                "olo-session" => olo_kit::words::tr("the session").into(),
                "olo-preferences" => "Preferences".into(),
                other => other.to_string(),
            },
        })
        .collect()
}

/// "A", "A and B", "A, B and C", "A, B, C and 2 others".
fn listing(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        2..=4 => olo_kit::tr!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1]),
        n => olo_kit::tr!("{} and {} others", names[..3].join(", "), n - 3),
    }
}

fn repo_error_text(err: olo_protocol::updates::RepoError) -> &'static str {
    match err {
        olo_protocol::updates::RepoError::Empty | olo_protocol::updates::RepoError::Invalid => {
            olo_kit::words::tr("Enter owner/name or a github.com/owner/name address.")
        }
        olo_protocol::updates::RepoError::NotGitHub => olo_kit::words::tr("Only github.com repositories are supported."),
    }
}

/// Validate the fork text field and probe the repository on a worker thread.
/// Keeps the official (or currently active) repository if invalid, unreachable,
/// empty, or missing a release for this architecture.
fn apply_fork(st: &mut State, cx: &mut Cx<PanelView>) {
    if !st.fork_checked {
        return;
    }
    let raw = st.fork_field.read(cx).text().to_owned();
    let canonical = match parse_repo(&raw) {
        Ok(r) => r,
        Err(e) => {
            st.update.lock().unwrap().fork_error = Some(repo_error_text(e).to_owned());
            cx.notify();
            return;
        }
    };
    if is_official_repo(&canonical) {
        st.update.lock().unwrap().fork_error = Some(olo_kit::words::tr("That is the official Olo repository.").to_owned());
        cx.notify();
        return;
    }
    if st.fork_field.read(cx).text() != canonical {
        st.fork_field.update(cx, |f, cx| f.set_text(canonical.clone(), cx));
    }
    if st.demo {
        cx.notify();
        return;
    }
    let (seq, had_fork) = {
        let mut u = st.update.lock().unwrap();
        u.probe_gen += 1;
        u.fork_checking = Some(canonical.clone());
        u.fork_error = None;
        (u.probe_gen, u.settings.active_fork())
    };
    cx.notify();

    let (out, proxy) = (st.update.clone(), olo_kit::proxy());
    std::thread::spawn(move || {
        match olo_release::probe_repo(&canonical) {
            Ok((repo, releases)) => {
                let still_current = out.lock().unwrap().probe_gen == seq;
                if !still_current {
                    return;
                }
                let next_settings = UpdateSettings { use_fork: true, fork: repo.clone() };
                if let Err(e) = next_settings.save() {
                    let mut u = out.lock().unwrap();
                    if u.probe_gen == seq {
                        u.fork_checking = None;
                        u.fork_error = Some(olo_kit::tr!("Couldn't save update settings: {}", e));
                    }
                    proxy.send(Msg::Redraw);
                    return;
                }
                if let Some(pid) = session_pid() {
                    let _ = tell_session(pid, "check");
                }
                let mut u = out.lock().unwrap();
                if u.probe_gen == seq {
                    u.settings = next_settings;
                    u.releases = Some(Ok(releases));
                    u.fork_checking = None;
                    u.fork_error = None;
                }
            }
            Err(err) => {
                let kept = match &had_fork {
                    Some(prev) => olo_kit::tr!("Keeping releases from {}.", prev),
                    None => olo_kit::words::tr("Keeping official releases.").to_owned(),
                };
                let why = match err {
                    olo_release::ProbeError::InvalidRepo(e) => e,
                    olo_release::ProbeError::Unreachable(_) => format!("{} {}", olo_kit::tr!("Couldn't reach {} on GitHub.", canonical), kept),
                    olo_release::ProbeError::NoReleases => format!("{} {}", olo_kit::tr!("{} has no releases.", canonical), kept),
                    olo_release::ProbeError::NoneForArch(arch) => format!("{} {}", olo_kit::tr!("{} has no releases for {}.", canonical, arch), kept),
                };
                let mut u = out.lock().unwrap();
                if u.probe_gen == seq {
                    u.fork_checking = None;
                    u.fork_error = Some(why);
                }
            }
        }
        proxy.send(Msg::Redraw);
    });
}

/// Apply the result of saving `use_fork = false` in `disable_fork`.
/// Returns true when the save succeeded and the caller should tell the
/// session to re-check and fetch official releases; on failure, leaves
/// settings and releases on the fork, records the error, and flags the
/// check box to be put back on.
fn finish_disable_fork(u: &mut Update, seq: u64, next_settings: UpdateSettings, save: Result<(), String>) -> bool {
    if u.probe_gen != seq {
        return false;
    }
    match save {
        Ok(()) => {
            u.settings = next_settings;
            u.releases = None;
            u.fork_error = None;
            u.fork_restore_checked = false;
            true
        }
        Err(e) => {
            u.fork_error = Some(olo_kit::tr!("Couldn't save update settings: {}", e));
            u.fork_restore_checked = true;
            false
        }
    }
}

/// Turn fork monitoring off, save the change before switching state so the
/// panel never disagrees with the session on a failed save, and ask the
/// session to check official releases again.
fn disable_fork(st: &mut State, cx: &mut Cx<PanelView>) {
    st.fork_checked = false;
    st.fork_field.update(cx, |f, cx| f.set_enabled(false, cx));
    st.chosen = None;
    let (seq, was_active, next_settings) = {
        let mut u = st.update.lock().unwrap();
        u.probe_gen += 1;
        u.fork_checking = None;
        u.fork_error = None;
        u.fork_restore_checked = false;
        let was_active = u.settings.active_fork().is_some();
        let next = UpdateSettings { use_fork: false, fork: u.settings.fork.clone() };
        if was_active && st.demo {
            u.settings = next.clone();
        }
        (u.probe_gen, was_active, next)
    };
    cx.notify();
    if !was_active || st.demo {
        return;
    }
    let (out, proxy) = (st.update.clone(), olo_kit::proxy());
    std::thread::spawn(move || {
        let saved = next_settings.save().map_err(|e| e.to_string());
        let ok = {
            let mut u = out.lock().unwrap();
            finish_disable_fork(&mut u, seq, next_settings, saved)
        };
        if !ok {
            proxy.send(Msg::Redraw);
            return;
        }
        if let Some(pid) = session_pid() {
            let _ = tell_session(pid, "check");
        }
        proxy.send(Msg::Redraw);
        let releases = olo_release::list_repo(None);
        let mut u = out.lock().unwrap();
        if u.probe_gen == seq {
            u.releases = Some(releases);
        }
        proxy.send(Msg::Redraw);
    });
}

/// Demo / lint data for every Software Update state.
fn demo_update(kind: &str) -> (Update, bool, String) {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1_796_900_000, |d| d.as_secs());
    let listed = |tag: &str, title: &str, version: &str, published: u64, summary: Option<&str>| olo_release::Listed {
        tag: tag.into(),
        title: title.into(),
        version: version.into(),
        published,
        size: 589_872_238,
        summary: summary.map(str::to_owned),
    };
    let three_long = "Software Update now shows concise release notes before you install and lets you monitor a GitHub fork for custom builds. \
        Clicking Deskbar's upgrade icon opens About Olo directly so you can review what changed before installing anything. \
        Older releases published before release notes appear cleanly without placeholder text.";
    let installed = olo_release::Installed {
        version: Some("2026.11.24-9f9208b6".into()),
        committed: Some(1_795_507_540),
        published: Some(1_795_507_540),
        repo: Some(OFFICIAL_REPO.into()),
        at: Some(1_795_507_540),
        sums: Vec::new(),
    };
    let base_releases = vec![
        listed("v2026.12.10", "Olo 2026.12.10", "2026.12.10-1e237b51", 1_796_900_000, Some(three_long)),
        listed("v2026.11.24", "Olo 2026.11.24", "2026.11.24-9f9208b6", 1_795_507_540, Some("Fixes fractional display scaling at 1.5× and improves Deskbar startup.")),
        listed("v2026.11.17", "Olo 2026.11.17", "2026.11.17-4e8d72a5", 1_794_946_419, None),
    ];
    let mut u = Update {
        installed,
        takes_releases: true,
        heard: serde_json::json!({
            "at": now.saturating_sub(120),
            "title": "Olo 2026.12.10",
            "tag": "v2026.12.10",
            "version": "2026.12.10-1e237b51",
            "newer": true,
            "summary": three_long,
            "download_bytes": 589_872_238u64,
        }),
        available: serde_json::Value::Null,
        releases: Some(Ok(base_releases)),
        closing: Vec::new(),
        settings: UpdateSettings::default(),
        probe_gen: 0,
        fork_checking: None,
        fork_error: None,
        fork_restore_checked: false,
    };
    let (mut checked, mut text) = (false, String::new());
    match kind {
        "current" => {
            u.installed.version = Some("2026.12.10-1e237b51".into());
            u.installed.committed = Some(1_796_900_000);
            u.heard = serde_json::json!({ "at": now.saturating_sub(300), "newer": false });
        }
        "newer-no-summary" => {
            u.heard = serde_json::json!({
                "at": now.saturating_sub(180),
                "title": "Olo 2026.11.24 (update 2)",
                "tag": "v2026.11.24.2",
                "version": "2026.11.24-1e237b51",
                "newer": true,
                "download_bytes": 589_872_238u64,
            });
            u.releases = Some(Ok(vec![
                listed("v2026.11.24.2", "Olo 2026.11.24 (update 2)", "2026.11.24-1e237b51", 1_795_512_965, None),
                listed("v2026.11.24", "Olo 2026.11.24", "2026.11.24-9f9208b6", 1_795_507_540, None),
                listed("v2026.11.17", "Olo 2026.11.17", "2026.11.17-4e8d72a5", 1_794_946_419, None),
            ]));
        }
        "installing" => {
            u.available = serde_json::json!({ "installing": { "version": "v2026.12.10", "doing": "downloading", "fraction": 0.42 } });
        }
        "build" => {
            u.installed.version = Some("2026.12.10-1e237b51".into());
            u.heard = serde_json::json!({ "at": now.saturating_sub(300), "newer": false });
            u.available = serde_json::json!({
                "programs": ["olo-app-server", "olo-deskbar", "olo-preferences", "olo-terminal", "olo-tracker"],
                "build_made": now.saturating_sub(180),
            });
            u.closing = vec!["Firefox".into()];
        }
        "both" => {
            u.available = serde_json::json!({
                "programs": ["olo-deskbar", "olo-terminal"],
                "build_made": now.saturating_sub(120),
                "release": {
                    "version": "2026.12.10-1e237b51",
                    "title": "Olo 2026.12.10",
                    "made": now.saturating_sub(600),
                    "download_bytes": 589_872_238u64,
                    "summary": three_long,
                }
            });
        }
        "fork" => {
            checked = true;
            text = "dana/olo".into();
            u.settings = UpdateSettings { use_fork: true, fork: "dana/olo".into() };
            let fork_summary = "Adds Dana's custom tiling presets and fixes trackpad scrolling at 1.5× scale.";
            u.heard = serde_json::json!({
                "at": now.saturating_sub(60),
                "title": "Olo 2026.12.10 (dana)",
                "tag": "v2026.12.10-dana",
                "version": "2026.12.10-deadbeef",
                "newer": true,
                "summary": fork_summary,
                "repo": "dana/olo",
                "download_bytes": 592_000_000u64,
            });
            u.releases = Some(Ok(vec![
                listed("v2026.12.10-dana", "Olo 2026.12.10 (dana)", "2026.12.10-deadbeef", 1_796_900_000, Some(fork_summary)),
                listed("v2026.12.02-dana", "Olo 2026.12.02 (dana)", "2026.12.02-cafe0001", 1_796_200_000, Some("Initial fork release based on Olo 2026.12.01.")),
            ]));
        }
        "fork-bad" => {
            checked = true;
            text = "https://gitlab.com/dana/olo".into();
            u.heard = serde_json::json!({ "at": now.saturating_sub(300), "newer": false });
            u.installed.version = Some("2026.12.10-1e237b51".into());
            u.fork_error = Some(olo_kit::words::tr("Only github.com repositories are supported.").to_owned());
        }
        "fork-empty" => {
            checked = true;
            text = "dana/olo".into();
            u.heard = serde_json::json!({ "at": now.saturating_sub(300), "newer": false });
            u.installed.version = Some("2026.12.10-1e237b51".into());
            u.fork_error = Some(format!("{} {}", olo_kit::tr!("{} has no releases.", "dana/olo"), olo_kit::words::tr("Keeping official releases.")));
        }
        "fork-long" => {
            let long_repo = "northwind-custom-desktop-builds/olo-desktop-experimental-fork";
            checked = true;
            text = long_repo.into();
            u.settings = UpdateSettings { use_fork: true, fork: long_repo.into() };
            let fork_summary = "Experimental multi-monitor frame pacing and keyboard layout improvements for high-refresh panels.";
            u.heard = serde_json::json!({
                "at": now.saturating_sub(120),
                "title": "Olo 2026.12.10 (experimental)",
                "tag": "v2026.12.10-exp",
                "version": "2026.12.10-feedface",
                "newer": true,
                "summary": fork_summary,
                "repo": long_repo,
                "download_bytes": 595_000_000u64,
            });
            u.releases = Some(Ok(vec![listed("v2026.12.10-exp", "Olo 2026.12.10 (experimental)", "2026.12.10-feedface", 1_796_900_000, Some(fork_summary))]));
        }
        "first" => {
            u.heard = serde_json::json!({});
        }
        // Installed from a build tree (no version file), a release on offer.
        "source" => {
            u.installed = olo_release::Installed { at: Some(now.saturating_sub(86_400)), ..Default::default() };
        }
        // A session that doesn't ask GitHub, with a build ready.
        "source-only" => {
            u.installed = olo_release::Installed { at: Some(now.saturating_sub(86_400)), ..Default::default() };
            u.takes_releases = false;
            u.available = serde_json::json!({ "programs": ["olo-deskbar", "olo-terminal"], "build_made": now.saturating_sub(180) });
        }
        _ => {}
    }
    (u, checked, text)
}

/// A release as the pane names it: its title where the list has it, else
/// "Olo" and its version's date.
fn release_name(version: &str, releases: Option<&Vec<olo_release::Listed>>) -> String {
    releases.and_then(|rs| rs.iter().find(|r| r.version == version)).map(|r| r.title.clone()).unwrap_or_else(|| format!("Olo {}", version.split('-').next().unwrap_or(version)))
}

/// What the header says Olo is: the release installed, by its title
/// ("Olo 2026.11.24 (update 2)"), or that it was built from source.
fn version_line(u: &Update) -> String {
    match &u.installed.version {
        // (Under the wordmark: its date and update, not "Olo" again.)
        Some(v) => {
            let name = release_name(v, u.releases.as_ref().and_then(|r| r.as_ref().ok()));
            name.strip_prefix("Olo ").map(str::to_owned).unwrap_or(name)
        }
        None => olo_kit::words::tr("Built from source").to_string(),
    }
}

/// Whether `release` is the currently installed release (matching both version
/// and repository).
fn is_installed_release(release: &olo_release::Listed, installed: &olo_release::Installed, active_repo: &str) -> bool {
    let same_repo = installed.repo.as_deref().unwrap_or(OFFICIAL_REPO).eq_ignore_ascii_case(active_repo);
    same_repo && installed.version.as_deref() == Some(release.version.as_str())
}

/// Whether choosing `release` goes back to an older release than what is
/// installed, including after switching between the official repository and a
/// fork (where the installed version is absent from the new repository's list).
fn is_older_than_installed(release: &olo_release::Listed, installed: &olo_release::Installed, list: &[olo_release::Listed], active_repo: &str) -> bool {
    let same_repo = installed.repo.as_deref().unwrap_or(OFFICIAL_REPO).eq_ignore_ascii_case(active_repo);
    if same_repo
        && let Some(cur) = installed.version.as_ref().and_then(|v| list.iter().find(|r| &r.version == v))
    {
        return release.published < cur.published;
    }
    installed.committed.or(installed.published).or(installed.at).is_some_and(|t| release.published < t)
}

/// How long ago `at` (seconds since the epoch) was, in words.
fn ago(at: u64) -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(at, |d| d.as_secs());
    let mins = now.saturating_sub(at) / 60;
    match mins {
        0 => olo_kit::words::tr("just now").to_string(),
        1..=59 => olo_kit::words::count(mins, "1 minute ago", "{n} minutes ago"),
        _ => olo_kit::words::count(mins / 60, "1 hour ago", "{n} hours ago"),
    }
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::About(st) => Some(st),
        _ => None,
    }
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default().trim_end_matches(['\0', '\n']).trim().to_owned()
}

fn gather() -> Facts {
    let machine = [read("/sys/firmware/devicetree/base/model"), read("/sys/class/dmi/id/product_name")].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| "Unknown".into());
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let cpuinfo = read("/proc/cpuinfo");
    let model = cpuinfo.lines().find_map(|l| l.strip_prefix("model name").and_then(|r| r.split_once(':')).map(|(_, v)| v.trim().to_owned()));
    let chip = [read("/sys/firmware/devicetree/base/compatible").split('\0').find(|s| s.starts_with("apple,t")).map(apple_chip)].into_iter().flatten().flatten().next();
    let processor = match chip.or(model) {
        Some(name) => format!("{name}, {cpus} cores"),
        None => format!("{cpus} × {}", std::env::consts::ARCH),
    };
    let meminfo = read("/proc/meminfo");
    let total_kb: u64 = meminfo.lines().find_map(|l| l.strip_prefix("MemTotal:")).and_then(|v| v.split_whitespace().next()?.parse().ok()).unwrap_or(0);
    let memory = format!("{} GB", installed_gb(total_kb));
    let kernel = format!("Linux {}", read("/proc/sys/kernel/osrelease"));
    let uptime = read("/proc/uptime").split_whitespace().next().and_then(|s| s.parse::<f64>().ok()).map(|s| (Duration::from_secs_f64(s), Instant::now()));
    Facts { machine, processor, memory, kernel, uptime }
}

/// MemTotal leaves out what firmware and the GPU carve-out reserve: round
/// up to the size that was bought.
fn installed_gb(total_kb: u64) -> u64 {
    const SIZES: &[u64] = &[1, 2, 4, 6, 8, 12, 16, 18, 24, 32, 36, 48, 64, 96, 128, 192, 256, 384, 512];
    let gb = total_kb as f64 / 1024.0 / 1024.0;
    SIZES.iter().copied().find(|&s| s as f64 >= gb).unwrap_or(gb.ceil() as u64)
}

/// Apple SoC names from the device tree's compatible string.
fn apple_chip(compat: &str) -> Option<String> {
    Some(
        match compat {
            "apple,t8103" => "Apple M1",
            "apple,t6000" => "Apple M1 Pro",
            "apple,t6001" => "Apple M1 Max",
            "apple,t6002" => "Apple M1 Ultra",
            "apple,t8112" => "Apple M2",
            "apple,t6020" => "Apple M2 Pro",
            "apple,t6021" => "Apple M2 Max",
            "apple,t6022" => "Apple M2 Ultra",
            _ => return None,
        }
        .to_owned(),
    )
}

/// The olo-session supervising us, if we run under one.
fn session_pid() -> Option<i32> {
    std::env::var("OLO_SESSION_PID").ok()?.parse().ok().filter(|&p| p > 1)
}

/// Restart Olo in place, as `olo-session reload` does: the session
/// re-execs app_server, and every app (this one included) reconnects with
/// its windows where they were.
fn restart(pid: i32) -> Result<(), String> {
    // SAFETY: sending a signal.
    if unsafe { libc::kill(pid, libc::SIGHUP) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) }
}

pub fn uptime_text(d: Duration) -> String {
    let s = d.as_secs();
    let (days, hours, mins, secs) = (s / 86400, s / 3600 % 24, s / 60 % 60, s % 60);
    let unit = |n: u64, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(unit(days, "day"));
    }
    if hours > 0 {
        parts.push(unit(hours, "hour"));
    }
    if days == 0 {
        parts.push(unit(mins, "minute"));
    }
    if days == 0 && hours == 0 {
        parts.push(unit(secs, "second"));
    }
    parts.join(", ")
}

/// How long until what the window says of time changes: its uptime
/// (to the second in its first hour, the minute in its first day, the
/// hour after), and how long ago Olo looked for a release (to the minute
/// in the first hour, the hour after). Woken then, not each second.
fn next_change(up: Duration, looked_ago: Option<Duration>) -> Duration {
    let until = |d: Duration, step: u64| Duration::from_secs(step) - Duration::from_nanos((d.as_nanos() % (u128::from(step) * 1_000_000_000)) as u64);
    let uptime = match up.as_secs() {
        0..3600 => until(up, 1),
        3600..86400 => until(up, 60),
        _ => until(up, 3600),
    };
    let looked = looked_ago.map(|ago| if ago.as_secs() < 3600 { until(ago, 60) } else { until(ago, 3600) });
    uptime.min(looked.unwrap_or(Duration::MAX)).max(Duration::from_millis(20))
}

/// The facts' labels: their column, from the well's left, as wide as the
/// longest of them in the language shown after a box's inset, and a
/// `LABEL_GAP` after it, so the longest starts where Software Update's
/// words do (at a fixed 90, "Processor:" started 7 points right of them:
/// both looks, 2026-11-29).
const FACTS: [&str; 5] = ["Machine:", "Processor:", "Memory:", "Kernel:", "Uptime:"];
fn facts_labels() -> f32 {
    let font = style::ui_font(olo_kit::FontWeight::NORMAL);
    let widest = FACTS.iter().map(|l| f32::from(style::text_width(olo_kit::words::of_text(l), style::PLAIN_SIZE, font.clone()))).fold(0.0, f32::max);
    (m::BOX_INSET + widest + m::LABEL_GAP).ceil()
}
/// The facts well's room over its first row and under its last.
const FACTS_PAD: f32 = 4.0;

/// How far in from its square Olo's ring is drawn at 64 points (its
/// outline's outer edge: measured, 6 device pixels at 2×).
const RING_INSET: f32 = 3.0;

/// The least the Release menu is across, label and field.
const MENU_LEAST: f32 = 200.0;

pub fn ui(ui: &mut Ui, st: &mut State) {
    let dark = theme::palette().mode == olo_kit::palette::ThemeMode::Dark;
    let word_w = brand::wordmark_width(30.0, dark);
    // (Its ring's edge on the boxes' under it: the drawing's ring starts
    // `RING_INSET` in from its square, and stood that far right of them,
    // "about 2 pt inside the boxes' left edge": Opus's look, 2026-11-25.)
    let icon = canvas(|g, b| {
        icons::paint(g, b, "olo");
    })
    .w(px(64.0))
    .h(px(64.0))
    .ml(px(-RING_INSET))
    .flex_shrink_0();
    let title = match word_w {
        Some(w) => canvas(move |g, b| {
            let at = Bounds { origin: point(b.left(), b.top()), size: size(px(w), px(30.0)) };
            brand::wordmark_left(g, at, dark);
        })
        .w(px(w))
        .h(px(30.0))
        .into_element(),
        None => heading("Olo Desktop").into_element(),
    };
    ui.add(div().flex().flex_row().gap(px(m::SPACING)).child(icon).child(div().flex().flex_col().pt(px(6.0)).child(title).child(StringView::new(version_line(&st.update.lock().unwrap())).dim(true))));
    let facts = st.facts.lock().unwrap().clone();
    let up = facts.as_ref().and_then(|f| f.uptime).map(|(d, at)| d + at.elapsed());
    let p = theme::palette();
    let ink = style::c(p.document_text);
    let rows: Vec<olo_kit::Element> = match facts {
        None => vec![div().px(px(m::BOX_INSET)).h(px(m::CONTROL_HEIGHT)).flex().items_center().child(StringView::new("Looking…").color(style::disabled_text(&p))).into_element()],
        Some(f) => {
            let uptime = f.uptime.map(|(d, at)| uptime_text(d + at.elapsed())).unwrap_or_default();
            // (Each value a paragraph that may wrap, its label on its first
            // line: the same top, the line as tall as the paragraph's.)
            let top = (m::CONTROL_HEIGHT - style::line_row(style::PLAIN_SIZE)) / 2.0;
            let line = style::PLAIN_SIZE * style::LINE_HEIGHT;
            let labels = facts_labels();
            FACTS
                .into_iter()
                .zip([&f.machine, &f.processor, &f.memory, &f.kernel, &uptime])
                .map(|(label, value)| {
                    // The label right-aligned in its column, as BeOS's.
                    div()
                        .flex()
                        .flex_row()
                        .min_h(px(m::CONTROL_HEIGHT))
                        .child(div().w(px(labels)).flex_shrink_0().flex().justify_end().pr(px(m::LABEL_GAP)).pt(px(top)).child(StringView::new(label).line(line).color(ink)))
                        // (A long name wraps, under itself: a ThinkPad's model,
                        // a kernel's build.)
                        .child(div().flex_1().min_w(px(0.0)).pt(px(top)).child(StringView::new(value.clone()).wrap(true).color(ink)))
                        .into_element()
                })
                .collect()
        }
    };
    // The facts in a well sunken as a list's is, on its white (BeOS's
    // About had them on white), a row every `CONTROL_HEIGHT`: 24 points
    // apart, where a box's spacing between them made 34 ("Bring the well
    // down to a 22–24 pt pitch"; "The info well isn't sunken": Opus's
    // look, 2026-11-25).
    let well = canvas(|g, b| {
        let p = theme::palette();
        style::fill_rect(g, b, style::c(p.document_background));
        style::sunken(g, b, &p, false);
    })
    .absolute()
    .inset_0();
    ui.add(div().relative().child(well).flex().flex_col().py(px(FACTS_PAD)).pr(px(m::BOX_INSET)).children(rows));
    // The uptime, and how long ago Olo looked, as they change.
    if !st.ticking {
        st.ticking = true;
        let looked = st.update.lock().unwrap().heard["at"].as_u64().map(|at| {
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
            now.saturating_sub(Duration::from_secs(at))
        });
        let wait = up.map_or(Duration::from_secs(1), |up| next_change(up, looked));
        ui.cx.after_do(wait, |v, cx| {
            if let Some(st) = state_of(v) {
                st.ticking = false;
            }
            cx.notify();
        });
    }
    software_update(ui, st);
    let pid = session_pid();
    // A restart takes a moment; don't let clicks pile up meanwhile.
    let settling = st.restarted.is_some_and(|t| t.elapsed() < Duration::from_secs(5));
    let note = match (&st.error, pid, settling) {
        (Some(e), _, _) => olo_kit::tr!("Couldn't reload: {}", e),
        (None, None, _) if !st.demo => olo_kit::words::tr("Not running under olo-session.").to_owned(),
        (None, Some(_), true) => olo_kit::words::tr("Reloading…").to_owned(),
        _ => String::new(),
    };
    let restart_now = ui.on_click_view(move |v, cx| {
        if let (Some(st), Some(pid)) = (state_of(v), pid) {
            st.error = restart(pid).err();
            st.restarted = Some(Instant::now());
        }
        cx.notify();
    });
    // (Why, on the window's left edge, the ring's, the well's and the
    // box's, its button at the right: against the button, it began on no
    // line at all: Opus's look, 2026-11-29.)
    ui.add(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::SPACING))
            .child(div().flex_1().min_w_0().child(StringView::new(note).dim(true).wrap(true)))
            // (Not while a release installs: a restart halfway through.)
            .child(Button::new("Reload Olo").min_width(update_button()).enabled(pid.is_some() && !settling && !st.update.lock().unwrap().available["installing"].is_object()).on_click(restart_now)),
    );
}

/// The width of the box's buttons: one column, whichever is there.
fn update_button() -> f32 {
    // (One column of buttons, as wide as its widest in the language shown:
    // Check Now under Upgrade & Reload, Install… under it, Use Fork under
    // that, and Reload Olo below the box as wide. Measured once for each
    // language: the box is drawn again each second the window is open, for
    // its uptime.)
    thread_local! {
        static KEPT: std::cell::Cell<Option<(&'static str, f32)>> = const { std::cell::Cell::new(None) };
    }
    let code = olo_kit::words::current().code;
    KEPT.with(|kept| match kept.get() {
        Some((of, width)) if of == code => width,
        _ => {
            let width = UPDATE_BUTTONS.iter().map(|l| olo_kit::widgets::button_width(l, false)).fold(88.0, f32::max);
            kept.set(Some((code, width)));
            width
        }
    })
}

const UPDATE_BUTTONS: [&str; 6] = ["Check Now", "Upgrade & Reload", "Upgrade Build", "Install…", "Use Fork", "Reload Olo"];

/// The window's width: its widest row in the language shown (each state's
/// words, a release's title as long as they come, the release menu, the fork
/// repository row), the column of buttons beside it, 560 at least so
/// wrapped release summaries and long repository names fit within
/// 1280 × 800 without scrolling. Wider than English's where a language
/// needs it: German's "Aktualisieren und neu starten" left its headline
/// 444 points, cut short; widened by the column alone, a hair from its
/// button.
pub fn window_width() -> u32 {
    let font = style::ui_font(olo_kit::FontWeight::NORMAL);
    let w = |s: &str| f32::from(style::text_width(s.to_owned(), style::PLAIN_SIZE, font.clone())).ceil();
    let tr = |s: &'static str| olo_kit::words::tr(s).to_string();
    let release = "Olo 2026.12.31 (update 20)";
    let doing = ["Downloading", "Unpacking", "Putting it in place"].iter().map(|d| w(&olo_kit::tr!("{}, {}%", tr(d), 100))).fold(0.0, f32::max);
    let installing = w(&olo_kit::tr!("Installing {}…", release)) + m::SPACING + doing;
    let menu = w(&tr("Release:")) + m::LABEL_GAP + w(&olo_kit::tr!("{} (installed)", release)) + 2.0 * m::CONTROL_PAD + olo_kit::widgets::MENU_MARK_ROOM;
    let fork_row = m::MARK_SIZE + m::MARK_GAP + TextControl::label_room("Repository:") + 240.0;
    let rows = [
        olo_kit::tr!("{} is available.", release),
        tr("Olo is up to date."),
        tr("Looking for a newer release…"),
        tr("Couldn't check for a newer release."),
        tr("The last install didn't go through."),
        tr("Olo looks for a newer release every hour."),
        tr("The first look is two minutes after it starts."),
        olo_kit::tr!("Checked {}.", olo_kit::words::count(59, "1 minute ago", "{n} minutes ago")),
    ];
    // (Each row's words beside the column of buttons, but what installs and
    // how far: no button beside that, the box's whole width.)
    let text = rows.iter().map(|r| w(r)).fold(menu.max(fork_row), f32::max) + m::SPACING + update_button();
    (2.0 * (m::WINDOW_INSET + m::BOX_INSET) + text.max(installing)).max(560.0).ceil() as u32
}

/// What the status part of Software Update says: a line and its detail
/// under it (two lines in every state, plus the offered release's summary
/// when present, so rows below move no more than the summary needs;
/// Opus's review, 2026-11-24), and its button; or an install's bar.
enum Status {
    /// Two rows (with optional wrapped release summary between them): what
    /// there is (and its action: Upgrade & Reload), then the check (when
    /// Olo last looked, or why it couldn't) beside Check Now, the same row
    /// in every state (each row's words go with its button: the restart
    /// note beside Check Again read as one sentence).
    Line {
        title: String,
        summary: Option<String>,
        action: Option<(&'static str, &'static str)>,
        checked: String,
        can_check: bool,
    },
    Installing {
        title: String,
        detail: String,
        fraction: f32,
    },
}

/// Summary to show under the Release chooser: omitted when the chosen
/// release is the same release whose summary is already shown under the
/// offer above, so the same summary is never repeated twice in the panel.
fn chooser_summary(release: &olo_release::Listed, offered_shown: Option<(Option<&str>, Option<&str>)>) -> Option<String> {
    if let Some((offered_tag, offered_version)) = offered_shown
        && (offered_tag == Some(release.tag.as_str()) || offered_version == Some(release.version.as_str()))
    {
        return None;
    }
    release
        .summary
        .as_deref()
        .map(|s| olo_release::sanitize_text(s, olo_release::SUMMARY_MAX_CHARS))
        .filter(|s| !s.is_empty())
}

/// Software Update: local build (if any), whether there's newer (and
/// installing it, with its summary), the release to have (an older one
/// too), and the fork option.
fn software_update(ui: &mut Ui, st: &mut State) {
    let (u, restore_checked) = {
        let mut guard = st.update.lock().unwrap();
        let restore = std::mem::take(&mut guard.fork_restore_checked);
        (guard.clone(), restore)
    };
    if restore_checked {
        st.fork_checked = true;
        st.fork_field.update(ui.cx, |f, cx| f.set_enabled(true, cx));
    }
    let pid = session_pid();
    let releases = u.releases.as_ref().and_then(|r| r.as_ref().ok());
    let can_act = pid.is_some() || st.demo;
    let can = can_act && u.takes_releases;
    let busy = u.available["installing"].is_object();
    let column = update_button();
    let h24 = ui.s.clock.twenty_four_hour;
    let active_fork = u.settings.active_fork();
    let active_repo = active_fork.as_deref().unwrap_or(OFFICIAL_REPO);

    let rows = ui.collect(|ui| {
        // 1. Newer local build (from a build tree), when ready or waiting.
        let build_programs = available_programs(&u.available);
        let build_waiting = u.available["waiting"].as_bool().unwrap_or(false);
        if !build_programs.is_empty() || build_waiting {
            let build_title = if build_waiting {
                olo_kit::words::tr("A build of Olo is still running.").to_owned()
            } else {
                olo_kit::words::tr("A new build of Olo is ready.").to_owned()
            };
            let build_detail = if build_waiting {
                olo_kit::words::tr("Olo upgrades once the build finishes. Your windows stay open.").to_owned()
            } else {
                let what = listing(&upgrade_names(&build_programs));
                if !u.closing.is_empty() {
                    olo_kit::tr!("Includes {}. Installing it restarts the window server. Olo's windows stay open, but {} will close.", what, listing(&u.closing))
                } else if let Some(made) = u.available["build_made"].as_u64() {
                    let at = olo_kit::when::day_at(made as i64, olo_kit::when::now(), h24);
                    olo_kit::tr!("Includes {}. Built {}. Your windows stay open.", what, at)
                } else {
                    olo_kit::tr!("Includes {}. Your windows stay open.", what)
                }
            };
            let tell_build = ui.on_click_view(move |_, cx| {
                if let Some(pid) = session_pid() {
                    let _ = tell_session(pid, "build");
                }
                cx.notify();
            });
            ui.add(
                div()
                    .h(px(m::CONTROL_HEIGHT))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SPACING))
                    .child(div().flex_1().min_w(px(0.0)).child(StringView::new(build_title).cut(true)))
                    .child(Button::new("Upgrade Build").min_width(column).enabled(can_act && !build_waiting && !busy).on_click(tell_build)),
            );
            ui.add(div().mt(px(m::TIGHT - m::STACK)).child(StringView::new(build_detail).dim(true).wrap(true)));
            if u.takes_releases {
                ui.add(div().py(px(2.0)).child(separator()));
            }
        }

        // (A session that doesn't ask GitHub: one run from its build tree,
        // a test's, or one with `OLO_UPGRADE_RELEASES=0`. One installed from
        // a build tree has no version file and still asks.)
        if !u.takes_releases {
            ui.add(StringView::new(olo_kit::words::tr("This Olo upgrades from the build it came from, not from releases.")).dim(!build_programs.is_empty() || build_waiting).wrap(true));
            return;
        }

        // One-line indicator naming the fork while fork monitoring is active.
        if let Some(fork) = &active_fork {
            ui.add(StringView::new(olo_kit::tr!("Releases from {}.", fork)).dim(true).cut(true).height(style::line_row(style::PLAIN_SIZE)));
        }

        // (A release chosen by its tag says its tag: named by the list.)
        let named = |v: &str| releases.and_then(|rs| rs.iter().find(|r| r.tag == v || r.version == v)).map_or_else(|| v.to_owned(), |r| r.title.clone());
        let heard_repo = u.heard["repo"].as_str().filter(|s| !s.is_empty());
        let heard_matches_repo = heard_repo.unwrap_or(OFFICIAL_REPO).eq_ignore_ascii_case(active_repo);
        let checked = if heard_matches_repo {
            u.heard["at"].as_u64().map(|at| olo_kit::tr!("Checked {}.", ago(at))).unwrap_or_default()
        } else {
            String::new()
        };
        let installing = u.available["installing"].clone();
        // (Newer than what is installed now: what the session heard
        // before an upgrade names the release just put in, until it
        // has asked again. Ben, 2026-11-26: "when it comes back it
        // still says the release i just installed is available".)
        let has_newer = heard_matches_repo
            && u.heard["newer"].as_bool() == Some(true)
            && u.heard["version"].as_str().is_none_or(|v| {
                let same_repo = u.installed.repo.as_deref().unwrap_or(OFFICIAL_REPO).eq_ignore_ascii_case(active_repo);
                !(same_repo && Some(v) == u.installed.version.as_deref())
            });
        let offered_summary = || -> Option<String> {
            let from_heard = u.heard["summary"].as_str().filter(|s| !s.is_empty());
            let from_avail = u.available["release"]["summary"].as_str().filter(|s| !s.is_empty());
            let from_list = releases.and_then(|rs| {
                let tag = u.heard["tag"].as_str();
                let ver = u.heard["version"].as_str();
                rs.iter().find(|r| tag == Some(r.tag.as_str()) || ver == Some(r.version.as_str())).and_then(|r| r.summary.as_deref())
            });
            from_heard.or(from_avail).or(from_list).map(|s| olo_release::sanitize_text(s, olo_release::SUMMARY_MAX_CHARS)).filter(|s| !s.is_empty())
        };
        let download_bytes = u.available["release"]["download_bytes"].as_u64().or_else(|| u.heard["download_bytes"].as_u64()).filter(|&b| b > 0);
        let installed_repo = u.installed.repo.as_deref().unwrap_or(OFFICIAL_REPO);
        let from_other_repo = !installed_repo.eq_ignore_ascii_case(active_repo);

        let mut offered_summary_shown: Option<(Option<&str>, Option<&str>)> = None;
        let status = if busy {
            let doing = match installing["doing"].as_str() {
                Some("unpacking") => "Unpacking",
                Some("installing") => "Putting it in place",
                _ => "Downloading",
            };
            let fraction = installing["fraction"].as_f64().unwrap_or(0.0) as f32;
            Status::Installing {
                title: olo_kit::tr!("Installing {}…", named(installing["version"].as_str().unwrap_or_default())),
                detail: olo_kit::tr!("{}, {}%", olo_kit::words::tr(doing), (fraction * 100.0).round() as u32),
                fraction,
            }
        } else if let Some(failed) = u.available["failed"].as_str() {
            Status::Line {
                title: olo_kit::words::tr("The last install didn't go through.").into(),
                summary: None,
                action: has_newer.then_some(("Upgrade & Reload", "release")),
                checked: failed.to_owned(),
                can_check: true,
            }
        } else if (heard_matches_repo && u.heard["asking"].as_bool() == Some(true)) || (!heard_matches_repo && u.heard["at"].is_u64() && can_act) {
            let title = match &active_fork {
                Some(fork) => olo_kit::tr!("Looking for releases in {}…", fork),
                None => olo_kit::words::tr("Looking for a newer release…").into(),
            };
            Status::Line { title, summary: None, action: None, checked, can_check: false }
        } else if heard_matches_repo && let Some(e) = u.heard["error"].as_str() {
            Status::Line { title: olo_kit::words::tr("Couldn't check for a newer release.").into(), summary: None, action: None, checked: e.to_owned(), can_check: true }
        } else if has_newer {
            let raw_title = u.heard["title"].as_str().filter(|t| !t.is_empty()).unwrap_or_else(|| olo_kit::words::tr("A newer release"));
            let clean_title = olo_release::sanitize_text(raw_title, olo_release::TITLE_MAX_CHARS);
            let meta = match (download_bytes, checked.is_empty()) {
                (Some(bytes), false) => olo_kit::tr!("{} to download · {}", olo_kit::files::format_size(bytes), checked),
                (Some(bytes), true) => olo_kit::tr!("{} to download.", olo_kit::files::format_size(bytes)),
                (None, _) => checked,
            };
            let summary = offered_summary();
            if summary.is_some() {
                offered_summary_shown = Some((u.heard["tag"].as_str(), u.heard["version"].as_str()));
            }
            Status::Line {
                title: olo_kit::tr!("{} is available.", clean_title),
                summary,
                // (Not the window's default: Return in About starting a
                // 900 MB install was one key from an accident. Reload in
                // its name: what it does when it's done.)
                // ("Reload", not "Restart": Ben, 2026-11-26, "restart
                // makes it sound like we will restart the whole
                // computer", which Deskbar's own Restart does.)
                action: Some(("Upgrade & Reload", "release")),
                // (And a look for one newer still: Ben, 2026-11-25, "we
                // should still have a Check Again button or something in
                // case i want to see if there's a newer release
                // available".)
                checked: meta,
                can_check: true,
            }
        } else if heard_matches_repo && u.heard["at"].is_u64() {
            let title = if from_other_repo {
                match &active_fork {
                    Some(fork) => olo_kit::tr!("No newer release in {}.", fork),
                    None => olo_kit::tr!("No newer official release (installed from {}).", installed_repo),
                }
            } else {
                olo_kit::words::tr("Olo is up to date.").into()
            };
            Status::Line { title, summary: None, action: None, checked, can_check: true }
        } else {
            Status::Line {
                title: olo_kit::words::tr("Olo looks for a newer release every hour.").into(),
                summary: None,
                action: None,
                checked: olo_kit::words::tr("The first look is two minutes after it starts.").into(),
                can_check: true,
            }
        };

        // Two rows, each a control's height, a button at the end of each
        // where it has one (Upgrade & Reload, Check Now under it, Install…
        // under that in the next row: one column of buttons, rows at the
        // box's pitch), with any offered summary wrapping between them;
        // while it installs, what and how far in the first, the bar in the
        // second: the rows below move no more than the summary needs.
        let row = |ui: &mut Ui, words: StringView, button: Option<(&'static str, &'static str)>, on: bool| {
            let mut line = div().h(px(m::CONTROL_HEIGHT)).flex().flex_row().items_center().gap(px(m::SPACING)).child(div().flex_1().min_w(px(0.0)).child(words));
            line = match button {
                Some((label, choice)) => {
                    let tell = ui.on_click_view(move |_, cx| {
                        if let Some(pid) = session_pid() {
                            let _ = tell_session(pid, choice);
                        }
                        cx.notify();
                    });
                    line.child(Button::new(label).min_width(column).enabled(can && on).on_click(tell))
                }
                None => line.child(div().w(px(column)).flex_shrink_0()),
            };
            ui.add(line);
        };
        match status {
            // (No button while it installs: it can't be stopped halfway.)
            Status::Installing { title, detail, fraction } => {
                ui.add(
                    div()
                        .h(px(m::CONTROL_HEIGHT))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(m::SPACING))
                        .child(div().flex_1().min_w(px(0.0)).child(StringView::new(title).cut(true)))
                        .child(StringView::new(detail)),
                );
                ui.add(div().h(px(m::CONTROL_HEIGHT)).flex().flex_col().justify_center().child(StatusBar::new(fraction)));
            }
            Status::Line { title, summary, action, checked, can_check } => {
                row(ui, StringView::new(title).cut(true), action, true);
                if let Some(summary) = summary {
                    ui.add(div().mt(px(m::TIGHT - m::STACK)).child(StringView::new(summary).wrap(true)));
                }
                row(ui, StringView::new(if checked.is_empty() { " ".to_owned() } else { checked }).dim(true).cut(true), Some(("Check Now", "check")), can_check);
            }
        }

        // The release to have: the installed one marked; another chosen,
        // Install… (going back asks first, and alerts include its summary).
        match &u.releases {
            None => ui.note("Asking GitHub for Olo's releases…"),
            Some(Err(e)) => ui.note(olo_kit::tr!("Olo's releases couldn't be listed: {}", e)),
            Some(Ok(list)) if !list.is_empty() => {
                let names: Vec<olo_kit::SharedString> = list
                    .iter()
                    .map(|r| if is_installed_release(r, &u.installed, active_repo) { olo_kit::tr!("{} (installed)", r.title) } else { r.title.clone() }.into())
                    .collect();
                let at = st.chosen.as_ref().and_then(|t| list.iter().position(|r| &r.tag == t)).or_else(|| list.iter().position(|r| is_installed_release(r, &u.installed, active_repo))).unwrap_or(0);
                let tags: Vec<String> = list.iter().map(|r| r.tag.clone()).collect();
                // (As wide as its row leaves beside Install…, a spacing from
                // it, as Install… is a box's inset from the box's edge: as
                // wide as its longest release, it ended well short of the
                // button, a gap that read as a mistake: Astra's look,
                // 2026-11-25.)
                // (Its label and a field, at the least, before the window
                // has a size to go by.)
                let room = (f32::from(ui.cx.viewport_size().width) - 2.0 * (m::WINDOW_INSET + m::BOX_INSET) - m::SPACING - column).max(MENU_LEAST);
                let chooser = MenuField::new("about-releases", names, at).label("Release:").width(room.floor()).enabled(can && !busy).on_change(ui.on_view(move |v, i: &usize, cx| {
                    if let Some(st) = state_of(v) {
                        st.chosen = tags.get(*i).cloned();
                    }
                    cx.notify();
                }));
                let release = list[at].clone();
                let is_installed = is_installed_release(&release, &u.installed, active_repo);
                let installed_name = u.installed.version.as_deref().map(|v| release_name(v, releases)).unwrap_or_default();
                let older = is_older_than_installed(&release, &u.installed, list, active_repo);
                let fork_for_alert = active_fork.clone();
                let release_for_alert = release.clone();
                let demo = st.demo;
                let install = ui.on_click_view(move |_, _| {
                    let pid = session_pid();
                    if pid.is_none() && !demo {
                        return;
                    }
                    let mb = (release_for_alert.size as f64 / 1_000_000.0).round() as u64;
                    let summary_block = release_for_alert.summary.as_deref().filter(|s| !s.is_empty()).map(|s| format!("\n\n{s}")).unwrap_or_default();
                    let label = match &fork_for_alert {
                        Some(fork) => olo_kit::tr!("{} from {}", release_for_alert.title, fork),
                        None => release_for_alert.title.clone(),
                    };
                    let (message, yes) = if older {
                        (
                            format!(
                                "{}{}\n\n{}",
                                olo_kit::tr!("Go back to {}?", label),
                                summary_block,
                                olo_kit::tr!(
                                    "It replaces {}. Olo will download it (about {}\u{a0}MB), install it and reload in place. Your settings are kept; what Olo gained since then is gone until you upgrade again.",
                                    installed_name,
                                    mb
                                )
                            ),
                            "Go Back",
                        )
                    } else {
                        (
                            format!(
                                "{}{}\n\n{}",
                                olo_kit::tr!("Install {}?", label),
                                summary_block,
                                olo_kit::tr!("Olo will download it (about {}\u{a0}MB), install it and reload in place.", mb)
                            ),
                            "Install",
                        )
                    };
                    let tag = release_for_alert.tag.clone();
                    // (Going back warned of; on to a newer one, Olo's own.)
                    olo_kit::widgets::open_app_alert("Software Update", if older { "warning" } else { "about" }, &message, &[yes, "Cancel"], move |chosen| {
                        if chosen == Some(0) && let Some(pid) = pid {
                            let _ = tell_session(pid, &format!("release:{tag}"));
                        }
                    });
                });
                ui.add(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(m::SPACING))
                        .child(div().flex_1().min_w(px(0.0)).child(chooser))
                        .child(Button::new("Install…").min_width(column).enabled(can && !is_installed && !busy).on_click(install)),
                );
                if let Some(clean) = chooser_summary(&release, offered_summary_shown) {
                    ui.add(div().mt(px(m::TIGHT - m::STACK)).child(StringView::new(clean).dim(true).wrap(true)));
                }
            }
            Some(Ok(_)) => ui.note("Olo has no releases yet."),
        }

        // 4. Fork option: check box, clear warning note, repository field, Use Fork button, inline feedback.
        ui.add(div().py(px(2.0)).child(separator()));
        let fork_checked = st.fork_checked;
        let toggle_fork = ui.on_view(|v, on: &bool, cx| {
            let Some(st) = state_of(v) else { return };
            if *on {
                st.fork_checked = true;
                st.fork_field.update(cx, |f, cx| f.set_enabled(true, cx));
                st.update.lock().unwrap().fork_error = None;
                let text = st.fork_field.read(cx).text().trim().to_owned();
                if text.is_empty() {
                    st.fork_field.focus(cx);
                    cx.notify();
                } else {
                    apply_fork(st, cx);
                }
            } else {
                disable_fork(st, cx);
            }
        });
        ui.enabled_if(can && !busy, |ui| {
            ui.add_mark(CheckBox::new("Get releases from a fork", fork_checked).enabled(ui.enabled()).on_toggle(toggle_fork));
            ui.note("Olo installs whatever that repository publishes.");
        });

        let field_enabled = fork_checked && can && !busy && u.fork_checking.is_none();
        st.fork_field.update(ui.cx, |f, cx| f.set_enabled(field_enabled, cx));
        let field_text = st.fork_field.read(ui.cx).text().trim().to_owned();
        let already_using = active_fork.as_deref().is_some_and(|a| parse_repo(&field_text).is_ok_and(|c| c.eq_ignore_ascii_case(a)));
        let use_fork_enabled = field_enabled && !already_using;
        let on_use_fork = ui.on_click_view(|v, cx| {
            if let Some(st) = state_of(v) {
                apply_fork(st, cx);
            }
        });
        let repo_control = TextControl::new(ui.cx, &st.fork_field).label("Repository:").error(fork_checked && u.fork_error.is_some());
        let feedback: Option<olo_kit::Element> = if let Some(checking) = &u.fork_checking {
            Some(StringView::new(olo_kit::tr!("Checking {}…", checking)).dim(true).wrap(true).into_element())
        } else if fork_checked && let Some(err) = &u.fork_error {
            Some(inline_error(err.clone()))
        } else {
            None
        };
        let label_indent = TextControl::label_room("Repository:");
        ui.indented(|ui| {
            ui.add(
                div()
                    .h(px(m::CONTROL_HEIGHT))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::SPACING))
                    .child(div().flex_1().min_w(px(0.0)).child(repo_control))
                    .child(Button::new("Use Fork").min_width(column).enabled(use_fork_enabled).on_click(on_use_fork)),
            );
            if let Some(fb) = feedback {
                ui.add(div().mt(px(m::TIGHT - m::STACK)).pl(px(label_indent)).child(fb));
            }
        });
    });
    ui.add(BBox::new("Software Update").children(rows));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window wakes when what it says of time next changes: each second
    /// in the uptime's first hour, at the next minute in its first day, the
    /// next hour after; sooner where "Checked … ago." changes first.
    #[test]
    fn it_wakes_when_its_words_change() {
        let s = |n: u64| Duration::from_secs(n);
        let ms = |n: u64| Duration::from_millis(n);
        assert_eq!(next_change(s(65) + ms(300), None), ms(700));
        assert_eq!(next_change(s(2 * 3600 + 30), None), s(30));
        assert_eq!(next_change(s(3 * 86400 + 600), None), s(3000));
        assert_eq!(next_change(s(3 * 86400 + 600), Some(s(5 * 60 + 15))), s(45));
        assert_eq!(next_change(s(3 * 86400 + 600), Some(s(2 * 3600 + 100))), s(3000));
        assert_eq!(next_change(s(3 * 86400), None), s(3600), "just changed: the next is a step away");
    }

    #[test]
    fn uptime() {
        assert_eq!(uptime_text(Duration::from_secs(65)), "1 minute, 5 seconds");
        assert_eq!(uptime_text(Duration::from_secs(3 * 3600 + 120)), "3 hours, 2 minutes");
        assert_eq!(uptime_text(Duration::from_secs(2 * 86400 + 3600 + 60)), "2 days, 1 hour");
        assert_eq!(installed_gb(32_367_952), 32);
        assert_eq!(installed_gb(15_900_000), 16);
        assert_eq!(apple_chip("apple,t6021").as_deref(), Some("Apple M2 Max"));
    }

    #[test]
    fn listings_read_well() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(listing(&n(&["A"])), "A");
        assert_eq!(listing(&n(&["A", "B", "C"])), "A, B and C");
        assert_eq!(listing(&n(&["A", "B", "C", "D", "E", "F"])), "A, B, C and 3 others");
    }

    #[test]
    fn older_release_detection_works_within_and_across_repositories() {
        let item = |tag: &str, version: &str, published: u64| olo_release::Listed {
            tag: tag.into(),
            title: tag.into(),
            version: version.into(),
            published,
            size: 100,
            summary: None,
        };
        let official_installed = olo_release::Installed {
            version: Some("2026.12.09-aaaa".into()),
            committed: Some(2000),
            published: Some(2000),
            repo: Some(OFFICIAL_REPO.into()),
            at: Some(2000),
            sums: Vec::new(),
        };
        let official_list = vec![item("v2", "2026.12.10-bbbb", 3000), item("v1", "2026.12.09-aaaa", 2000), item("v0", "2026.12.01-0000", 1000)];
        assert!(!is_older_than_installed(&official_list[0], &official_installed, &official_list, OFFICIAL_REPO));
        assert!(is_installed_release(&official_list[1], &official_installed, OFFICIAL_REPO));
        assert!(is_older_than_installed(&official_list[2], &official_installed, &official_list, OFFICIAL_REPO));

        // Switched to fork `dana/olo`: official version isn't in fork's list,
        // yet an older fork release still triggers the Go Back warning.
        let fork_list = vec![item("v-new", "2026.12.10-ffff", 2500), item("v-old", "2026.12.05-eeee", 1500)];
        assert!(!is_older_than_installed(&fork_list[0], &official_installed, &fork_list, "dana/olo"));
        assert!(is_older_than_installed(&fork_list[1], &official_installed, &fork_list, "dana/olo"));
        // Even if a fork reused the same version string, it is not marked installed from official.
        let same_ver = item("v1", "2026.12.09-aaaa", 2000);
        assert!(!is_installed_release(&same_ver, &official_installed, "dana/olo"));
    }

    #[test]
    fn chooser_summary_is_omitted_when_same_as_offered_summary() {
        let mk = |tag: &str, version: &str, summary: Option<&str>| olo_release::Listed {
            tag: tag.into(),
            title: tag.into(),
            version: version.into(),
            published: 1000,
            size: 100,
            summary: summary.map(str::to_owned),
        };
        let offered = mk("v2026.12.10-dana", "2026.12.10-deadbeef", Some("Dana fork notes."));
        let other = mk("v2026.12.02-dana", "2026.12.02-cafe0001", Some("Older fork notes."));
        let none = mk("v2026.11.17", "2026.11.17-4e8d72a5", None);
        let shown = Some((Some("v2026.12.10-dana"), Some("2026.12.10-deadbeef")));

        assert_eq!(chooser_summary(&offered, shown), None, "do not repeat the offered summary under the chooser");
        assert_eq!(chooser_summary(&other, shown).as_deref(), Some("Older fork notes."));
        assert_eq!(chooser_summary(&none, shown), None);
        assert_eq!(chooser_summary(&offered, None).as_deref(), Some("Dana fork notes."), "show when no offer summary is above");
    }

    #[test]
    fn disable_fork_failure_keeps_fork_settings_and_reports_error() {
        let mut u = Update {
            settings: UpdateSettings { use_fork: true, fork: "dana/olo".into() },
            releases: Some(Ok(Vec::new())),
            probe_gen: 3,
            ..Default::default()
        };
        let next = UpdateSettings { use_fork: false, fork: "dana/olo".into() };
        assert!(!finish_disable_fork(&mut u, 3, next.clone(), Err("permission denied".into())));
        assert_eq!(u.settings.active_fork().as_deref(), Some("dana/olo"), "fork stays active when save fails");
        assert!(u.releases.is_some(), "fork release list stays intact when save fails");
        assert!(u.fork_restore_checked, "check box is flagged to restore");
        assert!(u.fork_error.as_deref().is_some_and(|e| e.contains("permission denied")));

        // Once saving succeeds, settings switch back and releases clear to reload official.
        assert!(finish_disable_fork(&mut u, 3, next, Ok(())));
        assert_eq!(u.settings.active_fork(), None);
        assert!(u.releases.is_none());
        assert!(!u.fork_restore_checked);
        assert_eq!(u.fork_error, None);
    }
}
