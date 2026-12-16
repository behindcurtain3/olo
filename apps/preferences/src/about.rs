//! About Olo follows the running session's offer and installation receipt.
//! Machine details, file reads and release checks run on workers.

mod source_dialog;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use olo_kit::words::tr;
use olo_kit::{
    Bounds, Cx, IntoElement as _, ParentElement as _, Styled as _, brand, canvas, div, icons, metrics as m, point, px, size, style, theme,
    widgets::{BBox, Button, MenuField, StatusBar, StringView, heading, inline_error, separator},
};
use olo_protocol::updates::{self, Action, OFFICIAL_REPO, Request, Source, SourceState, is_official_repo};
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

#[derive(Default, Clone)]
struct Update {
    installed: olo_release::Installed,
    source: SourceState,
    heard: serde_json::Value,
    available: serde_json::Value,
    releases: Option<Result<Vec<olo_release::Listed>, String>>,
    listing: bool,
    closing: Vec<String>,
    read: u64,
    error: Option<String>,
}

type Shared = Arc<Mutex<Update>>;

pub struct State {
    facts: Arc<Mutex<Option<Facts>>>,
    update: Shared,
    chosen: Option<String>,
    show_list: bool,
    generation: String,
    demo: bool,
    _watch: Option<olo_kit::watch::Watch>,
    restarted: Option<Instant>,
    error: Option<String>,
    ticking: bool,
}

impl State {
    pub fn new(_: &mut Cx<PanelView>) -> State {
        let demo = std::env::var("OLO_PREFS_DEMO_UPDATE").ok().or_else(|| cfg!(test).then(|| "newer".into()));
        let facts = Arc::new(Mutex::new(None));
        let update = Arc::new(Mutex::new(Update::default()));
        let mut st = State {
            facts: facts.clone(),
            update: update.clone(),
            chosen: None,
            show_list: false,
            generation: String::new(),
            demo: demo.is_some(),
            _watch: None,
            restarted: None,
            error: None,
            ticking: false,
        };
        if let Some(kind) = demo {
            *facts.lock().unwrap() = Some(test_facts());
            *update.lock().unwrap() = demo_update(&kind);
            return st;
        }

        let proxy = olo_kit::proxy();
        std::thread::spawn(move || {
            let found = if std::env::var_os("OLO_PREFS_DEMO_FACTS").is_some() { test_facts() } else { gather() };
            *facts.lock().unwrap() = Some(found);
            proxy.send(Msg::Redraw);
        });
        let names = [heard_path(), available_path(), source_path()].map(|p| p.file_name().unwrap().to_owned());
        st._watch = olo_kit::watch::watch([olo_xdg::state_runtime_dir()], move |changed| {
            if changed.iter().any(|c| names.iter().any(|n| c.file_name() == Some(n.as_os_str()))) {
                read_update(update.clone());
            }
        });
        st.refresh();
        st
    }

    pub fn refresh(&mut self) {
        if !self.demo {
            read_update(self.update.clone());
        }
    }
}

#[cfg(test)]
pub fn for_lint(st: &mut State, _: &mut Cx<PanelView>, kind: &str) {
    *st.update.lock().unwrap() = demo_update(kind);
    st.chosen = None;
    st.generation = "demo".to_owned();
    st.show_list = kind == "list";
    st.demo = true;
}

#[cfg(test)]
pub fn lint_states() -> &'static [&'static str] {
    &["current", "newer", "newer-no-summary", "installing", "build", "fork", "fork-long", "source", "source-only", "missing", "list", "unknown"]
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

fn source_path() -> PathBuf {
    available_path().with_extension("source.json")
}

/// Do all file and window-server work outside the view lock. A refresh
/// overtaken by a newer notification cannot restore the old offer.
fn read_update(out: Shared) {
    let read = {
        let mut u = out.lock().unwrap();
        u.read += 1;
        u.read
    };
    let proxy = olo_kit::proxy();
    std::thread::spawn(move || {
        let source: SourceState = std::fs::read(source_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut available = read_json(available_path());
        if available["generation"].as_str() != Some(&source.generation) {
            available = serde_json::Value::Null;
        }
        let mut heard = serde_json::Value::Null;
        if let Some(repo) = source.selected.as_ref().and_then(Source::repository) {
            let result = read_json(heard_path());
            if result["repo"].as_str().unwrap_or(OFFICIAL_REPO).eq_ignore_ascii_case(repo) {
                heard = result;
            }
        }
        let closing = if available_build_reloads(&available) { query_closing_on_reload() } else { vec![] };
        let reload = out.lock().unwrap().source.generation != source.generation || source.generation.is_empty();
        let installed = reload.then(|| {
            let mut installed = prefix().map(|p| olo_release::installed_in(&p)).unwrap_or_default();
            if !source.generation.is_empty() {
                installed.version = source.version.clone();
                installed.repo = source.installed.as_ref().and_then(Source::repository).map(str::to_owned);
            }
            installed
        });
        let mut u = out.lock().unwrap();
        if u.read != read {
            return;
        }
        if let Some(installed) = installed {
            u.installed = installed;
            u.releases = None;
            u.listing = false;
        }
        u.source = source;
        u.closing = closing;
        u.heard = heard;
        u.available = available;
        u.error = None;
        drop(u);
        proxy.send(Msg::Redraw);
    });
}

fn read_json(path: PathBuf) -> serde_json::Value {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn other_releases(st: &mut State) {
    st.show_list = !st.show_list;
    if !st.show_list || st.demo {
        return;
    }
    let out = st.update.clone();
    let mut u = out.lock().unwrap();
    let Some(Source::Repository(repo)) = u.source.selected.clone() else { return };
    if !u.source.repositories || u.listing {
        return;
    }
    let generation = u.source.generation.clone();
    u.listing = true;
    u.releases = None;
    drop(u);
    let proxy = olo_kit::proxy();
    std::thread::spawn(move || {
        let releases = olo_release::list_repo(Some(&repo));
        let mut u = out.lock().unwrap();
        if u.source.generation == generation {
            u.listing = false;
            u.releases = Some(releases);
            drop(u);
            proxy.send(Msg::Redraw);
        }
    });
}

fn send(out: Shared, generation: String, action: Option<Action>, demo: bool) {
    let proxy = olo_kit::proxy();
    if demo {
        let mut u = out.lock().unwrap();
        match action {
            Some(Action::Use(next)) => {
                let mut new = demo_update(match &next {
                    Source::Folder(_) => "build",
                    Source::Repository(name) if !is_official_repo(name) => "fork",
                    _ => "newer",
                });
                new.source.installed = u.source.installed.clone();
                new.installed = u.installed.clone();
                new.source.selected = Some(next);
                new.source.generation = updates::nonce().to_string();
                *u = new;
            }
            Some(_) => u.available = demo_update("installing").available,
            None => u.heard["at"] = ((updates::nonce() / 1_000_000_000) as u64).into(),
        }
        drop(u);
        proxy.send(Msg::Redraw);
        return;
    }
    std::thread::spawn(move || {
        let Some(pid) = session_pid() else { return };
        if generation.is_empty() || read_json(source_path())["generation"] != generation {
            return;
        }
        let choice = action.map_or_else(|| "check".to_owned(), |action| serde_json::to_string(&Request { generation: generation.clone(), action }).unwrap());
        if let Err(e) = tell_session(pid, &choice) {
            let mut u = out.lock().unwrap();
            if u.source.generation == generation {
                u.error = Some(e);
            }
            drop(u);
            proxy.send(Msg::Redraw);
        }
    });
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
    updates::write_atomic(&path, choice.as_bytes()).map_err(|e| e.to_string())?;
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
        olo_protocol::updates::RepoError::Empty | olo_protocol::updates::RepoError::Invalid => olo_kit::words::tr("Enter owner/name or a github.com/owner/name address."),
        olo_protocol::updates::RepoError::NotGitHub => olo_kit::words::tr("Only github.com repositories are supported."),
    }
}

fn demo_update(kind: &str) -> Update {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1_796_900_000, |d| d.as_secs());
    let listed = |tag: &str, title: &str, version: &str, published: u64, summary: Option<&str>| olo_release::Listed {
        tag: tag.into(),
        title: title.into(),
        version: version.into(),
        published,
        size: 589_872_238,
        summary: summary.map(str::to_owned),
    };
    let three_long = "Helm brings requests and live terminals from all your hosts together. You can take pictures and record video with Camera.";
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
        source: SourceState { repositories: true, folders: true, generation: "demo".to_string(), installed: Some(Source::official()), selected: Some(Source::official()), ..Default::default() },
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
        ..Default::default()
    };
    let folder = Source::Folder("~/Projects/olo/target/release".into());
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
        "fork" | "fork-long" => {
            let repo = if kind == "fork" { "studio/olo" } else { "northwind-custom-desktop-builds/olo-desktop-experimental-fork" };
            u.source.selected = Some(Source::Repository(repo.to_owned()));
            u.heard["repo"] = repo.into();
            u.heard["title"] = "Studio Edition 7".into();
            u.releases = Some(Ok(vec![listed("v2026.12.10", "Studio Edition 7", "2026.12.10-1e237b51", 1_796_900_000, None)]));
        }
        "unknown" => {
            u.source.installed = None;
            u.source.selected = None;
            u.installed = Default::default();
            u.heard = serde_json::Value::Null;
        }
        "first" => {
            u.heard = serde_json::json!({});
        }
        // Installed from a build tree (no version file), a release on offer.
        "source" | "both" => {
            u.source.installed = Some(folder.clone());
            u.installed = olo_release::Installed { at: Some(now.saturating_sub(86_400)), ..Default::default() };
        }
        // A session that doesn't ask GitHub, with a build ready.
        "source-only" | "missing" | "folder" => {
            u.installed = olo_release::Installed { at: Some(now.saturating_sub(86_400)), ..Default::default() };

            u.available = serde_json::json!({ "programs": ["olo-deskbar", "olo-terminal"], "build_made": now.saturating_sub(180) });
        }
        _ => {}
    }
    if matches!(kind, "build" | "source-only" | "missing" | "folder") {
        u.source.installed = Some(folder.clone());
        u.source.selected = Some(folder);
        u.source.build = Some("demo".into());
        u.source.checked = Some(now.saturating_sub(120));
        u.source.repositories = kind != "source-only";
        u.installed = Default::default();
        u.heard = Default::default();
        if kind == "missing" {
            u.source.problem = Some("missing".into());
            u.available = Default::default();
        }
    } else if u.heard["newer"] == true && !u.available["installing"].is_object() {
        u.available = serde_json::json!({ "release": u.heard });
    }
    u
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
            let name = release_name(v, u.releases.as_ref().filter(|_| u.source.installed == u.source.selected).and_then(|r| r.as_ref().ok()));
            name.strip_prefix("Olo ").map(str::to_owned).unwrap_or(name)
        }
        None if matches!(u.source.installed, Some(Source::Folder(_))) => tr("Built from source").to_owned(),
        None => tr("Unknown").to_owned(),
    }
}

/// Whether `release` is the currently installed release (matching both version
/// and repository).
fn is_installed_release(release: &olo_release::Listed, installed: &olo_release::Installed, active_repo: &str) -> bool {
    let same_repo = installed.repo.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(active_repo));
    same_repo && installed.version.as_deref() == Some(release.version.as_str())
}

/// Whether choosing `release` goes back to an older release than what is
/// installed, including after switching between the official repository and a
/// fork (where the installed version is absent from the new repository's list).
fn is_older_than_installed(release: &olo_release::Listed, installed: &olo_release::Installed, list: &[olo_release::Listed], active_repo: &str) -> bool {
    let same_repo = installed.repo.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(active_repo));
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
    let u = st.update.lock().unwrap().clone();
    ui.add(div().flex().flex_row().items_center().gap(px(m::SPACING)).child(icon).child(div().flex().flex_col().child(title).child(StringView::new(version_line(&u)).dim(true))).child(
        div().flex_1().min_w_0().flex().flex_col().child(StringView::new("Installed from").dim(true).cut(true).right(true)).child(StringView::new(installed_name(&u)).bold(true).cut(true).right(true)),
    ));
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
        let looked = u.heard["at"].as_u64().or(u.source.checked).map(|at| {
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
            .child(Button::new("Reload Olo").enabled(pid.is_some() && !settling && !st.update.lock().unwrap().available["installing"].is_object()).on_click(restart_now)),
    );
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

fn installed_name(u: &Update) -> String {
    match &u.source.installed {
        Some(Source::Folder(_)) => tr("Local folder").into(),
        Some(Source::Repository(name)) => name.clone(),
        None => tr("Unknown").into(),
    }
}

fn source_label(s: Option<&Source>) -> &'static str {
    match s {
        Some(Source::Repository(repo)) if is_official_repo(repo) => tr("Official releases"),
        Some(Source::Repository(_)) => tr("Fork releases"),
        Some(Source::Folder(_)) => tr("Local folder"),
        None => tr("Choose a source"),
    }
}

fn source_detail(source: &Source) -> String {
    match source {
        Source::Folder(path) => display_path(path),
        Source::Repository(name) => name.clone(),
    }
}

fn display_path(path: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(short) = path.strip_prefix(home)
    {
        return format!("~/{}", short.display());
    }
    path.display().to_string()
}

pub fn window_width() -> u32 {
    let buttons = ["Other Releases…", "Check Now", "Review & Install…"].map(|l| olo_kit::widgets::button_width(l, true));
    (buttons.iter().sum::<f32>() + 2.0 * (m::WINDOW_INSET + m::BOX_INSET + m::SPACING)).max(580.).ceil() as u32
}

use source_dialog::review;

fn software_update(ui: &mut Ui, st: &mut State) {
    let u = st.update.lock().unwrap().clone();
    if st.generation != u.source.generation {
        st.generation = u.source.generation.clone();
        st.show_list = false;
        st.chosen = None;
    }
    let source = u.source.selected.as_ref();
    let repo = source.and_then(Source::repository);
    let remote = repo.is_some() && u.source.repositories;
    let available = &u.available;
    let installing = &available["installing"];
    let can = (session_pid().is_some() || st.demo) && !u.source.generation.is_empty();
    let busy = u.source.checking || installing.is_object() || available["waiting"] == true;
    let check = can && !busy && source.is_some();
    let switching = u.source.installed != u.source.selected;
    let detail = source.map(source_detail).unwrap_or_default();

    let rows = ui.collect(|ui| {
        let open = ui.on_click_view(|v, _| {
            if let Some(st) = state_of(v) {
                source_dialog::open(st);
            }
        });
        ui.add(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::SPACING))
                .child(StringView::new("Release source:"))
                .child(StringView::new(source_label(source)).bold(true))
                .child(div().flex_1().min_w_0().child(StringView::new(detail).dim(true).name(true)))
                .child(Button::new("Change…").id("update-source").enabled(can && !busy && (u.source.folders || u.source.repositories)).on_click(open)),
        );
        ui.add(separator());
        if installing.is_object() {
            let doing = match installing["doing"].as_str() {
                Some("unpacking") => tr("Unpacking"),
                Some("installing") => tr("Putting it in place"),
                _ => tr("Downloading"),
            };
            let f = installing["fraction"].as_f64().unwrap_or_default() as f32;
            ui.add(StringView::new(olo_kit::tr!("Installing {}…", installing["version"].as_str().unwrap_or("Olo"))).bold(true).wrap(true));
            ui.add(StatusBar::new(f));
            ui.add(StringView::new(olo_kit::tr!("{}, {}%", doing, (f * 100.).round() as u32)));
            return;
        }
        let heard = &u.heard;
        let asking = remote && heard["asking"] == true;
        let release = &available["release"];
        let error = match u.source.problem.as_deref() {
            Some("missing") => Some(tr("Olo can’t find a usable build in this folder.").to_owned()),
            Some("repo") => Some(tr("Olo couldn’t check this repository.").to_owned()),
            Some("save") => Some(tr("Olo couldn’t save the new source.").to_owned()),
            Some("folder") => Some(tr("Choose a complete Olo build for this computer.").to_owned()),
            Some("changed") => Some(tr("The update changed. Check again before installing.").to_owned()),
            Some("install") => Some(tr("Olo couldn’t finish installing the build.").to_owned()),
            _ => u
                .error
                .clone()
                .or_else(|| available["failed"].as_str().map(str::to_owned))
                .or_else(|| (remote && !asking && heard["error"].is_string()).then(|| tr("Olo couldn’t check this repository.").to_owned())),
        };
        let mut action = None;
        let mut checked = if remote { heard["at"].as_u64() } else { u.source.checked }.filter(|at| *at != 0).map(|at| olo_kit::tr!("Checked {}.", ago(at))).unwrap_or_default();
        let mut shown = None;
        if u.source.checking {
            ui.add(StringView::new("Checking…"));
        } else if let Some(ref e) = error {
            ui.add(inline_error(e.clone()));
            if u.source.problem.as_deref() == Some("missing") {
                ui.add(StringView::new("Olo will wait for this folder to return.").wrap(true));
            }
        } else if asking {
            ui.add(StringView::new("Looking for a newer release…"));
        } else if remote && release.is_object() {
            let title = olo_release::sanitize_text(release["title"].as_str().unwrap_or("Olo"), olo_release::TITLE_MAX_CHARS);
            ui.add(StringView::new(olo_kit::tr!("{} is available.", title)).wrap(true).bold(true));
            if switching {
                ui.add(StringView::new(olo_kit::tr!("This release from {} will replace your installation from {}.", repo.unwrap(), installed_name(&u))).wrap(true));
            } else if let Some(summary) = release["summary"].as_str() {
                ui.add(StringView::new(olo_release::sanitize_text(summary, olo_release::SUMMARY_MAX_CHARS)).wrap(true));
                shown = Some((release["tag"].as_str(), release["version"].as_str()));
            }
            if let Some(bytes) = release["download_bytes"].as_u64().filter(|n| *n > 0) {
                let size = olo_kit::files::format_size(bytes);
                checked = if checked.is_empty() { olo_kit::tr!("{} to download.", size) } else { olo_kit::tr!("{} to download · {}", size, checked) };
            }
            if let (Some(tag), Some(version)) = (release["tag"].as_str(), release["version"].as_str()) {
                action = Some((Action::Release { tag: tag.into(), version: version.into(), checksum: release["checksum"].as_str().map(str::to_owned) }, title));
            }
        } else if busy {
            ui.add(StringView::new("Olo upgrades once the build finishes. Your windows stay open.").wrap(true));
        } else if source.and_then(Source::folder).is_some() && !available_programs(available).is_empty() {
            ui.add(StringView::new("A new build of Olo is ready.").bold(true));
            let what = listing(&upgrade_names(&available_programs(available)));
            let detail = if !u.closing.is_empty() {
                olo_kit::tr!("Includes {}. Installing it restarts the window server. Olo's windows stay open, but {} will close.", what, listing(&u.closing))
            } else {
                olo_kit::tr!("Includes {}. Your windows stay open.", what)
            };
            ui.add(StringView::new(detail).wrap(true));
            if let Some(key) = &u.source.build {
                action = Some((Action::Build(key.clone()), tr("Local build").to_owned()));
            }
        } else {
            let line = if source.is_none() {
                tr("Choose a source to check for updates.")
            } else if checked.is_empty() && remote {
                tr("The first look is two minutes after it starts.")
            } else {
                tr("Olo is up to date.")
            };
            ui.add(StringView::new(line).wrap(true));
        }
        if !checked.is_empty() {
            ui.add(StringView::new(checked).wrap(true).dim(true));
        }
        let mut row = div().flex().flex_row().items_center().gap(px(m::SPACING));
        if remote {
            row = row.child(Button::new("Other Releases…").id("update-others").enabled(check && !u.listing).on_click(ui.on_click_view(|v, cx| {
                if let Some(st) = state_of(v) {
                    other_releases(st);
                    cx.notify();
                }
            })));
        }
        let generation = u.source.generation.clone();
        let demo = st.demo;
        let out = st.update.clone();
        let test = ui.on_click_view(move |_, _| send(out.clone(), generation.clone(), None, demo));
        row = row.child(div().flex_1()).child(Button::new(if error.is_some() { "Try Again" } else { "Check Now" }).id("update-check").enabled(check && !asking).on_click(test));
        if let Some((action, title)) = action {
            let label = if switching {
                "Review & Install…"
            } else if remote {
                "Upgrade & Reload"
            } else {
                "Upgrade Build"
            };
            let offer = u.clone();
            let go = ui.on_click_view(move |v, _| {
                if let Some(st) = state_of(v) {
                    if switching {
                        review(st, &offer, action.clone(), title.clone(), false);
                    } else {
                        send(st.update.clone(), offer.source.generation.clone(), Some(action.clone()), demo);
                    }
                }
            });
            row = row.child(Button::new(label).id("update-install").enabled(check).on_click(go));
        }
        ui.add(row);
        if st.show_list
            && let Some(repo) = repo.filter(|_| remote)
        {
            ui.add(separator());
            let Some(result) = &u.releases else {
                ui.add(StringView::new("Looking…"));
                return;
            };
            let Ok(list) = result else {
                ui.add(inline_error(tr("Olo couldn’t check this repository.")));
                return;
            };
            if list.is_empty() {
                ui.add(StringView::new("Olo has no releases yet."));
                return;
            }
            let names: Vec<olo_kit::SharedString> =
                list.iter().map(|r| if is_installed_release(r, &u.installed, repo) { olo_kit::tr!("{} (installed)", r.title) } else { r.title.clone() }.into()).collect();
            let at = list.iter().position(|r| Some(&r.tag) == st.chosen.as_ref()).unwrap_or(0);
            let tags: Vec<_> = list.iter().map(|r| r.tag.clone()).collect();
            let width = (f32::from(ui.cx.viewport_size().width) - 2. * (m::WINDOW_INSET + m::BOX_INSET) - m::SPACING - olo_kit::widgets::button_width("Install…", false)).max(MENU_LEAST);
            let menu = MenuField::new("about-releases", names, at).label("Release:").width(width.floor()).enabled(check).on_change(ui.on_view(move |v, i: &usize, cx| {
                if let Some(st) = state_of(v) {
                    st.chosen = tags.get(*i).cloned();
                    cx.notify();
                }
            }));
            let r = list[at].clone();
            let can_install = check && !is_installed_release(&r, &u.installed, repo);
            let older = is_older_than_installed(&r, &u.installed, list, repo);
            let snapshot = u.clone();
            let install = ui.on_click_view(move |v, _| {
                if let Some(st) = state_of(v) {
                    review(st, &snapshot, Action::Release { tag: r.tag.clone(), version: r.version.clone(), checksum: None }, r.title.clone(), older);
                }
            });
            ui.add(div().flex().flex_row().gap(px(m::SPACING)).child(div().flex_1().min_w_0().child(menu)).child(Button::new("Install…").enabled(can_install).on_click(install)));
            if let Some(text) = chooser_summary(&list[at], shown) {
                ui.add(StringView::new(text).wrap(true).dim(true));
            }
        }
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
        let unknown = olo_release::Installed { repo: None, ..official_installed.clone() };
        assert!(!is_installed_release(&official_list[1], &unknown, OFFICIAL_REPO));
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
}
